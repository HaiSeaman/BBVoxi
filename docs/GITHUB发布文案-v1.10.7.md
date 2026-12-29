# BBVoxi v1.10.7 更新说明

## 一句话

彻底修复「重装/发版后 API Key 与 WebDAV 配置丢失」的严重 Bug（根因并非安装包，而是 UI 单元测试误点「保存」覆盖了真实 `config.json`），增加单测目录硬拦截与 `config.prev.json` 凭据滚动快照保护。

## 本次更新

### 1. 根因修复与单测目录硬隔离

- **定位确认**：`installer/BBVoxi.iss` 从不触碰 `%APPDATA%\BBVoxi`；真正元凶是 v1.10.2 引入的 `price_entered_in_input_persists_and_shows_after_restart` 单测，它在 `Config::default()` 下模拟点击底部「保存」，直接覆盖了真实的 `config.json`。
- **硬拦截护栏**：`storage::data_dir()` 与 `backup::default_path()` 加入 `if cfg!(test)` 硬拦截（零警告），单元测试再也无法访问真实用户目录或程序目录。
- **路径注入与收口**：`SettingsApp` 新增 `config_path` 注入，将全部 10 处配置写盘点统一收口到 `persist_config` / `before_import_backup_path` / `save_config_to_opt`；修复相关测试并新增 4 项回归测试。

### 2. 生产凭据滚动快照保护（`config.prev.json`）

- 覆盖正式 `config.json` 前，若旧文件含有非空 API Key 或 WebDAV 字段且新配置改动或清空其中任一项（含 `password_enc` 从有变无；规避 DPAPI 随机盐误判，仅改主题/新增其他家密钥不会触发），先原子备份旧配置至 `config.prev.json`。
- 清空凭据前若快照备份失败，立即中止覆盖以保护原文件；加载空的正式 `config.json` 且存在快照时写入恢复提示日志。

### 3. 备份路径说明增强

- 为「导出配置 / 导入配置」补充悬停提示，明确说明安装版 `bbvoxi-backup.json` 位于程序目录 `LocalAppData\Programs\BBVoxi\`（不改动界面布局）。

## 验证结果

- `rustfmt --check`（改动 4 个 Rust 文件）：通过
- `cargo clippy --all-targets --locked -- -D warnings`：零警告
- 主程序 `cargo test --locked --quiet`：**797 passed / 0 failed / 21 ignored**（零警告；测试前后真实 `%APPDATA%\BBVoxi\config.json` SHA-256 与修改时间完全一致）
- 本地构建产物（Inno Setup 6.7.3）：
  - 便携版 `dist\BBVoxi.exe`：**11,740,160 字节**，SHA-256 `B492CF0CE80321282290B5DF2575B6CF0B5F2D642B3EFD8024AFF075270CA1ED`
  - 安装版 `dist\BBVoxi-Setup.exe`：**6,052,647 字节**，SHA-256 `E7416A90695CA33BCC7955F9C92177D38F8F1056AEE11119F3AD237BCCA2933E`（PE `1.10.7`）
- 注：GitHub Release 附件由 Actions（Rust 1.92.0）编译上传，自动更新校验以 Release 资产自带的 `sha256` digest 为准。

## 兼容与升级

- 配置版本仍 3、`perf.json` 仍 4、`history.json` 格式不变、直接依赖仍 24 个无增删、AI 翻译插件仍 `1.0.1`（未改动）；升级/卸载保留 `%APPDATA%\BBVoxi\` 全部用户数据。
- 1.10.3 / 1.10.4 / 1.10.5 / 1.10.6 客户端均可直接点「检查更新」自动升级；≤1.10.2 客户端面对双资产 Release 请手动下载升级。
- 未执行真实桌面 GUI、真实安装/卸载、麦克风与 SendInput 测试；未提供代码签名。

> 详见 `docs/v1.10.7-版本简介.md`、`docs/RELEASE_v1.10.7.md`、`docs/配置丢失根因审查与修复报告-v1.10.7.md` 与 `docs/版本历史.md`。
