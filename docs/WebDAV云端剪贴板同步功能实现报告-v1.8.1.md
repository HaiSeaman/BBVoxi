# BBVoxi v1.8.1 实现报告：Xime WebDAV 云端剪贴板双向同步（文字 + 图片）与界面优化

> 日期：2026-12-23　|　版本：**1.8.1**　|　配置版本：3（旧配置自动兼容，旧凭据保留）　|　许可证：GPL-3.0-or-later
> 相关文档：[发布说明](./RELEASE_v1.8.1.md)｜[版本简介](./v1.8.1-版本简介.md)｜[设备互联 v1.8.0 实现报告](./设备互联与双向剪贴板实现报告-v1.8.0.md)｜[第三方声明](../THIRD_PARTY_NOTICES.md)
>
> 说明：本次为独立功能扩展，没有重写 BBVoxi、没有改动语音识别核心（ASR API / 音频采集 / 文字注入 / 悬浮条），没有破坏已有局域网 P2P（libximep2p）同步。WebDAV 功能默认关闭，入口在「设备互联」页下方的独立卡片中。

---

## 1. BBVoxi 原有架构检查结果

实际检查了 `Cargo.toml`、`src/main.rs`、`src/config.rs`、`src/clipboard.rs`、`src/clipboard_sync/*`、`src/storage.rs`、`src/log.rs`、`src/backup.rs`、`src/ui.rs`、`src/update.rs` 等文件：

- **项目架构**：单个 Rust 二进制（eframe/egui 0.35 设置窗 + 托盘常驻），模块按职责拆分（`asr`、`audio`、`clipboard_sync`、`hotkey`、`session`、`overlay`、`typer`、`ui` 等）。`cargo release` 配置为 `opt-level="z"` + LTO + strip，单 exe 发布。
- **Windows 剪贴板读写**：`src/clipboard.rs` 使用 Win32 `OpenClipboard`/`GetClipboardData`/`SetClipboardData`，RAII 关锁（防锁死系统剪贴板）、5 次重试、`GlobalAlloc(GMEM_MOVEABLE)`，目前只读写 `CF_UNICODETEXT`。
- **已有局域网 P2P 同步**：`src/clipboard_sync/` 使用官方 `xime-p2p`（固定提交 `db9dbc8f`）：
  - `watcher.rs`：隐藏消息窗口监听 `WM_CLIPBOARDUPDATE`（只读文本，独立线程）；
  - `events.rs`：文本 Hash / 回声与重复抑制；
  - `service.rs`：协调线程独占 `xime_p2p::Node`，`ClipboardSync` 控制器 + 快照；`new(enabled)`、`set_enabled`、`shutdown`；`Drop` 兜底收尾；
  - 仅同步纯文本，通过身份/配对表（`%APPDATA%\BBVoxi\p2p\`）在局域网直连。
- **配置与设置界面**：`src/config.rs` 使用 `serde` 读写 JSON，`Config` 带 `#[serde(default)]` 兼容老配置；`Config::save_to` 走 `storage::atomic_write` 原子写盘；`src/backup.rs` 导出/导入配置（导出含明文 API Key，界面提醒勿外传）；`src/ui.rs` 有四个页签（语音服务 / 识别选项 / 通用 / 设备互联），设备互联页当前是一张 P2P 卡片，页签下是 `bottom_up` 固定底栏 + 中间 `ScrollArea`。
- **后台任务/线程与生命周期**：`main.rs::App` 持有 `Arc<ClipboardSync>`，更新重启与托盘退出路径都会显式 `shutdown()`；`SettingsApp` 只发命令/读快照，不直接碰网络。
- **错误处理与日志**：`log::log` 写 `%APPDATA%\BBVoxi\logs\bbvoxi.log`（2MB 滚动，测试时只写 stderr），`install_panic_hook` 记录崩溃位置。

**复用 / 新增结论**：
- 直接复用：`clipboard.rs` 文本读写、`storage::atomic_write`、`log::log`、`history::now_local_timestamp`、`ureq`（已启用的 `rustls` + `win-system-proxy`）、`base64`、`sha2`、`windows` crate、UI 的 `card/setting_row/form_row/secret_form_row/field_edit/primary_button/secondary_button` 组件和配色。
- 新增：独立 `src/webdav/` 模块（协议、客户端、DPAPI 密码加密、图片剪贴板、监听线程、同步状态机与后台线程、模拟服务器与测试），以及 P2P 与 WebDAV 共用的 `src/clipboard_sync/shared_echo.rs` 回声登记表。
- 修改最小化：`config.rs` / `backup.rs` / `ui.rs` / `main.rs` 只做接入；`clipboard_sync` 只加共享回声登记与查询（不改 P2P 协议与 `xime-p2p` 核心）。

---

## 2. Xime 官方插件实际协议分析结果

实际抓取并阅读了以下**真实源码与发布索引**（不是凭文档猜测）：

- Xime 主仓库 `main` 分支 `plugins/webdav-clipboard-sync/`：`main.ts`（21,006 字节）、`libs/dav-url.ts`、`manifest.json`（plugin version `1.1.0`）、`main.test.ts`；
- 插件提交历史（GitHub API）：`b018f941ed`（2026-09-01 初始版 `main.lua` + `manifest.yaml`）、`a862c59325`（TypeScript 版本，纯文本）、`2dd5191225`（2026-09-27 修复用户名/密码含换行导致认证失败）、`4196e54df5`（2026-09-28 支持图片剪贴板）、`6a452d124a`（拉取间隔配置）；
- `ximeiorg/xime-index` 的 `plugins/v2/index.yaml`：
  - plugin id `com.kingzcheung.xime.plugin.webdav_clipboard_sync`
  - `license: GPL-3.0`
  - `currentVersion: 1.1.0`（2026-09-29，变更：1. 添加图片剪贴板功能；2. 支持插件配置剪贴板同步拉取间隔）
  - 历史版本 `0.1.0`（Lua 初始发布，纯文本）、`1.0.0`（v3 TypeScript/QuickJS，纯文本）
- Xime Android 宿主真实代码（Xime 仓库 main）：
  - `plugin-core/.../api/ClipboardSyncPlugin.kt`（`ClipboardProfile` 字段、hash/size/data_name 规则）
  - `plugin-core/.../js/JsClipboardSyncPluginAdapter.kt`（push/pull/testConnection 映射）
  - `app/.../clipboard/sync/ClipboardSyncBridge.kt`（宿主同步引擎：回声抑制、去重、重试、图片导入校验）
  - `app/.../clipboard/ClipboardImageStore.kt`、`ClipboardManager.kt`（图片格式、扩展名、魔数嗅探、4096 像素上限、拒绝不压缩）
  - 官方测试 `plugin-core/src/test/.../JsWebdavClipboardSyncPluginTest.kt`（真实插件产物行为断言）
- 许可证核实：Xime 仓库根目录 `LICENSE` 为 GPL-3.0；xime-index 中该插件标注 `license: GPL-3.0`（插件目录无单独 LICENSE 文件，按索引声明及仓库许可证执行）。BBVoxi 自身为 GPL-3.0-or-later，且本次**完全独立用 Rust 实现协议兼容，未复制 Xime 插件源码**。

### 最终确认的官方协议（以最新 1.1.0 TypeScript/QuickJS 为准，BBVoxi 兼容 1.1.0 并兼容 0.1.0/1.0.0 旧纯文本文件）

| 项目 | 实际协议 |
| --- | --- |
| 远端文件 | `{davUrl}/{remotePath}/clipboard/current.json`；`remotePath` 留空为根目录 |
| 附件目录 | `{davUrl}/{remotePath}/clipboard/blobs/{data_name}` |
| 认证 | `Authorization: Basic base64(stripCRLF(username) + ":" + stripCRLF(password))`；用户名为空时不发认证头 |
| Profile JSON | snake_case：`type`（`text`/`image`）、`hash`、`text`、`has_data`、`data_name`、`size`、`source` |
| 文本 Hash | `SHA-256(UTF-8 文本)` 小写 hex；`size` = UTF-8 字节数；`has_data=false`、`data_name=null` |
| 图片 Hash | `SHA-256(原图字节)` 小写 hex；`type="image"`、`text=""`、`has_data=true`、`data_name="<hash>.<ext>"`（内容寻址、重复 PUT 幂等）、`size`=字节数、原图不压缩 |
| 上传顺序 | 有附件：**先 PUT blob（Content-Type 按扩展名），成功后才 PUT JSON**；blob 失败绝不写 JSON |
| 目录创建 | PUT 返回 409 或 404（不同服务器行为不同）→ 从 `davUrl` 之后逐级 `MKCOL` → 重试一次；MKCOL 返回 2xx/405/3xx 视为目录可用 |
| 拉取 | GET current.json，带 `If-None-Match: <上次 ETag>`；304/404 = 无变更；200 解析 JSON；带 `has_data` 再 GET blob（二进制 body） |
| 附件下载失败 | **清除缓存的 ETag**，下一轮重新拉 JSON（避免 304 把一次失败变成永久跳过） |
| 旧版兼容 | 远端不是 JSON 或 JSON 对象既无 `has_data=true` 也无 `text` 键 → 按旧版纯文本构造 `type=text, hash=""` 的 profile |
| 测试连接 | PROPFIND（`Depth: 0`）到 clipboard 目录；401/403=认证失败；2xx/207/404/405=成功（官方口径） |
| 来源标识 | Android 宿主 `ClipboardProfile.fromText` 未传 source（为 null）；BBVoxi 上传时填 `source="bbvoxi-windows"`（Android 不校验该字段，仅作来源记录） |
| 宿主回声抑制 | Android `ClipboardSyncBridge`：本地变化 hash == `selfWritten` 跳过；拉取条目 hash == 当前剪贴板 / `selfWritten` / `lastHash` 跳过；304 不处理；推送失败 5 秒重试、待发只留最新 10 分钟 |
| 拉取节流 | 插件配置 `pull_interval_seconds`（界面名「拉取最小间隔（秒）」，number 类型，默认 30，范围 1~600）由宿主 `ClipboardSyncBridge` 在键盘弹出时按最小间隔节流；BBVoxi 作为常驻桌面程序同样提供「拉取间隔（秒）」设置（1~600 秒，默认 30 秒，放在「图片上限」下方，与插件配置同名同范围），按该间隔定时条件拉取 |
| 限流退避 | 503（坚果云等限流）后插件暂停若干次 push/pull；BBVoxi 用真实时间指数退避（60 秒起，最长 10 分钟） |

**版本取舍**：旧版 Lua（0.1.0）与新版 TS（1.0.0/1.1.0）都是同一个 `current.json` JSON Profile 结构；1.1.0 新增 `has_data`/`data_name` 与 `blobs/` 图片附件。BBVoxi 上传时始终使用 1.1.0 的完整 snake_case JSON + 附件目录；拉取时按官方 1.1.0 相同分支同时兼容旧版纯文本文件，不混用不同版本格式。

---

## 3. 新增模块的目录结构

```
src/
├── webdav/                      # 新增：独立的 Xime WebDAV 剪贴板同步模块
│   ├── mod.rs                   # 模块入口与导出
│   ├── protocol.rs              # 纯协议逻辑：URL/附件名/白名单/Basic Auth/Profile JSON/解析与旧版兼容/hash/魔数嗅探
│   ├── client.rs                # WebDAV 客户端（ureq + rustls 证书校验、ETag、MKCOL、错误分类、测试连接）
│   ├── secret.rs                # Windows DPAPI 密码加解密（Base64 密文，不落明文）
│   ├── image_clipboard.rs       # Windows 剪贴板图片读写：PNG/DIBV5/DIB ⇄ Xime 图片协议（DIB 解析、无损 PNG 编码、CF_DIB 写回）
│   ├── watcher.rs               # 独立隐藏消息窗口线程（监听 WM_CLIPBOARDUPDATE，只发剪贴板序号）
│   ├── sync_logic.rs            # 纯决策状态机：回声抑制/防抖/去重/远端未变化保护（可单测）
│   ├── state.rs                 # WebdavSnapshot / 阶段文案 / 测试结果模型
│   ├── service.rs               # 后台协调线程（WebdavService）：自动/手动同步、重试退避、命令通道、生命周期
│   ├── mock_server.rs           # （仅测试）标准库实现的模拟 WebDAV 服务器（Basic Auth/ETag/409/503 故障注入/请求日志）
│   └── tests.rs                 # （仅测试）客户端/协议/引擎自动化测试（模拟服务器 + 内存假剪贴板）
└── clipboard_sync/
    └── shared_echo.rs           # 新增：P2P 与 WebDAV 两条渠道共用的写回剪贴板回声登记表
```

---

## 4. 新增和修改的文件清单

### 新增文件
- `src/webdav/mod.rs`
- `src/webdav/protocol.rs`
- `src/webdav/client.rs`
- `src/webdav/secret.rs`
- `src/webdav/image_clipboard.rs`
- `src/webdav/watcher.rs`
- `src/webdav/sync_logic.rs`
- `src/webdav/state.rs`
- `src/webdav/service.rs`
- `src/webdav/mock_server.rs`（测试）
- `src/webdav/tests.rs`（测试）
- `src/clipboard_sync/shared_echo.rs`
- `WebDAV云端剪贴板同步功能开发报告.md`（本报告）

### 修改文件及修改内容
- `Cargo.toml`：
  - `windows` features 增加 `Win32_Security_Cryptography`（DPAPI）；
  - 新增 `image = { version = "0.25", default-features = false, features = ["png","jpeg","gif","webp","bmp"] }`（图片解码/无损 PNG 编码；未启用 rayon）。
- `Cargo.lock`：由 `cargo` 自动更新依赖版本锁定。
- `src/main.rs`：`mod webdav;`；创建 `WebdavService::new(cfg.webdav.clone())` 并传给 `SettingsApp`；更新重启与托盘退出路径调用 `webdav_sync.shutdown()`。
- `src/config.rs`：
  - 新增 `WebdavConfig`（总开关/自动双向同步/文字/图片/图片大小上限/服务器地址/用户名/远程路径/DPAPI 密文 `password_enc`/内存明文 `password`（`#[serde(skip)]`））；
  - `Config` 新增 `webdav` 字段（`#[serde(default)]`，老配置自动关闭）；
  - `load_from` 加载时用 DPAPI 解密密码（失败只记日志、不阻止启动、不打印密码）；`save_to` 在内存副本中先 `seal_password()` 加密再原子写盘；
  - `trim_text_fields`/`normalize_imported` 纳入 WebDAV 字段 trim、图片上限夹回 1~20、导入清空密码；
  - `Debug for WebdavConfig` 对明文与密文脱敏；
  - 新增配置单测（默认关闭、老配置兼容、导入规范化、DPAPI 落盘/读回/损坏密文不阻止启动、Debug 不泄露）。
- `src/backup.rs`：导出时清空 WebDAV 密码（明文与密文都不进入备份）；补充测试 `webdav_password_is_never_exported_or_imported`。
- `src/ui.rs`：
  - `SettingsApp` 新增 `webdav_sync: Arc<WebdavService>`（构造参数/测试辅助同步更新）；
  - 「设备互联」页（`p2p_page`）在 P2P 卡片下方新增 `webdav_section()`：`启用 WebDAV 同步`、`自动双向同步`、`文字同步`、`图片同步`、`图片上限`（1/2/5/10/20 MB 下拉）、`服务器`、`用户名`、`密码`（默认遮挡、内嵌显示/隐藏）、`远程目录`、`测试连接`、`立即同步`、`保存配置` 按钮与 `同步状态`（连接状态、最近同步时间、最近同步结果、最近同步内容、上传/下载失败提示、测试结果）；http:// 地址会额外显示明文传输警告；
  - `save()` 与 `apply_import()` 保存/导入后调用 `webdav_sync.set_config(...)`；
  - 导入确认弹窗说明 WebDAV 密码不随备份导出/导入；
  - 新增 UI 测试（WebDAV 编辑算未保存并可回滚；WebDAV 卡片控件齐全且 520/580 宽度不撑宽）；布局测试中设备互联页卡片数改为 2、`P2P_MAX_H` 调整到 1800。
- `src/clipboard_sync/mod.rs`：导出 `pub(crate) mod shared_echo;`。
- `src/clipboard_sync/service.rs`：
  - P2P 收到远端文本写回剪贴板后调用 `shared_echo::note_engine_write(hash, seq)`；
  - `pump_local` 发送本地文本前先查 `shared_echo::is_engine_echo(...)`，命中则跳过（避免 WebDAV 写回的内容再经 P2P 发一遍）。
- 工具链 lint 兼容小修（无功能变化）：`src/autostart.rs`、`src/asr/qwen.rs`、`src/sound.rs` 的 `chunks_exact(2)` 改 `as_chunks::<2>()`；`src/stats.rs::saturating_add` 加 `#[allow(deprecated)]` 保留 MSRV 1.92 兼容的 `fetch_update`。

---

## 5. WebDAV 双向文字同步实现情况

已实现并自动化验证：

- **Windows → 远端**：剪贴板监听线程收到 `WM_CLIPBOARDUPDATE` → 引擎线程读取剪贴板（图片优先，其次文本；空白文本忽略）→ `SyncCore` 判断（类型开关、200/300ms 防抖、自己写回回声、共享回声）→ 构建 `WireProfile` → PUT `current.json`（409/404 自动逐级 MKCOL 重试）→ 成功记录 ETag。
- **远端 → Windows**：自动模式下按设置里的「拉取间隔（秒）」（1~600 秒，默认 30 秒；与 Xime 插件 `pull_interval_seconds` 同范围）带 `If-None-Match` GET `current.json`；304/404 无变更；200 解析 JSON 或旧版纯文本；校验文本 hash（空 hash 自动补算）、文本上限 2MB；与本地当前文本 hash / 最近写回 / 上一条远端 hash 比对，必要时调用 `clipboard::write_text` 写入 Windows 剪贴板并登记回声；写剪贴板失败清 ETag 下次重试。
- **不断网/失败恢复**：本地复制上传失败进入待补传队列（只留最新一条，10 分钟过期），按指数退避自动重试；503 限流/认证失败从 60 秒起最长 10 分钟；其他网络/服务器错误从 5 秒起最长 60 秒；有 pending 上传时暂缓拉取，避免远端旧内容覆盖刚复制的本地内容。
- **无循环保证**：
  - 引擎写回本地后记录自身 `self_written`（2 秒窗口）+ 写入序号 + 全局 `shared_echo`；本地监听收到同内容直接跳过；
  - `last_remote_hash` 保证服务器不支持 ETag 时同一远端内容不会被反复写回；
  - 同端点保存配置会保留 ETag/回声状态/待补传队列（只在服务器/账号/目录改变时重置）。
- **手动模式**：关闭「自动双向同步」时不启动剪贴板监听和定时轮询；点「立即同步」先拉取远端，若刚接收远端内容则不再反推，否则读取当前剪贴板推上去。
- **测试结果**：客户端与引擎测试覆盖文本上传/拉取/304/旧版纯文本/MKCOL 409 与 404/503/认证失败/本地失败重试恢复/手动模式/无 ETag 服务器/同端点保存保留状态/两台设备内容往返无回声循环（全部通过）。

---

## 6. WebDAV 双向图片同步实现情况

已实现并自动化验证：

- **Windows → 远端**：
  1. 读取顺序：优先注册格式 `PNG`（原字节直传、**不重新压缩**，校验 PNG IHDR 尺寸）；否则读取 `CF_DIBV5` / `CF_DIB`，解析常见 DIB（BI_RGB 1/4/8/16/24/32bpp 含调色板；BI_BITFIELDS / BI_ALPHABITFIELDS 16/32bpp；32 位全零 alpha 按不透明处理；bottom-up/top-down），转 RGBA8 后**无损编码 PNG**；
  2. 限制：最长边 4096 像素（与 Xime 一致）；编码后 PNG 字节数超过「图片大小限制」则不上传并显示原因；
  3. 上传：`WireProfile::image`（`type=image`、`text=""`、`has_data=true`、`hash=sha256(png)`、`data_name=<hash>.png`、`size`）→ **先 PUT `blobs/<data_name>`（Content-Type `image/png`）成功后再 PUT `current.json`**；blob 失败不会写 JSON、不会破坏远端原有 `current.json`。
- **远端 → Windows**：
  1. 校验 `data_name` 白名单（挡路径穿越）、声明大小是否超过本机「图片大小限制」；超限直接丢弃并提示，不下载附件；
  2. 下载 `blobs/<data_name>`（带字节上限），按字节重算 SHA-256 与声明 hash 比对，不一致丢弃、不写剪贴板（保留 ETag 防重复下载坏数据）；附件缺失/网络失败清除 ETag 下轮重试（与官方插件一致）；
  3. 写剪贴板：`image` 支持 PNG / JPEG / GIF / WebP / BMP 解码 → 同时写注册格式 `PNG`（PNG 原字节或无损编码，保留透明）与 32bpp `CF_DIB`（兼容只认位图的旧程序）；解码/编码都在打开剪贴板锁之前完成，避免占锁；解码前先读尺寸，超过 4096 像素拒绝；
  4. 写回后登记 `self_written` 与全局 `shared_echo`，本地通知不会再上传（测试验证了 20 轮模拟无任何回声上传）。
- **已知格式限制**：HEIC/AVIF（Android 端可能采集）当前未启用解码器，收到后会跳过并显示「暂不支持将 heic/avif 写入 Windows 剪贴板」；不处理 `CF_HDROP` 图片文件复制（按需求第一期只做真正的剪贴板图片）。
- **测试结果**：纯函数测试覆盖 RGBA→DIB→RGBA 往返、24bpp 带行填充、32bpp 全零 alpha、8bpp 调色板、32bpp 位域、超大尺寸拒绝、不透明 PNG 原始字节保留；引擎测试覆盖启动拉取 Android 图片写入「剪贴板」、本地图片先 blob 后 JSON 上传且字节无损、超限拒绝、无循环。

---

## 7. Xime Android 互通测试结果

**已完成（自动化、协议级）**：
- 严格按官方插件 1.1.0 与 Android 宿主测试（`JsWebdavClipboardSyncPluginTest.kt` / `main.test.ts`）的请求与 JSON 结构断言：
  - BBVoxi 上传的 `current.json` 必含 `type/hash/text/has_data/data_name/size/source` 全部字段（snake_case），文本 hash = SHA-256(UTF-8)；图片先 PUT blob（Content-Type `image/png`、原始字节完全一致）再 PUT JSON，JSON 不含 `data` 字段；
  - 模拟 Android 官方插件上传的文本/图片（直接写入模拟服务器的 `current.json` 与 `blobs/<hash>.png`）可被 BBVoxi 自动拉取、校验并写入剪贴板；
  - 模拟 Android 拉取 BBVoxi 上传内容时，按官方规则（JSON 字段、hash、`data_name`、blob 存在且字节一致、先 blob 后 JSON 顺序）全部通过。
- 上述为**模拟服务器 + 内存剪贴板**层面的自动化互通验证，不等同于真实设备实测。

**未完成（如实说明）**：
- **未进行真实 Android Xime 设备互通实测**（当前环境没有 Android 真机，且按规则不做打开软件的 GUI/界面操作测试，也无法登录用户真实的坚果云/WebDAV 账号）。
- 因此不能宣称「与原版 Android Xime 真机互通已经通过」。需要主人在真实环境按下面步骤验收：
  1. 在安卓 Xime 安装官方 `webdav-clipboard-sync` 1.1.0 插件，填写 WebDAV 服务器地址、用户名、密码、远程目录（例如 `xime`）；
  2. BBVoxi 设置 → 设备互联 → 勾选「启用 WebDAV 同步」，填写**同一套**地址/账号/密码/目录并保存；
  3. 点「测试连接」应显示「连接成功（WebDAV 服务器可访问）」；
  4. 电脑复制文字/图片 → 手机 Xime 剪贴板面板出现相同内容；手机复制文字/图片 → 电脑剪贴板收到相同内容（可在两端反复连续复制验证无遗漏/无循环）。

---

## 8. P2P 与 WebDAV 共存测试结果

- **原有 P2P 功能未破坏**：`xime-p2p` 依赖未改动；原有 P2P 全部单元测试和无界面回环配对/连接测试随全量 `cargo test` 全部通过（含协调线程生命周期、配对表损坏保护、回环配对、设备连入/断开/重连状态）。
- **两套渠道独立**：`WebdavService` 与 `ClipboardSync` 各自独立线程、独立开关（可仅 P2P / 仅 WebDAV / 同时启用）；设备互联页两张独立卡片分别控制。
- **统一回声协调（防重复/循环）**：新增 `clipboard_sync::shared_echo`：任一引擎（P2P 或 WebDAV）把远端内容写回 Windows 剪贴板成功后登记「内容 hash + 剪贴板序号 + 时间」；任一引擎处理本地剪贴板通知前先检查，命中则在 3 秒窗口内跳过上行同步（窗口过期后用户再次复制相同内容照常同步）。
  - 自动化测试验证：WebDAV 拉取写回后登记了共享回声；P2P 刚写回的内容触发通知时 WebDAV 不会再次上传；WebDAV 侧 20 轮图片模拟无回声上传。
- **两渠道同时传输同一内容的重复同步**：Android 端在收到 P2P 写入后会由官方 `ClipboardSyncBridge` 的 `selfWritten`/`lastHash` 去重；Windows 侧 WebDAV 收到同一内容时与当前剪贴板/上一条远端 hash 相同会跳过；因此最多出现一次幂等 PUT，不会形成同步风暴或循环（引擎测试验证无循环重复 PUT）。
- **真机共存实测**：与第 7 节相同，未在 Android 真机同时跑 P2P+WebDAV；需主人在真机上按上述步骤补充确认。

---

## 9. 安全性处理情况

1. **HTTPS 与 TLS**：WebDAV 客户端使用 `ureq` + `rustls`（webpki 根证书，启用 `ring`），正常校验服务器证书与主机名，**没有任何关闭证书校验的开关**；不信任自签名证书（会报安全连接失败）。允许 `http://` 但界面明确黄色警告「明文传输，建议 https://」。
2. **密码加密保存**：使用 Windows DPAPI（`CryptProtectData`/`CryptUnprotectData`，`CRYPTPROTECT_UI_FORBIDDEN`，绑定当前 Windows 用户），`config.json` 只写 `password_enc`（Base64 密文）；明文 `password` 字段 `#[serde(skip)]` 永不序列化；`Debug` 输出对明文/密文脱敏；加密失败会阻止保存（绝不回退明文）。
3. **日志/快照/错误脱敏**：同步日志只记录方向、类型与不含凭据的原因；认证头通过 `ureq::Agent` 请求头发送，不写入日志；快照无密码；服务器地址校验拒绝 URL 内嵌账号密码（`user:pass@host`）与 `?`/`#`，避免凭据混入 URI 错误信息。
4. **配置备份**：导出备份时清空 WebDAV 密码（明文与 DPAPI 密文都不写入 `bbvoxi-backup.json`），导入确认弹窗与 `normalize_imported` 都保证导入后不带回任何密码，需要重新填写。
5. **网络健壮性**：连接超时 10 秒、整体请求超时 30 秒、重定向最多 3 次；响应体读取有大小上限（JSON 8MB、附件按图片大小上限 + 1 字节）；503/429 与网络错误指数退避；程序退出/关闭同步会停止监听线程并释放网络资源；断网、服务器不可用不影响语音输入（独立后台线程，异常全部转为快照状态，不 panic）。
6. **远端数据保护**：从不发送 DELETE/PROPPATCH；图片上传先 blob 后 JSON，blob 失败不写 JSON，不产生悬空引用，也不破坏已有 `current.json`；下载图片强制字节 SHA-256 校验，防止损坏/篡改数据进入剪贴板。
7. **默认关闭**：`WebdavConfig::default().enabled = false`；只有用户主动勾选「启用 WebDAV 同步」并保存后才开始监听与上传剪贴板内容。

---

## 10. 编译结果和测试结果

- **格式化**：`cargo fmt` 通过（`cargo fmt --check` 无差异）。
- **静态检查**：`cargo clippy --all-targets -- -D warnings` **零警告、零错误**（顺带修复了新版 clippy 对旧代码 `chunks_exact(2)` / `fetch_update` 的 lint/兼容提示）。
- **单元测试与集成测试**：`cargo test --locked` → **496 passed, 0 failed, 10 ignored**（含「PUT 403 缺目录自动 MKCOL 重试」「单个图片文件 CF_HDROP 读取」「远端 JPEG 转 PNG 回声抑制」「主动创建 blobs 目录」「拉取间隔 1~600 秒可配置与轮询节奏」「WebDAV 上限与拉取间隔同行对称布局」等回归测试；其中 2 个 ignored 为手动真实剪贴板图片读写探针）。
  - 其中 WebDAV 新增/相关测试约 56 项：协议纯逻辑、DPAPI、图片 DIB/PNG/JPEG 转换、HDROP 路径解析、WebDAV 客户端（模拟服务器）、同步引擎（假剪贴板）全链路、共享回声、拉取间隔配置与节奏、UI 布局/未保存检测、配置/备份脱敏。
  - 10 个 `ignored` 是需手动/真实剪贴板的测试（原有 8 个如真实联网更新/剪贴板文本读写/千问实机探测等，加上本次新增 2 个真实剪贴板图片探针），本次未运行。
- **Release 构建（v1.8.1 正式版）**：`cargo build --release --locked` 成功（本机 Rust 1.97.1，x86_64-pc-windows-msvc）。
  - 产物：`dist\BBVoxi-1.8.1.exe`（与 `target\release\bbvoxi.exe` 指纹一致）
  - 大小：10,820,608 字节（约 10.32 MB）
  - SHA-256：`4A6CDA6893CE3252135AF0E86C1FAD05C335E9AB95A33923F5DDE54ACEA0A1D4`
  - 版本号：`Cargo.toml` / `Cargo.lock` = `1.8.1`，界面右下角显示 `v1.8.1`；直接依赖 21 → 22（新增 `image 0.25.10`，启用 png/jpeg/gif/webp/bmp 解码），`Cargo.lock` 新增 `color_quant` / `gif` / `image-webp` 3 个包（295 → 298 包）。

---

## 11. 目前尚未完成的功能与已知问题

1. **真实设备与真实 WebDAV 服务器互通测试未做**（没有 Android 真机、没有用户真实的坚果云/WebDAV 账号，且不进行 GUI 实操）：目前只完成了本地模拟 WebDAV 服务器与协议级/自动化验证；真机验收步骤见第 7 节，请主人实测后把问题反馈。
2. **HEIC / AVIF 图片写回 Windows 剪贴板不支持**：内置解码器覆盖 PNG/JPEG/GIF/WebP/BMP；遇到 HEIC/AVIF 会跳过并提示（不会破坏远端或本地数据），Android 端采集的常见 PNG/JPG 正常。
3. **只支持真正的剪贴板图片**：Windows 资源管理器里「复制图片文件」（`CF_HDROP` 文件列表）不在第一期范围内，不会同步文件；与需求一致。
4. **不支持自签名/私有 CA 证书**：为了安全正常校验证书，不会提供跳过证书校验的选项；内网自签名 WebDAV 会报「安全连接失败（证书校验未通过）」。
5. **密码移植性**：DPAPI 密文绑定当前 Windows 用户，换电脑/换 Windows 账户后旧密码无法解密，需要在设置里重新输入；配置备份不包含 WebDAV 密码，导入后同样需要重新输入（这是有意的安全设计）。
6. **远端文本/图片上限**：单条文本上限 2 MB、单张图片大小由设置 1~20 MB 决定、最长边 4096 像素（与 Xime 一致）；超限的条目会被跳过并在同步状态里提示。
7. **轮询/资源占用**：自动模式下按「拉取间隔（秒）」定时条件 GET（1~600 秒可调，默认 30 秒；空闲时服务器支持则 304），并有 200ms 节拍的后台线程唤醒；默认 30 秒在坚果云免费版限流范围内（约 60 次/30 分钟）；调小（如 1 秒）会更及时但消耗配额更快、易触发 503，遇到 503/429 会自动退避（60 秒起最长 10 分钟）。
8. **P2P+WebDAV 同时启用时**：同内容可能多一次幂等 PUT（已被去重/回声抑制兜住，不会循环）；如真机上观察到重复写入或异常，请反馈调整 shared_echo 窗口或渠道优先级策略。
9. **未新增手动删除远端历史/文件功能**：按需求不删除远程剪贴板数据、不引入文件管理系统；远端 `blobs/` 中的旧图片附件不会由 BBVoxi 主动清理（与官方插件一致）。
10. **README / 版本号 / 发布流程**：v1.8.1 已把版本号提升到 `1.8.1`，同步更新 README、版本历史、发布说明、版本简介、GitHub 发布文案、自动更新方案、AI 语音模型方案与第三方声明，并打包 `dist\BBVoxi-1.8.1.exe`（详见本文档与 [RELEASE_v1.8.1.md](./RELEASE_v1.8.1.md)）。

---

## 12. 补充修复：局域网 WebDAV 上传报 HTTP 403 的根因与处理（2026-12-23）

### 现象与实测结论
- 用户配置：局域网 `http://<WebDAV 主机>:5005/WebDAV`，用户名 `<用户账号>`，远程目录 `/xime_backup`；测试/上传报「认证失败或没有权限（HTTP 403）」。
- 实测（使用本机保存的 DPAPI 凭据直接发请求，密码未显示、未写入日志）：
  - 未认证/错密码：服务器返回 `401 Unauthorized`（`Basic realm="Restricted"`），**不是 403**；
  - 带正确凭据 `PROPFIND /WebDAV/`、`PROPFIND /WebDAV/xime_backup/` 返回 `207 Multi-Status`；
  - `OPTIONS /WebDAV/` 返回 `DAV=1, 2` 与 `Allow=OPTIONS LOCK DELETE PROPPATCH COPY MOVE UNLOCK PROPFIND`（Go `golang.org/x/net/webdav` 风格的响应）；
  - 对**已存在目录**直接 `PUT` 新文件返回 `201 Created`；
  - 对**父目录不存在**的路径 `PUT` 返回 `403 Forbidden`（`body="Forbidden"`），而不是官方插件预期的 404/409；
  - `MKCOL /WebDAV/xime_backup`（已存在）返回 `405 Method Not Allowed`；`MKCOL /WebDAV/xime_backup/clipboard`（不存在）返回 `201 Created`；建好目录后 `PUT .../clipboard/current.json` 返回 `201 Created`。
- 结论：**认证一直是对的**（「测试连接」日志也一直是成功）；403 是因为部分 WebDAV 服务器在父目录（`xime_backup/clipboard`）还不存在时对 `PUT` 返回 403，而 BBVoxi 客户端此前只把 404/409 当作「目录不存在」去 MKCOL，于是把 403 误报成了「认证失败或没有权限」。`/WebDAV` 根目录本身对 PUT 也是 403（只读），但 `/xime_backup` 内可写。

### 修复内容
- `src/webdav/client.rs`：
  - `put_with_mkcol` 遇到 `403 / 409 / 404` 都先调用 `ensure_directories(url)`（逐级 MKCOL，已存在目录返回 405 视为成功）再重试一次 PUT；若 MKCOL 本身也被拒则如实返回 MKCOL 的真实错误（403 仍报无权限）；
  - 错误文案细分为：401「认证失败（HTTP 401）：用户名或密码不正确」、403「服务器拒绝访问或没有权限（HTTP 403）」，PROPFIND 测试连接也区分 401/403。
- 新增回归测试：
  - `push_retries_with_mkcol_when_server_returns_403_for_missing_parent`（文本与图片都验证 `PUT(403) → MKCOL → 重试 PUT → 201` 的请求序列与落盘结果）；
  - `push_reports_403_when_mkcol_is_also_forbidden`（真正无权限时如实报 403，不假装成功）。
- 验证：
  - 对真实服务器的组件级实测：`MKCOL /WebDAV/xime_backup/clipboard` 返回 201 后，BBVoxi 真实 `WebdavClient.push` 返回成功（PUT 201）；所有临时探针文件/目录已 DELETE 清理，服务器恢复原状（`xime_backup` 中只保留原有的 Xime 备份 zip）；
  - 当轮回归后测试增至 490 项；最终 v1.8.1 全量 `cargo test --locked` **496 passed / 0 failed / 10 ignored**，`cargo clippy --all-targets --locked -- -D warnings` 零警告；`cargo build --release --locked` 成功。
- 使用建议（无需修改服务器或配置）：退出旧进程后运行新版 `BBVoxi-1.8.1.exe`（配置保持原 WebDAV 地址、用户名与远程目录 `/xime_backup`），首次复制内容上传时会自动创建 `xime_backup/clipboard`（图片时再建 `blobs`）目录并写入 `current.json`。若之前手动在服务器建过 `xime_backup/clipboard` 或留有空目录，不影响使用。

---

## 13. 补充修复：文字已通但图片双向均失败的根因与处理（2026-12-23 第二轮）

### 现象证据
- 用户关闭 P2P、仅启用 WebDAV 后文字双向同步已正常（日志可见「已上传本地剪贴板（文字）」「已接收远端文字并写入本机剪贴板」）；但图片双向都失败。
- 查看日志：整个测试期间**没有任何图片相关日志**（既无图片上传，也无「本地图片未上传」或「已接收远端图片」）。
- 查看服务器：`/WebDAV/xime_backup/clipboard/blobs/` 不存在（PROPFIND 404）；`current.json` 一直是电脑上传的文字。
- 只读检查电脑当前剪贴板：枚举到的格式是 `DataObject / Shell IDList Array / FileNameW / FileGroupDescriptorW / CF_HDROP`，`CF_HDROP` 中恰好是桌面上一张 `.jpg` 图片文件（185,952 字节）。**即用户在资源管理器里复制的是“图片文件”，Windows 剪贴板里只有文件路径列表，没有任何位图/PNG 图片数据**；旧实现只读 PNG/CF_DIB/CF_DIBV5，所以既没读到图片，也没有文本回退，直接被静默忽略。

### 双向失败的两个独立根因
1. **电脑 → 手机**：复制来源是图片文件（`CF_HDROP`），旧逻辑只支持真正的剪贴板位图/PNG，不支持从文件复制读取图片内容，因此根本没上传。
2. **手机 → 电脑**：该局域网 WebDAV 服务器对「父目录不存在」的 PUT 返回 `403 Forbidden`（上一轮已查明）；安卓 Xime 官方插件只在 PUT 返回 404/409 时才 MKCOL，而 `clipboard/blobs` 目录尚未创建，于是手机插件第一次 `PUT blobs/<hash>.<ext>` 就收到 403 并放弃上传，后续 JSON 也不会写。服务器上因此从未出现过 `blobs/` 目录和图片类型的 `current.json`。

### 修复内容
1. **电脑支持“复制单个图片文件”**（`src/webdav/image_clipboard.rs`、`src/webdav/service.rs`、`src/webdav/sync_logic.rs`）：
   - 新增 `read_image_file_from_clipboard`：解析 `CF_HDROP`（DROPFILES 头 + 宽字符/ANSI 双 NUL 路径列表，自带 `parse_hdrop_paths` 与单测）；仅当恰好复制 1 个图片文件（png/jpg/jpeg/gif/webp/bmp，大小不超过「图片上限」、最长边 ≤ 4096 像素）时，直接读取原文件字节按图片同步，**保留原格式（jpg 仍为 jpg，不重新压缩/不改成 png）**；多个文件或非图片文件仍忽略（不引入文件管理系统）。
   - `LocalClip::Image` / `ClipboardRead::Image` / `ClipboardImageRead::Image` 携带 `bytes + ext`；`current_image_bytes` 同时能识别位图与复制的图片文件，供回写回声比对使用。
   - 同步逻辑新增 `SyncCore::note_uploaded(hash)`：本机上传成功后记下 hash，随后拉取到同一条远端内容时不再写回本地。
2. **主动创建远端 `clipboard` 与 `blobs` 目录**（`src/webdav/client.rs`、`src/webdav/service.rs`）：
   - 新增 `WebdavClient::ensure_clipboard_dirs()`（对 `remotePath/clipboard/blobs` 逐级 MKCOL，已存在目录返回 405 视为成功）；
   - 引擎在每次启动/改配置后首次成功拉取时调用一次（`ensure_layout_once`），成功后日志「WebDAV：远端 clipboard/blobs 目录已就绪」；失败不阻塞文本同步（网络/限流下回稍后重试，其它错误只记一次）。这样**无需修改安卓 Xime**，官方插件就能正常 PUT 图片附件。
3. **修复远端非 PNG 图片写回剪贴板后的回声循环**（`src/webdav/sync_logic.rs`、`src/webdav/service.rs`）：
   - 手机发来 JPEG/WebP 等写进 Windows 剪贴板时，会被无损转换成 PNG 与 CF_DIB，剪贴板里的字节 hash 与原附件 hash 不同；旧逻辑会导致监听线程把这张 PNG 当成新的本地图片再次上传。
   - 新增 `SyncCore::mark_self_written(hash, now)`：图片写回剪贴板后读取剪贴板实际字节，把转换后的 PNG hash 也登记为自写回声；新增单测验证转换结果不上传、窗口过期后用户再复制仍可上传。
4. **补充测试**：
   - `hdrop_路径列表解析支持宽字符与_ansi`、`复制图片文件保留原始格式与字节_上传后不再反写回本地`、`远端有损格式转成剪贴板_png_后不会把转换结果当新图片回传`、`手机发来的_jpeg_能解码并转成_png_与_dib_写入剪贴板`、`connect_proactively_creates_clipboard_and_blobs_dirs_for_android_images`；
   - 新增 2 个 `#[ignore]` 手动真实剪贴板探针（`real_clipboard_read_probe` / `real_clipboard_write_probe`）。

### 实测验证
- **真实剪贴板位图读写**：用 WinForms `Clipboard.SetImage` 写入 60×40 位图（CF_DIB + CF_DIBV5），BBVoxi 读取代码成功解出 60×40；用 BBVoxi `write_image_to_clipboard` 写入 4×3 PNG+CF_DIB，WinForms `Clipboard.GetImage()` 成功读出 4×3 与正确像素。
- **用户实际复制的 jpg 文件**：恢复/读取用户桌面那张 `CF_HDROP` jpg，BBVoxi 新代码读取成功（ext=jpg，185,952 字节，未重新压缩）。
- **真实局域网服务器联调**（用本机保存的凭据，密码未打印）：
  - `ensure_clipboard_dirs(xime_backup)` 成功，已在服务器创建 `/WebDAV/xime_backup/clipboard/blobs/`（PROPFIND 返回 207）；
  - 用该 jpg 走真实 `WebdavClient.push`（独立探针目录）→ 上传成功（`data_name=<sha256>.jpg`）→ 新客户端 `pull` 回来校验 `hash_match=true`、`bytes=185952`、`same_bytes=true`；
  - 所有探针目录/文件均已 DELETE 清理（204），`xime_backup/clipboard/blobs/` 目录保留（手机端上传图片所需，已确认 207）。
- `cargo test`：**496 passed, 0 failed, 10 ignored**（第二轮为 495，第三轮加入拉取间隔测试后 496）；`cargo clippy --all-targets -- -D warnings` 零警告；`cargo build --release` 成功。

### 手机端仍需主人配合确认（代码无法控制的部分）
1. **插件版本**：安卓 Xime 里「设置 → 扩展商店/插件」中 `WebDAV 剪贴板同步` 需为 **1.1.0**（manifest 的 `capabilities.clipboard_sync.attachments: true` 才支持图片；1.0.0 只有文字），并确认 Xime 主程序为支持图片剪贴板的新版本（官方 2026-09 后版本，最新 3.7.x）。
2. **复制方式**：手机上要在相册/浏览器/聊天里**复制图片本身**（长按图片 → 复制图片），不要用文件管理器复制图片文件；若系统 ClipData 不是 `image/*`，Xime 不会把它当图片捕获。
3. **拉取节奏**：安卓端 Xime 插件默认每 30 秒才拉取一次（键盘弹出时触发）；电脑上传图片后请打开一次 Xime 键盘或等待超过 30 秒再查看手机剪贴板。
4. **HEIC/AVIF**：手机若发来 HEIC/AVIF 照片写回 Windows 剪贴板仍不支持（会跳过并提示）；常见截图 PNG、相机 JPG 正常。

---

## 14. 新增：自动拉取间隔「拉取间隔（秒）」可配置（2026-12-23 第三轮）

### 官方 Xime 协议/设置核对
- 实际检查 Xime 插件 `webdav-clipboard-sync` 的 `main.ts` 设置 schema：
  - key：`pull_interval_seconds`
  - label：`拉取最小间隔（秒）`
  - type：`number`，`defaultValue: '30'`，`placeholder: '30'`
  - helpText：`键盘每次弹出时拉取远端的最小间隔，范围 1~600，默认 30。连续复制场景可调小（如 1 秒，仅作防抖）；坚果云免费版每 30 分钟限 600 次请求，调小易触发 503 限流`
- 实际检查 Android 宿主 `ClipboardSyncBridge.kt`：常量 `CONFIG_KEY_PULL_INTERVAL_SECONDS = "pull_interval_seconds"`、`PULL_INTERVAL_SECONDS_MIN = 1L`、`PULL_INTERVAL_SECONDS_MAX = 600L`、`DEFAULT_PULL_MIN_INTERVAL_MS`（30 秒）；每次 `pullOnce()` 读取配置并夹紧范围，改设置即时生效；未配置/非法值回退默认 30 秒。
- 结论：BBVoxi 同步实现同名配置项 `pull_interval_seconds`（u32，默认 30，范围 1~600），保证与安卓 Xime 设置口径一致。

### 实现内容
- `src/config.rs`：
  - 常量 `WEBDAV_PULL_INTERVAL_DEFAULT_SECS = 30`、`WEBDAV_PULL_INTERVAL_MIN_SECS = 1`、`WEBDAV_PULL_INTERVAL_MAX_SECS = 600`；
  - `WebdavConfig` 新增 `pull_interval_seconds: u32`（`#[serde(default)]` 老配置自动取 30，Debug 输出展示该字段）；`Default` 为 30；
  - `WebdavConfig::pull_interval() -> std::time::Duration`（始终按 1~600 秒夹紧后换算）；
  - `normalize()` 将越界值夹回 1~600（保存/导入/加载修复都会调用）；配置备份自然包含该字段（导出/导入后保留）。
- `src/webdav/service.rs`：
  - 移除写死的 `POLL_INTERVAL`（原生产 15 秒 / 测试 250ms）；
  - `Ctx::poll_interval()` 读取 `cfg.pull_interval()`，`pull_once` 成功后 `next_poll = now + poll_interval()`；保存新间隔时与同端点配置一样保留 ETag/回声/待补传状态，立刻按新间隔调度；
  - 模块注释更新为「1~600 秒可配置，默认 30 秒」。
- `src/ui.rs`：
  - 在「设备互联」页 WebDAV 卡片里，**紧挨「图片上限」下方**增加 `拉取间隔` 行：使用现有的 `egui::DragValue` 数字输入框（可点击输入/拖拽），`.range(1..=600).speed(1).suffix(" 秒")`，悬停提示「自动双向同步时每隔多少秒拉取一次远端；范围 1~600 秒，默认 30 秒」；
  - 下方说明与安卓官方 helpText 对齐：「自动双向同步时每隔多少秒拉取一次远端：范围 1~600 秒，默认 30 秒。连续复制可调小（如 1 秒）；坚果云免费版每 30 分钟限 600 次请求，调小易触发 503 限流」；
  - 布局/未保存测试补充「拉取间隔」控件与修改后未保存检测。
- 测试更新：
  - 测试基配置 `base_cfg` 将拉取间隔设为 1 秒保证自动化测试速度，同时新增 `pull_interval_setting_controls_poll_cadence`（配置 3 秒时 0.7 秒内不提前 GET，约 3 秒后按下一次间隔 GET）；
  - `config.rs` 单测覆盖默认 30 秒、旧配置缺省自动补 30 秒、`0→1` / `9999→600` 夹紧、`pull_interval()` 换算与 JSON 持久化往返。
- 审查/验证结果：
  - `cargo fmt`、`cargo clippy --all-targets -- -D warnings` 零警告；
  - `cargo test`：**496 passed, 0 failed, 10 ignored**（拉取间隔相关全部通过，原文本/图片/回声/P2P 共存测试无回归）；
  - `cargo build --release` 成功：开发过程第三轮为 10,819,072 字节（0B6ABDD6…）、第四轮 UI 重排为 10,820,608 字节（82008314…）；**v1.8.1 正式发版包 `dist\BBVoxi-1.8.1.exe` 为 10,820,608 字节，SHA-256 `4A6CDA6893CE3252135AF0E86C1FAD05C335E9AB95A33923F5DDE54ACEA0A1D4`**（版本号提升后重新编译）；
  - 编译时发现旧进程占用 exe，已请主人退出后重新编译成功。

---

## 15. 界面重排：「图片上限 + 拉取间隔」合并为一行对称控件（2026-12-23 第四轮）

### 问题
用户截图反馈：原「拉取间隔」用默认 `DragValue` 小按钮呈现（只有文字那么宽，「又短又丑」），且与「图片上限」分两行、两段说明文字，视觉上不整齐、浪费垂直空间。

### 设计目标
- 把「图片上限」和「拉取间隔」合并为**同一行**：**左边图片上限（下拉框），右边拉取间隔（数字输入框）**；
- 两列**等宽对称**、标签对齐、控件同宽同高同底色描边，沿用现有设置页网格（`LABEL_W = 56`、控件起始 x 与其它表单行对齐）；
- 控件要**实用**：拉取间隔是真正的全宽输入框，可点击直接输入数字、左右拖动微调，范围 1~600、默认 30 秒，提示只保留中文；
- 说明文字从两段合并成一段精简提示，减少高度占用。

### 实现（`src/ui.rs`）
- 新增 `two_column_form_row` / `form_column`：
  - 一行放入两列，中间固定 16px 间距；每列宽度 = `(可用宽 - 16) / 2`，标签列仍 56px，两列控件宽度完全相等；
  - 首列控件左边缘与其它 `form_row` 一致（580 窗口为 x=99），右列标签右移到画面中线右侧，整体左右对称；
  - 窄窗口（520）下两列等比例收缩，不撑宽面板。
- 新增 `number_field`：
  - 在局部 scope 中把 `DragValue` 配置为与输入框/下拉框相同的 `p.field` 底色、`p.border` 描边、`p.text` 文字色和悬停/按下反馈（复用 `apply_soft_visuals`）；
  - 把 `spacing.interact_size` 设为 `(控件宽, FORM_CTRL_H)`、`button_padding = (10, 7)`，让 `DragValue` 撑满整列宽高，外观与左侧下拉框一致（浅色主题下实测两者均为 `183×31` @580 宽、`153×31` @520 宽）；
  - 用 `Layout::top_down(Align::Min)` 让数字与「秒」单位左对齐（与下拉框/输入框文字左对齐一致），`explanation_tooltips=false` 屏蔽 egui 自带英文拖拽提示，改为中文悬停说明；
  - 仍使用 `DragValue` 自带范围夹紧、0 位小数、点击编辑自动全选、左右拖动微调与 Shift 精调。
- 说明文字合并为一行紧凑提示（自动换行 2 行）：
  `图片上限 1~20 MB（默认 5 MB，超限不上传/不接收）；拉取间隔 1~600 秒（默认 30 秒，越小越及时，过小易触发 503 限流）`
  鼠标悬停在拉取间隔框上时额外提示「连续复制可调小（如 1 秒）；坚果云免费版每 30 分钟限 600 次请求，调小易触发 503 限流」。

### 无窗口布局实测与回归断言（`ui::layout::webdav_section_lives_in_p2p_page_with_required_controls`）
- 580 窗口：
  - `图片上限` 标签 x=35.0、`拉取间隔` 标签 x=298.0，两者 y 同一行（±0.5px 字形基线）；
  - 下拉框矩形 `x=99.0, w=183.0, h=31.0`，数字输入框矩形 `x=362.0, w=183.0, h=31.0`：**等宽 183、等高 31、同底色 [240,242,252]、右边缘都到 545**，中间列距 16px；
  - 值文字 `20 MB`（x=111）与 `3`+` 秒`（x=372）同一高度，数字左对齐进入输入框（x=372 = 控件 x+10），与下拉框文字风格一致。
- 520 窗口：两个控件同缩为 `w=153.0, h=31.0`（x=99 与 x=332），仍等宽对称且 `widest <= 520`，无横向溢出。
- 自动化断言已加入测试：同一行、左右顺序、控件数量/等宽/等高/对齐、值文字同高且左对齐、单位在数字右侧；页面总高与不撑宽约束仍通过。
- 验证结果：`cargo fmt --check` 通过；`cargo clippy --all-targets -- -D warnings` 零警告；`cargo test` **496 passed / 0 failed / 10 ignored**；`cargo build --release` 成功（产物信息见第 10 节）。
