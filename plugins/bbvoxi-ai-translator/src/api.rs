//! OpenAI Chat Completions 兼容接口客户端。
//!
//! 设计要点：
//! - 复用同一个全局 `ureq::Agent`（连接池复用），不重复创建客户端；
//! - 每次请求单独设置总超时，且发送前/返回后都检查取消标记，取消后不返回任何译文；
//! - 只发送配置里明确启用的可选参数（未启用 `temperature`/`max_tokens` 时不发送）；
//! - 所有错误映射为可读中文，且绝不包含 API 密钥或原文/译文；
//! - 不自动重试（避免增加等待时间与重复计费）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::{chat_completions_url, Config};

/// API 响应体大小上限（2 MiB）：防止异常服务端把插件内存撑爆。
const MAX_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;

/// 全局共享的 HTTP 客户端（连接池复用）。
fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            // 4xx/5xx 不当作传输错误，便于读取状态码与错误体
            .http_status_as_error(false)
            .max_redirects(3)
            .user_agent(concat!("BBVoxi-AITranslator/", env!("CARGO_PKG_VERSION")))
            .build()
            .new_agent()
    })
}

/// API 调用失败的分类（错误码稳定，供日志与界面使用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// 调用方取消（不回复译文）。
    Cancelled,
    /// 请求超时。
    Timeout,
    /// 401/403：密钥无效或无权限。
    Auth(u16),
    /// 404：地址或模型不存在。
    NotFound,
    /// 429：限流/额度不足。
    RateLimited,
    /// 400 等请求被拒绝。
    BadRequest(String),
    /// 5xx 服务端错误。
    Server(u16),
    /// 网络层错误（DNS/连接/TLS/IO）。
    Network(String),
    /// 本地配置/输入校验失败（地址非法、缺少模型等），消息可直接展示给用户。
    Config(String),
    /// 返回 2xx 但内容为空。
    EmptyContent,
    /// 返回 2xx 但结构不是合法的 Chat Completions 响应。
    InvalidResponse(String),
}

impl ApiError {
    /// 稳定的错误类型码（写日志用，不含敏感内容）。
    pub fn code(&self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
            Self::Auth(_) => "auth",
            Self::NotFound => "not_found",
            Self::RateLimited => "rate_limited",
            Self::BadRequest(_) => "bad_request",
            Self::Server(_) => "server",
            Self::Network(_) => "network",
            Self::Config(_) => "config",
            Self::EmptyContent => "empty_content",
            Self::InvalidResponse(_) => "invalid_response",
        }
    }

    /// 面向用户的中文原因（绝不包含密钥）。
    pub fn user_message(&self) -> String {
        match self {
            Self::Cancelled => "已取消".into(),
            Self::Timeout => "请求超时：API 服务未在限定时间内返回".into(),
            Self::Auth(401) => "API 密钥无效或未提供（401），请检查插件设置中的密钥".into(),
            Self::Auth(403) => "API 密钥无权访问该模型或接口（403），请检查密钥权限".into(),
            Self::Auth(code) => format!("API 认证失败（{code}），请检查 API 密钥"),
            Self::NotFound => "API 地址或模型名称不存在（404），请检查 API 地址与模型名称".into(),
            Self::RateLimited => "API 请求过于频繁或额度不足（429 限流），请稍后再试".into(),
            Self::BadRequest(detail) => {
                if detail.is_empty() {
                    "请求被 API 服务拒绝（400），请检查模型名称与参数".into()
                } else {
                    format!("请求被 API 服务拒绝（400）：{detail}")
                }
            }
            Self::Server(code) => format!("API 服务暂时不可用（HTTP {code}），请稍后再试"),
            Self::Network(detail) => format!("网络连接失败：{detail}"),
            Self::Config(detail) => detail.clone(),
            Self::EmptyContent => "API 返回了空内容，已保留原文".into(),
            Self::InvalidResponse(detail) => format!("API 返回格式不正确：{detail}"),
        }
    }
}

/// 底层非流式 Chat Completions 调用结果。
#[derive(Debug, Clone)]
pub struct ChatResult {
    /// 模型返回的文本内容（已提取，未做业务校验）。
    pub content: String,
    /// 网络请求耗时（从发出到读完响应体）。
    pub api_elapsed: Duration,
}

/// 构造请求体：只包含必要字段与明确启用的可选参数。
pub fn build_request_body(
    model: &str,
    system_prompt: &str,
    user_message: &str,
    temperature: Option<f32>,
    max_tokens: Option<u32>,
) -> Value {
    let mut body = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": system_prompt},
            {"role": "user", "content": user_message},
        ],
        "stream": false,
    });
    if let Some(t) = temperature {
        if t.is_finite() {
            // 保留 3 位小数：避免 f32 转 f64 在 JSON 里出现 0.699999988 这种长尾
            let rounded = (t * 1000.0).round() / 1000.0;
            body["temperature"] = json!(rounded);
        }
    }
    if let Some(m) = max_tokens {
        body["max_tokens"] = json!(m);
    }
    body
}

/// 从 Chat Completions JSON 响应里提取 `choices[0].message.content`。
///
/// 兼容两种形态：content 是字符串，或是由 `{"type":"text","text":"..."}` 组成的数组。
pub fn extract_content(value: &Value) -> Result<String, ApiError> {
    let choices = value
        .get("choices")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::InvalidResponse("缺少 choices 字段".into()))?;
    let first = choices
        .first()
        .ok_or_else(|| ApiError::InvalidResponse("choices 为空".into()))?;
    let message = first.get("message");
    let content = message
        .and_then(|m| m.get("content"))
        .ok_or_else(|| ApiError::InvalidResponse("缺少 message.content 字段".into()))?;
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                if let Some(t) = part.get("text").and_then(Value::as_str) {
                    out.push_str(t);
                } else if let Some(s) = part.as_str() {
                    out.push_str(s);
                }
            }
            out
        }
        _ => {
            return Err(ApiError::InvalidResponse(
                "message.content 既不是字符串也不是数组".into(),
            ))
        }
    };
    if text.trim().is_empty() {
        return Err(ApiError::EmptyContent);
    }
    Ok(text)
}

/// 从错误响应体里提取 `error.message`（截断、去换行、脱敏），失败返回空串。
fn extract_error_detail(body: &str, api_key: &str) -> String {
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message").and_then(Value::as_str).map(str::to_owned))
                .or_else(|| v.get("message").and_then(Value::as_str).map(str::to_owned))
        })
        .unwrap_or_default();
    sanitize_detail(&detail, api_key)
}

fn sanitize_detail(raw: &str, api_key: &str) -> String {
    let mut s = raw.replace(['\r', '\n', '\t'], " ");
    if !api_key.is_empty() {
        s = s.replace(api_key, "***");
    }
    let s = s.trim();
    if s.chars().count() > 160 {
        format!("{}…", s.chars().take(160).collect::<String>())
    } else {
        s.to_string()
    }
}

/// 把通道中的 `Authorization: Bearer sk-...` 形态脱敏（防御性：正常错误不会含它）。
fn scrub_secret(text: &str, api_key: &str) -> String {
    let mut s = text.to_string();
    if !api_key.is_empty() {
        s = s.replace(api_key, "***");
    }
    s
}

fn map_transport_error(err: ureq::Error, api_key: &str) -> ApiError {
    match err {
        ureq::Error::Timeout(_) => ApiError::Timeout,
        ureq::Error::HostNotFound => {
            ApiError::Network("无法解析 API 域名，请检查 API 地址与网络/DNS".into())
        }
        ureq::Error::ConnectionFailed => {
            ApiError::Network("无法连接 API 服务，请检查地址、端口与网络".into())
        }
        ureq::Error::Io(e) => {
            let msg = scrub_secret(&e.to_string(), api_key);
            ApiError::Network(format!("连接中断：{msg}"))
        }
        ureq::Error::Tls(msg) => ApiError::Network(format!(
            "HTTPS 安全连接失败：{}",
            scrub_secret(msg, api_key)
        )),
        ureq::Error::BadUri(msg) => ApiError::Network(format!(
            "API 地址格式不正确：{}",
            scrub_secret(&msg, api_key)
        )),
        ureq::Error::BodyExceedsLimit(_) => ApiError::InvalidResponse("响应体超过大小上限".into()),
        ureq::Error::StatusCode(code) => {
            // 理论上 http_status_as_error(false) 下不会走到这里，保守映射
            ApiError::Server(code)
        }
        other => ApiError::Network(scrub_secret(&other.to_string(), api_key)),
    }
}

/// 发送一次非流式 Chat Completions 请求。
///
/// - `timeout`：总超时（覆盖 DNS、连接、发送、等待响应与读取响应体）；
/// - `cancel`：取消标记，发出前与返回后都会检查，置位后返回 [`ApiError::Cancelled`]；
/// - 返回的文本未做业务校验（可能为空，由 [`crate::translate`] 统一校验）。
pub fn chat_completion(
    config: &Config,
    api_key: &str,
    system_prompt: &str,
    user_message: &str,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<ChatResult, ApiError> {
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(ApiError::Cancelled);
    }
    let key = api_key.trim();
    // 密钥可留空（本地模型服务常不要求密钥）；但不允许控制字符/非 ASCII：
    // HTTP 头不接受它们，提前拒绝并给出中文原因，避免构造请求时 panic。
    if key.chars().any(|c| c.is_control() || !c.is_ascii()) {
        return Err(ApiError::Config(
            "API 密钥含有非法字符（只允许 ASCII 可见字符）".into(),
        ));
    }
    // 模型为空/地址非法时尽早失败（设置窗口测试连接直接给出原因；运行时配置校验也会拦截）
    if config.api.model.trim().is_empty() {
        return Err(ApiError::Config(
            "尚未配置模型名称，请在插件设置中填写".into(),
        ));
    }
    if let Err(e) = crate::config::validate_base_url(&config.api.base_url) {
        return Err(ApiError::Config(e));
    }
    let url = chat_completions_url(&config.api.base_url);
    let body_value = build_request_body(
        config.api.model.trim(),
        system_prompt,
        user_message,
        config
            .api
            .temperature_enabled
            .then_some(config.api.temperature),
        config
            .api
            .max_tokens_enabled
            .then_some(config.api.max_tokens),
    );
    let body_bytes = serde_json::to_vec(&body_value)
        .map_err(|e| ApiError::InvalidResponse(format!("请求序列化失败：{e}")))?;

    let started = Instant::now();
    let mut request = agent()
        .post(&url)
        .config()
        .timeout_global(Some(timeout))
        .build()
        .header("Content-Type", "application/json")
        .header("Accept", "application/json");
    if !key.is_empty() {
        request = request.header("Authorization", &format!("Bearer {key}"));
    }
    let mut resp = match request.send(body_bytes) {
        Ok(r) => r,
        Err(e) => {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Err(ApiError::Cancelled);
            }
            return Err(map_transport_error(e, api_key));
        }
    };
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(ApiError::Cancelled);
    }
    let status = resp.status().as_u16();
    let raw_body = match resp
        .body_mut()
        .with_config()
        .limit(MAX_RESPONSE_BYTES)
        .read_to_string()
    {
        Ok(b) => b,
        Err(e) => {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Err(ApiError::Cancelled);
            }
            return Err(map_transport_error(e, api_key));
        }
    };
    let api_elapsed = started.elapsed();
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(ApiError::Cancelled);
    }
    match status {
        200..=299 => {
            let value: Value = serde_json::from_str(&raw_body)
                .map_err(|_| ApiError::InvalidResponse("响应不是合法的 JSON".into()))?;
            // 有的服务端 200 也会带 error 字段
            if value.get("error").is_some() && value.get("choices").is_none() {
                let detail = extract_error_detail(&raw_body, api_key);
                return Err(ApiError::BadRequest(detail));
            }
            let content = extract_content(&value)?;
            Ok(ChatResult {
                content,
                api_elapsed,
            })
        }
        400 => {
            let detail = extract_error_detail(&raw_body, api_key);
            // 400 里也有模型不存在的常见情况
            let lower = detail.to_ascii_lowercase();
            if lower.contains("model")
                && (lower.contains("not found")
                    || lower.contains("does not exist")
                    || lower.contains("不存在"))
            {
                return Err(ApiError::NotFound);
            }
            Err(ApiError::BadRequest(detail))
        }
        401 => Err(ApiError::Auth(401)),
        403 => Err(ApiError::Auth(403)),
        404 => Err(ApiError::NotFound),
        429 => Err(ApiError::RateLimited),
        408 => Err(ApiError::Timeout),
        500..=599 => Err(ApiError::Server(status)),
        other => Err(ApiError::InvalidResponse(format!(
            "意外的 HTTP 状态码 {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        let mut c = Config::default();
        c.api.base_url = "https://api.example.com/v1".into();
        c.api.model = "test-model".into();
        c
    }

    #[test]
    fn request_body_includes_only_enabled_optional_params() {
        let body = build_request_body("m", "sys", "user", None, None);
        assert_eq!(body["model"], "m");
        assert_eq!(body["stream"], false);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][0]["content"], "sys");
        assert_eq!(body["messages"][1]["role"], "user");
        assert!(body.get("temperature").is_none());
        assert!(body.get("max_tokens").is_none());

        let body = build_request_body("m", "s", "u", Some(0.3), Some(512));
        let t = body["temperature"].as_f64().expect("应发送 temperature");
        assert!((t - 0.3).abs() < 1e-4, "temperature 精度不对：{t}");
        assert_eq!(body["max_tokens"], 512);

        // 非有限温度不发送
        let body = build_request_body("m", "s", "u", Some(f32::NAN), None);
        assert!(body.get("temperature").is_none());
    }

    #[test]
    fn extract_content_handles_string_array_and_bad_shapes() {
        let ok = json!({"choices":[{"message":{"role":"assistant","content":" 你好 "}}]});
        assert_eq!(extract_content(&ok).unwrap(), " 你好 ");
        let parts = json!({"choices":[{"message":{"content":[{"type":"text","text":"A"},{"type":"text","text":"B"}]}}]});
        assert_eq!(extract_content(&parts).unwrap(), "AB");
        // 空内容
        let empty = json!({"choices":[{"message":{"content":"   "}}]});
        assert_eq!(extract_content(&empty).unwrap_err(), ApiError::EmptyContent);
        // 缺字段
        assert!(matches!(
            extract_content(&json!({})).unwrap_err(),
            ApiError::InvalidResponse(_)
        ));
        assert!(matches!(
            extract_content(&json!({"choices":[]})).unwrap_err(),
            ApiError::InvalidResponse(_)
        ));
        assert!(matches!(
            extract_content(&json!({"choices":[{"message":{"content":null}}]})).unwrap_err(),
            ApiError::InvalidResponse(_)
        ));
    }

    #[test]
    fn error_mapping_has_chinese_messages_and_never_leaks_key() {
        let key = "sk-super-secret-key-123";
        for err in [
            ApiError::Cancelled,
            ApiError::Timeout,
            ApiError::Auth(401),
            ApiError::Auth(403),
            ApiError::NotFound,
            ApiError::RateLimited,
            ApiError::BadRequest("bad param".into()),
            ApiError::Server(500),
            ApiError::Network("连不上".into()),
            ApiError::EmptyContent,
            ApiError::InvalidResponse("x".into()),
        ] {
            let msg = err.user_message();
            assert!(!msg.is_empty());
            assert!(!msg.contains(key));
            assert!(!err.code().is_empty());
        }
        assert!(ApiError::Auth(401).user_message().contains("密钥"));
        assert!(ApiError::RateLimited.user_message().contains("429"));
    }

    #[test]
    fn error_body_detail_is_sanitized_and_truncated() {
        let body = r#"{"error":{"message":"Invalid key sk-abc123\nplease check"}}"#;
        let detail = extract_error_detail(body, "sk-abc123");
        assert!(!detail.contains('\n'));
        assert!(
            !detail.contains("sk-abc123"),
            "错误消息必须脱敏密钥：{detail}"
        );
        assert!(detail.contains("***"));
        let long = format!("{{\"error\":{{\"message\":\"{}\"}}}}", "x".repeat(500));
        let detail = extract_error_detail(&long, "");
        assert!(detail.chars().count() <= 161);
        assert_eq!(extract_error_detail("not json", ""), "");
    }

    #[test]
    fn transport_errors_map_to_expected_kinds() {
        assert_eq!(
            map_transport_error(ureq::Error::Timeout(ureq::Timeout::Global), "k"),
            ApiError::Timeout
        );
        assert!(matches!(
            map_transport_error(ureq::Error::HostNotFound, "k"),
            ApiError::Network(_)
        ));
        assert!(matches!(
            map_transport_error(ureq::Error::ConnectionFailed, "k"),
            ApiError::Network(_)
        ));
        let io = ureq::Error::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "reset sk-secret",
        ));
        let mapped = map_transport_error(io, "sk-secret");
        match &mapped {
            ApiError::Network(msg) => assert!(!msg.contains("sk-secret"), "{msg}"),
            other => panic!("应映射为网络错误：{other:?}"),
        }
    }

    #[test]
    fn chat_completion_rejects_before_network_when_cancelled_or_invalid_input() {
        let cancel = AtomicBool::new(true);
        let err = chat_completion(&cfg(), "k", "s", "u", Duration::from_secs(1), Some(&cancel))
            .unwrap_err();
        assert_eq!(err, ApiError::Cancelled);
        // 非 ASCII / 含控制字符的密钥：在发网络请求之前给出中文原因，不 panic
        for key in ["sk-密钥-中文", "sk-bad\nheader"] {
            let err =
                chat_completion(&cfg(), key, "s", "u", Duration::from_secs(1), None).unwrap_err();
            assert!(
                matches!(err, ApiError::Config(_)),
                "key={key:?} 应提前拒绝：{err:?}"
            );
        }
        // 空密钥允许（本地模型服务常不要求密钥）；到网络阶段才失败说明没被本地拦截
        let err =
            chat_completion(&cfg(), "", "s", "u", Duration::from_millis(120), None).unwrap_err();
        assert!(
            !matches!(err, ApiError::Config(_)),
            "空密钥不应被本地拦截：{err:?}"
        );
        let mut bad = cfg();
        bad.api.base_url = "http://evil.example.com/v1".into();
        let err = chat_completion(&bad, "k", "s", "u", Duration::from_secs(1), None).unwrap_err();
        assert!(err.user_message().contains("https"), "{err:?}");
        let mut no_model = cfg();
        no_model.api.model = "  ".into();
        let err =
            chat_completion(&no_model, "k", "s", "u", Duration::from_secs(1), None).unwrap_err();
        assert!(err.user_message().contains("模型"), "{err:?}");
    }
}
