// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! 测试用极简 WebDAV 模拟服务器（只在 `cargo test` 编译，无界面、不联网）。
//!
//! 用标准库 `TcpListener` 手写 HTTP/1.1：支持 Basic Auth、PUT/GET/MKCOL/PROPFIND、
//! ETag 与 If-None-Match（304）、目录不存在返回 409/404、可注入故障状态码，
//! 并记录所有原始请求（含请求头与二进制 body）供断言协议细节。

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use base64::Engine as _;

/// 模拟服务器记录到的一次原始请求
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    /// 键统一为小写
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl RecordedRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

struct FileEntry {
    bytes: Vec<u8>,
    etag: String,
}

#[derive(Clone)]
struct FailRule {
    method: String,
    path_contains: Option<String>,
    status: u16,
    remaining: u32,
}

struct Inner {
    expected_auth: Option<String>,
    files: HashMap<String, FileEntry>,
    dirs: HashSet<String>,
    etag_enabled: bool,
    version: u64,
    put_missing_dir_status: u16,
    propfind_override: Option<u16>,
    rules: Vec<FailRule>,
    log: Vec<RecordedRequest>,
}

impl Inner {
    fn new(auth: Option<(&str, &str)>) -> Self {
        let expected_auth = auth.map(|(user, pass)| {
            let cred = format!("{user}:{pass}");
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(cred.as_bytes())
            )
        });
        let mut dirs = HashSet::new();
        dirs.insert("/".to_string());
        dirs.insert("/dav".to_string());
        Self {
            expected_auth,
            files: HashMap::new(),
            dirs,
            etag_enabled: true,
            version: 0,
            put_missing_dir_status: 409,
            propfind_override: None,
            rules: Vec::new(),
            log: Vec::new(),
        }
    }

    fn next_etag(&mut self) -> String {
        self.version += 1;
        format!("\"mock-v{}\"", self.version)
    }

    fn take_rule(&mut self, method: &str, path: &str) -> Option<u16> {
        for rule in self.rules.iter_mut() {
            if rule.remaining > 0
                && rule.method.eq_ignore_ascii_case(method)
                && rule
                    .path_contains
                    .as_deref()
                    .is_none_or(|needle| path.contains(needle))
            {
                rule.remaining -= 1;
                return Some(rule.status);
            }
        }
        None
    }

    fn parent_dir(path: &str) -> &str {
        match path.rsplit_once('/') {
            Some((dir, _)) if !dir.is_empty() => dir,
            _ => "/",
        }
    }

    /// 把路径上的父目录全部标记为已存在（用于直接注入文件的测试辅助）
    fn ensure_parent_dirs(&mut self, path: &str) {
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        let mut cur = String::new();
        if parts.len() <= 1 {
            return;
        }
        for part in &parts[..parts.len() - 1] {
            cur.push('/');
            cur.push_str(part);
            self.dirs.insert(cur.clone());
        }
    }

    fn ensure_dir(&mut self, path: &str) {
        let mut cur = String::new();
        for part in path.trim_matches('/').split('/') {
            if part.is_empty() {
                continue;
            }
            cur.push('/');
            cur.push_str(part);
            self.dirs.insert(cur.clone());
        }
    }
}

/// 本地模拟 WebDAV 服务器（后台线程监听 127.0.0.1 随机端口）
pub struct MockDavServer {
    addr: SocketAddr,
    state: Arc<Mutex<Inner>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MockDavServer {
    /// 启动模拟服务器；`auth` 为 `Some((用户名, 密码))` 时要求 Basic Auth。
    pub fn start(auth: Option<(&str, &str)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("模拟 WebDAV 服务器绑定端口失败");
        listener.set_nonblocking(true).expect("设置非阻塞失败");
        let addr = listener.local_addr().expect("取本地端口失败");
        let state = Arc::new(Mutex::new(Inner::new(auth)));
        let stop = Arc::new(AtomicBool::new(false));
        let st = Arc::clone(&state);
        let sp = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("bbvoxi-mock-dav".into())
            .spawn(move || {
                while !sp.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let st = Arc::clone(&st);
                            let _ = std::thread::Builder::new()
                                .name("bbvoxi-mock-dav-conn".into())
                                .spawn(move || handle_conn(stream, st));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(3));
                        }
                        Err(_) => break,
                    }
                }
            })
            .expect("启动模拟 WebDAV 线程失败");
        Self {
            addr,
            state,
            stop,
            thread: Some(thread),
        }
    }

    /// 服务器根地址（形如 `http://127.0.0.1:PORT/dav/`）
    pub fn url(&self) -> String {
        format!("http://{}/dav/", self.addr)
    }

    pub fn set_etag_enabled(&self, enabled: bool) {
        lock(&self.state).etag_enabled = enabled;
    }

    pub fn set_put_missing_dir_status(&self, status: u16) {
        lock(&self.state).put_missing_dir_status = status;
    }

    pub fn set_propfind_override(&self, status: Option<u16>) {
        lock(&self.state).propfind_override = status;
    }

    /// 注入故障：接下来 `times` 次匹配 `method` 且路径包含 `path_contains` 的请求返回 `status`
    pub fn add_fail_rule(
        &self,
        method: &str,
        path_contains: Option<&str>,
        status: u16,
        times: u32,
    ) {
        lock(&self.state).rules.push(FailRule {
            method: method.to_string(),
            path_contains: path_contains.map(str::to_string),
            status,
            remaining: times,
        });
    }

    /// 直接创建目录（相当于预置远端结构）
    pub fn create_dir(&self, path: &str) {
        lock(&self.state).ensure_dir(path);
    }

    /// 服务器上是否存在该目录（测试主动建目录逻辑用）
    pub fn dir_exists(&self, path: &str) -> bool {
        lock(&self.state).dirs.contains(path)
    }

    /// 直接向服务器写文件（不经过 HTTP、不记日志），用于预置远端数据/模拟另一台设备上传
    pub fn direct_put_file(&self, path: &str, bytes: &[u8]) {
        let mut st = lock(&self.state);
        st.ensure_parent_dirs(path);
        let etag = if st.etag_enabled {
            st.next_etag()
        } else {
            st.version += 1;
            String::new()
        };
        st.files.insert(
            path.to_string(),
            FileEntry {
                bytes: bytes.to_vec(),
                etag,
            },
        );
    }

    pub fn file(&self, path: &str) -> Option<Vec<u8>> {
        lock(&self.state).files.get(path).map(|f| f.bytes.clone())
    }

    pub fn file_exists(&self, path: &str) -> bool {
        lock(&self.state).files.contains_key(path)
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        lock(&self.state).log.clone()
    }

    pub fn clear_requests(&self) {
        lock(&self.state).log.clear();
    }

    pub fn shutdown(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.stop.store(true, Ordering::Relaxed);
            let _ = thread.join();
        }
    }
}

impl Drop for MockDavServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn lock(state: &Arc<Mutex<Inner>>) -> std::sync::MutexGuard<'_, Inner> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

/// 解析出来的一次 HTTP 请求
struct ParsedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn handle_conn(mut stream: TcpStream, state: Arc<Mutex<Inner>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Some(ParsedRequest {
        method,
        path,
        headers,
        body,
    }) = read_request(&mut stream)
    else {
        return;
    };
    let mut st = lock(&state);
    st.log.push(RecordedRequest {
        method: method.clone(),
        path: path.clone(),
        headers: headers.clone(),
        body: body.clone(),
    });
    // 认证检查（与真实 WebDAV 一样，所有方法都要过 Basic Auth）
    if let Some(expected) = &st.expected_auth {
        if headers.get("authorization").map(String::as_str) != Some(expected.as_str()) {
            drop(st);
            write_response(
                stream,
                401,
                &[(
                    "WWW-Authenticate".to_string(),
                    "Basic realm=\"bbvoxi\"".to_string(),
                )],
                &[],
            );
            return;
        }
    }
    if let Some(status) = st.take_rule(&method, &path) {
        drop(st);
        write_response(stream, status, &[], &[]);
        return;
    }
    let (status, extra_headers, resp_body) = match method.as_str() {
        "PUT" => {
            let parent = Inner::parent_dir(&path);
            if !st.dirs.contains(parent) {
                (st.put_missing_dir_status, Vec::new(), Vec::new())
            } else {
                let etag = if st.etag_enabled {
                    st.next_etag()
                } else {
                    st.version += 1;
                    String::new()
                };
                let mut resp_headers = Vec::new();
                if !etag.is_empty() {
                    resp_headers.push(("ETag".to_string(), etag.clone()));
                }
                st.files.insert(
                    path.clone(),
                    FileEntry {
                        bytes: body.clone(),
                        etag,
                    },
                );
                (201, resp_headers, Vec::new())
            }
        }
        "GET" => match st.files.get(&path) {
            None => (404, Vec::new(), Vec::new()),
            Some(file) => {
                let inm = headers.get("if-none-match").map(String::as_str);
                if st.etag_enabled && !file.etag.is_empty() && inm == Some(file.etag.as_str()) {
                    (304, Vec::new(), Vec::new())
                } else {
                    let mut resp_headers = Vec::new();
                    if st.etag_enabled && !file.etag.is_empty() {
                        resp_headers.push(("ETag".to_string(), file.etag.clone()));
                    }
                    (200, resp_headers, file.bytes.clone())
                }
            }
        },
        "MKCOL" => {
            if st.dirs.contains(&path) {
                (405, Vec::new(), Vec::new())
            } else if !st.dirs.contains(Inner::parent_dir(&path)) {
                (409, Vec::new(), Vec::new())
            } else {
                st.dirs.insert(path.clone());
                (201, Vec::new(), Vec::new())
            }
        }
        "PROPFIND" => {
            if let Some(code) = st.propfind_override {
                (code, Vec::new(), Vec::new())
            } else if st.dirs.contains(&path) || st.files.contains_key(&path) {
                let xml = b"<?xml version=\"1.0\" encoding=\"utf-8\"?><d:multistatus xmlns:d=\"DAV:\"></d:multistatus>";
                (
                    207,
                    vec![("Content-Type".to_string(), "application/xml".to_string())],
                    xml.to_vec(),
                )
            } else {
                (404, Vec::new(), Vec::new())
            }
        }
        _ => (405, Vec::new(), Vec::new()),
    };
    drop(st);
    write_response(stream, status, &extra_headers, &resp_body);
}

fn read_request(stream: &mut TcpStream) -> Option<ParsedRequest> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 16 * 1024 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split(' ');
    let method = parts.next()?.to_string();
    let target = parts.next()?;
    let path = target
        .split(['?', '#'])
        .next()
        .unwrap_or(target)
        .to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((key, value)) = line.split_once(':') {
            headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let body_start = header_end + 4;
    let mut body = buf[body_start..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);
    Some(ParsedRequest {
        method,
        path,
        headers,
        body,
    })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn write_response(mut stream: TcpStream, status: u16, headers: &[(String, String)], body: &[u8]) {
    let reason = match status {
        200 => "OK",
        201 => "Created",
        207 => "Multi-Status",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\nConnection: close\r\n");
    if status != 304 {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    for (key, value) in headers {
        head.push_str(&format!("{key}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    if status != 304 {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}
