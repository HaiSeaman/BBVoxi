//! 插件管理器：发现、注册、状态机、权限、按需启动、空闲退出、事件分发、
//! 安装/卸载/更新回退与状态持久化。
//!
//! 对外能力：发现/刷新、启用禁用、按需启动与停止、空闲调度、事件分发、文本处理钩子、
//! 安装/更新/卸载、配置读写与状态持久化。部分接口（主动调用/配置读写/更新入口）
//! 属于框架对外能力，主界面当前只用到其中一部分，统一在下方标注。
//!
//! 轻量化要点：
//! - 构造时只扫描一次插件目录（不执行任何插件）；没有任何插件被启动时不创建
//!   任何后台线程、定时器或进程；
//! - 空闲退出由**单个**按需创建的调度线程负责，没有运行中插件时该线程自动退出；
//! - 事件分发/异步启动只按需创建短命工作线程，派发完即退出；
//! - 未启用插件时事件/文本处理钩子在进入锁之前就靠原子标志快速返回，零锁、零分配。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
#[cfg(test)]
use std::time::Instant;

use super::config::PluginConfigStore;
use super::manifest::{
    check_api_compatible, load_manifest, PluginManifest, MANIFEST_FILE, RUN_MODE_ON_DEMAND,
};
use super::protocol::{
    validate_text_limit, PERM_READ_INPUT_TEXT, PERM_RECEIVE_EVENTS, PERM_RETURN_TEXT,
    TEXT_TASK_TIMEOUT,
};
use super::runtime::{RunningPlugin, TaskError};

const STATE_FILE: &str = "state.json";
const STATE_VERSION: u32 = 1;
/// 调度线程最多睡多久做一次唤醒（实际上有事件时会被 condvar 立刻叫醒；
/// 空闲等待时最多 1 秒醒一次只是因为 Windows 条件变量不支持真正的无限等待之外的需求，
/// 每次醒来只做一次极轻的比较，不做任何 I/O）。
const REAPER_MAX_SLEEP: Duration = Duration::from_secs(1);

/// 插件状态。与界面展示/文档一一对应。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginState {
    /// 已发现（刚扫描、还没有被启用或禁用；状态规范保留项，扫描后未启用直接落为 已禁用）
    #[allow(dead_code)]
    Discovered,
    /// 已禁用（用户关闭或默认不启用）
    Disabled,
    /// 可用（已启用，进程尚未启动；按需启动）
    Available,
    /// 启动中
    Starting,
    /// 运行中（有任务或刚有活动）
    Running,
    /// 空闲（进程在运行但一段时间没有任务，将在空闲超时后自动退出）
    Idle,
    /// 停止中
    Stopping,
    /// 已停止（进程已退出）
    Stopped,
    /// 异常（启动失败/崩溃/协议错误等）
    Faulted,
    /// 不兼容（接口版本不支持或清单无法加载）
    Incompatible,
}

impl PluginState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Discovered => "已发现",
            Self::Disabled => "已禁用",
            Self::Available => "可用",
            Self::Starting => "启动中",
            Self::Running => "运行中",
            Self::Idle => "空闲",
            Self::Stopping => "停止中",
            Self::Stopped => "已停止",
            Self::Faulted => "异常",
            Self::Incompatible => "不兼容",
        }
    }
}

/// 给界面/调用方看的插件快照（不含运行中的内部句柄）。
#[derive(Debug, Clone)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub api_version: Option<u32>,
    pub capabilities: Vec<String>,
    pub events: Vec<String>,
    pub permissions: Vec<String>,
    /// 用户实际授予的权限（⊆ permissions）
    pub granted: Vec<String>,
    pub enabled: bool,
    pub state: PluginState,
    pub error: Option<String>,
    pub pid: Option<u32>,
    pub in_flight: u64,
    pub idle_timeout_secs: u64,
    /// 清单声明了独立设置程序（`settings_entry`）时为 true，界面显示「插件设置」按钮
    pub has_settings: bool,
    /// 该插件声明的识别结果文本处理超时（毫秒）；未声明为默认 1500
    pub text_transform_timeout_ms: u64,
}

/// 持久化的单个插件状态。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct PersistedPlugin {
    enabled: bool,
    granted: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct PersistedState {
    version: u32,
    plugins: HashMap<String, PersistedPlugin>,
    /// 插件语音输入当前选定的单个文本处理插件（通用宿主设置，不绑定具体插件 ID）。
    active_text_plugin: Option<String>,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            plugins: HashMap::new(),
            active_text_plugin: None,
        }
    }
}

struct Entry {
    id: String,
    dir: PathBuf,
    manifest: Option<PluginManifest>,
    /// 清单校验/加载失败原因（不兼容/损坏/重复 ID）
    load_error: Option<String>,
    compatible: bool,
    enabled: bool,
    granted: Vec<String>,
    state: PluginState,
    error: Option<String>,
    running: Option<Arc<RunningPlugin>>,
    store: Option<PluginConfigStore>,
}

impl Entry {
    fn name(&self) -> String {
        self.manifest
            .as_ref()
            .map(|m| m.name.clone())
            .unwrap_or_else(|| self.id.clone())
    }

    fn info(&self) -> PluginInfo {
        let m = self.manifest.as_ref();
        let running = self.running.clone();
        let pid = running.as_ref().map(|r| r.pid());
        let in_flight = running.as_ref().map(|r| r.in_flight()).unwrap_or(0);
        let idle_timeout_secs = m.map(|m| m.idle_timeout_secs).unwrap_or(0);
        PluginInfo {
            id: self.id.clone(),
            name: self.name(),
            version: m.map(|m| m.version.clone()).unwrap_or_default(),
            description: m.map(|m| m.description.clone()).unwrap_or_default(),
            author: m.map(|m| m.author.clone()).unwrap_or_default(),
            api_version: m.map(|m| m.api_version),
            capabilities: m.map(|m| m.capabilities.clone()).unwrap_or_default(),
            events: m.map(|m| m.events.clone()).unwrap_or_default(),
            permissions: m.map(|m| m.permissions.clone()).unwrap_or_default(),
            granted: self.granted.clone(),
            enabled: self.enabled,
            state: self.state,
            error: self.error.clone().or_else(|| self.load_error.clone()),
            pid,
            in_flight,
            idle_timeout_secs,
            has_settings: m.is_some_and(|m| m.settings_entry.is_some()),
            text_transform_timeout_ms: m
                .map(|m| m.text_transform_timeout().as_millis() as u64)
                .unwrap_or(TEXT_TASK_TIMEOUT.as_millis() as u64),
        }
    }
}

struct Inner {
    program_root: PathBuf,
    data_root: Option<PathBuf>,
    entries: Mutex<Vec<Entry>>,
    cvar: Condvar,
    /// 是否有启用且兼容的插件（无锁快速路径：为 0 时事件/文本钩子直接返回）
    any_enabled: AtomicBool,
    /// 空闲调度线程是否在运行
    reaper_running: AtomicBool,
    /// 管理器已关闭（程序退出）
    shutdown: AtomicBool,
    /// 启动/停止互斥：防止同一插件并发启动两次
    op_lock: Mutex<()>,
    /// 运行中插件计数（仅指标用）
    running_count: AtomicU64,
    /// 后台操作完成后的提示（界面取走即清空）
    op_notice: Mutex<Option<String>>,
    /// 插件语音输入当前选定的文本处理插件 ID（由 `entries` 同一把锁保护；
    /// 保存于 `plugins/state.json` 的 `active_text_plugin` 字段）。
    active_text_plugin: Mutex<Option<String>>,
}

/// 对外的插件管理器句柄，克隆便宜（内部 `Arc`）。
#[derive(Clone)]
pub struct PluginManager {
    inner: Arc<Inner>,
}

impl PluginManager {
    /// 创建管理器并执行一次插件目录扫描（**不会**启动任何插件进程）。
    ///
    /// `program_root`：插件程序目录（通常 `<exe目录>/plugins`）；
    /// `data_root`：用户配置目录（通常 `%APPDATA%\BBVoxi\plugins`，测试可传临时目录）。
    pub fn new(program_root: PathBuf, data_root: Option<PathBuf>) -> Self {
        let inner = Arc::new(Inner {
            program_root,
            data_root,
            entries: Mutex::new(Vec::new()),
            cvar: Condvar::new(),
            any_enabled: AtomicBool::new(false),
            reaper_running: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            op_lock: Mutex::new(()),
            running_count: AtomicU64::new(0),
            op_notice: Mutex::new(None),
            active_text_plugin: Mutex::new(None),
        });
        let mgr = Self { inner };
        mgr.refresh();
        mgr
    }

    /// 默认路径的管理器：程序目录 `<exe目录>/plugins`，用户配置 `%APPDATA%\BBVoxi\plugins`。
    pub fn with_default_dirs() -> Self {
        let program_root = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("plugins")))
            .unwrap_or_else(|| PathBuf::from("plugins"));
        Self::new(program_root, super::config::plugins_data_root())
    }

    /// 界面单元测试用：不扫描真实插件目录、不启动进程、不碰真实用户数据目录。
    #[cfg(test)]
    pub fn for_tests() -> Self {
        let root = std::env::temp_dir().join(format!(
            "bbvoxi-plugins-ui-test-{}-{}",
            std::process::id(),
            super::protocol::next_request_id()
        ));
        Self::new(root.join("program"), Some(root.join("data")))
    }

    /// 列出全部插件（按 ID 排序），不启动任何进程。
    pub fn list(&self) -> Vec<PluginInfo> {
        let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<PluginInfo> = entries.iter().map(Entry::info).collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    pub fn get(&self, id: &str) -> Option<PluginInfo> {
        let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.iter().find(|e| e.id == id).map(Entry::info)
    }

    /// 是否有可用（已启用且兼容）的插件。零锁快速判断，供主程序热路径使用。
    pub fn has_enabled(&self) -> bool {
        self.inner.any_enabled.load(Ordering::Acquire)
    }

    /// 可作为插件语音输入文本处理器的候选插件：已启用、兼容、声明 `text_transform`
    /// 能力并已授予读取输入文本/返回文本权限。按 ID 排序，不启动任何进程。
    ///
    /// 只列出真正可用的插件，界面下拉框与快捷键调用共用这一份口径；
    /// 不硬编码插件名称/ID，也不自动串联多个插件。
    pub fn text_transform_candidates(&self) -> Vec<(String, String)> {
        let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<(String, String)> = entries
            .iter()
            .filter(|e| entry_can_handle_text(e))
            .map(|e| (e.id.clone(), e.name()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// 该插件当前是否具备插件语音输入所需的文本处理资格（已启用、兼容、能力+权限）。
    pub fn is_text_transform_candidate(&self, id: &str) -> bool {
        let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .iter()
            .find(|e| e.id == id)
            .is_some_and(entry_can_handle_text)
    }

    /// 当前选定的文本处理插件 ID（可能指向已卸载/禁用/失去授权的插件，
    /// 调用方需用 [`Self::is_text_transform_candidate`] 或 `text_transform_candidates` 校验）。
    pub fn active_text_plugin(&self) -> Option<String> {
        self.inner
            .active_text_plugin
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 当前真正可用的文本处理插件 ID：选定的插件必须仍在候选列表中。
    /// 若选定插件已卸载/禁用/失去授权则返回 `None`（不自动改选其它插件）。
    pub fn active_text_plugin_ready(&self) -> Option<String> {
        let id = self.active_text_plugin()?;
        self.is_text_transform_candidate(&id).then_some(id)
    }

    /// 选定插件语音输入使用的文本处理插件（持久的单个活动插件）。
    ///
    /// `None` = 清空选择；`Some(id)` 必须是当前候选插件（已启用+兼容+能力+权限），
    /// 否则明确报错，防止界面把不可用插件设为活动插件。
    pub fn set_active_text_plugin(&self, id: Option<&str>) -> Result<Option<String>, String> {
        match id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => {
                if !self.is_text_transform_candidate(id) {
                    let exists = self.get(id).is_some();
                    return Err(if exists {
                        "该插件当前不可用（未启用、缺少文本处理能力或未授予读取/返回文本权限）"
                            .into()
                    } else {
                        format!("插件不存在：{id}")
                    });
                }
                *self
                    .inner
                    .active_text_plugin
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(id.to_string());
                self.persist_state();
                Ok(Some(id.to_string()))
            }
            None => {
                *self
                    .inner
                    .active_text_plugin
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
                self.persist_state();
                Ok(None)
            }
        }
    }

    /// 插件语音输入：把识别文本交给当前选定的**单个**文本处理插件处理。
    ///
    /// 与旧的「所有开启文本处理的插件按顺序串联」不同：
    /// - 只处理 `active_text_plugin` 指定的那一个插件；
    /// - 没有选定插件、选定插件不可用、插件失败/超时/返回非法数据 → `KeepOriginal`；
    /// - 取消标记置位 → 立刻通知插件并返回 `Cancelled`（绝不输出迟到结果）。
    ///
    /// 测试/端到端与性能探针使用；会话线程走 [`Self::transform_text_with_plugin`]
    ///（先取出已确认可用的插件 ID，避免会话中途选定插件被改）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn transform_text_with_active_plugin(
        &self,
        text: &str,
        cancel: Option<&AtomicBool>,
    ) -> TransformOutcome {
        let Some(id) = self.active_text_plugin_ready() else {
            return TransformOutcome::KeepOriginal;
        };
        self.transform_text_with_plugin(&id, text, cancel)
    }

    /// 对指定的单个插件执行文本处理（只允许候选插件）。
    ///
    /// 不遍历其它插件、不自动串联；返回的 `plugins` 只有这一个 ID。
    pub fn transform_text_with_plugin(
        &self,
        id: &str,
        text: &str,
        cancel: Option<&AtomicBool>,
    ) -> TransformOutcome {
        let cancelled = || cancel.is_some_and(|c| c.load(Ordering::Acquire));
        let timeout = {
            let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = entries
                .iter()
                .find(|e| e.id == id && entry_can_handle_text(e))
            else {
                return TransformOutcome::KeepOriginal;
            };
            entry
                .manifest
                .as_ref()
                .map(|m| m.text_transform_timeout())
                .unwrap_or(TEXT_TASK_TIMEOUT)
        };
        if cancelled() {
            return TransformOutcome::Cancelled;
        }
        if validate_text_limit(text).is_err() {
            return TransformOutcome::KeepOriginal;
        }
        let rp = match self.ensure_started(id) {
            Ok(rp) => rp,
            Err(e) => {
                crate::log::log(format!("插件 {id} 文本处理启动失败（保留原文）：{e}"));
                return TransformOutcome::KeepOriginal;
            }
        };
        self.mark_running(id);
        let outcome = match call_transform_with_deadline(&rp, text, timeout, cancel) {
            Ok(out) => {
                if cancelled() {
                    TransformOutcome::Cancelled
                } else {
                    TransformOutcome::Transformed {
                        text: out,
                        plugins: vec![id.to_string()],
                    }
                }
            }
            Err(TaskError::Cancelled) => TransformOutcome::Cancelled,
            Err(e) => {
                crate::log::log(format!(
                    "插件 {id} 文本处理失败（{}，保留原文）：{}",
                    e.status().label(),
                    e.message()
                ));
                TransformOutcome::KeepOriginal
            }
        };
        self.sync_state_after_call(id);
        outcome
    }

    /// 指定插件处理文本需要等待的上限（该插件清单声明的超时；无此插件返回 0）。
    pub fn text_transform_timeout_of(&self, id: &str) -> Duration {
        let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .iter()
            .find(|e| e.id == id && entry_can_handle_text(e))
            .and_then(|e| e.manifest.as_ref().map(|m| m.text_transform_timeout()))
            .unwrap_or(Duration::ZERO)
    }

    /// 当前运行中的插件数。
    pub fn running_count(&self) -> u64 {
        self.inner.running_count.load(Ordering::Acquire)
    }

    /// 在短命后台线程里执行一次可能阻塞的插件操作（停止/健康检查/禁用/卸载），
    /// 完成后把提示写进 `op_notice`，由插件页每帧取走。UI 线程绝不被卡死插件拖住。
    pub fn spawn_op(
        &self,
        name: &'static str,
        f: impl FnOnce(&PluginManager) -> String + Send + 'static,
    ) {
        let mgr = self.clone();
        let _ = std::thread::Builder::new()
            .name(format!("bbvoxi-plugin-{name}"))
            .spawn(move || {
                let msg = f(&mgr);
                mgr.set_op_notice(msg);
            });
    }

    /// 记一条异步操作完成后的提示（覆盖旧值，界面取走即清空；若外部有新消息顺带唤醒界面）。
    pub fn set_op_notice(&self, msg: impl Into<String>) {
        *self
            .inner
            .op_notice
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(msg.into());
    }

    /// 取走后台操作提示（界面插件页每帧调用）。
    pub fn take_op_notice(&self) -> Option<String> {
        self.inner
            .op_notice
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// 把已经自行退出的插件实例回收并标记「异常」，返回是否有状态变化
    /// （无数据时零分配；供插件页低频刷新时调用，不启动任何插件）。
    pub fn reap_exited(&self) -> bool {
        let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut changed = false;
        let mut reclaimed: Vec<Arc<RunningPlugin>> = Vec::new();
        for entry in entries.iter_mut() {
            let dead = entry.running.as_ref().is_some_and(|r| !r.is_alive());
            if dead {
                if let Some(rp) = entry.running.take() {
                    let err = rp.last_error();
                    entry.error = err.or(Some("插件进程已退出或出现异常".into()));
                    entry.state = PluginState::Faulted;
                    reclaimed.push(rp);
                    changed = true;
                }
            } else if entry.state == PluginState::Running
                && entry.running.as_ref().is_some_and(|r| r.in_flight() == 0)
            {
                entry.state = PluginState::Idle;
                changed = true;
            }
        }
        drop(entries);
        for rp in &reclaimed {
            rp.stop();
        }
        if !reclaimed.is_empty() {
            self.inner
                .running_count
                .fetch_sub(reclaimed.len() as u64, Ordering::AcqRel);
        }
        changed
    }

    // ——— 发现与注册 ———

    /// 重新扫描插件目录（用户主动刷新 / 安装卸载后调用；不做后台自动扫描）。
    ///
    /// 仍然存在且清单未变、处于运行中的插件保持运行；被删除/清单变化的插件会先停止。
    /// 插件程序根目录（仅测试与诊断用）。
    #[cfg(test)]
    pub fn program_root(&self) -> &Path {
        &self.inner.program_root
    }

    pub fn refresh(&self) {
        let _op = self.inner.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.refresh_locked();
    }

    /// `refresh` 的实现；调用方必须已持有 `op_lock`（不可重入，直接再调 `refresh` 会死锁）。
    fn refresh_locked(&self) {
        let found = scan_program_root(&self.inner.program_root);
        let persisted = self.load_state();
        let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());

        // 旧表：保留运行中实例的 id 与清单指纹
        let mut old: HashMap<String, Entry> =
            entries.drain(..).map(|e| (e.id.clone(), e)).collect();

        let mut next: Vec<Entry> = Vec::new();
        let mut seen_ids: HashMap<String, String> = HashMap::new();
        // 需要停止的旧实例：统一在放回新表之后再停（否则列表里会短暂显示运行中/
        // running_count 与状态不一致，测试也会读到旧计数）
        let mut to_stop: Vec<Arc<RunningPlugin>> = Vec::new();
        for scanned in found {
            let id = scanned.id.clone();
            // 重复 ID：后出现的标记不兼容，绝不让两个目录注册同一个 ID
            if let Some(first) = seen_ids.get(&id) {
                let mut e = entry_from_scan(scanned, &self.inner.data_root, &persisted);
                e.compatible = false;
                e.load_error = Some(format!("重复的插件 ID「{id}」（与目录 {first} 冲突）"));
                e.enabled = false;
                e.state = PluginState::Incompatible;
                next.push(e);
                continue;
            }
            seen_ids.insert(id.clone(), scanned.dir_name.clone());

            let mut entry = entry_from_scan(scanned, &self.inner.data_root, &persisted);
            // 旧实例还在运行且清单没变：继续沿用，不重启
            if let Some(mut prev) = old.remove(&id) {
                let same_manifest = match (&prev.manifest, &entry.manifest) {
                    (Some(a), Some(b)) => a == b,
                    _ => false,
                };
                if same_manifest {
                    if let Some(rp) = prev.running.take() {
                        if rp.is_alive() && entry.enabled {
                            entry.running = Some(rp);
                            entry.state = PluginState::Running;
                        } else {
                            // 已禁用或已退出：停掉旧实例
                            to_stop.push(rp);
                        }
                    }
                } else if let Some(rp) = prev.running.take() {
                    // 清单变了（通常刚更新）：旧进程必须停掉，新进程按需再启
                    to_stop.push(rp);
                }
            }
            next.push(entry);
        }
        // 旧表里剩下的是已经从目录里消失的插件：停掉它们的进程
        for mut e in old.into_values() {
            if let Some(rp) = e.running.take() {
                to_stop.push(rp);
            }
        }
        // 被取走的旧实例都要扣减：即使进程已经先崩了，running_count 里仍记着它
        // （只有显式停止/回收路径才扣减），所以按 to_stop 数量扣，而不只看 is_alive。
        let stopped_count = to_stop.len() as u64;
        *entries = next;
        drop(entries);
        // 首次刷新时恢复持久化的活动文本处理插件；若它已不存在/不再可用，保留 ID
        // 由界面提示重新选择（不悄悄换用其它插件，也不自动串联）。
        if self
            .inner
            .active_text_plugin
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
        {
            if let Some(saved) = persisted
                .active_text_plugin
                .filter(|s| !s.trim().is_empty())
            {
                *self
                    .inner
                    .active_text_plugin
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(saved);
            }
        }
        for rp in to_stop {
            rp.stop();
        }
        if stopped_count > 0 {
            self.inner
                .running_count
                .fetch_sub(stopped_count, Ordering::AcqRel);
        }
        self.recompute_flags();
        self.inner.cvar.notify_all();
    }

    // ——— 启用/禁用/权限/文本处理开关 ———

    /// 启用或禁用插件。
    ///
    /// 启用时 `granted` 必须是用户确认授予的权限列表（⊆ 清单声明）；传 `None` 表示
    /// 只授予清单声明的全部权限（仅限测试/内部简化路径，界面必须显式确认）。
    /// 启用后插件处于「可用」状态，**不会立即启动进程**（按需启动）。
    pub fn set_enabled(
        &self,
        id: &str,
        enabled: bool,
        granted: Option<Vec<String>>,
    ) -> Result<PluginInfo, String> {
        let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        let pos = entries
            .iter()
            .position(|e| e.id == id)
            .ok_or_else(|| format!("插件不存在：{id}"))?;
        let mut to_stop: Option<Arc<RunningPlugin>> = None;
        if enabled {
            let entry = &mut entries[pos];
            if !entry.compatible {
                return Err(entry
                    .load_error
                    .clone()
                    .unwrap_or_else(|| "插件不兼容或清单无法加载".into()));
            }
            let manifest = entry
                .manifest
                .clone()
                .ok_or_else(|| "插件清单缺失".to_string())?;
            let granted = granted.unwrap_or_else(|| manifest.permissions.clone());
            for p in &granted {
                if !manifest.permissions.iter().any(|d| d == p) {
                    return Err(format!("不能授予清单未声明的权限「{p}」"));
                }
            }
            entry.granted = granted;
            entry.enabled = true;
            entry.error = None;
            entry.state = PluginState::Available;
        } else {
            let entry = &mut entries[pos];
            entry.enabled = false;
            to_stop = entry.running.take();
            if to_stop.is_some() {
                entry.state = PluginState::Stopping;
            } else if entry.compatible {
                entry.state = PluginState::Disabled;
            }
        }
        let info = entries[pos].info();
        drop(entries);
        if let Some(rp) = to_stop {
            self.inner.running_count.fetch_sub(1, Ordering::AcqRel);
            rp.stop();
            let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = entries.iter_mut().find(|e| e.id == id) {
                if entry.compatible && !entry.enabled {
                    entry.state = PluginState::Disabled;
                }
            }
            drop(entries);
            self.persist_state();
            self.recompute_flags();
            self.inner.cvar.notify_all();
            return Ok(self.get(id).unwrap_or(info));
        }
        self.persist_state();
        self.recompute_flags();
        self.inner.cvar.notify_all();
        Ok(info)
    }

    // ——— 启动/停止/调用 ———

    /// 同步启动插件（按需）。已运行则直接返回成功。
    pub fn start(&self, id: &str) -> Result<PluginInfo, String> {
        if self.inner.shutdown.load(Ordering::Acquire) {
            return Err("插件管理器已关闭".into());
        }
        let _op = self.inner.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (manifest, dir, store) = {
            let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = entries
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| format!("插件不存在：{id}"))?;
            if !entry.enabled {
                return Err("插件已禁用，不能启动".into());
            }
            if !entry.compatible {
                return Err("插件不兼容，不能启动".into());
            }
            if let Some(rp) = &entry.running {
                if rp.is_alive() {
                    return Ok(entry.info());
                }
            }
            entry.running = None;
            entry.error = None;
            entry.state = PluginState::Starting;
            let manifest = entry
                .manifest
                .clone()
                .ok_or_else(|| "插件清单缺失".to_string())?;
            let dir = entry.dir.clone();
            let store = entry
                .store
                .clone()
                .ok_or_else(|| "插件配置存储不可用（缺少数据目录）".to_string())?;
            (manifest, dir, store)
        };

        // 启动过程（拉起进程 + 握手）不持有 entries 锁，避免阻塞界面读列表
        let config = store.load();
        match RunningPlugin::launch(manifest, dir, store, config) {
            Ok(rp) => {
                let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
                let entry = entries
                    .iter_mut()
                    .find(|e| e.id == id)
                    .ok_or_else(|| format!("插件不存在：{id}"))?;
                if !entry.enabled || self.inner.shutdown.load(Ordering::Acquire) {
                    // 启动期间被禁用/关闭：立刻回收
                    drop(entries);
                    rp.stop();
                    return Err("插件在启动期间被禁用或管理器已关闭".into());
                }
                entry.running = Some(rp);
                entry.state = PluginState::Running;
                entry.error = None;
                let info = entry.info();
                drop(entries);
                self.inner.running_count.fetch_add(1, Ordering::AcqRel);
                self.ensure_reaper();
                self.inner.cvar.notify_all();
                Ok(info)
            }
            Err(e) => {
                let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = entries.iter_mut().find(|e| e.id == id) {
                    entry.state = PluginState::Faulted;
                    entry.error = Some(e.clone());
                }
                drop(entries);
                Err(e)
            }
        }
    }

    /// 异步启动（界面用，不阻塞 UI 帧）。立即返回，状态先置为「启动中」。
    pub fn start_async(&self, id: &str) {
        let mgr = self.clone();
        let id = id.to_string();
        {
            let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = entries.iter_mut().find(|e| e.id == id) else {
                return;
            };
            if !entry.enabled || !entry.compatible || entry.running.is_some() {
                return;
            }
            entry.state = PluginState::Starting;
            entry.error = None;
        }
        let _ = std::thread::Builder::new()
            .name(format!("bbvoxi-plugin-start-{id}"))
            .spawn(move || {
                if let Err(e) = mgr.start(&id) {
                    crate::log::log(format!("插件 {id} 启动失败：{e}"));
                }
            });
    }

    /// 停止插件（幂等）。保留启用状态与用户配置。
    pub fn stop(&self, id: &str) -> Result<PluginInfo, String> {
        let rp = {
            let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = entries
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| format!("插件不存在：{id}"))?;
            let rp = entry.running.take();
            if rp.is_some() {
                entry.state = PluginState::Stopping;
            }
            rp
        };
        if let Some(rp) = rp {
            self.inner.running_count.fetch_sub(1, Ordering::AcqRel);
            rp.stop();
        }
        let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(|| format!("插件不存在：{id}"))?;
        if entry.state == PluginState::Stopping
            || entry.state == PluginState::Running
            || entry.state == PluginState::Idle
        {
            entry.state = if entry.enabled {
                PluginState::Stopped
            } else if entry.compatible {
                PluginState::Disabled
            } else {
                PluginState::Incompatible
            };
        }
        let info = entry.info();
        drop(entries);
        self.inner.cvar.notify_all();
        Ok(info)
    }

    /// 拿到运行中的实例（没有则返回 None），供管理器内部与测试使用。
    fn running(&self, id: &str) -> Option<Arc<RunningPlugin>> {
        let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.running.clone())
            .filter(|rp| rp.is_alive())
    }

    fn ensure_started(&self, id: &str) -> Result<Arc<RunningPlugin>, TaskError> {
        if let Some(rp) = self.running(id) {
            return Ok(rp);
        }
        self.start(id).map_err(TaskError::Unavailable)?;
        self.running(id)
            .ok_or_else(|| TaskError::Unavailable("插件启动后未能进入运行状态".into()))
    }

    /// 用户主动调用插件的通用能力（按需启动；带超时；失败有明确分类）。
    ///
    /// 框架对外能力（供后续插件/脚本/测试调用；当前界面只走 start/stop/health/transform）。
    #[allow(dead_code)]
    pub fn invoke(
        &self,
        id: &str,
        capability: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<Value, TaskError> {
        let rp = self.ensure_started(id)?;
        self.mark_running(id);
        let result = rp.call_capability(capability, payload, timeout);
        self.sync_state_after_call(id);
        result
    }

    /// 健康检查（会按需启动）。
    pub fn health(&self, id: &str) -> Result<(), TaskError> {
        let rp = self.ensure_started(id)?;
        let result = rp.health();
        self.sync_state_after_call(id);
        result
    }

    fn mark_running(&self, id: &str) {
        let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = entries.iter_mut().find(|e| e.id == id) {
            if entry.running.as_ref().is_some_and(|r| r.is_alive()) {
                entry.state = PluginState::Running;
            }
        }
    }

    /// 该插件当前是否在运行（供测试查询，不启动进程）。
    #[cfg(test)]
    pub fn is_running(&self, id: &str) -> bool {
        self.running(id).is_some()
    }

    /// 调用结束后同步状态：进程崩溃/退出 → 回收实例、标异常；否则保持运行。
    ///
    /// 注意：只有「手里确实握着运行实例且它已死」才标异常。`running` 为 None 时
    /// （例如调用前就被 stop/disable 了）不再把状态硬改成异常，避免覆盖并发停止的结果。
    fn sync_state_after_call(&self, id: &str) {
        let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = entries.iter_mut().find(|e| e.id == id) else {
            return;
        };
        let dead = entry.running.as_ref().is_some_and(|r| !r.is_alive());
        if dead {
            if let Some(rp) = entry.running.take() {
                let err = rp.last_error();
                rp.stop();
                self.inner.running_count.fetch_sub(1, Ordering::AcqRel);
                entry.error = err.or(Some("插件进程已退出或出现异常".into()));
                entry.state = PluginState::Faulted;
            }
        }
        drop(entries);
        self.inner.cvar.notify_all();
    }

    /// 向订阅了该事件、已启用并已授权 receive_events 的**正在运行**的插件做纯通知
    /// （不启动任何新进程、不建线程）。
    ///
    /// 为什么事件通知不按需启动插件：asr_result / app_exit 这类事件频率高，也不该
    /// 因为「主程序发生了一件事」就把未运行的插件进程拉起来 —— 那是常驻开销，
    /// 违背「未使用插件不占独立进程」。插件要执行任务应由用户主动开启文本处理
    /// （transform_text）或在界面点「启动」。无启用插件时一次原子读直接返回。
    pub fn notify_subscribers(&self, event: &str, payload: Value) {
        if !self.has_enabled() {
            return;
        }
        let targets: Vec<Arc<RunningPlugin>> = {
            let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries
                .iter()
                .filter(|e| entry_subscribes(e, event))
                .filter_map(|e| e.running.clone())
                .filter(|rp| rp.is_alive())
                .collect()
        };
        for rp in targets {
            rp.notify_event(event, payload.clone());
        }
    }

    /// 关闭管理器：停止全部运行中的插件、唤醒并结束调度线程（幂等）。
    pub fn shutdown(&self) {
        self.inner.shutdown.store(true, Ordering::Release);
        self.inner.cvar.notify_all();
        self.stop_all_running();
    }

    /// 停止所有运行中的插件（不改变启用状态）。
    pub fn stop_all_running(&self) {
        let running: Vec<(String, Arc<RunningPlugin>)> = {
            let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries
                .iter_mut()
                .filter_map(|e| {
                    e.running.take().map(|rp| {
                        e.state = if e.enabled {
                            PluginState::Stopped
                        } else if e.compatible {
                            PluginState::Disabled
                        } else {
                            PluginState::Incompatible
                        };
                        (e.id.clone(), rp)
                    })
                })
                .collect()
        };
        for (_, rp) in running {
            self.inner.running_count.fetch_sub(1, Ordering::AcqRel);
            rp.stop();
        }
    }

    // ——— 空闲退出调度 ———

    /// 确保空闲调度线程存在（只有在有插件运行时才创建；空闲时线程自己退出）。
    ///
    /// 标志的置位/清除与「检查是否有运行中插件」都在 `entries` 同一把锁下完成，
    /// 杜绝"线程刚决定退出、启动方却看到标志仍为 true 不再创建"的竞态。
    fn ensure_reaper(&self) {
        {
            let _entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
            if self.inner.reaper_running.load(Ordering::Acquire) {
                return;
            }
            self.inner.reaper_running.store(true, Ordering::Release);
        }
        let inner = Arc::clone(&self.inner);
        let spawned = std::thread::Builder::new()
            .name("bbvoxi-plugin-idle".into())
            .spawn(move || reaper_loop(inner));
        if let Err(e) = spawned {
            self.inner.reaper_running.store(false, Ordering::Release);
            crate::log::log(format!("创建插件空闲调度线程失败（空闲退出将不可用）：{e}"));
        }
    }

    // ——— 状态持久化 ———

    fn state_path(&self) -> Option<PathBuf> {
        self.inner.data_root.as_ref().map(|d| d.join(STATE_FILE))
    }

    fn load_state(&self) -> PersistedState {
        let Some(path) = self.state_path() else {
            return PersistedState::default();
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return PersistedState::default();
        };
        match serde_json::from_str::<PersistedState>(&text) {
            Ok(s) if s.version <= STATE_VERSION => s,
            Ok(s) => {
                crate::log::log(format!(
                    "插件状态文件版本 {} 高于当前支持版本 {STATE_VERSION}，已忽略",
                    s.version
                ));
                PersistedState::default()
            }
            Err(e) => {
                let backup = crate::storage::backup_bad_file(&path)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|be| format!("另存失败：{be}"));
                crate::log::log(format!(
                    "插件状态文件损坏（{e}），已另存为 {backup}，按默认状态继续"
                ));
                PersistedState::default()
            }
        }
    }

    /// 把启用状态/权限与插件语音选定的活动文本处理插件写入 `plugins/state.json`（原子写盘）。
    fn persist_state(&self) {
        let Some(path) = self.state_path() else {
            return;
        };
        let state = {
            let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
            PersistedState {
                version: STATE_VERSION,
                plugins: entries
                    .iter()
                    .filter(|e| e.manifest.is_some() && e.compatible)
                    .map(|e| {
                        (
                            e.id.clone(),
                            PersistedPlugin {
                                enabled: e.enabled,
                                granted: e.granted.clone(),
                            },
                        )
                    })
                    .collect(),
                active_text_plugin: self.active_text_plugin(),
            }
        };
        let Ok(bytes) = serde_json::to_vec_pretty(&state) else {
            return;
        };
        if let Err(e) = crate::storage::atomic_write(&path, &bytes) {
            crate::log::log(format!("保存插件状态失败（不影响本次运行）：{e}"));
        }
    }

    fn recompute_flags(&self) {
        let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        let any_enabled = entries.iter().any(|e| e.enabled && e.compatible);
        drop(entries);
        self.inner.any_enabled.store(any_enabled, Ordering::Release);
    }

    // ——— 安装 / 更新 / 卸载 ———

    /// 从本地目录安装插件（v1 只支持本地安装）。
    ///
    /// 流程：校验源目录清单与入口 → 停止同 ID 旧插件 → 复制到暂存目录 →
    /// 备份旧程序目录 → 替换 → 重新验证新版本 → 失败自动回退旧目录。
    /// 用户配置目录完全不动（升级不覆盖配置）。
    pub fn install_from_dir(&self, source: &Path) -> Result<PluginInfo, String> {
        let source = source
            .canonicalize()
            .map_err(|e| format!("无法访问插件目录 {}：{e}", source.display()))?;
        if !source.is_dir() {
            return Err("请选择一个包含 plugin.json 的插件目录".into());
        }
        // 先在源目录校验（这里入口检查基于源目录）
        let manifest = load_manifest(&source)?;
        if manifest.run_mode != RUN_MODE_ON_DEMAND {
            return Err(format!("不支持的运行模式：{}", manifest.run_mode));
        }
        check_api_compatible(manifest.api_version)?;
        let id = manifest.id.clone();

        // 同 ID 插件若正在运行：先停下，禁止覆盖运行中的可执行文件
        if self
            .get(&id)
            .is_some_and(|info| info.state == PluginState::Running || info.pid.is_some())
        {
            let _ = self.stop(&id);
        }
        let _op = self.inner.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rp) = self
            .inner
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter_mut()
            .find(|e| e.id == id)
            .and_then(|e| e.running.take())
        {
            rp.stop();
        }

        let root = &self.inner.program_root;
        std::fs::create_dir_all(root)
            .map_err(|e| format!("创建插件目录失败（{}）：{e}", root.display()))?;
        let target = root.join(&id);
        let staging = root.join(format!(".staging-{id}-{}", std::process::id()));
        let backup = root.join(format!(".backup-{id}"));
        let _ = remove_dir_if_exists(&staging);
        let _ = remove_dir_if_exists(&backup);

        // 复制到暂存目录并验证
        copy_dir_recursive(&source, &staging, &|rel| {
            // 不复制插件自身的用户配置与旧备份（返回 true 表示跳过）
            let name = rel.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name == "config.json" || name.starts_with(".backup") || name.starts_with(".staging")
        })
        .map_err(|e| {
            let _ = remove_dir_if_exists(&staging);
            format!("复制插件文件失败：{e}")
        })?;
        // 暂存目录的目录名不是插件 id，单独校验清单字段与入口文件存在
        let staged_manifest = load_staged_manifest(&staging)?;
        if staged_manifest.id != id {
            let _ = remove_dir_if_exists(&staging);
            return Err("安装过程中清单发生变化，已取消".into());
        }

        // 备份旧版本
        let had_old = target.exists();
        if had_old {
            if let Err(e) = std::fs::rename(&target, &backup) {
                let _ = remove_dir_if_exists(&staging);
                return Err(format!("备份旧插件失败（将被占用/权限拒绝）：{e}"));
            }
        }
        // 就位新版本
        if let Err(e) = std::fs::rename(&staging, &target) {
            let _ = remove_dir_if_exists(&staging);
            if had_old {
                let _ = std::fs::rename(&backup, &target);
            }
            return Err(format!("替换插件文件失败：{e}"));
        }
        // 就位后按正式目录规则再验证一次（目录名与 id 一致、入口存在）
        let installed = load_manifest(&target);
        match installed {
            Ok(_) => {
                if had_old {
                    let _ = remove_dir_if_exists(&backup);
                }
            }
            Err(e) => {
                // 回退旧版本
                let _ = remove_dir_if_exists(&target);
                if had_old {
                    let _ = std::fs::rename(&backup, &target);
                }
                return Err(format!("新版本验证失败，已回退：{e}"));
            }
        }

        self.refresh_locked();
        drop(_op);
        // 新装/更新后保持「可用」不自动启动；没有旧记录的默认禁用（需用户启用并授权限）
        self.get(&id)
            .ok_or_else(|| "安装后未在插件列表中找到该插件".into())
    }

    /// 更新插件：与安装同一套流程（保留用户配置，失败回退旧版本）。
    ///
    /// 仅当新版本号与已安装版本不同才允许；版本相同但内容不同也按更新处理。
    /// 框架对外能力（当前界面安装与更新共用 `install_from_dir`，此入口供独立更新流程调用）。
    #[allow(dead_code)]
    pub fn update_from_dir(&self, source: &Path) -> Result<PluginInfo, String> {
        // 先确认来源清单合法（更新不允许多余的绕过路径）
        let _ = load_manifest(source)?;
        self.install_from_dir(source)
    }

    /// 卸载插件：先停进程，再删除程序目录；`remove_data` 为 true 时一并删除用户配置目录。
    pub fn uninstall(&self, id: &str, remove_data: bool) -> Result<RemoveSummary, String> {
        let _ = self.stop(id);
        let _op = self.inner.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = entries.iter().position(|e| e.id == id) {
                let mut entry = entries.remove(pos);
                if let Some(rp) = entry.running.take() {
                    rp.stop();
                }
            }
        }
        let dir = self.inner.program_root.join(id);
        let dir_removed = remove_dir_if_exists(&dir).is_ok();
        if !dir_removed {
            // 放回条目，避免状态与磁盘不一致
            self.refresh_locked();
            return Err(format!("删除插件目录失败（可能被占用）：{}", dir.display()));
        }
        let data_dir = self.inner.data_root.as_ref().map(|root| root.join(id));
        if remove_data {
            if let Some(d) = &data_dir {
                let _ = remove_dir_if_exists(d);
            }
        }
        // 从持久化状态里清掉该项
        if let Some(path) = self.state_path() {
            let mut state = self.load_state();
            if state.plugins.remove(id).is_some() {
                if let Ok(bytes) = serde_json::to_vec_pretty(&state) {
                    let _ = crate::storage::atomic_write(&path, &bytes);
                }
            }
        }
        self.refresh_locked();
        drop(_op);
        Ok(RemoveSummary {
            id: id.to_string(),
            data_kept: data_dir
                .filter(|_| !remove_data)
                .map(|d| d.exists())
                .unwrap_or(false),
        })
    }

    /// 插件用户配置目录（界面「打开插件配置目录」用）。
    pub fn config_dir_of(&self, id: &str) -> Option<PathBuf> {
        let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.store.as_ref())
            .and_then(|s| s.dir().map(|p| p.to_path_buf()))
    }

    /// 拉起插件的独立设置程序（清单 `settings_entry`）。
    ///
    /// - 不放进 Job Object、不等待退出：设置窗口由插件自己管理，关闭设置窗口不影响主程序，
    ///   主程序退出也不会带走已经打开的设置窗口（文档已说明）；
    /// - 通过环境变量告知插件身份与用户配置路径（`BBVOXI_PLUGIN_ID` / `BBVOXI_PLUGIN_CONFIG` /
    ///   `BBVOXI_PLUGIN_DATA_DIR`），设置程序自己负责单实例与原子保存；
    /// - 返回值是设置进程 PID；重复点击是否复用已有窗口由插件设置程序自己的单实例机制决定。
    pub fn launch_settings(&self, id: &str) -> Result<u32, String> {
        let (manifest, dir, config_file, data_dir) = {
            let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = entries
                .iter()
                .find(|e| e.id == id)
                .ok_or_else(|| format!("插件不存在：{id}"))?;
            if !entry.compatible {
                return Err(entry
                    .load_error
                    .clone()
                    .unwrap_or_else(|| "插件不兼容或清单无法加载".into()));
            }
            let manifest = entry
                .manifest
                .clone()
                .ok_or_else(|| "插件清单缺失".to_string())?;
            if manifest.settings_entry.is_none() {
                return Err("该插件没有提供设置界面".into());
            }
            let store = entry
                .store
                .as_ref()
                .ok_or_else(|| "插件配置存储不可用（缺少数据目录）".to_string())?;
            (
                manifest,
                entry.dir.clone(),
                store.file().to_path_buf(),
                store.dir().map(|p| p.to_path_buf()).unwrap_or_default(),
            )
        };
        let exe = manifest
            .settings_entry_path(&dir)
            .ok_or_else(|| "该插件没有提供设置界面".to_string())?;
        if !exe.is_file() {
            return Err(format!("设置程序不存在：{}", exe.display()));
        }
        let mut cmd = std::process::Command::new(&exe);
        cmd.current_dir(&dir)
            .env("BBVOXI_PLUGIN_ID", &manifest.id)
            .env("BBVOXI_PLUGIN_CONFIG", &config_file)
            .env("BBVOXI_PLUGIN_DATA_DIR", &data_dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows::Win32::System::Threading::CREATE_NO_WINDOW;
            cmd.creation_flags(CREATE_NO_WINDOW.0);
        }
        let child = cmd.spawn().map_err(|e| {
            crate::log::log(format!("插件 {} 设置程序启动失败：{e}", manifest.id));
            format!("启动设置程序失败：{e}")
        })?;
        let pid = child.id();
        crate::log::log(format!("插件 {} 设置程序已启动（pid={pid}）", manifest.id));
        // 不等待子进程退出：句柄随 drop 关闭，设置窗口继续独立运行
        drop(child);
        Ok(pid)
    }

    /// 读取某个插件的配置（框架对外能力：界面展示/测试/宿主预填配置用）。
    #[allow(dead_code)]
    pub fn read_config(&self, id: &str) -> Value {
        let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.store.as_ref())
            .map(|s| s.load())
            .unwrap_or(Value::Null)
    }

    /// 写入某个插件的配置（框架对外能力：宿主预填配置用；插件自身用协议 config_set）。
    #[allow(dead_code)]
    pub fn write_config(&self, id: &str, value: &Value) -> Result<(), String> {
        let entries = self.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        let store = entries
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.store.as_ref())
            .ok_or_else(|| format!("插件 {id} 没有配置存储"))?;
        store.save(value)
    }
}

/// 卸载结果摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveSummary {
    pub id: String,
    pub data_kept: bool,
}

/// 识别结果文本处理的结果分类。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransformOutcome {
    /// 至少一个插件成功处理（文本已更新）
    Transformed { text: String, plugins: Vec<String> },
    /// 用户取消（结果作废，绝不输出）
    Cancelled,
    /// 没有任何插件处理成功/失败/超时：调用方保留原文
    KeepOriginal,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // 兜底：管理器最后一个句柄销毁时（例如 App 被 Drop 而没走显式 shutdown 路径）
        // 停掉仍在运行的插件，绝不留下孤儿进程。
        let entries = self.entries.get_mut().unwrap_or_else(|e| e.into_inner());
        for e in entries.iter_mut() {
            if let Some(rp) = e.running.take() {
                rp.stop();
            }
        }
    }
}

// ——— 内部辅助 ———

fn entry_has_permission(entry: &Entry, permission: &str) -> bool {
    entry.enabled && entry.compatible && entry.granted.iter().any(|p| p == permission)
}

/// 该插件是否应接收事件（已启用 + 授予 receive_events + 清单声明订阅）。
fn entry_subscribes(entry: &Entry, event: &str) -> bool {
    if !entry_has_permission(entry, PERM_RECEIVE_EVENTS) {
        return false;
    }
    let Some(m) = entry.manifest.as_ref() else {
        return false;
    };
    m.events.iter().any(|e| e == event)
}

/// 该插件是否具备插件语音输入所需的文本处理资格（已启用 + 兼容 + 能力 + 权限）。
fn entry_can_handle_text(entry: &Entry) -> bool {
    if !entry.enabled || !entry.compatible {
        return false;
    }
    let Some(m) = entry.manifest.as_ref() else {
        return false;
    };
    m.capabilities.iter().any(|c| c == "text_transform")
        && entry_has_permission(entry, PERM_READ_INPUT_TEXT)
        && entry_has_permission(entry, PERM_RETURN_TEXT)
}

/// 带剩余期限的文本处理调用（用剩余时间当请求超时）。
fn call_transform_with_deadline(
    rp: &RunningPlugin,
    text: &str,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<String, TaskError> {
    if timeout.is_zero() {
        return Err(TaskError::Timeout);
    }
    // 直接构造带截止时间的任务请求，复用 RunningPlugin 的权限与输出校验逻辑
    match cancel {
        Some(flag) => rp.transform_text_cancelable(text, "", timeout, flag),
        None => rp.transform_text_with_timeout(text, "", timeout),
    }
}

/// 扫描插件程序根目录，返回每个子目录的扫描结果（绝不在扫描时执行任何插件）。
struct Scanned {
    id: String,
    dir_name: String,
    dir: PathBuf,
    manifest: Option<PluginManifest>,
    load_error: Option<String>,
    compatible: bool,
}

fn scan_program_root(root: &Path) -> Vec<Scanned> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(root) else {
        // 目录不存在 = 没有插件（常见情况：不装插件）
        return out;
    };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| !n.starts_with('.'))
        })
        .collect();
    dirs.sort();
    for dir in dirs {
        let dir_name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        match load_manifest(&dir) {
            Ok(manifest) => {
                let compatible = match check_api_compatible(manifest.api_version) {
                    Ok(()) => true,
                    Err(_) => false,
                };
                let load_error = if compatible {
                    None
                } else {
                    check_api_compatible(manifest.api_version).err()
                };
                out.push(Scanned {
                    id: manifest.id.clone(),
                    dir_name,
                    dir,
                    manifest: Some(manifest),
                    load_error,
                    compatible,
                });
            }
            Err(e) => {
                // 清单损坏/入口缺失：仍然列出来，标记不兼容并展示原因，不影响其它插件
                let id = if super::manifest::validate_id(&dir_name).is_ok() {
                    dir_name.clone()
                } else {
                    // 目录名本身不合法：合成一个可展示的错误条目
                    format!("invalid-{}", out.len())
                };
                out.push(Scanned {
                    id,
                    dir_name,
                    dir,
                    manifest: None,
                    load_error: Some(format!("插件清单无法加载：{e}")),
                    compatible: false,
                });
            }
        }
    }
    out
}

fn entry_from_scan(
    scanned: Scanned,
    data_root: &Option<PathBuf>,
    persisted: &PersistedState,
) -> Entry {
    let stored = persisted.plugins.get(&scanned.id);
    let mut enabled = stored.map(|s| s.enabled).unwrap_or(false) && scanned.compatible;
    // 权限只能授予清单声明的项；若持久化里带了已不存在的权限，丢弃它们
    let declared = scanned
        .manifest
        .as_ref()
        .map(|m| m.permissions.clone())
        .unwrap_or_default();
    let mut granted: Vec<String> = stored
        .map(|s| s.granted.clone())
        .unwrap_or_default()
        .into_iter()
        .filter(|p| declared.contains(p))
        .collect();
    if enabled {
        // 之前启用过：必须仍持有当时确认的核心权限，否则要求重新确认
        let needs_events = scanned
            .manifest
            .as_ref()
            .is_some_and(|m| !m.events.is_empty());
        let needs_text = scanned
            .manifest
            .as_ref()
            .is_some_and(|m| m.capabilities.iter().any(|c| c == "text_transform"));
        let ok_events = !needs_events || granted.iter().any(|p| p == PERM_RECEIVE_EVENTS);
        let ok_text = !needs_text
            || (granted.iter().any(|p| p == PERM_READ_INPUT_TEXT)
                && granted.iter().any(|p| p == PERM_RETURN_TEXT));
        if !ok_events || !ok_text {
            enabled = false;
        }
    }
    let store = data_root.as_ref().and_then(|root| {
        let file = scanned
            .manifest
            .as_ref()
            .map(|m| m.config_file.clone())
            .unwrap_or_else(|| super::manifest::DEFAULT_CONFIG_FILE.to_string());
        if super::manifest::validate_config_file(&file).is_ok() {
            Some(PluginConfigStore::at(
                &scanned.id,
                root.join(&scanned.id).join(file),
            ))
        } else {
            None
        }
    });
    let state = if !scanned.compatible {
        PluginState::Incompatible
    } else if enabled {
        PluginState::Available
    } else {
        PluginState::Disabled
    };
    Entry {
        id: scanned.id,
        dir: scanned.dir,
        manifest: scanned.manifest,
        load_error: scanned.load_error,
        compatible: scanned.compatible,
        enabled,
        granted: std::mem::take(&mut granted),
        state,
        error: None,
        running: None,
        store,
    }
}

/// 空闲调度线程：只有一个，按需创建；没有运行中的插件时在持锁状态下清标志并退出。
fn reaper_loop(inner: Arc<Inner>) {
    loop {
        let mut wait_for: Option<Duration> = None;
        let mut stop_ids: Vec<String> = Vec::new();
        let entries = inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        if inner.shutdown.load(Ordering::Acquire) {
            drop(entries);
            inner.reaper_running.store(false, Ordering::Release);
            return;
        }
        let mut any_alive = false;
        for e in entries.iter() {
            let Some(rp) = e.running.as_ref() else {
                continue;
            };
            if !rp.is_alive() {
                // 进程已经自行退出但还没被收尾：交给下次宿主调用/界面刷新处理
                continue;
            }
            any_alive = true;
            let timeout = e
                .manifest
                .as_ref()
                .map(|m| Duration::from_secs(m.idle_timeout_secs))
                .unwrap_or(Duration::from_secs(60));
            let idle = rp.idle_for();
            if idle >= timeout && rp.in_flight() == 0 {
                stop_ids.push(e.id.clone());
            } else {
                let remain = timeout.saturating_sub(idle);
                wait_for = Some(match wait_for {
                    Some(w) => w.min(remain),
                    None => remain,
                });
            }
        }
        if !any_alive {
            // 持锁状态下清标志再退出：ensure_reaper 也在这把锁下检查/置位并先插入运行实例，
            // 因此不会出现「线程决定退出但启动方不再创建新线程」的竞态。
            inner.reaper_running.store(false, Ordering::Release);
            return;
        }
        drop(entries);

        // 空闲超时的插件：锁外停止，避免长时间持锁阻塞界面
        if !stop_ids.is_empty() {
            let mut to_stop: Vec<Arc<RunningPlugin>> = Vec::new();
            {
                let mut entries = inner.entries.lock().unwrap_or_else(|e| e.into_inner());
                for id in &stop_ids {
                    if let Some(e) = entries.iter_mut().find(|e| &e.id == id) {
                        if let Some(rp) = e.running.take() {
                            e.state = if e.enabled {
                                PluginState::Stopped
                            } else if e.compatible {
                                PluginState::Disabled
                            } else {
                                PluginState::Incompatible
                            };
                            to_stop.push(rp);
                        }
                    }
                }
            }
            for rp in to_stop {
                crate::log::log(format!(
                    "插件 {} 空闲超过 {} 秒，自动退出",
                    rp.manifest.id, rp.manifest.idle_timeout_secs
                ));
                inner.running_count.fetch_sub(1, Ordering::AcqRel);
                rp.stop();
            }
            continue;
        }

        let wait = wait_for
            .map(|d| d.min(REAPER_MAX_SLEEP))
            .unwrap_or(REAPER_MAX_SLEEP);
        let entries = inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        if inner.shutdown.load(Ordering::Acquire) {
            drop(entries);
            inner.reaper_running.store(false, Ordering::Release);
            return;
        }
        let _ = inner.cvar.wait_timeout(entries, wait);
    }
}

/// 校验暂存目录里的清单（目录名不是插件 id，跳过 id==目录名 的检查）。
fn load_staged_manifest(dir: &Path) -> Result<PluginManifest, String> {
    let path = dir.join(MANIFEST_FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("读取暂存清单失败：{e}"))?;
    let m = super::manifest::parse_manifest_str(&text)?;
    let entry = m.entry_path(dir);
    if !entry.is_file() {
        return Err(format!("暂存目录缺少入口文件：{}", m.entry));
    }
    if let Some(settings) = m.settings_entry_path(dir) {
        if !settings.is_file() {
            return Err(format!(
                "暂存目录缺少设置程序：{}",
                m.settings_entry.as_deref().unwrap_or("")
            ));
        }
    }
    Ok(m)
}

fn remove_dir_if_exists(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// 递归复制目录（跳过 `skip` 判定为 true 的相对路径）。不跟随符号链接。
///
/// `skip` 用 `&dyn Fn` 传引用而不是泛型 `impl Fn`：递归调用时若继续传引用会反复实例化
/// 出 `&(&(...))` 的嵌套类型，触发递归实例化上限。
fn copy_dir_recursive(src: &Path, dst: &Path, skip: &dyn Fn(&Path) -> bool) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let rel = path.strip_prefix(src).unwrap_or(&path);
        if skip(rel) {
            continue;
        }
        let target = dst.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_recursive(&path, &target, skip)?;
        } else if ty.is_file() {
            std::fs::copy(&path, &target)?;
        }
        // 符号链接/其它类型直接跳过，避免安装时被引导复制目录外文件
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::protocol::PLUGIN_API_VERSION;
    use crate::plugins::test_support::{
        example_plugin_exe, install_example_plugin, test_plugin_dir,
    };
    use serde_json::json;

    fn fresh_root(name: &str) -> (PathBuf, PathBuf) {
        let base = test_plugin_dir(name);
        let _ = std::fs::remove_dir_all(&base);
        let program = base.join("program");
        let data = base.join("data");
        std::fs::create_dir_all(&program).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        (program, data)
    }

    fn manager(name: &str) -> (PluginManager, PathBuf, PathBuf) {
        let (program, data) = fresh_root(name);
        let mgr = PluginManager::new(program.clone(), Some(data.clone()));
        (mgr, program, data)
    }

    /// 把最小测试插件直接放进管理器程序目录并刷新列表（模拟"已安装好"的插件）。
    fn install_into(mgr: &PluginManager, id: &str) -> PathBuf {
        let dir = install_example_plugin(&mgr.inner.program_root, id);
        mgr.refresh();
        dir
    }

    /// 不装任何插件：列表为空、零运行、零后台线程创建（空闲调度线程标志仍为 false）。
    #[test]
    fn no_plugins_is_lightweight_and_never_spawns_anything() {
        let (mgr, _program, _data) = manager("empty");
        assert!(mgr.list().is_empty());
        assert!(!mgr.has_enabled());
        assert!(mgr.text_transform_candidates().is_empty());
        assert_eq!(mgr.running_count(), 0);
        assert!(
            !mgr.inner.reaper_running.load(Ordering::Acquire),
            "没有运行插件时不应创建空闲调度线程"
        );
        // 无插件时插件语音文本处理入口直接按 KeepOriginal 返回、不报错、不启动进程
        assert_eq!(
            mgr.transform_text_with_active_plugin("你好", None),
            TransformOutcome::KeepOriginal
        );
        mgr.notify_subscribers("asr_result", json!({"text": "x"}));
        assert!(!mgr.inner.reaper_running.load(Ordering::Acquire));
    }

    /// 管理器程序目录不存在（最常见情况）也不报错。
    #[test]
    fn missing_program_dir_is_treated_as_no_plugins() {
        let base = test_plugin_dir("missing-dir");
        let _ = std::fs::remove_dir_all(&base);
        let mgr = PluginManager::new(base.join("not-created"), Some(base.join("data")));
        assert!(mgr.list().is_empty());
        assert_eq!(mgr.running_count(), 0);
    }

    /// 启动时只扫描清单，不启动任何插件进程；单个坏清单不影响其它插件。
    #[test]
    fn discovery_reads_manifests_without_starting_plugins_and_isolates_bad_entries() {
        let (mgr, program, _data) = manager("discovery");
        install_into(&mgr, "good-one");
        install_into(&mgr, "good-two");
        // 坏清单目录
        let bad = program.join("broken-plugin");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("plugin.json"), "{ broken json").unwrap();
        // 版本不兼容目录
        let incompat = program.join("future-plugin");
        std::fs::create_dir_all(&incompat).unwrap();
        std::fs::write(incompat.join("plugin.exe"), b"stub").unwrap();
        let mut m = serde_json::from_str::<Value>(
            &std::fs::read_to_string(program.join("good-one").join("plugin.json")).unwrap(),
        )
        .unwrap();
        m["id"] = json!("future-plugin");
        m["api_version"] = json!(99);
        std::fs::write(incompat.join("plugin.json"), m.to_string()).unwrap();
        // 重复 ID：复制 good-one 的清单到另一个目录名（目录名不匹配会先被目录名检查拒掉）
        let dup = program.join("good-one-copy");
        std::fs::create_dir_all(&dup).unwrap();
        std::fs::write(dup.join("plugin.exe"), b"stub").unwrap();
        let mut m2 = serde_json::from_str::<Value>(
            &std::fs::read_to_string(program.join("good-one").join("plugin.json")).unwrap(),
        )
        .unwrap();
        m2["id"] = json!("good-one-copy");
        m2["name"] = json!("copy");
        std::fs::write(dup.join("plugin.json"), m2.to_string()).unwrap();
        // 手动刷新插件列表（与界面点「刷新插件列表」等价）
        mgr.refresh();

        let list = mgr.list();
        let ids: Vec<&str> = list.iter().map(|p| p.id.as_str()).collect();
        assert!(ids.contains(&"good-one"));
        assert!(ids.contains(&"good-two"));
        assert!(ids.contains(&"broken-plugin"));
        assert!(ids.contains(&"future-plugin"));
        assert!(ids.contains(&"good-one-copy"));
        let broken = list.iter().find(|p| p.id == "broken-plugin").unwrap();
        assert_eq!(broken.state, PluginState::Incompatible);
        assert!(broken.error.as_deref().unwrap_or("").contains("清单"));
        assert!(!broken.enabled);
        assert!(mgr.set_enabled("broken-plugin", true, None).is_err());
        let future = list.iter().find(|p| p.id == "future-plugin").unwrap();
        assert_eq!(future.state, PluginState::Incompatible);
        assert!(future.api_version == Some(99));
        assert!(future.error.as_deref().unwrap_or("").contains("不兼容"));
        assert!(mgr.set_enabled("future-plugin", true, None).is_err());
        // 正常情况下「已发现但未启用」= Disabled，且没有任何进程被启动
        for p in &list {
            if p.state != PluginState::Incompatible {
                assert_eq!(p.state, PluginState::Disabled);
                assert!(p.pid.is_none());
            }
        }
        assert_eq!(mgr.running_count(), 0);
        assert!(!mgr.inner.reaper_running.load(Ordering::Acquire));
    }

    /// 重复插件 ID：两个目录写同一个 id 时后者被标成不兼容并报冲突。
    #[test]
    fn duplicate_plugin_ids_in_two_dirs_are_isolated() {
        let (program, data) = fresh_root("dup-id");
        let a = install_example_plugin(&program, "dup-plugin");
        let b_dir = program.join("dup-plugin-2");
        std::fs::create_dir_all(&b_dir).unwrap();
        // 复制清单但 id 保持 dup-plugin，只把目录名改成不符的：会先被目录名检查拦下
        std::fs::copy(a.join("plugin.exe"), b_dir.join("plugin.exe")).unwrap();
        std::fs::copy(a.join("plugin.json"), b_dir.join("plugin.json")).unwrap();
        let mgr = PluginManager::new(program, Some(data));
        let list = mgr.list();
        assert!(list
            .iter()
            .any(|p| p.id == "dup-plugin" && p.state == PluginState::Disabled));
        // 目录名与 id 不一致的那个按清单错误列出，不影响正常的一个
        assert!(list.iter().any(|p| p.state == PluginState::Incompatible));
    }

    /// 启用 → 可用（不启动进程）→ 调用时按需启动 → 禁用后停止并释放进程。
    #[test]
    fn enable_is_on_demand_and_disable_stops_and_frees_resources() {
        let (mgr, _program, _data) = manager("lifecycle");
        install_into(&mgr, "demo-plugin");
        let info = mgr.set_enabled("demo-plugin", true, None).unwrap();
        assert!(info.enabled);
        assert_eq!(info.state, PluginState::Available);
        assert!(info.pid.is_none(), "启用后不能自动启动进程");
        assert_eq!(mgr.running_count(), 0);
        assert!(mgr.has_enabled());

        // 用户主动调用：按需启动并执行
        let out = mgr
            .invoke(
                "demo-plugin",
                "echo",
                json!({"mode": "echo", "value": 42}),
                Duration::from_secs(2),
            )
            .unwrap();
        assert_eq!(out["echo"], 42);
        let info = mgr.get("demo-plugin").unwrap();
        assert_eq!(info.state, PluginState::Running);
        let pid = info.pid.expect("运行中应有 pid");
        assert!(crate::plugins::process::process_alive(pid));
        assert_eq!(mgr.running_count(), 1);
        assert!(
            mgr.inner.reaper_running.load(Ordering::Acquire),
            "运行中应存在空闲调度线程"
        );

        // 禁用：进程立即停止、资源释放、配置保留
        let info = mgr.set_enabled("demo-plugin", false, None).unwrap();
        assert!(!info.enabled);
        assert_eq!(info.state, PluginState::Disabled);
        assert!(info.pid.is_none());
        assert_eq!(mgr.running_count(), 0);
        assert!(
            !crate::plugins::process::process_alive(pid),
            "禁用后插件进程必须退出"
        );
        assert!(!mgr.has_enabled());
        // 禁用后不能再调用
        assert!(mgr
            .invoke("demo-plugin", "echo", json!({}), Duration::from_secs(1))
            .is_err());
        mgr.shutdown();
    }

    /// 空闲超时自动退出：启动后无任何调用，超过清单里的空闲时间进程自动回收。
    #[test]
    fn idle_plugin_exits_automatically_and_releases_resources() {
        let (mgr, _program, _data) = manager("idle");
        let dir = install_into(&mgr, "demo-plugin");
        // 把空闲超时改成最小允许值 1 秒
        let mut m: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("plugin.json")).unwrap())
                .unwrap();
        m["idle_timeout_secs"] = json!(1);
        std::fs::write(dir.join("plugin.json"), m.to_string()).unwrap();
        mgr.refresh();
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        mgr.invoke(
            "demo-plugin",
            "echo",
            json!({"mode": "echo"}),
            Duration::from_secs(2),
        )
        .unwrap();
        let pid = mgr.get("demo-plugin").unwrap().pid.expect("应已启动");
        assert!(crate::plugins::process::process_alive(pid));
        // 等待空闲超时 + 停止回收（最多 5 秒内必须完成，不做高频轮询）
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if !crate::plugins::process::process_alive(pid) && mgr.running_count() == 0 {
                break;
            }
            assert!(Instant::now() < deadline, "空闲超时后插件进程未退出");
            std::thread::sleep(Duration::from_millis(50));
        }
        let info = mgr.get("demo-plugin").unwrap();
        assert_eq!(info.state, PluginState::Stopped);
        assert!(info.pid.is_none());
        // 启用状态保留：再次调用会重新按需启动
        assert!(info.enabled);
        mgr.invoke(
            "demo-plugin",
            "echo",
            json!({"mode": "echo"}),
            Duration::from_secs(2),
        )
        .unwrap();
        assert!(mgr.get("demo-plugin").unwrap().pid.is_some());
        mgr.shutdown();
    }

    /// 权限只授予清单声明的项；未授予 receive_events 的插件收不到事件；
    /// 未授予文本处理权限的插件不能成为插件语音输入的候选/选定插件。
    #[test]
    fn permissions_are_enforced_and_minimal() {
        let (mgr, _program, _data) = manager("perm");
        install_into(&mgr, "demo-plugin");
        // 授予清单未声明的权限 → 拒绝
        assert!(mgr
            .set_enabled(
                "demo-plugin",
                true,
                Some(vec![PERM_RECEIVE_EVENTS.into(), "admin".into()])
            )
            .is_err());
        // 只授予 own_config：没有 receive_events、没有文本处理权限
        let info = mgr
            .set_enabled("demo-plugin", true, Some(vec!["own_config".into()]))
            .unwrap();
        assert_eq!(info.granted, vec!["own_config".to_string()]);
        // 缺少 read/return 权限：不能作为文本处理候选、也不能被选定为插件语音处理器
        assert!(!mgr.is_text_transform_candidate("demo-plugin"));
        assert!(mgr.set_active_text_plugin(Some("demo-plugin")).is_err());
        // 事件通知：未授予 receive_events → 不投递、也不会因此启动进程
        mgr.notify_subscribers("asr_result", json!({"text": "hi"}));
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(mgr.running_count(), 0, "事件通知绝不能启动插件进程");
        // 文本处理：无活动插件/不可用候选 → KeepOriginal，不启动插件
        assert_eq!(
            mgr.transform_text_with_active_plugin("你好", None),
            TransformOutcome::KeepOriginal
        );
        assert_eq!(mgr.running_count(), 0);
        mgr.shutdown();
    }

    /// 事件只通知「已启用 + 已授权 receive_events + 订阅了该事件 + 正在运行」的插件；
    /// 绝不因事件启动新进程；取消授权/未订阅/未运行都收不到。
    #[test]
    fn events_only_notify_running_subscribed_and_authorized_plugins() {
        let (mgr, _program, _data) = manager("events");
        install_into(&mgr, "demo-plugin");
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        // 尚未运行：事件通知不应把它启动起来
        mgr.notify_subscribers("asr_result", json!({"text": "不应启动"}));
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(mgr.running_count(), 0, "事件通知绝不能拉起未运行的插件");
        // 手动启动后，订阅的事件能收到；清单没订阅的事件收不到
        mgr.start("demo-plugin").unwrap();
        mgr.notify_subscribers("asr_result", json!({"text": "事件测试"}));
        mgr.notify_subscribers("config_changed", json!({}));
        std::thread::sleep(Duration::from_millis(120));
        let got = mgr
            .invoke(
                "demo-plugin",
                "echo",
                json!({"mode": "events"}),
                Duration::from_secs(2),
            )
            .unwrap();
        let events: Vec<String> = serde_json::from_value(got["events"].clone()).unwrap();
        assert!(events.contains(&"asr_result".to_string()), "{events:?}");
        assert!(!events.contains(&"config_changed".to_string()));
        // 未授权 receive_events（只授 own_config）的插件收不到事件
        mgr.stop("demo-plugin").unwrap();
        mgr.set_enabled("demo-plugin", true, Some(vec!["own_config".into()]))
            .unwrap();
        mgr.start("demo-plugin").unwrap();
        mgr.notify_subscribers("asr_result", json!({"text": "不应收到"}));
        std::thread::sleep(Duration::from_millis(120));
        let got = mgr
            .invoke(
                "demo-plugin",
                "echo",
                json!({"mode": "events"}),
                Duration::from_secs(2),
            )
            .unwrap();
        let events: Vec<String> = serde_json::from_value(got["events"].clone()).unwrap();
        assert!(
            !events.contains(&"asr_result".to_string()),
            "未授予 receive_events 的插件不能收到事件：{events:?}"
        );
        mgr.shutdown();
    }

    /// 崩溃/自行退出的插件由 `reap_exited()` 回收：状态变异常、运行数为 0、
    /// 不自动重启；空闲（无在途任务）的运行插件状态转为「空闲」。
    #[test]
    fn reap_exited_reclaims_dead_plugins_and_marks_idle() {
        let (mgr, _program, _data) = manager("reap");
        install_into(&mgr, "plugin-a");
        install_into(&mgr, "plugin-b");
        mgr.set_enabled("plugin-a", true, None).unwrap();
        mgr.set_enabled("plugin-b", true, None).unwrap();
        mgr.start("plugin-a").unwrap();
        mgr.start("plugin-b").unwrap();
        assert_eq!(mgr.running_count(), 2);
        // 没有任何调用前：状态是运行中；空转后 reap 把无在途任务的转成空闲
        assert_eq!(mgr.get("plugin-a").unwrap().state, PluginState::Running);
        assert!(mgr.reap_exited());
        assert_eq!(mgr.get("plugin-a").unwrap().state, PluginState::Idle);
        // 再次 reap 无变化
        assert!(!mgr.reap_exited());
        // 让 plugin-a 崩溃（不经过 invoke 的调用后同步路径，模拟外部崩溃后 UI 刷新发现）
        let _ = mgr.invoke(
            "plugin-a",
            "echo",
            json!({"mode": "crash"}),
            Duration::from_secs(2),
        );
        // invoke 的 sync_state_after_call 已标异常并回收
        assert_eq!(mgr.get("plugin-a").unwrap().state, PluginState::Faulted);
        assert_eq!(mgr.running_count(), 1);
        assert!(!mgr.is_running("plugin-a"));
        assert!(mgr.is_running("plugin-b"));
        // 另一个插件不受影响，仍可正常调用
        let ok = mgr
            .invoke(
                "plugin-b",
                "echo",
                json!({"mode": "echo", "value": 1}),
                Duration::from_secs(2),
            )
            .unwrap();
        assert_eq!(ok["echo"], 1);
        mgr.shutdown();
    }

    /// 后台操作提示：spawn_op 在工作线程执行完成后写入提示，界面 take_op_notice 取走即清。
    #[test]
    fn async_op_notice_is_delivered_and_taken_once() {
        let (mgr, _program, _data) = manager("op-notice");
        install_into(&mgr, "demo-plugin");
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        mgr.start("demo-plugin").unwrap();
        assert!(mgr.take_op_notice().is_none());
        mgr.spawn_op("health", |m| match m.health("demo-plugin") {
            Ok(()) => "健康检查通过".to_string(),
            Err(e) => format!("健康检查失败：{e}"),
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let msg = loop {
            if let Some(msg) = mgr.take_op_notice() {
                break msg;
            }
            assert!(
                Instant::now() < deadline,
                "后台操作应在限定时间内完成并写入提示"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(msg.contains("健康检查通过"), "{msg}");
        assert!(mgr.take_op_notice().is_none(), "提示取走即清空");
        mgr.shutdown();
    }

    /// 插件语音文本处理超时的按插件声明等待：旧插件默认 1.5 秒；声明了更长超时的
    /// 插件必须能等到它自己声明的时限（否则在线翻译类插件永远来不及返回）。
    #[test]
    fn plugin_voice_text_honors_declared_timeout_and_cancel_discards_stale_result() {
        let (mgr, _program, _data) = manager("text-timeout");
        let dir = install_into(&mgr, "slow-plugin");
        // 清单声明 4 秒超时
        let manifest_path = dir.join("plugin.json");
        let mut m: Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        m["text_transform_timeout_ms"] = json!(4000);
        m["permissions"] = json!(["read_input_text", "return_text", "own_config"]);
        m["events"] = json!([]);
        m["capabilities"] = json!(["text_transform"]);
        std::fs::write(&manifest_path, m.to_string()).unwrap();
        mgr.refresh();
        mgr.set_enabled("slow-plugin", true, None).unwrap();
        mgr.set_active_text_plugin(Some("slow-plugin")).unwrap();
        // 插件握手后延迟 2 秒才返回：旧实现 1.5 秒就超时，现在必须等到结果
        mgr.write_config("slow-plugin", &json!({"test_text_delay_ms": 2000}))
            .unwrap();
        assert_eq!(
            mgr.get("slow-plugin").unwrap().text_transform_timeout_ms,
            4000
        );
        assert!(
            mgr.text_transform_timeout_of("slow-plugin") >= Duration::from_secs(4),
            "等待上限必须来自清单声明"
        );
        let started = Instant::now();
        let outcome = mgr.transform_text_with_active_plugin("hello", None);
        assert!(
            started.elapsed() >= Duration::from_millis(1900),
            "应等待到插件返回"
        );
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(
            outcome,
            TransformOutcome::Transformed {
                text: "HELLO".into(),
                plugins: vec!["slow-plugin".into()]
            }
        );

        // 取消：置位取消标记后立刻返回 Cancelled，且不返回任何文本
        let shared_cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&shared_cancel);
        let setter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            flag.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let outcome = mgr.transform_text_with_active_plugin("hello", Some(&shared_cancel));
        setter.join().unwrap();
        assert_eq!(outcome, TransformOutcome::Cancelled);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "取消必须立刻生效，不能等插件慢慢返回：{:?}",
            started.elapsed()
        );
        // 取消后延迟到达的结果被丢弃：下一次正常调用返回的是自己的结果
        assert_eq!(
            mgr.transform_text_with_active_plugin("world", None),
            TransformOutcome::Transformed {
                text: "WORLD".into(),
                plugins: vec!["slow-plugin".into()]
            }
        );
        mgr.shutdown();
    }

    /// 旧插件（清单未声明文本超时）依然保持 1.5 秒超时行为，不受新字段影响。
    #[test]
    fn legacy_plugin_without_declared_timeout_keeps_default_1500ms() {
        let (mgr, _program, _data) = manager("legacy-timeout");
        install_into(&mgr, "legacy-plugin");
        mgr.set_enabled("legacy-plugin", true, None).unwrap();
        assert_eq!(
            mgr.get("legacy-plugin").unwrap().text_transform_timeout_ms,
            1500
        );
        assert_eq!(
            mgr.text_transform_timeout_of("legacy-plugin"),
            TEXT_TASK_TIMEOUT
        );
        mgr.set_active_text_plugin(Some("legacy-plugin")).unwrap();
        // 旧插件正常处理，结果不受影响
        assert_eq!(
            mgr.transform_text_with_active_plugin("abc", None),
            TransformOutcome::Transformed {
                text: "ABC".into(),
                plugins: vec!["legacy-plugin".into()]
            }
        );
        mgr.shutdown();
    }

    /// 有 settings_entry 的插件可拉起设置程序；未声明则明确报错、不启动任何进程。
    #[test]
    fn launch_settings_spawns_settings_exe_with_env_and_no_settings_errors() {
        let (mgr, _program, _data) = manager("settings-launch");
        install_into(&mgr, "demo-plugin");
        // 未声明 settings_entry：明确报错
        let err = mgr.launch_settings("demo-plugin").unwrap_err();
        assert!(err.contains("没有提供设置界面"), "{err}");
        // 声明 settings_entry 但文件不存在：清单校验失败（不兼容），启动报错
        let dir = _program.join("demo-plugin");
        let settings_exe = dir.join("settings.exe");
        // 用一个真实可执行文件（最小测试插件 exe）充当设置程序：它不读 stdin 会立即退出，
        // 这里只验证拉起路径、环境变量和 PID 返回，不验证设置窗口内容。
        let template = example_plugin_exe().unwrap();
        std::fs::copy(&template, &settings_exe).unwrap();
        let mut m: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("plugin.json")).unwrap())
                .unwrap();
        m["settings_entry"] = json!("settings.exe");
        std::fs::write(dir.join("plugin.json"), m.to_string()).unwrap();
        mgr.refresh();
        assert!(mgr.get("demo-plugin").unwrap().has_settings);
        let pid = mgr
            .launch_settings("demo-plugin")
            .expect("应能拉起设置程序");
        assert!(pid > 0);
        // 不存在的插件 ID
        assert!(mgr.launch_settings("no-such").is_err());
        mgr.shutdown();
    }
    /// 插件语音输入：选定单个文本插件后才处理；候选只包含已启用+兼容+能力+权限的插件。
    #[test]
    fn plugin_voice_selection_is_opt_in_and_never_loses_original_text() {
        let (mgr, _program, _data) = manager("text");
        install_into(&mgr, "demo-plugin");
        // 未启用：不是候选，也不能选定
        assert!(mgr.text_transform_candidates().is_empty());
        assert!(mgr.set_active_text_plugin(Some("demo-plugin")).is_err());
        assert_eq!(
            mgr.transform_text_with_active_plugin("hello", None),
            TransformOutcome::KeepOriginal
        );
        assert_eq!(mgr.running_count(), 0);

        // 启用后成为候选，但未选定前仍不处理
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        assert_eq!(
            mgr.text_transform_candidates(),
            vec![("demo-plugin".to_string(), "最小测试插件".to_string())]
        );
        assert_eq!(
            mgr.transform_text_with_active_plugin("hello", None),
            TransformOutcome::KeepOriginal
        );
        assert_eq!(mgr.running_count(), 0);

        // 选定后：只调用该单个插件
        mgr.set_active_text_plugin(Some("demo-plugin")).unwrap();
        assert_eq!(
            mgr.transform_text_with_active_plugin("hello", None),
            TransformOutcome::Transformed {
                text: "HELLO".into(),
                plugins: vec!["demo-plugin".into()]
            }
        );
        assert_eq!(mgr.running_count(), 1);

        // 禁用后不再是候选，也不再处理（状态明确变为未就绪，不自动换别的插件）
        mgr.set_enabled("demo-plugin", false, None).unwrap();
        assert!(!mgr.is_text_transform_candidate("demo-plugin"));
        assert!(mgr.active_text_plugin_ready().is_none());
        assert_eq!(
            mgr.transform_text_with_active_plugin("hello", None),
            TransformOutcome::KeepOriginal
        );
        mgr.shutdown();
    }

    /// 插件语音输入：插件失败（错误/非法结构/超时/崩溃）时返回 KeepOriginal，原文由调用方保留。
    #[test]
    fn plugin_voice_failure_does_not_corrupt_result_or_kill_host() {
        let (mgr, program, _data) = manager("text-fail");
        install_into(&mgr, "demo-plugin");
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        mgr.set_active_text_plugin(Some("demo-plugin")).unwrap();
        // 正常情况下成功
        assert_eq!(
            mgr.transform_text_with_active_plugin("abc", None),
            TransformOutcome::Transformed {
                text: "ABC".into(),
                plugins: vec!["demo-plugin".into()]
            }
        );
        // 删掉能力后拒绝（变成不可用候选）
        let mut m: Value = serde_json::from_str(
            &std::fs::read_to_string(program.join("demo-plugin").join("plugin.json")).unwrap(),
        )
        .unwrap();
        m["capabilities"] = json!(["echo"]);
        m["permissions"] = json!(["receive_events"]);
        m["events"] = json!([]);
        std::fs::write(
            program.join("demo-plugin").join("plugin.json"),
            m.to_string(),
        )
        .unwrap();
        mgr.refresh();
        assert!(!mgr.is_text_transform_candidate("demo-plugin"));
        assert_eq!(
            mgr.transform_text_with_active_plugin("abc", None),
            TransformOutcome::KeepOriginal
        );
        mgr.shutdown();
    }

    /// 插件返回空串/纯空白/非法结构都按失败处理，原文必须保留；正常中文不受影响。
    #[test]
    fn plugin_voice_rejects_empty_blank_and_invalid_output_without_overwriting() {
        for (name, mode) in [
            ("text-empty", "empty"),
            ("text-blank", "blank"),
            ("text-bad-shape", "bad_shape"),
        ] {
            let (mgr, _program, _data) = manager(name);
            install_into(&mgr, "demo-plugin");
            mgr.set_enabled("demo-plugin", true, None).unwrap();
            mgr.set_active_text_plugin(Some("demo-plugin")).unwrap();
            mgr.write_config("demo-plugin", &json!({"test_text_mode": mode}))
                .unwrap();
            assert_eq!(
                mgr.transform_text_with_active_plugin("原始识别文本", None),
                TransformOutcome::KeepOriginal,
                "mode={mode} 时应保留原文"
            );
            mgr.shutdown();
        }

        let (mgr, _program, _data) = manager("text-chinese");
        install_into(&mgr, "demo-plugin");
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        mgr.set_active_text_plugin(Some("demo-plugin")).unwrap();
        assert_eq!(
            mgr.transform_text_with_active_plugin("你好，世界", None),
            TransformOutcome::Transformed {
                text: "你好，世界".into(),
                plugins: vec!["demo-plugin".into()]
            },
            "正常中文插件输出不能被误判为空"
        );
        mgr.shutdown();
    }

    /// 插件超时按失败处理，原文必须保留（不能被空结果或错误覆盖）。
    #[test]
    fn plugin_voice_timeout_keeps_original() {
        let (mgr, _program, _data) = manager("text-timeout-original");
        install_into(&mgr, "demo-plugin");
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        mgr.set_active_text_plugin(Some("demo-plugin")).unwrap();
        // 默认 1.5 秒超时；插件要 3 秒才返回
        mgr.write_config("demo-plugin", &json!({"test_text_delay_ms": 3000}))
            .unwrap();
        let started = Instant::now();
        assert_eq!(
            mgr.transform_text_with_active_plugin("超时前的原文", None),
            TransformOutcome::KeepOriginal
        );
        assert!(
            started.elapsed() >= TEXT_TASK_TIMEOUT,
            "必须等满声明的超时后再回退，不能提前误报成功"
        );
        mgr.shutdown();
    }

    /// 状态持久化：启用/授权/选定的活动文本处理插件写入 state.json，重建管理器后自动恢复。
    #[test]
    fn state_persists_across_restart_and_user_config_is_separate() {
        let (program, data) = fresh_root("persist");
        install_example_plugin(&program, "demo-plugin");
        {
            let mgr = PluginManager::new(program.clone(), Some(data.clone()));
            mgr.set_enabled("demo-plugin", true, None).unwrap();
            mgr.set_active_text_plugin(Some("demo-plugin")).unwrap();
            mgr.write_config("demo-plugin", &json!({"user": "设置"}))
                .unwrap();
            mgr.shutdown();
        }
        // 状态文件在用户数据目录，不在程序目录
        assert!(data.join("state.json").is_file());
        assert!(!program.join("demo-plugin").join("state.json").exists());
        // 用户配置在独立目录，不在插件程序目录
        assert!(data.join("demo-plugin").join("config.json").is_file());
        assert!(!program.join("demo-plugin").join("config.json").exists());

        let mgr = PluginManager::new(program.clone(), Some(data.clone()));
        let info = mgr.get("demo-plugin").unwrap();
        assert!(info.enabled, "重启后启用状态应保留");
        assert_eq!(
            mgr.active_text_plugin(),
            Some("demo-plugin".to_string()),
            "重启后选定的文本处理插件应保留"
        );
        assert!(mgr.active_text_plugin_ready().is_some());
        assert_eq!(
            info.state,
            PluginState::Available,
            "重启只恢复启用状态，不自动启动进程"
        );
        assert_eq!(mgr.read_config("demo-plugin"), json!({"user": "设置"}));
        assert_eq!(mgr.running_count(), 0);
        mgr.shutdown();
    }

    /// 损坏的 state.json 不影响启动，按默认状态继续并另存坏文件。
    #[test]
    fn corrupt_state_file_is_backed_up_and_ignored() {
        let (program, data) = fresh_root("bad-state");
        install_example_plugin(&program, "demo-plugin");
        std::fs::write(data.join("state.json"), "{ not valid").unwrap();
        let mgr = PluginManager::new(program, Some(data.clone()));
        assert_eq!(mgr.get("demo-plugin").unwrap().state, PluginState::Disabled);
        assert!(data.join("state.json.bad").exists());
    }

    /// 本地安装 / 更新 / 卸载：配置保留、旧版本文件被替换、卸载删除程序目录。
    #[test]
    fn install_update_and_uninstall_with_config_preservation() {
        let (mgr, program, data) = manager("install");
        let staging_root = test_plugin_dir("install-src");
        let _ = std::fs::remove_dir_all(&staging_root);
        std::fs::create_dir_all(&staging_root).unwrap();
        let src_v1 = install_example_plugin(&staging_root, "demo-plugin");
        // 在源目录放一个备注文件，验证会被复制
        std::fs::write(src_v1.join("README.md"), "v1").unwrap();

        let info = mgr.install_from_dir(&src_v1).expect("安装应成功");
        assert_eq!(info.id, "demo-plugin");
        assert_eq!(
            info.state,
            PluginState::Disabled,
            "安装后默认禁用，需用户启用"
        );
        assert!(program.join("demo-plugin").join("plugin.exe").is_file());
        assert!(program.join("demo-plugin").join("README.md").is_file());
        // 不残留暂存/备份目录
        for entry in std::fs::read_dir(&program).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            assert!(
                !name.starts_with(".staging") && !name.starts_with(".backup"),
                "{name}"
            );
        }
        // 启用并写入用户配置
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        mgr.write_config("demo-plugin", &json!({"keep": "我"}))
            .unwrap();
        mgr.invoke(
            "demo-plugin",
            "echo",
            json!({"mode": "echo", "value": 1}),
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(mgr.running_count(), 1);

        // 更新到 v2（同一 id 新版本号+新 README）
        let src_v2 = staging_root.join("v2").join("demo-plugin");
        std::fs::create_dir_all(&src_v2).unwrap();
        std::fs::copy(src_v1.join("plugin.exe"), src_v2.join("plugin.exe")).unwrap();
        std::fs::write(src_v2.join("README.md"), "v2").unwrap();
        let mut m: Value =
            serde_json::from_str(&std::fs::read_to_string(src_v1.join("plugin.json")).unwrap())
                .unwrap();
        m["version"] = json!("2.0.0");
        std::fs::write(src_v2.join("plugin.json"), m.to_string()).unwrap();
        let info = mgr.update_from_dir(&src_v2).expect("更新应成功");
        assert_eq!(info.version, "2.0.0");
        assert_eq!(
            std::fs::read_to_string(program.join("demo-plugin").join("README.md")).unwrap(),
            "v2"
        );
        // 更新保留用户配置与启用状态
        assert_eq!(mgr.read_config("demo-plugin"), json!({"keep": "我"}));
        assert!(mgr.get("demo-plugin").unwrap().enabled);
        assert_eq!(mgr.running_count(), 0, "更新后旧进程已停止，新版本按需启动");

        // 卸载：程序目录删除，默认保留用户配置
        let summary = mgr.uninstall("demo-plugin", false).unwrap();
        assert!(summary.data_kept);
        assert!(!program.join("demo-plugin").exists());
        assert!(mgr.list().is_empty());
        assert!(data.join("demo-plugin").join("config.json").is_file());
        // 彻底卸载：连用户数据一起删
        let reinstall = mgr.install_from_dir(&src_v2).unwrap();
        assert_eq!(reinstall.id, "demo-plugin");
        let summary = mgr.uninstall("demo-plugin", true).unwrap();
        assert!(!summary.data_kept);
        assert!(!data.join("demo-plugin").exists());
        assert!(mgr.list().is_empty());
        let _ = std::fs::remove_dir_all(&staging_root);
    }

    /// 安装非法来源：缺清单/路径穿越/不兼容版本/不存在目录，全部明确报错且不留下半截文件。
    #[test]
    fn install_rejects_invalid_sources_cleanly() {
        let (mgr, program, _data) = manager("install-bad");
        // 不存在目录
        assert!(mgr.install_from_dir(&program.join("no-such")).is_err());
        // 空目录（无 plugin.json）
        let empty = program.join("empty-src");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(mgr.install_from_dir(&empty).is_err());
        // 清单路径穿越
        let evil = program.join("evil-src");
        std::fs::create_dir_all(&evil).unwrap();
        std::fs::write(evil.join("plugin.exe"), b"x").unwrap();
        let mut m: Value = serde_json::from_str(
            &std::fs::read_to_string(
                install_example_plugin(&program, "tmp-good").join("plugin.json"),
            )
            .unwrap(),
        )
        .unwrap();
        m["id"] = json!("evil-src");
        m["entry"] = json!("../evil-src/plugin.exe");
        std::fs::write(evil.join("plugin.json"), m.to_string()).unwrap();
        assert!(mgr.install_from_dir(&evil).is_err());
        // 版本不兼容（大于主程序支持版本）
        let future = program.join("future-src");
        std::fs::create_dir_all(&future).unwrap();
        std::fs::write(future.join("plugin.exe"), b"x").unwrap();
        let mut m: Value = serde_json::from_str(
            &std::fs::read_to_string(program.join("tmp-good").join("plugin.json")).unwrap(),
        )
        .unwrap();
        m["id"] = json!("future-src");
        m["api_version"] = json!(PLUGIN_API_VERSION + 1);
        std::fs::write(future.join("plugin.json"), m.to_string()).unwrap();
        assert!(mgr.install_from_dir(&future).is_err());
        // 所有失败都不应在 program 里留下安装产物或暂存目录
        for entry in std::fs::read_dir(&program).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            assert!(
                !name.starts_with(".staging") && !name.starts_with(".backup"),
                "{name}"
            );
            assert!(
                name.ends_with("-src") || name == "tmp-good",
                "意外目录：{name}"
            );
        }
    }

    /// 更新失败（暂存验证阶段的清单损坏/缺入口）时保留旧版本不受影响。
    #[test]
    fn failed_update_keeps_old_version_intact() {
        let (mgr, program, _data) = manager("update-rollback");
        let staging_root = test_plugin_dir("rollback-src");
        let _ = std::fs::remove_dir_all(&staging_root);
        std::fs::create_dir_all(&staging_root).unwrap();
        let src = install_example_plugin(&staging_root, "demo-plugin");
        std::fs::write(src.join("README.md"), "old").unwrap();
        mgr.install_from_dir(&src).unwrap();
        // 构造一个清单合法但入口缺失的来源（源目录校验就会失败，旧版本必须纹丝不动）
        let bad_src = staging_root.join("bad").join("demo-plugin");
        std::fs::create_dir_all(&bad_src).unwrap();
        std::fs::copy(src.join("plugin.json"), bad_src.join("plugin.json")).unwrap();
        assert!(mgr.update_from_dir(&bad_src).is_err());
        assert!(program.join("demo-plugin").join("plugin.exe").is_file());
        assert_eq!(
            std::fs::read_to_string(program.join("demo-plugin").join("README.md")).unwrap(),
            "old"
        );
        assert_eq!(mgr.get("demo-plugin").unwrap().state, PluginState::Disabled);
        let _ = std::fs::remove_dir_all(&staging_root);
    }

    /// 崩溃插件：调用失败被归类、状态标异常、不影响管理器继续服务其它插件；不自动无限重启。
    #[test]
    fn crashed_plugin_is_faulted_not_restarted_and_other_plugins_keep_working() {
        let (mgr, _program, _data) = manager("crash");
        install_into(&mgr, "plugin-a");
        install_into(&mgr, "plugin-b");
        mgr.set_enabled("plugin-a", true, None).unwrap();
        mgr.set_enabled("plugin-b", true, None).unwrap();
        let err = mgr
            .invoke(
                "plugin-a",
                "echo",
                json!({"mode": "crash"}),
                Duration::from_secs(2),
            )
            .unwrap_err();
        assert_eq!(
            err.status(),
            super::super::protocol::ResponseStatus::Unavailable
        );
        let a = mgr.get("plugin-a").unwrap();
        assert_eq!(a.state, PluginState::Faulted);
        assert!(a.error.is_some());
        assert!(a.pid.is_none());
        assert_eq!(mgr.running_count(), 0);
        // 不自动重启：稍等片刻仍然没有进程
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(mgr.running_count(), 0);
        // 其它插件完全不受影响
        let ok = mgr
            .invoke(
                "plugin-b",
                "echo",
                json!({"mode": "echo", "value": "正常"}),
                Duration::from_secs(2),
            )
            .unwrap();
        assert_eq!(ok["echo"], "正常");
        assert_eq!(mgr.get("plugin-b").unwrap().state, PluginState::Running);
        // 用户再次主动调用可以重新启动（不是无限自动重启，是用户显式触发）
        let again = mgr
            .invoke(
                "plugin-a",
                "echo",
                json!({"mode": "echo", "value": 7}),
                Duration::from_secs(2),
            )
            .unwrap();
        assert_eq!(again["echo"], 7);
        assert_eq!(mgr.get("plugin-a").unwrap().state, PluginState::Running);
        mgr.shutdown();
    }

    /// 同一插件连续调用与并发调用：结果正确、在途计数归零、无死锁。
    #[test]
    fn sequential_and_concurrent_calls_do_not_deadlock_or_leak() {
        let (mgr, _program, _data) = manager("concurrency");
        install_into(&mgr, "demo-plugin");
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        // 连续 20 次调用
        for i in 0..20 {
            let out = mgr
                .invoke(
                    "demo-plugin",
                    "echo",
                    json!({"mode": "echo", "value": i}),
                    Duration::from_secs(2),
                )
                .unwrap();
            assert_eq!(out["echo"], i);
        }
        // 4 个线程并发调用（未超过并发上限）
        let mut handles = Vec::new();
        for i in 0..4 {
            let mgr = mgr.clone();
            handles.push(std::thread::spawn(move || {
                mgr.invoke(
                    "demo-plugin",
                    "echo",
                    json!({"mode": "slow", "ms": 60, "value": i}),
                    Duration::from_secs(2),
                )
            }));
        }
        for h in handles {
            h.join().unwrap().expect("并发任务应成功");
        }
        let info = mgr.get("demo-plugin").unwrap();
        assert_eq!(info.in_flight, 0);
        assert_eq!(info.state, PluginState::Running);
        // 并发启动保护：两个线程同时 start 不应产生两个进程
        mgr.stop("demo-plugin").unwrap();
        let m1 = mgr.clone();
        let m2 = mgr.clone();
        let t1 = std::thread::spawn(move || m1.start("demo-plugin"));
        let t2 = std::thread::spawn(move || m2.start("demo-plugin"));
        let r1 = t1.join().unwrap();
        let r2 = t2.join().unwrap();
        assert!(r1.is_ok() && r2.is_ok());
        assert_eq!(mgr.running_count(), 1, "同一插件不能重复启动出两个进程");
        mgr.shutdown();
    }

    /// 管理器关闭：所有运行中插件进程都被回收；关闭后不能再启动。
    #[test]
    fn shutdown_stops_all_running_plugins_and_blocks_new_starts() {
        let (mgr, _program, _data) = manager("shutdown");
        install_into(&mgr, "plugin-a");
        install_into(&mgr, "plugin-b");
        for id in ["plugin-a", "plugin-b"] {
            mgr.set_enabled(id, true, None).unwrap();
            mgr.invoke(id, "echo", json!({"mode": "echo"}), Duration::from_secs(2))
                .unwrap();
        }
        let pids: Vec<u32> = ["plugin-a", "plugin-b"]
            .iter()
            .map(|id| mgr.get(id).unwrap().pid.unwrap())
            .collect();
        assert_eq!(mgr.running_count(), 2);
        mgr.shutdown();
        assert_eq!(mgr.running_count(), 0);
        for pid in pids {
            assert!(
                !crate::plugins::process::process_alive(pid),
                "关闭后插件进程必须退出"
            );
        }
        for id in ["plugin-a", "plugin-b"] {
            let info = mgr.get(id).unwrap();
            assert!(info.pid.is_none());
            assert_eq!(info.state, PluginState::Stopped);
            assert!(info.enabled, "关闭不改变启用状态");
            assert!(mgr.start(id).is_err(), "关闭后不能再启动插件");
        }
        // 幂等
        mgr.shutdown();
    }

    /// 插件程序目录在运行期间被删除：下一次刷新会停掉旧实例并移出列表。
    #[test]
    fn refresh_stops_plugins_removed_from_disk() {
        let (mgr, program, _data) = manager("refresh-remove");
        install_into(&mgr, "demo-plugin");
        mgr.set_enabled("demo-plugin", true, None).unwrap();
        mgr.invoke(
            "demo-plugin",
            "echo",
            json!({"mode": "echo"}),
            Duration::from_secs(2),
        )
        .unwrap();
        let pid = mgr.get("demo-plugin").unwrap().pid.unwrap();
        // Windows 不允许删除被运行中进程占用的 exe，所以先改 plugin.json 模拟"清单已变更"，
        // 再 refresh：旧进程必须被停掉（这也是更新插件后的正常路径）
        let manifest_path = program.join("demo-plugin").join("plugin.json");
        let mut m: Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        m["version"] = json!("1.0.1");
        std::fs::write(&manifest_path, m.to_string()).unwrap();
        mgr.refresh();
        assert_eq!(mgr.running_count(), 0);
        assert!(
            !crate::plugins::process::process_alive(pid),
            "清单变更后旧进程必须停止"
        );
        assert_eq!(
            mgr.get("demo-plugin").unwrap().state,
            PluginState::Available
        );

        // 插件已停止后目录被删：refresh 后从列表消失
        std::fs::remove_dir_all(program.join("demo-plugin")).unwrap();
        mgr.refresh();
        assert!(mgr.list().is_empty());
        assert_eq!(mgr.running_count(), 0);
    }

    /// 压力：反复启用/禁用/调用/停止 + 多插件并发 + 重复安装卸载，检查无残留进程。
    #[test]
    fn stress_start_stop_cycles_leave_no_processes() {
        let (mgr, _program, _data) = manager("stress");
        install_into(&mgr, "plugin-a");
        install_into(&mgr, "plugin-b");
        let mut seen_pids = Vec::new();
        for round in 0..6 {
            for id in ["plugin-a", "plugin-b"] {
                mgr.set_enabled(id, true, None).unwrap();
                let out = mgr
                    .invoke(
                        id,
                        "echo",
                        json!({"mode": "echo", "value": round}),
                        Duration::from_secs(2),
                    )
                    .unwrap();
                assert_eq!(out["echo"], round);
                if let Some(pid) = mgr.get(id).unwrap().pid {
                    seen_pids.push(pid);
                }
            }
            // 并发调用
            let mut hs = Vec::new();
            for id in ["plugin-a", "plugin-b"] {
                let m = mgr.clone();
                hs.push(std::thread::spawn(move || {
                    m.invoke(
                        id,
                        "echo",
                        json!({"mode": "echo", "value": id}),
                        Duration::from_secs(2),
                    )
                }));
            }
            for h in hs {
                h.join().unwrap().unwrap();
            }
            for id in ["plugin-a", "plugin-b"] {
                mgr.set_enabled(id, false, None).unwrap();
            }
            assert_eq!(mgr.running_count(), 0);
        }
        std::thread::sleep(Duration::from_millis(120));
        let mut alive = Vec::new();
        for pid in &seen_pids {
            if crate::plugins::process::process_alive(*pid) {
                alive.push(*pid);
            }
        }
        assert!(alive.is_empty(), "反复启停后仍存活进程：{alive:?}");
        assert!(mgr.list().iter().all(|p| p.pid.is_none()));
        mgr.shutdown();
    }

    /// 重复安装同一插件（幂等覆盖）不产生多个条目或残留暂存目录。
    #[test]
    fn repeated_install_is_idempotent() {
        let (mgr, program, _data) = manager("reinstall");
        let staging_root = test_plugin_dir("reinstall-src");
        let _ = std::fs::remove_dir_all(&staging_root);
        std::fs::create_dir_all(&staging_root).unwrap();
        let src = install_example_plugin(&staging_root, "demo-plugin");
        for _ in 0..3 {
            mgr.install_from_dir(&src).unwrap();
        }
        assert_eq!(mgr.list().len(), 1);
        assert!(mgr.list().iter().all(|p| p.id == "demo-plugin"));
        let entries: Vec<String> = std::fs::read_dir(&program)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec!["demo-plugin".to_string()]);
        let _ = std::fs::remove_dir_all(&staging_root);
    }

    /// 插件的示例 exe 必须存在（整个测试模块依赖它；缺少时明确报错而不是悄悄跳过）。
    #[test]
    fn example_test_plugin_is_available_and_not_installed_by_default() {
        assert!(
            example_plugin_exe().is_some(),
            "最小测试插件 exe 应可被测试定位/构建"
        );
        let (mgr, _program, _data) = manager("no-default-install");
        assert!(
            mgr.list().is_empty(),
            "最小测试插件绝不能默认安装进插件目录"
        );
    }
}
