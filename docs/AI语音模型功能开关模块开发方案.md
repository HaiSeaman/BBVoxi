# AI 语音模型「功能开关」模块开发方案

> 目标：把三家语音识别服务**官方真实支持**的可调功能，做成软件里看得见、拨得动、拨了真生效的开关；
> 同时把现在那些「拨了也不接线」的假开关修掉。
>
> 核对时间：2026-12-15；最新增补：2026-12-31（v1.11.0 见 §三十六；v1.10.7 见 §三十五；v1.10.6 见 §三十四；v1.10.5 见 §三十三；v1.10.4 见 §三十二；v1.10.3 见 §三十一；v1.10.2 见 §三十；v1.10.1 见 §二十九；v1.10.0 修订见 §二十八；v1.10.0 见 §二十七；v1.9.2 见 §二十六；v1.9.1 见 §二十五；v1.9.0 见 §二十四；v1.8.2 见 §二十三；v1.8.1 见 §二十二；v1.8.0 见 §二十一）。官方文档随时会变，所有结论都标了来源链接（见文末）。
>
> **状态：已实施，随 v1.5.0（2026-12-15）发布。** 实施结果与偏差记录见 §5.4 与 §7 的说明；
> 实际测试为 258 条通过 / 0 失败 / 8 条标 `ignore` 的手动用例。
> **v1.5.1（2026-12-17）补充**：千问模型栏改为「两个官方模型下拉 + 自定义输入」，
> 按官方文档区分 `qwen-audio-3.1-asr-flash-streaming` 与 `qwen-audio-3.1-asr-flash-message`
> 的参数差异（见文末 §十一）；测试增至 **265 条通过 / 0 失败**。
>
> **v1.5.2（2026-12-19）历史变更（v1.5.2～v1.6.7 的同步实现，v1.7.0 已改回实时 Hy-ASR）**：腾讯云当时从「实时 WebSocket + 三元组签名」切换为
> **TokenHub Hy ASR 3.0 同步 HTTP 接口**（仅需 API Key，Bearer 鉴权）；个人词典改为英文逗号分隔；
> 设置界面全面重排。因此本文 §一、§二、§三、§五、§六、§七中关于「腾讯实时接口 / `filter_modal` /
> `convert_num_mode` / `filter_punc` / 语言引擎 / 控制台热词表」的内容均为 **v1.5.0 历史设计**，
> 现行实现、能力矩阵、配置字段与界面行为见文末 **§十二**；测试为 **273 条通过 / 0 失败**。
>
> **v1.6.0（2026-12-19）补充**：停顿断句下拉新增 `2000 毫秒（长停顿）` 与 `2500 毫秒（超长停顿）`（档位变为
> `0/500/800/1000/1500/2000/2500`，默认仍为 0 = 官方 800ms）；官方依据与核对说明见文末 **§十三**。
> 悬浮录音条、极光青春主题与 Esc 取消属于界面/交互功能，不改变任何 ASR 请求参数，详见
> [悬浮录音条与极光主题实现报告-v1.6.0.md](./悬浮录音条与极光主题实现报告-v1.6.0.md) 与 [RELEASE_v1.6.0.md](./RELEASE_v1.6.0.md)。
> 测试为 **286 条通过 / 0 失败 / 8 ignored**。
> 另：设置页签已由 4 个增为 5 个（语音服务 / 识别选项 / 高级 / 通用 / 悬浮条），模型开关仍分布在「识别选项」与「高级」两页。
>
> **v1.6.1（2026-12-19）补充**：本版**没有任何 ASR 模型参数变化**（三家请求参数、鉴权与端点保持 1.6.0 现状）。
> 新增提示音模块 `src/sound.rs`（开始录音「咚」/ 识别出文字「叮」，与模型无关）、「通用」页提示音开关与 0~200% 音量滑块、
> 悬浮条 UI 重做（留白对称 + 彩虹计时），并完成一轮全量审查修复（豆包最后一包丢字、多条未定稿片段、会话收尾等）。
> 详见 [悬浮条重做与提示音实现报告-v1.6.1.md](./悬浮条重做与提示音实现报告-v1.6.1.md) 与 [RELEASE_v1.6.1.md](./RELEASE_v1.6.1.md)；
> 测试为 **302 条通过 / 0 失败 / 8 ignored**。
>
> **v1.6.2（2026-12-20）补充**：本版**没有任何 ASR 模型参数变化**（三家请求参数、鉴权与端点保持 1.6.1 现状，配置版本仍为 3）。
> 新增使用统计 `src/stats.rs`（右上角统计胶囊：时长按分钟向下取整 / 条数 / 字数，独立 `stats.json`，只统计正式使用成功识别）、
> 识别历史记录 `src/history.rs`（个人词典下方最多 500 条、单行紧凑、复制与清空确认、独立 `history.json`）、
> 公共存储工具 `src/storage.rs`（配置/统计/历史共用原子写盘），并重做头部胶囊与托盘左键交互（左键打开设置、右键弹菜单）；
> 同时完成一轮全量审查修复 9 项。详见 [统计与历史记录实现报告-v1.6.2.md](./统计与历史记录实现报告-v1.6.2.md) 与 [RELEASE_v1.6.2.md](./RELEASE_v1.6.2.md)；
> 测试为 **328 条通过 / 0 失败 / 8 ignored**。
>
> **v1.6.3（2026-12-20）补充（当时实现）**：本版**没有任何 ASR 模型请求参数变化**（三家端点、鉴权、模型保持 1.6.2 现状，配置版本仍为 3）。
> 新增 `Options.hotwords_enabled`（默认 `true`）：关闭后千问/豆包不发送任何热词参数；腾讯下开关灰显说明接口不支持。
> 个人词典与敏感词改为共用 `DictionaryTagInput` 标签输入框，底层解析统一为 `hotword_list`（英文/中文逗号、换行、回车分隔，去空白空项；旧换行配置兼容），删除 `line_list`。
> 设置页签由 5 个调整回 **4 个**（语音服务 / 识别选项 / 通用 / 悬浮条）：服务商改下拉栏，「高级」页并入「通用」页下半部分；「识别选项」新增「配置备份」导出/导入。
> 千问官方能力表中的「预编译热词」（`parameters.vocabulary_id`，需先在阿里云百炼创建词表、`target_model` 与识别模型一致）**暂未接入**；界面个人词典已明确标注「即时热词」，与预编译热词的区别写在说明气泡中。
> 提示音由峰值归一化改为 RMS 归一化（100%=0.10、200%=0.20，等响度且不削波）；详见 [UI改版与配置备份实现报告-v1.6.3.md](./UI改版与配置备份实现报告-v1.6.3.md) 与 [RELEASE_v1.6.3.md](./RELEASE_v1.6.3.md)；
> 测试为 **339 条通过 / 0 失败 / 8 ignored**。
>
> **v1.6.4（2026-12-20）补充（当时实现）**：本版同样**没有任何 ASR 模型请求参数、端点、鉴权或配置字段变化**（三家与 1.6.3 完全一致，配置版本仍为 3）。
> 本轮只改悬浮条 HUD（`src/overlay.rs`：去麦克风图标、紧凑粉彩波形+计时、固定区域、物理像素对齐、Esc 0.18s 淡出）、主界面自适应布局/表单对齐/彩虹控件（`src/ui.rs`）、标签输入框自绘换行（`src/tag_input.rs`）。
> 详见 [悬浮条与界面视觉优化实现报告-v1.6.4.md](./悬浮条与界面视觉优化实现报告-v1.6.4.md) 与 [RELEASE_v1.6.4.md](./RELEASE_v1.6.4.md)；测试为 **349 条通过 / 0 失败 / 8 ignored**。
>
> **v1.7.0（2026-12-21）重要变更（当时实现）**：腾讯云已从 TokenHub 同步接口**改回官方实时 WebSocket Hy-ASR**（AppID+SecretID+SecretKey、HMAC-SHA1、`engine_model_type=Hy-ASR`；旧名 `hy-asr-3.0`/`Hy-ASR-3.0-preview` 自动归一，修复实机 4001 报错）；面板固定显示 Hy-ASR，旧 TokenHub 字段仅保留配置不参与识别。豆包热词改到 `request.corpus.context`、语言改到 `audio.language`，并修复同帧定稿+尾巴/尾巴撤回/英文空格。千问新增「上下文提示词」开关（默认关，`message` 仅生效，`streaming` 置灰，取最近 N 条默认 3/范围 1~5，最近 N 条已确认 `input_text` 上下文、每条 ≤400 字符末尾截断、识别中定稿用 `continue-task` 更新）、「拾音模式」下拉（默认 `near_meeting_16k`/可选 `far_field_meeting_16k` → `vad_model`，仅 3.1 模型发送）；现有「实时输入」映射 message `intermediate_result_enabled`、「口语顺滑」映射 message `disfluency_removal_enabled`（默认改 false，仅最终结果生效）；中间结果按 `sentence_id` 整句替换。测试 **396 通过 / 0 失败 / 9 ignored**；现行字段、能力、迁移与官方依据详见文末 **§十八** 与 [RELEASE_v1.7.0.md](./RELEASE_v1.7.0.md)、[实现报告](./语音识别实时流式与千问上下文升级实现报告-v1.7.0.md)。本文 §十二、§十三、§十七保留为对应历史版本快照。
>
> **v1.7.1（2026-12-21）重要变更（当前实现以此为准）**：豆包整体升级到官方推荐的新版实时 JSON 事件接口 `wss://openspeech.bytedance.com/api/v3/speech-to-text/realtime`（模型 `seed-asr-realtime-2.0`、只带 `X-Api-Key`）；新增 `DoubaoDelay {Low,Medium,High}` 映射 `session.audio.input.transcription.delay`（默认 high，识别选项页豆包专属区下拉）；热词改为 `transcription.keywords` 字符串数组、扩展参数移到会话顶层 `extension.request`（敏感词为对象），旧 `bigmodel_async/nostream` 与 `resource_id`（仅兼容保留不发送）、手选语言已移除；`Transcript` 改按句号保存以支持前后句乱序定稿，`error` 就绪后改 `Warning` 继续。腾讯握手新增 `needvad=1`、界面按实际引擎显示（默认 `Hy-ASR（混元 Hy ASR 3.0）`）。千问 3.1 streaming 放开官方确认支持的 `input.context`/`continue-task`，非 3.1 模型下拾音/方言/上下文全部置灰说明。设置页签四→三（语音服务/识别选项/通用）：原悬浮条设置全部搬到通用页顶部，识别选项页上半部分为共用开关、下半部分按服务商显示豆包/千问/腾讯专属区。删除 `clipboard_fallback` 字段、开关及 `typer`/`injector` 自动粘贴代码，只保留默认开启的「结果总留一份到剪贴板」。悬浮条先隐藏创建并设置圆角/DWM/不抢焦点（DPI×界面缩放）后再显示，修复启动白/半透明闪层。另完成全仓审查修复（慢网队列、热键、Esc、音频采样格式、标签粘贴、密钥显示、导入拦截、更新资产匹配、备份版本校验等）。测试 **399 通过 / 0 失败 / 8 ignored**，clippy 零警告，配置版本仍为 3；直接依赖 21→20（移除未再使用的直接 `flate2`，无新增包）。现行细节见文末 **§十九** 与 [RELEASE_v1.7.1.md](./RELEASE_v1.7.1.md)、[实现报告](./豆包实时接口升级与界面设置整理实现报告-v1.7.1.md)；§十八保留为 v1.7.0 当时快照。

---

## 一、结论先说（先看这三条，省得翻全文）

> ⚠️ **以下三条是 v1.5.0 当时对腾讯实时接口的核对结论**；v1.5.2～v1.6.7 曾改为 TokenHub 同步接口
> （那一时期官方参数表不再提供标点 / 语气词 / 数字转换 / 语言 / 热词参数，相关开关统一灰显禁用），
> **v1.7.0 起腾讯已改回实时 WebSocket Hy-ASR**（默认引擎 `Hy-ASR`，v1.7.1 起握手加 `needvad=1`），现行行为以 **§十九** 为准（§十八为 v1.7.0 快照）。

1. **「自动添加标点」不是三家都能关（v1.5.0 实时接口结论）。**
   - 豆包：`enable_punc` 可以真正开关。
   - 千问：`qwen-audio-3.1-asr-flash-streaming` 官方明确「标点固定开启、不支持修改」。
   - 腾讯（v1.5.0 实时接口）：只有 `filter_punc`＝「过滤句末的句号」（0/1，限中文普通话引擎），关不掉整段标点；
     **v1.5.2 起 TokenHub 同步接口没有此参数，腾讯下「自动添加标点」直接禁用并写明原因。**
   所以这个开关以后要按服务商显示真实状态，不能再给一个"看起来能拨"的假开关。

2. **「语音整理（口语顺滑 / 去语气词）」三家差别最大（v1.5.0 实时接口结论）。**
   - 豆包：`enable_ddc`，可开关，默认关（我们软件默认开）。
   - 腾讯（v1.5.0 实时接口）：`filter_modal`，不是开关而是**三档**（0 不过滤 / 1 部分过滤 / 2 严格过滤）；
     **v1.5.2 起 TokenHub 同步接口没有语气词参数，腾讯下「口语顺滑」禁用并写明原因。**
   - 千问：**流式模型没有这个参数**。官方只在 `qwen-audio-3.1-asr-flash-message`（短语音版）文档里有 `disfluency_removal_enabled`。
     我们现在的代码给流式模型发了这个参数，属于「官方没定义、靠运气被忽略」。

3. **现在代码里给千问发的 3 个参数，官方流式文档里一个都没有**：
   `semantic_punctuation_enabled`、`disfluency_removal_enabled`、`intermediate_result_enabled`。
   其中 `semantic_punctuation_enabled` 在官方文档里是 **Paraformer 的"语义断句"参数**（控制断句方式，不是加不加标点），
   我们把它当成"自动添加标点"在用，是理解错位。

> 一句话建议：**先修 3 个假开关（不动配置结构），再加 8 个官方确实支持的开关（默认值全部等于现在的行为）。**

---

## 二、软件现状：代码与可调功能盘点

### 2.1 软件整体模块（23 个源文件，一句话一个；下表为早期版本快照，v1.7.1 现行模块说明见 §十九）

| 模块 | 文件 | 一句话职责 |
|---|---|---|
| 程序入口 | `main.rs` | 加载配置、开托盘、建设置窗、接收快捷键事件、拉起会话 |
| 录音会话 | `session.rs` | 一次"按住说话"的完整流程：开麦 → 连服务 → 边发边收 → 收尾打字/对账 |
| 麦克风 | `audio.rs` | 枚举设备、按选定设备采集 16k/16bit 单声道 PCM；**v1.6.0 起** 同时输出 RMS 音量原子值供悬浮条波形 |
| 识别统一层 | `asr/mod.rs` | 识别抽象与结果累积（v1.7.1 起按句号 `BTreeMap` 保存定稿/临时、支持乱序定稿；`Parsed::Warning`；英文边界空格已含引号/括号/百分号/重音）；三家统一走 WebSocket 实时流 |
| 千问 | `asr/qwen.rs` | 千问 `run-task` 帧与结果解析 |
| 豆包 | `asr/doubao.rs` | **v1.7.1 起**：官方新版实时 JSON 事件接口（`session.create`、`input_audio_buffer.append`、`session.close`；`transcription.delay/keywords`、`turn_detection`、顶层 `extension.request`；`session.created`/`partial`/`completed`/`error`/`session.closed` 解析）；旧二进制协议为历史 |
| 腾讯 | `asr/tencent.rs` | **v1.7.0 起**：实时 Hy-ASR WebSocket（AppID+SecretID+SecretKey、HMAC-SHA1、PCM、Hy-ASR 引擎、热词与结果解析）；v1.5.2～v1.6.7 的 TokenHub 同步实现为历史 |
| 实时打字 | `typer.rs` | 边识别边写、被修正时回退重打；**v1.7.1 起** 删除自动剪贴板粘贴兜底，注入失败只记录原因由会话把完整结果留到剪贴板供手动粘贴；取消录音时退格撤回预览文字 |
| 文字注入 | `injector.rs` | 用 `SendInput` 往目标窗口发按键（含中文 Unicode 注入、Win 补发）；**v1.7.1 起** 不再包含 `Ctrl+V` 自动粘贴 |
| 剪贴板 | `clipboard.rs` | 读写剪贴板与回读校验，供「结果总留一份到剪贴板」/失败交付使用（v1.7.1 起无自动粘贴兜底） |
| 全局快捷键 | `hotkey.rs` | 低级键盘钩子、按住/松开识别、改键捕捉；**v1.6.0 起** 录音中 Esc 取消 |
| 悬浮录音条 | `overlay.rs` | **v1.6.0 新增**：录音中屏幕底部圆角彩虹波形 + 大号等宽计时、拖动记住位置、锁定穿透、三档大小；同进程 deferred 视口、Win32 圆角窗口区域、不抢焦点；**v1.6.1** 留白对称重做、计时彩虹色、三档尺寸重排 |
| 提示音 | `sound.rs` | **v1.6.1 新增**：运行时长弦波合成提示音（开始录音「咚」G5 / 识别出文字「叮」G6）、0~200% 音量分档缓存、`PlaySoundW` 异步播放；与模型无关 |
| 设置界面 | `ui.rs` | **v1.7.1 起三个页签**（语音服务 / 识别选项 / 通用；原悬浮条设置并入通用页顶部，识别选项按共用/服务商专属分区）；所有开关、键帽式快捷键、状态条、"测试识别"；「极光青春」深/浅配色；顶部统计/状态胶囊、个人词典下方识别历史；豆包延迟下拉/腾讯实际引擎显示/千问特性置灰/密钥独立显示/导入拦截/更新弹窗保存并重启等；**v1.7.2 起悬浮条显示开关、锁定开关、大小档位均点一下立即生效并落盘，写盘失败回退** |
| 使用统计 | `stats.rs` | **v1.6.2 新增**：累计录音毫秒 / 识别条数 / 识别字数，`stats.json` 加载与原子写盘（与模型无关） |
| 识别历史 | `history.rs` | **v1.6.2 新增**：最多 500 条识别记录（时间/耗时/文字），`history.json` 加载与原子写盘、记录/清空写锁、时间与耗时格式化（与模型无关） |
| 公共存储 | `storage.rs` | **v1.6.2 新增**：数据目录 `%APPDATA%\BBVoxi` 与原子写盘工具，配置 / 统计 / 历史 / 日志共用 |
| 配置 | `config.rs` | 配置结构、默认值、版本迁移、原子写盘（v1.6.2 起统一走 `storage::atomic_write`） |
| 开机自启 | `autostart.rs` | 注册表自启项 |
| 自动更新 | `update.rs` | 查 GitHub 最新版、下载、校验、替换自身 |
| 日志 | `log.rs` | 写本地日志文件（排障唯一的窗口）|

一眼看懂的数据流：
**热键按下 → `audio` 采集 → `asr` 边发边收 → `typer`/`injector`/`clipboard` 把字送进目标程序**
——本次要动的开关，全部集中在「`config`（存）→ `ui`（拨）→ `asr` 三家（用）」这一段。

### 2.1.1 本次方案会碰到的模块（精确位置）

> 下表行号是 v1.5.0 规划时的快照；v1.5.2 与 v1.6.0 当前实现与位置说明见 §十二、§十三。

| 模块 | 文件 | 职责 | 关键位置 |
|---|---|---|---|
| 配置模型 | [config.rs](file:///d:/AI/Github/BBVoxi/BBVoxi/src/config.rs#L141-L193) | `Config` / `Options` / 三家各自的凭据与地址 | `Options` 在 141~193 行；默认值 167 行；版本迁移 274 行 |
| ASR 统一层 | [asr/mod.rs](file:///d:/AI/Github/BBVoxi/BBVoxi/src/asr/mod.rs#L126-L173) | 三家统一抽象、结果累积、连接与收发 | `Backend` 126 行、`build_backend` 515 行、`request_spec` 535 行 |
| 千问 | [asr/qwen.rs](file:///d:/AI/Github/BBVoxi/BBVoxi/src/asr/qwen.rs#L26-L69) | 组装 `run-task` 启动帧 | `start_messages` 26~69 行 |
| 豆包 | [asr/doubao.rs](file:///d:/AI/Github/BBVoxi/BBVoxi/src/asr/doubao.rs#L103-L137) | 组装 `full client request`（gzip） | `start_messages` 103~137 行 |
| 腾讯 | [asr/tencent.rs](file:///d:/AI/Github/BBVoxi/BBVoxi/src/asr/tencent.rs#L150-L200) | 拼带签名的 URL | `signed_url_at` 150~200 行 |
| 设置界面 | [ui.rs](file:///d:/AI/Github/BBVoxi/BBVoxi/src/ui.rs#L840-L912) | 三个页签、各种开关控件 | `options_page` 840~912 行；`setting_row` 2055 行；`segmented` 2350 行 |
| 会话 | [session.rs](file:///d:/AI/Github/BBVoxi/BBVoxi/src/session.rs#L236-L283) | 每次录音开始时克隆一份配置 | 244~250 行；`AsrClient::connect` 277 行 |

**关键机制**：每次按快捷键录音，`run_session` 都会把配置**重新克隆一份**（session.rs 244~250 行）。
所以开关保存后**下一次说话就生效，不用重启**——这一点新模块直接继承，不需要额外做。

### 2.2 现在能调的功能（现有 `Options` 字段 + 服务商专属项）

| 界面开关 | 配置字段 | 千问落到哪 | 豆包落到哪 | 腾讯落到哪 |
|---|---|---|---|---|
| 实时输入 | `live_typing` | 纯客户端行为（`typer.rs`），与模型无关 | 同左 | **不支持**（TokenHub 同步接口松手后一次返回，界面禁用） |
| 剪贴板粘贴兜底 | `clipboard_fallback` | 纯客户端 | 同左 | 纯客户端 |
| 结果总留一份 | `keep_on_clipboard` | 纯客户端 | 同左 | 纯客户端 |
| 自动添加标点 | `auto_punctuation` | `semantic_punctuation_enabled`（**参数用错**，1.5.0 已停发） | `enable_punc` ✅ | TokenHub 无此参数（界面禁用） |
| 口语顺滑 | `smooth` | `disfluency_removal_enabled`（**流式不支持**） | `enable_ddc` ✅ | TokenHub 无此参数（界面禁用） |
| 识别语言 | `language` | **完全没传**（选了也没用） | `language` + 强制整句端点 ✅ | 模型自动识别中英及方言，无参数（界面固定「自动」禁用） |
| 个人词典 | `hotwords` | `vocabulary` + `context` ✅ | `context.hotwords` ✅ | TokenHub 无热词参数（界面注明不生效） |
| 高精度模式（豆包专属） | `doubao.high_accuracy` | — | 切 `bigmodel_nostream` + `StreamMode=1` ✅ | — |
| 录音悬浮条 / 锁定 / 大小 / 位置（v1.6.0 起） | `show_recording_pill` / `overlay_locked` / `overlay_size` / `overlay_pos` | 纯客户端行为（与模型无关） | 同左 | 同左 |
| 提示音开关 / 音量 0~200%（v1.6.1 起） | `sound_enabled` / `sound_volume` | 纯客户端行为（`sound.rs`，与模型无关） | 同左 | 同左 |
| 使用统计 / 识别历史（v1.6.2 起） | 无配置字段（独立 `stats.json` / `history.json`） | 纯客户端行为（`stats.rs` / `history.rs`，与模型无关） | 同左 | 同左 |
| 麦克风 / 主题 / 快捷键 / 开机自启 | 其余字段 | 与模型无关 | — | — |

**写死在代码里、界面没有的**（本次要评估是否放出来）：
豆包 `enable_itn=true`、`end_window_size=800`、`result_type=full`、`show_utterances=true`；
腾讯 v1.5.0 实时接口曾有 `convert_num_mode=1`、`filter_dirty=0`、`needvad=1`，**v1.5.2 起 TokenHub 同步接口只需 `model` / `source_type` / `data_len` / `data` / `voice_encode_format`**。

---

## 三、官方能力核对（能不能开关，官方说了算）

### 3.1 千问 `qwen-audio-3.1-asr-flash-streaming`

官方参考文档：客户端事件（2026-12-10 更新）与 Python SDK 参数表。

| 官方参数 | 作用（人话） | 默认 | 范围/限制 | 能不能做开关 |
|---|---|---|---|---|
| `format` / `sample_rate` | 音频格式与采样率 | — | 必填 | 不是开关 |
| `keep_dialect` | **保留方言说法**；关=方言转成普通话 | `false` | 仅 3.1 流式/短语音 | ✅ 能做 |
| `vad_model` | 断句用的 VAD 模型：近场/远场 | `far_field_meeting_16k` | 仅 3.1 | ✅ 已有（写死近场，别人不用调）|
| `max_sentence_silence` | **停顿多久算一句话说完**（毫秒） | `800` | 200~6000 | ✅ 能做 |
| `multi_threshold_mode_enabled` | 防断句切得太长 | `false` | — | ⏸ 进阶，先不做 |
| `speech_noise_threshold` | 人声/噪音判定灵敏度 | 不传 | -1.0~1.0 | ⏸ 进阶，先不做 |
| `vocabulary` | 即时热词（词 → 权重） | — | 权重 1~5，或 50=超级热词（≤50 个） | 已有（权重写死 4）|
| `vocabulary_id` | 预编译热词表 ID | — | 需要在控制台/接口预建 | ⏸ 进阶 |
| `language_hints` | **语种提示**（最多 4 个） | 不传=自动识别 | 部分语种不返回中间结果 | ⏸ 有坑，见下 |
| `heartbeat` | 静音时保活连接 | `false` | — | 已有（写死 true）|
| `special_word_filter` | **敏感词**：替换成等长 `*` 或删除 | 不传=不过滤 | 最多 32 个词；值是 JSON 字符串 | ✅ 能做 |
| `input.context` | 上下文增强（前几轮对话/术语） | — | 每类最多 5 条、每轮 ≤400 字 | 已有（只放热词）|
| `continue-task` | 说话途中更新上下文 | — | 仅 3.1 流式 | ⏸ 不需要（输入法没有"多轮对话"）|
| （不存在）自动标点开关 | — | **固定开启** | Python SDK 原话：`punctuation_prediction_enabled` = True，"不支持修改" | ❌ 做不了 |
| （不存在）润色/去语气词 | — | — | 只在 `qwen-audio-3.1-asr-flash-message` 文档里有 `disfluency_removal_enabled` | ❌ 流式做不了 |
| （不存在）中间结果开关 | — | 流式天生就返回中间结果 | 官方指南：流式模型"返回中间结果和最终结果" | ❌ 不需要 |

**两个坑要记住：**

- **`semantic_punctuation_enabled` 不是标点开关。** 官方文档里它是 **Paraformer** 的"语义断句 vs VAD 断句"开关：
  开 = 关 VAD、用语义断句（更准、首字更慢）；关 = 用 VAD 断句（更快）。和"加不加逗号句号"没关系。
- **`language_hints` 有副作用**：官方说明部分语种（法语、德语等）**不返回中间结果**。
  我们的软件默认开「实时输入」（边说话边打字），一选这些语言，实时预览就没了。所以这一项先不做，或在界面上写清代价。

### 3.2 豆包 `volc.seedasr.sauc.duration`（大模型流式识别 2.0）

官方参考文档：实时语音识别（2.0）接口参数。

| 官方参数 | 作用（人话） | 默认 | 范围/限制 | 能不能做开关 |
|---|---|---|---|---|
| `enable_punc` | **自动加标点** | `true` | — | ✅ 已有 |
| `enable_ddc` | **语义顺滑**（删停顿词、语气词、重复词） | `false` | — | ✅ 已有 |
| `enable_itn` | **数字/日期/金额转书面格式**（"一九七零年"→"1970年"） | `true` | — | ✅ 能做（现在写死 true）|
| `enable_nonstream` | 二遍识别（一句说完再重认一遍，更准） | `false` | 仅双向流式优化版 | ✅ 已有（"高精度模式"间接控制）|
| `end_window_size` | **静音判停阈值**（毫秒） | `800` | 300~5000（推荐 800~1000） | ✅ 能做（现在写死 800）|
| `output_zh_variant` | **输出繁体** | 不传=简体 | `traditional` / `tw` / `hk` | ✅ 能做 |
| `enable_accelerate_text` + `accelerate_score` | **首字加速**（代价：首字准确率可能降） | `false` / 0 | score 0~20 | ✅ 能做 |
| `sensitive_words_filter` | **敏感词**：系统词库 / 替换为空 / 替换为 `*` | 不传=不过滤 | 值是 JSON 字符串 | ✅ 能做 |
| `show_utterances` | 输出分句信息（我们的定稿逻辑依赖它） | `false` | — | ⚠️ 必须保持 true |
| `result_type` | `full`=全量返回；`single`=只返回增量 | `full` | — | ⚠️ 必须保持 full（见风险）|
| `language` | 指定语种 | 不传=自动 | **仅整句端点（nostream）生效** | ✅ 已有（选语言自动切端点）|
| `enable_auto_lang` | 语种自动识别（25 种） | `false` | 仅整句端点 | ⏸ 进阶 |
| `corpus.context` | 热词 + 对话上下文 | — | 热词+上下文合计 ≤100 tokens | 已有（只放热词）|
| `corpus.boosting_table_id` / `correct_table_*` | 控制台热词表 / 替换词表 | — | 需在控制台建表 | ⏸ 进阶 |
| `show_speech_rate` / `show_volume` | 语速 / 音量 | `false` | — | ❌ 输入法用不上 |
| `enable_lid` | 语种检测标签 | `false` | — | ❌ 用不上 |
| `enable_emotion_detection` / `enable_gender_detection` / `enable_age_detection` | 情绪 / 性别 / 年龄 | `false` | 会顺带开启 VAD 分句 | ❌ 用不上 |
| `enable_speaker_info` + `ssd_version` | 说话人分离 | `false` | 需配 `show_utterances` | ❌ 用不上（一个人说话）|
| `enable_poi_fc` / `enable_music_fc` | 地图/音乐领域词辅助 | `false` | 需开 `enable_nonstream` | ❌ 用不上 |
| `vad_segment_duration` / `force_to_speech_time` | 语义分句静音上限 / 起始强制有声 | 3000 / 0 | 配 `end_window_size` 后前者失效 | ⏸ 进阶 |

### 3.3 腾讯实时语音识别（WebSocket，v1.5.0 历史对照；v1.5.2 已改为 TokenHub 同步接口，见 §十二）

> 下表记录的是 v1.5.0 时旧腾讯实时接口的核对结果，**不再代表当前实现**；
> 1.5.2 起腾讯改用 TokenHub Hy ASR 3.0 同步接口，官方参数表没有 `filter_modal` / `convert_num_mode` /
> `filter_punc` / `hotword_id` 等参数，相关开关已在界面禁用。

| 官方参数 | 作用 | 默认 | 范围 | 现状 |
|---|---|---|---|---|
| `filter_modal` | **语气词过滤** | 0 | 0 不过滤 / 1 部分过滤 / **2 严格过滤** | 只用了 0/1，漏了 2 档 |
| `convert_num_mode` | **数字智能转换** | 1 | 0 不转 / 1 智能 / 3 数学相关 | 写死 1 |
| `filter_dirty` | 脏词过滤 | 0 | 0 / 1 过滤 / 2 替换为 `*` | 写死 0 |
| `needvad` | 人声检测切分 | 0 | 0/1 | 写死 1 |
| `hotword_id` | 控制台热词表 | 自动生效默认词表 | — | 未接（界面已说明需控制台预建）|
| `noise_threshold` | 噪音阈值 | 0 | -2~2（**慎用**） | 未接 |
| `filter_punc` | **过滤句末的句号**（不是整体关标点） | 0 | 0 不过滤 / 1 过滤；限中文普通话引擎 | 未接（界面现在写"暂不支持"，不够准确）|
| `vad_silence_time` | 断句静音阈值 | 1000 | 500~2000ms，需配合 `needvad=1`；**仅部分引擎**支持 | 未接（默认引擎 `Hy-ASR-3.0-preview` 是否支持需实测）|

> **注意**：腾讯官方给 `filter_modal` / `convert_num_mode` / `filter_punc` / `filter_dirty` 都标了"目前支持中文普通话引擎"。
> 我们软件默认引擎是 `Hy-ASR-3.0-preview`（大模型引擎），这些参数在它上面**是否真的生效还没验证过**。
> 所以这三项在界面上必须写清"限中文普通话引擎"，不能承诺所有人都有用。

### 3.4 三家能力矩阵（v1.5.0 历史表；腾讯列自 v1.5.2 起按 TokenHub 同步接口为准，见 §十二）

| 功能 | 千问 3.1 流式 | 豆包 2.0 | 腾讯 V2 |
|---|---|---|---|
| 自动标点 | ❌ 固定开，不可关 | ✅ 可关 | △ 只能关"句末句号"（限普通话引擎）|
| 口语顺滑 / 去语气词 | ❌ 流式无（仅短语音版） | ✅ 可关 | ✅ 三档（限普通话引擎）|
| 数字书面化（ITN） | ❌ 无参数 | ✅ 可关 | ✅ 三档（0/1/3，限普通话引擎）|
| 停顿断句时长 | ✅ 200~6000ms | ✅ 300~5000ms | △ `vad_silence_time` 500~2000ms，仅部分引擎 |
| 保留方言说法 | ✅ | ❌ | ❌ |
| 繁体输出 | ❌ | ✅ 4 种 | ❌ |
| 首字加速 | ❌ | ✅ 0~20 | ❌ |
| 敏感词替换 | ✅ ≤32 个，换 `*` 或删 | ✅ 系统库 / 空 / `*` | ❌ 只有脏词 |
| 热词 | ✅ 即时词表 + 上下文 | ✅ 直传 + 控制台词表 | ✅ 控制台词表 ID |
| 上下文增强 | ✅ 5 条 / 400 字 | ✅ dialog_ctx | ❌ |

---

## 四、现状与官方的差距（本次要修的问题）

| # | 问题 | 位置 | 影响 | 建议 |
|---|---|---|---|---|
| 1 | 千问「自动添加标点」拨了没用：标点固定开，且所发参数 `semantic_punctuation_enabled` 实为 Paraformer 语义断句开关 | [qwen.rs#L37-L39](file:///d:/AI/Github/BBVoxi/BBVoxi/src/asr/qwen.rs#L37-L39) | 用户以为关了标点，实际照旧；还可能把断句方式改了 | 停发该参数；界面禁用并写明"官方固定开启" |
| 2 | 千问「口语顺滑」对流式模型无效（官方仅短语音版有该参数） | [qwen.rs#L40-L41](file:///d:/AI/Github/BBVoxi/BBVoxi/src/asr/qwen.rs#L40-L41) | 假开关；用户得不到"去语气词"效果 | 先保留参数待实测，界面改"官方未提供"，实测后再定去留 |
| 3 | 千问 `intermediate_result_enabled` 在 3.1 流式文档中不存在 | [qwen.rs#L42-L43](file:///d:/AI/Github/BBVoxi/BBVoxi/src/asr/qwen.rs#L42-L43) | 无效参数，增加排障干扰 | 停发（流式天生返回中间结果）|
| 4 | 千问「识别语言」选了不生效（从未传 `language_hints`） | [qwen.rs#L26-L69](file:///d:/AI/Github/BBVoxi/BBVoxi/src/asr/qwen.rs#L26-L69) | 界面上一个能选、实际无效的项 | 二期再评估（有"不出中间结果"的坑）|
| 5 | 豆包 `enable_itn` 写死 true、`end_window_size` 写死 800 | [doubao.rs#L109-L116](file:///d:/AI/Github/BBVoxi/BBVoxi/src/asr/doubao.rs#L109-L116) | 用户无法关数字转换、无法调断句快慢 | 放成开关（默认值不变）|
| 6 | 豆包繁体输出、首字加速、敏感词、控制台热词表都没接 | [doubao.rs#L103-L137](file:///d:/AI/Github/BBVoxi/BBVoxi/src/asr/doubao.rs#L103-L137) | 少了一批官方真实能力 | 前三个放成开关；热词表列进阶 |
| 7 | 腾讯语气词只用到 2 档里的 1 档（漏了"严格过滤"）；数字转换写死；`filter_punc` 完全没用 | [tencent.rs#L180-L185](file:///d:/AI/Github/BBVoxi/BBVoxi/src/asr/tencent.rs#L180-L185) | 少一个档位、少一个"去掉句末句号"的开关 | 补三档 + 数字开关 + 句末句号开关（说明写清限普通话引擎）|
| 8 | 千问模型说明文案还写着"默认 3.0" | [ui.rs#L1956-L1957](file:///d:/AI/Github/BBVoxi/BBVoxi/src/ui.rs#L1956-L1957) | 与代码默认值（3.1）矛盾 | 顺手改 |

---

## 五、方案设计：新增「模型功能开关」模块

### 5.1 四条设计原则（先定规矩，避免越做越乱）

1. **只做官方文档写明的参数。** 文档没有的，一律不做开关；做完还要在界面上写清"官方固定/不支持"，绝不装样子。
2. **默认值 = 现在的行为。** 老用户升级后，一句话的识别结果不许有任何变化；也因此**不需要加配置版本号**。
3. **按服务商显示，不搞大一统。** 某家不支持的行，要么不显示（服务商专属项，照现有"豆包高精度"的做法），要么禁用并写明原因（三家共有的项）。
4. **扁平字段，不做抽象层。** 沿用现有 `Options` 平铺风格，一个开关一个字段；不引入 trait、不说"以后好扩展"。

### 5.2 数据结构改动（`src/config.rs`）

在 `Options`（141~193 行）里**新增 8 个字段**，`Default`（167 行起）里填"等于现状"的值：

```rust
/// 豆包「繁体输出」对应官方的 output_zh_variant
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ZhVariant {
    #[default]
    #[serde(rename = "simplified")]
    Simplified,
    #[serde(rename = "traditional")]
    Traditional,
    #[serde(rename = "tw")]
    Taiwan,
    #[serde(rename = "hk")]
    HongKong,
}

pub struct Options {
    // …现有字段（实时输入/剪贴板/标点/顺滑/热词/语言/麦克风等）一个都不动…

    /// 数字/日期转书面格式（ITN）。
    /// 豆包：enable_itn；腾讯：convert_num_mode；千问官方无此开关（界面禁用）。
    /// 默认 true = 与现在写死的值一致。
    pub itn: bool,
    /// 停顿多久判一句结束（毫秒）。0 = 用官方默认（豆包/千问都是 800ms）。
    /// 千问：max_sentence_silence [200,6000]；豆包：end_window_size [300,5000]。
    /// 界面只给 500 / 800 / 1000 / 1500 四档，天然落在两家范围内，代码里不用再校验。
    pub sentence_silence_ms: u32,
    /// 保留方言说法。千问 keep_dialect；默认 false = 转成普通话（与现在一致）。
    pub keep_dialect: bool,
    /// 繁体输出。仅豆包；默认简体（= 现在不传该参数）。
    pub zh_variant: ZhVariant,
    /// 敏感词（一行一个），命中后替换成等长星号。
    /// 千问 special_word_filter / 豆包 sensitive_words_filter；默认空 = 不传。
    pub sensitive_words: String,
    /// 首字加速。仅豆包（enable_accelerate_text + accelerate_score）。
    pub first_word_accel: bool,
    /// 腾讯语气词过滤档位：0 不过滤 / 1 部分过滤 / 2 严格过滤。
    /// 只有 smooth = true 时才用得上（smooth=false 一律发 0）。
    pub tencent_modal_level: u8,
    /// 腾讯「去掉句末句号」（官方 filter_punc=1）。
    /// 官方标注仅中文普通话引擎支持；默认 false = 不过滤（与现在一致）。
    pub tencent_filter_period: bool,
}
```

**为什么不用加 `version` 迁移**：
`Config` 与 `Options` 都带 `#[serde(default)]`，老配置文件里没有这些键 → 落到 `Default` 值；
而每个默认值都精确等于现在代码里写死的值。
（现有 `CURRENT_VERSION = 3` 保持不动，更不用动 `migrate`。）

### 5.3 能力判定：只给三家共有的 3 行用

新增一个小函数（放在 `config.rs` 的 `impl Config` 里），只回答"这一行对当前服务商能不能拨"：

```rust
/// 三家共有的开关里，哪些是"拨了也没用"的（返回原因）；None = 可以拨。
pub fn disabled_reason(&self, f: CommonFeature) -> Option<&'static str> {
    match (self.provider, f) {
        (Provider::Qwen, CommonFeature::Punctuation) =>
            Some("千问流式模型固定添加标点，官方未提供关闭参数"),
        (Provider::Tencent, CommonFeature::Punctuation) =>
            Some("腾讯只能设置「过滤句末句号」（限中文普通话引擎），无法整体关闭标点"),
        (Provider::Qwen, CommonFeature::Smooth) =>
            Some("千问流式模型未提供润色参数（仅短语音版支持），此开关对它不生效"),
        (Provider::Qwen, CommonFeature::Itn) =>
            Some("千问模型自带数字书面化，官方未提供开关"),
        _ => None,
    }
}
```

`CommonFeature` 只需三个值：`Punctuation` / `Smooth` / `Itn`。
服务商专属的项（保留方言、繁体、首字加速、敏感词、断句时长、腾讯语气词档位、腾讯句末句号）**不放进矩阵**，按现有"豆包高精度"的做法——哪家支持就在哪家显示。

### 5.4 界面改动（`src/ui.rs` 的 `options_page`，840~912 行）

**实际布局（v1.5.0 实施时按布局测试调整过；v1.5.2 起腾讯已换 TokenHub 同步接口，腾讯专属行已移除，见 §十二）：**

```
「识别选项」页（保持原高度，不塞新行）
    自动添加标点    [开关]   ← 千问/腾讯禁用并写原因；豆包可拨
    口语顺滑        [开关]   ← 千问禁用；豆包/腾讯可拨
    识别语言        [下拉]
    （豆包的高精度模式也已移到「高级」页）

「高级」页（新增第 4 个页签，按服务商显示）
    数字转书面格式  [开关]                                          ← 千问禁用；豆包/腾讯可拨
    停顿断句        [下拉：官方默认 / 500 / 800 / 1000 / 1500 毫秒]   ← 千问、豆包
                    （v1.6.0 起新增 2000 毫秒（长停顿）/ 2500 毫秒（超长停顿），见 §十三）
    保留方言说法    [开关]                                          ← 仅千问
    输出繁体        [下拉：简体 / 繁体（大陆）/ 台湾正体 / 香港繁体]  ← 仅豆包
    高精度模式      [开关]                                          ← 仅豆包（从识别选项页移来）
    首字加速        [开关]                                          ← 仅豆包
    敏感词替换      [输入框，一行一个词]                             ← 千问、豆包
    语气词过滤力度  [分段：部分过滤 / 严格过滤]                      ← 仅腾讯，且顺滑开着时
    去掉句末句号    [开关]                                          ← 仅腾讯（限中文普通话引擎）
```

> **实施偏差说明**：原方案是在「识别选项」页加一个折叠组。实测该页再加内容会到 744px，
> 超过项目布局测试卡死的一屏 600px 预算（`ui::layout::content_is_compact`），
> 会把最常用的开关挤到要滚动的第二屏。所以改成**新增第 4 个页签「高级」**：
> 识别选项页高度不变，模型专属开关单独一页；`advanced_page_fits_for_every_provider`
> 这条测试会按三家分别量高度和宽度。

- 全部复用现有控件：`setting_row`（开关，自带"禁用时说明换成原因"的能力）、`segmented`（分段选择）、`labeled_row` + `ComboBox`（下拉）、`sep`（分隔线）。
- 新开关全部走 `self.edit`，保存/未保存检测（`has_unsaved_changes` 比整份 `Config`）**自动生效**，不用额外代码。

**每个开关的"为什么 / 有什么好处 / 有什么风险"：**

| 开关 | ① 为什么加 | ② 好处 | ③ 风险 / 代价 |
|---|---|---|---|
| 数字转书面格式 | 豆包/腾讯本来就有这能力，我们写死了开 | 想保留"一九七零年"这种原话的用户能关 | 关掉后长数字更难读；千问无此参数，必须禁用而不是装样子 |
| 停顿断句时长 | 说话爱停顿的人会被切成碎句；说长句的人又嫌出字慢 | 一句说完的等待时间可调，实时输入更跟手 | 调太短会把一句话切两半（后半句被当成新句）；只给安全档位 |
| 保留方言说法 | 千问 3.1 官方支持，粤语/四川话用户常需要原文 | 方言用户拿到原话而不是"翻译腔" | 只对千问有效；其他两家不显示该行 |
| 输出繁体 | 豆包官方 4 种输出，繁体用户刚需 | 少一道自己转换的工序 | 简体用户不受影响（默认不传）；只在豆包显示 |
| 首字加速 | 豆包官方有，代价是准确率 | 首字更快上屏，实时输入更爽 | 可能首字识别错；默认关，说明里写明代价 |
| 敏感词替换 | 两家都支持，输入法用户会念到密码/人名 | 结果里自动打码，避免误粘贴泄露 | 千问最多 32 个词；词太长/太多会被服务端截断；默认空 |
| 语气词过滤力度 | 腾讯官方比我们多一档"严格过滤" | 口播稿/会议记录可以更干净 | 严格过滤可能把正常词也删了；默认保持"部分过滤" |
| 去掉句末句号 | 腾讯官方有 `filter_punc`，我们完全没用 | 每句末尾不再拖一个句号，适合要拼成一整段的场景 | 只去句末句号、不是关掉所有标点；官方标注限中文普通话引擎，其他引擎可能不生效 |

### 5.5 三家请求映射（代码怎么改）

**千问**（`asr/qwen.rs` 的 `start_messages`）：

```rust
// 只留官方 3.1 流式文档写明的参数（P0/P1 改完后的目标形态）
let mut params = json!({
    "format": "pcm",
    "sample_rate": 16_000,
    "vad_model": "near_meeting_16k",
    "heartbeat": true,
});
if self.options.sentence_silence_ms > 0 {
    params["max_sentence_silence"] = json!(self.options.sentence_silence_ms);
}
// keep_dialect 只有 3.1 流式支持：模型名不含 3.1 时不传，避免给老模型塞不认识的参数
if self.options.keep_dialect && self.model.contains("3.1") {
    params["keep_dialect"] = json!(true);          // false 是默认值，不传更干净
}
let words = crate::asr::hotword_list(&self.options.sensitive_words);
if !words.is_empty() {
    // 官方格式：值是 JSON 字符串，key 叫 word_list
    params["special_word_filter"] = json!(json!({
        "filter_with_signed": { "word_list": words },
        "system_reserved_filter": false
    }).to_string());
}
// 删除：semantic_punctuation_enabled / intermediate_result_enabled（官方流式文档里没有）
// disfluency_removal_enabled 先保留，等 P0 的真实探测用例跑完再决定去留（见下）
```

> 关于「口语顺滑」：**第一步先不动它**（保留 `disfluency_removal_enabled`），只把界面上千问那一行改成禁用并写"官方流式未提供"，
> 同时加一条 `#[ignore]` 的真实探测用例（见 7.2）对比开/关的输出。实测确认无效后再删参数——这样不会把可能存在的效果误删。

**豆包**（`asr/doubao.rs` 的 `start_messages`）：

```rust
"enable_itn": self.options.itn,                    // 原来是写死的 true
"enable_punc": self.options.auto_punctuation,      // 不变
"enable_ddc": self.options.smooth,                 // 不变
"end_window_size": if self.options.sentence_silence_ms > 0 {
    self.options.sentence_silence_ms                // 用户选的档位
} else {
    800                                             // 官方默认，保持现状
},
// 以下是新增，条件满足才写进 request
if self.options.zh_variant != ZhVariant::Simplified { request["output_zh_variant"] = …; }
if self.options.first_word_accel {
    request["enable_accelerate_text"] = json!(true);
    request["accelerate_score"] = json!(10);        // 官方 0~20，取中间值
}
if !sensitive.is_empty() {
    // 官方格式：值是 JSON 字符串，列表是纯字符串数组
    request["sensitive_words_filter"] = json!(json!({
        "system_reserved_filter": false,
        "filter_with_signed": sensitive
    }).to_string());
}
```

**腾讯**（`asr/tencent.rs` 的 `signed_url_at`）：

```rust
let level = if smooth { cfg_level.min(2) } else { 0 };
params.insert("filter_modal", level.to_string());          // 0/1/2
params.insert("convert_num_mode", if itn { "1" } else { "0" }.into());
// 官方原话：是否过滤句末的句号（0 不过滤 / 1 过滤），目前支持中文普通话引擎
params.insert("filter_punc", if filter_period { "1" } else { "0" }.into());
```

URL 里会多出 `filter_punc`，签名原文跟着变；现有"参数必须字典序"的测试会兜住。

### 5.6 参数边界（在代码里卡死，不靠用户自觉）

| 参数 | 限制 | 做法 |
|---|---|---|
| `sentence_silence_ms` | 千问 200~6000；豆包 300~5000 | 界面只给 500/800/1000/1500，天然合法 |
| `keep_dialect` | 仅 3.1 流式 | 仅千问且仅当模型名含 `3.1` 时传；老模型不传（不猜服务端行为） |
| `zh_variant` | 4 个枚举值 | 用枚举，序列化字符串，配置文件可读 |
| `sensitive_words` | 千问 ≤32 个 | 界面上限 32 个：超过时保留前 32 个并提示 |
| 热词 | 豆包"热词+上下文 ≤100 tokens" | 保持现状，不在本次改 |
| `tencent_modal_level` | 0/1/2 | `min(2)` 兜底，防止手改配置文件写 9 |
| `filter_punc` | 0/1，仅中文普通话引擎 | 做成开关；说明里写明引擎限制，不承诺对所有引擎生效 |

### 5.7 兼容性与不改的东西（防止手滑改坏）

- **不改**：`StreamMode`（豆包 2.0 要求 1/2）、`show_utterances=true`、`result_type=full`。
  后两个是 `doubao.rs` 里"整段快照 + 同号替换"逻辑的地基，一改就回到"多打一份字/后半段丢失"的老 bug。
- **不改**：`options.language` 对豆包的"选语言强制整句端点"联动（`request_spec` 535 行与 `Doubao::new` 89 行两处判定必须继续一致）。
- **不改**：`CURRENT_VERSION` 与 `migrate`（本次默认值全部等于现状，不需要迁移）。
- **不改**：三家 `parse` 的幂等逻辑。

---

## 六、实施步骤（分 3 批，先小后大）

### 第 1 批（P0）：修假开关，不动配置结构

| 步骤 | 文件 | 具体动作 | 验收 |
|---|---|---|---|
| 1.1 | `asr/qwen.rs` | 删除 `intermediate_result_enabled`；保留其他两个待实测 | `cargo test` 通过；`start_json` 断言该字段为空 |
| 1.2 | `ui.rs` | 「自动添加标点」对千问也禁用，说明写"千问流式模型固定添加标点，官方未提供关闭参数" | 千问下开关灰掉且原因可见 |
| 1.3 | `ui.rs` | 「口语顺滑」对千问禁用，说明写"千问流式模型未提供润色参数（仅短语音版支持）" | 同上 |
| 1.4 | `ui.rs` | 顺手修正 `TIP_MODEL_QWEN` 里"默认 3.0"的旧文案 | 文案与 `QWEN_MODEL` 一致 |
| 1.5 | `qwen.rs` 测试 | 把 `punctuation_toggle_reaches_request` 改成"断言不再发送语义断句参数"；新增 `intermediate_result_not_sent` | 测试与代码行为一致 |

> 这一批**不碰配置文件格式**，升级零风险，当天可发版。

### 第 2 批（P1）：新增 8 个开关（含腾讯档位）

| 步骤 | 文件 | 具体动作 | 依赖 |
|---|---|---|---|
| 2.1 | `config.rs` | 加 `ZhVariant` + `Options` 8 个字段 + `Default` | 无 |
| 2.2 | `config.rs` | 加 `CommonFeature` + `disabled_reason` | 2.1 |
| 2.3 | `asr/qwen.rs` | `max_sentence_silence` / `keep_dialect` / `special_word_filter` | 2.1 |
| 2.4 | `asr/doubao.rs` | `enable_itn` / `end_window_size` / `output_zh_variant` / `enable_accelerate_text` / `sensitive_words_filter` | 2.1 |
| 2.5 | `asr/tencent.rs` | `filter_modal` 三档 + `convert_num_mode` + `filter_punc` | 2.1 |
| 2.6 | `ui.rs` | 常驻行改用 `disabled_reason`；新增「高级」页签与 8 个模型开关（数字转换在页首，其余按服务商显示）| 2.1~2.2 |
| 2.7 | 测试 | 见第七章表格 | 2.3~2.6 |

### 第 3 批（P2，可选，先不做）：进阶能力

`multi_threshold_mode_enabled`、`speech_noise_threshold`、`language_hints`（有副作用）、
千问预编译热词表、豆包控制台热词表/替换词表、豆包对话上下文、腾讯热词表 ID、热词权重可调。
**建议等 P1 用一阵子、确认没人用得上再动**——按项目"禁止过度工程化"的规矩，先都不做。

---

## 七、测试与验证

### 7.1 单元测试清单（沿用各家现成的测试风格）

| 用例 | 文件 | 断言什么 |
|---|---|---|
| `legacy_qwen_params_are_gone` | `asr/qwen.rs` | 启动帧里没有 `semantic_punctuation_enabled` / `intermediate_result_enabled` |
| `silence_option_reaches_max_sentence_silence` | `asr/qwen.rs` | 选 1000 → 帧里是 1000；选"官方默认" → 字段不存在 |
| `keep_dialect_only_when_enabled` | `asr/qwen.rs` | 开 → `keep_dialect: true`；关 → 字段不存在 |
| `sensitive_words_reach_special_word_filter` | `asr/qwen.rs` | 值是**字符串**，解析回来 `filter_with_signed.word_list` 恰好是那几个词；空行被去掉 |
| `itn_toggle_reaches_enable_itn` | `asr/doubao.rs` | 开/关分别对应 true/false |
| `end_window_size_uses_option_or_default` | `asr/doubao.rs` | 选 1500 → 1500；未选 → 800 |
| `zh_variant_only_sent_when_not_simplified` | `asr/doubao.rs` | 简体 → 字段不存在；香港 → `"hk"` |
| `first_word_accel_sets_flag_and_score` | `asr/doubao.rs` | 两个字段一起出现，score=10 |
| `sensitive_words_filter_is_json_string` | `asr/doubao.rs` | 是字符串且 `filter_with_signed` 是字符串数组 |
| `modal_level_and_num_mode_reach_url` | `asr/tencent.rs` | `filter_modal=2`、`convert_num_mode=0`、`filter_punc=1` 出现在签名 URL 里 |
| `new_option_fields_default_for_old_configs` | `config.rs` | 老 JSON（没有新字段）读进来，8 个值都等于"现状默认" |
| `feature_flags_survive_save_and_reload` | `config.rs` | 存盘再读回完全一致 |
| `disabled_reason_covers_fake_switches` | `config.rs` | 千问标点/顺滑/ITN、腾讯标点都有原因；豆包三项都 None |
| `advanced_page_fits_for_every_provider` | `ui.rs`（布局） | 三家服务商的高级页都不超过一屏 600px、不撑宽窗口；千问的假开关原因必须可见 |
| `options_page_fits_for_every_provider` | `ui.rs`（布局） | 三家的识别选项页都不超过 600px（顺带抓到并修掉了豆包页原本 679px 的旧问题） |

> 现有测试里会"变红"的两条要一起改：`qwen.rs::punctuation_toggle_reaches_request` 与 `smooth_toggle_reaches_disfluency_removal`（后者在 P0 保留参数时仍能过，等实测决定删不删）。

### 7.2 真机验证（Windows PowerShell，复制即可）

```powershell
# 1) 全部单元测试（改动后必须全绿）
cd d:\AI\Github\BBVoxi\BBVoxi
cargo test

# 2) 编一份可执行文件
cargo build --release
```

豆包真机探测（现成的 `live_probe`，会打印服务端原始帧，用来确认新参数真的被接受）：

```powershell
$env:BBVOXI_DOUBAO_KEY = "你的火山Key"
cargo test live_probe -- --ignored --nocapture
$env:BBVOXI_DOUBAO_KEY = $null
```

千问真机探测（**P0 需要新增一条** `#[ignore]` 用例，照豆包 `live_probe_dump_frames` 的写法）：
分别用「带 3 个旧参数」和「不带」各发一次同样的音频，比对返回文本是否一致。
- 一致 → 说明旧参数确实是摆设，可以放心删；
- 不一致（比如语气词真的被删了）→ 说明 `disfluency_removal_enabled` 暗中生效，则恢复该参数、界面改成可用，并在文档里记一笔"官方未公开但实测有效"。

> 按项目规矩，这里只做命令行/日志级验证，不弹窗、不开界面。

### 7.3 验收标准

1. `cargo test` 全绿（实施前 239 条；实施后 **258 条通过 / 0 失败 / 0 告警**，另有 8 条标 `ignore` 的手动用例）。
2. 三家在设置页里，**每一行开关要么能拨且真的进了请求，要么灰掉并写着原因**——不允许第三状态。
3. 老配置文件直接启动，识别结果与改动前逐字一致（默认值等价）。
4. 保存开关后不重启，下一次说话就按新设置生效（现有机制已保证）。

---

## 八、风险与回滚

| 风险 | 可能性 | 后果 | 应对 |
|---|---|---|---|
| 千问删参数后语气词不再被过滤 | 低（若真实生效则为中） | 用户觉得"变啰嗦了" | 先实测再删；删了发现不对，恢复一行即可 |
| 千问 3.1 模型名被用户改过（如 `fun-asr-realtime`）导致参数组合不匹配 | 低 | 服务端 45000001 类参数错误 | `keep_dialect` 等仅 3.1 参数按模型名判断后才发 |
| 豆包 `end_window_size` 超范围 | 极低（只给合法档位） | 请求被拒 | 档位写死；读取配置时 `clamp` 到 300~5000 |
| 敏感词超过 32 个 | 中 | 千问截断/报错 | 界面限制并提示 |
| 腾讯 `filter_modal=2` 过度删词 | 中 | 文本丢字 | 默认保持 1；说明里写清"可能删掉正常词" |
| 腾讯默认引擎 `Hy-ASR-3.0-preview` 可能不认语气词/数字/句号参数 | 中 | 开关看起来能拨、实际没效果 | 界面写清"限中文普通话引擎"；验收时用默认引擎实测一次，不生效就按"官方限制"如实标注 |
| 改 UI 后页面变长 | 低 | 需要多滚一下 | 折叠组默认收起；`ScrollArea` 已存在 |
| 改动波及豆包的"整段快照"逻辑 | 低 | 重复打字/丢句 | `result_type`、`show_utterances` 一律不动，并在测试里断言 |

**回滚方式**：每批改动独立可回滚（P0 不碰配置；P1 新增字段全部有默认值，删掉字段后老配置仍能读）。

---

## 九、明确不做的事（防止越做越大）

- ❌ 不做情绪/性别/年龄检测、语速/音量、说话人分离：输入法一个人说话，用不上。
- ❌ 不做 POI / 音乐领域词（`enable_poi_fc` / `enable_music_fc`）：要开二遍识别，收益小。
- ❌ 不做千问 `continue-task` 边说边改上下文：输入法没有"多轮对话"。
- ❌ 不做控制台热词表/替换词表管理：需要用户去控制台建表，属另一件事。
- ❌ 不做腾讯 `vad_silence_time`（断句静音时长）：官方标注仅部分引擎支持，我们的默认引擎是否生效还没实测，先不放进界面。
- ❌ 不做"按模型名自动适配参数"的大框架：只对 `keep_dialect` 做一次模型名判断，够了。
- ❌ 不新增服务商、不改协议解析、不动实时输入与剪贴板逻辑。

---

## 十、官方文档来源（核对依据）

**千问（阿里云百炼 / 千问 AI 平台）**
- [Qwen-Audio-ASR-Streaming 客户端事件（2026-12-10 更新，run-task 参数全表）](https://help.aliyun.com/zh/model-studio/qwen-audio-asr-streaming-client-events)
- [Qwen-Audio-ASR-Streaming Python SDK 参数表（含"标点不支持修改"）](https://help.aliyun.com/zh/model-studio/qwen-audio-asr-streaming-python-sdk)
- [Qwen-Audio-ASR-Message 客户端事件（`disfluency_removal_enabled` / `intermediate_result_enabled` 只在这里）](https://platform.qianwenai.com/docs/api-reference/speech-recognition/qwen-asr-message/client-events)
- [实时语音识别用户指南（文本润色/断句/敏感词/热词与上下文，含各模型差异）](https://docs.qwencloud.com/developer-guides/speech/asr-realtime)
- [Paraformer 实时语音识别 SDK（`semantic_punctuation_enabled` = 语义断句）](https://help.aliyun.com/zh/model-studio/paraformer-real-time-speech-recognition-python-sdk)

**豆包（火山引擎）**
- [实时语音识别 2.0 接口参数（seedasr / enable_itn / enable_punc / enable_ddc / end_window_size / output_zh_variant / 敏感词 / 热词与上下文等）](https://docs.volcengine.com/docs/6561/2630027?lang=zh)
- [大模型流式语音识别 API（协议与参数补充，含 `language` 仅整句端点生效）](https://docs.volcengine.com/docs/6561/1354869?lang=zh)

**腾讯云**
- [TokenHub Hy ASR 3.0 同步语音识别（v1.5.2 当前接口：`hy-asr-3.0`、Bearer API Key、`source_type` / `data_len` / `data` / `voice_encode_format`，2026-12-04 更新）](https://cloud.tencent.com/document/product/1823/141837)
- [TokenHub 语音模型调用概览](https://cloud.tencent.com/document/product/1823/138804)
- [TokenHub API 错误码说明（错误体 `error.message_zh` / `code` 解析依据）](https://cloud.tencent.com/document/product/1823/131595)
- （v1.5.0 历史接口）[实时语音识别（WebSocket）参数表（`filter_modal` 三档 / `convert_num_mode` / `filter_punc` / `vad_silence_time`，2026-12-15 更新）](https://cloud.tencent.com/document/product/1093/48982)
- （v1.5.0 历史接口）[实时语音识别 V2（WebSocket，声纹聚类版）参数表（`filter_modal` / `convert_num_mode` / `filter_dirty`）](https://cloud.tencent.com/document/api/1093/131127)

---

## 十一、v1.5.1 补充：千问双模型选择与参数差异（2026-12-17）

### 11.1 为什么加模型下拉

千问模型名又长又容易手打错；主人需要在两个官方 3.1 模型之间切换，同时保留填自定义模型名的能力。
实现方式（egui 没有现成的「可输入下拉框」）：

- `config.rs` 新增 `QWEN_MODELS: [(&str, &str); 2]`（模型名 → 下拉短名）与 `qwen_model_is_message(model)`；
- `ui.rs::qwen_model_row`：左边 `ComboBox` 选两个预设（`流式识别（推荐）` / `语音消息`），右边仍是原输入框可手填；
  下拉里手动填了非预设值时显示「自定义」，不冒充预设；输入框宽度按下拉**实际**渲染宽度扣减，避免把 580 宽窗口撑破；
- 默认模型不变，仍是 `qwen-audio-3.1-asr-flash-streaming`；老配置不需要迁移。

### 11.2 两个模型的官方参数差异（只改差异，不猜）

| 参数 | `...-streaming` | `...-message` | 本程序处理 |
|---|---|---|---|
| `intermediate_result_enabled` | 不在流式参数表（天生返回中间结果） | 支持，**默认 false** | 只对 message 模型发送 `true`，否则实时输入要等松手才出字 |
| `disfluency_removal_enabled`（口语顺滑） | 流式文档未提供 | 支持 | message 模型「口语顺滑」可用；流式模型界面灰掉并说明 |
| `special_word_filter`（敏感词） | 支持（≤32 个） | 参数表里没有 | 只对非 message 模型发送；message 模型下输入框灰掉并写明原因 |
| `keep_dialect` | 支持（仅 3.1） | 支持 | 仍按模型名含 `3.1` 判断后发送 |
| `vad_model` / `max_sentence_silence` / `vocabulary` / `input.context` / `heartbeat` | 支持 | 支持 | 两个模型共用现有逻辑 |

> 官方文档来源（2026-12-17 核对）：
> - [qwen-audio-3.1-asr-flash-message 模型信息](https://help.aliyun.com/zh/model-studio/qwen-audio-3-1-asr-flash-message)
> - [Qwen-Audio-ASR-Message 客户端事件](https://help.aliyun.com/zh/model-studio/qwen-asr-message-client-events)
> - [Qwen-Audio-ASR-Message WebSocket 接入](https://help.aliyun.com/zh/model-studio/qwen-asr-message-websocket-api)
> - [Qwen-Audio-ASR-Streaming 客户端事件](https://help.aliyun.com/zh/model-studio/qwen-audio-asr-streaming-client-events)

### 11.3 同版本一起修的非开关问题

- **快捷键状态机**：锁屏 / UAC / 切换桌面会漏掉修饰键松手事件，导致状态卡死后快捷键"按了没反应"。
  按键时若钩子状态匹配不上当前快捷键、而 `GetAsyncKeyState` 的实时状态能匹配上，则采用实时状态校准；
  被钩子吞掉的 Win 键保留原记账，不破坏「先 Win 后 Ctrl」；录音中长按自动重复不再覆盖 `held_vk`。
- **录音尾帧**：`Feed::push` 停止后仍先处理声卡送来的最后一包缓冲，再补发残留尾帧，不再整包丢弃。
- **配置保存顺序**：先校验快捷键并成功写盘，再切换全局钩子，避免写盘失败时钩子与配置文件不一致。
- **更新重启提示**：安装完成后点「立刻重启」因录音/未保存被拦下时，原因显示在弹窗内（以前被遮罩盖住看不见）。
- **启动容错**：配置里的快捷键非法时，回退默认值后同步改写配置里的显示值，界面与钩子一致。

---

## 十二、v1.5.2 补充：腾讯 TokenHub、个人词典与界面改版（2026-12-19，当前实现）

### 12.1 腾讯云切换为 TokenHub 同步接口

官方核对（2026-12-19）结论：原腾讯云实时 WebSocket v2 接口需要 AppID + SecretID + SecretKey 并在本地计算
HMAC-SHA1 签名；而 **腾讯云 TokenHub 大模型服务平台**的语音识别接口只要求 `Authorization: Bearer <API Key>`，
确实只填一个 API Key 即可调用。TokenHub 语音模型概览目前只有同步/异步接口，**没有实时流式识别接口**，
所以软件改为「录音时本地缓存 → 松手后同步识别」：

| 项 | 当前实现（v1.5.2） |
|---|---|
| 接口地址 | 默认 `POST https://tokenhub.tencentmaas.com/v1/tenlai/asrproxy/hy/sentence_recognition`；**可在「语音服务 → 接口地址」修改**（官方 WAND 同步地址：`https://tokenhub.tencentmaas.com/v1/wand/asrproxy/sync_transcribe`） |
| 鉴权 | `Authorization: Bearer <API Key>`（TokenHub 控制台创建） |
| 模型 | 默认 `hy-asr-3.0`；**可在「语音服务 → 模型」修改**（官方 WAND 同步接口可用 `hy-asr-3.0-preview` / `wand-asr-v1`） |
| 请求体 | 默认 Hy 地址：`model`、`source_type: 1`（post body）、`data_len`（未 Base64 的 WAV 字节数）、`voice_encode_format: "wav"`、`data`（Base64 的 WAV）；WAND 同步地址：`model`、`voice_encode_format: "wav"`、`data`（官方文档不要求 `source_type` / `data_len`，程序自动省略） |
| 音频格式 | 16kHz / 16bit / 单声道 PCM → 自带 44 字节头的 WAV（不依赖服务端默认采样率） |
| 分段策略 | 默认接口官方单请求上限 60 秒 / Base64 后 3MB；程序按 **≤55 秒**切段逐段请求并按字符边界拼接文本（英文/数字间补空格，中文直接拼） |
| 响应解析 | 成功 `output.text`（`output.status = completed` 或顶层 `status`）；失败按 TokenHub 错误体取 `error.message_zh` / `error.message` / `code`（空白 `message_zh` 自动回退 `message`） |
| 配置字段 | `TencentConfig { api_key, model, base_url }`；老配置缺 `model` / `base_url` 时由 `#[serde(default)]` 落到官方默认值，旧 `app_id` 等字段被忽略（老配置仍需重填 API Key） |
| 地址校验 | `credentials_ready` 与 `Tencent::new` 共用 `valid_endpoint`：要求 `http://` / `https://`、主机非空、无空白，写错会在开始录音前报错；千问 `base_url` 也做 `ws://` / `wss://` 校验 |
| 依赖清理 | 不再需要本地签名，删除 `hmac` / `sha1` / `percent-encoding` 三个直接依赖（21 → 18） |

腾讯下界面如实反映官方能力（不再有假开关）：

- 「实时输入」禁用（同步接口松手后一次性返回结果）；
- 「自动添加标点」「口语顺滑」「数字转书面格式」禁用并写明 TokenHub 无对应参数；
- 「识别语言」固定显示「自动」并禁用（模型自动识别中英及多种方言）；
- 个人词典仍可编辑但注明腾讯 TokenHub 不生效；
- 「高级」页腾讯下只保留灰色说明，不再显示语气词力度 / 去掉句末句号控件。

### 12.2 个人词典改为英文逗号分隔

- 解析函数 `hotword_list` 按英文逗号`,`切分，同时兼容旧配置里的换行与中文逗号 `，`，去首尾空格、去空项；
- 界面提示与占位文字改为「用英文逗号隔开，如：宝可梦,张三丰,BBVoxi」；
- 敏感词解析拆成独立的 `line_list`，仍保持一行一个，不随个人词典改变。

### 12.3 界面与按键布局（v1.5.2 改版）

- **配色**：冷雾蓝底 + 白卡片 + 靛蓝主色 + 青绿（取自应用图标）点缀；卡片圆角 14、淡投影；WCAG 对比度测试同步校验新配色并保持通过。
- **页头**：品牌名 20px，两行贴紧，右侧状态胶囊加浅色描边。
- **页签**：四个页签改为凹槽导航轨；选中项白卡片 + accent 字 + 底部靛蓝→青绿渐变短线；悬停显示页签说明。
- **设置行 / 开关 / 分段选择器**：补齐悬停与按下反馈（整行悬停淡 accent 底）；开关圆点加轻微投影；未选中分段按钮有悬停态。
- **快捷键**：拆成一颗颗键帽（`Ctrl` `+` `Win`）；超长组合退回整块截断键帽，完整内容悬停可见；录制中改为强调色提示块。
- **底部**：「最近识别」左侧加 3px 状态竖条（录音/出错红、提示琥珀、结果青绿、空灰）、标签列对齐；操作条改为左侧辅助操作、最右「版本号 + 保存」，主按钮悬停微调明度，次要按钮统一浅灰描边 + 状态反馈。
- **弹窗**：新增 `primary_button` / `secondary_button` 辅助函数，弹窗内按钮也使用统一调色板并具备悬停/按下反馈。
- **布局预算不变**：所有页签内容总高仍 ≤600px、卡片仍每页 1 张、520 最窄窗口不溢出；新增长快捷键行兜底测试。

### 12.4 同版本修复的 5 个真实缺陷

1. **快捷键自动重复漏键**（`hotkey.rs`）：按住触发键录着、先松修饰键结束录音后，触发键的自动重复 keydown 因 `mods_ok` 不再成立被放行，随后 keyup 又被 `held_vk` 吞掉 → 多打 `1111` 或修饰键卡住。修复：`held_vk == vk` 的自动重复继续吞。
2. **不保存未回滚共享配置**（`ui.rs`）：点过「测试识别」后关窗选「不保存」，`edit` 回滚了但会话线程持有的 `shared_cfg` 仍是未保存配置。修复：`discard_changes` 末尾调用 `sync_to_shared`。
3. **更新重启误报失败 + 隐藏窗口不收消息**（`ui.rs` / `main.rs`）：`RestartOk` 未清 `UpdateState::Restarting`，线程结束的 `Disconnected` 被判成更新失败；且 `poll_update` 只在 `ui()` 调用，窗口隐藏时老进程不退出。修复：`RestartOk` 收回 `Idle` 并丢弃接收端；`main::logic` 每帧也调用 `poll_update`。
4. **错误/提示藏住最近结果**（`ui.rs`）：`result_strip` 优先级使 `last_result` 被 error/notice 盖住，提示文案却让用户去「最近识别」看。修复：结果并入同一行、标签可选中、悬停显示全文。
5. **断链后收尾白卡**（`session.rs`）：`link_broken` 时仍调用 `close()`，发送/刷新各 5 秒超时最坏再卡 10 秒。修复：断链时跳过发关闭帧。

### 12.5 二轮全量审查再修的 6 个问题

1. **识别中状态与录音中分开**（`session.rs` / `ui.rs` / `main.rs`）：麦克风释放后等待结果（腾讯同步 HTTP 可能数秒）此前仍显示「录音中」；新增 `Snapshot.recognizing`，页面/托盘显示「识别中」，「测试识别」禁用、更新重启仍被拦截。
2. **托盘「退出」绕过未保存确认**（`main.rs` / `ui.rs`）：设置里有未保存改动时点托盘退出会静默丢失改动 → 改为亮出设置窗并在底部写明「先点保存再退出」。
3. **接口地址校验不完整**（`config.rs` / `asr/tencent.rs`）：`https://`、`https:// host` 等手滑输入此前显示「就绪」、录完整段才失败 → 新增 `valid_endpoint`，腾讯/千问在开始录音前拦截；`credentials_ready` 同步校验。
4. **麦克风枚举失败瞎报「不在线」**（`ui.rs`）：枚举失败时已选设备被显示成「不在线（已拔掉或停用）」→ 改为显示「（麦克风列表读取失败，无法确认）」并给正确悬停提示。
5. **多段识别结果粘连**（`asr/tencent.rs`）：超过 55 秒分段后各段 `trim` 直接拼接，英文/中英混说会出现 `helloworld` → 新增 `append_chunk_text`，英文/数字或英文标点边界补空格，中文直接拼。
6. **空白 `message_zh` 挡住真正错误原因**（`asr/tencent.rs`）：`{"message_zh":"","message":"Invalid API key"}` 会丢掉失败原因 → 每个候选先过滤空白再回退。

### 12.6 官方文档来源（2026-12-19 核对）

- [TokenHub Hy ASR 3.0 同步语音识别](https://cloud.tencent.com/document/product/1823/141837)
- [TokenHub Hy 同步语音识别（WAND 同步地址，`hy-asr-3.0-preview`）](https://cloud.tencent.com/document/product/1823/135791)
- [TokenHub WAND 同步语音识别（`wand-asr-v1`）](https://cloud.tencent.com/document/product/1823/135793)
- [TokenHub 语音模型调用概览](https://cloud.tencent.com/document/product/1823/138804)
- [TokenHub API 错误码说明](https://cloud.tencent.com/document/product/1823/131595)

### 12.7 测试与构建

- 单元测试 **273 通过 / 0 失败 / 8 ignored**；`cargo clippy --all-targets` 零警告。
- 发布产物：`dist\BBVoxi-1.5.2.exe`，8,833,536 字节，SHA-256 `E49C4DACABC5AC1795714A3A9ED06543416CF5FDC183CC5651017367BA07E321`。
- 详见 [RELEASE_v1.5.2.md](./RELEASE_v1.5.2.md)。

---

## 十三、v1.6.0 补充：停顿断句长档位（2026-12-19，当前实现）

### 13.1 问题与官方核对

主人反馈：千问 3.1 Flash 两个模型在说话中间停顿约 0.5~1 秒时，会自动在停顿处打标点，出现「你在。干嘛？」这类句中句号。

核对官方文档（2026-12-19）：

- **千问 3.1 标点无法关闭**：SDK 文档中 `punctuation_prediction_enabled` 说明为「True（默认）：是，不支持修改」。
  因此只能从「断句静音阈值」入手，减少停顿被 VAD 判成一句结束。
- **千问 `max_sentence_silence`**：默认 `800` 毫秒，范围 `[200, 6000]`；官方《实时语音识别用户指南》说明
  「较短的静音阈值适合需要快速响应的语音交互；较长的阈值可容纳句内停顿，但会增加等待时间」。
- **豆包 `end_window_size`**：默认 800 毫秒，范围 `[300, 5000]`；同样用于控制静音判停。
  另注意 `multi_threshold_mode_enabled` 的官方说明是「防止 VAD 断句切割过长」，不是用来减少切分，未启用。
- 结论：把可选档位从 `0/500/800/1000/1500` 扩展到 `0/500/800/1000/1500/2000/2500`，新增两个档位都落在千问与豆包官方安全范围内。

### 13.2 实现与行为

| 项 | 当前实现（v1.6.0） |
|---|---|
| 下拉档位 | `0`（官方默认 800ms，不传参数）、`500`（更快）、`800`、`1000`（更完整）、`1500`（最完整）、`2000`（长停顿）、`2500`（超长停顿） |
| 默认值 | 保持 `0`（官方 800ms），不因升级悄悄改掉主人原有设置 |
| 发送规则 | 选 0 不发送 `max_sentence_silence` / `end_window_size`；选其他档位按原值发送给千问/豆包；腾讯同步接口无此参数 |
| 界面提示 | 更新为「调短出字更快，但句子容易被切两半、停顿处多出句号；调长更完整（2000/2500 适合说话中间爱思考停顿），松开快捷键即结束，不必等满这个时间」 |
| 已知取舍 | 调长后连续说话时一句话需要更久才最终定稿（实时中间结果仍更新，松开立即结束）；若真停顿超过阈值才会切句；若模型自身在句中预测标点，官方无关闭参数 |
| 联动 | 设置值保存在既有 `Options.sentence_silence_ms`；配置版本仍为 3，无需迁移 |

### 13.3 官方文档来源（2026-12-19 核对）

- [Qwen-Audio-ASR-Streaming 客户端事件（`max_sentence_silence` 默认 800、范围 200~6000；`multi_threshold_mode_enabled` 防切分过长）](https://help.aliyun.com/zh/model-studio/qwen-audio-asr-streaming-client-events)
- [实时语音识别用户指南（调整断句：较长阈值可容纳句内停顿）](https://help.aliyun.com/zh/model-studio/real-time-speech-recognition-user-guide)
- [Qwen-Audio-ASR-Streaming Python SDK（`punctuation_prediction_enabled` 不支持修改）](https://help.aliyun.com/en/model-studio/qwen-audio-asr-streaming-python-sdk)
- [Qwen-Audio-ASR-Message 客户端事件（`max_sentence_silence` 等）](https://platform.qianwenai.com/docs/api-reference/speech-recognition/qwen-asr-message/client-events)
- [豆包 实时语音识别（`end_window_size` 默认 800、范围 300~5000）](https://docs.volcengine.com/docs/6561/2630027?lang=zh)

### 13.4 测试与构建（v1.6.0）

- 单元测试 **286 通过 / 0 失败 / 8 ignored**（新增 13 条涵盖悬浮条/音量/取消/Esc/配置与 UI 布局，其中停顿档位测试扩展覆盖 2000/2500）。
- `cargo clippy --all-targets -- -D warnings` 零警告；`cargo build --release` 成功（rustc 1.97.1）。
- 发布产物：`dist\BBVoxi-1.6.0.exe`，8,934,400 字节，SHA-256 `8C5B0B8C1D39E269C239679389B03CC301C30DD9CBBED030FCDF190C2972F30F`。
- 详见 [RELEASE_v1.6.0.md](./RELEASE_v1.6.0.md)。

---

## 十四、v1.6.2 补充：使用统计、识别历史、公共存储与头部/托盘重做（2026-12-20，当前实现）

### 14.1 模型相关结论：无任何 ASR 参数变化

- 三家服务商的请求参数、鉴权、端点与模型开关保持 1.6.1 现状；配置结构未改，配置版本仍为 `3`。
- 本版新增功能全部是客户端行为（统计、历史、界面、托盘、存储），与模型无关。

### 14.2 新增模块与职责

| 模块 | 职责 |
|---|---|
| `src/stats.rs` | `Stats`：`AtomicU64` 累加 `total_ms` / `count` / `chars`；`load_default()` 读 `%APPDATA%\BBVoxi\stats.json`，`record(duration, chars)` 饱和累加并原子写盘；文件缺失/损坏从 0 开始 |
| `src/history.rs` | `History`：`RwLock<Arc<Vec<Entry>>>` 保存最多 500 条记录（`at` / `ms` / `text`，最新在前）；`write_lock` 串行化记录/清空与写盘；`display_time` / `display_duration` 纯函数格式化 |
| `src/storage.rs` | `data_dir()` = `%APPDATA%\BBVoxi`；`temp_path()` = `{stem}.{pid}.tmp`；`atomic_write()` 写入 + `sync_all` + `rename`，失败清理临时文件；配置/统计/历史/日志共用 |

### 14.3 统计口径与界面

- **只统计正式使用**：`session::run_session` 在 `test == false`、未取消、无中途失败、最终文本非空且 `deliver_result` 交付后，记录：
  - `recorded = recording_start.elapsed()`（从「请说话」计时起点到松手/结束那一刻，不含等结果时间）；
  - `shared.stats().record(recorded, char_count)`，其中 `char_count = text.chars().count()`（标点算 1 个）；
  - `shared.history().record(history::now_local_timestamp(), recorded, text.clone())`；随后 `shared.repaint()`。
- 统计时长按毫秒存、界面按整分钟向下取整（`stats_minutes = total_ms / 60000`）；条数每次 +1；字数累加。
- 顶部统计胶囊：高 32px、圆角 16、内边距 11、徽章 22px、标签 12px、数字 14.5px（叠画 0.35px 加粗）；第一段淡珊瑚麦克风徽章 + `时长 Nmin ｜ 条数 N`，第二段蓝紫 T 徽章 + `识别 N`；状态胶囊同步 32px 高 / 13px 字 / 8px 圆点；头部间距 10px，副标题只保留 `按住 <快捷键> 说话`。

### 14.4 历史记录界面

- 位于「语音服务」页个人词典下方；单行紧凑：`时钟 + 时间 + 耗时 + 单行省略正文 + 48×22 复制按钮`（去掉「转写结果」标签，复制按钮在局部 scope 把 `interact_size.y` 压到 22）。
- 列表高度 `(ui.available_height() - 14).max(120)`，自动填满页面剩余高度；记录多时滚动条按需出现；复制走 `clipboard::write_text_verified` 并回读核对；清空先弹 Modal 确认。
- 时间显示当天 `HH:MM:SS`、今年更早 `MM-DD HH:MM`、跨年 `YYYY-MM-DD HH:MM`；耗时不足 1 分钟 `0.8s`，更长 `X分YY秒`。

### 14.5 托盘与审查修复

- 托盘图标使用 `with_menu_on_left_click(false)`：左键松开（或左键双击）直接打开设置窗并置前；右键只弹菜单；左键按下时不触发。纯函数 `tray_click_opens_settings` 有单测。
- 全量审查修复：历史并发写盘顺序错乱（`write_lock`）、共享配置被整份覆盖冲掉未保存配置（`patch_shared_cfg` 只改对应字段）、三处重复原子写盘合并到 `storage.rs` 且失败清理临时文件、隐藏后残留清空确认框（`dismiss_transient_dialogs`）、锁中毒静默跳过、悬浮条圆角区域失败漏释放 GDI 句柄、删除多余包装 `end_orphaned_hold`、`text_width` 复用 `measure_font`、修正测试注释。
- 依赖检查：18 个直接依赖与 windows 12 个特性全部在用；`clippy --all-targets` 零警告。

### 14.6 测试与产物（v1.6.2）

- 单元测试 **328 通过 / 0 失败 / 8 ignored**（较 1.6.1 增加 26 条：统计 4、历史 8、存储 2、界面与托盘等 12）。
- `cargo clippy --all-targets` 零警告；`cargo build --release` 成功（rustc 1.97.1 / cargo 1.97.1）。
- 发布产物：`dist\BBVoxi-1.6.2.exe`，9,049,600 字节，SHA-256 `6CFF06E17B0FCE518AD87FE93039ADE54300929C5A268145542DB06AC237DA2A`。
- 详见 [统计与历史记录实现报告-v1.6.2.md](./统计与历史记录实现报告-v1.6.2.md) 与 [RELEASE_v1.6.2.md](./RELEASE_v1.6.2.md)。

---

## 十五、v1.6.5 补充：界面精修、悬浮条去白边/去闪白与未保存提醒（2026-12-20，1.6.6 之前的上一版实现）

### 15.1 模型相关结论：无任何 ASR 参数变化

- 千问 / 豆包 / 腾讯 TokenHub 的请求参数、鉴权方式、端点、模型开关与默认模型均保持 1.6.0～1.6.4 现状；`src/asr/` 本版无任何改动。
- 配置结构未改（配置版本仍为 `3`）；唯一涉及配置文本的处理是保存与导入备份统一 `Config::trim_text_fields()` 去掉接口地址、模型名（含此前漏掉的 `qwen.model`）、资源 ID 的首尾空白，不改变参数语义。

### 15.2 本版改动摘要

- **悬浮条**（`src/overlay.rs`）：窗口尺寸改为可见胶囊本身（去掉外发光留边与外部光效，只留单层内缩粉彩边框，修复浅色主题白色半透明围边）；删除完成提亮阶段（`Done`/`FLASH_SECS`/`flash`），识别完成直接隐藏；`last: Option<Resolved>` 收尾帧沿用上一帧/深色底兜底，修复退出闪白；Esc 取消 0.18s 淡出只淡前景内容。
- **主界面视觉与对齐**（`src/ui.rs`）：主按钮与开启开关由彩虹渐变改回深紫色（`Palette.primary` 浅色 `#5B21B6` / 深色 `#7A50EE`）；提示音音量条改回原生 `Slider`（浅色轨道 + 主色实心进度 + 描边手柄）+ 固定宽 48px 右对齐百分比文字；删除整套彩虹纹理与 `overlay::rainbow`；删除全部 ⓘ 提示图标、`TIP_*` 与右侧提示列，`form_row` 改为「标签列 56 + 控件列铺满到卡片右边」，API Key 的「显示/隐藏」按钮内嵌输入框内部右侧，全部控件右边缘对齐卡片内容区。
- **未保存提醒**：状态胶囊 `pill_state` 新增 `unsaved` 参数（优先级：录音中/识别中/出错了 → 改键中 → 未配置 → 未保存 → 有提示 → 就绪）；`has_unsaved_changes` 计入标签输入框未提交的半截文字（`DictionaryTagInput::has_pending()`，`src/tag_input.rs`）。
- **审查修复**：`dismiss_transient_dialogs()` 补充清理 `confirm_close` / `restart_block`；`Config::trim_text_fields()` 统一保存与导入去空白（`src/config.rs`）；删除未使用的 `Palette.on_accent` 并修正过时注释（`src/main.rs` 等）。

### 15.3 测试与产物（v1.6.5）

- 单元测试 **354 通过 / 0 失败 / 8 ignored**（较 1.6.4 的 349 条净增 5 条：悬浮条收尾帧/完成直接隐藏、深紫+正常滑条、无 ⓘ 且全页对齐、内嵌显示按钮 headless 点击、未保存胶囊 580/520 宽等）。
- `cargo clippy --all-targets -- -D warnings` 零警告；`cargo build --release` 成功（rustc 1.97.1）。
- 发布产物：`dist\BBVoxi-1.6.5.exe`，9,130,496 字节，SHA-256 `56E935653C0FE5A27EAA597A451CF8E5DD89912D19D009A2F9ED047B3AA6A7DA`。
- 详见 [RELEASE_v1.6.5.md](./RELEASE_v1.6.5.md) 与 [界面优化与悬浮条闪白修复实现报告-v1.6.5.md](./界面优化与悬浮条闪白修复实现报告-v1.6.5.md)。

---

## 十六、v1.6.6 补充：浅色毛玻璃悬浮条、动态恢复与审查修复（2026-12-20，当前实现）

### 16.1 模型相关结论：ASR 参数/鉴权/端点/默认模型全部不变

- 千问、豆包、腾讯云的接口地址、模型默认值、鉴权方式、官方参数与开关判定本版**没有修改**；配置版本仍为 `3`，没有配置字段变化。
- 与 ASR 链路相关的改动只有传输健壮性：
  - `src/asr/mod.rs`：`forward_frames` 从 `try_send` 满队列丢帧改为 `tx.send(msg).await` 有界反压，通道容量仍为 64；不再因上层短暂繁忙丢弃文本/定稿/错误/结束帧。
  - `src/asr/tencent.rs`：同步识别请求全局超时 30 秒 → 90 秒（连接超时仍 10 秒），与 ≤55 秒单段 WAV 上传＋识别等待更匹配。
  - `src/session.rs`：收尾残留音频预算耗尽仍有剩余、发送报错或超时，均记入 `failure`，按失败交付路径提示并保留剪贴板兜底。
- 提示音、快捷键、注入/剪贴板兜底、统计/历史、自动更新网络策略本版无协议/参数变化；悬浮条改为浅冰青透色毛玻璃（新增 `haze 0.3` 依赖与内置数字圆体子集），与语音模型参数无关。

### 16.2 本版实现摘要

- **悬浮条**（`src/overlay.rs`、`src/main.rs`、`assets/fonts/`）：Haze + 系统 `HostBackdropBrush` 轻磨砂强度 5 + 冰白青 `#D0DAEB` 82% 不透明；前景自绘淡冰蓝紫渐变与四层虹彩边、DWM 逐像素透明、13 颗提亮圆点与圆体五段计时；`wave_dot_pose` 真实音量驱动上下跳动/缩放，约 60fps；修复端点 NaN；新增约 3KB 数字/冒号字体子集与 OFL 1.1。
- **缺陷修复**：`audio.rs` 停止后旧电平写回竞态、`tag_input.rs`/`ui.rs` 组字保护与隐藏清理、悬浮条位置写盘失败保持未保存、丢弃改动回滚主题、`config.rs` 备份失败拒绝启动、`asr/mod.rs` 反压不丢帧、`tencent.rs` 超时 90s、`session.rs` 收尾失败记入、`update.rs`/`main.rs` 备份清理延后与重启前复查忙闲。
- **开发者文档**：新增 [RELEASE_v1.6.6.md](./RELEASE_v1.6.6.md)、[v1.6.6-版本简介.md](./v1.6.6-版本简介.md)、[GITHUB发布文案-v1.6.6.md](./GITHUB发布文案-v1.6.6.md)、[GITHUB_RELEASE_v1.6.6_EN.md](./GITHUB_RELEASE_v1.6.6_EN.md)、[悬浮条浅色毛玻璃与全量审查实现报告-v1.6.6.md](./悬浮条浅色毛玻璃与全量审查实现报告-v1.6.6.md)；同步 README 与版本历史。

### 16.3 测试与产物（v1.6.6）

- 全量测试：**372 条中 363 通过 / 0 失败 / 9 ignored**（8 条原真机/联网手动项 + 1 条新增隐藏窗口毛玻璃集成测试；后者已单独 `--ignored` 跑通）。
- `cargo clippy --all-targets -- -D warnings` 零警告；`cargo build --release` 成功（rustc 1.97.1）。
- 发布产物：`dist\BBVoxi-1.6.6.exe`，9,204,224 字节，SHA-256 `78043C256E8B9D104521AC3D20F5BEEA1C6B9A2042DB6E7273348CEC2471CF1D`。

---

## 十七、v1.6.7 补充：上下双向音量竖条、玻璃外观恢复与全量审查优化（2026-12-21，当前实现）

### 17.1 模型相关结论：ASR 参数、模型、地址、鉴权均未改变

- 千问、豆包、腾讯云的接口地址、默认模型、请求参数与开关判定本版没有变化；配置版本仍为 `3`，无新增/修改配置字段。
- 与语音模型链路相关的唯一安全收紧：`src/config.rs` 的 `credentials_ready()` 对千问只接受 `wss://`，拒绝明文 `ws://`（避免 `Authorization: Bearer <API Key>` 明文传输）；测试 `endpoint_validation_catches_typos_before_recording` 已补 `ws://example.com/ws` 必须判定未配置的断言。
- 其余 ASR/会话修复见实现报告：`asr/doubao.rs` 空定稿快照可撤回旧文字、整段 `result.text` 作为定稿快照替换；`session.rs` 收尾全阶段响应当前队列里的 Cancel、服务端 done 后不发尾音频、失败会话识别文字写入历史；`audio.rs` 电平原子操作顺序一致、`Capture::Drop` 复用 `stop()`。
- 悬浮条/界面/更新/数据安全变动与本模块的语音模型开关参数无关，不改变任何模型能力判定。

### 17.2 本版实现摘要

- **悬浮条音符**（`src/overlay.rs`）：删除 `dy` 上下位移与横向行波，改为固定钟形权重 `[0.32,0.50,0.66,0.80,0.91,0.98,1.00,…]` 的上下双向圆头胶囊竖条；静止 4.1px 小圆点，满声中心 24/25/26px（小/中/大）、两端约 10.5~11px，宽 4.1px 固定不重叠；`LEVEL_ATTACK_SECS=0.035` / `LEVEL_RELEASE_SECS=0.170` 指数平滑，约 60fps 重绘；连接/识别/淡出静止圆点。
- **外观恢复**：毛玻璃 `#D0DAEB` 82% 不透明 + 磨砂强度 5.0；四层虹彩原光晕、圆点柔光 0.55px/58、计时数字与冒号两笔底影全部恢复；色值未改。
- **全量审查修复**：更新前备份原子化（失败中止替换）、语义化预发布版本比较、更新中拦截托盘退出、统计/历史坏文件先备份 `.bad`（失败不落盘）、历史写盘失败提示、失败会话写历史、千问只认 `wss://`、Win+键补发 FIFO 补抬、主键自动重复吞掉、标签组字前缀保留、粘贴前缀拼接、测试识别对比度修复。
- **精简**：删除 `Metrics.tracking`、重复静音公式/兜底 RGB 重复、测试专用 helper 的 `#[allow(dead_code)]`、重复 `.gitignore` 规则、两张无引用 v1.0 旧截图与空 `.screenshots`；19 个直接依赖全部在用无增删。

### 17.3 测试与产物（v1.6.7）

- 全量测试：**386 通过 / 0 失败 / 9 ignored**（隐藏窗口毛玻璃测试单独 `--ignored` 通过）。
- `cargo clippy --all-targets -- -D warnings` 零警告；`cargo build --release` 成功（Rust 1.97.1）。
- 发布产物：`dist\BBVoxi-1.6.7.exe`，9,220,096 字节，SHA-256 `f9543152fe06e08a5e563bdc6be8702003733a38e41909af0e9df67f445f8334`。
- 开发文档：新增 [RELEASE_v1.6.7.md](./RELEASE_v1.6.7.md)、[v1.6.7-版本简介.md](./v1.6.7-版本简介.md)、[GITHUB发布文案-v1.6.7.md](./GITHUB发布文案-v1.6.7.md)、[GITHUB_RELEASE_v1.6.7_EN.md](./GITHUB_RELEASE_v1.6.7_EN.md)、[悬浮条音符柱与全量审查优化实现报告-v1.6.7.md](./悬浮条音符柱与全量审查优化实现报告-v1.6.7.md)；同步 README 与版本历史。

---

## 十八、v1.7.0 当时实现：腾讯实时 Hy-ASR、千问上下文/拾音模式与豆包旧接口修复（2026-12-21；v1.7.1 已被 §十九 取代）

> 本节保留为 v1.7.0 的历史快照；**v1.7.1 起豆包改走新版实时 JSON 事件接口（不再使用 `bigmodel_async/nostream` / `corpus.context` / `audio.language`）、千问放开了 3.1 streaming 上下文、腾讯新增 `needvad=1` 且界面三页签/剪贴板开关/悬浮条均已变化**，现行实现以文末 §十九为准。详细测试、官方文档引用与改动文件见 [实现报告](./语音识别实时流式与千问上下文升级实现报告-v1.7.0.md)。

### 18.1 三家现行端点、鉴权与默认模型

| 服务商 | 端点/路径 | 鉴权 | 默认模型/引擎 | 本版状态 |
|---|---|---|---|---|
| 千问（阿里云百炼） | `wss://dashscope.aliyuncs.com/api-ws/v1/inference`（可改，只认 `wss://`） | `Authorization: Bearer <API Key>` | `qwen-audio-3.1-asr-flash-streaming`；另可选 `qwen-audio-3.1-asr-flash-message` 或自定义 | 新增上下文提示词/拾音模式/参数映射；两家 streaming/message 共用 WebSocket 后端 |
| 豆包（火山引擎） | `wss://openspeech.bytedance.com/api/v3/sauc/bigmodel_async`（高精度/选语言切 `bigmodel_nostream`） | `X-Api-Key` + `X-Api-Resource-Id`（默认 `volc.seedasr.sauc.duration`）+ `X-Api-Connect-Id` | `bigmodel`（2.0 资源） | 修复热词与语言字段层级、同帧定稿+尾巴、尾巴撤回与英文空格 |
| 腾讯云（实时语音识别） | `wss://asr.cloud.tencent.com/asr/v2/<AppID>?...` | AppID + SecretID + SecretKey；HMAC-SHA1 签名 | **`Hy-ASR`**（固定只读） | v1.7.0 从 TokenHub 同步改回官方实时 WebSocket |

三家现在统一通过 `AsrClient → WsConn → Backend` 实时链路；`AsrClient` 不再有同步 HTTP `Transport`。腾讯握手参数在 URL 里、额外请求头为空；千问/豆包握手头保持原样。

### 18.2 腾讯实时 Hy-ASR（当前实现）

- **实机 4001 根因**：`Not support [engine_model_type: hy-asr-3.0]`。`hy-asr-3.0` 是 TokenHub **同步**接口模型名（1823/141837），不是实时 WebSocket 引擎名；实时接口按官方要求为 `Hy-ASR`（1093/48982、1093/135476，2026-12-14 产品动态）。两者不能混用。
- **配置**：`TencentConfig { app_id, secret_id, secret_key, engine_model_type(默认 "Hy-ASR"), 旧字段 api_key/model/base_url }`。旧 TokenHub 字段空值不写盘，非空保留用于升级/备份不丢旧密钥，不显示在面板、不参与识别。`credentials_ready()` 只查非空；AppID 必须纯数字由签名前校验给出具体错误。面板 AppID/SecretID/SecretKey 输入框 + 固定只读引擎 `Hy-ASR`。
- **旧名归一**：`canonical_tencent_engine()` 将 `hy-asr-3.0`、`Hy-ASR-3.0-preview`、`hy-asr-3.0-preview` 归一为 `Hy-ASR`，其他官方实时引擎名保留；在 `normalize_tencent_engine()`（读取/导入/损坏抢救）、`signed_url_at()`（握手前兜底）与 UI 固定显示多处生效。
- **签名**：`engine_model_type、expired(+24h)、nonce(Unix 秒)、secretid、timestamp、voice_format=1、voice_id(UUID v4)、[hotword_list]` 按 key 字典序；用未编码原始值拼 `asr.cloud.tencent.com/asr/v2/<appid>?...`；`ring` HMAC-SHA1（`HMAC_SHA1_FOR_LEGACY_USE_ONLY`）→ Base64；参数值与签名按 RFC3986 unreserved 百分号编码（`percent-encoding`）。每次连接新 `voice_id`。
- **音频与结果**：16k/16bit/单声道 PCM 原始小端字节，100ms/帧 1:1 实时发送；松手发 `{"type":"end"}`；首包 `code=0` 才 `ready=true`；`result.slice_type` 0/1→Partial、2→Final，`index`→句子编号 `id`；`final=1`→Finished（同包文本先保留）；非零 `code` 报官方错误；非 JSON 记日志忽略。腾讯也有 `hotword_list`：权重 5（不用 100）、最多 128 个、单词 UTF-8 ≤30 字节（10 汉字）、跳过空格/竖线、去重，超限记日志跳过。
- **限制与收尾**：官方 Hy-ASR 单次 ≤5 分钟、仅 16k 单声道 PCM；`session.rs` 在 **290 秒**安全线自动结束并提示。收尾残留音频/结束指令发送失败置 `link_broken` 缩短等待；`recording_flag` 覆盖 `recognizing`，等待最终结果时 Esc 仍可取消并撤回预览。面板实时输入与热词增强恢复可用；标点/顺滑/数字仍按 Hy-ASR 官方限制禁用并说明原因（不提供假开关）。

### 18.3 千问现行参数与字段（`Qwen` / `Options`）

| 功能 | `Options` 字段/默认 | Qwen 请求映射 | 适用范围/备注 |
|---|---|---|---|
| 上下文提示词 | `qwen_history_context_enabled=false` | 开启时 `payload.input.context` 发送最近 N 条已确认输入文本，每条 `role=user`/`type=input_text`；识别中 `sentence_end=true` 定稿并入后 `continue-task` 更新 | 仅 `message`；`streaming` 界面置灰、后端不发；每条 ≤400 字符从末尾截断，N 默认 3 范围 1~5（≤5 条） |
| 取最近 N 条 | `qwen_history_context_count=3` | `session.rs` 从历史（最新在前）取至多 5 条传入 `Qwen::new(cfg, options, recent_newest_first)`；`initial_context` 取前 N 条反转旧→新；会话内定稿按 `sentence_id` 去重/替换后取最新 N 条 | 读入/导入越界夹回 1~5；空文本跳过；`continue-task` 仅任务运行期且 `finish-task` 前发送；重复上下文不发 |
| 拾音模式 | `qwen_vad_model="near_meeting_16k"` | `parameters.vad_model`；可选 `far_field_meeting_16k`；非法手改值回落近场 | 仅模型名含 `3.1` 时发送（官方仅 3.1 streaming/message 支持）；UI 通用页下拉显示「近场（near_meeting_16k）/远场（far_field_meeting_16k）」 |
| 实时输入 | `live_typing=true` | `message` 模型 `parameters.intermediate_result_enabled = live_typing`（true/false）；`streaming` 不发 | 复用现有开关，不新增重复开关 |
| 口语顺滑 | `smooth=false`（本版默认从 true 改 false） | `message` 模型 `parameters.disfluency_removal_enabled = smooth`；`streaming` 不发 | 官方 message 参数只对最终结果生效，界面说明“仅最终结果生效”；已保存 true 的老配置保持 true |
| 个人词典（热词） | `hotwords_enabled=true`、`hotwords` 逗号词表 | `parameters.vocabulary`（权重 4，官方 1~5/50） | 与上下文提示词独立，不再混入 `input.context`；`message` 不发 `special_word_filter`；`streaming` 按官方仅流式模型带敏感词参数 |
| 旧背景文字 | `qwen_context` 旧字段仅保留配置 | 不参与任何请求 | 上一版背景输入功能已由历史上下文提示词替代；空值不写盘；旧 `qwen_context_enabled` 忽略 |

**官方依据与保留意见**：

- 官方 `message` 文档（2026-12-14）：`disfluency_removal_enabled` 默认 false、只作用于最终结果；`intermediate_result_enabled` 默认 false；`vad_model` 默认远场（本软件按需求默认近场并提供远场）；`input.context` 限制 `input_text`/`text` 各 ≤5 条、每轮 user+assistant 文本 ≤400 字符从末尾截断；`continue-task` 仅 `task-started` 后可用且需同 `task_id`。
- 官方 `streaming` 文档（2026-12-10）：`vad_model` 仅 3.1 streaming 支持；文档没有 `intermediate_result_enabled`/`disfluency_removal_enabled`，故只对 message 发送；官方 streaming 3.1 也支持 `payload.input.context`/`continue-task`，但主人明确要求“上下文提示词仅对 message 生效、选中 streaming 置灰”，本版按需求实现，后续可按需放开。
- 中间结果按 `sentence_id` 整句替换：`parse_json` 输出 `Kind::Partial`/`Final` + `sentence_id`；公共 `Transcript` 以 `partial_text` 整句覆盖显示，`sentence_end=true` 的 `Final` 替换/追加该句，同号重复修订幂等不重复。
- `run-task` 的 `parameters` 仍保留 `heartbeat:true`、可选 `max_sentence_silence`（>0 时夹 200~6000）、`keep_dialect`（仅 3.1 且开关开）、`vocabulary`；敏感词规则仅在非 message 模型发；`vad_model` 已改为仅 3.1 模型发送。

### 18.4 豆包现行修复（当前实现）

- 热词：`request.corpus.context` 为**序列化后的 JSON 字符串**，形如 `{"hotwords":[{"word":"..."}]}`；没填词/关闭开关时不带 `corpus`。
- 语言：`audio.language`（BCP-47），仅整句 `bigmodel_nostream` 端点生效，所以选非 `auto` 时 `Doubao::new` 与 `request_spec` 同步切 nostream 与 `StreamMode=1`（保持原联动）。
- 二遍识别解析：`reported` 保存完整定稿快照、`reported_partial` 保存上次尾巴；定稿变化时同时上报 `TextAndPartial`（定稿同号替换 + 尾巴保留），尾巴能改写/撤回为空（空 `Partial` 清除上层旧预览）；`finish-task`/最后帧带文本时也保留尾巴；英文拼接统一走公共 `needs_latin_space`。`show_utterances=true`、`result_type=full` 保持不变（快照语义地基）。

### 18.5 公共累积层、会话与界面（本版相关）

- `Parsed::TextAndPartial`：同一数据帧同时带定稿与尾巴；`Transcript::absorb` 分别应用 Final 与 Partial，内容变化才回报；`Parsed::Text/Finished/Error/Ignored` 原语义保持。
- 英文拼接：`needs_latin_space()` 对拉丁字母/数字/句末标点与英文单词/数字边界补空格，中文不补；`apply_text`、`display_text`、`merge_result` 与同号替换的 `last_final_bytes` 都覆盖。
- 会话：`recording_flag = recording || recognizing`（等待最终结果时 Esc 取消）；收尾残留/结束帧发送失败置 `link_broken`；Qwen 解析后 `client.flush_outgoing()` 发送排队的 continue-task，失败只记日志；腾讯 290 秒自动收尾提示；历史记录读取最多 5 条作为初始上下文。
- 界面：腾讯面板固定引擎 `Hy-ASR`（修 4001）；SecretID/SecretKey 两只显示/隐藏按钮用独立 `push_id` 修复 ID 冲突；千问通用页「上下文提示词」开关 +「取最近 N 条」数字框 +「拾音模式」下拉（仅千问）；「识别语言」对千问/腾讯禁用并固定显示自动（请求未下语言参数），豆包仍可选；口语顺滑说明“仅最终结果生效”。
- 配置/备份：`Options` 新字段与默认（上下文关、N=3、vad near、smooth false），`normalize_qwen_options()` 夹回范围并归一拾音模式；`TencentConfig` 旧 TokenHub 字段保留；`salvage_keys()` 抢救新腾讯凭据及旧 TokenHub 字段；`backup.rs` 导出导入覆盖新字段，旧备份缺字段验证默认值。配置版本仍为 `3`。

### 18.6 审查修复与测试/产物（v1.7.0）

- 审查修复：识别中 Esc 取消、断链快速收尾、Secret eye ID 冲突、无效识别语言下拉置灰、旧 TokenHub 凭据不丢、AppID 非数字给出具体错误、英文句间空格、豆包同帧尾巴丢失/撤回残留/英文粘字、Qwen 3.0/自定义模型不硬塞 `vad_model`。
- 测试：**396 通过 / 0 失败 / 9 ignored**（覆盖腾讯签名/URL/解析、豆包字段/快照/尾巴、千问上下文/continue-task/拾音模式/实时输入/口语顺滑/句级替换、配置默认与归一/备份往返、界面布局）；`cargo clippy --all-targets -- -D warnings` 零警告；`cargo build --release` 成功。
- 版本与产物：`Cargo.toml`/`Cargo.lock` `1.7.0`；直接依赖 21 个（新增直接依赖 `ring`、`percent-encoding`，无新增传递包）；`dist\BBVoxi-1.7.0.exe`，9,241,088 字节，SHA-256 `32b4ae14ba911e7a829d7b67c7166adc2e512a819d619d50685e7e81c20045a5`。
- 未用维护者真实密钥在线调用，未做真机 GUI/麦克风人工验收；腾讯修复后需用户点「测试识别（5 秒）」实机确认（见 [RELEASE_v1.7.0.md](./RELEASE_v1.7.0.md)）。

---

## 十九、v1.7.1 补充：豆包新版实时接口、设置分区与全仓修复（2026-12-21，历史快照）

> 本节是 v1.7.1 的实现记录；§一～§十八为更早的历史快照，**现行实现（v1.7.2）见 §二十**。完整官方核对、逐项实现与测试记录见 [实现报告](./豆包实时接口升级与界面设置整理实现报告-v1.7.1.md) 与 [RELEASE_v1.7.1.md](./RELEASE_v1.7.1.md)。

### 19.1 三家现行端点、鉴权与默认模型

| 服务商 | 端点/路径 | 鉴权 | 默认模型/引擎 | v1.7.1 状态 |
|---|---|---|---|---|
| 千问（阿里云百炼） | `wss://dashscope.aliyuncs.com/api-ws/v1/inference`（可改，只认 `wss://`） | `Authorization: Bearer <API Key>` | `qwen-audio-3.1-asr-flash-streaming`；可选 `qwen-audio-3.1-asr-flash-message` 或自定义 | 3.1 streaming 与 message 都支持 `input.context` / `continue-task`；旧 3.0 的拾音/方言/上下文灰显说明 |
| 豆包（火山引擎） | `wss://openspeech.bytedance.com/api/v3/speech-to-text/realtime` | `X-Api-Key`（只此一个头） | 固定 `seed-asr-realtime-2.0`（模型在 `session.audio.input.transcription.model`） | **v1.7.1 从旧二进制 `bigmodel_async/nostream` 整体升级**；延迟档位 low/medium/high（默认 high） |
| 腾讯云（实时语音识别） | `wss://asr.cloud.tencent.com/asr/v2/<AppID>?...` | AppID + SecretID + SecretKey；HMAC-SHA1 | 默认 **`Hy-ASR`**（对应混元 Hy ASR 3.0）；旧自定义引擎保留时如实显示/发送 | v1.7.1 新增 `needvad=1`；界面按实际引擎显示 |

三家统一 `AsrClient → WsConn → Backend` 实时链路。

### 19.2 豆包新版协议现行字段（`src/asr/doubao.rs`）

**会话创建事件** `session.create`：

```json
{
  "type": "session.create",
  "event_id": "evt_随机UUID",
  "session": {
    "id": "随机UUID",
    "type": "transcription",
    "audio": {
      "input": {
        "format": {"type": "pcm", "rate": 16000},
        "transcription": {"model": "seed-asr-realtime-2.0", "delay": "high", "keywords": ["热词"]},
        "turn_detection": {"type": "server_vad", "silence_duration_ms": 800}
      }
    }
  },
  "extension": {
    "request": {
      "enable_itn": true,
      "enable_punc": true,
      "enable_ddc": false,
      "output_zh_variant": "traditional | tw | hk（简体不发）",
      "enable_accelerate_text": true,
      "accelerate_score": 10,
      "sensitive_words_filter": {"system_reserved_filter": false, "filter_with_signed": ["敏感词"]}
    }
  }
}
```

- `delay` 必显式发送 `cfg.delay.as_api_str()`（`low`/`medium`/`high`，默认 `high`）；`keywords` 仅「热词增强」开启且词表非空时发送；`enable_accelerate_text`/`accelerate_score` 仅首字加速开启时发送；`sensitive_words_filter` 仅非空时发送，且为新版对象格式。
- `silence_duration_ms`：0→官方默认 800ms；其余夹 100–5000。

**收发流程**：

1. 连接后发 `session.create`；`Doubao.ready=false`，收到 `session.created` 才 `true`；`Backend::ready()` 用它阻止提前发音频。
2. 每 100ms PCM（`i16` 小端，16k 单声道）一帧 → Base64 → `{"type":"input_audio_buffer.append","event_id":"evt_<uuid>","audio":"..."}` 文本帧；空 PCM 不发。
3. 结束发 `{"type":"session.close","event_id":"evt_<uuid>"}`；继续收包直到 `session.closed` 才 `Parsed::Finished`。

**下行事件**：

| 事件 | 处理 |
|---|---|
| `session.created` | `ready=true`；记录 session id 日志；Ignored |
| `input_audio_buffer.speech_started` | 用 `item_id` 登记句序（`sentence_id`） |
| `conversation.item.added` | 用 `item["id"]` 登记句序 |
| `...transcription.partial` | `partial_transcript`（trim）→ `Parsed::Text{Partial, id}`；同一句整句覆盖 |
| `...transcription.completed` | `transcript`（trim）→ `Parsed::Text{Final, id}`；同号修订替换，不置 `done` |
| `session.closed` | `closed=true, finished=true` → `Parsed::Finished` |
| `error` | 未就绪时致命 `Parsed::Error("豆包创建会话被拒绝…")`；就绪后 `Parsed::Warning`（日志+保留 `last_error`，会话继续） |
| `session.failed` | 致命 `Parsed::Error("豆包会话失败…")` |
| 其他事件 | Ignored |
| 二进制帧 / 非法 JSON | `Parsed::Error`（明确报错，不静默吞） |
| 未收到 `session.closed` 的正常关闭 / 异常关闭码 | `Parsed::Error`（异常关闭码带原因）；已收到 `session.closed` 后正常关闭仍 Finished |

**错误文案格式**：`format_error` 拼接错误类别（`invalid_request_error` / `server_error` 等）、`code`、`message`、`param`（如有）。

**`Transcript` 现行结构（`src/asr/mod.rs`）**：

- `finals: BTreeMap<i64, String>`、`partials: BTreeMap<i64, String>`、`legacy_final`/`legacy_partial`；对外仍暴露 `final_text`/`partial_text`/`done`/`last_error`。
- `display_text()`：按句号升序，每句有定稿显示定稿，否则显示该句临时结果；最后接无编号 legacy 文本；`append_piece()` 负责英文/中文边界空格。
- `take_result()` = `display_text().trim()`。
- 迟到临时结果（该句已定稿）丢弃；重复同号定稿/修订原地替换；旧编号修订也原地更新（不再整句丢弃旧号修订）；无编号保持旧行为。
- `Parsed::Warning(e)`：只设 `last_error`、不置 `done`；会话结束若存在警告会作为提示显示。

**豆包配置字段**：

| 字段 | 类型/默认 | 说明 |
|---|---|---|
| `api_key` | `String` / 空 | 只此必填；`credentials_ready()` 只检查非空 |
| `resource_id` | `String` / `volc.seedasr.sauc.duration` | 旧版二进制资源 ID，仅兼容旧配置/旧备份保留；不发送、不显示 |
| `delay` | `DoubaoDelay` / `High` | `Low / Medium / High`，serde lowercase；对应 `transcription.delay` |
| 旧 `high_accuracy` | 已删除 | 旧配置字段被 serde 忽略 |
| `Options.language` / `LANGUAGES` | 已删除 | 新版自动识别中文、汉语方言与英语；UI 不再提供手选 |

### 19.3 腾讯/千问现行变化

**腾讯（`src/asr/tencent.rs`、`src/ui.rs`）**：

- 握手参数新增 `needvad=1`（参与字典序签名），其余不变（`engine_model_type、expired、nonce、secretid、timestamp、voice_format=1、voice_id、[hotword_list]`）。
- 默认引擎仍归一为 `Hy-ASR`；`canonical_tencent_engine()` 对 `hy-asr-3.0`/旧预览名归一，其他名字保留。
- 界面引擎栏按实际值显示：默认（空或 `Hy-ASR`）显示 `Hy-ASR（混元 Hy ASR 3.0）`；其他（如 `16k_zh_en`）显示 `xxx（非默认，实际发送此引擎）` 并提示可在配置中改回 `Hy-ASR`。

**千问（`src/asr/qwen.rs`、`src/config.rs`、`src/ui.rs`）**：

- `qwen_model_supports_context(model) = qwen_model_is_message(model) || qwen_model_is_31(model)`；`qwen_model_is_31(model) = model.contains("3.1")`。
- 3.1 streaming 与 message：`qwen_history_context_enabled` 开启时 `run-task` 带 `payload.input.context`，识别中定稿用 `continue-task` 更新；`vad_model`、`keep_dialect` 仅 3.1 系列发送；`intermediate_result_enabled`/`disfluency_removal_enabled` 仍仅 message 发送。
- 3.0/自定义旧模型：上下文提示词、拾音模式、保留方言说法均置灰并写明原因，后端不发送。
- 敏感词 `special_word_filter` 仍仅非 message 模型；界面超过 32 个时提示只使用前 32 个。

### 19.4 设置界面现行布局（`src/ui.rs`）

- `Tab::ALL = [Service, Options, General]`（三页签；`Tab::Overlay` 已删除）。
- **语音服务**：服务商下拉、凭据（千问/豆包仅 API Key；腾讯 AppID/SecretID/SecretKey+实际引擎只读）、个人词典、识别历史。
- **识别选项**：
  - 上半部分共用：实时输入、结果总留一份到剪贴板、自动添加标点、口语顺滑、热词增强；
  - 下半部分 `provider_specific_options`：
    - 豆包：延迟档位、数字转书面格式、停顿断句、输出繁体、首字加速、敏感词；
    - 千问：停顿断句、拾音模式、保留方言说法、敏感词、上下文提示词（含取最近 N 条）；
    - 腾讯：说明文字（无专属可调项）；
  - 底部：配置备份导出/导入。
- **通用**：顶部 `overlay_section`（录音悬浮条开关、大小三档、固定位置、位置说明/恢复默认位置、Esc 提示）→ 快捷键 → 麦克风 → 提示音 → 开机自启 → 主题。
- 敏感词输入框组字取消条件：仅 `Tab::Options` 且（豆包或千问非 message）显示时保留组字；其他情况取消组字。
- 界面修复：`shown_key: Option<String>` 单字段明文、切服务商/导入/放弃复位；`begin_import_config()` 有未保存改动时拦下；更新弹窗有未保存时显示「保存并重启」；腾讯实际引擎显示；千问敏感词超 32 提示。

### 19.5 剪贴板开关、悬浮条与其它全仓修复

- **剪贴板**：删除 `Options.clipboard_fallback`、界面「剪贴板粘贴兜底」、`LiveTyper` 的 `paste_fallback`/`with_paste_fallback`/`paste_via_clipboard`/`tail_after_units`/`paste` 与 `injector::paste/paste_events`；保留 `keep_on_clipboard`（默认开）与失败时完整结果进剪贴板（`hand_off_suffix`），用户手动 Ctrl+V。旧配置 `clipboard_fallback` 被忽略。
- **悬浮条（`src/overlay.rs`）**：
  - 根因：延迟创建的子视口直接显示，圆角区域/DWM 透明首次 paint 才设置，启动瞬间偶发原生矩形底色露出。
  - 修复：`frame()` 中 `prepared = sync_window_style(...)`，`ViewportBuilder::with_visible(prepared.is_some())`；首次隐藏创建，下一帧找到隐藏 HWND 设置样式/圆角/`DwmEnableBlurBehindWindow` 后再显示；未就绪 1 秒内 `ctx.request_repaint()` 加速；`window_pixels_per_point()` + `overlay_ppp(native,fallback,zoom)` 计入显示器 DPI × egui `zoom_factor()`；`revealed`/`restore_style_after_reveal` 在显示后下一帧补回被 winit `set_visible(true)` 重写的 `GWL_EXSTYLE`。
  - `Cargo.toml` windows 特性新增 `Win32_UI_HiDpi`；单测 `overlay_region_ppp_includes_monitor_scale_and_ui_zoom`。
- **会话/热键/音频**：
  - `wait_for_foreign_foreground()` 移到开麦/连接前；
  - 采集队列 160 帧；`DRAIN_BUDGET=20s`，按 `DRAIN_FRAME_PACE=100ms` 节奏补发全部缓冲；
  - `owns_win_in_system(pending,session,replayed_win)`（不含 `replayed_vk`）；`prefer_physical_on_modifier_down()`；
  - `client.close()` 后 `drain_pending_commands()` 取消；成功收尾的空闲状态更新移到 `discard_tail_commands()` 后；
  - `audio.rs` 新增 F64/I8/I24/I64/U8/U24/U32/U64 转 f32 与单测；
  - 英文 `needs_latin_space()` 增补引号/括号/百分号/重音拉丁字符。
- **标签/更新/备份**：
  - `tag_input.rs` 含分隔符粘贴：规范换行转逗号、补收尾逗号，交给 TextEdit 插入后统一拆分；IME 组字时收到该粘贴先取消组字；
  - `update.rs` `parse_release` 优先精确匹配 `BBVoxi-<version>.exe`（忽略大小写），单 exe 兼容旧名，多 exe 不匹配报错；
  - `backup.rs` 先校验 `format_version` 再反序列化 Config。
- **清理**：删除 `flate2` 直接依赖（仍由 eframe→image→png 传递引入）、`Parsed::TextAndPartial`、`CommonFeature::Itn`、`Tab::Overlay`、旧自动粘贴代码/测试与陈旧注释。

### 19.6 测试与产物（v1.7.1）

- `cargo fmt --check` 通过；`cargo test` **399 passed / 0 failed / 8 ignored**；`cargo clippy --all-targets -- -D warnings` 零警告；`cargo build --release` 成功（Rust 1.97.1）。
- `Cargo.toml`/`Cargo.lock` 版本 `1.7.1`，配置版本仍 `3`；直接依赖 `21 → 20`（移除未使用的 `flate2`，无新增包）。
- 产物 `dist\BBVoxi-1.7.1.exe`，**9,287,680 字节**，SHA-256 `9b19a0f394dbb78ad772491105825052b8c23f0e78f823d5229ca6bbf859994e`。
- 未使用维护者真实密钥在线调用，未做真机 GUI/麦克风人工验收；豆包新接口需账号开通新版实时语音识别 2.0，悬浮条防闪观感需主人实机确认。

## 二十、v1.7.2 补充：悬浮条三档等比放大、设置即时生效与全量审查修复（2026-12-21，历史快照；v1.8.0 现行状态见 §二十一）

> 本节是 v1.7.2 的现行实现依据；§一～§十九为历史版本记录。完整修复记录见 [全量审查与悬浮条等比缩放实现报告-v1.7.2.md](./全量审查与悬浮条等比缩放实现报告-v1.7.2.md) 与 [RELEASE_v1.7.2.md](./RELEASE_v1.7.2.md)。配置版本仍为 3，直接依赖仍 20 个（无增删）。

### 20.1 悬浮条三档等比放大（`src/overlay.rs`）

- `Metrics` 新增 `scale: f32`，`metrics(size)` 用 `scale = match size { Small => 1.0, Medium => 2.0, Large => 3.0 }` 导出全部尺寸：
  - 宽 `182×scale`（= 18×2 + 80 + 14 + 52）、高 `40×scale`；内边距 18、波形宽 80、间距 14、时间宽 52、字号 16 均乘 `scale`；圆角 `h/2`。
  - 小 182×40 / 中 364×80 / 大 546×120；圆角 20/40/60；圆点直径 4.1/8.2/12.3；圆点间距 6/12/18；字号 16/32/48；满声波形最大高度 24×scale。
- `Layout` 带上 `scale`；`wave_geom` 的 `dot_d/pitch/max_height`、`draw_wave` 的柔光半径、`draw_timer` 的数字与冒号阴影、`draw_glass_gradient` 的 `inset`、`draw_iridescent_rim` 四层描边的 `inset/width` 全部乘 `scale`。纯矢量绘制 + 物理像素吸附，不做位图拉伸。
- 毛玻璃下层：`GlassBackdrop::follow(raw, &m)` 检测 `haze.style().radius` 与 `m.radius` 不一致时调用 `haze.set_style(glass_style(m))`，档位切换时下层圆角同步。
- 多显示器：`work_area(raw: Option<isize>, ppp)` 改用 `MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)` + `GetMonitorInfoW` 取 `rcWork`，按窗口所在显示器工作区夹位置；`main_work_area(ppp)` 保留 `SPI_GETWORKAREA` 作兜底。`frame()` 用 `st.hwnd`、拖动时用 `overlay_raw`。
- 收尾帧：`frame()` 非活跃分支不再清 `st.last`，改为记录 `closing_at = Instant::now()`；`paint()` 的收尾帧仅在 `closing_at` 存在且未超过 250ms 时沿用上一帧，否则透明清屏返回，避免空闲很久后把上一次录音的旧画面画出来。`live` 时清 `closing_at`。
- 位置重载：新增 `OverlayBridge::reload_position()`（清 `st.pos`）；`frame()` 在 `st.pos` 为空时按最新 `saved_pos` 重新定位（再夹到工作区），否则走 `default_position`。
- 测试：`size_presets_scale_proportionally` 断言 1/2/3 倍与各项尺寸；`drawn_pill_geometry_follows_each_size_preset` 实际跑 egui 绘制检查三档胶囊宽高、圆点宽度；`runtime_size_change_reaches_overlay_viewport_builder` 检查视口尺寸随配置变化；`closing_frame_never_leaves_blank_white_canvas` 增加 250ms 时效断言。

### 20.2 设置即时生效与位置一致性（`src/ui.rs`、`src/main.rs`）

- `overlay_section`：显示开关（`show_recording_pill`）与锁定开关（`overlay_locked`）点一下立即调用 `apply_overlay_pill_visibility_now` / `set_overlay_locked` 落盘并只 `patch_shared_cfg` 对应字段；大小档位 `apply_overlay_size_now` 写盘失败把共享配置退回 `saved` 档位；显示开关写盘失败同样回退；`set_overlay_locked` 写盘失败把编辑区开关退回 `saved`。
- 拖动位置：`main.rs` 改为先 `take_pos_to_persist()` → `persist_overlay_pos(pos)` 落盘，成功后才 `sync_overlay_pos(shared_pos)`；`persist_overlay_pos` 写盘失败把共享配置与编辑区退回 `saved.options.overlay_pos` 并置 `overlay_pos_reset = true`；`reset_overlay_pos_now` 成功也置该标记；`main.rs` 取走后调 `overlay.reload_position()`。
- 导入提示文案改为「请先点『保存』，或关闭窗口时选『不保存』，再导入配置」（界面并无独立的「放弃改动」按钮）。
- 设置页悬浮条大小说明文字改为「按 1 / 2 / 3 倍同步放大」。

### 20.3 全量审查修复

- **腾讯云（`asr/tencent.rs`）**：响应必须带整数 `code`，缺失或非整数直接 `Parsed::Error`，不再默认 0 当成功、不让握手就绪；新增单测 `missing_or_non_integer_code_is_an_error_not_success`。
- **豆包（`asr/doubao.rs`）**：`Message::Close` 先判断异常关闭码并带原因报错，再判断 `closed` 返回 `Finished`；删除只写不读的 `finished` 字段及所有赋值、测试断言。
- **千问（`asr/qwen.rs`、`asr/mod.rs`）**：`Qwen` 新增 `pending_context`，`on_final_sentence` 生成帧时不提前改 `sent_context`；`confirm_outgoing()` 发送成功后提交，`restore_outgoing()` 发送失败放回队列；`AsrClient::flush_outgoing` 发送失败时把当前帧与剩余帧放回队列并返回错误，全部成功才 `confirm_outgoing()`。`pcm_message(pcm)` 合并千问/腾讯重复的音频帧构造。
- **会话（`session.rs`）**：`finish_cancelled` 先 `discard_tail_commands` 再 `shared.update` 切空闲；中途失败路径先清队列再调 `deliver_after_failure`；空结果路径先清队列再 `shared.fail`；`final text` 交付前再确认一次取消；删除成功路径两处重复 `shared.repaint()`。
- **托盘（`main.rs`）**：`sync_tray` 的提示文字错误优先于 `notice`，旧提示不再盖住真正失败原因；更新过期注释。
- **音频（`audio.rs`）**：音量表批大小按 `in_rate / channels / 30` 折算，多声道发布频率不再慢一半；`Feed::flush_tail_if_stopped` 抽出并在 `Drop for Feed` 中调用，设备报错停止后补发尾帧；停止后满帧因通道满丢弃也置 `tail_lost`。
- **实时打字（`typer.rs`）**：`diff` 比对前忽略 `\r`；`execute` 退格成功后先按公共前缀更新 `sent`，补打部分失败时把已提交部分追加进 `sent`；`cancel` 在注入失败过时仍按 `sent` 退格，退格中途失败则置 `backspace_failed` 不再盲目退格；新增 `common_prefix`、`cancel_units` 与对应单测。
- **热键（`hotkey.rs`）**：`owns_win_in_system` 不再把已补发的 `replayed_win` 当作还按着，避免补发后单独按 Ctrl 误触发 Ctrl+Win。

### 20.4 测试与产物（v1.7.2）

- `cargo test --bin bbvoxi`：**405 passed / 0 failed / 8 ignored**；`cargo clippy --all-targets -- -D warnings` 零警告；`cargo build --release --locked` 成功（Rust 1.97.1）。
- `Cargo.toml`/`Cargo.lock` 版本 `1.7.2`；配置版本仍 `3`；直接依赖仍 20 个无增删。
- 产物 `dist\BBVoxi-1.7.2.exe`，**9,294,848 字节**，SHA-256 `bf1f958f416c23f636ebcb31d9f2945f3d7ada47744c3ac5f425ec6cd5cf6bae`（与 `target\release\bbvoxi.exe` 指纹一致）。
- 未使用维护者真实密钥在线实测，未做真机 GUI/多屏/麦克风人工验收；悬浮条高清与等比靠矢量绘制原理和自动测试保证，大号 546×120 占屏较明显。

---

## 二十一、v1.8.0 补充：设备互联与许可证调整（2026-12-23，当前实现）

> 本节是 v1.8.0 的现行状态说明；**语音识别三家协议、开关字段与请求参数没有变化**，§十九、§二十的 ASR 实现仍为当前版本，§一～§二十中的页签数量、依赖数量与许可证说明为历史快照，以本节为准。完整记录见 [设备互联与双向剪贴板实现报告-v1.8.0.md](./设备互联与双向剪贴板实现报告-v1.8.0.md) 与 [RELEASE_v1.8.0.md](./RELEASE_v1.8.0.md)。

- **不改 ASR**：千问（流式/message、上下文提示词、拾音模式、口语顺滑）、豆包（新版实时 JSON 事件、延迟档位、热词、敏感词等）、腾讯云（实时 `Hy-ASR`、热词等）全部保持原实现；`src/asr/` 仅 `doubao.rs` 被 rustfmt 做了换行归一，无逻辑变化；原有 API Key 配置与备份兼容不变。
- **新增页签与模块**：设置页签为 4 个：语音服务 / 识别选项 / 通用 / 设备互联。模型开关仍分布在「语音服务」（凭据/模型/词库）与「识别选项」（共用开关 + 当前服务商专属区），新增的「设备互联」页只放 P2P 配对与剪贴板同步，不改模型开关。新增 `src/clipboard_sync/`（7 个模块文件），形成 24 个源码模块；`23 个源文件` 的旧描述为历史快照。剪贴板同步只搬运系统剪贴板纯文本，不改变「结果总留一份到剪贴板」的默认开启行为与注入/兜底流程。
- **依赖与配置**：直接依赖 20→21（只新增 `xime-p2p` Git 依赖，固定提交 `db9dbc8f8d5b77d53d746524bf30cb0a8c05317b`，同时传递引入同仓 `xime-sync-domain` 及 55 个加密/编码依赖，`Cargo.lock` 新增 57 包、旧版本零变化）；配置版本仍为 3，新增 `clipboard_sync.enabled` 默认 false，老配置自动兼容。
- **工具链与许可证**：最低 Rust 1.92（BBVoxi 仍 Edition 2021；xime-p2p 为 Edition 2024）；许可证由 MIT 正式改为 **GPL-3.0-or-later**，`LICENSE` 为 GNU 官方全文（SHA-256 `3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986`）；第三方声明见 [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)。Release 由 `.github/workflows/release-windows.yml` 固定 Rust 1.92.0。
- **验证与产物（v1.8.0）**：`cargo fmt --all -- --check`、`cargo check --locked` 通过；`cargo test --locked` **435 通过 / 0 失败 / 8 ignored**（新增 `clipboard_sync` 模块 28 项，含官方回环配对与官方 Node 离线/重连）；`cargo clippy --all-targets --locked -- -D warnings` 零警告；`cargo build --release --locked` 成功（本机 Rust 1.97.1）；产物 `dist\BBVoxi-1.8.0.exe`，**10,193,408 字节**，SHA-256 `c924499e9e8732ddc7f9fccfbf45e9900b7390b6dc416d00c9a2a16569516bb4`。
- **未实测项**：未连接真实 Android XIME 手机验收配对/同步，未用真实 API Key 在线回归 ASR，未打开 GUI / 悬浮条做人工验收；Rust 1.92.0 未在本地实际编译（rustup 下载卡住已清理，本机以 1.97.1 验证，CI 已固定 1.92.0）。

---

## 二十二、v1.8.1 补充：WebDAV 云端剪贴板同步、拉取间隔与界面重排（2026-12-23，当前实现）

> 本节是 v1.8.1 的现行状态说明；**语音识别三家协议、开关字段与请求参数仍未变化**，§十九、§二十、§二十一的 ASR 实现仍为当前版本，§一～§二十中的页签数量、依赖数量与许可证说明为历史快照，§二十一为 v1.8.0 快照，以本节为准。完整记录见 [WebDAV云端剪贴板同步功能实现报告-v1.8.1.md](./WebDAV云端剪贴板同步功能实现报告-v1.8.1.md) 与 [RELEASE_v1.8.1.md](./RELEASE_v1.8.1.md)。

- **不改 ASR**：千问/豆包/腾讯云识别客户端与「语音服务」「识别选项」页的模型开关、参数映射保持原实现；`src/asr/qwen.rs` 仅 `chunks_exact(2)`→`as_chunks::<2>()` 工具链兼容小修，无功能变化；`WebdavConfig` 与 ASR 配置互不影响。
- **新增模块**：`src/webdav/`（11 个文件：`mod.rs`、`protocol.rs`、`client.rs`、`secret.rs`、`image_clipboard.rs`、`watcher.rs`、`sync_logic.rs`、`state.rs`、`service.rs`、`mock_server.rs`（仅测试）、`tests.rs`）与 `src/clipboard_sync/shared_echo.rs`（P2P/WebDAV 共享回声表）；设置页仍 4 个页签，WebDAV 卡片位于「设备互联」页 P2P 卡片下方，默认关闭。
- **协议与能力**：对齐 XIME 官方 `webdav-clipboard-sync` 1.1.0（GPL-3.0，仅协议参考、独立 Rust 实现）的 `current.json` + `blobs/<sha256>.<ext>` 与 snake_case Profile JSON；支持双向文字与图片（Windows 剪贴板 PNG/CF_DIBV5/CF_DIB + 资源管理器复制的单个图片文件 CF_HDROP，最长边 4096、大小 1~20 MB 默认 5 MB；下载校验大小与 SHA-256；写回 PNG + CF_DIB；HEIC/AVIF 暂不支持）；P2P 与 WebDAV 可同时/单独启用，共享回声 + 自写回/转换后 PNG hash 登记 + `note_uploaded` 防循环；修复缺父目录 PUT 返回 403 的 Go `x/net/webdav` 风格服务器（403/404/409 先 MKCOL 再重试）与安卓官方插件缺 `blobs` 目录 PUT 403 问题（连接后主动建 `clipboard`/`blobs`）。
- **拉取间隔与 UI**：新增 `WebdavConfig.pull_interval_seconds`（1~600 秒，默认 30 秒，与 XIME 插件同名同范围，加载/保存/导入夹紧）；「图片上限」与「拉取间隔」合并为同一行左右等宽对称控件（左下拉框、右全宽数字输入框，580 宽均 183×31px、520 宽均 153×31px，列距 16px，数字左对齐、可点击输入/拖动微调），说明合并为一行紧凑提示。
- **安全与配置**：WebDAV 密码仅以 Windows DPAPI 密文 `password_enc` 保存，不写明文/日志/Debug/配置备份（导入后重填）；HTTPS 用 rustls 正常校验证书且无关闭开关，`http://` 界面给出明文警告；URL 校验拒绝内嵌凭据与查询串；配置版本仍为 3，老配置缺 `webdav` 自动补默认关闭。
- **依赖与验证（v1.8.1）**：直接依赖 21→22（新增 `image 0.25.10`，启用 png/jpeg/gif/webp/bmp 解码），`Cargo.lock` 295→298（新增 `color_quant`/`gif`/`image-webp`）；`cargo fmt --all -- --check`、`cargo check --locked`、`cargo clippy --all-targets --locked -- -D warnings` 零警告；`cargo test --locked` **496 通过 / 0 失败 / 10 ignored**；`cargo build --release --locked` 成功（本机 Rust 1.97.1）；产物 `dist\BBVoxi-1.8.1.exe`，**10,820,608 字节**，SHA-256 `4A6CDA6893CE3252135AF0E86C1FAD05C335E9AB95A33923F5DDE54ACEA0A1D4`。
- **未实测项**：未做真实 Android 手机图片双向最终人工验收（文字双向已由用户真机确认；图片已做模拟服务器、真实剪贴板组件与真实 WebDAV 服务器组件联调）；未做 GUI 窗口人工验收；未用真实 API Key 在线回归 ASR。

---

## 二十三、v1.8.2 补充：界面清爽紫调精修、卡片分组与全仓审查（2026-12-24，当前实现）

> 本节是 v1.8.2 的现行状态说明；**语音识别三家协议、开关字段与请求参数没有任何变化**，§十九、§二十、§二十一、§二十二中的 ASR 实现仍为当前版本，§一～§二十中的页签/依赖数量等为历史快照，v1.8.2 界面与审查现状以本节为准。完整记录见 [界面精修与全仓审查实现报告-v1.8.2.md](./界面精修与全仓审查实现报告-v1.8.2.md) 与 [RELEASE_v1.8.2.md](./RELEASE_v1.8.2.md)。

- **不改 ASR**：千问 / 豆包 / 腾讯云识别客户端（`src/asr/`）本版零改动；配置模型不变（版本仍 3），仅 `Config::trim_text_fields` 在保存 / 导入备份时新增清理三家 `api_key` 首尾空白（避免粘贴带空格或换行的 Key 通过校验却认证失败，不影响正常 Key 内容）。
- **页签与界面结构**：四个顶部横向页签仍为「语音服务 / 识别选项 / 通用设置 / 设备互联」（第三页由「通用」改名「通用设置」）；每页按功能拆成带 `card_header` 标题的独立卡片（语音服务 3：语音服务 / 个人词典（即时热词） / 历史记录；识别选项 3：通用识别 / 千问·豆包·腾讯云专属设置 / 配置备份；通用设置 3：录音悬浮条 / 快捷键与设备 / 启动与外观；设备互联 2：局域网设备互联 / WebDAV 云端同步（不同网络））；行内「录音悬浮条」开关改名「显示悬浮条」；模型开关仍分布在「语音服务」（凭据/模型/词库）与「识别选项」（共用识别卡片 + 当前服务商专属卡片），无任何新增/删除开关项。
- **视觉精修**：全界面统一「一个主紫（浅 `#5B21B6` / 深 `#7A50EE`）+ 中性灰 + 状态色」；删除页签下三色极光渐变与统计胶囊彩色圆徽章（统计纯文字「时长 ｜ 条数 ｜ 识别」）；`main.rs` 加载 Segoe UI / Segoe UI Bold / 微软雅黑常规 / 微软雅黑粗体并注册 `bold` 真粗体字族（`ui::bold_font`）；`hud` 字族按中文字体实际加载结果拼装，缺中文字体时不再引用不存在的 `"cjk"`；说明文字精简、完整解释进悬停提示；主内容区显示 6px 细圆角可用滚动条；深色主题下 Windows 原生标题栏同步变深（新增直接依赖 `raw-window-handle 0.6.2`，原在依赖树内）；默认窗口宽 580→640（最小仍 520）。曾实现的「左侧竖排导航 + 手绘图标」第三步骨架已按主人验收意见完整撤回，无残留。
- **设备互联 WebDAV**：三颗操作按钮「测试连接 / 立即同步 / 保存配置」改为等宽三分铺满内容框（480/520/580 宽均左右贴齐内容区），协议/状态/按钮逻辑未变。
- **全仓审查去重**：新增 `src/clipboard_watcher.rs`（合并 P2P 与 WebDAV 两份几乎逐行相同的剪贴板监听线程，约 200 行，行为不变）；`config.rs` 复用 `storage::backup_bad_file` 并删除重复 `bad_backup_path`，共享函数新增 `json.bad.<pid>` 满额兜底；`webdav/sync_logic.rs` 复用 `protocol::sha256_hex`；核对 23 个直接依赖全部在用、无死代码。
- **验证（v1.8.2）**：`cargo fmt --all -- --check`、`cargo check --locked`、`cargo clippy --all-targets --locked -- -D warnings` 零警告；`cargo test --locked` **499 通过 / 0 失败 / 10 ignored**（新增卡片标题/顺序与 640 宽预算等，删除侧栏测试 1 条）；`cargo build --release --locked` 成功（Rust 1.100.1）；产物 `dist\BBVoxi-1.8.2.exe`，**10,819,072 字节**，SHA-256 `F867CC51C34CD6D8012505230C3F4ACFD57651862F31CAE004A0322ADCA15076`；`Cargo.lock` 仍 298 包（22→23 个直接依赖，新增 `raw-window-handle 0.6.2`）。
- **未实测项**：未做 GUI 弹窗人工测试（字体/卡片/深色标题栏需真机肉眼验收）；未用真实 API Key 在线回归 ASR；未复测真机手机同步（同步逻辑未改，共享监听实现由自动测试覆盖）。

---

## 二十四、v1.9.0 补充：性能统计页、日/周/月/全部时间范围与三位小数费用估算（2026-12-24，当前实现）

> 本节是 v1.9.0 的现行状态说明；**语音识别三家协议、开关字段与请求参数没有任何变化**，§十九～§二十三中的 ASR 实现与开关映射仍为当前版本，§一～§二十三中的页签/依赖/测试数量等为历史快照，v1.9.0 的页面与记账现状以本节为准。完整记录见 [性能统计与时间范围实现报告-v1.9.0.md](./性能统计与时间范围实现报告-v1.9.0.md) 与 [RELEASE_v1.9.0.md](./RELEASE_v1.9.0.md)。

- **不改 ASR**：千问 / 豆包 / 腾讯云识别客户端（`src/asr/`）本版零改动；配置结构、版本仍为 3，没有新增/删除任何识别开关项。`src/config.rs` 仅给 `Provider` 增加 `PartialOrd/Ord/Hash` 派生（统计排序/映射用）与三个只读辅助方法：`short_label()`（性能统计页短名）、`active_model(cfg)`（当前配置实际使用的模型 ID）、`secrets(cfg)`（失败脱敏用的敏感值清单）。
- **新增页签**：顶部页签 4→5，新增第五页「性能统计」（`Tab::Perf`）。页面四张卡片：①服务商使用时长与费用估算（服务商下拉 + 日/周/月/全部四段选择；四项汇总；按服务商+模型五列单行表格；可编辑每小时单价；费用固定三位小数）；②语音识别性能（默认当前服务商下拉可切全部/其它 + 日/周/月/全部；六项指标：累计/成功/失败次数、成功率、平均首次响应、平均最终响应，响应时间只算成功任务）；③麦克风状态（空闲探测不开采集流，5 类状态、当前麦克风、采样率/声道、诊断说明、录音中真实音量条与状态字、刷新重测）；④最近一次识别失败（只留最近一条，脱敏原因与中文解释建议）。
- **时间范围数据分配**：历史总计继续服务「全部」；新增 `perf.json`（`PERF_FILE_VERSION = 3`）中的 `buckets: BTreeMap<u64, Bucket>` 按 10 分钟一片（键 = Unix 秒 ÷ 600）记录最近 31 天明细，只保留有会话的时间片，写入与启动加载时清理超期桶，清理不影响历史总计。`Perf::window(TimeRange)` 对日（近 24 小时）/周（近 7 天）/月（近 30 天）按桶求和（桶与窗口起点有交集即计入，边界最多多算不到 10 分钟），对全部直接读历史总计。两张卡片时间范围相互独立、默认全部；本版之前的旧统计无时间戳只保留在「全部」中。
- **记账口径**：音频按实际提交的 16kHz 单声道样本 ÷ 16（毫秒）；测试识别计入；Esc 取消计入已提交时长与费用但不算成功/失败、不更新失败记录与响应平均；空结果算失败；提交音频前失败（凭据/麦克风/连接，0 毫秒）不建模型使用行；`record_perf_session` 从会话开始时的配置快照取 `Provider::active_model`，中途改模型不串账。费用公式 `audio_ms ÷ 3_600_000 × price_per_hour`，`format_cost` 固定三位小数（`¥0.012`）；未设价显示「未设置」不计为免费。
- **配置与数据安全**：新增独立 `%APPDATA%\BBVoxi\perf.json`，复用 `storage::atomic_write` 与 `backup_bad_file`（`.json.bad`）；不存音频、识别正文、API Key；失败原因/说明经 `sanitize_reason` / `describe_failure` 脱敏（密钥原文、Bearer、URL 签名/token 等）并翻译为中文分类；`write_lock` 串行化写盘、`data` 锁保护内存。
- **审查修复**：合计响应时间漏累加导致全部服务商平均响应显示 `—`；520 最窄窗口时间范围行溢出（固定坐标 + 自适应下拉宽度，520/580/640 三档等宽对称且右贴内容区）；取消且 0 毫秒音频留空桶；窗口模式仅列真正有使用时长的模型；死代码与 clippy 警告清理。
- **验证（v1.9.0）**：`cargo fmt --all -- --check`、`cargo check --locked`、`cargo clippy --all-targets --locked -- -D warnings` 零警告；`cargo test --locked` **548 通过 / 0 失败 / 11 ignored**（v1.8.2 为 499/10，新增 49 条，含 1 条真实麦克风探测 ignored）；`cargo build --release --locked` 成功（本机 Rust 1.100.1）；直接依赖仍 23 个无增删，`Cargo.lock` 仅 `bbvoxi` 版本号变更；产物 `dist\BBVoxi-1.9.0.exe`，**10,998,784 字节**，SHA-256 `29B475A012C471957AC25AAB987CCB4A3E7A85F2B9A7144EAA93B212C158C242`。
- **未实测项**：未做 GUI / 弹窗人工测试；未用真实 API Key 在线回归 ASR（ASR 代码零改动）；11 条 ignored 手动用例未运行；10 分钟分桶边界最多多算不到 10 分钟。

---

## 二十五、v1.9.1 补充：性能统计交互增强、系统设置页签、设备互联紧凑排版与混元品牌名（2026-12-24，当前实现）

> 本节是 v1.9.1 的现行状态说明；**语音识别三家协议、开关字段与请求参数没有任何变化**，§十九～§二十四中的 ASR 实现与开关映射仍为当前版本，§一～§二十四中的页签 / 依赖 / 测试数量与旧 stats 模块描述为历史快照，v1.9.1 的界面、性能统计、品牌名与清理现状以本节为准。完整记录见 [RELEASE_v1.9.1.md](./RELEASE_v1.9.1.md)、[版本简介](./v1.9.1-版本简介.md) 与 [实现报告](./性能统计与设备互联界面优化实现报告-v1.9.1.md)。

- **不改 ASR / 配置**：千问 / 豆包 / 混元 (腾讯云) 识别客户端（`src/asr/`）本版零改动；配置版本仍为 3，开关字段与默认值无变化；直接依赖仍 23 个无增删。`Provider::label()` 仅把腾讯的展示名改为「混元 (腾讯云)」、`short_label()` 改为「混元 Hunyuan」、识别选项页标题改为「混元专属设置」，配置序列化内部键仍为 `tencent`。
- **性能统计页（`src/perf.rs`、`src/ui.rs`）**：①两张统计卡片（服务商使用时长与费用估算 / 语音识别性能）右上角、「全部」时间按钮上方各加「全部清除」按钮 + Modal 二次确认（取消不清）；卡片一调用 `Perf::clear_usage()` 清全部服务商各模型使用时长、已填单价、累计识别条数/字数（含 10 分钟桶 `models`），卡片二调用 `Perf::clear_performance()` 清成功/失败次数、响应时间累计、分服务商性能、最近失败与桶内 `providers`，互不影响，不清历史记录/个人词典/配置；写盘失败回滚内存并提示。②卡片一四项汇总改为 **当前范围时长 / 累计识别条数 / 累计识别字数 / 预估费用**，删除「已设单价模型」「未设单价模型」两格；累计识别条数 = 成功 + 失败（Esc 取消不计），累计识别字数只累计成功识别出的字数，快捷键与测试识别都计入，随服务商筛选与日/周/月/全部统计（日周月按 10 分钟桶汇总、全部读历史总计），模型表格不额外加列。③`ModelStats` / `ModelUse` 新增 `messages`、`chars`（`serde(default)` 旧文件兼容），`normalize` 合并累加，`summarize` 输出 `total_messages`/`total_chars`（0 时长且未设价模型不参与费用/单价口径），`PERF_FILE_VERSION` 3→4；`session.rs` 成功路径经 `record_perf_session(..., char_count)` → `record_session_with_chars` 记账；旧数据没有这两项，从 v1.9.1 起累计。
- **顶部栏与页签（`src/ui.rs`）**：删除右上角统计胶囊（时长 / 条数 / 识别），只保留状态胶囊；页签「通用设置」改名「系统设置」并移到最右，顺序为 **语音服务 / 识别选项 / 设备互联 / 性能统计 / 系统设置**；音频与性能提示文案中的「通用设置」同步改为「系统设置」。
- **设备互联页（`src/ui.rs`）**：新增 `kv_pair_row`（标签列固定 92px、列距 16px、两列等宽、值超长省略并悬停全文）：本机设备区「设备名称 + 本机设备 ID」一行、「同步状态 + 监听状态」一行（监听状态精简为「监听 TCP 端口」/「未监听」，原因进悬停）；WebDAV 同步状态区「连接状态 + 最近同步时间」一行、「最近同步结果 + 最近同步内容」一行（580/520 下时间完整显示、不溢出）。设备配对区改左右两列：左「电脑生成配对码」（生成 / 显示大号 6 位码 + 剩余秒数·端口 + 重新生成配对码 / 取消等待），右「输入手机显示的配对码」（带「例如 482 719」占位提示的输入框 + 配对按钮；等待认证时显示提示 + 取消等待）。已配对设备改 `p.field` 圆角紧凑卡片：第一行状态圆点 + 设备名 + 在线/附近/离线 + 右侧「解除配对」（原地确认解除 / 取消，点取消恢复），第二行单行「设备 ID / 最近连接 / 最近地址」超长省略悬停全文。
- **清理与缺陷修复**：删除废弃 `src/stats.rs`（旧顶部栏统计，顶部胶囊删除后只写不读、与新性能统计重复且每次识别多写一次 `stats.json`）：`main.rs` 去掉 `mod stats` 与加载，`session.rs` `Shared` 去掉 `stats` 字段/参数/方法及 `run_session` 的 `stats().record`，`ui.rs`「全部清除」去掉 `stats().reset` 与旧顶部累计文案，`history.rs`/`perf.rs` 注释同步；旧 `stats.json` 不再读写。修复测试识别路径空白 bug：`ui.rs::sync_to_shared()` 写入 `shared_cfg` 前先 `trim_text_fields()`（此前粘贴带首尾空格/换行的密钥或接口地址能通过 `credentials_ready` 校验，但会话线程拿未去空白串导致测试识别连接失败；保存路径本就会 trim），并补回归测试。依赖审查：23 个直接依赖（含 windows 各项 feature）全部有使用，无未用运行时依赖；生产与测试 clippy 无 dead_code。
- **验证（v1.9.1）**：`cargo fmt --all -- --check`、`cargo check --locked`、`cargo clippy --all-targets --locked -- -D warnings` 零警告；`cargo test --locked` **550 通过 / 0 失败 / 11 ignored**；`cargo build --release --locked` 成功；配置版本仍 3；产物 `dist\BBVoxi-1.9.1.exe`，**11,011,072 字节**，SHA-256 `06A214F005F34CC8130A51CD64D014AE84EDDD44CF4BD22ABABF2A9D0D94F04C`。
- **未实测项**：未做 GUI / 弹窗人工测试；未用真实 API Key 在线回归 ASR（ASR 代码零改动）；11 条 ignored 手动用例未运行。

---

## 二十六、v1.9.2 补充：云端完整备份/恢复、字体只读映射、事件驱动重绘与历史虚拟滚动（2026-12-24，当前实现）

> 本节是 v1.9.2 的现行状态说明；**语音识别三家协议、开关字段与请求参数没有任何变化**，`src/asr/` 本版零改动，§十九～§二十五中的 ASR 实现与开关映射仍为当前版本；v1.9.2 的云端备份、字体加载、重绘调度与历史列表现状以本节为准。完整记录见 [RELEASE_v1.9.2.md](./RELEASE_v1.9.2.md)、[版本简介](./v1.9.2-版本简介.md) 与 [实现报告](./云端备份与内存GPU优化实现报告-v1.9.2.md)。

- **不改 ASR / 配置**：千问 / 豆包 / 混元 (腾讯云) 识别客户端（`src/asr/`）零改动；配置版本仍为 3，`perf.json` 结构版本仍为 4，开关字段与默认值与 v1.9.1 完全一致；直接依赖仍 23 个无增删，`Cargo.lock` 仅 `bbvoxi` 版本号变为 `1.9.2`。
- **WebDAV 云端完整备份 / 恢复备份（`src/backup.rs`、`src/history.rs`、`src/perf.rs`、`src/webdav/`、`src/ui.rs`）**：复用现有 WebDAV 设置与连接（RFC 4918 原生支持 PUT/GET/MKCOL，无需第二套 WebDAV），备份存 `{远程目录}/bbvoxi/backup.json`，与手机 XIME 的 `clipboard/current.json`、`clipboard/blobs/` 分开；格式 `bbvoxi-full-backup` v1 = 全部设置（含明文三家 API Key，导出前清空 WebDAV 明文密码与 `password_enc`）+ 历史（≤500 条）+ 性能统计（v4 落盘结构），不含 WebDAV 密码、P2P 身份/配对表与日志。`parse_full_backup` 先查 format/version 再校验配置 `normalize_imported`、`hotkey::parse` 与 `perf::validate_backup_json`；`History::replace_all` 与 `Perf::replace_from_backup_json` 持 `write_lock` 整份替换并写盘失败回滚；`WebdavService` 新增独立短线程 `backup_to_cloud`/`download_cloud_backup`（不依赖剪贴板同步开关）、快照 `cloud_op`/`cloud_result`、`pending_restore` 与 `take_pending_restore`/`clear_pending_restore`；界面 WebDAV 卡片按钮两行等宽（测试连接/立即同步；立即备份/恢复备份/保存配置），恢复前弹确认框展示摘要，确认后复用 `apply_import`（先另存 `config.before-import.json`）并整份替换历史/统计，服务器与用户名一致时保留本机 WebDAV 密码，清理性能统计页缓存；有未保存改动或未填服务器地址时拦截提示。
- **系统字体只读映射（`src/main.rs`）**：`setup_cjk_font` 改用 `map_font_file`（`CreateFileMappingW(PAGE_READONLY)` + `MapViewOfFile`，关闭句柄后视图活到进程退出）+ `load_font_data`（优先 `FontData::from_static` 的 `Cow::Borrowed`，失败退回整份读取兜底），消除 egui 0.35 对 `Cow::Owned` 字体再复制一份（约 73.4MB 私有堆）的问题；探针字体+首帧私有增量 76,128KB→860KB、工作集 82,084KB→7,452KB；字体文件、字族、外观与排版性能不变。剩余约 100MB 大头为 NVIDIA OpenGL 驱动 + eframe/egui 框架，本版不换渲染后端、不减字体。
- **事件驱动重绘（`src/main.rs`、`src/overlay.rs`、`src/ui.rs`）**：移除 `App::logic` 末尾无条件 100ms 重绘（原 10Hz 空转导致空闲 GPU 2%~3%）；托盘 `MenuEvent`/`TrayIconEvent::set_event_handler` 回调（菜单事件入 `TRAY_MENU_EVENTS`，左键只置 `TRAY_OPEN_REQUESTED`）、重复启动唤醒改后台线程阻塞等待命名事件 + `Arc<AtomicBool> wake_pending`；`schedule_repaint` 按需调度（即时逻辑帧/更新轮询 100ms/状态条到期帧/仅设备互联页 500ms）、输入事件多补一帧；悬浮条收尾帧与拖动结束用 `request_repaint_of(ROOT)` 唤醒主窗口；隐藏时保留更新轮询、托盘缺失 30 秒重试与 `pending_focus_at` 补帧。
- **历史记录虚拟滚动（`src/ui.rs`）**：`ScrollArea::show_rows`（`HISTORY_ROW_H=42.0`、`HISTORY_ROW_GAP=5.0`，测试钉住 47px 行距），只排版/绘制可见几十条；500 条中文样本 Service 页私有增量 18,372KB→3,664KB、工作集增量 30,400KB→15,476KB、字体图集 4MB→2MB、galleys 1039→53。
- **验证（v1.9.2）**：`cargo fmt --all -- --check`、`cargo check --locked`、`cargo clippy --all-targets --locked -- -D warnings` 零警告；`cargo test --locked` **561 通过 / 0 失败 / 11 ignored**（v1.9.1 为 550/11，新增 11 条）；`cargo test --release` 验证字体为 Borrowed；`cargo build --release --locked` 成功（本机 Rust 1.100.1）；产物 `dist\BBVoxi-1.9.2.exe`，**11,126,784 字节**，SHA-256 `7C613F754AD17CFB01DF33A196DF3112A62E709D89CE48B97BAAADFD746096C6`。
- **未实测项**：未做 GUI / 弹窗人工测试；未用真实 API Key 在线回归 ASR（ASR 代码零改动）；未连接真实 WebDAV 服务器做本版在线回归（用模拟 WebDAV 服务器覆盖 403→MKCOL 行为）；11 条 ignored 手动用例未运行。

---

## 二十七、v1.10.0 补充：输入模式隔离、通用插件语音快捷键与插件系统正式发布（2026-12-25，当前实现）

> 本节是 v1.10.0 的现行状态说明；**语音识别三家协议、开关字段与请求参数没有任何变化**，`src/asr/` 本版零改动，§十九～§二十六中的 ASR 实现与开关映射仍为当前版本；v1.10.0 的语音输入分流、插件系统、AI 翻译插件与界面现状以本节为准。完整记录见 [RELEASE_v1.10.0.md](./RELEASE_v1.10.0.md)、[版本简介](./v1.10.0-版本简介.md)、[插件语音输入与自定义快捷键实现报告](./插件语音输入与自定义快捷键实现报告.md)、[插件系统开发文档](./插件系统开发文档.md)。

- **不改 ASR / 配置版本**：千问 / 豆包 / 混元 (腾讯云) 识别客户端（`src/asr/`）零改动；配置版本仍为 3，`Config` 仅新增 `plugin_voice: PluginVoiceConfig { enabled, hotkey }`（`#[serde(default)]`，默认 `enabled=true`、`hotkey="win+alt"`），老配置缺少该段自动用默认值、不清空任何现有设置；`perf.json` 结构版本仍 4；直接依赖仍 23 个无增删，`Cargo.lock` 仅 `bbvoxi` 版本号变为 `1.10.0`。
- **修复随机中英文输出（`src/session.rs`、`src/hotkey.rs`）**：旧逻辑在 `run_session` 识别最终文本处无条件判断 `has_text_transform()` 并调用启用文本处理的插件，普通 `Ctrl + Win` 也被拦截；AI 翻译成功返回英文、失败/超时按协议回退中文，表现为同一快捷键时中时英。现在 `Cmd::Start(InputMode)` 在按快捷键创建会话时确定模式（`Normal` / `Plugin`），整场不变：`Normal` 永不调用任何插件、不发送 `asr_result`，只输出识别原文；`Test` 不处理；`Plugin` 走通用插件语音入口。`hotkey.rs` 新增 `VoiceMode`、`set_plugin_current` / `plugin_current`、`decide_with`（同时监听普通与插件两组组合）、`Hold.armed_mode`/`armed_combo`（整场固定）、`Hotkey::same_combo`、`validate_hotkey`、`system_reserved_hazard`、`system_shortcut_warning`。
- **通用插件语音快捷键（`src/config.rs`、`src/ui.rs`、`src/overlay.rs`）**：默认 `Win + Alt`（不绑定翻译插件 ID），位于「插件管理 → 已安装插件 → 详情 → 插件语音输入」卡片：启用开关、当前快捷键键帽与「默认组合键/自定义」徽章、修改快捷键（录制→「请按下新的组合键」→显示识别结果→校验→确认保存立即生效/取消）、恢复默认、当前使用的文本处理插件下拉框（只列已启用+兼容+声明 `text_transform`+已授权 `read_input_text`+`return_text` 的插件，单个活动插件，不自动串联）。录制期间钩子 `paused=true` 不触发语音识别；与普通语音快捷键冲突（与顺序无关）、无效组合（空/单独修饰键/无修饰键普通键）、Win+L / Ctrl+Alt+Delete 等系统保留组合及 Win+E、Win+Alt+R 等常见系统组合拒绝保存并保留原设置；写盘失败回滚；界面如实说明无法可靠检测全部系统级冲突。插件处理期间状态胶囊/托盘/悬浮条显示通用「插件处理中」（不写「翻译中」）；插件语音会话的悬浮条波形轻微偏蓝紫区分（普通悬浮条外观不变）。
- **插件系统正式版（`src/plugins/manager.rs`）**：删除全局 `has_text_transform` / `set_text_transform_enabled` / 多插件串联 `transform_text_cancelable` 及插件卡片「处理识别结果」开关、启用弹窗「启用并开启文本处理」；新增 `text_transform_candidates`、`is_text_transform_candidate`、`active_text_plugin` / `active_text_plugin_ready`、`set_active_text_plugin`（持久化 `state.json.active_text_plugin`）、`transform_text_with_plugin`（单插件调用，超时取该插件声明值）、`text_transform_timeout_of`；无可用插件或所选插件被禁用/卸载/失权时提示重新选择，不悄悄退回普通语音输入。协议 `api_version = 1`、清单字段与权限白名单不变，旧插件无需重新编译。
- **第一个正式业务插件 AI 翻译（`plugins/bbvoxi-ai-translator/` 1.0.0）**：独立 Cargo 工程（`plugin.exe` 运行时 + `settings.exe` 独立设置窗口）；OpenAI Chat Completions 兼容接口、12 种内置语言 + 自定义、固定目标/智能双向/智能语言识别 3 种模式、5 种风格 + 自定义提示词、术语表（≤200 条）、测试连接、独立「翻译测试」、DPAPI 加密密钥、不打印原文/译文/密钥；失败/超时/取消一律保留原文；`text_transform_timeout_ms = 10000`、`settings_entry = "settings.exe"`；不随主程序 exe 发布，Release 产物在工作区 `dist\plugins\bbvoxi-ai-translator\`。
- **验证（v1.10.0）**：`cargo test --bin bbvoxi` **660 passed / 0 failed / 14 ignored**（原 649 项 + 新增 11 项）；`cargo test --release --bin bbvoxi -- --ignored ai_translator` **2 passed**；`cargo clippy --bin bbvoxi --all-targets -- -D warnings` 零警告；`cargo fmt` 通过；AI 翻译插件工程单元 46 + 模拟 API 19 + 协议端到端 9 全部通过；`cargo build --release --locked` 成功（本机 Rust 1.100.1）；发布包 `dist\BBVoxi-1.10.0.exe`，大小与 SHA-256 见 [RELEASE_v1.10.0.md](./RELEASE_v1.10.0.md)。
- **未实测项**：未做 GUI 真人点击测试（详情页/快捷键录制/悬浮条）；未用真实键盘验证 `Win + Alt` / 自定义组合手感及与 Windows `Win+Alt+*` 系统冲突；未用真实麦克风 + 真实语音服务做普通/插件快速交替；未用真实翻译 API 密钥联网测试（全部本地模拟服务）；14 条 ignored 手动用例未运行。

---

## 二十八、v1.10.0 修订补充：插件管理页排版、AI 翻译插件 1.0.1 与发布同步（2026-12-25）

> 本节记录 v1.10.0 同日修订。**语音识别三家（千问 / 豆包 / 混元 (腾讯云)）协议、模型、参数、开关字段与请求构造没有任何变化**，`src/asr/` 本修订零改动；主程序配置版本仍为 3，`perf.json` 仍为 4；直接依赖仍 23 个无增删。完整描述见 [RELEASE_v1.10.0.md](./RELEASE_v1.10.0.md)、[版本简介](./v1.10.0-版本简介.md) 与 [版本历史](./版本历史.md)。

- **主界面插件管理页排版（`src/ui.rs`）**：仅 UI 排版，不改识别/插件协议/管理器接口。新增 `plugin_kv_label`（标签灰 + 值正文色、单行截断）、`plugin_meta_grid`（ID 整行 + 两列键值网格）、`plugin_permission_chip`/`plugin_permissions_row`（中文权限小标签 + 绿/灰授予状态 + 已全部授予/尚未授权/已授予 n/m）、能力/事件/权限代码中文映射与按钮宽度常量（顶部 112、状态行 76、工具行 104、危险按钮 76）；「插件管理」统计摘要右对齐垂直居中并支持窄窗换行、`plugin_notice` 改浅紫圆角提示条；「已安装插件」操作按钮分组两行（状态操作等宽一行，设置/配置目录靠左、卸载危险按钮靠右）并加细分隔线。布局测试 520/580/640 不溢出，新增提示条/摘要窄窗口用例。
- **AI 翻译插件 1.0.1（`plugins/bbvoxi-ai-translator/`）**：与 AI 模型开关无直接关联（属独立翻译插件），主要变化：①新增 `ApiConfig.disable_thinking`（默认 `true`）与「强制关闭 AI 思考」设置开关；`api.rs` 按 API 地址在 `enable_thinking:false` / `chat_template_kwargs` / `reasoning_effort:"none"` / `thinking:{"type":"disabled"}` / `reasoning:{"enabled":false}` / `think:false` / 本机组合等风格间选择，服务端 400/422 明确拒绝时降级重试并缓存成功风格，最终兜底无关闭参数的普通请求；响应 `<think>` 块剥离并检测思考内容，测试连接在仍返回思考时黄字提醒；②`validate_base_url` 支持本机/局域网内网 `http://`（`192.168.1.8:17864/v1` 等私有网段、IPv6 内网、`.local`/`.lan` 与单段主机名），公网仍强制 `https://` 并提示明文密钥风险；③插件版本号 1.0.1（`plugin.json`/`Cargo.toml`/`Cargo.lock`/`PLUGIN_VERSION`），协议与权限不变。
- **提交说明与发布同步**：`docs/版本历史.md` 规范改为提交说明第一行只写版本号（如 `1.10.0`）、详细改动放正文（普通提交也写当前目标版本号）；Tag 示例改为不带 v、Release 标题只显示 `BBVoxi <版本号>`；`main` 最新提交、Tag `1.10.0` 与 GitHub Release `1.10.0` 对齐，Release 附件为重新打包的 `BBVoxi-1.10.0.exe` 与 `bbvoxi-ai-translator-1.0.1.zip`。
- **验证（v1.10.0 最终）**：主程序 `cargo test --locked` **661 passed / 0 failed / 14 ignored**；插件 1.0.1 单元 **53** + 模拟 API **23** + 协议端到端 **9** = **85 passed**（1 个性能探针 ignored）；主程序与插件 clippy 零警告、fmt 通过；最终产物 `dist\BBVoxi-1.10.0.exe` **11,537,920 字节**，SHA-256 `EB3B19920128979B86A91FD0658D45E12250D8B68AC69770D3EF0C321B63CE98`；插件 `plugin.exe` 1,861,632 字节、`settings.exe` 7,848,448 字节。
- **未实测项**：未连接真实局域网 `192.168.1.8:17864` AI 服务或真实第三方翻译 API 做联网实测；强制关闭思考是否真正生效取决于服务端/模型（测试连接黄字提醒辅助判断）；未做真机 GUI 点击验收。

---

## 二十九、v1.10.1 补充：持久输入（Toggle）模式与单击暂停手势（2026-12-25，当前实现）

> 本节是 v1.10.1 的现行状态说明。**语音识别三家（千问 / 豆包 / 混元 (腾讯云)）协议、模型、参数、开关字段与请求构造没有任何变化**，`src/asr/` 本版零改动，§十九～§二十八中的 ASR 实现与开关映射仍为当前版本；主程序配置版本仍为 3，`perf.json` 仍为 4；直接依赖仍 23 个无增删。持久输入只走普通语音（只识别、输出原文，不调用插件），与 AI 语音模型开关/插件语音互不影响。完整记录见 [RELEASE_v1.10.1.md](./RELEASE_v1.10.1.md)、[版本简介](./v1.10.1-版本简介.md)、[持久输入与单击暂停实现报告](./持久输入与单击暂停实现报告-v1.10.1.md) 与 [版本历史](./版本历史.md)。

- **配置与手势（`src/config.rs`、`src/hotkey.rs`）**：`Config.persistent: PersistentInputConfig { enabled(默认 true), start(默认 "double:ctrl"), stop(默认 None=跟随开始键), double_tap_speed(默认 normal) }`（`#[serde(default)]` 兼容老配置，配置版本仍 3）；`DoubleTapSpeed::{Fast 0.3s, Normal 0.45s, Slow 0.6s}`；`Gesture::{DoubleTap(ModKind), SingleTap(ModKind), Combo(Hotkey)}`，配置字符串 `double:ctrl|alt|shift`、`tap:ctrl|alt|shift|win`、`combo:<组合键>`；`validate_persistent` 拒绝开始手势为单击、组合键与普通/已启用插件语音快捷键重号、系统保留/常见系统组合、暂停与开始相同；`PersistentInputConfig::normalize` 对坏开始/开始单击回退默认、坏暂停/与开始相同清成跟随；`encode_gesture`/`decode_gesture`（1/2/3 双击 Ctrl/Alt/Shift、4/5/6/7 单击 Ctrl/Alt/Shift/Win、高 16 位组合键）。
- **运行时（`decide_with_persistent`）**：双击修饰键开始（第一下放行记候选、窗口内第二下吞掉并 `Trigger::StartPersistent`；左右都认；长按/夹杂其他键作废）；持久录音中单击开始键停止；单击暂停键 Ctrl/Alt/Shift 干净短按停止（按下/松开放行；Ctrl+C/长按不误停）；**单击 Win 只在持久录音中拦截**——按下接管、干净短按松开停止并吞掉、不补发不弹开始菜单，平时按 Win 仍补发开始菜单，录音中 `Win+E` 不误停并照常补发，长按 Win 不停止；组合键 Toggle 按一下开始、松开不停、再按一下停止（含 Win 时收编 `session_win` 不补发，`toggle_triggered` 防长按重复）；`owns_win` 纳入持久组合与单击 Win；会话结束（取消/托盘停止/超时/失败）后超过 2 秒启动宽限期且 `recording=false` 时下一次按键自动校正；改键/捕捉/改设置 `reset_hold` 清状态并补发 `Stop`；Esc 取消清本地状态。
- **会话与界面（`src/session.rs`、`src/ui.rs`、`src/main.rs`）**：`Cmd::StartPersistent`、`SessionKind::Persistent`、`PERSISTENT_MAX_RECORD_SECS=600`（10 分钟自动结束并提示「持久输入最长 10 分钟，已自动结束本次录音」，腾讯 290 秒安全线照旧）；钩子 `paused=true` 且处于持久手势录制时把原始按键事件（含被吞 Win、毫秒时间戳）经无锁通道发给界面；`GestureCaptureState`/`gesture_capture_event` 识别双击/单击/组合键（暂停录制 `allow_single_tap=true` 时单击 Ctrl/Alt/Shift/Win 松开立刻产出 `SingleTap`，长按提示；开始录制不允许单击，单 Win/普通键有提示；组合键含 Win/带主键/F 键照常）；系统设置→快捷键与设备新增「持久输入」区（总开关、开始/暂停手势并排两列 + 重新录制/恢复跟随、双击速度三档分段选择、录制提示与候选确认、错误提示）；录制确认/开关/速度/恢复跟随/普通与插件快捷键变更/插件开关/导入/保存后都调用 `apply_persistent_to_hook()`；`save()` 校验并规范化、失败拦截；`main.rs` 新增 `apply_persistent_from_config` 启动解析校验、非法/冲突回退默认「双击 Ctrl」；通用页高度预算 1200→1450。
- **审查修复**：`owns_win` 未包含「暂停手势=单击 Win」导致普通/插件都不含 Win 时 Win 不被接管；单击 Win 改用钩子本地 `persistent_active` 判定避免识别中误吞 Win；开始单击型在校验/规范化/启动三处统一拒绝；`Gesture::parse` 大小写不敏感；旧双击型暂停配置兼容。
- **验证（v1.10.1）**：`cargo fmt`、`cargo clippy --all-targets --locked -- -D warnings` 零警告；`cargo test --locked` **684 passed / 0 failed / 14 ignored**（v1.10.0 为 661/14，新增 23 项）；`cargo build --release --locked` 成功（本机 Rust 1.100.1）；产物 `dist\BBVoxi-1.10.1.exe`，**11,596,288 字节**，SHA-256 `61FB4A9D4F646A389B8BAD15814AA8688777B8279E142833413C72D11071DA34`；`main`、Tag `1.10.1` 与 GitHub Release `1.10.1` 同步对齐。
- **未实测项**：未做真人真机按键验收（双击/单击手感、三档双击速度体感、JetBrains 双击 Ctrl 冲突、单击 Alt 菜单栏、Shift 连按 5 次粘滞键、单击 Win 开始菜单行为）；14 条 ignored 手动用例未运行。

---

## 三十、v1.10.2 补充：性能统计单价显示修复与界面展示文字可选中（2026-12-26，当前实现）

> 本节是 v1.10.2 的现行状态说明。**语音识别三家（千问 / 豆包 / 混元 (腾讯云)）协议、模型、参数、开关字段与请求构造没有任何变化**，`src/asr/` 与 `src/perf.rs` 本版零改动，§十九～§二十九中的 ASR 实现、开关映射与持久输入说明仍为当前版本；主程序配置版本仍为 3，`perf.json` 仍为 4；直接依赖仍 23 个无增删。本版只改 `src/ui.rs`：修复「性能统计 → 服务商使用时长与费用估算」每小时价格输入框已保存却显示「未设置」（`perf_model_table` 首次渲染按 `price_per_hour` 回填、`commit_perf_price` 写盘失败/非法输入回退输入框旧值、新增 `saved_price_text`），并把性能统计页/设备互联页/插件权限标签/状态胶囊/键帽/音量百分比等手绘展示文字改为可拖选复制（新增 `selectable_galley`，沿用原 galley 的字体/颜色/截断与位置，排版不变；悬停响应保持只感应悬停不挡拖选）。完整记录见 [RELEASE_v1.10.2.md](./RELEASE_v1.10.2.md)、[版本简介](./v1.10.2-版本简介.md)、[修复报告](./性能统计单价显示与界面文字可选中修复报告-v1.10.2.md) 与 [版本历史](./版本历史.md)。
>
> - **验证（v1.10.2）**：`cargo fmt --check`、`cargo clippy --all-targets --locked -- -D warnings` 零警告；`cargo test --locked` **688 passed / 0 failed / 14 ignored**（v1.10.1 为 684/14，新增 4 项回归测试：重启后点击性能统计页签单价回填、输入 0.7 点保存→重载显示 0.7 与 `¥0.700`、性能统计/历史/设备互联/系统设置文字拖选复制、插件权限标签与插件名拖选复制）；`cargo build --release --locked` 成功（本机 Rust 1.100.1）；产物 `dist\BBVoxi-1.10.2.exe`，**11,597,312 字节**，SHA-256 `DC66A60A44F87E6541C21D96C9E5E34190747C2C59FE2059120597F4BE99C520`；`main`、Tag `1.10.2` 与 GitHub Release `1.10.2` 同步对齐。
> - **未实测项**：未做真机 GUI 人工点击验收（选中高亮观感、拖选手感与悬停提示需主人打开软件确认）；被省略号截断的文字复制到的是截断后的文本；按钮/页签/开关等控件文字不作为可选文本；14 条 ignored 手动用例未运行。

---

## 三十一、v1.10.3 补充：护眼主题与第一批皮肤、宿主层冲突修复（2026-12-28，当前实现）

> 本节是 v1.10.3 的现行状态说明。**语音识别三家（千问 / 豆包 / 混元 (腾讯云)）协议、模型、参数、开关字段与请求构造没有任何变化**，`src/asr/`、`src/perf.rs`、`src/session.rs` 本版零改动；§十九～§三十 中的 ASR 实现与开关映射仍为当前版本。主程序配置版本仍为 3（`CURRENT_VERSION = 3`），`perf.json` 仍为 4（`PERF_FILE_VERSION = 4`）；直接依赖仍 23 个无增删；AI 翻译插件仍为 1.0.1。

- **新增三款护眼浅色（只改界面配色，不改识别选项）**：`ThemeMode` 新增 `LightBlue`（`"light_blue"`）/`Beige`（`"beige"`）/`LightGreen`（`"light_green"`），原有 `"system"/"light"/"dark"` 不变（`light` 在界面显示为「浅紫」）；「系统设置 → 启动与外观 → 界面主题」用 2×3 色板选择，点一下调原有 `apply_theme_now` 立即生效并写盘（`theme_disk_copy` 只保存主题字段）。模型专属开关页的「上下文提示词 / 取最近 N 条（`number_field` 全宽）/ 拾音模式 / 停顿断句 / 敏感词」等控件只是按统一 76px 标签列、12/13px 字号和净间距重新排版，默认值、启用/置灰条件与请求映射完全不变。
- **快捷键相关边界（`src/ui.rs`）**：普通语音 `Ctrl + Win`、插件语音 `Win + Alt` 和持久输入手势的钩子判定逻辑不变（`src/hotkey.rs` 生产代码零改动）。本版在 UI 层补上插件快捷键改键保存/候选检查/开启总开关与持久手势的交叉冲突校验，并在 `discard_changes` 中同步恢复持久钩子——只影响快捷键设置是否允许保存/开启，不改变任何 ASR 请求内容；持久输入仍只走普通语音、只输出识别原文、不调用插件。
- **配置抢救增强（`src/config.rs`）**：本机 `config.json` 单字段类型损坏时逐叶子试装保留合法设置，不再清空本机 WebDAV 密码密文；所有原有 ASR 字段（`provider`、`qwen.*`、`doubao.*`、`tencent.*`、各识别选项开关）走与正常读取一致的 `normalize_*` / `migrate` / `trim_text_fields` 后处理，不会绕过参数归一化。
- **验证（v1.10.3）**：`cargo fmt --all -- --check` 通过；`cargo clippy --all-targets --locked -- -D warnings` 零警告；`cargo test --locked` **704 passed / 0 failed / 14 ignored**（v1.10.2 为 688/14，净增 16 项回归测试，含主题 WCAG 对比度、色板网格点击、持久钩子回滚与插件/持久手势冲突拦截）；`cargo build --release --locked` 成功（本机 Rust 1.100.1）；本地产物 `dist\BBVoxi.exe`（发布与打包统一固定命名，不带版本号后缀），**11,621,376 字节**，SHA-256 `FE1CF33EF085390FDC887B1D125775B0FFBDC43B4091AC5638D97F1F889D44F1`；`main`、Tag `1.10.3` 与 GitHub Release `1.10.3` 同步对齐。详见 [RELEASE_v1.10.3.md](./RELEASE_v1.10.3.md)、[版本简介](./v1.10.3-版本简介.md) 与 [实现报告](./护眼主题与排版皮肤及稳定性优化实现报告-v1.10.3.md)。
- **降级提醒与未实测项**：选了新主题（`light_blue`/`beige`/`light_green`）后若退回 ≤1.10.2 旧版，旧版 serde 不认识新主题名会判配置解析失败走旧抢救逻辑（降级前请先切回浅紫/深色）；未做真机 GUI 人工点击验收与真实 API Key 在线识别回归（本版 ASR 零改动）；14 条 ignored 手动用例未运行。

---

## 三十二、v1.10.4 补充：ASR 核心优化与稳定性（2026-12-29，当前实现）

> 本节是 v1.10.4 的现行状态说明。三家（千问 / 豆包 / 混元 (腾讯云)）的认证方式、接口地址、模型名、请求参数、功能开关字段与界面开关映射**均未改变**；§十九～§三十一 中的开关协议与参数映射继续有效。主程序配置版本仍为 3（`CURRENT_VERSION = 3`），`perf.json` 仍为 4，`history.json` 格式不变；直接依赖 23→24，仅新增 `webpki-roots = "0.26"`（与 `tokio-tungstenite` 已锁定的 Mozilla 根证书库同版本，用于共享 TLS `ClientConfig`）；AI 翻译插件仍为 1.0.1（协议 `api_version = 1` 不变）。完整记录见 [RELEASE_v1.10.4.md](./RELEASE_v1.10.4.md)、[版本简介](./v1.10.4-版本简介.md)、[ASR性能优化与稳定性修复实现报告-v1.10.4.md](./ASR性能优化与稳定性修复实现报告-v1.10.4.md) 与 [版本历史](./版本历史.md)。

- **豆包 50ms 分帧与音频 JSON 直拼（`src/audio.rs`、`src/session.rs`、`src/asr/doubao.rs`）**：新增 `DOUBAO_FRAME_SAMPLES = 800`（16kHz 单声道 × 50ms），豆包会话采集/发送使用 800 采样帧；千问/腾讯继续 `FRAME_SAMPLES = 1600`（100ms）。采集队列容量按样本固定约 16 秒（豆包 320 帧、其他 160 帧），收尾补发节奏按服务商帧长 50ms/100ms 计算；豆包 `audio_messages` 直接拼装合法 JSON 文本（字段均为安全 ASCII：事件名、UUID、Base64），省去 `serde_json::Value` 中间树与二次序列化复制，空帧仍不发送。豆包 50ms 仍在官方建议的 20～100ms 分包区间内，不改变模型/延迟档位/参数映射。
- **千问 WebSocket 串行复用与 TLS 启动优化（`src/asr/mod.rs`、`src/session.rs`、`Cargo.toml`）**：按官方 `task-finished` 后新 `task_id` 同连接串行复用协议，在常驻会话 worker 本地保留单条健康空闲连接（`ReusableQwenConn`，不引入全局池或后台清理线程）；复用前校验服务商/地址/API Key/模型、45 秒空闲上限、reader/队列/`peer_closed` 状态，并重建全新 `Qwen` 后端与 `Transcript`。`Qwen.finished_at` 以实际解析到 `task-finished` 时的单调时钟 `Instant` 为起点，插件处理等耗时导致超 45 秒时丢弃旧连接重新建连。新增 `peer_closed` 永久标记：收到服务端 Close（含队列清理遇到 Close）立即禁止复用，`prepare_for_reuse` / `is_usable_at` 双重检查。进程级共享 `rustls::ClientConfig`（`OnceLock<Arc<ClientConfig>>`，复用根证书构建与 rustls 会话票据缓存；仅复用客户端配置与票据缓存，不复用 TCP/TLS/WebSocket 连接），连接启用 `TCP_NODELAY`（`disable_nagle=true`）；新增直接依赖 `webpki-roots = "0.26"`。
- **WebSocket Close 帧回执竞态修复（`src/asr/mod.rs`）**：`WsConn::recv()` 读到 Close 先暂存到 `pending_close` 再发送/刷新回执；若回执期间外层 future 被取消，下次 `recv()` 会补发回执并交付同一 Close 帧；`flush_close_reply()` 仅 flush 已排队的 Close 应答且可重入，仍受 `SEND_TIMEOUT` 5 秒上限约束，不增加等待、不影响 Stop/Cancel 优先级；新增本地真实 WebSocket 生命周期测试覆盖正常/异常关闭、`pending_live` 取消与 Stop/Cancel 响应。
- **程序退出取消与尾帧竞态（`src/session.rs`）**：命令通道关闭（程序退出/worker 停止）在实时录音循环、尾帧等待、最终等待、收尾 `drain_pending_commands`、插件处理中均按取消处理，停止采集、丢弃连接、不交付文字/剪贴板/历史；会话尾帧等待上限由 300ms 调整为 400ms（覆盖采集线程 50ms 轮询 + `TAIL_WAIT_BEFORE_DROP` 300ms + 50ms 余量），避免无回调设备上会话先丢弃接收端导致尾帧丢失；新增 `closed_command_channel_is_treated_as_shutdown_cancel` 测试。
- **实时输入/会话与后台持久化（`src/session.rs`、`src/history.rs`、`src/perf.rs`）**：连续中间结果先入 `pending_live` 合并、等已排队识别消息处理完仅同步一次屏幕，主循环 `biased` 优先响应 Stop/Cancel；历史与性能统计通知常驻后台写盘线程、dirty 失败保留重试、临时文件原子替换、清空/恢复替换与写盘共用 `write_lock`；Close 帧发送与写盘移出文字交付关键路径。`src/injector.rs` 生产 SendInput 批大小定型 `BATCH_UNITS = 64` UTF-16 单元（首批 59/后续 64，退格同口径），`src/typer.rs` 增加无 `\r` 快速路径、`diff_ignoring_cr`、`truncate_sent_by_units` 与缓冲复用，`Transcript::display_text` 双指针归并；新增测试专用 `src/bench.rs`（含 ignored 真实 SendInput 16/32/64 对比基准）。
- **Bug/安全修复与验证（v1.10.4）**：插件文本处理返回空串/纯空白/非法结构按失败回退原文（不再吞识别原文）；自动更新强制有效 64 位十六进制 SHA-256（缺失/非 sha256/格式非法/不一致均删包拒绝安装并提示手动下载）。`cargo test --all-targets` / `cargo test --locked` **769 passed / 0 failed / 21 ignored**（v1.10.3 为 704/14，净增 65 项；ignored 增加为新增真实桌面基准/探针，默认不运行）；`cargo clippy --all-targets -- -D warnings` 零警告；`cargo test --release --no-run` 通过；本地产物 `dist\BBVoxi.exe`（固定名称）11,643,904 字节，SHA-256 `0F132AC5F6487330988A473087DBD7EFE7E5A27B612A58A1A44289BF6AA366D6`；AI 翻译插件未改动，沿用 **85 passed / 0 failed / 1 ignored**。
- **未实测项与降级**：未运行 ignored 的真实桌面 SendInput 基准、真实麦克风/联网探针；未做真实 ASR 服务端长时间压测与真机 GUI 验收；千问连接复用/45 秒过期/Close 禁止复用均由本地 `127.0.0.1` Mock WebSocket 与纯逻辑测试验证。本版未新增配置枚举或存储格式，可正常退回 1.10.3；仓库 `cargo fmt --check` 存在历史遗留差异（非本版引入，本版新增/修改代码已按 rustfmt 格式化）。

---

## 三十三、v1.10.5 补充：双版本发布与自动更新系统（2026-12-30，当前实现）

> 本节是 v1.10.5 的现行状态说明。本版**不改动任何语音识别协议、模型、参数、开关字段、端点或请求构造**：`src/asr/`、`src/audio.rs`、`src/session.rs`、`src/hotkey.rs`、`src/config.rs` 等 ASR 相关源码零改动；§十九～§三十二 中的模型开关映射与参数结论继续有效。主程序配置版本仍为 3（`CURRENT_VERSION = 3`），`perf.json` 仍为 4，`history.json` 格式不变；直接依赖仍 24 个无增删；AI 翻译插件仍为 1.0.1（协议 `api_version = 1` 不变）。完整记录见 [RELEASE_v1.10.5.md](./RELEASE_v1.10.5.md)、[版本简介](./v1.10.5-版本简介.md)、[双版本更新系统实现与审查报告-v1.10.5.md](./双版本更新系统实现与审查报告-v1.10.5.md) 与 [版本历史](./版本历史.md)。

- **发行类型与双资产（`src/update.rs`、`src/ui.rs`）**：新增 `ReleaseKind::{Portable, Installed}`，按 exe 同目录 `BBVoxi.install` 标记识别（不靠路径猜、无需管理员、不改 `%APPDATA%\BBVoxi`）；便携版只下载 `BBVoxi.exe`（兼容旧命名与单 exe 兜底），安装版只下载 `BBVoxi-Setup.exe`（缺失明确报错不回退便携版）；两版共享强制 SHA-256 校验与同一版本号/Release/更新说明。UI 更新弹窗与底栏按类型显示流程说明/已就绪/状态文案，用户无需手动选择版本。
- **便携版更新保持原样**：下载到 exe 同目录 `BBVoxi-<版本>.new.exe`、`precheck_dir`、强制 SHA-256、原子备份 `BBVoxi.bak.exe`、`self-replace`、`--updated --settings` 重启与 500ms 存活检查/失败回滚全部不变。
- **安装版更新（`installer/BBVoxi.iss`、`src/main.rs`、`src/ui.rs`）**：下载到 `%TEMP%\BBVoxi\BBVoxi-Setup-<版本>.exe` 校验后，UI 只记录重启请求；main 二次确认无录音/识别/未保存改动后同步启动静默安装程序（`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /UPDATEMODE=1 /RESTARTAPP=1 /OLDPID=<pid>`），启动失败留在旧版并中文报错；成功后 main 落盘、关闭 P2P/WebDAV/插件、析构托盘并退出；安装程序等待旧进程对象退出与单实例互斥量释放（超时安全中止）、`PrepareToInstall` 探测 EXE 可写（重试 15 秒）并原子备份 `BBVoxi.exe.rollback`（失败中止）、成功清理备份/失败仅在恢复成功时删除备份、`[Run]` 安装完成后拉起新版；安装版绝不调用 `self_replace`；默认安装到 `%LOCALAPPDATA%\Programs\BBVoxi`，无需管理员权限，升级保留自定义安装目录与 `{app}\plugins`，卸载只清理程序文件/标记/快捷方式/程序插件目录/匹配的启动项，绝不删除 `%APPDATA%\BBVoxi` 用户数据（API Key/WebDAV/P2P/历史/性能/插件配置均保留）。启动清理 `%TEMP%\BBVoxi\BBVoxi-Setup-*.exe`。
- **CI/文档/验证（v1.10.5）**：`.github/workflows/release-windows.yml` 固定 Rust 1.92.0，同一构建同时产出 `BBVoxi.exe` 与 Inno Setup 安装包 `BBVoxi-Setup.exe` 并在同一 Release 上传（GitHub 为两个资产分别生成 SHA-256 digest）；`src/clipboard_sync/shared_echo.rs` 仅抽出 `echo_matches` 纯函数修复并行测试污染，生产回调逻辑不变。`cargo test --locked` **786 passed / 0 failed / 21 ignored**、`cargo clippy --all-targets --locked -- -D warnings` 零警告、修改 Rust 文件 `rustfmt --check` 通过、`cargo build --release --locked` 成功、Inno Setup 6.7.3 本地编译 `/DAppVersion=1.10.5` 成功；本地产物 `dist\BBVoxi.exe` 11,659,776 字节 SHA-256 `82D117BC7FB27E16AE63E41A8986B2BC16D3D6FE4088DCDC491383A8017AC0E8`，`dist\BBVoxi-Setup.exe` 6,038,576 字节 SHA-256 `A6CFBD7FB3D07443A04181A9DF2599A9D0178A0A56C61AB4DE130E610A583FE8`。
- **未实测项与兼容**：未执行真实 GUI/安装/覆盖安装/卸载/桌面交互/真实麦克风/真实 SendInput/前台窗口文字输入测试；Inno Setup 的 Win32 外部调用仅编译与静态检查验证，需真实桌面环境最终验收；≤1.10.2 老客户端面对双 EXE Release 需手动升级（1.10.3/1.10.4 仍精确匹配 `BBVoxi.exe`）；安装版静默内部失败可能不弹窗（旧 EXE 保留/备份可恢复），断电/强杀无自动恢复标记，临时安装包在安装程序未退出时可能留到下次启动清理。

---

## 三十四、v1.10.6 补充：UI P0+P1 精修与插件 UI Bug 修复（2026-12-30）

> 本节为 v1.10.6 历史状态说明。本版**不改动任何语音识别协议、模型、参数、开关字段、端点或请求构造**：`src/asr/`、`src/audio.rs`、`src/session.rs`、`src/hotkey.rs`、`src/config.rs`、`src/overlay.rs`、`src/plugins/manager.rs` 等源码零改动；§十九～§三十三 中的模型开关映射与双版本更新结论继续有效。配置版本仍为 3，`perf.json` 仍为 4，`history.json` 格式不变，直接依赖仍 24 个无增删，AI 翻译插件版本仍 1.0.1（源码修复 4 处 UI Bug，未重打插件 zip）。完整记录见 [RELEASE_v1.10.6.md](./RELEASE_v1.10.6.md)、[版本简介](./v1.10.6-版本简介.md)、[实现报告](./UI精修与插件Bug修复实现报告-v1.10.6.md) 与 [版本历史](./版本历史.md)。

- **UI 精修（`src/ui.rs`）**：五套主题升级 v2 色板并新增 `ok_bg`/`warn_bg`/`danger_bg`/`toggle_off`；修复浅绿/米白撞色、浅色护眼主题表面明度反转及浅紫警告胶囊混色发灰；`R_CARD=12`/`R_CTRL=8`/`R_INNER=6` 四档圆角收敛；`secondary_button`/`soft_danger_button` 居中绘字、禁用危险按钮不透明中性灰；`toggle_glyph` 关闭态采用 `toggle_off`；`tabs_bar` 高 `30→32px` 并下移短线；10 处弹窗应用 `modal_frame`、调整更新完成/关窗按钮层级、插件弹窗补回中文能力/权限映射、导入/云端恢复改两列摘要网格并给云端恢复补充明文密钥提醒；历史空态改凹槽引导卡。左上角 Logo、6 页签结构与卡片归属、KPI 15px/`cell_h=72`/「累计」文案完全不变。
- **标题栏与插件 Bug 修复**：`src/main.rs` 新增 Win11 `DWMWA_CAPTION_COLOR`/`DWMWA_TEXT_COLOR`（属性 35/36）与 `titlebar_state` 三元组缓存；`plugins/bbvoxi-ai-translator/src/ui.rs` 修复双弹窗首帧关闭、`toggle_row` 整行点击、`warn_fg_color = p.warn` 与粗体字族兜底。
- **验证**：`rustfmt --check`（改动 Rust 文件）通过，主程序与插件 `clippy -D warnings` 零警告；主程序 `cargo test --locked` **793 passed / 0 failed / 21 ignored**，插件 **87 passed / 0 failed / 1 ignored**；本地产物 `dist\BBVoxi.exe` 11,679,232 字节 SHA-256 `7D5A47959E2EED895ACB01CF5B1B13F96F6B1F6309271ABFE53EBBFDAF556182`，`dist\BBVoxi-Setup.exe` 6,043,452 字节 SHA-256 `3E3D06B4ED23C409D7D41F6C10C4D91C05751486110D74CDFFD8AF1F222ABE12`（PE `1.10.6`）。未执行真实 GUI/安装/卸载/麦克风/SendInput 测试。

---

## 三十五、v1.10.7 补充：单测误覆盖真实配置 Bug 修复与滚动快照保护（2026-12-30）

> 本节为 v1.10.7 历史状态说明。本版**不改动任何语音识别协议、模型、参数、开关字段、端点或请求构造**：`src/asr/`、`src/audio.rs`、`src/session.rs`、`src/hotkey.rs`、`src/overlay.rs`、`src/plugins/`、`plugins/` 等源码零改动；§十九～§三十四 中的模型开关映射、UI 精修与双版本更新结论继续有效。配置版本仍为 3，`perf.json` 仍为 4，`history.json` 格式不变，直接依赖仍 24 个无增删，AI 翻译插件版本仍 1.0.1。完整记录见 [RELEASE_v1.10.7.md](./RELEASE_v1.10.7.md)、[版本简介](./v1.10.7-版本简介.md)、[根因审查与修复报告](./配置丢失根因审查与修复报告-v1.10.7.md) 与 [版本历史](./版本历史.md)。

- **根因**：`installer/BBVoxi.iss` 从不触碰 `%APPDATA%\BBVoxi`；v1.10.2 引入的单测 `price_entered_in_input_persists_and_shows_after_restart`（`src/ui.rs`）以 `Config::default()` 构造 `SettingsApp` 却只隔离了 `perf.json`，模拟点击底部「保存」时直接覆盖了真实的 `%APPDATA%\BBVoxi\config.json`。
- **修复与加固**：`storage::data_dir()`（`src/storage.rs`）与 `backup::default_path()`（`src/backup.rs`）加入 `if cfg!(test)` 硬拦截（零额外警告）；`SettingsApp` 新增 `config_path` 注入并将全部 10 处写盘点收口至 `persist_config` / `before_import_backup_path` / `save_config_to_opt`；修复相关测试并新增 4 项回归测试；`Config::save_to`（`src/config.rs`）在凭据/WebDAV 改动或清空前原子保留 `config.prev.json` 滚动快照（规避 DPAPI 随机盐误判，清空前备份失败中止覆盖），`load_from` 空配置且存在快照时写日志提示。
- **验证**：`rustfmt --check`（改动 4 文件）通过，`cargo clippy --all-targets --locked -- -D warnings` 零警告；`cargo test --locked` **797 passed / 0 failed / 21 ignored**（零警告），测试前后真实 `%APPDATA%\BBVoxi\config.json` SHA-256 与修改时间不变；本地产物 `dist\BBVoxi.exe` 11,740,160 字节 SHA-256 `B492CF0CE80321282290B5DF2575B6CF0B5F2D642B3EFD8024AFF075270CA1ED`，`dist\BBVoxi-Setup.exe` 6,052,647 字节 SHA-256 `E7416A90695CA33BCC7955F9C92177D38F8F1056AEE11119F3AD237BCCA2933E`（PE `1.10.7`）。未执行真实 GUI/安装/卸载/麦克风/SendInput 测试。

---

## 三十六、v1.11.0 补充：新增千问 4.0 流式模型、润色调节与双接口地址隔离（2026-12-31，当前实现）

> 本节是 v1.11.0 的现行千问配置与参数状态说明。配置版本仍为 3（新增字段均为 `#[serde(default)]` 纯增量兼容），`perf.json` 仍为 4，`history.json` 格式不变，直接依赖仍 24 个无增删，AI 翻译插件版本仍 1.0.1。完整记录见 [RELEASE_v1.11.0.md](./RELEASE_v1.11.0.md)、[版本简介](./v1.11.0-版本简介.md)、[实现报告](./千问4.0流式模型接入与双地址隔离实现报告-v1.11.0.md) 与 [版本历史](./版本历史.md)。

- **模型预设与能力矩阵（`src/config.rs`）**：`QWEN_MODELS` 新增第 3 项 `qwen-audio-4-asr-streaming`（流式识别 4.0），默认仍保持 `qwen-audio-3.1-asr-flash-streaming`。新增 `qwen_model_is_4_streaming`（同时含 `qwen-audio-4` 与 `streaming`，排除非流式 HTTP 版 `qwen-audio-4-asr`）以及能力判断函数：
  - `vad_model` / `keep_dialect`：3.1 系列 + 4.0 流式版；
  - `input.context` / `continue-task`：3.1 系列 + `message` + 4.0 流式版；
  - `intermediate_result_enabled`：`message` + 4.0 流式版（4.0 官方默认 `false`，跟随「实时输入」显式发送）；
  - `disfluency_removal_enabled`：`message` + 4.0 流式版（跟随「口语顺滑」）；
  - `smooth_level` / `smooth_prompt`：仅 4.0 流式版且「口语顺滑」开启时生效，**严格互斥**（非空白 `smooth_prompt` 优先且绝不同时发 `smooth_level`；`0` 或越界归零不传）；
  - `special_word_filter`：维持非 `message` 模型发送（待实机进一步确认）；
  - 暂不接入：`speaker_diarization_enabled`（邀测且与润色互斥）、`vocabulary_id` 以及未在 4.0 流式参数表实锤的标点开关 / ITN / `language_hints`。
- **双接口地址隔离（`src/config.rs`、`src/asr/mod.rs`、`src/ui.rs`）**：`base_url` 绑定两个 3.1 模型与旧/自定义模型（默认 `wss://dashscope.aliyuncs.com/api-ws/v1/inference`）；新增独立 `base_url_v4`（**默认留空**，专供 4.0 填写百炼业务空间专属域名如 `wss://{WorkspaceId}.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference`，无需 `X-DashScope-WorkSpace` 头，纳入 `Provider::secrets()` 脱敏清单）；`request_spec()` 与 `QwenIdentity` 统一改用 `active_url()`；`url_is_qwen_public_host()` 精确匹配主机名并修复大写 `WSS://` 漏判 Bug。
- **验证**：`rustfmt` 对齐、`cargo clippy --all-targets --locked -- -D warnings` 零警告、`cargo test --locked --quiet` **800 passed / 0 failed / 21 ignored**（真实 `%APPDATA%\BBVoxi\config.json` SHA-256 与修改时间不变）；`dist\BBVoxi.exe` 11,755,008 字节 SHA-256 `F1CB2D10B0E2D0403617BC5AAC4DA9AD4817308F1DB30FE64A09DD2C98BE5D13`，`dist\BBVoxi-Setup.exe` 6,054,895 字节 SHA-256 `6342B22972B09485F721A3B0F001A6F6302CAEAD0B0A8D4395EED449D6FA7A59`（PE `1.11.0`）。未执行真实 GUI/安装/卸载/麦克风/SendInput 测试。
