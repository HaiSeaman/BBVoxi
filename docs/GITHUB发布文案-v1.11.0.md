# BBVoxi v1.11.0 更新说明

## 一句话

新增阿里云百炼千问 4.0 流式语音识别模型（`qwen-audio-4-asr-streaming`）支持、专属润色档位与自定义润色指令（严格互斥），并将千问 3.1 与 4.0 的接口地址拆分为两个独立槽位，切换模型互不覆盖。

## 本次更新

### 1. 新增千问 4.0 流式模型与参数适配

- 「语音服务」千问模型下拉新增 **「流式识别 4.0」**（`qwen-audio-4-asr-streaming`），默认模型仍保持 `qwen-audio-3.1-asr-flash-streaming`，老用户不会无声更换模型与计费。
- 严格对齐官方文档差异：
  - 显式发送 `intermediate_result_enabled`（跟随「实时输入」开关），修复 4.0 官方默认 `false` 不返回中间结果的问题；
  - 放开 4.0 的「口语顺滑」（`disfluency_removal_enabled`）、「拾音模式」（`vad_model`）、「保留方言说法」（`keep_dialect`）与「上下文提示词」（`input.context` / `continue-task`）；
  - 准确区分并排除非流式 HTTP 模型名 `qwen-audio-4-asr`。

### 2. 新增千问 4.0 润色档位与自定义润色指令

- 新增 `qwen_smooth_level`（`0` = 官方默认不传，`1~4` = 官方档位，越界自动归零）与 `qwen_smooth_prompt`（一句话自定义润色指令）。
- 千问专属设置页新增「润色档位」与「润色指令」，严格遵守官方互斥规则：只要填写了非空白「润色指令」，档位下拉自动置灰并提示「已由润色指令覆盖」，请求只发 `smooth_prompt`、绝不同时发 `smooth_level`；清空指令后原档位立刻恢复。

### 3. 千问 3.1 与 4.0 双接口地址彻底隔离

- 两个 3.1 模型继续绑定公共地址 `wss://dashscope.aliyuncs.com/api-ws/v1/inference`（`base_url`）。
- 4.0 流式版使用独立字段 `base_url_v4`（**默认留空**），切换到 4.0 时自动留空供填写百炼业务空间专属域名（如 `wss://{WorkspaceId}.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference`），切回 3.1 自动回到公共地址且互不覆盖。
- 4.0 地址留空时阻止误连，误填公共域名 `dashscope.aliyuncs.com` 时给出黄色提醒；`base_url_v4` 已纳入 `Provider::secrets()` 脱敏清单，`QwenIdentity` 与 `request_spec()` 同步跟随当前模型地址切换。

## 验证结果

- `rustfmt`（改动 5 个 Rust 文件）：已对齐
- `cargo clippy --all-targets --locked -- -D warnings`：零警告
- 主程序 `cargo test --locked --quiet`：**800 passed / 0 failed / 21 ignored**（真实 `%APPDATA%\BBVoxi\config.json` 哈希不变）
- 本地构建产物（Inno Setup 6.7.3）：
  - 便携版 `dist\BBVoxi.exe`：**11,755,008 字节**，SHA-256 `F1CB2D10B0E2D0403617BC5AAC4DA9AD4817308F1DB30FE64A09DD2C98BE5D13`
  - 安装版 `dist\BBVoxi-Setup.exe`：**6,054,895 字节**，SHA-256 `6342B22972B09485F721A3B0F001A6F6302CAEAD0B0A8D4395EED449D6FA7A59`（PE `1.11.0`）
- 注：GitHub Release 附件由 Actions（Rust 1.92.0）编译上传，自动更新校验以 Release 资产自带的 `sha256` digest 为准。

## 兼容与升级

- 配置版本仍 3、`perf.json` 仍 4、`history.json` 格式不变、直接依赖仍 24 个无增删、AI 翻译插件仍 `1.0.1`（未改动）；升级/卸载保留 `%APPDATA%\BBVoxi\` 全部用户数据。
- 1.10.3～1.10.7 客户端均可直接点「检查更新」自动升级；≤1.10.2 客户端面对双资产 Release 请手动下载升级。
- 未执行真实桌面 GUI、真实安装/卸载、麦克风与 SendInput 测试；未提供代码签名；暂未接入邀测的实时分角色转写 `speaker_diarization_enabled`。

> 详见 `docs/v1.11.0-版本简介.md`、`docs/RELEASE_v1.11.0.md`、`docs/千问4.0流式模型接入与双地址隔离实现报告-v1.11.0.md` 与 `docs/版本历史.md`。
