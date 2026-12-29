# BBVoxi v1.10.7 发布说明

> 日期：2026-12-30　|　状态：✅ Stable　|　配置版本：3（无需迁移）　|　`perf.json` 结构版本：4　|　`history.json` 格式不变　|　插件协议：`api_version = 1`（AI 翻译插件版本仍 1.0.1）
> 主题：**修复 UI 单测误覆盖真实 `%APPDATA%\BBVoxi\config.json` 导致 API Key / WebDAV 丢失的严重 Bug + 单测目录硬隔离 + `config.prev.json` 凭据滚动快照保护**

## 一、包信息

| 项目 | 内容 |
|---|---|
| 版本号 | `Cargo.toml` / `Cargo.lock` = `1.10.7`；界面右下角与更新弹窗显示 `v1.10.7` |
| 便携版产物 | `dist\BBVoxi.exe`（固定名，不带版本号后缀），**11,740,160 字节** |
| 便携版 SHA-256（本地） | `B492CF0CE80321282290B5DF2575B6CF0B5F2D642B3EFD8024AFF075270CA1ED`（与 `target\release\bbvoxi.exe` 一致，`MZ` 头，二进制含 `1.10.7`） |
| Windows 安装版产物 | `dist\BBVoxi-Setup.exe`（Inno Setup 6.7.3 编译，固定名），**6,052,647 字节** |
| 安装版 SHA-256（本地） | `E7416A90695CA33BCC7955F9C92177D38F8F1056AEE11119F3AD237BCCA2933E`（`MZ` 头，PE `FileVersion`/`ProductVersion` = `1.10.7`，内嵌同一份 `dist\BBVoxi.exe` 与 `BBVoxi.install`） |
| 构建说明 | 本地为 `cargo build --release --locked` 与 Inno Setup 6.7.3（`ChineseSimplified.isl`）；GitHub Actions CI 固定 Rust 1.92.0，云端产物的字节大小/哈希与本地包可能不同，自动更新以 GitHub Release 资产自带 `digest` 为准 |
| 运行平台 | Windows 10 1809+ / Windows 11（x86_64） |
| 默认安装目录（安装版） | `%LOCALAPPDATA%\Programs\BBVoxi`（`PrivilegesRequired=lowest` 当前用户安装，无需管理员权限） |
| 用户数据目录 | `%APPDATA%\BBVoxi\`（便携版与安装版共用，升级/卸载均不删除） |
| 直接依赖 | 24 个（与 1.10.6 相同，无新增/删除） |
| 配套插件 | AI 翻译插件版本仍为 **1.0.1**（本版未改动 `src/plugins/` 或 `plugins/`） |
| 项目许可证 | GPL-3.0-or-later（第三方声明见 `THIRD_PARTY_NOTICES.md`） |
| 最低 Rust（源码构建） | 1.92 |
| 基线版本 | 上一正式版 `1.10.6`（tag `1.10.6`，提交 `5529e36`） |

## 二、本版修复与改进（按模块）

### 1. 根因说明（非安装包问题）

- 审查确认 `installer/BBVoxi.iss` 从不触碰 `%APPDATA%\BBVoxi`，DPAPI 加密（`src/webdav/secret.rs`）仅绑定当前 Windows 用户，不绑定 exe 路径或版本号。
- 真实根因是 v1.10.2 引入的 UI 单测 `price_entered_in_input_persists_and_shows_after_restart`（`src/ui.rs`）：它用 `Config::default()` 创建 `SettingsApp`，只重定向了 `perf.json`，随后模拟点击底部「保存」按钮（原意只是让单价输入框失焦），导致 `self.save()` → `Config::save()` → `storage::data_dir()` 将空配置原子覆盖进真实的 `%APPDATA%\BBVoxi\config.json`（与日志及 `2026-12-30 04:55:02.881` 文件重建时间吻合）。

### 2. 单测硬拦截与路径注入（`src/storage.rs`、`src/backup.rs`、`src/ui.rs`）

- `storage::data_dir()` 与 `backup::default_path()` 加入 `if cfg!(test) { panic!(...); }` 硬护栏（与 `src/log.rs` 做法一致，避免 `#[cfg(not(test))]` 引起 `unused dependency dirs` 警告）。
- `SettingsApp` 新增 `config_path: Option<PathBuf>` 及 `#[cfg(test)] with_config_path(...)`；全部 10 处写盘点统一收口到 `persist_config` / `before_import_backup_path` / `save_config_to_opt`（含 `apply_import` 的 `config.before-import.json`、悬浮条 5 处即时保存、主题即时保存、插件语音开关/快捷键、`save`）。
- `test_util::app` 默认注入独立唯一临时 `config.json` 路径；`price_entered_in_input_persists_and_shows_after_restart` 两次 `SettingsApp::new` 均显式注入临时 `config.json` 并校验写入位置。
- 「导出配置 / 导入配置」按钮新增悬停提示，明确 `bbvoxi-backup.json` 位于程序目录（安装版为 `LocalAppData\Programs\BBVoxi\`），不改动卡片高度与布局。

### 3. 生产滚动快照保护（`src/config.rs`）

- 新增 `is_main_config_path`、`has_any_credential_or_webdav`、`credential_change`、`maybe_backup_prev`：在 `Config::save_to` 覆盖正式 `config.json` 之前，若旧文件含有任意非空 ASR 凭据或 WebDAV 字段且新配置改动或清空其中任一项（含 `password_enc` 从有变无；专门规避 DPAPI 随机盐误判，仅改主题或新增其他家密钥不会触发），先原子备份原始字节为 `config.prev.json`。
- 若凭据/WebDAV 即将被清空但 `config.prev.json` 备份失败，中止覆盖以保护原文件。
- `load_from` 加载空的正式 `config.json` 且同目录存在 `config.prev.json` 时，写入恢复提示日志。
- `save_creates_dir_and_roundtrips` 改为唯一临时目录并在结束时清理。

### 4. 新增回归测试（+4）

- `storage::tests::data_dir_refuses_real_user_dir_in_tests`
- `backup::tests::default_path_refuses_exe_dir_in_tests`
- `config::tests::save_backs_up_config_prev_only_when_credentials_or_webdav_change_or_drop`
- `ui::layout::settings_app_persists_and_backs_up_only_to_injected_config_path`

### 5. 未改动模块

- `src/asr/`、`src/audio.rs`、`src/session.rs`、`src/hotkey.rs`、`src/overlay.rs`、`src/update.rs`、`src/history.rs`、`src/perf.rs`、`src/webdav/`、`src/clipboard_sync/`、`src/plugins/`、`plugins/`、`installer/`、`.github/workflows/release-windows.yml`、`assets/*` 均零改动。

## 三、测试与构建验证

- `rustfmt --edition 2021 --config skip_children=true --check src/storage.rs src/backup.rs src/config.rs src/ui.rs`：通过（退出码 0）
- `cargo clippy --all-targets --locked -- -D warnings`：零警告
- `cargo test --locked --quiet`：**797 passed / 0 failed / 21 ignored**（18.24s，零警告；较 v1.10.6 净增 4 项）
- 测试前后 `%APPDATA%\BBVoxi\config.json` SHA-256 与修改时间完全不变（`CONFIG_UNCHANGED=True`）
- `cargo build --release --locked` 与 Inno Setup 6.7.3 编译 `installer\BBVoxi.iss /DAppVersion=1.10.7`（`ChineseSimplified.isl`）均成功。
- 严格未启动 GUI、未做真实安装/卸载、未做麦克风/SendInput/桌面交互测试。

## 四、兼容与升级

- 配置版本仍 3、`perf.json` 仍 4、`history.json` 格式不变、插件协议 `api_version = 1` 不变；升级与卸载均保留 `%APPDATA%\BBVoxi\` 全部用户数据。
- 1.10.3 / 1.10.4 / 1.10.5 / 1.10.6 客户端均可直接点「检查更新」自动升级至 `1.10.7`；≤1.10.2 客户端面对双资产 Release 需手动下载升级。
- 降级：本版无存储格式变化，可退回 1.10.6。

## 五、已知限制

- 未执行真实桌面 GUI、安装/卸载、麦克风与 SendInput 交互测试。
- 未提供代码签名，Windows 可能弹出未知发布者提示。
- 本版未重打 AI 翻译插件分发包（仍为 `1.0.1`）。
