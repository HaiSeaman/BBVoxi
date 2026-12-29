# BBVoxi v1.10.5 发布说明

> 日期：2026-12-30　|　状态：✅ Stable　|　配置版本：3（无需迁移）　|　`perf.json` 结构版本：4　|　`history.json` 格式不变　|　插件协议：`api_version = 1`（AI 翻译插件 1.0.1 不变）
> 主题：**双版本发布与自动更新系统（便携版 `BBVoxi.exe` + Windows 安装版 `BBVoxi-Setup.exe`）+ 安装标记识别 + 安装版静默覆盖升级与原子备份回滚 + 三轮独立审查与 P1 修复**

## 一、包信息

| 项目 | 内容 |
|---|---|
| 版本号 | `Cargo.toml` / `Cargo.lock` = `1.10.5`；界面右下角与更新弹窗显示 `v1.10.5` |
| 便携版产物 | `dist\BBVoxi.exe`（固定名，不带版本号后缀），**11,659,776 字节** |
| 便携版 SHA-256 | `82D117BC7FB27E16AE63E41A8986B2BC16D3D6FE4088DCDC491383A8017AC0E8`（与 `target\release\bbvoxi.exe` 一致，`MZ` 头，二进制内含版本串 `1.10.5`） |
| Windows 安装版产物 | `dist\BBVoxi-Setup.exe`（Inno Setup 6 编译，固定名），**6,038,576 字节** |
| 安装版 SHA-256 | `A6CFBD7FB3D07443A04181A9DF2599A9D0178A0A56C61AB4DE130E610A583FE8`（`MZ` 头，PE 版本信息 `1.10.5`，内嵌同一份 `dist\BBVoxi.exe` 与 `BBVoxi.install` 标记） |
| 构建时间 | 2026-12-30 00:46:42（本机 `cargo build --release --locked` 与 Inno Setup 6.7.3 编译；CI 固定 Rust 1.92.0，云端产物的字节大小/哈希与本地包可能不同，自动更新以 GitHub Release 资产自带 `digest` 为准） |
| 运行平台 | Windows 10 1809+ / Windows 11（x86_64） |
| 默认安装目录（安装版） | `%LOCALAPPDATA%\Programs\BBVoxi`（`PrivilegesRequired=lowest` 当前用户安装，不需要管理员权限；升级保留自定义安装目录） |
| 用户数据目录 | `%APPDATA%\BBVoxi\`（便携版与安装版共用，升级/卸载均不删除） |
| 直接依赖 | 24 个（与 1.10.4 相同，无新增/删除） |
| 配套插件 | AI 翻译插件仍为 **1.0.1**（协议 `api_version = 1`，本版无改动） |
| 项目许可证 | GPL-3.0-or-later（第三方声明见 `THIRD_PARTY_NOTICES.md`） |
| 最低 Rust（源码构建） | 1.92 |
| 基线版本 | 上一正式版 `1.10.4`（tag `1.10.4`，提交 `3ba77ae`） |

## 二、一句话定位

同一份主程序、版本号与 GitHub Release 同时发布便携版与 Windows 安装版：程序自动识别发行类型、只下载对应资产并强制校验 SHA-256，安装版安全覆盖升级且完整保留用户数据。

## 三、本版更新（按领域）

### 1. 双版本发行与 GitHub Release 双资产

- 同一版本同时生成两个固定名称资产：便携版 **`BBVoxi.exe`**（保留原固定名，旧客户端仍优先识别）与 Windows 安装版 **`BBVoxi-Setup.exe`**（Inno Setup 6），共用同一份 Rust 构建产物、同一版本号、同一 Release 与更新说明。
- `.github/workflows/release-windows.yml`：
  - 保持 `[0-9]*` 不带 v 标签触发、Rust 1.92.0 固定工具链与原有便携版构建/复制逻辑；
  - 新增 Inno Setup 编译步骤：从 PATH、常见安装目录查找 `ISCC.exe`，缺失时 `choco install innosetup` 兜底并检查退出码；以 `/DAppVersion=$TAG_NAME` 编译 `installer/BBVoxi.iss`，校验生成 `dist/BBVoxi-Setup.exe`；
  - 发布前确认两个文件均存在（缺失不创建 Release）；首次 `gh release create` 同时上传两个资产，已有 Release 使用 `gh release upload --clobber` 同时替换两个附件；GitHub 为两个资产分别生成 SHA-256 `digest`。
- 1.10.3/1.10.4 客户端仍精确匹配 `BBVoxi.exe`，可直接自动升级到 1.10.5；≤1.10.2 老客户端依赖“单 exe 兜底”，面对双 EXE Release 需手动升级。

### 2. 发行类型识别（不靠路径猜、不需要管理员权限）

- 新增 `ReleaseKind::{Portable, Installed}` 与 `ReleaseKind::detect_for_exe/current`：仅判断当前 EXE 同目录是否存在安装标记文件 `BBVoxi.install`（Inno Setup `[Files]` 安装并进入卸载日志，卸载自动删除）。
- 便携版目录永不生成该标记；已发布旧便携版目录没有标记自动识别为便携版，向后兼容。不依赖路径包含 `Program Files`/`AppData` 判断、不需要管理员权限、不改变现有 `%APPDATA%\BBVoxi` 数据目录。
- UI 启动时识别一次并缓存，更新查询、资产选择、弹窗文案与重启方式全部自动分流，用户无需手动选择版本。

### 3. 双资产选择与强制 SHA-256

- `parse_release_for(kind, json)` / `latest(kind)`：
  - **便携版**：只选 `BBVoxi.exe`（忽略大小写）→ 兼容旧命名 `BBVoxi-<版本>.exe` → 排除 `BBVoxi-Setup.exe` 后的单 exe 兜底，绝不把安装包当便携版；
  - **安装版**：只认 `BBVoxi-Setup.exe`，Release 未提供时返回明确中文错误，绝不回退下载便携版；
  - 两种发行类型都强制 GitHub `sha256:<64 位十六进制>` 指纹校验；缺失/算法非 sha256/格式非法/下载文件不一致一律删除下载包并拒绝安装，界面保留「手动下载」入口。
- 下载路径：便携版仍在 EXE 同目录 `BBVoxi-<版本>.new.exe`（先 `precheck_dir` 检查目录可写）；安装版在用户临时目录 `%TEMP%\BBVoxi\BBVoxi-Setup-<清洗版本>.exe`，不向安装目录/Program Files 写入，版本号经清洗防路径穿越。

### 4. 便携版更新流程（保持不变）

- 便携版维持原有：查询 → 确认 → 下载到 EXE 同目录 → 强制 SHA-256 → 原子写 `BBVoxi.bak.exe` → `self-replace` 替换自身 → 弹窗确认 → 启动 `--updated --settings` 新进程并做 500ms 存活检查，失败恢复旧版本备份；正常启动后清理备份。安装版专用逻辑不会进入便携版路径。

### 5. 安装版安全覆盖升级（`installer/BBVoxi.iss` + `src/main.rs` + `src/ui.rs` + `src/update.rs`）

- **安装脚本**：固定 `AppId`；默认 `%LOCALAPPDATA%\Programs\BBVoxi`；`PrivilegesRequired=lowest` 不要求管理员权限；`x64compatible`；中文语言；开始菜单快捷方式 + 默认不勾选的桌面快捷方式；`UsePreviousAppDir` 保留用户自定义安装目录；升级不动 `{app}\plugins` 程序插件目录。
- **升级时序**：
  1. UI 安装版点「立刻重启」只记录重启请求（不启动后台线程/安装程序）；
  2. `main` 在真正退出前再次确认没有录音/识别/未保存改动，被拦下则恢复「更新已就绪」弹窗且**不会留下等待中的安装程序**；
  3. 通过后同步启动静默安装程序：`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /UPDATEMODE=1 /RESTARTAPP=1 /OLDPID=<当前进程 PID>`；启动失败时旧程序保持运行并显示中文错误；
  4. 启动成功后 `main` 按顺序 `flush_persistence → clipboard_sync.shutdown → webdav_sync.shutdown → shutdown_plugins → tray=None → process::exit(0)` 完成数据落盘、服务/插件关闭、托盘析构与进程退出；
  5. 安装程序 `InitializeSetup` 通过 `OpenProcess(SYNCHRONIZE)` + `WaitForSingleObject` 等待旧进程对象真正退出，再确认单实例互斥量释放（超时安全中止，不强行关闭旧进程）；
  6. `PrepareToInstall` 用 `CreateFileW(GENERIC_WRITE)` 探测旧 EXE 可写并每 100ms 重试最多 15 秒；超时返回中文错误安全中止，不覆盖任何文件；
  7. 旧 EXE 先复制为 `BBVoxi.exe.rollback.tmp`，检查 `FileCopy` 返回值后再 `RenameFile` 为 `BBVoxi.exe.rollback`（备份失败中止安装）；
  8. 覆盖 `BBVoxi.exe` 与 `BBVoxi.install`；成功后 `CurStepChanged(ssPostInstall)` 清理备份；失败在 `DeinitializeSetup` 用备份恢复旧 EXE，且**仅当恢复 `FileCopy` 成功才删除备份**，恢复失败保留唯一备份；
  9. `[Run]` 仅在 `/UPDATEMODE=1` 且 `/RESTARTAPP=1` 时，于安装完成后以 `--updated --settings` 拉起新版；新版等待并取得单实例锁，不会只唤醒旧程序；
  10. 新版启动与「稍后」/启动清理阶段清理 `%TEMP%\BBVoxi\BBVoxi-Setup-*.exe`（被占用时留到下次启动清理）。
- **安装版绝不调用 `self_replace`、不要求管理员权限、不在 Program Files 直接下载/替换文件**；安装版更新只认 `BBVoxi-Setup.exe`，便携版与安装版互不误下载。
- **界面**：保留现有检查/确认/进度/失败手动下载交互；更新弹窗按发行类型区分流程说明（安装版提示配置/历史/性能不会删除）、已就绪与「稍后」说明（安装版稍后清理临时安装包并提示需重新检查更新）；底部状态行按类型显示对应进度/重启文案。

### 6. 数据安全、卸载与插件目录

- 用户数据仍统一在 `%APPDATA%\BBVoxi\`：`config.json`（API Key、WebDAV 设置/DPAPI 密文）、`history.json`、`perf.json`、`p2p\identity.bin`、`p2p\peers.json`、`plugins\` 插件用户配置、`logs\` 日志；便携版与安装版共用。
- 安装版程序目录 `%LOCALAPPDATA%\Programs\BBVoxi`、程序插件 `<exe目录>\plugins` 与 AppData 插件用户配置严格分离：覆盖升级保留 `{app}\plugins`；卸载删除 `BBVoxi.exe`、`BBVoxi.install`、快捷方式、`{app}\plugins` 程序目录与回滚残留，并仅在 HKCU Run 的 `BBVoxi` 指向当前安装目录时删除开机自启项；**绝不删除或改写 `%APPDATA%\BBVoxi\`**，不提供默认删除用户数据的选项。
- 安装脚本整段不引用 `{userappdata}`/`{commonappdata}`/`%APPDATA%`；自动化测试含脚本静态约束、模拟卸载保留全部用户数据、指纹不匹配/半截下载不破坏现有程序与配置。

### 7. 三轮独立审查与修复

- 第一轮完成双版本机制实现与单元测试/编译/Clippy 验证（786 passed / 21 ignored）。
- 第二轮独立审查发现并修复 3 个 P1：
  1. **安装备份与回滚**：修复忽略 `FileCopy`/`RenameFile` 返回值、恢复失败仍删除唯一备份的问题；改为 `PrepareToInstall` 原子备份失败中止、`DeinitializeSetup` 恢复成功才删备份。
  2. **旧进程退出与 EXE 占用**：由仅等互斥量改为 `/OLDPID` + `OpenProcess`/`WaitForSingleObject` 等待进程对象退出 + 互斥量确认 + `CreateFileW` 写权限探测重试 15 秒，超时安全中止且不强行关闭旧进程。
  3. **安装程序启动与退出时序**：安装版改为 UI 只记录请求、main 最终确认后才同步启动安装程序，消除“安装程序已启动但 main 又拦下退出”留下等待安装程序与重试并发安装的竞态。
- 第三轮只读验收逐项复核第二轮修复、便携版兼容、安装版流程、用户数据、Inno Setup、GitHub Actions 与 `shared_echo.rs`，确认无 P0/P1 遗留，仅记录 P2 边界/体验/兼容建议（见下）。
- `src/clipboard_sync/shared_echo.rs` 抽出纯函数 `echo_matches` 修复并行测试用未来时间裁剪全局表导致的偶发失败；生产 `is_engine_echo` 加锁、TTL、序号宽松窗口与 hash 小写逻辑完全不变，不影响剪贴板同步回声抑制。

### 8. 模块清单（本版涉及文件）

- 源码：`src/update.rs`、`src/ui.rs`、`src/main.rs`、`src/clipboard_sync/shared_echo.rs`
- 安装与工作流：`installer/BBVoxi.iss`（新增）、`installer/BBVoxi.install`（新增）、`.github/workflows/release-windows.yml`
- 版本/文档：`Cargo.toml`、`Cargo.lock`、`README.md`、`THIRD_PARTY_NOTICES.md`、`docs/版本历史.md`、`docs/自动更新方案.md`、`docs/AI语音模型功能开关模块开发方案.md`、`docs/插件系统开发文档.md`、本说明及版本简介/发布文案/英文文案/实现与审查报告
- 未改动：`src/asr/`、`src/audio.rs`、`src/session.rs`、`src/hotkey.rs`、`src/config.rs`、`src/storage.rs`、`src/plugins/`、`plugins/bbvoxi-ai-translator/`、配置结构（版本 3）、`perf.json`（版本 4）、`history.json` 格式、插件协议 `api_version = 1`、AI 翻译插件 1.0.1

## 四、兼容与升级

- **配置兼容**：配置版本仍为 3，`perf.json` 仍为 4，`history.json` 不变；升级保留全部 API Key、WebDAV 配置、历史记录、性能统计与单价、快捷键/持久手势、主题、P2P 身份与配对、插件用户配置。
- **发行切换**：便携版与安装版共用 `%APPDATA%\BBVoxi\`，可在两者间切换而不丢数据。
- **自动更新**：1.10.3/1.10.4 便携版客户端可自动升级到 1.10.5（精确匹配 `BBVoxi.exe`）；1.10.5 安装版只下载 `BBVoxi-Setup.exe` 并覆盖升级；≤1.10.2 老客户端需手动下载升级。
- **手动升级**：便携版先退出托盘旧版再运行新 `BBVoxi.exe`；安装版直接运行 `BBVoxi-Setup.exe` 覆盖安装（默认保留原自定义安装目录）。
- **降级**：本版未新增配置字段/格式，可回退到 1.10.4 使用便携版；安装版与便携版共用数据目录，降级前仍建议备份 `%APPDATA%\BBVoxi\`。

## 五、测试与验证

- `cargo test --locked`：**786 passed / 0 failed / 21 ignored**（较 1.10.4 的 769 passed 净增 17 项通过，ignored 仍 21；新增双版本资产选择、发行类型识别、安装版不调用 `self_replace`、安装版临时路径清洗、指纹错误/半截下载不破坏程序与数据、重启计划与脚本静态约束、安装版重启时序/失败恢复/模拟卸载保留用户数据等）。
- `cargo clippy --all-targets --locked -- -D warnings`：零警告。
- `rustfmt --edition 2021 --check --config skip_children=true src/update.rs src/ui.rs src/main.rs src/clipboard_sync/shared_echo.rs`：通过。
- `cargo build --release --locked`：成功；便携版 `dist\BBVoxi.exe` **11,659,776 字节** SHA-256 `82D117BC7FB27E16AE63E41A8986B2BC16D3D6FE4088DCDC491383A8017AC0E8`。
- Inno Setup 6.7.3 本地编译 `installer\BBVoxi.iss`（`/DAppVersion=1.10.5`）：成功，仅一条 `FileCopy` 在 6.7 更名 `CopyFile` 的兼容提示（保留旧名以兼容更老 Inno 6）；安装版 `dist\BBVoxi-Setup.exe` **6,038,576 字节** SHA-256 `A6CFBD7FB3D07443A04181A9DF2599A9D0178A0A56C61AB4DE130E610A583FE8`；PE 版本信息显示 `1.10.5`；另验证两段式版本号 `/DAppVersion=1.3` 也可编译。
- 未运行任何真实桌面 GUI、真实安装/覆盖安装/卸载、桌面交互、真实麦克风、真实 SendInput 与前台窗口文字输入测试。

## 六、已知问题与限制（P2）

- Inno Setup 新增的 `OpenProcess`/`WaitForSingleObject`/`CreateFileW`/`CloseHandle` 外部 Win32 调用仅通过本地 Inno 编译与静态检查，未在真实安装流程中执行；需在真实桌面环境首次发布时人工验收。
- 静默安装内部失败可能被 `/SUPPRESSMSGBOXES` 抑制弹窗：旧 EXE 保留或由 `.rollback` 恢复，但用户可能只看到旧程序退出，需要重新启动旧程序。
- 安装过程中断电/强杀/安装程序崩溃时无自动恢复状态标记，可能留下 `BBVoxi.exe.rollback`；不会自动降级，下次安装/卸载覆盖或清理。
- 新版由 `[Run] nowait` 启动时若安装程序尚未完全退出，临时安装包清理可能失败并留到下次启动清理。
- 安装包 SHA-256 校验通过后到执行前，同用户临时目录存在理论 TOCTOU 风险（同用户权限边界）。
- 安装版「稍后」会清理临时安装包，需要再次点「检查更新」重新下载；失败后 `restart_block` 的旧错误文字在重新下载进入就绪弹窗前可能短暂保留（仅界面提示）。
- 安装版卸载会删除 `{app}\plugins` 第三方程序插件（用户配置 `%APPDATA%\BBVoxi\plugins` 保留，程序插件需重装）。
- ≤1.10.2 老客户端面对双 EXE Release 需手动升级；如未来需要可额外上传旧命名 `BBVoxi-<版本>.exe` 别名资产（会增加约 11MB 资产）。
- Inno Setup 在 CI 中由 runner 预装或 choco 兜底（未固定 choco 版本）；若 runner 安装缺少 `Languages\ChineseSimplified.isl`，工作流自动回退 `compiler:Default.isl`（安装向导英文，脚本内自定义提示仍中文，不影响生成与安装）；上传后未显式校验两个资产 digest。
- 未提供代码签名，Windows 可能提示未知发布者。

## 七、升级指南

1. 便携版用户：先退出托盘旧版 → 用新 `BBVoxi.exe` 替换旧文件（放在可写目录）→ 启动确认右下角显示 `v1.10.5`；或直接点旧版「检查更新」自动升级。
2. 安装版用户：运行 `BBVoxi-Setup.exe` 覆盖安装（保留原安装目录与 `{app}\plugins`），或在新版点「检查更新」自动下载 `BBVoxi-Setup.exe` 静默升级；启动后确认右下角显示 `v1.10.5`。
3. 升级前建议退出正在进行的语音识别；用户数据仍在 `%APPDATA%\BBVoxi\`，无需手动迁移。

## 八、安全与隐私声明

- 用户数据仍仅保存在本机 `%APPDATA%\BBVoxi\`；安装/升级/卸载不删除 API Key、WebDAV 配置、历史、性能统计、P2P 身份/配对、插件用户配置与日志。
- 自动更新对两种发行类型均强制校验 GitHub 资产公布的 64 位 SHA-256；校验失败删除下载包并拒绝安装。安装版只启动已校验的 `BBVoxi-Setup.exe`，不调用 `self_replace`、不要求管理员权限。
- 本版未新增遥测、联网上报或第三方数据收集；仅保留既有 ASR/更新/WebDAV/P2P 所需网络访问。

## 九、反馈渠道与版权许可

- 项目仓库与问题反馈：<https://github.com/HaiSeaman/BBVoxi>
- 许可证：GPL-3.0-or-later；第三方组件声明见 [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)。

## 十、本版本发布检查表

- [x] `Cargo.toml` / `Cargo.lock` 版本号更新为 `1.10.5`（自动更新版本基准）
- [x] `cargo test --locked`：786 passed / 0 failed / 21 ignored
- [x] `cargo clippy --all-targets --locked -- -D warnings` 零警告
- [x] 修改 Rust 文件 `rustfmt --check` 通过
- [x] `cargo build --release --locked` 成功并验证 `dist\BBVoxi.exe` 大小、SHA-256、`MZ` 头与版本串 `1.10.5`
- [x] Inno Setup 编译 `installer\BBVoxi.iss /DAppVersion=1.10.5` 成功并验证 `dist\BBVoxi-Setup.exe` 大小、SHA-256、`MZ` 头与 PE 版本信息 `1.10.5`
- [x] README、版本历史、自动更新方案、AI 语音开发方案、插件系统开发文档、第三方声明、发布说明/版本简介/发布文案/实现与审查报告同步 1.10.5
- [x] `main`、Tag `1.10.5` 与 GitHub Release `1.10.5` 同步指向同一提交（提交与推送后核对）
- [x] 未运行 ignored/真实桌面/真实安装/真实麦克风/真实 SendInput 测试
