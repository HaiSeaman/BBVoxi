//! 使用统计：累计使用语音时长、识别条数、识别字数。
//!
//! 为什么单独存一个 `stats.json`（和 `config.json` 放同一个文件夹）：
//! - 不混进配置里：不影响配置版本升级，也不会误触发设置窗的「有未保存改动」提醒；
//! - 只统计**正式使用**（按住快捷键说话）且成功识别出文字的会话：
//!   测试识别、按 Esc 取消的录音都不计入（记账点在 `session::run_session` 里）；
//! - 每次识别成功立刻写盘：程序可能被强杀或断电，退出时才写容易丢数据；
//!   文件只有几十字节，开销可以忽略。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// 落盘的统计结构（缺字段按 0 处理，以后加新字段也能读老文件）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct DiskStats {
    /// 累计录音毫秒数（界面按整分钟向下取整显示成 Nmin）
    total_ms: u64,
    /// 累计成功识别的条数
    count: u64,
    /// 累计识别出的字数
    chars: u64,
}

/// 运行期的统计计数器：会话线程写、界面读，改完立刻落盘
pub struct Stats {
    total_ms: AtomicU64,
    count: AtomicU64,
    chars: AtomicU64,
    /// 落盘路径。`None` = 只在内存里（单测用，不碰主人真实的统计文件）
    path: Option<PathBuf>,
}

impl Stats {
    fn from_disk(stats: DiskStats, path: Option<PathBuf>) -> Self {
        Self {
            total_ms: AtomicU64::new(stats.total_ms),
            count: AtomicU64::new(stats.count),
            chars: AtomicU64::new(stats.chars),
            path,
        }
    }

    /// 只存在内存里的统计（单测用）
    #[cfg(test)]
    pub fn memory() -> Self {
        Self::from_disk(DiskStats::default(), None)
    }

    /// 从默认位置加载：`{配置目录}/BBVoxi/stats.json`。
    /// 不存在 / 读不出来 / 内容坏了都从 0 开始，绝不拖累程序启动。
    pub fn load_default() -> Self {
        match crate::storage::data_dir() {
            Some(dir) => Self::load_from(dir.join("stats.json")),
            None => Self::from_disk(DiskStats::default(), None),
        }
    }

    /// 从指定文件加载（单独抽出来便于单测）
    pub fn load_from(path: PathBuf) -> Self {
        // 读不出来/解析失败时若直接按 0 继续，下一次 record 会用空基础覆盖原文件。
        // 先尽量备份原文件；备份失败就禁用本次落盘（path=None），宁可不记也不覆盖。
        let backup_or_disable = |why: String| -> Option<PathBuf> {
            match crate::storage::backup_bad_file(&path) {
                Ok(backup) => {
                    crate::log::log(format!(
                        "使用统计无法使用（{why}）：原文件已另存为 {}，本次从 0 开始统计",
                        backup.display()
                    ));
                    Some(path.clone())
                }
                Err(e) => {
                    crate::log::log(format!(
                        "使用统计无法使用（{why}），且另存备份失败（{e}）：本次不写盘，避免覆盖原文件"
                    ));
                    None
                }
            }
        };
        let (stats, persist_path) = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<DiskStats>(&text) {
                Ok(d) => (d, Some(path.clone())),
                Err(e) => (
                    DiskStats::default(),
                    backup_or_disable(format!("格式不对：{e}")),
                ),
            },
            // 第一次用还没有这个文件：正常，静默从 0 开始
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                (DiskStats::default(), Some(path.clone()))
            }
            Err(e) => (
                DiskStats::default(),
                backup_or_disable(format!("读取失败：{e}")),
            ),
        };
        Self::from_disk(stats, persist_path)
    }

    /// 当前的 (累计毫秒, 条数, 字数)
    pub fn summary(&self) -> (u64, u64, u64) {
        (
            self.total_ms.load(Ordering::Relaxed),
            self.count.load(Ordering::Relaxed),
            self.chars.load(Ordering::Relaxed),
        )
    }

    /// 记一次成功识别：累加录音时长、条数、字数，并立刻写盘
    pub fn record(&self, duration: Duration, chars: usize) {
        let ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        saturating_add(&self.total_ms, ms);
        saturating_add(&self.count, 1);
        saturating_add(&self.chars, u64::try_from(chars).unwrap_or(u64::MAX));
        self.persist();
    }

    fn persist(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let (total_ms, count, chars) = self.summary();
        let disk = DiskStats {
            total_ms,
            count,
            chars,
        };
        let json = match serde_json::to_string_pretty(&disk) {
            Ok(j) => j,
            Err(e) => {
                crate::log::log(format!("序列化使用统计失败：{e}"));
                return;
            }
        };
        if let Err(e) = crate::storage::atomic_write(path, json.as_bytes()) {
            // 写盘失败不能中断识别流程：内存里的统计照常更新，下次成功识别会再写
            crate::log::log(format!("保存使用统计失败（不影响识别）：{e}"));
        }
    }
}

/// 原子累加，溢出时停在 u64::MAX（正常用一辈子也到不了）
///
/// 注：`fetch_update` 在更新的 Rust 里被改名为 `try_update`（1.95 起），
/// 但项目 MSRV 是 1.92，这里保留旧名并屏蔽弃用提示。
#[allow(deprecated)]
fn saturating_add(cell: &AtomicU64, value: u64) {
    let _ = cell.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
        Some(cur.saturating_add(value))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// 每个单测用独立的临时目录，互不干扰，也绝不碰主人真实的统计文件
    fn test_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bbvoxi-stats-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn cleanup(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn record_accumulates_all_three_numbers() {
        let stats = Stats::memory();
        assert_eq!(stats.summary(), (0, 0, 0), "新建的统计必须从 0 开始");
        stats.record(Duration::from_millis(65_000), 10);
        stats.record(Duration::from_millis(1_500), 5);
        assert_eq!(
            stats.summary(),
            (66_500, 2, 15),
            "时长按毫秒累加（显示时再换算分钟）、条数每次 +1、字数累加"
        );
    }

    #[test]
    fn record_persists_and_survives_restart() {
        let dir = test_dir("persist");
        let path = dir.join("stats.json");
        {
            let stats = Stats::load_from(path.clone());
            stats.record(Duration::from_secs(120), 8);
            stats.record(Duration::from_secs(45), 3);
        }
        // 重新加载模拟重启程序
        let reloaded = Stats::load_from(path.clone());
        assert_eq!(reloaded.summary(), (165_000, 2, 11));
        assert!(path.exists(), "识别后统计文件必须真的写到磁盘");
        assert!(
            !dir.join(format!("stats.{}.tmp", std::process::id()))
                .exists(),
            "临时文件改名后不能残留"
        );
        cleanup(&dir);
    }

    #[test]
    fn missing_or_corrupt_file_starts_from_zero_without_errors() {
        let dir = test_dir("corrupt");
        let path = dir.join("stats.json");
        let missing = Stats::load_from(path.clone());
        assert_eq!(missing.summary(), (0, 0, 0), "没有统计文件时从 0 开始");

        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "{ 这不是合法 JSON").unwrap();
        let corrupt = Stats::load_from(path.clone());
        assert_eq!(
            corrupt.summary(),
            (0, 0, 0),
            "统计文件坏了也要从 0 开始，不能报错退出"
        );
        let backup = path.with_extension("json.bad");
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "{ 这不是合法 JSON",
            "坏统计文件必须先原样另存，才能允许后续写入覆盖原路径"
        );
        corrupt.record(Duration::from_secs(10), 2);
        let reloaded = Stats::load_from(path.clone());
        assert_eq!(reloaded.summary(), (10_000, 1, 2), "备份后新统计应正常保存");
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "{ 这不是合法 JSON",
            "后续写入不能破坏 .bad 备份"
        );
        cleanup(&dir);
    }

    #[test]
    fn memory_stats_do_not_touch_disk() {
        let stats = Stats::memory();
        stats.record(Duration::from_secs(10), 2);
        assert_eq!(stats.summary(), (10_000, 1, 2));
    }
}
