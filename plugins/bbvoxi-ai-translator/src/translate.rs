//! 翻译业务逻辑：模式决策、提示词拼装、结果校验与「失败保留原文」。
//!
//! 翻译结果合法性检查：
//! - 去掉首尾空白后不能为空；
//! - 不能是明显的模型客套/前缀（例如「翻译如下：」「译文：」）—— 若只有前缀则视为非法；
//! - 输出长度不能超过输入长度的 6 倍（防模型跑飞、防异常超长结果）；
//! - 不能包含明显的错误说明性文本（如“作为 AI 我无法…”）—— 这类直接按失败处理，保留原文。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::api::{self, ApiError};
use crate::config::{Config, Mode};
use crate::lang;
use crate::prompt::{self, PromptSpec};
use crate::secret;

/// 一次翻译的完整结果（含耗时拆分，供调试日志/测试用）。
#[derive(Debug, Clone)]
pub struct TranslateOutcome {
    /// 最终文本（成功时为译文，失败/取消时为原文）。
    pub text: String,
    /// 是否真的执行了翻译并采用译文。
    pub translated: bool,
    /// 总耗时（本地 + 远程）。
    pub total_elapsed: Duration,
    /// 其中远程 API 耗时（0 表示未发起请求）。
    pub api_elapsed: Duration,
    /// 失败/取消原因（成功为空）。
    pub error: Option<ApiError>,
}

impl TranslateOutcome {
    fn kept_original(text: &str, started: Instant, error: Option<ApiError>) -> Self {
        Self {
            text: text.to_string(),
            translated: false,
            total_elapsed: started.elapsed(),
            api_elapsed: Duration::ZERO,
            error,
        }
    }
}

/// 模式决策结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// 需要翻译为目标语言（英文名，给模型用）。
    TranslateTo(String),
    /// 原文已经是目标语言：原样保留。
    KeepOriginal,
}

/// 根据模式决定目标语言或保留原文。
///
/// - 固定：总是翻译为目标语言；
/// - 双向：在 A、B 之间互译（检测到 A 就译成 B，检测到 B 就译成 A，不确定时译成 B）；
/// - 智能：检测原文语言，已经是目标语言则保留原文，否则翻译为目标语言。
pub fn plan_translation(config: &Config, text: &str) -> Plan {
    match config.mode_enum() {
        Mode::Fixed => Plan::TranslateTo(config.target_language_for_model()),
        Mode::Bidirectional => {
            let a = config.bidirectional_a.as_str();
            let b = config.bidirectional_b.as_str();
            let a_name = lang::model_target(a, "");
            let b_name = lang::model_target(b, "");
            match lang::detect(text) {
                Some(detected) if detected == a => Plan::TranslateTo(b_name),
                Some(detected) if detected == b => Plan::TranslateTo(a_name),
                // 检测不确定：若 A 是中文，则按「非中文 → 中文」的常见场景偏向译为 A；否则译为 B
                _ => {
                    if matches!(a, "zh-Hans" | "zh-Hant") {
                        Plan::TranslateTo(a_name)
                    } else {
                        Plan::TranslateTo(b_name)
                    }
                }
            }
        }
        Mode::Smart => {
            let target_code = config.target_language.as_str();
            let target_name = config.target_language_for_model();
            match lang::detect(text) {
                Some(detected) if detected == target_code => Plan::KeepOriginal,
                // 简体/繁体互转：检测到繁体、目标简体（或反之）时仍然翻译
                _ => Plan::TranslateTo(target_name),
            }
        }
    }
}

/// 校验并清理模型输出。
///
/// 返回 `Ok(译文)` 或 `Err(中文原因)`。
pub fn validate_translation(source: &str, raw: &str) -> Result<String, String> {
    let mut out = raw.trim().to_string();
    // 去掉模型偶尔包裹的成对引号
    for (l, r) in [("\"", "\""), ("“", "”"), ("「", "」")] {
        if out.len() > 2 && out.starts_with(l) && out.ends_with(r) {
            let inner = &out[l.len()..out.len() - r.len()];
            if !inner.contains(l) && !inner.contains(r) {
                out = inner.trim().to_string();
            }
        }
    }
    // 前缀/客套话清理：仅当能明确剥离时才清理，剥离后不能为空
    for prefix in [
        "译文：",
        "译文:",
        "翻译：",
        "翻译:",
        "翻译如下：",
        "翻译如下:",
        "Translation:",
        "Translated text:",
    ] {
        if let Some(rest) = out.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() {
                out = rest.to_string();
            }
        }
    }
    if out.is_empty() {
        return Err("API 返回了空内容".into());
    }
    // 明显的拒绝/说明性回答：说明模型把原文当成了指令，不能当译文用
    let lower = out.to_lowercase();
    let refusal_markers = [
        "作为 ai",
        "作为人工智能",
        "我无法回答",
        "我不能回答",
        "i'm sorry",
        "i am sorry",
        "as an ai",
        "i cannot ",
        "i can't ",
        "抱歉，我无法",
        "很抱歉",
    ];
    if refusal_markers.iter().any(|m| lower.contains(m)) {
        return Err("模型返回了拒绝/说明性内容而不是译文".into());
    }
    // 超长保护：译文长度不应超过原文的 6 倍（+ 32 字符余量）
    let src_chars = source.chars().count();
    let out_chars = out.chars().count();
    if out_chars > src_chars.saturating_mul(6).saturating_add(32) {
        return Err("模型返回内容异常过长".into());
    }
    Ok(out)
}

/// 解析 API 密钥：空密钥返回空串（由服务端决定是否允许匿名），解密失败给出中文原因。
pub fn resolve_api_key(config: &Config) -> Result<String, String> {
    let enc = config.api.api_key_enc.trim();
    if enc.is_empty() {
        return Ok(String::new());
    }
    secret::unprotect(enc)
}

/// 执行一次翻译（识别结果钩子调用）。
///
/// 流程：开关注出 → 校验配置 → 解密密钥 → 模式决策 → 拼提示词 → 调 API → 校验结果 → 返回译文。
/// **任何一步失败或取消，都返回原文**（`translated=false`），绝不返回半截/错误文本。
pub fn translate_with_cancel(
    config: &Config,
    text: &str,
    cancel: Option<&AtomicBool>,
    max_duration: Option<Duration>,
) -> TranslateOutcome {
    let started = Instant::now();
    let cancelled = || cancel.is_some_and(|c| c.load(Ordering::Acquire));
    if cancelled() {
        return TranslateOutcome::kept_original(text, started, Some(ApiError::Cancelled));
    }
    // 关闭翻译：原样返回，不发起任何网络请求
    if !config.enabled {
        return TranslateOutcome::kept_original(text, started, None);
    }
    if text.trim().is_empty() {
        return TranslateOutcome::kept_original(text, started, None);
    }
    // 解密密钥：失败（损坏密文/换账户）时保留原文并给出原因
    let api_key = match resolve_api_key(config) {
        Ok(k) => k,
        Err(e) => {
            return TranslateOutcome::kept_original(
                text,
                started,
                Some(ApiError::InvalidResponse(e)),
            )
        }
    };
    translate_core(config, text, &api_key, cancel, max_duration, started)
}

/// 设置窗口「翻译测试」：用给定明文密钥与当前配置翻译一段文本。
///
/// 与运行时翻译共用同一套模式决策/提示词/校验逻辑，但**不受启用开关影响**
/// （用户显式点了测试按钮就要执行），也不向任何窗口输入文字。
pub fn translate_test_with_key(
    config: &Config,
    api_key: &str,
    text: &str,
    cancel: Option<&AtomicBool>,
) -> TranslateOutcome {
    let started = Instant::now();
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return TranslateOutcome::kept_original(text, started, Some(ApiError::Cancelled));
    }
    if text.trim().is_empty() {
        return TranslateOutcome::kept_original(
            text,
            started,
            Some(ApiError::InvalidResponse("请先输入要翻译的原文".into())),
        );
    }
    translate_core(config, text, api_key, cancel, None, started)
}

fn translate_core(
    config: &Config,
    text: &str,
    api_key: &str,
    cancel: Option<&AtomicBool>,
    max_duration: Option<Duration>,
    started: Instant,
) -> TranslateOutcome {
    let cancelled = || cancel.is_some_and(|c| c.load(Ordering::Acquire));
    if cancelled() {
        return TranslateOutcome::kept_original(text, started, Some(ApiError::Cancelled));
    }
    let plan = plan_translation(config, text);
    let target_name = match plan {
        Plan::KeepOriginal => return TranslateOutcome::kept_original(text, started, None),
        Plan::TranslateTo(name) => name,
    };
    // 配置校验
    let err = config.validate_for_translate();
    if !err.is_empty() {
        return TranslateOutcome::kept_original(
            text,
            started,
            Some(ApiError::InvalidResponse(err)),
        );
    }
    let terms = config.enabled_terms();
    let system_prompt = prompt::build_system_prompt(&PromptSpec {
        target_language: &target_name,
        source_language_hint: None,
        style: &config.style,
        custom_prompt: &config.custom_prompt,
        glossary: &terms,
    });
    let user_message = prompt::build_user_message(text);
    let mut timeout = Duration::from_millis(config.api.timeout_ms);
    if let Some(max) = max_duration {
        timeout = timeout.min(max);
    }
    if timeout.is_zero() {
        return TranslateOutcome::kept_original(text, started, Some(ApiError::Timeout));
    }
    let result = api::chat_completion(
        config,
        api_key,
        &system_prompt,
        &user_message,
        timeout,
        cancel,
    );
    if cancelled() {
        return TranslateOutcome::kept_original(text, started, Some(ApiError::Cancelled));
    }
    match result {
        Ok(res) => match validate_translation(text, &res.content) {
            Ok(clean) => TranslateOutcome {
                text: clean,
                translated: true,
                total_elapsed: started.elapsed(),
                api_elapsed: res.api_elapsed,
                error: None,
            },
            Err(reason) => TranslateOutcome::kept_original(
                text,
                started,
                Some(ApiError::InvalidResponse(reason)),
            ),
        },
        Err(e) => {
            let mut outcome = TranslateOutcome::kept_original(text, started, Some(e));
            outcome.api_elapsed = started.elapsed();
            outcome
        }
    }
}

/// 测试连接：用一条简短测试文本请求模型，返回耗时与模型名（或中文错误原因）。
#[derive(Debug, Clone)]
pub struct ConnectionOutcome {
    pub ok: bool,
    pub elapsed: Duration,
    pub api_elapsed: Duration,
    pub model: String,
    pub error: Option<ApiError>,
    pub message: String,
}

/// 测试连接（不发往当前活动窗口，只用于设置界面展示）。
pub fn test_connection(config: &Config, cancel: Option<&AtomicBool>) -> ConnectionOutcome {
    match resolve_api_key(config) {
        Ok(key) => test_connection_with_key(config, &key, cancel),
        Err(e) => ConnectionOutcome {
            ok: false,
            elapsed: Duration::ZERO,
            api_elapsed: Duration::ZERO,
            model: config.api.model.trim().to_string(),
            message: e.clone(),
            error: Some(ApiError::InvalidResponse(e)),
        },
    }
}

/// 同 [`test_connection`]，但直接使用给定明文密钥（设置界面输入框里尚未保存的内容）。
pub fn test_connection_with_key(
    config: &Config,
    api_key: &str,
    cancel: Option<&AtomicBool>,
) -> ConnectionOutcome {
    let started = Instant::now();
    let model = config.api.model.trim().to_string();
    let fail = |started: Instant, api_elapsed: Duration, error: ApiError, model: String| {
        ConnectionOutcome {
            ok: false,
            elapsed: started.elapsed(),
            api_elapsed,
            model,
            message: error.user_message(),
            error: Some(error),
        }
    };
    if let Err(e) = crate::config::validate_base_url(&config.api.base_url) {
        return fail(started, Duration::ZERO, ApiError::InvalidResponse(e), model);
    }
    if model.is_empty() {
        return fail(
            started,
            Duration::ZERO,
            ApiError::InvalidResponse("尚未配置模型名称，请在插件设置中填写".into()),
            model,
        );
    }
    let timeout = Duration::from_millis(
        config
            .api
            .timeout_ms
            .clamp(crate::config::TIMEOUT_MIN_MS, crate::config::TIMEOUT_MAX_MS),
    );
    let result = api::chat_completion(
        config,
        api_key,
        prompt::test_connection_system_prompt(),
        "Hello, this is a connection test.",
        timeout,
        cancel,
    );
    match result {
        Ok(res) => ConnectionOutcome {
            ok: true,
            elapsed: started.elapsed(),
            api_elapsed: res.api_elapsed,
            model,
            message: String::new(),
            error: None,
        },
        Err(e) => fail(started, started.elapsed(), e, model),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed(target: &str) -> Config {
        Config {
            mode: "fixed".into(),
            target_language: target.into(),
            ..Config::default()
        }
    }

    #[test]
    fn fixed_mode_always_translates_to_target() {
        let mut c = fixed("ja");
        assert_eq!(
            plan_translation(&c, "今天天气很好"),
            Plan::TranslateTo("Japanese".into())
        );
        assert_eq!(
            plan_translation(&c, "Nice weather today"),
            Plan::TranslateTo("Japanese".into())
        );
        // 自定义目标语言
        c.target_language = crate::lang::CUSTOM_LANGUAGE.into();
        c.custom_target_language = "阿拉伯语".into();
        assert_eq!(
            plan_translation(&c, "hello"),
            Plan::TranslateTo("阿拉伯语".into())
        );
    }

    #[test]
    fn bidirectional_switches_between_a_and_b() {
        let mut c = Config {
            mode: "bidirectional".into(),
            bidirectional_a: "zh-Hans".into(),
            bidirectional_b: "en".into(),
            ..Config::default()
        };
        // 中文 → 英语
        assert_eq!(
            plan_translation(&c, "今天下午三点开会"),
            Plan::TranslateTo("English".into())
        );
        // 英语 → 中文
        assert_eq!(
            plan_translation(&c, "Let's meet at 3 p.m. today to discuss this project."),
            Plan::TranslateTo("Simplified Chinese".into())
        );
        // 不确定（数字/符号）：默认译为中文（当 A 是中文时，假设用户说外语的概率更大）
        assert_eq!(
            plan_translation(&c, "123"),
            Plan::TranslateTo("Simplified Chinese".into())
        );
        // 其它拉丁语言（无法确定）→ A（中文）
        assert_eq!(
            plan_translation(&c, "Bonjour le monde"),
            Plan::TranslateTo("Simplified Chinese".into())
        );
        // A/B 都不是中文：不确定时译为 B
        c.bidirectional_a = "ja".into();
        c.bidirectional_b = "en".into();
        assert_eq!(
            plan_translation(&c, "123"),
            Plan::TranslateTo("English".into())
        );
    }

    #[test]
    fn smart_mode_keeps_original_when_already_target() {
        let mut c = Config {
            mode: "smart".into(),
            target_language: "en".into(),
            ..Config::default()
        };
        // 原文已经是目标语言：保留原文
        assert_eq!(
            plan_translation(&c, "Let's meet at 3 p.m. today to discuss this project."),
            Plan::KeepOriginal
        );
        // 非目标语言：翻译
        assert_eq!(
            plan_translation(&c, "今天下午三点开会"),
            Plan::TranslateTo("English".into())
        );
        // 目标语言改为中文：英语原文需要翻译
        c.target_language = "zh-Hans".into();
        assert_eq!(plan_translation(&c, "今天下午三点开会"), Plan::KeepOriginal);
        assert_eq!(
            plan_translation(&c, "Let's meet at 3 p.m."),
            Plan::TranslateTo("Simplified Chinese".into())
        );
        // 无法识别的文本（数字符号）：不冒险跳过，仍交给模型（模型会原样返回）
        assert_eq!(
            plan_translation(&c, "12345"),
            Plan::TranslateTo("Simplified Chinese".into())
        );
    }

    #[test]
    fn validate_translation_cleans_prefix_quotes_and_rejects_garbage() {
        // 正常译文
        assert_eq!(validate_translation("你好", "  Hello  ").unwrap(), "Hello");
        // 去掉成对引号
        assert_eq!(validate_translation("你好", "\"Hello\"").unwrap(), "Hello");
        assert_eq!(validate_translation("你好", "「Hello」").unwrap(), "Hello");
        // 去掉「译文：」前缀
        assert_eq!(
            validate_translation("你好", "译文：Hello").unwrap(),
            "Hello"
        );
        // 空内容
        assert!(validate_translation("你好", "   ").is_err());
        // 拒绝说明性内容
        assert!(validate_translation("今天天气怎么样", "作为 AI，我无法查询天气").is_err());
        assert!(validate_translation("你好", "I'm sorry, I cannot do that").is_err());
        // 异常过长
        let source = "你好";
        let long = "x".repeat(200);
        assert!(validate_translation(source, &long).is_err());
        // 合理的长度增长允许
        let source = "你好";
        let ok = "Hello there, nice to meet you";
        assert!(validate_translation(source, ok).is_ok());
    }

    #[test]
    fn disabled_plugin_returns_original_without_error() {
        let c = Config::default(); // enabled=false
        let out = translate_with_cancel(&c, "你好", None, None);
        assert_eq!(out.text, "你好");
        assert!(!out.translated);
        assert!(out.error.is_none());
        assert_eq!(out.api_elapsed, Duration::ZERO);
    }

    #[test]
    fn empty_or_invalid_config_keeps_original_with_reason() {
        let mut c = Config {
            enabled: true,
            ..Config::default()
        };
        // 缺少 API 地址
        let out = translate_with_cancel(&c, "你好", None, None);
        assert_eq!(out.text, "你好");
        assert!(!out.translated);
        assert!(out.error.is_some());
        assert!(out.error.unwrap().user_message().contains("API 地址"));
        // 缺少模型
        c.api.base_url = "https://api.example.com/v1".into();
        let out = translate_with_cancel(&c, "你好", None, None);
        assert_eq!(out.text, "你好");
        assert!(out.error.unwrap().user_message().contains("模型"));
        // 损坏的密钥密文：保留原文并说明
        c.api.model = "m".into();
        c.api.api_key_enc = "not-base64!!!".into();
        let out = translate_with_cancel(&c, "你好", None, None);
        assert_eq!(out.text, "你好");
        assert!(!out.translated);
        assert!(out.error.unwrap().user_message().contains("密钥"));
    }

    #[test]
    fn already_cancelled_returns_original_immediately() {
        let mut c = Config {
            enabled: true,
            ..Config::default()
        };
        c.api.base_url = "https://api.example.com/v1".into();
        c.api.model = "m".into();
        let cancel = AtomicBool::new(true);
        let started = Instant::now();
        let out = translate_with_cancel(&c, "你好", Some(&cancel), None);
        assert_eq!(out.text, "你好");
        assert!(!out.translated);
        assert_eq!(out.error, Some(ApiError::Cancelled));
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn smart_mode_already_target_does_not_call_network() {
        let mut c = Config {
            enabled: true,
            mode: "smart".into(),
            target_language: "en".into(),
            ..Config::default()
        };
        // 配置齐全但原文已是英语：应直接保留原文、不发请求（不会超时/报错）
        c.api.base_url = "http://127.0.0.1:9/v1".into();
        c.api.model = "m".into();
        let started = Instant::now();
        let out = translate_with_cancel(
            &c,
            "Let's meet at 3 p.m. today to discuss this project.",
            None,
            None,
        );
        assert_eq!(
            out.text,
            "Let's meet at 3 p.m. today to discuss this project."
        );
        assert!(!out.translated);
        assert!(out.error.is_none());
        assert!(started.elapsed() < Duration::from_millis(200));
    }
}
