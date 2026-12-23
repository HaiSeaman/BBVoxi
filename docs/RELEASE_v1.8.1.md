# BBVoxi v1.8.1 发布说明

> 日期：2026-12-23　|　状态：✅ Stable　|　配置版本：3（旧配置自动兼容，原有凭据保留）
> 主题：**设备互联新增 WebDAV 云端剪贴板双向同步（文字 + 图片）、1~600 秒拉取间隔、上下限同行对称 UI、P2P/WebDAV 共享回声防循环**

## 一、包信息

| 项目 | 内容 |
|---|---|
| 文件名 | `dist\BBVoxi-1.8.1.exe` |
| 大小 | 10,820,608 字节 |
| SHA-256 | `4A6CDA6893CE3252135AF0E86C1FAD05C335E9AB95A33923F5DDE54ACEA0A1D4` |
| 版本号 | `Cargo.toml` / `Cargo.lock` = `1.8.1`；界面右下角显示 `v1.8.1` |
| 构建时间 | 2026-12-23（`cargo build --release --locked`，Rust 1.97.1，目标 `x86_64-pc-windows-msvc`） |
| 运行平台 | Windows 10 1809+ / Windows 11（x86_64） |
| 直接依赖 | 21 → **22 个**（新增 `image 0.25.10`，启用 png/jpeg/gif/webp/bmp 解码）；`Cargo.lock` 295 → **298 包**（新增 `color_quant`、`gif`、`image-webp`） |
| 项目许可证 | GPL-3.0-or-later（见 `LICENSE`；第三方声明见 `THIRD_PARTY_NOTICES.md`） |
| 最低 Rust（源码构建） | **1.92**（BBVoxi 仍 Edition 2021） |

## 二、一句话定位

保持原有语音输入与局域网 P2P 同步不变，在「设备互联」页新增一套独立、默认关闭的 XIME 兼容 WebDAV 云端剪贴板同步（文字 + 图片、可配置拉取间隔、共享回声防循环），并重排图片上限/拉取间隔为同行对称控件。

## 三、系统与兼容要求

- 运行：Windows 10 1809+ / Windows 11（x86_64）。
- 手机端：Android 原版 XIME + 官方 `webdav-clipboard-sync` 插件 **1.1.0**（支持文字与图片附件；1.0.0 仅文字）；远程目录与账号密码与 BBVoxi 填写一致。
- 局域网 P2P 仍使用官方 `libximep2p` 固定提交 `db9dbc8f8d5b77d53d746524bf30cb0a8c05317b`，未修改。
- WebDAV 服务器需支持 Basic Auth、GET/PUT（部分服务器需 MKCOL）；HTTPS 推荐，客户端始终正常校验证书。

## 四、安装与首次运行

1. 托盘右键退出旧版 BBVoxi。
2. 用 `BBVoxi-1.8.1.exe` 替换旧 exe 或直接运行新文件；设置窗右下角应显示 `v1.8.1`。
3. 配置版本仍为 3，原有千问/豆包/腾讯凭据、快捷键、悬浮条、历史、统计、P2P 配对全部保留；新增 `webdav` 配置默认关闭。
4. WebDAV 默认关闭；启用前不会监听/上传任何剪贴板内容。

## 五、本版主要变化

### 新增：WebDAV 云端剪贴板同步（文字 + 图片）

- **位置**：「设备互联」页 → P2P 卡片下方独立卡片「WebDAV 云端同步（不同网络）」。与 P2P 各自独立开关：可仅 P2P、仅 WebDAV、或同时启用。
- **协议兼容 XIME 官方插件 `webdav-clipboard-sync` 1.1.0**（独立 Rust 实现，未复制 GPL 插件源码）：
  - 当前文件 `{davUrl}/{remotePath}/clipboard/current.json`，附件 `{davUrl}/{remotePath}/clipboard/blobs/<data_name>`；
  - Profile JSON（snake_case）：`type`（text/image）、`hash`、`text`、`has_data`、`data_name`、`size`、`source`；
  - 文本 hash = SHA-256(UTF-8 文本) 小写 hex；图片 hash = SHA-256(原图字节) 小写 hex，`data_name=<hash>.<ext>`，`text=""`、`has_data=true`；
  - Basic Auth（用户名/密码去 CR/LF；用户名空不发认证头）；
  - 上传图片**先 PUT blob 成功后 PUT JSON**；目录不存在（409/404，及实测 Go x/net/webdav 风格的 403）逐级 MKCOL 后重试；
  - 拉取带 `If-None-Match`（ETag 缓存），304/404 视为无变更；附件下载失败清 ETag 下轮重试；兼容旧版纯文本 `current.json`；
  - 测试连接用 PROPFIND（Depth: 0），明确区分成功 / 认证失败（401/403）/ 网络错误 / 服务器不支持 WebDAV（405/501）/ 限流（503）/ 其他错误。
- **文字双向同步**：Windows 复制自动上传；自动模式按「拉取间隔（秒）」定时拉取并写入 Windows 剪贴板；手动模式仅「立即同步」执行；文本上限 2 MB；空白文本忽略；失败进入 10 分钟待补传队列按退避重试。
- **图片双向同步**：
  - 读取：剪贴板 `PNG` 优先取原始字节，其次 `CF_DIBV5` / `CF_DIB` 解析为 RGBA 后无损编码 PNG；额外支持资源管理器里复制的**单个图片文件**（`CF_HDROP`，png/jpg/jpeg/gif/webp/bmp，读取原文件字节并保留 JPG 等原格式与扩展名）；
  - 上传大小/尺寸限制：最长边 4096 像素、单张大小上限 1~20 MB（默认 5 MB，与 XIME 插件设置一致）；
  - 下载：校验 `data_name` 白名单、声明大小与字节 SHA-256；不一致丢弃不写剪贴板；超限跳过并提示；附件缺失/失败清 ETag 重试；
  - 写回 Windows 剪贴板：支持 PNG/JPEG/GIF/WebP/BMP 解码，同时写入注册格式 `PNG` 与 32bpp `CF_DIB`（PNG 源图保留原字节，其它格式无损转 PNG）；超过 4096 像素或 HEIC/AVIF 不支持会明确提示。
- **回声与循环防护**：
  - 引擎自身写回记录 `self_written`（2 秒窗口）+ `last_remote_hash`；上传成功记 `note_uploaded`，自身内容不会被下一轮拉取回写；
  - 远端非 PNG（如 JPEG）写回 Windows 会转成 PNG，额外登记转换后的剪贴板实际 hash 为自写回声，避免监听线程当成新图片再上传；
  - 与 P2P 共用 `clipboard_sync/shared_echo.rs`：任一引擎写回后，另一渠道 3 秒窗口内不重复上行；连续同步不产生无限循环或同步风暴。
- **网络健壮性**：连接超时 10 秒、请求超时 30 秒、重定向最多 3 次；响应体读取上限（JSON 8 MB、附件按图片上限）；503/429 退避 60 秒起最长 10 分钟，其它失败 5 秒起最长 60 秒；有 pending 上传时暂缓拉取避免远端旧内容覆盖本地新内容。
- **安全**：
  - 密码用 Windows DPAPI（`CryptProtectData`/`CryptUnprotectData`，当前用户）加密为 Base64 密文保存在 `config.json.password_enc`；内存明文 `password` 不序列化；`Debug` 脱敏；加密失败阻止保存；
  - 日志/快照/错误提示不包含密码与认证头；URL 校验拒绝内嵌账号密码与 `?`/`#`；
  - 配置备份不导出 WebDAV 密码（明文与密文都清空），导入后清空需重新填写；
  - HTTPS 用 `ureq + rustls` 正常校验证书，无关闭校验选项；`http://` 地址界面给出明文风险警告。
- **拉取间隔与状态**：
  - 新增 `WebdavConfig.pull_interval_seconds`（默认 30、范围 1~600，与 XIME 插件 `pull_interval_seconds` 同名同范围；加载/保存/导入均夹紧，老配置缺省补 30）；
  - 保存新间隔后立即按新间隔调度，保留已缓存的 ETag/回声状态/待补传队列；
  - 状态区显示：连接状态、最近同步时间、最近同步结果、最近同步内容类型、上传失败/下载失败提示、测试连接结果。
- **实测兼容修复**：
  - Go `x/net/webdav` 风格服务器在父目录不存在时对 PUT 返回 403（不是 404/409）：客户端对 403/404/409 均先 MKCOL 再重试 PUT，并细分 401/403 文案；
  - 安卓官方插件在 `clipboard/blobs` 目录缺失时 PUT 收到 403 会放弃且不 MKCOL：客户端连上后主动逐级 MKCOL 创建 `clipboard` 与 `blobs`（每次启动/改配置一次，失败不阻塞文字同步）。

### 界面：图片上限 + 拉取间隔合并为一行对称控件

- 在「设备互联 → WebDAV 云端同步」中，将原来的两行合并为同一行：**左边「图片上限」下拉框，右边「拉取间隔」数字输入框**。
- 新增 `two_column_form_row` / `form_column` / `number_field`：两列等宽、中间 16px 间距，沿用 56px 标签列与卡片网格；数值输入框使用与输入框/下拉框一致的底色、描边、圆角与文字色，撑满整列宽度并左对齐（可点击输入、左右拖动微调，范围 1~600，单位「秒」）。
- 无窗口布局实测：580 窗口两个控件均 `183×31px`（x=99 与 x=362，右边缘 545）；520 窗口均 `153×31px`（x=99 与 x=332）；均不撑宽面板。
- 两段说明合并为一行紧凑提示：「图片上限 1~20 MB（默认 5 MB，超限不上传/不接收）；拉取间隔 1~600 秒（默认 30 秒，越小越及时，过小易触发 503 限流）」，悬停拉取间隔框显示更完整的坚果云限流提醒。

### 其它修复与调整

- 保留原有 P2P 逻辑与 `xime-p2p` 依赖不变，仅在 `clipboard_sync/service.rs` 接入共享回声登记/查询（P2P 写回后登记，上行前查回声跳过）。
- 千问/豆包/腾讯 ASR、音频、悬浮条、快捷键、托盘、自动更新、配置导入导出逻辑未改变。
- 工具链兼容小修（无功能变化）：`src/autostart.rs`、`src/asr/qwen.rs`、`src/sound.rs` 的 `chunks_exact(2)` 改 `as_chunks::<2>()`；`src/stats.rs` 保留 MSRV 1.92 兼容的 `fetch_update` 并加 `#[allow(deprecated)]`。
- 配置/导入导出：`WebdavConfig` 参与 `trim_text_fields` / `normalize`（去空白、图片上限 1~20、拉取间隔 1~600），配置备份包含 WebDAV 常规设置但不含密码。

## 六、模块与文件清单

- 新增 `src/webdav/`：`mod.rs`、`protocol.rs`、`client.rs`、`secret.rs`、`image_clipboard.rs`、`watcher.rs`、`sync_logic.rs`、`state.rs`、`service.rs`、`mock_server.rs`（仅测试模拟服务器）、`tests.rs`（自动化测试）。
- 新增 `src/clipboard_sync/shared_echo.rs`（P2P/WebDAV 共享回声表）。
- 修改：`Cargo.toml`（1.8.1、`image 0.25.10`、`Win32_Security_Cryptography` feature、描述）、`Cargo.lock`、`src/main.rs`（创建/关闭 WebdavService）、`src/config.rs`（WebdavConfig/DPAPI/夹紧/脱敏）、`src/backup.rs`（不导出 WebDAV 密码）、`src/ui.rs`（WebDAV 卡片/对称双列控件/测试）、`src/clipboard_sync/mod.rs`、`src/clipboard_sync/service.rs`、`src/stats.rs`、`src/autostart.rs`、`src/asr/qwen.rs`、`src/sound.rs`。
- 文档：新增本文件、`v1.8.1-版本简介.md`、`WebDAV云端剪贴板同步功能实现报告-v1.8.1.md`、`GITHUB发布文案-v1.8.1.md`、`GITHUB_RELEASE_v1.8.1_EN.md`；更新 `README.md`、`THIRD_PARTY_NOTICES.md`、`版本历史.md`、`自动更新方案.md`、`AI语音模型功能开关模块开发方案.md`。

## 七、测试矩阵

| 项目 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过 |
| `cargo check --locked` | 通过 |
| `cargo test --locked` | **496 通过 / 0 失败 / 10 ignored** |
| `cargo clippy --all-targets --locked -- -D warnings` | 零警告 |
| `cargo build --release --locked` | 成功；`dist\BBVoxi-1.8.1.exe` 已生成并核对 SHA-256 |
| WebDAV 新增测试（约 56 项） | 协议/URL/MKCOL/Basic Auth/JSON/旧纯文本/ETag/无 ETag；DIB/PNG/JPEG/HDROP 解析；DPAPI 加密/解密/损坏密文；模拟 WebDAV 服务器上的文本/图片双向、403/404/409 MKCOL、503/500 退避恢复、手动模式、禁用释放、主动建 blobs 目录、拉取间隔节奏、共享回声、发布后状态不泄露密码 |
| 真实剪贴板/真实服务器组件联调 | 位图（CF_DIB/DIBV5）读取、PNG+CF_DIB 写入、桌面 JPG 文件（CF_HDROP）读取、对用户局域网 WebDAV 的建目录/图片 push→pull 字节一致已验证（探针已清理）；Android 真机图片互通未由本机自动验收 |
| 10 条 ignored 手动测试 | 未运行（原有 8 条真实联网/剪贴板/桌面毛玻璃等 + 新增 2 条真实剪贴板图片探针） |

## 八、已知问题与限制

- 安卓 XIME 插件需为 1.1.0（仅 1.0.0 时只同步文字）；手机复制图片需复制图片内容而非文件管理器里的文件；XIME 键盘拉取有最小间隔节流（默认 30 秒）。
- HEIC/AVIF 暂不支持写回 Windows 剪贴板；复制多个文件或非图片文件不参与同步。
- 未在真实 Android 手机上完成 v1.8.1 图片双向最终人工验收；文字双向同步已由用户在真机确认。
- 未做 GUI 窗口人工验收；布局与行为靠无窗口布局探针和自动测试保障。
- WebDAV 密码 DPAPI 密文绑定当前 Windows 用户，换机/换账户/配置备份导入后需重新填写密码。

## 九、升级指南（1.8.0 → 1.8.1）

1. 托盘右键退出旧版 BBVoxi，运行 `BBVoxi-1.8.1.exe`（可替换旧文件）。
2. 配置版本 3 原样沿用；原有 P2P、API Key、快捷键、悬浮条、历史、统计不变。
3. 需要使用云端同步时，打开「设备互联」页 → WebDAV 卡片填写与手机 XIME 插件相同的地址/账号/密码/远程目录 → 保存；按需调整「图片上限」「拉取间隔（秒）」并点「保存配置」。
4. 手机端安装并启用 `webdav-clipboard-sync` 1.1.0；先用「测试连接」确认成功，再分别测试文字与图片双向复制。
5. 从配置备份导入后，按安全设计 WebDAV 密码会被清空，需要重新填写。

## 十、版权与许可

- BBVoxi 项目代码：GPL-3.0-or-later，Copyright (C) 2026 HaiSeaman，见 `LICENSE`。
- 第三方协议库 `libximep2p`（`xime-p2p` / `xime-sync-domain`）：Copyright © ximeiorg，GPL-3.0-or-later，固定提交 `db9dbc8f8d5b77d53d746524bf30cb0a8c05317b`，未修改。
- 新增直接依赖 `image 0.25.10`（MIT OR Apache-2.0）及新增锁包 `color_quant`（MIT）、`gif`（MIT OR Apache-2.0）、`image-webp`（MIT OR Apache-2.0）；详见 `THIRD_PARTY_NOTICES.md`。
- XIME 官方插件 `webdav-clipboard-sync`（GPL-3.0）仅作为协议参考，本项目为独立 Rust 实现，未复制其代码。
- 内置计时字体子集（M PLUS Rounded 1c ExtraBold，SIL OFL 1.1）等见 `THIRD_PARTY_NOTICES.md` 与 `THIRD_PARTY_LICENSES/`。

## 十一、发布检查表

- [x] `Cargo.toml` / `Cargo.lock` 版本为 `1.8.1`
- [x] `cargo fmt --all -- --check` 通过
- [x] `cargo check --locked` 通过
- [x] `cargo test --locked` 496 通过 / 0 失败 / 10 ignored
- [x] `cargo clippy --all-targets --locked -- -D warnings` 零警告
- [x] `cargo build --release --locked` 成功
- [x] `dist\BBVoxi-1.8.1.exe` 已生成并核对 SHA-256
- [x] README、THIRD_PARTY_NOTICES、版本历史、自动更新方案、AI 语音模型方案、实现报告、版本简介、中英文发布文案已同步更新
- [ ] 真实 Android XIME 图片双向最终人工验收（需主人按报告步骤确认）
