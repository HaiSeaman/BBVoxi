//! BBVoxi 最小插件模板（示例 / 开发模板，**不是生产插件**）。
//!
//! - 独立进程，通过标准输入/输出交换 **NDJSON**（一行一条 JSON）消息；
//! - 接口版本：`api_version = 1`；
//! - 宿主发来的每条请求都带 `id`，插件必须用**同一个 `id`** 回复响应；
//! - 插件可以主动向宿主发起 `config_get` / `config_set`（需要清单声明 `own_config` 权限）。
//!
//! 这个文件同时可以验证框架：`echo` 能力按 `mode` 模拟慢任务、卡死、崩溃、
//! 返回错误、返回非法数据等情况；正式开发新插件时删除这些测试分支即可。
//!
//! 运行方式：由 BBVoxi 启动（参数/工作目录都由宿主设置），不要手动双击运行。

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const API_VERSION: u32 = 1;
const NAME: &str = "最小测试插件";
const VERSION: &str = "1.0.0";
/// 单行读取上限（与宿主协议 MAX_MESSAGE_BYTES 对齐）
const MAX_LINE_BYTES: usize = 1024 * 1024;

enum Active {
    /// 延迟响应任务
    Slow {
        id: String,
        at: Instant,
        data: Value,
    },
    /// 等待宿主取消指令的任务
    WaitCancel { id: String },
    /// 永久不响应（模拟卡死）
    Hang,
}

fn main() {
    // 读线程：逐行读 stdin 转给主循环，主循环用 recv_timeout 处理定时与取消
    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = io::stdin();
        let mut lock = stdin.lock();
        let mut buf = String::new();
        loop {
            buf.clear();
            match lock.read_line(&mut buf) {
                Ok(0) => break, // EOF：宿主要求退出
                Ok(_) => {
                    if buf.len() > MAX_LINE_BYTES {
                        // 一行超过上限：不处理，直接退出让宿主按协议异常回收
                        break;
                    }
                    if line_tx.send(buf.clone()).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let stdout = io::stdout();
    let mut out = stdout.lock();
    let send = |out: &mut io::StdoutLock<'_>, value: &Value| -> bool {
        let Ok(line) = serde_json::to_string(value) else {
            return false;
        };
        out.write_all(line.as_bytes()).is_ok()
            && out.write_all(b"\n").is_ok()
            && out.flush().is_ok()
    };

    let mut active: Vec<Active> = Vec::new();
    // 插件主动请求（config_get/config_set）的 id → 原始任务 id
    let mut own_requests: HashMap<String, String> = HashMap::new();
    let mut own_seq: u64 = 1;
    let mut received_events: Vec<String> = Vec::new();
    let mut hello_capabilities: Vec<String> = vec![];
    // 握手时宿主给的配置快照：测试可用 `test_text_delay_ms` 模拟耗时型文本处理
    let mut text_delay_ms: u64 = 0;
    // 宿主文本处理调用固定传空 mode，这里允许测试用配置指定模板行为（empty/blank/bad_shape…）
    let mut text_mode_override = String::new();

    loop {
        match line_rx.recv_timeout(Duration::from_millis(20)) {
            Ok(line) => {
                let text = line.trim();
                if text.is_empty() {
                    continue;
                }
                let Ok(msg) = serde_json::from_str::<Value>(text) else {
                    // 宿主消息格式错误：忽略本次消息，不崩溃（宿主自身不会发出非法 JSON）
                    continue;
                };

                // 宿主对插件主动请求的响应（有 status、无 kind）
                if msg.get("status").is_some() && msg.get("kind").is_none() {
                    let id = msg.get("id").and_then(Value::as_str).unwrap_or("");
                    if let Some(task_id) = own_requests.remove(id) {
                        let data = msg.get("data").cloned().unwrap_or(Value::Null);
                        let status = msg
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("failed")
                            .to_string();
                        if status == "ok" {
                            let _ = send(
                                &mut out,
                                &json!({"id": task_id, "status": "ok", "data": data}),
                            );
                        } else {
                            // 透传宿主的拒绝状态（例如 permission_denied），方便调用方区分
                            let code = msg
                                .get("error_code")
                                .and_then(Value::as_str)
                                .unwrap_or("config_failed")
                                .to_string();
                            let message = msg
                                .get("error_message")
                                .and_then(Value::as_str)
                                .unwrap_or("配置请求被宿主拒绝")
                                .to_string();
                            let _ = send(
                                &mut out,
                                &json!({
                                    "id": task_id,
                                    "status": status,
                                    "error_code": code,
                                    "error_message": message
                                }),
                            );
                        }
                    }
                    continue;
                }

                let kind = msg.get("kind").and_then(Value::as_str).unwrap_or("");
                let id = msg
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                match kind {
                    "hello" => {
                        hello_capabilities = msg
                            .get("data")
                            .and_then(|d| d.get("capabilities"))
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        // 测试开关：由宿主在 hello 的 config 里传入（只给自动化测试用）
                        let test_cfg = msg.get("data").and_then(|d| d.get("config"));
                        text_delay_ms = test_cfg
                            .and_then(|c| c.get("test_text_delay_ms"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        text_mode_override = test_cfg
                            .and_then(|c| c.get("test_text_mode"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if test_cfg
                            .and_then(|c| c.get("test_hang_hello"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            // 故意不回应 hello：验证宿主握手超时
                            continue;
                        }
                        let api_version = test_cfg
                            .and_then(|c| c.get("test_hello_api"))
                            .and_then(Value::as_u64)
                            .map(|v| v as u32)
                            .unwrap_or(API_VERSION);
                        let mut resp_caps = hello_capabilities.clone();
                        if test_cfg
                            .and_then(|c| c.get("test_extra_capability"))
                            .and_then(Value::as_str)
                            .is_some()
                        {
                            resp_caps.push("teleport".into());
                        }
                        send(
                            &mut out,
                            &json!({
                                "id": id,
                                "status": "ok",
                                "data": {
                                    "api_version": api_version,
                                    "name": NAME,
                                    "version": VERSION,
                                    "capabilities": resp_caps,
                                    "events": []
                                }
                            }),
                        );
                    }
                    "health" => {
                        send(
                            &mut out,
                            &json!({"id": id, "status": "ok", "data": {"alive": true, "pid": std::process::id()}}),
                        );
                    }
                    "shutdown" => {
                        send(&mut out, &json!({"id": id, "status": "ok", "data": null}));
                        break;
                    }
                    "event" => {
                        if let Some(ev) = msg
                            .get("data")
                            .and_then(|d| d.get("event"))
                            .and_then(Value::as_str)
                        {
                            received_events.push(ev.to_string());
                        }
                        // 事件通知没有响应
                    }
                    "cancel" => {
                        let target = msg
                            .get("data")
                            .and_then(|d| d.get("target_id"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let mut i = 0;
                        while i < active.len() {
                            let matched = match &active[i] {
                                Active::WaitCancel { id } => *id == target,
                                Active::Slow { id, .. } => *id == target,
                                Active::Hang => false,
                            };
                            if matched {
                                if let Active::Hang = active[i] {
                                    i += 1;
                                    continue;
                                }
                                active.remove(i);
                                send(
                                    &mut out,
                                    &json!({"id": target, "status": "cancelled", "data": null}),
                                );
                            } else {
                                i += 1;
                            }
                        }
                    }
                    "task" => {
                        let capability = msg
                            .get("data")
                            .and_then(|d| d.get("capability"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let payload = msg
                            .get("data")
                            .and_then(|d| d.get("payload"))
                            .cloned()
                            .unwrap_or(Value::Null);
                        let mode = payload
                            .get("mode")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        match capability {
                            "echo" => handle_echo(
                                &mut out,
                                &send,
                                &mut active,
                                &mut own_requests,
                                &mut own_seq,
                                &received_events,
                                &id,
                                &mode,
                                &payload,
                            ),
                            "text_transform" => {
                                let effective_mode = if mode.is_empty() {
                                    text_mode_override.as_str()
                                } else {
                                    mode.as_str()
                                };
                                handle_text(
                                    &mut out,
                                    &send,
                                    &mut active,
                                    &id,
                                    effective_mode,
                                    &payload,
                                    text_delay_ms,
                                )
                            }
                            _ => {
                                send(
                                    &mut out,
                                    &json!({
                                        "id": id,
                                        "status": "failed",
                                        "error_code": "unsupported_capability",
                                        "error_message": format!("不支持的能力：{capability}")
                                    }),
                                );
                            }
                        }
                    }
                    _ => {
                        // 未知请求类型：返回权限不足/不支持，不崩溃
                        send(
                            &mut out,
                            &json!({
                                "id": id,
                                "status": "protocol_error",
                                "error_code": "unsupported_kind",
                                "error_message": format!("不支持的请求类型：{kind}")
                            }),
                        );
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        // 处理到点的延迟任务
        let now = Instant::now();
        let mut i = 0;
        while i < active.len() {
            if let Active::Slow { id, at, data } = &active[i] {
                if *at <= now {
                    let id = id.clone();
                    let data = data.clone();
                    active.remove(i);
                    send(&mut out, &json!({"id": id, "status": "ok", "data": data}));
                    continue;
                }
            }
            i += 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_echo(
    out: &mut io::StdoutLock<'_>,
    send: &impl Fn(&mut io::StdoutLock<'_>, &Value) -> bool,
    active: &mut Vec<Active>,
    own_requests: &mut HashMap<String, String>,
    own_seq: &mut u64,
    received_events: &[String],
    id: &str,
    mode: &str,
    payload: &Value,
) {
    match mode {
        "" | "echo" => {
            send(
                out,
                &json!({"id": id, "status": "ok", "data": {"echo": payload.get("value").cloned().unwrap_or(Value::Null)}}),
            );
        }
        "crash" => {
            // 模拟插件崩溃：直接退出进程，不回复任何响应
            std::process::exit(3);
        }
        "bad_json" => {
            // 模拟发出非法数据：宿主应判协议错误并终止本插件
            let _ = out.write_all(b"{this is not json\n");
            let _ = out.flush();
        }
        "bad_id" => {
            // 模拟返回非法任务 ID（带空格，违反 ID 规则）
            send(
                out,
                &json!({"id": "invalid id", "status": "ok", "data": null}),
            );
        }
        "wrong_id" => {
            // 模拟返回错误任务 ID（格式合法但不是本次请求）
            send(
                out,
                &json!({"id": "some-other-task", "status": "ok", "data": null}),
            );
        }
        "error" => {
            send(
                out,
                &json!({
                    "id": id,
                    "status": "failed",
                    "error_code": "plugin_error",
                    "error_message": "插件处理失败（测试）"
                }),
            );
        }
        "huge" => {
            // 返回超过协议上限的超大响应：宿主必须拒绝并断开本插件
            let big = "x".repeat(MAX_LINE_BYTES + 128);
            send(
                out,
                &json!({"id": id, "status": "ok", "data": {"big": big}}),
            );
        }
        "permission_denied" => {
            send(
                out,
                &json!({
                    "id": id,
                    "status": "permission_denied",
                    "error_code": "permission_denied",
                    "error_message": "拒绝执行（测试）"
                }),
            );
        }
        "slow" => {
            let ms = payload.get("ms").and_then(Value::as_u64).unwrap_or(500);
            active.push(Active::Slow {
                id: id.to_string(),
                at: Instant::now() + Duration::from_millis(ms),
                data: json!({"slow": true, "ms": ms}),
            });
        }
        "hang" => {
            active.push(Active::Hang);
        }
        "wait_cancel" => {
            active.push(Active::WaitCancel { id: id.to_string() });
        }
        "events" => {
            send(
                out,
                &json!({"id": id, "status": "ok", "data": {"events": received_events}}),
            );
        }
        "config_get" => {
            let req_id = next_own_id(own_seq);
            own_requests.insert(req_id.clone(), id.to_string());
            send(
                out,
                &json!({
                    "api_version": API_VERSION,
                    "id": req_id,
                    "kind": "config_get",
                    "data": null,
                    "timeout_ms": 1000
                }),
            );
        }
        "config_set" => {
            let req_id = next_own_id(own_seq);
            own_requests.insert(req_id.clone(), id.to_string());
            let config = payload.get("config").cloned().unwrap_or(Value::Null);
            send(
                out,
                &json!({
                    "api_version": API_VERSION,
                    "id": req_id,
                    "kind": "config_set",
                    "data": {"config": config},
                    "timeout_ms": 1000
                }),
            );
        }
        "host_request" => {
            // 模拟插件向宿主发起不支持的请求：宿主必须拒绝
            let req_id = next_own_id(own_seq);
            own_requests.insert(req_id.clone(), id.to_string());
            send(
                out,
                &json!({
                    "api_version": API_VERSION,
                    "id": req_id,
                    "kind": "task",
                    "data": {"capability": "echo", "payload": {}},
                    "timeout_ms": 1000
                }),
            );
        }
        other => {
            send(
                out,
                &json!({
                    "id": id,
                    "status": "failed",
                    "error_code": "unknown_mode",
                    "error_message": format!("未知的测试模式：{other}")
                }),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_text(
    out: &mut io::StdoutLock<'_>,
    send: &impl Fn(&mut io::StdoutLock<'_>, &Value) -> bool,
    active: &mut Vec<Active>,
    id: &str,
    mode: &str,
    payload: &Value,
    delay_ms: u64,
) {
    let text = payload.get("text").and_then(Value::as_str).unwrap_or("");
    match mode {
        "" if delay_ms > 0 => {
            // 配置里指定了延迟：模拟需要长时间等待的文本处理（在线翻译等）
            active.push(Active::Slow {
                id: id.to_string(),
                at: Instant::now() + Duration::from_millis(delay_ms),
                data: json!({"text": text.to_uppercase()}),
            });
        }
        "" | "upper" => {
            send(
                out,
                &json!({"id": id, "status": "ok", "data": {"text": text.to_uppercase()}}),
            );
        }
        "reverse" => {
            send(
                out,
                &json!({"id": id, "status": "ok", "data": {"text": text.chars().rev().collect::<String>()}}),
            );
        }
        "prefix" => {
            send(
                out,
                &json!({"id": id, "status": "ok", "data": {"text": format!("[插件] {text}")}}),
            );
        }
        "error" => {
            send(
                out,
                &json!({
                    "id": id,
                    "status": "failed",
                    "error_code": "text_failed",
                    "error_message": "文本处理失败（测试）"
                }),
            );
        }
        "empty" => {
            send(
                out,
                &json!({"id": id, "status": "ok", "data": {"text": ""}}),
            );
        }
        "blank" => {
            send(
                out,
                &json!({"id": id, "status": "ok", "data": {"text": " \t\n "}}),
            );
        }
        "bad_shape" => {
            // 返回非法结构（缺 text 字段）
            send(
                out,
                &json!({"id": id, "status": "ok", "data": {"wrong": true}}),
            );
        }
        "hang" => {
            active.push(Active::Hang);
        }
        "slow" => {
            let ms = payload.get("ms").and_then(Value::as_u64).unwrap_or(500);
            active.push(Active::Slow {
                id: id.to_string(),
                at: Instant::now() + Duration::from_millis(ms),
                data: json!({"text": format!("SLOW:{text}")}),
            });
        }
        other => {
            send(
                out,
                &json!({
                    "id": id,
                    "status": "failed",
                    "error_code": "unknown_mode",
                    "error_message": format!("未知的文本模式：{other}")
                }),
            );
        }
    }
}

fn next_own_id(seq: &mut u64) -> String {
    let id = format!("plugin-{}-{}", std::process::id(), *seq);
    *seq += 1;
    id
}
