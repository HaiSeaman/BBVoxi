//! 「词典标签输入框」：可复用的 Chip / Tag Input 组件。
//!
//! 对外仍然是逗号分隔字符串（`Vec<String>` ↔ `join(",")`），
//! 界面内部用 `Vec<String>` 保存已完成标签、`String` 保存正在输入的文字。
//! 兼容中文输入法：IME 组字（preedit）期间不把逗号/回车/退格当作分隔触发。

use eframe::egui;

/// 拆分词条：英文逗号、中文逗号、换行都算分隔，去首尾空白、去空项。
fn split_words(raw: &str) -> impl Iterator<Item = &str> {
    raw.split([',', '，', '\n', '\r'])
        .map(str::trim)
        .filter(|w| !w.is_empty())
}

fn has_separator(s: &str) -> bool {
    s.contains([',', '，', '\n', '\r'])
}

/// 按像素宽度截断标签文字：放不下时逐步砍字并补「…」。返回 (显示文字, 是否截断)。
fn elide_text(ui: &egui::Ui, text: &str, font: &egui::FontId, max_w: f32) -> (String, bool) {
    let measure = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), font.clone(), egui::Color32::PLACEHOLDER)
            .size()
            .x
    };
    if measure(text) <= max_w {
        return (text.to_owned(), false);
    }
    let mut shown = String::new();
    for ch in text.chars() {
        let mut candidate = shown.clone();
        candidate.push(ch);
        candidate.push('…');
        if measure(&candidate) > max_w {
            break;
        }
        shown.push(ch);
    }
    shown.push('…');
    (shown, true)
}

/// 词典标签输入框状态。
#[derive(Clone, Debug, Default)]
pub struct DictionaryTagInput {
    /// 已经完成的词条（已 trim、已去重）
    pub tags: Vec<String>,
    /// 当前正在输入、还没按分隔键提交的文字
    pub input: String,
    /// 当前帧是否处于输入法组字（preedit）状态
    ime_composing: bool,
    /// 开始组字前输入框里已经提交好的文字；取消组字时只恢复这一段，不能把前缀一起删掉
    ime_prefix: Option<String>,
}

impl DictionaryTagInput {
    /// 从配置里存的逗号字符串恢复成标签列表。
    pub fn from_csv(csv: &str) -> Self {
        let mut out = Self::default();
        out.set_from_csv(csv);
        out
    }

    /// 外部整份替换配置时（丢弃改动 / 导入配置）重新载入。
    pub fn set_from_csv(&mut self, csv: &str) {
        self.tags.clear();
        self.input.clear();
        self.ime_composing = false;
        self.ime_prefix = None;
        self.push_words(csv);
    }

    /// 持久化用的字符串：英文逗号拼接。
    pub fn to_csv(&self) -> String {
        self.tags.join(",")
    }

    /// 把一段文字按逗号/换行拆成标签，trim、忽略空项、去重。
    /// 返回是否真的新增了标签。
    pub fn push_words(&mut self, raw: &str) -> bool {
        let mut added = false;
        for w in split_words(raw) {
            if !self.tags.iter().any(|existing| existing == w) {
                self.tags.push(w.to_string());
                added = true;
            }
        }
        added
    }

    /// 删除指定位置的标签。
    pub fn remove(&mut self, index: usize) -> bool {
        if index < self.tags.len() {
            self.tags.remove(index);
            true
        } else {
            false
        }
    }

    /// 删除最后一个标签（退格键整体删除）。
    pub fn pop_last(&mut self) -> bool {
        self.tags.pop().is_some()
    }

    /// 把输入框里还没提交的文字转成标签（点击保存 / 失焦时调用）。
    /// 返回是否新增了标签。
    pub fn commit_pending(&mut self) -> bool {
        // 输入法组字期间 input 里是 preedit 原文（如拼音），不是主人最终要的词条；
        // 此时绝不能收成标签，必须等候选词上屏后再提交。
        if self.ime_composing {
            return false;
        }
        let cur = std::mem::take(&mut self.input);
        self.push_words(&cur)
    }

    /// 当前是否正由输入法组字（拼音/候选词还没上屏）。
    pub fn is_composing(&self) -> bool {
        self.ime_composing
    }

    /// 组字被外力打断（切页、输入框被禁用/隐藏、失焦）：丢掉还没上屏的 preedit，
    /// 不能把它留在 input 里等下一次保存误当正式词条。
    pub fn cancel_composition(&mut self) {
        if self.ime_composing {
            self.ime_composing = false;
            if let Some(prefix) = self.ime_prefix.take() {
                self.input = prefix;
            } else {
                self.input.clear();
            }
        }
    }

    /// 输入框里是否还有没按逗号/回车提交的待定文字。
    ///
    /// 设置界面判断「有改动还没保存」时要算上它：只打了半截词（还没失焦提交）
    /// 时 `edit.options` 还没变，不算进来的话右上角不会亮「未保存」，托盘退出
    /// 也不会拦，半截词就这么悄悄没了。
    pub fn has_pending(&self) -> bool {
        !self.input.trim().is_empty()
    }

    /// TextEdit 使用的稳定控件 Id（测试和点击删除后恢复焦点都用它）。
    pub fn widget_id(ui: &egui::Ui, id_salt: &str) -> egui::Id {
        ui.make_persistent_id(("dictionary_tag_input", id_salt))
    }

    /// 绘制标签输入框，返回标签是否发生了变化（新增/删除）。
    ///
    /// 交互：
    /// - 输入 `,` / `，` / `Enter`：当前文字变成标签并清空输入
    /// - 输入框为空时按 `Backspace`：整体删除最后一个标签
    /// - 点击标签上的 `×`：删除该标签
    /// - 粘贴含逗号/换行的文本：自动拆成多个标签
    /// - IME 组字中：不触发以上分隔/删除逻辑
    pub fn ui(&mut self, ui: &mut egui::Ui, id_salt: &str, hint: &str, enabled: bool) -> bool {
        let id = Self::widget_id(ui, id_salt);
        let focused = enabled && ui.memory(|m| m.has_focus(id));
        let mut changed = false;

        // 1) 先根据本帧 IME 事件更新组字状态：preedit 非空 = 正在组字
        if !enabled {
            self.cancel_composition();
        }
        if focused {
            ui.input(|inp| {
                for ev in &inp.events {
                    if let egui::Event::Ime(ime) = ev {
                        match ime {
                            egui::ImeEvent::Preedit { text, .. } => {
                                if text.is_empty() {
                                    self.ime_composing = false;
                                    self.ime_prefix = None;
                                } else {
                                    if !self.ime_composing {
                                        self.ime_prefix = Some(self.input.clone());
                                    }
                                    self.ime_composing = true;
                                }
                            }
                            egui::ImeEvent::Commit(_) => {
                                self.ime_composing = false;
                                self.ime_prefix = None;
                            }
                            _ => {}
                        }
                    }
                }
            });
        } else if self.ime_composing {
            self.cancel_composition();
        }

        // 2a) 粘贴内容若含逗号/换行，先规范成「逗号分隔且末尾带逗号」，
        // 仍交给 TextEdit 按正常光标/选区插入；随后第 5 步统一拆成标签。
        // 这一步即使输入法正在组字也要执行：否则多行词表里的换行会被单行输入框
        // 变成空格，等组字结束后就拆不出标签了；带分隔符的粘贴先取消未上屏的组字。
        if focused {
            let separator_paste = ui.input(|inp| {
                inp.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Paste(t) if has_separator(t)))
            });
            if separator_paste && self.ime_composing {
                self.cancel_composition();
            }
            ui.ctx().input_mut(|inp| {
                for ev in &mut inp.events {
                    if let egui::Event::Paste(t) = ev {
                        if !has_separator(t) {
                            continue;
                        }
                        // 单行输入框收到换行会丢字或变空格；先换成逗号再插入
                        *t = t.replace("\r\n", ",").replace(['\r', '\n'], ",");
                        // 粘贴词表的最后一项也要成为标签（旧行为如此）：补一个收尾逗号，
                        // 第 5 步会把最后一个有效词收下、不留半截在输入框里。
                        if !t.ends_with([',', '，']) {
                            t.push(',');
                        }
                    }
                }
            });
        }

        // 2) 组字期间不处理分隔/回车/退格（交给 TextEdit 与输入法自己处理）
        // 2b) 先记下按键：与 TextEdit 处理完文字后再执行（同帧的“文字+回车”也能正确入库）
        let input_empty_before = self.input.is_empty();
        let (enter, backspace, typed_text) = if focused && !self.ime_composing {
            ui.input(|inp| {
                let mut enter = false;
                let mut backspace = false;
                let mut typed_text = false;
                for e in &inp.events {
                    match e {
                        egui::Event::Key {
                            key,
                            pressed: true,
                            modifiers,
                            repeat,
                            ..
                        } if modifiers.is_none() && !*repeat => {
                            if *key == egui::Key::Enter {
                                enter = true;
                            } else if *key == egui::Key::Backspace {
                                backspace = true;
                            }
                        }
                        egui::Event::Text(t) if !t.is_empty() => typed_text = true,
                        // 粘贴和输入法上屏也会往输入框里写字；同帧紧跟退格时不能误删上一个标签
                        egui::Event::Paste(t) if !t.is_empty() => typed_text = true,
                        egui::Event::Ime(egui::ImeEvent::Commit(t)) if !t.is_empty() => {
                            typed_text = true;
                        }
                        _ => {}
                    }
                }
                (enter, backspace, typed_text)
            })
        } else {
            (false, false, false)
        };

        // 3) 绘制：外层圆角输入框 + 横向自动换行的标签 + 末尾输入框
        let visuals = ui.visuals().clone();
        let field_fill = visuals.extreme_bg_color;
        let border = visuals.widgets.noninteractive.bg_stroke.color;
        let text_color = visuals.widgets.noninteractive.fg_stroke.color;
        let muted_color = visuals.weak_text_color();
        let chip_fill = visuals.widgets.hovered.bg_fill;

        let mut remove_idx = None;
        let mut input_resp: Option<egui::Response> = None;

        // 标签字号与辅助说明统一为整数 12，输入框上下留白收紧以贴近普通控件高度
        let chip_font = egui::FontId::proportional(12.0);
        let delete_font = egui::FontId::proportional(13.0);
        let chip_h = 22.0;
        let chip_pad_x = 6.0;
        let chip_gap = 3.0;
        let delete_w = 16.0;

        ui.add_enabled_ui(enabled, |ui| {
            egui::Frame::new()
                .fill(field_fill)
                .stroke(egui::Stroke::new(1.0, border))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    // 容器内部可用宽度：窗口拉宽/缩窄时标签与输入框都按它重新排
                    let full_w = ui.available_width().max(40.0);
                    // horizontal_wrapped 默认按 interact_size.y(30) 预留行高，单行标签只有 22px；
                    // 局部压到标签高，画完立刻恢复，避免空框比输入框高出一截。
                    let prev_interact_h = ui.spacing().interact_size.y;
                    ui.spacing_mut().interact_size.y = chip_h;
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                        let max_text_w =
                            (full_w - chip_pad_x * 2.0 - chip_gap - delete_w - 2.0).max(24.0);

                        for (i, tag) in self.tags.iter().enumerate() {
                            let (shown, elided) = elide_text(ui, tag, &chip_font, max_text_w);
                            let painter = ui.painter().clone();
                            let text_w = painter
                                .layout_no_wrap(shown.clone(), chip_font.clone(), text_color)
                                .size()
                                .x;
                            let del_w = painter
                                .layout_no_wrap("×".to_owned(), delete_font.clone(), muted_color)
                                .size()
                                .x
                                .max(delete_w);
                            let chip_w = chip_pad_x * 2.0 + text_w + chip_gap + del_w + 2.0;
                            // 用 allocate_exact_size 先占位：它会正确触发换行布局，
                            // 不会再像 Frame 那样把整排标签挤成一行、把面板撑出窗口
                            let (rect, resp) = ui.allocate_exact_size(
                                egui::vec2(chip_w, chip_h),
                                egui::Sense::hover(),
                            );
                            painter.rect_filled(rect, egui::CornerRadius::same(6), chip_fill);
                            painter.rect_stroke(
                                rect,
                                egui::CornerRadius::same(6),
                                egui::Stroke::new(1.0, border),
                                egui::StrokeKind::Inside,
                            );
                            let text_x = rect.left() + chip_pad_x + 1.0;
                            painter.text(
                                egui::pos2(text_x, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                &shown,
                                chip_font.clone(),
                                text_color,
                            );
                            let del_rect = egui::Rect::from_min_size(
                                egui::pos2(text_x + text_w + chip_gap, rect.top() + 1.0),
                                egui::vec2(del_w, chip_h - 2.0),
                            );
                            let del = ui
                                .interact(
                                    del_rect,
                                    ui.id().with(("del_tag", i)),
                                    egui::Sense::click(),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("删除这个标签");
                            painter.text(
                                egui::pos2(del_rect.center().x, rect.center().y),
                                egui::Align2::CENTER_CENTER,
                                "×",
                                delete_font.clone(),
                                muted_color,
                            );
                            if del.clicked() {
                                remove_idx = Some(i);
                            }
                            if elided {
                                resp.on_hover_text(tag);
                            }
                        }

                        // 末尾输入框：跟随容器宽度伸缩。当前行放得下就占满这一行剩余宽度，
                        // 剩余不够就自动换到下一行并铺满整行，任何宽度下都不溢出。
                        let item_gap = ui.spacing().item_spacing.x;
                        let line_rem = ui.available_rect_before_wrap().width();
                        let min_input_w = 130.0_f32.min((full_w - 2.0).max(40.0));
                        let desired = if line_rem >= min_input_w + item_gap {
                            (line_rem - item_gap).max(min_input_w)
                        } else {
                            (full_w - 2.0).max(40.0)
                        };
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.input)
                                .id(id)
                                .frame(egui::Frame::NONE)
                                .return_key(None)
                                .margin(egui::Margin::symmetric(2, 2))
                                .desired_width(desired)
                                .hint_text(egui::RichText::new(hint).color(muted_color)),
                        );
                        input_resp = Some(resp);
                    });
                    ui.spacing_mut().interact_size.y = prev_interact_h;
                });
        });

        // 4) 点击 × 删除标签，并把焦点还给输入框
        if enabled {
            if let Some(i) = remove_idx {
                if self.remove(i) {
                    changed = true;
                    ui.memory_mut(|m| m.request_focus(id));
                }
            }
        }

        // 5) 处理 TextEdit 本帧刚写入的逗号 / 中文逗号（组字中跳过）
        if !self.ime_composing && has_separator(&self.input) {
            let cur = std::mem::take(&mut self.input);
            let mut parts = cur.split([',', '，']).collect::<Vec<_>>();
            let trailing = parts.pop().unwrap_or("");
            for p in parts {
                changed |= self.push_words(p);
            }
            self.input = trailing.trim_start().to_string();
        }

        // 6) 回车提交当前输入；输入框原本为空且没输入文字时，退格整体删最后一个标签
        if enabled && !self.ime_composing {
            if enter {
                changed |= self.commit_pending();
            } else if backspace && input_empty_before && !typed_text && self.pop_last() {
                changed = true;
            }
        }

        // 7) 失焦时把没按回车的半截文字也收成标签
        if let Some(resp) = input_resp {
            if enabled && resp.lost_focus() && !self.ime_composing {
                changed |= self.commit_pending();
            }
        }

        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_events(key: egui::Key) -> Vec<egui::Event> {
        vec![
            egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::Key {
                key,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn csv_roundtrip_trims_dedupes_and_supports_old_newlines() {
        let mut c = DictionaryTagInput::from_csv(" actions , github，森优\ncommit, actions, ,");
        assert_eq!(c.tags, vec!["actions", "github", "森优", "commit"]);
        assert_eq!(c.to_csv(), "actions,github,森优,commit");
        c.push_words("github,新词");
        assert_eq!(c.to_csv(), "actions,github,森优,commit,新词");
    }

    #[test]
    fn commit_pending_and_pop_last_work_on_vec() {
        let mut c = DictionaryTagInput {
            input: "  敏感词  ".into(),
            ..Default::default()
        };
        assert!(c.commit_pending());
        assert_eq!(c.tags, vec!["敏感词"]);
        assert!(c.input.is_empty());
        // 重复词不重复添加，但输入框也要清空
        c.input = "敏感词".into();
        assert!(!c.commit_pending());
        assert!(c.input.is_empty());
        assert!(c.pop_last());
        assert!(c.tags.is_empty());
        assert!(!c.pop_last());
    }

    /// 回归：输入法组字中的原始拼音（preedit）绝不能被当词条提交，候选上屏后才提交。
    #[test]
    fn commit_pending_never_saves_raw_ime_preedit() {
        let mut c = DictionaryTagInput {
            input: "baokemeng".into(),
            ime_composing: true,
            ..Default::default()
        };
        assert!(!c.commit_pending(), "组字中不能提交");
        assert!(c.tags.is_empty(), "原始拼音不能变成标签");
        assert_eq!(c.input, "baokemeng", "组字原文要留给输入法继续处理");
        assert!(c.has_pending(), "未上屏文字仍算未保存，关闭前要提醒");

        // 输入法提交中文上屏后才允许收成标签
        c.ime_composing = false;
        c.input = "宝可梦".into();
        assert!(c.commit_pending());
        assert_eq!(c.tags, vec!["宝可梦"]);
    }

    /// 回归：切页/禁用/失焦打断组字时必须丢掉未上屏的原文，不能留到下次保存。
    #[test]
    fn cancel_composition_drops_unsent_preedit() {
        let mut c = DictionaryTagInput {
            tags: vec!["已有词".into()],
            input: "baokemeng".into(),
            ime_composing: true,
            ..Default::default()
        };
        c.cancel_composition();
        assert!(!c.is_composing());
        assert!(c.input.is_empty(), "被打断的拼音原文必须清掉");
        assert_eq!(c.tags, vec!["已有词"]);
        assert!(!c.commit_pending(), "清掉后保存不应再凭空多一个标签");

        // 非组字状态下调用不影响已经打好的正常半截词
        c.input = "半截正常词".into();
        c.cancel_composition();
        assert_eq!(c.input, "半截正常词");
    }

    /// 回归：已提交前缀 + 输入法组字被打断时，只丢没上屏的拼音，已打好的前缀要保留。
    #[test]
    fn cancel_composition_keeps_committed_prefix() {
        let mut c = DictionaryTagInput {
            input: "已有".into(),
            ..Default::default()
        };
        // 模拟开始组字：快照保存已提交前缀，随后组字原文被输入法写进 input
        c.ime_prefix = Some(c.input.clone());
        c.ime_composing = true;
        c.input.push_str("pinyin");
        c.cancel_composition();
        assert!(!c.is_composing());
        assert_eq!(c.input, "已有", "只应丢掉未上屏的拼音，保留已提交前缀");
    }

    /// 点击标签右侧的 `×` 要真的能删掉那个标签（自定义绘制的芯片也要能点）
    #[test]
    fn clicking_delete_cross_removes_tag() {
        let ctx = egui::Context::default();
        crate::ui::setup_style(&ctx);
        let mut comp = DictionaryTagInput::from_csv("actions,gemini");
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(580.0, 120.0));
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.0),
                ..Default::default()
            },
            |ui| {
                comp.ui(ui, "test", "输入", true);
            },
        );
        fn find_cross(shape: &egui::Shape, out: &mut Option<egui::Pos2>) {
            match shape {
                egui::Shape::Vec(v) => {
                    for s in v {
                        find_cross(s, out);
                    }
                }
                egui::Shape::Text(t) if t.galley.text() == "×" && out.is_none() => {
                    *out = Some(t.pos + t.galley.size() / 2.0);
                }
                _ => {}
            }
        }
        let mut cross = None;
        for clipped in &out.shapes {
            find_cross(&clipped.shape, &mut cross);
        }
        let pointer = cross.expect("应该画出标签的 ×");
        let mut run = |events: Vec<egui::Event>, time: f64| {
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    comp.ui(ui, "test", "输入", true);
                },
            );
        };
        run(vec![egui::Event::PointerMoved(pointer)], 0.1);
        run(
            vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::PointerButton {
                    pos: pointer,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            0.2,
        );
        run(
            vec![egui::Event::PointerButton {
                pos: pointer,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            0.3,
        );
        assert_eq!(comp.tags, vec!["gemini"], "点第一个标签的 × 应删掉 actions");
    }

    /// 模拟真实窗口事件：逗号 / 回车 / 退格（整体删标签）/ 粘贴拆分 / IME 组字不误触发
    #[test]
    fn ui_events_handle_commas_enter_backspace_paste_and_ime() {
        let ctx = egui::Context::default();
        crate::ui::setup_style(&ctx);
        let mut comp = DictionaryTagInput::default();
        let mut focused_once = false;
        fn run(
            ctx: &egui::Context,
            comp: &mut DictionaryTagInput,
            focused_once: &mut bool,
            events: Vec<egui::Event>,
            time: f64,
        ) {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(520.0, 220.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let _ = ctx.run_ui(input, |ui| {
                if !*focused_once {
                    *focused_once = true;
                    let id = DictionaryTagInput::widget_id(ui, "test");
                    ui.ctx().memory_mut(|m| m.request_focus(id));
                }
                comp.ui(ui, "test", "输入", true);
            });
        }

        run(&ctx, &mut comp, &mut focused_once, vec![], 0.0);
        run(
            &ctx,
            &mut comp,
            &mut focused_once,
            vec![egui::Event::Text("actions".into())],
            0.1,
        );
        run(
            &ctx,
            &mut comp,
            &mut focused_once,
            vec![egui::Event::Text(",".into())],
            0.2,
        );
        assert_eq!(comp.tags, vec!["actions"]);
        assert!(comp.input.is_empty(), "逗号本身不保留");

        let mut ev = vec![egui::Event::Text("github".into())];
        ev.extend(key_events(egui::Key::Enter));
        run(&ctx, &mut comp, &mut focused_once, ev, 0.3);
        assert_eq!(comp.tags, vec!["actions", "github"]);

        // 中文逗号
        run(
            &ctx,
            &mut comp,
            &mut focused_once,
            vec![egui::Event::Text("森优，".into())],
            0.4,
        );
        assert_eq!(comp.tags, vec!["actions", "github", "森优"]);

        // 输入框为空时退格：一次删除整个标签
        run(
            &ctx,
            &mut comp,
            &mut focused_once,
            key_events(egui::Key::Backspace),
            0.5,
        );
        assert_eq!(comp.tags, vec!["actions", "github"]);

        // 粘贴含逗号和换行的文本：全部拆成标签
        run(
            &ctx,
            &mut comp,
            &mut focused_once,
            vec![egui::Event::Paste("commit, push\ndeepseek，claude".into())],
            0.6,
        );
        assert_eq!(
            comp.tags,
            vec!["actions", "github", "commit", "push", "deepseek", "claude"]
        );
        assert!(comp.input.is_empty());

        // IME 组字中：preedit 里出现逗号/按回车都不能变成标签
        run(
            &ctx,
            &mut comp,
            &mut focused_once,
            vec![egui::Event::Ime(egui::ImeEvent::Preedit {
                text: "测试，".into(),
                active_range_chars: None,
            })],
            0.7,
        );
        run(
            &ctx,
            &mut comp,
            &mut focused_once,
            key_events(egui::Key::Enter),
            0.8,
        );
        assert_eq!(comp.tags.len(), 6, "组字期间不能把 preedit 当成分隔标签");

        // IME 提交：文字进入输入框，再按回车成为标签
        run(
            &ctx,
            &mut comp,
            &mut focused_once,
            vec![
                egui::Event::Ime(egui::ImeEvent::Preedit {
                    text: String::new(),
                    active_range_chars: None,
                }),
                egui::Event::Ime(egui::ImeEvent::Commit("敏感词".into())),
            ],
            0.9,
        );
        run(
            &ctx,
            &mut comp,
            &mut focused_once,
            key_events(egui::Key::Enter),
            1.0,
        );
        assert_eq!(comp.tags.last().map(String::as_str), Some("敏感词"));
    }

    /// 回归：同一帧里粘贴/输入法上屏文字 + 退格，不能把上一个已有标签删掉。
    #[test]
    fn same_frame_paste_or_ime_commit_with_backspace_keeps_previous_tag() {
        let ctx = egui::Context::default();
        crate::ui::setup_style(&ctx);
        let mut comp = DictionaryTagInput {
            tags: vec!["已有词".into()],
            ..Default::default()
        };
        fn run(
            ctx: &egui::Context,
            comp: &mut DictionaryTagInput,
            focused_once: &mut bool,
            events: Vec<egui::Event>,
            time: f64,
        ) {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(520.0, 220.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let _ = ctx.run_ui(input, |ui| {
                if !*focused_once {
                    *focused_once = true;
                    let id = DictionaryTagInput::widget_id(ui, "test");
                    ui.ctx().memory_mut(|m| m.request_focus(id));
                }
                comp.ui(ui, "test", "输入", true);
            });
        }
        let mut focused_once = false;
        run(&ctx, &mut comp, &mut focused_once, vec![], 0.0);

        // 同帧：粘贴普通文字（不含分隔符）+ 退格
        let mut ev = vec![egui::Event::Paste("abc".into())];
        ev.extend(key_events(egui::Key::Backspace));
        run(&ctx, &mut comp, &mut focused_once, ev, 0.1);
        assert_eq!(
            comp.tags,
            vec!["已有词"],
            "粘贴文字并退格不能误删上一个已有标签"
        );

        // 同帧：输入法提交文字 + 退格
        comp.input.clear();
        let mut ev = vec![
            egui::Event::Ime(egui::ImeEvent::Preedit {
                text: String::new(),
                active_range_chars: None,
            }),
            egui::Event::Ime(egui::ImeEvent::Commit("新词".into())),
        ];
        ev.extend(key_events(egui::Key::Backspace));
        run(&ctx, &mut comp, &mut focused_once, ev, 0.2);
        assert_eq!(
            comp.tags,
            vec!["已有词"],
            "输入法上屏并退格不能误删上一个已有标签"
        );

        // 对照：输入框真的为空时，单独退格仍整体删除最后一个标签
        comp.input.clear();
        run(
            &ctx,
            &mut comp,
            &mut focused_once,
            key_events(egui::Key::Backspace),
            0.3,
        );
        assert!(comp.tags.is_empty(), "空输入框单独退格应删掉最后一个标签");
    }

    /// 回归：输入框已有半截文字时粘贴带分隔符的词表，前缀应与粘贴第一项拼接，
    /// 不能把半截词单独拆成一个标签。
    #[test]
    fn paste_with_separator_joins_pending_prefix() {
        let ctx = egui::Context::default();
        crate::ui::setup_style(&ctx);
        let mut comp = DictionaryTagInput {
            input: "abc".into(),
            ..Default::default()
        };
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(520.0, 160.0));
        let mut focused_once = false;
        let mut run = |events: Vec<egui::Event>, time: f64| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            };
            let _ = ctx.run_ui(input, |ui| {
                if !focused_once {
                    focused_once = true;
                    let id = DictionaryTagInput::widget_id(ui, "test");
                    ui.ctx().memory_mut(|m| m.request_focus(id));
                }
                comp.ui(ui, "test", "输入", true);
            });
        };
        run(vec![], 0.0);
        run(vec![egui::Event::Paste("def,ghi".into())], 0.1);
        assert_eq!(
            comp.tags,
            vec!["abcdef", "ghi"],
            "已有半截文字应与粘贴第一项拼在一起，再按分隔符拆开"
        );
        assert!(
            comp.input.is_empty(),
            "含分隔符的整段粘贴提交后输入框应为空"
        );
    }
}
