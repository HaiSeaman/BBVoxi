//! 配置模型与持久化。三家 API 地址写死在此，用户只填凭据与模型。

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

// —— 写死的官方接口地址（2026-09-10 核实自各家官方文档）——
pub const QWEN_URL: &str = "wss://dashscope.aliyuncs.com/api-ws/v1/inference";
/// 千问当前默认模型（3.1：官方最新流式识别模型，新增方言保留、近场 VAD 等能力）。
pub const QWEN_MODEL: &str = "qwen-audio-3.1-asr-flash-streaming";
/// 千问模型下拉栏里的预设（模型名, 下拉里显示的中文短名）。
/// 三个模型都走同一套 WebSocket 接口（run-task → 音频 → finish-task），
/// 但官方文档里的可选参数与默认值略有差别，见 `asr/qwen.rs`。
pub const QWEN_MODELS: [(&str, &str); 3] = [
    (QWEN_MODEL, "流式识别（推荐）"),
    ("qwen-audio-3.1-asr-flash-message", "语音消息"),
    ("qwen-audio-4-asr-streaming", "流式识别 4.0"),
];

/// 当前千问模型是不是 message（短语音/消息版）。
/// 官方文档里它比 3.1 流式版多 `intermediate_result_enabled` 与 `disfluency_removal_enabled`，
/// 但没有 `special_word_filter`。
pub fn qwen_model_is_message(model: &str) -> bool {
    model.to_ascii_lowercase().contains("message")
}

/// 判断地址的主机部分是不是千问公共域名 `dashscope.aliyuncs.com`（忽略大小写、端口与尾点）。
/// 仅匹配精确主机名，避免查询参数或子域名误判。
pub fn url_is_qwen_public_host(raw: &str) -> bool {
    let s = raw.trim();
    let rest = if s.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("wss://")) {
        &s[6..]
    } else if s.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("ws://")) {
        &s[5..]
    } else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.split('@').next_back().unwrap_or("");
    let host = host.split(':').next().unwrap_or("");
    host.trim_end_matches('.')
        .eq_ignore_ascii_case("dashscope.aliyuncs.com")
}

/// 当前千问模型是不是 4.0 流式识别模型（如 `qwen-audio-4-asr-streaming` 及快照名）。
/// 排除非流式 HTTP 版 `qwen-audio-4-asr`。
pub fn qwen_model_is_4_streaming(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    lower.contains("qwen-audio-4") && lower.contains("streaming")
}

/// 千问哪些模型支持 `vad_model` 与 `keep_dialect`：官方 3.1 系列与 4.0 流式版。
pub fn qwen_model_supports_vad_and_dialect(model: &str) -> bool {
    qwen_model_is_31(model) || qwen_model_is_4_streaming(model)
}

/// 千问哪些模型支持「上下文提示词」（run-task 的 payload.input.context 以及运行中
/// 用 continue-task 更新）：官方写明 `qwen-audio-3.1-asr-flash-streaming`、message
/// 与 `qwen-audio-4-asr-streaming` 都支持；3.0 及更早模型不支持。
pub fn qwen_model_supports_context(model: &str) -> bool {
    qwen_model_is_message(model) || qwen_model_is_31(model) || qwen_model_is_4_streaming(model)
}

/// 千问哪些模型需要显式传 `intermediate_result_enabled`：
/// message 与 4.0 流式版默认都是 false（不传就不返回中间结果）；3.1 流式版无需此参数。
pub fn qwen_model_supports_intermediate(model: &str) -> bool {
    qwen_model_is_message(model) || qwen_model_is_4_streaming(model)
}

/// 千问哪些模型支持「口语顺滑 / 润色」（`disfluency_removal_enabled`）：
/// 官方文档里为 message 与 `qwen-audio-4-asr-streaming`。
pub fn qwen_model_supports_smooth(model: &str) -> bool {
    qwen_model_is_message(model) || qwen_model_is_4_streaming(model)
}

/// 千问哪些模型支持 `smooth_level` 与 `smooth_prompt`：仅 `qwen-audio-4-asr-streaming`。
pub fn qwen_model_supports_smooth_tuning(model: &str) -> bool {
    qwen_model_is_4_streaming(model)
}

/// 千问 3.1 系列模型。
pub fn qwen_model_is_31(model: &str) -> bool {
    model.contains("3.1")
}
/// 旧默认模型（3.0）。只用于配置迁移：老配置里存的还是它时自动升级到 3.1；
/// 主人自己改过的其他模型名（如 fun-asr-realtime）原样保留。
const QWEN_MODEL_LEGACY: &str = "qwen-audio-3.0-asr-flash-streaming";
/// 豆包新版实时语音识别接口（纯 JSON 文本事件，官方推荐）。
/// 官方文档：<https://docs.volcengine.com/docs/doubao-voice/real-time-speech-recognition?lang=zh>
pub const DOUBAO_URL_REALTIME: &str =
    "wss://openspeech.bytedance.com/api/v3/speech-to-text/realtime";
/// 新版实时接口固定使用的模型名。
pub const DOUBAO_MODEL: &str = "seed-asr-realtime-2.0";
/// 旧版二进制接口的资源 ID，仅保留给老配置里的 `resource_id` 字段做兼容，不再发送。
pub const DOUBAO_RESOURCE: &str = "volc.seedasr.sauc.duration";
/// 腾讯云实时语音识别（WebSocket）的默认引擎名。
/// 官方文档：<https://cloud.tencent.com/document/product/1093/48982>（2026-12-15）
/// 与混元 ASR 正式版页面（1093/135476）：`engine_model_type` 选 `Hy-ASR`。
pub const TENCENT_ENGINE: &str = "Hy-ASR";
/// 旧版预览引擎名：官方已改名为 `Hy-ASR`，老配置/老备份读入时自动升级。
const TENCENT_ENGINE_LEGACY: &str = "Hy-ASR-3.0-preview";

/// 千问拾音模式（parameters.vad_model）的两个官方取值。
pub const QWEN_VAD_NEAR: &str = "near_meeting_16k";
pub const QWEN_VAD_FAR: &str = "far_field_meeting_16k";
/// 千问上下文提示词「取最近 N 条」默认值、范围与每条文本字符上限（官方每轮 400 字符）。
pub const QWEN_CONTEXT_RECENT_DEFAULT: u32 = 3;
pub const QWEN_CONTEXT_RECENT_MIN: u32 = 1;
pub const QWEN_CONTEXT_RECENT_MAX: u32 = 5;
pub const QWEN_CONTEXT_TEXT_MAX_CHARS: usize = 400;

/// 千问 4.0 流式版润色档位（`smooth_level`）：0 = 官方默认（不传），1~4 = 官方档位。
pub const QWEN_SMOOTH_LEVEL_DEFAULT: u32 = 0;
pub const QWEN_SMOOTH_LEVEL_MIN: u32 = 1;
pub const QWEN_SMOOTH_LEVEL_MAX: u32 = 4;

/// 把润色档位归一到合法值：1~4 原样保留，0 或越界值一律回落到 0（官方默认，不传）。
pub fn canonical_qwen_smooth_level(raw: u32) -> u32 {
    if (QWEN_SMOOTH_LEVEL_MIN..=QWEN_SMOOTH_LEVEL_MAX).contains(&raw) {
        raw
    } else {
        QWEN_SMOOTH_LEVEL_DEFAULT
    }
}

/// 把拾音模式归一到官方两个取值：只有明确是远场才用远场，其余都落回默认近场。
pub fn canonical_qwen_vad_model(raw: &str) -> &'static str {
    if raw.trim().eq_ignore_ascii_case(QWEN_VAD_FAR) {
        QWEN_VAD_FAR
    } else {
        QWEN_VAD_NEAR
    }
}

/// 把腾讯实时接口的引擎名归一到官方现行名称：
/// - `hy-asr-3.0` 是 TokenHub **同步**接口的模型名，发给实时 WebSocket 会报
///   4001 `Not support [engine_model_type: hy-asr-3.0]`（实机已复现）；
/// - `Hy-ASR-3.0-preview` 是官方已下线的旧预览名；
///   两者都映射到现行实时引擎 `Hy-ASR`；其他引擎名（如 16k_zh_en）原样保留。
///   空串不在这里兜底：调用方需要区分“缺引擎”还是“旧名归一”。
pub fn canonical_tencent_engine(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case(TENCENT_ENGINE_LEGACY)
        || trimmed.eq_ignore_ascii_case("hy-asr-3.0")
        || trimmed.eq_ignore_ascii_case("hy-asr-3.0-preview")
    {
        TENCENT_ENGINE
    } else {
        trimmed
    }
}

/// 接口地址的最低限度校验：协议头在允许列表里、主机部分非空、整串不含空白。
/// 不引入额外 URL 依赖；`https://`、`https:// 空格`、`https:///path` 这类手滑输入直接拦下。
pub fn valid_endpoint(raw: &str, schemes: &[&str]) -> bool {
    let s = raw.trim();
    let Some(rest) = schemes.iter().find_map(|p| s.strip_prefix(p)) else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty() && !s.chars().any(char::is_whitespace)
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    #[default]
    #[serde(alias = "aliyun")]
    Qwen,
    Doubao,
    Tencent,
}

/// 界面主题：跟随系统的深浅色，或固定浅紫 / 深色 / 浅蓝 / 米白 / 浅绿其中一种。
///
/// 序列化成小写字符串（"system" / "light" / "dark" / "light_blue" / "beige" / "light_green"），
/// 老配置里的 `"light"` 仍是经典浅紫，新增值对老配置读取纯增量兼容。
/// `Config` 整体带 `#[serde(default)]`，所以老配置文件里没有这个字段时
/// 自动落回「跟随系统」—— 不需要版本迁移，主人升级后行为不变。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeMode {
    #[default]
    #[serde(rename = "system")]
    System,
    #[serde(rename = "light")]
    Light,
    #[serde(rename = "dark")]
    Dark,
    /// 柔和浅蓝护眼浅色主题
    #[serde(rename = "light_blue")]
    LightBlue,
    /// 燕麦米白暖色护眼浅色主题
    #[serde(rename = "beige")]
    Beige,
    /// 鼠尾草浅绿护眼浅色主题
    #[serde(rename = "light_green")]
    LightGreen,
}

/// 繁体输出（豆包官方 `output_zh_variant`）。
///
/// 序列化成小写字符串（`simplified` / `traditional` / `tw` / `hk`）：
/// 配置文件里一眼能看懂，和官方取值也对得上。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ZhVariant {
    /// 简体（默认）：不传该参数，行为与升级前一致
    #[default]
    #[serde(rename = "simplified")]
    Simplified,
    /// 简体 → 繁体（大陆）
    #[serde(rename = "traditional")]
    Traditional,
    /// 简体 → 台湾正体
    #[serde(rename = "tw")]
    Taiwan,
    /// 简体 → 香港繁体
    #[serde(rename = "hk")]
    HongKong,
}

impl ZhVariant {
    /// 界面下拉用的全部选项（顺序 = 简体 → 繁体 → 台湾 → 香港）
    pub const ALL: [ZhVariant; 4] = [
        ZhVariant::Simplified,
        ZhVariant::Traditional,
        ZhVariant::Taiwan,
        ZhVariant::HongKong,
    ];

    /// 官方 `output_zh_variant` 的取值；简体是不传，所以返回 None。
    pub fn api_value(&self) -> Option<&'static str> {
        match self {
            ZhVariant::Simplified => None,
            ZhVariant::Traditional => Some("traditional"),
            ZhVariant::Taiwan => Some("tw"),
            ZhVariant::HongKong => Some("hk"),
        }
    }
}

/// 录音悬浮条的三档大小（界面里选，配置里存小写英文，一眼能看懂）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OverlaySize {
    Small,
    #[default]
    Medium,
    Large,
}

/// 三家理论都有、但官方支持程度不同的两个开关（标点 / 顺滑）。
///
/// 只有这两项需要"按服务商判断能不能拨"：数字转书面格式等其他项都是服务商专属，
/// 哪家支持就在哪家显示，不存在"拨了没反应"的问题。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommonFeature {
    /// 自动添加标点
    Punctuation,
    /// 口语顺滑（去语气词）
    Smooth,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::Qwen, Provider::Doubao, Provider::Tencent];
    pub fn label(&self) -> &'static str {
        match self {
            Provider::Qwen => "千问（阿里云百炼）",
            Provider::Doubao => "豆包（火山引擎）",
            // 混元才是 AI 模型品牌，腾讯云只是所属云厂商（就像千问/豆包）
            Provider::Tencent => "混元 (腾讯云)",
        }
    }

    /// 性能统计页里的短名称（下拉栏与表格用）
    pub fn short_label(&self) -> &'static str {
        match self {
            Provider::Qwen => "千问 Qwen",
            Provider::Doubao => "豆包 Doubao",
            // 混元才是 AI 模型品牌，腾讯云只是所属云厂商（就像千问/豆包）
            Provider::Tencent => "混元 Hunyuan",
        }
    }

    /// 当前配置下实际会用于识别的模型 ID（性能统计按它记录，绝不按服务商合并）。
    pub fn active_model(&self, cfg: &Config) -> String {
        match self {
            Provider::Qwen => {
                let m = cfg.qwen.model.trim();
                if m.is_empty() {
                    QWEN_MODEL.to_string()
                } else {
                    m.to_string()
                }
            }
            // 豆包新版实时接口的模型名写死在协议里（seed-asr-realtime-2.0）。
            Provider::Doubao => DOUBAO_MODEL.to_string(),
            Provider::Tencent => {
                let m = cfg.tencent.engine_model_type.trim();
                let normalized = if m.is_empty() {
                    TENCENT_ENGINE
                } else {
                    canonical_tencent_engine(m)
                };
                normalized.to_string()
            }
        }
    }

    /// 本次会话里可能泄露进错误文本的敏感值（脱敏用，不用于展示）。
    pub fn secrets(&self, cfg: &Config) -> Vec<String> {
        let mut out = Vec::new();
        let mut push = |s: &str| {
            let t = s.trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
        };
        match self {
            Provider::Qwen => {
                push(&cfg.qwen.api_key);
                push(&cfg.qwen.base_url);
                push(&cfg.qwen.base_url_v4);
            }
            Provider::Doubao => push(&cfg.doubao.api_key),
            Provider::Tencent => {
                push(&cfg.tencent.secret_key);
                push(&cfg.tencent.secret_id);
                push(&cfg.tencent.api_key);
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QwenConfig {
    pub api_key: String,
    pub model: String,
    /// 千问两个 3.1 模型及其他旧/自定义模型的接口地址（默认直连公共域名 `QWEN_URL`）。
    /// 保留原字段名 `base_url`，确保老配置/老备份读入零迁移。
    pub base_url: String,
    /// 千问 4.0 流式模型专属接口地址（默认留空，由用户填百炼业务空间专属地址，
    /// 如 `wss://{WorkspaceId}.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference`）。
    pub base_url_v4: String,
}

impl Default for QwenConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            model: QWEN_MODEL.into(),
            base_url: QWEN_URL.into(),
            base_url_v4: String::new(),
        }
    }
}

impl QwenConfig {
    /// 当前千问模型实际使用的接口地址（只读）：
    /// 4.0 流式版用独立的 `base_url_v4`，其余（含两个 3.1 模型）用 `base_url`。
    pub fn active_url(&self) -> &str {
        if qwen_model_is_4_streaming(&self.model) {
            &self.base_url_v4
        } else {
            &self.base_url
        }
    }

    /// 当前千问模型对应的接口地址（可写），切换模型时两个槽位互不覆盖。
    pub fn active_url_mut(&mut self) -> &mut String {
        if qwen_model_is_4_streaming(&self.model) {
            &mut self.base_url_v4
        } else {
            &mut self.base_url
        }
    }
}

/// 豆包新版实时接口的延迟档位（官方 `session.audio.input.transcription.delay`）。
/// 取值就是官方的小写英文：`low` / `medium` / `high`；不传时官方默认 `high`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DoubaoDelay {
    /// 侧重低延迟，准确率相对较低，适合实时性要求高的场景
    Low,
    /// 兼顾延迟与准确率
    Medium,
    /// 侧重高准确率，延迟相对较高（官方默认）
    #[default]
    High,
}

impl DoubaoDelay {
    /// 下拉栏里的三档（顺序：低延迟 → 均衡 → 高准确）
    pub const ALL: [DoubaoDelay; 3] = [DoubaoDelay::Low, DoubaoDelay::Medium, DoubaoDelay::High];

    /// 官方接口实际发送的小写取值。
    pub fn as_api_str(self) -> &'static str {
        match self {
            DoubaoDelay::Low => "low",
            DoubaoDelay::Medium => "medium",
            DoubaoDelay::High => "high",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DoubaoConfig {
    pub api_key: String,
    /// 旧版二进制接口的资源 ID，仅兼容旧配置/旧备份保留，新版实时接口不再使用。
    pub resource_id: String,
    /// 新版实时接口的延迟/准确率档位（默认 high）。
    pub delay: DoubaoDelay,
}

impl Default for DoubaoConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            resource_id: DOUBAO_RESOURCE.into(),
            delay: DoubaoDelay::High,
        }
    }
}

/// 腾讯云实时语音识别（WebSocket）凭据：与官方 Python SDK 构造参数一致，
/// 需要 AppID、SecretID、SecretKey 和引擎名（默认 `Hy-ASR`）。
/// 注意：TokenHub 的 API Key 不能用于这套实时接口。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TencentConfig {
    pub app_id: String,
    pub secret_id: String,
    pub secret_key: String,
    pub engine_model_type: String,
    // —— 旧版 TokenHub 同步接口的字段（v1.5.2～v1.6.7），实时接口不使用 ——
    // 保留它们是为了升级/导入旧备份时不把主人的旧 API Key 静默抹掉；
    // 新配置这些值为空，不会写进配置文件，也不出现在界面和实时请求里。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_url: String,
}

impl Default for TencentConfig {
    fn default() -> Self {
        Self {
            app_id: String::new(),
            secret_id: String::new(),
            secret_key: String::new(),
            engine_model_type: TENCENT_ENGINE.into(),
            api_key: String::new(),
            model: String::new(),
            base_url: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub auto_punctuation: bool,
    /// 口语顺滑/润色（千问 message：`disfluency_removal_enabled`，仅最终结果生效；豆包：`enable_ddc`）。
    /// 官方默认 false，本程序未配置时也用 false；已保存 true 的老配置保持不变。
    pub smooth: bool,
    /// 边说话边打字（识别中间结果实时写入目标程序，被修正时自动回退重打）
    pub live_typing: bool,
    /// 识别结果总留一份到剪贴板（成功输入也留）
    pub keep_on_clipboard: bool,
    /// 个人词典（即时热词），用英文/中文逗号分隔（兼容旧换行）：人名、品牌名、术语等会被优先识别。
    /// 千问走即时热词（`vocabulary`）；豆包走请求级热词；腾讯走实时接口的临时热词表。
    /// 注：千问的预编译热词（vocabulary_id）暂未接入。
    pub hotwords: String,
    /// 热词增强开关：关闭后个人词典不随识别请求发送。
    /// 官方没有独立的总开关参数，这是本程序自己的「是否启用热词」开关，
    /// 默认开 = 与升级前一致（词典为空时本来就不发任何热词参数）。
    pub hotwords_enabled: bool,
    /// 千问「上下文提示词」开关：开启后把最近 N 条已确认输入文本作为
    /// `payload.input.context`（input_text）；3.1 / message / 4.0 流式生效，默认关。
    pub qwen_history_context_enabled: bool,
    /// 千问「取最近 N 条」：最近 N 条已确认输入文本，范围 1~5，默认 3。
    pub qwen_history_context_count: u32,
    /// 千问「拾音模式」：`near_meeting_16k`（默认近场）/ `far_field_meeting_16k`（远场）。
    pub qwen_vad_model: String,
    /// 千问 4.0 流式版「润色档位」（`smooth_level`）：0 = 官方默认不传，1~4 = 官方档位。
    /// 仅在「口语顺滑」开启且 `qwen_smooth_prompt` 为空时发送（官方与 smooth_prompt 互斥）。
    pub qwen_smooth_level: u32,
    /// 千问 4.0 流式版「自定义润色指令」（`smooth_prompt`）：一句话描述润色要求。
    /// 仅在「口语顺滑」开启且非空白时发送；非空白时优先于 `qwen_smooth_level`，避免冲突报错。
    pub qwen_smooth_prompt: String,
    /// 上一版千问上下文背景文字：已不参与识别，仅原样保留在配置里避免静默丢内容。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub qwen_context: String,
    /// 录音用哪台麦克风：存设备的唯一编号（形如
    /// `wasapi:{0.0.1.00000000}.{...}`，见 `audio::MicDevice`）。
    /// **空字符串 = 跟随系统默认设备** —— 老配置文件里没有这一项，读出来就是空，
    /// 行为与升级前完全一样，所以不需要版本迁移。
    /// 界面上显示的是 Windows 那个好认的名字，编号只在文件里存着。
    pub mic_device: String,

    // —— 以下 8 项是「模型功能开关」模块新增的 ——
    //
    // 默认值全部**精确等于升级前代码里写死的值**，所以老配置文件读进来行为不变，
    // 也就不需要加版本号、不需要写迁移（见 `model_feature_fields_default_to_current_behavior`）。
    /// 数字/日期转书面格式（ITN）。
    /// 豆包 `enable_itn`；腾讯 `convert_num_mode`；千问官方无此开关（界面禁用）。
    pub itn: bool,
    /// 停顿多久判一句话说完（毫秒）。**0 = 用官方默认（800ms）**。
    /// 千问 `max_sentence_silence` [200,6000]；豆包 `end_window_size` [300,5000]。
    /// 界面只给 0/500/800/1000/1500/2000/2500 这些安全档位，天然落在两家范围内。
    pub sentence_silence_ms: u32,
    /// 保留方言说法（千问 `keep_dialect`）。默认 false = 方言转普通话。
    pub keep_dialect: bool,
    /// 繁体输出（豆包 `output_zh_variant`）。默认简体。
    pub zh_variant: ZhVariant,
    /// 敏感词（逗号分隔，兼容旧换行），命中后替换成等长星号。
    /// 千问 `special_word_filter` / 豆包 `sensitive_words_filter`。
    pub sensitive_words: String,
    /// 首字加速（豆包 `enable_accelerate_text` + `accelerate_score`）。
    pub first_word_accel: bool,

    // —— 录音悬浮条（音量波形胶囊）——
    /// 录音时是否显示悬浮条（默认开）。
    pub show_recording_pill: bool,
    /// 是否锁定悬浮条位置（锁定后鼠标点击穿透，不能再拖动）。
    pub overlay_locked: bool,
    /// 悬浮条大小：小 / 中 / 大。
    pub overlay_size: OverlaySize,
    /// 拖动后的位置（逻辑像素坐标）；None = 每次用默认的屏幕底部居中。
    pub overlay_pos: Option<[i32; 2]>,

    // —— 提示音（开始「咚」、识别出文字「叮」）——
    /// 提示音开关（默认开）。测试识别不出声，只有快捷键录音才响。
    pub sound_enabled: bool,
    /// 提示音音量（百分比，0~`SOUND_VOLUME_MAX`，默认 100）。
    /// 按有效值（RMS）归一化：100% = RMS 0.10，200% = RMS 0.20（峰值约 0.98 不削波）；
    /// 两声 RMS 一致，不会出现「咚」很响、「叮」很小；0% 等于静音。
    pub sound_volume: u32,
}

/// 提示音音量上限（百分比）：200% 在保证「叮」峰值不削波的前提下达到最大响度。
pub const SOUND_VOLUME_MAX: u32 = 200;
/// 提示音默认音量（百分比）
pub const SOUND_VOLUME_DEFAULT: u32 = 100;

impl Default for Options {
    fn default() -> Self {
        Self {
            auto_punctuation: true,
            // 官方默认 false：只有主人明确打开「口语顺滑」才润色/去语气词。
            smooth: false,
            live_typing: true,
            // 默认**开**（1.3.2 起改的，老配置会被迁移过来）。
            //
            // 改它的原因：这个开关叫"识别结果总留一份到剪贴板"，而主人真正需要它
            // 兜的就是"字到底有没有打进目标程序"——**这件事我们无法核实**：
            // `SendInput` 只报告"事件已入队"，目标程序完全可以收下然后丢掉；
            // 实测（Chrome/Electron 这类目标）连插入符都不给，看不出任何痕迹。
            // 所以唯一可靠的兜底就是"永远留一份"：主人随时 Ctrl+V 都还在。
            // 代价是主人原来复制的内容会被顶掉（这正是它的说明里写的），
            // 不想要这个代价的可以显式关掉。
            keep_on_clipboard: true,
            // 个人词典默认空（不传热词，行为与升级前完全一致）
            hotwords: String::new(),
            hotwords_enabled: true,
            qwen_history_context_enabled: false,
            qwen_history_context_count: QWEN_CONTEXT_RECENT_DEFAULT,
            qwen_vad_model: QWEN_VAD_NEAR.into(),
            qwen_smooth_level: QWEN_SMOOTH_LEVEL_DEFAULT,
            qwen_smooth_prompt: String::new(),
            qwen_context: String::new(),
            // 麦克风默认空 = 跟随系统默认设备（与升级前一致）
            mic_device: String::new(),
            // 数字转换一直开着（升级前豆包/腾讯都是写死的"开"）
            itn: true,
            // 0 = 不传该参数，用官方默认 800ms
            sentence_silence_ms: 0,
            // 方言一律转普通话（升级前没传过 keep_dialect）
            keep_dialect: false,
            zh_variant: ZhVariant::Simplified,
            // 空词表 = 不传过滤参数
            sensitive_words: String::new(),
            first_word_accel: false,
            // 悬浮条默认显示、可拖动、中号、底部居中
            show_recording_pill: true,
            overlay_locked: false,
            overlay_size: OverlaySize::Medium,
            overlay_pos: None,
            // 提示音默认开、100%：与升级前一直响的行为一致
            sound_enabled: true,
            sound_volume: SOUND_VOLUME_DEFAULT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ClipboardSyncConfig {
    /// 设备互联总开关。默认关闭；旧的配置文件里没有这一项时也读成关闭，
    /// 不会在主人升级后悄悄开始监听端口。
    pub enabled: bool,
}

/// WebDAV 同步的单张图片大小限制（MB）：默认 5，范围 1~20（与 Xime 设置页范围一致）。
pub const WEBDAV_IMAGE_MAX_MB_DEFAULT: u32 = 5;
pub const WEBDAV_IMAGE_MAX_MB_MIN: u32 = 1;
pub const WEBDAV_IMAGE_MAX_MB_MAX: u32 = 20;

/// 自动拉取远端的最小间隔（秒）：默认 30，范围 1~600（与 Xime 插件 `pull_interval_seconds` 一致）。
pub const WEBDAV_PULL_INTERVAL_DEFAULT_SECS: u32 = 30;
pub const WEBDAV_PULL_INTERVAL_MIN_SECS: u32 = 1;
pub const WEBDAV_PULL_INTERVAL_MAX_SECS: u32 = 600;

/// Xime 兼容的 WebDAV 云端剪贴板同步配置（默认关闭，由用户自己启用）。
///
/// 协议参数与 Xime 官方插件 `webdav-clipboard-sync` 1.1.0 一致：
/// 服务器地址、用户名、密码、远程目录（留空为根目录）。
/// 密码只以 Windows DPAPI 密文（`password_enc`，Base64）写入 `config.json`；
/// 内存中的明文 `password` 不参与序列化，也不进入配置备份。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebdavConfig {
    /// WebDAV 同步总开关（默认关闭）
    pub enabled: bool,
    /// 自动双向同步：本地复制自动上传 + 定时拉取远端；关闭后只能手动「立即同步」
    pub auto_sync: bool,
    /// 同步文字（默认开）
    pub sync_text: bool,
    /// 同步图片（默认开）
    pub sync_image: bool,
    /// 单张图片大小限制（MB，1~20，默认 5）
    pub image_max_mb: u32,
    /// 自动双向同步时定时拉取远端的间隔（秒，1~600，默认 30；与 Xime 插件
    /// `pull_interval_seconds` 同名同范围；数值越小越及时，但太小易触发服务器 503 限流）
    pub pull_interval_seconds: u32,
    /// WebDAV 服务器地址（例如 https://dav.jianguoyun.com/dav/）
    pub server_url: String,
    /// 用户名（留空时不发送认证头，与官方插件一致）
    pub username: String,
    /// 远程目录（留空为根目录，形如 xime）
    pub remote_path: String,
    /// DPAPI 加密后的密码密文（Base64）；仅落盘，不导出到备份
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password_enc: String,
    /// 内存中的明文密码：不序列化（`#[serde(skip)]`），界面输入与连接使用
    #[serde(skip)]
    pub password: String,
}

impl Default for WebdavConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            auto_sync: true,
            sync_text: true,
            sync_image: true,
            image_max_mb: WEBDAV_IMAGE_MAX_MB_DEFAULT,
            pull_interval_seconds: WEBDAV_PULL_INTERVAL_DEFAULT_SECS,
            server_url: String::new(),
            username: String::new(),
            remote_path: String::new(),
            password_enc: String::new(),
            password: String::new(),
        }
    }
}

/// Debug 输出对密码（明文与密文）一律脱敏，避免排障/崩溃信息意外把密码写进日志。
impl std::fmt::Debug for WebdavConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebdavConfig")
            .field("enabled", &self.enabled)
            .field("auto_sync", &self.auto_sync)
            .field("sync_text", &self.sync_text)
            .field("sync_image", &self.sync_image)
            .field("image_max_mb", &self.image_max_mb)
            .field("pull_interval_seconds", &self.pull_interval_seconds)
            .field("server_url", &self.server_url)
            .field("username", &self.username)
            .field("remote_path", &self.remote_path)
            .field(
                "password_enc",
                &if self.password_enc.is_empty() {
                    "<空>"
                } else {
                    "<已脱敏>"
                },
            )
            .field(
                "password",
                &if self.password.is_empty() {
                    "<空>"
                } else {
                    "<已脱敏>"
                },
            )
            .finish()
    }
}

impl WebdavConfig {
    /// 设置里的单张图片上限（字节）。
    pub fn image_max_bytes(&self) -> u64 {
        let mb = self
            .image_max_mb
            .clamp(WEBDAV_IMAGE_MAX_MB_MIN, WEBDAV_IMAGE_MAX_MB_MAX) as u64;
        mb * 1024 * 1024
    }

    /// 自动双向同步的拉取间隔（已夹在 1~600 秒范围内）。
    pub fn pull_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.pull_interval_seconds
                .clamp(WEBDAV_PULL_INTERVAL_MIN_SECS, WEBDAV_PULL_INTERVAL_MAX_SECS)
                as u64,
        )
    }

    /// 把内存明文密码用 DPAPI 加密成密文（只调用在准备落盘的副本上）。
    /// 空密码会清空密文；加密失败返回错误（绝不回退成明文保存）。
    pub fn seal_password(&mut self) -> Result<()> {
        self.password_enc = crate::webdav::secret::protect(&self.password)
            .context("加密 WebDAV 密码失败，未写入配置")?;
        Ok(())
    }

    /// 从 DPAPI 密文解密到内存明文密码（加载配置时调用）。
    /// 失败返回错误由调用方记录，日志里不打印密码或密文。
    pub fn unseal_password(&mut self) -> Result<()> {
        self.password = crate::webdav::secret::unprotect(&self.password_enc)?;
        Ok(())
    }

    /// 去掉服务器地址/用户名/远程目录的首尾空白，并把图片大小限制夹回 1~20。
    /// 返回是否有改动（与 `Config::trim_text_fields` 的约定一致）。
    pub fn normalize(&mut self) -> bool {
        let mut changed = false;
        for field in [
            &mut self.server_url,
            &mut self.username,
            &mut self.remote_path,
        ] {
            let trimmed = field.trim();
            if trimmed.len() != field.len() {
                *field = trimmed.to_string();
                changed = true;
            }
        }
        let mb = self
            .image_max_mb
            .clamp(WEBDAV_IMAGE_MAX_MB_MIN, WEBDAV_IMAGE_MAX_MB_MAX);
        if mb != self.image_max_mb {
            self.image_max_mb = mb;
            changed = true;
        }
        let interval = self
            .pull_interval_seconds
            .clamp(WEBDAV_PULL_INTERVAL_MIN_SECS, WEBDAV_PULL_INTERVAL_MAX_SECS);
        if interval != self.pull_interval_seconds {
            self.pull_interval_seconds = interval;
            changed = true;
        }
        changed
    }

    /// 清空密码（明文与密文）：配置备份导出/导入时调用，备份不携带 WebDAV 密码。
    pub fn clear_password(&mut self) {
        self.password.clear();
        self.password_enc.clear();
    }
}

/// 插件语音输入的通用宿主设置（不绑定任何具体插件 ID）。
///
/// - 普通语音快捷键（`Config::hotkey`，默认 Ctrl+Win）永远只做识别、输出原文；
/// - 插件语音快捷键使用这里的 `hotkey`（默认 Win+Alt），识别后把文字交给
///   插件管理里选定的单个文本处理插件（该选择由插件管理器持久化在 `plugins/state.json`）；
/// - 所有字段带 `#[serde(default)]`：老配置没有这一段也能正常读入，不清空现有设置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginVoiceConfig {
    pub enabled: bool,
    pub hotkey: String,
}

/// 插件语音默认快捷键：Win + Alt（纯修饰键组合）。
pub const DEFAULT_PLUGIN_VOICE_HOTKEY: &str = "win+alt";

impl Default for PluginVoiceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hotkey: DEFAULT_PLUGIN_VOICE_HOTKEY.into(),
        }
    }
}

/// 持久输入（Toggle）手势的双击判定速度三档（两下之间的最大间隔）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DoubleTapSpeed {
    /// 两下间隔 ≤ 300 毫秒
    Fast,
    /// 两下间隔 ≤ 450 毫秒（默认，接近 Windows 鼠标双击默认 500 毫秒）
    #[default]
    Normal,
    /// 两下间隔 ≤ 600 毫秒
    Slow,
}

impl DoubleTapSpeed {
    /// 两下之间的最大间隔（毫秒）。
    pub fn window_ms(self) -> u64 {
        match self {
            Self::Fast => 300,
            Self::Normal => 450,
            Self::Slow => 600,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fast => "快 0.3 秒",
            Self::Normal => "标准 0.45 秒",
            Self::Slow => "慢 0.6 秒",
        }
    }
}

/// 持久输入（Toggle）配置：按一下开始、再按一下停止，走普通语音输入。
///
/// 手势字符串（由 `hotkey::Gesture` 解析）：
/// - `double:ctrl` / `double:alt` / `double:shift`：快速连按两下同一个修饰键（左右都认）；
/// - `combo:<组合键>`：按一下组合键开始、再按一下同一组合键停止（如 `combo:win+alt`）。
///
/// `stop` 为 `None` 时跟随开始键：双击型 → 单击同一个键停止；组合键型 → 再按一次停止。
/// 所有字段带 `#[serde(default)]`：老配置没有这一段也能正常读入，使用默认值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistentInputConfig {
    pub enabled: bool,
    pub start: String,
    pub stop: Option<String>,
    pub double_tap_speed: DoubleTapSpeed,
}

/// 持久输入默认开始手势：双击 Ctrl（左右都认）。
pub const DEFAULT_PERSISTENT_START: &str = "double:ctrl";

impl Default for PersistentInputConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            start: DEFAULT_PERSISTENT_START.into(),
            stop: None,
            double_tap_speed: DoubleTapSpeed::Normal,
        }
    }
}

impl PersistentInputConfig {
    /// 把配置里的手势字符串整理成规范写法：解析不了的开始手势、以及「开始手势是单击型」
    /// （单击会抢占日常按键）都回退默认；解析不了的暂停手势清成「跟随开始键」，
    /// 与开始键重复的暂停手势也清掉。
    pub fn normalize(&mut self) {
        self.start = crate::hotkey::Gesture::parse(&self.start)
            .ok()
            .filter(|g| !matches!(g, crate::hotkey::Gesture::SingleTap(_)))
            .map(|g| g.to_config())
            .unwrap_or_else(|| DEFAULT_PERSISTENT_START.to_string());
        self.stop = self
            .stop
            .as_deref()
            .and_then(|s| crate::hotkey::Gesture::parse(s).ok())
            .map(|g| g.to_config())
            .filter(|s| *s != self.start);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub provider: Provider,
    pub hotkey: String,
    pub qwen: QwenConfig,
    pub doubao: DoubaoConfig,
    pub tencent: TencentConfig,
    pub options: Options,
    pub theme: ThemeMode,
    /// 与 XIME 手机的局域网 P2P 剪贴板同步（只存开关；身份 / 配对表另存 `p2p/`）。
    pub clipboard_sync: ClipboardSyncConfig,
    /// 与 XIME 手机的 WebDAV 云端剪贴板同步（不同网络也能用；默认关闭）。
    pub webdav: WebdavConfig,
    /// 插件语音输入（通用宿主能力，独立于普通语音快捷键）。
    pub plugin_voice: PluginVoiceConfig,
    /// 持久输入（Toggle）：双击修饰键或组合键开始，再按一下停止（普通语音）。
    pub persistent: PersistentInputConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            provider: Provider::default(),
            // 默认「Ctrl + Win」：这个组合在 Windows 上几乎没有程序占用，
            // 又是纯修饰键组合（不需要再记一个主键），按住说话最顺手。
            // 左右 Ctrl 都认（见 hotkey 模块的说明）。
            hotkey: "ctrl+win".into(),
            qwen: QwenConfig::default(),
            doubao: DoubaoConfig::default(),
            tencent: TencentConfig::default(),
            options: Options::default(),
            theme: ThemeMode::default(),
            clipboard_sync: ClipboardSyncConfig::default(),
            webdav: WebdavConfig::default(),
            plugin_voice: PluginVoiceConfig::default(),
            persistent: PersistentInputConfig::default(),
        }
    }
}

/// 老版本的默认快捷键（Ctrl + `）。
///
/// 用它来判断"主人从没改过快捷键"：只要配置里的值解析出来还是这个组合，
/// 就说明是旧版留下的默认值。比字符串比较稳（大小写、写法差异都能认出来）。
fn legacy_default_hotkey() -> crate::hotkey::Hotkey {
    crate::hotkey::Hotkey {
        ctrl: true,
        alt: false,
        shift: false,
        win: false,
        vk: 0xC0,
    }
}

/// 把旧默认值升级成新版默认值（Ctrl + Win），返回是否改动了配置。
///
/// 为什么必须有这一步：只改 `Config::default()` 救不了**已经存在的配置文件** ——
/// 程序启动是"文件在就用文件里的值"，于是主人升级后打开一看还是老快捷键，
/// 怎么改代码都没用。这是"我明明让你改了、你就是没改"的直接原因。
/// 主人自己改过的任何组合都会原样保留，只有"一次都没动过"的旧默认值才升级。
fn migrate_legacy_default_hotkey(cfg: &mut Config) -> bool {
    let Ok(old) = crate::hotkey::parse(&cfg.hotkey) else {
        return false;
    };
    if old != legacy_default_hotkey() {
        return false;
    }
    cfg.hotkey = Config::default().hotkey;
    crate::log::log("旧默认快捷键 Ctrl+` 已升级为 Ctrl+Win（可在设置窗口里改）");
    true
}

/// 当前配置版本。引入"必须改老配置"的行为变更时就 +1，并在 [`migrate`] 里补一步。
const CURRENT_VERSION: u32 = 3;

/// 把读到的配置升级到当前版本，返回是否改动了配置（改了就要写回）。
///
/// 为什么必须有这一步：只改 `Default` 救不了**已经存在的配置文件** ——
/// 启动逻辑是"文件在就用文件里的值"，于是主人升级后一看，行为还是老样子。
/// （`migrate_legacy_default_hotkey` 当初就是为这个加的。）
///
/// 1 → 2：`keep_on_clipboard` 老默认是关的，而它兜的恰恰是"字没打进目标程序"
/// 这一档 —— 那一档**无法核实**（`SendInput` 只报告事件入队成功，目标程序收下
/// 再丢掉我们完全看不见；Chrome/Electron 这类目标连插入符都不给，实测过），
/// 所以唯一可靠的兜底就是"永远留一份"。改为默认开。
///
/// 2 → 3：千问默认模型 3.0 → 3.1（3.1 支持近场 VAD、去语气词等新参数）。
/// 只升"从没动过"的旧默认值，主人自己填的模型名原样保留（同快捷键迁移的套路）。
fn migrate(cfg: &mut Config) -> bool {
    if cfg.version >= CURRENT_VERSION {
        return false;
    }
    // **每一步只在自己那一段版本区间里跑**。
    //
    // 为什么必须分区间：以前只有上面一道总闸（`version < CURRENT_VERSION` 就把
    // 三步全跑一遍），于是 1.3.x 的用户（配置里 version = 2）升级到本版时，
    // 「1 → 2」那两步会被**再跑一次** —— 主人自己关掉的「结果总留一份到剪贴板」
    // 被强行打开（从此每说一句都顶掉剪贴板里刚复制的东西）、自己设成 Ctrl+`
    // 的快捷键被改回 Ctrl+Win，而且界面上一个字都不说。
    // 这正是这些注释自己警告过的"升级顺手改掉主人设置"。
    if cfg.version < 2 {
        // 旧默认值 Ctrl+` → Ctrl+Win。**只看升版本这一次**（在下面这个区间里）：
        // 以前它每次启动都跑，于是主人后来自己把快捷键改成 Ctrl+` 时，下次启动
        // 就被悄悄改回 Ctrl+Win —— `migration_leaves_user_hotkeys_alone` 的清单里
        // 恰好漏了这一项，所以那个毛病当初一直没被抓住。
        migrate_legacy_default_hotkey(cfg);
        // 1 → 2：`keep_on_clipboard` 老默认是关的，而它兜的恰恰是"字没打进目标程序"
        // 这一档 —— 那一档**无法核实**（`SendInput` 只报告事件入队成功，目标程序
        // 收下再丢掉我们完全看不见；Chrome/Electron 这类目标连插入符都不给，
        // 实测过），所以唯一可靠的兜底就是"永远留一份"。改为默认开。
        //
        // 老配置里这个值是"从没动过"留下的默认 false，还是主人真的关过 ——
        // 两者在文件里长得一模一样，分不出来。按"漏掉主人说的话"比"覆盖一次
        // 剪贴板"更糟来取舍：统一打开。不想要的在设置里关掉即可，
        // 关掉之后 version 已经是 2，下次启动不会再被打开。
        if !cfg.options.keep_on_clipboard {
            cfg.options.keep_on_clipboard = true;
            crate::log::log("配置升级：识别结果改为默认留一份到剪贴板（可在设置里关掉）");
        }
    }
    // 2 → 3：千问旧默认模型 3.0 → 3.1。字符串精确匹配旧默认值：
    // 主人自己改过的模型（哪怕只差一个字符）都不动。
    // 这一步对**所有**低于当前版本的配置都要跑（从 version 1 一步跨上来的也要）。
    if cfg.qwen.model == QWEN_MODEL_LEGACY {
        cfg.qwen.model = QWEN_MODEL.into();
        crate::log::log("配置升级：千问默认模型已从 3.0 升级到 3.1");
    }
    cfg.version = CURRENT_VERSION;
    // 版本号本身就是要落盘的改动，所以这里一律返回 true（幂等靠上面那句早退保证）
    true
}

/// 手改配置可能把提示音音量写成 500 之类的怪数：夹回 0~200，
/// 免得界面滑块显示的数和实际播放的音量对不上。返回是否改动了配置（改了就该写回文件）。
fn clamp_sound_volume(cfg: &mut Config) -> bool {
    if cfg.options.sound_volume > SOUND_VOLUME_MAX {
        cfg.options.sound_volume = SOUND_VOLUME_MAX;
        true
    } else {
        false
    }
}

/// 把腾讯引擎名整理成现行格式：旧预览名已下线、空值用默认 `Hy-ASR`，
/// 主人自己填的其他引擎名只去首尾空白。读配置和导入备份都调用。
fn normalize_tencent_engine(cfg: &mut Config) -> bool {
    let current = cfg.tencent.engine_model_type.clone();
    let trimmed = current.trim();
    let next = if trimmed.is_empty() {
        TENCENT_ENGINE
    } else {
        canonical_tencent_engine(trimmed)
    };
    if next != current {
        cfg.tencent.engine_model_type = next.to_string();
        true
    } else {
        false
    }
}

/// 千问新增设置的范围兜底（读配置/导入备份都走这里）：
/// - 「取最近 N 条」夹回 1~5（默认 3）；
/// - 拾音模式只接受官方两个取值，其他值落回默认近场；
/// - 润色档位只接受 0（默认不传）或 1~4，其余落回 0；
///   已保存的合法值原样保留。
fn normalize_qwen_options(cfg: &mut Config) -> bool {
    let mut changed = false;
    let n = cfg
        .options
        .qwen_history_context_count
        .clamp(QWEN_CONTEXT_RECENT_MIN, QWEN_CONTEXT_RECENT_MAX);
    if n != cfg.options.qwen_history_context_count {
        cfg.options.qwen_history_context_count = n;
        changed = true;
    }
    let next_vad = canonical_qwen_vad_model(&cfg.options.qwen_vad_model);
    if cfg.options.qwen_vad_model != next_vad {
        cfg.options.qwen_vad_model = next_vad.to_string();
        changed = true;
    }
    let next_smooth_level = canonical_qwen_smooth_level(cfg.options.qwen_smooth_level);
    if cfg.options.qwen_smooth_level != next_smooth_level {
        cfg.options.qwen_smooth_level = next_smooth_level;
        changed = true;
    }
    changed
}

fn dir() -> Result<PathBuf> {
    crate::storage::data_dir().context("无法定位系统配置目录")
}

/// 返回 (配置, 是否首次运行即配置文件不存在)
pub fn load_or_default() -> Result<(Config, bool)> {
    load_from(&dir()?.join("config.json"))
}

/// 从指定文件读配置（`load_or_default` 的实现，**单独抽出来是为了能单测**：
/// 默认路径来自系统目录，测试里没法往里放坏文件）。
///
/// 返回 (配置, 是否首次运行即配置文件不存在)。
/// 语义注意：只有"文件不存在"才算首次运行，**读失败不算** —— 拿读失败当首次运行，
/// 会让界面显示成"全新安装"，主人以为自己的配置被清了。
fn load_from(file: &std::path::Path) -> Result<(Config, bool)> {
    // 只有“确认不存在”（NotFound）才算首次运行；元数据查询失败（权限/IO）不能
    // 当成文件不存在，否则会绕过备份保护、之后保存把原配置直接覆盖掉。
    match file.try_exists() {
        Ok(false) => return Ok((Config::default(), true)),
        Ok(true) => {}
        Err(e) => {
            if !backup_unreadable(file, &format!("无法确认文件是否存在：{e}")) {
                bail!("配置文件状态无法确认且无法先备份原文件，为避免覆盖原配置本次不启动：{e}");
            }
            return Ok((Config::default(), false));
        }
    }
    // 读失败（文件被写坏成非法 UTF-8、权限被拒、被独占锁住等）也回退默认值，而不是把
    // 错误往上抛：main 里的 `?` 传播出去后，release 版是 windows_subsystem="windows"，
    // 既没有控制台也不会写日志，主人只看到"双击毫无反应"，连哪里坏了都不知道。
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) => {
            if !backup_unreadable(file, &format!("读取失败：{e}")) {
                bail!("配置文件读取失败且无法先备份原文件，为避免覆盖原配置本次不启动：{e}");
            }
            return Ok((Config::default(), false));
        }
    };
    // ponytail: 配置损坏时回退默认值，不让用户被一个坏文件卡死
    match serde_json::from_str::<Config>(&text) {
        Ok(mut cfg) => {
            // WebDAV 密码（如已保存）用 DPAPI 解密回内存；失败只记日志，不阻止启动，
            // 由主人到「设备互联」页重新填写密码即可。日志绝不打印密码/密文。
            if let Err(e) = cfg.webdav.unseal_password() {
                crate::log::log(format!(
                    "已保存的 WebDAV 密码无法解密（可能更换了 Windows 账户或电脑，{e}）：请在「设备互联」页重新填写密码"
                ));
            }
            let volume_fixed = clamp_sound_volume(&mut cfg);
            let engine_fixed = normalize_tencent_engine(&mut cfg);
            let qwen_fixed = normalize_qwen_options(&mut cfg);
            let webdav_fixed = cfg.webdav.normalize();
            let migrated = migrate(&mut cfg);
            if migrated || volume_fixed || engine_fixed || qwen_fixed || webdav_fixed {
                // 写回**读的那个文件**（`save_to(file)`），不是默认路径：
                // 否则从一个非默认路径读进来时，会把主人真正的配置覆盖掉。
                if let Err(e) = cfg.save_to(file) {
                    // 写回失败不影响这次启动：内存里已经是新值，下次启动会再试一遍。
                    // 但必须留下痕迹 —— 否则主人下次开还是老样子，又会以为"没改"。
                    crate::log::log(format!("升级配置后写回失败（下次启动会再试一遍）: {e}"));
                }
            }
            if is_main_config_path(file)
                && !has_any_credential_or_webdav(&cfg)
                && file.with_file_name(PREV_CONFIG_FILE_NAME).is_file()
            {
                crate::log::log(
                    "当前配置中未填写 API Key 或 WebDAV，但检测到历史快照 config.prev.json，如非主动清空可查看恢复",
                );
            }
            Ok((cfg, false))
        }
        Err(e) => {
            // 不能用 eprintln!：release 下 windows_subsystem="windows"，没有控制台，
            // 这一行会直接消失。这里不是"恢复默认"就完了 —— 主人需要知道凭据为什么没了。
            if !backup_unreadable(file, &format!("解析失败：{e}")) {
                bail!("配置文件解析失败且无法先备份原文件，为避免覆盖原配置本次不启动：{e}");
            }
            // 本地 config.json 部分字段损坏：只把坏字段换回默认，其余设置全部保住。
            Ok((salvage_local_config(&text), false))
        }
    }
}

fn collect_json_leaves(v: &Value, path: &mut Vec<String>, out: &mut Vec<(Vec<String>, Value)>) {
    match v {
        Value::Object(map) if !map.is_empty() => {
            for (k, sub) in map {
                path.push(k.clone());
                collect_json_leaves(sub, path, out);
                path.pop();
            }
        }
        Value::Object(_) => {}
        _ => out.push((path.clone(), v.clone())),
    }
}

fn set_json_leaf(base: &mut Value, path: &[String], val: Value) -> bool {
    let Value::Object(map) = base else {
        return false;
    };
    if path.len() == 1 {
        map.insert(path[0].clone(), val);
        return true;
    }
    let child = map
        .entry(path[0].clone())
        .or_insert_with(|| Value::Object(Default::default()));
    set_json_leaf(child, &path[1..], val)
}

/// 整份配置解析失败时，按字段逐个试装到默认配置上：只有能通过 Config 反序列化的字段才保留。
///
/// 解析失败常常只是某一个字段写法不对，其余内容都是好的；原来只捞三把密钥，还会误走
/// `normalize_imported` 把本机 WebDAV 密码密文也清掉。这里保留好字段、仅替换坏字段，并走与
/// 正常本地读取一致的密码解密/规范化流程（不写回原文件，原坏文件已由 `.bad` 完整备份）。
fn salvage_local_config(text: &str) -> Config {
    let Ok(src) = serde_json::from_str::<Value>(text) else {
        return Config::default();
    };
    let Ok(mut merged) = serde_json::to_value(Config::default()) else {
        return Config::default();
    };
    let mut leaves = Vec::new();
    collect_json_leaves(&src, &mut Vec::new(), &mut leaves);
    let mut dropped = 0usize;
    for (path, val) in leaves {
        let mut next = merged.clone();
        if set_json_leaf(&mut next, &path, val) {
            if serde_json::from_value::<Config>(next.clone()).is_ok() {
                merged = next;
            } else {
                dropped += 1;
            }
        }
    }
    let mut cfg = serde_json::from_value::<Config>(merged).unwrap_or_default();
    if let Err(e) = cfg.webdav.unseal_password() {
        crate::log::log(format!(
            "已保存的 WebDAV 密码无法解密（{e}）：请在「设备互联」页重新填写密码"
        ));
    }
    let _ = clamp_sound_volume(&mut cfg);
    let _ = normalize_tencent_engine(&mut cfg);
    let _ = normalize_qwen_options(&mut cfg);
    let _ = cfg.webdav.normalize();
    let _ = migrate(&mut cfg);
    cfg.trim_text_fields();
    cfg.persistent.normalize();
    if dropped > 0 {
        crate::log::log(format!(
            "配置文件有 {dropped} 个字段写法无效，已仅将这些字段恢复默认，其余设置保持不变"
        ));
    }
    cfg
}

/// 读不出来 / 解析不了时，**先把原文件另存一份**，再退回默认值。
///
/// 为什么必须有这一步（审查时发现的真实数据丢失路径）：读失败可能是**临时**的
/// （文件被别的程序独占、杀软正在扫）。退回默认值之后，主人只要做了什么会写盘的
/// 操作（改个开关点保存，甚至只切一下主题就会立即落盘），就会把那个其实好好的
/// 配置文件覆盖成空配置 —— API Key 全部永久丢失，而且毫无提示。
/// 另存一份之后，最坏也能把它改回 `config.json` 救回来。
fn backup_unreadable(file: &std::path::Path, why: &str) -> bool {
    // 和历史/统计共用 storage 里同一份「.json.bad / .json.bad.N 不覆盖旧备份」实现，
    // 命名规则只有一处，避免三份实现日后跑偏。
    match crate::storage::backup_bad_file(file) {
        Ok(backup) => {
            crate::log::log(format!(
                "配置文件无法使用（{why}）：原文件已另存为 {}，本次先用默认配置启动。\
                 想恢复的话把它改回 config.json 即可。",
                backup.display()
            ));
            true
        }
        Err(e) => {
            crate::log::log(format!(
                "配置文件无法使用（{why}），而且另存备份也失败了（{e}）：\
                 为保护原文件，本次不启动，也绝不写入默认配置覆盖它。"
            ));
            false
        }
    }
}

/// 导入备份时把配置整理成当前版本该有的样子：老版本升级、音量夹回范围、
/// 接口地址/资源 ID/模型名去首尾空白（和界面点保存时的处理保持一致）。
pub(crate) fn normalize_imported(mut cfg: Config) -> Config {
    let _ = clamp_sound_volume(&mut cfg);
    let _ = normalize_tencent_engine(&mut cfg);
    let _ = normalize_qwen_options(&mut cfg);
    let _ = migrate(&mut cfg);
    cfg.trim_text_fields();
    // 备份里的持久输入手势也整理成规范写法（坏值回退默认，不把坏配置带进运行时）
    cfg.persistent.normalize();
    // 备份文件不携带 WebDAV 密码（也不接受手工塞进来的密文）：导入后需要重新填写
    cfg.webdav.clear_password();
    cfg
}

const PREV_CONFIG_FILE_NAME: &str = "config.prev.json";

fn is_main_config_path(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("config.json"))
}

/// 配置中是否包含任意非空 ASR 凭据或 WebDAV 连接信息（含 DPAPI 密码密文）。
fn has_any_credential_or_webdav(cfg: &Config) -> bool {
    !cfg.qwen.api_key.trim().is_empty()
        || !cfg.doubao.api_key.trim().is_empty()
        || !cfg.tencent.app_id.trim().is_empty()
        || !cfg.tencent.secret_id.trim().is_empty()
        || !cfg.tencent.secret_key.trim().is_empty()
        || !cfg.tencent.api_key.trim().is_empty()
        || !cfg.webdav.server_url.trim().is_empty()
        || !cfg.webdav.username.trim().is_empty()
        || !cfg.webdav.remote_path.trim().is_empty()
        || !cfg.webdav.password_enc.trim().is_empty()
}

/// 返回 `(是否需要备份旧文件, 是否有凭据/WebDAV 从非空变空)`。
///
/// 注意：DPAPI 每次加密都会加入随机盐，因此这里不直接比较密文字符串，
/// 只比较明文凭据字段与 WebDAV 地址/用户名/目录，以及「旧文件有密码密文而新文件没有」。
fn credential_change(old: &Config, next: &Config) -> (bool, bool) {
    if !has_any_credential_or_webdav(old) {
        return (false, false);
    }
    let pairs = [
        (old.qwen.api_key.trim(), next.qwen.api_key.trim()),
        (old.doubao.api_key.trim(), next.doubao.api_key.trim()),
        (old.tencent.app_id.trim(), next.tencent.app_id.trim()),
        (old.tencent.secret_id.trim(), next.tencent.secret_id.trim()),
        (
            old.tencent.secret_key.trim(),
            next.tencent.secret_key.trim(),
        ),
        (old.tencent.api_key.trim(), next.tencent.api_key.trim()),
        (old.webdav.server_url.trim(), next.webdav.server_url.trim()),
        (old.webdav.username.trim(), next.webdav.username.trim()),
        (
            old.webdav.remote_path.trim(),
            next.webdav.remote_path.trim(),
        ),
    ];
    let dropped_text = pairs.iter().any(|(a, b)| !a.is_empty() && b.is_empty());
    let changed_text = pairs.iter().any(|(a, b)| !a.is_empty() && a != b);
    let dropped_pw =
        !old.webdav.password_enc.trim().is_empty() && next.webdav.password_enc.trim().is_empty();
    (changed_text || dropped_pw, dropped_text || dropped_pw)
}

/// 覆盖正式的 `config.json` 前，若旧文件含有凭据/WebDAV 且即将被改动或清空，
/// 先原子保留一份原始副本 `config.prev.json`。
fn maybe_backup_prev(path: &std::path::Path, next: &Config) -> Result<()> {
    if !is_main_config_path(path) {
        return Ok(());
    }
    let old_bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            crate::log::log(format!(
                "保存配置前读取旧文件 {} 失败，跳过更新 config.prev.json：{e}",
                path.display()
            ));
            return Ok(());
        }
    };
    let Ok(old_cfg) = serde_json::from_slice::<Config>(&old_bytes) else {
        // 旧文件已损坏时由 load_from 另存 .json.bad；这里绝不拿损坏内容覆盖上一份好快照
        return Ok(());
    };
    let (changed, dropped) = credential_change(&old_cfg, next);
    if !changed {
        return Ok(());
    }
    let prev_path = path.with_file_name(PREV_CONFIG_FILE_NAME);
    if let Err(e) = crate::storage::atomic_write(&prev_path, &old_bytes) {
        if dropped {
            return Err(e).with_context(|| {
                format!(
                    "保存配置前备份旧凭据到 {} 失败，已中止覆盖以防数据丢失",
                    prev_path.display()
                )
            });
        }
        crate::log::log(format!(
            "保存配置前更新上一份快照 {} 失败（继续保存）：{e}",
            prev_path.display()
        ));
    } else if dropped {
        crate::log::log(format!(
            "检测到凭据或 WebDAV 配置被清空/减少，已先将旧配置备份至 {}",
            prev_path.display()
        ));
    }
    Ok(())
}

impl Config {
    /// 去掉接口地址 / 模型名 / 资源 ID / 各家密钥与腾讯实时凭据的首尾空白。
    ///
    /// 粘贴进来的这些字段常带空格或换行：校验时会被忽略（照样放行），实际建连却用原串
    /// → 报"非法接口地址"、404 或认证失败。界面点保存和导入备份都走这一处，口径保持一致。
    pub fn trim_text_fields(&mut self) {
        for field in [
            &mut self.qwen.api_key,
            &mut self.qwen.base_url,
            &mut self.qwen.base_url_v4,
            &mut self.qwen.model,
            &mut self.doubao.api_key,
            &mut self.doubao.resource_id,
            &mut self.tencent.api_key,
            &mut self.tencent.app_id,
            &mut self.tencent.secret_id,
            &mut self.tencent.secret_key,
            &mut self.tencent.engine_model_type,
            &mut self.tencent.base_url,
            &mut self.tencent.model,
            &mut self.options.qwen_smooth_prompt,
        ] {
            let trimmed = field.trim();
            if trimmed.len() != field.len() {
                *field = trimmed.to_string();
            }
        }
        self.persistent.start = self.persistent.start.trim().to_string();
        if let Some(stop) = &mut self.persistent.stop {
            *stop = stop.trim().to_string();
        }
        let _ = self.webdav.normalize();
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&dir()?.join("config.json"))
    }

    pub fn save_to(&self, path: &std::path::Path) -> Result<()> {
        // 绝不能把 WebDAV 明文密码写进配置文件：在内存副本里先用 DPAPI 加密成密文再序列化
        let mut disk = self.clone();
        disk.webdav.seal_password()?;
        maybe_backup_prev(path, &disk)?;
        let json = serde_json::to_string_pretty(&disk)?;
        crate::storage::atomic_write(path, json.as_bytes())?;
        Ok(())
    }

    /// 三家共有的开关里，这一项对当前服务商能不能拨：`Some(原因)` = 拨了也没用。
    ///
    /// 为什么必须有它：界面上宁可把开关灰掉并写清原因，也不能给主人一个
    /// 「看起来能拨、实际不接线」的假开关。判断依据全部来自各家官方文档
    /// （见 `docs/AI语音模型功能开关模块开发方案.md` 的能力核对表）。
    ///
    /// 只有"三家常驻的那两行"走这里；服务商专属的开关本来就只在该家显示，
    /// 不存在拨了没反应的问题。
    pub fn disabled_reason(&self, f: CommonFeature) -> Option<&'static str> {
        match (self.provider, f) {
            // 千问：官方明确「标点固定开启，不支持修改」
            (Provider::Qwen, CommonFeature::Punctuation) => {
                Some("千问流式模型固定添加标点，官方未提供关闭参数")
            }
            // 腾讯 Hy-ASR：官方只有 filter_punc（是否过滤句末句号，且限中文普通话
            // 引擎），不是「整体开关标点」；Hy-ASR 未提供该开关，如实禁用。
            (Provider::Tencent, CommonFeature::Punctuation) => {
                Some("腾讯 Hy-ASR 实时接口未提供整体标点开关（仅普通话引擎可过滤句末句号）")
            }
            // 千问：润色参数（disfluency_removal_enabled）官方在 message 与 4.0 流式版
            // 提供；3.1 / 3.0 流式版文档里没有，所以选它们时如实灰掉并说明。
            (Provider::Qwen, CommonFeature::Smooth) => {
                if qwen_model_supports_smooth(&self.qwen.model) {
                    None
                } else {
                    Some("当前模型无润色参数（选语音消息或 4.0 流式版可用）")
                }
            }
            // filter_modal 官方标注限中文普通话引擎；Hy-ASR 没有可用的语气词开关。
            (Provider::Tencent, CommonFeature::Smooth) => {
                Some("腾讯 Hy-ASR 实时接口由模型自动处理语气词，未提供可调开关")
            }
            _ => None,
        }
    }

    /// 当前服务商是否已填好可用凭据（M3 连通性测试与 M2 录音前校验用）
    pub fn credentials_ready(&self) -> bool {
        match self.provider {
            Provider::Qwen => {
                !self.qwen.api_key.trim().is_empty()
                    && !self.qwen.model.trim().is_empty()
                    // 只认 wss：明文 ws 会把 Authorization: Bearer <API Key> 裸着发出去
                    && valid_endpoint(self.qwen.active_url(), &["wss://"])
            }
            Provider::Doubao => {
                // 新版实时接口（模型 seed-asr-realtime-2.0）只需要 API Key。
                !self.doubao.api_key.trim().is_empty()
            }
            Provider::Tencent => {
                // 这里只检查“有没有填”。AppID 是否为纯数字由 signed_url 在连网前
                // 给出具体原因，避免这里只回一句笼统的“请填写凭据”把真实错误盖掉。
                !self.tencent.app_id.trim().is_empty()
                    && !self.tencent.secret_id.trim().is_empty()
                    && !self.tencent.secret_key.trim().is_empty()
                    && !self.tencent.engine_model_type.trim().is_empty()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_hardcoded_and_roundtrip() {
        let cfg = Config::default();
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cfg);
        assert_eq!(cfg.qwen.base_url, QWEN_URL);
        assert_eq!(cfg.qwen.model, QWEN_MODEL);
        assert_eq!(cfg.doubao.resource_id, DOUBAO_RESOURCE);
        assert_eq!(cfg.tencent.app_id, "");
        assert_eq!(cfg.tencent.secret_id, "");
        assert_eq!(cfg.tencent.secret_key, "");
        assert_eq!(cfg.tencent.engine_model_type, TENCENT_ENGINE);
        assert_eq!(TENCENT_ENGINE, "Hy-ASR");
    }

    /// 腾讯云只是云厂商，AI 模型品牌是混元：语音服务下拉显示「混元 (腾讯云)」、
    /// 性能统计下拉/表格显示「混元 Hunyuan」（与千问/豆包命名风格一致）。
    #[test]
    fn tencent_provider_uses_hunyuan_brand_name() {
        assert_eq!(Provider::Tencent.label(), "混元 (腾讯云)");
        assert_eq!(Provider::Tencent.short_label(), "混元 Hunyuan");
        assert_eq!(Provider::Qwen.label(), "千问（阿里云百炼）");
        assert_eq!(Provider::Qwen.short_label(), "千问 Qwen");
        assert_eq!(Provider::Doubao.label(), "豆包（火山引擎）");
        assert_eq!(Provider::Doubao.short_label(), "豆包 Doubao");
        // 配置序列化仍用稳定的内部键 tencent，不因展示名改动破坏老配置
        assert_eq!(
            serde_json::to_string(&Provider::Tencent).unwrap(),
            "\"tencent\""
        );
    }

    /// 粘贴进来的地址/模型名常带首尾空白：保存与导入备份都要去掉（含千问模型名，
    /// 以前列表里漏了它，导入备份时千问模型名带着空格落盘）。
    #[test]
    fn trim_text_fields_trims_endpoints_models_and_resource_id() {
        let mut cfg = Config::default();
        cfg.qwen.api_key = " sk-qwen-key \n".into();
        cfg.qwen.base_url = " wss://dash.example/ws \n".into();
        cfg.qwen.base_url_v4 =
            " wss://ws-example.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference \n".into();
        cfg.qwen.model = "  qwen-audio-3.1-asr-flash-message ".into();
        cfg.doubao.api_key = " sk-doubao-key ".into();
        cfg.tencent.api_key = " sk-tencent-legacy ".into();
        cfg.tencent.app_id = " 1259223000 ".into();
        cfg.tencent.secret_id = " AKIDtest ".into();
        cfg.tencent.secret_key = " secret-test ".into();
        cfg.tencent.engine_model_type = " 16k_zh_en ".into();
        cfg.doubao.resource_id = " vol.seedasr.sauc.duration ".into();
        cfg.options.qwen_smooth_prompt = " 去掉重复，保留原数字 \n".into();
        let normalized = normalize_imported(cfg);
        assert_eq!(normalized.qwen.api_key, "sk-qwen-key");
        assert_eq!(normalized.qwen.base_url, "wss://dash.example/ws");
        assert_eq!(
            normalized.qwen.base_url_v4,
            "wss://ws-example.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference"
        );
        assert_eq!(normalized.qwen.model, "qwen-audio-3.1-asr-flash-message");
        assert_eq!(normalized.doubao.api_key, "sk-doubao-key");
        assert_eq!(normalized.tencent.api_key, "sk-tencent-legacy");
        assert_eq!(normalized.tencent.app_id, "1259223000");
        assert_eq!(normalized.tencent.secret_id, "AKIDtest");
        assert_eq!(normalized.tencent.secret_key, "secret-test");
        assert_eq!(normalized.tencent.engine_model_type, "16k_zh_en");
        assert_eq!(normalized.doubao.resource_id, "vol.seedasr.sauc.duration");
        assert_eq!(
            normalized.options.qwen_smooth_prompt,
            "去掉重复，保留原数字"
        );
    }

    /// 主题字段对老配置文件必须是纯增量：文件里没有这一项就落回「跟随系统」，
    /// 主人升级后界面行为一个字都不变（不需要版本迁移）。
    #[test]
    fn theme_defaults_to_system_and_serializes_lowercase() {
        assert_eq!(
            serde_json::to_string(&ThemeMode::System).unwrap(),
            "\"system\""
        );
        assert_eq!(
            serde_json::to_string(&ThemeMode::Light).unwrap(),
            "\"light\""
        );
        assert_eq!(serde_json::to_string(&ThemeMode::Dark).unwrap(), "\"dark\"");
        // 老配置文件：没有任何 theme 字段
        let old: Config = serde_json::from_str(
            "{\"version\":2,\"provider\":\"qwen\",\"hotkey\":\"ctrl+win\",\
             \"qwen\":{},\"doubao\":{},\"tencent\":{},\"options\":{}}",
        )
        .expect("老配置文件必须能读进来");
        assert_eq!(old.theme, ThemeMode::System, "缺字段时默认跟随系统");
    }

    #[test]
    fn theme_new_soft_modes_serialize_and_old_values_keep_names() {
        for (mode, name) in [
            (ThemeMode::LightBlue, "light_blue"),
            (ThemeMode::Beige, "beige"),
            (ThemeMode::LightGreen, "light_green"),
        ] {
            let s = serde_json::to_string(&mode).unwrap();
            assert_eq!(s, format!("\"{name}\""), "新主题序列化名应简短可读");
            let back: ThemeMode = serde_json::from_str(&s).unwrap();
            assert_eq!(back, mode, "新主题必须能完整往返");
            let cfg: Config = serde_json::from_str(&format!("{{\"theme\":\"{name}\"}}")).unwrap();
            assert_eq!(cfg.theme, mode, "写进 config.json 的主题字符串必须能读回");
        }
        assert_eq!(
            serde_json::from_str::<ThemeMode>("\"light\"").unwrap(),
            ThemeMode::Light,
            "老配置里的 light 仍映射经典浅紫"
        );
        assert_eq!(
            serde_json::from_str::<ThemeMode>("\"dark\"").unwrap(),
            ThemeMode::Dark
        );
        assert_eq!(
            serde_json::from_str::<ThemeMode>("\"system\"").unwrap(),
            ThemeMode::System
        );
        assert!(
            serde_json::from_str::<ThemeMode>("\"not-a-theme\"").is_err(),
            "乱写主题名应报错走备份恢复，不能静默冒充另一套主题"
        );
    }

    #[test]
    fn single_bad_field_keeps_other_local_settings_and_password() {
        let dir = std::env::temp_dir().join(format!("bbvoxi_partial_bad_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        let mut good = Config::default();
        good.options.hotwords = "宝可梦,高达,BBVoxi".into();
        good.options.mic_device = "wasapi:mic-xyz".into();
        good.theme = ThemeMode::Beige;
        good.webdav.server_url = "https://dav.example.com/dav/".into();
        good.webdav.username = "tester".into();
        good.webdav.password_enc = "LOCAL_DPAPI_CIPHERTEXT".into();
        let mut v = serde_json::to_value(&good).unwrap();
        // 手滑把音量数字写成了字符串（整份 Config 反序列化因此失败）
        v["options"]["sound_volume"] = Value::String("100".into());
        std::fs::write(&path, serde_json::to_string_pretty(&v).unwrap()).unwrap();

        let (loaded, first_run) = load_from(&path).expect("单字段写错也必须能正常启动");
        assert!(!first_run, "配置文件已存在，不算首次运行");
        assert_eq!(
            loaded.options.hotwords, good.options.hotwords,
            "个人词典不能被重置"
        );
        assert_eq!(
            loaded.options.mic_device, good.options.mic_device,
            "麦克风选择不能被重置"
        );
        assert_eq!(loaded.theme, ThemeMode::Beige, "已选主题不能被重置");
        assert_eq!(loaded.webdav.server_url, good.webdav.server_url);
        assert_eq!(loaded.webdav.username, good.webdav.username);
        assert_eq!(
            loaded.webdav.password_enc, good.webdav.password_enc,
            "这是本机 config.json 恢复，不是导入备份，绝不能顺手清掉本机已存的密码密文"
        );
        assert_eq!(
            loaded.options.sound_volume,
            Config::default().options.sound_volume,
            "唯一写坏的字段应回默认值"
        );
        assert!(
            path.with_extension("json.bad").exists(),
            "原坏文件仍须先另存 .bad 备份"
        );

        // 坏的是 theme 枚举值本身：theme 回默认，其它好字段照样保住
        let mut v2 = serde_json::to_value(&good).unwrap();
        v2["theme"] = Value::String("not-a-real-theme".into());
        std::fs::write(&path, serde_json::to_string(&v2).unwrap()).unwrap();
        let (loaded2, _) = load_from(&path).expect("枚举值坏也能启动");
        assert_eq!(loaded2.theme, ThemeMode::System);
        assert_eq!(loaded2.options.hotwords, good.options.hotwords);
        assert_eq!(loaded2.webdav.password_enc, good.webdav.password_enc);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 默认快捷键必须是「Ctrl + Win」，而且必须真的能解析出来 ——
    /// 默认值写错一个词，首次启动就会在日志里报"快捷键无法解析"并悄悄回退。
    #[test]
    fn default_hotkey_is_ctrl_win() {
        let cfg = Config::default();
        assert_eq!(cfg.hotkey, "ctrl+win");
        let hk = crate::hotkey::parse(&cfg.hotkey).expect("默认快捷键必须能解析");
        assert!(hk.ctrl && hk.win && !hk.alt && !hk.shift);
        assert!(hk.is_pure_modifiers(), "默认组合不该带主键");
        assert_eq!(hk.display(), "Ctrl + Win");
        assert_eq!(hk.to_config(), cfg.hotkey, "存回配置还要是同一个写法");
    }

    /// 旧版默认值 Ctrl+` 必须自动升级成 Ctrl+Win。
    ///
    /// 这是主人"改了默认值却看不到变化"的根因：程序用已存在的配置文件里的值，
    /// 改代码里的默认值对它无效。这条测试守住升级这件事真的会发生。
    #[test]
    fn migrates_legacy_default_hotkey_to_ctrl_win() {
        let mut cfg = Config {
            hotkey: "ctrl+`".into(),
            ..Config::default()
        };
        assert!(
            migrate_legacy_default_hotkey(&mut cfg),
            "旧默认值必须被升级"
        );
        assert_eq!(cfg.hotkey, "ctrl+win");
        assert!(
            !migrate_legacy_default_hotkey(&mut cfg),
            "已经升级过就不能再动，否则每次启动都写一遍配置"
        );
    }

    /// 主人自己改过的组合，一个都不许动。
    ///
    /// 升级逻辑最容易犯的错就是"顺手把别人的设置也改了"：那样主人配好的
    /// Alt+Q 会在某次启动后悄悄变成 Ctrl+Win，而界面上不会有任何提示。
    #[test]
    fn migration_leaves_user_hotkeys_alone() {
        for user in [
            "ctrl+alt+a",
            "f9",
            "shift+win",
            "ctrl+shift",
            "alt+1",
            "ctrl+win",
        ] {
            let mut cfg = Config {
                hotkey: user.into(),
                ..Config::default()
            };
            assert!(
                !migrate_legacy_default_hotkey(&mut cfg),
                "{user} 不该被改写"
            );
            assert_eq!(cfg.hotkey, user, "{user} 必须原样保留");
        }
    }

    /// 回归（主人自己改的快捷键会被悄悄改回去）：**已经是当前版本的配置**，
    /// 哪怕快捷键正好等于旧版默认值（Ctrl+反引号键），也一个字都不许动。
    ///
    /// 旧实现每次都跑热键迁移，于是"版本已经是 2、主人明确设成 Ctrl+`"的配置
    /// 下次启动会被改回 Ctrl+Win —— 主人只会觉得"我改了它自己变回去了"。
    /// 这条与 `migration_leaves_user_hotkeys_alone` 的区别：那条测的是纯函数，
    /// 这条测的是"版本号决定要不要迁移"这层判断。
    #[test]
    fn migration_never_overwrites_a_current_config() {
        let mut cfg = Config {
            version: CURRENT_VERSION,
            hotkey: "ctrl+`".into(),
            ..Config::default()
        };
        assert!(!migrate(&mut cfg), "已是当前版本就不该动它");
        assert_eq!(cfg.hotkey, "ctrl+`", "主人自己设的快捷键被改回默认值了");
    }

    /// 升级后的配置要能真的存下来、读回来还是新值（否则只是内存里好看）。
    #[test]
    fn migrated_hotkey_survives_a_save_and_reload() {
        let dir = std::env::temp_dir().join(format!("bbvoxi_migrate_{}", uuid::Uuid::new_v4()));
        let path = dir.join("config.json");
        let mut cfg = Config {
            hotkey: "ctrl+`".into(),
            ..Config::default()
        };
        assert!(migrate_legacy_default_hotkey(&mut cfg));
        cfg.save_to(&path).unwrap();
        let back: Config = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back.hotkey, "ctrl+win");
        let hk = crate::hotkey::parse(&back.hotkey).unwrap();
        assert!(hk.ctrl && hk.win && hk.is_pure_modifiers());
    }

    /// 回归（千问 3.1 升级）：老配置里存的旧默认模型（3.0）必须自动升到 3.1。
    /// 与快捷键迁移同套路：只认"从没动过"的精确旧默认值。
    #[test]
    fn migrates_legacy_default_qwen_model_to_31() {
        let mut cfg = Config {
            version: 2,
            qwen: QwenConfig {
                model: QWEN_MODEL_LEGACY.into(),
                ..QwenConfig::default()
            },
            ..Config::default()
        };
        assert!(migrate(&mut cfg), "2 → 3 必须报告配置已改动");
        assert_eq!(cfg.qwen.model, QWEN_MODEL, "旧默认模型必须升到 3.1");
        assert_eq!(cfg.version, CURRENT_VERSION);
        // 已是当前版本：再跑一遍什么都不能动（幂等）
        assert!(!migrate(&mut cfg));
    }

    /// 主人自己填的模型名（如 fun-asr-realtime），哪怕只差一个字符，都不许动。
    #[test]
    fn migration_leaves_custom_qwen_models_alone() {
        let mut cfg = Config {
            version: 2,
            qwen: QwenConfig {
                model: "fun-asr-realtime".into(),
                ..QwenConfig::default()
            },
            ..Config::default()
        };
        assert!(migrate(&mut cfg), "版本号本身要写回（2 → 3）");
        assert_eq!(
            cfg.qwen.model, "fun-asr-realtime",
            "主人自己改过的模型必须原样保留"
        );
    }

    /// 回归（升级顺手改掉主人自己的设置）：停在 version 2 的配置（1.3.x 用户）
    /// 升到 1.4.0 时，**1→2 那两步绝不能再跑一遍**。
    ///
    /// 旧实现只有一道总闸（`version < CURRENT_VERSION` 就把三步全跑），于是
    /// 「1→2」的快捷键迁移与"强制打开留一份到剪贴板"被重复执行：主人自己关掉的
    /// 开关被重新打开（从此每说一句都顶掉剪贴板里刚复制的东西）、自己设成
    /// Ctrl+` 的快捷键被改回 Ctrl+Win，而界面上一句话都不说。
    /// 老的两条回归测试用的都是 `version: CURRENT_VERSION`，正好绕开真实的升级
    /// 路径，所以这个毛病一直没被抓到。
    #[test]
    fn migration_v2_leaves_user_choices_alone() {
        let mut cfg = Config {
            version: 2,
            hotkey: "ctrl+`".into(),
            ..Config::default()
        };
        cfg.options.keep_on_clipboard = false; // 主人在 1.3.3 里明确关掉的
        assert!(migrate(&mut cfg), "版本号本身要写回（2 → 3）");
        assert!(
            !cfg.options.keep_on_clipboard,
            "主人明确关掉的「留一份到剪贴板」被升级重新打开了"
        );
        assert_eq!(cfg.hotkey, "ctrl+`", "主人自己设的快捷键被改回默认值了");
        assert_eq!(cfg.version, CURRENT_VERSION);
    }

    /// 升级到当前版本之后，1→2 的两步再也不会动主人后来改的设置（幂等）
    #[test]
    fn migration_never_repeats_the_old_steps() {
        let mut cfg = Config {
            version: CURRENT_VERSION,
            hotkey: "ctrl+`".into(),
            ..Config::default()
        };
        cfg.options.keep_on_clipboard = false;
        assert!(!migrate(&mut cfg), "已是当前版本就不该动它");
        assert!(!cfg.options.keep_on_clipboard);
        assert_eq!(cfg.hotkey, "ctrl+`");
    }

    /// 新增的 hotwords / language / mic_device 字段对老配置是纯增量：
    /// 文件里没有就落回默认（空词表 / auto / 跟随系统默认麦克风），
    /// 行为与升级前完全一致。
    #[test]
    fn new_option_fields_default_for_old_configs() {
        let old: Config = serde_json::from_str(
            "{\"version\":2,\"provider\":\"qwen\",\"hotkey\":\"ctrl+win\",\
             \"qwen\":{},\"doubao\":{},\"tencent\":{},\"options\":{},\"theme\":\"system\"}",
        )
        .expect("老配置文件必须能读进来");
        assert_eq!(old.options.hotwords, "");
        assert!(old.options.hotwords_enabled, "老配置缺省时热词增强默认开");
        assert!(
            !old.options.qwen_history_context_enabled,
            "老配置缺省时千问上下文提示词默认关"
        );
        assert_eq!(
            old.options.qwen_history_context_count, QWEN_CONTEXT_RECENT_DEFAULT,
            "老配置缺省时取最近 3 条"
        );
        assert_eq!(
            old.options.qwen_vad_model, QWEN_VAD_NEAR,
            "老配置缺省时拾音模式默认近场"
        );
        assert_eq!(
            old.options.qwen_smooth_level, QWEN_SMOOTH_LEVEL_DEFAULT,
            "老配置缺省时润色档位默认 0（官方默认不传）"
        );
        assert_eq!(
            old.options.qwen_smooth_prompt, "",
            "老配置缺省时润色指令默认空"
        );
        assert!(!old.options.smooth, "老配置缺省时口语顺滑默认关");
        assert_eq!(
            old.options.mic_device, "",
            "老配置没有「麦克风」这一项时必须落回跟随系统默认设备"
        );
        // 默认值本身
        assert_eq!(Options::default().hotwords, "");
        assert_eq!(Options::default().mic_device, "");
    }

    /// 新增的「模型功能开关」字段对老配置必须是纯增量：
    /// 文件里没有这些键时，全部落回「与升级前完全一致」的行为，
    /// 这样就不需要加版本号、也不需要写迁移代码。
    #[test]
    fn model_feature_fields_default_to_current_behavior() {
        let old: Config = serde_json::from_str(
            "{\"version\":3,\"provider\":\"qwen\",\"hotkey\":\"ctrl+win\",\
             \"qwen\":{},\"doubao\":{},\"tencent\":{},\"options\":{}}",
        )
        .expect("老配置文件必须能读进来");
        assert!(old.options.itn, "升级前豆包的数字转换一直开着");
        assert_eq!(
            old.options.sentence_silence_ms, 0,
            "0 = 用官方默认（800ms），与升级前一致"
        );
        assert!(!old.options.keep_dialect, "升级前方言一律转普通话");
        assert_eq!(old.options.zh_variant, ZhVariant::Simplified);
        assert!(
            old.options.sensitive_words.is_empty(),
            "升级前不做敏感词过滤"
        );
        assert!(!old.options.first_word_accel, "升级前没有首字加速");
        // 默认值本身也要对（新装用户走这一条）
        assert_eq!(Options::default(), old.options);
    }

    /// 繁体选项写进配置文件必须是能看懂的小写串，不是数字。
    /// 千问新增设置：未配置时默认（上下文关、取最近 3 条、近场、口语顺滑关），
    /// 手改越界数字/非法拾音模式在读入和导入时夹回合法值，并写回文件。
    #[test]
    fn qwen_new_options_defaults_and_normalize_out_of_range_values() {
        let defaults = Options::default();
        assert!(!defaults.qwen_history_context_enabled);
        assert_eq!(defaults.qwen_history_context_count, 3);
        assert_eq!(defaults.qwen_vad_model, "near_meeting_16k");
        assert_eq!(defaults.qwen_smooth_level, 0);
        assert_eq!(defaults.qwen_smooth_prompt, "");
        assert!(!defaults.smooth);

        let mut cfg = Config::default();
        cfg.options.qwen_history_context_count = 0;
        cfg.options.qwen_vad_model = "bogus".into();
        cfg.options.qwen_smooth_level = 99;
        assert!(normalize_qwen_options(&mut cfg));
        assert_eq!(cfg.options.qwen_history_context_count, 1, "0 夹回下限 1");
        assert_eq!(
            cfg.options.qwen_vad_model, "near_meeting_16k",
            "非法拾音模式回落近场"
        );
        assert_eq!(
            cfg.options.qwen_smooth_level, 0,
            "越界润色档位回落 0（官方默认不传）"
        );

        cfg.options.qwen_history_context_count = 99;
        cfg.options.qwen_vad_model = " FAR_FIELD_MEETING_16K ".into();
        cfg.options.qwen_smooth_level = 4;
        assert!(normalize_qwen_options(&mut cfg));
        assert_eq!(cfg.options.qwen_history_context_count, 5, "99 夹回上限 5");
        assert_eq!(cfg.options.qwen_vad_model, "far_field_meeting_16k");
        assert_eq!(cfg.options.qwen_smooth_level, 4, "合法档位 1~4 原样保留");
        assert!(!normalize_qwen_options(&mut cfg), "已合法时不再改动");

        // 保存后读回完全一致（新字段确实落盘）
        let dir = std::env::temp_dir().join(format!("bbvoxi_qwen_opts_{}", uuid::Uuid::new_v4()));
        let path = dir.join("config.json");
        let saved = Config {
            options: Options {
                qwen_history_context_enabled: true,
                qwen_history_context_count: 5,
                qwen_vad_model: "far_field_meeting_16k".into(),
                qwen_smooth_level: 3,
                qwen_smooth_prompt: "去掉口头禅".into(),
                smooth: true,
                ..Options::default()
            },
            ..Config::default()
        };
        saved.save_to(&path).unwrap();
        let (loaded, _) = load_from(&path).expect("读回配置");
        assert_eq!(loaded, saved);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 繁体选项写进配置文件必须是能看懂的小写串，不是数字。
    #[test]
    fn zh_variant_serializes_readable_names() {
        for (v, s) in [
            (ZhVariant::Simplified, "\"simplified\""),
            (ZhVariant::Traditional, "\"traditional\""),
            (ZhVariant::Taiwan, "\"tw\""),
            (ZhVariant::HongKong, "\"hk\""),
        ] {
            assert_eq!(serde_json::to_string(&v).unwrap(), s);
            assert_eq!(serde_json::from_str::<ZhVariant>(s).unwrap(), v);
        }
    }

    /// 新开关必须能存下来、读回来还是同一个值（否则调了白调）。
    #[test]
    fn model_feature_flags_survive_a_save_and_reload() {
        let dir = std::env::temp_dir().join(format!("bbvoxi_flags_{}", uuid::Uuid::new_v4()));
        let path = dir.join("config.json");
        let cfg = Config {
            options: Options {
                itn: false,
                sentence_silence_ms: 1500,
                keep_dialect: true,
                zh_variant: ZhVariant::HongKong,
                sensitive_words: "密码\n身份证".into(),
                first_word_accel: true,
                hotwords_enabled: false,
                qwen_history_context_enabled: true,
                qwen_history_context_count: 5,
                qwen_vad_model: QWEN_VAD_FAR.into(),
                smooth: true,
                qwen_context: "我在做语音输入法".into(),
                ..Options::default()
            },
            ..Config::default()
        };
        cfg.save_to(&path).unwrap();
        let back: Config = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back, cfg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 录音悬浮条的配置对老文件必须是纯增量：没有这些字段时默认「显示、未锁定、
    /// 中号、默认底部居中」，不会因为升级丢配置或把老用户卡在奇怪状态。
    #[test]
    fn overlay_fields_default_for_old_configs() {
        let old: Config = serde_json::from_str(
            "{\"version\":3,\"provider\":\"qwen\",\"hotkey\":\"ctrl+win\",\
             \"qwen\":{},\"doubao\":{},\"tencent\":{},\"options\":{},\"theme\":\"system\"}",
        )
        .expect("老配置文件必须能读进来");
        assert!(old.options.show_recording_pill, "悬浮条默认显示");
        assert!(!old.options.overlay_locked, "默认未锁定（可拖动）");
        assert_eq!(old.options.overlay_size, OverlaySize::Medium, "默认中号");
        assert_eq!(old.options.overlay_pos, None, "默认位置由界面按底部居中算");
        assert_eq!(Options::default().overlay_size, OverlaySize::Medium);
        // 新装用户与老用户（缺省字段）拿到的默认值必须完全一致
        assert_eq!(old.options, Options::default());
    }

    /// 悬浮条的显示/锁定/大小/拖动位置必须能存下来、读回来还是同一个值。
    #[test]
    fn overlay_fields_survive_a_save_and_reload() {
        let dir = std::env::temp_dir().join(format!("bbvoxi_overlay_{}", uuid::Uuid::new_v4()));
        let path = dir.join("config.json");
        let cfg = Config {
            options: Options {
                show_recording_pill: false,
                overlay_locked: true,
                overlay_size: OverlaySize::Large,
                overlay_pos: Some([123, 456]),
                ..Options::default()
            },
            ..Config::default()
        };
        cfg.save_to(&path).unwrap();
        let back: Config = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back, cfg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 提示音的开关与音量：老文件没有这两项时默认「开、100%」，行为与升级前一致。
    #[test]
    fn sound_fields_default_for_old_configs() {
        let old: Config = serde_json::from_str(
            "{\"version\":3,\"provider\":\"qwen\",\"hotkey\":\"ctrl+win\",\
             \"qwen\":{},\"doubao\":{},\"tencent\":{},\"options\":{},\"theme\":\"system\"}",
        )
        .expect("老配置文件必须能读进来");
        assert!(old.options.sound_enabled, "提示音默认开");
        assert_eq!(old.options.sound_volume, SOUND_VOLUME_DEFAULT, "默认 100%");
        assert_eq!(old.options, Options::default());
    }

    /// 提示音开关与音量必须能存下来、读回来还是同一个值。
    #[test]
    fn sound_fields_survive_a_save_and_reload() {
        let dir = std::env::temp_dir().join(format!("bbvoxi_sound_{}", uuid::Uuid::new_v4()));
        let path = dir.join("config.json");
        let cfg = Config {
            options: Options {
                sound_enabled: false,
                sound_volume: 150,
                ..Options::default()
            },
            ..Config::default()
        };
        cfg.save_to(&path).unwrap();
        let back: Config = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back, cfg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 手改配置把音量写成 500：读进来夹回 200，并顺手写回文件修正。
    #[test]
    fn out_of_range_sound_volume_is_clamped_on_load() {
        let dir = std::env::temp_dir().join(format!("bbvoxi_vol_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let mut cfg = Config::default();
        cfg.options.sound_volume = 500;
        cfg.save_to(&path).unwrap();
        let (loaded, _) = load_from(&path).expect("可读配置应正常加载");
        assert_eq!(loaded.options.sound_volume, SOUND_VOLUME_MAX);
        let disk: Config = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            disk.options.sound_volume, SOUND_VOLUME_MAX,
            "修正后的音量要写回文件"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 悬浮条大小写进配置要是一眼看懂的小写字符串，不是数字。
    #[test]
    fn overlay_size_serializes_readable_names() {
        for (v, s) in [
            (OverlaySize::Small, "\"small\""),
            (OverlaySize::Medium, "\"medium\""),
            (OverlaySize::Large, "\"large\""),
        ] {
            assert_eq!(serde_json::to_string(&v).unwrap(), s);
            assert_eq!(serde_json::from_str::<OverlaySize>(s).unwrap(), v);
        }
    }

    /// 「这个开关对当前服务商能不能拨」必须说实话：
    /// 千问的标点/顺滑是假开关，豆包两个都能拨，腾讯两个都是假的；
    /// 数字转书面格式是豆包专属项，已不在通用开关判断里。
    #[test]
    fn disabled_reason_tells_the_truth_per_provider() {
        let qwen = Config::default();
        assert_eq!(qwen.provider, Provider::Qwen);
        assert!(qwen.disabled_reason(CommonFeature::Punctuation).is_some());
        assert!(qwen.disabled_reason(CommonFeature::Smooth).is_some());

        let doubao = Config {
            provider: Provider::Doubao,
            ..Config::default()
        };
        assert!(doubao.disabled_reason(CommonFeature::Punctuation).is_none());
        assert!(doubao.disabled_reason(CommonFeature::Smooth).is_none());

        let tencent = Config {
            provider: Provider::Tencent,
            ..Config::default()
        };
        let punc = tencent
            .disabled_reason(CommonFeature::Punctuation)
            .expect("腾讯 Hy-ASR 接口没有整体标点开关，必须说明");
        assert!(punc.contains("Hy-ASR"), "原因要写清真实能力：{punc}");
        assert!(
            tencent.disabled_reason(CommonFeature::Smooth).is_some(),
            "腾讯 Hy-ASR 接口没有语气词开关，不能给假开关"
        );
    }

    /// 腾讯切回实时 WebSocket 后，凭据恢复为官方 SDK 的 AppID / SecretID / SecretKey；
    /// 旧预览引擎名自动升到 `Hy-ASR`；只有 TokenHub API Key 的配置不能冒充已配置。
    #[test]
    fn tencent_realtime_credentials_are_required_and_preview_engine_is_upgraded() {
        let mut old: Config = serde_json::from_str(
            "{\"version\":3,\"provider\":\"tencent\",\
             \"tencent\":{\"app_id\":\"1259223000\",\"secret_id\":\"AKIDold\",\
             \"secret_key\":\"old\",\"engine_model_type\":\"Hy-ASR-3.0-preview\"},\
             \"options\":{\"tencent_modal_level\":2,\"tencent_filter_period\":true}}",
        )
        .expect("带旧实时凭据的老配置必须还能读");
        assert_eq!(old.tencent.app_id, "1259223000");
        assert_eq!(old.tencent.secret_id, "AKIDold");
        assert_eq!(old.tencent.secret_key, "old");
        assert!(old.credentials_ready(), "三项凭据齐全时算已配置");
        old = normalize_imported(old);
        assert_eq!(
            old.tencent.engine_model_type, TENCENT_ENGINE,
            "已改名的旧预览引擎要升到现行的 Hy-ASR"
        );
        // 实机截图里的错误值 hy-asr-3.0（TokenHub 同步模型名）也要自动纠正为 Hy-ASR
        let wrong_engine: Config = serde_json::from_str(
            "{\"version\":3,\"provider\":\"tencent\",\
             \"tencent\":{\"app_id\":\"1302405161\",\"secret_id\":\"AKIDtest\",\
             \"secret_key\":\"secret-test\",\"engine_model_type\":\"hy-asr-3.0\"}}",
        )
        .expect("带错误引擎名的配置必须能读");
        let fixed = normalize_imported(wrong_engine);
        assert_eq!(
            fixed.tencent.engine_model_type, TENCENT_ENGINE,
            "hy-asr-3.0 是 TokenHub 同步模型名，实时接口配置里必须纠正为 Hy-ASR"
        );

        // TokenHub 的 api_key / model / base_url 不参与实时鉴权，但必须原样保留在
        // 配置里（保存/导出/导入/抢救都不能把主人的旧 Key 静默丢掉）。
        let tokenhub: Config = serde_json::from_str(
            "{\"version\":3,\"provider\":\"tencent\",\
             \"tencent\":{\"api_key\":\"sk-tokenhub\",\"model\":\"hy-asr-3.0\",\
             \"base_url\":\"https://tokenhub.tencentmaas.com/v1/x\"}}",
        )
        .expect("只有 TokenHub 字段的老配置也必须能读");
        assert_eq!(tokenhub.tencent.engine_model_type, TENCENT_ENGINE);
        assert!(
            !tokenhub.credentials_ready(),
            "TokenHub API Key 不能用于实时接口"
        );
        assert_eq!(tokenhub.tencent.api_key, "sk-tokenhub");
        assert_eq!(tokenhub.tencent.model, "hy-asr-3.0");
        assert_eq!(
            tokenhub.tencent.base_url,
            "https://tokenhub.tencentmaas.com/v1/x"
        );
        let kept = normalize_imported(tokenhub);
        let saved = serde_json::to_string(&kept).unwrap();
        assert!(
            saved.contains("sk-tokenhub"),
            "旧 TokenHub Key 保存时不能丢：{saved}"
        );
        assert!(saved.contains("hy-asr-3.0"), "旧模型字段也要保留");

        let with_creds = Config {
            provider: Provider::Tencent,
            tencent: TencentConfig {
                app_id: "1259223000".into(),
                secret_id: "AKIDtest".into(),
                secret_key: "secret-test".into(),
                ..TencentConfig::default()
            },
            ..Config::default()
        };
        assert!(
            with_creds.credentials_ready(),
            "三项凭据齐全 + 默认引擎就该算配置完成"
        );
        for broken in [
            TencentConfig {
                app_id: " ".into(),
                ..with_creds.tencent.clone()
            },
            TencentConfig {
                secret_id: "  ".into(),
                ..with_creds.tencent.clone()
            },
            TencentConfig {
                secret_key: "".into(),
                ..with_creds.tencent.clone()
            },
            TencentConfig {
                engine_model_type: "  ".into(),
                ..with_creds.tencent.clone()
            },
        ] {
            let cfg = Config {
                tencent: broken,
                ..with_creds.clone()
            };
            assert!(!cfg.credentials_ready(), "缺凭据或空引擎都不能算已配置");
        }
    }

    /// 选中的麦克风必须真的存下来、读回来还是同一台（否则主人每次开机都要重选）。
    /// 存的是设备编号而不是名字：两台同型号麦克风名字一模一样，只有编号分得开。
    #[test]
    fn selected_microphone_survives_a_save_and_reload() {
        let dir = std::env::temp_dir().join(format!("bbvoxi_mic_{}", uuid::Uuid::new_v4()));
        let path = dir.join("config.json");
        let cfg = Config {
            options: Options {
                mic_device: "wasapi:{0.0.1.00000000}.{92bdc9f1-bcf9-4c64-b02e-dc429cb283f9}".into(),
                ..Options::default()
            },
            ..Config::default()
        };
        cfg.save_to(&path).unwrap();
        let back: Config = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back.options.mic_device, cfg.options.mic_device);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 千问模型下拉栏必须包含三个官方模型，而且默认值 3.1 仍在下拉第一项。
    #[test]
    fn qwen_model_presets_contain_both_official_models() {
        let names: Vec<&str> = QWEN_MODELS.iter().map(|(id, _)| *id).collect();
        assert!(names.contains(&"qwen-audio-3.1-asr-flash-streaming"));
        assert!(names.contains(&"qwen-audio-3.1-asr-flash-message"));
        assert!(names.contains(&"qwen-audio-4-asr-streaming"));
        assert_eq!(QWEN_MODELS[0].0, QWEN_MODEL, "默认模型要在下拉第一项");
        assert!(qwen_model_is_message("qwen-audio-3.1-asr-flash-message"));
        assert!(!qwen_model_is_message("qwen-audio-3.1-asr-flash-streaming"));
        assert!(!qwen_model_is_message("qwen-audio-3.0-asr-flash-streaming"));
        assert!(!qwen_model_is_message("qwen-audio-4-asr-streaming"));
        assert!(qwen_model_is_4_streaming("qwen-audio-4-asr-streaming"));
        assert!(qwen_model_is_4_streaming(
            "Qwen-Audio-4-ASR-Streaming-2026-12-30"
        ));
        assert!(
            !qwen_model_is_4_streaming("qwen-audio-4-asr"),
            "非流式 HTTP 模型不能误判成 4.0 流式版"
        );
        assert!(!qwen_model_is_4_streaming(
            "qwen-audio-3.1-asr-flash-streaming"
        ));
    }

    /// 千问「口语顺滑」：官方在 message 与 4.0 流式版提供润色参数，
    /// 选 3.1 / 3.0 流式模型时必须如实灰掉并说明，选 message 或 4.0 流式版时可用。
    #[test]
    fn qwen_smooth_availability_follows_model() {
        let mut cfg = Config::default();
        assert!(
            cfg.disabled_reason(CommonFeature::Smooth).is_some(),
            "3.1 流式模型没有润色参数，界面要灰掉并说明"
        );
        cfg.qwen.model = "qwen-audio-3.1-asr-flash-message".into();
        assert!(
            cfg.disabled_reason(CommonFeature::Smooth).is_none(),
            "message 模型官方支持润色，开关必须可用"
        );
        cfg.qwen.model = "qwen-audio-4-asr-streaming".into();
        assert!(
            cfg.disabled_reason(CommonFeature::Smooth).is_none(),
            "4.0 流式模型官方支持润色，开关必须可用"
        );
        cfg.qwen.model = "qwen-audio-4-asr".into();
        assert!(
            cfg.disabled_reason(CommonFeature::Smooth).is_some(),
            "非流式 4.0 HTTP 模型名不能被误判为支持流式润色"
        );
    }

    /// 豆包新版实时接口：延迟档位默认 high、三档取官方小写值；老配置没有该字段也要正常读入。
    #[test]
    fn doubao_delay_defaults_to_high_and_serializes_as_lowercase() {
        let cfg = Config::default();
        assert_eq!(cfg.doubao.delay, DoubaoDelay::High, "官方默认 high");
        for (value, text) in [
            (DoubaoDelay::Low, "low"),
            (DoubaoDelay::Medium, "medium"),
            (DoubaoDelay::High, "high"),
        ] {
            assert_eq!(value.as_api_str(), text);
            assert_eq!(
                serde_json::to_string(&value).unwrap(),
                format!("\"{text}\"")
            );
        }
        // 老配置里只有旧字段：照样读入，延迟档位落回官方默认 high
        let old: Config = serde_json::from_str(
            r#"{"provider":"doubao","doubao":{"api_key":"sk-old","high_accuracy":false,"resource_id":"vol.old"}}"#,
        )
        .expect("旧配置必须还能读");
        assert_eq!(old.doubao.delay, DoubaoDelay::High);
        assert!(
            old.credentials_ready(),
            "新版实时接口只需要 API Key，不再要求旧资源 ID"
        );
        let json = serde_json::to_string(&old).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back, old, "延迟档位保存后读回不变");
        assert_eq!(
            old.doubao.resource_id, "vol.old",
            "旧资源 ID 原样保留但不参与请求"
        );
    }

    /// 回归（配置读坏 / 被临时锁住时，密钥会被默认值盖掉 —— 再也找不回来）：
    /// 只要读不出来或解析不了，就必须**先把原文件另存一份**再退回默认值。
    ///
    /// 这条路径很阴：读失败可能是临时的（文件被独占、杀软在扫），退回默认值之后
    /// 主人随便点一下会写盘的东西（甚至只切个主题就会立即落盘），那个其实好好的
    /// 配置文件就被空配置覆盖了 —— API Key 永久丢失，界面上还什么都不说。
    #[test]
    fn unreadable_config_is_backed_up_before_falling_back() {
        let dir = std::env::temp_dir().join(format!("bbvoxi_badcfg_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        // 1) 写坏成非法 JSON：原文件必须被另存为 config.json.bad
        let broken = r#"{"provider":"qwen","qwen":{"api_key":"sk-主人的密钥"#; // 截断的 JSON
        std::fs::write(&path, broken).unwrap();
        let (cfg, first_run) = load_from(&path).expect("坏 JSON 在备份成功后应回退默认配置");
        assert!(!first_run, "读失败不算首次运行（界面不该显示成全新安装）");
        assert_eq!(cfg, Config::default(), "读不出来时先用默认值启动");
        let backup = path.with_extension("json.bad");
        assert!(backup.exists(), "必须留下备份，否则主人的密钥再也找不回来");
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            broken,
            "备份必须是原文件**一字不动**的内容"
        );
        assert!(path.exists(), "原文件也不能删（主人可能还要自己看）");

        // 1b) 再次写坏成另一份坏 JSON：不能覆盖第一次的备份，要另起 .bad.2
        let broken2 = r#"{"provider":"qwen","qwen":{"api_key":"sk-第二次坏"#;
        std::fs::write(&path, broken2).unwrap();
        let (_, first_run2) = load_from(&path).expect("第二次坏 JSON 备份成功后应回退默认配置");
        assert!(!first_run2);
        let backup2 = path.with_extension("json.bad.2");
        assert_eq!(
            std::fs::read_to_string(&backup2).unwrap(),
            broken2,
            "第二次坏配置应另存为 .bad.2"
        );
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            broken,
            "第一次坏配置的备份不能被覆盖丢失"
        );
        let _ = std::fs::remove_file(&backup2);

        // 2) 好文件：照常读出来，而且不该产生备份
        let _ = std::fs::remove_file(&backup);
        let good = Config {
            qwen: QwenConfig {
                api_key: "sk-正常的".into(),
                ..QwenConfig::default()
            },
            ..Config::default()
        };
        good.save_to(&path).unwrap();
        let (back, first_run) = load_from(&path).expect("正常配置应能读回");
        assert!(!first_run);
        assert_eq!(back.qwen.api_key, "sk-正常的");
        assert!(!backup.exists(), "正常读取不该产生备份文件");

        // 3) 文件不存在 = 首次运行
        let _ = std::fs::remove_file(&path);
        let (_, first_run) = load_from(&path).expect("文件不存在应视为首次运行");
        assert!(first_run, "文件不存在才算首次运行");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归：读失败且连备份也做不了时，必须拒绝启动，绝不能悄悄用默认配置把原文件盖掉。
    #[test]
    fn unreadable_config_without_backup_refuses_to_start() {
        let dir = std::env::temp_dir().join(format!("bbvoxi_nobackup_{}", uuid::Uuid::new_v4()));
        let path = dir.join("config.json");
        std::fs::create_dir_all(&path).unwrap(); // 路径是目录：读失败，复制备份也失败
        let result = load_from(&path);
        assert!(
            result.is_err(),
            "无法备份时不能返回可写的默认配置，否则下一次保存会毁掉原文件"
        );
        assert!(path.is_dir(), "原路径不得被改写覆盖");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_creates_dir_and_roundtrips() {
        let dir = std::env::temp_dir().join(format!("bbvoxi_selftest_{}", uuid::Uuid::new_v4()));
        let path = dir.join("config.json");
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = Config {
            provider: Provider::Doubao,
            ..Default::default()
        };
        cfg.save_to(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(serde_json::from_str::<Config>(&text).unwrap(), cfg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_backs_up_config_prev_only_when_credentials_or_webdav_change_or_drop() {
        let dir = std::env::temp_dir().join(format!("bbvoxi_prev_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let prev = dir.join(PREV_CONFIG_FILE_NAME);

        // 1) 初次写入有凭据配置：没有旧文件，不生成 config.prev.json
        let mut cfg = Config::default();
        cfg.qwen.api_key = "sk-qwen-a".into();
        cfg.webdav.server_url = "https://dav.example.com/dav/".into();
        cfg.webdav.username = "alice".into();
        cfg.webdav.password = "pw-secret".into();
        cfg.save_to(&path).unwrap();
        assert!(!prev.exists());

        // 2) 仅切换主题（DPAPI 密文因随机盐会变化）：不应触发无意义的快照覆盖
        cfg.theme = ThemeMode::Dark;
        cfg.save_to(&path).unwrap();
        assert!(
            !prev.exists(),
            "仅改主题（凭据/WebDAV 未变）不应写 config.prev.json"
        );

        // 3) 仅新增另一家密钥（旧凭据未改未删）：不触发快照
        cfg.doubao.api_key = "sk-doubao-a".into();
        cfg.save_to(&path).unwrap();
        assert!(!prev.exists());

        // 4) 覆盖成空配置：必须先保留含旧凭据与密文的 config.prev.json
        let before_wipe = std::fs::read_to_string(&path).unwrap();
        Config::default().save_to(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&prev).unwrap(), before_wipe);

        // 5) 再次保存空配置：旧文件已无凭据，绝不能冲掉 config.prev.json
        let empty_dark = Config {
            theme: ThemeMode::LightBlue,
            ..Default::default()
        };
        empty_dark.save_to(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&prev).unwrap(), before_wipe);

        // 6) 非 config.json 文件名（如 config.before-import.json）不产生 config.prev.json
        let other = dir.join("config.before-import.json");
        let other_prev = dir.join("config.before-import.prev.json");
        cfg.save_to(&other).unwrap();
        Config::default().save_to(&other).unwrap();
        assert!(!other_prev.exists());

        // 7) 更换现有密钥时应更新 config.prev.json 为更换前内容
        cfg.save_to(&path).unwrap();
        let before_rotate = std::fs::read_to_string(&path).unwrap();
        let mut rotated = cfg.clone();
        rotated.qwen.api_key = "sk-qwen-b".into();
        rotated.save_to(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&prev).unwrap(), before_rotate);

        // 8) 仅清空 WebDAV 密码（保留地址与用户名）也必须先备份
        let before_pw_drop = std::fs::read_to_string(&path).unwrap();
        let mut dropped_pw = rotated.clone();
        dropped_pw.webdav.password.clear();
        dropped_pw.save_to(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&prev).unwrap(), before_pw_drop);

        // 9) 凭据即将被清空但 config.prev.json 不可写（设为目录）：中止覆盖，保护原 config.json
        let _ = std::fs::remove_file(&prev);
        std::fs::create_dir(&prev).unwrap();
        let protected_before = std::fs::read_to_string(&path).unwrap();
        assert!(
            Config::default().save_to(&path).is_err(),
            "清空凭据前备份失败必须中止覆盖"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            protected_before,
            "中止后原 config.json 必须完整无损"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_fields_in_old_config_fall_back_to_defaults() {
        let back: Config = serde_json::from_str(r#"{"provider":"tencent"}"#).unwrap();
        assert_eq!(back.provider, Provider::Tencent);
        assert!(back.options.auto_punctuation);
        assert!(
            !back.options.smooth,
            "未配置口语顺滑时官方新默认应为 false（网络兼容不破）"
        );
        assert!(!back.credentials_ready());
    }

    /// 老配置文件里已经删掉的字段（如 max_record_secs）不能导致加载失败
    #[test]
    fn removed_field_in_old_config_is_ignored() {
        let raw = r#"{"provider":"qwen","options":{"auto_punctuation":false,"smooth":true,"max_record_secs":55}}"#;
        let cfg: Config = serde_json::from_str(raw).expect("旧配置必须还能读");
        assert_eq!(cfg.provider, Provider::Qwen);
        assert!(!cfg.options.auto_punctuation);
    }

    /// 老配置文件里没有这两个新开关，必须能读、且拿到我们定的默认值。
    /// 两者默认都**开**，理由见 `Options::default` 的说明：
    /// 字到底有没有打进目标程序**无法核实**，只有"永远留一份"才兜得住 ——
    /// 主人报的"输入没进去、剪贴板里也找不到"就是这个默认值造成的。
    #[test]
    fn clipboard_options_default_for_old_configs() {
        // 旧配置里的 clipboard_fallback（已删除的自动粘贴兜底）要被安静忽略，不能导致解析失败
        let cfg: Config =
            serde_json::from_str(r#"{"options":{"live_typing":true,"clipboard_fallback":false}}"#)
                .expect("旧配置必须还能读");
        assert!(cfg.options.keep_on_clipboard, "留一份应默认开");
    }

    /// 1 → 2 的迁移：老配置里 `keep_on_clipboard: false` 必须被打开，
    /// 否则主人升级后行为一点没变（他报的 bug 依旧）。同时 version 要写上去。
    #[test]
    fn migration_v1_turns_on_keep_on_clipboard() {
        let mut cfg = Config {
            version: 1,
            ..Config::default()
        };
        cfg.options.keep_on_clipboard = false; // 老默认值：关
        assert!(migrate(&mut cfg), "老版本必须被升级");
        assert!(cfg.options.keep_on_clipboard, "升级后应改为留一份");
        assert_eq!(cfg.version, CURRENT_VERSION);

        // 幂等：升级过之后不能再改，否则每次启动都写一遍配置
        assert!(!migrate(&mut cfg), "升级过一次就不该再改动");
    }

    /// 迁移过之后主人自己关掉的开关，绝不能被再次打开 ——
    /// 这是"升级逻辑顺手改掉主人设置"的现场，用户会当成程序不听话。
    #[test]
    fn migration_respects_a_later_explicit_choice() {
        let mut cfg = Config {
            version: CURRENT_VERSION,
            ..Config::default()
        };
        cfg.options.keep_on_clipboard = false;
        assert!(!migrate(&mut cfg), "已是当前版本就不该动它");
        assert!(
            !cfg.options.keep_on_clipboard,
            "主人升级后明确关掉的开关被重新打开了"
        );
    }

    /// 保存必须是"要么整体成功、要么旧文件原封不动"。
    ///
    /// 直接覆盖写的话，写到一半崩溃/断电会留下半截坏文件，下次启动只能静默
    /// 回退默认配置 —— 主人的 API Key 就这么没了。所以改成"先写临时文件、
    /// 再改名覆盖"，写临时文件失败时旧配置必须一个字都没动。
    #[test]
    fn failed_save_keeps_the_previous_config_intact() {
        let dir = std::env::temp_dir().join(format!("bbvoxi_atomic_{}", uuid::Uuid::new_v4()));
        let path = dir.join("config.json");
        let original = Config {
            provider: Provider::Qwen,
            ..Default::default()
        };
        original.save_to(&path).unwrap();
        assert!(
            !crate::storage::temp_path(&path).exists(),
            "保存成功后不该留下临时文件"
        );
        let before = std::fs::read_to_string(&path).unwrap();

        // 制造写入失败：在临时文件该在的位置放一个同名目录，写它必然失败。
        // 临时路径必须用 temp_path 算（带进程 id）：否则造出的障碍位置和程序真正
        // 写的位置对不上，这条测试就退化成"永远通过"，再坏也发现不了。
        std::fs::create_dir(crate::storage::temp_path(&path)).unwrap();
        let broken = Config {
            provider: Provider::Tencent,
            ..Default::default()
        };
        assert!(
            broken.save_to(&path).is_err(),
            "写临时文件失败时必须如实报错"
        );

        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(after, before, "保存失败时旧配置必须原封不动");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 接口地址校验：合法 https/wss 放行，缺主机名/协议头/含空白要拦下
    #[test]
    fn endpoint_validation_catches_typos_before_recording() {
        assert!(valid_endpoint(
            "https://example.com/v1/x",
            &["http://", "https://"]
        ));
        assert!(valid_endpoint(
            "  wss://dashscope.aliyuncs.com/api-ws/v1/inference  ",
            &["ws://", "wss://"]
        ));
        for bad in [
            "",
            "https://",
            "https:///path",
            "https:// host/x",
            "example.com/x",
        ] {
            assert!(
                !valid_endpoint(bad, &["http://", "https://"]),
                "非法地址应被拦下：{bad:?}"
            );
        }
        // 千问接口地址空掉/写坏时不能显示成已配置
        let mut cfg = Config::default();
        cfg.qwen.api_key = "sk-test".into();
        assert!(cfg.credentials_ready());
        cfg.qwen.base_url = "not-a-ws-url".into();
        assert!(!cfg.credentials_ready());
        cfg.qwen.base_url = "ws://example.com/ws".into();
        assert!(
            !cfg.credentials_ready(),
            "千问明文 ws:// 会把 API Key 明文发上网，不能算已配置"
        );
        // 3.1 与 4.0 接口地址相互独立：默认 4.0 留空，切换模型互不覆盖
        let mut q4 = Config::default();
        q4.qwen.api_key = "sk-test".into();
        assert_eq!(q4.qwen.active_url(), QWEN_URL);
        q4.qwen.model = "qwen-audio-3.1-asr-flash-message".into();
        assert_eq!(q4.qwen.active_url(), QWEN_URL, "两个 3.1 模型共用 base_url");
        q4.qwen.model = "qwen-audio-4-asr-streaming".into();
        assert_eq!(q4.qwen.active_url(), "", "首次切到 4.0 时地址必须默认留空");
        assert!(
            !q4.credentials_ready(),
            "4.0 地址为空时不能显示已配置或发起连接"
        );
        let ws4 = "wss://ws-example.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference";
        *q4.qwen.active_url_mut() = ws4.into();
        assert!(q4.credentials_ready());
        assert_eq!(q4.qwen.base_url, QWEN_URL, "填 4.0 地址不能覆盖 3.1 地址");
        assert_eq!(q4.qwen.base_url_v4, ws4);
        assert!(
            Provider::Qwen.secrets(&q4).contains(&ws4.to_string()),
            "4.0 专属地址含业务空间 ID，必须纳入脱敏清单"
        );
        q4.qwen.model = QWEN_MODEL.into();
        assert_eq!(q4.qwen.active_url(), QWEN_URL, "切回 3.1 自动使用 3.1 地址");
        assert_eq!(q4.qwen.base_url_v4, ws4, "切回 3.1 不能丢掉 4.0 地址");
        assert!(url_is_qwen_public_host(QWEN_URL));
        assert!(url_is_qwen_public_host(
            "WSS://DASHSCOPE.ALIYUNCS.COM.:443/api-ws/v1/inference"
        ));
        assert!(!url_is_qwen_public_host(ws4));
        assert!(!url_is_qwen_public_host(
            "wss://example.com/?ref=dashscope.aliyuncs.com"
        ));
        assert!(!url_is_qwen_public_host(
            "wss://foo.dashscope.aliyuncs.com/api-ws/v1/inference"
        ));
    }

    /// 临时文件名必须带上进程 id：两个实例同时保存时不会互相覆盖临时文件，
    /// 也就不会把对方写到一半的半截内容改名成正式配置（配置损坏、API Key 丢失）。
    #[test]
    fn temp_path_carries_process_id() {
        let path = std::path::Path::new("config.json");
        let tmp = crate::storage::temp_path(path);
        assert_eq!(
            tmp.file_name().unwrap().to_str().unwrap(),
            format!("config.{}.tmp", std::process::id())
        );
        assert_ne!(tmp, path, "临时文件不能就是目标文件本身（否则没有原子性）");
    }

    /// 老配置里没有 `clipboard_sync` 字段：必须能原样读进来，功能默认关闭，
    /// 原有千问 / 豆包 / 腾讯凭据一个都不能丢（回归：新增配置导致旧配置失效或重置）。
    #[test]
    fn old_config_without_clipboard_sync_loads_disabled_and_keeps_keys() {
        let old_json = r#"{
            "version": 3,
            "provider": "qwen",
            "hotkey": "ctrl+alt+q",
            "qwen": { "api_key": "sk-qwen-keep", "model": "qwen-audio-3.1-asr-flash-streaming", "base_url": "wss://dashscope.aliyuncs.com/api-ws/v1/inference" },
            "doubao": { "api_key": "doubao-keep", "resource_id": "volc.seedasr.sauc.duration", "delay": "high" },
            "tencent": { "app_id": "1250000000", "secret_id": "AKIDkeep", "secret_key": "tencent-keep", "engine_model_type": "Hy-ASR" },
            "options": { "keep_on_clipboard": false, "smooth": true },
            "theme": "dark"
        }"#;
        let cfg: Config = serde_json::from_str(old_json).expect("老配置必须能读取");
        assert!(
            !cfg.clipboard_sync.enabled,
            "老配置未开启设备互联时必须默认关闭"
        );
        assert_eq!(cfg.qwen.api_key, "sk-qwen-keep");
        assert_eq!(cfg.doubao.api_key, "doubao-keep");
        assert_eq!(cfg.tencent.app_id, "1250000000");
        assert_eq!(cfg.tencent.secret_id, "AKIDkeep");
        assert_eq!(cfg.tencent.secret_key, "tencent-keep");
        assert_eq!(cfg.hotkey, "ctrl+alt+q");
        assert_eq!(cfg.theme, ThemeMode::Dark);
        assert!(
            !cfg.options.keep_on_clipboard,
            "原有的剪贴板兜底选择必须保留"
        );

        // 导出再导入（normalize_imported）也不能丢掉已有凭据或把总开关擅自从关改开
        let imported = normalize_imported(cfg.clone());
        assert_eq!(imported, cfg);
    }

    #[test]
    fn clipboard_sync_enabled_roundtrips_independently_of_api_keys() {
        let mut cfg = Config::default();
        cfg.clipboard_sync.enabled = true;
        assert!(cfg.clipboard_sync.enabled);
        cfg.qwen.api_key = "sk-qwen-keep".into();
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(back.clipboard_sync.enabled);
        assert_eq!(back.qwen.api_key, "sk-qwen-keep");
        // 关闭总开关只改这一个字段，不碰凭据
        cfg.clipboard_sync.enabled = false;
        assert_eq!(cfg.qwen.api_key, "sk-qwen-keep");
    }

    /// WebDAV 默认关闭；老配置里没有 webdav 字段时读成默认值（不悄悄启用同步）。
    #[test]
    fn webdav_defaults_are_disabled_and_import_normalizes() {
        let d = WebdavConfig::default();
        assert!(!d.enabled, "WebDAV 默认必须关闭，由用户自己启用");
        assert!(d.auto_sync && d.sync_text && d.sync_image);
        assert_eq!(d.image_max_mb, WEBDAV_IMAGE_MAX_MB_DEFAULT);
        assert_eq!(d.pull_interval_seconds, WEBDAV_PULL_INTERVAL_DEFAULT_SECS);
        assert_eq!(
            d.pull_interval_seconds, 30,
            "拉取间隔默认 30 秒（与 Xime 插件一致）"
        );
        assert_eq!(d.pull_interval(), std::time::Duration::from_secs(30));
        assert!(d.server_url.is_empty() && d.username.is_empty() && d.remote_path.is_empty());

        let old_json = r#"{"version":3,"provider":"qwen","hotkey":"ctrl+win",
            "qwen":{},"doubao":{},"tencent":{},"options":{},"clipboard_sync":{"enabled":true}}"#;
        let cfg: Config = serde_json::from_str(old_json).expect("老配置必须能读");
        assert_eq!(cfg.webdav, WebdavConfig::default());
        assert!(cfg.clipboard_sync.enabled, "老字段要原样保留");

        let mut imported = Config::default();
        imported.webdav.server_url = "  https://host/dav/  ".into();
        imported.webdav.username = " alice\n".into();
        imported.webdav.remote_path = " xime ".into();
        imported.webdav.image_max_mb = 999;
        imported.webdav.pull_interval_seconds = 0;
        imported.webdav.password = "backup-plain".into();
        imported.webdav.password_enc = "cipher".into();
        let normalized = normalize_imported(imported);
        assert_eq!(normalized.webdav.server_url, "https://host/dav/");
        assert_eq!(normalized.webdav.username, "alice");
        assert_eq!(normalized.webdav.remote_path, "xime");
        assert_eq!(normalized.webdav.image_max_mb, WEBDAV_IMAGE_MAX_MB_MAX);
        assert_eq!(
            normalized.webdav.pull_interval_seconds, WEBDAV_PULL_INTERVAL_MIN_SECS,
            "0 秒应被夹回下限 1 秒"
        );
        // 上限同样夹回 600 秒，且 pull_interval() 始终返回夹紧后的值
        let mut over = WebdavConfig {
            pull_interval_seconds: 9999,
            ..WebdavConfig::default()
        };
        assert_eq!(over.pull_interval(), std::time::Duration::from_secs(600));
        over.normalize();
        assert_eq!(over.pull_interval_seconds, WEBDAV_PULL_INTERVAL_MAX_SECS);
        let under = WebdavConfig {
            pull_interval_seconds: 0,
            ..WebdavConfig::default()
        };
        assert_eq!(under.pull_interval(), std::time::Duration::from_secs(1));
        // 新字段会随配置 JSON 持久化并在读回后保留
        let mut saved = Config::default();
        saved.webdav.pull_interval_seconds = 123;
        let back: Config = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert_eq!(back.webdav.pull_interval_seconds, 123);
        assert!(
            normalized.webdav.password.is_empty() && normalized.webdav.password_enc.is_empty(),
            "备份导入不能携带 WebDAV 密码（无论明文还是密文）"
        );
    }

    /// WebDAV 密码必须经 DPAPI 加密后落盘：文件里绝无明文，重新加载能解回原密码。
    #[test]
    fn webdav_password_is_encrypted_on_disk_and_restored_on_load() {
        let dir = std::env::temp_dir().join(format!("bbvoxi-webdav-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let mut cfg = Config::default();
        cfg.webdav.enabled = true;
        cfg.webdav.server_url = "https://dav.example.com/dav".into();
        cfg.webdav.username = "alice".into();
        cfg.webdav.password = "p@ss-密码-123".into();
        cfg.save_to(&path).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("p@ss-密码-123"), "配置文件绝不能有明文密码");
        assert!(
            !raw.contains("\"password\""),
            "明文 password 字段不参与序列化"
        );
        assert!(raw.contains("password_enc"), "应保存 DPAPI 密文");
        // Debug 输出也不能泄露密码（记录日志/排障时的意外途径）
        let dump = format!("{:?}", cfg.webdav);
        assert!(
            !dump.contains("p@ss-密码-123"),
            "Debug 不能含明文密码：{dump}"
        );
        assert!(!dump.contains("\"password_enc\": \""), "{dump}");

        let (back, first_run) = load_from(&path).expect("应能正常读回");
        assert!(!first_run);
        assert!(back.webdav.enabled);
        assert_eq!(
            back.webdav.password, "p@ss-密码-123",
            "加载后应解密回原密码"
        );
        assert_eq!(back.webdav.username, "alice");

        // 空密码不写 password_enc 字段
        let mut empty = Config::default();
        empty.webdav.server_url = "https://dav.example.com/dav".into();
        empty.save_to(&path).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("password_enc"));
        let (back, _) = load_from(&path).unwrap();
        assert!(back.webdav.password.is_empty());

        // 密文损坏（比如换了电脑）：解密失败只记录，不阻止加载，不崩溃
        let mut broken = raw.clone();
        broken = broken.replace(
            "\"server_url\": \"https://dav.example.com/dav\"",
            "\"server_url\": \"https://dav.example.com/dav\", \"password_enc\": \"aGVsbG8=\"",
        );
        assert!(broken.contains("password_enc"), "测试构造的坏密文应写入");
        std::fs::write(&path, broken).unwrap();
        let (back, _) = load_from(&path).expect("密文解不开也不能阻止启动");
        assert!(back.webdav.password.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 持久输入默认配置：开关默认开、开始手势双击 Ctrl、暂停跟随开始键、标准速度。
    #[test]
    fn persistent_defaults_and_roundtrip() {
        let cfg = Config::default();
        assert!(cfg.persistent.enabled);
        assert_eq!(cfg.persistent.start, "double:ctrl");
        assert_eq!(cfg.persistent.stop, None);
        assert_eq!(cfg.persistent.double_tap_speed, DoubleTapSpeed::Normal);
        assert_eq!(DoubleTapSpeed::Fast.window_ms(), 300);
        assert_eq!(DoubleTapSpeed::Normal.window_ms(), 450);
        assert_eq!(DoubleTapSpeed::Slow.window_ms(), 600);

        let mut cfg = Config::default();
        cfg.persistent.start = "combo:win+shift".into();
        cfg.persistent.stop = Some("double:alt".into());
        cfg.persistent.double_tap_speed = DoubleTapSpeed::Slow;
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back.persistent, cfg.persistent);
        assert!(json.contains("\"double_tap_speed\":\"slow\""), "{json}");
    }

    /// 老配置没有 persistent 字段时用默认值；导入时坏手势回退默认、重复的暂停手势清空。
    #[test]
    fn persistent_old_config_and_import_normalization() {
        let mut value = serde_json::to_value(Config::default()).unwrap();
        value.as_object_mut().unwrap().remove("persistent");
        let old: Config = serde_json::from_value(value).unwrap();
        assert_eq!(old.persistent, PersistentInputConfig::default());

        let mut cfg = Config::default();
        cfg.persistent.start = "double:win".into();
        cfg.persistent.stop = Some("double:win".into());
        let normalized = normalize_imported(cfg);
        assert_eq!(normalized.persistent.start, "double:ctrl", "坏手势回退默认");
        assert_eq!(normalized.persistent.stop, None, "坏暂停手势清空");

        let mut cfg = Config::default();
        cfg.persistent.start = "double:alt".into();
        cfg.persistent.stop = Some("double:alt".into());
        let normalized = normalize_imported(cfg);
        assert_eq!(normalized.persistent.start, "double:alt");
        assert_eq!(
            normalized.persistent.stop, None,
            "与开始键相同的暂停手势清成跟随"
        );

        // 开始手势不能是单击型（回退默认）；暂停手势的单击型保留
        let mut cfg = Config::default();
        cfg.persistent.start = "tap:ctrl".into();
        cfg.persistent.stop = Some("tap:alt".into());
        let normalized = normalize_imported(cfg);
        assert_eq!(
            normalized.persistent.start, "double:ctrl",
            "开始手势不能是单击，回退默认"
        );
        assert_eq!(
            normalized.persistent.stop.as_deref(),
            Some("tap:alt"),
            "暂停手势单击型保留"
        );
    }
}
