# BBVoxi v1.8.0 发布说明

> 日期：2026-12-23　|　状态：✅ Stable　|　配置版本：3（旧配置无需手动迁移，原有凭据保留）
> 主题：**XIME 官方 P2P 设备互联 + 双向纯文本剪贴板同步 + 许可证调整为 GPL-3.0-or-later + 最低 Rust 1.92**

## 一、包信息

| 项目 | 内容 |
|---|---|
| 文件名 | `dist\BBVoxi-1.8.0.exe` |
| 大小 | 10,193,408 字节 |
| SHA-256 | `c924499e9e8732ddc7f9fccfbf45e9900b7390b6dc416d00c9a2a16569516bb4` |
| 版本号 | `Cargo.toml` / `Cargo.lock` = `1.8.0`；界面右下角显示 `v1.8.0` |
| 构建时间 | 2026-12-23（`cargo build --release --locked`，Rust 1.97.1，目标 `x86_64-pc-windows-msvc`） |
| 运行平台 | Windows 10 1809+ / Windows 11（x86_64） |
| 直接依赖 | 21 个（新增 `xime-p2p`，由 20 增至 21；`Cargo.lock` 新增 57 个包） |
| 项目许可证 | GPL-3.0-or-later（见 `LICENSE`；第三方声明见 `THIRD_PARTY_NOTICES.md`） |
| 最低 Rust（源码构建） | **1.92**（完整 Windows 依赖树声明核算；BBVoxi 自身仍为 Edition 2021） |

## 二、一句话定位

在保持原有语音输入、悬浮条、快捷键、托盘和配置不变的前提下，让 Windows BBVoxi 与 Android 原版 XIME 通过官方 `libximep2p` 协议在局域网内配对、加密连接，并双向同步纯文本剪贴板。

## 三、系统要求

- 运行：Windows 10 1809+ / Windows 11（x86_64）；手机端为当前主分支版本的 Android 原版 XIME（协议库兼容 `libximep2p` 提交 `db9dbc8f8d5b77d53d746524bf30cb0a8c05317b`）。
- 设备互联：电脑与手机在同一局域网（建议同一 Wi‑Fi，无 AP 隔离 / 访客网络隔离）；Windows 防火墙允许 BBVoxi 专用网络通信（TCP 47821、UDP 47822、TCP 47823、UDP 47824；端口占用时库会自动顺延）。不依赖云服务器、不修改 Android、不需要第二个常驻 Windows 程序。
- 源码构建：Rust 1.92+（MSVC 工具链）、Windows SDK 的 `rc.exe`（可选，用于内嵌图标）。

## 四、安装与首次运行

1. 退出正在运行的旧版 BBVoxi（托盘右键退出）。
2. 用 `BBVoxi-1.8.0.exe` 替换旧 exe 或直接运行新文件；首次运行弹出设置窗并在托盘常驻。
3. 原有配置、历史、统计继续沿用；新增总开关默认关闭，未开启不会启动 P2P 监听。
4. 原有千问 / 豆包 / 腾讯云配置与实时语音识别流程不变。

## 五、支持的 ASR 服务商

本版**未修改**语音识别协议与配置字段，继续支持：

- **千问（阿里云百炼）**：默认流式 `qwen-audio-3.1-asr-flash-streaming`，可选 `message` 模型与自定义模型；`wss://` 加密地址；实时输入、上下文提示词、拾音模式等原有能力保留。
- **豆包（火山引擎）**：新版实时 JSON 事件接口，`seed-asr-realtime-2.0`，延迟档位 low / medium / high 等原有能力保留。
- **腾讯云**：实时 WebSocket `Hy-ASR`，AppID + SecretID + SecretKey，单次上限 5 分钟等原有能力保留。

## 六、本版主要变化

### 新增：设备互联（XIME 手机）

- 设置界面新增独立「设备互联」页签（第 4 个页签）。
- **总开关默认关闭**：点「保存」后才启动 P2P 节点与剪贴板监听；关闭后停止监听、断开连接并释放后台线程；没有已配对设备时不启动 Node / 监听。
- **双方向六位动态码配对**：
  - 电脑生成配对码（60 秒有效，显示实时倒计时，可重新生成 / 取消），手机 XIME 输入完成配对；
  - 手机 XIME 显示配对码，电脑输入后调用官方 `join()` 自动发现并配对（取消后最多约 2 秒收尾，重试无需重启）。
- **本机信息与设备列表**：设备名、32 位设备 ID、同步状态、监听状态；已配对设备显示名称、缩短 ID、在线 / 附近未直连 / 离线、最近在线相对时间、最近地址；支持二次确认解除配对。
- **状态真实反馈**：未启用、正在启动…、正在停止…、设备未配对、等待设备连接、已连接、正在同步…、连接中断等待重连…、启动失败、网络不可用（节点启动 I/O 错误）、配对失败；不显示虚假成功。
- **身份与设备表本地持久化**：`%APPDATA%\BBVoxi\p2p\identity.bin`（官方 `load_or_create_identity` 生成/读取）与 `peers.json`（原子写盘；损坏不覆盖、不静默清空）；不写入设置 JSON，不随配置备份导出，不写日志。

### 新增：双向纯文本剪贴板同步

- **Windows → Android**：隐藏 `HWND_MESSAGE` 窗口 + `AddClipboardFormatListener` 监听 `WM_CLIPBOARDUPDATE`；读取 `CF_UNICODETEXT`，用官方 `Profile::from_text` 构造条目并提交 `Node::set_clipboard`；无连接时由官方 Node 缓存并在连上后补发。
- **Android → Windows**：消费 `Event::Clipboard(profile)`，校验纯文本类型、无附件、非空、非本机来源、Hash 与官方算法一致及官方帧大小上限；与当前剪贴板相同不重复写，不同才调用原有 `clipboard::write_text` 写入。
- **回声与循环保护**：官方 Hash + 剪贴板序号 + 短时来源标记 + 本地 300ms 防抖 + 远端连续 Hash 2 秒去重；自己写回触发的通知不再发给手机；短窗口后再次复制相同文本仍照常同步。
- **仅纯文本**：不支持图片、文件与剪贴板历史；带附件条目被忽略。
- **语音结果联动**：原有「结果总留一份到剪贴板」默认行为不变，千问 / 豆包 / 腾讯的识别结果写入系统剪贴板后会被监听并同步到手机；原配置关闭时不会被擅自开启。

### 改进与修复

- **真实回环自测覆盖**：新增官方 `DisplaySession` + `join_at` 回环配对测试、官方 `Node` 回环 Noise IK 握手 / 断开 / 重连测试（无界面、不碰真实剪贴板），验证设备表落盘、Node 自动启动、解除配对后停止监听、状态快照在线 / 中断 / 恢复。
- **退出收尾**：托盘退出、更新后退出前显式关闭 P2P 服务；取消的配对线程进入回收列表，退出时有限等待，设备表代理拦截取消后迟到写入。
- **配置兼容**：老配置无 `clipboard_sync` 字段自动默认关闭，千问 / 豆包 / 腾讯凭据零丢失（新增往返测试）。
- **代码质量**：按声明的最低 Rust 1.92 更新 `is_none_or` 两处旧写法；`ClipboardSyncConfig` 改为派生 `Default`；测试模块归位；`cargo clippy --all-targets -- -D warnings` 零警告。
- **许可证合规**：
  - `LICENSE` 使用 GNU 官方 `gpl-3.0.txt` 原文（35,149 字节，SHA-256 `3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986`）；
  - `Cargo.toml` `license = "GPL-3.0-or-later"`；
  - 新增 `THIRD_PARTY_NOTICES.md`，记录 libximep2p 完整提交 `db9dbc8f8d5b77d53d746524bf30cb0a8c05317b`、上游、版权、参考项目、完整直接依赖许可，以及 `epaint_default_fonts` 内嵌字体许可原文（`THIRD_PARTY_LICENSES/epaint_default_fonts/`）；
  - 项目计时字体 `assets/fonts/OFL.txt` 完整保留；README 原 MIT 声明全部更新。
- **仅格式归一（无逻辑改动）**：`src/asr/doubao.rs`、`src/overlay.rs`、`src/session.rs`、`src/typer.rs` 及 `src/ui.rs` 两处旧换行由 rustfmt 按当前工具链自动统一，以便 `cargo fmt --all -- --check` 通过。

## 七、技术亮点

- **协议完全复用官方库**：`xime-p2p` 固定到 Android 当前提交 `db9dbc8f8d5b77d53d746524bf30cb0a8c05317b`（未追 `main`、未改上游）。只实现 Windows 宿主存储（`PeerBook`）、线程与界面集成。
- **发现与存储变更兼容**：`ca07a02` → `db9dbc8` 的设备表外包与配对独立 UDP 端口（47824，兼容旧 47822 广播）均已按新库实现；`NodeConfig` 监听/发现/顺延端口交由官方处理。
- **线程模型**：`Node` 自带 Tokio 运行时由 std 协调线程独占；剪贴板监听独立线程（消息等待零轮询）；配对等待独立线程；UI 只发命令读快照。关闭时协调线程阻塞等命令，不空转。
- **严格循环保护**：`EchoGuard` 纯逻辑有单测（自写回声抑制、重复复制仍发送、300ms 防抖、A→B→A 不被误去重、远端连续重复去重）。
- **有限生命周期**：显示端配对 `StopHandle` 立即打断；输入端官方 `join` 无取消参数，采用 2 秒分片 + `GatedPeerBook` 阻止取消后落盘；退出前有限等待已在取消的线程。

## 八、模块清单

- 新增 `src/clipboard_sync/`：`mod.rs`、`state.rs`、`devices.rs`、`events.rs`、`watcher.rs`、`pairing.rs`、`service.rs`。
- 修改：`Cargo.toml`、`Cargo.lock`、`src/config.rs`、`src/clipboard.rs`、`src/main.rs`、`src/ui.rs`、`README.md`、`.gitignore`、`LICENSE`、`.github/workflows/release-windows.yml`。
- 新增第三方声明与许可原文：`THIRD_PARTY_NOTICES.md`、`THIRD_PARTY_LICENSES/epaint_default_fonts/{Hack-Regular.txt,OFL.txt,UFL.txt,emoji-icon-font-mit-license.txt}`。
- 仅 rustfmt 格式归一：`src/asr/doubao.rs`、`src/overlay.rs`、`src/session.rs`、`src/typer.rs`。

## 九、路径与产物

| 内容 | 位置 |
|---|---|
| 发布 EXE | `dist\BBVoxi-1.8.0.exe`（10,193,408 字节，SHA-256 见上表） |
| 构建产物 | `target\release\bbvoxi.exe`（与发布包指纹一致） |
| 配置 / 统计 / 历史 / 日志 | `%APPDATA%\BBVoxi\`（原位置不变） |
| 设备身份 / 配对表 | `%APPDATA%\BBVoxi\p2p\identity.bin`、`peers.json`（不进设置 JSON 与备份） |
| 许可证 / 第三方声明 | `LICENSE`、`THIRD_PARTY_NOTICES.md`、`THIRD_PARTY_LICENSES/`、`assets/fonts/OFL.txt` |

## 十、测试矩阵

| 项目 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过 |
| `cargo check --locked` | 通过 |
| `cargo test --locked` | **435 通过 / 0 失败 / 8 ignored** |
| `cargo clippy --all-targets --locked -- -D warnings` | **零警告** |
| `cargo build --release --locked` | 成功（Rust 1.97.1，x86_64-pc-windows-msvc） |
| 新增 `clipboard_sync` 模块测试 | 28 项，含官方 `join_at` 回环配对、设备表落盘、Node 自动启动、解除配对、官方 Node 回环握手与断线重连 |
| 真实 Android 手机验收 | **未执行**（需主人按实现报告第十一节步骤实测） |
| 真实系统剪贴板 / GUI / 在线 ASR | **未执行**（遵守不开 GUI、不污染剪贴板、不用真实密钥的规则） |
| 8 条既有 ignored 手动测试 | 未运行（真实麦克风 / 真实剪贴板 / 浏览器 / 联网更新 / 真实桌面毛玻璃） |

## 十一、已知问题与限制

- 未连接真实 Android XIME 手机；不能声称真机双端通信已验收通过。手机版本需兼容 `libximep2p` 提交 `db9dbc8…`；更老版本可能不兼容。
- 取消输入端配对等待后，官方 `join` 线程最多约 2 秒收尾；退出时对已取消线程最多等约 4 秒，超时分离并记日志（迟到写入已被代理拦截）。
- 「网络不可用」只在节点启动遇系统 I/O 错误时显示；运行中断网走「连接中断，等待重连…」。
- 身份文件权限依赖 `%APPDATA%` 默认用户 ACL，未额外收紧。
- 本机未用 Rust 1.92.0 实际编译（rustup 下载卡住已清理）；自动测试使用 Rust 1.97.1，最低版本按依赖元数据核算为 1.92，CI 工作流工具链固定 `1.92.0`（尚未远程触发）。
- 自动更新流程与 `src/update.rs` 本版无改动；旧版「检查更新」可识别 1.8.0（`Cargo.toml` 版本已提升）。
- 没有做真机 UI、多屏、托盘、自动更新 GUI 人工验收；原有 435 项自动回归通过。

## 十二、升级指南（1.7.2 → 1.8.0）

1. 托盘右键退出旧版，运行 `BBVoxi-1.8.0.exe`（可替换旧文件）。
2. 配置仍为版本 3，`%APPDATA%\BBVoxi\config.json` 原有字段与凭据自动沿用；备份导入亦兼容旧文件。
3. 默认总开关关闭，原有语音输入、悬浮条、快捷键、提示音、历史与统计行为不变。
4. 在「设备互联」页开启并保存后，按 [实现报告第十一节](./设备互联与双向剪贴板实现报告-v1.8.0.md#真机验证步骤需主人操作) 在手机与电脑间实测配对与同步。
5. 如使用旧版 XIME 手机端，请先升级到兼容 `db9dbc8…` 的版本。
6. 源码构建者需 Rust 1.92+；许可证由 MIT 调整为 GPL-3.0-or-later，派生分发请遵守 GPL 并保留 `LICENSE`、`THIRD_PARTY_NOTICES.md`、字体许可原文。

## 十三、安全与隐私声明

- 设备配对与剪贴板同步只在局域网内使用官方 `libximep2p` 协议（SPAKE2 配对确认、Noise IK 加密会话），无云服务器、无第三方同步服务、无遥测。
- 日志仅记录启停、配对结果、连接状态、同步方向和失败原因；**不记录剪贴板正文、配对码、设备私钥、千问 / 豆包 / 腾讯 API Key**。
- 身份私钥存于 `%APPDATA%\BBVoxi\p2p\identity.bin`，配对表 `peers.json` 为公开身份与连接信息；两者不进入设置 JSON / 备份，不随仓库提交。
- 剪贴板监听与远端写入只在「启用设备互联」且存在已配对设备、节点运行时工作；关闭总开关即取消配对、停止监听并释放 Node。

## 十四、反馈渠道

- 仓库 Issues：<https://github.com/HaiSeaman/BBVoxi/issues>（请勿贴含 API Key、配对码、剪贴板正文的日志或截图）。
- 排查日志：`%APPDATA%\BBVoxi\logs\bbvoxi.log`（滚动日志，最多保留 2 份旧日志）。

## 十五、版权与许可

- BBVoxi 项目代码：GNU General Public License v3.0 or later（GPL-3.0-or-later），Copyright (C) 2026 HaiSeaman，见 `LICENSE`（GNU 官方全文）。
- 第三方协议库 `libximep2p`（`xime-p2p` / `xime-sync-domain`）：Copyright © ximeiorg，GPL-3.0-or-later；固定提交 `db9dbc8f8d5b77d53d746524bf30cb0a8c05317b`，上游 <https://github.com/ximeiorg/libximep2p>，未修改源码。
- 其他第三方组件（egui/eframe MIT OR Apache-2.0、egui 默认内嵌字体、Rust 依赖）见 `THIRD_PARTY_NOTICES.md`。
- 内置计时字体子集（M PLUS Rounded 1c ExtraBold，SIL OFL 1.1）：见 `assets/fonts/OFL.txt`。

## 十六、附：本版本发布检查表

- [x] `Cargo.toml` / `Cargo.lock` 版本为 `1.8.0`，`Cargo.lock` 原有包版本未变化
- [x] `cargo fmt --all -- --check` 通过
- [x] `cargo check --locked` 通过
- [x] `cargo test --locked` 435 通过 / 0 失败 / 8 ignored
- [x] `cargo clippy --all-targets --locked -- -D warnings` 零警告
- [x] `cargo build --release --locked` 成功
- [x] `dist\BBVoxi-1.8.0.exe` 已生成并核对 SHA-256
- [x] `LICENSE` 为 GNU 官方 GPL-3.0 原文且 SHA-256 核对一致
- [x] `THIRD_PARTY_NOTICES.md` 与字体许可原文已入库
- [x] 旧配置兼容、旧凭据不丢
- [ ] Android 真机配对 + 真实剪贴板双向同步验收（需主人手动完成）
