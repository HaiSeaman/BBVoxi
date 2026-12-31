//! 设置窗口。
//!
//! 设计基调「统一清爽紫调」：全界面只留一个主紫（浅色 #5B21B6）+ 中性灰 + 状态色
//! （成功/警告/危险），彩色只留在 Logo 与悬浮条；标题/行标题/选中页签/主按钮用真粗体
//! （微软雅黑粗体 + Segoe UI Bold，见 `BOLD_FAMILY`），不再用只会改颜色的 `.strong()`。
//! 顶部品牌栏 + 六页签分区 + 卡片行布局 + 底部固定操作条；所有颜色来自
//! `Palette`，支持「跟随系统 / 浅色 / 深色」三选一（见 `ThemeMode`）。

use crate::audio;
use crate::autostart;
use crate::backup;
use crate::clipboard_sync::{self, ClipboardSync, PeerConnectivity, SyncPhase, SyncSnapshot};
use crate::config::{
    canonical_qwen_smooth_level, canonical_qwen_vad_model, canonical_tencent_engine,
    qwen_model_is_4_streaming, qwen_model_is_message, qwen_model_supports_context,
    qwen_model_supports_smooth_tuning, qwen_model_supports_vad_and_dialect,
    url_is_qwen_public_host, valid_endpoint, CommonFeature, Config, DoubaoDelay, DoubleTapSpeed,
    OverlaySize, Provider, ThemeMode, ZhVariant, QWEN_CONTEXT_RECENT_MAX, QWEN_CONTEXT_RECENT_MIN,
    QWEN_MODELS, QWEN_SMOOTH_LEVEL_DEFAULT, QWEN_URL, QWEN_VAD_FAR, QWEN_VAD_NEAR,
    SOUND_VOLUME_MAX, TENCENT_ENGINE, WEBDAV_IMAGE_MAX_MB_MAX, WEBDAV_IMAGE_MAX_MB_MIN,
    WEBDAV_PULL_INTERVAL_MAX_SECS, WEBDAV_PULL_INTERVAL_MIN_SECS,
};
use crate::history;
use crate::hotkey::{self, Hotkey};
use crate::overlay;
use crate::perf::{self, PriceInput, TimeRange};
use crate::session::{Cmd, Shared, Snapshot};
use crate::tag_input::DictionaryTagInput;
use crate::update::{self, Release};
use crate::webdav::{CloudOp, WebdavPhase, WebdavService, WebdavSnapshot};
use eframe::egui;
use egui::{Color32, CornerRadius, Margin, RichText, Stroke};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// 应用图标（128×128 RGBA），用作窗口内的品牌标识
static ICON_WINDOW: &[u8] = include_bytes!("../assets/rgba128_window.bin");

/// 改键捕捉与界面心跳的容忍度：`logic()` 100ms 一帧，界面可见时 `ui()` 至多
/// 100ms 就被绘制一次，这里留 4 倍余量。超时即认定界面已不在（见
/// `SettingsApp::reap_capture_if_ui_gone`）。
const CAPTURE_IDLE_LIMIT: Duration = Duration::from_millis(400);

// —— 圆角令牌 ——
// 收敛为四档：大容器 12 / 常规控件 8 / 小元素 6 / 胶囊 16（高度一半）。
const R_CARD: u8 = 12;
const R_CTRL: u8 = 8;
const R_INNER: u8 = 6;

// —— 设计令牌 ——
//
// 「统一清爽紫调」：全界面只留一个主紫 + 中性灰 + 状态色（成功/警告/危险）。
// 浅色主题里 accent 与 primary 是同一个紫（#5B21B6）；深色主题里 primary 仍是同色相
// 的深紫（承载白字），accent 用同色相的亮紫（深底上的文字/焦点才读得清）。
// 彩色只留在 Logo 与悬浮条；状态浅底（ok_bg/warn_bg/danger_bg）与关闭态开关轨道
// （toggle_off）显式定义，避免冷底混暖色发灰、也保证禁用态/非文本控件对比度达标。
struct Palette {
    bg: Color32,
    card: Color32,
    field: Color32,
    border: Color32,
    text: Color32,
    muted: Color32,
    /// 主强调色：选中态、焦点、悬停叠加、滑块进度
    accent: Color32,
    /// 主色：主按钮与开启态开关轨道（白字底）
    primary: Color32,
    ok: Color32,
    ok_bg: Color32,
    warn: Color32,
    warn_bg: Color32,
    danger: Color32,
    danger_bg: Color32,
    /// 开关关闭态轨道色（浅色与白圆点 ≥ 3:1，深色不抢开启态主色风头）
    toggle_off: Color32,
}

fn palette_ctx_id() -> egui::Id {
    egui::Id::new("bbvoxi_theme_palette_mode")
}

/// 取当前上下文主题对应的标题栏 `(bg_rgb, text_rgb)`，供 Windows 11 原生标题栏配色。
pub fn titlebar_colors_for_ctx(ctx: &egui::Context, dark: bool) -> ([u8; 3], [u8; 3]) {
    let p = Palette::for_ctx(ctx, dark);
    let [br, bg, bb, _] = p.bg.to_array();
    let [tr, tg, tb, _] = p.text.to_array();
    ([br, bg, bb], [tr, tg, tb])
}

impl Palette {
    fn semantic_bg(&self, color: Color32) -> Option<Color32> {
        if color == self.ok {
            Some(self.ok_bg)
        } else if color == self.warn {
            Some(self.warn_bg)
        } else if color == self.danger {
            Some(self.danger_bg)
        } else {
            None
        }
    }

    fn of(dark: bool) -> Self {
        Self::for_mode(if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        })
    }

    /// 从上下文取出当前主题对应的整套色板；跟随系统按当前明暗模式走浅紫/深紫。
    fn for_ctx(ctx: &egui::Context, dark: bool) -> Self {
        let stored = ctx.data(|d| d.get_temp::<ThemeMode>(palette_ctx_id()));
        match stored {
            Some(ThemeMode::System) | None => Self::of(dark),
            Some(mode) => Self::for_mode(mode),
        }
    }

    fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            // 经典浅紫（跟随系统在浅色模式下也用这套）
            ThemeMode::System | ThemeMode::Light => Self {
                bg: Color32::from_rgb(0xF5, 0xF4, 0xFA),
                card: Color32::WHITE,
                field: Color32::from_rgb(0xEF, 0xED, 0xF7),
                border: Color32::from_rgb(0xCB, 0xC4, 0xDF),
                text: Color32::from_rgb(0x19, 0x16, 0x2B),
                muted: Color32::from_rgb(0x5E, 0x59, 0x75),
                accent: Color32::from_rgb(0x5B, 0x21, 0xB6),
                primary: Color32::from_rgb(0x5B, 0x21, 0xB6),
                ok: Color32::from_rgb(0x0B, 0x6E, 0x41),
                ok_bg: Color32::from_rgb(0xE4, 0xF5, 0xEC),
                warn: Color32::from_rgb(0x8F, 0x4A, 0x00),
                warn_bg: Color32::from_rgb(0xFD, 0xF2, 0xDE),
                danger: Color32::from_rgb(0xB0, 0x20, 0x3E),
                danger_bg: Color32::from_rgb(0xFC, 0xEA, 0xEF),
                toggle_off: Color32::from_rgb(0x92, 0x8C, 0xA8),
            },
            ThemeMode::Dark => Self {
                bg: Color32::from_rgb(0x11, 0x10, 0x18),
                card: Color32::from_rgb(0x1B, 0x19, 0x26),
                field: Color32::from_rgb(0x25, 0x22, 0x36),
                border: Color32::from_rgb(0x41, 0x3B, 0x58),
                text: Color32::from_rgb(0xF3, 0xF1, 0xFA),
                muted: Color32::from_rgb(0xAB, 0xA6, 0xC2),
                accent: Color32::from_rgb(0xA7, 0x8B, 0xFA),
                primary: Color32::from_rgb(0x73, 0x4A, 0xE8),
                ok: Color32::from_rgb(0x4F, 0xE3, 0xA1),
                ok_bg: Color32::from_rgb(0x18, 0x33, 0x28),
                warn: Color32::from_rgb(0xFF, 0xC4, 0x6B),
                warn_bg: Color32::from_rgb(0x35, 0x2A, 0x18),
                danger: Color32::from_rgb(0xFF, 0x8A, 0x94),
                danger_bg: Color32::from_rgb(0x38, 0x20, 0x26),
                toggle_off: Color32::from_rgb(0x5A, 0x54, 0x72),
            },
            // 雾蓝护眼浅色：card > bg > field 保持输入框凹槽层次，禁用文字对比度 ≥ 4.5
            ThemeMode::LightBlue => Self {
                bg: Color32::from_rgb(0xED, 0xF3, 0xF9),
                card: Color32::from_rgb(0xFB, 0xFD, 0xFF),
                field: Color32::from_rgb(0xE3, 0xED, 0xF6),
                border: Color32::from_rgb(0xB1, 0xC7, 0xDA),
                text: Color32::from_rgb(0x10, 0x21, 0x30),
                muted: Color32::from_rgb(0x49, 0x60, 0x73),
                accent: Color32::from_rgb(0x1E, 0x5B, 0x88),
                primary: Color32::from_rgb(0x28, 0x68, 0x96),
                ok: Color32::from_rgb(0x14, 0x6B, 0x49),
                ok_bg: Color32::from_rgb(0xE1, 0xF3, 0xEB),
                warn: Color32::from_rgb(0x8F, 0x4E, 0x00),
                warn_bg: Color32::from_rgb(0xFB, 0xF0, 0xDC),
                danger: Color32::from_rgb(0xAD, 0x1E, 0x38),
                danger_bg: Color32::from_rgb(0xFC, 0xE9, 0xEC),
                toggle_off: Color32::from_rgb(0x78, 0x94, 0xAA),
            },
            // 燕麦米白暖色：主色加深至咖啡棕，与警告琥珀色拉开明显色差（ΔE ≥ 30）
            ThemeMode::Beige => Self {
                bg: Color32::from_rgb(0xF3, 0xEF, 0xE7),
                card: Color32::from_rgb(0xFD, 0xFB, 0xF7),
                field: Color32::from_rgb(0xEA, 0xE3, 0xD7),
                border: Color32::from_rgb(0xCB, 0xBC, 0xA5),
                text: Color32::from_rgb(0x21, 0x19, 0x12),
                muted: Color32::from_rgb(0x5E, 0x51, 0x43),
                accent: Color32::from_rgb(0x66, 0x40, 0x28),
                primary: Color32::from_rgb(0x6E, 0x46, 0x2D),
                ok: Color32::from_rgb(0x22, 0x66, 0x3D),
                ok_bg: Color32::from_rgb(0xE4, 0xF2, 0xE8),
                warn: Color32::from_rgb(0x91, 0x54, 0x00),
                warn_bg: Color32::from_rgb(0xFC, 0xF1, 0xD9),
                danger: Color32::from_rgb(0xA6, 0x23, 0x1F),
                danger_bg: Color32::from_rgb(0xFA, 0xE8, 0xE6),
                toggle_off: Color32::from_rgb(0x9B, 0x8C, 0x78),
            },
            // 鼠尾草浅绿护眼：主色改用青松蓝绿，彻底避免与成功绿撞色（ΔE ≥ 44）
            ThemeMode::LightGreen => Self {
                bg: Color32::from_rgb(0xEC, 0xF4, 0xEF),
                card: Color32::from_rgb(0xFA, 0xFD, 0xFB),
                field: Color32::from_rgb(0xE1, 0xEC, 0xE5),
                border: Color32::from_rgb(0xAD, 0xC7, 0xB7),
                text: Color32::from_rgb(0x11, 0x26, 0x1A),
                muted: Color32::from_rgb(0x45, 0x5E, 0x50),
                accent: Color32::from_rgb(0x1A, 0x5C, 0x6B),
                primary: Color32::from_rgb(0x1F, 0x6A, 0x78),
                ok: Color32::from_rgb(0x18, 0x6E, 0x34),
                ok_bg: Color32::from_rgb(0xE1, 0xF3, 0xE6),
                warn: Color32::from_rgb(0x8A, 0x52, 0x00),
                warn_bg: Color32::from_rgb(0xFB, 0xF0, 0xD9),
                danger: Color32::from_rgb(0xAF, 0x20, 0x3B),
                danger_bg: Color32::from_rgb(0xFC, 0xE9, 0xEC),
                toggle_off: Color32::from_rgb(0x7B, 0x9B, 0x8A),
            },
        }
    }
}

// —— 对比度：WCAG 2.x 相对亮度公式 ——
//
// 为什么值得专门摆在这里：以前那条对比度单测只比较 R 通道差值，实测出来的
// 2.88、3.37 一个都抓不到（报告里点名的"假安全网"）。界面配色是不是能看清，
// 只能靠这条公式说了算。

/// sRGB 分量 → 线性值（WCAG 2.x 的定义，不是简单的平方）
#[cfg(test)]
fn linearize(c: u8) -> f64 {
    let c = c as f64 / 255.0;
    if c <= 0.03928 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG 相对亮度
#[cfg(test)]
fn relative_luminance(color: Color32) -> f64 {
    let [r, g, b, _] = color.to_array();
    0.2126 * linearize(r) + 0.7152 * linearize(g) + 0.0722 * linearize(b)
}

/// WCAG 对比度（1.0 ~ 21.0）。正文门槛 4.5:1，大字（18pt 粗体或 24px）3.0:1。
#[cfg(test)]
fn contrast_ratio(a: Color32, b: Color32) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// 半透明色叠在底色上之后的实际颜色。
///
/// egui 画半透明色就是"前景 × 透明度 + 底色 × (1 − 透明度)"，
/// 所以"胶囊上那行字到底能不能看清"必须按叠完之后的底色来算。
fn blend_over(bg: Color32, fg: Color32, alpha: f32) -> Color32 {
    let [fr, fg_, fb, _] = fg.to_array();
    let [br, bg_, bb, _] = bg.to_array();
    let mix = |f: u8, b: u8| (f as f32 * alpha + b as f32 * (1.0 - alpha)).round() as u8;
    Color32::from_rgb(mix(fr, br), mix(fg_, bg_), mix(fb, bb))
}

/// 状态胶囊 / 选中项底色：状态色 × 透明度叠在卡片上（透明度见 `PILL_ALPHA`）
fn tint_over(card: Color32, color: Color32) -> Color32 {
    blend_over(card, color, PILL_ALPHA)
}

/// 状态胶囊 / 选中项底色的透明度。
///
/// **不能随手加大**：底色越深，上面那行 12px 的字对比度越低。报告建议"14% → 25%"
/// 是想让胶囊更显眼，但按 WCAG 公式实测，25% 会把字压到 4.5:1 以下 ——
/// 所以这里反而收到 0.12，改用"加深状态色"把可读性补回来（浅色主题的
/// ok/warn/danger 就是为此调深的，实测字与底 5.2:1 以上）。
const PILL_ALPHA: f32 = 0.12;

/// 被禁用控件的整体透明度（egui 默认 0.5）。
///
/// egui 的禁用是"整个控件乘一个透明度"画的：0.5 时浅色主题下正文会被压到 3.37:1，
/// 报告实测"自动添加标点""口语顺滑"被禁用时几乎看不见（1.99）。0.65 既还看得出
/// "这是灰的"，又保证字仍然读得清（实测 5.5:1）。
const DISABLED_ALPHA: f32 = 0.65;

/// 粗体字族名：main.rs 的 `setup_cjk_font` 里注册真实粗体（微软雅黑粗体 + Segoe UI Bold）。
///
/// egui 的 `.strong()` 只会把文字颜色改深，**不会让字变粗**；标题、行标题、选中页签、
/// 主按钮统一用这个字族显式绘字，才有真正的粗细层次。
pub const BOLD_FAMILY: &str = "bold";

/// 粗体字体（指定字号），配合 `RichText::font(bold_font(..))` 或 `painter.text` 使用
pub fn bold_font(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name(BOLD_FAMILY.into()))
}

/// `ctx.data` 里记录「粗体字族已注册」的键。
///
/// 不能直接问 `ctx.fonts(...)` 里有没有 bold 字族：首帧前访问会 panic
/// （egui 的字体表要等第一次 run 才建好），所以用这个标记自己记账。
fn bold_installed_id() -> egui::Id {
    egui::Id::new("bbvoxi_bold_family_installed")
}

/// main.rs 的 `setup_cjk_font` 注册完真实粗体字体后调用，告诉 `ensure_bold_family`
/// 不用再装兜底字体（否则会把已经加载好的微软雅黑/Segoe UI 换回默认字体）。
pub fn mark_bold_family_installed(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(bold_installed_id(), true));
}

/// 没走过 main 字体加载的上下文（单元测试直接用默认字体）也要能画粗体文字：
/// 给「bold」字族挂一份与常规字体同源的兜底，正常启动时已注册过真实粗体，这里不会动。
fn ensure_bold_family(ctx: &egui::Context) {
    if ctx.data(|d| d.get_temp::<bool>(bold_installed_id()).unwrap_or(false)) {
        return;
    }
    let mut fonts = egui::FontDefinitions::default();
    let fallback = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    fonts
        .families
        .insert(egui::FontFamily::Name(BOLD_FAMILY.into()), fallback);
    ctx.set_fonts(fonts);
    mark_bold_family_installed(ctx);
}

/// 全局控件风格（圆角、内边距、交互高度、字号档位、滚动条样式）
pub fn setup_style(ctx: &egui::Context) {
    ensure_bold_family(ctx);
    // egui 0.35：没有 set_style，按主题统一改
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
        style.spacing.interact_size.y = 30.0;
        for w in [
            &mut style.visuals.widgets.inactive,
            &mut style.visuals.widgets.hovered,
            &mut style.visuals.widgets.active,
            &mut style.visuals.widgets.open,
        ] {
            w.corner_radius = CornerRadius::same(R_CTRL);
        }
        // 字号统一用整数档位：弹窗标题 19 粗体 / 正文与按钮 13 / 辅助说明 12。
        style.text_styles = [
            (egui::TextStyle::Heading, bold_font(19.0)),
            (egui::TextStyle::Body, egui::FontId::proportional(13.0)),
            (egui::TextStyle::Button, egui::FontId::proportional(13.0)),
            (egui::TextStyle::Small, egui::FontId::proportional(12.0)),
            (egui::TextStyle::Monospace, egui::FontId::monospace(13.0)),
        ]
        .into();
        // 细圆角滚动条：平时淡、悬停加深拖动更明显，不再把滚动条藏起来让人以为页面到底了。
        // 用 thin() 的 6px 占位 + 浮动细条，颜色取正文色（foreground_color）再乘透明度。
        let mut scroll = egui::style::ScrollStyle::thin();
        scroll.dormant_handle_opacity = 0.30;
        scroll.active_handle_opacity = 0.45;
        scroll.interact_handle_opacity = 0.70;
        scroll.dormant_background_opacity = 0.0;
        scroll.active_background_opacity = 0.0;
        scroll.interact_background_opacity = 0.0;
        scroll.foreground_color = true;
        style.spacing.scroll = scroll;
        // 状态切换做一点点过渡（egui 自带的动画开关）：卡片出现、按钮变色不再硬切。
        // 0.12 秒：够看出"过渡"，又不会让点击显得迟钝。
        style.animation_time = 0.12;
    });
}

/// 每帧把主题色灌进控件视觉（支持系统深浅色切换）
fn apply_widget_style(ui: &mut egui::Ui, p: &Palette) {
    let v = ui.visuals_mut();
    v.panel_fill = p.bg;
    v.window_fill = p.bg;
    v.extreme_bg_color = p.field;
    v.selection.bg_fill = p.accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.disabled_alpha = DISABLED_ALPHA;

    // 没显式取色的文字（复选框标签、键帽、说明……）走这一项。egui 默认是 gray(140)：
    // 深色主题下它比 muted 还淡（正文层级颠倒），浅色主题下被禁用时几乎看不见。
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);

    // 三个交互态的**文字色（也是复选框勾的颜色）必须一致**：egui 直接按状态取色，
    // 以前 inactive = muted、hovered/active = text，于是鼠标一划过去文字就从灰变黑
    // （复选框尤其明显）。悬停反馈交给 bg_stroke / bg_fill 表达，不靠文字颜色跳变。
    apply_soft_visuals(v, p, p.field, p.border, p.text);
}

/// 把「软按钮」的三态灌进给定 visuals：常态 = `idle_fill` + `idle_border`，
/// 悬停 = 在常态上叠 12% accent，按下 = 叠 22% accent，边框随之加深为 accent 系。
/// 显式写进 scope 是为了让弹窗里的按钮也吃到同一套配色（弹窗走的是另一套 Ui 视觉）。
fn apply_soft_visuals(
    v: &mut egui::Visuals,
    p: &Palette,
    idle_fill: Color32,
    idle_border: Color32,
    idle_fg: Color32,
) {
    let hover_fill = blend_over(idle_fill, p.accent, 0.12);
    let active_fill = blend_over(idle_fill, p.accent, 0.22);
    v.widgets.inactive.weak_bg_fill = idle_fill;
    v.widgets.inactive.bg_fill = idle_fill;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, idle_border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, idle_fg);
    v.widgets.hovered.weak_bg_fill = hover_fill;
    v.widgets.hovered.bg_fill = hover_fill;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, blend_over(idle_border, p.accent, 0.55));
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, idle_fg);
    v.widgets.active.weak_bg_fill = active_fill;
    v.widgets.active.bg_fill = active_fill;
    v.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    v.widgets.active.fg_stroke = Stroke::new(1.0, idle_fg);
}

/// 一条状态消息（底部操作条上方那行小字）。
///
/// 带时间戳是为了让它**到点自己退场**：旧版只写不清，一条「已保存」会永远挂在
/// 界面上，还把卡片越顶越高（报告第 3 条）。新消息直接顶掉旧消息 —— 不做队列，
/// 主人只关心"最后发生了什么"。
#[derive(Clone)]
struct Status {
    ok: bool,
    text: String,
    shown_at: Instant,
}

/// 状态消息显示多久：够看清一句话，又不至于永远占着那一行
const STATUS_TTL: Duration = Duration::from_secs(10);

/// 「检查更新」按钮点下去之后走到哪一步了。
///
/// 为什么要有这个状态机：查版本和下载都要联网，**绝不能卡在界面线程上**，
/// 所以放在后台线程里跑，界面按这个状态显示"正在检查 / 正在下载 42% / 装好了"。
#[derive(Debug, Clone, PartialEq, Eq)]
enum UpdateState {
    /// 什么都没做
    Idle,
    /// 正在问 GitHub 有没有新版本
    Checking,
    /// 查到新版本，**等主人点确认**才下载（主人选的"先问一句再装"）
    Found(Box<Release>),
    /// 正在下载
    Downloading {
        version: String,
        done: u64,
        total: u64,
    },
    /// 已经装好，重启才生效
    Installed { version: String },
    /// 正在起新版本（起完由 `main` 收尾退出）；保留版本号，退出被拦下时恢复「已装好」弹窗
    Restarting { version: String },
    /// 哪一步失败了（大白话原因）
    Failed(String),
}

/// 后台线程往界面回的消息
enum UpdateMsg {
    Found(Box<Release>),
    UpToDate(String),
    Progress(u64, u64),
    Installed(String),
    /// 新版本进程已经起来了，可以退出本进程了（便携版后台线程回传）
    RestartOk,
    Failed(String),
}

/// 这条状态消息还该显示吗（纯函数，边界钉在单测里）
fn status_is_fresh(shown_at: Instant, now: Instant) -> bool {
    now.duration_since(shown_at) < STATUS_TTL
}

/// 状态胶囊该显示什么（纯函数，便于单测钉住"什么才算需要提醒"）。
///
/// 关键：**"照例留了一份到剪贴板"不是异常**。「识别结果总留一份到剪贴板」默认开着，
/// 每次识别成功都会留 —— 那不是提醒，不该常亮警告色（托盘也不会因此报警）。
/// 只有 `notice`（这次没能自动输入、结果改走剪贴板）才是"请看一眼"。
///
/// 优先级（从高到低）：录音中/识别中/出错了（实时状态）→ 改键中 → 未配置 →
/// **未保存** → 有提示 → 就绪。未保存必须压过「有提示」：提示可能一直挂着直到下次
/// 录音，若让提示盖住，主人改了设置却看不到"未保存"。颜色用警告黄而不是红色——
/// 红色已被「录音中/出错了」占用，未保存只是提醒、不是故障。
fn pill_state(
    snap: &Snapshot,
    capturing: bool,
    credentials_ready: bool,
    unsaved: bool,
    p: &Palette,
) -> (Color32, &'static str) {
    if snap.recording {
        (p.danger, "录音中")
    } else if snap.plugin_processing {
        // 通用文案：主程序不知道具体业务插件在做什么，绝不能写死「翻译中」
        (p.warn, "插件处理中")
    } else if snap.recognizing {
        (p.warn, "识别中")
    } else if snap.error.is_some() {
        (p.danger, "出错了")
    } else if capturing {
        // 与「录音中」一字之差完全分不清，改成明确指向快捷键
        (p.warn, "改键中")
    } else if !credentials_ready {
        (p.warn, "未配置")
    } else if unsaved {
        // 有改动还没保存：黄色「未保存」顶掉绿色「就绪」
        (p.warn, "未保存")
    } else if snap.notice.is_some() {
        (p.warn, "有提示")
    } else {
        (p.ok, "就绪")
    }
}

/// 设置窗口的六个页签（v1.10.0 新增「插件管理」，位于「性能统计」与「系统设置」之间；
/// 系统设置仍固定排在最右侧）。
///
/// 为什么用顶部页签而不是侧边栏：设置的分组较多，
/// 窄窗口（580px）里侧边栏要吃掉三分之一宽度；顶部页签让每个分组
/// 独占一屏，改一个开关不用再从一堆 API Key 里翻山越岭。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Tab {
    /// 服务商与凭据（一次性配置，配好就不动）
    Service,
    /// 识别行为开关（日常最常调的一页）
    Options,
    /// 三家共用的应用设置：悬浮条 / 快捷键 / 麦克风 / 提示音 / 开机自启 / 界面主题
    General,
    /// XIME 设备互联：P2P 配对（局域网）与 WebDAV 云端同步（跨网络），默认关闭
    P2P,
    /// v1.9.0 性能统计：服务商模型使用时长与费用估算、识别性能、麦克风状态与最近失败
    Perf,
    /// v1.10.0 插件管理：本地插件列表、启用/禁用、权限、安装/卸载/更新、错误与配置目录
    Plugins,
}

impl Tab {
    /// 页签顺序：系统设置固定排在最右侧（主人要求的排序）
    const ALL: [Tab; 6] = [
        Tab::Service,
        Tab::Options,
        Tab::P2P,
        Tab::Perf,
        Tab::Plugins,
        Tab::General,
    ];
    fn label(self) -> &'static str {
        match self {
            Tab::Service => "语音服务",
            Tab::Options => "识别选项",
            Tab::General => "系统设置",
            Tab::P2P => "设备互联",
            Tab::Perf => "性能统计",
            Tab::Plugins => "插件管理",
        }
    }

    /// 鼠标停在页签上时的一句说明（不需要开口就能知道这页放什么）
    fn hint(self) -> &'static str {
        match self {
            Tab::Service => "服务商、凭据与个人词典",
            Tab::Options => "共用识别开关与当前服务商的专属设置",
            Tab::General => "录音悬浮条、快捷键、麦克风、提示音、开机自启、界面主题",
            Tab::P2P => "与手机 XIME 局域网配对，或通过 WebDAV 云端同步文字与图片（默认关闭）",
            Tab::Perf => "服务商模型使用时长与费用估算、识别性能、麦克风状态与最近一次识别失败",
            Tab::Plugins => "本地插件：启用/禁用、权限授权、安装/更新/卸载与运行状态",
        }
    }
}

/// 快捷键录制模式：普通语音快捷键 / 插件语音快捷键 / 持久输入开始 / 持久输入暂停。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CaptureKind {
    #[default]
    Normal,
    PluginVoice,
    PersistentStart,
    PersistentStop,
}

impl CaptureKind {
    fn is_persistent(self) -> bool {
        matches!(self, Self::PersistentStart | Self::PersistentStop)
    }
}

/// 持久输入要录制的目标：开始手势或暂停手势。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PersistentTarget {
    Start,
    Stop,
}

/// 持久输入手势录制的纯状态机（可单测）：
/// 同时识别「快速连按两下同一个修饰键」和「按住组合键（可含 Win）」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct GestureCaptureState {
    /// 当前按住的修饰键
    mods_down: hotkey::Mods,
    /// 本次按下期间累积按过的修饰键（用于组合键结算）
    combo_mods: hotkey::Mods,
    /// 本次按下期间按过的主键
    main_vk: Option<u32>,
    /// 主键当前是否还按着
    main_down: bool,
    /// 正在计时的修饰键（0 = 无；1 = Ctrl，2 = Alt，3 = Shift）
    tap_key: u8,
    tap_down_at: u64,
    tap_clean: bool,
    /// 上一次干净单击的修饰键编码与松开时刻
    candidate_kind: u8,
    candidate_at: u64,
    /// 已经产出候选（后续事件不再处理）
    done: bool,
    /// 录制提示：0 = 无，1 = 单修饰键超时，2 = Win 不支持单独双击，3 = 普通键不能单独用
    hint_code: u8,
}

/// 性能统计页两张统计卡片各自的「全部清除」目标：
/// 点哪张卡片的按钮就只清哪张卡片的数据，另一个不受影响。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PerfClearKind {
    /// 「服务商使用时长与费用估算」：模型使用时长、单价、累计识别条数/字数
    Usage,
    /// 「语音识别性能」：成功/失败次数、响应时间、分服务商性能、最近一次失败记录
    Performance,
}

/// 把配置里的主题选择灌进 egui：记下具体主题模式供 `Palette::for_ctx` 取整套色板，
/// 同时告诉 egui 用浅色还是深色视觉（三款护眼主题都属于浅色模式，深色标题栏逻辑也据此工作）。
pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    ctx.data_mut(|d| d.insert_temp(palette_ctx_id(), mode));
    let pref = match mode {
        ThemeMode::System => egui::ThemePreference::System,
        ThemeMode::Light | ThemeMode::LightBlue | ThemeMode::Beige | ThemeMode::LightGreen => {
            egui::ThemePreference::Light
        }
        ThemeMode::Dark => egui::ThemePreference::Dark,
    };
    ctx.set_theme(pref);
}

pub struct SettingsApp {
    edit: Config,
    /// 上一次保存（或刚加载）时的那份配置，见 `has_unsaved_changes`
    saved: Config,
    shared_cfg: Arc<Mutex<Config>>,
    shared: Arc<Shared>,
    cmd_tx: UnboundedSender<Cmd>,
    paused: Arc<AtomicBool>,
    /// 当前以明文显示的那一个密钥字段 id（其余密钥一律遮挡）。
    /// 按字段分开后，切服务商不会把新服务商的密钥直接亮出来，腾讯的 SecretID/SecretKey
    /// 也能各自点各自的「显示」。
    shown_key: Option<String>,
    status: Option<Status>,
    /// 关窗确认对话框开着吗（点 ✕ 时若有没保存的改动就打开）
    confirm_close: bool,
    /// 「清空历史记录」确认框开着吗（防止误点一下就把几百条记录删光）
    history_clear_confirm: bool,
    /// 关窗确认里选了"关"：窗口显隐由 `main` 统一执行（只有一处管，状态才不会走偏）
    hide_requested: bool,
    autostart: bool,
    applied_autostart: bool,
    capturing: bool,
    hotkey_error: Option<String>,
    /// 快捷键录制模式：普通语音快捷键 / 插件语音快捷键（同一次只录一种）
    capture_kind: CaptureKind,
    /// 插件语音快捷键录到的候选组合（等待确认保存；`None` = 当前没在确认）
    plugin_hotkey_candidate: Option<Hotkey>,
    /// 插件语音快捷键录制/确认/保存的提示或错误
    plugin_hotkey_error: Option<String>,
    /// 持久输入手势录到的候选（等待确认保存）
    persistent_candidate: Option<(PersistentTarget, hotkey::Gesture)>,
    /// 持久输入设置/录制的错误提示
    persistent_error: Option<String>,
    /// 持久输入手势录制状态机（按事件时间顺序喂入）
    gesture_capture_state: GestureCaptureState,
    /// 录制中的提示（单键超时 / Win 不支持等）
    gesture_capture_hint: Option<String>,
    /// 插件页当前展开「详情」的插件 ID（`None` = 都在列表态）
    plugin_detail_id: Option<String>,
    /// 当前停在哪个页签（默认语音服务：首次运行最要紧的事就是填凭据）
    tab: Tab,
    /// 捕捉过程中记下的「当前凑齐的修饰键」。
    ///
    /// 为什么需要它：像 Ctrl+Win 这种**纯修饰键组合**没有主键可听，而 egui 只为
    /// 非修饰键产生按键事件（Ctrl / Win 自己按下去，egui 那边什么都没有）。
    /// 所以只能一边读钩子的修饰键状态一边等 —— 等主人把手指全部松开，
    /// 那一刻记下的才是完整组合（见 `capture_step`）。
    pending_mods: Option<hotkey::Mods>,
    /// 上一次 `ui()` 被绘制的时刻。改键捕捉的生命周期靠它兜底，见
    /// `reap_capture_if_ui_gone`。
    painted_at: Instant,
    /// 通用页「麦克风」下拉栏的候选（本机所有能录音的设备）。
    ///
    /// 每次打开设置窗时由 `main::show_settings` 重新列一遍（拔插设备后靠「刷新」按钮），
    /// 不是每帧都去枚举 —— 枚举要问系统要数据，而下拉栏只有「通用」页那一处用得到。
    mics: Vec<audio::MicDevice>,
    /// 列麦克风失败的原因（枚举挂了才有值，界面上如实显示出来）
    mics_error: Option<String>,
    /// 自动更新走到哪一步了（见 `UpdateState`）
    update: UpdateState,
    /// 当前程序是便携版还是安装版（启动时按安装目录的 `BBVoxi.install` 标记识别一次）
    release_kind: update::ReleaseKind,
    /// 后台线程回消息的通道（查版本/下载都在后台跑，界面不卡）
    update_rx: Option<std::sync::mpsc::Receiver<UpdateMsg>>,
    /// 主人点了「立刻重启」：交给 `main` 统一执行退出（先收托盘再退，见 main 的退出路径）
    restart_requested: bool,
    /// 「更新已装好」弹窗里点了「立刻重启」却被拦下的原因（正在录音 / 有未保存改动）。
    /// 必须显示在弹窗**里面**：只写进底部状态条的话会被弹窗的遮罩盖住，主人以为按钮没反应。
    restart_block: Option<String>,
    /// 敏感词标签输入框的内部状态（Vec<String> 标签 + 正在输入的文字）。
    /// 配置里仍以英文逗号拼接的字符串保存；改动时同步写回 `edit.options.sensitive_words`。
    sensitive_words_input: DictionaryTagInput,
    /// 个人词典（即时热词）标签输入框的状态，和敏感词用同一套标签组件。
    hotwords_input: DictionaryTagInput,
    /// 点「导入配置」后读到的备份，等主人在确认弹窗里点确认才覆盖生效
    import_preview: Option<backup::ImportPreview>,
    /// 点「恢复备份」后从云端下载并校验好的完整备份，等主人在确认弹窗里点确认才覆盖生效
    cloud_restore_preview: Option<backup::FullBackupPreview>,
    /// 配置里的悬浮条位置被重置/回滚过：通知主程序让悬浮条窗口按新配置重新定位
    overlay_pos_reset: bool,
    /// 设备互联后台服务控制器（只发命令、读快照，网络线程独立）
    clipboard_sync: Arc<ClipboardSync>,
    /// WebDAV 云端剪贴板同步控制器（独立后台线程，与 P2P 互不影响）
    webdav_sync: Arc<WebdavService>,
    /// 插件系统管理器（发现/启用禁用/安装卸载/权限授权、按需启动与空闲退出）
    plugins: crate::plugins::PluginManager,
    /// 插件页正在等待用户确认的卸载：`(插件 ID, 是否同时删除用户配置)`
    plugin_uninstall_confirm: Option<(String, bool)>,
    /// 插件页正在等待用户确认的启用授权：授权后是否立即开启文本处理
    plugin_enable_confirm: Option<String>,
    /// 插件页「安装本地插件」选中的目录（原生文件夹选择器返回后暂存，下一帧确认）
    plugin_install_confirm: Option<std::path::PathBuf>,
    /// 安装确认框的清单缓存：`(目录, 清单)`，避免确认框停留期间每帧重读磁盘
    plugin_install_preview: Option<(
        std::path::PathBuf,
        Result<crate::plugins::manifest::PluginManifest, String>,
    )>,
    /// 插件页最近一次操作的结果提示（安装/卸载/刷新等，显示在卡片内）
    plugin_notice: Option<String>,
    /// 输入手机配对码的文本框
    p2p_code_input: String,
    /// 配对码输入格式错误（前端即时校验，不经过后台）
    p2p_error: Option<String>,
    /// 等待二次确认解除配对的设备 did
    p2p_remove_confirm: Option<String>,
    /// 性能统计页「服务商使用时长」卡片的服务商筛选：`None` = 全部服务商
    perf_provider: Option<Provider>,
    /// 性能统计页「服务商使用时长」卡片的时间范围（日/周/月/全部）
    perf_range: TimeRange,
    /// 性能统计页「语音识别性能」卡片的服务商筛选：外层 `None` = 还没初始化（首次进入时
    /// 默认选中当前正在使用的服务商），内层 `None` = 全部服务商
    perf_recog_provider: Option<Option<Provider>>,
    /// 性能统计页「语音识别性能」卡片的时间范围（日/周/月/全部）
    perf_recog_range: TimeRange,
    /// 性能统计页每行单价输入框的当前文字（key = (服务商, 模型)）
    perf_price_inputs: std::collections::HashMap<(Provider, String), String>,
    /// 性能统计页「全部清除」确认弹窗的目标（`None` = 没打开）
    perf_clear_confirm: Option<PerfClearKind>,
    /// 配置文件目标路径（避免改动主构造签名）：
    /// 生产环境为 `None`（走 `Config::save()` 即 `%APPDATA%\BBVoxi\config.json`）；
    /// 单测注入临时路径，绝不碰真实用户配置。
    config_path: Option<std::path::PathBuf>,
    /// 性能统计页麦克风的空闲探测结果（只读设备信息，不打开采集流）
    perf_mic_probe: Option<audio::MicProbe>,
    /// 上一次探测时用的麦克风选择：选择变了要重新探测（如换了一台设备）
    perf_mic_probed_for: Option<String>,
}

impl SettingsApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: Config,
        shared_cfg: Arc<Mutex<Config>>,
        shared: Arc<Shared>,
        cmd_tx: UnboundedSender<Cmd>,
        paused: Arc<AtomicBool>,
        clipboard_sync: Arc<ClipboardSync>,
        webdav_sync: Arc<WebdavService>,
        plugins: crate::plugins::PluginManager,
    ) -> Self {
        let autostart = autostart::is_enabled();
        let saved = cfg.clone();
        let sensitive_words_input = DictionaryTagInput::from_csv(&cfg.options.sensitive_words);
        let hotwords_input = DictionaryTagInput::from_csv(&cfg.options.hotwords);
        let mut app = Self {
            edit: cfg,
            saved,
            shared_cfg,
            shared,
            cmd_tx,
            paused,
            shown_key: None,
            status: None,
            confirm_close: false,
            history_clear_confirm: false,
            hide_requested: false,
            autostart,
            applied_autostart: autostart,
            capturing: false,
            hotkey_error: None,
            capture_kind: CaptureKind::Normal,
            plugin_hotkey_candidate: None,
            plugin_hotkey_error: None,
            persistent_candidate: None,
            persistent_error: None,
            gesture_capture_state: GestureCaptureState::default(),
            gesture_capture_hint: None,
            plugin_detail_id: None,
            tab: Tab::Service,
            pending_mods: None,
            painted_at: Instant::now(),
            mics: Vec::new(),
            mics_error: None,
            update: UpdateState::Idle,
            release_kind: update::ReleaseKind::current(),
            update_rx: None,
            restart_requested: false,
            restart_block: None,
            sensitive_words_input,
            hotwords_input,
            import_preview: None,
            cloud_restore_preview: None,
            overlay_pos_reset: false,
            clipboard_sync,
            webdav_sync,
            plugins,
            plugin_uninstall_confirm: None,
            plugin_enable_confirm: None,
            plugin_install_confirm: None,
            plugin_install_preview: None,
            plugin_notice: None,
            p2p_code_input: String::new(),
            p2p_error: None,
            p2p_remove_confirm: None,
            perf_provider: None,
            perf_range: TimeRange::All,
            perf_recog_provider: None,
            perf_recog_range: TimeRange::All,
            perf_price_inputs: std::collections::HashMap::new(),
            perf_clear_confirm: None,
            config_path: None,
            perf_mic_probe: None,
            perf_mic_probed_for: None,
        };
        // 一开始就把麦克风列出来：主人打开「通用」页时下拉栏里就该有东西可选，
        // 而不是要他自己先想起来点一下「刷新」。
        app.refresh_mics();
        app
    }

    /// 测试专用：把当前实例的配置保存路径与 `config.before-import.json` 备份目录
    /// 重定向到临时文件，避免任何测试触碰真实的 `%APPDATA%\BBVoxi\config.json`。
    #[cfg(test)]
    pub(crate) fn with_config_path(mut self, path: std::path::PathBuf) -> Self {
        self.config_path = Some(path);
        self
    }

    /// 写入配置到当前实例的目标路径（生产走默认 `Config::save()`，单测走注入的临时路径）。
    fn persist_config(&self, cfg: &Config) -> anyhow::Result<()> {
        save_config_to_opt(cfg, self.config_path.as_deref())
    }

    /// `config.before-import.json` 放在当前配置文件同目录（单测随之落入临时目录）。
    fn before_import_backup_path(&self) -> Option<std::path::PathBuf> {
        match &self.config_path {
            Some(path) => path
                .parent()
                .map(|dir| dir.join("config.before-import.json")),
            None => crate::storage::data_dir().map(|dir| dir.join("config.before-import.json")),
        }
    }

    /// 重新列一遍本机的麦克风（`new` 里一次，之后每次打开设置窗 `main::show_settings`
    /// 会再列一次，插拔设备后还有通用页的「刷新」按钮）。
    pub fn refresh_mics(&mut self) {
        // 麦克风列表变了（插拔设备 / 手动刷新）：性能统计页的空闲探测结果也要重测
        self.perf_mic_probed_for = None;
        match audio::list_input_devices() {
            Ok(list) => {
                self.mics = list;
                self.mics_error = None;
            }
            Err(e) => {
                // 列表读不出来也不能让设置窗出问题：留下原因显示出来，
                // 下拉栏照旧能用（「系统默认」这条路永远在）
                self.mics.clear();
                self.mics_error = Some(format!("{e:#}"));
            }
        }
    }

    /// 记一条状态消息（工具条上方那行小字，10 秒后自己退场）
    fn set_status(&mut self, ok: bool, text: impl Into<String>) {
        self.status = Some(Status {
            ok,
            text: text.into(),
            shown_at: Instant::now(),
        });
    }

    // —— 自动更新 ——
    //
    // 三层：查版本 → 请主人确认 → 下载+校验+替换 → 提示重启。
    // 查和下载都在**后台线程**里跑（联网绝不能卡界面），靠 `UpdateMsg` 回话。

    /// 点「检查更新」：后台去问 GitHub 有没有新版本
    fn start_update_check(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        self.update = UpdateState::Checking;
        // `cargo` 在编译时把版本号烧进二进制：这正是界面上显示的那个 v1.4.0
        let current = env!("CARGO_PKG_VERSION").to_string();
        let kind = self.release_kind;
        std::thread::Builder::new()
            .name("bbvoxi-update-check".into())
            .spawn(move || {
                let msg = match update::latest(kind) {
                    Ok(rel) if update::is_newer(&current, &rel.version) => {
                        UpdateMsg::Found(Box::new(rel))
                    }
                    // 线上不比本机新：如实说"已是最新"，绝不提示"发现新版本"
                    Ok(_) => UpdateMsg::UpToDate(current),
                    Err(e) => UpdateMsg::Failed(format!("{e:#}")),
                };
                let _ = tx.send(msg);
            })
            .ok();
        crate::log::log("开始检查更新");
    }

    /// 主人在确认窗里点了「现在更新」：后台下载 → 校验指纹 → 替换自身
    fn start_update_download(&mut self, release: Release) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        let version = release.version.clone();
        self.update = UpdateState::Downloading {
            version: version.clone(),
            done: 0,
            total: 0,
        };
        std::thread::Builder::new()
            .name("bbvoxi-update-download".into())
            .spawn(move || {
                let progress = tx.clone();
                let result = update::download_and_install(&release, |done, total| {
                    // 通道发不出去（界面没了）就当没事：下载本身继续，别因此中断
                    let _ = progress.send(UpdateMsg::Progress(done, total));
                });
                let msg = match result {
                    Ok(()) => UpdateMsg::Installed(version),
                    Err(e) => UpdateMsg::Failed(format!("{e:#}")),
                };
                let _ = tx.send(msg);
            })
            .ok();
        crate::log::log("开始下载更新");
    }

    /// 每帧把后台线程的消息收干净（无消息就是空转，几乎不花时间）。
    ///
    /// 通道**断开**（后台线程 panic 或被杀）也要处理：那时 `try_recv` 会返回
    /// `Disconnected`，一条消息都收不到。不处理的话状态就永远停在"检查中/下载中"，
    /// 按钮一直灰着 —— 主人以为程序卡死，只能重启。这里当成一次失败收场。
    /// 后台线程回消息的收取。`ui()` 每帧调，窗口收起时 `main::logic` 也会调
    /// （否则隐藏状态下「重启成功」等消息永远收不到，老进程不会退出）。
    pub fn poll_update(&mut self) {
        let mut inbox = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = &self.update_rx {
            loop {
                match rx.try_recv() {
                    Ok(msg) => inbox.push(msg),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        for msg in inbox {
            self.apply_update_msg(msg);
        }
        if disconnected {
            self.update_rx = None;
            // 已经收到最终消息（状态不再是"进行中"）时，断开是正常的收场
            if matches!(
                self.update,
                UpdateState::Checking
                    | UpdateState::Downloading { .. }
                    | UpdateState::Restarting { .. }
            ) {
                self.apply_update_msg(UpdateMsg::Failed(
                    "更新线程意外退出了（详情见日志），请再点一次「检查更新」".into(),
                ));
            }
        }
    }

    /// 处理一条后台消息（抽成方法：状态怎么变、界面说什么，都在这一个地方）
    fn apply_update_msg(&mut self, msg: UpdateMsg) {
        match msg {
            UpdateMsg::Found(rel) => {
                self.update = UpdateState::Found(rel);
            }
            UpdateMsg::UpToDate(version) => {
                self.update = UpdateState::Idle;
                self.update_rx = None;
                self.set_status(true, format!("已是最新版本（v{version}）"));
            }
            UpdateMsg::Progress(done, total) => {
                if let UpdateState::Downloading { version, .. } = &self.update {
                    self.update = UpdateState::Downloading {
                        version: version.clone(),
                        done,
                        total,
                    };
                }
            }
            UpdateMsg::Installed(version) => {
                self.update = UpdateState::Installed {
                    version: version.clone(),
                };
                self.update_rx = None;
                let log_line = match self.release_kind {
                    update::ReleaseKind::Portable => format!("更新已装好（v{version}），等待重启"),
                    update::ReleaseKind::Installed => {
                        format!("更新安装包已下载并通过校验（v{version}），等待重启安装")
                    }
                };
                crate::log::log(log_line);
            }
            // 新版本进程已经起来了：`main` 收到这个请求后会先收托盘再退出。
            // 必须同时把状态收回 Idle 并放掉接收端：线程发完这条就结束，
            // 不改状态的话紧接着的“通道断开”会被当成更新线程意外退出 → 报更新失败。
            UpdateMsg::RestartOk => {
                let log_line = match self.release_kind {
                    update::ReleaseKind::Portable => "新版本进程已启动，本进程准备退出",
                    update::ReleaseKind::Installed => "更新安装程序已启动，本进程准备退出",
                };
                crate::log::log(log_line);
                let version = match &self.update {
                    UpdateState::Restarting { version } => version.clone(),
                    _ => String::new(),
                };
                self.restart_requested = true;
                self.update_rx = None;
                // 保留「已装好」弹窗：若 main 在退出前发现又忙了/有未保存改动，
                // 主人还能在弹窗里看到原因并再点一次「立刻重启」。
                self.update = UpdateState::Installed { version };
            }
            UpdateMsg::Failed(why) => {
                crate::log::log(format!("更新失败：{why}"));
                self.update = UpdateState::Failed(why.clone());
                self.update_rx = None;
                // 状态消息里带上"更新失败"四个字：主人可能已经忘了刚才点过什么，
                // 只看到底部一行红字，得让他一眼知道这是更新的事
                self.set_status(false, format!("更新失败：{why}"));
            }
        }
    }

    /// 取走"该重启到新版本了"这个请求（取走即清零，由 `main` 执行退出）
    pub fn take_restart_request(&mut self) -> bool {
        std::mem::take(&mut self.restart_requested)
    }

    /// 主人点了「立刻重启」：先起新进程，再让 `main` 收尾退出。
    ///
    /// 为什么退出不在这里做：托盘图标要**先析构再退**（`process::exit` 不跑 Drop，
    /// 图标会残留在托盘里），那套收尾只有 `main` 有。所以这里只负责"起新进程"，
    /// 起不来就把原因显示出来，绝不装作重启了。
    ///
    /// 起进程这件事也放**后台线程**：`update::restart()` 里要等一小会儿确认新进程
    /// 没当场死掉，在界面线程上做就是半秒冻结。
    fn restart_into_new_version(&mut self) {
        // 正在录音时**不许重启**：`process::exit` 会把这次会话连同主人正在说的
        // 那句话一起丢掉（推流断了、结果也没了）。等他说完再点一次就行 ——
        // 用一句人话说清楚，而不是让按钮点了没反应。
        let snap = self.shared.snapshot();
        if snap.recording || snap.recognizing {
            let why = "正在录音或识别：等这句话说完再重启，不然这次就白说了";
            self.restart_block = Some(why.to_string());
            self.set_status(false, why);
            return;
        }
        // 有改动还没保存时**也不许重启**：`main` 收到重启请求是直接
        // `process::exit(0)`（托盘图标必须先析构，见那边的说明），不会走任何保存
        // 路径 —— 右上角还亮着黄色「未保存」就重启，主人刚改的东西就没了，
        // 而关窗路径明明会拦他一下，这条路却一声不吭。
        // 这里**不替主人自动保存**：他可能正打到一半的 API Key，写进文件反而是添乱。
        // 提示他先点保存，弹窗保持不动，保存完再点一次「立刻重启」即可。
        if self.has_unsaved_changes() {
            let why = "有改动还没保存：可以点弹窗里的「保存并重启」，或选「稍后」保存后再退出重启，否则改动会丢";
            self.restart_block = Some(why.to_string());
            self.set_status(false, why);
            return;
        }
        let version = match &self.update {
            UpdateState::Installed { version } => version.clone(),
            _ => String::new(),
        };
        self.restart_block = None;
        if self.release_kind.is_installed() {
            // 安装版：这里只记下重启请求交给 main；main 在再次确认没录音/没未保存改动、
            // 真正准备退出之前才同步启动安装程序。避免「安装程序已启动但旧进程又被拦下」
            // 留下后台等待的安装程序（Inno Setup 为启动器+Setup 子进程，不能靠杀单个 PID 取消）。
            self.update_rx = None;
            self.update = UpdateState::Restarting { version };
            self.restart_requested = true;
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        let restart_version = version.clone();
        self.update = UpdateState::Restarting { version };
        std::thread::Builder::new()
            .name("bbvoxi-update-restart".into())
            .spawn(move || {
                let msg = match update::restart(&restart_version) {
                    Ok(()) => UpdateMsg::RestartOk,
                    Err(e) => UpdateMsg::Failed(format!("{e:#}")),
                };
                let _ = tx.send(msg);
            })
            .ok();
    }

    /// 当前运行的是否为 Windows 安装版（main 据此决定在退出前同步启动安装程序）。
    pub fn is_installed_release(&self) -> bool {
        self.release_kind.is_installed()
    }

    /// 正在等待重启的版本号（安装版启动安装程序时使用）。
    pub fn restart_target_version(&self) -> String {
        match &self.update {
            UpdateState::Restarting { version } | UpdateState::Installed { version } => {
                version.clone()
            }
            _ => String::new(),
        }
    }

    /// main 在退出前同步启动安装程序失败时调用：界面恢复失败状态并显示中文原因，
    /// 旧程序继续可用，不让重启请求卡在「重启中」。
    pub fn fail_restart_attempt(&mut self, why: String) {
        self.update = UpdateState::Failed(why.clone());
        self.update_rx = None;
        self.restart_block = Some(why.clone());
        self.set_status(false, format!("更新失败：{why}"));
    }

    /// 重启请求被 main 拦下（恢复状态到「更新已就绪」弹窗，保留重试入口）
    fn restore_installed_after_blocked_restart(&mut self) {
        if let UpdateState::Restarting { version } = &self.update {
            self.update = UpdateState::Installed {
                version: version.clone(),
            };
        }
    }

    /// 界面上是否刚做了必须由主程序下一帧立刻处理的动作（收起窗口、重启退出、
    /// 通知悬浮条重新定位）。事件驱动重绘后不会再有 10Hz 空转帧替这些动作兜底，
    /// 主程序要据此马上补一帧跑 logic。
    pub fn needs_immediate_logic_tick(&self) -> bool {
        self.hide_requested || self.restart_requested || self.overlay_pos_reset
    }

    /// 到点的状态消息自己退场（见 `Status` 的说明）
    fn expire_status(&mut self, now: Instant) {
        if let Some(s) = &self.status {
            if !status_is_fresh(s.shown_at, now) {
                self.status = None;
            }
        }
    }

    /// 是否正在等后台更新任务回消息（检查中/下载中/重启中）：需要约 100ms 轮询一次。
    /// 事件驱动重绘后由主程序按它安排下一帧，平时空闲完全不重绘。
    pub fn update_polling_needed(&self) -> bool {
        matches!(
            self.update,
            UpdateState::Checking
                | UpdateState::Downloading { .. }
                | UpdateState::Restarting { .. }
        )
    }

    /// 底部状态消息还剩多久自动消失（没有消息或已过期返回 None）。
    /// 主程序按这个时间点安排一帧重绘，让状态条准点收起，不用空转重绘。
    pub fn status_remaining(&self) -> Option<Duration> {
        let s = self.status.as_ref()?;
        STATUS_TTL
            .checked_sub(s.shown_at.elapsed())
            .filter(|d| !d.is_zero())
    }

    /// 当前页签是否有后台线程持续更新、需要低频刷新界面的实时状态（设备互联页：
    /// 配对码倒计时、P2P/WebDAV 同步状态、备份/测试连接结果；插件管理页：
    /// 异步启动/停止中的插件状态与空闲退出后的状态刷新）。
    pub fn needs_live_refresh(&self) -> bool {
        self.tab == Tab::P2P || self.tab == Tab::Plugins
    }

    /// 有没有改了还没保存的内容（`main` 在收到关闭请求时问这一句）。
    ///
    /// 判断错了两边都疼：判漏了，改动被无声丢掉；判多了，每次都拦着不让关 ——
    /// 所以这里比的是**整份配置**（`Config` 的相等性），不挑字段。
    pub fn has_unsaved_changes(&self) -> bool {
        self.edit != self.saved
            || self.hotwords_input.has_pending()
            || self.sensitive_words_input.has_pending()
    }

    /// 有没保存的改动时，关闭请求改为"先问一句"
    pub fn ask_before_close(&mut self) {
        self.confirm_close = true;
    }

    /// 托盘「退出」被未保存改动拦下时：亮出设置窗并在底部状态条说明原因
    pub fn warn_unsaved_before_quit(&mut self) {
        self.set_status(false, "有改动还没保存：先点「保存」再退出，否则改动会丢");
    }

    /// 是否正在下载/替换/重启更新：这期间退出可能把正在替换的 exe 留在半成品状态
    pub fn update_in_progress(&self) -> bool {
        matches!(
            self.update,
            UpdateState::Downloading { .. } | UpdateState::Restarting { .. }
        )
    }

    /// 托盘「退出」被进行中的更新拦下时说明原因
    pub fn warn_update_before_quit(&mut self) {
        self.set_status(
            false,
            "正在下载或安装更新：等更新完成后再退出，免得程序文件只换了一半",
        );
    }

    /// 托盘「退出」被"正在录音/识别"拦下时：亮出设置窗并在底部状态条说明原因
    pub fn warn_busy_before_quit(&mut self) {
        self.set_status(
            false,
            "正在录音或识别：等这句话说完再退出，不然这次就白说了",
        );
    }

    /// 更新重启在等待确认期间主人又开始了录音：本次不退出，说明稍后再点一次重启
    pub fn warn_restart_busy(&mut self) {
        self.restore_installed_after_blocked_restart();
        let why = "正在录音或识别：本次先不退出，等这句话说完再点一次「立刻重启」";
        self.restart_block = Some(why.to_string());
        self.set_status(false, why);
    }

    /// 更新重启在等待确认期间主人又改出了未保存内容：本次不退出，避免静默丢改动
    pub fn warn_restart_unsaved(&mut self) {
        self.restore_installed_after_blocked_restart();
        let why = "有改动还没保存：可以点弹窗里的「保存并重启」，或选「稍后」保存后再退出重启，否则改动会丢";
        self.restart_block = Some(why.to_string());
        self.set_status(false, why);
    }

    /// 取走"该把窗口收起来了"这个请求（取走即清零，由 `main` 执行隐藏）
    pub fn take_hide_request(&mut self) -> bool {
        std::mem::take(&mut self.hide_requested)
    }

    /// 取走「悬浮条位置已重置」标记（主程序据此让悬浮条立刻重新定位）。
    pub fn take_overlay_pos_reset(&mut self) -> bool {
        std::mem::take(&mut self.overlay_pos_reset)
    }

    /// 窗口隐藏到托盘时取消快捷键捕捉，避免钩子一直处于暂停状态
    pub fn cancel_capture(&mut self) {
        if self.capturing {
            self.end_capture();
        }
    }

    /// 设置窗收起时取消还在等待的配对会话：配对码 / 输入框已看不见，
    /// 继续在后台等只会占着配对端口，还可能被意外设备配对。已配对的设备不受影响。
    pub fn on_settings_hidden(&mut self) {
        // 无条件发取消：即使「生成配对码」命令还在队列里、快照尚未更新，也能保证
        // 同一通道按顺序先启动再取消，不会在窗口隐藏后留下等待中的会话。
        self.clipboard_sync.cancel_display();
        self.clipboard_sync.cancel_join();
        self.p2p_error = None;
        self.p2p_remove_confirm = None;
    }

    /// 窗口隐藏后重新弹出时，收起上次没关掉的临时确认框（比如清空历史确认框），
    /// 免得主人一打开设置窗就被一个旧弹窗挡住。
    pub fn dismiss_transient_dialogs(&mut self) {
        self.history_clear_confirm = false;
        self.import_preview = None;
        self.cloud_restore_preview = None;
        // 窗口收起后还没确认的云端备份预览也一并丢弃，下次打开不会突然弹出旧确认框
        self.webdav_sync.clear_pending_restore();
        // 关窗确认框和「立刻重启被拦下」的红字也是临时弹窗状态：窗口可能被快捷键
        // 录音/托盘录音直接收起（`Shared::hide_settings`），不清理的话下次打开设置窗
        // 又会冒出上次没来得及回答的旧弹窗/旧提示。
        self.confirm_close = false;
        self.restart_block = None;
        self.perf_clear_confirm = None;
        // 插件页的临时确认框同样不能留到下次打开设置窗
        self.plugin_uninstall_confirm = None;
        self.plugin_enable_confirm = None;
        self.plugin_install_confirm = None;
        self.plugin_install_preview = None;
        self.plugin_notice = None;
        self.plugin_hotkey_candidate = None;
        self.plugin_hotkey_error = None;
        // 持久输入手势的候选/错误/录制提示同样属于临时状态
        self.persistent_candidate = None;
        self.persistent_error = None;
        self.gesture_capture_hint = None;
    }

    /// 界面已经不在（`ui()` 迟迟没被绘制）就结束改键捕捉，返回是否结束了。
    ///
    /// 为什么需要这条兜底：捕捉期间钩子是**暂停**的（`paused=true`），按键原样
    /// 交给窗口。而主窗口一旦收起，eframe 就不再调用 `ui()`（`logic()` 照常
    /// 10Hz 跑），于是捕捉既结束不了、`paused` 也永远留在 true —— 全局快捷键
    /// **彻底失效**（按什么键都没反应），而且没有任何提示。
    ///
    /// 不逐个去补"隐藏窗口"的调用点：已知的隐藏路径就有两条（关闭按钮、
    /// 托盘触发录音时的 `hide_settings`），将来还会有第三条。这里判的是
    /// 真正的不变量 —— *捕捉只能在设置界面正在被绘制时存在*。
    pub fn reap_capture_if_ui_gone(&mut self) -> bool {
        if !capture_is_stale(self.capturing, self.painted_at.elapsed()) {
            return false;
        }
        self.end_capture();
        true
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        // 心跳：`logic()` 靠它判断"界面还在不在"，见 `reap_capture_if_ui_gone`
        self.painted_at = Instant::now();
        self.expire_status(Instant::now());
        // 先把后台线程的消息收掉：更新进度／结果都在这一帧反映出来
        self.poll_update();
        self.handle_capture(ui.ctx());
        // 性能统计页：单价输入框按最新统计同步（新模型首次出现时填上已保存单价），
        // 只在停在该页时才做，避免每帧白干
        if self.tab == Tab::Perf {
            self.sync_perf_price_inputs();
        }
        let p = Palette::for_ctx(ui.ctx(), ui.visuals().dark_mode);
        apply_widget_style(ui, &p);

        // 输入框这帧不显示或被禁用时，不能把输入法的组字状态留到下一次保存：
        // 先主动丢掉未上屏 preedit，避免“切页后保存一直被拒”或把拼音原文收成词条。
        if self.tab != Tab::Service {
            self.hotwords_input.cancel_composition();
        }
        // 敏感词输入框只在「识别选项」页、且当前服务商真的显示它时存在：
        // 豆包始终显示；千问仅流式模型显示；腾讯不显示。隐藏/禁用时取消输入法组字，
        // 避免组字状态留在内存里污染保存判定；显示时绝不能每帧清掉正在选的词。
        let sensitive_visible = self.tab == Tab::Options
            && match self.edit.provider {
                Provider::Doubao => true,
                Provider::Qwen => !qwen_model_is_message(&self.edit.qwen.model),
                Provider::Tencent => false,
            };
        if !sensitive_visible {
            self.sensitive_words_input.cancel_composition();
        }

        // 关窗确认画在最上层（有没保存的改动时才会出现）
        self.close_confirm(ui.ctx(), &p);
        // 更新的两个小窗（"发现新版本"/"装好了，重启吗"）也在最上层
        self.update_dialogs(ui.ctx(), &p);
        // 清空历史记录的确认框（防误删）
        self.history_clear_dialog(ui.ctx(), &p);
        // 性能统计页「全部清除」的确认框（防误触）
        self.perf_clear_dialog(ui.ctx(), &p);
        // 导入配置备份的确认框（确认后才覆盖生效）
        self.import_dialog(ui.ctx(), &p);
        // 云端完整备份后台下载并校验完成：取过来弹确认框（确认前不动本机任何数据）
        if self.cloud_restore_preview.is_none() {
            if let Some(preview) = self.webdav_sync.take_pending_restore() {
                self.cloud_restore_preview = Some(preview);
            }
        }
        self.cloud_restore_dialog(ui.ctx(), &p);
        // 插件页的确认框：启用授权 / 卸载 / 安装本地插件
        self.plugin_dialogs(ui.ctx(), &p);

        // 底部极窄状态行：只在有错误/提示/保存反馈/更新进度/测试结果时出现，
        // 平时完全不占高度，把空间留给上面的页面（尤其是历史记录列表）。
        let status_line = self.status_line_content(&p);

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .inner_margin(Margin::symmetric(16, 12)),
            )
            .show(ui, |ui| {
                self.header(ui, &p);
                vspace(ui, 8.0);
                // 页签常驻滚动区外：切页永远一步可达
                self.tabs_bar(ui, &p);
                vspace(ui, 12.0);

                // 页签以下采用「底部固定 + 中间弹性滚动」：
                // `bottom_up` 从窗口底向上排，先放操作栏/状态行/分隔线，
                // 它们占多少就是多少（内容再高也不会被裁掉），剩下的高度全部
                // 留给中间滚动区。不用 `egui::Panel::bottom`：那个组件第一帧
                // 按猜测高度分配，按钮行会溢出被裁掉（见旧注释）。
                let full_w = ui.available_width();
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.set_width(full_w);
                    // 1) 底部操作栏（贴窗口底）
                    self.actions_bar(ui, &p);
                    // 2) 按需出现的极窄状态行（在按钮行上方）
                    if let Some((text, color)) = &status_line {
                        ui.add_space(6.0);
                        self.status_line(ui, &p, text, *color);
                    }
                    // 3) 分隔线（跨满窗口宽）
                    ui.add_space(8.0);
                    let clip = ui.clip_rect();
                    ui.painter().hline(
                        clip.left()..=clip.right(),
                        ui.cursor().top() + 2.0,
                        Stroke::new(1.0, p.border),
                    );
                    ui.add_space(4.0);
                    // 4) 中间滚动区：占据剩余全部高度，宽度钉死为内容宽度，
                    //    防止任何一行内容把整个面板横向撑出窗口。
                    let content_w = ui.available_width().max(40.0);
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .max_width(content_w)
                        .max_height(ui.available_height().max(0.0))
                        // 内容超出时显示细圆角滚动条（样式见 setup_style），
                        // 不再藏起来让人误以为页面到底了
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                        )
                        .show(ui, |ui| {
                            // ScrollArea 会继承外层 bottom_up 布局；页面内部必须显式切回
                            // 从上到下，否则各行顺序会倒过来、高度也会算乱。
                            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.set_width(content_w);
                                ui.add_space(0.0);
                                // 控件 id 按页隔离：切页时各输入框的焦点/光标状态互不串
                                ui.push_id(self.tab, |ui| match self.tab {
                                    Tab::Service => self.service_page(ui, &p),
                                    Tab::Options => self.options_page(ui, &p),
                                    Tab::General => self.general_page(ui, &p),
                                    Tab::P2P => self.p2p_page(ui, &p),
                                    Tab::Perf => self.perf_page(ui, &p),
                                    Tab::Plugins => self.plugins_page(ui, &p),
                                });
                                ui.add_space(6.0);
                            });
                        });
                });
            });
    }
    // —— 顶部品牌栏 ——

    fn header(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let hotkey_text = hotkey::parse(&self.edit.hotkey)
            .map(|h| h.display())
            .unwrap_or_else(|_| self.edit.hotkey.clone());

        // 右上角状态胶囊的内容与宽度先算好：左侧品牌区据此限制副标题的截断宽度，
        // 窄窗口（最小 520）时副标题自己让位，不会把胶囊挤出窗口
        let snap = self.shared.snapshot();
        let credentials_ready = self.edit.credentials_ready();
        let unsaved = self.has_unsaved_changes();
        let (status_color, status_text) =
            pill_state(&snap, self.capturing, credentials_ready, unsaved, p);
        let status_w = status_pill_width(ui, status_text);
        let gap = HEADER_GAP;

        ui.horizontal(|ui| {
            // 头部控件间距统一放大到 10px：Logo、品牌区和状态胶囊之间更舒展
            ui.spacing_mut().item_spacing.x = gap;
            let texture = icon_texture(ui.ctx());
            ui.add(egui::Image::new(egui::load::SizedTexture::new(
                texture.id(),
                egui::vec2(40.0, 40.0),
            )));
            // Logo 和品牌文字之间再留一点呼吸感（比原来更舒展）
            ui.add_space(4.0);
            // 给右侧状态胶囊（含间距）留足位置，剩下的宽度才给品牌区。
            // 多扣几格 item_spacing 是给 `push_to_end` 和控件间距留余量，宁可副标题
            // 早一点截断，也绝不让胶囊超出窗口。
            let reserved = status_w + gap * 2.0;
            let brand_max = (ui.available_width() - reserved).max(60.0);
            ui.vertical(|ui| {
                ui.set_max_width(brand_max);
                // 两行贴紧一点，品牌更像一个整体，也给页签栏腾出高度
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(RichText::new("BBVoxi").font(bold_font(20.0)).color(p.text));
                // 只保留「按住 xxx 说话」：依然截断不换行，快捷键很长时也不会把品牌栏撑高
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("按住 {hotkey_text} 说话"))
                            .size(12.0)
                            .color(p.muted),
                    )
                    .truncate(),
                );
            });
            // 自己算宽度推到行尾（见 `push_to_end`：egui 的右对齐布局会画到容器外）。
            // 顶部栏统计模块已按主人要求删除（统计信息并入性能统计页的信息卡片）。
            push_to_end(ui, status_w);
            let status = status_pill(ui, p, status_color, status_text);
            if status_text == "未保存" {
                let _ = status.on_hover_text("有改动还没保存：点右下角「保存」后才会生效");
            }
        });
    }

    // —— 页签栏 ——

    /// 六个页签做成一条「导航轨」：底轨是浅凹槽，选中项浮起成白卡片 + 字色 accent，
    /// 底下压一小段 accent 线；未选中项无底色，悬停才出现很淡的 accent 底。
    fn tabs_bar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let mut tab = self.tab;
        egui::Frame::new()
            .fill(p.field)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(R_CARD))
            .inner_margin(Margin::same(3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let items = &Tab::ALL;
                    let count = items.len() as f32;
                    let gap = 4.0;
                    // 六个页签时每格约 71px：把按钮左右内边距收窄到 4px，
                    // 四字页签（52px 字宽）加内边距刚好不溢出，最窄 520 窗口也放得下
                    ui.spacing_mut().button_padding.x = 4.0;
                    let item_sp = ui.style().spacing.item_spacing.x;
                    let seg_gap = gap + item_sp;
                    let w = ((ui.available_width() - (count - 1.0) * seg_gap) / count).max(40.0);
                    for (i, item) in items.iter().enumerate() {
                        if i > 0 {
                            ui.add_space(gap);
                        }
                        let selected = tab == *item;
                        let response = if selected {
                            ui.add_sized(
                                [w, 32.0],
                                egui::Button::new(bold_button(item.label()).color(p.accent))
                                    .fill(p.card)
                                    .stroke(Stroke::new(1.0, blend_over(p.border, p.accent, 0.22)))
                                    .corner_radius(CornerRadius::same(R_CTRL)),
                            )
                        } else {
                            ui.scope(|ui| {
                                let hover = blend_over(p.field, p.accent, 0.11);
                                let active = blend_over(p.field, p.accent, 0.20);
                                let v = ui.visuals_mut();
                                v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                                v.widgets.inactive.bg_fill = Color32::TRANSPARENT;
                                v.widgets.inactive.bg_stroke = Stroke::NONE;
                                v.widgets.hovered.weak_bg_fill = hover;
                                v.widgets.hovered.bg_fill = hover;
                                v.widgets.hovered.bg_stroke = Stroke::NONE;
                                v.widgets.active.weak_bg_fill = active;
                                v.widgets.active.bg_fill = active;
                                v.widgets.active.bg_stroke = Stroke::NONE;
                                ui.add_sized(
                                    [w, 32.0],
                                    egui::Button::new(button_text(item.label()).color(p.muted))
                                        .corner_radius(CornerRadius::same(R_CTRL)),
                                )
                            })
                            .inner
                        };
                        if selected {
                            // 选中项底部一小段主题色短线，避开中文字底与按钮底边描边，留出清晰呼吸空间
                            let r = response.rect;
                            let line = egui::Rect::from_center_size(
                                egui::pos2(r.center().x, r.bottom() - 3.0),
                                egui::vec2(26.0, 2.0),
                            );
                            ui.painter()
                                .rect_filled(line, CornerRadius::same(1), p.accent);
                        }
                        let response = response.on_hover_text(item.hint());
                        if response.clicked() {
                            tab = *item;
                        }
                    }
                });
            });
        // 录制快捷键时换了页签：录制到此为止。否则「重新录制」的提示和「取消」按钮
        // 都留在原来的页签上，主人却在别的页签里按组合键（比如在密钥框里按 Ctrl+V），
        // 那一下会被录成新快捷键并立刻全局生效。
        if tab != self.tab {
            self.end_capture();
        }
        self.tab = tab;
    }

    // —— 六个页签的内容 ——

    /// 语音服务页：三张独立卡片——「语音服务」「个人词典」「历史记录」。
    /// 词典放这页而不是「识别选项」：它是"教当前服务商认词"——三家实时接口都生效。
    fn service_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        card(p, ui, |ui, p| {
            card_header(ui, p, "语音服务", "选择服务商并填写凭据，只保存在本机");
            form_row(ui, "服务商", p, |ui, w| {
                let before = self.edit.provider;
                provider_selector(ui, &mut self.edit.provider, w);
                if self.edit.provider != before {
                    // 切服务商时收起上一位的明文密钥，新服务商的密钥默认遮挡
                    self.shown_key = None;
                }
            });
            // 分出一条细线，把「选哪家」和「填什么凭据」分成两个清楚的区块
            sep(ui, p);

            // 凭据跟着服务商变。`push_id` 把三套字段的控件 id 分开：
            // 否则切服务商时 egui 会把上一套的焦点/光标状态带到下一套字段上。
            ui.push_id(self.edit.provider.label(), |ui| self.credentials(ui, p));
        });
        vspace(ui, CARD_GAP);
        card(p, ui, |ui, p| self.hotwords_section(ui, p));
        vspace(ui, CARD_GAP);
        card(p, ui, |ui, p| self.history_section(ui, p));
    }

    /// 识别选项页：三张独立卡片——「通用识别」「当前服务商专属设置」「配置备份」。
    ///
    /// 标点 / 顺滑这两行能不能拨，由 [`Config::disabled_reason`]
    /// 按官方能力说实话：不能拨就灰掉并写清原因，绝不出现「拨了没反应」的假开关。
    /// 「系统设置」页只放全服务商共用的应用设置。
    fn options_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        card(p, ui, |ui, p| {
            card_header(ui, p, "通用识别", "三家服务商共用的识别行为");
            // 三家现在都是实时 WebSocket（腾讯 Hy-ASR 也会返回 slice_type=1 的中间结果），
            // 实时输入都能用。
            setting_row_tip(
                ui,
                p,
                "实时输入",
                "边说话边打字，松手再定稿",
                "边说话边打字，识别被修正时自动回退重打；关闭则只在松手后一次性输入",
                &mut self.edit.options.live_typing,
                true,
            );
            sep(ui, p);
            setting_row_tip(
                ui,
                p,
                "结果总留一份到剪贴板",
                "随时可 Ctrl+V 粘贴（推荐开启）",
                "随时可 Ctrl+V 粘贴；代价是原来复制的内容会被顶掉（推荐开启）",
                &mut self.edit.options.keep_on_clipboard,
                true,
            );
            sep(ui, p);

            // 标点：千问固定开启、腾讯 Hy-ASR 没有整体开关 —— 都不给假开关
            let punc_reason = self.edit.disabled_reason(CommonFeature::Punctuation);
            setting_row(
                ui,
                p,
                "自动添加标点",
                punc_reason.unwrap_or("自动补全逗号、句号等标点"),
                &mut self.edit.options.auto_punctuation,
                punc_reason.is_none(),
            );
            sep(ui, p);

            // 顺滑：千问流式模型、腾讯 Hy-ASR 官方没有提供这个参数
            let smooth_reason = self.edit.disabled_reason(CommonFeature::Smooth);
            let smooth_desc =
                smooth_reason.unwrap_or("过滤「嗯、啊」等语气词与重复表述（仅最终结果）");
            setting_row(
                ui,
                p,
                "口语顺滑",
                smooth_desc,
                &mut self.edit.options.smooth,
                smooth_reason.is_none(),
            );
            sep(ui, p);

            // 热词增强：千问 vocabulary、豆包 transcription.keywords、
            // 腾讯握手地址里的 hotword_list 都支持；这是本程序自己的总开关。
            setting_row_tip(
                ui,
                p,
                "热词增强",
                "把个人词典作为热词传给服务商",
                "把个人词典作为即时热词传给服务商；关闭后词典不生效",
                &mut self.edit.options.hotwords_enabled,
                true,
            );
        });
        vspace(ui, CARD_GAP);
        card(p, ui, |ui, p| {
            let title = match self.edit.provider {
                Provider::Qwen => "千问专属设置",
                Provider::Doubao => "豆包专属设置",
                Provider::Tencent => "混元专属设置",
            };
            card_header(ui, p, title, "只影响当前选中的服务商");
            self.provider_specific_options(ui, p);
        });
        vspace(ui, CARD_GAP);
        card(p, ui, |ui, p| {
            card_header(
                ui,
                p,
                "配置备份",
                "导出 / 导入全部设置（含明文 API Key，请勿外传；不含 WebDAV 密码与历史记录）",
            );
            ui.horizontal(|ui| {
                // 传整组宽度（两颗按钮 + 中间一格 item_spacing），右缘贴齐卡片内容区右边
                let group_w = 88.0 * 2.0 + ui.spacing().item_spacing.x;
                push_to_end(ui, group_w);
                if secondary_button(ui, p, "导出配置", 88.0, FORM_CTRL_H)
                    .on_hover_text("导出到程序目录下的 bbvoxi-backup.json（安装版位于 LocalAppData\\Programs\\BBVoxi\\）")
                    .clicked()
                {
                    self.export_config();
                }
                if secondary_button(ui, p, "导入配置", 88.0, FORM_CTRL_H)
                    .on_hover_text("从程序目录下的 bbvoxi-backup.json 读取并确认后覆盖当前配置")
                    .clicked()
                {
                    self.begin_import_config();
                }
            });
        });
    }

    /// 把两个标签输入框里还没按回车的半截文字收进配置（保存/导出前都要做）
    fn flush_tag_inputs(&mut self) -> bool {
        if self.hotwords_input.is_composing() || self.sensitive_words_input.is_composing() {
            self.set_status(false, "输入法还在选字：请先把候选词选好上屏，再保存或导出");
            return false;
        }
        if self.hotwords_input.commit_pending() {
            self.edit.options.hotwords = self.hotwords_input.to_csv();
        }
        if self.sensitive_words_input.commit_pending() {
            self.edit.options.sensitive_words = self.sensitive_words_input.to_csv();
        }
        true
    }

    /// 把当前看到的全部配置导出到 exe 同目录的 `bbvoxi-backup.json`
    fn export_config(&mut self) {
        if !self.flush_tag_inputs() {
            return;
        }
        match backup::export(&self.edit) {
            Ok(path) => self.set_status(
                true,
                format!("配置已导出（含明文 API Key，请勿外传）：{}", path.display()),
            ),
            Err(e) => self.set_status(false, format!("导出配置失败：{e:#}")),
        }
    }

    /// 点「导入配置」：只读取备份并弹出确认框，不立刻覆盖
    fn begin_import_config(&mut self) {
        self.end_capture();
        // 有没保存的改动时先拦住：导入会整份替换编辑区，旧实现只备份了 saved，
        // 刚改的 API Key/开关既没落盘也没进备份，会静默消失。
        if self.has_unsaved_changes() {
            self.set_status(
                false,
                "有改动还没保存：请先点「保存」，或关闭窗口时选「不保存」，再导入配置",
            );
            return;
        }
        match backup::preview_default() {
            Ok(preview) => self.import_preview = Some(preview),
            Err(e) => self.set_status(false, format!("导入配置失败：{e:#}")),
        }
    }

    /// 确认导入：先备份当前配置文件，再原子写入导入配置，最后立刻刷新所有运行状态
    fn apply_import(&mut self, ctx: &egui::Context, cfg: Config) -> anyhow::Result<()> {
        // 先给当前配置留一份退路（写失败就不继续，避免数据丢失）
        if let Some(backup_path) = self.before_import_backup_path() {
            self.saved
                .save_to(&backup_path)
                .map_err(|e| anyhow::anyhow!("备份当前配置失败，已取消导入：{e:#}"))?;
        }
        self.persist_config(&cfg)
            .map_err(|e| anyhow::anyhow!("写入配置失败：{e:#}"))?;
        self.edit = cfg.clone();
        self.saved = cfg.clone();
        self.sensitive_words_input
            .set_from_csv(&self.edit.options.sensitive_words);
        self.hotwords_input
            .set_from_csv(&self.edit.options.hotwords);
        self.hotkey_error = None;
        self.shown_key = None;
        self.persistent_error = None;
        if let Err(e) = hotkey::apply_from_config(&self.saved.hotkey) {
            self.hotkey_error = Some(format!("导入的快捷键生效失败：{e}"));
        }
        self.apply_plugin_hotkey_to_hook();
        if let Err(e) = self.validate_persistent_edit() {
            self.persistent_error = Some(format!("导入的持久输入手势无效：{e}"));
        }
        self.apply_persistent_to_hook();
        apply_theme(ctx, self.saved.theme);
        self.sync_to_shared();
        // 导入的配置可能改了麦克风设备：性能统计页下次进入时按新生效的选择重新探测
        self.perf_mic_probe = None;
        self.perf_mic_probed_for = None;
        // 导入的配置可能改了设备互联开关：和点保存一致，立刻按新值启停后台服务
        self.clipboard_sync
            .set_enabled(self.saved.clipboard_sync.enabled);
        self.webdav_sync.set_config(self.saved.webdav.clone());
        Ok(())
    }

    /// 导入确认弹窗：展示备份摘要，点确认才真正覆盖
    fn import_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(preview) = self.import_preview.clone() else {
            return;
        };
        enum Choice {
            Confirm,
            Cancel,
        }
        let mut choice = None;
        let modal = egui::Modal::new(egui::Id::new("bbvoxi_import_confirm"))
            .frame(modal_frame(ctx, p))
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(heading("导入配置备份？").color(p.text));
                ui.add_space(6.0);
                let keys = if preview.has_any_key() {
                    "含 API Key"
                } else {
                    "没有填 API Key"
                };
                egui::Grid::new("import_summary_grid")
                    .num_columns(2)
                    .spacing([14.0, 4.0])
                    .show(ui, |ui| {
                        let kv = |ui: &mut egui::Ui, k: &str, v: String| {
                            ui.label(small(k).color(p.muted));
                            ui.label(body(v).color(p.text));
                            ui.end_row();
                        };
                        kv(ui, "备份时间", preview.exported_at.clone());
                        kv(ui, "备份来自", format!("v{}", preview.app_version));
                        kv(ui, "当前服务商", preview.config.provider.label().to_string());
                        kv(
                            ui,
                            "词典与凭据",
                            format!(
                                "个人词典 {} 个 ｜ 敏感词 {} 个 ｜ {keys}",
                                preview.hotword_count(),
                                preview.sensitive_count()
                            ),
                        );
                    });
                ui.add_space(8.0);
                ui.label(
                    small(
                        "会覆盖当前全部配置（API Key / 接口地址 / 模型 / 开关 / 快捷键 / 主题 / 悬浮条 / 提示音等）并立即生效；当前配置会先另存为 config.before-import.json。WebDAV 密码不会随备份导出/导入，导入后需要重新填写。",
                    )
                    .color(p.muted),
                );
                ui.add_space(4.0);
                ui.label(
                    small(format!(
                        "备份文件：{}（内含明文 API Key，请勿外传）",
                        preview.path.display()
                    ))
                    .color(p.warn),
                );
                vspace(ui, 12.0);
                modal_footer(ui, 72.0 + 8.0 + 112.0, |ui| {
                    if ghost_button(ui, p, "取消").clicked() {
                        choice = Some(Choice::Cancel);
                    }
                    if primary_button(ui, p, "导入并生效", 112.0, 32.0).clicked() {
                        choice = Some(Choice::Confirm);
                    }
                });
            });
        if modal.should_close() && choice.is_none() {
            choice = Some(Choice::Cancel);
        }
        match choice {
            Some(Choice::Confirm) => {
                let cfg = preview.config;
                match self.apply_import(ctx, cfg) {
                    Ok(()) => {
                        self.import_preview = None;
                        self.set_status(true, "配置已导入并立即生效");
                    }
                    Err(e) => {
                        self.import_preview = None;
                        self.set_status(false, format!("{e:#}"));
                    }
                }
            }
            Some(Choice::Cancel) => {
                self.import_preview = None;
            }
            None => {}
        }
    }

    // —— 云端完整备份 / 恢复备份 ——

    /// 点「立即备份」：把已保存的全部设置（含 API Key）+ 历史记录 + 性能统计上传到云端。
    fn start_cloud_backup(&mut self) {
        if self.has_unsaved_changes() {
            self.set_status(
                false,
                "有改动还没保存：请先点「保存」或「保存配置」，再立即备份",
            );
            return;
        }
        if self.saved.webdav.server_url.trim().is_empty() {
            self.set_status(
                false,
                "请先填写 WebDAV 服务器地址并点「保存配置」，再立即备份",
            );
            return;
        }
        let history = (*self.shared.history().entries()).clone();
        let perf = match self.shared.perf().export_backup_json() {
            Ok(v) => v,
            Err(e) => {
                self.set_status(false, format!("生成云端备份失败：{e}"));
                return;
            }
        };
        let payload = match backup::build_full_backup(&self.saved, &history, perf) {
            Ok(bytes) => bytes,
            Err(e) => {
                self.set_status(false, format!("生成云端备份失败：{e:#}"));
                return;
            }
        };
        self.webdav_sync
            .backup_to_cloud(self.saved.webdav.clone(), payload);
    }

    /// 点「恢复备份」：后台下载并校验云端完整备份，回来后弹确认框再覆盖本机数据。
    fn start_cloud_restore(&mut self) {
        if self.has_unsaved_changes() {
            self.set_status(
                false,
                "有改动还没保存：请先点「保存」或「保存配置」，再恢复备份",
            );
            return;
        }
        if self.saved.webdav.server_url.trim().is_empty() {
            self.set_status(
                false,
                "请先填写 WebDAV 服务器地址并点「保存配置」，再恢复备份",
            );
            return;
        }
        self.webdav_sync
            .download_cloud_backup(self.saved.webdav.clone());
    }

    /// 确认恢复云端备份：先把当前配置另存退路，再覆盖配置、历史记录与性能统计并立即生效。
    ///
    /// WebDAV 密码不进入备份：服务器与用户名没变时保留本机当前密码（避免恢复后
    /// 云端同步立刻掉线）；变了就清空，由主人重新填写。
    fn apply_cloud_restore(
        &mut self,
        ctx: &egui::Context,
        preview: backup::FullBackupPreview,
    ) -> anyhow::Result<()> {
        let mut cfg = preview.config;
        let current = &self.saved.webdav;
        if cfg.webdav.server_url.trim() == current.server_url.trim()
            && cfg.webdav.username.trim() == current.username.trim()
        {
            cfg.webdav.password = current.password.clone();
        }
        self.apply_import(ctx, cfg)?;
        self.shared
            .history()
            .replace_all(preview.history)
            .map_err(|e| anyhow::anyhow!("配置已恢复，但历史记录恢复失败：{e}"))?;
        self.shared
            .perf()
            .replace_from_backup_json(preview.perf)
            .map_err(|e| anyhow::anyhow!("配置已恢复，但性能统计恢复失败：{e}"))?;
        // 性能统计页缓存的单价输入框与麦克风探测结果要按恢复后的数据重新加载
        self.perf_price_inputs.clear();
        self.perf_mic_probe = None;
        self.perf_mic_probed_for = None;
        self.perf_clear_confirm = None;
        Ok(())
    }

    /// 云端完整备份恢复确认框：展示备份摘要，点确认才真正覆盖本机数据
    fn cloud_restore_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(preview) = self.cloud_restore_preview.clone() else {
            return;
        };
        enum Choice {
            Confirm,
            Cancel,
        }
        let mut choice = None;
        let modal = egui::Modal::new(egui::Id::new("bbvoxi_cloud_restore_confirm"))
            .frame(modal_frame(ctx, p))
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(heading("从云端恢复备份？").color(p.text));
                ui.add_space(6.0);
                let keys = if preview.has_any_key() {
                    "含 API Key"
                } else {
                    "没有填 API Key"
                };
                egui::Grid::new("cloud_restore_summary_grid")
                    .num_columns(2)
                    .spacing([14.0, 4.0])
                    .show(ui, |ui| {
                        let kv = |ui: &mut egui::Ui, k: &str, v: String| {
                            ui.label(small(k).color(p.muted));
                            ui.label(body(v).color(p.text));
                            ui.end_row();
                        };
                        kv(ui, "备份时间", preview.exported_at.clone());
                        kv(ui, "备份来自", format!("v{}", preview.app_version));
                        kv(ui, "当前服务商", preview.config.provider.label().to_string());
                        kv(
                            ui,
                            "词典与凭据",
                            format!(
                                "个人词典 {} 个 ｜ 敏感词 {} 个 ｜ {keys}",
                                preview.hotword_count(),
                                preview.sensitive_count()
                            ),
                        );
                        kv(
                            ui,
                            "历史记录",
                            format!("{} 条 ｜ 含性能统计", preview.history_count()),
                        );
                    });
                ui.add_space(8.0);
                ui.label(
                    small(
                        "会覆盖当前全部设置（API Key / 接口地址 / 模型 / 开关 / 快捷键 / 主题等）、历史记录与性能统计并立即生效；当前配置会先另存为 config.before-import.json。备份不含 WebDAV 密码：服务器与用户名没变时保留本机当前密码，否则恢复后需重新填写。",
                    )
                    .color(p.muted),
                );
                if preview.has_any_key() {
                    ui.add_space(4.0);
                    ui.label(
                        small("云端备份内含明文 API Key，请确认该 WebDAV 备份来源可信且仅本人可访问。")
                            .color(p.warn),
                    );
                }
                vspace(ui, 12.0);
                modal_footer(ui, 72.0 + 8.0 + 112.0, |ui| {
                    if ghost_button(ui, p, "取消").clicked() {
                        choice = Some(Choice::Cancel);
                    }
                    if primary_button(ui, p, "恢复并生效", 112.0, 32.0).clicked() {
                        choice = Some(Choice::Confirm);
                    }
                });
            });
        if modal.should_close() && choice.is_none() {
            choice = Some(Choice::Cancel);
        }
        match choice {
            Some(Choice::Confirm) => {
                self.cloud_restore_preview = None;
                match self.apply_cloud_restore(ctx, preview) {
                    Ok(()) => {
                        self.shared.repaint();
                        self.set_status(true, "已从云端恢复备份并立即生效");
                    }
                    Err(e) => self.set_status(false, format!("{e:#}")),
                }
            }
            Some(Choice::Cancel) => {
                self.cloud_restore_preview = None;
            }
            None => {}
        }
    }

    /// 停顿断句：停顿超过多久就认为一句话说完（千问 / 豆包支持，腾讯 Hy-ASR 没有可调开关）。
    ///
    /// 只给安全档位（`SILENCE_CHOICES`）：天然落在千问 [200,6000] 与
    /// 豆包 [300,5000] 的交集里，用户不可能填出一个被服务端拒绝的值。
    fn silence_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        form_row(ui, "停顿断句", p, |ui, w| {
            let selected = silence_label(self.edit.options.sentence_silence_ms);
            egui::ComboBox::from_id_salt("sentence_silence")
                .selected_text(body(selected))
                .width(w)
                .truncate()
                .show_ui(ui, |ui| {
                    for ms in SILENCE_CHOICES {
                        ui.selectable_value(
                            &mut self.edit.options.sentence_silence_ms,
                            ms,
                            silence_label(ms),
                        );
                    }
                });
        });
    }

    /// 豆包延迟档位：官方新版实时接口 transcription.delay，三档 low / medium / high（默认 high）。
    /// 只在识别选项页对豆包显示；选完保存后，下次录音连接时生效。
    fn doubao_delay_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        form_row(ui, "延迟档位", p, |ui, w| {
            let selected = doubao_delay_label(self.edit.doubao.delay);
            let resp = egui::ComboBox::from_id_salt("doubao_delay")
                .selected_text(body(selected))
                .width(w)
                .truncate()
                .show_ui(ui, |ui| {
                    for v in DoubaoDelay::ALL {
                        ui.selectable_value(&mut self.edit.doubao.delay, v, doubao_delay_label(v));
                    }
                });
            resp.response.on_hover_text(
                "low：侧重低延迟，准确率相对较低；medium：兼顾延迟与准确率；high：侧重高准确率，识别延迟相对较高（默认）",
            );
        });
    }

    /// 繁体输出（豆包专属）：官方 4 种，选「简体」时不传参数。
    fn zh_variant_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        form_row(ui, "输出繁体", p, |ui, w| {
            let selected = zh_variant_label(self.edit.options.zh_variant);
            egui::ComboBox::from_id_salt("zh_variant")
                .selected_text(body(selected))
                .width(w)
                .truncate()
                .show_ui(ui, |ui| {
                    for v in ZhVariant::ALL {
                        ui.selectable_value(
                            &mut self.edit.options.zh_variant,
                            v,
                            zh_variant_label(v),
                        );
                    }
                });
        });
    }

    /// 敏感词（千问 / 豆包）：用逗号隔开（兼容旧换行），命中后替换成等长星号。
    ///
    /// 用 `form_row`（标签 + 输入框）而不是"标题 + 说明 + 大框"：
    /// 后者光标题和说明就要 30 多像素，高级页在豆包下会顶破一屏预算。
    /// 说明改放到输入框的提示文字里，一句话都没少。
    fn sensitive_words_section(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // 官方 message（语音消息）模型的参数表里没有敏感词过滤（只有流式模型有），
        // 这时把输入框灰掉并写明原因，不给主人一个"填了也不生效"的假开关。
        let qwen_message =
            self.edit.provider == Provider::Qwen && qwen_model_is_message(&self.edit.qwen.model);
        let hint = if qwen_message {
            "当前千问 message 模型官方未提供敏感词过滤，此框不生效"
        } else if self.edit.provider == Provider::Qwen {
            "输入敏感词，按逗号或回车添加（最多 32 个）"
        } else {
            "输入敏感词，按逗号或回车添加"
        };
        let mut changed = false;
        form_row(ui, "敏感词", p, |ui, _w| {
            ui.push_id("sensitive_words_editor", |ui| {
                changed = self
                    .sensitive_words_input
                    .ui(ui, "sensitive_words", hint, !qwen_message);
            });
        });
        if changed {
            self.edit.options.sensitive_words = self.sensitive_words_input.to_csv();
        }
        // 千问流式接口最多只接受 32 个敏感词：超过时把被忽略的事实直接写在界面上，
        // 不能让主人以为第 33 个以后也生效（请求层只取前 32 个并写日志）。
        if self.edit.provider == Provider::Qwen && !qwen_message {
            let count = self.sensitive_words_input.tags.len();
            if count > 32 {
                ui.label(
                    small(format!(
                        "千问敏感词最多生效 32 个：当前已填 {count} 个，识别时只使用前 32 个"
                    ))
                    .color(p.warn),
                );
            }
        }
    }

    /// 个人词典（即时热词）：与敏感词共用标签输入框（内部 Vec<String>，
    /// 配置存英文逗号拼接）。千问走即时热词、豆包走 corpus.context.hotwords、
    /// 腾讯走握手地址里的临时热词表 hotword_list。
    /// 是否启用由「识别选项」页的「热词增强」开关控制。
    /// 注：千问的「预编译热词」（百炼词表 vocabulary_id）本软件暂未接入。
    fn hotwords_section(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let desc = if !self.edit.options.hotwords_enabled {
            "「识别选项」里的热词增强已关闭，此处填写暂不生效"
        } else {
            "人名、品牌、术语，识别时优先命中"
        };
        card_header(ui, p, "个人词典（即时热词）", desc);
        let hint = "输入热词，按逗号或回车添加";
        let mut changed = false;
        ui.push_id("hotwords_editor", |ui| {
            changed = self.hotwords_input.ui(ui, "hotwords", hint, true);
        });
        if changed {
            self.edit.options.hotwords = self.hotwords_input.to_csv();
        }
    }

    /// 千问拾音模式：近场 / 远场，映射到 parameters.vad_model（默认近场）。
    fn qwen_vad_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let supported = qwen_model_supports_vad_and_dialect(&self.edit.qwen.model);
        form_row(ui, "拾音模式", p, |ui, w| {
            ui.add_enabled_ui(supported, |ui| {
                let current = canonical_qwen_vad_model(&self.edit.options.qwen_vad_model);
                let selected = if current == QWEN_VAD_FAR {
                    "远场（far_field_meeting_16k）"
                } else {
                    "近场（near_meeting_16k）"
                };
                egui::ComboBox::from_id_salt("qwen_vad_model")
                    .selected_text(body(selected))
                    .width(w)
                    .truncate()
                    .show_ui(ui, |ui| {
                        for (value, label) in [
                            (QWEN_VAD_NEAR, "近场（near_meeting_16k）"),
                            (QWEN_VAD_FAR, "远场（far_field_meeting_16k）"),
                        ] {
                            ui.selectable_value(
                                &mut self.edit.options.qwen_vad_model,
                                value.to_string(),
                                label,
                            );
                        }
                    });
            });
        });
        if !supported {
            ui.label(
                small("拾音模式仅千问 3.1 / 4.0 流式模型支持，当前模型不会发送此参数")
                    .color(p.muted),
            );
        }
    }

    /// 千问「上下文提示词」（仅千问显示）：开关 + 取最近 N 条。
    /// 官方文档确认 3.1 streaming、message 与 4.0 streaming 模型都支持把最近 N 条已确认
    /// 输入文本作为 input.context，并在识别中用 continue-task 更新；3.0/未知旧模型置灰。
    fn qwen_context_section(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let supported = qwen_model_supports_context(&self.edit.qwen.model);
        let desc = if supported {
            "用最近几条已输入文本辅助识别"
        } else {
            "当前模型不支持上下文提示词（需千问 3.1 / 4.0 流式版）；此项已置灰"
        };
        setting_row_tip(
            ui,
            p,
            "上下文提示词",
            desc,
            "取最近 N 条已确认输入文本辅助识别；定稿变化时自动更新上下文",
            &mut self.edit.options.qwen_history_context_enabled,
            supported,
        );
        ui.add_space(2.0);
        let mut count = self
            .edit
            .options
            .qwen_history_context_count
            .clamp(QWEN_CONTEXT_RECENT_MIN, QWEN_CONTEXT_RECENT_MAX);
        form_row(ui, "取最近 N 条", p, |ui, w| {
            ui.push_id("qwen_context_count", |ui| {
                ui.add_enabled_ui(supported, |ui| {
                    number_field(
                        ui,
                        p,
                        &mut count,
                        QWEN_CONTEXT_RECENT_MIN,
                        QWEN_CONTEXT_RECENT_MAX,
                        " 条",
                        w,
                        "范围 1~5，默认 3 条；每条最多 400 个字符，超出从末尾截断",
                    );
                });
            });
        });
        if count != self.edit.options.qwen_history_context_count {
            self.edit.options.qwen_history_context_count = count;
        }
    }

    /// 千问 4.0 流式版润色调节：`smooth_level`（1~4 档，0 为官方默认不传）与
    /// `smooth_prompt`（一句话自定义润色指令）。官方规定两者互斥，填了指令时只发指令。
    fn qwen_smooth_section(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let is_4 = qwen_model_supports_smooth_tuning(&self.edit.qwen.model);
        let smooth_on = is_4 && self.edit.options.smooth;
        let prompt_non_blank = !self.edit.options.qwen_smooth_prompt.trim().is_empty();
        let level_enabled = smooth_on && !prompt_non_blank;
        let level_label = |v: u32| -> &'static str {
            match canonical_qwen_smooth_level(v) {
                1 => "档位 1（smooth_level=1）",
                2 => "档位 2（smooth_level=2）",
                3 => "档位 3（smooth_level=3）",
                4 => "档位 4（smooth_level=4）",
                _ => "官方默认（不传）",
            }
        };
        let current_level = canonical_qwen_smooth_level(self.edit.options.qwen_smooth_level);
        if current_level != self.edit.options.qwen_smooth_level {
            self.edit.options.qwen_smooth_level = current_level;
        }
        form_row(ui, "润色档位", p, |ui, w| {
            ui.add_enabled_ui(level_enabled, |ui| {
                let selected = if smooth_on && prompt_non_blank {
                    "已由润色指令覆盖"
                } else {
                    level_label(current_level)
                };
                egui::ComboBox::from_id_salt("qwen_smooth_level")
                    .selected_text(body(selected))
                    .width(w)
                    .truncate()
                    .show_ui(ui, |ui| {
                        for v in [QWEN_SMOOTH_LEVEL_DEFAULT, 1, 2, 3, 4] {
                            ui.selectable_value(
                                &mut self.edit.options.qwen_smooth_level,
                                v,
                                level_label(v),
                            );
                        }
                    });
            });
        });
        ui.add_space(2.0);
        form_row(ui, "润色指令", p, |ui, w| {
            ui.add_enabled_ui(smooth_on, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.edit.options.qwen_smooth_prompt)
                        .desired_width(w)
                        .min_size(egui::vec2(w, FORM_CTRL_H))
                        .margin(Margin::symmetric(10, 7))
                        .hint_text("可选：一句话描述润色要求（如去掉重复并保留原数字）"),
                );
            });
        });
        let tip = if !is_4 {
            "润色档位与润色指令仅千问 4.0 流式模型支持，当前模型不会发送"
        } else if !self.edit.options.smooth {
            "开启上方「口语顺滑」后生效；当前不会发送润色档位或润色指令"
        } else if prompt_non_blank {
            "已填润色指令：识别时只发 smooth_prompt、不发 smooth_level（官方两者互斥）"
        } else {
            "档位与润色指令二选一；1~4 档具体轻重差异请以百炼官方文档或实测为准"
        };
        ui.label(small(tip).color(p.muted));
    }

    /// 个人词典下面的「历史记录」：固定高度的内部滚动列表（记录再多也不撑高页面），
    /// 每条显示时间、耗时、文字和「复制」按钮；右上角「清空」带确认框。
    fn history_section(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let entries = self.shared.history().entries();
        let today = history::today_local();

        let desc = format!("共 {} 条", entries.len());
        if card_header_action(
            ui,
            p,
            "历史记录",
            &desc,
            "清空",
            CLEAR_BTN_W,
            !entries.is_empty(),
            "",
        ) {
            self.history_clear_confirm = true;
        }

        if entries.is_empty() {
            egui::Frame::new()
                .fill(p.field)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(R_CTRL))
                .inner_margin(Margin::symmetric(16, 20))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        let (icon_rect, _) =
                            ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
                        paint_clock_icon(ui.painter(), icon_rect.center(), 9.0, p.muted);
                        ui.add_space(4.0);
                        ui.label(bold_body("还没有历史记录").color(p.text));
                        ui.add_space(2.0);
                        ui.label(small("按住快捷键说一句话，这里会自动记下来。").color(p.muted));
                    });
                });
            return;
        }

        // 把页面里剩下的竖向空间全部给历史列表：列表一直延伸到底部，
        // 不再在卡片下面留一大截空白。扣掉卡片底部内边距和一点余量。
        // 窗口太矮时保底 HISTORY_LIST_MIN_H，页面整体滚动仍能看全。
        let list_h = (ui.available_height() - CARD_BOTTOM_PAD).max(HISTORY_LIST_MIN_H);
        ui.push_id("history_list", |ui| {
            // 虚拟滚动：只排版/绘制当前可见的几行（500 条历史时省掉屏幕外几百条的排版
            // 缓存与字形栅格化，外观与滚动范围不变）。行高/间距与 history_entry 固定一致。
            ui.spacing_mut().item_spacing.y = HISTORY_ROW_GAP;
            egui::ScrollArea::vertical()
                .max_height(list_h)
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .show_rows(ui, HISTORY_ROW_H, entries.len(), |ui, range| {
                    for entry in &entries[range] {
                        if history_entry(ui, p, entry, &today) {
                            match crate::clipboard::write_text_verified(&entry.text) {
                                Ok(true) => {
                                    self.set_status(true, "已复制到剪贴板，按 Ctrl+V 即可粘贴")
                                }
                                Ok(false) => self.set_status(
                                    false,
                                    "复制没成功：剪贴板内容回读不一致，请再点一次",
                                ),
                                Err(e) => self.set_status(false, format!("复制失败：{e:#}")),
                            }
                        }
                    }
                });
        });
    }

    /// 「清空历史记录」确认框：误点一下不会把几百条记录直接删光
    fn history_clear_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.history_clear_confirm {
            return;
        }
        enum Choice {
            Clear,
            Cancel,
        }
        let count = self.shared.history().entries().len();
        let mut choice = None;
        let modal = egui::Modal::new(egui::Id::new("bbvoxi_history_clear_confirm"))
            .frame(modal_frame(ctx, p))
            .show(ctx, |ui| {
                ui.set_width(300.0);
                ui.label(heading("清空历史记录？").color(p.text));
                ui.add_space(6.0);
                ui.label(
                    body(format!("会删掉全部 {count} 条识别历史，删了找不回来。")).color(p.muted),
                );
                vspace(ui, 12.0);
                modal_footer(ui, 72.0 + 8.0 + 64.0, |ui| {
                    if ghost_button(ui, p, "取消").clicked() {
                        choice = Some(Choice::Cancel);
                    }
                    if soft_danger_button(ui, p, "清空", 64.0, 32.0, count > 0).clicked() {
                        choice = Some(Choice::Clear);
                    }
                });
            });
        // 点背后空白 / 按 Esc = 取消
        if modal.should_close() && choice.is_none() {
            choice = Some(Choice::Cancel);
        }
        match choice {
            Some(Choice::Clear) => {
                self.shared.repaint();
                self.history_clear_confirm = false;
                match self.shared.history().clear() {
                    Ok(()) => self.set_status(true, "历史记录已清空"),
                    Err(e) => self.set_status(false, format!("清空历史记录失败，原记录仍在：{e}")),
                }
            }
            Some(Choice::Cancel) => self.history_clear_confirm = false,
            None => {}
        }
    }

    /// 性能统计页「全部清除」确认框：防误触，确认后只清对应卡片的数据。
    fn perf_clear_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(kind) = self.perf_clear_confirm else {
            return;
        };
        enum Choice {
            Clear,
            Cancel,
        }
        let (title, desc) = match kind {
            PerfClearKind::Usage => (
                "清空使用时长与费用数据？",
                "会清空全部服务商的使用时长、已填单价、累计识别条数与字数；不会动「语音识别性能」、历史记录和设置。清空后找不回来。",
            ),
            PerfClearKind::Performance => (
                "清空语音识别性能数据？",
                "会清空全部服务商的成功/失败次数、响应时间、成功率以及最近一次识别失败记录；不会动使用时长、单价和累计识别条数/字数。清空后找不回来。",
            ),
        };
        let mut choice = None;
        let modal = egui::Modal::new(egui::Id::new("bbvoxi_perf_clear_confirm"))
            .frame(modal_frame(ctx, p))
            .show(ctx, |ui| {
                ui.set_width(330.0);
                ui.label(heading(title).color(p.text));
                ui.add_space(6.0);
                ui.label(body(desc).color(p.muted));
                vspace(ui, 12.0);
                modal_footer(ui, 72.0 + 8.0 + 84.0, |ui| {
                    if ghost_button(ui, p, "取消").clicked() {
                        choice = Some(Choice::Cancel);
                    }
                    if soft_danger_button(ui, p, "全部清除", 84.0, 32.0, true).clicked() {
                        choice = Some(Choice::Clear);
                    }
                });
            });
        // 点背后空白 / 按 Esc = 取消
        if modal.should_close() && choice.is_none() {
            choice = Some(Choice::Cancel);
        }
        match choice {
            Some(Choice::Clear) => {
                self.perf_clear_confirm = None;
                match kind {
                    PerfClearKind::Usage => match self.shared.perf().clear_usage() {
                        Ok(()) => {
                            self.perf_price_inputs.clear();
                            self.shared.repaint();
                            self.set_status(true, "已清空服务商使用时长与费用估算数据");
                        }
                        Err(e) => {
                            self.set_status(false, format!("清空使用统计失败，原数据仍在：{e}"))
                        }
                    },
                    PerfClearKind::Performance => match self.shared.perf().clear_performance() {
                        Ok(()) => {
                            self.shared.repaint();
                            self.set_status(true, "已清空语音识别性能数据");
                        }
                        Err(e) => {
                            self.set_status(false, format!("清空识别性能失败，原数据仍在：{e}"))
                        }
                    },
                }
            }
            Some(Choice::Cancel) => self.perf_clear_confirm = None,
            None => {}
        }
    }

    /// 系统设置页：三张独立卡片——「录音悬浮条」「快捷键与设备」「启动与外观」。
    /// 模型专属的识别设置统一放在「识别选项」页里按当前服务商显示。
    fn general_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        card(p, ui, |ui, p| {
            card_header(
                ui,
                p,
                "录音悬浮条",
                "屏幕底部的胶囊音量条与计时，可拖动或锁定",
            );
            self.overlay_section(ui, p);
        });
        vspace(ui, CARD_GAP);
        card(p, ui, |ui, p| {
            card_header(ui, p, "快捷键与设备", "快捷键、持久输入、麦克风与提示音");
            self.hotkey_row(ui, p);
            sep(ui, p);
            self.persistent_section(ui, p);
            sep(ui, p);
            self.mic_row(ui, p);
            sep(ui, p);
            self.sound_rows(ui, p);
        });
        vspace(ui, CARD_GAP);
        card(p, ui, |ui, p| {
            card_header(ui, p, "启动与外观", "开机自启与界面主题");
            self.autostart_row(ui, p);
            sep(ui, p);
            self.theme_row(ui, p);
        });
    }

    /// 性能统计页（v1.9.0）：四张卡片——「服务商使用时长与费用」「识别性能」「麦克风状态」「最近一次识别失败」。
    fn perf_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // 只在停在本页时才做空闲麦克风探测（只读设备信息，不打开采集流），
        // 当前生效的麦克风选择变了就重测一次（拔出/换设备能及时反映）。
        // 用「已保存生效」的共享配置来判断：诊断的是实际录音会用的那台设备。
        let selected_mic = self
            .shared_cfg
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .options
            .mic_device
            .trim()
            .to_string();
        if self.perf_mic_probe.is_none()
            || self.perf_mic_probed_for.as_deref() != Some(selected_mic.as_str())
        {
            self.perf_mic_probe = Some(audio::probe_selected(&selected_mic));
            self.perf_mic_probed_for = Some(selected_mic);
        }

        // 识别性能卡片默认停在「当前正在使用的服务商」（主人确认的口径）
        if self.perf_recog_provider.is_none() {
            let current = self
                .shared_cfg
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .provider;
            self.perf_recog_provider = Some(Some(current));
        }

        // 两张卡片各自按所选时间范围取数（「全部」直接读历史总计）
        let usage_stats = self.shared.perf().window(self.perf_range);
        let recog_stats = self.shared.perf().window(self.perf_recog_range);
        // 「最近一次识别失败」与时间范围无关，仍取全部快照
        let snap = self.shared.perf().snapshot();

        self.perf_usage_card(ui, p, &usage_stats);
        vspace(ui, CARD_GAP);
        self.perf_recognize_card(ui, p, &recog_stats);
        vspace(ui, CARD_GAP);
        self.perf_mic_card(ui, p);
        vspace(ui, CARD_GAP);
        self.perf_failure_card(ui, p, &snap);
    }

    /// 把磁盘里已保存的单价同步进输入框：
    /// - 新出现的模型：填上已保存的单价（没有就是空）
    /// - 已被统计移除的模型：清掉草稿
    /// - 已有草稿的模型：不覆盖（用户正在输入）
    fn sync_perf_price_inputs(&mut self) {
        let snap = self.shared.perf().snapshot();
        let known: std::collections::HashSet<(Provider, String)> = snap
            .models
            .iter()
            .map(|m| (m.provider, m.model.clone()))
            .collect();
        self.perf_price_inputs.retain(|k, _| known.contains(k));
        for m in &snap.models {
            let key = (m.provider, m.model.clone());
            self.perf_price_inputs.entry(key).or_insert_with(|| {
                m.price_per_hour
                    .map(perf::format_price_value)
                    .unwrap_or_default()
            });
        }
    }

    /// 磁盘里已保存单价的输入框文字（没有或未设置 = 空串）。
    fn saved_price_text(&self, provider: Provider, model: &str) -> String {
        self.shared
            .perf()
            .snapshot()
            .models
            .iter()
            .find(|m| m.provider == provider && m.model == model)
            .and_then(|m| m.price_per_hour)
            .map(perf::format_price_value)
            .unwrap_or_default()
    }

    /// 保存某一行单价输入框的文字到性能统计文件，并同步界面状态。
    fn commit_perf_price(&mut self, provider: Provider, model: &str, text: &str) {
        match perf::parse_price(text) {
            PriceInput::Unset => match self.shared.perf().set_price(provider, model, None) {
                Ok(()) => self.set_status(true, "已清除该模型单价（按未设置处理）"),
                Err(e) => {
                    // 写盘失败已回滚内存：输入框也要退回磁盘里的旧值，不能显示一个没保存的数
                    let saved = self.saved_price_text(provider, model);
                    self.perf_price_inputs
                        .insert((provider, model.to_string()), saved);
                    self.set_status(false, format!("保存单价失败：{e}"));
                }
            },
            PriceInput::Valid(price) => {
                match self.shared.perf().set_price(provider, model, Some(price)) {
                    Ok(()) => self.set_status(true, "单价已保存，预估费用已重新计算"),
                    Err(e) => {
                        let saved = self.saved_price_text(provider, model);
                        self.perf_price_inputs
                            .insert((provider, model.to_string()), saved);
                        self.set_status(false, format!("保存单价失败：{e}"));
                    }
                }
            }
            PriceInput::Invalid => {
                // 非法输入不落盘：写回磁盘里的旧值，并提示原因
                let saved = self.saved_price_text(provider, model);
                self.perf_price_inputs
                    .insert((provider, model.to_string()), saved);
                self.set_status(false, "单价必须是不小于 0 的数字（例如 2.5），已恢复原值");
            }
        }
        self.shared.repaint();
    }

    // —— 性能统计页：卡片一：服务商使用时长与费用 ——

    fn perf_usage_card(&mut self, ui: &mut egui::Ui, p: &Palette, stats: &perf::WindowStats) {
        // 本帧操作先攒下来，渲染完再统一处理，避免在闭包里同时借用 self
        let mut provider_changed: Option<Option<Provider>> = None;
        let mut range_changed: Option<TimeRange> = None;
        let mut price_commits: Vec<(Provider, String, String)> = Vec::new();
        let filtered = perf::filter_models(&stats.models, self.perf_provider);
        let summary = perf::summarize(&filtered);
        let range = self.perf_range;
        let mut clear_clicked = false;

        card(p, ui, |ui, p| {
            if perf_card_header_action(
                ui,
                p,
                "服务商使用时长与费用估算",
                "按「服务商 + 模型」统计提交给语音服务的音频时长、识别条数与字数",
                "全部清除",
            ) {
                clear_clicked = true;
            }

            // 「服务商」下拉 + 时间范围四选一（日/周/月/全部），同一行排布
            let mut current = self.perf_provider;
            let mut range_now = range;
            perf_scope_row(ui, p, "perf_provider", &mut current, &mut range_now);
            if current != self.perf_provider {
                provider_changed = Some(current);
            }
            if range_now != range {
                range_changed = Some(range_now);
            }
            ui.add_space(8.0);

            // 汇总信息：四项（时长 / 已设价模型 / 预估费用 / 未设价模型）
            perf_summary_row(ui, p, range, &summary);
            ui.add_space(6.0);

            if filtered.is_empty() {
                wrap_label(
                    ui,
                    small(format!(
                        "{}内还没有模型使用记录。按住快捷键说一句话（或点「测试识别」）后，这里会按实际使用的服务商和模型自动累计。",
                        range.hint()
                    ))
                    .color(p.muted),
                );
            } else {
                perf_model_table(
                    ui,
                    p,
                    &filtered,
                    &mut self.perf_price_inputs,
                    &mut price_commits,
                );
            }

            ui.add_space(6.0);
            wrap_label(
                ui,
                small("说明：时长按实际提交给语音服务的音频计（不含连接与等待时间），结果以服务商官方账单为准；此处只是按你填写的单价做的估算，不包含最低计费时长、按次收费、连接时长收费等规则。")
                    .color(p.muted),
            );
        });

        // 卡片外统一处理本帧操作
        if clear_clicked {
            self.perf_clear_confirm = Some(PerfClearKind::Usage);
        }
        if let Some(next) = provider_changed {
            self.perf_provider = next;
        }
        if let Some(next) = range_changed {
            self.perf_range = next;
        }
        for (provider, model, text) in price_commits {
            self.commit_perf_price(provider, &model, &text);
        }
    }

    // —— 性能统计页：卡片二：识别性能 ——

    fn perf_recognize_card(&mut self, ui: &mut egui::Ui, p: &Palette, stats: &perf::WindowStats) {
        // 卡内操作先攒下来，渲染完再处理（避免闭包里借用 self）
        let mut provider_changed: Option<Option<Provider>> = None;
        let mut range_changed: Option<TimeRange> = None;
        let selected = self.perf_recog_provider.flatten();
        let range = self.perf_recog_range;
        let st = stats.stats_for(selected);
        let effective = st.effective_tasks();
        let rate = match st.success_rate() {
            Some(r) => format!("{:.1}%", r * 100.0),
            None => "—".to_string(),
        };
        let first_avg = match st.first_response_avg_ms {
            Some(ms) => format!("{:.0} 毫秒", ms),
            None => "—".to_string(),
        };
        let final_avg = match st.final_response_avg_ms {
            Some(ms) => format!("{:.0} 毫秒", ms),
            None => "—".to_string(),
        };
        let scope_hint = match selected {
            None => format!("{}：不含 Esc 取消；响应时间只算成功任务", range.hint()),
            Some(pr) => format!(
                "{} · 只统计{}；响应时间只算识别成功的任务",
                range.hint(),
                pr.short_label()
            ),
        };
        let mut clear_clicked = false;

        card(p, ui, |ui, p| {
            if perf_card_header_action(ui, p, "语音识别性能", &scope_hint, "全部清除") {
                clear_clicked = true;
            }
            let mut current = selected;
            let mut range_now = range;
            perf_scope_row(ui, p, "perf_recog_provider", &mut current, &mut range_now);
            if current != selected {
                provider_changed = Some(current);
            }
            if range_now != range {
                range_changed = Some(range_now);
            }
            ui.add_space(8.0);
            per_metric_grid(
                ui,
                p,
                &[
                    (
                        "累计识别次数",
                        effective.to_string(),
                        "成功 + 失败，不含取消",
                    ),
                    ("成功识别次数", st.successes.to_string(), "返回了有效文字"),
                    (
                        "失败识别次数",
                        st.failures.to_string(),
                        "含空结果与连接失败",
                    ),
                    ("识别成功率", rate, "成功 ÷ 有效任务"),
                    ("平均首次响应", first_avg, "开始 → 首个结果"),
                    ("平均最终响应", final_avg, "结束 → 最终结果"),
                ],
            );
        });

        if clear_clicked {
            self.perf_clear_confirm = Some(PerfClearKind::Performance);
        }
        if let Some(next) = provider_changed {
            self.perf_recog_provider = Some(next);
        }
        if let Some(next) = range_changed {
            self.perf_recog_range = next;
        }
    }

    // —— 性能统计页：卡片三：麦克风状态 ——

    fn perf_mic_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let snap = self.shared.snapshot();
        let probe = self
            .perf_mic_probe
            .clone()
            .unwrap_or(Err(audio::ProbeError::ConfigUnreadable("尚未探测".into())));
        let diagnosis = audio::diagnose_mic(
            snap.recording,
            snap.mic_active.as_ref(),
            &probe,
            snap.mic_fault.as_ref(),
        );
        let level_now = if snap.recording {
            self.shared.level_now()
        } else {
            0.0
        };
        let mut refresh_clicked = false;

        card(p, ui, |ui, p| {
            card_header(
                ui,
                p,
                "麦克风状态",
                "未在录音时只读取设备信息，不会打开第二个采集流",
            );
            let state_color = match diagnosis.state {
                audio::MicState::Normal => p.ok,
                audio::MicState::NotSelected | audio::MicState::Unavailable => p.warn,
                audio::MicState::StartFailed | audio::MicState::CaptureError => p.danger,
            };
            // 状态行：标签与值对齐到其它 kv 行同一列；右侧「刷新」按钮
            let total = ui.available_width().max(120.0);
            let (row_rect, _) =
                ui.allocate_exact_size(egui::vec2(total, 30.0), egui::Sense::hover());
            let painter = ui.painter().clone();
            let font = egui::FontId::proportional(13.0);
            let label_g = painter.layout_no_wrap("当前状态".to_owned(), font.clone(), p.muted);
            let value_g = painter.layout_no_wrap(
                diagnosis.state.label().to_owned(),
                bold_font(13.0),
                state_color,
            );
            let cy = row_rect.center().y;
            selectable_galley(
                ui,
                egui::pos2(row_rect.left(), cy - label_g.size().y / 2.0),
                label_g,
            );
            selectable_galley(
                ui,
                egui::pos2(
                    row_rect.left() + PERF_KV_LABEL_W + PERF_KV_GAP,
                    cy - value_g.size().y / 2.0,
                ),
                value_g,
            );
            // 刷新按钮贴右边缘，与状态行垂直居中
            let btn_w = 68.0;
            let btn_rect = egui::Rect::from_min_size(
                egui::pos2(row_rect.right() - btn_w, cy - FORM_CTRL_H / 2.0),
                egui::vec2(btn_w, FORM_CTRL_H),
            );
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(btn_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            if secondary_button(&mut child, p, "刷新", btn_w, FORM_CTRL_H).clicked() {
                refresh_clicked = true;
            }
            ui.add_space(2.0);
            per_kv_row(ui, p, "当前麦克风", &diagnosis.device_name);
            let rate_text = match (diagnosis.sample_rate, diagnosis.channels) {
                (Some(rate), Some(ch)) => format!("{rate} Hz · {ch} 声道"),
                _ => "—".to_string(),
            };
            per_kv_row(ui, p, "采样率 / 声道", &rate_text);
            ui.add_space(2.0);
            // 诊断说明：与 kv 行的值对齐到同一列
            perf_note(ui, p, &diagnosis.detail);
            ui.add_space(6.0);

            // 输入音量：标签 / 音量条 / 状态文字都对齐到 kv 行同一列
            let total = ui.available_width().max(120.0);
            let (row_rect, _) =
                ui.allocate_exact_size(egui::vec2(total, 20.0), egui::Sense::hover());
            let painter = ui.painter().clone();
            let label_g = painter.layout_no_wrap("输入音量".to_owned(), font.clone(), p.muted);
            let cy = row_rect.center().y;
            selectable_galley(
                ui,
                egui::pos2(row_rect.left(), cy - label_g.size().y / 2.0),
                label_g,
            );
            let bar_x = row_rect.left() + PERF_KV_LABEL_W + PERF_KV_GAP;
            let bar_w = 160.0;
            let track =
                egui::Rect::from_min_size(egui::pos2(bar_x, cy - 4.0), egui::vec2(bar_w, 8.0));
            painter.rect_filled(track, CornerRadius::same(4), p.field);
            let (percent, phrase, phrase_color) = if snap.recording {
                let level = audio::mic_level_percent(level_now);
                (level, audio::level_phrase(level), state_color)
            } else {
                (0, "未在录音，读不到实时音量", p.muted)
            };
            let frac = (percent as f32 / 100.0).clamp(0.0, 1.0);
            if frac > 0.0 {
                let mut fill = track;
                fill.set_width(track.width() * frac);
                painter.rect_filled(fill, CornerRadius::same(4), phrase_color);
            }
            painter.rect_stroke(
                track,
                CornerRadius::same(4),
                Stroke::new(1.0, p.border),
                egui::StrokeKind::Inside,
            );
            let phrase_g = painter.layout_no_wrap(phrase.to_owned(), font.clone(), phrase_color);
            selectable_galley(
                ui,
                egui::pos2(bar_x + bar_w + 10.0, cy - phrase_g.size().y / 2.0),
                phrase_g,
            );
        });

        if refresh_clicked {
            self.refresh_mics();
            let selected_mic = self
                .shared_cfg
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .options
                .mic_device
                .trim()
                .to_string();
            self.perf_mic_probe = Some(audio::probe_selected(&selected_mic));
            self.perf_mic_probed_for = Some(selected_mic);
            self.shared.clear_mic_fault();
            self.set_status(true, "麦克风状态已刷新");
        }
    }

    // —— 性能统计页：卡片四：最近一次识别失败 ——

    fn perf_failure_card(&mut self, ui: &mut egui::Ui, p: &Palette, snap: &perf::PerfSnapshot) {
        card(p, ui, |ui, p| {
            card_header(
                ui,
                p,
                "最近一次识别失败",
                "只保留最近一条真正发生的失败，新错误覆盖旧错误；敏感凭据已脱敏",
            );
            match &snap.last_failure {
                None => {
                    ui.label(small("暂无识别失败记录").color(p.muted));
                }
                Some(f) => {
                    per_kv_row(ui, p, "失败时间", &f.at);
                    per_kv_row(ui, p, "服务商", f.provider.short_label());
                    per_kv_row(ui, p, "模型", &f.model);
                    per_kv_row(ui, p, "失败原因", &f.reason);
                    ui.add_space(4.0);
                    perf_note(ui, p, &format!("这通常意味着：{}", f.explanation));
                }
            }
        });
    }

    // —— 插件管理页（v1.10.0）：本地插件列表、启用/禁用、权限、安装/更新/卸载 ——

    /// 插件管理页。两张卡片：「插件管理」说明与操作 + 「已安装插件」列表；
    /// 点击卡片里的「详情」进入插件详情页（含通用「插件语音输入」设置）。
    ///
    /// 所有状态都取自 `PluginManager` 快照，界面不自己判断「运行/空闲」；
    /// 没有安装任何插件时显示空态，不启动任何进程。
    fn plugins_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        enum PluginsAction {
            Refresh,
            Install,
            Toggle(String, bool),
            Start(String),
            Stop(String),
            Uninstall(String),
            OpenConfigDir(String),
            Health(String),
            OpenSettings(String),
            OpenDetail(String),
            CloseDetail,
        }
        // 回收已自行退出的插件实例（崩溃/被外部结束）并同步空转为「空闲」；
        // 纯内存状态检查，不启动/不发送任何东西。
        if self.plugins.reap_exited() {
            self.shared.repaint();
        }
        let mut action: Option<PluginsAction> = None;
        let list = self.plugins.list();
        let running = self.plugins.running_count();
        let enabled_count = list.iter().filter(|p| p.enabled).count();

        // 详情页：显示选中插件的详情 + 通用「插件语音输入」设置卡片
        let detail = self
            .plugin_detail_id
            .as_ref()
            .and_then(|id| list.iter().find(|p| &p.id == id).cloned());
        if let Some(info) = detail {
            card(p, ui, |ui, p| {
                card_header(
                    ui,
                    p,
                    "插件详情",
                    "插件运行状态与通用「插件语音输入」设置（与具体插件无关，不绑定插件 ID）",
                );
                ui.horizontal(|ui| {
                    if secondary_button(ui, p, "返回插件列表", 100.0, FORM_CTRL_H).clicked() {
                        action = Some(PluginsAction::CloseDetail);
                    }
                    ui.label(bold_body(&info.name).color(p.text));
                    ui.label(small(format!("v{} ｜ {}", info.version, info.id)).color(p.muted));
                });
                if let Some(err) = &info.error {
                    wrap_label(ui, small(format!("错误：{err}")).color(p.danger));
                }
            });
            vspace(ui, CARD_GAP);
            self.plugin_voice_card(ui, p);
        } else {
            card(p, ui, |ui, p| {
                card_header(
                    ui,
                    p,
                    "插件管理",
                    "独立进程运行的本地扩展（默认不启动；按需启动、空闲自动退出；插件异常不影响主程序）",
                );
                wrap_label(
                    ui,
                    small("插件程序放在程序目录的 plugins\\<插件ID>\\，用户配置独立存在 %APPDATA%\\BBVoxi\\plugins\\<插件ID>\\（更新不覆盖配置）。")
                        .color(p.muted),
                );
                ui.add_space(8.0);
                // 操作行：左边两个等宽按钮、右边统计摘要，整行垂直居中；太窄时统计自动换到下一行
                let summary = format!(
                    "共 {} 个 · 已启用 {} · 运行中 {}",
                    list.len(),
                    enabled_count,
                    running
                );
                let summary_w = text_width(ui, &summary, egui::TextStyle::Small);
                let row_w = ui.available_width();
                let buttons_w = PLUGIN_TOP_BTN_W * 2.0 + ui.spacing().item_spacing.x;
                let inline_summary = row_w >= buttons_w + 12.0 + summary_w;
                ui.horizontal(|ui| {
                    if secondary_button(ui, p, "刷新插件列表", PLUGIN_TOP_BTN_W, FORM_CTRL_H)
                        .clicked()
                    {
                        action = Some(PluginsAction::Refresh);
                    }
                    if primary_button(ui, p, "安装本地插件", PLUGIN_TOP_BTN_W, FORM_CTRL_H)
                        .clicked()
                    {
                        action = Some(PluginsAction::Install);
                    }
                    if inline_summary {
                        push_to_end(ui, summary_w);
                        ui.label(small(&summary).color(p.muted));
                    }
                });
                if !inline_summary {
                    ui.add_space(2.0);
                    ui.label(small(&summary).color(p.muted));
                }
                if let Some(msg) = &self.plugin_notice {
                    ui.add_space(8.0);
                    egui::Frame::new()
                        .fill(blend_over(p.card, p.accent, 0.08))
                        .stroke(Stroke::new(1.0, blend_over(p.border, p.accent, 0.35)))
                        .corner_radius(CornerRadius::same(R_CTRL))
                        .inner_margin(Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            wrap_label(ui, small(msg).color(p.accent));
                        });
                }
                ui.add_space(8.0);
                wrap_label(
                    ui,
                    small("权限在启用插件时由你确认授予；插件只能接收自己订阅并获授权的事件。独立进程只是故障隔离，不是操作系统级安全沙箱。")
                        .color(p.muted),
                );
            });
            vspace(ui, CARD_GAP);

            card(p, ui, |ui, p| {
                card_header(
                    ui,
                    p,
                    "已安装插件",
                    "启用插件后可在「详情」里查看并设置通用的插件语音输入；普通语音快捷键始终只输出原文",
                );
                if list.is_empty() {
                    wrap_label(
                        ui,
                        small("还没有安装插件。点上方「安装本地插件」选择包含 plugin.json 的插件目录即可安装。")
                            .color(p.muted),
                    );
                    return;
                }
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    for info in &list {
                        ui.push_id(("plugin_row", &info.id), |ui| {
                            egui::Frame::new()
                                .fill(p.field)
                                .stroke(Stroke::new(1.0, p.border))
                                .corner_radius(CornerRadius::same(R_CTRL))
                                .inner_margin(Margin::symmetric(12, 10))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.spacing_mut().item_spacing.y = 6.0;
                                    // 标题行：名称 + 版本在左，状态胶囊靠右，整行垂直居中
                                    let (state_color, state_text) =
                                        plugin_state_view(&info.state, p);
                                    ui.horizontal(|ui| {
                                        ui.label(bold_body(&info.name).color(p.text));
                                        ui.label(
                                            small(format!("v{}", info.version)).color(p.muted),
                                        );
                                        let pill_w = status_pill_width(ui, state_text);
                                        push_to_end(ui, pill_w);
                                        status_pill(ui, p, state_color, state_text);
                                    });
                                    if !info.description.is_empty() {
                                        wrap_label(ui, small(&info.description).color(p.muted));
                                    }
                                    ui.add_space(2.0);
                                    // 元信息：键值两色对齐、两列排布
                                    plugin_meta_grid(ui, p, info);
                                    // 权限：中文权限标签 + 授予状态（已授予绿色、未授权灰色）
                                    if !info.permissions.is_empty() {
                                        plugin_permissions_row(ui, p, info);
                                    }
                                    if let Some(err) = &info.error {
                                        wrap_label(
                                            ui,
                                            small(format!("错误：{err}")).color(p.danger),
                                        );
                                    }
                                    // 运行信息：PID / 在途任务
                                    if let Some(pid) = info.pid {
                                        wrap_label(
                                            ui,
                                            small(format!(
                                                "进程 PID：{pid} ｜ 在途任务：{}",
                                                info.in_flight
                                            ))
                                            .color(p.muted),
                                        );
                                    }
                                    ui.add_space(4.0);
                                    // 信息区与操作区之间用细线分隔，层次更清楚
                                    let (line_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 1.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().rect_filled(
                                        line_rect,
                                        CornerRadius::same(0),
                                        p.border,
                                    );
                                    ui.add_space(4.0);
                                    // 第一行：运行状态相关操作（等宽对齐）
                                    ui.horizontal(|ui| {
                                        let can_toggle =
                                            info.state != crate::plugins::PluginState::Incompatible;
                                        if info.enabled {
                                            if secondary_button(
                                                ui,
                                                p,
                                                "禁用",
                                                PLUGIN_STATE_BTN_W,
                                                FORM_CTRL_H,
                                            )
                                            .clicked()
                                            {
                                                action = Some(PluginsAction::Toggle(
                                                    info.id.clone(),
                                                    false,
                                                ));
                                            }
                                        } else if ui
                                            .add_enabled_ui(can_toggle, |ui| {
                                                primary_button(
                                                    ui,
                                                    p,
                                                    "启用…",
                                                    PLUGIN_STATE_BTN_W,
                                                    FORM_CTRL_H,
                                                )
                                            })
                                            .inner
                                            .clicked()
                                        {
                                            action =
                                                Some(PluginsAction::Toggle(info.id.clone(), true));
                                        }
                                        let live = info.enabled
                                            && matches!(
                                                info.state,
                                                crate::plugins::PluginState::Running
                                                    | crate::plugins::PluginState::Idle
                                            );
                                        if live
                                            && secondary_button(
                                                ui,
                                                p,
                                                "停止",
                                                PLUGIN_STATE_BTN_W,
                                                FORM_CTRL_H,
                                            )
                                            .clicked()
                                        {
                                            action = Some(PluginsAction::Stop(info.id.clone()));
                                        }
                                        if info.enabled
                                            && matches!(
                                                info.state,
                                                crate::plugins::PluginState::Available
                                                    | crate::plugins::PluginState::Stopped
                                                    | crate::plugins::PluginState::Faulted
                                            )
                                            && secondary_button(
                                                ui,
                                                p,
                                                "启动",
                                                PLUGIN_STATE_BTN_W,
                                                FORM_CTRL_H,
                                            )
                                            .clicked()
                                        {
                                            action = Some(PluginsAction::Start(info.id.clone()));
                                        }
                                        if live
                                            && secondary_button(
                                                ui,
                                                p,
                                                "健康检查",
                                                PLUGIN_STATE_BTN_W,
                                                FORM_CTRL_H,
                                            )
                                            .clicked()
                                        {
                                            action = Some(PluginsAction::Health(info.id.clone()));
                                        }
                                        if secondary_button(
                                            ui,
                                            p,
                                            "详情",
                                            PLUGIN_STATE_BTN_W,
                                            FORM_CTRL_H,
                                        )
                                        .clicked()
                                        {
                                            action =
                                                Some(PluginsAction::OpenDetail(info.id.clone()));
                                        }
                                    });
                                    // 第二行：设置/目录靠左，「卸载…」危险按钮单独靠右
                                    ui.horizontal(|ui| {
                                        if info.has_settings
                                            && secondary_button(
                                                ui,
                                                p,
                                                "插件设置",
                                                PLUGIN_TOOL_BTN_W,
                                                FORM_CTRL_H,
                                            )
                                            .clicked()
                                        {
                                            action =
                                                Some(PluginsAction::OpenSettings(info.id.clone()));
                                        }
                                        if secondary_button(
                                            ui,
                                            p,
                                            "打开配置目录",
                                            PLUGIN_TOOL_BTN_W,
                                            FORM_CTRL_H,
                                        )
                                        .clicked()
                                        {
                                            action =
                                                Some(PluginsAction::OpenConfigDir(info.id.clone()));
                                        }
                                        push_to_end(ui, PLUGIN_DANGER_BTN_W);
                                        if soft_danger_button(
                                            ui,
                                            p,
                                            "卸载…",
                                            PLUGIN_DANGER_BTN_W,
                                            FORM_CTRL_H,
                                            true,
                                        )
                                        .clicked()
                                        {
                                            action =
                                                Some(PluginsAction::Uninstall(info.id.clone()));
                                        }
                                    });
                                });
                        });
                    }
                });
            });
        }

        match action {
            Some(PluginsAction::Refresh) => {
                self.plugins.refresh();
                self.plugin_notice = Some("已重新扫描插件目录".into());
                self.set_status(true, "插件列表已刷新");
            }
            Some(PluginsAction::Install) => {
                if let Some(dir) = pick_plugin_folder() {
                    self.plugin_install_confirm = Some(dir);
                }
            }
            Some(PluginsAction::OpenDetail(id)) => {
                self.plugin_detail_id = Some(id);
                self.plugin_hotkey_error = None;
                self.plugin_hotkey_candidate = None;
            }
            Some(PluginsAction::CloseDetail) => {
                self.plugin_detail_id = None;
                self.end_capture();
            }
            Some(PluginsAction::Toggle(id, true)) => {
                self.plugin_enable_confirm = Some(id);
            }
            Some(PluginsAction::Toggle(id, false)) => {
                // 禁用会停掉运行中的进程（可能等几秒）：放后台线程，避免 UI 卡住
                let off_id = id.clone();
                self.plugin_notice = Some(format!("正在禁用插件 {id}…"));
                self.plugins.spawn_op("disable", move |mgr| {
                    match mgr.set_enabled(&off_id, false, None) {
                        Ok(_) => format!("已禁用插件 {off_id}（运行中的进程已停止，用户配置保留）"),
                        Err(e) => format!("禁用失败：{e}"),
                    }
                });
            }
            Some(PluginsAction::Start(id)) => {
                self.plugins.start_async(&id);
                self.plugin_notice = Some(format!("正在启动插件 {id}…"));
            }
            Some(PluginsAction::Stop(id)) => {
                // 停止可能要等插件退出甚至强杀（最多几秒）：放后台线程，UI 帧不卡
                let stop_id = id.clone();
                self.plugin_notice = Some(format!("正在停止插件 {id}…"));
                self.plugins
                    .spawn_op("stop", move |mgr| match mgr.stop(&stop_id) {
                        Ok(_) => format!("已停止插件 {stop_id}（启用状态与配置保留）"),
                        Err(e) => format!("停止失败：{e}"),
                    });
            }
            Some(PluginsAction::Health(id)) => {
                // 健康检查含 IPC 等待（最多 2 秒）：放后台线程，避免卡住界面
                let health_id = id.clone();
                self.plugin_notice = Some(format!("正在检查插件 {id}…"));
                self.plugins
                    .spawn_op("health", move |mgr| match mgr.health(&health_id) {
                        Ok(()) => format!("插件 {health_id} 健康检查通过"),
                        Err(e) => format!("插件 {health_id} 健康检查失败：{e}"),
                    });
            }
            Some(PluginsAction::OpenConfigDir(id)) => match self.plugins.config_dir_of(&id) {
                Some(dir) => {
                    if let Err(e) = open_folder(&dir) {
                        self.set_status(false, format!("打开插件配置目录失败：{e}"));
                    }
                }
                None => self.set_status(false, "该插件没有可用的配置目录"),
            },
            Some(PluginsAction::OpenSettings(id)) => match self.plugins.launch_settings(&id) {
                Ok(_pid) => {
                    let msg = format!(
                        "已打开插件 {id} 的设置窗口（设置窗口独立运行，关闭它不会退出主程序）"
                    );
                    self.plugin_notice = Some(msg.clone());
                    self.set_status(true, msg);
                }
                Err(e) => {
                    self.plugin_notice = Some(format!("打开插件设置失败：{e}"));
                    self.set_status(false, format!("打开插件设置失败：{e}"));
                }
            },
            Some(PluginsAction::Uninstall(id)) => {
                self.plugin_uninstall_confirm = Some((id, false));
            }
            None => {}
        }
        // 后台操作（停止/禁用/健康检查）完成后把结果提示取回来显示
        if let Some(msg) = self.plugins.take_op_notice() {
            self.set_status(!msg.contains("失败"), &msg);
            self.plugin_notice = Some(msg);
        }
    }

    /// 插件页的三个确认弹窗：启用授权、卸载、安装本地插件。
    fn plugin_dialogs(&mut self, ctx: &egui::Context, p: &Palette) {
        // 1) 启用授权确认框
        if let Some(id) = self.plugin_enable_confirm.clone() {
            let info = self.plugins.get(&id);
            let perms = info
                .as_ref()
                .map(|i| i.permissions.clone())
                .unwrap_or_default();
            let text_capable = info
                .as_ref()
                .is_some_and(|i| i.capabilities.iter().any(|c| c == "text_transform"));
            enum Choice {
                Enable,
                Cancel,
            }
            let mut choice = None;
            let modal = egui::Modal::new(egui::Id::new("bbvoxi_plugin_enable_confirm"))
                .frame(modal_frame(ctx, p))
                .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(heading("启用插件？").color(p.text));
                ui.add_space(6.0);
                let name = info.as_ref().map(|i| i.name.clone()).unwrap_or_else(|| id.clone());
                ui.label(body(format!("插件：{name}（{id}）")).color(p.text));
                ui.add_space(4.0);
                let perm_text = if perms.is_empty() {
                    "该插件未申请任何权限。".to_string()
                } else {
                    let labels: Vec<&str> =
                        perms.iter().map(|code| plugin_permission_label(code)).collect();
                    format!("该插件申请以下权限：\n• {}", labels.join("\n• "))
                };
                ui.label(body(perm_text).color(p.text));
                ui.add_space(6.0);
                ui.label(
                    small("启用后插件处于「可用」状态，不会立即启动进程；只有你手动启动/调用或触发它订阅的事件时才会启动独立子进程。卸载/禁用会释放进程；独立进程只是故障隔离，不是操作系统级安全沙箱。")
                        .color(p.muted),
                );
                if let Some(ms) = info.as_ref().map(|i| i.text_transform_timeout_ms) {
                    if text_capable {
                        ui.add_space(4.0);
                        ui.label(
                            small(format!(
                                "插件语音输入处理最长等待 {:.1} 秒（由插件清单声明，超过宿主上限按上限处理）：期间可按 Esc 取消，失败或超时会保留原始识别文字。",
                                ms as f64 / 1000.0
                            ))
                            .color(p.muted),
                        );
                    }
                }
                vspace(ui, 12.0);
                modal_footer(ui, 72.0 + 8.0 + 112.0, |ui| {
                    if ghost_button(ui, p, "取消").clicked() {
                        choice = Some(Choice::Cancel);
                    }
                    if primary_button(ui, p, "授权并启用", 112.0, 32.0).clicked() {
                        choice = Some(Choice::Enable);
                    }
                });
            });
            if modal.should_close() && choice.is_none() {
                choice = Some(Choice::Cancel);
            }
            match choice {
                Some(Choice::Enable) => {
                    self.plugin_enable_confirm = None;
                    match self.plugins.set_enabled(&id, true, None) {
                        Ok(_) => {
                            self.plugin_notice =
                                Some(format!("已启用插件 {id}（按需启动，尚未运行）"));
                            self.set_status(true, format!("已启用插件 {id}"));
                        }
                        Err(e) => {
                            self.plugin_notice = Some(format!("启用失败：{e}"));
                            self.set_status(false, format!("启用插件失败：{e}"));
                        }
                    }
                }
                Some(Choice::Cancel) => self.plugin_enable_confirm = None,
                None => {}
            }
        }

        // 2) 卸载确认框（可勾选一并删除用户配置；默认保留）
        if let Some((id, remove_data)) = self.plugin_uninstall_confirm.clone() {
            enum Choice {
                Confirm,
                Cancel,
            }
            let mut choice = None;
            let mut remove_data = remove_data;
            let name = self
                .plugins
                .get(&id)
                .map(|i| i.name)
                .unwrap_or_else(|| id.clone());
            let modal = egui::Modal::new(egui::Id::new("bbvoxi_plugin_uninstall_confirm"))
                .frame(modal_frame(ctx, p))
                .show(ctx, |ui| {
                    ui.set_width(360.0);
                    ui.label(heading("卸载插件？").color(p.text));
                    ui.add_space(6.0);
                    ui.label(body(format!("插件：{name}（{id}）")).color(p.text));
                    ui.add_space(4.0);
                    ui.label(
                        small("会先停止正在运行的插件进程，再删除程序目录 plugins\\<插件ID>\\。")
                            .color(p.muted),
                    );
                    ui.add_space(4.0);
                    ui.checkbox(&mut remove_data, "同时删除该插件的用户配置（不可恢复）");
                    vspace(ui, 12.0);
                    modal_footer(ui, 72.0 + 8.0 + 96.0, |ui| {
                        if ghost_button(ui, p, "取消").clicked() {
                            choice = Some(Choice::Cancel);
                        }
                        if soft_danger_button(ui, p, "确认卸载", 96.0, 32.0, true).clicked() {
                            choice = Some(Choice::Confirm);
                        }
                    });
                });
            if modal.should_close() && choice.is_none() {
                choice = Some(Choice::Cancel);
            }
            match choice {
                Some(Choice::Confirm) => {
                    self.plugin_uninstall_confirm = None;
                    match self.plugins.uninstall(&id, remove_data) {
                        Ok(summary) => {
                            let msg = if summary.data_kept {
                                format!("已卸载插件 {id}（用户配置已保留）")
                            } else {
                                format!("已卸载插件 {id}（用户配置已一并删除）")
                            };
                            self.plugin_notice = Some(msg.clone());
                            self.set_status(true, msg);
                        }
                        Err(e) => {
                            self.plugin_notice = Some(format!("卸载失败：{e}"));
                            self.set_status(false, format!("卸载插件失败：{e}"));
                        }
                    }
                }
                Some(Choice::Cancel) => self.plugin_uninstall_confirm = None,
                None => {}
            }
        }

        // 3) 安装本地插件确认框（选择目录后先显示清单摘要再确认）
        //    清单只读一次：确认框可能停留很多帧，每帧重读磁盘是无意义的文件 I/O。
        if let Some(dir) = self.plugin_install_confirm.clone() {
            if self
                .plugin_install_preview
                .as_ref()
                .is_none_or(|(cached, _)| cached != &dir)
            {
                let loaded = crate::plugins::manifest::load_manifest(&dir);
                self.plugin_install_preview = Some((dir.clone(), loaded));
            }
            let preview = self
                .plugin_install_preview
                .as_ref()
                .map(|(_, result)| result.clone())
                .unwrap_or_else(|| Err("无法读取插件清单".into()));
            enum Choice {
                Install,
                Cancel,
            }
            let mut choice = None;
            let modal = egui::Modal::new(egui::Id::new("bbvoxi_plugin_install_confirm"))
                .frame(modal_frame(ctx, p))
                .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(heading("安装本地插件？").color(p.text));
                ui.add_space(6.0);
                match &preview {
                    Ok(m) => {
                        ui.label(body(format!("插件：{}（{}）", m.name, m.id)).color(p.text));
                        ui.label(small(format!("版本：v{} ｜ 接口版本：{}", m.version, m.api_version)).color(p.muted));
                        if !m.description.is_empty() {
                            ui.add_space(2.0);
                            wrap_label(ui, small(&m.description).color(p.muted));
                        }
                        ui.add_space(4.0);
                        let cap_text = if m.capabilities.is_empty() {
                            "无".to_string()
                        } else {
                            m.capabilities
                                .iter()
                                .map(|c| plugin_capability_label(c))
                                .collect::<Vec<_>>()
                                .join("、")
                        };
                        let perm_text = if m.permissions.is_empty() {
                            "无".to_string()
                        } else {
                            m.permissions
                                .iter()
                                .map(|perm| plugin_permission_label(perm))
                                .collect::<Vec<_>>()
                                .join("、")
                        };
                        ui.label(body(format!("能力：{cap_text}")).color(p.text));
                        ui.label(body(format!("权限：{perm_text}")).color(p.text));
                        ui.add_space(4.0);
                        ui.label(
                            small("安装只复制程序文件到 plugins\\<插件ID>\\：不会启动进程、不会覆盖用户配置；同 ID 旧插件会先停止并备份，新版本验证失败自动回退。")
                                .color(p.muted),
                        );
                    }
                    Err(e) => {
                        wrap_label(ui, body(format!("无法安装该目录：{e}")).color(p.danger));
                    }
                }
                vspace(ui, 12.0);
                modal_footer(ui, 72.0 + 8.0 + 96.0, |ui| {
                    if ghost_button(ui, p, "取消").clicked() {
                        choice = Some(Choice::Cancel);
                    }
                    if ui
                        .add_enabled_ui(preview.is_ok(), |ui| {
                            primary_button(ui, p, "安装", 96.0, 32.0)
                        })
                        .inner
                        .clicked()
                    {
                        choice = Some(Choice::Install);
                    }
                });
            });
            if modal.should_close() && choice.is_none() {
                choice = Some(Choice::Cancel);
            }
            match choice {
                Some(Choice::Install) => {
                    self.plugin_install_confirm = None;
                    self.plugin_install_preview = None;
                    match self.plugins.install_from_dir(&dir) {
                        Ok(info) => {
                            let msg = format!(
                                "已安装插件 {}（v{}），当前为禁用状态，启用并授权后才会按需启动",
                                info.name, info.version
                            );
                            self.plugin_notice = Some(msg.clone());
                            self.set_status(true, format!("已安装插件 {}", info.id));
                        }
                        Err(e) => {
                            self.plugin_notice = Some(format!("安装失败：{e}"));
                            self.set_status(false, format!("安装插件失败：{e}"));
                        }
                    }
                }
                Some(Choice::Cancel) => {
                    self.plugin_install_confirm = None;
                    self.plugin_install_preview = None;
                }
                None => {}
            }
        }
    }

    /// 设备互联页：总开关、本机信息、配对、已配对设备列表。
    ///
    /// 所有运行状态都取自后台服务快照（`ClipboardSync::snapshot`），界面自己
    /// 不维护「在线/成功」的判断；真实连上/断开、配对结果和错误才会上屏。
    fn p2p_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        enum P2pAction {
            StartDisplay,
            CancelDisplay,
            StartJoin(String),
            CancelJoin,
            RemovePeer(String),
        }

        // 打开过此页才生成 / 读取本机身份；幂等（后台只处理一次）
        self.clipboard_sync.request_identity();
        let snap: SyncSnapshot = self.clipboard_sync.snapshot();
        let now = Instant::now();
        let unix_now = unix_now();
        let mut action: Option<P2pAction> = None;

        card(p, ui, |ui, p| {
            card_header(
                ui,
                p,
                "局域网设备互联",
                "与手机 XIME 在同一 Wi-Fi 下配对，自动同步文字剪贴板",
            );
            setting_row_tip(
                ui,
                p,
                "启用设备互联",
                "保存后生效（默认关闭）",
                "保存后生效：开启启动局域网 P2P，关闭释放监听（默认关）",
                &mut self.edit.clipboard_sync.enabled,
                true,
            );
            if self.edit.clipboard_sync.enabled != snap.enabled {
                let hint = if self.edit.clipboard_sync.enabled {
                    "总开关已打开：点右下角「保存」后才会启动 P2P 后台服务"
                } else {
                    "总开关已关闭：点右下角「保存」后停止 P2P 后台服务"
                };
                wrap_label(ui, small(hint).color(p.warn));
            }

            sep(ui, p);
            ui.label(bold_body("本机设备").color(p.text));
            ui.add_space(2.0);
            let headline = snap.headline(now);
            let status_color = if headline.contains("失败")
                || headline.contains("不可用")
                || headline.contains("中断")
            {
                p.danger
            } else if headline == "已连接" || headline == "正在同步…" {
                p.ok
            } else if headline == "设备未配对" || headline == "未启用" {
                p.muted
            } else {
                p.accent
            };
            let local_id_short = snap.local_did.as_deref().map(short_peer_id);
            let (local_id_text, local_id_color, local_id_tip) = match &snap.local_did {
                Some(did) => (
                    local_id_short.as_deref().unwrap_or(did.as_str()),
                    p.text,
                    did.as_str(),
                ),
                None => ("尚未生成", p.muted, "启用、配对或打开本页时自动生成"),
            };
            let (listen_text, listen_tip) = if snap.listening {
                match snap.local_port {
                    Some(port) => (
                        format!("监听 TCP {port}"),
                        "正在监听 TCP（局域网自动发现已开启）".to_string(),
                    ),
                    None => ("正在监听".to_string(), "正在监听局域网自动发现".to_string()),
                }
            } else if matches!(snap.phase, SyncPhase::Unpaired) {
                (
                    "未监听".to_string(),
                    "还没有已配对设备，不启动监听".to_string(),
                )
            } else if matches!(snap.phase, SyncPhase::Disabled) {
                ("未监听".to_string(), "同步总开关未启用".to_string())
            } else {
                ("未监听".to_string(), String::new())
            };
            // 设备名称 + 本机设备 ID、同步状态 + 监听状态：各自合并成等宽两列的一行
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                kv_pair_row(
                    ui,
                    p,
                    "p2p_local",
                    ("设备名称：", &snap.local_name, p.text, ""),
                    ("本机设备 ID：", local_id_text, local_id_color, local_id_tip),
                );
                kv_pair_row(
                    ui,
                    p,
                    "p2p_sync",
                    ("同步状态：", &headline, status_color, ""),
                    ("监听状态：", &listen_text, p.text, &listen_tip),
                );
            });
            if let Some(err) = &snap.last_error {
                wrap_label(ui, small(format!("最近错误：{err}")).color(p.danger));
            }

            sep(ui, p);
            ui.label(bold_body("设备配对").color(p.text));
            wrap_label(
                ui,
                small("同一 Wi-Fi 下，一台显示 6 位码、另一台输入；配对码只经人眼传递。")
                    .color(p.muted),
            );
            if let Some(msg) = &snap.pairing.message {
                ui.add_space(2.0);
                wrap_label(
                    ui,
                    bold_small(&msg.text).color(if msg.ok { p.ok } else { p.danger }),
                );
            }
            ui.add_space(4.0);

            // 配对区排成等宽两列：左「电脑生成配对码」、右「输入手机显示的配对码」，
            // 顶部对齐、各自压缩在一小块里，比原来上下两块更紧凑直观。
            let col_gap = 16.0_f32;
            let col_w = ((ui.available_width() - col_gap) * 0.5).max(120.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                // 左列：Windows 显示配对码（手机端输入）
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.set_width(col_w);
                    ui.label(bold_small("电脑生成配对码").color(p.text));
                    if let Some(display) = &snap.pairing.display {
                        let remaining = display.remaining_secs(now);
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(&display.code)
                                .font(bold_font(26.0))
                                .color(p.accent),
                        );
                        if remaining > 0 {
                            ui.label(
                                small(format!("剩余 {remaining} 秒 · 端口 {}", display.port))
                                    .color(p.warn),
                            );
                        } else {
                            ui.label(small("配对码已过期，请重新生成").color(p.danger));
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if secondary_button(ui, p, "重新生成配对码", 112.0, FORM_CTRL_H)
                                .clicked()
                            {
                                action = Some(P2pAction::StartDisplay);
                            }
                            if secondary_button(ui, p, "取消等待", 84.0, FORM_CTRL_H).clicked()
                            {
                                action = Some(P2pAction::CancelDisplay);
                            }
                        });
                    } else {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if primary_button(ui, p, "生成配对码", 112.0, FORM_CTRL_H).clicked()
                            {
                                action = Some(P2pAction::StartDisplay);
                            }
                            ui.label(small("60 秒内有效").color(p.muted));
                        });
                        ui.add_space(2.0);
                        wrap_label(
                            ui,
                            small("在手机 XIME「设备互联」里输入这组码即可配对").color(p.muted),
                        );
                    }
                });
                ui.add_space(col_gap);
                // 右列：Windows 输入手机显示的配对码
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.set_width(col_w);
                    ui.label(bold_small("输入手机显示的配对码").color(p.text));
                    ui.add_space(4.0);
                    if snap.pairing.joining {
                        wrap_label(ui, small("正在查找设备并等待认证…").color(p.accent));
                        ui.add_space(4.0);
                        if secondary_button(ui, p, "取消等待", 84.0, FORM_CTRL_H).clicked() {
                            action = Some(P2pAction::CancelJoin);
                        }
                    } else {
                        ui.horizontal(|ui| {
                            let field_w = (col_w - 72.0 - 8.0).max(80.0);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.p2p_code_input)
                                    .hint_text("例如 482 719")
                                    .desired_width(field_w)
                                    .min_size(egui::vec2(field_w, FORM_CTRL_H))
                                    .margin(Margin::symmetric(10, 7)),
                            );
                            if primary_button(ui, p, "配对", 72.0, FORM_CTRL_H).clicked() {
                                match clipboard_sync::normalize_code_input(&self.p2p_code_input) {
                                    Ok(code) => {
                                        self.p2p_error = None;
                                        action = Some(P2pAction::StartJoin(code));
                                    }
                                    Err(e) => self.p2p_error = Some(e.to_string()),
                                }
                            }
                        });
                        ui.add_space(2.0);
                        wrap_label(
                            ui,
                            small("手机端生成配对码后，在这里输入即可").color(p.muted),
                        );
                    }
                });
            });
            if let Some(err) = &self.p2p_error {
                ui.add_space(2.0);
                wrap_label(ui, small(err).color(p.danger));
            }

            sep(ui, p);

            // 已配对设备
            ui.label(bold_body(format!("已配对设备（{}）", snap.peers.len())).color(p.text));
            ui.add_space(2.0);
            if snap.peers.is_empty() {
                wrap_label(
                    ui,
                    small("还没有已配对设备：任一端生成配对码、另一端输入即可。").color(p.muted),
                );
            } else {
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    for peer in &snap.peers {
                        ui.push_id(("p2p_peer", &peer.did), |ui| {
                            egui::Frame::new()
                                .fill(p.field)
                                .stroke(Stroke::new(1.0, p.border))
                                .corner_radius(CornerRadius::same(R_CTRL))
                                .inner_margin(Margin::symmetric(10, 6))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    let (state_text, state_color) = match peer.state {
                                        PeerConnectivity::Online => ("在线", p.ok),
                                        PeerConnectivity::Nearby => ("附近（未直连）", p.warn),
                                        PeerConnectivity::Offline => ("离线", p.muted),
                                    };
                                    let confirm = self.p2p_remove_confirm.as_deref()
                                        == Some(peer.did.as_str());
                                    let total = ui.available_width().max(120.0);
                                    let action_w = if confirm { 136.0 } else { 76.0 };
                                    let left_w = (total - action_w - 10.0).max(80.0);
                                    let row_h = 30.0;
                                    let (row_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(total, row_h),
                                        egui::Sense::hover(),
                                    );
                                    let painter = ui.painter().clone();
                                    let cy = row_rect.center().y;
                                    painter.circle_filled(
                                        egui::pos2(row_rect.left() + 4.0, cy),
                                        3.5,
                                        state_color,
                                    );
                                    let name_x = row_rect.left() + 13.0;
                                    let g_name = perf_elide(
                                        &painter,
                                        &peer.name,
                                        bold_font(13.0),
                                        p.text,
                                        (left_w - 56.0).max(40.0),
                                    );
                                    let name_w = g_name.size().x;
                                    let name_elided = g_name.elided;
                                    selectable_galley(
                                        ui,
                                        egui::pos2(name_x, cy - g_name.size().y / 2.0),
                                        g_name,
                                    );
                                    if name_elided {
                                        let r = egui::Rect::from_min_size(
                                            egui::pos2(name_x, row_rect.top()),
                                            egui::vec2(name_w.max(20.0), row_h),
                                        );
                                        ui.interact(
                                            r,
                                            ui.id().with("peer_name"),
                                            egui::Sense::hover(),
                                        )
                                        .on_hover_text(&peer.name);
                                    }
                                    let state_x = name_x + name_w + 8.0;
                                    let g_state = perf_elide(
                                        &painter,
                                        state_text,
                                        egui::FontId::proportional(12.0),
                                        state_color,
                                        (row_rect.left() + 13.0 + left_w - state_x).max(20.0),
                                    );
                                    let state_w = g_state.size().x;
                                    let state_elided = g_state.elided;
                                    selectable_galley(
                                        ui,
                                        egui::pos2(state_x, cy - g_state.size().y / 2.0),
                                        g_state,
                                    );
                                    if state_elided {
                                        let r = egui::Rect::from_min_size(
                                            egui::pos2(state_x, row_rect.top()),
                                            egui::vec2(state_w.max(16.0), row_h),
                                        );
                                        ui.interact(
                                            r,
                                            ui.id().with("peer_state"),
                                            egui::Sense::hover(),
                                        )
                                        .on_hover_text(state_text);
                                    }
                                    // 右侧按钮区贴齐卡片右边：确认时原地展开「确认解除 / 取消」
                                    let btn_h = 28.0;
                                    let btn_rect = egui::Rect::from_min_size(
                                        egui::pos2(row_rect.right() - action_w, cy - btn_h / 2.0),
                                        egui::vec2(action_w, btn_h),
                                    );
                                    let mut child = ui.new_child(
                                        egui::UiBuilder::new().max_rect(btn_rect).layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                        ),
                                    );
                                    child.spacing_mut().item_spacing.x = 8.0;
                                    child.spacing_mut().interact_size.y = btn_h;
                                    if confirm {
                                        if secondary_button(&mut child, p, "确认解除", 76.0, btn_h)
                                            .clicked()
                                        {
                                            self.p2p_remove_confirm = None;
                                            action = Some(P2pAction::RemovePeer(peer.did.clone()));
                                        }
                                        if secondary_button(&mut child, p, "取消", 52.0, btn_h)
                                            .clicked()
                                        {
                                            self.p2p_remove_confirm = None;
                                        }
                                    } else if secondary_button(
                                        &mut child,
                                        p,
                                        "解除配对",
                                        76.0,
                                        btn_h,
                                    )
                                    .clicked()
                                    {
                                        self.p2p_remove_confirm = Some(peer.did.clone());
                                    }

                                    // 第二行：设备 ID / 最近连接 / 最近地址（单行截断，悬停看全文）
                                    let mut detail = format!(
                                        "设备 ID：{} ｜ 最近连接：{}",
                                        short_peer_id(&peer.did),
                                        format_last_seen(peer.last_seen, unix_now)
                                    );
                                    if let Some(addr) = &peer.last_addr {
                                        detail.push_str(&format!(" ｜ 最近地址：{addr}"));
                                    }
                                    let g_detail = perf_elide(
                                        &painter,
                                        &detail,
                                        egui::FontId::proportional(12.0),
                                        p.muted,
                                        total,
                                    );
                                    let detail_elided = g_detail.elided;
                                    let (drect, _) = ui.allocate_exact_size(
                                        egui::vec2(total, g_detail.size().y),
                                        egui::Sense::hover(),
                                    );
                                    selectable_galley(
                                        ui,
                                        egui::pos2(drect.left(), drect.top()),
                                        g_detail,
                                    );
                                    if detail_elided {
                                        ui.interact(
                                            drect,
                                            ui.id().with("peer_detail"),
                                            egui::Sense::hover(),
                                        )
                                        .on_hover_text(&detail);
                                    }
                                });
                        });
                    }
                });
            }
            wrap_label(
                ui,
                small("仅同步纯文本；身份和配对表存在本机用户数据目录，不进设置备份，也不写日志。")
                    .color(p.muted),
            );
        });

        match action {
            Some(P2pAction::StartDisplay) => {
                self.p2p_error = None;
                self.clipboard_sync.start_display();
            }
            Some(P2pAction::CancelDisplay) => self.clipboard_sync.cancel_display(),
            Some(P2pAction::StartJoin(code)) => {
                self.p2p_error = None;
                self.clipboard_sync.start_join(code);
            }
            Some(P2pAction::CancelJoin) => self.clipboard_sync.cancel_join(),
            Some(P2pAction::RemovePeer(did)) => self.clipboard_sync.remove_peer(did),
            None => {}
        }

        // 同一页面下方的 WebDAV 云端同步卡片（与上面的局域网 P2P 独立，默认关闭）
        vspace(ui, CARD_GAP);
        self.webdav_section(ui, p);
    }

    /// 「设备互联」页里的 WebDAV 云端剪贴板同步卡片（协议与手机 XIME 官方插件互通）。
    ///
    /// 与 P2P 卡片相互独立：可单独启用、单独关闭，也可同时启用。
    fn webdav_section(&mut self, ui: &mut egui::Ui, p: &Palette) {
        enum DavUiAction {
            Test,
            SyncNow,
            BackupNow,
            RestoreNow,
            SaveConfig,
        }
        let snap: WebdavSnapshot = self.webdav_sync.snapshot();
        let mut action: Option<DavUiAction> = None;

        card(p, ui, |ui, p| {
            card_header(
                ui,
                p,
                "WebDAV 云端同步（不同网络）",
                "与手机 XIME 的 WebDAV 插件互通：跨网络同步文字和图片（默认关闭）",
            );

            setting_row_tip(
                ui,
                p,
                "启用 WebDAV 同步",
                "保存后生效（默认关闭）",
                "保存后生效：开启后台同步，关闭立即释放（默认关）",
                &mut self.edit.webdav.enabled,
                true,
            );
            if self.edit.webdav.enabled != snap.enabled {
                let hint = if self.edit.webdav.enabled {
                    "WebDAV 同步已打开：点右下角「保存」或下方「保存配置」后生效"
                } else {
                    "WebDAV 同步已关闭：点右下角「保存」或下方「保存配置」后停止后台同步"
                };
                wrap_label(ui, small(hint).color(p.warn));
            }
            sep_tight(ui, p);
            setting_row(
                ui,
                p,
                "自动双向同步",
                "开启后本地复制自动上传并定时拉取；关闭则仅手动同步",
                &mut self.edit.webdav.auto_sync,
                self.edit.webdav.enabled,
            );
            sep_tight(ui, p);
            setting_row(
                ui,
                p,
                "文字同步",
                "同步剪贴板纯文本（按 SHA-256 去重）",
                &mut self.edit.webdav.sync_text,
                self.edit.webdav.enabled,
            );
            sep_tight(ui, p);
            setting_row(
                ui,
                p,
                "图片同步",
                "同步图片原图（PNG 无损，最长边 4096 像素）",
                &mut self.edit.webdav.sync_image,
                self.edit.webdav.enabled,
            );
            sep_tight(ui, p);
            let image_max = &mut self.edit.webdav.image_max_mb;
            let pull_interval = &mut self.edit.webdav.pull_interval_seconds;
            two_column_form_row(
                ui,
                p,
                "图片上限",
                "拉取间隔",
                |ui, w| {
                    let current =
                        (*image_max).clamp(WEBDAV_IMAGE_MAX_MB_MIN, WEBDAV_IMAGE_MAX_MB_MAX);
                    egui::ComboBox::from_id_salt("webdav_image_max_mb")
                        .selected_text(body(format!("{current} MB")))
                        .width(w)
                        .truncate()
                        .show_ui(ui, |ui| {
                            for mb in WEBDAV_IMAGE_MAX_MB_CHOICES {
                                ui.selectable_value(image_max, mb, format!("{mb} MB"));
                            }
                        });
                },
                |ui, w| {
                    number_field(
                        ui,
                        p,
                        pull_interval,
                        WEBDAV_PULL_INTERVAL_MIN_SECS,
                        WEBDAV_PULL_INTERVAL_MAX_SECS,
                        " 秒",
                        w,
                        "自动双向同步时每隔多少秒拉取一次远端；范围 1~600 秒，默认 30 秒。\n连续复制可调小（如 1 秒）；坚果云免费版每 30 分钟限 600 次请求，调小易触发 503 限流",
                    );
                },
            );
            wrap_label(
                ui,
                small("图片上限 1~20 MB（默认 5 MB，超限不上传/不接收）；拉取间隔 1~600 秒（默认 30 秒，越小越及时，过小易触发 503 限流）")
                    .color(p.muted),
            );

            sep(ui, p);
            ui.label(bold_body("WebDAV 服务器").color(p.text));
            wrap_label(
                ui,
                small("与手机 XIME 插件填同一套地址、账号和远程目录。推荐使用 https:// 地址；http:// 会明文传输账号密码。")
                    .color(p.muted),
            );
            ui.add_space(4.0);
            form_row(ui, "服务器", p, |ui, w| {
                field_edit(ui, &mut self.edit.webdav.server_url, false, w);
            });
            wrap_label(
                ui,
                small("例如 https://dav.jianguoyun.com/dav/（坚果云）或 https://host:port/dav/")
                    .color(p.muted),
            );
            let url_trimmed = self.edit.webdav.server_url.trim();
            if !url_trimmed.is_empty() && !crate::webdav::is_https(url_trimmed) {
                wrap_label(
                    ui,
                    small("注意：当前使用 http:// 明文连接，账号密码和剪贴板内容可能被窃听；建议改用 https:// 地址。")
                        .color(p.warn),
                );
            }
            form_row(ui, "用户名", p, |ui, w| {
                field_edit(ui, &mut self.edit.webdav.username, false, w);
            });
            self.webdav_password_row(ui, p);
            form_row(ui, "远程目录", p, |ui, w| {
                field_edit(ui, &mut self.edit.webdav.remote_path, false, w);
            });
            wrap_label(
                ui,
                small("留空为服务器根目录；如填 xime → 剪贴板为 dav/xime/clipboard/current.json，云端备份为 dav/xime/bbvoxi/backup.json")
                    .color(p.muted),
            );

            sep_tight(ui, p);
            let testing = snap.testing;
            let sync_busy = snap.manual_sync_busy || testing;
            let cloud_busy = snap.cloud_op.is_some();
            let test_label = if testing {
                "测试中…"
            } else {
                "测试连接"
            };
            let sync_label = if snap.manual_sync_busy {
                "同步中…"
            } else {
                "立即同步"
            };
            let backup_label = if snap.cloud_op == Some(CloudOp::Backup) {
                "备份中…"
            } else {
                "立即备份"
            };
            let restore_label = if snap.cloud_op == Some(CloudOp::Restore) {
                "读取中…"
            } else {
                "恢复备份"
            };
            // 第一行：剪贴板同步操作（测试连接 / 立即同步），两颗等宽铺满内容框
            ui.horizontal(|ui| {
                let gap = ui.spacing().item_spacing.x;
                let btn_w = ((ui.available_width() - gap) / 2.0).max(72.0);
                if ui
                    .add_enabled_ui(!testing, |ui| {
                        secondary_button(ui, p, test_label, btn_w, FORM_CTRL_H)
                    })
                    .inner
                    .clicked()
                {
                    action = Some(DavUiAction::Test);
                }
                if ui
                    .add_enabled_ui(snap.enabled && !sync_busy, |ui| {
                        secondary_button(ui, p, sync_label, btn_w, FORM_CTRL_H)
                    })
                    .inner
                    .on_disabled_hover_text("先勾选「启用 WebDAV 同步」并保存，再点「立即同步」")
                    .clicked()
                {
                    action = Some(DavUiAction::SyncNow);
                }
            });
            ui.add_space(6.0);
            // 第二行：配置与云端完整备份（立即备份 / 恢复备份 / 保存配置），三颗等宽铺满内容框
            ui.horizontal(|ui| {
                let gap = ui.spacing().item_spacing.x;
                let btn_w = ((ui.available_width() - gap * 2.0) / 3.0).max(84.0);
                if ui
                    .add_enabled_ui(!cloud_busy, |ui| {
                        secondary_button(ui, p, backup_label, btn_w, FORM_CTRL_H)
                    })
                    .inner
                    .on_disabled_hover_text("正在与云端通信，请稍候…")
                    .clicked()
                {
                    action = Some(DavUiAction::BackupNow);
                }
                if ui
                    .add_enabled_ui(!cloud_busy, |ui| {
                        secondary_button(ui, p, restore_label, btn_w, FORM_CTRL_H)
                    })
                    .inner
                    .on_disabled_hover_text("正在与云端通信，请稍候…")
                    .clicked()
                {
                    action = Some(DavUiAction::RestoreNow);
                }
                if primary_button(ui, p, "保存配置", btn_w, FORM_CTRL_H).clicked() {
                    action = Some(DavUiAction::SaveConfig);
                }
            });
            if let Some(op) = snap.cloud_op {
                let busy_text = match op {
                    CloudOp::Backup => "正在备份到云端…",
                    CloudOp::Restore => "正在读取云端备份…",
                };
                wrap_label(ui, small(busy_text).color(p.accent));
            }
            if let Some(res) = &snap.cloud_result {
                wrap_label(
                    ui,
                    bold_small(res.message.clone()).color(if res.ok { p.ok } else { p.danger }),
                );
            }
            wrap_label(
                ui,
                small("云端备份：把全部设置（含明文 API Key）、识别历史与性能统计保存到远程目录的 bbvoxi/backup.json（不含本机 WebDAV 密码与局域网配对信息）；点「恢复备份」会用云端备份覆盖本机现有数据。")
                    .color(p.muted),
            );

            sep(ui, p);
            ui.label(bold_body("同步状态").color(p.text));
            ui.add_space(2.0);
            let headline = snap.phase.headline();
            let status_color = if snap.phase.is_error() {
                p.danger
            } else {
                match snap.phase {
                    WebdavPhase::Connected | WebdavPhase::Syncing => p.ok,
                    WebdavPhase::Disabled => p.muted,
                    _ => p.accent,
                }
            };
            let (result_text, result_color) = match (&snap.last_sync_result, snap.last_sync_ok) {
                (Some(t), Some(true)) => (t.as_str(), p.ok),
                (Some(t), Some(false)) => (t.as_str(), p.danger),
                (Some(t), None) => (t.as_str(), p.text),
                (None, _) => ("—", p.muted),
            };
            let last_time = snap.last_sync_time.as_deref().unwrap_or("尚未同步");
            let last_content = snap.last_content.map(|k| k.label()).unwrap_or("—");
            // 连接状态 + 最近同步时间、最近同步结果 + 最近同步内容：各自合并成等宽两列的一行
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                kv_pair_row(
                    ui,
                    p,
                    "dav_sync_1",
                    ("连接状态：", &headline, status_color, ""),
                    ("最近同步时间：", last_time, p.text, ""),
                );
                kv_pair_row(
                    ui,
                    p,
                    "dav_sync_2",
                    ("最近同步结果：", result_text, result_color, ""),
                    ("最近同步内容：", last_content, p.text, ""),
                );
            });
            if let Some(err) = &snap.upload_error {
                wrap_label(ui, small(format!("上传失败：{err}")).color(p.danger));
            }
            if let Some(err) = &snap.download_error {
                wrap_label(ui, small(format!("下载失败：{err}")).color(p.danger));
            }
            if snap.testing {
                wrap_label(ui, small("正在测试连接…").color(p.accent));
            }
            if let Some(res) = &snap.test_result {
                wrap_label(
                    ui,
                    bold_small(format!("测试结果：{}", res.message)).color(if res.ok {
                        p.ok
                    } else {
                        p.danger
                    }),
                );
            }
            wrap_label(
                ui,
                small("说明：密码用 Windows DPAPI 加密保存在本机，不写入日志、不进入配置备份与云端备份；只有勾选「启用 WebDAV 同步」并保存后才会把剪贴板内容上传。")
                    .color(p.muted),
            );
        });

        match action {
            Some(DavUiAction::Test) => {
                if self.edit.webdav.server_url.trim().is_empty() {
                    self.set_status(false, "请先填写 WebDAV 服务器地址再测试连接");
                } else {
                    self.webdav_sync.test_connection(self.edit.webdav.clone());
                }
            }
            Some(DavUiAction::SyncNow) => {
                if self.has_unsaved_changes() {
                    self.set_status(
                        false,
                        "有改动还没保存：请先点「保存」或「保存配置」，再点「立即同步」",
                    );
                } else {
                    self.webdav_sync.sync_now();
                }
            }
            Some(DavUiAction::BackupNow) => self.start_cloud_backup(),
            Some(DavUiAction::RestoreNow) => self.start_cloud_restore(),
            Some(DavUiAction::SaveConfig) => {
                self.save();
            }
            None => {}
        }
    }

    /// WebDAV 密码输入行：默认遮挡，右侧内嵌「显示/隐藏」，与其它密钥框完全一致。
    fn webdav_password_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let show = self.shown_key.as_deref() == Some("webdav_password");
        let mut toggled = false;
        ui.push_id("webdav_password", |ui| {
            toggled = secret_form_row(ui, "密码", p, &mut self.edit.webdav.password, show);
        });
        if toggled {
            if show {
                self.shown_key = None;
            } else {
                self.shown_key = Some("webdav_password".into());
            }
        }
    }

    /// 当前服务商独有的识别设置，放在「识别选项」页下半部分。
    /// 只显示该服务商真正支持/可调的项，不给别家画灰掉的假开关。
    fn provider_specific_options(&mut self, ui: &mut egui::Ui, p: &Palette) {
        match self.edit.provider {
            Provider::Qwen => {
                self.silence_row(ui, p);
                sep_tight(ui, p);
                self.qwen_vad_row(ui, p);
                sep_tight(ui, p);
                let dialect_supported = qwen_model_supports_vad_and_dialect(&self.edit.qwen.model);
                setting_row_tip(
                    ui,
                    p,
                    "保留方言说法",
                    if dialect_supported {
                        "方言按原话输出（千问 3.1 / 4.0）"
                    } else {
                        "仅千问 3.1 / 4.0 流式模型支持；当前旧/自定义模型不会发送此参数"
                    },
                    "方言按原话输出；关闭则转成普通话（千问 3.1 / 4.0 支持）",
                    &mut self.edit.options.keep_dialect,
                    dialect_supported,
                );
                sep_tight(ui, p);
                self.sensitive_words_section(ui, p);
                sep_tight(ui, p);
                self.qwen_context_section(ui, p);
                sep_tight(ui, p);
                self.qwen_smooth_section(ui, p);
            }
            Provider::Doubao => {
                // 延迟档位、数字转书面格式、停顿断句、输出繁体、首字加速、敏感词都是豆包专属
                self.doubao_delay_row(ui, p);
                sep_tight(ui, p);
                setting_row(
                    ui,
                    p,
                    "数字转书面格式",
                    "把「一九七零年」这类口语数字写成 1970 年",
                    &mut self.edit.options.itn,
                    true,
                );
                sep_tight(ui, p);
                self.silence_row(ui, p);
                sep_tight(ui, p);
                self.zh_variant_row(ui, p);
                sep_tight(ui, p);
                setting_row_tip(
                    ui,
                    p,
                    "首字加速",
                    "首字更快上屏，可能识别错（默认关）",
                    "首字更快上屏，代价是首字可能识别错（默认关）",
                    &mut self.edit.options.first_word_accel,
                    true,
                );
                sep_tight(ui, p);
                self.sensitive_words_section(ui, p);
            }
            Provider::Tencent => {
                // 腾讯 Hy-ASR 没有数字/语气词/专属参数可调，由模型自动处理；
                // 不在这里摆灰掉的假开关，只留一句说明。
                ui.label(
                    small(
                        "腾讯 Hy-ASR 实时接口由模型自动处理数字、标点与语气词，当前没有专属可调设置。",
                    )
                    .color(p.muted),
                );
            }
        }
    }

    /// 提示音：总开关 + 音量滑块（0~200%）。
    ///
    /// 两行共用右侧宽度预算 `SOUND_CTRL_W`：左侧说明列跟着收缩，
    /// 窄窗口（最小 520 宽）下也不会把整行撑出卡片。
    fn sound_rows(&mut self, ui: &mut egui::Ui, p: &Palette) {
        setting_row_tip(
            ui,
            p,
            "提示音",
            "开始「咚」，识别成功「叮」",
            "按下快捷键「咚」一声，识别出文字「叮」一声（测试识别不出声）",
            &mut self.edit.options.sound_enabled,
            true,
        );
        ui.add_space(2.0);
        let on = self.edit.options.sound_enabled;
        let mut volume = self.edit.options.sound_volume.min(SOUND_VOLUME_MAX);
        ui.push_id("sound_volume", |ui| {
            ui.horizontal(|ui| {
                let avail = ui.available_width();
                ui.vertical(|ui| {
                    ui.set_min_width((avail - SOUND_CTRL_W).max(120.0));
                    ui.label(bold_body("提示音音量").color(p.text));
                    ui.label(small("0%～200%，0% 即静音").color(p.muted));
                });
                ui.add_enabled_ui(on, |ui| {
                    ui.horizontal(|ui| {
                        ui.scope(|ui| {
                            // 正常滑动条：浅色轨道 + 主色实心进度（已调到的部分一眼可见）
                            // + 描边圆角手柄。
                            let v = ui.visuals_mut();
                            v.slider_trailing_fill = true;
                            v.selection.bg_fill = p.accent;
                            v.widgets.inactive.bg_fill = p.border;
                            v.widgets.hovered.bg_fill = blend_over(p.border, p.accent, 0.18);
                            v.widgets.active.bg_fill = blend_over(p.border, p.accent, 0.28);
                            let outline = Stroke::new(1.0, p.accent);
                            v.widgets.inactive.fg_stroke = outline;
                            v.widgets.hovered.fg_stroke = outline;
                            v.widgets.active.fg_stroke = outline;
                            ui.spacing_mut().slider_width = SOUND_SLIDER_W;
                            ui.add(
                                egui::Slider::new(&mut volume, 0..=SOUND_VOLUME_MAX)
                                    .show_value(false)
                                    .clamping(egui::SliderClamping::Always),
                            );
                        });
                        // 固定宽度的当前值文字：右对齐，行右边缘不随位数左右晃动
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(SOUND_VALUE_W, FORM_CTRL_H),
                            egui::Sense::hover(),
                        );
                        let font = egui::TextStyle::Button.resolve(ui.style());
                        let g = ui
                            .painter()
                            .layout_no_wrap(format!("{volume}%"), font, p.text);
                        selectable_galley(
                            ui,
                            egui::pos2(
                                rect.right() - g.size().x,
                                rect.center().y - g.size().y / 2.0,
                            ),
                            g,
                        );
                    });
                });
            });
        });
        if volume != self.edit.options.sound_volume {
            self.edit.options.sound_volume = volume;
        }
    }

    /// 悬浮条设置区（在「系统设置」页第一张卡片里）：
    /// 显示开关、大小三档、锁定（鼠标穿透）、恢复默认位置。
    fn overlay_section(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let shown_before = self.edit.options.show_recording_pill;
        setting_row_tip(
            ui,
            p,
            "显示悬浮条",
            "录音时在屏幕底部显示音量条与计时",
            "录音时在屏幕底部显示圆角彩虹音量条与计时（可拖动，不抢焦点）",
            &mut self.edit.options.show_recording_pill,
            true,
        );
        // 与大小/锁定一致：显示开关点一下就立即生效并保存，不用等「保存」；
        // 否则保存后运行时还是旧值，点「不保存」反而可能已改掉运行时开关。
        if self.edit.options.show_recording_pill != shown_before {
            self.apply_overlay_pill_visibility_now(self.edit.options.show_recording_pill);
        }
        sep(ui, p);
        let sizes = [OverlaySize::Small, OverlaySize::Medium, OverlaySize::Large];
        let picked = segmented_row(
            ui,
            p,
            "悬浮条大小",
            "小 / 中 / 大，默认中号",
            "圆角、波形与数字按 1 / 2 / 3 倍同步放大",
            &mut self.edit.options.overlay_size,
            &sizes,
            overlay::size_label,
        );
        if let Some(size) = picked {
            self.apply_overlay_size_now(size);
        }
        sep(ui, p);
        let locked_before = self.edit.options.overlay_locked;
        setting_row_tip(
            ui,
            p,
            "固定悬浮条位置",
            "锁定后位置不变、鼠标点击穿透",
            "锁定后位置不变、鼠标点击穿透悬浮条；解锁可在这里或托盘菜单操作",
            &mut self.edit.options.overlay_locked,
            true,
        );
        // 与显示开关/大小一致：点一下立即生效并落盘，不必再点「保存」。
        if self.edit.options.overlay_locked != locked_before {
            self.set_overlay_locked(self.edit.options.overlay_locked);
        }
        sep(ui, p);
        ui.horizontal(|ui| {
            let gap = ui.spacing().item_spacing.x;
            let avail = ui.available_width();
            let btn_w = 108.0;
            ui.vertical(|ui| {
                ui.set_min_width((avail - btn_w - gap).max(110.0));
                ui.label(bold_body("悬浮条位置").color(p.text));
                ui.label(
                    small(overlay::saved_position_text(self.edit.options.overlay_pos))
                        .color(p.muted),
                );
            });
            if secondary_button(ui, p, "恢复默认位置", btn_w, FORM_CTRL_H).clicked() {
                self.reset_overlay_pos_now();
            }
        });
        ui.add_space(2.0);
        ui.label(small("录音中按 Esc 取消；拖动悬浮条会自动记住位置。").color(p.muted))
            .on_hover_text("录音中按 Esc 可取消本次输入；未锁定时拖动悬浮条，松手会自动记住位置");
    }

    /// 悬浮条位置同步：拖动后只刷新设置窗的工作副本（edit），**不能把 saved 也改掉**。
    /// saved 只能由 `persist_overlay_pos` 真正写盘成功后更新；否则写盘失败时界面会误以为
    /// 位置已保存，既不亮「未保存」，重启后位置又悄悄回到旧的。
    pub fn sync_overlay_pos(&mut self, pos: Option<[i32; 2]>) {
        if self.edit.options.overlay_pos != pos {
            self.edit.options.overlay_pos = pos;
        }
    }

    /// 悬浮条被拖到了新位置：把「已保存的配置 + 新位置」写进文件。
    ///
    /// 为什么不用共享副本整份写盘：点过「测试识别」后，共享副本里装着主人还没保存
    /// 的改动（可能正打算丢弃），整份写盘会把它们悄悄存进文件。
    pub fn persist_overlay_pos(&mut self, pos: [i32; 2]) {
        let mut disk = self.saved.clone();
        disk.options.overlay_pos = Some(pos);
        if let Err(e) = self.persist_config(&disk) {
            self.set_status(false, format!("保存悬浮条位置失败：{e:#}"));
            // 写盘失败：把共享副本里的位置退回已保存的旧值，避免运行时与磁盘不一致
            let old = self.saved.options.overlay_pos;
            patch_shared_cfg(&self.shared_cfg, |cfg| cfg.options.overlay_pos = old);
            self.edit.options.overlay_pos = old;
            self.overlay_pos_reset = true;
            return;
        }
        self.saved = disk;
        self.edit.options.overlay_pos = Some(pos);
    }

    /// 悬浮条显示开关点一下立即生效并落盘（与大小档位同一套规矩）。
    fn apply_overlay_pill_visibility_now(&mut self, show: bool) {
        self.edit.options.show_recording_pill = show;
        patch_shared_cfg(&self.shared_cfg, |cfg| {
            cfg.options.show_recording_pill = show;
        });
        let mut disk = self.saved.clone();
        disk.options.show_recording_pill = show;
        match self.persist_config(&disk) {
            Ok(()) => {
                self.saved = disk;
                self.set_status(
                    true,
                    if show {
                        "录音悬浮条已开启"
                    } else {
                        "录音悬浮条已关闭"
                    },
                );
            }
            Err(e) => {
                self.set_status(
                    false,
                    format!("录音悬浮条开关已切换，但写配置文件失败：{e:#}"),
                );
                // 写盘失败：共享配置退回已保存状态。
                let old = self.saved.options.show_recording_pill;
                patch_shared_cfg(&self.shared_cfg, |cfg| {
                    cfg.options.show_recording_pill = old;
                });
            }
        }
    }

    /// 立即落盘悬浮条锁定状态（托盘菜单 / 悬浮条上的锁按钮共用）。
    /// 只改锁定这一项：主人在设置里没保存的其他改动不会被顺手写进文件。
    pub fn set_overlay_locked(&mut self, locked: bool) {
        if self.saved.options.overlay_locked == locked {
            self.edit.options.overlay_locked = locked;
            // 共享副本可能还是另一个值（点过「测试识别」后它装着未保存的改动）：
            // 托盘菜单和悬浮条读的是它，不一起改的话，菜单文字和鼠标穿透都不会变。
            patch_shared_cfg(&self.shared_cfg, |cfg| {
                cfg.options.overlay_locked = locked;
            });
            return;
        }
        let mut disk = self.saved.clone();
        disk.options.overlay_locked = locked;
        match self.persist_config(&disk) {
            Ok(()) => {
                self.saved = disk;
                self.edit.options.overlay_locked = locked;
                // 只改锁定这一项，别把共享副本里未保存的其它改动一起冲掉
                patch_shared_cfg(&self.shared_cfg, |cfg| {
                    cfg.options.overlay_locked = locked;
                });
                self.set_status(
                    true,
                    if locked {
                        "悬浮条已锁定（鼠标点击穿透）"
                    } else {
                        "悬浮条已解锁（可拖动）"
                    },
                );
            }
            Err(e) => {
                let msg = format!("保存悬浮条锁定状态失败：{e:#}");
                crate::log::log(&msg);
                self.set_status(false, msg);
                // 写盘失败：界面开关退回原状态，避免显示已锁定而实际没锁。
                self.edit.options.overlay_locked = self.saved.options.overlay_locked;
            }
        }
    }

    /// 悬浮条大小点击后立即生效并落盘（和锁定/主题一致，不用等点「保存」）。
    ///
    /// 为什么必须立刻写进共享配置：悬浮窗每帧读的是 `shared_cfg`，只改 `edit`
    /// 要等点「保存」才同步；不保存直接录音时三档大小看起来完全没变。
    /// 落盘用「上一次保存的配置 + 新大小」，不会顺手带走主人没保存的其它改动。
    fn apply_overlay_size_now(&mut self, size: OverlaySize) {
        if self.edit.options.overlay_size == size && self.saved.options.overlay_size == size {
            // 之前切换失败过：共享配置还停在上一个没落盘的档位，而界面已经点回已保存档位。
            // 这里补同步一次，否则运行时悬浮条大小和界面显示对不上。
            patch_shared_cfg(&self.shared_cfg, |cfg| cfg.options.overlay_size = size);
            return;
        }
        self.edit.options.overlay_size = size;
        patch_shared_cfg(&self.shared_cfg, |cfg| cfg.options.overlay_size = size);
        let disk = overlay_size_disk_copy(&self.saved, size);
        match self.persist_config(&disk) {
            Ok(()) => {
                self.saved = disk;
                self.set_status(true, "悬浮条大小已切换并保存");
            }
            Err(e) => {
                self.set_status(false, format!("悬浮条大小已切换，但写配置文件失败：{e:#}"));
                // 写盘失败：共享配置退回已保存档位，避免运行时和界面/磁盘不一致。
                let old = self.saved.options.overlay_size;
                patch_shared_cfg(&self.shared_cfg, |cfg| cfg.options.overlay_size = old);
            }
        }
    }

    /// 立即把悬浮条位置恢复成默认（屏幕底部居中）并落盘。
    fn reset_overlay_pos_now(&mut self) {
        let mut disk = self.saved.clone();
        disk.options.overlay_pos = None;
        match self.persist_config(&disk) {
            Ok(()) => {
                self.saved = disk;
                self.edit.options.overlay_pos = None;
                // 只改位置这一项，别把共享副本里未保存的其它改动一起冲掉
                patch_shared_cfg(&self.shared_cfg, |cfg| {
                    cfg.options.overlay_pos = None;
                });
                self.overlay_pos_reset = true;
                self.set_status(true, "悬浮条位置已恢复默认（屏幕底部居中）");
            }
            Err(e) => {
                let msg = format!("恢复悬浮条位置失败：{e:#}");
                crate::log::log(&msg);
                self.set_status(false, msg);
            }
        }
    }

    /// 麦克风行：下拉栏列出本机所有能录音的设备。
    ///
    /// 显示的是 Windows 里那个好认的名字，配置里存的是设备唯一编号 ——
    /// 两台同型号麦克风的名字一模一样，只有编号分得开（见 `audio::MicDevice`）。
    fn mic_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // 先在布局之外把这一帧要显示的东西算好：横向布局里同时借 `self` 的
        // 好几个字段很难写下去，而这些值这一帧本来就不会变。
        let current = self.edit.options.mic_device.clone();
        let active = self
            .mics
            .iter()
            .find(|m| m.id == current)
            .map(|m| m.label.clone());
        let error = self.mics_error.clone();
        let list_failed = error.is_some();
        let selected = if current.is_empty() {
            "系统默认".to_string()
        } else if let Some(label) = active.clone() {
            label
        } else if list_failed {
            // 枚举本身失败时不能谎称"已拔掉/停用"（和下面 missing 的判定一致）
            "（麦克风列表读取失败，无法确认）".to_string()
        } else {
            // 选过但列表里没有 = 设备被拔了/停用了。下拉栏不装作"系统默认"
            // （那会和下面那行提醒自相矛盾），直接写明不在线
            "（已选的麦克风不在线）".to_string()
        };
        // 悬停时要说的那句话：名字被截断时能看全；设备不在线时说清"下一步该干嘛"
        // （以前这里直接复用下拉栏里那串占位符，悬停出来只有"不在线"四个字，
        // 看不到那台设备本来叫什么，也不知道该怎么办）
        let hover = match (&active, current.is_empty()) {
            (Some(label), _) => label.clone(),
            (None, true) => "跟随 Windows 当前的默认录音设备".to_string(),
            (None, false) if list_failed => {
                "没能读取麦克风列表，暂时无法确认你选的那台是否在线：先看下面的错误原因，或点「刷新」重试"
                    .to_string()
            }
            (None, false) => {
                "你选的那台麦克风现在不在线（被拔掉或停用了）：插好后点「刷新」就能继续用它"
                    .to_string()
            }
        };
        // 只能"确实列出来了、并且确实没有这一台"才敢说设备被拔掉/停用。
        // 枚举本身失败时列表是空的，那时候报"被拔掉"是编造原因（`audio` 那边真回退时
        // 也刻意只写"没能用上（已拔掉、被停用，或列表读不出来）"，就是怕猜错带偏排障）。
        let missing = error.is_none() && audio::selected_is_missing(&current, &self.mics);
        let none_listed = self.mics.is_empty();

        ui.horizontal(|ui| {
            let gap = ui.spacing().item_spacing.x;
            let avail = ui.available_width();
            ui.vertical(|ui| {
                ui.set_min_width((avail - MIC_CTRL_W).max(120.0));
                ui.label(bold_body("麦克风").color(p.text));
                ui.label(small("默认跟随 Windows，可选具体设备").color(p.muted));
            });
            let mut picked = current.clone();
            // 右列：麦克风下拉 + 「刷新」按钮，右边缘贴齐卡片内容区右边
            let combo_w = (ui.available_width() - MIC_BTN_W - gap).max(120.0);
            let combo = ui.scope(|ui| {
                // 把这一段的"可用宽度"压到预算内。为什么非压不可：
                // egui 0.35 的 `ComboBox::width` 只是**最小宽度**（combo_box.rs：
                // `actual_width = 文字宽 + 图标 … .at_least(minimum_width)`），而横向
                // 布局里按钮文字是 `Extend`（不换行、不截断）—— 截断长度取的是
                // "可用宽度"，不设上限它就一路铺到窗口右边缘。
                ui.set_max_width(combo_w);
                egui::ComboBox::from_id_salt("mic_device")
                    .width(combo_w)
                    // 必须显式截断：设备名一长（蓝牙耳机那种一大串），按钮就跟着变宽，
                    // 「刷新」会被挤出窗外 —— 按钮点不到，等于功能没了
                    .truncate()
                    .selected_text(body(selected.clone()))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut picked, String::new(), "系统默认");
                        for m in &self.mics {
                            ui.selectable_value(&mut picked, m.id.clone(), m.label.as_str());
                        }
                    })
            });
            // 名字被截断时要能看全（下拉列表里也是全名）
            combo.inner.response.on_hover_text(&hover);
            if picked != current {
                self.edit.options.mic_device = picked;
            }
            if secondary_button(ui, p, "刷新", MIC_BTN_W, FORM_CTRL_H).clicked() {
                self.refresh_mics();
                // 失败时**不能**报绿色的"已刷新"：底部一行绿字、下面一行红字，
                // 两个相反结论同屏打架，主人只会记住那个绿的
                match self.mics_error.clone() {
                    Some(e) => self.set_status(false, format!("列出麦克风失败：{e}")),
                    None => {
                        let n = self.mics.len();
                        self.set_status(true, format!("麦克风列表已刷新：{n} 台"));
                    }
                }
            }
        });

        // 「选的那台现在不在」必须写出来：录音会自动退回系统默认，不说清楚的话
        // 主人只会觉得"我明明选了耳机麦克风，怎么还是用笔记本的麦"。
        if missing {
            ui.label(
                small("这台麦克风现在不在（已拔掉或被停用）：录音会自动改用系统默认设备")
                    .color(p.warn),
            );
        }
        if none_listed {
            ui.label(
                small(match &error {
                    Some(e) => format!("没能列出麦克风（{e}）"),
                    None => "没有检测到麦克风：插好设备后点「刷新」".to_string(),
                })
                .color(if error.is_some() { p.danger } else { p.muted }),
            );
        }
    }

    /// 界面主题：三选一，点了立即生效并落盘（改颜色不该还要点「保存」）
    fn theme_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.label(bold_body("界面主题").color(p.text));
        ui.label(small("跟随系统，或选一款柔和浅色护眼配色").color(p.muted))
            .on_hover_text("经典浅紫/深色，以及浅蓝、米白、浅绿三款柔和护眼浅色");
        vspace(ui, 8.0);
        if let Some(mode) = theme_picker(ui, p, &mut self.edit.theme) {
            self.apply_theme_now(ui.ctx().clone(), mode);
        }
    }

    /// 主题切换的即时落盘逻辑（`theme_row` 只负责画）。
    ///
    /// 关键取舍：写进文件的是「上一次保存的配置 + 新主题」，**不是**编辑中的
    /// 整份 `edit` —— 否则主人填了一半还没保存的 API Key 会被顺手带进文件，
    /// 快捷键没校验过也会被存进去。主题是独立的小改动，值得单独走一趟。
    fn apply_theme_now(&mut self, ctx: egui::Context, mode: ThemeMode) {
        apply_theme(&ctx, mode);
        self.edit.theme = mode;
        let disk = theme_disk_copy(&self.saved, mode);
        match self.persist_config(&disk) {
            Ok(()) => {
                // 共享副本只改主题这一项：里面可能装着「测试识别」同步过去的
                // 未保存配置（比如刚填的新 Key），整份覆盖会把它悄悄冲掉。
                patch_shared_cfg(&self.shared_cfg, |cfg| cfg.theme = mode);
                self.saved = disk;
                self.set_status(true, "主题已切换并保存");
            }
            Err(e) => {
                // 界面已经切了（主人看得见），只是没写进文件：如实报告，
                // 下次启动会回到旧主题 —— 但别的一句话也不说
                self.set_status(false, format!("主题已切换，但写配置文件失败：{e:#}"));
            }
        }
    }

    /// 凭据区：字段与标签同排（也取消了「高级折叠」—— 接口地址就是普通一行）
    fn credentials(&mut self, ui: &mut egui::Ui, p: &Palette) {
        match self.edit.provider {
            Provider::Qwen => {
                self.secret_row(ui, p, "API Key", "qwen_key");
                self.qwen_model_row(ui, p);
                self.qwen_url_row(ui, p);
            }
            Provider::Doubao => {
                self.secret_row(ui, p, "API Key", "doubao_key");
                // 新版实时接口只需要 API Key；旧「资源 ID」不再参与请求，也不再展示。
                // 延迟档位在「识别选项」页：它是识别行为，不是凭据。
            }
            Provider::Tencent => {
                // 官方 Python SDK 构造实时识别器要的四项：APPID、SecretID、SecretKey、引擎名。
                // 不显示 TokenHub 的 API Key / 接口地址，避免主人填错一套凭证。
                self.text_row(ui, p, "AppID", "tc_app_id");
                self.secret_row(ui, p, "SecretID", "tc_secret_id");
                self.secret_row(ui, p, "SecretKey", "tc_secret_key");
                form_row(ui, "引擎", p, |ui, _w| {
                    // 必须显示实际会发给腾讯的引擎名：旧配置/导入备份里若保留了
                    // 16k_zh_en 等其他引擎，canonical_tencent_engine 会原样发送，界面不能说成 Hy-ASR。
                    let raw = self.edit.tencent.engine_model_type.trim();
                    let engine = canonical_tencent_engine(raw);
                    let (label, tip) = if engine.is_empty() || engine == TENCENT_ENGINE {
                        (
                            "Hy-ASR（混元 Hy ASR 3.0）".to_string(),
                            "实时接口的引擎名必须是 Hy-ASR（对应混元 Hy ASR 3.0）；hy-asr-3.0 是 TokenHub 同步接口的模型名，实时接口不接受它".to_string(),
                        )
                    } else {
                        (
                            format!("{engine}（非默认，实际发送此引擎）"),
                            "这是配置文件/旧备份里保留的其他实时引擎，实际请求会按这个名字发送；如需混元 Hy ASR 3.0，请在配置里把 engine_model_type 改为 Hy-ASR".to_string(),
                        )
                    };
                    ui.label(body(label).color(p.text)).on_hover_text(tip);
                });
            }
        }
    }

    /// 快捷键行：左边标题+一句话说明，右边逐个键帽 + 「重新录制」。
    fn hotkey_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal(|ui| {
            // 右侧固定留出：键帽区 148 + 间距 + 按钮 80，右边缘贴齐卡片内容区右边
            let gap = ui.spacing().item_spacing.x;
            let avail = ui.available_width();
            let ctrl_w = KEYCAPS_W + HOTKEY_BTN_W + gap;
            ui.vertical(|ui| {
                ui.set_min_width((avail - ctrl_w - gap).max(120.0));
                ui.label(bold_body("快捷键").color(p.text));
                ui.label(small("按住说话，松开自动输入").color(p.muted));
            });
            if self.capturing && self.capture_kind == CaptureKind::Normal {
                // 录制中：整块换成带淡 accent 底的提示，比干巴巴一行字更像"正在等待按键"
                egui::Frame::new()
                    .fill(tint_over(p.card, p.accent))
                    .stroke(Stroke::new(1.0, blend_over(p.border, p.accent, 0.6)))
                    .corner_radius(CornerRadius::same(R_CTRL))
                    .inner_margin(Margin::symmetric(10, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(bold_body("按下新组合").color(p.accent));
                            ui.label(small("Esc 取消").color(p.muted));
                        });
                    });
                if ghost_button(ui, p, "取消").clicked() {
                    self.end_capture();
                }
                return;
            }
            let display = hotkey::parse(&self.edit.hotkey)
                .map(|h| h.display())
                .unwrap_or_else(|_| self.edit.hotkey.clone());
            hotkey_caps(ui, p, &display);
            if secondary_button(ui, p, "重新录制", HOTKEY_BTN_W, FORM_CTRL_H).clicked() {
                self.begin_capture(ui.ctx());
            }
        });
        if let Some(err) = self.hotkey_error.clone() {
            ui.label(small(err).color(p.danger));
        }
    }

    /// 持久输入（Toggle）设置区：开关、开始手势、暂停手势、双击速度与录制/候选确认。
    fn persistent_section(&mut self, ui: &mut egui::Ui, p: &Palette) {
        enum Act {
            Toggle(bool),
            BeginStart,
            BeginStop,
            CancelCapture,
            ConfirmCandidate,
            CancelCandidate,
            ResetStop,
            Speed(DoubleTapSpeed),
        }
        const BTN_W: f32 = 80.0;
        let ctx = ui.ctx().clone();
        let mut act: Option<Act> = None;
        let mut enabled = self.edit.persistent.enabled;
        if setting_row(
            ui,
            p,
            "持久输入",
            "按一下开始持久录音，再按一下停止（普通语音）",
            &mut enabled,
            true,
        ) {
            act = Some(Act::Toggle(enabled));
        }
        ui.add_space(4.0);

        let start_parsed = hotkey::Gesture::parse(&self.edit.persistent.start).ok();
        let start_display = start_parsed
            .map(|g| g.display())
            .unwrap_or_else(|| self.edit.persistent.start.clone());
        let stop_display = match self.edit.persistent.stop.as_deref() {
            Some(s) => hotkey::Gesture::parse(s)
                .map(|g| g.display())
                .unwrap_or_else(|_| s.to_string()),
            None => match start_parsed {
                Some(hotkey::Gesture::DoubleTap(kind)) | Some(hotkey::Gesture::SingleTap(kind)) => {
                    format!("跟随开始键（单击 {}）", double_tap_label(kind))
                }
                Some(hotkey::Gesture::Combo(_)) => "跟随开始键（再按一次停）".to_string(),
                None => "跟随开始键".to_string(),
            },
        };

        // 开始 / 暂停手势并排两列：egui 的 columns 自动按可用宽度减去列距等分，
        // 不会因为列宽多算 8px 把卡片横向撑出窗口（布局测试会量）。
        ui.columns(2, |cols| {
            for (idx, (target, title, display)) in [
                (PersistentTarget::Start, "开始手势", start_display),
                (PersistentTarget::Stop, "暂停手势", stop_display),
            ]
            .into_iter()
            .enumerate()
            {
                let ui = &mut cols[idx];
                let capture_kind = if target == PersistentTarget::Start {
                    CaptureKind::PersistentStart
                } else {
                    CaptureKind::PersistentStop
                };
                let capturing_this = self.capturing && self.capture_kind == capture_kind;
                let candidate = self.persistent_candidate.filter(|(t, _)| *t == target);
                let can_reset =
                    target == PersistentTarget::Stop && self.edit.persistent.stop.is_some();
                ui.label(bold_body(title).color(p.text));
                if capturing_this {
                    ui.add(
                        egui::Label::new(small("按下组合键或双击修饰键…").color(p.accent))
                            .truncate(),
                    );
                    ui.horizontal(|ui| {
                        if ghost_button(ui, p, "取消").clicked() {
                            act = Some(Act::CancelCapture);
                        }
                    });
                } else if let Some((_, g)) = candidate {
                    ui.add(
                        egui::Label::new(
                            bold_body(format!("识别到：{}", g.display())).color(p.accent),
                        )
                        .truncate(),
                    );
                    ui.horizontal(|ui| {
                        if primary_button(ui, p, "确认", 72.0, 32.0).clicked() {
                            act = Some(Act::ConfirmCandidate);
                        }
                        if ghost_button(ui, p, "取消").clicked() {
                            act = Some(Act::CancelCandidate);
                        }
                    });
                } else {
                    ui.add(egui::Label::new(body(display.clone()).color(p.text)).truncate());
                    ui.horizontal(|ui| {
                        if secondary_button(ui, p, "重新录制", BTN_W, FORM_CTRL_H).clicked() {
                            act = Some(if target == PersistentTarget::Start {
                                Act::BeginStart
                            } else {
                                Act::BeginStop
                            });
                        }
                        if can_reset
                            && secondary_button(ui, p, "恢复跟随", BTN_W, FORM_CTRL_H).clicked()
                        {
                            act = Some(Act::ResetStop);
                        }
                    });
                }
            }
        });
        // 录制提示（整行显示，文字可换行，不会撑宽）
        if self.capturing && self.capture_kind.is_persistent() {
            let capturing_stop = self.capture_kind == CaptureKind::PersistentStop;
            egui::Frame::new()
                .fill(tint_over(p.card, p.accent))
                .stroke(Stroke::new(1.0, blend_over(p.border, p.accent, 0.6)))
                .corner_radius(CornerRadius::same(R_CTRL))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if capturing_stop {
                        ui.label(
                            bold_body(
                                "请单击一个修饰键（Ctrl / Alt / Shift / Win），或按一下组合键",
                            )
                            .color(p.accent),
                        );
                    } else {
                        ui.label(
                            bold_body(
                                "请按一下组合键，或快速连按两下同一个键（Ctrl / Alt / Shift）",
                            )
                            .color(p.accent),
                        );
                    }
                    if let Some(hint) = &self.gesture_capture_hint {
                        ui.label(small(hint.clone()).color(p.danger));
                    } else if capturing_stop {
                        ui.label(
                            small("单击松开就识别；组合键如 Win+Shift；Esc 取消").color(p.muted),
                        );
                    } else {
                        ui.label(
                            small("Win 请搭配其他键组成组合键（如 Win+Alt）；Esc 取消")
                                .color(p.muted),
                        );
                    }
                });
        }

        let mut speed = self.edit.persistent.double_tap_speed;
        if let Some(picked) = segmented_row(
            ui,
            p,
            "双击速度",
            "两下之间的最长间隔",
            "",
            &mut speed,
            &[
                DoubleTapSpeed::Fast,
                DoubleTapSpeed::Normal,
                DoubleTapSpeed::Slow,
            ],
            |s| s.label(),
        ) {
            act = Some(Act::Speed(picked));
        }

        if let Some(err) = self.persistent_error.clone() {
            wrap_label(ui, small(err).color(p.danger));
        }
        wrap_label(
            ui,
            small("开始：双击或组合键；暂停：单击修饰键（含 Win）或组合键。").color(p.muted),
        );

        match act {
            Some(Act::Toggle(on)) => {
                self.edit.persistent.enabled = on;
                self.apply_persistent_to_hook();
            }
            Some(Act::BeginStart) => {
                self.begin_capture_kind(&ctx, CaptureKind::PersistentStart);
            }
            Some(Act::BeginStop) => {
                self.begin_capture_kind(&ctx, CaptureKind::PersistentStop);
            }
            Some(Act::CancelCapture) => {
                self.end_capture();
            }
            Some(Act::ConfirmCandidate) => {
                if let Some((target, g)) = self.persistent_candidate.take() {
                    let old = self.edit.persistent.clone();
                    match target {
                        PersistentTarget::Start => self.edit.persistent.start = g.to_config(),
                        PersistentTarget::Stop => self.edit.persistent.stop = Some(g.to_config()),
                    }
                    if let Err(e) = self.validate_persistent_edit() {
                        self.edit.persistent = old;
                        self.set_status(false, format!("持久输入手势无效：{e}"));
                    } else {
                        self.apply_persistent_to_hook();
                        self.set_status(true, format!("持久输入手势已改为 {}", g.display()));
                    }
                }
            }
            Some(Act::CancelCandidate) => {
                self.persistent_candidate = None;
                self.persistent_error = None;
            }
            Some(Act::ResetStop) => {
                self.edit.persistent.stop = None;
                self.persistent_error = None;
                self.apply_persistent_to_hook();
            }
            Some(Act::Speed(s)) => {
                self.edit.persistent.double_tap_speed = s;
                self.apply_persistent_to_hook();
            }
            None => {}
        }
    }

    /// 插件管理 → 详情页里的通用「插件语音输入」设置卡片。
    ///
    /// 这是 BBVoxi 通用插件系统的语音入口（不绑定翻译插件 ID）：
    /// - 启用开关；当前快捷键（键帽 + 默认组合键徽章）；修改快捷键 / 恢复默认；
    /// - 当前使用的文本处理插件下拉框（只列出已启用+已授权+声明 text_transform 的插件）。
    fn plugin_voice_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        enum VoiceAction {
            ToggleEnabled(bool),
            BeginCapture,
            CancelCapture,
            ConfirmCandidate,
            CancelCandidate,
            RestoreDefault,
            SelectPlugin(Option<String>),
        }
        let mut action: Option<VoiceAction> = None;
        let mut enabled = self.edit.plugin_voice.enabled;
        card(p, ui, |ui, p| {
            card_header(
                ui,
                p,
                "插件语音输入",
                "按下插件语音快捷键后识别并交给当前选定的文本处理插件；普通语音快捷键始终只输出原文",
            );

            // 1) 启用插件语音快捷键
            if setting_row(
                ui,
                p,
                "启用插件语音快捷键",
                if enabled {
                    "已启用：按插件语音快捷键识别后交给下方选定的文本处理插件"
                } else {
                    "未启用：插件语音快捷键不生效（普通语音输入不受影响）"
                },
                &mut enabled,
                true,
            ) {
                action = Some(VoiceAction::ToggleEnabled(enabled));
            }
            sep(ui, p);

            // 2) 当前快捷键
            ui.label(small("当前快捷键").color(p.muted));
            ui.add_space(2.0);
            let capturing_plugin = self.capturing && self.capture_kind == CaptureKind::PluginVoice;
            if capturing_plugin {
                egui::Frame::new()
                    .fill(tint_over(p.card, p.accent))
                    .stroke(Stroke::new(1.0, blend_over(p.border, p.accent, 0.6)))
                    .corner_radius(CornerRadius::same(R_CTRL))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(bold_body("请按下新的组合键").color(p.accent));
                            ui.label(small("Esc 取消").color(p.muted));
                        });
                    });
                ui.add_space(4.0);
                if ghost_button(ui, p, "取消").clicked() {
                    action = Some(VoiceAction::CancelCapture);
                }
            } else if let Some(cand) = self.plugin_hotkey_candidate {
                // 显示识别到的组合键 → 校验 → 用户确认后保存并立即生效
                let caveat = self.plugin_hotkey_candidate_check(&cand);
                ui.horizontal(|ui| {
                    let display = cand.display();
                    hotkey_caps(ui, p, &display);
                    if cand.same_combo(
                        &hotkey::parse(&self.saved.plugin_voice.hotkey).unwrap_or_default(),
                    ) {
                        status_pill(ui, p, p.muted, "未修改");
                    }
                });
                ui.add_space(4.0);
                match caveat {
                    Ok(warning) => {
                        ui.label(
                            small(format!("识别到的组合键：{}（有效）", cand.display()))
                                .color(p.ok),
                        );
                        if let Some(w) = warning {
                            wrap_label(ui, small(w).color(p.warn));
                        }
                    }
                    Err(err) => {
                        wrap_label(ui, small(err).color(p.danger));
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let valid = self.plugin_hotkey_candidate_check(&cand).is_ok();
                    if ui
                        .add_enabled_ui(valid, |ui| {
                            primary_button(ui, p, "确认保存", 88.0, FORM_CTRL_H)
                        })
                        .inner
                        .clicked()
                    {
                        action = Some(VoiceAction::ConfirmCandidate);
                    }
                    if secondary_button(ui, p, "取消", 64.0, FORM_CTRL_H).clicked() {
                        action = Some(VoiceAction::CancelCandidate);
                    }
                    if valid {
                        wrap_label(
                            ui,
                            small("系统级快捷键无法全部自动检测；建议避开 Win+L、Ctrl+Alt+Del 等系统保留组合。")
                                .color(p.muted),
                        );
                    }
                });
            } else {
                let current = hotkey::parse(&self.edit.plugin_voice.hotkey)
                    .map(|h| h.display())
                    .unwrap_or_else(|_| self.edit.plugin_voice.hotkey.clone());
                ui.horizontal(|ui| {
                    hotkey_caps(ui, p, &current);
                    if self.edit.plugin_voice.hotkey == crate::config::DEFAULT_PLUGIN_VOICE_HOTKEY {
                        status_pill(ui, p, p.muted, "默认组合键");
                    } else {
                        status_pill(ui, p, p.accent, "自定义");
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if secondary_button(ui, p, "修改快捷键", 96.0, FORM_CTRL_H).clicked() {
                        action = Some(VoiceAction::BeginCapture);
                    }
                    if secondary_button(ui, p, "恢复默认", 80.0, FORM_CTRL_H).clicked() {
                        action = Some(VoiceAction::RestoreDefault);
                    }
                });
                if !enabled {
                    wrap_label(
                        ui,
                        small("插件语音快捷键当前未启用：启用后才会生效。").color(p.muted),
                    );
                }
            }
            if let Some(err) = self.plugin_hotkey_error.clone() {
                wrap_label(ui, small(err).color(p.danger));
            }
            sep(ui, p);

            // 3) 当前使用的文本处理插件
            ui.label(small("当前使用的文本处理插件").color(p.muted));
            ui.add_space(2.0);
            let candidates = self.plugins.text_transform_candidates();
            let active = self.plugins.active_text_plugin();
            let active_ready = self.plugins.active_text_plugin_ready();
            let selected_text = match (&active, &active_ready) {
                (Some(id), Some(_)) => candidates
                    .iter()
                    .find(|(cid, _)| cid == id)
                    .map(|(_, name)| format!("{name}（{id}）"))
                    .unwrap_or_else(|| id.clone()),
                (Some(id), None) => {
                    let name = self
                        .plugins
                        .get(id)
                        .map(|p| p.name)
                        .unwrap_or_else(|| id.clone());
                    format!("{name}（不可用，请重新选择）")
                }
                (None, _) => "请选择文本处理插件".to_string(),
            };
            let mut picked: Option<Option<String>> = None;
            egui::Frame::new()
                .fill(p.field)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(R_CTRL))
                .inner_margin(Margin::symmetric(10, 4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ComboBox::from_id_salt("plugin_voice_active_text_plugin")
                        .selected_text(body(selected_text).color(p.text))
                        .width((ui.available_width() - 8.0).max(120.0))
                        .truncate()
                        .show_ui(ui, |ui| {
                            if candidates.is_empty() {
                                ui.label(small("暂无可用的文本处理插件").color(p.muted));
                            }
                            for (id, name) in &candidates {
                                let is_sel = active.as_deref() == Some(id.as_str());
                                if ui
                                    .selectable_label(is_sel, format!("{name}（{id}）"))
                                    .clicked()
                                {
                                    picked = Some(Some(id.clone()));
                                }
                            }
                        });
                });
            if let Some(sel) = picked {
                action = Some(VoiceAction::SelectPlugin(sel));
            }
            ui.add_space(4.0);
            if candidates.is_empty() {
                wrap_label(
                    ui,
                    small("暂无可用的文本处理插件：请先在列表里启用并授权一个声明文本处理能力的插件。")
                        .color(p.muted),
                );
            } else if active.is_some() && active_ready.is_none() {
                wrap_label(
                    ui,
                    small("当前选定的插件已不可用（被禁用、卸载或未授权）：请重新选择，否则插件语音快捷键不会调用插件。")
                        .color(p.warn),
                );
            } else {
                wrap_label(
                    ui,
                    small("只列出支持文本处理、已启用并已授权的插件；只会调用选定的单个插件，不会自动串联多个插件。")
                        .color(p.muted),
                );
            }
        });

        match action {
            Some(VoiceAction::ToggleEnabled(on)) => {
                self.set_plugin_voice_enabled(on);
            }
            Some(VoiceAction::BeginCapture) => {
                self.plugin_hotkey_error = None;
                self.plugin_hotkey_candidate = None;
                self.begin_capture_kind(ui.ctx(), CaptureKind::PluginVoice);
            }
            Some(VoiceAction::CancelCapture) => {
                self.end_capture();
                self.plugin_hotkey_error = None;
            }
            Some(VoiceAction::CancelCandidate) => {
                self.plugin_hotkey_candidate = None;
                self.plugin_hotkey_error = None;
            }
            Some(VoiceAction::ConfirmCandidate) => {
                if let Some(cand) = self.plugin_hotkey_candidate.take() {
                    self.save_plugin_hotkey(cand);
                }
            }
            Some(VoiceAction::RestoreDefault) => {
                let default = hotkey::parse(crate::config::DEFAULT_PLUGIN_VOICE_HOTKEY)
                    .expect("默认插件语音快捷键必须能解析");
                self.save_plugin_hotkey(default);
            }
            Some(VoiceAction::SelectPlugin(sel)) => {
                match self.plugins.set_active_text_plugin(sel.as_deref()) {
                    Ok(Some(id)) => {
                        let msg = format!("插件语音输入当前使用的文本处理插件已切换为 {id}");
                        self.plugin_notice = Some(msg.clone());
                        self.set_status(true, msg);
                    }
                    Ok(None) => {
                        let msg = "已清空插件语音输入当前使用的文本处理插件".to_string();
                        self.plugin_notice = Some(msg.clone());
                        self.set_status(true, msg);
                    }
                    Err(e) => {
                        self.plugin_notice = Some(format!("选择文本处理插件失败：{e}"));
                        self.set_status(false, format!("选择文本处理插件失败：{e}"));
                    }
                }
            }
            None => {}
        }
    }

    /// 切换插件语音快捷键启用状态并立即落盘（同时立即更新钩子匹配）。
    fn set_plugin_voice_enabled(&mut self, on: bool) {
        if self.edit.plugin_voice.enabled == on && self.saved.plugin_voice.enabled == on {
            return;
        }
        let target = self.config_path.clone();
        self.set_plugin_voice_enabled_with(on, |disk| save_config_to_opt(disk, target.as_deref()))
    }

    fn set_plugin_voice_enabled_with(
        &mut self,
        on: bool,
        save: impl FnOnce(&Config) -> anyhow::Result<()>,
    ) {
        if on {
            if let Err(msg) = persistent_allows_plugin(
                self.saved.persistent.enabled,
                &self.saved.persistent.start,
                self.saved.persistent.stop.as_deref(),
                &self.saved.hotkey,
                &self.saved.plugin_voice.hotkey,
            ) {
                self.plugin_hotkey_error = Some(msg.clone());
                self.plugin_notice = Some(msg.clone());
                self.set_status(false, msg);
                return;
            }
        }
        let mut disk = self.saved.clone();
        disk.plugin_voice.enabled = on;
        match save(&disk) {
            Ok(()) => {
                self.edit.plugin_voice.enabled = on;
                self.saved = disk;
                patch_shared_cfg(&self.shared_cfg, |cfg| cfg.plugin_voice.enabled = on);
                self.apply_plugin_hotkey_to_hook();
                // 插件语音启用/关闭会改变持久组合键的冲突关系，重新应用一次
                self.apply_persistent_to_hook();
                let msg = if on {
                    "已启用插件语音快捷键"
                } else {
                    "已关闭插件语音快捷键（普通语音输入不受影响）"
                };
                self.plugin_notice = Some(msg.into());
                self.set_status(true, msg);
            }
            Err(e) => {
                let msg = format!("保存插件语音快捷键开关失败：{e:#}");
                self.plugin_notice = Some(msg.clone());
                self.set_status(false, msg);
            }
        }
    }

    /// 保存并立即生效一个新的插件语音快捷键。
    ///
    /// 顺序：校验（自身有效、不与普通语音/另一组快捷键冲突、非系统保留）→ 写盘 →
    /// 写盘成功才切换钩子与共享配置；写盘或校验失败时旧设置保持原样。
    /// 插件语音快捷键完整校验：基础规则 + 不与已保存且开启的持久输入手势冲突。
    /// 与 `save()` 的持久输入交叉校验保持一致，避免即时保存写出 `save()` 会拒绝的冲突组合。
    fn plugin_hotkey_candidate_check(&self, cand: &Hotkey) -> Result<Option<String>, String> {
        plugin_hotkey_validation(cand, &self.saved.hotkey).and_then(|warning| {
            persistent_allows_plugin(
                self.saved.persistent.enabled,
                &self.saved.persistent.start,
                self.saved.persistent.stop.as_deref(),
                &self.saved.hotkey,
                &cand.to_config(),
            )
            .map(|_| warning)
        })
    }

    fn save_plugin_hotkey(&mut self, candidate: Hotkey) {
        let target = self.config_path.clone();
        self.save_plugin_hotkey_with(candidate, |disk| {
            save_config_to_opt(disk, target.as_deref())
        });
    }

    fn save_plugin_hotkey_with(
        &mut self,
        candidate: Hotkey,
        save: impl FnOnce(&Config) -> anyhow::Result<()>,
    ) {
        match self.plugin_hotkey_candidate_check(&candidate) {
            Ok(_) => {}
            Err(err) => {
                self.plugin_hotkey_error = Some(err.clone());
                self.set_status(false, err);
                return;
            }
        }
        let mut disk = self.saved.clone();
        disk.plugin_voice.hotkey = candidate.to_config();
        match save(&disk) {
            Ok(()) => {
                self.edit.plugin_voice.hotkey = disk.plugin_voice.hotkey.clone();
                self.saved = disk;
                patch_shared_cfg(&self.shared_cfg, |cfg| {
                    cfg.plugin_voice.hotkey = candidate.to_config()
                });
                self.plugin_hotkey_error = None;
                self.plugin_hotkey_candidate = None;
                self.apply_plugin_hotkey_to_hook();
                // 插件语音快捷键变了：持久组合键与它的冲突关系可能变化
                self.apply_persistent_to_hook();
                let msg = format!("插件语音快捷键已改为 {}", candidate.display());
                self.plugin_notice = Some(msg.clone());
                self.set_status(true, msg);
            }
            Err(e) => {
                // 写盘失败：恢复旧设置（界面/钩子/共享配置都不动），并提示失败原因
                self.plugin_hotkey_error = Some(format!("保存快捷键失败：{e:#}"));
                self.set_status(false, format!("保存插件语音快捷键失败：{e:#}"));
            }
        }
    }

    /// 根据当前配置刷新钩子里的插件语音快捷键（未启用传 None）。
    fn apply_plugin_hotkey_to_hook(&self) {
        let hk = if self.edit.plugin_voice.enabled {
            hotkey::parse(&self.edit.plugin_voice.hotkey).ok()
        } else {
            None
        };
        hotkey::set_plugin_current(hk);
    }

    /// 自动更新的两个小窗：「发现新版本」和「装好了，要重启吗」。
    ///
    /// 为什么下载前一定要问一句（主人选的）：下载 + 替换自身是不可逆的动作，
    /// 而主人此刻可能正在干活；问一句的成本极低，装错了的代价很高。
    /// 点窗外空白/按 Esc = 取消（与关窗确认同一套规矩，绝不"悄悄开始更新"）。
    fn update_dialogs(&mut self, ctx: &egui::Context, p: &Palette) {
        match self.update.clone() {
            UpdateState::Found(rel) => {
                let mut choice: Option<bool> = None; // Some(true)=现在更新
                let modal = egui::Modal::new(egui::Id::new("bbvoxi_update_found"))
                    .frame(modal_frame(ctx, p))
                    .show(ctx, |ui| {
                        ui.set_width(360.0);
                        ui.label(heading(format!("发现新版本 v{}", rel.version)).color(p.text));
                        ui.add_space(6.0);
                        ui.label(
                            small(format!("你现在用的是 v{}", env!("CARGO_PKG_VERSION")))
                                .color(p.muted),
                        );
                        ui.add_space(8.0);
                        let notes = update::notes_summary(&rel.notes, 400);
                        if !notes.trim().is_empty() {
                            ui.label(bold_small("更新说明：").color(p.muted));
                            ui.add_space(2.0);
                            ui.label(body(notes).color(p.text));
                            ui.add_space(8.0);
                        }
                        ui.label(small(update_found_hint(self.release_kind)).color(p.muted));
                        vspace(ui, 12.0);
                        modal_footer(ui, 72.0 + 8.0 + 104.0, |ui| {
                            if ghost_button(ui, p, "取消").clicked() {
                                choice = Some(false);
                            }
                            if primary_button(ui, p, "现在更新", 104.0, 32.0).clicked() {
                                choice = Some(true);
                            }
                        });
                    });
                if modal.should_close() && choice.is_none() {
                    choice = Some(false);
                }
                match choice {
                    Some(true) => {
                        if let UpdateState::Found(rel) = self.update.clone() {
                            self.start_update_download(*rel);
                        }
                    }
                    Some(false) => {
                        self.update = UpdateState::Idle;
                        self.set_status(true, "已取消更新");
                    }
                    None => {}
                }
            }
            // 装好了：重启才生效。**绝不能自动重启** —— 主人可能正说话说到一半
            UpdateState::Installed { version } => {
                let mut choice: Option<bool> = None;
                let mut save_and_restart = false;
                let unsaved = self.has_unsaved_changes();
                let (installed_heading, installed_body, later_hint) =
                    update_installed_texts(self.release_kind, &version);
                let modal = egui::Modal::new(egui::Id::new("bbvoxi_update_done"))
                    .frame(modal_frame(ctx, p))
                    .show(ctx, |ui| {
                        ui.set_width(320.0);
                        ui.label(heading(installed_heading).color(p.text));
                        ui.add_space(6.0);
                        ui.label(body(installed_body).color(p.text));
                        ui.add_space(4.0);
                        ui.label(small(later_hint).color(p.muted));
                        // 点过「立刻重启」但被拦下（正在录音 / 有未保存改动）时，原因写在弹窗里
                        // —— 底部状态条被遮罩盖着，主人看不到会以为按钮坏了
                        if let Some(why) = &self.restart_block {
                            ui.add_space(6.0);
                            ui.label(small(why).color(p.danger));
                        }
                        vspace(ui, 12.0);
                        let group_w = if unsaved {
                            72.0 + 116.0 + 104.0 + 16.0
                        } else {
                            72.0 + 104.0 + 8.0
                        };
                        modal_footer(ui, group_w, |ui| {
                            if ghost_button(ui, p, "稍后").clicked() {
                                choice = Some(false);
                            }
                            // 弹窗挡住背景的保存按钮：有未保存改动时在弹窗里直接给「保存并重启」，
                            // 此时它是唯一主按钮，「立刻重启」降为次按钮，避免并排两个实心主按钮。
                            if unsaved {
                                if primary_button(ui, p, "保存并重启", 116.0, 32.0).clicked() {
                                    choice = Some(true);
                                    save_and_restart = true;
                                }
                                if secondary_button(ui, p, "立刻重启", 104.0, 32.0).clicked() {
                                    choice = Some(true);
                                }
                            } else if primary_button(ui, p, "立刻重启", 104.0, 32.0).clicked() {
                                choice = Some(true);
                            }
                        });
                    });
                // 点窗外空白 / 按 Esc = 「稍后」（与关窗确认同一套规矩）。
                // 少了这一句，主人按 Esc 想"晚点再说"，弹窗纹丝不动 —— 而且这个状态
                // 会一直留着，下次打开设置窗又弹一遍。
                if modal.should_close() && choice.is_none() {
                    choice = Some(false);
                }
                match choice {
                    Some(true) if save_and_restart => {
                        if self.save() {
                            self.restart_into_new_version();
                        } else if let Some(status) = &self.status {
                            self.restart_block = Some(status.text.clone());
                        }
                    }
                    Some(true) => self.restart_into_new_version(),
                    // 稍后：把状态收掉，底部反馈条上留一句"重启后生效"
                    Some(false) => {
                        self.update = UpdateState::Idle;
                        self.restart_block = None;
                        let done_msg = match self.release_kind {
                            update::ReleaseKind::Portable => {
                                format!("v{version} 已装好，下次启动生效")
                            }
                            update::ReleaseKind::Installed => {
                                // 安装包还没运行：删掉临时安装包，下次点「检查更新」重新下载
                                update::cleanup_stale_temp_installers();
                                format!("v{version} 更新已取消，安装包已清理")
                            }
                        };
                        self.set_status(true, done_msg);
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }

    /// 关窗确认（有改动还没保存时才出现）。
    ///
    /// 为什么值得做：配置改动只在内存里，只有点「保存」才落盘；旧版点 ✕ 直接隐藏
    /// 窗口 —— 改了半天 API Key / 快捷键，再打开全没了，而且一声不吭（报告第 2 条）。
    /// 三个出口都摆在明面上，选「不保存」也是主人自己的决定。
    fn close_confirm(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.confirm_close {
            return;
        }
        enum Choice {
            Save,
            Discard,
            Cancel,
        }
        let mut choice = None;
        let modal = egui::Modal::new(egui::Id::new("bbvoxi_close_confirm"))
            .frame(modal_frame(ctx, p))
            .show(ctx, |ui| {
                ui.set_width(300.0);
                ui.label(heading("有改动还没保存").color(p.text));
                ui.add_space(6.0);
                ui.label(body("直接关掉的话，这次改的内容就没了。").color(p.muted));
                // 「保存并关闭」失败过（比如快捷键格式不对）就把原因显示在对话框里：
                // 对话框是前景层，会把底部的状态条盖住，主人否则看不到"为什么没关掉"
                if let Some(status) = &self.status {
                    if !status.ok {
                        ui.add_space(6.0);
                        ui.label(body(&status.text).color(p.danger));
                    }
                }
                vspace(ui, 12.0);
                modal_footer(ui, 72.0 * 2.0 + 8.0 * 2.0 + 104.0, |ui| {
                    if ghost_button(ui, p, "取消").clicked() {
                        choice = Some(Choice::Cancel);
                    }
                    if soft_danger_button(ui, p, "不保存", 72.0, 32.0, true).clicked() {
                        choice = Some(Choice::Discard);
                    }
                    if primary_button(ui, p, "保存并关闭", 104.0, 32.0).clicked() {
                        choice = Some(Choice::Save);
                    }
                });
            });
        // 点背后空白 / 按 Esc = 取消（绝不等于"悄悄把改动丢掉"）
        if modal.should_close() && choice.is_none() {
            choice = Some(Choice::Cancel);
        }
        match choice {
            // 保存失败（快捷键格式不对等）时对话框留着、错误就显示在下面，
            // 绝不把改动悄悄丢掉
            Some(Choice::Save) => {
                if self.save() {
                    self.confirm_close = false;
                    self.hide_requested = true;
                }
            }
            Some(Choice::Discard) => {
                self.discard_changes();
                // 主题是点一下立即生效的；写盘失败后选「不保存」，界面视觉也要回到已保存主题
                apply_theme(ctx, self.saved.theme);
                self.confirm_close = false;
                self.hide_requested = true;
            }
            Some(Choice::Cancel) => self.confirm_close = false,
            // 对话框开着、主人还没选
            None => {}
        }
    }

    /// 把没保存的改动真的丢掉（关窗确认里选「不保存」时走这里）。
    ///
    /// 为什么不能只清对话框标志：设置窗实例整个进程只建一次（窗口只是 hide/show），
    /// `edit` 一直留着 —— 下次打开设置窗，被丢弃的改动会原样回来，主人再改一处
    /// 一点「保存」，它们就一起落盘了。对话框承诺的是"这次改的内容就没了"。
    ///
    /// 快捷键还得**单独恢复**：改键是立即生效的（`commit_hotkey` 里 `set_current`），
    /// 不恢复的话界面显示旧键、钩子却认新键 —— 按旧键毫无反应，重启又变回去。
    fn discard_changes(&mut self) {
        self.edit = self.saved.clone();
        self.sensitive_words_input
            .set_from_csv(&self.edit.options.sensitive_words);
        self.hotwords_input
            .set_from_csv(&self.edit.options.hotwords);
        self.hotkey_error = None;
        self.shown_key = None;
        self.status = None;
        if let Err(e) = hotkey::apply_from_config(&self.saved.hotkey) {
            // 配置文件里那个键本来就该是合法的；真出问题也要留痕，别装没看见
            self.hotkey_error = Some(format!("恢复原快捷键失败：{e}"));
        }
        // 插件语音快捷键也是即时生效的：丢弃改动时同样要恢复成已保存的那组
        self.apply_plugin_hotkey_to_hook();
        // 持久输入开关/手势也会即时改钩子：丢弃未保存改动时必须按已保存配置回滚钩子
        self.apply_persistent_to_hook();
        // 会话线程读的是 `shared_cfg`：点过「测试识别」时它已被同步成未保存的
        // `edit`，这里不一起回滚的话，按快捷键仍会拿被丢弃的配置去录音。
        self.sync_to_shared();
    }

    /// 开机自启行：勾选立即写注册表（失败会回滚开关）
    fn autostart_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let before = self.autostart;
        setting_row(
            ui,
            p,
            "开机自启",
            "登录 Windows 后在后台待命，不弹窗口",
            &mut self.autostart,
            true,
        );
        if self.autostart != before && self.autostart != self.applied_autostart {
            match autostart::set(self.autostart) {
                Ok(()) => {
                    self.applied_autostart = self.autostart;
                    self.set_status(
                        true,
                        if self.autostart {
                            "已开启开机自启"
                        } else {
                            "已关闭开机自启"
                        },
                    );
                }
                Err(e) => {
                    self.autostart = self.applied_autostart;
                    self.set_status(false, format!("{e:#}"));
                }
            }
        }
    }

    /// 底部反馈条里那一句"更新到哪一步了"（没有更新动作时返回 `None`，走原来的优先级链）。
    ///
    /// 抽成纯函数：`update_line` 里的百分比换算最容易写错（总字节未知时不能除零，
    /// 也不能显示一个假的百分比）。
    fn update_line(&self, p: &Palette) -> Option<(String, Color32)> {
        match &self.update {
            UpdateState::Idle => None,
            UpdateState::Checking => Some(("正在检查新版本…".to_string(), p.text)),
            UpdateState::Found(rel) => {
                Some((format!("发现新版本 v{}，等你确认", rel.version), p.text))
            }
            UpdateState::Downloading { done, total, .. } => Some((
                format!("正在下载新版本 {}", download_progress(*done, *total)),
                p.text,
            )),
            UpdateState::Installed { version } => {
                let text = match self.release_kind {
                    update::ReleaseKind::Portable => format!("v{version} 已装好，重启后生效"),
                    update::ReleaseKind::Installed => {
                        format!("v{version} 更新已就绪，重启后开始安装")
                    }
                };
                Some((text, p.ok))
            }
            UpdateState::Restarting { .. } => {
                let text = match self.release_kind {
                    update::ReleaseKind::Portable => "正在启动新版本…",
                    update::ReleaseKind::Installed => "正在启动更新安装程序…",
                };
                Some((text.to_string(), p.text))
            }
            // 失败**不在这里显示**：它已经作为一条状态消息说出去了（那条会自然退场），
            // 留在这里会把之后所有状态消息（保存成功、麦克风刷新…）永久压住。
            UpdateState::Failed(_) => None,
        }
    }

    /// 底部极窄状态行要显示什么；没有任何要提示的事情时返回 `None`（整行不出现）。
    ///
    /// 「最近识别」已删除：正常识别的内容去「历史记录」里看，这里只负责
    /// 出错 / 更新进度 / 操作反馈 / 剪贴板提示 / 测试识别结果这些**一次性消息**。
    /// 测试识别结果会接在其它消息后面一起显示，避免被错误提示盖住。
    fn status_line_content(&self, p: &Palette) -> Option<(String, Color32)> {
        let snap = self.shared.snapshot();
        // 录音/识别/插件处理过程中不占高度（悬浮条与顶部状态胶囊已经说明状态）
        if snap.recording || snap.recognizing || snap.plugin_processing {
            return None;
        }
        let (mut text, color) = if let Some((line, color)) = self.update_line(p) {
            // 更新进度优先于上一次识别留下的旧错误：主人刚点了按钮，
            // 正在检查/下载/重启是他此刻最关心的一句话，不能被旧错误永久挡住。
            (line, color)
        } else if let Some(status) = &self.status {
            // 界面刚产生的新反馈（已保存 / 保存失败 / 更新失败…）优先于旧识别错误
            let c = if status.ok { p.ok } else { p.danger };
            (status.text.clone(), c)
        } else if let Some(err) = &snap.error {
            (err.clone(), p.danger)
        } else if let Some(notice) = &snap.notice {
            // 结果已放进剪贴板（通常是录音途中切了窗口）。用提醒色而不是危险色：
            // 这不是故障，但主人得知道"这次的字没自动打出去，去 Ctrl+V 粘"。
            (notice.clone(), p.warn)
        } else if let Some(res) = &snap.test_result {
            // 状态行是小字正文，必须用已校验达到 4.5:1 的深色成功色；
            // 原来的装饰用亮青在浅色底上只有约 3:1，看不清。
            return Some((format!("测试识别：{res}"), p.ok));
        } else {
            return None;
        };
        if let Some(res) = &snap.test_result {
            text = format!("{text} ｜ 测试识别：{res}");
        }
        Some((text, color))
    }

    /// 画底部那条极窄状态行：单行小字 + 左侧 3px 状态竖条 + 语义浅底，悬停可看全文。
    fn status_line(&self, ui: &mut egui::Ui, p: &Palette, text: &str, color: Color32) {
        let semantic_bg = p.semantic_bg(color);
        let fill = semantic_bg.unwrap_or(p.field);
        let border = if semantic_bg.is_some() {
            blend_over(p.border, color, 0.35)
        } else {
            p.border
        };
        let out = egui::Frame::new()
            .fill(fill)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(CornerRadius::same(R_CTRL))
            // 左边多留 4px 给状态竖条，文字不贴边
            .inner_margin(Margin::symmetric(12, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(
                    egui::Label::new(small(text).color(color))
                        .truncate()
                        // 关键：关掉 Label 自带的“截断自动提示”，否则和下面
                        // on_hover_text 叠加成两个重复弹窗
                        .show_tooltip_when_elided(false),
                )
                .on_hover_text(text);
            });
        let r = out.response.rect;
        let bar = egui::Rect::from_min_size(
            egui::pos2(r.left() + 6.0, r.top() + 4.0),
            egui::vec2(3.0, (r.height() - 8.0).max(6.0)),
        );
        ui.painter().rect_filled(bar, CornerRadius::same(2), color);
    }

    // —— 底部操作条 ——

    fn actions_bar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // 状态消息显示在上方按需出现的极窄状态行里（见 `status_line_content`
        // 的优先级链）；按钮行由 `ui()` 里的 bottom_up 布局贴在窗口底。
        //
        // 排布：左边是「辅助操作」（测试识别 / 项目地址 / 检查更新），
        // 右边是「版本号 + 保存」—— 主按钮固定在最右下角，符合桌面软件习惯；
        // 更新失败时「手动下载」临时插在「检查更新」右边，最窄窗口也放得下。
        let snap = self.shared.snapshot();
        // 录音中/识别中/插件处理中都禁用「测试识别」：前者麦克风被占用，后两者会话还没结束
        let recording = snap.recording || snap.recognizing || snap.plugin_processing;
        const BTN_W: f32 = 80.0;
        const BTN_H: f32 = 34.0;
        const SAVE_W: f32 = 68.0;
        // bottom_up 布局里 horizontal 行会按 interact_size.y 预估行高；按钮实际高 34，
        // 不把预估高度对齐成 34 的话整行会多算出 4px，把面板向下撑出 4px。
        // 只在这一行临时改，完后恢复，不能让页面里的下拉框/输入框跟着变高。
        let prev_interact_h = ui.spacing().interact_size.y;
        ui.spacing_mut().interact_size.y = BTN_H;
        ui.horizontal(|ui| {
            if ui
                .add_enabled_ui(!recording, |ui| {
                    secondary_button(ui, p, "测试识别", BTN_W, BTN_H)
                })
                .inner
                .on_hover_text("点一下固定录 5 秒，结果只显示在窗口里（不会往外打字）")
                .clicked()
            {
                if !self.edit.credentials_ready() {
                    self.set_status(false, "请先填写当前服务商的凭据");
                } else {
                    self.sync_to_shared();
                    let _ = self.cmd_tx.send(Cmd::Test);
                    self.set_status(true, "已开始 5 秒测试");
                }
            }
            if secondary_button(ui, p, "项目地址", BTN_W, BTN_H).clicked() {
                if let Err(e) = open_project_page() {
                    self.set_status(false, format!("打开项目地址失败：{e}"));
                }
            }
            // 「检查更新」就摆在「项目地址」右边。更新期间按钮变灰 + 换字，
            // 免得连点几次同时跑好几个下载。
            let busy = matches!(
                self.update,
                UpdateState::Checking
                    | UpdateState::Downloading { .. }
                    | UpdateState::Restarting { .. }
            );
            let label = match self.update {
                UpdateState::Checking => "检查中…",
                UpdateState::Downloading { .. } => "下载中…",
                UpdateState::Restarting { .. } => "重启中…",
                _ => "检查更新",
            };
            if ui
                .add_enabled_ui(!busy, |ui| secondary_button(ui, p, label, BTN_W, BTN_H))
                .inner
                .on_hover_text("去 GitHub 看看有没有新版本")
                .clicked()
            {
                self.start_update_check();
            }
            // 更新失败时多给一个出口：直接去 GitHub 发布页手动下载。
            // 网络环境千奇百怪，自动更新不可能 100% 成功，主人得有条退路。
            if matches!(self.update, UpdateState::Failed(_))
                && secondary_button(ui, p, "手动下载", BTN_W, BTN_H)
                    .on_hover_text("用浏览器打开 GitHub 发布页，自己下新的 exe")
                    .clicked()
            {
                if let Err(e) = open_url(&update::releases_page()) {
                    self.set_status(false, format!("打开下载页失败：{e}"));
                }
            }

            // 右对齐一组：版本号在左、主按钮「保存」在最右
            let version = concat!("v", env!("CARGO_PKG_VERSION"));
            let ver_w = text_width(ui, version, egui::TextStyle::Small);
            let item_gap = ui.spacing().item_spacing.x;
            push_to_end(ui, ver_w + item_gap + SAVE_W);
            ui.label(small(version).color(p.muted));

            // 「有改动还没保存」改由右上角状态胶囊显示黄色「未保存」，
            // 保存按钮上不再画那个看不清的小圆点。
            let save_btn = primary_button(ui, p, "保存", SAVE_W, BTN_H);
            if save_btn.clicked() {
                self.save();
            }
        });
        ui.spacing_mut().interact_size.y = prev_interact_h;
    }

    // —— 行为 ——

    /// 保存当前编辑内容；返回是否成功（失败原因写进状态消息 / `hotkey_error`）。
    ///
    /// 返回 bool 是为了关窗确认：选了「保存并关闭」但保存失败时，必须留在窗口里
    /// 把错误显示出来，不能把改动悄悄丢掉。
    fn save(&mut self) -> bool {
        // 标签输入框里还没按回车的半截文字也要收进词典/敏感词，不能点保存就丢掉
        if !self.flush_tag_inputs() {
            return false;
        }
        // 先校验快捷键（只解析、不立刻切换钩子）：等配置真的落盘成功再切换。
        // 旧顺序是先让钩子生效再写盘 —— 写盘失败（磁盘满、配置被占用）时钩子已经
        // 换了新键、文件里还是旧键，重启前后行为不一致，且界面上只剩一句"保存失败"。
        let hk = match hotkey::parse(&self.edit.hotkey) {
            Ok(hk) => {
                self.edit.hotkey = hk.to_config();
                self.hotkey_error = None;
                hk
            }
            Err(e) => {
                self.hotkey_error = Some(format!("快捷键无效：{e}"));
                self.set_status(false, "快捷键格式不对，未保存");
                return false;
            }
        };
        // 插件语音快捷键是即时保存的，但普通快捷键改完点「保存」时同样要校验两者不重号
        if self.edit.plugin_voice.enabled {
            match hotkey::parse(&self.edit.plugin_voice.hotkey) {
                Ok(pv) => {
                    if pv.same_combo(&hk) {
                        self.set_status(
                            false,
                            format!(
                                "与插件语音快捷键「{}」冲突：请先修改插件语音快捷键",
                                pv.display()
                            ),
                        );
                        return false;
                    }
                }
                Err(e) => {
                    self.set_status(false, format!("插件语音快捷键无效：{e}"));
                    return false;
                }
            }
        }
        // 持久输入手势校验（格式/与普通或插件语音快捷键冲突/系统保留组合）：
        // 通过时顺手把字符串规范成标准写法；失败时不落盘，错误显示在持久输入区
        if let Err(e) = self.validate_persistent_edit() {
            self.set_status(false, format!("持久输入手势无效：{e}"));
            return false;
        }
        // 提示音音量夹回合法范围（滑块本身有 clamping，这里再兜一层，防止配置被改坏）
        self.edit.options.sound_volume = self.edit.options.sound_volume.min(SOUND_VOLUME_MAX);
        // 粘贴进来的接口地址 / 模型名 / 资源 ID 的首尾空白在落盘前统一去掉（和导入备份同一处实现）
        self.edit.trim_text_fields();
        match self.persist_config(&self.edit) {
            Ok(()) => {
                // 快捷键要立刻生效，不能等重启（否则用户改完按了没反应，以为坏了）
                hotkey::set_current(hk);
                self.apply_plugin_hotkey_to_hook();
                self.apply_persistent_to_hook();
                self.sync_to_shared();
                // 记下"这一份已经落盘了"：关窗前"有没有没保存的改动"就靠它
                self.saved = self.edit.clone();
                // 保存可能换了麦克风选择：性能统计页下次进入时重新探测新设备
                self.perf_mic_probe = None;
                self.perf_mic_probed_for = None;
                // 设备互联总开关以落盘配置为准：保存成功后立即启动或停止后台服务
                self.clipboard_sync
                    .set_enabled(self.edit.clipboard_sync.enabled);
                self.webdav_sync.set_config(self.edit.webdav.clone());
                self.set_status(true, "已保存");
                true
            }
            Err(e) => {
                self.set_status(false, format!("保存失败：{e:#}"));
                false
            }
        }
    }

    fn sync_to_shared(&self) {
        // 锁中毒也把数据取回来继续写，不能静默跳过导致会话线程一直用旧配置
        let mut guard = self.shared_cfg.lock().unwrap_or_else(|e| e.into_inner());
        // 会话线程读的这份配置必须已经去掉首尾空白（与点「保存」同一套口径）：
        // 否则点「测试识别」时会拿着带空格/换行的密钥或地址去建连，保存后却正常。
        let mut next = self.edit.clone();
        next.trim_text_fields();
        *guard = next;
    }

    fn begin_capture(&mut self, ctx: &egui::Context) {
        self.begin_capture_kind(ctx, CaptureKind::Normal);
    }

    /// 开始录制快捷键。`kind` 区分普通语音快捷键与插件语音快捷键：
    /// 录制期间钩子 `paused=true`，不会启动语音识别（满足「录制时不误启动语音输入」）。
    fn begin_capture_kind(&mut self, ctx: &egui::Context, kind: CaptureKind) {
        self.capturing = true;
        self.capture_kind = kind;
        self.hotkey_error = None;
        if kind == CaptureKind::PluginVoice {
            self.plugin_hotkey_error = None;
            self.plugin_hotkey_candidate = None;
        }
        if kind.is_persistent() {
            self.persistent_error = None;
            self.persistent_candidate = None;
            self.gesture_capture_state = GestureCaptureState::default();
            self.gesture_capture_hint = None;
        }
        // 上一轮留下的半截修饰键状态，不能带到这一轮来
        self.pending_mods = None;
        // 持久手势录制期间让钩子把原始按键事件（含被吞的 Win）按时间顺序发到捕获通道；
        // 普通录制不开启，避免产生垃圾事件。
        hotkey::set_capture_gesture(kind.is_persistent());
        // 钩子那边的修饰键记账也清零：它可能卡死在一个"永远按着"的修饰键上
        // （锁屏/UAC 丢过松手事件），带着它录制会把主人没按的组合录进去。
        hotkey::reset_mods();
        self.paused.store(true, Ordering::Relaxed);
        // 捕捉期间钩子是暂停的，按键会原样进到窗口。
        // 若这之前焦点还停在某个输入框（比如密钥框），按下的字母会被插进去，
        // 悄悄改坏配置 —— 所以先把键盘焦点收回来。
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }

    fn end_capture(&mut self) {
        self.capturing = false;
        let was_persistent = self.capture_kind.is_persistent();
        self.capture_kind = CaptureKind::Normal;
        self.pending_mods = None;
        if was_persistent {
            hotkey::set_capture_gesture(false);
        }
        self.gesture_capture_hint = None;
        self.paused.store(false, Ordering::Relaxed);
    }

    /// 记下/应用一个新录到的快捷键。
    ///
    /// 统一走 `parse(to_config())` 当校验器，而不是直接信任录到的东西：
    /// 录出来的组合有可能**不合法**（比如只按下一个 Shift），
    /// 校验器就是唯一的把关口，跟"主人手打配置字符串"走的是同一套规则。
    ///
    /// 插件语音快捷键录到的只是**候选**：先显示给用户确认，确认后才保存并立即生效。
    fn commit_hotkey(&mut self, candidate: Hotkey) {
        self.pending_mods = None;
        match hotkey::parse(&candidate.to_config()) {
            Ok(hk) => {
                if self.capture_kind == CaptureKind::PluginVoice {
                    // 先显示识别到的组合键与冲突/有效性校验结果，等待用户确认
                    self.plugin_hotkey_error = None;
                    self.plugin_hotkey_candidate = Some(hk);
                    self.end_capture();
                    return;
                }
                self.edit.hotkey = hk.to_config();
                hotkey::set_current(hk);
                self.hotkey_error = None;
                self.end_capture();
                // 普通语音快捷键变了：持久组合键与它的冲突关系可能变化，重新应用一次
                self.apply_persistent_to_hook();
                self.set_status(true, format!("快捷键已改为 {}", hk.display()));
            }
            Err(e) => {
                if self.capture_kind == CaptureKind::PluginVoice {
                    self.plugin_hotkey_error = Some(e.to_string());
                } else {
                    self.hotkey_error = Some(e.to_string());
                }
            }
        }
    }

    fn handle_capture(&mut self, ctx: &egui::Context) {
        if !self.capturing {
            return;
        }
        // 弹窗开着时不能继续录快捷键：主人此刻按的组合键是想操作弹窗的
        // （发现新版本、关窗确认），却会被录成新快捷键并立刻全局生效。
        if self.confirm_close
            || matches!(
                self.update,
                UpdateState::Found(_) | UpdateState::Installed { .. }
            )
        {
            self.end_capture();
            return;
        }
        // 窗口失去焦点就退出捕捉：否则钩子会一直停在「暂停」状态，按什么都没反应
        if !ctx.input(|i| i.viewport().focused.unwrap_or(true)) {
            self.end_capture();
            return;
        }
        // 捕捉期间得持续重绘，否则 eframe 只按需泵消息，
        // `current_mods()` 的变化就看不到、松手那一刻会漏掉
        ctx.request_repaint();

        // 持久输入手势（双击修饰键 / 组合键）走独立的事件通道状态机，不复用组合键捕捉
        if self.capture_kind.is_persistent() {
            self.handle_persistent_capture(ctx);
            return;
        }

        // 主键只从 egui 事件里取；修饰键一律读钩子。
        //
        // 为什么不读 `i.modifiers`：egui 的 `Modifiers` 里**根本没有 Win 这一项**，
        // 它只知道 ctrl/alt/shift/mac_cmd —— 靠它录 Ctrl+Win 会永远缺一块。
        // 钩子那边左右分开的键码都认得（见 `hotkey::MODIFIERS`），所以以它为准。
        let key = ctx.input(|i| take_main_key(&i.events));
        // Esc 单独按下 = 取消录制（符合主人直觉）。但**带着修饰键的 Esc 是主键**：
        // `MAIN_KEYS` 里本来就有 Esc，之前这里一刀切地取消，导致 Ctrl+Esc 这类
        // 组合永远录不进去（表里说支持、实际录不到，属于名不副实）。
        if key == Some(egui::Key::Escape) && hotkey::current_mods() == hotkey::Mods::default() {
            self.end_capture();
            return;
        }
        let main = match key {
            Some(k) => match hotkey::egui_key_to_vk(k) {
                Some(vk) => Some(vk),
                None => {
                    let msg =
                        "这个按键不能当快捷键，请换一个（字母、数字、F1~F24、方向键或符号）".into();
                    if self.capture_kind == CaptureKind::PluginVoice {
                        self.plugin_hotkey_error = Some(msg);
                    } else {
                        self.hotkey_error = Some(msg);
                    }
                    self.pending_mods = None;
                    return;
                }
            },
            None => None,
        };
        if let Some(hk) = capture_step(hotkey::current_mods(), main, &mut self.pending_mods) {
            self.commit_hotkey(hk);
        }
    }

    /// 持久输入手势录制：按时间顺序消费钩子发来的原始按键事件，识别出候选后结束捕捉。
    fn handle_persistent_capture(&mut self, ctx: &egui::Context) {
        // 单独 Esc = 取消录制（带修饰键的 Esc 不参与手势录制）
        let esc = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key {
                        key: egui::Key::Escape,
                        pressed: true,
                        ..
                    }
                )
            })
        });
        if esc && self.gesture_capture_state.mods_down == hotkey::Mods::default() {
            self.end_capture();
            return;
        }
        let window_ms = self.edit.persistent.double_tap_speed.window_ms();
        // 暂停手势允许「单击修饰键」；开始手势仍只允许双击或组合键
        let allow_single_tap = self.capture_kind == CaptureKind::PersistentStop;
        for ev in hotkey::drain_capture_keys() {
            if ev.vk == 0x1B {
                if ev.down && self.gesture_capture_state.mods_down == hotkey::Mods::default() {
                    self.end_capture();
                    return;
                }
                continue;
            }
            if let Some(g) = gesture_capture_event(
                &mut self.gesture_capture_state,
                ev.vk,
                ev.down,
                ev.at_ms,
                window_ms,
                allow_single_tap,
            ) {
                let target = if self.capture_kind == CaptureKind::PersistentStop {
                    PersistentTarget::Stop
                } else {
                    PersistentTarget::Start
                };
                self.persistent_candidate = Some((target, g));
                self.end_capture();
                return;
            }
        }
        gesture_capture_tick(&mut self.gesture_capture_state, hotkey::now_ms(), window_ms);
        self.gesture_capture_hint =
            gesture_capture_hint_text(self.gesture_capture_state.hint_code).map(|s| s.to_string());
    }

    /// 按当前编辑中的持久输入配置（开关/手势/速度）立即刷新钩子。
    ///
    /// 手势非法或与普通/插件语音快捷键冲突时**不生效**（传 None 禁用），
    /// 保存时 `save()` 会拦住并提示；这里只保证运行时不会带着坏配置乱触发。
    fn apply_persistent_to_hook(&self) {
        let normal = hotkey::parse(&self.edit.hotkey)
            .map(|h| h.to_config())
            .unwrap_or_default();
        let plugin = if self.edit.plugin_voice.enabled {
            hotkey::parse(&self.edit.plugin_voice.hotkey)
                .ok()
                .map(|h| h.to_config())
        } else {
            None
        };
        let (start, stop) = match hotkey::validate_persistent(
            &self.edit.persistent.start,
            self.edit.persistent.stop.as_deref(),
            &normal,
            plugin.as_deref(),
        ) {
            Ok((s, st)) => (Some(s), st),
            Err(_) => (None, None),
        };
        hotkey::set_persistent(
            self.edit.persistent.enabled,
            start,
            stop,
            self.edit.persistent.double_tap_speed.window_ms(),
        );
    }

    /// 校验当前编辑中的持久输入配置；通过时把字符串规范化成标准写法。
    fn validate_persistent_edit(&mut self) -> Result<(), String> {
        let normal = hotkey::parse(&self.edit.hotkey)
            .map(|h| h.to_config())
            .unwrap_or_default();
        let plugin = if self.edit.plugin_voice.enabled {
            hotkey::parse(&self.edit.plugin_voice.hotkey)
                .ok()
                .map(|h| h.to_config())
        } else {
            None
        };
        match hotkey::validate_persistent(
            &self.edit.persistent.start,
            self.edit.persistent.stop.as_deref(),
            &normal,
            plugin.as_deref(),
        ) {
            Ok((start, stop)) => {
                self.edit.persistent.start = start.to_config();
                self.edit.persistent.stop = stop.map(|g| g.to_config());
                self.persistent_error = None;
                Ok(())
            }
            Err(e) => {
                self.persistent_error = Some(e.clone());
                Err(e)
            }
        }
    }

    // —— 字段 ——

    /// 千问模型一行：左边下拉栏可以直接选两个官方模型，右边的输入框仍可手打自定义模型名。
    ///
    /// 为什么要"下拉 + 输入框"两个控件：egui 没有现成的"可输入下拉框"，
    /// 拆成两个最直观 —— 下拉负责"一键选官方模型"（不用背长串模型名），
    /// 输入框负责"想填别的模型也行"（老的自定义模型名原样保留）。
    fn qwen_model_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        form_row(ui, "模型", p, |ui, w| {
            let gap = ui.spacing().item_spacing.x;
            let current = self.edit.qwen.model.trim().to_string();
            // 手动填了不在预设里的模型名时，下拉显示"自定义"，不假装是某个预设
            let selected = QWEN_MODELS
                .iter()
                .find(|(id, _)| *id == current)
                .map(|(_, label)| *label)
                .unwrap_or("自定义");
            let combo = egui::ComboBox::from_id_salt("qwen_model_preset")
                .selected_text(body(selected))
                .width(120.0)
                .truncate()
                .show_ui(ui, |ui| {
                    for (id, label) in QWEN_MODELS {
                        if ui
                            .selectable_label(current == id, format!("{label}  {id}"))
                            .clicked()
                        {
                            self.edit.qwen.model = id.to_string();
                        }
                    }
                });
            // 下拉栏的实际宽度可能比 120 大，按它实际占用来算输入框剩余宽度
            let field_w = (w - combo.response.rect.width() - gap).max(80.0);
            field_edit(ui, &mut self.edit.qwen.model, false, field_w);
        });
    }

    /// 千问接口地址行：两个 3.1 模型与旧/自定义模型绑定 `base_url`（默认公共域名），
    /// 4.0 流式版绑定独立的 `base_url_v4`（默认留空，由用户填百炼业务空间地址）。
    fn qwen_url_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let is_4 = qwen_model_is_4_streaming(&self.edit.qwen.model);
        let hint = if is_4 {
            "wss://{WorkspaceId}.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference"
        } else {
            QWEN_URL
        };
        form_row(ui, "接口地址", p, |ui, w| {
            let value = self.edit.qwen.active_url_mut();
            ui.add(
                egui::TextEdit::singleline(value)
                    .desired_width(w)
                    .min_size(egui::vec2(w, FORM_CTRL_H))
                    .margin(Margin::symmetric(10, 7))
                    .hint_text(hint),
            );
        });
        let current = self.edit.qwen.active_url().trim();
        let (msg, color) = if is_4 {
            if current.is_empty() {
                (
                    "千问 4.0 不能使用公共域名 dashscope.aliyuncs.com，请填写百炼业务空间专属 wss:// 地址",
                    p.warn,
                )
            } else if url_is_qwen_public_host(current) {
                (
                    "千问 4.0 不支持公共域名 dashscope.aliyuncs.com，请改填业务空间专属 wss:// 地址",
                    p.warn,
                )
            } else if !valid_endpoint(current, &["wss://"]) {
                ("请填写有效的 wss:// 地址（不含空格）", p.warn)
            } else {
                (
                    "当前为千问 4.0 专属地址（切回 3.1 时自动使用 3.1 地址，互不覆盖）",
                    p.muted,
                )
            }
        } else if !valid_endpoint(current, &["wss://"]) {
            (
                "请填写有效的 wss:// 地址（3.1 默认：wss://dashscope.aliyuncs.com/api-ws/v1/inference）",
                p.warn,
            )
        } else {
            (
                "当前绑定两个 3.1 / 通用模型（切到 4.0 时自动切换为 4.0 专属地址，互不覆盖）",
                p.muted,
            )
        };
        ui.label(small(msg).color(color));
    }

    /// 普通文本字段一行（标签左、输入框右，输入框铺满到卡片右边）
    fn text_row(&mut self, ui: &mut egui::Ui, p: &Palette, label: &str, id: &str) {
        form_row(ui, label, p, |ui, w| {
            let value = match id {
                "tc_app_id" => &mut self.edit.tencent.app_id,
                _ => return,
            };
            field_edit(ui, value, false, w);
        });
    }

    /// 密钥字段一行：输入框内右侧嵌着"显示/隐藏"按钮（不影响输入框宽度与对齐）
    fn secret_row(&mut self, ui: &mut egui::Ui, p: &Palette, label: &str, id: &str) {
        let value = match id {
            "qwen_key" => &mut self.edit.qwen.api_key,
            "doubao_key" => &mut self.edit.doubao.api_key,
            "tc_secret_id" => &mut self.edit.tencent.secret_id,
            "tc_secret_key" => &mut self.edit.tencent.secret_key,
            _ => return,
        };
        let show = self.shown_key.as_deref() == Some(id);
        let mut toggled = false;
        // 腾讯有 SecretID / SecretKey 两行：每行的「显示/隐藏」按钮 ID 必须按字段分开，
        // 否则 egui 会把两个按钮当成同一个控件，一次点击同时触发两次翻转（等于没点）。
        ui.push_id(id, |ui| {
            toggled = secret_form_row(ui, label, p, value, show);
        });
        if toggled {
            if show {
                self.shown_key = None;
            } else {
                self.shown_key = Some(id.to_string());
            }
        }
    }
}

// —— 无状态小部件 ——

/// 竖向布局里 egui 已在上一个控件后预留 `item_spacing.y`，换算成调用方想要的净间距。
fn vspace(ui: &mut egui::Ui, gap: f32) {
    ui.add_space(gap - ui.spacing().item_spacing.y);
}

/// 卡片：一层浮在冷雾底色上的白纸，靠细边框和很淡的投影区分层级
fn card<R>(p: &Palette, ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui, &Palette) -> R) -> R {
    // 浅色主题投影带一点当前文字墨色的色调，浅蓝/米白/浅绿下不会出现突兀的紫影
    let shadow = if ui.visuals().dark_mode {
        Color32::from_black_alpha(64)
    } else {
        let [r, g, b, _] = p.text.to_array();
        Color32::from_rgba_unmultiplied(r, g, b, 18)
    };
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .shadow(egui::Shadow {
            offset: [0, 4],
            blur: 18,
            spread: 0,
            color: shadow,
        })
        .corner_radius(CornerRadius::same(R_CARD))
        .inner_margin(Margin::symmetric(18, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui, p)
        })
        .inner
}

/// 弹窗外框：用浮起的卡片底色（而非窗底 `p.bg`）与柔和深阴影拉开前后层级。
fn modal_frame(ctx: &egui::Context, p: &Palette) -> egui::Frame {
    let shadow = if ctx.global_style().visuals.dark_mode {
        Color32::from_black_alpha(92)
    } else {
        let [r, g, b, _] = p.text.to_array();
        Color32::from_rgba_unmultiplied(r, g, b, 30)
    };
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .shadow(egui::Shadow {
            offset: [0, 8],
            blur: 28,
            spread: 0,
            color: shadow,
        })
        .corner_radius(CornerRadius::same(R_CARD))
        .inner_margin(Margin::symmetric(20, 18))
}

/// 两张卡片之间的竖向净间距
const CARD_GAP: f32 = 12.0;

/// 卡片标题统一为 15px 真粗体 + 12px 说明，标题到说明净距 3px、说明到正文净距 10px。
fn card_header(ui: &mut egui::Ui, p: &Palette, title: &str, desc: &str) {
    let _ = card_header_impl(ui, p, title, desc, None);
}

/// 带右侧危险操作按钮的卡片标题，与 `card_header` 共用同一套文字基线与间距。
#[allow(clippy::too_many_arguments)]
fn card_header_action(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    desc: &str,
    btn_text: &str,
    btn_w: f32,
    btn_enabled: bool,
    tip: &str,
) -> bool {
    card_header_impl(
        ui,
        p,
        title,
        desc,
        Some((btn_text, btn_w, btn_enabled, tip)),
    )
}

#[allow(clippy::too_many_arguments)]
fn card_header_impl(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    desc: &str,
    action: Option<(&str, f32, bool, &str)>,
) -> bool {
    let total = ui.available_width().max(120.0);
    let btn_w = action.map(|a| a.1).unwrap_or(0.0);
    let text_w = if action.is_some() {
        (total - btn_w - 12.0).max(120.0)
    } else {
        total
    };
    let painter = ui.painter().clone();
    let title_g = painter.layout_no_wrap(title.to_owned(), bold_font(15.0), p.text);
    let title_h = title_g.size().y;
    let desc_g = (!desc.is_empty()).then(|| {
        painter.layout(
            desc.to_owned(),
            egui::FontId::proportional(12.0),
            p.muted,
            text_w,
        )
    });
    let desc_h = desc_g.as_ref().map(|g| g.size().y).unwrap_or(0.0);
    let desc_gap = if desc_g.is_some() { 3.0 } else { 0.0 };
    let text_h = title_h + desc_gap + desc_h;
    let head_h = if action.is_some() {
        text_h.max(FORM_CTRL_H)
    } else {
        text_h
    };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(total, head_h), egui::Sense::hover());
    selectable_galley(ui, egui::pos2(rect.left(), rect.top()), title_g);
    if let Some(g) = desc_g {
        selectable_galley(
            ui,
            egui::pos2(rect.left(), rect.top() + title_h + desc_gap),
            g,
        );
    }
    let mut clicked = false;
    if let Some((btn_text, _, btn_enabled, tip)) = action {
        let btn_rect = egui::Rect::from_min_size(
            egui::pos2(
                rect.right() - btn_w,
                rect.top() + (head_h - FORM_CTRL_H) * 0.5,
            ),
            egui::vec2(btn_w, FORM_CTRL_H),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(btn_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        let resp = soft_danger_button(&mut child, p, btn_text, btn_w, FORM_CTRL_H, btn_enabled);
        clicked = resp.clicked();
        if !tip.is_empty() {
            let _ = resp.on_hover_text(tip);
        }
    }
    vspace(ui, 10.0);
    clicked
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 按卡片可用宽度自动换行的说明文字，避免长句把面板横向撑出窗口。
fn wrap_label(ui: &mut egui::Ui, text: RichText) -> egui::Response {
    ui.add(egui::Label::new(text).wrap())
}

/// 设备列表里缩短显示 did（保留前 8 位与末 4 位便于两台同型号设备区分）。
fn short_peer_id(did: &str) -> String {
    if did.chars().count() > 14 {
        let head: String = did.chars().take(8).collect();
        let tail: String = did
            .chars()
            .rev()
            .take(4)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        format!("{head}…{tail}")
    } else {
        did.to_string()
    }
}

/// 「最近连接状态」的人话时间（最近在线 / 连接记录的相对时间）。
fn format_last_seen(last_seen: Option<i64>, now: i64) -> String {
    let Some(ts) = last_seen else {
        return "还没有连接记录".to_string();
    };
    let delta = now.saturating_sub(ts).max(0);
    if delta < 60 {
        "刚刚在线".to_string()
    } else if delta < 3600 {
        format!("{} 分钟前在线", delta / 60)
    } else if delta < 86_400 {
        format!("{} 小时前在线", delta / 3600)
    } else {
        format!("{} 天前在线", delta / 86_400)
    }
}

// —— 排版常量与语义字号 ——

/// WebDAV 图片大小上限下拉可选档位（MB）：落在配置允许的 1~20 范围内
const WEBDAV_IMAGE_MAX_MB_CHOICES: [u32; 5] = [1, 2, 5, 10, 20];

/// 表单最小标签列宽（能放下「取最近 N 条」等较长标签；超出时按实际宽度让位）
const LABEL_W: f32 = 76.0;
/// 表单里输入框 / 下拉框 / 按钮统一的行高（和 egui 默认 interact_size.y 对齐）
const FORM_CTRL_H: f32 = 30.0;
/// 开关（`toggle_glyph`）的宽度
const TOGGLE_W: f32 = 40.0;
/// 三选一分段选择器：段宽 104（能完整放下「标准 0.45 秒」），段间净距 6，总宽 324
const SEGMENT_ITEM_W: f32 = 104.0;
const SEGMENT_GAP: f32 = 6.0;
const SEGMENT_GROUP_W: f32 = SEGMENT_ITEM_W * 3.0 + SEGMENT_GAP * 2.0;
/// 快捷键行右侧「重新录制」按钮的固定宽度（和键帽一起贴齐卡片右边缘）
const HOTKEY_BTN_W: f32 = 80.0;
/// 通用页「麦克风」行右侧的宽度预算：下拉栏 + 间距 + 「刷新」按钮，贴齐卡片右边缘。
/// 下拉栏得留够：设备名最长的是「麦克风 (BY-CM1)」这种，窄了会被截成一串问号，
/// 主人就没法确认自己选的是不是想要的那台。
const MIC_CTRL_W: f32 = 252.0;
/// 「刷新」按钮的固定宽度（输入框/按钮统一右边界）
const MIC_BTN_W: f32 = 52.0;
/// 通用页「提示音音量」行右侧的宽度预算：滑块轨迹 + 间距 8 + 固定宽数值文字 + 左侧与
/// 右侧之间一格间距，合计正好贴齐卡片内容区右边。
const SOUND_CTRL_W: f32 = SOUND_SLIDER_W + SOUND_VALUE_W + 16.0;
/// 提示音音量滑块的轨迹宽度
const SOUND_SLIDER_W: f32 = 140.0;
/// 提示音音量右侧数值文字（如 "100%"）的固定宽度：宽度不变，右边缘才不会随位数晃动
const SOUND_VALUE_W: f32 = 48.0;
/// 快捷键键帽区的固定宽度：普通双键组合（如 Ctrl + Win）能完整放下，
/// 超出（四个修饰键 + 主键）就退回一整块截断键帽，完整内容悬停可见。
const KEYCAPS_W: f32 = 148.0;
/// 「显示/隐藏」按钮（嵌在密钥输入框内部右侧）的宽度
const EYE_W: f32 = 40.0;
/// 内嵌「显示/隐藏」按钮离输入框右边缘的内缩
const EYE_INSET: f32 = 4.0;
/// 密钥输入框右侧给内嵌按钮留出的文字内边距（按钮宽 + 两侧内缩）
const EYE_TEXT_PAD: i8 = (EYE_W + EYE_INSET * 2.0) as i8;

// —— 识别选项页的下拉档位 ——

/// 停顿断句的可选档位（毫秒）。**0 = 官方默认（800ms），不传该参数**。
///
/// 只给这几个安全值：天然落在千问 [200,6000] 与豆包 [300,5000] 的交集里，
/// 用户不可能选出一个被服务端拒绝的数。
/// 2000/2500 是长停顿档：说话中间思考一两秒也不会被切成两句（千问标点固定开启，
/// 切句就会在停顿处多一个句号）。
const SILENCE_CHOICES: [u32; 7] = [0, 500, 800, 1000, 1500, 2000, 2500];

/// 停顿档位的人话说明。手改配置写出怪值时如实显示，不冒充"官方默认"。
fn silence_label(ms: u32) -> String {
    match ms {
        0 => "官方默认（800 毫秒）".to_string(),
        500 => "500 毫秒（更快）".to_string(),
        800 => "800 毫秒".to_string(),
        1000 => "1000 毫秒（更完整）".to_string(),
        1500 => "1500 毫秒（最完整）".to_string(),
        2000 => "2000 毫秒（长停顿）".to_string(),
        2500 => "2500 毫秒（超长停顿）".to_string(),
        other => format!("{other} 毫秒（自定义）"),
    }
}

/// 繁体输出的下拉文字（与官方取值一一对应）
fn zh_variant_label(v: ZhVariant) -> &'static str {
    match v {
        ZhVariant::Simplified => "简体",
        ZhVariant::Traditional => "繁体（大陆）",
        ZhVariant::Taiwan => "台湾正体",
        ZhVariant::HongKong => "香港繁体",
    }
}

/// 豆包延迟档位的下拉文字：把官方三档的含义直接写在下拉选项里。
fn doubao_delay_label(v: DoubaoDelay) -> &'static str {
    match v {
        DoubaoDelay::Low => "低延迟（准确率相对较低）",
        DoubaoDelay::Medium => "均衡（兼顾延迟与准确率）",
        DoubaoDelay::High => "高准确（默认，延迟相对较高）",
    }
}

/// 标题档（对话框标题）：真粗体 19px
fn heading(text: impl Into<String>) -> RichText {
    RichText::new(text).font(bold_font(19.0))
}

/// 正文档（默认档位：字段文字、复选框、结果文本）
fn body(text: impl Into<String>) -> RichText {
    RichText::new(text)
}

/// 加粗正文（13px）：行标题、小节标题、卡片标题。
///
/// 不用 `.strong()`：egui 里它只改颜色、不会让字变粗，标题和正文一样细。
fn bold_body(text: impl Into<String>) -> RichText {
    RichText::new(text).font(bold_font(13.0))
}

/// 加粗小字（12px）：历史时间、弹窗小标题等需要重点的小字
fn bold_small(text: impl Into<String>) -> RichText {
    RichText::new(text).font(bold_font(12.0))
}

/// 按钮档
fn button_text(text: impl Into<String>) -> RichText {
    RichText::new(text).text_style(egui::TextStyle::Button)
}

/// 加粗按钮字（13px）：选中的页签 / 分段选项
fn bold_button(text: impl Into<String>) -> RichText {
    RichText::new(text).font(bold_font(13.0))
}

/// 说明档（小字：状态胶囊、版本号、次要提示）
fn small(text: impl Into<String>) -> RichText {
    RichText::new(text).text_style(egui::TextStyle::Small)
}

/// 统一表单行：`标签列(LABEL_W) | 控件列(铺满到卡片右边)`。
///
/// 标签特别长时按实际标签宽度让位，控件宽度用真实标签宽度反推，保证左右边界一致。
fn form_row(
    ui: &mut egui::Ui,
    label: impl Into<String>,
    p: &Palette,
    add: impl FnOnce(&mut egui::Ui, f32),
) {
    ui.horizontal(|ui| {
        let gap = ui.spacing().item_spacing.x;
        let total = ui.available_width();
        let label_w = ui
            .scope(|ui| {
                ui.set_min_width(LABEL_W);
                ui.label(body(label).color(p.muted));
            })
            .response
            .rect
            .width();
        let ctrl_w = (total - label_w - gap).max(80.0);
        ui.allocate_ui_with_layout(
            egui::vec2(ctrl_w, FORM_CTRL_H),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_max_width(ctrl_w);
                add(ui, ctrl_w);
            },
        );
    });
}

/// 一行并排两个等宽设置项：`[标签][控件]   [标签][控件]`。
///
/// 两列各占可用宽度的一半（中间留 16px 呼吸间距），标签列仍沿用 `LABEL_W`，
/// 两个控件同宽同高、左右对称，第一列控件左边缘与其它 `form_row` 对齐。
/// 窄窗口下两列一起收缩，不把卡片撑宽。
fn two_column_form_row(
    ui: &mut egui::Ui,
    p: &Palette,
    left_label: &str,
    right_label: &str,
    left_add: impl FnOnce(&mut egui::Ui, f32),
    right_add: impl FnOnce(&mut egui::Ui, f32),
) {
    const COLUMN_GAP: f32 = 16.0;
    ui.push_id((left_label, right_label), |ui| {
        ui.horizontal(|ui| {
            let gap = ui.spacing().item_spacing.x;
            let total = ui.available_width();
            let col_w = ((total - COLUMN_GAP) * 0.5).max(120.0);
            // 由这里精确控制两列间距，避免外层默认 item_spacing 把列距叠加变大
            ui.spacing_mut().item_spacing.x = 0.0;
            form_column(ui, p, col_w, left_label, gap, left_add);
            ui.add_space(COLUMN_GAP);
            form_column(ui, p, col_w, right_label, gap, right_add);
        });
    });
}

/// `two_column_form_row` 的单列：标签固定 `LABEL_W`，控件铺满本列剩余宽度。
fn form_column(
    ui: &mut egui::Ui,
    p: &Palette,
    col_w: f32,
    label: &str,
    gap: f32,
    add: impl FnOnce(&mut egui::Ui, f32),
) {
    ui.allocate_ui_with_layout(
        egui::vec2(col_w, FORM_CTRL_H),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let label_w = ui
                .scope(|ui| {
                    ui.set_min_width(LABEL_W);
                    ui.label(body(label).color(p.muted));
                })
                .response
                .rect
                .width();
            ui.add_space(gap);
            let ctrl_w = (col_w - label_w - gap).max(60.0);
            ui.allocate_ui_with_layout(
                egui::vec2(ctrl_w, FORM_CTRL_H),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_max_width(ctrl_w);
                    add(ui, ctrl_w);
                },
            );
        },
    );
}

/// 与输入框/下拉框同宽同高、同底色描边的全宽数字输入框。
///
/// `DragValue` 默认是小小的紧凑按钮；这里在局部 scope 里套用输入框配色，并把
/// 它撑满整列宽度、左对齐（点击后可直接输入，左右拖动可微调），与左边的下拉框
/// 形成对称的「一对控件」；同时屏蔽 egui 自带英文拖拽提示，只留中文说明。
#[allow(clippy::too_many_arguments)]
fn number_field(
    ui: &mut egui::Ui,
    p: &Palette,
    value: &mut u32,
    min: u32,
    max: u32,
    suffix: &str,
    width: f32,
    hover_text: &str,
) {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size = egui::vec2(width, FORM_CTRL_H);
        ui.spacing_mut().button_padding = egui::vec2(10.0, 7.0);
        ui.style_mut().explanation_tooltips = false;
        apply_soft_visuals(ui.visuals_mut(), p, p.field, p.border, p.text);
        ui.visuals_mut().extreme_bg_color = p.field;
        ui.visuals_mut().selection.bg_fill = p.accent.gamma_multiply(0.35);
        ui.visuals_mut().selection.stroke = Stroke::new(1.0, p.accent);
        // top_down(Align::Min) 让 DragValue 内部 AtomLayout 左对齐（与输入框/下拉框一致），
        // 同时它仍撑满 width×FORM_CTRL_H 的控件区
        ui.allocate_ui_with_layout(
            egui::vec2(width, FORM_CTRL_H),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                let resp = ui.add(
                    egui::DragValue::new(value)
                        .range(min..=max)
                        .speed(1)
                        .suffix(suffix)
                        .min_decimals(0)
                        .max_decimals(0),
                );
                if !hover_text.is_empty() {
                    resp.on_hover_text(hover_text);
                }
            },
        );
    });
}

/// 密钥行：与普通表单行共用同一套列宽；「显示/隐藏」按钮嵌在输入框内部最右侧，
/// 输入框宽度和其它行完全一致，所有输入框左右边界对齐。
fn secret_form_row(
    ui: &mut egui::Ui,
    label: &str,
    p: &Palette,
    value: &mut String,
    show_keys: bool,
) -> bool {
    let mut toggled = false;
    let eye = if show_keys { "隐藏" } else { "显示" };
    form_row(ui, label, p, |ui, w| {
        // 右侧留出内嵌按钮的宽度：文字再长也不会压到「显示/隐藏」下面
        let resp = ui.add(
            egui::TextEdit::singleline(value)
                .desired_width(w)
                .min_size(egui::vec2(w, FORM_CTRL_H))
                .password(!show_keys)
                .margin(Margin {
                    left: 10,
                    right: EYE_TEXT_PAD,
                    top: 7,
                    bottom: 7,
                }),
        );
        let rect = resp.rect;
        let btn_rect = egui::Rect::from_center_size(
            egui::pos2(rect.right() - EYE_INSET - EYE_W * 0.5, rect.center().y),
            egui::vec2(EYE_W, (rect.height() - 6.0).max(18.0)),
        );
        let btn = ui
            .interact(
                btn_rect,
                ui.make_persistent_id("secret_eye"),
                egui::Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let painter = ui.painter();
        if btn.is_pointer_button_down_on() {
            painter.rect_filled(
                btn_rect,
                CornerRadius::same(R_INNER),
                tint_over(p.card, p.accent),
            );
        } else if btn.hovered() {
            painter.rect_filled(
                btn_rect,
                CornerRadius::same(R_INNER),
                blend_over(p.card, p.accent, 0.10),
            );
        }
        let color = if btn.hovered() { p.accent } else { p.muted };
        painter.text(
            btn_rect.center(),
            egui::Align2::CENTER_CENTER,
            eye,
            egui::TextStyle::Button.resolve(ui.style()),
            color,
        );
        btn.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), eye)
        });
        toggled = btn.clicked();
    });
    toggled
}

/// 「发现新版本」弹窗里的更新流程说明（按发行类型自动区分，用户无需自己选）。
fn update_found_hint(kind: update::ReleaseKind) -> &'static str {
    match kind {
        update::ReleaseKind::Portable => {
            "更新包会从 GitHub 下载，下载完自动核对指纹，装好后需要重启一次。"
        }
        update::ReleaseKind::Installed => {
            "安装包会下载到临时目录并自动核对指纹，重启后启动安装程序完成升级；你的配置、历史记录和性能统计不会被删除。"
        }
    }
}

/// 「更新已装好 / 更新已就绪」弹窗的标题、正文与「稍后」说明（按发行类型区分）。
fn update_installed_texts(
    kind: update::ReleaseKind,
    version: &str,
) -> (&'static str, String, &'static str) {
    match kind {
        update::ReleaseKind::Portable => (
            "更新已装好",
            format!("新版本 v{version} 已经就位，重启后开始使用。"),
            "选「稍后」的话，你下次打开 BBVoxi 就是新版本了。",
        ),
        update::ReleaseKind::Installed => (
            "更新已就绪",
            format!(
                "新版本 v{version} 的安装包已经下载并通过指纹校验，重启后会启动安装程序完成升级。"
            ),
            "选「稍后」将暂不安装；需要更新时请再次点击「检查更新」。",
        ),
    }
}

/// 下载进度的人话：知道总大小时给"42%（3.5/8.0 MB）"，不知道就给已下多少。
///
/// 为什么单独抽出来：服务器没给 Content-Length 时总字节是 0，算百分比会除零；
/// 而"42%"这种数字写错了，主人一眼就能看出来 —— 值得钉一条测试。
fn download_progress(done: u64, total: u64) -> String {
    let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
    if total == 0 {
        format!("{:.1} MB", mb(done))
    } else {
        let pct = (done as f64 / total as f64 * 100.0).clamp(0.0, 100.0);
        format!("{pct:.0}%（{:.1}/{:.1} MB）", mb(done), mb(total))
    }
}

/// 一段文字在某个字号档下的宽度（自己量，不依赖 egui 的右对齐布局）
fn text_width(ui: &egui::Ui, text: &str, style: egui::TextStyle) -> f32 {
    let font = style.resolve(ui.style());
    measure_font(ui.painter(), text, &font)
}

/// 只改共享配置里的指定字段，保留其它内容（可能是「测试识别」同步过去的
/// 未保存改动）。整份覆盖会把主人刚填好准备测试的配置悄悄冲掉。
fn patch_shared_cfg(shared: &Arc<Mutex<Config>>, f: impl FnOnce(&mut Config)) {
    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard);
}

/// 把后面的内容推到行尾：先补足空白，再画。
///
/// 为什么不用 egui 的 `Layout::right_to_left` / `egui::Sides`：实测（见
/// `layout::no_text_overflows_the_window`）它们在"横向行里再套一层"时会
/// **把控件画到容器外**，右对齐的说明文字因此被窗口边缘切掉。自己量宽度、
/// 自己补空白，位置完全可控。
///
/// `width` 传后面整组控件的真实总宽（含组内间距）：`add_space(pad)` 之后
/// 下一个控件直接落在光标处，不再额外扣 item_spacing，右缘才能正好贴齐。
fn push_to_end(ui: &mut egui::Ui, width: f32) {
    let pad = (ui.available_width() - width).max(0.0);
    ui.add_space(pad);
}

// —— 顶部状态胶囊 ——

/// 状态胶囊的统一高度（与原先统计胶囊同高）
const PILL_H: f32 = 32.0;
/// 状态胶囊的圆角（正好是高度的一半，呈标准药丸形）
const PILL_RADIUS: u8 = 16;
/// 头部各控件之间的横向间距（比原来更舒展）
const HEADER_GAP: f32 = 10.0;

/// 固定字体下的一段文字宽度（胶囊自己排版、自己画，宽度必须提前算准）
fn measure_font(painter: &egui::Painter, text: &str, font: &egui::FontId) -> f32 {
    painter
        .layout_no_wrap(text.to_owned(), font.clone(), Color32::PLACEHOLDER)
        .size()
        .x
}

/// 状态胶囊的排版常量
const STATUS_PAD_X: f32 = 12.0;
const STATUS_DOT_D: f32 = 8.0;
const STATUS_DOT_GAP: f32 = 7.0;
const STATUS_FONT_SIZE: f32 = 13.0;

fn status_label_font() -> egui::FontId {
    bold_font(STATUS_FONT_SIZE)
}

/// 状态胶囊的宽度（和绘制共用同一套数字）
fn status_pill_width(ui: &egui::Ui, text: &str) -> f32 {
    measure_font(ui.painter(), text, &status_label_font())
        + STATUS_DOT_D
        + STATUS_DOT_GAP
        + STATUS_PAD_X * 2.0
}

/// 右上角的状态胶囊（语义状态使用显式浅底，避免冷底混暖色发灰）；返回响应以便挂悬停说明
fn status_pill(ui: &mut egui::Ui, p: &Palette, color: Color32, text: &str) -> egui::Response {
    let painter = ui.painter().clone();
    let w = status_pill_width(ui, text);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, PILL_H), egui::Sense::hover());
    let fill = p.semantic_bg(color).unwrap_or_else(|| {
        if color == p.muted {
            p.field
        } else {
            tint_over(p.bg, color)
        }
    });
    painter.rect_filled(rect, CornerRadius::same(PILL_RADIUS), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(PILL_RADIUS),
        Stroke::new(1.0, blend_over(p.bg, color, 0.28)),
        egui::StrokeKind::Inside,
    );
    let cy = rect.center().y;
    painter.circle_filled(
        egui::pos2(rect.left() + STATUS_PAD_X + STATUS_DOT_D / 2.0, cy),
        STATUS_DOT_D / 2.0,
        color,
    );
    let g = painter.layout_no_wrap(text.to_owned(), status_label_font(), color);
    let pos = egui::pos2(
        rect.left() + STATUS_PAD_X + STATUS_DOT_D + STATUS_DOT_GAP,
        cy - g.size().y / 2.0,
    );
    selectable_galley(ui, pos, g);
    // 文字改成可选中后，给整块胶囊补一个「只感应悬停」的响应，
    // 调用方挂的悬停说明在胶囊任意位置都能出现，也不挡文字拖选。
    ui.interact(
        rect,
        ui.id().with(("status_pill", text)),
        egui::Sense::hover(),
    )
}

/// 快捷键显示的键帽组：把 `Ctrl + Win` 拆成一颗颗小键帽，看起来像真的键盘按键。
///
/// 放不下（四个修饰键 + 主键）就退回一整块截断键帽，宽度固定为 `KEYCAPS_W`，
/// 不会把右边的「重新录制」挤出窗口；完整内容始终在悬停提示里。
fn hotkey_caps(ui: &mut egui::Ui, p: &Palette, display: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(KEYCAPS_W, 30.0), egui::Sense::hover());
    let painter = ui.painter().clone();
    let font = egui::FontId::monospace(12.0);
    let dark = ui.visuals().dark_mode;
    let measure = |s: &str| {
        painter
            .layout_no_wrap(s.to_owned(), font.clone(), p.text)
            .size()
            .x
    };
    let cap_h = 26.0;
    let y0 = rect.center().y - cap_h / 2.0;
    let paint_cap = |cap: egui::Rect| {
        // 键帽底部压 1px 影子，有一点键帽厚度感
        let shadow = Color32::from_black_alpha(if dark { 80 } else { 26 });
        painter.rect_filled(
            cap.translate(egui::vec2(0.0, 1.0)),
            CornerRadius::same(R_INNER),
            shadow,
        );
        painter.rect_filled(cap, CornerRadius::same(R_INNER), p.field);
        painter.rect_stroke(
            cap,
            CornerRadius::same(R_INNER),
            Stroke::new(1.0, p.border),
            egui::StrokeKind::Inside,
        );
    };
    let tokens: Vec<&str> = display.split(" + ").collect();
    let gap = 4.0;
    let plus_w = measure("+");
    let cap_w = |tok: &str| (measure(tok) + 14.0).max(24.0);
    let total: f32 = tokens.iter().map(|t| cap_w(t)).sum::<f32>()
        + tokens.len().saturating_sub(1) as f32 * (gap * 2.0 + plus_w);
    if !tokens.is_empty() && total <= KEYCAPS_W {
        let mut x = rect.left();
        for (i, tok) in tokens.iter().enumerate() {
            if i > 0 {
                let center = egui::pos2(x + gap + plus_w / 2.0, rect.center().y);
                let g = painter.layout_no_wrap("+".to_owned(), font.clone(), p.muted);
                selectable_galley(ui, center - g.size() / 2.0, g);
                x += gap * 2.0 + plus_w;
            }
            let w = cap_w(tok);
            let cap = egui::Rect::from_min_size(egui::pos2(x, y0), egui::vec2(w, cap_h));
            paint_cap(cap);
            let g = painter.layout_no_wrap((*tok).to_owned(), font.clone(), p.text);
            selectable_galley(ui, cap.center() - g.size() / 2.0, g);
            x += w;
        }
    } else {
        let cap =
            egui::Rect::from_min_size(egui::pos2(rect.left(), y0), egui::vec2(KEYCAPS_W, cap_h));
        paint_cap(cap);
        let mut shown = display.to_string();
        while !shown.is_empty() && measure(&shown) > KEYCAPS_W - 16.0 {
            shown.pop();
        }
        if shown.chars().count() < display.chars().count() && !shown.is_empty() {
            shown.push('…');
        }
        let g = painter.layout_no_wrap(shown, font, p.text);
        selectable_galley(
            ui,
            egui::pos2(cap.left() + 8.0, cap.center().y - g.size().y / 2.0),
            g,
        );
    }
    // 与状态胶囊同理：给整块键帽区补一个只感应悬停的响应，悬停提示不挡文字拖选
    let _ = resp;
    ui.interact(
        rect,
        ui.id().with(("hotkey_caps", display)),
        egui::Sense::hover(),
    )
}

// —— 插件管理页排版辅助（v1.10.1）：让按键与文字对齐、分组清晰 ——

/// 「插件管理」卡片顶部两个操作按钮的统一宽度
const PLUGIN_TOP_BTN_W: f32 = 112.0;
/// 已安装插件操作区第一行（启用/停止/健康检查/详情）按钮的统一宽度
const PLUGIN_STATE_BTN_W: f32 = 76.0;
/// 已安装插件操作区第二行（插件设置/打开配置目录）按钮的统一宽度
const PLUGIN_TOOL_BTN_W: f32 = 104.0;
/// 已安装插件操作区「卸载…」危险按钮宽度（单独靠右摆放）
const PLUGIN_DANGER_BTN_W: f32 = 76.0;

/// 插件能力代码 → 中文说明（主人看不懂英文代码，界面一律显示中文）。
fn plugin_capability_label(code: &str) -> &str {
    match code {
        "text_transform" => "文本处理",
        "echo" => "回声测试",
        other => other,
    }
}

/// 插件事件代码 → 中文说明。
fn plugin_event_label(code: &str) -> &str {
    match code {
        "app_start" => "程序启动",
        "app_exit" => "程序退出",
        "asr_result" => "识别结果",
        "config_changed" => "配置变更",
        "user_invoke" => "用户触发",
        other => other,
    }
}

/// 插件权限代码 → 中文说明。
fn plugin_permission_label(code: &str) -> &str {
    match code {
        "receive_events" => "接收订阅事件",
        "read_input_text" => "读取输入文本",
        "return_text" => "返回处理文本",
        "own_config" => "读写自身配置",
        other => other,
    }
}

/// 插件元信息的一对「标签：值」：标签次要色、值正文色，超出列宽自动截断并悬停看全文。
fn plugin_kv_label(ui: &mut egui::Ui, p: &Palette, label: &str, value: &str, width: f32) {
    let font = egui::TextStyle::Small.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &format!("{label}："),
        0.0,
        egui::TextFormat {
            font_id: font.clone(),
            color: p.muted,
            ..Default::default()
        },
    );
    job.append(
        value,
        0.0,
        egui::TextFormat {
            font_id: font,
            color: p.text,
            ..Default::default()
        },
    );
    ui.allocate_ui_with_layout(
        egui::vec2(width, 18.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_max_width(width);
            ui.add(egui::Label::new(job).truncate());
        },
    );
}

/// 已安装插件的元信息网格：ID 独占一行，其余按两列对齐（标签/值左右边界一致）。
fn plugin_meta_grid(ui: &mut egui::Ui, p: &Palette, info: &crate::plugins::manager::PluginInfo) {
    const COLUMN_GAP: f32 = 16.0;
    let total = ui.available_width();
    let col_w = ((total - COLUMN_GAP) / 2.0).max(120.0);
    let mut cells: Vec<(&str, String)> = vec![
        (
            "作者",
            if info.author.trim().is_empty() {
                "—".to_string()
            } else {
                info.author.clone()
            },
        ),
        (
            "接口版本",
            info.api_version
                .map(|v| v.to_string())
                .unwrap_or_else(|| "—".into()),
        ),
        ("空闲退出", format!("{} 秒", info.idle_timeout_secs)),
    ];
    if info.capabilities.iter().any(|c| c == "text_transform") {
        cells.push((
            "文本处理等待",
            format!("{:.1} 秒", info.text_transform_timeout_ms as f64 / 1000.0),
        ));
    }
    if !info.capabilities.is_empty() {
        let names: Vec<&str> = info
            .capabilities
            .iter()
            .map(|c| plugin_capability_label(c))
            .collect();
        cells.push(("能力", names.join("、")));
    }
    if !info.events.is_empty() {
        let names: Vec<&str> = info.events.iter().map(|e| plugin_event_label(e)).collect();
        cells.push(("事件", names.join("、")));
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        plugin_kv_label(ui, p, "ID", &info.id, total);
        for pair in cells.chunks(2) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                plugin_kv_label(ui, p, pair[0].0, &pair[0].1, col_w);
                if let Some((label, value)) = pair.get(1) {
                    ui.add_space(COLUMN_GAP);
                    plugin_kv_label(ui, p, label, value, col_w);
                }
            });
        }
    });
}

/// 单个权限小标签：已授予为绿色浅底，尚未授权为灰底；悬停可看权限代码与授予状态。
fn plugin_permission_chip(
    ui: &mut egui::Ui,
    p: &Palette,
    text: &str,
    granted: bool,
    hover: String,
) {
    let font = egui::TextStyle::Small.resolve(ui.style());
    let text_w = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), Color32::PLACEHOLDER)
        .size()
        .x;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(text_w + 14.0, 20.0), egui::Sense::hover());
    let (fill, border, color) = if granted {
        (p.ok_bg, blend_over(p.border, p.ok, 0.40), p.ok)
    } else {
        (p.card, p.border, p.muted)
    };
    {
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(R_INNER), fill);
        painter.rect_stroke(
            rect,
            CornerRadius::same(R_INNER),
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
    }
    let g = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    selectable_galley(ui, rect.center() - g.size() / 2.0, g);
    ui.interact(rect, ui.next_auto_id(), egui::Sense::hover())
        .on_hover_text(hover);
}

/// 权限一行：`权限：` + 中文权限小标签（自动换行）+ 授予情况汇总。
fn plugin_permissions_row(
    ui: &mut egui::Ui,
    p: &Palette,
    info: &crate::plugins::manager::PluginInfo,
) {
    let granted_count = info
        .permissions
        .iter()
        .filter(|perm| info.granted.iter().any(|g| g == *perm))
        .count();
    let all_granted = granted_count == info.permissions.len();
    // 小标签高 20px，不让 horizontal_wrapped 按默认 30px 预留行高
    let prev_interact_h = ui.spacing().interact_size.y;
    ui.spacing_mut().interact_size.y = 20.0;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
        ui.label(small("权限：").color(p.muted));
        for perm in &info.permissions {
            let granted = info.granted.iter().any(|g| g == perm);
            let label = plugin_permission_label(perm);
            let hover = format!(
                "{label}（{perm}）· {}",
                if granted { "已授予" } else { "尚未授予" }
            );
            plugin_permission_chip(ui, p, label, granted, hover);
        }
        let (summary, color) = if all_granted {
            ("已全部授予".to_string(), p.ok)
        } else if granted_count == 0 {
            ("尚未授权".to_string(), p.muted)
        } else {
            (
                format!("已授予 {granted_count}/{}", info.permissions.len()),
                p.warn,
            )
        };
        ui.label(small(summary).color(color));
    });
    ui.spacing_mut().interact_size.y = prev_interact_h;
}

/// 插件页状态胶囊的颜色与文字（与主界面状态胶囊同一套视觉）。
fn plugin_state_view(state: &crate::plugins::PluginState, p: &Palette) -> (Color32, &'static str) {
    use crate::plugins::PluginState as S;
    match state {
        S::Discovered | S::Disabled => (p.muted, state.label()),
        S::Available | S::Stopped => (p.accent, state.label()),
        S::Starting | S::Running | S::Idle | S::Stopping => (p.ok, state.label()),
        S::Faulted => (p.danger, state.label()),
        S::Incompatible => (p.warn, state.label()),
    }
}

/// 用 Windows 原生文件夹选择器挑一个本地插件目录（含 plugin.json 的目录）。
/// 用户取消返回 None；非 Windows 平台返回 None。
#[cfg(windows)]
fn pick_plugin_folder() -> Option<std::path::PathBuf> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BIF_EDITBOX, BIF_NEWDIALOGSTYLE,
        BIF_RETURNONLYFSDIRS, BROWSEINFOW,
    };
    let title: Vec<u16> = "选择插件目录（包含 plugin.json）"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let flags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX;
    let mut display = vec![0u16; 260];
    let bi = BROWSEINFOW {
        hwndOwner: HWND::default(),
        pidlRoot: std::ptr::null_mut(),
        pszDisplayName: PWSTR(display.as_mut_ptr()),
        lpszTitle: windows::core::PCWSTR(title.as_ptr()),
        ulFlags: flags,
        lpfn: None,
        lParam: windows::Win32::Foundation::LPARAM(0),
        iImage: 0,
    };
    unsafe {
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut path_buf = [0u16; 260];
        let ok = SHGetPathFromIDListW(pidl, &mut path_buf).as_bool();
        CoTaskMemFree(Some(pidl as *const core::ffi::c_void));
        if !ok {
            return None;
        }
        let len = path_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(path_buf.len());
        let path = String::from_utf16_lossy(&path_buf[..len]);
        Some(std::path::PathBuf::from(path))
    }
}

#[cfg(not(windows))]
fn pick_plugin_folder() -> Option<std::path::PathBuf> {
    None
}

/// 用系统资源管理器打开一个目录（不存在则先创建）。
#[cfg(windows)]
fn open_folder(dir: &std::path::Path) -> Result<(), String> {
    let _ = std::fs::create_dir_all(dir);
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let target: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    let code = result.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("系统拒绝打开目录（错误码 {code}）"))
    }
}

#[cfg(not(windows))]
fn open_folder(_dir: &std::path::Path) -> Result<(), String> {
    Err("仅支持 Windows".into())
}

/// 一行设置（行卡片）：左边标题 + 说明两行字，右边一个开关，**整行可点**。
///
/// 为什么说明要摆到明面上：旧版把说明全收进悬停气泡，不把鼠标停在小圆圈上
/// 就不知道开关是干嘛的；说明跟着标题走，「直观」就从这里来。
/// 禁用时说明换成"为什么不支持"，而不是给一个拨了没反应的开关。
fn setting_row(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    desc: &str,
    value: &mut bool,
    enabled: bool,
) -> bool {
    setting_row_impl(ui, p, title, desc, None, value, enabled)
}

/// 同 `setting_row`，但鼠标停在整行上时额外显示一句完整说明。
///
/// 界面上只留一句短说明，详细解释放悬停里，减少视觉噪音。
fn setting_row_tip(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    desc: &str,
    tip: &str,
    value: &mut bool,
    enabled: bool,
) -> bool {
    setting_row_impl(ui, p, title, desc, Some(tip), value, enabled)
}

fn setting_row_impl(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    desc: &str,
    tip: Option<&str>,
    value: &mut bool,
    enabled: bool,
) -> bool {
    let mut toggled = false;
    ui.push_id(title, |ui| {
        // 行整体可点（含开关区域）：开关只是行内的一个"显示件"，
        // 点击统一在这一层处理，不会出现"点了开关切换两次"。
        // egui 0.35 的 Frame 没有 sense()，所以先画再对整个区域 interact。
        //
        // 先占一个空形状的位置，等知道整行矩形后把"悬停底色"回填到内容后面：
        // 可点的整行如果没悬停反馈，主人根本不知道能点。
        let bg_idx = ui.painter().add(egui::Shape::Noop);
        let inner = egui::Frame::new()
            .corner_radius(CornerRadius::same(R_CTRL))
            // 上下 5：行距预算紧（Options 页 5+ 行开关 + 语言行），每行省 2px；
            // 左右不再额外缩进 8px，行内容与分隔线、其它表单行共用同一条左右边界
            .inner_margin(Margin::symmetric(0, 5))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let gap = ui.spacing().item_spacing.x;
                    let avail = ui.available_width();
                    ui.vertical(|ui| {
                        ui.set_min_width((avail - TOGGLE_W - gap).max(120.0));
                        ui.label(bold_body(title).color(p.text));
                        ui.label(small(desc).color(p.muted));
                    });
                    toggle_glyph(ui, p, *value, enabled);
                });
            });
        let rect = inner.response.rect;
        let resp = ui.interact(rect, ui.id().with("row"), egui::Sense::click());
        let resp = match tip {
            Some(tip) => resp.on_hover_text(tip),
            None => resp,
        };
        if enabled {
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            let alpha = if ui.visuals().dark_mode { 0.09 } else { 0.055 };
            if resp.hovered() {
                ui.painter().set(
                    bg_idx,
                    egui::Shape::rect_filled(
                        rect,
                        CornerRadius::same(R_CTRL),
                        blend_over(p.card, p.accent, alpha),
                    ),
                );
            } else {
                ui.painter().set(bg_idx, egui::Shape::Noop);
            }
            if resp.clicked() {
                *value = !*value;
                toggled = true;
            }
        }
    });
    toggled
}

/// 开关的显示件（iOS 风格轨道 + 圆点，滑动有 0.12s 过渡）。
///
/// 只画、不响应点击（点击由所在行统一处理，见 `setting_row`）。
/// egui 自带的 Checkbox 在这里不合适：方框 + 文字的宽度不受控，
/// 右对齐会被挤歪，而且视觉上更像"打勾的清单"而不是"拨的开关"。
fn toggle_glyph(ui: &mut egui::Ui, p: &Palette, on: bool, enabled: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(TOGGLE_W, 22.0), egui::Sense::hover());
    // 动画值 0..1：egui 自带的插值，同一个 id 下每帧自动推进
    let v = ui
        .ctx()
        .animate_bool_with_time(ui.id().with("knob"), on, 0.12);
    // 开启态用主色实心轨道；关闭态用显式 `toggle_off` 轨道（浅色圆点 ≥ 3:1，深色不抢开启态）。
    let (track, border) = if !enabled {
        (p.field, p.border)
    } else if on {
        (p.primary, p.primary)
    } else {
        (p.toggle_off, p.toggle_off)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(11), track);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(11),
        Stroke::new(1.0, border),
        egui::StrokeKind::Middle,
    );
    let d = 16.0;
    let pad = 3.0;
    let x0 = rect.left() + pad + d / 2.0;
    let x1 = rect.right() - pad - d / 2.0;
    let cx = egui::lerp(x0..=x1, v);
    let cy = rect.center().y;
    let dot = if !enabled {
        p.muted.gamma_multiply(0.6)
    } else if on {
        Color32::WHITE
    } else if ui.visuals().dark_mode {
        Color32::from_rgb(0xE4, 0xE1, 0xF0)
    } else {
        Color32::WHITE
    };
    // 圆点下面压一点很淡的影子，让开关有「浮起来」的立体感
    ui.painter().circle_filled(
        egui::pos2(cx, cy + 1.0),
        d / 2.0,
        Color32::from_black_alpha(if enabled { 32 } else { 18 }),
    );
    ui.painter().circle_filled(egui::pos2(cx, cy), d / 2.0, dot);
}

/// 卡片内部的分组分隔线：上下各留 8px 净空白
fn sep(ui: &mut egui::Ui, p: &Palette) {
    vspace(ui, 8.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(0), p.border);
    vspace(ui, 8.0);
}

/// 模型专属区紧凑分隔线：上下各留 4px 净空白，避免选项密集区被拉大。
fn sep_tight(ui: &mut egui::Ui, p: &Palette) {
    vspace(ui, 4.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(0), p.border);
    vspace(ui, 4.0);
}

fn field_edit(ui: &mut egui::Ui, value: &mut String, password: bool, width: f32) {
    ui.add(
        egui::TextEdit::singleline(value)
            .desired_width(width)
            // 统一行高：和下拉框、按钮同一基准线
            .min_size(egui::vec2(width, FORM_CTRL_H))
            .password(password)
            // 上下 7：和下拉框/按钮（30 框高 + 描边圆角，实测约 31）落在同一高度
            .margin(Margin::symmetric(10, 7)),
    );
}

/// 次要按钮：浅灰底 + 细边框，悬停/按下有 accent 叠加反馈。
/// 文字由 painter 直接按矩形中心绘制，确保在 `top_down(Align::Min)` 等任意父布局下都严格居中。
fn secondary_button(
    ui: &mut egui::Ui,
    p: &Palette,
    text: &str,
    min_w: f32,
    height: f32,
) -> egui::Response {
    let enabled = ui.is_enabled();
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text_w = measure_font(ui.painter(), text, &font);
    let w = min_w.max(text_w + 20.0);
    let response = ui
        .scope(|ui| {
            apply_soft_visuals(ui.visuals_mut(), p, p.field, p.border, p.text);
            ui.add(
                egui::Button::new("")
                    .min_size(egui::vec2(w, height))
                    .corner_radius(CornerRadius::same(R_CTRL)),
            )
        })
        .inner;
    ui.painter().text(
        response.rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        font,
        p.text,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, text));
    response
}

/// 主按钮：开启时深紫底 + 纯白真粗体字，禁用时浅灰底 + 深色字；文字只画一次不发虚。
fn primary_button(
    ui: &mut egui::Ui,
    p: &Palette,
    text: &str,
    min_w: f32,
    height: f32,
) -> egui::Response {
    let enabled = ui.is_enabled();
    let font = bold_font(13.0);
    let text_w = measure_font(ui.painter(), text, &font);
    let w = min_w.max(text_w + 24.0);
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let response = ui
        .scope(|ui| {
            let v = ui.visuals_mut();
            for state in [
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
            ] {
                state.weak_bg_fill = Color32::TRANSPARENT;
                state.bg_fill = Color32::TRANSPARENT;
                state.bg_stroke = Stroke::NONE;
                state.fg_stroke = Stroke::new(1.0, Color32::WHITE);
            }
            ui.add(
                egui::Button::new("")
                    .min_size(egui::vec2(w, height))
                    .corner_radius(CornerRadius::same(R_CTRL)),
            )
        })
        .inner;
    let rect = response.rect;
    let painter = {
        let mut pnt = ui.painter().clone();
        // 禁用时自定义绘制不走外层透明度淡化，直接用不透明灰底+深字，保证文字对比度 ≥ 4.5
        if !enabled {
            pnt.set_opacity(1.0);
        }
        pnt
    };
    painter.set(
        bg_idx,
        egui::Shape::rect_filled(
            rect,
            CornerRadius::same(R_CTRL),
            if enabled { p.primary } else { p.field },
        ),
    );
    if enabled && response.is_pointer_button_down_on() {
        painter.rect_filled(
            rect,
            CornerRadius::same(R_CTRL),
            Color32::from_black_alpha(26),
        );
    } else if enabled && response.hovered() {
        painter.rect_filled(
            rect,
            CornerRadius::same(R_CTRL),
            Color32::from_rgba_unmultiplied(255, 255, 255, 28),
        );
    }
    if enabled && response.has_focus() {
        painter.rect_stroke(
            rect,
            CornerRadius::same(R_CTRL),
            Stroke::new(1.0, blend_over(p.primary, Color32::WHITE, 0.6)),
            egui::StrokeKind::Inside,
        );
    }
    if !enabled {
        painter.rect_stroke(
            rect,
            CornerRadius::same(R_CTRL),
            Stroke::new(1.0, p.border),
            egui::StrokeKind::Inside,
        );
    }
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        font,
        if enabled { Color32::WHITE } else { p.muted },
    );
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), text));
    response
}

/// 安静取消按钮：常态无底无边，悬停才出淡紫底；固定 32px 高与弹窗确认键同高。
fn ghost_button(ui: &mut egui::Ui, p: &Palette, text: &str) -> egui::Response {
    ui.scope(|ui| {
        let v = ui.visuals_mut();
        v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        v.widgets.inactive.bg_fill = Color32::TRANSPARENT;
        v.widgets.inactive.bg_stroke = Stroke::NONE;
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.muted);
        for state in [&mut v.widgets.hovered, &mut v.widgets.active] {
            let fill = blend_over(p.card, p.accent, 0.10);
            state.weak_bg_fill = fill;
            state.bg_fill = fill;
            state.bg_stroke = Stroke::NONE;
            state.fg_stroke = Stroke::new(1.0, p.accent);
        }
        ui.add(
            egui::Button::new(button_text(text))
                .min_size(egui::vec2(72.0, 32.0))
                .corner_radius(CornerRadius::same(R_CTRL)),
        )
    })
    .inner
}

/// 弹窗底部按钮行：整组靠右对齐弹窗内容右沿，按钮统一 32px 高。
fn modal_footer(ui: &mut egui::Ui, group_w: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        push_to_end(ui, group_w);
        add(ui);
    });
}

// —— 历史记录列表 ——

/// 窗口很矮时列表至少保留这么高（页面整体滚动还能看全）
const HISTORY_LIST_MIN_H: f32 = 120.0;
/// 卡片底部内边距 + 留一点余量，避免列表面把页面撑出多余的滚动条
const CARD_BOTTOM_PAD: f32 = 14.0;
/// 右上角「清空」按钮宽度
const CLEAR_BTN_W: f32 = 64.0;
/// 每条记录里的「复制」按钮宽度
const COPY_BTN_W: f32 = 48.0;
/// 历史记录每条固定排版高度（当前字体/边距下实测 42：紧凑单行内容 + Frame 上下内边距；
/// 布局测试 `history_list_virtualizes_offscreen_rows` 钉住 42+5=47 的行距）。
/// 虚拟滚动按它计算总高度并只绘制可见的几行，外观与逐条排版完全一致；历史存满 500 条时
/// 不再为屏幕外的几百条建排版缓存与字形栅格化。
const HISTORY_ROW_H: f32 = 42.0;
/// 历史记录行间距（放进 `show_rows` 计算滚动总高时与 `HISTORY_ROW_H` 相加）
const HISTORY_ROW_GAP: f32 = 5.0;

/// 手绘时钟图标：圆框 + 两根指针（不依赖字体里有没有时钟字符）
fn paint_clock_icon(painter: &egui::Painter, center: egui::Pos2, radius: f32, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    painter.circle_stroke(center, radius, stroke);
    // 分针朝上、时针朝右
    painter.line_segment([center, center + egui::vec2(0.0, -radius * 0.55)], stroke);
    painter.line_segment([center, center + egui::vec2(radius * 0.42, 0.0)], stroke);
}

/// 危险操作按钮（「清空」「不保存」）：开启态显式淡红底+红字，禁用态中性灰底+灰字；
/// 文字直接按矩形中心绘制，确保在任意父布局下严格居中且禁用态对比度 ≥ 4.5。
fn soft_danger_button(
    ui: &mut egui::Ui,
    p: &Palette,
    text: &str,
    min_w: f32,
    height: f32,
    enabled: bool,
) -> egui::Response {
    let font = bold_font(13.0);
    let text_w = measure_font(ui.painter(), text, &font);
    let w = min_w.max(text_w + 20.0);
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let response = ui
        .scope(|ui| {
            ui.spacing_mut().interact_size.y = height;
            let v = ui.visuals_mut();
            for state in [
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
            ] {
                state.weak_bg_fill = Color32::TRANSPARENT;
                state.bg_fill = Color32::TRANSPARENT;
                state.bg_stroke = Stroke::NONE;
                state.fg_stroke = Stroke::new(1.0, p.danger);
            }
            ui.add_enabled(
                enabled,
                egui::Button::new("")
                    .min_size(egui::vec2(w, height))
                    .corner_radius(CornerRadius::same(R_CTRL)),
            )
        })
        .inner;
    let rect = response.rect;
    let painter = {
        let mut pnt = ui.painter().clone();
        if !enabled {
            pnt.set_opacity(1.0);
        }
        pnt
    };
    let (fill, border, fg) = if !enabled {
        (p.field, p.border, p.muted)
    } else if response.is_pointer_button_down_on() {
        (blend_over(p.danger_bg, p.danger, 0.14), p.danger, p.danger)
    } else if response.hovered() {
        (blend_over(p.danger_bg, p.danger, 0.08), p.danger, p.danger)
    } else {
        (p.danger_bg, blend_over(p.border, p.danger, 0.35), p.danger)
    };
    painter.set(
        bg_idx,
        egui::Shape::rect_filled(rect, CornerRadius::same(R_CTRL), fill),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(R_CTRL),
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, text, font, fg);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, text));
    response
}

/// 每条历史记录的「复制」小按钮：白底细边，固定尺寸保证每条记录右边对齐
fn history_copy_button(ui: &mut egui::Ui, p: &Palette) -> egui::Response {
    ui.scope(|ui| {
        // 按钮默认会被全局 interact_size.y(30) 撑高；这里压到 22 才是真正的紧凑单行
        ui.spacing_mut().interact_size.y = 22.0;
        apply_soft_visuals(ui.visuals_mut(), p, p.card, p.border, p.text);
        ui.add(
            egui::Button::new(small("复制").color(p.text))
                .min_size(egui::vec2(COPY_BTN_W, 22.0))
                .corner_radius(CornerRadius::same(R_INNER)),
        )
    })
    .inner
}

/// 画一条历史记录（紧凑单行）：
/// `🕐 时间  耗时  正文（单行省略）  [复制]`
///
/// 原来「转写结果」单独占一行、耗时单独靠右，一条要 78px 高，一屏只看得到两条；
/// 压成单行后约 32px 高，同样高度能多看两倍记录。悬停正文可看全文，复制拿完整内容。
fn history_entry(ui: &mut egui::Ui, p: &Palette, entry: &history::Entry, today: &str) -> bool {
    let mut copy_clicked = false;
    egui::Frame::new()
        .fill(p.field)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(R_CTRL))
        .inner_margin(Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
            ui.horizontal(|ui| {
                // 左：时钟 + 时间 + 耗时
                let (icon_rect, _) =
                    ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                paint_clock_icon(ui.painter(), icon_rect.center(), 5.0, p.muted);
                ui.label(bold_small(history::display_time(&entry.at, today)).color(p.text));
                ui.label(small(history::display_duration(entry.ms)).color(p.muted));
                // 中：正文占满剩余宽度（给右侧复制按钮留出位置），单行截断
                let item = ui.style().spacing.item_spacing.x;
                let text_w = (ui.available_width() - COPY_BTN_W - item).max(40.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(text_w, 20.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_max_width(text_w);
                        ui.add(
                            egui::Label::new(body(&entry.text).color(p.text))
                                .truncate()
                                // 关闭 Label 自带的“截断显示全文”提示：下面已经显式
                                // 挂了 on_hover_text，不关会叠出两个一模一样的弹窗
                                .show_tooltip_when_elided(false),
                        )
                        .on_hover_text(&entry.text);
                    },
                );
                // 右：「复制」按钮
                if history_copy_button(ui, p).clicked() {
                    copy_clicked = true;
                }
            });
        });
    copy_clicked
}

/// 改键捕捉是否已经失效（界面久久没被绘制）。
///
/// 抽成纯函数只是为了能把 `CAPTURE_IDLE_LIMIT` 这条边界钉死在单测里 ——
/// 这里判错的代价很不对称：判漏了，`paused` 会永远留着、**全局快捷键彻底失效**；
/// 判早了只是让主人重新点一次「重新录制」。所以边界取 ">"，宁可晚一步收。
fn capture_is_stale(capturing: bool, idle: Duration) -> bool {
    capturing && idle > CAPTURE_IDLE_LIMIT
}

/// 校验插件语音快捷键候选：
/// - 自身必须有效（由 `hotkey::parse` 把关）；
/// - 不能与普通语音快捷键相同（与书写顺序无关）；
/// - 不能是 Windows 系统保留组合（Win+L / Ctrl+Alt+Del 等）；
/// - 与常见系统快捷键冲突（如 Win+E）时拒绝并说明；无法可靠检测的系统级冲突只如实提醒
///   （界面另行展示「系统级快捷键无法全部自动检测」的说明）。
///
/// 返回 `Ok(可选警告)` 表示允许保存；`Err(原因)` 表示拒绝保存、保留原设置。
/// 校验某组插件语音快捷键能否与当前持久输入手势共存（复用 `validate_persistent` 同一套权威规则）。
/// 持久输入未开启时允许保存；开启时若候选与开始/暂停组合冲突，返回给用户的冲突说明。
fn persistent_allows_plugin(
    enabled: bool,
    start: &str,
    stop: Option<&str>,
    normal_hk: &str,
    plugin_hk: &str,
) -> Result<(), String> {
    if !enabled {
        return Ok(());
    }
    hotkey::validate_persistent(start, stop, normal_hk, Some(plugin_hk)).map(|_| ())
}

fn plugin_hotkey_validation(
    candidate: &Hotkey,
    normal_hotkey: &str,
) -> Result<Option<String>, String> {
    hotkey::validate_hotkey(*candidate).map_err(|e| e.to_string())?;
    if let Ok(normal) = hotkey::parse(normal_hotkey) {
        if candidate.same_combo(&normal) {
            return Err(format!(
                "与普通语音快捷键「{}」冲突：请换一个组合",
                normal.display()
            ));
        }
    }
    if let Some(hazard) = hotkey::system_reserved_hazard(*candidate) {
        return Err(format!("{hazard}：请换一个组合"));
    }
    if let Some(warn) = hotkey::system_shortcut_warning(*candidate) {
        return Err(format!("{warn}：请换一个组合"));
    }
    Ok(None)
}

/// 改键捕捉走一步，返回录完的快捷键（还没录完返回 `None`）。
///
/// 抽成纯函数：录键牵扯「按了修饰键还没松」「先松主键还是先松修饰键」这些时序，
/// 只有能单测才敢说它是对的。真正碰系统的部分（钩子状态、egui 事件）都在调用方，
/// 这里只做判断。
///
/// 参数：
/// * `mods` —— 此刻真正按住的修饰键（来自钩子，含 Win）
/// * `main` —— 这一帧新按下的**主键**虚拟键码（没有就是 `None`）
/// * `pending` —— 跨帧记忆：手指全松开那一刻，靠它拼出纯修饰键组合
///
/// 两条出口：
/// 1. 出现了主键 → 立刻成组合（Ctrl+Win 归修饰键，主键就是被按的那个）；
/// 2. 没有任何修饰键按住、但 `pending` 里有东西 → 说明刚才握着一把修饰键全松手了，
///    补上主键（`vk = 0`）成纯修饰键组合。合法性交给 `commit_hotkey` 里的校验器。
///
/// **`pending` 只增不减**（关键，Ctrl+Win 录不上的另一半原因）：手指是一根根
/// 松开的，`mods` 会逐帧变小；若每帧都用"当前按住的"覆盖记忆，最后留下的只是
/// **最后松开的那根手指**（Ctrl+Win 会变成"只剩 Win"），校验器当然不认 ——
/// 表现为"我明明按了 Ctrl+Win，却提示至少要两个修饰键"。所以只记住凑齐得
/// 最多的那一刻：数量更多才替换，同样多则取更晚的（中间误碰一下别的修饰键，
/// 之后按的组合仍然盖得过去）。
/// 持久输入手势录制：单下按住的时长上限（与运行时一致：超过就不算「一下」）。
const GESTURE_TAP_MAX_MS: u64 = 300;

/// 双击修饰键在界面上的中文名（与 `Gesture::display` 保持一致）。
fn double_tap_label(kind: hotkey::ModKind) -> &'static str {
    match kind {
        hotkey::ModKind::Ctrl => "Ctrl",
        hotkey::ModKind::Alt => "Alt",
        hotkey::ModKind::Shift => "Shift",
        hotkey::ModKind::Win => "Win",
    }
}

fn gesture_kind_code(kind: hotkey::ModKind) -> u8 {
    match kind {
        hotkey::ModKind::Ctrl => 1,
        hotkey::ModKind::Alt => 2,
        hotkey::ModKind::Shift => 3,
        hotkey::ModKind::Win => 4,
    }
}

fn gesture_mods_has(mods: hotkey::Mods, kind: hotkey::ModKind) -> bool {
    match kind {
        hotkey::ModKind::Ctrl => mods.ctrl,
        hotkey::ModKind::Alt => mods.alt,
        hotkey::ModKind::Shift => mods.shift,
        hotkey::ModKind::Win => mods.win,
    }
}

fn gesture_mods_set(mut mods: hotkey::Mods, kind: hotkey::ModKind, on: bool) -> hotkey::Mods {
    match kind {
        hotkey::ModKind::Ctrl => mods.ctrl = on,
        hotkey::ModKind::Alt => mods.alt = on,
        hotkey::ModKind::Shift => mods.shift = on,
        hotkey::ModKind::Win => mods.win = on,
    }
    mods
}

fn gesture_mods_only(kind: hotkey::ModKind) -> hotkey::Mods {
    gesture_mods_set(hotkey::Mods::default(), kind, true)
}

fn gesture_mod_count(mods: hotkey::Mods) -> u8 {
    mods.ctrl as u8 + mods.alt as u8 + mods.shift as u8 + mods.win as u8
}

/// 录制中的提示文案（0 = 无提示）。
fn gesture_capture_hint_text(code: u8) -> Option<&'static str> {
    match code {
        1 => Some("单个修饰键不算手势：请快速连按两下，或按住它再搭配其他键组成组合键"),
        2 => Some("Win 不支持单独双击：请把 Win 和其他键组成组合键（例如 Win+Alt）"),
        3 => Some("这个键不能单独当快捷键：请搭配 Ctrl / Alt / Shift / Win 使用"),
        4 => Some("请短按一下修饰键（不超过 0.3 秒），或按组合键"),
        _ => None,
    }
}

/// 持久输入手势录制状态机走一步：喂入一个原始按键事件（按下/松开 + 时间戳），
/// 识别出「双击修饰键」「单击修饰键（仅暂停手势）」「组合键」时返回候选手势。
///
/// `allow_single_tap = true`（录制暂停手势）：任意修饰键（含 Win）干净短按松开后
/// 立刻识别为「单击 XX」；`false`（录制开始手势）：单击修饰键要等第二下构成双击，
/// 单 Win 不支持双击。
/// 事件按钩子回调的真实先后顺序到达（含被吞掉的 Win），所以不需要轮询修饰键状态。
fn gesture_capture_event(
    st: &mut GestureCaptureState,
    vk: u32,
    down: bool,
    at_ms: u64,
    window_ms: u64,
    allow_single_tap: bool,
) -> Option<hotkey::Gesture> {
    if st.done {
        return None;
    }
    if down {
        st.hint_code = 0;
        if let Some(kind) = hotkey::classify_modifier(vk) {
            if gesture_mods_has(st.mods_down, kind) {
                return None; // 按住不放的自动重复
            }
            let others_before = st.mods_down != hotkey::Mods::default() || st.main_vk.is_some();
            st.mods_down = gesture_mods_set(st.mods_down, kind, true);
            st.combo_mods = gesture_mods_set(st.combo_mods, kind, true);
            if others_before {
                // 组合的一部分：取消单击/双击候选
                st.tap_key = 0;
                st.tap_clean = false;
                st.candidate_kind = 0;
                st.candidate_at = 0;
                return None;
            }
            let code = gesture_kind_code(kind);
            if allow_single_tap {
                // 暂停手势：任意修饰键（含 Win）按下就开始计时，松开立刻识别为单击
                st.candidate_kind = 0;
                st.candidate_at = 0;
                st.tap_key = code;
                st.tap_down_at = at_ms;
                st.tap_clean = true;
                return None;
            }
            if kind != hotkey::ModKind::Win
                && st.candidate_kind == code
                && st.candidate_at != 0
                && at_ms.saturating_sub(st.candidate_at) <= window_ms
            {
                // 双击完成（Win 不支持单独双击）
                st.done = true;
                st.tap_key = 0;
                st.tap_clean = false;
                st.candidate_kind = 0;
                st.candidate_at = 0;
                return Some(hotkey::Gesture::DoubleTap(kind));
            }
            st.candidate_kind = 0;
            st.candidate_at = 0;
            st.tap_key = if kind == hotkey::ModKind::Win {
                0
            } else {
                code
            };
            st.tap_down_at = at_ms;
            st.tap_clean = kind != hotkey::ModKind::Win;
            return None;
        }
        // 主键按下
        if st.main_vk.is_none() {
            st.main_vk = Some(vk);
            st.main_down = true;
            st.tap_key = 0;
            st.tap_clean = false;
            st.candidate_kind = 0;
            st.candidate_at = 0;
        }
        return None;
    }
    // —— 松开 ——
    if let Some(kind) = hotkey::classify_modifier(vk) {
        if !gesture_mods_has(st.mods_down, kind) {
            return None;
        }
        st.mods_down = gesture_mods_set(st.mods_down, kind, false);
        let code = gesture_kind_code(kind);
        let single_ok = st.tap_key == code
            && st.tap_clean
            && at_ms.saturating_sub(st.tap_down_at) <= GESTURE_TAP_MAX_MS
            && st.combo_mods == gesture_mods_only(kind)
            && st.main_vk.is_none();
        if allow_single_tap {
            if single_ok {
                // 暂停手势：干净短按松开 → 立刻产出「单击 XX」
                st.done = true;
                st.tap_key = 0;
                st.tap_clean = false;
                st.combo_mods = hotkey::Mods::default();
                st.mods_down = hotkey::Mods::default();
                st.main_vk = None;
                st.main_down = false;
                return Some(hotkey::Gesture::SingleTap(kind));
            }
        } else if kind != hotkey::ModKind::Win && single_ok {
            // 干净单击：记录为双击候选（左右都认，同一类修饰键算同一下）
            st.candidate_kind = code;
            st.candidate_at = at_ms;
        }
        st.tap_key = 0;
        st.tap_clean = false;
    } else if st.main_vk == Some(vk) {
        st.main_down = false;
    }
    // 所有键都松开：结算组合键
    if st.mods_down == hotkey::Mods::default()
        && !st.main_down
        && (st.main_vk.is_some() || st.combo_mods != hotkey::Mods::default())
    {
        let combo = hotkey::Hotkey {
            ctrl: st.combo_mods.ctrl,
            alt: st.combo_mods.alt,
            shift: st.combo_mods.shift,
            win: st.combo_mods.win,
            vk: st.main_vk.unwrap_or(0),
        };
        let mod_count = gesture_mod_count(st.combo_mods);
        let single_mod = st.main_vk.is_none() && mod_count == 1;
        if single_mod {
            if allow_single_tap {
                // 暂停手势里单击修饰键应已在松开时产出；走到这里说明长按/不干净
                st.hint_code = 4;
            } else if st.combo_mods.win {
                st.hint_code = 2;
            }
        } else if st.main_vk.is_some() || mod_count >= 2 {
            if hotkey::validate_hotkey(combo).is_ok() {
                st.done = true;
                st.combo_mods = hotkey::Mods::default();
                st.main_vk = None;
                st.main_down = false;
                return Some(hotkey::Gesture::Combo(combo));
            }
            if st.main_vk.is_some() && mod_count == 0 {
                st.hint_code = 3;
            }
        }
        st.combo_mods = hotkey::Mods::default();
        st.main_vk = None;
        st.main_down = false;
    }
    None
}

/// 每帧调用：单修饰键单击后等待双击窗口过期 → 清候选并给出提示。
fn gesture_capture_tick(st: &mut GestureCaptureState, now_ms: u64, window_ms: u64) {
    if st.done {
        return;
    }
    if st.candidate_kind != 0
        && st.mods_down == hotkey::Mods::default()
        && !st.main_down
        && st.main_vk.is_none()
        && now_ms.saturating_sub(st.candidate_at) > window_ms
    {
        st.candidate_kind = 0;
        st.candidate_at = 0;
        st.hint_code = 1;
    }
}

fn capture_step(
    mods: hotkey::Mods,
    main: Option<u32>,
    pending: &mut Option<hotkey::Mods>,
) -> Option<Hotkey> {
    let as_hotkey = |m: hotkey::Mods, vk: u32| Hotkey {
        ctrl: m.ctrl,
        alt: m.alt,
        shift: m.shift,
        win: m.win,
        vk,
    };
    if let Some(vk) = main {
        return Some(as_hotkey(mods, vk));
    }
    let count = |m: hotkey::Mods| m.ctrl as u8 + m.alt as u8 + m.shift as u8 + m.win as u8;
    if mods != hotkey::Mods::default() {
        // 当前最低 Rust 1.92（见 Cargo.toml），可以使用 1.82 起稳定的 is_none_or。
        if pending.is_none_or(|p| count(mods) >= count(p)) {
            *pending = Some(mods);
        }
        return None;
    }
    pending.take().map(|m| as_hotkey(m, 0))
}

/// 从这一帧的事件里挑出「主键」。
///
/// 两件必须做的事：
/// 1. **跳过修饰键自己**。egui 0.35 会把左右 Ctrl / Win **也**作为按键事件发出来
///    （见 egui-winit 的 `KeyCode::ControlLeft => Key::ControlLeft`），而修饰键不是
///    主键 —— 它们由钩子统一记录（`hotkey::current_mods`）。要是当成主键送进
///    `egui_key_to_vk`，会被判成"不支持"：主人**刚按下 Ctrl 的瞬间**捕捉就报错、
///    还把半截状态清空，于是 Ctrl+Win 永远录不出来。
/// 2. 只认按下（`pressed: true`），松开的事件不要。
fn take_main_key(events: &[egui::Event]) -> Option<egui::Key> {
    events.iter().find_map(|e| match e {
        egui::Event::Key {
            key, pressed: true, ..
        } if !hotkey::is_modifier_key(*key) => Some(*key),
        _ => None,
    })
}

/// 用系统默认浏览器打开项目地址。
///
/// **不能用 `egui::Context::open_url` 或 `egui::Hyperlink`**：那两个只是把
/// `OutputCommand::OpenUrl` 投出去，而 eframe 0.35 只在 web runner 里消费它，
/// 原生窗口上没有任何人处理 —— 按下去会毫无反应（不报错，也不打开）。
///
/// 用 `ShellExecuteW` 是 Windows 上打开 URL 的标准做法：不需要经过 shell 解析，
/// 不会闪黑窗，也不需要额外的依赖。
#[cfg(windows)]
fn open_project_page() -> Result<(), String> {
    open_url(&update::project_url())
}

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt as _;

/// 打开任意网址（更新失败时的「手动下载」也走这里，逻辑一份就够）
#[cfg(windows)]
fn open_url(url: &str) -> Result<(), String> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let url: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(url.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    // 返回值声明成 HINSTANCE，但语义是错误码：> 32 才算成功（微软文档的经典坑）
    let code = result.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("系统拒绝了打开浏览器的请求（错误码 {code}）"))
    }
}

#[cfg(not(windows))]
fn open_project_page() -> Result<(), String> {
    open_url(&update::project_url())
}

#[cfg(not(windows))]
fn open_url(_url: &str) -> Result<(), String> {
    Err("仅支持 Windows".into())
}

/// 全部主题选项（顺序 = 2×3 色板网格从左到右、从上到下）
const THEME_MODES: [ThemeMode; 6] = [
    ThemeMode::System,
    ThemeMode::Light,
    ThemeMode::LightBlue,
    ThemeMode::Beige,
    ThemeMode::LightGreen,
    ThemeMode::Dark,
];

fn theme_label(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::System => "跟随系统",
        ThemeMode::Light => "浅紫",
        ThemeMode::Dark => "深色",
        ThemeMode::LightBlue => "浅蓝",
        ThemeMode::Beige => "米白",
        ThemeMode::LightGreen => "浅绿",
    }
}

fn theme_tip(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::System => "跟随 Windows 系统的浅色/深色模式",
        ThemeMode::Light => "经典浅紫：干净白卡片配清爽主紫",
        ThemeMode::Dark => "深色：低亮度深灰紫底配亮紫强调",
        ThemeMode::LightBlue => "浅蓝（雾蓝）：柔和蓝灰底、深青墨字与沉稳湖蓝主色",
        ThemeMode::Beige => "米白（燕麦暖纸）：类纸张暖米色，减少刺眼白光，配咖啡棕主色",
        ThemeMode::LightGreen => "浅绿（豆沙薄雾）：低饱和柔和豆沙绿，配深墨绿字与松绿主色",
    }
}

/// 2×3 色板选择器：左边双环色球展示“底色 + 主色”，右边写主题名；纯绘制/选中状态，落盘由调用方负责。
fn theme_picker(ui: &mut egui::Ui, p: &Palette, current: &mut ThemeMode) -> Option<ThemeMode> {
    const COLS: usize = 3;
    const GAP: f32 = 8.0;
    const ITEM_H: f32 = 36.0;
    let total = ui.available_width().max(120.0);
    let cell_w = (total - GAP * (COLS as f32 - 1.0)) / COLS as f32;
    let enabled = ui.is_enabled();
    let mut picked = None;
    for row in 0..2 {
        let (row_rect, _) = ui.allocate_exact_size(egui::vec2(total, ITEM_H), egui::Sense::hover());
        for col in 0..COLS {
            let mode = THEME_MODES[row * COLS + col];
            let x0 = row_rect.left() + col as f32 * (cell_w + GAP);
            let x1 = if col + 1 == COLS {
                row_rect.right()
            } else {
                x0 + cell_w
            };
            let rect = egui::Rect::from_min_max(
                egui::pos2(x0, row_rect.top()),
                egui::pos2(x1, row_rect.bottom()),
            );
            let selected = *current == mode;
            let fill = if selected {
                tint_over(p.card, p.accent)
            } else {
                p.field
            };
            let edge = if selected { p.accent } else { p.border };
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            let resp = child
                .scope(|ui| {
                    let v = ui.visuals_mut();
                    apply_soft_visuals(v, p, fill, edge, p.text);
                    if selected {
                        for st in [
                            &mut v.widgets.inactive,
                            &mut v.widgets.hovered,
                            &mut v.widgets.active,
                        ] {
                            st.weak_bg_fill = fill;
                            st.bg_fill = fill;
                            st.bg_stroke = Stroke::new(1.0, edge);
                        }
                    }
                    ui.add(
                        egui::Button::new("")
                            .min_size(rect.size())
                            .corner_radius(CornerRadius::same(R_CTRL)),
                    )
                })
                .inner;
            if resp.clicked() {
                *current = mode;
                picked = Some(mode);
            }

            let cy = rect.center().y;
            let (outer, sw_edge, dot) = match mode {
                ThemeMode::System => (p.field, p.muted, p.accent),
                _ => {
                    let m = Palette::for_mode(mode);
                    (m.card, m.border, m.primary)
                }
            };
            let sc = egui::pos2(rect.left() + 17.0, cy);
            ui.painter().circle_filled(sc, 7.5, outer);
            ui.painter()
                .circle_stroke(sc, 7.5, Stroke::new(1.0, sw_edge));
            ui.painter().circle_filled(sc, 3.2, dot);
            let font = if selected {
                bold_font(13.0)
            } else {
                egui::TextStyle::Button.resolve(ui.style())
            };
            let color = if selected { p.accent } else { p.text };
            ui.painter().text(
                egui::pos2(rect.left() + 31.0, cy),
                egui::Align2::LEFT_CENTER,
                theme_label(mode),
                font,
                color,
            );

            let label = theme_label(mode);
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label)
            });
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            let _ = resp.on_hover_text(theme_tip(mode));
        }
        if row == 0 {
            vspace(ui, GAP);
        }
    }
    picked
}

/// 主题即时落盘用的配置副本：**上一次保存的配置 + 新主题**。
///
/// 抽成纯函数是为了把"落盘的东西不带编辑中的半成品"这件事钉进单测：
/// 主人改了一半的 API Key、没校验过的快捷键，都不该跟着主题一起写进文件。
fn save_config_to_opt(cfg: &Config, target: Option<&std::path::Path>) -> anyhow::Result<()> {
    match target {
        Some(path) => cfg.save_to(path),
        None => cfg.save(),
    }
}

fn theme_disk_copy(saved: &Config, mode: ThemeMode) -> Config {
    let mut disk = saved.clone();
    disk.theme = mode;
    disk
}

/// 悬浮条大小即时落盘用的配置副本：**上一次保存的配置 + 新大小**，
/// 不把主人没保存的其它改动顺手写进文件（与主题切换同一套规矩）。
fn overlay_size_disk_copy(saved: &Config, size: OverlaySize) -> Config {
    let mut disk = saved.clone();
    disk.options.overlay_size = size;
    disk
}

/// 分段选择器：用于页签以外的互斥选项。`fill_width=true` 铺满给定宽度，
/// `false` 用固定段宽 `SEGMENT_ITEM_W`；段间净距统一由 `item_spacing.x` 提供。
fn segmented<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    p: &Palette,
    base: Color32,
    current: &mut T,
    items: &[T],
    label_of: impl Fn(T) -> &'static str,
    fill_width: bool,
) -> Option<T> {
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = SEGMENT_GAP;
        let count = items.len() as f32;
        let w = if fill_width {
            (ui.available_width() - (count - 1.0) * SEGMENT_GAP) / count
        } else {
            SEGMENT_ITEM_W
        };
        for item in items.iter() {
            let selected = *current == *item;
            // 用 `add_sized` 钉死每段恰好占 w 宽：直接 `ui.add(Button…min_size)`
            // 会把 Button 自带边距也加到段宽上（实测三段总宽比可用宽多 2×8px，
            // 页签行右沿直接画出窗口），等分就失准了。
            let response = if selected {
                ui.add_sized(
                    [w, FORM_CTRL_H],
                    egui::Button::new(bold_button(label_of(*item)).color(p.accent))
                        // 用 `tint_over` 而不是就地写一个透明度：那个常量是被
                        // `palette_contrast_meets_wcag` 逐个校验过的。
                        .fill(tint_over(base, p.accent))
                        .stroke(Stroke::new(1.0, blend_over(p.border, p.accent, 0.35)))
                        .corner_radius(CornerRadius::same(R_CTRL)),
                )
            } else {
                // 未选中项用状态化视觉：悬停 / 按下有淡 accent 底，文字色随状态微调
                ui.scope(|ui| {
                    apply_soft_visuals(ui.visuals_mut(), p, p.field, p.border, p.muted);
                    ui.add_sized(
                        [w, FORM_CTRL_H],
                        egui::Button::new(button_text(label_of(*item)))
                            .corner_radius(CornerRadius::same(R_CTRL)),
                    )
                })
                .inner
            };
            if response.clicked() {
                *current = *item;
                picked = Some(*item);
            }
        }
    });
    picked
}

/// 三选一设置行统一模板：左侧标题+说明，右侧 264px 固定宽选择器贴齐内容右沿。
#[allow(clippy::too_many_arguments)]
fn segmented_row<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    desc: &str,
    tip: &str,
    current: &mut T,
    items: &[T],
    label_of: impl Fn(T) -> &'static str,
) -> Option<T> {
    ui.horizontal(|ui| {
        let gap = ui.spacing().item_spacing.x;
        let avail = ui.available_width();
        let left_w = (avail - SEGMENT_GROUP_W - gap).max(110.0);
        ui.vertical(|ui| {
            // 钉死左列宽度，说明文字再长也不把右侧选择器往右推
            ui.set_width(left_w);
            ui.add(egui::Label::new(bold_body(title).color(p.text)).truncate());
            let label = ui.add(egui::Label::new(small(desc).color(p.muted)).truncate());
            if !tip.is_empty() {
                label.on_hover_text(tip);
            }
        });
        segmented(ui, p, p.card, current, items, label_of, false)
    })
    .inner
}

// —— 性能统计页（v1.9.0）的排版常量与小部件 ——
//
// 信息卡片（汇总四格、识别性能六格）、模型行、麦克风/失败详情行统一用「固定坐标手绘」：
// 每格宽高提前算死、文字按同一基线摆放，同行上下完全水平对齐，不会因内容长短互相挤歪。

/// 性能统计页「标签 | 值」行的标签列宽度
const PERF_KV_LABEL_W: f32 = 90.0;
/// 标签与值之间的间距
const PERF_KV_GAP: f32 = 8.0;
/// 模型表格列宽：服务商 / 时长 / 单价输入框 / 预估费用固定，「模型」列占剩余宽度
const PERF_COL_PROVIDER_W: f32 = 96.0;
const PERF_COL_DURATION_W: f32 = 84.0;
const PERF_COL_PRICE_W: f32 = 72.0;
const PERF_COL_COST_W: f32 = 64.0;
/// 模型表格列间距
const PERF_COL_GAP: f32 = 6.0;
/// 单价输入框高度（与表单控件齐平）
const PERF_PRICE_H: f32 = 30.0;

/// 单行文字按最大宽度截断（超出显示 …）；返回排版好的 galley
fn perf_elide(
    painter: &egui::Painter,
    text: &str,
    font: egui::FontId,
    color: Color32,
    max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_w.max(8.0));
    painter.layout_job(job)
}

/// 在固定位置放一段「可选中、可复制」的文字：字体/颜色/截断都沿用调用方排好的 galley，
/// 位置与大小与原来的 `painter.galley` 完全一致。
///
/// 为什么不用 `painter.galley` 直接画：那样只是把字画到画布上，鼠标拖不动、按 Ctrl+C
/// 也复制不了。改用 egui 自带的 `Label`（允许选中）后，才能拖选、双击选词、Ctrl+C 复制。
fn selectable_galley(
    ui: &mut egui::Ui,
    pos: egui::Pos2,
    galley: std::sync::Arc<egui::Galley>,
) -> egui::Response {
    let rect = egui::Rect::from_min_size(pos, galley.size());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.add(egui::Label::new(galley).show_tooltip_when_elided(false))
}

/// 性能统计卡片专用标题：左侧标题 + 描述（自动换行），右上角放「全部清除」按钮，
/// 按钮正好位于下方时间范围控件「全部」的上方。返回是否点了「全部清除」。
fn perf_card_header_action(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    desc: &str,
    btn_text: &str,
) -> bool {
    card_header_action(
        ui,
        p,
        title,
        desc,
        btn_text,
        80.0,
        true,
        "只清空本卡片的数据（会先弹确认框，确认后才清除）",
    )
}

/// 一张信息卡片格子的内容：标题 / 数值 / 底部说明（汇总卡无说明）、数值颜色
struct PerfInfoCell<'a> {
    title: &'a str,
    value: &'a str,
    hint: &'a str,
    value_color: Color32,
}

/// 等宽等高的信息卡片网格：固定坐标手绘，同行每格顶边、底边、文字基线完全一致。
/// `salt` 用来区分不同卡片组的悬停提示 id。
fn perf_info_grid(
    ui: &mut egui::Ui,
    p: &Palette,
    salt: &str,
    cols: usize,
    cell_h: f32,
    items: &[PerfInfoCell<'_>],
) {
    let total = ui.available_width().max(40.0);
    let gap = 8.0_f32;
    let cols_f = cols as f32;
    let w = ((total - gap * (cols_f - 1.0)) / cols_f).max(40.0);
    let rows = items.len().div_ceil(cols);
    let title_font = egui::FontId::proportional(12.0);
    let value_font = bold_font(15.0);
    let hint_font = egui::FontId::proportional(12.0);
    // 三行卡片的垂直排版：标题顶 8、数值顶 26、说明顶 50（cell_h 至少 62 时画说明）
    let show_hint = cell_h >= 62.0;
    for r in 0..rows {
        let (row_rect, _) = ui.allocate_exact_size(egui::vec2(total, cell_h), egui::Sense::hover());
        let painter = ui.painter().clone();
        for c in 0..cols {
            let Some(item) = items.get(r * cols + c) else {
                continue;
            };
            let x = row_rect.left() + c as f32 * (w + gap);
            let rect =
                egui::Rect::from_min_size(egui::pos2(x, row_rect.top()), egui::vec2(w, cell_h));
            painter.rect_filled(rect, CornerRadius::same(R_CTRL), p.field);
            painter.rect_stroke(
                rect,
                CornerRadius::same(R_CTRL),
                Stroke::new(1.0, p.border),
                egui::StrokeKind::Inside,
            );
            let inner = (w - 20.0).max(20.0);
            let g_title = perf_elide(&painter, item.title, title_font.clone(), p.muted, inner);
            let g_value = perf_elide(
                &painter,
                item.value,
                value_font.clone(),
                item.value_color,
                inner,
            );
            let mut elided = g_title.elided || g_value.elided;
            selectable_galley(
                ui,
                egui::pos2(rect.left() + 10.0, rect.top() + 8.0),
                g_title,
            );
            selectable_galley(
                ui,
                egui::pos2(rect.left() + 10.0, rect.top() + 26.0),
                g_value,
            );
            if show_hint {
                let g_hint = perf_elide(&painter, item.hint, hint_font.clone(), p.muted, inner);
                elided |= g_hint.elided;
                selectable_galley(
                    ui,
                    egui::pos2(rect.left() + 10.0, rect.top() + 50.0),
                    g_hint,
                );
            }
            if elided {
                let tip = format!("{}：{}（{}）", item.title, item.value, item.hint);
                ui.interact(rect, ui.id().with((salt, r, c)), egui::Sense::hover())
                    .on_hover_text(tip);
            }
        }
        if r + 1 < rows {
            vspace(ui, gap);
        }
    }
}

/// 服务商统计区顶部的四项汇总：总时长 / 累计识别条数 / 累计识别字数 / 预估费用。
/// 第一格标题跟着所选时间范围变（近 24 小时 / 近 7 天 / 近 30 天 / 总累计）。
fn perf_summary_row(ui: &mut egui::Ui, p: &Palette, range: TimeRange, s: &perf::UsageSummary) {
    let cost_text = if !s.has_models() || s.no_price_at_all() {
        // 没有模型 / 一个单价都没设：不能拿 ¥0.00 冒充免费或零成本
        "—".to_string()
    } else if s.partial() {
        format!("≥ {}", perf::format_cost(s.estimated_cost))
    } else {
        perf::format_cost(s.estimated_cost)
    };
    let cost_color = if !s.has_models() || s.no_price_at_all() {
        p.muted
    } else {
        p.accent
    };
    let duration_text = perf::format_audio_duration(s.total_audio_ms);
    let messages_text = s.total_messages.to_string();
    let chars_text = s.total_chars.to_string();
    let items = [
        PerfInfoCell {
            title: range.total_label(),
            value: &duration_text,
            hint: "按实际提交给语音服务的音频时长累计",
            value_color: p.text,
        },
        PerfInfoCell {
            title: "累计识别条数",
            value: &messages_text,
            hint: "成功 + 失败都计入；按 Esc 取消不计",
            value_color: p.text,
        },
        PerfInfoCell {
            title: "累计识别字数",
            value: &chars_text,
            hint: "只累计成功识别出的字数",
            value_color: p.text,
        },
        PerfInfoCell {
            title: if s.partial() {
                "部分预估费用"
            } else if range == TimeRange::All {
                "累计预估费用"
            } else {
                "预估费用"
            },
            value: &cost_text,
            hint: "按已填写的每小时单价估算",
            value_color: cost_color,
        },
    ];
    perf_info_grid(ui, p, "perf_summary", 4, 54.0, &items);
}

/// 模型统计表：单行排布 `服务商 | 模型 | 累计使用时长 | 每小时价格[输入框] | 预估费用`。
///
/// 五列从左到右铺满整个卡片内容宽度（左侧贴左边缘、右侧贴右边缘），所有行共用同一套
/// 列边界，保证上下严格对齐。每行都有独立单价输入框（输入完按回车或点别处保存）；
/// 没设单价的输入框提示「未设置」、费用列显示「未设置」而不是「¥0.00」。
fn perf_model_table(
    ui: &mut egui::Ui,
    p: &Palette,
    models: &[perf::ModelStats],
    price_inputs: &mut std::collections::HashMap<(Provider, String), String>,
    commits: &mut Vec<(Provider, String, String)>,
) {
    let total = ui.available_width().max(120.0);
    let gap = PERF_COL_GAP;
    let fixed =
        PERF_COL_PROVIDER_W + PERF_COL_DURATION_W + PERF_COL_PRICE_W + PERF_COL_COST_W + gap * 4.0;
    let model_w = (total - fixed).max(48.0);
    // 五列相对行左边缘的 x 坐标（预估费用的右边缘正好贴到内容右边缘）
    let x_provider = 0.0;
    let x_model = x_provider + PERF_COL_PROVIDER_W + gap;
    let x_duration = x_model + model_w + gap;
    let x_price = x_duration + PERF_COL_DURATION_W + gap;
    let x_cost = total - PERF_COL_COST_W;

    let small_font = egui::FontId::proportional(12.0);
    let bold_small_font = bold_font(12.0);

    // 表头：与数据行共用同一套列坐标
    let (hrect, _) = ui.allocate_exact_size(egui::vec2(total, 18.0), egui::Sense::hover());
    {
        let painter = ui.painter().clone();
        let left = hrect.left();
        let cy = hrect.center().y;
        for (x, w, text) in [
            (x_provider, PERF_COL_PROVIDER_W, "服务商"),
            (x_model, model_w, "模型"),
            (x_duration, PERF_COL_DURATION_W, "使用时长"),
            (x_price, PERF_COL_PRICE_W, "每小时价格"),
            (x_cost, PERF_COL_COST_W, "预估费用"),
        ] {
            let g = perf_elide(&painter, text, small_font.clone(), p.muted, w);
            selectable_galley(ui, egui::pos2(left + x, cy - g.size().y / 2.0), g);
        }
    }
    sep_tight(ui, p);

    for (row_idx, m) in models.iter().enumerate() {
        let key = (m.provider, m.model.clone());
        // 首次渲染（例如刚点进本页的那一帧，本帧开头的同步还没跑到）就按已保存单价回填，
        // 不能先塞一个空串占位——占位后 sync 不会再覆盖，输入框会一直显示「未设置」。
        let input_text = price_inputs.entry(key.clone()).or_insert_with(|| {
            m.price_per_hour
                .map(perf::format_price_value)
                .unwrap_or_default()
        });
        let row_h = 34.0;
        let (row_rect, _) = ui.allocate_exact_size(egui::vec2(total, row_h), egui::Sense::hover());
        let left = row_rect.left();
        let cy = row_rect.center().y;
        let painter = ui.painter().clone();

        // 列 1：服务商短名（如「豆包 Doubao」）
        let g_provider = perf_elide(
            &painter,
            m.provider.short_label(),
            small_font.clone(),
            p.muted,
            PERF_COL_PROVIDER_W,
        );
        let provider_elided = g_provider.elided;
        selectable_galley(
            ui,
            egui::pos2(left + x_provider, cy - g_provider.size().y / 2.0),
            g_provider,
        );
        if provider_elided {
            let r = egui::Rect::from_min_size(
                egui::pos2(left + x_provider, row_rect.top()),
                egui::vec2(PERF_COL_PROVIDER_W, row_h),
            );
            ui.interact(
                r,
                ui.id().with(("perf_row", row_idx, "provider")),
                egui::Sense::hover(),
            )
            .on_hover_text(m.provider.short_label());
        }

        // 列 2：模型 ID（粗体，过长截断并悬停看全）
        let g_model = perf_elide(&painter, &m.model, bold_small_font.clone(), p.text, model_w);
        let model_elided = g_model.elided;
        selectable_galley(
            ui,
            egui::pos2(left + x_model, cy - g_model.size().y / 2.0),
            g_model,
        );
        if model_elided {
            let r = egui::Rect::from_min_size(
                egui::pos2(left + x_model, row_rect.top()),
                egui::vec2(model_w, row_h),
            );
            ui.interact(
                r,
                ui.id().with(("perf_row", row_idx, "model")),
                egui::Sense::hover(),
            )
            .on_hover_text(&m.model);
        }

        // 列 3：累计使用时长（悬停显示精确秒数）
        let dur = perf::format_audio_duration(m.audio_ms);
        let g_dur = perf_elide(
            &painter,
            &dur,
            small_font.clone(),
            p.text,
            PERF_COL_DURATION_W,
        );
        selectable_galley(
            ui,
            egui::pos2(left + x_duration, cy - g_dur.size().y / 2.0),
            g_dur,
        );
        let dur_rect = egui::Rect::from_min_size(
            egui::pos2(left + x_duration, row_rect.top()),
            egui::vec2(PERF_COL_DURATION_W, row_h),
        );
        ui.interact(
            dur_rect,
            ui.id().with(("perf_row", row_idx, "duration")),
            egui::Sense::hover(),
        )
        .on_hover_text(format!(
            "累计音频使用时长：{}（按实际提交给服务商的音频估算）",
            perf::format_audio_duration_exact(m.audio_ms)
        ));

        // 列 4：每小时单价输入框（人民币 ¥/小时）
        let field_w = PERF_COL_PRICE_W - 4.0;
        let input_rect = egui::Rect::from_min_size(
            egui::pos2(left + x_price, cy - PERF_PRICE_H / 2.0),
            egui::vec2(field_w, PERF_PRICE_H),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(input_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        {
            apply_soft_visuals(child.visuals_mut(), p, p.field, p.border, p.text);
            child.visuals_mut().extreme_bg_color = p.field;
            child.visuals_mut().selection.bg_fill = p.accent.gamma_multiply(0.35);
            child.visuals_mut().selection.stroke = Stroke::new(1.0, p.accent);
            let resp = child.add(
                egui::TextEdit::singleline(input_text)
                    .id(egui::Id::new(("perf_price", m.provider, m.model.clone())))
                    .hint_text("未设置")
                    .desired_width(field_w)
                    .min_size(egui::vec2(field_w, PERF_PRICE_H))
                    .margin(Margin::symmetric(8, 6))
                    .char_limit(16),
            );
            // 输入结束（回车或点走）：内容确实变了才保存到文件
            if resp.lost_focus() {
                let unchanged = match perf::parse_price(input_text) {
                    PriceInput::Unset => m.price_per_hour.is_none(),
                    PriceInput::Valid(v) => m.price_per_hour.is_some_and(|p| (p - v).abs() < 1e-12),
                    PriceInput::Invalid => false,
                };
                if !unchanged {
                    commits.push((m.provider, m.model.clone(), input_text.clone()));
                }
            }
            resp.on_hover_text("每小时单价（元/小时，人民币 ¥）；留空 = 未设置");
        }

        // 列 5：预估费用（只统计已设置单价的模型）
        let (cost_text, cost_color) = match m.price_per_hour {
            Some(price) if price.is_finite() && price >= 0.0 => (
                perf::format_cost(perf::estimate_cost(m.audio_ms, price)),
                p.text,
            ),
            _ => ("未设置".to_string(), p.muted),
        };
        let g_cost = perf_elide(
            &painter,
            &cost_text,
            bold_small_font.clone(),
            cost_color,
            PERF_COL_COST_W,
        );
        selectable_galley(
            ui,
            egui::pos2(left + x_cost, cy - g_cost.size().y / 2.0),
            g_cost,
        );
        sep_tight(ui, p);
    }
    // 统一在表下补一句单位与保存说明
    wrap_label(
        ui,
        small("单价单位：元/小时（人民币 ¥），可以填小数，例如 2.5；留空 = 未设置，不按免费计算。按回车或点别处自动保存，填写后立刻重算费用。")
            .color(p.muted),
    );
}

/// 识别性能区的 3 列 × 2 行指标网格（每格：小标题 + 大数值 + 小说明）。
fn per_metric_grid(ui: &mut egui::Ui, p: &Palette, items: &[(&str, String, &str); 6]) {
    let cells: Vec<PerfInfoCell<'_>> = items
        .iter()
        .map(|(title, value, hint)| PerfInfoCell {
            title,
            value: value.as_str(),
            hint,
            value_color: p.text,
        })
        .collect();
    perf_info_grid(ui, p, "perf_metric", 3, 72.0, &cells);
}

/// 性能统计页卡内共用的「服务商下拉 + 时间范围（日/周/月/全部）」同一行排布。
///
/// 左边是「服务商」下拉（全部服务商 + `Provider::ALL`，与实际服务商同源，只影响本页显示），
/// 右边是四选一分段控件铺满剩余宽度、右边缘贴卡片内容区右边，与下拉栏同高（FORM_CTRL_H）。
fn perf_scope_row(
    ui: &mut egui::Ui,
    p: &Palette,
    id_salt: &str,
    provider: &mut Option<Provider>,
    range: &mut TimeRange,
) {
    let total = ui.available_width().max(120.0);
    let (row_rect, _) =
        ui.allocate_exact_size(egui::vec2(total, FORM_CTRL_H), egui::Sense::hover());
    let left = row_rect.left();
    let cy = row_rect.center().y;
    let gap = 8.0_f32;

    // 标签固定坐标排版，与下拉栏垂直中线对齐
    let label_g = ui.painter().layout_no_wrap(
        "服务商".to_owned(),
        egui::FontId::proportional(13.0),
        p.muted,
    );
    let label_w = label_g.size().x;
    selectable_galley(ui, egui::pos2(left, cy - label_g.size().y / 2.0), label_g);

    // 右侧四段各至少留够两字（「全部」）的宽度：窗口窄时先压缩服务商下拉，
    // 保证四段不会被挤出卡片、右边缘始终贴齐卡片内容区右边。
    let seg_gap = SEGMENT_GAP;
    let seg_min = 4.0 * 52.0 + 3.0 * seg_gap;
    let combo_w = (total - label_w - gap * 2.0 - seg_min).clamp(110.0, 200.0);
    let combo_rect = egui::Rect::from_min_size(
        egui::pos2(left + label_w + gap, cy - FORM_CTRL_H / 2.0),
        egui::vec2(combo_w, FORM_CTRL_H),
    );
    let mut combo_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(combo_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    let combo = egui::ComboBox::from_id_salt(id_salt)
        .width(combo_w)
        .truncate()
        .selected_text(body(match *provider {
            None => "全部服务商".to_string(),
            Some(pr) => pr.short_label().to_string(),
        }))
        .show_ui(&mut combo_ui, |ui| {
            ui.selectable_value(provider, None, "全部服务商");
            for pr in Provider::ALL {
                ui.selectable_value(provider, Some(pr), pr.short_label());
            }
        });
    combo
        .response
        .on_hover_text("只影响本页显示范围，不会改动「语音服务」页的当前服务商");

    let seg_x = combo_rect.right() + gap;
    let seg_w = (row_rect.right() - seg_x).max(seg_min);
    let seg_rect = egui::Rect::from_min_size(
        egui::pos2(seg_x, cy - FORM_CTRL_H / 2.0),
        egui::vec2(seg_w, FORM_CTRL_H),
    );
    let mut seg_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(seg_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    let _ = segmented(
        &mut seg_ui,
        p,
        p.card,
        range,
        &TimeRange::ALL,
        |r| r.label(),
        true,
    );
}

/// 紧凑两列信息行的标签列固定宽度：同一列里每个值的左边缘严格对齐
const KV_PAIR_LABEL_W: f32 = 92.0;
/// 两列信息行的列间距
const KV_PAIR_GAP: f32 = 16.0;

/// 紧凑两列信息行：左右各一组「标签：值」，每列等宽、标签列固定宽、值过长自动截断
/// （截断或带完整提示时悬停可看全文）。设备互联页用它把多行信息合并成一行。
#[allow(clippy::type_complexity)]
fn kv_pair_row(
    ui: &mut egui::Ui,
    p: &Palette,
    salt: &str,
    left: (&str, &str, Color32, &str),
    right: (&str, &str, Color32, &str),
) {
    let total = ui.available_width().max(120.0);
    let col_w = ((total - KV_PAIR_GAP) * 0.5).max(80.0);
    let label_font = egui::FontId::proportional(12.0);
    let value_font = egui::FontId::proportional(13.0);
    let row_h = 22.0_f32;
    let (row_rect, _) = ui.allocate_exact_size(egui::vec2(total, row_h), egui::Sense::hover());
    let painter = ui.painter().clone();
    let cy = row_rect.center().y;
    for (idx, (label, value, color, tip)) in [left, right].into_iter().enumerate() {
        let col_x = row_rect.left() + idx as f32 * (col_w + KV_PAIR_GAP);
        let label_g = painter.layout_no_wrap(label.to_owned(), label_font.clone(), p.muted);
        selectable_galley(ui, egui::pos2(col_x, cy - label_g.size().y / 2.0), label_g);
        let shown = if value.is_empty() { "—" } else { value };
        let val_color = if value.is_empty() { p.muted } else { color };
        let val_max = (col_w - KV_PAIR_LABEL_W - 4.0).max(20.0);
        let g_val = perf_elide(&painter, shown, value_font.clone(), val_color, val_max);
        let val_elided = g_val.elided;
        selectable_galley(
            ui,
            egui::pos2(col_x + KV_PAIR_LABEL_W + 4.0, cy - g_val.size().y / 2.0),
            g_val,
        );
        if val_elided || (!tip.is_empty() && tip != shown) {
            let full = if tip.is_empty() { shown } else { tip };
            let r = egui::Rect::from_min_size(
                egui::pos2(col_x, row_rect.top()),
                egui::vec2(col_w, row_h),
            );
            ui.interact(
                r,
                ui.id().with(("kv_pair", salt, idx)),
                egui::Sense::hover(),
            )
            .on_hover_text(full);
        }
    }
}

/// 一行「标签 | 值」：固定坐标手绘，标签与值同一字体同一垂直中线，严格水平对齐。
/// 值过长时自动换行（与标签左对齐到同一列）。
fn per_kv_row(ui: &mut egui::Ui, p: &Palette, label: &str, value: &str) {
    let total = ui.available_width().max(120.0);
    let font = egui::FontId::proportional(13.0);
    let label_g = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), p.muted);
    let value_w = (total - PERF_KV_LABEL_W - PERF_KV_GAP).max(60.0);
    let value_g = ui.painter().layout(value.to_owned(), font, p.text, value_w);
    let h = label_g.size().y.max(value_g.size().y);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(total, h), egui::Sense::hover());
    let label_pos = egui::pos2(rect.left(), rect.top() + (h - label_g.size().y) / 2.0);
    let value_pos = egui::pos2(
        rect.left() + PERF_KV_LABEL_W + PERF_KV_GAP,
        rect.top() + (h - value_g.size().y) / 2.0,
    );
    selectable_galley(ui, label_pos, label_g);
    selectable_galley(ui, value_pos, value_g);
}

/// 缩进到「值」那一列的换行说明文字（与 kv 行的值左边缘对齐）
fn perf_note(ui: &mut egui::Ui, p: &Palette, text: &str) {
    let total = ui.available_width().max(120.0);
    let font = egui::FontId::proportional(12.0);
    let x_off = PERF_KV_LABEL_W + PERF_KV_GAP;
    let max_w = (total - x_off).max(60.0);
    let g = ui.painter().layout(text.to_owned(), font, p.muted, max_w);
    let h = g.size().y;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(total, h), egui::Sense::hover());
    selectable_galley(ui, egui::pos2(rect.left() + x_off, rect.top()), g);
}

/// 服务商下拉栏：点开列出三家，选中哪家就显示哪家的模型与 API Key 填写内容。
/// `width` 由表单行传入固定列宽，和其它输入框右边缘保持一致。
fn provider_selector(ui: &mut egui::Ui, current: &mut Provider, width: f32) {
    let width = width.max(140.0);
    egui::ComboBox::from_id_salt("provider")
        .width(width)
        .truncate()
        .selected_text(body(current.label()))
        .show_ui(ui, |ui| {
            ui.set_min_width(width - 16.0);
            for provider in Provider::ALL {
                ui.selectable_value(current, provider, provider.label());
            }
        });
}

fn icon_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::new("bbvoxi_icon_texture");
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return tex;
    }
    let image = egui::ColorImage::from_rgba_unmultiplied([128, 128], ICON_WINDOW);
    let tex = ctx.load_texture("bbvoxi_icon", image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    tex
}

// 旧的本地 `egui_key_to_vk` 已删除：它和 hotkey.rs 各维护一份键表，
// 迟早对不上（分号就是这么坏的）。现在统一走 `hotkey::egui_key_to_vk`。

/// 测试用的小工具：造一个能离线跑起来的设置界面实例（不开窗、不联网、不写注册表）
#[cfg(test)]
mod test_util {
    use super::*;

    /// `prepare` 用来预置共享状态（实时文字、上次结果、提示……）。
    pub fn app(cfg: Config, prepare: impl FnOnce(&Shared)) -> SettingsApp {
        let ctx = egui::Context::default();
        let shared_cfg = Arc::new(Mutex::new(cfg.clone()));
        let shared = Arc::new(Shared::new(ctx));
        prepare(&shared);
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let cfg_path = std::env::temp_dir()
            .join(format!(
                "bbvoxi-ui-test-{}-{}",
                std::process::id(),
                uuid::Uuid::new_v4()
            ))
            .join("config.json");
        SettingsApp::new(
            cfg,
            shared_cfg,
            shared,
            tx,
            Arc::new(AtomicBool::new(false)),
            ClipboardSync::for_tests(),
            WebdavService::for_tests(),
            crate::plugins::PluginManager::for_tests(),
        )
        .with_config_path(cfg_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 状态消息必须会自己退场。
    ///
    /// 回归（报告第 3 条）：`status` 只有写入、**没有任何清除点**，一条「已保存」
    /// 会永远挂在界面上，还把卡片越顶越高。
    #[test]
    fn status_messages_expire_after_ten_seconds() {
        let t0 = Instant::now();
        assert!(status_is_fresh(t0, t0), "刚写上去的必须看得见");
        assert!(
            status_is_fresh(t0, t0 + STATUS_TTL - Duration::from_millis(1)),
            "没到点不许提前消失"
        );
        assert!(
            !status_is_fresh(t0, t0 + STATUS_TTL),
            "到点就该退场（边界取 <）"
        );
        assert!(
            !status_is_fresh(t0, t0 + STATUS_TTL * 3),
            "过期很久的不能复活"
        );
    }

    /// 关窗前的判断：改了没保存必须被发现，改回原样就不算改动 ——
    /// 判错了两边都疼（回归：点 ✕ 直接隐藏，改了半天全没了）。
    #[test]
    fn unsaved_edits_are_noticed_before_closing() {
        let mut app = test_util::app(Config::default(), |_| {});
        assert!(
            !app.has_unsaved_changes(),
            "刚打开时不该说人家有没保存的改动"
        );
        app.edit.qwen.api_key = "sk-new".into();
        assert!(app.has_unsaved_changes(), "改了 API Key 却报'没有改动'");
        // 改回原样：不该再拦着主人关窗（比的是整份配置，不挑字段）
        app.edit = app.saved.clone();
        assert!(!app.has_unsaved_changes(), "改回原样就不算改动");
        // 再改一次，再走"保存成功"那条路（`save` 里会更新 `saved`）
        app.edit.options.smooth = !app.saved.options.smooth;
        assert!(app.has_unsaved_changes(), "改了开关必须被发现");
        app.saved = app.edit.clone();
        assert!(!app.has_unsaved_changes());

        // 标签输入框里只打了半截、还没按逗号/回车的词也算未保存改动：
        // 不算进来的话右上角不亮「未保存」、托盘退出也不拦，半截词会悄悄丢。
        app.hotwords_input.input = "半截热词".into();
        assert!(app.has_unsaved_changes(), "热词框里有未提交文字要算未保存");
        app.hotwords_input.input.clear();
        app.sensitive_words_input.input = "半截敏感词".into();
        assert!(
            app.has_unsaved_changes(),
            "敏感词框里有未提交文字也要算未保存"
        );
        app.discard_changes();
        assert!(
            !app.has_unsaved_changes() && app.sensitive_words_input.input.is_empty(),
            "丢弃改动要把标签框里的半截文字一起清掉"
        );
    }

    /// WebDAV 设置同样参与「有改动未保存」判断；选「不保存」必须整份回滚（含密码）。
    #[test]
    fn webdav_edits_count_as_unsaved_and_discard_rolls_back() {
        let mut app = test_util::app(Config::default(), |_| {});
        app.edit.webdav.enabled = true;
        assert!(app.has_unsaved_changes(), "打开 WebDAV 总开关必须算未保存");
        app.discard_changes();
        assert!(!app.has_unsaved_changes());
        assert!(!app.edit.webdav.enabled);

        app.edit.webdav.server_url = "https://dav.example.com/dav".into();
        assert!(
            app.has_unsaved_changes(),
            "改 WebDAV 服务器地址必须算未保存"
        );
        app.edit = app.saved.clone();
        app.edit.webdav.password = "p".into();
        assert!(app.has_unsaved_changes(), "改 WebDAV 密码必须算未保存");
        app.edit = app.saved.clone();
        app.edit.webdav.image_max_mb = 20;
        assert!(app.has_unsaved_changes(), "改图片大小上限必须算未保存");
        app.edit = app.saved.clone();
        app.edit.webdav.pull_interval_seconds = 45;
        assert!(app.has_unsaved_changes(), "改拉取间隔必须算未保存");
        app.discard_changes();
        assert_eq!(app.edit.webdav.image_max_mb, 5);
        assert_eq!(app.edit.webdav.pull_interval_seconds, 30);
    }

    /// 回归：有未保存改动时点「导入配置」必须拦住，不能把刚改的内容静默覆盖掉。
    #[test]
    fn import_refuses_to_overwrite_unsaved_edits() {
        let mut app = test_util::app(Config::default(), |_| {});
        app.edit.qwen.api_key = "sk-还没保存".into();
        app.begin_import_config();
        assert!(app.import_preview.is_none(), "未保存时不应进入导入确认");
        assert_eq!(
            app.edit.qwen.api_key, "sk-还没保存",
            "编辑区内容必须原样保留"
        );
        assert!(
            app.status
                .as_ref()
                .is_some_and(|s| !s.ok && s.text.contains("保存")),
            "要明确告诉主人先保存或放弃再导入"
        );
    }

    /// 回归（「不保存」其实一样都没丢）：选「不保存」必须**真的**把改动丢掉。
    ///
    /// 设置窗实例整个进程只建一次（`main` 里 new 一次，之后窗口只是 hide/show），
    /// 旧实现只清对话框标志、`edit` 一个字都没回滚 —— 下次打开设置窗，被丢弃的
    /// 改动原样回来（"未保存"小圆点还亮着），主人再改一处一点「保存」，那半截
    /// API Key 就一起落盘了。跟对话框自己写的"直接关掉的话，这次改的内容就没了"
    /// 正好相反。
    #[test]
    fn discarding_changes_really_rolls_them_back() {
        let mut app = test_util::app(Config::default(), |_| {});
        app.edit.qwen.api_key = "sk-填了一半".into();
        app.edit.options.smooth = !app.saved.options.smooth;
        app.sync_to_shared(); // 模拟点过「测试识别」：会话线程已经拿到这份未保存配置
        assert!(app.has_unsaved_changes(), "改了东西却报没改");

        app.discard_changes();

        assert_eq!(
            app.edit, app.saved,
            "丢弃之后 edit 必须回到上一次保存的样子"
        );
        assert!(
            !app.has_unsaved_changes(),
            "丢弃之后不该还留着「未保存的改动」"
        );
        assert!(
            app.edit.qwen.api_key.is_empty(),
            "填了一半的 API Key 被留下来了，下次一点保存就会写进文件"
        );
        assert_eq!(
            *app.shared_cfg.lock().unwrap(),
            app.saved,
            "会话线程用的共享配置也必须回滚，否则按快捷键还会拿被丢弃的配置录音"
        );
    }

    /// 停顿断句的选项文字必须把"默认是多少"说清楚；
    /// 手改配置文件写了个怪值也不能编成"官方默认"（那是骗人）。
    #[test]
    fn silence_label_is_honest_for_every_value() {
        assert!(silence_label(0).contains("800"), "官方默认要写清是 800ms");
        assert!(silence_label(1500).contains("1500"));
        // 长停顿档位：给句中思考留足时间，避免停顿处被提前加句号
        for ms in [2000, 2500] {
            assert!(SILENCE_CHOICES.contains(&ms), "下拉里必须有 {ms} 毫秒档");
            let label = silence_label(ms);
            assert!(
                label.contains(&ms.to_string()),
                "档位文字要写清毫秒数：{label}"
            );
        }
        let custom = silence_label(1234);
        assert!(custom.contains("1234"), "怪值要如实显示：{custom}");
        assert!(!custom.contains("默认"), "怪值不能冒充官方默认");
    }

    /// 繁体选项的文字必须能让人看懂是哪种繁体
    #[test]
    fn zh_variant_labels_are_distinct() {
        let all: Vec<&str> = ZhVariant::ALL
            .iter()
            .map(|v| zh_variant_label(*v))
            .collect();
        assert_eq!(all.len(), 4);
        assert!(all[0].contains("简体"));
        assert!(all[1].contains("繁体"));
        assert!(all[2].contains("台湾"));
        assert!(all[3].contains("香港"));
        // 四种文字两两不同（否则下拉里分不清）
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(all[i], all[j]);
            }
        }
    }

    /// 下载进度换算：总大小未知时不能除零、不能显示假百分比，进度还不能超过 100%
    #[test]
    fn download_progress_never_divides_by_zero() {
        assert_eq!(download_progress(1024 * 1024, 0), "1.0 MB");
        assert_eq!(
            download_progress(4 * 1024 * 1024, 8 * 1024 * 1024),
            "50%（4.0/8.0 MB）"
        );
        assert!(
            download_progress(9 * 1024 * 1024, 8 * 1024 * 1024).contains("100%"),
            "进度超过总量时要夹到 100%，不能显示 112% 这种鬼数字"
        );
    }

    /// 更新状态机：后台消息进来之后底部那行该显示什么、失败该用什么颜色。
    ///
    /// 这条链是主人**唯一**能看见更新进展的地方，显示错了就等于更新过程是黑盒。
    #[test]
    fn update_states_drive_the_footer_line() {
        let p = Palette::of(false);
        let mut app = test_util::app(Config::default(), |_| {});
        assert!(
            app.update_line(&p).is_none(),
            "没在更新时不该占用底部那一行"
        );

        // 1) 查到新版本
        app.apply_update_msg(UpdateMsg::Found(Box::new(Release {
            version: "1.5.0".into(),
            notes: "修了几个毛病".into(),
            asset_name: "BBVoxi-1.5.0.exe".into(),
            download_url: "https://example.invalid/1.5.0.exe".into(),
            digest: Some("sha256:abcdef".into()),
        })));
        assert!(
            matches!(app.update, UpdateState::Found(_)),
            "应当停在等确认"
        );
        let (line, _) = app.update_line(&p).expect("发现新版本时底部要有字");
        assert!(line.contains("1.5.0"), "要写清是哪个版本：{line}");

        // 2) 下载中（真实顺序：确认之后先置成下载中，再收进度）
        app.update = UpdateState::Downloading {
            version: "1.5.0".into(),
            done: 0,
            total: 0,
        };
        app.apply_update_msg(UpdateMsg::Progress(4 * 1024 * 1024, 8 * 1024 * 1024));
        let (line, _) = app.update_line(&p).expect("下载中要有进度");
        assert!(line.contains("50%"), "进度要算对：{line}");

        // 3) 装好了：必须提示"要重启才生效"
        app.apply_update_msg(UpdateMsg::Installed("1.5.0".into()));
        let (line, _) = app.update_line(&p).expect("装好后要有提示");
        assert!(line.contains("重启"), "装好后要提示重启才生效：{line}");

        // 4) 失败：**不占用底部那行**（否则后面所有状态消息都被它压住），
        //    原因走状态消息如实说出来
        app.apply_update_msg(UpdateMsg::Failed("下载失败：等待超时".into()));
        assert!(app.update_line(&p).is_none(), "失败不该继续霸占底部那一行");
        assert!(
            app.status
                .as_ref()
                .is_some_and(|s| !s.ok && s.text.contains("更新失败")),
            "失败原因要进状态消息（主人可能只看底部那行）"
        );
    }

    /// 双版本更新文案：便携版保持原提示；安装版明确说明安装包下载/覆盖升级且不删除用户数据。
    #[test]
    fn update_dialog_texts_distinguish_portable_and_installed() {
        let portable_hint = update_found_hint(update::ReleaseKind::Portable);
        assert!(portable_hint.contains("装好后需要重启"), "{portable_hint}");
        let installed_hint = update_found_hint(update::ReleaseKind::Installed);
        assert!(
            installed_hint.contains("安装包") && installed_hint.contains("临时目录"),
            "{installed_hint}"
        );
        assert!(
            installed_hint.contains("不会被删除"),
            "安装版要说明保留用户数据：{installed_hint}"
        );

        let (ph, pb, pl) = update_installed_texts(update::ReleaseKind::Portable, "1.11.0");
        assert_eq!(ph, "更新已装好");
        assert!(pb.contains("1.11.0"));
        assert!(pl.contains("下次打开"));

        let (ih, ib, il) = update_installed_texts(update::ReleaseKind::Installed, "1.11.0");
        assert_eq!(ih, "更新已就绪");
        assert!(ib.contains("安装程序") && ib.contains("1.11.0"), "{ib}");
        assert!(
            il.contains("暂不安装"),
            "安装版「稍后」文案必须如实说明：{il}"
        );
    }

    /// 安装版下底部更新状态行文案：下载完提示重启后开始安装、重启时提示启动安装程序。
    #[test]
    fn installed_kind_update_line_mentions_installer() {
        let p = Palette::of(false);
        let mut app = test_util::app(Config::default(), |_| {});
        app.release_kind = update::ReleaseKind::Installed;
        app.update = UpdateState::Installed {
            version: "1.11.0".into(),
        };
        let (line, _) = app.update_line(&p).expect("安装版就绪应有提示");
        assert!(line.contains("重启") && line.contains("安装"), "{line}");
        app.update = UpdateState::Restarting {
            version: "1.11.0".into(),
        };
        let (line, _) = app.update_line(&p).expect("重启中应有提示");
        assert!(line.contains("安装程序"), "{line}");
    }

    /// 回归：旧的识别错误不能把正在进行的更新进度/新的界面反馈压得看不见。
    #[test]
    fn active_update_progress_and_fresh_status_beat_stale_recognition_error() {
        let p = Palette::of(false);
        let mut app = test_util::app(Config::default(), |shared| {
            shared.report("旧的识别错误");
        });
        app.update = UpdateState::Downloading {
            version: "1.5.0".into(),
            done: 1024,
            total: 4096,
        };
        let (line, _) = app.status_line_content(&p).expect("下载中状态行应有内容");
        assert!(
            line.contains("下载") && line.contains("25%"),
            "旧的识别错误挡住了下载进度：{line}"
        );
        // 更新失败后的新反馈同样不能被旧识别错误挡住
        app.apply_update_msg(UpdateMsg::Failed("下载失败：等待超时".into()));
        let (line, _) = app.status_line_content(&p).expect("更新失败反馈应可见");
        assert!(
            line.contains("更新失败"),
            "新的失败反馈被旧识别错误挡住：{line}"
        );
    }

    /// 托盘退出只应在“会改动程序文件”的下载/替换/重启期间被拦下，其它状态正常放行。
    #[test]
    fn update_in_progress_blocks_exit_only_while_downloading_or_restarting() {
        let mut app = test_util::app(Config::default(), |_| {});
        assert!(!app.update_in_progress(), "空闲不拦退出");
        app.update = UpdateState::Checking;
        assert!(
            !app.update_in_progress(),
            "只是查询版本不写程序文件，不拦退出"
        );
        app.update = UpdateState::Installed {
            version: "1.5.0".into(),
        };
        assert!(!app.update_in_progress(), "装好等重启不拦普通退出");
        app.update = UpdateState::Downloading {
            version: "1.5.0".into(),
            done: 1,
            total: 10,
        };
        assert!(
            app.update_in_progress(),
            "下载/替换期间退出会破坏 exe，必须拦下"
        );
        app.update = UpdateState::Restarting {
            version: "1.5.0".into(),
        };
        assert!(app.update_in_progress(), "正在拉起新进程时退出必须拦下");
    }

    /// 后台线程异常退出（panic/被杀）时通道会断开：界面必须把"更新中"收掉，
    /// 否则按钮永远灰着、主人以为程序卡死，只能重启 —— 而他明明什么都没做错。
    #[test]
    fn a_dead_update_thread_does_not_freeze_the_button() {
        let mut app = test_util::app(Config::default(), |_| {});
        let (tx, rx) = std::sync::mpsc::channel::<UpdateMsg>();
        app.update_rx = Some(rx);
        app.update = UpdateState::Checking;

        drop(tx); // 后台线程没了
        app.poll_update();

        assert!(
            matches!(app.update, UpdateState::Failed(_)),
            "通道断开要当成一次失败收场，不能一直显示「检查中」"
        );
        assert!(app.update_rx.is_none(), "断开之后要把接收端放掉");
    }

    /// 已经收到最终结果（比如"已是最新"）之后通道断开，**不能**再补一条失败：
    /// 那会把"已是最新版本"这条正常提示顶掉，主人以为出错了。
    #[test]
    fn a_closed_channel_after_the_final_message_is_not_a_failure() {
        let mut app = test_util::app(Config::default(), |_| {});
        let (tx, rx) = std::sync::mpsc::channel::<UpdateMsg>();
        app.update_rx = Some(rx);
        app.update = UpdateState::Checking;
        tx.send(UpdateMsg::UpToDate("1.4.0".into())).unwrap();
        drop(tx);

        app.poll_update();

        assert_eq!(app.update, UpdateState::Idle, "已是最新就该回到空闲");
        assert!(
            app.status.as_ref().is_some_and(|s| s.ok),
            "该显示的是「已是最新」，不能变成失败提示"
        );
    }

    /// 重启成功后线程随即结束、通道断开，**不能**把这次成功重启判成更新失败。
    #[test]
    fn a_successful_restart_is_not_reported_as_failure() {
        let mut app = test_util::app(Config::default(), |_| {});
        let (tx, rx) = std::sync::mpsc::channel::<UpdateMsg>();
        app.update_rx = Some(rx);
        app.update = UpdateState::Restarting {
            version: "1.5.0".into(),
        };
        tx.send(UpdateMsg::RestartOk).unwrap();
        drop(tx);

        app.poll_update();

        assert!(app.take_restart_request(), "必须记下重启请求交给 main 退出");
        assert!(
            app.update_rx.is_none(),
            "收到结果后要把接收端放掉，下帧不能再判一次断开"
        );
        assert!(
            !matches!(app.update, UpdateState::Failed(_)),
            "重启成功被误报成更新失败：{:?}",
            app.update
        );
        assert!(
            matches!(&app.update, UpdateState::Installed { version } if version == "1.5.0"),
            "确认退出前要保留「已装好」弹窗，被忙/未保存拦下时还能再点重启：{:?}",
            app.update
        );
    }

    /// 安装版不在这里启动安装程序，只把重启请求交给 main；main 再次确认不忙/无未保存改动后
    /// 才同步启动安装程序；若 main 拦下则恢复「更新已就绪」弹窗，不会卡在「重启中」。
    #[test]
    fn installed_restart_defers_installer_launch_to_main_and_restores_dialog_when_blocked() {
        let mut app = test_util::app(Config::default(), |_| {});
        app.release_kind = update::ReleaseKind::Installed;
        app.update = UpdateState::Installed {
            version: "1.11.0".into(),
        };
        app.restart_into_new_version();
        assert!(app.take_restart_request(), "安装版应把重启请求交给 main");
        assert!(
            app.update_rx.is_none(),
            "安装版不应在 UI 线程启动后台线程/安装程序"
        );
        assert_eq!(app.restart_target_version(), "1.11.0");
        app.warn_restart_busy();
        assert!(
            matches!(&app.update, UpdateState::Installed { version } if version == "1.11.0"),
            "被 main 拦下后要恢复「更新已就绪」弹窗供重试：{:?}",
            app.update
        );
        app.fail_restart_attempt("启动更新安装程序失败".into());
        assert!(matches!(&app.update, UpdateState::Failed(why) if why.contains("安装程序")));
        assert!(
            app.status.as_ref().is_some_and(|s| !s.ok),
            "安装程序启动失败必须显示中文错误"
        );
    }

    /// 回归（更新失败之后，底部反馈条被它永久霸占）：`update_line` 排在普通状态
    /// 消息**前面**，失败状态要是一直返回 `Some`，主人之后点「保存」「刷新麦克风」
    /// 得到的反馈全被压住，看到的一直是那句旧的"更新失败"。
    /// 失败原因本身会进状态消息（`apply_update_msg`），那条 10 秒后自己退场，
    /// 所以这里只要保证"不再霸屏"即可。
    #[test]
    fn a_failed_update_does_not_hide_later_status_messages() {
        let p = Palette::of(false);
        let mut app = test_util::app(Config::default(), |_| {});
        app.apply_update_msg(UpdateMsg::Failed("下载失败：等待超时".into()));
        assert!(
            app.update_line(&p).is_none(),
            "失败之后不该再占用底部那一行（否则后面所有状态都看不见）"
        );
        assert!(
            app.status.as_ref().is_some_and(|s| !s.ok),
            "失败原因要用状态消息说出来（那条会自然退场）"
        );
    }

    /// 回归（「立刻重启」点了没反应）：被拦住的原因必须留在弹窗里，
    /// 不能只写底部状态条 —— 它被弹窗的遮罩盖着，主人根本看不见。
    #[test]
    fn restart_blocking_reason_is_kept_for_the_dialog() {
        // 1) 正在录音
        let mut app = test_util::app(Config::default(), |shared| shared.begin_session());
        app.update = UpdateState::Installed {
            version: "9.9.9".into(),
        };
        app.restart_into_new_version();
        assert!(
            app.restart_block
                .as_deref()
                .is_some_and(|s| s.contains("录音")),
            "正在录音被拦下时，原因必须留在弹窗里：{:?}",
            app.restart_block
        );
        assert!(
            matches!(app.update, UpdateState::Installed { .. }),
            "弹窗不能丢"
        );

        // 2) 有没保存的改动
        let mut app = test_util::app(Config::default(), |_| {});
        app.edit.qwen.api_key = "sk-改了一半".into();
        app.restart_into_new_version();
        assert!(
            app.restart_block
                .as_deref()
                .is_some_and(|s| s.contains("保存")),
            "未保存被拦下时，原因必须留在弹窗里：{:?}",
            app.restart_block
        );
    }

    /// 关窗确认的状态机：默认不弹 → 收到请求才弹 → 隐藏请求取走即清零
    #[test]
    fn close_confirmation_is_only_shown_when_requested() {
        let mut app = test_util::app(Config::default(), |_| {});
        assert!(!app.confirm_close, "默认不该弹确认框");
        assert!(!app.take_hide_request(), "默认没有隐藏请求");
        app.ask_before_close();
        assert!(app.confirm_close, "被请求后要弹出来");
        app.hide_requested = true;
        assert!(app.take_hide_request(), "隐藏请求要能被取到");
        assert!(!app.take_hide_request(), "取走即清零，不能重复隐藏");
    }

    /// 真的去开一次浏览器，验证 `ShellExecuteW` 这条链路能通。
    ///
    /// 标了 `#[ignore]`：它会**真的用你的默认浏览器打开项目页**，所以不进
    /// `cargo test` 的默认集合。需要烟测时手动跑：
    /// `cargo test open_project_page -- --ignored`
    ///
    /// 为什么值得有这么一条：这个功能**没有任何可在单测里断言的东西** ——
    /// 按钮画对了、函数编过了，都不代表浏览器真的会起来（egui 那套
    /// `open_url` 就是典型反例：编译通过、运行不报错，只是什么都不发生）。
    #[test]
    #[ignore = "会真的打开浏览器；需要时手动跑：cargo test open_project_page -- --ignored"]
    fn open_project_page_reports_success() {
        assert_eq!(update::project_url(), "https://github.com/HaiSeaman/BBVoxi");
        open_project_page().expect("ShellExecuteW 应该能打开项目地址");
    }

    /// 改键捕捉必须跟着界面一起过期。
    ///
    /// 判错的代价不对称：漏判 → `paused` 永远是 true，**全局快捷键彻底失效**
    /// 且没有任何提示；误判 → 主人重新点一次「重新录制」。所以这里要求
    /// "超过容忍度"才算失效（正好等于不算），并且没在捕捉时一律不动作。
    #[test]
    fn capture_expires_only_when_capturing_and_past_the_limit() {
        assert!(
            !capture_is_stale(false, CAPTURE_IDLE_LIMIT * 10),
            "没在捕捉时谈不上失效，不能去动 paused"
        );
        assert!(
            !capture_is_stale(true, Duration::from_millis(100)),
            "界面刚画过（logic 100ms 一帧），绝不能误杀"
        );
        assert!(
            !capture_is_stale(true, CAPTURE_IDLE_LIMIT),
            "刚好到容忍度不算失效（边界取 >）"
        );
        assert!(
            capture_is_stale(true, CAPTURE_IDLE_LIMIT + Duration::from_millis(1)),
            "超过容忍度必须收掉，否则全局快捷键会永久失效"
        );
    }

    /// 主键映射必须覆盖主人可能按的各种键，且映射表要认得方向键和符号键
    /// （旧版本这里只有字母数字和 F1~F12，主人按方向键会被判成"不支持"）。
    #[test]
    fn key_mapping_covers_letters_digits_and_function_keys() {
        use hotkey::egui_key_to_vk;
        assert_eq!(egui_key_to_vk(egui::Key::A), Some(0x41));
        assert_eq!(egui_key_to_vk(egui::Key::Num1), Some(0x31));
        assert_eq!(egui_key_to_vk(egui::Key::F9), Some(0x78));
        assert_eq!(egui_key_to_vk(egui::Key::Space), Some(0x20));
        assert_eq!(egui_key_to_vk(egui::Key::Backtick), Some(0xC0));
        assert_eq!(egui_key_to_vk(egui::Key::ArrowDown), Some(0x28));
        assert_eq!(egui_key_to_vk(egui::Key::PageUp), Some(0x21));
        assert_eq!(egui_key_to_vk(egui::Key::Semicolon), Some(0xBA));
        // 修饰键自己不是主键（它由钩子记录），映射表里不该有它们
        assert_eq!(egui_key_to_vk(egui::Key::ControlLeft), None);
        assert_eq!(egui_key_to_vk(egui::Key::SuperLeft), None);
    }

    fn key_event(key: egui::Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        }
    }

    /// 从事件里挑主键时必须**跳过修饰键自己**。
    ///
    /// 这是 Ctrl+Win 录不上的直接原因：egui 0.35 会把左右 Ctrl / Win 也作为
    /// 按键事件发出来，旧代码把它们当主键送进映射表 → 判成"不支持" → 捕捉当场
    /// 报错并清空半截状态。主人看到的是"我按了 Ctrl，界面就红字报错"。
    #[test]
    fn take_main_key_skips_modifier_keys() {
        // 只按了 Ctrl：修饰键事件必须被跳过，不能当成主键
        assert_eq!(
            take_main_key(&[key_event(egui::Key::ControlLeft, true)]),
            None
        );
        assert_eq!(
            take_main_key(&[key_event(egui::Key::SuperLeft, true)]),
            None
        );
        // Ctrl + A：Ctrl 被跳过，A 就是主键
        assert_eq!(
            take_main_key(&[
                key_event(egui::Key::ControlLeft, true),
                key_event(egui::Key::A, true)
            ]),
            Some(egui::Key::A)
        );
        // 松开的事件不算（pressed: false）
        assert_eq!(take_main_key(&[key_event(egui::Key::A, false)]), None);
    }

    /// Ctrl+Win 必须能录上，**不管哪根手指先松**。
    ///
    /// 旧代码每帧用"此刻按住的修饰键"覆盖记忆：手指一根根松开，最后留下的只是
    /// 最后松的那根（Ctrl+Win 变成"只剩 Win"），校验器报"纯修饰键组合至少要两个
    /// 修饰键"。主人折腾半天也存不进去。这里把两种松手顺序都钉死。
    #[test]
    fn capture_step_keeps_ctrl_win_regardless_of_release_order() {
        // 复用 `CTRL_WIN` 常量，同一份数据不写两遍（写两遍就会有一天只改一处、
        // 测试还全绿）；期望值直接用 `Hotkey::default()` —— 录出来的必须正好是
        // 出厂默认值，这一条同时把「默认 = Ctrl+Win」钉死在测试里。
        let ctrl_only = hotkey::Mods {
            win: false,
            ..CTRL_WIN
        };
        let win_only = hotkey::Mods {
            ctrl: false,
            ..CTRL_WIN
        };

        // 顺序一：先按 Ctrl → 再按 Win → 松开 Ctrl → 再松开 Win
        let mut pending = None;
        assert_eq!(capture_step(ctrl_only, None, &mut pending), None);
        assert_eq!(capture_step(CTRL_WIN, None, &mut pending), None);
        assert_eq!(
            capture_step(win_only, None, &mut pending),
            None,
            "先松 Ctrl 不能把记忆缩小"
        );
        assert_eq!(
            capture_step(hotkey::Mods::default(), None, &mut pending),
            Some(Hotkey::default()),
            "全部松开时必须录到 Ctrl+Win，而不是「只剩 Win」"
        );

        // 顺序二：先按 Ctrl → 再按 Win → 松开 Win → 再松开 Ctrl
        let mut pending = None;
        assert_eq!(capture_step(ctrl_only, None, &mut pending), None);
        assert_eq!(capture_step(CTRL_WIN, None, &mut pending), None);
        assert_eq!(
            capture_step(ctrl_only, None, &mut pending),
            None,
            "先松 Win 同样不能缩小记忆"
        );
        assert_eq!(
            capture_step(hotkey::Mods::default(), None, &mut pending),
            Some(Hotkey::default()),
            "两种松手顺序都必须录到 Ctrl+Win"
        );
    }

    const CTRL_WIN: hotkey::Mods = hotkey::Mods {
        ctrl: true,
        alt: false,
        shift: false,
        win: true,
    };

    /// 有主键时立刻成组合，修饰键（含 Win）原样带过去。
    ///
    /// 这是 Ctrl+Win 能被录下来的关键：Win 不在 egui 的 `Modifiers` 里，
    /// 只能从钩子读 —— 这个用例把"读钩子"这件事的结果钉死。
    #[test]
    fn capture_with_main_key_combines_hook_modifiers() {
        let mut pending = None;
        let got = capture_step(CTRL_WIN, Some(0x31), &mut pending).expect("按下主键就该成组合");
        assert_eq!(
            got,
            Hotkey {
                ctrl: true,
                alt: false,
                shift: false,
                win: true,
                vk: 0x31,
            }
        );
        assert_eq!(hotkey::parse(&got.to_config()).unwrap(), got);
        assert!(pending.is_none(), "已经录完了，不该再留半截状态");
    }

    /// 纯修饰键组合：手指全松开的那一刻才算录完。
    #[test]
    fn capture_commits_pure_modifier_combo_on_release() {
        let mut pending = None;
        assert_eq!(
            capture_step(CTRL_WIN, None, &mut pending),
            None,
            "还按着不放，不能提前定案（也许主人还要补个主键）"
        );
        assert_eq!(pending, Some(CTRL_WIN), "要先记住凑齐了什么");

        let got =
            capture_step(hotkey::Mods::default(), None, &mut pending).expect("全部松手就该成组合");
        assert_eq!(got.to_config(), "ctrl+win");
        assert_eq!(got.display(), "Ctrl + Win");
        assert!(pending.is_none(), "定案后必须清空，否则下一帧会再报一次");
        assert_eq!(
            capture_step(hotkey::Mods::default(), None, &mut pending),
            None,
            "清空之后不能重复触发"
        );
    }

    /// 只按一个修饰键 → 不合法，由 `commit_hotkey` 里的校验器挡下来。
    /// 这里守住"录到的候选确实会被挡"这件事，否则会悄悄存下一个没法用的快捷键。
    #[test]
    fn capture_rejects_single_modifier() {
        let mut pending = None;
        let ctrl_only = hotkey::Mods {
            ctrl: true,
            ..hotkey::Mods::default()
        };
        assert_eq!(capture_step(ctrl_only, None, &mut pending), None);
        let got = capture_step(hotkey::Mods::default(), None, &mut pending).expect("松手后成候选");
        assert!(
            hotkey::parse(&got.to_config()).is_err(),
            "只按一个修饰键必须被挡下来"
        );
    }

    /// 空手点一下「重新录制」又原样松开，什么都不该录到。
    #[test]
    fn capture_without_any_key_records_nothing() {
        let mut pending = None;
        assert_eq!(
            capture_step(hotkey::Mods::default(), None, &mut pending),
            None
        );
        assert!(pending.is_none());
    }

    /// 第一步精修的视觉规则：标题走真粗体字族（`bold`），滚动条平时可见（不再藏起来）。
    #[test]
    fn style_uses_bold_headings_and_visible_scrollbar() {
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        let _ = ctx.run_ui(Default::default(), |_| {});
        let bold = egui::FontFamily::Name(BOLD_FAMILY.into());
        assert!(
            ctx.fonts(|f| f.families().contains(&bold)),
            "必须注册粗体字族 bold（标题/行标题/主按钮要用真粗体）"
        );
        let style = ctx.global_style();
        assert_eq!(
            style
                .text_styles
                .get(&egui::TextStyle::Heading)
                .map(|f| f.family.clone()),
            Some(bold),
            "Heading 档必须用粗体字族，而不是只改颜色的 .strong()"
        );
        assert!(
            style.spacing.scroll.dormant_handle_opacity > 0.0,
            "滚动条平时也要看得见（dormant_handle_opacity 不能是 0）"
        );
    }

    /// 对比度必须是**真**校验 —— 旧用例只比较 R 通道差值（>100 / >60），
    /// 实测出来的 2.88、3.37 一个都抓不到，测试照样全绿（报告点名的"假安全网"）。
    ///
    /// 这里按 WCAG 2.x 相对亮度公式，把界面上真实出现的每一对"前景 / 底色"
    /// 逐对钉住，门槛取正文标准 4.5:1（12~13px 的字都算正文）。
    #[test]
    fn palette_contrast_meets_wcag() {
        fn hex(c: Color32) -> String {
            let [r, g, b, _] = c.to_array();
            format!("#{r:02X}{g:02X}{b:02X}")
        }
        let mut bad: Vec<String> = Vec::new();
        let mut check = |dark: bool, what: &str, fg: Color32, bg: Color32| {
            let r = contrast_ratio(fg, bg);
            if r < 4.5 {
                bad.push(format!(
                    "{what}（dark={dark}）只有 {r:.2}:1（要求 4.5）：{} 叠在 {} 上",
                    hex(fg),
                    hex(bg)
                ));
            }
        };
        for dark in [false, true] {
            let p = Palette::of(dark);
            let (card, field, bg) = (p.card, p.field, p.bg);

            // 正文与次要文字：卡片、输入框、窗口底色上都可能出现
            for surface in [card, field, bg] {
                check(dark, "正文", p.text, surface);
                check(dark, "次要文字", p.muted, surface);
            }
            // 状态色：提示行、错误行、提醒行都是直接写在卡片上的小字
            for surface in [card, bg] {
                check(dark, "成功色", p.ok, surface);
                check(dark, "警告色", p.warn, surface);
                check(dark, "危险色", p.danger, surface);
            }
            // 状态胶囊：底色 = 状态色 × PILL_ALPHA 叠在底上，文字就是状态色。
            // 胶囊画在页面底色上、提示行画在卡片上，两处的底都要算。
            for (name, color) in [("成功", p.ok), ("警告", p.warn), ("危险", p.danger)] {
                for surface in [card, bg] {
                    check(
                        dark,
                        &format!("胶囊上的{name}字"),
                        color,
                        tint_over(surface, color),
                    );
                }
            }
            // 主按钮 / 开启态开关：深紫底 + 白字（底色换成深紫后重新校验对比度）
            check(dark, "主按钮文字", Color32::WHITE, p.primary);
            check(dark, "开启开关圆点", Color32::WHITE, p.primary);
            check(
                dark,
                "选中的服务商文字",
                p.accent,
                tint_over(card, p.accent),
            );
            // 禁用控件：字是"正文色 × DISABLED_ALPHA"画上去的
            check(
                dark,
                "被禁用的控件文字",
                blend_over(card, p.text, DISABLED_ALPHA),
                card,
            );
            check(
                dark,
                "被禁用的控件文字（输入框上）",
                blend_over(field, p.text, DISABLED_ALPHA),
                field,
            );
        }
        assert!(
            bad.is_empty(),
            "有 {} 处配色读不清：\n{}",
            bad.len(),
            bad.join("\n")
        );
    }

    /// 控件文字色在三个交互态之间不许跳变，默认文字必须是正文色。
    ///
    /// 回归 1：以前 inactive = muted、hovered/active = text，三态不同色 ——
    /// 鼠标一划过去，复选框文字就从灰变黑（报告第 6 条）。
    /// 回归 2：`noninteractive.fg_stroke` 干脆没设，没显式取色的标签用 egui 默认
    /// 灰(140)：深色主题下比 muted 还淡，层级颠倒（报告第 5 条）。
    #[test]
    fn widget_text_colors_are_consistent_and_dark_enough() {
        for dark in [false, true] {
            let p = Palette::of(dark);
            let ctx = egui::Context::default();
            let mut got = None;
            let _ = ctx.run_ui(Default::default(), |ui| {
                apply_widget_style(ui, &p);
                let v = ui.visuals();
                got = Some((
                    v.widgets.inactive.fg_stroke.color,
                    v.widgets.hovered.fg_stroke.color,
                    v.widgets.active.fg_stroke.color,
                    v.widgets.noninteractive.fg_stroke.color,
                    v.disabled_alpha,
                ));
            });
            let (inactive, hovered, active, noninteractive, alpha) = got.expect("跑过一帧");
            assert_eq!(
                inactive, p.text,
                "没悬停时控件文字要用正文色（dark={dark}）"
            );
            assert_eq!(hovered, p.text, "鼠标划过时文字不许变色（dark={dark}）");
            assert_eq!(active, p.text, "按下时文字不许变色（dark={dark}）");
            assert_eq!(
                noninteractive, p.text,
                "普通标签要用正文色，不能是 egui 默认灰（dark={dark}）"
            );
            assert!(
                alpha >= 0.6,
                "禁用透明度 {alpha} 太低，会把被禁用的说明压到读不清（dark={dark}）"
            );
        }
    }

    /// 状态胶囊的判定：只有 `notice`（这次真没能自动输入）才亮提醒色。
    /// 进入识别阶段（麦克风已释放、等结果）时状态胶囊显示「识别中」，不再装成录音中
    #[test]
    fn recognizing_state_has_its_own_pill_label() {
        let p = Palette::of(false);
        let snap = Snapshot {
            recognizing: true,
            ..Snapshot::default()
        };
        let (_, label) = pill_state(&snap, false, true, false, &p);
        assert_eq!(label, "识别中");
        // 有未保存改动时从托盘退出必须被拦下并写明原因
        let mut app = test_util::app(Config::default(), |_| {});
        app.edit.qwen.api_key = "sk-未保存".into();
        app.warn_unsaved_before_quit();
        assert!(
            app.status
                .as_ref()
                .is_some_and(|s| !s.ok && s.text.contains("保存")),
            "托盘退出被拦下要让主人看见原因"
        );
    }

    #[test]
    fn a_routine_clipboard_copy_does_not_turn_the_pill_into_a_warning() {
        let p = Palette::of(false);
        let mut snap = Snapshot::default();
        assert_eq!(
            pill_state(&snap, false, true, false, &p),
            (p.ok, "就绪"),
            "没有异常时胶囊该显示就绪"
        );
        snap.notice = Some("录音途中切换了窗口，结果改放进剪贴板".into());
        assert_eq!(
            pill_state(&snap, false, true, false, &p),
            (p.warn, "有提示"),
            "真正需要看一眼的时候才亮提醒色"
        );
        snap.error = Some("网络不通".into());
        assert_eq!(
            pill_state(&snap, false, true, false, &p),
            (p.danger, "出错了")
        );
        snap.error = None;
        snap.recording = true;
        assert_eq!(
            pill_state(&snap, false, true, false, &p),
            (p.danger, "录音中")
        );

        // 有改动还没保存：黄色「未保存」顶掉绿色「就绪」，也优先于挂了很久的普通提示
        snap.recording = false;
        snap.notice = None;
        assert_eq!(
            pill_state(&snap, false, true, true, &p),
            (p.warn, "未保存"),
            "有未保存改动时必须显示黄色「未保存」"
        );
        snap.notice = Some("已复制到剪贴板，按 Ctrl+V 粘贴".into());
        assert_eq!(
            pill_state(&snap, false, true, true, &p),
            (p.warn, "未保存"),
            "未保存比普通提示更该被看见，不能被提示盖住"
        );
        snap.notice = None;
        // 录音中/识别中/出错/未配置 仍保持原来的优先级
        snap.recording = true;
        assert_eq!(
            pill_state(&snap, false, true, true, &p),
            (p.danger, "录音中")
        );
        snap.recording = false;
        assert_eq!(
            pill_state(&snap, false, false, true, &p),
            (p.warn, "未配置"),
            "还没配密钥时仍优先提示未配置"
        );
    }

    /// 「保存并关闭」失败时必须留下一条看得见的原因（对话框会把它显示在自己身上），
    /// 而且**改动仍然算"没保存"** —— 绝不能悄悄把主人的改动丢掉。
    #[test]
    fn a_failed_save_keeps_a_reason_and_the_changes() {
        let mut app = test_util::app(Config::default(), |_| {});
        app.edit.hotkey = "只按一个键不行".into(); // 非法快捷键 → 保存必然失败
        assert!(!app.save(), "非法快捷键不该保存成功");
        let status = app.status.as_ref().expect("失败必须留下一条状态消息");
        assert!(!status.ok, "这条消息必须是失败态");
        assert!(
            app.has_unsaved_changes(),
            "保存失败后改动仍算没保存，关窗前还得拦一次"
        );
    }

    /// 深色主题下"正文"必须比"次要文字"更深（教材级的层级要求）。
    ///
    /// 回归：`apply_widget_style` 以前没覆盖 `noninteractive.fg_stroke`，于是没显式
    /// 取色的标签用的是 egui 默认灰(140) —— 深色主题下正文（5.12:1）反而比程序自己的
    /// muted 色（6.68:1）**更淡**，本该最深的层级最浅。颜色对不对由
    /// `palette_contrast` 一组用例按 WCAG 公式逐对把关，这条只管"谁更深"。
    #[test]
    fn dark_text_is_darker_than_muted_text() {
        let p = Palette::of(true);
        assert!(
            crate::ui::contrast_ratio(p.text, p.card) > crate::ui::contrast_ratio(p.muted, p.card),
            "深色主题里正文必须比次要文字更清楚（以前这里是反的）"
        );
    }

    /// 主题即时落盘的副本：**只带主题，不带编辑中的半成品**。
    ///
    /// 主人改了一半的 API Key、没校验过的快捷键都不该跟着主题一起写进文件
    /// （否则快捷键格式错了也会被悄悄存进去）。落盘失败的场景不在这里测
    /// ——写文件本身由 `config` 模块的原子写测试兜底。
    /// 悬浮条大小点击后立即生效：落盘副本只带新大小，不带走未保存的半成品
    #[test]
    fn overlay_size_disk_copy_carries_only_the_size() {
        let mut saved = Config::default();
        saved.qwen.api_key = "sk-saved".into();
        let mut editing = saved.clone();
        editing.qwen.api_key = "sk-half-typed".into();
        let disk = overlay_size_disk_copy(&saved, OverlaySize::Large);
        assert_eq!(disk.options.overlay_size, OverlaySize::Large);
        assert_eq!(
            disk.qwen.api_key, "sk-saved",
            "不能顺手写进未保存的 API Key"
        );
        assert_ne!(disk, editing);
    }

    /// 回归：切到大号时写盘失败（saved 仍是中号、共享配置已变大号），再点回中号，
    /// 必须把运行时共享配置同步回中号，不能界面显示中号、悬浮条却还是大号。
    #[test]
    fn switching_back_after_failed_overlay_size_write_resyncs_runtime_size() {
        let mut app = test_util::app(Config::default(), |_| {});
        app.saved.options.overlay_size = OverlaySize::Medium;
        // 模拟上一次点「大号」：edit 与共享配置都已是 Large，但 saved 仍停在 Medium
        app.edit.options.overlay_size = OverlaySize::Large;
        patch_shared_cfg(&app.shared_cfg, |cfg| {
            cfg.options.overlay_size = OverlaySize::Large
        });
        // 再点回「中号」：控件已把 edit 写成中号，与 saved 一致
        app.edit.options.overlay_size = OverlaySize::Medium;
        app.apply_overlay_size_now(OverlaySize::Medium);
        assert_eq!(
            app.shared_cfg.lock().unwrap().options.overlay_size,
            OverlaySize::Medium,
            "运行时共享配置必须同步回中号"
        );
    }

    /// 回归：悬浮条拖动后的位置同步只改 edit，不碰 saved；写盘若失败，
    /// 必须继续算「未保存」，不能让新位置被误当成已落盘。
    #[test]
    fn overlay_pos_sync_keeps_saved_until_disk_write_succeeds() {
        let mut app = test_util::app(Config::default(), |_| {});
        assert_eq!(app.saved.options.overlay_pos, None);
        app.sync_overlay_pos(Some([120, 340]));
        assert_eq!(app.edit.options.overlay_pos, Some([120, 340]));
        assert_eq!(app.saved.options.overlay_pos, None, "saved 不能提前变");
        assert!(
            app.has_unsaved_changes(),
            "位置写盘失败后必须保留未保存提醒"
        );
    }

    /// 回归：恢复默认位置/位置回滚后必须通知悬浮条窗口重新定位（否则正在录音时
    /// 窗口内部还记着旧坐标，要等下一次录音才跟上）。
    #[test]
    fn reset_overlay_pos_signals_window_to_reload() {
        let mut app = test_util::app(Config::default(), |_| {});
        assert!(!app.take_overlay_pos_reset());
        app.overlay_pos_reset = true;
        assert!(app.take_overlay_pos_reset(), "标记要被主程序取走一次");
        assert!(!app.take_overlay_pos_reset(), "取走后不能重复触发");
    }

    #[test]
    fn theme_disk_copy_carries_only_the_theme() {
        let mut saved = Config::default();
        saved.qwen.api_key = "sk-saved".into();
        let mut editing = saved.clone();
        editing.qwen.api_key = "sk-half-typed".into(); // 还没保存的半成品
        let disk = theme_disk_copy(&saved, ThemeMode::Dark);
        assert_eq!(disk.theme, ThemeMode::Dark, "新主题要写进文件");
        assert_eq!(
            disk.qwen.api_key, "sk-saved",
            "落盘的是上次保存的值，不是编辑中的半成品"
        );
        assert_ne!(
            disk, editing,
            "编辑中的改动不能被主题切换顺手带走（edit 与 disk 必须不同）"
        );
    }

    /// 主题切换后 `has_unsaved_changes` 的判定不受影响：主题即时落盘时
    /// `saved` 也同步更新，其他字段的"改了没保存"照常被发现。
    #[test]
    fn theme_switch_does_not_swallow_other_unsaved_changes() {
        let mut app = test_util::app(Config::default(), |_| {});
        app.edit.qwen.api_key = "sk-new".into(); // 改了没保存
        assert!(app.has_unsaved_changes());
        // 模拟 apply_theme_now 的内存部分（不写文件）
        let disk = theme_disk_copy(&app.saved, ThemeMode::Dark);
        app.edit.theme = ThemeMode::Dark;
        app.saved = disk;
        assert!(
            app.has_unsaved_changes(),
            "主题即时保存了，但 API Key 的改动必须仍然算「没保存」"
        );
    }

    /// 即时保存单个设置（主题/锁定/位置）时，只能改共享配置里的那一项：
    /// 里面可能装着「测试识别」同步过去的未保存配置，整份覆盖会把它冲掉。
    #[test]
    fn patch_shared_cfg_keeps_unsaved_edits_from_test_button() {
        let shared = Arc::new(Mutex::new(Config::default()));
        shared.lock().unwrap().qwen.api_key = "sk-未保存-测试用".into();
        patch_shared_cfg(&shared, |cfg| cfg.theme = ThemeMode::Dark);
        patch_shared_cfg(&shared, |cfg| cfg.options.overlay_locked = true);
        patch_shared_cfg(&shared, |cfg| cfg.options.overlay_pos = None);
        patch_shared_cfg(&shared, |cfg| cfg.options.overlay_size = OverlaySize::Large);
        let got = shared.lock().unwrap().clone();
        assert_eq!(
            got.qwen.api_key, "sk-未保存-测试用",
            "只改单项时不能冲掉其它未保存配置"
        );
        assert_eq!(got.theme, ThemeMode::Dark);
        assert!(got.options.overlay_locked);
        assert_eq!(got.options.overlay_size, OverlaySize::Large);
    }

    /// 窗口重新弹出时要收起上次没关掉的临时弹窗/提示
    /// （清空历史确认框、导入确认框、关窗确认框、重启被拦下的提示）
    #[test]
    fn reopening_settings_dismisses_stale_history_confirm() {
        let mut app = test_util::app(Config::default(), |_| {});
        app.history_clear_confirm = true;
        app.confirm_close = true;
        app.restart_block = Some("正在录音或识别：等这句话说完再重启".into());
        app.dismiss_transient_dialogs();
        assert!(
            !app.history_clear_confirm,
            "窗口重新弹出时旧确认框不能还挂着"
        );
        assert!(
            !app.confirm_close,
            "窗口被录音收起后再打开，不该冒出上次没答的关窗确认框"
        );
        assert!(
            app.restart_block.is_none(),
            "上次「立刻重启被拦下」的提示不能残留到下次打开"
        );
    }

    // —— 持久输入手势录制状态机 ——

    fn feed_gesture_with(
        st: &mut GestureCaptureState,
        events: &[(u32, bool, u64)],
        window_ms: u64,
        allow_single_tap: bool,
    ) -> Option<hotkey::Gesture> {
        for &(vk, down, at) in events {
            if let Some(g) = gesture_capture_event(st, vk, down, at, window_ms, allow_single_tap) {
                return Some(g);
            }
        }
        None
    }

    /// 开始手势录制（不允许单击型）
    fn feed_gesture(
        st: &mut GestureCaptureState,
        events: &[(u32, bool, u64)],
        window_ms: u64,
    ) -> Option<hotkey::Gesture> {
        feed_gesture_with(st, events, window_ms, false)
    }

    /// 双击 Ctrl / Alt / Shift：左右都认（左 Ctrl + 右 Ctrl 混用也算双击）。
    #[test]
    fn gesture_capture_double_tap_and_mixed_left_right() {
        let mut st = GestureCaptureState::default();
        let g = feed_gesture(
            &mut st,
            &[(0xA2, true, 100), (0xA2, false, 180), (0xA2, true, 400)],
            450,
        );
        assert_eq!(g, Some(hotkey::Gesture::DoubleTap(hotkey::ModKind::Ctrl)));
        // 左 Ctrl（0xA2）+ 右 Ctrl（0xA3）混用也算同一类修饰键的双击
        let mut st = GestureCaptureState::default();
        let g = feed_gesture(
            &mut st,
            &[(0xA2, true, 100), (0xA2, false, 180), (0xA3, true, 400)],
            450,
        );
        assert_eq!(g, Some(hotkey::Gesture::DoubleTap(hotkey::ModKind::Ctrl)));
        let mut st = GestureCaptureState::default();
        assert_eq!(
            feed_gesture(
                &mut st,
                &[(0xA4, true, 100), (0xA4, false, 180), (0xA4, true, 400)],
                450
            ),
            Some(hotkey::Gesture::DoubleTap(hotkey::ModKind::Alt))
        );
        let mut st = GestureCaptureState::default();
        assert_eq!(
            feed_gesture(
                &mut st,
                &[(0xA0, true, 100), (0xA0, false, 180), (0xA0, true, 400)],
                450
            ),
            Some(hotkey::Gesture::DoubleTap(hotkey::ModKind::Shift))
        );
    }

    /// 超过窗口不算双击；单修饰键单击等待超时后给出提示；长按不算一下。
    #[test]
    fn gesture_capture_window_timeout_and_long_press_hint() {
        let mut st = GestureCaptureState::default();
        // 第一下单击后超过窗口再按：不算双击
        assert_eq!(
            feed_gesture(
                &mut st,
                &[(0xA2, true, 100), (0xA2, false, 180), (0xA2, true, 700)],
                450
            ),
            None
        );
        assert_eq!(feed_gesture(&mut st, &[(0xA2, false, 780)], 450), None);
        assert_eq!(st.candidate_kind, 1);
        // 候选过期 → tick 清候选并提示单修饰键超时
        gesture_capture_tick(&mut st, 1300, 450);
        assert_eq!(st.candidate_kind, 0);
        assert_eq!(st.hint_code, 1);
        // 长按（>300ms）不算单击
        let mut st = GestureCaptureState::default();
        assert_eq!(
            feed_gesture(&mut st, &[(0xA2, true, 100), (0xA2, false, 500)], 450),
            None
        );
        assert_eq!(st.candidate_kind, 0);
    }

    /// 组合键录制：纯修饰键（Ctrl+Alt）、含 Win（Win+Alt）、带主键（Ctrl+Shift+Space）、单独 F9。
    #[test]
    fn gesture_capture_combos_include_win_and_main_keys() {
        let mut st = GestureCaptureState::default();
        let g = feed_gesture(
            &mut st,
            &[
                (0xA2, true, 100),
                (0xA4, true, 150),
                (0xA4, false, 250),
                (0xA2, false, 300),
            ],
            450,
        );
        assert_eq!(
            g,
            Some(hotkey::Gesture::Combo(hotkey::parse("ctrl+alt").unwrap()))
        );
        // Win + Alt（Win 的按下/松开来自钩子事件，即使被钩子吞掉也能录）
        let mut st = GestureCaptureState::default();
        let g = feed_gesture(
            &mut st,
            &[
                (0x5B, true, 100),
                (0xA4, true, 150),
                (0x5B, false, 250),
                (0xA4, false, 300),
            ],
            450,
        );
        assert_eq!(
            g,
            Some(hotkey::Gesture::Combo(hotkey::parse("win+alt").unwrap()))
        );
        // Ctrl + Shift + Space（带主键）
        let mut st = GestureCaptureState::default();
        let g = feed_gesture(
            &mut st,
            &[
                (0xA2, true, 100),
                (0xA0, true, 120),
                (0x20, true, 160),
                (0x20, false, 200),
                (0xA0, false, 240),
                (0xA2, false, 280),
            ],
            450,
        );
        assert_eq!(
            g,
            Some(hotkey::Gesture::Combo(
                hotkey::parse("ctrl+shift+space").unwrap()
            ))
        );
        // 单独 F9（功能键可单独用）
        let mut st = GestureCaptureState::default();
        let g = feed_gesture(&mut st, &[(0x78, true, 100), (0x78, false, 180)], 450);
        assert_eq!(
            g,
            Some(hotkey::Gesture::Combo(hotkey::parse("f9").unwrap()))
        );
        // 先按住 Ctrl 一会儿再按 Space：仍组成 Ctrl+Space
        let mut st = GestureCaptureState::default();
        let g = feed_gesture(
            &mut st,
            &[
                (0xA2, true, 100),
                (0x20, true, 500),
                (0x20, false, 550),
                (0xA2, false, 600),
            ],
            450,
        );
        assert_eq!(
            g,
            Some(hotkey::Gesture::Combo(hotkey::parse("ctrl+space").unwrap()))
        );
    }

    /// 双击 Win 不支持（提示 2）；单独普通键不合法（提示 3）；自动重复的 keydown 被忽略。
    #[test]
    fn gesture_capture_rejects_double_win_and_plain_keys_with_hints() {
        let mut st = GestureCaptureState::default();
        let g = feed_gesture(
            &mut st,
            &[
                (0x5B, true, 100),
                (0x5B, false, 180),
                (0x5B, true, 300),
                (0x5B, false, 380),
            ],
            450,
        );
        assert_eq!(g, None);
        assert_eq!(st.hint_code, 2);
        let mut st = GestureCaptureState::default();
        let g = feed_gesture(&mut st, &[(0x41, true, 100), (0x41, false, 160)], 450);
        assert_eq!(g, None);
        assert_eq!(st.hint_code, 3);
        // 自动重复的 keydown 不打断候选
        let mut st = GestureCaptureState::default();
        assert_eq!(
            feed_gesture(
                &mut st,
                &[
                    (0xA2, true, 100),
                    (0xA2, true, 100),
                    (0xA2, false, 180),
                    (0xA2, true, 400)
                ],
                450
            ),
            Some(hotkey::Gesture::DoubleTap(hotkey::ModKind::Ctrl))
        );
    }

    /// 暂停手势录制：单击任意修饰键（含 Win）松开立刻识别为「单击 XX」；
    /// 开始手势录制仍只允许双击/组合键。
    #[test]
    fn gesture_capture_single_tap_allowed_only_for_stop() {
        for (vk, kind) in [
            (0xA2u32, hotkey::ModKind::Ctrl),
            (0xA4, hotkey::ModKind::Alt),
            (0xA0, hotkey::ModKind::Shift),
            (0x5B, hotkey::ModKind::Win),
        ] {
            let mut st = GestureCaptureState::default();
            let g = feed_gesture_with(&mut st, &[(vk, true, 100), (vk, false, 180)], 450, true);
            assert_eq!(
                g,
                Some(hotkey::Gesture::SingleTap(kind)),
                "暂停手势单击 {kind:?} 应立刻识别"
            );
        }
        // 开始手势录制（不允许单击）：Ctrl 单击不产出，Win 单击提示不支持双击
        let mut st = GestureCaptureState::default();
        assert_eq!(
            feed_gesture_with(
                &mut st,
                &[(0xA2, true, 100), (0xA2, false, 180)],
                450,
                false
            ),
            None
        );
        assert_eq!(st.candidate_kind, 1);
        let mut st = GestureCaptureState::default();
        assert_eq!(
            feed_gesture_with(
                &mut st,
                &[(0x5B, true, 100), (0x5B, false, 180)],
                450,
                false
            ),
            None
        );
        assert_eq!(st.hint_code, 2);
        // 暂停手势录制：长按（>300ms）不算单击，给出提示 4
        let mut st = GestureCaptureState::default();
        assert_eq!(
            feed_gesture_with(&mut st, &[(0xA2, true, 100), (0xA2, false, 500)], 450, true),
            None
        );
        assert_eq!(st.hint_code, 4);
        // 暂停手势录制：组合键仍照常识别
        let mut st = GestureCaptureState::default();
        let g = feed_gesture_with(
            &mut st,
            &[
                (0x5B, true, 100),
                (0xA0, true, 150),
                (0x5B, false, 250),
                (0xA0, false, 300),
            ],
            450,
            true,
        );
        assert_eq!(
            g,
            Some(hotkey::Gesture::Combo(hotkey::parse("win+shift").unwrap()))
        );
    }
}

/// 无窗口布局实测。
///
/// 规矩：本工程**不开窗做界面测试**（慢、不稳、还量不到坐标）。这里跑的是同一份
/// `SettingsApp::ui`，只是把 egui 真实的绘制指令抓下来量尺寸 —— 报告里的
/// "内容总高 1274px" 这类结论就是这么量的；改版之后用同一把尺子复核。
#[cfg(all(test, windows))]
mod layout {
    use super::*;
    use egui::{Pos2, Rect, Vec2};

    /// 一帧里画出来的一段文字
    #[derive(Debug, Clone)]
    pub struct Text {
        pub s: String,
        pub x: f32,
        pub y: f32,
        pub w: f32,
        pub h: f32,
    }

    /// 一帧里画出来的一个矩形（只留布局测试用得到的几何、填充色与是否带渐变纹理）
    #[derive(Debug, Clone)]
    pub struct RectI {
        pub x: f32,
        pub y: f32,
        pub w: f32,
        pub h: f32,
        pub fill: [u8; 4],
        /// 是否用纹理刷填充（目前只有左上角 Logo；用于断言主界面控件不再用彩虹渐变）
        pub brush: bool,
    }

    pub struct Snapshot {
        pub w: f32,
        pub h: f32,
        pub texts: Vec<Text>,
        pub rects: Vec<RectI>,
    }

    /// 面板底色是整屏宽的大矩形，不是"内容"，量内容时要把它排除。
    /// 布局测试按 580 宽探测（正式默认窗口 640，见 `main.rs::window_geometry`）：
    /// 面板底色矩形 580、中央卡片 548：取 560 正好把两者分开。
    const PANEL_MIN_W: f32 = 560.0;
    /// 底部区域（按需出现的极窄状态行 + 按钮行）占窗口最底下这一块，
    /// 量"内容总高"时整块排除
    const BOTTOM_RESERVED: f32 = 90.0;
    /// 系统设置页高度预算（页面可滚动，只防无意撑高；拆成三张带标题的卡片、
    /// 新增「持久输入」设置区（开关/开始手势/暂停手势/双击速度）后按实测放宽到 1450）
    const GENERAL_MAX_H: f32 = 1450.0;
    /// 识别选项页如今拆成「通用识别 / 专属设置 / 配置备份」三张卡片；
    /// 页面本身可滚动，给一个比旧预算宽裕的上限，只防布局异常撑高。
    const OPTIONS_MAX_H: f32 = 1250.0;
    /// 设备互联页：局域网 P2P 卡片 + WebDAV 云端同步卡片（两张带标题的独立卡片），
    /// 内容比旧的三页多；页面可滚动，预算按实测留出余量（第二步加卡片标题/间距后放宽），
    /// 只防布局异常撑高。
    const P2P_MAX_H: f32 = 1900.0;
    /// 性能统计页（v1.9.0）：使用时长与费用、识别性能、麦克风状态、最近失败四张卡片；
    /// 模型行数随使用历史增加，页面可滚动，预算只防布局异常撑高。
    const PERF_MAX_H: f32 = 1500.0;
    /// 插件管理页：两张卡片（「插件管理」与「已安装插件」），空态与单插件时都很矮，
    /// 预算只防布局异常撑高。
    const PLUGINS_MAX_H: f32 = 1400.0;

    impl Snapshot {
        fn sizes(&self) -> impl Iterator<Item = (f32, f32)> + '_ {
            self.rects
                .iter()
                .filter(|r| r.w < PANEL_MIN_W && r.y < self.h - BOTTOM_RESERVED)
                .map(|r| (r.y, r.y + r.h))
                .chain(
                    self.texts
                        .iter()
                        .filter(|t| t.y < self.h - BOTTOM_RESERVED)
                        .map(|t| (t.y, t.y + t.h)),
                )
        }

        /// 内容总高：从内容最顶端到最底一个控件的下沿
        pub fn content_height(&self) -> f32 {
            let top = self.sizes().map(|(y, _)| y).fold(f32::INFINITY, f32::min);
            let bottom = self.sizes().map(|(_, b)| b).fold(0.0f32, f32::max);
            bottom - top
        }

        /// 某段文字的左上角 y
        pub fn text_y(&self, s: &str) -> Option<f32> {
            self.texts.iter().find(|t| t.s == s).map(|t| t.y)
        }

        /// 卡片数量：卡片 = 卡片底色 + 接近整宽（但不占满整宽）+ 有一定高度。
        /// 底部操作条也是卡片底色，但它占满整宽，用宽度上限排除。
        pub fn card_count(&self, card: [u8; 4]) -> usize {
            self.rects
                .iter()
                .filter(|r| r.fill == card && r.w > 400.0 && r.w < PANEL_MIN_W && r.h > 40.0)
                .count()
        }
    }

    fn walk(shape: &egui::Shape, snap: &mut Snapshot) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, snap)),
            egui::Shape::Rect(r) => {
                // 完全透明的占位/交互矩形不算可见内容（ScrollArea 会分配这样的区域）
                if r.fill.to_array()[3] > 0 {
                    snap.rects.push(RectI {
                        x: r.rect.min.x,
                        y: r.rect.min.y,
                        w: r.rect.width(),
                        h: r.rect.height(),
                        fill: r.fill.to_array(),
                        brush: r.brush.is_some(),
                    });
                }
            }
            egui::Shape::Text(t) => {
                let size = t.galley.size();
                snap.texts.push(Text {
                    s: t.galley.text().to_owned(),
                    x: t.pos.x,
                    y: t.pos.y,
                    w: size.x,
                    h: size.y,
                });
            }
            _ => {}
        }
    }

    /// 中文字体是量中文界面的前提。没有字体就量不准（豆腐块的宽度不一样），
    /// 所以这种情况**直接报错**，不许"跳过 = 通过"（那正是报告里说的假安全网）。
    fn require_cjk_font() {
        const CANDIDATES: [&str; 2] = [
            "C:\\Windows\\Fonts\\msyh.ttc",
            "C:\\Windows\\Fonts\\simhei.ttf",
        ];
        assert!(
            CANDIDATES.iter().any(|p| std::path::Path::new(p).exists()),
            "布局测试需要系统中文字体（{}），否则量出来的中文宽度不可信",
            CANDIDATES.join(" / ")
        );
    }

    /// 跑一帧真实布局（浅色主题 + 真实中文字体，与正式运行同一套 `ui()`）。
    ///
    /// 视口故意给得很高（1500）：滚动区一旦被截断，量到的"总高"就只是可视高度。
    pub fn probe(cfg: Config, w: f32, h: f32, prepare: impl FnOnce(&Shared)) -> Snapshot {
        probe_tab(cfg, w, h, prepare, Tab::Service)
    }

    /// 同 `probe`，但可以指定停在哪个页签（页签内容不同，各自都要量）。
    pub fn probe_tab(
        cfg: Config,
        w: f32,
        h: f32,
        prepare: impl FnOnce(&Shared),
        tab: Tab,
    ) -> Snapshot {
        probe_with(cfg, w, h, prepare, tab, |_| {})
    }

    /// 同 `probe_tab`，另外允许在渲染前直接动界面实例本身
    /// （例如塞一台名字特别长的麦克风，量"名字长了会不会把这一行撑破"）。
    pub fn probe_with(
        cfg: Config,
        w: f32,
        h: f32,
        prepare: impl FnOnce(&Shared),
        tab: Tab,
        tune: impl FnOnce(&mut SettingsApp),
    ) -> Snapshot {
        probe_with_theme(cfg, w, h, false, prepare, tab, tune)
    }

    pub fn probe_with_theme(
        cfg: Config,
        w: f32,
        h: f32,
        dark: bool,
        prepare: impl FnOnce(&Shared),
        tab: Tab,
        tune: impl FnOnce(&mut SettingsApp),
    ) -> Snapshot {
        require_cjk_font();
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(if dark {
            egui::ThemePreference::Dark
        } else {
            egui::ThemePreference::Light
        });
        let mut app = super::test_util::app(cfg, prepare);
        app.tab = tab;
        tune(&mut app);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| app.ui(ui));
        let mut snap = Snapshot {
            w,
            h,
            texts: Vec::new(),
            rects: Vec::new(),
        };
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut snap);
        }
        snap
    }

    /// 有凭据、有结果时的样子（配置齐全的日常状态）
    fn full_cfg() -> Config {
        let mut cfg = Config::default();
        cfg.qwen.api_key = "sk-test".into();
        cfg
    }

    /// 验收线 1：**「最近识别」已彻底删除**，底部平时只有按钮行；
    /// 有提示时才出现一条极窄状态行，且仍钉在底部、贴边不被裁掉。
    #[test]
    fn recent_strip_is_gone_and_status_line_only_shows_when_needed() {
        // 平时：没有「最近识别」标签，也没有占位提示文字
        let snap = probe(Config::default(), 580.0, 1500.0, |_| {});
        for gone in ["最近识别", "还没有记录"] {
            assert!(
                !snap.texts.iter().any(|t| t.s.contains(gone)),
                "「{gone}」属于已删除的最近识别，不该再出现"
            );
        }
        // 按钮行仍然钉在窗口底部
        let btn_y = snap.text_y("测试识别").expect("底部要有按钮行");
        assert!(
            btn_y >= snap.h - BOTTOM_RESERVED,
            "按钮行应钉在底部：y={btn_y}，底部区从 {} 起",
            snap.h - BOTTOM_RESERVED
        );

        // 有提示时：出现极窄状态行，位于按钮行上方
        let snap = probe(full_cfg(), 580.0, 1500.0, |shared| {
            shared.update(|s| s.notice = Some("已复制到剪贴板，按 Ctrl+V 粘贴".into()));
        });
        let notice_y = snap
            .texts
            .iter()
            .find(|t| t.s.contains("已复制到剪贴板"))
            .map(|t| t.y)
            .expect("有提示时必须显示极窄状态行");
        assert!(
            notice_y >= snap.h - BOTTOM_RESERVED,
            "状态行要在底部固定区里：y={notice_y}"
        );
        let btn_y2 = snap.text_y("测试识别").expect("底部要有按钮行");
        assert!(
            notice_y < btn_y2,
            "状态行应在按钮行上方：状态行 y={notice_y}，按钮行 y={btn_y2}"
        );
        // 状态行出现 / 消失时按钮行都必须贴住窗口底，不能被挤下去溢出窗口
        assert!(
            (btn_y2 - btn_y).abs() < 2.0,
            "状态行出现后按钮行位置变了：平时 y={btn_y}，有状态行 y={btn_y2}"
        );
        assert!(
            btn_y2 <= snap.h - 30.0,
            "按钮行被状态行挤出了窗口底：y={btn_y2}"
        );
    }

    /// 任何一页、任何窗口宽度下，面板都不许被内容撑宽。
    ///
    /// 抓的是一类很容易复发的毛病：某一行里塞了一段很长的说明文字，布局被它顶宽 ——
    /// 卡片跟着变宽，右对齐的东西（版本号、状态胶囊）就被推出窗外。
    /// 实测复现过一次：把「剪贴板粘贴兜底」的说明从 27 字加长到 43 字，
    /// 面板就从 580 变成 613，底部版本号右沿跑到 589（窗口只有 580）。
    #[test]
    fn content_never_widens_the_panel_beyond_the_window() {
        for (w, h) in [(580.0, 1500.0), (520.0, 560.0)] {
            for tab in Tab::ALL {
                let snap = probe_tab(Config::default(), w, h, |_| {}, tab);
                let widest = snap.rects.iter().map(|r| r.w).fold(0.0f32, f32::max);
                assert!(
                    widest <= w + 0.5,
                    "{w}×{h} 的 {tab:?} 页里有 {widest:.1} 宽的控件，把面板撑宽了（窗口只有 {w}）"
                );
            }
        }
    }

    /// WebDAV 云端同步设置区放在「设备互联」页里：必填控件/开关/状态项齐全，
    /// 580 与最窄 520 窗口下都不能把面板撑宽，内容高度在预算内。
    #[test]
    fn webdav_section_lives_in_p2p_page_with_required_controls() {
        let mut cfg = Config::default();
        cfg.webdav.enabled = true;
        cfg.webdav.server_url =
            "https://dav.jianguoyun.com/dav/very/long/path/with/many/words".into();
        cfg.webdav.username = "alice@example.com".into();
        cfg.webdav.remote_path = "xime-clipboard-folder".into();
        cfg.webdav.password = "secret-password".into();
        cfg.webdav.image_max_mb = 20;
        cfg.webdav.pull_interval_seconds = 3;
        // 高度给足，保证 WebDAV 卡片整块都在可见区域内被绘制出来（页面本身可滚动）
        for w in [580.0, 520.0] {
            let snap = probe_tab(cfg.clone(), w, 2600.0, |_| {}, Tab::P2P);
            let left_label = snap
                .texts
                .iter()
                .find(|t| t.s == "图片上限")
                .expect("应绘制「图片上限」标签");
            let right_label = snap
                .texts
                .iter()
                .find(|t| t.s == "拉取间隔")
                .expect("应绘制「拉取间隔」标签");
            // 同一行、左图片上限右拉取间隔
            assert!(
                (left_label.y - right_label.y).abs() <= 1.0,
                "{w} 宽时两个标签不在同一行：{} vs {}",
                left_label.y,
                right_label.y
            );
            assert!(
                right_label.x > left_label.x + 100.0,
                "{w} 宽时「拉取间隔」应在右侧一列：{} vs {}",
                left_label.x,
                right_label.x
            );
            // 两个控件（下拉框与数字输入框）都是输入框底色、等宽等高、水平对齐
            let field_fill = Palette::of(false).field.to_array();
            let controls: Vec<&RectI> = snap
                .rects
                .iter()
                .filter(|r| {
                    r.fill == field_fill
                        && (r.y - left_label.y).abs() <= 20.0
                        && (28.0..=34.0).contains(&r.h)
                })
                .collect();
            assert_eq!(
                controls.len(),
                2,
                "{w} 宽时应恰好有下拉框与数字输入框两个控件：{controls:?}"
            );
            assert!(
                (controls[0].w - controls[1].w).abs() <= 0.75,
                "{w} 宽时两个控件应等宽对称：{:?}",
                controls
            );
            assert!(
                (controls[0].h - controls[1].h).abs() <= 1.0,
                "{w} 宽时两个控件应等高：{:?}",
                controls
            );
            assert!(
                (controls[0].y - controls[1].y).abs() <= 1.0,
                "{w} 宽时两个控件应水平对齐：{:?}",
                controls
            );
            assert!(controls[0].x < controls[1].x);
            // 两个控件里的文字（20 MB / 3 秒）也在同一水平线上，且左对齐进各自输入框
            let left_value = snap
                .texts
                .iter()
                .find(|t| t.s == "20 MB")
                .expect("应绘制当前图片上限 20 MB");
            let right_value = snap
                .texts
                .iter()
                .find(|t| t.s == "3")
                .expect("应绘制当前拉取间隔 3");
            let right_unit = snap
                .texts
                .iter()
                .find(|t| t.s == " 秒")
                .expect("应绘制拉取间隔单位 秒");
            assert!(
                (left_value.y - right_value.y).abs() <= 1.0,
                "{w} 宽时两个控件文字不在同一高度：{} vs {}",
                left_value.y,
                right_value.y
            );
            assert!(
                right_value.x > controls[1].x && right_value.x < controls[1].x + 24.0,
                "{w} 宽时数字应左对齐在输入框内侧：text_x={} ctrl_x={}",
                right_value.x,
                controls[1].x
            );
            assert!(right_unit.x > right_value.x);
            for label in [
                "WebDAV 云端同步（不同网络）",
                "启用 WebDAV 同步",
                "自动双向同步",
                "文字同步",
                "图片同步",
                "图片上限",
                "拉取间隔",
                "WebDAV 服务器",
                "服务器",
                "用户名",
                "密码",
                "远程目录",
                "测试连接",
                "立即同步",
                "立即备份",
                "恢复备份",
                "保存配置",
                "同步状态",
                "连接状态：",
                "最近同步时间：",
                "最近同步结果：",
                "最近同步内容：",
            ] {
                assert!(
                    snap.text_y(label).is_some(),
                    "{w} 宽的设备互联页缺少 WebDAV 控件「{label}」"
                );
            }
            // 操作按钮分成两行、各自等宽铺满内容框：
            // 第一行 测试连接 / 立即同步；第二行 立即备份 / 恢复备份 / 保存配置。
            let p = Palette::of(false);
            let card = snap
                .rects
                .iter()
                .find(|r| {
                    r.fill == p.card.to_array()
                        && r.w > 400.0
                        && r.w < 560.0
                        && r.h > 200.0
                        && left_label.y > r.y
                        && right_label.y < r.y + r.h
                })
                .expect("应找到 WebDAV 卡片");
            let content_left = card.x + 18.0;
            let content_right = card.x + card.w - 18.0;
            let button_of = |label: &str| -> &RectI {
                let t = snap
                    .texts
                    .iter()
                    .find(|t| t.s == label)
                    .unwrap_or_else(|| panic!("缺少按钮「{label}」"));
                let cx = t.x + t.w / 2.0;
                let cy = t.y + t.h / 2.0;
                snap.rects
                    .iter()
                    .filter(|r| {
                        (28.0..=36.0).contains(&r.h)
                            && r.w > 60.0
                            && cx >= r.x
                            && cx <= r.x + r.w
                            && cy >= r.y
                            && cy <= r.y + r.h
                    })
                    .max_by(|a, b| a.w.partial_cmp(&b.w).unwrap())
                    .unwrap_or_else(|| panic!("找不到包住按钮「{label}」的控件框"))
            };
            let b_test = button_of("测试连接");
            let b_sync = button_of("立即同步");
            let b_backup = button_of("立即备份");
            let b_restore = button_of("恢复备份");
            let b_save = button_of("保存配置");
            assert!(
                (b_test.w - b_sync.w).abs() <= 1.0,
                "{w} 宽时第一行两颗按钮应等宽：{} vs {}",
                b_test.w,
                b_sync.w
            );
            assert!(
                (b_test.y - b_sync.y).abs() <= 1.0,
                "{w} 宽时测试连接与立即同步应在同一行"
            );
            assert!(
                (b_test.x - content_left).abs() <= 1.5,
                "{w} 宽时第一颗按钮左边缘 {:.1} 没贴齐卡片内容区左边 {:.1}",
                b_test.x,
                content_left
            );
            assert!(
                ((b_sync.x + b_sync.w) - content_right).abs() <= 1.5,
                "{w} 宽时第一行最后一颗按钮右边缘 {:.1} 没贴齐卡片内容区右边 {:.1}",
                b_sync.x + b_sync.w,
                content_right
            );
            let row2 = [b_backup, b_restore, b_save];
            assert!(
                row2.iter().all(|b| (b.w - row2[0].w).abs() <= 1.0),
                "{w} 宽时第二行三颗按钮应等宽：{:?}",
                row2.iter().map(|b| b.w).collect::<Vec<_>>()
            );
            assert!(
                row2.iter().all(|b| (b.y - row2[0].y).abs() <= 1.0),
                "{w} 宽时立即备份、恢复备份、保存配置应在同一行"
            );
            assert!(
                (b_backup.x - content_left).abs() <= 1.5,
                "{w} 宽时第二行第一颗按钮左边缘 {:.1} 没贴齐卡片内容区左边 {:.1}",
                b_backup.x,
                content_left
            );
            assert!(
                ((b_save.x + b_save.w) - content_right).abs() <= 1.5,
                "{w} 宽时保存配置右边缘 {:.1} 没贴齐卡片内容区右边 {:.1}",
                b_save.x + b_save.w,
                content_right
            );
            assert!(
                b_backup.x < b_restore.x && b_restore.x < b_save.x,
                "{w} 宽时立即备份、恢复备份必须依次排在保存配置左边"
            );
            assert!(
                b_backup.y > b_test.y + 10.0,
                "{w} 宽时备份按钮行应在同步按钮行下方"
            );
            let widest = snap.rects.iter().map(|r| r.w).fold(0.0f32, f32::max);
            assert!(
                widest <= w + 0.5,
                "{w} 宽的 WebDAV 设置把面板撑宽了：{widest}"
            );
        }
    }

    /// 云端备份/恢复必须要求先保存改动，没填 WebDAV 地址时明确提示；
    /// 恢复确认框展示备份摘要（历史条数、是否含 API Key 等），确认前不动本机数据。
    #[test]
    fn cloud_backup_and_restore_guards_and_confirm_dialog() {
        // 1) 有未保存改动：立即备份 / 恢复备份都要拦住并提示先保存
        let mut app = test_util::app(Config::default(), |_| {});
        app.edit.qwen.api_key = "sk-还没保存".into();
        app.start_cloud_backup();
        assert!(
            app.status
                .as_ref()
                .is_some_and(|s| !s.ok && s.text.contains("保存")),
            "未保存时立即备份应被拦住并提示先保存"
        );
        app.status = None;
        app.start_cloud_restore();
        assert!(
            app.status
                .as_ref()
                .is_some_and(|s| !s.ok && s.text.contains("保存")),
            "未保存时恢复备份应被拦住并提示先保存"
        );
        assert!(
            app.webdav_sync.snapshot().cloud_op.is_none(),
            "被拦住时不能发起后台操作"
        );

        // 2) 没有未保存改动但没填服务器地址：提示先填地址并保存
        let mut app = test_util::app(Config::default(), |_| {});
        app.start_cloud_backup();
        assert!(
            app.status
                .as_ref()
                .is_some_and(|s| !s.ok && s.text.contains("WebDAV 服务器地址")),
            "没填服务器地址要明确提示"
        );
        app.status = None;
        app.start_cloud_restore();
        assert!(
            app.status
                .as_ref()
                .is_some_and(|s| !s.ok && s.text.contains("WebDAV 服务器地址")),
            "恢复备份同样要求先填服务器地址"
        );
        assert!(app.webdav_sync.snapshot().cloud_op.is_none());

        // 3) 恢复确认框：展示备份摘要与覆盖提醒。
        // 弹窗（Area）第一帧不知道自身尺寸、第二帧才按实际尺寸定位绘制，所以跑两帧。
        let mut cfg = Config::default();
        cfg.qwen.api_key = "sk-test".into();
        let history = vec![crate::history::Entry {
            at: "2026-12-24 12:00:00".into(),
            ms: 800,
            text: "备份里的历史".into(),
        }];
        let perf = serde_json::json!({"version": crate::perf::PERF_FILE_VERSION});
        let bytes = backup::build_full_backup(&cfg, &history, perf).unwrap();
        let preview = backup::parse_full_backup(&bytes).unwrap();
        require_cjk_font();
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let mut modal_app = test_util::app(Config::default(), |_| {});
        modal_app.tab = Tab::P2P;
        modal_app.cloud_restore_preview = Some(preview.clone());
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(580.0, 1500.0))),
            ..Default::default()
        };
        let _ = ctx.run_ui(input(), |ui| modal_app.ui(ui));
        let output = ctx.run_ui(input(), |ui| modal_app.ui(ui));
        let mut snap = Snapshot {
            w: 580.0,
            h: 1500.0,
            texts: Vec::new(),
            rects: Vec::new(),
        };
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut snap);
        }
        for text in ["从云端恢复备份？", "恢复并生效", "取消"] {
            assert!(
                snap.text_y(text).is_some(),
                "恢复确认框缺少「{text}」；当前文字：{:?}",
                snap.texts.iter().map(|t| t.s.as_str()).collect::<Vec<_>>()
            );
        }
        assert!(
            snap.texts.iter().any(|t| t.s == "历史记录")
                && snap.texts.iter().any(|t| t.s.contains("1 条")),
            "确认框要展示备份里的历史记录条数"
        );
        assert!(
            snap.texts.iter().any(|t| t.s.contains("含 API Key")),
            "确认框要提醒备份里含 API Key"
        );

        // 4) 窗口收起时清掉待确认的备份预览
        let mut app = test_util::app(Config::default(), |_| {});
        app.cloud_restore_preview = Some(preview);
        app.dismiss_transient_dialogs();
        assert!(
            app.cloud_restore_preview.is_none(),
            "收起窗口要清掉旧的恢复确认框"
        );
    }

    /// 第二步版面：四页都要有对应的卡片标题，且按「卡片标题 → 卡片内容」从上往下排；
    /// 页签文字必须显示为「系统设置」。
    #[test]
    fn pages_are_split_into_titled_cards() {
        let service = probe_tab(Config::default(), 580.0, 1500.0, |_| {}, Tab::Service);
        for (above, below) in [("语音服务", "服务商"), ("个人词典（即时热词）", "历史记录")]
        {
            let a = service
                .text_y(above)
                .unwrap_or_else(|| panic!("语音服务页缺少卡片标题「{above}」"));
            let b = service
                .text_y(below)
                .unwrap_or_else(|| panic!("语音服务页缺少「{below}」"));
            assert!(a < b, "「{above}」应排在「{below}」上面（{a} vs {b}）");
        }
        let options = probe_tab(Config::default(), 580.0, 1500.0, |_| {}, Tab::Options);
        let common = options
            .text_y("通用识别")
            .expect("识别选项页缺少「通用识别」");
        let qwen = options
            .text_y("千问专属设置")
            .expect("千问应显示专属设置卡片标题");
        let backup = options
            .text_y("配置备份")
            .expect("识别选项页缺少「配置备份」");
        assert!(common < qwen && qwen < backup, "识别选项三张卡片要按顺序排");
        let general = probe_tab(Config::default(), 580.0, 1500.0, |_| {}, Tab::General);
        let overlay = general.text_y("录音悬浮条").expect("缺少悬浮条卡片");
        let devices = general
            .text_y("快捷键与设备")
            .expect("缺少快捷键与设备卡片");
        let startup = general.text_y("启动与外观").expect("缺少启动与外观卡片");
        assert!(
            overlay < devices && devices < startup,
            "系统设置三张卡片要按顺序排"
        );
        let p2p = probe_tab(Config::default(), 580.0, 1500.0, |_| {}, Tab::P2P);
        let lan = p2p
            .text_y("局域网设备互联")
            .expect("设备互联页缺少局域网卡片标题");
        let dav = p2p
            .text_y("WebDAV 云端同步（不同网络）")
            .expect("设备互联页缺少 WebDAV 卡片标题");
        assert!(lan < dav, "局域网卡片要排在 WebDAV 卡片上面");
    }

    /// 第二步把默认窗口加宽到 640（见 `main.rs::window_geometry`）：
    /// 640 宽下四页都不能有文字溢出，内容高度也不能超预算。
    #[test]
    fn wider_default_window_stays_inside_budget() {
        for tab in Tab::ALL {
            let snap = probe_tab(Config::default(), 640.0, 1500.0, |_| {}, tab);
            let h = snap.content_height();
            let budget = match tab {
                Tab::General => GENERAL_MAX_H,
                Tab::Options => OPTIONS_MAX_H,
                Tab::P2P => P2P_MAX_H,
                Tab::Perf => PERF_MAX_H,
                Tab::Plugins => PLUGINS_MAX_H,
                Tab::Service => 700.0,
            };
            assert!(
                h <= budget,
                "640 宽 {tab:?} 页内容总高 {h}px，超了预算（{budget}px）"
            );
            for t in &snap.texts {
                assert!(
                    t.x + t.w <= snap.w - 4.0,
                    "640 宽 {tab:?} 页有文字超出窗口：{:?} x={:.1} w={:.1}",
                    t.s,
                    t.x,
                    t.w
                );
            }
            let widest = snap.rects.iter().map(|r| r.w).fold(0.0f32, f32::max);
            assert!(
                widest <= 640.5,
                "640 宽 {tab:?} 页有 {widest:.1} 宽的控件把面板撑出窗口"
            );
        }
    }

    /// 验收线 2：每个页签内容高度在合理预算内（窗口可滚动），
    /// 并且每页拆成带标题的独立卡片：语音服务 3 / 识别选项 3 / 系统设置 3 / 设备互联 2。
    #[test]
    fn content_is_compact() {
        for tab in Tab::ALL {
            let snap = probe_tab(Config::default(), 580.0, 1500.0, |_| {}, tab);
            let h = snap.content_height();
            let budget = if tab == Tab::General {
                GENERAL_MAX_H
            } else if tab == Tab::Options {
                OPTIONS_MAX_H
            } else if tab == Tab::P2P {
                P2P_MAX_H
            } else if tab == Tab::Perf {
                PERF_MAX_H
            } else if tab == Tab::Plugins {
                PLUGINS_MAX_H
            } else {
                700.0
            };
            assert!(
                h <= budget,
                "{:?} 页内容总高 {h}px，超了（预算 {budget}px）",
                tab
            );
            // 每页按功能分组拆卡——语音服务/识别选项/系统设置各 3 张，设备互联 2 张，性能统计 4 张
            let expected_cards = match tab {
                Tab::P2P => 2,
                Tab::Perf => 4,
                Tab::Plugins => 2,
                _ => 3,
            };
            assert_eq!(
                snap.card_count([255, 255, 255, 255]),
                expected_cards,
                "{:?} 页内容卡数量不对",
                tab
            );
        }
    }

    /// 通用页只放三家共用的应用设置：不再出现任何模型专属项，也不许撑宽/撑高。
    /// 三家都要量，避免只测默认千问时装了专属行却漏检。
    #[test]
    fn general_page_fits_for_every_provider() {
        for provider in Provider::ALL {
            let cfg = Config {
                provider,
                ..Config::default()
            };
            let snap = probe_tab(cfg, 580.0, 1500.0, |_| {}, Tab::General);
            let h = snap.content_height();
            assert!(
                h <= GENERAL_MAX_H,
                "{provider:?} 的通用页内容总高 {h}px，超了预算（{GENERAL_MAX_H}px）"
            );
            let widest = snap.rects.iter().map(|r| r.w).fold(0.0f32, f32::max);
            assert!(
                widest <= 580.5,
                "{provider:?} 的通用页有 {widest:.1} 宽的控件，把面板撑出窗口了"
            );
            for exclusive in [
                "数字转书面格式",
                "首字加速",
                "输出繁体",
                "停顿断句",
                "拾音模式",
                "保留方言说法",
                "上下文提示词",
                "敏感词",
                "延迟档位",
            ] {
                assert!(
                    snap.text_y(exclusive).is_none(),
                    "{provider:?} 的「{exclusive}」是模型专属项，不应再留在通用页"
                );
            }
        }
    }

    /// 「识别选项」页放当前服务商专属设置：豆包有延迟/数字/繁体/首字加速等，
    /// 千问有拾音/方言/上下文等，互不串台；三家都保留共用识别开关与「热词增强」。
    /// 页面可滚动，高度在 OPTIONS_MAX_H 内且不撑宽。
    #[test]
    fn options_page_fits_for_every_provider() {
        let qwen = probe_tab(Config::default(), 580.0, 1500.0, |_| {}, Tab::Options);
        for label in [
            "停顿断句",
            "拾音模式",
            "保留方言说法",
            "敏感词",
            "上下文提示词",
        ] {
            assert!(
                qwen.text_y(label).is_some(),
                "千问识别选项页缺少专属项「{label}」"
            );
        }
        for label in ["延迟档位", "数字转书面格式", "首字加速", "输出繁体"] {
            assert!(
                qwen.text_y(label).is_none(),
                "千问识别选项页不应出现豆包专属项「{label}」"
            );
        }

        let doubao = probe_tab(
            Config {
                provider: Provider::Doubao,
                ..Config::default()
            },
            580.0,
            1500.0,
            |_| {},
            Tab::Options,
        );
        for label in [
            "延迟档位",
            "数字转书面格式",
            "停顿断句",
            "输出繁体",
            "首字加速",
            "敏感词",
        ] {
            assert!(
                doubao.text_y(label).is_some(),
                "豆包识别选项页缺少专属项「{label}」"
            );
        }
        for label in ["拾音模式", "保留方言说法", "上下文提示词"] {
            assert!(
                doubao.text_y(label).is_none(),
                "豆包识别选项页不应出现千问专属项「{label}」"
            );
        }

        let tencent = probe_tab(
            Config {
                provider: Provider::Tencent,
                ..Config::default()
            },
            580.0,
            1500.0,
            |_| {},
            Tab::Options,
        );
        assert!(
            tencent
                .texts
                .iter()
                .any(|t| t.s.contains("当前没有专属可调设置")),
            "腾讯识别选项页应说明模型自动处理、没有专属可调设置"
        );

        for provider in Provider::ALL {
            let cfg = Config {
                provider,
                ..Config::default()
            };
            let snap = probe_tab(cfg.clone(), 580.0, 1500.0, |_| {}, Tab::Options);
            let h = snap.content_height();
            assert!(
                h <= OPTIONS_MAX_H,
                "{provider:?} 的识别选项页内容总高 {h}px，超了预算（{OPTIONS_MAX_H}px）"
            );
            assert!(
                snap.text_y("热词增强").is_some(),
                "{provider:?} 的识别选项页必须有「热词增强」开关"
            );
            assert!(
                snap.text_y("导出配置").is_some() && snap.text_y("导入配置").is_some(),
                "{provider:?} 的识别选项页必须有「导出配置」「导入配置」按钮"
            );
            assert!(
                !snap.texts.iter().any(|t| t.s.contains("未提供热词参数")),
                "{provider:?} 已支持热词，不能还显示旧的禁用说明"
            );
            assert!(
                snap.text_y("剪贴板粘贴兜底").is_none(),
                "剪贴板粘贴兜底已删除，只保留结果总留一份"
            );
            assert!(
                snap.text_y("结果总留一份到剪贴板").is_some(),
                "识别选项页要保留「结果总留一份到剪贴板」"
            );
        }
    }

    /// 模型专属设置已从「通用」搬到「识别选项」各自的服务商区块：豆包专属归豆包、
    /// 千问专属归千问；悬浮条页签已并入「通用」；新增独立的「设备互联」页。
    #[test]
    fn provider_specific_settings_live_in_options_page_not_general() {
        assert_eq!(
            Tab::ALL.len(),
            6,
            "页签应为语音服务/识别选项/设备互联/性能统计/插件管理/系统设置六个"
        );
        assert_eq!(
            Tab::ALL.map(|t| t.label()),
            [
                "语音服务",
                "识别选项",
                "设备互联",
                "性能统计",
                "插件管理",
                "系统设置"
            ],
            "「系统设置」必须排在最右边（第六个），插件管理排在系统设置左侧"
        );
        assert_eq!(
            Tab::General.label(),
            "系统设置",
            "页签已按主人要求改为「系统设置」"
        );
        assert!(
            Tab::ALL.contains(&Tab::Perf),
            "性能统计必须是独立页签（v1.9.0）"
        );
        assert!(Tab::ALL.contains(&Tab::P2P), "设备互联必须是独立页签");
        assert_eq!(
            Tab::Plugins.label(),
            "插件管理",
            "插件管理页必须是独立页签（v1.10.0）"
        );
        assert!(
            !Tab::ALL
                .iter()
                .any(|t| t.label() == "高级" || t.label() == "悬浮条"),
            "不应重新出现「高级」或独立的「悬浮条」页签"
        );
        let general_qwen = probe_tab(Config::default(), 580.0, 1500.0, |_| {}, Tab::General);
        assert!(
            general_qwen.text_y("快捷键").is_some(),
            "通用页仍保留共用设置"
        );
        let options_qwen = probe_tab(Config::default(), 580.0, 1500.0, |_| {}, Tab::Options);
        for label in ["上下文提示词", "保留方言说法", "拾音模式"] {
            assert!(
                general_qwen.text_y(label).is_none(),
                "千问专属「{label}」不应留在通用页"
            );
            assert!(
                options_qwen.text_y(label).is_some(),
                "千问专属「{label}」应在识别选项页"
            );
        }
        let general_doubao = probe_tab(
            Config {
                provider: Provider::Doubao,
                ..Config::default()
            },
            580.0,
            1500.0,
            |_| {},
            Tab::General,
        );
        let options_doubao = probe_tab(
            Config {
                provider: Provider::Doubao,
                ..Config::default()
            },
            580.0,
            1500.0,
            |_| {},
            Tab::Options,
        );
        for label in ["首字加速", "数字转书面格式"] {
            assert!(
                general_doubao.text_y(label).is_none(),
                "豆包专属「{label}」不应留在通用页"
            );
            assert!(
                options_doubao.text_y(label).is_some(),
                "豆包专属「{label}」应在识别选项页"
            );
        }
    }

    /// 语音服务页的服务商是下拉栏：当前显示选中服务商的名字，下方跟着对应凭据。
    #[test]
    fn service_page_shows_provider_dropdown_and_switches_credentials() {
        let snap = probe_tab(Config::default(), 580.0, 1500.0, |_| {}, Tab::Service);
        assert!(snap.text_y("服务商").is_some(), "要有「服务商」标签");
        assert!(
            snap.texts.iter().any(|t| t.s == "千问（阿里云百炼）"),
            "下拉栏要显示当前选中的服务商"
        );

        let doubao = Config {
            provider: Provider::Doubao,
            ..Config::default()
        };
        let snap = probe_tab(doubao, 580.0, 1500.0, |_| {}, Tab::Service);
        assert!(
            snap.texts.iter().any(|t| t.s == "豆包（火山引擎）"),
            "切到豆包后下拉栏要显示豆包"
        );
        assert!(
            snap.text_y("API Key").is_some(),
            "豆包要显示 API Key 输入框"
        );
        assert!(
            snap.text_y("资源 ID").is_none(),
            "新版实时接口只需要 API Key，不再展示旧资源 ID 输入框"
        );
        assert!(
            snap.text_y("接口地址").is_none(),
            "豆包不该显示千问/腾讯的接口地址"
        );
    }

    /// 主需求：豆包在「识别选项」页显示延迟档位下拉，默认 high，三档齐全；
    /// 其他服务商不显示；旧「高精度模式」开关已移除（它不是 delay）。
    #[test]
    fn doubao_delay_dropdown_is_in_options_page_with_high_default() {
        let doubao = Config {
            provider: Provider::Doubao,
            ..Config::default()
        };
        let snap = probe_tab(doubao, 580.0, 1500.0, |_| {}, Tab::Options);
        assert!(
            snap.text_y("延迟档位").is_some(),
            "识别选项页缺少豆包「延迟档位」下拉栏"
        );
        assert!(
            snap.texts
                .iter()
                .any(|t| t.s == "高准确（默认，延迟相对较高）"),
            "默认档位必须显示高准确 high，实际文字：{:?}",
            snap.texts.iter().map(|t| t.s.as_str()).collect::<Vec<_>>()
        );
        // 三档选项文字必须和官方含义对应
        assert_eq!(
            doubao_delay_label(DoubaoDelay::Low),
            "低延迟（准确率相对较低）"
        );
        assert_eq!(
            doubao_delay_label(DoubaoDelay::Medium),
            "均衡（兼顾延迟与准确率）"
        );
        assert_eq!(
            doubao_delay_label(DoubaoDelay::High),
            "高准确（默认，延迟相对较高）"
        );

        let general = probe_tab(
            Config {
                provider: Provider::Doubao,
                ..Config::default()
            },
            580.0,
            1500.0,
            |_| {},
            Tab::General,
        );
        assert!(
            general.text_y("高精度模式").is_none(),
            "旧「高精度模式」开关已被延迟档位取代，不能继续出现"
        );

        for provider in [Provider::Qwen, Provider::Tencent] {
            let cfg = Config {
                provider,
                ..Config::default()
            };
            let snap = probe_tab(cfg, 580.0, 1500.0, |_| {}, Tab::Options);
            assert!(
                snap.text_y("延迟档位").is_none(),
                "{provider:?} 没有豆包的 delay 参数，不应显示该下拉栏"
            );
        }
    }

    /// 悬浮条设置已并入「通用」页顶部：要有全部控制项，并且排在原系统设置（快捷键等）上面。
    #[test]
    fn general_page_exposes_overlay_controls_at_top() {
        let snap = probe_tab(Config::default(), 580.0, 1500.0, |_| {}, Tab::General);
        for text in [
            "录音悬浮条",
            "悬浮条大小",
            "小",
            "中",
            "大",
            "固定悬浮条位置",
            "悬浮条位置",
            "恢复默认位置",
        ] {
            assert!(
                snap.text_y(text).is_some(),
                "通用页缺少原悬浮条设置「{text}」"
            );
        }
        assert!(
            snap.texts.iter().any(|t| t.s.contains("Esc")),
            "悬浮条设置要说明 Esc 可以取消本次输入"
        );
        let hotkey_y = snap.text_y("快捷键").expect("通用页的快捷键设置");
        for overlay_label in ["录音悬浮条", "悬浮条大小", "恢复默认位置"] {
            let y = snap
                .text_y(overlay_label)
                .unwrap_or_else(|| panic!("缺少原悬浮条设置「{overlay_label}」"));
            assert!(
                y < hotkey_y,
                "原悬浮条设置「{overlay_label}」应在通用页最上面（y={y}，快捷键 y={hotkey_y}）"
            );
        }
    }

    /// 敏感词标签输入框（现位于识别选项页的模型专属区）：已有词以独立标签显示、不撑破窗口。
    #[test]
    fn sensitive_words_render_as_chips_in_options_page() {
        let mut cfg = full_cfg();
        cfg.options.sensitive_words = "密码,身份证,银行卡".into();
        let snap = probe_tab(cfg, 580.0, 1500.0, |_| {}, Tab::Options);
        assert!(snap.text_y("敏感词").is_some(), "敏感词设置项还在");
        for w in ["密码", "身份证", "银行卡"] {
            assert!(snap.texts.iter().any(|t| t.s == w), "标签「{w}」没显示出来");
        }
        assert!(
            snap.texts.iter().filter(|t| t.s == "×").count() >= 3,
            "每个标签都要有删除按钮 ×"
        );
        let widest = snap.rects.iter().map(|r| r.w).fold(0.0f32, f32::max);
        assert!(widest <= 580.5, "标签输入框把面板撑宽了：{widest}");
    }

    /// 通用页要有「麦克风」选择（需求：设置 → 通用里能选录音用哪台麦克风）。
    ///
    /// 为什么用布局快照守着它：这一行是加在「通用」页里，而该页的高度预算本来
    /// 就紧（`content_is_compact` 卡在 600px）；同时下拉栏的当前值必须**一眼看见**
    /// ——"跟随系统默认"和"用某一台具体设备"长得一样的话，主人根本不知道自己
    /// 现在在用哪个麦克风，也就没法判断该不该改。
    #[test]
    fn general_page_has_a_microphone_picker() {
        let snap = probe_tab(full_cfg(), 580.0, 1500.0, |_| {}, Tab::General);
        assert!(
            snap.text_y("麦克风").is_some(),
            "通用页没有「麦克风」这一行（主人要求加的位置就是这里）"
        );
        assert!(
            snap.text_y("系统默认").is_some(),
            "没选过时必须显示成「系统默认」，不能是空的或换成别的字样"
        );
        assert!(
            snap.text_y("刷新").is_some(),
            "插上/拔掉麦克风后要能自己刷新列表，不必重启程序"
        );
        assert!(
            snap.text_y("Ctrl").is_some() && snap.text_y("Win").is_some(),
            "快捷键要拆成一颗颗键帽显示（默认 Ctrl + Win）"
        );
    }

    /// 通用页要有提示音开关和音量滑块（0~200%），说明写清开始「咚」、结束「叮」。
    #[test]
    fn general_page_has_sound_toggle_and_volume_slider() {
        let snap = probe_tab(Config::default(), 580.0, 1500.0, |_| {}, Tab::General);
        assert!(snap.text_y("提示音").is_some(), "通用页要有提示音开关");
        assert!(
            snap.text_y("提示音音量").is_some(),
            "通用页要有提示音音量滑块"
        );
        assert!(
            snap.texts
                .iter()
                .any(|t| t.s.contains("咚") && t.s.contains("叮")),
            "说明要写清楚开始「咚」、结束「叮」"
        );
        assert!(
            snap.texts
                .iter()
                .any(|t| t.s.contains("0%") && t.s.contains("200%")),
            "音量说明要写清 0%～200% 的范围"
        );
        // 音量数值现在由固定宽度的整段文字显示（不再用 egui 自带数值框）
        assert!(
            snap.texts.iter().any(|t| t.s == "100%"),
            "默认音量 100% 要显示在滑块旁边，实际文字：{:?}",
            snap.texts.iter().map(|t| &t.s).collect::<Vec<_>>()
        );
    }

    /// 选中的麦克风被拔掉之后：通用页照样一屏放得下，而且**提醒必须看得见**。
    ///
    /// 这是这个功能最容易糊弄过去的一档：设备不在了的时候，界面既要照常说清
    /// "录音会退回系统默认设备"，又不能把这一页顶出高度预算（见 `content_is_compact`），
    /// 还不能在下拉栏里装作"系统默认"（那和下面的提醒自相矛盾）。
    #[test]
    fn general_page_stays_compact_when_the_chosen_microphone_is_gone() {
        let mut cfg = full_cfg();
        cfg.options.mic_device =
            "wasapi:{0.0.0.00000000}.{deadbeef-0000-0000-0000-000000000000}".into();
        let snap = probe_tab(cfg, 580.0, 1500.0, |_| {}, Tab::General);
        assert!(
            snap.texts
                .iter()
                .any(|t| t.s.contains("录音会自动改用系统默认设备")),
            "选中的麦克风不在线时，必须写清楚录音会退回系统默认设备"
        );
        assert!(
            snap.texts.iter().any(|t| t.s.contains("不在线")),
            "下拉栏不能装作是「系统默认」，要写明已选的那台不在线"
        );
        let h = snap.content_height();
        assert!(
            h <= GENERAL_MAX_H,
            "选了不在线的麦克风之后，通用页高 {h}px，超预算了（{GENERAL_MAX_H}px）"
        );
    }

    /// 回归（设备名一长，「刷新」按钮就被顶出窗口、点都点不到）：
    /// egui 0.35 里 `ComboBox::width` 只是**最小宽度**（combo_box.rs：
    /// `actual_width = galley宽 + 图标 … .at_least(minimum_width)`），而横向布局里
    /// 按钮文字是 `Extend` 模式（不换行、不截断）—— 设备名有多宽，按钮就有多宽。
    /// 主人那台蓝牙耳机的名字（下面这条）就能把后面的「刷新」按钮一起推出窗外。
    /// 本机只有一台名字很短的麦克风，光靠真机跑发现不了这一条，所以钉在这里。
    #[test]
    fn a_long_microphone_name_keeps_the_row_inside_the_window() {
        let long = "耳机麦克风 (Jabra Evolve2 65 Hands-Free AG Audio)";
        let snap = probe_with(
            full_cfg(),
            580.0,
            1500.0,
            |_| {},
            Tab::General,
            |app| {
                app.mics = vec![audio::MicDevice {
                    id: "wasapi:long".into(),
                    label: long.into(),
                }];
                app.edit.options.mic_device = "wasapi:long".into();
            },
        );
        let mut bad = Vec::new();
        for t in &snap.texts {
            if t.y > snap.h - BOTTOM_RESERVED {
                continue; // 底部操作条里的文字另算
            }
            if t.x + t.w > snap.w - 4.0 {
                bad.push(format!("{:?}：x={:.1} w={:.1}", t.s, t.x, t.w));
            }
        }
        assert!(
            bad.is_empty(),
            "长设备名把这一行撑出窗口了（「刷新」按钮会跟着飞出窗外点不到）：\n{}",
            bad.join("\n")
        );
    }

    /// 任何一页、任何一段文字都不许超出窗口（回归：右对齐的说明文字被画到
    /// 窗外、被切掉一半）。
    ///
    /// egui 0.35 的右到左布局（`Layout::right_to_left`、连 `egui::Sides` 也一样）
    /// 在"横向行里再套一个布局"时会**把控件画到容器外**：实测一个 150px 宽的右对齐
    /// 说明文字被放在 x=467（窗口只有 500 宽），右半截直接看不见。所以界面上的右对齐
    /// 一律自己算宽度（见 `push_to_end`），这条用例就是那把尺子。
    /// 最小窗口（520，见 `main.rs` 的 min_inner_size）也要量一遍：说明文字的
    /// 宽度预算在窄窗口下最紧。
    #[test]
    fn no_text_overflows_the_window() {
        let mut bad = Vec::new();
        for (w, h) in [(580.0, 1500.0), (520.0, 560.0)] {
            for tab in Tab::ALL {
                let snap = probe_tab(Config::default(), w, h, |_| {}, tab);
                for t in &snap.texts {
                    if t.y > snap.h - BOTTOM_RESERVED {
                        continue; // 底部操作条里的文字另算（它本来就贴底）
                    }
                    if t.x + t.w > snap.w - 4.0 {
                        bad.push(format!(
                            "页签 {:?}（{w}×{h}）：x={:.1} w={:.1} right={:.1}：{:?}",
                            tab,
                            t.x,
                            t.w,
                            t.x + t.w,
                            t.s
                        ));
                    }
                }
            }
        }
        assert!(bad.is_empty(), "有文字超出窗口：\n{}", bad.join("\n"));
    }

    /// 底部区域（反馈条 + 按钮行）里的文字也不许超出窗口
    /// （版本号以前就画出去了一截）
    #[test]
    fn no_bottom_bar_text_overflows() {
        let snap = probe(Config::default(), 580.0, 1500.0, |_| {});
        let mut bad = Vec::new();
        for t in &snap.texts {
            if t.y <= snap.h - BOTTOM_RESERVED {
                continue;
            }
            if t.x + t.w > snap.w - 4.0 {
                bad.push(format!(
                    "x={:.1} w={:.1} right={:.1}：{:?}",
                    t.x,
                    t.w,
                    t.x + t.w,
                    t.s
                ));
            }
        }
        assert!(
            bad.is_empty(),
            "底部区域有文字超出窗口：\n{}",
            bad.join("\n")
        );
    }

    /// 顶部栏统计胶囊已删除：只剩右上角状态胶囊，高度仍是 PILL_H 且真的画出来了
    #[test]
    fn header_pills_are_aligned_at_the_same_height() {
        let snap = probe(full_cfg(), 580.0, 1500.0, |_| {});
        let ready = snap
            .texts
            .iter()
            .find(|t| t.s == "就绪" && t.y < 60.0)
            .expect("状态胶囊缺少「就绪」");
        assert!(
            !snap.texts.iter().any(|t| t.s == "时长" && t.y < 60.0),
            "顶部栏统计胶囊已删除，不应再出现「时长」标签"
        );
        assert!(
            snap.rects.iter().any(|r| {
                r.y < 60.0
                    && (r.h - PILL_H).abs() < 0.6
                    && (40.0..150.0).contains(&r.w)
                    && ready.x >= r.x
                    && ready.x <= r.x + r.w
            }),
            "状态胶囊必须真的画出来了（高 {PILL_H}，且包住「就绪」文字）"
        );
    }

    /// 有改动还没保存时：右上角状态胶囊从绿色「就绪」变成黄色「未保存」；
    /// 没改动时恢复「就绪」；最窄窗口（520）下也不能把胶囊挤出窗口。
    #[test]
    fn header_pill_turns_amber_unsaved_when_changes_are_pending() {
        let p = Palette::of(false);
        let cfg = full_cfg();
        for w in [580.0, 520.0] {
            let snap = probe_with(
                cfg.clone(),
                w,
                1500.0,
                |_| {},
                Tab::Options,
                |app| {
                    app.edit.options.smooth = !app.edit.options.smooth;
                },
            );
            assert!(
                snap.texts.iter().any(|t| t.s == "未保存" && t.y < 60.0),
                "{w} 宽：有改动时右上角应显示「未保存」"
            );
            assert!(
                !snap.texts.iter().any(|t| t.s == "就绪" && t.y < 60.0),
                "{w} 宽：有改动时不应还显示「就绪」"
            );
            // 胶囊底色使用显式警告浅底（avoid 冷底混暖色发灰）
            let amber = p.warn_bg.to_array();
            assert!(
                snap.rects
                    .iter()
                    .any(|r| r.fill == amber && r.y < 70.0 && (r.h - PILL_H).abs() < 0.6),
                "{w} 宽：未保存胶囊应为警告浅底"
            );
            // 胶囊变宽后头部所有文字仍要完整留在窗口内
            for t in &snap.texts {
                assert!(
                    t.x + t.w <= w - 4.0,
                    "{w} 宽：「{}」超出窗口右边（right={:.1}）",
                    t.s,
                    t.x + t.w
                );
            }
        }
        // 没改动时恢复绿色「就绪」
        let ok = probe_tab(cfg, 580.0, 1500.0, |_| {}, Tab::Options);
        assert!(ok.texts.iter().any(|t| t.s == "就绪" && t.y < 60.0));
        assert!(!ok.texts.iter().any(|t| t.s == "未保存"));
    }

    /// 头部副标题不再写「松开自动输入」：省下的空间留给右侧两个胶囊
    #[test]
    fn header_subtitle_drops_the_old_suffix() {
        let snap = probe(full_cfg(), 580.0, 1500.0, |_| {});
        let subtitle = snap
            .texts
            .iter()
            .find(|t| t.s.contains("按住"))
            .expect("头部必须有快捷键提示");
        assert!(
            !subtitle.s.contains("松开自动输入"),
            "「松开自动输入」应已删除，实际：{:?}",
            subtitle.s
        );
        assert_eq!(
            subtitle.s, "按住 Ctrl + Win 说话",
            "默认宽度下应完整显示精简后的副标题（没被截断）"
        );
    }

    /// 顶部栏统计模块已删除：头部不再显示「时长/条数/识别」统计胶囊，
    /// 只保留「就绪」状态胶囊；窄窗口下头部文字也不溢出。
    #[test]
    fn header_stats_pill_is_gone_and_status_still_fits() {
        for w in [580.0, 520.0] {
            let snap = probe(full_cfg(), w, 560.0, |_| {});
            for gone in ["时长", "条数", "识别"] {
                assert!(
                    !snap.texts.iter().any(|t| t.y < 60.0 && t.s == gone),
                    "{w} 宽时顶部栏不应再出现统计标签「{gone}」"
                );
            }
            assert!(
                !snap
                    .texts
                    .iter()
                    .any(|t| t.y < 60.0 && t.s.ends_with("min")),
                "{w} 宽时顶部栏不应再出现时长统计数字"
            );
            assert!(
                snap.texts.iter().any(|t| t.y < 60.0 && t.s == "就绪"),
                "{w} 宽时右上角仍应显示状态胶囊「就绪」"
            );
            let mut bad = Vec::new();
            for t in &snap.texts {
                if t.y < 60.0 && t.x + t.w > snap.w - 4.0 {
                    bad.push(format!("x={:.1} w={:.1}：{:?}", t.x, t.w, t.s));
                }
            }
            assert!(
                bad.is_empty(),
                "{w} 宽时头部有文字超出窗口：\n{}",
                bad.join("\n")
            );
        }
    }

    /// 个人词典（即时热词）也必须和敏感词一样显示成带 × 的标签，不撑破窗口
    #[test]
    fn hotwords_render_as_chips_in_service_page() {
        let mut cfg = full_cfg();
        cfg.options.hotwords = "宝可梦,张三丰,BBVoxi".into();
        let snap = probe_tab(cfg, 580.0, 1500.0, |_| {}, Tab::Service);
        assert!(snap.text_y("个人词典（即时热词）").is_some());
        for w in ["宝可梦", "张三丰", "BBVoxi"] {
            assert!(
                snap.texts.iter().any(|t| t.s == w),
                "热词标签「{w}」没显示出来"
            );
        }
        assert!(
            snap.texts.iter().filter(|t| t.s == "×").count() >= 3,
            "每个热词标签都要有删除按钮 ×"
        );
        let widest = snap.rects.iter().map(|r| r.w).fold(0.0f32, f32::max);
        assert!(widest <= 580.5, "热词标签输入框把面板撑宽了：{widest}");
    }

    /// 个人词典下面必须有「历史记录」：单行紧凑排版（不再显示「转写结果」标签）
    #[test]
    fn history_section_shows_entries_below_hotwords() {
        let today = history::today_local();
        let snap = probe(full_cfg(), 580.0, 780.0, move |shared| {
            shared.history().record(
                format!("{today} 01:18:57"),
                Duration::from_millis(800),
                "就不能边说话边说出来吗？".into(),
            );
        });
        let dict_y = snap
            .text_y("个人词典（即时热词）")
            .expect("个人词典（即时热词）还在");
        let history_y = snap
            .text_y("历史记录")
            .expect("个人词典下面必须有「历史记录」标题");
        assert!(history_y > dict_y, "历史记录必须放在个人词典下面");
        assert!(
            snap.texts.iter().any(|t| t.s == "共 1 条"),
            "标题下要显示总条数"
        );
        assert!(
            snap.texts.iter().any(|t| t.s == "就不能边说话边说出来吗？"),
            "记录正文要显示出来"
        );
        assert!(
            snap.texts.iter().any(|t| t.s == "复制"),
            "每条记录要有「复制」按钮"
        );
        assert!(
            !snap.texts.iter().any(|t| t.s == "转写结果"),
            "「转写结果」标签已经去掉，省出空间给更多记录"
        );
        assert!(
            snap.texts.iter().any(|t| t.s == "清空"),
            "右上角要有「清空」按钮"
        );
        assert!(
            snap.texts.iter().any(|t| t.s == "01:18:57"),
            "当天的记录显示时:分:秒"
        );
        assert!(snap.texts.iter().any(|t| t.s == "0.8s"), "显示耗时 0.8s");
    }

    /// 历史列表要紧凑（一屏能看到多条），并且一直填满到页面底部，不再留大截空白
    #[test]
    fn history_list_fills_the_remaining_space_down_to_bottom() {
        // 默认窗口高度是 900（见 main::window_geometry 的 clamp 上限）
        let snap = probe(full_cfg(), 580.0, 900.0, |shared| {
            // 记录数要足够多、超过列表可视高度，才能量出“列表撑到页脚上方”
            for i in 0..24 {
                shared.history().record(
                    history::now_local_timestamp(),
                    Duration::from_millis(800),
                    format!("第 {i} 条测试记录内容"),
                );
            }
        });
        // 紧凑单行后，一屏（900 高窗口）至少能看到 5 条以上
        let visible = snap.texts.iter().filter(|t| t.s == "复制").count();
        assert!(
            visible >= 5,
            "900 高窗口里历史列表至少要显示 5 条记录，实际只看到 {visible} 条"
        );
        // 最底下一条记录的位置要贴近页脚上方，而不是停在半空
        // （用真实按钮行的位置当页脚上沿，别用宽泛的估算值，否则量不准）
        // 列表最后一行可能只露出半行，用底部固定区上沿（留出页脚与余量）判断
        let footer_top = snap.h - BOTTOM_RESERVED;
        let lowest = snap
            .texts
            .iter()
            .filter(|t| t.y < footer_top)
            .map(|t| t.y + t.h)
            .fold(0.0f32, f32::max);
        assert!(
            lowest > footer_top - 50.0,
            "历史列表应填满到页面底部：最下面内容在 {lowest:.1}，页脚上沿约 {footer_top:.1}"
        );
    }

    /// 最窄窗口（520）下，历史记录里的超长文字截断不撑破卡片和窗口；
    /// 记录多到出现滚动条时也不能溢出
    #[test]
    fn history_section_fits_the_narrowest_window() {
        for w in [580.0, 520.0] {
            let long = "这是一条特别特别长的识别结果".repeat(20);
            let snap = probe(full_cfg(), w, 780.0, move |shared| {
                for i in 0..9 {
                    shared.history().record(
                        history::now_local_timestamp(),
                        Duration::from_millis(500),
                        format!("第 {i} 条普通记录"),
                    );
                }
                // 最后记的排最前，超长这条在可见区里
                shared.history().record(
                    history::now_local_timestamp(),
                    Duration::from_millis(800),
                    long.clone(),
                );
            });
            assert!(
                snap.texts.iter().any(|t| t.s == "共 10 条"),
                "总条数要如实显示（不因列表滚动而少算）"
            );
            let mut bad = Vec::new();
            for t in &snap.texts {
                if t.y < snap.h - BOTTOM_RESERVED && t.x + t.w > snap.w - 4.0 {
                    bad.push(format!("x={:.1} w={:.1}：{:?}", t.x, t.w, t.s));
                }
            }
            assert!(
                bad.is_empty(),
                "{w} 宽时历史记录有文字超出窗口：\n{}",
                bad.join("\n")
            );
        }
    }

    /// 点「清空」只是打开确认框，不会立刻删记录；没确认前记录必须还在
    #[test]
    fn history_clear_does_not_delete_until_confirmed() {
        let ctx = egui::Context::default();
        setup_style(&ctx);
        let p = Palette::of(false);
        let mut app = test_util::app(full_cfg(), |shared| {
            shared.history().record(
                history::now_local_timestamp(),
                Duration::from_millis(800),
                "不能被误删的一句".into(),
            );
        });
        // 模拟点了「清空」按钮：只打开确认框
        app.history_clear_confirm = true;
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.history_clear_dialog(ui.ctx(), &p);
        });
        assert!(app.history_clear_confirm, "还没确认，确认框不能自己消失");
        assert_eq!(
            app.shared.history().entries().len(),
            1,
            "没点确认之前一条记录都不能删"
        );
    }

    /// 快捷键设得很长时，品牌栏和通用页都不能出问题：副标题**截断**（不换行、
    /// 不撑高品牌栏）、键帽**截断**（超长组合不会把「重新录制」挤出窗口），
    /// 所有文字都留在窗口内。
    #[test]
    fn a_long_hotkey_keeps_the_header_in_shape() {
        let cfg = Config {
            hotkey: "ctrl+alt+shift+win+pagedown".into(),
            ..Config::default()
        };
        // 通用页才有键帽行；语音服务页只出副标题，两页都量
        let snap = probe_tab(cfg, 580.0, 1500.0, |_| {}, Tab::General);
        let mut bad = Vec::new();
        for t in &snap.texts {
            if t.x + t.w > snap.w - 4.0 {
                bad.push(format!(
                    "x={:.1} w={:.1} right={:.1}：{:?}",
                    t.x,
                    t.w,
                    t.x + t.w,
                    t.s
                ));
            }
        }
        assert!(
            bad.is_empty(),
            "快捷键很长时有文字被挤出窗口：\n{}",
            bad.join("\n")
        );
    }

    /// 底栏多了「检查更新」之后：按钮要在、版本号不许被挤出去（最窄窗口也要量）。
    ///
    /// 底栏是固定高度的一行，塞第四个按钮最容易把最右边的版本号顶出窗口 ——
    /// 而"版本号看不见"直接毁掉主人分辨"我测的到底是不是新版"的手段（见 Cargo.toml
    /// 里那句注释）。所以两种窗口宽度都要量。
    #[test]
    fn bottom_bar_fits_the_update_button() {
        for w in [580.0, 520.0] {
            // a) 平时：4 个按钮
            check_bottom_bar(w, false);
            // b) 更新失败时多出一个「手动下载」（第 5 个按钮）—— 最容易把版本号挤出去
            check_bottom_bar(w, true);
        }
    }

    /// 量一次底栏：版本号必须在窗口内，且「检查更新」按钮在底部行里
    fn check_bottom_bar(w: f32, failed: bool) {
        let snap = probe_with(
            full_cfg(),
            w,
            1500.0,
            |_| {},
            Tab::Service,
            |app| {
                if failed {
                    app.update = UpdateState::Failed("下载失败：等待超时".into());
                }
            },
        );
        let y = snap
            .text_y("检查更新")
            .unwrap_or_else(|| panic!("{w} 宽时底栏没有「检查更新」按钮"));
        assert!(
            y >= snap.h - BOTTOM_RESERVED,
            "{w} 宽时「检查更新」不在底部按钮行里"
        );
        if failed {
            assert!(
                snap.text_y("手动下载").is_some(),
                "{w} 宽时更新失败却没有「手动下载」兜底按钮"
            );
        }
        let version = concat!("v", env!("CARGO_PKG_VERSION"));
        let t = snap
            .texts
            .iter()
            .find(|t| t.s == version)
            .unwrap_or_else(|| panic!("{w} 宽（失败={failed}）时版本号 {version} 不见了"));
        assert!(
            t.x + t.w <= snap.w - 4.0,
            "{w} 宽（失败={failed}）时版本号被挤出窗口（x={:.1} w={:.1}）",
            t.x,
            t.w
        );
        let y = snap
            .text_y("检查更新")
            .unwrap_or_else(|| panic!("{w} 宽时底栏没有「检查更新」按钮"));
        assert!(
            y >= snap.h - BOTTOM_RESERVED,
            "{w} 宽时「检查更新」不在底部按钮行里"
        );
    }

    /// 测试识别结果只在底部极窄状态行里回显，不撑破窗口、不出现「最近识别」
    #[test]
    fn test_result_shows_in_slim_status_line() {
        let snap = probe(full_cfg(), 580.0, 1500.0, |shared| {
            shared.update(|s| s.test_result = Some("今天天气不错，出去走走吧。".into()));
        });
        assert!(
            !snap.texts.iter().any(|t| t.s.contains("最近识别")),
            "「最近识别」已经删除"
        );
        let line = snap
            .texts
            .iter()
            .find(|t| t.s.contains("测试识别："))
            .expect("测试识别结果要在底部状态行里显示");
        assert!(
            line.y >= snap.h - BOTTOM_RESERVED,
            "测试结果状态行必须钉在底部：y={}",
            line.y
        );
        let mut bad = Vec::new();
        for t in &snap.texts {
            if t.y <= snap.h - BOTTOM_RESERVED {
                continue;
            }
            if t.x + t.w > snap.w - 4.0 {
                bad.push(format!(
                    "x={:.1} w={:.1} right={:.1}：{:?}",
                    t.x,
                    t.w,
                    t.x + t.w,
                    t.s
                ));
            }
        }
        assert!(bad.is_empty(), "状态行有文字超出窗口：\n{}", bad.join("\n"));
    }

    /// 超长快捷键组合在「通用」页也必须收得住：键帽区放不下时退回一整块截断键帽，
    /// 不能把「重新录制」按钮顶出窗口（最窄窗口 520 也要量）。
    #[test]
    fn long_hotkey_row_keeps_controls_inside_the_window() {
        let cfg = Config {
            hotkey: "ctrl+alt+shift+win+pagedown".into(),
            ..Config::default()
        };
        for w in [580.0, 520.0] {
            let snap = probe_tab(cfg.clone(), w, 1500.0, |_| {}, Tab::General);
            let mut bad = Vec::new();
            for t in &snap.texts {
                if t.x + t.w > snap.w - 4.0 {
                    bad.push(format!(
                        "x={:.1} w={:.1} right={:.1}：{:?}",
                        t.x,
                        t.w,
                        t.x + t.w,
                        t.s
                    ));
                }
            }
            assert!(
                bad.is_empty(),
                "{w} 宽时超长快捷键把行内容顶出窗口：\n{}",
                bad.join("\n")
            );
            assert!(
                snap.text_y("重新录制").is_some(),
                "{w} 宽时「重新录制」按钮不见了"
            );
        }
    }

    /// 腾讯实时识别面板必须按官方 SDK 显示 AppID / SecretID / SecretKey / 引擎四个字段，
    /// 引擎默认 `Hy-ASR`；不再显示旧 TokenHub 的 API Key 与接口地址。
    #[test]
    fn tencent_page_exposes_sdk_credentials_and_engine() {
        let cfg = Config {
            provider: Provider::Tencent,
            tencent: crate::config::TencentConfig {
                // 实机旧配置里出现过这个错误模型名：界面必须固定显示现行实时引擎，
                // 不能再把它当成可编辑值原样展示、诱主人继续发错请求。
                engine_model_type: "hy-asr-3.0".into(),
                ..Default::default()
            },
            ..Config::default()
        };
        let snap = probe_tab(cfg, 580.0, 1500.0, |_| {}, Tab::Service);
        assert!(snap.text_y("AppID").is_some(), "腾讯页缺少「AppID」输入框");
        assert!(
            snap.text_y("SecretID").is_some(),
            "腾讯页缺少「SecretID」输入框"
        );
        assert!(
            snap.text_y("SecretKey").is_some(),
            "腾讯页缺少「SecretKey」输入框"
        );
        assert!(snap.text_y("引擎").is_some(), "腾讯页缺少「引擎」说明");
        assert!(
            snap.text_y("接口地址").is_none(),
            "腾讯实时地址固定，不应再显示旧接口地址框"
        );
        assert!(
            snap.texts
                .iter()
                .any(|t| t.s == "Hy-ASR（混元 Hy ASR 3.0）"),
            "无论旧配置里存了什么旧模型名，面板都要显示固定引擎 Hy-ASR 并注明对应混元 Hy ASR 3.0"
        );
        assert!(
            !snap.texts.iter().any(|t| t.s.contains("hy-asr-3.0")),
            "错误模型名 hy-asr-3.0 不能再显示在腾讯面板里"
        );

        // 旧配置/备份若保留了其他引擎名，界面要如实显示实际请求会发送的引擎，不能谎称 Hy-ASR
        let custom = Config {
            provider: Provider::Tencent,
            tencent: crate::config::TencentConfig {
                engine_model_type: "16k_zh_en".into(),
                ..Default::default()
            },
            ..Config::default()
        };
        let snap = probe_tab(custom, 580.0, 1500.0, |_| {}, Tab::Service);
        assert!(
            snap.texts
                .iter()
                .any(|t| t.s.contains("16k_zh_en（非默认，实际发送此引擎）")),
            "自定义引擎要按实际发送值显示，实际文字：{:?}",
            snap.texts.iter().map(|t| t.s.as_str()).collect::<Vec<_>>()
        );
        assert!(
            !snap
                .texts
                .iter()
                .any(|t| t.s == "Hy-ASR（混元 Hy ASR 3.0）"),
            "实际发送 16k_zh_en 时不能显示成 Hy-ASR"
        );
    }

    /// 千问的「上下文提示词」开关、取最近 N 条数字框、拾音模式下拉只在千问的识别选项页显示，
    /// 且数字框显示默认值 3 条；旧 3.0 模型下写明置灰原因。
    #[test]
    fn qwen_context_control_is_visible_only_for_qwen() {
        let qwen = probe_tab(Config::default(), 580.0, 1500.0, |_| {}, Tab::Options);
        assert!(
            qwen.text_y("上下文提示词").is_some(),
            "千问识别选项页缺少上下文提示词开关"
        );
        assert!(
            qwen.text_y("取最近 N 条").is_some(),
            "千问识别选项页缺少「取最近 N 条」数字框"
        );
        assert!(
            qwen.text_y("拾音模式").is_some(),
            "千问识别选项页缺少拾音模式下拉框"
        );
        assert!(
            qwen.texts
                .iter()
                .any(|t| t.s.contains("近场（near_meeting_16k）")),
            "拾音模式默认应显示近场"
        );
        assert!(
            qwen.texts.iter().any(|t| t.s.trim() == "3")
                && qwen.texts.iter().any(|t| t.s.trim() == "条"),
            "「取最近 N 条」数字框要显示默认值 3，实际文字：{:?}",
            qwen.texts.iter().map(|t| t.s.as_str()).collect::<Vec<_>>()
        );
        assert!(
            qwen.text_y("上下文热提示词").is_none(),
            "旧版背景文字输入框已由「取最近 N 条」历史上下文功能替代"
        );
        // 默认 3.1 streaming 模型官方支持上下文，不能再显示「当前 streaming 模型不支持」；
        // 换成旧 3.0 模型时才置灰并写明原因。
        assert!(
            !qwen
                .texts
                .iter()
                .any(|t| t.s.contains("不支持上下文提示词")),
            "默认 3.1 streaming 模型应可用，不能显示置灰原因"
        );
        let old_qwen = Config {
            qwen: crate::config::QwenConfig {
                model: "qwen-audio-3.0-asr-flash-streaming".into(),
                ..Default::default()
            },
            ..Config::default()
        };
        let old_snap = probe_tab(old_qwen, 580.0, 1500.0, |_| {}, Tab::Options);
        assert!(
            old_snap
                .texts
                .iter()
                .any(|t| t.s.contains("不支持上下文提示词")),
            "旧 3.0 模型下要写明上下文提示词置灰原因"
        );
        assert!(
            old_snap
                .texts
                .iter()
                .any(|t| t.s.contains("拾音模式仅千问 3.1 / 4.0 流式模型支持")),
            "旧模型下拾音模式要置灰并写明原因，不能是假开关"
        );
        assert!(
            old_snap
                .texts
                .iter()
                .any(|t| t.s.contains("当前旧/自定义模型不会发送此参数")),
            "旧模型下保留方言说法也要置灰并写明原因"
        );
        // 3.1 流式版不支持润色档位/润色指令
        assert!(
            qwen.text_y("润色档位").is_some()
                && qwen.text_y("润色指令").is_some()
                && qwen
                    .texts
                    .iter()
                    .any(|t| t.s.contains("仅千问 4.0 流式模型支持")),
            "3.1 流式模型下润色档位/润色指令应置灰并说明仅 4.0 支持"
        );
        // 4.0 流式版：全部原有开关启用；润色关闭时提示先开「口语顺滑」；
        // 润色开启且填了指令时明确提示只发 smooth_prompt、不发 smooth_level。
        let qwen4_off = Config {
            qwen: crate::config::QwenConfig {
                model: "qwen-audio-4-asr-streaming".into(),
                ..Default::default()
            },
            ..Config::default()
        };
        let qwen4_off_snap = probe_tab(qwen4_off.clone(), 580.0, 1800.0, |_| {}, Tab::Options);
        assert!(
            !qwen4_off_snap
                .texts
                .iter()
                .any(|t| t.s.contains("不支持上下文提示词"))
                && !qwen4_off_snap
                    .texts
                    .iter()
                    .any(|t| t.s.contains("拾音模式仅千问"))
                && !qwen4_off_snap
                    .texts
                    .iter()
                    .any(|t| t.s.contains("仅千问 4.0 流式模型支持")),
            "4.0 流式版下上下文/拾音/方言/润色控件均应识别为支持"
        );
        assert!(
            qwen4_off_snap
                .texts
                .iter()
                .any(|t| t.s.contains("开启上方「口语顺滑」后生效")),
            "4.0 流式版口语顺滑关闭时要提示开启后生效"
        );
        let mut qwen4_prompt = qwen4_off;
        qwen4_prompt.options.smooth = true;
        qwen4_prompt.options.qwen_smooth_level = 2;
        qwen4_prompt.options.qwen_smooth_prompt = "去掉重复并保留原数字".into();
        let qwen4_prompt_snap = probe_tab(qwen4_prompt, 580.0, 1800.0, |_| {}, Tab::Options);
        assert!(
            qwen4_prompt_snap
                .texts
                .iter()
                .any(|t| t.s.contains("已由润色指令覆盖"))
                && qwen4_prompt_snap
                    .texts
                    .iter()
                    .any(|t| t.s.contains("只发 smooth_prompt、不发 smooth_level")),
            "填写润色指令时档位下拉应显示已覆盖且提示两者互斥"
        );
        for provider in [Provider::Doubao, Provider::Tencent] {
            let cfg = Config {
                provider,
                ..Config::default()
            };
            let snap = probe_tab(cfg, 580.0, 1500.0, |_| {}, Tab::Options);
            assert!(
                snap.text_y("上下文提示词").is_none()
                    && snap.text_y("取最近 N 条").is_none()
                    && snap.text_y("拾音模式").is_none()
                    && snap.text_y("保留方言说法").is_none()
                    && snap.text_y("润色档位").is_none()
                    && snap.text_y("润色指令").is_none(),
                "{provider:?} 不应显示千问专属的上下文/拾音/方言/润色开关"
            );
        }
    }

    /// 麦克风枚举失败时不能谎称已选设备"不在线（被拔掉或停用）"
    #[test]
    fn microphone_enum_error_does_not_claim_device_is_offline() {
        let mut cfg = full_cfg();
        cfg.options.mic_device = "wasapi:old".into();
        let snap = probe_with(
            cfg,
            580.0,
            1500.0,
            |_| {},
            Tab::General,
            |app| {
                app.mics.clear();
                app.mics_error = Some("枚举失败".into());
            },
        );
        assert!(
            !snap.texts.iter().any(|t| t.s.contains("不在线")),
            "枚举失败时界面不能编造'设备不在线'"
        );
        assert!(
            snap.texts.iter().any(|t| t.s.contains("读取失败")),
            "要说清是麦克风列表读取失败"
        );
    }

    /// 回归（主人反馈）：鼠标停在历史记录正文上只许弹一次提示框。
    ///
    /// 根因：egui 的 `Label::truncate()` 默认会在文字被截断时自动弹一次全文提示，
    /// 代码里又显式挂了 `on_hover_text`，于是同一段文字叠出两个一模一样的弹窗。
    #[test]
    fn history_entry_hover_shows_only_one_tooltip() {
        require_cjk_font();
        let long = "这是一条特别特别长的识别结果".repeat(8);
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let mut app = test_util::app(full_cfg(), |shared| {
            shared.history().record(
                history::now_local_timestamp(),
                Duration::from_millis(800),
                long.clone(),
            );
        });
        let mut events = Vec::new();
        let mut last = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(580.0, 780.0))),
                time: Some(0.0),
                ..Default::default()
            },
            |ui| app.ui(ui),
        );
        fn collect(shape: &egui::Shape, out: &mut Vec<(String, Pos2, Vec2)>) {
            match shape {
                egui::Shape::Vec(v) => {
                    for s in v {
                        collect(s, out);
                    }
                }
                egui::Shape::Text(t) => {
                    out.push((t.galley.text().to_owned(), t.pos, t.galley.size()));
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for clipped in &last.shapes {
            collect(&clipped.shape, &mut texts);
        }
        let (_, pos, size) = texts
            .iter()
            .find(|(s, _, _)| s.contains("这是一条特别特别长的识别结果"))
            .cloned()
            .expect("历史记录正文应该出现在界面上");
        let pointer = pos + size / 2.0;
        events.push(egui::Event::PointerMoved(pointer));
        for i in 1..=20 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(580.0, 780.0))),
                time: Some(i as f64 * 0.1),
                events: std::mem::take(&mut events),
                ..Default::default()
            };
            last = ctx.run_ui(input, |ui| app.ui(ui));
        }
        let mut texts = Vec::new();
        for clipped in &last.shapes {
            collect(&clipped.shape, &mut texts);
        }
        let list_y = pos.y;
        let tooltip_texts: Vec<_> = texts
            .iter()
            .filter(|(s, p, _)| {
                s.contains("这是一条特别特别长的识别结果") && (p.y - list_y).abs() > 1.0
            })
            .collect();
        assert_eq!(
            tooltip_texts.len(),
            1,
            "悬停历史记录只应出现一个提示框，实际：{:?}",
            tooltip_texts.iter().map(|(_, p, _)| *p).collect::<Vec<_>>()
        );
    }

    /// 有错误提示时不能把测试识别结果藏起来：两者应合并在底部同一行显示
    #[test]
    fn error_keeps_test_result_visible_in_status_line() {
        let snap = probe(full_cfg(), 580.0, 1500.0, |shared| {
            shared.update(|s| {
                s.error = Some("测试识别失败（已识别到的 5 字）".into());
                s.test_result = Some("已识别到的文字".into());
            });
        });
        assert!(
            snap.texts.iter().any(|t| t.s.contains("已识别到的文字")),
            "错误提示占着状态行时，测试识别结果不能被藏起来"
        );
    }

    /// 窗口拖动缩放时：面板撑满窗口但不超出；热词自动换行不溢出；
    /// 底部操作栏与「保存」按钮始终完整可见；标签容器/输入框跟随宽度伸缩。
    #[test]
    fn resizing_keeps_content_inside_window_and_wraps_tags() {
        let mut cfg = full_cfg();
        cfg.options.hotwords =
            "宝可梦,张三丰,BBVoxi,gemini,claude,deepseek,github,actions,push,commit".into();
        let mut tag_rows_at_narrow = 0usize;
        for (w, h) in [
            (520.0, 560.0),
            (580.0, 720.0),
            (580.0, 900.0),
            (900.0, 720.0),
        ] {
            let snap = probe_tab(
                cfg.clone(),
                w,
                h,
                |shared| {
                    shared.history().record(
                        history::now_local_timestamp(),
                        Duration::from_millis(800),
                        "一条测试记录".into(),
                    );
                },
                Tab::Service,
            );
            // 外层容器撑满窗口（宽高 == 窗口尺寸，不会少一块也不会被内容撑出去）
            let panel = snap
                .rects
                .iter()
                .find(|r| (r.w - w).abs() < 0.5 && r.y <= 1.0)
                .unwrap_or_else(|| {
                    panic!(
                        "{w}x{h} 时面板没有完整撑满窗口宽度（最宽矩形 {:.1}）",
                        snap.rects.iter().map(|r| r.w).fold(0.0f32, f32::max)
                    )
                });
            assert!(
                (panel.h - h).abs() <= 1.0,
                "{w}x{h} 时面板高度 {:.1} 和窗口高度不一致",
                panel.h
            );
            for t in &snap.texts {
                assert!(
                    t.x >= 0.0 && t.x + t.w <= w - 4.0,
                    "{w}x{h} 有文字超出窗口：{:?} x={:.1} right={:.1}",
                    t.s,
                    t.x,
                    t.x + t.w
                );
            }
            for r in &snap.rects {
                assert!(
                    r.x >= -0.5 && r.x + r.w <= w + 0.5,
                    "{w}x{h} 有控件超出窗口：x={:.1} right={:.1}",
                    r.x,
                    r.x + r.w
                );
            }
            // 底部操作栏固定在窗口底且不被裁切
            for key in ["测试识别", "保存"] {
                let t = snap
                    .texts
                    .iter()
                    .find(|t| t.s == key)
                    .unwrap_or_else(|| panic!("{w}x{h} 底部按钮「{key}」看不见了"));
                assert!(
                    t.y > h - 100.0 && t.y + t.h <= h - 8.0,
                    "{w}x{h} 「{key}」没有被钉在窗口底部：y={:.1} h={:.1}",
                    t.y,
                    t.h
                );
                assert!(
                    t.x + t.w <= w - 4.0,
                    "{w}x{h} 「{key}」被挤出窗口右边：right={:.1}",
                    t.x + t.w
                );
            }
            // 右侧标签（含 gemini）都在窗口内
            for tag in ["gemini", "github", "commit"] {
                assert!(
                    snap.texts
                        .iter()
                        .any(|t| t.s == tag && t.x + t.w <= w - 4.0),
                    "{w}x{h} 热词标签「{tag}」被截断或溢出"
                );
            }
            if w == 520.0 {
                let mut ys: Vec<i32> = snap
                    .texts
                    .iter()
                    .filter(|t| t.s == "×")
                    .map(|t| t.y.round() as i32)
                    .collect();
                ys.sort_unstable();
                ys.dedup();
                tag_rows_at_narrow = ys.len();
            }
        }
        assert!(
            tag_rows_at_narrow >= 2,
            "520 宽时热词应自动换行，实际只有 {tag_rows_at_narrow} 行"
        );

        // 热词标签容器宽度跟随窗口伸缩（不是固定宽度）
        let fill = Palette::of(false).field.to_array();
        let container_w = |snap: &Snapshot| {
            let g = snap
                .texts
                .iter()
                .find(|t| t.s == "gemini")
                .expect("gemini 标签应显示");
            snap.rects
                .iter()
                .filter(|r| {
                    r.fill == fill && r.x < g.x && r.x + r.w > g.x && r.y < g.y && r.y + r.h > g.y
                })
                .map(|r| r.w)
                .fold(0.0f32, f32::max)
        };
        let narrow = probe_tab(cfg.clone(), 520.0, 900.0, |_| {}, Tab::Service);
        let wide = probe_tab(cfg, 900.0, 900.0, |_| {}, Tab::Service);
        let n = container_w(&narrow);
        let wdt = container_w(&wide);
        assert!(
            wdt > n + 200.0,
            "热词标签容器没有跟随窗口宽度伸缩：520→{n:.1}，900→{wdt:.1}"
        );
    }

    /// 主人要求：主按钮（保存等）与开启态开关改成深紫色实心，提示音音量条换回
    /// 正常滑动条（能看出已调进度 + 当前值），不再使用彩虹渐变纹理。
    #[test]
    fn purple_buttons_and_normal_slider_replace_rainbow() {
        let p = Palette::of(false);
        let purple = p.primary.to_array();
        let snap = probe_tab(full_cfg(), 580.0, 1500.0, |_| {}, Tab::General);

        // 除左上角 Logo 外，整个界面不再有彩虹渐变纹理刷
        assert!(
            !snap.rects.iter().any(|r| r.brush && r.y > 100.0),
            "主界面控件不应再用彩虹渐变纹理：{:?}",
            snap.rects
                .iter()
                .filter(|r| r.brush && r.y > 100.0)
                .map(|r| (r.x, r.y, r.w, r.h))
                .collect::<Vec<_>>()
        );
        // 底部「保存」主按钮：深紫色实心底
        assert!(
            snap.rects
                .iter()
                .any(|r| r.fill == purple && r.w >= 68.0 && r.h >= 33.0 && r.y > 1300.0),
            "底部「保存」主按钮应为深紫色实心底"
        );
        // 开启态开关轨道：深紫色实心
        assert!(
            snap.rects.iter().any(|r| {
                r.fill == purple && (r.w - TOGGLE_W).abs() < 1.0 && (r.h - 22.0).abs() < 1.0
            }),
            "开启状态的开关轨道应为深紫色实心底"
        );
        // 提示音滑条：浅色轨道 + 主色实心进度（100/200 约一半宽）+ 固定宽百分比文字
        assert!(
            snap.rects.iter().any(|r| {
                r.fill == p.border.to_array()
                    && (7.0..=9.0).contains(&r.h)
                    && (r.w - SOUND_SLIDER_W).abs() < 1.0
            }),
            "提示音滑条应有浅色轨道（宽约 {SOUND_SLIDER_W}）"
        );
        assert!(
            snap.rects.iter().any(|r| {
                r.fill == p.accent.to_array()
                    && (7.0..=9.0).contains(&r.h)
                    && r.w > 40.0
                    && r.w < SOUND_SLIDER_W
            }),
            "提示音滑条应用主色实心进度显示已调到的部分"
        );
        assert!(
            snap.texts.iter().any(|t| t.s == "100%"),
            "滑条右侧应显示当前百分比 100%"
        );

        // 识别选项页的开启态开关同样是深紫色
        let opt = probe_tab(full_cfg(), 580.0, 1500.0, |_| {}, Tab::Options);
        assert!(
            opt.rects.iter().any(|r| {
                r.fill == purple && (r.w - TOGGLE_W).abs() < 1.0 && (r.h - 22.0).abs() < 1.0
            }),
            "识别选项页的开启开关也应是深紫色轨道"
        );
        // 弹窗里的主按钮（如"保存并关闭"）同样是深紫：直接用 primary_button 画一次验证
        let ctx = egui::Context::default();
        setup_style(&ctx);
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 80.0))),
                ..Default::default()
            },
            |ui| {
                apply_widget_style(ui, &p);
                let r = primary_button(ui, &p, "保存", 68.0, 34.0);
                assert!(r.rect.width() >= 68.0);
            },
        );
        assert!(
            out.shapes
                .iter()
                .any(|cs| matches!(&cs.shape, egui::Shape::Rect(r)
                if r.fill == p.primary && r.rect.width() >= 68.0 && r.rect.height() >= 33.0)),
            "primary_button 应为深紫实心底"
        );
    }

    /// 删掉所有 ⓘ 信息提示图标后：所有内容框/下拉框/按钮的左右边界对齐到同一条竖线
    /// （输入控件左边界 = 标签列之后，右边缘 = 卡片内容区右边），
    /// 且 API Key 的「显示」按钮嵌在输入框内部右侧。
    #[test]
    fn no_info_icons_and_all_rows_align_to_card_edges() {
        let p = Palette::of(false);
        let fill = p.field.to_array();

        // 1) 所有页都不再出现 "i" 信息图标
        for tab in Tab::ALL {
            let snap = probe_tab(full_cfg(), 580.0, 1500.0, |_| {}, tab);
            assert!(
                !snap.texts.iter().any(|t| t.s == "i"),
                "{tab:?} 页仍有 ⓘ 信息提示图标"
            );
        }

        // 2) 服务页：服务商 / API Key / 模型 / 接口地址 四行控件左右边界一致
        let snap = probe_tab(full_cfg(), 580.0, 1500.0, |_| {}, Tab::Service);
        let control_edges = |snap: &Snapshot, anchor: &str| -> (f32, f32) {
            let ty = snap
                .text_y(anchor)
                .unwrap_or_else(|| panic!("缺少「{anchor}」行"));
            let cy = ty + 8.0;
            let rs: Vec<&RectI> = snap
                .rects
                .iter()
                .filter(|r| {
                    r.fill == fill
                        && r.x > 60.0
                        && r.w > 100.0
                        && (28.0..=36.0).contains(&r.h)
                        && cy >= r.y - 2.0
                        && cy <= r.y + r.h + 2.0
                })
                .collect();
            assert!(!rs.is_empty(), "「{anchor}」行没有输入/下拉控件");
            let left = rs.iter().map(|r| r.x).fold(f32::INFINITY, f32::min);
            let right = rs.iter().map(|r| r.x + r.w).fold(0.0f32, f32::max);
            (left, right)
        };
        let (base_left, base_right) = control_edges(&snap, "接口地址");
        for anchor in ["服务商", "API Key", "模型"] {
            let (l, r) = control_edges(&snap, anchor);
            assert!(
                (l - base_left).abs() < 1.0,
                "「{anchor}」左边界 {l:.1} 与接口地址 {base_left:.1} 不一致"
            );
            assert!(
                (r - base_right).abs() < 1.0,
                "「{anchor}」右边界 {r:.1} 与接口地址 {base_right:.1} 不一致"
            );
        }
        // 输入框右边缘已贴齐卡片内容区右边（删掉 ⓘ 提示列后不再往里缩 74px）
        let card = snap
            .rects
            .iter()
            .find(|r| r.fill == p.card.to_array() && r.w > 500.0 && r.w < 560.0 && r.h > 100.0)
            .expect("服务页卡片");
        let content_right = card.x + card.w - 18.0;
        assert!(
            (base_right - (content_right - 1.0)).abs() < 1.5,
            "输入框右边缘 {base_right:.1} 没贴齐卡片内容区右边 {content_right:.1}"
        );
        // 「显示」按钮嵌在 API Key 输入框内部右侧
        let api_ty = snap.text_y("API Key").expect("API Key 行");
        let api_rect = snap
            .rects
            .iter()
            .filter(|r| {
                r.fill == fill
                    && r.w > 200.0
                    && (28.0..=36.0).contains(&r.h)
                    && api_ty + 8.0 >= r.y - 2.0
                    && api_ty + 8.0 <= r.y + r.h + 2.0
            })
            .max_by(|a, b| a.w.partial_cmp(&b.w).unwrap())
            .expect("API Key 输入框");
        let eye = snap
            .texts
            .iter()
            .find(|t| t.s == "显示")
            .expect("API Key 行应有「显示」按钮");
        assert!(
            eye.x >= api_rect.x && eye.x + eye.w <= api_rect.x + api_rect.w,
            "「显示」按钮横向超出输入框：按钮 {:.1}..{:.1}，输入框 {:.1}..{:.1}",
            eye.x,
            eye.x + eye.w,
            api_rect.x,
            api_rect.x + api_rect.w
        );
        assert!(
            eye.y >= api_rect.y && eye.y + eye.h <= api_rect.y + api_rect.h,
            "「显示」按钮纵向超出输入框"
        );
        assert!(
            api_rect.x + api_rect.w - (eye.x + eye.w) < 16.0,
            "「显示」按钮应靠输入框右侧"
        );
        // 个人词典的标签容器左右边界与输入框一致
        let mut cfg_tags = full_cfg();
        cfg_tags.options.hotwords = "宝可梦,张三丰,BBVoxi,gemini".into();
        let snap_tags = probe_tab(cfg_tags, 580.0, 1500.0, |_| {}, Tab::Service);
        let g = snap_tags
            .texts
            .iter()
            .find(|t| t.s == "gemini")
            .expect("gemini 标签应显示");
        let cont = snap_tags
            .rects
            .iter()
            .filter(|r| {
                r.fill == fill && r.x < g.x && r.x + r.w > g.x && r.y < g.y && r.y + r.h > g.y
            })
            .max_by(|a, b| a.w.partial_cmp(&b.w).unwrap())
            .expect("热词标签容器");
        // 个人词典是「标题 + 满宽标签框」的小节（和下面的历史记录一样从卡片内容区左边起），
        // 右边缘仍与所有输入框对齐。
        assert!(
            (cont.x - (card.x + 18.0)).abs() < 1.5,
            "热词容器左边界 {:.1} 没贴齐卡片内容区左边 {:.1}",
            cont.x,
            card.x + 18.0
        );
        assert!(
            ((cont.x + cont.w) - base_right).abs() < 1.5,
            "热词容器右边界 {:.1} 与输入框右边界 {base_right:.1} 不一致",
            cont.x + cont.w
        );

        // 3) 识别选项页：延迟档位下拉、开关轨道、配置备份按钮都对齐同一条右边界
        // 用豆包量可选下拉（延迟档位）的边界。
        let mut opt_cfg = full_cfg();
        opt_cfg.provider = Provider::Doubao;
        let opt = probe_tab(opt_cfg, 580.0, 1500.0, |_| {}, Tab::Options);
        let delay_ty = opt.text_y("延迟档位").expect("延迟档位行");
        let delay = opt
            .rects
            .iter()
            .find(|r| {
                r.fill == fill
                    && r.x > 60.0
                    && r.w > 100.0
                    && (28.0..=36.0).contains(&r.h)
                    && delay_ty + 8.0 >= r.y - 2.0
                    && delay_ty + 8.0 <= r.y + r.h + 2.0
            })
            .expect("延迟档位下拉框");
        assert!(
            (delay.x - base_left).abs() < 1.0 && ((delay.x + delay.w) - base_right).abs() < 1.0,
            "延迟档位下拉框左右边界（{:.1}..{:.1}）和凭据区输入框（{base_left:.1}..{base_right:.1}）不一致",
            delay.x,
            delay.x + delay.w
        );
        for r in opt
            .rects
            .iter()
            .filter(|r| (r.w - TOGGLE_W).abs() < 1.0 && (r.h - 22.0).abs() < 1.0)
        {
            assert!(
                ((r.x + r.w) - base_right).abs() < 1.0,
                "开关右边缘 {:.1} 与输入框右边界 {base_right:.1} 不一致",
                r.x + r.w
            );
        }
        let by = opt.text_y("配置备份").expect("配置备份行");
        let backup_right = opt
            .rects
            .iter()
            .filter(|r| r.fill == fill && r.w > 80.0 && r.w < 100.0 && r.y > by && r.y - by < 80.0)
            .map(|r| r.x + r.w)
            .fold(0.0f32, f32::max);
        assert!(
            (backup_right - base_right).abs() < 1.5,
            "配置备份按钮右边缘 {backup_right:.1} 与输入框右边界 {base_right:.1} 不一致"
        );

        // 4) 通用页：重新录制 / 刷新 / 主题选择器 / 音量百分比都对齐右边界
        let gen = probe_tab(full_cfg(), 580.0, 1500.0, |_| {}, Tab::General);
        let box_right = |snap: &Snapshot, text: &str| -> f32 {
            let t = snap
                .texts
                .iter()
                .find(|t| t.s == text)
                .unwrap_or_else(|| panic!("缺少文字「{text}」"));
            let cx = t.x + t.w / 2.0;
            let cy = t.y + t.h / 2.0;
            snap.rects
                .iter()
                .filter(|r| {
                    r.fill == fill && cx >= r.x && cx <= r.x + r.w && cy >= r.y && cy <= r.y + r.h
                })
                .max_by(|a, b| a.w.partial_cmp(&b.w).unwrap())
                .map(|r| r.x + r.w)
                .unwrap_or_else(|| panic!("找不到包住「{text}」的控件框"))
        };
        for label in ["重新录制", "刷新"] {
            let r = box_right(&gen, label);
            assert!(
                (r - base_right).abs() < 1.5,
                "通用页「{label}」右边缘 {r:.1} 没对齐输入框右边界 {base_right:.1}"
            );
        }
        // 主题选择器现为标题下方 2×3 色板网格：最后一行（含「深色」）右缘仍应与内容右沿对齐
        let theme_right = box_right(&gen, "深色");
        assert!(
            (theme_right - base_right).abs() < 1.5,
            "界面主题色板右边缘 {theme_right:.1} 没对齐输入框右边界 {base_right:.1}"
        );
        let pct = gen
            .texts
            .iter()
            .find(|t| t.s == "100%")
            .expect("音量百分比文字");
        assert!(
            ((pct.x + pct.w) - base_right).abs() < 1.5,
            "音量百分比右边缘 {:.1} 没对齐输入框右边界 {base_right:.1}",
            pct.x + pct.w
        );

        // 5) 通用页顶部的原悬浮条设置：大小选择器、恢复默认位置按钮同样右对齐
        let ov = probe_tab(full_cfg(), 580.0, 1500.0, |_| {}, Tab::General);
        let restore = box_right(&ov, "恢复默认位置");
        assert!(
            (restore - base_right).abs() < 1.5,
            "悬浮条「恢复默认位置」右边缘 {restore:.1} 没对齐输入框右边界 {base_right:.1}"
        );
    }

    /// 内嵌在 API Key 输入框里的「显示/隐藏」按钮：必须完全落在输入框内部，
    /// 点一下能切换明文/密文，且不会把输入框撑宽。
    #[test]
    fn embedded_eye_button_is_inside_field_and_clickable() {
        require_cjk_font();
        let p = Palette::of(false);
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let mut value = "sk-secret".to_string();
        let mut show = false;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 70.0));
        let mut frame = |events: Vec<egui::Event>| -> egui::FullOutput {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    apply_widget_style(ui, &p);
                    egui::Frame::new()
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_width(400.0);
                            if secret_form_row(ui, "API Key", &p, &mut value, show) {
                                show = !show;
                            }
                        });
                },
            )
        };
        let field_color = p.field;
        let collect = |out: &egui::FullOutput| -> (Vec<Rect>, Option<Pos2>) {
            let mut fields: Vec<Rect> = Vec::new();
            let mut eye: Option<Pos2> = None;
            fn walk(
                shape: &egui::Shape,
                field_color: Color32,
                fields: &mut Vec<Rect>,
                eye: &mut Option<Pos2>,
            ) {
                match shape {
                    egui::Shape::Vec(v) => {
                        for s in v {
                            walk(s, field_color, fields, eye);
                        }
                    }
                    egui::Shape::Rect(r) if r.fill == field_color => fields.push(r.rect),
                    egui::Shape::Text(t) if t.galley.text() == "显示" => {
                        *eye = Some(t.pos + t.galley.size() / 2.0);
                    }
                    _ => {}
                }
            }
            for cs in &out.shapes {
                walk(&cs.shape, field_color, &mut fields, &mut eye);
            }
            (fields, eye)
        };
        let first = frame(vec![]);
        let (fields, eye) = collect(&first);
        let field = fields
            .into_iter()
            .filter(|r| r.width() > 200.0)
            .max_by(|a, b| a.width().partial_cmp(&b.width()).unwrap())
            .expect("没画出 API Key 输入框");
        let eye = eye.expect("输入框内没画出「显示」按钮");
        assert!(
            field.contains(eye),
            "「显示」按钮中心 {eye:?} 不在输入框 {field:?} 内"
        );
        // 点一下按钮（先移动、再按下、再松开）
        let _ = frame(vec![egui::Event::PointerMoved(eye)]);
        let _ = frame(vec![egui::Event::PointerButton {
            pos: eye,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        }]);
        let _ = frame(vec![egui::Event::PointerButton {
            pos: eye,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        }]);
        assert!(show, "点击输入框内的「显示」按钮后应切换成显示明文");
    }

    // —— v1.9.0 性能统计页：UI 测试 ——

    /// 性能统计页的基础结构：四张卡片标题齐全、空状态合理、没有失败记录时写「暂无识别失败记录」。
    #[test]
    fn perf_page_layout_and_empty_states() {
        let snap = probe_tab(Config::default(), 580.0, 1800.0, |_| {}, Tab::Perf);
        for title in [
            "服务商使用时长与费用估算",
            "语音识别性能",
            "麦克风状态",
            "最近一次识别失败",
        ] {
            assert!(
                snap.text_y(title).is_some(),
                "性能统计页缺少卡片标题「{title}」"
            );
        }
        // 卡片顺序：使用时长 → 识别性能 → 麦克风状态 → 最近失败
        let ys: Vec<f32> = [
            "服务商使用时长与费用估算",
            "语音识别性能",
            "麦克风状态",
            "最近一次识别失败",
        ]
        .iter()
        .map(|t| snap.text_y(t).unwrap())
        .collect();
        assert!(
            ys.windows(2).all(|w| w[0] < w[1]),
            "四张卡片顺序不对：{ys:?}"
        );

        // 空状态：没有模型记录时有引导文字
        assert!(
            snap.texts
                .iter()
                .any(|t| t.s.contains("还没有模型使用记录")),
            "无模型数据时应显示合理空状态"
        );
        // 无错误记录时显示「暂无识别失败记录」
        assert!(
            snap.texts.iter().any(|t| t.s == "暂无识别失败记录"),
            "没有失败记录时应显示「暂无识别失败记录」"
        );
        // 空数据时识别成功率显示 —，不能编造 100% 或 0%
        assert!(
            snap.texts.iter().any(|t| t.s == "—"),
            "无数据时成功率/响应时间应显示 —"
        );
        // 服务商下拉默认显示「全部服务商」
        assert!(
            snap.texts.iter().any(|t| t.s.contains("全部服务商")),
            "服务商下拉应默认显示全部服务商"
        );
    }

    /// 页面刷新后数据正确：模型行、时长、单价、费用都按统计内容渲染；
    /// 切换服务商筛选只显示对应模型；未设单价显示「未设置」而不是 ¥0.000。
    #[test]
    fn perf_page_shows_model_rows_and_provider_filter() {
        let snap = probe_tab(
            Config::default(),
            580.0,
            1800.0,
            |shared| {
                shared.perf().record_session_with_chars(
                    Provider::Qwen,
                    "qwen-audio-3.1-asr-flash-streaming",
                    7_200_000,
                    perf::Outcome::Success,
                    Some(400),
                    Some(600),
                    120,
                );
                shared.perf().record_session_with_chars(
                    Provider::Qwen,
                    "qwen-audio-3.1-asr-flash-message",
                    1_800_000,
                    perf::Outcome::Success,
                    None,
                    None,
                    80,
                );
                shared
                    .perf()
                    .set_price(
                        Provider::Qwen,
                        "qwen-audio-3.1-asr-flash-streaming",
                        Some(2.0),
                    )
                    .unwrap();
                shared.perf().record_session_with_chars(
                    Provider::Doubao,
                    "seed-asr-realtime-2.0",
                    3_600_000,
                    perf::Outcome::Success,
                    None,
                    None,
                    50,
                );
            },
            Tab::Perf,
        );
        // 模型 ID 必须出现在表格里（按模型独立展示）
        assert!(
            snap.texts
                .iter()
                .any(|t| t.s == "qwen-audio-3.1-asr-flash-streaming"),
            "模型 ID 未显示"
        );
        assert!(
            snap.texts.iter().any(|t| t.s == "seed-asr-realtime-2.0"),
            "豆包模型未显示"
        );
        // 2 小时 × ¥2 = ¥4.000（三位小数，能看出小额花销差别）
        assert!(
            snap.texts.iter().any(|t| t.s == "¥4.000"),
            "7200 秒 × ¥2/小时 应显示 ¥4.000"
        );
        // 未设单价的模型：费用列显示「未设置」
        assert!(
            snap.texts.iter().any(|t| t.s == "未设置"),
            "未设单价应显示「未设置」"
        );
        // 汇总：总时长 = 7200+1800+3600 = 12600 秒 = 3 小时 30 分
        assert!(
            snap.texts.iter().any(|t| t.s == "3 小时 30 分"),
            "总累计语音时长应为 3 小时 30 分"
        );
        // 汇总卡片：已按主人要求删除「已设单价模型」「未设单价模型」，
        // 改为「累计识别条数」与「累计识别字数」
        for gone in ["已设单价模型", "未设单价模型"] {
            assert!(
                !snap.texts.iter().any(|t| t.s == gone),
                "「{gone}」信息卡片已删除，不应再出现"
            );
        }
        assert!(
            snap.texts.iter().any(|t| t.s == "累计识别条数"),
            "汇总缺少「累计识别条数」信息卡片"
        );
        assert!(
            snap.texts.iter().any(|t| t.s == "累计识别字数"),
            "汇总缺少「累计识别字数」信息卡片"
        );
        // 3 次成功识别共 3 条、120+80+50 = 250 字
        assert!(
            snap.texts.iter().any(|t| t.s == "3"),
            "累计识别条数应显示 3"
        );
        assert!(
            snap.texts.iter().any(|t| t.s == "250"),
            "累计识别字数应显示 250"
        );
        // 部分模型无单价：部分预估费用仍应显示 ≥ ¥4.000
        assert!(
            snap.texts.iter().any(|t| t.s == "≥ ¥4.000"),
            "部分模型无单价时应显示 ≥ ¥4.000 并标明部分预估"
        );
        // 识别性能：成功 3 次、成功率 100.0%
        assert!(
            snap.texts.iter().any(|t| t.s == "100.0%"),
            "三次成功应显示成功率 100.0%"
        );

        // 切到只看 Qwen：只显示 Qwen 的两个模型，豆包模型消失
        let snap_qwen = probe_with(
            Config::default(),
            580.0,
            1800.0,
            |shared| {
                shared.perf().record_session(
                    Provider::Qwen,
                    "qwen-model-x",
                    3_600_000,
                    perf::Outcome::Success,
                    None,
                    None,
                );
                shared.perf().record_session(
                    Provider::Doubao,
                    "seed-asr-realtime-2.0",
                    3_600_000,
                    perf::Outcome::Success,
                    None,
                    None,
                );
            },
            Tab::Perf,
            |app| app.perf_provider = Some(Provider::Qwen),
        );
        assert!(
            snap_qwen.texts.iter().any(|t| t.s == "qwen-model-x"),
            "选中千问后应显示千问的模型"
        );
        assert!(
            !snap_qwen
                .texts
                .iter()
                .any(|t| t.s == "seed-asr-realtime-2.0"),
            "选中千问后不应显示豆包的模型"
        );
    }

    /// 没有失败记录 → 「暂无识别失败记录」；有失败记录 → 展示时间/服务商/模型/原因，
    /// 且底层错误里带密钥时不能原样泄露到界面上。
    #[test]
    fn perf_page_shows_last_failure_and_never_leaks_secrets() {
        // 1) 有失败记录：通过 session 记账路径写入（脱敏后的原因）
        let snap = probe_tab(
            Config::default(),
            580.0,
            1800.0,
            |shared| {
                let mut cfg = Config::default();
                cfg.qwen.api_key = "sk-very-secret-key-999".into();
                let outcome = crate::session::test_failure_outcome(
                    &cfg,
                    "连接 ASR 服务超时（5 秒） sk-very-secret-key-999",
                );
                shared.perf().record_session(
                    Provider::Qwen,
                    "qwen-audio-3.1-asr-flash-streaming",
                    0,
                    outcome,
                    None,
                    None,
                );
            },
            Tab::Perf,
        );
        assert!(
            !snap.texts.iter().any(|t| t.s == "暂无识别失败记录"),
            "有失败记录时不应显示「暂无识别失败记录」"
        );
        assert!(
            snap.texts.iter().any(|t| t.s == "连接超时"),
            "失败原因应显示脱敏后的中文原因"
        );
        assert!(
            snap.texts
                .iter()
                .any(|t| t.s.contains("qwen-audio-3.1-asr-flash-streaming")),
            "失败记录应展示所用模型"
        );
        assert!(
            snap.texts.iter().any(|t| t.s.contains("千问 Qwen")),
            "失败记录应展示服务商"
        );
        for t in &snap.texts {
            assert!(
                !t.s.contains("sk-very-secret-key-999"),
                "界面泄露了 API Key：{:?}",
                t.s
            );
        }
    }

    /// 性能统计页在 580 与最窄 520 窗宽下都不能把面板撑宽，文字不能超出窗口。
    #[test]
    fn perf_page_never_overflows_narrow_window() {
        let cfg = Config::default();
        let probe_shared = |shared: &Shared| {
            shared.perf().record_session(
                Provider::Qwen,
                "qwen-audio-3.1-asr-flash-streaming",
                12_345_678,
                perf::Outcome::Success,
                Some(1234),
                Some(2345),
            );
            shared.perf().record_session(
                Provider::Tencent,
                "Hy-ASR",
                987_654,
                perf::Outcome::Success,
                Some(800),
                None,
            );
            shared
                .perf()
                .set_price(Provider::Tencent, "Hy-ASR", Some(12.345))
                .unwrap();
            shared.perf().record_session(
                Provider::Doubao,
                "seed-asr-realtime-2.0",
                5_000,
                perf::Outcome::Failure {
                    reason: "连接中断".into(),
                    explanation: "与语音服务的连接中断：".to_string()
                        + &"很长很长的错误说明".repeat(8),
                },
                None,
                None,
            );
        };
        for w in [580.0, 520.0] {
            let snap = probe_tab(cfg.clone(), w, 1800.0, probe_shared, Tab::Perf);
            let widest = snap.rects.iter().map(|r| r.w).fold(0.0f32, f32::max);
            assert!(
                widest <= w + 0.5,
                "{w} 宽下性能统计页有 {widest:.1} 宽的控件撑破面板"
            );
            for t in &snap.texts {
                assert!(
                    t.x >= 0.0 && t.x + t.w <= w - 4.0,
                    "{w} 宽下有文字超出窗口：{:?} x={:.1} right={:.1}",
                    t.s,
                    t.x,
                    t.x + t.w
                );
            }
        }
    }

    /// 麦克风状态：状态文字出现；未录音时明确写出「未在录音」，不能假装有实时音量。
    #[test]
    fn perf_page_mic_card_reports_state_honestly() {
        let snap = probe_tab(Config::default(), 580.0, 1800.0, |_| {}, Tab::Perf);
        assert!(
            snap.text_y("当前状态").is_some(),
            "麦克风卡片应有「当前状态」行"
        );
        assert!(
            snap.text_y("当前麦克风").is_some(),
            "麦克风卡片应显示当前麦克风"
        );
        assert!(
            snap.text_y("采样率 / 声道").is_some(),
            "麦克风卡片应显示采样率/声道"
        );
        assert!(
            snap.texts.iter().any(|t| t.s.contains("未在录音")),
            "空闲时应如实写明未在录音、读不到实时音量"
        );
        // 录音中：由快照的 mic_active + level 反映真实状态
        let snap_rec = probe_tab(
            Config::default(),
            580.0,
            1800.0,
            |shared| {
                shared.update(|s| {
                    s.recording = true;
                    s.mic_active = Some(audio::MicInfo {
                        label: "麦克风 (BY-CM1)".into(),
                        sample_rate: 48_000,
                        channels: 2,
                    });
                });
                shared.set_level_for_test(0.08);
            },
            Tab::Perf,
        );
        assert!(
            snap_rec
                .texts
                .iter()
                .any(|t| t.s.contains("麦克风 (BY-CM1)")),
            "录音中应显示实际设备名"
        );
        assert!(
            snap_rec.texts.iter().any(|t| t.s == "48000 Hz · 2 声道"),
            "应显示采样率与声道数"
        );
        assert!(
            snap_rec.texts.iter().any(|t| t.s == "正常"),
            "录音中且无故障时应显示正常"
        );

        // 麦克风被拔出 / 启动失败：快照里记了故障时，页面必须如实反映异常状态
        // （不依赖本机真实麦克风，纯界面渲染验证）
        let snap_fault = probe_tab(
            Config::default(),
            580.0,
            1800.0,
            |shared| {
                shared.update(|s| {
                    s.mic_fault = Some(audio::MicFault {
                        kind: audio::MicFaultKind::CaptureError,
                        message: "设备已断开".into(),
                    });
                });
            },
            Tab::Perf,
        );
        assert!(
            snap_fault.texts.iter().any(|t| t.s == "采集异常"),
            "麦克风采集中断时应显示「采集异常」"
        );
        assert!(
            snap_fault.texts.iter().any(|t| t.s.contains("设备已断开")),
            "要写出具体故障原因"
        );

        let snap_start_fail = probe_tab(
            Config::default(),
            580.0,
            1800.0,
            |shared| {
                shared.update(|s| {
                    s.mic_fault = Some(audio::MicFault {
                        kind: audio::MicFaultKind::StartFailed,
                        message: "设备被别的程序独占".into(),
                    });
                });
            },
            Tab::Perf,
        );
        assert!(
            snap_start_fail.texts.iter().any(|t| t.s == "启动失败"),
            "麦克风启动失败时应显示「启动失败」"
        );
    }

    /// 单价输入框可以编辑并保存：输入文字 -> 失焦提交 -> 统计里价格写入且费用立刻重算。
    #[test]
    fn perf_price_input_edits_and_saves() {
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let mut app = test_util::app(Config::default(), |shared| {
            shared.perf().record_session(
                Provider::Qwen,
                "model-a",
                3_600_000,
                perf::Outcome::Success,
                None,
                None,
            );
        });
        app.tab = Tab::Perf;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(580.0, 1600.0));
        let mut frame = |events: Vec<egui::Event>, time: f64| -> egui::FullOutput {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    app.ui(ui);
                },
            )
        };
        // 第一帧：找到 "model-a" 这段文字的左上角（用来推算同行的单价输入框位置）
        let first = frame(vec![], 0.0);
        let mut model_left: Option<Pos2> = None;
        fn walk(shape: &egui::Shape, out: &mut Option<Pos2>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(t) if t.galley.text() == "model-a" => {
                    // 记录文字左边缘 + 垂直中线
                    *out = Some(Pos2::new(t.pos.x, t.pos.y + t.galley.size().y / 2.0));
                }
                _ => {}
            }
        }
        for cs in &first.shapes {
            walk(&cs.shape, &mut model_left);
        }
        let model_left = model_left.expect("表格里应画出 model-a");
        // 单价输入框的位置按列宽公式算（与 perf_model_table 共用同一套常量）：
        // 窗口 580 − 中央面板左右内边距 16×2 − 卡片左右内边距 18×2 = 卡片内容宽 512
        let table_w = 580.0 - 16.0 * 2.0 - 18.0 * 2.0;
        let model_w = (table_w
            - (PERF_COL_PROVIDER_W
                + PERF_COL_DURATION_W
                + PERF_COL_PRICE_W
                + PERF_COL_COST_W
                + PERF_COL_GAP * 4.0))
            .max(48.0);
        let model_col_left = model_left.x - 1.0; // 文字左边即模型列左边缘（标签无额外缩进）
        let x_price = model_col_left + model_w + PERF_COL_GAP + PERF_COL_DURATION_W + PERF_COL_GAP;
        let field_w = PERF_COL_PRICE_W - 4.0;
        let input_center = Pos2::new(x_price + field_w / 2.0, model_left.y);
        // 先点一下聚焦
        let _ = frame(vec![egui::Event::PointerMoved(input_center)], 0.1);
        let _ = frame(
            vec![
                egui::Event::PointerButton {
                    pos: input_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
                egui::Event::PointerButton {
                    pos: input_center,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            0.2,
        );
        // 输入 "2.5"
        let _ = frame(vec![egui::Event::Text("2.5".into())], 0.3);
        // 点空白处失焦 -> 保存
        let _ = frame(vec![egui::Event::PointerMoved(Pos2::new(10.0, 10.0))], 0.4);
        let _ = frame(
            vec![egui::Event::PointerButton {
                pos: Pos2::new(10.0, 10.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }],
            0.5,
        );
        let _ = frame(
            vec![egui::Event::PointerButton {
                pos: Pos2::new(10.0, 10.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
            0.6,
        );
        let saved = app
            .shared
            .perf()
            .snapshot()
            .models
            .iter()
            .find(|m| m.model == "model-a")
            .and_then(|m| m.price_per_hour);
        assert_eq!(saved, Some(2.5), "输入 2.5 失焦后应保存单价");
        assert!(
            app.status
                .as_ref()
                .is_some_and(|s| s.ok && s.text.contains("单价已保存")),
            "保存成功要在状态栏提示：{:?}",
            app.status.as_ref().map(|s| &s.text)
        );
    }

    /// 服务商下拉栏真的能用鼠标切换：点开下拉 → 点「千问 Qwen」→ 只显示千问模型。
    #[test]
    fn perf_provider_dropdown_switches_with_mouse() {
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let mut app = test_util::app(Config::default(), |shared| {
            shared.perf().record_session(
                Provider::Qwen,
                "qwen-model-x",
                3_600_000,
                perf::Outcome::Success,
                None,
                None,
            );
            shared.perf().record_session(
                Provider::Doubao,
                "seed-asr-realtime-2.0",
                3_600_000,
                perf::Outcome::Success,
                None,
                None,
            );
        });
        app.tab = Tab::Perf;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(580.0, 1600.0));
        let ctx2 = ctx.clone();
        let run_frame =
            |app: &mut SettingsApp, events: Vec<egui::Event>, time: f64| -> egui::FullOutput {
                ctx2.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(time),
                        events,
                        ..Default::default()
                    },
                    |ui| app.ui(ui),
                )
            };
        fn find_text(shapes: &[egui::epaint::ClippedShape], target: &str) -> Option<Pos2> {
            fn walk(shape: &egui::Shape, target: &str, out: &mut Option<Pos2>) {
                match shape {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, target, out)),
                    egui::Shape::Text(t) if t.galley.text() == target => {
                        *out = Some(t.pos + t.galley.size() / 2.0);
                    }
                    _ => {}
                }
            }
            let mut out = None;
            for cs in shapes {
                walk(&cs.shape, target, &mut out);
            }
            out
        }
        let click = |pos: Pos2| -> Vec<egui::Event> {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ]
        };
        let first = run_frame(&mut app, vec![], 0.0);
        assert!(
            app.shared
                .perf()
                .snapshot()
                .models
                .iter()
                .any(|m| m.model == "seed-asr-realtime-2.0"),
            "初始应能查到豆包模型"
        );
        let combo_pos = find_text(&first.shapes, "全部服务商").expect("应画出服务商下拉当前值");
        let _ = run_frame(&mut app, click(combo_pos), 0.1);
        // 打开下拉后再跑两帧让弹窗稳定
        let _ = run_frame(&mut app, vec![], 0.2);
        let last = run_frame(&mut app, vec![], 0.3);
        let qwen_opt = find_text(&last.shapes, "千问 Qwen").expect("下拉弹窗里应有「千问 Qwen」");
        let _ = run_frame(&mut app, click(qwen_opt), 0.4);
        let _ = run_frame(&mut app, vec![], 0.5);
        assert_eq!(app.perf_provider, Some(Provider::Qwen), "点选后应切到千问");
        let shown = run_frame(&mut app, vec![], 0.6);
        assert!(
            find_text(&shown.shapes, "qwen-model-x").is_some(),
            "切到千问后应显示千问的模型"
        );
        assert!(
            find_text(&shown.shapes, "seed-asr-realtime-2.0").is_none(),
            "切到千问后不应显示豆包的模型"
        );
    }

    /// 选中的麦克风被拔出（空闲探测报 Missing）：麦克风卡片要显示「设备不可用」。
    #[test]
    fn perf_mic_card_shows_unavailable_when_selected_mic_missing() {
        let snap = probe_with(
            Config::default(),
            580.0,
            1800.0,
            |_| {},
            Tab::Perf,
            |app| {
                app.perf_mic_probe = Some(Err(audio::ProbeError::Missing));
                app.perf_mic_probed_for = Some(String::new());
            },
        );
        assert!(
            snap.texts.iter().any(|t| t.s == "设备不可用"),
            "选中的麦克风被拔出后应显示「设备不可用」"
        );
        assert!(
            snap.texts.iter().any(|t| t.s.contains("不在线")),
            "要说明设备不在线（已拔掉或被停用）"
        );
    }

    /// 信息卡片对称性：汇总四格 / 识别性能六格必须左右铺满、等宽等高、上下对齐。
    #[test]
    fn perf_info_cards_are_symmetric_and_aligned() {
        let p = Palette::of(false);
        let field_fill = p.field.to_array();
        let snap = probe_tab(
            Config::default(),
            580.0,
            1800.0,
            |shared| {
                shared.perf().record_session(
                    Provider::Qwen,
                    "model-a",
                    3_600_000,
                    perf::Outcome::Success,
                    Some(400),
                    Some(600),
                );
                shared
                    .perf()
                    .set_price(Provider::Qwen, "model-a", Some(2.0))
                    .unwrap();
            },
            Tab::Perf,
        );
        // 找出所有信息卡片格子（p.field 底色、宽度在 90..210 之间、高度 50..80）
        let mut cells: Vec<&RectI> = snap
            .rects
            .iter()
            .filter(|r| {
                r.fill == field_fill
                    && (90.0..=210.0).contains(&r.w)
                    && (50.0..=80.0).contains(&r.h)
            })
            .collect();
        assert!(
            cells.len() >= 10,
            "应画出汇总 4 格 + 识别性能 6 格，实际 {}",
            cells.len()
        );
        // 按行分组（y 相同 ±1），每行应等宽、左右对称、间隔相等
        cells.sort_by(|a, b| {
            a.y.partial_cmp(&b.y)
                .unwrap()
                .then(a.x.partial_cmp(&b.x).unwrap())
        });
        let mut rows: Vec<Vec<&RectI>> = Vec::new();
        for c in cells {
            if let Some(last) = rows.last_mut() {
                if (last[0].y - c.y).abs() < 1.0 {
                    last.push(c);
                    continue;
                }
            }
            rows.push(vec![c]);
        }
        for row in &rows {
            let w0 = row[0].w;
            let h0 = row[0].h;
            for c in row {
                assert!(
                    (c.w - w0).abs() < 0.75,
                    "同一行格子宽度不一致：{} vs {}（{:?}）",
                    c.w,
                    w0,
                    row
                );
                assert!((c.h - h0).abs() < 0.75, "同一行格子高度不一致");
                assert!((c.y - row[0].y).abs() < 0.75, "同一行格子顶边没对齐");
            }
            // 间距一致（相邻格子左边缘之差相等）
            if row.len() >= 2 {
                let step = row[1].x - row[0].x;
                for pair in row.windows(2) {
                    assert!(
                        ((pair[1].x - pair[0].x) - step).abs() < 0.75,
                        "同行格子间距不一致：{:?}",
                        row
                    );
                }
            }
        }
        // 4 格汇总行：左右边界应分别贴卡片内容区左右边缘
        let card = snap
            .rects
            .iter()
            .find(|r| r.fill == p.card.to_array() && r.w > 500.0 && r.w < 560.0 && r.h > 200.0)
            .expect("应画出性能统计卡片");
        let content_left = card.x + 18.0;
        let content_right = card.x + card.w - 18.0;
        let summary_row = rows.iter().find(|r| r.len() == 4).expect("应有 4 格汇总行");
        assert!(
            (summary_row[0].x - content_left).abs() < 1.5,
            "汇总第一格左边缘 {} 没贴齐内容区 {}",
            summary_row[0].x,
            content_left
        );
        let last = summary_row.last().unwrap();
        assert!(
            ((last.x + last.w) - content_right).abs() < 2.0,
            "汇总最后一格右边缘 {} 没贴齐内容区 {}",
            last.x + last.w,
            content_right
        );
    }

    /// 模型行是单行五列（服务商 | 模型 | 累计使用时长 | 每小时价格 | 预估费用），
    /// 同行内容在同一水平线上、列左对齐到同一套 x 坐标，右侧贴齐内容区右边。
    #[test]
    fn perf_model_row_is_single_line_and_aligned() {
        let p = Palette::of(false);
        let snap = probe_tab(
            Config::default(),
            580.0,
            1800.0,
            |shared| {
                shared.perf().record_session(
                    Provider::Doubao,
                    "seed-asr-realtime-2.0",
                    44_000,
                    perf::Outcome::Success,
                    None,
                    None,
                );
                shared
                    .perf()
                    .set_price(Provider::Doubao, "seed-asr-realtime-2.0", Some(1.0))
                    .unwrap();
            },
            Tab::Perf,
        );
        let provider = snap
            .texts
            .iter()
            .find(|t| t.s == "豆包 Doubao")
            .expect("模型行应有服务商短名");
        let model = snap
            .texts
            .iter()
            .find(|t| t.s == "seed-asr-realtime-2.0")
            .expect("模型行应有模型 ID");
        let dur = snap
            .texts
            .iter()
            .find(|t| t.s == "44 秒" && (t.y - provider.y).abs() < 40.0)
            .expect("模型行应有累计时长");
        let cost = snap
            .texts
            .iter()
            .find(|t| t.s.starts_with("¥0.01") && (t.y - provider.y).abs() < 40.0)
            .expect("模型行应有预估费用");
        // 同一水平中线（不同字号高度略有差异，中心对齐允许 3px）
        let center = |t: &Text| t.y + t.h / 2.0;
        let c0 = center(provider);
        for (name, t) in [("模型", model), ("时长", dur), ("费用", cost)] {
            assert!(
                (center(t) - c0).abs() <= 3.0,
                "{name} 与服务商不在同一水平线：{} vs {}",
                center(t),
                c0
            );
        }
        // 从左到右顺序：服务商 < 模型 < 时长 < 费用
        assert!(
            provider.x < model.x && model.x < dur.x && dur.x < cost.x,
            "列顺序不对"
        );
        // 模型列与服务商列在同一行：模型列左边缘 = 服务商左边缘 + 服务商列宽 + 列距
        assert!(
            ((model.x - provider.x) - (PERF_COL_PROVIDER_W + PERF_COL_GAP)).abs() < 1.5,
            "模型列没有紧跟在服务商列后：{} vs {}",
            model.x,
            provider.x
        );
        // 右侧：预估费用那列应贴近卡片内容区右边（右边缘不超过内容区右边界）
        let card = snap
            .rects
            .iter()
            .find(|r| r.fill == p.card.to_array() && r.w > 500.0 && r.w < 560.0 && r.h > 200.0)
            .expect("应画出性能统计卡片");
        let content_right = card.x + card.w - 18.0;
        assert!(
            cost.x + cost.w <= content_right + 1.0,
            "预估费用超出内容区右边：{} vs {}",
            cost.x + cost.w,
            content_right
        );
        // 输入框（p.field 底色的小矩形）应落在「时长」与「费用」之间
        let input = snap
            .rects
            .iter()
            .find(|r| {
                r.fill == p.field.to_array()
                    && (65.0..=85.0).contains(&r.w)
                    && (28.0..=34.0).contains(&r.h)
                    && r.x > 200.0
            })
            .expect("模型行应有单价输入框");
        assert!(
            dur.x < input.x && input.x < cost.x,
            "单价输入框应在时长与费用之间：dur={} input={} cost={}",
            dur.x,
            input.x,
            cost.x
        );
        // 输入框右边缘与费用列靠近（只隔一个列距）
        assert!(
            ((cost.x - (input.x + input.w)) - PERF_COL_GAP).abs() < 8.0,
            "费用列应紧跟单价输入框：{} vs {}",
            cost.x,
            input.x + input.w
        );
        // 汇总四项在同行也等宽：由 perf_info_cards_are_symmetric_and_aligned 覆盖
    }

    /// 两张统计卡片里都有「日 / 周 / 月 / 全部」四段选择框：等宽等高、右边缘贴卡片内容区右边，
    /// 两张卡片位置完全一致、上下对称，默认选中「全部」，最窄 520 宽也不会被挤出卡片。
    #[test]
    fn perf_scope_row_has_four_time_ranges_and_is_symmetric() {
        let p = Palette::of(false);
        let card_fill = p.card.to_array();
        let field_fill = p.field.to_array();
        let accent_fill = tint_over(p.card, p.accent).to_array();
        let labels = ["日", "周", "月", "全部"];
        for w in [640.0_f32, 580.0, 520.0] {
            let snap = probe_tab(
                Config::default(),
                w,
                1800.0,
                |shared| {
                    shared.perf().record_session(
                        Provider::Qwen,
                        "qwen-a",
                        3_600_000,
                        perf::Outcome::Success,
                        Some(100),
                        Some(200),
                    );
                },
                Tab::Perf,
            );
            let mut cards: Vec<&RectI> = snap
                .rects
                .iter()
                .filter(|r| r.fill == card_fill && r.w > 400.0 && r.h > 200.0)
                .collect();
            cards.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap());
            assert!(
                cards.len() >= 2,
                "{w} 宽下应至少有两张统计卡片，实际 {}",
                cards.len()
            );
            let mut rows_x: Vec<Vec<f32>> = Vec::new();
            for card in &cards[..2] {
                let content_right = card.x + card.w - 18.0;
                let mut segs: Vec<&RectI> = snap
                    .rects
                    .iter()
                    .filter(|r| {
                        (r.fill == field_fill || r.fill == accent_fill)
                            && (45.0..=90.0).contains(&r.w)
                            && (28.0..=34.0).contains(&r.h)
                            && r.x >= card.x
                            && r.x + r.w <= card.x + card.w
                            && r.y >= card.y
                            && r.y <= card.y + 160.0
                    })
                    .collect();
                segs.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap());
                assert_eq!(
                    segs.len(),
                    4,
                    "{w} 宽卡片 y={} 应有日/周/月/全部 4 个选择框，实际 {:?}",
                    card.y,
                    segs.iter().map(|r| (r.x, r.w)).collect::<Vec<_>>()
                );
                // 等宽、同高、同一水平线
                let w0 = segs[0].w;
                let h0 = segs[0].h;
                let gap0 = segs[1].x - (segs[0].x + segs[0].w);
                for (i, r) in segs.iter().enumerate() {
                    assert!(
                        (r.w - w0).abs() < 0.75,
                        "{w} 宽下四段不等宽：{} vs {}",
                        r.w,
                        w0
                    );
                    assert!((r.h - h0).abs() < 0.75, "{w} 宽下四段不等高");
                    assert!((r.y - segs[0].y).abs() < 1.0, "{w} 宽下四段不在同一行");
                    if i > 0 {
                        let gap = r.x - (segs[i - 1].x + segs[i - 1].w);
                        assert!(
                            (gap - gap0).abs() < 1.0,
                            "{w} 宽下四段间距不一致：{gap} vs {gap0}"
                        );
                    }
                }
                // 右边缘贴齐卡片内容区右边（与下方汇总格右边缘同一列）
                let right = segs[3].x + segs[3].w;
                assert!(
                    (right - content_right).abs() <= 1.5,
                    "{w} 宽下时间范围控件右边缘 {right:.1} 没贴齐内容区右边 {content_right:.1}"
                );
                // 默认选中「全部」（最后一段高亮），其余为普通底色
                assert_eq!(segs[3].fill, accent_fill, "{w} 宽下「全部」应默认选中");
                assert!(
                    segs[..3].iter().all(|r| r.fill == field_fill),
                    "{w} 宽下日/周/月不应高亮"
                );
                // 每段文字都落在自己的框里
                for (i, label) in labels.iter().enumerate() {
                    let seg = segs[i];
                    let cx = seg.x + seg.w / 2.0;
                    let cy = seg.y + seg.h / 2.0;
                    let hit = snap.texts.iter().any(|t| {
                        t.s == *label
                            && (t.x + t.w / 2.0 - cx).abs() <= 2.0
                            && (t.y + t.h / 2.0 - cy).abs() <= 3.0
                    });
                    assert!(hit, "{w} 宽下「{label}」文字不在第 {} 个选择框里", i + 1);
                }
                rows_x.push(segs.iter().map(|r| r.x).collect());
            }
            // 两张卡片的四段控件横坐标完全一致（上下对称）
            for i in 0..4 {
                assert!(
                    (rows_x[0][i] - rows_x[1][i]).abs() <= 0.75,
                    "{w} 宽下两张卡片第 {} 段没对齐：{} vs {}",
                    i + 1,
                    rows_x[0][i],
                    rows_x[1][i]
                );
            }
        }
    }

    /// 汇总第一格标题与识别性能说明跟着所选时间范围变，口径一眼看清。
    #[test]
    fn perf_summary_title_follows_selected_time_range() {
        for (range, title) in [
            (TimeRange::Day, "近 24 小时时长"),
            (TimeRange::Week, "近 7 天时长"),
            (TimeRange::Month, "近 30 天时长"),
            (TimeRange::All, "总累计语音时长"),
        ] {
            let snap = probe_with(
                Config::default(),
                580.0,
                1800.0,
                |_| {},
                Tab::Perf,
                |app| {
                    app.perf_range = range;
                    app.perf_recog_range = range;
                },
            );
            assert!(
                snap.texts.iter().any(|t| t.s == title),
                "选中「{}」时汇总标题应为「{title}」",
                range.label()
            );
            assert!(
                snap.texts.iter().any(|t| t.s.contains(range.hint())),
                "选中「{}」时应写出范围说明「{}」",
                range.label(),
                range.hint()
            );
        }
    }

    /// 用鼠标点时间范围：两张卡片互不影响，「日」与「月」都能切换并刷新文案。
    #[test]
    fn perf_time_range_switches_with_mouse_independently() {
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let mut app = test_util::app(Config::default(), |shared| {
            shared.perf().record_session(
                Provider::Qwen,
                "qwen-model-x",
                3_600_000,
                perf::Outcome::Success,
                Some(100),
                Some(200),
            );
        });
        app.tab = Tab::Perf;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(580.0, 1800.0));
        let ctx2 = ctx.clone();
        let run_frame =
            |app: &mut SettingsApp, events: Vec<egui::Event>, time: f64| -> egui::FullOutput {
                ctx2.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(time),
                        events,
                        ..Default::default()
                    },
                    |ui| app.ui(ui),
                )
            };
        fn find_all(shapes: &[egui::epaint::ClippedShape], target: &str) -> Vec<Pos2> {
            fn walk(shape: &egui::Shape, target: &str, out: &mut Vec<Pos2>) {
                match shape {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, target, out)),
                    egui::Shape::Text(t) if t.galley.text() == target => {
                        out.push(t.pos + t.galley.size() / 2.0);
                    }
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for cs in shapes {
                walk(&cs.shape, target, &mut out);
            }
            out
        }
        let click = |pos: Pos2| -> Vec<egui::Event> {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ]
        };
        let first = run_frame(&mut app, vec![], 0.0);
        assert_eq!(app.perf_range, TimeRange::All);
        assert_eq!(app.perf_recog_range, TimeRange::All);
        // 最上面的「日」属于「服务商使用时长与费用」卡片
        let mut days = find_all(&first.shapes, "日");
        days.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap());
        assert!(days.len() >= 2, "两张卡片都应有「日」选择框");
        let _ = run_frame(&mut app, click(days[0]), 0.1);
        let second = run_frame(&mut app, vec![], 0.2);
        assert_eq!(
            app.perf_range,
            TimeRange::Day,
            "点第一张卡片的「日」应切换使用时长范围"
        );
        assert_eq!(
            app.perf_recog_range,
            TimeRange::All,
            "第一张卡片的时间范围不能影响识别性能卡片"
        );
        assert!(
            find_all(&second.shapes, "近 24 小时时长").len() == 1,
            "切到「日」后汇总第一格标题应为「近 24 小时时长」"
        );
        // 下面那个「月」属于「语音识别性能」卡片
        let mut months = find_all(&second.shapes, "月");
        months.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap());
        assert!(months.len() >= 2, "两张卡片都应有「月」选择框");
        let _ = run_frame(&mut app, click(months[months.len() - 1]), 0.3);
        let third = run_frame(&mut app, vec![], 0.4);
        assert_eq!(
            app.perf_recog_range,
            TimeRange::Month,
            "点第二张卡片的「月」应切换识别性能范围"
        );
        assert_eq!(
            app.perf_range,
            TimeRange::Day,
            "识别性能卡片的时间范围不能影响使用时长卡片"
        );
        assert!(
            find_all(&third.shapes, "近 24 小时时长").len() == 1,
            "使用时长卡片仍应保持「日」"
        );
        fn any_text_contains(shapes: &[egui::epaint::ClippedShape], needle: &str) -> bool {
            fn walk(shape: &egui::Shape, needle: &str) -> bool {
                match shape {
                    egui::Shape::Vec(v) => v.iter().any(|s| walk(s, needle)),
                    egui::Shape::Text(t) => t.galley.text().contains(needle),
                    _ => false,
                }
            }
            shapes.iter().any(|cs| walk(&cs.shape, needle))
        }
        assert!(
            any_text_contains(&third.shapes, "近 30 天的数据"),
            "识别性能卡片切到「月」后，说明文字应写「近 30 天的数据」"
        );
    }

    /// 识别性能卡片自带服务商下拉，默认选中当前正在使用的服务商，切换后数据随之变化。
    #[test]
    fn perf_recognize_card_has_provider_selector() {
        let cfg = Config {
            provider: Provider::Qwen,
            ..Config::default()
        };
        let snap = probe_with(
            cfg,
            580.0,
            1800.0,
            |shared| {
                // Qwen：2 次成功 1 次失败；Doubao：1 次成功 0 次失败
                shared.perf().record_session(
                    Provider::Qwen,
                    "qwen-a",
                    1000,
                    perf::Outcome::Success,
                    Some(100),
                    Some(200),
                );
                shared.perf().record_session(
                    Provider::Qwen,
                    "qwen-a",
                    1000,
                    perf::Outcome::Success,
                    Some(300),
                    Some(400),
                );
                shared.perf().record_session(
                    Provider::Qwen,
                    "qwen-a",
                    1000,
                    perf::Outcome::Failure {
                        reason: "r".into(),
                        explanation: "e".into(),
                    },
                    None,
                    None,
                );
                shared.perf().record_session(
                    Provider::Doubao,
                    "seed-asr-realtime-2.0",
                    1000,
                    perf::Outcome::Success,
                    Some(500),
                    Some(600),
                );
            },
            Tab::Perf,
            |_| {},
        );
        // 识别性能卡片里的下拉默认显示当前服务商（千问 Qwen）
        let qwen_labels = snap.texts.iter().filter(|t| t.s == "千问 Qwen").count();
        assert!(
            qwen_labels >= 1,
            "识别性能卡片应显示当前服务商「千问 Qwen」下拉"
        );
        // 当前服务商（Qwen）的数据：66.7% 成功率、200ms 首次、300ms 最终
        assert!(
            snap.texts.iter().any(|t| t.s == "66.7%"),
            "千问 2 成功 1 失败 → 成功率 66.7%"
        );
        assert!(
            snap.texts.iter().any(|t| t.s == "200 毫秒"),
            "千问成功任务平均首次响应 = (100+300)/2 = 200 毫秒"
        );
        assert!(
            snap.texts.iter().any(|t| t.s == "300 毫秒"),
            "千问成功任务平均最终响应 = (200+400)/2 = 300 毫秒"
        );
        // 不显示豆包的数据（500 毫秒）
        assert!(
            !snap.texts.iter().any(|t| t.s == "500 毫秒"),
            "选中千问时不应把豆包数据混进来"
        );

        // 切到全部服务商：合计 3 成功 1 失败 = 75.0%，平均首次 = (100+300+500)/3 = 300 毫秒
        let snap_all = probe_with(
            Config {
                provider: Provider::Qwen,
                ..Config::default()
            },
            580.0,
            1800.0,
            |shared| {
                shared.perf().record_session(
                    Provider::Qwen,
                    "qwen-a",
                    1000,
                    perf::Outcome::Success,
                    Some(100),
                    Some(200),
                );
                shared.perf().record_session(
                    Provider::Qwen,
                    "qwen-a",
                    1000,
                    perf::Outcome::Success,
                    Some(300),
                    Some(400),
                );
                shared.perf().record_session(
                    Provider::Qwen,
                    "qwen-a",
                    1000,
                    perf::Outcome::Failure {
                        reason: "r".into(),
                        explanation: "e".into(),
                    },
                    None,
                    None,
                );
                shared.perf().record_session(
                    Provider::Doubao,
                    "seed-asr-realtime-2.0",
                    1000,
                    perf::Outcome::Success,
                    Some(500),
                    Some(600),
                );
            },
            Tab::Perf,
            |app| app.perf_recog_provider = Some(None),
        );
        assert!(
            snap_all.texts.iter().any(|t| t.s == "75.0%"),
            "全部服务商成功率应为 75.0%"
        );
        assert!(
            snap_all.texts.iter().any(|t| t.s == "300 毫秒"),
            "全部服务商平均首次响应应为 300 毫秒"
        );
    }

    // —— 全部清除 / 设备互联紧凑排版测试 ——

    /// 性能统计页两张卡片各有一个「全部清除」按钮，位于各自「全部」时间按钮上方；
    /// 点哪张卡片的按钮只清哪张卡片的数据，并且必须先经过弹窗确认（点取消不清）。
    #[test]
    fn perf_clear_buttons_position_and_confirm_flow() {
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let mut app = test_util::app(Config::default(), |shared| {
            shared.perf().record_session_with_chars(
                Provider::Qwen,
                "qwen-a",
                3_600_000,
                perf::Outcome::Success,
                Some(100),
                Some(200),
                30,
            );
            shared.perf().record_session_with_chars(
                Provider::Qwen,
                "qwen-a",
                0,
                perf::Outcome::Failure {
                    reason: "连接中断".into(),
                    explanation: "连接断开".into(),
                },
                None,
                None,
                0,
            );
        });
        app.tab = Tab::Perf;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(580.0, 1800.0));
        let ctx2 = ctx.clone();
        let run_frame =
            |app: &mut SettingsApp, events: Vec<egui::Event>, time: f64| -> egui::FullOutput {
                ctx2.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(time),
                        events,
                        ..Default::default()
                    },
                    |ui| app.ui(ui),
                )
            };
        fn find_all(shapes: &[egui::epaint::ClippedShape], target: &str) -> Vec<Pos2> {
            fn walk(shape: &egui::Shape, target: &str, out: &mut Vec<Pos2>) {
                match shape {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, target, out)),
                    egui::Shape::Text(t) if t.galley.text() == target => {
                        out.push(t.pos + t.galley.size() / 2.0);
                    }
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for cs in shapes {
                walk(&cs.shape, target, &mut out);
            }
            out
        }
        fn any_text_contains(shapes: &[egui::epaint::ClippedShape], needle: &str) -> bool {
            fn walk(shape: &egui::Shape, needle: &str) -> bool {
                match shape {
                    egui::Shape::Vec(v) => v.iter().any(|s| walk(s, needle)),
                    egui::Shape::Text(t) => t.galley.text().contains(needle),
                    _ => false,
                }
            }
            shapes.iter().any(|cs| walk(&cs.shape, needle))
        }
        let click = |pos: Pos2| -> Vec<egui::Event> {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ]
        };
        let nearest_center = |mut v: Vec<Pos2>| -> Pos2 {
            v.sort_by(|a, b| {
                let d = |p: &Pos2| (p.x - 290.0).abs() + (p.y - 900.0).abs();
                d(a).partial_cmp(&d(b)).unwrap()
            });
            v[0]
        };

        // 第一帧：两张卡片各有「全部清除」，且都在各自「全部」时间按钮上方
        let first = run_frame(&mut app, vec![], 0.0);
        let mut clears = find_all(&first.shapes, "全部清除");
        clears.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap());
        assert_eq!(clears.len(), 2, "两张统计卡片应各有一个「全部清除」按钮");
        let mut alls = find_all(&first.shapes, "全部");
        alls.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap());
        assert!(alls.len() >= 2, "两张卡片都应有「全部」时间按钮");
        for i in 0..2 {
            assert!(
                clears[i].y < alls[i].y,
                "第 {} 张卡片的「全部清除」应在「全部」按钮上方：clear y={:.1} all y={:.1}",
                i + 1,
                clears[i].y,
                alls[i].y
            );
        }

        // 点第二张卡片的「全部清除」→ 弹确认框（Modal 需要一帧定尺寸，下一帧才画出来）
        let _ = run_frame(&mut app, click(clears[1]), 0.1);
        let _ = run_frame(&mut app, vec![], 0.2);
        let modal = run_frame(&mut app, vec![], 0.3);
        assert!(
            any_text_contains(&modal.shapes, "清空语音识别性能数据？"),
            "点第二张卡片的全部清除应弹出确认框"
        );
        assert_eq!(
            app.shared.perf().snapshot().successes,
            1,
            "确认前不能清数据"
        );
        // 点弹窗里的「全部清除」（屏幕中心附近）确认 → 只清识别性能
        let modal_clear = nearest_center(find_all(&modal.shapes, "全部清除"));
        let _ = run_frame(&mut app, click(modal_clear), 0.4);
        let _ = run_frame(&mut app, vec![], 0.5);
        let snap = app.shared.perf().snapshot();
        assert_eq!(snap.successes, 0, "识别性能的成功次数应清空");
        assert_eq!(snap.failures, 0, "识别性能的失败次数应清空");
        assert!(
            snap.last_failure.is_none(),
            "最近失败记录应随识别性能一起清空"
        );
        let qwen = snap
            .models
            .iter()
            .find(|m| m.model == "qwen-a")
            .expect("使用统计不能被识别性能清除影响");
        assert_eq!(qwen.audio_ms, 3_600_000);
        assert_eq!(qwen.messages, 2);
        assert_eq!(qwen.chars, 30);

        // 点第一张卡片的「全部清除」→ 弹确认框 → 取消：数据保持不变
        let frame = run_frame(&mut app, vec![], 0.6);
        let mut clears = find_all(&frame.shapes, "全部清除");
        clears.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap());
        let _ = run_frame(&mut app, click(clears[0]), 0.7);
        let _ = run_frame(&mut app, vec![], 0.8);
        let modal = run_frame(&mut app, vec![], 0.9);
        assert!(
            any_text_contains(&modal.shapes, "清空使用时长与费用数据？"),
            "点第一张卡片的全部清除应弹出确认框"
        );
        let cancel = nearest_center(find_all(&modal.shapes, "取消"));
        let _ = run_frame(&mut app, click(cancel), 1.0);
        let _ = run_frame(&mut app, vec![], 1.1);
        assert!(
            !app.shared.perf().snapshot().models.is_empty(),
            "点取消不能清空使用统计"
        );

        // 再点第一张卡片「全部清除」→ 确认：使用统计清空
        let frame = run_frame(&mut app, vec![], 1.2);
        let mut clears = find_all(&frame.shapes, "全部清除");
        clears.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap());
        let _ = run_frame(&mut app, click(clears[0]), 1.3);
        let _ = run_frame(&mut app, vec![], 1.4);
        let modal = run_frame(&mut app, vec![], 1.5);
        let modal_clear = nearest_center(find_all(&modal.shapes, "全部清除"));
        let _ = run_frame(&mut app, click(modal_clear), 1.6);
        let _ = run_frame(&mut app, vec![], 1.7);
        let snap = app.shared.perf().snapshot();
        assert!(snap.models.is_empty(), "使用时长、单价、条数/字数应清空");
        assert_eq!(
            snap.successes, 0,
            "识别性能不受使用统计清除影响（此前已清空）"
        );
    }

    /// 设备互联页信息压缩成两列对齐行：本机设备两行、WebDAV 同步状态两行；
    /// 设备配对区左右两列并排；已配对设备压成紧凑两行卡片。
    #[test]
    fn p2p_and_webdav_rows_are_compacted_into_aligned_two_columns() {
        use crate::clipboard_sync::{DisplayView, PairMessage, PeerRow};
        use crate::webdav::ContentKind;
        let now_unix = unix_now();
        for w in [580.0_f32, 520.0] {
            let snap = probe_with(
                Config::default(),
                w,
                2400.0,
                |_| {},
                Tab::P2P,
                |app| {
                    let mut s = SyncSnapshot::initial(true, "我的电脑".into());
                    s.phase = SyncPhase::Running;
                    s.local_did = Some("0123456789abcdef0123456789abcdef".into());
                    s.listening = true;
                    s.local_port = Some(47823);
                    s.peers.push(PeerRow {
                        did: "abcdef0123456789abcdef0123456789".into(),
                        name: "23013RK75C".into(),
                        state: PeerConnectivity::Online,
                        last_addr: Some("192.168.1.62:47821".into()),
                        last_seen: Some(now_unix - 9 * 3600),
                        since: None,
                    });
                    s.pairing.display = Some(DisplayView {
                        code: "482 719".into(),
                        started: Instant::now(),
                        port: 47823,
                    });
                    s.pairing.message = Some(PairMessage {
                        text: "已生成配对码，等待手机输入".into(),
                        ok: true,
                    });
                    app.clipboard_sync.set_snapshot_for_tests(s);
                    let mut d = WebdavSnapshot::initial(true, true);
                    d.phase = WebdavPhase::Connected;
                    d.last_sync_time = Some("2026-12-24 04:10:05".into());
                    d.last_sync_result = Some("同步成功".into());
                    d.last_sync_ok = Some(true);
                    d.last_content = Some(ContentKind::Text);
                    app.webdav_sync.set_snapshot_for_tests(d);
                },
            );
            let find = |text: &str| {
                snap.texts
                    .iter()
                    .find(|t| t.s == text)
                    .unwrap_or_else(|| panic!("{w} 宽时缺少文本「{text}」"))
            };
            // 同一行的两列：y 相同 ±2，左列 x < 右列 x
            for (left, right) in [
                ("设备名称：", "本机设备 ID："),
                ("同步状态：", "监听状态："),
                ("连接状态：", "最近同步时间："),
                ("最近同步结果：", "最近同步内容："),
            ] {
                let l = find(left);
                let r = find(right);
                assert!(
                    (l.y - r.y).abs() < 2.0,
                    "{w} 宽时「{left}」与「{right}」应在同一行：y={:.1} vs {:.1}",
                    l.y,
                    r.y
                );
                assert!(l.x < r.x, "{w} 宽时「{left}」应在左列、「{right}」应在右列");
            }
            // 右列标签 x 严格对齐（两列等宽）
            let col2: Vec<f32> = [
                "本机设备 ID：",
                "监听状态：",
                "最近同步时间：",
                "最近同步内容：",
            ]
            .iter()
            .map(|s| find(s).x)
            .collect();
            assert!(
                col2.iter().all(|x| (x - col2[0]).abs() < 0.75),
                "{w} 宽时右列标签未对齐：{col2:?}"
            );
            // 设备配对两列并排
            let left_title = find("电脑生成配对码");
            let right_title = find("输入手机显示的配对码");
            assert!(
                (left_title.y - right_title.y).abs() < 2.0,
                "{w} 宽时配对区两列应顶边对齐"
            );
            assert!(left_title.x < right_title.x);
            assert!(
                snap.texts.iter().any(|t| t.s == "482 719"),
                "{w} 宽时生成的配对码应显示"
            );
            // 最近同步时间在常规与最窄窗口下都必须完整显示（不被截断成 …）
            assert!(
                snap.texts
                    .iter()
                    .any(|t| t.s.contains("2026-12-24 04:10:05")),
                "{w} 宽时「最近同步时间」被截断"
            );
            // 已配对设备卡片：名称第一行、详情第二行、解除按钮与名称同一行
            let name = find("23013RK75C");
            let detail = snap
                .texts
                .iter()
                .find(|t| t.s.contains("设备 ID：") && t.s.contains("最近连接："))
                .unwrap_or_else(|| panic!("{w} 宽时已配对设备应有紧凑详情行"));
            assert!(detail.y > name.y, "{w} 宽时详情应在设备名下一行");
            let unfriend = snap
                .texts
                .iter()
                .find(|t| t.s == "解除配对")
                .unwrap_or_else(|| panic!("{w} 宽时应有解除配对按钮"));
            assert!(
                (unfriend.y + unfriend.h / 2.0 - (name.y + name.h / 2.0)).abs() < 4.0,
                "{w} 宽时解除配对按钮应与设备名同一行"
            );
            // 文字与控件都不能超出窗口
            for t in &snap.texts {
                assert!(
                    t.x >= 0.0 && t.x + t.w <= w - 4.0 + 0.5,
                    "{w} 宽时文字超出窗口：{:?} x={:.1} w={:.1}",
                    t.s,
                    t.x,
                    t.w
                );
            }
            let widest = snap.rects.iter().map(|r| r.w).fold(0.0f32, f32::max);
            assert!(widest <= w + 0.5, "{w} 宽时控件把面板撑宽了：{widest}");
        }
    }

    /// 已配对设备卡片：点「解除配对」原地变成「确认解除 / 取消」，点取消恢复；不会一碰就删。
    #[test]
    fn peer_remove_button_asks_for_confirmation_in_place() {
        use crate::clipboard_sync::PeerRow;
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let mut app = test_util::app(Config::default(), |_| {});
        let did = "abcdef0123456789abcdef0123456789";
        let mut s = SyncSnapshot::initial(true, "我的电脑".into());
        s.phase = SyncPhase::Running;
        s.peers.push(PeerRow {
            did: did.into(),
            name: "23013RK75C".into(),
            state: PeerConnectivity::Online,
            last_addr: None,
            last_seen: None,
            since: None,
        });
        app.clipboard_sync.set_snapshot_for_tests(s);
        app.tab = Tab::P2P;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(580.0, 2400.0));
        let ctx2 = ctx.clone();
        let run_frame =
            |app: &mut SettingsApp, events: Vec<egui::Event>, time: f64| -> egui::FullOutput {
                ctx2.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(time),
                        events,
                        ..Default::default()
                    },
                    |ui| app.ui(ui),
                )
            };
        fn find_text(shapes: &[egui::epaint::ClippedShape], target: &str) -> Option<Pos2> {
            fn walk(shape: &egui::Shape, target: &str, out: &mut Option<Pos2>) {
                match shape {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, target, out)),
                    egui::Shape::Text(t) if t.galley.text() == target => {
                        *out = Some(t.pos + t.galley.size() / 2.0);
                    }
                    _ => {}
                }
            }
            let mut out = None;
            for cs in shapes {
                walk(&cs.shape, target, &mut out);
            }
            out
        }
        let click = |pos: Pos2| -> Vec<egui::Event> {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ]
        };

        let first = run_frame(&mut app, vec![], 0.0);
        let btn = find_text(&first.shapes, "解除配对").expect("已配对设备应有「解除配对」按钮");
        let _ = run_frame(&mut app, click(btn), 0.1);
        let second = run_frame(&mut app, vec![], 0.2);
        assert_eq!(
            app.p2p_remove_confirm.as_deref(),
            Some(did),
            "点解除配对只进入确认态，不能直接删"
        );
        assert!(
            find_text(&second.shapes, "确认解除").is_some(),
            "原地应出现「确认解除」"
        );
        let cancel = find_text(&second.shapes, "取消").expect("确认态应有「取消」");
        let _ = run_frame(&mut app, click(cancel), 0.3);
        let third = run_frame(&mut app, vec![], 0.4);
        assert!(app.p2p_remove_confirm.is_none(), "点取消应退出确认态");
        assert!(find_text(&third.shapes, "解除配对").is_some());
        assert!(find_text(&third.shapes, "确认解除").is_none());
    }

    /// 品牌名：腾讯云的 AI 模型品牌是混元——语音服务下拉显示「混元 (腾讯云)」，
    /// 性能统计两张卡片的下拉显示「混元 Hunyuan」，识别选项页卡片标题显示「混元专属设置」。
    #[test]
    fn tencent_brand_names_show_in_provider_dropdowns() {
        let cfg = Config {
            provider: Provider::Tencent,
            ..Config::default()
        };
        let service = probe_tab(cfg.clone(), 580.0, 1500.0, |_| {}, Tab::Service);
        assert!(
            service.texts.iter().any(|t| t.s == "混元 (腾讯云)"),
            "语音服务服务商下拉应显示「混元 (腾讯云)」"
        );
        assert!(
            !service.texts.iter().any(|t| t.s == "腾讯云"),
            "不应再把服务商名称写成「腾讯云」"
        );
        let options = probe_tab(cfg.clone(), 580.0, 1500.0, |_| {}, Tab::Options);
        assert!(
            options.texts.iter().any(|t| t.s == "混元专属设置"),
            "识别选项页的专属设置卡片应显示「混元专属设置」"
        );
        let perf = probe_with(
            cfg,
            580.0,
            1800.0,
            |_| {},
            Tab::Perf,
            |app| {
                app.perf_provider = Some(Provider::Tencent);
            },
        );
        let shown = perf.texts.iter().filter(|t| t.s == "混元 Hunyuan").count();
        assert!(
            shown >= 2,
            "性能统计两张卡片的下拉都应显示「混元 Hunyuan」，实际 {shown} 处"
        );
        assert!(
            !perf.texts.iter().any(|t| t.s == "腾讯云 Tencent"),
            "性能统计不应再显示旧名称「腾讯云 Tencent」"
        );
    }

    /// 点「测试识别」前会把未保存的配置同步给会话线程：必须和点「保存」一样去掉首尾空白，
    /// 否则粘贴进来带空格/换行的密钥或地址能通过校验，会话线程却拿着带空白的串去建连。
    #[test]
    fn test_recognize_path_trims_pasted_credentials_for_session() {
        let mut app = test_util::app(full_cfg(), |_| {});
        app.edit.qwen.api_key = " sk-test \n".into();
        app.edit.qwen.base_url = " wss://dashscope.aliyuncs.com/api-ws/v1/inference ".into();
        app.sync_to_shared();
        {
            let shared = app.shared_cfg.lock().unwrap();
            assert_eq!(
                shared.qwen.api_key, "sk-test",
                "会话线程拿到的密钥必须去掉首尾空白"
            );
            assert_eq!(
                shared.qwen.base_url, "wss://dashscope.aliyuncs.com/api-ws/v1/inference",
                "接口地址也要去掉首尾空白，否则测试识别会连不上"
            );
        }
        assert!(
            app.has_unsaved_changes(),
            "只同步给测试识别，不能悄悄把编辑区标成已保存"
        );
    }

    /// 语音服务页：千问 3.1 绑定 base_url，切到 4.0 流式版后自动切到默认空白的 base_url_v4
    /// 并提示不能使用公共域名；填公共域名时明确提醒，填专属域名后恢复正常且互不覆盖。
    #[test]
    fn qwen_service_page_separates_31_and_40_endpoint_urls() {
        let mut cfg_31 = Config::default();
        cfg_31.qwen.api_key = "sk-test".into();
        let snap_31 = probe_tab(cfg_31.clone(), 580.0, 1200.0, |_| {}, Tab::Service);
        assert!(
            snap_31
                .texts
                .iter()
                .any(|t| t.s.contains("当前绑定两个 3.1 / 通用模型")),
            "3.1 模型下应说明当前地址绑定两个 3.1 模型"
        );

        let mut cfg_4_empty = cfg_31.clone();
        cfg_4_empty.qwen.model = "qwen-audio-4-asr-streaming".into();
        assert!(!cfg_4_empty.credentials_ready(), "4.0 地址留空时不能就绪");
        let snap_4_empty = probe_tab(cfg_4_empty.clone(), 580.0, 1200.0, |_| {}, Tab::Service);
        assert!(
            snap_4_empty
                .texts
                .iter()
                .any(|t| t.s.contains("千问 4.0 不能使用公共域名")),
            "4.0 地址为空时要提醒填写专属业务空间地址"
        );

        let mut cfg_4_public = cfg_4_empty.clone();
        cfg_4_public.qwen.base_url_v4 = QWEN_URL.into();
        let snap_4_public = probe_tab(cfg_4_public, 580.0, 1200.0, |_| {}, Tab::Service);
        assert!(
            snap_4_public
                .texts
                .iter()
                .any(|t| t.s.contains("不支持公共域名")),
            "4.0 误填公共域名时要给出明确警告"
        );

        let mut cfg_4_ok = cfg_4_empty;
        cfg_4_ok.qwen.base_url_v4 =
            "wss://ws-example.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference".into();
        assert!(cfg_4_ok.credentials_ready());
        let snap_4_ok = probe_tab(cfg_4_ok, 580.0, 1200.0, |_| {}, Tab::Service);
        assert!(
            snap_4_ok
                .texts
                .iter()
                .any(|t| t.s.contains("当前为千问 4.0 专属地址")),
            "4.0 填写专属地址后应正常显示已绑定 4.0"
        );
    }

    /// 历史记录虚拟滚动：存满 500 条时只排版/绘制可见的几十条（省掉屏幕外几百条的
    /// 排版缓存和字形栅格化），但首条位置/行距与逐条排版时一致、最后一条不会被画出。
    #[test]
    fn history_list_virtualizes_offscreen_rows() {
        let snap = probe_tab(
            Config::default(),
            580.0,
            1500.0,
            |shared| {
                for i in 0..500u32 {
                    let text: String = (0..24u32)
                        .map(|j| char::from_u32(0x4E00 + ((i * 37 + j * 13) % 3000)).unwrap())
                        .collect();
                    shared.history().record(
                        "2026-12-24 12:00:00".into(),
                        Duration::from_millis(800),
                        format!("历史条目{i}-{text}"),
                    );
                }
            },
            Tab::Service,
        );
        // 历史记录最新在最前面：最后记入的 499 在第一条，0 在最底下。
        let row0 = snap
            .texts
            .iter()
            .find(|t| t.s.starts_with("历史条目499-"))
            .expect("最新一条历史必须画出来");
        let row1 = snap
            .texts
            .iter()
            .find(|t| t.s.starts_with("历史条目498-"))
            .expect("第二条历史必须画出来");
        assert!(
            ((row1.y - row0.y) - (HISTORY_ROW_H + HISTORY_ROW_GAP)).abs() <= 0.75,
            "行距必须仍是 {}+{}={}：实际 {}",
            HISTORY_ROW_H,
            HISTORY_ROW_GAP,
            HISTORY_ROW_H + HISTORY_ROW_GAP,
            row1.y - row0.y
        );
        assert!(
            !snap.texts.iter().any(|t| t.s.starts_with("历史条目0-")),
            "屏幕外很远的最后一条不应排版绘制（虚拟滚动必须生效）"
        );
        let drawn = snap
            .texts
            .iter()
            .filter(|t| t.s.starts_with("历史条目"))
            .count();
        assert!(
            drawn > 0 && drawn < 100,
            "500 条历史只应绘制可见的几十条，实际画了 {drawn} 条"
        );
    }

    /// 事件驱动重绘的调度依据：空闲不申请下一帧；更新中才轮询；状态条按剩余时间收尾；
    /// 只有设备互联页需要 0.5 秒级实时刷新。
    #[test]
    fn repaint_scheduling_helpers_only_ask_when_needed() {
        let mut app = test_util::app(Config::default(), |_| {});
        assert!(!app.update_polling_needed(), "空闲时不应要求轮询后台更新");
        assert!(app.status_remaining().is_none(), "没有状态消息不应安排重绘");
        assert!(!app.needs_live_refresh(), "默认语音服务页不需要实时刷新");
        app.tab = Tab::P2P;
        assert!(
            app.needs_live_refresh(),
            "设备互联页需要低频刷新同步状态/配对倒计时"
        );
        app.set_status(true, "已保存");
        let remain = app
            .status_remaining()
            .expect("刚设置的状态应当有剩余显示时间");
        assert!(
            remain <= STATUS_TTL && remain > STATUS_TTL - Duration::from_secs(1),
            "剩余时间应接近 {STATUS_TTL:?}，实际 {remain:?}"
        );
        app.update = UpdateState::Checking;
        assert!(app.update_polling_needed());
        app.update = UpdateState::Downloading {
            version: "1.9.2".into(),
            done: 0,
            total: 0,
        };
        assert!(app.update_polling_needed());
        app.update = UpdateState::Restarting {
            version: "1.9.2".into(),
        };
        assert!(app.update_polling_needed());
        for idle in [
            UpdateState::Idle,
            UpdateState::Failed("下载失败".into()),
            UpdateState::Installed {
                version: "1.9.2".into(),
            },
        ] {
            app.update = idle;
            assert!(
                !app.update_polling_needed(),
                "不在等待后台更新时不应安排 100ms 轮询"
            );
        }
        // 界面当帧改了状态、要主程序下一帧跑 logic 的动作：必须立刻补一帧
        assert!(!app.needs_immediate_logic_tick());
        app.hide_requested = true;
        assert!(
            app.needs_immediate_logic_tick(),
            "收起窗口后必须立刻叫醒主程序下一帧处理"
        );
        app.hide_requested = false;
        app.restart_requested = true;
        assert!(
            app.needs_immediate_logic_tick(),
            "重启退出后必须立刻叫醒主程序下一帧处理"
        );
        app.restart_requested = false;
        app.overlay_pos_reset = true;
        assert!(
            app.needs_immediate_logic_tick(),
            "悬浮条重新定位后必须立刻叫醒主程序下一帧处理"
        );
        app.overlay_pos_reset = false;
        assert!(!app.needs_immediate_logic_tick());
    }

    // ——— v1.10.0 插件管理页（UI / 布局 / 交互） ———

    /// 插件管理页空态：两张卡片「插件管理」「已安装插件」齐全，不显示任何插件行，
    /// 也不启动任何进程；最窄 520 窗口不撑宽。
    #[test]
    fn plugins_page_has_two_cards_and_empty_state_without_widening() {
        for w in [580.0, 520.0] {
            let snap = probe_tab(Config::default(), w, 1500.0, |_| {}, Tab::Plugins);
            assert!(
                snap.text_y("插件管理").is_some(),
                "缺少「插件管理」卡片标题"
            );
            assert!(
                snap.text_y("已安装插件").is_some(),
                "缺少「已安装插件」卡片标题"
            );
            assert!(
                snap.text_y("刷新插件列表").is_some(),
                "缺少「刷新插件列表」按钮"
            );
            assert!(
                snap.text_y("安装本地插件").is_some(),
                "缺少「安装本地插件」按钮"
            );
            assert!(
                snap.texts.iter().any(|t| t.s.contains("还没有安装插件")),
                "空态要说明还没有安装插件"
            );
            assert!(
                snap.texts
                    .iter()
                    .any(|t| t.s.contains("不是操作系统级安全沙箱")),
                "必须诚实说明独立进程不等于安全沙箱"
            );
            let widest = snap.rects.iter().map(|r| r.w).fold(0.0f32, f32::max);
            assert!(
                widest <= w + 0.5,
                "{w} 宽插件管理页有 {widest:.1} 宽的控件把面板撑宽了"
            );
            assert_eq!(
                snap.card_count([255, 255, 255, 255]),
                2,
                "{w} 宽插件管理页应有 2 张卡片"
            );
        }
    }

    /// 有已安装插件时：名称/版本/状态/描述/权限/按钮齐全，窄窗口不溢出；
    /// 未启用插件不显示「处理识别结果」开关（默认不拦截识别结果）。
    #[test]
    fn plugins_page_lists_installed_plugin_with_actions_and_permissions() {
        use crate::plugins::test_support::{install_example_plugin, test_plugin_dir};
        let root = test_plugin_dir("ui-plugin-list");
        let _ = std::fs::remove_dir_all(&root);
        let program = root.join("program");
        let data = root.join("data");
        std::fs::create_dir_all(&program).unwrap();
        let _dir = install_example_plugin(&program, "demo-plugin");
        let mgr = crate::plugins::PluginManager::new(program, Some(data));
        for w in [580.0, 520.0] {
            let snap = probe_tab(Config::default(), w, 1600.0, |_| {}, Tab::Plugins);
            // probe_tab 用的是隔离的测试管理器；这里直接用真实管理器渲染一帧
            let _ = &snap;
            let ctx = egui::Context::default();
            crate::setup_cjk_font(&ctx);
            setup_style(&ctx);
            ctx.set_theme(egui::ThemePreference::Light);
            let shared_cfg = Arc::new(Mutex::new(Config::default()));
            let shared = Arc::new(Shared::new(ctx.clone()));
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let mut app = SettingsApp::new(
                Config::default(),
                shared_cfg,
                shared,
                tx,
                Arc::new(AtomicBool::new(false)),
                ClipboardSync::for_tests(),
                WebdavService::for_tests(),
                mgr.clone(),
            );
            app.tab = Tab::Plugins;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, 1600.0))),
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| app.ui(ui));
            let mut snap = Snapshot {
                w,
                h: 1600.0,
                texts: Vec::new(),
                rects: Vec::new(),
            };
            for clipped in &output.shapes {
                walk(&clipped.shape, &mut snap);
            }
            assert!(
                snap.text_y("最小测试插件").is_some(),
                "{w} 宽应显示插件名称"
            );
            assert!(
                snap.texts.iter().any(|t| t.s.contains("v1.0.0")),
                "{w} 宽应显示版本"
            );
            assert!(
                snap.texts.iter().any(|t| t.s.contains("ID：demo-plugin")),
                "{w} 宽应显示插件 ID 与元信息"
            );
            assert!(
                snap.texts.iter().any(|t| t.s.contains("权限：")),
                "{w} 宽应显示声明权限"
            );
            // 权限用中文标签 + 授予状态显示，不再堆英文权限代码
            assert!(
                snap.texts.iter().any(|t| t.s.contains("读取输入文本")),
                "{w} 宽权限应显示中文说明"
            );
            assert!(
                snap.texts.iter().any(|t| t.s.contains("尚未授权")),
                "{w} 宽未启用插件应显示尚未授权"
            );
            assert!(
                snap.texts
                    .iter()
                    .any(|t| t.s.contains("能力：回声测试、文本处理")),
                "{w} 宽能力应显示中文说明"
            );
            assert!(
                snap.texts
                    .iter()
                    .any(|t| t.s.contains("文本处理等待：1.5 秒")),
                "{w} 宽应显示中文元信息标签"
            );
            assert!(snap.text_y("启用…").is_some(), "{w} 宽应有启用按钮");
            assert!(snap.text_y("卸载…").is_some(), "{w} 宽应有卸载按钮");
            assert!(
                snap.text_y("打开配置目录").is_some(),
                "{w} 宽应有打开配置目录按钮"
            );
            // 分组两行：状态操作（启用/详情）同一行，设置/目录与危险按钮在下一行且对齐
            let enable = snap.texts.iter().find(|t| t.s == "启用…").unwrap();
            let detail = snap.texts.iter().find(|t| t.s == "详情").unwrap();
            let open_dir = snap.texts.iter().find(|t| t.s == "打开配置目录").unwrap();
            let uninstall = snap.texts.iter().find(|t| t.s == "卸载…").unwrap();
            assert!(
                (enable.y - detail.y).abs() < 2.0,
                "{w} 宽「启用…」与「详情」应在同一行（y={:.1} / {:.1}）",
                enable.y,
                detail.y
            );
            assert!(
                (open_dir.y - uninstall.y).abs() < 2.0,
                "{w} 宽「打开配置目录」与「卸载…」应在同一行（y={:.1} / {:.1}）",
                open_dir.y,
                uninstall.y
            );
            assert!(detail.y < open_dir.y - 10.0, "{w} 宽操作按钮应分成上下两行");
            for t in [enable, detail, open_dir, uninstall] {
                assert!(t.x + t.w <= w + 0.5, "{w} 宽按钮文字超出窗口：{:?}", t.s);
            }
            assert!(
                snap.text_y("处理识别结果").is_none(),
                "{w} 宽未启用插件不应显示文本处理开关（默认不拦截）"
            );
            let widest = snap.rects.iter().map(|r| r.w).fold(0.0f32, f32::max);
            assert!(
                widest <= w + 0.5,
                "{w} 宽有插件时最宽控件 {widest:.1} 撑破窗口"
            );
            for t in &snap.texts {
                assert!(
                    t.x + t.w <= w + 0.5,
                    "{w} 宽有插件时文字超出窗口：{:?} right={:.1}",
                    t.s,
                    t.x + t.w
                );
            }
            // 未启用：零进程、零后台调度
            assert_eq!(mgr.running_count(), 0);
            assert!(!mgr.has_enabled());
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 插件管理页的提示条与统计摘要在最窄窗口也不撑宽、不丢失。
    #[test]
    fn plugins_page_notice_banner_and_summary_stay_inside_narrow_window() {
        for w in [580.0, 520.0] {
            let snap = probe_with(
                Config::default(),
                w,
                1500.0,
                |_| {},
                Tab::Plugins,
                |app| {
                    app.plugin_notice = Some(
                        "已打开插件 bbvoxi-ai-translator 的设置窗口（设置窗口独立运行，关闭它不会退出主程序）"
                            .into(),
                    );
                },
            );
            let notice = snap
                .texts
                .iter()
                .find(|t| t.s.contains("已打开插件"))
                .unwrap_or_else(|| panic!("{w} 宽应显示插件提示"));
            assert!(
                notice.x + notice.w <= w + 0.5,
                "{w} 宽提示文字超出窗口：right={:.1}",
                notice.x + notice.w
            );
            assert!(
                snap.texts
                    .iter()
                    .any(|t| t.s.contains("共 0 个 · 已启用 0 · 运行中 0")),
                "{w} 宽应完整显示插件统计摘要"
            );
            let widest = snap.rects.iter().map(|r| r.w).fold(0.0f32, f32::max);
            assert!(
                widest <= w + 0.5,
                "{w} 宽提示条把面板撑宽了：最宽控件 {widest:.1}"
            );
            assert_eq!(
                snap.card_count([255, 255, 255, 255]),
                2,
                "{w} 宽仍应为 2 张卡片"
            );
        }
    }

    /// 启用后的插件：显示「禁用」「启动」「详情」等按钮；插件详情页包含通用
    /// 「插件语音输入」设置卡片（启用开关/当前快捷键/修改快捷键/恢复默认/插件选择）。
    #[test]
    fn plugins_page_shows_running_controls_and_detail_entry_after_enable() {
        use crate::plugins::test_support::{install_example_plugin, test_plugin_dir};
        let root = test_plugin_dir("ui-plugin-enabled");
        let _ = std::fs::remove_dir_all(&root);
        let program = root.join("program");
        let data = root.join("data");
        std::fs::create_dir_all(&program).unwrap();
        let _dir = install_example_plugin(&program, "demo-plugin");
        let mgr = crate::plugins::PluginManager::new(program, Some(data));
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let shared_cfg = Arc::new(Mutex::new(Config::default()));
        let shared = Arc::new(Shared::new(ctx.clone()));
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Cmd>();
        let mut app = SettingsApp::new(
            Config::default(),
            shared_cfg,
            shared,
            tx,
            Arc::new(AtomicBool::new(false)),
            ClipboardSync::for_tests(),
            WebdavService::for_tests(),
            mgr.clone(),
        );
        app.tab = Tab::Plugins;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(580.0, 1600.0))),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| app.ui(ui));
        let mut snap = Snapshot {
            w: 580.0,
            h: 1600.0,
            texts: Vec::new(),
            rects: Vec::new(),
        };
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut snap);
        }
        assert!(snap.text_y("禁用").is_some(), "已启用插件应显示禁用按钮");
        assert!(snap.text_y("启动").is_some(), "可用状态应显示启动按钮");
        assert!(snap.text_y("详情").is_some(), "已启用插件应显示详情入口");
        assert!(
            snap.text_y("处理识别结果").is_none(),
            "普通语音不再提供全局「处理识别结果」开关（普通输入永远输出原文）"
        );
        assert!(
            snap.text_y("可用").is_some(),
            "启用后状态应为可用（不自动启动）"
        );
        assert!(snap.text_y("停止").is_none(), "未启动时不应显示停止按钮");
        assert_eq!(mgr.running_count(), 0, "仅启用不得启动进程");

        // 点「详情」：进入插件详情页并显示通用「插件语音输入」卡片
        let detail_pos = snap
            .texts
            .iter()
            .find(|t| t.s == "详情")
            .map(|t| Pos2::new(t.x + 4.0, t.y + t.h / 2.0))
            .unwrap();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(580.0, 1600.0))),
            time: Some(0.05),
            events: vec![
                egui::Event::PointerMoved(detail_pos),
                egui::Event::PointerButton {
                    pos: detail_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
                egui::Event::PointerButton {
                    pos: detail_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| app.ui(ui));
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(580.0, 1600.0))),
                time: Some(0.1),
                ..Default::default()
            },
            |ui| app.ui(ui),
        );
        let mut snap = Snapshot {
            w: 580.0,
            h: 1600.0,
            texts: Vec::new(),
            rects: Vec::new(),
        };
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut snap);
        }
        assert!(
            snap.text_y("插件语音输入").is_some(),
            "详情页必须包含通用「插件语音输入」设置"
        );
        assert!(snap.text_y("启用插件语音快捷键").is_some());
        assert!(snap.text_y("修改快捷键").is_some());
        assert!(snap.text_y("恢复默认").is_some());
        assert!(snap
            .texts
            .iter()
            .any(|t| t.s.contains("当前使用的文本处理插件")));
        assert!(snap.text_y("返回插件列表").is_some());
        assert!(
            snap.texts
                .iter()
                .all(|t| !t.s.contains("Win + Alt") || t.w > 0.0),
            "当前快捷键应展示实际组合键（默认 Win + Alt）"
        );
        mgr.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 声明了 `settings_entry` 的插件显示「插件设置」按钮；未声明的插件不显示该按钮。
    #[test]
    fn plugins_page_shows_settings_button_only_when_manifest_declares_it() {
        use crate::plugins::test_support::{
            example_plugin_exe, install_example_plugin, test_plugin_dir,
        };
        fn render_plugins_tab(mgr: &crate::plugins::PluginManager, w: f32) -> Snapshot {
            let ctx = egui::Context::default();
            crate::setup_cjk_font(&ctx);
            setup_style(&ctx);
            ctx.set_theme(egui::ThemePreference::Light);
            let shared_cfg = Arc::new(Mutex::new(Config::default()));
            let shared = Arc::new(Shared::new(ctx.clone()));
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Cmd>();
            let mut app = SettingsApp::new(
                Config::default(),
                shared_cfg,
                shared,
                tx,
                Arc::new(AtomicBool::new(false)),
                ClipboardSync::for_tests(),
                WebdavService::for_tests(),
                mgr.clone(),
            );
            app.tab = Tab::Plugins;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, 1600.0))),
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| app.ui(ui));
            let mut snap = Snapshot {
                w,
                h: 1600.0,
                texts: Vec::new(),
                rects: Vec::new(),
            };
            for clipped in &output.shapes {
                walk(&clipped.shape, &mut snap);
            }
            snap
        }
        let root = test_plugin_dir("ui-plugin-settings");
        let _ = std::fs::remove_dir_all(&root);
        let program = root.join("program");
        let data = root.join("data");
        std::fs::create_dir_all(&program).unwrap();
        let dir = install_example_plugin(&program, "demo-plugin");
        let mgr = crate::plugins::PluginManager::new(program, Some(data));
        // 未声明 settings_entry：不显示「插件设置」
        let snap = render_plugins_tab(&mgr, 580.0);
        assert!(
            snap.text_y("插件设置").is_none(),
            "未声明 settings_entry 的插件不应显示「插件设置」按钮"
        );
        // 声明 settings_entry 并放一个设置程序文件：显示按钮且不撑破窄窗口
        std::fs::copy(example_plugin_exe().unwrap(), dir.join("settings.exe")).unwrap();
        let mut m: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("plugin.json")).unwrap())
                .unwrap();
        m["settings_entry"] = serde_json::json!("settings.exe");
        std::fs::write(dir.join("plugin.json"), m.to_string()).unwrap();
        mgr.refresh();
        for w in [580.0f32, 520.0] {
            let snap = render_plugins_tab(&mgr, w);
            assert!(
                snap.text_y("插件设置").is_some(),
                "{w} 宽应显示「插件设置」按钮"
            );
            let widest = snap.rects.iter().map(|r| r.w).fold(0.0f32, f32::max);
            assert!(widest <= w + 0.5, "{w} 宽有 {widest:.1} 宽的控件撑破窗口");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 插件管理页属于需要低频刷新的页（异步启动/空闲退出后状态要跟上）。
    #[test]
    fn plugins_tab_needs_live_refresh() {
        let mut app = test_util::app(Config::default(), |_| {});
        app.tab = Tab::Plugins;
        assert!(app.needs_live_refresh(), "插件管理页需要低频刷新运行状态");
        app.tab = Tab::Service;
        assert!(!app.needs_live_refresh());
    }

    /// 关窗/隐藏时清理插件页的临时确认框与提示，下次打开不残留。
    #[test]
    fn dismiss_transient_dialogs_clears_plugin_state() {
        use crate::plugins::test_support::{install_example_plugin, test_plugin_dir};
        let root = test_plugin_dir("ui-plugin-dismiss");
        let _ = std::fs::remove_dir_all(&root);
        let program = root.join("program");
        std::fs::create_dir_all(&program).unwrap();
        let src = install_example_plugin(&program, "demo-plugin");
        let mut app = test_util::app(Config::default(), |_| {});
        app.plugin_enable_confirm = Some("demo-plugin".into());
        app.plugin_uninstall_confirm = Some(("demo-plugin".into(), true));
        app.plugin_install_confirm = Some(src.clone());
        app.plugin_notice = Some("提示".into());
        app.dismiss_transient_dialogs();
        assert!(app.plugin_enable_confirm.is_none());
        assert!(app.plugin_uninstall_confirm.is_none());
        assert!(app.plugin_install_confirm.is_none());
        assert!(app.plugin_notice.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 插件页「状态胶囊」颜色映射覆盖全部状态（可读性依赖颜色语义一致）。
    #[test]
    fn plugin_state_view_maps_every_state() {
        let p = Palette::of(false);
        use crate::plugins::PluginState as S;
        for s in [
            S::Discovered,
            S::Disabled,
            S::Available,
            S::Starting,
            S::Running,
            S::Idle,
            S::Stopping,
            S::Stopped,
            S::Faulted,
            S::Incompatible,
        ] {
            let (color, label) = plugin_state_view(&s, &p);
            assert_eq!(label, s.label());
            assert_ne!(color, Color32::TRANSPARENT);
        }
        assert_eq!(plugin_state_view(&S::Faulted, &p).0, p.danger);
        assert_eq!(plugin_state_view(&S::Incompatible, &p).0, p.warn);
    }

    // —— 通用插件语音输入设置（插件详情页）：校验、修改、恢复默认、回滚、持久化 ——

    fn plugin_voice_app(cfg: Config) -> SettingsApp {
        test_util::app(cfg, |_| {})
    }

    fn save_to_memory(_disk: &Config) -> anyhow::Result<()> {
        Ok(())
    }

    fn save_fails(_disk: &Config) -> anyhow::Result<()> {
        Err(anyhow::anyhow!("磁盘只读（测试模拟）"))
    }

    /// 冲突校验：与普通语音快捷键相同、无效组合、系统保留组合都应被拒绝；
    /// 默认 Win+Alt 必须通过。
    #[test]
    fn plugin_hotkey_validation_rejects_conflicts_and_invalid_combos() {
        // 默认 Win+Alt 有效
        let default = hotkey::parse(crate::config::DEFAULT_PLUGIN_VOICE_HOTKEY).unwrap();
        assert!(plugin_hotkey_validation(&default, "ctrl+win").is_ok());
        assert_eq!(default.display(), "Win + Alt");

        // 与普通语音快捷键冲突（顺序无关）
        let conflict = hotkey::parse("win+ctrl").unwrap();
        let err = plugin_hotkey_validation(&conflict, "ctrl+win").unwrap_err();
        assert!(err.contains("冲突"), "{err}");

        // 系统保留组合：Win+L、Ctrl+Alt+Delete
        for bad in ["win+l", "ctrl+alt+delete"] {
            let hk = hotkey::parse(bad).unwrap();
            let err = plugin_hotkey_validation(&hk, "ctrl+win").unwrap_err();
            assert!(!err.is_empty(), "{bad} 应被拒绝");
        }
        // 常见系统组合：Win+E 给出明确拒绝原因
        let win_e = hotkey::parse("win+e").unwrap();
        let err = plugin_hotkey_validation(&win_e, "ctrl+win").unwrap_err();
        assert!(err.contains("Win + E"), "{err}");

        // 无效组合：单独修饰键、空组合
        let single_win = Hotkey {
            win: true,
            ..Default::default()
        };
        assert!(plugin_hotkey_validation(&single_win, "ctrl+win").is_err());
        let empty = Hotkey::default();
        assert!(plugin_hotkey_validation(&empty, "ctrl+win").is_err());
    }

    /// 修改插件语音快捷键立即生效：保存成功 → 界面/共享配置都变成新组合；
    /// 恢复默认 → 回到 Win+Alt；快捷键录制期间钩子必须处于暂停（不触发语音输入）。
    #[test]
    fn plugin_hotkey_modify_restore_and_capture_pause() {
        let mut app = plugin_voice_app(Config::default());
        assert_eq!(app.edit.plugin_voice.hotkey, "win+alt");
        assert!(app.edit.plugin_voice.enabled);

        // 录制状态：进入插件快捷键录制后钩子被暂停（不会误启动语音输入）
        let ctx = egui::Context::default();
        app.begin_capture_kind(&ctx, CaptureKind::PluginVoice);
        assert!(
            app.paused.load(Ordering::Relaxed),
            "录制快捷键时钩子必须暂停，按键不能触发语音输入"
        );
        assert_eq!(app.capture_kind, CaptureKind::PluginVoice);
        // 取消录制：恢复钩子
        app.end_capture();
        assert!(!app.paused.load(Ordering::Relaxed));

        // 录到新组合：先成为候选，等待用户确认（不立即生效）
        let candidate = hotkey::parse("ctrl+alt+f9").unwrap();
        app.begin_capture_kind(&ctx, CaptureKind::PluginVoice);
        app.commit_hotkey(candidate);
        assert_eq!(app.plugin_hotkey_candidate, Some(candidate));
        assert_eq!(app.edit.plugin_voice.hotkey, "win+alt", "确认前不生效");
        assert!(!app.paused.load(Ordering::Relaxed));

        // 确认保存：写盘成功 → 立即生效，旧组合被替换
        app.save_plugin_hotkey_with(candidate, save_to_memory);
        assert_eq!(app.edit.plugin_voice.hotkey, "ctrl+alt+f9");
        assert_eq!(app.saved.plugin_voice.hotkey, "ctrl+alt+f9");
        assert_eq!(
            app.shared_cfg.lock().unwrap().plugin_voice.hotkey,
            "ctrl+alt+f9",
            "会话/钩子读的共享配置也要立即更新"
        );
        assert!(app.plugin_hotkey_candidate.is_none());

        // 恢复默认：回到 Win+Alt
        let default = hotkey::parse(crate::config::DEFAULT_PLUGIN_VOICE_HOTKEY).unwrap();
        app.save_plugin_hotkey_with(default, save_to_memory);
        assert_eq!(app.edit.plugin_voice.hotkey, "win+alt");
        assert_eq!(app.saved.plugin_voice.hotkey, "win+alt");
    }

    /// 冲突时拒绝保存并保留原设置；写盘失败时回滚（界面与共享配置都不变）。
    #[test]
    fn plugin_hotkey_conflict_or_write_failure_keeps_old_setting() {
        let mut app = plugin_voice_app(Config::default());
        app.save_plugin_hotkey_with(hotkey::parse("ctrl+alt+f9").unwrap(), save_to_memory);
        let before = app.saved.plugin_voice.hotkey.clone();
        assert_eq!(before, "ctrl+alt+f9");

        // 与普通语音快捷键冲突：拒绝，原设置保持不变
        let conflict = hotkey::parse("ctrl+win").unwrap();
        app.save_plugin_hotkey_with(conflict, save_to_memory);
        assert_eq!(app.saved.plugin_voice.hotkey, before);
        assert_eq!(app.edit.plugin_voice.hotkey, before);
        assert!(app.plugin_hotkey_error.is_some(), "冲突必须给出原因");
        assert_eq!(
            app.shared_cfg.lock().unwrap().plugin_voice.hotkey,
            before,
            "拒绝时共享配置也不能被改"
        );

        // 写盘失败：回滚，旧设置继续生效并提示失败
        app.plugin_hotkey_error = None;
        let candidate = hotkey::parse("ctrl+alt+f10").unwrap();
        app.save_plugin_hotkey_with(candidate, save_fails);
        assert_eq!(
            app.saved.plugin_voice.hotkey, before,
            "写盘失败不能改已保存设置"
        );
        assert_eq!(
            app.edit.plugin_voice.hotkey, before,
            "写盘失败要回滚界面设置"
        );
        assert_eq!(
            app.shared_cfg.lock().unwrap().plugin_voice.hotkey,
            before,
            "写盘失败不能改运行时共享配置"
        );
        assert!(app
            .plugin_hotkey_error
            .as_deref()
            .is_some_and(|e| e.contains("保存快捷键失败")));

        // 启用开关写盘失败：状态回滚
        app.set_plugin_voice_enabled_with(false, save_fails);
        assert!(app.edit.plugin_voice.enabled, "写盘失败不能把启用状态改掉");
        assert!(app.saved.plugin_voice.enabled);
        app.set_plugin_voice_enabled_with(false, save_to_memory);
        assert!(!app.edit.plugin_voice.enabled);
        assert!(!app.saved.plugin_voice.enabled);
    }

    /// 重启后自定义插件语音快捷键仍然有效（配置序列化→反序列化还原，默认 Win+Alt）。
    #[test]
    fn custom_plugin_hotkey_persists_across_restart() {
        let mut cfg = Config::default();
        assert_eq!(cfg.plugin_voice.hotkey, "win+alt");
        assert!(cfg.plugin_voice.enabled);
        cfg.plugin_voice.hotkey = "ctrl+alt+f9".into();
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back.plugin_voice.hotkey, "ctrl+alt+f9");
        assert!(back.plugin_voice.enabled);
        // 老配置（没有 plugin_voice 字段）读取后自动使用默认值，不丢原有设置
        let mut old: serde_json::Value = serde_json::to_value(&cfg).unwrap();
        old.as_object_mut().unwrap().remove("plugin_voice");
        let parsed: Config = serde_json::from_value(old).unwrap();
        assert_eq!(parsed.plugin_voice.hotkey, "win+alt");
        assert!(parsed.plugin_voice.enabled);
        assert_eq!(parsed.hotkey, cfg.hotkey, "老配置原有普通快捷键不变");
    }

    /// 插件处理期间：状态胶囊显示通用「插件处理中」，绝不能写「翻译中」。
    #[test]
    fn plugin_processing_pill_uses_generic_wording() {
        let p = Palette::of(false);
        let mut snap = crate::session::Snapshot {
            plugin_processing: true,
            ..Default::default()
        };
        let (_, label) = pill_state(&snap, false, true, false, &p);
        assert_eq!(label, "插件处理中");
        assert!(!label.contains("翻译"), "通用状态不能写死「翻译中」");
        // 插件处理中优先于「识别中」（识别已完成才进入插件处理）
        snap.recognizing = true;
        assert_eq!(pill_state(&snap, false, true, false, &p).1, "插件处理中");
        // 录音中仍优先于插件处理中
        snap.recording = true;
        assert_eq!(pill_state(&snap, false, true, false, &p).1, "录音中");
    }

    /// 持久输入设置：录制暂停、候选确认/冲突回退、暂停手势与恢复跟随、保存前校验、配置往返。
    #[test]
    fn persistent_setting_candidate_validation_and_save() {
        let _guard = hotkey::PERSISTENT_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = plugin_voice_app(Config::default());
        let ctx = egui::Context::default();
        assert!(app.edit.persistent.enabled);
        assert_eq!(app.edit.persistent.start, "double:ctrl");
        assert_eq!(app.edit.persistent.stop, None);

        // 进入开始手势录制：钩子暂停；退出恢复
        app.begin_capture_kind(&ctx, CaptureKind::PersistentStart);
        assert!(app.paused.load(Ordering::Relaxed));
        assert_eq!(app.capture_kind, CaptureKind::PersistentStart);
        app.end_capture();
        assert!(!app.paused.load(Ordering::Relaxed));

        // 候选确认（合法）：双击 Alt 写入编辑并立即应用
        app.edit.persistent.start = "double:alt".into();
        assert!(app.validate_persistent_edit().is_ok());
        app.apply_persistent_to_hook();
        assert!(app.has_unsaved_changes());
        assert_eq!(app.edit.persistent.start, "double:alt");

        // 冲突候选：Win+Alt 与插件语音默认快捷键冲突 → 校验失败并提示
        app.edit.persistent.start = "combo:win+alt".into();
        let err = app.validate_persistent_edit().unwrap_err();
        assert!(err.contains("插件语音"), "{err}");
        assert!(app
            .persistent_error
            .as_deref()
            .is_some_and(|e| e.contains("插件语音")));
        // 回退
        app.edit.persistent.start = "double:alt".into();
        app.persistent_error = None;

        // 自定义暂停手势（双击 Shift）合法；与开始相同则拒绝；恢复跟随清空
        app.edit.persistent.stop = Some("double:shift".into());
        assert!(app.validate_persistent_edit().is_ok());
        assert_eq!(app.edit.persistent.stop.as_deref(), Some("double:shift"));
        app.edit.persistent.stop = Some("double:alt".into());
        assert!(
            app.validate_persistent_edit().is_err(),
            "暂停手势不能与开始手势相同"
        );
        app.edit.persistent.stop = None;
        assert!(app.validate_persistent_edit().is_ok());

        // 暂停手势支持单击型（单击 Alt / Win 合法）；开始手势单击型被拒绝
        app.edit.persistent.start = "double:alt".into();
        app.edit.persistent.stop = Some("tap:alt".into());
        assert!(app.validate_persistent_edit().is_ok());
        assert_eq!(app.edit.persistent.stop.as_deref(), Some("tap:alt"));
        app.edit.persistent.stop = Some("tap:win".into());
        assert!(app.validate_persistent_edit().is_ok());
        assert_eq!(app.edit.persistent.stop.as_deref(), Some("tap:win"));
        app.edit.persistent.start = "tap:ctrl".into();
        let err = app.validate_persistent_edit().unwrap_err();
        assert!(err.contains("开始手势不能是单击"), "{err}");
        app.edit.persistent.start = "double:alt".into();
        app.edit.persistent.stop = None;
        assert!(app.validate_persistent_edit().is_ok());

        // 持久组合与普通语音快捷键冲突：保存前的校验必须拦住（save() 走同一处）
        let mut app2 = plugin_voice_app(Config::default());
        app2.edit.persistent.start = "combo:ctrl+win".into();
        let err = app2.validate_persistent_edit().unwrap_err();
        assert!(err.contains("普通语音"), "{err}");

        // 合法配置：校验通过并规范化；序列化往返不丢字段
        app2.edit.persistent.start = "combo:win+shift".into();
        app2.edit.persistent.stop = Some("double:alt".into());
        app2.edit.persistent.double_tap_speed = DoubleTapSpeed::Slow;
        assert!(app2.validate_persistent_edit().is_ok());
        assert_eq!(app2.edit.persistent.start, "combo:win+shift");
        let json = serde_json::to_string(&app2.edit).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back.persistent.start, "combo:win+shift");
        assert_eq!(back.persistent.stop.as_deref(), Some("double:alt"));
        assert_eq!(back.persistent.double_tap_speed, DoubleTapSpeed::Slow);

        // 恢复默认持久配置（避免全局静态被测试改动影响其他用例）
        hotkey::set_persistent(
            true,
            Some(hotkey::Gesture::DoubleTap(hotkey::ModKind::Ctrl)),
            None,
            450,
        );
    }

    /// 模拟「按住鼠标从左拖到右选中，再按 Ctrl+C」，返回被复制的文字（没复制到返回 None）。
    fn drag_select_copy_text(
        app: &mut SettingsApp,
        ctx: &egui::Context,
        tab: Tab,
        target: &str,
        t0: f64,
    ) -> Option<String> {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 1400.0));
        let frame =
            |app: &mut SettingsApp, events: Vec<egui::Event>, time: f64| -> egui::FullOutput {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(time),
                        events,
                        ..Default::default()
                    },
                    |ui| app.ui(ui),
                )
            };
        app.tab = tab;
        let out0 = frame(app, vec![], t0);
        let mut found: Option<Rect> = None;
        fn walk(shape: &egui::Shape, target: &str, out: &mut Option<Rect>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, target, out)),
                egui::Shape::Text(t) if t.galley.text() == target && out.is_none() => {
                    *out = Some(Rect::from_min_size(t.pos, t.galley.size()));
                }
                _ => {}
            }
        }
        for cs in &out0.shapes {
            walk(&cs.shape, target, &mut found);
        }
        let r = found.unwrap_or_else(|| panic!("{tab:?} 页没找到文字「{target}」"));
        let start = Pos2::new(r.left() + 1.0, r.center().y);
        let end = Pos2::new(r.right() - 1.0, r.center().y);
        let _ = frame(app, vec![egui::Event::PointerMoved(start)], t0 + 0.1);
        let _ = frame(
            app,
            vec![egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }],
            t0 + 0.2,
        );
        let _ = frame(app, vec![egui::Event::PointerMoved(end)], t0 + 0.3);
        let _ = frame(app, vec![egui::Event::PointerMoved(end)], t0 + 0.4);
        let mut copied: Option<String> = None;
        let mut collect = |out: &egui::FullOutput| {
            for c in &out.platform_output.commands {
                if let egui::OutputCommand::CopyText(s) = c {
                    if !s.is_empty() {
                        copied = Some(s.clone());
                    }
                }
            }
        };
        let out = frame(
            app,
            vec![egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
            t0 + 0.5,
        );
        collect(&out);
        for dt in [0.6, 0.7] {
            let out = frame(app, vec![egui::Event::Copy], t0 + dt);
            collect(&out);
        }
        copied
    }

    /// 性能统计页 / 设备互联页 / 系统设置页的关键文字都要能拖选 + Ctrl+C 复制。
    /// （以前这些位置是把字直接画到画布上的，鼠标拖不动、Ctrl+C 也复制不了。）
    #[test]
    fn perf_p2p_and_general_text_can_be_drag_selected_and_copied() {
        require_cjk_font();
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let cfg = Config::default();
        let shared_cfg = Arc::new(Mutex::new(cfg.clone()));
        let shared = Arc::new(Shared::new(ctx.clone()));
        shared.perf().record_session(
            Provider::Doubao,
            "seed-asr-realtime-2.0",
            3_600_000,
            perf::Outcome::Success,
            None,
            None,
        );
        shared
            .perf()
            .set_price(Provider::Doubao, "seed-asr-realtime-2.0", Some(1.0))
            .unwrap();
        shared.history().record(
            "2026-12-26 12:00:00".into(),
            std::time::Duration::from_millis(1200),
            "历史记录测试正文".into(),
        );
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = SettingsApp::new(
            cfg,
            shared_cfg,
            shared,
            tx,
            Arc::new(AtomicBool::new(false)),
            ClipboardSync::for_tests(),
            WebdavService::for_tests(),
            crate::plugins::PluginManager::for_tests(),
        );
        let cases = [
            (Tab::Service, "历史记录测试正文"),
            (Tab::Perf, "服务商使用时长与费用估算"),
            (Tab::Perf, "总累计语音时长"),
            (Tab::Perf, "1 小时 0 分"),
            (Tab::Perf, "豆包 Doubao"),
            (Tab::Perf, "seed-asr-realtime-2.0"),
            (Tab::Perf, "当前状态"),
            (Tab::P2P, "设备名称："),
            (Tab::General, "100%"),
            (Tab::General, "Ctrl"),
        ];
        for (i, (tab, target)) in cases.into_iter().enumerate() {
            let t0 = i as f64 * 10.0;
            let copied = drag_select_copy_text(&mut app, &ctx, tab, target, t0)
                .unwrap_or_else(|| panic!("{tab:?} 页的「{target}」拖选后没有复制到文字"));
            let got = copied.trim();
            assert!(
                !got.is_empty() && (target.contains(got) || got.contains(target)),
                "{tab:?} 页「{target}」复制的文字不对：{copied:?}"
            );
        }
    }

    /// 插件管理页：权限小标签、状态胶囊、键帽这类之前手绘的文字也要能拖选复制。
    #[test]
    fn plugin_page_texts_can_be_drag_selected_and_copied() {
        use crate::plugins::test_support::{install_example_plugin, test_plugin_dir};
        require_cjk_font();
        let root = test_plugin_dir("ui-selectable-plugin");
        let _ = std::fs::remove_dir_all(&root);
        let program = root.join("program");
        let data = root.join("data");
        std::fs::create_dir_all(&program).unwrap();
        let _dir = install_example_plugin(&program, "demo-plugin");
        let mgr = crate::plugins::PluginManager::new(program, Some(data));
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let cfg = Config::default();
        let shared_cfg = Arc::new(Mutex::new(cfg.clone()));
        let shared = Arc::new(Shared::new(ctx.clone()));
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = SettingsApp::new(
            cfg,
            shared_cfg,
            shared,
            tx,
            Arc::new(AtomicBool::new(false)),
            ClipboardSync::for_tests(),
            WebdavService::for_tests(),
            mgr.clone(),
        );
        let cases = ["读取输入文本", "返回处理文本", "最小测试插件"];
        for (i, target) in cases.into_iter().enumerate() {
            let t0 = i as f64 * 10.0;
            let copied = drag_select_copy_text(&mut app, &ctx, Tab::Plugins, target, t0)
                .unwrap_or_else(|| panic!("插件页的「{target}」拖选后没有复制到文字"));
            let got = copied.trim();
            assert!(
                !got.is_empty() && (target.contains(got) || got.contains(target)),
                "插件页「{target}」复制的文字不对：{copied:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 回归：重启后点进「性能统计」页，已保存的每小时单价必须显示在输入框里。
    /// 以前刚点进本页的那一帧还没同步，输入框先塞了空串占位，后面同步不再覆盖，
    /// 结果输入框一直显示「未设置」，费用却按已保存单价算得好好的。
    #[test]
    fn saved_price_shows_in_input_after_restart_and_entering_perf_tab() {
        require_cjk_font();
        let dir = std::env::temp_dir().join(format!("bbvoxi-perf-price-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("perf.json");
        let cfg_path = dir.join("config.json");
        let cfg = Config::default();
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        {
            let perf = crate::perf::Perf::load_from(path.clone());
            perf.record_session(
                Provider::Doubao,
                "seed-asr-realtime-2.0",
                3_600_000,
                perf::Outcome::Success,
                None,
                None,
            );
            perf.set_price(Provider::Doubao, "seed-asr-realtime-2.0", Some(2.5))
                .unwrap();
        }
        // 模拟重启：从磁盘重新加载统计文件
        let reloaded = crate::perf::Perf::load_from(path.clone());
        assert_eq!(
            reloaded.snapshot().models[0].price_per_hour,
            Some(2.5),
            "重载后单价应保留"
        );
        let shared_cfg = Arc::new(Mutex::new(cfg.clone()));
        let shared = Arc::new(Shared::with_storage(
            ctx.clone(),
            crate::history::History::memory(),
            reloaded,
        ));
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = SettingsApp::new(
            cfg,
            shared_cfg,
            shared,
            tx,
            Arc::new(AtomicBool::new(false)),
            ClipboardSync::for_tests(),
            WebdavService::for_tests(),
            crate::plugins::PluginManager::for_tests(),
        )
        .with_config_path(cfg_path.clone());
        assert_eq!(app.tab, Tab::Service, "启动默认停在语音服务页");
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 1600.0));
        let frame =
            |app: &mut SettingsApp, events: Vec<egui::Event>, time: f64| -> egui::FullOutput {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(time),
                        events,
                        ..Default::default()
                    },
                    |ui| app.ui(ui),
                )
            };
        // 先正常画一帧语音服务页，找到顶部「性能统计」页签的位置
        let out0 = frame(&mut app, vec![], 0.0);
        let mut tab_pos: Option<Pos2> = None;
        fn walk(shape: &egui::Shape, out: &mut Option<Pos2>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(t) if t.galley.text() == "性能统计" && out.is_none() => {
                    *out = Some(t.pos + t.galley.size() / 2.0);
                }
                _ => {}
            }
        }
        for cs in &out0.shapes {
            walk(&cs.shape, &mut tab_pos);
        }
        let pos = tab_pos.expect("应画出「性能统计」页签");
        let _ = frame(&mut app, vec![egui::Event::PointerMoved(pos)], 0.1);
        let _ = frame(
            &mut app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }],
            0.2,
        );
        let _ = frame(
            &mut app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
            0.3,
        );
        assert_eq!(app.tab, Tab::Perf, "点击后应切到性能统计页");
        // 再跑几帧（模拟事件驱动重绘），输入框必须一直显示已保存的单价
        let _ = frame(&mut app, vec![], 0.4);
        let shown = frame(&mut app, vec![], 0.5);
        let mut texts = Vec::new();
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                _ => {}
            }
        }
        for cs in &shown.shapes {
            collect(&cs.shape, &mut texts);
        }
        assert!(
            texts.iter().any(|t| t == "2.5"),
            "重启后进入性能统计页，输入框应显示已保存单价 2.5，实际文字：{texts:?}"
        );
        assert_eq!(
            app.perf_price_inputs
                .get(&(Provider::Doubao, "seed-asr-realtime-2.0".to_string()))
                .map(String::as_str),
            Some("2.5"),
            "输入框草稿应回填为已保存单价"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 端到端回归：在「每小时价格」输入框里填 0.7 并点别处保存 → 写进 perf.json；
    /// 模拟关闭软件重开（从同一个文件重新加载）后，输入框仍显示 0.7、费用按 0.7 算。
    #[test]
    fn price_entered_in_input_persists_and_shows_after_restart() {
        require_cjk_font();
        let dir =
            std::env::temp_dir().join(format!("bbvoxi-perf-price-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("perf.json");
        let cfg_path = dir.join("config.json");
        let cfg = Config::default();
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        // 第一次运行：已有使用记录（未设单价），进性能统计页填 0.7
        {
            let perf = crate::perf::Perf::load_from(path.clone());
            perf.record_session(
                Provider::Qwen,
                "model-a",
                3_600_000,
                perf::Outcome::Success,
                None,
                None,
            );
            let shared_cfg = Arc::new(Mutex::new(cfg.clone()));
            let shared = Arc::new(Shared::with_storage(
                ctx.clone(),
                crate::history::History::memory(),
                perf,
            ));
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let mut app = SettingsApp::new(
                cfg.clone(),
                shared_cfg,
                shared,
                tx,
                Arc::new(AtomicBool::new(false)),
                ClipboardSync::for_tests(),
                WebdavService::for_tests(),
                crate::plugins::PluginManager::for_tests(),
            )
            .with_config_path(cfg_path.clone());
            app.tab = Tab::Perf;
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 1600.0));
            let frame =
                |app: &mut SettingsApp, events: Vec<egui::Event>, time: f64| -> egui::FullOutput {
                    ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            time: Some(time),
                            events,
                            ..Default::default()
                        },
                        |ui| app.ui(ui),
                    )
                };
            let out0 = frame(&mut app, vec![], 0.0);
            let mut model_rect: Option<Rect> = None;
            fn find(shape: &egui::Shape, out: &mut Option<Rect>) {
                match shape {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| find(s, out)),
                    egui::Shape::Text(t) if t.galley.text() == "model-a" && out.is_none() => {
                        *out = Some(Rect::from_min_size(t.pos, t.galley.size()));
                    }
                    _ => {}
                }
            }
            for cs in &out0.shapes {
                find(&cs.shape, &mut model_rect);
            }
            let model_rect = model_rect.expect("表格里应画出 model-a");
            // 与 perf_model_table 同一套列宽：窗口 640 − 面板 16×2 − 卡片 18×2 = 572
            let table_w = 640.0 - 16.0 * 2.0 - 18.0 * 2.0;
            let model_w = (table_w
                - (PERF_COL_PROVIDER_W
                    + PERF_COL_DURATION_W
                    + PERF_COL_PRICE_W
                    + PERF_COL_COST_W
                    + PERF_COL_GAP * 4.0))
                .max(48.0);
            // model-a 文字左边缘即模型列左边缘（第 1 列宽 96 + 列距 6 之后）
            let x_price =
                model_rect.left() + model_w + PERF_COL_GAP + PERF_COL_DURATION_W + PERF_COL_GAP;
            let field_w = PERF_COL_PRICE_W - 4.0;
            let input_center = Pos2::new(x_price + field_w / 2.0, model_rect.center().y);
            // 点进输入框
            let _ = frame(&mut app, vec![egui::Event::PointerMoved(input_center)], 0.1);
            let _ = frame(
                &mut app,
                vec![
                    egui::Event::PointerButton {
                        pos: input_center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    },
                    egui::Event::PointerButton {
                        pos: input_center,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
                0.2,
            );
            // 输入 0.7
            let out_typed = frame(&mut app, vec![egui::Event::Text("0.7".into())], 0.3);
            // 找到右下角「保存」按钮并点击（主人填完价格习惯点「保存」）
            let mut save_pos: Option<Pos2> = None;
            fn find_save(shape: &egui::Shape, out: &mut Option<Pos2>) {
                match shape {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| find_save(s, out)),
                    egui::Shape::Text(t) if t.galley.text() == "保存" && out.is_none() => {
                        *out = Some(t.pos + t.galley.size() / 2.0);
                    }
                    _ => {}
                }
            }
            for cs in &out_typed.shapes {
                find_save(&cs.shape, &mut save_pos);
            }
            let save_pos = save_pos.expect("底部操作栏应有「保存」按钮");
            let _ = frame(&mut app, vec![egui::Event::PointerMoved(save_pos)], 0.4);
            let _ = frame(
                &mut app,
                vec![egui::Event::PointerButton {
                    pos: save_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                }],
                0.5,
            );
            let _ = frame(
                &mut app,
                vec![egui::Event::PointerButton {
                    pos: save_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                }],
                0.6,
            );
            let _ = frame(&mut app, vec![], 0.7);
            let saved = app
                .shared
                .perf()
                .snapshot()
                .models
                .iter()
                .find(|m| m.model == "model-a")
                .and_then(|m| m.price_per_hour);
            assert_eq!(saved, Some(0.7), "输入 0.7 后点「保存」应保存单价");
        }
        // 第二次运行：模拟关闭软件重开，从磁盘重新加载
        let reloaded = crate::perf::Perf::load_from(path.clone());
        assert_eq!(
            reloaded.snapshot().models[0].price_per_hour,
            Some(0.7),
            "重开后单价应还在"
        );
        let shared_cfg = Arc::new(Mutex::new(cfg.clone()));
        let shared = Arc::new(Shared::with_storage(
            ctx.clone(),
            crate::history::History::memory(),
            reloaded,
        ));
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = SettingsApp::new(
            cfg,
            shared_cfg,
            shared,
            tx,
            Arc::new(AtomicBool::new(false)),
            ClipboardSync::for_tests(),
            WebdavService::for_tests(),
            crate::plugins::PluginManager::for_tests(),
        )
        .with_config_path(cfg_path.clone());
        app.tab = Tab::Perf;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 1600.0));
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                // 同一个 egui 上下文时间必须递增（第一次运行最后一帧是 0.6）
                time: Some(1.0),
                ..Default::default()
            },
            |ui| app.ui(ui),
        );
        let mut texts = Vec::new();
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                _ => {}
            }
        }
        for cs in &output.shapes {
            collect(&cs.shape, &mut texts);
        }
        assert!(
            texts.iter().any(|t| t == "0.7"),
            "重开后输入框应显示已保存的 0.7，实际：{texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "¥0.700"),
            "重开后费用应按 0.7 重新计算（¥0.700）"
        );
        assert!(
            cfg_path.is_file(),
            "点击底部「保存」必须写入注入的临时 config.json，而不是真实用户目录"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归：SettingsApp 的保存 / 即时设置 / 导入备份全部走注入的 config_path。
    #[test]
    fn settings_app_persists_and_backs_up_only_to_injected_config_path() {
        let dir = std::env::temp_dir().join(format!(
            "bbvoxi-ui-cfg-iso-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let cfg_path = dir.join("config.json");
        let before_import = dir.join("config.before-import.json");
        let ctx = egui::Context::default();
        let mut initial = Config::default();
        initial.qwen.api_key = "sk-old".into();
        let mut app = test_util::app(initial, |_| {}).with_config_path(cfg_path.clone());

        assert!(app.save());
        assert!(cfg_path.is_file());
        app.apply_theme_now(ctx.clone(), ThemeMode::Dark);
        let after_theme: Config =
            serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(after_theme.theme, ThemeMode::Dark);
        assert_eq!(after_theme.qwen.api_key, "sk-old");

        let mut imported = Config::default();
        imported.doubao.api_key = "sk-new".into();
        app.apply_import(&ctx, imported).unwrap();
        assert!(before_import.is_file(), "导入前备份必须落在临时目录");
        let after_import: Config =
            serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(after_import.doubao.api_key, "sk-new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn skin_cards(snap: &Snapshot, card_color: [u8; 4]) -> Vec<&RectI> {
        let mut cards: Vec<&RectI> = snap
            .rects
            .iter()
            .filter(|r| {
                r.fill == card_color && r.w > snap.w - 40.0 && r.w < snap.w - 10.0 && r.h > 40.0
            })
            .collect();
        cards.sort_by(|a, b| a.y.total_cmp(&b.y));
        cards
    }

    fn skin_btn_rect(snap: &Snapshot, label: &str) -> RectI {
        let t = snap
            .texts
            .iter()
            .filter(|t| t.s == label)
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap_or_else(|| panic!("找不到按钮文字「{label}」"));
        let (cx, cy) = (t.x + t.w * 0.5, t.y + t.h * 0.5);
        let mut rs: Vec<&RectI> = snap
            .rects
            .iter()
            .filter(|r| {
                r.h >= 20.0
                    && r.h <= 40.0
                    && r.w >= 30.0
                    && cx >= r.x
                    && cx <= r.x + r.w
                    && cy >= r.y
                    && cy <= r.y + r.h
            })
            .collect();
        rs.sort_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h)));
        assert!(!rs.is_empty(), "「{label}」文字外没找到按钮背景矩形");
        rs[0].clone()
    }

    fn skin_text<'a>(snap: &'a Snapshot, s: &str) -> &'a Text {
        snap.texts
            .iter()
            .find(|t| t.s == s)
            .unwrap_or_else(|| panic!("缺少文字「{s}」"))
    }

    #[test]
    fn skin_batch1_right_edges_align() {
        for dark in [false, true] {
            for w in [640.0_f32, 520.0] {
                let s = probe_with_theme(full_cfg(), w, 1600.0, dark, |_| {}, Tab::Service, |_| {});
                let card_color = Palette::of(dark).card.to_array();
                let cards = skin_cards(&s, card_color);
                assert_eq!(cards.len(), 3, "语音服务页应有 3 张卡片");
                let outer_right = w - 16.0;
                let inner_right = cards[0].x + cards[0].w - 19.0;

                let pill = s
                    .rects
                    .iter()
                    .filter(|r| (r.h - 32.0).abs() < 1.0 && r.y < 60.0)
                    .max_by(|a, b| a.x.total_cmp(&b.x))
                    .expect("右上角应有状态胶囊");
                assert!(
                    (pill.x + pill.w - outer_right).abs() <= 1.0,
                    "dark={dark} w={w} 状态胶囊右缘 {:.1} 应贴齐卡片外沿 {outer_right:.1}",
                    pill.x + pill.w
                );
                let save = skin_btn_rect(&s, "保存");
                assert!(
                    (save.x + save.w - outer_right).abs() <= 1.0,
                    "底部保存右缘 {:.1} 应贴齐 {outer_right:.1}",
                    save.x + save.w
                );
                let input_right = s
                    .rects
                    .iter()
                    .filter(|r| {
                        r.fill == Palette::of(dark).field.to_array()
                            && r.y > cards[0].y
                            && r.y + r.h < cards[0].y + cards[0].h
                            && r.w > 150.0
                            && (28.0..=34.0).contains(&r.h)
                    })
                    .map(|r| r.x + r.w)
                    .fold(0.0_f32, f32::max);
                assert!((input_right - inner_right).abs() <= 1.0);
                let clear = skin_btn_rect(&s, "清空");
                assert!(
                    (clear.x + clear.w - input_right).abs() <= 1.0,
                    "dark={dark} w={w} 历史卡清空右缘 {:.1} 应与输入框右缘 {input_right:.1} 对齐",
                    clear.x + clear.w
                );

                let opt =
                    probe_with_theme(full_cfg(), w, 1600.0, dark, |_| {}, Tab::Options, |_| {});
                let ocards = skin_cards(&opt, card_color);
                let export_r = skin_btn_rect(&opt, "导出配置");
                let import_r = skin_btn_rect(&opt, "导入配置");
                let group_right = (export_r.x + export_r.w).max(import_r.x + import_r.w);
                let opt_inner_right = ocards[2].x + ocards[2].w - 19.0;
                assert!(
                    (group_right - opt_inner_right).abs() <= 1.0,
                    "dark={dark} w={w} 导出/导入按钮组右缘 {group_right:.1} 应贴齐内容右沿 {opt_inner_right:.1}"
                );
            }
        }
    }

    #[test]
    fn skin_batch1_card_and_header_rhythm() {
        for dark in [false, true] {
            let card_color = Palette::of(dark).card.to_array();
            let service = probe_with_theme(
                full_cfg(),
                640.0,
                1800.0,
                dark,
                |_| {},
                Tab::Service,
                |_| {},
            );
            let sc = skin_cards(&service, card_color);
            for pair in sc.windows(2) {
                let gap = pair[1].y - (pair[0].y + pair[0].h);
                assert!(
                    (gap - 12.0).abs() <= 0.6,
                    "卡片净间距应为 12，实测 {gap:.2}"
                );
            }
            // 顶部页签也叫「语音服务」，必须限定在第一张卡片内部取卡片标题
            let base_title = service
                .texts
                .iter()
                .find(|t| t.s == "语音服务" && t.y >= sc[0].y && t.y < sc[0].y + 40.0)
                .expect("第一张卡片内应有语音服务标题");
            let base_x = base_title.x;
            let base_h = base_title.h;

            let general = probe_with_theme(
                full_cfg(),
                640.0,
                1800.0,
                dark,
                |_| {},
                Tab::General,
                |_| {},
            );
            let perf = probe_with_theme(full_cfg(), 640.0, 1800.0, dark, |_| {}, Tab::Perf, |_| {});

            for (snap, titles) in [
                (
                    &service,
                    &["语音服务", "个人词典（即时热词）", "历史记录"][..],
                ),
                (&general, &["录音悬浮条", "快捷键与设备", "启动与外观"][..]),
                (
                    &perf,
                    &[
                        "服务商使用时长与费用估算",
                        "语音识别性能",
                        "麦克风状态",
                        "最近一次识别失败",
                    ][..],
                ),
            ] {
                let cards = skin_cards(snap, card_color);
                for (idx, title_s) in titles.iter().enumerate() {
                    let card = cards[idx];
                    let t = snap
                        .texts
                        .iter()
                        .filter(|t| t.s == *title_s && t.y >= card.y && t.y < card.y + 50.0)
                        .min_by(|a, b| a.y.total_cmp(&b.y))
                        .unwrap_or_else(|| panic!("卡片内缺标题「{title_s}」"));
                    assert!(
                        (t.x - base_x).abs() <= 0.6 && (t.h - base_h).abs() <= 0.8,
                        "标题「{title_s}」字号/左缩进不一致：x={:.1}（基准 {base_x:.1}） h={:.1}（基准 {base_h:.1}）",
                        t.x, t.h
                    );
                    let desc = snap
                        .texts
                        .iter()
                        .filter(|d| {
                            d.s != *title_s
                                && (d.x - t.x).abs() <= 1.0
                                && d.y > t.y + 1.0
                                && d.y < t.y + 60.0
                        })
                        .min_by(|a, b| a.y.total_cmp(&b.y))
                        .unwrap_or_else(|| panic!("标题「{title_s}」下找不到说明文字"));
                    let gap = desc.y - (t.y + t.h);
                    assert!(
                        (gap - 3.0).abs() <= 0.6,
                        "dark={dark} 标题「{title_s}」到说明净间距应为 3，实测 {gap:.2}"
                    );
                }
            }

            // 640 宽下汇总格宽约 136px、三列指标格宽约 185px：只取三列指标格验横纵行距
            let mut cells: Vec<&RectI> = perf
                .rects
                .iter()
                .filter(|r| {
                    r.fill == Palette::of(dark).field.to_array()
                        && (160.0..=210.0).contains(&r.w)
                        && (50.0..=80.0).contains(&r.h)
                })
                .collect();
            cells.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
            let col_gap = cells[1].x - (cells[0].x + cells[0].w);
            let row1_bottom = cells
                .iter()
                .filter(|r| (r.y - cells[0].y).abs() < 1.0)
                .map(|r| r.y + r.h)
                .fold(0.0_f32, f32::max);
            let row2_top = cells
                .iter()
                .filter(|r| r.y > row1_bottom + 1.0)
                .map(|r| r.y)
                .fold(f32::INFINITY, f32::min);
            let row_gap = row2_top - row1_bottom;
            assert!(
                (col_gap - 8.0).abs() <= 0.6 && (row_gap - 8.0).abs() <= 0.6,
                "性能格子横向间距应等于纵向间距 8，实测横 {col_gap:.2} 纵 {row_gap:.2}"
            );
        }
    }

    #[test]
    fn skin_batch1_separators_have_exact_padding() {
        for (tight, expected) in [(false, 8.0_f32), (true, 4.0_f32)] {
            let ctx = egui::Context::default();
            crate::setup_cjk_font(&ctx);
            setup_style(&ctx);
            let p = Palette::of(false);
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
                    ..Default::default()
                },
                |ui| {
                    apply_widget_style(ui, &p);
                    ui.set_width(320.0);
                    ui.label(body("上方内容").color(p.text));
                    if tight {
                        sep_tight(ui, &p);
                    } else {
                        sep(ui, &p);
                    }
                    ui.label(body("下方内容").color(p.text));
                },
            );
            let mut snap = Snapshot {
                w: 400.0,
                h: 300.0,
                texts: Vec::new(),
                rects: Vec::new(),
            };
            for cs in &out.shapes {
                walk(&cs.shape, &mut snap);
            }
            let above = skin_text(&snap, "上方内容");
            let below = skin_text(&snap, "下方内容");
            let line = snap
                .rects
                .iter()
                .find(|r| r.fill == p.border.to_array() && r.h <= 2.0)
                .expect("缺少分隔线");
            let top_gap = line.y - (above.y + above.h);
            let bottom_gap = below.y - (line.y + line.h);
            assert!((top_gap - expected).abs() <= 0.6 && (bottom_gap - expected).abs() <= 0.6,
                "tight={tight} 分隔线上下净留白应为 {expected}，实测 {top_gap:.2} / {bottom_gap:.2}");
        }
    }

    #[test]
    fn skin_batch1_form_and_tag_columns_align() {
        for w in [640.0_f32, 520.0] {
            let mut cfg = full_cfg();
            cfg.provider = Provider::Qwen;
            cfg.qwen.model = "qwen-audio-3.1-asr-flash-streaming".into();
            let opt = probe_tab(cfg, w, 1800.0, |_| {}, Tab::Options);
            let label_ctrl = |label: &str| -> (f32, f32) {
                let t = skin_text(&opt, label);
                let cy = t.y + t.h * 0.5;
                let mut rs: Vec<&RectI> = opt
                    .rects
                    .iter()
                    .filter(|r| {
                        r.fill == Palette::of(false).field.to_array()
                            && r.x > t.x + 20.0
                            && r.w > 30.0
                            && (20.0..=45.0).contains(&r.h)
                            && cy >= r.y - 2.0
                            && cy <= r.y + r.h + 2.0
                    })
                    .collect();
                assert!(!rs.is_empty(), "「{label}」右侧找不到控件");
                rs.sort_by(|a, b| a.x.total_cmp(&b.x));
                (
                    rs[0].x,
                    rs.iter().map(|r| r.x + r.w).fold(0.0_f32, f32::max),
                )
            };
            let (silence_l, silence_r) = label_ctrl("停顿断句");
            let (count_l, count_r) = label_ctrl("取最近 N 条");
            assert!((count_l - silence_l).abs() <= 1.5 && (count_r - silence_r).abs() <= 1.5,
                "w={w} 取最近 N 条控件边界 ({count_l:.1}, {count_r:.1}) 应与停顿断句 ({silence_l:.1}, {silence_r:.1}) 对齐");

            let service = probe_tab(full_cfg(), w, 1200.0, |_| {}, Tab::Service);
            let api_label = skin_text(&service, "API Key");
            let api_cy = api_label.y + api_label.h * 0.5;
            let input_h = service
                .rects
                .iter()
                .filter(|r| {
                    r.fill == Palette::of(false).field.to_array()
                        && r.w > 200.0
                        && (25.0..=40.0).contains(&r.h)
                        && api_cy >= r.y
                        && api_cy <= r.y + r.h
                })
                .map(|r| r.h)
                .fold(f32::INFINITY, f32::min);
            let hint = service
                .texts
                .iter()
                .find(|t| t.s.contains("输入热词"))
                .expect("应有热词提示");
            let hcy = hint.y + hint.h * 0.5;
            let tag_h = service
                .rects
                .iter()
                .filter(|r| {
                    r.fill == Palette::of(false).field.to_array()
                        && r.w > 200.0
                        && (20.0..=60.0).contains(&r.h)
                        && hcy >= r.y
                        && hcy <= r.y + r.h
                })
                .map(|r| r.h)
                .fold(f32::INFINITY, f32::min);
            assert!(
                (tag_h - input_h).abs() <= 4.0,
                "w={w} 热词框高 {tag_h:.1} 与普通输入框高 {input_h:.1} 差太多"
            );
        }
    }

    #[test]
    fn skin_batch1_three_option_segments_match() {
        for dark in [false, true] {
            for w in [640.0_f32, 520.0] {
                let snap =
                    probe_with_theme(full_cfg(), w, 1800.0, dark, |_| {}, Tab::General, |_| {});
                let cards = skin_cards(&snap, Palette::of(dark).card.to_array());
                let groups = [
                    ["小", "中", "大"],
                    ["快 0.3 秒", "标准 0.45 秒", "慢 0.6 秒"],
                ];
                for labels in groups {
                    let mut rects: Vec<RectI> =
                        labels.iter().map(|l| skin_btn_rect(&snap, l)).collect();
                    rects.sort_by(|a, b| a.x.total_cmp(&b.x));
                    let r0 = rects[0].clone();
                    let card = cards
                        .iter()
                        .find(|c| r0.y >= c.y && r0.y < c.y + c.h)
                        .expect("分段按钮应在卡片内");
                    let inner_right = card.x + card.w - 19.0;
                    for r in &rects {
                        assert!(
                            (r.w - 104.0).abs() <= 0.8,
                            "三选一按钮宽应统一为 104，实测 {:.1}",
                            r.w
                        );
                    }
                    for pair in rects.windows(2) {
                        let gap = pair[1].x - (pair[0].x + pair[0].w);
                        assert!(
                            (gap - 6.0).abs() <= 0.8,
                            "三选一段间净间距应为 6，实测 {gap:.1}"
                        );
                    }
                    let right = rects[2].x + rects[2].w;
                    assert!((right - inner_right).abs() <= 1.0,
                        "dark={dark} w={w} 三选一组右缘 {right:.1} 应与卡片内容右沿 {inner_right:.1} 对齐");
                }
            }
        }
    }

    #[test]
    fn skin_batch1_buttons_and_typography_tokens() {
        let ctx = egui::Context::default();
        setup_style(&ctx);
        let style = ctx.global_style();
        assert!(
            (egui::TextStyle::Small.resolve(&style).size - 12.0).abs() < 0.01,
            "辅助说明字号应统一为 12px"
        );

        let p = Palette::of(false);
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                apply_widget_style(ui, &p);
                let ghost = ghost_button(ui, &p, "取消");
                assert!(
                    (ghost.rect.height() - 32.0).abs() <= 0.5,
                    "ghost 取消按钮高度应为 32，实测 {:.1}",
                    ghost.rect.height()
                );
                let danger_small = soft_danger_button(ui, &p, "清空", 64.0, 30.0, true);
                assert!(
                    (danger_small.rect.height() - 30.0).abs() <= 0.5,
                    "请求 30 高的危险按钮实测高度应准确，实测 {:.1}",
                    danger_small.rect.height()
                );
                ui.add_enabled_ui(false, |ui| {
                    primary_button(ui, &p, "启用…", 76.0, 30.0);
                });
            },
        );
        let mut snap = Snapshot {
            w: 600.0,
            h: 200.0,
            texts: Vec::new(),
            rects: Vec::new(),
        };
        for cs in &out.shapes {
            walk(&cs.shape, &mut snap);
        }
        // ghost 取消按钮的文字周围不应有实色灰底矩形
        let gtext = skin_text(&snap, "取消");
        let (gx, gy) = (gtext.x + gtext.w * 0.5, gtext.y + gtext.h * 0.5);
        assert!(
            !snap.rects.iter().any(|r| r.w < 200.0
                && r.h > 15.0
                && r.h < 40.0
                && gx >= r.x
                && gx <= r.x + r.w
                && gy >= r.y
                && gy <= r.y + r.h
                && r.fill != p.primary.to_array()),
            "ghost 按钮应为无底色的安静按钮"
        );
        // 禁用的紫色主按钮不应再使用高饱和紫色底
        let primary_like = snap
            .rects
            .iter()
            .filter(|r| (r.w - 76.0).abs() < 2.0 && (r.h - 30.0).abs() < 2.0);
        for r in primary_like {
            let [rr, gg, bb, _] = r.fill;
            let span = rr.max(gg).max(bb) - rr.min(gg).min(bb);
            assert!(
                span <= 18,
                "禁用主按钮底色应接近中性灰，实际 rgba={:?}",
                r.fill
            );
        }
        // 深浅色边框都应比原先更清楚，同时保持柔和
        for dark in [false, true] {
            let pal = Palette::of(dark);
            assert!(
                contrast_ratio(pal.border, pal.card) >= 1.45,
                "dark={dark} 卡片边框对比度不足：{:.2}",
                contrast_ratio(pal.border, pal.card)
            );
        }
    }

    #[test]
    fn skin_batch1_modal_group_widths_are_exact() {
        type Case = (Vec<(&'static str, u8, f32)>, f32);
        let cases: Vec<Case> = vec![
            (
                vec![("取消", 0, 72.0), ("清空", 2, 64.0)],
                72.0 + 8.0 + 64.0,
            ),
            (
                vec![("取消", 0, 72.0), ("全部清除", 2, 84.0)],
                72.0 + 8.0 + 84.0,
            ),
            (
                vec![("取消", 0, 72.0), ("导入并生效", 1, 112.0)],
                72.0 + 8.0 + 112.0,
            ),
            (
                vec![("取消", 0, 72.0), ("确认卸载", 2, 96.0)],
                72.0 + 8.0 + 96.0,
            ),
            (
                vec![("取消", 0, 72.0), ("安装", 1, 96.0)],
                72.0 + 8.0 + 96.0,
            ),
            (
                vec![("取消", 0, 72.0), ("现在更新", 1, 104.0)],
                72.0 + 8.0 + 104.0,
            ),
            (
                vec![
                    ("稍后", 0, 72.0),
                    ("保存并重启", 1, 116.0),
                    ("立刻重启", 3, 104.0),
                ],
                72.0 + 116.0 + 104.0 + 16.0,
            ),
            (
                vec![
                    ("取消", 0, 72.0),
                    ("不保存", 2, 72.0),
                    ("保存并关闭", 1, 104.0),
                ],
                72.0 * 2.0 + 8.0 * 2.0 + 104.0,
            ),
        ];
        for (spec, group_w) in cases {
            let ctx = egui::Context::default();
            crate::setup_cjk_font(&ctx);
            setup_style(&ctx);
            let p = Palette::of(false);
            let mut measured = Vec::new();
            let mut expected_right = 0.0_f32;
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 120.0))),
                    ..Default::default()
                },
                |ui| {
                    apply_widget_style(ui, &p);
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(Rect::from_min_size(
                                Pos2::new(20.0, 20.0),
                                Vec2::new(380.0, 60.0),
                            ))
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    expected_right = child.max_rect().right();
                    modal_footer(&mut child, group_w, |ui| {
                        for (label, kind, w) in &spec {
                            let r = match kind {
                                0 => ghost_button(ui, &p, label),
                                1 => primary_button(ui, &p, label, *w, 32.0),
                                3 => secondary_button(ui, &p, label, *w, 32.0),
                                _ => soft_danger_button(ui, &p, label, *w, 32.0, true),
                            };
                            measured.push((r.rect, *w));
                        }
                    });
                },
            );
            assert_eq!(measured.len(), spec.len());
            for (i, (r, expected_w)) in measured.iter().enumerate() {
                let want_w = if spec[i].1 == 0 { 72.0 } else { *expected_w };
                assert!(
                    (r.width() - want_w).abs() <= 0.6 && (r.height() - 32.0).abs() <= 0.6,
                    "弹窗按钮「{}」尺寸异常：实测 {:.1}x{:.1} 预期 {:.1}x32",
                    spec[i].0,
                    r.width(),
                    r.height(),
                    want_w
                );
                if i > 0 {
                    let gap = r.left() - measured[i - 1].0.right();
                    assert!(
                        (gap - 8.0).abs() <= 0.5,
                        "弹窗按钮间距应为 8，实测 {gap:.2}"
                    );
                }
            }
            let right = measured.last().unwrap().0.right();
            assert!((right - expected_right).abs() <= 0.6,
                "按钮组最右缘 {right:.2} 应贴齐弹窗内容右沿 {expected_right:.2}（组宽参数 {group_w}）");
        }
    }

    fn soft_hex32(s: &str) -> Color32 {
        let h = s.trim_start_matches('#');
        Color32::from_rgb(
            u8::from_str_radix(&h[0..2], 16).unwrap(),
            u8::from_str_radix(&h[2..4], 16).unwrap(),
            u8::from_str_radix(&h[4..6], 16).unwrap(),
        )
    }

    fn rgb_to_lab_cie76(c: Color32) -> (f64, f64, f64) {
        let [r, g, b, _] = c.to_array();
        let (r, g, b) = (linearize(r), linearize(g), linearize(b));
        let x = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047;
        let y = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 1.00000;
        let z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883;
        let f = |t: f64| {
            if t > 0.008856 {
                t.cbrt()
            } else {
                7.787 * t + 16.0 / 116.0
            }
        };
        let (fx, fy, fz) = (f(x), f(y), f(z));
        (116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz))
    }

    fn delta_e_cie76(a: Color32, b: Color32) -> f64 {
        let (l1, a1, b1) = rgb_to_lab_cie76(a);
        let (l2, a2, b2) = rgb_to_lab_cie76(b);
        ((l1 - l2).powi(2) + (a1 - a2).powi(2) + (b1 - b2).powi(2)).sqrt()
    }

    #[test]
    fn soft_theme_palettes_match_spec_and_wcag_contrast() {
        let specs = [
            (
                ThemeMode::Light,
                (
                    "#F5F4FA", "#FFFFFF", "#EFEDF7", "#CBC4DF", "#5B21B6", "#19162B",
                ),
            ),
            (
                ThemeMode::Dark,
                (
                    "#111018", "#1B1926", "#252236", "#413B58", "#734AE8", "#F3F1FA",
                ),
            ),
            (
                ThemeMode::LightBlue,
                (
                    "#EDF3F9", "#FBFDFF", "#E3EDF6", "#B1C7DA", "#286896", "#102130",
                ),
            ),
            (
                ThemeMode::Beige,
                (
                    "#F3EFE7", "#FDFBF7", "#EAE3D7", "#CBBCA5", "#6E462D", "#211912",
                ),
            ),
            (
                ThemeMode::LightGreen,
                (
                    "#ECF4EF", "#FAFDFB", "#E1ECE5", "#ADC7B7", "#1F6A78", "#11261A",
                ),
            ),
        ];
        for (mode, (bg, card, field, border, primary, text)) in specs {
            let p = Palette::for_mode(mode);
            assert_eq!(p.bg, soft_hex32(bg), "{mode:?} bg 色值");
            assert_eq!(p.card, soft_hex32(card), "{mode:?} card 色值");
            assert_eq!(p.field, soft_hex32(field), "{mode:?} field 色值");
            assert_eq!(p.border, soft_hex32(border), "{mode:?} border 色值");
            assert_eq!(p.primary, soft_hex32(primary), "{mode:?} primary 色值");
            assert_eq!(p.text, soft_hex32(text), "{mode:?} text 色值");
        }

        for mode in [
            ThemeMode::Light,
            ThemeMode::Dark,
            ThemeMode::LightBlue,
            ThemeMode::Beige,
            ThemeMode::LightGreen,
        ] {
            let p = Palette::for_mode(mode);
            let is_dark = mode == ThemeMode::Dark;
            let (l_bg, l_card, l_field) = (
                relative_luminance(p.bg),
                relative_luminance(p.card),
                relative_luminance(p.field),
            );
            if is_dark {
                assert!(
                    l_field > l_card && l_card > l_bg,
                    "{mode:?} 深色表面层次应满足 field > card > bg，实测 {l_field:.3}/{l_card:.3}/{l_bg:.3}"
                );
            } else {
                assert!(
                    l_card > l_bg && l_bg > l_field,
                    "{mode:?} 浅色表面层次应满足 card > bg > field（输入框凹槽），实测 {l_card:.3}/{l_bg:.3}/{l_field:.3}"
                );
            }

            let mut bad = Vec::new();
            let mut ck = |what: &str, fg: Color32, surf: Color32| {
                let r = contrast_ratio(fg, surf);
                if r < 4.5 {
                    bad.push(format!("{what}={r:.2}"));
                }
            };
            for (sn, s) in [("card", p.card), ("field", p.field), ("bg", p.bg)] {
                ck(&format!("text/{sn}"), p.text, s);
                ck(&format!("muted/{sn}"), p.muted, s);
            }
            for (sn, s) in [("card", p.card), ("bg", p.bg), ("field", p.field)] {
                for (n, c) in [("ok", p.ok), ("warn", p.warn), ("danger", p.danger)] {
                    ck(&format!("{n}/{sn}"), c, s);
                }
            }
            ck("ok/ok_bg", p.ok, p.ok_bg);
            ck("warn/warn_bg", p.warn, p.warn_bg);
            ck("danger/danger_bg", p.danger, p.danger_bg);
            ck("white/primary", Color32::WHITE, p.primary);
            ck("accent/card", p.accent, p.card);
            ck("accent/field", p.accent, p.field);
            ck("accent/tint", p.accent, tint_over(p.card, p.accent));
            // 禁用主按钮 / 禁用危险按钮按不透明 p.field 底 + p.muted 字绘制
            ck("disabled_primary_text", p.muted, p.field);
            // 其他走 DISABLED_ALPHA 的禁用控件（含输入框内禁用文字）也必须 ≥ 4.5
            ck(
                "disabled_text_card",
                blend_over(p.card, p.text, DISABLED_ALPHA),
                p.card,
            );
            ck(
                "disabled_text_field",
                blend_over(p.field, p.text, DISABLED_ALPHA),
                p.field,
            );
            assert!(bad.is_empty(), "{mode:?} 对比度不达标：{bad:?}");
            assert!(
                contrast_ratio(p.border, p.card) >= 1.45,
                "{mode:?} 卡片边框太浅"
            );
            assert!(
                contrast_ratio(p.border, p.field) >= 1.45,
                "{mode:?} 输入框边框太浅"
            );
            let off_knob = if is_dark {
                Color32::from_rgb(0xE4, 0xE1, 0xF0)
            } else {
                Color32::WHITE
            };
            assert!(
                contrast_ratio(off_knob, p.toggle_off) >= 3.0,
                "{mode:?} 开关关闭态圆点与轨道对比度不足：{:.2}",
                contrast_ratio(off_knob, p.toggle_off)
            );
            for (name, c) in [("ok", p.ok), ("warn", p.warn), ("danger", p.danger)] {
                let de = delta_e_cie76(p.accent, c);
                assert!(
                    de >= 30.0,
                    "{mode:?} accent 与 {name} 色差过小：ΔE={de:.1}（需 ≥ 30）"
                );
            }
            let de_pri_ok = delta_e_cie76(p.primary, p.ok);
            assert!(
                de_pri_ok >= 30.0,
                "{mode:?} primary 与 ok 色差过小：ΔE={de_pri_ok:.1}（需 ≥ 30）"
            );
            assert_eq!(p.muted.to_array()[3], 255, "{mode:?} muted 必须不透明");
        }
    }

    fn soft_probe_render(mode: ThemeMode) -> (Snapshot, bool) {
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        apply_theme(&ctx, mode);
        let mut app = test_util::app(Config::default(), |_| {});
        app.tab = Tab::Service;
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 900.0))),
                ..Default::default()
            },
            |ui| app.ui(ui),
        );
        let dark_mode = ctx.global_style().visuals.dark_mode;
        let mut snap = Snapshot {
            w: 640.0,
            h: 900.0,
            texts: Vec::new(),
            rects: Vec::new(),
        };
        for cs in &out.shapes {
            walk(&cs.shape, &mut snap);
        }
        (snap, dark_mode)
    }

    #[test]
    fn soft_apply_theme_renders_matching_palette_and_egui_mode() {
        let cases = [
            (ThemeMode::Light, "#FFFFFF", "#5B21B6", false),
            (ThemeMode::Dark, "#1B1926", "#734AE8", true),
            (ThemeMode::LightBlue, "#FBFDFF", "#286896", false),
            (ThemeMode::Beige, "#FDFBF7", "#6E462D", false),
            (ThemeMode::LightGreen, "#FAFDFB", "#1F6A78", false),
        ];
        for (mode, card_hex, primary_hex, want_dark) in cases {
            let (snap, dark_mode) = soft_probe_render(mode);
            assert_eq!(dark_mode, want_dark, "{mode:?} egui dark_mode 明暗模式不对");
            let want_card = soft_hex32(card_hex).to_array();
            let want_primary = soft_hex32(primary_hex).to_array();
            assert!(snap.rects.iter().any(|r| r.fill == want_card && r.w > 500.0),
                "{mode:?} 页面实际卡片底色应为 {card_hex}（若仍是默认白/紫，说明 app.ui 只按 dark_mode 取了默认色）");
            assert!(
                snap.rects
                    .iter()
                    .any(|r| r.fill == want_primary && (r.w - 68.0).abs() < 3.0),
                "{mode:?} 页面主按钮底色应为 {primary_hex}"
            );
        }
    }

    #[test]
    fn soft_theme_picker_2x3_grid_and_click_in_memory() {
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        apply_theme(&ctx, ThemeMode::Light);
        let p = Palette::for_mode(ThemeMode::Light);
        let labels = ["跟随系统", "浅紫", "浅蓝", "米白", "浅绿", "深色"];
        let last_ret = std::cell::Cell::new(None::<ThemeMode>);
        let frame = |cur: &mut ThemeMode, events: Vec<egui::Event>, t: f64| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 300.0))),
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ui| {
                    apply_widget_style(ui, &p);
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(Rect::from_min_size(
                                Pos2::new(30.0, 20.0),
                                Vec2::new(570.0, 240.0),
                            ))
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    child.set_width(570.0);
                    let r = theme_picker(&mut child, &p, cur);
                    last_ret.set(r);
                },
            )
        };
        let mut cur = ThemeMode::Beige;
        let out = frame(&mut cur, vec![], 0.0);
        let mut snap = Snapshot {
            w: 700.0,
            h: 300.0,
            texts: Vec::new(),
            rects: Vec::new(),
        };
        for cs in &out.shapes {
            walk(&cs.shape, &mut snap);
        }
        let mut row0: Vec<RectI> = Vec::new();
        let mut row1: Vec<RectI> = Vec::new();
        for (i, l) in labels.iter().enumerate() {
            let r = skin_btn_rect(&snap, l);
            assert!(
                (r.h - 36.0).abs() <= 0.8,
                "主题色板按钮高度应统一 36，实测 {:.1}",
                r.h
            );
            if i < 3 {
                row0.push(r);
            } else {
                row1.push(r);
            }
        }
        row0.sort_by(|a, b| a.x.total_cmp(&b.x));
        row1.sort_by(|a, b| a.x.total_cmp(&b.x));
        for row in [&row0, &row1] {
            assert!(
                (row[0].x - 30.0).abs() <= 1.0 && (row[2].x + row[2].w - 600.0).abs() <= 1.0,
                "每行三格必须贴齐容器左右边界 30..600：实际 {:.1}..{:.1}",
                row[0].x,
                row[2].x + row[2].w
            );
            for pair in row.windows(2) {
                assert!((pair[0].w - row[0].w).abs() <= 0.8, "同一行三格必须等宽");
                assert!(
                    (pair[1].x - (pair[0].x + pair[0].w) - 8.0).abs() <= 0.8,
                    "三格横向净间距应为 8"
                );
            }
        }
        for i in 0..3 {
            assert!(
                (row1[i].x - row0[i].x).abs() <= 1.0,
                "上下两行同列必须左对齐"
            );
        }
        assert!(
            (row1[0].y - (row0[0].y + row0[0].h) - 8.0).abs() <= 0.8,
            "两行纵向净间距应为 8"
        );
        let beige_btn = skin_btn_rect(&snap, "米白");
        assert_eq!(
            beige_btn.fill,
            tint_over(p.card, p.accent).to_array(),
            "当前选中的米白主题按钮应有选中底"
        );

        // 纯内存点击「浅蓝」「深色」「跟随系统」：不经过 SettingsApp，不写任何配置文件
        for (idx, (label, want)) in [
            ("浅蓝", ThemeMode::LightBlue),
            ("深色", ThemeMode::Dark),
            ("跟随系统", ThemeMode::System),
        ]
        .into_iter()
        .enumerate()
        {
            let r = skin_btn_rect(&snap, label);
            let pos = Pos2::new(r.x + r.w * 0.5, r.y + r.h * 0.5);
            let base = 1.0 + idx as f64 * 0.5;
            let _ = frame(
                &mut cur,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    },
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
                base,
            );
            assert_eq!(cur, want, "点击「{label}」后选择器当前值应变成对应主题");
            assert_eq!(
                last_ret.get(),
                Some(want),
                "点击「{label}」返回值应回报被选中的主题"
            );
        }
    }

    #[test]
    fn discard_changes_restores_persistent_hook_state() {
        let _guard = hotkey::PERSISTENT_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = test_util::app(Config::default(), |_| {});
        assert_eq!(hotkey::persistent_snapshot_for_tests().1, "double:ctrl");

        // 未保存关掉持久开关 + 改掉手势并立即应用到钩子
        app.edit.persistent.enabled = false;
        app.apply_persistent_to_hook();
        assert!(
            !hotkey::persistent_snapshot_for_tests().0,
            "前置：临时关闭后运行时钩子确实关了"
        );

        // 选「不保存」：界面和钩子都必须回到已保存的开启 + 默认双击 Ctrl
        app.discard_changes();
        assert!(app.edit.persistent.enabled);
        let (hook_on, hook_start) = hotkey::persistent_snapshot_for_tests();
        assert!(
            hook_on,
            "选「不保存」后持久输入钩子必须恢复已保存的开启状态"
        );
        assert_eq!(hook_start, "double:ctrl", "钩子手势也必须回滚到已保存手势");

        // 开关保持开但手势未保存被改，丢弃时同样回滚手势
        app.edit.persistent.start = "combo:ctrl+alt".into();
        app.apply_persistent_to_hook();
        assert_eq!(hotkey::persistent_snapshot_for_tests().1, "combo:ctrl+alt");
        app.discard_changes();
        assert_eq!(hotkey::persistent_snapshot_for_tests().1, "double:ctrl");
    }

    #[test]
    fn plugin_hotkey_save_rejects_persistent_gesture_conflict() {
        assert!(
            persistent_allows_plugin(true, "combo:ctrl+alt", None, "ctrl+win", "ctrl+alt").is_err()
        );
        assert!(
            persistent_allows_plugin(false, "combo:ctrl+alt", None, "ctrl+win", "ctrl+alt").is_ok()
        );
        assert!(
            persistent_allows_plugin(true, "double:ctrl", None, "ctrl+win", "ctrl+alt").is_ok()
        );

        let _guard = hotkey::PERSISTENT_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut cfg = Config::default();
        cfg.persistent.start = "combo:ctrl+alt".into();
        let mut app = test_util::app(cfg.clone(), |_| {});
        app.saved = cfg.clone();

        let cand = hotkey::parse("ctrl+alt").unwrap();
        let save_called = std::cell::Cell::new(false);
        app.save_plugin_hotkey_with(cand, |_| {
            save_called.set(true);
            Ok(())
        });
        assert!(!save_called.get(), "与持久手势冲突的插件快捷键绝不能写盘");
        assert_eq!(
            app.saved.plugin_voice.hotkey, cfg.plugin_voice.hotkey,
            "保存被拒时旧插件快捷键保持不变"
        );
        assert!(
            app.plugin_hotkey_error
                .as_deref()
                .is_some_and(|e| e.contains("冲突")),
            "拒绝时必须把冲突原因显示给用户：{:?}",
            app.plugin_hotkey_error
        );

        let ok_cand = hotkey::parse("alt+f2").unwrap();
        let ok_called = std::cell::Cell::new(false);
        app.save_plugin_hotkey_with(ok_cand, |_| {
            ok_called.set(true);
            Ok(())
        });
        assert!(ok_called.get(), "不冲突的新快捷键应照常保存");
        assert_eq!(app.saved.plugin_voice.hotkey, ok_cand.to_config());

        // 开启插件语音总开关时，也不能把与持久手势冲突的已存组合直接落盘生效
        let mut cfg2 = Config::default();
        cfg2.persistent.start = "combo:ctrl+alt".into();
        cfg2.plugin_voice.enabled = false;
        cfg2.plugin_voice.hotkey = "ctrl+alt".into();
        let mut app2 = test_util::app(cfg2.clone(), |_| {});
        app2.saved = cfg2;
        let enable_saved = std::cell::Cell::new(false);
        app2.set_plugin_voice_enabled_with(true, |_| {
            enable_saved.set(true);
            Ok(())
        });
        assert!(
            !enable_saved.get(),
            "开启插件语音时若与持久手势冲突也不能直接落盘"
        );
        hotkey::set_persistent(true, hotkey::Gesture::parse("double:ctrl").ok(), None, 450);
    }

    #[test]
    fn action_buttons_center_text_in_top_down_min_layout() {
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        let p = Palette::of(false);
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                apply_widget_style(ui, &p);
                let mut c1 = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_min_size(
                            Pos2::new(20.0, 20.0),
                            Vec2::new(64.0, 30.0),
                        ))
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                let _ = soft_danger_button(&mut c1, &p, "清空", 64.0, 30.0, true);
                let mut c2 = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_min_size(
                            Pos2::new(20.0, 80.0),
                            Vec2::new(68.0, 30.0),
                        ))
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                let _ = secondary_button(&mut c2, &p, "刷新", 68.0, 30.0);
            },
        );
        let mut snap = Snapshot {
            w: 400.0,
            h: 200.0,
            texts: Vec::new(),
            rects: Vec::new(),
        };
        for cs in &out.shapes {
            walk(&cs.shape, &mut snap);
        }
        for (label, bx, bw) in [("清空", 20.0_f32, 64.0_f32), ("刷新", 20.0, 68.0)] {
            let t = skin_text(&snap, label);
            let left_pad = t.x - bx;
            let right_pad = (bx + bw) - (t.x + t.w);
            assert!(
                (left_pad - right_pad).abs() <= 1.5,
                "「{label}」按钮文字必须居中：left={left_pad:.1} right={right_pad:.1}"
            );
        }
    }

    #[test]
    fn disabled_soft_danger_button_uses_neutral_field_and_muted_text() {
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        let p = Palette::of(false);
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 120.0))),
                ..Default::default()
            },
            |ui| {
                apply_widget_style(ui, &p);
                let _ = soft_danger_button(ui, &p, "清空", 64.0, 30.0, false);
            },
        );
        let mut snap = Snapshot {
            w: 300.0,
            h: 120.0,
            texts: Vec::new(),
            rects: Vec::new(),
        };
        for cs in &out.shapes {
            walk(&cs.shape, &mut snap);
        }
        assert!(
            snap.rects
                .iter()
                .any(|r| r.fill == p.field.to_array() && (r.w - 64.0).abs() < 1.0),
            "禁用的危险按钮底色应为不透明中性 p.field"
        );
        assert!(
            !snap
                .rects
                .iter()
                .any(|r| r.fill == p.danger_bg.to_array() && (r.w - 64.0).abs() < 1.0),
            "禁用的危险按钮不应保留淡红底"
        );
    }

    #[test]
    fn plugin_install_confirm_renders_chinese_capability_and_permission_labels() {
        let root =
            std::env::temp_dir().join(format!("bbvoxi_ui_perm_test_{}", uuid::Uuid::new_v4()));
        let tmp = root.join("demo-ui-test");
        std::fs::create_dir_all(&tmp).unwrap();
        let manifest = r#"{
            "id": "demo-ui-test",
            "name": "演示插件",
            "version": "1.0.0",
            "description": "测试中文映射",
            "author": "Test",
            "entry": "plugin.exe",
            "api_version": 1,
            "capabilities": ["text_transform"],
            "events": [],
            "permissions": ["read_input_text", "return_text", "own_config"],
            "run_mode": "on_demand",
            "enabled_by_default": false,
            "config_file": "config.json",
            "idle_timeout_secs": 60
        }"#;
        std::fs::write(tmp.join("plugin.json"), manifest).unwrap();
        std::fs::write(tmp.join("plugin.exe"), b"").unwrap();
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        let p = Palette::of(false);
        let mut app = test_util::app(Config::default(), |_| {});
        app.plugin_install_confirm = Some(tmp.clone());
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 600.0))),
            ..Default::default()
        };
        let _ = ctx.run_ui(input(), |ui| app.plugin_dialogs(ui.ctx(), &p));
        let out = ctx.run_ui(input(), |ui| app.plugin_dialogs(ui.ctx(), &p));
        let mut snap = Snapshot {
            w: 640.0,
            h: 600.0,
            texts: Vec::new(),
            rects: Vec::new(),
        };
        for cs in &out.shapes {
            walk(&cs.shape, &mut snap);
        }
        let all: String = snap.texts.iter().map(|t| t.s.as_str()).collect();
        assert!(all.contains("文本处理"), "安装弹窗应显示中文能力名：{all}");
        assert!(
            all.contains("读取输入文本")
                && all.contains("返回处理文本")
                && all.contains("读写自身配置"),
            "安装弹窗应显示中文权限名：{all}"
        );
        assert!(
            !all.contains("read_input_text") && !all.contains("text_transform"),
            "安装弹窗不应露出英文内部代码：{all}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cloud_restore_dialog_warns_about_plaintext_api_key() {
        let mut cfg = Config::default();
        cfg.qwen.api_key = "sk-demo".into();
        let mut app = test_util::app(Config::default(), |_| {});
        app.cloud_restore_preview = Some(backup::FullBackupPreview {
            config: cfg,
            exported_at: "2026-12-30 04:00:00".into(),
            app_version: "1.10.5".into(),
            history: vec![],
            perf: serde_json::json!({}),
        });
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        let p = Palette::of(false);
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 600.0))),
            ..Default::default()
        };
        let _ = ctx.run_ui(input(), |ui| app.cloud_restore_dialog(ui.ctx(), &p));
        let out = ctx.run_ui(input(), |ui| app.cloud_restore_dialog(ui.ctx(), &p));
        let mut snap = Snapshot {
            w: 640.0,
            h: 600.0,
            texts: Vec::new(),
            rects: Vec::new(),
        };
        for cs in &out.shapes {
            walk(&cs.shape, &mut snap);
        }
        assert!(
            snap.texts.iter().any(|t| t.s.contains("明文 API Key")),
            "云端恢复弹窗含密钥时必须提示明文 API Key 风险"
        );
    }

    #[test]
    fn update_installed_dialog_with_unsaved_uses_single_primary_button() {
        let mut app = test_util::app(full_cfg(), |_| {});
        app.edit.options.smooth = !app.edit.options.smooth;
        app.update = UpdateState::Installed {
            version: "1.11.0".into(),
        };
        let ctx = egui::Context::default();
        crate::setup_cjk_font(&ctx);
        setup_style(&ctx);
        let p = Palette::of(false);
        let input = |t: f64| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 600.0))),
            time: Some(t),
            ..Default::default()
        };
        let _ = ctx.run_ui(input(0.0), |ui| app.update_dialogs(ui.ctx(), &p));
        let out = ctx.run_ui(input(1.0), |ui| app.update_dialogs(ui.ctx(), &p));
        let mut snap = Snapshot {
            w: 640.0,
            h: 600.0,
            texts: Vec::new(),
            rects: Vec::new(),
        };
        for cs in &out.shapes {
            walk(&cs.shape, &mut snap);
        }
        let primary_count = snap
            .rects
            .iter()
            .filter(|r| r.fill == p.primary.to_array() && (r.h - 32.0).abs() < 1.0)
            .count();
        assert_eq!(
            primary_count, 1,
            "有未保存改动时更新完成弹窗应只有 1 个实心主按钮（保存并重启），实测 {primary_count}"
        );
        assert!(
            snap.rects.iter().any(|r| r.fill == p.field.to_array()
                && (r.w - 104.0).abs() < 1.0
                && (r.h - 32.0).abs() < 1.0),
            "有未保存改动时「立刻重启」应降为次要按钮（p.field）"
        );
    }

    #[test]
    fn history_empty_state_renders_recessed_card() {
        let snap = probe_tab(full_cfg(), 640.0, 900.0, |_| {}, Tab::Service);
        let empty_title = skin_text(&snap, "还没有历史记录");
        let p = Palette::of(false);
        assert!(
            snap.rects.iter().any(|r| {
                r.fill == p.field.to_array()
                    && r.w > 400.0
                    && empty_title.y >= r.y
                    && empty_title.y <= r.y + r.h
            }),
            "历史记录为空时应渲染 p.field 凹槽引导卡"
        );
    }
}
