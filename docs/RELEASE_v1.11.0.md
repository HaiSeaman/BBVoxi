# BBVoxi v1.11.0 发布说明

> 日期：2026-12-31　|　状态：✅ Stable　|　配置版本：3（无需迁移）　|　`perf.json` 结构版本：4　|　`history.json` 格式不变　|　插件协议：`api_version = 1`（AI 翻译插件版本仍 1.0.1）
> 主题：**新增阿里云百炼千问 4.0 流式模型 `qwen-audio-4-asr-streaming` 支持、润色档位/指令调节（严格互斥）与千问 3.1 / 4.0 双接口地址隔离**

## 一、包信息

| 项目 | 内容 |
|---|---|
| 版本号 | `Cargo.toml` / `Cargo.lock` = `1.11.0`；界面右下角与更新弹窗显示 `v1.11.0` |
| 便携版产物 | `dist\BBVoxi.exe`（固定名，不带版本号后缀），**11,755,008 字节** |
| 便携版 SHA-256（本地） | `F1CB2D10B0E2D0403617BC5AAC4DA9AD4817308F1DB30FE64A09DD2C98BE5D13` |
| Windows 安装版产物 | `dist\BBVoxi-Setup.exe`（Inno Setup 6.7.3 编译，固定名），**6,054,895 字节** |
| 安装版 SHA-256（本地） | `6342B22972B09485F721A3B0F001A6F6302CAEAD0B0A8D4395EED449D6FA7A59`（PE `FileVersion`/`ProductVersion` = `1.11.0`，`ChineseSimplified.isl`） |
| 构建说明 | 本地为 `cargo build --release --locked` 与 Inno Setup 6.7.3；GitHub Actions CI 固定 Rust 1.92.0，云端产物的字节大小/哈希与本地包可能不同，自动更新以 GitHub Release 资产自带 `digest` 为准 |
| 运行平台 | Windows 10 1809+ / Windows 11（x86_64） |
| 默认安装目录（安装版） | `%LOCALAPPDATA%\Programs\BBVoxi`（`PrivilegesRequired=lowest` 当前用户安装，无需管理员权限） |
| 用户数据目录 | `%APPDATA%\BBVoxi\`（便携版与安装版共用，升级/卸载均不删除） |
| 直接依赖 | 24 个（与 1.10.7 相同，无新增/删除） |
| 配套插件 | AI 翻译插件版本仍为 **1.0.1**（本版未改动 `src/plugins/` 或 `plugins/`） |
| 项目许可证 | GPL-3.0-or-later（第三方声明见 `THIRD_PARTY_NOTICES.md`） |
| 最低 Rust（源码构建） | 1.92 |
| 基线版本 | 上一正式版 `1.10.7`（tag `1.10.7`，提交 `d7ad2ed`） |

## 二、本版新增与改进（按模块）

### 1. 配置层与模型能力收口（`src/config.rs`）

- `QWEN_MODELS` 扩充至 3 项：新增 `("qwen-audio-4-asr-streaming", "流式识别 4.0")`，默认 `QWEN_MODEL` 保持 `qwen-audio-3.1-asr-flash-streaming`。
- 新增统一能力判断函数：`qwen_model_is_4_streaming`（同时要求包含 `qwen-audio-4` 与 `streaming`，排除非流式 HTTP 模型 `qwen-audio-4-asr`）、`qwen_model_supports_vad_and_dialect`、`qwen_model_supports_intermediate`、`qwen_model_supports_smooth`、`qwen_model_supports_smooth_tuning`，并将 4.0 流式版纳入 `qwen_model_supports_context`。
- 新增 `QWEN_SMOOTH_LEVEL_DEFAULT = 0`、`QWEN_SMOOTH_LEVEL_MIN = 1`、`QWEN_SMOOTH_LEVEL_MAX = 4` 与 `canonical_qwen_smooth_level`（仅保留 `1~4`，其余归 `0`）。
- `Options` 新增 `qwen_smooth_level: u32`（默认 `0`）与 `qwen_smooth_prompt: String`（默认 `""`），`#[serde(default)]` 纯增量兼容老配置；`normalize_qwen_options()` 校验档位，`trim_text_fields()` 修剪 `qwen_smooth_prompt` 首尾空白。
- `disabled_reason(CommonFeature::Smooth)` 改用 `qwen_model_supports_smooth`，允许 `message` 与 4.0 流式版开启「口语顺滑」。
- `QwenConfig` 新增 `base_url_v4: String`（默认空），保留 `base_url`（默认 `QWEN_URL` = `wss://dashscope.aliyuncs.com/api-ws/v1/inference`），并提供 `active_url()` / `active_url_mut()` 按当前模型自动读写对应地址。
- `url_is_qwen_public_host(raw)` 精确匹配主机名 `dashscope.aliyuncs.com`（忽略大小写、端口与尾点，避免子域名或查询参数误判；审查中修复了初版 `strip_prefix` 对大写 `WSS://` 的漏判 Bug）。
- `Provider::secrets()` 纳入 `base_url_v4`（防业务空间 ID 泄露至日志/报错）；`credentials_ready()` 改校验 `self.qwen.active_url()`；`trim_text_fields()` 同步修剪 `base_url_v4`。

### 2. 千问 WebSocket 协议与复用层（`src/asr/qwen.rs`、`src/asr/mod.rs`）

- `Qwen::start_messages()` 按能力函数组织参数：
  - `vad_model`、`keep_dialect`、`input.context` 与定稿后的 `continue-task`：3.1 与 4.0 流式版均发送；
  - `intermediate_result_enabled`：`message` 与 4.0 流式版按 `options.live_typing` 显式发送（解决 4.0 官方默认 `false` 不返回中间结果的问题）；
  - `disfluency_removal_enabled`：`message` 与 4.0 流式版按 `options.smooth` 显式发送；
  - `smooth_level` / `smooth_prompt`：仅 4.0 流式版且 `options.smooth == true` 时生效，**严格互斥**——`smooth_prompt` 去空白后非空时只发 `smooth_prompt`（若同时设了 `level > 0` 记录一条告警日志）；仅当 `smooth_prompt` 为空或纯空白且档位为 `1~4` 时才发 `smooth_level`；`0` 或越界两者都不发。
  - `special_word_filter`（非 `message` 模型）、`vocabulary`、`max_sentence_silence`、`heartbeat` 保持原有逻辑。
- `request_spec()` 与 `QwenIdentity::from_config()` 全部改用 `cfg.qwen.active_url().trim().to_string()`；保持 `QwenIdentity` 不派生 `Debug` 防止日志泄露密钥或业务空间地址。

### 3. 设置界面（`src/ui.rs`）

- 「识别选项」页千问专属卡片：「拾音模式」「保留方言说法」「上下文提示词」更新为支持千问 3.1 / 4.0。
- 新增 `qwen_smooth_section()`：提供「润色档位」（`官方默认（不传）` / `档位 1~4`）与「润色指令」（单行输入 + 示例提示）；非 4.0 或「口语顺滑」关闭时自动置灰并解释原因；填写非空白指令时档位下拉显示「已由润色指令覆盖」并明确提示两者互斥（清空指令恢复原档位）。
- 「语音服务」页新增 `qwen_url_row()`（移除 `text_row` 内不再使用的 `"qwen_url"` 分支）：按当前模型自动绑定 `base_url` 或 `base_url_v4`，对 4.0 留空、4.0 误填 `dashscope.aliyuncs.com`、非法非 `wss://` 给出清晰黄色提示（仅提示不硬拦公共域名，防止未来官方开放时锁死用户）。

### 4. 备份与单元测试（`src/backup.rs` 及各模块测试）

- `backup.rs` 往返测试覆盖 `base_url_v4`、`qwen_smooth_level`、`qwen_smooth_prompt`；旧备份缺省时确认 `base_url_v4 == ""`、`qwen_smooth_level == 0`、`qwen_smooth_prompt == ""`。
- 净增 **3** 个测试函数并扩展多项既有测试，覆盖 4.0 全参数、互斥规则、非流式模型隔离、大小写 `WSS://` 检测、双地址切换与复用身份、语音服务页四态及识别选项页置灰/覆盖状态。

### 5. 未改动模块与故意未接入项

- 未改动：`src/audio.rs`、`src/session.rs`、`src/hotkey.rs`、`src/overlay.rs`、`src/typer.rs`、`src/injector.rs`、`src/clipboard.rs`、`src/clipboard_watcher.rs`、`src/clipboard_sync/`、`src/webdav/`、`src/history.rs`、`src/perf.rs`、`src/update.rs`、`src/storage.rs`、`src/log.rs`、`src/plugins/`、`plugins/`、`installer/`、`.github/workflows/release-windows.yml`、`assets/*`。
- 故意未接入：`speaker_diarization_enabled`（邀测、个人单人输入无需求、且与润色互斥）、`vocabulary_id`（需额外词表管理）、以及未在 4.0 流式参数表实锤的标点开关 / ITN / `language_hints`。

## 三、测试与构建验证

- `rustfmt --edition 2021 --config skip_children=true src/asr/mod.rs src/asr/qwen.rs src/backup.rs src/config.rs src/ui.rs`：已对齐（退出码 0）
- `cargo clippy --all-targets --locked -- -D warnings`：零警告
- `cargo test --locked --quiet`：**800 passed / 0 failed / 21 ignored**（18.16s；较 v1.10.7 的 797 净增 3 项；测试前后真实 `%APPDATA%\BBVoxi\config.json` SHA-256 `66F5BCD10FB9748108310ACC24B2D900C476C20B6B17A8189B879BF362C7C29F` 与修改时间完全不变）
- 仓库 `src\` 源码核查不含任何个人真实业务空间 ID
- `cargo build --release --locked` 与 Inno Setup 6.7.3 编译 `installer\BBVoxi.iss /DAppVersion=1.11.0`（`ChineseSimplified.isl`）均成功。
- 严格未启动 GUI、未做真实安装/卸载、未做麦克风/SendInput/桌面交互测试。

## 四、兼容与升级

- 配置版本仍 3、`perf.json` 仍 4、`history.json` 格式不变、插件协议 `api_version = 1` 不变；升级与卸载均保留 `%APPDATA%\BBVoxi\` 全部用户数据。
- 1.10.3～1.10.7 客户端均可直接点「检查更新」自动升级至 `1.11.0`；≤1.10.2 客户端面对双资产 Release 需手动下载升级。
- 降级：老版本带 `#[serde(default)]` 与未知字段忽略，可回退，但新加的 `base_url_v4`/`qwen_smooth_level`/`qwen_smooth_prompt` 不再生效。

## 五、已知限制

- 4.0 流式版 `smooth_level` `1~4` 档的官方中文逐档定义未在本次公开检索文本中完整呈现，界面采用中性 `档位 1~4` 文案。
- `special_word_filter` 在 4.0 流式版上的实际服务端校验仍待用户真实语音请求进一步确认；如后续服务端报参数无效可再单独收紧。
- 未执行真实桌面 GUI、安装/卸载、麦克风与 SendInput 测试；未提供代码签名。
