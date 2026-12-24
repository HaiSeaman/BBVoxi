// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! WebDAV 客户端与同步引擎的自动化测试（模拟服务器 + 内存假剪贴板，全部无界面、不碰真实剪贴板）。

// 测试里常用「先 Default 再逐项赋值」构造配置，规则在测试代码里不必计较
#![allow(clippy::field_reassign_with_default)]

use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;

use crate::config::WebdavConfig;

use super::client::{DavErrorKind, PullOutcome, TestKind, WebdavClient};
use super::mock_server::MockDavServer;
use super::protocol::{self, sha256_hex, text_hash, WireProfile, DEFAULT_SOURCE};
use super::service::{ClipboardBackend, ClipboardRead, WebdavService};
use super::state::{ContentKind, WebdavPhase, WebdavSnapshot};

const DAV_ROOT: &str = "/dav/xime/clipboard";
const CURRENT_JSON: &str = "/dav/xime/clipboard/current.json";

fn base_cfg(server: &MockDavServer, remote_path: &str) -> WebdavConfig {
    let mut cfg = WebdavConfig::default();
    cfg.enabled = true;
    cfg.auto_sync = true;
    cfg.server_url = server.url();
    cfg.remote_path = remote_path.to_string();
    cfg.username = String::new();
    cfg.password = String::new();
    // 生产默认 30 秒；自动化测试用 1 秒拉取间隔，避免空等几分钟
    cfg.pull_interval_seconds = 1;
    cfg
}

/// 生成一张 2×2 的小 PNG（每个像素同色，但不同颜色生成不同字节，方便断言哈希）
fn tiny_png(rgb: [u8; 3]) -> Vec<u8> {
    use image::ImageEncoder;
    let mut rgba = Vec::with_capacity(16);
    for _ in 0..4 {
        rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&rgba, 2, 2, image::ExtendedColorType::Rgba8)
        .expect("生成测试 PNG 失败");
    out
}

/// 按 Xime Android 端官方协议检查 BBVoxi 上传的 current.json 字段完整性
fn android_read_current(server: &MockDavServer, path: &str) -> serde_json::Value {
    let bytes = server.file(path).expect("远端 current.json 不存在");
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).expect("current.json 必须是合法 JSON");
    for key in [
        "type",
        "hash",
        "text",
        "has_data",
        "data_name",
        "size",
        "source",
    ] {
        assert!(
            value.get(key).is_some(),
            "Android Xime 解析所需字段 {key} 缺失：{value}"
        );
    }
    value
}

fn wait_until(timeout: Duration, what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        if cond() {
            return;
        }
        assert!(Instant::now() < deadline, "等待超时：{what}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn wait_snapshot(
    service: &WebdavService,
    timeout: Duration,
    what: &str,
    pred: impl Fn(&WebdavSnapshot) -> bool,
) -> WebdavSnapshot {
    let deadline = Instant::now() + timeout;
    loop {
        let snap = service.snapshot();
        if pred(&snap) {
            return snap;
        }
        assert!(
            Instant::now() < deadline,
            "等待快照超时（{what}），当前：{snap:?}"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

// ============================================================
// 内存假剪贴板（替代真实 Windows 剪贴板，绝不碰主人正在用的剪贴板）
// ============================================================

#[derive(Default)]
struct FakeInner {
    text: Option<String>,
    image_png: Option<Vec<u8>>,
    seq: u32,
    watch_tx: Option<Sender<u32>>,
    written_texts: Vec<String>,
    written_images: Vec<Vec<u8>>,
    /// 模拟写入剪贴板失败（测试下载后写本地失败的重试路径）
    fail_write: bool,
    /// 模拟本地图片超限/不支持（测试上传拦截提示）
    reject_read: Option<String>,
}

#[derive(Clone, Default)]
struct FakeClipboard {
    inner: Arc<Mutex<FakeInner>>,
}

impl FakeClipboard {
    fn new() -> (Self, Arc<Mutex<FakeInner>>) {
        let inner = Arc::new(Mutex::new(FakeInner::default()));
        (
            Self {
                inner: Arc::clone(&inner),
            },
            inner,
        )
    }
}

fn lock_inner(inner: &Arc<Mutex<FakeInner>>) -> std::sync::MutexGuard<'_, FakeInner> {
    inner.lock().unwrap_or_else(|e| e.into_inner())
}

fn fake_copy_text(inner: &Arc<Mutex<FakeInner>>, text: &str, notify: bool) {
    let (seq, tx) = {
        let mut s = lock_inner(inner);
        s.text = Some(text.to_string());
        s.image_png = None;
        s.seq = s.seq.wrapping_add(1).max(1);
        (s.seq, s.watch_tx.clone())
    };
    if notify {
        if let Some(tx) = tx {
            let _ = tx.send(seq);
        }
    }
}

/// 模拟「另一条渠道（P2P）刚把内容写进剪贴板」：序号与共享回声登记一致
fn fake_copy_text_at_seq(inner: &Arc<Mutex<FakeInner>>, text: &str, seq: u32, notify: bool) {
    let tx = {
        let mut s = lock_inner(inner);
        s.text = Some(text.to_string());
        s.image_png = None;
        s.seq = seq;
        s.watch_tx.clone()
    };
    if notify {
        if let Some(tx) = tx {
            let _ = tx.send(seq);
        }
    }
}

fn fake_copy_image(inner: &Arc<Mutex<FakeInner>>, png: &[u8], notify: bool) {
    let (seq, tx) = {
        let mut s = lock_inner(inner);
        s.image_png = Some(png.to_vec());
        s.text = None;
        s.seq = s.seq.wrapping_add(1).max(1);
        (s.seq, s.watch_tx.clone())
    };
    if notify {
        if let Some(tx) = tx {
            let _ = tx.send(seq);
        }
    }
}

impl ClipboardBackend for FakeClipboard {
    fn start_watch(&mut self) -> Result<Receiver<u32>, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        lock_inner(&self.inner).watch_tx = Some(tx);
        Ok(rx)
    }

    fn stop_watch(&mut self) {
        lock_inner(&self.inner).watch_tx = None;
    }

    fn read_current(
        &mut self,
        text_enabled: bool,
        image_enabled: bool,
        _max_image_bytes: u64,
    ) -> ClipboardRead {
        let s = lock_inner(&self.inner);
        if let Some(reason) = &s.reject_read {
            return ClipboardRead::Rejected(reason.clone());
        }
        if image_enabled {
            if let Some(png) = &s.image_png {
                return ClipboardRead::Image {
                    bytes: png.clone(),
                    ext: "png".into(),
                };
            }
        }
        if text_enabled {
            if let Some(text) = &s.text {
                if !text.is_empty() {
                    return ClipboardRead::Text(text.clone());
                }
            }
        }
        ClipboardRead::Empty
    }

    fn current_text(&mut self) -> Option<String> {
        lock_inner(&self.inner)
            .text
            .clone()
            .filter(|t| !t.is_empty())
    }

    fn current_image_bytes(&mut self, _max_image_bytes: u64) -> Option<Vec<u8>> {
        lock_inner(&self.inner).image_png.clone()
    }

    fn write_text(&mut self, text: &str) -> Result<u32, String> {
        let (seq, tx) = {
            let mut s = lock_inner(&self.inner);
            if s.fail_write {
                return Err("模拟写剪贴板失败".into());
            }
            s.text = Some(text.to_string());
            s.image_png = None;
            s.seq = s.seq.wrapping_add(1).max(1);
            s.written_texts.push(text.to_string());
            (s.seq, s.watch_tx.clone())
        };
        if let Some(tx) = tx {
            let _ = tx.send(seq); // 模拟真实监听线程收到「写回剪贴板」通知
        }
        Ok(seq)
    }

    fn write_image(&mut self, bytes: &[u8]) -> Result<u32, String> {
        let (seq, tx) = {
            let mut s = lock_inner(&self.inner);
            if s.fail_write {
                return Err("模拟写剪贴板失败".into());
            }
            s.image_png = Some(bytes.to_vec());
            s.text = None;
            s.seq = s.seq.wrapping_add(1).max(1);
            s.written_images.push(bytes.to_vec());
            (s.seq, s.watch_tx.clone())
        };
        if let Some(tx) = tx {
            let _ = tx.send(seq);
        }
        Ok(seq)
    }
}

// ============================================================
// 一、WebDAV 客户端协议测试（模拟服务器）
// ============================================================

#[test]
fn test_connection_distinguishes_success_auth_network_and_unsupported() {
    let server = MockDavServer::start(Some(("alice", "secret")));
    let url = server.url();

    // 正确凭据：clipboard 目录尚不存在（PROPFIND 404）也视为连接成功（上传时会自动创建）
    let ok = WebdavClient::test_connection(&url, "alice", "secret", "xime");
    assert!(ok.ok, "{}", ok.message);
    assert_eq!(ok.kind, TestKind::Success);

    // 认证失败
    let auth = WebdavClient::test_connection(&url, "alice", "wrong", "xime");
    assert!(!auth.ok);
    assert_eq!(auth.kind, TestKind::AuthFailed);
    assert!(auth.message.contains("认证失败"), "{}", auth.message);

    // 服务器不支持 WebDAV（PROPFIND 405）
    server.set_propfind_override(Some(405));
    let unsupported = WebdavClient::test_connection(&url, "alice", "secret", "xime");
    assert!(!unsupported.ok);
    assert_eq!(unsupported.kind, TestKind::Unsupported);
    assert!(
        unsupported.message.contains("不支持 WebDAV"),
        "{}",
        unsupported.message
    );

    // 限流
    server.set_propfind_override(Some(503));
    let limited = WebdavClient::test_connection(&url, "alice", "secret", "xime");
    assert_eq!(limited.kind, TestKind::RateLimited);

    // 其他服务器错误
    server.set_propfind_override(Some(500));
    let server_err = WebdavClient::test_connection(&url, "alice", "secret", "xime");
    assert_eq!(server_err.kind, TestKind::Server);
    assert!(server_err.message.contains("500"));

    // 配置错误（地址为空 / 协议头不对）
    assert_eq!(
        WebdavClient::test_connection("", "a", "b", "").kind,
        TestKind::Config
    );
    assert_eq!(
        WebdavClient::test_connection("ftp://host/dav", "a", "b", "").kind,
        TestKind::Config
    );

    // 网络错误：连一个没人监听的本地端口
    let closed_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let net = WebdavClient::test_connection(
        &format!("http://127.0.0.1:{closed_port}/dav/"),
        "alice",
        "secret",
        "xime",
    );
    assert!(!net.ok);
    assert_eq!(net.kind, TestKind::Network);
    assert!(net.message.contains("网络错误"), "{}", net.message);
}

#[test]
fn push_text_uses_official_layout_mkcol_and_etag_pull_returns_304() {
    let server = MockDavServer::start(None);
    let url = server.url();
    let mut client = WebdavClient::new(&url, "", "", "xime").unwrap();
    let text = "你好\r\n第二行 😀";
    let profile = WireProfile::text(text, Some(DEFAULT_SOURCE));
    client.push(&profile, None).unwrap();

    let reqs = server.requests();
    let methods: Vec<&str> = reqs.iter().map(|r| r.method.as_str()).collect();
    assert_eq!(
        methods,
        vec!["PUT", "MKCOL", "MKCOL", "PUT"],
        "目录不存在应先逐级 MKCOL 再重试 PUT"
    );
    assert_eq!(reqs[0].path, CURRENT_JSON);
    assert_eq!(reqs[1].path, "/dav/xime");
    assert_eq!(reqs[2].path, "/dav/xime/clipboard");
    let put = &reqs[3];
    assert_eq!(put.header("content-type"), Some("application/json"));
    assert!(
        put.header("user-agent")
            .is_some_and(|v| v.starts_with("BBVoxi/")),
        "应带 User-Agent"
    );
    let value: serde_json::Value = serde_json::from_slice(&put.body).unwrap();
    assert_eq!(value["type"], "text");
    assert_eq!(value["hash"], text_hash(text));
    assert_eq!(value["text"], text);
    assert_eq!(value["has_data"], false);
    assert!(value["data_name"].is_null());
    assert_eq!(value["size"], text.len() as u64);
    assert_eq!(value["source"], DEFAULT_SOURCE);
    assert_eq!(
        server.file(CURRENT_JSON).unwrap(),
        put.body,
        "远端文件内容应就是上传的 JSON"
    );

    // 新客户端首次拉取 → 200 解析；第二次带 If-None-Match → 304 无变更
    let mut reader = WebdavClient::new(&url, "", "", "xime").unwrap();
    match reader.pull(5 * 1024 * 1024).unwrap() {
        PullOutcome::Profile {
            profile: got,
            attachment,
        } => {
            assert_eq!(got, profile);
            assert!(attachment.is_none());
        }
        other => panic!("应拉到文本 Profile，实际 {other:?}"),
    }
    let etag = reader.cached_etag().expect("应缓存响应 ETag").to_string();
    server.clear_requests();
    assert_eq!(
        reader.pull(5 * 1024 * 1024).unwrap(),
        PullOutcome::Unchanged
    );
    let reqs = server.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].method, "GET");
    assert_eq!(reqs[0].header("if-none-match"), Some(etag.as_str()));

    // 推送成功后同一客户端已缓存 ETag → 拉取直接 304（不会把刚推的内容又拉回来）
    assert_eq!(
        client.pull(5 * 1024 * 1024).unwrap(),
        PullOutcome::Unchanged
    );
}

#[test]
fn push_image_uploads_blob_first_and_never_writes_json_when_blob_fails() {
    let server = MockDavServer::start(Some(("alice", "secret")));
    let url = server.url();
    let bytes = tiny_png([10, 20, 30]);
    let profile = WireProfile::image(&bytes, "png", Some(DEFAULT_SOURCE));
    let data_name = profile.data_name.clone().unwrap();
    let mut client = WebdavClient::new(&url, "alice", "secret", "xime").unwrap();
    client.push(&profile, Some(&bytes)).unwrap();

    let reqs = server.requests();
    let methods: Vec<&str> = reqs.iter().map(|r| r.method.as_str()).collect();
    // 首次 PUT blob 发现 blobs 目录不存在 → 逐级 MKCOL（xime / clipboard / blobs）→ 重试 blob → 写 JSON
    assert_eq!(
        methods,
        vec!["PUT", "MKCOL", "MKCOL", "MKCOL", "PUT", "PUT"]
    );
    let first_blob = &reqs[0];
    assert_eq!(first_blob.path, format!("{DAV_ROOT}/blobs/{data_name}"));
    assert_eq!(first_blob.header("content-type"), Some("image/png"));
    assert_eq!(
        first_blob.body, bytes,
        "附件必须按原始字节空传，不能重新压缩"
    );
    let retried_blob = &reqs[4];
    assert_eq!(retried_blob.path, first_blob.path);
    assert_eq!(retried_blob.body, bytes);
    let json_put = &reqs[5];
    assert_eq!(json_put.path, CURRENT_JSON);
    assert_eq!(json_put.header("content-type"), Some("application/json"));
    let value: serde_json::Value = serde_json::from_slice(&json_put.body).unwrap();
    assert_eq!(value["type"], "image");
    assert_eq!(value["has_data"], true);
    assert_eq!(value["text"], "");
    assert_eq!(value["hash"], sha256_hex(&bytes));
    assert_eq!(value["data_name"], data_name);
    assert_eq!(value["size"], bytes.len() as u64);
    assert!(
        value.get("data").is_none(),
        "附件字节不能写进 JSON（否则 Android 端无法下载 blob）"
    );
    assert_eq!(
        server
            .file(&format!("{DAV_ROOT}/blobs/{data_name}"))
            .unwrap(),
        bytes
    );

    // blob 上传失败：只发一次 PUT blob，绝不写 current.json（不产生悬空引用）
    let server2 = MockDavServer::start(Some(("alice", "secret")));
    server2.create_dir(DAV_ROOT);
    server2.create_dir(&format!("{DAV_ROOT}/blobs"));
    server2.add_fail_rule("PUT", Some("/blobs/"), 500, 1);
    let mut client2 = WebdavClient::new(&server2.url(), "alice", "secret", "xime").unwrap();
    let err = client2.push(&profile, Some(&bytes)).unwrap_err();
    assert_eq!(err.kind, DavErrorKind::Server);
    assert_eq!(server2.requests().len(), 1, "blob 失败后不应再写 JSON");
    assert!(server2.requests()[0].path.contains("/blobs/"));
    assert!(
        !server2.file_exists(CURRENT_JSON),
        "blob 失败时远端不能出现指向缺失附件的 JSON"
    );

    // 没有附件字节的图片 profile：直接报错且不发请求
    server2.clear_requests();
    let err = client2.push(&profile, None).unwrap_err();
    assert!(err.message.contains("附件"), "{}", err.message);
    assert!(server2.requests().is_empty());
}

#[test]
fn pull_image_verifies_hash_clears_etag_on_missing_blob_and_reads_legacy_plain_text() {
    let server = MockDavServer::start(None);
    let url = server.url();
    let png = tiny_png([1, 2, 3]);
    let profile = WireProfile::image(&png, "png", None);
    let data_name = profile.data_name.clone().unwrap();
    let blob_path = format!("{DAV_ROOT}/blobs/{data_name}");
    server.direct_put_file(&blob_path, &png);
    server.direct_put_file(CURRENT_JSON, &serde_json::to_vec(&profile).unwrap());

    // 正常拉取图片：字节无损
    let mut client = WebdavClient::new(&url, "", "", "xime").unwrap();
    match client.pull(5 * 1024 * 1024).unwrap() {
        PullOutcome::Profile {
            profile: got,
            attachment,
        } => {
            assert!(got.has_data);
            assert_eq!(got.kind, "image");
            assert_eq!(got.data_name.as_deref(), Some(data_name.as_str()));
            assert_eq!(attachment.as_deref(), Some(png.as_slice()));
        }
        other => panic!("应拉到图片 Profile，实际 {other:?}"),
    }
    assert_eq!(
        client.pull(5 * 1024 * 1024).unwrap(),
        PullOutcome::Unchanged,
        "附件也下载成功后，下一次应凭 ETag 得到 304"
    );

    // 附件字节与声明 hash 不一致 → 丢弃（不返回给引擎），并保留 ETag 避免反复下载
    let bad = tiny_png([9, 9, 9]);
    let mut corrupted = profile.clone();
    corrupted.hash = sha256_hex(&png); // 声明的仍是原图 hash
    server.direct_put_file(&blob_path, &bad);
    server.direct_put_file(CURRENT_JSON, &serde_json::to_vec(&corrupted).unwrap());
    let mut client2 = WebdavClient::new(&url, "", "", "xime").unwrap();
    match client2.pull(5 * 1024 * 1024).unwrap() {
        PullOutcome::Discarded { hash, reason } => {
            assert_eq!(hash, sha256_hex(&bad));
            assert!(reason.contains("校验失败"), "{reason}");
        }
        other => panic!("损坏附件应被丢弃，实际 {other:?}"),
    }
    assert_eq!(
        client2.pull(5 * 1024 * 1024).unwrap(),
        PullOutcome::Unchanged,
        "损坏条目已缓存 ETag，不应反复下载同一份坏数据"
    );

    // 声明大小超过本机上限 → 直接丢弃，不应发 blob GET
    let mut huge = profile.clone();
    huge.size = 2 * 1024 * 1024;
    server.direct_put_file(CURRENT_JSON, &serde_json::to_vec(&huge).unwrap());
    server.clear_requests();
    let mut client3 = WebdavClient::new(&url, "", "", "xime").unwrap();
    match client3.pull(1024 * 1024).unwrap() {
        PullOutcome::Discarded { reason, .. } => {
            assert!(reason.contains("大小上限"), "{reason}");
        }
        other => panic!("超限图片应被丢弃，实际 {other:?}"),
    }
    assert!(
        server
            .requests()
            .iter()
            .all(|r| !r.path.contains("/blobs/")),
        "超过大小上限不应下载附件"
    );

    // 附件缺失（JSON 已上传、blob 还没上来）→ 返回错误并清掉 ETag，补上 blob 后下次能重新拉到
    let server2 = MockDavServer::start(None);
    server2.direct_put_file(CURRENT_JSON, &serde_json::to_vec(&profile).unwrap());
    let mut client4 = WebdavClient::new(&server2.url(), "", "", "xime").unwrap();
    let err = client4.pull(5 * 1024 * 1024).unwrap_err();
    assert_eq!(err.kind, DavErrorKind::Server);
    assert!(
        client4.cached_etag().is_none(),
        "附件下载失败必须清掉 ETag 以便下轮重试"
    );
    server2.direct_put_file(&blob_path, &png);
    match client4.pull(5 * 1024 * 1024).unwrap() {
        PullOutcome::Profile { attachment, .. } => {
            assert_eq!(attachment.as_deref(), Some(png.as_slice()));
        }
        other => panic!("清掉 ETag 后应能重试成功，实际 {other:?}"),
    }

    // 旧版纯文本文件兼容（非 JSON）：按纯文本 profile 返回，hash 留空由上层补算
    server.direct_put_file(CURRENT_JSON, b"old-plain-text");
    let mut client5 = WebdavClient::new(&url, "", "", "xime").unwrap();
    match client5.pull(5 * 1024 * 1024).unwrap() {
        PullOutcome::Profile {
            profile,
            attachment,
        } => {
            assert_eq!(profile.kind, "text");
            assert_eq!(profile.text, "old-plain-text");
            assert_eq!(profile.hash, "");
            assert!(attachment.is_none());
            assert!(matches!(
                protocol::validate_remote_profile(&profile),
                Ok(protocol::RemoteItem::Text { .. })
            ));
        }
        other => panic!("旧版纯文本应兼容，实际 {other:?}"),
    }
}

#[test]
fn push_honors_404_missing_dir_and_reports_503_rate_limit() {
    let server = MockDavServer::start(None);
    server.set_put_missing_dir_status(404);
    let url = server.url();
    let mut client = WebdavClient::new(&url, "", "", "xime").unwrap();
    client.push(&WireProfile::text("hi", None), None).unwrap();
    let methods: Vec<String> = server.requests().into_iter().map(|r| r.method).collect();
    assert_eq!(methods, vec!["PUT", "MKCOL", "MKCOL", "PUT"]);

    server.add_fail_rule("PUT", Some("/current.json"), 503, 1);
    let err = client
        .push(&WireProfile::text("again", None), None)
        .unwrap_err();
    assert_eq!(err.kind, DavErrorKind::RateLimited);
    assert!(err.message.contains("503"), "{}", err.message);
}

#[test]
fn auth_header_strips_newlines_and_is_omitted_when_username_empty() {
    let server = MockDavServer::start(Some(("alice", "secret")));
    let mut client = WebdavClient::new(&server.url(), "alice\n", "secret\r\n", "xime").unwrap();
    client.push(&WireProfile::text("hi", None), None).unwrap();
    let expected = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("alice:secret")
    );
    let put = server
        .requests()
        .into_iter()
        .find(|r| r.method == "PUT")
        .expect("应有 PUT 请求");
    assert_eq!(put.header("authorization"), Some(expected.as_str()));

    let server2 = MockDavServer::start(None);
    let mut client2 = WebdavClient::new(&server2.url(), "", "whatever", "xime").unwrap();
    client2.push(&WireProfile::text("hi", None), None).unwrap();
    assert!(
        server2
            .requests()
            .iter()
            .all(|r| r.header("authorization").is_none()),
        "用户名为空时不发送认证头（与官方插件一致）"
    );
}

// ============================================================
// 二、同步引擎（后台线程 + 假剪贴板 + 模拟服务器）
// ============================================================

#[test]
fn auto_text_sync_uploads_local_copy_and_receives_remote_without_echo_loop() {
    let server = MockDavServer::start(None);
    let cfg = base_cfg(&server, "xime");
    let (fake, inner) = FakeClipboard::new();
    let service = WebdavService::new_with_backend(cfg, Box::new(fake));
    wait_snapshot(&service, Duration::from_secs(5), "首次连接", |s| {
        s.phase == WebdavPhase::Connected
    });
    assert!(server.file(CURRENT_JSON).is_none());

    // Windows 本地复制文字 → 自动上传
    fake_copy_text(&inner, "Windows 复制的内容", true);
    wait_until(
        Duration::from_secs(5),
        "本地文字上传到远端",
        || {
            server.file(CURRENT_JSON).is_some_and(|bytes| {
                serde_json::from_slice::<serde_json::Value>(&bytes)
                    .ok()
                    .is_some_and(|v| v["text"] == "Windows 复制的内容")
            })
        },
    );
    let value = android_read_current(&server, CURRENT_JSON);
    assert_eq!(value["type"], "text");
    assert_eq!(value["hash"], text_hash("Windows 复制的内容"));
    assert_eq!(value["size"], "Windows 复制的内容".len() as u64);
    assert_eq!(value["source"], DEFAULT_SOURCE);
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(3),
        "上传成功状态",
        |s| {
            s.last_sync_ok == Some(true)
                && s.last_sync_result
                    .as_deref()
                    .is_some_and(|t| t.contains("已上传本地文字"))
        },
    );
    assert_eq!(snap.last_content, Some(ContentKind::Text));
    assert!(snap.last_sync_time.is_some());

    let count_puts = || {
        server
            .requests()
            .iter()
            .filter(|r| r.method == "PUT" && r.path.ends_with("/current.json"))
            .count()
    };
    // 首次上传目录不存在：PUT(409) → MKCOL 两次 → PUT 重试成功，共 2 次 PUT
    let puts_after_upload = count_puts();
    assert!(
        (1..=2).contains(&puts_after_upload),
        "首次上传应成功（请求数 {puts_after_upload}）"
    );
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        count_puts(),
        puts_after_upload,
        "上传后的本地通知是回声，不能再次上传"
    );

    // 模拟 Android Xime 通过官方插件上传文字到同一 WebDAV
    let remote_text = "手机发来的内容";
    let remote = WireProfile::text(remote_text, None);
    server.direct_put_file(CURRENT_JSON, &serde_json::to_vec(&remote).unwrap());
    wait_until(
        Duration::from_secs(5),
        "自动轮询拉取远端文字",
        || {
            lock_inner(&inner)
                .written_texts
                .iter()
                .any(|t| t == remote_text)
        },
    );
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(3),
        "接收远端文字状态",
        |s| {
            s.last_sync_ok == Some(true)
                && s.last_sync_result
                    .as_deref()
                    .is_some_and(|t| t.contains("已接收远端文字"))
        },
    );
    assert_eq!(snap.last_content, Some(ContentKind::Text));

    // 写回本机剪贴板引发的通知不能被再次上传（否则 Android ↔ Windows 无限循环）
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(
        count_puts(),
        puts_after_upload,
        "拉取写回后不应产生新的上传请求（无回声循环）"
    );
    // 已登记共享回声表：P2P 渠道也不会把这条写回内容再发一遍
    let written_seq = lock_inner(&inner).seq;
    assert!(crate::clipboard_sync::shared_echo::is_engine_echo(
        &text_hash(remote_text),
        written_seq,
        Instant::now()
    ));
    service.shutdown();
}

#[test]
fn local_upload_failure_is_retried_after_backoff_and_recovers() {
    let server = MockDavServer::start(None);
    let cfg = base_cfg(&server, "");
    server.create_dir("/dav/clipboard");
    // 前两次 PUT 失败（模拟服务器暂时故障），之后恢复
    server.add_fail_rule("PUT", Some("/current.json"), 500, 2);
    let (fake, inner) = FakeClipboard::new();
    let service = WebdavService::new_with_backend(cfg, Box::new(fake));
    wait_snapshot(&service, Duration::from_secs(5), "首次连接", |s| {
        s.phase == WebdavPhase::Connected
    });

    fake_copy_text(&inner, "暂时失败但不应丢的内容", true);
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(3),
        "上传失败提示",
        |s| s.upload_error.is_some() && s.last_sync_ok == Some(false),
    );
    assert!(
        snap.upload_error.as_deref().unwrap().contains("500"),
        "{:?}",
        snap.upload_error
    );
    assert!(
        server.file("/dav/clipboard/current.json").is_none(),
        "两次失败期间远端不应有该文件"
    );

    // 后台按退避自动重试：服务器恢复后内容自动补传成功
    wait_until(Duration::from_secs(5), "退避重试成功", || {
        server
            .file("/dav/clipboard/current.json")
            .is_some_and(|bytes| {
                serde_json::from_slice::<serde_json::Value>(&bytes)
                    .ok()
                    .is_some_and(|v| v["text"] == "暂时失败但不应丢的内容")
            })
    });
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(3),
        "补传成功状态",
        |s| {
            s.upload_error.is_none()
                && s.last_sync_ok == Some(true)
                && s.last_sync_result
                    .as_deref()
                    .is_some_and(|t| t.contains("已上传本地文字"))
        },
    );
    assert_eq!(snap.phase, WebdavPhase::Connected);
    service.shutdown();
}

#[test]
fn auto_image_sync_receives_android_image_and_uploads_local_image_without_loop() {
    let server = MockDavServer::start(None);
    let mut cfg = base_cfg(&server, "xime");
    cfg.image_max_mb = 1;
    let (fake, inner) = FakeClipboard::new();

    // 预置 Android Xime 端上传的图片（先 blob 后 JSON，与官方协议一致）
    let png_remote = tiny_png([200, 10, 20]);
    let remote_profile = WireProfile::image(&png_remote, "png", None);
    let remote_name = remote_profile.data_name.clone().unwrap();
    server.direct_put_file(&format!("{DAV_ROOT}/blobs/{remote_name}"), &png_remote);
    server.direct_put_file(CURRENT_JSON, &serde_json::to_vec(&remote_profile).unwrap());
    let service = WebdavService::new_with_backend(cfg, Box::new(fake));

    wait_until(
        Duration::from_secs(5),
        "启动即拉取远端图片并写入剪贴板",
        || {
            lock_inner(&inner)
                .written_images
                .iter()
                .any(|b| b == &png_remote)
        },
    );
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(3),
        "图片接收状态",
        |s| {
            s.last_content == Some(ContentKind::Image)
                && s.last_sync_ok == Some(true)
                && s.last_sync_result
                    .as_deref()
                    .is_some_and(|t| t.contains("已接收远端图片"))
        },
    );
    assert_eq!(snap.last_content, Some(ContentKind::Image));
    assert!(
        server.requests().iter().all(|r| r.method != "PUT"),
        "拉取图片写回剪贴板后不应反向上传"
    );

    // 本地复制另一张图片 → 上传：必须先把 blob PUT 成功，再 PUT JSON
    let png_local = tiny_png([1, 250, 30]);
    let local_hash = sha256_hex(&png_local);
    let local_name = format!("{local_hash}.png");
    server.clear_requests();
    fake_copy_image(&inner, &png_local, true);
    wait_until(
        Duration::from_secs(5),
        "本地图片上传到远端",
        || {
            server.file(CURRENT_JSON).is_some_and(|bytes| {
                serde_json::from_slice::<serde_json::Value>(&bytes)
                    .ok()
                    .is_some_and(|v| v["hash"] == local_hash)
            })
        },
    );
    let value = android_read_current(&server, CURRENT_JSON);
    assert_eq!(value["type"], "image");
    assert_eq!(value["has_data"], true);
    assert_eq!(value["text"], "");
    assert_eq!(value["size"], png_local.len() as u64);
    assert_eq!(value["data_name"], local_name);
    assert_eq!(
        server
            .file(&format!("{DAV_ROOT}/blobs/{local_name}"))
            .as_deref(),
        Some(png_local.as_slice()),
        "远端 blob 字节必须与原图完全一致（无损）"
    );
    let reqs = server.requests();
    let blob_idx = reqs
        .iter()
        .position(|r| r.method == "PUT" && r.path.contains("/blobs/"))
        .expect("应上传 blob");
    let json_idx = reqs
        .iter()
        .position(|r| r.method == "PUT" && r.path.ends_with("/current.json"))
        .expect("应上传 JSON");
    assert!(blob_idx < json_idx, "必须先上传 blob 再写 JSON");
    assert_eq!(reqs[blob_idx].header("content-type"), Some("image/png"));
    assert_eq!(reqs[blob_idx].body, png_local);
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(3),
        "图片上传成功状态",
        |s| {
            s.last_content == Some(ContentKind::Image)
                && s.last_sync_result
                    .as_deref()
                    .is_some_and(|t| t.contains("已上传本地图片"))
        },
    );
    assert_eq!(snap.last_sync_ok, Some(true));

    // 图片上传完成后不能因剪贴板通知再次上传（无循环）
    let puts_before = server
        .requests()
        .iter()
        .filter(|r| r.method == "PUT")
        .count();
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|r| r.method == "PUT")
            .count(),
        puts_before,
        "本地图片上传后不应再产生重复上传"
    );

    // 远端图片超过 1 MB 上限 → 跳过并提示下载失败，不下载附件、不写剪贴板
    let mut huge = remote_profile.clone();
    huge.size = 2 * 1024 * 1024;
    server.direct_put_file(CURRENT_JSON, &serde_json::to_vec(&huge).unwrap());
    server.clear_requests();
    let written_before = lock_inner(&inner).written_images.len();
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(4),
        "图片超限提示",
        |s| {
            s.download_error
                .as_deref()
                .is_some_and(|e| e.contains("大小上限"))
        },
    );
    assert_eq!(snap.last_sync_ok, Some(false));
    assert!(
        server
            .requests()
            .iter()
            .all(|r| !r.path.contains("/blobs/")),
        "超限图片不应下载附件"
    );
    assert_eq!(
        lock_inner(&inner).written_images.len(),
        written_before,
        "超限图片不应写入本机剪贴板"
    );
    service.shutdown();
}

#[test]
fn connect_proactively_creates_clipboard_and_blobs_dirs_for_android_images() {
    // 复现用户局域网服务器行为：父目录不存在时 PUT 返回 403；
    // 客户端连上后主动 MKCOL 建好 clipboard 与 blobs，手机官方插件才能 PUT 图片附件。
    let server = MockDavServer::start(None);
    server.set_put_missing_dir_status(403);
    let cfg = base_cfg(&server, "xime");
    let (fake, _inner) = FakeClipboard::new();
    assert!(!server.dir_exists("/dav/xime/clipboard"));
    assert!(!server.dir_exists("/dav/xime/clipboard/blobs"));
    let service = WebdavService::new_with_backend(cfg, Box::new(fake));
    wait_snapshot(
        &service,
        Duration::from_secs(5),
        "连接成功并建目录",
        |s| s.phase == WebdavPhase::Connected,
    );
    wait_until(
        Duration::from_secs(4),
        "主动创建 clipboard/blobs 目录",
        || {
            server.dir_exists("/dav/xime/clipboard")
                && server.dir_exists("/dav/xime/clipboard/blobs")
        },
    );
    let methods: Vec<String> = server.requests().into_iter().map(|r| r.method).collect();
    assert!(
        methods.iter().filter(|m| m.as_str() == "MKCOL").count() >= 3,
        "应逐级 MKCOL 创建 xime/clipboard/blobs，实际请求：{methods:?}"
    );
    // 初始化只建一次：等几轮轮询后不应重复刷 MKCOL
    let mkcol_before = methods.iter().filter(|m| m.as_str() == "MKCOL").count();
    std::thread::sleep(Duration::from_millis(600));
    let mkcol_after = server
        .requests()
        .into_iter()
        .filter(|r| r.method == "MKCOL")
        .count();
    assert_eq!(
        mkcol_before, mkcol_after,
        "目录就绪后不应每轮轮询都发 MKCOL"
    );
    service.shutdown();
}

#[test]
fn pull_interval_setting_controls_poll_cadence() {
    let server = MockDavServer::start(None);
    let mut cfg = base_cfg(&server, "");
    cfg.pull_interval_seconds = 3;
    let (fake, _inner) = FakeClipboard::new();
    let service = WebdavService::new_with_backend(cfg, Box::new(fake));
    wait_snapshot(&service, Duration::from_secs(5), "首次连接", |s| {
        s.phase == WebdavPhase::Connected
    });
    wait_until(Duration::from_secs(4), "首次拉取完成", || {
        server.requests().iter().any(|r| r.method == "GET")
    });
    // 首次拉取后 next_poll 被设为 3 秒后
    server.clear_requests();
    std::thread::sleep(Duration::from_millis(700));
    let methods: Vec<String> = server.requests().into_iter().map(|r| r.method).collect();
    assert!(
        methods.iter().all(|m| m != "GET"),
        "配置 3 秒间隔时不应在 0.7 秒内又拉取：{methods:?}"
    );
    wait_until(
        Duration::from_millis(3500),
        "按 3 秒间隔进行下一次轮询",
        || server.requests().iter().any(|r| r.method == "GET"),
    );
    service.shutdown();
}

#[test]
fn manual_mode_only_syncs_when_sync_now_is_called() {
    let server = MockDavServer::start(None);
    let mut cfg = base_cfg(&server, "");
    cfg.auto_sync = false;
    let (fake, inner) = FakeClipboard::new();
    let service = WebdavService::new_with_backend(cfg, Box::new(fake));
    wait_snapshot(
        &service,
        Duration::from_secs(3),
        "手动模式状态",
        |s| s.phase == WebdavPhase::Manual,
    );
    assert!(
        lock_inner(&inner).watch_tx.is_none(),
        "手动模式不应启动剪贴板监听"
    );

    fake_copy_text(&inner, "本地内容", false);
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        server.requests().is_empty(),
        "手动模式下本地复制不应触发任何网络请求"
    );

    service.sync_now();
    wait_until(
        Duration::from_secs(5),
        "手动同步上传本地内容",
        || {
            server
                .file("/dav/clipboard/current.json")
                .is_some_and(|bytes| {
                    serde_json::from_slice::<serde_json::Value>(&bytes)
                        .ok()
                        .is_some_and(|v| v["text"] == "本地内容")
                })
        },
    );
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(3),
        "手动同步结果",
        |s| s.last_sync_ok == Some(true) && !s.manual_sync_busy,
    );
    assert_eq!(snap.phase, WebdavPhase::Manual);
    assert!(snap
        .last_sync_result
        .as_deref()
        .is_some_and(|t| t.contains("已上传本地文字")));

    // Android 上传新文字 → 手动同步只接收，不把刚接收的内容反推回远端
    let remote_text = "手机手动同步来的";
    let remote = WireProfile::text(remote_text, None);
    server.direct_put_file(
        "/dav/clipboard/current.json",
        &serde_json::to_vec(&remote).unwrap(),
    );
    server.clear_requests();
    service.sync_now();
    wait_until(
        Duration::from_secs(5),
        "手动同步接收远端文字",
        || {
            lock_inner(&inner)
                .written_texts
                .iter()
                .any(|t| t == remote_text)
        },
    );
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(3),
        "接收远端结果",
        |s| {
            s.last_sync_result
                .as_deref()
                .is_some_and(|t| t.contains("已接收远端文字"))
                && !s.manual_sync_busy
        },
    );
    assert_eq!(snap.phase, WebdavPhase::Manual);
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|r| r.method == "PUT")
            .count(),
        0,
        "拉取到远端内容后不应再推回去（否则形成循环）"
    );
    service.shutdown();
}

#[test]
fn disable_stops_watcher_and_misconfigured_or_auth_error_is_reported() {
    // 一：启用但没填服务器地址 → 配置不完整，不启动剪贴板监听
    let mut cfg = WebdavConfig::default();
    cfg.enabled = true;
    cfg.auto_sync = true;
    let (fake, inner) = FakeClipboard::new();
    let service = WebdavService::new_with_backend(cfg.clone(), Box::new(fake));
    let snap = wait_snapshot(&service, Duration::from_secs(3), "配置不完整", |s| {
        matches!(s.phase, WebdavPhase::Misconfigured(_))
    });
    assert!(snap.phase.headline().contains("未填写"), "{:?}", snap.phase);
    assert!(lock_inner(&inner).watch_tx.is_none());

    // 二：地址合法但密码错误 → 后台报告认证失败（且快照里绝不出现密码）
    let server = MockDavServer::start(Some(("alice", "correct-password")));
    cfg.server_url = server.url();
    cfg.username = "alice".into();
    cfg.password = "wrong-password-xyz".into();
    service.set_config(cfg.clone());
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(5),
        "认证失败状态",
        |s| matches!(s.phase, WebdavPhase::Error(ref r) if r.contains("认证失败")),
    );
    assert_eq!(snap.last_sync_ok, Some(false));
    assert!(snap.download_error.is_some());
    let dump = format!("{snap:?}");
    assert!(!dump.contains("wrong-password-xyz"), "快照不能泄露密码");
    assert!(!dump.contains("correct-password"), "快照不能泄露密码");

    // 三：关闭总开关 → 停止监听与后台网络任务
    cfg.enabled = false;
    service.set_config(cfg);
    let snap = wait_snapshot(&service, Duration::from_secs(3), "关闭状态", |s| {
        s.phase == WebdavPhase::Disabled && !s.enabled
    });
    assert!(!snap.connected);
    assert!(lock_inner(&inner).watch_tx.is_none());
    let requests_before = server.requests().len();
    fake_copy_text(&inner, "关闭后复制的内容", true);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        server.requests().len(),
        requests_before,
        "关闭后不能再发任何网络请求"
    );
    service.shutdown();
}

#[test]
fn shared_echo_suppresses_cross_channel_upload_and_remote_write_registers_echo() {
    let server = MockDavServer::start(None);
    let cfg = base_cfg(&server, "");
    let (fake, inner) = FakeClipboard::new();
    let service = WebdavService::new_with_backend(cfg, Box::new(fake));
    wait_snapshot(&service, Duration::from_secs(5), "首次连接", |s| {
        s.phase == WebdavPhase::Connected
    });

    // 模拟 P2P 刚把手机内容写回剪贴板：先登记共享回声，再发剪贴板通知
    let text = "P2P 从手机收到的内容";
    let hash = text_hash(text);
    crate::clipboard_sync::shared_echo::note_engine_write(&hash, 9001);
    fake_copy_text_at_seq(&inner, text, 9001, true);
    std::thread::sleep(Duration::from_millis(600));
    assert!(
        server.requests().iter().all(|r| r.method != "PUT"),
        "共享回声命中时 WebDAV 渠道不应再上传同一内容（避免两渠道重复/循环）"
    );
    service.shutdown();
}

#[test]
fn saving_same_endpoint_settings_keeps_etag_and_core_state() {
    let server = MockDavServer::start(None);
    let mut cfg = base_cfg(&server, "xime");
    let (fake, inner) = FakeClipboard::new();
    let text = "远端已有内容";
    let remote = WireProfile::text(text, None);
    server.direct_put_file(CURRENT_JSON, &serde_json::to_vec(&remote).unwrap());
    let service = WebdavService::new_with_backend(cfg.clone(), Box::new(fake));
    wait_until(
        Duration::from_secs(5),
        "首次拉取写入剪贴板",
        || lock_inner(&inner).written_texts.iter().any(|t| t == text),
    );
    let snap = wait_snapshot(&service, Duration::from_secs(3), "连接已建立", |s| {
        s.connected && s.phase == WebdavPhase::Connected
    });
    assert_eq!(snap.last_content, Some(ContentKind::Text));

    // 保存一份「只改开关、服务器/账号/目录没变」的同端点配置
    server.clear_requests();
    cfg.image_max_mb = 10;
    cfg.sync_image = false;
    service.set_config(cfg);
    wait_until(
        Duration::from_secs(4),
        "保存配置后继续自动轮询",
        || server.requests().iter().any(|r| r.method == "GET"),
    );
    let reqs = server.requests();
    let get = reqs.iter().find(|r| r.method == "GET").unwrap();
    assert!(
        get.header("if-none-match").is_some(),
        "同端点保存配置应保留 ETag 缓存，用条件请求（If-None-Match）而不是重新下载"
    );
    assert_eq!(get.path, CURRENT_JSON);
    // 远端内容未变化：即使偏好多轮轮询，也不能重复写回同一条内容
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        lock_inner(&inner)
            .written_texts
            .iter()
            .filter(|t| t.as_str() == text)
            .count(),
        1
    );
    assert!(
        service.snapshot().connected,
        "保留运行状态时连接状态不应闪回未连接"
    );
    service.shutdown();
}

#[test]
fn server_without_etag_still_works_without_reapplying_same_remote_entry() {
    let server = MockDavServer::start(None);
    server.set_etag_enabled(false);
    let cfg = base_cfg(&server, "xime");
    let (fake, inner) = FakeClipboard::new();
    let text = "不支持 ETag 的服务器内容";
    let remote = WireProfile::text(text, None);
    server.direct_put_file(CURRENT_JSON, &serde_json::to_vec(&remote).unwrap());
    let service = WebdavService::new_with_backend(cfg, Box::new(fake));

    wait_until(
        Duration::from_secs(5),
        "首次拉取写入剪贴板",
        || lock_inner(&inner).written_texts.iter().any(|t| t == text),
    );
    // 等几次轮询：服务器每次都回 200 相同内容，也不能反复写回剪贴板
    std::thread::sleep(Duration::from_millis(1200));
    let writes = lock_inner(&inner)
        .written_texts
        .iter()
        .filter(|t| t.as_str() == text)
        .count();
    assert_eq!(writes, 1, "无 ETag 服务器上同一条远端内容只能写回一次");
    let snap = service.snapshot();
    assert_eq!(snap.phase, WebdavPhase::Connected);
    assert!(snap.connected);

    // 客户端层：没有 ETag 时两次 pull 都返回 200 Profile（不会误拼 If-None-Match）
    let mut client = WebdavClient::new(&server.url(), "", "", "xime").unwrap();
    assert!(matches!(
        client.pull(5 * 1024 * 1024).unwrap(),
        PullOutcome::Profile { .. }
    ));
    assert!(client.cached_etag().is_none());
    assert!(matches!(
        client.pull(5 * 1024 * 1024).unwrap(),
        PullOutcome::Profile { .. }
    ));
    service.shutdown();
}

#[test]
fn push_retries_with_mkcol_when_server_returns_403_for_missing_parent() {
    // 实测部分 Go WebDAV 风格局域网服务器在父目录不存在时对 PUT
    // 返回 403 Forbidden（不是官方的 409/404），但允许 MKCOL 建目录。
    // 客户端必须把 403 也当作「可能缺目录」去建目录再重试，否则会被误报成无权限。
    let server = MockDavServer::start(None);
    server.set_put_missing_dir_status(403);
    let mut client = WebdavClient::new(&server.url(), "", "", "xime").unwrap();
    let profile = WireProfile::text("hi", None);
    client.push(&profile, None).unwrap();
    let reqs = server.requests();
    let methods: Vec<&str> = reqs.iter().map(|r| r.method.as_str()).collect();
    assert_eq!(methods, vec!["PUT", "MKCOL", "MKCOL", "PUT"]);
    assert_eq!(
        server.file(CURRENT_JSON).unwrap(),
        serde_json::to_vec(&profile).unwrap()
    );

    // 图片：blobs 目录同样缺失时，先 MKCOL 建齐 blobs 再重试 blob，最后写 JSON
    let server2 = MockDavServer::start(None);
    server2.set_put_missing_dir_status(403);
    let mut client2 = WebdavClient::new(&server2.url(), "", "", "xime").unwrap();
    let png = tiny_png([5, 6, 7]);
    let img_profile = WireProfile::image(&png, "png", Some(DEFAULT_SOURCE));
    let data_name = img_profile.data_name.clone().unwrap();
    client2.push(&img_profile, Some(&png)).unwrap();
    let reqs = server2.requests();
    let steps: Vec<String> = reqs
        .iter()
        .map(|r| format!("{} {}", r.method, r.path))
        .collect();
    assert_eq!(
        steps[0],
        format!("PUT {DAV_ROOT}/blobs/{data_name}"),
        "第一次 PUT blob 应因目录缺失得到 403"
    );
    assert_eq!(steps[1], "MKCOL /dav/xime");
    assert_eq!(steps[2], "MKCOL /dav/xime/clipboard");
    assert_eq!(steps[3], "MKCOL /dav/xime/clipboard/blobs");
    assert_eq!(
        steps[4],
        format!("PUT {DAV_ROOT}/blobs/{data_name}"),
        "建目录后应重试 blob"
    );
    assert_eq!(steps[5], format!("PUT {CURRENT_JSON}"));
    assert_eq!(
        server2
            .file(&format!("{DAV_ROOT}/blobs/{data_name}"))
            .unwrap(),
        png
    );
}

#[test]
fn push_reports_403_when_mkcol_is_also_forbidden() {
    // 真正的无权限（目录建不了、PUT 也被拒）：如实报 403，不能假装成功或死循环
    let server = MockDavServer::start(None);
    server.set_put_missing_dir_status(403);
    server.add_fail_rule("MKCOL", None, 403, 10);
    let mut client = WebdavClient::new(&server.url(), "", "", "xime").unwrap();
    let err = client
        .push(&WireProfile::text("hi", None), None)
        .unwrap_err();
    assert_eq!(err.kind, DavErrorKind::Auth);
    assert!(err.message.contains("403"), "{}", err.message);
    assert!(!server.file_exists(CURRENT_JSON));
    let reqs = server.requests();
    assert_eq!(
        reqs.iter().map(|r| r.method.as_str()).collect::<Vec<_>>(),
        vec!["PUT", "MKCOL"]
    );
}

#[test]
fn service_test_connection_updates_snapshot_and_never_leaks_password() {
    let server = MockDavServer::start(Some(("alice", "secret")));
    let mut cfg = WebdavConfig::default();
    cfg.server_url = server.url();
    cfg.username = "alice".into();
    cfg.password = "secret".into();
    // 服务保持默认关闭（不启动任何监听/同步），只测「测试连接」这条命令通道
    let service = WebdavService::new(WebdavConfig::default());
    assert_eq!(service.snapshot().phase, WebdavPhase::Disabled);

    service.test_connection(cfg.clone());
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(5),
        "测试连接成功结果",
        |s| s.test_result.is_some() && !s.testing,
    );
    let result = snap.test_result.clone().unwrap();
    assert!(result.ok, "{}", result.message);
    assert_eq!(result.kind, TestKind::Success);

    cfg.password = "wrong-pass-999".into();
    service.test_connection(cfg);
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(5),
        "测试连接认证失败结果",
        |s| !s.testing && s.test_result.as_ref().is_some_and(|r| !r.ok),
    );
    let result = snap.test_result.clone().unwrap();
    assert_eq!(result.kind, TestKind::AuthFailed);
    assert!(result.message.contains("认证失败"), "{}", result.message);
    assert!(
        !format!("{snap:?}").contains("wrong-pass-999"),
        "测试结果与快照中绝不能出现密码"
    );
    service.shutdown();
}

#[test]
fn cloud_backup_upload_and_download_roundtrip_without_touching_clipboard() {
    let server = MockDavServer::start(Some(("alice", "secret")));
    let url = server.url();
    // 与主人局域网 Go WebDAV 服务器一致：父目录缺失时 PUT 直接返回 403
    server.set_put_missing_dir_status(403);
    let mut client = WebdavClient::new(&url, "alice", "secret", "xime_backup").unwrap();
    let payload = br#"{"format":"bbvoxi-full-backup"}"#.to_vec();
    client.upload_backup(&payload).unwrap();

    // 备份写在独立的 bbvoxi/ 目录，不碰剪贴板文件
    assert_eq!(
        server.file("/dav/xime_backup/bbvoxi/backup.json").unwrap(),
        payload
    );
    assert!(!server.file_exists(CURRENT_JSON));
    assert!(!server.file_exists("/dav/xime_backup/clipboard/current.json"));
    let reqs = server.requests();
    let steps: Vec<String> = reqs
        .iter()
        .map(|r| format!("{} {}", r.method, r.path))
        .collect();
    assert_eq!(steps[0], "PUT /dav/xime_backup/bbvoxi/backup.json");
    assert!(
        steps.contains(&"MKCOL /dav/xime_backup/bbvoxi".to_string()),
        "403 后要自动 MKCOL 建目录：{steps:?}"
    );

    // 重新下载：字节完全一致
    let mut reader = WebdavClient::new(&url, "alice", "secret", "xime_backup").unwrap();
    assert_eq!(reader.download_backup().unwrap(), payload);

    // 远端还没有备份：明确提示先备份
    let mut empty = WebdavClient::new(&url, "alice", "secret", "nobody").unwrap();
    let err = empty.download_backup().unwrap_err();
    assert!(err.message.contains("还没有备份"), "{}", err.message);

    // 密码错误：认证失败
    let mut bad = WebdavClient::new(&url, "alice", "wrong", "xime_backup").unwrap();
    assert_eq!(bad.download_backup().unwrap_err().kind, DavErrorKind::Auth);
}

#[test]
fn service_cloud_backup_and_restore_update_snapshot_and_pending_preview() {
    let server = MockDavServer::start(Some(("alice", "secret")));
    let mut cfg = WebdavConfig::default();
    cfg.server_url = server.url();
    cfg.username = "alice".into();
    cfg.password = "secret".into();
    cfg.remote_path = "xime_backup".into();

    // 服务保持默认关闭：云端备份不依赖剪贴板同步开关
    let service = WebdavService::new(WebdavConfig::default());

    let mut sample = crate::config::Config::default();
    sample.qwen.api_key = "sk-backup".into();
    let history = vec![crate::history::Entry {
        at: "2026-12-24 12:00:00".into(),
        ms: 500,
        text: "你好".into(),
    }];
    let perf = serde_json::json!({
        "version": crate::perf::PERF_FILE_VERSION,
        "models": [],
    });
    let payload = crate::backup::build_full_backup(&sample, &history, perf).unwrap();

    service.backup_to_cloud(cfg.clone(), payload.clone());
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(5),
        "云端备份完成",
        |s| s.cloud_op.is_none() && s.cloud_result.is_some(),
    );
    let res = snap.cloud_result.clone().unwrap();
    assert!(res.ok, "{}", res.message);
    assert!(res.message.contains("已备份到云端"), "{}", res.message);
    assert_eq!(
        server.file("/dav/xime_backup/bbvoxi/backup.json").unwrap(),
        payload
    );
    assert!(
        !format!("{snap:?}").contains("secret"),
        "快照与结果里绝不能出现密码"
    );

    // 恢复下载：校验通过后放进 pending_restore，等界面确认
    service.download_cloud_backup(cfg.clone());
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(5),
        "云端备份下载完成",
        |s| s.cloud_op.is_none(),
    );
    assert!(
        snap.cloud_result.is_none(),
        "下载校验成功交给确认弹窗，不应标成失败：{:?}",
        snap.cloud_result
    );
    let preview = service
        .take_pending_restore()
        .expect("应取到待确认的云端备份");
    assert_eq!(preview.config.qwen.api_key, "sk-backup");
    assert_eq!(preview.history_count(), 1);
    assert!(service.take_pending_restore().is_none(), "取走一次后就清空");

    // 密码错误：失败原因写入快照，不产生待确认备份，也不泄露密码
    let mut bad = cfg.clone();
    bad.password = "wrong-password-xyz".into();
    service.download_cloud_backup(bad);
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(5),
        "云端读取失败结果",
        |s| s.cloud_op.is_none() && s.cloud_result.is_some(),
    );
    let res = snap.cloud_result.clone().unwrap();
    assert!(!res.ok);
    assert!(res.message.contains("认证失败"), "{}", res.message);
    assert!(!format!("{res:?}").contains("wrong-password-xyz"));
    assert!(service.take_pending_restore().is_none());

    // 远端文件不是合法备份：如实报错，不产生待确认备份
    server.direct_put_file("/dav/xime_backup/bbvoxi/backup.json", b"not a backup");
    service.download_cloud_backup(cfg.clone());
    let snap = wait_snapshot(
        &service,
        Duration::from_secs(5),
        "云端备份内容无效",
        |s| s.cloud_op.is_none() && s.cloud_result.is_some(),
    );
    let res = snap.cloud_result.clone().unwrap();
    assert!(!res.ok);
    assert!(res.message.contains("JSON"), "{}", res.message);
    assert!(service.take_pending_restore().is_none());

    // 待确认的预览可以由窗口收起时清掉
    server.direct_put_file("/dav/xime_backup/bbvoxi/backup.json", &payload);
    service.download_cloud_backup(cfg);
    wait_snapshot(
        &service,
        Duration::from_secs(5),
        "再次下载成功",
        |s| s.cloud_op.is_none(),
    );
    assert!(service.take_pending_restore().is_some());
    service.clear_pending_restore();
    assert!(service.take_pending_restore().is_none());
    service.shutdown();
}
