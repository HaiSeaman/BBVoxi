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

/// 词典标签输入框状态。
#[derive(Clone, Debug, Default)]
pub struct DictionaryTagInput {
    /// 已经完成的词条（已 trim、已去重）
    pub tags: Vec<String>,
    /// 当前正在输入、还没按分隔键提交的文字
    pub input: String,
    /// 当前帧是否处于输入法组字（preedit）状态
    ime_composing: bool,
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
        let cur = std::mem::take(&mut self.input);
        self.push_words(&cur)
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
        if focused {
            ui.input(|inp| {
                for ev in &inp.events {
                    if let egui::Event::Ime(ime) = ev {
                        match ime {
                            egui::ImeEvent::Preedit { text, .. } => {
                                self.ime_composing = !text.is_empty();
                            }
                            egui::ImeEvent::Commit(_) => self.ime_composing = false,
                            _ => {}
                        }
                    }
                }
            });
        } else {
            self.ime_composing = false;
        }

        // 2) 组字期间不处理分隔/回车/退格（交给 TextEdit 与输入法自己处理）
        if focused && !self.ime_composing {
            // 2a) 含逗号/换行的粘贴：先拆成标签，并移除 Paste 事件避免 TextEdit 再插入一遍
            let pastes: Vec<String> = ui.input(|inp| {
                inp.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Paste(t) => Some(t.clone()),
                        _ => None,
                    })
                    .collect()
            });
            if pastes.iter().any(|p| has_separator(p)) {
                ui.ctx()
                    .input_mut(|inp| inp.events.retain(|e| !matches!(e, egui::Event::Paste(_))));
                let cur = std::mem::take(&mut self.input);
                changed |= self.push_words(&cur);
                for p in &pastes {
                    changed |= self.push_words(p);
                }
            }

        }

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

        ui.add_enabled_ui(enabled, |ui| {
            egui::Frame::new()
                .fill(field_fill)
                .stroke(egui::Stroke::new(1.0, border))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);

                        for (i, tag) in self.tags.iter().enumerate() {
                            let must_truncate = tag.chars().count() > 18;
                            let shown: String = if must_truncate {
                                let mut s: String = tag.chars().take(18).collect();
                                s.push('…');
                                s
                            } else {
                                tag.clone()
                            };
                            egui::Frame::new()
                                .fill(chip_fill)
                                .stroke(egui::Stroke::new(1.0, border))
                                .corner_radius(egui::CornerRadius::same(6))
                                .inner_margin(egui::Margin::symmetric(6, 2))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        let lab = ui.label(
                                            egui::RichText::new(shown)
                                                .size(12.5)
                                                .color(text_color),
                                        );
                                        if must_truncate {
                                            lab.on_hover_text(tag);
                                        }
                                        let del = ui
                                            .add(
                                                egui::Label::new(
                                                    egui::RichText::new("×")
                                                        .size(13.0)
                                                        .color(muted_color),
                                                )
                                                .sense(egui::Sense::click()),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .on_hover_text("删除这个标签");
                                        if del.clicked() {
                                            remove_idx = Some(i);
                                        }
                                    });
                                });
                        }

                        // 末尾输入框：宽度跟着已输入文字长度走，至少留出一段可点区域
                        let text_w = if self.input.is_empty() {
                            0.0
                        } else {
                            let font = egui::TextStyle::Body.resolve(ui.style());
                            ui.painter()
                                .layout_no_wrap(self.input.clone(), font, text_color)
                                .size()
                                .x
                        };
                        let desired = (text_w + 16.0).max(130.0);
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
        run(&ctx, &mut comp, &mut focused_once, vec![egui::Event::Text("actions".into())], 0.1);
        run(&ctx, &mut comp, &mut focused_once, vec![egui::Event::Text(",".into())], 0.2);
        assert_eq!(comp.tags, vec!["actions"]);
        assert!(comp.input.is_empty(), "逗号本身不保留");

        let mut ev = vec![egui::Event::Text("github".into())];
        ev.extend(key_events(egui::Key::Enter));
        run(&ctx, &mut comp, &mut focused_once, ev, 0.3);
        assert_eq!(comp.tags, vec!["actions", "github"]);

        // 中文逗号
        run(&ctx, &mut comp, &mut focused_once, vec![egui::Event::Text("森优，".into())], 0.4);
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
}
