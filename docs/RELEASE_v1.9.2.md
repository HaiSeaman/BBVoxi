# BBVoxi v1.9.2 发布说明

> 日期：2026-12-24　|　状态：✅ Stable　|　配置版本：3（旧配置自动兼容，原有凭据与设置保留）　|　`perf.json` 结构版本：4
> 主题：**WebDAV 云端完整备份与恢复备份 + 系统字体只读映射降内存 + 事件驱动重绘降空闲 GPU + 历史记录虚拟滚动 + 全量审查修复**

## 一、包信息

| 项目 | 内容 |
|---|---|
| 文件名 | `dist\BBVoxi-1.9.2.exe` |
| 大小 | 11,126,784 字节 |
| SHA-256 | `7C613F754AD17CFB01DF33A196DF3112A62E709D89CE48B97BAAADFD746096C6` |
| 版本号 | `Cargo.toml` / `Cargo.lock` = `1.9.2`；界面右下角显示 `v1.9.2` |
| 构建时间 | 2026-12-24（`cargo build --release --locked`，本机 Rust 1.100.1，目标 `x86_64-pc-windows-msvc`） |
| 运行平台 | Windows 10 1809+ / Windows 11（x86_64） |
| 直接依赖 | 仍为 **23 个**，无新增 / 删除；`Cargo.lock` 仅 `bbvoxi` 版本号变更 |
| 项目许可证 | GPL-3.0-or-later（见 `LICENSE`；第三方声明见 `THIRD_PARTY_NOTICES.md`） |
| 最低 Rust（源码构建） | **1.92**（CI 固定 1.92.0，本机 1.100.1 构建，MSRV 不变） |

## 二、一句话定位

把全部设置、识别历史与性能统计通过现有 WebDAV 一键备份/恢复；同时修掉字体双份拷贝与空闲 10Hz 空转重绘，让内存与 GPU 占用更合理。

## 三、系统与兼容要求

- 运行：Windows 10 1809+ / Windows 11（x86_64）。
- 配置版本仍为 3：原有千问 / 豆包 / 混元 (腾讯云) 凭据、快捷键、悬浮条、主题、历史、P2P 配对、WebDAV 配置全部保留，无需迁移。
- 语音识别（千问 / 豆包 / 混元 (腾讯云) 实时 Hy-ASR）协议与参数、悬浮条、P2P / WebDAV 剪贴板同步协议**本版没有任何变化**。
- `perf.json` 结构版本仍为 4；`history.json` 格式不变；新增云端备份格式 `bbvoxi-full-backup` v1（独立文件，不修改本机旧文件格式）。
- 直接依赖仍 23 个无增删；界面字体与字族分工不变，字体加载方式改为只读文件映射（映射失败自动退回整份读取）。

## 四、安装与首次运行

1. 托盘右键退出旧版 BBVoxi。
2. 用 `BBVoxi-1.9.2.exe` 替换旧 exe 或直接运行新文件；设置窗右下角应显示 `v1.9.2`。
3. 无需迁移配置：原有配置、历史、性能统计全部保留。
4. 想试用云端备份：先在「设备互联」页 WebDAV 卡片填好服务器/账号/密码/远程目录并「测试连接」→「保存配置」，再点第二行的「立即备份」；恢复时点「恢复备份」，看清确认弹窗摘要后点「恢复并生效」。

## 五、本版主要变化

### 1. WebDAV 云端完整备份 / 恢复备份

**为什么可以复用现有 WebDAV**：按 RFC 4918，WebDAV 本身就是通用远程文件存储，PUT/GET 任意非集合资源、MKCOL 建目录；不需要再填第二套 WebDAV。备份写入远程目录下独立的 `bbvoxi/backup.json`，不会与手机 XIME 的 `clipboard/current.json` 和 `clipboard/blobs/` 相互覆盖；沿用现有 `put_with_mkcol`（403/404/409 自动逐级 MKCOL 后重试，兼容主人局域网 Go WebDAV 服务器）。

- **协议与地址**：`{davUrl}/{remotePath}/bbvoxi/backup.json`；远程目录留空则为 `{davUrl}/bbvoxi/backup.json`；协议 URL 构建/常量在 `webdav/protocol.rs`；客户端新增 `upload_backup` / `download_backup`（16MB 上限、空文件/404 明确提示、认证/网络错误分类、上传时临时保存/恢复 ETag 避免污染剪贴板 ETag 缓存）。
- **备份格式 `bbvoxi-full-backup` v1**（`backup.rs`）：`format` / `format_version` / `exported_at` / `app_version` / `config` / `history` / `perf`。
  - 配置：`Config` 全量（三家 API Key、接口地址、模型、快捷键、主题、悬浮条、提示音、麦克风、个人词典、敏感词、设备互联/WebDAV 开关等）；导出前 `webdav.clear_password()` 清空明文密码与 `password_enc`（与本地 `bbvoxi-backup.json` 一致口径）；三家 API Key 为明文。
  - 历史：`history.entries`（最多 500 条，导出/解析/恢复三处都截断）。
  - 统计：`perf::export_backup_json()` 导出的 `perf.json` 落盘结构（模型使用时长/单价/条数/字数、性能统计、10 分钟时间桶、最近失败）。
  - 不含：WebDAV 密码、P2P 身份/配对表（`p2p/`）、日志。
- **解析校验**（`backup::parse_full_backup`）：先检查 `format` 与 `format_version`（版本较新提示先升级软件）再反序列化完整结构；配置走 `normalize_imported`（老版本迁移、去空白、夹紧）并校验快捷键可解析；性能统计走 `perf::validate_backup_json`；历史/性能/快捷键任一不合法都拒绝恢复并给出中文原因；确认弹窗之前不动本机数据。
- **历史/统计整份替换**：
  - `history::History::replace_all`：`write_lock` 内整份替换并原子写盘，失败回滚内存；
  - `perf::Perf::export_backup_json` / `validate_backup_json` / `replace_from_backup_json`：校验版本（过新拒绝、版本 0 拒绝、缺版本拒绝）、合并重复、清理非法单价、丢弃 31 天外旧桶；`write_lock` 内整份替换并原子写盘，失败回滚内存。
- **后台服务**（`webdav/service.rs`、`state.rs`）：`backup_to_cloud(cfg, payload)` 与 `download_cloud_backup(cfg)` 在独立短线程执行，不依赖「启用 WebDAV 同步」开关；快照新增 `cloud_op`（`CloudOp::Backup` / `CloudOp::Restore`）与 `cloud_result`（`ok/message/at`），界面据此禁用按钮/显示进行中与结果；读取并校验成功的备份暂存 `pending_restore`，由界面 `take_pending_restore()` 取走弹确认框；`clear_pending_restore()` 在窗口收起时清理；日志与快照不含密码。
- **界面**（`ui.rs`）：WebDAV 卡片按钮改两行等宽铺满——第一行「测试连接 / 立即同步」，第二行「立即备份 / 恢复备份 / 保存配置」（立即备份与恢复备份在保存配置左边）；进行中按钮变「备份中…」/「读取中…」并禁用；显示云端备份范围/敏感提示与最近操作结果。
  - 「立即备份」：有未保存改动或未填服务器地址时拦截并提示先保存；用已保存配置 + 当前历史 + 当前性能统计生成备份，后台上传。
  - 「恢复备份」：同样拦截未保存/缺地址；后台下载校验成功 → 弹「从云端恢复备份？」确认框（备份时间、来源版本、当前服务商、个人词典/敏感词数量、是否含 API Key、历史条数、含性能统计、覆盖范围、配置另存为 `config.before-import.json`、WebDAV 密码处理说明）。
  - 确认恢复（`apply_cloud_restore`）：若备份中的 WebDAV 服务器与用户名跟本机当前保存的一致，保留本机当前 WebDAV 密码（避免恢复后同步立刻掉线），否则清空待重填；复用 `apply_import`（先另存当前配置再原子写 `config.json`，刷新快捷键/主题/共享配置/P2P/WebDAV 设置）；接着整份替换历史与性能统计；清空性能统计页单价输入缓存、麦克风探测缓存与清除确认状态。

### 2. 系统字体改只读文件映射（降约 74MB 字体私有内存）

- **根因**：`main.rs::setup_cjk_font` 用 `std::fs::read` 把系统字体读成 `FontData::from_owned`（`Cow::Owned(Vec<u8>)`）；egui 0.35 的 `FontsImpl::new → blob_from_font_data` 会对 `Cow::Owned` 再 `clone()` 一份放进 `FontFace`，于是微软雅黑常规 18.79MB + 微软雅黑粗体 16.10MB + Segoe UI 常规 0.91MB + 粗体 0.91MB 在私有堆里出现两份（约 73.4MB）。无界面 PSAPI 探针实测旧代码加载字体+首帧多占 **76,128KB 私有内存 / 82,084KB 工作集**。
- **修复**：新增 `map_font_file`（Windows `CreateFileMappingW(PAGE_READONLY)` + `MapViewOfFile`，关闭映射/文件句柄后视图在进程生命周期内保持有效、永不解除映射）与 `load_font_data`（优先 `FontData::from_static` 以 `Cow::Borrowed` 交给 egui，映射失败退回 `fs::read` Owned）。字体定义与 FontFace 共享同一段只读映射，私有堆不再存字体字节，未绘制到的字形页也不读入内存。
- **效果**：同一套探针加载字体+首帧只多 **860KB 私有内存 / 7,452KB 工作集**；完整设置界面首帧 +1,596KB 私有内存 / +13,004KB 工作集。字体文件、字族、界面外观与排版性能不变。
- **剩余占用说明**：任务管理器仍显示约 100MB 左右，大头为 NVIDIA OpenGL 驱动（`nvoglv64.dll` / `nvgl...`、着色器编译模块）与 eframe/egui/winit 框架（公开实测 egui+glow 空窗口 46~99MB）；减字体数量无收益且改外观，本版按低风险方向不更换渲染后端、不减少字体。

### 3. 事件驱动重绘（空闲 GPU 占用 2%~3% → 接近 0）

- **根因**：`App::logic` 末尾无条件 `ctx.request_repaint_after(Duration::from_millis(100))`，每秒空转重绘 10 帧；窗口可见时 eframe glow 每帧通过 OpenGL 整窗重绘，显卡持续占 2%~3%；窗口隐藏时 eframe 跳过绘制但逻辑仍 10Hz 空转。
- **修复**：
  - 托盘事件：`MenuEvent::set_event_handler` 回调把菜单事件推入 `TRAY_MENU_EVENTS` 队列并 `request_repaint`；`TrayIconEvent::set_event_handler` 只在左键点击要打开设置窗时置 `TRAY_OPEN_REQUESTED` 并 `request_repaint`（悬停/移入移出等无关事件不重绘）；logic 改为排空队列/取原子标志；
  - 重复启动唤醒：`App::new` 启动 `bbvoxi-wake-wait` 后台线程阻塞 `WaitForSingleObject` 命名事件，置位后写 `Arc<AtomicBool> wake_pending` 并 `request_repaint`；删除原 `WakeEvent::poll` 生产轮询（仅保留 `#[cfg(test)]`）；
  - 删除 logic 末尾的无条件 10Hz 重绘；`App::schedule_repaint`（`App::ui` 末尾调用）按需安排：`needs_immediate_logic_tick()`（`hide_requested` / `restart_requested` / `overlay_pos_reset`）立即补帧；`update_polling_needed()`（`Checking` / `Downloading` / `Restarting`）每 100ms 收更新线程消息；`status_remaining()` 在底部状态条自动消失那一刻补帧；`needs_live_refresh()`（当前在「设备互联」页）每 500ms 刷新配对倒计时与 P2P/WebDAV 同步/备份状态；
  - `App::ui` 检测到本帧有输入事件（`!i.events.is_empty()`）时多补一帧，保证弹窗关闭、状态消息等当帧绘制后才改状态的界面在下一帧立即反映；
  - logic 末尾保留：隐藏时的更新轮询 100ms、托盘创建失败每 30 秒重试、`pending_focus_at` 立即补帧；
  - 悬浮条：`paint` 收尾帧与拖动结束都使用 `request_repaint_of(egui::ViewportId::ROOT)` 唤醒主窗口（子视口回调直接 `request_repaint` 只会重绘本视口），确保视口注销/玻璃窗口释放与拖动位置落盘及时；录音中悬浮条仍按约 60fps、识别中约 30fps 由子视口自行重绘。

### 4. 历史记录虚拟滚动

- `history_section` 改用 `ScrollArea::show_rows(ui, HISTORY_ROW_H, entries.len(), |ui, range| ...)`，只遍历 `&entries[range]`（可见几十条）；`HISTORY_ROW_H = 42.0`、`HISTORY_ROW_GAP = 5.0`（实测单行内容 + Frame 上下内边距固定 42px；测试钉住行距 47px），外观、滚动条与复制按钮行为不变。
- 无界面 500 条中文历史样本（Service 页）：私有内存增量 18,372KB → 3,664KB，工作集增量 30,400KB → 15,476KB，字体图集 16384×64 → 16384×32（4MB → 2MB），排版缓存 1039 → 53 条。

### 5. 审查修复与新增测试

- 审查修复：恢复备份保留本机 WebDAV 密码、清理性能统计页缓存、窗口收起清理待确认为预览；备份先校验格式/版本再解析完整内容；历史/统计写盘失败回滚；事件驱动补齐「收起窗口 / 重启退出 / 悬浮条重新定位」即时逻辑帧、悬浮条收尾帧与拖动结束 root 重绘、隐藏时托盘缺失重试与更新轮询；历史虚拟滚动行高与可见范围测试。
- 新增测试（共 +11 条，总 561）：`backup.rs`（完整备份 roundtrip、密码不泄露、坏格式/未来版本/坏快捷键/坏性能统计拒绝）、`history.rs`（replace_all 写盘与失败回滚、超上限截断）、`perf.rs`（备份导出/替换/坏数据拒绝与现数据不变）、`webdav/protocol.rs`（备份 URL 与 MKCOL 目录）、`webdav/tests.rs`（客户端 403→MKCOL 上传/下载/404/认证失败、服务后台备份恢复快照与 pending_restore 清理）、`main.rs`（字体只读映射 Borrowed 且可排版中文）、`ui.rs`（WebDAV 两行按钮等宽与顺序、未保存/缺地址拦截、恢复确认弹窗摘要与收起清理、历史虚拟滚动只画可见行与 47px 行距、事件驱动调度辅助函数）。

## 六、模块与文件清单

- 修改：
  - `src/backup.rs`：`FullBackupPreview` / `build_full_backup` / `parse_full_backup`（配置 + 历史 + 性能统计，不含 WebDAV 密码）及测试。
  - `src/history.rs`：`replace_all` 与测试。
  - `src/perf.rs`：`export_backup_json` / `validate_backup_json` / `replace_from_backup_json` 与测试。
  - `src/webdav/protocol.rs`：`BACKUP_DIR` / `BACKUP_FILE_NAME` / `build_backup_url` 与测试。
  - `src/webdav/client.rs`：`upload_backup` / `download_backup`（16MB 上限、ETag 保护、404 提示、403/404/409 MKCOL 重试）。
  - `src/webdav/state.rs` / `mod.rs`：`CloudOp`、`WebdavCloudResult`、快照 `cloud_op` / `cloud_result`。
  - `src/webdav/service.rs`：`backup_to_cloud` / `download_cloud_backup` / `take_pending_restore` / `clear_pending_restore` 与测试。
  - `src/ui.rs`：WebDAV 两行按钮、立即备份/恢复备份、恢复确认弹窗、`apply_cloud_restore`、云端提示与结果；`update_polling_needed` / `status_remaining` / `needs_live_refresh` / `needs_immediate_logic_tick`；历史虚拟滚动 `HISTORY_ROW_H/GAP`；测试。
  - `src/main.rs`：字体只读映射 `map_font_file` / `load_font_data`；托盘事件回调队列、`TRAY_OPEN_REQUESTED`、唤醒等待线程 `wake_pending`、`schedule_repaint`；输入补帧、托盘缺失重试、隐藏更新轮询与焦点补帧；测试。
  - `src/overlay.rs`：收尾帧与拖动结束 `request_repaint_of(ROOT)`。
  - `Cargo.toml` / `Cargo.lock`：版本升至 `1.9.2`（无依赖包增删）。
- 文档：新增本文件、`v1.9.2-版本简介.md`、`云端备份与内存GPU优化实现报告-v1.9.2.md`、`GITHUB发布文案-v1.9.2.md`、`GITHUB_RELEASE_v1.9.2_EN.md`；更新 `README.md`、`版本历史.md`、`自动更新方案.md`、`AI语音模型功能开关模块开发方案.md`、`THIRD_PARTY_NOTICES.md`。

## 七、测试矩阵

| 项目 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过 |
| `cargo check --locked` | 通过 |
| `cargo test --locked` | **561 通过 / 0 失败 / 11 ignored**（v1.9.1 为 550 通过 / 11 ignored） |
| `cargo clippy --all-targets --locked -- -D warnings` | 零警告 |
| `cargo build --release --locked` | 成功；`dist\BBVoxi-1.9.2.exe` 11,126,784 字节，SHA-256 已核对 |
| 云端备份格式测试 | 配置+历史+统计完整还原；明文密码/DPAPI 密文不出现；坏格式/未来版本/非法快捷键/缺失或过新性能统计拒绝 |
| 历史/统计恢复测试 | 整份替换写入磁盘；写盘失败回滚内存并报错；历史超 500 截断；性能统计拒绝空值/缺版本/过高版本且不改现有数据 |
| WebDAV 客户端测试 | 模拟服务器父目录缺失 PUT 返回 403 时自动 MKCOL 后上传成功；备份在独立 `bbvoxi/backup.json` 不碰剪贴板文件；下载字节一致；404 提示先备份；401 认证失败 |
| WebDAV 服务测试 | 默认关闭服务也能后台备份/读取；成功/失败写快照且不泄露密码；校验成功进入 pending_restore 可被取走/清空；坏 JSON 拒绝 |
| 界面测试 | WebDAV 两行五按钮等宽与左右贴边（580/520）；未保存/缺地址拦截；恢复确认弹窗摘要；窗口收起清预览；历史虚拟滚动只画可见行且行距 47px；重绘调度辅助函数 |
| 字体内存测试 | Release 与 Debug 下 `load_font_data` 均为 `Cow::Borrowed`（只读映射），egui 可正常排版中文；映射失败文件返回 None |
| 11 条 ignored 手动测试 | 未运行（需真实联网 / 真实剪贴板 / 隐藏窗口毛玻璃 / 真实麦克风探测等） |

## 八、已知问题与限制

- 未做真机 GUI / 弹窗人工测试：云端备份/恢复按钮与确认框、事件驱动后的托盘/唤醒/悬浮条交互需主人打开软件肉眼验收。
- 未连接真实 WebDAV 服务器做本版在线回归：恢复/备份用模拟 WebDAV 服务器验证（覆盖与主人局域网 Go 服务器一致的 403→MKCOL 行为）；实机请先「测试连接」再点「立即备份」。
- 云端备份只保留一份固定文件 `bbvoxi/backup.json`，再次备份会覆盖前一次。
- 备份包含明文 API Key（请勿外传）；不包含 WebDAV 密码与 P2P 配对/身份信息；恢复会整份覆盖本机设置/历史/统计（已先另存 `config.before-import.json`）。
- 内存大头为显卡驱动与 egui/eframe 框架，本版未更换渲染后端；空闲时「设备互联」页每 0.5 秒刷新同步状态约有 0.1%~0.3% GPU，其它页面空闲接近 0%。
- 未用真实 API Key 在线回归语音识别（ASR 代码未改动）。

## 九、升级指南（1.9.1 → 1.9.2）

1. 托盘右键退出旧版 BBVoxi，运行 `BBVoxi-1.9.2.exe`（可替换旧文件）。
2. 配置版本 3 原样沿用；API Key、历史、性能统计、P2P 配对、WebDAV 设置、悬浮条位置等全部保留。
3. 打开「设备互联」页：WebDAV 卡片底部变为两行按钮（测试连接/立即同步；立即备份/恢复备份/保存配置）；先测试连接，再点「立即备份」；恢复前会弹确认框，确认前不动本机数据。
4. 停在「语音服务」页不动，任务管理器 GPU 占用应从 2%~3% 降到接近 0%；历史记录很多时历史列表内存更低。
5. 发布 GitHub Release 时上传 `dist\BBVoxi-1.9.2.exe`，Tag 设为 `1.9.2`（或 `v1.9.2`），旧版「检查更新」会自动匹配文件名 `BBVoxi-1.9.2.exe`。

## 十、版权与许可

- 项目代码：GPL-3.0-or-later，见 [LICENSE](../LICENSE)。
- 本版无新增直接依赖；系统字体改为运行时只读映射（不随软件分发字体文件），第三方组件与许可证清单见 [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)。
