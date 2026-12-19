//! 录音悬浮条：屏幕底部居中的**圆角长方形**悬浮条，显示实时彩虹波形、计时和状态。
//!
//! 设计取舍（为什么这样做）：
//! - **圆角长方形**：窗口用 Win32 `SetWindowRgn` 裁成圆角长方形（见 `apply_rounded_region`），
//!   就算显卡/驱动不支持逐像素透明，四角也不存在、不会露出直角方块；
//!   内部是深靛蓝玻璃底 + 细亮边，只留彩色波形、大号等宽计时与状态文字。
//! - **同进程 egui 第二视口**：复用主界面的字体、主题和渲染栈，不新开进程/线程，
//!   不加载图片或动图；只在录音/识别期间注册，空闲时视口直接销毁，平时零占用。
//! - **无左右图标**：按主人要求去掉最左红点与最右按钮/小锁；取消用 Esc、锁定在托盘/设置里。
//! - **纯矢量绘制**：波形条、圆点、文字描边全是矩形/线段/字形，
//!   每帧不分配内存；动画只在录音时以约 30 帧刷新。
//! - **音量来自音频回调**：`audio::start` 在原有回调里顺手算 RMS 写进原子值，
//!   这里只做取值、平滑和绘制，不加锁、不做 FFT。
//! - **不抢焦点**：视口初始不激活 + 鼠标点击穿透（锁定时）+ Win32 补上
//!   `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`。v1.0 的悬浮条就栽在抢焦点上
//!   （打出来的字进了悬浮条自己），这条红线必须守住。
//! - **可拖动 / 可锁定 / 三档大小**：未锁定时按住胶囊拖动、位置写入配置；
//!   锁定后鼠标完全穿透，只能在托盘菜单或设置页解锁。

use crate::config::{Config, OverlaySize};
use crate::session::Shared;
use eframe::egui;
use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// 悬浮视口的窗口标题：仅用于 Win32 按标题找到它并补上「不激活」样式，界面看不到。
const OVERLAY_TITLE: &str = "BBVoxi Overlay";

/// 默认位置距离工作区底部（任务栏上沿）的距离（逻辑像素）
const BOTTOM_GAP: f32 = 72.0;

/// 视口 ID（固定值：每次注册都复用同一个，避免反复创建/销毁造成句柄抖动）
fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("bbvoxi_recording_overlay")
}

/// 三档大小对应的全部尺寸（逻辑像素）。改一处即可整体缩放，保证比例稳定。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub w: f32,
    pub h: f32,
    pub pad: f32,
    /// 中间彩虹波形：条宽、条间距、最大条高
    pub bar_w: f32,
    pub bar_gap: f32,
    pub bar_max_h: f32,
    /// 计时与「识别中…」的字号（加大过，远看清楚）
    pub font: f32,
    /// 圆角长方形的圆角半径（也是 Win32 窗口圆角区域的半径）
    pub radius: f32,
}

pub fn metrics(size: OverlaySize) -> Metrics {
    match size {
        OverlaySize::Small => Metrics {
            w: 172.0,
            h: 44.0,
            pad: 14.0,
            bar_w: 4.0,
            bar_gap: 4.0,
            bar_max_h: 26.0,
            font: 14.0,
            radius: 16.0,
        },
        OverlaySize::Medium => Metrics {
            w: 220.0,
            h: 54.0,
            pad: 16.0,
            bar_w: 5.0,
            bar_gap: 5.0,
            bar_max_h: 36.0,
            font: 17.0,
            radius: 18.0,
        },
        OverlaySize::Large => Metrics {
            w: 272.0,
            h: 66.0,
            pad: 20.0,
            bar_w: 6.0,
            bar_gap: 6.0,
            bar_max_h: 46.0,
            font: 21.0,
            radius: 22.0,
        },
    }
}

/// 把原始 RMS（0~1）映射成适合绘制的 0~1 音量。
///
/// 人耳对音量是对数感受，直接拿 RMS 画柱子会「小声几乎看不见、大声全顶满」；
/// 这里换算成约 -52dB~-8dB 的区间，静音就是 0，正常说话大约落在 0.4~0.9。
pub fn normalize_level(rms: f32) -> f32 {
    if !rms.is_finite() || rms <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * rms.max(1e-5).log10();
    // 比之前更灵敏一点（-50dB~-10dB）：正常说话就能把波形顶到六七成高
    ((db + 50.0) / 40.0).clamp(0.0, 1.0)
}

/// 把悬浮条位置限制在工作区内，防止拖出屏幕再也找不回来。
/// `work` = `[left, top, right, bottom]`（逻辑像素）。
pub fn clamp_position(pos: [f32; 2], win: [f32; 2], work: [f32; 4]) -> [f32; 2] {
    let [l, t, r, b] = work;
    let max_x = (r - l - win[0]).max(0.0);
    let max_y = (b - t - win[1]).max(0.0);
    [
        (pos[0] - l).clamp(0.0, max_x) + l,
        (pos[1] - t).clamp(0.0, max_y) + t,
    ]
}

/// 默认位置：工作区底部居中、离任务栏上沿 72 像素。
pub fn default_position(win: [f32; 2], work: [f32; 4]) -> [f32; 2] {
    let [l, _t, r, b] = work;
    let x = l + ((r - l - win[0]) / 2.0).max(0.0);
    let y = b - win[1] - BOTTOM_GAP;
    clamp_position([x, y], win, work)
}

/// 格式化计时 mm:ss（超过 99 分钟继续按分钟显示，不截断）
fn format_clock(secs: u64) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

/// 当前主屏工作区（逻辑像素，已排除任务栏）。
#[cfg(windows)]
fn work_area(ppp: f32) -> [f32; 4] {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut rect = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rect as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_ok() && rect.right > rect.left && rect.bottom > rect.top {
        let ppp = ppp.max(0.5);
        [
            rect.left as f32 / ppp,
            rect.top as f32 / ppp,
            rect.right as f32 / ppp,
            rect.bottom as f32 / ppp,
        ]
    } else {
        [0.0, 0.0, 1920.0, 1040.0]
    }
}

#[cfg(not(windows))]
fn work_area(_ppp: f32) -> [f32; 4] {
    [0.0, 0.0, 1920.0, 1040.0]
}

/// 按窗口标题找到本进程的悬浮条窗口。
///
/// 为什么要自己找 HWND：egui 的多视口不暴露子窗口句柄，而 winit 的
/// `with_active(false)` 只保证第一次显示不抢焦点；用户点它仍可能激活窗口
/// （v1.0 悬浮条就栽在这里）。找到后自己接管扩展样式，比依赖 winit 标志更可靠 ——
/// 注意不能交给 `ViewportCommand::MousePassthrough` 切换，winit 每次切换会
/// 用自己的标志表重写 GWL_EXSTYLE，把我们的 `WS_EX_NOACTIVATE` 一起抹掉。
#[cfg(windows)]
fn find_overlay_hwnd() -> Option<isize> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId,
    };

    struct Search {
        pid: u32,
        target: Vec<u16>,
        found: Option<isize>,
    }
    unsafe extern "system" fn proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = &mut *(lparam.0 as *mut Search);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != search.pid {
            return BOOL(1);
        }
        let mut buf = [0u16; 64];
        let len = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
        if len > 0 && buf[..len] == search.target[..] {
            search.found = Some(hwnd.0 as isize);
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut search = Search {
        pid: std::process::id(),
        target: OVERLAY_TITLE.encode_utf16().collect(),
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(proc), LPARAM(&mut search as *mut _ as isize));
    }
    search.found
}

#[cfg(not(windows))]
fn find_overlay_hwnd() -> Option<isize> {
    None
}

/// 改写悬浮条窗口扩展样式：
/// - 永远带 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`：点击不激活、不进任务栏/Alt+Tab
/// - `passthrough=true` 时再加 `WS_EX_TRANSPARENT | WS_EX_LAYERED`：鼠标点击穿透
/// - `passthrough=false` 时移除这两项：可拖动、可点取消/锁定按钮
///
/// 返回 `None` = 窗口句柄已失效（被销毁），调用方应重新查找；
/// `Some(changed)` 表示样式是否真的改写过。
#[cfg(windows)]
fn apply_overlay_window_style(raw: isize, passthrough: bool) -> Option<bool> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, IsWindow, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return None;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let mut want = ex | (WS_EX_NOACTIVATE.0 as isize) | (WS_EX_TOOLWINDOW.0 as isize);
        let click_through = (WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0) as isize;
        if passthrough {
            want |= click_through;
        } else {
            want &= !click_through;
        }
        if want == ex {
            return Some(false);
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }
    Some(true)
}

#[cfg(not(windows))]
fn apply_overlay_window_style(_raw: isize, _passthrough: bool) -> Option<bool> {
    Some(false)
}

/// 把悬浮条窗口剪成圆角长方形：即使显卡/驱动不支持逐像素透明，窗口本身也不再是
/// 直角长方形，四角直接不存在（桌面透出来）。
#[cfg(windows)]
fn apply_rounded_region(raw: isize, w: i32, h: i32, r: i32) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let hrgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, r * 2, r * 2);
        if hrgn.is_invalid() {
            return false;
        }
        // SetWindowRgn 成功后会接管 region 的所有权，无需自己 DeleteObject
        SetWindowRgn(hwnd, Some(hrgn), true) != 0
    }
}

#[cfg(not(windows))]
fn apply_rounded_region(_raw: isize, _w: i32, _h: i32, _r: i32) -> bool {
    true
}

/// 全局光标位置（物理像素）。拖动悬浮条必须用它算位移：
/// 窗口跟着鼠标移动时，窗口内的相对坐标会跳变，拿那个做增量会抖动/来回弹。
#[cfg(windows)]
fn global_cursor_physical() -> Option<[f32; 2]> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p).ok()? };
    Some([p.x as f32, p.y as f32])
}

#[cfg(not(windows))]
fn global_cursor_physical() -> Option<[f32; 2]> {
    None
}

/// 鼠标左键此刻是否按着（拖动结束的判据，不依赖窗口焦点）
#[cfg(windows)]
fn left_button_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 }
}

#[cfg(not(windows))]
fn left_button_down() -> bool {
    false
}

/// 悬浮条在两次回调之间保留的临时状态（平滑音量、拖动位置等）
struct OverlayUi {
    active: bool,
    pos: Option<[f32; 2]>,
    dragging: bool,
    /// 拖动中上一帧的全局光标位置（逻辑像素）
    last_cursor: Option<[f32; 2]>,
    /// 平滑后的音量（0~1）
    level: f32,
    /// 动画相位（秒）
    phase: f32,
    last_tick: Option<Instant>,
    /// 已找到的悬浮条窗口句柄（isize = HWND）；窗口重建时清空重找
    hwnd: Option<isize>,
    /// 上一次应用过的「鼠标穿透」状态（None = 还没应用过）
    style_passthrough: Option<bool>,
    /// 已应用的圆角窗口区域（物理宽、高、圆角半径）；变化时重设
    region: Option<(i32, i32, i32)>,
}

/// 悬浮条与主程序之间的桥：主程序每帧调用 [`OverlayBridge::frame`] 注册视口，
/// 视口回调里只读快照/音量原子值并画图。
#[derive(Clone)]
pub struct OverlayBridge {
    shared: Arc<Shared>,
    cfg: Arc<Mutex<Config>>,
    ui: Arc<Mutex<OverlayUi>>,
}

impl OverlayBridge {
    pub fn new(shared: Arc<Shared>, cfg: Arc<Mutex<Config>>) -> Self {
        Self {
            shared,
            cfg,
            ui: Arc::new(Mutex::new(OverlayUi {
                active: false,
                pos: None,
                dragging: false,
                last_cursor: None,
                level: 0.0,
                phase: 0.0,
                last_tick: None,
                hwnd: None,
                style_passthrough: None,
                region: None,
            })),
        }
    }

    fn config_parts(&self) -> (bool, bool, OverlaySize, Option<[i32; 2]>) {
        let c = self.cfg.lock().unwrap_or_else(|e| e.into_inner());
        (
            c.options.show_recording_pill,
            c.options.overlay_locked,
            c.options.overlay_size,
            c.options.overlay_pos,
        )
    }

    /// 确保悬浮条窗口的扩展样式与当前「是否鼠标穿透」一致。
    ///
    /// 不用 egui 的 `ViewportCommand::MousePassthrough`：winit 每次切换它都会用
    /// 自己的标志表重写 GWL_EXSTYLE，把我们加的 `WS_EX_NOACTIVATE` 一起抹掉，
    /// 窗口就又会抢焦点了。这里自己读写扩展样式，两项一起管住。
    fn sync_window_style(&self, passthrough: bool, m: &Metrics, ppp: f32) {
        let raw = {
            let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(raw) = st.hwnd {
                raw
            } else {
                let Some(raw) = find_overlay_hwnd() else {
                    return; // 窗口还没建好，下一次再试
                };
                st.hwnd = Some(raw);
                st.style_passthrough = None;
                st.region = None;
                crate::log::log("已接管悬浮条窗口样式（点击不激活、不进 Alt+Tab）");
                raw
            }
        };
        // 每次绘制都核对真实扩展样式（一次 GetWindowLongPtr 调用，成本可忽略）：
        // 万一别处把 WS_EX_NOACTIVATE 抹掉了（例如 winit 改了窗口标志），下一帧立刻补回来，
        // 而不是相信缓存一直不检查。
        match apply_overlay_window_style(raw, passthrough) {
            Some(changed) => {
                let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
                let changed_state = st.style_passthrough != Some(passthrough);
                st.style_passthrough = Some(passthrough);
                if changed || changed_state {
                    crate::log::log(format!(
                        "悬浮条窗口样式已更新：{}",
                        if passthrough {
                            "鼠标穿透（不挡点击）"
                        } else {
                            "可拖动（点击不抢焦点）"
                        }
                    ));
                }
            }
            None => {
                // 句柄失效（窗口被重建/关闭）：清掉，下一帧按标题重找
                let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
                st.hwnd = None;
                st.style_passthrough = None;
                st.region = None;
                return;
            }
        }
        // 圆角窗口区域：物理像素尺寸随 DPI/档位变化，变了才重设
        let pw = (m.w * ppp).round().max(1.0) as i32;
        let ph = (m.h * ppp).round().max(1.0) as i32;
        let pr = (m.radius * ppp).round().max(1.0) as i32;
        let want_region = (pw, ph, pr);
        let need_region = self
            .ui
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .region
            != Some(want_region);
        if need_region && apply_rounded_region(raw, pw, ph, pr) {
            self.ui
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .region = Some(want_region);
        }
    }

    fn persist_pos(&self, pos: [i32; 2]) {
        let mut c = self.cfg.lock().unwrap_or_else(|e| e.into_inner());
        if c.options.overlay_pos == Some(pos) {
            return;
        }
        c.options.overlay_pos = Some(pos);
        if let Err(e) = c.save() {
            crate::log::log(format!("保存悬浮条位置失败：{e:#}"));
        }
    }

    /// 主程序每帧调用：录音/识别时注册悬浮视口，空闲时让 egui 自动关闭它。
    pub fn frame(&self, ctx: &egui::Context) {
        let act = self.shared.activity();
        let (show, locked, size, saved_pos) = self.config_parts();
        let active = show && !act.test_mode && (act.recording || act.recognizing);

        if !active {
            let abandoned = {
                let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
                let was_dragging = std::mem::take(&mut st.dragging);
                st.active = false;
                let pos = st.pos.take();
                st.last_cursor = None;
                st.level = 0.0;
                st.last_tick = None;
                st.hwnd = None;
                st.style_passthrough = None;
                st.region = None;
                (was_dragging, pos)
            };
            // 录音结束得比松手还快（比如 5 秒测试刚好到点）时，也要把拖到的位置记住
            if abandoned.0 {
                if let Some(p) = abandoned.1 {
                    self.persist_pos([p[0].round() as i32, p[1].round() as i32]);
                }
            }
            return;
        }

        let m = metrics(size);
        let window_size = [m.w, m.h];
        let ppp = ctx.pixels_per_point().max(0.5);
        let work = work_area(ppp);
        let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
        if !st.active {
            st.active = true;
            st.pos = saved_pos.map(|[x, y]| [x as f32, y as f32]);
            st.dragging = false;
            st.last_cursor = None;
            st.level = 0.0;
            st.phase = 0.0;
            st.last_tick = Some(Instant::now());
        }
        let pos = match st.pos {
            Some(p) => clamp_position(p, window_size, work),
            None => default_position(window_size, work),
        };
        st.pos = Some(pos);
        drop(st);

        // 注意：这里固定不设置 with_mouse_passthrough —— 穿透状态由
        // `sync_window_style` 自己改 Win32 扩展样式维护（原因见那里）。
        // 识别中不需要任何鼠标交互，也一并设成穿透，避免挡住底下窗口的点击。
        let builder = egui::ViewportBuilder::default()
            .with_title(OVERLAY_TITLE)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false)
            .with_active(false)
            .with_has_shadow(false)
            .with_inner_size(window_size)
            .with_position(pos);
        let bridge = self.clone();
        ctx.show_viewport_deferred(viewport_id(), builder, move |ui, _class| {
            bridge.paint(ui);
        });

        // 窗口已存在时立刻同步（例如托盘/设置切换了锁定，或进入识别中）
        self.sync_window_style(locked || act.recognizing, &m, ppp);
    }

    /// 视口回调：画胶囊、处理拖动与按钮。
    fn paint(&self, ui: &mut egui::Ui) {
        let act = self.shared.activity();
        let (show, locked, size, _) = self.config_parts();
        if !(show && !act.test_mode && (act.recording || act.recognizing)) {
            return;
        }
        let m = metrics(size);
        // 首个绘制帧窗口已经存在，立刻接管扩展样式与圆角区域
        self.sync_window_style(
            locked || act.recognizing,
            &m,
            ui.ctx().pixels_per_point().max(0.5),
        );
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(m.w, m.h));
        let painter = ui.painter().with_clip_rect(rect);

        // —— 音量平滑与动画相位 ——
        let now = Instant::now();
        let (mut level, mut phase, dt) = {
            let st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
            let dt = st
                .last_tick
                .map(|t| now.duration_since(t).as_secs_f32().clamp(0.001, 0.1))
                .unwrap_or(0.016);
            (st.level, st.phase, dt)
        };
        let target = normalize_level(self.shared.level_now());
        let k = if target > level {
            (dt * 18.0).min(1.0)
        } else {
            (dt * 6.0).min(1.0)
        };
        level += (target - level) * k;
        phase = (phase + dt) % 1000.0;
        {
            let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
            st.level = level;
            st.phase = phase;
            st.last_tick = Some(now);
        }

        // —— 圆角长方形底板：深靛蓝半透明玻璃 + 细亮边 ——
        // 不再依赖「系统是否支持逐像素透明」：窗口本身被 Win32 圆角区域剪成圆角长方形，
        // 四角直接不存在，绝不会出现直角方块；支持透明时底色还带一点通透玻璃感。
        let pill = rect;
        let radius = CornerRadius::same(m.radius.round().clamp(1.0, 255.0) as u8);
        painter.rect_filled(
            pill,
            radius,
            Color32::from_rgba_unmultiplied(16, 19, 42, 226),
        );
        painter.rect_stroke(
            pill.shrink(0.8),
            CornerRadius::same((m.radius.round() as u8).saturating_sub(1)),
            Stroke::new(1.2, Color32::from_rgba_unmultiplied(208, 214, 255, 46)),
            StrokeKind::Inside,
        );
        // 顶部一条极淡高光：有点玻璃质感，不抢波形风头
        painter.line_segment(
            [
                Pos2::new(pill.left() + m.radius, pill.top() + 1.6),
                Pos2::new(pill.right() - m.radius, pill.top() + 1.6),
            ],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 28)),
        );

        let cy = rect.center().y;
        let recognizing = act.recognizing;
        let connecting = act.recording && act.started.is_none();
        let text_color = Color32::from_rgb(0xFF, 0xFE, 0xFF);

        if recognizing {
            // 识别中：三个小彩点 + 大号加粗文字（居中显示，不左右跳）
            let text_font = FontId::proportional(m.font);
            let text = "识别中…";
            let text_w = text_width_pts(&painter, text, &text_font);
            let dots_w = 34.0;
            let total = dots_w + 8.0 + text_w;
            let x0 = rect.center().x - total / 2.0;
            let dot_colors = [
                Color32::from_rgb(0xFF, 0x7F, 0x95), // 珊瑚粉
                Color32::from_rgb(0xA4, 0x7D, 0xFF), // 紫
                Color32::from_rgb(0x3C, 0xE0, 0xC7), // 青绿
            ];
            for (i, color) in dot_colors.iter().enumerate() {
                let t = (phase * 3.5 + i as f32 * 0.6).sin() * 0.5 + 0.5;
                let r = 2.2 + 1.6 * t;
                let c = Pos2::new(x0 + 9.0 + i as f32 * 10.5, cy);
                painter.circle_filled(c, r, *color);
            }
            outlined_text_at(
                &painter,
                x0 + dots_w + 8.0,
                cy,
                text,
                text_font,
                text_color,
                true,
            );
        } else if connecting {
            // 连接中：只居中显示大号文字，不画任何圆圈图案
            let text_font = FontId::proportional(m.font);
            let text = "正在连接…";
            let text_w = text_width_pts(&painter, text, &text_font);
            outlined_text_at(
                &painter,
                rect.center().x - text_w / 2.0,
                cy,
                text,
                text_font,
                text_color,
                false,
            );
        } else {
            // 录音中：左侧 9 根加大振幅的彩虹波形 + 右侧大号等宽计时
            let elapsed_text = format_clock(act.elapsed().as_secs());
            let timer_font = FontId::monospace(m.font);
            let timer_w = text_width_pts(&painter, &elapsed_text, &timer_font);
            let timer_x = pill.right() - m.pad - timer_w;
            outlined_text_at(
                &painter,
                timer_x,
                cy,
                &elapsed_text,
                timer_font,
                text_color,
                true,
            );

            let bars_left = pill.left() + m.pad;
            let bars_right = timer_x - m.pad * 0.8;
            const ENV: [f32; 9] = [0.36, 0.58, 0.78, 0.92, 1.0, 0.92, 0.78, 0.58, 0.36];
            // 取自 Logo 彩虹渐变：琥珀 → 珊瑚 → 粉 → 紫 → 天蓝 → 青 → 薄荷绿
            let palette: [Color32; 9] = [
                Color32::from_rgb(0xFF, 0xB6, 0x5C),
                Color32::from_rgb(0xFF, 0x98, 0x72),
                Color32::from_rgb(0xFF, 0x7F, 0x95),
                Color32::from_rgb(0xF0, 0x6B, 0xC8),
                Color32::from_rgb(0xB9, 0x7A, 0xFF),
                Color32::from_rgb(0x84, 0x98, 0xFF),
                Color32::from_rgb(0x5B, 0x9C, 0xFF),
                Color32::from_rgb(0x36, 0xD8, 0xE8),
                Color32::from_rgb(0x3D, 0xE3, 0xB8),
            ];
            let count = ENV.len();
            let total_w = count as f32 * m.bar_w + (count - 1) as f32 * m.bar_gap;
            let start_x = bars_left + ((bars_right - bars_left - total_w) * 0.5).max(0.0);
            // 振幅加大：音量映射更灵敏 + 再放大 1.3 倍，正常说话就能顶起大半条
            let base_amp = (level * 1.3).clamp(0.06, 1.0);
            for (i, env) in ENV.iter().enumerate() {
                let wobble = 0.76 + 0.24 * (phase * 8.0 + i as f32 * 0.75).sin();
                let h = (m.bar_max_h * base_amp * env * wobble).max(4.0);
                let cx = start_x + i as f32 * (m.bar_w + m.bar_gap) + m.bar_w / 2.0;
                let bar_radius = CornerRadius::same((m.bar_w / 2.0).ceil() as u8);
                let bar = Rect::from_center_size(Pos2::new(cx, cy), Vec2::new(m.bar_w, h));
                painter.rect_filled(bar, bar_radius, palette[i]);
            }
        }

        // —— 拖动（未锁定且非识别中时整条圆角条都能拖）——
        if !locked && !recognizing {
            let hover = ui.input(|i| i.pointer.hover_pos());
            let drag_resp = ui.interact(pill, ui.id().with("overlay_drag"), Sense::hover());
            let ppp = ui.ctx().pixels_per_point().max(0.5);
            let pressed = ui.input(|i| i.pointer.primary_pressed());
            let over_drag = hover.is_some_and(|p| pill.contains(p));
            let viewport_pos = ui
                .ctx()
                .input(|i| i.viewport().outer_rect)
                .map(|r| [r.min.x, r.min.y])
                .unwrap_or([0.0, 0.0]);
            let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
            if pressed && over_drag && !st.dragging {
                st.dragging = true;
                st.last_cursor = global_cursor_physical().map(|c| [c[0] / ppp, c[1] / ppp]);
            }
            if st.dragging {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                let still_down = if cfg!(windows) {
                    left_button_down()
                } else {
                    ui.input(|i| i.pointer.primary_down())
                };
                if !still_down {
                    let saved = st.pos;
                    st.dragging = false;
                    st.last_cursor = None;
                    drop(st);
                    if let Some(p) = saved {
                        self.persist_pos([p[0].round() as i32, p[1].round() as i32]);
                    }
                } else if let Some(cur_phys) = global_cursor_physical() {
                    let cur = [cur_phys[0] / ppp, cur_phys[1] / ppp];
                    if let Some(last) = st.last_cursor {
                        let dx = cur[0] - last[0];
                        let dy = cur[1] - last[1];
                        let work = work_area(ppp);
                        let old = st.pos.unwrap_or(viewport_pos);
                        let new =
                            clamp_position([old[0] + dx, old[1] + dy], [m.w, m.h], work);
                        st.pos = Some(new);
                        if new != old {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::OuterPosition(
                                Pos2::new(new[0], new[1]),
                            ));
                        }
                    }
                    st.last_cursor = Some(cur);
                }
            } else if drag_resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
        }

        // 约 30fps 重绘：只在悬浮条存活期间（录音/识别中）才有这个开销
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
}

/// 量一段文字在指定字体/字号下的宽度（逻辑像素）
fn text_width_pts(painter: &egui::Painter, text: &str, font: &FontId) -> f32 {
    painter
        .layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
        .size()
        .x
}

/// 画带深色描边的文字：白字 + 深色描边，深色圆角底上更醒目，白底应用里也读得清。
/// `bold=true` 时叠画一遍微偏移的同色字，模拟加粗（时间数字和「识别中」用）。
fn outlined_text_at(
    painter: &egui::Painter,
    left_x: f32,
    center_y: f32,
    text: &str,
    font: FontId,
    color: Color32,
    bold: bool,
) {
    let shadow_color = Color32::from_rgba_unmultiplied(10, 12, 26, 220);
    let shadow = painter.layout_no_wrap(text.to_owned(), font.clone(), shadow_color);
    let fg = painter.layout_no_wrap(text.to_owned(), font, color);
    let pos = Pos2::new(left_x, center_y - fg.size().y / 2.0);
    for (dx, dy) in [
        (-1.0, 0.0),
        (1.0, 0.0),
        (0.0, -1.0),
        (0.0, 1.0),
        (-0.85, -0.85),
        (0.85, -0.85),
        (-0.85, 0.85),
        (0.85, 0.85),
    ] {
        painter.galley(pos + Vec2::new(dx, dy), shadow.clone(), shadow_color);
    }
    if bold {
        painter.galley(pos + Vec2::new(0.7, 0.0), fg.clone(), color);
    }
    painter.galley(pos, fg, color);
}

/// 设置页用的三档文字
pub fn size_label(size: OverlaySize) -> &'static str {
    match size {
        OverlaySize::Small => "小",
        OverlaySize::Medium => "中",
        OverlaySize::Large => "大",
    }
}

/// 给外部（设置/托盘提示）用的状态描述：有位置记忆时说明「已记住拖动位置」。
pub fn saved_position_text(pos: Option<[i32; 2]>) -> String {
    match pos {
        Some([x, y]) => format!("已记住拖动位置（{x}, {y}）"),
        None => "默认位置：屏幕底部居中".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_level_is_zero_at_silence_and_grows_with_volume() {
        assert_eq!(normalize_level(0.0), 0.0);
        assert_eq!(normalize_level(f32::NAN), 0.0);
        let quiet = normalize_level(0.01);
        let normal = normalize_level(0.1);
        let loud = normalize_level(0.5);
        assert!(quiet > 0.0 && quiet < normal, "小声要能看见一点但不顶满");
        assert!(normal < loud, "声音越大柱子越高");
        assert!(loud <= 1.0, "最大不能超过 1");
        assert!((normalize_level(1.0) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn size_presets_grow_monotonically() {
        let s = metrics(OverlaySize::Small);
        let m = metrics(OverlaySize::Medium);
        let l = metrics(OverlaySize::Large);
        assert!(s.w < m.w && m.w < l.w);
        assert!(s.h < m.h && m.h < l.h);
        assert!(s.bar_max_h < m.bar_max_h && m.bar_max_h < l.bar_max_h);
        assert!(m.radius <= m.h / 2.0 + 0.01, "圆角不能超过半高");
        assert_eq!(size_label(OverlaySize::Small), "小");
        assert_eq!(size_label(OverlaySize::Medium), "中");
        assert_eq!(size_label(OverlaySize::Large), "大");
    }

    #[test]
    fn default_position_is_bottom_center_above_taskbar() {
        let win = [232.0, 50.0];
        let work = [0.0, 0.0, 1920.0, 1040.0];
        let [x, y] = default_position(win, work);
        assert!((x - (1920.0 - 232.0) / 2.0).abs() < 0.01, "水平居中");
        assert!((y - (1040.0 - 50.0 - 72.0)).abs() < 0.01, "离任务栏上沿 72px");
    }

    #[test]
    fn clamp_position_keeps_pill_inside_work_area() {
        let win = [232.0, 50.0];
        let work = [0.0, 0.0, 1920.0, 1040.0];
        assert_eq!(clamp_position([-500.0, -500.0], win, work), [0.0, 0.0]);
        assert_eq!(
            clamp_position([5000.0, 5000.0], win, work),
            [1920.0 - 232.0, 1040.0 - 50.0]
        );
        // 多显示器/负坐标工作区也要正确夹住
        let left_monitor = [-1920.0, 0.0, 0.0, 1040.0];
        let p = clamp_position([100.0, 500.0], win, left_monitor);
        assert!(p[0] <= -232.0, "不能跑到工作区外：{p:?}");
        assert!(p[0] >= -1920.0);
    }

    #[test]
    fn clock_formats_minutes_and_seconds() {
        assert_eq!(format_clock(0), "00:00");
        assert_eq!(format_clock(5), "00:05");
        assert_eq!(format_clock(65), "01:05");
        assert_eq!(format_clock(6000), "100:00");
    }
}
