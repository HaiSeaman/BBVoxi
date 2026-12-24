//! 插件清单（`plugin.json`）：格式定义、解析与严格校验。
//!
//! 设计约束：
//! - 单个插件清单错误只影响该插件，绝不影响其他插件与主程序；
//! - 入口文件、配置文件名都必须是插件目录/配置目录内的安全相对路径，
//!   拒绝绝对路径、盘符、`..` 等穿越写法；
//! - 接口版本兼容性单独判定，兼容的旧插件未来可继续加载，不兼容的明确标记。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use super::protocol::{
    ALL_CAPABILITIES, ALL_EVENTS, ALL_PERMISSIONS, DEFAULT_IDLE_TIMEOUT_SECS,
    MAX_IDLE_TIMEOUT_SECS, MAX_MANIFEST_BYTES, MAX_TEXT_TASK_TIMEOUT, MIN_IDLE_TIMEOUT_SECS,
    PERM_READ_INPUT_TEXT, PERM_RECEIVE_EVENTS, PERM_RETURN_TEXT, PLUGIN_API_VERSION,
    TEXT_TASK_TIMEOUT,
};

/// 主程序能加载的最低插件接口版本（主程序升级后继续兼容旧插件）。
pub const MIN_SUPPORTED_PLUGIN_API_VERSION: u32 = 1;

/// v1 唯一支持的运行模式：按需启动（不随主程序自启）。
pub const RUN_MODE_ON_DEMAND: &str = "on_demand";

/// 清单文件名。
pub const MANIFEST_FILE: &str = "plugin.json";
/// 默认配置文件名（清单里必须显式声明 `config_file`）。
pub const DEFAULT_CONFIG_FILE: &str = "config.json";

const MAX_ID_LEN: usize = 64;
const MAX_ENTRY_LEN: usize = 160;
const MAX_NAME_LEN: usize = 80;
const MAX_VERSION_LEN: usize = 32;
const MAX_DESCRIPTION_LEN: usize = 600;
const MAX_AUTHOR_LEN: usize = 100;
const MAX_CONFIG_FILE_LEN: usize = 80;

/// 一个插件清单。字段均为必填（`idle_timeout_secs` 可选，缺省 60 秒）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    /// 全局唯一 ID：小写字母/数字/连字符，且必须与目录名一致。
    pub id: String,
    pub name: String,
    /// 插件版本（如 `1.0.0`），仅用于展示与更新比较。
    pub version: String,
    pub description: String,
    pub author: String,
    /// 插件可执行文件相对路径（必须在插件目录内，且为 `.exe`）。
    pub entry: String,
    /// 插件实现的协议接口版本。
    pub api_version: u32,
    /// 支持的能力（`echo` / `text_transform`）。
    pub capabilities: Vec<String>,
    /// 声明订阅的事件（`app_start` 等）。
    pub events: Vec<String>,
    /// 所需权限（`receive_events` 等）。
    pub permissions: Vec<String>,
    /// 运行模式（v1 仅支持 `on_demand`）。
    pub run_mode: String,
    /// 安装后是否默认启用；默认 `false`（仍需用户确认权限）。
    #[serde(default)]
    pub enabled_by_default: bool,
    /// 用户配置文件位置（相对 `%APPDATA%\BBVoxi\plugins\<id>\` 的文件名）。
    pub config_file: String,
    /// 空闲自动退出时间（秒），缺省 60，范围 1~3600。
    #[serde(default = "default_idle_timeout")]
    pub idle_timeout_secs: u64,
    /// 识别结果文本处理超时（毫秒，可选）。缺省 1500；允许 1500~15000。
    ///
    /// 只有声明了 `text_transform` 能力才生效；需要网络往返的插件（如 AI 翻译）可显式
    /// 申请更长时限，但不允许超过宿主上限（[`super::protocol::MAX_TEXT_TASK_TIMEOUT`]）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_transform_timeout_ms: Option<u64>,
    /// 独立设置程序（可选）：插件目录内的 `.exe` 相对路径，校验规则与 `entry` 相同。
    ///
    /// 存在时插件管理页会显示「插件设置」按钮，由管理器以脱离 Job 的独立进程拉起；
    /// 设置程序自己读写用户配置目录（宿主通过环境变量告知路径）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_entry: Option<String>,
}

fn default_idle_timeout() -> u64 {
    DEFAULT_IDLE_TIMEOUT_SECS
}

impl PluginManifest {
    /// 插件入口的完整路径（只在清单已通过校验后使用）。
    pub fn entry_path(&self, plugin_dir: &Path) -> PathBuf {
        self.relative_path(&self.entry, plugin_dir)
    }

    /// 设置程序完整路径（未声明 `settings_entry` 或清单尚未校验时返回 None）。
    pub fn settings_entry_path(&self, plugin_dir: &Path) -> Option<PathBuf> {
        self.settings_entry
            .as_deref()
            .map(|entry| self.relative_path(entry, plugin_dir))
    }

    fn relative_path(&self, entry: &str, plugin_dir: &Path) -> PathBuf {
        let mut path = plugin_dir.to_path_buf();
        for seg in entry.split(['/', '\\']).filter(|s| !s.is_empty()) {
            path.push(seg);
        }
        path
    }

    /// 识别结果文本处理的等待时限：未声明按 1.5 秒，声明值超过宿主上限按上限截断。
    pub fn text_transform_timeout(&self) -> std::time::Duration {
        let ms = self
            .text_transform_timeout_ms
            .unwrap_or(TEXT_TASK_TIMEOUT.as_millis() as u64);
        std::time::Duration::from_millis(ms).min(MAX_TEXT_TASK_TIMEOUT)
    }

    #[cfg(test)]
    pub fn idle_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.idle_timeout_secs)
    }
}

/// 解析并校验清单文本（不检查文件是否存在）。
pub fn parse_manifest_str(text: &str) -> Result<PluginManifest, String> {
    if text.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(format!(
            "清单文件过大（{} > {} 字节）",
            text.len(),
            MAX_MANIFEST_BYTES
        ));
    }
    // Windows 记事本等工具可能带 UTF-8 BOM，解析前剥掉，避免误报 JSON 损坏
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let manifest: PluginManifest =
        serde_json::from_str(text).map_err(|e| format!("清单 JSON 解析失败：{e}"))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

/// 读取并校验某个插件目录下的 `plugin.json`，同时确认入口可执行文件存在。
pub fn load_manifest(plugin_dir: &Path) -> Result<PluginManifest, String> {
    let dir_name = plugin_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "插件目录名无法识别".to_string())?;
    let manifest_path = plugin_dir.join(MANIFEST_FILE);
    let meta = std::fs::metadata(&manifest_path)
        .map_err(|e| format!("读取清单文件失败（{}）：{e}", manifest_path.display()))?;
    if !meta.is_file() {
        return Err(format!("清单不是普通文件：{}", manifest_path.display()));
    }
    if meta.len() > MAX_MANIFEST_BYTES {
        return Err(format!(
            "清单文件过大（{} > {} 字节）",
            meta.len(),
            MAX_MANIFEST_BYTES
        ));
    }
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("清单文件不是可读的 UTF-8 文本：{e}"))?;
    let manifest = parse_manifest_str(&text)?;
    if manifest.id != dir_name {
        return Err(format!(
            "清单 id「{}」与插件目录名「{dir_name}」不一致",
            manifest.id
        ));
    }
    let entry = manifest.entry_path(plugin_dir);
    let entry_meta =
        std::fs::metadata(&entry).map_err(|_| format!("入口文件不存在：{}", manifest.entry))?;
    if !entry_meta.is_file() {
        return Err(format!("入口不是普通文件：{}", manifest.entry));
    }
    if let Some(settings) = manifest.settings_entry_path(plugin_dir) {
        let name = manifest.settings_entry.as_deref().unwrap_or("");
        let meta =
            std::fs::metadata(&settings).map_err(|_| format!("设置程序文件不存在：{name}"))?;
        if !meta.is_file() {
            return Err(format!("设置程序不是普通文件：{name}"));
        }
    }
    Ok(manifest)
}

/// 校验清单全部字段的取值、枚举、重复项与权限一致性。
pub fn validate_manifest(m: &PluginManifest) -> Result<(), String> {
    validate_id(&m.id)?;
    validate_non_empty("name", &m.name, MAX_NAME_LEN)?;
    validate_version(&m.version)?;
    validate_non_empty("description", &m.description, MAX_DESCRIPTION_LEN)?;
    validate_non_empty("author", &m.author, MAX_AUTHOR_LEN)?;
    validate_entry(&m.entry)?;
    if m.api_version == 0 {
        return Err("api_version 必须大于 0".into());
    }
    validate_string_set("capability", &m.capabilities, &ALL_CAPABILITIES)?;
    validate_string_set("event", &m.events, &ALL_EVENTS)?;
    validate_string_set("permission", &m.permissions, &ALL_PERMISSIONS)?;
    if m.run_mode != RUN_MODE_ON_DEMAND {
        return Err(format!(
            "不支持的运行模式「{}」（v1 仅支持 {RUN_MODE_ON_DEMAND}）",
            m.run_mode
        ));
    }
    validate_config_file(&m.config_file)?;
    if !(MIN_IDLE_TIMEOUT_SECS..=MAX_IDLE_TIMEOUT_SECS).contains(&m.idle_timeout_secs) {
        return Err(format!(
            "idle_timeout_secs={} 超出范围（{MIN_IDLE_TIMEOUT_SECS}~{MAX_IDLE_TIMEOUT_SECS}）",
            m.idle_timeout_secs
        ));
    }
    if let Some(ms) = m.text_transform_timeout_ms {
        let min = TEXT_TASK_TIMEOUT.as_millis() as u64;
        let max = MAX_TEXT_TASK_TIMEOUT.as_millis() as u64;
        if !(min..=max).contains(&ms) {
            return Err(format!(
                "text_transform_timeout_ms={ms} 超出范围（{min}~{max}）"
            ));
        }
    }
    if let Some(settings) = &m.settings_entry {
        validate_entry(settings).map_err(|e| format!("settings_entry 不合法：{e}"))?;
    }
    // 权限一致性：清单自己声明要用的能力必须有对应权限，否则运行时必然被拒
    if !m.events.is_empty() && !m.permissions.iter().any(|p| p == PERM_RECEIVE_EVENTS) {
        return Err("订阅了事件但未声明 receive_events 权限".into());
    }
    if m.capabilities.iter().any(|c| c == "text_transform")
        && !(m.permissions.iter().any(|p| p == PERM_READ_INPUT_TEXT)
            && m.permissions.iter().any(|p| p == PERM_RETURN_TEXT))
    {
        return Err(
            "声明 text_transform 能力需要同时声明 read_input_text 与 return_text 权限".into(),
        );
    }
    Ok(())
}

/// 接口版本兼容检查：主程序 v1 支持 1..=PLUGIN_API_VERSION 的插件。
/// 不兼容不算清单损坏，由管理器把插件标成「不兼容」并给出明确提示。
pub fn check_api_compatible(plugin_api_version: u32) -> Result<(), String> {
    if (MIN_SUPPORTED_PLUGIN_API_VERSION..=PLUGIN_API_VERSION).contains(&plugin_api_version) {
        Ok(())
    } else {
        Err(format!(
            "不兼容的插件接口版本 {plugin_api_version}（主程序支持 {MIN_SUPPORTED_PLUGIN_API_VERSION}~{PLUGIN_API_VERSION}）"
        ))
    }
}

/// 插件 ID：小写字母/数字/连字符，1~64 字符，首尾必须是字母或数字，不允许连续连字符。
pub fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > MAX_ID_LEN {
        return Err(format!("插件 id 长度必须在 1~{MAX_ID_LEN} 之间"));
    }
    let bytes = id.as_bytes();
    let first = bytes[0];
    let last = bytes[bytes.len() - 1];
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return Err("插件 id 必须以小写字母或数字开头".into());
    }
    if !last.is_ascii_lowercase() && !last.is_ascii_digit() {
        return Err("插件 id 必须以小写字母或数字结尾".into());
    }
    if id.contains("--") {
        return Err("插件 id 不能包含连续连字符".into());
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    {
        return Err("插件 id 只能包含小写字母、数字和连字符".into());
    }
    Ok(())
}

fn validate_non_empty(field: &str, value: &str, max: usize) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} 不能为空"));
    }
    if value.chars().count() > max {
        return Err(format!("{field} 超长（最多 {max} 字符）"));
    }
    if value.chars().any(|c| c.is_control() && c != '\n') {
        return Err(format!("{field} 不能包含控制字符"));
    }
    Ok(())
}

/// 版本号：1~32 字符，只允许数字/字母/`.`/`-`/`+`，且必须包含数字。
fn validate_version(v: &str) -> Result<(), String> {
    let v = v.trim();
    if v.is_empty() || v.len() > MAX_VERSION_LEN {
        return Err(format!("version 长度必须在 1~{MAX_VERSION_LEN} 之间"));
    }
    if !v
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
    {
        return Err("version 只能包含字母、数字与 . - +".into());
    }
    if !v.chars().any(|c| c.is_ascii_digit()) || v.starts_with('.') || v.ends_with('.') {
        return Err("version 必须包含数字且不能让 . 开头或结尾".into());
    }
    Ok(())
}

/// 入口路径：插件目录内相对路径、以 `.exe` 结尾、不含 `..`/绝对路径/盘符。
pub fn validate_entry(entry: &str) -> Result<(), String> {
    if entry.trim().is_empty() || entry.len() > MAX_ENTRY_LEN {
        return Err(format!("entry 长度必须在 1~{MAX_ENTRY_LEN} 之间"));
    }
    if entry != entry.trim() {
        return Err("entry 首尾不能有空白".into());
    }
    if entry
        .chars()
        .any(|c| c.is_control() || c == ':' || c == '*' || c == '?')
    {
        return Err("entry 含有非法字符".into());
    }
    if entry.starts_with(['/', '\\']) {
        return Err("entry 不能是绝对路径".into());
    }
    let segments: Vec<&str> = entry.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return Err("entry 不能为空".into());
    }
    for seg in &segments {
        if *seg == "." || *seg == ".." || seg.trim() != *seg {
            return Err("entry 不能包含 . / .. / 首尾空白目录".into());
        }
        // Windows 保留设备名（CON、NUL 等）
        if is_reserved_windows_stem(seg) {
            return Err("entry 不能使用 Windows 保留设备名".into());
        }
    }
    let last = segments.last().copied().unwrap_or("");
    if !last.to_ascii_lowercase().ends_with(".exe") || last.len() <= 4 {
        return Err("entry 必须是插件目录内的 .exe 可执行文件".into());
    }
    Ok(())
}

/// 配置文件名：只能是用户配置目录下的单个 `.json` 文件名，不能带路径。
pub fn validate_config_file(name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.len() > MAX_CONFIG_FILE_LEN {
        return Err(format!(
            "config_file 长度必须在 1~{MAX_CONFIG_FILE_LEN} 之间"
        ));
    }
    if name != name.trim() {
        return Err("config_file 首尾不能有空白".into());
    }
    if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return Err("config_file 只能是文件名，不能包含路径分隔符或 . / ..".into());
    }
    if name
        .chars()
        .any(|c| c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return Err("config_file 含有非法字符".into());
    }
    let lower = name.to_ascii_lowercase();
    if !lower.ends_with(".json") || lower.len() <= 5 {
        return Err("config_file 必须是 .json 文件".into());
    }
    if is_reserved_windows_stem(name) {
        return Err("config_file 不能使用 Windows 保留设备名".into());
    }
    Ok(())
}

/// 判断路径片段是否是 Windows 保留设备名（CON / NUL / COM1 等），
/// 这类名字即使在带扩展名时也会被系统当成设备，必须拒绝。
fn is_reserved_windows_stem(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or("").to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn validate_string_set(kind: &str, values: &[String], allowed: &[&str]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for v in values {
        if !allowed.contains(&v.as_str()) {
            return Err(format!("不支持的{kind}「{v}」"));
        }
        if !seen.insert(v.as_str()) {
            return Err(format!("{kind}「{v}」重复声明"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn valid_json() -> Value {
        json!({
            "id": "hello-plugin",
            "name": "示例插件",
            "version": "1.0.0",
            "description": "最小示例插件，仅用于验证插件框架",
            "author": "BBVoxi",
            "entry": "plugin.exe",
            "api_version": 1,
            "capabilities": ["echo", "text_transform"],
            "events": ["asr_result"],
            "permissions": ["receive_events", "read_input_text", "return_text"],
            "run_mode": "on_demand",
            "enabled_by_default": false,
            "config_file": "config.json",
            "idle_timeout_secs": 30
        })
    }

    fn parse(value: Value) -> Result<PluginManifest, String> {
        parse_manifest_str(&value.to_string())
    }

    #[test]
    fn valid_manifest_parses_and_defaults_idle_timeout() {
        let m = parse(valid_json()).unwrap();
        assert_eq!(m.id, "hello-plugin");
        assert_eq!(m.idle_timeout_secs, 30);
        assert!(!m.enabled_by_default);
        let mut v = valid_json();
        v.as_object_mut().unwrap().remove("idle_timeout_secs");
        let m = parse(v).unwrap();
        assert_eq!(m.idle_timeout_secs, DEFAULT_IDLE_TIMEOUT_SECS);
        assert_eq!(m.idle_timeout().as_secs(), DEFAULT_IDLE_TIMEOUT_SECS);
        // 未写 enabled_by_default 时默认关闭，不自动启用
        let mut v = valid_json();
        v.as_object_mut().unwrap().remove("enabled_by_default");
        assert!(!parse(v).unwrap().enabled_by_default);
    }

    #[test]
    fn every_required_field_is_enforced() {
        for field in [
            "id",
            "name",
            "version",
            "description",
            "author",
            "entry",
            "api_version",
            "capabilities",
            "events",
            "permissions",
            "run_mode",
            "config_file",
        ] {
            let mut v = valid_json();
            v.as_object_mut().unwrap().remove(field);
            let err = parse(v).expect_err(&format!("缺少必填字段 {field} 必须报错"));
            assert!(
                err.contains(field) || err.contains("missing field"),
                "缺少 {field} 的错误信息应指出字段：{err}"
            );
        }
    }

    #[test]
    fn wrong_field_types_are_rejected() {
        let mut v = valid_json();
        v["api_version"] = json!("1");
        assert!(parse(v).is_err());
        let mut v = valid_json();
        v["capabilities"] = json!("echo");
        assert!(parse(v).is_err());
        let mut v = valid_json();
        v["enabled_by_default"] = json!("yes");
        assert!(parse(v).is_err());
        let mut v = valid_json();
        v["idle_timeout_secs"] = json!(-1);
        assert!(parse(v).is_err());
    }

    #[test]
    fn invalid_ids_are_rejected() {
        for bad in [
            "",
            "Upper",
            "has space",
            "-lead",
            "trail-",
            "a--b",
            "中文",
            "a/b",
            "a\\b",
            "a.b",
            "a_b",
        ] {
            let mut v = valid_json();
            v["id"] = json!(bad);
            assert!(parse(v).is_err(), "非法 id「{bad}」应被拒绝");
        }
        let mut v = valid_json();
        v["id"] = json!("x".repeat(65));
        assert!(parse(v).is_err());
        for good in ["a", "a-b", "plugin-1", "v2-plugin-x"] {
            assert!(validate_id(good).is_ok(), "合法 id「{good}」应通过");
        }
    }

    #[test]
    fn invalid_versions_are_rejected() {
        for bad in ["", "abc", ".1", "1.", "1 0", "1/2", "v1_0"] {
            let mut v = valid_json();
            v["version"] = json!(bad);
            assert!(parse(v).is_err(), "非法 version「{bad}」应被拒绝");
        }
        for good in ["1", "1.0.0", "1.2.3-beta.1", "2.0.0+build5"] {
            let mut v = valid_json();
            v["version"] = json!(good);
            assert!(parse(v).is_ok(), "合法 version「{good}」应通过");
        }
    }

    #[test]
    fn entry_must_be_relative_exe_inside_plugin_dir() {
        for bad in [
            "",
            "plugin.dll",
            "../plugin.exe",
            "sub/../plugin.exe",
            "C:\\plugin.exe",
            "C:plugin.exe",
            "/plugin.exe",
            "\\plugin.exe",
            " plugin.exe",
            "plugin.exe ",
            "con.exe",
            "sub/NUL.exe",
            "a*.exe",
            ".exe",
            "dir\\",
        ] {
            assert!(validate_entry(bad).is_err(), "非法 entry「{bad}」应被拒绝");
        }
        for good in [
            "plugin.exe",
            "bin/plugin.exe",
            "sub\\bin\\plugin.exe",
            "My.Plugin.EXE",
        ] {
            assert!(validate_entry(good).is_ok(), "合法 entry「{good}」应通过");
        }
        let m = parse(valid_json()).unwrap();
        let p = m.entry_path(Path::new("D:\\BBVoxi\\plugins\\hello-plugin"));
        assert_eq!(
            p,
            Path::new("D:\\BBVoxi\\plugins\\hello-plugin\\plugin.exe")
        );
    }

    #[test]
    fn unsupported_capability_event_permission_and_run_mode_are_rejected() {
        let cases = [
            ("capabilities", json!(["teleport"])),
            ("capabilities", json!(["echo", "echo"])),
            ("events", json!(["unknown_event"])),
            ("events", json!(["app_start", "app_start"])),
            (
                "permissions",
                json!(["receive_events", "read_input_text", "return_text", "admin"]),
            ),
            ("run_mode", json!("always_on")),
            ("run_mode", json!("")),
        ];
        for (field, value) in cases {
            let mut v = valid_json();
            v[field] = value.clone();
            assert!(parse(v).is_err(), "{field}={value} 应被拒绝");
        }
    }

    #[test]
    fn declared_events_and_text_transform_require_matching_permissions() {
        // 只要订阅事件就必须声明 receive_events
        let mut v = valid_json();
        v["permissions"] = json!(["read_input_text", "return_text"]);
        assert!(parse(v).is_err());
        // 声明 text_transform 必须同时有读输入与返回文本权限
        let mut v = valid_json();
        v["permissions"] = json!(["receive_events", "read_input_text"]);
        assert!(parse(v).is_err());
        let mut v = valid_json();
        v["permissions"] = json!(["receive_events", "return_text"]);
        assert!(parse(v).is_err());
        // 不订阅事件时不需要 receive_events
        let mut v = valid_json();
        v["events"] = json!([]);
        v["capabilities"] = json!(["echo"]);
        v["permissions"] = json!([]);
        assert!(parse(v).is_ok());
    }

    #[test]
    fn config_file_must_be_plain_json_filename() {
        for bad in [
            "",
            "sub/config.json",
            "..\\config.json",
            "a/b.json",
            "config.txt",
            "config",
            "..",
            ".json",
            "con.json",
            "c:config.json",
        ] {
            assert!(
                validate_config_file(bad).is_err(),
                "非法 config_file「{bad}」应被拒绝"
            );
        }
        for good in ["config.json", "user-settings.json", "a.b.json"] {
            assert!(
                validate_config_file(good).is_ok(),
                "合法 config_file「{good}」应通过"
            );
        }
    }

    #[test]
    fn idle_timeout_range_is_enforced() {
        for bad in [0u64, MAX_IDLE_TIMEOUT_SECS + 1] {
            let mut v = valid_json();
            v["idle_timeout_secs"] = json!(bad);
            assert!(parse(v).is_err());
        }
        for good in [MIN_IDLE_TIMEOUT_SECS, 60, MAX_IDLE_TIMEOUT_SECS] {
            let mut v = valid_json();
            v["idle_timeout_secs"] = json!(good);
            assert!(parse(v).is_ok());
        }
    }

    #[test]
    fn corrupt_json_and_bom_and_oversized_manifest() {
        assert!(parse_manifest_str("{ not json").is_err());
        assert!(parse_manifest_str("[]").is_err());
        assert!(parse_manifest_str("null").is_err());
        // 带 UTF-8 BOM 的合法清单能正常解析（Windows 编辑器常见）
        let with_bom = format!("\u{feff}{}", valid_json());
        assert!(parse_manifest_str(&with_bom).is_ok());
        // 超长 description 被拒
        let mut v = valid_json();
        v["description"] = json!("很长".repeat(400));
        assert!(parse(v).is_err());
        // 超大文件被拒
        let huge = format!(
            "{}{}",
            " ".repeat(MAX_MANIFEST_BYTES as usize + 1),
            valid_json()
        );
        assert!(parse_manifest_str(&huge).is_err());
    }

    #[test]
    fn api_version_compatibility_ranges() {
        assert!(check_api_compatible(1).is_ok());
        assert!(check_api_compatible(0).is_err());
        assert!(check_api_compatible(PLUGIN_API_VERSION + 1).is_err());
        assert!(check_api_compatible(999).is_err());
        // api_version 为 0 的清单在结构校验阶段就被拒绝
        let mut v = valid_json();
        v["api_version"] = json!(0);
        assert!(parse(v).is_err());
        // 结构合法但版本不兼容的清单：清单本身解析成功，由兼容检查单独报告
        let mut v = valid_json();
        v["api_version"] = json!(PLUGIN_API_VERSION + 1);
        let m = parse(v).unwrap();
        assert!(check_api_compatible(m.api_version).is_err());
    }

    #[test]
    fn unknown_extra_fields_are_tolerated_for_forward_compatibility() {
        let mut v = valid_json();
        v["future_field"] = json!({"anything": true});
        assert!(parse(v).is_ok(), "未知字段应被忽略以保持向前兼容");
    }

    #[test]
    fn text_transform_timeout_defaults_and_range_are_enforced() {
        // 未声明：旧插件保持 1.5 秒默认超时（兼容）
        let m = parse(valid_json()).unwrap();
        assert_eq!(m.text_transform_timeout_ms, None);
        assert_eq!(
            m.text_transform_timeout().as_millis(),
            TEXT_TASK_TIMEOUT.as_millis()
        );
        // 合法范围：1500 ~ 15000
        for good in [1500u64, 5000, 8000, 15000] {
            let mut v = valid_json();
            v["text_transform_timeout_ms"] = json!(good);
            let m = parse(v).unwrap();
            assert_eq!(m.text_transform_timeout().as_millis(), good as u128);
        }
        // 超出范围/非法类型被拒
        for bad in [0u64, 1499, 15001, 60000] {
            let mut v = valid_json();
            v["text_transform_timeout_ms"] = json!(bad);
            assert!(parse(v).is_err(), "{bad} 应被拒绝");
        }
        let mut v = valid_json();
        v["text_transform_timeout_ms"] = json!("8000");
        assert!(parse(v).is_err());
        // 即使绕过校验强行构造，取值也会被上限截断
        let mut m = parse(valid_json()).unwrap();
        m.text_transform_timeout_ms = Some(999_999);
        assert_eq!(m.text_transform_timeout(), MAX_TEXT_TASK_TIMEOUT);
    }

    #[test]
    fn settings_entry_is_validated_and_must_exist() {
        // 合法相对 exe
        let mut v = valid_json();
        v["settings_entry"] = json!("settings.exe");
        let m = parse(v.clone()).unwrap();
        assert_eq!(m.settings_entry.as_deref(), Some("settings.exe"));
        assert_eq!(
            m.settings_entry_path(Path::new("D:\\BBVoxi\\plugins\\hello-plugin")),
            Some(PathBuf::from(
                "D:\\BBVoxi\\plugins\\hello-plugin\\settings.exe"
            ))
        );
        // 路径穿越/非 exe/绝对路径被拒（与 entry 同规则）
        for bad in [
            "../settings.exe",
            "C:\\settings.exe",
            "/settings.exe",
            "settings.dll",
            "con.exe",
            " settings.exe",
        ] {
            let mut v = valid_json();
            v["settings_entry"] = json!(bad);
            assert!(parse(v).is_err(), "非法 settings_entry「{bad}」应被拒绝");
        }
        // 未声明时没有设置程序路径
        let m = parse(valid_json()).unwrap();
        assert!(m.settings_entry.is_none());
        assert_eq!(m.settings_entry_path(Path::new("D:\\x")), None);
        // load_manifest：设置程序文件不存在时报错；存在时通过
        let root = TempDir::new("settings-entry");
        let dir = root.0.join("hello-plugin");
        std::fs::create_dir_all(&dir).unwrap();
        write_manifest(&dir, &v);
        std::fs::write(dir.join("plugin.exe"), b"stub").unwrap();
        let err = load_manifest(&dir).unwrap_err();
        assert!(err.contains("设置程序文件不存在"), "{err}");
        std::fs::write(dir.join("settings.exe"), b"stub").unwrap();
        let m = load_manifest(&dir).unwrap();
        assert_eq!(m.settings_entry.as_deref(), Some("settings.exe"));
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "bbvoxi-plugin-manifest-test-{}-{name}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_manifest(dir: &Path, value: &Value) {
        std::fs::write(dir.join(MANIFEST_FILE), value.to_string()).unwrap();
    }

    #[test]
    fn load_manifest_checks_dir_name_entry_file_and_corruption() {
        let root = TempDir::new("load");
        let dir = root.0.join("hello-plugin");
        std::fs::create_dir_all(&dir).unwrap();
        write_manifest(&dir, &valid_json());
        // 入口不存在 → 报错
        let err = load_manifest(&dir).unwrap_err();
        assert!(err.contains("入口文件不存在"), "{err}");
        // 入口是目录 → 报错
        std::fs::create_dir_all(dir.join("plugin.exe")).unwrap();
        let err = load_manifest(&dir).unwrap_err();
        assert!(err.contains("不是普通文件"), "{err}");
        std::fs::remove_dir_all(dir.join("plugin.exe")).unwrap();
        // 入口是普通文件 → 成功
        std::fs::write(dir.join("plugin.exe"), b"stub").unwrap();
        let m = load_manifest(&dir).unwrap();
        assert_eq!(m.id, "hello-plugin");

        // 目录名与 id 不一致 → 拒绝
        let other = root.0.join("other-plugin");
        std::fs::create_dir_all(&other).unwrap();
        write_manifest(&other, &valid_json());
        std::fs::write(other.join("plugin.exe"), b"stub").unwrap();
        let err = load_manifest(&other).unwrap_err();
        assert!(err.contains("不一致"), "{err}");

        // 清单损坏 → 报错且不影响同目录其他插件（这里只验证报错）
        std::fs::write(dir.join(MANIFEST_FILE), "{broken").unwrap();
        assert!(load_manifest(&dir).is_err());

        // 缺少清单 → 报错
        let empty = root.0.join("empty-plugin");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(load_manifest(&empty).is_err());
    }
}
