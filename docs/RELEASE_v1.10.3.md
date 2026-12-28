# BBVoxi v1.10.3 发布说明

> 日期：2026-12-28　|　状态：✅ Stable　|　配置版本：3（旧配置自动兼容，`light` 仍为浅紫）　|　`perf.json` 结构版本：4
> 主题：**新增浅蓝 / 米白 / 浅绿三款柔和护眼浅色与 2×3 色板选择（共六种主题）+ 第一批界面排版与字号皮肤精修 + 5 处稳定性/快捷键冲突修复 + 发布与本地打包 exe 统一固定命名为 `BBVoxi.exe`**

## 一、包信息

| 项目 | 内容 |
|---|---|
| 本地产物文件名 | `dist\BBVoxi.exe`（纯 `BBVoxi.exe`，不带版本号后缀；版本号只显示在软件界面里） |
| 本地产物大小 | 11,621,376 字节 |
| 本地产物 SHA-256 | `FE1CF33EF085390FDC887B1D125775B0FFBDC43B4091AC5638D97F1F889D44F1`（与 `target\release\bbvoxi.exe` 完全一致，`MZ` 头校验通过） |
| GitHub 正式 Release 资产名 | `BBVoxi.exe`（由 `.github/workflows/release-windows.yml` 在云端编译并上传，同提交源码） |
| 版本号 | `Cargo.toml` / `Cargo.lock` = `1.10.3`；界面右下角与更新弹窗通过 `concat!("v", env!("CARGO_PKG_VERSION"))` 显示 `v1.10.3` |
| 构建时间 | 2026-12-28 22:36（`cargo build --release --locked`，本机 Rust 1.100.1；CI 固定 Rust 1.92.0，目标 `x86_64-pc-windows-msvc`） |
| 运行平台 | Windows 10 1809+ / Windows 11（x86_64） |
| 直接依赖 | 仍为 **23 个**，无新增 / 删除；`Cargo.lock` 仅 `bbvoxi` 版本号变更 |
| 配套插件产物 | AI 翻译插件仍为 **1.0.1**（本版 `plugins/` 与插件协议零改动；不随主 exe 打包；既有分发包 `dist\bbvoxi-ai-translator-1.0.1.zip` 可沿用，不提交 git） |
| 项目许可证 | GPL-3.0-or-later（见 `LICENSE`；第三方声明见 `THIRD_PARTY_NOTICES.md`） |
| 最低 Rust（源码构建） | **1.92**（CI 固定 1.92.0，本机 1.100.1 构建，MSRV 不变） |
| 分支与 Release 同步 | `main`、轻量 Tag `1.10.3`（不带 v）与 GitHub Release `1.10.3` 指向同一个提交 |

## 二、一句话定位

给界面换上三款柔和护眼的新浅色和更整齐统一的排版字号，修掉 5 处配置/快捷键/钩子状态隐患，并把发布与本地打包的 exe 统一固定命名为 `BBVoxi.exe`。

## 三、系统与兼容要求

- 运行：Windows 10 1809+ / Windows 11（x86_64）。
- 配置版本仍为 3（`CURRENT_VERSION = 3`）：`ThemeMode` 只新增三个 serde 变体 `"light_blue"`、`"beige"`、`"light_green"`（带 `rename`），原有 `"system"` / `"light"` / `"dark"` 字符串完全不变，无需提升 `config_version`；老配置里 `light` 仍是浅紫，`Config` 容器有 `#[serde(default)]`。
- **降级注意**：`ThemeMode` 无未知值兜底变体；若选了新主题后退回运行 1.10.2 或更早版本，旧版反序列化 `theme` 会失败并触发旧版 `salvage_keys` + `clear_password()` 抢救路径（丢非密钥设置并清 WebDAV 密码）。降级前请先在 1.10.3 里把主题切回「浅紫」或「深色」。
- `perf.json` 结构版本仍为 4，`history.json` 格式不变；凭据、已保存单价、历史、P2P / WebDAV 配置、持久输入手势、插件配置全部原样保留。
- 语音识别（`src/asr/`）、性能统计（`src/perf.rs`）、会话编排（`src/session.rs`）、插件框架（`src/plugins/`）与 AI 翻译插件（`plugins/`）**零改动**；`src/hotkey.rs` 生产逻辑零改动（只新增 `#[cfg(test)]` 测试锁与快照函数，不编译进正式 exe）。
- 直接依赖仍 23 个无增删；插件协议 `api_version = 1` 不变。

## 四、安装与首次运行

1. 先在系统托盘右键退出正在运行的旧版 BBVoxi（软件有单实例机制，旧进程活着时双击新 exe 只会唤醒旧窗口）。
2. 手动升级：用 `BBVoxi.exe` 替换旧文件（放在可写目录）或双击运行；设置窗右下角应显示 `v1.10.3`。也可以直接在旧版里点底部「检查更新」自动升级。
3. 体验新主题：进入「系统设置 → 启动与外观 → 界面主题」，在 2×3 色板网格里点击「浅蓝」「米白」或「浅绿」，立即生效并写盘。

## 五、本版主要变化

### 1. 三款柔和护眼浅色与 2×3 色板选择器（`src/config.rs`、`src/ui.rs`）

- `ThemeMode` 新增 `LightBlue`（serde `"light_blue"`）、`Beige`（`"beige"`）、`LightGreen`（`"light_green"`），均属于浅色（`apply_theme` 映射到 `egui::ThemePreference::Light`，深色仍映射 `Dark`，`System` 映射 `System`）。
- 色值与取色解耦：`Palette::for_mode` 给出五套固定色板（经典浅紫、深色保持原值不变，新增三套见下）；`Palette::of(dark)` 保持经典浅紫/深紫不变；`palette_ctx_id()`（`Id::new("bbvoxi_theme_palette_mode")`）把具体 `ThemeMode` 存进 `egui::Context.data`，`Palette::for_ctx(ctx, dark)` 按它取色；`System` 或未设置时回经典浅紫/深紫，兼容既有测试直接 `ctx.set_theme` 的写法。
  - **LightBlue**：`bg #E0ECF6`、`card #F3F8FC`、`field #E7F0F8`、`border #BDD2E3`、`text #192B3B`、`muted #4D6476`、`accent #245E87`、`primary #2F6B99`、`ok #1E6B47`、`warn #7A5000`、`danger #A91D36`。
  - **Beige**：`bg #ECE5D7`、`card #FAF6EE`、`field #F2ECE1`、`border #D8CCB8`、`text #2E261D`、`muted #6A5E50`、`accent #744A26`、`primary #7D5430`、`ok #2C5B39`、`warn #7A4F00`、`danger #9E2620`。
  - **LightGreen**：`bg #E0EEE5`、`card #F3F9F5`、`field #E7F2EB`、`border #BFD6C9`、`text #1B3323`、`muted #4E6859`、`accent #236648`、`primary #2C7652`、`ok #1C6A44`、`warn #785400`、`danger #B0233D`。
- WCAG 对比度：五套固定色板的正文、`muted`、状态胶囊（`tint_over` 12% alpha 叠底）、`accent`、主按钮白字、禁用按钮（不透明 `field` 底 + `muted` 字）全部 ≥4.5:1；边框与卡片底对比度约 1.44～1.47。`primary_button` 禁用态改为克隆 painter `set_opacity(1.0)` 直接画不透明灰底深字 + `border` 描边，不再被外层 0.65 透明度洗白。
- 选择器与入口：`THEME_MODES: [ThemeMode; 6]` = `System, Light, LightBlue, Beige, LightGreen, Dark`；`theme_label`：`跟随系统 / 浅紫 / 浅蓝 / 米白 / 浅绿 / 深色`（原「浅色」改「浅紫」）；`theme_tip` 悬停说明；`theme_row` 画粗体「界面主题」+ 12px 说明「跟随系统，或选一款柔和浅色护眼配色」+ 净 8px 间距 + `theme_picker`。
- `theme_picker`：2 行×3 列，单格高 `ITEM_H=36.0`、横纵净距 8.0，最后一列贴齐 `row_rect.right()`；每格用 `ui.scope` + 原生 `Button::new("")`（键盘可达/焦点正常），选中态固定 `tint_over(p.card, p.accent)` 底和 `p.accent` 描边，外层 painter 画外圆（当前主题 `card` 色）+ 内芯圆点（主题 `primary` 色，`System` 用当前色板）和 `LEFT_CENTER` 文字（选中 `bold_font(13)` 用 `p.accent`）。点击调原有 `apply_theme_now` 立即生效并落盘，`theme_disk_copy` 只带已保存副本改主题，不夹带未保存改动。
- 浅色卡片阴影由固定紫影改为取 `p.text` RGB alpha 18（深色仍 `from_black_alpha(64)`）；三款新浅色下 Windows 原生标题栏保持浅色（因为 `dark_mode` 为 `false`）。

### 2. 第一批界面排版与字号皮肤精修（`src/ui.rs`、`src/tag_input.rs`，不动功能与保存逻辑）

- **右缘与表单列对齐**：修复 `push_to_end` 多算一格间距的问题（`pad = (available_width - width).max(0.0)`），调用方传整组真实总宽（导出/导入 `88*2 + item_spacing`、底栏 `ver_w + item_gap + SAVE_W`），右缘精确贴合。`LABEL_W = 76.0`，`form_row` / `form_column` 用 `ui.scope` 真实标签宽反推 `ctrl_w`；「取最近 N 条」改为全宽 `number_field`（范围与禁用逻辑不变）。
- **净间距语义**：新增 `vspace(ui, gap)`（`add_space(gap - item_spacing.y)`，差值可为负）消除 egui 自动 8px 间距叠加；卡片间距真实净 `CARD_GAP`（12px），`sep` 上下净 8px、`sep_tight` 净 4px；`segmented` 只设局部 `item_spacing.x = 6.0` 不叠加 `add_space`，固定段宽 `SEGMENT_ITEM_W = 104.0`、`SEGMENT_GROUP_W = 324`，新增 `segmented_row`（悬浮条大小、双击速度使用）。
- **字号与卡片头**：整数五档——品牌 20 粗体、弹窗标题 19 粗体、卡标题 15 粗体、正文/按钮/输入 13、辅助说明 12（`Small`、`bold_small` 均 12，`kv_pair_row` 标签 12/值 13，`hotkey_caps` 12 等宽，配对码 26 保留）。`card_header` 与 `card_header_action` 共用 `card_header_impl`；历史记录移除单独小标题与 `paint_history_badge` 改走统一卡片头；性能页保留 `perf_card_header_action` 薄包装（宽 80、tip 保留）。`perf_info_grid` 行净距 8px、`cell_h = 72.0`，部分指标 hint 精简，「预估估算」错字改「估算」。
- **按钮与弹窗一致性**：`primary_button` 开启态纯白粗体字只画一次去黑影；`ghost_button` 无底无边固定 `(72, 32)`；`soft_danger_button` 内设 `interact_size.y = height`、文字 `bold_font(13)`（实际 30px 规格）；新增 `modal_footer` 替换全部 10 处弹窗按钮行；安装弹窗「安装」按钮包 `add_enabled_ui(preview.is_ok(), ...)`。
- **标签与权限标签高度**：`tag_input.rs` 标签字体 12px、Frame 内边距 `(8, 4)`，`horizontal_wrapped` 前后临时设/恢复 `interact_size.y = chip_h`，空热词框高约 32px 不虚高；插件权限行 `plugin_permissions_row` 同样临时调低并恢复 `interact_size.y`。
- 明确未做：第二批、第三批 UI 改版（主题改保存方式、删 WebDAV 重复保存按钮、日志正文样式、独立翻译插件设置窗样式等）不在本次范围。

### 3. 全仓代码审查后修复的 5 处问题

1. **测试唤醒事件名与正式版隔离（`src/main.rs`）**：新增 `wake_event_name()`，`#[cfg(test)]` 返回 `"BBVoxi_ShowSettings_TestOnly"`，`#[cfg(not(test))]` 返回正式原名 `"BBVoxi_ShowSettings"`；`WakeEvent::create` 与 `signal_running_instance` 统一使用它。正式版事件名完全不变，测试不再抢正式运行实例的信号或弹它的窗。
2. **本地配置单字段损坏不再丢其余设置与 WebDAV 密码（`src/config.rs`）**：移除旧 `salvage_keys`（只捞三把密钥）及解析失败分支里的 `normalize_imported`（会 `clear_password()` 清掉本机 `password_enc`），改调 `salvage_local_config(&text)`：以 `serde_json::to_value(Config::default())` 为底，把源 JSON 拆成叶子路径，逐个试装并用 `serde_json::from_value::<Config>` 校验类型与枚举值，通过才接受；随后执行与正常读取一致的本机后处理（`webdav.unseal_password()`、`clamp_sound_volume`、各 `normalize`/`migrate`/`trim_text_fields`/`persistent.normalize`），**不清除本机 WebDAV 密码密文、不自动覆写原文件**（原坏文件仍由既有 `backup_unreadable` 另存 `.bad` 等备份）。
3. **「放弃修改」同步恢复持久输入钩子（`src/ui.rs`）**：`discard_changes` 在 `apply_plugin_hotkey_to_hook()` 后补 `apply_persistent_to_hook()`，放弃未保存改动后界面与后台钩子行为一致。
4. **插件语音快捷键保存与 UI 候选检查补持久手势冲突校验**：新增 `persistent_allows_plugin(enabled, start, stop, normal_hk, plugin_hk) -> Result<(), String>`（`enabled=false` 直接放行，否则调 `hotkey::validate_persistent`）与 `SettingsApp::plugin_hotkey_candidate_check`，在 `save_plugin_hotkey_with` 和 UI 两处候选检查（`caveat` / `valid`）接入。纯函数 `plugin_hotkey_validation` 保留原签名供既有测试调用。
5. **开启插件语音总开关也做持久手势冲突拦截**：`set_plugin_voice_enabled_with` 开头在 `on=true` 时先调 `persistent_allows_plugin`，冲突时写 `plugin_hotkey_error` / `plugin_notice` / `set_status(false, ...)` 并直接 `return`，不调用 `save` 落盘。

### 4. 打包与发布统一 `BBVoxi.exe` 及自动更新适配

- `.github/workflows/release-windows.yml`：`Prepare release asset` 的 `$dst` 与上传步骤的 `$asset` 均改为 `dist/BBVoxi.exe`（云端仍按标签触发，标签格式校验保持纯数字点分、不带 v）。
- `src/update.rs` `parse_release` 资产选择顺序：① 忽略大小写精确匹配 `BBVoxi.exe` → ② 忽略大小写匹配 `BBVoxi-<version>.exe` → ③ 整个发布只有一个 `.exe` 时选它 → 否则明确报错（报错同时提示 `BBVoxi.exe` 与 `BBVoxi-<版本>.exe`）。
  - **老版本升级兼容**：v1.10.2 客户端旧逻辑没有 `BBVoxi.exe` 精确匹配，但自带「只有一个 exe 就选它」兜底；1.10.3 Release 主程序资产只有 `BBVoxi.exe` 一个 `.exe` 时，老客户端照常能查到并下载。若日后附件里加了插件 zip，zip 不是 `.exe`，不影响单 exe 计数。
- 本机更新过程中的临时下载文件名（`BBVoxi-<版本>.new.exe`）与备份文件名（`BBVoxi.bak.exe`）属于内部替换机制，保持不变。

### 5. 文档与封面图

- 新增 5 份文档：`docs/v1.10.3-版本简介.md`、`docs/RELEASE_v1.10.3.md`、`docs/GITHUB发布文案-v1.10.3.md`、`docs/GITHUB_RELEASE_v1.10.3_EN.md`、`docs/护眼主题与排版皮肤及稳定性优化实现报告-v1.10.3.md`。
- 同步更新上版覆盖过的全部开发者文档：`README.md`、`THIRD_PARTY_NOTICES.md`、`docs/版本历史.md`、`docs/自动更新方案.md`、`docs/AI语音模型功能开关模块开发方案.md`、`docs/性能统计与时间范围实现报告-v1.9.0.md`、`docs/插件系统开发文档.md`、`docs/插件系统开发测试报告.md`、`docs/插件系统性能测试报告.md`、`docs/插件语音输入与自定义快捷键实现报告.md`。
- 主人此前已在 `README.md` 把封面截图改为 `assets/b240ae9f9b7883a274045b044a7c8db0.png` 但图片文件尚未入库（仓库首页图会 404）；本次将该图片文件一并提交入库，保留主人的封面改动。

## 六、模块与文件清单

- 代码修改：
  - `src/ui.rs`：第一批皮肤（`vspace`、`card_header_impl`、`push_to_end`、`LABEL_W`、三选一等宽、`primary_button` 禁用不透明、弹窗 `modal_footer` 等）+ 六主题/2×3 `theme_picker`（`Palette::for_mode`/`for_ctx`、`palette_ctx_id`、`apply_theme`）+ 持久输入/插件快捷键冲突三处修复 + 新增 12 项测试（`skin_batch1_*` 7 项、`soft_*` 3 项、钩子回滚与插件冲突 2 项）与既有对齐测试更新。
  - `src/config.rs`：`ThemeMode` 新增 3 变体；`salvage_local_config`（含 `collect_json_leaves` / `set_json_leaf`）替换 `salvage_keys`；新增 2 项测试。
  - `src/main.rs`：`wake_event_name()` 测试/正式事件名隔离（正式字符串不变）；新增 1 项测试。
  - `src/tag_input.rs`：标签 12px、内边距 `(8,4)`、局部 `interact_size.y` 修正并恢复。
  - `src/hotkey.rs`：仅新增 `#[cfg(test)]` `PERSISTENT_TEST_LOCK` 与 `persistent_snapshot_for_tests()`（10 行，正式构建不包含）。
  - `src/update.rs`：`parse_release` 支持 `BBVoxi.exe` 优先并兼容旧名/单 exe；相关中文注释同步；新增 1 项测试。
  - `Cargo.toml` / `Cargo.lock`：版本 `1.10.3`（无依赖增删，注释补 1.10.3 摘要）。
  - `.github/workflows/release-windows.yml`：发布附件名固定 `dist/BBVoxi.exe`。
- 文档与素材：新增上述 5 份 `docs/` 文档、更新上述 10 份既有文档/声明，入库主人指定的 `assets/b240ae9f9b7883a274045b044a7c8db0.png`（封面截图）。
- 发布包：`dist\BBVoxi.exe`（11,621,376 字节，SHA-256 `FE1CF33EF085390FDC887B1D125775B0FFBDC43B4091AC5638D97F1F889D44F1`，工作区产物，`.gitignore` 忽略 `*.exe` 不提交）；GitHub 正式 Release 资产为云端工作流构建上传的 `BBVoxi.exe`。

## 七、测试矩阵

| 项目 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过（退出码 0） |
| `cargo clippy --all-targets --locked -- -D warnings`（主程序） | 零警告（退出码 0） |
| `cargo test --locked`（主程序并发） | **704 passed / 0 failed / 14 ignored**（17.76s） |
| `cargo test --locked -- --test-threads=1`（单线程复核） | **704 passed / 0 failed / 14 ignored**（82.35s，退出码 0） |
| AI 翻译插件 `cargo test --locked` | 单元 **53** + 模拟 API **23** + 协议端到端 **9** = **85 passed / 0 failed / 1 ignored**（性能探针忽略），退出码 0 |
| AI 翻译插件 `cargo clippy --all-targets --locked -- -D warnings` | 零警告（退出码 0） |
| 改动范围哈希核对 | 本轮主题与修复阶段 `.rs` 仅改 `ui.rs`、`config.rs`、`main.rs`、`hotkey.rs`（外加 `README.md`）；本版新增改动 `Cargo.toml`/`Cargo.lock`、`update.rs`、`release-windows.yml` 与文档，其它模块未动 |
| 纯 CPU 内存光栅化看图 | 12 张新主题界面图（3 套主题 × 系统设置整页 / 色板局部 / 语音服务页）人工看图检查排版、间距、选中态、文字清晰度通过；临时测试代码已从源码精确恢复并核对 SHA-256 一致 |
| 新增 16 项测试覆盖点 | 六主题 serde 与老值兼容、配置单字段损坏抢救与 WebDAV 密码保留、五套色板字面色值与 WCAG 对比度、`apply_theme` 实际渲染与 egui 模式一致、2×3 网格几何与内存点击返回对应 `ThemeMode`、7 项第一批皮肤对齐/间距/字号/按钮/弹窗几何、放弃修改还原持久钩子、插件快捷键改键与总开关拦截持久冲突、测试唤醒事件名与正式版不同、`BBVoxi.exe` 新命名与旧命名/多 exe 兼容 |
| 14 项主程序 ignored 手动用例 | 未运行（需真实联网 / 真实剪贴板 / 真实麦克风 / 隐藏窗口毛玻璃 / 性能探针等） |

## 八、已知问题与限制

- 按项目规矩未做真机 GUI 人工弹窗测试：三套新主题在真实屏幕上的观感、2×3 色板手感与原生焦点表现需主人打开软件确认（已用纯 CPU 渲染图和内存点击测试验证）。
- 主题仍是「点一下立即生效并保存」（沿用原有行为，本版只给色板和皮肤，未改保存方式）；其它普通设置仍需点右下角「保存」。
- 如果启用了持久输入且已保存了互相冲突的旧手势组合，现在去改插件快捷键或打开插件语音总开关会按冲突规则拦截提示——需先把持久手势或插件快捷键改成互不冲突的组合（这是保护行为）。
- 本地 `dist\BBVoxi.exe` 与 GitHub Release 上的 `BBVoxi.exe` 编译器版本不同（本机 1.100.1 vs CI 1.92.0），二进制字节数和 SHA-256 不同属正常，源码与提交完全一致。

## 九、升级指南（1.10.2 → 1.10.3）

1. 自动更新：在 v1.10.2 设置窗底部点「检查更新」，确认升级到 `1.10.3`。旧版更新代码按「只有一个 exe」兜底会自动选中 Release 上的 `BBVoxi.exe`，下载后照常核对 SHA-256 指纹、备份并替换重启。
2. 手动升级：先右键托盘退出旧版 BBVoxi（避免单实例只唤醒旧窗口），再用 `dist\BBVoxi.exe` 替换旧 exe 并运行；右下角显示 `v1.10.3`。
3. 换肤：「系统设置 → 启动与外观 → 界面主题」点选「浅蓝 / 米白 / 浅绿」，立即生效并自动保存；原来的主题选择不受影响。
4. 同步关系：GitHub `main` 分支 HEAD、轻量 Tag `1.10.3`、GitHub Release `1.10.3`（`target_commitish` 为 `main`）三者指向同一提交。

## 十、安全与隐私声明

- 本版未新增任何联网请求场景、未新增第三方依赖、未改变凭据/密钥加密存储方式（WebDAV 密码仍 DPAPI 加密，三把 API Key 仍存本机）。
- 配置抢救逻辑**保留本机 `password_enc`** 且不自动写回原文件，比旧逻辑更少触碰敏感数据；导出的配置备份仍按原设计不含 WebDAV 密码。
- 自动更新仍按 GitHub 返回的 `sha256:` 指纹校验下载文件，SHA-256 核对、原子备份回滚与 `self-replace` 替换逻辑未变。

## 十一、版权与许可

- 项目代码：GPL-3.0-or-later，见 [LICENSE](../LICENSE)；第三方声明见 [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)。
