// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! Xime WebDAV 剪贴板同步协议（纯逻辑：不碰网络、磁盘与剪贴板）。
//!
//! 严格对齐 Xime 官方插件 `webdav-clipboard-sync` 1.1.0（TypeScript/QuickJS）：
//! - 远端文件：`{davUrl}/{remotePath}/clipboard/current.json`
//! - 附件：`{davUrl}/{remotePath}/clipboard/blobs/{data_name}`（`<sha256>.<ext>`）
//! - Profile JSON 为 snake_case：type / hash / text / has_data / data_name / size / source
//! - 文本 hash = SHA256(UTF-8 文本) 小写 hex；图片 hash = SHA256(原图字节) 小写 hex
//! - 兼容旧版纯文本文件（非 JSON 或没有 text/has_data 字段时按纯文本 profile 处理）

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

/// 剪贴板文件名（相对 remotePath），与 Xime 官方插件一致
pub const CLIPBOARD_FILE: &str = "clipboard/current.json";
/// 云端完整备份的子目录与文件名（相对 remotePath；与剪贴板的 clipboard/ 目录分开，
/// 复用同一个 WebDAV 连接但互不覆盖）
pub const BACKUP_DIR: &str = "bbvoxi";
pub const BACKUP_FILE_NAME: &str = "backup.json";
/// 附件目录名（相对 clipboard 目录）
pub const BLOB_DIR: &str = "blobs";
/// 单张图片最长边（像素）：与 Xime `ClipboardImageStore::MAX_IMAGE_EDGE` 一致
pub const MAX_IMAGE_EDGE: u32 = 4096;
/// 单条文本的字节上限（防止异常远端文件占满内存；2 MiB 足够剪贴板长文本）
pub const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;
/// BBVoxi 上传时写入 `source` 的来源标识（Android 端不校验此字段，仅作来源记录）
pub const DEFAULT_SOURCE: &str = "bbvoxi-windows";

/// 与 Xime `ClipboardProfile` / ximed `Profile` 同构的 wire JSON。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireProfile {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub has_data: bool,
    #[serde(default)]
    pub data_name: Option<String>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub source: Option<String>,
}

impl WireProfile {
    /// 文本条目：hash = SHA256(UTF-8(text))，size = UTF-8 字节数。
    pub fn text(text: impl Into<String>, source: Option<&str>) -> Self {
        let text = text.into();
        let hash = text_hash(&text);
        let size = text.len() as u64;
        Self {
            kind: "text".into(),
            hash,
            text,
            has_data: false,
            data_name: None,
            size,
            source: source.map(str::to_owned),
        }
    }

    /// 图片条目：hash = SHA256(原图字节)，data_name = `<hash>.<ext>`，text 为空串。
    pub fn image(bytes: &[u8], ext: &str, source: Option<&str>) -> Self {
        let hash = sha256_hex(bytes);
        Self {
            kind: "image".into(),
            hash: hash.clone(),
            text: String::new(),
            has_data: true,
            data_name: Some(format!("{hash}.{ext}")),
            size: bytes.len() as u64,
            source: source.map(str::to_owned),
        }
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// 小写 hex SHA-256（与 Xime `ClipboardProfile.sha256Hex` 一致）。
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_lower(&hasher.finalize())
}

/// 文本内容 hash（SHA-256 of UTF-8 bytes，小写 hex）。
pub fn text_hash(text: &str) -> String {
    sha256_hex(text.as_bytes())
}

pub fn strip_trailing_slashes(value: &str) -> &str {
    value.trim_end_matches('/')
}

pub fn strip_slashes(value: &str) -> &str {
    value.trim_matches('/')
}

/// 校验并归一化用户填写的 WebDAV 服务器地址（去首尾空白与末尾斜杠）。
///
/// 只接受 `http://` 与 `https://`，拒绝空白字符、控制字符和缺少主机名的输入。
/// 是否加密由连接层保证：`https://` 走 rustls 证书校验，绝不为连通而关闭校验。
pub fn normalize_server_url(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("未填写 WebDAV 服务器地址".into());
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("服务器地址不能包含空格或换行".into());
    }
    // 查询串/锚点会让路径拼接错位；账号密码请填在下面的用户名/密码框里，
    // 既避免拼出错误地址，也避免凭据混在 URL 里被界面/日志意外带出
    if s.contains('?') || s.contains('#') {
        return Err("服务器地址只填 WebDAV 根地址（如 https://host/dav/），不要带 ? 或 #".into());
    }
    let lower = s.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return Err("服务器地址必须以 https:// 或 http:// 开头".into());
    };
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() {
        return Err("服务器地址缺少主机名".into());
    }
    if host.contains('@') {
        return Err("服务器地址不要包含账号密码，请在下方单独填写用户名和密码".into());
    }
    let base = s.trim_end_matches('/');
    if base.is_empty() || base.ends_with("://") {
        return Err("服务器地址缺少主机名".into());
    }
    Ok(base.to_string())
}

/// 是否 HTTPS 地址（用于界面提示，不参与证书校验开关）。
pub fn is_https(url: &str) -> bool {
    url.trim().to_ascii_lowercase().starts_with("https://")
}

/// 远端剪贴板 JSON 文件 URL：`{davUrl}/{remotePath}/clipboard/current.json`。
pub fn build_file_url(dav_url: &str, remote_path: &str) -> Option<String> {
    let base = strip_trailing_slashes(dav_url.trim());
    if base.is_empty() {
        return None;
    }
    let path = strip_slashes(remote_path.trim());
    let mut url = base.to_string();
    if !path.is_empty() {
        url.push('/');
        url.push_str(path);
    }
    url.push('/');
    url.push_str(CLIPBOARD_FILE);
    Some(url)
}

/// 剪贴板目录 URL（文件 URL 去掉最后一段文件名；用于 PROPFIND 探测）。
pub fn clipboard_dir_url(file_url: &str) -> Option<String> {
    file_url.rsplit_once('/').map(|(dir, _)| dir.to_string())
}

/// 云端完整备份文件 URL：`{davUrl}/{remotePath}/bbvoxi/backup.json`。
///
/// WebDAV（RFC 4918）本身就是通用文件存储：PUT/GET 任意非集合资源、MKCOL 建目录，
/// 所以同一个服务器、同一个账号与远程目录就能顺带存备份，不需要另填一套 WebDAV；
/// 放在独立的 `bbvoxi/` 子目录里，不会与手机 XIME 的 `clipboard/current.json`
/// 和 `clipboard/blobs/` 相互覆盖。
pub fn build_backup_url(dav_url: &str, remote_path: &str) -> Option<String> {
    let base = strip_trailing_slashes(dav_url.trim());
    if base.is_empty() {
        return None;
    }
    let path = strip_slashes(remote_path.trim());
    let mut url = base.to_string();
    if !path.is_empty() {
        url.push('/');
        url.push_str(path);
    }
    url.push('/');
    url.push_str(BACKUP_DIR);
    url.push('/');
    url.push_str(BACKUP_FILE_NAME);
    Some(url)
}

/// 附件名白名单：`^[A-Za-z0-9][A-Za-z0-9._-]*$`（与官方 `dav-url.ts` 一致，顺带挡路径穿越）。
pub fn valid_blob_name(name: &str) -> bool {
    let name = name.trim();
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// 附件 URL：`{davUrl}/{remotePath}/clipboard/blobs/{data_name}`。
pub fn build_blob_url(dav_url: &str, remote_path: &str, data_name: &str) -> Option<String> {
    let name = data_name.trim();
    if !valid_blob_name(name) {
        return None;
    }
    let file = build_file_url(dav_url, remote_path)?;
    let dir = clipboard_dir_url(&file)?;
    Some(format!("{dir}/{BLOB_DIR}/{name}"))
}

/// 取 URL 中 `://` 之后的主机部分并保留路径（用于相对目录计算）。
fn path_part(url: &str) -> &str {
    match url.find("://") {
        Some(idx) => {
            let after = &url[idx + 3..];
            match after.find('/') {
                Some(pos) => &after[pos..],
                None => "",
            }
        }
        None => url,
    }
}

/// 从 `davUrl` 之后到目标目录的相对层级（不含最后一段文件名），与官方 `relativeDirParts` 一致。
pub fn relative_dir_parts(base_url: &str, file_url: &str) -> Vec<String> {
    let base_path = strip_trailing_slashes(path_part(base_url));
    let dir_part = path_part(file_url)
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or("");
    let mut rest = dir_part;
    if !base_path.is_empty() && rest.starts_with(base_path) {
        rest = &rest[base_path.len()..];
    }
    rest.split('/')
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

/// 逐级 MKCOL 需要创建的目录 URL（从 davUrl 之后开始，避免 MKCOL 服务器根被拒）。
pub fn dir_urls_to_create(base_url: &str, file_url: &str) -> Vec<String> {
    let mut current = strip_trailing_slashes(base_url.trim()).to_string();
    let mut out = Vec::new();
    for part in relative_dir_parts(base_url, file_url) {
        current.push('/');
        current.push_str(&part);
        out.push(current.clone());
    }
    out
}

/// Basic Auth 请求头：用户名/密码中的 CR/LF 会被清掉（官方插件同样的修复），
/// 用户名留空时不发认证头（与官方插件一致）。
pub fn basic_auth_header(username: &str, password: &str) -> Option<String> {
    let strip = |v: &str| -> String {
        v.chars()
            .filter(|c| *c != '\r' && *c != '\n')
            .collect::<String>()
    };
    let user = strip(username);
    if user.is_empty() {
        return None;
    }
    let cred = format!("{}:{}", user, strip(password));
    let encoded = base64::engine::general_purpose::STANDARD.encode(cred.as_bytes());
    Some(format!("Basic {encoded}"))
}

/// 扩展名 → Content-Type（与官方插件 `EXT_CONTENT_TYPE` 一致，未知类型退化为二进制流）。
pub fn content_type_for_name(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "heic" | "heif" => "image/heic",
        "avif" => "image/avif",
        _ => "application/octet-stream",
    }
}

/// 读取 PNG 的 IHDR 宽高（非 PNG / 数据不完整返回 None）。
pub fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (width > 0 && height > 0).then_some((width, height))
}

/// 魔数嗅探图片类型（与 Xime `ClipboardImageStore.sniffExtension` 保持相同的判定）。
pub fn sniff_image_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 {
        return None;
    }
    if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        return Some("png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("jpg");
    }
    if bytes.starts_with(b"GIF8") {
        return Some("gif");
    }
    if bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    if bytes.starts_with(b"BM") {
        return Some("bmp");
    }
    if &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        return match brand {
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"mif1" | b"msf1" => {
                Some("heic")
            }
            b"avif" | b"avis" => Some("avif"),
            _ => None,
        };
    }
    None
}

/// 解析远端 `current.json` 字节的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedRemote {
    /// 新版 JSON Profile（文本或图片元数据）
    Profile(WireProfile),
    /// 旧版纯文本文件（非 JSON，或 JSON 对象里既没有 text 也没有 has_data）
    LegacyPlainText(String),
    /// 空文件
    Empty,
    /// 无法解析或字段非法
    Invalid(String),
}

fn json_as_string(value: Option<&serde_json::Value>) -> String {
    match value {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// 按官方插件完全相同的分支解析远端文件：
/// 先试 JSON；对象且（`has_data == true` 或 `text` 键非 null）→ 新 Profile；
/// 否则一律按旧版纯文本兼容处理。
pub fn parse_remote_body(bytes: &[u8]) -> ParsedRemote {
    if bytes.is_empty() {
        return ParsedRemote::Empty;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return ParsedRemote::Invalid("远端文件不是合法的 UTF-8 文本".into());
    };
    if text.is_empty() {
        return ParsedRemote::Empty;
    }
    let parsed: Option<serde_json::Value> = serde_json::from_str(text).ok();
    if let Some(serde_json::Value::Object(map)) = &parsed {
        let has_data = map
            .get("has_data")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let has_text_key = map.get("text").is_some_and(|v| !v.is_null());
        if has_data || has_text_key {
            let kind = match map.get("type") {
                None | Some(serde_json::Value::Null) => "text".to_string(),
                Some(serde_json::Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
            };
            let data_name = map
                .get("data_name")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            if has_data && !data_name.as_deref().is_some_and(valid_blob_name) {
                return ParsedRemote::Invalid("远端图片条目缺少合法的 data_name".into());
            }
            return ParsedRemote::Profile(WireProfile {
                kind,
                hash: json_as_string(map.get("hash")),
                text: json_as_string(map.get("text")),
                has_data,
                data_name,
                size: map.get("size").and_then(|v| v.as_u64()).unwrap_or(0),
                source: map
                    .get("source")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned),
            });
        }
    }
    ParsedRemote::LegacyPlainText(text.to_string())
}

/// 校验通过后的远端条目（hash 已按内容核对/补算）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteItem {
    Text {
        text: String,
        hash: String,
    },
    Image {
        data_name: String,
        /// 小写 hex；可能为空（旧/自定义客户端）——下载后由字节补算
        hash: String,
        declared_size: u64,
    },
}

/// 校验远端 Profile：文本校验 hash 与大小，图片校验附件名与 hash 格式。
pub fn validate_remote_profile(profile: &WireProfile) -> Result<RemoteItem, String> {
    if profile.has_data {
        let data_name = profile
            .data_name
            .clone()
            .filter(|n| valid_blob_name(n))
            .ok_or_else(|| "远端图片条目缺少合法的 data_name".to_string())?;
        let hash = profile.hash.trim().to_ascii_lowercase();
        if !hash.is_empty() && (hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err("远端图片 hash 格式不正确".into());
        }
        Ok(RemoteItem::Image {
            data_name,
            hash,
            declared_size: profile.size,
        })
    } else {
        if profile.kind.eq_ignore_ascii_case("image") {
            return Err("远端图片条目缺少附件数据".into());
        }
        if profile.text.is_empty() {
            return Err("远端文本为空".into());
        }
        if profile.text.len() > MAX_TEXT_BYTES {
            return Err("远端文本超过大小上限".into());
        }
        let expected = text_hash(&profile.text);
        let declared = profile.hash.trim();
        if !declared.is_empty() && !declared.eq_ignore_ascii_case(&expected) {
            return Err("远端文本的 hash 与内容不一致".into());
        }
        Ok(RemoteItem::Text {
            text: profile.text.clone(),
            hash: expected,
        })
    }
}

/// PROPFIND 测试连接的状态码分类（官方插件语义 + 明确区分服务器不支持）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropfindVerdict {
    Success,
    AuthFailed,
    Unsupported,
    RateLimited,
    ServerError(u16),
}

pub fn classify_propfind(status: u16) -> PropfindVerdict {
    match status {
        200..=299 => PropfindVerdict::Success,
        401 | 403 => PropfindVerdict::AuthFailed,
        // 404/409：服务器可访问、目录尚未创建（上传时会逐级 MKCOL）
        404 | 409 => PropfindVerdict::Success,
        // 405/501：服务器不认 PROPFIND（通常不是 WebDAV 服务）
        405 | 501 => PropfindVerdict::Unsupported,
        503 => PropfindVerdict::RateLimited,
        other => PropfindVerdict::ServerError(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 文件地址按官方规则拼接且忽略多余斜杠() {
        assert_eq!(
            build_file_url("https://dav.example.com/dav/", "").unwrap(),
            "https://dav.example.com/dav/clipboard/current.json"
        );
        assert_eq!(
            build_file_url("https://dav.example.com/dav", "xime/").unwrap(),
            "https://dav.example.com/dav/xime/clipboard/current.json"
        );
        assert_eq!(
            build_file_url(" https://host:8080/dav/// ", "/a/b/").unwrap(),
            "https://host:8080/dav/a/b/clipboard/current.json"
        );
        assert!(build_file_url("", "xime").is_none());
    }

    #[test]
    fn 云端备份地址放在独立的_bbvoxi_子目录() {
        assert_eq!(
            build_backup_url("https://dav.example.com/dav/", "xime_backup").unwrap(),
            "https://dav.example.com/dav/xime_backup/bbvoxi/backup.json"
        );
        assert_eq!(
            build_backup_url("https://dav.example.com/dav", "").unwrap(),
            "https://dav.example.com/dav/bbvoxi/backup.json"
        );
        assert!(build_backup_url("", "xime").is_none());
        // 与剪贴板路径不同文件、不同目录，MKCOL 只建到 bbvoxi 这一级
        let backup = build_backup_url("https://host/dav/", "xime_backup").unwrap();
        assert_ne!(
            backup,
            build_file_url("https://host/dav/", "xime_backup").unwrap()
        );
        assert_eq!(
            dir_urls_to_create("https://host/dav/", &backup),
            vec![
                "https://host/dav/xime_backup".to_string(),
                "https://host/dav/xime_backup/bbvoxi".to_string(),
            ]
        );
    }

    #[test]
    fn 服务器地址校验只收_http_与_https_且要求主机名() {
        assert_eq!(
            normalize_server_url("  https://dav.jianguoyun.com/dav/ ").unwrap(),
            "https://dav.jianguoyun.com/dav"
        );
        assert_eq!(
            normalize_server_url("http://127.0.0.1:8080/dav/").unwrap(),
            "http://127.0.0.1:8080/dav"
        );
        for bad in [
            "",
            "   ",
            "ftp://host/dav",
            "https://",
            "https:///path",
            "https://host /dav",
            "dav.jianguoyun.com/dav",
            "https://user:pass@host/dav",
            "https://host/dav?token=1",
            "https://host/dav#frag",
        ] {
            assert!(normalize_server_url(bad).is_err(), "{bad:?} 应被拒绝");
        }
        assert!(is_https("https://host/dav"));
        assert!(!is_https("http://host/dav"));
    }

    #[test]
    fn 附件地址白名单挡住路径穿越() {
        let base = "https://host/dav/";
        assert_eq!(
            build_blob_url(base, "xime", "aa11bb22.png").unwrap(),
            "https://host/dav/xime/clipboard/blobs/aa11bb22.png"
        );
        for bad in [
            "",
            "../evil.png",
            "a/b.png",
            ".hidden",
            "-x.png",
            "a\\b.png",
        ] {
            assert!(build_blob_url(base, "", bad).is_none(), "{bad:?} 应被拒绝");
        }
    }

    #[test]
    fn mkcol_目录层级从_davurl_之后开始() {
        let base = "https://host:8080/dav";
        let file = build_file_url(base, "xime").unwrap();
        assert_eq!(
            dir_urls_to_create(base, &file),
            vec![
                "https://host:8080/dav/xime",
                "https://host:8080/dav/xime/clipboard",
            ]
        );
        let blob = build_blob_url(base, "xime", "h.png").unwrap();
        assert_eq!(
            dir_urls_to_create(base, &blob),
            vec![
                "https://host:8080/dav/xime".to_string(),
                "https://host:8080/dav/xime/clipboard".to_string(),
                "https://host:8080/dav/xime/clipboard/blobs".to_string(),
            ]
        );
        // davUrl 本身带路径时不会把已有目录算进去
        let file_root = build_file_url("https://host/dav/", "").unwrap();
        assert_eq!(
            dir_urls_to_create("https://host/dav/", &file_root),
            vec!["https://host/dav/clipboard"]
        );
    }

    #[test]
    fn basic_认证头清理换行且用户名为空时不发送() {
        let h = basic_auth_header("alice\n", "secret\r\n").unwrap();
        assert_eq!(h, "Basic YWxpY2U6c2VjcmV0");
        assert!(!h.contains('\n'));
        assert!(basic_auth_header("", "secret").is_none());
        // 密码为空但用户名非空仍发送（user:）
        assert_eq!(basic_auth_header("u", "").unwrap(), "Basic dTo=");
    }

    #[test]
    fn hash_算法与官方一致() {
        // SHA-256("") 的标准向量
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        // SHA-256("hello")
        assert_eq!(
            text_hash("hello"),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        let p = WireProfile::text("你好", None);
        assert_eq!(p.kind, "text");
        assert_eq!(p.size, 6);
        assert_eq!(p.hash, text_hash("你好"));
        assert!(!p.has_data && p.data_name.is_none());
    }

    #[test]
    fn 图片_profile_由内容寻址命名() {
        let bytes = [0x89, 0x50, 0x4E, 0x47, 1, 2, 3, 4];
        let p = WireProfile::image(&bytes, "png", Some(DEFAULT_SOURCE));
        assert_eq!(p.kind, "image");
        assert!(p.has_data);
        assert!(p.text.is_empty());
        assert_eq!(p.size, bytes.len() as u64);
        assert_eq!(p.hash, sha256_hex(&bytes));
        assert_eq!(
            p.data_name.as_deref(),
            Some(format!("{}.png", p.hash).as_str())
        );
        // 序列化后的字段名必须是 snake_case（Android 端按此解析）
        let json = serde_json::to_value(&p).unwrap();
        for key in [
            "type",
            "hash",
            "text",
            "has_data",
            "data_name",
            "size",
            "source",
        ] {
            assert!(json.get(key).is_some(), "缺少字段 {key}");
        }
        assert_eq!(json["has_data"], true);
        assert_eq!(json["type"], "image");
    }

    #[test]
    fn 解析新版_json_文本与图片() {
        let json = r#"{"type":"text","hash":"abc","text":"远端内容","has_data":false,"data_name":null,"size":12,"source":"desktop"}"#;
        match parse_remote_body(json.as_bytes()) {
            ParsedRemote::Profile(p) => {
                assert_eq!(p.kind, "text");
                assert_eq!(p.hash, "abc");
                assert_eq!(p.text, "远端内容");
                assert!(!p.has_data);
                assert_eq!(p.source.as_deref(), Some("desktop"));
            }
            other => panic!("应解析为 Profile，实际 {other:?}"),
        }

        let img = r#"{"type":"image","hash":"h9","text":"","has_data":true,"data_name":"h9.png","size":11,"source":null}"#;
        match parse_remote_body(img.as_bytes()) {
            ParsedRemote::Profile(p) => {
                assert!(p.has_data);
                assert_eq!(p.data_name.as_deref(), Some("h9.png"));
                assert_eq!(p.text, "");
                assert_eq!(p.size, 11);
            }
            other => panic!("应解析为图片 Profile，实际 {other:?}"),
        }

        // 图片条目可能没有 text 键，但 has_data=true 必须走 JSON 分支（不能当纯文本）
        let no_text =
            r#"{"type":"image","hash":"h9","has_data":true,"data_name":"h9.png","size":11}"#;
        assert!(matches!(
            parse_remote_body(no_text.as_bytes()),
            ParsedRemote::Profile(p) if p.has_data && p.text.is_empty()
        ));
    }

    #[test]
    fn 解析兼容旧版纯文本与空文件() {
        assert_eq!(parse_remote_body(b""), ParsedRemote::Empty);
        assert_eq!(
            parse_remote_body("旧版纯文本".as_bytes()),
            ParsedRemote::LegacyPlainText("旧版纯文本".into())
        );
        // JSON 对象但没有 text / has_data：官方插件也走纯文本兼容
        assert_eq!(
            parse_remote_body(br#"{"foo":1}"#),
            ParsedRemote::LegacyPlainText(r#"{"foo":1}"#.into())
        );
        assert!(matches!(
            parse_remote_body(&[0xff, 0xfe, 0x00]),
            ParsedRemote::Invalid(_)
        ));
        // 图片条目缺合法 data_name → 非法
        let bad = r#"{"has_data":true,"data_name":"../evil.png","hash":"h","text":""}"#;
        assert!(matches!(
            parse_remote_body(bad.as_bytes()),
            ParsedRemote::Invalid(_)
        ));
    }

    #[test]
    fn 远端条目校验与_hash_补算() {
        let text = "你好，世界 😀";
        let good = WireProfile::text(text, None);
        assert_eq!(
            validate_remote_profile(&good).unwrap(),
            RemoteItem::Text {
                text: text.into(),
                hash: text_hash(text)
            }
        );
        // 官方允许 hash 留空（由宿主计算）
        let mut no_hash = good.clone();
        no_hash.hash.clear();
        assert!(matches!(
            validate_remote_profile(&no_hash),
            Ok(RemoteItem::Text { .. })
        ));
        // hash 不对 → 拒绝
        let mut bad_hash = good.clone();
        bad_hash.hash = "00".repeat(32);
        assert!(validate_remote_profile(&bad_hash).is_err());
        // 空文本 → 拒绝
        let empty = WireProfile::text("", None);
        assert!(validate_remote_profile(&empty).is_err());
        // 超过文本上限 → 拒绝
        let huge = WireProfile::text("a".repeat(MAX_TEXT_BYTES + 1), None);
        assert!(validate_remote_profile(&huge).is_err());
        // 图片 hash 格式不对 → 拒绝；空 hash 允许（下载后补算）
        let img = WireProfile::image(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12], "png", None);
        assert!(matches!(
            validate_remote_profile(&img),
            Ok(RemoteItem::Image { .. })
        ));
        let mut bad_img = img.clone();
        bad_img.hash = "xyz".into();
        assert!(validate_remote_profile(&bad_img).is_err());
        let mut no_hash_img = img;
        no_hash_img.hash.clear();
        assert!(matches!(
            validate_remote_profile(&no_hash_img),
            Ok(RemoteItem::Image { hash, .. }) if hash.is_empty()
        ));
    }

    #[test]
    fn 魔数嗅探与_xime_一致() {
        let png = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
        assert_eq!(sniff_image_ext(&png), Some("png"));
        let jpg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(sniff_image_ext(&jpg), Some("jpg"));
        let gif = b"GIF89a\x00\x00\x00\x00\x00\x00";
        assert_eq!(sniff_image_ext(gif), Some("gif"));
        let mut webp = *b"RIFF\x00\x00\x00\x00WEBP";
        assert_eq!(sniff_image_ext(&webp), Some("webp"));
        webp[8] = b'X';
        assert_eq!(sniff_image_ext(&webp), None);
        let mut bmp = vec![0u8; 12];
        bmp[0] = b'B';
        bmp[1] = b'M';
        assert_eq!(sniff_image_ext(&bmp), Some("bmp"));
        let mut heic = *b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00";
        assert_eq!(sniff_image_ext(&heic), Some("heic"));
        heic[8..12].copy_from_slice(b"avif");
        assert_eq!(sniff_image_ext(&heic), Some("avif"));
        assert_eq!(sniff_image_ext(b"short"), None);
    }

    #[test]
    fn content_type_与扩展名一致() {
        assert_eq!(content_type_for_name("abc.png"), "image/png");
        assert_eq!(content_type_for_name("ABC.JPG"), "image/jpeg");
        assert_eq!(content_type_for_name("a.jpeg"), "image/jpeg");
        assert_eq!(content_type_for_name("a.webp"), "image/webp");
        assert_eq!(content_type_for_name("noext"), "application/octet-stream");
    }

    #[test]
    fn propfind_状态分类区分认证失败与不支持() {
        assert_eq!(classify_propfind(207), PropfindVerdict::Success);
        assert_eq!(classify_propfind(200), PropfindVerdict::Success);
        assert_eq!(classify_propfind(404), PropfindVerdict::Success);
        assert_eq!(classify_propfind(401), PropfindVerdict::AuthFailed);
        assert_eq!(classify_propfind(403), PropfindVerdict::AuthFailed);
        assert_eq!(classify_propfind(405), PropfindVerdict::Unsupported);
        assert_eq!(classify_propfind(501), PropfindVerdict::Unsupported);
        assert_eq!(classify_propfind(503), PropfindVerdict::RateLimited);
        assert_eq!(classify_propfind(500), PropfindVerdict::ServerError(500));
    }
}
