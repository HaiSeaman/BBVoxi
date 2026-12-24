// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! WebDAV 剪贴板同步后台线程与 UI 控制器（独立于 P2P 同步）。
//!
//! 所有权划分（与 P2P 的 `ClipboardSync` 同样刻意保持简单）：
//! - 协调线程独占 `WebdavClient`（含 ETag 缓存）、剪贴板监听接收端、回声状态与待重试队列；
//! - UI 只发命令（`WebdavService` 的方法）并读 `WebdavSnapshot` 快照；
//! - WebDAV 总开关关闭时线程阻塞在命令通道上（零 CPU）；开启自动同步后以 200ms 节拍
//!   检查剪贴板通知、待重试上传与定时拉取（拉取间隔可配置为 1~600 秒，默认 30 秒，
//!   与 Xime 插件 `pull_interval_seconds` 一致，带 If-None-Match 省流量）；
//! - 网络失败按指数退避自动重试（503 限流从 60 秒起、最长 10 分钟），断网恢复后自动续上；
//! - 「剪贴板读写」通过 [`ClipboardBackend`] 抽象：生产用真实 Windows 剪贴板，
//!   自动化测试用内存假剪贴板，绝不碰开发机的真实剪贴板。

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;

use crate::backup::FullBackupPreview;
use crate::config::WebdavConfig;

use super::client::{DavErrorKind, PullOutcome, TestKind, WebdavClient};
use super::image_clipboard::{self, ClipboardImageRead};
use super::protocol::{self, RemoteItem, WireProfile, DEFAULT_SOURCE};
use super::state::{
    CloudOp, ContentKind, WebdavCloudResult, WebdavPhase, WebdavSnapshot, WebdavTestResult,
};
use super::sync_logic::{
    LocalClip, LocalDecision, RemoteCandidate, RemoteDecision, SyncCore, SyncOptions,
};
use super::watcher::{self, WatcherHandle};

/// 协调线程检查定时任务的节拍（剪贴板通知/待重试上传/定时拉取都按它轮询）。
const TICK: Duration = Duration::from_millis(200);
/// 待补传内容最多保留这么久（与 Android Xime 的 PENDING_TTL 一致）：太旧的补发会盖掉新内容。
const PENDING_TTL: Duration = Duration::from_secs(10 * 60);
/// 本地缓存 ETag 刷新失败时的最小延后（有 pending 上传时暂缓拉取）
const PENDING_DEFER: Duration = Duration::from_secs(2);

/// 失败重试的退避基数/上限：生产环境 5 秒起、最长 60 秒；
/// 限流/认证失败从 60 秒起、最长 10 分钟。测试环境缩短以便快速验证退避与恢复。
#[cfg(not(test))]
const RETRY_BASE: Duration = Duration::from_secs(5);
#[cfg(test)]
const RETRY_BASE: Duration = Duration::from_millis(120);
#[cfg(not(test))]
const RETRY_MAX: Duration = Duration::from_secs(60);
#[cfg(test)]
const RETRY_MAX: Duration = Duration::from_millis(600);
#[cfg(not(test))]
const RATE_LIMIT_BASE: Duration = Duration::from_secs(60);
#[cfg(test)]
const RATE_LIMIT_BASE: Duration = Duration::from_millis(300);
#[cfg(not(test))]
const RATE_LIMIT_MAX: Duration = Duration::from_secs(600);
#[cfg(test)]
const RATE_LIMIT_MAX: Duration = Duration::from_millis(1500);

/// 从系统剪贴板读到的内容（只给同步引擎用）。
pub(crate) enum ClipboardRead {
    Text(String),
    /// 图片原始字节与扩展名：位图来源已无损转成 PNG；复制单个图片文件时保留原格式
    Image {
        bytes: Vec<u8>,
        ext: String,
    },
    /// 有图片格式但超限/不支持，附带给用户看的原因
    Rejected(String),
    /// 没有可同步的内容（或文本同步关闭且剪贴板只有文本）
    Empty,
}

/// 剪贴板读写抽象：生产实现是真实 Windows 剪贴板，测试实现是内存假剪贴板。
pub(crate) trait ClipboardBackend: Send {
    /// 启动剪贴板变化监听，返回剪贴板序号通知通道
    fn start_watch(&mut self) -> Result<Receiver<u32>, String>;
    /// 停止剪贴板变化监听并释放线程/窗口
    fn stop_watch(&mut self);
    /// 读取当前剪贴板内容（按设置里的类型开关过滤）
    fn read_current(
        &mut self,
        text_enabled: bool,
        image_enabled: bool,
        max_image_bytes: u64,
    ) -> ClipboardRead;
    /// 当前剪贴板纯文本（与远端文本比较用；读不到返回 None）
    fn current_text(&mut self) -> Option<String>;
    /// 当前剪贴板图片字节（位图或复制的单个图片文件；无图/超限/不支持返回 None）
    fn current_image_bytes(&mut self, max_image_bytes: u64) -> Option<Vec<u8>>;
    /// 写入纯文本并返回写入后的剪贴板序号
    fn write_text(&mut self, text: &str) -> Result<u32, String>;
    /// 写入图片（PNG/JPEG/GIF/WebP/BMP 字节）并返回写入后的剪贴板序号
    fn write_image(&mut self, bytes: &[u8]) -> Result<u32, String>;
}

/// 真实 Windows 剪贴板实现。
#[derive(Default)]
struct SystemClipboard {
    watcher: Option<WatcherHandle>,
}

impl ClipboardBackend for SystemClipboard {
    fn start_watch(&mut self) -> Result<Receiver<u32>, String> {
        self.stop_watch();
        let (tx, rx) = mpsc::channel::<u32>();
        let handle = watcher::spawn(tx)?;
        self.watcher = Some(handle);
        Ok(rx)
    }

    fn stop_watch(&mut self) {
        if let Some(handle) = self.watcher.take() {
            handle.stop();
        }
    }

    fn read_current(
        &mut self,
        text_enabled: bool,
        image_enabled: bool,
        max_image_bytes: u64,
    ) -> ClipboardRead {
        // 图片优先：与 Android 端「ClipData 声明图片 MIME 优先当图片」一致。
        // 剪贴板里同时有图片和文本（例如网页图片附 alt 文本）时按图片处理。
        if image_enabled {
            match image_clipboard::read_image_from_clipboard(max_image_bytes) {
                ClipboardImageRead::Image { bytes, ext } => {
                    return ClipboardRead::Image {
                        bytes,
                        ext: ext.to_string(),
                    };
                }
                ClipboardImageRead::Rejected(reason) => return ClipboardRead::Rejected(reason),
                ClipboardImageRead::Absent => {
                    // 位图格式不存在时兼容「资源管理器里复制的单个图片文件」（CF_HDROP）
                    if let Some(outcome) =
                        image_clipboard::read_image_file_from_clipboard(max_image_bytes)
                    {
                        match outcome {
                            ClipboardImageRead::Image { bytes, ext } => {
                                return ClipboardRead::Image {
                                    bytes,
                                    ext: ext.to_string(),
                                };
                            }
                            ClipboardImageRead::Rejected(reason) => {
                                return ClipboardRead::Rejected(reason);
                            }
                            ClipboardImageRead::Absent => {}
                        }
                    }
                }
            }
        }
        if text_enabled {
            if let Some(text) = crate::clipboard::read_text() {
                if !text.is_empty() {
                    return ClipboardRead::Text(text);
                }
            }
        }
        ClipboardRead::Empty
    }

    fn current_text(&mut self) -> Option<String> {
        crate::clipboard::read_text().filter(|t| !t.is_empty())
    }

    fn current_image_bytes(&mut self, max_image_bytes: u64) -> Option<Vec<u8>> {
        if let ClipboardImageRead::Image { bytes, .. } =
            image_clipboard::read_image_from_clipboard(max_image_bytes)
        {
            return Some(bytes);
        }
        match image_clipboard::read_image_file_from_clipboard(max_image_bytes) {
            Some(ClipboardImageRead::Image { bytes, .. }) => Some(bytes),
            _ => None,
        }
    }

    fn write_text(&mut self, text: &str) -> Result<u32, String> {
        crate::clipboard::write_text(text).map_err(|e| format!("{e:#}"))?;
        Ok(unsafe { GetClipboardSequenceNumber() })
    }

    fn write_image(&mut self, bytes: &[u8]) -> Result<u32, String> {
        image_clipboard::write_image_to_clipboard(bytes)?;
        Ok(unsafe { GetClipboardSequenceNumber() })
    }
}

impl Drop for SystemClipboard {
    fn drop(&mut self) {
        self.stop_watch();
    }
}

/// 后台协调线程命令。
enum WebdavCmd {
    /// 保存配置后调用：按新配置启动 / 重启 / 停止后台同步
    SetConfig(WebdavConfig),
    /// 「立即同步」：拉取远端一次并把当前剪贴板推上去
    SyncNow,
    Shutdown {
        ack: mpsc::SyncSender<()>,
    },
}

/// WebDAV 同步后台服务的对外控制器。克隆请用 `Arc<WebdavService>`。
pub struct WebdavService {
    snapshot: Arc<Mutex<WebdavSnapshot>>,
    cmd_tx: Option<Sender<WebdavCmd>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    /// 后台下载并校验好、等界面取走确认的云端完整备份（确认前不动本机数据）
    pending_restore: Arc<Mutex<Option<FullBackupPreview>>>,
}

impl WebdavService {
    /// 按已保存配置创建控制器并启动后台协调线程（不阻塞调用线程）。
    pub fn new(cfg: WebdavConfig) -> Arc<Self> {
        Self::spawn_with(cfg, Box::new(SystemClipboard::default()))
    }

    /// 指定剪贴板实现创建（只给无界面自动化测试用：注入内存假剪贴板，不碰真实剪贴板）。
    #[cfg(test)]
    pub(crate) fn new_with_backend(
        cfg: WebdavConfig,
        backend: Box<dyn ClipboardBackend>,
    ) -> Arc<Self> {
        Self::spawn_with(cfg, backend)
    }

    /// 设置页界面单元测试用：不创建后台线程、不碰文件系统，只提供初始快照。
    #[cfg(test)]
    pub fn for_tests() -> Arc<Self> {
        Arc::new(Self {
            snapshot: Arc::new(Mutex::new(WebdavSnapshot::initial(false, true))),
            cmd_tx: None,
            thread: Mutex::new(None),
            pending_restore: Arc::new(Mutex::new(None)),
        })
    }

    fn spawn_with(cfg: WebdavConfig, backend: Box<dyn ClipboardBackend>) -> Arc<Self> {
        let snapshot = Arc::new(Mutex::new(WebdavSnapshot::initial(
            cfg.enabled,
            cfg.auto_sync,
        )));
        let (tx, rx) = mpsc::channel();
        let shared = Arc::clone(&snapshot);
        match std::thread::Builder::new()
            .name("bbvoxi-webdav".into())
            .spawn(move || coordinator(shared, rx, cfg, backend))
        {
            Ok(handle) => Arc::new(Self {
                snapshot,
                cmd_tx: Some(tx),
                thread: Mutex::new(Some(handle)),
                pending_restore: Arc::new(Mutex::new(None)),
            }),
            Err(e) => {
                let msg = format!("WebDAV 后台线程启动失败：{e}");
                crate::log::log(&msg);
                {
                    let mut s = lock_snapshot(&snapshot);
                    s.phase = WebdavPhase::Error(msg);
                    s.enabled = false;
                }
                Arc::new(Self {
                    snapshot,
                    cmd_tx: None,
                    thread: Mutex::new(None),
                    pending_restore: Arc::new(Mutex::new(None)),
                })
            }
        }
    }

    /// 界面单测用：直接替换快照，验证同步状态两列排版（不启动后台线程）。
    #[cfg(test)]
    pub fn set_snapshot_for_tests(&self, next: WebdavSnapshot) {
        *lock_snapshot(&self.snapshot) = next;
    }

    pub fn snapshot(&self) -> WebdavSnapshot {
        lock_snapshot(&self.snapshot).clone()
    }

    fn send(&self, cmd: WebdavCmd) -> bool {
        self.cmd_tx.as_ref().is_some_and(|tx| tx.send(cmd).is_ok())
    }

    /// 保存配置后调用：立即返回，由后台线程按新配置启停/重启同步。
    pub fn set_config(&self, cfg: WebdavConfig) {
        let _ = self.send(WebdavCmd::SetConfig(cfg));
    }

    /// 「立即同步」：拉取远端最新一次，并把当前剪贴板推上去（后台执行，不阻塞 UI）。
    pub fn sync_now(&self) {
        let _ = self.send(WebdavCmd::SyncNow);
    }

    /// 测试连接：在独立短线程里发 PROPFIND，不阻塞 UI，也不阻塞后台同步线程。
    /// `cfg` 是编辑区当前内容（可能尚未保存，方便主人先测再存）。
    pub fn test_connection(&self, cfg: WebdavConfig) {
        let snapshot = Arc::clone(&self.snapshot);
        {
            let mut s = lock_snapshot(&snapshot);
            if s.testing {
                return; // 防连点：上一次测试还没回来
            }
            s.testing = true;
            s.test_result = None;
        }
        let result = std::thread::Builder::new()
            .name("bbvoxi-webdav-test".into())
            .spawn(move || {
                let result = WebdavClient::test_connection(
                    &cfg.server_url,
                    &cfg.username,
                    &cfg.password,
                    &cfg.remote_path,
                );
                crate::log::log(format!(
                    "WebDAV 测试连接：{}（{}）",
                    if result.ok { "成功" } else { "失败" },
                    result.message
                ));
                let mut s = lock_snapshot(&snapshot);
                s.testing = false;
                s.test_result = Some(WebdavTestResult {
                    ok: result.ok,
                    kind: result.kind,
                    message: result.message,
                    at: Instant::now(),
                });
            });
        if let Err(e) = result {
            let mut s = lock_snapshot(&self.snapshot);
            s.testing = false;
            s.test_result = Some(WebdavTestResult {
                ok: false,
                kind: TestKind::Server,
                message: format!("启动测试连接线程失败：{e}"),
                at: Instant::now(),
            });
        }
    }

    /// 「立即备份」：在独立短线程里把整份数据上传到云端 `{remotePath}/bbvoxi/backup.json`。
    ///
    /// 不依赖「启用 WebDAV 同步」开关（剪贴板同步可以不开，只用云端备份）；
    /// `cfg` 是已保存的 WebDAV 配置（含解封后的内存密码，只用于本次请求，不落日志）。
    pub fn backup_to_cloud(&self, cfg: WebdavConfig, payload: Vec<u8>) {
        let snapshot = Arc::clone(&self.snapshot);
        {
            let mut s = lock_snapshot(&snapshot);
            if s.cloud_op.is_some() {
                return; // 防连点：上一项云端备份/恢复操作还没结束
            }
            s.cloud_op = Some(CloudOp::Backup);
            s.cloud_result = None;
        }
        let result = std::thread::Builder::new()
            .name("bbvoxi-webdav-backup".into())
            .spawn(move || {
                let outcome = (|| -> Result<String, String> {
                    let mut client = WebdavClient::new(
                        &cfg.server_url,
                        &cfg.username,
                        &cfg.password,
                        &cfg.remote_path,
                    )
                    .map_err(|e| e.message)?;
                    client.upload_backup(&payload).map_err(|e| e.message)?;
                    let kb = payload.len().div_ceil(1024).max(1);
                    Ok(format!(
                        "已备份到云端（配置 + 历史记录 + 性能统计，共 {kb} KB）：{}",
                        crate::history::now_local_timestamp()
                    ))
                })();
                match &outcome {
                    Ok(msg) => crate::log::log(format!("WebDAV 云端备份成功：{msg}")),
                    Err(msg) => crate::log::log(format!("WebDAV 云端备份失败：{msg}")),
                }
                let mut s = lock_snapshot(&snapshot);
                s.cloud_op = None;
                s.cloud_result = Some(WebdavCloudResult {
                    ok: outcome.is_ok(),
                    message: match &outcome {
                        Ok(msg) => msg.clone(),
                        Err(msg) => format!("云端备份失败：{msg}"),
                    },
                    at: Instant::now(),
                });
            });
        if let Err(e) = result {
            let mut s = lock_snapshot(&self.snapshot);
            s.cloud_op = None;
            s.cloud_result = Some(WebdavCloudResult {
                ok: false,
                message: format!("启动云端备份线程失败：{e}"),
                at: Instant::now(),
            });
        }
    }

    /// 「恢复备份」：在独立短线程里下载并校验云端完整备份。
    ///
    /// 成功后暂存到 `pending_restore`，由界面通过 [`Self::take_pending_restore`] 取走并
    /// 弹窗确认；**确认前不动本机任何数据**（校验失败只回报错误）。
    pub fn download_cloud_backup(&self, cfg: WebdavConfig) {
        let snapshot = Arc::clone(&self.snapshot);
        let pending = Arc::clone(&self.pending_restore);
        {
            let mut s = lock_snapshot(&snapshot);
            if s.cloud_op.is_some() {
                return; // 防连点
            }
            s.cloud_op = Some(CloudOp::Restore);
            s.cloud_result = None;
        }
        let result = std::thread::Builder::new()
            .name("bbvoxi-webdav-restore".into())
            .spawn(move || {
                let outcome = (|| -> Result<FullBackupPreview, String> {
                    let mut client = WebdavClient::new(
                        &cfg.server_url,
                        &cfg.username,
                        &cfg.password,
                        &cfg.remote_path,
                    )
                    .map_err(|e| e.message)?;
                    let bytes = client.download_backup().map_err(|e| e.message)?;
                    crate::backup::parse_full_backup(&bytes).map_err(|e| format!("{e:#}"))
                })();
                match outcome {
                    Ok(preview) => {
                        crate::log::log(format!(
                            "WebDAV 云端备份已下载并校验通过（备份时间：{}，来自 v{}）",
                            preview.exported_at, preview.app_version
                        ));
                        *pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(preview);
                        let mut s = lock_snapshot(&snapshot);
                        s.cloud_op = None;
                        s.cloud_result = None;
                    }
                    Err(msg) => {
                        crate::log::log(format!("WebDAV 读取云端备份失败：{msg}"));
                        let mut s = lock_snapshot(&snapshot);
                        s.cloud_op = None;
                        s.cloud_result = Some(WebdavCloudResult {
                            ok: false,
                            message: format!("读取云端备份失败：{msg}"),
                            at: Instant::now(),
                        });
                    }
                }
            });
        if let Err(e) = result {
            let mut s = lock_snapshot(&self.snapshot);
            s.cloud_op = None;
            s.cloud_result = Some(WebdavCloudResult {
                ok: false,
                message: format!("启动读取备份线程失败：{e}"),
                at: Instant::now(),
            });
        }
    }

    /// 取走后台下载并校验好的云端备份（没有则返回 None）。
    pub fn take_pending_restore(&self) -> Option<FullBackupPreview> {
        self.pending_restore
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// 丢弃还没弹窗确认的云端备份（窗口收起时调用，避免下次打开突然弹出旧确认框）。
    pub fn clear_pending_restore(&self) {
        *self
            .pending_restore
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// 程序退出时调用：停止监听与后台线程并关闭网络资源。
    pub fn shutdown(&self) {
        self.shutdown_inner(Duration::from_secs(8));
    }

    fn shutdown_inner(&self, timeout: Duration) {
        let mut slot = self.thread.lock().unwrap_or_else(|e| e.into_inner());
        let Some(handle) = slot.take() else {
            return;
        };
        if let Some(tx) = &self.cmd_tx {
            let (ack_tx, ack_rx) = mpsc::sync_channel::<()>(1);
            if tx.send(WebdavCmd::Shutdown { ack: ack_tx }).is_ok()
                && ack_rx.recv_timeout(timeout).is_err()
            {
                crate::log::log("WebDAV 后台服务关闭超时（后台线程未在限定时间内确认）");
            }
        }
        if !handle.is_finished() {
            let deadline = Instant::now() + Duration::from_millis(800);
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        if handle.is_finished() {
            let _ = handle.join();
        } else {
            crate::log::log("WebDAV 后台线程仍在退出中，已分离");
            drop(handle);
        }
    }
}

impl Drop for WebdavService {
    fn drop(&mut self) {
        self.shutdown_inner(Duration::from_secs(6));
    }
}

fn lock_snapshot(
    snapshot: &Arc<Mutex<WebdavSnapshot>>,
) -> std::sync::MutexGuard<'_, WebdavSnapshot> {
    snapshot.lock().unwrap_or_else(|e| e.into_inner())
}

/// 待补传的本地内容（发送失败后由后台按退避重试）。
#[derive(Debug, Clone)]
struct PendingUpload {
    clip: LocalClip,
    at: Instant,
    failures: u32,
    retry_at: Instant,
}

/// 后台协调线程独占的上下文。
struct Ctx {
    snapshot: Arc<Mutex<WebdavSnapshot>>,
    backend: Box<dyn ClipboardBackend>,
    cfg: WebdavConfig,
    client: Option<WebdavClient>,
    watch_rx: Option<Receiver<u32>>,
    core: SyncCore,
    pending: Option<PendingUpload>,
    next_poll: Instant,
    pull_failures: u32,
    pull_backoff_until: Instant,
    /// 是否已确认/创建远端 clipboard 与 blobs 目录（每次启动或改配置后尝试一次）
    layout_ensured: bool,
}

impl Ctx {
    fn update(&self, f: impl FnOnce(&mut WebdavSnapshot)) {
        let mut snapshot = lock_snapshot(&self.snapshot);
        f(&mut snapshot);
    }

    fn opts(&self) -> SyncOptions {
        SyncOptions {
            sync_text: self.cfg.sync_text,
            sync_image: self.cfg.sync_image,
        }
    }

    fn max_image_bytes(&self) -> u64 {
        self.cfg.image_max_bytes()
    }

    /// 当前配置的定时拉取间隔（1~600 秒，默认 30 秒）。
    fn poll_interval(&self) -> Duration {
        self.cfg.pull_interval()
    }

    /// 是否处于自动双向同步运行中
    fn is_auto_active(&self) -> bool {
        self.cfg.enabled && self.cfg.auto_sync && self.client.is_some() && self.watch_rx.is_some()
    }

    /// 界面「当前连接状态」应显示的阶段（手动模式不显示「连接失败」）
    fn phase_connected(&self) -> WebdavPhase {
        if self.cfg.auto_sync {
            WebdavPhase::Connected
        } else {
            WebdavPhase::Manual
        }
    }

    fn phase_error(&self, msg: &str) -> WebdavPhase {
        if self.cfg.auto_sync {
            WebdavPhase::Error(msg.to_string())
        } else {
            WebdavPhase::Manual
        }
    }
}

/// 指数退避时间：限流/认证从 60 秒起（最长 10 分钟），其他失败从 5 秒起（最长 60 秒）。
fn backoff_delay(kind: DavErrorKind, failures: u32) -> Duration {
    let exp = failures.saturating_sub(1).min(10);
    let (base, max) = match kind {
        DavErrorKind::RateLimited | DavErrorKind::Auth => (RATE_LIMIT_BASE, RATE_LIMIT_MAX),
        _ => (RETRY_BASE, RETRY_MAX),
    };
    base.saturating_mul(1u32 << exp).min(max)
}

/// 应用新配置：按「总开关 / 自动同步 / 地址是否合法」启动、重启或释放后台资源。
fn apply_config(ctx: &mut Ctx, cfg: WebdavConfig) {
    // 只有服务器地址/账号/目录真的变了才重置同步状态；改开关类设置时保留 ETag 缓存、
    // 已处理远端指纹与待补传内容，避免每次保存都重新下载整份远端或丢掉待补传的本地内容。
    let same_endpoint = ctx.cfg.server_url.trim() == cfg.server_url.trim()
        && ctx.cfg.username.trim() == cfg.username.trim()
        && ctx.cfg.password == cfg.password
        && ctx.cfg.remote_path.trim() == cfg.remote_path.trim();
    let was_auto_active = ctx.cfg.enabled && ctx.cfg.auto_sync && ctx.client.is_some();
    let keep_runtime = same_endpoint && was_auto_active && cfg.enabled && cfg.auto_sync;
    let prev_etag = ctx.client.as_mut().and_then(|c| c.take_etag());
    let prev_core = if keep_runtime {
        Some(std::mem::take(&mut ctx.core))
    } else {
        None
    };
    let prev_pending = if keep_runtime {
        ctx.pending.take()
    } else {
        None
    };

    // 先停掉旧的监听与网络状态，保证配置变更前后不残留旧任务
    ctx.backend.stop_watch();
    ctx.watch_rx = None;
    ctx.client = None;
    ctx.pending = None;
    ctx.core = SyncCore::new();
    ctx.pull_failures = 0;
    ctx.pull_backoff_until = Instant::now();
    ctx.next_poll = Instant::now();
    ctx.layout_ensured = false;
    let enabled = cfg.enabled;
    let auto_sync = cfg.auto_sync;
    ctx.cfg = cfg;
    ctx.update(|s| {
        s.enabled = enabled;
        s.auto_sync = auto_sync;
        s.test_result = None;
        s.testing = false;
        if !keep_runtime {
            s.upload_error = None;
            s.download_error = None;
            s.connected = false;
            s.last_sync_result = None;
        }
        s.manual_sync_busy = false;
    });

    if !enabled {
        ctx.update(|s| s.phase = WebdavPhase::Disabled);
        crate::log::log("WebDAV 同步已关闭，后台任务已释放");
        return;
    }

    let mut client = match WebdavClient::new(
        &ctx.cfg.server_url,
        &ctx.cfg.username,
        &ctx.cfg.password,
        &ctx.cfg.remote_path,
    ) {
        Ok(client) => client,
        Err(e) => {
            let msg = e.message.clone();
            ctx.update(|s| s.phase = WebdavPhase::Misconfigured(msg.clone()));
            crate::log::log(format!("WebDAV 配置不完整：{msg}"));
            return;
        }
    };
    if same_endpoint {
        client.set_etag(prev_etag);
    }

    if !auto_sync {
        ctx.client = Some(client);
        ctx.update(|s| {
            s.phase = WebdavPhase::Manual;
            s.connected = false;
        });
        crate::log::log("WebDAV 同步已启用（仅手动同步）");
        return;
    }

    match ctx.backend.start_watch() {
        Ok(rx) => {
            ctx.client = Some(client);
            ctx.watch_rx = Some(rx);
            if keep_runtime {
                ctx.core = prev_core.unwrap_or_default();
                ctx.pending = prev_pending;
            }
            ctx.next_poll = Instant::now();
            ctx.update(|s| {
                if !keep_runtime {
                    s.phase = WebdavPhase::Connecting;
                    s.connected = false;
                }
            });
            crate::log::log("WebDAV 自动同步已启动（后台轮询与剪贴板监听已开启）");
        }
        Err(e) => {
            let msg = format!("剪贴板监听启动失败：{e}");
            ctx.update(|s| s.phase = WebdavPhase::Error(msg.clone()));
            crate::log::log(format!("WebDAV 启动失败：{msg}"));
        }
    }
}

/// 把失败写进快照（同时把阶段标记为错误）并记日志（不含密码/认证头）。
fn note_pull_error(ctx: &mut Ctx, err: &super::client::DavError, now: Instant) {
    ctx.pull_failures = ctx.pull_failures.saturating_add(1);
    let delay = backoff_delay(err.kind, ctx.pull_failures);
    ctx.pull_backoff_until = now + delay;
    ctx.next_poll = now + delay;
    let msg = err.message.clone();
    let phase = ctx.phase_error(&msg);
    ctx.update(|s| {
        s.connected = false;
        s.download_error = Some(msg.clone());
        s.last_sync_ok = Some(false);
        s.last_sync_result = Some(format!("同步失败：{msg}"));
        s.phase = phase.clone();
    });
    crate::log::log(format!("WebDAV 拉取失败：{msg}"));
}

fn note_push_error(
    ctx: &mut Ctx,
    err: &super::client::DavError,
    clip: &LocalClip,
    now: Instant,
    record_pending: bool,
) {
    let msg = err.message.clone();
    let phase = ctx.phase_error(&msg);
    ctx.update(|s| {
        s.upload_error = Some(msg.clone());
        s.last_sync_ok = Some(false);
        s.last_sync_result = Some(format!("上传失败：{msg}"));
        s.phase = phase.clone();
        if err.kind == DavErrorKind::Auth || err.kind == DavErrorKind::Network {
            s.connected = false;
        }
    });
    crate::log::log(format!("WebDAV 上传失败：{msg}"));
    if err.kind == DavErrorKind::RateLimited {
        // 限流时同时把轮询推迟，避免继续消耗额度
        let delay = backoff_delay(err.kind, 1);
        ctx.pull_backoff_until = now + delay;
        ctx.next_poll = now + delay;
    }
    if record_pending {
        let failures = match &ctx.pending {
            Some(p) if p.clip == *clip => p.failures.saturating_add(1),
            _ => 1,
        };
        let delay = backoff_delay(err.kind, failures);
        ctx.pending = Some(PendingUpload {
            clip: clip.clone(),
            at: ctx.pending.as_ref().map(|p| p.at).unwrap_or(now),
            failures,
            retry_at: now + delay,
        });
    }
}

/// 上传一条本地内容（成功返回 true）。失败时自动进入待补传队列按退避重试。
fn push_clip(
    ctx: &mut Ctx,
    client: &mut WebdavClient,
    clip: &LocalClip,
    now: Instant,
    record_pending: bool,
) -> bool {
    // 文本上限与 P2P / 本模块远端校验保持同一口径
    if let LocalClip::Text(text) = clip {
        if text.len() > protocol::MAX_TEXT_BYTES {
            let msg = format!(
                "本地文本过长（{} 字节，超过 2 MB 上限），未上传",
                text.len()
            );
            ctx.update(|s| {
                s.upload_error = Some(msg.clone());
                s.last_sync_ok = Some(false);
                s.last_sync_result = Some(msg.clone());
            });
            crate::log::log("WebDAV：本地剪贴板文本超过大小上限，跳过上传");
            return false;
        }
    }
    let (profile, attachment) = clip.to_wire(Some(DEFAULT_SOURCE));
    ctx.update(|s| s.phase = WebdavPhase::Syncing);
    match client.push(&profile, attachment.as_deref()) {
        Ok(()) => {
            ctx.pending = None;
            // 记下刚上传内容的 hash：随后拉取到同一条远端内容时不再写回本地剪贴板，
            // 即使服务器不支持 ETag、或剪贴板里只是复制了图片文件（回读不到位图）也不会回声覆盖。
            ctx.core.note_uploaded(&clip.hash());
            let kind = clip.kind();
            let phase = ctx.phase_connected();
            let time = crate::history::now_local_timestamp();
            ctx.update(|s| {
                s.connected = true;
                s.upload_error = None;
                s.download_error = None;
                s.last_sync_time = Some(time.clone());
                s.last_sync_ok = Some(true);
                s.last_sync_result = Some(format!("已上传本地{}（Windows → 云端）", kind.label()));
                s.last_content = Some(kind);
                s.phase = phase.clone();
            });
            crate::log::log(format!(
                "WebDAV：已上传本地剪贴板（{}，Windows → 云端）",
                kind.label()
            ));
            true
        }
        Err(e) => {
            note_push_error(ctx, &e, clip, now, record_pending);
            false
        }
    }
}

/// 首次与服务器成功通信后，主动 MKCOL 确认 clipboard 与 blobs 目录存在（只尝试一次）。
/// 失败不阻塞文本同步：网络/限流类失败留待下次重试，其它失败记一次不再反复请求。
fn ensure_layout_once(ctx: &mut Ctx, client: &mut WebdavClient) {
    if ctx.layout_ensured {
        return;
    }
    match client.ensure_clipboard_dirs() {
        Ok(()) => {
            ctx.layout_ensured = true;
            crate::log::log("WebDAV：远端 clipboard/blobs 目录已就绪");
        }
        Err(e) => {
            if !matches!(e.kind, DavErrorKind::Network | DavErrorKind::RateLimited) {
                ctx.layout_ensured = true;
            }
            crate::log::log(format!(
                "WebDAV：预检查远端目录失败（不影响文本同步）：{}",
                e.message
            ));
        }
    }
}

/// 拉取远端一次并决定是否写回本地剪贴板；返回是否真的把远端内容写回了本地。
fn pull_once(ctx: &mut Ctx, client: &mut WebdavClient, now: Instant) -> bool {
    if ctx.cfg.auto_sync {
        ctx.update(|s| s.phase = WebdavPhase::Syncing);
    }
    let max_blob = ctx.max_image_bytes();
    let outcome = match client.pull(max_blob) {
        Ok(outcome) => outcome,
        Err(e) => {
            note_pull_error(ctx, &e, now);
            return false;
        }
    };
    // 连接正常时主动确认/创建远端 clipboard 与 blobs 目录（只做一次）：
    // 安卓 Xime 官方插件在 blobs 目录缺失时 PUT 会收到 403 且不会自动 MKCOL，
    // 提前建好目录后手机复制图片才能正常上传。
    ensure_layout_once(ctx, client);
    ctx.pull_failures = 0;
    ctx.pull_backoff_until = now;
    ctx.next_poll = now + ctx.poll_interval();

    match outcome {
        PullOutcome::Unchanged => {
            let phase = ctx.phase_connected();
            ctx.update(|s| {
                s.connected = true;
                s.download_error = None;
                s.phase = phase.clone();
            });
            false
        }
        PullOutcome::Discarded { hash, reason } => {
            if !hash.is_empty() {
                ctx.core.finish_remote(&hash);
            }
            let phase = ctx.phase_connected();
            ctx.update(|s| {
                s.connected = true;
                s.download_error = Some(reason.clone());
                s.last_sync_ok = Some(false);
                s.last_sync_result = Some(format!("远端条目已跳过：{reason}"));
                s.phase = phase.clone();
            });
            crate::log::log(format!("WebDAV：远端剪贴板条目已跳过（{reason}）"));
            false
        }
        PullOutcome::Profile {
            profile,
            attachment,
        } => {
            ctx.update(|s| {
                s.connected = true;
                s.download_error = None;
            });
            handle_remote_profile(ctx, client, &profile, attachment, now)
        }
    }
}

fn handle_remote_profile(
    ctx: &mut Ctx,
    client: &mut WebdavClient,
    profile: &WireProfile,
    attachment: Option<Vec<u8>>,
    now: Instant,
) -> bool {
    let item = match protocol::validate_remote_profile(profile) {
        Ok(item) => item,
        Err(reason) => {
            let phase = ctx.phase_connected();
            ctx.update(|s| {
                s.download_error = Some(reason.clone());
                s.last_sync_ok = Some(false);
                s.last_sync_result = Some(format!("远端条目已丢弃：{reason}"));
                s.phase = phase.clone();
            });
            crate::log::log(format!("WebDAV：丢弃远端剪贴板条目（{reason}）"));
            return false;
        }
    };
    let candidate = match item {
        RemoteItem::Text { text, hash } => RemoteCandidate {
            kind: ContentKind::Text,
            hash,
            text: Some(text),
            attachment: None,
        },
        RemoteItem::Image {
            data_name: _,
            hash: declared,
            declared_size: _,
        } => {
            let Some(bytes) = attachment.filter(|b| !b.is_empty()) else {
                let phase = ctx.phase_connected();
                let reason = "远端图片条目缺少附件数据".to_string();
                ctx.update(|s| {
                    s.download_error = Some(reason.clone());
                    s.last_sync_ok = Some(false);
                    s.last_sync_result = Some(format!("远端条目已丢弃：{reason}"));
                    s.phase = phase.clone();
                });
                crate::log::log(format!("WebDAV：{reason}"));
                return false;
            };
            let actual = protocol::sha256_hex(&bytes);
            if !declared.is_empty() && declared != actual {
                // 双保险：client 下载后已校验一次，这里再确认一次（远端内容不可信）
                client.clear_etag();
                let phase = ctx.phase_connected();
                let reason = "远端图片校验失败（SHA-256 不一致）".to_string();
                ctx.update(|s| {
                    s.download_error = Some(reason.clone());
                    s.last_sync_ok = Some(false);
                    s.last_sync_result = Some(format!("远端条目已丢弃：{reason}"));
                    s.phase = phase.clone();
                });
                crate::log::log("WebDAV：远端图片校验失败，已丢弃");
                return false;
            }
            RemoteCandidate {
                kind: ContentKind::Image,
                hash: if declared.is_empty() {
                    actual
                } else {
                    declared
                },
                text: None,
                attachment: Some(bytes),
            }
        }
    };

    let opts = ctx.opts();
    let local_hash = match candidate.kind {
        ContentKind::Text if opts.sync_text => {
            ctx.backend.current_text().map(|t| protocol::text_hash(&t))
        }
        ContentKind::Image if opts.sync_image => ctx
            .backend
            .current_image_bytes(ctx.max_image_bytes())
            .map(|bytes| protocol::sha256_hex(&bytes)),
        _ => None,
    };
    match ctx
        .core
        .decide_remote(&candidate, opts, local_hash.as_deref(), now)
    {
        RemoteDecision::Skip(_) => {
            ctx.core.finish_remote(&candidate.hash);
            let phase = ctx.phase_connected();
            ctx.update(|s| s.phase = phase.clone());
            false
        }
        RemoteDecision::Apply => {
            let write_result = match candidate.kind {
                ContentKind::Text => {
                    let text = candidate.text.clone().unwrap_or_default();
                    ctx.backend.write_text(&text)
                }
                ContentKind::Image => {
                    let bytes = candidate.attachment.clone().unwrap_or_default();
                    ctx.backend.write_image(&bytes)
                }
            };
            match write_result {
                Ok(seq) => {
                    ctx.core.mark_remote_written(&candidate.hash, now);
                    // 远端 JPEG/WebP 写进 Windows 剪贴板时会无损转成 PNG，剪贴板里的字节 hash
                    // 与远端附件 hash 不同；把转换后的实际剪贴板 hash 也登记为自写回声，
                    // 否则本地监听线程会把它当成一张新图片再上传一遍（回声循环）。
                    if candidate.kind == ContentKind::Image {
                        if let Some(clipboard_bytes) =
                            ctx.backend.current_image_bytes(ctx.max_image_bytes())
                        {
                            let clipboard_hash = protocol::sha256_hex(&clipboard_bytes);
                            if clipboard_hash != candidate.hash {
                                ctx.core.mark_self_written(&clipboard_hash, now);
                            }
                        }
                    }
                    // 通知 P2P 渠道：这条是同步引擎写回的，不要再当本地复制发一遍（防重复/循环）
                    crate::clipboard_sync::shared_echo::note_engine_write(&candidate.hash, seq);
                    let kind = candidate.kind;
                    let phase = ctx.phase_connected();
                    let time = crate::history::now_local_timestamp();
                    ctx.update(|s| {
                        s.download_error = None;
                        s.last_sync_time = Some(time.clone());
                        s.last_sync_ok = Some(true);
                        s.last_sync_result = Some(format!(
                            "已接收远端{}并写入本机剪贴板（云端 → Windows）",
                            kind.label()
                        ));
                        s.last_content = Some(kind);
                        s.phase = phase.clone();
                    });
                    crate::log::log(format!(
                        "WebDAV：已接收远端{}并写入本机剪贴板（云端 → Windows）",
                        kind.label()
                    ));
                    true
                }
                Err(e) => {
                    // 写剪贴板失败：清掉 ETag，下一次轮询重新拉取再试
                    client.clear_etag();
                    let reason = format!("远端{}写入本机剪贴板失败：{e}", candidate.kind.label());
                    let phase = ctx.phase_connected();
                    ctx.update(|s| {
                        s.download_error = Some(reason.clone());
                        s.last_sync_ok = Some(false);
                        s.last_sync_result = Some(reason.clone());
                        s.phase = phase.clone();
                    });
                    crate::log::log(format!("WebDAV：{reason}"));
                    false
                }
            }
        }
    }
}

/// 处理剪贴板变化通知（把通道里的通知全部取完，只按最新剪贴板内容处理一次）。
fn handle_local_signals(ctx: &mut Ctx, now: Instant) {
    let mut last_seq: Option<u32> = None;
    if let Some(rx) = &ctx.watch_rx {
        while let Ok(seq) = rx.try_recv() {
            last_seq = Some(seq);
        }
    }
    let Some(seq) = last_seq else {
        return;
    };
    let read =
        ctx.backend
            .read_current(ctx.cfg.sync_text, ctx.cfg.sync_image, ctx.max_image_bytes());
    let clip = match read {
        ClipboardRead::Empty => return,
        ClipboardRead::Rejected(reason) => {
            // 本地图片超限/格式不支持：明确提示，不上传
            ctx.update(|s| {
                s.upload_error = Some(reason.clone());
            });
            crate::log::log(format!("WebDAV：本地图片未上传（{reason}）"));
            return;
        }
        ClipboardRead::Text(text) => LocalClip::text(text),
        ClipboardRead::Image { bytes, ext } => LocalClip::image_with_ext(bytes, &ext),
    };
    let hash = clip.hash();
    // 另一条同步渠道（P2P）刚写回的内容：不再重复上传
    if crate::clipboard_sync::shared_echo::is_engine_echo(&hash, seq, now) {
        return;
    }
    match ctx.core.decide_local(&clip, ctx.opts(), now) {
        LocalDecision::Skip(_) => {}
        LocalDecision::Upload => {
            let Some(mut client) = ctx.client.take() else {
                return;
            };
            push_clip(ctx, &mut client, &clip, now, true);
            ctx.client = Some(client);
        }
    }
}

/// 主循环定时任务：补传队列 + 定时拉取。
fn tick(ctx: &mut Ctx, now: Instant) {
    if !ctx.is_auto_active() {
        return;
    }
    // 1) 补传此前上传失败的内容（断网恢复后会自动续上）
    if let Some(p) = &ctx.pending {
        if now - p.at > PENDING_TTL {
            ctx.pending = None;
            let msg = "待上传内容超过 10 分钟未成功，已放弃补传".to_string();
            ctx.update(|s| s.upload_error = Some(msg));
            crate::log::log("WebDAV：待上传内容超过 10 分钟，已放弃");
        } else if now >= p.retry_at {
            let clip = p.clip.clone();
            if let Some(mut client) = ctx.client.take() {
                push_clip(ctx, &mut client, &clip, now, true);
                ctx.client = Some(client);
            }
        }
    }
    // 2) 定时拉取：有待补传的本地内容时先暂缓，避免远端旧内容盖掉刚复制的内容
    if ctx.pending.is_some() {
        if now >= ctx.next_poll {
            ctx.next_poll = now + PENDING_DEFER;
        }
        return;
    }
    if now < ctx.next_poll || now < ctx.pull_backoff_until {
        return;
    }
    if let Some(mut client) = ctx.client.take() {
        pull_once(ctx, &mut client, now);
        ctx.client = Some(client);
    }
}

/// 「立即同步」：先拉取远端，再（若没有刚写入远端内容）把当前剪贴板推上去。
fn handle_sync_now(ctx: &mut Ctx, now: Instant) {
    if !ctx.cfg.enabled || ctx.client.is_none() {
        ctx.update(|s| {
            s.manual_sync_busy = false;
            if !s.enabled {
                s.upload_error = Some("请先启用 WebDAV 同步并保存配置".into());
            }
        });
        return;
    }
    ctx.update(|s| {
        s.manual_sync_busy = true;
        s.phase = WebdavPhase::Syncing;
    });
    let Some(mut client) = ctx.client.take() else {
        ctx.update(|s| s.manual_sync_busy = false);
        return;
    };
    let applied = pull_once(ctx, &mut client, now);
    if !applied {
        let read =
            ctx.backend
                .read_current(ctx.cfg.sync_text, ctx.cfg.sync_image, ctx.max_image_bytes());
        let auto_retry = ctx.cfg.auto_sync;
        match read {
            ClipboardRead::Text(text) => {
                let clip = LocalClip::text(text);
                push_clip(ctx, &mut client, &clip, now, auto_retry);
            }
            ClipboardRead::Image { bytes, ext } => {
                let clip = LocalClip::image_with_ext(bytes, &ext);
                push_clip(ctx, &mut client, &clip, now, auto_retry);
            }
            ClipboardRead::Rejected(reason) => {
                ctx.update(|s| s.upload_error = Some(reason.clone()));
            }
            ClipboardRead::Empty => {
                // 没有本地内容可推：如果本次拉取也没出错，明确提示同步完成
                ctx.update(|s| {
                    if s.download_error.is_none() && s.upload_error.is_none() {
                        s.last_sync_ok = Some(true);
                        s.last_sync_result = Some("同步完成（没有新的剪贴板内容）".into());
                    }
                });
            }
        }
    }
    ctx.client = Some(client);
    // 手动模式下把「正在同步」阶段归位（错误/成功信息已写在结果与错误提示里）
    if !ctx.cfg.auto_sync {
        ctx.update(|s| {
            s.phase = if s.phase == WebdavPhase::Syncing {
                WebdavPhase::Manual
            } else {
                s.phase.clone()
            };
        });
    } else {
        ctx.update(|s| {
            if s.phase == WebdavPhase::Syncing {
                s.phase = WebdavPhase::Connected;
            }
        });
    }
    ctx.update(|s| s.manual_sync_busy = false);
}

/// 协调线程入口。
fn coordinator(
    snapshot: Arc<Mutex<WebdavSnapshot>>,
    rx: Receiver<WebdavCmd>,
    initial_cfg: WebdavConfig,
    backend: Box<dyn ClipboardBackend>,
) {
    let now = Instant::now();
    let mut ctx = Ctx {
        snapshot,
        backend,
        cfg: initial_cfg.clone(),
        client: None,
        watch_rx: None,
        core: SyncCore::new(),
        pending: None,
        next_poll: now,
        pull_failures: 0,
        pull_backoff_until: now,
        layout_ensured: false,
    };
    apply_config(&mut ctx, initial_cfg);

    loop {
        let active = ctx.is_auto_active();
        let first_cmd = if active {
            match rx.recv_timeout(TICK) {
                Ok(cmd) => Some(cmd),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    ctx.backend.stop_watch();
                    return;
                }
            }
        } else {
            match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => {
                    ctx.backend.stop_watch();
                    return;
                }
            }
        };

        // 处理收到的命令（含继续非阻塞取完积压命令）
        let mut commands = Vec::new();
        if let Some(cmd) = first_cmd {
            commands.push(cmd);
        }
        if ctx.is_auto_active() || !commands.is_empty() {
            loop {
                match rx.try_recv() {
                    Ok(cmd) => commands.push(cmd),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        ctx.backend.stop_watch();
                        return;
                    }
                }
            }
        }
        for cmd in commands {
            match cmd {
                WebdavCmd::Shutdown { ack } => {
                    ctx.backend.stop_watch();
                    ctx.client = None;
                    ctx.update(|s| {
                        s.enabled = false;
                        s.connected = false;
                        s.phase = WebdavPhase::Disabled;
                        s.manual_sync_busy = false;
                    });
                    let _ = ack.send(());
                    crate::log::log("WebDAV 后台服务已关闭");
                    return;
                }
                WebdavCmd::SetConfig(cfg) => apply_config(&mut ctx, cfg),
                WebdavCmd::SyncNow => {
                    let now = Instant::now();
                    handle_sync_now(&mut ctx, now);
                }
            }
        }

        if ctx.is_auto_active() {
            let now = Instant::now();
            handle_local_signals(&mut ctx, now);
            tick(&mut ctx, now);
        }
    }
}
