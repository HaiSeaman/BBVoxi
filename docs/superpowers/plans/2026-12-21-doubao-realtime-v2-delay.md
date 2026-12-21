# 豆包新版实时接口与延迟档位改造计划

**目标：** 把豆包识别从旧版二进制接口整体升级到官方新版实时语音接口，并在「识别选项」页提供 low / medium / high 延迟档位下拉框（默认 high）；同时完成腾讯引擎展示优化和全量代码审查修复。

**架构：** 继续沿用现有 `Backend` 适配器结构，只替换 `src/asr/doubao.rs` 的协议实现；配置层新增 `DoubaoDelay` 枚举；界面层在识别选项页增加豆包专属下拉框并移除旧「高精度模式」开关。

**依据：** 火山引擎《实时语音识别》官方文档与官方 Python 示例（`session.create`、`session.audio.input.transcription.delay`、顶层 `extension.request`、`input_audio_buffer.append`、`session.close` / `session.closed`、`partial_transcript` / `transcript`）；腾讯云实时语音识别与混元 ASR（正式版）官方文档。

## 全局约束

- 全中文注释与交互文案；仅 Windows PowerShell 命令；不使用 GIT。
- 不做 GUI 测试，只跑无界面 `cargo test` 等验证。
- 不增加未要求的功能，能局部修就不重构。

## 任务清单

- [x] **任务 1：配置层** — 新增 `DoubaoDelay`（low/medium/high，默认 high），`DoubaoConfig.delay`；保留 `resource_id` 仅作旧配置兼容；移除不再生效的 `high_accuracy` 与 `options.language` 及前端对应控件；凭据就绪只要求 API Key。
- [x] **任务 2：豆包新协议** — 重写 `src/asr/doubao.rs`：`session.create`（含 delay、keywords、turn_detection、顶层 extension.request）、`input_audio_buffer.append`（Base64 PCM）、`session.close`；解析 `session.created`、`partial`、`completed`、`error`、`session.failed`、`session.closed`；按 `speech_started` / `conversation.item.added` 的先后登记 item 顺序，累积层按编号保存以支持并发分句乱序定稿。
- [x] **任务 3：连接层** — `src/asr/mod.rs` 改为新接口地址与只带 `X-Api-Key` 的请求头；豆包握手等待 `session.created`；更新相关注释与单测。
- [x] **任务 4：界面层** — 识别选项页新增「延迟档位」下拉（默认 high，三档说明），通用页移除旧「高精度模式」；语音服务页移除旧「资源 ID」输入并提示只需 API Key；识别语言改为自动说明；腾讯引擎按实际发送值显示（默认「Hy-ASR（混元 Hy ASR 3.0）」）。
- [x] **任务 5：腾讯小优化** — 握手地址增加 `needvad=1`（并纳入签名），更新单测。
- [x] **任务 6：验证与审查** — 全量 `cargo test`、`cargo clippy --all-targets -- -D warnings`、`cargo build --release` 均通过；全量只读审查发现的真实问题已修复高/中优先级项，少量已知限制在交付说明里如实列出。

## 测试重点

1. 老配置 / 老备份没有 `delay` 字段时默认 high，仍可正常读入并能识别。
2. 三个档位分别生成正确的 `session.audio.input.transcription.delay`；结束流程只在 `session.closed` 后结束。
3. 临时结果按同一 item_id 覆盖更新，定稿到达后清掉临时尾巴；迟到 partial、重复 completed、乱序 item 不重复打字、不丢字。
4. 所有既有选项（标点、顺滑、数字、繁体、敏感词、热词、停顿断句、首字加速）在新协议中的字段层级正确；关闭/为空时不发送无效字段。
5. 界面：豆包显示延迟下拉且默认「高准确」；其余服务商不显示；页面高度/宽度预算仍通过；凭据页不再要求资源 ID。
