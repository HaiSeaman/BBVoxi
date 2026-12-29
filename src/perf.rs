//! v1.9.0 性能统计：按「服务商 + 模型」分别累计使用时长与自定义单价费用估算，
//! 并记录识别成功率、首次/最终响应时间与最近一次识别失败原因。
//!
//! 单独保存为 `perf.json`（与 config.json / history.json 同一目录）：
//! - 不混进配置：不影响配置版本升级，也不会误触发「未保存」提醒；
//! - 不写音频内容、识别正文、API Key / 密钥；失败原因落盘前统一脱敏；
//! - 每次会话结束 / 修改单价时原子写盘；文件很小，且不在音频采集回调里做。

use crate::config::Provider;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// 统计文件结构版本：以后改结构时 +1，读老文件按缺省值兼容。
/// v2：新增按服务商分别累计的识别性能（旧版本没有服务商归属的数据只保留在合计里）。
/// v3：新增按固定时间片分桶的明细，支持「日 / 周 / 月」时间范围查询。
/// v4：每个模型新增 messages（累计识别条数）与 chars（累计识别字数）。
pub const PERF_FILE_VERSION: u32 = 4;
/// 失败原因/说明里的原始文本最多保留这么多字符，避免异常超长文本把统计文件撑大。
const MAX_REASON_CHARS: usize = 120;
/// 分桶时间片长度（秒）：10 分钟一片。只用整片与窗口起点有交集来判断归属，
/// 所以「近 24 小时」最多只会多算不到 10 分钟，比按小时分桶精确得多；
/// 而且只记录真正有会话的时间片，空片不会落盘。
const SECS_PER_BUCKET: u64 = 600;
/// 分桶保留多少片（= 31 天）：够算「近 30 天」，更早的片在历史总计里已经记过，直接丢弃。
const BUCKET_RETAIN: u64 = 31 * 24 * (3600 / SECS_PER_BUCKET);

/// 统计时间范围（界面上「日 / 周 / 月 / 全部」四选一）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimeRange {
    /// 近 24 小时
    Day,
    /// 近 7 天
    Week,
    /// 近 30 天
    Month,
    /// 全部（从启用统计起的累计）
    #[default]
    All,
}

impl TimeRange {
    /// 界面上的选择顺序
    pub const ALL: [TimeRange; 4] = [
        TimeRange::Day,
        TimeRange::Week,
        TimeRange::Month,
        TimeRange::All,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TimeRange::Day => "日",
            TimeRange::Week => "周",
            TimeRange::Month => "月",
            TimeRange::All => "全部",
        }
    }

    /// 悬停说明（把口径讲清楚，免得主人猜）
    pub fn hint(self) -> &'static str {
        match self {
            TimeRange::Day => "近 24 小时的数据",
            TimeRange::Week => "近 7 天的数据",
            TimeRange::Month => "近 30 天的数据",
            TimeRange::All => "全部时间的数据（累计）",
        }
    }

    /// 汇总里「总时长」那一格的标题：跟着范围变，一眼看清统计口径
    pub fn total_label(self) -> &'static str {
        match self {
            TimeRange::Day => "近 24 小时时长",
            TimeRange::Week => "近 7 天时长",
            TimeRange::Month => "近 30 天时长",
            TimeRange::All => "总累计语音时长",
        }
    }

    /// 窗口秒数；`None` = 全部（不加时间限制）
    fn window_secs(self) -> Option<u64> {
        match self {
            TimeRange::Day => Some(24 * 3600),
            TimeRange::Week => Some(7 * 24 * 3600),
            TimeRange::Month => Some(30 * 24 * 3600),
            TimeRange::All => None,
        }
    }
}

/// 当前 Unix 秒（分桶与窗口过滤用）
fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 一个时间片内某个模型的音频使用量与识别条数/字数
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelUse {
    pub provider: Provider,
    pub model: String,
    pub audio_ms: u64,
    /// 识别条数（成功 + 失败，按 Esc 取消不计）
    pub messages: u64,
    /// 成功识别出的字数（失败与取消不计）
    pub chars: u64,
}

/// 一个 10 分钟时间片的明细桶：按模型记音频时长、按服务商记识别性能
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Bucket {
    models: Vec<ModelUse>,
    providers: Vec<ProviderPerf>,
}

/// 单个「服务商 + 模型」的使用记录。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelStats {
    pub provider: Provider,
    pub model: String,
    /// 实际提交给服务商的音频时长（毫秒）= 成功发送的 16kHz 单声道样本数 ÷ 16。
    /// 不含等待连接、等待最终结果等时间。
    pub audio_ms: u64,
    /// 自定义每小时单价（元/小时）；`None` = 未设置（不等于免费）。
    pub price_per_hour: Option<f64>,
    /// 累计识别条数（成功 + 失败，不管成功失败都算；按 Esc 取消不计）
    pub messages: u64,
    /// 累计识别字数（只累计成功识别出的字数）
    pub chars: u64,
}

/// 最近一次真正发生的识别失败（只保留最近一条，新错误覆盖旧错误）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastFailure {
    /// 失败本地时间：`YYYY-MM-DD HH:MM:SS`
    pub at: String,
    pub provider: Provider,
    pub model: String,
    /// 简短原因（已脱敏，如「连接中断」）
    pub reason: String,
    /// 通俗解释与下一步建议（已脱敏）
    pub explanation: String,
}

/// 某一家服务商的识别性能累计（v1.9.1 新增：识别性能卡片按服务商分别展示）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderPerf {
    pub provider: Provider,
    /// 成功识别次数（仅本版起按服务商分别累计）
    pub successes: u64,
    /// 失败识别次数
    pub failures: u64,
    /// 响应时间只累计识别成功的任务（失败/取消不计入平均值）
    first_response_ms_sum: u64,
    first_response_count: u64,
    final_response_ms_sum: u64,
    final_response_count: u64,
}

/// 界面展示用的一份识别性能统计（全部服务商或单家服务商通用）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PerfStats {
    pub successes: u64,
    pub failures: u64,
    pub first_response_avg_ms: Option<f64>,
    pub final_response_avg_ms: Option<f64>,
}

impl PerfStats {
    /// 有效识别任务次数 = 成功 + 失败（取消不计）
    pub fn effective_tasks(&self) -> u64 {
        self.successes.saturating_add(self.failures)
    }

    /// 成功率（0~1）；没有有效任务时返回 None（不能编造 0% 或 100%）
    pub fn success_rate(&self) -> Option<f64> {
        let tasks = self.effective_tasks();
        (tasks > 0).then(|| self.successes as f64 / tasks as f64)
    }
}

impl ProviderPerf {
    /// 取（没有就新建）某一家服务商的累计槽位
    fn entry(list: &mut Vec<ProviderPerf>, provider: Provider) -> &mut ProviderPerf {
        if let Some(i) = list.iter().position(|x| x.provider == provider) {
            &mut list[i]
        } else {
            list.push(ProviderPerf {
                provider,
                ..ProviderPerf::default()
            });
            list.last_mut().expect("刚 push 过，一定在")
        }
    }

    /// 记一次成功（响应时间只在成功时累计：失败/取消不计入平均）
    fn add_success(&mut self, first_ms: Option<u64>, final_ms: Option<u64>) {
        self.successes = self.successes.saturating_add(1);
        if let Some(ms) = first_ms {
            self.first_response_ms_sum = self.first_response_ms_sum.saturating_add(ms);
            self.first_response_count = self.first_response_count.saturating_add(1);
        }
        if let Some(ms) = final_ms {
            self.final_response_ms_sum = self.final_response_ms_sum.saturating_add(ms);
            self.final_response_count = self.final_response_count.saturating_add(1);
        }
    }

    fn add_failure(&mut self) {
        self.failures = self.failures.saturating_add(1);
    }

    /// 把另一份累计并进来（时间窗口汇总用）
    fn merge(&mut self, o: &ProviderPerf) {
        self.successes = self.successes.saturating_add(o.successes);
        self.failures = self.failures.saturating_add(o.failures);
        self.first_response_ms_sum = self
            .first_response_ms_sum
            .saturating_add(o.first_response_ms_sum);
        self.first_response_count = self
            .first_response_count
            .saturating_add(o.first_response_count);
        self.final_response_ms_sum = self
            .final_response_ms_sum
            .saturating_add(o.final_response_ms_sum);
        self.final_response_count = self
            .final_response_count
            .saturating_add(o.final_response_count);
    }

    fn to_stats(&self) -> PerfStats {
        PerfStats {
            successes: self.successes,
            failures: self.failures,
            first_response_avg_ms: avg(self.first_response_ms_sum, self.first_response_count),
            final_response_avg_ms: avg(self.final_response_ms_sum, self.final_response_count),
        }
    }
}

/// 把一家服务商的累计并进列表（没有就整份复制进去）
fn merge_provider(list: &mut Vec<ProviderPerf>, p: &ProviderPerf) {
    match list.iter_mut().find(|x| x.provider == p.provider) {
        Some(existing) => existing.merge(p),
        None => list.push(p.clone()),
    }
}

/// 取指定服务商的识别性能：`None` = 用传进来的 `all`（全部服务商合计）
fn pick_stats(providers: &[ProviderPerf], provider: Option<Provider>, all: PerfStats) -> PerfStats {
    match provider {
        None => all,
        Some(p) => providers
            .iter()
            .find(|x| x.provider == p)
            .map(|x| x.to_stats())
            .unwrap_or_default(),
    }
}

/// 丢弃太旧的时间片（历史总计里已经记过，不影响「全部」）
fn prune_buckets(d: &mut Disk, now_secs: u64) {
    let now_bucket = now_secs / SECS_PER_BUCKET;
    d.buckets
        .retain(|slot, _| slot.saturating_add(BUCKET_RETAIN) >= now_bucket);
}

/// 一个时间窗口内的统计结果（界面「日/周/月」用；「全部」直接来自历史总计）
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WindowStats {
    /// 窗口内各模型的音频时长（单价从全局已保存单价里补齐）
    pub models: Vec<ModelStats>,
    /// 窗口内各服务商的识别性能
    pub providers: Vec<ProviderPerf>,
    pub successes: u64,
    pub failures: u64,
    pub first_response_avg_ms: Option<f64>,
    pub final_response_avg_ms: Option<f64>,
}

impl WindowStats {
    /// 取指定服务商的识别性能；`None` = 全部服务商合计
    pub fn stats_for(&self, provider: Option<Provider>) -> PerfStats {
        pick_stats(
            &self.providers,
            provider,
            PerfStats {
                successes: self.successes,
                failures: self.failures,
                first_response_avg_ms: self.first_response_avg_ms,
                final_response_avg_ms: self.final_response_avg_ms,
            },
        )
    }
}

/// 落盘的完整结构（老文件缺字段也能读，版本号预留升级空间）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Disk {
    version: u32,
    models: Vec<ModelStats>,
    /// 有效识别任务里成功的次数（测试识别也计入；按 Esc 取消不计）
    successes: u64,
    /// 有效识别任务里失败的次数（空结果、连接失败、服务商报错、麦克风异常等）
    failures: u64,
    first_response_ms_sum: u64,
    first_response_count: u64,
    final_response_ms_sum: u64,
    final_response_count: u64,
    /// 按服务商分别累计的识别性能（从 v1.9.1 起记录；旧版本没有该字段）
    providers: Vec<ProviderPerf>,
    /// 按 10 分钟时间片分桶的明细（键 = Unix 秒 ÷ 600），只保留最近 31 天，供「日/周/月」查询
    buckets: BTreeMap<u64, Bucket>,
    last_failure: Option<LastFailure>,
}

impl Default for Disk {
    fn default() -> Self {
        Self {
            version: PERF_FILE_VERSION,
            models: Vec::new(),
            successes: 0,
            failures: 0,
            first_response_ms_sum: 0,
            first_response_count: 0,
            final_response_ms_sum: 0,
            final_response_count: 0,
            providers: Vec::new(),
            buckets: BTreeMap::new(),
            last_failure: None,
        }
    }
}

/// 一次识别会话的结局（决定怎么写性能统计）。
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// 成功识别出文字
    Success,
    /// 真正失败（原因与解释都已脱敏、翻译成大白话）
    Failure { reason: String, explanation: String },
    /// 用户按 Esc 取消：只累计已提交的音频时长，不算成功/失败，也不更新失败记录
    Cancelled,
}

/// 给界面读的性能统计快照（与落盘结构解耦，排序稳定）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PerfSnapshot {
    pub models: Vec<ModelStats>,
    pub successes: u64,
    pub failures: u64,
    pub first_response_avg_ms: Option<f64>,
    pub final_response_avg_ms: Option<f64>,
    pub last_failure: Option<LastFailure>,
    /// 三家服务商各自的累计（按 `Provider::ALL` 顺序；旧版本留下的数据不在其中）
    pub providers: Vec<ProviderPerf>,
}

impl PerfSnapshot {
    /// 取指定服务商的识别性能；`None` = 全部服务商（含旧版本累计的合计数据）。
    /// 旧数据没有服务商归属，因此按服务商筛选时只显示本版起分别累计的数据。
    /// 界面上现在统一用 `WindowStats::stats_for`（支持时间范围），这里仅供测试核对快照。
    #[cfg(test)]
    pub fn stats_for(&self, provider: Option<Provider>) -> PerfStats {
        pick_stats(
            &self.providers,
            provider,
            PerfStats {
                successes: self.successes,
                failures: self.failures,
                first_response_avg_ms: self.first_response_avg_ms,
                final_response_avg_ms: self.final_response_avg_ms,
            },
        )
    }
}

/// 过滤后的模型汇总（按当前服务商筛选范围统计）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct UsageSummary {
    pub total_audio_ms: u64,
    pub priced_models: usize,
    pub unpriced_models: usize,
    /// 只累加已设置单价模型的预估费用（未设置的不当作 0 元）
    pub estimated_cost: f64,
    /// 累计识别条数（成功 + 失败，取消不计）
    pub total_messages: u64,
    /// 累计识别字数（只算成功识别的字数）
    pub total_chars: u64,
}

impl UsageSummary {
    pub fn has_models(&self) -> bool {
        self.priced_models + self.unpriced_models > 0
    }

    /// 有一部分模型没设单价：费用只是「部分预估」
    pub fn partial(&self) -> bool {
        self.unpriced_models > 0 && self.priced_models > 0
    }

    /// 有模型但一个单价都没设：完全不估算费用
    pub fn no_price_at_all(&self) -> bool {
        self.unpriced_models > 0 && self.priced_models == 0
    }
}

/// 按服务商筛选模型列表（`None` = 全部服务商），并按服务商顺序、模型名排序。
pub fn filter_models(models: &[ModelStats], provider: Option<Provider>) -> Vec<ModelStats> {
    let mut out: Vec<ModelStats> = models
        .iter()
        .filter(|m| provider.is_none_or(|p| m.provider == p))
        .cloned()
        .collect();
    out.sort_by(|a, b| {
        a.provider
            .cmp(&b.provider)
            .then_with(|| a.model.cmp(&b.model))
    });
    out
}

/// 汇总列表里的累计时长与费用（只统计已设置单价的模型费用）。
pub fn summarize(models: &[ModelStats]) -> UsageSummary {
    let mut sum = UsageSummary::default();
    for m in models {
        sum.total_audio_ms = sum.total_audio_ms.saturating_add(m.audio_ms);
        sum.total_messages = sum.total_messages.saturating_add(m.messages);
        sum.total_chars = sum.total_chars.saturating_add(m.chars);
        // 只有真正用过（有音频时长）或填了单价的模型才参与费用口径：
        // 0 秒且没设单价的模型（比如刚连上就失败、凭据未填）不能把「费用」拖成部分预估。
        if m.audio_ms == 0 && m.price_per_hour.is_none() {
            continue;
        }
        match m.price_per_hour {
            Some(price) if price.is_finite() && price >= 0.0 => {
                sum.priced_models += 1;
                sum.estimated_cost += estimate_cost(m.audio_ms, price);
            }
            _ => sum.unpriced_models += 1,
        }
    }
    sum
}

/// 费用公式：累计音频时长（秒）÷ 3600 × 每小时单价。
/// 用 f64 计算（15~16 位有效数字），毫秒先除以 3_600_000 等价于秒除以 3600。
pub fn estimate_cost(audio_ms: u64, price_per_hour: f64) -> f64 {
    if !price_per_hour.is_finite() || price_per_hour <= 0.0 {
        return 0.0;
    }
    audio_ms as f64 / 3_600_000.0 * price_per_hour
}

/// 界面金额：固定保留三位小数（花销很小的时候也能看出差别）、人民币符号。
pub fn format_cost(cost: f64) -> String {
    format!("¥{cost:.3}")
}

/// 累计使用时长的人话格式（与需求示例一致：`12 小时 30 分` / `5 分 20 秒` / `45 秒`）。
pub fn format_audio_duration(ms: u64) -> String {
    if ms == 0 {
        return "0 秒".to_string();
    }
    let total_secs = ms / 1000;
    if total_secs == 0 {
        return "不足 1 秒".to_string();
    }
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours} 小时 {mins} 分")
    } else if mins > 0 {
        format!("{mins} 分 {secs} 秒")
    } else {
        format!("{secs} 秒")
    }
}

/// 悬停提示里的精确时长：`共 45.25 秒（45250 毫秒）`
pub fn format_audio_duration_exact(ms: u64) -> String {
    format!("{:.2} 秒（{ms} 毫秒）", ms as f64 / 1000.0)
}

/// 单价输入框的解析结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PriceInput {
    /// 空串 = 未设置单价（不等于免费）
    Unset,
    /// 不是合法数字（负数、字母、无穷大等）
    Invalid,
    /// 合法单价（允许 0 元和小数）
    Valid(f64),
}

pub fn parse_price(text: &str) -> PriceInput {
    let t = text.trim();
    if t.is_empty() {
        return PriceInput::Unset;
    }
    match t.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => PriceInput::Valid(v),
        _ => PriceInput::Invalid,
    }
}

/// 把已保存的单价显示进输入框：整数不带 `.0`，小数按最短形式（2.5 显示成 "2.5"）。
pub fn format_price_value(price: f64) -> String {
    format!("{price}")
}

/// 本地运行期统计：会话线程记账、界面线程改单价/读取，每次改动立刻原子写盘。
pub struct Perf {
    data: Mutex<Disk>,
    /// 串行化「改内存 + 写盘」：保证磁盘顺序与内存一致；
    /// UI 线程的 `snapshot()` 只碰 `data` 锁，不会被写盘拖住。
    write_lock: Mutex<()>,
    /// 落盘路径；`None` = 只在内存里（单测用，不碰主人真实的统计文件）
    path: Option<PathBuf>,
    /// 内存里有没有尚未成功落盘的改动（后台写盘用）
    dirty: AtomicBool,
}

impl Perf {
    fn from_disk(data: Disk, path: Option<PathBuf>) -> Self {
        Self {
            data: Mutex::new(data),
            write_lock: Mutex::new(()),
            path,
            dirty: AtomicBool::new(false),
        }
    }

    /// 只存在内存里的性能统计（单测用）
    #[cfg(test)]
    pub fn memory() -> Self {
        Self::from_disk(Disk::default(), None)
    }

    /// 从默认位置加载：`{配置目录}/BBVoxi/perf.json`。
    /// 不存在 / 读不出来 / 内容坏了都从空开始，绝不拖累程序启动。
    pub fn load_default() -> Self {
        match crate::storage::data_dir() {
            Some(dir) => Self::load_from(dir.join("perf.json")),
            None => Self::from_disk(Disk::default(), None),
        }
    }

    /// 从指定文件加载（单独抽出来便于单测）
    pub fn load_from(path: PathBuf) -> Self {
        let backup_or_disable = |why: String| -> Option<PathBuf> {
            match crate::storage::backup_bad_file(&path) {
                Ok(backup) => {
                    crate::log::log(format!(
                        "性能统计无法使用（{why}）：原文件已另存为 {}，本次从空开始统计",
                        backup.display()
                    ));
                    Some(path.clone())
                }
                Err(e) => {
                    crate::log::log(format!(
                        "性能统计无法使用（{why}），且另存备份失败（{e}）：本次不写盘，避免覆盖原文件"
                    ));
                    None
                }
            }
        };
        let (mut data, persist_path) = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Disk>(&text) {
                Ok(d) => (d, Some(path.clone())),
                Err(e) => (Disk::default(), backup_or_disable(format!("格式不对：{e}"))),
            },
            // 第一次用还没有这个文件：正常，静默从空开始
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                (Disk::default(), Some(path.clone()))
            }
            Err(e) => (Disk::default(), backup_or_disable(format!("读取失败：{e}"))),
        };
        data.version = PERF_FILE_VERSION;
        normalize(&mut data);
        // 太旧的小时桶丢掉（历史总计里已经记过，不影响「全部」口径）
        prune_buckets(&mut data, now_unix_secs());
        Self::from_disk(data, persist_path)
    }

    /// 当前统计快照（模型按服务商顺序 + 模型名排序，界面稳定不跳）
    pub fn snapshot(&self) -> PerfSnapshot {
        let guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
        let mut models = guard.models.clone();
        models.sort_by(|a, b| {
            a.provider
                .cmp(&b.provider)
                .then_with(|| a.model.cmp(&b.model))
        });
        let mut providers = guard.providers.clone();
        providers.sort_by_key(|x| x.provider);
        PerfSnapshot {
            models,
            successes: guard.successes,
            failures: guard.failures,
            first_response_avg_ms: avg(guard.first_response_ms_sum, guard.first_response_count),
            final_response_avg_ms: avg(guard.final_response_ms_sum, guard.final_response_count),
            last_failure: guard.last_failure.clone(),
            providers,
        }
    }

    /// 记一次识别会话的结局：累计模型音频时长、成功/失败次数、响应时间与最近失败原因，
    /// 然后原子写盘。不传字数的旧调用（测试/兼容）按 0 字处理。
    #[cfg(test)]
    pub fn record_session(
        &self,
        provider: Provider,
        model: &str,
        audio_ms: u64,
        outcome: Outcome,
        first_response_ms: Option<u64>,
        final_response_ms: Option<u64>,
    ) {
        self.record_session_with_chars(
            provider,
            model,
            audio_ms,
            outcome,
            first_response_ms,
            final_response_ms,
            0,
        );
    }

    /// 同 `record_session`，额外记录本次成功识别出的字数（失败/取消传 0）。
    /// 识别条数按「成功 + 失败」累计（取消不算），字数只在成功时累加。
    #[allow(dead_code)]
    #[allow(clippy::too_many_arguments)]
    pub fn record_session_with_chars(
        &self,
        provider: Provider,
        model: &str,
        audio_ms: u64,
        outcome: Outcome,
        first_response_ms: Option<u64>,
        final_response_ms: Option<u64>,
        chars: u64,
    ) {
        self.record_session_at(
            provider,
            model,
            audio_ms,
            outcome,
            first_response_ms,
            final_response_ms,
            chars,
            now_unix_secs(),
        );
    }

    /// 只更新内存并标记待写盘，不在这里做磁盘 I/O；后台线程会调用 [`Self::flush_dirty`]。
    #[allow(clippy::too_many_arguments)]
    pub fn record_session_queued(
        &self,
        provider: Provider,
        model: &str,
        audio_ms: u64,
        outcome: Outcome,
        first_response_ms: Option<u64>,
        final_response_ms: Option<u64>,
        chars: u64,
    ) {
        self.apply_session_record(
            provider,
            model,
            audio_ms,
            outcome,
            first_response_ms,
            final_response_ms,
            chars,
            now_unix_secs(),
            false,
        );
    }

    /// `record_session` 的实现（`now_secs` 可注入，单测用来构造历史数据）。
    #[allow(dead_code)]
    #[allow(clippy::too_many_arguments)]
    fn record_session_at(
        &self,
        provider: Provider,
        model: &str,
        audio_ms: u64,
        outcome: Outcome,
        first_response_ms: Option<u64>,
        final_response_ms: Option<u64>,
        chars: u64,
        now_secs: u64,
    ) {
        self.apply_session_record(
            provider,
            model,
            audio_ms,
            outcome,
            first_response_ms,
            final_response_ms,
            chars,
            now_secs,
            true,
        );
    }

    /// 记账实现：`persist_now=false` 时只更新内存并标记待写盘。
    #[allow(clippy::too_many_arguments)]
    fn apply_session_record(
        &self,
        provider: Provider,
        model: &str,
        audio_ms: u64,
        outcome: Outcome,
        first_response_ms: Option<u64>,
        final_response_ms: Option<u64>,
        chars: u64,
        now_secs: u64,
        persist_now: bool,
    ) {
        let model = model.trim();
        let model = if model.is_empty() {
            "(未知模型)"
        } else {
            model
        };
        let counted = !matches!(outcome, Outcome::Cancelled);
        let counted_u64 = u64::from(counted);
        let added_chars = if matches!(outcome, Outcome::Success) {
            chars
        } else {
            0
        };
        // 整段「改内存 + 写盘」串行：避免两个写者乱序落盘
        let _write = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let disk = {
            let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());

            // 1) 历史总计（「全部」口径直接读它，所以清理旧分桶不会影响「全部」）
            //    条数按模型累计（成功/失败都算，取消不算）；字数只在成功时累加。
            //    0 毫秒音频的失败也要记条数，所以这里不再只看 audio_ms。
            if audio_ms > 0 || counted {
                if let Some(entry) = guard
                    .models
                    .iter_mut()
                    .find(|m| m.provider == provider && m.model == model)
                {
                    entry.audio_ms = entry.audio_ms.saturating_add(audio_ms);
                    entry.messages = entry.messages.saturating_add(counted_u64);
                    entry.chars = entry.chars.saturating_add(added_chars);
                } else {
                    guard.models.push(ModelStats {
                        provider,
                        model: model.to_string(),
                        audio_ms,
                        price_per_hour: None,
                        messages: counted_u64,
                        chars: added_chars,
                    });
                }
            }
            match &outcome {
                Outcome::Success => {
                    guard.successes = guard.successes.saturating_add(1);
                    // 合计口径的响应时间累计（「全部服务商」的「全部」时间范围读这里）
                    if let Some(ms) = first_response_ms {
                        guard.first_response_ms_sum =
                            guard.first_response_ms_sum.saturating_add(ms);
                        guard.first_response_count = guard.first_response_count.saturating_add(1);
                    }
                    if let Some(ms) = final_response_ms {
                        guard.final_response_ms_sum =
                            guard.final_response_ms_sum.saturating_add(ms);
                        guard.final_response_count = guard.final_response_count.saturating_add(1);
                    }
                    ProviderPerf::entry(&mut guard.providers, provider)
                        .add_success(first_response_ms, final_response_ms);
                }
                Outcome::Failure {
                    reason,
                    explanation,
                } => {
                    guard.failures = guard.failures.saturating_add(1);
                    ProviderPerf::entry(&mut guard.providers, provider).add_failure();
                    guard.last_failure = Some(LastFailure {
                        at: crate::history::now_local_timestamp(),
                        provider,
                        model: model.to_string(),
                        reason: reason.clone(),
                        explanation: explanation.clone(),
                    });
                }
                Outcome::Cancelled => {}
            }

            // 2) 当前时间片的明细桶（「日/周/月」口径读它）。
            //    没有时长、又是取消的任务什么都不记，别在文件里留下空桶。
            if audio_ms > 0 || counted {
                let slot = now_secs / SECS_PER_BUCKET;
                let bucket = guard.buckets.entry(slot).or_default();
                if let Some(mu) = bucket
                    .models
                    .iter_mut()
                    .find(|x| x.provider == provider && x.model == model)
                {
                    mu.audio_ms = mu.audio_ms.saturating_add(audio_ms);
                    mu.messages = mu.messages.saturating_add(counted_u64);
                    mu.chars = mu.chars.saturating_add(added_chars);
                } else {
                    bucket.models.push(ModelUse {
                        provider,
                        model: model.to_string(),
                        audio_ms,
                        messages: counted_u64,
                        chars: added_chars,
                    });
                }
                match &outcome {
                    Outcome::Success => ProviderPerf::entry(&mut bucket.providers, provider)
                        .add_success(first_response_ms, final_response_ms),
                    Outcome::Failure { .. } => {
                        ProviderPerf::entry(&mut bucket.providers, provider).add_failure()
                    }
                    Outcome::Cancelled => {}
                }
            }

            // 3) 顺手清理太旧的桶，文件不会无限变大
            prune_buckets(&mut guard, now_secs);

            guard.clone()
        };
        if persist_now {
            if let Err(e) = self.persist(&disk) {
                // 写盘失败不能中断识别流程：内存里的统计照常更新，留待后台/下次重试
                crate::log::log(format!("保存性能统计失败（不影响识别）：{e}"));
                self.dirty.store(true, Ordering::Release);
            } else {
                self.dirty.store(false, Ordering::Release);
            }
        } else {
            self.dirty.store(true, Ordering::Release);
        }
    }

    /// 把内存里尚未落盘的改动补写到磁盘（后台写线程与退出前收尾共用）。
    pub fn flush_dirty(&self) -> Result<(), String> {
        let _write = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        if !self.dirty.load(Ordering::Acquire) {
            return Ok(());
        }
        let disk = self
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let result = self.persist(&disk);
        if result.is_ok() {
            self.dirty.store(false, Ordering::Release);
        }
        result
    }

    /// 某个时间范围内的统计（界面上「日 / 周 / 月 / 全部」）。
    ///
    /// - 「全部」直接读历史总计（不依赖分桶，所以清理旧桶不会让它变少）；
    /// - 其余范围按小时桶求和：桶的覆盖时间与 [now-win, now] 有交集就计入。
    pub fn window(&self, range: TimeRange) -> WindowStats {
        let guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
        let price_of = |pr: Provider, md: &str| -> Option<f64> {
            guard
                .models
                .iter()
                .find(|m| m.provider == pr && m.model == md)
                .and_then(|m| m.price_per_hour)
        };

        let Some(win_secs) = range.window_secs() else {
            // 全部：历史总计
            let mut models = guard.models.clone();
            models.sort_by(|a, b| {
                a.provider
                    .cmp(&b.provider)
                    .then_with(|| a.model.cmp(&b.model))
            });
            let mut providers = guard.providers.clone();
            providers.sort_by_key(|x| x.provider);
            return WindowStats {
                models,
                providers,
                successes: guard.successes,
                failures: guard.failures,
                first_response_avg_ms: avg(guard.first_response_ms_sum, guard.first_response_count),
                final_response_avg_ms: avg(guard.final_response_ms_sum, guard.final_response_count),
            };
        };

        let cutoff = now_unix_secs().saturating_sub(win_secs);
        // key = (服务商, 模型) → (音频毫秒, 识别条数, 识别字数)
        let mut model_acc: BTreeMap<(Provider, String), (u64, u64, u64)> = BTreeMap::new();
        let mut providers: Vec<ProviderPerf> = Vec::new();
        let (mut successes, mut failures) = (0u64, 0u64);
        let (mut first_sum, mut first_cnt) = (0u64, 0u64);
        let (mut final_sum, mut final_cnt) = (0u64, 0u64);
        for (slot, bucket) in &guard.buckets {
            // 桶覆盖 [slot*600, slot*600+600)，与窗口起点无交集就跳过
            if slot
                .saturating_mul(SECS_PER_BUCKET)
                .saturating_add(SECS_PER_BUCKET)
                <= cutoff
            {
                continue;
            }
            for mu in &bucket.models {
                let acc = model_acc
                    .entry((mu.provider, mu.model.clone()))
                    .or_default();
                acc.0 = acc.0.saturating_add(mu.audio_ms);
                acc.1 = acc.1.saturating_add(mu.messages);
                acc.2 = acc.2.saturating_add(mu.chars);
            }
            for pp in &bucket.providers {
                successes = successes.saturating_add(pp.successes);
                failures = failures.saturating_add(pp.failures);
                first_sum = first_sum.saturating_add(pp.first_response_ms_sum);
                first_cnt = first_cnt.saturating_add(pp.first_response_count);
                final_sum = final_sum.saturating_add(pp.final_response_ms_sum);
                final_cnt = final_cnt.saturating_add(pp.final_response_count);
                merge_provider(&mut providers, pp);
            }
        }

        let mut models: Vec<ModelStats> = model_acc
            .into_iter()
            .map(
                |((provider, model), (audio_ms, messages, chars))| ModelStats {
                    price_per_hour: price_of(provider, &model),
                    provider,
                    model,
                    audio_ms,
                    messages,
                    chars,
                },
            )
            .collect();
        models.sort_by(|a, b| {
            a.provider
                .cmp(&b.provider)
                .then_with(|| a.model.cmp(&b.model))
        });
        providers.sort_by_key(|x| x.provider);
        WindowStats {
            models,
            providers,
            successes,
            failures,
            first_response_avg_ms: avg(first_sum, first_cnt),
            final_response_avg_ms: avg(final_sum, final_cnt),
        }
    }

    /// 保存某个模型的每小时单价（`None` = 清除单价）。写盘失败时回滚内存并返回错误，
    /// 不能界面显示已改、磁盘里还是旧价。
    pub fn set_price(
        &self,
        provider: Provider,
        model: &str,
        price: Option<f64>,
    ) -> Result<(), String> {
        if let Some(p) = price {
            if !p.is_finite() || p < 0.0 {
                return Err("单价必须是不小于 0 的数字".to_string());
            }
        }
        let model = model.trim();
        if model.is_empty() {
            return Err("模型名不能为空".to_string());
        }
        let _write = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let was_dirty = self.dirty.load(Ordering::Acquire);
        let (before, after) = {
            let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
            let before = guard.clone();
            if let Some(entry) = guard
                .models
                .iter_mut()
                .find(|m| m.provider == provider && m.model == model)
            {
                entry.price_per_hour = price;
            } else {
                guard.models.push(ModelStats {
                    provider,
                    model: model.to_string(),
                    audio_ms: 0,
                    price_per_hour: price,
                    messages: 0,
                    chars: 0,
                });
            }
            let after = guard.clone();
            (before, after)
        };
        if let Err(e) = self.persist(&after) {
            let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
            *guard = before;
            self.dirty.store(was_dirty, Ordering::Release);
            return Err(e);
        }
        self.dirty.store(false, Ordering::Release);
        Ok(())
    }

    /// 清空「服务商使用时长与费用估算」卡片的数据：
    /// 各模型的音频时长、已填单价、累计识别条数/字数（含按时间分桶的明细）。
    /// 不影响「语音识别性能」数据。写盘失败时回滚内存，不能界面清空、磁盘还留着。
    pub fn clear_usage(&self) -> Result<(), String> {
        let _write = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let was_dirty = self.dirty.load(Ordering::Acquire);
        let (before, after) = {
            let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
            let before = guard.clone();
            guard.models.clear();
            for bucket in guard.buckets.values_mut() {
                bucket.models.clear();
            }
            guard
                .buckets
                .retain(|_, b| !b.models.is_empty() || !b.providers.is_empty());
            let after = guard.clone();
            (before, after)
        };
        if let Err(e) = self.persist(&after) {
            let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
            *guard = before;
            self.dirty.store(was_dirty, Ordering::Release);
            return Err(e);
        }
        self.dirty.store(false, Ordering::Release);
        Ok(())
    }

    /// 清空「语音识别性能」卡片的数据：
    /// 合计与分服务商的成功/失败次数、响应时间累计、最近一次识别失败记录（含时间分桶明细）。
    /// 不影响使用时长、单价、累计识别条数/字数。写盘失败时回滚内存。
    pub fn clear_performance(&self) -> Result<(), String> {
        let _write = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let was_dirty = self.dirty.load(Ordering::Acquire);
        let (before, after) = {
            let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
            let before = guard.clone();
            guard.successes = 0;
            guard.failures = 0;
            guard.first_response_ms_sum = 0;
            guard.first_response_count = 0;
            guard.final_response_ms_sum = 0;
            guard.final_response_count = 0;
            guard.providers.clear();
            guard.last_failure = None;
            for bucket in guard.buckets.values_mut() {
                bucket.providers.clear();
            }
            guard
                .buckets
                .retain(|_, b| !b.models.is_empty() || !b.providers.is_empty());
            let after = guard.clone();
            (before, after)
        };
        if let Err(e) = self.persist(&after) {
            let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
            *guard = before;
            self.dirty.store(was_dirty, Ordering::Release);
            return Err(e);
        }
        self.dirty.store(false, Ordering::Release);
        Ok(())
    }

    /// 导出性能统计的落盘结构副本（云端备份用；不修改内存与磁盘）。
    pub fn export_backup_json(&self) -> Result<serde_json::Value, String> {
        let guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::to_value(&*guard).map_err(|e| format!("序列化性能统计失败：{e}"))
    }

    /// 用备份里的性能统计整份替换当前数据并立刻写盘（云端恢复备份用）。
    /// 写盘失败时回滚内存，避免界面显示已恢复而磁盘还是旧数据。
    pub fn replace_from_backup_json(&self, value: serde_json::Value) -> Result<(), String> {
        let next = parse_backup_disk(value)?;
        let _write = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let was_dirty = self.dirty.load(Ordering::Acquire);
        let (before, after) = {
            let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
            let before = std::mem::replace(&mut *guard, next);
            (before, guard.clone())
        };
        if let Err(e) = self.persist(&after) {
            let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
            *guard = before;
            self.dirty.store(was_dirty, Ordering::Release);
            crate::log::log(format!("恢复性能统计写盘失败，已保留内存中的原数据：{e}"));
            return Err(e);
        }
        self.dirty.store(false, Ordering::Release);
        Ok(())
    }

    fn persist(&self, disk: &Disk) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let json =
            serde_json::to_string_pretty(disk).map_err(|e| format!("序列化性能统计失败：{e}"))?;
        crate::storage::atomic_write(path, json.as_bytes()).map_err(|e| format!("{e}"))
    }
}

fn avg(sum: u64, count: u64) -> Option<f64> {
    (count > 0).then(|| sum as f64 / count as f64)
}

/// 读入时的整理：合并重复的（服务商, 模型）记录、去掉非法单价（负数/NaN/无穷大），
/// 并合并重复的服务商性能记录（旧文件里正常不会重复，防手改）。
fn normalize(d: &mut Disk) {
    let mut merged: Vec<ModelStats> = Vec::new();
    for mut m in d.models.drain(..) {
        if let Some(p) = m.price_per_hour {
            if !p.is_finite() || p < 0.0 {
                m.price_per_hour = None;
            }
        }
        if let Some(existing) = merged
            .iter_mut()
            .find(|e| e.provider == m.provider && e.model == m.model)
        {
            existing.audio_ms = existing.audio_ms.saturating_add(m.audio_ms);
            existing.messages = existing.messages.saturating_add(m.messages);
            existing.chars = existing.chars.saturating_add(m.chars);
            if existing.price_per_hour.is_none() {
                existing.price_per_hour = m.price_per_hour;
            }
        } else {
            merged.push(m);
        }
    }
    d.models = merged;

    let mut providers: Vec<ProviderPerf> = Vec::new();
    for p in d.providers.drain(..) {
        if let Some(existing) = providers.iter_mut().find(|e| e.provider == p.provider) {
            existing.successes = existing.successes.saturating_add(p.successes);
            existing.failures = existing.failures.saturating_add(p.failures);
            existing.first_response_ms_sum = existing
                .first_response_ms_sum
                .saturating_add(p.first_response_ms_sum);
            existing.first_response_count = existing
                .first_response_count
                .saturating_add(p.first_response_count);
            existing.final_response_ms_sum = existing
                .final_response_ms_sum
                .saturating_add(p.final_response_ms_sum);
            existing.final_response_count = existing
                .final_response_count
                .saturating_add(p.final_response_count);
        } else {
            providers.push(p);
        }
    }
    providers.sort_by_key(|x| x.provider);
    d.providers = providers;

    // 小时桶：同键（服务商+模型 / 服务商）合并，防止手改文件后出现重复条目
    for bucket in d.buckets.values_mut() {
        let mut models: Vec<ModelUse> = Vec::new();
        for mu in bucket.models.drain(..) {
            match models
                .iter_mut()
                .find(|e| e.provider == mu.provider && e.model == mu.model)
            {
                Some(e) => {
                    e.audio_ms = e.audio_ms.saturating_add(mu.audio_ms);
                    e.messages = e.messages.saturating_add(mu.messages);
                    e.chars = e.chars.saturating_add(mu.chars);
                }
                None => models.push(mu),
            }
        }
        bucket.models = models;
        let mut merged_providers: Vec<ProviderPerf> = Vec::new();
        for p in bucket.providers.drain(..) {
            merge_provider(&mut merged_providers, &p);
        }
        merged_providers.sort_by_key(|x| x.provider);
        bucket.providers = merged_providers;
    }
}

/// 把备份里的 `perf` JSON 解析成整理后的落盘结构（版本检查、合并重复、清理非法单价、
/// 丢弃过旧时间片）。只做纯数据校验，不改内存与磁盘。
fn parse_backup_disk(value: serde_json::Value) -> Result<Disk, String> {
    if value.is_null() {
        return Err("备份里没有性能统计数据".into());
    }
    let version = value
        .get("version")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| "性能统计数据缺少有效的版本号".to_string())?;
    if version == 0 {
        return Err("性能统计数据版本无效（0）".into());
    }
    if version > PERF_FILE_VERSION as u64 {
        return Err(format!(
            "性能统计版本较新（v{version}），当前软件最高支持 v{PERF_FILE_VERSION}，请先升级软件"
        ));
    }
    let mut disk: Disk =
        serde_json::from_value(value).map_err(|e| format!("性能统计数据格式不对：{e}"))?;
    disk.version = PERF_FILE_VERSION;
    normalize(&mut disk);
    prune_buckets(&mut disk, now_unix_secs());
    Ok(disk)
}

/// 校验备份里的性能统计 JSON（不修改当前数据；云端恢复确认前先调用）
pub fn validate_backup_json(value: &serde_json::Value) -> Result<(), String> {
    parse_backup_disk(value.clone()).map(|_| ())
}

/// 把底层错误文本整理成可以落盘/展示的脱敏短句：
/// - 去掉换行等控制字符；
/// - 抹掉本次会话用到的密钥原文；
/// - 抹掉 URL 查询串里的签名/token 等敏感参数；
/// - 限制长度，防止异常超长文本。
pub fn sanitize_reason(raw: &str, secrets: &[String]) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    for secret in secrets {
        let t = secret.trim();
        if t.chars().count() >= 4 {
            s = s.replace(t, "***");
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut redact_next = false;
    for tok in s.split_whitespace() {
        if redact_next {
            out.push("***".to_string());
            redact_next = false;
            continue;
        }
        let low = tok.to_ascii_lowercase();
        if low == "bearer" {
            out.push(tok.to_string());
            redact_next = true;
            continue;
        }
        let has_sensitive_query = [
            "signature=",
            "token=",
            "api_key=",
            "apikey=",
            "secret_key=",
            "secret=",
            "password=",
            "authorization",
        ]
        .iter()
        .any(|k| low.contains(k));
        if has_sensitive_query {
            if let Some(q) = tok.find('?') {
                out.push(format!("{}?***", &tok[..q]));
            } else {
                out.push("***".to_string());
            }
        } else {
            out.push(tok.to_string());
        }
    }
    truncate_chars(&out.join(" "), MAX_REASON_CHARS)
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

/// 把底层错误翻译成主人能看懂的两行字：`(简短原因, 通俗说明与下一步建议)`。
/// 两者都已脱敏，绝不包含 API Key / Secret / 完整请求凭据。
pub fn describe_failure(raw: &str, secrets: &[String]) -> (String, String) {
    let s = sanitize_reason(raw, secrets);
    let low = s.to_ascii_lowercase();
    let has = |keys: &[&str]| keys.iter().any(|k| low.contains(k));

    if has(&["请先在设置中填写", "凭据"]) && s.contains("填写") {
        return (
            "凭据未填写".to_string(),
            "还没有填好当前服务商的凭据：请到「语音服务」页填写并保存后再试。".to_string(),
        );
    }
    if has(&["没有识别到内容"]) {
        return (
            "没有识别到内容".to_string(),
            "没有识别到有效语音：请靠近麦克风、确认麦克风没被静音后再说一次。".to_string(),
        );
    }
    if s.contains("麦克风异常") {
        return (
            "麦克风采集异常".to_string(),
            format!(
                "录音过程中麦克风突然出错（{s}）：请检查麦克风是否被拔出、被其他程序占用，必要时重新插好后再试。"
            ),
        );
    }
    if s.contains("麦克风") || s.contains("音频线程") || s.contains("启动音频") {
        return (
            "麦克风启动失败".to_string(),
            format!(
                "没能打开麦克风开始录音（{s}）：请检查麦克风是否插好、是否被其他程序独占，必要时在「系统设置」里换一台。"
            ),
        );
    }
    if has(&["发送音频", "收尾音频", "发送结束指令", "音频没能"]) {
        return (
            "音频上传失败".to_string(),
            format!("音频没能完整发到语音服务（{s}）：可能是网络不稳定，末尾可能缺字，请重试。"),
        );
    }
    if has(&["超时", "timeout"]) {
        return (
            "连接超时".to_string(),
            format!("语音服务或网络在限定时间内没有响应（{s}）：请检查网络是否稳定后重试。"),
        );
    }
    if has(&[
        "连接 asr 服务失败",
        "连接失败",
        "无法连接",
        "握手",
        "websocket",
        "连接被",
        "中断",
        "提前关闭",
        "connection",
        "dns",
        "网络",
    ]) {
        return (
            "连接中断".to_string(),
            format!(
                "与语音服务的连接没有建立或中途断开（{s}）：可能是网络波动、代理问题或服务商繁忙，请稍后重试。"
            ),
        );
    }
    if has(&["appid", "voice_id", "secretid", "secretkey"]) {
        return (
            "凭据格式不正确".to_string(),
            format!("腾讯云凭据缺失或格式不对（{s}）：请检查 AppID 是否为纯数字并确认三项凭据齐全，重新保存「语音服务」页的配置。"),
        );
    }
    if has(&[
        "401",
        "403",
        "unauthorized",
        "forbidden",
        "鉴权",
        "认证",
        "权限",
        "签名",
        "api key",
        "apikey",
        "invalidapikey",
        "secret",
    ]) {
        return (
            "服务商鉴权失败".to_string(),
            format!(
                "语音服务拒绝了本次请求（{s}）：请检查「语音服务」页里的 API Key / 密钥是否填写正确、是否过期或额度不足。"
            ),
        );
    }
    if has(&[
        "服务端",
        "返回错误",
        "task-failed",
        "失败（code",
        "会话失败",
        "拒绝",
        "报错",
    ]) {
        return (
            "服务商返回错误".to_string(),
            format!(
                "语音服务端报告了错误（{s}）：可以稍后重试；如果反复出现，请查看界面底部的提示和日志。"
            ),
        );
    }
    if s.is_empty() {
        return (
            "识别失败".to_string(),
            "识别过程中出现未知错误，请重试一次；如果反复出现，请查看日志里的详细信息。"
                .to_string(),
        );
    }
    (
        "识别过程出错".to_string(),
        format!("识别过程中出现错误（{s}）：可以重试一次；如果反复出现，请查看日志里的详细信息。"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::{Arc, Barrier};

    fn test_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bbvoxi-perf-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn cleanup(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    fn approx(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} != {b}");
    }

    // —— 费用计算 ——

    #[test]
    fn cost_formula_matches_required_examples() {
        // 3600 秒 × ¥2/小时 = ¥2
        approx(estimate_cost(3_600_000, 2.0), 2.0);
        // 1800 秒 × ¥2/小时 = ¥1
        approx(estimate_cost(1_800_000, 2.0), 1.0);
        // 7200 秒 × ¥2/小时 = ¥4
        approx(estimate_cost(7_200_000, 2.0), 4.0);
        // 小数单价与零价格
        approx(estimate_cost(3_600_000, 2.5), 2.5);
        approx(estimate_cost(3_600_000, 0.0), 0.0);
        // 界面金额固定三位小数（花销很小时也能看出差别）
        assert_eq!(format_cost(estimate_cost(7_200_000, 2.5)), "¥5.000");
        assert_eq!(format_cost(estimate_cost(3_600_000, 0.0)), "¥0.000");
        assert_eq!(format_cost(12.375), "¥12.375");
        assert_eq!(format_cost(12.3456), "¥12.346");
    }

    #[test]
    fn duration_formatting_matches_examples() {
        assert_eq!(format_audio_duration(0), "0 秒");
        assert_eq!(format_audio_duration(400), "不足 1 秒");
        assert_eq!(format_audio_duration(45_000), "45 秒");
        assert_eq!(format_audio_duration(320_000), "5 分 20 秒");
        assert_eq!(
            format_audio_duration((12 * 3600 + 30 * 60) * 1000),
            "12 小时 30 分"
        );
        assert_eq!(
            format_audio_duration((5 * 3600 + 20 * 60) * 1000),
            "5 小时 20 分"
        );
    }

    #[test]
    fn price_input_parsing_handles_unset_invalid_zero_and_decimals() {
        assert_eq!(parse_price(""), PriceInput::Unset);
        assert_eq!(parse_price("   "), PriceInput::Unset);
        assert_eq!(parse_price("2.5"), PriceInput::Valid(2.5));
        assert_eq!(parse_price(" 0 "), PriceInput::Valid(0.0));
        assert_eq!(parse_price("3"), PriceInput::Valid(3.0));
        assert_eq!(parse_price("-1"), PriceInput::Invalid);
        assert_eq!(parse_price("abc"), PriceInput::Invalid);
        assert_eq!(parse_price("NaN"), PriceInput::Invalid);
        assert_eq!(parse_price("inf"), PriceInput::Invalid);
        assert_eq!(format_price_value(2.5), "2.5");
        assert_eq!(format_price_value(2.0), "2");
        assert_eq!(format_price_value(0.5), "0.5");
    }

    #[test]
    fn summary_does_not_treat_unpriced_models_as_free() {
        let models = vec![
            ModelStats {
                provider: Provider::Qwen,
                model: "a".into(),
                audio_ms: 3_600_000,
                price_per_hour: Some(2.0),
                messages: 3,
                chars: 40,
            },
            ModelStats {
                provider: Provider::Qwen,
                model: "b".into(),
                audio_ms: 7_200_000,
                price_per_hour: Some(0.0),
                messages: 5,
                chars: 60,
            },
            ModelStats {
                provider: Provider::Doubao,
                model: "c".into(),
                audio_ms: 1_800_000,
                price_per_hour: None,
                messages: 2,
                chars: 25,
            },
            // 0 毫秒音频且没设单价（例如刚连上就失败）：不参与费用口径，但条数要算进去
            ModelStats {
                provider: Provider::Doubao,
                model: "failed-only".into(),
                audio_ms: 0,
                price_per_hour: None,
                messages: 1,
                chars: 0,
            },
        ];
        let sum = summarize(&models);
        assert_eq!(sum.total_audio_ms, 3_600_000 + 7_200_000 + 1_800_000);
        assert_eq!(sum.total_messages, 11, "条数按全部模型累计（含 0 秒失败）");
        assert_eq!(sum.total_chars, 125);
        assert_eq!(sum.priced_models, 2, "设了 0 元也算已设置单价");
        assert_eq!(
            sum.unpriced_models, 1,
            "没设单价必须单独计数；0 秒且未设单价的模型不参与费用口径"
        );
        approx(sum.estimated_cost, 2.0);
        assert!(sum.partial(), "有未设单价的模型时必须标明是部分预估");
        assert!(sum.has_models());
        assert!(!sum.no_price_at_all());

        // 一个都没设单价：不给出「¥0.00」冒充免费
        let none = vec![ModelStats {
            provider: Provider::Tencent,
            model: "Hy-ASR".into(),
            audio_ms: 3_600_000,
            price_per_hour: None,
            messages: 1,
            chars: 10,
        }];
        let sum = summarize(&none);
        assert_eq!(sum.priced_models, 0);
        assert!(sum.no_price_at_all());
        approx(sum.estimated_cost, 0.0);
    }

    // —— 使用时长与独立统计 ——

    #[test]
    fn usage_accumulates_per_provider_and_model_without_crosstalk() {
        let perf = Perf::memory();
        perf.record_session(
            Provider::Qwen,
            "model-a",
            1_000,
            Outcome::Success,
            None,
            None,
        );
        perf.record_session(
            Provider::Qwen,
            "model-a",
            2_000,
            Outcome::Success,
            None,
            None,
        );
        perf.record_session(
            Provider::Qwen,
            "model-b",
            500,
            Outcome::Cancelled,
            None,
            None,
        );
        perf.record_session(
            Provider::Doubao,
            "model-a",
            4_000,
            Outcome::Success,
            None,
            None,
        );
        perf.record_session(
            Provider::Tencent,
            "Hy-ASR",
            800,
            Outcome::Success,
            None,
            None,
        );

        let snap = perf.snapshot();
        let get = |p: Provider, m: &str| {
            snap.models
                .iter()
                .find(|x| x.provider == p && x.model == m)
                .map(|x| x.audio_ms)
                .unwrap_or(0)
        };
        assert_eq!(get(Provider::Qwen, "model-a"), 3_000, "同一模型多次累计");
        assert_eq!(
            get(Provider::Qwen, "model-b"),
            500,
            "同服务商不同模型分开记"
        );
        assert_eq!(
            get(Provider::Doubao, "model-a"),
            4_000,
            "不同服务商同名模型分开记"
        );
        assert_eq!(get(Provider::Tencent, "Hy-ASR"), 800);
        assert_eq!(snap.models.len(), 4);
        assert_eq!(snap.successes, 4, "四次成功；取消不算成功");
        assert_eq!(snap.failures, 0, "取消不能算失败");
        assert!(snap.last_failure.is_none(), "取消不更新失败记录");
    }

    #[test]
    fn zero_audio_sessions_add_no_usage_time_but_count_message() {
        let perf = Perf::memory();
        perf.record_session(
            Provider::Qwen,
            "model-a",
            0,
            Outcome::Failure {
                reason: "凭据未填写".into(),
                explanation: "请填写凭据".into(),
            },
            None,
            None,
        );
        let snap = perf.snapshot();
        assert_eq!(snap.models.len(), 1);
        assert_eq!(snap.models[0].audio_ms, 0, "没提交音频不能凭空增加使用时长");
        assert_eq!(snap.models[0].messages, 1, "失败也要计入累计识别条数");
        assert_eq!(snap.models[0].chars, 0, "失败没有识别字数");
        assert_eq!(snap.failures, 1);
        assert_eq!(snap.successes, 0);
        assert!(snap
            .stats_for(None)
            .success_rate()
            .is_some_and(|r| r == 0.0));
    }

    #[test]
    fn usage_and_prices_survive_restart_with_version_field() {
        let dir = test_dir("restart");
        let path = dir.join("perf.json");
        {
            let perf = Perf::load_from(path.clone());
            perf.record_session(
                Provider::Qwen,
                "model-a",
                3_600_000,
                Outcome::Success,
                Some(400),
                Some(600),
            );
            perf.record_session(
                Provider::Doubao,
                "seed-asr-realtime-2.0",
                1_800_000,
                Outcome::Success,
                Some(500),
                None,
            );
            perf.set_price(Provider::Qwen, "model-a", Some(2.5))
                .unwrap();
            perf.record_session(
                Provider::Tencent,
                "Hy-ASR",
                0,
                Outcome::Failure {
                    reason: "连接中断".into(),
                    explanation: "连接断开".into(),
                },
                None,
                None,
            );
        }
        // 模拟重启：重新从磁盘加载
        let reloaded = Perf::load_from(path.clone());
        let snap = reloaded.snapshot();
        assert_eq!(snap.models.len(), 3);
        let qwen = snap
            .models
            .iter()
            .find(|m| m.provider == Provider::Qwen)
            .unwrap();
        assert_eq!(qwen.audio_ms, 3_600_000);
        assert_eq!(qwen.price_per_hour, Some(2.5));
        assert_eq!(qwen.messages, 1);
        let doubao = snap
            .models
            .iter()
            .find(|m| m.provider == Provider::Doubao)
            .unwrap();
        assert_eq!(doubao.audio_ms, 1_800_000);
        assert_eq!(doubao.price_per_hour, None, "没设置的单价重载后仍是未设置");
        assert_eq!(doubao.messages, 1);
        let tencent = snap
            .models
            .iter()
            .find(|m| m.provider == Provider::Tencent)
            .unwrap();
        assert_eq!(tencent.audio_ms, 0, "0 毫秒失败不增加使用时长");
        assert_eq!(tencent.messages, 1, "失败也计入累计识别条数");
        assert_eq!(tencent.chars, 0);
        assert_eq!(snap.successes, 2);
        assert_eq!(snap.failures, 1);
        assert!((snap.first_response_avg_ms.unwrap() - 450.0).abs() < 1e-9);
        assert!((snap.final_response_avg_ms.unwrap() - 600.0).abs() < 1e-9);
        assert_eq!(snap.last_failure.as_ref().unwrap().reason, "连接中断");
        // 按服务商分别累计：重启后也必须保留（与合计对得上）
        let qwen_stats = snap.stats_for(Some(Provider::Qwen));
        assert_eq!(qwen_stats.successes, 1);
        assert_eq!(qwen_stats.failures, 0);
        assert!((qwen_stats.first_response_avg_ms.unwrap() - 400.0).abs() < 1e-9);
        assert!((qwen_stats.final_response_avg_ms.unwrap() - 600.0).abs() < 1e-9);
        let tencent_stats = snap.stats_for(Some(Provider::Tencent));
        assert_eq!(tencent_stats.successes, 0);
        assert_eq!(tencent_stats.failures, 1);
        assert!(tencent_stats.first_response_avg_ms.is_none());
        let doubao_stats = snap.stats_for(Some(Provider::Doubao));
        assert_eq!(doubao_stats.successes, 1);
        assert!((doubao_stats.first_response_avg_ms.unwrap() - 500.0).abs() < 1e-9);
        assert!(doubao_stats.final_response_avg_ms.is_none());
        assert!(
            !crate::storage::temp_path(&path).exists(),
            "临时文件改名后不能残留"
        );

        let text = std::fs::read_to_string(&path).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v["version"].as_u64(),
            Some(PERF_FILE_VERSION as u64),
            "统计文件必须带版本号"
        );
        assert!(!text.contains("api_key"), "统计文件不能包含密钥字段");
        cleanup(&dir);
    }

    #[test]
    fn changing_price_recalculates_cost_and_is_independent_per_model() {
        let dir = test_dir("price");
        let path = dir.join("perf.json");
        let perf = Perf::load_from(path.clone());
        perf.record_session(
            Provider::Qwen,
            "model-a",
            3_600_000,
            Outcome::Success,
            None,
            None,
        );
        perf.record_session(
            Provider::Qwen,
            "model-b",
            7_200_000,
            Outcome::Success,
            None,
            None,
        );
        assert_eq!(summarize(&perf.snapshot().models).estimated_cost, 0.0);

        perf.set_price(Provider::Qwen, "model-a", Some(2.0))
            .unwrap();
        perf.set_price(Provider::Qwen, "model-b", Some(3.5))
            .unwrap();
        let sum = summarize(&perf.snapshot().models);
        approx(sum.estimated_cost, 2.0 + 7.0);

        // 改单价后历史累计费用立刻按新价重算
        perf.set_price(Provider::Qwen, "model-a", Some(4.0))
            .unwrap();
        let sum = summarize(&perf.snapshot().models);
        approx(sum.estimated_cost, 4.0 + 7.0);
        let snap = perf.snapshot();
        assert_eq!(
            snap.models
                .iter()
                .find(|m| m.model == "model-a")
                .unwrap()
                .price_per_hour,
            Some(4.0)
        );
        assert_eq!(
            snap.models
                .iter()
                .find(|m| m.model == "model-b")
                .unwrap()
                .price_per_hour,
            Some(3.5),
            "改一个模型的单价不能覆盖另一个模型"
        );

        // 非法单价必须被拒绝且不改内存
        assert!(perf
            .set_price(Provider::Qwen, "model-a", Some(-1.0))
            .is_err());
        assert_eq!(
            perf.snapshot()
                .models
                .iter()
                .find(|m| m.model == "model-a")
                .unwrap()
                .price_per_hour,
            Some(4.0)
        );

        // 清空单价 = 回到未设置
        perf.set_price(Provider::Qwen, "model-a", None).unwrap();
        let reloaded = Perf::load_from(path.clone()).snapshot();
        assert_eq!(
            reloaded
                .models
                .iter()
                .find(|m| m.model == "model-a")
                .unwrap()
                .price_per_hour,
            None
        );
        cleanup(&dir);
    }

    #[test]
    fn filter_models_by_provider_returns_only_that_provider() {
        let models = vec![
            ModelStats {
                provider: Provider::Tencent,
                model: "Hy-ASR".into(),
                audio_ms: 1,
                price_per_hour: None,
                messages: 0,
                chars: 0,
            },
            ModelStats {
                provider: Provider::Qwen,
                model: "b".into(),
                audio_ms: 2,
                price_per_hour: None,
                messages: 0,
                chars: 0,
            },
            ModelStats {
                provider: Provider::Doubao,
                model: "d".into(),
                audio_ms: 3,
                price_per_hour: None,
                messages: 0,
                chars: 0,
            },
            ModelStats {
                provider: Provider::Qwen,
                model: "a".into(),
                audio_ms: 4,
                price_per_hour: None,
                messages: 0,
                chars: 0,
            },
        ];
        let all = filter_models(&models, None);
        assert_eq!(all.len(), 4);
        assert_eq!(
            all.iter().map(|m| m.model.as_str()).collect::<Vec<_>>(),
            vec!["a", "b", "d", "Hy-ASR"],
            "按服务商顺序 + 模型名排序"
        );
        let qwen = filter_models(&models, Some(Provider::Qwen));
        assert_eq!(qwen.len(), 2);
        assert!(qwen.iter().all(|m| m.provider == Provider::Qwen));
        let tc = filter_models(&models, Some(Provider::Tencent));
        assert_eq!(tc.len(), 1);
    }

    #[test]
    fn success_rate_and_latency_averages_only_count_effective_tasks() {
        let perf = Perf::memory();
        perf.record_session(
            Provider::Qwen,
            "m",
            100,
            Outcome::Success,
            Some(200),
            Some(300),
        );
        perf.record_session(Provider::Qwen, "m", 100, Outcome::Success, Some(400), None);
        perf.record_session(
            Provider::Qwen,
            "m",
            100,
            Outcome::Failure {
                reason: "r".into(),
                explanation: "e".into(),
            },
            None,
            None,
        );
        perf.record_session(Provider::Qwen, "m", 100, Outcome::Cancelled, None, None);
        let snap = perf.snapshot();
        assert_eq!(snap.successes, 2);
        assert_eq!(snap.failures, 1);
        let all = snap.stats_for(None);
        assert_eq!(all.effective_tasks(), 3);
        assert!((all.success_rate().unwrap() - 2.0 / 3.0).abs() < 1e-9);
        assert!((all.first_response_avg_ms.unwrap() - 300.0).abs() < 1e-9);
        assert!((all.final_response_avg_ms.unwrap() - 300.0).abs() < 1e-9);
        assert_eq!(snap.last_failure.as_ref().unwrap().reason, "r");
    }

    /// 识别性能按服务商分别统计：三家互不串台，合计算法正确。
    #[test]
    fn recognition_stats_are_separate_per_provider() {
        let perf = Perf::memory();
        perf.record_session(
            Provider::Qwen,
            "q1",
            100,
            Outcome::Success,
            Some(100),
            Some(200),
        );
        perf.record_session(
            Provider::Qwen,
            "q2",
            100,
            Outcome::Failure {
                reason: "r".into(),
                explanation: "e".into(),
            },
            None,
            None,
        );
        perf.record_session(
            Provider::Doubao,
            "d1",
            100,
            Outcome::Success,
            Some(300),
            Some(400),
        );
        perf.record_session(Provider::Doubao, "d2", 100, Outcome::Cancelled, None, None);
        let snap = perf.snapshot();
        let qwen = snap.stats_for(Some(Provider::Qwen));
        assert_eq!(qwen.successes, 1);
        assert_eq!(qwen.failures, 1);
        assert_eq!(qwen.effective_tasks(), 2);
        assert!((qwen.success_rate().unwrap() - 0.5).abs() < 1e-9);
        assert!((qwen.first_response_avg_ms.unwrap() - 100.0).abs() < 1e-9);
        assert!((qwen.final_response_avg_ms.unwrap() - 200.0).abs() < 1e-9);

        let doubao = snap.stats_for(Some(Provider::Doubao));
        assert_eq!(doubao.successes, 1);
        assert_eq!(doubao.failures, 0, "取消不计失败");
        assert_eq!(doubao.effective_tasks(), 1);
        assert!((doubao.success_rate().unwrap() - 1.0).abs() < 1e-9);
        assert!((doubao.first_response_avg_ms.unwrap() - 300.0).abs() < 1e-9);
        assert!((doubao.final_response_avg_ms.unwrap() - 400.0).abs() < 1e-9);

        let tencent = snap.stats_for(Some(Provider::Tencent));
        assert_eq!(tencent.effective_tasks(), 0);
        assert!(
            tencent.success_rate().is_none(),
            "没数据的服务商不编造成功率"
        );
        assert!(tencent.first_response_avg_ms.is_none());

        // 全部服务商 = 三家合计
        let all = snap.stats_for(None);
        assert_eq!(all.successes, 2);
        assert_eq!(all.failures, 1);
        assert_eq!(all.effective_tasks(), 3);
        assert!((all.first_response_avg_ms.unwrap() - 200.0).abs() < 1e-9);
        assert!((all.final_response_avg_ms.unwrap() - 300.0).abs() < 1e-9);
    }

    /// 平均首次/最终响应时间只统计识别成功的任务：失败会话即使带了响应时间也不能混进去。
    #[test]
    fn response_time_averages_exclude_failures() {
        let perf = Perf::memory();
        perf.record_session(
            Provider::Qwen,
            "m",
            100,
            Outcome::Success,
            Some(100),
            Some(200),
        );
        // 失败会话即便传了响应时间（实际调用不会传，这里故意验证不被计入）
        perf.record_session(
            Provider::Qwen,
            "m",
            100,
            Outcome::Failure {
                reason: "r".into(),
                explanation: "e".into(),
            },
            Some(9000),
            Some(9000),
        );
        perf.record_session(
            Provider::Qwen,
            "m",
            100,
            Outcome::Success,
            Some(300),
            Some(400),
        );
        let snap = perf.snapshot();
        let qwen = snap.stats_for(Some(Provider::Qwen));
        assert!((qwen.first_response_avg_ms.unwrap() - 200.0).abs() < 1e-9);
        assert!((qwen.final_response_avg_ms.unwrap() - 300.0).abs() < 1e-9);
        let all = snap.stats_for(None);
        assert!((all.first_response_avg_ms.unwrap() - 200.0).abs() < 1e-9);
        assert!((all.final_response_avg_ms.unwrap() - 300.0).abs() < 1e-9);
    }

    /// 旧版本（没有 providers 字段）的 perf.json：老数据保留在合计里，分服务商从 0 开始。
    #[test]
    fn legacy_file_without_provider_breakdown_keeps_totals_only() {
        let dir = test_dir("legacy");
        let path = dir.join("perf.json");
        std::fs::create_dir_all(&dir).unwrap();
        let legacy = r#"{
            "version": 1,
            "models": [
                {"provider": "qwen", "model": "model-a", "audio_ms": 3600000, "price_per_hour": 2.0}
            ],
            "successes": 5,
            "failures": 1,
            "first_response_ms_sum": 1500,
            "first_response_count": 5,
            "final_response_ms_sum": 2500,
            "final_response_count": 5,
            "last_failure": null
        }"#;
        std::fs::write(&path, legacy).unwrap();
        let perf = Perf::load_from(path.clone());
        let snap = perf.snapshot();
        assert_eq!(snap.successes, 5, "旧数据总数必须保留");
        assert_eq!(snap.failures, 1);
        let all = snap.stats_for(None);
        assert!((all.first_response_avg_ms.unwrap() - 300.0).abs() < 1e-9);
        assert!((all.final_response_avg_ms.unwrap() - 500.0).abs() < 1e-9);
        for provider in Provider::ALL {
            let s = snap.stats_for(Some(provider));
            assert_eq!(s.effective_tasks(), 0, "旧数据没有服务商归属，不能凭空分配");
        }
        assert!(snap.providers.is_empty());
        // 新会话开始按服务商累计，同时合计继续累加
        perf.record_session(
            Provider::Doubao,
            "seed-asr-realtime-2.0",
            1000,
            Outcome::Success,
            Some(100),
            Some(200),
        );
        let snap2 = perf.snapshot();
        assert_eq!(snap2.successes, 6);
        assert_eq!(snap2.stats_for(Some(Provider::Doubao)).successes, 1);
        assert_eq!(snap2.stats_for(Some(Provider::Qwen)).successes, 0);
        cleanup(&dir);
    }

    #[test]
    fn newer_failure_overwrites_older_one() {
        let perf = Perf::memory();
        perf.record_session(
            Provider::Qwen,
            "m1",
            0,
            Outcome::Failure {
                reason: "旧原因".into(),
                explanation: "旧说明".into(),
            },
            None,
            None,
        );
        perf.record_session(
            Provider::Doubao,
            "m2",
            0,
            Outcome::Failure {
                reason: "新原因".into(),
                explanation: "新说明".into(),
            },
            None,
            None,
        );
        let f = perf.snapshot().last_failure.unwrap();
        assert_eq!(f.reason, "新原因");
        assert_eq!(f.provider, Provider::Doubao);
        assert_eq!(f.model, "m2");
        assert!(!f.at.is_empty(), "失败时间不能为空");
    }

    // —— 失败原因脱敏与中文翻译 ——

    #[test]
    fn failure_reason_never_leaks_secrets_or_signatures() {
        let secrets = vec![
            "sk-super-secret-123".to_string(),
            "AKIDsecretid".to_string(),
            "tc-secret-key-xyz".to_string(),
        ];
        let raw = "连接失败：Authorization: Bearer sk-super-secret-123；wss://asr.cloud.tencent.com/asr/v2/125?engine_model_type=Hy-ASR&signature=AbCdEf%2B123&expired=1 key=tc-secret-key-xyz";
        let cleaned = sanitize_reason(raw, &secrets);
        assert!(
            !cleaned.contains("sk-super-secret-123"),
            "API Key 不能出现在失败原因里：{cleaned}"
        );
        assert!(!cleaned.contains("AKIDsecretid"));
        assert!(!cleaned.contains("tc-secret-key-xyz"));
        assert!(!cleaned.contains("AbCdEf"), "签名参数必须被抹掉：{cleaned}");
        assert!(cleaned.contains("***"), "脱敏位置用 *** 代替：{cleaned}");

        let (reason, explanation) = describe_failure(raw, &secrets);
        for s in [&reason, &explanation] {
            assert!(!s.contains("sk-super-secret"), "{s}");
            assert!(!s.contains("tc-secret-key"), "{s}");
            assert!(!s.contains("AKIDsecretid"), "{s}");
            assert!(!s.contains("AbCdEf"), "{s}");
        }
    }

    #[test]
    fn failure_descriptions_are_plain_chinese() {
        let none: Vec<String> = Vec::new();
        let cases = [
            ("连接 ASR 服务超时（5 秒）", "连接超时"),
            (
                "连接 ASR 服务失败（请检查网络、API Key 与接口地址）",
                "连接中断",
            ),
            ("连接被服务端中断", "连接中断"),
            ("没有识别到内容，请靠近麦克风再说一次", "没有识别到内容"),
            ("麦克风异常：设备被独占", "麦克风采集异常"),
            ("打开麦克风输入流失败：设备被独占", "麦克风启动失败"),
            (
                "麦克风启动超时（5s 没就绪），通常是被别的程序独占",
                "麦克风启动失败",
            ),
            ("未检测到麦克风设备", "麦克风启动失败"),
            ("发送音频超时（网络不通），已结束本次录音", "音频上传失败"),
            ("请先在设置中填写完整的服务商凭据", "凭据未填写"),
            (
                "腾讯云实时识别返回错误（code=4001）：InvalidApiKey",
                "服务商鉴权失败",
            ),
            (
                "腾讯云 AppID 应为纯数字（在腾讯云账号中心查看）",
                "凭据格式不正确",
            ),
            ("腾讯云实时识别需要填写 SecretID", "凭据格式不正确"),
            ("腾讯云实时识别需要填写 SecretKey", "凭据格式不正确"),
            ("豆包会话失败：server busy", "服务商返回错误"),
            (
                "千问提前关闭连接（服务端内部错误）：server busy",
                "连接中断",
            ),
        ];
        for (raw, expect) in cases {
            let (reason, explanation) = describe_failure(raw, &none);
            assert_eq!(reason, expect, "「{raw}」应分类为「{expect}」");
            assert!(
                explanation.chars().count() >= 8,
                "说明要能看懂：{explanation}"
            );
        }
        let (reason, explanation) = describe_failure("", &none);
        assert_eq!(reason, "识别失败");
        assert!(!explanation.is_empty());
    }

    #[test]
    fn long_reason_is_truncated_safely() {
        let raw = "错误".repeat(500);
        let cleaned = sanitize_reason(&raw, &[]);
        assert!(cleaned.chars().count() <= MAX_REASON_CHARS + 1);
        assert!(cleaned.ends_with('…'));
    }

    #[test]
    fn corrupt_perf_file_is_backed_up_and_starts_empty() {
        let dir = test_dir("corrupt");
        let path = dir.join("perf.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "{ 这不是合法 JSON").unwrap();
        let perf = Perf::load_from(path.clone());
        assert!(perf.snapshot().models.is_empty());
        let backup = path.with_extension("json.bad");
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "{ 这不是合法 JSON"
        );
        perf.record_session(Provider::Qwen, "m", 1000, Outcome::Success, None, None);
        assert_eq!(Perf::load_from(path.clone()).snapshot().models.len(), 1);
        cleanup(&dir);
    }

    // —— 时间范围：日（近 24 小时）/ 周（近 7 天）/ 月（近 30 天）/ 全部 ——

    fn audio_of(stats: &WindowStats, model: &str) -> u64 {
        stats
            .models
            .iter()
            .find(|m| m.model == model)
            .map(|m| m.audio_ms)
            .unwrap_or(0)
    }

    #[test]
    fn time_range_labels_and_windows() {
        assert_eq!(
            TimeRange::ALL.map(|r| r.label()),
            ["日", "周", "月", "全部"]
        );
        assert_eq!(TimeRange::Day.window_secs(), Some(24 * 3600));
        assert_eq!(TimeRange::Week.window_secs(), Some(7 * 24 * 3600));
        assert_eq!(TimeRange::Month.window_secs(), Some(30 * 24 * 3600));
        assert_eq!(TimeRange::All.window_secs(), None);
        assert_eq!(TimeRange::Day.total_label(), "近 24 小时时长");
        assert_eq!(TimeRange::Week.total_label(), "近 7 天时长");
        assert_eq!(TimeRange::Month.total_label(), "近 30 天时长");
        assert_eq!(TimeRange::All.total_label(), "总累计语音时长");
        assert_eq!(TimeRange::default(), TimeRange::All);
    }

    #[test]
    fn window_keeps_only_records_inside_day_week_month_and_all() {
        let perf = Perf::memory();
        let day = 24u64 * 3600;
        // 时间片起点 +1 秒，避免贴着片边界抖动
        let base = (now_unix_secs() / SECS_PER_BUCKET) * SECS_PER_BUCKET + 1;
        let t_old = base - 40 * day;
        let t_10d = base - 10 * day;
        let t_2d = base - 2 * day;
        let t_now = base;
        // 先记最旧的，再记最新的：最新那次会顺手把 40 天前的旧桶清掉
        perf.record_session_at(
            Provider::Qwen,
            "m-old",
            4000,
            Outcome::Success,
            Some(900),
            None,
            11,
            t_old,
        );
        perf.record_session_at(
            Provider::Doubao,
            "m-10d",
            3000,
            Outcome::Success,
            Some(600),
            Some(700),
            22,
            t_10d,
        );
        perf.record_session_at(
            Provider::Doubao,
            "m-2d",
            2000,
            Outcome::Success,
            Some(400),
            Some(500),
            33,
            t_2d,
        );
        perf.record_session_at(
            Provider::Qwen,
            "m-recent",
            1000,
            Outcome::Success,
            Some(100),
            Some(200),
            44,
            t_now,
        );
        perf.set_price(Provider::Qwen, "m-recent", Some(3.6))
            .unwrap();

        // 旧桶已被清理，但历史总计（「全部」）仍然保留 40 天前的 4000ms
        let old_slot = t_old / SECS_PER_BUCKET;
        assert!(
            !perf.data.lock().unwrap().buckets.contains_key(&old_slot),
            "超过 31 天的旧桶应被清理"
        );

        let d = perf.window(TimeRange::Day);
        assert_eq!(audio_of(&d, "m-recent"), 1000);
        assert_eq!(d.models.len(), 1, "近 24 小时只应有今天的模型");
        assert_eq!(d.successes, 1);
        assert_eq!(d.failures, 0);
        approx(d.first_response_avg_ms.unwrap(), 100.0);
        approx(d.final_response_avg_ms.unwrap(), 200.0);
        assert_eq!(d.stats_for(Some(Provider::Qwen)).successes, 1);
        assert_eq!(d.stats_for(Some(Provider::Doubao)).effective_tasks(), 0);
        // 窗口里的条数与字数只统计窗口内
        let dsum = summarize(&d.models);
        assert_eq!(dsum.total_messages, 1);
        assert_eq!(dsum.total_chars, 44);
        // 窗口里的模型也要带上已保存的单价，费用按窗口内时长算
        let priced = d.models.iter().find(|m| m.model == "m-recent").unwrap();
        assert_eq!(priced.price_per_hour, Some(3.6));
        approx(dsum.estimated_cost, 3.6 / 3600.0);

        let w = perf.window(TimeRange::Week);
        assert_eq!(audio_of(&w, "m-recent"), 1000);
        assert_eq!(audio_of(&w, "m-2d"), 2000);
        assert_eq!(audio_of(&w, "m-10d"), 0, "10 天前不该算进近 7 天");
        assert_eq!(w.models.len(), 2);
        assert_eq!(w.successes, 2);
        let wsum = summarize(&w.models);
        assert_eq!(wsum.total_messages, 2, "近 7 天两条");
        assert_eq!(wsum.total_chars, 33 + 44, "近 7 天字数");
        approx(
            w.stats_for(Some(Provider::Doubao))
                .first_response_avg_ms
                .unwrap(),
            400.0,
        );
        approx(w.stats_for(None).first_response_avg_ms.unwrap(), 250.0);

        let m = perf.window(TimeRange::Month);
        assert_eq!(audio_of(&m, "m-recent"), 1000);
        assert_eq!(audio_of(&m, "m-2d"), 2000);
        assert_eq!(audio_of(&m, "m-10d"), 3000);
        assert_eq!(audio_of(&m, "m-old"), 0, "40 天前不该算进近 30 天");
        assert_eq!(m.models.len(), 3);
        assert_eq!(m.successes, 3);
        let msum = summarize(&m.models);
        assert_eq!(msum.total_messages, 3, "近 30 天三条");
        assert_eq!(msum.total_chars, 22 + 33 + 44);
        approx(
            m.stats_for(Some(Provider::Doubao))
                .first_response_avg_ms
                .unwrap(),
            500.0,
        );
        approx(
            m.stats_for(None).final_response_avg_ms.unwrap(),
            (200.0 + 500.0 + 700.0) / 3.0,
        );

        let a = perf.window(TimeRange::All);
        assert_eq!(audio_of(&a, "m-old"), 4000);
        assert_eq!(audio_of(&a, "m-recent"), 1000);
        assert_eq!(a.models.len(), 4);
        assert_eq!(a.successes, 4);
        let asum = summarize(&a.models);
        assert_eq!(asum.total_messages, 4, "全部四条");
        assert_eq!(asum.total_chars, 11 + 22 + 33 + 44);
        approx(
            a.first_response_avg_ms.unwrap(),
            (900.0 + 600.0 + 400.0 + 100.0) / 4.0,
        );
        approx(
            a.final_response_avg_ms.unwrap(),
            (700.0 + 500.0 + 200.0) / 3.0,
        );
        // 「全部」与快照合计一致
        let snap = perf.snapshot();
        assert_eq!(a.successes, snap.successes);
        assert_eq!(a.failures, snap.failures);
        assert_eq!(a.models.len(), snap.models.len());
        assert_eq!(a.first_response_avg_ms, snap.first_response_avg_ms);
        assert_eq!(a.final_response_avg_ms, snap.final_response_avg_ms);
        approx(
            a.stats_for(Some(Provider::Qwen))
                .first_response_avg_ms
                .unwrap(),
            500.0,
        );
    }

    /// 取消且没提交音频不留空桶；失败（哪怕 0 毫秒音频）要算进窗口的服务商统计。
    #[test]
    fn cancelled_zero_audio_creates_no_bucket_but_failure_is_counted() {
        let perf = Perf::memory();
        perf.record_session(Provider::Qwen, "m", 0, Outcome::Cancelled, None, None);
        assert!(
            perf.data.lock().unwrap().buckets.is_empty(),
            "取消且无音频不应创建空桶"
        );
        let d = perf.window(TimeRange::Day);
        assert!(d.models.is_empty());
        assert_eq!(d.successes, 0);
        assert_eq!(d.failures, 0);

        perf.record_session(
            Provider::Tencent,
            "Hy-ASR",
            0,
            Outcome::Failure {
                reason: "连接中断".into(),
                explanation: "请重试".into(),
            },
            None,
            None,
        );
        let d = perf.window(TimeRange::Day);
        assert_eq!(d.failures, 1);
        assert_eq!(d.stats_for(Some(Provider::Tencent)).failures, 1);
        assert_eq!(d.stats_for(None).failures, 1);
        assert_eq!(d.models.len(), 1);
        assert_eq!(d.models[0].audio_ms, 0, "0 毫秒失败不增加使用时长");
        assert_eq!(d.models[0].messages, 1, "失败要计入累计识别条数");
        assert_eq!(d.models[0].chars, 0);
    }

    /// 时间桶重启后保留，且重启读取时也会清理超期旧桶（不影响历史总计）。
    #[test]
    fn buckets_survive_restart_and_old_ones_are_pruned_on_load() {
        let dir = test_dir("buckets-restart");
        let path = dir.join("perf.json");
        {
            let perf = Perf::load_from(path.clone());
            let now = now_unix_secs();
            let day = 24 * 3600;
            perf.record_session_at(
                Provider::Qwen,
                "m-recent",
                1234,
                Outcome::Success,
                Some(50),
                Some(80),
                7,
                now,
            );
            perf.record_session_at(
                Provider::Qwen,
                "m-20d",
                2000,
                Outcome::Success,
                Some(60),
                Some(90),
                8,
                now.saturating_sub(20 * day),
            );
            perf.record_session_at(
                Provider::Qwen,
                "m-40d",
                3000,
                Outcome::Success,
                Some(70),
                Some(100),
                9,
                now.saturating_sub(40 * day),
            );
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("buckets"), "落盘文件应带时间分桶明细");
        let reloaded = Perf::load_from(path.clone());
        // 载入时 40 天前的桶被丢弃，但「全部」仍能看到它
        let a = reloaded.window(TimeRange::All);
        assert_eq!(audio_of(&a, "m-40d"), 3000);
        assert_eq!(audio_of(&a, "m-recent"), 1234);
        assert_eq!(a.models.len(), 3);
        let m = reloaded.window(TimeRange::Month);
        assert_eq!(audio_of(&m, "m-recent"), 1234);
        assert_eq!(audio_of(&m, "m-20d"), 2000);
        assert_eq!(audio_of(&m, "m-40d"), 0);
        let d = reloaded.window(TimeRange::Day);
        assert_eq!(audio_of(&d, "m-recent"), 1234);
        assert_eq!(d.models.len(), 1);
        cleanup(&dir);
    }

    /// 累计识别条数与字数：成功/失败都算条数，取消不算；字数只算成功识别的。
    #[test]
    fn messages_and_chars_count_success_and_failure_but_not_cancel() {
        let perf = Perf::memory();
        perf.record_session_with_chars(
            Provider::Qwen,
            "m",
            1000,
            Outcome::Success,
            Some(100),
            Some(200),
            12,
        );
        perf.record_session_with_chars(
            Provider::Qwen,
            "m",
            500,
            Outcome::Failure {
                reason: "连接中断".into(),
                explanation: "连接断开".into(),
            },
            None,
            None,
            0,
        );
        perf.record_session_with_chars(
            Provider::Qwen,
            "m",
            300,
            Outcome::Cancelled,
            None,
            None,
            99,
        );
        perf.record_session_with_chars(
            Provider::Doubao,
            "other",
            800,
            Outcome::Success,
            None,
            None,
            5,
        );
        let snap = perf.snapshot();
        let qwen = snap
            .models
            .iter()
            .find(|m| m.provider == Provider::Qwen)
            .unwrap();
        assert_eq!(qwen.messages, 2, "成功 1 + 失败 1；取消不算");
        assert_eq!(qwen.chars, 12, "字数只算成功的 12 字；失败与取消不计");
        let doubao = snap
            .models
            .iter()
            .find(|m| m.provider == Provider::Doubao)
            .unwrap();
        assert_eq!(doubao.messages, 1);
        assert_eq!(doubao.chars, 5);
        // 筛选服务商后汇总跟着变
        let qwen_sum = summarize(&filter_models(&snap.models, Some(Provider::Qwen)));
        assert_eq!(qwen_sum.total_messages, 2);
        assert_eq!(qwen_sum.total_chars, 12);
    }

    /// 两个「全部清除」互相独立：清使用统计不影响识别性能，反之亦然；重启后保持。
    #[test]
    fn clear_usage_and_clear_performance_are_independent_and_persist() {
        let dir = test_dir("clear");
        let path = dir.join("perf.json");
        {
            let perf = Perf::load_from(path.clone());
            perf.record_session_with_chars(
                Provider::Qwen,
                "m",
                3_600_000,
                Outcome::Success,
                Some(100),
                Some(200),
                30,
            );
            perf.record_session_with_chars(
                Provider::Qwen,
                "m",
                0,
                Outcome::Failure {
                    reason: "连接中断".into(),
                    explanation: "连接断开".into(),
                },
                None,
                None,
                0,
            );
            perf.set_price(Provider::Qwen, "m", Some(2.0)).unwrap();

            // 只清「服务商使用时长与费用估算」：模型时长/单价/条数/字数清空，识别性能保留
            perf.clear_usage().unwrap();
            let snap = perf.snapshot();
            assert!(snap.models.is_empty(), "使用统计应清空");
            assert_eq!(snap.successes, 1, "识别性能成功次数不受影响");
            assert_eq!(snap.failures, 1, "识别性能失败次数不受影响");
            assert!(snap.last_failure.is_some(), "最近失败记录属于识别性能");
            assert_eq!(
                snap.stats_for(Some(Provider::Qwen)).first_response_avg_ms,
                Some(100.0)
            );
            // 窗口汇总的使用统计也清，但识别性能仍在
            let day = perf.window(TimeRange::Day);
            assert!(day.models.is_empty());
            assert_eq!(day.successes, 1);
            assert_eq!(day.failures, 1);
        }
        // 重启验证「只清使用统计」确实落盘
        {
            let reloaded = Perf::load_from(path.clone());
            let snap = reloaded.snapshot();
            assert!(snap.models.is_empty());
            assert_eq!(snap.successes, 1);
            assert_eq!(snap.failures, 1);

            // 再清「语音识别性能」：成功/失败/响应时间/最近失败清空，使用统计不受影响（此时本就为空）
            reloaded.record_session_with_chars(
                Provider::Doubao,
                "d",
                500,
                Outcome::Success,
                Some(10),
                Some(20),
                3,
            );
            reloaded.clear_performance().unwrap();
            let snap = reloaded.snapshot();
            assert_eq!(snap.successes, 0);
            assert_eq!(snap.failures, 0);
            assert!(snap.last_failure.is_none(), "最近失败随识别性能一起清空");
            assert!(snap.first_response_avg_ms.is_none());
            assert!(snap.final_response_avg_ms.is_none());
            assert!(snap.providers.is_empty());
            let d = snap.models.iter().find(|m| m.model == "d").unwrap();
            assert_eq!(d.audio_ms, 500, "使用统计不受识别性能清除影响");
            assert_eq!(d.messages, 1);
            assert_eq!(d.chars, 3);
            let day = reloaded.window(TimeRange::Day);
            assert_eq!(day.successes, 0);
            assert_eq!(day.failures, 0);
            assert_eq!(audio_of(&day, "d"), 500);
            assert_eq!(summarize(&day.models).total_messages, 1);
        }
        // 重启验证「清识别性能」也落盘
        let final_snap = Perf::load_from(path.clone()).snapshot();
        assert_eq!(final_snap.successes, 0);
        assert_eq!(final_snap.failures, 0);
        assert!(final_snap.models.iter().any(|m| m.model == "d"));
        cleanup(&dir);
    }

    /// 云端备份：导出的 JSON 能整份还原（内存 + 磁盘）；坏/缺版本/过新版本的数据
    /// 必须被拒绝，且不能改动现有统计。
    #[test]
    fn backup_export_and_replace_roundtrip_and_rejects_bad_payload() {
        let dir = test_dir("backup_replace");
        let path = dir.join("perf.json");
        let perf = Perf::load_from(path.clone());
        perf.record_session_with_chars(
            Provider::Qwen,
            "m1",
            12_000,
            Outcome::Success,
            Some(100),
            Some(200),
            8,
        );
        perf.set_price(Provider::Qwen, "m1", Some(1.5)).unwrap();
        let exported = perf.export_backup_json().unwrap();
        validate_backup_json(&exported).expect("导出的数据必须能通过备份校验");

        let target = Perf::load_from(path.clone());
        target.record_session(
            Provider::Doubao,
            "old",
            500,
            Outcome::Failure {
                reason: "x".into(),
                explanation: "y".into(),
            },
            None,
            None,
        );
        target.replace_from_backup_json(exported.clone()).unwrap();
        assert_eq!(
            target.snapshot(),
            perf.snapshot(),
            "整份替换后内存数据应与备份一致"
        );
        assert_eq!(
            Perf::load_from(path.clone()).snapshot(),
            perf.snapshot(),
            "恢复后重启必须还是备份里的数据"
        );

        // 空值 / 缺少版本号 / 版本过高：拒绝并保持现有数据不动
        assert!(validate_backup_json(&serde_json::Value::Null).is_err());
        let no_version = serde_json::json!({"models": []});
        assert!(validate_backup_json(&no_version).is_err());
        let mut future = exported.clone();
        future["version"] = serde_json::json!(PERF_FILE_VERSION + 1);
        let err = validate_backup_json(&future).unwrap_err();
        assert!(err.contains("版本较新"), "过新版本要提示升级：{err}");
        for bad in [serde_json::Value::Null, no_version, future] {
            assert!(target.replace_from_backup_json(bad).is_err());
            assert_eq!(
                target.snapshot(),
                perf.snapshot(),
                "恢复失败时现有统计必须保持原样"
            );
        }
        cleanup(&dir);
    }

    /// 延迟写盘：先在内存累计，flush 后落盘；清空使用统计后 flush 不能复活旧模型。
    #[test]
    fn queued_records_flush_totals_and_clear_stays_cleared() {
        let dir = test_dir("queued");
        let path = dir.join("perf.json");
        let perf = Perf::load_from(path.clone());
        perf.record_session_queued(
            Provider::Qwen,
            "q",
            1000,
            Outcome::Success,
            Some(100),
            Some(200),
            3,
        );
        perf.record_session_queued(
            Provider::Qwen,
            "q",
            2000,
            Outcome::Success,
            Some(300),
            Some(400),
            5,
        );
        assert!(!path.exists(), "延迟写盘时不应该立刻生成文件");
        let snap = perf.snapshot();
        assert_eq!(snap.successes, 2);
        assert_eq!(snap.models[0].audio_ms, 3000);
        assert_eq!(snap.models[0].messages, 2);
        assert_eq!(snap.models[0].chars, 8);
        perf.flush_dirty().unwrap();

        let reloaded = Perf::load_from(path.clone());
        let snap = reloaded.snapshot();
        assert_eq!(snap.successes, 2);
        assert_eq!(snap.models[0].audio_ms, 3000);
        assert_eq!(snap.models[0].messages, 2);
        assert_eq!(snap.models[0].chars, 8);

        reloaded.record_session_queued(
            Provider::Qwen,
            "q",
            500,
            Outcome::Success,
            Some(10),
            Some(20),
            2,
        );
        reloaded.clear_usage().unwrap();
        reloaded.flush_dirty().unwrap();
        let after = Perf::load_from(path.clone()).snapshot();
        assert!(after.models.is_empty(), "清空后 flush 不能把旧模型写回来");
        assert_eq!(after.successes, 3, "识别性能次数不受清空使用统计影响");
        cleanup(&dir);
    }

    /// 写盘失败后 dirty 必须保留：恢复正常路径并再次 flush，待写统计数据要成功落盘。
    #[test]
    fn failed_flush_keeps_dirty_and_retries_until_persisted() {
        let dir = test_dir("flush_fail_retry");
        let path = dir.join("perf.json");
        let perf = Perf::load_from(path.clone());
        perf.record_session_queued(
            Provider::Qwen,
            "m",
            1234,
            Outcome::Success,
            Some(100),
            Some(200),
            7,
        );
        // 目标路径被同名目录占据：原子写改名必然失败
        std::fs::create_dir_all(&path).unwrap();
        let err = perf.flush_dirty().expect_err("写盘失败必须返回错误");
        assert!(!err.is_empty());
        assert!(
            perf.dirty.load(Ordering::Acquire),
            "写盘失败后 dirty 必须保持为 true"
        );
        assert!(
            !crate::storage::temp_path(&path).exists(),
            "失败后不能残留临时文件"
        );
        // 恢复正常写入条件，再次触发写盘
        std::fs::remove_dir(&path).unwrap();
        perf.flush_dirty().expect("恢复条件后再次写盘应成功");
        assert!(
            !perf.dirty.load(Ordering::Acquire),
            "成功落盘后 dirty 应清除"
        );
        let snap = Perf::load_from(path.clone()).snapshot();
        assert_eq!(snap.successes, 1);
        let model = snap.models.iter().find(|m| m.model == "m").unwrap();
        assert_eq!(model.audio_ms, 1234);
        assert_eq!(model.messages, 1);
        assert_eq!(model.chars, 7);
        cleanup(&dir);
    }

    /// 后台写盘进行中并发记录新会话：总计不能丢，内存与磁盘最终一致。
    #[test]
    fn concurrent_record_during_flush_preserves_totals_and_matches_disk() {
        let dir = test_dir("record_during_flush");
        let path = dir.join("perf.json");
        let perf = Arc::new(Perf::load_from(path.clone()));
        for round in 0..6 {
            perf.record_session_queued(
                Provider::Qwen,
                "m",
                1000,
                Outcome::Success,
                Some(10),
                Some(20),
                3,
            );
            let barrier = Arc::new(Barrier::new(3));
            let flusher = {
                let p = Arc::clone(&perf);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    p.flush_dirty().expect("后台写盘不应失败");
                })
            };
            let recorder = {
                let p = Arc::clone(&perf);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    p.record_session_queued(
                        Provider::Qwen,
                        "m",
                        2000,
                        Outcome::Success,
                        Some(30),
                        Some(40),
                        5,
                    );
                })
            };
            barrier.wait();
            flusher.join().unwrap();
            recorder.join().unwrap();
            perf.flush_dirty().expect("收尾写盘应成功");
            let memory = perf.snapshot();
            let disk = Perf::load_from(path.clone()).snapshot();
            assert_eq!(disk, memory, "第 {round} 轮内存与磁盘必须一致");
            let total = (round + 1) as u64;
            assert_eq!(memory.successes, total * 2);
            let model = memory.models.iter().find(|m| m.model == "m").unwrap();
            assert_eq!(model.audio_ms, total * 3000);
            assert_eq!(model.messages, total * 2);
            assert_eq!(model.chars, total * 8);
        }
        cleanup(&dir);
    }

    /// 后台写盘进行中并发清空「服务商使用时长与费用估算」：旧使用数据不能被写回复活，
    /// 识别性能统计保持不变，内存与磁盘一致。
    #[test]
    fn concurrent_clear_usage_during_flush_does_not_resurrect_usage() {
        let dir = test_dir("clear_usage_during_flush");
        let path = dir.join("perf.json");
        let perf = Arc::new(Perf::load_from(path.clone()));
        for round in 0..6 {
            perf.record_session_queued(
                Provider::Qwen,
                "m",
                1000,
                Outcome::Success,
                Some(10),
                Some(20),
                3,
            );
            let barrier = Arc::new(Barrier::new(3));
            let flusher = {
                let p = Arc::clone(&perf);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    p.flush_dirty().expect("后台写盘不应失败");
                })
            };
            let clearer = {
                let p = Arc::clone(&perf);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    p.clear_usage().expect("并发清空使用统计应成功");
                })
            };
            barrier.wait();
            flusher.join().unwrap();
            clearer.join().unwrap();
            perf.flush_dirty().expect("收尾写盘应成功");
            let memory = perf.snapshot();
            let disk = Perf::load_from(path.clone()).snapshot();
            assert_eq!(disk, memory, "第 {round} 轮内存与磁盘必须一致");
            assert!(
                memory.models.is_empty(),
                "第 {round} 轮清空后的使用统计不能被旧写盘复活"
            );
            assert!(
                perf.window(TimeRange::Day).models.is_empty(),
                "第 {round} 轮时间范围明细也必须保持清空"
            );
            assert_eq!(
                memory.successes,
                (round + 1) as u64,
                "识别性能统计不受清空使用统计影响"
            );
        }
        cleanup(&dir);
    }

    /// 后台写盘进行中并发清空「语音识别性能」：旧性能数据不能复活，使用统计保留。
    #[test]
    fn concurrent_clear_performance_during_flush_does_not_resurrect_performance() {
        let dir = test_dir("clear_perf_during_flush");
        let path = dir.join("perf.json");
        let perf = Arc::new(Perf::load_from(path.clone()));
        for round in 0..6 {
            perf.record_session_queued(
                Provider::Qwen,
                "m",
                1000,
                Outcome::Success,
                Some(10),
                Some(20),
                3,
            );
            let barrier = Arc::new(Barrier::new(3));
            let flusher = {
                let p = Arc::clone(&perf);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    p.flush_dirty().expect("后台写盘不应失败");
                })
            };
            let clearer = {
                let p = Arc::clone(&perf);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    p.clear_performance().expect("并发清空识别性能应成功");
                })
            };
            barrier.wait();
            flusher.join().unwrap();
            clearer.join().unwrap();
            perf.flush_dirty().expect("收尾写盘应成功");
            let memory = perf.snapshot();
            let disk = Perf::load_from(path.clone()).snapshot();
            assert_eq!(disk, memory, "第 {round} 轮内存与磁盘必须一致");
            assert_eq!(memory.successes, 0, "清空后的成功次数不能被旧写盘复活");
            assert_eq!(memory.failures, 0);
            assert!(memory.last_failure.is_none());
            let model = memory.models.iter().find(|m| m.model == "m").unwrap();
            assert_eq!(model.audio_ms, (round + 1) as u64 * 1000);
            assert_eq!(model.messages, (round + 1) as u64);
            assert_eq!(model.chars, (round + 1) as u64 * 3);
        }
        cleanup(&dir);
    }

    /// 后台写盘进行中执行恢复替换：最终内存与磁盘都必须是备份快照，
    /// 旧写盘内容不能覆盖恢复结果。
    #[test]
    fn concurrent_replace_during_flush_keeps_backup_snapshot() {
        let dir = test_dir("replace_during_flush");
        let path = dir.join("perf.json");
        let perf = Arc::new(Perf::load_from(path.clone()));
        let backup = Perf::memory();
        backup.record_session_with_chars(
            Provider::Doubao,
            "restored-model",
            4321,
            Outcome::Success,
            Some(11),
            Some(22),
            9,
        );
        let backup_json = backup.export_backup_json().unwrap();
        let expected = backup.snapshot();
        for round in 0..6 {
            perf.record_session_queued(
                Provider::Qwen,
                "old",
                500,
                Outcome::Success,
                Some(3),
                Some(4),
                2,
            );
            let barrier = Arc::new(Barrier::new(3));
            let flusher = {
                let p = Arc::clone(&perf);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    p.flush_dirty().expect("后台写盘不应失败");
                })
            };
            let replacer = {
                let p = Arc::clone(&perf);
                let b = Arc::clone(&barrier);
                let json = backup_json.clone();
                std::thread::spawn(move || {
                    b.wait();
                    p.replace_from_backup_json(json)
                        .expect("并发恢复替换写盘应成功");
                })
            };
            barrier.wait();
            flusher.join().unwrap();
            replacer.join().unwrap();
            perf.flush_dirty().expect("收尾写盘应成功");
            let memory = perf.snapshot();
            let disk = Perf::load_from(path.clone()).snapshot();
            assert_eq!(
                memory, expected,
                "第 {round} 轮恢复后的内存必须等于备份快照"
            );
            assert_eq!(disk, expected, "第 {round} 轮磁盘不能被旧写盘快照覆盖");
        }
        cleanup(&dir);
    }

    /// 多线程连续并发记录性能统计：所有会话都要计入，内存与磁盘最终一致。
    #[test]
    fn concurrent_queued_records_from_multiple_threads_all_persist() {
        let dir = test_dir("concurrent_records");
        let path = dir.join("perf.json");
        let perf = Arc::new(Perf::load_from(path.clone()));
        const THREADS: usize = 4;
        const PER_THREAD: usize = 25;
        let barrier = Arc::new(Barrier::new(THREADS));
        let mut handles = Vec::new();
        for _ in 0..THREADS {
            let p = Arc::clone(&perf);
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                for i in 0..PER_THREAD {
                    p.record_session_queued(
                        Provider::Qwen,
                        "shared-model",
                        100 + i as u64,
                        Outcome::Success,
                        Some(10),
                        Some(20),
                        2,
                    );
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        perf.flush_dirty().expect("多线程记录后写盘应成功");
        let memory = perf.snapshot();
        let disk = Perf::load_from(path.clone()).snapshot();
        assert_eq!(disk, memory, "磁盘必须与内存最终状态一致");
        let total_count = (THREADS * PER_THREAD) as u64;
        assert_eq!(memory.successes, total_count);
        let model = memory
            .models
            .iter()
            .find(|m| m.model == "shared-model")
            .unwrap();
        let per_thread_audio: u64 = (0..PER_THREAD).map(|i| 100 + i as u64).sum();
        assert_eq!(model.audio_ms, per_thread_audio * THREADS as u64);
        assert_eq!(model.messages, total_count);
        assert_eq!(model.chars, total_count * 2);
        assert_eq!(
            perf.export_backup_json().unwrap(),
            Perf::load_from(path.clone()).export_backup_json().unwrap(),
            "包括分桶在内的完整落盘数据都必须与内存一致"
        );
        cleanup(&dir);
    }
}
