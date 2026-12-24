# 云端备份与内存/GPU 优化实现报告（v1.9.2）

> 日期：2026-12-24　|　版本：1.9.2　|　范围：WebDAV 云端完整备份/恢复、系统字体只读映射、事件驱动重绘、历史记录虚拟滚动、全量审查与测试

## 一、背景与目标

1. 在现有 WebDAV 设置中增加「立即备份」「恢复备份」，备份整个软件的数据（设置、API Key、历史记录、性能统计），恢复前确认、恢复可回退。
2. 降低软件常驻（热）内存：主人反馈运行占用约 130MB，要求在不改变性能、界面与功能模块的情况下优化。
3. 解决空闲时长期占用 2%~3% GPU 的问题。
4. 所有改动严格遵守：不改动语音识别协议与参数、不改动悬浮条交互协议、不改动 P2P/WebDAV 剪贴板同步协议、不新增/删除直接依赖、不改变界面外观与功能。

## 二、WebDAV 云端完整备份 / 恢复备份

### 2.1 可行性（RFC 4918）

WebDAV 是通用远程文件存储：`PUT` 可写入任意非集合资源、`GET` 读取、`MKCOL` 创建集合；父集合不存在时规范要求返回 409，某些 Go 实现（主人局域网服务器）返回 403。现有 `WebdavClient::put_with_mkcol` 已对 403/404/409 统一自动逐级 `MKCOL` 后重试 `PUT`，因此**直接复用现有 WebDAV 配置即可**，不需要新增第二套 WebDAV。备份文件放在远程目录下独立的 `bbvoxi/` 子目录，避免与手机 XIME 插件的 `clipboard/current.json`、`clipboard/blobs/` 冲突。

### 2.2 备份格式与内容

- 路径：`{davUrl}/{remotePath}/bbvoxi/backup.json`（`protocol::BACKUP_DIR = "bbvoxi"`、`BACKUP_FILE_NAME = "backup.json"`、`build_backup_url`）。
- 格式标识：`format = "bbvoxi-full-backup"`、`format_version = 1`，字段：`exported_at`、`app_version`、`config`、`history.entries`、`perf`。
- 配置：`Config` 全量，导出前 `webdav.clear_password()` 清空明文 `password` 与 `password_enc`（与本地 `bbvoxi-backup.json` 同口径）；三家 API Key 明文保留以便恢复后直接可用；界面与确认弹窗均提醒备份含敏感信息。
- 历史：`Entry` 列表，导出/解析/写入三处都截断到 `MAX_ENTRIES = 500`。
- 统计：`perf::export_backup_json()` 导出的 `perf.json` 落盘结构（v4 版本、模型使用时长/单价/条数/字数、识别性能、10 分钟分桶、最近失败）。
- 不包含：WebDAV 密码（明文与 DPAPI 密文）、P2P 身份/配对表（`p2p/`）、日志。

### 2.3 解析校验（确认前完成）

`backup::parse_full_backup(bytes)`：
1. 解析 JSON，检查 `format` 必须为 `bbvoxi-full-backup`；
2. 先检查 `format_version`：高于当前版本提示「版本较新，请先升级软件」；0 或缺失报无效/缺版本；
3. 反序列化完整结构（含配置、历史、统计），失败给出中文原因；
4. 配置走 `config::normalize_imported`（旧版字段迁移、夹紧、去空白、清 WebDAV 密码），并用 `hotkey::parse` 验证快捷键合法；
5. 统计走 `perf::validate_backup_json`：版本检查、`serde_json::from_value::<Disk>`、`normalize` 合并重复与清理非法单价、`prune_buckets` 丢弃 31 天外旧桶；
6. 任一环节失败都拒绝恢复，**不动本机任何数据**。

### 2.4 恢复应用流程

界面 `apply_cloud_restore(ctx, preview)`：
1. 若备份中 `webdav.server_url` 与 `webdav.username` 和本机当前保存值一致，把本机当前 WebDAV 密码写回恢复后的配置（`apply_import` 保存时会重新 DPAPI 加密），避免恢复后 WebDAV 同步立刻 401 掉线；不一致则留空，由主人重新填写；
2. 复用 `apply_import`：先把当前配置原子另存 `config.before-import.json`，再原子写入新 `config.json`，刷新快捷键、主题、共享配置、P2P 剪贴板同步配置、WebDAV 服务配置与界面编辑区/已保存副本；
3. `History::replace_all(preview.history)`：`write_lock` 内整份替换内存并原子写盘，写盘失败恢复内存原状并返回错误；
4. `Perf::replace_from_backup_json(preview.perf)`：校验并整理后，`write_lock` 内整份替换内存并原子写盘，写盘失败回滚内存；
5. 清空性能统计页缓存（`perf_price_inputs`、`perf_mic_probe`、`perf_mic_probed_for`、`perf_clear_confirm`），按恢复后的数据重新加载；
6. `shared.repaint()` 并显示底部状态「已从云端恢复备份并立即生效」；部分失败（配置已恢复但历史/统计失败）如实报告。

### 2.5 后台服务与界面

- `WebdavService` 新增独立短线程操作，不依赖「启用 WebDAV 同步」开关：
  - `backup_to_cloud(cfg, payload)`：上传到 `bbvoxi/backup.json`，成功写「已备份到云端（配置 + 历史记录 + 性能统计，共 N KB）：时间」，失败写「云端备份失败：原因」；
  - `download_cloud_backup(cfg)`：下载校验成功后将 `FullBackupPreview` 存入 `pending_restore`，失败写「读取云端备份失败：原因」；
  - `take_pending_restore()` / `clear_pending_restore()` 供界面取走确认/窗口收起时丢弃；
  - 快照新增 `cloud_op: Option<CloudOp>`、`cloud_result: Option<WebdavCloudResult>`（`ok/message/at`），用于禁用按钮与展示状态；日志/快照不包含密码。
- 客户端 `upload_backup` / `download_backup`：16MB 大小上限；上传临时保存/恢复 `etag` 避免把备份文件 ETag 写进剪贴板缓存；下载空文件/404（「云端还没有备份文件，请先点『立即备份』」）/401/403/网络错误均有分类文案；403/404/409 自动 MKCOL 重试。
- 界面（设备互联页 WebDAV 卡片）：
  - 按钮两行等宽铺满：第一行 `测试连接 | 立即同步`，第二行 `立即备份 | 恢复备份 | 保存配置`；进行中显示 `备份中…`/`读取中…` 并禁用对应按钮；
  - 卡片增加云端备份范围与敏感提示（含明文 API Key、不含 WebDAV 密码与 P2P 配对信息、恢复会覆盖本机数据）与云端结果行；
  - 「立即备份」「恢复备份」入口先检查 `has_unsaved_changes` 与 `server_url` 非空，拦截时给明确提示；
  - 恢复确认弹窗展示备份摘要（备份时间、来源版本、当前服务商、个人词典/敏感词数量、是否含 API Key、历史条数、含性能统计）与覆盖/密码说明；点「恢复并生效」执行恢复，取消或点背景/按 Esc 放弃；`dismiss_transient_dialogs` 同时清理确认弹窗预览与 `pending_restore`。
- 远程目录说明文案同步更新：「如填 xime → 剪贴板为 dav/xime/clipboard/current.json，云端备份为 dav/xime/bbvoxi/backup.json」。

## 三、系统字体只读映射（内存优化）

### 3.1 根因分析

`main.rs::setup_cjk_font` 原实现：`std::fs::read(字体路径)` → `egui::FontData::from_owned(data)`（`font: Cow::Owned(Vec<u8>)`）→ 放入 `FontDefinitions`。egui 0.35 的 `epaint::text::fonts::FontsImpl::new` 调用 `blob_from_font_data(font_data)`：
```rust
match data.clone().font {
    Cow::Borrowed(bytes) => Arc::new(bytes) as Blob, // 不复制，只存静态切片指针
    Cow::Owned(bytes) => Arc::new(bytes) as Blob,    // 先 clone() 整个 Vec → 第二份完整拷贝
}
```
因此 4 个系统字体（`msyh.ttc` 18.79MB、`msyhbd.ttc` 16.10MB、`segoeui.ttf` 0.91MB、`segoeuib.ttf` 0.91MB，合计 36.7MB）在私有堆里变成两份（约 73.4MB）。

无界面 PSAPI 探针（`cargo test` 单独运行，创建 `egui::Context` → `setup_cjk_font` → `setup_style` → 画一帧含中文 label，比较 `GetProcessMemoryInfo` 前后）：旧实现私有内存增量 **+76,128KB**、工作集增量 **+82,084KB**。

### 3.2 修复

- `main.rs::map_font_file(path) -> Option<&'static [u8]>`（Windows）：
  - `File::open` → `CreateFileMappingW(hFile, None, PAGE_READONLY, len_hi, len_lo, None)`；
  - `MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0)` 映射整个文件；
  - 关闭 mapping 句柄并 `drop(file)`：按 Windows 文档，关闭映射对象/文件句柄不撤销视图，系统保持文件打开直到最后一个视图解除映射；字体视图活到进程退出、永不解除映射，因此安全地作为 `&'static [u8]`；
  - 任何一步失败返回 `None`（不 panic）。
- `main.rs::load_font_data(path) -> Option<egui::FontData>`：优先 `FontData::from_static(mapped)`（`Cow::Borrowed`，egui 不再复制）；映射失败才退回 `std::fs::read(path).ok().map(FontData::from_owned)`（保持降级可用）。
- `setup_cjk_font` 的拉丁字体、中文常规（候选链 `msyh.ttc` → `simhei.ttf`）、中文粗体（`msyhbd.ttc`）全部改走 `load_font_data`；字体键名、字族顺序（`latin`/`latin_bold`/`cjk`/`cjk_bold`/`hud`）、`bold` 字族注册逻辑完全不变。

### 3.3 验证

- 同一套探针修复后：字体+首帧私有内存增量 **+860KB**、工作集增量 **+7,452KB**（只包含实际被读到的文件映射页与初始图集）；完整设置界面一帧私有内存增量 **+1,596KB**、工作集 **+13,004KB**。
- 新增回归测试 `main::tests::system_fonts_are_memory_mapped_and_borrowed_not_copied`：断言 `load_font_data("C:\\Windows\\Fonts\\msyh.ttc")` 返回 `Cow::Borrowed` 且长度等于文件大小，能交给 egui 正常排版出中文（`num_galleys_in_cache > 0`），不存在的字体返回 `None`；已在 `cargo test --release` 下验证通过。
- 全量 561 项测试中大量 UI 布局/快照测试都经由 `setup_cjk_font` 使用映射字体排版，全部通过，证明外观、字体度量与行高不变。

### 3.4 剩余占用说明

修复后应用自身堆非常小（完整界面首帧约 1.6MB；500 条历史未虚拟滚动时约 18MB，虚拟滚动后约 3.7MB）。任务管理器中仍约 100MB 左右的大头是：NVIDIA OpenGL 驱动（`nvoglv64.dll`、着色器编译模块）与 eframe/egui/winit 框架；公开实测 egui+glow 空窗口在 Windows 上普遍 46~99MB。wgpu 在 NVIDIA 上还可能按 64MiB 块预分配（BAR1），且会改动悬浮条透明/DWM 等行为，因此本版按低风险方向**不更换渲染后端、不减少字体**。

## 四、事件驱动重绘（GPU 优化）

### 4.1 根因

`App::logic` 末尾无条件 `ctx.request_repaint_after(Duration::from_millis(100))`，产生 10Hz 持续帧；窗口可见时 eframe glow 每帧通过 OpenGL 重绘整窗并交换缓冲，显卡驱动因此长期占用 2%~3% GPU；窗口隐藏时 eframe 跳过绘制但 logic 仍 10Hz 空转。

### 4.2 实现

- **托盘事件**：`App::new` 注册 `MenuEvent::set_event_handler`（事件推入 `static TRAY_MENU_EVENTS: Mutex<Vec<MenuEvent>>` 后 `ctx.request_repaint()`）与 `TrayIconEvent::set_event_handler`（仅在左键 Click/DoubleClick 命中 `tray_click_opens_settings` 时置 `TRAY_OPEN_REQUESTED: AtomicBool` 并重绘，忽略悬停/移入移出等无关事件）。`logic` 改为排空队列/取原子标志，行为与原来逐条处理一致。
- **重复启动唤醒**：`App::new` 在 `wake: Some(WakeEvent)` 时启动 `bbvoxi-wake-wait` 线程，`WaitForSingleObject(handle, u32::MAX)` 阻塞等待命名事件；置位后写 `Arc<AtomicBool> wake_pending` 并 `request_repaint()`；异常返回值时 sleep 500ms 防忙等。`logic` 用 `wake.is_some() && wake_pending.swap(false)` 判断；`WakeEvent::poll` 保留为 `#[cfg(test)]` 供原测试使用。
- **按需调度**：`App::ui` 末尾调用 `schedule_repaint(ctx)`：
  - `settings.needs_immediate_logic_tick()`（`hide_requested || restart_requested || overlay_pos_reset`）→ `ctx.request_repaint()`，保证界面当帧改状态、主程序下一帧 logic 立即执行（收起窗口、重启退出、悬浮条重新定位）；
  - `settings.update_polling_needed()`（`Checking | Downloading | Restarting`）→ 100ms；
  - `settings.status_remaining()` → 在状态条到期那一刻补一帧（到期后 `expire_status` 清除，不再续帧）；
  - `settings.needs_live_refresh()`（当前 `Tab::P2P`）→ 500ms，用于设备互联页配对倒计时与 P2P/WebDAV/备份/测试连接状态刷新；
  - 其余情况不安排重绘。
- **输入补帧**：`App::ui` 中若 `ui.ctx().input(|i| !i.events.is_empty())` 则 `request_repaint()` 多画一帧，确保点击后当帧才改状态的弹窗关闭、底部状态消息等下一帧立刻反映；无输入自动停止。
- **隐藏窗口 logic 末尾**：保留 `update_polling_needed()` 100ms（更新下载/重启在窗口隐藏时也能收消息）、托盘未创建时的 30 秒重试调度（`tray.is_none()` 按 `tray_failed_at` 计算下次重试并至少 1s）、`pending_focus_at.is_some()` 立即补帧（跨帧补发 Focus）。
- **悬浮条**：
  - `overlay::paint` 的收尾帧（`live` 为 `None`）调用 `ui.ctx().request_repaint_of(egui::ViewportId::ROOT)`，让主窗口 logic 下一帧把已结束的悬浮视口注销并释放毛玻璃窗口（子视口回调里直接 `request_repaint` 只会重绘本视口）；
  - 拖动结束保存新位置后同样 `request_repaint_of(ROOT)`，让主逻辑及时 `take_pos_to_persist` 落盘并同步给设置页；
  - 录音中悬浮条仍每 16ms、识别中每 33ms 由子视口自行重绘；淡出动画期间也由子视口续帧，结束后走收尾帧唤醒 root。

### 4.3 验证

- 新增单测 `ui::layout::repaint_scheduling_helpers_only_ask_when_needed`：空闲不要求轮询/不安排状态帧/非设备互联页不实时刷新；P2P 页需要刷新；刚设置状态剩余时间接近 10 秒；Checking/Downloading/Restarting 需要轮询，Idle/Failed/Installed 不需要；hide/restart/overlay_pos_reset 标记触发即时 logic 帧。
- 逻辑审查覆盖：托盘点击/菜单/退出、重复双击 exe 唤醒、窗口隐藏录音悬浮条出现/淡出/拖动、更新检查/下载/重启进度、状态条 10 秒消失、P2P/WebDAV 状态刷新均有明确唤醒路径；托盘创建失败自动重试不失去入口。
- 预期效果：窗口打开停在「语音服务」等页面空闲时 GPU 占用接近 0%；「设备互联」页因 0.5 秒刷新约 0.1%~0.3%；录音/识别中按需保持原有帧率。

## 五、历史记录虚拟滚动

- 原实现：`ScrollArea::vertical().show(...)` 遍历全部（最多 500 条）历史，逐条 `history_entry` 排版；off-screen 行虽不最终绘制，但仍创建 galley/排版数据并占用缓存与字形图集。
- 新实现：`ui.spacing_mut().item_spacing.y = HISTORY_ROW_GAP(5.0)` + `ScrollArea::show_rows(ui, HISTORY_ROW_H(42.0), entries.len(), |ui, range| for entry in &entries[range] { history_entry(...) })`。
  - 行高实测：紧凑单行内容 + Frame 上下内边距固定 42px（egui 逻辑点，字体/主题相同时不随 DPI 变化）；行距 = 42 + 5 = 47px；
  - 复制按钮闭包内仍调用 `clipboard::write_text_verified` 并设置底部状态，行为不变；滚动范围 = `47 × 条数 - 5`，与逐条排版一致。
- 验证：新增布局测试 `ui::layout::history_list_virtualizes_offscreen_rows`（500 条中文）：最新条目（索引 499）与第二条（498）都绘制且 y 差 = 47±0.75px；屏幕外最底部的第 0 条不绘制；绘制出的历史条目数 > 0 且 < 100。
- 无界面探针（500 条中文，Service 页，`max_texture_side=16384`）：私有内存增量 18,372KB → 3,664KB，工作集增量 30,400KB → 15,476KB，字体图集 16384×64 → 16384×32（4MB→2MB），galleys 1039 → 53。

## 六、审查修复记录

- 云端备份解析先校验 `format`/`format_version`，避免未来版本被误报为「内容格式不对」；历史/统计恢复都持 `write_lock` 并写盘失败回滚。
- 恢复备份保留本机 WebDAV 密码的条件收紧为「服务器地址与用户名都相同」；清理性能统计页缓存；窗口收起清理 `cloud_restore_preview` 与 `clear_pending_restore()`；备份/恢复入口要求未保存改动为 0 且已填服务器地址。
- 事件驱动后审查并补上：`needs_immediate_logic_tick` 覆盖收起窗口/重启退出/悬浮条重新定位；悬浮条收尾帧与拖动结束用 ROOT 重绘；隐藏窗口的更新轮询、托盘重试、焦点补帧；用户输入后补一帧避免弹窗/状态消息滞留。
- 历史虚拟滚动测试发现并修正了行高初值（早期按 32px 估算，实际 42px；现由测试钉住 47px 行距，避免以后字体/样式改动悄悄错位）。
- 未改动：`session.rs` 语音识别服务商协议、`overlay.rs` 悬浮条绘制协议（仅加两次 ROOT 重绘）、P2P/WebDAV 剪贴板同步数据格式、全部配置字段与 `config.json` v3 / `perf.json` v4 结构。

## 七、全量验证

| 项目 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过 |
| `cargo check --locked` | 通过 |
| `cargo test --locked` | **561 通过 / 0 失败 / 11 ignored** |
| `cargo clippy --all-targets --locked -- -D warnings` | 零警告 |
| `cargo test --release system_fonts_are_memory_mapped_and_borrowed_not_copied` | 通过（release 下字体仍为 Borrowed） |
| `cargo build --release --locked` | 成功；`dist\BBVoxi-1.9.2.exe` 11,126,784 字节，SHA-256 `7C613F754AD17CFB01DF33A196DF3112A62E709D89CE48B97BAAADFD746096C6` |

说明：按项目规矩未做真机 GUI/弹窗人工测试，也未连接真实 WebDAV 服务器在线回归；真实硬件 GPU/内存表现需主人运行 1.9.2 验收。
