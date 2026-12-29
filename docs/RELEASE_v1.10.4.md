# BBVoxi v1.10.4 发布说明

> 日期：2026-12-29　|　状态：✅ Stable　|　配置版本：3（无需迁移）　|　`perf.json` 结构版本：4　|　`history.json` 格式不变
> 主题：**实时输入/会话持久化优化、SendInput 批大小定型 64 与文本注入/ASR 核心优化、豆包 50ms 分帧、千问 WebSocket 串行复用与 Close/空闲计时修复、程序退出取消与尾帧竞态修复、自动更新强制 SHA-256 校验、插件空输出保留原文**

## 一、包信息

| 项目 | 内容 |
|---|---|
| 版本号 | `Cargo.toml` / `Cargo.lock` = `1.10.4`；界面右下角与更新弹窗显示 `v1.10.4` |
| 本地产物文件名 | `dist\BBVoxi.exe`（纯 `BBVoxi.exe`，不带版本号后缀） |
| 本地产物大小 | 11,643,904 字节 |
| 本地产物 SHA-256 | `0F132AC5F6487330988A473087DBD7EFE7E5A27B612A58A1A44289BF6AA366D6`（与 `target\release\bbvoxi.exe` 一致；`MZ` 头） |
| 构建时间 | 2026-12-29 22:34:42（`cargo build --release --locked`，本机工具链；CI 固定 Rust 1.92.0，目标 `x86_64-pc-windows-msvc`） |
| GitHub 正式 Release 资产 | `BBVoxi.exe`（由 `.github/workflows/release-windows.yml` 在云端构建上传；同提交源码，因编译器版本不同二进制大小/哈希与本地包会略有差异） |
| 运行平台 | Windows 10 1809+ / Windows 11（x86_64） |
| 直接依赖 | 24 个（v1.10.3 为 23 个；新增 `webpki-roots = "0.26"`，其余无增删） |
| 配套插件产物 | AI 翻译插件仍为 **1.0.1**（`plugins/bbvoxi-ai-translator/` 未改动；协议 `api_version = 1` 不变） |
| 项目许可证 | GPL-3.0-or-later（第三方声明见 `THIRD_PARTY_NOTICES.md`） |
| 最低 Rust（源码构建） | 1.92 |
| 基线版本 | 上一正式版 `1.10.3`（tag `1.10.3`，提交 `1981084`）；本版基于其后的 12 个提交并更新版本/文档/截图 |

## 二、一句话定位

让语音输入更快、更稳、更省心：实时结果合并、后台写盘不拖交付、自动更新强制指纹校验，并完成 SendInput/豆包/千问 ASR 核心优化与关闭/退出稳定性修复。

## 三、本版更新（按领域）

### 1. 实时输入与会话收尾优化

- **实时中间结果合并上屏（`src/session.rs`，提交 `56ab7a8`）**：连续中间结果先进入 `pending_live`，等当前已排队的识别消息处理完仅同步一次屏幕；主循环使用 `biased` 优先响应控制指令（Stop/Cancel），避免被中间结果合并或网络写入拖后；Final/会话结束仍立即交付。
- **后台持久化与异步收尾（`src/history.rs`、`src/perf.rs`、`src/session.rs`、`src/main.rs`，提交 `b2329b8`、`cf9aa30`）**：
  - 历史记录与性能统计新增常驻后台写盘线程，通过通知触发落盘；`record_queued` / `record_session_queued` 只更新内存并标记 dirty；`flush_dirty` 失败保留 dirty，下次通知/退出再试；
  - 写盘采用临时文件完整写入 + 原子替换，失败清理临时文件并保留原配置/数据；
  - 清空/恢复替换与后台写盘共用 `write_lock`，避免旧写盘覆盖新状态；
  - 会话收尾的 WebSocket Close 帧发送与历史/性能写盘移出文字交付关键路径，最终文字与界面空闲不被磁盘/网络收尾卡住；
  - 新增 15 项后台持久化测试（自动写盘不主动 flush、失败重试、并发记录/清空/恢复/多线程一致），并在 `tests` 中使用临时目录与屏障构造真实并发交错。
- **实时文本注入与基准设施（`src/injector.rs`、`src/typer.rs`、`src/asr/mod.rs`、`src/bench.rs`、`src/main.rs`、`src/plugins/perf_probe.rs`，提交 `870215a`、`9bd0bea`）**：
  - 生产 SendInput 批大小定型为 `BATCH_UNITS = 64`（UTF-16 编码单元：第一批因 11 个修饰键重置事件可装 59 单元，后续批 64 单元；退格首批 59、后续严格 64，不再出现 70 单元超限）；
  - `typer` 文本差异计算增加无 `\r` 快速路径、`diff_ignoring_cr`、`truncate_sent_by_units`、缓冲复用，并修正补打失败时残留 `self.sent` 记账与旧行为一致；保持中文、Emoji、生僻字、CRLF/换行与退格语义不变；
  - `Transcript::display_text` 改为双指针归并并减少临时分配（不再使用 `BTreeSet`）；
  - 新增 `src/bench.rs`（测试专用模块）：`bench_diff_scenarios`、`bench_transcript_scenarios`、`bench_live_typer_scenarios`、`bench_real_sendinput`（ignored）、`bench_real_sendinput_batch_sizes`（ignored，16/32/64 对比基准，每批发送前检查前台窗口、接收内容核对、部分提交/失败/无效计数）、`bench_stress_cpu_memory`、`bench_long_recording_growth`；测试专用进程分配计数与 `perf_probe` 可见性调整仅用于基准；
  - 普通测试使用模拟发送端/`test_sink` 覆盖 16/32/64 边界、代理对顺序、部分成功/失败停止、焦点丢失停止、调用次数与基准统计。

### 2. 三家 ASR 核心优化与稳定性（提交 `c237d8e`、`dc2454c`、`aa0f29d`、`e4918e9`、`dc1c51f`）

- **豆包 50ms 分帧（`src/audio.rs`、`src/session.rs`、`src/asr/doubao.rs`）**：
  - 新增 `DOUBAO_FRAME_SAMPLES = 800`（50ms），豆包会话使用 800 采样帧；千问/腾讯继续使用 `FRAME_SAMPLES = 1600`（100ms）；
  - 采集队列容量按样本固定 16 秒（豆包 320 帧 / 其他 160 帧）；收尾补发节奏按服务商帧长计算（50ms/100ms）；
  - 豆包 `audio_messages` 直接拼装合法 JSON 文本（字段均为安全 ASCII：事件名、UUID、Base64），省去 `serde_json::Value` 树与二次序列化复制；空帧仍不发送。
- **千问 WebSocket 串行复用与启动优化（`src/asr/mod.rs`、`src/session.rs`、`Cargo.toml`）**：
  - 按官方 `task-finished` 后新 `task_id` 同连接串行复用协议，在常驻会话 worker 本地保留单条健康空闲连接（`ReusableQwenConn`）；复用前校验服务商/地址/API Key/模型、45 秒空闲上限、reader/队列/`peer_closed` 状态，并重建全新 `Qwen` 后端与 `Transcript`；
  - 空闲起点记录为实际解析到 `task-finished` 时的单调时钟时间（`Instant`），插件处理等导致超过 45 秒时直接丢弃旧连接重新建连；
  - 共享进程级 `rustls::ClientConfig`（`OnceLock<Arc<ClientConfig>>`，复用根证书构建与会话票据缓存；仅复用客户端配置与票据缓存，不复用 TCP/TLS/WebSocket 连接），连接启用 `TCP_NODELAY`（`connect_async_tls_with_config(..., disable_nagle=true, ...)`）；
  - 新增 `peer_closed` 永久标记：收到服务端 Close 帧立即禁止复用，`prepare_for_reuse`/`is_usable_at` 双重校验；队列清理遇到 Close 亦置位；
  - 直接依赖新增 `webpki-roots = "0.26"`（与 `tokio-tungstenite` 同版本锁定的 Mozilla 根证书库）。
- **WebSocket Close 帧回执竞态修复（`src/asr/mod.rs`，提交 `c237d8e`）**：
  - `WsConn::recv()` 读到 Close 先暂存到 `pending_close` 再发送/刷新回执；若回执期间外层 future 被取消，下次 `recv()` 会补发回执并交付同一 Close 帧；
  - `flush_close_reply()` 仅 flush 已排队的 Close 应答（可重入），`SEND_TIMEOUT` 仍有 5 秒上限，不增加等待、不影响 Stop/Cancel 优先级；新增本地真实 WebSocket 生命周期测试覆盖正常/异常关闭、pending_live 取消与 Stop/Cancel 响应。
- **程序退出取消、尾帧竞态与连接清理（`src/session.rs`，提交 `dc1c51f`）**：
  - 命令通道关闭（程序退出/worker 停止）在实时录音循环、尾帧等待、最终等待、收尾 `drain_pending_commands`、插件处理中均按取消处理，停止采集、丢弃连接、不交付文字/剪贴板/历史；
  - 会话尾帧等待上限由 300ms 调整为 400ms，覆盖采集线程 50ms 轮询 + `TAIL_WAIT_BEFORE_DROP` 300ms + 50ms 余量，避免无回调设备上会话先丢弃接收端导致尾帧丢失；
  - 新增 `closed_command_channel_is_treated_as_shutdown_cancel` 测试。

### 3. 修复的问题（提交 `4caa7b1`、`23cf828` 等）

1. **插件空文本/纯空白/非法输出吞掉识别原文**：`src/plugins/runtime.rs` 将空串/纯空白返回判为 `ProtocolError`，`src/plugins/manager.rs` 按失败处理并回退原文；`src/session.rs` 增加空输出保留原文并写入历史的回归测试；正常中文输出不受影响。
2. **自动更新缺少/无效 SHA-256 指纹仍安装**：`src/update.rs` 严格校验 64 位十六进制 SHA-256；没有指纹、非 sha256 算法、长度/字符非法或指纹不一致均删除下载文件并拒绝自动安装，提示可手动下载；新增 `download_and_install` 确保只有校验通过才进入安装；`src/ui.rs` 更新调用。
3. **会话收尾与后台写盘稳定性**：历史/性能统计后台自动写盘失败保留 dirty 重试、原子落盘、并发清空/恢复/写入一致性（详见第 1 节）。
4. **文档与截图**：README 顶部主截图更新为 `assets/8276e9400af05c7bb518fe2a176834e9.png`；文档版本信息统一为 1.10.4。

### 4. 模块清单（本版涉及文件）

- 源码：`src/asr/mod.rs`、`src/asr/doubao.rs`、`src/asr/qwen.rs`、`src/audio.rs`、`src/session.rs`、`src/history.rs`、`src/perf.rs`、`src/injector.rs`、`src/typer.rs`、`src/update.rs`、`src/ui.rs`、`src/plugins/manager.rs`、`src/plugins/runtime.rs`、`src/plugins/perf_probe.rs`、`src/main.rs`、`src/bench.rs`（测试专用）
- 配置与依赖：`Cargo.toml`、`Cargo.lock`（版本 1.10.4，直接依赖 24 个）
- 文档与资产：`README.md`、`THIRD_PARTY_NOTICES.md`、`assets/8276e9400af05c7bb518fe2a176834e9.png`、`docs/` 下版本说明与开发文档
- 未改动：插件协议 `api_version = 1`、AI 翻译插件 1.0.1（`plugins/bbvoxi-ai-translator/`）、配置结构（版本 3）、`perf.json` 结构（版本 4）、`history.json` 格式、三家 ASR 认证与请求参数、UI 主题/布局体系、剪贴板兜底与既有插件体系

## 四、兼容与升级

- **配置兼容**：配置版本仍为 3，`perf.json` 仍为 4，`history.json` 不变；首次启动保留已有 API Key、历史记录、性能统计与单价、快捷键/持久输入手势、主题、P2P/WebDAV 设置、插件配置。
- **ASR 协议**：千问/豆包/腾讯混元认证、地址、参数与消息格式未改变；豆包采集帧改为 50ms（官方建议 20～100ms 内），千问/腾讯保持 100ms。
- **自动更新**：必须核对 GitHub 资产公布的 SHA-256；无有效指纹时会拒绝自动安装并提示手动下载，手动安装不受影响。
- **手动升级**：先从托盘右键退出旧版 BBVoxi（否则单实例机制只会唤醒旧窗口），再运行新的 `BBVoxi.exe`；右下角显示 `v1.10.4`。
- **降级**：本版未新增配置字段/格式，可回退 1.10.3；建议升级前备份 `%APPDATA%\BBVoxi\`。

## 五、测试与验证

- `cargo test --all-targets` / `cargo test --locked`：**769 passed / 0 failed / 21 ignored**
  - 覆盖实时注入 16/32/64 边界与 `test_sink`、文本 diff/truncate/LiveTyper、后台持久化 15 项测试、ASR 协议解析/Close 竞态/WebSocket 串行复用与过期/Close 不可复用、三端取消/断开/错误、程序退出取消、尾帧 400ms、插件空输出回退原文、自动更新 SHA-256 强制校验等；
  - v1.10.3 为 704 passed / 14 ignored，本版净增 65 项测试（含后台持久化、注入/typer/基准、ASR 复用/Close/退出、插件空输出、更新指纹等；ignored 由 14 增至 21，新增的桌面基准/探针均不会自动运行）。
- `cargo clippy --all-targets -- -D warnings`：零警告。
- `cargo test --release --no-run`：通过。
- `cargo build --release --locked`：成功；本地产物 `dist\BBVoxi.exe`，大小 **11,643,904 字节**，SHA-256 `0F132AC5F6487330988A473087DBD7EFE7E5A27B612A58A1A44289BF6AA366D6`，构建时间 2026-12-29 22:34:42。
- `cargo fmt --check`：仓库仍存在历史遗留格式差异（非本版引入，本次未对无关历史文件做全仓格式化）；本版新增/修改代码已按 rustfmt 格式化。
- AI 翻译插件工程未改动，沿用 v1.10.3 套件结果：**85 passed / 0 failed / 1 ignored**（53 单元 + 23 模拟 API + 9 端到端，1 性能探针忽略）。
- 未运行 ignored 的真实桌面 SendInput 基准、真实麦克风/联网探针测试。

## 六、已知问题与限制

- 按项目边界未进行真实桌面 GUI、真实麦克风、真实 SendInput 手动验收（自动化测试全部使用 Mock/纯逻辑，不向桌面注入文字）。
- 千问连接复用的 45 秒过期、Close 禁止复用、双轮串行新 `task_id` 状态隔离均由本地 `127.0.0.1` Mock WebSocket 验证；真实服务端长时间空闲/切换网络仍需实际使用观察。
- 本机 Rust 工具链与 CI 固定 Rust 1.92.0 不同，本地 `dist\BBVoxi.exe` 与 GitHub Release 附件字节大小/SHA-256 会不同，属正常现象；自动更新以 Release 资产公布指纹校验。
- 未做真实 ASR 服务长时间连续压测，不宣称未实测的延迟百分比提升。

## 七、升级指南

1. 手动升级：先退出托盘旧版 → 用新版 `BBVoxi.exe` 替换旧文件（放在可写目录）→ 启动确认设置窗右下角显示 `v1.10.4`。
2. 自动升级：旧版底部「检查更新」→ 确认 → 下载并核对 GitHub 公布的 SHA-256 → 备份旧版并重启；若 Release 未公布有效 SHA-256，会自动拒绝并提示手动下载。
3. 升级前建议退出正在进行的语音识别（程序退出会自动取消会话并释放麦克风/连接）。

## 八、安全与隐私声明

- ASR API Key、腾讯 SecretID/SecretKey 仍按既有设计保存在本机 `%APPDATA%\BBVoxi\config.json`；WebDAV 密码使用 Windows DPAPI 密文保存且不导出到配置备份/云端完整备份；失败原因写入性能统计/界面前经脱敏（含 API Key/SecretKey/signature 过滤）。
- 自动更新下载文件必须通过严格 SHA-256 校验后才进入安装；校验失败文件会被删除。
- 本版未新增遥测、联网上报或第三方数据收集；仅保留既有 ASR/更新/WebDAV/P2P 所需网络访问。

## 九、反馈渠道与版权许可

- 项目仓库与问题反馈：<https://github.com/HaiSeaman/BBVoxi>
- 许可证：GPL-3.0-or-later；第三方组件声明见 [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)。

## 十、本版本发布检查表

- [x] `Cargo.toml` / `Cargo.lock` 版本号更新为 `1.10.4`（自动更新版本基准）
- [x] 全部自动化测试 769 passed / 0 failed / 21 ignored
- [x] `cargo clippy --all-targets -- -D warnings` 零警告
- [x] `cargo test --release --no-run` 通过
- [x] `cargo build --release --locked` 成功并验证产物 `MZ` 头、大小与 SHA-256
- [x] `dist\BBVoxi.exe` 已打包（固定名称，无版本后缀）
- [x] README、版本历史、自动更新方案、AI 语音开发方案、插件/性能统计报告、第三方声明与版本简介/发布文案全部同步 1.10.4
- [x] README 新截图资产一并入库
- [x] `main`、Tag `1.10.4` 与 GitHub Release `1.10.4` 同步指向同一提交
- [x] 未运行 ignored/桌面/真实麦克风/真实 SendInput 测试
