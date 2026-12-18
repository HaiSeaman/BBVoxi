# BBVoxi 1.5.0 版本发布说明

> **Release: BBVoxi 1.5.0 — 千问双模型可选 · 三家协议校准 · 修复实际无效的开关 · Windows 自动发布**
> 发布日期：2026-12-19 ｜ 状态：稳定版（Stable） ｜ 上一版本：[1.4.1](./RELEASE_v1.4.1.md) ｜ 版本索引：[版本历史](./版本历史.md)

---

## 1. 一句话定位

**Windows 端按住即说、边说边出字的语音输入法；本版把千问 3.1 的流式/整句模型做成下拉可选，并对照官方文档重校了千问、豆包、腾讯三家协议。**

---

## 2. 包信息

| 项 | 值 |
|---|---|
| 文件名 | `BBVoxi-1.5.0.exe` |
| 下载地址 | https://github.com/HaiSeaman/BBVoxi/releases/download/1.5.0/BBVoxi-1.5.0.exe |
| 大小 | **8,801,792 字节（约 8.39 MB）** |
| SHA-256 | `C57BBA377F769523E90082F537E07424C82ED20D8D808BA0C4EC291C226A38A6` |
| 编译目标 | `x86_64-pc-windows-msvc`, `release` |
| 构建方式 | GitHub Actions（`windows-latest` 原生编译，`--locked`） |
| 发布方式 | 推送不带 `v` 的版本标签 `1.5.0` 自动创建 Release 并上传 exe |
| 版本号约定 | Tag / Release / `Cargo.toml` 均为 `1.5.0`，界面左下角显示 `v1.5.0` |

校验下载完整性（PowerShell）：

```powershell
Get-FileHash .\BBVoxi-1.5.0.exe -Algorithm SHA256
```

期望值：`C57BBA377F769523E90082F537E07424C82ED20D8D808BA0C4EC291C226A38A6`

---

## 3. 本版重点

### 3.1 千问：流式 / 整句双模型下拉 + 自定义模型

「语音服务 → 千问」的模型输入框改为下拉框，可直接选择：

- `qwen-audio-3.1-asr-flash-streaming`：流式模型，边说边出字（默认）
- `qwen-audio-3.1-asr-flash-message`：整句模型，更稳定，支持「口语顺滑 / 去语气词」
- **自定义模型…**：可选后填写其他同协议模型名，例如
  `qwen-audio-3.0-asr-flash-streaming`、`fun-asr-realtime`

同时按官方文档区分两种模型的参数，不再“一股脑全传”：

| 参数 / 能力 | 3.1 streaming | 3.1 message | 自定义 |
|---|---|---|---|
| `vad_model = near_meeting_16k` | ✅ | ✅ | 仅 3.1 系列 |
| `heartbeat = true` | ✅ | ✅ | Qwen-Audio / Fun-ASR |
| `intermediate_result_enabled` | 不传 | ✅ `true` | 不传 |
| `disfluency_removal_enabled` | 不传 | 跟随「口语顺滑」 | 不传 |
| `semantic_punctuation_enabled` | 不传 | 不传 | 仅 Paraformer 模型 |
| `vocabulary` + `input.context` | ✅ | ✅ | 仅 Qwen-Audio |
| `language_hints` | ✅ | ✅ | Qwen-Audio / Fun-ASR |

其他千问修复：

- 移除流式模型不支持的 `semantic_punctuation_enabled`、`disfluency_removal_enabled`、`intermediate_result_enabled` 误传。
- 整句模型显式开启 `intermediate_result_enabled = true`，去语气词开关才真实生效。
- 接入 `language_hints`（支持 zh / en / ja / ko / fr / de / ru / es，粤语继续自动检测）。
- 热词上下文按官方单轮 400 字符上限截断并记录日志；即时热词限制最多 2000 个。
- 3.0 自定义流式模型不再下发仅 3.1 支持的 `vad_model`。

### 3.2 豆包：协议字段校正

- **个人词典修复**：热词路径由 `request.context` 改为官方 2.0 要求的
  `request.corpus.context`，此前写在错误位置导致不生效。
- **识别语言修复**：语言字段由 `request.language` 改为 `audio.language`；选定语言仍会自动切换到 `bigmodel_nostream` 整句端点。
- 请求头补上必选的 `X-Api-Request-Id`（保留 `X-Api-Connect-Id` 兼容旧示例）。
- 移除官方 WebSocket 协议中不存在的 `StreamMode` 字段，模式由端点和 `enable_nonstream` 决定。
- 修复同一帧同时返回“新定稿 + 下一句中间结果”时丢失中间结果的问题，英文分句自动补空格。

### 3.3 腾讯云：引擎改名、热词与语言引擎

- 默认引擎 `Hy-ASR-3.0-preview` 更新为官方新名称 **`Hy-ASR`**（官方 2026-12-14 改名）。
- 接入临时热词表 **`hotword_list`**：个人词典直接生效，支持权重、128 个上限、非法字符过滤与 URL 编码。
- 补齐 `16k_fr` / `16k_de` / `16k_es` 语言引擎；仅俄语无实时引擎、继续明确报错。
- `filter_modal`（口语顺滑）/ `convert_num_mode` / `filter_dirty` / `filter_punc` 仅对 `16k_zh*` / `8k_zh*` 中文普通话系引擎下发；默认 `Hy-ASR` 不再假装支持口语顺滑。
- 修正“60 秒上限、服务端踢人”的错误文案：`Hy-ASR` 支持 5 分钟内、16k 单声道 PCM；60 秒只是默认强制断句阈值。

### 3.4 界面与开关行为

- 「自动添加标点」「口语顺滑」现在按“服务商 + 模型/引擎”动态启用或禁用，并说明原因，不再出现看起来能拨、实际不接线的开关。
- 更新识别语言、个人词典、Tencent 引擎等提示文案，与官方文档一致。
- 配置版本升级到 **v4**：自动迁移腾讯旧引擎名 `Hy-ASR-3.0-preview → Hy-ASR`；原有自定义模型名与引擎名保持不动。
- 定稿日志改为只记录句子编号与字数，不再把识别文本全文写入日志。

### 3.5 自动构建与发布

新增 `.github/workflows/release-windows.yml`：

- 仅在推送数字开头的版本标签时触发（如 `1.3`、`1.4.0`、`1.5.0`），不使用 `v*`。
- 在 `windows-latest` 上原生编译 `x86_64-pc-windows-msvc` 的 `.exe`。
- 使用 `GITHUB_TOKEN` 自动创建/更新 Release，并上传 `BBVoxi-<标签>.exe`。

---

## 4. 升级说明

- **1.4.1 及以上版本**：可在设置窗底部点「检查更新」自动升级到 1.5.0。
- **1.4.0 及更早版本**：请手动下载 `BBVoxi-1.5.0.exe` 覆盖旧 exe（配置自动兼容）。
- 首次启动会自动执行配置迁移（版本 3 → 4）；请确认腾讯默认引擎已变为 `Hy-ASR`。
- 千问默认模型仍为 `qwen-audio-3.1-asr-flash-streaming`；如需去语气词，可在模型下拉中切换到 `qwen-audio-3.1-asr-flash-message`。

---

## 5. 验证与测试

- Windows 交叉类型检查（`cargo check --locked --tests --target x86_64-pc-windows-gnu`）通过。
- Clippy 无告警。
- 单元测试：**248 项通过，0 项失败，7 项手动/真机用例忽略**；本版新增并更新了千问模型能力、message 模型参数、豆包热词与同帧定稿解析、腾讯热词编码、腾讯引擎迁移等测试。
- 本版发布包由 GitHub Actions 在 `windows-latest` 上实际构建并上传；本环境未使用三方真实 API Key 做线上语音调用。

---

## 6. 相关文档

- [README](../README.md)
- [版本历史](./版本历史.md)
- [上一版本 1.4.1 发布说明](./RELEASE_v1.4.1.md)
- [GitHub Releases](https://github.com/HaiSeaman/BBVoxi/releases)
