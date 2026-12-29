#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod asr;
mod audio;
mod autostart;
mod backup;
mod clipboard;
mod clipboard_sync;
mod clipboard_watcher;
mod config;
mod history;
mod hotkey;
mod injector;
mod log;
mod overlay;
mod perf;
mod plugins;
mod session;
mod sound;
mod storage;
mod tag_input;
mod typer;
mod ui;
mod update;
mod webdav;

use anyhow::Result;
use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use config::Config;
use session::{Cmd, Shared};

fn main() -> Result<()> {
    install_panic_hook();
    // `--updated`：这是"更新完之后由老版本亲手拉起来"的新实例。
    // 它**必须跳过单实例检查** —— 老进程此刻还在退出路上，锁还没释放，
    // 不跳过的话新实例会以为"已经有人在跑"，发个唤醒消息就把自己关掉，
    // 主人看到的现象是"点了重启，什么都没发生"。
    // 唤醒事件必须**先于**单实例锁创建：第二个实例在锁检查失败时会立刻发唤醒，
    // 那时第一个实例要是还没建事件，第二个实例建完、置位、退出，句柄一关内核对象
    // 就销毁了 —— 唤醒丢失，主人双击后什么窗口都不弹。
    let wake = WakeEvent::create();

    let updated_restart = std::env::args().any(|a| a == "--updated");
    if updated_restart {
        // 接班实例：等老进程松手再拿锁（见 `single_instance_lock_waiting` 的说明）。
        // 等不到就**退出**，绝不"没锁也接着跑"：
        // 老进程还活着（它握着锁），说明它没有正常退场；我们要是就这么跑起来，
        // 主人之后再双击一次 exe，那个进程会发现自己"是第一个实例"——又拉起一套，
        // 于是两个托盘图标、两个键盘钩子一起抢键，正是这条注释要防的事。
        // 退出前给老实例发个唤醒消息，让主人至少看到窗口弹出来（知道自己还有程序在跑）。
        if !single_instance_lock_waiting(Duration::from_secs(10)) {
            log::log("更新接班失败：10 秒内没等到老进程放开单实例锁，本次不启动（老实例仍在运行）");
            WakeEvent::signal_running_instance();
            return Ok(());
        }
    } else if !single_instance_lock() {
        // 已有实例在运行：windows_subsystem=windows 下没有控制台，打印没人看得见；
        // 用户双击 exe 想看到的正是设置窗，所以直接通知那个实例弹出来
        WakeEvent::signal_running_instance();
        return Ok(());
    }
    let (cfg, first_run) = config::load_or_default().map_err(|e| {
        // release 版没有控制台：不写日志的话主人只看到"双击毫无反应"，连哪一步挂了都不知道
        log::log(format!("读取配置失败：{e:#}"));
        e
    })?;
    // --settings：即使已配置也直接打开设置窗（方便手动查看/排障）
    let force_settings = std::env::args().any(|a| a == "--settings");
    let (win_w, win_h, win_pos) = window_geometry();
    // 只有「第一次运行（还没配过密钥）」「显式 --settings」和「主人自己双击 exe」
    // 才需要露脸；**开机自启一个弹窗都不许有**，直接静默缩到托盘后台。
    // 区分"开机自启"和"双击"靠：启动项里的 --autostart 参数，或"老格式启动项 +
    // 系统刚开机"（见 `autostart::launched_at_boot`）。只看注册表里有没有我们的路径
    // 会把"手动双击"也误判成自启，窗口一个都不弹。
    let autostart_launch = autostart::launched_at_boot();
    let start_visible = first_run || force_settings || !autostart_launch;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([win_w, win_h])
            .with_min_inner_size([520.0, 560.0])
            .with_position(if start_visible { win_pos } else { HIDDEN_POS })
            // 光靠这一句**不够**：eframe 在首帧渲染完之后会无条件
            // `window.set_visible(true)`（见 epi_integration::post_rendering），
            // 那一下会把窗口顶出来。真正的隐藏靠 App::logic 里每帧补发的
            // Visible(false)，这里配合把窗口建在屏幕外，让那一帧也看不见。
            .with_visible(start_visible)
            // 必须给根窗口也申请透明能力：eframe/glutin 的 OpenGL 配置是整个进程共用的，
            // 根窗口不申请 alpha 通道的话，悬浮条小视口即使写了透明色也会被画成不透明
            // 的浅色/白色方块（实测就是这样）。根窗口内容由设置页铺满不透明底色，不影响观感。
            .with_transparent(true)
            .with_icon(window_icon()),
        ..Default::default()
    };

    eframe::run_native(
        "BBVoxi 语音输入法",
        options,
        Box::new(move |cc| {
            setup_cjk_font(&cc.egui_ctx);
            ui::setup_style(&cc.egui_ctx);
            // 启动就恢复主人选的主题（老配置没有该字段时默认跟随系统）
            ui::apply_theme(&cc.egui_ctx, cfg.theme);
            Ok(Box::new(App::new(
                cc,
                cfg,
                force_settings,
                start_visible,
                win_pos,
                wake,
            )))
        }),
    )
    .map_err(|e| {
        // release 版是 windows_subsystem="windows"，没有控制台；直接把错误抛出去
        // 主人只会看到"双击毫无反应"，连哪一步挂了都不知道。先写日志再返回。
        log::log(format!("启动界面失败：{e}"));
        anyhow::anyhow!("启动界面失败：{e}")
    })
}

/// 启动时不需要露脸就把窗口建在屏幕外，避免首个渲染帧被 eframe 强行显示时闪一下。
/// 这里是 Windows 上沿用多年的「藏窗口」坐标，远在虚拟桌面之外。
const HIDDEN_POS: [f32; 2] = [-32000.0, -32000.0];

/// 托盘创建失败后的重试间隔（见 `App::logic`）
const TRAY_RETRY_INTERVAL: Duration = Duration::from_secs(30);

/// 跨实例唤醒：第二个实例通过命名事件通知第一个实例打开设置窗。
/// 事件创建失败只损失该功能（返回 None），不影响主流程。
/// 测试进程用独立事件名：避免跑测试时与正在运行的正式 BBVoxi 互相抢唤醒或弹它的窗口。
/// `#[cfg(not(test))]` 分支保持正式版名字不变。
fn wake_event_name() -> &'static str {
    #[cfg(test)]
    {
        "BBVoxi_ShowSettings_TestOnly"
    }
    #[cfg(not(test))]
    {
        "BBVoxi_ShowSettings"
    }
}

struct WakeEvent(windows::Win32::Foundation::HANDLE);

impl WakeEvent {
    /// 首个实例：创建命名事件，之后在 UI 帧循环里轮询
    fn create() -> Option<Self> {
        use windows::Win32::System::Threading::CreateEventW;
        let wide: Vec<u16> = wake_event_name()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            match CreateEventW(
                None,
                false, // 自动复位：一次唤醒只弹一次窗
                false,
                windows::core::PCWSTR(wide.as_ptr()),
            ) {
                Ok(h) if !h.is_invalid() => Some(Self(h)),
                _ => None,
            }
        }
    }

    /// 第二个实例：同名事件已存在（CreateEventW 拿到的是同一个内核对象），
    /// 置位它即可唤醒首个实例；句柄随本进程退出自动回收
    fn signal_running_instance() {
        use windows::Win32::System::Threading::{CreateEventW, SetEvent};
        let wide: Vec<u16> = wake_event_name()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            if let Ok(h) = CreateEventW(None, false, false, windows::core::PCWSTR(wide.as_ptr())) {
                let _ = SetEvent(h);
            }
        }
    }

    /// 是否收到了唤醒（会自动复位；现在由后台等待线程消费，测试仍直接轮询）
    #[cfg(test)]
    fn poll(&self) -> bool {
        use windows::Win32::Foundation::WAIT_OBJECT_0;
        use windows::Win32::System::Threading::WaitForSingleObject;
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }
}

/// 托盘菜单事件队列：托盘库在它自己的线程回调，事件先存这里，主线程下一帧取走处理。
/// 原先靠主循环每 100ms 空转 `try_recv` 轮询；改成事件回调 + `request_repaint` 后，
/// 空闲时就再也不用为了看有没有托盘事件而持续重绘（GPU 长期 2%~3% 的根因）。
static TRAY_MENU_EVENTS: Mutex<Vec<MenuEvent>> = Mutex::new(Vec::new());
/// 托盘图标左键「打开设置」请求（事件回调里只记要不要开窗，避免把无关的悬停事件也变成重绘）
static TRAY_OPEN_REQUESTED: AtomicBool = AtomicBool::new(false);

/// 任何 panic 都写进日志再交给默认处理器。
/// 之前点「测试连接」直接闪退就是因为 panic 没留下任何线索，只能靠猜。
fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "未知位置".into());
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "无消息".into());
        log::log(format!("【崩溃】{location} → {message}"));
        previous(info);
    }));
}

/// 窗口尺寸与位置：高度跟着屏幕走并强制居中，
/// 否则 Windows 会每次启动把窗口往右下挪 52px，几次之后底部按钮就跑到屏幕外了。
///
/// DPI 说明（不要"顺手修"）：这里在 eframe 初始化之前调用，进程仍是 DPI-unaware，
/// GetSystemMetrics 返回的是按 96 DPI 虚拟化过的逻辑像素——恰好就是 egui 的逻辑坐标，
/// 因此 125%/150% 缩放屏上算出的居中位置依然正确。
fn window_geometry() -> (f32, f32, [f32; 2]) {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
        let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        if sw > 0 && sh > 0 {
            // 640：第二步版面调整（每页拆成多张带标题的卡片）后给正文更多横向呼吸空间；
            // 1024 宽的最小屏幕也放得下，最小宽度仍是 520（见 min_inner_size）。
            let w = 640.0f32;
            // 预留标题栏与任务栏的空间
            let h = ((sh as f32) - 160.0).clamp(560.0, 900.0);
            let x = ((sw as f32) - w) / 2.0;
            let y = (((sh as f32) - h) / 2.0 - 30.0).max(0.0);
            return (w, h, [x, y]);
        }
    }
    (640.0, 780.0, [120.0, 80.0])
}

/// 单实例保护：命名互斥量已存在说明已有实例在运行；第二个实例再通过
/// `WakeEvent`（命名事件）叫醒第一个实例弹出设置窗。
/// 试一次创建单实例互斥量：返回 `(是否首个实例, 句柄)`。
///
/// 抽出来是为了让"等锁"那条路能反复试**而不漏句柄**（见下面的说明）。
fn try_create_mutex() -> Option<(bool, windows::Win32::Foundation::HANDLE)> {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    unsafe {
        match CreateMutexW(None, false, windows::core::w!("BBVoxi_SingleInstance")) {
            Ok(h) if !h.is_invalid() => Some((GetLastError() != ERROR_ALREADY_EXISTS, h)),
            _ => None,
        }
    }
}

fn single_instance_lock() -> bool {
    match try_create_mutex() {
        Some((first, h)) => {
            Box::leak(Box::new(h)); // 进程存活期间保持持有
            first
        }
        None => {
            // CreateMutexW 失败（极少见）时按"首个实例"继续跑：不能因为一次失败就
            // 不让主人用程序。但这意味着可能真跑出两个实例（双托盘、双键盘钩子），
            // 必须在日志里留下明确记录，否则这种怪现象根本无从排查。
            log::log("创建单实例互斥量失败，按首个实例继续启动（可能与其它实例共存）");
            true
        }
    }
}

/// 「更新完接班」专用：等老进程把单实例锁放开，拿到之后再往下走。
///
/// 为什么必须拿到：`--updated` 的实例是老版本亲手拉起来的，那一刻老进程还在退出
/// 路上、锁还攥着。如果新实例干脆**不要锁**就启动，那么在老进程退出之后，
/// 主人再双击一次 exe —— 那个进程会发现自己"是第一个实例"，于是又跑起一套
/// （两个托盘图标、两个键盘钩子）。所以这里循环重试，拿到为止。
/// 每次重试失败都顺手把句柄关掉（`Box::leak` 只用在成功那一次），免得漏句柄。
fn single_instance_lock_waiting(timeout: Duration) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match try_create_mutex() {
            Some((true, h)) => {
                Box::leak(Box::new(h));
                return true;
            }
            Some((false, h)) => unsafe {
                let _ = CloseHandle(h);
            },
            None => {
                log::log("创建单实例互斥量失败，按首个实例继续启动（可能与其它实例共存）");
                return true;
            }
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 把系统字体文件以只读方式映射进内存，返回进程生命周期内都有效的字节切片。
///
/// 为什么不用 `fs::read` 整份读进堆：egui 0.35 创建 FontFace 时会把 `Owned` 字体字节
/// 再复制一份（微软雅黑 18.8 MB + 微软雅黑粗体 16.1 MB 在堆里变成两份，实测仅加载
/// 字体就多占约 74 MB 私有内存）。映射出来交给 `FontData::from_static`（Borrowed）
/// 后，字体定义与 FontFace 共享同一段只读映射，堆里不再存字体字节，没画到的字形页
/// 也不会被读进内存；界面/字体文件与原来完全一致。
///
/// 映射失败（文件异常/权限）返回 None，由调用方退回原来的整份读取。
#[cfg(windows)]
fn map_font_file(path: &str) -> Option<&'static [u8]> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, FILE_MAP_READ, PAGE_READONLY,
    };
    let file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let len_usize = usize::try_from(len).ok().filter(|&n| n > 0)?;
    let mapping = unsafe {
        CreateFileMappingW(
            HANDLE(file.as_raw_handle()),
            None,
            PAGE_READONLY,
            (len >> 32) as u32,
            len as u32,
            None,
        )
        .ok()?
    };
    let view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0) };
    // 关闭映射对象与文件句柄不会撤销视图：系统会保持文件打开直到最后一个视图解除映射。
    // 字体视图要活到进程退出（'static），所以句柄不用留着。
    unsafe {
        let _ = CloseHandle(mapping);
    }
    drop(file);
    let ptr = view.Value;
    if ptr.is_null() {
        return None;
    }
    // SAFETY: ptr 指向刚建立的只读文件映射视图，长度取自文件元数据；视图永不解除映射
    //（句柄关闭后仍有效，见上），因此等价于进程生命周期内的 'static 切片。
    Some(unsafe { std::slice::from_raw_parts(ptr as *const u8, len_usize) })
}

#[cfg(not(windows))]
fn map_font_file(_path: &str) -> Option<&'static [u8]> {
    None
}

/// 读取一个系统字体作为 egui 字体数据：优先只读映射（省掉两份堆拷贝），失败退回整份读取。
fn load_font_data(path: &str) -> Option<egui::FontData> {
    if let Some(bytes) = map_font_file(path) {
        return Some(egui::FontData::from_static(bytes));
    }
    std::fs::read(path).ok().map(egui::FontData::from_owned)
}

/// egui 默认字体不含中文字形，必须挂系统字体，否则中文全是豆腐块。
///
/// 字体分工（「统一清爽紫调」第一步精修）：
/// - 英文数字优先 Segoe UI（Windows 自带），比微软雅黑里的拉丁字母更干净；
/// - 中文用微软雅黑常规（msyh.ttc），粗体用微软雅黑粗体（msyhbd.ttc）；
/// - 额外注册一个粗体字族 `bold`（见 `ui::BOLD_FAMILY`）：egui 的 `.strong()` 只改颜色
///   不会真的加粗，标题/行标题/选中页签/主按钮统一用这个字族显式绘字。
///
/// 某个字体文件读不到时会自动退回已有字体，最坏情况只是没有粗体，不会报错。
fn setup_cjk_font(ctx: &egui::Context) {
    const CJK_CANDIDATES: [&str; 2] = [
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\simhei.ttf",
    ];
    const CJK_BOLD: &str = "C:\\Windows\\Fonts\\msyhbd.ttc";
    const LATIN: &str = "C:\\Windows\\Fonts\\segoeui.ttf";
    const LATIN_BOLD: &str = "C:\\Windows\\Fonts\\segoeuib.ttf";

    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "hud".to_owned(),
        egui::FontData::from_static(include_bytes!("../assets/fonts/BBVoxiHudDigits.ttf")).into(),
    );

    // 英文/数字字体（找不到就跳过，交给后面的中文/默认字体兜底）
    let mut latin_ok = false;
    if let Some(data) = load_font_data(LATIN) {
        fonts.font_data.insert("latin".to_owned(), data.into());
        latin_ok = true;
    }
    let mut latin_bold_ok = false;
    if let Some(data) = load_font_data(LATIN_BOLD) {
        fonts.font_data.insert("latin_bold".to_owned(), data.into());
        latin_bold_ok = true;
    }

    // 中文：常规 + 粗体；等宽族（键帽、设备 ID）仍让自带等宽字体排第一、中文兜底。
    let mut cjk_ok = false;
    match CJK_CANDIDATES.iter().find_map(|p| load_font_data(p)) {
        Some(data) => {
            fonts.font_data.insert("cjk".to_owned(), data.into());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("cjk".to_owned());
            cjk_ok = true;
        }
        None => log::log("未找到系统中文字体，界面中文可能显示为方块"),
    }
    let mut cjk_bold_ok = false;
    if let Some(data) = load_font_data(CJK_BOLD) {
        fonts.font_data.insert("cjk_bold".to_owned(), data.into());
        cjk_bold_ok = true;
    }

    // 悬浮条计时专用圆体（M PLUS Rounded 1c ExtraBold，仅裁剪保留数字与冒号，SIL OFL 1.1）。
    // 中文字体缺失时绝不能在字族里引用不存在的 "cjk"（egui 会直接 panic），所以按实际
    // 加载结果拼兜底：有中文就接上，没有就只留数字字体。
    let mut hud_family = vec!["hud".to_owned()];
    if cjk_ok {
        hud_family.push("cjk".to_owned());
    }
    fonts
        .families
        .insert(egui::FontFamily::Name("hud".into()), hud_family);

    // 常规字族顺序：Segoe UI → 微软雅黑 → egui 自带字体（emoji 等兜底）
    let defaults = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut proportional: Vec<String> = Vec::new();
    if latin_ok {
        proportional.push("latin".to_owned());
    }
    if cjk_ok {
        proportional.push("cjk".to_owned());
    }
    proportional.extend(defaults);
    fonts
        .families
        .insert(egui::FontFamily::Proportional, proportional);

    // 粗体字族：真实粗体优先，缺哪个字（如 emoji/生僻字）就退回常规字族
    let mut bold: Vec<String> = Vec::new();
    if latin_bold_ok {
        bold.push("latin_bold".to_owned());
    }
    if cjk_bold_ok {
        bold.push("cjk_bold".to_owned());
    }
    if bold.is_empty() {
        // 一个粗体文件都没找到：直接复用常规字族，至少字能正常显示
        bold = fonts
            .families
            .get(&egui::FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
    } else if let Some(regular) = fonts.families.get(&egui::FontFamily::Proportional) {
        bold.extend(regular.iter().cloned());
    }
    fonts
        .families
        .insert(egui::FontFamily::Name(ui::BOLD_FAMILY.into()), bold);

    ctx.set_fonts(fonts);
    ui::mark_bold_family_installed(ctx);
}

/// 把 `[r, g, b]` 编码成 Windows `COLORREF`（`0x00BBGGRR`，低字节为红）。
#[cfg(any(windows, test))]
fn rgb_to_colorref(rgb: [u8; 3]) -> u32 {
    u32::from(rgb[0]) | (u32::from(rgb[1]) << 8) | (u32::from(rgb[2]) << 16)
}

/// 让 Windows 原生标题栏跟随应用主题：
/// - `DWMWA_USE_IMMERSIVE_DARK_MODE`（属性 20）：Win10 20H1+ 与 Win11 有效；
/// - `DWMWA_CAPTION_COLOR` / `DWMWA_TEXT_COLOR`（属性 35/36）：Win11（Build 22000+）有效，
///   让浅蓝/米白/浅绿等护眼主题不再在顶部留一条纯白断层；Win10 不支持时忽略返回码即可。
#[cfg(windows)]
fn set_titlebar_style(hwnd: isize, dark: bool, bg_rgb: [u8; 3], text_rgb: [u8; 3]) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    };
    let dark_val: i32 = if dark { 1 } else { 0 };
    let caption_col: u32 = rgb_to_colorref(bg_rgb);
    let text_col: u32 = rgb_to_colorref(text_rgb);
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_val as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            (&caption_col as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR,
            (&text_col as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrayState {
    Idle,
    Recording,
    Error,
}

/// 托盘菜单「开始/停止录音」项当前该显示什么
#[derive(Clone, Copy, PartialEq, Eq)]
enum TrayMenuState {
    Idle,
    Recording,
    Recognizing,
    /// 插件语音输入已识别完、正在等选定插件处理结果（通用文案，不写「翻译中」）
    PluginProcessing,
}

struct App {
    settings: ui::SettingsApp,
    shared: Arc<Shared>,
    /// 插件系统管理器（退出时显式关闭，回收全部插件子进程）
    plugins: plugins::PluginManager,
    /// 设备互联后台服务控制器（退出时显式关闭，避免留下监听线程）
    clipboard_sync: Arc<clipboard_sync::ClipboardSync>,
    /// WebDAV 云端剪贴板同步后台控制器（独立于 P2P，退出时同样显式关闭）
    webdav_sync: Arc<webdav::WebdavService>,
    /// 已保存配置的共享副本：托盘/悬浮条改锁定状态或位置时读写它
    cfg_shared: Arc<Mutex<Config>>,
    /// 录音悬浮条：每帧注册/关闭小视口，并转发胶囊上的锁定按钮
    overlay: overlay::OverlayBridge,
    cmd_tx: tokio::sync::mpsc::UnboundedSender<Cmd>,
    tray: Option<TrayIcon>,
    /// 上一次创建托盘失败的时刻（None = 还没失败过）。失败后要退避重试，见 `logic`：
    /// 托盘是开机静默启动后**唯一**的可见入口，永久放弃等于主人再也看不到任何界面。
    tray_failed_at: Option<std::time::Instant>,
    tray_state: TrayState,
    /// 上一次写入托盘菜单的录音/识别状态（None = 尚未设置过）
    tray_menu_state: Option<TrayMenuState>,
    /// 上一次写入托盘的提示文字
    tray_tooltip: Option<String>,
    /// 启动时要求把设置窗置前（--settings）
    focus_once: bool,
    /// 「请求把设置窗抢到前台」时记下的帧号；只在帧号**变大之后**才真的发 Focus。
    /// 为什么记帧号而不是一个 bool：在同一个 `logic()` 里刚 `Visible(true)` 就紧接着
    /// 发 `Focus` 时，窗口还没真正显示出来，SetForegroundWindow 经常失败（表现为
    /// "窗口开了但压在别的窗口下面"）。必须至少跨过一帧再抢。
    pending_focus_at: Option<u64>,
    /// 窗口现在**应该**是可见的吗（false = 常驻后台，只在托盘里有）
    shown: bool,
    /// 是否显示过一次。启动时窗口建在屏幕外，第一次显示才需要搬回居中；
    /// 之后再显示就不搬了，免得把主人自己拖到的位置又拽回来。
    ever_shown: bool,
    /// 正常居中的窗口位置（见 `window_geometry`）
    win_pos: [f32; 2],
    /// 重复启动 exe 时的唤醒通道（本身由后台等待线程消费，这里保留句柄有效）
    wake: Option<WakeEvent>,
    /// 唤醒等待线程收到「重复启动」信号后置位，主线程在下一帧取走并弹窗
    wake_pending: Arc<AtomicBool>,
    /// 首次真正跑进事件循环后再清更新备份：配置读取/界面初始化失败时备份仍留着可回滚
    startup_cleanup_pending: bool,
    /// 上一次设置给 Windows 标题栏的 `(深浅, 背景RGB, 文字RGB)`；只在任意一项变化时调一次系统接口，
    /// 确保四款同为 `dark_mode == false` 的浅色主题互切时标题栏颜色也会同步更新。
    titlebar_state: Option<(bool, [u8; 3], [u8; 3])>,
    open_item: MenuItem,
    record_item: MenuItem,
    lock_item: MenuItem,
    /// 上一次写入托盘菜单的「悬浮条已锁定」状态（None = 尚未写入过）
    tray_lock_state: Option<bool>,
    quit_item: MenuItem,
}

impl App {
    fn new(
        cc: &eframe::CreationContext<'_>,
        mut cfg: Config,
        force_settings: bool,
        start_visible: bool,
        win_pos: [f32; 2],
        wake: Option<WakeEvent>,
    ) -> Self {
        log::log(if start_visible {
            "BBVoxi 启动（显示设置窗）"
        } else {
            "BBVoxi 启动（静默后台，不弹窗）"
        });
        // 正式运行用持久化历史与性能统计：启动时从 {配置目录}/BBVoxi/ 下的
        // history.json / perf.json 读出来，每次识别立刻写回
        // （单测里的 Shared::new 只用内存，不碰真实文件）
        let shared = Arc::new(Shared::with_storage(
            cc.egui_ctx.clone(),
            history::History::load_default(),
            perf::Perf::load_default(),
        ));
        let cfg_shared = Arc::new(Mutex::new(cfg.clone()));
        // 插件系统（v1）：只扫描一次程序目录，不启动任何插件进程。
        // 没有任何已启用插件时，事件/文本钩子都是一次原子读直接返回，零后台线程零进程。
        let plugins = plugins::PluginManager::with_default_dirs();
        let cmd_tx = session::spawn(cfg_shared.clone(), shared.clone(), Some(plugins.clone()));
        let paused = Arc::new(AtomicBool::new(false));
        let overlay = overlay::OverlayBridge::new(shared.clone(), cfg_shared.clone());
        let locked = cfg.options.overlay_locked;

        let hotkey = match hotkey::parse(&cfg.hotkey) {
            Ok(hk) => hk,
            Err(e) => {
                log::log(format!(
                    "快捷键配置「{}」无法解析（{e}），已回退默认 Ctrl+Win",
                    cfg.hotkey
                ));
                // 界面显示的快捷键必须和钩子真正在等的那个一致，否则主人会看到
                // 一个「写着某组合、按了却没反应」的假设置；回退默认值后顺手改掉。
                let fallback = hotkey::Hotkey::default();
                cfg.hotkey = fallback.to_config();
                fallback
            }
        };
        if let Err(e) = hotkey::spawn(
            hotkey,
            cmd_tx.clone(),
            paused.clone(),
            shared.recording_flag(),
        ) {
            log::log(format!("启动全局快捷键失败：{e:#}"));
        }
        // 插件语音快捷键（通用宿主能力，默认 Win+Alt）：独立于普通语音快捷键，
        // 未启用时传 None（完全不参与匹配）。配置非法时回退默认，不改普通快捷键。
        let plugin_hotkey = plugin_voice_hotkey_from_config(&mut cfg);
        hotkey::set_plugin_current(plugin_hotkey);
        // 持久输入（双击修饰键 / 组合键切换）：配置非法或与普通/插件语音冲突时
        // 回退默认「双击 Ctrl」并记日志，不带着坏配置启动。
        apply_persistent_from_config(&mut cfg, hotkey, plugin_hotkey);

        // 默认关闭；配置里已打开时由后台协调线程异步启动（不阻塞 UI）
        let clipboard_sync = clipboard_sync::ClipboardSync::new(cfg.clipboard_sync.enabled);
        // WebDAV 云端同步同样默认关闭；已保存配置为开启时由后台线程异步启动
        let webdav_sync = webdav::WebdavService::new(cfg.webdav.clone());
        let settings = ui::SettingsApp::new(
            cfg,
            cfg_shared.clone(),
            shared.clone(),
            cmd_tx.clone(),
            paused.clone(),
            clipboard_sync.clone(),
            webdav_sync.clone(),
            plugins.clone(),
        );
        // 启动事件：只通知「已启用 + 已授权 receive_events + 订阅 app_start」且已在运行的插件；
        // 不会为了发事件而启动任何插件进程（未启用时一次原子读直接返回）。
        plugins.notify_subscribers(plugins::protocol::EVENT_APP_START, serde_json::json!({}));

        // 托盘菜单事件：由托盘库回调线程写队列并立刻叫醒界面（替代主循环 10Hz 空转轮询）
        let menu_ctx = cc.egui_ctx.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            TRAY_MENU_EVENTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(event);
            menu_ctx.request_repaint();
        }));
        // 托盘左键点击：只记「要打开设置窗」并重绘；悬停/移入移出等无关事件不触发重绘
        let tray_ctx = cc.egui_ctx.clone();
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            let opens_settings = match event {
                TrayIconEvent::Click {
                    button,
                    button_state,
                    ..
                } => tray_click_opens_settings(button, Some(button_state)),
                TrayIconEvent::DoubleClick { button, .. } => {
                    tray_click_opens_settings(button, None)
                }
                _ => false,
            };
            if opens_settings {
                TRAY_OPEN_REQUESTED.store(true, Ordering::Release);
                tray_ctx.request_repaint();
            }
        }));

        // 重复启动唤醒：后台线程阻塞等命名事件，一置位就记标记并叫醒界面（不再 10Hz 轮询）
        let wake_pending = Arc::new(AtomicBool::new(false));
        if let Some(w) = wake.as_ref() {
            use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
            use windows::Win32::System::Threading::WaitForSingleObject;
            let raw_handle = w.0 .0 as isize;
            let pending = Arc::clone(&wake_pending);
            let wake_ctx = cc.egui_ctx.clone();
            let spawn = std::thread::Builder::new()
                .name("bbvoxi-wake-wait".into())
                .spawn(move || loop {
                    let waited = unsafe {
                        WaitForSingleObject(HANDLE(raw_handle as *mut core::ffi::c_void), u32::MAX)
                    };
                    if waited == WAIT_OBJECT_0 {
                        pending.store(true, Ordering::Release);
                        wake_ctx.request_repaint();
                    } else {
                        // 句柄失效等异常：别忙等
                        std::thread::sleep(Duration::from_millis(500));
                    }
                });
            if let Err(e) = spawn {
                log::log(format!(
                    "启动重复唤醒等待线程失败：重复双击 exe 将无法唤醒本窗口（程序仍可正常使用）：{e}"
                ));
            }
        }

        Self {
            settings,
            shared,
            plugins,
            clipboard_sync,
            webdav_sync,
            cfg_shared,
            overlay,
            cmd_tx,
            tray: None,
            tray_lock_state: Some(locked),
            tray_failed_at: None,
            tray_state: TrayState::Idle,
            tray_menu_state: None,
            tray_tooltip: None,
            focus_once: force_settings,
            pending_focus_at: None,
            shown: start_visible,
            ever_shown: start_visible,
            win_pos,
            wake,
            wake_pending,
            startup_cleanup_pending: true,
            titlebar_state: None,
            open_item: MenuItem::new("打开设置", true, None),
            record_item: MenuItem::new("开始录音", true, None),
            lock_item: MenuItem::new(
                if locked {
                    "解锁悬浮条位置"
                } else {
                    "锁定悬浮条位置"
                },
                true,
                None,
            ),
            quit_item: MenuItem::new("退出", true, None),
        }
    }

    fn build_tray(&self) -> Result<TrayIcon> {
        let menu = Menu::new();
        menu.append(&self.open_item)?;
        menu.append(&self.record_item)?;
        menu.append(&self.lock_item)?;
        menu.append(&self.quit_item)?;
        Ok(TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            // 默认左键也会弹菜单；这里关掉，左键留给「直接打开设置窗」，右键才弹这组菜单
            .with_menu_on_left_click(false)
            .with_tooltip("BBVoxi 语音输入法")
            .with_icon(icon_for(TrayState::Idle))
            .build()?)
    }

    /// 弹出设置窗。焦点下一帧再抢：刚显示的窗口立刻 SetForegroundWindow
    /// 在 Windows 上经常失败，表现为"窗口开了但压在其他窗口下面"。
    fn show_settings(&mut self, ctx: &egui::Context) {
        // 每次重新亮出设置窗，先收起上次没关掉的临时确认框（比如清空历史确认框）
        self.settings.dismiss_transient_dialogs();
        // 静默启动时窗口是建在屏幕外的（见 HIDDEN_POS），第一次露脸要先搬回居中。
        // 只在第一次搬：之后主人把它拖到哪儿，下次打开就还在哪儿。
        if !self.ever_shown {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                self.win_pos[0],
                self.win_pos[1],
            )));
        }
        self.ever_shown = true;
        self.shown = true;
        // 每次露脸都重新列一遍麦克风：程序是常驻的（还可能开机就自启），主人新插的
        // 设备、拔掉的设备都得在打开设置窗这一刻反映出来 —— 否则"选中的那台不在线"
        // 那行提醒在最需要它的时候不亮，而录音已经悄悄退回系统默认设备了。
        // （`SettingsApp::new` 里也列过一次：正常双击启动时窗口直接可见、不走这里。）
        self.settings.refresh_mics();
        // 显示之前先解除最小化：窗口处于最小化状态时 winit 会跳过抢焦点，
        // 主人把设置窗最小化后，从托盘"打开设置"或双击 exe 都恢复不回来。
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        // 抢前台至少延后一帧（原因见 `pending_focus_at` 的注释）
        self.pending_focus_at = Some(ctx.cumulative_pass_nr());
    }

    /// 收起窗口到托盘（进程继续在后台跑）
    fn hide_window(&mut self, ctx: &egui::Context) {
        self.shown = false;
        // 配对码界面已经看不见了：取消还在等待的配对会话，不占着配对端口
        self.settings.on_settings_hidden();
        self.settings.dismiss_transient_dialogs();
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    /// 程序退出前收尾插件系统：先向正在运行的已订阅插件发退出事件（绝不为发事件
    /// 启动新进程），再停掉全部插件进程并唤醒空闲调度线程退出。
    fn shutdown_plugins(&self) {
        self.plugins
            .notify_subscribers(plugins::protocol::EVENT_APP_EXIT, serde_json::json!({}));
        self.plugins.shutdown();
    }

    /// 托盘图标与菜单文案跟随录音状态
    fn sync_tray(&mut self) {
        let snap = self.shared.snapshot();
        // 图标只有三档（就绪 / 录音中 / 出错）。「结果已放进剪贴板」借用"出错"那一档：
        // 它同样意味着"该看一眼提示"，而悬浮文字会把话说清楚 —— 不弹窗是主人的要求，
        // 托盘就成了唯一不打扰的提示通道。
        let state = if snap.recording || snap.plugin_processing {
            TrayState::Recording
        } else if snap.error.is_some() || snap.notice.is_some() {
            TrayState::Error
        } else {
            TrayState::Idle
        };
        if self.tray_state != state {
            // 记账必须在 `if let Some(tray)` **里面**：托盘还没建好时（开机太早、
            // 外壳没起来，见 `logic` 里 30 秒一次的重试）如果照样把它记成"已经是新
            // 状态了"，等托盘真的建出来，`tray_state == state` 就成立、`set_icon`
            // 被跳过 —— 新托盘一直挂着 `build_tray` 给的就绪图标与默认悬浮文字，
            // 直到下一次状态翻转。界面在骗人。
            if let Some(tray) = &self.tray {
                if let Err(e) = tray.set_icon(Some(icon_for(state))) {
                    log::log(format!("更新托盘图标失败：{e}"));
                }
                self.tray_state = state;
            }
        }
        // 菜单文案只在状态翻转时改一次，避免每帧都去动原生菜单。
        // 麦克风已释放、正在等服务端结果时显示「识别中…」，不能继续写成「停止录音」。
        let menu_state = if snap.recording {
            TrayMenuState::Recording
        } else if snap.plugin_processing {
            TrayMenuState::PluginProcessing
        } else if snap.recognizing {
            TrayMenuState::Recognizing
        } else {
            TrayMenuState::Idle
        };
        if self.tray_menu_state != Some(menu_state) {
            self.record_item.set_text(match menu_state {
                TrayMenuState::Recording => "停止录音",
                TrayMenuState::PluginProcessing => "插件处理中…",
                TrayMenuState::Recognizing => "识别中…",
                TrayMenuState::Idle => "开始录音",
            });
            self.tray_menu_state = Some(menu_state);
        }
        // 悬浮条锁定状态改变时，同步托盘菜单文字（锁定时点它解锁）
        let locked = self
            .cfg_shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .options
            .overlay_locked;
        if self.tray_lock_state != Some(locked) {
            self.lock_item.set_text(if locked {
                "解锁悬浮条位置"
            } else {
                "锁定悬浮条位置"
            });
            self.tray_lock_state = Some(locked);
        }
        // 没有悬浮条了，托盘提示文字就是唯一的状态反馈。
        // 出错时先报错误：旧提示（如"已自动结束本次录音"）不能盖住真正失败原因。
        let tooltip = if snap.recording {
            "BBVoxi · 正在录音，结束请再点一次或用快捷键".to_string()
        } else if snap.plugin_processing {
            "BBVoxi · 插件处理中…".to_string()
        } else if snap.recognizing {
            "BBVoxi · 正在识别，请稍候…".to_string()
        } else if snap.error.is_some() {
            "BBVoxi · 上次识别出错（打开设置查看）".to_string()
        } else if let Some(notice) = &snap.notice {
            format!("BBVoxi · {notice}")
        } else {
            "BBVoxi 语音输入法".to_string()
        };
        if self.tray_tooltip.as_deref() != Some(tooltip.as_str()) {
            // 同上：托盘不在时不许记账，否则托盘建好之后这句提示永远不会被写上
            if let Some(tray) = &self.tray {
                let _ = tray.set_tooltip(Some(&tooltip));
                self.tray_tooltip = Some(tooltip);
            }
        }
    }
}

/// 从配置解析插件语音快捷键：未启用返回 None；非法或与普通语音重号时回退默认 Win+Alt。
fn plugin_voice_hotkey_from_config(cfg: &mut Config) -> Option<hotkey::Hotkey> {
    if !cfg.plugin_voice.enabled {
        return None;
    }
    let fallback = hotkey::parse(crate::config::DEFAULT_PLUGIN_VOICE_HOTKEY)
        .expect("默认插件语音快捷键必须能解析");
    match hotkey::parse(&cfg.plugin_voice.hotkey) {
        Ok(hk) => {
            // 手改配置可能把插件快捷键写得和普通语音一样：普通语音优先，避免一组合两义。
            let normal = hotkey::parse(&cfg.hotkey).unwrap_or_default();
            if hk.same_combo(&normal) {
                log::log(format!(
                    "插件语音快捷键「{}」与普通语音快捷键重复，已回退默认 Win+Alt",
                    cfg.plugin_voice.hotkey
                ));
                cfg.plugin_voice.hotkey = fallback.to_config();
                Some(fallback)
            } else {
                Some(hk)
            }
        }
        Err(e) => {
            log::log(format!(
                "插件语音快捷键配置「{}」无法解析（{e}），已回退默认 Win+Alt",
                cfg.plugin_voice.hotkey
            ));
            cfg.plugin_voice.hotkey = fallback.to_config();
            Some(fallback)
        }
    }
}

/// 解析并应用持久输入配置（启动时调用）：
/// - 手势非法、或组合键型与普通/已启用的插件语音快捷键冲突 → 回退默认「双击 Ctrl」并记日志；
/// - 暂停手势非法/与开始手势相同 → 清成「跟随开始键」；
/// - 开关关闭时仍把解析后的值写进钩子（`set_persistent` 会按开关禁用），之后打开即可用。
fn apply_persistent_from_config(
    cfg: &mut Config,
    normal: hotkey::Hotkey,
    plugin: Option<hotkey::Hotkey>,
) {
    let normal_text = normal.to_config();
    let plugin_text = plugin.map(|p| p.to_config());
    let (start, stop) = match hotkey::validate_persistent(
        &cfg.persistent.start,
        cfg.persistent.stop.as_deref(),
        &normal_text,
        plugin_text.as_deref(),
    ) {
        Ok((s, st)) => {
            // 手写配置（没写 combo: 前缀等）在内存里规范成标准写法，界面显示一致
            cfg.persistent.start = s.to_config();
            cfg.persistent.stop = st.map(|g| g.to_config());
            (Some(s), st)
        }
        Err(e) => {
            log::log(format!(
                "持久输入手势配置无法使用（{e}），已回退默认「双击 Ctrl」"
            ));
            cfg.persistent.start = crate::config::DEFAULT_PERSISTENT_START.into();
            cfg.persistent.stop = None;
            (
                Some(hotkey::Gesture::DoubleTap(hotkey::ModKind::Ctrl)),
                None,
            )
        }
    };
    hotkey::set_persistent(
        cfg.persistent.enabled,
        start,
        stop,
        cfg.persistent.double_tap_speed.window_ms(),
    );
}

impl App {
    /// 让 Windows 原生标题栏跟着当前主题走（浅紫/浅蓝/米白/浅绿/深色各用对应底色与字色）。
    /// 只在深浅或配色变化时调一次系统接口；拿不到窗口句柄（如测试环境）就安静跳过。
    fn sync_titlebar(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        #[cfg(windows)]
        {
            use raw_window_handle::HasWindowHandle as _;
            let dark = ctx.global_style().visuals.dark_mode;
            let (bg_rgb, text_rgb) = ui::titlebar_colors_for_ctx(ctx, dark);
            let next = (dark, bg_rgb, text_rgb);
            if self.titlebar_state == Some(next) {
                return;
            }
            let hwnd = frame.window_handle().ok().and_then(|h| match h.as_raw() {
                raw_window_handle::RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
                _ => None,
            });
            if let Some(hwnd) = hwnd {
                set_titlebar_style(hwnd, dark, bg_rgb, text_rgb);
                self.titlebar_state = Some(next);
            }
        }
        #[cfg(not(windows))]
        let _ = (ctx, frame);
    }
}

impl App {
    /// 按需安排下一帧重绘（替代原来「窗口可见/隐藏都每 100ms 重绘一次」的空转）：
    /// - 检查更新/下载/重启：每 100ms 收一次后台线程消息；
    /// - 底部状态条：到自动消失那个时间点再画一帧把它收起；
    /// - 设备互联页：每 0.5 秒刷新一次配对倒计时与 WebDAV/P2P 同步状态（它们由后台线程更新）。
    ///
    /// 其余情况完全靠输入事件、托盘事件、重复启动唤醒、录音状态变化（Shared::update）触发重绘。
    fn schedule_repaint(&self, ctx: &egui::Context) {
        if self.settings.needs_immediate_logic_tick() {
            // 收起窗口/重启退出/悬浮条重新定位：这些都是界面当帧改了状态、要主程序下一帧
            // 跑 logic 执行的，必须立刻补一帧（否则事件驱动下没人叫醒下一帧）。
            ctx.request_repaint();
        }
        if self.settings.update_polling_needed() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if let Some(remain) = self.settings.status_remaining() {
            ctx.request_repaint_after(remain);
        }
        if self.settings.needs_live_refresh() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
}

impl eframe::App for App {
    /// eframe 0.35：窗口隐藏时仍会调用 logic，托盘状态都在这里维护
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        // 深色主题时让 Windows 原生标题栏同步变深（浅色主题恢复浅色）
        self.sync_titlebar(ctx, frame);
        // 已经进入正常事件循环，清掉上次升级留下的旧版备份；任何更早的启动失败都会
        // 在到达这里之前返回，备份仍然保留，供主人手动恢复。
        if self.startup_cleanup_pending {
            self.startup_cleanup_pending = false;
            update::cleanup_stale_backup();
            // 安装版升级完成后新进程启动时清理临时目录里的安装包（失败留给下次启动再清）
            update::cleanup_stale_temp_installers();
        }
        // 「启动后直接缩在后台」这件事必须在这里补发，不能只靠 NativeOptions 的
        // `with_visible(false)`：eframe 在首帧渲染完之后会**无条件**把窗口设成可见
        // （epi_integration::post_rendering），那一下会盖掉我们的隐藏请求。
        // 窗口隐藏时 eframe 照常每帧调用 logic，所以这里补发一定生效。
        //
        // 会话线程**不会**请求显示窗口（结果改走剪贴板时也不弹）：主人正在别的
        // 程序里干活，窗口自己跳出来既打断他、又会被当成"软件乱跳"。
        // 提示只在托盘与窗口内给。
        if !self.shown {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        // 托盘是开机静默启动后**唯一**的可见入口：创建失败不能永久放弃（那样主人从此
        // 看不到任何界面），改为每 30 秒退避重试一次，等托盘服务恢复后自动补上。
        let tray_retry_due = self
            .tray_failed_at
            .is_none_or(|t| t.elapsed() >= TRAY_RETRY_INTERVAL);
        if self.tray.is_none() && tray_retry_due {
            match self.build_tray() {
                Ok(t) => {
                    self.tray = Some(t);
                    self.tray_failed_at = None;
                }
                Err(e) => {
                    log::log(format!("创建托盘图标失败（30 秒后重试）：{e}"));
                    self.tray_failed_at = Some(std::time::Instant::now());
                }
            }
        }
        self.sync_tray();

        // 更新线程的消息也要在后台帧里收：窗口收起时 `ui()` 不再绘制，
        // 只在 `ui()` 里收的话，「重启成功」会被永远卡在通道里 —— 老进程不退出、
        // 新进程抢不到单实例锁只能退出，最后结果是一个进程都不剩。
        self.settings.poll_update();

        // 改键捕捉必须跟着设置界面一起结束：界面收起后 `ui()` 不再运行，
        // 若 `paused` 留在 true，全局快捷键会**彻底失效**且毫无提示。
        // 这里兜住所有收起路径（含托盘触发录音时的隐藏），见该方法上的说明。
        if self.settings.reap_capture_if_ui_gone() {
            log::log("设置窗已不在，自动结束改键捕捉（否则全局快捷键会一直失效）");
        }

        // --settings 启动时把窗口拉到最前面（否则会被其他窗口挡住）
        if self.focus_once {
            self.focus_once = false;
            self.show_settings(ctx);
        }

        // 重复启动 exe：第二个实例已退出，后台等待线程收到命名事件并置位，这里弹窗
        // 重复启动 exe：第二个实例已退出，后台等待线程收到命名事件并置位，这里弹窗
        let wake_triggered = self.wake.is_some() && self.wake_pending.swap(false, Ordering::AcqRel);
        if wake_triggered {
            log::log("收到重复启动请求，打开设置窗");
            self.show_settings(ctx);
        }

        // 抢前台：只有真的**跨过了一帧**才发 Focus（时机见 `pending_focus_at` 的注释）。
        // 同一个 logic() 里 `Visible(true)` 与 `Focus` 同帧下发，经常抢不到前台。
        if let Some(at) = self.pending_focus_at {
            if ctx.cumulative_pass_nr() > at {
                self.pending_focus_at = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }

        // 关闭按钮 = 隐藏到托盘，不退出进程。但改过配置还没保存时，先问一句 ——
        // 旧实现是直接隐藏，改了半天 API Key / 快捷键点一下 ✕ 就没了，一声不吭。
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.settings.has_unsaved_changes() {
                self.settings.ask_before_close();
            } else {
                self.settings.cancel_capture();
                self.hide_window(ctx);
            }
        }
        // 关窗确认里选了「保存并关闭 / 不保存」：窗口显隐统一由这里执行
        if self.settings.take_hide_request() {
            self.settings.cancel_capture();
            self.hide_window(ctx);
        }
        // 更新装好后主人点了「立刻重启」：新进程已经拉起来了（见 ui 里那个方法），
        // 这里只负责**收尾退出** —— 托盘图标必须先析构，否则它会残留在托盘里
        // （`process::exit` 不跑 Drop），和托盘菜单里的「退出」是同一套规矩。
        if self.settings.take_restart_request() {
            // 点「立刻重启」到确认新进程/安装程序启动的这半秒里，主人仍可能按快捷键开始录音；
            // 真正退出前再查一次，正在说话就留下，绝不硬杀会话。
            let snap = self.shared.snapshot();
            if snap.recording || snap.recognizing {
                log::log("更新重启被拦下：等待期间又开始了录音或识别");
                self.show_settings(ctx);
                self.settings.warn_restart_busy();
            } else if self.settings.has_unsaved_changes() {
                log::log("更新重启被拦下：等待期间又产生了未保存的改动");
                self.show_settings(ctx);
                self.settings.warn_restart_unsaved();
            } else {
                if self.settings.is_installed_release() {
                    // 安装版在这里（真正准备退出前）才启动静默安装程序：
                    // 启动失败则不退出，旧程序保持可用并显示中文错误。
                    let version = self.settings.restart_target_version();
                    if let Err(e) = update::restart(&version) {
                        log::log(format!("启动更新安装程序失败：{e:#}"));
                        self.show_settings(ctx);
                        self.settings.fail_restart_attempt(format!("{e:#}"));
                        return;
                    }
                    log::log("更新安装程序已启动，退出本进程交给安装程序");
                } else {
                    log::log("更新完成，退出本进程交给新版本");
                }
                self.shared.flush_persistence();
                self.clipboard_sync.shutdown();
                self.webdav_sync.shutdown();
                self.shutdown_plugins();
                self.tray = None;
                std::process::exit(0);
            }
        }

        let menu_events: Vec<MenuEvent> = TRAY_MENU_EVENTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        for event in menu_events {
            if event.id == self.open_item.id() {
                self.show_settings(ctx);
            } else if event.id == self.record_item.id() {
                let snap = self.shared.snapshot();
                if snap.recognizing || snap.plugin_processing {
                    log::log("托盘：正在识别或插件处理中，忽略开始/停止录音");
                } else {
                    let recording = snap.recording;
                    log::log(if recording {
                        "托盘：停止录音"
                    } else {
                        "托盘：开始录音（普通语音）"
                    });
                    let _ = self.cmd_tx.send(if recording {
                        Cmd::Stop
                    } else {
                        Cmd::Start(session::InputMode::Normal)
                    });
                }
            } else if event.id == self.lock_item.id() {
                let locked = self
                    .cfg_shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .options
                    .overlay_locked;
                self.settings.set_overlay_locked(!locked);
                log::log(if locked {
                    "托盘：解锁悬浮条位置"
                } else {
                    "托盘：锁定悬浮条位置（鼠标点击穿透）"
                });
            } else if event.id == self.quit_item.id() {
                // 正在录音/识别时直接 `process::exit` 会把这次说话硬杀：已经实时
                // 打出去的预览文字留在目标程序里变成半句话，最终结果也丢了。
                // 先拦下并说明原因（和"更新后立刻重启"用的是同一条规矩）。
                let snap = self.shared.snapshot();
                // 设置里改了东西还没保存时，直接退出会把改动静默丢掉；
                // 亮出设置窗并说明原因，让主人自己决定是保存还是放弃。
                if snap.recording || snap.recognizing {
                    log::log("托盘退出被拦下：正在录音或识别");
                    self.show_settings(ctx);
                    self.settings.warn_busy_before_quit();
                } else if self.settings.update_in_progress() {
                    log::log("托盘退出被拦下：更新正在下载/安装/重启");
                    self.show_settings(ctx);
                    self.settings.warn_update_before_quit();
                } else if self.settings.has_unsaved_changes() {
                    log::log("托盘退出被拦下：设置里有未保存的改动");
                    self.show_settings(ctx);
                    self.settings.warn_unsaved_before_quit();
                } else {
                    log::log("用户退出");
                    self.shared.flush_persistence();
                    self.clipboard_sync.shutdown();
                    self.webdav_sync.shutdown();
                    self.shutdown_plugins();
                    self.tray = None; // 先析构托盘图标：process::exit 不跑 Drop，图标会一直残留在托盘
                    std::process::exit(0);
                }
            }
        }
        if TRAY_OPEN_REQUESTED.swap(false, Ordering::AcqRel) {
            log::log("托盘：左键点击图标，直接打开设置窗");
            self.show_settings(ctx);
        }

        // 拖动刚结束：把新位置落盘（用「已保存的配置 + 新位置」，不带未保存的改动）
        // 必须先落盘再同步到设置窗：写盘失败时不能把没保存的新位置塞进编辑区。
        if let Some(pos) = self.overlay.take_pos_to_persist() {
            self.settings.persist_overlay_pos(pos);
        }
        // 悬浮条拖动后写进配置的新位置要同步进设置窗口的工作副本，
        // 否则下次点「保存」会拿旧位置把拖动结果覆盖回去。
        let shared_pos = self
            .cfg_shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .options
            .overlay_pos;
        self.settings.sync_overlay_pos(shared_pos);
        // 恢复默认位置/写盘回滚后，让悬浮条窗口立刻按新配置重新定位，不等下次录音。
        if self.settings.take_overlay_pos_reset() {
            self.overlay.reload_position();
        }

        // 录音/识别中注册悬浮条视口，空闲时让 egui 自动关闭它（不占资源）
        self.overlay.frame(ctx);

        // 事件驱动重绘：不再无条件每 100ms 重绘一次（原来空闲也持续画帧，显卡驱动
        // 一直占 2%~3% GPU）。窗口可见时由 `ui()` 末尾按需安排下一帧；这里只管
        // 隐藏窗口时还需要继续轮询的后台更新流程与「刚显示窗口、跨帧补发焦点」。
        if self.settings.update_polling_needed() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if self.tray.is_none() {
            // 托盘没建出来时（开机太早、外壳没起来）仍按 30 秒重试：
            // 没有托盘就没有任何可见入口，事件驱动下必须自己安排下一次重试的帧。
            let wait = self
                .tray_failed_at
                .map(|t| TRAY_RETRY_INTERVAL.saturating_sub(t.elapsed()))
                .unwrap_or(TRAY_RETRY_INTERVAL);
            ctx.request_repaint_after(wait.max(Duration::from_secs(1)));
        }
        if self.pending_focus_at.is_some() {
            // 抢前台要等累计 pass 数变大后再补发 Focus（见 show_settings 的说明）
            ctx.request_repaint();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // 版面由设置界面自己安排（底部面板 + 中央面板），这里不要再套一层
        self.settings.ui(ui);
        // 这一帧有用户输入（点击/按键/滚轮等）就再画一帧：本软件的弹窗关闭、状态消息
        // 等有些是在绘制完成后才改状态，需要下一帧才能反映出来；空闲无输入时不会重绘。
        if ui.ctx().input(|i| !i.events.is_empty()) {
            ui.ctx().request_repaint();
        }
        // 事件驱动重绘：只在确实需要下一帧时安排（空闲完全不重绘，GPU 占用归零）
        self.schedule_repaint(ui.ctx());
    }

    /// 清屏统一用全透明黑：主窗口由设置页自己铺不透明底色；悬浮条前景窗口只画波形/时间，
    /// 背景由独立毛玻璃窗口提供。清屏若带主题 RGB，会在抗锯齿边缘混进底色形成彩边。
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }
}

/// 托盘鼠标事件是否该直接打开设置窗。
///
/// 左键松开（或左键双击）→ 打开整个软件界面；右键/中键、以及左键按下那一刻都不抢：
/// 右键要留给系统弹托盘菜单，按下就弹窗会在拖动/误触时提前把窗口叫出来。
fn tray_click_opens_settings(button: MouseButton, state: Option<MouseButtonState>) -> bool {
    button == MouseButton::Left && state != Some(MouseButtonState::Down)
}

fn icon_for(state: TrayState) -> Icon {
    let bytes = match state {
        TrayState::Idle => ICON_IDLE,
        TrayState::Recording => ICON_REC,
        TrayState::Error => ICON_ERR,
    };
    Icon::from_rgba(bytes.to_vec(), 32, 32).expect("图标资源应为 32x32 RGBA")
}

/// 设置窗口标题栏 / 任务栏 / Alt+Tab 用的图标（128x128 原始 RGBA）
fn window_icon() -> egui::IconData {
    egui::IconData {
        rgba: ICON_WINDOW.to_vec(),
        width: 128,
        height: 128,
    }
}

// 图标资源由 scripts/make_icons.py 从源图去背后导出（去掉了棋盘格背景，保留透明通道）
static ICON_IDLE: &[u8] = include_bytes!("../assets/rgba32_idle.bin");
static ICON_REC: &[u8] = include_bytes!("../assets/rgba32_rec.bin");
static ICON_ERR: &[u8] = include_bytes!("../assets/rgba32_err.bin");
static ICON_WINDOW: &[u8] = include_bytes!("../assets/rgba128_window.bin");

#[cfg(test)]
mod bench;

/// 测试专用分配计数：按线程开关统计分配次数与字节数，给性能基准提供客观数据。
/// 只存在于测试二进制，不影响正式版本（正式版本没有 `#[global_allocator]`）。
#[cfg(test)]
mod test_alloc {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    pub struct CountingAlloc;

    thread_local! {
        static TRACK: Cell<bool> = const { Cell::new(false) };
        static ALLOCS: Cell<u64> = const { Cell::new(0) };
        static BYTES: Cell<u64> = const { Cell::new(0) };
    }

    fn note(size: usize) {
        // 分配器里绝不能 panic，也不能在这里再触发堆分配：Cell + try_with 都是纯 TLS 访问
        let _ = TRACK.try_with(|on| {
            if on.get() {
                let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
                let _ = BYTES.try_with(|b| b.set(b.get().saturating_add(size as u64)));
            }
        });
    }

    unsafe impl GlobalAlloc for CountingAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            note(layout.size());
            System.alloc(layout)
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            System.dealloc(ptr, layout)
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            note(layout.size());
            System.alloc_zeroed(layout)
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            note(new_size);
            System.realloc(ptr, layout, new_size)
        }
    }

    #[global_allocator]
    static GLOBAL: CountingAlloc = CountingAlloc;

    /// 在当前线程开启计数执行 `f`，返回 (结果, 分配次数, 分配字节数)。
    pub fn measure<T>(f: impl FnOnce() -> T) -> (T, u64, u64) {
        let _ = ALLOCS.try_with(|c| c.set(0));
        let _ = BYTES.try_with(|b| b.set(0));
        let _ = TRACK.try_with(|t| t.set(true));
        let out = f();
        let _ = TRACK.try_with(|t| t.set(false));
        let allocs = ALLOCS.try_with(|c| c.get()).unwrap_or(0);
        let bytes = BYTES.try_with(|b| b.get()).unwrap_or(0);
        (out, allocs, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 系统字体必须走只读文件映射并保持 Borrowed，不能再以 Owned 方式整份塞进堆：
    /// egui 0.35 会把 Owned 字体再复制一份给 FontFace，微软雅黑常规 + 粗体在堆里变成
    /// 两份（实测仅加载字体就多占约 74 MB 私有内存）。映射失败时才允许退回整份读取。
    #[test]
    fn system_fonts_are_memory_mapped_and_borrowed_not_copied() {
        let path = "C:\\Windows\\Fonts\\msyh.ttc";
        assert!(
            std::path::Path::new(path).exists(),
            "测试需要系统微软雅黑字体：{path}"
        );
        let data = load_font_data(path).expect("应能映射系统字体");
        let file_len = std::fs::metadata(path).unwrap().len();
        match &data.font {
            std::borrow::Cow::Borrowed(bytes) => {
                assert_eq!(bytes.len() as u64, file_len, "映射长度必须等于字体文件大小");
                assert!(bytes.len() >= 12, "映射出来的必须是完整字体文件字节");
            }
            std::borrow::Cow::Owned(_) => {
                panic!("字体必须保持 Borrowed（只读映射），Owned 会让 egui 在堆里复制两份")
            }
        }
        // 映射出来的字体能真正送给 egui 排版出中文（保证映射/解析/绘制链路正常）
        let ctx = egui::Context::default();
        setup_cjk_font(&ctx);
        ui::setup_style(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(580.0, 600.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            ui.label("中文字体映射检查 123");
        });
        assert!(
            ctx.fonts(|f| f.num_galleys_in_cache()) > 0,
            "映射字体必须能正常排版出文字"
        );

        // 不存在的字体文件不能 panic，返回 None 让调用方回退
        assert!(map_font_file("C:\\Windows\\Fonts\\__bbvoxi_not_exist__.ttf").is_none());
        assert!(load_font_data("C:\\Windows\\Fonts\\__bbvoxi_not_exist__.ttf").is_none());
    }

    /// 唤醒机制的内核对象语义（不启 UI、不开窗口）：
    /// 同名事件是同一个内核对象；置位后 poll 能看到一次，且自动复位
    /// （一次唤醒只弹一次窗）。测试事件名与正式版隔离，正式软件开着也不影响本测试。
    #[test]
    fn rgb_to_colorref_uses_bbggrr_order() {
        // Windows COLORREF 低字节为红、中字节为绿、高字节为蓝
        assert_eq!(rgb_to_colorref([0xED, 0xF3, 0xF9]), 0x00F9_F3ED);
        assert_eq!(rgb_to_colorref([0x11, 0x22, 0x33]), 0x0033_2211);
    }

    #[test]
    fn wake_event_test_name_is_isolated_from_production() {
        assert_ne!(
            wake_event_name(),
            "BBVoxi_ShowSettings",
            "测试进程必须使用独立唤醒事件名，不能与正在运行的正式软件抢事件或弹它的窗口"
        );
    }

    #[test]
    fn wake_event_signal_is_seen_once_and_auto_resets() {
        let first = WakeEvent::create().expect("创建命名事件应成功");
        assert!(!first.poll(), "刚创建的事件不应处于置位状态");
        WakeEvent::signal_running_instance();
        assert!(first.poll(), "第二实例置位后，第一实例应能轮询到唤醒");
        assert!(!first.poll(), "自动复位：一次唤醒只应弹出一次设置窗");
    }

    /// 托盘左键单击直接开设置窗；右键留给托盘菜单，按下那一刻也不抢
    #[test]
    fn left_tray_click_opens_settings_and_right_click_is_left_for_menu() {
        assert!(tray_click_opens_settings(
            MouseButton::Left,
            Some(MouseButtonState::Up)
        ));
        assert!(
            tray_click_opens_settings(MouseButton::Left, None),
            "左键双击也要能打开设置窗"
        );
        assert!(
            !tray_click_opens_settings(MouseButton::Left, Some(MouseButtonState::Down)),
            "左键按下那一刻不弹，松开再打开"
        );
        assert!(
            !tray_click_opens_settings(MouseButton::Right, Some(MouseButtonState::Up)),
            "右键要留给托盘菜单"
        );
        assert!(!tray_click_opens_settings(
            MouseButton::Middle,
            Some(MouseButtonState::Up)
        ));
    }
}
