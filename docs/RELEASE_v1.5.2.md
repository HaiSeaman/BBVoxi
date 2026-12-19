# BBVoxi v1.5.2 发布说明

> 发布日期：2026-12-19　|　状态：Stable
> 主题：**腾讯 TokenHub 仅 API Key（模型/地址可改）+ 个人词典英文逗号 + 界面焕新 + 全量审查修复** —— 腾讯云改为 TokenHub Hy ASR 3.0 同步接口，只需填 API Key，模型名与接口地址保留可填写（默认官方值）；个人词典改用英文逗号分隔；设置界面与按键布局全面重排；两轮审查共修掉 11 个真实缺陷

---

## 1. 包信息

| 项 | 值 |
|---|---|
| 产物 | `dist\BBVoxi-1.5.2.exe` |
| 大小 | 8,833,536 字节（约 8.42 MB） |
| SHA-256 | `E49C4DACABC5AC1795714A3A9ED06543416CF5FDC183CC5651017367BA07E321` |
| 构建时间 | 2026-12-19 15:26:58 |
| 构建命令 | `cargo build --release` |
| 工具链 | rustc 1.97.1 / cargo 1.97.1（MSVC，x86_64-pc-windows-msvc） |
| 配置版本 | 仍为 `3`（无版本迁移；腾讯旧凭据字段自动忽略，需改填 TokenHub API Key） |

校验：

```powershell
Get-FileHash .\BBVoxi-1.5.2.exe -Algorithm SHA256
```

---

## 2. 一句话定位

按住快捷键说话、松开即把字打到光标处的 Windows 语音输入法；本版让腾讯云只填一个 API Key 就能用（模型名与接口地址仍可填写，默认官方值），把个人词典改成英文逗号分隔，并整体重排了设置界面与按键布局。

---

## 3. 系统要求

- Windows 10 1809+ / Windows 11（x86_64）
- 普通用户权限即可（无需管理员）
- 首次运行需在 Windows 隐私设置里允许桌面应用访问麦克风
- 程序必须放在**当前用户可写**的目录（`C:\Program Files` 下自动更新无法替换自身）

---

## 4. 安装与首次运行

1. 下载 `BBVoxi-1.5.2.exe`，放到自己可写的目录，双击运行
2. 托盘出现图标，首次运行自动弹出设置窗
3. 「语音服务」页选服务商、填 API Key（腾讯云到 TokenHub 控制台创建 API Key 粘贴即可）→ 点「测试识别」确认能出字
4. 点「保存」，之后关闭窗口 = 最小化到托盘
5. 任意程序的光标处按住快捷键说话，松开即输入

从 1.5.1 及更早版本升级：直接覆盖旧 exe 即可，配置文件自动兼容。

---

## 5. 支持的 ASR 服务商

| 服务商 | 默认模型 / 资源 | 鉴权 | 本版变化 |
|---|---|---|---|
| 阿里云百炼（千问） | `qwen-audio-3.1-asr-flash-streaming`（默认）或 `qwen-audio-3.1-asr-flash-message` | `Authorization: Bearer <API Key>` | 无接口变化（界面/词典格式随版本更新） |
| 火山引擎（豆包） | `volc.seedasr.sauc.duration`（2.0） | `X-Api-Key` + `X-Api-Resource-Id` | 无接口变化（个人词典改为英文逗号分隔） |
| 腾讯云（TokenHub） | 默认 `hy-asr-3.0`（可在设置里改，官方另有 `hy-asr-3.0-preview` / `wand-asr-v1`） | **只需 `Authorization: Bearer <API Key>`** | **从腾讯云实时 WebSocket v2 改为 TokenHub 同步 HTTP 接口**，不再需要 App ID / Secret ID / Secret Key 与本地签名；模型名与接口地址均可填写（默认官方值） |

腾讯云默认接口：`POST https://tokenhub.tencentmaas.com/v1/tenlai/asrproxy/hy/sentence_recognition`（可在设置里改；官方 WAND 同步接口为 `https://tokenhub.tencentmaas.com/v1/wand/asrproxy/sync_transcribe`）。
录音在本地打包为 WAV（16kHz / 16bit / 单声道），松手后按 ≤55 秒分段依次请求并按字符边界拼接文本（英文/数字间补空格，中文直接拼接；默认接口官方上限 60 秒、Base64 后 3MB）。

---

## 6. 完整功能清单

### 6.1 新增 / 变化

**腾讯云改用 TokenHub（只需一个 API Key，模型与接口地址可填写）**

- 「语音服务 → 腾讯云」有 3 个输入框：**API Key**、**模型**（默认 `hy-asr-3.0`）、**接口地址**（默认官方 Hy ASR 3.0 同步地址）；不再出现 App ID / Secret ID / Secret Key 和引擎下拉，也不需要本地签名。
- 模型名和接口地址有官方默认值，普通用户只填 API Key 即可；需要按官网切换模型/接入点时可自行修改，保存前不会改动默认值。
- 按官方文档区分请求体：默认 `/v1/tenlai/asrproxy/hy/sentence_recognition` 发送 `source_type: 1`、`data_len`、`voice_encode_format: "wav"`、`data`；官方 `/v1/wand/asrproxy/sync_transcribe`（`hy-asr-3.0-preview` / `wand-asr-v1`）自动省略 `source_type` / `data_len`，只发 `model` / `voice_encode_format` / `data`。
- 模型为空、接口地址为空或格式不对（缺主机名/含空格）会在开始录音前报错；`credentials_ready` 与连接阶段使用同一套校验。
- 超过 55 秒的录音自动分段，逐段识别后按字符边界拼接（英文/数字间补空格，中文直接拼）；中途某段失败会保留已识别的段落并如实提示。
- 按 TokenHub 错误体（`error.message_zh` / `error.message` / `code`）给出中文错误说明；`message_zh` 为空白时自动回退到 `message`。
- 因新接口无实时流式能力，腾讯下「实时输入」灰显并说明原因；「标点 / 口语顺滑 / 数字转书面格式 / 识别语言 / 个人词典」也按官方参数表如实标为不支持，不保留假开关。
- 麦克风释放后等待结果的阶段单独显示「识别中」（页面状态胶囊、底部反馈条与托盘提示一致），不再谎称「录音中」。

**个人词典改为英文逗号分隔**

- 输入示例：`宝可梦,张三丰,BBVoxi`，不再一行一个词撑高输入框。
- 解析兼容旧配置里的换行符与中文逗号 `，`，老用户词表不丢。
- 敏感词仍是独立解析、保持一行一个，不受个人词典格式影响。

**界面与按键布局焕新**

- 配色：冷雾蓝底 + 白卡片 + 靛蓝主色 + 青绿渐变点缀（取自应用图标）；卡片圆角 14、更柔和的投影。
- 页签：四个页签改为凹槽导航轨，选中项为白卡片 + 强调色文字 + 底部靛蓝→青绿渐变短线；悬停显示页签说明。
- 快捷键：把「Ctrl + Win」拆成一颗颗键帽显示；超长组合退回整块截断键帽，完整内容悬停可见；录制新快捷键时改为强调色提示块。
- 按钮：所有次要按钮统一浅灰描边样式，悬停/按下有强调色淡底反馈；主按钮悬停微调明度；底部操作条改为左侧辅助操作、最右「版本号 + 保存」。
- 设置行：整行可点的设置行补齐悬停反馈；开关圆点加轻微投影；未选中分段按钮补齐悬停态。
- 底部「最近识别」：左侧新增 3px 状态竖条（录音/出错红、提示琥珀、结果青绿、空状态灰），标签列对齐卡片的标签列。
- 弹窗：统一主/次按钮样式，并在弹窗内显式使用同一套主题配色。

### 6.2 修复（全量审查发现的 5 个真实缺陷）

| # | 问题 | 修复 |
|---|---|---|
| 1 | 按住触发键录着、先松修饰键结束录音后，触发键的长按自动重复 keydown 会漏给前台：多打 `1111` 或修饰键卡住（`hotkey.rs`） | 已吞过 keydown 的 `held_vk`，其自动重复与 keyup 继续吞 |
| 2 | 点过「测试识别」后关窗选「不保存」，`edit` 回滚了但会话线程用的 `shared_cfg` 仍是未保存配置（`ui.rs`） | `discard_changes` 末尾同步回滚 `shared_cfg` |
| 3 | 更新重启成功后线程结束的通道断开被误判为"更新失败"；窗口隐藏时 `ui()` 不绘制，收不到 `RestartOk`，老进程不退出（`ui.rs` / `main.rs`） | `RestartOk` 收回 `Idle` 并丢弃接收端；`main::logic` 每帧也调用 `poll_update` |
| 4 | 出错/提示占着「最近识别」时把上次结果藏起来，但提示文案却写着"文字在「最近识别」里"（`ui.rs`） | 结果并入同一行显示、文字可选中、悬停看全文 |
| 5 | 网络已确认断开后收尾仍调用 `close()`，发送/刷新各 5 秒超时，最坏再卡 10 秒（`session.rs`） | `link_broken` 时跳过发关闭帧 |

**二轮全量审查再修的 6 个问题：**

1. **识别中状态独立**：腾讯同步 HTTP 等待期间界面/托盘此前仍显示「录音中」、按钮和重启被误判 → 新增 `Snapshot.recognizing`，显示「识别中」，测试按钮禁用、更新重启仍拦截。
2. **托盘「退出」绕过未保存确认**：有未保存改动时托盘退出会静默丢失配置 → 改为亮出设置窗并提示先保存再退出。
3. **接口地址校验不完整**：`https://`、含空格等非法地址此前显示「就绪」、录完才失败 → 新增 `valid_endpoint`，腾讯/千问在开始录音前拦截并提示。
4. **麦克风枚举失败误报不在线**：枚举失败时会谎称已选设备被拔掉/停用 → 改为显示「麦克风列表读取失败，无法确认」。
5. **多段识别结果粘连**：超过 55 秒分段后英文/中英混说可能拼成 `helloworld` → 按字符边界补空格（中文直接拼）。
6. **空白 `message_zh` 挡住错误原因**：错误体中 `message_zh: ""` 会导致真正 `message` 丢失 → 每个候选先过滤空白再回退。

### 6.3 精简与审查

- 删除不再使用的 3 个直接依赖：`hmac`、`sha1`、`percent-encoding`（直接依赖 21 → 18）；`base64` 仍用于 TokenHub 请求体编码。
- `Cargo.lock` 随依赖移除自动更新。
- `cargo clippy --all-targets` 零警告。
- 新增/更新测试：TokenHub 请求体/WAV/分段/自定义模型与 WAND 接口字段差异/错误解析与空白中文回退/空 Key 与非法地址拦截、分段文本拼接、个人词典逗号解析与旧格式兼容、敏感词不拆分、快捷键自动重复回归、不保存回滚共享配置、重启成功不误报、错误提示保留最近结果、识别中状态、千问地址校验、麦克风枚举失败提示、超长快捷键行不溢出。

---

## 7. 技术亮点

### 7.1 TokenHub 同步识别链路

```
按住快捷键：本地累积 16kHz / 16bit 单声道 PCM（不发起网络请求）
松开快捷键：按 ≤55 秒切块
          → 每块封装 WAV（44 字节标准头 + PCM 小端样本）
          → JSON: model（设置值，默认 hy-asr-3.0）, source_type=1, data_len=WAV字节数,
                  voice_encode_format="wav", data=Base64(WAV)
            （若接口地址是 /v1/wand/asrproxy/sync_transcribe，则省略 source_type/data_len）
          → POST 接口地址（设置值，默认 tokenhub.tencentmaas.com/.../hy/sentence_recognition）
          → 读取 output.text / output.status，失败取 error.message_zh（空白则回退 message）
```

- HTTP 调用放在 `tokio::task::spawn_blocking`，不阻塞 tokio 工作线程；缺 API Key 在开始录音前就报错。
- 55 秒 × 16k × 16bit × 2 = 1,760,000 字节，Base64 后约 2.35MB，给官方 3MB 上限留足余量。
- 使用自描述的 WAV 文件头而非裸 PCM，采样率/声道/位深随请求体自带，不依赖服务端默认值。

### 7.2 个人词典与敏感词分开解析

- `hotword_list`：按 `,`、`，`、换行切分，trim 后去空项；
- `line_list`：敏感词专用，仍按行切分；
- 千问/豆包热词共用 `hotword_list`，保证两家词表一致；千问/豆包敏感词共用 `line_list`，不会把含逗号的敏感词拆开。

### 7.3 界面约束测试

- 布局测试继续把「每个页签内容总高 ≤600px、卡片恰好 1 张、520 最窄窗口不溢出」钉死；
- 新增 `long_hotkey_row_keeps_controls_inside_the_window`（超长快捷键在 580/520 宽下不顶出「重新录制」）；
- `general_page_has_a_microphone_picker` 增加断言：默认 `Ctrl + Win` 确实被拆成两颗键帽文本；
- WCAG 对比度测试校验新配色（正文、次要文字、状态胶囊、主按钮、选中项、禁用控件）全部达标。

---

## 8. 模块清单

| 文件 | 本版变化 |
|---|---|
| `src/asr/tencent.rs` | 完全改为 TokenHub 同步接口：API Key + 可配置模型/接口地址、按接口分支组包、WAV 打包、≤55 秒分段、分段文本拼接、错误解析与单测 |
| `src/asr/mod.rs` | `AsrClient` 增加 WS / 腾讯同步两种传输；`hotword_list` 改逗号解析；新增 `line_list` |
| `src/asr/qwen.rs` / `doubao.rs` | 敏感词改用 `line_list` |
| `src/config.rs` | `TencentConfig` 含 `api_key` / `model` / `base_url`（后两项默认官方值）；新增 `valid_endpoint` 地址校验并接入千问/腾讯 `credentials_ready`；移除两个旧腾讯选项字段；新增常量 `TENCENT_URL` / `TENCENT_MODEL` |
| `src/session.rs` | 新增 `recognizing` 状态；收尾阶段清理队列中的按键指令；断链时跳过关闭帧 |
| `src/hotkey.rs` | 修复修饰键松开后触发键自动重复漏吞 |
| `src/ui.rs` | 界面重排、配色与组件状态、键帽显示、按钮辅助函数、最近识别状态条；腾讯模型/地址输入框；识别中状态、托盘退出提示、麦克风枚举失败文案等修复 |
| `src/main.rs` | `logic()` 每帧调用 `poll_update()`；托盘支持识别中状态与未保存退出拦截 |
| `Cargo.toml` | 版本 1.5.2；删除 `hmac`、`sha1`、`percent-encoding` |

---

## 9. 路径与产物

- 源码：`src/`（16 个模块）
- 构建产物：`target\release\bbvoxi.exe`
- 发布包：`dist\BBVoxi-1.5.2.exe`
- 配置：`%APPDATA%\BBVoxi\config.json`（配置版本仍为 3）
- 日志：`%APPDATA%\BBVoxi\logs\bbvoxi.log`

---

## 10. 测试矩阵

| 项 | 结果 |
|---|---|
| `cargo test` | **273 通过 / 0 失败 / 8 ignored**（需真机或联网的手动用例） |
| `cargo clippy --all-targets` | 零警告 |
| `cargo build --release` | 成功，工具链 rustc 1.97.1 / cargo 1.97.1 |
| TokenHub 协议单测 | 请求体字段、WAV 头（16k/16bit/单声道）、样本小端写入、60 秒切两段、每段 Base64 ≤3MB、自定义模型与 WAND 接口字段差异、分段文本拼接、成功/失败/非 JSON/空白中文回退错误解析、空 Key/空模型/非法地址拦截 |
| 个人词典单测 | 英文逗号/旧换行/中文逗号/空项、敏感词不按逗号拆 |
| 界面布局测试 | 腾讯页模型/接口地址输入框、每页 ≤600px、每页 1 张卡片、520/580 不撑宽、不溢出、长快捷键行、麦克风枚举失败文案、结果条状态、WCAG 对比度、控件文字色一致性 |
| 回归单测 | 快捷键自动重复、丢弃改动回滚共享配置、重启成功不误报、错误提示保留最近结果、断链跳过关闭帧、识别中胶囊、地址校验、托盘退出拦截提示 |
| 人工/联网用例 | 8 条保留 `#[ignore]`，未在自动化中执行 |

> 按项目开发规则，本版未打开 GUI 做人工弹窗测试；界面部分通过离屏布局渲染测试验证几何、配色与关键文本。

---

## 11. 已知问题与限制

- 腾讯 TokenHub 同步接口没有实时流式能力：腾讯下不支持「边说边打字」，松手后一次性返回结果（界面已灰显说明）；
- 腾讯 TokenHub 同步接口没有标点 / 语气词 / 数字转换 / 语言 / 热词参数，相关开关在腾讯下禁用或注明不生效；
- 官方单请求上限 60 秒 / Base64 后 3MB，程序按 55 秒分段；极长录音会依次多次请求，耗时随段数增加；
- 腾讯云从老实时接口升级到 TokenHub 后，旧配置里的 App ID / Secret ID / Secret Key 不再使用，需要在 TokenHub 控制台创建 API Key 并填入；模型与接口地址默认已是官方值，一般无需修改；
- 若自行把模型改成 `hy-asr-3.0-preview` 等 WAND 同步模型，需要同时把接口地址改为 `https://tokenhub.tencentmaas.com/v1/wand/asrproxy/sync_transcribe`，否则服务端会提示模型不匹配；异步接口（create_rec_task）不支持，本程序只走同步返回；
- 豆包「高精度」模式仍不支持实时输入逐字上屏；千问 message 模型中间结果只支持部分语种；千问 `language_hints` 仍未接入；
- 目标窗口以管理员权限运行时无法输入（Windows UIPI）；exe 没有代码签名证书，首次运行 Windows 可能提示"未知发布者"。

---

## 12. 升级指南

- **从 1.5.1 及更早版本**：直接下载 `BBVoxi-1.5.2.exe` 覆盖旧 exe 即可，配置无需迁移；
- **使用腾讯云的用户**：升级后到「语音服务 → 腾讯云」填入 TokenHub API Key，模型与接口地址默认已是官方值（旧三元组自动忽略，不会导致配置损坏）；
- **使用千问 / 豆包的用户**：原有凭据、模型与开关保持不变；如个人词典原来是换行分隔，仍能正常解析，界面提示可改为英文逗号；
- **1.4.1 及以后**：也可在设置窗底部点「检查更新」自动升级到 1.5.2；
- 想回滚：换回旧 exe 即可；注意回滚到 1.5.1 时腾讯旧三元组已被新配置覆盖，需要重新填写。

---

## 13. 安全与隐私声明

- 腾讯 TokenHub API Key 只保存到本机 `%APPDATA%\BBVoxi\config.json`，仅随 HTTPS 请求发给 `tokenhub.tencentmaas.com`；
- 录音数据只发送给用户自己选择的服务商；腾讯模式下在本地组装 WAV 后通过 HTTPS POST 发送；
- 日志不记录 API Key 与音频内容；
- 本程序不收集任何遥测数据。

---

## 14. 反馈渠道

- 项目地址：<https://github.com/HaiSeaman/BBVoxi>
- 设置窗底部「项目地址」可直接用系统浏览器打开；问题请附日志 `%APPDATA%\BBVoxi\logs\bbvoxi.log` 与复现步骤。

---

## 15. 版权与许可

MIT License，详见仓库 `LICENSE`。

---

## 16. 附：本版本发布检查表（已勾）

- [x] `Cargo.toml` 版本已改为 `1.5.2`
- [x] `cargo test` 273 通过 / 0 失败
- [x] `cargo clippy --all-targets` 零警告
- [x] `cargo build --release` 成功
- [x] `dist\BBVoxi-1.5.2.exe` 已生成并核对 SHA-256
- [x] `README.md` 最新版本行、发布说明与文档索引已更新
- [x] `docs/版本历史.md` 索引与里程碑已更新
- [x] `docs/AI语音模型功能开关模块开发方案.md` 已补充 v1.5.2 当前实现说明
- [x] `docs/自动更新方案.md` 发版示例版本已更新
- [x] 中文发布文案 `docs/GITHUB发布文案-v1.5.2.md` 与英文版 `docs/GITHUB_RELEASE_v1.5.2_EN.md` 已生成
