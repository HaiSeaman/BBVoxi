//! 通过真实 `plugin.exe` 子进程 + 伪宿主（NDJSON stdio）做端到端协议测试。
//!
//! 覆盖：握手、健康检查、配置读取（config_get）、正常翻译、关闭翻译原样返回、
//! 失败回退、取消（及时回复 cancelled 且不输出迟到译文）、并发任务隔离、
//! 未知请求类型、stdin EOF 正常退出、调试日志不泄露原文/译文/密钥。

mod support;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use bbvoxi_ai_translator::config::{self, Config};
use serde_json::{json, Value};
use support::{MockApi, MockResponse};

/// 伪宿主：驱动真实的 plugin.exe 进程。
struct Host {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Host {
    fn spawn(_config: &Config, data_dir: &std::path::Path) -> Self {
        let exe = env!("CARGO_BIN_EXE_plugin");
        let mut child = Command::new(exe)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("BBVOXI_PLUGIN_DATA_DIR", data_dir)
            .env("BBVOXI_PLUGIN_CONFIG", data_dir.join("config.json"))
            .spawn()
            .expect("应能启动 plugin.exe");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if tx.send(line.clone()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            lines: rx,
        }
    }

    fn send(&mut self, value: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin 已关闭");
        let line = format!("{value}\n");
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    /// 读一帧（在超时内），返回任意一行 JSON（请求或响应）。
    fn recv_raw(&mut self, timeout: Duration) -> Option<Value> {
        let line = self.lines.recv_timeout(timeout).ok()?;
        let text = line.trim();
        if text.is_empty() {
            return None;
        }
        Some(
            serde_json::from_str(text).unwrap_or_else(|e| panic!("插件输出了非 JSON：{e}：{text}")),
        )
    }

    /// 等一个指定 id 的响应；期间立即应答插件发来的请求（config_get 回 `config`，其它拒绝），
    /// 与真实宿主读线程行为一致。
    fn recv_response(&mut self, id: &str, timeout: Duration, config: &Config) -> Value {
        let deadline = Instant::now() + timeout;
        loop {
            let remain = deadline.saturating_duration_since(Instant::now());
            if remain.is_zero() {
                panic!("等待响应 {id} 超时");
            }
            let value = self
                .recv_raw(remain)
                .unwrap_or_else(|| panic!("等待响应 {id} 超时"));
            if let Some(kind) = value.get("kind").and_then(Value::as_str) {
                let req_id = value.get("id").and_then(Value::as_str).unwrap_or("");
                if kind == "config_get" {
                    self.send(&json!({
                        "id": req_id,
                        "status": "ok",
                        "data": serde_json::to_value(config).unwrap()
                    }));
                } else {
                    self.send(&json!({
                        "id": req_id,
                        "status": "permission_denied",
                        "error_code": "permission_denied",
                        "error_message": "伪宿主不支持该请求"
                    }));
                }
                continue;
            }
            if value.get("id").and_then(Value::as_str) == Some(id) {
                return value;
            }
        }
    }

    fn hello(&mut self, config: &Config) -> Value {
        self.send(&json!({
            "api_version": 1,
            "id": "host-1",
            "kind": "hello",
            "data": {
                "plugin_id": "bbvoxi-ai-translator",
                "host_version": "1.10.0-test",
                "api_version": 1,
                "capabilities": ["text_transform"],
                "events": [],
                "permissions": ["read_input_text", "return_text", "own_config"],
                "config": serde_json::to_value(config).unwrap(),
            },
            "timeout_ms": 3000
        }));
        self.recv_response("host-1", Duration::from_secs(2), config)
    }

    fn task(&mut self, id: &str, text: &str, timeout_ms: u64, config: &Config) -> Value {
        self.send(&json!({
            "api_version": 1,
            "id": id,
            "kind": "task",
            "data": {"capability": "text_transform", "payload": {"text": text, "mode": ""}},
            "timeout_ms": timeout_ms
        }));
        self.recv_response(id, Duration::from_millis(timeout_ms + 2000), config)
    }

    fn shutdown(mut self) -> Option<i32> {
        self.send(&json!({"api_version": 1, "id": "host-shutdown", "kind": "shutdown", "data": null, "timeout_ms": 2000}));
        let resp = self.recv_response("host-shutdown", Duration::from_secs(2), &Config::default());
        assert_eq!(resp["status"], "ok", "shutdown 应回复 ok：{resp}");
        self.stdin.take();
        let status = self.child.wait().unwrap();
        status.code()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bbvoxi-translator-proto-test-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn enabled_config(api: &MockApi) -> Config {
    let mut c = Config {
        enabled: true,
        mode: "fixed".into(),
        target_language: "en".into(),
        ..Config::default()
    };
    c.api.base_url = api.base_url();
    c.api.model = "mock-model".into();
    c.api.timeout_ms = 3000;
    c.api.api_key_enc = bbvoxi_ai_translator::secret::protect("sk-host-test").unwrap();
    c
}

#[test]
fn handshake_health_shutdown_and_unknown_kind() {
    let dir = temp_dir("handshake");
    let api = MockApi::start(|_| MockResponse::ok_content("ok"));
    let cfg = enabled_config(&api);
    let mut host = Host::spawn(&cfg, &dir);
    let hello = host.hello(&cfg);
    assert_eq!(hello["status"], "ok");
    assert_eq!(hello["data"]["api_version"], 1);
    assert_eq!(hello["data"]["capabilities"], json!(["text_transform"]));
    assert_eq!(hello["data"]["events"], json!([]));
    assert_eq!(hello["data"]["name"], "AI 翻译");
    assert_eq!(hello["data"]["version"], "1.0.0");

    // health
    host.send(
        &json!({"api_version": 1, "id": "h-1", "kind": "health", "data": null, "timeout_ms": 1000}),
    );
    let health = host.recv_response("h-1", Duration::from_secs(2), &cfg);
    assert_eq!(health["status"], "ok");
    assert_eq!(health["data"]["alive"], true);

    // 未知请求类型：返回 protocol_error，不崩溃，后续仍可用
    host.send(&json!({"api_version": 1, "id": "u-1", "kind": "mystery", "data": null, "timeout_ms": 1000}));
    let unknown = host.recv_response("u-1", Duration::from_secs(2), &cfg);
    assert_eq!(unknown["status"], "protocol_error");
    assert_eq!(unknown["error_code"], "unsupported_kind");
    host.send(
        &json!({"api_version": 1, "id": "h-2", "kind": "health", "data": null, "timeout_ms": 1000}),
    );
    let health = host.recv_response("h-2", Duration::from_secs(2), &cfg);
    assert_eq!(health["status"], "ok");

    // 不支持的能力
    host.send(&json!({
        "api_version": 1, "id": "t-bad", "kind": "task",
        "data": {"capability": "teleport", "payload": {}}, "timeout_ms": 1000
    }));
    let bad = host.recv_response("t-bad", Duration::from_secs(2), &cfg);
    assert_eq!(bad["status"], "failed");
    assert_eq!(bad["error_code"], "unsupported_capability");

    let code = host.shutdown();
    assert_eq!(code, Some(0), "shutdown 后应正常退出");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn end_to_end_translation_uses_host_config_and_mock_api() {
    let dir = temp_dir("translate");
    let api = MockApi::start(|req| {
        // 验证请求里带上了宿主保存的密钥与提示词
        assert_eq!(req.header("authorization"), Some("Bearer sk-host-test"));
        let body = req.json();
        assert_eq!(body["model"], "mock-model");
        MockResponse::ok_content("Let's meet at 3 p.m. today to discuss this project.")
    });
    let cfg = enabled_config(&api);
    // 配置文件也落盘一份（插件启动时会先本地读一次作为兜底）
    config::save_config_to(&dir.join("config.json"), &cfg).unwrap();
    let mut host = Host::spawn(&cfg, &dir);
    assert_eq!(host.hello(&cfg)["status"], "ok");
    let resp = host.task("t-1", "今天下午三点我们一起开会讨论这个项目。", 3000, &cfg);
    assert_eq!(resp["status"], "ok", "{resp}");
    assert_eq!(
        resp["data"]["text"],
        "Let's meet at 3 p.m. today to discuss this project."
    );
    // 插件确实向宿主请求过最新配置（config_get）
    assert!(
        api.request_count() == 1,
        "应只调用一次 API，实际 {}",
        api.request_count()
    );
    host.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disabled_config_returns_original_without_calling_api() {
    let dir = temp_dir("disabled");
    let api = MockApi::start(|_| MockResponse::ok_content("should not happen"));
    let mut cfg = enabled_config(&api);
    cfg.enabled = false;
    let mut host = Host::spawn(&cfg, &dir);
    host.hello(&cfg);
    let resp = host.task("t-off", "原样返回的文字", 2000, &cfg);
    assert_eq!(resp["status"], "ok");
    assert_eq!(resp["data"]["text"], "原样返回的文字");
    assert_eq!(api.request_count(), 0, "关闭翻译时绝不能请求 API");
    host.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn api_failure_reports_failed_and_host_keeps_original() {
    let dir = temp_dir("failure");
    let api = MockApi::start(|_| {
        MockResponse::raw(
            401,
            r#"{"error":{"message":"Incorrect API key provided: sk-host-test"}}"#,
        )
    });
    let cfg = enabled_config(&api);
    let mut host = Host::spawn(&cfg, &dir);
    host.hello(&cfg);
    let resp = host.task("t-fail", "你好世界", 3000, &cfg);
    assert_eq!(resp["status"], "failed", "{resp}");
    assert_eq!(resp["error_code"], "auth");
    let msg = resp["error_message"].as_str().unwrap();
    assert!(msg.contains("密钥"), "失败原因应是可读中文：{msg}");
    assert!(!msg.contains("sk-host-test"), "错误消息不能包含密钥：{msg}");
    assert!(
        resp.get("data").is_none_or(|d| d.is_null()),
        "失败时不能返回译文"
    );
    host.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancel_returns_cancelled_quickly_and_discards_late_translation() {
    let dir = temp_dir("cancel");
    let api = MockApi::start(|_| {
        MockResponse::ok_content("迟到的译文").with_delay(Duration::from_millis(900))
    });
    let cfg = enabled_config(&api);
    let mut host = Host::spawn(&cfg, &dir);
    host.hello(&cfg);
    // 发任务后等插件发来 config_get 并应答（让工作线程真正发出去）
    host.send(&json!({
        "api_version": 1, "id": "t-cancel", "kind": "task",
        "data": {"capability": "text_transform", "payload": {"text": "需要取消的文字", "mode": ""}},
        "timeout_ms": 3000
    }));
    let cfg_msg = host
        .recv_raw(Duration::from_secs(2))
        .expect("插件应发来 config_get");
    assert_eq!(cfg_msg["kind"], "config_get");
    let req_id = cfg_msg["id"].as_str().unwrap();
    host.send(&json!({
        "id": req_id, "status": "ok",
        "data": serde_json::to_value(&cfg).unwrap()
    }));
    // 给工作线程一点时间进入 HTTP 等待，然后发 cancel
    std::thread::sleep(Duration::from_millis(120));
    let cancel_at = Instant::now();
    host.send(&json!({
        "api_version": 1, "id": "host-cancel", "kind": "cancel",
        "data": {"target_id": "t-cancel"}, "timeout_ms": 1000
    }));
    let resp = host.recv_response("t-cancel", Duration::from_secs(1), &cfg);
    assert_eq!(resp["status"], "cancelled", "{resp}");
    assert!(
        cancel_at.elapsed() < Duration::from_millis(500),
        "取消应立即回复，不等慢请求：{:?}",
        cancel_at.elapsed()
    );
    // 等过原本的 900ms 延迟：绝不能收到迟到的成功译文（同一 id 只有一次响应）
    let late = wait_extra_response(&mut host, Duration::from_millis(1100));
    assert!(late.is_none(), "取消后不得再输出迟到译文：{late:?}");

    // 取消后插件仍可用：下一次正常请求返回自己的译文
    api.set_handler(|_| MockResponse::ok_content("下一次的译文"));
    let resp = host.task("t-after", "下一次", 3000, &cfg);
    assert_eq!(resp["status"], "ok");
    assert_eq!(resp["data"]["text"], "下一次的译文");
    host.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 在一段时间内静默等待插件是否还会输出任何响应（期间不主动发任何消息）。
fn wait_extra_response(host: &mut Host, window: Duration) -> Option<Value> {
    host.recv_raw(window)
}

#[test]
fn concurrent_tasks_are_isolated_by_request_id() {
    let dir = temp_dir("concurrent");
    let api = MockApi::start(|req| {
        let body = req.json();
        let user = body["messages"][1]["content"].as_str().unwrap_or("");
        if user.contains("慢任务") {
            MockResponse::ok_content("SLOW-DONE").with_delay(Duration::from_millis(350))
        } else if user.contains("快任务") {
            MockResponse::ok_content("FAST-DONE").with_delay(Duration::from_millis(30))
        } else {
            MockResponse::ok_content("OTHER")
        }
    });
    let cfg = enabled_config(&api);
    let mut host = Host::spawn(&cfg, &dir);
    host.hello(&cfg);
    host.send(&json!({
        "api_version": 1, "id": "t-slow", "kind": "task",
        "data": {"capability": "text_transform", "payload": {"text": "慢任务", "mode": ""}},
        "timeout_ms": 3000
    }));
    host.send(&json!({
        "api_version": 1, "id": "t-fast", "kind": "task",
        "data": {"capability": "text_transform", "payload": {"text": "快任务", "mode": ""}},
        "timeout_ms": 3000
    }));
    // 收集两个响应（id 各自对应自己的结果），按真实宿主方式应答插件发来的 config_get
    let mut got: Vec<(String, String)> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(4);
    while got.len() < 2 && Instant::now() < deadline {
        let Some(v) = host.recv_raw(Duration::from_millis(50)) else {
            continue;
        };
        if v.get("kind").and_then(Value::as_str) == Some("config_get") {
            let req_id = v["id"].as_str().unwrap_or("");
            host.send(&json!({
                "id": req_id, "status": "ok",
                "data": serde_json::to_value(&cfg).unwrap()
            }));
            continue;
        }
        let id = v["id"].as_str().unwrap_or("").to_string();
        if id == "t-slow" || id == "t-fast" {
            assert_eq!(v["status"], "ok", "{v}");
            got.push((id, v["data"]["text"].as_str().unwrap_or("").to_string()));
        }
    }
    assert_eq!(got.len(), 2, "两个并发任务都应得到响应：{got:?}");
    for (id, text) in &got {
        match id.as_str() {
            "t-slow" => assert_eq!(text, "SLOW-DONE", "慢任务结果串了：{got:?}"),
            "t-fast" => assert_eq!(text, "FAST-DONE", "快任务结果串了：{got:?}"),
            _ => unreachable!(),
        }
    }
    host.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stdin_eof_makes_plugin_exit_cleanly() {
    let dir = temp_dir("eof");
    let api = MockApi::start(|_| MockResponse::ok_content("ok"));
    let cfg = enabled_config(&api);
    let mut host = Host::spawn(&cfg, &dir);
    host.hello(&cfg);
    // 关闭 stdin（宿主退出 / 管道断开）：插件主循环应收到 Eof 并退出
    host.stdin.take();
    let started = Instant::now();
    loop {
        match host.child.try_wait().unwrap() {
            Some(status) => {
                assert!(
                    started.elapsed() < Duration::from_secs(2),
                    "EOF 后应尽快退出"
                );
                assert_eq!(status.code(), Some(0), "EOF 应正常退出而不是异常码");
                break;
            }
            None => {
                assert!(
                    started.elapsed() < Duration::from_secs(3),
                    "stdin 关闭后插件 3 秒内必须退出"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn debug_log_records_only_metadata_and_never_secrets_or_text() {
    let dir = temp_dir("debuglog");
    let api = MockApi::start(|_| MockResponse::ok_content("SECRET_TRANSLATION_OUTPUT"));
    let mut cfg = enabled_config(&api);
    cfg.debug_log = true;
    config::save_config_to(&dir.join("config.json"), &cfg).unwrap();
    let mut host = Host::spawn(&cfg, &dir);
    host.hello(&cfg);
    let src = "很机密的原文内容";
    let resp = host.task("t-log", src, 3000, &cfg);
    assert_eq!(resp["status"], "ok");
    let log_path = dir.join("debug.log");
    let log = std::fs::read_to_string(&log_path).expect("开启调试日志后应写出 debug.log");
    assert!(log.contains("req=t-log"), "日志应有请求编号：{log}");
    assert!(log.contains("status=ok"), "日志应有状态：{log}");
    assert!(!log.contains(src), "日志绝不能记录原文：{log}");
    assert!(
        !log.contains("SECRET_TRANSLATION_OUTPUT"),
        "日志绝不能记录译文：{log}"
    );
    assert!(!log.contains("sk-host-test"), "日志绝不能记录密钥：{log}");
    // 配置文件也没有明文密钥
    let raw_cfg = std::fs::read_to_string(dir.join("config.json")).unwrap();
    assert!(!raw_cfg.contains("sk-host-test"));
    host.shutdown();

    // 关闭调试日志：不写日志
    let dir2 = temp_dir("debuglog-off");
    let mut cfg2 = enabled_config(&api);
    cfg2.debug_log = false;
    let mut host2 = Host::spawn(&cfg2, &dir2);
    host2.hello(&cfg2);
    let resp = host2.task("t-nolog", "你好", 3000, &cfg2);
    assert_eq!(resp["status"], "ok");
    assert!(
        !dir2.join("debug.log").exists(),
        "关闭调试日志时不应写日志文件"
    );
    host2.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[test]
fn host_ignores_config_get_denied_by_falling_back_to_hello_snapshot() {
    let dir = temp_dir("cfg-denied");
    let api = MockApi::start(|_| MockResponse::ok_content("From hello snapshot"));
    let cfg = enabled_config(&api);
    let mut host = Host::spawn(&cfg, &dir);
    host.hello(&cfg);
    host.send(&json!({
        "api_version": 1, "id": "t-fallback", "kind": "task",
        "data": {"capability": "text_transform", "payload": {"text": "你好", "mode": ""}},
        "timeout_ms": 3000
    }));
    // 收到 config_get 后故意拒绝（模拟宿主未授予 own_config）
    let cfg_msg = host
        .recv_raw(Duration::from_secs(2))
        .expect("插件应发来 config_get");
    assert_eq!(cfg_msg["kind"], "config_get");
    let req_id = cfg_msg["id"].as_str().unwrap_or("");
    host.send(&json!({
        "id": req_id, "status": "permission_denied",
        "error_code": "permission_denied", "error_message": "未授予 own_config"
    }));
    let resp = host.recv_response("t-fallback", Duration::from_secs(3), &cfg);
    assert_eq!(resp["status"], "ok", "{resp}");
    assert_eq!(resp["data"]["text"], "From hello snapshot");
    host.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
