//! OpenAI Chat Completions 兼容接口客户端。
//!
//! 设计要点：
//! - 复用同一个全局 `ureq::Agent`（连接池复用），不重复创建客户端；
//! - 每次请求单独设置总超时，且发送前/返回后都检查取消标记，取消后不返回任何译文；
//! - 只发送配置里明确启用的可选参数（未启用 `temperature`/`max_tokens` 时不发送）；
//! - 所有错误映射为可读中文，且绝不包含 API 密钥或原文/译文；
//! - 不自动重试（避免增加等待时间与重复计费）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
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
    /// 服务端是否仍返回了思考内容（`reasoning_content` / `reasoning` / `<think>` 块）。
    /// 用于「强制关闭 AI 思考」开启时检测关闭是否真的生效。
    pub thinking_detected: bool,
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

/// 关闭模型思考的参数风格（各家 OpenAI Chat Completions 兼容服务的常见约定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThinkingOffStyle {
    /// 不附加关闭思考参数（兜底：服务端拒绝所有关闭参数时仍能正常翻译）。
    None,
    /// 顶层 `enable_thinking: false`（阿里云百炼、通义、硅基流动等）。
    EnableThinking,
    /// `chat_template_kwargs: {enable_thinking: false, thinking: false}`
    /// （vLLM、SGLang、llama.cpp、LM Studio 等本地/局域网推理服务）。
    ChatTemplateKwargs,
    /// `reasoning_effort: "none"`（部分推理模型与 Ollama OpenAI 兼容端点）。
    ReasoningEffort,
    /// `thinking: {"type": "disabled"}`（火山方舟豆包、智谱 GLM、Kimi 等）。
    ThinkingObject,
    /// `reasoning: {"enabled": false}`（OpenRouter 等）。
    ReasoningObject,
    /// Ollama：`reasoning_effort: "none"` + `think: false`。
    Ollama,
    /// 本机/局域网通用组合：同时带上多种关闭思考开关，兼容性最好。
    LocalCombo,
}

impl ThinkingOffStyle {
    /// 把关闭思考参数写入请求体。
    fn apply(self, body: &mut Value) {
        match self {
            Self::None => {}
            Self::EnableThinking => {
                body["enable_thinking"] = json!(false);
            }
            Self::ChatTemplateKwargs => {
                body["chat_template_kwargs"] = json!({
                    "enable_thinking": false,
                    "thinking": false,
                });
            }
            Self::ReasoningEffort => {
                body["reasoning_effort"] = json!("none");
            }
            Self::ThinkingObject => {
                body["thinking"] = json!({"type": "disabled"});
            }
            Self::ReasoningObject => {
                body["reasoning"] = json!({"enabled": false});
            }
            Self::Ollama => {
                body["reasoning_effort"] = json!("none");
                body["think"] = json!(false);
            }
            Self::LocalCombo => {
                body["enable_thinking"] = json!(false);
                body["chat_template_kwargs"] = json!({
                    "enable_thinking": false,
                    "thinking": false,
                });
                body["reasoning_effort"] = json!("none");
                body["think"] = json!(false);
            }
        }
    }
}

/// 按 API 地址选择关闭思考的尝试顺序：已知服务商优先用它真正支持的参数，
/// 本机/局域网服务优先用通用组合；每个候选失败且错误明确是参数被拒时再试下一个，
/// 最后兜底 `None`（不带任何关闭参数）保证翻译本身不因关闭参数失败而不可用。
fn thinking_off_styles_for(base_url: &str) -> Vec<ThinkingOffStyle> {
    use ThinkingOffStyle::*;
    let (host, port) = crate::config::base_url_host_port(base_url);
    if host.ends_with("aliyuncs.com") || host.contains("dashscope") {
        vec![
            EnableThinking,
            ThinkingObject,
            ReasoningEffort,
            ReasoningObject,
            ChatTemplateKwargs,
            None,
        ]
    } else if host == "openrouter.ai" || host.ends_with(".openrouter.ai") {
        // OpenRouter 文档：reasoning.effort 支持 "none"（关闭推理），reasoning_effort 是它的简写
        vec![
            ReasoningEffort,
            ReasoningObject,
            EnableThinking,
            ThinkingObject,
            ChatTemplateKwargs,
            None,
        ]
    } else if host.ends_with("volces.com") || host == "volcengineapi.com" {
        vec![
            ThinkingObject,
            EnableThinking,
            ReasoningEffort,
            ReasoningObject,
            ChatTemplateKwargs,
            None,
        ]
    } else if host == "ollama.com" || host.ends_with(".ollama.com") || port == Some(11434) {
        vec![
            Ollama,
            LocalCombo,
            ChatTemplateKwargs,
            EnableThinking,
            ThinkingObject,
            ReasoningObject,
            None,
        ]
    } else if crate::config::is_local_or_lan_host(&host) {
        vec![
            LocalCombo,
            ChatTemplateKwargs,
            EnableThinking,
            Ollama,
            ThinkingObject,
            ReasoningObject,
            ReasoningEffort,
            None,
        ]
    } else {
        vec![
            EnableThinking,
            ThinkingObject,
            ReasoningObject,
            ReasoningEffort,
            ChatTemplateKwargs,
            None,
        ]
    }
}

/// 关闭思考参数风格的进程内缓存：同一「API 地址 + 模型」上次成功用哪种参数，
/// 下次直接先用它，避免每次翻译都重新试错被拒的参数。
fn thinking_style_cache() -> &'static Mutex<HashMap<String, ThinkingOffStyle>> {
    static CACHE: OnceLock<Mutex<HashMap<String, ThinkingOffStyle>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn thinking_cache_key(config: &Config) -> String {
    format!(
        "{}|{}",
        config.api.base_url.trim().to_ascii_lowercase(),
        config.api.model.trim()
    )
}

fn cached_thinking_style(key: &str) -> Option<ThinkingOffStyle> {
    thinking_style_cache()
        .lock()
        .ok()
        .and_then(|map| map.get(key).copied())
}

fn remember_thinking_style(key: &str, style: ThinkingOffStyle) {
    if let Ok(mut map) = thinking_style_cache().lock() {
        // 正常只会用到少数几个配置；超过上限直接清空，避免长期运行无限增长
        if map.len() >= 16 && !map.contains_key(key) {
            map.clear();
        }
        map.insert(key.to_string(), style);
    }
}

/// 服务端的 400/422 错误是否像是在拒绝关闭思考的附加参数。
///
/// 只在错误明确指向这些参数（或"多余字段/未知参数"类）时才换下一种参数重试；
/// 像 `invalid parameter max_tokens` 这种与思考无关的错误不会触发重试。
fn looks_like_thinking_param_rejection(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    let knobs = [
        "enable_thinking",
        "chat_template_kwargs",
        "reasoning_effort",
        "thinking",
        "reasoning",
        "think",
    ];
    if knobs.iter().any(|k| lower.contains(k)) {
        return true;
    }
    [
        "extra inputs",
        "extra fields",
        "extra_forbidden",
        "additional properties",
        "unknown parameter",
        "unexpected parameter",
        "unrecognized request argument",
        "未知参数",
        "多余字段",
        "未识别",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

/// 去掉内容里的 `<think>...</think>` 思考块（部分服务端不解析思考标签，会直接塞进 content）。
fn strip_think_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let Some(start) = rest.find("<think>") else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        let after = &rest[start + "<think>".len()..];
        if let Some(end) = after.find("</think>") {
            rest = &after[end + "</think>".len()..];
        } else {
            // 没有闭合标签（被截断/未完成的思考）：后面全部丢弃
            break;
        }
    }
    out
}

/// 文本里是否存在非空 `<think>...</think>` 思考块。
fn has_nonempty_think_block(text: &str) -> bool {
    let mut rest = text;
    while let Some(start) = rest.find("<think>") {
        let after = &rest[start + "<think>".len()..];
        if let Some(end) = after.find("</think>") {
            if !after[..end].trim().is_empty() {
                return true;
            }
            rest = &after[end + "</think>".len()..];
        } else {
            return !after.trim().is_empty();
        }
    }
    false
}

/// 响应里是否仍带有思考内容（独立字段或 content 内的 `<think>` 块）。
fn response_has_thinking(value: &Value) -> bool {
    let Some(message) = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|first| first.get("message"))
    else {
        return false;
    };
    for key in ["reasoning_content", "reasoning", "thinking"] {
        let Some(v) = message.get(key) else {
            continue;
        };
        let present = match v {
            Value::String(s) => !s.trim().is_empty(),
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
            _ => false,
        };
        if present {
            return true;
        }
    }
    let raw = match message.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    };
    has_nonempty_think_block(&raw)
}

/// 从 Chat Completions JSON 响应里提取 `choices[0].message.content`。
///
/// 兼容两种形态：content 是字符串，或是由 `{"type":"text","text":"..."}` 组成的数组；
/// 若内容里混入了模型未解析的 `<think>...</think>` 思考块，会先剥离再返回。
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
    let text = strip_think_blocks(&text);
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
/// - `timeout`：总超时（覆盖 DNS、连接、发送、等待响应与读取响应体；开启「强制关闭 AI 思考」
///   需要降级重试时按所有尝试合计的总时限计算）；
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
    let started = Instant::now();
    let deadline = started + timeout;
    let authorization = (!key.is_empty()).then(|| format!("Bearer {key}"));
    let cache_key = config
        .api
        .disable_thinking
        .then(|| thinking_cache_key(config));
    let mut styles = if config.api.disable_thinking {
        thinking_off_styles_for(&config.api.base_url)
    } else {
        vec![ThinkingOffStyle::None]
    };
    // 上次成功的关闭思考参数放到最前面，避免每次都重试被服务端拒绝的参数
    if let Some(cached) = cache_key.as_deref().and_then(cached_thinking_style) {
        styles.retain(|s| *s != cached);
        styles.insert(0, cached);
    }
    let mut last_error: Option<ApiError> = None;
    for (index, style) in styles.iter().enumerate() {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(ApiError::Cancelled);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ApiError::Timeout);
        }
        let mut body_value = build_request_body(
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
        style.apply(&mut body_value);
        let body_bytes = serde_json::to_vec(&body_value)
            .map_err(|e| ApiError::InvalidResponse(format!("请求序列化失败：{e}")))?;
        match send_chat_request(
            &url,
            body_bytes,
            authorization.as_deref(),
            remaining,
            cancel,
            api_key,
            started,
        ) {
            Ok(result) => {
                if let Some(key) = cache_key.as_deref() {
                    remember_thinking_style(key, *style);
                }
                return Ok(result);
            }
            Err(err) => {
                // 只有服务端明确拒绝关闭思考参数时才换下一种参数；其余错误原样返回，避免无谓重试
                let retryable = matches!(
                    &err,
                    ApiError::BadRequest(detail) if looks_like_thinking_param_rejection(detail)
                ) && styles.len() > index + 1;
                last_error = Some(err);
                if !retryable {
                    break;
                }
            }
        }
    }
    Err(last_error.unwrap_or(ApiError::Cancelled))
}

/// 发送一次已经构造好的请求体并解析响应。
#[allow(clippy::too_many_arguments)]
fn send_chat_request(
    url: &str,
    body_bytes: Vec<u8>,
    authorization: Option<&str>,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
    api_key: &str,
    started: Instant,
) -> Result<ChatResult, ApiError> {
    let mut request = agent()
        .post(url)
        .config()
        .timeout_global(Some(timeout))
        .build()
        .header("Content-Type", "application/json")
        .header("Accept", "application/json");
    if let Some(auth) = authorization {
        request = request.header("Authorization", auth);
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
            let thinking_detected = response_has_thinking(&value);
            let content = extract_content(&value)?;
            Ok(ChatResult {
                content,
                api_elapsed,
                thinking_detected,
            })
        }
        400 | 422 => {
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

    #[test]
    fn thinking_off_plan_picks_provider_specific_style_first_and_always_ends_with_none() {
        let cases: [(&str, ThinkingOffStyle); 6] = [
            (
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
                ThinkingOffStyle::EnableThinking,
            ),
            (
                "https://openrouter.ai/api/v1",
                ThinkingOffStyle::ReasoningEffort,
            ),
            (
                "https://ark.cn-beijing.volces.com/api/v3",
                ThinkingOffStyle::ThinkingObject,
            ),
            ("http://localhost:11434/v1", ThinkingOffStyle::Ollama),
            ("http://192.168.1.8:17864/v1", ThinkingOffStyle::LocalCombo),
            (
                "https://api.example.com/v1",
                ThinkingOffStyle::EnableThinking,
            ),
        ];
        for (url, first) in cases {
            let plan = thinking_off_styles_for(url);
            assert_eq!(plan.first(), Some(&first), "{url} 首选风格不对：{plan:?}");
            assert_eq!(
                plan.last(),
                Some(&ThinkingOffStyle::None),
                "{url} 必须以 None 兜底"
            );
            // 不能有连续重复
            for w in plan.windows(2) {
                assert_ne!(w[0], w[1], "{url} 尝试序列存在重复：{plan:?}");
            }
        }
        // Ollama 的 11434 端口即使换主机也识别为 Ollama
        assert_eq!(
            thinking_off_styles_for("http://192.168.1.8:11434/v1").first(),
            Some(&ThinkingOffStyle::Ollama)
        );
    }

    #[test]
    fn thinking_off_styles_write_the_expected_request_fields() {
        let mut body = json!({"model": "m"});
        ThinkingOffStyle::EnableThinking.apply(&mut body);
        assert_eq!(body["enable_thinking"], false);

        let mut body = json!({"model": "m"});
        ThinkingOffStyle::ChatTemplateKwargs.apply(&mut body);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
        assert_eq!(body["chat_template_kwargs"]["thinking"], false);

        let mut body = json!({"model": "m"});
        ThinkingOffStyle::ThinkingObject.apply(&mut body);
        assert_eq!(body["thinking"]["type"], "disabled");

        let mut body = json!({"model": "m"});
        ThinkingOffStyle::ReasoningObject.apply(&mut body);
        assert_eq!(body["reasoning"]["enabled"], false);

        let mut body = json!({"model": "m"});
        ThinkingOffStyle::ReasoningEffort.apply(&mut body);
        assert_eq!(body["reasoning_effort"], "none");

        let mut body = json!({"model": "m"});
        ThinkingOffStyle::Ollama.apply(&mut body);
        assert_eq!(body["reasoning_effort"], "none");
        assert_eq!(body["think"], false);

        let mut body = json!({"model": "m"});
        ThinkingOffStyle::LocalCombo.apply(&mut body);
        assert_eq!(body["enable_thinking"], false);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
        assert_eq!(body["chat_template_kwargs"]["thinking"], false);
        assert_eq!(body["reasoning_effort"], "none");
        assert_eq!(body["think"], false);

        let mut body = json!({"model": "m"});
        ThinkingOffStyle::None.apply(&mut body);
        assert_eq!(body, json!({"model": "m"}));
    }

    #[test]
    fn only_thinking_related_400_errors_trigger_fallback_retry() {
        for detail in [
            "Unrecognized request argument supplied: enable_thinking",
            "Extra inputs are not permitted",
            "unsupported parameter: reasoning_effort",
            "Unknown field chat_template_kwargs",
            "未知参数 thinking",
            "多余字段 reasoning",
        ] {
            assert!(
                looks_like_thinking_param_rejection(detail),
                "应识别为关闭思考参数被拒：{detail}"
            );
        }
        for detail in [
            "",
            "invalid parameter max_tokens",
            "The model `x` does not exist",
            "Invalid temperature value",
            "insufficient quota",
        ] {
            assert!(
                !looks_like_thinking_param_rejection(detail),
                "与思考参数无关的错误不应重试：{detail}"
            );
        }
    }

    #[test]
    fn think_blocks_are_stripped_from_content_and_detected_in_response() {
        let ok = json!({"choices":[{"message":{"content":"<think>先想一下</think>Hello"}}]});
        assert_eq!(extract_content(&ok).unwrap(), "Hello");
        let multi =
            json!({"choices":[{"message":{"content":"A<think>x</think>B<think>y</think>C"}}]});
        assert_eq!(extract_content(&multi).unwrap(), "ABC");
        // 只有思考块没有正文：按空内容拒绝，不能把思考过程当译文
        let only_think = json!({"choices":[{"message":{"content":"<think>想了很多</think>  "}}]});
        assert_eq!(
            extract_content(&only_think).unwrap_err(),
            ApiError::EmptyContent
        );
        // 未闭合的 think 块（被截断）：丢弃后面的思考内容
        let unclosed = json!({"choices":[{"message":{"content":"<think>还没想完"}}]});
        assert_eq!(
            extract_content(&unclosed).unwrap_err(),
            ApiError::EmptyContent
        );

        assert!(response_has_thinking(&ok));
        assert!(response_has_thinking(
            &json!({"choices":[{"message":{"content":"Hello","reasoning_content":"思考中"}}]})
        ));
        assert!(response_has_thinking(
            &json!({"choices":[{"message":{"content":"Hello","reasoning":"思考中"}}]})
        ));
        assert!(!response_has_thinking(
            &json!({"choices":[{"message":{"content":"Hello","reasoning_content":""}}]})
        ));
        assert!(!response_has_thinking(
            &json!({"choices":[{"message":{"content":"Hello"}}]})
        ));
    }
}
