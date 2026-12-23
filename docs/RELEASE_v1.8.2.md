# BBVoxi v1.8.2 发布说明

> 日期：2026-12-24　|　状态：✅ Stable　|　配置版本：3（旧配置自动兼容，原有凭据与设置保留）
> 主题：**界面「清爽紫调」精修（真粗体 / 统一主紫 / 卡片分组 / [通用设置] 改名 / 可见滚动条 / 深色标题栏 / 默认宽 640）、设备互联 WebDAV 三按钮等宽铺满整行、全仓审查去重修复**

## 一、包信息

| 项目 | 内容 |
|---|---|
| 文件名 | `dist\BBVoxi-1.8.2.exe` |
| 大小 | 10,819,072 字节 |
| SHA-256 | `F867CC51C34CD6D8012505230C3F4ACFD57651862F31CAE004A0322ADCA15076` |
| 版本号 | `Cargo.toml` / `Cargo.lock` = `1.8.2`；界面右下角显示 `v1.8.2` |
| 构建时间 | 2026-12-24（`cargo build --release --locked`，本机 Rust 1.100.1，目标 `x86_64-pc-windows-msvc`） |
| 运行平台 | Windows 10 1809+ / Windows 11（x86_64） |
| 直接依赖 | 22 → **23 个**（新增 `raw-window-handle 0.6.2`，原本已在 `eframe` 依赖树中，无新增下载）；`Cargo.lock` 依赖包总数仍为 **298** |
| 项目许可证 | GPL-3.0-or-later（见 `LICENSE`；第三方声明见 `THIRD_PARTY_NOTICES.md`） |
| 最低 Rust（源码构建） | **1.92**（BBVoxi 仍 Edition 2021） |

## 二、一句话定位

不改语音识别与同步协议，集中精修设置界面的视觉与信息层级（统一主紫、真粗体、卡片分组、[通用设置] 改名、默认宽 640），修掉 WebDAV 三个操作按钮右侧大片空白，并完成全仓审查去重与健壮性加固。

## 三、系统与兼容要求

- 运行：Windows 10 1809+ / Windows 11（x86_64）；深色标题栏同步需要 Windows 10 20H1+ / Windows 11（老系统自动跳过，不影响功能）。
- 配置版本仍为 3：原有千问 / 豆包 / 腾讯云凭据、快捷键、悬浮条、主题、历史、统计、P2P 配对、WebDAV 配置全部保留。
- 语音识别（千问 / 豆包 / 腾讯云实时 Hy-ASR）与 P2P / WebDAV 同步协议**本版没有任何变化**。
- 界面字体优先使用系统自带的 Segoe UI / 微软雅黑；字体文件缺失时自动回退，不会报错。

## 四、安装与首次运行

1. 托盘右键退出旧版 BBVoxi。
2. 用 `BBVoxi-1.8.2.exe` 替换旧 exe 或直接运行新文件；设置窗右下角应显示 `v1.8.2`。
3. 无需迁移配置：老配置自动兼容。

## 五、本版主要变化

### 1. 界面视觉第一步：清爽紫调（只动皮肤，不动功能）
- **调色板统一**：浅色 / 深色主题统一为「一个主紫（浅 `#5B21B6` / 深 `#7A50EE`）+ 中性灰 + 状态色」；删除页签下方三色极光渐变、统计胶囊里的珊瑚 / 蓝紫圆徽章，统计胶囊改为纯文字「时长 … ｜ 条数 … ｜ 识别 …」+ 细分隔线；关闭态开关轨道略加深；卡片圆角 14→16、浅色投影带紫调更柔和。
- **真粗体字族**：`main.rs` 加载 Segoe UI / Segoe UI Bold / 微软雅黑常规 / 微软雅黑粗体，注册 `bold` 字族（`ui::BOLD_FAMILY`）；品牌名、卡片标题、行标题、选中页签、主按钮、状态胶囊改用真粗体。egui 的 `.strong()` 只改颜色不加粗，这是旧界面偏「平」的主因。
- **文案瘦身**：通用设置页每行说明压成一句短话，完整解释放悬停提示；警告信息保留。
- **可见滚动条**：主内容区改为显示 6px 细圆角淡紫滚动条（平时淡显、悬停加深），不再隐藏。
- **深色标题栏**：新增直接依赖 `raw-window-handle 0.6`（读取主窗口原生句柄），深色主题下通过 `DwmSetWindowAttribute` 让 Windows 原生标题栏同步变深；失败静默忽略。

### 2. 界面结构第二步：卡片分组 + 页签改名 + 默认窗口 640
- **[通用] → [通用设置]**：第三个页签文字更新（[ui.rs](../src/ui.rs)）。
- **统一卡片标题**（`card_header`：15px 真粗体标题 + 一行灰色短说明；卡片间距 12px，内边距上下 10→12）：
  - 语音服务 3 张：**语音服务**（服务商 + 凭据）/ **个人词典（即时热词）** / **历史记录**（继续用 `available_height` 填满下方剩余空间）；
  - 识别选项 3 张：**通用识别** / **千问专属设置 · 豆包专属设置 · 腾讯云专属设置**（随服务商切换）/ **配置备份**；
  - 通用设置 3 张：**录音悬浮条** / **快捷键与设备** / **启动与外观**；
  - 设备互联 2 张：**局域网设备互联** / **WebDAV 云端同步（不同网络）**。
- 行内开关「录音悬浮条」改名「显示悬浮条」，避免与卡片标题重复；识别选项与设备互联的说明文字同步精简，详细解释移入悬停提示。
- **默认窗口宽度 580 → 640**（`main.rs::window_geometry`；最小宽度仍 520，窗口仍可自由拉伸）；布局测试补充 640 宽预算检查，520 / 580 / 640 三档全部覆盖。
- **第三步尝试已撤回**：曾做过「左侧竖排导航 + 手绘线性图标 + 窄窗图标轨」骨架，经主人验收觉得不好看，已完整恢复为顶部横向页签（代码、常量、图标函数、侧栏测试全部删除，不留残留）；默认宽度也同步恢复为 640、最小 520。

### 3. 设备互联 WebDAV 三按钮等宽铺满
- 「测试连接 / 立即同步 / 保存配置」由原来的固定宽度左对齐（右侧大片空白）改为**按内容宽三等分**：
  `btn_w = (ui.available_width() - 2 × item_spacing) / 3`，第一颗左边缘贴齐卡片内容区左边、最后一颗右边缘贴齐右边；窗口缩放自动重排。
- 动态按钮文案（测试中… / 同步中…）、「立即同步」禁用时的悬停提示、保存逻辑保持不变。
- 新增布局测试：在 580 与 520 宽度下断言三颗按钮等宽（±1px）、同一行、左 / 右边缘分别贴齐卡片内容区。

### 4. 全仓代码审查与去重修复
- **共享剪贴板监听（去重大项）**：新增 `src/clipboard_watcher.rs`，把 `clipboard_sync/watcher.rs`（P2P，顺手读文本）与 `webdav/watcher.rs`（WebDAV，只发序号）中约 200 行几乎逐行相同的 Win32 隐藏消息窗口代码（`WatcherHandle` / `wide` / `wnd_proc` / `ListenerWindow` / 启动握手 / 停止事件 / 消息循环）合并为一份通用实现；两个 watcher 文件仅保留十几行回调包装并 `pub use` 共享 `WatcherHandle`，行为不变。
- **坏文件备份统一 + 上限兜底**：删除 `config.rs` 私有的 `bad_backup_path` 及其文件拷贝逻辑，配置与历史 / 统计统一调用 `storage::backup_bad_file`；该函数在 2..=9999 份备份号全占满时新增带进程号兜底（`json.bad.<pid>`），确保绝不覆盖最早的可恢复备份。
- **WebDAV SHA-256 去重**：`webdav/sync_logic.rs` 删除本地 `sha256_hex`，改为 `use super::protocol::{sha256_hex, …}`，与协议层共用同一实现。
- **API Key 去首尾空白**：`Config::trim_text_fields` 新增 `qwen.api_key`、`doubao.api_key`、`tencent.api_key`（保存与导入备份共用）——修复粘贴带空格 / 换行的 Key 时校验能通过、请求却认证失败的问题；扩充单元测试 `trim_text_fields_trims_endpoints_models_and_resource_id`。
- **缺字体时避免潜在 panic**：`main.rs::setup_cjk_font` 中 `hud` 字体族改为按实际加载结果拼接——只有中文字体加载成功才加入 `"cjk"`，否则只保留数字字体；避免极端环境引用不存在的字体名导致 egui panic。
- **核对项**：23 个直接依赖全部有生产代码引用；全仓无 `#[allow(dead_code)]` 与死代码；非测试代码中的 `unwrap/expect` 逐一确认有前置判断保护。

## 六、模块与文件清单

- 新增 `src/clipboard_watcher.rs`：P2P / WebDAV 共享的 Windows 剪贴板监听线程。
- 修改：
  - `Cargo.toml`（版本 1.8.2；新增直接依赖 `raw-window-handle = "0.6"` 与版本注释）、`Cargo.lock`（版本 1.8.2、`bbvoxi` 依赖列表加 `raw-window-handle`，仍 298 包）；
  - `src/main.rs`（字体分工、`bold` / `latin` 字族、`hud` 字族条件拼装、默认窗口宽 640、`mod clipboard_watcher`）；
  - `src/ui.rs`（调色板与视觉精修、`bold_font` / `card_header`、多卡片分组、[通用设置] 改名、说明文案精简与悬停提示、可见滚动条、WebDAV 三按钮等宽、布局测试更新与新增）；
  - `src/config.rs`（`trim_text_fields` 增加三家 API Key、复用 `storage::backup_bad_file` 并删除 `bad_backup_path`、测试扩充）；
  - `src/storage.rs`（`backup_bad_file` 简化并增加进程号兜底）；
  - `src/clipboard_sync/watcher.rs`、`src/webdav/watcher.rs`（改为共享监听模块的薄包装）；
  - `src/webdav/sync_logic.rs`（复用 `protocol::sha256_hex`）。
- 文档：新增本文件、`v1.8.2-版本简介.md`、`界面精修与全仓审查实现报告-v1.8.2.md`、`GITHUB发布文案-v1.8.2.md`、`GITHUB_RELEASE_v1.8.2_EN.md`；更新 `README.md`、`版本历史.md`、`自动更新方案.md`、`AI语音模型功能开关模块开发方案.md`、`THIRD_PARTY_NOTICES.md`；新增第一步效果对比示意图 `ui-preview-step1.html` / `ui-preview-step1.png`。

## 七、测试矩阵

| 项目 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过 |
| `cargo check --locked` | 通过 |
| `cargo test --locked` | **499 通过 / 0 失败 / 10 ignored** |
| `cargo clippy --all-targets --locked -- -D warnings` | 零警告 |
| `cargo build --release --locked` | 成功；`dist\BBVoxi-1.8.2.exe` 10,819,072 字节，SHA-256 已核对 |
| 布局测试（无窗口探针） | 每页卡片数量 3 / 3 / 3 / 2；四页卡片标题顺序正确；520 / 580 / 640 三档宽度无文字溢出、无控件撑宽、内容高度在预算内；历史记录继续填满底部；WebDAV 三按钮在 580 / 520 下等宽、同行、左右贴齐内容区 |
| 监听重构回归 | P2P / WebDAV 剪贴板同步相关自动测试全部通过（真实隐藏消息窗口 + 监听线程启停） |
| 10 条 ignored 手动测试 | 未运行（需真实联网 / 真实剪贴板 / 隐藏窗口毛玻璃 / 真机等） |

## 八、已知问题与限制

- 未做真机 GUI / 弹窗人工测试：字体粗细、卡片间距、深色标题栏实际观感需主人肉眼验收。
- 真粗体依赖系统自带 Segoe UI Bold / 微软雅黑粗体；缺失时自动回退常规字体（不报错）。
- 深色标题栏仅 Win10 20H1+ / Win11 生效，老系统静默跳过。
- 本版不改 ASR 协议，未用真实 API Key 在线回归识别；未重新做实机手机同步回归（同步逻辑未改，仅合并监听实现且自动测试通过）。
- WebDAV 三按钮采用主人选定的「三等分铺满整行」方案。

## 九、升级指南（1.8.1 → 1.8.2）

1. 托盘右键退出旧版 BBVoxi，运行 `BBVoxi-1.8.2.exe`（可替换旧文件）。
2. 配置版本 3 原样沿用；原有 API Key、历史、统计、P2P 配对、WebDAV 设置、悬浮条位置等全部保留。
3. 想使用深色标题栏：把主题切到「深色」即可，Windows 标题栏会同步变深；不想用无需任何设置。
4. 发布 GitHub Release 时上传 `dist\BBVoxi-1.8.2.exe`，Tag 设为 `v1.8.2`，旧版「检查更新」会自动匹配文件名 `BBVoxi-1.8.2.exe`。

## 十、版权与许可

- 项目代码：GPL-3.0-or-later，见 [LICENSE](../LICENSE)。
- 本版新增直接依赖 `raw-window-handle 0.6.2`（MIT OR Apache-2.0 OR Zlib，原本已在依赖树内），完整清单见 [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)。
