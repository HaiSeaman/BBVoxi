// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! P2P 后台协调线程与 UI 控制器。
//!
//! 所有权划分（刻意保持简单）：
//! - `xime_p2p::Node` 自带 Tokio 运行时，**只**归协调线程所有；不另建 Tokio 运行时。
//! - 协调线程独占隐藏剪贴板监听窗口、配对等待任务和回声抑制状态，后台工作不经过 UI 线程。
//! - UI 只发命令（`ClipboardSync` 的方法）并读取 `SyncSnapshot` 快照。
//! - 总开关关闭且没有节点时，协调线程阻塞在命令通道上，不轮询、不占 CPU；
//!   启用后以 `Node::wait_event(80ms)` 为准等待事件（最多约 12 次/秒的轻量唤醒，不空转）。
//! - 没有已配对设备时不启动 Node 和剪贴板监听；配对成功后若总开关已打开会自动启动。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
use xime_p2p::{
    Error as P2pError, Event, Identity, Node, NodeConfig, NodeStatus, PeerBook, PeerState,
    PeerStatus, Profile, TCP_PORT,
};

use super::devices::{self, FilePeerBook};
use super::events::{self, check_remote, EchoGuard, LocalAction, RemoteCheck};
use super::pairing::{self, DisplayJob, JoinJob, PairOutcome};
use super::state::{
    DisplayView, PairMessage, PeerConnectivity, PeerRow, SyncActivity, SyncDirection, SyncPhase,
    SyncSnapshot,
};
use super::watcher::{self, LocalChange, WatcherHandle};

/// 协调线程等待 Node 事件的片长：决定远端事件与本地剪贴板通知的响应速度，
/// 同时空闲时不空转（最多约 12 次/秒的 `wait_event` 唤醒）。
const WAIT_SLICE: Duration = Duration::from_millis(80);
/// 状态快照刷新周期（在线 / 附近 / 离线状态来自 Node::status）。
const SNAPSHOT_REFRESH: Duration = Duration::from_millis(500);

/// 后台协调线程命令。
enum CtrlCmd {
    SetEnabled(bool),
    EnsureIdentity,
    StartDisplay,
    CancelDisplay,
    StartJoin {
        raw_code: String,
    },
    CancelJoin,
    RemovePeer {
        did: String,
    },
    PairDone {
        generation: u64,
        outcome: PairOutcome,
    },
    Shutdown {
        ack: mpsc::SyncSender<()>,
    },
}

/// 设备互联后台服务的对外控制器。克隆请用 `Arc<ClipboardSync>`。
pub struct ClipboardSync {
    snapshot: Arc<Mutex<SyncSnapshot>>,
    cmd_tx: Option<Sender<CtrlCmd>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    identity_requested: AtomicBool,
}

impl ClipboardSync {
    /// 创建控制器并在后台启动协调线程。`enabled` 来自已保存配置（默认 false）。
    ///
    /// 不阻塞调用线程：总开关开启时真正的身份加载、配对表读取、端口绑定都在协调线程里做。
    pub fn new(enabled: bool) -> Arc<Self> {
        Self::spawn_with(enabled, devices::p2p_dir(), devices::default_device_name())
    }

    /// 指定数据目录创建（只给不碰真实用户数据的无界面测试用）。
    #[cfg(test)]
    fn new_for_test(enabled: bool, p2p_dir: PathBuf) -> Arc<Self> {
        Self::spawn_with(enabled, Some(p2p_dir), "测试电脑".into())
    }

    fn spawn_with(enabled: bool, p2p_dir: Option<PathBuf>, local_name: String) -> Arc<Self> {
        let snapshot = Arc::new(Mutex::new(SyncSnapshot::initial(enabled, local_name)));
        let (tx, rx) = mpsc::channel();
        let shared = Arc::clone(&snapshot);
        let cmd_tx = tx.clone();
        match std::thread::Builder::new()
            .name("bbvoxi-p2p-ctl".into())
            .spawn(move || coordinator(shared, rx, cmd_tx, p2p_dir, enabled))
        {
            Ok(handle) => Arc::new(Self {
                snapshot,
                cmd_tx: Some(tx),
                thread: Mutex::new(Some(handle)),
                identity_requested: AtomicBool::new(false),
            }),
            Err(e) => {
                let msg = format!("后台协调线程启动失败：{e}");
                crate::log::log(format!("P2P {msg}"));
                lock_snapshot(&snapshot).phase = SyncPhase::Failed(msg);
                Arc::new(Self {
                    snapshot,
                    cmd_tx: None,
                    thread: Mutex::new(None),
                    identity_requested: AtomicBool::new(false),
                })
            }
        }
    }

    /// 设置页的界面单测用：不创建后台线程、不碰文件系统，只提供初始快照。
    #[cfg(test)]
    pub fn for_tests() -> Arc<Self> {
        Arc::new(Self {
            snapshot: Arc::new(Mutex::new(SyncSnapshot::initial(false, "测试电脑".into()))),
            cmd_tx: None,
            thread: Mutex::new(None),
            identity_requested: AtomicBool::new(false),
        })
    }

    /// 界面单测用：直接替换快照，验证不同状态下的排版（不启动后台线程）。
    #[cfg(test)]
    pub fn set_snapshot_for_tests(&self, next: SyncSnapshot) {
        *lock_snapshot(&self.snapshot) = next;
    }

    pub fn snapshot(&self) -> SyncSnapshot {
        lock_snapshot(&self.snapshot).clone()
    }

    fn send(&self, cmd: CtrlCmd) -> bool {
        self.cmd_tx.as_ref().is_some_and(|tx| tx.send(cmd).is_ok())
    }

    /// 保存配置后调用：启动或停止 P2P 后台服务。立即返回，不阻塞 UI。
    pub fn set_enabled(&self, enabled: bool) {
        let _ = self.send(CtrlCmd::SetEnabled(enabled));
    }

    /// 打开「设备互联」页时请求生成本机身份并读取已配对设备（幂等，只发一次）。
    pub fn request_identity(&self) {
        if !self.identity_requested.swap(true, Ordering::Relaxed) {
            let _ = self.send(CtrlCmd::EnsureIdentity);
        }
    }

    /// 生成新的 6 位配对码并开始后台等待手机输入。
    pub fn start_display(&self) {
        let _ = self.send(CtrlCmd::StartDisplay);
    }

    /// 取消显示端等待（立刻打断官方 `DisplaySession::wait`）。
    pub fn cancel_display(&self) {
        let _ = self.send(CtrlCmd::CancelDisplay);
    }

    /// 输入手机显示的 6 位码，后台调用官方 `join()` 自动发现并配对。
    pub fn start_join(&self, raw_code: String) {
        let _ = self.send(CtrlCmd::StartJoin { raw_code });
    }

    /// 取消输入配对码的等待（界面立即停止等待，迟到的成功结果不再保存设备）。
    pub fn cancel_join(&self) {
        let _ = self.send(CtrlCmd::CancelJoin);
    }

    /// 解除指定设备的配对（同时断开旧连接，旧设备之后无法再以该身份连接）。
    pub fn remove_peer(&self, did: String) {
        let _ = self.send(CtrlCmd::RemovePeer { did });
    }

    /// 程序退出时调用：停止配对、剪贴板监听与 Node，并等待协调线程收尾。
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
            if tx.send(CtrlCmd::Shutdown { ack: ack_tx }).is_ok()
                && ack_rx.recv_timeout(timeout).is_err()
            {
                crate::log::log("P2P 后台服务关闭超时（后台线程未在限定时间内确认）");
            }
        }
        if !handle.is_finished() {
            // 正常路径下确认应答后线程马上返回；只留极短收尾宽限，绝不无限卡住退出。
            let deadline = Instant::now() + Duration::from_millis(800);
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        if handle.is_finished() {
            let _ = handle.join();
        } else {
            crate::log::log("P2P 后台线程仍在退出中，已分离");
            drop(handle);
        }
    }
}

impl Drop for ClipboardSync {
    fn drop(&mut self) {
        // 主程序退出路径用 process::exit 不走 Drop，所以退出前必须在 main 里显式 shutdown；
        // 这里兜住正常作用域结束的情况，避免后台线程泄漏。
        self.shutdown_inner(Duration::from_secs(6));
    }
}

fn lock_snapshot(snapshot: &Arc<Mutex<SyncSnapshot>>) -> std::sync::MutexGuard<'_, SyncSnapshot> {
    snapshot.lock().unwrap_or_else(|e| e.into_inner())
}

/// 协调线程独占的上下文。
struct Ctx {
    snapshot: Arc<Mutex<SyncSnapshot>>,
    cmd_tx: Sender<CtrlCmd>,
    p2p_dir: Option<PathBuf>,
    /// 已保存配置期望的总开关状态。
    enabled: bool,
    identity: Option<Arc<Identity>>,
    store: Option<Arc<FilePeerBook>>,
    node: Option<Node>,
    watcher: Option<WatcherHandle>,
    local_rx: Option<Receiver<LocalChange>>,
    guard: EchoGuard,
    generation: u64,
    display_job: Option<DisplayJob>,
    join_job: Option<JoinJob>,
    /// 已通知取消、正在自行退出的配对线程：下一轮循环回收已结束的，退出时有限等待。
    retired_threads: Vec<JoinHandle<()>>,
    /// 本轮节点运行中是否曾经连上过设备。
    online_seen: bool,
    last_refresh: Instant,
}

impl Ctx {
    fn update(&self, f: impl FnOnce(&mut SyncSnapshot)) {
        let mut snapshot = lock_snapshot(&self.snapshot);
        f(&mut snapshot);
    }

    fn snapshot(&self) -> SyncSnapshot {
        lock_snapshot(&self.snapshot).clone()
    }

    fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }
}

fn log_startup_failed(ctx: &Ctx, msg: String) {
    ctx.update(|s| {
        s.phase = SyncPhase::Failed(msg.clone());
        s.local_port = None;
        s.listening = false;
        s.activity = None;
        s.connection_interrupted = false;
    });
    crate::log::log(format!("P2P 启动失败：{msg}"));
    refresh_peers(ctx);
}

fn set_pair_message(ctx: &Ctx, text: String, ok: bool) {
    ctx.update(|s| s.pairing.message = Some(PairMessage { text, ok }));
}

fn ensure_identity(ctx: &mut Ctx) -> Result<(Arc<Identity>, String), String> {
    if let Some(identity) = &ctx.identity {
        return Ok((Arc::clone(identity), identity.did().to_hex()));
    }
    let dir = ctx
        .p2p_dir
        .clone()
        .ok_or_else(|| "无法定位用户配置目录（%APPDATA%）".to_string())?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("无法创建 P2P 数据目录（{}）：{e}", dir.display()))?;
    let identity = xime_p2p::load_or_create_identity(&dir)
        .ok_or_else(|| "无法加载或生成设备身份（请检查数据目录写权限与系统随机源）".to_string())?;
    let did = identity.did().to_hex();
    ctx.identity = Some(Arc::clone(&identity));
    ctx.update(|s| s.local_did = Some(did.clone()));
    Ok((identity, did))
}

fn ensure_store(ctx: &mut Ctx) -> Result<Arc<FilePeerBook>, String> {
    if let Some(store) = &ctx.store {
        return Ok(Arc::clone(store));
    }
    let dir = ctx
        .p2p_dir
        .clone()
        .ok_or_else(|| "无法定位用户配置目录（%APPDATA%）".to_string())?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("无法创建 P2P 数据目录（{}）：{e}", dir.display()))?;
    let store = FilePeerBook::open(dir.join("peers.json"))
        .map_err(|e| format!("已配对设备表不可用：{e}"))?;
    let store = Arc::new(store);
    ctx.store = Some(Arc::clone(&store));
    refresh_peers(ctx);
    Ok(store)
}

fn ensure_pair_deps(ctx: &mut Ctx) -> Result<(Arc<Identity>, Arc<dyn PeerBook>), String> {
    let (identity, _) = ensure_identity(ctx)?;
    let store = ensure_store(ctx)?;
    let peers: Arc<dyn PeerBook> = store;
    Ok((identity, peers))
}

/// 把设备表与 Node::status 合并成界面列表。Node 未运行或没有状态时显示离线。
fn refresh_peers(ctx: &Ctx) {
    let store = ctx.store.clone();
    let status: Option<NodeStatus> = ctx.node.as_ref().map(|node| node.status());
    let mut rows = Vec::new();
    if let Some(store) = store {
        let mut live: HashMap<String, PeerStatus> = status
            .map(|s| s.peers.into_iter().map(|p| (p.did.clone(), p)).collect())
            .unwrap_or_default();
        for peer in store.all() {
            if let Some(s) = live.remove(&peer.did) {
                let state = match s.state {
                    PeerState::Online => PeerConnectivity::Online,
                    PeerState::Nearby => PeerConnectivity::Nearby,
                    PeerState::Offline => PeerConnectivity::Offline,
                };
                rows.push(PeerRow {
                    did: peer.did,
                    name: peer.name,
                    state,
                    last_addr: s.addr.or(peer.last_addr),
                    last_seen: s.last_seen.or(peer.last_seen),
                    since: s.since,
                });
            } else {
                rows.push(PeerRow {
                    did: peer.did,
                    name: peer.name,
                    state: PeerConnectivity::Offline,
                    last_addr: peer.last_addr,
                    last_seen: peer.last_seen,
                    since: None,
                });
            }
        }
    }
    let any_online = rows.iter().any(|p| p.state == PeerConnectivity::Online);
    ctx.update(|s| {
        s.peers = rows;
        if any_online {
            s.connection_interrupted = false;
        }
    });
}

/// 启动 Node 与剪贴板监听。失败时把真实原因写入快照并返回 false。
fn start_node(ctx: &mut Ctx) -> bool {
    if ctx.node.is_some() || ctx.watcher.is_some() {
        stop_node(ctx);
    }
    let (identity, did) = match ensure_identity(ctx) {
        Ok(v) => v,
        Err(e) => {
            log_startup_failed(ctx, e);
            return false;
        }
    };
    let store = match ensure_store(ctx) {
        Ok(store) => store,
        Err(e) => {
            log_startup_failed(ctx, e);
            return false;
        }
    };
    refresh_peers(ctx);
    if store.all().is_empty() {
        ctx.update(|s| {
            s.phase = SyncPhase::Unpaired;
            s.local_port = None;
            s.listening = false;
            s.activity = None;
            s.connection_interrupted = false;
        });
        crate::log::log("设备互联已启用：还没有已配对设备，暂不启动 P2P 节点");
        return true;
    }

    ctx.update(|s| {
        s.phase = SyncPhase::Starting;
        s.local_port = None;
        s.listening = false;
        s.activity = None;
        s.connection_interrupted = false;
    });

    let (local_tx, local_rx) = mpsc::channel::<LocalChange>();
    let watcher_handle = match watcher::spawn(local_tx) {
        Ok(handle) => handle,
        Err(e) => {
            log_startup_failed(ctx, format!("剪贴板监听启动失败：{e}"));
            return false;
        }
    };

    // 官方 Node 在自己内部创建 Tokio 运行时与工作线程；这里只给它身份和设备表。
    let mut config = NodeConfig::new(identity, store);
    config.listen = true;
    config.discover = true;
    config.port = TCP_PORT;
    match Node::start(config) {
        Ok(node) => {
            let port = node.local_port();
            ctx.node = Some(node);
            ctx.watcher = Some(watcher_handle);
            ctx.local_rx = Some(local_rx);
            ctx.guard = EchoGuard::new();
            ctx.online_seen = false;
            ctx.update(|s| {
                s.phase = SyncPhase::Running;
                s.local_port = Some(port);
                s.listening = true;
                s.activity = None;
                s.last_error = None;
                s.connection_interrupted = false;
            });
            refresh_peers(ctx);
            crate::log::log(format!(
                "P2P 同步节点已启动：did={did}，监听端口 {port}（局域网发现已开启）"
            ));
            true
        }
        Err(e) => {
            // 先停监听线程，别留下没人管的窗口和线程
            watcher_handle.stop();
            let (phase, msg) = match &e {
                P2pError::Io(io) if io.kind() == std::io::ErrorKind::AddrInUse => (
                    SyncPhase::Failed("监听端口持续被占用，无法启动 P2P 节点".into()),
                    "监听端口持续被占用，无法启动 P2P 节点".to_string(),
                ),
                P2pError::Io(io) => (
                    SyncPhase::NetworkUnavailable(io.to_string()),
                    format!("网络不可用或无法监听：{io}"),
                ),
                other => {
                    let hint = other.user_hint();
                    (SyncPhase::Failed(hint.clone()), hint)
                }
            };
            ctx.update(|s| {
                s.phase = phase;
                s.local_port = None;
                s.listening = false;
                s.activity = None;
                s.connection_interrupted = false;
            });
            crate::log::log(format!("P2P 节点启动失败：{msg}"));
            refresh_peers(ctx);
            false
        }
    }
}

/// 停止 Node 与剪贴板监听，释放端口和后台线程；不修改 `enabled` / `phase` 以外的策略。
fn stop_node(ctx: &mut Ctx) {
    let had = ctx.node.is_some() || ctx.watcher.is_some();
    if let Some(watcher) = ctx.watcher.take() {
        watcher.stop();
    }
    if let Some(node) = ctx.node.take() {
        node.shutdown();
    }
    ctx.local_rx = None;
    ctx.guard = EchoGuard::new();
    ctx.online_seen = false;
    ctx.update(|s| {
        s.local_port = None;
        s.listening = false;
        s.activity = None;
        s.connection_interrupted = false;
    });
    if had {
        crate::log::log("P2P 同步节点已停止");
    }
    refresh_peers(ctx);
}

fn cancel_display(ctx: &mut Ctx, announce: bool) {
    if let Some(job) = ctx.display_job.take() {
        job.stop.cancel();
        // 不阻塞协调线程等待官方 wait 的最多 1 秒片长：它收到取消后自行退出并返回结果，
        // 这里生成号已不再活跃，迟到的 PairDone 会被忽略；线程句柄放进 retired_threads
        // 由后续循环回收（退出时有限等待），不会留下永久线程。
        ctx.retired_threads.push(job.thread);
        ctx.update(|s| s.pairing.display = None);
        if announce {
            crate::log::log("已取消显示配对码");
        }
    } else {
        let had_view = ctx.snapshot().pairing.display.is_some();
        ctx.update(|s| s.pairing.display = None);
        if announce && had_view {
            crate::log::log("已取消显示配对码");
        }
    }
}

fn cancel_join(ctx: &mut Ctx, announce: bool) {
    if let Some(job) = ctx.join_job.take() {
        job.cancel.store(true, Ordering::SeqCst);
        // 官方 join() 没有取消参数：pairing.rs 按 2 秒小片调用它，取消后线程
        // 最多约 2 秒自行退出；GatedPeerBook 已置取消，即便它在这几秒内拿到
        // 配对成功也不会写入设备表。
        ctx.retired_threads.push(job.thread);
        ctx.update(|s| {
            s.pairing.joining = false;
            s.pairing.join_started = None;
        });
        if announce {
            crate::log::log("已取消输入配对码的等待");
        }
    } else {
        ctx.update(|s| {
            s.pairing.joining = false;
            s.pairing.join_started = None;
        });
    }
}

fn after_paired(ctx: &mut Ctx, name: String, did: String) {
    let short = devices::short_did(&did);
    set_pair_message(ctx, format!("已与「{name}」配对完成"), true);
    crate::log::log(format!("P2P 设备配对成功：{name}（{short}）"));
    refresh_peers(ctx);
    if ctx.enabled && ctx.node.is_none() && ctx.watcher.is_none() {
        // 之前没有已配对设备所以没起节点；现在有设备了，按已保存的开关立即拉起
        let _ = start_node(ctx);
    }
}

fn handle_set_enabled(ctx: &mut Ctx, enabled: bool) {
    if ctx.enabled == enabled {
        if enabled && ctx.node.is_none() && ctx.watcher.is_none() {
            // 保存同一份配置时允许重试启动（例如上次启动失败、端口后来腾出来了）
            match ensure_store(ctx) {
                Ok(store) => {
                    if store.all().is_empty() {
                        if ctx.snapshot().phase != SyncPhase::Unpaired {
                            ctx.update(|s| s.phase = SyncPhase::Unpaired);
                        }
                    } else {
                        let _ = start_node(ctx);
                    }
                }
                Err(e) => log_startup_failed(ctx, e),
            }
        } else {
            refresh_peers(ctx);
        }
        return;
    }
    ctx.enabled = enabled;
    ctx.update(|s| s.enabled = enabled);
    if enabled {
        crate::log::log("设备互联总开关已打开");
        let _ = start_node(ctx);
    } else {
        cancel_display(ctx, false);
        cancel_join(ctx, false);
        if ctx.node.is_some() || ctx.watcher.is_some() {
            ctx.update(|s| s.phase = SyncPhase::Stopping);
            stop_node(ctx);
        }
        ctx.update(|s| {
            s.phase = SyncPhase::Disabled;
            s.activity = None;
            s.last_error = None;
            s.local_port = None;
            s.listening = false;
            s.connection_interrupted = false;
            s.pairing.display = None;
            s.pairing.joining = false;
            s.pairing.join_started = None;
        });
        refresh_peers(ctx);
        crate::log::log("设备互联已关闭，P2P 后台服务已释放");
    }
}

fn handle_start_display(ctx: &mut Ctx) {
    cancel_display(ctx, false);
    ctx.update(|s| {
        s.pairing.display = None;
        s.pairing.message = None;
    });
    let (identity, peers) = match ensure_pair_deps(ctx) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("配对失败：{e}");
            set_pair_message(ctx, msg.clone(), false);
            crate::log::log(format!("无法开始生成配对码：{e}"));
            return;
        }
    };
    let name = ctx.snapshot().local_name;
    let generation = ctx.next_generation();
    let tx = ctx.cmd_tx.clone();
    let result = pairing::spawn_display(generation, identity, peers, name, move |outcome| {
        let _ = tx.send(CtrlCmd::PairDone {
            generation,
            outcome,
        });
    });
    match result {
        Ok(job) => {
            let view = DisplayView {
                code: job.code.clone(),
                started: job.started,
                port: job.port,
            };
            ctx.display_job = Some(job);
            ctx.update(|s| s.pairing.display = Some(view));
            crate::log::log("已生成 6 位动态配对码，等待手机输入（有效期 60 秒）");
        }
        Err(e) => {
            set_pair_message(ctx, format!("配对失败：{e}"), false);
            crate::log::log(format!("生成配对码失败：{e}"));
        }
    }
}

fn handle_start_join(ctx: &mut Ctx, raw_code: String) {
    if ctx.join_job.is_some() {
        set_pair_message(
            ctx,
            "已有配对正在进行，请等待或先点「取消等待」".into(),
            false,
        );
        return;
    }
    let code = match pairing::normalize_code_input(&raw_code) {
        Ok(code) => code,
        Err(e) => {
            set_pair_message(ctx, e.to_string(), false);
            ctx.update(|s| s.pairing.joining = false);
            return;
        }
    };
    let (identity, peers) = match ensure_pair_deps(ctx) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("配对失败：{e}");
            set_pair_message(ctx, msg, false);
            crate::log::log(format!("无法开始输入配对码配对：{e}"));
            return;
        }
    };
    let name = ctx.snapshot().local_name;
    let generation = ctx.next_generation();
    let tx = ctx.cmd_tx.clone();
    let result = pairing::spawn_join(generation, identity, peers, code, name, move |outcome| {
        let _ = tx.send(CtrlCmd::PairDone {
            generation,
            outcome,
        });
    });
    match result {
        Ok(job) => {
            ctx.join_job = Some(job);
            ctx.update(|s| {
                s.pairing.joining = true;
                s.pairing.join_started = Some(Instant::now());
                s.pairing.message = None;
            });
            crate::log::log("开始输入配对码配对，正在局域网内查找手机…");
        }
        Err(e) => {
            set_pair_message(ctx, format!("配对失败：{e}"), false);
            crate::log::log(format!("启动输入配对码配对失败：{e}"));
        }
    }
}

fn handle_pair_done(ctx: &mut Ctx, generation: u64, outcome: PairOutcome) {
    if ctx
        .display_job
        .as_ref()
        .is_some_and(|job| job.generation == generation)
    {
        let job = ctx.display_job.take().expect("刚检查过存在");
        let _ = job.thread.join();
        ctx.update(|s| s.pairing.display = None);
        match outcome {
            PairOutcome::Paired { name, did } => after_paired(ctx, name, did),
            PairOutcome::Failed { reason, cancelled } => {
                if !cancelled {
                    set_pair_message(ctx, format!("配对失败：{reason}"), false);
                    crate::log::log(format!("P2P 显示端配对失败：{reason}"));
                }
            }
        }
        return;
    }
    if ctx
        .join_job
        .as_ref()
        .is_some_and(|job| job.generation == generation)
    {
        let job = ctx.join_job.take().expect("刚检查过存在");
        let _ = job.thread.join();
        ctx.update(|s| {
            s.pairing.joining = false;
            s.pairing.join_started = None;
        });
        match outcome {
            PairOutcome::Paired { name, did } => {
                ctx.update(|s| s.pairing.message = None);
                after_paired(ctx, name, did);
            }
            PairOutcome::Failed { reason, cancelled } => {
                if !cancelled {
                    set_pair_message(ctx, format!("配对失败：{reason}"), false);
                    crate::log::log(format!("P2P 输入配对码配对失败：{reason}"));
                }
            }
        }
        return;
    }

    // 迟到的结果：用户已取消或已重新生成码。只有「已成功并写入设备表」需要如实反映，
    // 否则设备会静默出现在设备表里、界面却显示离线空列表。
    if let PairOutcome::Paired { name, did } = outcome {
        refresh_peers(ctx);
        if ctx.enabled && ctx.node.is_none() && ctx.watcher.is_none() {
            if let Ok(store) = ensure_store(ctx) {
                if !store.all().is_empty() {
                    let _ = start_node(ctx);
                }
            }
        }
        set_pair_message(ctx, format!("设备「{name}」已完成配对并保存"), true);
        crate::log::log(format!(
            "P2P 配对完成（结果在界面取消/重开后才到达，设备已保存）：{name}（{}）",
            devices::short_did(&did)
        ));
    }
}

fn handle_cancel_join(ctx: &mut Ctx) {
    cancel_join(ctx, true);
}

fn handle_remove_peer(ctx: &mut Ctx, did: String) {
    let store = match ensure_store(ctx) {
        Ok(store) => store,
        Err(e) => {
            set_pair_message(ctx, format!("解除配对失败：{e}"), false);
            return;
        }
    };
    let name = store
        .get(&did)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| devices::short_did(&did));
    match store.remove(&did) {
        Ok(true) => {
            crate::log::log(format!(
                "已解除配对设备：{name}（{}）",
                devices::short_did(&did)
            ));
            set_pair_message(ctx, format!("已解除与「{name}」的配对"), true);
            if ctx.enabled {
                if ctx.node.is_some() || ctx.watcher.is_some() {
                    // Node 没有单独踢掉某台设备的接口：重启节点即可断开旧连接；
                    // 重启后设备表里已没有它，它再来握手会被官方 session_accept 拒绝。
                    ctx.update(|s| s.phase = SyncPhase::Stopping);
                    stop_node(ctx);
                }
                if store.all().is_empty() {
                    ctx.update(|s| {
                        s.phase = SyncPhase::Unpaired;
                        s.activity = None;
                        s.connection_interrupted = false;
                    });
                    refresh_peers(ctx);
                    crate::log::log("已没有已配对设备，P2P 节点不启动");
                } else {
                    let _ = start_node(ctx);
                }
            } else {
                refresh_peers(ctx);
            }
        }
        Ok(false) => set_pair_message(ctx, "该设备已不在配对列表中".into(), false),
        Err(e) => {
            set_pair_message(ctx, format!("解除配对失败：{e}"), false);
            crate::log::log(format!("解除配对失败：{e}"));
        }
    }
}

fn mark_activity(ctx: &Ctx, direction: SyncDirection, at: Instant) {
    ctx.update(|s| {
        s.activity = Some(SyncActivity { at, direction });
        s.last_error = None;
    });
}

fn handle_remote_clipboard(ctx: &mut Ctx, profile: Profile) {
    let local_did = ctx
        .identity
        .as_ref()
        .map(|id| id.did().to_hex())
        .unwrap_or_default();
    let (text, hash) = match check_remote(&profile, &local_did) {
        RemoteCheck::Accept { text, hash } => (text, hash),
        RemoteCheck::IgnoreEcho => return,
        RemoteCheck::Reject(reason) => {
            crate::log::log(format!("P2P：丢弃远端剪贴板条目（{reason}）"));
            return;
        }
    };
    let now = Instant::now();
    if ctx.guard.remote_duplicate(&hash, now) {
        return;
    }
    // 要求先核对系统剪贴板当前内容：相同就什么都不做，既避免重复写入也切断回声。
    if crate::clipboard::read_text().as_deref() == Some(text.as_str()) {
        return;
    }
    match crate::clipboard::write_text(&text) {
        Ok(()) => {
            let seq = unsafe { GetClipboardSequenceNumber() };
            ctx.guard.note_remote_write(&hash, seq, now);
            // 同时登记到共享回声表：WebDAV 渠道的监听线程看到这次写入后不再重复上传
            super::shared_echo::note_engine_write(&hash, seq);
            crate::log::log("P2P：已接收远端剪贴板并写入本机（方向：Android → Windows）");
            mark_activity(ctx, SyncDirection::ToWindows, now);
        }
        Err(e) => {
            crate::log::log(format!("P2P：远端剪贴板写入本机失败：{e}"));
            ctx.update(|s| s.last_error = Some(format!("远端剪贴板写入本机失败：{e}")));
        }
    }
}

fn pump_local(ctx: &mut Ctx) {
    let mut changes = Vec::new();
    if let Some(rx) = &ctx.local_rx {
        while let Ok(change) = rx.try_recv() {
            changes.push(change);
        }
    }
    if changes.is_empty() {
        return;
    }
    let Some(identity) = ctx.identity.as_ref().cloned() else {
        return;
    };
    let did = identity.did().to_hex();
    for change in changes {
        let now = Instant::now();
        // 另一条同步渠道（WebDAV）刚把远端内容写回剪贴板：不要再通过 P2P 发一遍（防重复/循环）
        if super::shared_echo::is_engine_echo(&events::text_hash(&change.text), change.seq, now) {
            continue;
        }
        match ctx.guard.on_local(&change.text, change.seq, now) {
            LocalAction::Send => {
                let profile = Profile::from_text(change.text, Some(did.clone()));
                if !events::profile_fits(&profile) {
                    crate::log::log("P2P：本地剪贴板文本超过官方协议大小上限，跳过本次同步");
                    ctx.update(|s| {
                        s.last_error = Some("本地剪贴板文本过长，超过同步上限，未发送".into());
                    });
                    continue;
                }
                let Some(node) = ctx.node.as_ref() else {
                    continue;
                };
                if node.set_clipboard(profile) {
                    crate::log::log("P2P：本地剪贴板已提交同步（方向：Windows → Android）");
                    if ctx.snapshot().has_online() {
                        mark_activity(ctx, SyncDirection::ToAndroid, now);
                    }
                } else {
                    crate::log::log("P2P：提交本地剪贴板同步失败（节点已关闭）");
                    ctx.update(|s| {
                        s.last_error = Some("P2P 节点已关闭，无法提交剪贴板同步".into());
                    });
                }
            }
            // 自己写回触发的通知 / 同一次复制的重复通知 / 空文本：不发送
            LocalAction::SuppressEcho | LocalAction::SuppressBurst | LocalAction::IgnoreEmpty => {}
        }
    }
}

fn handle_event(ctx: &mut Ctx, event: Event) {
    match event {
        Event::Clipboard(profile) => handle_remote_clipboard(ctx, profile),
        Event::Peer {
            did,
            name,
            connected,
        } => {
            if connected {
                ctx.online_seen = true;
                ctx.update(|s| s.connection_interrupted = false);
                crate::log::log(format!(
                    "P2P 设备已连接：{name}（{}）",
                    devices::short_did(&did)
                ));
            } else {
                crate::log::log(format!(
                    "P2P 设备已断开：{name}（{}）",
                    devices::short_did(&did)
                ));
            }
            refresh_peers(ctx);
            if !connected && ctx.online_seen && !ctx.snapshot().has_online() {
                ctx.update(|s| s.connection_interrupted = true);
            }
        }
        Event::Warning(msg) => {
            crate::log::log(format!("P2P 后台警告：{msg}"));
            ctx.update(|s| s.last_error = Some(msg));
            refresh_peers(ctx);
        }
        Event::Message { .. } => {
            // 第一版只消费剪贴板事件；topic 通用消息留给以后的新功能。
        }
    }
}

fn pump_node_events(ctx: &mut Ctx) {
    let mut events = Vec::new();
    if let Some(node) = &ctx.node {
        while let Some(event) = node.poll_event() {
            events.push(event);
        }
    }
    for event in events {
        handle_event(ctx, event);
    }
}

fn handle_cmd(ctx: &mut Ctx, cmd: CtrlCmd) {
    match cmd {
        CtrlCmd::SetEnabled(enabled) => handle_set_enabled(ctx, enabled),
        CtrlCmd::EnsureIdentity => match ensure_identity(ctx) {
            Ok(_) => {
                if let Err(e) = ensure_store(ctx) {
                    ctx.update(|s| s.last_error = Some(format!("配对表不可用：{e}")));
                    crate::log::log(format!("P2P 配对表不可用：{e}"));
                }
            }
            Err(e) => {
                crate::log::log(format!("P2P 身份不可用：{e}"));
                ctx.update(|s| s.last_error = Some(e));
            }
        },
        CtrlCmd::StartDisplay => handle_start_display(ctx),
        CtrlCmd::CancelDisplay => cancel_display(ctx, true),
        CtrlCmd::StartJoin { raw_code } => handle_start_join(ctx, raw_code),
        CtrlCmd::CancelJoin => handle_cancel_join(ctx),
        CtrlCmd::RemovePeer { did } => handle_remove_peer(ctx, did),
        CtrlCmd::PairDone {
            generation,
            outcome,
        } => handle_pair_done(ctx, generation, outcome),
        CtrlCmd::Shutdown { .. } => {
            // 由调用循环统一处理，确保返回并发送确认
        }
    }
}

fn shutdown_service(ctx: &mut Ctx) {
    let had = ctx.node.is_some()
        || ctx.watcher.is_some()
        || ctx.display_job.is_some()
        || ctx.join_job.is_some()
        || !ctx.retired_threads.is_empty();
    if let Some(job) = ctx.display_job.take() {
        job.stop.cancel();
        let _ = job.thread.join();
    }
    if let Some(job) = ctx.join_job.take() {
        job.cancel.store(true, Ordering::SeqCst);
        ctx.retired_threads.push(job.thread);
    }
    if ctx.node.is_some() || ctx.watcher.is_some() {
        ctx.update(|s| s.phase = SyncPhase::Stopping);
        stop_node(ctx);
    }
    // 给已取消的配对线程（显示端 ≤1 秒、输入端分片 ≤2 秒）留有限收尾时间；
    // 设备表代理已拒绝取消后的写入，超时仍未退出就分离，绝不无限卡住退出。
    let deadline = Instant::now() + Duration::from_secs(4);
    for handle in ctx.retired_threads.drain(..) {
        while !handle.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        if handle.is_finished() {
            let _ = handle.join();
        } else {
            crate::log::log("P2P 配对线程仍在收尾，已分离（取消后的设备写入已被拦截）");
            drop(handle);
        }
    }
    ctx.update(|s| {
        s.phase = SyncPhase::Disabled;
        s.enabled = false;
        s.activity = None;
        s.local_port = None;
        s.listening = false;
        s.connection_interrupted = false;
        s.pairing.display = None;
        s.pairing.joining = false;
        s.pairing.join_started = None;
    });
    refresh_peers(ctx);
    if had {
        crate::log::log("P2P 后台服务已关闭");
    }
}

/// 回收已经退出的取消线程句柄（不阻塞协调线程）。
fn reap_retired(ctx: &mut Ctx) {
    if ctx.retired_threads.is_empty() {
        return;
    }
    let handles = std::mem::take(&mut ctx.retired_threads);
    for handle in handles {
        if handle.is_finished() {
            let _ = handle.join();
        } else {
            ctx.retired_threads.push(handle);
        }
    }
}

fn coordinator(
    snapshot: Arc<Mutex<SyncSnapshot>>,
    rx: Receiver<CtrlCmd>,
    cmd_tx: Sender<CtrlCmd>,
    p2p_dir: Option<PathBuf>,
    initial_enabled: bool,
) {
    let mut ctx = Ctx {
        snapshot,
        cmd_tx,
        p2p_dir,
        enabled: false,
        identity: None,
        store: None,
        node: None,
        watcher: None,
        local_rx: None,
        guard: EchoGuard::new(),
        generation: 0,
        display_job: None,
        join_job: None,
        retired_threads: Vec::new(),
        online_seen: false,
        last_refresh: Instant::now(),
    };
    if initial_enabled {
        handle_set_enabled(&mut ctx, true);
    }

    loop {
        reap_retired(&mut ctx);
        if ctx.node.is_some() {
            let mut shutdown = false;
            loop {
                match rx.try_recv() {
                    Ok(CtrlCmd::Shutdown { ack }) => {
                        shutdown_service(&mut ctx);
                        let _ = ack.send(());
                        shutdown = true;
                        break;
                    }
                    Ok(cmd) => handle_cmd(&mut ctx, cmd),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        shutdown_service(&mut ctx);
                        return;
                    }
                }
            }
            if shutdown {
                return;
            }
            if ctx.node.is_none() {
                continue;
            }

            pump_local(&mut ctx);

            if ctx.node.is_some() {
                let event = ctx
                    .node
                    .as_ref()
                    .and_then(|node| node.wait_event(WAIT_SLICE));
                if let Some(event) = event {
                    handle_event(&mut ctx, event);
                }
                pump_node_events(&mut ctx);
            }

            if ctx.last_refresh.elapsed() >= SNAPSHOT_REFRESH {
                ctx.last_refresh = Instant::now();
                refresh_peers(&ctx);
            }
        } else {
            // 有取消线程正在收尾时短暂轮询以便及时回收；平时阻塞等命令，零 CPU 占用。
            if ctx.retired_threads.is_empty() {
                match rx.recv() {
                    Ok(CtrlCmd::Shutdown { ack }) => {
                        shutdown_service(&mut ctx);
                        let _ = ack.send(());
                        return;
                    }
                    Ok(cmd) => handle_cmd(&mut ctx, cmd),
                    Err(_) => {
                        shutdown_service(&mut ctx);
                        return;
                    }
                }
            } else {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(CtrlCmd::Shutdown { ack }) => {
                        shutdown_service(&mut ctx);
                        let _ = ack.send(());
                        return;
                    }
                    Ok(cmd) => handle_cmd(&mut ctx, cmd),
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        shutdown_service(&mut ctx);
                        return;
                    }
                }
            }
            ctx.last_refresh = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "bbvoxi-p2p-ctl-{}-{}-{tag}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ))
    }

    fn wait_until(
        sync: &ClipboardSync,
        timeout: Duration,
        pred: impl Fn(&SyncSnapshot) -> bool,
    ) -> SyncSnapshot {
        let deadline = Instant::now() + timeout;
        loop {
            let snapshot = sync.snapshot();
            if pred(&snapshot) {
                return snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "等待后台状态超时，当前快照：{snapshot:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 无界面跑一遍真实协调线程：默认关闭不启动服务；只有身份、没有已配对设备时
    /// 不启动 Node/监听；生成 6 位配对码并在后台等待；取消后状态清空；退出能收尾。
    ///
    /// 全程不碰真实剪贴板（没有配对设备，监听线程不会启动），也不写真实用户目录。
    #[test]
    fn 协调线程可无设备启用并生成取消配对码且能关闭() {
        let dir = temp_dir("lifecycle");
        let sync = ClipboardSync::new_for_test(false, dir.clone());
        let s = sync.snapshot();
        assert_eq!(s.phase, SyncPhase::Disabled);
        assert!(!s.listening);

        sync.request_identity();
        let s = wait_until(&sync, Duration::from_secs(5), |s| s.local_did.is_some());
        let did = s.local_did.clone().unwrap();
        assert_eq!(did.len(), 32);
        assert!(
            dir.join("identity.bin").exists(),
            "应通过官方接口生成身份文件"
        );

        // 打开总开关但没有已配对设备：不启动 Node、不监听任何端口
        sync.set_enabled(true);
        let s = wait_until(&sync, Duration::from_secs(5), |s| {
            s.phase == SyncPhase::Unpaired
        });
        assert!(s.enabled);
        assert!(!s.listening);
        assert!(s.local_port.is_none());
        assert!(s.peers.is_empty());
        assert!(s.local_did.is_some());

        // 配对方式 A：生成配对码，后台线程阻塞等待（不阻塞 UI/调用方）
        sync.start_display();
        let s = wait_until(&sync, Duration::from_secs(5), |s| {
            s.pairing.display.is_some()
        });
        let display = s.pairing.display.clone().unwrap();
        let digits: String = display
            .code
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect();
        assert_eq!(digits.len(), 6, "配对码应为 6 位数字");
        assert!(display.code.contains(' '), "配对码应分组显示");
        assert!(display.port >= xime_p2p::PAIR_PORT);

        // 取消显示端等待：界面立刻回到没有配对码的状态
        sync.cancel_display();
        let s = wait_until(&sync, Duration::from_secs(5), |s| {
            s.pairing.display.is_none()
        });
        assert_eq!(s.phase, SyncPhase::Unpaired);

        // 非法配对码输入只给出格式提示，不启动等待
        sync.start_join("abc".into());
        let s = wait_until(&sync, Duration::from_secs(5), |s| {
            s.pairing.message.is_some()
        });
        let msg = s.pairing.message.clone().unwrap();
        assert!(!msg.ok);
        assert!(!s.pairing.joining);

        // 关闭总开关：释放为服务准备的状态并回到 Disabled
        sync.set_enabled(false);
        let s = wait_until(&sync, Duration::from_secs(5), |s| {
            s.phase == SyncPhase::Disabled
        });
        assert!(!s.enabled);
        assert!(s.pairing.display.is_none());
        assert!(!s.pairing.joining);

        sync.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 配对表损坏时启动必须失败并显示真实原因，不能悄悄当成空表覆盖原文件。
    #[test]
    fn 配对表损坏时启用失败且原文件保持不变() {
        let dir = temp_dir("corrupt");
        std::fs::create_dir_all(&dir).unwrap();
        let peers = dir.join("peers.json");
        std::fs::write(&peers, b"{ not json").unwrap();

        let sync = ClipboardSync::new_for_test(true, dir.clone());
        let s = wait_until(&sync, Duration::from_secs(5), |s| {
            matches!(s.phase, SyncPhase::Failed(_))
        });
        match &s.phase {
            SyncPhase::Failed(reason) => {
                assert!(reason.contains("已配对设备表不可用"), "原因：{reason}");
                assert!(reason.contains("解析失败"), "原因：{reason}");
            }
            other => panic!("应进入失败状态，实际：{other:?}"),
        }
        assert!(!s.listening);
        assert_eq!(std::fs::read(&peers).unwrap(), b"{ not json");

        sync.set_enabled(false);
        wait_until(&sync, Duration::from_secs(5), |s| {
            s.phase == SyncPhase::Disabled
        });
        sync.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 输入端（官方 join 自动发现等待）可以取消并重新发起；取消后不会留下配对设备，
    /// 退出时能在有限时间内回收分片 join 线程（最长约 2 秒一片）。
    #[test]
    fn 输入配对码等待可取消并重新发起且退出能收尾() {
        let dir = temp_dir("join-cancel");
        let sync = ClipboardSync::new_for_test(false, dir.clone());
        sync.start_join("482719".into());
        let s = wait_until(&sync, Duration::from_secs(5), |s| s.pairing.joining);
        assert!(s.pairing.message.is_none());

        // 取消：界面立即结束等待；后台线程最多一片（2 秒）内退出
        sync.cancel_join();
        let s = wait_until(&sync, Duration::from_secs(5), |s| !s.pairing.joining);
        assert!(s.peers.is_empty(), "取消配对不能写入设备");

        // 立刻重新发起另一次配对失败或继续等待都正常，不因端口残留而卡死界面
        sync.start_join("654321".into());
        let s = wait_until(&sync, Duration::from_secs(5), |s| s.pairing.joining);
        assert!(s.pairing.message.is_none());
        sync.cancel_join();
        wait_until(&sync, Duration::from_secs(5), |s| !s.pairing.joining);

        sync.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 无界面回环集成测试：Windows 侧用本模块生成配对码并有后台线程等待，另一份
    /// 独立身份通过官方 `join_at` 走真实 TCP + SPAKE2 + 身份交换（仅本机回环，不碰手机
    /// 也不碰系统剪贴板）。验证：配对成功、写入我们的 peers.json、自动拉起 Node 监听、
    /// 解除配对后停止监听且旧设备从设备表移除。
    #[test]
    fn 回环配对成功会保存设备并拉起节点_解除后停止监听() {
        let win_dir = temp_dir("pair-win");
        let phone_dir = temp_dir("pair-phone");
        let sync = ClipboardSync::new_for_test(false, win_dir.clone());
        sync.request_identity();
        let s = wait_until(&sync, Duration::from_secs(5), |s| s.local_did.is_some());
        let win_did = s.local_did.clone().unwrap();

        // 还没有设备：启用后处于「设备未配对」，不监听
        sync.set_enabled(true);
        wait_until(&sync, Duration::from_secs(5), |s| {
            s.phase == SyncPhase::Unpaired
        });

        // 电脑生成配对码，后台等待
        sync.start_display();
        let s = wait_until(&sync, Duration::from_secs(5), |s| {
            s.pairing.display.is_some()
        });
        let display = s.pairing.display.clone().unwrap();

        // 另一份完全独立的身份充当「手机」，直连本机回环端口完成官方配对协议
        std::fs::create_dir_all(&phone_dir).unwrap();
        let phone_identity = xime_p2p::load_or_create_identity(&phone_dir).unwrap();
        let phone_did = phone_identity.did().to_hex();
        let phone_book: Arc<dyn PeerBook> = Arc::new(xime_p2p::MemoryPeerBook::new());
        let joined = xime_p2p::join_at(
            Arc::clone(&phone_identity),
            phone_book,
            &display.code,
            "测试手机",
            std::net::SocketAddr::from(([127, 0, 0, 1], display.port)),
            Duration::from_secs(10),
        )
        .expect("回环配对应成功");
        assert_eq!(joined.did().to_hex(), win_did, "手机拿到的应是电脑身份");

        // 协调线程收到配对结果：设备列表出现手机，并自动启动 Node 开始监听
        let s = wait_until(&sync, Duration::from_secs(10), |s| {
            s.peers.len() == 1
                && s.peers[0].did == phone_did
                && s.phase == SyncPhase::Running
                && s.listening
        });
        assert_eq!(s.peers[0].name, "测试手机");
        assert!(!s.has_online(), "只配对但对方节点未连入时不能假报在线");
        assert!(!s.connection_interrupted);
        let port = s.local_port.expect("运行中应报告真实监听端口");
        assert!(port >= xime_p2p::TCP_PORT);
        assert!(
            s.pairing
                .message
                .as_ref()
                .is_some_and(|m| m.ok && m.text.contains("测试手机")),
            "配对成功提示应来自真实结果"
        );

        // 设备表确实落盘到我们的 p2p/peers.json
        let saved = FilePeerBook::open(win_dir.join("peers.json")).unwrap();
        assert_eq!(saved.all().len(), 1);
        assert_eq!(saved.all()[0].did, phone_did);

        // 解除配对：设备移除、Node 停止、回到「设备未配对」
        sync.remove_peer(phone_did.clone());
        let s = wait_until(&sync, Duration::from_secs(10), |s| {
            s.peers.is_empty() && s.phase == SyncPhase::Unpaired && !s.listening
        });
        assert!(s.local_port.is_none());
        let saved = FilePeerBook::open(win_dir.join("peers.json")).unwrap();
        assert!(saved.all().is_empty(), "解除配对后旧设备不应留在设备表");

        sync.shutdown();
        let _ = std::fs::remove_dir_all(&win_dir);
        let _ = std::fs::remove_dir_all(&phone_dir);
    }

    /// 无界面回环连接测试：用官方 Node 充当已配对手机，经真实 TCP + Noise IK 连到
    /// 本服务启动的 Node。只验证连接状态（不发送剪贴板内容，不碰系统剪贴板）：
    /// 连上后界面快照显示在线；对端关闭后显示连接中断/离线；对端重启后自动重连。
    #[test]
    fn 已配对节点连入与断开重连会如实反映到界面快照() {
        let win_dir = temp_dir("node-win");
        std::fs::create_dir_all(&win_dir).unwrap();
        // 预置 Windows 长期身份，稍后服务从同一文件读取，确保两端信任同一个公钥
        let win_identity = xime_p2p::load_or_create_identity(&win_dir).unwrap();
        let phone_identity = Arc::new(Identity::generate().unwrap());

        // 预置已配对表：Windows 信任手机公钥（模拟配对完成后的 peers.json）
        let book = FilePeerBook::open(win_dir.join("peers.json")).unwrap();
        book.upsert(xime_p2p::PairedPeer::from_public(
            &phone_identity.public("测试手机"),
            None,
        ))
        .unwrap();
        drop(book);

        let sync = ClipboardSync::new_for_test(false, win_dir.clone());
        sync.set_enabled(true);
        let s = wait_until(&sync, Duration::from_secs(8), |s| {
            s.phase == SyncPhase::Running && s.listening && s.local_port.is_some()
        });
        let win_port = s.local_port.unwrap();
        assert_eq!(s.peers.len(), 1);
        assert!(!s.has_online());

        // 手机侧只用内存设备表，记下 Windows 节点地址后由官方 Node 主动拨入
        let phone_book = Arc::new(xime_p2p::MemoryPeerBook::new());
        phone_book
            .upsert(xime_p2p::PairedPeer::from_public(
                &win_identity.public("Windows 电脑"),
                Some(format!("127.0.0.1:{win_port}")),
            ))
            .unwrap();
        let start_phone = || {
            let peers: Arc<dyn PeerBook> = phone_book.clone();
            let mut cfg = NodeConfig::new(Arc::clone(&phone_identity), peers);
            cfg.listen = false;
            cfg.discover = false;
            cfg.port = 0;
            Node::start(cfg).expect("官方测试节点启动失败")
        };

        let phone_node = start_phone();
        let s = wait_until(&sync, Duration::from_secs(10), |s| s.has_online());
        assert_eq!(s.peers[0].state, PeerConnectivity::Online);
        assert!(s.peers[0].since.is_some(), "在线设备应有建连时间");
        assert!(!s.connection_interrupted);
        assert!(
            s.peers[0]
                .last_addr
                .as_deref()
                .is_some_and(|a| a.starts_with("127.0.0.1:")),
            "应记录真实对端地址用于重连"
        );

        // 对端断开：状态必须回到离线并显示连接中断（不能继续假报已连接）
        phone_node.shutdown();
        let s = wait_until(&sync, Duration::from_secs(10), |s| {
            !s.has_online() && s.connection_interrupted
        });
        assert_eq!(s.peers[0].state, PeerConnectivity::Offline);

        // 对端重新上线：官方 Node 按上次地址自动重连，服务清除中断标记
        let phone_node = start_phone();
        let s = wait_until(&sync, Duration::from_secs(10), |s| s.has_online());
        assert_eq!(s.peers[0].state, PeerConnectivity::Online);
        assert!(!s.connection_interrupted);

        phone_node.shutdown();
        sync.shutdown();
        let _ = std::fs::remove_dir_all(&win_dir);
    }
}
