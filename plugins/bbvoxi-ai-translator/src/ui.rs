//! 插件独立设置窗口的 egui 界面（`settings.exe` 使用）。
//!
//! 设计目标（简洁、现代、实用的 Windows 桌面设置界面）：
//! - 顶部标题 + 版本号 + 分区卡片，基础/API 默认展开，高级设置默认折叠；
//! - 浅色/深色跟随系统（也可手动切换），蓝紫主色、绿色成功、红色错误、中性灰；
//! - 圆角矩形控件、适度留白、统一控件高度/间距/字号，不使用夸张动画或大量渐变；
//! - 所有文字为简体中文，错误提示可读；
//! - 网络请求（测试连接、翻译测试）全部在后台线程执行，UI 线程只轮询结果，
//!   测试期间按钮显示加载状态并禁用，防止重复点击；
//! - 关闭窗口时若有未保存改动会弹出确认（保存并关闭 / 不保存 / 取消）。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke};

use crate::config::{self, Config, GlossaryItem, Mode, CONFIG_VERSION, GLOSSARY_MAX_ITEMS};
use crate::lang::{self, CUSTOM_LANGUAGE};
use crate::prompt::Style;
use crate::translate;

/// 界面用配色（浅色/深色两套，对比度充足）。
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub card: Color32,
    pub field: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub primary: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub danger: Color32,
    /// 主按钮上的文字色
    pub on_primary: Color32,
}

impl Palette {
    pub fn of(dark: bool) -> Self {
        if dark {
            Self {
                bg: Color32::from_rgb(0x16, 0x17, 0x1C),
                card: Color32::from_rgb(0x1F, 0x21, 0x28),
                field: Color32::from_rgb(0x2A, 0x2D, 0x36),
                border: Color32::from_rgb(0x3A, 0x3E, 0x4A),
                text: Color32::from_rgb(0xEC, 0xEE, 0xF3),
                muted: Color32::from_rgb(0xA0, 0xA6, 0xB4),
                accent: Color32::from_rgb(0x9D, 0x9B, 0xFA),
                primary: Color32::from_rgb(0x5B, 0x5B, 0xE8),
                ok: Color32::from_rgb(0x4F, 0xE3, 0xA1),
                warn: Color32::from_rgb(0xF5, 0xC2, 0x6B),
                danger: Color32::from_rgb(0xFF, 0x8A, 0x94),
                on_primary: Color32::WHITE,
            }
        } else {
            Self {
                bg: Color32::from_rgb(0xF4, 0xF5, 0xF8),
                card: Color32::WHITE,
                field: Color32::from_rgb(0xF7, 0xF8, 0xFB),
                border: Color32::from_rgb(0xE1, 0xE4, 0xEC),
                text: Color32::from_rgb(0x1B, 0x1E, 0x27),
                muted: Color32::from_rgb(0x67, 0x6E, 0x7E),
                accent: Color32::from_rgb(0x4F, 0x46, 0xE5),
                primary: Color32::from_rgb(0x4F, 0x46, 0xE5),
                ok: Color32::from_rgb(0x0B, 0x7A, 0x4B),
                warn: Color32::from_rgb(0x9A, 0x5B, 0x00),
                danger: Color32::from_rgb(0xB4, 0x23, 0x3A),
                on_primary: Color32::WHITE,
            }
        }
    }
}

/// 全局样式：字号档位、控件圆角、间距、滚动条。
pub fn setup_style(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(10.0, 10.0);
        style.spacing.button_padding = egui::vec2(14.0, 8.0);
        style.spacing.interact_size.y = 34.0;
        for w in [
            &mut style.visuals.widgets.inactive,
            &mut style.visuals.widgets.hovered,
            &mut style.visuals.widgets.active,
            &mut style.visuals.widgets.open,
        ] {
            w.corner_radius = CornerRadius::same(8);
        }
        style.text_styles = [
            (egui::TextStyle::Heading, egui::FontId::proportional(20.0)),
            (egui::TextStyle::Body, egui::FontId::proportional(14.0)),
            (egui::TextStyle::Button, egui::FontId::proportional(14.0)),
            (egui::TextStyle::Small, egui::FontId::proportional(12.0)),
            (egui::TextStyle::Monospace, egui::FontId::monospace(13.0)),
        ]
        .into();
        let mut scroll = egui::style::ScrollStyle::thin();
        scroll.dormant_handle_opacity = 0.30;
        scroll.active_handle_opacity = 0.45;
        scroll.dormant_background_opacity = 0.0;
        scroll.active_background_opacity = 0.0;
        style.spacing.scroll = scroll;
        style.animation_time = 0.1;
    });
}

/// 把系统字体文件以只读方式映射进内存（与 BBVoxi 主程序同一做法）：
/// egui 创建 FontFace 时会把字体字节再复制一份，整份 `fs::read` 会让内存里同时存多份
/// 字体字节（微软雅黑常规 18MB + 粗体 16MB 实测多占约 74MB）。映射为 `'static` 只读切片
/// 后共享同一段映射，堆里不再存字体字节，没画到的字形页也不会被读进内存。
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
    // 关闭映射对象与文件句柄不会撤销视图：系统保持文件打开直到最后一个视图解除映射。
    unsafe {
        let _ = CloseHandle(mapping);
    }
    drop(file);
    let ptr = view.Value;
    if ptr.is_null() {
        return None;
    }
    // SAFETY: ptr 指向刚建立的只读文件映射视图，长度取自文件元数据；视图永不解除映射。
    Some(unsafe { std::slice::from_raw_parts(ptr as *const u8, len_usize) })
}

#[cfg(not(windows))]
fn map_font_file(_path: &str) -> Option<&'static [u8]> {
    None
}

fn load_font(path: &str) -> Option<egui::FontData> {
    if let Some(bytes) = map_font_file(path) {
        return Some(egui::FontData::from_static(bytes));
    }
    std::fs::read(path).ok().map(egui::FontData::from_owned)
}

/// 加载系统中文字体（微软雅黑常规/粗体 + Segoe UI），失败时退回 egui 默认字体。
pub fn setup_cjk_font(ctx: &egui::Context) {
    const CJK: [&str; 2] = [
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\simhei.ttf",
    ];
    const CJK_BOLD: &str = "C:\\Windows\\Fonts\\msyhbd.ttc";
    const LATIN: &str = "C:\\Windows\\Fonts\\segoeui.ttf";
    const LATIN_BOLD: &str = "C:\\Windows\\Fonts\\segoeuib.ttf";

    let mut fonts = egui::FontDefinitions::default();
    let mut cjk_ok = false;
    if let Some(data) = CJK.iter().find_map(|p| load_font(p)) {
        fonts.font_data.insert("cjk".to_owned(), data.into());
        cjk_ok = true;
    }
    let mut cjk_bold_ok = false;
    if let Some(data) = load_font(CJK_BOLD) {
        fonts.font_data.insert("cjk_bold".to_owned(), data.into());
        cjk_bold_ok = true;
    }
    let mut latin_ok = false;
    if let Some(data) = load_font(LATIN) {
        fonts.font_data.insert("latin".to_owned(), data.into());
        latin_ok = true;
    }
    let mut latin_bold_ok = false;
    if let Some(data) = load_font(LATIN_BOLD) {
        fonts.font_data.insert("latin_bold".to_owned(), data.into());
        latin_bold_ok = true;
    }
    let defaults = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut proportional = Vec::new();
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
    // 粗体字族（末尾挂回 Proportional 作为生僻字/符号/emoji 兜底，避免粗体文字缺字成方块）
    let mut bold = Vec::new();
    if latin_bold_ok {
        bold.push("latin_bold".to_owned());
    }
    if cjk_bold_ok {
        bold.push("cjk_bold".to_owned());
    }
    if let Some(regular) = fonts.families.get(&egui::FontFamily::Proportional) {
        bold.extend(regular.iter().cloned());
    }
    fonts
        .families
        .insert(egui::FontFamily::Name("bold".into()), bold.clone());
    ctx.set_fonts(fonts);
}

fn bold(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("bold".into()))
}

fn heading(text: impl Into<String>) -> RichText {
    RichText::new(text).font(bold(20.0))
}

fn section_title(text: impl Into<String>) -> RichText {
    RichText::new(text).font(bold(15.0))
}

fn body(text: impl Into<String>) -> RichText {
    RichText::new(text).size(14.0)
}

fn small(text: impl Into<String>) -> RichText {
    RichText::new(text).size(12.0)
}

fn wrap_label(ui: &mut egui::Ui, text: RichText) -> egui::Response {
    ui.add(egui::Label::new(text).wrap())
}

/// 主色按钮（圆角矩形，不是大胶囊）。
fn primary_button(ui: &mut egui::Ui, p: &Palette, text: &str, w: f32) -> egui::Response {
    let btn = egui::Button::new(RichText::new(text).font(bold(14.0)).color(p.on_primary))
        .fill(p.primary)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(8));
    ui.add_sized([w, 34.0], btn)
}

/// 次要按钮（白底描边）。
fn secondary_button(ui: &mut egui::Ui, p: &Palette, text: &str, w: f32) -> egui::Response {
    let btn = egui::Button::new(RichText::new(text).color(p.text))
        .fill(p.field)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(8));
    ui.add_sized([w, 34.0], btn)
}

/// 纯文字按钮（取消等）。
fn ghost_button(ui: &mut egui::Ui, p: &Palette, text: &str, w: f32) -> egui::Response {
    let btn = egui::Button::new(RichText::new(text).color(p.muted))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(8));
    ui.add_sized([w, 34.0], btn)
}

/// 危险按钮（红字浅底）。
fn danger_button(ui: &mut egui::Ui, p: &Palette, text: &str, w: f32) -> egui::Response {
    let bg = mix(p.card, p.danger, 0.12);
    let btn = egui::Button::new(RichText::new(text).color(p.danger))
        .fill(bg)
        .stroke(Stroke::new(1.0, mix(p.card, p.danger, 0.35)))
        .corner_radius(CornerRadius::same(8));
    ui.add_sized([w, 34.0], btn)
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let [ar, ag, ab, _] = a.to_array();
    let [br, bg, bb, _] = b.to_array();
    let f = |x: u8, y: u8| (x as f32 * (1.0 - t) + y as f32 * t).round() as u8;
    Color32::from_rgb(f(ar, br), f(ag, bg), f(ab, bb))
}

/// 分区卡片：白底圆角 + 细边框 + 轻微投影。
fn card<R>(p: &Palette, ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let shadow = if ui.visuals().dark_mode {
        Color32::from_black_alpha(48)
    } else {
        Color32::from_rgba_unmultiplied(30, 30, 60, 14)
    };
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .shadow(egui::Shadow {
            offset: [0, 3],
            blur: 14,
            spread: 0,
            color: shadow,
        })
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// 每帧把主题色灌进控件视觉（跟随系统深浅色切换）。
fn apply_visuals(ui: &mut egui::Ui, p: &Palette) {
    let v = ui.visuals_mut();
    v.panel_fill = p.bg;
    v.window_fill = p.bg;
    v.extreme_bg_color = p.field;
    v.faint_bg_color = p.field;
    v.code_bg_color = p.field;
    v.override_text_color = Some(p.text);
    v.widgets.inactive.bg_fill = p.field;
    v.widgets.inactive.weak_bg_fill = p.field;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.inactive.fg_stroke.color = p.text;
    v.widgets.hovered.bg_fill = mix(p.field, p.accent, 0.08);
    v.widgets.hovered.weak_bg_fill = mix(p.field, p.accent, 0.08);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, mix(p.border, p.accent, 0.5));
    v.widgets.hovered.fg_stroke.color = p.text;
    v.widgets.active.bg_fill = mix(p.field, p.accent, 0.16);
    v.widgets.active.weak_bg_fill = mix(p.field, p.accent, 0.16);
    v.widgets.active.fg_stroke.color = p.text;
    v.selection.bg_fill = mix(p.card, p.accent, 0.30);
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.hyperlink_color = p.accent;
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.danger;
}

/// 表单行：标签在上、控件在下（窄窗口也不拥挤、不重叠）。
fn field_block(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    hint: &str,
    add: impl FnOnce(&mut egui::Ui, f32),
) {
    wrap_label(ui, body(label).color(p.text));
    let w = ui.available_width().max(120.0);
    add(ui, w);
    if !hint.is_empty() {
        wrap_label(ui, small(hint).color(p.muted));
    }
    ui.add_space(6.0);
}

/// 开关行：左侧标题+说明，右侧拨动开关，整行可点（点击统一在整行处理，避免重复切换）。
fn toggle_row(ui: &mut egui::Ui, p: &Palette, title: &str, desc: &str, value: &mut bool) -> bool {
    let mut changed = false;
    ui.push_id(title, |ui| {
        let inner = ui.horizontal(|ui| {
            let sw_w = 48.0;
            let text_w = (ui.available_width() - sw_w - 12.0).max(80.0);
            ui.allocate_ui_with_layout(
                egui::vec2(text_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_max_width(text_w);
                    wrap_label(ui, body(title).color(p.text));
                    if !desc.is_empty() {
                        wrap_label(ui, small(desc).color(p.muted));
                    }
                },
            );
            let (rect, _) = ui.allocate_exact_size(egui::vec2(48.0, 26.0), egui::Sense::hover());
            let on = *value;
            let track = if on {
                p.primary
            } else {
                mix(p.card, p.muted, 0.35)
            };
            ui.painter()
                .rect_filled(rect, CornerRadius::same(13), track);
            let r = 10.0;
            let cx = if on {
                rect.right() - r - 3.0
            } else {
                rect.left() + r + 3.0
            };
            ui.painter()
                .circle_filled(egui::pos2(cx, rect.center().y), r, Color32::WHITE);
        });
        let resp = ui
            .interact(
                inner.response.rect,
                ui.id().with("row"),
                egui::Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            *value = !*value;
            changed = true;
        }
    });
    changed
}

/// 自定义语言下拉选项：12 种内置 + 自定义。
fn language_combo(
    ui: &mut egui::Ui,
    p: &Palette,
    id_salt: &str,
    code: &mut String,
    custom: Option<&mut String>,
) {
    let custom_buf = custom.as_deref().cloned().unwrap_or_default();
    let selected_text = if code == CUSTOM_LANGUAGE {
        "自定义语言…".to_string()
    } else {
        lang::display_name(code)
    };
    let mut new_code = code.clone();
    let mut new_custom = custom_buf.clone();
    egui::ComboBox::from_id_salt(id_salt)
        .width(ui.available_width().max(120.0))
        .selected_text(selected_text)
        .show_ui(ui, |ui| {
            for l in lang::LANGUAGES {
                let selected = new_code == l.code;
                if ui.selectable_label(selected, l.name_zh).clicked() {
                    new_code = l.code.to_string();
                }
            }
            if custom.is_some()
                && ui
                    .selectable_label(new_code == CUSTOM_LANGUAGE, "自定义语言…")
                    .clicked()
            {
                new_code = CUSTOM_LANGUAGE.to_string();
            }
        });
    let is_custom = new_code == CUSTOM_LANGUAGE;
    *code = new_code;
    if let Some(slot) = custom {
        if is_custom {
            ui.horizontal(|ui| {
                wrap_label(ui, small("目标语言名称：").color(p.muted));
                let w = (ui.available_width()).max(80.0);
                ui.add(
                    egui::TextEdit::singleline(&mut new_custom)
                        .hint_text("例如：阿拉伯语 / Arabic")
                        .desired_width(w),
                );
            });
            wrap_label(
                ui,
                small("请填写目标语言的名称（中文或英文均可），会直接写入翻译提示词。")
                    .color(p.muted),
            );
        }
        *slot = new_custom;
    }
}

/// 风格下拉。
fn style_combo(ui: &mut egui::Ui, p: &Palette, style: &mut String) {
    let current = Style::from_code(style);
    let mut new_style = current;
    egui::ComboBox::from_id_salt("style_combo")
        .width(ui.available_width().max(120.0))
        .selected_text(current.name_zh())
        .show_ui(ui, |ui| {
            for s in Style::ALL {
                if ui.selectable_label(new_style == s, s.name_zh()).clicked() {
                    new_style = s;
                }
            }
        });
    *style = new_style.code().to_string();
    let desc = match new_style {
        Style::Natural => "默认：译文自然流畅，符合目标语言表达习惯。",
        Style::Literal => "尽量贴近原文措辞和句子结构，不增不减。",
        Style::Colloquial => "轻松口语化，适合日常对话。",
        Style::Business => "正式、得体的商务书面语。",
        Style::Technical => "准确规范的技术用语，专业术语保持通行译法。",
        Style::Custom => "使用下方「高级设置」里填写的自定义提示词。",
    };
    wrap_label(ui, small(desc).color(p.muted));
}

/// 模式选择（分段按钮）。
fn mode_selector(ui: &mut egui::Ui, p: &Palette, mode: &mut String) {
    let current = Mode::from_code(mode);
    // 先按整行宽度算出三等分宽度：放在 horizontal_wrapped 里每加一个按钮可用宽度都会缩小，
    // 三个按钮宽度会不一致
    let total = ui.available_width();
    let gap = ui.spacing().item_spacing.x;
    let btn_w = ((total - gap * 2.0) / 3.0).clamp(96.0, 180.0);
    ui.horizontal_wrapped(|ui| {
        for m in Mode::ALL {
            let selected = current == m;
            let btn = egui::Button::new(RichText::new(m.name_zh()).color(if selected {
                p.accent
            } else {
                p.text
            }))
            .fill(if selected {
                mix(p.card, p.accent, 0.10)
            } else {
                p.field
            })
            .stroke(Stroke::new(1.0, if selected { p.accent } else { p.border }))
            .corner_radius(CornerRadius::same(8));
            if ui.add_sized([btn_w, 34.0], btn).clicked() {
                *mode = m.code().to_string();
            }
        }
    });
    wrap_label(
        ui,
        small(Mode::from_code(mode).description()).color(p.muted),
    );
}

/// 测试连接结果。
struct TestStatus {
    ok: bool,
    /// 连接成功但需要提醒（例如模型仍返回思考内容）
    warning: bool,
    text: String,
}

/// 后台任务结果。
enum BgResult {
    TestConnection(translate::ConnectionOutcome),
    TranslateTest(translate::TranslateOutcome),
}

/// 设置窗口应用。
pub struct SettingsApp {
    config_path: PathBuf,
    /// 当前编辑中的配置
    edit: Config,
    /// 上一次保存/加载时的配置（判断未保存改动）
    saved: Config,
    /// 当前输入的 API 密钥明文（仅内存；保存时加密写入 `edit.api.api_key_enc`）
    api_key_input: String,
    /// 密钥输入框是否明文显示
    show_key: bool,
    /// 基础设置里的「启用翻译」开关是插件运行开关；保存后生效
    status: Option<(bool, String)>,
    /// 密钥/API 输入后需要重新加密保存的标记（密钥为空且原密文存在时不改动密文）
    key_touched: bool,
    /// 高级设置是否展开
    advanced_open: bool,
    /// 恢复默认设置的二次确认状态
    reset_confirm: bool,
    /// 关闭窗口时的未保存确认
    close_confirm: bool,
    /// 用户已确认关闭（保存并关闭 / 不保存）：之后的关闭事件直接放行，不再重复询问
    allow_close: bool,

    // —— 后台网络任务（测试连接 / 翻译测试共用一条结果通道） ——
    test_running: Arc<AtomicBool>,
    test_result: Option<TestStatus>,
    translate_running: Arc<AtomicBool>,
    bg_tx: Sender<BgResult>,
    bg_rx: Receiver<BgResult>,

    // —— 翻译测试 ——
    test_source: String,
    test_translation: String,
    test_elapsed: Duration,
    test_error: Option<String>,

    /// 剪贴板提示（复制成功/失败）
    copy_notice: Option<(bool, String)>,
}

impl SettingsApp {
    /// 从配置文件加载并构造应用。配置文件损坏时自动备份并按默认配置，界面顶部提示。
    pub fn new(config_path: PathBuf) -> Self {
        let loaded = config::load_config_from(&config_path);
        let (bg_tx, bg_rx) = std::sync::mpsc::channel();
        let api_key_input = if loaded.config.api.api_key_enc.trim().is_empty() {
            String::new()
        } else {
            crate::secret::unprotect(&loaded.config.api.api_key_enc).unwrap_or_default()
        };
        let mut app = Self {
            config_path,
            edit: loaded.config.clone(),
            saved: loaded.config.clone(),
            api_key_input,
            show_key: false,
            status: None,
            key_touched: false,
            advanced_open: false,
            reset_confirm: false,
            close_confirm: false,
            allow_close: false,
            test_running: Arc::new(AtomicBool::new(false)),
            test_result: None,
            translate_running: Arc::new(AtomicBool::new(false)),
            bg_tx,
            bg_rx,
            test_source: String::new(),
            test_translation: String::new(),
            test_elapsed: Duration::ZERO,
            test_error: None,
            copy_notice: None,
        };
        if let Some(backup) = loaded.recovered_from {
            app.status = Some((
                false,
                format!(
                    "配置文件损坏，已备份为 {} 并按默认配置恢复",
                    backup
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "config.json.bad".into())
                ),
            ));
        } else if let Some(err) = loaded.read_error {
            app.status = Some((
                false,
                format!("{err}（已按默认配置显示，保存会覆盖原文件）"),
            ));
        }
        app
    }

    /// 是否有未保存改动（启用翻译开关/语言/模式/风格/高级设置/API 配置/密钥）。
    pub fn has_unsaved_changes(&self) -> bool {
        if self.edit != self.saved {
            return true;
        }
        // 密钥输入变化（保存时才加密写回）
        if self.key_touched {
            return true;
        }
        false
    }

    /// 生成要保存的配置：把当前明文密钥 DPAPI 加密写入 `api_key_enc`。
    /// 用户没有改过密钥输入框时，原有密文原样保留（不重复加密、不因解密失败而误删）。
    fn build_config_to_save(&self) -> Result<Config, String> {
        let mut cfg = self.edit.clone();
        cfg.config_version = CONFIG_VERSION;
        if self.key_touched {
            let key = self.api_key_input.trim();
            cfg.api.api_key_enc = if key.is_empty() {
                String::new()
            } else {
                crate::secret::protect(key)?
            };
        }
        cfg.normalize();
        Ok(cfg)
    }

    /// 保存配置到磁盘（原子写盘）。成功返回保存后的配置。
    pub fn save(&mut self) -> Result<(), String> {
        let cfg = self.build_config_to_save()?;
        config::save_config_to(&self.config_path, &cfg)?;
        self.edit = cfg.clone();
        self.saved = cfg;
        self.key_touched = false;
        Ok(())
    }

    /// 恢复默认设置：重置翻译/高级设置/术语表，保留 API 配置与密钥。
    fn reset_translation_settings(&mut self) {
        self.edit.reset_translation_settings();
        self.status = Some((
            true,
            "已恢复默认设置（API 地址、密钥与模型保持不变），点「保存配置」后生效".into(),
        ));
    }

    /// 轮询后台线程结果（每帧调用，不阻塞）。
    fn poll_background(&mut self) {
        while let Ok(res) = self.bg_rx.try_recv() {
            match res {
                BgResult::TestConnection(out) => {
                    self.test_running.store(false, Ordering::Release);
                    if out.ok {
                        let mut text = format!(
                            "连接成功 · 耗时 {} ms · 模型：{}",
                            out.elapsed.as_millis(),
                            out.model
                        );
                        if out.thinking_still_on {
                            text.push_str(
                                " · 注意：模型仍返回了思考内容，当前服务或模型可能无法关闭思考",
                            );
                        }
                        self.test_result = Some(TestStatus {
                            ok: true,
                            warning: out.thinking_still_on,
                            text,
                        });
                    } else {
                        self.test_result = Some(TestStatus {
                            ok: false,
                            warning: false,
                            text: format!("连接失败：{}", out.message),
                        });
                    }
                }
                BgResult::TranslateTest(out) => {
                    self.translate_running.store(false, Ordering::Release);
                    self.test_elapsed = out.total_elapsed;
                    if out.translated {
                        self.test_translation = out.text;
                        self.test_error = None;
                    } else if let Some(err) = &out.error {
                        self.test_error = Some(err.user_message());
                    } else {
                        // 没有翻译（原文已是目标语言）：原样显示并说明
                        self.test_translation = out.text;
                        self.test_error = None;
                        self.copy_notice =
                            Some((true, "原文已是目标语言（或翻译已关闭），已原样显示".into()));
                    }
                }
            }
        }
    }

    /// 启动「测试连接」：用当前输入框里的地址/密钥/模型（不要求先保存）在后台线程测试。
    fn start_test_connection(&mut self) {
        if self.test_running.load(Ordering::Acquire) {
            return;
        }
        // 用当前编辑内容构造测试配置（含未保存内容）
        let mut cfg = self.edit.clone();
        cfg.api.base_url = cfg.api.base_url.trim().to_string();
        cfg.api.model = cfg.api.model.trim().to_string();
        cfg.normalize();
        let key = self.api_key_input.trim().to_string();
        // 本地配置明显不完整时直接给出中文原因，不启动线程、不发请求
        if let Err(e) = crate::config::validate_base_url(&cfg.api.base_url) {
            self.test_result = Some(TestStatus {
                ok: false,
                warning: false,
                text: e,
            });
            return;
        }
        if cfg.api.model.is_empty() {
            self.test_result = Some(TestStatus {
                ok: false,
                warning: false,
                text: "尚未配置模型名称，请在下方「模型名称」填写".into(),
            });
            return;
        }
        self.test_running.store(true, Ordering::Release);
        self.test_result = Some(TestStatus {
            ok: true,
            warning: false,
            text: "正在测试连接…".into(),
        });
        let tx = self.bg_tx.clone();
        let running = Arc::clone(&self.test_running);
        let spawned = std::thread::Builder::new()
            .name("bbvoxi-ai-translator-test-conn".into())
            .spawn(move || {
                let out = translate::test_connection_with_key(&cfg, &key, None);
                let _ = tx.send(BgResult::TestConnection(out));
                running.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.test_running.store(false, Ordering::Release);
            self.test_result = Some(TestStatus {
                ok: false,
                warning: false,
                text: "无法启动测试线程".into(),
            });
        }
    }

    /// 启动「翻译测试」：使用**已保存**的配置（磁盘上的配置），在后台线程翻译原文。
    fn start_translate_test(&mut self) {
        if self.translate_running.load(Ordering::Acquire) {
            return;
        }
        if self.test_source.trim().is_empty() {
            self.test_error = Some("请先输入要翻译的原文".into());
            self.test_translation.clear();
            return;
        }
        // 从磁盘读取已保存配置；密钥来自已保存的密文（避免测试用未保存设置造成误解）
        let saved = config::load_config_from(&self.config_path).config;
        let key = match translate::resolve_api_key(&saved) {
            Ok(k) => k,
            Err(e) => {
                self.test_error = Some(e);
                self.test_translation.clear();
                return;
            }
        };
        let source = self.test_source.clone();
        self.translate_running.store(true, Ordering::Release);
        self.test_error = None;
        self.copy_notice = None;
        let tx = self.bg_tx.clone();
        let running = Arc::clone(&self.translate_running);
        let spawned = std::thread::Builder::new()
            .name("bbvoxi-ai-translator-test".into())
            .spawn(move || {
                let out = translate::translate_test_with_key(&saved, &key, &source, None);
                let _ = tx.send(BgResult::TranslateTest(out));
                running.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.translate_running.store(false, Ordering::Release);
            self.test_error = Some("无法启动翻译线程".into());
        }
    }

    /// 尝试关闭窗口：有未保存改动时弹确认并阻止本次关闭；否则放行。
    ///
    /// eframe 0.35 的关闭流程：用户点 ✕ → winit `CloseRequested` → 下一帧
    /// `viewport().close_requested()` 为真；若本帧没有发出 `CancelClose`，eframe 就
    /// 真正关闭窗口。因此这里只需要在"未确认且有改动"时发 `CancelClose`。
    fn request_window_close(&mut self, ctx: &egui::Context) {
        if self.allow_close {
            return;
        }
        if self.has_unsaved_changes() {
            self.close_confirm = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
    }

    /// 响应「保存并关闭/不保存」：标记放行并真正关闭窗口（下一帧 close_requested 不再被拦）。
    fn confirm_close(&mut self, ctx: &egui::Context) {
        self.close_confirm = false;
        self.allow_close = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// 绘制整个设置窗口（由 eframe 回调）。
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_background();

        // 主题：跟随系统（也可由 theme 字段强制）
        let pref = match self.edit.theme.as_str() {
            "light" => egui::ThemePreference::Light,
            "dark" => egui::ThemePreference::Dark,
            _ => egui::ThemePreference::System,
        };
        ctx.set_theme(pref);
        let dark = ui.visuals().dark_mode;
        let p = Palette::of(dark);
        apply_visuals(ui, &p);

        // 关窗拦截：有未保存改动时弹确认；确认过（或本来就没改动）则放行
        if ctx.input(|i| i.viewport().close_requested()) {
            self.request_window_close(&ctx);
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .inner_margin(Margin::symmetric(20, 18)),
            )
            .show(ui, |ui| {
                self.header(ui, &p);
                ui.add_space(12.0);
                // 底部固定：保存栏
                let full_w = ui.available_width();
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.set_width(full_w);
                    self.footer_bar(ui, &p);
                    ui.add_space(8.0);
                    // 状态行（保存反馈 / 错误）
                    if let Some((ok, text)) = &self.status {
                        let color = if *ok { p.ok } else { p.danger };
                        wrap_label(ui, body(text.clone()).color(color));
                        ui.add_space(4.0);
                    }
                    let content_w = ui.available_width().max(120.0);
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .max_width(content_w)
                        .max_height(ui.available_height().max(0.0))
                        .show(ui, |ui| {
                            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.set_width(content_w);
                                self.sections(ui, &p);
                                ui.add_space(8.0);
                            });
                        });
                });
            });

        self.close_confirm_modal(&ctx, &p);
        self.reset_confirm_modal(&ctx, &p);
    }

    fn header(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let unsaved = self.has_unsaved_changes();
        ui.horizontal(|ui| {
            let status_w = if unsaved { 84.0 } else { 0.0 };
            let title_max = (ui.available_width() - status_w - 16.0).max(120.0);
            ui.allocate_ui_with_layout(
                egui::vec2(title_max, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_max_width(title_max);
                    ui.label(heading(crate::PLUGIN_NAME).color(p.text));
                    wrap_label(
                        ui,
                        body("将语音识别结果自动翻译为目标语言。").color(p.muted),
                    );
                },
            );
            if unsaved {
                let pad = (ui.available_width() - status_w).max(0.0);
                ui.add_space(pad);
                egui::Frame::new()
                    .fill(mix(p.card, p.accent, 0.12))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 4))
                    .show(ui, |ui| {
                        ui.label(small("有未保存改动").color(p.accent));
                    });
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            wrap_label(
                ui,
                small(format!("AI 翻译  v{}", crate::PLUGIN_VERSION)).color(p.muted),
            );
            let pad = (ui.available_width() - 60.0).max(0.0);
            ui.add_space(pad);
            ui.label(small("BBVoxi 插件").color(p.muted));
        });
    }

    fn footer_bar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal(|ui| {
            if secondary_button(ui, p, "恢复默认设置", 120.0).clicked() {
                self.reset_confirm = true;
            }
            let right_w = 300.0;
            let pad = (ui.available_width() - right_w).max(0.0);
            ui.add_space(pad);
            wrap_label(ui, small("保存后立即生效").color(p.muted));
            let save_label = if self.has_unsaved_changes() {
                "保存配置 *"
            } else {
                "保存配置"
            };
            if primary_button(ui, p, save_label, 110.0).clicked() {
                match self.save() {
                    Ok(()) => {
                        self.status =
                            Some((true, "配置已保存，插件下次翻译时自动使用新配置".into()));
                        self.test_result = None;
                    }
                    Err(e) => {
                        self.status = Some((false, format!("保存失败：{e}")));
                    }
                }
            }
        });
    }

    fn sections(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // 1) 基础设置
        card(p, ui, |ui| {
            wrap_label(ui, section_title("基础设置").color(p.text));
            wrap_label(
                ui,
                small("开启翻译后，识别结果会交给 AI 翻译再输入；关闭后普通语音输入完全不受影响。")
                    .color(p.muted),
            );
            ui.add_space(6.0);
            let mut enabled = self.edit.enabled;
            if toggle_row(
                ui,
                p,
                "启用翻译",
                if enabled {
                    "已开启：语音识别结果将自动翻译后再输入"
                } else {
                    "已关闭：语音识别结果按原样输入"
                },
                &mut enabled,
            ) {
                self.edit.enabled = enabled;
            }
            ui.add_space(8.0);
            wrap_label(ui, body("翻译模式").color(p.text));
            let mut mode = self.edit.mode.clone();
            mode_selector(ui, p, &mut mode);
            self.edit.mode = mode;
            ui.add_space(8.0);
            let current_mode = self.edit.mode_enum();
            match current_mode {
                Mode::Fixed | Mode::Smart => {
                    field_block(ui, p, "目标语言", "", |ui, _w| {
                        language_combo(
                            ui,
                            p,
                            "target_lang",
                            &mut self.edit.target_language,
                            Some(&mut self.edit.custom_target_language),
                        );
                    });
                }
                Mode::Bidirectional => {
                    wrap_label(ui, body("语言 A").color(p.text));
                    language_combo(ui, p, "lang_a", &mut self.edit.bidirectional_a, None);
                    wrap_label(ui, body("语言 B").color(p.text));
                    language_combo(ui, p, "lang_b", &mut self.edit.bidirectional_b, None);
                    wrap_label(
                        ui,
                        small("原文是 A 译成 B，原文是 B 译成 A；无法识别时按保守方向翻译。")
                            .color(p.muted),
                    );
                    ui.add_space(6.0);
                }
            }
            wrap_label(ui, body("翻译风格").color(p.text));
            style_combo(ui, p, &mut self.edit.style);
        });
        ui.add_space(12.0);

        // 2) API 服务
        card(p, ui, |ui| {
            wrap_label(ui, section_title("API 服务").color(p.text));
            wrap_label(
                ui,
                small("支持任何 OpenAI Chat Completions 兼容接口：阿里云百炼、DeepSeek、OpenRouter 或本机/局域网模型服务。")
                    .color(p.muted),
            );
            ui.add_space(6.0);
            field_block(
                ui,
                p,
                "API 地址",
                "请填写服务商提供的 Base URL，例如 https://api.example.com/v1；本机或局域网模型可用 http://localhost:端口/v1、http://192.168.x.x:端口/v1（http 仅限可信内网，密钥会明文传输）",
                |ui, w| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.edit.api.base_url)
                            .hint_text("https://api.example.com/v1 或 http://192.168.1.8:11434/v1")
                            .desired_width(w),
                    );
                },
            );
            field_block(
                ui,
                p,
                "API 密钥",
                "密钥使用 Windows 账户加密保存，不会明文写入配置文件、日志或错误报告；清空输入框并保存会清除已保存的密钥。",
                |ui, w| {
                    ui.horizontal(|ui| {
                        let btn_w = 64.0;
                        let edit_w = (w - btn_w - 8.0).max(80.0);
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.api_key_input)
                                .password(!self.show_key)
                                .hint_text("请输入 API 密钥")
                                .desired_width(edit_w),
                        );
                        if resp.changed() {
                            self.key_touched = true;
                        }
                        if ui
                            .add_sized(
                                [btn_w, 30.0],
                                egui::Button::new(small(if self.show_key {
                                    "隐藏"
                                } else {
                                    "显示"
                                }))
                                .fill(p.field)
                                .stroke(Stroke::new(1.0, p.border)),
                            )
                            .clicked()
                        {
                            self.show_key = !self.show_key;
                        }
                    });
                },
            );
            field_block(
                ui,
                p,
                "模型名称",
                "请输入服务商提供的模型 ID，例如 deepseek-chat、qwen-plus、gpt-4o-mini。",
                |ui, w| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.edit.api.model)
                            .hint_text("请输入服务商提供的模型 ID")
                            .desired_width(w),
                    );
                },
            );
            let mut disable_thinking = self.edit.api.disable_thinking;
            if toggle_row(
                ui,
                p,
                "强制关闭 AI 思考",
                "开启后请求会要求模型跳过思考、直接输出译文（更快），支持阿里云百炼、vLLM、SGLang、llama.cpp、Ollama、OpenRouter、豆包、智谱等；若模型本身强制思考则无法关闭。",
                &mut disable_thinking,
            ) {
                self.edit.api.disable_thinking = disable_thinking;
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let running = self.test_running.load(Ordering::Acquire);
                if running {
                    let _ = ui
                        .add_enabled_ui(false, |ui| secondary_button(ui, p, "测试连接中…", 130.0));
                } else if secondary_button(ui, p, "测试连接", 110.0).clicked() {
                    self.start_test_connection();
                }
                if let Some(status) = &self.test_result {
                    let color = if status.warning {
                        p.warn
                    } else if status.ok {
                        p.ok
                    } else {
                        p.danger
                    };
                    wrap_label(ui, small(&status.text).color(color));
                }
            });
            // 密钥/地址/模型改动都要参与"未保存"判断
            ui.add_space(2.0);
        });
        ui.add_space(12.0);

        // 3) 翻译测试
        card(p, ui, |ui| {
            wrap_label(ui, section_title("翻译测试").color(p.text));
            wrap_label(
                ui,
                small("使用已保存的配置翻译一段文字，结果只显示在本窗口，不会输入到任何活动窗口。")
                    .color(p.muted),
            );
            ui.add_space(6.0);
            wrap_label(ui, body("原文").color(p.text));
            let w = ui.available_width().max(120.0);
            ui.add(
                egui::TextEdit::multiline(&mut self.test_source)
                    .hint_text("输入要翻译的测试原文，例如：今天下午三点我们一起开会讨论这个项目。")
                    .desired_rows(3)
                    .desired_width(w),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let running = self.translate_running.load(Ordering::Acquire);
                if running {
                    let _ = ui.add_enabled_ui(false, |ui| primary_button(ui, p, "翻译中…", 96.0));
                } else if primary_button(ui, p, "翻译", 96.0).clicked() {
                    self.start_translate_test();
                }
                if secondary_button(ui, p, "复制译文", 96.0).clicked() {
                    if self.test_translation.is_empty() {
                        self.copy_notice = Some((false, "还没有可复制的译文".into()));
                    } else {
                        match copy_to_clipboard(&self.test_translation) {
                            Ok(()) => self.copy_notice = Some((true, "译文已复制到剪贴板".into())),
                            Err(e) => self.copy_notice = Some((false, format!("复制失败：{e}"))),
                        }
                    }
                }
                if ghost_button(ui, p, "清空", 64.0).clicked() {
                    self.test_source.clear();
                    self.test_translation.clear();
                    self.test_elapsed = Duration::ZERO;
                    self.test_error = None;
                    self.copy_notice = None;
                }
                if self.test_elapsed > Duration::ZERO {
                    wrap_label(
                        ui,
                        small(format!("耗时 {} ms", self.test_elapsed.as_millis())).color(p.muted),
                    );
                }
            });
            if let Some((ok, msg)) = &self.copy_notice {
                let color = if *ok { p.ok } else { p.danger };
                wrap_label(ui, small(msg.clone()).color(color));
            }
            if let Some(err) = &self.test_error {
                wrap_label(ui, small(format!("翻译失败：{err}")).color(p.danger));
            }
            ui.add_space(6.0);
            wrap_label(ui, body("译文").color(p.muted));
            let mut translated = self.test_translation.clone();
            let resp = ui.add(
                egui::TextEdit::multiline(&mut translated)
                    .desired_rows(3)
                    .desired_width(w)
                    .interactive(false),
            );
            // 只读文本框：保留选择/复制能力，但不接受编辑
            resp.on_hover_text("译文（只读，可选中复制）");
        });
        ui.add_space(12.0);

        // 4) 高级设置（默认折叠）
        card(p, ui, |ui| {
            ui.horizontal(|ui| {
                let toggle_text = if self.advanced_open {
                    "收起 ▲"
                } else {
                    "展开 ▼"
                };
                let btn_w = 74.0;
                let label_w = (ui.available_width() - btn_w - 8.0).max(80.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(label_w, 28.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(section_title("高级设置").color(p.text));
                    },
                );
                let btn = egui::Button::new(small(toggle_text).color(p.accent))
                    .fill(Color32::TRANSPARENT)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(6));
                if ui.add_sized([btn_w, 28.0], btn).clicked() {
                    self.advanced_open = !self.advanced_open;
                }
            });
            wrap_label(
                ui,
                small("自定义提示词、温度参数、最大输出长度、术语表与调试日志；不支持的参数不会发送。")
                    .color(p.muted),
            );
            if !self.advanced_open {
                return;
            }
            ui.add_space(8.0);
            // 自定义提示词
            wrap_label(ui, body("自定义提示词").color(p.text));
            wrap_label(
                ui,
                small(
                    "仅在翻译风格选择「自定义提示词」时生效；会作为附加要求追加到系统提示词末尾。",
                )
                .color(p.muted),
            );
            let w = ui.available_width().max(120.0);
            ui.add(
                egui::TextEdit::multiline(&mut self.edit.custom_prompt)
                    .hint_text("例如：使用简洁口语，保留专业术语原文；专有名词按行业惯例翻译。")
                    .desired_rows(3)
                    .desired_width(w),
            );
            ui.add_space(8.0);
            // 请求超时
            wrap_label(ui, body("请求超时（秒）").color(p.text));
            let mut secs = self.edit.api.timeout_ms as f32 / 1000.0;
            let resp = ui.add(
                egui::DragValue::new(&mut secs)
                    .range(
                        (config::TIMEOUT_MIN_MS as f32 / 1000.0)
                            ..=(config::TIMEOUT_MAX_MS as f32 / 1000.0),
                    )
                    .speed(0.1)
                    .fixed_decimals(1)
                    .suffix(" 秒"),
            );
            if resp.changed() {
                self.edit.api.timeout_ms = (secs * 1000.0).round() as u64;
            }
            wrap_label(
                ui,
                small("范围 1.5 ~ 15 秒；宿主对识别结果处理最多等待插件声明的时长（本插件声明 10 秒），超时会自动保留原文。")
                    .color(p.muted),
            );
            ui.add_space(8.0);
            // 温度参数
            let mut temp_enabled = self.edit.api.temperature_enabled;
            if toggle_row(
                ui,
                p,
                "发送温度参数",
                "默认不发送（使用服务端默认值）；某些模型（如推理模型）不接受 temperature，开启后可能报错。",
                &mut temp_enabled,
            ) {
                self.edit.api.temperature_enabled = temp_enabled;
            }
            if self.edit.api.temperature_enabled {
                ui.add(
                    egui::DragValue::new(&mut self.edit.api.temperature)
                        .range(config::TEMPERATURE_MIN..=config::TEMPERATURE_MAX)
                        .speed(0.05)
                        .fixed_decimals(2),
                );
            }
            ui.add_space(8.0);
            // 最大输出长度
            let mut max_enabled = self.edit.api.max_tokens_enabled;
            if toggle_row(
                ui,
                p,
                "限制最大输出长度",
                "发送 max_tokens 限制模型单次输出长度，防止异常超长回复（部分服务端要求此参数必填）。",
                &mut max_enabled,
            ) {
                self.edit.api.max_tokens_enabled = max_enabled;
            }
            if self.edit.api.max_tokens_enabled {
                ui.add(
                    egui::DragValue::new(&mut self.edit.api.max_tokens)
                        .range(config::MAX_TOKENS_MIN..=config::MAX_TOKENS_MAX)
                        .speed(8.0),
                );
            }
            ui.add_space(10.0);
            // 术语表
            wrap_label(ui, body("术语表").color(p.text));
            wrap_label(
                ui,
                small("译文优先使用指定术语的译法，保持术语一致；以参考形式写入提示词，不做不可靠的全局强制替换。")
                    .color(p.muted),
            );
            let mut remove_idx: Option<usize> = None;
            for (i, item) in self.edit.glossary.iter_mut().enumerate() {
                ui.push_id(("term", i), |ui| {
                    ui.scope(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.spacing_mut().button_padding.x = 4.0;
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut item.enabled, "")
                                .on_hover_text("启用/禁用这条术语");
                            let del_w = 34.0;
                            let col = ((ui.available_width() - del_w - 6.0) / 2.0).max(60.0);
                            ui.add(
                                egui::TextEdit::singleline(&mut item.source)
                                    .hint_text("原文")
                                    .desired_width(col),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut item.target)
                                    .hint_text("指定译文")
                                    .desired_width(col),
                            );
                            if ui
                                .add_sized(
                                    [del_w, 28.0],
                                    egui::Button::new(small("删")).fill(p.field),
                                )
                                .on_hover_text("删除这条术语")
                                .clicked()
                            {
                                remove_idx = Some(i);
                            }
                        });
                    });
                });
            }
            if let Some(i) = remove_idx {
                if i < self.edit.glossary.len() {
                    self.edit.glossary.remove(i);
                }
            }
            ui.horizontal(|ui| {
                if self.edit.glossary.len() < GLOSSARY_MAX_ITEMS
                    && secondary_button(ui, p, "新增术语", 96.0).clicked()
                {
                    self.edit.glossary.push(GlossaryItem {
                        source: String::new(),
                        target: String::new(),
                        enabled: true,
                    });
                }
                if secondary_button(ui, p, "恢复默认术语", 120.0).clicked() {
                    self.edit.glossary = config::default_glossary();
                }
            });
            ui.add_space(8.0);
            // 调试日志
            let mut debug = self.edit.debug_log;
            if toggle_row(
                ui,
                p,
                "调试日志",
                "只记录请求编号、耗时、状态与错误类型，不记录原文、译文与 API 密钥；写入插件数据目录的 debug.log。",
                &mut debug,
            ) {
                self.edit.debug_log = debug;
            }
        });
    }

    /// 关闭确认弹窗。
    fn close_confirm_modal(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.close_confirm {
            return;
        }
        enum Choice {
            SaveAndClose,
            Discard,
            Cancel,
        }
        let mut choice = None;
        let modal =
            egui::Modal::new(egui::Id::new("bbvoxi_ai_translator_close_confirm")).show(ctx, |ui| {
                ui.set_width(340.0);
                ui.label(
                    RichText::new("有未保存的改动")
                        .font(bold(17.0))
                        .color(p.text),
                );
                ui.add_space(6.0);
                wrap_label(ui, body("关闭窗口前是否保存当前改动？").color(p.text));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ghost_button(ui, p, "取消", 68.0).clicked() {
                        choice = Some(Choice::Cancel);
                    }
                    if secondary_button(ui, p, "不保存", 78.0).clicked() {
                        choice = Some(Choice::Discard);
                    }
                    if primary_button(ui, p, "保存并关闭", 104.0).clicked() {
                        choice = Some(Choice::SaveAndClose);
                    }
                });
            });
        if modal.should_close() && choice.is_none() {
            choice = Some(Choice::Cancel);
        }
        match choice {
            Some(Choice::SaveAndClose) => match self.save() {
                Ok(()) => self.confirm_close(ctx),
                Err(e) => {
                    self.status = Some((false, format!("保存失败：{e}")));
                }
            },
            Some(Choice::Discard) => self.confirm_close(ctx),
            Some(Choice::Cancel) => {
                self.close_confirm = false;
            }
            None => {}
        }
    }

    /// 恢复默认设置的二次确认（在设置窗口内以小弹窗实现，独立于关闭确认）。
    fn reset_confirm_modal(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.reset_confirm {
            return;
        }
        enum Choice {
            Confirm,
            Cancel,
        }
        let mut choice = None;
        let modal = egui::Modal::new(egui::Id::new("bbvoxi_ai_translator_reset_confirm")).show(
            ctx,
            |ui| {
                ui.set_width(340.0);
                ui.label(RichText::new("恢复默认设置？").font(bold(17.0)).color(p.text));
                ui.add_space(6.0);
                wrap_label(
                    ui,
                    body("会重置翻译模式、目标语言、翻译风格、自定义提示词、超时/参数与术语表；API 地址、密钥与模型保持不变。").color(p.text),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ghost_button(ui, p, "取消", 68.0).clicked() {
                        choice = Some(Choice::Cancel);
                    }
                    if danger_button(ui, p, "确认恢复", 96.0).clicked() {
                        choice = Some(Choice::Confirm);
                    }
                });
            },
        );
        if modal.should_close() && choice.is_none() {
            choice = Some(Choice::Cancel);
        }
        match choice {
            Some(Choice::Confirm) => {
                self.reset_confirm = false;
                self.reset_translation_settings();
            }
            Some(Choice::Cancel) => self.reset_confirm = false,
            None => {}
        }
    }
}

impl eframe::App for SettingsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        SettingsApp::ui(self, ui);
        // 后台任务运行期间需要持续重绘以收获结果
        if self.test_running.load(Ordering::Acquire)
            || self.translate_running.load(Ordering::Acquire)
        {
            ui.ctx().request_repaint();
        }
    }
}

/// 把文本写入 Windows 剪贴板（CF_UNICODETEXT，失败自动释放全局内存）。
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let format = CF_UNICODETEXT.0 as u32;
    // 剪贴板被其他程序短暂占用：最多重试 5 次，每次 20ms
    let mut opened = false;
    for attempt in 0..5 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            opened = true;
            break;
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if !opened {
        return Err("剪贴板正被其他程序占用".into());
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }
    let _guard = Guard;
    unsafe {
        let hglobal = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2)
            .map_err(|e| format!("分配剪贴板内存失败：{e}"))?;
        let hg = HGLOBAL(hglobal.0);
        // 失败路径必须用 GlobalFree 释放 GMEM_MOVEABLE 全局内存（CloseHandle 对 HGLOBAL 无效，会泄漏）
        let dst = GlobalLock(hg);
        if dst.is_null() {
            let _ = GlobalFree(Some(hg));
            return Err("锁定剪贴板内存失败".into());
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), dst as *mut u16, units.len());
        let _ = GlobalUnlock(hg);
        if let Err(e) = EmptyClipboard() {
            let _ = GlobalFree(Some(hg));
            return Err(format!("清空剪贴板失败：{e}"));
        }
        if let Err(e) = SetClipboardData(format, Some(HANDLE(hglobal.0))) {
            // 失败时所有权仍在我们手里，要释放（成功则归系统所有，不能释放）
            let _ = GlobalFree(Some(hg));
            return Err(format!("写入剪贴板失败：{e}"));
        }
    }
    Ok(())
}

/// 单实例：命名互斥量已存在时，尝试把已有设置窗口带到前台后返回 false。
pub fn single_instance_acquire() -> bool {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    let name = windows::core::w!("Local\\BBVoxiAITranslatorSettings");
    unsafe {
        match CreateMutexW(None, false, name) {
            Ok(h) if !h.is_invalid() => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    focus_existing_window();
                    false
                } else {
                    // 进程存活期间保持持有：泄漏一个内核句柄，进程退出自动回收
                    Box::leak(Box::new(h));
                    true
                }
            }
            _ => true,
        }
    }
}

fn focus_existing_window() {
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };
    let title = windows::core::w!("AI 翻译 - 插件设置");
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, title) {
            if !hwnd.is_invalid() {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                }
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

/// 设置窗口入口（`settings.exe` 调用）：单实例检查 → 加载字体/样式 → 运行 eframe。
pub fn run_settings() -> eframe::Result<()> {
    if !single_instance_acquire() {
        // 已有设置窗口：已尝试带到前台，本实例直接退出
        return Ok(());
    }
    let config_path = config::config_path();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("AI 翻译 - 插件设置")
            .with_inner_size([720.0, 780.0])
            .with_min_inner_size([560.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "AI 翻译 - 插件设置",
        options,
        Box::new(move |cc| {
            setup_cjk_font(&cc.egui_ctx);
            setup_style(&cc.egui_ctx);
            Ok(Box::new(SettingsApp::new(config_path)))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bbvoxi-translator-ui-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("config.json")
    }

    /// 无头渲染一帧，收集文字与矩形，用于检查布局不溢出、关键控件齐全。
    #[derive(Default)]
    struct Snap {
        texts: Vec<(String, f32, f32, f32)>, // (文字, x, y, 宽)
        rects: Vec<(f32, f32, f32, f32)>,    // (x, y, 宽, 高)
    }

    impl Snap {
        fn has(&self, needle: &str) -> bool {
            self.texts.iter().any(|(s, ..)| s.contains(needle))
        }
        fn find(&self, exact: &str) -> Option<(f32, f32, f32, f32)> {
            self.texts
                .iter()
                .find(|(s, ..)| s == exact)
                .map(|(_, x, y, w)| (*x, *y, *w, 14.0))
        }
    }

    fn walk(shape: &egui::Shape, snap: &mut Snap) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, snap)),
            egui::Shape::Rect(r) => {
                if r.fill.to_array()[3] > 0 {
                    snap.rects
                        .push((r.rect.min.x, r.rect.min.y, r.rect.width(), r.rect.height()));
                }
            }
            egui::Shape::Text(t) => {
                let size = t.galley.size();
                snap.texts
                    .push((t.galley.text().to_owned(), t.pos.x, t.pos.y, size.x));
            }
            _ => {}
        }
    }

    fn render(
        ctx: &egui::Context,
        app: &mut SettingsApp,
        w: f32,
        h: f32,
        events: Vec<egui::Event>,
    ) -> Snap {
        // 每帧推进一点时间：egui 的点击/悬停判定依赖时间推进
        static FRAME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let t = FRAME.fetch_add(1, Ordering::Relaxed) as f64 * 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w, h),
            )),
            time: Some(t),
            events,
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    SettingsApp::ui(app, ui);
                });
        });
        let mut snap = Snap::default();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut snap);
        }
        snap
    }

    fn new_ctx(dark: bool) -> egui::Context {
        let ctx = egui::Context::default();
        setup_cjk_font(&ctx);
        setup_style(&ctx);
        ctx.set_theme(if dark {
            egui::ThemePreference::Dark
        } else {
            egui::ThemePreference::Light
        });
        ctx
    }

    #[test]
    fn layout_has_all_sections_and_never_overflows_at_supported_widths() {
        let path = temp_config("layout");
        for dark in [false, true] {
            for w in [560.0f32, 720.0] {
                let ctx = new_ctx(dark);
                let mut app = SettingsApp::new(path.clone());
                // 足够高的画布让全部卡片（含折叠的高级设置标题）都落在可视区内
                let snap = render(&ctx, &mut app, w, 2400.0, vec![]);
                // 顶部标题与副标题
                assert!(snap.has("AI 翻译"), "dark={dark} w={w} 缺少标题");
                assert!(snap.has("将语音识别结果自动翻译为目标语言"), "缺少副标题");
                // 四个分区齐全
                for section in ["基础设置", "API 服务", "翻译测试", "高级设置"] {
                    assert!(
                        snap.find(section).is_some(),
                        "dark={dark} w={w} 缺少分区：{section}"
                    );
                }
                // 基础设置默认展开
                assert!(snap.find("启用翻译").is_some());
                assert!(snap.find("固定目标语言").is_some());
                assert!(snap.find("目标语言").is_some());
                assert!(snap.find("翻译风格").is_some());
                // API 服务区
                assert!(snap.has("API 地址"));
                assert!(snap.has("API 密钥"));
                assert!(snap.has("模型名称"));
                assert!(
                    snap.has("强制关闭 AI 思考"),
                    "API 服务区要有强制关闭 AI 思考开关"
                );
                assert!(snap.has("测试连接"));
                assert!(snap.has("保存配置"));
                // 翻译测试区
                assert!(snap.has("原文"));
                assert!(snap.has("译文"));
                assert!(snap.has("复制译文"));
                assert!(snap.has("清空"));
                assert!(snap.has("翻译"));
                // 高级设置默认折叠：高级区里的控件不显示
                assert!(snap.has("展开"), "默认应显示展开按钮");
                assert!(!snap.has("发送温度参数"), "高级设置默认应折叠");
                assert!(!snap.has("限制最大输出长度"), "高级设置默认应折叠");
                assert!(!snap.has("新增术语"), "高级设置默认应折叠");
                assert!(!snap.has("恢复默认术语"), "高级设置默认应折叠");
                assert!(!snap.has("请求超时（秒）"), "高级设置默认应折叠");
                // 所有文字与控件都在窗口宽度内（不重叠/不撑破：至少不超右边界）
                for (text, x, _y, tw) in &snap.texts {
                    assert!(
                        x + tw <= w + 0.5,
                        "dark={dark} w={w} 文字超出窗口：{text:?} right={:.1}",
                        x + tw
                    );
                    assert!(*x >= -0.5, "文字跑到窗口左边外：{text:?}");
                }
                for (x, _y, rw, _rh) in &snap.rects {
                    // 面板背景与卡片投影会比内容区略宽（圆角/阴影），只约束实际控件
                    if *rw > w - 30.0 {
                        continue;
                    }
                    assert!(
                        *x + rw <= w + 1.0,
                        "dark={dark} w={w} 控件宽度撑破窗口：x={x:.1} w={rw:.1}"
                    );
                }
            }
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn clicking_expand_reveals_advanced_settings_and_controls() {
        let path = temp_config("advanced");
        let ctx = new_ctx(false);
        let mut app = SettingsApp::new(path.clone());
        // 首帧找到「展开 ▼」的位置并点击
        let first = render(&ctx, &mut app, 720.0, 2400.0, vec![]);
        let (x, y, w, h) = first.find("展开 ▼").expect("应显示「展开 ▼」");
        let pos = egui::pos2(x + w / 2.0, y + h / 2.0);
        // 模拟真实点击：先移动一帧，再按下/松开一帧，最后空跑一帧让状态落定
        let _ = render(
            &ctx,
            &mut app,
            720.0,
            2400.0,
            vec![egui::Event::PointerMoved(pos)],
        );
        let _ = render(
            &ctx,
            &mut app,
            720.0,
            2400.0,
            vec![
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
        );
        let _ = render(&ctx, &mut app, 720.0, 2400.0, vec![]);
        assert!(app.advanced_open, "点击后高级设置应展开");
        let second = render(&ctx, &mut app, 720.0, 2400.0, vec![]);
        for needle in [
            "自定义提示词",
            "请求超时（秒）",
            "发送温度参数",
            "限制最大输出长度",
            "术语表",
            "新增术语",
            "恢复默认术语",
            "调试日志",
            "收起",
        ] {
            assert!(second.has(needle), "展开后应显示：{needle}");
        }
        // 宽度仍然不溢出
        for (text, x, _, tw) in &second.texts {
            assert!(
                *x + *tw <= 720.5,
                "展开后文字溢出：{text:?} right={}",
                x + tw
            );
        }
        // 折叠后内容消失
        app.advanced_open = false;
        let third = render(&ctx, &mut app, 720.0, 2400.0, vec![]);
        assert!(!third.has("发送温度参数"), "折叠后不应显示高级设置内容");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn unsaved_indicator_and_close_confirm_logic() {
        let path = temp_config("unsaved");
        let ctx = new_ctx(false);
        let mut app = SettingsApp::new(path.clone());
        app.edit.enabled = true;
        let snap = render(&ctx, &mut app, 720.0, 1600.0, vec![]);
        assert!(snap.has("有未保存改动"), "修改后应显示未保存提示");
        assert!(snap.has("保存配置 *"), "主按钮应带 * 标记");
        // 模拟关窗请求：有未保存改动时进入确认状态
        app.request_window_close(&ctx);
        assert!(app.close_confirm, "有未保存改动时关窗应先弹确认");
        // 未改动时关闭：不弹确认、保持未放行（窗口直接关）
        app.save().unwrap();
        app.close_confirm = false;
        app.request_window_close(&ctx);
        assert!(!app.close_confirm);
        assert!(!app.allow_close);
        // 有改动 → 关闭 → 确认框 → 选「不保存」→ 放行，下一次关闭事件不再询问
        app.edit.enabled = false;
        assert!(app.has_unsaved_changes());
        app.close_confirm = false;
        app.request_window_close(&ctx);
        assert!(app.close_confirm, "有改动时应弹确认框");
        app.confirm_close(&ctx);
        assert!(app.allow_close, "确认关闭后应放行");
        assert!(!app.close_confirm);
        app.request_window_close(&ctx);
        assert!(!app.close_confirm, "已确认关闭后不应重复询问");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn default_open_state_hides_custom_language_input_and_mode_language_specific_fields() {
        let path = temp_config("modes");
        let ctx = new_ctx(false);
        // 双向模式：显示语言 A/B 而不是目标语言
        let mut app = SettingsApp::new(path.clone());
        app.edit.mode = "bidirectional".into();
        let snap = render(&ctx, &mut app, 720.0, 2400.0, vec![]);
        assert!(snap.find("语言 A").is_some());
        assert!(snap.find("语言 B").is_some());
        assert!(
            snap.find("目标语言").is_none(),
            "双向模式不应显示目标语言字段"
        );
        // 智能模式：显示目标语言
        app.edit.mode = "smart".into();
        let snap = render(&ctx, &mut app, 720.0, 2400.0, vec![]);
        assert!(snap.find("目标语言").is_some());
        assert!(snap.find("语言 A").is_none());
        // 自定义语言：显示自定义输入框
        app.edit.mode = "fixed".into();
        app.edit.target_language = CUSTOM_LANGUAGE.into();
        let snap = render(&ctx, &mut app, 720.0, 2400.0, vec![]);
        assert!(snap.has("目标语言名称"));
        assert!(snap.has("自定义语言"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn palette_contrast_is_readable_in_both_themes() {
        // 正文/次要对卡片底色的对比度（WCAG 近似）
        fn lum(c: Color32) -> f64 {
            let f = |v: u8| {
                let x = v as f64 / 255.0;
                if x <= 0.03928 {
                    x / 12.92
                } else {
                    ((x + 0.055) / 1.055).powf(2.4)
                }
            };
            let [r, g, b, _] = c.to_array();
            0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b)
        }
        let ratio = |a: Color32, b: Color32| {
            let (la, lb) = (lum(a), lum(b));
            (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
        };
        for dark in [false, true] {
            let p = Palette::of(dark);
            assert!(ratio(p.text, p.card) >= 4.5, "dark={dark} 正文对比度不足");
            assert!(
                ratio(p.muted, p.card) >= 3.0,
                "dark={dark} 说明文字对比度不足"
            );
            assert!(
                ratio(p.on_primary, p.primary) >= 3.0,
                "dark={dark} 主按钮文字对比度不足"
            );
            assert!(
                ratio(p.warn, p.card) >= 4.5,
                "dark={dark} 警告文字对比度不足"
            );
        }
    }

    #[test]
    fn settings_app_loads_saves_and_tracks_unsaved_changes() {
        let path = temp_config("save");
        let mut app = SettingsApp::new(path.clone());
        assert!(!app.has_unsaved_changes());
        // 修改开关与目标语言：出现未保存标记
        app.edit.enabled = true;
        app.edit.target_language = "ja".into();
        assert!(app.has_unsaved_changes());
        app.save().unwrap();
        assert!(!app.has_unsaved_changes());
        assert!(path.is_file());
        // 重新加载：改动已落盘
        let reloaded = SettingsApp::new(path.clone());
        assert!(reloaded.edit.enabled);
        assert_eq!(reloaded.edit.target_language, "ja");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn api_key_is_encrypted_on_save_and_never_written_in_plaintext() {
        let path = temp_config("key");
        let mut app = SettingsApp::new(path.clone());
        app.edit.api.base_url = "https://api.example.com/v1".into();
        app.edit.api.model = "m".into();
        app.api_key_input = "sk-plaintext-secret-xyz".into();
        app.key_touched = true;
        assert!(app.has_unsaved_changes());
        app.save().unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            !raw.contains("sk-plaintext-secret-xyz"),
            "配置文件不能出现明文密钥"
        );
        let saved: Config = serde_json::from_str(&raw).unwrap();
        assert!(!saved.api.api_key_enc.is_empty());
        assert_ne!(saved.api.api_key_enc, "sk-plaintext-secret-xyz");
        assert_eq!(
            crate::secret::unprotect(&saved.api.api_key_enc).unwrap(),
            "sk-plaintext-secret-xyz"
        );
        // 重新打开：密钥可解密回输入框（用于校验/测试连接）
        let reopened = SettingsApp::new(path.clone());
        assert_eq!(reopened.api_key_input, "sk-plaintext-secret-xyz");
        // 不改密钥再次保存：密文保持不变（不是每次重新加密）
        let mut app2 = SettingsApp::new(path.clone());
        app2.edit.api.model = "m2".into();
        app2.save().unwrap();
        let saved2: Config =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved2.api.api_key_enc, saved.api.api_key_enc);
        assert_eq!(
            crate::secret::unprotect(&saved2.api.api_key_enc).unwrap(),
            "sk-plaintext-secret-xyz"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn api_key_input_marks_unsaved_and_saves_encrypted() {
        let path = temp_config("key-dirty");
        let mut app = SettingsApp::new(path.clone());
        assert!(!app.has_unsaved_changes());
        // 用户输入密钥并保存：密文落盘，且旧密钥不变
        app.api_key_input = "sk-dirty-input".into();
        app.key_touched = true;
        assert!(app.has_unsaved_changes());
        app.edit.api.base_url = "https://api.example.com/v1".into();
        app.edit.api.model = "m".into();
        app.save().unwrap();
        assert!(!app.has_unsaved_changes());
        let saved: Config = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            crate::secret::unprotect(&saved.api.api_key_enc).unwrap(),
            "sk-dirty-input"
        );
        // 重新打开后只改模型再保存：密钥密文保持不变（不重复加密）
        let mut app2 = SettingsApp::new(path.clone());
        app2.edit.api.model = "m2".into();
        app2.save().unwrap();
        let saved2: Config =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved2.api.api_key_enc, saved.api.api_key_enc);
        // 用户清空密钥并保存：密文被清除
        app2.api_key_input.clear();
        app2.key_touched = true;
        app2.save().unwrap();
        let saved3: Config =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(saved3.api.api_key_enc.is_empty(), "清空后密文应被清除");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn disable_thinking_is_on_by_default_and_persists_when_toggled_off() {
        let path = temp_config("thinking");
        let mut app = SettingsApp::new(path.clone());
        assert!(app.edit.api.disable_thinking, "默认开启强制关闭 AI 思考");
        let ctx = new_ctx(false);
        let snap = render(&ctx, &mut app, 720.0, 2400.0, vec![]);
        assert!(snap.has("强制关闭 AI 思考"), "设置界面应显示该开关");
        // 关闭后保存、重新加载：设置保留
        app.edit.api.disable_thinking = false;
        assert!(app.has_unsaved_changes());
        app.save().unwrap();
        let saved: Config = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(!saved.api.disable_thinking);
        let reopened = SettingsApp::new(path.clone());
        assert!(!reopened.edit.api.disable_thinking);
        // 旧版本配置缺少该字段：按默认开启处理（向后兼容）
        std::fs::write(
            &path,
            r#"{"api":{"base_url":"https://api.example.com/v1","model":"m"}}"#,
        )
        .unwrap();
        let legacy = SettingsApp::new(path.clone());
        assert!(
            legacy.edit.api.disable_thinking,
            "旧配置缺少字段时应默认开启"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn connection_warning_status_wraps_inside_narrow_window() {
        let path = temp_config("warn-status");
        let ctx = new_ctx(false);
        let mut app = SettingsApp::new(path.clone());
        app.test_result = Some(TestStatus {
            ok: true,
            warning: true,
            text: "连接成功 · 耗时 123 ms · 模型：qwen3-32b · 注意：模型仍返回了思考内容，当前服务或模型可能无法关闭思考".into(),
        });
        for w in [560.0f32, 720.0] {
            let snap = render(&ctx, &mut app, w, 2400.0, vec![]);
            assert!(snap.has("模型仍返回了思考内容"), "w={w} 应显示关闭思考提醒");
            for (text, x, _y, tw) in &snap.texts {
                assert!(
                    *x + *tw <= w + 0.5,
                    "w={w} 文字溢出：{text:?} right={}",
                    x + tw
                );
            }
            for (x, _y, rw, _rh) in &snap.rects {
                if *rw > w - 30.0 {
                    continue;
                }
                assert!(*x + *rw <= w + 1.0, "w={w} 控件溢出：x={x:.1} w={rw:.1}");
            }
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn reset_keeps_api_and_key_and_marks_unsaved() {
        let path = temp_config("reset");
        let mut app = SettingsApp::new(path.clone());
        app.edit.api.base_url = "https://api.example.com/v1".into();
        app.edit.api.model = "m".into();
        app.edit.enabled = true;
        app.edit.target_language = "ja".into();
        app.edit.glossary.clear();
        app.api_key_input = "sk-abc".into();
        app.key_touched = true;
        app.save().unwrap();
        // 保存后的配置本身就不是默认值；恢复默认后应出现未保存改动
        app.reset_translation_settings();
        assert!(!app.edit.enabled);
        assert_eq!(app.edit.target_language, "en");
        assert_eq!(app.edit.glossary, config::default_glossary());
        assert_eq!(app.edit.api.base_url, "https://api.example.com/v1");
        assert_eq!(app.edit.api.model, "m");
        assert_eq!(app.api_key_input, "sk-abc");
        assert!(app.has_unsaved_changes());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupt_config_on_open_recovers_with_status_notice() {
        let path = temp_config("corrupt");
        std::fs::write(&path, "{ broken").unwrap();
        let app = SettingsApp::new(path.clone());
        assert!(app
            .status
            .as_ref()
            .is_some_and(|(ok, msg)| !*ok && msg.contains("损坏")));
        assert_eq!(app.edit.target_language, "en");
        assert!(path.parent().unwrap().join("config.json.bad").exists());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn clipboard_copy_roundtrip_works_for_chinese_text() {
        // 写剪贴板 → 读回（不依赖管理员权限，桌面会话可用）
        let text = "你好，AI 翻译插件";
        copy_to_clipboard(text).expect("写入剪贴板应成功");
        // 用 Win32 读回验证
        use windows::Win32::Foundation::HGLOBAL;
        use windows::Win32::System::DataExchange::{
            CloseClipboard, GetClipboardData, OpenClipboard,
        };
        use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
        use windows::Win32::System::Ole::CF_UNICODETEXT;
        let got = unsafe {
            let mut ok = false;
            for _ in 0..5 {
                if OpenClipboard(None).is_ok() {
                    ok = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if !ok {
                panic!("打开剪贴板失败");
            }
            let handle = GetClipboardData(CF_UNICODETEXT.0 as u32).expect("应能读到文本");
            let hg = HGLOBAL(handle.0);
            let ptr = GlobalLock(hg) as *const u16;
            let len = GlobalSize(hg) / 2;
            let slice = std::slice::from_raw_parts(ptr, len);
            let end = slice.iter().position(|&c| c == 0).unwrap_or(len);
            let s = String::from_utf16_lossy(&slice[..end]);
            let _ = GlobalUnlock(hg);
            let _ = CloseClipboard();
            s
        };
        assert_eq!(got, text);
    }

    #[test]
    fn confirm_modals_stay_open_when_user_has_not_clicked() {
        let path = temp_config("modal_open");
        let mut app = SettingsApp::new(path.clone());
        let p = Palette::of(false);
        let ctx = egui::Context::default();
        setup_cjk_font(&ctx);
        setup_style(&ctx);

        app.close_confirm = true;
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 480.0),
                )),
                ..Default::default()
            },
            |ui| app.close_confirm_modal(ui.ctx(), &p),
        );
        assert!(
            app.close_confirm,
            "未点击任何按钮时关闭确认弹窗必须保持打开"
        );

        app.reset_confirm = true;
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 480.0),
                )),
                ..Default::default()
            },
            |ui| app.reset_confirm_modal(ui.ctx(), &p),
        );
        assert!(
            app.reset_confirm,
            "未点击任何按钮时恢复默认弹窗必须保持打开"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn toggle_row_clicks_on_left_text_area() {
        let ctx = egui::Context::default();
        setup_style(&ctx);
        let p = Palette::of(false);
        let mut value = false;
        let click_pos = egui::pos2(40.0, 20.0);
        let run = |events: Vec<egui::Event>, t: f64, val: &mut bool| {
            let mut changed = false;
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420.0, 120.0),
                    )),
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ui| {
                    apply_visuals(ui, &p);
                    changed = toggle_row(ui, &p, "启用翻译", "整行可点击切换", val);
                },
            );
            changed
        };
        let _ = run(vec![], 0.0, &mut value);
        let changed = run(
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            0.1,
            &mut value,
        );
        assert!(changed && value, "点击左侧标题说明区域也应切换开关");
    }
}
