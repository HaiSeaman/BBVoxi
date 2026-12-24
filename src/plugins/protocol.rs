//! 插件通信协议：版本化、纯 JSON（NDJSON）的请求/响应/事件定义。
//!
//! 为什么用 JSON 而不是自定义二进制帧：
//! - 可读、可手工调试（可以直接往插件管道里喂一行 JSON 看返回）；
//! - 不依赖 Rust ABI，插件可以用任意语言/编译器实现；
//! - 新增字段时旧插件可以直接忽略，天然向后兼容。
//!
//! 所有尺寸/数量/超时上限都集中在这里定义，传输层与运行时必须引用这些常量，
//! 禁止各自写死一份。
//!
//! 本模块同时是对外插件协议的「规范定义」：常量/错误码/消息结构与开发文档一一对应，
//! 部分常量和结构体只在文档与测试中引用（主程序内部走的是运行时校验路径），
//! 因此这里统一允许未直接引用的协议项，避免为了消警告删掉协议规范。

#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// 插件接口版本号。插件清单里的 `api_version` 与握手消息里的 `api_version`
/// 都必须与主程序兼容；主程序升级时应尽量保持对旧版本的兼容。
pub const PLUGIN_API_VERSION: u32 = 1;

/// 单条 NDJSON 消息上限（1 MiB）：防止损坏/恶意插件用超大行把主程序内存撑爆。
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// 插件清单文件（plugin.json）大小上限：正常清单只有几 KB。
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

/// 单个插件用户配置文件大小上限。
pub const MAX_CONFIG_BYTES: usize = 256 * 1024;

/// 一次文本处理任务允许输入的最大字符数（按 Unicode 字符计）。
pub const MAX_TEXT_CHARS: usize = 64 * 1024;

/// 同一插件同时执行中的任务上限（超出的请求直接失败，不排队）。
pub const MAX_CONCURRENT_TASKS: usize = 4;

/// 握手（hello）超时。
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);

/// 普通任务默认超时。
pub const DEFAULT_TASK_TIMEOUT: Duration = Duration::from_secs(5);

/// 识别结果文本处理任务的默认超时：语音输入不能因为插件处理太慢而明显卡顿。
/// 未在清单里声明 `text_transform_timeout_ms` 的旧插件按此值处理（保持兼容）。
pub const TEXT_TASK_TIMEOUT: Duration = Duration::from_millis(1500);

/// 插件可在清单里声明的文本处理超时上限（15 秒）：在线 AI 翻译等需要网络往返的
/// 插件可以显式申请更长的时限，但不得超过此上限；宿主也绝不无限等待。
pub const MAX_TEXT_TASK_TIMEOUT: Duration = Duration::from_millis(15_000);

/// 插件健康检查超时。
pub const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);

/// 插件关闭请求的等待上限。
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// 插件空闲退出默认时间（秒）。
pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 60;

/// 插件空闲退出允许的最小/最大秒数（清单可覆盖）。
pub const MIN_IDLE_TIMEOUT_SECS: u64 = 1;
pub const MAX_IDLE_TIMEOUT_SECS: u64 = 3600;

// —— 请求类型（kind） ——
pub const KIND_HELLO: &str = "hello";
pub const KIND_HEALTH: &str = "health";
pub const KIND_TASK: &str = "task";
pub const KIND_CANCEL: &str = "cancel";
pub const KIND_EVENT: &str = "event";
pub const KIND_CONFIG_GET: &str = "config_get";
pub const KIND_CONFIG_SET: &str = "config_set";
pub const KIND_SHUTDOWN: &str = "shutdown";

/// 宿主支持的全部请求类型（清单/协议校验与文档共用）。
pub const ALL_KINDS: [&str; 8] = [
    KIND_HELLO,
    KIND_HEALTH,
    KIND_TASK,
    KIND_CANCEL,
    KIND_EVENT,
    KIND_CONFIG_GET,
    KIND_CONFIG_SET,
    KIND_SHUTDOWN,
];

// —— 插件可声明的事件 ——
pub const EVENT_APP_START: &str = "app_start";
pub const EVENT_APP_EXIT: &str = "app_exit";
pub const EVENT_ASR_RESULT: &str = "asr_result";
pub const EVENT_CONFIG_CHANGED: &str = "config_changed";
pub const EVENT_USER_INVOKE: &str = "user_invoke";

pub const ALL_EVENTS: [&str; 5] = [
    EVENT_APP_START,
    EVENT_APP_EXIT,
    EVENT_ASR_RESULT,
    EVENT_CONFIG_CHANGED,
    EVENT_USER_INVOKE,
];

// —— 插件能力 ——
/// 通用回声/任务能力：用于验证调用链路与最小测试插件。
pub const CAP_ECHO: &str = "echo";
/// 识别结果文本处理能力（是否启用由用户明确选择，绝不默认拦截）。
pub const CAP_TEXT_TRANSFORM: &str = "text_transform";

pub const ALL_CAPABILITIES: [&str; 2] = [CAP_ECHO, CAP_TEXT_TRANSFORM];

// —— 权限（最小权限原则） ——
/// 接收自己订阅且获得授权的事件。
pub const PERM_RECEIVE_EVENTS: &str = "receive_events";
/// 在文本处理任务中读取识别结果输入文本。
pub const PERM_READ_INPUT_TEXT: &str = "read_input_text";
/// 返回处理后的文本结果。
pub const PERM_RETURN_TEXT: &str = "return_text";
/// 读取/更新插件自己的配置文件（由宿主代为读写，插件不得直接碰文件）。
pub const PERM_OWN_CONFIG: &str = "own_config";

pub const ALL_PERMISSIONS: [&str; 4] = [
    PERM_RECEIVE_EVENTS,
    PERM_READ_INPUT_TEXT,
    PERM_RETURN_TEXT,
    PERM_OWN_CONFIG,
];

// —— 错误代码（响应里给插件/界面/测试看的稳定标识） ——
pub const ERR_INVALID_REQUEST: &str = "invalid_request";
pub const ERR_UNSUPPORTED_KIND: &str = "unsupported_kind";
pub const ERR_UNSUPPORTED_API: &str = "unsupported_api_version";
pub const ERR_INVALID_RESPONSE: &str = "invalid_response";
pub const ERR_FRAME_TOO_LARGE: &str = "frame_too_large";
pub const ERR_BUSY: &str = "too_many_tasks";
pub const ERR_PERMISSION_DENIED: &str = "permission_denied";
pub const ERR_CONFIG_TOO_LARGE: &str = "config_too_large";
pub const ERR_CONFIG_INVALID: &str = "config_invalid";
pub const ERR_TIMEOUT: &str = "timeout";
pub const ERR_CANCELLED: &str = "cancelled";
pub const ERR_UNAVAILABLE: &str = "unavailable";
pub const ERR_PROTOCOL_ERROR: &str = "protocol_error";
pub const ERR_PLUGIN_ERROR: &str = "plugin_error";
pub const ERR_NOT_RUNNING: &str = "not_running";

/// 响应状态：必须能区分成功、失败、取消、超时、插件不可用、协议错误、权限不足。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseStatus {
    Ok,
    Failed,
    Cancelled,
    Timeout,
    Unavailable,
    ProtocolError,
    PermissionDenied,
}

impl ResponseStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
            Self::Unavailable => "unavailable",
            Self::ProtocolError => "protocol_error",
            Self::PermissionDenied => "permission_denied",
        }
    }

    /// 给界面/日志用的中文标签。
    pub fn label(self) -> &'static str {
        match self {
            Self::Ok => "成功",
            Self::Failed => "执行失败",
            Self::Cancelled => "已取消",
            Self::Timeout => "执行超时",
            Self::Unavailable => "插件不可用",
            Self::ProtocolError => "协议错误",
            Self::PermissionDenied => "权限不足",
        }
    }

    pub fn is_ok(self) -> bool {
        self == Self::Ok
    }
}

/// 宿主发给插件的请求。`id` 由宿主生成，同一时刻在途请求里唯一。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub api_version: u32,
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub data: Value,
    pub timeout_ms: u64,
}

impl Request {
    pub fn new(kind: impl Into<String>, data: Value, timeout: Duration) -> Self {
        Self {
            api_version: PLUGIN_API_VERSION,
            id: next_request_id(),
            kind: kind.into(),
            data,
            timeout_ms: duration_to_ms(timeout),
        }
    }

    pub fn with_id(
        id: impl Into<String>,
        kind: impl Into<String>,
        data: Value,
        timeout: Duration,
    ) -> Self {
        Self {
            api_version: PLUGIN_API_VERSION,
            id: id.into(),
            kind: kind.into(),
            data,
            timeout_ms: duration_to_ms(timeout),
        }
    }
}

/// 插件对宿主请求的响应。`id` 必须与请求一致。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub id: String,
    pub status: ResponseStatus,
    #[serde(default)]
    pub data: Value,
    #[serde(default)]
    pub error_code: String,
    #[serde(default)]
    pub error_message: String,
}

impl Response {
    pub fn ok(id: impl Into<String>, data: Value) -> Self {
        Self {
            id: id.into(),
            status: ResponseStatus::Ok,
            data,
            error_code: String::new(),
            error_message: String::new(),
        }
    }

    pub fn error(
        id: impl Into<String>,
        status: ResponseStatus,
        error_code: impl Into<String>,
        error_message: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            status,
            data: Value::Null,
            error_code: error_code.into(),
            error_message: error_message.into(),
        }
    }
}

/// 从插件 stdout 读到的一行，可能是响应，也可能是插件主动发起的请求（例如读配置）。
///
/// 区分方式：有 `kind` 字段的是请求，有 `status` 字段的是响应；两者同时缺失或同时出现
/// 都按协议错误处理，避免歧义。
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    Response(Response),
    Request(Request),
}

/// 解析协议行。空行直接忽略（由调用方跳过），这里只处理非空文本。
pub fn parse_inbound(line: &str) -> Result<Inbound, String> {
    if line.len() > MAX_MESSAGE_BYTES {
        return Err(format!(
            "单条消息超过上限（{} > {} 字节）",
            line.len(),
            MAX_MESSAGE_BYTES
        ));
    }
    let value: Value = serde_json::from_str(line).map_err(|e| format!("不是合法 JSON：{e}"))?;
    let Some(obj) = value.as_object() else {
        return Err("消息必须是 JSON 对象".into());
    };
    let has_kind = obj.contains_key("kind");
    let has_status = obj.contains_key("status");
    match (has_kind, has_status) {
        (true, false) => serde_json::from_value::<Request>(value)
            .map(Inbound::Request)
            .map_err(|e| format!("请求字段不合法：{e}")),
        (false, true) => serde_json::from_value::<Response>(value)
            .map(Inbound::Response)
            .map_err(|e| format!("响应字段不合法：{e}")),
        (true, true) => Err("消息同时带有 kind 与 status，无法判断是请求还是响应".into()),
        (false, false) => Err("消息既没有 kind 也没有 status".into()),
    }
}

/// 把协议对象序列化成单行 NDJSON（末尾带换行），并检查大小上限。
pub fn encode_line<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec(value).map_err(|e| format!("序列化失败：{e}"))?;
    if bytes.len() + 1 > MAX_MESSAGE_BYTES {
        return Err(format!(
            "编码后的消息超过上限（{} > {} 字节）",
            bytes.len() + 1,
            MAX_MESSAGE_BYTES
        ));
    }
    bytes.push(b'\n');
    Ok(bytes)
}

/// 生成全局唯一请求 ID：进程号 + 原子递增序号。
pub fn next_request_id() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{seq}", std::process::id())
}

/// 请求 ID 是否由宿主生成/格式合法（防插件伪造非法 ID 造成日志/映射问题）。
pub fn valid_request_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 96 && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

pub fn duration_to_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX).max(1)
}

pub fn ms_to_duration(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// 握手请求数据：宿主版本、插件身份、可用能力/事件/权限以及当前插件配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloData {
    pub plugin_id: String,
    pub host_version: String,
    pub api_version: u32,
    pub capabilities: Vec<String>,
    pub events: Vec<String>,
    pub permissions: Vec<String>,
    #[serde(default)]
    pub config: Value,
}

/// 握手响应数据：插件宣告自己的接口版本与真正支持的能力/事件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloResponseData {
    pub api_version: u32,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
}

/// 通用任务/文本处理请求数据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskData {
    pub capability: String,
    #[serde(default)]
    pub payload: Value,
}

/// 文本处理请求的 payload。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextTransformInput {
    pub text: String,
    #[serde(default)]
    pub mode: String,
}

/// 文本处理响应 data（宿主会校验 text 必须是字符串且不超过上限）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextTransformOutput {
    pub text: String,
}

/// 事件通知数据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventData {
    pub event: String,
    #[serde(default)]
    pub payload: Value,
}

/// 取消请求数据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CancelData {
    pub target_id: String,
}

/// 校验文本输入/输出长度上限（按 Unicode 字符数，不用字节数误伤中文）。
pub fn validate_text_limit(text: &str) -> Result<(), String> {
    let chars = text.chars().count();
    if chars > MAX_TEXT_CHARS {
        return Err(format!("文本超过上限（{chars} > {MAX_TEXT_CHARS} 字符）"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_and_response_roundtrip_ndjson() {
        let req = Request::with_id(
            "t-1",
            KIND_TASK,
            serde_json::json!({"capability": CAP_ECHO, "payload": {"v": 1}}),
            DEFAULT_TASK_TIMEOUT,
        );
        let line = encode_line(&req).unwrap();
        assert!(line.ends_with(b"\n"));
        let text = std::str::from_utf8(&line).unwrap().trim_end();
        assert_eq!(parse_inbound(text).unwrap(), Inbound::Request(req));
        assert!(valid_request_id("t-1"));

        let resp = Response::ok("t-1", serde_json::json!({"text": "你好"}));
        let line = encode_line(&resp).unwrap();
        let text = std::str::from_utf8(&line).unwrap().trim_end();
        assert_eq!(parse_inbound(text).unwrap(), Inbound::Response(resp));
    }

    #[test]
    fn parse_inbound_rejects_ambiguous_and_bad_messages() {
        assert!(parse_inbound("").is_err());
        assert!(parse_inbound("not json").is_err());
        assert!(parse_inbound("[]").is_err());
        assert!(parse_inbound(r#"{"id":"1","status":"ok","kind":"task"}"#).is_err());
        assert!(parse_inbound(r#"{"id":"1"}"#).is_err());
        assert!(parse_inbound(r#"{"id":"1","status":"nonsense"}"#).is_err());
    }

    #[test]
    fn response_status_covers_all_required_cases() {
        let all = [
            (ResponseStatus::Ok, "ok", "成功"),
            (ResponseStatus::Failed, "failed", "执行失败"),
            (ResponseStatus::Cancelled, "cancelled", "已取消"),
            (ResponseStatus::Timeout, "timeout", "执行超时"),
            (ResponseStatus::Unavailable, "unavailable", "插件不可用"),
            (ResponseStatus::ProtocolError, "protocol_error", "协议错误"),
            (
                ResponseStatus::PermissionDenied,
                "permission_denied",
                "权限不足",
            ),
        ];
        for (status, wire, label) in all {
            assert_eq!(status.as_str(), wire);
            assert_eq!(status.label(), label);
            let json = serde_json::to_string(&status).unwrap();
            assert_eq!(json, format!("\"{wire}\""));
            let back: ResponseStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(back, status);
        }
        assert!(ResponseStatus::Ok.is_ok());
        assert!(!ResponseStatus::Failed.is_ok());
    }

    #[test]
    fn encode_line_enforces_message_size_limit() {
        let big = "x".repeat(MAX_MESSAGE_BYTES);
        let req = Request::with_id("big", KIND_TASK, Value::String(big), DEFAULT_TASK_TIMEOUT);
        assert!(encode_line(&req).is_err());
        let huge = "x".repeat(MAX_MESSAGE_BYTES + 10);
        assert!(parse_inbound(&huge).is_err());
    }

    #[test]
    fn request_ids_are_unique_and_safe() {
        let a = next_request_id();
        let b = next_request_id();
        assert_ne!(a, b);
        assert!(valid_request_id(&a));
        assert!(!valid_request_id(""));
        assert!(!valid_request_id("has space"));
        assert!(!valid_request_id("bad\nline"));
        assert!(!valid_request_id(&"x".repeat(100)));
    }

    #[test]
    fn text_limit_counts_unicode_chars_not_bytes() {
        // 6 万个汉字约 18 万字节，但字符数没超上限，不能被误伤
        let ok = "汉".repeat(MAX_TEXT_CHARS);
        assert!(validate_text_limit(&ok).is_ok());
        let too_long = "汉".repeat(MAX_TEXT_CHARS + 1);
        assert!(validate_text_limit(&too_long).is_err());
    }

    #[test]
    fn protocol_limits_are_not_unbounded_and_timeouts_are_sane() {
        // 常量上限用 const 断言（运行期 assert 会被 clippy 判为常量断言）
        const {
            assert!(MAX_MESSAGE_BYTES > 0 && MAX_MESSAGE_BYTES <= 4 * 1024 * 1024);
            assert!(MAX_CONCURRENT_TASKS >= 1 && MAX_CONCURRENT_TASKS <= 16);
            assert!(MAX_CONFIG_BYTES > 0 && MAX_CONFIG_BYTES <= 1024 * 1024);
            assert!(MAX_TEXT_CHARS > 0);
        }
        assert!(TEXT_TASK_TIMEOUT < DEFAULT_TASK_TIMEOUT);
        assert!(MAX_TEXT_TASK_TIMEOUT >= TEXT_TASK_TIMEOUT);
        assert!(MAX_TEXT_TASK_TIMEOUT <= Duration::from_secs(30));
        assert!(HANDSHAKE_TIMEOUT >= Duration::from_secs(1));
        assert!(SHUTDOWN_TIMEOUT >= Duration::from_secs(1));
        assert_eq!(ALL_KINDS.len(), 8);
        assert_eq!(ALL_EVENTS.len(), 5);
        assert_eq!(ALL_CAPABILITIES.len(), 2);
        assert_eq!(ALL_PERMISSIONS.len(), 4);
        assert_eq!(duration_to_ms(Duration::from_millis(1500)), 1500);
        assert_eq!(ms_to_duration(1500), Duration::from_millis(1500));
    }
}
