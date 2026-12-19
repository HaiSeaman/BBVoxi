# BBVoxi v1.5.1 发布说明

> 发布日期：2026-12-17　|　状态：Stable
> 主题：**千问双模型可选 + 快捷键/录音尾帧/审查修复** —— 模型栏可下拉选两个官方千问 3.1 模型并保留自定义输入；修掉"快捷键有时候不灵"与录音尾巴丢字，再全量审查一轮

---

## 1. 包信息

| 项 | 值 |
|---|---|
| 产物 | `dist\BBVoxi-1.5.1.exe` |
| 大小 | 8,805,376 字节（约 8.40 MB） |
| SHA-256 | `5C22A258F7C5764D25BA01DB32BE0FF01950F04DDE5F93CDB0B201006637B43E` |
| 构建时间 | 2026-12-17 17:41:17 |
| 构建命令 | `cargo build --release --target-dir target\build-151`（因发布时旧版 BBVoxi 正在运行、`target\release\bbvoxi.exe` 被占用，改用独立 target 目录构建；同 profile：`opt-level = "z"`、LTO、strip、panic = unwind） |
| 工具链 | rustc 1.97.1 / cargo 1.97.1（MSVC，x86_64-pc-windows-msvc） |
| 配置版本 | 仍为 `3`（本版**不需要迁移**） |

校验：

```powershell
Get-FileHash .\BBVoxi-1.5.1.exe -Algorithm SHA256
```

---

## 2. 一句话定位

按住快捷键说话、松开即把字打到光标处的 Windows 语音输入法；本版让千问可在两个官方 3.1 模型间一键切换（也能手填自定义模型），并修掉快捷键与录音尾帧的隐蔽问题。

---

## 3. 系统要求

- Windows 10 1809+ / Windows 11（x86_64）
- 普通用户权限即可（无需管理员）
- 首次运行需在 Windows 隐私设置里允许桌面应用访问麦克风
- 程序必须放在**当前用户可写**的目录（`C:\Program Files` 下自动更新无法替换自身）

---

## 4. 安装与首次运行

1. 下载 `BBVoxi-1.5.1.exe`，放到自己可写的目录，双击运行
2. 托盘出现图标，首次运行自动弹出设置窗
3. 「语音服务」页选服务商、填凭据 → 点「测试识别（5 秒）」确认能出字
4. 点「保存」，之后关闭窗口 = 最小化到托盘
5. 任意程序的光标处按住快捷键说话，松开即输入

从 1.5.0 及更早版本升级：直接覆盖旧 exe 即可，配置文件自动兼容。

---

## 5. 支持的 ASR 服务商

| 服务商 | 默认模型 / 资源 | 本版变化 |
|---|---|---|
| 阿里云百炼（千问） | `qwen-audio-3.1-asr-flash-streaming`（默认）或 `qwen-audio-3.1-asr-flash-message` | 模型栏新增下拉栏可选两个官方模型，同时保留自定义输入；按官方文档适配 message 模型的中间结果 / 敏感词 / 润色开关 |
| 火山引擎（豆包） | `volc.seedasr.sauc.duration`（2.0） | 无变化 |
| 腾讯云 | `Hy-ASR-3.0-preview`（可改 `16k_zh_en`） | 无变化 |

三家接口地址与鉴权方式无变化；千问两个模型共用同一套 WebSocket 接口（`run-task` → 音频 → `finish-task`）。

---

## 6. 完整功能清单

### 6.1 新增

**千问模型下拉栏（「语音服务 → 模型」）**

- 左侧下拉栏直接选两个官方模型：
  - `qwen-audio-3.1-asr-flash-streaming`（流式识别，推荐，默认）
  - `qwen-audio-3.1-asr-flash-message`（语音消息，短语音/消息场景优化）
- 右侧输入框仍可手动填写其他模型名；填了非预设值，下拉显示「自定义」，不冒充预设
- 输入框宽度按**下拉实际渲染宽度**扣减，长文字不会把 580 宽的设置窗撑破（布局测试兜底）

**按官方文档适配 `qwen-audio-3.1-asr-flash-message` 参数**

| 参数 | `...-streaming` | `...-message` | 本版处理 |
|---|---|---|---|
| `intermediate_result_enabled` | 不在流式参数表（天生返回中间结果） | 支持，**默认 false** | 只对 message 模型发送 `true`，否则实时输入要等松手才出字 |
| `disfluency_removal_enabled`（口语顺滑） | 流式文档未提供 | 支持 | message 模型下「口语顺滑」开关可用；流式模型仍灰掉并写明原因 |
| `special_word_filter`（敏感词） | 支持（≤32 个） | 参数表里没有 | 只对非 message 模型发送；message 模型下敏感词输入框灰掉并写明原因 |
| `keep_dialect` / `vad_model` / `max_sentence_silence` / `vocabulary` / `input.context` / `heartbeat` | 支持 | 支持 | 两个模型共用现有逻辑 |

### 6.2 改进

- **快捷键更灵敏、更稳**：
  - 锁屏（Win+L）/ UAC 弹窗 / 切换桌面时钩子会漏掉修饰键松手事件，修饰键状态永久卡在「按着」，之后组合键永远匹配不上 → 按下时若钩子状态匹配不上当前快捷键、而系统实时按键状态（`GetAsyncKeyState`）能匹配上，则采用实时状态校准；被钩子吞掉的 Win 保留原记账，不破坏「先 Win 后 Ctrl」
  - 纯修饰键组合（如默认 `Ctrl + Win`）长按自动重复时，`held_vk` 记住最先吞掉的键，不再被另一个修饰键的重复事件改写
  - 启动时配置里的快捷键非法、钩子回退默认 `Ctrl+Win` 后，界面显示的快捷键同步改为默认值，不再"写着某个组合、按了却没反应"
- **录音结尾不丢字**（`Feed::push`）：停止录音后声卡送来的最后一包已采好的缓冲不再被整包丢弃，而是先正常处理，再补发残留尾帧
- **配置保存顺序更安全**：先校验快捷键并成功写盘，再让全局钩子切换，避免写盘失败时钩子已经换了新键、配置文件里还是旧键
- **更新重启提示更清楚**：「更新已装好」弹窗里点「立刻重启」若因正在录音 / 有未保存改动被拦下，原因显示在弹窗内（此前写到底部状态条，被弹窗遮罩盖住看不见）

### 6.3 修复

- 千问 message 模型此前若不显式打开 `intermediate_result_enabled`，不会返回流式中间结果 → 已按模型判断发送
- 千问 message 模型此前会收到官方参数表里没有的 `special_word_filter` → 已按模型停发，界面如实灰掉
- 千问「口语顺滑」可用性改为随当前模型判断（message 可用，streaming 灰掉说明）
- 启动时非法快捷键配置：界面显示与钩子实际生效组合不一致 → 已同步
- 审查顺手修掉 2 处 clippy 测试代码警告（`Default::default()` 后再赋值字段）

### 6.4 审查结论（不改变行为的检查）

- 逐个核对 `Cargo.toml` 里 **21 个直接依赖**与 `windows` 的 **10 个 feature**，全部有真实调用，无需删改依赖
- rustc `dead_code` 无警告、`cargo clippy --all-targets` 零警告；非测试代码无遗留 `unwrap/expect/panic`（仅 1 处内嵌图标资源的编译期固定断言）
- 全仓库无 `TODO/FIXME/HACK` 遗留

---

## 7. 技术亮点

### 7.1 修饰键状态校准：只在"对不上"时信实时状态

直接用 `GetAsyncKeyState` 覆盖钩子状态会被两个场景带偏：① 被钩子主动吞掉的 Win 不会进入系统实时状态（会破坏「先 Win 后 Ctrl」）；② 注入打字前 `SendInput` 的修饰键 KEYUP 会改变系统实时状态（按住 Ctrl 说话时会让实时状态误报松开）。
所以校准规则是：

```
钩子记录的状态能匹配当前快捷键 → 用钩子记录
否则，实时状态能匹配当前快捷键 → 用实时状态（说明钩子漏掉了松手事件）
否则 → 保持钩子记录
```

被吞掉的 Win（`pending_win` / `session_win` 非 0）在实时状态里补回 `win = true`，保证两种按法顺序都正常。

### 7.2 录音尾帧：先处理最后一包数据，再封口

`Feed::push` 旧逻辑一看到 `stopped` 就直接 flush 并 return，丢弃本回调的 `data`。现在改为：先按正常流程处理这批样本 → 若已停止且尚未补发，再把重采样器里压着的样本和不足一帧的残料一次性送出并置 `tail_flushed`。单测 `stopping_flushes_the_partial_tail_instead_of_dropping_it` 断言停止前 100 个样本 + 停止后回调里的 10 个样本 = 110 个，一个不少。

### 7.3 参数适配来自官方文档，不猜

- message 模型参数表：`intermediate_result_enabled`（默认 false）、`disfluency_removal_enabled`、`keep_dialect`、`vad_model`、`max_sentence_silence`、`vocabulary`、`language_hints`、`heartbeat`、`input.context` 等
- 流式模型参数表里没有 `intermediate_result_enabled`，有 `special_word_filter`，没有 `disfluency_removal_enabled`
- 代码里只做一处 `qwen_model_is_message(model)` 判断（模型名小写包含 `message`），不搞"按模型名自动适配全参数"的框架

---

## 8. 模块清单（本版改动文件）

| 文件 | 改动 |
|---|---|
| `Cargo.toml` / `Cargo.lock` | 版本号 `1.5.0` → `1.5.1` |
| `src/config.rs` | 新增 `QWEN_MODELS` 预设与 `qwen_model_is_message`；千问「口语顺滑」可用性随模型判断；新增对应单测 |
| `src/asr/qwen.rs` | message 模型发送 `intermediate_result_enabled: true`；`special_word_filter` 仅非 message 模型发送；新增对应单测 |
| `src/ui.rs` | 新增 `qwen_model_row`（下拉 + 可编辑输入框）；message 模型下敏感词框灰掉说明；更新重启拦截原因显示在弹窗（`restart_block`）；保存改为落盘成功后再切换钩子；2 处 clippy 警告修复；新增回归测试 |
| `src/hotkey.rs` | `GetAsyncKeyState` 实时状态校准（`query_mods` / `reconcile_mods`）；`held_vk` 长按重复不再改写；新增 2 条单测 |
| `src/audio.rs` | `Feed::push` 停止后不再丢弃最后一包缓冲；强化尾帧回归测试断言为 110 个样本 |
| `src/main.rs` | 启动时快捷键解析失败回退默认值后，同步配置中的显示值，界面与钩子一致 |
| `README.md` | 最新版本、功能特性、模型说明、参数映射表、测试条数、目录产物与版本文档表 |
| `docs/版本历史.md` | 1.5.1 索引行与里程碑 |
| `docs/AI语音模型功能开关模块开发方案.md` | 标注 1.5.1 补充；新增 §十一 千问双模型选择、参数差异、同版本修复与官方来源 |
| `docs/RELEASE_v1.5.1.md` | 本文件 |
| `docs/GITHUB发布文案-v1.5.1.md` / `docs/GITHUB_RELEASE_v1.5.1_EN.md` | 中文 / 英文 GitHub Release 标题与正文 |

---

## 9. 路径与产物

| 项 | 路径 |
|---|---|
| 构建产物（独立 target 目录） | `target\build-151\release\bbvoxi.exe` |
| 发布产物 | `dist\BBVoxi-1.5.1.exe`（不入库，`.gitignore` 已忽略 `/dist/`） |
| 用户配置 | `%APPDATA%\BBVoxi\config.json` |
| 日志 | `%APPDATA%\BBVoxi\logs\bbvoxi.log` |

---

## 10. 测试矩阵

| 项 | 结果 |
|---|---|
| `cargo test` | **265 通过 / 0 失败 / 8 ignored / 0 告警** |
| 相比 1.5.0 | 258 → 265，净增 7 条 |
| `cargo clippy --all-targets` | 零警告 |
| `cargo check --all-targets` | 通过、无警告 |
| `cargo build --release --target-dir target\build-151` | 成功，0 告警 |
| 布局测试 | 服务商页 / 识别选项页 / 高级页 / 通用页在 580 与 520 宽下不撑破窗口，千问模型新行已覆盖 |

新增的 7 条测试：

- 千问模型预设包含两个官方模型且默认值在第一位
- 千问「口语顺滑」：流式不可用、message 可用
- message 模型发送 `intermediate_result_enabled: true`
- message 模型不发送 `special_word_filter`（流式照旧发送）
- 修饰键状态卡死时被实时状态校准；注入导致实时状态失真时不覆盖正确记录
- 纯修饰键长按重复不改写 `held_vk`
- 更新重启被录音 / 未保存拦下时，原因保留给弹窗显示

---

## 11. 已知问题与限制

1. **message 模型的中间结果只支持部分语种**：官方说明仅中文、英文、日语、韩语、葡萄牙语、西班牙语、印尼语及其任意组合会返回中间结果，其他语种只有最终结果（实时输入会等松手才出字）。
2. **message 模型不支持敏感词过滤**：官方参数表没有 `special_word_filter`；界面已灰掉并写明原因，流式模型仍可用。
3. **千问 `language_hints` 仍未接入**：部分语种会不返回中间结果，会让「实时输入」失效；保持「自动识别」。
4. **千问流式模型的润色参数归属待真机确认**：1.5.0 起保留发送 `disfluency_removal_enabled`（官方流式文档未列），界面已灰掉说明；本版不改变该行为。
5. **腾讯三个参数限中文普通话引擎**：`filter_modal` / `convert_num_mode` / `filter_punc` 官方均标注"目前支持中文普通话引擎"，界面已写明。
6. exe **无代码签名证书**，首次运行 Windows 可能提示"未知发布者"。

---

## 12. 升级指南

- **1.5.0 及更早**：下载 `BBVoxi-1.5.1.exe` 覆盖旧 exe；配置文件自动兼容，**无需迁移**。
- **已经能自动更新的用户**：设置窗底部点「检查更新」即可（本版发布后即可检测到）。
- 升级后若想用 message 模型：设置 → 语音服务 → 模型下拉选「语音消息」；注意官方限制（见 §11）。

回滚：直接换回旧 exe 即可；本版没有改配置结构，配置文件仍为版本 3。

---

## 13. 安全与隐私声明

- 本版**没有新增任何联网目标**：仍然只连三家语音服务的官方地址 + GitHub（仅手动点「检查更新」时）。
- 本版**没有新增任何依赖**：21 个直接依赖全部为既有依赖。
- 敏感词 / 热词只存在本地配置文件里，随请求发给对应的语音服务商（与热词同一条通道）。
- 不收集任何使用数据，没有埋点。

---

## 14. 反馈渠道

- 仓库 Issues：描述现象 + 附 `%APPDATA%\BBVoxi\logs\bbvoxi.log` 里对应时间段的日志
- 涉及识别效果的问题，请注明服务商与模型名（设置窗「语音服务」页可看到）

---

## 15. 版权与许可

MIT License。第三方依赖许可见 `Cargo.toml` 与各自仓库。

---

## 16. 附：本版本发布检查表（已勾）

- [x] `Cargo.toml` 版本号 = `1.5.1`
- [x] `cargo test` 265 通过 / 0 失败 / 0 告警
- [x] `cargo clippy --all-targets` 零警告
- [x] `cargo build --release` 成功
- [x] 产物 `dist\BBVoxi-1.5.1.exe`，8,805,376 字节
- [x] SHA-256 已记录并与产物核对
- [x] README「最新版本」已更新
- [x] `docs/版本历史.md` 已更新
- [x] `docs/AI语音模型功能开关模块开发方案.md` 已补 1.5.1 章节
- [x] 中文 / 英文 GitHub 发布文案已准备
- [ ] Git 提交、打 tag、推送（由维护者手动执行）
- [ ] GitHub Release 上传 exe（由维护者手动执行）
