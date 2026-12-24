//! BBVoxi 宿主 NDJSON 协议实现（`plugin.exe` 的运行时）。
//!
//! 线程模型（极致轻量，空闲零 CPU）：
//! - 1 个阻塞读线程：逐行读 stdin，收到行就投递给主循环；stdin EOF 时退出；
//! - 主循环：唯一写 stdout 的地方；处理 `hello`/`health`/`task`/`cancel`/`shutdown`，
//!   并接收宿主对插件配置请求的响应；空闲时阻塞在通道上，没有任何轮询或定时器；
//! - 翻译任务在短命工作线程里执行（HTTP 阻塞调用不占住主循环），完成结果经通道回传；
//! - 取消：主循环收到 `cancel` 立刻置位该任务的取消标记、回复 `cancelled` 并删除任务，
//!   工作线程迟到的结果因任务已不在表中而被丢弃（绝不会在取消后回成功译文）。
//!
//! 翻译失败/超时/取消一律不返回译文：向宿主回复失败（或由宿主超时兜底），宿主保留原文。

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::{self, Config};
use crate::translate;

pub const API_VERSION: u32 = crate::API_VERSION;
/// 单行读取上限（与宿主协议一致）。
pub const MAX_LINE_BYTES: usize = 1024 * 1024;
/// 同一时刻并发任务上限（与宿主一致）。
pub const MAX_CONCURRENT_TASKS: usize = 4;
/// 向宿主请求最新配置的等待上限：超时则退回握手时的配置快照，不阻塞任务。
const CONFIG_WAIT: Duration = Duration::from_millis(300);
/// 工作线程给宿主超时预留的余量：插件先于宿主超时返回失败，避免宿主白等。
const HOST_TIMEOUT_MARGIN_MS: u64 = 120;
/// 调试日志文件大小上限（超过即重建，不无限增长）。
const DEBUG_LOG_MAX_BYTES: u64 = 256 * 1024;

/// 工作线程回传给主循环的消息。
pub struct WorkerResult {
    pub task_id: String,
    pub outcome: translate::TranslateOutcome,
}

enum Event {
    Line(String),
    Worker(WorkerResult),
    /// 宿主关闭 stdin（或输入异常结束）：插件应尽快正常退出
    Eof,
}

struct PendingTask {
    text: String,
    config: Option<Config>,
    cancel: Arc<AtomicBool>,
    /// 等待宿主 config_get 响应的截止时间（仅配置未到位时使用）。
    config_deadline: Instant,
    /// 宿主请求里的 timeout_ms（用于限制实际翻译等待）。
    host_timeout_ms: u64,
    /// 是否已经启动工作线程（区分"等配置"与"翻译中"）。
    worker_started: bool,
}

/// 调试日志：只记录元数据，绝不写原文/译文/密钥。
struct DebugLog {
    path: PathBuf,
}

impl DebugLog {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn write(&self, enabled: bool, line: &str) {
        if !enabled {
            return;
        }
        // 超过上限直接重建，避免日志无限增长
        if let Ok(meta) = std::fs::metadata(&self.path) {
            if meta.len() > DEBUG_LOG_MAX_BYTES {
                let _ = std::fs::remove_file(&self.path);
            }
        }
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// 调试日志路径：`BBVOXI_PLUGIN_DATA_DIR` 或配置文件所在目录下的 `debug.log`。
fn debug_log_path() -> PathBuf {
    if let Ok(dir) = std::env::var("BBVOXI_PLUGIN_DATA_DIR") {
        let dir = dir.trim();
        if !dir.is_empty() {
            return PathBuf::from(dir).join("debug.log");
        }
    }
    if let Ok(p) = std::env::var("BBVOXI_PLUGIN_CONFIG") {
        if let Some(parent) = PathBuf::from(p.trim()).parent() {
            if !p.trim().is_empty() {
                return parent.join("debug.log");
            }
        }
    }
    config::default_config_path()
        .parent()
        .map(|p| p.join("debug.log"))
        .unwrap_or_else(|| PathBuf::from("debug.log"))
}

/// 插件运行时主入口（`plugin.exe` 调用）。整个进程生命周期都在这里，正常退出时返回。
pub fn run_plugin() -> i32 {
    let (tx, rx) = mpsc::channel::<Event>();
    // 读线程：阻塞读 stdin，逐行投递给主循环（零 CPU 空转）
    let line_tx = tx.clone();
    let reader = std::thread::Builder::new()
        .name("bbvoxi-ai-translator-stdin".into())
        .spawn(move || {
            let stdin = std::io::stdin();
            let mut lock = stdin.lock();
            let mut buf = String::new();
            loop {
                buf.clear();
                match lock.read_line(&mut buf) {
                    Ok(0) => break, // EOF：宿主关闭了管道
                    Ok(_) => {
                        if buf.len() > MAX_LINE_BYTES {
                            // 超长行：不处理，结束读线程（主循环收到 Eof 后退出）
                            break;
                        }
                        if line_tx.send(Event::Line(buf.clone())).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            // 无论 EOF、管道断开还是超长行，都通知主循环结束（主循环不能靠 channel 断开判断，
            // 因为主循环自己还持有一个发送端用于回传工作线程结果）
            let _ = line_tx.send(Event::Eof);
        });
    if reader.is_err() {
        return 1;
    }

    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let send = |out: &mut std::io::StdoutLock<'_>, value: &Value| -> bool {
        let Ok(line) = serde_json::to_string(value) else {
            return false;
        };
        out.write_all(line.as_bytes()).is_ok()
            && out.write_all(b"\n").is_ok()
            && out.flush().is_ok()
    };

    let debug_log = DebugLog::new(debug_log_path());
    // 握手前的兜底配置：只在宿主 hello 没带配置时使用（永远不从磁盘直接读取用户配置，
    // 插件只通过宿主协议 config_get/hello 拿到配置，严格遵守 own_config 由宿主代理的约定）
    let mut hello_config = Config::default();
    let mut tasks: HashMap<String, PendingTask> = HashMap::new();
    // 插件主动发起的配置请求 id → 任务 id
    let mut own_requests: HashMap<String, String> = HashMap::new();
    let mut own_seq: u64 = 1;

    loop {
        // 有任务在等配置响应时用短超时唤醒检查截止时间；否则阻塞等待（空闲零 CPU）
        let next_deadline = tasks
            .values()
            .filter(|t| !t.worker_started)
            .map(|t| t.config_deadline)
            .min();
        let event = match next_deadline {
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                match rx.recv_timeout(wait.max(Duration::from_millis(1))) {
                    Ok(ev) => Some(ev),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match rx.recv() {
                Ok(ev) => Some(ev),
                Err(_) => break,
            },
        };

        match event {
            Some(Event::Eof) => {
                // 宿主关闭了输入管道：取消所有在途任务并正常退出
                cancel_all(&mut tasks, &mut own_requests);
                break;
            }
            Some(Event::Worker(res)) => {
                handle_worker_result(&mut out, &send, &mut tasks, &debug_log, res);
            }
            Some(Event::Line(line)) => {
                let text = line.trim();
                if text.is_empty() {
                    continue;
                }
                let Ok(msg) = serde_json::from_str::<Value>(text) else {
                    // 宿主不会发非法 JSON；忽略本行不崩溃
                    continue;
                };
                // 宿主对插件配置请求的响应（有 status、无 kind）
                if msg.get("status").is_some() && msg.get("kind").is_none() {
                    handle_host_response(
                        &msg,
                        &mut tasks,
                        &mut own_requests,
                        &mut out,
                        &send,
                        &tx,
                        &hello_config,
                    );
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
                        let data = msg.get("data");
                        if let Some(cfg) = data.and_then(|d| d.get("config")) {
                            if cfg.is_object() {
                                if let Ok(mut parsed) =
                                    serde_json::from_value::<Config>(cfg.clone())
                                {
                                    parsed.normalize();
                                    hello_config = parsed;
                                }
                            }
                        }
                        send(
                            &mut out,
                            &json!({
                                "id": id,
                                "status": "ok",
                                "data": {
                                    "api_version": API_VERSION,
                                    "name": crate::PLUGIN_NAME,
                                    "version": crate::PLUGIN_VERSION,
                                    "capabilities": crate::CAPABILITIES,
                                    "events": crate::EVENTS,
                                }
                            }),
                        );
                    }
                    "health" => {
                        send(
                            &mut out,
                            &json!({
                                "id": id,
                                "status": "ok",
                                "data": {"alive": true, "pid": std::process::id()}
                            }),
                        );
                    }
                    "shutdown" => {
                        // 取消所有在途任务（工作线程随进程退出一起结束）
                        cancel_all(&mut tasks, &mut own_requests);
                        send(&mut out, &json!({"id": id, "status": "ok", "data": null}));
                        break;
                    }
                    "cancel" => {
                        let target = msg
                            .get("data")
                            .and_then(|d| d.get("target_id"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        handle_cancel(&target, &mut tasks, &mut own_requests, &mut out, &send);
                    }
                    "task" => {
                        handle_task(
                            &mut out,
                            &send,
                            &mut tasks,
                            &mut own_requests,
                            &mut own_seq,
                            &msg,
                            &id,
                        );
                    }
                    "event" => {
                        // 未订阅任何事件（清单 events 为空），忽略即可、无需响应
                    }
                    _ => {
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
            None => {}
        }

        // 等配置超时的任务：退回握手时的配置快照并启动翻译
        let expired: Vec<String> = tasks
            .iter()
            .filter(|(_, t)| !t.worker_started && Instant::now() >= t.config_deadline)
            .map(|(id, _)| id.clone())
            .collect();
        for task_id in expired {
            start_worker(&mut out, &send, &mut tasks, &tx, &task_id, &hello_config);
        }
    }
    drop(out);
    0
}

/// 宿主对插件配置请求的响应：把配置交给对应任务并启动翻译。
fn handle_host_response(
    msg: &Value,
    tasks: &mut HashMap<String, PendingTask>,
    own_requests: &mut HashMap<String, String>,
    out: &mut std::io::StdoutLock<'_>,
    send: &impl Fn(&mut std::io::StdoutLock<'_>, &Value) -> bool,
    tx: &mpsc::Sender<Event>,
    hello_config: &Config,
) {
    let req_id = msg.get("id").and_then(Value::as_str).unwrap_or("");
    let Some(task_id) = own_requests.remove(req_id) else {
        return;
    };
    let Some(task) = tasks.get_mut(&task_id) else {
        return;
    };
    if task.worker_started {
        return;
    }
    let status = msg
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("failed");
    if status == "ok" {
        if let Some(data) = msg.get("data").filter(|d| d.is_object()) {
            if let Ok(mut cfg) = serde_json::from_value::<Config>(data.clone()) {
                cfg.normalize();
                task.config = Some(cfg);
            }
        }
    }
    // 配置已到位；宿主拒绝/失败/格式不对时退回握手快照（握手配置来自宿主，同样可信）
    let cfg = task.config.clone().unwrap_or_else(|| hello_config.clone());
    // 记录任务最终采用的配置（调试日志是否开启以它为准）
    if let Some(t) = tasks.get_mut(&task_id) {
        t.config = Some(cfg.clone());
    }
    let id = task_id.clone();
    start_worker_with_config(out, send, tasks, tx, &id, &cfg);
}

fn handle_task(
    out: &mut std::io::StdoutLock<'_>,
    send: &impl Fn(&mut std::io::StdoutLock<'_>, &Value) -> bool,
    tasks: &mut HashMap<String, PendingTask>,
    own_requests: &mut HashMap<String, String>,
    own_seq: &mut u64,
    msg: &Value,
    id: &str,
) {
    let capability = msg
        .get("data")
        .and_then(|d| d.get("capability"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if capability != "text_transform" {
        send(
            out,
            &json!({
                "id": id,
                "status": "failed",
                "error_code": "unsupported_capability",
                "error_message": format!("不支持的能力：{capability}")
            }),
        );
        return;
    }
    let payload = msg
        .get("data")
        .and_then(|d| d.get("payload"))
        .cloned()
        .unwrap_or(Value::Null);
    let text = payload
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let host_timeout_ms = msg
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(1500)
        .max(200);
    if tasks.len() >= MAX_CONCURRENT_TASKS {
        send(
            out,
            &json!({
                "id": id,
                "status": "failed",
                "error_code": "too_many_tasks",
                "error_message": "同时进行的翻译任务过多，已保留原文"
            }),
        );
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    // 先登记任务并请求最新配置（设置窗口可能刚改过配置）
    let req_id = {
        let s = *own_seq;
        *own_seq += 1;
        format!("cfg-{}-{s}", std::process::id())
    };
    let wait =
        CONFIG_WAIT.min(Duration::from_millis(host_timeout_ms / 3).max(Duration::from_millis(80)));
    tasks.insert(
        id.to_string(),
        PendingTask {
            text,
            config: None,
            cancel: Arc::clone(&cancel),
            config_deadline: Instant::now() + wait,
            host_timeout_ms,
            worker_started: false,
        },
    );
    own_requests.insert(req_id.clone(), id.to_string());
    let sent = send(
        out,
        &json!({
            "api_version": API_VERSION,
            "id": req_id,
            "kind": "config_get",
            "data": null,
            "timeout_ms": 800
        }),
    );
    if !sent {
        own_requests.remove(&req_id);
        tasks.remove(id);
    }
    // 宿主没有回应时：上面的配置等待超时会用 hello_config 启动翻译（见主循环）
}

fn handle_cancel(
    target: &str,
    tasks: &mut HashMap<String, PendingTask>,
    own_requests: &mut HashMap<String, String>,
    out: &mut std::io::StdoutLock<'_>,
    send: &impl Fn(&mut std::io::StdoutLock<'_>, &Value) -> bool,
) {
    if let Some(task) = tasks.remove(target) {
        task.cancel.store(true, Ordering::Release);
        // 同时撤掉它的配置请求登记（之后宿主再回 config_get 响应也不会去碰已取消的任务）
        own_requests.retain(|_, task_id| task_id != target);
        // 立刻回复取消；工作线程若已在途中，迟到结果因任务已移除而被丢弃
        send(
            out,
            &json!({
                "id": target,
                "status": "cancelled",
                "error_code": "cancelled",
                "error_message": "已取消"
            }),
        );
    } else {
        // 未知/已结束的任务：忽略（宿主可能已经超时移除）
    }
}

/// 用配置启动工作线程（若有）。配置为空时退回 `fallback`。
fn start_worker(
    out: &mut std::io::StdoutLock<'_>,
    send: &impl Fn(&mut std::io::StdoutLock<'_>, &Value) -> bool,
    tasks: &mut HashMap<String, PendingTask>,
    tx: &mpsc::Sender<Event>,
    task_id: &str,
    fallback: &Config,
) {
    let Some(task) = tasks.get(task_id) else {
        return;
    };
    if task.worker_started {
        return;
    }
    let cfg = task.config.clone().unwrap_or_else(|| fallback.clone());
    if let Some(t) = tasks.get_mut(task_id) {
        t.config = Some(cfg.clone());
    }
    start_worker_with_config(out, send, tasks, tx, task_id, &cfg);
}

fn start_worker_with_config(
    out: &mut std::io::StdoutLock<'_>,
    send: &impl Fn(&mut std::io::StdoutLock<'_>, &Value) -> bool,
    tasks: &mut HashMap<String, PendingTask>,
    tx: &mpsc::Sender<Event>,
    task_id: &str,
    cfg: &Config,
) {
    let Some(task) = tasks.get_mut(task_id) else {
        return;
    };
    task.worker_started = true;
    let text = task.text.clone();
    let cancel = Arc::clone(&task.cancel);
    let host_timeout_ms = task.host_timeout_ms;
    let config = cfg.clone();
    // 关闭翻译：不发网络请求，原样返回识别文本（宿主交付不变）
    if !config.enabled || text.trim().is_empty() {
        tasks.remove(task_id);
        send(
            out,
            &json!({"id": task_id, "status": "ok", "data": {"text": text}}),
        );
        return;
    }
    let tx = tx.clone();
    let id = task_id.to_string();
    let spawned = std::thread::Builder::new()
        .name("bbvoxi-ai-translator-task".into())
        .spawn(move || {
            // 远程请求上限：用户配置的超时与宿主剩余时限取较小值，并预留给宿主超时余量
            let host_budget = Duration::from_millis(
                host_timeout_ms
                    .saturating_sub(HOST_TIMEOUT_MARGIN_MS)
                    .max(500),
            );
            let outcome =
                translate::translate_with_cancel(&config, &text, Some(&cancel), Some(host_budget));
            let _ = tx.send(Event::Worker(WorkerResult {
                task_id: id,
                outcome,
            }));
        });
    if spawned.is_err() {
        tasks.remove(task_id);
        send(
            out,
            &json!({
                "id": task_id,
                "status": "failed",
                "error_code": "spawn_failed",
                "error_message": "无法启动翻译线程，已保留原文"
            }),
        );
    }
}

fn handle_worker_result(
    out: &mut std::io::StdoutLock<'_>,
    send: &impl Fn(&mut std::io::StdoutLock<'_>, &Value) -> bool,
    tasks: &mut HashMap<String, PendingTask>,
    debug_log: &DebugLog,
    res: WorkerResult,
) {
    // 任务已被取消/移除：丢弃迟到结果，绝不发送成功响应
    let Some(task) = tasks.remove(&res.task_id) else {
        return;
    };
    let outcome = res.outcome;
    let debug_on = task_config_debug_enabled(&task);
    if task.cancel.load(Ordering::Acquire)
        || matches!(outcome.error, Some(crate::api::ApiError::Cancelled))
    {
        // 取消：宿主侧已按取消处理，这里只补一个 cancelled 状态（不会再发译文）
        debug_log.write(
            debug_on,
            &format!(
                "req={} total_ms={} api_ms={} status=cancelled",
                res.task_id,
                outcome.total_elapsed.as_millis(),
                outcome.api_elapsed.as_millis()
            ),
        );
        send(
            out,
            &json!({
                "id": res.task_id,
                "status": "cancelled",
                "error_code": "cancelled",
                "error_message": "已取消"
            }),
        );
        return;
    }
    if outcome.translated {
        debug_log.write(
            debug_on,
            &format!(
                "req={} total_ms={} api_ms={} status=ok",
                res.task_id,
                outcome.total_elapsed.as_millis(),
                outcome.api_elapsed.as_millis()
            ),
        );
        send(
            out,
            &json!({
                "id": res.task_id,
                "status": "ok",
                "data": {"text": outcome.text}
            }),
        );
        return;
    }
    // 未翻译：无错误 = 关闭翻译/已是目标语言，原样返回；有错误 = 保留原文并回报失败
    if let Some(err) = &outcome.error {
        debug_log.write(
            debug_on,
            &format!(
                "req={} total_ms={} api_ms={} status=failed error={}",
                res.task_id,
                outcome.total_elapsed.as_millis(),
                outcome.api_elapsed.as_millis(),
                err.code()
            ),
        );
        send(
            out,
            &json!({
                "id": res.task_id,
                "status": "failed",
                "error_code": err.code(),
                "error_message": err.user_message()
            }),
        );
    } else {
        send(
            out,
            &json!({
                "id": res.task_id,
                "status": "ok",
                "data": {"text": outcome.text}
            }),
        );
    }
}

fn task_config_debug_enabled(task: &PendingTask) -> bool {
    task.config.as_ref().is_some_and(|c| c.debug_log)
}

/// 取消/关闭时清理：置位全部在途任务的取消标记并清空登记表。
fn cancel_all(
    tasks: &mut HashMap<String, PendingTask>,
    own_requests: &mut HashMap<String, String>,
) {
    for (_, t) in tasks.drain() {
        t.cancel.store(true, Ordering::Release);
    }
    own_requests.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_constants_match_manifest_expectations() {
        assert_eq!(API_VERSION, 1);
        assert_eq!(crate::CAPABILITIES, ["text_transform"]);
        assert!(crate::EVENTS.is_empty(), "不订阅事件，最小权限");
        assert_eq!(crate::PERMISSIONS.len(), 3);
        assert_eq!(MAX_CONCURRENT_TASKS, 4);
        assert!(CONFIG_WAIT <= Duration::from_millis(500));
    }
}
