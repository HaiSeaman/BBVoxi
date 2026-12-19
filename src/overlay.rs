//! 录音悬浮条：屏幕底部居中的**彩虹霓虹胶囊**悬浮窗，只显示三个视觉元素：
//! 紧凑胶囊 HUD：左侧固定宽波形容器 + 右侧固定宽粉彩计时数字，不再显示麦克风图标。
//!
//! 设计取舍（为什么这样做）：
//! - **固定区域、绝不抖动**：宽高与各段尺寸按档位写死（左留白 18 → 波形 80~84
//!   → 间距 14 → 时间 52~54 → 右留白 18）；音量只改变波形点的高度/亮度，
//!   不改变容器宽度，也不会推动右侧时间。
//! - **全圆角胶囊 + 粉彩霓虹**：窗口尺寸就等于可见胶囊，Win32 `SetWindowRgn` 按胶囊
//!   圆角裁切外形，窗口里不存在胶囊以外的任何区域（以前为「光晕」多留一圈边距，
//!   那一圈会露出主题底色，浅色主题下就是一圈白边）；粉彩彩虹细边框直接画在
//!   胶囊内侧，不再画向外的光晕层。
//! - **高清对齐**：文字与圆点坐标吸附到物理像素，等宽粉彩渐变时间数字加 1 物理像素
//!   半粗；Per-Monitor V2 DPI 由 winit/eframe 在创建窗口前开启，整条 HUD 始终按
//!   当前 DPI 以矢量/字形实时绘制，不做整条位图缩放。
//! - **只有波形和时间**：没有状态文字、关闭按钮、麦克风图标或额外装饰；连接中/
//!   识别中波形切为柔和粉彩呼吸，识别完成直接隐藏（不做白色提亮/闪白），Esc 取消
//!   0.18 秒快速淡出（只淡前景，不淡底色）。
//! - **收尾帧不留空**：视口窗口要等主窗口注销后才会销毁（最多 100ms），这期间继续画
//!   上一帧；空画面会被窗口清屏色（浅色主题下是纯白）铺满整个胶囊形状，造成退出闪白。
//! - **音量来自音频回调**：`audio::start` 在原有回调里顺手算 RMS 写进原子值，
//!   这里只做取值、平滑和绘制，不加锁、不做 FFT、不改音频采集链路；13 个圆点在
//!   真实音量上叠加固定平滑包络与低幅相位波动，静音时压暗并收成小圆点。
//! - **不抢焦点**：视口初始不激活 + 鼠标点击穿透（锁定/识别中/淡出）+ Win32 补上
//!   `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`。
//! - **可拖动 / 可锁定 / 三档大小**：未锁定时按住胶囊拖动、位置写入配置；
//!   锁定后鼠标完全穿透，只能在托盘菜单或设置页解锁。

use crate::config::{Config, OverlaySize};
use crate::session::Shared;
use eframe::egui;
use egui::epaint::{Mesh, Vertex};
use egui::text::{LayoutJob, TextFormat};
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

/// 三档大小对应的全部尺寸（逻辑像素）。
///
/// 紧凑胶囊布局（从左到右）：左内边距 `pad`(18) → 固定波形容器 `wave_w`(80~84)
/// → 间距 `gap`(14) → 固定时间容器 `timer_w`(52~54) → 右内边距 `pad`(18)。
/// 总宽 `w` 严格等于这几项之和，录音过程中绝不随音量变化。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    /// 可见胶囊主体宽度（同时就是悬浮窗宽度）
    pub w: f32,
    /// 可见胶囊主体高度（40~42，同时就是悬浮窗高度；圆角半径 = 高度的一半）
    pub h: f32,
    /// 左右内边距（两侧相等，18）
    pub pad: f32,
    /// 中间波形容器固定宽度（80~84）
    pub wave_w: f32,
    /// 波形与时间区域之间的间距（14）
    pub gap: f32,
    /// 时间容器固定宽度（50~54）
    pub timer_w: f32,
    /// 计时数字字号（16~18）
    pub font: f32,
    /// 计时数字字距（0.5~1px）
    pub tracking: f32,
    /// 波形点/柱最大高度
    pub bar_max_h: f32,
    /// 胶囊圆角半径（恒等于高度的一半）
    pub radius: f32,
}

pub fn metrics(size: OverlaySize) -> Metrics {
    // 三档都落在主人给的紧凑区间内：总宽 180~190、高 40~42。
    // 宽度 = 18 + wave_w + 14 + timer_w + 18；高度取整数避免整窗半像素发虚。
    let (h, wave_w, timer_w, font) = match size {
        OverlaySize::Small => (40.0, 80.0, 52.0, 16.0),
        OverlaySize::Medium => (41.0, 82.0, 53.0, 16.5),
        OverlaySize::Large => (42.0, 84.0, 54.0, 17.0),
    };
    let pad = 18.0;
    let gap = 14.0;
    let w = pad * 2.0 + wave_w + gap + timer_w;
    Metrics {
        w,
        h,
        pad,
        wave_w,
        gap,
        timer_w,
        font,
        tracking: 0.5,
        bar_max_h: h * 0.46,
        radius: h / 2.0,
    }
}

/// 两个视觉元素的几何坐标。全部从窗口矩形推导，左右内边距天然相等。
#[derive(Debug, Clone, Copy)]
struct Layout {
    /// 可见胶囊主体矩形（与窗口矩形完全重合，窗口不留额外边距）
    capsule: Rect,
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
        cy,
        wave_center_x: wave_left + m.wave_w * 0.5,
        timer_center: Pos2::new(timer_left + m.timer_w * 0.5, cy),
    }
}

/// 波形圆点根数（12~14 之间，固定 13 个：中间一个正好居中）
const BAR_COUNT: usize = 13;

/// 圆点直径（3~4px）：静音时它就是圆点直径，有声音时纵向拉长成圆角短柱
const DOT_D: f32 = 3.8;

/// 圆点间距（按圆心距算 6px，满足 5~6px；13 个点总宽 3.8+12×6=75.8 ≤ 80）
const DOT_PITCH: f32 = 6.0;

/// Esc 取消后快速淡出的时长（秒）
const FADE_SECS: f32 = 0.18;

/// 波形圆点的几何参数
#[derive(Debug, Clone, Copy)]
struct WaveGeom {
    center_x: f32,
    dot_d: f32,
    pitch: f32,
    max_h: f32,
}

fn wave_geom(m: &Metrics, l: &Layout) -> WaveGeom {
    WaveGeom {
        center_x: l.wave_center_x,
        dot_d: DOT_D,
        pitch: DOT_PITCH,
        max_h: m.bar_max_h,
    }
}

/// 平滑对称的频谱包络：中间最高、两端渐低（0.32~1.0）
fn wave_env(u: f32) -> f32 {
    0.32 + 0.68 * (std::f32::consts::PI * u).sin().powf(1.1)
}

/// 第 `i` 个波形点的高度（静音时收成圆点，最小高度 = 点径）。
/// - 录音中：由真实麦克风音量 `level` 驱动，叠加上固定包络和低幅相位波动
/// - 连接中/识别中/淡出：切换为柔和的循环粉彩呼吸波
fn wave_height(g: &WaveGeom, i: usize, level: f32, view: View, phase: f32) -> f32 {
    let u = i as f32 / (BAR_COUNT - 1) as f32;
    let env = wave_env(u);
    let h = match view {
        View::Recording { .. } => {
            let base_amp = (level * 1.25).clamp(0.05, 1.0);
            let wobble = 0.82 + 0.18 * (phase * 5.5 + i as f32 * 0.55).sin();
            g.max_h * base_amp * env * wobble
        }
        View::Connecting | View::Recognizing { .. } | View::Fading { .. } => {
            let env_wave = 0.50 + 0.50 * env;
            let travel = 0.5 + 0.5 * (i as f32 * 0.50 - phase * 3.0).sin();
            let amp = 0.18 + 0.42 * env_wave * travel;
            g.max_h * amp
        }
    };
    h.max(g.dot_d)
}

/// HUD 粉彩霓虹彩虹（主人指定）：粉 → 杏 → 薄荷 → 青 → 蓝紫 → 淡紫
const PASTEL_RAINBOW: [(u8, u8, u8); 6] = [
    (0xFF, 0x9E, 0xB5),
    (0xFF, 0xD3, 0x8C),
    (0xA8, 0xF0, 0xC2),
    (0x82, 0xE6, 0xFF),
    (0xB6, 0xB2, 0xFF),
    (0xE0, 0xA8, 0xFF),
];

/// 粉彩彩虹渐变：`t = 0` 粉，`t = 1` 淡紫，中间按相邻两色线性过渡。
fn pastel(t: f32) -> Color32 {
    let last = (PASTEL_RAINBOW.len() - 1) as f32;
    let t = t.clamp(0.0, 1.0) * last;
    let i = (t.floor() as usize).min(PASTEL_RAINBOW.len() - 2);
    let f = t - i as f32;
    let (a, b) = (PASTEL_RAINBOW[i], PASTEL_RAINBOW[i + 1]);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * f).round() as u8;
    Color32::from_rgb(mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

/// 颜色向白色提亮（计时数字的粉彩微调），保持原透明度。
fn brighten(c: Color32, amount: f32) -> Color32 {
    let k = amount.clamp(0.0, 1.0);
    if k <= 0.0 {
        return c;
    }
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    let mix = |x: u8| (x as f32 + (255.0 - x as f32) * k).round() as u8;
    Color32::from_rgba_unmultiplied(mix(r), mix(g), mix(b), a)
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

/// 格式化计时 mm:ss（最多显示到 99:59，保证时间容器固定 5 位宽度不抖动）
fn format_clock(secs: u64) -> String {
    let secs = secs.min(99 * 60 + 59);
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
                frozen_elapsed: None,
                last_elapsed: Duration::ZERO,
                saw_recognizing: false,
                saw_recording: false,
                last: None,
                fading: None,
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
        // 圆角窗口区域：物理像素尺寸随 DPI/档位变化，变了才重设。
        // 窗口外形就是胶囊本身（圆角 = 半高），窗口里没有胶囊以外的区域。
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
        // 2) 录音/连接中直接被取消（Esc）：快速淡出，不闪亮
        if st.saw_recording {
            st.saw_recording = false;
            st.fading = Some(Instant::now());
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
                st.frozen_elapsed = None;
                st.last_elapsed = Duration::ZERO;
                st.saw_recognizing = false;
                st.saw_recording = false;
                st.last = None;
                st.fading = None;
                (was_dragging, pos)
            };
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
        st.last = Some(res);
        drop(st);

        // 注意：这里固定不设置 with_mouse_passthrough —— 穿透状态由
        // `sync_window_style` 自己改 Win32 扩展样式维护（原因见那里）。
        // 识别中/淡出不需要任何鼠标交互，也一并设成穿透，避免挡住底下窗口的点击。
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
        self.sync_window_style(res.passthrough(), window_size[0], &m, ppp);
    }

    /// 视口回调：画胶囊、处理拖动。
    ///
    /// 视口注销前的收尾帧（`resolve()` 返回 `None`）绝不能什么都不画：空的窗口帧会被
    /// 清屏色铺满整个胶囊形状——浅色主题下清屏色是纯白，退出瞬间就会闪一下白块。
    /// 这时沿用上一帧 `last` 继续画；等主窗口下一次 `frame()`（最多 100ms）注销视口，
    /// 窗口自然销毁。
    fn paint(&self, ui: &mut egui::Ui) {
        let live = self.resolve();
        let closing = live.is_none();
        let res = match live {
            Some(res) => {
                self.ui.lock().unwrap_or_else(|e| e.into_inner()).last = Some(res);
                res
            }
            None => {
                let last = self.ui.lock().unwrap_or_else(|e| e.into_inner()).last;
                match last {
                    Some(last) => last,
                    None => {
                        // 理论上到不了这里（视口存在就说明画过）；保险起见铺满深色底，绝不露白
                        let (_, _, size, _) = self.config_parts();
                        let m = metrics(size);
                        let win = Rect::from_min_size(Pos2::ZERO, Vec2::new(m.w, m.h));
                        ui.painter()
                            .with_clip_rect(win)
                            .rect_filled(win.expand(2.0), CornerRadius::ZERO, BG_COLOR);
                        return;
                    }
                }
            }
        };
        let m = metrics(res.size);
        // 首个绘制帧窗口已经存在，立刻接管扩展样式与圆角区域
        self.sync_window_style(
            res.passthrough(),
            m.w,
            &m,
            ui.ctx().pixels_per_point().max(0.5),
        );
        let win_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(m.w, m.h));
        let painter = ui.painter().with_clip_rect(win_rect);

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

        // 画面只取决于尺寸、音量、相位、当前状态和淡出系数（见 `draw_pill`）
        draw_pill(&painter, &m, level, phase, res.view, res.fade);

        // —— 拖动（未锁定且非识别中/淡出时整条胶囊都能拖）——
        if !closing && !res.passthrough() {
            let pill = win_rect;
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
                        let new = clamp_position(
                            [old[0] + dx, old[1] + dy],
                            [m.w, m.h],
                            work,
                        );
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

        // 约 30fps 重绘：只在悬浮条存活期间（录音/识别/淡出）才有这个开销；
        // 收尾帧不主动请求重绘，等主窗口下一帧注销视口
        if !closing {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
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
}

impl Resolved {
    /// 识别中/淡出时鼠标穿透；录音/连接中未锁定时可拖动
    fn passthrough(&self) -> bool {
        self.locked
            || matches!(self.view, View::Recognizing { .. } | View::Fading { .. })
    }
}

/// 悬浮条当前要画的画面（由会话状态决定）
#[derive(Clone, Copy, Debug, PartialEq)]
enum View {
    /// 已按下、麦克风还没启动：00:00 + 柔和呼吸波
    Connecting,
    /// 录音中：真实音量驱动的粉彩波形 + 实时计时
    Recording { elapsed: Duration },
    /// 松手等识别结果：计时冻结 + 柔和呼吸波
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

/// 主背景深蓝黑（#070B1C）
const BG_COLOR: Color32 = Color32::from_rgb(0x07, 0x0B, 0x1C);

/// Hack 等宽数字的**墨迹中心**比行框中心高这么多（em）：
/// 在 16~17px 字号下约 0.5px，往下补一点让数字视觉垂直居中。
const MONO_INK_RISE_EM: f32 = 0.032;

/// Hack 等宽数字**右侧的空白**（侧边距，em）：实测 0.064~0.075。
/// 计时居中时扣掉它，才是按「看得见的笔画」居中。
const MONO_RSB_EM: f32 = 0.066;

/// 外边框粉彩彩虹渐变色标：(周长位置 0~1, R, G, B, 透明度)
/// 和波形/时间用同一套粉彩霓虹色带：左青蓝 → 上蓝紫/淡紫 → 右粉/杏 → 下薄荷 → 青。
const BORDER_STOPS: [(f32, u8, u8, u8, u8); 9] = [
    (0.00, 0x82, 0xE6, 0xFF, 255),
    (0.12, 0xB6, 0xB2, 0xFF, 250),
    (0.30, 0xE0, 0xA8, 0xFF, 255),
    (0.55, 0xE0, 0xA8, 0xFF, 250),
    (0.63, 0xFF, 0x9E, 0xB5, 230),
    (0.72, 0xFF, 0xD3, 0x8C, 225),
    (0.80, 0xFF, 0xD3, 0x8C, 220),
    (0.90, 0xA8, 0xF0, 0xC2, 230),
    (1.00, 0x82, 0xE6, 0xFF, 255),
];

/// 外边框在周长位置 `t` 处的颜色（未预乘 RGB + 原始透明度）。
fn border_color(t: f32) -> (u8, u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let mut i = 0;
    while i + 2 < BORDER_STOPS.len() && t > BORDER_STOPS[i + 1].0 {
        i += 1;
    }
    let (t0, r0, g0, b0, a0) = BORDER_STOPS[i];
    let (t1, r1, g1, b1, a1) = BORDER_STOPS[i + 1];
    let f = if t1 > t0 {
        ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * f).round() as u8;
    (mix(r0, r1), mix(g0, g1), mix(b0, b1), mix(a0, a1))
}

/// 外边框颜色（按比例缩放透明度）
fn border_rgba(t: f32, alpha_scale: f32) -> Color32 {
    let (r, g, b, a) = border_color(t);
    Color32::from_rgba_unmultiplied(
        r,
        g,
        b,
        (a as f32 * alpha_scale).clamp(0.0, 255.0).round() as u8,
    )
}

/// 用 egui 原生 Mesh 画一条带逐点颜色渐变的粗细线（支持闭合路径）。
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
    // 左上半圆：180° → 270°
    for i in 0..=arc_segs {
        let a = std::f32::consts::PI + std::f32::consts::FRAC_PI_2 * i as f32 / arc_segs as f32;
        pts.push(Pos2::new(cx_l + r * a.cos(), cy + r * a.sin()));
    }
    // 上直线：左圆顶 → 右圆顶
    for i in 1..=line_segs {
        let f = i as f32 / line_segs as f32;
        pts.push(Pos2::new(cx_l + (cx_r - cx_l) * f, cy - r));
    }
    // 右半圆：270° → 90°（经过最右端）
    for i in 1..=arc_segs {
        let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / arc_segs as f32;
        pts.push(Pos2::new(cx_r + r * a.cos(), cy + r * a.sin()));
    }
    // 下直线：右圆底 → 左圆底
    for i in 1..=line_segs {
        let f = i as f32 / line_segs as f32;
        pts.push(Pos2::new(cx_r + (cx_l - cx_r) * f, cy + r));
    }
    // 左下半圆：90° → 180°（不重复起点，闭合由 closed 路径处理）
    for i in 1..arc_segs {
        let a = std::f32::consts::FRAC_PI_2
            + std::f32::consts::FRAC_PI_2 * i as f32 / arc_segs as f32;
        pts.push(Pos2::new(cx_l + r * a.cos(), cy + r * a.sin()));
    }
    // 累计弧长 → 周长参数 t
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

/// 粉彩边框的线宽（逻辑像素）
fn border_stroke_w(m: &Metrics) -> f32 {
    (m.h * 0.030).clamp(1.6, 2.0)
}

/// 粉彩边框往胶囊内侧缩进的量：保证整条描边（含边缘半像素）都落在窗口圆角区域里，
/// 不会被 Win32 区域裁掉一半，也不会露出区域外的清屏底色。
fn border_inset(m: &Metrics) -> f32 {
    border_stroke_w(m) * 0.5 + 0.75
}

/// 画胶囊彩色边框：单层粉彩彩虹渐变细边框，整条画在胶囊内侧。
/// 不再画向外的光晕/柔光层，也不留顶部白色高光线——窗口之外没有任何边距可画。
fn draw_capsule_border(painter: &egui::Painter, capsule: Rect, m: &Metrics, phase: f32) {
    let stroke_w = border_stroke_w(m);
    let inset = border_inset(m);
    let rect = capsule.shrink(inset);
    // 采样点加密一点，曲线边缘更顺滑
    let outline = capsule_outline(rect, (m.radius - inset).max(0.0), 30, 14);
    let pulse = 0.90 + 0.10 * (phase * 2.2).sin();
    let pts: Vec<(Pos2, Color32)> = outline
        .iter()
        .map(|(p, t)| (*p, border_rgba(*t, (0.96 + 0.04 * pulse).min(1.0))))
        .collect();
    gradient_stroke(painter, &pts, stroke_w, true);
}

/// 中间粉彩音频波形：固定宽度容器内 13 个圆点/圆角短柱。
/// 位置与容器宽度写死，音量只改变每根的高度、大小、亮度，不推动右侧时间。
fn draw_wave(
    painter: &egui::Painter,
    m: &Metrics,
    l: &Layout,
    level: f32,
    phase: f32,
    view: View,
) {
    let g = wave_geom(m, l);
    let ppp = painter.pixels_per_point().max(0.5);
    let snap = |v: f32| (v * ppp).round() / ppp;
    let quiet = if matches!(view, View::Recording { .. }) {
        1.0 - (level / 0.12).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dim = 1.0 - 0.45 * quiet;
    for i in 0..BAR_COUNT {
        let u = i as f32 / (BAR_COUNT - 1) as f32;
        let h = wave_height(&g, i, level, view, phase);
        let cx = g.center_x + (i as f32 - (BAR_COUNT - 1) as f32 * 0.5) * g.pitch;
        // 尺寸吸附到物理像素：高分屏下圆点与圆角边缘更利落
        let w = snap(g.dot_d).max(2.0 / ppp);
        let hh = snap(h.max(g.dot_d)).max(w);
        let center = Pos2::new(snap(cx), snap(l.cy));
        let [r, gr, b, _] = pastel(u).to_srgba_unmultiplied();
        let radius_u8 = (w * 0.5).round().clamp(1.0, 255.0) as u8;

        // 发光只垫在底层、alpha 低、半径小，不盖住圆点本体
        let glow_rect = Rect::from_center_size(center, Vec2::new(w + 2.4, hh + 2.4));
        painter.rect_filled(
            glow_rect,
            CornerRadius::same(radius_u8.saturating_add(1)),
            Color32::from_rgba_unmultiplied(
                r,
                gr,
                b,
                (18.0 * dim).round().clamp(0.0, 255.0) as u8,
            ),
        );
        let core = Rect::from_center_size(center, Vec2::new(w, hh));
        painter.rect_filled(
            core,
            CornerRadius::same(radius_u8),
            Color32::from_rgba_unmultiplied(
                r,
                gr,
                b,
                (255.0 * dim).round().clamp(0.0, 255.0) as u8,
            ),
        );
    }
}

/// 时间文字的粉彩微渐变排版：数字明亮，冒号略降透明度；带 0.5px 字距。
fn timer_job(text: &str, font: &FontId, tracking: f32, alpha_scale: f32) -> LayoutJob {
    let n = text.chars().count();
    let mut job = LayoutJob::default();
    for (i, ch) in text.chars().enumerate() {
        let mut buf = [0u8; 4];
        let t = if n > 1 {
            i as f32 / (n - 1) as f32
        } else {
            0.5
        };
        let base = brighten(pastel(t), 0.14);
        let [r, g, b, _] = base.to_srgba_unmultiplied();
        let a = if ch == ':' { 0.68 } else { 1.0 } * alpha_scale;
        job.append(
            ch.encode_utf8(&mut buf),
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: Color32::from_rgba_unmultiplied(
                    r,
                    g,
                    b,
                    (255.0 * a).round().clamp(0.0, 255.0) as u8,
                ),
                extra_letter_spacing: tracking,
                ..Default::default()
            },
        );
    }
    job
}

/// 右侧定宽容器里的等宽时间数字：粉彩微渐变 + 像素对齐 + 半粗叠画（1 物理像素）。
/// 不给文字加模糊阴影，发光只在边框底层，避免糊字。
fn draw_timer(
    painter: &egui::Painter,
    m: &Metrics,
    center: Pos2,
    elapsed: Duration,
    quiet: f32,
) {
    let text = format_clock(elapsed.as_secs());
    let font = FontId::monospace(m.font);
    let alpha_scale = (1.0 - 0.38 * quiet).clamp(0.0, 1.0);
    let galley = painter.layout_job(timer_job(&text, &font, m.tracking, alpha_scale));
    let ppp = painter.pixels_per_point().max(0.5);
    let snap = |v: f32| (v * ppp).round() / ppp;
    // 半粗：向右叠 1 个物理像素（保持锐利，不用亚像素叠画）
    let bold_px = 1.0 / ppp;
    let ink_w = galley.size().x - m.font * MONO_RSB_EM + bold_px;
    let left = center.x - ink_w * 0.5;
    let top = center.y - galley.size().y * 0.5 + m.font * MONO_INK_RISE_EM;
    let pos = Pos2::new(snap(left), snap(top));
    painter.galley(pos, galley.clone(), Color32::WHITE);
    painter.galley(pos + Vec2::new(bold_px, 0.0), galley, Color32::WHITE);
}

/// 画整条悬浮条的画面。只依赖尺寸、音量、相位、当前画面和淡出系数，不碰窗口、配置与会话，
/// 所以摆位与配色可以单独验证。
fn draw_pill(painter: &egui::Painter, m: &Metrics, level: f32, phase: f32, view: View, fade: f32) {
    let l = layout(m);
    let capsule = l.capsule;

    // 深蓝黑胶囊主体：把整个窗口铺满并向外多画 2px，由 painter 的窗口裁剪切回，
    // 避免贴边抗锯齿像素和清屏底色（浅色主题下是白色）混出一条浅边。
    painter.rect_filled(capsule.expand(2.0), CornerRadius::ZERO, BG_COLOR);

    // 前景（边框/波形/时间）统一走一份淡出系数：Esc 取消时只淡内容、不淡底色。
    // 窗口实际并不透明（清屏底色就是主题底色），连底色一起降透明度会在浅色主题下
    // 越淡越白，看起来像闪了一下白光。
    let mut fg = painter.clone();
    fg.set_opacity(fade.clamp(0.0, 1.0));

    // 粉彩彩虹细边框（整条画在胶囊内侧）
    draw_capsule_border(&fg, capsule, m, phase);

    // 静音/音量过小：波形压暗、时间变淡（只调亮度和透明度，不改任何布局尺寸）
    let quiet = if matches!(view, View::Recording { .. }) {
        1.0 - (level / 0.12).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // 两个视觉元素：左侧粉彩波形（固定宽 80~84）+ 右侧粉彩时间（固定宽 52~54）
    draw_wave(&fg, m, &l, level, phase, view);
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
    fn size_presets_meet_hud_layout_ranges() {
        let s = metrics(OverlaySize::Small);
        let m = metrics(OverlaySize::Medium);
        let l = metrics(OverlaySize::Large);
        assert_eq!((s.w, s.h), (182.0, 40.0));
        assert_eq!((m.w, m.h), (185.0, 41.0));
        assert_eq!((l.w, l.h), (188.0, 42.0));
        for x in [s, m, l] {
            assert!((180.0..=190.0).contains(&x.w), "总宽要在 180~190 DIP");
            assert!((40.0..=42.0).contains(&x.h), "总高要在 40~42 DIP");
            assert_eq!(x.pad, 18.0, "左右内边距固定 18");
            assert_eq!(x.gap, 14.0, "波形与时间间距固定 14");
            assert!((80.0..=84.0).contains(&x.wave_w), "波形容器固定宽 80~84");
            assert!((50.0..=54.0).contains(&x.timer_w), "时间容器固定宽 50~54");
            assert!((16.0..=18.0).contains(&x.font), "计时字号 16~18");
            assert!((0.5..=1.0).contains(&x.tracking), "字距 0.5~1px");
            assert!((x.radius - x.h / 2.0).abs() < 1e-3, "全圆角 = 高度的一半");
            assert!(
                (x.w - (x.pad * 2.0 + x.wave_w + x.gap + x.timer_w)).abs() < 1e-3,
                "总宽必须等于各固定区域之和"
            );
            assert!(x.bar_max_h <= x.h - 14.0, "波形顶到最高时上下都有留白");
        }
        assert!(s.w < m.w && m.w < l.w);
        assert!(s.h < m.h && m.h < l.h);
        assert!(s.font < m.font && m.font < l.font);
        assert!(s.wave_w < m.wave_w && m.wave_w < l.wave_w);
        assert!(s.timer_w < m.timer_w && m.timer_w < l.timer_w);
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

    /// 彩色边框必须整条落在胶囊内侧：既不能被窗口圆角区域裁掉，也不能越出窗口
    #[test]
    fn border_stays_fully_inside_capsule() {
        for size in all_sizes() {
            let m = metrics(size);
            let w = border_stroke_w(&m);
            let inset = border_inset(&m);
            assert!(
                inset - w * 0.5 >= 0.5,
                "{size:?} 边框外沿离窗口边缘至少留 0.5px 余量"
            );
            assert!(
                inset + w * 0.5 < m.radius,
                "{size:?} 边框内沿不能越过半高圆角的圆心"
            );
            let capsule = layout(&m).capsule;
            let rect = capsule.shrink(inset);
            let outline = capsule_outline(rect, (m.radius - inset).max(0.0), 30, 14);
            let half = w * 0.5;
            for (p, _) in &outline {
                assert!(p.x - half >= capsule.left() - 1e-3, "{size:?} 边框越出左侧");
                assert!(p.x + half <= capsule.right() + 1e-3, "{size:?} 边框越出右侧");
                assert!(p.y - half >= capsule.top() - 1e-3, "{size:?} 边框越出上侧");
                assert!(p.y + half <= capsule.bottom() + 1e-3, "{size:?} 边框越出下侧");
            }
        }
    }

    /// 波形点：12~14 个、点径 3~4、间距 5~6、总宽不超过波形容器且严格居中
    #[test]
    fn wave_dots_are_evenly_spaced_inside_fixed_container() {
        for size in all_sizes() {
            let m = metrics(size);
            let l = layout(&m);
            let g = wave_geom(&m, &l);
            assert!((12..=14).contains(&BAR_COUNT));
            assert!((3.0..=4.0).contains(&g.dot_d));
            assert!((5.0..=6.0).contains(&g.pitch));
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
            assert!((g.pitch - DOT_PITCH).abs() < 1e-6);
        }
    }

    /// 波形高度：静音收成圆点、大声中心高两端低、识别中随时间柔和起伏
    #[test]
    fn wave_heights_follow_real_level_and_breathe_when_idle() {
        for size in all_sizes() {
            let m = metrics(size);
            let l = layout(&m);
            let g = wave_geom(&m, &l);
            let rec = View::Recording {
                elapsed: Duration::ZERO,
            };
            for i in 0..BAR_COUNT {
                let h = wave_height(&g, i, 0.0, rec, 0.0);
                assert!(
                    (h - g.dot_d).abs() < 1e-3,
                    "{size:?} 第 {i} 个点在静音时应收成圆点"
                );
            }
            let center = wave_height(&g, BAR_COUNT / 2, 1.0, rec, 0.0);
            let edge = wave_height(&g, 0, 1.0, rec, 0.0);
            assert!(center > edge, "大声时中间点要高于两端");
            assert!(center <= g.max_h + 1e-3, "音量最大也不能顶出上限");
            assert!(center >= g.dot_d && edge >= g.dot_d);

            let idle = View::Recognizing {
                elapsed: Duration::from_secs(1),
            };
            let a = wave_height(&g, 6, 0.0, idle, 0.0);
            let b = wave_height(&g, 6, 0.0, idle, 0.4);
            assert!(a >= g.dot_d && b >= g.dot_d);
            assert!((a - b).abs() > 1e-3, "识别中波形要随时间柔和起伏");
            for i in 0..BAR_COUNT {
                let h = wave_height(&g, i, 0.0, idle, 0.4);
                assert!(h >= g.dot_d && h <= g.max_h + 1e-3);
            }
        }
    }

    /// 粉彩彩虹：六个色标与主人指定的颜色完全一致
    #[test]
    fn pastel_hits_the_six_palette_stops() {
        let expected = [
            (0xFF, 0x9E, 0xB5),
            (0xFF, 0xD3, 0x8C),
            (0xA8, 0xF0, 0xC2),
            (0x82, 0xE6, 0xFF),
            (0xB6, 0xB2, 0xFF),
            (0xE0, 0xA8, 0xFF),
        ];
        for (i, (r, g, b)) in expected.iter().enumerate() {
            let t = i as f32 / (expected.len() - 1) as f32;
            assert_eq!(
                pastel(t),
                Color32::from_rgb(*r, *g, *b),
                "第 {i} 个粉彩色标"
            );
        }
        assert_eq!(pastel(-3.0), pastel(0.0), "越界要夹住");
        assert_eq!(pastel(7.0), pastel(1.0));
    }

    /// 时间文字：粉彩微渐变（非纯白）、冒号更透明、五位计时放得进固定宽容器
    #[test]
    fn timer_text_is_pastel_and_fits_fixed_container() {
        let job = timer_job("00:00", &FontId::monospace(16.0), 0.5, 1.0);
        let colors: Vec<Color32> = job.sections.iter().map(|s| s.format.color).collect();
        assert_eq!(colors.len(), 5);
        assert_ne!(
            colors[0].to_array()[..3],
            [255, 255, 255],
            "数字不能是纯白，要用粉彩微渐变"
        );
        assert!(
            colors[2].to_srgba_unmultiplied()[3] < colors[0].to_srgba_unmultiplied()[3],
            "冒号透明度应略低于数字"
        );
        assert!(job
            .sections
            .iter()
            .all(|s| (s.format.extra_letter_spacing - 0.5).abs() < 1e-6));

        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 100.0))),
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |_| {});
        for size in all_sizes() {
            let m = metrics(size);
            let font = FontId::monospace(m.font);
            let width = ctx.fonts_mut(|f| {
                f.layout_job(timer_job("00:00", &font, m.tracking, 1.0))
                    .size()
                    .x
            });
            assert!(
                width <= m.timer_w,
                "{size:?} 五位计时实测宽 {width:.2} 超出固定时间容器 {}",
                m.timer_w
            );
        }
    }

    /// 用真实字体量一遍：等宽数字/冒号同宽（tabular numbers）
    #[test]
    fn measured_monospace_digits_are_tabular() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 100.0))),
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |_| {});

        for size in all_sizes() {
            let m = metrics(size);
            let font = FontId::monospace(m.font);
            let (w0, w8, colon, text_w) = ctx.fonts_mut(|f| {
                (
                    f.glyph_width(&font, '0'),
                    f.glyph_width(&font, '8'),
                    f.glyph_width(&font, ':'),
                    f.layout_no_wrap("00:00".to_owned(), font.clone(), Color32::WHITE)
                        .size()
                        .x,
                )
            });
            assert!(w0 > 0.0, "等宽字体必须量得到");
            assert!((w0 - w8).abs() < 1e-3, "数字必须等宽（tabular）");
            assert!((w0 - colon).abs() < 1e-3, "等宽字体里冒号和数字一样宽");
            assert!(
                (text_w - 5.0 * w0).abs() < 0.6,
                "{size:?} 五位计时宽度应约等于 5 个步进（实际 {text_w}）"
            );
        }
    }

    /// 所有档位、所有状态、带/不带淡出都实际绘制一遍，不能 panic
    #[test]
    fn draw_pill_runs_for_every_size_view_and_fade() {
        let ctx = egui::Context::default();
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
                    draw_pill(painter, &m, 0.6, 1.3, view, 1.0);
                    draw_pill(painter, &m, 0.0, 1.3, view, 0.4);
                }
            }
        });
        assert!(!output.shapes.is_empty(), "应该画出胶囊、边框、波形与时间");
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

    /// 收尾帧（resolve 已返回 None、主窗口尚未注销视口的这段窗口期）不能画空画面：
    /// 空帧会被窗口清屏色（浅色主题下是纯白）铺满整个胶囊形状，退出瞬间闪白。
    #[test]
    fn closing_frame_never_leaves_blank_white_canvas() {
        let ctx = egui::Context::default();
        let shared = Arc::new(Shared::new(ctx.clone()));
        let cfg = Arc::new(Mutex::new(Config::default()));
        let bridge = OverlayBridge::new(shared.clone(), cfg);
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 100.0))),
            ..Default::default()
        };
        let has_dark_backdrop = |out: &egui::FullOutput| -> bool {
            out.shapes.iter().any(|cs| match &cs.shape {
                egui::Shape::Rect(r) => {
                    r.fill == BG_COLOR && r.rect.width() >= 180.0 && r.rect.height() >= 40.0
                }
                _ => false,
            })
        };

        // 第一帧：识别中，正常画出胶囊（paint 内部会记下最后一帧）
        shared.update(|s| {
            s.recognizing = true;
            s.started = Some(Instant::now());
        });
        let first = ctx.run_ui(input(), |ui| bridge.paint(ui));
        assert!(has_dark_backdrop(&first), "识别中应铺出深色胶囊底");

        // 第二帧：识别已结束（resolve 返回 None），但视口还没被主窗口注销：
        // 这一帧必须继续画上一帧，绝不能空画面露出清屏白
        shared.update(|s| s.recognizing = false);
        let closing = ctx.run_ui(input(), |ui| bridge.paint(ui));
        assert!(
            has_dark_backdrop(&closing),
            "收尾帧必须仍铺满深色胶囊底，不能是会被清屏白填满的空帧"
        );

        // 连上一帧都没有的极端情况（窗口刚建好就要求隐藏）：也要铺深色底兜底
        let bare = OverlayBridge::new(shared.clone(), Arc::new(Mutex::new(Config::default())));
        let empty = ctx.run_ui(input(), |ui| bare.paint(ui));
        assert!(has_dark_backdrop(&empty), "没有上一帧时也要铺深色底兜底");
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

        // 直接取消（recording=false，没经过 recognizing）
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
        assert!((y - (1040.0 - 54.0 - 72.0)).abs() < 0.01, "离任务栏上沿 72px");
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
        assert_eq!(format_clock(6000), "99:59", "最多显示到 99:59，保持 5 位宽度");
        assert_eq!(format_clock(u64::MAX), "99:59");
    }
}
