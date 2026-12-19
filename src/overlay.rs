//! 录音悬浮条：屏幕底部居中的**圆角长方形**悬浮条，显示实时彩虹音符、彩虹计时和状态。
//!
//! 设计取舍（为什么这样做）：
//! - **圆角长方形**：窗口用 Win32 `SetWindowRgn` 裁成圆角长方形（见 `apply_rounded_region`），
//!   就算显卡/驱动不支持逐像素透明，四角也不存在、不会露出直角方块；
//!   内部是深靛蓝玻璃底 + 细亮边，只留彩色音符、大号等宽计时与状态文字。
//! - **留白左右对称**：宽度不写死，而是「左留白 + 音符组 + 间隔 + 计时 + 右留白」算出来的
//!   （`pill_width`）；内容整组水平居中（`centered_left`），左右留白因此永远相等。
//!   文字再按实测的字体墨迹中心做上下修正（`CJK_INK_DROP_EM` / `MONO_INK_RISE_EM`），
//!   免得「行框居中、墨迹偏上或偏下」造成上下留白不等。
//! - **一条彩虹**：9 根音符从琥珀过渡到薄荷绿；计时数字用同一条彩虹、方向相反
//!   （两端暖、中间冷），整条左右对称。
//! - **同进程 egui 第二视口**：复用主界面的字体、主题和渲染栈，不新开进程/线程，
//!   不加载图片或动图；只在录音/识别期间注册，空闲时视口直接销毁，平时零占用。
//! - **无左右图标**：按主人要求去掉最左红点与最右按钮/小锁；取消用 Esc、锁定在托盘/设置里。
//! - **纯矢量绘制**：音符条、圆点、文字描边全是矩形/线段/字形；动画只在录音时以约 30 帧刷新。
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
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, CornerRadius, FontId, Galley, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 悬浮视口的窗口标题：仅用于 Win32 按标题找到它并补上「不激活」样式，界面看不到。
const OVERLAY_TITLE: &str = "BBVoxi Overlay";

/// 默认位置距离工作区底部（任务栏上沿）的距离（逻辑像素）
const BOTTOM_GAP: f32 = 72.0;

/// 视口 ID（固定值：每次注册都复用同一个，避免反复创建/销毁造成句柄抖动）
fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("bbvoxi_recording_overlay")
}

/// 三档大小对应的全部尺寸（逻辑像素）。
///
/// 宽度故意不放进这里：它由 `pill_width` 按内容算出来，改字号/条宽/留白时
/// 不用再手工同步宽度，左右留白也就不会一边长一边短。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub h: f32,
    /// 左右留白：内容组两侧到圆角条边缘的距离，两侧相同
    pub pad: f32,
    /// 音符条：条宽、条间距、最大条高
    pub bar_w: f32,
    pub bar_gap: f32,
    pub bar_max_h: f32,
    /// 音符组与计时数字之间的间隔
    pub group_gap: f32,
    /// 计时与状态文字的字号（加大过，远看清楚）
    pub font: f32,
    /// 「识别中」三个小圆点：最大半径、圆心间距、圆点组与文字的间隔
    pub dot_r: f32,
    pub dot_gap: f32,
    pub dot_text_gap: f32,
    /// 圆角长方形的圆角半径（也是 Win32 窗口圆角区域的半径）
    pub radius: f32,
}

pub fn metrics(size: OverlaySize) -> Metrics {
    match size {
        OverlaySize::Small => Metrics {
            h: 44.0,
            pad: 14.0,
            bar_w: 4.0,
            bar_gap: 3.0,
            bar_max_h: 26.0,
            group_gap: 10.0,
            font: 16.0,
            dot_r: 3.0,
            dot_gap: 8.5,
            dot_text_gap: 6.5,
            radius: 15.0,
        },
        OverlaySize::Medium => Metrics {
            h: 54.0,
            pad: 18.0,
            bar_w: 5.0,
            bar_gap: 4.0,
            bar_max_h: 34.0,
            group_gap: 13.0,
            font: 20.0,
            dot_r: 3.8,
            dot_gap: 10.5,
            dot_text_gap: 8.0,
            radius: 18.0,
        },
        OverlaySize::Large => Metrics {
            h: 66.0,
            pad: 22.0,
            bar_w: 6.0,
            bar_gap: 5.0,
            bar_max_h: 44.0,
            group_gap: 16.0,
            font: 25.0,
            dot_r: 4.6,
            dot_gap: 12.5,
            dot_text_gap: 10.0,
            radius: 22.0,
        },
    }
}

/// 音符条根数（固定 9 根：中间最高、两边渐低，左右对称）
const BAR_COUNT: usize = 9;

/// 计时常规位数（mm:ss）。超过 99 分钟会多一位：条宽不变、内容仍居中，两侧留白同步变窄。
const TIMER_CHARS: usize = 5;

/// Hack 等宽字体一位数字的步进（em）。量不到字体时的兜底值，只影响留白大小、不影响对称。
const NOMINAL_ADV_EM: f32 = 0.602;

/// 音符组（全部音符条）的总宽度
pub fn bars_width(m: &Metrics) -> f32 {
    BAR_COUNT as f32 * m.bar_w + (BAR_COUNT - 1) as f32 * m.bar_gap
}

/// 悬浮条宽度 = 左留白 + 音符组 + 组间隔 + 五位计时 + 右留白。
///
/// 为什么按内容算：写死宽度时，音符组只能「在剩下的空间里居中」，
/// 左侧就会多出一截空白、右边紧贴留白 —— 正是「一边留白长一边留白短」的来源。
/// `mono_adv` 是等宽字体一位数字的宽度（逻辑像素）。
pub fn pill_width(m: &Metrics, mono_adv: f32) -> f32 {
    2.0 * m.pad + bars_width(m) + m.group_gap + TIMER_CHARS as f32 * mono_adv
}

/// 把一段内容水平居中放进圆角条：返回内容左缘的 x。
/// 左右留白因此必然相等（各 = `(pill_w - content_w) / 2`）。
pub fn centered_left(pill_w: f32, content_w: f32) -> f32 {
    (pill_w - content_w) * 0.5
}

/// 等宽字体一位数字的宽度（逻辑像素），从当前字体里量。
fn mono_advance(ctx: &egui::Context, font: f32) -> f32 {
    let w = ctx.fonts_mut(|f| f.glyph_width(&FontId::monospace(font), '0'));
    if w > 0.0 {
        w
    } else {
        font * NOMINAL_ADV_EM
    }
}

/// 取自 Logo 的彩虹色带：琥珀 → 橙珊瑚 → 珊瑚 → 粉 → 紫 → 蓝紫 → 天蓝 → 青 → 薄荷绿
const SPECTRUM: [(u8, u8, u8); 9] = [
    (0xFF, 0xB6, 0x5C),
    (0xFF, 0x98, 0x72),
    (0xFF, 0x7F, 0x95),
    (0xF0, 0x6B, 0xC8),
    (0xB9, 0x7A, 0xFF),
    (0x84, 0x98, 0xFF),
    (0x5B, 0x9C, 0xFF),
    (0x36, 0xD8, 0xE8),
    (0x3D, 0xE3, 0xB8),
];

/// 彩虹色带上的颜色：`t = 0` 是琥珀，`t = 1` 是薄荷绿，中间按相邻两色线性过渡。
pub fn spectrum(t: f32) -> Color32 {
    let last = (SPECTRUM.len() - 1) as f32;
    let t = t.clamp(0.0, 1.0) * last;
    let i = (t.floor() as usize).min(SPECTRUM.len() - 2);
    let f = t - i as f32;
    let (a, b) = (SPECTRUM[i], SPECTRUM[i + 1]);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * f).round() as u8;
    Color32::from_rgb(mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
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
    use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, SetWindowRgn};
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
        // SetWindowRgn 成功后会接管 region 的所有权；失败时所有权仍在我们手里，
        // 必须自己释放，否则每次重设圆角都会漏一个 GDI 区域句柄。
        let ok = SetWindowRgn(hwnd, Some(hrgn), true) != 0;
        if !ok {
            let _ = DeleteObject(hrgn.into());
        }
        ok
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
    /// 拖动刚结束时的新位置：等主程序拿去落盘（见 `persist_pos`）
    pos_to_persist: Option<[i32; 2]>,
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
                pos_to_persist: None,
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
    fn sync_window_style(&self, passthrough: bool, w: f32, m: &Metrics, ppp: f32) {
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
        let pw = (w * ppp).round().max(1.0) as i32;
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
        // 这里**只改内存里的共享副本，不自己写盘**：共享副本可能装着主人还没保存的
        // 改动（点过「测试识别」之后），整份写盘会把它们悄悄存进文件，主人随后点
        // 「放弃」还以为没生效。真正落盘交给主程序，用「已保存的配置 + 新位置」来写
        // （见 `SettingsApp::persist_overlay_pos`）。
        self.ui
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pos_to_persist = Some(pos);
    }

    /// 主程序每帧取走「拖动刚结束、等着落盘」的新位置（没有就返回 None）。
    pub fn take_pos_to_persist(&self) -> Option<[i32; 2]> {
        self.ui
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pos_to_persist
            .take()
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
        // 宽度按内容算（左右留白各 pad），这样音符组与计时之间不会多出一截空白
        let window_size = [pill_width(&m, mono_advance(ctx, m.font)), m.h];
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
        self.sync_window_style(locked || act.recognizing, window_size[0], &m, ppp);
    }

    /// 视口回调：画胶囊、处理拖动与按钮。
    fn paint(&self, ui: &mut egui::Ui) {
        let act = self.shared.activity();
        let (show, locked, size, _) = self.config_parts();
        if !(show && !act.test_mode && (act.recording || act.recognizing)) {
            return;
        }
        let m = metrics(size);
        let pill_w = pill_width(&m, mono_advance(ui.ctx(), m.font));
        // 首个绘制帧窗口已经存在，立刻接管扩展样式与圆角区域
        self.sync_window_style(
            locked || act.recognizing,
            pill_w,
            &m,
            ui.ctx().pixels_per_point().max(0.5),
        );
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(pill_w, m.h));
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

        // 画面只取决于尺寸、音量、相位和当前状态（见 `draw_pill`）
        let view = if act.recognizing {
            View::Recognizing
        } else if act.recording && act.started.is_none() {
            View::Connecting
        } else {
            View::Recording {
                elapsed: act.elapsed(),
            }
        };
        draw_pill(&painter, &m, pill_w, level, phase, view);

        // —— 拖动（未锁定且非识别中时整条圆角条都能拖）——
        let pill = rect;
        if !locked && !act.recognizing {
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
                            clamp_position([old[0] + dx, old[1] + dy], [pill_w, m.h], work);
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

/// 悬浮条当前要画的画面（由会话状态决定）
#[derive(Clone, Copy, Debug, PartialEq)]
enum View {
    /// 松手后等识别结果：三个小彩点 +「识别中…」
    Recognizing,
    /// 已按下、服务还没连上：只有「正在连接…」
    Connecting,
    /// 录音中：彩虹音符 + 彩虹计时
    Recording { elapsed: Duration },
}

/// 画整条悬浮条的画面。只依赖尺寸、音量、相位和当前画面，不碰窗口、配置与会话，
/// 所以摆位与配色可以单独验证。
fn draw_pill(
    painter: &egui::Painter,
    m: &Metrics,
    pill_w: f32,
    level: f32,
    phase: f32,
    view: View,
) {
    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(pill_w, m.h));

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
    // 顶部一条极淡高光：有点玻璃质感，不抢音符风头
    painter.line_segment(
        [
            Pos2::new(pill.left() + m.radius, pill.top() + 1.6),
            Pos2::new(pill.right() - m.radius, pill.top() + 1.6),
        ],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 28)),
    );

    let cy = rect.center().y;
    // 模拟加粗的偏移跟着字号缩放，三档大小下笔画粗细一致
    let bold_dx = m.font * BOLD_EM;

    match view {
        View::Recognizing => {
            // 识别中：三个小彩点 + 大号加粗文字，整组居中（左右留白相等、不左右跳）
            let font = FontId::proportional(m.font);
            let galley = painter.layout_no_wrap("识别中…".to_owned(), font, TEXT_COLOR);
            // 圆点组宽度按「两端圆点的最大半径」算：圆点怎么呼吸都不会挤偏留白
            let dots_w = 2.0 * m.dot_gap + 2.0 * m.dot_r;
            // 按看得见的笔画居中：文字末尾的「…」右侧还有一点空白，扣掉它
            let text_ink_w = galley.size().x - m.font * CJK_ELLIPSIS_TRAIL_EM;
            let x0 = centered_left(pill_w, dots_w + m.dot_text_gap + text_ink_w);
            // 与计时同一条彩虹：两端暖、中间冷
            let dot_colors = [spectrum(0.25), spectrum(1.0), spectrum(0.25)];
            for (i, color) in dot_colors.iter().enumerate() {
                let t = (phase * 3.5 + i as f32 * 0.6).sin() * 0.5 + 0.5;
                let r = m.dot_r * (0.58 + 0.42 * t);
                let c = Pos2::new(x0 + m.dot_r + i as f32 * m.dot_gap, cy);
                painter.circle_filled(c, r, *color);
            }
            paint_text(
                painter,
                &galley,
                x0 + dots_w + m.dot_text_gap,
                cy,
                bold_dx,
                -m.font * CJK_INK_DROP_EM,
            );
        }
        View::Connecting => {
            // 连接中：只居中显示大号文字，不画任何圆圈图案
            let font = FontId::proportional(m.font);
            let galley = painter.layout_no_wrap("正在连接…".to_owned(), font, TEXT_COLOR);
            let text_ink_w = galley.size().x - m.font * CJK_ELLIPSIS_TRAIL_EM;
            paint_text(
                painter,
                &galley,
                centered_left(pill_w, text_ink_w),
                cy,
                0.0,
                -m.font * CJK_INK_DROP_EM,
            );
        }
        View::Recording { elapsed } => {
            // 录音中：左侧 9 根彩虹音符 + 右侧彩虹计时，整组居中、左右留白相等
            let elapsed_text = format_clock(elapsed.as_secs());
            let galley = painter.layout_job(rainbow_job(&elapsed_text, &FontId::monospace(m.font)));
            let bars_w = bars_width(m);
            // 按看得见的笔画居中（扣掉末位数字右侧的空白），左右留白才真的相等
            let bars_left = centered_left(
                pill_w,
                bars_w + m.group_gap + timer_ink_width(m, galley.size().x),
            );
            paint_text(
                painter,
                &galley,
                bars_left + bars_w + m.group_gap,
                cy,
                bold_dx,
                m.font * MONO_INK_RISE_EM,
            );

            const ENV: [f32; BAR_COUNT] = [0.36, 0.58, 0.78, 0.92, 1.0, 0.92, 0.78, 0.58, 0.36];
            // 振幅加大：音量映射更灵敏 + 再放大 1.3 倍，正常说话就能顶起大半条
            let base_amp = (level * 1.3).clamp(0.06, 1.0);
            let bar_radius = CornerRadius::same((m.bar_w / 2.0).floor() as u8);
            for (i, env) in ENV.iter().enumerate() {
                let wobble = 0.76 + 0.24 * (phase * 8.0 + i as f32 * 0.75).sin();
                // 安静时收成一颗圆点（高度 = 条宽），说话才长高
                let h = (m.bar_max_h * base_amp * env * wobble).max(m.bar_w);
                let cx = bars_left + i as f32 * (m.bar_w + m.bar_gap) + m.bar_w / 2.0;
                let bar = Rect::from_center_size(Pos2::new(cx, cy), Vec2::new(m.bar_w, h));
                painter.rect_filled(bar, bar_radius, spectrum(i as f32 / (BAR_COUNT - 1) as f32));
            }
        }
    }
}

/// 状态文字颜色：带一点淡紫的白，和设置页正文同色，比纯白柔和
const TEXT_COLOR: Color32 = Color32::from_rgb(0xF5, 0xF3, 0xFF);

/// 模拟加粗的横向叠画偏移（em）
const BOLD_EM: f32 = 0.035;

/// 微软雅黑汉字的**墨迹中心**比行框中心低这么多（em）：实测 100px 字号下
/// 「识别中…」「正在连接…」的墨迹中心比行框中心低 4.5~4.9px。
/// 画字时往上补回来，上下留白才真的相等（否则上面留白短、下面留白长）。
const CJK_INK_DROP_EM: f32 = 0.047;

/// Hack 等宽数字的**墨迹中心**比行框中心高这么多（em）：由字形度量算得
/// （上伸 0.928 - 下伸 0.236 - 数字高 0.729，再除以 2）。画字时往下补。
const MONO_INK_RISE_EM: f32 = 0.018;

/// Hack 等宽数字**右侧的空白**（侧边距，em）：实测 0.064~0.075。
/// 计时居中时扣掉它，左右留白才是按「看得见的笔画」算的。
const MONO_RSB_EM: f32 = 0.066;

/// 微软雅黑省略号「…」**右侧的空白**（em）：实测 0.073。
/// 两句状态文字都以「…」结尾，不扣掉它右边就会多出一点空白。
const CJK_ELLIPSIS_TRAIL_EM: f32 = 0.073;

/// 计时文字**看得见的宽度**（逻辑像素）：行框宽度扣掉末位数字右侧的空白，
/// 再加上模拟加粗往右多出来的那一点。
pub fn timer_ink_width(m: &Metrics, galley_w: f32) -> f32 {
    galley_w - m.font * MONO_RSB_EM + m.font * BOLD_EM * 0.5
}

/// 彩虹计时排版：每个字符一节、各带一色。
///
/// 颜色取自与音符相同的彩虹、方向相反（最左薄荷绿 → 最右琥珀）：
/// 整条悬浮条于是两端暖、中间冷，左右对称。
fn rainbow_job(text: &str, font: &FontId) -> LayoutJob {
    let n = text.chars().count();
    let mut job = LayoutJob::default();
    for (i, ch) in text.chars().enumerate() {
        let mut buf = [0u8; 4];
        let t = if n > 1 {
            1.0 - i as f32 / (n - 1) as f32
        } else {
            1.0
        };
        job.append(
            ch.encode_utf8(&mut buf),
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: spectrum(t),
                ..Default::default()
            },
        );
    }
    job
}

/// 画文字。
///
/// - `left_x`：文字左缘；`center_y`：希望**墨迹中心**落在的高度
/// - `ink_dy`：墨迹中心相对行框中心的偏差修正（正值往下挪）
/// - `bold_dx > 0`：向右叠画一遍模拟加粗（整段左移半个偏移，加粗后左右仍然对称）
///
/// 为什么不描边：字始终画在深色底板上（底板 89% 不透明，再亮的桌面透过来也还是深色），
/// 描边只会多出一圈发虚的黑边，反而显脏。
fn paint_text(
    painter: &egui::Painter,
    galley: &Arc<Galley>,
    left_x: f32,
    center_y: f32,
    bold_dx: f32,
    ink_dy: f32,
) {
    let pos = Pos2::new(
        left_x - bold_dx * 0.5,
        center_y - galley.size().y * 0.5 + ink_dy,
    );
    if bold_dx > 0.0 {
        painter.galley(pos + Vec2::new(bold_dx, 0.0), galley.clone(), Color32::WHITE);
    }
    painter.galley(pos, galley.clone(), Color32::WHITE);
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
        let adv = |x: &Metrics| x.font * NOMINAL_ADV_EM;
        assert!(pill_width(&s, adv(&s)) < pill_width(&m, adv(&m)));
        assert!(pill_width(&m, adv(&m)) < pill_width(&l, adv(&l)));
        assert!(s.h < m.h && m.h < l.h);
        assert!(s.bar_max_h < m.bar_max_h && m.bar_max_h < l.bar_max_h);
        assert!(s.font < m.font && m.font < l.font);
        for x in [s, m, l] {
            assert!(
                x.radius <= x.h / 2.0 + 0.01,
                "圆角不能超过半高（要的是圆角长方形，不是胶囊）"
            );
            assert!(x.bar_max_h <= x.h - 8.0, "音符顶到最高时上下也各留 4px 以上");
            assert!(x.pad >= x.radius * 0.7, "内容不能贴到圆角弧线上");
            assert!(x.group_gap > x.bar_gap * 2.0, "两组之间的间隔要明显大于条间距");
        }
        assert_eq!(size_label(OverlaySize::Small), "小");
        assert_eq!(size_label(OverlaySize::Medium), "中");
        assert_eq!(size_label(OverlaySize::Large), "大");
    }

    fn all_sizes() -> [OverlaySize; 3] {
        [
            OverlaySize::Small,
            OverlaySize::Medium,
            OverlaySize::Large,
        ]
    }

    /// 录音态：音符组 + 间隔 + 计时，左右留白必须相等（主人最在意的一条）。
    /// 留白按「看得见的笔画」算：计时行框右侧那一小截空白不算数。
    #[test]
    fn recording_row_margins_are_equal_on_both_sides() {
        for size in all_sizes() {
            let m = metrics(size);
            let adv = m.font * NOMINAL_ADV_EM;
            let pill_w = pill_width(&m, adv);
            for chars in [5.0, 6.0, 7.0] {
                let content = bars_width(&m) + m.group_gap + timer_ink_width(&m, chars * adv);
                let left = centered_left(pill_w, content);
                let right = pill_w - (left + content);
                assert!(
                    (left - right).abs() < 1e-3,
                    "{size:?} {chars} 位计时：左留白 {left}、右留白 {right}，必须相等"
                );
                assert!(left > 0.0, "{size:?} {chars} 位计时：内容不能顶出圆角条");
                if chars == 5.0 {
                    assert!(
                        left >= m.pad && left <= m.pad + 1.5,
                        "常规五位计时：两侧留白应约等于 pad（{}），实际 {left}",
                        m.pad
                    );
                }
            }
            // 扣掉的只是末位数字右侧那一小截：墨迹宽度略小于行框宽度
            let w = 5.0 * adv;
            assert!(timer_ink_width(&m, w) < w);
            assert!(timer_ink_width(&m, w) > w - m.font * 0.1);
        }
    }

    /// 识别中 / 连接中：内容整组居中，左右留白相等，且不比录音态窄
    #[test]
    fn status_row_is_centered_with_equal_margins() {
        for size in all_sizes() {
            let m = metrics(size);
            let pill_w = pill_width(&m, m.font * NOMINAL_ADV_EM);
            // 圆点组宽度按「两端圆点的最大半径」算，圆点呼吸时不会挤偏留白
            let dots_w = 2.0 * m.dot_gap + 2.0 * m.dot_r;
            // 中文按最宽的情况估（兜底字体里省略号占一整格）：识别中… 4 格、正在连接… 5 格；
            // 末尾「…」右侧的空白要扣掉
            let trail = m.font * CJK_ELLIPSIS_TRAIL_EM;
            for content in [
                dots_w + m.dot_text_gap + 4.0 * m.font - trail,
                5.0 * m.font - trail,
            ] {
                let left = centered_left(pill_w, content);
                let right = pill_w - (left + content);
                assert!((left - right).abs() < 1e-3, "{size:?} 状态行左右留白必须相等");
                assert!(left >= m.pad, "{size:?} 状态行比录音态窄，留白只会更大");
            }
        }
    }

    /// 彩虹色带：两端与正中间是 Logo 的三个原色，计时数字与音符同一条彩虹、方向相反
    #[test]
    fn spectrum_hits_the_logo_stops_and_mirrors_for_the_timer() {
        assert_eq!(spectrum(0.0), Color32::from_rgb(0xFF, 0xB6, 0x5C), "起点琥珀");
        assert_eq!(spectrum(1.0), Color32::from_rgb(0x3D, 0xE3, 0xB8), "终点薄荷绿");
        assert_eq!(spectrum(0.5), Color32::from_rgb(0xB9, 0x7A, 0xFF), "正中间紫");
        assert_eq!(spectrum(-3.0), spectrum(0.0), "越界要夹住");
        assert_eq!(spectrum(7.0), spectrum(1.0));

        let notes: Vec<Color32> = (0..BAR_COUNT)
            .map(|i| spectrum(i as f32 / (BAR_COUNT - 1) as f32))
            .collect();
        assert_eq!(notes.first(), Some(&spectrum(0.0)), "最左音符是琥珀");
        assert_eq!(notes.last(), Some(&spectrum(1.0)), "最右音符是薄荷绿");

        let job = rainbow_job("00:07", &FontId::monospace(20.0));
        let colors: Vec<Color32> = job.sections.iter().map(|s| s.format.color).collect();
        assert_eq!(
            colors,
            vec![
                spectrum(1.0),
                spectrum(0.75),
                spectrum(0.5),
                spectrum(0.25),
                spectrum(0.0)
            ],
            "计时五位：薄荷绿 → 琥珀，与音符方向相反"
        );
        assert_eq!(job.text, "00:07", "每个字符一节，拼起来还是原来的字");
    }

    /// 用真实字体量一遍：等宽数字/冒号同宽，五位计时宽度 = 5 个步进，实测下留白仍对称
    #[test]
    fn measured_monospace_matches_the_width_formula() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 100.0))),
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |_| {});

        for size in all_sizes() {
            let m = metrics(size);
            let font = FontId::monospace(m.font);
            let (digit, colon, text_w) = ctx.fonts_mut(|f| {
                (
                    f.glyph_width(&font, '0'),
                    f.glyph_width(&font, ':'),
                    f.layout_no_wrap("00:00".to_owned(), font.clone(), Color32::WHITE)
                        .size()
                        .x,
                )
            });
            assert!(digit > 0.0, "等宽字体必须量得到");
            assert!((digit - colon).abs() < 1e-3, "等宽字体里冒号和数字一样宽");
            assert!(
                (text_w - 5.0 * digit).abs() < 0.6,
                "{size:?} 五位计时宽度应约等于 5 个步进（实际 {text_w}）"
            );
            let pill_w = pill_width(&m, digit);
            let content = bars_width(&m) + m.group_gap + timer_ink_width(&m, text_w);
            let left = centered_left(pill_w, content);
            let right = pill_w - (left + content);
            assert!((left - right).abs() < 1e-3, "{size:?} 实测字体下左右留白也要相等");
            assert!(
                left >= m.pad && left <= m.pad + 1.5,
                "{size:?} 实测字体下两侧留白应约等于 pad（{}），实际 {left}",
                m.pad
            );
        }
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
