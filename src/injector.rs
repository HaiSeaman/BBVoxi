//! 文字注入：SendInput + KEYEVENTF_UNICODE 逐字符模拟打字。
//!
//! 只负责逐字注入与按键合成，不碰剪贴板；注入失败时由会话把完整识别结果
//! 留在剪贴板，主人可手动按 Ctrl+V 粘贴。

use anyhow::{anyhow, Result};
use std::mem::size_of;
use windows::Win32::Foundation::{GetLastError, SetLastError, ERROR_SUCCESS};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, VIRTUAL_KEY,
    VK_BACK, VK_RETURN, VK_TAB,
};

/// 一次 SendInput 提交的 **UTF-16 编码单元**数（每个单元 2 个事件：按下 + 抬起）。
/// 注意是编码单元不是"字符"：一个 emoji 占两个单元，一个换行占一个，`\r` 不产生事件不占单元。
/// 64 是当前实验值：批越大 SendInput 调用次数越少，但还需用 `bench_real_sendinput`
/// 在真实桌面环境复核输入队列与目标程序处理表现后再确定最终取值。
pub(crate) const BATCH_UNITS: usize = 64;
const ERROR_ACCESS_DENIED: u32 = 5;

/// 我们注入的事件都带这个标记（dwExtraInfo）。
/// 键盘钩子据此识别"这是自己发的"，避免把自己的修饰键重置误当成用户按键。
pub const INJECT_TAG: usize = 0x4242_564F_5849; // "BBVOXI"

/// 目标窗口以管理员权限运行 —— Windows 的 UIPI 会拦下我们**整个** `SendInput`。
///
/// 单独立一个类型、而不是只留一句错误消息，是为了让上层能分辨出它并给出
/// 明确的“请改用普通权限窗口”提示。
#[derive(Debug)]
pub struct AccessDenied;

impl std::fmt::Display for AccessDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "目标程序以管理员权限运行，BBVoxi 无法向它输入文字（请改用普通权限的窗口）"
        )
    }
}

impl std::error::Error for AccessDenied {}

/// 把修饰键重置事件追加到批次开头
fn push_modifier_reset(buf: &mut Vec<INPUT>) {
    for (vk, _, extended) in crate::hotkey::MODIFIERS {
        let mut flags = KEYEVENTF_KEYUP;
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        buf.push(keyboard_input(vk, 0, flags));
    }
}

/// 一次逐字注入的结果。
///
/// 为什么把"进去多少"和"有没有失败"放进同一个结构：以前失败走 `Err`、
/// 部分成功走 `Ok(数量)`，两条路各有一套语义 —— 结果跨批次失败的那一支把已经
/// 打进去的字**整段重粘**了一遍，目标程序里出现两份同样的字（报告第 4 条）。
/// 现在无论成败都如实报出"从开头连续提交成功的编码单元数"，调用方只有一条规则：
/// **没进去的那段尾巴才需要补**。
#[derive(Debug)]
pub struct Injection {
    /// 从文本开头算起、**连续**提交成功的 UTF-16 编码单元数
    pub committed: usize,
    /// 中途失败的原因（整段成功时为 `None`）
    pub error: Option<anyhow::Error>,
}

impl Injection {
    /// 整段都进去了吗（`expected` = 期望的编码单元数，见 [`typeable_units`]）
    pub fn is_complete(&self, expected: usize) -> bool {
        self.error.is_none() && self.committed >= expected
    }
}

/// 逐字注入。返回值见 [`Injection`]。
///
/// 为什么不只返回 Ok/Err：`SendInput` 只保证"事件进了系统队列"，目标程序
/// 完全可能只收下一部分（被 UIPI 拦、队列满、程序自己吞掉）。上层 `typer`
/// 必须知道这段文字到底进去多少 —— 没进去的尾巴才有机会改走剪贴板补上；
/// 只凭 Ok 就当整段成功，会让主人眼看着"打出去了"其实丢了半句。
pub fn type_text(text: &str) -> Injection {
    type_text_with(text, flush_batch)
}

/// 按批次提交文本；提交动作做成参数，是为了能单测"部分失败时到底报了多少
/// 已提交"（那个数直接决定上层会不会把整段重粘、打出重复的字）。
fn type_text_with(
    text: &str,
    send: impl FnMut(&mut Vec<INPUT>, usize, usize) -> Result<usize>,
) -> Injection {
    type_text_with_batch_units(text, BATCH_UNITS, send)
}

/// 统一的分批实现：`batch_units` 是每批 UTF-16 编码单元上限。
/// 生产走 `BATCH_UNITS`，基准测试可通过测试专用入口传入 16/32/64，避免复制分批算法。
fn type_text_with_batch_units(
    text: &str,
    batch_units: usize,
    mut send: impl FnMut(&mut Vec<INPUT>, usize, usize) -> Result<usize>,
) -> Injection {
    let done = |committed: usize, error: Option<anyhow::Error>| Injection { committed, error };
    if text.is_empty() {
        return done(0, None);
    }
    if batch_units == 0 || batch_units > 1 << 16 {
        return done(
            0,
            Some(anyhow!("非法批大小：{batch_units}（允许 1..=65536）")),
        );
    }
    let batch_event_threshold = batch_units * 2;
    let mut buf: Vec<INPUT> =
        Vec::with_capacity(batch_event_threshold + crate::hotkey::MODIFIERS.len());
    push_modifier_reset(&mut buf);
    // 修饰键重置只出现在第一个批次里，换算"提交了几个字符"时要先把它扣掉
    let mut header = crate::hotkey::MODIFIERS.len();
    let mut committed = 0usize; // 已确认提交成功的编码单元数
    let mut batch_units_in_flight = 0usize; // 当前批次里已排入的编码单元数
    for unit in text.encode_utf16() {
        match unit {
            // 回车/Tab 走命名键，但必须带真实扫描码：只读扫描码的程序
            // （游戏、部分远程桌面）看不见 wScan=0 的键，会出现"字打了、换行却没反应"。
            0x0A => push_key_stroke(&mut buf, VK_RETURN),
            0x0D => continue, // \r\n 里只处理 \n
            0x09 => push_key_stroke(&mut buf, VK_TAB),
            _ => {
                // UTF-16 编码单元直接送，代理对天然被拆成两次，生僻字/emoji 也能输入
                push_unicode(&mut buf, unit, false);
                push_unicode(&mut buf, unit, true);
            }
        }
        batch_units_in_flight += 1;
        if buf.len() >= batch_event_threshold {
            match send(&mut buf, batch_units_in_flight, header) {
                Ok(n) if n >= batch_units_in_flight => committed += n,
                Ok(n) => {
                    // 这一批只进去一部分：后面的批次**绝不能再发** —— 否则没进去的
                    // 那段会变成"中间的空洞"，而调用方只会在尾巴上补粘
                    // （"缺的一定在末尾"正是那条规则的前提），结果就是错位与重复。
                    return done(
                        committed + n,
                        Some(anyhow!(
                            "模拟键盘输入只提交了 {n}/{batch_units_in_flight} 个字符"
                        )),
                    );
                }
                // 整批被拒：**已经进去的那一截要如实报出来**（旧实现在这里把计数丢了，
                // 上层就会把整段重粘一遍）
                Err(e) => return done(committed, Some(e)),
            }
            header = 0;
            batch_units_in_flight = 0;
        }
    }
    if !buf.is_empty() {
        match send(&mut buf, batch_units_in_flight, header) {
            // 最后一批只进去一部分：缺的正好在尾巴上，按"部分成功"报，交给调用方补粘
            Ok(n) => committed += n,
            Err(e) => return done(committed, Some(e)),
        }
    }
    done(committed, None)
}

/// 测试/基准专用：用指定批大小走同一套生产分批逻辑。
#[cfg(test)]
pub(crate) fn type_text_with_batch_for_bench(
    text: &str,
    batch_units: usize,
    send: impl FnMut(&mut Vec<INPUT>, usize, usize) -> Result<usize>,
) -> Injection {
    type_text_with_batch_units(text, batch_units, send)
}

/// 测试/基准专用：暴露真实批次提交函数，供基准包装"发送前检查前台窗口"和统计调用次数。
#[cfg(test)]
pub(crate) fn flush_batch_for_bench(
    buf: &mut Vec<INPUT>,
    units: usize,
    header: usize,
) -> Result<usize> {
    flush_batch(buf, units, header)
}

/// `type_text` 的提交计数口径：UTF-16 编码单元里除去 `\r` 的数量。
/// 调用方拿它当"期望值"，和 `type_text` 的返回值比对，才知道有没有打全。
pub fn typeable_units(text: &str) -> usize {
    text.encode_utf16().filter(|u| *u != 0x0D).count()
}

/// 提交一个批次，并把"内核实际接受的事件数"换算成**编码单元数**返回。
fn flush_batch(buf: &mut Vec<INPUT>, units: usize, header: usize) -> Result<usize> {
    let expected = buf.len();
    let sent = flush(buf)?;
    if sent >= expected {
        return Ok(units);
    }
    // 只进去一部分：每单元 2 个事件（按下 + 抬起），先扣掉不占字符的修饰键重置头。
    // 返回真实提交数，让上层如实知道有多少字符已经进入目标程序。
    //
    // 事件数可能是**奇数**（按下进去了、抬起被丢）：字符在按下时就打出来了，
    // 这时必须**向上**取整把它算作已提交 —— 向下取整会让上层把它再粘一遍，
    // 目标里就多出一个重复的字。
    let events = sent.saturating_sub(header);
    Ok(events.div_ceil(2).min(units))
}

/// 虚拟键码 → 扫描码。查不到时返回 0，此时事件依然合法
/// （与逐字注入的做法一致），只是读扫描码的程序看不到它。
/// 这里用的 `MapVirtualKeyW(vk, MAPVK_VK_TO_VSC)` 就是"查不到时"的兜底来源：
/// 它是 Windows 自己给的映射表，比我们手写一张表更靠谱。
fn scan_code(vk: VIRTUAL_KEY) -> u16 {
    unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) as u16 }
}

/// 追加一次"按下+松开"，扫描码统一由 `scan_code` 取真实值。
///
/// 为什么专门抽出来：退格/回车/Tab 这类命名键以前传的是 `wScan = 0`，
/// 而只读扫描码的程序（游戏、部分远程桌面）根本看不见它们 ——
/// 会出现"字打出去了、退格却删不掉，回车也不换行"。
fn push_key_stroke(buf: &mut Vec<INPUT>, vk: VIRTUAL_KEY) {
    let scan = scan_code(vk);
    push_key(buf, vk, scan, false);
    push_key(buf, vk, scan, true);
}

/// 补一次完整的 Win 按下+松开。
///
/// 用途：组合里带 Win 时，Win 的按下由键盘钩子接管（见 `hotkey::Hold`），
/// 当主人**只是想按 Win 打开开始菜单**时，欠他的那次按键在这里还回去。
///
/// 为什么不干脆放行原始按下：
/// - 放行了它就再也擦不掉 —— 松开时外壳必弹开始菜单抢走焦点，正在说话的主人
///   这次识别结果一个字都打不进目标程序；
/// - 吞掉松开也不行 —— 外壳会以为 Win 一直按着，之后主人随便敲个字母都会触发
///   Win+X（打开资源管理器）。
///
/// 这两条都在真机上用注入探针确认过，而"补一整套按下+松开"实测能让开始菜单
/// 照常弹出、且系统里 Win 的状态是干净的。
///
/// Win 是扩展键，按下与松开都必须带 `KEYEVENTF_EXTENDEDKEY`
/// （与 `hotkey::MODIFIERS` 表里的标注一致）。
pub fn press_win(win: u32) -> Result<()> {
    let mut buf: Vec<INPUT> = Vec::with_capacity(2);
    win_press_events(&mut buf, win);
    // 只进去一半 = 只补了 Win 按下、没补到抬起，外壳会以为 Win 一直按着
    // （之后随便敲个字母就弹开始菜单/资源管理器）：失败时补救一次
    match flush_all(&mut buf) {
        Ok(()) => Ok(()),
        Err(e) => {
            best_effort_release_keys(&[(VIRTUAL_KEY(win as u16), 0, true)]);
            Err(e)
        }
    }
}

/// 整批提交失败后的补救：**尽力**把所有修饰键再抬一次，并把这一批可能按下过的
/// 普通键（V / 退格 / Win+X 的按键）逐个补一次抬起。
///
/// 为什么必须有它：`paste` / `press_win` 的事件序列把"抬起修饰键"放在**末尾**，
/// 而 `SendInput` 是可能只吃下一部分就返回的（被 UIPI 拦、桌面正在切换、输入队列
/// 满）。丢掉的正好是末尾那几次抬起时，系统里就留下一个一直按着的 Ctrl / Win ——
/// 之后主人敲的每个键都变成 `Ctrl+键`，Win 卡住更糟。重复释放是幂等的
/// （见 `push_modifier_reset` 的说明），所以这里只求"尽力"：失败也不再往上抛，
/// 反正已经有一个失败要报给主人了。
///
/// 逐字注入那条路不需要它：它的修饰键重置在**开头**（见 `type_text_with`），
/// 部分失败丢的是尾巴上的字符，不是抬起。
fn release_events(keys: &[(VIRTUAL_KEY, u16, bool)]) -> Vec<INPUT> {
    let mut buf: Vec<INPUT> = Vec::with_capacity(crate::hotkey::MODIFIERS.len() + keys.len());
    push_modifier_reset(&mut buf);
    for &(vk, scan, extended) in keys {
        let mut flags = KEYEVENTF_KEYUP;
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        buf.push(keyboard_input(vk, scan, flags));
    }
    buf
}

fn best_effort_release_keys(keys: &[(VIRTUAL_KEY, u16, bool)]) {
    let mut buf = release_events(keys);
    let _ = flush(&mut buf);
}

/// 组装「补一次完整 Win 按键」的事件序列（与 `press_win` 分开，便于单测校验：
/// 单测里绝不能真的注入一次 Win 按下+松开 —— 那会当场弹出开始菜单）
fn win_press_events(buf: &mut Vec<INPUT>, win: u32) {
    push_win(buf, win, false);
    push_win(buf, win, true);
}

/// 一次提交「Win 按下 + 某个键按下」：主人按的是 Win+E 这类系统组合键。
///
/// 为什么**必须同一次 `SendInput`**：外壳判断 Win 组合键靠的是"收到这个键时
/// Win 是否已经按下"。分两次提交、或先把当前键放行再补 Win，外壳都会先收到
/// 那个键（那时它以为 Win 没按下），组合键失效、字母被当普通字符打出去 ——
/// 这三种顺序都拿注入探针实测过，只有同批次提交才生效。
///
/// 当前键的虚拟键码与扫描码都照原样带上：只读扫描码的程序（游戏、部分远程桌面）
/// 才认得出来（与 `push_key_stroke`、`paste_events` 同一口径）。
pub fn win_then_key(win: u32, key_vk: u32, scan: u16, extended: bool) -> Result<()> {
    let mut buf: Vec<INPUT> = Vec::with_capacity(2);
    win_then_key_events(&mut buf, win, key_vk, scan, extended);
    match flush_all(&mut buf) {
        Ok(()) => Ok(()),
        Err(e) => {
            // 只进去了 Win↓（或 Win↓+键↓）就失败：补发的按下绝不能留在系统里卡住。
            best_effort_release_keys(&[
                (VIRTUAL_KEY(win as u16), 0, true),
                (VIRTUAL_KEY(key_vk as u16), scan, extended),
            ]);
            Err(e)
        }
    }
}

/// 只补一次指定按键的抬起（供 Win 补发异步竞态时，按队列顺序抬起注入的按下）。
pub fn release_key(key_vk: u32, scan: u16, extended: bool) -> Result<()> {
    let mut buf = release_key_events(key_vk, scan, extended);
    flush_all(&mut buf)
}

fn release_key_events(key_vk: u32, scan: u16, extended: bool) -> Vec<INPUT> {
    let mut flags = KEYEVENTF_KEYUP;
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    vec![keyboard_input(VIRTUAL_KEY(key_vk as u16), scan, flags)]
}

/// 组装「Win 按下 + 当前键按下」的事件序列（与 `win_then_key` 分开，便于单测）
fn win_then_key_events(buf: &mut Vec<INPUT>, win: u32, key_vk: u32, scan: u16, extended: bool) {
    push_win(buf, win, false);
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    buf.push(keyboard_input(VIRTUAL_KEY(key_vk as u16), scan, flags));
}

/// Win 键的按下/松开。扩展键标记必须带，否则外壳认不出这是一次 Win 按键。
fn push_win(buf: &mut Vec<INPUT>, win: u32, keyup: bool) {
    let mut flags = KEYEVENTF_EXTENDEDKEY;
    if keyup {
        flags |= KEYEVENTF_KEYUP;
    }
    buf.push(keyboard_input(VIRTUAL_KEY(win as u16), 0, flags));
}

/// 退格删除：实时输入时用来回退被识别修正的文字
pub fn backspace(count: usize) -> Result<()> {
    if count == 0 {
        return Ok(());
    }
    let mut buf: Vec<INPUT> = Vec::with_capacity(BATCH_UNITS * 2 + crate::hotkey::MODIFIERS.len());
    push_modifier_reset(&mut buf);
    let result = (|| -> Result<()> {
        for _ in 0..count {
            push_key_stroke(&mut buf, VK_BACK);
            // 与 type_text_with 同一阈值：第一批含修饰键重置事件（占事件位，只能装 59 单元），
            // 后续批次头已随第一次 flush 清空，满 64 单元（128 事件）即提交，
            // 不能把第一批的 header 偏移继续算进后续批次的上限。
            if buf.len() >= BATCH_UNITS * 2 {
                flush_all(&mut buf)?;
            }
        }
        if !buf.is_empty() {
            flush_all(&mut buf)?;
        }
        Ok(())
    })();
    if result.is_err() {
        // 半途失败可能已经把某次 VK_BACK 的按下送进去、抬起却丢了：补一次 KEYUP。
        best_effort_release_keys(&[(VK_BACK, scan_code(VK_BACK), false)]);
    }
    result
}

fn push_unicode(buf: &mut Vec<INPUT>, scan: u16, keyup: bool) {
    let mut flags = KEYEVENTF_UNICODE;
    if keyup {
        flags |= KEYEVENTF_KEYUP;
    }
    buf.push(keyboard_input(VIRTUAL_KEY(0), scan, flags));
}

/// `scan` = 硬件扫描码，读扫描码的程序（游戏、部分远程桌面）只认它；
/// 不需要时传 0 即可。
fn push_key(buf: &mut Vec<INPUT>, vk: VIRTUAL_KEY, scan: u16, keyup: bool) {
    let flags = if keyup {
        KEYEVENTF_KEYUP
    } else {
        KEYBD_EVENT_FLAGS(0)
    };
    buf.push(keyboard_input(vk, scan, flags));
}

fn keyboard_input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INJECT_TAG,
            },
        },
    }
}

/// 把一批事件交给系统，返回**内核实际接受的事件数**。
///
/// 一个都没进去时按错误抛出（含 UIPI 拦截）；只进去一部分时返回实际数量，
/// 由调用方自己决定怎么办 —— 对逐字注入来说"少打几个字"不算整批失败，
/// 可以把没进去的尾巴改走剪贴板；对粘贴/退格这类按键序列则不能将就。
fn flush(buf: &mut Vec<INPUT>) -> Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    let expected = buf.len() as u32;
    // 测试专用：单元测试/压力测试/基准可以装一个假接收端，记录事件而不是真的
    // SendInput 到当前前台窗口（跑测试时那是主人的终端）。未安装时行为不变。
    #[cfg(test)]
    if test_sink::is_installed() {
        if test_sink::take_failure() {
            buf.clear();
            return Err(anyhow!("模拟键盘输入失败（测试接收端注入）"));
        }
        if test_sink::record(buf) {
            buf.clear();
            return Ok(expected as usize);
        }
    }
    // 先清掉上一次留下的错误码再提交。`SendInput` **成功时不会写 GetLastError**，
    // 不清的话读到的可能是几百毫秒前别的调用留下的「拒绝访问(5)」——
    // 旧实现就是这么把"部分成功"误判成"被 UIPI 拦下"的：粘贴兜底被白白跳过
    // （报告第 5 条）。
    unsafe { SetLastError(ERROR_SUCCESS) };
    let sent = unsafe { SendInput(buf, size_of::<INPUT>() as i32) };
    buf.clear();
    if sent >= expected {
        return Ok(sent as usize);
    }
    let err = unsafe { GetLastError() }.0;
    classify(expected, sent, err).map_err(|failure| match failure {
        SendFailure::Denied => anyhow::Error::new(AccessDenied),
        SendFailure::Other(code) => anyhow!("模拟键盘输入失败（错误码 {code}）"),
    })
}

/// 测试专用事件接收端（按线程隔离）：让 `LiveTyper` 可以在单测/基准里完整跑通
/// 差异计算 → 退格 → 逐字注入 → 事件核对，而不碰真实桌面。
/// 注意：`flush` 在测试里若不先 `install`，仍会真的调用 `SendInput`，
/// 所以现有单测都刻意避开真实注入；需要走注入路径的新测试必须先安装它。
#[cfg(test)]
pub(crate) mod test_sink {
    use super::INPUT;
    use std::cell::{Cell, RefCell};

    struct Sink {
        events: Vec<INPUT>,
        /// 每次 flush 提交的事件数，用来核对真实批次边界。
        batches: Vec<usize>,
    }

    thread_local! {
        static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
        /// 测试故障注入：再成功放行多少次 flush 后，让下一次 flush 模拟失败。
        static FAIL_AFTER: Cell<Option<usize>> = const { Cell::new(None) };
    }

    pub struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = SINK.try_with(|s| {
                *s.borrow_mut() = None;
            });
            let _ = FAIL_AFTER.try_with(|f| f.set(None));
        }
    }

    /// 安装并返回自动卸载的守卫；缓冲区预留足够大，避免测试自身扩容干扰分配统计。
    pub fn install() -> Guard {
        SINK.with(|s| {
            *s.borrow_mut() = Some(Sink {
                events: Vec::with_capacity(1 << 16),
                batches: Vec::new(),
            });
        });
        let _ = FAIL_AFTER.try_with(|f| f.set(None));
        Guard
    }

    pub(crate) fn is_installed() -> bool {
        SINK.try_with(|s| s.borrow().is_some()).unwrap_or(false)
    }

    /// 让接下来第 `successes_before_failure + 1` 次 flush 失败（0 表示下一次就失败）。
    /// 仅用于验证注入失败路径；测试必须先安装接收端。
    pub(crate) fn fail_after(successes_before_failure: usize) {
        let _ = FAIL_AFTER.try_with(|f| f.set(Some(successes_before_failure)));
    }

    pub(crate) fn take_failure() -> bool {
        FAIL_AFTER
            .try_with(|f| match f.get() {
                Some(0) => {
                    f.set(None);
                    true
                }
                Some(n) => {
                    f.set(Some(n - 1));
                    false
                }
                None => false,
            })
            .unwrap_or(false)
    }

    pub(crate) fn record(buf: &[INPUT]) -> bool {
        SINK.try_with(|s| {
            if let Some(sink) = s.borrow_mut().as_mut() {
                sink.events.extend_from_slice(buf);
                sink.batches.push(buf.len());
                true
            } else {
                false
            }
        })
        .unwrap_or(false)
    }

    /// 取走目前为止记录的事件（接收端仍保持安装状态，继续记录后续事件）。
    pub fn take() -> Option<Vec<INPUT>> {
        SINK.try_with(|s| s.borrow_mut().as_mut().map(|sink| std::mem::take(&mut sink.events)))
            .ok()
            .flatten()
    }

    /// 取走目前为止记录的每次 flush 事件数（用于核对批次上限）。
    pub(crate) fn take_batches() -> Option<Vec<usize>> {
        SINK.try_with(|s| s.borrow_mut().as_mut().map(|sink| std::mem::take(&mut sink.batches)))
            .ok()
            .flatten()
    }

    pub fn clear() {
        let _ = SINK.try_with(|s| {
            if let Some(sink) = s.borrow_mut().as_mut() {
                sink.events.clear();
                sink.batches.clear();
            }
        });
        let _ = FAIL_AFTER.try_with(|f| f.set(None));
    }
}

/// 提交失败的两档：被 UIPI 拦下（连粘贴也没用）/ 其它原因
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SendFailure {
    Denied,
    Other(u32),
}

/// 判定一次 `SendInput` 的结果（纯函数，方便把"陈旧错误码"这条规矩钉在单测里）。
///
/// 规则只有两条：
/// 1. **一个事件都没进去**时才去看错误码（`GetLastError` 只在彻底失败时才有意义）；
///    此时是 5（拒绝访问）就认定被 UIPI 拦下。
/// 2. 部分成功（进去了几个，没进完）一律如实返回"进去了多少"，
///    **不管错误码是什么** —— 它保留的是陈旧值，拿它做判断就会把部分成功
///    误判成"被拦"，跳过本该做的粘贴兜底。
fn classify(expected: u32, sent: u32, last_error: u32) -> Result<usize, SendFailure> {
    if sent >= expected {
        return Ok(sent as usize);
    }
    if sent == 0 {
        return Err(if last_error == ERROR_ACCESS_DENIED {
            SendFailure::Denied
        } else {
            SendFailure::Other(last_error)
        });
    }
    Ok(sent as usize)
}

/// 要求整批都必须提交成功；只进去一部分就按失败报出来。
fn flush_all(buf: &mut Vec<INPUT>) -> Result<()> {
    let expected = buf.len();
    let sent = flush(buf)?;
    if sent != expected {
        return Err(anyhow!("模拟键盘输入只提交了 {sent}/{expected} 个事件"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_V;

    fn key_of(input: &INPUT) -> (u16, u32) {
        let ki = unsafe { input.Anonymous.ki };
        (ki.wVk.0, ki.dwFlags.0)
    }

    /// 部分注入失败后的补救必须覆盖普通键（V / 退格 / Win+主键），不能只抬修饰键。
    #[test]
    fn partial_failure_release_covers_non_modifier_keys() {
        let keys = [
            (VK_V, scan_code(VK_V), false),
            (VK_BACK, scan_code(VK_BACK), false),
            (VIRTUAL_KEY(0x5B), 0, true),
            (VIRTUAL_KEY(0x45), scan_code(VIRTUAL_KEY(0x45)), true),
        ];
        let events = release_events(&keys);
        let pairs: Vec<(u16, u32)> = events.iter().map(key_of).collect();
        for (vk, _, extended) in keys {
            let want = KEYEVENTF_KEYUP.0 | if extended { KEYEVENTF_EXTENDEDKEY.0 } else { 0 };
            assert!(
                pairs.contains(&(vk.0, want)),
                "补救事件缺少键 0x{:X} 的 KEYUP（flags=0x{want:X}）",
                vk.0
            );
        }
        assert!(
            pairs.iter().all(|(_, f)| f & KEYEVENTF_KEYUP.0 != 0),
            "补救事件必须全部是抬起，绝不能又按下去"
        );
    }

    /// Win+X 异步补发竞态时，按队列顺序补抬注入键：只发 KEYUP，Win 必须带扩展键标记。
    #[test]
    fn replay_release_key_is_keyup_only_and_marks_extended_win() {
        let win = release_key_events(0x5B, 0, true);
        assert_eq!(win.len(), 1, "补抬只发一个 KEYUP，绝不能重复按下");
        assert_eq!(
            key_of(&win[0]),
            (0x5B, KEYEVENTF_KEYUP.0 | KEYEVENTF_EXTENDEDKEY.0)
        );
        let e = release_key_events(0x45, 0x12, false);
        assert_eq!(key_of(&e[0]), (0x45, KEYEVENTF_KEYUP.0));
        assert_eq!(unsafe { e[0].Anonymous.ki.wScan }, 0x12, "扫描码要原样带上");
    }

    /// 左右修饰键都要重置，右键还要带扩展键标记（只发 VK_CONTROL 是无效的）
    #[test]
    fn modifier_reset_covers_both_sides_with_extended_flags() {
        let mut buf = Vec::new();
        push_modifier_reset(&mut buf);
        assert_eq!(buf.len(), crate::hotkey::MODIFIERS.len());

        let keys: Vec<(u16, u32)> = buf.iter().map(key_of).collect();
        for (vk, _kind, extended) in crate::hotkey::MODIFIERS {
            let want = KEYEVENTF_KEYUP.0 | if extended { KEYEVENTF_EXTENDEDKEY.0 } else { 0 };
            assert!(
                keys.contains(&(vk.0, want)),
                "缺少 {vk:?} 的重置事件（扩展键={extended}）"
            );
        }
        assert!(
            keys.iter().all(|(_, f)| f & KEYEVENTF_KEYUP.0 != 0),
            "重置必须是 KEYUP"
        );
        // 左右变体都必须在表里（漏掉左 Ctrl 正是之前满屏 1111 的原因）
        for (vk, kind) in [
            (0xA2u16, crate::hotkey::ModKind::Ctrl),
            (0xA3, crate::hotkey::ModKind::Ctrl),
            (0xA4, crate::hotkey::ModKind::Alt),
            (0xA5, crate::hotkey::ModKind::Alt),
            (0xA0, crate::hotkey::ModKind::Shift),
            (0xA1, crate::hotkey::ModKind::Shift),
        ] {
            assert!(
                crate::hotkey::MODIFIERS
                    .iter()
                    .any(|(k, kd, _)| k.0 == vk && *kd == kind),
                "修饰键表缺少 0x{vk:X}"
            );
        }
    }

    /// 关键约束：重置事件必须与文本在同一个批次里，否则修饰键消息会插回队列
    #[test]
    fn text_batch_starts_with_modifier_reset() {
        let mut buf = Vec::new();
        push_modifier_reset(&mut buf);
        push_unicode(&mut buf, '你' as u16, false);
        push_unicode(&mut buf, '你' as u16, true);

        assert_eq!(buf.len(), crate::hotkey::MODIFIERS.len() + 2);
        let (vk, flags) = key_of(&buf[crate::hotkey::MODIFIERS.len()]);
        assert_eq!(vk, 0, "unicode 事件不应带虚拟键码");
        assert_eq!(flags & KEYEVENTF_UNICODE.0, KEYEVENTF_UNICODE.0);
        assert_eq!(
            unsafe { buf[crate::hotkey::MODIFIERS.len()].Anonymous.ki.wScan },
            0x4F60
        );
    }

    /// 我们注入的每个事件都要带标记，钩子据此识别"自己发的"
    #[test]
    fn injected_events_carry_our_tag() {
        let mut buf = Vec::new();
        push_modifier_reset(&mut buf);
        push_key(&mut buf, VK_BACK, 0, false);
        push_unicode(&mut buf, 0x4F60, false);
        assert!(
            buf.iter()
                .all(|i| unsafe { i.Anonymous.ki.dwExtraInfo } == INJECT_TAG),
            "注入事件缺少标记，钩子将无法识别"
        );
    }

    #[test]
    fn surrogate_pairs_are_split_into_two_events_each() {
        // "𠮷" 是一个代理对，编码后 2 个 u16 → 每个 2 个事件，共 4 个
        let mut buf = Vec::new();
        for unit in "\u{20BB7}".encode_utf16() {
            push_unicode(&mut buf, unit, false);
            push_unicode(&mut buf, unit, true);
        }
        assert_eq!(buf.len(), 4);
        let codes: Vec<u16> = buf
            .iter()
            .map(|i| unsafe { i.Anonymous.ki.wScan })
            .collect();
        assert_eq!(codes, vec![0xD842, 0xD842, 0xDFB7, 0xDFB7]);
    }

    #[test]
    fn newline_maps_to_enter_keycode() {
        let mut buf = Vec::new();
        push_key_stroke(&mut buf, VK_RETURN);
        assert_eq!(unsafe { buf[0].Anonymous.ki.wVk }, VK_RETURN);
        assert_eq!(
            unsafe { buf[0].Anonymous.ki.wScan },
            scan_code(VK_RETURN),
            "回车必须带真实扫描码（只读扫描码的程序才认，wScan=0 时它换不了行）"
        );
    }

    /// 回归（字打了、退格删不掉 / 回车不换行）：退格、回车、Tab 以前都传
    /// `wScan = 0`，而只读扫描码的程序（游戏、部分远程桌面）看不见这类事件。
    /// 它们必须和 `paste_events` 一样带真实扫描码。
    #[test]
    fn named_keys_carry_real_scan_codes() {
        for vk in [VK_BACK, VK_RETURN, VK_TAB] {
            assert_ne!(scan_code(vk), 0, "{vk:?} 的扫描码不该是 0");
            let mut buf = Vec::new();
            push_key_stroke(&mut buf, vk);
            assert_eq!(buf.len(), 2, "一次按键应该是「按下+松开」两个事件");
            for ev in &buf {
                let ki = unsafe { ev.Anonymous.ki };
                assert_eq!(ki.wVk, vk, "命名键的虚拟键码要保留");
                assert_ne!(ki.wScan, 0, "{vk:?} 的事件扫描码是 0，读扫描码的程序看不到");
            }
        }
    }

    /// `type_text` 的计数口径：UTF-16 单元数，但 `\r` 不计入
    /// （`\r` 不产生事件）。上层靠它和返回值比对，口径写错就会误判成"没打全"。
    #[test]
    fn typeable_units_counts_units_without_cr() {
        assert_eq!(typeable_units("你好"), 2);
        assert_eq!(typeable_units("a\r\nb"), 3, "\\r 不产生按键，不该计入");
        // 代理对（生僻字）编码成 2 个单元，按 2 算
        assert_eq!(typeable_units("\u{20BB7}"), 2);
    }

    /// 补发的 Win 按键必须是「按下 → 松开」，而且要带扩展键标记与我们的标记。
    /// 事件序列单独测：真调 `press_win` 会当场弹出开始菜单。
    #[test]
    fn win_press_replay_is_down_then_up_with_extended_flag() {
        let mut buf = Vec::new();
        win_press_events(&mut buf, 0x5B);
        assert_eq!(buf.len(), 2, "一次完整按键 = 按下 + 松开");
        for ev in &buf {
            let ki = unsafe { ev.Anonymous.ki };
            assert_eq!(ki.wVk.0, 0x5B);
            assert_ne!(
                ki.dwFlags.0 & KEYEVENTF_EXTENDEDKEY.0,
                0,
                "Win 是扩展键，少了这个标记外壳认不出来"
            );
            assert_eq!(ki.dwExtraInfo, INJECT_TAG, "缺标记会被自己的钩子当成真按键");
        }
        assert_eq!(
            unsafe { buf[0].Anonymous.ki.dwFlags.0 } & KEYEVENTF_KEYUP.0,
            0,
            "第一个事件必须是按下"
        );
        assert_ne!(
            unsafe { buf[1].Anonymous.ki.dwFlags.0 } & KEYEVENTF_KEYUP.0,
            0,
            "第二个事件必须是松开"
        );
    }

    /// Win+X 的补发顺序必须是「Win↓ 在前、当前键↓ 在后」，且在**同一个批次**里。
    /// 先放行当前键、再补 Win 的话，外壳收不到组合键（探针实测失效）。
    #[test]
    fn win_then_key_replay_puts_win_down_first() {
        let mut buf = Vec::new();
        win_then_key_events(&mut buf, 0x5B, 0x45, 0x12, false);
        assert_eq!(buf.len(), 2, "两条事件必须同批提交，不能分两次");
        let seq: Vec<(u16, u32, u16)> = buf
            .iter()
            .map(|i| {
                let ki = unsafe { i.Anonymous.ki };
                (ki.wVk.0, ki.dwFlags.0, ki.wScan)
            })
            .collect();
        assert_eq!(seq[0].0, 0x5B, "第一条必须是 Win 按下");
        assert_eq!(seq[0].1 & KEYEVENTF_KEYUP.0, 0, "Win 是按下");
        assert_eq!(seq[1].0, 0x45, "紧接着才是当前键");
        assert_eq!(seq[1].1 & KEYEVENTF_KEYUP.0, 0, "当前键也是按下");
        assert_eq!(
            seq[1].2, 0x12,
            "当前键的扫描码要原样带上（读扫描码的程序才认）"
        );
        assert_ne!(seq[0].1 & KEYEVENTF_EXTENDEDKEY.0, 0, "Win 是扩展键");

        // 扩展键的另一侧：当前键带扩展位时也要照带上（如 Win+方向键）
        let mut buf2 = Vec::new();
        win_then_key_events(&mut buf2, 0x5B, 0x25, 0x4B, true);
        assert_ne!(
            unsafe { buf2[1].Anonymous.ki.dwFlags.0 } & KEYEVENTF_EXTENDEDKEY.0,
            0,
            "当前键是扩展键时要带上扩展位"
        );
    }

    /// 回归（"陈旧错误码被当真"，报告第 5 条）：`SendInput` **成功时不写
    /// GetLastError**，线程里留着的是上一次别的调用留下的错误码。旧实现只要
    /// "一个都没进去 **或** 错误码是 5" 就按"被 UIPI 拦下"处理 —— 于是
    /// "部分成功 + 陈旧的 5"被误判成拦截，粘贴兜底被白白跳过。
    #[test]
    fn stale_error_code_never_turns_a_partial_success_into_denial() {
        // 部分成功：不管错误码是什么，都如实按"进去了这么多"返回
        assert_eq!(
            classify(32, 10, 5),
            Ok(10),
            "陈旧的 5 不能把部分成功变成拦截"
        );
        assert_eq!(classify(32, 10, 0), Ok(10));
        assert_eq!(classify(32, 1, 5), Ok(1));
        // 全部成功也一样
        assert_eq!(classify(32, 32, 5), Ok(32));
        // 一个事件都没进去：这时候错误码才有意义
        assert_eq!(classify(32, 0, 5), Err(SendFailure::Denied));
        assert_eq!(classify(32, 0, 87), Err(SendFailure::Other(87)));
        // 数值相等但"少进去一个"也算部分成功（边界）
        assert_eq!(classify(2, 1, 5), Ok(1));
    }

    /// 假提交器：按剧本决定每一批"实际进去多少个编码单元"。
    ///
    /// 为什么不真注入：`SendInput` 会打到你正在用的前台窗口（跑测试时就是终端），
    /// 测试绝不能干这种事。真正要验证的是**分批与计数逻辑**，把它做成可替换的
    /// 参数就能一条条钉死（与 `paste_events`/`win_press_events` 同一个套路）。
    struct Script {
        calls: usize,
        plan: Vec<Result<usize, &'static str>>,
    }

    impl Script {
        fn send(&mut self, buf: &mut Vec<INPUT>, units: usize, _header: usize) -> Result<usize> {
            // 真正的提交（`flush`）成功与否都会把缓冲区清掉；假提交器也必须照做，
            // 否则缓冲区越堆越大，"每满一批就提交"的节奏就完全不对了
            buf.clear();
            let step = self.plan.get(self.calls).copied().unwrap_or(Ok(units));
            self.calls += 1;
            match step {
                Ok(n) => Ok(n.min(units)),
                Err(msg) => Err(anyhow!(msg)),
            }
        }
    }

    /// 第一批装几个单元（修饰键重置占了开头 11 个事件的位置，
    /// 与 `type_text_with` / `backspace` 的 `buf.len() >= BATCH_UNITS * 2` 阈值一致）
    fn first_batch_units_for(batch_units: usize) -> usize {
        let header = crate::hotkey::MODIFIERS.len();
        (batch_units * 2 - header).div_ceil(2)
    }

    fn first_batch_units() -> usize {
        first_batch_units_for(BATCH_UNITS)
    }

    fn three_batch_text() -> String {
        "字".repeat(first_batch_units() + BATCH_UNITS + 13)
    }

    fn unicode_keydown_units(events: &[INPUT]) -> Vec<u16> {
        events
            .iter()
            .filter_map(|event| {
                let ki = unsafe { event.Anonymous.ki };
                if ki.dwFlags.0 & KEYEVENTF_KEYUP.0 != 0
                    || ki.dwFlags.0 & KEYEVENTF_UNICODE.0 == 0
                {
                    return None;
                }
                Some(ki.wScan)
            })
            .collect()
    }

    fn run(text: &str, plan: Vec<Result<usize, &'static str>>) -> (Injection, usize) {
        let mut script = Script { calls: 0, plan };
        let out = type_text_with(text, |buf, units, header| script.send(buf, units, header));
        (out, script.calls)
    }

    fn run_with_batch(
        text: &str,
        batch_units: usize,
        plan: Vec<Result<usize, &'static str>>,
    ) -> (Injection, usize) {
        let mut script = Script { calls: 0, plan };
        let out = type_text_with_batch_units(text, batch_units, |buf, units, header| {
            script.send(buf, units, header)
        });
        (out, script.calls)
    }

    /// 正常情况：整段都提交成功，没有任何错误
    #[test]
    fn full_injection_reports_every_unit() {
        let (out, calls) = run("你好世界", vec![]);
        assert_eq!(out.committed, 4);
        assert!(out.error.is_none());
        assert_eq!(calls, 1, "4 个字一批就发完了");
    }

    /// 第一批 59 单元、后续 64 单元，以及 59 / 60 / 59+64 / 59+64+1 边界。
    #[test]
    fn batch_boundaries_follow_utf16_units() {
        let first = first_batch_units();
        assert_eq!(first, 59, "BATCH_UNITS = 64 时第一批应装 59 个单元");
        for (units, expected_calls) in [
            (first, 1usize),
            (first + 1, 2),
            (first + BATCH_UNITS, 2),
            (first + BATCH_UNITS + 1, 3),
        ] {
            let text = "字".repeat(units);
            let (out, calls) = run(&text, vec![]);
            assert_eq!(out.committed, units, "units={units} 的 committed 不对");
            assert!(out.error.is_none(), "units={units} 不应报错");
            assert_eq!(calls, expected_calls, "units={units} 的批次数不对");
        }
    }

    /// 回归（**重复打字**，报告第 4 条）：某一批整批被拒时，**已经进去的那一截
    /// 必须报出来** —— 调用方只有知道它，才能只补没进去的尾巴；不知道就会把
    /// 整段重粘一遍，目标程序里就出现两份同样的字。
    ///
    /// 用真正三批的文本：被拒的那批必须是**循环里**的那一批，不能落到收尾提交。
    #[test]
    fn a_rejected_batch_keeps_the_units_already_committed() {
        let first = first_batch_units();
        let text = three_batch_text();
        let (out, calls) = run(&text, vec![Ok(first), Err("被 UIPI 拦下")]);
        assert_eq!(
            out.committed, first,
            "第一批已经进去的 {first} 个字必须报出来（旧实现直接丢成 0，上层就会整段重粘）"
        );
        assert!(out.error.is_some());
        assert_eq!(calls, 2, "被拒之后不许再发第三批");
    }

    /// 三批文本中最后一整批被拒：前两批（59 + 64）仍然如实计入 committed。
    #[test]
    fn a_rejected_final_batch_keeps_the_units_already_committed() {
        let first = first_batch_units();
        let text = three_batch_text();
        let (out, calls) = run(
            &text,
            vec![Ok(first), Ok(BATCH_UNITS), Err("被 UIPI 拦下")],
        );
        assert_eq!(out.committed, first + BATCH_UNITS);
        assert!(out.error.is_some());
        assert_eq!(calls, 3, "三批都应发出，第三批被拒");
    }

    /// 批内部分成功：后面的批次**绝不能再发** —— 否则没进去的那段会变成
    /// "中间的空洞"，而调用方只会把尾巴重粘（尾巴逻辑的前提是"缺的一定在末尾"），
    /// 结果就是前后错位、重复打字。
    #[test]
    fn a_partial_batch_stops_further_batches() {
        let first = first_batch_units();
        let text = three_batch_text();
        let (out, calls) = run(&text, vec![Ok(first), Ok(4)]);
        assert_eq!(
            out.committed,
            first + 4,
            "前缀 = 第一批 + 第二批进去的 4 个"
        );
        assert!(out.error.is_some(), "批内部分成功也要报失败");
        assert_eq!(calls, 2, "第三批绝不能发出去");
    }

    /// 最后一批只进去一部分：缺的正好在尾巴上，按"部分成功"报（不是错误），
    /// 由调用方补粘尾巴
    #[test]
    fn a_partial_final_batch_is_a_partial_success() {
        let first = first_batch_units();
        let text: String = "字".repeat(first + 9); // 两批
        let (out, calls) = run(&text, vec![Ok(first), Ok(2)]);
        assert_eq!(out.committed, first + 2);
        assert!(
            out.error.is_none(),
            "最后一批的缺口在尾巴上，是部分成功，不该当成失败"
        );
        assert_eq!(calls, 2);
    }

    /// `\r` 不产生按键事件：不占 UTF-16 单元，也不应把正好达到第一批上限的文本多切一批。
    #[test]
    fn carriage_return_does_not_occupy_a_unit() {
        let first = first_batch_units();
        // 会按键的单元 = (first - 2) 个汉字 + 1 个换行 + 1 个汉字 = first（`\r` 不算）
        let text = format!("{}\r\n字", "字".repeat(first - 2));
        assert_eq!(typeable_units(&text), first);
        let (out, calls) = run(&text, vec![]);
        assert_eq!(out.committed, first);
        assert!(out.error.is_none());
        assert_eq!(calls, 1, "`\\r` 不计单元时正好 first 单元，不应多切一批");
    }

    /// 测试接收端：安装后真实注入路径必须全部走假接收端，事件数量与顺序正确。
    #[test]
    fn test_sink_intercepts_without_touching_real_send_input() {
        let _guard = test_sink::install();
        assert!(test_sink::is_installed());
        assert!(test_sink::record(&[]), "先确认假接收端确实已生效");
        test_sink::clear();

        let out = type_text("你a");
        assert!(out.is_complete(2));
        let events = test_sink::take().expect("应记录事件");
        let header = crate::hotkey::MODIFIERS.len();
        assert_eq!(events.len(), header + 4, "11 个重置 + 2 单元 × 2 事件");
        for event in &events[..header] {
            let (_, flags) = key_of(event);
            assert_ne!(
                flags & KEYEVENTF_KEYUP.0,
                0,
                "开头必须是修饰键重置 KEYUP"
            );
        }
        let tail: Vec<(u16, u32)> = events[header..]
            .iter()
            .map(|event| {
                let ki = unsafe { event.Anonymous.ki };
                (ki.wScan, ki.dwFlags.0)
            })
            .collect();
        assert_eq!(
            tail,
            vec![
                (0x4F60, KEYEVENTF_UNICODE.0),
                (0x4F60, KEYEVENTF_UNICODE.0 | KEYEVENTF_KEYUP.0),
                (0x61, KEYEVENTF_UNICODE.0),
                (0x61, KEYEVENTF_UNICODE.0 | KEYEVENTF_KEYUP.0),
            ],
            "事件顺序应是 你↓ 你↑ a↓ a↑"
        );
        assert_eq!(
            test_sink::take().expect("第二次 take 应返回空列表").len(),
            0,
            "take 后接收端应清空但保持安装"
        );
        assert_eq!(test_sink::take_batches(), Some(vec![header + 4]));

        // clear 同时清空事件与批次记录，之后可继续记录
        let _ = type_text("b");
        assert_eq!(test_sink::take_batches(), Some(vec![header + 2]));
        test_sink::clear();
        assert!(test_sink::take().unwrap().is_empty());
        assert!(test_sink::take_batches().unwrap().is_empty());
    }

    /// Guard 释放后接收端自动卸载，恢复原有未安装行为。
    #[test]
    fn test_sink_guard_drop_restores_uninstalled_behavior() {
        {
            let _guard = test_sink::install();
            assert!(test_sink::is_installed());
            assert!(test_sink::record(&[]));
            assert_eq!(test_sink::take_batches(), Some(vec![0]));
        }
        assert!(!test_sink::is_installed());
        assert!(!test_sink::record(&[]), "Guard 释放后不应再拦截");
        assert!(test_sink::take().is_none());
        assert!(test_sink::take_batches().is_none());
    }

    /// 测试接收端按线程隔离：子线程的安装/记录不影响主线程。
    #[test]
    fn test_sink_is_thread_local() {
        let _guard = test_sink::install();
        let child = std::thread::spawn(|| {
            assert!(!test_sink::is_installed(), "子线程不应共享主线程接收端");
            assert!(!test_sink::record(&[]), "未安装的子线程 record 必须返回 false");
            let _child_guard = test_sink::install();
            let out = type_text("b");
            assert!(out.is_complete(1));
            (
                test_sink::take().map(|events| events.len()),
                test_sink::take_batches(),
            )
        });
        let (child_events, child_batches) = child.join().unwrap();
        let expected = crate::hotkey::MODIFIERS.len() + 2;
        assert_eq!(child_events, Some(expected));
        assert_eq!(child_batches, Some(vec![expected]));
        assert!(
            test_sink::take().unwrap().is_empty(),
            "子线程记录不能污染主线程接收端"
        );
        assert!(test_sink::take_batches().unwrap().is_empty());
    }

    /// Emoji / 生僻字代理对跨批次边界：UTF-16 单元序列必须原样连续，不被批次切断丢弃。
    #[test]
    fn surrogate_pairs_crossing_batch_boundary_keep_utf16_order() {
        let _guard = test_sink::install();
        let header = crate::hotkey::MODIFIERS.len();
        let first = first_batch_units();

        // 30 个 emoji = 60 单元：第一批 59 单元恰好落在第 30 个代理对中间
        let emoji = "🙂".repeat(30);
        assert_eq!(typeable_units(&emoji), 60);
        assert!(type_text(&emoji).is_complete(60));
        let events = test_sink::take().unwrap();
        assert_eq!(
            unicode_keydown_units(&events),
            emoji.encode_utf16().collect::<Vec<_>>(),
            "跨批次的代理对 UTF-16 单元顺序必须保持连续"
        );
        assert_eq!(
            test_sink::take_batches(),
            Some(vec![header + first * 2, 2]),
            "第一批 59 单元，第二批把剩余 1 个低代理单元送完"
        );

        // 32 个生僻字 = 64 单元：第一批 59，第二批剩余 5 单元
        test_sink::clear();
        let rare = "𠮷".repeat(32);
        assert_eq!(typeable_units(&rare), 64);
        assert!(type_text(&rare).is_complete(64));
        let events = test_sink::take().unwrap();
        assert_eq!(
            unicode_keydown_units(&events),
            rare.encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(test_sink::take_batches(), Some(vec![header + first * 2, 10]));
    }

    /// 退格批次：第一批（含修饰键重置）为 59 单元，后续批次严格 64 单元（128 事件），
    /// 不能把第一批的 header 偏移算进后续批次导致 70 单元。
    #[test]
    fn backspace_batches_use_first_59_then_64_units() {
        let _guard = test_sink::install();
        let header = crate::hotkey::MODIFIERS.len();
        let first = first_batch_units();
        assert_eq!(first, 59);

        backspace(first).unwrap();
        assert_eq!(
            test_sink::take_batches(),
            Some(vec![header + first * 2]),
            "第一批应装 59 个退格 + 11 个修饰键重置"
        );

        test_sink::clear();
        let count = first + BATCH_UNITS + 1;
        backspace(count).unwrap();
        let batches = test_sink::take_batches().unwrap();
        assert_eq!(batches, vec![header + first * 2, 128, 2], "59 / 64 / 1 单元");
        let events = test_sink::take().unwrap();
        assert_eq!(events.len(), batches.iter().sum::<usize>());
        let backs = events
            .iter()
            .filter(|event| {
                let ki = unsafe { event.Anonymous.ki };
                ki.dwFlags.0 & KEYEVENTF_KEYUP.0 == 0 && ki.wVk == VK_BACK
            })
            .count();
        assert_eq!(backs, count, "VK_BACK 按下次数必须等于请求退格数");
    }

    /// 16/32/64 三种批大小走同一套分批逻辑：第一批容量、后续批次容量与边界正确。
    #[test]
    fn batch_boundaries_for_16_32_64_use_same_logic() {
        for batch_units in [16usize, 32, 64] {
            let first = first_batch_units_for(batch_units);
            for (units, expected_calls) in [
                (first, 1usize),
                (first + 1, 2),
                (first + batch_units, 2),
                (first + batch_units + 1, 3),
            ] {
                let text = "字".repeat(units);
                let (out, calls) = run_with_batch(&text, batch_units, vec![]);
                assert_eq!(
                    out.committed, units,
                    "batch={batch_units} units={units} committed"
                );
                assert!(out.error.is_none(), "batch={batch_units} units={units}");
                assert_eq!(
                    calls, expected_calls,
                    "batch={batch_units} units={units} calls"
                );
            }
        }
    }

    /// 16/32/64 下部分提交与整批失败都必须停止后续发送，committed 准确。
    #[test]
    fn partial_and_failed_batches_stop_for_16_32_64() {
        for batch_units in [16usize, 32, 64] {
            let first = first_batch_units_for(batch_units);
            let text = "字".repeat(first + batch_units + 13);

            let (out, calls) = run_with_batch(&text, batch_units, vec![Ok(first), Ok(4)]);
            assert_eq!(out.committed, first + 4, "batch={batch_units} part success");
            assert!(out.error.is_some(), "batch={batch_units}");
            assert_eq!(calls, 2, "batch={batch_units} 部分成功后不得再发");

            let (out, calls) =
                run_with_batch(&text, batch_units, vec![Ok(first), Err("被拦截")]);
            assert_eq!(out.committed, first, "batch={batch_units} reject prefix");
            assert!(
                out.error
                    .as_ref()
                    .is_some_and(|e| e.to_string().contains("被拦截")),
                "batch={batch_units} 应保留失败原因"
            );
            assert_eq!(calls, 2, "batch={batch_units} 失败后不得再发");

            // 三批文本的最后一批部分成功：无 error，但 committed 少于期望
            let tail_text = "字".repeat(first + batch_units + 3);
            let (out, calls) = run_with_batch(
                &tail_text,
                batch_units,
                vec![Ok(first), Ok(batch_units), Ok(2)],
            );
            let expected = first + batch_units + 3;
            assert_eq!(out.committed, expected - 1, "batch={batch_units} final partial");
            assert!(out.error.is_none(), "batch={batch_units}");
            assert_eq!(calls, 3, "batch={batch_units}");
        }
    }

    /// 非法批大小必须立即返回错误，不进入分批循环、不调用发送。
    #[test]
    fn invalid_batch_sizes_return_error_without_sending() {
        assert_eq!(BATCH_UNITS, 64, "生产默认批大小保持 64");
        for bad in [0usize, (1 << 16) + 1, usize::MAX] {
            let mut calls = 0usize;
            let out = type_text_with_batch_units("你好", bad, |buf, _, _| {
                calls += 1;
                buf.clear();
                Ok(1)
            });
            assert_eq!(out.committed, 0, "bad={bad}");
            assert!(out.error.is_some(), "bad={bad}");
            assert_eq!(calls, 0, "bad={bad} 不应发送");
        }
    }

    /// 16/32/64 下 Emoji/生僻字 UTF-16 顺序完全一致，且真实批次事件数与调用次数一致。
    #[test]
    fn batch_sizes_preserve_utf16_order_and_batch_event_counts() {
        let _guard = test_sink::install();
        let header = crate::hotkey::MODIFIERS.len();
        let text = "A你🙂𠮷b".repeat(30);
        let expected_units: Vec<u16> = text.encode_utf16().collect();
        assert_eq!(expected_units.len(), typeable_units(&text));
        for batch_units in [16usize, 32, 64] {
            test_sink::clear();
            let mut calls = 0usize;
            let out = type_text_with_batch_for_bench(&text, batch_units, |buf, units, h| {
                calls += 1;
                flush_batch_for_bench(buf, units, h)
            });
            assert_eq!(out.committed, expected_units.len(), "batch={batch_units}");
            assert!(out.error.is_none(), "batch={batch_units}");
            let events = test_sink::take().unwrap();
            assert_eq!(
                unicode_keydown_units(&events),
                expected_units,
                "batch={batch_units} 的 UTF-16 顺序必须原样保持"
            );
            let batches = test_sink::take_batches().unwrap();
            assert_eq!(batches.len(), calls, "batch={batch_units} 调用次数=实际批次数");

            let first = first_batch_units_for(batch_units);
            let mut left = expected_units.len();
            let mut expected_batches = Vec::new();
            let first_take = left.min(first);
            if first_take > 0 {
                expected_batches.push(header + first_take * 2);
                left -= first_take;
            }
            while left > 0 {
                let take = left.min(batch_units);
                expected_batches.push(take * 2);
                left -= take;
            }
            assert_eq!(batches, expected_batches, "batch={batch_units} 批次大小");
        }
    }

    /// 模拟焦点丢失（发送闭包返回错误）后，后续批次必须立即停止发送。
    #[test]
    fn focus_loss_stops_further_batches_for_16_32_64() {
        for batch_units in [16usize, 32, 64] {
            let first = first_batch_units_for(batch_units);
            let text = "字".repeat(first + batch_units + 13);
            let mut calls = 0usize;
            let mut foreground = true;
            let out = type_text_with_batch_units(&text, batch_units, |buf, units, _| {
                if !foreground {
                    return Err(anyhow!("前台窗口已变化，中止后续批次"));
                }
                calls += 1;
                buf.clear();
                foreground = false; // 模拟第一批发送后焦点丢失
                Ok(units)
            });
            assert_eq!(calls, 1, "batch={batch_units} 焦点丢失后不得再发下一批");
            assert_eq!(out.committed, first, "batch={batch_units}");
            assert!(
                out.error
                    .as_ref()
                    .is_some_and(|e| e.to_string().contains("前台")),
                "batch={batch_units} 应保留焦点丢失原因"
            );
        }
    }
}
