// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! WebDAV HTTP 客户端（ureq + rustls，阻塞调用，只在后台线程里跑）。
//!
//! 协议行为对齐 Xime 官方插件 `webdav-clipboard-sync` 1.1.0：
//! - Basic Auth（用户名/密码去换行，用户名空则不发认证头）
//! - PUT `current.json`（application/json）；图片先 PUT `blobs/<data_name>` 再 PUT JSON
//! - 409/404 找不到目录 → 从 davUrl 之后逐级 MKCOL 再重试一次
//! - GET `current.json` 带 `If-None-Match`（ETag 缓存）：304/404 视为无变更
//! - 附件下载失败清除 ETag（下一轮重试，避免 304 把失败变成永久跳过）
//! - 连接测试用 PROPFIND（Depth: 0）探测 clipboard 目录
//!
//! TLS：使用 ureq 的 rustls（webpki 根证书）正常校验证书，**绝不关闭证书校验**。
//! HTTP 客户端复用项目已启用的 `win-system-proxy` 特性（跟随 Windows 系统代理）。

use std::time::Duration;

use super::protocol::{
    self, classify_propfind, sha256_hex, valid_blob_name, ParsedRemote, PropfindVerdict,
    WireProfile,
};

/// 单次请求（含连接）超时：图片上传/下载可能较慢，给 30 秒；连接 10 秒。
const TIMEOUT_CONNECT: Duration = Duration::from_secs(10);
const TIMEOUT_REQUEST: Duration = Duration::from_secs(30);
/// 读取 `current.json` 的响应体上限：2 MiB 文本 JSON 转义后最坏膨胀 6 倍，再留余量。
const MAX_PROFILE_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// PUT/MKCOL/PROPFIND 的响应体只用来看状态码，最多读这么多（避免被超大响应拖住）。
const SMALL_RESPONSE_LIMIT: usize = 1024 * 1024;
/// 云端完整备份的最大字节数（配置 + 历史 + 统计，正常远小于这个数；防止异常响应占满内存）
const MAX_BACKUP_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DavErrorKind {
    /// 配置不合法（地址为空、URI 无效等）
    Config,
    /// 认证失败 / 无权限（401、403）
    Auth,
    /// 网络错误（DNS 失败、连接失败、超时、TLS 证书校验失败等）
    Network,
    /// 服务器限流（429、503）或请求过于频繁
    RateLimited,
    /// 响应体超过大小上限
    TooLarge,
    /// 其他服务器 / 协议错误
    Server,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DavError {
    pub kind: DavErrorKind,
    pub message: String,
}

impl DavError {
    fn new(kind: DavErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for DavError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn config_error(message: impl Into<String>) -> DavError {
    DavError::new(DavErrorKind::Config, message)
}

fn status_error(status: u16) -> DavError {
    match status {
        401 => DavError::new(
            DavErrorKind::Auth,
            "认证失败（HTTP 401）：用户名或密码不正确",
        ),
        403 => DavError::new(DavErrorKind::Auth, "服务器拒绝访问或没有权限（HTTP 403）"),
        429 => DavError::new(DavErrorKind::RateLimited, "请求过于频繁（HTTP 429）"),
        503 => DavError::new(
            DavErrorKind::RateLimited,
            "服务器限流或暂不可用（HTTP 503）",
        ),
        other => DavError::new(
            DavErrorKind::Server,
            format!("服务器返回错误（HTTP {other}）"),
        ),
    }
}

fn map_ureq_error(err: ureq::Error) -> DavError {
    match err {
        ureq::Error::Timeout(_) => {
            DavError::new(DavErrorKind::Network, "连接超时（网络太慢或被拦截）")
        }
        ureq::Error::HostNotFound => DavError::new(
            DavErrorKind::Network,
            "找不到服务器（域名解析失败，请检查地址和网络）",
        ),
        ureq::Error::ConnectionFailed => DavError::new(
            DavErrorKind::Network,
            "无法连接服务器（请检查地址、端口和网络）",
        ),
        ureq::Error::Io(io) => DavError::new(DavErrorKind::Network, format!("网络错误：{io}")),
        ureq::Error::Tls(msg) => DavError::new(
            DavErrorKind::Network,
            format!("安全连接失败（证书校验未通过或 TLS 错误：{msg}）"),
        ),
        ureq::Error::BodyExceedsLimit(_) => {
            DavError::new(DavErrorKind::TooLarge, "响应内容超过大小上限")
        }
        ureq::Error::StatusCode(code) => status_error(code),
        ureq::Error::TooManyRedirects => {
            DavError::new(DavErrorKind::Network, "服务器重定向次数过多")
        }
        ureq::Error::RedirectFailed => DavError::new(DavErrorKind::Network, "服务器重定向失败"),
        ureq::Error::BadUri(msg) => {
            DavError::new(DavErrorKind::Config, format!("服务器地址不合法：{msg}"))
        }
        other => DavError::new(DavErrorKind::Network, format!("网络请求失败：{other}")),
    }
}

struct DavResponse {
    status: u16,
    etag: Option<String>,
    body: Vec<u8>,
}

/// 连接测试结果分类（界面据此明确区分认证失败 / 网络错误 / 服务器不支持）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestKind {
    Success,
    AuthFailed,
    Network,
    Unsupported,
    RateLimited,
    Server,
    Config,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestResult {
    pub ok: bool,
    pub kind: TestKind,
    pub message: String,
}

impl TestResult {
    fn ok(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            kind: TestKind::Success,
            message: message.into(),
        }
    }
    fn fail(kind: TestKind, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            kind,
            message: message.into(),
        }
    }
}

/// 拉取远端剪贴板的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullOutcome {
    /// 304 / 404 / 空文件：没有新内容
    Unchanged,
    /// 拿到一条新条目（图片条目会带已校验的附件字节）
    Profile {
        profile: WireProfile,
        attachment: Option<Vec<u8>>,
    },
    /// 远端条目已读取但被丢弃（超过大小上限、校验失败、无法解析等）。
    /// 客户端已缓存 ETag，避免反复下载同一条坏数据。
    Discarded { hash: String, reason: String },
}

/// 一个 WebDAV 剪贴板同步客户端（持有 ETag 缓存，独占于同步引擎线程）。
pub struct WebdavClient {
    agent: ureq::Agent,
    /// 归一化后的服务器地址（无末尾斜杠）
    base_url: String,
    /// 归一化后的远程目录（无首尾斜杠）
    remote_path: String,
    auth_header: Option<String>,
    last_etag: Option<String>,
}

impl WebdavClient {
    /// 按配置创建客户端；只校验地址格式，不发网络请求。
    pub fn new(
        server_url: &str,
        username: &str,
        password: &str,
        remote_path: &str,
    ) -> Result<Self, DavError> {
        let base_url = protocol::normalize_server_url(server_url).map_err(config_error)?;
        Ok(Self::with_base_url(
            base_url,
            username,
            password,
            remote_path,
        ))
    }

    fn with_base_url(base_url: String, username: &str, password: &str, remote_path: &str) -> Self {
        let agent_config = ureq::Agent::config_builder()
            .timeout_connect(Some(TIMEOUT_CONNECT))
            .timeout_global(Some(TIMEOUT_REQUEST))
            // 不把 4xx/5xx 当成传输错误，方便区分 401/404/409/503
            .http_status_as_error(false)
            // PROPFIND / MKCOL 是非标准方法，必须显式允许
            .allow_non_standard_methods(true)
            .max_redirects(3)
            .user_agent(concat!("BBVoxi/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent: agent_config.new_agent(),
            base_url,
            remote_path: protocol::strip_slashes(remote_path.trim()).to_string(),
            auth_header: protocol::basic_auth_header(username, password),
            last_etag: None,
        }
    }

    /// 只读当前缓存的 ETag（测试用）
    #[cfg(test)]
    pub fn cached_etag(&self) -> Option<&str> {
        self.last_etag.as_deref()
    }

    /// 清掉 ETag 缓存：下次拉取会重新下载（例如写本机剪贴板失败后需要重试）。
    pub fn clear_etag(&mut self) {
        self.last_etag = None;
    }

    /// 取出 ETag 缓存（配置保存但服务器地址/账号/目录没变时保留，避免白白重新下载）。
    pub fn take_etag(&mut self) -> Option<String> {
        self.last_etag.take()
    }

    pub fn set_etag(&mut self, etag: Option<String>) {
        self.last_etag = etag;
    }

    fn file_url(&self) -> Result<String, DavError> {
        protocol::build_file_url(&self.base_url, &self.remote_path)
            .ok_or_else(|| config_error("未填写 WebDAV 服务器地址"))
    }

    fn send(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        max_body: usize,
    ) -> Result<DavResponse, DavError> {
        let method = ureq::http::Method::from_bytes(method.as_bytes())
            .map_err(|e| config_error(format!("HTTP 方法无效：{e}")))?;
        let mut builder = ureq::http::Request::builder().method(method).uri(url);
        if let Some(auth) = &self.auth_header {
            builder = builder.header("Authorization", auth.as_str());
        }
        for (key, value) in headers {
            builder = builder.header(*key, *value);
        }
        let mut resp = match body {
            Some(bytes) => self.agent.run(
                builder
                    .body(bytes.to_vec())
                    .map_err(|e| config_error(format!("构造请求失败：{e}")))?,
            ),
            None => self.agent.run(
                builder
                    .body(())
                    .map_err(|e| config_error(format!("构造请求失败：{e}")))?,
            ),
        }
        .map_err(map_ureq_error)?;
        let status = resp.status().as_u16();
        let etag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let body = resp
            .body_mut()
            .with_config()
            .limit(max_body as u64)
            .read_to_vec()
            .map_err(map_ureq_error)?;
        Ok(DavResponse { status, etag, body })
    }

    /// 逐级 MKCOL 创建目标文件所在目录（从 davUrl 之后开始）。
    /// 已存在（2xx / 405 / 重定向）视为成功，与官方插件一致。
    fn ensure_directories(&self, file_url: &str) -> Result<(), DavError> {
        for dir_url in protocol::dir_urls_to_create(&self.base_url, file_url) {
            let resp = self.send("MKCOL", &dir_url, &[], None, SMALL_RESPONSE_LIMIT)?;
            match resp.status {
                200..=299 | 301 | 302 | 307 | 308 | 405 => {}
                other => return Err(status_error(other)),
            }
        }
        Ok(())
    }

    /// 主动确认并按需创建远端 `clipboard` 与 `clipboard/blobs` 目录（幂等）。
    ///
    /// 用途：安卓 Xime 官方插件在 `blobs` 目录缺失时 PUT blob 会收到 403 且不重试 MKCOL；
    /// 客户端连上服务器后先建好目录，手机复制图片才能直接上传。
    /// 已存在的目录服务器通常返回 405（我们视为成功）或 2xx。
    pub fn ensure_clipboard_dirs(&mut self) -> Result<(), DavError> {
        let probe_url = protocol::build_blob_url(&self.base_url, &self.remote_path, "probe.png")
            .ok_or_else(|| config_error("未填写 WebDAV 服务器地址"))?;
        // relative_dir_parts 会依次给出 remotePath、clipboard、blobs 三级目录
        self.ensure_directories(&probe_url)
    }

    /// PUT 一个文件；目录不存在时自动 MKCOL 后重试一次。
    ///
    /// 目录不存在时官方插件遇到的服务器返回 409 或 404；但部分 WebDAV 服务器
    /// （例如 Go `golang.org/x/net/webdav` 系服务）在父目录缺失时对 PUT 直接返回
    /// **403 Forbidden**（而不是 409/404）。实测这类服务器对 MKCOL 是允许的：
    /// 先逐级 MKCOL（已存在的目录返回 405 视为成功）再重试 PUT 即可成功。
    /// 因此 403 也尝试建目录后重试；若 MKCOL 本身也被拒，按建目录的真实错误返回。
    /// 成功时把响应里的 ETag 写入缓存（有才写，与官方插件一致）。
    fn put_with_mkcol(
        &mut self,
        url: &str,
        content_type: &str,
        body: &[u8],
    ) -> Result<(), DavError> {
        let headers = [("Content-Type", content_type)];
        let mut resp = self.send("PUT", url, &headers, Some(body), SMALL_RESPONSE_LIMIT)?;
        if matches!(resp.status, 403 | 404 | 409) {
            self.ensure_directories(url)?;
            resp = self.send("PUT", url, &headers, Some(body), SMALL_RESPONSE_LIMIT)?;
        }
        if (200..=299).contains(&resp.status) {
            if let Some(etag) = resp.etag {
                self.last_etag = Some(etag);
            }
            Ok(())
        } else {
            Err(status_error(resp.status))
        }
    }

    /// 推送一个 Profile（文本或图片）到远端。
    ///
    /// 图片条目**先 PUT blob、成功后再 PUT JSON**：绝不留下指向缺失附件的悬空引用。
    pub fn push(
        &mut self,
        profile: &WireProfile,
        attachment: Option<&[u8]>,
    ) -> Result<(), DavError> {
        let file_url = self.file_url()?;
        if profile.has_data {
            let data_name = profile
                .data_name
                .as_deref()
                .filter(|n| valid_blob_name(n))
                .ok_or_else(|| DavError::new(DavErrorKind::Server, "图片条目缺少合法的附件名"))?;
            let blob_url = protocol::build_blob_url(&self.base_url, &self.remote_path, data_name)
                .ok_or_else(|| DavError::new(DavErrorKind::Server, "图片附件名非法"))?;
            let bytes = attachment
                .filter(|b| !b.is_empty())
                .ok_or_else(|| DavError::new(DavErrorKind::Server, "图片条目缺少附件字节"))?;
            self.put_with_mkcol(&blob_url, protocol::content_type_for_name(data_name), bytes)?;
        }
        let body = serde_json::to_vec(profile)
            .map_err(|e| DavError::new(DavErrorKind::Server, format!("Profile 序列化失败：{e}")))?;
        self.put_with_mkcol(&file_url, "application/json", &body)?;
        Ok(())
    }

    /// 拉取远端剪贴板（带 ETag 条件请求）。
    ///
    /// `max_blob_bytes`：本机允许下载的单张图片字节上限（来自设置里的图片大小限制）。
    pub fn pull(&mut self, max_blob_bytes: u64) -> Result<PullOutcome, DavError> {
        let file_url = self.file_url()?;
        let mut headers: Vec<(&str, &str)> = Vec::new();
        if let Some(etag) = self.last_etag.as_deref() {
            headers.push(("If-None-Match", etag));
        }
        let resp = match self.send("GET", &file_url, &headers, None, MAX_PROFILE_RESPONSE_BYTES) {
            Ok(resp) => resp,
            Err(e) if e.kind == DavErrorKind::TooLarge => {
                return Ok(PullOutcome::Discarded {
                    hash: String::new(),
                    reason: "远端剪贴板文件超过大小上限".into(),
                });
            }
            Err(e) => return Err(e),
        };
        match resp.status {
            304 | 404 => return Ok(PullOutcome::Unchanged),
            200..=299 => {}
            other => return Err(status_error(other)),
        }
        if let Some(etag) = resp.etag {
            self.last_etag = Some(etag);
        }
        match protocol::parse_remote_body(&resp.body) {
            ParsedRemote::Empty => Ok(PullOutcome::Unchanged),
            ParsedRemote::Invalid(reason) => Ok(PullOutcome::Discarded {
                hash: String::new(),
                reason: format!("远端剪贴板文件无法解析：{reason}"),
            }),
            ParsedRemote::LegacyPlainText(text) => {
                // 与官方插件完全一致：旧版纯文本按纯文本 profile 返回，hash 留空由上层补算
                let size = text.len() as u64;
                Ok(PullOutcome::Profile {
                    profile: WireProfile {
                        kind: "text".into(),
                        hash: String::new(),
                        text,
                        has_data: false,
                        data_name: None,
                        size,
                        source: None,
                    },
                    attachment: None,
                })
            }
            ParsedRemote::Profile(profile) => self.finish_pull(profile, max_blob_bytes),
        }
    }

    fn finish_pull(
        &mut self,
        profile: WireProfile,
        max_blob_bytes: u64,
    ) -> Result<PullOutcome, DavError> {
        if !profile.has_data {
            return Ok(PullOutcome::Profile {
                profile,
                attachment: None,
            });
        }
        let Some(data_name) = profile.data_name.clone().filter(|n| valid_blob_name(n)) else {
            return Ok(PullOutcome::Discarded {
                hash: profile.hash,
                reason: "远端图片条目缺少合法的附件名".into(),
            });
        };
        let declared_hash = profile.hash.trim().to_ascii_lowercase();
        if profile.size > max_blob_bytes {
            return Ok(PullOutcome::Discarded {
                hash: declared_hash,
                reason: format!(
                    "远端图片超过本机大小上限（{:.1} MB，上限 {:.0} MB）",
                    profile.size as f64 / 1024.0 / 1024.0,
                    max_blob_bytes as f64 / 1024.0 / 1024.0
                ),
            });
        }
        let blob_url = protocol::build_blob_url(&self.base_url, &self.remote_path, &data_name)
            .ok_or_else(|| DavError::new(DavErrorKind::Server, "图片附件名非法"))?;
        let blob_resp = match self.send(
            "GET",
            &blob_url,
            &[],
            None,
            max_blob_bytes.saturating_add(1) as usize,
        ) {
            Ok(resp) => resp,
            Err(e) if e.kind == DavErrorKind::TooLarge => {
                // JSON 里声明的 size 不可信 / 实际附件更大：缓存 ETag 避免反复下载
                return Ok(PullOutcome::Discarded {
                    hash: declared_hash,
                    reason: "远端图片超过本机大小上限".into(),
                });
            }
            Err(e) => {
                // 附件暂时下载失败（网络/服务器错误）：清掉 ETag，否则下一轮 304
                // 会让这次失败变成永久跳过（与官方插件一致的修复）。
                self.last_etag = None;
                return Err(e);
            }
        };
        if !(200..=299).contains(&blob_resp.status) {
            self.last_etag = None;
            return Err(status_error(blob_resp.status));
        }
        if blob_resp.body.is_empty() {
            self.last_etag = None;
            return Err(DavError::new(DavErrorKind::Server, "远端附件为空"));
        }
        let actual_hash = sha256_hex(&blob_resp.body);
        if !declared_hash.is_empty() && declared_hash != actual_hash {
            // 远端内容不可信：先按字节重算 hash 再比对，不符即丢弃（不写剪贴板）
            return Ok(PullOutcome::Discarded {
                hash: actual_hash,
                reason: "远端图片校验失败（SHA-256 与声明不一致）".into(),
            });
        }
        let mut profile = profile;
        profile.hash = if declared_hash.is_empty() {
            actual_hash
        } else {
            declared_hash
        };
        Ok(PullOutcome::Profile {
            profile,
            attachment: Some(blob_resp.body),
        })
    }

    /// 云端完整备份文件 URL：`{davUrl}/{remotePath}/bbvoxi/backup.json`。
    fn backup_url(&self) -> Result<String, DavError> {
        protocol::build_backup_url(&self.base_url, &self.remote_path)
            .ok_or_else(|| config_error("未填写 WebDAV 服务器地址"))
    }

    /// 上传云端完整备份到 `{remotePath}/bbvoxi/backup.json`（父目录不存在会自动 MKCOL）。
    ///
    /// 备份与剪贴板是两个不同文件：这里临时保存/恢复 ETag 缓存，避免把备份文件的
    /// ETag 误写进剪贴板的 ETag 缓存（即使调用方复用了同一个客户端也不受影响）。
    pub fn upload_backup(&mut self, bytes: &[u8]) -> Result<(), DavError> {
        if bytes.len() > MAX_BACKUP_BYTES {
            return Err(DavError::new(
                DavErrorKind::TooLarge,
                format!(
                    "备份内容过大（{} 字节，超过 16 MB 上限），未上传",
                    bytes.len()
                ),
            ));
        }
        let url = self.backup_url()?;
        let prev_etag = self.take_etag();
        let result = self.put_with_mkcol(&url, "application/json", bytes);
        self.set_etag(prev_etag);
        result
    }

    /// 下载云端完整备份文件。远端还没有备份时返回明确提示。
    pub fn download_backup(&mut self) -> Result<Vec<u8>, DavError> {
        let url = self.backup_url()?;
        let resp = match self.send("GET", &url, &[], None, MAX_BACKUP_BYTES) {
            Ok(resp) => resp,
            Err(e) if e.kind == DavErrorKind::TooLarge => {
                return Err(DavError::new(
                    DavErrorKind::TooLarge,
                    "云端备份文件超过大小上限（16 MB），已拒绝下载",
                ));
            }
            Err(e) => return Err(e),
        };
        match resp.status {
            200..=299 => {
                if resp.body.is_empty() {
                    return Err(DavError::new(DavErrorKind::Server, "云端备份文件是空的"));
                }
                Ok(resp.body)
            }
            404 => Err(DavError::new(
                DavErrorKind::Server,
                "云端还没有备份文件，请先点「立即备份」",
            )),
            other => Err(status_error(other)),
        }
    }

    /// 测试连接：PROPFIND（Depth: 0）探测 clipboard 目录。
    /// 明确区分配置错误 / 认证失败 / 网络错误 / 服务器不支持 WebDAV / 限流 / 其他错误。
    pub fn test_connection(
        server_url: &str,
        username: &str,
        password: &str,
        remote_path: &str,
    ) -> TestResult {
        let client = match Self::new(server_url, username, password, remote_path) {
            Ok(client) => client,
            Err(e) => return TestResult::fail(TestKind::Config, e.message),
        };
        let Some(file_url) = protocol::build_file_url(&client.base_url, &client.remote_path) else {
            return TestResult::fail(TestKind::Config, "未填写 WebDAV 服务器地址");
        };
        let Some(dir_url) = protocol::clipboard_dir_url(&file_url) else {
            return TestResult::fail(TestKind::Config, "WebDAV 服务器地址不合法");
        };
        let resp = match client.send(
            "PROPFIND",
            &dir_url,
            &[("Depth", "0")],
            None,
            SMALL_RESPONSE_LIMIT,
        ) {
            Ok(resp) => resp,
            Err(e) => {
                let kind = match e.kind {
                    DavErrorKind::Config => TestKind::Config,
                    DavErrorKind::Auth => TestKind::AuthFailed,
                    DavErrorKind::RateLimited => TestKind::RateLimited,
                    DavErrorKind::TooLarge | DavErrorKind::Server => TestKind::Server,
                    DavErrorKind::Network => TestKind::Network,
                };
                return TestResult::fail(kind, format!("网络错误：{}", e.message));
            }
        };
        match classify_propfind(resp.status) {
            PropfindVerdict::Success => TestResult::ok("连接成功（WebDAV 服务器可访问）"),
            PropfindVerdict::AuthFailed => {
                let message = if resp.status == 401 {
                    "认证失败：用户名或密码不正确（HTTP 401）".to_string()
                } else {
                    "服务器拒绝访问：没有访问权限（HTTP 403）".to_string()
                };
                TestResult::fail(TestKind::AuthFailed, message)
            }
            PropfindVerdict::Unsupported => TestResult::fail(
                TestKind::Unsupported,
                format!(
                    "服务器不支持 WebDAV（PROPFIND 返回 HTTP {}），请确认填写的是 WebDAV 地址",
                    resp.status
                ),
            ),
            PropfindVerdict::RateLimited => TestResult::fail(
                TestKind::RateLimited,
                "服务器限流或暂时不可用（HTTP 503），请稍后再试",
            ),
            PropfindVerdict::ServerError(code) => {
                TestResult::fail(TestKind::Server, format!("服务器返回错误（HTTP {code}）"))
            }
        }
    }
}
