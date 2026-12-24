//! 集成测试用的最小本地 HTTP 模拟服务（只监听 127.0.0.1 随机端口，不访问外网）。
//!
//! 每个连接一个线程处理（支持并发与延迟响应），记录收到的请求供断言，
//! 按测试设定的行为返回状态码/响应体/延迟/断开等。

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 模拟服务收到的请求记录。
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl RecordedRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == lower)
            .map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or(serde_json::Value::Null)
    }
}

/// 模拟服务对一次请求的响应。
#[derive(Debug, Clone)]
pub struct MockResponse {
    pub status: u16,
    pub body: String,
    /// 响应前等待的时间（模拟慢服务/超时）
    pub delay: Duration,
    /// 读完请求后直接断开连接（模拟网络中断）
    pub drop_connection: bool,
    /// 响应体不是合法 JSON（测试非法响应）
    pub chunked: bool,
}

impl MockResponse {
    pub fn json(status: u16, body: serde_json::Value) -> Self {
        Self {
            status,
            body: body.to_string(),
            delay: Duration::ZERO,
            drop_connection: false,
            chunked: false,
        }
    }

    pub fn ok_content(content: &str) -> Self {
        Self::json(
            200,
            serde_json::json!({
                "id": "chatcmpl-mock",
                "object": "chat.completion",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": content},
                    "finish_reason": "stop"
                }]
            }),
        )
    }

    pub fn raw(status: u16, body: &str) -> Self {
        Self {
            status,
            body: body.to_string(),
            delay: Duration::ZERO,
            drop_connection: false,
            chunked: false,
        }
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn with_drop(mut self) -> Self {
        self.drop_connection = true;
        self
    }
}

type Handler = dyn Fn(&RecordedRequest) -> MockResponse + Send + Sync + 'static;

struct Shared {
    handler: std::sync::RwLock<Box<Handler>>,
    requests: Mutex<Vec<RecordedRequest>>,
    connections: AtomicUsize,
    stopped: AtomicBool,
}

/// 运行中的模拟服务句柄。Drop 时停止监听线程。
pub struct MockApi {
    addr: String,
    shared: Arc<Shared>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl MockApi {
    /// 启动模拟服务，`handler` 决定对每个请求的响应。
    pub fn start(
        handler: impl Fn(&RecordedRequest) -> MockResponse + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地随机端口失败");
        let addr = format!("http://{}", listener.local_addr().unwrap());
        // 非阻塞 + 短轮询：Drop 时能尽快退出监听线程
        listener.set_nonblocking(true).unwrap();
        let shared = Arc::new(Shared {
            handler: std::sync::RwLock::new(Box::new(handler)),
            requests: Mutex::new(Vec::new()),
            connections: AtomicUsize::new(0),
            stopped: AtomicBool::new(false),
        });
        let shared_for_thread = Arc::clone(&shared);
        let join = std::thread::Builder::new()
            .name("mock-api-server".into())
            .spawn(move || loop {
                if shared_for_thread.stopped.load(Ordering::Acquire) {
                    return;
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        shared_for_thread.connections.fetch_add(1, Ordering::AcqRel);
                        let shared = Arc::clone(&shared_for_thread);
                        let _ = std::thread::Builder::new()
                            .name("mock-api-conn".into())
                            .spawn(move || handle_conn(stream, shared));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => return,
                }
            })
            .expect("启动模拟服务线程失败");
        Self {
            addr,
            shared,
            join: Some(join),
        }
    }

    /// 服务器根地址（如 `http://127.0.0.1:54321`），用作 Base URL 时后面拼 `/v1`。
    pub fn base_url(&self) -> String {
        format!("{}/v1", self.addr)
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.shared.requests.lock().unwrap().clone()
    }

    pub fn request_count(&self) -> usize {
        self.shared.requests.lock().unwrap().len()
    }

    pub fn connection_count(&self) -> usize {
        self.shared.connections.load(Ordering::Acquire)
    }

    /// 动态替换处理逻辑（模拟服务中途改变行为）。
    pub fn set_handler(
        &self,
        handler: impl Fn(&RecordedRequest) -> MockResponse + Send + Sync + 'static,
    ) {
        *self.shared.handler.write().unwrap() = Box::new(handler);
    }
}

impl Drop for MockApi {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn handle_conn(mut stream: TcpStream, shared: Arc<Shared>) {
    // 明确设回阻塞模式：非阻塞监听器接受的套接字在部分平台会继承非阻塞标志，
    // 那样读请求体时会立刻 WouldBlock 导致响应错乱/RST。
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 4096];
    // keep-alive 循环：同一连接上可顺序处理多个请求（复用连接时不会每次新建连接）
    loop {
        let header_end = loop {
            if let Some(pos) = find_header_end(&buf) {
                break pos;
            }
            match stream.read(&mut tmp) {
                Ok(0) => return,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.len() > 256 * 1024 {
                        return;
                    }
                }
                Err(_) => return,
            }
        };
        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let mut lines = head.split("\r\n");
        let request_line = lines.next().unwrap_or("");
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let mut headers = Vec::new();
        let mut content_length = 0usize;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let k = k.trim().to_string();
                let v = v.trim().to_string();
                if k.eq_ignore_ascii_case("content-length") {
                    content_length = v.parse().unwrap_or(0);
                }
                headers.push((k, v));
            }
        }
        let body_start = header_end + 4;
        while buf.len() < body_start + content_length {
            match stream.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(_) => break,
            }
        }
        let body =
            String::from_utf8_lossy(&buf[body_start..buf.len().min(body_start + content_length)])
                .to_string();
        buf.drain(..body_start + content_length);
        let request = RecordedRequest {
            method,
            path,
            headers,
            body,
        };
        shared.requests.lock().unwrap().push(request.clone());
        let response = {
            let handler = shared.handler.read().unwrap();
            handler(&request)
        };
        if !response.delay.is_zero() {
            std::thread::sleep(response.delay);
        }
        if response.drop_connection {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return;
        }
        let body_bytes = response.body.as_bytes();
        let mut out = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
            response.status,
            reason_phrase(response.status),
            body_bytes.len()
        )
        .into_bytes();
        out.extend_from_slice(body_bytes);
        if stream.write_all(&out).is_err() || stream.flush().is_err() {
            return;
        }
    }
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}
