//! 录音悬浮条：按主人参考图还原的**浅冰青透色毛玻璃胶囊**：乳白冰青底、淡冰蓝紫渐变、
//! 多层虹彩亮边、13 颗实测色粉彩圆点、圆体五段粉彩计时。
//!
//! 设计取舍（为什么这样做）：
//! - **固定区域、绝不抖动**：整条胶囊按同一比例缩放（小 1 倍 / 中 2 倍 / 大 4 倍），
//!   左留白、波形、间距、时间、右留白、圆角、圆点直径与间距、描边粗细一起等比变化；
//!   音量只驱动圆点从中心向上、向下对称
//!   拉长成圆头竖条（两头小、中间最大），圆心始终在水平中线上不动；不改变圆点
//!   间距、容器宽度，也不会推动右侧时间。
//! - **真毛玻璃铺在独立下层窗口**：Windows 10 的系统模糊不服从圆角窗口区域，
//!   直接给前景 OpenGL 窗口加模糊会露出方角。这里用独立的无重定向表面弹出窗口
//!   （`WS_EX_NOREDIRECTIONBITMAP`，不接收鼠标），由 Haze 用系统合成器的
//!   `HostBackdropBrush` 轻磨砂背后桌面，再叠 82% 不透明的冰白青乳雾 `#D0DAEB`，
//!   并用圆角几何裁剪成全圆头。前景 OpenGL 再罩一层低透明度的冰蓝紫渐变和四层虹彩
//!   描边（白亮细线 + 虹彩主线 + 中层柔光 + 外层大柔光），还原参考图的通透层次。
//! - **参考图内部元素**：13 颗圆点颜色逐颗取自参考图实测值，不再画长短柱；计时用
//!   裁剪后的开源圆体 M PLUS Rounded 1c ExtraBold（数字与冒号，约 3KB，SIL OFL 1.1），
//!   五段粉彩从粉→奶黄→薄荷→天蓝→淡紫，冒号是两颗圆点，并垫不到 1px 的深蓝柔影，
//!   保证在浅玻璃上仍看得清。坐标吸附到物理像素，Per-Monitor V2 DPI 实时矢量绘制。
//! - **只有波形和时间**：没有状态文字、关闭按钮、麦克风图标；连接中/识别中保持
//!   安静小圆点，识别完成直接隐藏，Esc 取消 0.18 秒快速淡出（只淡前景的圆点与计时，
//!   不淡玻璃本身，保持原有淡出节奏）。
//! - **收尾帧不留空**：视口窗口要等主窗口注销后才会销毁（最多 100ms），这期间继续画
//!   上一帧；玻璃下层窗口与前景同帧收尾，前景清屏保持全透明，不铺黑底也不留白块。
//! - **音量来自音频回调**：`audio::start` 在原有回调里顺手算 RMS 写进原子值，
//!   这里只做取值、平滑和绘制，不加锁、不做 FFT、不改音频采集链路；圆点静止时
//!   是一排小圆点，说话时按真实音量与固定钟形权重从中心上下双向拉长、快起慢落。
//! - **不抢焦点**：视口初始不激活 + 鼠标点击穿透（锁定/识别中/淡出）+ Win32 补上
//!   `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`；下层玻璃窗口同样不激活、不进任务栏、
//!   并且始终鼠标穿透。
//! - **可拖动 / 可锁定 / 三档大小**：未锁定时按住胶囊拖动、位置写入配置；
//!   锁定后鼠标完全穿透，只能在托盘菜单或设置页解锁。

use crate::config::{Config, OverlaySize};
use crate::session::Shared;
use eframe::egui;
use egui::epaint::{Mesh, Vertex};
use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Sense, Vec2};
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

/// 三档大小对应的全部尺寸（逻辑像素），全部由同一个 `scale` 等比导出。
///
/// 紧凑胶囊布局（从左到右）：左内边距 `pad` → 固定波形容器 `wave_w`
/// → 间距 `gap` → 固定时间容器 `timer_w` → 右内边距 `pad`。
/// 总宽 `w` 严格等于这几项之和，录音过程中绝不随音量变化。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    /// 相对小号的统一缩放比例：小 1 / 中 2 / 大 3
    pub scale: f32,
    /// 可见胶囊主体宽度（同时就是悬浮窗宽度）
    pub w: f32,
    /// 可见胶囊主体高度（同时就是悬浮窗高度；圆角半径 = 高度的一半）
    pub h: f32,
    /// 左右内边距（两侧相等）
    pub pad: f32,
    /// 中间波形容器固定宽度
    pub wave_w: f32,
    /// 波形与时间区域之间的间距
    pub gap: f32,
    /// 时间容器固定宽度
    pub timer_w: f32,
    /// 计时数字字号
    pub font: f32,
    /// 胶囊圆角半径（恒等于高度的一半）
    pub radius: f32,
}

pub fn metrics(size: OverlaySize) -> Metrics {
    // 以前三档只差 3×1 像素，肉眼根本看不出；现在按主人定的 1 / 2 / 3 倍，
    // 所有尺寸都从同一比例导出，保证圆角、波形、字号、描边一起等比放大。
    let scale = match size {
        OverlaySize::Small => 1.0,
        OverlaySize::Medium => 2.0,
        OverlaySize::Large => 3.0,
    };
    // 基准就是小号：宽 182 = 18×2 + 80 + 14 + 52，高 40；中、大按倍数直接乘。
    let h = 40.0 * scale;
    let wave_w = 80.0 * scale;
    let timer_w = 52.0 * scale;
    let font = 16.0 * scale;
    let pad = 18.0 * scale;
    let gap = 14.0 * scale;
    let w = pad * 2.0 + wave_w + gap + timer_w;
    Metrics {
        scale,
        w,
        h,
        pad,
        wave_w,
        gap,
        timer_w,
        font,
        radius: h / 2.0,
    }
}

/// 两个视觉元素的几何坐标。全部从窗口矩形推导，左右内边距天然相等。
#[derive(Debug, Clone, Copy)]
struct Layout {
    /// 可见胶囊主体矩形（与窗口矩形完全重合，窗口不留额外边距）
    capsule: Rect,
    /// 与 `Metrics::scale` 相同的统一缩放比例
    scale: f32,
    /// 两个元素共用的水平中线 y
    cy: f32,
    /// 波形容器中心 x（固定宽度，按左留白 + 容器半宽推导）
    wave_center_x: f32,
    /// 时间容器中心（固定宽度，按波形 + 间距 + 时间半宽推导）
    timer_center: Pos2,
}

fn layout(m: &Metrics) -> Layout {
    let capsule = Rect::from_min_size(Pos2::ZERO, Vec2::new(m.w, m.h));
    let cy = capsule.center().y;
    let wave_left = capsule.left() + m.pad;
    let timer_left = wave_left + m.wave_w + m.gap;
    Layout {
        capsule,
        scale: m.scale,
        cy,
        wave_center_x: wave_left + m.wave_w * 0.5,
        timer_center: Pos2::new(timer_left + m.timer_w * 0.5, cy),
    }
}

/// 波形圆点根数（参考图固定 13 个圆点，左右对称）
const BAR_COUNT: usize = 13;

/// 圆点基准直径 = 静止圆点直径 = 竖条固定宽度（4.1px）；说话时只沿竖直方向拉长。
const DOT_D: f32 = 4.1;

/// 圆点间距（按圆心距算 6px，满足 5~6px；13 个点总宽 3.8+12×6=75.8 ≤ 80）
const DOT_PITCH: f32 = 6.0;

/// 圆点/竖条边缘的粉彩柔光：外扩 0.55px、低透明度
const DOT_GLOW: f32 = 0.55;
const DOT_GLOW_ALPHA: f32 = 58.0;

/// Esc 取消后快速淡出的时长（秒）
const FADE_SECS: f32 = 0.18;

/// 参考图那种 Windows 11 浅色透色玻璃：Haze 底层用冰白青乳雾色 `#D0DAEB`，
/// 82% 不透明（透出 18% 真实桌面 + 系统模糊），前景再罩一层很淡的冰蓝紫渐变。
const GLASS_TINT_RGB: [u8; 3] = [0xD0, 0xDA, 0xEB];
const GLASS_OPACITY: f32 = 0.82;
/// 系统模糊之上再加的磨砂强度（逻辑像素）：参考图是轻雾、能透出背后颜色，所以只留 5。
const GLASS_BLUR_PX: f32 = 5.0;

/// 系统毛玻璃不可用时，前景自绘的浅冰青乳白兜底底（接近参考图平均底色）。
fn glass_fallback_color() -> Color32 {
    let [r, g, b] = GLASS_TINT_RGB;
    Color32::from_rgba_unmultiplied(r, g, b, 232)
}

/// 波形圆点的几何参数
#[derive(Debug, Clone, Copy)]
struct WaveGeom {
    center_x: f32,
    dot_d: f32,
    pitch: f32,
    /// 满音量时正中间竖条的最大高度（档位越高胶囊越高，留白各边 8px）
    max_height: f32,
}

fn wave_geom(l: &Layout) -> WaveGeom {
    WaveGeom {
        center_x: l.wave_center_x,
        dot_d: DOT_D * l.scale,
        pitch: DOT_PITCH * l.scale,
        max_height: (l.capsule.height() - 16.0 * l.scale).max(DOT_D * l.scale),
    }
}

/// 一个圆点/竖条在这一帧的形态：圆心钉在水平中线，宽度固定，只有高度随声音上下对称变化。
#[derive(Debug, Clone, Copy, PartialEq)]
struct DotPose {
    height: f32,
}

/// 13 颗圆点固定的音量权重：左右对称、两头小中间大，正中间浮动最大。
/// 说话时整排按同一实时音量上下双向拉长，但各点按权重高矮不同（不是行波、不轮流变化）。
const BAR_WEIGHTS: [f32; BAR_COUNT] = [
    0.32, 0.50, 0.66, 0.80, 0.91, 0.98, 1.00, 0.98, 0.91, 0.80, 0.66, 0.50, 0.32,
];

/// 第 `i` 个圆点的动态形态。
/// - 录音中：中心始终钉在水平中线上，高度 = 静止直径 + 最大可增长量 × 固定权重 × 音量；
///   从圆点向上、向下同时等量拉长（宽度不变），声音越大越长，静音时回到小圆点。
/// - 连接中/识别中/淡出：保持同样大小的安静小圆点，不做假动画。
fn wave_dot_pose(g: &WaveGeom, i: usize, level: f32, view: View) -> DotPose {
    match view {
        View::Recording { .. } => {
            let energy = (level * 1.35).clamp(0.0, 1.0);
            let weight = BAR_WEIGHTS[i.min(BAR_COUNT - 1)];
            let height = g.dot_d + (g.max_height - g.dot_d) * weight * energy;
            DotPose { height }
        }
        View::Connecting | View::Recognizing { .. } | View::Fading { .. } => {
            DotPose { height: g.dot_d }
        }
    }
}

/// 13 个圆点颜色：保留参考图的彩虹顺序，但比参考图实测色更亮、更鲜一点
/// （左粉 → 杏 → 奶黄 → 黄绿 → 薄荷 → 青 → 天蓝 → 蓝紫 → 淡紫）。
const DOT_COLORS: [(u8, u8, u8); BAR_COUNT] = [
    (255, 168, 188),
    (255, 188, 152),
    (255, 222, 142),
    (232, 240, 152),
    (190, 244, 170),
    (160, 244, 196),
    (134, 236, 224),
    (134, 224, 248),
    (142, 218, 255),
    (158, 194, 255),
    (172, 174, 255),
    (198, 166, 255),
    (222, 162, 255),
];

/// 音量包络平滑时间常数（秒）：快起慢落——有声音迅速拉长，声音变小后平滑回落。
const LEVEL_ATTACK_SECS: f32 = 0.035;
const LEVEL_RELEASE_SECS: f32 = 0.170;

/// 对真实音量做帧率无关的指数平滑：上升用短时间常数（约 35ms），下降用长时间常数（约 170ms）。
fn smooth_level(current: f32, target: f32, dt: f32) -> f32 {
    let tau = if target > current {
        LEVEL_ATTACK_SECS
    } else {
        LEVEL_RELEASE_SECS
    };
    let dt = dt.clamp(0.0, 0.1);
    let alpha = 1.0 - (-dt / tau).exp();
    current + (target - current) * alpha
}

/// 把原始 RMS（0~1）映射成适合绘制的 0~1 音量。
///
/// 人耳对音量是对数感受，直接拿 RMS 画柱子会「小声几乎看不见、大声全顶满」；
/// 这里换算成约 -50dB~-10dB 的区间，静音就是 0，正常说话大约落在 0.4~0.9。
pub fn normalize_level(rms: f32) -> f32 {
    if !rms.is_finite() || rms <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * rms.max(1e-5).log10();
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

/// 把玻璃下层窗口的物理矩形平移同一逻辑位移（按 DPI 换算、四舍五入到物理像素）。
fn shifted_physical_rect(rect: [i32; 4], dx: f32, dy: f32, ppp: f32) -> [i32; 4] {
    let dx_px = (dx * ppp).round() as i32;
    let dy_px = (dy * ppp).round() as i32;
    [rect[0] + dx_px, rect[1] + dy_px, rect[2], rect[3]]
}

/// 格式化计时 mm:ss（最多显示到 99:59，保证时间容器固定 5 位宽度不抖动）
fn format_clock(secs: u64) -> String {
    let secs = secs.min(99 * 60 + 59);
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

/// 悬浮条所在显示器的工作区（逻辑像素，已排除任务栏）。
///
/// `raw` = 悬浮条窗口句柄；拿不到（窗口还没建好）时退回主屏工作区。
/// 以前只取主屏：双屏时把悬浮条拖到副屏，会被夹回主屏；副屏 DPI 不同还会用错换算比例。
#[cfg(windows)]
fn work_area(raw: Option<isize>, ppp: f32) -> [f32; 4] {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    if let Some(raw) = raw {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if !monitor.is_invalid() {
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
                let rect = info.rcWork;
                if rect.right > rect.left && rect.bottom > rect.top {
                    let ppp = ppp.max(0.5);
                    return [
                        rect.left as f32 / ppp,
                        rect.top as f32 / ppp,
                        rect.right as f32 / ppp,
                        rect.bottom as f32 / ppp,
                    ];
                }
            }
        }
    }
    main_work_area(ppp)
}

/// 主屏工作区兜底（逻辑像素，已排除任务栏）。
#[cfg(windows)]
fn main_work_area(ppp: f32) -> [f32; 4] {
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
fn work_area(_raw: Option<isize>, _ppp: f32) -> [f32; 4] {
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
        // 前景现在会自绘浅色玻璃渐变与虹光边框（含顶部整行），不会再漏透明顶行白线；
        // 窗口区域只负责把可见轮廓裁成完整胶囊。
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

/// 给前景 OpenGL 窗口开启 DWM 逐像素透明（空模糊区域 = 只透出桌面，不加系统模糊）。
///
/// 为什么必须自己调：eframe 0.35 在 Windows 用 glow 创建子视口时，glutin_winit 会因
/// 像素格式查询结果不支持透明而把窗口的透明标志清掉；winit 因此不调用 DWM，前景清屏
/// 的 alpha=0 被当成不透明黑，把下层毛玻璃整块盖住。这里照 winit 透明窗口的做法补上
/// `DwmEnableBlurBehindWindow`（极简圆角区域仍由 `SetWindowRgn` 负责），前景的
/// 预乘透明像素才能正常与下层毛玻璃合成。
#[cfg(windows)]
fn enable_overlay_transparency(raw: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DwmEnableBlurBehindWindow, DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND,
    };
    use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject};
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    // 与 winit 的透明窗口实现一致：空的模糊区域只开启逐像素 alpha 合成，不做整窗模糊。
    let region = unsafe { CreateRectRgn(0, 0, -1, -1) };
    if region.is_invalid() {
        return false;
    }
    let blur = DWM_BLURBEHIND {
        dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
        fEnable: true.into(),
        hRgnBlur: region,
        fTransitionOnMaximized: false.into(),
    };
    let result = unsafe { DwmEnableBlurBehindWindow(hwnd, &blur) };
    // DWM 只读取该区域，不会接管所有权，调用后必须自己释放，否则每帧重试会漏 GDI 句柄。
    let _ = unsafe { DeleteObject(region.into()) };
    match result {
        Ok(()) => true,
        Err(e) => {
            crate::log::log(format!("悬浮条前景透明启用失败（DWM）：{e}"));
            false
        }
    }
}

#[cfg(not(windows))]
fn enable_overlay_transparency(_raw: isize) -> bool {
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

/// 原生窗口所在显示器的 DPI 缩放（1.0 = 96 DPI）。
///
/// 悬浮条在真正显示前是隐藏窗口：此时不能拿主窗口上下文的 DPI 去算圆角区域，
/// 必须读窗口自己所在显示器的 DPI，否则副屏/不同缩放下首次显示会被裁错。
#[cfg(windows)]
fn window_pixels_per_point(raw: isize) -> Option<f32> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    let dpi = unsafe { GetDpiForWindow(HWND(raw as *mut core::ffi::c_void)) };
    (dpi > 0).then_some(dpi as f32 / 96.0)
}

#[cfg(not(windows))]
fn window_pixels_per_point(_raw: isize) -> Option<f32> {
    None
}

/// 用于计算圆角窗口区域的像素比例：窗口所在显示器的原生缩放 × egui 界面缩放。
fn overlay_ppp(native: Option<f32>, fallback: f32, zoom: f32) -> f32 {
    native
        .map(|n| n * zoom.max(0.1))
        .unwrap_or(fallback)
        .max(0.5)
}

/// 真毛玻璃下层窗口（独立于前景 OpenGL 视口）。
///
/// 为什么不直接在悬浮视口上开系统模糊：Win10 的普通模糊强调效果只作用于整块矩形，
/// Win32 圆角区域拦不住那层背景。这里让一个没有重定向表面的独立窗口承载系统合成器
/// 画出的 HostBackdrop 模糊与染色，再用圆角几何裁剪成胶囊；它永远鼠标穿透，前景
/// OpenGL 视口叠在上面只画波形与时间。创建/销毁/移位必须都在窗口所属的界面线程执行。
#[cfg(windows)]
static GLASS_CLASS_ONCE: std::sync::Once = std::sync::Once::new();

#[cfg(windows)]
struct GlassBackdrop {
    hwnd: isize,
    haze: haze::Haze,
    /// 最近一次交给玻璃窗口的物理像素矩形 [left, top, width, height]。
    rect: Option<[i32; 4]>,
    reported_error: bool,
}

#[cfg(windows)]
impl GlassBackdrop {
    fn new(m: &Metrics) -> Option<Self> {
        use windows::core::w;
        use windows::Win32::Foundation::{HWND, LRESULT, WPARAM};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, RegisterClassW, SetLayeredWindowAttributes, WNDCLASSW,
            WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
            WS_EX_TRANSPARENT, WS_POPUP,
        };

        unsafe extern "system" fn glass_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: windows::Win32::Foundation::LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wp, lp)
        }

        if !haze::Haze::supported() {
            crate::log::log("悬浮条毛玻璃不可用：系统缺少后台模糊绘制能力，改用浅冰青半透明底");
            return None;
        }
        GLASS_CLASS_ONCE.call_once(|| unsafe {
            if let Ok(instance) = GetModuleHandleW(None) {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(glass_wnd_proc),
                    hInstance: instance.into(),
                    lpszClassName: w!("BBVoxiGlassBackdrop"),
                    ..Default::default()
                });
            }
        });

        let instance = match unsafe { GetModuleHandleW(None) } {
            Ok(instance) => instance,
            Err(e) => {
                crate::log::log(format!("悬浮条毛玻璃创建失败（取模块句柄）：{e}"));
                return None;
            }
        };
        // 透明能力、分层窗口与鼠标穿透一起给；Haze 本身会用合成器的圆角几何裁剪，
        // 所以这里不需要（也不能）用 SetWindowRgn，否则圆头会被裁成硬锯齿或方角。
        let ex_style = WS_EX_NOREDIRECTIONBITMAP
            | WS_EX_LAYERED
            | WS_EX_TRANSPARENT
            | WS_EX_NOACTIVATE
            | WS_EX_TOOLWINDOW;
        // 先按 1x 放一个不显示的小窗口；真正显示前会按前景窗口的实际物理矩形对齐尺寸与位置。
        let hwnd = match unsafe {
            CreateWindowExW(
                ex_style,
                w!("BBVoxiGlassBackdrop"),
                w!("BBVoxi Glass Backdrop"),
                WS_POPUP,
                0,
                0,
                m.w.round().max(1.0) as i32,
                m.h.round().max(1.0) as i32,
                None,
                None,
                Some(instance.into()),
                None,
            )
        } {
            Ok(hwnd) => hwnd,
            Err(e) => {
                crate::log::log(format!("悬浮条毛玻璃创建失败（建窗）：{e}"));
                return None;
            }
        };
        // 分层窗口必须显式给不透明度 255；没有这一步窗口永远不显示，合成器也画不出来。
        if let Err(e) = unsafe {
            SetLayeredWindowAttributes(
                hwnd,
                windows::Win32::Foundation::COLORREF(0),
                255,
                windows::Win32::UI::WindowsAndMessaging::LWA_ALPHA,
            )
        } {
            crate::log::log(format!("悬浮条毛玻璃创建失败（分层透明度）：{e}"));
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd) };
            return None;
        }
        // Style 的圆角按窗口 DPI 缩放：m.radius 是逻辑像素（高度一半），因此三档都是全圆头。
        let haze_handle = match haze::Haze::attach_hwnd(hwnd.0, glass_style(m)) {
            Ok(handle) => handle,
            Err(e) => {
                crate::log::log(format!("悬浮条毛玻璃附着失败：{e}"));
                let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd) };
                return None;
            }
        };
        Some(Self {
            hwnd: hwnd.0 as isize,
            haze: haze_handle,
            rect: None,
            reported_error: false,
        })
    }

    /// 始终把玻璃窗口贴在前景悬浮窗正下方，并保持相同的物理矩形与顶层顺序。
    fn follow(&mut self, overlay_raw: isize, m: &Metrics) -> bool {
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
        // 录音途中切换大小档位时，毛玻璃下层的圆角也要立刻跟上新比例，
        // 否则前景已经变成大圆角、底层还是旧的小圆角，四角会露出方边。
        if (self.haze.style().radius - m.radius).abs() > 1e-3 {
            self.haze.set_style(glass_style(m));
        }
        let overlay = HWND(overlay_raw as *mut core::ffi::c_void);
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(overlay, &mut rect) }.is_err()
            || rect.right <= rect.left
            || rect.bottom <= rect.top
        {
            return false;
        }
        let want = [
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
        ];
        self.place(overlay, want)
    }

    fn place(&mut self, overlay: windows::Win32::Foundation::HWND, rect: [i32; 4]) -> bool {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, SET_WINDOW_POS_FLAGS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            SWP_SHOWWINDOW,
        };
        let same = self.rect == Some(rect);
        let flags = SWP_NOACTIVATE
            | SWP_SHOWWINDOW
            | if same {
                SWP_NOMOVE | SWP_NOSIZE
            } else {
                SET_WINDOW_POS_FLAGS(0)
            };
        let result = unsafe {
            SetWindowPos(
                HWND(self.hwnd as *mut core::ffi::c_void),
                Some(overlay),
                rect[0],
                rect[1],
                rect[2],
                rect[3],
                flags,
            )
        };
        if let Err(e) = result {
            if !self.reported_error {
                self.reported_error = true;
                crate::log::log(format!("悬浮条毛玻璃定位失败：{e}"));
            }
            // 玻璃窗口无法叠到前景上时退回前景自绘半透明底，不让主人只看到波形飘在空中。
            return false;
        }
        self.reported_error = false;
        self.rect = Some(rect);
        true
    }

    /// 拖动前景窗口时立刻按同一逻辑位移移动玻璃窗口，避免等下一帧才追上产生错位。
    fn shift_by(&mut self, overlay_raw: isize, dx: f32, dy: f32, ppp: f32) {
        let Some(old) = self.rect else { return };
        let target = shifted_physical_rect(old, dx, dy, ppp);
        if target == old {
            return;
        }
        let _ = self.place(
            windows::Win32::Foundation::HWND(overlay_raw as *mut core::ffi::c_void),
            target,
        );
    }
}

#[cfg(windows)]
impl Drop for GlassBackdrop {
    fn drop(&mut self) {
        // 先让合成器拆掉视觉树，再销毁窗口，避免驱动在窗口半销毁时释放合成对象。
        self.haze.detach();
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(
                windows::Win32::Foundation::HWND(self.hwnd as *mut core::ffi::c_void),
            );
        }
    }
}

#[cfg(windows)]
fn glass_style(m: &Metrics) -> haze::Style {
    haze::Style::default()
        .radius(m.radius)
        .strength(GLASS_BLUR_PX)
        .tint(GLASS_OPACITY)
        .tint_color(GLASS_TINT_RGB)
        .saturation(1.0)
}

/// 非 Windows 平台（仅用于让共享绘制/布局代码可编译）没有系统毛玻璃下层窗口。
#[cfg(not(windows))]
struct GlassBackdrop;

#[cfg(not(windows))]
impl GlassBackdrop {
    fn new(_m: &Metrics) -> Option<Self> {
        None
    }
    fn follow(&mut self, _overlay_raw: isize, _m: &Metrics) -> bool {
        false
    }
    fn shift_by(&mut self, _overlay_raw: isize, _dx: f32, _dy: f32, _ppp: f32) {}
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
    /// 当前前景窗口是否已确认逐像素透明生效（None = 本次句柄/样式变化后还没试）
    transparency_ready: Option<bool>,
    /// 已应用的圆角窗口区域（物理宽、高、圆角半径）；变化时重设
    region: Option<(i32, i32, i32)>,
    /// 拖动刚结束时的新位置：等主程序拿去落盘（见 `persist_pos`）
    pos_to_persist: Option<[i32; 2]>,
    /// 进入识别中那一刻冻结的计时（显示用，避免识别期间时间乱跳）
    frozen_elapsed: Option<Duration>,
    /// 最近一次录音/识别时的计时（Esc 取消快速淡出时保持最后的数字）
    last_elapsed: Duration,
    /// 上一次采样时是否处于识别中（用来区分「识别完成」和「Esc 取消」）
    saw_recognizing: bool,
    /// 上一次采样时是否处于录音/连接中（用来判断 Esc 取消并快速淡出）
    saw_recording: bool,
    /// 上一次真正画出来的画面：视口注销前的收尾帧沿用这一帧，绝不画空画面露出清屏白
    last: Option<Resolved>,
    /// Esc 取消后开始淡出的时刻
    fading: Option<Instant>,
    /// 进入收尾（非活跃）状态的时刻：只在这之后很短的时间内允许沿用上一帧
    closing_at: Option<Instant>,
    /// 当前会话的真毛玻璃下层窗口（系统模糊 + 冰白青乳雾染色 + 全圆角裁剪）
    backdrop: Option<GlassBackdrop>,
    /// 本次会话已尝试创建毛玻璃但失败：后续帧走前景半透明底兜底，不反复重试刷日志
    backdrop_failed: bool,
    /// 本次会话是否已经向 winit 发过“显示窗口”命令
    revealed: bool,
    /// winit 的 set_visible(true) 会按自己的样式表重写 GWL_EXSTYLE，把我们加的
    /// NOACTIVATE/TOOLWINDOW/穿透/LAYERED 位冲掉；显示后的下一帧要立刻补回来。
    restore_style_after_reveal: bool,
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
                transparency_ready: None,
                region: None,
                pos_to_persist: None,
                frozen_elapsed: None,
                last_elapsed: Duration::ZERO,
                saw_recognizing: false,
                saw_recording: false,
                last: None,
                fading: None,
                closing_at: None,
                backdrop: None,
                backdrop_failed: false,
                revealed: false,
                restore_style_after_reveal: false,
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
    fn sync_window_style(
        &self,
        passthrough: bool,
        w: f32,
        m: &Metrics,
        ppp: f32,
        zoom: f32,
    ) -> Option<isize> {
        let raw = {
            let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(raw) = st.hwnd {
                raw
            } else {
                let Some(raw) = find_overlay_hwnd() else {
                    return None; // 窗口还没建好，下一次再试
                };
                st.hwnd = Some(raw);
                st.style_passthrough = None;
                st.transparency_ready = None;
                st.region = None;
                crate::log::log("已接管悬浮条窗口样式（点击不激活、不进 Alt+Tab）");
                raw
            }
        };
        // 以窗口自己的显示器缩放为准（隐藏窗口还没有绘制上下文可用），
        // 再乘上 egui 的界面缩放（Ctrl+=/Ctrl+-）；与 winit 设置窗口物理尺寸的口径一致。
        let ppp = overlay_ppp(window_pixels_per_point(raw), ppp, zoom);
        // 每次绘制都核对真实扩展样式（一次 GetWindowLongPtr 调用，成本可忽略）：
        // 万一别处把 WS_EX_NOACTIVATE 抹掉了（例如 winit 改了窗口标志），下一帧立刻补回来，
        // 而不是相信缓存一直不检查。
        match apply_overlay_window_style(raw, passthrough) {
            Some(changed) => {
                let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
                let changed_state = st.style_passthrough != Some(passthrough);
                st.style_passthrough = Some(passthrough);
                if changed || changed_state {
                    // 切换 WS_EX_LAYERED / 重设窗口样式后，重新补一次 DWM 透明属性更稳妥。
                    st.transparency_ready = None;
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
                st.transparency_ready = None;
                st.region = None;
                st.revealed = false;
                st.restore_style_after_reveal = false;
                return None;
            }
        }
        // 圆角窗口区域：物理像素尺寸随 DPI/档位变化，变了才重设。
        // 窗口外形就是胶囊本身（圆角 = 半高），窗口里没有胶囊以外的区域。
        let pw = (w * ppp).round().max(1.0) as i32;
        let ph = (m.h * ppp).round().max(1.0) as i32;
        let pr = (m.radius * ppp).round().max(1.0) as i32;
        let want_region = (pw, ph, pr);
        let need_region =
            self.ui.lock().unwrap_or_else(|e| e.into_inner()).region != Some(want_region);
        if need_region && apply_rounded_region(raw, pw, ph, pr) {
            let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
            st.region = Some(want_region);
            st.transparency_ready = None;
        }
        let need_transparency = self
            .ui
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .transparency_ready
            .is_none();
        if need_transparency {
            // DwmEnableBlurBehindWindow 在窗口已创建后调用即可生效；失败只记一次（下次建窗重试）。
            let ok = enable_overlay_transparency(raw);
            let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
            st.transparency_ready = Some(ok);
            if ok {
                crate::log::log("悬浮条前景已启用逐像素透明（DWM），可透出下层毛玻璃");
            }
        }
        Some(raw)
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

    /// 配置里的悬浮条位置被外部改了（恢复默认位置/写盘失败回滚）：让窗口内记住的
    /// 坐标下次从配置重新读取，当前这次录音也立刻跟上，而不是等下一次录音。
    pub fn reload_position(&self) {
        let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
        st.pos = None;
        // 当前帧马上要读 st.pos，置空后由 frame() 按最新配置重新定位。
    }

    /// 当前这一帧应该画什么（`None` = 不显示悬浮条）。
    ///
    /// 这里统一推进「冻结计时 / Esc 取消快速淡出」的状态：
    /// - 录音中：计时实时走；
    /// - 识别中：进入那一刻的计时被冻结保存（显示不跳数）；
    /// - 识别完成（从识别中变为非活跃）：直接隐藏，不做任何白色提亮/闪光；
    /// - Esc 取消（录音直接变非活跃，没经过识别中）：`FADE_SECS` 秒内快速淡出后隐藏。
    fn resolve(&self) -> Option<Resolved> {
        let act = self.shared.activity();
        let (show, locked, size, _) = self.config_parts();
        let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
        let live = show && !act.test_mode && (act.recording || act.recognizing);
        if live {
            st.fading = None;
            st.closing_at = None;
            if act.recording {
                st.frozen_elapsed = None;
                st.saw_recognizing = false;
                st.saw_recording = true;
                st.last_elapsed = act.elapsed();
            } else {
                st.saw_recording = false;
                st.saw_recognizing = true;
                if st.frozen_elapsed.is_none() {
                    st.frozen_elapsed = Some(act.elapsed());
                }
                st.last_elapsed = st.frozen_elapsed.unwrap_or_default();
            }
            let view = if act.recognizing {
                View::Recognizing {
                    elapsed: st.last_elapsed,
                }
            } else if act.started.is_none() {
                View::Connecting
            } else {
                View::Recording {
                    elapsed: st.last_elapsed,
                }
            };
            return Some(Resolved {
                locked,
                size,
                view,
                fade: 1.0,
                plugin_mode: act.mode == crate::session::InputMode::Plugin,
            });
        }
        // 不在录音/识别中：测试模式或关闭显示时直接隐藏，不播放任何过渡
        if act.test_mode || !show {
            st.saw_recognizing = false;
            st.saw_recording = false;
            st.fading = None;
            return None;
        }
        // 1) 识别完成：直接隐藏（不再有「完成闪光」阶段，避免退出时闪白）
        if st.saw_recognizing {
            st.saw_recognizing = false;
        }
        // 2) 确认是 Esc 取消才快速淡出；正常快速完成/出错直接隐藏，别误判成取消
        if st.saw_recording {
            st.saw_recording = false;
            if self.shared.take_cancelled() {
                st.fading = Some(Instant::now());
            }
        }
        if let Some(t0) = st.fading {
            let t = t0.elapsed().as_secs_f32();
            if t < FADE_SECS {
                return Some(Resolved {
                    locked,
                    size,
                    view: View::Fading {
                        elapsed: st.last_elapsed,
                    },
                    fade: (1.0 - t / FADE_SECS).clamp(0.0, 1.0),
                    plugin_mode: st.last.is_some_and(|l| l.plugin_mode),
                });
            }
            st.fading = None;
        }
        None
    }

    /// 主程序每帧调用：录音/识别时注册悬浮视口，空闲时让 egui 自动关闭它。
    pub fn frame(&self, ctx: &egui::Context) {
        let saved_pos = self.config_parts().3;
        let Some(res) = self.resolve() else {
            let (abandoned, backdrop) = {
                let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
                let was_dragging = std::mem::take(&mut st.dragging);
                st.active = false;
                let pos = st.pos.take();
                st.last_cursor = None;
                st.level = 0.0;
                st.last_tick = None;
                st.hwnd = None;
                st.style_passthrough = None;
                st.transparency_ready = None;
                st.region = None;
                st.frozen_elapsed = None;
                st.last_elapsed = Duration::ZERO;
                st.saw_recognizing = false;
                st.saw_recording = false;
                // 这里先保留上一帧，并记下收尾时刻：视口注销前 egui 还会再调一次 paint()，
                // 收尾帧要靠它继续画旧画面；超过 250ms 的旧帧不再沿用，避免空闲很久后
                // 又拿上一次录音的画面当收尾帧。
                st.closing_at = Some(Instant::now());
                st.fading = None;
                st.backdrop_failed = false;
                st.revealed = false;
                st.restore_style_after_reveal = false;
                let backdrop = st.backdrop.take();
                ((was_dragging, pos), backdrop)
            };
            // 先释放界面状态锁，再让合成器拆视觉树并销毁玻璃下层窗口（与前景视口同帧退场）。
            drop(backdrop);
            // 录音结束得比松手还快（比如 5 秒测试刚好到点）时，也要把拖到的位置记住
            if abandoned.0 {
                if let Some(p) = abandoned.1 {
                    self.persist_pos([p[0].round() as i32, p[1].round() as i32]);
                }
            }
            return;
        };

        let m = metrics(res.size);
        let window_size = [m.w, m.h];
        let ppp = ctx.pixels_per_point().max(0.5);
        // 窗口还没建好时先按主屏；建好后每次都用悬浮条窗口所在显示器的工作区。
        let raw_hwnd = self.ui.lock().unwrap_or_else(|e| e.into_inner()).hwnd;
        let work = work_area(raw_hwnd, ppp);
        let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
        if !st.active {
            st.active = true;
            st.pos = saved_pos.map(|[x, y]| [x as f32, y as f32]);
            st.dragging = false;
            st.last_cursor = None;
            st.level = 0.0;
            st.phase = 0.0;
            st.last_tick = Some(Instant::now());
            st.backdrop_failed = false;
        }
        // 位置被外部重置（reload_position 把 st.pos 置空）时，按最新配置重新定位。
        let pos = match st.pos {
            Some(p) => clamp_position(p, window_size, work),
            None => match saved_pos {
                Some([x, y]) => clamp_position([x as f32, y as f32], window_size, work),
                None => default_position(window_size, work),
            },
        };
        st.pos = Some(pos);
        st.last = Some(res);
        // 关键：悬浮视口先以「隐藏」状态创建。eframe 只给根窗口做了
        // “隐藏创建 → 渲染首帧后再显示”的防白闪处理，延迟创建的子视口没有；
        // 若直接显示，原生窗口会在第一次 paint 前以未裁剪的白色/半透明矩形闪一下。
        // 这里先尝试给已存在的原生窗口设好圆角区域与 DWM 逐像素透明；没准备好就继续隐藏，
        // 下一轮（主程序每 100ms 会再进 frame）再检查并显示。
        let need_backdrop = st.backdrop.is_none() && !st.backdrop_failed;
        let wait_age = st.last_tick.map(|t| t.elapsed()).unwrap_or_default();
        drop(st);
        let zoom = ctx.zoom_factor();
        let prepared = self.sync_window_style(res.passthrough(), window_size[0], &m, ppp, zoom);
        let show_now = prepared.is_some();
        let mut just_revealed = false;
        {
            let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
            if show_now {
                if !st.revealed {
                    st.revealed = true;
                    st.restore_style_after_reveal = true;
                    just_revealed = true;
                } else if st.restore_style_after_reveal {
                    // 这一帧开头的 sync_window_style 已把 winit 显示窗口时冲掉的样式补回来了
                    st.restore_style_after_reveal = false;
                }
            } else {
                st.revealed = false;
                st.restore_style_after_reveal = false;
            }
        }
        if (!show_now && wait_age < Duration::from_secs(1)) || just_revealed {
            // 等隐藏的视口窗口创建出来：尽快再进一帧完成样式接管并显示（只限启动后 1 秒，
            // 万一平台真的没建出窗口也不会一直空转烧 CPU）；刚发出显示命令后再抢一帧，
            // 立刻补回被 winit 重写的扩展样式（不抢焦点、锁定穿透）。
            ctx.request_repaint();
        }

        if need_backdrop {
            let created = GlassBackdrop::new(&m);
            let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
            if created.is_none() {
                st.backdrop_failed = true;
            }
            st.backdrop = created;
        }

        // 注意：这里固定不设置 with_mouse_passthrough —— 穿透状态由
        // `sync_window_style` 自己改 Win32 扩展样式维护（原因见那里）。
        // 识别中/淡出不需要任何鼠标交互，也一并设成穿透，避免挡住底下窗口的点击。
        let builder = egui::ViewportBuilder::default()
            .with_title(OVERLAY_TITLE)
            .with_decorations(false)
            .with_transparent(true)
            .with_visible(show_now)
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
    }

    /// 视口回调：画胶囊、处理拖动。
    ///
    /// 视口注销前的收尾帧（`resolve()` 返回 `None`）沿用上一帧 `last` 继续画前景：
    /// 清屏色是全透明黑，画面不会露白/露黑；真毛玻璃下层窗口与前景一起等主窗口下一次
    /// `frame()`（最多 100ms）同帧退场。只有没有上一帧的极端空帧才什么都不画，保持全透明。
    fn paint(&self, ui: &mut egui::Ui) {
        let live = self.resolve();
        let closing = live.is_none();
        let res = match live {
            Some(res) => {
                self.ui.lock().unwrap_or_else(|e| e.into_inner()).last = Some(res);
                res
            }
            None => {
                // 淡出结束/收尾帧：主循环改成事件驱动后不再 10Hz 空转，这里主动叫醒
                // 主窗口跑下一帧，让 overlay.frame() 把已结束的悬浮视口注销、释放毛玻璃窗口。
                // 注意必须点名 ROOT：这里是子视口的回调，直接 request_repaint 只会重绘本视口。
                ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                let last = self.ui.lock().unwrap_or_else(|e| e.into_inner()).last;
                match last {
                    // 只在收尾后的短暂窗口期沿用上一帧；超时说明视口早就该注销了，
                    // 透明清屏就是最安全的兜底，不铺任何不透明底。
                    Some(last)
                        if self
                            .ui
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .closing_at
                            .is_some_and(|t| t.elapsed() < Duration::from_millis(250)) =>
                    {
                        last
                    }
                    _ => return,
                }
            }
        };
        // 收尾帧沿用上一帧的档位：此时窗口还没被重建，按旧尺寸画才和窗口一致。
        let m = metrics(res.size);
        let ppp = ui.ctx().pixels_per_point().max(0.5);
        // 首个绘制帧窗口已经存在，立刻接管扩展样式与圆角区域，并让毛玻璃窗口紧跟前景。
        let overlay_raw =
            self.sync_window_style(res.passthrough(), m.w, &m, ppp, ui.ctx().zoom_factor());
        let glass_ready = if let Some(raw) = overlay_raw {
            let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
            st.backdrop.as_mut().is_some_and(|bg| bg.follow(raw, &m))
        } else {
            false
        };
        let win_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(m.w, m.h));
        let painter = ui.painter().with_clip_rect(win_rect);

        // —— 音量平滑与动画相位（快起慢落：声音一来迅速长高，静下来平滑缩回）——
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
        level = smooth_level(level, target, dt);
        phase = (phase + dt) % 1000.0;
        {
            let mut st = self.ui.lock().unwrap_or_else(|e| e.into_inner());
            st.level = level;
            st.phase = phase;
            st.last_tick = Some(now);
        }

        // 真毛玻璃下层就绪时前景只补渐变/虹彩边/圆点/计时；失败时再多画一层浅冰青兜底底。
        draw_pill(
            &painter,
            &m,
            level,
            phase,
            res.view,
            res.fade,
            !glass_ready,
            res.plugin_mode,
        );

        // —— 拖动（未锁定且非识别中/淡出时整条胶囊都能拖）——
        if !closing && !res.passthrough() {
            let pill = win_rect;
            let hover = ui.input(|i| i.pointer.hover_pos());
            let drag_resp = ui.interact(pill, ui.id().with("overlay_drag"), Sense::hover());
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
                    // 拖动结束：叫醒主窗口下一帧把新位置落盘并同步给设置页（事件驱动后
                    // 这里不再由主循环 10Hz 轮询顺带处理）。
                    ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                } else if let Some(cur_phys) = global_cursor_physical() {
                    let cur = [cur_phys[0] / ppp, cur_phys[1] / ppp];
                    if let Some(last) = st.last_cursor {
                        let dx = cur[0] - last[0];
                        let dy = cur[1] - last[1];
                        let work = work_area(overlay_raw, ppp);
                        let old = st.pos.unwrap_or(viewport_pos);
                        let new = clamp_position([old[0] + dx, old[1] + dy], [m.w, m.h], work);
                        st.pos = Some(new);
                        if new != old {
                            ui.ctx()
                                .send_viewport_cmd(egui::ViewportCommand::OuterPosition(
                                    Pos2::new(new[0], new[1]),
                                ));
                            if let Some(raw) = overlay_raw {
                                if let Some(bg) = st.backdrop.as_mut() {
                                    bg.shift_by(raw, new[0] - old[0], new[1] - old[1], ppp);
                                }
                            }
                        }
                    }
                    st.last_cursor = Some(cur);
                }
            } else if drag_resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
        }

        // 录音中约 60fps 重绘（让音量驱动的尺寸起伏更顺滑），其余状态 30fps；
        // 只在悬浮条存活期间有开销，收尾帧不主动请求重绘。
        if !closing {
            let frame_ms = if matches!(res.view, View::Recording { .. }) {
                16
            } else {
                33
            };
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(frame_ms));
        }
    }
}

/// 当前帧的显示解析结果
#[derive(Clone, Copy)]
struct Resolved {
    locked: bool,
    size: OverlaySize,
    view: View,
    /// 整体透明度（1 = 正常显示；Esc 取消后从 1 快速降到 0）
    fade: f32,
    /// 插件语音输入（用不同波形配色/小标记区分普通语音与插件语音）
    plugin_mode: bool,
}

impl Resolved {
    /// 识别中/淡出时鼠标穿透；录音/连接中未锁定时可拖动
    fn passthrough(&self) -> bool {
        self.locked || matches!(self.view, View::Recognizing { .. } | View::Fading { .. })
    }
}

/// 悬浮条当前要画的画面（由会话状态决定）
#[derive(Clone, Copy, Debug, PartialEq)]
enum View {
    /// 已按下、麦克风还没启动：00:00 + 安静小圆点
    Connecting,
    /// 录音中：真实音量驱动的粉彩音符竖条（上下双向拉长）+ 实时计时
    Recording { elapsed: Duration },
    /// 松手等识别结果：计时冻结 + 安静小圆点
    Recognizing { elapsed: Duration },
    /// Esc 取消后的快速淡出
    Fading { elapsed: Duration },
}

impl View {
    fn elapsed(&self) -> Duration {
        match *self {
            View::Connecting => Duration::ZERO,
            View::Recording { elapsed }
            | View::Recognizing { elapsed }
            | View::Fading { elapsed } => elapsed,
        }
    }
}

/// 计时圆体字体族（仅包含数字与冒号；启动时由 main.rs 注册）。
fn hud_font(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name("hud".into()))
}

/// 计时数字的五段颜色：保留参考图的粉 → 奶黄 → 薄荷（冒号）→ 天蓝 → 淡紫顺序，
/// 在参考图实测色基础上整体提亮、提高鲜艳度，浅玻璃上更醒目。
const TIMER_COLORS: [(u8, u8, u8); 5] = [
    (255, 168, 193),
    (255, 229, 146),
    (146, 244, 204),
    (142, 219, 255),
    (218, 168, 255),
];
/// 计时柔边底影：让浅粉彩在浅底上仍然看得清，不改变主色相。
const TIMER_SHADOW_RGB: (u8, u8, u8) = (70, 86, 134);
/// 冒号比普通数字多占的宽度（em）；参考图冒号是两颗圆点，间距明显更宽。
const COLON_EXTRA_EM: f32 = 0.54;
const COLON_DOT_R_EM: f32 = 0.088;
const COLON_DOT_GAP_EM: f32 = 0.188;

/// 中间音频波形：13 颗圆点的颜色保持参考图实测马卡龙渐变；圆心水平排在中线上不动，
/// 宽度固定 4.1px、高度随音量上下对称拉长成圆头竖条（静音时高度=宽度即圆点）。
///
/// 插件语音输入时把整排圆点轻微偏向蓝紫（`plugin_mode`），与普通语音区分；
/// 普通语音外观保持不变。
fn draw_wave(
    painter: &egui::Painter,
    l: &Layout,
    level: f32,
    view: View,
    quiet: f32,
    plugin_mode: bool,
) {
    let g = wave_geom(l);
    let ppp = painter.pixels_per_point().max(0.5);
    let snap = |v: f32| (v * ppp).round() / ppp;
    let dim = 1.0 - 0.38 * quiet;
    let glow = DOT_GLOW * l.scale;
    for (i, &(r, gr, b)) in DOT_COLORS.iter().enumerate() {
        let (r, gr, b) = if plugin_mode {
            // 向蓝紫色轻微偏移：保留渐变顺序，但一眼能看出是插件语音输入
            let mix = |c: u8, to: u8| ((c as u16 + to as u16) / 2) as u8;
            (mix(r, 150), mix(gr, 142), mix(b, 255))
        } else {
            (r, gr, b)
        };
        let pose = wave_dot_pose(&g, i, level, view);
        // 吸附到物理像素，高分屏下圆点边缘利落
        let w = snap(g.dot_d).max(2.0 / ppp);
        let h = snap(pose.height).max(w);
        let cx = g.center_x + (i as f32 - (BAR_COUNT - 1) as f32 * 0.5) * g.pitch;
        // 圆心 Y 永远钉在中线上：以中心为基准向上下同时等量伸展
        let center = Pos2::new(snap(cx), snap(l.cy));
        // 255 会被渲染器自动夹到短边的一半：高度=宽度时是正圆，长高后是上下圆头的竖条
        painter.rect_filled(
            Rect::from_center_size(center, Vec2::new(w + 2.0 * glow, h + 2.0 * glow)),
            CornerRadius::same(255),
            Color32::from_rgba_unmultiplied(r, gr, b, (DOT_GLOW_ALPHA * dim).round() as u8),
        );
        painter.rect_filled(
            Rect::from_center_size(center, Vec2::new(w, h)),
            CornerRadius::same(255),
            Color32::from_rgba_unmultiplied(r, gr, b, (255.0 * dim).round() as u8),
        );
    }
}

/// 右侧圆体时间：五段粉彩、圆点冒号、柔和底影。数字用等宽的圆体字形逐个定位，
/// 总宽与三档容器匹配，计时最多 99:59 不抖动。
fn draw_timer(painter: &egui::Painter, m: &Metrics, center: Pos2, elapsed: Duration, quiet: f32) {
    let text = format_clock(elapsed.as_secs());
    let font = hud_font(m.font);
    let alpha_scale = (1.0 - 0.38 * quiet).clamp(0.0, 1.0);
    let ppp = painter.pixels_per_point().max(0.5);
    let snap = |v: f32| (v * ppp).round() / ppp;

    let digits: Vec<(usize, char)> = text
        .chars()
        .enumerate()
        .filter(|(_, ch)| *ch != ':')
        .collect();
    let main_galleys: Vec<_> = digits
        .iter()
        .map(|(color_i, ch)| {
            let (r, g, b) = TIMER_COLORS[*color_i];
            painter.layout_no_wrap(
                ch.to_string(),
                font.clone(),
                Color32::from_rgba_unmultiplied(
                    r,
                    g,
                    b,
                    (255.0 * alpha_scale).round().clamp(0.0, 255.0) as u8,
                ),
            )
        })
        .collect();
    let shadow_alpha = (66.0 * alpha_scale).round().clamp(0.0, 255.0) as u8;
    let shadow_color = Color32::from_rgba_unmultiplied(
        TIMER_SHADOW_RGB.0,
        TIMER_SHADOW_RGB.1,
        TIMER_SHADOW_RGB.2,
        shadow_alpha,
    );
    let shadow_galleys: Vec<_> = digits
        .iter()
        .map(|(_, ch)| painter.layout_no_wrap(ch.to_string(), font.clone(), shadow_color))
        .collect();
    if main_galleys.is_empty() {
        return;
    }

    let colon_extra = m.font * COLON_EXTRA_EM;
    let total: f32 = main_galleys.iter().map(|g| g.size().x).sum::<f32>() + colon_extra;
    let mut cursor = center.x - total * 0.5;
    let top = center.y - main_galleys[0].size().y * 0.5 + m.font * 0.04;
    let mut colon_center = None;

    for (i, galley) in main_galleys.iter().enumerate() {
        if i == 2 {
            colon_center = Some(Pos2::new(cursor + colon_extra * 0.5, center.y));
            cursor += colon_extra;
        }
        let pos = Pos2::new(snap(cursor), snap(top));
        // 柔和底影只偏右下不到 1px，既让浅字有层次，又不糊字
        for (dx, dy) in [(0.0, 0.85 * m.scale), (0.55 * m.scale, 0.35 * m.scale)] {
            painter.galley(
                pos + Vec2::new(dx, dy),
                shadow_galleys[i].clone(),
                shadow_color,
            );
        }
        painter.galley(pos, galley.clone(), Color32::WHITE);
        cursor += galley.size().x;
    }

    if let Some(cc) = colon_center {
        let radius = m.font * COLON_DOT_R_EM;
        let gap = m.font * COLON_DOT_GAP_EM;
        let (cr, cg, cb) = TIMER_COLORS[2];
        for sign in [-1.0_f32, 1.0] {
            let p = Pos2::new(snap(cc.x), snap(cc.y + sign * gap));
            for (dx, dy) in [(0.0, 0.75 * m.scale), (0.45 * m.scale, 0.30 * m.scale)] {
                painter.circle_filled(p + Vec2::new(dx, dy), radius + 0.25 * m.scale, shadow_color);
            }
            painter.circle_filled(
                p,
                radius,
                Color32::from_rgba_unmultiplied(
                    cr,
                    cg,
                    cb,
                    (255.0 * alpha_scale).round().clamp(0.0, 255.0) as u8,
                ),
            );
        }
    }
}

/// 用 egui 原生网格画一条带逐点颜色渐变的粗细线（支持闭合路径）。
fn gradient_stroke(painter: &egui::Painter, pts: &[(Pos2, Color32)], width: f32, closed: bool) {
    if pts.len() < 2 {
        return;
    }
    let n = pts.len();
    let half = width * 0.5;
    let mut mesh = Mesh::default();
    for i in 0..n {
        let prev = if closed {
            pts[(i + n - 1) % n].0
        } else {
            pts[i.saturating_sub(1)].0
        };
        let next = if closed {
            pts[(i + 1) % n].0
        } else {
            pts[(i + 1).min(n - 1)].0
        };
        let d = next - prev;
        let len = d.length();
        let normal = if len > 1e-6 {
            Vec2::new(-d.y, d.x) / len
        } else {
            Vec2::new(0.0, 1.0)
        };
        let p = pts[i].0;
        let c = pts[i].1;
        mesh.vertices.push(Vertex::untextured(p + normal * half, c));
        mesh.vertices.push(Vertex::untextured(p - normal * half, c));
    }
    let seg_count = if closed { n } else { n - 1 };
    for i in 0..seg_count {
        let j = (i + 1) % n;
        let a = (2 * i) as u32;
        let b = a + 1;
        let c = (2 * j) as u32;
        let d = c + 1;
        mesh.indices.extend_from_slice(&[a, b, c, b, d, c]);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// 胶囊轮廓采样点：(位置, 周长参数 0~1)。
/// 从最左端出发顺时针绕一圈：左上半圆 → 上直线 → 右半圆 → 下直线 → 左下半圆。
fn capsule_outline(rect: Rect, radius: f32, arc_segs: usize, line_segs: usize) -> Vec<(Pos2, f32)> {
    let r = radius.clamp(0.0, rect.height() * 0.5);
    let cy = rect.center().y;
    let cx_l = rect.left() + r;
    let cx_r = rect.right() - r;
    let mut pts: Vec<Pos2> = Vec::new();
    for i in 0..=arc_segs {
        let a = std::f32::consts::PI + std::f32::consts::FRAC_PI_2 * i as f32 / arc_segs as f32;
        pts.push(Pos2::new(cx_l + r * a.cos(), cy + r * a.sin()));
    }
    for i in 1..=line_segs {
        let f = i as f32 / line_segs as f32;
        pts.push(Pos2::new(cx_l + (cx_r - cx_l) * f, cy - r));
    }
    for i in 1..=arc_segs {
        let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / arc_segs as f32;
        pts.push(Pos2::new(cx_r + r * a.cos(), cy + r * a.sin()));
    }
    for i in 1..=line_segs {
        let f = i as f32 / line_segs as f32;
        pts.push(Pos2::new(cx_r + (cx_l - cx_r) * f, cy + r));
    }
    for i in 1..arc_segs {
        let a =
            std::f32::consts::FRAC_PI_2 + std::f32::consts::FRAC_PI_2 * i as f32 / arc_segs as f32;
        pts.push(Pos2::new(cx_l + r * a.cos(), cy + r * a.sin()));
    }
    let mut cum = 0.0;
    let mut out: Vec<(Pos2, f32)> = Vec::with_capacity(pts.len());
    for i in 0..pts.len() {
        if i > 0 {
            cum += (pts[i] - pts[i - 1]).length();
        }
        out.push((pts[i], cum));
    }
    let total = cum.max(1e-6);
    for (_, t) in out.iter_mut() {
        *t /= total;
    }
    out
}

/// 双线性混合四角色（左上、右上、左下、右下）。
fn bilerp_color(corners: [[u8; 4]; 4], u: f32, v: f32) -> Color32 {
    let mix = |a: [u8; 4], b: [u8; 4], t: f32| -> [u8; 4] {
        [
            (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round() as u8,
            (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round() as u8,
            (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round() as u8,
            (a[3] as f32 + (b[3] as f32 - a[3] as f32) * t).round() as u8,
        ]
    };
    let top = mix(corners[0], corners[1], u);
    let bottom = mix(corners[2], corners[3], u);
    let c = mix(top, bottom, v);
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

/// 盖在毛玻璃下层上的浅冰蓝紫渐变：左上泛白、左下偏薄荷青、右下偏蓝紫，
/// 只用低透明度给玻璃增加清透层次，不遮住背后的真实模糊。
fn draw_glass_gradient(painter: &egui::Painter, capsule: Rect, m: &Metrics) {
    const CORNERS: [[u8; 4]; 4] = [
        [255, 255, 255, 38], // 左上柔白高光
        [238, 224, 255, 32], // 右上淡紫
        [170, 228, 242, 42], // 左下冰青
        [112, 144, 218, 72], // 右下蓝紫深一档
    ];
    let inset = 0.8 * m.scale;
    let rect = capsule.shrink(inset);
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let outline = capsule_outline(rect, (m.radius - inset).max(0.0), 28, 12);
    let mut mesh = Mesh::default();
    mesh.vertices.push(Vertex::untextured(
        rect.center(),
        bilerp_color(CORNERS, 0.5, 0.5),
    ));
    let n = outline.len();
    for (p, _) in &outline {
        let u = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        let v = ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
        mesh.vertices
            .push(Vertex::untextured(*p, bilerp_color(CORNERS, u, v)));
    }
    for i in 0..n {
        let j = (i + 1) % n;
        mesh.indices
            .extend_from_slice(&[0, (i + 1) as u32, (j + 1) as u32]);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// 虹彩描边沿周长的颜色（从最左端顺时针）：青 → 冰蓝 → 淡紫 → 粉紫 → 杏黄 → 薄荷 → 青。
const RIM_STOPS: [(f32, u8, u8, u8); 13] = [
    (0.00, 0x6F, 0xE4, 0xF2),
    (0.08, 0x8B, 0xE8, 0xF2),
    (0.16, 0xAE, 0xE8, 0xFA),
    (0.30, 0xC3, 0xD5, 0xFA),
    (0.42, 0xD3, 0xC4, 0xF8),
    (0.53, 0xE4, 0xB9, 0xF1),
    (0.60, 0xEC, 0xB3, 0xE8),
    (0.68, 0xEE, 0xB7, 0xD9),
    (0.76, 0xF4, 0xD3, 0xB2),
    (0.82, 0xF4, 0xE6, 0xB3),
    (0.88, 0xC3, 0xED, 0xCF),
    (0.94, 0x91, 0xE7, 0xE4),
    (1.00, 0x6F, 0xE4, 0xF2),
];

fn rim_color(t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let mut i = 0;
    while i + 2 < RIM_STOPS.len() && t > RIM_STOPS[i + 1].0 {
        i += 1;
    }
    let (t0, r0, g0, b0) = RIM_STOPS[i];
    let (t1, r1, g1, b1) = RIM_STOPS[i + 1];
    let f = if t1 > t0 {
        ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * f).round() as u8;
    (mix(r0, r1), mix(g0, g1), mix(b0, b1))
}

fn rim_rgba(t: f32, alpha_scale: f32, whiten: f32) -> Color32 {
    let (r, g, b) = rim_color(t);
    let w = |c: u8| (c as f32 + (255.0 - c as f32) * whiten.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(
        w(r),
        w(g),
        w(b),
        (255.0 * alpha_scale).clamp(0.0, 255.0).round() as u8,
    )
}

#[derive(Clone, Copy)]
struct RimLayer {
    inset: f32,
    width: f32,
    alpha: f32,
    whiten: f32,
    glint: bool,
}

fn draw_rim_layer(painter: &egui::Painter, capsule: Rect, m: &Metrics, layer: RimLayer) {
    let rect = capsule.shrink(layer.inset);
    let radius = (m.radius - layer.inset).max(0.0);
    let outline = capsule_outline(rect, radius, 36, 16);
    let pts: Vec<(Pos2, Color32)> = outline
        .iter()
        .map(|(p, t)| {
            // 左上到顶部左半段加一点白色镜面高光，像参考图的冰晶亮边
            let gloss = if layer.glint && *t < 0.30 {
                0.36 * (1.0 - *t / 0.30).powi(2)
            } else {
                0.0
            };
            (*p, rim_rgba(*t, layer.alpha, layer.whiten + gloss))
        })
        .collect();
    gradient_stroke(painter, &pts, layer.width, true);
}

/// 参考图的多层虹彩玻璃边：内层白亮细线 + 主虹彩细线 + 中层柔光 + 外层大柔光。
/// 全部画在胶囊内侧，所以不会在窗外留下方块光晕，也不会出现白边。
fn draw_iridescent_rim(painter: &egui::Painter, capsule: Rect, m: &Metrics, phase: f32) {
    let pulse = 0.93 + 0.07 * (phase * 2.2).sin();
    let s = m.scale;
    let layers = [
        RimLayer {
            inset: 2.65 * s,
            width: 5.30 * s,
            alpha: 0.14 * pulse,
            whiten: 0.18,
            glint: false,
        },
        RimLayer {
            inset: 2.05 * s,
            width: 3.10 * s,
            alpha: 0.32 * pulse,
            whiten: 0.22,
            glint: false,
        },
        RimLayer {
            inset: 1.22 * s,
            width: 1.35 * s,
            alpha: 0.98,
            whiten: 0.00,
            glint: true,
        },
        RimLayer {
            inset: 2.35 * s,
            width: 0.72 * s,
            alpha: 0.42,
            whiten: 0.55,
            glint: false,
        },
    ];
    for layer in layers {
        draw_rim_layer(painter, capsule, m, layer);
    }
}

/// 画整条悬浮条。参考图结构：浅冰青乳白毛玻璃底 + 淡冰蓝紫渐变 + 多层虹彩边 +
/// 13 个粉彩圆点 + 圆体粉彩计时。Esc 取消时仍只淡前景的波形/数字，不淡玻璃本身。
#[allow(clippy::too_many_arguments)]
fn draw_pill(
    painter: &egui::Painter,
    m: &Metrics,
    level: f32,
    phase: f32,
    view: View,
    fade: f32,
    fallback_tint: bool,
    plugin_mode: bool,
) {
    let l = layout(m);
    let capsule = l.capsule;

    if fallback_tint {
        painter.rect_filled(
            capsule,
            CornerRadius::same(m.radius.round().clamp(0.0, 255.0) as u8),
            glass_fallback_color(),
        );
    }
    draw_glass_gradient(painter, capsule, m);
    draw_iridescent_rim(painter, capsule, m, phase);

    let mut fg = painter.clone();
    fg.set_opacity(fade.clamp(0.0, 1.0));

    let quiet = if matches!(view, View::Recording { .. }) {
        1.0 - (level / 0.12).clamp(0.0, 1.0)
    } else {
        0.0
    };

    draw_wave(&fg, &l, level, view, quiet, plugin_mode);
    draw_timer(&fg, m, l.timer_center, view.elapsed(), quiet);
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

    /// 圆角区域的像素比例必须同时算上显示器原生缩放和 egui 界面缩放（Ctrl+= 放大后
    /// 窗口物理尺寸会跟着放大），否则放大界面后录悬浮条会被裁掉右边和底边。
    #[test]
    fn overlay_region_ppp_includes_monitor_scale_and_ui_zoom() {
        assert!((overlay_ppp(Some(1.25), 1.0, 1.0) - 1.25).abs() < 1e-6);
        assert!((overlay_ppp(Some(1.0), 1.0, 1.5) - 1.5).abs() < 1e-6);
        assert!((overlay_ppp(Some(1.5), 1.0, 1.25) - 1.875).abs() < 1e-5);
        // 读不到窗口 DPI 时退回上下文给的比例，且不小于安全下限
        assert_eq!(overlay_ppp(None, 0.2, 1.5), 0.5);
        assert_eq!(overlay_ppp(None, 1.75, 1.5), 1.75);
    }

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
    fn size_presets_scale_proportionally() {
        let s = metrics(OverlaySize::Small);
        let m = metrics(OverlaySize::Medium);
        let l = metrics(OverlaySize::Large);
        // 主人定的 1 / 2 / 3 倍：小号 182×40，中号 364×80，大号 546×120。
        assert_eq!(s.scale, 1.0, "小号是基准比例");
        assert_eq!(m.scale, 2.0, "中号是小号的 2 倍");
        assert_eq!(l.scale, 3.0, "大号是小号的 3 倍");
        // 浮点乘法的结果带极小的表示误差，用容差比较而不是逐位相等。
        let close = |a: f32, b: f32| (a - b).abs() < 1e-3;
        assert!(close(s.w, 182.0) && close(s.h, 40.0), "小号基准尺寸");
        assert!(close(m.w, 364.0) && close(m.h, 80.0), "中号基准尺寸");
        assert!(close(l.w, 546.0) && close(l.h, 120.0), "大号基准尺寸");
        assert!(
            close(m.w, s.w * 2.0) && close(m.h, s.h * 2.0),
            "中号必须是小号的 2 倍"
        );
        assert!(
            close(l.w, s.w * 3.0) && close(l.h, s.h * 3.0),
            "大号必须是小号的 3 倍"
        );
        for x in [s, m, l] {
            // 所有尺寸都由同一个 scale 等比导出：任何一项不跟比例走都算错。
            let k = x.scale;
            assert!(close(x.h, 40.0 * k));
            assert!(close(x.wave_w, 80.0 * k));
            assert!(close(x.timer_w, 52.0 * k));
            assert!(close(x.font, 16.0 * k));
            assert!(close(x.pad, 18.0 * k));
            assert!(close(x.gap, 14.0 * k));
            assert!(close(x.w, 182.0 * k));
            assert!((x.radius - x.h / 2.0).abs() < 1e-3, "全圆角 = 高度的一半");
            assert!(
                (x.w - (x.pad * 2.0 + x.wave_w + x.gap + x.timer_w)).abs() < 1e-3,
                "总宽必须等于各固定区域之和"
            );
            // 波形圆点、间距、光晕也必须跟着档位走，不能三档都写死同一尺寸。
            let g = wave_geom(&layout(&x));
            assert!((g.dot_d - 4.1 * k).abs() < 1e-4, "圆点直径必须等比");
            assert!((g.pitch - 6.0 * k).abs() < 1e-4, "圆点间距必须等比");
            assert!(
                (g.max_height - 24.0 * k).abs() < 1e-4,
                "波形最大高度必须等比"
            );
        }
        assert!(s.w < m.w && m.w < l.w);
        assert!(s.h < m.h && m.h < l.h);
        assert!(s.font < m.font && m.font < l.font);
        assert!(s.wave_w < m.wave_w && m.wave_w < l.wave_w);
        assert!(s.timer_w < m.timer_w && m.timer_w < l.timer_w);
        assert!(
            s.radius < m.radius && m.radius < l.radius,
            "圆角必须随档位放大"
        );
        assert_eq!(size_label(OverlaySize::Small), "小");
        assert_eq!(size_label(OverlaySize::Medium), "中");
        assert_eq!(size_label(OverlaySize::Large), "大");
    }

    fn all_sizes() -> [OverlaySize; 3] {
        [OverlaySize::Small, OverlaySize::Medium, OverlaySize::Large]
    }

    /// 单测用 egui 上下文：注册与正式程序相同的 HUD 圆体（仅数字与冒号），
    /// 否则直接绘制计时文字时只能回退到默认字体，量不到参考图的真实宽度。
    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "hud".to_owned(),
            egui::FontData::from_static(include_bytes!("../assets/fonts/BBVoxiHudDigits.ttf"))
                .into(),
        );
        fonts
            .families
            .insert(egui::FontFamily::Name("hud".into()), vec!["hud".to_owned()]);
        ctx.set_fonts(fonts);
        ctx
    }

    /// 新紧凑胶囊布局：左右内边距相等、各固定区域宽度严格符合规范、垂直居中
    #[test]
    fn layout_matches_fixed_region_spec() {
        for size in all_sizes() {
            let m = metrics(size);
            let l = layout(&m);
            let eps = 1e-3;
            // 窗口尺寸就等于胶囊：窗口里没有任何胶囊以外的区域（不再留光晕边距）
            assert!(l.capsule.left().abs() < eps);
            assert!(l.capsule.top().abs() < eps);
            assert!((l.capsule.right() - m.w).abs() < eps);
            assert!((l.capsule.bottom() - m.h).abs() < eps);
            assert!((l.capsule.width() - m.w).abs() < eps);
            assert!((l.capsule.height() - m.h).abs() < eps);
            // 左内边距 18、波形容器宽度固定、间距 14、时间容器宽度固定、右内边距 18
            let wave_left = l.capsule.left() + m.pad;
            let timer_left = wave_left + m.wave_w + m.gap;
            assert!((l.wave_center_x - (wave_left + m.wave_w * 0.5)).abs() < eps);
            assert!((l.timer_center.x - (timer_left + m.timer_w * 0.5)).abs() < eps);
            assert!((l.capsule.right() - timer_left - m.timer_w - m.pad).abs() < eps);
            // 两个区域中心都在同一条水平中线上，上下留白相等
            assert!((l.timer_center.y - l.cy).abs() < eps);
            assert!((l.cy - l.capsule.center().y).abs() < eps);
        }
    }

    /// 原来的浅色玻璃：冰白青乳雾 `#D0DAEB`、82% 不透明、磨砂强度 5.0；三档都为半高全圆头。
    #[test]
    fn glass_style_matches_light_icy_reference_and_full_round_ends() {
        assert_eq!(GLASS_TINT_RGB, [0xD0, 0xDA, 0xEB]);
        assert!(
            (GLASS_OPACITY - 0.82).abs() < 1e-6,
            "浅色乳雾底应为 82% 不透明"
        );
        assert!((GLASS_BLUR_PX - 5.0).abs() < 1e-6, "磨砂强度应为 5.0");
        let fallback = glass_fallback_color();
        let [r, g, b, a] = fallback.to_array();
        assert_eq!(
            a, 232,
            "兜底底 alpha=232（约 91% 不透明），保证没有毛玻璃时也是浅冰底"
        );
        let premul = |c: u8| (c as f32 * 232.0 / 255.0).round() as u8;
        assert_eq!(
            (r, g, b),
            (premul(0xD0), premul(0xDA), premul(0xEB)),
            "兜底底色必须按浅冰白青预乘"
        );
        for size in all_sizes() {
            let m = metrics(size);
            let style = glass_style(&m);
            assert!(
                (style.tint - 0.82).abs() < 1e-6,
                "{size:?} 浅色乳雾染色不是 82%"
            );
            assert_eq!(
                style.tint_color, GLASS_TINT_RGB,
                "{size:?} 染色不是参考图的冰白青"
            );
            assert!(
                (style.radius - m.radius).abs() < 1e-6,
                "{size:?} 毛玻璃圆角必须等于半高，保持图片里的全圆头"
            );
            assert!(
                (style.strength - GLASS_BLUR_PX).abs() < 1e-6,
                "{size:?} 模糊强度不能意外变化"
            );
            assert_eq!(style.saturation, 1.0, "不额外加饱和滤镜");
        }
    }

    /// 波形点：参考图 13 个圆点、基准直径约 4.1、间距 6、总宽不超过容器且严格居中
    #[test]
    fn wave_dots_are_evenly_spaced_inside_fixed_container() {
        for size in all_sizes() {
            let m = metrics(size);
            let l = layout(&m);
            let g = wave_geom(&l);
            assert!((12..=14).contains(&BAR_COUNT));
            assert!((g.dot_d - 4.1 * m.scale).abs() < 1e-4);
            assert!((g.pitch - 6.0 * m.scale).abs() < 1e-4);
            let span = g.dot_d + (BAR_COUNT - 1) as f32 * g.pitch;
            assert!(
                span <= m.wave_w + 1e-3,
                "{size:?} 波形点总宽 {span} 超出了固定容器 {}",
                m.wave_w
            );
            let wave_left = l.capsule.left() + m.pad;
            let wave_right = wave_left + m.wave_w;
            let left = g.center_x - span * 0.5;
            let right = g.center_x + span * 0.5;
            assert!(left >= wave_left - 1e-3 && right <= wave_right + 1e-3);
            // 中间一个点正好在容器中心
            let mid_c = g.center_x;
            assert!((mid_c - l.wave_center_x).abs() < 1e-3);
            // 音量变化不改变容器和点的横向位置（只看几何常量）
            assert!((g.pitch - DOT_PITCH * m.scale).abs() < 1e-6);
        }
    }

    /// 权重：左右对称、中间最大、向两端严格递减，两头小中间大。
    #[test]
    fn bar_weights_are_symmetric_with_largest_center() {
        assert_eq!(BAR_WEIGHTS.len(), BAR_COUNT);
        assert_eq!(BAR_WEIGHTS[6], 1.0, "正中间权重最大");
        for i in 0..BAR_COUNT {
            assert_eq!(
                BAR_WEIGHTS[i],
                BAR_WEIGHTS[BAR_COUNT - 1 - i],
                "权重左右对称"
            );
        }
        for i in 0..BAR_COUNT / 2 {
            assert!(
                BAR_WEIGHTS[i] < BAR_WEIGHTS[i + 1],
                "从中点向两端权重应严格递减：{BAR_WEIGHTS:?}"
            );
        }
    }

    /// 核心回归：圆点静止是 4.1px 小圆点；说话时按固定钟形权重从中心上下双向拉长，
    /// 中间浮动最大（满声约 24~26px）、两头最小，声音越大越长，静音回到圆点。
    #[test]
    fn wave_capsules_grow_with_volume_and_bell_weights() {
        for size in all_sizes() {
            let m = metrics(size);
            let l = layout(&m);
            let g = wave_geom(&l);
            let rec = View::Recording {
                elapsed: Duration::ZERO,
            };
            assert!(
                (g.max_height - (m.h - 16.0 * m.scale)).abs() < 1e-4,
                "{size:?} 最大高度应按档位等比留出上下余量"
            );
            assert!(
                (g.max_height - 24.0 * m.scale).abs() < 1e-4,
                "{size:?} 中间满声最大高度应等比：{}",
                g.max_height
            );

            // 静音：全排同样大小的小圆点（高度=宽度），不做假动画
            for i in 0..BAR_COUNT {
                let p = wave_dot_pose(&g, i, 0.0, rec);
                assert!(
                    (p.height - g.dot_d).abs() < 1e-4,
                    "{size:?} i={i} 静音应是 4.1px 小圆点，实际高度 {}",
                    p.height
                );
            }

            // 满音量：中间最高、两头最矮，且严格按权重分布
            let full: Vec<f32> = (0..BAR_COUNT)
                .map(|i| wave_dot_pose(&g, i, 1.0, rec).height)
                .collect();
            for i in 0..BAR_COUNT {
                let want = g.dot_d + (g.max_height - g.dot_d) * BAR_WEIGHTS[i];
                assert!(
                    (full[i] - want).abs() < 1e-4,
                    "{size:?} i={i} 高度 {} 不等于权重高度 {want}",
                    full[i]
                );
            }
            assert!(
                (full[6] - g.max_height).abs() < 1e-4,
                "{size:?} 正中应长到最大高度"
            );
            assert!(
                (full[0] - full[12]).abs() < 1e-4,
                "{size:?} 两端高度必须对称"
            );
            assert!(
                full[6] - full[0] >= 12.0 * m.scale,
                "{size:?} 中间和两端的最大高度差只有 {:.2}px，中间必须明显更高",
                full[6] - full[0]
            );
            assert!(
                full[6] - g.dot_d >= 19.0 * m.scale,
                "{size:?} 正中从静音到满声只长高 {:.2}px，浮动要更大",
                full[6] - g.dot_d
            );
            assert!(
                full[0] > g.dot_d + 5.0 * m.scale,
                "{size:?} 两端也要随声音长高，不能完全不动"
            );

            // 每颗圆点都随真实音量增大而单调变高，范围不越界
            for i in 0..BAR_COUNT {
                let mut prev = 0.0_f32;
                for level in [0.0_f32, 0.2, 0.4, 0.6, 0.8, 1.0] {
                    let h = wave_dot_pose(&g, i, level, rec).height;
                    assert!(h.is_finite());
                    assert!(
                        h >= prev - 1e-6,
                        "{size:?} i={i} 音量变大高度反而变小：{prev} → {h}"
                    );
                    assert!(
                        (g.dot_d - 1e-5..=g.max_height + 1e-4).contains(&h),
                        "{size:?} i={i} level={level} 高度越界：{h}"
                    );
                    prev = h;
                }
            }

            // 正常说话（音量映射 0.5）就已经有明显拉长：中间明显高出、两端明显更矮
            let mid_center = wave_dot_pose(&g, 6, 0.5, rec).height;
            let mid_end = wave_dot_pose(&g, 0, 0.5, rec).height;
            assert!(
                mid_center - g.dot_d >= 10.0 * m.scale,
                "{size:?} 正常说话中间只长高 {:.2}px，太小",
                mid_center - g.dot_d
            );
            assert!(
                mid_center - mid_end >= 6.0 * m.scale,
                "{size:?} 正常说话中间只比两端高 {:.2}px，不够中间大两头小",
                mid_center - mid_end
            );

            // 连接中/识别中/淡出：保持同样大小的安静小圆点，不做假动画
            for view in [
                View::Connecting,
                View::Recognizing {
                    elapsed: Duration::from_secs(1),
                },
                View::Fading {
                    elapsed: Duration::from_secs(1),
                },
            ] {
                for i in 0..BAR_COUNT {
                    let h = wave_dot_pose(&g, i, 1.0, view).height;
                    assert!(
                        (h - g.dot_d).abs() < 1e-4,
                        "{size:?} {view:?} i={i} 非录音状态应保持安静小圆点"
                    );
                }
            }
        }
    }

    /// 平滑曲线：起得快、落得慢，回落过程清晰可见且最终落回静音；与帧率无关。
    #[test]
    fn level_smoothing_attacks_fast_and_releases_smoothly() {
        let dt = 0.016_f32;
        let up = smooth_level(0.0, 1.0, dt);
        let down = 1.0 - smooth_level(1.0, 0.0, dt);
        assert!(up > down * 2.0, "上升应明显快于回落：up={up} down={down}");
        // 声音一来约 80ms（5 帧）内就应基本长到位
        let mut level = 0.0_f32;
        for _ in 0..5 {
            level = smooth_level(level, 1.0, dt);
        }
        assert!(level > 0.85, "声音一来应快速拉长：{level}");
        let peak = level;
        // 声音停下约 160ms（10 帧）还在回落途中——肉眼能看到“回落”，不是瞬间塌掉
        for _ in 0..10 {
            level = smooth_level(level, 0.0, dt);
        }
        assert!(
            level > peak * 0.25 && level < peak * 0.6,
            "回落应平滑可见：{level}/{peak}"
        );
        // 静音足够久后落回小圆点
        for _ in 0..50 {
            level = smooth_level(level, 0.0, dt);
        }
        assert!(level < 0.01, "静音足够久后应落回小圆点：{level}");
        assert!((smooth_level(0.42, 0.42, dt) - 0.42).abs() < 1e-5);
        // 帧率无关：一个 32ms 步长 ≈ 两个 16ms 步长
        let one = smooth_level(0.0, 1.0, 0.032);
        let two = smooth_level(smooth_level(0.0, 1.0, 0.016), 1.0, 0.016);
        assert!((one - two).abs() < 0.01, "平滑应与帧率无关：{one} vs {two}");
    }

    /// 边界回归：任何档位、音量下竖条都不能越出胶囊/固定波形容器、不能撞到右侧计时；
    /// 宽度固定 4.1px 小于间距 6px，相邻不会重叠；高度始终不小于静止直径。
    #[test]
    fn wave_capsules_stay_inside_capsule_and_never_overlap() {
        for size in all_sizes() {
            let m = metrics(size);
            let l = layout(&m);
            let g = wave_geom(&l);
            let rec = View::Recording {
                elapsed: Duration::ZERO,
            };
            let wave_left = l.capsule.left() + m.pad;
            let wave_right = wave_left + m.wave_w;
            let timer_left = wave_right + m.gap;
            let glow = DOT_GLOW * m.scale;
            let half_w = g.dot_d * 0.5 + glow;
            assert!(
                g.dot_d < g.pitch - 0.1,
                "{size:?} 竖条宽度 {} 必须小于间距 {}，不能重叠",
                g.dot_d,
                g.pitch
            );
            for i in 0..BAR_COUNT {
                let cx = g.center_x + (i as f32 - (BAR_COUNT - 1) as f32 * 0.5) * g.pitch;
                for level in [0.0_f32, 0.2, 0.4, 0.6, 0.8, 1.0] {
                    let p = wave_dot_pose(&g, i, level, rec);
                    assert!(
                        p.height >= g.dot_d - 1e-5,
                        "{size:?} i={i} 高度不能小于圆点"
                    );
                    let half_h = p.height * 0.5 + glow;
                    assert!(
                        l.cy - half_h >= l.capsule.top() + 2.0
                            && l.cy + half_h <= l.capsule.bottom() - 2.0,
                        "{size:?} i={i} level={level} 竖条越出胶囊上下边"
                    );
                    assert!(
                        cx - half_w >= wave_left - 1e-3 && cx + half_w <= wave_right + 1e-3,
                        "{size:?} i={i} 竖条越出固定波形容器"
                    );
                    assert!(
                        cx + half_w < timer_left - 8.0,
                        "{size:?} 竖条不能靠近/撞到右侧计时文字"
                    );
                }
            }
        }
    }

    /// 真正画出来验证：所有竖条圆心 Y 完全相同、X 位置固定且宽度不变；
    /// 静音是 4.1px 小圆点，有声音时高度上下对称增长（中心最高、两端最矮）。
    #[test]
    fn drawn_capsules_keep_centers_and_grow_vertically_both_directions() {
        let ctx = test_ctx();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 200.0))),
            ..Default::default()
        };
        let m = metrics(OverlaySize::Medium);
        let l = layout(&m);
        let g = wave_geom(&l);
        let wave_left = m.pad;
        let wave_right = m.pad + m.wave_w;
        let mut xs_by_level: Vec<Vec<f32>> = Vec::new();

        for level in [0.0_f32, 0.5, 1.0] {
            let output = ctx.run_ui(input.clone(), |ui| {
                draw_pill(
                    ui.painter(),
                    &m,
                    level,
                    1.3,
                    View::Recording {
                        elapsed: Duration::from_secs(1),
                    },
                    1.0,
                    false,
                    false,
                );
            });
            // 波形容器里的矩形只有 13 颗圆点各自的柔光底 + 本体（计时冒号是圆形且在右侧）
            let mut rects: Vec<Rect> = Vec::new();
            for clipped in &output.shapes {
                if let egui::Shape::Rect(r) = &clipped.shape {
                    if r.rect.center().x >= wave_left && r.rect.center().x <= wave_right {
                        assert_eq!(r.corner_radius, CornerRadius::same(255), "应是全圆头胶囊");
                        rects.push(r.rect);
                    }
                }
            }
            assert_eq!(
                rects.len(),
                BAR_COUNT * 2,
                "应画出 13 根竖条各自的光晕与本体（level={level}）"
            );
            // 本体比柔光底窄：按宽度选出 13 个本体
            let body_w = rects.iter().map(|r| r.width()).fold(f32::MAX, f32::min);
            let mut bodies: Vec<Rect> = rects
                .iter()
                .copied()
                .filter(|r| (r.width() - body_w).abs() < 1e-3)
                .collect();
            assert_eq!(bodies.len(), BAR_COUNT, "应有 13 个本体（level={level}）");
            bodies.sort_by(|a, b| a.center().x.total_cmp(&b.center().x));
            let y0 = bodies[6].center().y;
            for b in &bodies {
                assert!(
                    (b.center().y - y0).abs() < 1e-4,
                    "所有竖条圆心必须钉在同一条水平中线上（level={level}）"
                );
                assert!(
                    b.height() >= body_w - 1e-4,
                    "高度不能小于宽度（level={level}）：{b:?}"
                );
                // 上下对称：圆心到上下边距离相等
                assert!(
                    ((b.center().y - b.top()) - (b.bottom() - b.center().y)).abs() < 1e-4,
                    "必须以上下对称方式从中心伸展"
                );
            }
            // 宽度固定、位置固定
            let snapped_dot = (g.dot_d * ctx.pixels_per_point()).round() / ctx.pixels_per_point();
            for b in &bodies {
                assert!(
                    (b.width() - snapped_dot).abs() < 1e-3,
                    "竖条宽度必须固定为圆点直径：{} vs {snapped_dot}",
                    b.width()
                );
            }
            xs_by_level.push(bodies.iter().map(|b| b.center().x).collect());

            if level == 0.0 {
                for b in &bodies {
                    assert!(
                        (b.height() - b.width()).abs() < 1e-3,
                        "静音时高度=宽度，是正圆点：{b:?}"
                    );
                }
            } else if level == 1.0 {
                let heights: Vec<f32> = bodies.iter().map(|b| b.height()).collect();
                assert!(
                    heights[6] > heights[0] + 10.0,
                    "满声时中间应明显比两端高：{heights:?}"
                );
                assert!(
                    (heights[0] - heights[12]).abs() < 1e-3,
                    "两端高度应对称：{heights:?}"
                );
                assert!(heights[0] > body_w + 4.0, "两端也要明显长高：{heights:?}");
                assert!(
                    ((heights[6] - bodies[6].width()) * 0.5) >= 9.0,
                    "正中应向上、向下各伸出至少约 9px：{heights:?}"
                );
                // 两端小、往中间逐个变高
                for i in 0..BAR_COUNT / 2 {
                    assert!(
                        heights[i] <= heights[i + 1] + 0.6,
                        "从中点向两端高度应递减：{heights:?}"
                    );
                }
            }
        }
        // 不同音量下每颗圆点的水平位置完全不变
        for pair in xs_by_level.windows(2) {
            for (a, b) in pair[0].iter().zip(pair[1].iter()) {
                assert!(
                    (a - b).abs() < 1e-3,
                    "音量变化不能让竖条左右移动：{a} vs {b}"
                );
            }
        }
        let center = xs_by_level[0].iter().sum::<f32>() / BAR_COUNT as f32;
        assert!(
            (center - l.wave_center_x).abs() < 1e-3,
            "整排必须保持水平居中：{center} vs {}",
            l.wave_center_x
        );
    }

    /// 圆点按参考图彩虹顺序，但整体更亮更鲜（13 个色标，不再灰蒙蒙）。
    #[test]
    fn dot_colors_are_brighter_pastel_in_reference_order() {
        let expected = [
            (255, 168, 188),
            (255, 188, 152),
            (255, 222, 142),
            (232, 240, 152),
            (190, 244, 170),
            (160, 244, 196),
            (134, 236, 224),
            (134, 224, 248),
            (142, 218, 255),
            (158, 194, 255),
            (172, 174, 255),
            (198, 166, 255),
            (222, 162, 255),
        ];
        assert_eq!(DOT_COLORS.len(), 13);
        assert_eq!(DOT_COLORS, expected, "13 个圆点应保持参考图彩虹顺序并更亮");
        assert!(
            DOT_COLORS.iter().all(|c| c.0.max(c.1).max(c.2) >= 236),
            "每个圆点至少有一个通道足够亮"
        );
    }

    /// 虹彩边色：左端青→顶部冰蓝淡紫→右端粉紫→底部奶黄/薄荷→回到青。
    #[test]
    fn rim_gradient_matches_reference_iridescence() {
        assert_eq!(rim_color(0.0), (0x6F, 0xE4, 0xF2));
        assert_eq!(rim_color(1.0), (0x6F, 0xE4, 0xF2));
        assert_eq!(rim_color(0.60), (0xEC, 0xB3, 0xE8), "右侧应是粉紫");
        assert_eq!(rim_color(0.82), (0xF4, 0xE6, 0xB3), "底部应过渡到奶黄");
        assert_eq!(rim_color(0.88), (0xC3, 0xED, 0xCF), "左下应过渡到薄荷");
        let clear = rim_rgba(0.0, 1.0, 0.0).to_srgba_unmultiplied();
        assert_eq!(&clear[..3], &[0x6F, 0xE4, 0xF2]);
        let glow = rim_rgba(0.0, 0.30, 0.0).to_srgba_unmultiplied();
        assert!(
            (70..=84).contains(&glow[3]),
            "柔光层应约为 30% 透明度，实际 alpha={}",
            glow[3]
        );
        let glint = rim_rgba(0.0, 1.0, 0.5).to_srgba_unmultiplied();
        assert!(
            glint[0] > clear[0] && glint[1] > clear[1],
            "高光层应更接近白色"
        );
    }

    /// 计时五段粉彩与参考图一致，四位数 + 圆点冒号的总宽放进三档定宽容器不超界。
    #[test]
    fn timer_colors_and_round_font_fit_fixed_container() {
        assert_eq!(TIMER_COLORS.len(), 5);
        assert_eq!(TIMER_COLORS[0], (255, 168, 193), "第一位粉红");
        assert_eq!(TIMER_COLORS[1], (255, 229, 146), "第二位奶黄");
        assert_eq!(TIMER_COLORS[2], (146, 244, 204), "冒号薄荷");
        assert_eq!(TIMER_COLORS[3], (142, 219, 255), "第三位天蓝");
        assert_eq!(TIMER_COLORS[4], (218, 168, 255), "末位淡紫");
        assert!(
            TIMER_COLORS
                .iter()
                .all(|c| { *c != (255, 255, 255) && c.0 as u16 + c.1 as u16 + c.2 as u16 > 580 }),
            "计时必须是提亮后的粉彩（总亮度高于旧版约 500 的灰调），不是纯白也不是深色"
        );

        let ctx = test_ctx();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 100.0))),
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |_| {});
        for size in all_sizes() {
            let m = metrics(size);
            let font = hud_font(m.font);
            let widths: Vec<f32> = {
                let mut digits = Vec::new();
                for ch in '0'..='9' {
                    digits.push(ctx.fonts_mut(|f| f.glyph_width(&font, ch)));
                }
                digits
            };
            let w0 = widths[0];
            assert!(w0 > 0.0, "{size:?} HUD 圆体必须成功加载并含数字字形");
            assert!(
                widths.iter().all(|w| (w - w0).abs() < 1e-3),
                "{size:?} 0~9 数字必须等宽，计时跳动才不会左右抖：{widths:?}"
            );
            let total = 4.0 * w0 + m.font * COLON_EXTRA_EM;
            assert!(
                total <= m.timer_w + 1e-3,
                "{size:?} 计时总宽 {total:.2} 超出定宽容器 {}（数字宽 {w0:.2}）",
                m.timer_w
            );
        }
    }

    /// 用真实加载的圆体量一遍：0~8、99:59 都落在像素对齐的等宽步进里，字形互不相同。
    #[test]
    fn measured_round_digits_are_tabular() {
        let ctx = test_ctx();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 100.0))),
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |_| {});
        for size in all_sizes() {
            let m = metrics(size);
            let font = hud_font(m.font);
            let (w0, w8, galleys) = ctx.fonts_mut(|f| {
                let gs: Vec<_> = "0123456789"
                    .chars()
                    .map(|ch| f.layout_no_wrap(ch.to_string(), font.clone(), Color32::WHITE))
                    .collect();
                (f.glyph_width(&font, '0'), f.glyph_width(&font, '8'), gs)
            });
            assert!(w0 > 0.0);
            assert!((w0 - w8).abs() < 1e-3, "{size:?} 数字必须等宽（tabular）");
            assert!(
                galleys.iter().all(|g| (g.size().x - w0).abs() < 0.05),
                "{size:?} 各数字实际排版宽度应等于步进 w0={w0}，各宽={:?}",
                galleys.iter().map(|g| g.size().x).collect::<Vec<_>>()
            );
        }
    }

    /// 所有档位、所有状态、带/不带淡出都实际绘制一遍，不能 panic
    #[test]
    fn draw_pill_runs_for_every_size_view_and_fade() {
        let ctx = test_ctx();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 200.0))),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            let painter = ui.painter();
            for size in all_sizes() {
                let m = metrics(size);
                for view in [
                    View::Connecting,
                    View::Recording {
                        elapsed: Duration::from_secs(65),
                    },
                    View::Recognizing {
                        elapsed: Duration::from_secs(5),
                    },
                    View::Fading {
                        elapsed: Duration::from_secs(5),
                    },
                ] {
                    draw_pill(painter, &m, 0.6, 1.3, view, 1.0, false, false);
                    draw_pill(painter, &m, 0.0, 1.3, view, 0.4, true, false);
                }
            }
        });
        assert!(!output.shapes.is_empty(), "应该画出波形与时间");
    }

    /// 参考图关键元素都要真实画出来：玻璃渐变 1 片 + 4 层虹彩边（都是渐变网格）、
    /// 13 个圆点各 1 个光晕 + 1 个本体（全圆头圆角矩形，静音是圆、说话时拉长），计时为浅粉彩圆体文字，
    /// 且玻璃就绪时不再画整块不透明矩形。
    #[test]
    fn reference_look_has_gradient_rim_round_dots_and_round_timer() {
        let ctx = test_ctx();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 200.0))),
            ..Default::default()
        };
        for size in all_sizes() {
            let m = metrics(size);
            let output = ctx.run_ui(input.clone(), |ui| {
                draw_pill(
                    ui.painter(),
                    &m,
                    0.6,
                    1.3,
                    View::Recording {
                        elapsed: Duration::from_secs(42),
                    },
                    1.0,
                    false,
                    false,
                );
            });
            let mut meshes = 0;
            let mut circles = 0;
            let mut dot_shapes = 0;
            let mut has_timer_color = false;
            let mut has_dot_color = false;
            let dot0 = Color32::from_rgba_unmultiplied(255, 168, 188, 255);
            let timer0 = Color32::from_rgba_unmultiplied(255, 168, 193, 255);
            let mut seen_timer = [false; 4];
            let mut mint_leaked_into_digits = false;
            for clipped in &output.shapes {
                match &clipped.shape {
                    egui::Shape::Mesh(_) => meshes += 1,
                    egui::Shape::Circle(_) => {
                        circles += 1;
                    }
                    egui::Shape::Rect(r) => {
                        assert!(
                            !(r.rect.width() >= m.w - 1.0 && r.rect.height() >= m.h - 1.0),
                            "{size:?} 真毛玻璃就绪时不应画整块不透明矩形"
                        );
                        if r.rect.width() <= 6.0 * m.scale {
                            dot_shapes += 1;
                            assert_eq!(
                                r.corner_radius,
                                CornerRadius::same(255),
                                "{size:?} 圆点必须是全圆头圆角"
                            );
                            if r.fill == dot0 {
                                has_dot_color = true;
                            }
                        }
                    }
                    egui::Shape::Text(t) => {
                        let colors: Vec<Color32> = t
                            .galley
                            .job
                            .sections
                            .iter()
                            .map(|s| s.format.color)
                            .collect();
                        if colors.contains(&timer0) {
                            has_timer_color = true;
                        }
                        // 四位数字应按原字符串位置取 TIMER_COLORS[0,1,3,4]；薄荷色只给冒号
                        for (slot, color_i) in [0usize, 1, 3, 4].iter().enumerate() {
                            let expected = {
                                let (r, g, b) = TIMER_COLORS[*color_i];
                                Color32::from_rgba_unmultiplied(r, g, b, 255)
                            };
                            if colors.contains(&expected) {
                                seen_timer[slot] = true;
                            }
                        }
                        let mint = {
                            let (r, g, b) = TIMER_COLORS[2];
                            Color32::from_rgba_unmultiplied(r, g, b, 255)
                        };
                        if colors.contains(&mint) {
                            mint_leaked_into_digits = true;
                        }
                    }
                    _ => {}
                }
            }
            assert!(
                meshes >= 5,
                "{size:?} 应画出玻璃渐变 + 4 层虹彩边（实际 {meshes} 片网格）"
            );
            assert!(
                dot_shapes == BAR_COUNT * 2,
                "{size:?} 应有 13 个圆点各 1 个光晕底 + 1 个本体（实际 {dot_shapes} 个）"
            );
            assert!(
                circles == 6,
                "{size:?} 冒号应有 2 颗圆点（各 2 层底影 + 本体，共 6 个圆，实际 {circles} 个）"
            );
            assert!(has_dot_color, "{size:?} 第一颗粉彩圆点的实测色没画出来");
            assert!(has_timer_color, "{size:?} 第一位的浅粉红计时数字没画出来");
            assert!(
                seen_timer.iter().all(|seen| *seen),
                "{size:?} 四位数字必须依次用粉红、奶黄、天蓝、淡紫：{seen_timer:?}"
            );
            assert!(
                !mint_leaked_into_digits,
                "{size:?} 薄荷色只属于冒号，第三位天蓝和第四位淡紫不能错拿薄荷色"
            );
        }
    }

    /// 只有系统真模糊不可用时才画的兜底底：浅冰白青、圆角等于半高、覆盖整个胶囊。
    #[test]
    fn fallback_glass_tint_is_light_and_rounded() {
        let ctx = test_ctx();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 200.0))),
            ..Default::default()
        };
        for size in all_sizes() {
            let m = metrics(size);
            let output = ctx.run_ui(input.clone(), |ui| {
                draw_pill(
                    ui.painter(),
                    &m,
                    0.3,
                    0.0,
                    View::Connecting,
                    1.0,
                    true,
                    false,
                );
            });
            let found = output.shapes.iter().any(|clipped| match &clipped.shape {
                egui::Shape::Rect(r) => {
                    r.fill == glass_fallback_color()
                        && (r.rect.width() - m.w).abs() < 1e-3
                        && (r.rect.height() - m.h).abs() < 1e-3
                        && r.corner_radius == CornerRadius::same(m.radius.round() as u8)
                }
                _ => false,
            });
            assert!(found, "{size:?} 兜底浅冰青底漏画或圆角/透明度不对");
        }
    }

    /// 真毛玻璃窗口创建只在隐藏窗口上验证系统接口是否可用；默认忽略，手动 `--ignored` 跑。
    /// 不显示窗口、不进入界面测试，只确认系统支持、附着和拆离都不报错。
    #[test]
    #[ignore = "需要真实桌面会话；只创建隐藏窗口验证毛玻璃附着，不显示界面"]
    fn glass_backdrop_attaches_in_hidden_window() {
        assert!(
            haze::Haze::supported(),
            "这台 Windows 应支持 HostBackdropBrush"
        );
        let m = metrics(OverlaySize::Medium);
        let backdrop = GlassBackdrop::new(&m).expect("隐藏窗口应能创建并附着圆角毛玻璃");
        assert!((backdrop.haze.style().radius - m.radius).abs() < 1e-6);
        assert!((backdrop.haze.style().tint - GLASS_OPACITY).abs() < 1e-6);
        assert!((backdrop.haze.style().strength - GLASS_BLUR_PX).abs() < 1e-6);
        assert_eq!(backdrop.haze.style().tint_color, GLASS_TINT_RGB);
        // 只检查窗口仍有效；不移动、不显示。
        assert!(unsafe {
            windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(
                windows::Win32::Foundation::HWND(backdrop.hwnd as *mut core::ffi::c_void),
            ))
        }
        .as_bool());
        drop(backdrop);

        // 再验证“给已创建的普通隐藏窗口补 DWM 逐像素透明”这一步本身能成功，不显示窗口。
        use windows::core::w;
        let plain = unsafe {
            windows::Win32::UI::WindowsAndMessaging::CreateWindowExW(
                windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
                w!("BBVoxiGlassBackdrop"),
                w!("BBVoxi DWM Transparent Probe"),
                windows::Win32::UI::WindowsAndMessaging::WS_POPUP,
                0,
                0,
                64,
                40,
                None,
                None,
                Some(
                    windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
                        .expect("取模块句柄")
                        .into(),
                ),
                None,
            )
        }
        .expect("普通隐藏探测窗口应能创建");
        assert!(
            enable_overlay_transparency(plain.0 as isize),
            "对已创建的窗口补 DWM 透明应返回成功"
        );
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(plain) };
    }

    /// 识别完成：直接隐藏，不再有白色「完成提亮/闪光」阶段
    #[test]
    fn recognition_completion_hides_without_white_flash_phase() {
        let ctx = egui::Context::default();
        let shared = Arc::new(Shared::new(ctx));
        let cfg = Arc::new(Mutex::new(Config::default()));
        let bridge = OverlayBridge::new(shared.clone(), cfg);

        shared.update(|s| {
            s.recording = false;
            s.recognizing = true;
            s.started = Some(Instant::now());
        });
        let r = bridge.resolve().expect("识别中应显示");
        assert!(matches!(r.view, View::Recognizing { .. }));

        shared.update(|s| s.recognizing = false);
        assert!(
            bridge.resolve().is_none(),
            "识别结束应立即隐藏，不能再有白色的完成提亮阶段"
        );
    }

    /// 回归：正常完成太快（悬浮条两次采样之间就结束了）或录音直接失败时，
    /// 都不是 Esc 取消，必须直接隐藏，不能误播 0.18 秒取消淡出。
    #[test]
    fn fast_completion_or_failure_hides_without_fake_cancel_fade() {
        let ctx = egui::Context::default();
        let shared = Arc::new(Shared::new(ctx.clone()));
        let bridge = OverlayBridge::new(shared.clone(), Arc::new(Mutex::new(Config::default())));
        shared.update(|s| {
            s.recording = true;
            s.started = Some(Instant::now());
        });
        assert!(matches!(
            bridge.resolve().expect("录音中应显示").view,
            View::Recording { .. }
        ));
        // 没采样到 Recognizing 就直接结束（正常完成，没有取消标记）
        shared.update(|s| s.recording = false);
        assert!(
            bridge.resolve().is_none(),
            "非取消的快速完成应直接隐藏，不能被当成 Esc 取消"
        );
        assert!(
            bridge.ui.lock().unwrap().fading.is_none(),
            "不能误播取消淡出"
        );

        // 录音直接失败同样不是取消，直接隐藏
        let shared2 = Arc::new(Shared::new(ctx));
        let bridge2 = OverlayBridge::new(shared2.clone(), Arc::new(Mutex::new(Config::default())));
        shared2.update(|s| {
            s.recording = true;
            s.started = Some(Instant::now());
        });
        assert!(bridge2.resolve().is_some());
        shared2.update(|s| {
            s.recording = false;
            s.error = Some("麦克风异常：设备被拔掉".into());
        });
        assert!(bridge2.resolve().is_none(), "失败结束应直接隐藏");
        assert!(bridge2.ui.lock().unwrap().fading.is_none());
    }

    /// 收尾帧（resolve 已返回 None、主窗口尚未注销视口）沿用上一帧前景，不再铺不透明黑底。
    /// 真毛玻璃下层由 `frame()` 与前景同帧释放；这里验证前景兜底底为浅冰青，并非空帧。
    #[test]
    fn closing_frame_never_leaves_blank_white_canvas() {
        let ctx = test_ctx();
        let shared = Arc::new(Shared::new(ctx.clone()));
        let cfg = Arc::new(Mutex::new(Config::default()));
        let bridge = OverlayBridge::new(shared.clone(), cfg);
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 100.0))),
            ..Default::default()
        };
        let has_glass_tint = |out: &egui::FullOutput| -> bool {
            out.shapes.iter().any(|cs| match &cs.shape {
                egui::Shape::Rect(r) => {
                    r.fill == glass_fallback_color()
                        && r.rect.width() >= 180.0
                        && r.rect.height() >= 40.0
                }
                _ => false,
            })
        };
        let has_foreground = |out: &egui::FullOutput| -> bool {
            let has_digits = out.shapes.iter().any(|cs| {
                matches!(
                    &cs.shape,
                    egui::Shape::Text(t)
                        if t.galley.text().len() == 1
                            && t.galley.text().chars().all(|c| c.is_ascii_digit())
                )
            });
            let m = metrics(OverlaySize::Medium);
            let has_dots = out
                .shapes
                .iter()
                .filter(|cs| {
                    matches!(
                        &cs.shape,
                        egui::Shape::Rect(r)
                            if r.corner_radius == CornerRadius::same(255)
                                && r.rect.width() <= 6.0 * m.scale
                                && r.rect.height() <= 6.0 * m.scale
                    )
                })
                .count()
                >= BAR_COUNT * 2;
            has_digits && has_dots
        };

        // 第一帧：识别中，正常画出胶囊（paint 内部会记下最后一帧）
        shared.update(|s| {
            s.recognizing = true;
            s.started = Some(Instant::now());
        });
        let first = ctx.run_ui(input(), |ui| bridge.paint(ui));
        assert!(
            has_glass_tint(&first),
            "没有系统毛玻璃时兜底应铺浅冰青圆角底"
        );
        assert!(has_foreground(&first), "识别中应画出计时前景");

        // 第二帧：识别已结束（resolve 返回 None），但视口还没被主窗口注销：
        // 这一帧必须继续画上一帧，绝不能空画面露出清屏白
        shared.update(|s| s.recognizing = false);
        // 真实流程里是 frame() 看到非活跃后记下收尾时刻；这里直接调 paint，
        // 所以补上这一步，模拟"刚结束、视口还没注销"的收尾帧。
        bridge.ui.lock().unwrap().closing_at = Some(Instant::now());
        let closing = ctx.run_ui(input(), |ui| bridge.paint(ui));
        assert!(
            has_glass_tint(&closing),
            "收尾帧应保留浅冰青兜底，不能突然露出黑/白块"
        );
        assert!(has_foreground(&closing), "收尾帧应保留上一帧波形/时间前景");

        // 收尾时刻已经过去很久（视口早该注销）时，不能再把上一次录音的旧画面画出来
        bridge.ui.lock().unwrap().closing_at = Some(Instant::now() - Duration::from_millis(300));
        let stale = ctx.run_ui(input(), |ui| bridge.paint(ui));
        assert!(
            stale.shapes.is_empty(),
            "超过收尾窗口期的旧帧不能再被画出来"
        );

        // 连上一帧都没有的极端情况：清屏全透明，什么都不画，不铺不透明底
        let bare = OverlayBridge::new(shared.clone(), Arc::new(Mutex::new(Config::default())));
        let empty = ctx.run_ui(input(), |ui| bare.paint(ui));
        assert!(
            empty.shapes.is_empty(),
            "无上一帧时保持全透明，不能铺黑底或白底"
        );
    }

    /// Esc 取消（录音直接变非活跃）：先快速淡出再隐藏，而不是硬切消失
    #[test]
    fn esc_cancel_fades_out_before_hiding() {
        let ctx = egui::Context::default();
        let shared = Arc::new(Shared::new(ctx));
        let cfg = Arc::new(Mutex::new(Config::default()));
        let bridge = OverlayBridge::new(shared.clone(), cfg);

        shared.update(|s| {
            s.recording = true;
            s.started = Some(Instant::now());
        });
        let r = bridge.resolve().expect("录音中应显示");
        assert!(matches!(r.view, View::Recording { .. }));
        assert_eq!(r.fade, 1.0);

        // 直接取消（会话侧先标记取消，recording 随即变 false，没经过 recognizing）
        shared.mark_cancelled();
        shared.update(|s| s.recording = false);
        let r = bridge.resolve().expect("取消后应先进入淡出");
        assert!(matches!(r.view, View::Fading { .. }), "Esc 取消应走淡出态");
        assert!(r.fade > 0.9 && r.fade <= 1.0, "淡出刚开始应该接近不透明");

        // 模拟淡出时间走完：返回 None，窗口自动关闭
        bridge.ui.lock().unwrap().fading =
            Some(Instant::now() - Duration::from_secs_f32(FADE_SECS + 0.05));
        assert!(bridge.resolve().is_none(), "淡出结束后悬浮条要隐藏");
    }

    #[test]
    fn default_position_is_bottom_center_above_taskbar() {
        let win = [196.0, 54.0];
        let work = [0.0, 0.0, 1920.0, 1040.0];
        let [x, y] = default_position(win, work);
        assert!((x - (1920.0 - 196.0) / 2.0).abs() < 0.01, "水平居中");
        assert!(
            (y - (1040.0 - 54.0 - 72.0)).abs() < 0.01,
            "离任务栏上沿 72px"
        );
    }

    /// 拖动时玻璃下层窗口的物理矩形必须跟前景走同一位移：150% 缩放下 1 逻辑像素 = 2 物理像素，
    /// 同时宽高不变、负方向也能拖回左边/上边。
    #[test]
    fn glass_backdrop_follows_drag_at_non_integer_dpi() {
        let rect = [400, 300, 278, 62];
        assert_eq!(
            shifted_physical_rect(rect, 10.0, -4.0, 1.5),
            [415, 294, 278, 62]
        );
        assert_eq!(
            shifted_physical_rect(rect, -10.0, 4.0, 1.5),
            [385, 306, 278, 62]
        );
        assert_eq!(
            shifted_physical_rect(rect, 0.1, 0.1, 1.0),
            [400, 300, 278, 62]
        );
        assert_eq!(
            shifted_physical_rect(rect, 1.25, 1.25, 2.0),
            [403, 303, 278, 62]
        );
    }

    #[test]
    fn clamp_position_keeps_pill_inside_work_area() {
        let win = [196.0, 54.0];
        let work = [0.0, 0.0, 1920.0, 1040.0];
        assert_eq!(clamp_position([-500.0, -500.0], win, work), [0.0, 0.0]);
        assert_eq!(
            clamp_position([5000.0, 5000.0], win, work),
            [1920.0 - 196.0, 1040.0 - 54.0]
        );
        // 多显示器/负坐标工作区也要正确夹住
        let left_monitor = [-1920.0, 0.0, 0.0, 1040.0];
        let p = clamp_position([100.0, 500.0], win, left_monitor);
        assert!(p[0] <= -196.0, "不能跑到工作区外：{p:?}");
        assert!(p[0] >= -1920.0);
    }

    #[test]
    fn clock_formats_minutes_and_seconds() {
        assert_eq!(format_clock(0), "00:00");
        assert_eq!(format_clock(5), "00:05");
        assert_eq!(format_clock(65), "01:05");
        assert_eq!(format_clock(5999), "99:59");
        assert_eq!(
            format_clock(6000),
            "99:59",
            "最多显示到 99:59，保持 5 位宽度"
        );
        assert_eq!(format_clock(u64::MAX), "99:59");
    }

    /// 回归：主人改小/中/大后画面必须真的跟着变。
    /// 以前三档只差 1~3px 且圆点写死 4.1px，现在真实绘制出来的胶囊宽高、
    /// 圆点本体宽度与圆角都必须随档位明显不同，并且与 `metrics` 完全一致。
    #[test]
    fn drawn_pill_geometry_follows_each_size_preset() {
        let ctx = test_ctx();
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 200.0))),
            ..Default::default()
        };
        let mut capsule_dims = Vec::new();
        let mut dot_widths = Vec::new();
        for size in all_sizes() {
            let m = metrics(size);
            let output = ctx.run_ui(input(), |ui| {
                draw_pill(
                    ui.painter(),
                    &m,
                    0.6,
                    1.3,
                    View::Recording {
                        elapsed: Duration::from_secs(12),
                    },
                    1.0,
                    true,
                    false,
                );
            });
            let mut capsule: Option<Rect> = None;
            let mut bodies: Vec<Rect> = Vec::new();
            for clipped in &output.shapes {
                if let egui::Shape::Rect(r) = &clipped.shape {
                    if r.fill == glass_fallback_color() {
                        capsule = Some(r.rect);
                    } else if r.corner_radius == CornerRadius::same(255)
                        && r.rect.width() <= 6.0 * m.scale
                        && r.rect.height() >= r.rect.width() - 1e-3
                    {
                        bodies.push(r.rect);
                    }
                }
            }
            let capsule = capsule.expect("应画出胶囊兜底底");
            assert!(
                (capsule.width() - m.w).abs() < 1e-3 && (capsule.height() - m.h).abs() < 1e-3,
                "{size:?} 画出来的胶囊尺寸 {}×{} 与档位 {}×{} 不一致",
                capsule.width(),
                capsule.height(),
                m.w,
                m.h
            );
            // 13 颗圆点各有一个柔光底（更宽）和一个本体；本体宽度最小。
            assert!(bodies.len() >= BAR_COUNT * 2);
            let body_w = bodies.iter().map(|r| r.width()).fold(f32::MAX, f32::min);
            let ppp = ctx.pixels_per_point();
            let snapped = (4.1 * m.scale * ppp).round() / ppp;
            assert!(
                (body_w - snapped).abs() < 1e-3,
                "{size:?} 画出来的圆点宽度 {body_w} 没有按比例变成 {snapped}"
            );
            capsule_dims.push((capsule.width(), capsule.height()));
            dot_widths.push(body_w);
        }
        assert!(
            capsule_dims[0].0 < capsule_dims[1].0 && capsule_dims[1].0 < capsule_dims[2].0,
            "三档实际绘制宽度必须严格递增：{capsule_dims:?}"
        );
        assert!(
            capsule_dims[0].1 < capsule_dims[1].1 && capsule_dims[1].1 < capsule_dims[2].1,
            "三档实际绘制高度必须严格递增：{capsule_dims:?}"
        );
        assert!(
            dot_widths[0] < dot_widths[1] && dot_widths[1] < dot_widths[2],
            "三档实际圆点宽度必须严格递增：{dot_widths:?}"
        );
        assert!(
            (capsule_dims[1].0 - capsule_dims[0].0 * 2.0).abs() < 1e-3
                && (capsule_dims[2].0 - capsule_dims[0].0 * 3.0).abs() < 1e-3,
            "实际绘制宽度必须正好是 1 / 2 / 3 倍：{capsule_dims:?}"
        );
    }

    /// 回归：设置页切换档位后，交给 egui 的悬浮视口必须带上新的宽高，
    /// 否则 winit 永远按第一次的尺寸建窗，画面再对也放不大。
    #[test]
    fn runtime_size_change_reaches_overlay_viewport_builder() {
        let ctx = test_ctx();
        ctx.set_embed_viewports(false);
        let shared = Arc::new(Shared::new(ctx.clone()));
        shared.update(|s| {
            s.recording = true;
            s.started = Some(Instant::now());
        });
        let cfg = Arc::new(Mutex::new(Config::default()));
        let bridge = OverlayBridge::new(shared, cfg.clone());
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            ..Default::default()
        };
        for size in all_sizes() {
            cfg.lock().unwrap().options.overlay_size = size;
            let out = ctx.run_ui(input(), |ui| bridge.frame(ui.ctx()));
            let vp = out
                .viewport_output
                .get(&viewport_id())
                .expect("录音中应注册悬浮视口");
            let want = metrics(size);
            let got = vp.builder.inner_size.expect("悬浮视口必须带尺寸");
            assert!(
                (got.x - want.w).abs() < 1e-3 && (got.y - want.h).abs() < 1e-3,
                "{size:?} 悬浮视口拿到的尺寸 {got:?} 与档位 {}×{} 不一致",
                want.w,
                want.h
            );
        }
    }
}
