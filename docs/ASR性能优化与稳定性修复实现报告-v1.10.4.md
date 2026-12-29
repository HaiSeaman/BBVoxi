# BBVoxi v1.10.4 ASR 性能优化与稳定性修复实现报告

> 日期：2026-12-29　|　目标分支：`main`　|　版本号：`1.10.4`　|　基线：`1.10.3`（提交 `1981084`）
> 范围：实时输入/会话收尾优化、SendInput 注入与文本差异优化、豆包/千问 ASR 延迟优化与连接复用、三家 ASR 稳定性修复、后台持久化、插件空输出与自动更新安全修复、README 主截图更新。

## 一、工作背景

v1.10.3 发布后，围绕真实使用体验陆续完成了 12 个提交（`1981084..dc1c51f`），分为四条主线：

1. **体验与稳定性（早期 6 个提交）**：插件空输出保留原文；自动更新强制 SHA-256；实时中间结果合并；历史/性能统计后台写盘与会话收尾异步化；WebSocket Close 帧回执竞态修复；后台持久化并发/失败测试。
2. **实时注入与基准（2 个提交）**：SendInput 批大小 64 定型与文本注入快速路径；16/32/64 批大小对比基准设施（ignored，不自动运行）。
3. **ASR 核心优化（3 个提交）**：豆包 50ms 分帧；千问 WebSocket 串行复用/TLS 配置复用/TCP_NODELAY；千问 Close 禁止复用与真实 `task-finished` 空闲计时。
4. **最终稳定性（1 个提交）**：程序退出/命令通道关闭按取消立即收尾；音频尾帧等待 400ms 修正 50ms 时序竞态。
5. **发布收尾**：版本升 1.10.4；README 主截图更新并纳入仓库；全部现行文档同步。

## 二、逐项实现

### 2.1 插件空文本保留原文（`4caa7b1`）

- `src/plugins/runtime.rs`：`text_transform` 返回空串/纯空白按 `ProtocolError` 失败处理；
- `src/plugins/manager.rs`：空/空白/非法结构统一回退 `KeepOriginal`，正常中文输出不受影响；新增单元测试；
- `src/session.rs`：新增空输出时保留原文并写入历史/交付的回归测试；
- `examples/plugin-template.rs`：补测试插件的 `empty`/`blank`/`bad_shape` 模式。

### 2.2 自动更新强制 SHA-256（`23cf828`）

- `src/update.rs`：
  - `parse_sha256` 仅接受 `sha256:` + 严格 64 位十六进制（大小写兼容，统一转小写）；
  - `verify_downloaded_file` 对缺失指纹、非 sha256 算法、长度/字符非法、指纹不一致全部报错并删除下载文件；
  - `download_and_install` 仅在校验通过后调用安装，避免错误分支直接安装；
  - `src/ui.rs` 下载线程改用 `download_and_install`；
  - 新增无网络单元测试覆盖指纹解析、缺失/过短/非 sha256/不一致与安装拦截。

### 2.3 中间结果合并与优先级（`56ab7a8`）

- `src/session.rs`：
  - 新增 `pending_live: Option<String>`、`queue_live_update`、`flush_pending_live`；
  - 实时与收尾等待循环改为 `tokio::select! { biased; ... }`，控制指令优先；
  - 收到 Partial 时只缓存最新全文，队列中识别消息处理完再同步屏幕一次；Final/会话结束强制立即交付；
  - Stop/Cancel/超时/异常前先 flush 已攒文本；收尾阶段复用同一合并逻辑，避免迟到结果直接打进切走后的窗口；
  - 新增队列合并、顺序不变、取消不吞等测试。

### 2.4 后台持久化与收尾异步化（`b2329b8`、`cf9aa30`）

- `src/history.rs`、`src/perf.rs`：
  - 新增/强化有界后台写盘线程（由后台通知唤醒），`record_queued` 仅更新内存并置 dirty，`flush_dirty` 写盘失败保留 dirty；
  - 写盘统一临时文件 + 原子替换；`clear`/`replace_all`/`replace_from_backup_json` 与后台写盘共用 `write_lock`，内存+磁盘失败回滚；
  - `src/session.rs`：`Shared` 启动后台写盘线程并在退出时通知收尾；识别完成后的历史/性能统计只入内存队列并通知写盘，不阻塞最终文字交付；
  - WebSocket Close 帧发送从交付关键路径移到后台 `spawn`（5 秒超时，失败只记日志）；
  - 新增 15 项测试：后台自动写盘（不主动 flush）、写盘失败重试、dirty 保留、并发记录/清空/恢复/多线程一致性与磁盘同步。

### 2.5 WebSocket Close 帧回执取消安全（`c237d8e`）

- `src/asr/mod.rs`：
  - `WsConn` 新增 `pending_close: Option<Message>`；
  - `recv()` 读到 `Message::Close` 先暂存，再 `flush_close_reply()`（仅 flush 已由 tungstenite 入队应答的 Close，回执发送不再做会被 `SendAfterClosing` 拒绝的重复 `send`）；
  - 若回执期间外层 `select!` 取消 `recv`，下次 `recv()` 补发回执并返回同一 Close 帧，不丢失帧、不重复回执；
  - 保留 5 秒 `SEND_TIMEOUT`、Stop/Cancel 优先响应、异常关闭码解析语义；
  - 新增本地真实 WebSocket 生命周期测试（正常/异常关闭、TCP 写缓冲阻塞下 `pending_live` 取消与 Stop/Cancel 响应）。

### 2.6 SendInput 批大小 64 与实时文本注入优化（`870215a`、`9bd0bea`）

- `src/injector.rs`：
  - `BATCH_UNITS = 64`（UTF-16 编码单元）；第一批含 11 个修饰键重置事件实际可装 59 单元，后续批 64 单元；`type_text_with_batch_units` 统一参数化分批，`backspace` 同样按单元口径第一批 59、后续 64；
  - 非法批大小（0 或 >65536）直接拒绝；部分成功/整批失败立即停止后续发送并准确汇报已提交数；
  - 保留 `SendInput + KEYEVENTF_UNICODE` 主通道与剪贴板兜底；代理对/Emoji/生僻字/换行/Tab 语义不变；
  - 新增 `#[cfg(test)]` `test_sink`（线程局部假接收端）与基准测试入口 `type_text_with_batch_for_bench`、`flush_batch_for_bench`；
  - 测试覆盖 16/32/64 边界（59/60/59+64/59+64+1 等）、三批拒绝/部分成功、Emoji/生僻字跨批顺序、焦点丢失停止、退格批上限与 `test_sink` 隔离。
- `src/typer.rs`：
  - `diff` 无 `\r` 快速路径（UTF-8 字节公共前缀 + 回退到字符边界）、`diff_ignoring_cr` 慢路径、`truncate_sent_by_units`、`self.sent` 缓冲复用；
  - 修复退格成功但补打失败时 `self.sent` 残留记账与旧 `common_prefix` 口径一致；
  - 新增 diff 与参考实现等价、共享 UTF-8 首字节多字节字符、`\r` 边界、截断代理对/合法 UTF-8、LiveTyper 成功/失败路径测试。
- `src/asr/mod.rs`：`Transcript::display_text` 双指针归并有序映射，去掉 `BTreeSet` 临时集合与重复拼接；保留 `final_text`/`partial_text` 缓存。
- `src/bench.rs`（新增，仅 `#[cfg(test)] mod bench;`）：性能基准套件（diff/transcript/live_typer/真实 SendInput/16-32-64 批大小对比、CPU/内存压力、长录音增长），真实桌面基准全部 `#[ignore]`；`src/main.rs` 测试专用分配计数器、`src/plugins/perf_probe.rs` 基准可见性调整不影响正式程序。

### 2.7 豆包 50ms 分帧（`dc2454c`）

- `src/audio.rs`：
  - `FRAME_SAMPLES = 1600`（100ms），新增 `DOUBAO_FRAME_SAMPLES = 800`（50ms）与 `frame_duration(frame_samples)`；
  - `audio::start` 接受 `frame_samples` 参数，`Feed` 按动态帧长出帧；队列容量按 16 秒样本量换算（豆包 320 帧、其他 160 帧，内存/时长持平）；
  - 50ms 帧顺序与尾帧补发测试；非法 0 帧长直接拒绝。
- `src/session.rs`：`capture_frame_samples(provider)` 豆包 800、千问/腾讯 1600；收尾补发按对应 `frame_pace`（豆包 50ms / 其他 100ms）。
- `src/asr/doubao.rs`：仍每帧一条 `input_audio_buffer.append`；事件 JSON 改为直接格式化（字段为安全 ASCII：常量类型、UUID、Base64），省去 `serde_json::Value` 中间树和二次序列化；新增 800 采样 = 1 条 append 且 PCM 字节精确一致测试。

### 2.8 千问 WebSocket 串行复用与 TLS 配置复用（`aa0f29d`、`e4918e9`）

- 官方协议依据：阿里云百炼《语音识别最佳实践》《Qwen-Audio-ASR-Streaming/Message 客户端事件》—— `task-finished` 后可用新 `task_id` 在同一 WebSocket 串行发起新任务，同一连接不并行；任务结束约 60 秒无新任务自动断开；失败/网络异常后应废弃旧连接重建。
- `src/asr/mod.rs`：
  - `ReusableQwenConn` 只在 `session::worker` 本地保存单槽位（无全局连接池、无新增后台线程/常驻清理任务）；
  - 会话正常结束（`task-finished`、无错误、非断链/取消）时 `into_reusable_qwen()` 进入复用槽位；复用前校验服务商为千问、`base_url/api_key/model` 一致、空闲 <45 秒、无 `peer_closed`/`pending_close`、reader 存活、通道未关闭、队列干净；`connect_reusing()` 在原连接上重建全新 `Backend::Qwen` 与 `Transcript::default()`、发送新 `run-task` 并等待 `task-started`；复用失败自动丢弃旧连接并回退新建；
  - `WsConn` 新增 `peer_closed: bool`：`recv()` 收到 Close 立即置位，`prepare_for_reuse`/队列清理遇 Close 同样置位，`is_usable_at` 校验，保证关闭连接绝不进入复用槽；
  - `Qwen::parse` 在真正解析到 `task-finished`（`Parsed::Finished`）时记录 `finished_at: Option<Instant>`；Close 帧由 `parse_close` 提前返回不记录；`into_reusable_qwen_at` 以此作为 `idle_since`，超过 45 秒（`>=`）直接返回 `QwenReuse::Close` 丢弃；复用到期判定使用单调 `Instant`，不依赖系统日历时间；
  - `shared_tls_client_config()`：`OnceLock<Arc<rustls::ClientConfig>>` 共享根证书/加密配置，`connect_async_tls_with_config(..., disable_nagle=true, Connector::Rustls(config))`，减少每连接重建配置并启用 rustls 会话票据缓存和 `TCP_NODELAY`；仅复用客户端配置/票据缓存，不复用 TCP/TLS/WebSocket 连接本身；
  - `Cargo.toml` 增加直接依赖 `webpki-roots = "0.26"`（与 `tokio-tungstenite` 已用版本一致，无新增第三方版本）；
  - 新增测试：TLS 配置 `Arc::ptr_eq` 复用、本地 Mock WebSocket 单连接双轮新 `task_id`/状态隔离、45 秒过期丢弃、Close 后 `peer_closed` 与禁止复用、正常/异常 Close 不记录 `task-finished` 时间。

### 2.9 程序退出取消与尾帧等待修复（`dc1c51f`）

- `src/session.rs`：
  - 实时循环、尾帧等待、最终等待中 `rx.recv()` 返回 `None`（命令通道关闭=程序退出/worker 停止）时置 `cancelled = true` 并立即退出等待，不再进入正常收尾、收干音频、等最终结果或交付文字；
  - `drain_pending_commands` 将 `TryRecvError::Disconnected` 视为取消/退出；
  - 插件处理期间命令通道关闭返回 `Cancelled`（取消插件并丢弃原文），不再回退原文继续交付；
  - 尾帧等待上限 300ms → 400ms（采集线程最多 50ms 轮询 + `TAIL_WAIT_BEFORE_DROP` 300ms + 50ms 余量），避免设备无回调时会话提前丢弃接收端导致 `Feed::drop` 补发的尾帧丢失；
  - 新增 `closed_command_channel_is_treated_as_shutdown_cancel` 测试。

## 三、验证结果

- `cargo test --all-targets` / `cargo test --locked`：**769 passed / 0 failed / 21 ignored**（v1.10.3 704/14，净增 65 项通过；ignored 新增桌面基准/手动探针）
- `cargo clippy --all-targets -- -D warnings`：零警告
- `cargo test --release --no-run`：通过
- `cargo build --release --locked`：成功；产物 `dist\BBVoxi.exe`
- 未运行任何 ignored 真实桌面/真实麦克风/联网探针；ASR 与连接复用测试均为本地 Mock/纯逻辑。
- `cargo fmt --check`：仓库仍有历史遗留格式差异（未在本次发布中全仓格式化）；本版新增/修改源码保持 rustfmt 风格。

## 四、兼容与边界

- 配置版本 3、`perf.json` 版本 4、`history.json` 格式不变；AI 翻译插件 1.0.1 与插件协议 `api_version = 1`、`plugins/bbvoxi-ai-translator/` 未改。
- 豆包 50ms / 千问腾讯 100ms；三家 ASR 认证与请求参数未改；SendInput 主通道与剪贴板兜底未改。
- 直接依赖 23 → 24（仅增 `webpki-roots 0.26`）。
- 本版未做真实桌面/麦克风/真实 SendInput 人工验收，也未实测真实 ASR 延迟收益，不编造性能数字。
