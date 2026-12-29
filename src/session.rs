//! 会话编排：按下开始 → 采集 + 连服务 → 推流 → 松开结束 → 收最终文本 → 打字输出。
//! 独立线程跑 tokio 运行时，UI 线程通过 Shared 快照读取状态。

use eframe::egui;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use crate::asr::{AsrClient, Kind, QwenReuse, ReusableQwenConn};
use crate::config::{Config, Provider};
use crate::history::{self, History};
use crate::perf::{self, Outcome};
use crate::{audio, clipboard, log, typer};

/// 腾讯 Hy-ASR 官方单次实时识别上限 5 分钟（16k 单声道 PCM）。
/// 客户端提前 10 秒收尾并正常取回已识别文本，留出松手发包和服务端定稿的余量。
const TENCENT_MAX_RECORD_SECS: u64 = 290;
/// 持久输入（Toggle）单次最长录音时长：10 分钟自动结束并提示，防止忘停。
const PERSISTENT_MAX_RECORD_SECS: u64 = 600;

/// 本次语音会话的输入模式（会话创建时由按下的快捷键确定，整场不变）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputMode {
    /// 普通语音输入：只识别、永远输出原文、不调用任何业务插件
    #[default]
    Normal,
    /// 插件语音输入：识别完成后交给当前选定的单个文本处理插件处理
    Plugin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cmd {
    /// 按住说话开始（带上会话创建时确定的输入模式）
    Start(InputMode),
    /// 持久输入（Toggle）开始：普通语音，会话线程按最长时长自动结束
    StartPersistent,
    /// 松开结束
    Stop,
    /// 设置页的连通性测试
    Test,
    /// 取消本次录音：丢弃识别结果，并撤销已经实时打进去的预览文字。
    /// 录音中按 Esc 或点悬浮条的取消按钮会发这个指令。
    Cancel,
    /// 启动阶段的子系统失败（目前是全局键盘钩子没装上）。
    ///
    /// 为什么走这条通道：键盘钩子那边不碰界面状态，而会话线程正好拿着 `Shared`，
    /// 由它统一写进快照 —— 托盘图标、状态胶囊、设置窗里的那行字就会一起亮起来，
    /// 而不是"看起来一切正常、按键全都没反应"（报告第 8 条）。
    StartupFailure(String),
}

/// 悬浮条用的轻量活动状态（不包含文字，避免每帧克隆）
#[derive(Clone, Copy, Default)]
pub struct Activity {
    pub recording: bool,
    pub recognizing: bool,
    pub test_mode: bool,
    pub started: Option<Instant>,
    /// 本次会话的输入模式（悬浮条据此用不同波形配色/标记区分插件语音输入）
    pub mode: InputMode,
}

impl Activity {
    pub fn elapsed(&self) -> Duration {
        self.started.map(|t| t.elapsed()).unwrap_or_default()
    }
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub recording: bool,
    /// 麦克风已释放、服务端正在出最终结果（发送结束指令后等最后一包识别结果）。
    /// 界面/托盘据此显示「识别中」而不是「录音中」，同时继续保持测试/重启拦截。
    pub recognizing: bool,
    pub error: Option<String>,
    /// 一次**不算错误**的提示（例如"结果已放进剪贴板"）。
    /// 与 `error` 分开是为了界面上的颜色与托盘提示分开：这类情况不是故障，
    /// 只是这次没能自动输入而已。
    pub notice: Option<String>,
    /// 设置页「测试识别」刚识别出的文字（测试结果不输入、不记历史，
    /// 只通过界面底部的极窄状态行回显）；开新会话时清掉。
    pub test_result: Option<String>,
    pub started: Option<Instant>,
    /// 这是设置页的「测试识别」而不是正常录音：悬浮条不显示，结果也不外打
    pub test_mode: bool,
    /// 本次会话的输入模式（会话创建时确定、整场不变）
    pub mode: InputMode,
    /// 插件语音输入已识别完、正在等选定插件处理结果（界面显示通用「插件处理中」）
    pub plugin_processing: bool,
    /// 正在录音时实际打开的麦克风信息（性能统计页的麦克风诊断读它）
    pub mic_active: Option<audio::MicInfo>,
    /// 最近一次麦克风启动失败 / 采集中异常（诊断显示用，下次成功开录或手动刷新时清掉）
    pub mic_fault: Option<audio::MicFault>,
}

pub struct Shared {
    inner: Mutex<Snapshot>,
    ctx: egui::Context,
    /// 实时音量（RMS，存 f32 位）：音频回调写、悬浮条读
    level: Arc<AtomicU32>,
    /// 本次会话是否还活着（录音中或松手后等最终结果）的原子镜像：
    /// 给键盘钩子判断「按 Esc 要不要取消」用（钩子里不能抢锁）
    recording_flag: Arc<AtomicBool>,
    /// 最近一次会话是不是被用户取消（Esc）结束的：悬浮条据此决定播不播快速淡出，
    /// 不能只凭“上一帧看到在录音、这一帧没了”误把正常快速完成当取消。
    cancelled: AtomicBool,
    /// 识别历史记录（时间/耗时/文字），正式识别成功时由会话线程追加
    history: Arc<History>,
    /// 性能统计（按服务商+模型的使用时长/单价费用、识别成功率、响应时间、最近失败）
    perf: Arc<crate::perf::Perf>,
    /// 按需启动的单个后台写盘线程（历史 + 性能统计共用，信号自动合并）
    persist_worker: Mutex<Option<PersistWorker>>,
}

struct PersistWorker {
    tx: Option<std::sync::mpsc::SyncSender<()>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for PersistWorker {
    fn drop(&mut self) {
        // 关闭信号通道，让后台线程把最后一批写完再退出，并等它真正收工。
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // 正常析构（含单测）时兜底落盘；正式版退出走 main.rs 的显式 flush。
        self.flush_persistence();
        let worker = self
            .persist_worker
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(worker);
    }
}

impl Shared {
    /// 只带内存历史/性能统计的实例（单测用：不读也不写主人真实的 history.json、perf.json）
    #[cfg(test)]
    pub fn new(ctx: egui::Context) -> Self {
        Self::with_storage(ctx, History::memory(), crate::perf::Perf::memory())
    }

    /// 正式运行用的实例：历史与性能统计各自从配置目录加载并持久化
    pub fn with_storage(ctx: egui::Context, history: History, perf: crate::perf::Perf) -> Self {
        Self {
            inner: Mutex::new(Snapshot::default()),
            ctx,
            level: Arc::new(AtomicU32::new(0f32.to_bits())),
            recording_flag: Arc::new(AtomicBool::new(false)),
            cancelled: AtomicBool::new(false),
            history: Arc::new(history),
            perf: Arc::new(perf),
            persist_worker: Mutex::new(None),
        }
    }

    /// 识别历史（设置页「历史记录」列表读它，识别成功时会话线程往里写）
    pub fn history(&self) -> &History {
        self.history.as_ref()
    }

    /// 性能统计（v1.9.0：性能统计页读它；会话线程记账、界面改单价都走它）
    pub fn perf(&self) -> &crate::perf::Perf {
        self.perf.as_ref()
    }

    fn flush_dirty_stores(&self) {
        if let Err(e) = self.history.flush_dirty() {
            log::log(format!("后台保存历史记录失败：{e}"));
        }
        if let Err(e) = self.perf.flush_dirty() {
            log::log(format!("后台保存性能统计失败：{e}"));
        }
    }

    /// 通知后台写盘线程：内存里已有新改动，尽快落盘。
    /// 信号通道容量为 1，满了就说明已有一次待写盘的通知，不用重复排队（线程会写最新内存）。
    fn notify_persistence(&self) {
        let mut guard = self
            .persist_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let history = Arc::clone(&self.history);
            let perf = Arc::clone(&self.perf);
            let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
            let spawned = std::thread::Builder::new()
                .name("bbvoxi-persist".into())
                .spawn(move || {
                    while rx.recv().is_ok() {
                        if let Err(e) = history.flush_dirty() {
                            log::log(format!("后台保存历史记录失败：{e}"));
                        }
                        if let Err(e) = perf.flush_dirty() {
                            log::log(format!("后台保存性能统计失败：{e}"));
                        }
                    }
                    // 通道关闭前可能刚有新改动，退出前再补一次。
                    if let Err(e) = history.flush_dirty() {
                        log::log(format!("后台保存历史记录失败：{e}"));
                    }
                    if let Err(e) = perf.flush_dirty() {
                        log::log(format!("后台保存性能统计失败：{e}"));
                    }
                });
            match spawned {
                Ok(handle) => {
                    *guard = Some(PersistWorker {
                        tx: Some(tx),
                        handle: Some(handle),
                    });
                }
                Err(e) => {
                    log::log(format!("启动后台写盘线程失败：{e}，改为同步写盘"));
                    drop(guard);
                    self.flush_dirty_stores();
                    return;
                }
            }
        }
        let mut dead = false;
        if let Some(worker) = guard.as_ref() {
            match worker.tx.as_ref() {
                Some(tx) => match tx.try_send(()) {
                    Ok(()) | Err(std::sync::mpsc::TrySendError::Full(())) => {}
                    Err(std::sync::mpsc::TrySendError::Disconnected(())) => dead = true,
                },
                None => dead = true,
            }
        } else {
            dead = true;
        }
        if dead {
            *guard = None;
        }
        drop(guard);
        if dead {
            self.flush_dirty_stores();
        }
    }

    /// 退出前/测试用：把尚未落盘的历史与统计同步写完，返回后磁盘与内存一致。
    pub fn flush_persistence(&self) {
        self.flush_dirty_stores();
    }

    /// 记录一条历史：先更新内存（界面立刻可见），磁盘交给后台线程。
    pub fn record_history(&self, at: String, duration: Duration, text: String) {
        if self.history.record_queued(at, duration, text) {
            self.notify_persistence();
        }
    }

    /// 清掉最近一次麦克风故障标记（性能统计页点「刷新」或成功开录时调用）
    pub fn clear_mic_fault(&self) {
        if self.snapshot().mic_fault.is_some() {
            self.update(|s| s.mic_fault = None);
        }
    }

    /// 测试专用：直接写入实时音量，验证性能统计页的输入音量显示
    #[cfg(test)]
    pub fn set_level_for_test(&self, rms: f32) {
        self.level.store(rms.to_bits(), Ordering::Relaxed);
    }

    /// 只请求重绘：统计/历史由会话线程更新，界面靠这一下立刻刷新
    pub fn repaint(&self) {
        self.ctx.request_repaint();
    }

    /// 实时音量发布位置（交给 `audio::start` 写）
    pub fn level_arc(&self) -> Arc<AtomicU32> {
        self.level.clone()
    }

    pub fn reset_level(&self) {
        self.level.store(0f32.to_bits(), Ordering::Relaxed);
    }

    /// 最近一次发布的音量 RMS（0~1）
    pub fn level_now(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// 悬浮条每帧要读的轻量状态：一次加锁只抄几个 Copy 字段，不克隆整条文本/提示，
    /// 避免 30fps 动画每帧产生内存分配。
    pub fn activity(&self) -> Activity {
        let s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Activity {
            recording: s.recording,
            recognizing: s.recognizing,
            test_mode: s.test_mode,
            started: s.started,
            mode: s.mode,
        }
    }

    /// 是否正在录音的原子镜像（给键盘钩子读）
    pub fn recording_flag(&self) -> Arc<AtomicBool> {
        self.recording_flag.clone()
    }

    /// 标记本次会话已被用户取消（Esc）
    pub fn mark_cancelled(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    /// 取走并清掉“刚被用户取消”的标记
    pub fn take_cancelled(&self) -> bool {
        self.cancelled.swap(false, Ordering::AcqRel)
    }

    pub fn snapshot(&self) -> Snapshot {
        // 锁中毒（上一次拿锁的线程 panic 了）时也把里面的数据取回去，
        // **不能**退回默认值：中毒标记一旦置上就永不清除，退回默认值等于界面从
        // 此永远显示"没在录音、没文本、没错误"—— 打字照常、界面全空，最难查。
        // （`update` 那边遇中毒是同一种处理，并会记一条日志。）
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut Snapshot)) {
        // 锁中毒（上一次拿锁的线程 panic 了）时也把里面的数据取回来继续更新，
        // 并记一条日志。以前是静默 `return` —— 界面会毫无反应，主人根本不知道
        // 出了什么事，且此后所有状态更新都悄悄失效。
        let mut guard = self.inner.lock().unwrap_or_else(|e| {
            log::log("界面状态锁已中毒，取回其中的数据继续更新");
            e.into_inner()
        });
        f(&mut guard);
        self.recording_flag
            .store(guard.recording || guard.recognizing, Ordering::Relaxed);
        self.ctx.request_repaint();
    }

    /// 把设置窗收起来（录音时用，让焦点回到用户正在用的程序，
    /// 否则打出来的字会落到我们自己的窗口上）
    pub fn hide_settings(&self) {
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    /// 结果改走剪贴板时**只提示、不弹窗**。
    ///
    /// 之前这里是把设置窗顶到最前面（`ViewportCommand::Visible(true)`），理由是
    /// "主人得看得见这句话"。可主人此刻正在别的程序里干活：窗口自己跳出来既打断他，
    /// 又会被当成"软件乱弹"（他报的就是这个）。所以提示换到不打扰的地方：
    /// 托盘图标与悬浮文字（见 `main.rs::sync_tray`）、窗口里的那行字（他愿意看时
    /// 再看）、以及日志。文字放在 `notice` 而不是 `error`：这不是故障。
    pub fn notice(&self, message: impl Into<String>) {
        let message = message.into();
        log::log(format!("提示（不弹窗）：{message}"));
        self.update(|s| {
            s.notice = Some(message);
        });
    }

    /// 一次会话开始时的状态复位。抽成方法而不是就地写一段 `update`：
    /// 这样"上一次的提示要退场"这条契约可以在单测里直接钉住。
    ///
    /// `started` 特意留空：计时要从**麦克风已开、服务已连上**那一刻起算
    /// （见 `run_session` 里把 started 与 test_limit 对齐的说明），在会话开头
    /// 就算时间会把连接耗时吃进那 5 秒测试时限里。
    /// 一次会话开始时的状态复位（默认普通模式；正式路径走 [`Self::begin_session_with_mode`]）。
    #[cfg(test)]
    pub fn begin_session(&self) {
        self.begin_session_with_mode(InputMode::Normal);
    }

    /// 同 [`Self::begin_session`]，但由会话创建时的快捷键确定输入模式（整场会话不变）。
    pub fn begin_session_with_mode(&self, mode: InputMode) {
        self.cancelled.store(false, Ordering::Release);
        self.reset_level();
        self.update(|s| {
            s.recording = true;
            s.recognizing = false;
            s.error = None;
            // 上一次留下的"结果已放进剪贴板"提示这时就该退场了：
            // 它挂着的意义是"主人还没去粘贴"，而不是长期状态
            s.notice = None;
            s.test_result = None;
            s.started = None;
            s.test_mode = false;
            s.mode = mode;
            s.plugin_processing = false;
            s.mic_active = None;
        });
    }

    fn fail(&self, message: impl Into<String>) {
        let message = message.into();
        log::log(format!("会话失败：{message}"));
        self.update(|s| {
            s.recording = false;
            s.recognizing = false;
            s.plugin_processing = false;
            s.mic_active = None;
            // 测试识别在开麦克风/连服务那一步就失败时走的就是这里：
            // 不复位的话快照会长期停在"测试模式"，之后按它判断的代码都会走偏。
            s.test_mode = false;
            s.error = Some(message);
        });
    }

    /// 只报错，不动录音状态。
    /// 实时输入失败时用这个：录音还在继续，界面不该显示成"没在录音"。
    pub fn report(&self, message: impl Into<String>) {
        let message = message.into();
        log::log(format!("提示：{message}"));
        self.update(|s| {
            s.error = Some(message);
        });
    }
}

/// 后台识别线程起不来时的那句话（线程建不起来 / 运行时建不起来，两条路共用）。
///
/// 抽出来是为了能单测：这条上报影响主人的判断（是不是软件坏了、要不要重启），
/// 措辞和"必须真的写进界面状态"这两件事都值得钉住。
fn report_session_start_failure(shared: &Shared, why: impl std::fmt::Display) {
    let msg = format!("后台识别线程启动失败（{why}）：快捷键不会有任何反应，请重启程序");
    log::log(&msg);
    shared.fail(msg);
}

/// 启动会话线程，返回命令发送端。
///
/// 线程（或它内部的 tokio 运行时）起不来时，**界面必须看得见**：这条链一断，
/// 之后按快捷键、点测试、托盘命令全都石沉大海，而窗口一切正常 ——
/// 主人只会觉得"这软件坏了，按了没反应"（报告第 2 条：静默死亡）。
pub fn spawn(
    cfg: Arc<Mutex<Config>>,
    shared: Arc<Shared>,
    plugins: Option<crate::plugins::PluginManager>,
) -> UnboundedSender<Cmd> {
    let (tx, rx) = unbounded_channel();
    let sender = tx.clone();
    let for_thread = shared.clone();
    let spawned = std::thread::Builder::new()
        .name("bbvoxi-session".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    // 线程起来了、运行时建不出来：同样是"按什么键都没反应"，
                    // 一样要报到界面上（这里还拿着 shared，能直接写进快照）
                    report_session_start_failure(&for_thread, e);
                    return;
                }
            };
            runtime.block_on(worker(cfg, for_thread, plugins, rx));
        });
    if let Err(e) = spawned {
        // 线程都没起来：发送端照旧返回（App 的结构不用改），但消息已经没人收了 ——
        // 必须让主人看见，而不是只写进日志
        report_session_start_failure(&shared, e);
    }
    sender
}

async fn worker(
    cfg: Arc<Mutex<Config>>,
    shared: Arc<Shared>,
    plugins: Option<crate::plugins::PluginManager>,
    mut rx: UnboundedReceiver<Cmd>,
) {
    use futures_util::FutureExt;
    // 千问单条空闲 WebSocket 的复用槽（仅保存在本 worker 内，无全局池/额外线程）。
    let mut reusable_qwen: Option<ReusableQwenConn> = None;
    while let Some(cmd) = rx.recv().await {
        // 即便某次识别过程中出现意料外的 panic，也只结束这一次会话，
        // 常驻程序继续活着并把错误显示给用户（不要整个进程消失）
        let outcome = std::panic::AssertUnwindSafe(async {
            match cmd {
                Cmd::Start(mode) => {
                    // 「谁按了快捷键」这类日志记在这里、而不是键盘钩子里：
                    // 低级键盘钩子必须毫秒级返回，里面做文件 I/O 一旦卡住（杀软、
                    // 磁盘忙），Windows 会**悄悄**把钩子摘掉 —— 表现就是"快捷键突然
                    // 全都没反应、Win 键开始乱弹开始菜单"，而且日志里什么都没有。
                    log::log(match mode {
                        InputMode::Normal => "开始录音（收到普通语音启动指令）",
                        InputMode::Plugin => "开始录音（收到插件语音启动指令）",
                    });
                    run_session(
                        &cfg,
                        &shared,
                        plugins.as_ref(),
                        &mut rx,
                        &mut reusable_qwen,
                        SessionKind::Voice(mode),
                    )
                    .await
                }
                Cmd::StartPersistent => {
                    log::log("开始录音（收到持久输入启动指令）");
                    run_session(
                        &cfg,
                        &shared,
                        plugins.as_ref(),
                        &mut rx,
                        &mut reusable_qwen,
                        SessionKind::Persistent,
                    )
                    .await
                }
                Cmd::Test => {
                    log::log("测试识别（设置窗）");
                    run_session(
                        &cfg,
                        &shared,
                        plugins.as_ref(),
                        &mut rx,
                        &mut reusable_qwen,
                        SessionKind::Test,
                    )
                    .await
                }
                // 空闲时收到 Stop 忽略即可（录音中的 Stop 由 run_session 自己的
                // 循环收走，不会落到这里）
                Cmd::Stop => log::log("结束录音指令（当前没在录音，已忽略）"),
                Cmd::Cancel => log::log("取消录音指令（当前没在录音，已忽略）"),
                // 启动阶段的子系统失败（比如全局键盘钩子没装上）：写进界面状态 ——
                // 托盘图标、状态胶囊、设置窗里的那行字会一起亮起来，主人不用猜
                // "为什么按快捷键没反应"（报告第 8 条）。上报方已经记过日志，这里不重复记。
                Cmd::StartupFailure(msg) => shared.fail(msg),
            }
        })
        .catch_unwind()
        .await;

        if outcome.is_err() {
            shared.fail("识别过程出现异常，请重试（详情见日志）");
        }
    }
}

/// 本次会话种类：设置页测试识别，或正式语音输入（带创建时确定的输入模式）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionKind {
    Voice(InputMode),
    /// 持久输入（Toggle）：普通语音；到最长时长自动收尾，防忘停
    Persistent,
    Test,
}

impl SessionKind {
    fn is_test(self) -> bool {
        matches!(self, SessionKind::Test)
    }

    fn is_persistent(self) -> bool {
        matches!(self, SessionKind::Persistent)
    }
}

async fn run_session(
    cfg: &Arc<Mutex<Config>>,
    shared: &Arc<Shared>,
    plugins: Option<&crate::plugins::PluginManager>,
    rx: &mut UnboundedReceiver<Cmd>,
    reusable_qwen: &mut Option<ReusableQwenConn>,
    kind: SessionKind,
) {
    let test = kind.is_test();
    let persistent = kind.is_persistent();
    let mode = match kind {
        SessionKind::Voice(m) => m,
        SessionKind::Persistent | SessionKind::Test => InputMode::Normal,
    };
    // 锁中毒（上一次拿锁的线程 panic 了）不能让会话静默失败：把里面的配置
    // 取回来继续用，并记一条日志，好让主人知道出了点异常。
    let cfg = cfg
        .lock()
        .unwrap_or_else(|e| {
            log::log("配置锁已中毒，取回其中的数据继续");
            e.into_inner()
        })
        .clone();

    // 上一次测试识别的结果从这一刻起就过时了：即使这次在凭据校验那一步就失败，
    // 底部状态行也不能把旧测试结果接在新错误后面显示。
    shared.update(|s| s.test_result = None);

    // 插件语音输入：先确认快捷键已启用且存在可用的选定文本处理插件；
    // 没有可用插件时明确提示，绝不启动录音、也绝不悄悄退化成普通语音输入。
    if mode == InputMode::Plugin {
        if let Some(msg) = plugin_unavailable_message(&cfg, plugins) {
            log::log(format!("插件语音输入未开始：{msg}"));
            shared.fail(msg);
            discard_tail_commands(rx, shared);
            return;
        }
    }

    if !cfg.credentials_ready() {
        record_perf_session(
            shared,
            &cfg,
            0,
            failure_outcome(&cfg, "请先在设置中填写完整的服务商凭据"),
            None,
            None,
            0,
        );
        shared.fail("请先在设置中填写完整的服务商凭据");
        // 启动失败前主人可能已经又按了开始/停止：不收掉的话 worker 会拿旧指令
        // 立刻再开一次"幽灵会话"，把这次失败提示顶掉。
        discard_tail_commands(rx, shared);
        return;
    }

    // 快捷键/托盘触发的录音：先把设置窗收起来，焦点回到用户的应用，
    // 这样识别结果才会打进光标所在的位置（测试模式保留窗口，方便看结果）
    if !test {
        // 先「咚」一声：主人按下快捷键的瞬间就知道已经开始录音了（测试识别不出声；
        // 开关关闭或音量为 0 时 sound 自己会静音）
        crate::sound::start(cfg.options.sound_enabled, cfg.options.sound_volume);
        shared.hide_settings();
    }

    shared.begin_session_with_mode(mode);
    // 测试识别的标志要立刻置上：它决定悬浮条显不显示，等到连上服务再置的话
    // 测试模式连接期间悬浮条会闪一下
    shared.update(|s| s.test_mode = test);

    // 记住开始时的前台窗口：主人中途切走了，就一个字都别再往新窗口写。
    // 必须在开麦、连服务之前就取好 —— 否则耗时几秒的连接期间主人切到别的窗口，
    // 那个新窗口会被误当成目标，结果直接打进错误的程序里。
    //
    // 取值必须等焦点真的离开本程序（hide_settings 只是投递隐藏请求）；
    // 测试模式不取：它一个字都不注入，设置窗本来就该在最前面。
    let watch = if test {
        None
    } else {
        wait_for_foreign_foreground().await
    };

    // 设置里选的那台麦克风（空 = 跟随系统默认设备）；选的那台不在时，
    // `audio` 会回退系统默认并留下日志，不会让这次录音直接失败。
    // 帧长按服务商选择：豆包用 50ms 帧缩短实时传输等待，千问/腾讯保持 100ms。
    let frame_samples = capture_frame_samples(cfg.provider);
    let frame_pace = audio::frame_duration(frame_samples);
    let mut capture = match audio::start(&cfg.options.mic_device, shared.level_arc(), frame_samples)
    {
        Ok(c) => c,
        Err(e) => {
            let detail = format!("{e:#}");
            // 记录麦克风启动失败（性能统计页的诊断状态要用），下次成功开录时清掉
            shared.update(|s| {
                s.mic_fault = Some(audio::MicFault {
                    kind: audio::MicFaultKind::StartFailed,
                    message: detail.clone(),
                })
            });
            record_perf_session(
                shared,
                &cfg,
                0,
                failure_outcome(&cfg, &detail),
                None,
                None,
                0,
            );
            // `{e:#}` 打出整条因果链：麦克风起不来时真正的原因（被独占、被拔掉、
            // 格式不支持）都在链里，只打最外层那句"打开麦克风输入流失败"等于没说
            shared.fail(detail);
            discard_tail_commands(rx, shared);
            return;
        }
    };
    // 麦克风已经真的打开了：把实际设备信息写进快照供性能统计页展示，并清掉旧故障
    shared.update(|s| {
        s.mic_active = Some(capture.info.clone());
        s.mic_fault = None;
    });

    // 千问「上下文提示词」的原料：最近 5 条已确认输入文本（最新在前，取 5 足够，
    // 实际用几条由设置里的 N 决定）。其他服务商忽略这份列表。
    let recent_texts: Vec<String> = shared
        .history()
        .entries()
        .iter()
        .take(crate::config::QWEN_CONTEXT_RECENT_MAX as usize)
        .map(|e| e.text.clone())
        .collect();
    let mut client =
        match AsrClient::connect_reusing(&cfg, &recent_texts, reusable_qwen.take()).await {
            Ok(c) => c,
            Err(e) => {
                let detail = format!("{e:#}");
                // 连接失败发生在提交任何音频之前：只计失败次数与最近失败原因，不增加使用时长
                record_perf_session(
                    shared,
                    &cfg,
                    0,
                    failure_outcome(&cfg, &detail),
                    None,
                    None,
                    0,
                );
                shared.fail(detail);
                discard_tail_commands(rx, shared);
                return;
            }
        };

    // 实时输入：中间结果一到就写进目标程序（被修正时自动回退重打）。
    // 测试模式用 muted：不只是"关掉实时打字"，而是连收尾都绝不允许注入 ——
    // 「结果只显示在窗口里」是软件对主人的承诺。
    //
    // 插件语音输入不实时输入中间识别结果：避免先打中文预览、再由插件结果整段退格
    // 重打的视觉混杂；最终只输出一次（插件处理结果或回退原文）。
    let mut typer = if test {
        typer::LiveTyper::muted()
    } else if mode == InputMode::Plugin {
        typer::LiveTyper::new(false, watch)
    } else {
        typer::LiveTyper::new(cfg.options.live_typing, watch)
    };

    // 测试识别 5 秒自动结束；普通录音跟着按键走，但腾讯 Hy-ASR 单次最多 5 分钟，
    // 到 290 秒安全线就主动收尾（不能让服务端在 300 秒处直接掐断、丢掉最后结果）。
    //
    // 计时必须从**这一刻**起算（麦克风已开、服务已连上、紧接着提示"请说话"）。
    // 之前是在函数开头就算的，连接耗时会被吃进这 5 秒里 —— 网络慢的时候
    // 主人还没开口就到期了，测试窗里一个字都不会有。
    // 模式在创建会话时已确定（普通/插件），整场不变：`mode` 此后只用于收尾分支。
    let current_mode = mode;
    let _ = current_mode;
    let test_limit = test.then(|| tokio::time::Instant::now() + Duration::from_secs(5));
    // 持久输入没有按住键兜底：最长 10 分钟自动结束并提示，防止忘停一直录音计费。
    let persistent_limit = persistent
        .then(|| tokio::time::Instant::now() + Duration::from_secs(PERSISTENT_MAX_RECORD_SECS));
    let tencent_limit = (cfg.provider == crate::config::Provider::Tencent)
        .then(|| tokio::time::Instant::now() + Duration::from_secs(TENCENT_MAX_RECORD_SECS));

    // 界面上的计时也从这个时刻起算，和上面那 5 秒同一个起跑线：
    // 否则测试窗口会显示"录音中 00:07"却只录了 5 秒，看着像坏了。
    let recording_start = Instant::now();
    shared.update(|s| s.started = Some(recording_start));

    // 会话是不是中途失败的。**失败不能直接 return** —— 那会跳过"给服务端发结束
    // 指令、松手后等最终结果的窗口、发关闭帧"三件事，而服务端很可能已经把主人
    // 说的那句定稿了：结果取不回来，主人手里只剩半句中间结果（报告第 1 条）。
    // 所以失败只记原因、跳出循环，
    // 收尾走**和正常路径完全相同**的那一套。
    let mut failure: Option<String> = None;
    // 推流那一步失败的标志：链路本身已经不可信，后面再发结束帧只会白等一个超时
    let mut link_broken = false;
    // 用户按 Esc / 点悬浮条取消：丢弃这次结果，并撤销已实时打进去的预览文字
    let mut cancelled = false;
    // 性能统计用：只累计**真正成功发给服务商**的 16kHz 单声道 PCM 样本数。
    // 等待连接、等待最终结果的时间都不算音频使用时长。
    let mut sent_samples: u64 = 0;
    // 首次有效结果响应时间：从本次识别开始到第一个有效识别结果返回
    let mut first_response: Option<Duration> = None;
    // 最终结果响应时间：从发结束指令到服务端明确收尾
    let mut final_response: Option<Duration> = None;

    // 已经处理、但还没打到屏幕上的最新文本。连续的中间结果先攒在这里，
    // 等当前已排队的识别消息全部消化后只同步一次。
    let mut pending_live: Option<String> = None;
    loop {
        tokio::select! {
            // 控制指令优先：松开/取消不能被中间结果合并或网络写入拖后。
            biased;
            cmd = rx.recv() => match cmd {
                // 松开快捷键 = 结束录音
                Some(Cmd::Stop) => {
                    log::log("结束录音（松开了快捷键，或从托盘点了停止）");
                    flush_pending_live(&mut typer, shared, &mut pending_live);
                    break;
                }
                None => {
                    // 命令通道关闭 = 程序正在退出/会话 worker 已停止：立刻按取消收尾，
                    // 不再继续收音、推流、等最终结果或向正在退出的程序交付文字。
                    log::log("命令通道已关闭（程序退出），取消本次录音并释放资源");
                    cancelled = true;
                    break;
                }
                // 取消本次录音：Esc 或悬浮条取消按钮
                Some(Cmd::Cancel) => {
                    log::log("取消本次录音（不发结束指令、丢弃识别结果）");
                    cancelled = true;
                    break;
                }
                // 已经在录音，重复的启动指令忽略（模式在创建会话时已确定，不切换）
                Some(Cmd::Start(_)) | Some(Cmd::StartPersistent) | Some(Cmd::Test) => {}
                // 启动阶段的子系统失败随时可能到（正常是刚开机那会儿）：
                // 这里只提示、不打断正在进行的这次录音
                Some(Cmd::StartupFailure(msg)) => shared.report(msg),
            },
            msg = client.recv() => match msg {
                Some(m) => {
                    let handled = client.handle(m);
                    if let Some((_, text)) = &handled {
                        if first_response.is_none() && !text.trim().is_empty() {
                            first_response = Some(recording_start.elapsed());
                        }
                    }
                    if queue_live_update(&mut pending_live, handled, client.state.done) {
                        flush_pending_live(&mut typer, shared, &mut pending_live);
                    }
                    // 千问 message 模型收到定稿句后可能排了 continue-task；
                    // 上下文更新失败只记日志，不把这次正常识别判成失败。
                    if let Err(e) = client.flush_outgoing().await {
                        log::log(format!("发送千问上下文更新失败（不影响继续识别）：{e:#}"));
                    }
                    if client.state.done {
                        break;
                    }
                }
                // 读线程结束 = 连接断了。**不能当成正常收场**：那样收尾会继续
                // 给一条死链路发结束帧、等满窗口，最后还可能报一句误导的
                // "没有识别到内容，请靠近麦克风再说一次"（其实是连接没了）。
                None => {
                    if let Ending::LinkBroken(reason) = ending_after_reader_closed(
                        client.state.done,
                        client.state.last_error.is_some(),
                    ) {
                        failure.get_or_insert_with(|| reason.to_string());
                        link_broken = true;
                    }
                    break;
                }
            },
            // 已排队的识别消息都处理完了：把攒下的最新版全文打一次。
            // 这里不需要定时器，也不阻塞——有消息就走上面的分支，没消息才落到这里。
            _ = std::future::ready(()), if pending_live.is_some() => {
                flush_pending_live(&mut typer, shared, &mut pending_live);
            },
            // 正常录音不设时限（None 时这个分支永不就绪）
            _ = async {
                let deadline = [test_limit, persistent_limit, tencent_limit]
                    .into_iter()
                    .flatten()
                    .min();
                match deadline {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                flush_pending_live(&mut typer, shared, &mut pending_live);
                if tencent_limit.is_some_and(|limit| tokio::time::Instant::now() >= limit) {
                    log::log("腾讯 Hy-ASR 单次最长 5 分钟：已到安全时限，自动结束录音并取回结果");
                    shared.notice("腾讯实时识别单次最长 5 分钟，已自动结束本次录音");
                } else if persistent_limit.is_some_and(|limit| tokio::time::Instant::now() >= limit)
                {
                    log::log("持久输入已达 10 分钟上限：自动结束录音并取回结果");
                    shared.notice("持久输入最长 10 分钟，已自动结束本次录音");
                }
                break;
            }
            frame = capture.rx.recv() => match frame {
                Some(f) => {
                    // 推流必须设超时：网络半死时 send_audio 会永久 await，
                    // 于是 Cmd::Stop 再也收不到，会话与麦克风一起卡死 ——
                    // 之后所有热键都失效。超时就按失败收场。
                    match tokio::time::timeout(Duration::from_secs(5), client.send_audio(&f)).await {
                        Ok(Ok(())) => sent_samples = sent_samples.saturating_add(f.len() as u64),
                        Ok(Err(e)) => {
                            failure = Some(format!("{e:#}"));
                            link_broken = true;
                            break;
                        }
                        Err(_) => {
                            failure = Some("发送音频超时（网络不通），已结束本次录音".into());
                            link_broken = true;
                            break;
                        }
                    }
                }
                // 采集线程结束（rx 关闭）：拔出麦克风等错误会让回调置位 stopped，
                // 采集线程随之退出，这里就会收到 None。具体原因由收尾时的
                // `capture.error()` 取出来（不再只看这个分支是怎么结束的）。
                None => break,
            },
        }
    }

    // 本次实际录音时长：在松手/结束时立刻量好。后面发结束指令、等识别结果
    // 的时间不算「使用语音时长」（只统计真正按住说话的这段时间）。
    let recorded = recording_start.elapsed();

    // 用户取消：立刻收工，不进正常收尾（不取结果、不写剪贴板、不报错）。
    // 已经实时打进去的预览文字要退格删掉，否则屏幕上会留下半句话。
    if cancelled {
        capture.stop();
        drop(capture);
        return finish_cancelled(shared, rx, &mut typer, client, &cfg, sent_samples);
    }

    // 收尾：先把麦克风停掉，再收干残留音频，最后发结束指令。
    //
    // 为什么必须先停麦克风：不停的话采集线程还在以每帧 100ms（豆包 50ms）的节奏供货，
    // 下面「收干」的 try_recv 就永远有新帧可读 —— 收干会变成「边录边发」，
    // 会话迟迟收不了尾（原实现是在 drain 之后才 drop(capture)，正是这个毛病）。
    //
    // 这里用 capture.stop() 而不是直接 drop(capture)：stop 只让采集线程退出、
    // 释放麦克风；接收端仍在我们手里，缓冲里已录下的帧还能读完，尾巴不丢。
    capture.stop();

    // 等采集线程把尾巴补发完再收干：它每 50ms 轮询一次停止标志，退出前会把
    // 重采样器里压着的样本、以及不足一帧的残料补发进通道（见 `audio::Feed::push`）。
    //
    // 为什么是"等标志"而不是睡一个固定时长：蓝牙免提、部分 USB 声卡的回调周期能到
    // 100ms 以上，固定睡 60ms 会在回调到来之前就把流 drop 掉 —— 尾帧再也没机会补发，
    // 主人松手前那几个字就这么丢了（现象就是"最后一个字少一点"）。
    // 上限 400ms：采集线程最多 50ms 轮询到 stopped，之后它自身再等 TAIL_WAIT_BEFORE_DROP
    // （300ms）才 drop 流并由 Feed::drop 补发尾帧；多留 50ms 余量避免会话先丢掉接收端
    // 导致尾帧发不出来，同时仍绝不为了尾巴把收尾卡死。
    let tail_deadline = tokio::time::Instant::now() + Duration::from_millis(400);
    while !capture.tail_flushed() && tokio::time::Instant::now() < tail_deadline {
        // 这一段（以及下面「收干残留音频」）里钩子仍认「录音中」：主人松手后立刻
        // 按 Esc 取消，指令会在这时到。不收下它就等于把这次取消吞掉，文字照样打出去。
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(10)) => {}
            cmd = rx.recv() => match cmd {
                Some(Cmd::Cancel) => {
                    log::log("取消本次录音（收尾阶段按了 Esc：音频与结果作废）");
                    cancelled = true;
                    break;
                }
                Some(Cmd::Start(_)) | Some(Cmd::StartPersistent) | Some(Cmd::Stop) => {
                    log::log("收尾期间的按键已忽略（此时麦克风已释放，录不到内容）");
                }
                Some(Cmd::Test) => shared.notice("上一次识别还没结束，请稍后再点「测试识别」"),
                Some(Cmd::StartupFailure(msg)) => shared.report(msg),
                // 命令通道关闭 = 进程正在退出：同样按取消处理，不再进入收尾发送
                None => {
                    log::log("命令通道已关闭（程序退出），停止等待尾帧并取消本次会话");
                    cancelled = true;
                    break;
                }
            },
        }
    }
    // 尾帧可能早已补发完（while 一次没进），或最后一刻恰好补完：队列里仍可能压着
    // 松手后立刻按下的 Esc 取消指令，必须在进入收尾发送前收下。
    if !cancelled && drain_pending_commands(rx, shared) {
        cancelled = true;
    }
    if cancelled {
        drop(capture);
        return finish_cancelled(shared, rx, &mut typer, client, &cfg, sent_samples);
    }

    // 采集**出过错**就把「麦克风异常」记成失败原因。
    // 不能含糊地说「没有识别到内容」—— 那会让主人以为是自己没说话，
    // 其实是设备出了问题（被独占、被拔掉……）。这里**不 return**：主人刚说的
    // 那句话很可能还在服务端那头等着被取回来（见 `failure` 的说明）。
    //
    // 不设"必须是因为 rx 关闭才结束"这道门（以前有，是个漏报）：出循环的原因
    // 有四种（松开快捷键、测试时间到、服务端结束、rx 关闭），只要麦克风真出过错
    // 就该如实报出来。加了门之后，只要别的分支在同一轮 select 里先赢一次，
    // 错误原因就被永远丢掉，最后照样报一句"请靠近麦克风再说一次"。
    if let Some(msg) = capture.error() {
        // 录音采集中途出过错：记进快照给性能统计页的麦克风诊断看
        shared.update(|s| {
            s.mic_fault = Some(audio::MicFault {
                kind: audio::MicFaultKind::CaptureError,
                message: msg.clone(),
            })
        });
        failure.get_or_insert_with(|| format!("麦克风异常：{msg}"));
    }

    // 收干残留音频：把通道里已经录到的帧全部发出去，不再用旧版「最多 20 帧」的硬上限
    // （连接慢时主人说完就松手，录下的后段话超过 2 秒就会被那段上限直接丢掉）。
    // 补发按当前采集帧节奏（豆包 50ms / 千问腾讯 100ms）发送（和实时录音速率一致），
    // 既符合各家服务「不要超实时率灌音频」的要求，也不会让积压的语音在松手后被截掉。
    // 整段仍有 DRAIN_BUDGET 总预算兜底，并且每发一帧前后都能及时响应 Esc 取消。
    //
    // 链路已经坏掉或服务端已经明确结束时整段跳过：再往服务端灌只会白等一个超时，
    // 还可能在服务端已报错后制造一条假的“收尾发送失败”把真因盖掉。
    if !link_broken && !client.state.done {
        let drain_deadline = tokio::time::Instant::now() + DRAIN_BUDGET;
        loop {
            if drain_pending_commands(rx, shared) {
                cancelled = true;
                break;
            }
            let left = drain_deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                let remaining = capture.rx.len();
                log::log(format!(
                    "收尾发送残留音频已到 {:?} 时间预算，剩下的 {} 帧不再发送（末尾可能少几个字）",
                    DRAIN_BUDGET, remaining
                ));
                if remaining > 0 {
                    failure.get_or_insert_with(|| {
                        format!("收尾音频未发完（还有 {remaining} 帧），末尾可能缺几个字")
                    });
                }
                break;
            }
            let Ok(frame) = capture.rx.try_recv() else {
                break;
            };
            let wait = left;
            // 发送 future 必须固定在循环外：无关按键到达时只处理命令、继续等这一帧发完，
            // 不能像以前那样被 select! 直接取消掉导致这一帧音频静默丢失。
            let send_once = tokio::time::timeout(wait, client.send_audio(&frame));
            tokio::pin!(send_once);
            let mut send_failed = false;
            let mut channel_closed = false;
            loop {
                tokio::select! {
                    sent = &mut send_once => {
                        match sent {
                            Ok(Ok(())) => {
                                sent_samples = sent_samples.saturating_add(frame.len() as u64)
                            }
                            Ok(Err(e)) => {
                                log::log(format!("收尾发送残留音频失败：{e:#}"));
                                failure.get_or_insert_with(|| {
                                    "收尾音频发送失败，末尾可能缺几个字".to_string()
                                });
                                send_failed = true;
                                link_broken = true;
                            }
                            Err(_) => {
                                log::log("收尾发送残留音频超时（网络不通）");
                                failure.get_or_insert_with(|| {
                                    "收尾音频发送超时，末尾可能缺几个字".to_string()
                                });
                                send_failed = true;
                                link_broken = true;
                            }
                        }
                        break;
                    }
                    cmd = rx.recv() => match cmd {
                        Some(Cmd::Cancel) => {
                            log::log("取消本次录音（收尾阶段按了 Esc：音频与结果作废）");
                            cancelled = true;
                            break;
                        }
                        Some(Cmd::Start(_)) | Some(Cmd::StartPersistent) | Some(Cmd::Stop) => {
                            log::log("收尾期间的按键已忽略（此时麦克风已释放，录不到内容）");
                        }
                        Some(Cmd::Test) => shared.notice("上一次识别还没结束，请稍后再点「测试识别」"),
                        Some(Cmd::StartupFailure(msg)) => shared.report(msg),
                        None => {
                            channel_closed = true;
                            break;
                        }
                    },
                }
            }
            if cancelled || send_failed || channel_closed {
                break;
            }
            // 后面还有已经录下的音频：按采集帧节奏补发，避免一次性把几十秒音频灌给服务端
            // 触发“发送过快”错误。等待期间最多一帧（豆包 50ms / 其他 100ms）就检查一次取消指令。
            if !capture.rx.is_empty() {
                tokio::time::sleep(frame_pace).await;
            }
        }
        // 收尾最后一刻又排进 Esc 也不能吞掉。
        if !cancelled && drain_pending_commands(rx, shared) {
            cancelled = true;
        }
    }
    drop(capture); // 释放麦克风与接收端

    if cancelled {
        return finish_cancelled(shared, rx, &mut typer, client, &cfg, sent_samples);
    }

    // 麦克风已经释放，接下来发结束指令并等最终识别结果（网络慢时可能要几秒）：状态从「录音中」
    // 切到「识别中」，不能继续显示"录音中 00:12"骗主人还在录。
    shared.update(|s| {
        s.recording = false;
        s.recognizing = true;
    });

    // 给服务端发结束指令 —— 失败时这一步**更要发**：服务端手里那句往往已经定稿，
    // 发了它才会把最终结果吐出来。有两种情况跳过：推流那一步明确失败（链路不可信），
    // 或者服务端已经明确结束（`state.done`，例如它先发来了最后一包或关闭帧）——
    // 往已经收场的任务/连接上再发结束指令只会白等一个 5 秒超时、刷一条失败日志。
    // 最终响应时间：从通知 ASR 结束这一刻开始量，到服务端明确收尾（done / 收尾包）为止。
    let final_wait_started = Instant::now();
    if !link_broken && !client.state.done {
        if let Err(e) = client.finish().await {
            log::log(format!("发送结束指令失败：{e:#}"));
            // 只有"服务端还没结束"时这算失败：它正等着我们的结束帧，
            // 发不出去就很可能吐不出最终结果 —— 不记下来的话，最后 text 为空时
            // 界面又会报"没有识别到内容"，把真因埋掉。
            // 服务端已经结束（done）的情况下写失败无所谓：结果它已经给了。
            if !client.state.done {
                failure.get_or_insert_with(|| format!("发送结束指令失败：{e:#}"));
                link_broken = true;
            }
        }
    }
    if client.state.done {
        final_response = Some(final_wait_started.elapsed());
    }

    // `finish()` 发送结束指令期间主人又按下的快捷键 / 测试指令还排在命令队列里，
    // 必须按和等待最终结果相同的规矩消化掉 —— 否则会话结束后 worker 会把那条 Start
    // 当成一次新会话启动，录到 0 音频再报「没有识别到内容」，还会把刚拿到的结果顶掉。
    // 这段等待里也可能压着之前按下的 Esc：先收下再取消交付。
    if drain_pending_commands(rx, shared) {
        return finish_cancelled(shared, rx, &mut typer, client, &cfg, sent_samples);
    }

    let deadline = tokio::time::Instant::now() + final_wait(link_broken);
    while !client.state.done {
        tokio::select! {
            // 收尾等待期间同样：取消优先，已排队的识别消息合并后再打。
            biased;
            // 收尾期间主人又按了快捷键。麦克风在同一时刻就已经释放了，这次的
            // 按键**已经录不到**，只能在这里丢掉 —— 留着它们会排进队列，
            // 等本次会话结束后启动一个录到 0 音频的"幽灵会话"，报一句
            // "没有识别到内容"，并且会把刚显示出来的这一句结果从界面上顶掉。
            cmd = rx.recv() => match cmd {
                Some(Cmd::Start(_)) | Some(Cmd::StartPersistent) | Some(Cmd::Stop) => {
                    log::log("收尾期间的按键已忽略（此时麦克风已释放，录不到内容）");
                }
                Some(Cmd::Cancel) => {
                    log::log("取消本次录音（等待最终结果时按了 Esc：音频与结果作废）");
                    cancelled = true;
                    break;
                }
                Some(Cmd::Test) => {
                    // 测试请求同样没法插进来执行，但必须说一声 —— 按钮按下去
                    // 什么都不发生比报错更让人困惑。
                    // 用 notice 而不是 report：这是"请稍等"，不是故障；
                    // report 会让托盘换成出错图标、悬浮文字写"上次识别出错"。
                    shared.notice("上一次识别还没结束，请稍后再点「测试识别」");
                }
                Some(Cmd::StartupFailure(msg)) => shared.report(msg),
                // 命令通道关闭 = 界面和键盘钩子都没了（进程正在退出）：立刻按取消收尾，
                // 别占着 tokio 工作线程空转到超时，也不要在退出过程中继续交付识别文字。
                None => {
                    log::log("命令通道已关闭（程序退出），停止等待最终结果并取消本次会话");
                    cancelled = true;
                    break;
                }
            },
            msg = tokio::time::timeout_at(deadline, client.recv()) => match msg {
                Ok(Some(m)) => {
                    let handled = client.handle(m);
                    if let Some((_, text)) = &handled {
                        if first_response.is_none() && !text.trim().is_empty() {
                            first_response = Some(recording_start.elapsed());
                        }
                    }
                    if queue_live_update(&mut pending_live, handled, client.state.done) {
                        flush_pending_live(&mut typer, shared, &mut pending_live);
                    }
                    if let Err(e) = client.flush_outgoing().await {
                        log::log(format!("发送千问上下文更新失败（不影响最终结果）：{e:#}"));
                    }
                    if client.state.done {
                        final_response = Some(final_wait_started.elapsed());
                    }
                }
                // 读线程关闭 = 连接没了。**必须和主循环里那条路同一定性**
                // （`ending_after_reader_closed`）：以前这里直接 break、`failure`
                // 一个字都不记，最后 text 为空时又会报"没有识别到内容，请靠近
                // 麦克风再说一次"——真因明明是断线，主人却被指去找自己的麦克风。
                Ok(None) => {
                    if let Ending::LinkBroken(reason) = ending_after_reader_closed(
                        client.state.done,
                        client.state.last_error.is_some(),
                    ) {
                        // 只记失败原因：此刻收尾动作都已经走完了，`link_broken`
                        // 后面再没人读，改它反而会让编译器提醒"赋值没被使用"。
                        failure.get_or_insert_with(|| reason.to_string());
                    }
                    break;
                }
                Err(_) => {
                    // 把真正的等待时长写进去：链路已断时只有 2 秒，日志里写死
                    // "8 秒"会让人对着时间轴怀疑程序在别的地方卡住了
                    log::log(format!(
                        "等待最终结果超时（{:?}），使用已收到的内容",
                        final_wait(link_broken)
                    ));
                    break;
                }
            },
            _ = std::future::ready(()), if pending_live.is_some() => {
                flush_pending_live(&mut typer, shared, &mut pending_live);
            },
        }
    }

    if cancelled {
        return finish_cancelled(shared, rx, &mut typer, client, &cfg, sent_samples);
    }

    let text = client.take_result();
    // 发结束帧/等最终结果期间主人按下的取消，必须在交付文字之前再确认一次：
    // 不能等到交付完才看，否则取消后字仍然被打了出去。
    if drain_pending_commands(rx, shared) {
        return finish_cancelled(shared, rx, &mut typer, client, &cfg, sent_samples);
    }

    // 输入模式隔离（本次会话创建时已确定，整场不变）：
    // - 普通语音输入（`InputMode::Normal`）：**绝不**调用任何业务插件、不发送识别结果
    //   事件，永远只输出识别原文；
    // - 插件语音输入（`InputMode::Plugin`）：识别完成后只交给「当前选定的单个文本处理
    //   插件」处理；处理期间显示通用「插件处理中」，失败/超时/非法数据按协议回退原文，
    //   取消则不输出任何文字。
    let mut text = text;
    if mode == InputMode::Plugin && !text.is_empty() {
        if let Some(mgr) = plugins {
            match run_plugin_text_with_cancel(mgr, &text, rx, shared).await {
                PluginTextResult::Text(processed) => text = processed,
                PluginTextResult::Cancelled => {
                    // 取消：结果作废，走取消收尾（不输出原文或处理结果）
                    return finish_cancelled(shared, rx, &mut typer, client, &cfg, sent_samples);
                }
            }
        }
    }
    // 识别出文字了：「叮」一声告诉主人结果出来了（没识别到内容、测试模式都不出声；
    // 开关关闭或音量为 0 时 sound 自己会静音）
    if !test && !text.is_empty() {
        crate::sound::done(cfg.options.sound_enabled, cfg.options.sound_volume);
    }
    let asr_error = client.state.last_error.clone();
    // 交付前再确认一次取消：不能因为连接收尾吞掉 Esc。
    if drain_pending_commands(rx, shared) {
        return finish_cancelled(shared, rx, &mut typer, client, &cfg, sent_samples);
    }
    // 关闭帧的发送/刷新各带 5 秒超时：放到后台，不阻塞最终文字交付与界面回空闲。
    // 失败只记日志；结果已经拿到了，收尾礼仪不影响主人这次的字。
    // 链路已确认断开时跳过（直接释放）。
    // 千问正常收到 task-finished 且无错误时，保留这条健康 WebSocket 给下一次识别复用
    // （官方支持同连接串行新 task_id 任务），省掉下次建连的 TCP/TLS/WS 握手；失败则仍走关闭帧。
    let reusable_qwen_candidate = cfg.provider == Provider::Qwen
        && !link_broken
        && failure.is_none()
        && asr_error.is_none()
        && client.state.done;
    if link_broken {
        log::log("链路已断开，跳过发送关闭帧");
        drop(client);
    } else if reusable_qwen_candidate {
        match client.into_reusable_qwen(&cfg) {
            QwenReuse::Reusable(slot) => {
                *reusable_qwen = Some(slot);
                log::log("已保留千问 WebSocket 连接，供下一次识别复用");
            }
            QwenReuse::Close(client) => spawn_close_frame(client),
        }
    } else {
        spawn_close_frame(client);
    }

    shared.update(|s| {
        // 测试识别的结果单独留在快照里给底部状态行回显（正常录音结果只打进
        // 光标/剪贴板并写入历史记录，界面不再保留“最近识别”）。
        s.test_result = (test && !text.is_empty()).then(|| text.clone());
        s.plugin_processing = false;
    });

    if let Some(e) = &asr_error {
        log::log(format!("识别过程中收到服务端错误：{e}"));
        // 光写日志不够（`asr::mod` 里就写着"错误要在界面上提示，不能只写日志"）：
        // 结果虽然交到主人手里了，但服务端中途报过错，这一次的识别很可能不完整 ——
        // 不说的话，他只会觉得"这软件识别得真差"。
        // 用 notice（提醒色）而不是 fail（故障红）：字已经在他手里了，这不是失败。
        if !text.is_empty() {
            shared.notice(format!("识别过程中服务端报错（这次结果可能不完整）：{e}"));
        }
    }

    if let Some(reason) = failure {
        // 会话中途失败：**结果照样交付**（能打进光标处就打，打不了就进剪贴板），
        // 并把"为什么失败 + 结果在哪"合成一句话报出来
        // 服务端已给出明确错误时不能只报收尾阶段的次生错误，否则真正原因被盖掉。
        let reason = match &asr_error {
            Some(e) if !reason.contains(e.as_str()) => format!("{reason}；服务端提示：{e}"),
            _ => reason,
        };
        // 性能统计：失败任务保留已经提交的音频时长；不计成功次数与响应时间
        record_perf_session(
            shared,
            &cfg,
            samples_to_ms(sent_samples),
            failure_outcome(&cfg, &reason),
            first_response,
            final_response,
            0,
        );
        // 先清收尾期间排队的旧按键，再交付结果；deliver_after_failure 最后才把状态
        // 切到空闲/失败，这样主人看到空闲后立刻按的新开始指令不会被当成旧指令丢掉。
        discard_tail_commands(rx, shared);
        deliver_after_failure(shared, &cfg, &mut typer, recorded, test, &text, &reason).await;
        return;
    }

    if text.is_empty() {
        discard_tail_commands(rx, shared);
        // 服务端有明确错误就显示它，否则提示没识别到内容
        let reason = match asr_error {
            Some(e) => e,
            None => "没有识别到内容，请靠近麦克风再说一次".into(),
        };
        // 性能统计：空结果按主人确认的口径算一次识别失败
        record_perf_session(
            shared,
            &cfg,
            samples_to_ms(sent_samples),
            failure_outcome(&cfg, &reason),
            first_response,
            final_response,
            0,
        );
        shared.fail(reason);
        return;
    }
    let char_count = text.chars().count();
    log::log(format!("识别完成（{char_count} 字）"));

    // 性能统计：成功识别（测试识别也计入；正式识别另记使用统计与历史）
    record_perf_session(
        shared,
        &cfg,
        samples_to_ms(sent_samples),
        Outcome::Success,
        first_response,
        final_response,
        char_count,
    );

    if test {
        // 测试模式：结果只回显在设置窗底部的状态行里。既不能注入（会打进设置窗
        // 背后的程序），也不能收起设置窗 —— 主人正盯着它看结果。
        log::log("测试模式：结果只显示在窗口里，不输入任何字符");
        // 空闲状态放到清完旧按键之后：否则界面先显示空闲，主人这时按下的开始指令
        // 会被当成“收尾按键”一起清掉，白按一次。
        discard_tail_commands(rx, shared);
        shared.update(|s| {
            s.recording = false;
            s.recognizing = false;
            s.test_mode = false;
            s.plugin_processing = false;
            s.mic_active = None;
        });
        return;
    }

    // 收尾：把最终文本交付出去（能打进光标处就打，打不了就进剪贴板）。
    //
    // 交付判断与**失败收尾共用同一份实现**（`deliver_result`）：实时输入开着时
    // 通常只差最后几个字，关掉实时输入时则在这里一次性打出全文 —— 两种收尾
    // 在这件事上的规则必须一致，只有"怎么把结果说给主人听"不同。
    match deliver_result(shared, &cfg, &mut typer, &text).await {
        Delivery::Typed { clipboard } => match clipboard {
            // 没开「留一份」设置：不用多说
            None => {}
            Some(Ok(())) => log::log("识别结果已留在剪贴板（随时可 Ctrl+V）"),
            // 留不住要说一声（但不弹窗）：主人以为剪贴板里有、去粘却粘不出来最气人
            Some(Err(reason)) => shared.notice(format!(
                "本次结果没能留在剪贴板（{reason}）：可在设置窗的「历史记录」里手动复制"
            )),
        },
        // 一个字都没输入（主人切走了窗口）：此刻把设置窗顶到最前面既打断他、
        // 又会被当成"软件自己乱跳"（他报的就是这个）。所以**绝不弹窗**，
        // 提示走托盘、日志与窗口里那行字 —— 他愿意看的时候再看。
        Delivery::HandedOff(notice) => {
            log::log("主人此刻不在原窗口，已放弃自动输入（结果放进剪贴板）");
            shared.notice(notice);
        }
        // 注入失败：错误照报，但结果已经放进剪贴板了（理由同上）
        Delivery::Failed(message) => shared.fail(message),
    }
    // 记账：先更新内存里的历史（界面立刻可见），磁盘写盘交给后台线程；
    // 放在交付之后，保证哪怕注入失败（结果已在剪贴板里）也算数。
    shared.record_history(history::now_local_timestamp(), recorded, text.clone());
    // 函数结束前的最后一道清队列：发关闭帧、交付文字的那几秒里主人又按下的快捷键，
    // 同样不能被 worker 当成一次新会话（见 `discard_tail_commands`）。
    discard_tail_commands(rx, shared);
    // 交付与清队列全部完成后才把界面切回空闲：界面显示空闲之后才按下的
    // 新开始指令会留在队列里交给 worker 正常开录，不会被收尾清掉。
    shared.update(|s| {
        s.recording = false;
        s.recognizing = false;
        s.test_mode = false;
        s.plugin_processing = false;
        s.mic_active = None;
    });
}

/// 后台发送关闭帧并释放连接；收尾礼仪失败只记日志，不影响已交付的结果。
fn spawn_close_frame(mut client: AsrClient) {
    tokio::spawn(async move {
        if let Err(e) = client.close().await {
            log::log(format!("发送关闭帧失败（不影响本次识别结果）：{e:#}"));
        }
    });
}

/// 收尾期间的按键一律丢弃（麦克风已释放，录不到内容）。
///
/// 为什么每个出口都要清：不清的话，那条 `Start` 会排进队列，等这次会话结束后被
/// worker 当成一次新会话启动 —— 录到 0 音频再报一句「没有识别到内容」，
/// 还会把刚显示出来的结果顶掉（"幽灵会话"）。
fn discard_tail_commands(rx: &mut UnboundedReceiver<Cmd>, shared: &Shared) {
    while let Ok(cmd) = rx.try_recv() {
        match cmd {
            Cmd::Start(_) | Cmd::StartPersistent | Cmd::Stop | Cmd::Cancel => {
                log::log("收尾期间的按键已忽略（此时麦克风已释放，录不到内容）");
            }
            Cmd::Test => shared.notice("上一次识别还没结束，请稍后再点「测试识别」"),
            Cmd::StartupFailure(msg) => shared.report(msg),
        }
    }
}

/// 收尾阶段把已经排队的命令取出来处理；只要其中有取消（Esc）就返回 true。
/// 麦克风已释放，开始/停止等按键只能忽略，但取消在阶段切换的缝隙里也不能被吞掉。
fn drain_pending_commands(rx: &mut UnboundedReceiver<Cmd>, shared: &Shared) -> bool {
    let mut cancelled = false;
    loop {
        match rx.try_recv() {
            Ok(cmd) => match cmd {
                Cmd::Cancel => {
                    log::log("取消本次录音（收尾阶段按了 Esc：音频与结果作废）");
                    cancelled = true;
                }
                Cmd::Start(_) | Cmd::StartPersistent | Cmd::Stop => {
                    log::log("收尾期间的按键已忽略（此时麦克风已释放，录不到内容）");
                }
                Cmd::Test => shared.notice("上一次识别还没结束，请稍后再点「测试识别」"),
                Cmd::StartupFailure(msg) => shared.report(msg),
            },
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
            // 命令通道关闭 = 程序正在退出：不能再继续收干音频/等待结果/交付文字。
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                log::log("命令通道已关闭（程序退出），按取消收尾并释放资源");
                cancelled = true;
                break;
            }
        }
    }
    cancelled
}

/// 取消本次录音的收尾：撤销已实时打进去的预览文字、释放连接、清空界面状态，
/// 并丢掉此刻已经排进队列的按键（主人是按着 Esc 取消的，那一下 Esc 自己也在队列里）。
///
/// 性能统计：取消**不算成功也不算失败**（不更新失败记录），但已经提交给服务商的
/// 音频时长照实累计进使用时长与费用（主人确认的口径）。
fn finish_cancelled(
    shared: &Shared,
    rx: &mut UnboundedReceiver<Cmd>,
    typer: &mut typer::LiveTyper,
    client: AsrClient,
    cfg: &Config,
    sent_samples: u64,
) {
    shared.mark_cancelled();
    typer.cancel(foreground_window());
    drop(client);
    record_perf_session(
        shared,
        cfg,
        samples_to_ms(sent_samples),
        Outcome::Cancelled,
        None,
        None,
        0,
    );
    // 先清掉收尾期间排队的旧指令，最后才把界面切回空闲：顺序反了的话，
    // 界面刚显示空闲、主人立刻按下的新开始指令会被当成旧指令丢掉。
    discard_tail_commands(rx, shared);
    shared.update(|s| {
        s.recording = false;
        s.recognizing = false;
        s.error = None;
        s.test_result = None;
        s.test_mode = false;
        s.plugin_processing = false;
        s.mic_active = None;
    });
    log::log("已取消本次录音（音频与结果已丢弃，连接直接释放）");
}

/// 本次会话开始的配置快照里取出「服务商 + 实际模型」并交给性能统计记账。
///
/// 为什么把服务商/模型从会话开头的 `cfg` 里取：会话中途主人可能改了设置并保存，
/// 若收尾时重新读配置，这次录音会被记到新模型名下。`cfg` 是会话开头克隆的那份。
fn record_perf_session(
    shared: &Shared,
    cfg: &Config,
    audio_ms: u64,
    outcome: Outcome,
    first_response: Option<Duration>,
    final_response: Option<Duration>,
    chars: usize,
) {
    let provider: Provider = cfg.provider;
    let model = provider.active_model(cfg);
    shared.perf().record_session_queued(
        provider,
        &model,
        audio_ms,
        outcome,
        first_response.map(duration_ms),
        final_response.map(duration_ms),
        u64::try_from(chars).unwrap_or(u64::MAX),
    );
    shared.notify_persistence();
}

/// 把底层错误文本按当前服务商的密钥脱敏并翻译成主人能看懂的两组字
fn failure_outcome(cfg: &Config, raw: &str) -> Outcome {
    let secrets = cfg.provider.secrets(cfg);
    let (reason, explanation) = perf::describe_failure(raw, &secrets);
    Outcome::Failure {
        reason,
        explanation,
    }
}

/// 测试专用：暴露 failure_outcome 以便界面测试构造脱敏后的失败记录
#[cfg(test)]
pub(crate) fn test_failure_outcome(cfg: &Config, raw: &str) -> Outcome {
    failure_outcome(cfg, raw)
}

/// 已成功提交的 16kHz 单声道样本数 → 毫秒（16 样本 = 1 毫秒）
fn samples_to_ms(samples: u64) -> u64 {
    samples.saturating_mul(1000) / crate::audio::TARGET_RATE as u64
}

fn duration_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// 放弃自动输入时给主人看的那句话（含"到底复制成功了没有"）。
///
/// 成功与失败必须是**两句不同的话**：以前不管成没成都写"已复制到剪贴板"，
/// 主人照着去 Ctrl+V 却什么也粘不出来 —— 这正是他报的那个 bug。
fn hand_off_message(text: &str) -> String {
    const HEAD: &str = "录音途中切换了窗口，为避免打错地方，本次结果没有自动输入。";
    match put_on_clipboard(text) {
        None => format!("{HEAD}已复制到剪贴板，按 Ctrl+V 粘贴"),
        Some(reason) => format!("{HEAD}但没能复制到剪贴板（{reason}），可在设置窗里手动复制"),
    }
}

/// 注入失败时的后缀：只补"复制结果如何"，错误本身由调用方照原样报出来。
fn hand_off_suffix(text: &str) -> String {
    match put_on_clipboard(text) {
        None => "（结果已放进剪贴板，可 Ctrl+V 粘贴）".to_string(),
        Some(reason) => format!("（结果也未能放进剪贴板：{reason}）"),
    }
}

/// 剪贴板交付的**唯一入口**：写进去、回读核对，返回"到底留住了没有"的结果。
///
/// 返回 `None` = 整段都写进去了且回读对得上；`Some(原因)` = 没能可靠地留在剪贴板。
/// 为什么收成一处：留一份（收尾）与改走剪贴板（切走窗口/注入被拒）以前各写了一份
/// 同样的三分支，结论还容易走偏，不该让三处各自判断。
fn put_on_clipboard(text: &str) -> Option<String> {
    let outcome = clipboard::write_text_verified(text);
    match outcome {
        Ok(true) => None,
        Ok(false) => {
            log::log("剪贴板回读与写入不一致：结果可能被别的程序改写了");
            Some("剪贴板可能已被其他程序改写".into())
        }
        Err(e) => {
            log::log(format!("把结果放进剪贴板失败：{e}"));
            Some(format!("剪贴板被占用（{e}）"))
        }
    }
}

/// 读线程结束时该怎么定性（纯函数，便于单测）。
///
/// `done`（服务端已经明确结束）或 `last_error`（服务端报了错）都是有交代的收场；
/// 两者都没有却读到连接结束，那就是**被中断了** —— 必须按失败处理，
/// 否则收尾会对着一条死链路干等，最后还可能报一句误导的"没有识别到内容"。
enum Ending {
    Normal,
    LinkBroken(&'static str),
}

fn ending_after_reader_closed(done: bool, has_error: bool) -> Ending {
    if done || has_error {
        Ending::Normal
    } else {
        Ending::LinkBroken("连接被服务端中断")
    }
}

/// 松手后等"最终结果"的窗口（正常路径）
const FINAL_WAIT: Duration = Duration::from_secs(8);

/// 推流那一步已经失败时等最终结果的窗口（链路不可信，不陪着一起干等）
const BROKEN_LINK_FINAL_WAIT: Duration = Duration::from_secs(2);

/// 收尾"收干残留音频"那一步的**总时间预算**（见 `run_session` 里那段循环）。
///
/// 采集队列固定约 16 秒容量（100ms 帧 160 帧 / 豆包 50ms 帧 320 帧），按实时节奏补发
/// 最多约 16 秒；留出余量给网络抖动与收尾处理，超过预算仍会把剩余帧数如实报为失败，
/// 绝不静默丢字。
const DRAIN_BUDGET: Duration = Duration::from_secs(20);

/// 会话采集帧长：豆包走官方建议的 50ms 分包以缩短实时传输等待；千问/腾讯保持 100ms 不变。
fn capture_frame_samples(provider: Provider) -> usize {
    match provider {
        Provider::Doubao => audio::DOUBAO_FRAME_SAMPLES,
        Provider::Qwen | Provider::Tencent => audio::FRAME_SAMPLES,
    }
}

/// 收尾等最终结果要等多久。
///
/// 正常 8 秒：足够服务端把最后一句定稿吐回来。
/// 推流已经失败时收短到 2 秒：链路多半已经断了，让主人对着"正在识别…"干等满
/// 8 秒毫无意义；而**麦克风故障时网络是好的**，照常等满 8 秒 ——
/// 服务端正要把那句定稿送出来（报告第 1 条：等最终结果这一步绝不能跳过）。
fn final_wait(link_broken: bool) -> Duration {
    if link_broken {
        BROKEN_LINK_FINAL_WAIT
    } else {
        FINAL_WAIT
    }
}

/// 一次收尾交付的结果（正常收尾与失败收尾都靠它把话说给主人听）
enum Delivery {
    /// 文本已经打进目标程序（光标处），或本来就无需输入。
    /// `clipboard` 说的是"要不要/有没有在剪贴板再留一份"：
    /// `None` = 主人没开这个设置；`Some(Ok(()))` = 留住了；`Some(Err(原因))` = 没留住。
    Typed {
        clipboard: Option<Result<(), String>>,
    },
    /// 本次**放弃输入**（主人切走了窗口）：一个字都没打，整段放进剪贴板。
    /// 里面那句话已经把"到底复制成功没有"说清楚了（见 `hand_off_message`）。
    HandedOff(String),
    /// 注入失败（管理员窗口、被拦……）：错误原因 + "结果在哪"，同样已经放进剪贴板。
    Failed(String),
}

/// 把最终文本交付出去：能打进光标处就打，打不进去就进剪贴板。
///
/// **正常收尾和失败收尾共用这一份**（口径只写一处，两边的说法才不会走偏）。
/// `finish` 返回三态，这里逐态处理 —— 这正是为了堵住"结果被静默丢弃"：
///   `Ok(true)`  文本已交付（或本来就无需输入）；
///   `Ok(false)` 本次放弃输入（主人切走了窗口）；
///   `Err(_)`    注入失败（管理员窗口、被拦……）。
///
/// 当前窗口是必填参数：`finish` 会拿它再核对一次 —— 主人可能在上一条结果之后、
/// 这段收尾之前又切走了窗口（等最终结果时尤其容易），漏掉校验就会把补打和退格
/// 送进别的程序。
async fn deliver_result(
    shared: &Shared,
    cfg: &Config,
    typer: &mut typer::LiveTyper,
    text: &str,
) -> Delivery {
    ensure_target_focus(shared).await;
    // 收起设置窗后焦点仍在本程序：同样绝不往自己的窗口打字，整段放进剪贴板。
    if foreground_is_own() {
        log::log("注入前焦点仍在本程序窗口，本次不自动输入（结果放进剪贴板）");
        return Delivery::HandedOff(match put_on_clipboard(text) {
            None => "焦点仍在本程序窗口，为避免打错地方，本次结果没有自动输入。\
                      已复制到剪贴板，按 Ctrl+V 粘贴"
                .to_string(),
            Some(why) => format!(
                "焦点仍在本程序窗口，为避免打错地方，本次结果没有自动输入。\
                 但没能复制到剪贴板（{why}），可在设置窗里手动复制"
            ),
        });
    }
    match typer.finish(text, foreground_window()) {
        Ok(true) => {
            // 「识别结果留一份到剪贴板」（默认开，见 `config::Options`）。
            //
            // 这是唯一能覆盖"注入报了成功、字却被目标程序悄悄丢掉"那一档的手段：
            // 那种情况客户端**根本观测不到** —— `SendInput` 只报告事件已入队，
            // 目标收下再丢掉我们看不见。所以只能保证主人手里始终有一份。
            let clipboard = cfg
                .options
                .keep_on_clipboard
                .then(|| match put_on_clipboard(text) {
                    None => Ok(()),
                    Some(why) => Err(why),
                });
            Delivery::Typed { clipboard }
        }
        // `sent` 里记的是打在**原窗口**里的字：此刻做收尾对账，退格会删掉主人现在
        // 这个窗口里的内容；把整段重打到这儿同样是打错地方。所以一个字都不输入，
        // 改成"整段放进剪贴板"—— 这是此刻唯一安全的交付方式（不动别人的窗口，
        // 又把文字交到主人手上，他此刻的焦点就是他要粘的地方）。
        Ok(false) => Delivery::HandedOff(hand_off_message(text)),
        // 注入失败：错误照报，但结果同时放进剪贴板 —— 否则主人只能去设置窗里手动选中复制。
        Err(e) => Delivery::Failed(format!("{e}{}", hand_off_suffix(text))),
    }
}

/// 会话中途失败时的收尾：**已经识别到的内容一个字都不能丢**，并且把
/// "为什么失败"和"结果放在哪"合成一句话告诉主人。
///
/// 旧实现在三条失败路径（麦克风异常 / 推流失败 / 推流超时）上直接 `return`：
/// 既没去取服务端已经定稿的那句，也没把结果交付出去，主人手里只剩半句中间结果
/// （报告第 1 条）。交付动作与正常收尾共用
/// [`deliver_result`]，这里只额外负责"把失败原因说清楚"。
async fn deliver_after_failure(
    shared: &Shared,
    cfg: &Config,
    typer: &mut typer::LiveTyper,
    recorded: Duration,
    test: bool,
    text: &str,
    reason: &str,
) {
    let message = if text.trim().is_empty() {
        // 什么都没识别到：如实报失败原因（比含糊的"没有识别到内容"有用得多）
        reason.to_string()
    } else {
        let count = text.chars().count();
        if test {
            // 测试模式：结果只回显在设置窗底部的状态行里，一个字都不许往外打
            format!("{reason}（已识别到的 {count} 字）")
        } else {
            // 优先交付文字/剪贴板兜底；随后只更新内存历史并通知后台写盘（只记历史，不计成功统计）。
            let delivery = deliver_result(shared, cfg, typer, text).await;
            shared.record_history(
                history::now_local_timestamp(),
                recorded,
                text.to_string(),
            );
            match delivery {
                Delivery::Typed { clipboard } => {
                    let extra = match clipboard {
                        None => String::new(),
                        Some(Ok(())) => "，并留了一份到剪贴板".to_string(),
                        Some(Err(why)) => format!("（没能留进剪贴板：{why}）"),
                    };
                    log::log(format!("会话中途失败，已把识别到的 {count} 字输入到光标处"));
                    format!("{reason}；识别到的 {count} 字已输入到光标处{extra}")
                }
                Delivery::HandedOff(notice) => {
                    log::log("会话中途失败，且主人不在原窗口：结果改走剪贴板");
                    format!("{reason}；{notice}")
                }
                Delivery::Failed(message) => {
                    log::log(format!("会话中途失败，且注入被拒：{message}"));
                    format!("{reason}；{message}")
                }
            }
        }
    };
    shared.fail(message);
}

/// 实时阶段把中间结果同步到光标处。
///
/// 失败只提示、不打断会话：录音还在继续，界面不该显示成"没在录音"。
/// 实时阶段和收尾等结果的阶段各要一次，抽出来免得两处写法走偏
/// （前台窗口是必填参数，见 `LiveTyper::guard`）。
/// 插件语音输入处理文本后的结果：处理结果文本（成功为插件输出、失败/超时为原文）/ 用户取消。
enum PluginTextResult {
    Text(String),
    Cancelled,
}

/// 没有可用文本处理插件时的统一提示。
const NO_TEXT_PLUGIN_MSG: &str = "请先在插件管理中选择并启用一个文本处理插件。";
/// 选定的文本处理插件已失效（卸载/禁用/失去授权）时的提示。
const STALE_TEXT_PLUGIN_MSG: &str =
    "插件语音输入所选的文本处理插件当前不可用（已卸载、被禁用或未授权）：请在「插件管理 → 详情页」重新选择。";

/// 插件语音输入开始前的可用性检查：返回 `Some(提示)` 表示不能开始本次插件语音会话。
///
/// 检查两件事：插件语音快捷键已启用；插件管理里选定的文本处理插件仍然可用
/// （已启用、兼容、声明 `text_transform` 且已授权读取/返回文本）。
/// 不满足时明确提示，绝不悄悄退化成普通语音输入。
fn plugin_unavailable_message(
    cfg: &Config,
    plugins: Option<&crate::plugins::PluginManager>,
) -> Option<String> {
    if !cfg.plugin_voice.enabled {
        return Some("插件语音快捷键未启用：请在「插件管理 → 详情页」开启后再试。".into());
    }
    let Some(mgr) = plugins else {
        return Some(NO_TEXT_PLUGIN_MSG.into());
    };
    match mgr.active_text_plugin() {
        Some(id) if !id.trim().is_empty() => {
            if mgr.is_text_transform_candidate(&id) {
                None
            } else {
                Some(STALE_TEXT_PLUGIN_MSG.into())
            }
        }
        _ => Some(NO_TEXT_PLUGIN_MSG.into()),
    }
}

/// 执行插件语音输入的文本处理（单个选定插件），同时监听取消指令与超时。
///
/// - 只调用当前选定的**单个**文本处理插件（不遍历、不串联）；
/// - 处理期间把 `plugin_processing` 置真（界面显示通用「插件处理中」）；
/// - 失败/超时/非法返回一律保留原文，绝不丢字；
/// - 收到 `Cmd::Cancel` 立刻置取消标记、通知插件并返回 `Cancelled`，不输出任何文字；
/// - 为什么另起短命线程：插件 IPC 是阻塞式管道读写，不能占住 tokio 工作线程，
///   否则主会话线程收不到 `Cmd::Cancel`。
async fn run_plugin_text_with_cancel(
    mgr: &crate::plugins::PluginManager,
    text: &str,
    rx: &mut UnboundedReceiver<Cmd>,
    shared: &Shared,
) -> PluginTextResult {
    /// 启动/回收余量：留给插件进程按需启动、超时后取消收尾。
    const TEXT_HOOK_MARGIN: Duration = Duration::from_millis(500);
    let Some(plugin_id) = mgr.active_text_plugin_ready() else {
        // 会话开始时已检查过；万一在识别期间插件被禁用/卸载，按回退原文处理
        // （不悄悄切换成普通输入：此处仍属于插件语音会话）。
        log::log("插件语音输入：识别完成时选定的文本处理插件已不可用，保留原文");
        return PluginTextResult::Text(text.to_string());
    };
    let hook_wait = mgr
        .text_transform_timeout_of(&plugin_id)
        .saturating_add(TEXT_HOOK_MARGIN);
    let mgr = mgr.clone();
    let input = text.to_string();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_cancel = std::sync::Arc::clone(&cancel);
    let (tx, mut out_rx) = tokio::sync::oneshot::channel::<crate::plugins::TransformOutcome>();
    let worker_id = plugin_id.clone();
    let worker_input = input.clone();
    let spawned = std::thread::Builder::new()
        .name("bbvoxi-plugin-text".into())
        .spawn(move || {
            let result =
                mgr.transform_text_with_plugin(&worker_id, &worker_input, Some(&worker_cancel));
            let _ = tx.send(result);
        });
    if let Err(e) = spawned {
        log::log(format!("启动插件文本处理线程失败（保留原文）：{e}"));
        return PluginTextResult::Text(text.to_string());
    }
    // 进入通用「插件处理中」状态（不是「翻译中」：主程序不知道具体业务）
    shared.update(|s| s.plugin_processing = true);
    let finish = |shared: &Shared| shared.update(|s| s.plugin_processing = false);
    let deadline = tokio::time::Instant::now() + hook_wait;
    loop {
        tokio::select! {
            res = &mut out_rx => {
                finish(shared);
                return match res {
                    Ok(crate::plugins::TransformOutcome::Transformed { text: processed, plugins }) => {
                        log::log(format!(
                            "插件语音输入经插件处理：{}（{} 字 → {} 字）",
                            plugins.join("、"),
                            input.chars().count(),
                            processed.chars().count()
                        ));
                        PluginTextResult::Text(processed)
                    }
                    Ok(crate::plugins::TransformOutcome::Cancelled) => {
                        shared.mark_cancelled();
                        PluginTextResult::Cancelled
                    }
                    _ => {
                        // 失败/超时/非法返回：按协议回退原文
                        log::log("插件语音输入：插件处理失败或超时，按协议回退原文");
                        PluginTextResult::Text(input.clone())
                    }
                };
            }
            _ = tokio::time::sleep_until(deadline) => {
                // 超时：让插件侧也停下（置取消标记），绝不无限等待
                cancel.store(true, std::sync::atomic::Ordering::Release);
                finish(shared);
                log::log("插件语音输入：插件处理等待超时，按协议回退原文");
                return PluginTextResult::Text(input.clone());
            }
            cmd = rx.recv() => match cmd {
                Some(Cmd::Cancel) => {
                    // 通知插件侧立刻中止（若正在等远程 API），迟到结果一律丢弃
                    cancel.store(true, std::sync::atomic::Ordering::Release);
                    finish(shared);
                    log::log("插件语音输入处理期间收到取消：丢弃处理结果，不输出文字");
                    shared.mark_cancelled();
                    return PluginTextResult::Cancelled;
                }
                Some(Cmd::Start(_)) | Some(Cmd::StartPersistent) | Some(Cmd::Stop) => {
                    log::log("插件文本处理期间的按键已忽略（本次识别仍在收尾）");
                }
                Some(Cmd::Test) => shared.notice("上一次识别还没结束，请稍后再点「测试识别」"),
                Some(Cmd::StartupFailure(msg)) => shared.report(msg),
                None => {
                    // 命令通道关闭 = 进程正在退出：不再等插件，按取消收尾，不交付原文
                    cancel.store(true, std::sync::atomic::Ordering::Release);
                    finish(shared);
                    log::log("命令通道已关闭（程序退出）：取消插件处理并放弃本次结果");
                    return PluginTextResult::Cancelled;
                }
            },
        }
    }
}

fn sync_live(typer: &mut typer::LiveTyper, shared: &Shared, text: &str) {
    // 焦点还在本程序窗口（设置窗没来得及收起）时**一个字都不打**：
    // 否则实时输入会打进自己的输入框（比如 API Key 那一栏）。
    if foreground_is_own() {
        return;
    }
    if let Err(e) = typer.sync(text, foreground_window()) {
        shared.report(format!("{e}"));
    }
}

/// 把一条识别结果并入待上屏文本。返回 true 表示必须立刻交付：
/// 终稿或会话结束（包括只收到 Finished/Error 的情况）。中间结果先攒着，
/// 由调用方在已排队的消息都处理完后再同步一次。
fn queue_live_update(
    pending_live: &mut Option<String>,
    handled: Option<(Kind, String)>,
    done: bool,
) -> bool {
    if let Some((kind, text)) = handled {
        *pending_live = Some(text);
        if kind == Kind::Final {
            return true;
        }
    }
    done && pending_live.is_some()
}

/// 把攒下的最新文本真正同步到屏幕；没有待同步内容时什么也不做。
fn flush_pending_live(
    typer: &mut typer::LiveTyper,
    shared: &Shared,
    pending_live: &mut Option<String>,
) {
    if let Some(text) = pending_live.take() {
        sync_live(typer, shared, &text);
    }
}

/// 当前前台窗口
#[cfg(windows)]
fn foreground_window() -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let hwnd = unsafe { GetForegroundWindow() };
    (!hwnd.is_invalid()).then_some(hwnd.0 as isize)
}

#[cfg(not(windows))]
fn foreground_window() -> Option<isize> {
    None
}

/// 这个窗口属于我们自己的进程吗
#[cfg(windows)]
fn is_own_window(hwnd: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid));
    }
    pid == unsafe { GetCurrentProcessId() }
}

#[cfg(not(windows))]
fn is_own_window(_hwnd: isize) -> bool {
    false
}

/// 等焦点离开本程序，然后返回那时的前台窗口作为本次会话的目标窗口。
///
/// 为什么必须等：`hide_settings()` 只是把"隐藏"这个请求投给 egui，
/// 并不能保证焦点立刻回到主人的应用。之前紧接着就取前台窗口，于是设置窗
/// 还压在最上面时取到的就是**我们自己的句柄**；接下来第一次 `guard`
/// 就会把主人自己的应用当成"中途切过来的窗口"，本次结果一个字都打不出去。
///
/// 为什么要有个上限：主人未必真有个程序在等焦点（比如他刚关掉设置窗、
/// 桌面上什么都没有）。等不到就返回 `None` —— `LiveTyper` 在句柄未知时
/// 不做切换判定，输入照常，宁可"不设防"也不"乱设防"。
async fn wait_for_foreign_foreground() -> Option<isize> {
    const ATTEMPTS: usize = 25; // 最多 750ms
    for _ in 0..ATTEMPTS {
        match foreground_window() {
            Some(h) if !is_own_window(h) => return Some(h),
            _ => tokio::time::sleep(Duration::from_millis(30)).await,
        }
    }
    log::log("等了 750ms 焦点仍未离开本程序，本次不记录目标窗口");
    None
}

/// 此刻的前台窗口是不是我们自己（没有前台窗口时算"不是"）。
///
/// 判归属那一层收在 `is_own_window` 里（"等焦点离开本程序"和"注入前再确认一次"
/// 两处都用它，以前各自写了一遍 `GetForegroundWindow` + 判归属 + 判无效句柄）；
/// 这里只是给"当前就是自己"这个问法一个名字。
fn foreground_is_own() -> bool {
    foreground_window().is_some_and(is_own_window)
}

/// 注入前确认前台窗口不是我们自己的程序；如果是，就把它藏起来等焦点回去。
/// 不这样做的话，用户打开着设置窗时打字会落到自己窗口上，看起来"什么都没打出来"。
async fn ensure_target_focus(shared: &Shared) {
    if foreground_is_own() {
        log::log("注入前发现前台是本程序窗口，先收起再输入");
        shared.hide_settings();
        // 用异步 sleep：这里跑在 tokio 工作线程上，阻塞它会拖住整个会话
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::{Parsed, Transcript};
    use std::sync::Barrier;

    /// 连续中间结果只改待上屏文本、不触发同步；终稿才要求立刻交付。
    #[test]
    fn queued_partials_coalesce_and_final_is_not_lost() {
        let mut pending = None;
        assert!(!queue_live_update(
            &mut pending,
            Some((Kind::Partial, "今天".into())),
            false
        ));
        assert!(!queue_live_update(
            &mut pending,
            Some((Kind::Partial, "今天天气".into())),
            false
        ));
        assert_eq!(pending.as_deref(), Some("今天天气"));

        assert!(queue_live_update(
            &mut pending,
            Some((Kind::Final, "今天天气不错。".into())),
            false
        ));
        assert_eq!(pending.as_deref(), Some("今天天气不错。"));
    }

    /// Error / Finished 仍由 Transcript 完整吸收并置 done；已有待上屏文本会被要求交付，
    /// 中文、Emoji、生僻字原样保留。
    #[test]
    fn error_and_finished_are_not_swallowed_by_live_coalescing() {
        let mut transcript = Transcript::default();
        let mut pending = None;
        let first = transcript.absorb(Parsed::Text {
            kind: Kind::Partial,
            text: "中文😀𠮷".into(),
            finished: false,
            id: Some(1),
        });
        assert!(!queue_live_update(&mut pending, first, transcript.done));
        let second = transcript.absorb(Parsed::Text {
            kind: Kind::Partial,
            text: "中文😀𠮷天气".into(),
            finished: false,
            id: Some(1),
        });
        assert!(!queue_live_update(&mut pending, second, transcript.done));
        assert_eq!(pending.as_deref(), Some("中文😀𠮷天气"));

        // Error：不产生文本，但必须结束并留下错误原因，不能被合并逻辑吞掉
        assert!(transcript.absorb(Parsed::Error("服务端断开".into())).is_none());
        assert!(transcript.done);
        assert_eq!(transcript.last_error.as_deref(), Some("服务端断开"));
        assert!(queue_live_update(&mut pending, None, transcript.done));
        assert_eq!(pending.as_deref(), Some("中文😀𠮷天气"));

        // Finished：没有正文也要结束，并交付已经攒下的文字
        let mut transcript = Transcript::default();
        let mut pending = None;
        let partial = transcript.absorb(Parsed::Text {
            kind: Kind::Partial,
            text: "𠮷😀中文".into(),
            finished: false,
            id: Some(1),
        });
        assert!(!queue_live_update(&mut pending, partial, transcript.done));
        assert!(transcript.absorb(Parsed::Finished).is_none());
        assert!(transcript.done);
        assert!(queue_live_update(&mut pending, None, transcript.done));
        assert_eq!(pending.as_deref(), Some("𠮷😀中文"));
    }

    /// 合并只减少同步次数，不改变句子顺序和最终全文（含中文、Emoji、生僻字）。
    #[test]
    fn sentence_order_and_final_text_unchanged_by_coalescing() {
        fn sample() -> Vec<Parsed> {
            vec![
                Parsed::Text {
                    kind: Kind::Partial,
                    text: "𠮷".into(),
                    finished: false,
                    id: Some(2),
                },
                Parsed::Text {
                    kind: Kind::Partial,
                    text: "你好😀".into(),
                    finished: false,
                    id: Some(1),
                },
                Parsed::Text {
                    kind: Kind::Final,
                    text: "𠮷野家".into(),
                    finished: false,
                    id: Some(2),
                },
                Parsed::Text {
                    kind: Kind::Final,
                    text: "你好😀。".into(),
                    finished: false,
                    id: Some(1),
                },
                Parsed::Text {
                    kind: Kind::Final,
                    text: "结尾，𠮷。".into(),
                    finished: false,
                    id: Some(3),
                },
                Parsed::Finished,
            ]
        }

        // 逐条立即同步（原行为）
        let mut seq_transcript = Transcript::default();
        let mut seq_updates = Vec::new();
        for parsed in sample() {
            if let Some((_, text)) = seq_transcript.absorb(parsed) {
                seq_updates.push(text);
            }
        }

        // 合并已排队消息：中间结果只留最新，终稿/结束时才同步
        let mut coalesced = Transcript::default();
        let mut pending = None;
        let mut coalesced_updates = Vec::new();
        for parsed in sample() {
            let handled = coalesced.absorb(parsed);
            if queue_live_update(&mut pending, handled, coalesced.done) {
                coalesced_updates.push(pending.take().expect("要求同步时一定有文本"));
            }
        }
        if let Some(text) = pending.take() {
            coalesced_updates.push(text);
        }

        assert_eq!(
            coalesced.display_text(),
            seq_transcript.display_text(),
            "句子顺序与最终全文必须完全一致"
        );
        assert_eq!(
            coalesced_updates.last(),
            seq_updates.last(),
            "最后一次上屏的文字必须完全相同"
        );
        assert_eq!(
            coalesced_updates.last().map(String::as_str),
            Some(coalesced.display_text().as_str())
        );
        assert!(
            coalesced_updates.len() < seq_updates.len(),
            "多个中间结果应合并成更少的同步次数"
        );
        let final_text = coalesced.display_text();
        for piece in ["你好😀。", "𠮷野家", "结尾，𠮷。"] {
            assert!(final_text.contains(piece), "最终结果缺少「{piece}」：{final_text}");
        }
    }

    /// 没有中间消息时：终稿照旧立刻要求同步；没有文本的普通消息不触发同步。
    #[test]
    fn no_intermediate_messages_keeps_original_behavior() {
        let mut pending = None;
        assert!(!queue_live_update(&mut pending, None, false));
        assert!(pending.is_none());

        let mut transcript = Transcript::default();
        let handled = transcript.absorb(Parsed::Text {
            kind: Kind::Final,
            text: "直接定稿".into(),
            finished: true,
            id: Some(1),
        });
        assert!(queue_live_update(&mut pending, handled, transcript.done));
        assert_eq!(pending.as_deref(), Some("直接定稿"));
    }

    /// 结果改走剪贴板时必须**只提示、不弹窗**，而且提示要落在 `notice` 而不是 `error`。
    ///
    /// 这条守的是主人报的"这个提示会弹出软件窗口"：
    /// - 不能走 `error` —— 那不是故障（界面会红着脸报错、托盘也会变成出错态）；
    /// - 提示本身要留在快照里：主人打开设置窗时得能看到这句话。
    ///
    /// 更要紧的是：`Shared` 里**不该再有任何"请求显示窗口"的通道**（以前正是它把
    /// 设置窗顶到最前面）。`show_settings` / `take_show_request` 连同那个原子标志
    /// 已经删掉了 —— 这条用例把"只提示"这个契约钉在明面上。
    #[test]
    fn clipboard_handoff_only_notices_it_never_asks_for_the_window() {
        let shared = Shared::new(egui::Context::default());
        shared.notice("已复制到剪贴板，按 Ctrl+V 粘贴");
        let snap = shared.snapshot();
        assert_eq!(
            snap.notice.as_deref(),
            Some("已复制到剪贴板，按 Ctrl+V 粘贴"),
            "提示要留得下来，主人打开窗口时看得到"
        );
        assert!(snap.error.is_none(), "这不是故障，不该走 error 通道");
        assert!(!snap.recording, "提示不该把状态改回录音中");
    }

    /// 测试识别的结果单独存在快照里，开新会话时必须清掉，
    /// 否则下一次测试/录音还会把旧结果当成新的回显出来。
    #[test]
    fn test_result_is_cleared_per_session() {
        let shared = Shared::new(egui::Context::default());
        assert!(
            shared.snapshot().test_result.is_none(),
            "初始不该有测试结果"
        );
        shared.update(|s| s.test_result = Some("你好".into()));
        assert_eq!(shared.snapshot().test_result.as_deref(), Some("你好"));
        shared.begin_session();
        assert!(
            shared.snapshot().test_result.is_none(),
            "开新会话时上一次的测试识别结果必须退场"
        );
    }

    /// 录音状态必须同步到一个无锁原子镜像：键盘钩子靠它判断「按 Esc 要不要取消」，
    /// 钩子回调里绝不能抢 Mutex 锁。
    #[test]
    fn recording_flag_mirrors_state_for_the_hotkey_hook() {
        let shared = Shared::new(egui::Context::default());
        let flag = shared.recording_flag();
        assert!(!flag.load(Ordering::Relaxed), "初始不该显示为正在录音");
        shared.begin_session();
        assert!(flag.load(Ordering::Relaxed), "开始会话后 Esc 才应该能取消");
        // 松手后等待最终结果（recognizing）仍属于本次会话：腾讯等结束包期间
        // 主人按 Esc 必须还能取消，不能把 Esc 漏给前台程序。
        shared.update(|s| {
            s.recording = false;
            s.recognizing = true;
        });
        assert!(
            flag.load(Ordering::Relaxed),
            "等待最终结果时 Esc 仍应能取消本次会话"
        );
        shared.update(|s| s.recognizing = false);
        assert!(
            !flag.load(Ordering::Relaxed),
            "会话彻底结束后 Esc 必须恢复成普通按键放行"
        );
    }

    /// 上一次的剪贴板提示必须在下次录音开始时退场，
    /// 否则托盘会一直挂着"已复制到剪贴板"，主人以为这次也没输入
    #[test]
    fn begin_session_clears_the_previous_notice() {
        let shared = Shared::new(egui::Context::default());
        shared.notice("已复制到剪贴板，按 Ctrl+V 粘贴");
        shared.begin_session();
        let snap = shared.snapshot();
        assert!(snap.recording, "新会话要立刻进入录音状态");
        assert!(
            snap.notice.is_none(),
            "上一次的提示没清掉，托盘会一直挂着旧话"
        );
        assert!(snap.error.is_none());
        assert!(snap.started.is_none(), "计时要从麦克风与服务都就绪后才开始");
    }

    /// 失败收尾：**已经识别到的内容一个字都不能丢**。
    ///
    /// 回归（报告第 1 条）：旧实现在会话中途失败（麦克风异常 / 推流失败 / 推流超时）
    /// 时直接 `return` —— 跳过了取回服务端最终结果这一步，主人手里只剩半句中间结果。
    /// 现在失败也要把结果交付出去，并把"识别到了多少字"说清楚。
    ///
    /// 用 `test = true` 跑：这条路不会注入、不会碰剪贴板（测试模式对主人的承诺
    /// 就是"一个字都不往外打"），所以可以放心在单测里走。
    #[tokio::test]
    async fn a_failed_session_still_reports_what_was_recognized() {
        let shared = Shared::new(egui::Context::default());
        let mut cfg = Config::default();
        cfg.options.keep_on_clipboard = false; // 别让测试去动真实剪贴板
        let mut t = typer::LiveTyper::muted();
        deliver_after_failure(
            &shared,
            &cfg,
            &mut t,
            Duration::from_millis(800),
            true,
            "你好世界",
            "麦克风异常：设备被独占",
        )
        .await;
        let snap = shared.snapshot();
        let msg = snap.error.expect("失败原因必须报出来");
        assert!(msg.contains("麦克风异常"), "原因要原样带上：{msg}");
        assert!(msg.contains("4 字"), "要告诉主人这次识别到了多少字：{msg}");
        assert!(!snap.recording, "失败之后不能还显示成'录音中'");
    }

    /// 失败收尾：什么都没识别到时，报的就是失败原因本身 ——
    /// 不能含糊地说"没有识别到内容"，那会让主人以为是自己没说话
    /// （其实是设备/网络出了问题）
    #[tokio::test]
    async fn a_failed_session_without_text_reports_the_reason_itself() {
        let shared = Shared::new(egui::Context::default());
        let cfg = Config::default();
        let mut t = typer::LiveTyper::muted();
        deliver_after_failure(
            &shared,
            &cfg,
            &mut t,
            Duration::from_millis(800),
            true,
            "   ",
            "发送音频超时（网络不通），已结束本次录音",
        )
        .await;
        assert_eq!(
            shared.snapshot().error.as_deref(),
            Some("发送音频超时（网络不通），已结束本次录音")
        );
    }

    /// 等最终结果的窗口：链路坏掉时收短，但**绝不能是 0** ——
    /// 服务端可能已经把最后一句定稿了，这个窗口是我们唯一能把它取回来的机会
    #[test]
    fn final_wait_shrinks_but_never_vanishes_when_the_link_is_broken() {
        assert_eq!(final_wait(false), FINAL_WAIT);
        assert_eq!(final_wait(true), BROKEN_LINK_FINAL_WAIT);
        assert!(!final_wait(true).is_zero(), "窗口再短也得留出取结果的机会");
        assert!(
            final_wait(true) < final_wait(false),
            "链路已经坏掉时不该陪它干等满 8 秒"
        );
    }

    /// 交付判断只有一份实现：安静打字器（测试模式）+ 关掉"留一份"时，
    /// 结果应报成"已交付"，而且**不碰剪贴板**（单测绝不许动主人真实的剪贴板）。
    #[tokio::test]
    async fn deliver_result_reports_typed_without_touching_the_clipboard() {
        let shared = Shared::new(egui::Context::default());
        let mut cfg = Config::default();
        cfg.options.keep_on_clipboard = false; // 别让测试去动真实剪贴板
        let mut t = typer::LiveTyper::muted();
        let delivery = deliver_result(&shared, &cfg, &mut t, "你好世界").await;
        match delivery {
            Delivery::Typed { clipboard } => {
                assert!(clipboard.is_none(), "没开「留一份」时不该去写剪贴板");
            }
            _ => panic!("测试模式的收尾必须是「已交付」，不能是放弃输入或失败"),
        }
        assert!(shared.snapshot().error.is_none(), "交付成功不该报错");
    }

    /// 回归：失败收尾但已识别到文字时，文字要记进历史（提示让主人去历史里找回时要找得到）。
    #[tokio::test]
    async fn failed_session_still_records_recognized_text_in_history() {
        let shared = Shared::new(egui::Context::default());
        let mut cfg = Config::default();
        cfg.options.keep_on_clipboard = false; // 单测绝不动真实剪贴板
        let mut t = typer::LiveTyper::muted();
        deliver_after_failure(
            &shared,
            &cfg,
            &mut t,
            Duration::from_millis(500),
            false,
            "失败也识别到了这几个字",
            "发送音频超时（网络不通）",
        )
        .await;
        let history = shared.history().entries();
        assert_eq!(history.len(), 1, "失败会话识别到的文字必须写入历史留底");
        assert_eq!(history[0].text, "失败也识别到了这几个字");
    }

    /// 读线程结束时怎么定性（回归，评审发现）：连接被中断以前被当成正常收场 ——
    /// 收尾会对着一条死链路干等，最后还可能报一句误导的"没有识别到内容，
    /// 请靠近麦克风再说一次"（其实是连接没了）。
    #[test]
    fn a_silent_connection_drop_counts_as_a_failure() {
        assert!(
            matches!(ending_after_reader_closed(true, false), Ending::Normal),
            "服务端明确结束 = 有交代的收场"
        );
        assert!(
            matches!(ending_after_reader_closed(false, true), Ending::Normal),
            "服务端报过错 = 也有交代"
        );
        match ending_after_reader_closed(false, false) {
            Ending::LinkBroken(reason) => {
                assert!(reason.contains("中断"), "要说清是连接断了：{reason}");
            }
            Ending::Normal => panic!("什么都没交代就断线，绝不能当成正常收场"),
        }
    }

    /// 后台识别线程（或它内部的运行时）起不来时，**界面必须看得见**。
    ///
    /// 回归（报告第 2 条）：这条链断了之后，按快捷键、点测试、托盘命令全都
    /// 石沉大海，而窗口一切正常 —— 主人只会觉得"软件坏了，按了没反应"。
    ///
    /// 线程创建失败没法在单测里人为制造，所以这里钉的是"上报"这一步：
    /// 只要走进这条上报，快照里就必须有一条能看懂、能指导下一步的错误。
    #[test]
    fn a_dead_session_thread_is_reported_to_the_ui() {
        let shared = Shared::new(egui::Context::default());
        report_session_start_failure(&shared, "操作系统拒绝创建线程");
        let snap = shared.snapshot();
        let msg = snap
            .error
            .expect("启动失败必须写进界面状态（不能只写日志）");
        assert!(msg.contains("操作系统拒绝创建线程"), "原因要带上：{msg}");
        assert!(
            msg.contains("快捷键"),
            "要说清楚后果（按键会没反应）：{msg}"
        );
        assert!(msg.contains("重启"), "要给主人一条能走的路：{msg}");
        assert!(!snap.recording, "启动失败不能谎称在录音");
    }

    /// 全局键盘钩子没装上时，会话线程要把它写进界面状态。
    ///
    /// 回归（报告第 8 条）：钩子安装失败以前只写日志、程序"一切正常"，实际一个键
    /// 都没接管 —— 主人只会觉得"按快捷键没反应"。这条用例走的是真正的会话线程
    /// （端到端），只喂一条 `Cmd::StartupFailure`，不碰麦克风与网络。
    #[tokio::test]
    async fn a_hook_install_failure_reaches_the_ui_through_the_worker() {
        let shared = Arc::new(Shared::new(egui::Context::default()));
        let cfg = Arc::new(Mutex::new(Config::default()));
        let (tx, rx) = unbounded_channel();
        tx.send(Cmd::StartupFailure(
            "全局快捷键没能装上（SetWindowsHookExW 失败）：按快捷键不会有任何反应".into(),
        ))
        .unwrap();
        drop(tx); // 队列排空后 worker 自己退出
        worker(cfg, shared.clone(), None, rx).await;
        let msg = shared.snapshot().error.expect("钩子装不上必须写进界面状态");
        assert!(msg.contains("没能装上"), "原因要原样带到界面上：{msg}");
    }

    /// 命令通道关闭（程序退出）必须按取消处理，不能在退出过程中继续收尾/交付。
    #[test]
    fn closed_command_channel_is_treated_as_shutdown_cancel() {
        let shared = Shared::new(egui::Context::default());
        let (tx, mut rx) = unbounded_channel::<Cmd>();
        drop(tx);
        assert!(
            drain_pending_commands(&mut rx, &shared),
            "命令通道关闭必须被视为取消/停止会话"
        );
        // 通道已关闭且再次检查仍应返回取消，避免调用方继续收尾
        assert!(drain_pending_commands(&mut rx, &shared));
    }

    /// 收尾阶段队列里已经压着的 Esc 取消必须被收下，不能当普通按键丢掉。
    #[test]
    fn queued_cancel_during_wrapup_is_not_swallowed() {
        let shared = Shared::new(egui::Context::default());
        let (tx, mut rx) = unbounded_channel();
        tx.send(Cmd::Start(InputMode::Normal)).unwrap();
        assert!(
            !drain_pending_commands(&mut rx, &shared),
            "只有启动键时不能误判成取消"
        );
        tx.send(Cmd::Cancel).unwrap();
        assert!(
            drain_pending_commands(&mut rx, &shared),
            "收尾队列里的取消必须生效"
        );
        tx.send(Cmd::Stop).unwrap();
        assert!(
            !drain_pending_commands(&mut rx, &shared),
            "取消被消费后，后续普通按键不能再次触发取消"
        );
    }

    // —— v1.9.0 性能统计：会话记账口径 ——

    /// 样本数换算：16kHz 单声道每 16 个样本 = 1 毫秒；与录音相关等待时间无关。
    #[test]
    fn audio_samples_convert_to_exact_audio_milliseconds() {
        assert_eq!(samples_to_ms(0), 0);
        assert_eq!(samples_to_ms(16), 1);
        assert_eq!(samples_to_ms(16_000), 1_000);
        assert_eq!(samples_to_ms(1_600), 100);
        // 一帧 1600 样本 = 100ms，发送 10 帧 = 1 秒
        assert_eq!(samples_to_ms(1600 * 10), 1000);
    }

    /// 同一场会话只记一次：成功一次只加一条时长、一次成功次数，不因多个回调重复累加。
    #[test]
    fn one_session_records_usage_exactly_once() {
        let shared = Shared::new(egui::Context::default());
        let mut cfg = Config::default();
        cfg.qwen.model = "qwen-audio-3.1-asr-flash-streaming".into();
        record_perf_session(
            &shared,
            &cfg,
            samples_to_ms(1600 * 7),
            Outcome::Success,
            Some(Duration::from_millis(350)),
            Some(Duration::from_millis(520)),
            4,
        );
        let snap = shared.perf().snapshot();
        assert_eq!(snap.models.len(), 1);
        assert_eq!(snap.models[0].audio_ms, 700, "7 帧 100ms = 700ms");
        assert_eq!(snap.models[0].messages, 1);
        assert_eq!(snap.models[0].chars, 4, "成功识别要累计识别字数");
        assert_eq!(snap.successes, 1, "只记一次成功");
        assert_eq!(snap.failures, 0);
    }

    /// 会话中途主人换了服务商/模型：本次会话仍按「会话开头的 cfg」归属，
    /// 不会串到新模型头上；之后再跑新模型时两个模型各自累计。
    #[test]
    fn changing_model_midway_does_not_misattribute_usage() {
        let shared = Shared::new(egui::Context::default());
        let mut cfg_a = Config::default();
        cfg_a.qwen.model = "model-a".into();
        // 会话 A 开始后、结束前，主人把配置改成 model-b
        let mut cfg_b = cfg_a.clone();
        cfg_b.qwen.model = "model-b".into();
        // 会话 A 用的是会话开头克隆的那份 cfg_a 记账
        record_perf_session(&shared, &cfg_a, 2_000, Outcome::Success, None, None, 0);
        // 新会话用 cfg_b
        record_perf_session(&shared, &cfg_b, 5_000, Outcome::Success, None, None, 0);
        let snap = shared.perf().snapshot();
        let a = snap.models.iter().find(|m| m.model == "model-a").unwrap();
        let b = snap.models.iter().find(|m| m.model == "model-b").unwrap();
        assert_eq!(a.audio_ms, 2_000, "旧模型数据不能被新模型覆盖");
        assert_eq!(b.audio_ms, 5_000, "新模型独立累计");
        assert_eq!(snap.successes, 2);
    }

    /// 三家服务商的模型 ID 从配置/注册信息读取：同服务商不同模型、不同服务商互不影响。
    #[test]
    fn provider_active_model_comes_from_config_and_records_are_separate() {
        let shared = Shared::new(egui::Context::default());
        let mut qwen = Config::default();
        qwen.qwen.model = "qwen-custom-a".into();
        assert_eq!(Provider::Qwen.active_model(&qwen), "qwen-custom-a");
        let doubao = Config {
            provider: Provider::Doubao,
            ..Config::default()
        };
        assert_eq!(
            Provider::Doubao.active_model(&doubao),
            crate::config::DOUBAO_MODEL
        );
        let tencent = Config {
            provider: Provider::Tencent,
            ..Config::default()
        };
        assert_eq!(
            Provider::Tencent.active_model(&tencent),
            crate::config::TENCENT_ENGINE
        );

        record_perf_session(&shared, &qwen, 1_000, Outcome::Success, None, None, 0);
        record_perf_session(&shared, &doubao, 2_000, Outcome::Success, None, None, 0);
        record_perf_session(&shared, &tencent, 3_000, Outcome::Success, None, None, 0);
        let snap = shared.perf().snapshot();
        assert_eq!(snap.models.len(), 3);
        let get = |p: Provider| {
            snap.models
                .iter()
                .find(|m| m.provider == p)
                .map(|m| m.audio_ms)
                .unwrap()
        };
        assert_eq!(get(Provider::Qwen), 1_000);
        assert_eq!(get(Provider::Doubao), 2_000);
        assert_eq!(get(Provider::Tencent), 3_000);
    }

    /// 失败任务按实际提交的音频时长累计；失败不算成功次数，失败原因写进最近失败记录；
    /// 失败原因里的密钥不会泄露。
    #[test]
    fn failed_session_keeps_submitted_audio_and_records_sanitized_reason() {
        let shared = Shared::new(egui::Context::default());
        let mut cfg = Config::default();
        cfg.qwen.api_key = "sk-leak-me-not-12345".into();
        record_perf_session(
            &shared,
            &cfg,
            samples_to_ms(1600 * 3),
            failure_outcome(&cfg, "发送音频失败 sk-leak-me-not-12345"),
            Some(Duration::from_millis(200)),
            None,
            0,
        );
        let snap = shared.perf().snapshot();
        assert_eq!(snap.models.len(), 1);
        assert_eq!(snap.models[0].audio_ms, 300, "失败前已提交的 300ms 要保留");
        assert_eq!(snap.successes, 0);
        assert_eq!(snap.failures, 1);
        let f = snap.last_failure.expect("失败应写入最近一次识别失败");
        assert!(
            !f.reason.contains("sk-leak-me-not-12345"),
            "失败原因泄露密钥：{}",
            f.reason
        );
        assert!(
            !f.explanation.contains("sk-leak-me-not-12345"),
            "说明泄露密钥：{}",
            f.explanation
        );
        assert!(
            f.at.len() >= 19,
            "失败时间应是 YYYY-MM-DD HH:MM:SS：{}",
            f.at
        );
        assert_eq!(f.model, Provider::Qwen.active_model(&cfg));
    }

    /// 取消：只累计已提交音频时长，不算成功也不算失败，也不更新失败记录。
    #[test]
    fn cancelled_session_counts_usage_but_not_success_or_failure() {
        let shared = Shared::new(egui::Context::default());
        let cfg = Config::default();
        record_perf_session(
            &shared,
            &cfg,
            samples_to_ms(1600 * 4),
            Outcome::Cancelled,
            None,
            None,
            0,
        );
        let snap = shared.perf().snapshot();
        assert_eq!(snap.models.len(), 1);
        assert_eq!(snap.models[0].audio_ms, 400);
        assert_eq!(snap.successes, 0);
        assert_eq!(snap.failures, 0);
        assert!(snap.last_failure.is_none(), "取消不能写进最近识别失败");
        assert!(
            snap.stats_for(None).success_rate().is_none(),
            "无有效任务时成功率应为空"
        );
        assert!(
            snap.stats_for(Some(Provider::Qwen)).effective_tasks() == 0,
            "取消不计入任何服务商的有效任务"
        );
    }

    /// 连接失败发生在提交音频之前：只记失败，不产生使用时长记录。
    #[test]
    fn connect_failure_before_audio_adds_no_usage_time() {
        let shared = Shared::new(egui::Context::default());
        let cfg = Config::default();
        record_perf_session(
            &shared,
            &cfg,
            0,
            failure_outcome(&cfg, "连接 ASR 服务超时（5 秒）"),
            None,
            None,
            0,
        );
        let snap = shared.perf().snapshot();
        assert!(
            snap.models.iter().all(|m| m.audio_ms == 0),
            "未提交音频不能凭空增加使用时长"
        );
        assert_eq!(snap.models.len(), 1);
        assert_eq!(snap.models[0].messages, 1, "失败也要算进累计识别条数");
        assert_eq!(snap.models[0].chars, 0, "失败没有识别字数");
        assert_eq!(snap.failures, 1);
        assert_eq!(snap.last_failure.unwrap().reason, "连接超时");
    }

    // ——— 插件语音输入（v2）：输入模式隔离与通用插件快捷键 ———

    use crate::plugins::test_support::{
        example_plugin_exe, install_example_plugin, test_plugin_dir,
    };
    use serde_json::json;

    fn plugin_mgr(name: &str) -> (crate::plugins::PluginManager, std::path::PathBuf) {
        let base = test_plugin_dir(name);
        let _ = std::fs::remove_dir_all(&base);
        let program = base.join("program");
        let data = base.join("data");
        std::fs::create_dir_all(&program).unwrap();
        let mgr = crate::plugins::PluginManager::new(program.clone(), Some(data));
        (mgr, base)
    }

    /// 普通语音输入（InputMode::Normal）永远不调用业务插件：即使已启用并选定文本处理插件，
    /// 也不启动进程、不拦截识别原文（这是随机中英文输出问题的直接回归）。
    #[tokio::test]
    async fn normal_input_never_calls_plugin_and_keeps_plain_text() {
        let (mgr, base) = plugin_mgr("normal-isolation");
        install_example_plugin(mgr.program_root(), "demo-plugin");
        mgr.refresh();
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        mgr.set_active_text_plugin(Some("demo-plugin")).unwrap();
        assert_eq!(mgr.running_count(), 0);

        // 普通模式会话：不会启动插件进程、也不会把 hello 变成 HELLO
        let cfg = Config::default();
        assert!(cfg.plugin_voice.enabled);
        let shared = Shared::new(egui::Context::default());
        let (_tx, _rx) = unbounded_channel::<Cmd>();
        shared.begin_session_with_mode(InputMode::Normal);
        assert_eq!(shared.activity().mode, InputMode::Normal);
        assert!(!shared.snapshot().plugin_processing);
        assert_eq!(mgr.running_count(), 0);
        assert_eq!(
            mgr.active_text_plugin_ready().as_deref(),
            Some("demo-plugin")
        );
        mgr.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 插件语音输入：只调用选定的单个插件（即使存在多个文本插件也不串联）。
    #[test]
    fn plugin_voice_calls_only_the_selected_single_plugin() {
        let (mgr, base) = plugin_mgr("single-plugin");
        install_example_plugin(mgr.program_root(), "a-plugin");
        install_example_plugin(mgr.program_root(), "b-plugin");
        mgr.refresh();
        mgr.set_enabled("a-plugin", true, None).unwrap();
        mgr.set_enabled("b-plugin", true, None).unwrap();
        let candidates = mgr.text_transform_candidates();
        assert_eq!(candidates.len(), 2);
        assert!(candidates.iter().any(|(id, _)| id == "a-plugin"));
        assert!(candidates.iter().any(|(id, _)| id == "b-plugin"));

        mgr.set_active_text_plugin(Some("b-plugin")).unwrap();
        let outcome = mgr.transform_text_with_active_plugin("hello", None);
        match outcome {
            crate::plugins::TransformOutcome::Transformed { text, plugins } => {
                assert_eq!(text, "HELLO");
                assert_eq!(
                    plugins,
                    vec!["b-plugin".to_string()],
                    "只能调用选定的单个插件"
                );
            }
            other => panic!("应返回选定插件的处理结果：{other:?}"),
        }
        mgr.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 插件语音输入没有可用插件时：明确提示，不退回普通语音输入。
    #[test]
    fn plugin_voice_without_plugin_reports_clear_message() {
        let (mgr, base) = plugin_mgr("no-plugin");
        let mut cfg = Config::default();
        let msg = plugin_unavailable_message(&cfg, Some(&mgr)).expect("没有插件时应给出提示");
        assert_eq!(msg, NO_TEXT_PLUGIN_MSG);
        assert!(
            msg.contains("请先在插件管理中选择并启用一个文本处理插件"),
            "{msg}"
        );

        // 选定的插件被禁用/卸载后：提示重新选择
        install_example_plugin(mgr.program_root(), "demo-plugin");
        mgr.refresh();
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        mgr.set_active_text_plugin(Some("demo-plugin")).unwrap();
        assert!(plugin_unavailable_message(&cfg, Some(&mgr)).is_none());
        mgr.set_enabled("demo-plugin", false, None).unwrap();
        let msg = plugin_unavailable_message(&cfg, Some(&mgr)).expect("禁用后应提示重新选择");
        assert!(msg.contains("重新选择"), "{msg}");

        // 快捷键未启用：提示未启用，不悄悄退回普通输入
        cfg.plugin_voice.enabled = false;
        let msg = plugin_unavailable_message(&cfg, Some(&mgr)).unwrap();
        assert!(msg.contains("插件语音快捷键未启用"), "{msg}");
        mgr.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 插件语音输入：插件失败/超时按协议回退原文；取消不输出任何文字。
    #[tokio::test]
    async fn plugin_voice_falls_back_on_failure_and_cancels_silently() {
        let (mgr, base) = plugin_mgr("fallback-cancel");
        let dir = install_example_plugin(mgr.program_root(), "demo-plugin");
        mgr.refresh();
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        mgr.set_active_text_plugin(Some("demo-plugin")).unwrap();
        let shared = Shared::new(egui::Context::default());
        let (_tx, mut rx) = unbounded_channel();

        // 成功：返回插件处理文本
        let outcome = run_plugin_text_with_cancel(&mgr, "hello", &mut rx, &shared).await;
        match outcome {
            PluginTextResult::Text(t) => assert_eq!(t, "HELLO"),
            PluginTextResult::Cancelled => panic!("不应被取消"),
        }
        assert!(!shared.snapshot().plugin_processing);

        // 插件失败：把配置能力删掉后 active 插件资格失效；用已失效插件路径验证回退原文
        let mut m: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("plugin.json")).unwrap())
                .unwrap();
        m["capabilities"] = json!(["echo"]);
        std::fs::write(dir.join("plugin.json"), m.to_string()).unwrap();
        mgr.refresh();
        let outcome = run_plugin_text_with_cancel(&mgr, "原样文字", &mut rx, &shared).await;
        match outcome {
            PluginTextResult::Text(t) => assert_eq!(t, "原样文字", "失败时按协议回退原文"),
            PluginTextResult::Cancelled => panic!("不应被取消"),
        }

        // 取消：处理期间收到 Cmd::Cancel 立刻返回 Cancelled、不输出文字
        install_example_plugin(mgr.program_root(), "slow-plugin");
        mgr.refresh();
        let slow_dir = mgr.program_root().join("slow-plugin");
        let mut sm: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(slow_dir.join("plugin.json")).unwrap())
                .unwrap();
        sm["text_transform_timeout_ms"] = json!(4000);
        sm["permissions"] = json!(["read_input_text", "return_text", "own_config"]);
        sm["events"] = json!([]);
        std::fs::write(slow_dir.join("plugin.json"), sm.to_string()).unwrap();
        mgr.refresh();
        mgr.set_enabled("slow-plugin", true, None).unwrap();
        mgr.write_config("slow-plugin", &json!({"test_text_delay_ms": 2000}))
            .unwrap();
        mgr.set_active_text_plugin(Some("slow-plugin")).unwrap();
        let (tx, mut rx) = unbounded_channel();
        let shared2 = Shared::new(egui::Context::default());
        let started = std::time::Instant::now();
        let sender = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let _ = tx.send(Cmd::Cancel);
        });
        let outcome = run_plugin_text_with_cancel(&mgr, "需要取消", &mut rx, &shared2).await;
        sender.await.unwrap();
        assert!(matches!(outcome, PluginTextResult::Cancelled));
        assert!(started.elapsed() < std::time::Duration::from_millis(1200));
        assert!(shared2.take_cancelled());
        assert!(!shared2.snapshot().plugin_processing);

        // 取消后下一次调用仍正常，不被过期结果污染
        mgr.write_config("slow-plugin", &json!({})).unwrap();
        let (_tx2, mut rx2) = unbounded_channel();
        match run_plugin_text_with_cancel(&mgr, "world", &mut rx2, &shared2).await {
            PluginTextResult::Text(t) => assert_eq!(t, "WORLD"),
            PluginTextResult::Cancelled => panic!("下一次调用不应被取消"),
        }
        mgr.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 插件返回空文本时必须保留原文：最终交付走的仍是“已输入”分支，历史也写入原文。
    /// 测试用静音 typer 验证交付分支，不向真实桌面注入、不碰系统剪贴板。
    #[tokio::test]
    async fn plugin_empty_output_keeps_original_for_delivery_and_history() {
        let (mgr, base) = plugin_mgr("empty-original");
        install_example_plugin(mgr.program_root(), "demo-plugin");
        mgr.refresh();
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        mgr.set_active_text_plugin(Some("demo-plugin")).unwrap();
        mgr.write_config("demo-plugin", &json!({"test_text_mode": "empty"}))
            .unwrap();

        let shared = Shared::new(egui::Context::default());
        let (_tx, mut rx) = unbounded_channel();
        let original = "原始语音识别文本";
        let processed = match run_plugin_text_with_cancel(&mgr, original, &mut rx, &shared).await {
            PluginTextResult::Text(t) => t,
            PluginTextResult::Cancelled => panic!("不应被取消"),
        };
        assert_eq!(processed, original, "插件空输出不能覆盖识别原文");

        // 与正式成功路径一致：先交付，再写历史；关掉“留一份到剪贴板”避免测试碰系统剪贴板
        let mut cfg = Config::default();
        cfg.options.keep_on_clipboard = false;
        let mut typer = typer::LiveTyper::muted();
        assert!(matches!(
            deliver_result(&shared, &cfg, &mut typer, &processed).await,
            Delivery::Typed { clipboard: None }
        ));
        shared
            .history()
            .record_checked(
                history::now_local_timestamp(),
                Duration::from_secs(1),
                processed,
            )
            .unwrap();
        let entries = shared.history().entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text, original);

        mgr.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 处理期间进入通用「插件处理中」状态，结束后复位；不出现「翻译中」字样。
    #[tokio::test]
    async fn plugin_processing_state_is_generic_and_reset() {
        let (mgr, base) = plugin_mgr("processing-state");
        let dir = install_example_plugin(mgr.program_root(), "slow-plugin");
        mgr.refresh();
        let mut m: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("plugin.json")).unwrap())
                .unwrap();
        m["capabilities"] = json!(["text_transform"]);
        m["events"] = json!([]);
        m["permissions"] = json!(["read_input_text", "return_text", "own_config"]);
        m["text_transform_timeout_ms"] = json!(4000);
        std::fs::write(dir.join("plugin.json"), m.to_string()).unwrap();
        mgr.refresh();
        mgr.set_enabled("slow-plugin", true, None).unwrap();
        mgr.set_active_text_plugin(Some("slow-plugin")).unwrap();
        mgr.write_config("slow-plugin", &json!({"test_text_delay_ms": 600}))
            .unwrap();
        let shared = Arc::new(Shared::new(egui::Context::default()));
        let shared_for_task = shared.clone();
        let mgr_for_task = mgr.clone();
        let (_tx, mut rx) = unbounded_channel();
        let task = tokio::spawn(async move {
            run_plugin_text_with_cancel(&mgr_for_task, "hello", &mut rx, &shared_for_task).await
        });
        // 轮询等待进入处理中（插件需要 600ms）
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if shared.snapshot().plugin_processing {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "应进入「插件处理中」状态"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let outcome = task.await.unwrap();
        assert!(matches!(outcome, PluginTextResult::Text(t) if t == "HELLO"));
        assert!(!shared.snapshot().plugin_processing);
        mgr.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 后台写盘：内存立即可见、flush 后按顺序落盘、退出/析构时自动收尾，清空不被旧写入复活。
    #[test]
    fn background_persistence_flushes_on_exit_and_keeps_order() {
        let base = test_plugin_dir("persist-stage6");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let hist_path = base.join("history.json");
        let perf_path = base.join("perf.json");
        let cfg = Config::default();

        {
            let shared = Shared::with_storage(
                egui::Context::default(),
                History::load_from(hist_path.clone()),
                crate::perf::Perf::load_from(perf_path.clone()),
            );
            shared.record_history(
                "2026-12-29 10:00:00".into(),
                Duration::from_secs(1),
                "第一句😀".into(),
            );
            shared.record_history(
                "2026-12-29 10:00:01".into(),
                Duration::from_secs(1),
                "第二句𠮷".into(),
            );
            record_perf_session(
                &shared,
                &cfg,
                1000,
                Outcome::Success,
                Some(Duration::from_millis(100)),
                Some(Duration::from_millis(200)),
                3,
            );
            record_perf_session(
                &shared,
                &cfg,
                2000,
                Outcome::Success,
                Some(Duration::from_millis(300)),
                Some(Duration::from_millis(400)),
                5,
            );
            assert_eq!(shared.history().entries()[0].text, "第二句𠮷");
            assert_eq!(shared.perf().snapshot().successes, 2);
            shared.flush_persistence();
            let reloaded_h = History::load_from(hist_path.clone());
            let entries = reloaded_h.entries();
            let texts: Vec<&str> = entries.iter().map(|e| e.text.as_str()).collect();
            assert_eq!(texts, vec!["第二句𠮷", "第一句😀"]);
            let snap = crate::perf::Perf::load_from(perf_path.clone()).snapshot();
            assert_eq!(snap.successes, 2);
            assert_eq!(snap.models[0].audio_ms, 3000);
            assert_eq!(snap.models[0].chars, 8);
        }

        // 程序退出路径的兜底：不显式 flush，Shared 析构时也必须把后台待写内容写完
        {
            let shared = Shared::with_storage(
                egui::Context::default(),
                History::load_from(hist_path.clone()),
                crate::perf::Perf::load_from(perf_path.clone()),
            );
            shared.record_history(
                "2026-12-29 10:00:02".into(),
                Duration::from_secs(1),
                "退出前第三条".into(),
            );
            record_perf_session(
                &shared,
                &cfg,
                500,
                Outcome::Success,
                Some(Duration::from_millis(50)),
                Some(Duration::from_millis(60)),
                2,
            );
        }
        let reloaded_h = History::load_from(hist_path.clone());
        assert_eq!(reloaded_h.entries().len(), 3);
        assert_eq!(reloaded_h.entries()[0].text, "退出前第三条");
        let snap = crate::perf::Perf::load_from(perf_path.clone()).snapshot();
        assert_eq!(snap.successes, 3);
        assert_eq!(snap.models[0].audio_ms, 3500);

        // 有待写盘记录时清空：后台写入/收尾不能把旧记录复活
        let shared = Shared::with_storage(
            egui::Context::default(),
            History::load_from(hist_path.clone()),
            crate::perf::Perf::load_from(perf_path.clone()),
        );
        shared.record_history(
            "2026-12-29 10:00:03".into(),
            Duration::from_secs(1),
            "待清理".into(),
        );
        shared.history().clear().unwrap();
        shared.flush_persistence();
        assert!(History::load_from(hist_path.clone()).entries().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn plugin_system_does_not_require_example_plugin_at_runtime() {
        // 主程序运行不依赖示例插件；这里只确认示例 exe 仅存在于测试夹具里
        assert!(
            example_plugin_exe().is_some(),
            "tests need the template exe to validate plugin hooks"
        );
    }

    // ——— 第二阶段后台持久化补测 ———

    fn persist_test_dir(name: &str) -> std::path::PathBuf {
        let base = test_plugin_dir(name);
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    /// 轮询磁盘文件直到历史 JSON 里包含全部期望文本（用于等待后台线程写入）。
    fn wait_for_history_on_disk(path: &std::path::Path, expected: &[&str]) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                    let texts: Vec<&str> = value["entries"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|e| e["text"].as_str())
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    if expected.iter().all(|want| texts.contains(want)) {
                        return;
                    }
                }
            }
            assert!(
                Instant::now() < deadline,
                "后台写盘线程未在限时内把历史写入磁盘，期望包含：{expected:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 轮询磁盘文件直到历史条目与给定内存快照完全一致。
    fn wait_for_history_matches(path: &std::path::Path, expected: &Arc<Vec<history::Entry>>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let want: Vec<serde_json::Value> = expected
            .iter()
            .map(|entry| serde_json::to_value(entry).unwrap())
            .collect();
        loop {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                    if let Some(entries) = value["entries"].as_array() {
                        if entries.as_slice() == want.as_slice() {
                            return;
                        }
                    }
                }
            }
            assert!(
                Instant::now() < deadline,
                "后台线程未在限时内把历史磁盘状态追平内存"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 轮询磁盘文件直到性能统计的成功次数达到期望值。
    fn wait_for_perf_successes(path: &std::path::Path, expected: u64) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                    if value["successes"].as_u64() == Some(expected) {
                        return;
                    }
                }
            }
            assert!(
                Instant::now() < deadline,
                "后台写盘线程未在限时内把性能统计写入磁盘（期望 successes={expected}）"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 后台线程自动写历史：不调用 flush_persistence、不依赖 Shared 析构，
    /// 直接读磁盘文件即可看到最新记录（两次通知都能被后台线程处理）。
    #[test]
    fn background_worker_flushes_history_without_explicit_flush() {
        let base = persist_test_dir("bg-history-auto");
        let hist_path = base.join("history.json");
        let perf_path = base.join("perf.json");
        let shared = Shared::with_storage(
            egui::Context::default(),
            History::load_from(hist_path.clone()),
            crate::perf::Perf::load_from(perf_path),
        );
        shared.record_history(
            "2026-12-29 15:00:00".into(),
            Duration::from_secs(1),
            "后台线程自动写入第一条".into(),
        );
        wait_for_history_on_disk(&hist_path, &["后台线程自动写入第一条"]);
        shared.record_history(
            "2026-12-29 15:00:01".into(),
            Duration::from_secs(2),
            "后台线程自动写入第二条".into(),
        );
        wait_for_history_on_disk(
            &hist_path,
            &["后台线程自动写入第一条", "后台线程自动写入第二条"],
        );
        // 断言时 Shared 仍存活：落盘完全由后台线程完成，不是析构或主动 flush 触发
        let reloaded = History::load_from(hist_path.clone());
        let entries = reloaded.entries();
        let texts: Vec<&str> = entries.iter().map(|entry| entry.text.as_str()).collect();
        assert_eq!(
            texts,
            vec!["后台线程自动写入第二条", "后台线程自动写入第一条"]
        );
        drop(shared);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 后台线程自动写性能统计：不调用 flush_persistence、不依赖 Shared 析构，
    /// 等待后台线程处理通知后直接读磁盘文件即可看到最新统计。
    #[test]
    fn background_worker_flushes_perf_without_explicit_flush() {
        let base = persist_test_dir("bg-perf-auto");
        let hist_path = base.join("history.json");
        let perf_path = base.join("perf.json");
        let shared = Shared::with_storage(
            egui::Context::default(),
            History::load_from(hist_path),
            crate::perf::Perf::load_from(perf_path.clone()),
        );
        let cfg = Config::default();
        record_perf_session(
            &shared,
            &cfg,
            1000,
            Outcome::Success,
            Some(Duration::from_millis(100)),
            Some(Duration::from_millis(200)),
            3,
        );
        wait_for_perf_successes(&perf_path, 1);
        record_perf_session(
            &shared,
            &cfg,
            2000,
            Outcome::Success,
            Some(Duration::from_millis(300)),
            Some(Duration::from_millis(400)),
            5,
        );
        wait_for_perf_successes(&perf_path, 2);
        // 断言时 Shared 仍存活：落盘完全由后台线程完成
        let snap = crate::perf::Perf::load_from(perf_path.clone()).snapshot();
        assert_eq!(snap.successes, 2);
        assert_eq!(snap.models[0].audio_ms, 3000);
        assert_eq!(snap.models[0].messages, 2);
        assert_eq!(snap.models[0].chars, 8);
        drop(shared);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 多线程连续记录历史与性能统计，真实后台写盘线程并发处理通知：
    /// 不显式 flush，最终磁盘必须追平内存且没有记录丢失。
    #[test]
    fn background_worker_handles_multi_threaded_history_and_perf_records() {
        let base = persist_test_dir("bg-multi-records");
        let hist_path = base.join("history.json");
        let perf_path = base.join("perf.json");
        let shared = Arc::new(Shared::with_storage(
            egui::Context::default(),
            History::load_from(hist_path.clone()),
            crate::perf::Perf::load_from(perf_path.clone()),
        ));
        const HISTORY_THREADS: usize = 2;
        const PER_THREAD: usize = 15;
        let barrier = Arc::new(Barrier::new(HISTORY_THREADS + 2));
        let mut handles = Vec::new();
        for t in 0..HISTORY_THREADS {
            let s = Arc::clone(&shared);
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                for i in 0..PER_THREAD {
                    s.record_history(
                        format!("2026-12-29 15:10:{t:02}{i:02}"),
                        Duration::from_millis(100 + i as u64),
                        format!("后台并发历史{t}-{i}"),
                    );
                }
            }));
        }
        {
            let s = Arc::clone(&shared);
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                let cfg = Config::default();
                for i in 0..PER_THREAD {
                    record_perf_session(
                        &s,
                        &cfg,
                        100 + i as u64,
                        Outcome::Success,
                        Some(Duration::from_millis(10)),
                        Some(Duration::from_millis(20)),
                        1,
                    );
                }
            }));
        }
        barrier.wait();
        for handle in handles {
            handle.join().unwrap();
        }
        let expected_texts: Vec<String> = (0..HISTORY_THREADS)
            .flat_map(|t| (0..PER_THREAD).map(move |i| format!("后台并发历史{t}-{i}")))
            .collect();
        let expected_refs: Vec<&str> = expected_texts.iter().map(String::as_str).collect();
        wait_for_history_on_disk(&hist_path, &expected_refs);
        wait_for_perf_successes(&perf_path, PER_THREAD as u64);

        let memory_entries = shared.history().entries();
        wait_for_history_matches(&hist_path, &memory_entries);
        assert_eq!(
            memory_entries.len(),
            HISTORY_THREADS * PER_THREAD,
            "并发历史记录不能互相覆盖丢失"
        );
        let mut texts: Vec<&str> = memory_entries
            .iter()
            .map(|entry| entry.text.as_str())
            .collect();
        texts.sort_unstable();
        texts.dedup();
        assert_eq!(
            texts.len(),
            HISTORY_THREADS * PER_THREAD,
            "并发历史记录文本必须去重后仍保持全额"
        );

        let snap = crate::perf::Perf::load_from(perf_path.clone()).snapshot();
        assert_eq!(snap, shared.perf().snapshot(), "性能统计内存与磁盘必须一致");
        assert_eq!(snap.successes, PER_THREAD as u64);
        let model = snap.models.first().expect("应有唯一统计模型");
        assert_eq!(
            model.audio_ms,
            (0..PER_THREAD).map(|i| 100 + i as u64).sum::<u64>()
        );
        assert_eq!(model.messages, PER_THREAD as u64);
        assert_eq!(model.chars, PER_THREAD as u64);
        drop(shared);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 真实后台写盘线程与清空/恢复替换/新记录并发交错：每轮结束后
    /// 磁盘历史都必须追平内存最终状态，旧写盘内容不能覆盖新状态。
    #[test]
    fn background_worker_concurrent_with_clear_and_restore_keeps_disk_in_sync() {
        let base = persist_test_dir("bg-clear-restore");
        let hist_path = base.join("history.json");
        let perf_path = base.join("perf.json");
        let shared = Arc::new(Shared::with_storage(
            egui::Context::default(),
            History::load_from(hist_path.clone()),
            crate::perf::Perf::load_from(perf_path),
        ));
        shared.record_history(
            "2026-12-29 15:20:00".into(),
            Duration::from_secs(1),
            "初始记录".into(),
        );
        wait_for_history_on_disk(&hist_path, &["初始记录"]);
        for round in 0..6 {
            shared.record_history(
                format!("2026-12-29 15:21:{round:02}"),
                Duration::from_secs(1),
                format!("后台待写{round}"),
            );
            let barrier = Arc::new(Barrier::new(3));
            let recorder = {
                let s = Arc::clone(&shared);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    s.record_history(
                        format!("2026-12-29 15:22:{round:02}"),
                        Duration::from_secs(1),
                        format!("并发新记录{round}"),
                    );
                })
            };
            let mutator = {
                let s = Arc::clone(&shared);
                let b = Arc::clone(&barrier);
                let restored = vec![history::Entry {
                    at: "2026-12-19 10:00:00".into(),
                    ms: 500,
                    text: format!("恢复快照{round}"),
                }];
                std::thread::spawn(move || {
                    b.wait();
                    if round % 2 == 0 {
                        s.history().clear().expect("并发清空应成功");
                    } else {
                        s.history()
                            .replace_all(restored)
                            .expect("并发恢复替换应成功");
                    }
                })
            };
            barrier.wait();
            recorder.join().unwrap();
            mutator.join().unwrap();
            let memory = shared.history().entries();
            wait_for_history_matches(&hist_path, &memory);
        }
        // 所有线程结束后再确认一次最终内存与磁盘一致
        let final_memory = shared.history().entries();
        wait_for_history_matches(&hist_path, &final_memory);
        drop(shared);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 豆包使用 50ms 采集帧（800 采样），千问/混元保持 100ms（1600 采样）；
    /// 收尾补发节奏按对应帧长计算，不能把 100ms 节奏套给 50ms 帧。
    #[test]
    fn doubao_uses_50ms_capture_frames_others_keep_100ms() {
        assert_eq!(capture_frame_samples(Provider::Doubao), 800);
        assert_eq!(capture_frame_samples(Provider::Qwen), 1600);
        assert_eq!(capture_frame_samples(Provider::Tencent), 1600);
        assert_eq!(
            audio::frame_duration(capture_frame_samples(Provider::Doubao)),
            Duration::from_millis(50)
        );
        assert_eq!(
            audio::frame_duration(capture_frame_samples(Provider::Qwen)),
            Duration::from_millis(100)
        );
        assert_eq!(
            audio::frame_duration(capture_frame_samples(Provider::Tencent)),
            Duration::from_millis(100)
        );
    }
}
