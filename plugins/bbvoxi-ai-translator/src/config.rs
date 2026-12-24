//! 插件配置：结构定义、默认值、归一化/校验、原子保存与损坏恢复。
//!
//! 设计要点：
//! - 配置文件是纯 JSON 对象，带 `config_version`；
//! - 任何字段缺失/类型不对/越界都落到安全默认值（不 panic、不丢配置）；
//! - 保存走「临时文件 + 刷盘 + 改名」，不会写一半损坏；损坏的旧文件先另存 `.json.bad`；
//! - API 密钥只保存 DPAPI 密文（`api.api_key_enc`），明文绝不落盘；
//! - 不保存翻译历史/原文译文。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::lang::{self, CUSTOM_LANGUAGE};
use crate::prompt::Style;

pub const CONFIG_VERSION: u32 = 1;

/// API 请求超时允许范围（毫秒）。
///
/// 宿主文本处理钩子的等待上限是 1.5~15 秒（由清单声明）；插件侧超时必须不超过
/// 清单声明值，否则还没等远程返回宿主就已经放弃。默认 8 秒；用户可在 1.5~15 秒内调整。
pub const TIMEOUT_MIN_MS: u64 = 1500;
pub const TIMEOUT_MAX_MS: u64 = 15_000;
pub const TIMEOUT_DEFAULT_MS: u64 = 8000;

pub const TEMPERATURE_MIN: f32 = 0.0;
pub const TEMPERATURE_MAX: f32 = 2.0;
pub const TEMPERATURE_DEFAULT: f32 = 0.3;

pub const MAX_TOKENS_MIN: u32 = 16;
pub const MAX_TOKENS_MAX: u32 = 8192;
pub const MAX_TOKENS_DEFAULT: u32 = 1024;

pub const CUSTOM_PROMPT_MAX_CHARS: usize = 4000;
pub const GLOSSARY_MAX_ITEMS: usize = 500;
pub const BASE_URL_MAX_CHARS: usize = 500;
pub const MODEL_MAX_CHARS: usize = 200;
pub const LANGUAGE_TEXT_MAX_CHARS: usize = 40;

/// 翻译模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// 固定目标语言：所有原文都翻译为目标语言。
    Fixed,
    /// 智能双向翻译：在语言 A 与语言 B 之间自动互译。
    Bidirectional,
    /// 智能语言识别：自动识别原文语言；原文已经是目标语言则保留原文。
    Smart,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Fixed, Mode::Bidirectional, Mode::Smart];

    pub fn code(self) -> &'static str {
        match self {
            Mode::Fixed => "fixed",
            Mode::Bidirectional => "bidirectional",
            Mode::Smart => "smart",
        }
    }

    pub fn from_code(code: &str) -> Mode {
        match code {
            "bidirectional" => Mode::Bidirectional,
            "smart" => Mode::Smart,
            _ => Mode::Fixed,
        }
    }

    pub fn name_zh(self) -> &'static str {
        match self {
            Mode::Fixed => "固定目标语言",
            Mode::Bidirectional => "智能双向翻译",
            Mode::Smart => "智能语言识别",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Mode::Fixed => "把识别出的文字翻译为指定目标语言。",
            Mode::Bidirectional => {
                "在语言 A 与语言 B 之间自动互译：原文是 A 译成 B，原文是 B 译成 A。"
            }
            Mode::Smart => "自动识别原文语言并翻译为目标语言；原文已经是目标语言时保留原文。",
        }
    }
}

/// API 服务配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiConfig {
    /// OpenAI Chat Completions 兼容接口的 Base URL（如 `https://api.deepseek.com/v1`）。
    pub base_url: String,
    /// DPAPI 加密后的 API 密钥（Base64）。明文绝不写入此字段。
    pub api_key_enc: String,
    /// 模型 ID。
    pub model: String,
    /// 请求超时（毫秒），范围 `TIMEOUT_MIN_MS..=TIMEOUT_MAX_MS`。
    pub timeout_ms: u64,
    /// 是否发送 temperature 参数（可选高级设置，默认不发）。
    pub temperature_enabled: bool,
    /// temperature 值，范围 `TEMPERATURE_MIN..=TEMPERATURE_MAX`。
    pub temperature: f32,
    /// 是否发送 max_tokens 参数。
    pub max_tokens_enabled: bool,
    /// max_tokens 值，范围 `MAX_TOKENS_MIN..=MAX_TOKENS_MAX`。
    pub max_tokens: u32,
    /// 强制关闭模型思考（默认开启）：请求时附带服务商支持的关闭思考参数，
    /// 让模型直接输出译文而不是先写一大段思考过程，缩短翻译等待时间。
    pub disable_thinking: bool,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            api_key_enc: String::new(),
            model: String::new(),
            timeout_ms: TIMEOUT_DEFAULT_MS,
            temperature_enabled: false,
            temperature: TEMPERATURE_DEFAULT,
            max_tokens_enabled: true,
            max_tokens: MAX_TOKENS_DEFAULT,
            disable_thinking: true,
        }
    }
}

/// 术语条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlossaryItem {
    pub source: String,
    pub target: String,
    pub enabled: bool,
}

impl Default for GlossaryItem {
    fn default() -> Self {
        Self {
            source: String::new(),
            target: String::new(),
            enabled: true,
        }
    }
}

/// 默认术语表。
pub fn default_glossary() -> Vec<GlossaryItem> {
    vec![
        GlossaryItem {
            source: "语音输入法".into(),
            target: "Voice Input Method".into(),
            enabled: true,
        },
        GlossaryItem {
            source: "插件系统".into(),
            target: "Plugin System".into(),
            enabled: true,
        },
        GlossaryItem {
            source: "BBVoxi".into(),
            target: "BBVoxi".into(),
            enabled: true,
        },
    ]
}

/// 完整配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 配置结构版本。
    pub config_version: u32,
    /// 启用翻译开关（关闭时插件原样返回识别文本）。
    pub enabled: bool,
    /// 翻译模式：fixed / bidirectional / smart。
    pub mode: String,
    /// 目标语言代码（内置代码或 `__custom__`）。
    pub target_language: String,
    /// 自定义目标语言（target_language 为 `__custom__` 时使用）。
    pub custom_target_language: String,
    /// 双向翻译的语言 A。
    pub bidirectional_a: String,
    /// 双向翻译的语言 B。
    pub bidirectional_b: String,
    /// 翻译风格：natural / literal / colloquial / business / technical / custom。
    pub style: String,
    /// 自定义提示词（style 为 custom 时使用）。
    pub custom_prompt: String,
    /// API 配置。
    pub api: ApiConfig,
    /// 术语表。
    pub glossary: Vec<GlossaryItem>,
    /// 调试日志开关（只记录请求编号/耗时/状态/错误类型，不记录原文译文密钥）。
    pub debug_log: bool,
    /// 设置窗口主题：system / light / dark（由设置界面自己维护，插件运行时忽略）。
    #[serde(default)]
    pub theme: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            config_version: CONFIG_VERSION,
            enabled: false,
            mode: Mode::Fixed.code().into(),
            target_language: "en".into(),
            custom_target_language: String::new(),
            bidirectional_a: "zh-Hans".into(),
            bidirectional_b: "en".into(),
            style: Style::Natural.code().into(),
            custom_prompt: String::new(),
            api: ApiConfig::default(),
            glossary: default_glossary(),
            debug_log: false,
            theme: "system".into(),
        }
    }
}

impl Config {
    /// 归一化：未知枚举回默认、越界数值夹紧、超长文本截断、语言码规范化。
    /// 不丢失其它有效字段；异常字段只回落到安全默认值。
    pub fn normalize(&mut self) {
        self.config_version = CONFIG_VERSION;
        self.mode = Mode::from_code(&self.mode).code().into();
        self.style = Style::from_code(&self.style).code().into();
        if self.target_language != CUSTOM_LANGUAGE {
            let normalized = lang::normalize_code(&self.target_language);
            if lang::by_code(&normalized).is_none() && !normalized.is_empty() {
                // 未知语言代码：保留原值（当自定义语言用），但限制长度
                self.custom_target_language =
                    truncate_chars(self.target_language.trim(), LANGUAGE_TEXT_MAX_CHARS);
            }
            self.target_language = normalized;
            if lang::by_code(&self.target_language).is_none() {
                // 识别不了的语言代码：回落到自定义语言，避免显示成空白
                if self.custom_target_language.trim().is_empty() {
                    self.target_language = "en".into();
                } else {
                    self.target_language = CUSTOM_LANGUAGE.into();
                }
            }
        }
        if self.target_language.is_empty() {
            self.target_language = "en".into();
        }
        self.custom_target_language =
            truncate_chars(self.custom_target_language.trim(), LANGUAGE_TEXT_MAX_CHARS);
        let a = normalize_builtin_lang(&self.bidirectional_a, "zh-Hans");
        let b = normalize_builtin_lang(&self.bidirectional_b, "en");
        self.bidirectional_a = a;
        self.bidirectional_b = b;
        self.custom_prompt = truncate_chars(self.custom_prompt.trim(), CUSTOM_PROMPT_MAX_CHARS);
        self.theme = match self.theme.as_str() {
            "light" | "dark" | "system" => self.theme.clone(),
            _ => "system".into(),
        };

        // API 配置
        self.api.base_url = truncate_chars(self.api.base_url.trim(), BASE_URL_MAX_CHARS);
        self.api.model = truncate_chars(self.api.model.trim(), MODEL_MAX_CHARS);
        self.api.timeout_ms = self.api.timeout_ms.clamp(TIMEOUT_MIN_MS, TIMEOUT_MAX_MS);
        if !self.api.temperature.is_finite() {
            self.api.temperature = TEMPERATURE_DEFAULT;
        }
        self.api.temperature = self.api.temperature.clamp(TEMPERATURE_MIN, TEMPERATURE_MAX);
        self.api.max_tokens = self.api.max_tokens.clamp(MAX_TOKENS_MIN, MAX_TOKENS_MAX);

        // 术语表：去掉完全空白的条目、限制数量与长度
        self.glossary = self
            .glossary
            .drain(..)
            .filter(|g| !(g.source.trim().is_empty() && g.target.trim().is_empty()))
            .take(GLOSSARY_MAX_ITEMS)
            .map(|g| GlossaryItem {
                source: truncate_chars(g.source.trim(), 120),
                target: truncate_chars(g.target.trim(), 120),
                enabled: g.enabled,
            })
            .collect();
    }

    /// 当前翻译模式。
    pub fn mode_enum(&self) -> Mode {
        Mode::from_code(&self.mode)
    }

    /// 当前生效的目标语言给模型看的名字。
    pub fn target_language_for_model(&self) -> String {
        lang::model_target(&self.target_language, &self.custom_target_language)
    }

    /// 启用的术语（过滤空条目与禁用条目）。
    pub fn enabled_terms(&self) -> Vec<crate::prompt::Term> {
        self.glossary
            .iter()
            .filter(|g| g.enabled)
            .filter_map(|g| {
                let s = g.source.trim();
                let t = g.target.trim();
                if s.is_empty() || t.is_empty() {
                    None
                } else {
                    Some(crate::prompt::Term {
                        source: s.to_string(),
                        target: t.to_string(),
                    })
                }
            })
            .collect()
    }

    /// 校验：返回影响翻译是否可用的中文错误（空串表示配置可用）。
    pub fn validate_for_translate(&self) -> String {
        if self.api.base_url.trim().is_empty() {
            return "尚未配置 API 地址，请在插件设置中填写".into();
        }
        if let Err(e) = validate_base_url(&self.api.base_url) {
            return e;
        }
        if self.api.model.trim().is_empty() {
            return "尚未配置模型名称，请在插件设置中填写".into();
        }
        // 密钥是否已加密保存由调用方解密时判断（解密失败同样返回中文原因）
        String::new()
    }

    /// 重置为默认设置（保留 API 地址/密钥/模型，见 `reset_translation_settings`）。
    pub fn reset_translation_settings(&mut self) {
        let api = self.api.clone();
        let theme = self.theme.clone();
        *self = Config::default();
        self.api = api;
        self.theme = theme;
    }
}

fn normalize_builtin_lang(raw: &str, fallback: &str) -> String {
    let normalized = lang::normalize_code(raw);
    if lang::by_code(&normalized).is_some() {
        normalized
    } else {
        fallback.to_string()
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect()
    }
}

/// 校验 API Base URL：允许 `https://` 任意合法主机；`http://` 仅允许本机或局域网内网地址
/// （localhost / 127.x / 10.x / 172.16~31.x / 192.168.x / 169.254.x / 100.64~127.x /
/// `[::1]`、IPv6 唯一本地 `fc00::/7` 与链路本地 `fe80::/10`、`*.local` 等内网域名、
/// 单段内网主机名如 `http://nas:8000/v1`），方便接入局域网里的本地模型服务。
/// 公网地址仍必须使用 `https://`；一律不允许携带凭据（`@`）、查询串/片段（`?`/`#`）。
pub fn validate_base_url(url: &str) -> Result<(), String> {
    let u = url.trim();
    if u.is_empty() {
        return Err("尚未配置 API 地址，请在插件设置中填写".into());
    }
    if u.chars().count() > BASE_URL_MAX_CHARS {
        return Err("API 地址过长".into());
    }
    if u.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("API 地址不能包含空格或控制字符".into());
    }
    if u.contains('@') {
        return Err("API 地址不能包含用户名或密码（@）".into());
    }
    if u.contains('?') || u.contains('#') {
        return Err("API 地址不能包含查询参数（?）或片段（#）".into());
    }
    let lower = u.to_ascii_lowercase();
    if lower.strip_prefix("https://").is_some() {
        let rest = &u["https://".len()..];
        let host = url_host(rest);
        if host.is_empty() || host.starts_with('/') {
            return Err(
                "API 地址缺少主机名，例如 https://api.example.com/v1 或 http://192.168.1.8:11434/v1"
                    .into(),
            );
        }
        return Ok(());
    }
    if lower.strip_prefix("http://").is_some() {
        let rest = &u["http://".len()..];
        let host = url_host(rest);
        if host.is_empty() || host.starts_with('/') {
            return Err(
                "API 地址缺少主机名，例如 https://api.example.com/v1 或 http://192.168.1.8:11434/v1"
                    .into(),
            );
        }
        if !is_local_or_lan_host(&host) {
            return Err(
                "出于安全考虑，公网 API 地址必须使用 https://；本机或局域网模型可用 http://localhost、http://127.0.0.1 或 http://192.168.x.x 等内网地址"
                    .into(),
            );
        }
        return Ok(());
    }
    Err(
        "API 地址必须以 https:// 开头（本机或局域网模型可用 http://localhost、http://192.168.x.x 等内网地址）"
            .into(),
    )
}

/// 是否是本机或局域网地址（小写主机名，不含端口与路径）。
///
/// `http://` 明文只对这类主机放行；公网域名（含 `localhost.evil.com` 这种伪装）一律拒绝。
pub(crate) fn is_local_or_lan_host(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return is_ipv6_lan_or_loopback(v6);
    }
    if host.contains('.') {
        if is_ipv4_lan_or_loopback(host) {
            return true;
        }
        // 局域网常见保留域名（mDNS `.local`、路由器常用 `.lan` 等）
        return [
            "local",
            "lan",
            "home",
            "internal",
            "intranet",
            "localdomain",
        ]
        .iter()
        .any(|suffix| host.ends_with(&format!(".{suffix}")));
    }
    // 单段主机名（如 http://nas:8000/v1、http://gpu-server:8000/v1）
    is_single_label_hostname(host)
}

/// 取完整 URL 的主机名（小写，IPv6 保留方括号）与端口（没有或解析失败为 None）。
/// 用于按服务类型选择关闭模型思考的请求参数。
pub(crate) fn base_url_host_port(url: &str) -> (String, Option<u16>) {
    let u = url.trim();
    let lower = u.to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &u["https://".len()..]
    } else if lower.starts_with("http://") {
        &u["http://".len()..]
    } else {
        ""
    };
    let host_port = rest.split('/').next().unwrap_or("");
    if let Some(stripped) = host_port.strip_prefix('[') {
        let mut parts = stripped.splitn(2, ']');
        let host = parts.next().unwrap_or("");
        let after = parts.next().unwrap_or("");
        let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        (format!("[{}]", host.to_ascii_lowercase()), port)
    } else {
        let (host, port) = match host_port.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => (h, p.parse::<u16>().ok()),
            _ => (host_port, None),
        };
        (host.to_ascii_lowercase(), port)
    }
}

/// 解析点分十进制 IPv4；格式不合法（段数不对、空段、>255 等）返回 None。
fn parse_ipv4(host: &str) -> Option<[u8; 4]> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut out = [0u8; 4];
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() || p.len() > 3 || !p.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        out[i] = p.parse::<u8>().ok()?;
    }
    Some(out)
}

/// IPv4 回环 / 私有 / 链路本地 / CGNAT 网段。
fn is_ipv4_lan_or_loopback(host: &str) -> bool {
    let Some([a, b, ..]) = parse_ipv4(host) else {
        return false;
    };
    match a {
        127 => true,                    // 127.0.0.0/8 回环
        10 => true,                     // 10.0.0.0/8 私有
        172 => (16..=31).contains(&b),  // 172.16.0.0/12 私有
        192 => b == 168,                // 192.168.0.0/16 私有
        169 => b == 254,                // 169.254.0.0/16 链路本地
        100 => (64..=127).contains(&b), // 100.64.0.0/10 运营商级 NAT / 组网工具
        _ => false,
    }
}

/// IPv6 回环 / 唯一本地（fc00::/7）/ 链路本地（fe80::/10）/ 私有 IPv4 映射地址。
fn is_ipv6_lan_or_loopback(addr: &str) -> bool {
    let a = addr.trim().to_ascii_lowercase();
    if a == "::1" || a == "0:0:0:0:0:0:0:1" {
        return true;
    }
    if let Some(v4) = a.strip_prefix("::ffff:") {
        return is_ipv4_lan_or_loopback(v4);
    }
    let first = a.split(':').next().unwrap_or("");
    let Ok(hextet) = u16::from_str_radix(first, 16) else {
        return false;
    };
    (0xfc00..=0xfdff).contains(&hextet) || (0xfe80..=0xfebf).contains(&hextet)
}

/// 单段内网主机名：至少含一个字母（排除纯数字/十六进制 IP 写法），只允许字母、数字、`-`、`_`。
fn is_single_label_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 63 || host.starts_with('-') || host.ends_with('-') {
        return false;
    }
    let mut has_alpha = false;
    for c in host.chars() {
        if c.is_ascii_alphabetic() {
            has_alpha = true;
        } else if !(c.is_ascii_digit() || c == '-' || c == '_') {
            return false;
        }
    }
    has_alpha
}

/// 取 URL `host[:port]` 部分的主机名（小写化，IPv6 保留方括号；方括号没闭合返回空串）。
fn url_host(rest: &str) -> String {
    let host_port = rest.split('/').next().unwrap_or("");
    if let Some(stripped) = host_port.strip_prefix('[') {
        match stripped.split_once(']') {
            Some((h, _)) => format!("[{}]", h.to_ascii_lowercase()),
            None => String::new(),
        }
    } else {
        host_port
            .split(':')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
    }
}

/// 拼接 Chat Completions 完整地址：去掉 Base URL 末尾的 `/`，并在用户误填了
/// `/chat/completions` 后缀时自动避免重复拼接。
pub fn chat_completions_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    if lower.ends_with("/chat/completions") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/chat/completions")
    }
}

// —— 文件读写（独立于宿主的插件自有实现，保持插件可独立编译运行） ——

/// 配置文件路径：`BBVOXI_PLUGIN_CONFIG` 环境变量优先，否则默认
/// `%APPDATA%\BBVoxi\plugins\bbvoxi-ai-translator\config.json`。
pub fn config_path() -> PathBuf {
    if let Ok(p) = std::env::var("BBVOXI_PLUGIN_CONFIG") {
        let p = p.trim();
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    default_config_path()
}

/// 默认用户配置路径（不含环境变量覆盖）。
pub fn default_config_path() -> PathBuf {
    let base = dirs_config_dir()
        .map(|d| d.join("BBVoxi"))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("plugins")
        .join(crate::PLUGIN_ID)
        .join("config.json")
}

/// 用户数据目录（`%APPDATA%\BBVoxi`）。不引入 dirs crate：直接读 APPDATA 环境变量。
fn dirs_config_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// 原子写盘：同目录临时文件 → 刷盘 → 改名覆盖；任何一步失败都清理临时文件，旧文件不动。
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "配置路径没有父目录".to_string())?;
    std::fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("config");
    let tmp = path.with_file_name(format!("{stem}.{}.tmp", std::process::id()));
    let written = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut f, bytes)?;
        f.sync_all()
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("写入配置文件失败：{e}"));
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("保存配置文件失败：{e}"));
    }
    Ok(())
}

/// 给损坏的配置文件另存副本（`.json.bad`、`.json.bad.2`…），不覆盖已有备份。
pub fn backup_bad_file(path: &Path) -> std::io::Result<PathBuf> {
    let first = path.with_extension("json.bad");
    if !first.exists() {
        std::fs::copy(path, &first)?;
        return Ok(first);
    }
    for n in 2..=9999u32 {
        let candidate = path.with_extension(format!("json.bad.{n}"));
        if !candidate.exists() {
            std::fs::copy(path, &candidate)?;
            return Ok(candidate);
        }
    }
    let fallback = path.with_extension(format!("json.bad.{}", std::process::id()));
    std::fs::copy(path, &fallback)?;
    Ok(fallback)
}

/// 加载配置的结果：附带「是否新建/是否损坏恢复」等提示，供界面与日志使用。
#[derive(Debug, Clone)]
pub struct LoadOutcome {
    pub config: Config,
    /// 配置文件原本损坏并已另存备份时的备份路径。
    pub recovered_from: Option<PathBuf>,
    /// 配置文件不存在（按默认配置）。
    pub created_default: bool,
    /// 读取失败（非"不存在"的文件错误，例如权限不足/被占用）：配置按默认值继续，但界面要提示。
    pub read_error: Option<String>,
}

/// 从指定路径加载配置：不存在按默认；损坏先备份 `.json.bad` 再按默认；字段异常归一化。
pub fn load_config_from(path: &Path) -> LoadOutcome {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return LoadOutcome {
                config: Config::default(),
                recovered_from: None,
                created_default: true,
                read_error: None,
            }
        }
        Err(e) => {
            return LoadOutcome {
                config: Config::default(),
                recovered_from: None,
                created_default: false,
                read_error: Some(format!("读取配置文件失败：{e}")),
            }
        }
    };
    let cleaned = text.strip_prefix('\u{feff}').unwrap_or(&text);
    match serde_json::from_str::<Config>(cleaned) {
        Ok(mut cfg) => {
            cfg.normalize();
            LoadOutcome {
                config: cfg,
                recovered_from: None,
                created_default: false,
                read_error: None,
            }
        }
        Err(_) => {
            let backup = backup_bad_file(path).ok();
            LoadOutcome {
                config: Config::default(),
                recovered_from: backup,
                created_default: false,
                read_error: None,
            }
        }
    }
}

/// 保存配置到指定路径（先归一化再原子写盘，失败明确返回中文原因）。
pub fn save_config_to(path: &Path, config: &Config) -> Result<(), String> {
    let mut cfg = config.clone();
    cfg.normalize();
    let bytes = serde_json::to_vec_pretty(&cfg).map_err(|e| format!("序列化配置失败：{e}"))?;
    if bytes.len() > 256 * 1024 {
        return Err("配置内容过大（超过 256 KB）".into());
    }
    atomic_write(path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bbvoxi-translator-config-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn defaults_are_safe_and_match_spec() {
        let c = Config::default();
        assert_eq!(c.config_version, 1);
        assert!(!c.enabled, "默认不启用翻译");
        assert_eq!(c.mode, "fixed");
        assert_eq!(c.target_language, "en", "默认目标语言为英语");
        assert_eq!(c.style, "natural", "默认风格为自然流畅");
        assert_eq!(c.api.timeout_ms, 8000);
        assert!(!c.api.temperature_enabled, "默认不发送 temperature");
        assert!(c.api.max_tokens_enabled);
        assert_eq!(c.api.max_tokens, 1024);
        assert_eq!(c.glossary, default_glossary());
        assert_eq!(c.glossary.len(), 3);
        assert!(!c.debug_log);
        assert!(c.api.base_url.is_empty());
        assert!(c.api.api_key_enc.is_empty());
        assert!(c.api.model.is_empty());
        assert!(c.api.disable_thinking, "默认强制关闭 AI 思考");
    }

    #[test]
    fn normalize_fixes_invalid_values_without_losing_good_ones() {
        let mut c = Config {
            mode: "bogus".into(),
            style: "bogus".into(),
            target_language: "zh-cn".into(),
            bidirectional_a: "nonsense".into(),
            bidirectional_b: "pt-BR".into(),
            api: ApiConfig {
                base_url: "  https://api.example.com/v1  ".into(),
                model: "  gpt-x  ".into(),
                timeout_ms: 999_999,
                temperature: 99.0,
                max_tokens: 1,
                temperature_enabled: true,
                max_tokens_enabled: true,
                api_key_enc: "ENC".into(),
                disable_thinking: false,
            },
            glossary: vec![
                GlossaryItem {
                    source: "  ".into(),
                    target: "".into(),
                    enabled: true,
                },
                GlossaryItem {
                    source: " A ".into(),
                    target: " B ".into(),
                    enabled: false,
                },
            ],
            ..Config::default()
        };
        c.normalize();
        assert_eq!(c.mode, "fixed");
        assert_eq!(c.style, "natural");
        assert_eq!(c.target_language, "zh-Hans");
        assert_eq!(c.bidirectional_a, "zh-Hans");
        assert_eq!(c.bidirectional_b, "pt");
        assert_eq!(c.api.base_url, "https://api.example.com/v1");
        assert_eq!(c.api.model, "gpt-x");
        assert_eq!(c.api.timeout_ms, TIMEOUT_MAX_MS);
        assert_eq!(c.api.temperature, TEMPERATURE_MAX);
        assert_eq!(c.api.max_tokens, MAX_TOKENS_MIN);
        assert!(!c.api.disable_thinking, "bool 配置不能被 normalize 改掉");
        assert_eq!(c.api.api_key_enc, "ENC", "密文不能被动到");
        assert_eq!(c.glossary.len(), 1);
        assert_eq!(c.glossary[0].source, "A");
        assert!(!c.glossary[0].enabled);
    }

    #[test]
    fn unknown_target_language_falls_back_to_custom_or_default() {
        let mut c = Config {
            target_language: "swahili".into(),
            ..Config::default()
        };
        c.normalize();
        assert_eq!(c.target_language, CUSTOM_LANGUAGE);
        assert_eq!(c.custom_target_language, "swahili");
        assert_eq!(c.target_language_for_model(), "swahili");

        let mut c = Config {
            target_language: "__custom__".into(),
            custom_target_language: " 克林贡语 ".into(),
            ..Config::default()
        };
        c.normalize();
        assert_eq!(c.target_language, CUSTOM_LANGUAGE);
        assert_eq!(c.target_language_for_model(), "克林贡语");
    }

    #[test]
    fn base_url_validation_allows_https_and_local_or_lan_http_only() {
        for good in [
            "https://api.deepseek.com/v1",
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            "https://openrouter.ai/api/v1",
            "http://localhost:11434/v1",
            "http://127.0.0.1:8000/v1",
            "http://127.0.0.2:8000/v1",
            "http://[::1]:8080/v1",
            // 局域网内网地址：主人常用 http://192.168.1.8:17864/v1 这类格式
            "http://192.168.1.8:17864/v1",
            "http://10.0.0.5:8000/v1",
            "http://172.16.0.1:8080/v1",
            "http://172.31.255.254/v1",
            "http://169.254.10.20:11434/v1",
            "http://100.64.0.1:11434/v1",
            "http://[fd12:3456::1]:8080/v1",
            "http://[fe80::1]:8080/v1",
            "http://[::ffff:192.168.1.8]:8080/v1",
            "http://nas:8000/v1",
            "http://gpu-server.local:8000/v1",
            "http://router.lan/v1",
        ] {
            assert!(validate_base_url(good).is_ok(), "应允许：{good}");
        }
        for bad in [
            "",
            "api.example.com",
            "ftp://example.com",
            "http://api.example.com/v1",
            "https://",
            "https://bad url/v1",
            "http://[::1/v1",
            "http://192.168.1.8.evil.com/v1",
            "http://172.32.0.1:8000/v1",
            "http://192.169.1.1/v1",
            "http://8.8.8.8/v1",
            "http://[2001:db8::1]/v1",
            "https://user:pass@api.example.com/v1",
            "http://user:pass@192.168.1.8:17864/v1",
            "http://localhost.evil.com/v1",
            "http://127.evil.com/v1",
            "http://127.0.0.999:8000/v1",
            "https://api.example.com/v1#frag",
        ] {
            let err = validate_base_url(bad).unwrap_err();
            assert!(!err.is_empty(), "应拒绝：{bad}");
        }
    }

    #[test]
    fn base_url_host_port_extracts_host_and_port_for_provider_planning() {
        assert_eq!(
            base_url_host_port("http://192.168.1.8:17864/v1"),
            ("192.168.1.8".to_string(), Some(17864))
        );
        assert_eq!(
            base_url_host_port("HTTPS://DashScope.Aliyuncs.com/compatible-mode/v1"),
            ("dashscope.aliyuncs.com".to_string(), None)
        );
        assert_eq!(
            base_url_host_port("http://[::1]:11434/v1"),
            ("[::1]".to_string(), Some(11434))
        );
        assert_eq!(
            base_url_host_port("http://localhost/v1"),
            ("localhost".to_string(), None)
        );
    }

    #[test]
    fn chat_completions_url_does_not_duplicate_suffix() {
        assert_eq!(
            chat_completions_url("https://api.example.com/v1/"),
            "https://api.example.com/v1/chat/completions"
        );
        assert_eq!(
            chat_completions_url("https://api.example.com/v1/chat/completions"),
            "https://api.example.com/v1/chat/completions"
        );
        assert_eq!(
            chat_completions_url("http://localhost:1234/v1"),
            "http://localhost:1234/v1/chat/completions"
        );
    }

    #[test]
    fn save_and_load_roundtrip_with_atomic_write() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("nested").join("config.json");
        let mut c = Config {
            enabled: true,
            target_language: "ja".into(),
            ..Config::default()
        };
        c.api.base_url = "https://api.example.com/v1".into();
        c.api.model = "test-model".into();
        c.api.api_key_enc = "ENCRYPTED".into();
        save_config_to(&path, &c).unwrap();
        assert!(path.is_file());
        // 不残留临时文件
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let loaded = load_config_from(&path);
        assert!(!loaded.created_default);
        assert!(loaded.recovered_from.is_none());
        assert!(loaded.config.enabled);
        assert_eq!(loaded.config.target_language, "ja");
        assert_eq!(loaded.config.api.api_key_enc, "ENCRYPTED");
        // 配置文件是合法 JSON 且不含明文密钥字段
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("api_key_enc"));
        assert!(!raw.contains("\"api_key\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_config_uses_defaults_and_corrupt_config_is_backed_up() {
        let dir = temp_dir("corrupt");
        let path = dir.join("config.json");
        // 文件不存在：按默认配置
        let loaded = load_config_from(&path);
        assert!(loaded.created_default);
        assert_eq!(loaded.config, Config::default());
        // 损坏：另存 .json.bad 并按默认继续，不崩溃
        std::fs::write(&path, "{ this is not json").unwrap();
        let loaded = load_config_from(&path);
        assert!(loaded.recovered_from.is_some());
        assert_eq!(loaded.config, Config::default());
        assert!(dir.join("config.json.bad").exists());
        // 再次损坏不覆盖已有备份，生成 .bad.2
        std::fs::write(&path, "still broken").unwrap();
        let loaded = load_config_from(&path);
        assert!(loaded.recovered_from.is_some());
        assert!(dir.join("config.json.bad.2").exists());
        // 部分字段损坏（类型不对）：整份按默认恢复，不 panic
        std::fs::write(&path, r#"{"config_version":"x","enabled":"yes"}"#).unwrap();
        let loaded = load_config_from(&path);
        assert!(!loaded.config.enabled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reset_translation_settings_keeps_api_and_theme() {
        let mut c = Config {
            enabled: true,
            target_language: "ja".into(),
            style: "business".into(),
            custom_prompt: "x".into(),
            debug_log: true,
            theme: "dark".into(),
            ..Config::default()
        };
        c.api.base_url = "https://api.example.com/v1".into();
        c.api.api_key_enc = "ENC".into();
        c.api.model = "m".into();
        c.glossary = vec![];
        c.reset_translation_settings();
        assert!(!c.enabled);
        assert_eq!(c.target_language, "en");
        assert_eq!(c.style, "natural");
        assert!(c.custom_prompt.is_empty());
        assert!(!c.debug_log);
        assert_eq!(c.glossary, default_glossary());
        assert_eq!(c.api.base_url, "https://api.example.com/v1");
        assert_eq!(c.api.api_key_enc, "ENC");
        assert_eq!(c.api.model, "m");
        assert_eq!(c.theme, "dark");
    }

    #[test]
    fn enabled_terms_filters_disabled_and_empty_entries() {
        let mut c = Config::default();
        c.glossary.push(GlossaryItem {
            source: "  禁用项 ".into(),
            target: "Disabled".into(),
            enabled: false,
        });
        c.glossary.push(GlossaryItem {
            source: "".into(),
            target: "x".into(),
            enabled: true,
        });
        let terms = c.enabled_terms();
        assert_eq!(terms.len(), 3);
        assert!(terms.iter().any(|t| t.source == "BBVoxi"));
        assert!(!terms.iter().any(|t| t.source == "禁用项"));
    }

    #[test]
    fn validate_for_translate_reports_chinese_reasons() {
        let mut c = Config::default();
        assert!(c.validate_for_translate().contains("API 地址"));
        c.api.base_url = "http://evil.example.com".into();
        assert!(c.validate_for_translate().contains("https"));
        // 局域网地址通过校验（只有缺模型才会报模型错误）
        c.api.base_url = "http://192.168.1.8:17864/v1".into();
        assert!(c.validate_for_translate().contains("模型"));
        c.api.base_url = "https://api.example.com/v1".into();
        assert!(c.validate_for_translate().contains("模型"));
        c.api.model = "m".into();
        assert!(c.validate_for_translate().is_empty());
    }
}
