# BBVoxi v1.10.0 发布说明

> 日期：2026-12-25　|　状态：✅ Stable　|　配置版本：3（旧配置自动兼容，原有凭据与设置保留）　|　`perf.json` 结构版本：4
> 主题：**普通语音与插件语音彻底分离（修复随机中英文输出）+ 通用插件语音快捷键（默认 Win + Alt）+ 通用插件系统正式版 + 第一个正式业务插件 AI 翻译（bbvoxi-ai-translator 1.0.0）**

## 一、包信息

| 项目 | 内容 |
|---|---|
| 文件名 | `dist\BBVoxi-1.10.0.exe` |
| 大小 | 11,526,144 字节 |
| SHA-256 | `1C8F4DA58F1E0DE1B30E150B6B94375E8E5586E6E2DF16E1BE14005A50389EB4` |
| 版本号 | `Cargo.toml` / `Cargo.lock` = `1.10.0`；界面右下角显示 `v1.10.0` |
| 构建时间 | 2026-12-25（`cargo build --release --locked --bin bbvoxi`，本机 Rust 1.100.1，目标 `x86_64-pc-windows-msvc`） |
| 运行平台 | Windows 10 1809+ / Windows 11（x86_64） |
| 直接依赖 | 仍为 **23 个**，无新增 / 删除；`Cargo.lock` 仅 `bbvoxi` 版本号变更；AI 翻译插件为独立 Cargo 工程，使用宿主既有技术栈 |
| 配套插件产物 | 工作区 `dist\plugins\bbvoxi-ai-translator\`：`plugin.exe`（约 1.83 MB）、`settings.exe`（约 7.82 MB）、`plugin.json`、`README.md`（不包含在 `BBVoxi-1.10.0.exe` 内，需安装到插件目录；不提交二进制） |
| 项目许可证 | GPL-3.0-or-later（见 `LICENSE`；第三方声明见 `THIRD_PARTY_NOTICES.md`） |
| 最低 Rust（源码构建） | **1.92**（CI 固定 1.92.0，本机 1.100.1 构建，MSRV 不变） |

## 二、一句话定位

普通语音只识别输出原文、插件语音按 `Win + Alt` 交给通用插件处理；同时把通用插件系统与第一个正式插件 AI 翻译随 1.10.0 一起发布。

## 三、系统与兼容要求

- 运行：Windows 10 1809+ / Windows 11（x86_64）。
- 配置版本仍为 3：原有千问 / 豆包 / 混元 (腾讯云) 凭据、快捷键、悬浮条、主题、历史、P2P 配对、WebDAV 配置全部保留；`Config` 仅新增 `plugin_voice: { enabled, hotkey }`（`#[serde(default)]`，默认 `enabled=true` / `hotkey="win+alt"`），老配置缺少该字段自动用默认值。
- 语音识别（千问 / 豆包 / 混元 (腾讯云) 实时 Hy-ASR）协议与参数、悬浮条绘制、P2P / WebDAV 剪贴板同步协议**本版没有任何变化**；`src/asr/` 零改动。
- `perf.json` 结构版本仍为 4；`history.json` 格式不变；插件协议 `api_version = 1`、`plugin.json` 字段与权限白名单不变（旧插件无需重新编译）。
- 直接依赖仍 23 个无增删。

## 四、安装与首次运行

1. 托盘右键退出旧版 BBVoxi。
2. 用 `BBVoxi-1.10.0.exe` 替换旧 exe 或直接运行新文件；设置窗右下角应显示 `v1.10.0`。
3. 无需迁移配置：原有配置、历史、性能统计全部保留。普通语音 `Ctrl + Win` 现在永远只输出识别原文。
4. 想使用 AI 翻译：
   - 将 `dist\plugins\bbvoxi-ai-translator\` 整个目录准备好，打开「插件管理」→「安装本地插件」→ 选择该文件夹 → 确认安装；
   - 在插件卡片点「启用…」并确认授权（`read_input_text`、`return_text`、`own_config`）；
   - 点「详情」→ 在「插件语音输入」卡片的「当前使用的文本处理插件」下拉框中选择「AI 翻译（bbvoxi-ai-translator）」；
   - 点「插件设置」打开独立设置窗口，填写 API 地址、API 密钥、模型并「保存配置」，用「测试连接」与「翻译测试」验证；
   - 按住插件语音快捷键（默认 `Win + Alt`）说话，松开后由 AI 翻译处理并输出。

## 五、本版主要变化

### 1. 修复普通语音输入随机输出中文原文 / 英文译文（核心修复）

**真实原因**（详见 `docs/插件语音输入与自定义快捷键实现报告.md`）：

- 旧 `session.rs::run_session` 在识别出最终文本后，**无条件**判断 `mgr.has_text_transform()`：只要任意插件「已启用 + 已授权 `read_input_text`/`return_text` + 开启『处理识别结果』」，所有非测试语音会话（包括普通 `Ctrl + Win`）都会把最终文本交给插件处理。
- AI 翻译成功且未超时时输出英文译文；网络失败、密钥/模型错误、限流、超时、插件崩溃或非法返回时，宿主按协议保留原文（中文）。于是同一快捷键的结果取决于当次远程 API 是否成功，表现为“时中时英”。
- 次要放大因素：普通会话录音期间实时输入先打中文预览，收尾时若插件返回英文再退格回退并整段替换；插件失败时保留中文。这是视觉叠加，不是根因。

**修复方式（不通过改提示词解决）**：

- `Cmd::Start(InputMode)`：按下快捷键创建会话时确定输入模式（`Normal` / `Plugin`），整场会话不变，不根据插件启用状态自动切换。
- 普通模式（`InputMode::Normal`）：永不调用任何业务插件、不发送 `asr_result` 事件、只输出识别原文；测试模式不调用插件。
- 插件模式（`InputMode::Plugin`）：会话开始前校验插件语音快捷键已启用且选定插件仍可用（否则提示且不启动录音、不退回普通输入）；不实时输入中间结果；识别完成后只调用「当前使用的文本处理插件」下拉框里选定的**单个**插件；处理期间状态显示通用「插件处理中」；成功输出处理结果；失败/超时/非法返回按协议回退原文；按 `Esc` 取消不输出任何文字。
- 删除旧的全局文本钩子：`PluginManager::has_text_transform`、`set_text_transform_enabled`、多插件串联 `transform_text_cancelable`、`PluginInfo.text_transform_enabled`、插件卡片「处理识别结果」开关、启用弹窗「启用并开启文本处理」。
- 无可用插件时按插件快捷键显示「请先在插件管理中选择并启用一个文本处理插件。」；所选插件被禁用/卸载/失去授权时显示「插件语音输入所选的文本处理插件当前不可用（已卸载、被禁用或未授权）：请在「插件管理 → 详情页」重新选择。」。

### 2. 通用插件语音快捷键（默认 Win + Alt，可自定义）

- **宿主配置**（`src/config.rs`）：`PluginVoiceConfig { enabled: bool, hotkey: String }`，默认 `enabled = true`、`hotkey = "win+alt"`，`#[serde(default)]`；`DEFAULT_PLUGIN_VOICE_HOTKEY`；不绑定任何插件 ID。
- **键盘钩子**（`src/hotkey.rs`）：
  - `VoiceMode { Normal, Plugin }`、`Trigger::Start` + `Decision.start_mode/armed_mode/armed_combo`；`set_plugin_current(Option<Hotkey>)` / `plugin_current()`；`decide_with(normal, plugin, mods, vk, down, hold)` 同时匹配普通与插件两组组合（普通优先，插件未启用传 `None` 不参与匹配）；
  - 左右 Ctrl / Win / Alt / Shift 均按 `classify_modifier` 归类（`VK_LCONTROL`/`VK_RCONTROL` 等 11 个修饰键）；组合键按下顺序不影响判定（`Mods` 位图汇总）；长按重复由 `armed` 防抖吞掉不重复触发；
  - 组合里带 Win 时沿用原有 Win 接管与补发队列，先按 Win 后按 Alt / 先按 Ctrl 后按 Win 都能正常触发且不弹开始菜单；
  - `Hotkey::same_combo`（顺序无关比较）、`validate_hotkey`（空/单独修饰键/无修饰键普通键无效）、`system_reserved_hazard`（Win+L、Ctrl+Alt+Delete 等直接拒绝）、`system_shortcut_warning`（Win+E、Win+Alt+R 等常见系统组合给出提示）、`display`/`to_config` 保持 `Win + Alt` 顺序；
  - 录制快捷键沿用 `paused` 机制：录制期间钩子完全暂停、Win 键照常吞掉不弹开始菜单，不会误启动语音输入；换键时 `reset_hold` 清状态并补发 `Stop`，避免录音停不下来。
- **插件详情页设置**（`src/ui.rs`）：
  - 「插件管理」页已安装插件卡片新增「详情」按钮；详情页含插件信息卡片与通用「插件语音输入」卡片（不放到系统设置页，也不放进翻译插件自己的设置窗口，不为每个插件复制一套快捷键）；
  - 卡片：启用插件语音快捷键开关（已启用/未启用徽章）、当前快捷键键帽（`默认组合键` / `自定义` 徽章）、「修改快捷键」/「恢复默认」按钮、当前使用的文本处理插件下拉框；
  - 修改流程：点「修改快捷键」→ 显示「请按下新的组合键」→ 按下（录制时钩子暂停）→ 显示识别到的组合键与校验结果 → 点「确认保存」写盘成功后才切换钩子并立即生效；点「取消」或按 `Esc` 放弃；候选确认前不生效；
  - 恢复默认：直接保存并立即生效为 `Win + Alt`；
  - 冲突校验：与普通语音快捷键冲突（`Win+Ctrl` 等同 `Ctrl+Win`）、无效组合、系统保留/常见系统组合拒绝保存并说明原因，旧设置保持不变；保存写盘失败回滚并在卡片与底部状态栏提示；界面同时说明「系统级快捷键无法全部自动检测」；
  - 保存后重启仍然有效（`config.json` 的 `plugin_voice` 持久化；老配置缺少字段自动默认）；「不保存」丢弃改动或导入配置时恢复/应用插件语音快捷键与钩子。
- **启动顺序**（`src/main.rs`）：解析 `plugin_voice`（非法或与普通语音重号回退默认 `Win+Alt` 并记日志），加载插件语音快捷键；托盘状态与菜单使用通用「插件处理中」；托盘「开始/停止录音」固定普通模式。
- **悬浮条**（`src/overlay.rs`）：`Resolved.plugin_mode`；插件语音会话波形圆点轻微偏向蓝紫，普通语音外观完全不变。

### 3. 插件系统正式版（通用框架随 1.10.0 发布）

- 独立子进程 + stdin/stdout NDJSON（`api_version = 1`）+ Windows Job Object（`KILL_ON_JOB_CLOSE`）+ 最小权限授权（`receive_events / read_input_text / return_text / own_config`）+ 按需启动 + 空闲退出单调度线程 + 事件纯通知不拉起未运行插件 + 本地安装/更新回退/卸载 + `state.json` 持久化。
- `PluginManager` 新增/调整：
  - `text_transform_candidates()`：按 ID 排序返回 `(id, name)`，口径为已启用 + 兼容 + 声明 `text_transform` + 已授权 `read_input_text` 与 `return_text`；
  - `is_text_transform_candidate(id)`、`active_text_plugin()`、`active_text_plugin_ready()`、`set_active_text_plugin(Option<&str>)`（校验候选资格，持久化到 `state.json.active_text_plugin`）；
  - `transform_text_with_plugin(id, text, cancel)`：只调用该单个插件，不遍历其它插件，超时取该插件清单声明值，返回 `TransformOutcome::{Transformed{text,plugins},Cancelled,KeepOriginal}`；
  - `transform_text_with_active_plugin(text, cancel)` 与 `text_transform_timeout_of(id)`（供测试/端到端/性能探针及界面显示）。
- 权限/状态语义：禁用/卸载/失去授权后该插件不再是候选，`active_text_plugin` 保留但 `active_text_plugin_ready()` 为 None，界面提示重新选择；不自动改选其它插件、不自动串联。
- 插件卡片与启用弹窗：移除旧「处理识别结果」与「启用并开启文本处理」；插件管理页顶部说明更新。
- 最小测试插件/模板仍为 `examples/plugin-template.rs`（不默认安装、不随主程序发布）。

### 4. 第一个正式业务插件：AI 翻译 `bbvoxi-ai-translator` 1.0.0

- 独立 Cargo 工程 `plugins/bbvoxi-ai-translator/`：`plugin.json`（id `bbvoxi-ai-translator`、name `AI 翻译`、version `1.0.0`、api_version 1、capabilities `["text_transform"]`、events `[]`、permissions `["read_input_text","return_text","own_config"]`、run_mode `on_demand`、enabled_by_default false、config_file `config.json`、idle_timeout_secs 60、text_transform_timeout_ms 10000、settings_entry `"settings.exe"`）。
- 模块：`config.rs`（配置归一化/校验/原子保存/损坏 `.json.bad` 恢复）、`secret.rs`（Windows DPAPI 加密密钥，Base64 存 `api.api_key_enc`）、`lang.rs`（12 种内置 + 自定义 + 轻量检测）、`prompt.rs`（5 种风格/规则/术语表/分隔符转义）、`api.rs`（OpenAI Chat Completions 兼容，ureq 3.2 rustls + 系统代理，连接池复用，超时/401/403/404/429/5xx/空内容/非法响应中文原因且不泄露密钥）、`translate.rs`（固定/智能双向/智能语言识别、结果校验、失败保留原文、测试连接）、`protocol.rs`（宿主 NDJSON 运行时，每次任务 `config_get` 取最新配置，取消丢弃迟到结果，并发上限 4）、`ui.rs`（独立设置窗口，基础/API/翻译测试/高级四区，主题跟随系统，125%/150% DPI，单实例，关窗未保存确认）。
- 安全与回退：不打印原文/译文/密钥；API 地址只允许 `https://` 与本机回环 `http://`；失败/超时/取消一律保留原文；插件崩溃/配置损坏不影响主程序。
- 运行与分发：`dist\plugins\bbvoxi-ai-translator\`（`plugin.exe`、`settings.exe`、`plugin.json`、`README.md`），**不随主程序 exe 打包**；文档见 `plugins/bbvoxi-ai-translator/README.md` 与 `docs/开发文档.md`、`docs/测试报告.md`、`docs/性能报告.md`。

### 5. 审查修复与细节（v1.10.0 之前提交一并纳入）

- AI 翻译插件审查修复：密钥头安全（拒绝非 ASCII/控制字符、空密钥本地模型不发 `Authorization`）、权限合规（运行时不直接读配置文件，统一经宿主 `config_get`）、超时预算（`min(配置 timeout_ms, 宿主 timeout_ms − 120ms)`）、剪贴板全局内存释放、UI 模式相关字段行/主题跟随/关窗确认后不重复拦截、状态提示与死代码清理。
- 宿主插件模块小修复（元信息条件、暂存清单校验、测试辅助路径）与全量测试补齐。
- 旧版随机中英文问题的日志提示：插件语音输入成功/失败/超时/取消/无可选插件均有明确中文日志。

## 六、模块与文件清单

- 修改：
  - `src/config.rs`：`PluginVoiceConfig`、`DEFAULT_PLUGIN_VOICE_HOTKEY`、`Config.plugin_voice`（`#[serde(default)]` 兼容老配置）。
  - `src/hotkey.rs`：`VoiceMode`、`Trigger`、`Decision.start_mode/armed_mode/armed_combo`、`set_plugin_current`/`plugin_current`、`decide_with`、`Hold.armed_mode/armed_combo`、`Hotkey::same_combo`、`validate_hotkey`、`system_reserved_hazard`、`system_shortcut_warning`、`Win + Alt` 显示/序列化顺序、对应测试。
  - `src/session.rs`：`InputMode`、`Cmd::Start(InputMode)`、`SessionKind`、`Snapshot.mode/plugin_processing`、`Activity.mode`、`plugin_unavailable_message`、`run_plugin_text_with_cancel`、插件处理状态与取消/回退、普通模式不调用插件/不发 `asr_result`、测试。
  - `src/plugins/manager.rs`：删除全局文本钩子；新增候选/活动插件/单插件调用/超时查询接口；`PersistedState.active_text_plugin`；插件语音状态持久化；测试。
  - `src/main.rs`：启动解析并启用插件语音快捷键；托盘「插件处理中」状态/菜单/提示；托盘开始录音固定普通模式。
  - `src/ui.rs`：插件卡片「详情」入口、详情页通用「插件语音输入」卡片、录制/候选确认/保存/恢复默认/冲突校验/回滚/持久化、`CaptureKind`、`plugin_hotkey_validation`、移除旧文本开关与启用弹窗选项、状态胶囊「插件处理中」、相关 UI/布局测试。
  - `src/overlay.rs`：`Resolved.plugin_mode`、`draw_pill`/`draw_wave` 插件模式配色参数、`draw_pill` 触发点同步更新。
  - `src/plugins/ai_translator_e2e.rs`、`src/plugins/perf_probe.rs`：改用活动文本处理插件接口。
  - `plugins/bbvoxi-ai-translator/`：新增完整独立插件工程（见 §五.4）。
  - `Cargo.toml` / `Cargo.lock`：版本升至 `1.10.0`（无依赖包增删）。
- 文档：新增本文件、`v1.10.0-版本简介.md`、`插件语音输入与自定义快捷键实现报告.md`、`GITHUB发布文案-v1.10.0.md`、`GITHUB_RELEASE_v1.10.0_EN.md`；更新 `README.md`、`版本历史.md`、`插件系统开发文档.md`、`插件系统开发测试报告.md`、`插件系统性能测试报告.md`、`AI语音模型功能开关模块开发方案.md`、`自动更新方案.md`、`plugins/bbvoxi-ai-translator/README.md` 与 `plugins/bbvoxi-ai-translator/docs/*`。
- 发布包：`dist\BBVoxi-1.10.0.exe`（工作区产物，不提交）；配套插件在工作区 `dist\plugins\bbvoxi-ai-translator\`（不提交）。

## 七、测试矩阵

| 项目 | 结果 |
|---|---|
| `cargo fmt` | 通过 |
| `cargo clippy --bin bbvoxi --all-targets -- -D warnings` | 零警告 |
| `cargo test --bin bbvoxi` | **660 passed / 0 failed / 14 ignored**（v1.9.2 为 561 passed / 11 ignored；插件开发阶段为 640 passed / 12 ignored；v1.10.0 新增 11 项） |
| `cargo test --release --bin bbvoxi -- --ignored ai_translator` | **2 passed** |
| AI 翻译插件 `cargo test` | 单元 46 + 模拟 API 集成 19 + 协议端到端 9 全部通过；1 个性能探针 ignored |
| `cargo build --release --locked --bin bbvoxi` | 成功；`dist\BBVoxi-1.10.0.exe` 11,526,144 字节，SHA-256 `1C8F4DA58F1E0DE1B30E150B6B94375E8E5586E6E2DF16E1BE14005A50389EB4` |
| 隔离与快捷键测试 | 普通输入永不调用插件；只调用选定单个插件；无可用/失效插件提示；失败回退原文；取消不输出；通用「插件处理中」；普通/插件双组合各自触发；插件快捷键禁用不匹配；左右修饰键变体；长按不重复触发；修改新组合立即生效旧组合不再匹配；冲突/系统保留检测；录制暂停钩子；候选确认前不生效；修改/恢复默认立即生效；冲突拒绝保留原设置；写盘失败回滚；重启持久化与老配置兼容 |
| UI 布局测试 | 插件页 520/580 宽度不溢出、空态、列表、详情页含「插件语音输入」全部控件、状态胶囊「插件处理中」不含「翻译中」 |
| 14 项 ignored 手动用例 | 未运行（需真实联网 / 真实剪贴板 / 真实麦克风 / 隐藏窗口毛玻璃 / 性能探针等） |

## 八、已知问题与限制

- 未做真机 GUI 点击验收：详情页「修改快捷键」录制 `Win + Alt` / 自定义组合的手感、悬浮条插件模式配色、托盘状态需打开软件肉眼确认。
- 未对真实键盘验证 `Win + Alt` 与 Windows 系统 `Win+Alt+*`（Xbox Game Bar 等）的实际冲突表现；已知系统保留与常见组合会拒绝保存，其余无法可靠检测，界面已如实说明。
- 未在真实麦克风 + 真实语音服务下做普通/插件语音快速交替端到端验证（自动化用会话/钩子/管理器/UI 单测与布局探针覆盖）。
- 未使用真实翻译 API 密钥对阿里云百炼/DeepSeek/OpenRouter/本地模型做联网测试；所有兼容性结论基于 OpenAI Chat Completions 标准与本地模拟服务，真实服务请用设置窗口「测试连接」「翻译测试」确认。
- AI 翻译受宿主文本处理超时 10000ms（上限 15 秒）约束，公网响应更慢或超时按协议回退原文。
- 插件系统只支持「单个活动文本处理插件」，不自动串联；AI 翻译插件不随主程序 exe 自动安装，需在插件管理页选择目录安装。
- 未在 125%/150% DPI 真实屏幕上人工截图复核详情页；布局测试按逻辑像素 580/520 宽验证。

## 九、升级指南（1.9.2 → 1.10.0）

1. 托盘右键退出旧版 BBVoxi，运行 `BBVoxi-1.10.0.exe`（可替换旧文件）。设置窗右下角应显示 `v1.10.0`。
2. 配置版本 3 原样沿用；API Key、历史、性能统计、P2P 配对、WebDAV 设置、悬浮条位置等全部保留。`config.json` 会自动补上 `plugin_voice` 默认值（启用、`win+alt`），原有设置不变。
3. 普通语音 `Ctrl + Win` 现在只输出识别原文；之前若开了翻译插件的「处理识别结果」，升级后该开关不再存在，普通输入不会再被翻译拦截。
4. 使用 AI 翻译：插件管理 → 安装本地插件（`dist\plugins\bbvoxi-ai-translator\`）→ 启用授权 → 详情 → 「当前使用的文本处理插件」选 AI 翻译 → 插件设置填 API 并测试连接 → 按住 `Win + Alt` 说话。
5. 想改插件快捷键：插件管理 → 详情 →「插件语音输入」→「修改快捷键」→ 按下新组合 → 确认保存；「恢复默认」回到 `Win + Alt`。
6. 发布 GitHub Release 时上传 `dist\BBVoxi-1.10.0.exe`，Tag 设为 `1.10.0`（不带 v，触发 `release-windows.yml` 自动构建并创建/更新 Release）；旧版「检查更新」会自动匹配 `BBVoxi-1.10.0.exe`。AI 翻译插件文件单独分发，不参与主程序自动更新。

## 十、安全与隐私声明

- 普通语音输入不再经过任何插件；只有用户按下插件语音快捷键且选定插件时才把识别文本交给该单个插件。插件只能经宿主协议读取自己被授权的配置与返回处理文本，独立进程只提供故障隔离与协议层权限控制，不是操作系统级安全沙箱。
- AI 翻译插件的 API 密钥仅以 Windows DPAPI 加密后保存在 `%APPDATA%\BBVoxi\plugins\bbvoxi-ai-translator\config.json` 的 `api.api_key_enc`，不写日志、错误提示、配置备份或源码；插件默认不记录原文/译文/历史；调试日志只记录请求编号、耗时、状态与错误类型。
- 插件配置、插件状态（`%APPDATA%\BBVoxi\plugins\`，含 `state.json` 的 `active_text_plugin`）不进入主配置备份与 WebDAV 云端完整备份；插件程序目录（`<exe目录>\plugins\<id>\`）由用户自行管理。
- 主程序本版未新增任何联网行为；AI 翻译仅访问用户自行配置的 API 地址。

## 十一、版权与许可

- 项目代码：GPL-3.0-or-later，见 [LICENSE](../LICENSE)。
- 本版无新增直接依赖；AI 翻译插件独立工程使用宿主既有技术栈（serde、ureq、base64、eframe/egui、windows），完整第三方组件与许可证清单见 [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)。
