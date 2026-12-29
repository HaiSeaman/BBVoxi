//! 单个插件进程的运行时会话：拉起子进程、握手、请求/响应、超时/取消、配置代理、
//! 健康检查与关闭。
//!
//! 并发与空闲开销说明（极致轻量化的关键）：
//! - 每个运行中的插件只有 **1 个阻塞读线程**（读插件 stdout）：没数据时线程阻塞在
//!   内核管道读上，**零 CPU、零定时轮询**；
//! - 宿主发起的请求由调用方线程自己等响应（`recv_timeout`），超时也在调用方处理，
//!   没有任何"检查超时"的定时线程；
//! - 插件主动发起的配置读写请求由读线程直接应答（只使用该插件自己的配置存储）——
//!   必须持有 `own_config` 权限，否则一律拒绝；
//! - 停止/空闲退出由管理器统一调度（见 `manager.rs`），运行期不做任何轮询。

use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufReader, Write};
use std::path::PathBuf;
use std::process::{ChildStdin, ChildStdout};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::config::PluginConfigStore;
use super::manifest::PluginManifest;
use super::process::PluginProcess;
use super::protocol::{
    encode_line, parse_inbound, valid_request_id, CancelData, HelloData, HelloResponseData,
    Inbound, Request, Response, ResponseStatus, TextTransformOutput, CAP_TEXT_TRANSFORM, ERR_BUSY,
    ERR_CONFIG_INVALID, ERR_CONFIG_TOO_LARGE, ERR_PERMISSION_DENIED, ERR_PROTOCOL_ERROR,
    ERR_UNSUPPORTED_KIND, HANDSHAKE_TIMEOUT, HEALTH_TIMEOUT, KIND_CANCEL, KIND_CONFIG_GET,
    KIND_CONFIG_SET, KIND_EVENT, KIND_HEALTH, KIND_HELLO, KIND_SHUTDOWN, KIND_TASK,
    MAX_CONCURRENT_TASKS, MAX_MESSAGE_BYTES, MAX_TEXT_TASK_TIMEOUT, PERM_OWN_CONFIG,
    PERM_READ_INPUT_TEXT, PERM_RETURN_TEXT, PLUGIN_API_VERSION, SHUTDOWN_TIMEOUT,
};
#[cfg(test)]
use super::protocol::{CAP_ECHO, ERR_CANCELLED, ERR_TIMEOUT, ERR_UNAVAILABLE, TEXT_TASK_TIMEOUT};

/// 带取消检查的等待切片：每片最多阻塞这么久就检查一次取消标记（仅在有取消标记时）。
const CANCEL_POLL_SLICE: Duration = Duration::from_millis(20);

/// 一次调用失败的明确分类（对应协议里的 7 种响应状态中被宿主侧识别的部分）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskError {
    Failed { code: String, message: String },
    Cancelled,
    Timeout,
    Unavailable(String),
    ProtocolError(String),
    PermissionDenied(String),
}

impl TaskError {
    pub fn status(&self) -> ResponseStatus {
        match self {
            Self::Failed { .. } => ResponseStatus::Failed,
            Self::Cancelled => ResponseStatus::Cancelled,
            Self::Timeout => ResponseStatus::Timeout,
            Self::Unavailable(_) => ResponseStatus::Unavailable,
            Self::ProtocolError(_) => ResponseStatus::ProtocolError,
            Self::PermissionDenied(_) => ResponseStatus::PermissionDenied,
        }
    }

    #[cfg(test)]
    pub fn code(&self) -> String {
        match self {
            Self::Failed { code, .. } => code.clone(),
            Self::Cancelled => ERR_CANCELLED.into(),
            Self::Timeout => ERR_TIMEOUT.into(),
            Self::Unavailable(_) => ERR_UNAVAILABLE.into(),
            Self::ProtocolError(_) => ERR_PROTOCOL_ERROR.into(),
            Self::PermissionDenied(_) => ERR_PERMISSION_DENIED.into(),
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Failed { code, message } => {
                if message.is_empty() {
                    code.clone()
                } else {
                    message.clone()
                }
            }
            Self::Cancelled => "任务已取消".into(),
            Self::Timeout => "任务执行超时".into(),
            Self::Unavailable(m) | Self::ProtocolError(m) | Self::PermissionDenied(m) => m.clone(),
        }
    }
}

impl std::fmt::Display for TaskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message())
    }
}

/// 插件 stdout 写端与 stdin 写端共用：stdin 被关闭（take 走）后写入直接报错。
type StdinSlot = Arc<Mutex<Option<ChildStdin>>>;

struct Pending {
    reply: SyncSender<Result<Response, TaskError>>,
}

/// 共享给读线程与宿主调用方的运行状态。
struct Shared {
    stdin: StdinSlot,
    pending: Mutex<HashMap<String, Pending>>,
    alive: AtomicBool,
    last_error: Mutex<Option<String>>,
    caps: Mutex<Vec<String>>,
    manifest: PluginManifest,
    store: PluginConfigStore,
    /// 主动关闭中：读线程 EOF 时不再把"进程已退出"记成异常
    stopping: AtomicBool,
}

impl Shared {
    fn set_error(&self, msg: impl Into<String>) {
        let msg = msg.into();
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
        crate::log::log(format!("插件 {}：{msg}", self.manifest.id));
    }

    /// 把写端包成一行 JSON 发出去（自动带换行）。失败说明管道已断。
    fn write_line<T: serde::Serialize>(&self, value: &T) -> Result<(), String> {
        let bytes = encode_line(value)?;
        let mut guard = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
        let Some(stdin) = guard.as_mut() else {
            return Err("插件输入管道已关闭".into());
        };
        stdin
            .write_all(&bytes)
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("写入插件输入管道失败：{e}"))
    }

    fn remove_pending(&self, id: &str) -> Option<Pending> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
    }

    /// 所有在途请求统一按 `make_err` 收尾（进程退出/协议错误/停止时）。
    fn fail_all_pending(&self, make_err: impl Fn() -> TaskError) {
        let drained: Vec<Pending> = {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, p)| p).collect()
        };
        for p in drained {
            let _ = p.reply.send(Err(make_err()));
        }
    }
}

/// 一个正在运行的插件实例。克隆请使用 `Arc<RunningPlugin>`。
pub struct RunningPlugin {
    pub manifest: PluginManifest,
    shared: Arc<Shared>,
    process: Mutex<Option<PluginProcess>>,
    reader: Mutex<Option<std::thread::JoinHandle<()>>>,
    pid: u32,
    in_flight: AtomicU64,
    last_active: Mutex<Instant>,
    /// 已经停止（stop 调用过）：幂等保护
    stopped: AtomicBool,
}

// SAFETY: 结构体里唯一的非 Send/Sync 成员是 `PluginProcess`（持有 `Child` 与 Job 句柄），
// 它被 `Mutex` 包着串行访问，且 `RunningPlugin` 只通过 `Arc` 在管理器与调用线程间共享；
// 进程句柄与 Job 句柄本身是内核对象，跨线程使用是安全的。
unsafe impl Send for RunningPlugin {}
unsafe impl Sync for RunningPlugin {}

impl RunningPlugin {
    /// 启动插件：拉起子进程（独立 Job Object）→ 发送 hello 握手 → 就绪。
    ///
    /// 任何一步失败都会把子进程清干净再返回错误，不留半启动的进程。
    pub fn launch(
        manifest: PluginManifest,
        plugin_dir: PathBuf,
        store: PluginConfigStore,
        config: Value,
    ) -> Result<Arc<Self>, String> {
        let entry = manifest.entry_path(&plugin_dir);
        let mut process = PluginProcess::spawn(&entry, &plugin_dir)?;
        let pid = process.pid();
        let stdin = process
            .take_stdin()
            .ok_or_else(|| "无法获取插件标准输入管道".to_string())?;
        let stdout = process
            .take_stdout()
            .ok_or_else(|| "无法获取插件标准输出管道".to_string())?;

        let shared = Arc::new(Shared {
            stdin: Arc::new(Mutex::new(Some(stdin))),
            pending: Mutex::new(HashMap::new()),
            alive: AtomicBool::new(true),
            last_error: Mutex::new(None),
            caps: Mutex::new(Vec::new()),
            manifest: manifest.clone(),
            store,
            stopping: AtomicBool::new(false),
        });

        // 读线程：阻塞读 stdout，零轮询
        let reader = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name(format!("bbvoxi-plugin-rx-{}", manifest.id))
                .spawn(move || reader_loop(stdout, shared))
                .map_err(|e| {
                    process.terminate();
                    format!("创建插件读线程失败：{e}")
                })?
        };

        // 握手：宿主发 hello，同步等响应（最多 HANDSHAKE_TIMEOUT）
        let hello = HelloData {
            plugin_id: manifest.id.clone(),
            host_version: env!("CARGO_PKG_VERSION").to_string(),
            api_version: PLUGIN_API_VERSION,
            capabilities: manifest.capabilities.clone(),
            events: manifest.events.clone(),
            permissions: manifest.permissions.clone(),
            config,
        };
        let hello_data =
            serde_json::to_value(&hello).map_err(|e| format!("序列化握手数据失败：{e}"))?;
        let hello_req = Request::new(KIND_HELLO, hello_data, HANDSHAKE_TIMEOUT);

        let handshake: Result<(), String> = (|| {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(hello_req.id.clone(), Pending { reply: tx });
            if let Err(e) = shared.write_line(&hello_req) {
                shared.remove_pending(&hello_req.id);
                return Err(format!("发送握手请求失败：{e}"));
            }
            let reply = match rx.recv_timeout(HANDSHAKE_TIMEOUT) {
                Ok(Ok(resp)) => validate_hello(&manifest, &resp),
                Ok(Err(e)) => Err(format!("握手失败：{e}")),
                Err(_) => {
                    shared.remove_pending(&hello_req.id);
                    Err("插件握手超时（未在限定时间内响应）".into())
                }
            };
            match reply {
                Ok(caps) => {
                    *shared.caps.lock().unwrap_or_else(|e| e.into_inner()) = caps;
                    Ok(())
                }
                Err(e) => Err(e),
            }
        })();

        if let Err(e) = handshake {
            // 握手失败：标记停止、终止进程、等读线程退出（EOF），再返回错误
            shared.stopping.store(true, Ordering::Release);
            shared.alive.store(false, Ordering::Release);
            shared.set_error(e.clone());
            {
                let mut slot = shared.stdin.lock().unwrap_or_else(|e| e.into_inner());
                slot.take(); // 关掉 stdin → EOF
            }
            process.terminate();
            let _ = reader.join();
            return Err(e);
        }

        Ok(Arc::new(Self {
            manifest,
            shared,
            process: Mutex::new(Some(process)),
            reader: Mutex::new(Some(reader)),
            pid,
            in_flight: AtomicU64::new(0),
            last_active: Mutex::new(Instant::now()),
            stopped: AtomicBool::new(false),
        }))
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Acquire) && !self.stopped.load(Ordering::Acquire)
    }

    pub fn last_error(&self) -> Option<String> {
        self.shared
            .last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    #[cfg(test)]
    pub fn negotiated_capabilities(&self) -> Vec<String> {
        self.shared
            .caps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn in_flight(&self) -> u64 {
        self.in_flight.load(Ordering::Acquire)
    }

    pub fn idle_for(&self) -> Duration {
        self.last_active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
    }

    fn touch(&self) {
        *self.last_active.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    /// 发请求并等待响应。超时由调用线程自己判定（无后台定时器）。
    pub fn request(&self, req: Request, timeout: Duration) -> Result<Response, TaskError> {
        self.request_maybe_cancelable(req, timeout, None)
    }

    /// 同 [`Self::request`]，但额外支持由调用方通过取消标记中途放弃等待：
    /// 一旦 `cancel` 变为 true，立刻向插件补发 `cancel` 请求并返回 [`TaskError::Cancelled`]。
    ///
    /// 没有任何轮询线程或定时器：只在调用方自己的等待循环里用 `recv_timeout` 分片等待
    /// （每片 20ms），拿不到结果且标记已置位就立刻退出。
    pub fn request_cancelable(
        &self,
        req: Request,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Response, TaskError> {
        self.request_maybe_cancelable(req, timeout, Some(cancel))
    }

    fn request_maybe_cancelable(
        &self,
        req: Request,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<Response, TaskError> {
        if !self.is_alive() {
            return Err(TaskError::Unavailable(
                self.last_error()
                    .unwrap_or_else(|| "插件未在运行或已异常退出".into()),
            ));
        }
        // 已取消：不占用名额、不向插件发送任何内容
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(TaskError::Cancelled);
        }
        // 并发上限：CAS 占名额，占不到直接拒绝（不排队、不无限缓冲）
        let mut cur = self.in_flight.load(Ordering::Acquire);
        loop {
            if cur as usize >= MAX_CONCURRENT_TASKS {
                return Err(TaskError::Failed {
                    code: ERR_BUSY.into(),
                    message: format!("同一插件同时执行的任务已达上限（{MAX_CONCURRENT_TASKS}）"),
                });
            }
            match self.in_flight.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
        self.touch();
        let result = self.request_inner(&req, timeout, cancel);
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
        // 取消/超时：让插件停掉对应任务（尽力而为；不等它的响应）
        if let Err(TaskError::Cancelled | TaskError::Timeout) = &result {
            self.send_cancel(&req.id);
        }
        result
    }

    fn send_cancel(&self, target_id: &str) {
        let cancel = Request::new(
            KIND_CANCEL,
            serde_json::to_value(CancelData {
                target_id: target_id.to_string(),
            })
            .unwrap_or(Value::Null),
            Duration::from_secs(1),
        );
        let _ = self.shared.write_line(&cancel);
    }

    fn request_inner(
        &self,
        req: &Request,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<Response, TaskError> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.shared
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(req.id.clone(), Pending { reply: tx });
        if let Err(e) = self.shared.write_line(req) {
            self.shared.remove_pending(&req.id);
            return Err(TaskError::Unavailable(if self.is_alive() {
                e
            } else {
                "插件进程已退出或已关闭".into()
            }));
        }
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(flag) = cancel {
                if flag.load(Ordering::Acquire) {
                    self.shared.remove_pending(&req.id);
                    return Err(TaskError::Cancelled);
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.shared.remove_pending(&req.id);
                return Err(if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                    TaskError::Cancelled
                } else {
                    TaskError::Timeout
                });
            }
            let slice = match cancel {
                Some(_) => remaining.min(CANCEL_POLL_SLICE),
                None => remaining,
            };
            match rx.recv_timeout(slice) {
                Ok(result) => return result,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    self.shared.remove_pending(&req.id);
                    return Err(TaskError::Unavailable("插件响应通道已关闭".into()));
                }
            }
        }
    }

    /// 发送事件通知（不等待响应）。
    pub fn notify_event(&self, event: &str, payload: Value) {
        if !self.is_alive() {
            return;
        }
        self.touch();
        let req = Request::new(
            KIND_EVENT,
            serde_json::json!({"event": event, "payload": payload}),
            Duration::from_secs(1),
        );
        if let Err(e) = self.shared.write_line(&req) {
            crate::log::log(format!(
                "插件 {} 发送事件 {event} 失败：{e}",
                self.manifest.id
            ));
        }
    }

    /// 健康检查。
    pub fn health(&self) -> Result<(), TaskError> {
        let req = Request::new(KIND_HEALTH, Value::Null, HEALTH_TIMEOUT);
        self.request(req, HEALTH_TIMEOUT).map(|_| ())
    }

    pub fn has_capability(&self, cap: &str) -> bool {
        self.manifest.capabilities.iter().any(|c| c == cap)
    }

    /// 通用能力调用（校验声明能力与权限后发送 task 请求）。
    pub fn call_capability(
        &self,
        capability: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<Value, TaskError> {
        self.call_capability_maybe_cancelable(capability, payload, timeout, None)
    }

    fn call_capability_maybe_cancelable(
        &self,
        capability: &str,
        payload: Value,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, TaskError> {
        if !self.has_capability(capability) {
            return Err(TaskError::Failed {
                code: ERR_UNSUPPORTED_KIND.into(),
                message: format!("插件未声明能力：{capability}"),
            });
        }
        if capability == CAP_TEXT_TRANSFORM {
            self.check_text_permissions()?;
        }
        let data = serde_json::json!({"capability": capability, "payload": payload});
        let req = Request::new(KIND_TASK, data, timeout);
        let resp = match cancel {
            Some(flag) => self.request_cancelable(req, timeout, flag)?,
            None => self.request(req, timeout)?,
        };
        Ok(resp.data)
    }

    /// 简单回声能力（最小测试插件/框架自检用）。
    #[cfg(test)]
    pub fn echo(&self, payload: Value) -> Result<Value, TaskError> {
        self.call_capability(
            CAP_ECHO,
            payload,
            crate::plugins::protocol::DEFAULT_TASK_TIMEOUT,
        )
    }

    fn check_text_permissions(&self) -> Result<(), TaskError> {
        let has = |p: &str| self.manifest.permissions.iter().any(|x| x == p);
        if !has(PERM_READ_INPUT_TEXT) || !has(PERM_RETURN_TEXT) {
            return Err(TaskError::PermissionDenied(
                "插件未声明读取输入文本/返回文本权限".into(),
            ));
        }
        Ok(())
    }

    /// 文本处理：校验权限、输入长度与输出格式；超时 1.5 秒，失败由调用方决定是否保留原文。
    #[cfg(test)]
    pub fn transform_text(&self, text: &str, mode: &str) -> Result<String, TaskError> {
        self.transform_text_with_timeout(text, mode, TEXT_TASK_TIMEOUT)
    }

    /// 同 [`Self::transform_text`]，但由调用方指定超时（不超过宿主上限 15 秒）。
    pub fn transform_text_with_timeout(
        &self,
        text: &str,
        mode: &str,
        timeout: Duration,
    ) -> Result<String, TaskError> {
        self.transform_text_maybe_cancelable(text, mode, timeout, None)
    }

    /// 带取消标记的文本处理：取消标记一旦置位，等待立刻结束并向插件补发取消通知；
    /// 迟到的结果不会返回给调用方（不会出现过期译文覆盖/取消后仍输出）。
    pub fn transform_text_cancelable(
        &self,
        text: &str,
        mode: &str,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<String, TaskError> {
        self.transform_text_maybe_cancelable(text, mode, timeout, Some(cancel))
    }

    fn transform_text_maybe_cancelable(
        &self,
        text: &str,
        mode: &str,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<String, TaskError> {
        self.check_text_permissions()?;
        if !self.has_capability(CAP_TEXT_TRANSFORM) {
            return Err(TaskError::Failed {
                code: ERR_UNSUPPORTED_KIND.into(),
                message: "插件未声明 text_transform 能力".into(),
            });
        }
        if let Err(e) = super::protocol::validate_text_limit(text) {
            return Err(TaskError::Failed {
                code: ERR_PROTOCOL_ERROR.into(),
                message: e,
            });
        }
        // 旧插件未声明超时按默认 1.5 秒；任意调用方都不能把等待拖过宿主上限
        let timeout = timeout.min(MAX_TEXT_TASK_TIMEOUT);
        let payload = serde_json::json!({"text": text, "mode": mode});
        let data =
            self.call_capability_maybe_cancelable(CAP_TEXT_TRANSFORM, payload, timeout, cancel)?;
        let out: TextTransformOutput = serde_json::from_value(data)
            .map_err(|e| TaskError::ProtocolError(format!("插件返回的文本处理结果不合法：{e}")))?;
        if let Err(e) = super::protocol::validate_text_limit(&out.text) {
            return Err(TaskError::ProtocolError(format!(
                "插件返回的文本超过上限：{e}"
            )));
        }
        // 空串或纯空白不是合法处理结果：按失败返回，让调用方保留识别原文。
        if out.text.trim().is_empty() {
            return Err(TaskError::ProtocolError(
                "插件返回的文本为空（空串或纯空白），已按失败处理".into(),
            ));
        }
        Ok(out.text)
    }

    /// 停止插件：发关闭请求 → 关 stdin 触发 EOF → 等退出 → 超时强制终止 → 等读线程结束。
    /// 幂等：重复调用直接返回。
    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        self.shared.alive.store(false, Ordering::Release);
        self.shared.stopping.store(true, Ordering::Release);

        // 尽力发 shutdown（管道已断就忽略）
        if self
            .shared
            .stdin
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            let shutdown_req = Request::new(KIND_SHUTDOWN, Value::Null, SHUTDOWN_TIMEOUT);
            let _ = self.shared.write_line(&shutdown_req);
        }
        // 关 stdin 发 EOF：规范插件读到 EOF 会自行退出
        {
            let mut guard = self.shared.stdin.lock().unwrap_or_else(|e| e.into_inner());
            guard.take();
        }
        // 等进程退出（最多 SHUTDOWN_TIMEOUT），不行就强杀
        let mut proc_slot = self.process.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut process) = proc_slot.take() {
            if !process.wait_exit(SHUTDOWN_TIMEOUT) {
                self.shared.set_error("插件未在关闭时限内退出，已强制终止");
                process.terminate();
            }
            // process drop 时会再兜底 terminate（已退出时是空操作）
        }
        drop(proc_slot);

        // 还在等响应的调用方统一收尾
        self.shared.fail_all_pending(|| TaskError::Cancelled);
        // 等读线程结束（进程已退出 → stdout EOF；最多再等 1 秒兜底）
        let handle = self.reader.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(h) = handle {
            let deadline = Instant::now() + Duration::from_secs(1);
            while !h.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
    }
}

impl Drop for RunningPlugin {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 读线程：逐帧读插件 stdout，分发响应、应答插件主动请求；EOF/协议错误时收尾。
fn reader_loop(stdout: ChildStdout, shared: Arc<Shared>) {
    let mut reader = BufReader::with_capacity(8 * 1024, stdout);
    loop {
        let line = match super::transport::read_frame(&mut reader, MAX_MESSAGE_BYTES) {
            Ok(Some(line)) => line,
            Ok(None) => {
                on_reader_end(&shared, None);
                return;
            }
            Err(e) => {
                let reason = match e {
                    super::transport::FrameError::TooLarge => {
                        "插件发出的单条消息超过上限，已断开".to_string()
                    }
                    super::transport::FrameError::Io(err) => match err.kind() {
                        std::io::ErrorKind::UnexpectedEof => "插件在消息中途断开".to_string(),
                        _ => format!("读取插件输出失败：{err}"),
                    },
                };
                on_reader_end(&shared, Some(reason));
                return;
            }
        };
        // 空行忽略（协议允许）
        let text = match std::str::from_utf8(&line) {
            Ok(t) => t.trim(),
            Err(_) => {
                on_reader_end(&shared, Some("插件输出了非 UTF-8 数据".into()));
                return;
            }
        };
        if text.is_empty() {
            continue;
        }
        match parse_inbound(text) {
            Ok(Inbound::Response(resp)) => {
                if !valid_request_id(&resp.id) {
                    on_reader_end(&shared, Some("插件返回了非法任务 ID".into()));
                    return;
                }
                let Some(p) = shared.remove_pending(&resp.id) else {
                    // 未知任务 ID（超时后才到的迟到响应、shutdown 确认等）：静默忽略，
                    // 绝不影响其它在途任务（写日志会形成无意义的噪音）
                    continue;
                };
                let _ = p.reply.send(response_to_result(resp));
            }
            Ok(Inbound::Request(req)) => {
                let resp = answer_plugin_request(&shared, &req);
                if let Err(e) = shared.write_line(&resp) {
                    on_reader_end(&shared, Some(format!("写回插件请求响应失败：{e}")));
                    return;
                }
            }
            Err(e) => {
                on_reader_end(&shared, Some(format!("插件发出了无法解析的消息：{e}")));
                return;
            }
        }
    }
}

/// 读线程结束：标记不可用、把在途请求按原因收尾。
fn on_reader_end(shared: &Arc<Shared>, error: Option<String>) {
    shared.alive.store(false, Ordering::Release);
    let stopping = shared.stopping.load(Ordering::Acquire);
    if let Some(reason) = &error {
        shared.set_error(reason.clone());
        let msg = reason.clone();
        shared.fail_all_pending(move || TaskError::ProtocolError(msg.clone()));
    } else if stopping {
        shared.fail_all_pending(|| TaskError::Cancelled);
    } else {
        // 进程自己退出（崩溃/被外部结束/插件主动退出）
        shared.set_error("插件进程已退出");
        shared.fail_all_pending(|| TaskError::Unavailable("插件进程已退出".into()));
    }
    let _ = stopping;
}

fn response_to_result(resp: Response) -> Result<Response, TaskError> {
    match resp.status {
        ResponseStatus::Ok => Ok(resp),
        ResponseStatus::PermissionDenied => Err(TaskError::PermissionDenied(non_empty(
            &resp.error_message,
            "插件拒绝执行：权限不足",
        ))),
        ResponseStatus::Cancelled => Err(TaskError::Cancelled),
        ResponseStatus::Timeout => Err(TaskError::Timeout),
        ResponseStatus::Unavailable => Err(TaskError::Unavailable(non_empty(
            &resp.error_message,
            "插件不可用",
        ))),
        ResponseStatus::ProtocolError => Err(TaskError::ProtocolError(non_empty(
            &resp.error_message,
            "插件协议错误",
        ))),
        ResponseStatus::Failed => Err(TaskError::Failed {
            code: resp.error_code,
            message: resp.error_message,
        }),
    }
}

fn non_empty(message: &str, fallback: &str) -> String {
    if message.trim().is_empty() {
        fallback.to_string()
    } else {
        message.to_string()
    }
}

/// 插件主动发起的请求：只允许它读写自己的配置，且必须声明 `own_config` 权限；
/// 其他任何请求一律拒绝（插件不能通过协议让主程序替它做别的事）。
fn answer_plugin_request(shared: &Shared, req: &Request) -> Response {
    if !valid_request_id(&req.id) {
        return Response::error(
            "",
            ResponseStatus::ProtocolError,
            ERR_PROTOCOL_ERROR,
            "插件请求 ID 不合法",
        );
    }
    let has_own_config = shared
        .manifest
        .permissions
        .iter()
        .any(|p| p == PERM_OWN_CONFIG);
    match req.kind.as_str() {
        KIND_CONFIG_GET | KIND_CONFIG_SET => {
            if !has_own_config {
                return Response::error(
                    req.id.clone(),
                    ResponseStatus::PermissionDenied,
                    ERR_PERMISSION_DENIED,
                    "插件未声明 own_config 权限",
                );
            }
            if req.kind == KIND_CONFIG_GET {
                return Response::ok(req.id.clone(), shared.store.load());
            }
            let value = req.data.get("config").cloned().unwrap_or(Value::Null);
            if !value.is_object() {
                return Response::error(
                    req.id.clone(),
                    ResponseStatus::Failed,
                    ERR_CONFIG_INVALID,
                    "配置必须是 JSON 对象",
                );
            }
            match shared.store.save(&value) {
                Ok(()) => Response::ok(req.id.clone(), Value::Null),
                Err(e) => {
                    let code = if e.contains("过大") {
                        ERR_CONFIG_TOO_LARGE
                    } else {
                        ERR_CONFIG_INVALID
                    };
                    Response::error(req.id.clone(), ResponseStatus::Failed, code, e)
                }
            }
        }
        other => Response::error(
            req.id.clone(),
            ResponseStatus::PermissionDenied,
            ERR_PERMISSION_DENIED,
            format!("插件不能向主程序发起「{other}」请求"),
        ),
    }
}

fn validate_hello(manifest: &PluginManifest, resp: &Response) -> Result<Vec<String>, String> {
    if resp.status != ResponseStatus::Ok {
        return Err(format!(
            "插件拒绝握手（{}）：{}",
            resp.status.label(),
            non_empty(&resp.error_message, "无详细信息")
        ));
    }
    let data: HelloResponseData = serde_json::from_value(resp.data.clone())
        .map_err(|e| format!("插件握手响应格式不合法：{e}"))?;
    if data.api_version != PLUGIN_API_VERSION {
        return Err(format!(
            "插件握手声明的接口版本 {} 与主程序不兼容（主程序为 {PLUGIN_API_VERSION}）",
            data.api_version
        ));
    }
    for ev in &data.events {
        if !manifest.events.iter().any(|e| e == ev) {
            return Err(format!("插件握手宣称了清单未声明的事件「{ev}」"));
        }
    }
    for cap in &data.capabilities {
        if !manifest.capabilities.iter().any(|c| c == cap) {
            return Err(format!("插件握手宣称了清单未声明的能力「{cap}」"));
        }
    }
    Ok(data.capabilities)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::test_support::{install_example_plugin, test_plugin_dir};
    use serde_json::json;

    /// 准备一个已安装的最小测试插件，返回 (插件目录, 清单, 配置存储)。
    fn setup(name: &str) -> (std::path::PathBuf, PluginManifest, PluginConfigStore) {
        let root = test_plugin_dir(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let dir = install_example_plugin(&root, "demo-plugin");
        let manifest = super::super::manifest::load_manifest(&dir).expect("清单应合法");
        let store = PluginConfigStore::at("demo-plugin", root.join("data").join("config.json"));
        (dir, manifest, store)
    }

    fn launch(
        dir: &std::path::Path,
        manifest: &PluginManifest,
        store: &PluginConfigStore,
        cfg: Value,
    ) -> Arc<RunningPlugin> {
        RunningPlugin::launch(manifest.clone(), dir.to_path_buf(), store.clone(), cfg)
            .expect("测试插件应能启动并握手成功")
    }

    #[test]
    fn launch_handshake_health_echo_and_stop() {
        let (dir, manifest, store) = setup("basic");
        let rp = launch(&dir, &manifest, &store, Value::Null);
        assert!(rp.is_alive());
        assert!(rp.pid() > 0);
        // 协商出的能力来自 hello 响应
        assert_eq!(rp.negotiated_capabilities(), vec!["echo", "text_transform"]);
        rp.health().expect("health 应成功");
        let echoed = rp
            .echo(json!({"mode": "echo", "value": {"k": "你好"}}))
            .unwrap();
        assert_eq!(echoed["echo"]["k"], "你好");

        // 文本处理：upper / prefix / reverse
        assert_eq!(rp.transform_text("abc", "upper").unwrap(), "ABC");
        assert_eq!(rp.transform_text("你好", "prefix").unwrap(), "[插件] 你好");
        assert_eq!(rp.transform_text("abc", "reverse").unwrap(), "cba");
        assert!(rp.is_alive());

        // 停止后存活状态为 false，进程被回收，重复 stop 幂等
        let pid = rp.pid();
        rp.stop();
        rp.stop();
        assert!(!rp.is_alive());
        assert!(
            !crate::plugins::process::process_alive(pid),
            "停止后插件进程必须消失"
        );
        // 停止后的请求返回不可用，不 panic
        assert!(matches!(rp.health(), Err(TaskError::Unavailable(_))));
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn plugin_failure_crash_and_error_classification() {
        let (dir, manifest, store) = setup("faults");
        // 插件业务错误：Failed + 错误码
        let rp = launch(&dir, &manifest, &store, Value::Null);
        let err = rp.echo(json!({"mode": "error"})).unwrap_err();
        assert!(matches!(err, TaskError::Failed { .. }));
        assert_eq!(err.code(), "plugin_error");
        // 插件返回权限不足：PermissionDenied
        let err = rp.echo(json!({"mode": "permission_denied"})).unwrap_err();
        assert_eq!(err.status(), ResponseStatus::PermissionDenied);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());

        // 插件崩溃（进程直接退出）：在途请求返回 Unavailable，宿主不受影响
        let (dir, manifest, store) = setup("crash");
        let rp = launch(&dir, &manifest, &store, Value::Null);
        let err = rp.echo(json!({"mode": "crash"})).unwrap_err();
        assert_eq!(err.status(), ResponseStatus::Unavailable, "{err:?}");
        assert!(!rp.is_alive(), "崩溃后应标记为不可用");
        assert!(rp.last_error().is_some(), "应记录异常原因");
        // 之后的请求立即失败，不卡死
        assert!(rp.health().is_err());
        rp.stop();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn timeout_and_cancel_report_correct_status() {
        let (dir, manifest, store) = setup("timeout");
        let rp = launch(&dir, &manifest, &store, Value::Null);
        // 旧插件（未声明超时）的文本处理默认仍按 1.5 秒超时，并尽量通知插件取消
        let started = Instant::now();
        let err = rp.transform_text("hello", "hang").unwrap_err();
        assert_eq!(err.status(), ResponseStatus::Timeout, "{err:?}");
        assert!(started.elapsed() >= TEXT_TASK_TIMEOUT);
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "超时不应无限等待"
        );
        // 宿主的普通请求超时（显式传很短的超时）
        let req = Request::new(
            KIND_TASK,
            json!({"capability": "echo", "payload": {"mode": "wait_cancel"}}),
            Duration::from_millis(100),
        );
        let err = rp.request(req, Duration::from_millis(100)).unwrap_err();
        assert_eq!(err.status(), ResponseStatus::Timeout);
        // 超时后插件仍然健在（取消后可以继续服务）
        rp.health().expect("超时取消后插件仍应可用");
        assert_eq!(rp.transform_text("ok", "upper").unwrap(), "OK");
        // 主动取消：插件返回 cancelled 状态
        let req = Request::new(
            KIND_TASK,
            json!({"capability": "echo", "payload": {"mode": "wait_cancel"}}),
            Duration::from_secs(2),
        );
        let t2 = Instant::now();
        let err = rp.request(req, Duration::from_millis(150)).unwrap_err();
        assert_eq!(err.status(), ResponseStatus::Timeout);
        assert!(t2.elapsed() < Duration::from_secs(1));
        rp.stop();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn invalid_plugin_data_is_protocol_error_and_plugin_terminated() {
        let (dir, manifest, store) = setup("protocol");
        let rp = launch(&dir, &manifest, &store, Value::Null);
        let err = rp.echo(json!({"mode": "bad_json"})).unwrap_err();
        assert_eq!(err.status(), ResponseStatus::ProtocolError, "{err:?}");
        assert!(!rp.is_alive(), "发出非法 JSON 后应被断开");
        rp.stop();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());

        // 非法任务 ID
        let (dir, manifest, store) = setup("bad-id");
        let rp = launch(&dir, &manifest, &store, Value::Null);
        let err = rp.echo(json!({"mode": "bad_id"})).unwrap_err();
        assert_eq!(err.status(), ResponseStatus::ProtocolError, "{err:?}");
        assert!(!rp.is_alive());
        rp.stop();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());

        // 错误（未知）任务 ID：忽略该响应、当前请求超时，不把它当成别人的结果
        let (dir, manifest, store) = setup("wrong-id");
        let rp = launch(&dir, &manifest, &store, Value::Null);
        let req = Request::new(
            KIND_TASK,
            json!({"capability": "echo", "payload": {"mode": "wrong_id"}}),
            Duration::from_millis(120),
        );
        let err = rp.request(req, Duration::from_millis(120)).unwrap_err();
        assert_eq!(err.status(), ResponseStatus::Timeout);
        assert!(rp.is_alive(), "未知任务 ID 不应导致断开");
        rp.stop();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());

        // 超大响应
        let (dir, manifest, store) = setup("huge");
        let rp = launch(&dir, &manifest, &store, Value::Null);
        let err = rp.echo(json!({"mode": "huge"})).unwrap_err();
        assert_eq!(err.status(), ResponseStatus::ProtocolError, "{err:?}");
        assert!(!rp.is_alive());
        rp.stop();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn handshake_failures_are_reported_and_process_cleaned() {
        // 握手超时：插件不回应 hello
        let (dir, manifest, store) = setup("hello-hang");
        let started = Instant::now();
        let err = RunningPlugin::launch(
            manifest.clone(),
            dir.clone(),
            store.clone(),
            json!({"test_hang_hello": true}),
        )
        .err()
        .expect("握手超时必须失败");
        assert!(err.contains("握手超时"), "{err}");
        assert!(started.elapsed() >= HANDSHAKE_TIMEOUT);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "握手超时不应无限等待"
        );
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());

        // 接口版本不兼容
        let (dir, manifest, store) = setup("hello-api");
        let err =
            RunningPlugin::launch(manifest, dir.clone(), store, json!({"test_hello_api": 99}))
                .err()
                .unwrap();
        assert!(err.contains("不兼容"), "{err}");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());

        // 握手响应宣称清单未声明的能力
        let (dir, manifest, store) = setup("hello-cap");
        let err = RunningPlugin::launch(
            manifest,
            dir.clone(),
            store,
            json!({"test_extra_capability": "teleport"}),
        )
        .err()
        .unwrap();
        assert!(err.contains("未声明的能力"), "{err}");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn cancelable_request_stops_waiting_and_notifies_plugin() {
        let (dir, manifest, store) = setup("cancel-flag");
        let rp = launch(&dir, &manifest, &store, Value::Null);
        let cancel = Arc::new(AtomicBool::new(false));
        // 用一个 5 秒才会返回的慢任务模拟"正在进行中的远程调用"
        let req = Request::new(
            KIND_TASK,
            json!({"capability": "echo", "payload": {"mode": "slow", "ms": 5000, "value": 1}}),
            Duration::from_secs(5),
        );
        let started = Instant::now();
        let setter = {
            let cancel = Arc::clone(&cancel);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(80));
                cancel.store(true, Ordering::Release);
            })
        };
        let err = rp
            .request_cancelable(req, Duration::from_secs(5), &cancel)
            .unwrap_err();
        setter.join().unwrap();
        assert_eq!(err, TaskError::Cancelled);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "取消后必须立刻返回，不能等慢任务跑完：{:?}",
            started.elapsed()
        );
        // 在途计数归零，插件仍然可用（迟到的结果已被丢弃，不会污染后续调用）
        assert_eq!(rp.in_flight(), 0);
        rp.health().expect("取消后插件仍应健康");
        // 已经置位的取消标记：下一次调用立即取消，不占用名额也不再发给插件
        let req = Request::new(
            KIND_TASK,
            json!({"capability": "echo", "payload": {"mode": "echo"}}),
            Duration::from_secs(1),
        );
        assert_eq!(
            rp.request_cancelable(req, Duration::from_secs(1), &cancel)
                .unwrap_err(),
            TaskError::Cancelled
        );
        // 未取消的普通调用照常成功（前一个慢任务迟到的结果不会串到本次请求）
        assert_eq!(rp.transform_text("ok", "upper").unwrap(), "OK");
        rp.stop();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn text_transform_timeout_above_default_is_allowed_up_to_host_cap() {
        let (dir, manifest, store) = setup("slow-text");
        let rp = launch(&dir, &manifest, &store, Value::Null);
        // 声明的超时 > 1.5 秒：宿主不再截成 1.5 秒（这里让插件 1.7 秒后才返回文本）
        let out = rp
            .call_capability(
                CAP_TEXT_TRANSFORM,
                json!({"text": "hi", "mode": "slow", "ms": 1700}),
                Duration::from_millis(4000),
            )
            .unwrap();
        assert_eq!(out["text"], "SLOW:hi");
        // 显式传超过宿主上限的超时会被截到上限（15 秒），不会无限等待
        let started = Instant::now();
        let err = rp
            .transform_text_with_timeout("hello", "hang", Duration::from_secs(60))
            .unwrap_err();
        assert_eq!(err.status(), ResponseStatus::Timeout);
        assert!(
            started.elapsed() >= MAX_TEXT_TASK_TIMEOUT
                && started.elapsed() < MAX_TEXT_TASK_TIMEOUT + Duration::from_secs(3),
            "等待时间必须被宿主上限截断：{:?}",
            started.elapsed()
        );
        rp.stop();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn concurrent_calls_limit_and_parallel_slow_tasks() {
        let (dir, manifest, store) = setup("concurrency");
        let rp = launch(&dir, &manifest, &store, Value::Null);
        // 4 个慢任务并行占满并发上限
        let mut handles = Vec::new();
        for i in 0..MAX_CONCURRENT_TASKS {
            let rp = Arc::clone(&rp);
            handles.push(std::thread::spawn(move || {
                rp.echo(json!({"mode": "slow", "ms": 150, "value": i}))
            }));
        }
        // 等一会儿让前 4 个请求都进入在途表
        std::thread::sleep(Duration::from_millis(40));
        // 第 5 个立即被拒（不排队）
        let err = rp.echo(json!({"mode": "echo", "value": 99})).unwrap_err();
        assert!(
            matches!(&err, TaskError::Failed { code, .. } if code == ERR_BUSY),
            "{err:?}"
        );
        let mut ok = 0;
        for h in handles {
            h.join().unwrap().expect("前 4 个并发任务应全部成功");
            ok += 1;
        }
        assert_eq!(ok, MAX_CONCURRENT_TASKS);
        assert_eq!(rp.in_flight(), 0, "全部完成后在途计数必须归零");
        // 占满之后名额释放，后续请求恢复正常
        assert_eq!(
            rp.echo(json!({"mode": "echo", "value": "again"})).unwrap()["echo"],
            "again"
        );
        assert!(rp.idle_for() < Duration::from_secs(5));
        rp.stop();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn config_get_set_go_through_plugin_permissions() {
        let (dir, manifest, store) = setup("config");
        // 配置已落盘时，插件主动读配置拿到的是磁盘上的当前配置（由宿主代为读取）
        store.save(&json!({"init": 1})).unwrap();
        let rp = launch(&dir, &manifest, &store, store.load());
        let got = rp.echo(json!({"mode": "config_get"})).unwrap();
        assert_eq!(got, json!({"init": 1}));
        // 插件主动写配置：落盘到独立配置目录
        let set = rp
            .echo(json!({"mode": "config_set", "config": {"volume": 42, "name": "测试"}}))
            .unwrap();
        assert!(set.is_null());
        assert_eq!(store.load(), json!({"volume": 42, "name": "测试"}));
        // 写非法配置（非对象）被拒
        let err = rp
            .echo(json!({"mode": "config_set", "config": [1, 2, 3]}))
            .unwrap_err();
        assert_eq!(err.status(), ResponseStatus::Failed);
        // 插件向宿主发起不支持的请求：拒绝（权限不足）
        let err = rp.echo(json!({"mode": "host_request"})).unwrap_err();
        assert_eq!(err.status(), ResponseStatus::PermissionDenied, "{err:?}");
        rp.stop();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());

        // 清单里没有 own_config 权限：插件读配置被拒绝
        let root = test_plugin_dir("no-config-perm");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let dir = install_example_plugin(&root, "no-config");
        let mut m = super::super::manifest::load_manifest(&dir).unwrap();
        m.permissions.retain(|p| p != PERM_OWN_CONFIG);
        let store = PluginConfigStore::at("no-config", root.join("data").join("config.json"));
        let rp = launch(&dir, &m, &store, Value::Null);
        let err = rp.echo(json!({"mode": "config_get"})).unwrap_err();
        assert_eq!(err.status(), ResponseStatus::PermissionDenied, "{err:?}");
        rp.stop();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn events_are_notified_without_blocking_and_text_permissions_enforced() {
        let (dir, manifest, store) = setup("events");
        let rp = launch(&dir, &manifest, &store, Value::Null);
        rp.notify_event("asr_result", json!({"text": "测试"}));
        rp.notify_event("user_invoke", json!({}));
        std::thread::sleep(Duration::from_millis(80));
        let got = rp.echo(json!({"mode": "events"})).unwrap();
        let events: Vec<String> = serde_json::from_value(got["events"].clone()).unwrap();
        assert!(events.contains(&"asr_result".to_string()));
        assert!(events.contains(&"user_invoke".to_string()));
        rp.stop();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());

        // 清单缺 read_input_text 权限：文本处理直接拒绝（不发给插件）
        let root = test_plugin_dir("text-perm");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let dir = install_example_plugin(&root, "text-perm");
        let mut m = super::super::manifest::load_manifest(&dir).unwrap();
        m.permissions.retain(|p| p != PERM_RETURN_TEXT);
        let store = PluginConfigStore::at("text-perm", root.join("data").join("config.json"));
        let rp = launch(&dir, &m, &store, Value::Null);
        let err = rp.transform_text("hello", "upper").unwrap_err();
        assert_eq!(err.status(), ResponseStatus::PermissionDenied);
        rp.stop();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn text_transform_rejects_bad_output_and_oversized_input() {
        let (dir, manifest, store) = setup("text-bad");
        let rp = launch(&dir, &manifest, &store, Value::Null);
        // 空串与纯空白都算处理失败：调用方据此保留识别原文
        for mode in ["empty", "blank"] {
            let err = rp.transform_text("hi", mode).unwrap_err();
            assert_eq!(
                err.status(),
                ResponseStatus::ProtocolError,
                "mode={mode}"
            );
        }
        // 插件返回缺少 text 字段：协议错误，调用方应保留原文
        let err = rp.transform_text("hi", "bad_shape").unwrap_err();
        assert_eq!(err.status(), ResponseStatus::ProtocolError);
        // 插件返回失败状态：Failed
        let err = rp.transform_text("hi", "error").unwrap_err();
        assert_eq!(err.status(), ResponseStatus::Failed);
        // 输入超过上限：宿主直接拒绝，不发给插件
        let long = "哈".repeat(crate::plugins::protocol::MAX_TEXT_CHARS + 1);
        assert!(rp.transform_text(&long, "upper").is_err());
        // 正常路径仍然可用
        assert_eq!(
            rp.transform_text("still good", "upper").unwrap(),
            "STILL GOOD"
        );
        // 正常中文输出不能被误判为空
        assert_eq!(rp.transform_text("你好，世界", "upper").unwrap(), "你好，世界");
        rp.stop();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn task_error_maps_to_all_response_statuses() {
        assert_eq!(
            TaskError::Failed {
                code: "x".into(),
                message: "m".into()
            }
            .status(),
            ResponseStatus::Failed
        );
        assert_eq!(TaskError::Cancelled.status(), ResponseStatus::Cancelled);
        assert_eq!(TaskError::Timeout.status(), ResponseStatus::Timeout);
        assert_eq!(
            TaskError::Unavailable("u".into()).status(),
            ResponseStatus::Unavailable
        );
        assert_eq!(
            TaskError::ProtocolError("p".into()).status(),
            ResponseStatus::ProtocolError
        );
        assert_eq!(
            TaskError::PermissionDenied("d".into()).status(),
            ResponseStatus::PermissionDenied
        );
        assert_eq!(TaskError::Timeout.code(), ERR_TIMEOUT);
        assert_eq!(TaskError::Cancelled.code(), ERR_CANCELLED);
        assert_eq!(TaskError::Timeout.message(), "任务执行超时");
    }

    #[test]
    fn response_to_result_handles_every_status() {
        assert!(response_to_result(Response::ok("1", Value::Null)).is_ok());
        assert_eq!(
            response_to_result(Response::error("1", ResponseStatus::Cancelled, "", ""))
                .unwrap_err(),
            TaskError::Cancelled
        );
        assert_eq!(
            response_to_result(Response::error("1", ResponseStatus::Timeout, "", "")).unwrap_err(),
            TaskError::Timeout
        );
        assert_eq!(
            response_to_result(Response::error(
                "1",
                ResponseStatus::PermissionDenied,
                "",
                "no"
            ))
            .unwrap_err(),
            TaskError::PermissionDenied("no".into())
        );
        assert_eq!(
            response_to_result(Response::error("1", ResponseStatus::Unavailable, "", ""))
                .unwrap_err(),
            TaskError::Unavailable("插件不可用".into())
        );
        assert_eq!(
            response_to_result(Response::error(
                "1",
                ResponseStatus::ProtocolError,
                "",
                "bad"
            ))
            .unwrap_err(),
            TaskError::ProtocolError("bad".into())
        );
        assert_eq!(
            response_to_result(Response::error(
                "1",
                ResponseStatus::Failed,
                "plugin_error",
                "boom"
            ))
            .unwrap_err(),
            TaskError::Failed {
                code: "plugin_error".into(),
                message: "boom".into()
            }
        );
    }
}
