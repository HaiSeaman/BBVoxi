# BBVoxi v1.10.2 发布说明

> 日期：2026-12-26　|　状态：✅ Stable　|　配置版本：3（旧配置自动兼容，原有凭据、设置与已保存单价保留）　|　`perf.json` 结构版本：4
> 主题：**修复性能统计「每小时价格」输入框已保存却显示「未设置」+ 界面展示文字全部可拖选复制（性能统计 / 设备互联 / 插件权限与状态标签 / 键帽 / 状态胶囊 / 音量百分比）+ 保存失败回退与 4 项回归测试**

## 一、包信息

| 项目 | 内容 |
|---|---|
| 文件名 | `dist\BBVoxi-1.10.2.exe` |
| 大小 | 11,597,312 字节 |
| SHA-256 | `DC66A60A44F87E6541C21D96C9E5E34190747C2C59FE2059120597F4BE99C520` |
| 版本号 | `Cargo.toml` / `Cargo.lock` = `1.10.2`；界面右下角显示 `v1.10.2` |
| 构建时间 | 2026-12-26（`cargo build --release --locked`，本机 Rust 1.100.1，目标 `x86_64-pc-windows-msvc`） |
| 运行平台 | Windows 10 1809+ / Windows 11（x86_64） |
| 直接依赖 | 仍为 **23 个**，无新增 / 删除；`Cargo.lock` 仅 `bbvoxi` 版本号变更 |
| 配套插件产物 | 与 v1.10.1 相同：工作区 `dist\plugins\bbvoxi-ai-translator\` 与 `dist\bbvoxi-ai-translator-1.0.1.zip`（本版主程序与插件均无改动，不随主 exe 打包；不提交二进制） |
| 项目许可证 | GPL-3.0-or-later（见 `LICENSE`；第三方声明见 `THIRD_PARTY_NOTICES.md`） |
| 最低 Rust（源码构建） | **1.92**（CI 固定 1.92.0，本机 1.100.1 构建，MSRV 不变） |

## 二、一句话定位

修复每小时单价输入框重开后显示「未设置」的显示 bug，并把性能统计、设备互联、插件等处的展示文字全部改为可拖选复制。

## 三、系统与兼容要求

- 运行：Windows 10 1809+ / Windows 11（x86_64）。
- 配置版本仍为 3：原有千问 / 豆包 / 混元 (腾讯云) 凭据、快捷键、持久输入手势、悬浮条、主题、历史、P2P 配对、WebDAV 配置、插件配置全部保留。
- `perf.json` 结构版本仍为 4：原有已保存的每小时单价 (`price_per_hour`) 原样保留，升级后进入「性能统计」页直接回填显示，无需重新填写；`history.json` 格式不变。
- 语音识别（千问 / 豆包 / 混元 (腾讯云) 实时 Hy-ASR）协议与参数、快捷键与持久输入、悬浮条绘制、P2P / WebDAV 同步协议、插件系统与 AI 翻译插件（1.0.1）**本版没有任何变化**；`src/asr/`、`src/perf.rs`、`src/session.rs`、`src/hotkey.rs`、`src/main.rs`、`src/config.rs`、`src/plugins/`、`plugins/` 零改动；源码只改了 `src/ui.rs`。
- 直接依赖仍 23 个无增删；插件协议 `api_version = 1` 不变。

## 四、安装与首次运行

1. 托盘右键退出旧版 BBVoxi。
2. 用 `BBVoxi-1.10.2.exe` 替换旧 exe 或直接运行新文件；设置窗右下角应显示 `v1.10.2`。
3. 无需迁移配置：原有配置、历史、性能统计与已保存单价全部保留；进入「性能统计」页即可看到之前填好的每小时价格显示在输入框里。
4. 在性能统计页 / 设备互联页 / 插件管理页等处，按住鼠标左键拖过文字即可选中，按 `Ctrl+C` 复制；双击可选词；被省略号截断的文字可悬停看全文。

## 五、本版主要变化

### 1. 修复每小时价格输入框已保存却显示「未设置」（`src/ui.rs`）

- **现象**：在「性能统计 → 服务商使用时长与费用估算」填好每小时单价并保存后，预估费用金额正确，但「每小时价格」输入框一直显示灰字「未设置」；关闭软件重新打开后仍然如此。
- **根因**：启动默认停在「语音服务」页；点击「性能统计」页签的那一帧，页签先切到 `Tab::Perf`，同一帧随后渲染性能统计页——此时帧首的 `sync_perf_price_inputs()` 是在切页之前执行的，还没回填。表格 `perf_model_table()` 渲染每行时用 `entry(key).or_default()` 先塞入空串占位；下一帧 `sync_perf_price_inputs()` 用 `entry(key).or_insert_with(已保存单价)` 回填，发现键已存在（空串）就不再覆盖，输入框整场会话保持空串。费用列直接读 `m.price_per_hour`，所以金额一直正确。
- **修复**：
  - `perf_model_table()` 首次渲染就按 `m.price_per_hour` 回填输入框草稿（`or_insert_with` 用已保存单价格式化），不再先塞空串占位；
  - 新增 `SettingsApp::saved_price_text(provider, model)` 统一读取磁盘已保存单价的显示文本；
  - `commit_perf_price()` 在清除单价 / 保存单价写盘失败以及非法输入三种情况下，都把输入框草稿回退为磁盘里的旧值并给状态提示，避免「框里显示新数、实际没保存」。
- 行为：填好金额后按回车、点别处或点右下角「保存」都会写入 `perf.json`；重启后进入性能统计页输入框继续显示已保存单价（如 1.0 / 0.8 / 0.7）；非法输入与写盘失败回滚提示保持原有口径。

### 2. 展示文字全部可拖选、可复制（`src/ui.rs`）

- 新增公共辅助 `selectable_galley(ui, pos, galley) -> Response`：在固定坐标创建子 `Ui` 放入 `egui::Label::new(galley).show_tooltip_when_elided(false)`（egui 默认可选中），沿用原 `galley` 的字体、颜色与截断样式，位置/大小与原来手绘完全一致，**不改排版**。
- 以下原手绘文字全部改为可选中文本（支持拖选、双击选词、`Ctrl+C` 复制）：
  - 性能统计页：两张卡片标题与说明（`perf_card_header_action`）、汇总 4 格与识别性能 6 格的标题/数值/说明（`perf_info_grid`）、模型表格表头与每行服务商/模型/使用时长/预估费用（`perf_model_table`）、「服务商」筛选标签（`perf_scope_row`）、麦克风状态与输入音量标签及状态文字（`perf_mic_card`）、失败详情 `per_kv_row` 与缩进说明 `perf_note`；
  - 设备互联页：`kv_pair_row` 两列键值（设备名称 / 本机设备 ID / 同步状态 / 监听状态；WebDAV 连接状态 / 最近同步时间 / 最近同步结果 / 最近同步内容）、已配对设备卡片（设备名 / 在线·附近·离线 / 设备 ID 与最近连接·最近地址详情）；
  - 其他：右上角状态胶囊 `status_pill`、快捷键键帽 `hotkey_caps`（`Ctrl` / `+` / `Win` 等，含超长时截断分支）、插件权限小标签 `plugin_permission_chip`、提示音音量百分比 `sound_rows`。
- 悬停提示兼容：状态胶囊、键帽区、权限小标签在文字改为可选中后，补一个「只感应悬停（`Sense::hover`）」的整块响应承载悬停说明（不挡拖选）；模型行/设备行/时长列的截断看全文、精确秒数等悬停响应原本就是只感应悬停，保持不变；权限小标签悬停响应改用 `ui.next_auto_id()` 避免同一容器内重复 ID。
- 未改动：主/次按钮、危险按钮、显示/隐藏、分段选择、页签、输入框、下拉框等控件文字仍属于控件本身（输入框内文字原本即可选中复制）；历史记录正文与插件元信息等原本就是 `ui.Label`，一直可选中。

### 3. 新增 4 项回归测试（`src/ui.rs`）

- `saved_price_shows_in_input_after_restart_and_entering_perf_tab`：写盘单价 2.5 → 重载模拟重启 → 从默认语音服务页用鼠标事件点击「性能统计」页签（复现原 bug 同帧切页路径）→ 多帧后输入框显示 `2.5` 且草稿等于已保存单价。
- `price_entered_in_input_persists_and_shows_after_restart`：端到端——在表格输入框输入 `0.7` → 点击右下角「保存」→ 断言落盘 `Some(0.7)` → 从同一 `perf.json` 重新加载新实例 → 输入框显示 `0.7`、费用 `¥0.700`。
- `perf_p2p_and_general_text_can_be_drag_selected_and_copied`：鼠标拖选 + `Ctrl+C` 覆盖历史记录正文、性能统计 6 类文字、设备互联「设备名称：」、系统设置 `100%` 与 `Ctrl` 键帽。
- `plugin_page_texts_can_be_drag_selected_and_copied`：最小测试插件夹具渲染插件页，拖选权限小标签「读取输入文本」「返回处理文本」与插件名「最小测试插件」均可复制。

### 4. 文档

- 新增：`docs/性能统计单价显示与界面文字可选中修复报告-v1.10.2.md`、`docs/v1.10.2-版本简介.md`、`docs/RELEASE_v1.10.2.md`、`docs/GITHUB发布文案-v1.10.2.md`、`docs/GITHUB_RELEASE_v1.10.2_EN.md`。
- 更新：`README.md`、`docs/版本历史.md`、`docs/自动更新方案.md`、`docs/AI语音模型功能开关模块开发方案.md`、`docs/插件系统开发文档.md`、`docs/插件系统开发测试报告.md`、`docs/插件系统性能测试报告.md`、`docs/插件语音输入与自定义快捷键实现报告.md`、`docs/性能统计与时间范围实现报告-v1.9.0.md`、`THIRD_PARTY_NOTICES.md`。

## 六、模块与文件清单

- 修改：
  - `src/ui.rs`：`SettingsApp::saved_price_text`（新增）、`SettingsApp::commit_perf_price`（失败回退输入框）、`SettingsApp::perf_model_table`（首帧回填已保存单价 + 五列手绘文字改可选中）、新增 `selectable_galley`；替换 `perf_card_header_action`、`perf_info_grid`、`perf_scope_row`、`kv_pair_row`、`per_kv_row`、`perf_note`、`perf_mic_card`、P2P 已配对设备行、`status_pill`、`hotkey_caps`、`plugin_permission_chip`、`sound_rows` 的手绘文字；新增 4 项回归测试。
  - `Cargo.toml` / `Cargo.lock`：版本 `1.10.2`（无依赖增删）。
- 新增文档：`docs/性能统计单价显示与界面文字可选中修复报告-v1.10.2.md`、`docs/v1.10.2-版本简介.md`、`docs/RELEASE_v1.10.2.md`、`docs/GITHUB发布文案-v1.10.2.md`、`docs/GITHUB_RELEASE_v1.10.2_EN.md`。
- 更新文档：`README.md`、`docs/版本历史.md`、`docs/自动更新方案.md`、`docs/AI语音模型功能开关模块开发方案.md`、`docs/插件系统开发文档.md`、`docs/插件系统开发测试报告.md`、`docs/插件系统性能测试报告.md`、`docs/插件语音输入与自定义快捷键实现报告.md`、`docs/性能统计与时间范围实现报告-v1.9.0.md`、`THIRD_PARTY_NOTICES.md`。
- 发布包：`dist\BBVoxi-1.10.2.exe`（11,597,312 字节，SHA-256 `DC66A60A44F87E6541C21D96C9E5E34190747C2C59FE2059120597F4BE99C520`，工作区产物，不提交）；插件 1.0.1 分发包沿用 `dist\bbvoxi-ai-translator-1.0.1.zip`（不提交）。

## 七、测试矩阵

| 项目 | 结果 |
|---|---|
| `cargo fmt --check` | 通过 |
| `cargo clippy --all-targets --locked -- -D warnings` | 零警告 |
| `cargo test --locked`（主程序） | **688 passed / 0 failed / 14 ignored**（v1.10.1 为 684 passed / 14 ignored，新增 4 项） |
| `cargo build --release --locked` | 成功；`dist\BBVoxi-1.10.2.exe` 11,597,312 字节，SHA-256 `DC66A60A44F87E6541C21D96C9E5E34190747C2C59FE2059120597F4BE99C520` |
| 单价显示回归 | 重启后点击性能统计页签输入框显示已保存单价；输入 0.7 点「保存」落盘、重新加载后显示 0.7 且费用 `¥0.700`；写盘失败/非法输入回退旧值 |
| 文字可选中回归 | 性能统计页（标题/汇总标题/时长/服务商/模型/当前状态）、历史记录正文、设备互联「设备名称：」、系统设置 `100%` 与 `Ctrl` 键帽、插件权限小标签与插件名：拖选 + `Ctrl+C` 均复制到对应文字 |
| 既有布局测试 | 全部通过（性能统计四卡与模型行五列对齐、信息卡片对称、插件页两卡、设备互联两列、通用页高度、520/580/640 宽不溢出不撑宽） |
| 14 项 ignored 手动用例 | 未运行（需真实联网 / 真实剪贴板 / 真实麦克风 / 隐藏窗口毛玻璃 / 性能探针等） |

## 八、已知问题与限制

- 按项目规矩未做真机 GUI 人工点击验收：选中高亮观感、拖选手感、悬停提示需主人打开软件实际体验确认。
- 被省略号截断的文字，拖选复制到的是截断后的文本；完整内容仍可悬停查看（历史记录用行尾「复制」按钮拿全文）。
- 按钮、开关、页签、分段选择等控件文字属于控件本身，不作为可选文本；输入框内文字原本即可选中复制。
- 未在 125%/150% DPI 真实屏幕上人工截图复核设置页；布局测试按逻辑像素 520/580/640 宽验证。
- 本版无功能删减、无配置变更、无新的已知功能限制。

## 九、升级指南（1.10.1 → 1.10.2）

1. 托盘右键退出旧版 BBVoxi，运行 `BBVoxi-1.10.2.exe`（可替换旧文件）。设置窗右下角应显示 `v1.10.2`。
2. 配置版本 3 原样沿用；API Key、历史、性能统计（含已保存单价）、P2P 配对、WebDAV 设置、悬浮条位置、个人词典、敏感词、持久输入手势、插件配置等全部保留。
3. 打开「性能统计」页：之前填好的每小时价格直接显示在输入框里（不再显示「未设置」）；如需修改，改完按回车、点别处或点右下角「保存」即落盘。
4. 在性能统计页 / 设备互联页 / 插件管理页等处拖选文字按 `Ctrl+C` 即可复制，双击选词。
5. 发布同步：GitHub Release `1.10.2` 的 Tag 与 `main` 最新提交对齐；附件为本次重新打包的 `dist\BBVoxi-1.10.2.exe`（插件 1.0.1 分发包不变，可按需附 `dist\bbvoxi-ai-translator-1.0.1.zip`）；旧版「检查更新」会自动匹配 `BBVoxi-1.10.2.exe`。AI 翻译插件仍 1.0.1，不参与主程序自动更新。

## 十、安全与隐私声明

- 本版未新增任何联网行为、未新增依赖、未修改凭据/密钥存储与备份范围。
- 可选中文字仅限界面已展示的统计、设备信息、插件权限与状态等普通文本；密钥输入框仍按原有「显示/隐藏」方式遮挡与复制，不改变密钥展示逻辑。
- 配置备份与云端完整备份格式不变，原有字段与恢复流程保持原样。

## 十一、版权与许可

- 项目代码：GPL-3.0-or-later，见 [LICENSE](../LICENSE)。
- 本版无新增直接依赖；完整第三方组件与许可证清单见 [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)。
