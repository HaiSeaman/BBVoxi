# GitHub Release 复制粘贴文案 · v1.7.0

> 用法：GitHub → Releases → Draft a new release。Tag 填 `v1.7.0`，标题填下面第一行，正文复制“发布正文”整段，上传 `dist\BBVoxi-1.7.0.exe`，然后 Publish release。

## Release 标题

```
BBVoxi 1.7.0 —— 腾讯实时流式 Hy-ASR、千问上下文提示词与拾音模式、豆包热词修复
```

## 发布正文

```markdown
**BBVoxi 1.7.0** 是一次语音识别升级：腾讯云重新变成真正的边说边出字，千问新增上下文提示词、拾音模式与官方参数映射，豆包热词修复生效，并完成一轮全仓审查修复。

## 本版亮点

### 1. 腾讯云：实时 Hy-ASR 流式输出
- 走腾讯官方实时 WebSocket 接口，录音时持续上传 16k 单声道 PCM，边说边出字；松手后发送结束指令并等待最终结果。
- 面板填写 **AppID / SecretID / SecretKey**（语音识别控制台凭据，不是 TokenHub API Key）；「引擎」固定为 **`Hy-ASR`**。
- 修复实机 4001 报错 `Not support [engine_model_type: hy-asr-3.0]`：`hy-asr-3.0` 是 TokenHub 同步接口模型名，实时接口要 `Hy-ASR`。旧配置/旧备份里的旧名会自动纠正，无需手改。
- 腾讯恢复实时输入与热词增强；单次最多 5 分钟，290 秒自动安全收尾。

### 2. 千问：上下文提示词 + 拾音模式 + 参数映射
- 新增「上下文提示词」开关（默认关）和「取最近 N 条」数字框（默认 3，范围 1~5）：开启后把最近 N 条已确认输入文本作为 `input_text` 上下文，识别中新增定稿用 `continue-task` 更新；每条最多 400 字，超出从末尾截断；仅 `message` 模型生效，选 `streaming` 时置灰。
- 新增「拾音模式」下拉：近场 `near_meeting_16k`（默认）/ 远场 `far_field_meeting_16k`，映射 `vad_model`。
- 现有「实时输入」开关映射到 `message` 模型的 `intermediate_result_enabled`（开 true / 关 false），不新增重复开关。
- 现有「口语顺滑」开关映射到 `disfluency_removal_enabled`，默认改为关，说明标注“仅最终结果生效”。
- 中间结果按 `sentence_id` 整句替换，不逐条追加；`sentence_end=true` 用最终结果替换该句。
- 热词与上下文独立；旧配置缺新字段使用上述默认值，导出/导入包含新设置。

### 3. 豆包修复
- 热词改到官方 `request.corpus.context`，识别语言改到 `audio.language`。
- 二遍识别同帧“定稿 + 未定稿尾巴”不丢尾巴；尾巴被撤回时清除旧预览；英文拼接自动补空格。

### 4. 审查修复
- 等待最终结果时按 Esc 也能取消并撤回预览；网络半断时收尾更快结束。
- 腾讯 SecretID/SecretKey 显示/隐藏按钮各自独立，不会点了没反应。
- 千问/腾讯无效的“识别语言”下拉置灰并保持自动；配置备份/导入保留旧 TokenHub 字段与新字段。

### 5. 升级注意
- 腾讯用户请运行新 exe，填写语音识别控制台 AppID / SecretID / SecretKey，引擎显示 `Hy-ASR`，点「测试识别（5 秒）」验证。旧 TokenHub API Key 不能用于实时接口。
- 旧配置里已保存的「口语顺滑 = 开」会保留；想用新默认关请手动关一次。

### 6. 验证
- 单元测试：**396 通过 / 0 失败 / 9 ignored**；`cargo clippy --all-targets -- -D warnings` 零警告；`cargo build --release` 成功。
- 发布文件：`BBVoxi-1.7.0.exe`，9,241,088 字节，SHA-256 `32b4ae14ba911e7a829d7b67c7166adc2e512a819d619d50685e7e81c20045a5`。

## 升级方式
- 下载 `BBVoxi-1.7.0.exe` 覆盖或替换旧 exe；配置文件在 `%APPDATA%\BBVoxi`，会保留。
- 从旧版自动更新：GitHub Release 上传 `BBVoxi-1.7.0.exe` 后，设置窗底部点「检查更新」。

## 已知限制
腾讯 Hy-ASR 单次最多 5 分钟（客户端 290 秒自动收尾，不自动续连）；千问上下文提示词按需求仅 `message` 模型开放，选 `streaming` 时置灰（官方 streaming 也支持该能力，后续可按需调整）；开启上下文会把最近 N 条历史确认文本发送给阿里云百炼，可关闭或调小 N。未用维护者真实密钥在线实测，未做真机 GUI/麦克风人工验收，请以实际测试为准。

**完整说明：** [RELEASE_v1.7.0.md](docs/RELEASE_v1.7.0.md) ｜ [版本简介](docs/v1.7.0-版本简介.md) ｜ [实现报告](docs/语音识别实时流式与千问上下文升级实现报告-v1.7.0.md)
```
