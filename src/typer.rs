//! 边说话边打字。
//!
//! 语音识别的中间结果会不断被修正（同音字、标点、断句），所以不能简单地"来一段打一段"。
//! 成熟输入法的做法是维护两个状态：
//!   - `sent`：已经打进目标程序的文本
//!   - `desired`：当前期望的文本（已定稿部分 + 当前句的中间结果）
//!
//! 每次中间结果更新时，取 `sent` 与 `desired` 的最长公共前缀，
//! 把 `sent` 多出来的尾巴用退格删掉，再补打新的尾巴。
//! 这样：文本变长时只补打增量，识别结果被修正时也只回退/重打被改动的部分。

use anyhow::{anyhow, Result};

use crate::injector;

/// sent → desired 需要做的编辑动作
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    /// 需要退格的字符数
    pub backspaces: usize,
    /// 需要补打的文本
    pub append: String,
}

impl Diff {
    pub fn is_noop(&self) -> bool {
        self.backspaces == 0 && self.append.is_empty()
    }
}

pub fn diff(sent: &str, desired: &str) -> Diff {
    if sent == desired {
        return Diff {
            backspaces: 0,
            append: String::new(),
        };
    }
    // 绝大多数识别文本不含 `\r`：直接按 UTF-8 字节找公共前缀（等于 memcmp），
    // 只复制真正要补打的尾巴，不分配整段 Vec<char>。
    if !sent.contains('\r') && !desired.contains('\r') {
        return diff_without_cr(sent, desired);
    }
    diff_ignoring_cr(sent, desired)
}

/// 无 `\r` 的快速路径：公共前缀按字节比较，再回退到字符边界。
fn diff_without_cr(sent: &str, desired: &str) -> Diff {
    let a = sent.as_bytes();
    let b = desired.as_bytes();
    let n = a.len().min(b.len());
    let mut i = 0usize;
    while i < n && a[i] == b[i] {
        i += 1;
    }
    // 不同多字节字符可能共享部分 UTF-8 前导字节（如“你/他”），必须退回到字符边界再切片
    while i > 0 && !sent.is_char_boundary(i) {
        i -= 1;
    }
    Diff {
        // 退格数按 **UTF-16 编码单元** 数（关键：与注入口径一致）。
        // 注入是把文本按编码单元送进去的（一个代理对拆成两次 unicode 事件），
        // 删除就必须按同一口径数：按「字符」数会让生僻字/emoji 少退一位，
        // 在目标程序里留下半个代理对（乱码）。
        backspaces: sent[i..].chars().map(key_units).sum(),
        append: desired[i..].to_string(),
    }
}

/// 含 `\r` 的慢路径：逐字符比较并忽略不产生按键事件的 `\r`（`\r\n` 与 `\n` 等价）。
/// 不分配 `Vec<char>`；只有真正含 `\r` 的文本才走这里。
fn diff_ignoring_cr(sent: &str, desired: &str) -> Diff {
    let mut s_iter = sent.char_indices().filter(|(_, c)| *c != '\r').peekable();
    let mut d_iter = desired
        .char_indices()
        .filter(|(_, c)| *c != '\r')
        .peekable();
    let (s_cut, d_cut) = loop {
        match (s_iter.peek().copied(), d_iter.peek().copied()) {
            (Some((_, sc)), Some((_, dc))) if sc == dc => {
                s_iter.next();
                d_iter.next();
            }
            (Some((si, _)), Some((di, _))) => break (si, di),
            (Some((si, _)), None) => break (si, desired.len()),
            (None, Some((di, _))) => break (sent.len(), di),
            (None, None) => break (sent.len(), desired.len()),
        }
    };
    Diff {
        // `\r` 的 key_units 本来就是 0，一起算不影响
        backspaces: sent[s_cut..].chars().map(key_units).sum(),
        append: desired[d_cut..].chars().filter(|c| *c != '\r').collect(),
    }
}

/// 一个字符会占几个 UTF-16 编码单元（`\r` 不产生任何按键事件，算 0）
fn key_units(ch: char) -> usize {
    if ch == '\r' {
        0
    } else {
        ch.len_utf16()
    }
}

/// 退格成功后把 `sent` 截短到目标程序里真正剩下的前缀：
/// 按 UTF-16 编码单元从尾部扣掉 `units` 个（`\r` 不占单元）。
/// 只从尾部往回走 `units` 个单元，不再重新扫描整段文本。
fn truncate_sent_by_units(sent: &mut String, units: usize) {
    if units == 0 {
        return;
    }
    let mut removed = 0usize;
    let mut cut = sent.len();
    for (i, c) in sent.char_indices().rev() {
        let u = key_units(c);
        if u == 0 {
            if removed < units {
                cut = i;
            }
            continue;
        }
        if removed + u > units {
            break;
        }
        removed += u;
        cut = i;
        if removed == units {
            break;
        }
    }
    sent.truncate(cut);
}

/// 取消时应该退格多少次：测试模式/切走窗口一律不退，否则按已打进去的单元数退。
fn cancel_units(muted: bool, away: bool, sent: &str) -> usize {
    if muted || away {
        0
    } else {
        sent.chars().map(key_units).sum()
    }
}

/// 决定本次到底要不要输入、输入什么。`None` = 一个字符都不输入。
///
/// `blocked`（= `LiveTyper::blocked()`）覆盖三种"绝不能输入"的情形：
/// - 测试模式：结果只回显到设置窗，一个字符都不许往外写；
/// - 运行中被放弃（录音途中切走了窗口）：`sent` 记的是打在**旧窗口**里的字，
///   对它做退格会删掉新窗口里主人的内容 —— 这正是"退格不打错窗口"要防的事；
/// - 此前注入已失败：不反复重试、不重复报错。
fn plan(blocked: bool, sent: &str, desired: &str) -> Option<Diff> {
    if blocked {
        return None;
    }
    let planned = diff(sent, desired);
    (!planned.is_noop()).then_some(planned)
}

pub struct LiveTyper {
    sent: String,
    /// 是否边说话边打字（来自设置）
    pub enabled: bool,
    /// 注入失败的原因，失败后不再重试，避免反复报错
    pub failure: Option<String>,
    /// 此刻是否不在"按住快捷键时的那个窗口"里 —— 在别处时既不做实时输入，
    /// 收尾也一个字不打（见 `guard`）
    away: bool,
    /// 测试模式：结果只回显到设置窗，任何情况下都不注入（见 `muted`）
    muted: bool,
    /// 开始录音时的前台窗口。之后每次输入前都要拿当前窗口跟它核对
    watch: Option<isize>,
    /// 退格中途失败过：目标窗口里到底删掉了多少无法确认，取消时不再盲目退格
    backspace_failed: bool,
}

impl LiveTyper {
    /// `watch` = 开始录音那一刻的前台窗口（`session::foreground_window()`）。
    pub fn new(enabled: bool, watch: Option<isize>) -> Self {
        Self {
            sent: String::new(),
            enabled,
            failure: None,
            away: false,
            muted: false,
            watch,
            backspace_failed: false,
        }
    }

    /// 测试模式专用：结果只回显到设置窗，**任何情况下都不注入一个字符**。
    ///
    /// 不能拿 `new(false, _)` 凑合：那个 `enabled=false` 的含义是「这次不边说话边打字」，
    /// 收尾的 `finish` 仍然要一次性把全文打出去（那正是关掉实时输入时的正常行为）。
    /// 测试模式需要的是更强的一条契约 —— 连收尾也不许输入，否则结果会打进
    /// 设置窗背后的那个程序里。
    pub fn muted() -> Self {
        Self {
            muted: true,
            ..Self::new(false, None)
        }
    }

    /// 本次会话是否完全禁止注入
    fn blocked(&self) -> bool {
        self.muted || self.away || self.failure.is_some()
    }

    /// 每次准备输入之前核对前台窗口：不在"按住快捷键时的那个窗口"里就整体停掉。
    ///
    /// 为什么把它做成「每次输入前必须上报当前窗口」的**必填参数**（而不是一个
    /// 可选的外部检查）：漏掉一次校验，补打和退格就会落到别的程序里。这个坑
    /// 已经踩过两次 —— 第一次是收尾没校验，第二次是「实时阶段校验了、收尾忘了」。
    /// 现在 `sync` / `finish` 的签名逼着调用方每次都报一次，漏不掉。
    ///
    /// 切走是**可恢复的**：主人切出去看一眼再切回来，就继续对 `sent` 里记的内容
    /// 做差分。以前这里是一次性置位、永不复位，于是"切出去又切回来"这一下就把
    /// 整段识别结果丢掉了。
    ///
    /// **但"同一个窗口"不等于"同一个插入点"**（这条限制必须写明白，别被上一段的
    /// "可恢复"骗了）：主人切走期间只要在那个窗口里点过一下，或者切回来时点在
    /// 句子中间，插入点就换了地方 —— 而我们退格是按"从末尾退 N 个单元"算的，
    /// 那一下删掉的就是新插入点左边的字。要彻底解决得每次核对插入符位置
    /// （`GetGUIThreadInfo` 的 `hwndCaret`/`rcCaret`），但 Chrome/Electron 这类
    /// 目标压根不给插入符信息（实测，见 docs/剪贴板兜底修复报告.md），做了也只能
    /// 覆盖一部分目标。当前取舍：保住"切回来还能接着打"，接受这一种误删。
    /// （真正绝不能做的只有一件事：往**别的**窗口写字或退格。）
    pub fn guard(&mut self, now: Option<isize>) {
        // 句柄读不到时不判定：不能因为读不到句柄就把主人的输入停掉。
        // 这不是"不设防"——`watch` 只在确认过焦点已离开本程序时才记下来
        // （见 `session::wait_for_foreign_foreground`），"把自己的窗口误记成目标"
        // 这件事从源头堵住了。
        let (Some(watch), Some(now)) = (self.watch, now) else {
            return;
        };
        let away = watch != now;
        if away == self.away {
            return;
        }
        self.away = away;
        if away {
            crate::log::log("主人切到了别的窗口，暂停本次自动输入");
        } else {
            crate::log::log("主人回到原窗口，恢复本次自动输入");
        }
    }

    /// 实时阶段调用：把目标程序里的文本调整成 `desired`。
    /// 关闭实时输入时什么都不做（不记账），避免收尾时误以为已经打过字。
    ///
    /// `now` = 此刻的前台窗口，每次都要传（见 `guard`）。
    pub fn sync(&mut self, desired: &str, now: Option<isize>) -> Result<()> {
        self.guard(now);
        if !self.enabled {
            return Ok(());
        }
        match plan(self.blocked(), &self.sent, desired) {
            Some(planned) => self.execute(planned, desired),
            None => Ok(()),
        }
    }

    /// 会话收尾调用：把目标程序里的文本对账成最终识别结果。
    ///
    /// 返回 `Result<bool>`，三态的含义是调用方（`session`）必须区别对待的：
    /// - `Ok(true)`：文本已交付到目标程序，**或**本来就处于正确状态、无需输入；
    /// - `Ok(false)`：本次**放弃输入**（主人切到了别的窗口）—— 一个字都没写进去，
    ///   调用方必须改用剪贴板交付，否则主人这句话就凭空消失了；
    /// - `Err(_)`：注入失败（管理员窗口、被拦……），由会话把完整结果留到剪贴板供主人手动粘贴。
    ///
    /// `now` = 此刻的前台窗口。**这一步不能省**：主人松手之后、收尾之前完全
    /// 可能又切走了窗口（等最终结果时尤其容易），此刻补打和退格都会落到别人家。
    pub fn finish(&mut self, desired: &str, now: Option<isize>) -> Result<bool> {
        self.guard(now);
        // 之前某一步注入已经失败 → 之后一个字都不再输入（避免反复报错），
        // 但**必须把原因抛出去**：调用方正是靠这个 Err 把整段结果放进剪贴板的。
        // 这里要是返回 Ok，主人刚说的话两条路都走不通 —— 既不进目标程序、
        // 也不进剪贴板，直接丢掉。
        if let Some(reason) = &self.failure {
            // 中途失败时目标窗口里可能留着半句话（已经打进去、退格又删不掉的那截）：
            // 说出来，主人才知道要去检查一下，而不是只看到"结果在剪贴板里"。
            let leftover = if self.sent.is_empty() {
                ""
            } else {
                "（目标窗口里可能残留半句话，请检查）"
            };
            return Err(anyhow!("{reason}{leftover}"));
        }
        // 测试模式：结果只回显在设置窗里，「永不外打」是软件对主人的承诺。
        // 返回 true 表示"无需（也严禁）再由调用方兜底" —— 这条路绝不许碰剪贴板。
        if self.muted {
            return Ok(true);
        }
        // 主人切走了窗口：退格会删掉别的窗口里的内容、整段重打也是打错地方，
        // 所以一个字都不输入。返回 false，让调用方把完整结果放进剪贴板 ——
        // 这是此刻唯一安全的交付方式（既不动别人的窗口，又把文字交到主人手上）。
        if self.away {
            return Ok(false);
        }
        match plan(self.blocked(), &self.sent, desired) {
            Some(planned) => {
                self.execute(planned, desired)?;
                Ok(true)
            }
            // 已经就是期望的状态，无需任何输入
            None => Ok(true),
        }
    }

    /// 取消本次录音：把已经实时打进去的字退格删掉，并清空记账。
    ///
    /// 测试模式、中途切走了窗口这两种情况**不做退格**（测试模式承诺永不外打、
    /// 切走窗口时退格会删到别人家的内容）。之前注入失败过时，目标窗口里可能
    /// 已经打进去了前半句，尽力把 `sent` 里记的那部分退格删掉，不能留下半句话。
    pub fn cancel(&mut self, now: Option<isize>) {
        self.guard(now);
        let units = cancel_units(self.muted, self.away || self.backspace_failed, &self.sent);
        if self.muted || self.away || self.backspace_failed {
            self.sent.clear();
            return;
        }
        if units > 0 {
            if let Err(e) = injector::backspace(units) {
                crate::log::log(format!("取消录音时删除已输入文字失败：{e}"));
            }
        }
        self.sent.clear();
    }

    fn execute(&mut self, planned: Diff, desired: &str) -> Result<()> {
        let started = std::time::Instant::now();
        if planned.backspaces > 0 {
            // 退格失败**不做**粘贴兜底：删不掉的旧尾巴还留在目标程序里，
            // 再粘一段上去只会得到一段错的文本。留给会话收尾处理 ——
            // 那里会把完整结果放进剪贴板。
            if let Err(e) = injector::backspace(planned.backspaces) {
                // 退格没成功：旧尾巴还留在目标窗口里，把它记回 sent 便于收尾提示
                // 主人检查残留（此时 sent 仍是已打进去的旧文本）。
                self.failure = Some(e.to_string());
                self.backspace_failed = true;
                return Err(e);
            }
        }
        // 退格成功后，目标窗口里只剩 `desired` 的公共前缀部分；先按实际删掉后的
        // 文本记账，哪怕后面的补打失败，取消时也不会去退格已经不存在的内容。
        if planned.backspaces > 0 {
            truncate_sent_by_units(&mut self.sent, planned.backspaces);
            // 与旧的 common_prefix 口径一致：\r 不产生按键，残留记账里不再保留 \r
            if self.sent.contains('\r') {
                self.sent.retain(|c| c != '\r');
            }
        }
        if !planned.append.is_empty() {
            let expected = injector::typeable_units(&planned.append);
            let result = injector::type_text(&planned.append);
            // 只有"实际提交数 == 期望数"才算整段打进目标程序，这时才记账。
            if !result.is_complete(expected) {
                // 不管是"只进去一部分"还是"整批被拒"，都记下真实失败原因并停止继续注入。
                // `Injection` 里带着"从开头连续进去了多少"，
                // 所以这里不会再出现"整段重粘 → 目标程序里两份同样的字"（报告第 4 条：
                // 跨批次的部分成功以前正是在这条路上被丢掉的）。完整识别结果由会话收尾
                // 放进剪贴板，主人按 Ctrl+V 即可补上；不再自动模拟 Ctrl+V。
                let e = match result.error {
                    Some(e) => e,
                    None => anyhow!("逐字注入只提交了 {}/{} 个字符", result.committed, expected),
                };
                self.failure = Some(e.to_string());
                // 记下真正打进去的那一截，取消时才能把残留一起删掉
                if result.committed > 0 {
                    let mut typed = String::new();
                    let mut units = 0usize;
                    for ch in planned.append.chars() {
                        if units >= result.committed {
                            break;
                        }
                        typed.push(ch);
                        units += key_units(ch);
                    }
                    self.sent.push_str(&typed);
                }
                return Err(e);
            }
        }
        // 复用已有容量：实时输入每次中间结果都会走到这里，避免反复分配整段文本
        self.sent.clear();
        self.sent.push_str(desired);

        // 只记录异常缓慢的那几次，正常情况（几百微秒）不写日志。
        // 排查"打字卡顿"时这里就是客观数据。
        let ms = started.elapsed().as_millis();
        if ms >= 80 {
            crate::log::log(format!(
                "实时输入偏慢：{ms}ms（退格 {} 字，补打 {} 字）",
                planned.backspaces,
                planned.append.chars().count()
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::injector::test_sink;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VK_BACK, VK_RETURN,
    };

    // 约定：这里的用例**不允许**真的走到 `injector` 去。注入会打到当前前台窗口
    // （跑 `cargo test` 时就是你的终端），所以每个用例都必须先让 `blocked()`
    // 为真，或者只走 `plan()`/`diff()` 这类纯函数。要构造"注入失败过"的状态，
    // 直接赋 `failure` 字段即可 —— 不要为了造这个态去真注入一次。

    #[test]
    fn appends_only_the_new_tail() {
        let d = diff("今天", "今天天气");
        assert_eq!(
            d,
            Diff {
                backspaces: 0,
                append: "天气".into()
            }
        );
    }

    #[test]
    fn rewrites_only_the_changed_character() {
        // 识别把"气"改成了"汽"：公共前缀是"今天天"，只需回退 1 个字再补 1 个字
        let d = diff("今天天气", "今天天汽");
        assert_eq!(
            d,
            Diff {
                backspaces: 1,
                append: "汽".into()
            }
        );
    }

    #[test]
    fn adds_punctuation_at_the_end() {
        // 定稿时补上句号：只补一个字符
        let d = diff("你好世界", "你好世界。");
        assert_eq!(
            d,
            Diff {
                backspaces: 0,
                append: "。".into()
            }
        );
    }

    #[test]
    fn noop_when_unchanged() {
        assert!(diff("一样", "一样").is_noop());
    }

    #[test]
    fn replaces_everything_when_prefix_differs() {
        let d = diff("错误内容", "正确内容");
        assert_eq!(d.backspaces, 4);
        assert_eq!(d.append, "正确内容");
    }

    #[test]
    fn surrogate_chars_count_as_two_units() {
        // 罕见字（代理对）按 UTF-16 编码单元算退格数：与注入口径一致，
        // 少退一位会在目标程序里留下半个代理对（乱码）
        let d = diff("a𠮷", "a");
        assert_eq!(d.backspaces, 2);
        assert!(d.append.is_empty());
    }

    /// 回归（生僻字/emoji 会留下乱码）：退格数必须按 **UTF-16 编码单元** 数，
    /// 与注入口径一致 —— 注入是把一个代理对拆成两次 unicode 事件送进去的，
    /// 删除也必须按同一口径数；按「字符」数会少退一位，目标程序里就留下半个
    /// 代理对（乱码）。`\r` 不产生任何按键事件，也不能算进去（算进去会多退
    /// 一位，删掉前一个字符）。
    #[test]
    fn backspaces_count_utf16_units_like_the_injector_does() {
        // 增补平面汉字（𠮷）在 UTF-16 里是 2 个单元 → 要退 2 次
        assert_eq!(diff("𠮷", "").backspaces, 2);
        assert_eq!(diff("a𠮷", "a").backspaces, 2, "生僻字要退满两个单元");
        // emoji 同样是代理对
        assert_eq!(diff("🙃", "").backspaces, 2);
        // 普通汉字/字母还是 1 位（别把常规路径改坏）
        assert_eq!(diff("你好", "你").backspaces, 1);
        assert_eq!(diff("abc", "ab").backspaces, 1);
        // 换行有按键事件（回车），要退；`\r` 没有，不能算
        assert_eq!(
            diff("a\r\nb", "a").backspaces,
            2,
            "\\n 和 b 各一位，\\r 不算"
        );
    }

    /// 回归（会把字打进别的程序那个 bug）：
    /// 人在别的窗口里时，`sent` 里记的是打在**原窗口**里的字。
    /// 收尾若照常做差分，就会先对新窗口退格（删掉主人的内容）再补打 ——
    /// 所以不在目标窗口里时收尾必须一个字符都不输入。
    #[test]
    fn away_session_plans_no_final_edit() {
        assert_eq!(
            plan(true, "今天天气", "今天天汽不错。"),
            None,
            "不在目标窗口时收尾绝不能输入（否则退格会砸到别的窗口）"
        );
    }

    /// 没在别的窗口里时，收尾照常给出差分（正常路径不能被这次修复误伤）
    #[test]
    fn normal_session_still_plans_the_final_edit() {
        assert_eq!(
            plan(false, "", "你好"),
            Some(Diff {
                backspaces: 0,
                append: "你好".into()
            })
        );
        assert_eq!(plan(false, "一样", "一样"), None, "无改动时不该做任何动作");
    }

    /// 回归（同一个动作却有两种结果）：关着「边说话边打字」时切走窗口，
    /// 整段文字照样会被打进新窗口 —— 而开着实时输入时是"一个字都不打"。
    ///
    /// 规则应该只有一条：按快捷键时盯着哪个窗口，字就只往那个窗口写。
    /// （关着实时输入时虽然还没往目标程序写过字，但把结果打进主人切过去的新窗口，
    /// 同样是"文字打到别处"。）
    #[test]
    fn switching_windows_stops_input_even_when_live_typing_was_off() {
        let mut t = LiveTyper::new(false, Some(100));
        t.guard(Some(200));
        assert!(t.away, "关着实时输入时切走窗口也应停止自动输入");
        t.finish("x", Some(200)).unwrap();
        assert!(t.sent.is_empty(), "整段文字被打进了主人切过去的那个窗口");
    }

    /// 切走只是**暂停**，不是报废：主人切出去看一眼再切回来，
    /// `sent` 里记的仍然正是原窗口里的那些字，继续对它做差分完全安全
    /// （`guard` 只改 `away`，从不碰 `sent` —— 恢复之所以安全就靠这一点）。
    ///
    /// 回归：以前这里是一次性置位、永不复位，于是"切出去又切回来"这一下
    /// 就把整段识别结果丢掉了 —— 屏幕上什么都没出现，正是主人报的那个现象。
    #[test]
    fn returning_to_the_original_window_resumes_typing() {
        let mut t = LiveTyper::new(true, Some(100));
        t.guard(Some(200));
        assert!(t.away, "切到别的窗口后应暂停");
        assert!(t.blocked(), "在别的窗口里时必须禁止注入");

        t.guard(Some(100));
        assert!(!t.away, "回到原窗口应恢复");
        assert!(!t.blocked(), "恢复后不应再禁止注入");
        assert!(t.enabled, "恢复不该动到主人的「边说话边打字」设置");
        assert!(t.sent.is_empty(), "单测里没注入过，sent 不该凭空出现内容");
    }

    /// 「一开始就没开实时输入」和「此刻不在目标窗口里」是两回事：
    /// 前者收尾仍要一次性把全文打出去，后者必须一个字都不输入。
    #[test]
    fn disabled_by_default_still_plans_its_final_edit() {
        // 在目标窗口里、只是没开实时输入：收尾照常给出"补打全文"的计划（这里只看计划，不真的注入）
        let t = LiveTyper::new(false, Some(100));
        assert!(!t.blocked(), "只是没开实时输入，不该被判定成禁止注入");
        assert_eq!(
            plan(t.blocked(), &t.sent, "你好"),
            Some(Diff {
                backspaces: 0,
                append: "你好".into()
            })
        );
    }

    /// 回归（实时输入会把字/退格打到别的程序里）：
    /// 前台窗口一旦变了，就必须停止实时输入，并按"收尾也不许输入"处理。
    #[test]
    fn guard_stops_typing_after_the_window_changes() {
        let mut t = LiveTyper::new(true, Some(100));
        t.guard(Some(200));
        assert!(t.away, "切到别的窗口后必须停止实时输入");
    }

    /// 同一个窗口时不能误伤：实时输入要照常工作
    #[test]
    fn guard_keeps_typing_in_the_same_window() {
        let mut t = LiveTyper::new(true, Some(100));
        t.guard(Some(100));
        assert!(t.enabled, "同一个窗口不该被停用");
        assert!(!t.away);
    }

    /// 拿不到窗口句柄时不拦：不能因为读不到句柄就把主人的输入停掉
    #[test]
    fn guard_does_not_block_when_handles_are_unknown() {
        for (start, now) in [(None, Some(200)), (Some(100), None), (None, None)] {
            let mut t = LiveTyper::new(true, start);
            t.guard(now);
            assert!(
                t.enabled,
                "句柄未知时不应停用实时输入（start={start:?}, now={now:?}）"
            );
        }
    }

    /// 回归（收尾前没有重新核对前台窗口 → 补打/退格落到别的程序里）：
    /// 主人松手之后、收尾之前又切走了窗口，此时 `sent` 记的是打在**旧窗口**里的字。
    /// `finish` 必须自己重新核对一次当前前台窗口，切走了就一个字都不输入。
    ///
    /// 探针用单字符：万一将来有人把这次校验删掉，也只会漏出一个 "x"。
    #[test]
    fn finish_rechecks_the_target_window() {
        let mut t = LiveTyper::new(true, Some(100));
        t.finish("x", Some(200)).unwrap();
        assert!(
            t.sent.is_empty(),
            "收尾没有重新核对前台窗口，把字打进了主人切过去的那个程序"
        );
    }

    /// 同一条校验也必须长在 `sync` 上：实时阶段主人切走之后，
    /// 下一条中间结果照样不能往新窗口里打字。
    #[test]
    fn sync_rechecks_the_target_window() {
        let mut t = LiveTyper::new(true, Some(100));
        t.sync("x", Some(200)).unwrap();
        assert!(t.sent.is_empty(), "实时阶段切走窗口后仍在打字");
    }

    /// 回归（「测试识别」会把结果打进别的程序）：
    /// 软件承诺「测试模式永不外打」——结果只回显在设置窗里。
    /// 之前测试模式是用 `LiveTyper::new(false, _)` 表示的，但 `finish` 故意不看
    /// `enabled`（那是给「关掉实时输入」用的），于是收尾照样把整段文字注了出去。
    /// 所以测试模式必须是一个独立的、任何情况下都不注入的状态。
    #[test]
    fn muted_session_never_types() {
        let mut t = LiveTyper::muted();
        t.sync("你好", Some(100)).unwrap();
        assert!(t.sent.is_empty(), "测试模式的实时阶段不应注入任何字符");
        // 探针用单字符：万一将来有人改坏了 muted，也只会漏出一个 "x"
        t.finish("x", Some(100)).unwrap();
        assert!(
            t.sent.is_empty(),
            "测试模式的收尾仍然注入了字符（会打进设置窗后面的程序）"
        );
    }

    /// 回归（会把整段识别结果丢掉）：注入失败过之后，`finish` 必须**报错**，
    /// 而不是返回一个"什么都不做"的 Ok。
    ///
    /// 调用方 `session` 是靠 `Err` 才把整段结果放进剪贴板的（`hand_off_to_clipboard`）。
    /// 之前 `finish` 走 `plan(blocked())`，而 `blocked()` 把已失败也算作禁止注入，
    /// 于是它安静地返回 Ok —— 结果既不进目标程序也不进剪贴板，主人的话直接消失。
    ///
    /// 这里直接构造失败态（不改真注入路径），断言 Err 确实被抛出来。
    #[test]
    fn finish_reports_a_latched_failure_so_the_caller_can_use_the_clipboard() {
        let mut t = LiveTyper::new(true, Some(100));
        t.failure = Some("目标程序以管理员权限运行".into());
        let err = t
            .finish("你好", Some(100))
            .expect_err("失败过之后 finish 必须报错，否则结果会被静默丢弃");
        assert!(
            err.to_string().contains("管理员权限"),
            "错误里要带上失败原因，界面上那句提示才有用：{err}"
        );
        assert!(t.sent.is_empty(), "报错路径不该注入任何字符");
    }

    /// 守住 `finish` 这条调用链本身（上一条只测了 `plan` 函数，
    /// 万一 `finish` 忘了把 `away` 传进去，它是发现不了的）。
    ///
    /// 断言 `sent` 没被记账：`execute` 只有在真的注入之后才会更新它。
    /// 探针用单个 ASCII 字符，即使将来有人改坏了这里、真的注入出去，
    /// 也只是一个 "x"，不会造成破坏。
    #[test]
    fn finish_types_nothing_while_in_another_window() {
        let mut t = LiveTyper::new(true, Some(100));
        t.guard(Some(200)); // 主人切走了
        let delivered = t.finish("x", Some(200)).unwrap();
        assert!(!delivered, "放弃输入时必须返回 false，调用方才改用剪贴板");
        assert!(
            t.sent.is_empty(),
            "不在目标窗口里时 finish 仍然输入了字符（会打到别的程序里）"
        );
    }

    /// 回归（主人的话既不进目标程序也不进剪贴板，凭空消失）：
    /// 主人切走了窗口时，`finish` 必须返回 `Ok(false)` 明确表示"放弃输入"，
    /// 这样调用方才知道要把结果放进剪贴板。返回 `Ok(true)` 会让两条交付路都断掉。
    #[test]
    fn away_finish_reports_abandoned_input() {
        let mut t = LiveTyper::new(true, Some(100));
        t.guard(Some(200)); // 主人切到别的窗口
        assert!(
            !t.finish("你好", Some(200)).unwrap(),
            "切走窗口时必须返回 false（放弃输入），由调用方改用剪贴板"
        );
    }

    /// 取消录音：静音（测试模式）或已经切走窗口时只清记账、绝不真退格；
    /// 否则会删到别的窗口或违背「测试永不外打」的承诺。
    #[test]
    fn cancel_clears_sent_without_injecting_when_muted_or_away() {
        let mut t = LiveTyper::muted();
        t.sent = "你好".into();
        t.cancel(Some(100));
        assert!(t.sent.is_empty(), "测试模式取消只清记账，不能注入退格");

        // 切走窗口：同样只清记账（模拟，不真的碰注入）
        let mut t = LiveTyper::new(true, Some(100));
        t.sent = "预览".into();
        t.guard(Some(200));
        t.cancel(Some(200));
        assert!(t.sent.is_empty(), "切走窗口取消时不能退格，记账要清掉");
    }

    /// 回归（新行为）：之前注入失败过时，目标窗口里可能已经打进了前半句；
    /// 取消录音仍要按已打进去的字数退格，不能只清记账把它留在屏幕上。
    /// 只测纯函数，不真的调用注入（约定见模块开头）。
    #[test]
    fn cancel_units_still_counts_typed_text_after_a_failure() {
        assert_eq!(cancel_units(false, false, "你好"), 2);
        assert_eq!(cancel_units(false, false, "a𠮷"), 3, "代理对按两个单元算");
        assert_eq!(cancel_units(true, false, "你好"), 0, "测试模式绝不退格");
        assert_eq!(cancel_units(false, true, "你好"), 0, "切走窗口绝不退格");
        assert_eq!(
            cancel_units(false, true, "你好"),
            0,
            "退格中途失败也不盲目退格"
        );
    }

    /// 回归：`\r\n` 与 `\n` 注入出来的按键完全一样，不应因此多退一位删掉前一个字。
    #[test]
    fn crlf_and_lf_are_treated_as_the_same_line_break() {
        let d = diff("a\r\nb", "a\nb");
        assert!(d.is_noop(), "只是换行写法不同，不应退格重打：{d:?}");
        let d2 = diff("a\r\nb", "a\nbc");
        assert_eq!(d2.backspaces, 0, "换行写法不同不应多退");
        assert_eq!(d2.append, "c");
        // 真正的文本变化仍要退格
        let d3 = diff("a\r\nb", "a\nx");
        assert_eq!(d3.backspaces, 1, "b 变成 x 仍要退 1 位");
        assert_eq!(d3.append, "x");
    }

    /// 测试模式的收尾必须返回 `Ok(true)`：它表示"文本已由我们处理妥当、
    /// 无需调用方再兜底"。返回 false 会让 `session` 把结果写进剪贴板 ——
    /// 而「测试结果只显示在窗口里、绝不外泄」是软件对主人的承诺。
    #[test]
    fn muted_finish_reports_delivered_so_caller_never_touches_clipboard() {
        let mut t = LiveTyper::muted();
        assert!(
            t.finish("你好", Some(100)).unwrap(),
            "测试模式收尾必须返回 true，严禁让调用方走剪贴板"
        );
        assert!(t.sent.is_empty(), "测试模式不该注入任何字符");
    }

    // ——— diff / truncate 优化等价性与边界测试 ———

    /// 旧实现的参考口径：过滤 `\r` 后按字符找公共前缀。
    fn reference_diff(sent: &str, desired: &str) -> Diff {
        let sent_chars: Vec<char> = sent.chars().filter(|c| *c != '\r').collect();
        let desired_chars: Vec<char> = desired.chars().filter(|c| *c != '\r').collect();
        let mut common = 0;
        while common < sent_chars.len()
            && common < desired_chars.len()
            && sent_chars[common] == desired_chars[common]
        {
            common += 1;
        }
        Diff {
            backspaces: sent_chars[common..].iter().map(|c| key_units(*c)).sum(),
            append: desired_chars[common..].iter().collect(),
        }
    }

    /// 新快速路径/慢速路径必须与旧实现完全等价：ASCII、中文、Emoji、生僻字、
    /// 组合字符、共享 UTF-8 首字节的不同多字节字符，以及首尾/中间 `\r` 场景。
    #[test]
    fn diff_matches_reference_across_text_and_cr_boundaries() {
        let cases = [
            ("", ""),
            ("", "你好"),
            ("你好", ""),
            ("abc", "abd"),
            ("你", "他"),
            ("a你b", "a他c"),
            ("𠮷", "🙂"),
            ("a𠮷b", "a🙂c"),
            ("e\u{0301}", "é"),
            ("Café", "Cafè"),
            ("Hello 世界", "Hello 世界。"),
            ("a\r\nb", "a\nb"),
            ("a\r\nb", "a\nbc"),
            ("a\r\nb", "a\nx"),
            ("\r", ""),
            ("", "\r"),
            ("\r\n", "\n"),
            ("a\rb", "ax"),
            ("a\r\nb", "a\nX"),
            ("a\r", "a"),
            ("a", "a\r"),
            ("a\r\nb\r", "a\nx"),
            ("\r\rA\r", "A"),
        ];
        for (sent, desired) in cases {
            assert_eq!(
                diff(sent, desired),
                reference_diff(sent, desired),
                "sent={sent:?} desired={desired:?}"
            );
        }
    }

    /// `truncate_sent_by_units`：普通字符、代理对、混合 `\r`、0/1/超长 units，
    /// 且任何输入都不得截出半个字符（结果始终是合法 UTF-8）。
    #[test]
    fn truncate_sent_by_units_handles_normal_surrogate_and_cr() {
        let check = |sent: &str, units: usize, expected: &str| {
            let mut s = sent.to_string();
            truncate_sent_by_units(&mut s, units);
            assert_eq!(s, expected, "sent={sent:?} units={units}");
            assert!(
                std::str::from_utf8(s.as_bytes()).is_ok(),
                "必须保持合法 UTF-8"
            );
        };
        check("你好", 0, "你好");
        check("你好", 1, "你");
        check("你好", 5, "");
        check("a𠮷", 1, "a𠮷");
        check("a𠮷", 2, "a");
        check("a𠮷", 3, "");
        check("a\r\nb", 1, "a\r\n");
        check("a\r\nb", 2, "a\r");
        check("a\r\nb", 3, "");
        check("abc", 99, "");
        check("", 5, "");
    }

    // ——— LiveTyper 注入链路（test_sink，绝不触发真实 SendInput） ———

    fn replay_text(events: &[INPUT]) -> String {
        let mut units: Vec<u16> = Vec::new();
        for event in events {
            let ki = unsafe { event.Anonymous.ki };
            if ki.dwFlags.0 & KEYEVENTF_KEYUP.0 != 0 {
                continue;
            }
            if ki.dwFlags.0 & KEYEVENTF_UNICODE.0 != 0 {
                units.push(ki.wScan);
            } else if ki.wVk == VK_BACK {
                units.pop();
            } else if ki.wVk == VK_RETURN {
                units.push(b'\n' as u16);
            }
        }
        String::from_utf16_lossy(&units)
    }

    fn count_keydowns(events: &[INPUT], vk: u16) -> usize {
        events
            .iter()
            .filter(|event| {
                let ki = unsafe { event.Anonymous.ki };
                ki.dwFlags.0 & KEYEVENTF_KEYUP.0 == 0 && ki.wVk.0 == vk
            })
            .count()
    }

    /// sync（增量与修正）、finish（补标点与幂等）、cancel（退格清空）成功路径。
    #[test]
    fn live_typer_sync_finish_and_cancel_success_paths_with_test_sink() {
        let _guard = test_sink::install();
        let mut typer = LiveTyper::new(true, Some(100));

        typer.sync("你好", Some(100)).unwrap();
        assert_eq!(typer.sent, "你好");
        assert_eq!(replay_text(&test_sink::take().unwrap()), "你好");

        // 修正：公共前缀「你」保留，退格「好」并补打「坏啊」
        typer.sync("你坏啊", Some(100)).unwrap();
        assert_eq!(typer.sent, "你坏啊");
        let events = test_sink::take().unwrap();
        assert_eq!(count_keydowns(&events, VK_BACK.0), 1);
        assert_eq!(replay_text(&events), "坏啊");

        typer.finish("你坏啊。", Some(100)).unwrap();
        assert_eq!(typer.sent, "你坏啊。");
        assert_eq!(replay_text(&test_sink::take().unwrap()), "。");
        assert!(typer.finish("你坏啊。", Some(100)).unwrap());
        assert!(
            test_sink::take().unwrap().is_empty(),
            "文本已一致时 finish 不应产生事件"
        );

        typer.cancel(Some(100));
        assert!(typer.sent.is_empty());
        assert_eq!(
            count_keydowns(&test_sink::take().unwrap(), VK_BACK.0),
            4,
            "取消应退格当前 sent 的 4 个单元"
        );
    }

    /// 退格成功但补打失败的残留记账必须与旧 `common_prefix` 口径一致（包括去掉 `\r`），
    /// 失败后 finish 报错交给剪贴板兜底、cancel 只退残留部分。
    #[test]
    fn backspace_success_append_failure_keeps_residual_like_old_behavior() {
        {
            let _guard = test_sink::install();
            let mut typer = LiveTyper::new(true, Some(100));
            typer.sync("你好", Some(100)).unwrap();
            test_sink::clear();
            test_sink::fail_after(1); // 退格成功，随后补打失败
            let err = typer.sync("你坏啊", Some(100)).unwrap_err();
            assert!(err.to_string().contains("模拟"), "应保留失败原因：{err}");
            assert!(typer.failure.is_some());
            assert_eq!(typer.sent, "你", "残留记账应只保留公共前缀");
            let events = test_sink::take().unwrap();
            assert_eq!(count_keydowns(&events, VK_BACK.0), 1);
            assert!(
                events.iter().all(|event| {
                    let ki = unsafe { event.Anonymous.ki };
                    ki.dwFlags.0 & KEYEVENTF_UNICODE.0 == 0
                        || ki.dwFlags.0 & KEYEVENTF_KEYUP.0 != 0
                }),
                "失败的补打批次不能留下事件"
            );
            let finish_err = typer.finish("你坏啊", Some(100)).unwrap_err();
            assert!(
                finish_err.to_string().contains("残留半句话"),
                "失败后 finish 必须提示残留：{finish_err}"
            );
            test_sink::clear();
            typer.cancel(Some(100));
            assert!(typer.sent.is_empty());
            assert_eq!(
                count_keydowns(&test_sink::take().unwrap(), VK_BACK.0),
                1,
                "取消只退残留的 1 个单元"
            );
        }
        {
            let _guard = test_sink::install();
            let mut typer = LiveTyper::new(true, Some(100));
            typer.sync("a\r\nb", Some(100)).unwrap();
            assert_eq!(typer.sent, "a\r\nb");
            test_sink::clear();
            test_sink::fail_after(1);
            let err = typer.sync("a\nX", Some(100)).unwrap_err();
            assert!(err.to_string().contains("模拟"));
            assert_eq!(
                typer.sent, "a\n",
                "残留记账不得保留不产生按键的 \\r（与旧 common_prefix 一致）"
            );
            assert_eq!(count_keydowns(&test_sink::take().unwrap(), VK_BACK.0), 1);
        }
    }
}
