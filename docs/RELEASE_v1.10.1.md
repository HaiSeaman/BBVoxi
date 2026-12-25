# BBVoxi v1.10.1 发布说明

> 日期：2026-12-25　|　状态：✅ Stable　|　配置版本：3（旧配置自动兼容，原有凭据与设置保留）　|　`perf.json` 结构版本：4
> 主题：**新增「持久输入（Toggle）」模式（双击修饰键或组合键开始、再按一下或单击暂停手势停止）+ 暂停手势支持单击 Ctrl/Alt/Shift/Win + 双击判定三档可选 + 持久录音最长 10 分钟自动结束 + 全量审查修复**

## 一、包信息

| 项目 | 内容 |
|---|---|
| 文件名 | `dist\BBVoxi-1.10.1.exe` |
| 大小 | 11,596,288 字节 |
| SHA-256 | `61FB4A9D4F646A389B8BAD15814AA8688777B8279E142833413C72D11071DA34` |
| 版本号 | `Cargo.toml` / `Cargo.lock` = `1.10.1`；界面右下角显示 `v1.10.1` |
| 构建时间 | 2026-12-25（`cargo build --release --locked`，本机 Rust 1.100.1，目标 `x86_64-pc-windows-msvc`） |
| 运行平台 | Windows 10 1809+ / Windows 11（x86_64） |
| 直接依赖 | 仍为 **23 个**，无新增 / 删除；`Cargo.lock` 仅 `bbvoxi` 版本号变更 |
| 配套插件产物 | 与 v1.10.0 相同：工作区 `dist\plugins\bbvoxi-ai-translator\` 与 `dist\bbvoxi-ai-translator-1.0.1.zip`（本版主程序与插件均无改动，不随主 exe 打包；不提交二进制） |
| 项目许可证 | GPL-3.0-or-later（见 `LICENSE`；第三方声明见 `THIRD_PARTY_NOTICES.md`） |
| 最低 Rust（源码构建） | **1.92**（CI 固定 1.92.0，本机 1.100.1 构建，MSRV 不变） |

## 二、一句话定位

在原有「按住说话」之外新增持久输入（Toggle）模式：双击修饰键或组合键开始，再按一下（或单击 Ctrl/Alt/Shift/Win 暂停键）停止，最长 10 分钟自动结束。

## 三、系统与兼容要求

- 运行：Windows 10 1809+ / Windows 11（x86_64）。
- 配置版本仍为 3：原有千问 / 豆包 / 混元 (腾讯云) 凭据、快捷键、悬浮条、主题、历史、P2P 配对、WebDAV 配置全部保留；`Config` 仅新增 `persistent: { enabled, start, stop, double_tap_speed }`（`#[serde(default)]`，默认 `enabled=true`、`start="double:ctrl"`、`stop=null`、`double_tap_speed="normal"`），老配置缺少该段自动用默认值。
- 语音识别（千问 / 豆包 / 混元 (腾讯云) 实时 Hy-ASR）协议与参数、悬浮条绘制、P2P / WebDAV 剪贴板同步协议、插件系统与 AI 翻译插件（1.0.1）**本版没有任何变化**；`src/asr/`、`src/plugins/`、`plugins/` 零改动。
- `perf.json` 结构版本仍为 4；`history.json` 格式不变；插件协议 `api_version = 1` 不变。
- 直接依赖仍 23 个无增删。

## 四、安装与首次运行

1. 托盘右键退出旧版 BBVoxi。
2. 用 `BBVoxi-1.10.1.exe` 替换旧 exe 或直接运行新文件；设置窗右下角应显示 `v1.10.1`。
3. 无需迁移配置：原有配置、历史、性能统计全部保留；`config.json` 自动补上 `persistent` 默认值。
4. 默认已开启持久输入：快速连按两下 `Ctrl`（0.45 秒内、每下短按）开始持久录音，再单独短按一下 `Ctrl` 停止并输出；`Ctrl + Win` 按住说话保持不变。
5. 想改手势或关闭：设置 → 系统设置 → 快捷键与设备 → 持久输入。

## 五、本版主要变化

### 1. 持久输入（Toggle）模式（新增）

- **只走普通语音**（`InputMode::Normal`，只识别、输出原文，不调用任何插件）；插件语音（默认 `Win + Alt`）保持按住说话。
- **开始手势**支持两种：
  - 双击修饰键：`double:ctrl`（默认）/ `double:alt` / `double:shift`，左右都认；不支持单独双击 Win（Win 只用于组合键）；
  - 组合键：`combo:<组合键>`（可含 Win，如 `combo:win+alt`、`combo:ctrl+shift+space`、单独 `F9`），按一下开始、松开不停、再按一下同一组合键停止。
- **暂停手势**支持：`double:<修饰键>`（双击型，旧配置兼容）、`tap:ctrl` / `tap:alt` / `tap:shift` / `tap:win`（单击型）、`combo:<组合键>`；`stop = null` 时跟随开始键（双击型 → 单击同键停止；组合键型 → 再按一次停止）。
- 开始手势是双击型时，持久录音中**单击开始键**也可停止；开始与暂停可设成不同键。
- 持久录音中按 `Ctrl + Win`（按住说话组合）松开也会结束当前录音；按 `Esc` 仍是取消并丢弃结果。

### 2. 开始 / 暂停手势录制（新增）

- 位置：系统设置 → 快捷键与设备 → 持久输入（总开关默认开启）。
- 录制开始手势：按一下组合键或快速连按两下 Ctrl / Alt / Shift → 显示识别结果与校验 → 确认保存立即生效 / 取消；开始手势**不能录成单击**（会抢占 Ctrl+C 等日常按键），单 Win 不支持双击。
- 录制暂停手势：**单击任意修饰键（Ctrl / Alt / Shift / Win）松开立刻识别为「单击 XX」**；也支持双击修饰键与组合键；可点「恢复跟随」清掉自定义暂停手势。
- 录制状态机（`ui.rs::gesture_capture_event`）：钩子 `paused=true` 期间把原始按键事件（含被吞的 Win、带毫秒时间戳）经无锁通道发给界面；识别双击/单击/组合键（含 Win / 带主键 / F 键）；长按 >300ms、单独 Win 双击（开始手势）、普通键单独使用都有明确提示；Esc 取消；候选确认前不生效。
- 双击判定速度三档：快 0.3 秒 / 标准 0.45 秒（默认）/ 慢 0.6 秒；每下按住 ≤0.3 秒；期间按了别的键作废。
- 校验 `validate_persistent`：开始手势不能是单击；组合键不能与普通语音 / 已启用插件语音快捷键重号；系统保留/常见系统组合（Win+L、Ctrl+Alt+Delete、Win+E 等）拒绝；暂停手势不能与开始手势相同；插件语音关闭时 `Win + Alt` 可用。
- 配置字符串：`double:ctrl|alt|shift`、`tap:ctrl|alt|shift|win`、`combo:<组合键>`；`Gesture::parse` 大小写不敏感；导入/启动时 `normalize` 拒绝开始单击型并回退默认。

### 3. 运行时手势与安全边界（`src/hotkey.rs`）

- `decide_with_persistent` 在原有 Hold 状态机之上叠加持久输入层（`persistent=None` 时旧行为完全不变）：
  - **双击开始**：第一下干净短按放行并记候选；窗口内第二下被吞掉并立即 `Trigger::StartPersistent`（第二下重复与松开也吞掉），前台只看到一次孤立单击；左右都认；长按/夹杂其他键不算；
  - **单击暂停（Ctrl/Alt/Shift）**：持久录音中干净短按 ≤300ms 松开 → 停止（按下/松开都放行）；Ctrl+C 等组合、长按不会误停；非录音时放行不拦截；
  - **单击暂停（Win）**：持久录音中 Win 按下被接管（吞掉、不弹开始菜单），干净短按松开 → 停止并吞掉松开、清 `pending_win`、`Replay::None`；平时按 Win 仍补发 `WinPress` 弹开始菜单；录音中 `Win+E` 等系统组合照常补发 `WinThenCurrentKey` 不误停；长按 Win 不停止（松开仍补发 `WinPress`）；识别中不拦截 Win（用钩子本地 `persistent_active` 判定）；
  - **组合键 Toggle**：按一下开始、松开不停、再按一下停止；含 Win 时收编进 `session_win`、松开吞掉不补发；`toggle_triggered` 防抖避免长按重复触发，全部松开后复位；
  - **Win 接管归属**：`owns_win` 纳入普通语音、插件语音、持久开始/暂停组合键以及「暂停手势 = 单击 Win」，即使普通/插件快捷键都不含 Win 也能正确接管；
  - **与 Hold 协调**：持久录音中按 `Ctrl + Win` 命中按住说话并清持久标记，松开 `Stop` 结束当前持久录音；
  - **状态同步**：会话自行结束（取消/托盘停止/超时/失败）后，超过 2 秒启动宽限期且 `recording=false` 时下一次按键自动清掉本地持久标记与候选；改键/捕捉/改设置 `reset_hold` 清全部手势状态并补发 `Stop`；Esc 取消清本地状态不重复发 `Stop`。
- `hotkey.rs` 新增 `Gesture`（`DoubleTap` / `SingleTap` / `Combo`）、`validate_persistent`、`set_persistent`、`persistent_runtime`、`PersistentRuntime`、手势编码/解码、`single_tap_kind`、`now_ms()`、捕获通道（`CaptureKey` / `set_capture_gesture` / `drain_capture_keys`）；`Trigger::StartPersistent`、`Hold` / `Decision` 新增 `tap_*` / `persistent_active` / `persistent_started_at` / `toggle_triggered` 字段；`spawn` 初始化捕获通道并预热毫秒时钟。

### 4. 会话与 10 分钟上限（`src/session.rs`）

- 新增 `Cmd::StartPersistent` 与 `SessionKind::Persistent`（普通语音）。
- 持久模式最长录音 `PERSISTENT_MAX_RECORD_SECS = 600`（10 分钟）：到点自动结束并提示「持久输入最长 10 分钟，已自动结束本次录音」；腾讯 Hy-ASR 290 秒安全线照旧（优先触发腾讯提示）。
- 录音循环、收尾阶段、丢弃/排空命令、插件处理等待分支均把 `StartPersistent` 与 `Start` 同等处理（录音中忽略、收尾期间丢弃，避免幽灵会话）。

### 5. 设置界面与启动（`src/ui.rs`、`src/main.rs`）

- 系统设置 → 「快捷键与设备」卡片新增「持久输入」设置区：总开关、开始手势 / 暂停手势并排两列（`ui.columns(2)`，当前手势 + 重新录制；暂停自定义时多「恢复跟随」）、双击速度三档分段选择、录制提示框与候选确认（「识别到：XX」+ 确认 / 取消）、错误提示与底部说明。
- 录制提示按目标区分：开始「请按一下组合键，或快速连按两下同一个键（Ctrl / Alt / Shift）」；暂停「请单击一个修饰键（Ctrl / Alt / Shift / Win），或按一下组合键」。
- 录制确认、开关、速度、恢复跟随、普通/插件快捷键变更、插件语音开关、导入备份、保存成功后均调用 `apply_persistent_to_hook()` 立即生效；`save()` 保存前 `validate_persistent_edit()` 校验并规范化，冲突/非法拦截保存；`dismiss_transient_dialogs` 清持久候选/错误/提示。
- 通用页高度预算 `GENERAL_MAX_H` 1200 → 1450（新增持久输入区）；布局测试验证 520 / 580 / 640 宽度不溢出、不撑宽、卡片数量仍 3、右边界对齐。
- `main.rs` 新增 `apply_persistent_from_config`：启动时解析校验持久配置，非法/冲突回退默认「双击 Ctrl」并记日志，手写字符串规范写回内存配置。

### 6. 审查修复与文档

- 修复 `owns_win` 未包含「暂停手势 = 单击 Win」导致普通/插件语音都不含 Win 时 Win 不被接管的问题。
- 单击 Win 改用钩子本地 `persistent_active` 判定，识别中按 Win 不被误吞。
- 开始手势单击型在校验、配置规范化、启动回退三处统一拒绝。
- `Gesture::parse` 支持大小写不敏感；旧配置/旧双击型暂停手势配置兼容。
- 文档：新增 `docs/v1.10.1-版本简介.md`、`docs/RELEASE_v1.10.1.md`、`docs/GITHUB发布文案-v1.10.1.md`、`docs/GITHUB_RELEASE_v1.10.1_EN.md`、`docs/持久输入与单击暂停实现报告-v1.10.1.md`；更新 `README.md`、`docs/版本历史.md`、`docs/自动更新方案.md`、`docs/AI语音模型功能开关模块开发方案.md`、`docs/插件语音输入与自定义快捷键实现报告.md`、`THIRD_PARTY_NOTICES.md`。

## 六、模块与文件清单

- 修改：
  - `src/config.rs`：`PersistentInputConfig`、`DoubleTapSpeed`、`DEFAULT_PERSISTENT_START`、`Config.persistent`、`normalize()`、导入规范化与文本去空白、配置测试。
  - `src/hotkey.rs`：`Gesture`（`DoubleTap`/`SingleTap`/`Combo`）解析/显示/编码、`validate_persistent`、`set_persistent`/`persistent_runtime`、`PersistentRuntime`、`single_tap_kind`、`decide_with_persistent`（双击开始、单击暂停含 Win、组合键 Toggle、Win 接管/收买/补发、状态校正）、`Trigger::StartPersistent`、`Hold`/`Decision` 新状态字段、捕获事件通道、`now_ms`、对应测试。
  - `src/session.rs`：`Cmd::StartPersistent`、`SessionKind::Persistent`、`PERSISTENT_MAX_RECORD_SECS=600` 与超时提示、所有 `match Cmd` 分支同步。
  - `src/ui.rs`：持久输入设置区（`persistent_section`）、`CaptureKind::PersistentStart/PersistentStop`、`PersistentTarget`、`GestureCaptureState`、`gesture_capture_event`/`gesture_capture_tick`、候选确认与冲突校验、`apply_persistent_to_hook`/`validate_persistent_edit`、保存/导入/插件快捷键联动、布局测试与预算注释。
  - `src/main.rs`：`apply_persistent_from_config` 启动接线。
  - `Cargo.toml` / `Cargo.lock`：版本 `1.10.1`（无依赖增删）。
- 新增文档：`docs/v1.10.1-版本简介.md`、`docs/RELEASE_v1.10.1.md`、`docs/GITHUB发布文案-v1.10.1.md`、`docs/GITHUB_RELEASE_v1.10.1_EN.md`、`docs/持久输入与单击暂停实现报告-v1.10.1.md`。
- 更新文档：`README.md`、`docs/版本历史.md`、`docs/自动更新方案.md`、`docs/AI语音模型功能开关模块开发方案.md`、`docs/插件语音输入与自定义快捷键实现报告.md`、`THIRD_PARTY_NOTICES.md`。
- 发布包：`dist\BBVoxi-1.10.1.exe`（11,596,288 字节，SHA-256 `61FB4A9D4F646A389B8BAD15814AA8688777B8279E142833413C72D11071DA34`，工作区产物，不提交）；插件 1.0.1 分发包沿用 `dist\bbvoxi-ai-translator-1.0.1.zip`（不提交）。

## 七、测试矩阵

| 项目 | 结果 |
|---|---|
| `cargo fmt` | 通过 |
| `cargo clippy --all-targets --locked -- -D warnings` | 零警告 |
| `cargo test --locked`（主程序） | **684 passed / 0 failed / 14 ignored**（v1.10.0 为 661 passed / 14 ignored，新增 23 项） |
| `cargo build --release --locked` | 成功；`dist\BBVoxi-1.10.1.exe` 11,596,288 字节，SHA-256 `61FB4A9D4F646A389B8BAD15814AA8688777B8279E142833413C72D11071DA34` |
| 手势解析/校验/编码 | 双击 Ctrl/Alt/Shift、单击 Ctrl/Alt/Shift/Win、组合键（含 Win/带主键/F 键）往返；拒绝 `double:win`、`tap:a`、`combo:ctrl`、空值；开始单击型拒绝、暂停单击型允许；冲突/系统保留/暂停与开始相同拒绝；编码往返 |
| 运行时手势 | 双击 Ctrl 开始（第二下吞掉、第二下松开吞掉）；窗口过期不算双击；左右 Ctrl 混用；长按不算；Ctrl+C 不误触/不误停；录音中单击开始键停止；自定义双击暂停键；Win+Alt 组合 Toggle（Win 收编不补发、单独 Win 仍补发开始菜单、再次按下停止）；Ctrl+Shift+Space 组合 Toggle；持久录音中 Ctrl+Win 松开停止；状态校正宽限期；普通语音不含 Win 时持久组合/单击 Win 仍接管 Win；单击 Ctrl/Alt/Shift 暂停；单击 Win 暂停（不弹开始菜单、非录音仍补发、Win+E 不误停、长按不停止） |
| 录制状态机 | 双击 Ctrl/Alt/Shift 与左右混用；窗口超时提示；长按不算；组合键（Ctrl+Alt / Win+Alt / Ctrl+Shift+Space / 单独 F9 / 先按住 Ctrl 再按 Space）；双击 Win 提示 2；单普通键提示 3；自动重复忽略；暂停录制单击 Ctrl/Alt/Shift/Win 松开立刻识别；开始录制不允许单击；暂停长按提示 4；暂停录制组合键仍识别 |
| 配置与设置 | 默认值/序列化往返；老配置缺 `persistent` 默认；导入规范化（坏开始回退、重复暂停清空、开始单击回退、暂停单击保留）；设置录制暂停钩子、候选确认/冲突回退、暂停手势与恢复跟随、保存前校验、配置往返 |
| 布局测试 | 通用页 520/580/640 宽不溢出、不撑宽；卡片数量仍 3；「重新录制/刷新/主题/音量/恢复默认位置」右边界对齐；录制/候选/提示框不撑宽 |
| 14 项 ignored 手动用例 | 未运行（需真实联网 / 真实剪贴板 / 真实麦克风 / 隐藏窗口毛玻璃 / 性能探针等） |

## 八、已知问题与限制

- 未做真人实机按键验收：真实键盘双击/单击手感、三档双击速度体感、与 JetBrains IDE 等「双击 Ctrl」软件的实际冲突、单击 Alt 激活窗口菜单栏、Shift 连按 5 次触发粘滞键、单击 Win 在真实桌面下的开始菜单行为，均需主人用测试版实测。
- 默认开启持久输入（双击 Ctrl 开始、单击 Ctrl 停止）；如与常用软件或输入法冲突，可在「系统设置 → 快捷键与设备 → 持久输入」关闭总开关。
- `Win + Alt` 与插件语音默认快捷键冲突：想设成持久输入组合键需先关闭或修改插件语音快捷键；界面会提示冲突并保留原设置。
- Win 不支持单独双击；`Win+Shift` 等「Win+修饰键」非录音时受现有 Win 接管逻辑影响，单独按可能弹出开始菜单而非系统原功能。
- 持久录音中按 `Esc` 仍是取消并丢弃结果；管理员权限窗口里低级键盘钩子可能拦不到。
- 未在 125%/150% DPI 真实屏幕上人工截图复核设置页；布局测试按逻辑像素 520/580/640 宽验证。

## 九、升级指南（1.10.0 → 1.10.1）

1. 托盘右键退出旧版 BBVoxi，运行 `BBVoxi-1.10.1.exe`（可替换旧文件）。设置窗右下角应显示 `v1.10.1`。
2. 配置版本 3 原样沿用；API Key、历史、性能统计、P2P 配对、WebDAV 设置、悬浮条位置、个人词典、敏感词等全部保留；`config.json` 自动补上 `persistent` 默认值。
3. 默认开启持久输入：双击 Ctrl（0.45 秒内）开始，单击 Ctrl 停止；`Ctrl + Win` 按住说话、`Win + Alt` 插件语音均不变。
4. 自定义：设置 → 系统设置 → 快捷键与设备 → 持久输入 → 开始手势 / 暂停手势「重新录制」→ 单击修饰键（Ctrl/Alt/Shift/Win）或按组合键 / 双击修饰键 → 确认 → 保存。
5. 发布同步：GitHub Release `1.10.1` 的 Tag 与 `main` 最新提交对齐；附件为本次重新打包的 `dist\BBVoxi-1.10.1.exe`（并附 `dist\bbvoxi-ai-translator-1.0.1.zip`）；旧版「检查更新」会自动匹配 `BBVoxi-1.10.1.exe`。AI 翻译插件仍 1.0.1，不参与主程序自动更新。

## 十、安全与隐私声明

- 持久输入只走普通语音：只做语音识别并输出原文，不调用任何插件、不改变插件数据流；插件语音仍只由插件语音快捷键触发并交给选定单个插件。
- 本版未新增任何联网行为、未新增依赖、未修改凭据/密钥存储与备份范围；配置备份与云端完整备份会自动带上新增的 `persistent` 字段（不含密钥）。
- 手势录制期间钩子暂停且只把按键事件发往本进程界面，不写日志、不落盘、不对外发送。

## 十一、版权与许可

- 项目代码：GPL-3.0-or-later，见 [LICENSE](../LICENSE)。
- 本版无新增直接依赖；完整第三方组件与许可证清单见 [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)。
