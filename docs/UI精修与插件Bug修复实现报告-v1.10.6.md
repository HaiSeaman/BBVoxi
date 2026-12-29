# BBVoxi v1.10.6 界面精修与插件 Bug 修复实现报告

> 日期：2026-12-30　|　版本：`1.10.6`（`Cargo.toml` / `Cargo.lock`）　|　基线：`1.10.5`（提交 `95cb2f9`）
> 范围：**P0 + P1 界面精修（零跨页变动、不动 Logo、不动悬浮条、不动 KPI 字号与「累计」文案）+ Win11 原生标题栏随主题色同步 + AI 翻译插件源码 Bug 修复（不改 `src/plugins/manager.rs`、插件版本仍为 `1.0.1`）**。

## 一、明确边界与未改动项

本轮开发严格遵守用户确认的五项边界：

1. **左上角彩色 V 麦软件 Logo 绝对未动**：`ICON_WINDOW`、`header()` Logo 图片与布局、`assets/*` 零改动；仅优化右上角状态胶囊底色与边框。
2. **功能页面结构与卡片归属零改动**：6 个页签（语音服务 / 识别选项 / 设备互联 / 性能统计 / 插件管理 / 系统设置）顺序、名称与各卡片归属完全不变，无任何跨页移动。
3. **「性能统计」KPI 字号保持不变**：`perf_info_grid` 维持 `bold_font(15.0)`、`cell_h = 72.0` 及 `"累计识别条数"` / `"累计识别字数"` 原文文案。
4. **录音悬浮条保持原样**：`src/overlay.rs` 零改动。
5. **插件宿主与分发包边界**：未改动 `src/plugins/manager.rs`，未给插件增加 `--theme` 跨进程同步或重绘插件界面；仅修复 `plugins/bbvoxi-ai-translator/src/ui.rs` 中发现的 4 处源码 Bug（插件 crate 版本仍 `1.0.1`，未重建/替换 `dist/plugins/bbvoxi-ai-translator/` 与 `dist/bbvoxi-ai-translator-1.0.1.zip`）。

同时未改动：`src/asr/`、`src/audio.rs`、`src/session.rs`、`src/hotkey.rs`、`src/config.rs`、`src/storage.rs`、`src/update.rs`、`src/history.rs`、`src/perf.rs`、`src/webdav/`、`src/clipboard_sync/`、`installer/`、`.github/workflows/release-windows.yml`。

## 二、复审纠正的设计偏差（相较初版 UI 审查报告）

在动手前基于本地 `main` 源码与 Python 脚本做了二次复核，主动修正了初版报告里的 5 处偏差：

1. **v1 候选色板存在 `DISABLED_ALPHA = 0.65` 回归**：压暗三款护眼浅色的 `field` 后，实测 `blend_over(field, p.text, 0.65)` 对 `field` 仅浅蓝 `4.44`、米白 `4.39`、浅绿 `4.28`（低于 `4.5:1`）。v2 色板适度抬升浅色护眼 `bg`/`card`/`field` 明度并略加深 `text`，使全部 5 套主题 `dis_text/field >= 4.67:1`。
2. **撤回两处不准确描述**：`setting_row_impl` 并未套 `add_enabled_ui(false)`（禁用行标题与说明仍 100% 不透明，仅开关圆点用 `p.muted.gamma_multiply(0.6)`）；`plugins/bbvoxi-ai-translator/src/ui.rs` 也不存在 `mix(p.bg, p.ok/warn, 0.12)` 胶囊（直接画在 `p.card` 上）。
3. **补充标题栏缓存键修复**：`App::sync_titlebar` 原先只缓存 `titlebar_dark: Option<bool>`；四款浅色主题同为 `dark_mode == false`，仅加 `DWMWA_CAPTION_COLOR` 不会在浅色主题互切时刷新，已改为缓存 `(dark, bg_rgb, text_rgb)`。
4. **放弃风险较高的 `ComboBox` 自绘箭头与 `perf_info_grid` 18px 放大**：避免 egui 内部绘制重影/升级脆化，也避免 `18px` 与 `y+50` 说明文字撞车或 `520px` 窄窗省略。
5. **新发现插件源码 Bug**：顺带查出 `close_confirm_modal` 与 `reset_confirm_modal` 的 `_ =>` 通配分支会吞掉 `None` 导致弹窗首帧即关闭，以及 `toggle_row` 实际只有右侧开关可点击，已按用户要求在本次修复。

## 三、核心改动明细

### 3.1 `src/ui.rs`（P0 + P1）

- **圆角令牌四档收敛**：新增 `R_CARD = 12`、`R_CTRL = 8`、`R_INNER = 6`（胶囊 `PILL_RADIUS = 16`、开关轨道 `11`、音量进度条 `4` 保留高度一半几何比例，分隔线 `0`、指示短线 `1/2`）。原 `card()` 的 `16` 收至 `12`，`9/10` 统一收至 `8`。
- **v2 主题色板与显式语义浅底**：`Palette` 新增 `ok_bg`、`warn_bg`、`danger_bg`、`toggle_off` 四个不透明字段与 `semantic_bg(&self, color) -> Option<Color32>`：
  - 经典浅紫：`bg #F5F4FA` / `card #FFFFFF` / `field #EFEDF7` / `border #CBC4DF` / `text #19162B` / `muted #5E5975` / `accent=primary #5B21B6` / `ok #0B6E41`+`#E4F5EC` / `warn #8F4A00`+`#FDF2DE` / `danger #B0203E`+`#FCEAEF` / `toggle_off #928CA8`。
  - 深色：`bg #111018` / `card #1B1926` / `field #252236` / `border #413B58` / `text #F3F1FA` / `muted #ABA6C2` / `accent #A78BFA` / `primary #734AE8` / `ok #4FE3A1`+`#183328` / `warn #FFC46B`+`#352A18` / `danger #FF8A94`+`#382026` / `toggle_off #5A5472`。
  - 浅蓝（雾蓝）：`bg #EDF3F9` / `card #FBFDFF` / `field #E3EDF6` / `border #B1C7DA` / `text #102130` / `muted #496073` / `accent #1E5B88` / `primary #286896` / `ok #146B49`+`#E1F3EB` / `warn #8F4E00`+`#FBF0DC` / `danger #AD1E38`+`#FCE9EC` / `toggle_off #7894AA`。
  - 米白（暖纸）：`bg #F3EFE7` / `card #FDFBF7` / `field #EAE3D7` / `border #CBBCA5` / `text #211912` / `muted #5E5143` / `accent #664028` / `primary #6E462D` / `ok #22663D`+`#E4F2E8` / `warn #915400`+`#FCF1D9` / `danger #A6231F`+`#FAE8E6` / `toggle_off #9B8C78`。
  - 浅绿（豆沙）：`bg #ECF4EF` / `card #FAFDFB` / `field #E1ECE5` / `border #ADC7B7` / `text #11261A` / `muted #455E50` / `accent #1A5C6B` / `primary #1F6A78` / `ok #186E34`+`#E1F3E6` / `warn #8A5200`+`#FBF0D9` / `danger #AF203B`+`#FCE9EC` / `toggle_off #7B9B8A`。
  - Python 与 Rust 单测双重验证：浅色满足 `L(card) > L(bg) > L(field)`、深色 `L(field) > L(card) > L(bg)`；常规/语义/胶囊文字 ≥ `5.25:1`；`dis_text(0.65)/field` ≥ `4.67:1`；`card/border` ≥ `1.64`、`field/border` ≥ `1.45`；开关关闭态圆点 vs 轨道 ≥ `3.04:1`；`ΔE(accent vs ok/warn/danger)` 与 `ΔE(primary vs ok)` 均 ≥ `31.8`。
- **右上角状态胶囊 / 底部状态栏 / 权限标签**：`status_pill` 改用 `p.semantic_bg(color)`（`muted` 状态用 `p.field`，其余 `tint_over(p.bg, color)`），边框 `blend_over(p.bg, color, 0.28)`；`status_line` 按语义色着 `ok_bg/warn_bg/danger_bg` 与对应细边；`plugin_permission_chip` 已授予态改用 `p.ok_bg`。
- **开关关闭态**：`toggle_glyph` 关闭轨道改 `p.toggle_off`（禁用时 `p.field` + `p.border`），浅色圆点纯白、深色柔和亮灰 `#E4E1F0`，不再出现浅色「白压白」或深色关闭态抢过开启态。
- **按钮居中与禁用态中性灰**：`secondary_button` 与 `soft_danger_button` 改为由 `painter.text(rect.center(), Align2::CENTER_CENTER, ...)` 直接居中绘字（保留 `widget_info` 无障碍信息），根治 `card_header_impl`（「清空」/「全部清除」）和 `perf_mic_card`（「刷新」）在 `Layout::top_down(Align::Min)` 内左偏 7px 的问题；`soft_danger_button` 开启态用 `p.danger_bg`、禁用态用 cloned painter `set_opacity(1.0)` 画不透明 `p.field` 底 + `p.border` 边 + `p.muted` 字。
- **页签栏呼吸感**：`tabs_bar` 按钮高 `30 → 32px`，选中短线改为 `26×2px` 并下移至 `r.bottom() - 3.0`，留出中文字底与按钮底边框之间的清晰间距。
- **10 处弹窗统一提升与文案修复**：新增 `modal_frame(ctx, p)`（`p.card` 底、`R_CARD` 圆角、柔和深阴影）并应用于全部 10 处 `egui::Modal::new`；`update_dialogs` 在有未保存改动时将「立刻重启」降级为 `secondary_button`（与被拦截行为一致，消除双主按钮）；`close_confirm` 将破坏性的「不保存」改为 `soft_danger_button`；`plugin_enable_confirm` / `plugin_install_confirm` 接回 `plugin_permission_label` 与 `plugin_capability_label` 中文映射；`import_dialog` / `cloud_restore_dialog` 改为两列 `egui::Grid` 对齐摘要，且云端恢复含 API Key 时补充明文密钥 `p.warn` 提醒。
- **历史记录空态引导卡**：仅在「语音服务」页 `entries.is_empty()` 时渲染凹槽引导卡（`p.field` + `p.border` + `paint_clock_icon` + 居中标题/提示），不触碰有记录时的 `HISTORY_ROW_H = 42` / `HISTORY_ROW_GAP = 5` / `show_rows` 虚拟滚动。
- **标题栏取色导出**：新增 `pub fn titlebar_colors_for_ctx(ctx: &egui::Context, dark: bool) -> ([u8; 3], [u8; 3])`，保持 `Palette` 为唯一真源。

### 3.2 `src/main.rs`（Win11 标题栏配色同步）

- 新增纯函数 `rgb_to_colorref([u8; 3]) -> u32`（`0x00BBGGRR` 字节序）与 `set_titlebar_style(hwnd, dark, bg_rgb, text_rgb)`：继续设置 `DWMWA_USE_IMMERSIVE_DARK_MODE`（属性 20，Win10 20H1+ / Win11），同时设置 `DWMWA_CAPTION_COLOR`（属性 35）和 `DWMWA_TEXT_COLOR`（属性 36，Win11 Build 22000+，Win10 忽略返回码，零新增依赖）。
- `App` 缓存字段由 `titlebar_dark: Option<bool>` 改为 `titlebar_state: Option<(bool, [u8; 3], [u8; 3])>`，确保四款浅色主题互切时也只在变化时调用一次系统接口。

### 3.3 `plugins/bbvoxi-ai-translator/src/ui.rs`（仅修 Bug，插件版本仍 `1.0.1`）

- 修复 `close_confirm_modal` 与 `reset_confirm_modal` 末尾 `_ =>` 吞掉 `None` 导致弹窗第 1 帧即自动关闭的 Bug，改为显式匹配 `Some(Choice::Cancel)` 与 `None => {}`。
- 修复 `toggle_row` 与注释不符、仅右侧开关可点的问题：外层 `ui.push_id(title, ...)` 后对整行 `inner.response.rect` 调用 `ui.interact(..., Sense::click()).on_hover_cursor(PointingHand)`，开关区只画不拦截防止重复切换（已核对 5 处调用标题互不重复）。
- 修复 `apply_visuals` 中 `v.warn_fg_color = p.danger` → `p.warn`。
- 修复 `setup_cjk_font` 中粗体字族在加载系统粗体后未挂回 `Proportional` 兜底的问题（避免生僻字/符号/emoji 变方块）。

## 四、测试与构建验证

| 检查项 | 实测结果 |
|---|---|
| `rustfmt --edition 2021 --config skip_children=true --check src/main.rs src/ui.rs plugins/bbvoxi-ai-translator/src/ui.rs` | 退出码 `0` |
| 主程序 `cargo clippy --all-targets --locked -- -D warnings` | 退出码 `0`，零警告 |
| 主程序 `cargo test --locked` | **`793 passed; 0 failed; 21 ignored`**（18.22s；较 v1.10.5 的 786 净增 7 项） |
| AI 翻译插件 `cargo clippy --all-targets --locked -- -D warnings` | 退出码 `0`，零警告 |
| AI 翻译插件 `cargo test --locked` | **`55 + 23 + 9 = 87 passed; 0 failed; 1 ignored`**（较 v1.10.5 的 85 净增 2 项） |
| `cargo build --release --locked` | 成功（1m35s）；`dist\BBVoxi.exe` **`11,679,232` 字节**，`MZ` 头正常，内含 `1.10.6`，SHA-256 `7D5A47959E2EED895ACB01CF5B1B13F96F6B1F6309271ABFE53EBBFDAF556182`（与 `target\release\bbvoxi.exe` 一致） |
| Inno Setup 6.7.3 编译 `installer\BBVoxi.iss`（`/DAppVersion=1.10.6`、中文语言包 `ChineseSimplified.isl`） | 成功（3.047s，仅既有 `FileCopy` 提示）；`dist\BBVoxi-Setup.exe` **`6,043,452` 字节**，`MZ` 头正常，PE `FileVersion`/`ProductVersion` = `1.10.6`，SHA-256 `3E3D06B4ED23C409D7D41F6C10C4D91C05751486110D74CDFFD8AF1F222ABE12` |

新增的 9 项自动化测试：
- 主程序（7 项）：`rgb_to_colorref_uses_bbggrr_order`、`action_buttons_center_text_in_top_down_min_layout`、`disabled_soft_danger_button_uses_neutral_field_and_muted_text`、`plugin_install_confirm_renders_chinese_capability_and_permission_labels`、`cloud_restore_dialog_warns_about_plaintext_api_key`、`update_installed_dialog_with_unsaved_uses_single_primary_button`、`history_empty_state_renders_recessed_card`（并扩充 `soft_theme_palettes_match_spec_and_wcag_contrast` 校验表面明度顺序、禁用输入框对比度、开关关闭态对比度及 CIE76 ΔE ≥ 30）。
- AI 翻译插件（2 项）：`confirm_modals_stay_open_when_user_has_not_clicked`、`toggle_row_clicks_on_left_text_area`。

## 五、未验证项与剩余风险

- 按项目自动化边界，**未执行**真实桌面 GUI 启动、真实安装/覆盖安装/卸载、真实麦克风、真实 SendInput 及前台输入测试。
- Win11 `DWMWA_CAPTION_COLOR` / `DWMWA_TEXT_COLOR` 实际视觉效果、ClearType 渲染、6 套主题互切观感及 10 个弹窗的阴影层次需用户在 Windows 真机环境确认。
- AI 翻译插件源码 Bug 已修复并通过插件全量测试，但本轮未重建/替换 `dist\plugins\bbvoxi-ai-translator\` 与 `dist\bbvoxi-ai-translator-1.0.1.zip`（插件版本仍为 `1.0.1`），如需分发更新后的插件 `settings.exe` 需另行构建插件包。
