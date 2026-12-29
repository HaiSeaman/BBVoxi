//! 识别历史记录：保存每一次正式识别成功的时间、录音时长和文字。
//!
//! 单独存在配置目录下的 `history.json`（和 config.json / perf.json 同一个文件夹）：
//! - 不混进配置里：不会影响配置版本升级，也不会误触发设置窗的「有未保存改动」；
//! - 只记录正式使用（按住快捷键说话）成功识别出的文字；测试识别、Esc 取消不记
//!   （记账点在 `session::run_session` 里）；
//! - 最新的排最前面，最多留 [`MAX_ENTRIES`] 条，超过自动删最旧的，文件不会无限变大；
//! - 每次记录立刻写盘（和性能统计同一套思路：强杀/断电不丢数据）。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

/// 最多保留多少条历史记录（主人选的 500 条）
pub const MAX_ENTRIES: usize = 500;

/// 一条识别历史
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// 识别完成的本地时间：`YYYY-MM-DD HH:MM:SS`
    pub at: String,
    /// 本次按住说话的录音时长（毫秒）
    pub ms: u64,
    /// 识别出的文字
    pub text: String,
}

/// 落盘的完整结构（老文件缺字段/多余字段都能读）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Disk {
    entries: Vec<Entry>,
}

pub struct History {
    /// 最新在最前面。用 `Arc<Vec<_>>` 包着：界面每帧读只需要克隆一个指针，
    /// 不会每帧都把几百条文字复制一遍
    entries: RwLock<Arc<Vec<Entry>>>,
    /// 串行化「改内存 + 写盘」：会话线程记新记录、界面线程清空可能同时发生；
    /// 不串起来的话，先改内存的线程可能后写盘，把后发生的清空又写回旧记录。
    write_lock: Mutex<()>,
    /// 落盘路径；`None` = 只在内存里（单测用，不碰主人真实的历史文件）
    path: Option<PathBuf>,
    /// 内存里有没有尚未成功落盘的改动（后台写盘用）
    dirty: AtomicBool,
}

impl History {
    fn from_entries(mut entries: Vec<Entry>, path: Option<PathBuf>) -> Self {
        entries.truncate(MAX_ENTRIES);
        Self {
            entries: RwLock::new(Arc::new(entries)),
            write_lock: Mutex::new(()),
            path,
            dirty: AtomicBool::new(false),
        }
    }

    /// 只存在内存里的历史（单测用）
    #[cfg(test)]
    pub fn memory() -> Self {
        Self::from_entries(Vec::new(), None)
    }

    /// 从默认位置加载：`{配置目录}/BBVoxi/history.json`。
    /// 不存在 / 读不出来 / 内容坏了都从空列表开始，绝不拖累程序启动。
    pub fn load_default() -> Self {
        match crate::storage::data_dir() {
            Some(dir) => Self::load_from(dir.join("history.json")),
            None => Self::from_entries(Vec::new(), None),
        }
    }

    /// 从指定文件加载（单独抽出来便于单测）
    pub fn load_from(path: PathBuf) -> Self {
        let backup_or_disable = |why: String| -> Option<PathBuf> {
            match crate::storage::backup_bad_file(&path) {
                Ok(backup) => {
                    crate::log::log(format!(
                        "历史记录无法使用（{why}）：原文件已另存为 {}，本次按空历史启动",
                        backup.display()
                    ));
                    Some(path.clone())
                }
                Err(e) => {
                    crate::log::log(format!(
                        "历史记录无法使用（{why}），且另存备份失败（{e}）：本次不写盘，避免覆盖原文件"
                    ));
                    None
                }
            }
        };
        let (entries, persist_path) = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Disk>(&text) {
                Ok(disk) => (disk.entries, Some(path.clone())),
                Err(e) => (Vec::new(), backup_or_disable(format!("格式不对：{e}"))),
            },
            // 第一次用还没有这个文件：正常，静默从空开始
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Vec::new(), Some(path.clone())),
            Err(e) => (Vec::new(), backup_or_disable(format!("读取失败：{e}"))),
        };
        Self::from_entries(entries, persist_path)
    }

    /// 当前所有历史（最新在最前面）
    pub fn entries(&self) -> Arc<Vec<Entry>> {
        self.entries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 记一条历史：插到最前面、超过上限就删最旧的，并立刻写盘
    #[cfg(test)]
    pub fn record(&self, at: String, duration: Duration, text: String) {
        let _ = self.record_checked(at, duration, text);
    }

    /// 同 [`Self::record`]，但把写盘失败如实返回给调用方（会话线程据此提示主人）。
    #[allow(dead_code)]
    pub fn record_checked(
        &self,
        at: String,
        duration: Duration,
        text: String,
    ) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        let ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        // 整段「改内存 + 写盘」都串行，避免和清空交错后把旧记录写回磁盘
        let _write = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.insert_locked(Entry { at, ms, text });
        let result = self.persist();
        self.dirty.store(result.is_ok(), Ordering::Release);
        result
    }

    /// 只更新内存并标记“待写盘”，不在这里做磁盘 I/O。后台线程会调用 [`Self::flush_dirty`]。
    /// 返回是否真的插入了记录（空文本仍然不记）。
    pub fn record_queued(&self, at: String, duration: Duration, text: String) -> bool {
        if text.is_empty() {
            return false;
        }
        let ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        let _write = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.insert_locked(Entry { at, ms, text });
        self.dirty.store(true, Ordering::Release);
        true
    }

    /// 调用方必须持有 `write_lock`。
    fn insert_locked(&self, entry: Entry) {
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        let mut next = (**guard).clone();
        next.insert(0, entry);
        next.truncate(MAX_ENTRIES);
        *guard = Arc::new(next);
    }

    /// 把内存里尚未落盘的改动补写到磁盘（后台写线程与退出前收尾共用）。
    /// 写盘失败时保持 dirty，下次再试；成功返回时磁盘与内存一致。
    pub fn flush_dirty(&self) -> Result<(), String> {
        let _write = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        if !self.dirty.load(Ordering::Acquire) {
            return Ok(());
        }
        let result = self.persist();
        if result.is_ok() {
            self.dirty.store(false, Ordering::Release);
        }
        result
    }

    /// 清空全部历史并立刻写盘。写盘失败时把内存恢复原状并返回错误，
    /// 不能界面报“已清空”而磁盘上旧记录还在（重启又全回来）。
    pub fn clear(&self) -> Result<(), String> {
        let _write = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let was_dirty = self.dirty.load(Ordering::Acquire);
        let old = {
            let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
            let old = guard.clone();
            *guard = Arc::new(Vec::new());
            old
        };
        if let Err(e) = self.persist() {
            let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
            *guard = old;
            self.dirty.store(was_dirty, Ordering::Release);
            crate::log::log(format!("清空历史记录写盘失败，已保留内存中的原记录：{e}"));
            return Err(e);
        }
        self.dirty.store(false, Ordering::Release);
        Ok(())
    }

    /// 用备份里的条目整份替换历史记录并立刻写盘（云端恢复备份用）。
    /// 写盘失败时把内存恢复原状并返回错误，避免界面显示已恢复、磁盘还是旧记录。
    pub fn replace_all(&self, entries: Vec<Entry>) -> Result<(), String> {
        let _write = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let was_dirty = self.dirty.load(Ordering::Acquire);
        let mut next = entries;
        next.truncate(MAX_ENTRIES);
        let old = {
            let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *guard, Arc::new(next))
        };
        if let Err(e) = self.persist() {
            let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
            *guard = old;
            self.dirty.store(was_dirty, Ordering::Release);
            crate::log::log(format!("恢复历史记录写盘失败，已保留内存中的原记录：{e}"));
            return Err(e);
        }
        self.dirty.store(false, Ordering::Release);
        Ok(())
    }

    /// 写盘（调用方必须持有 `write_lock`，保证磁盘顺序与内存一致）
    fn persist(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let disk = Disk {
            entries: (*self.entries()).clone(),
        };
        let json = match serde_json::to_string_pretty(&disk) {
            Ok(j) => j,
            Err(e) => {
                crate::log::log(format!("序列化历史记录失败：{e}"));
                return Err(format!("序列化历史记录失败：{e}"));
            }
        };
        if let Err(e) = crate::storage::atomic_write(path, json.as_bytes()) {
            // 写盘失败不能中断识别流程：内存里的历史照常更新，下次记录会再写
            crate::log::log(format!("保存历史记录失败（不影响识别）：{e}"));
            return Err(format!("{e:#}"));
        }
        Ok(())
    }
}

/// 当前本地时间：(日期 `YYYY-MM-DD`, 完整 `YYYY-MM-DD HH:MM:SS`)
#[cfg(windows)]
fn local_now() -> (String, String) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    let date = format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay);
    let full = format!("{date} {:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond);
    (date, full)
}

/// 非 Windows 兜底（本项目只跑 Windows，这里只保证能编译）
#[cfg(not(windows))]
fn local_now() -> (String, String) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (format!("{secs}"), format!("{secs}"))
}

/// 识别完成时的本地时间戳（存进 `Entry::at`）
pub fn now_local_timestamp() -> String {
    local_now().1
}

/// 今天的本地日期（界面用来决定时间显示成「时:分:秒」还是带日期）
pub fn today_local() -> String {
    local_now().0
}

/// 列表里显示的时间：
/// - 今天：`时:分:秒`（如 `01:18:57`）
/// - 今年更早：`月-日 时:分`（如 `12-19 23:10`）
/// - 跨年：`年-月-日 时:分`
///
/// 格式不对（手改坏了 JSON）就原样显示，绝不因为切片越界 panic。
pub fn display_time(at: &str, today: &str) -> String {
    if at.len() < 19 || today.len() < 10 || !at.is_ascii() || !today.is_ascii() {
        return at.to_string();
    }
    let date = &at[..10];
    if date == &today[..10] {
        return at[11..19].to_string();
    }
    if date[..4] == today[..4] {
        return format!("{} {}", &at[5..10], &at[11..16]);
    }
    at[..16].to_string()
}

/// 耗时显示：不足 1 分钟显示秒（保留一位小数，如 `0.8s`）；更长显示 `X分YY秒`
pub fn display_duration(ms: u64) -> String {
    if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}分{:02}秒", secs / 60, secs % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::Barrier;

    fn test_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bbvoxi-history-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn cleanup(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn newest_entry_comes_first() {
        let history = History::memory();
        history.record(
            "2026-12-20 01:00:00".into(),
            Duration::from_millis(800),
            "第一句".into(),
        );
        history.record(
            "2026-12-20 01:01:00".into(),
            Duration::from_millis(900),
            "第二句".into(),
        );
        let list = history.entries();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].text, "第二句", "最新的必须排最前面");
        assert_eq!(list[0].ms, 900);
        assert_eq!(list[1].text, "第一句");
    }

    #[test]
    fn caps_at_five_hundred_and_drops_oldest() {
        let history = History::memory();
        for i in 0..(MAX_ENTRIES + 3) {
            history.record(
                format!("2026-12-20 01:00:{:02}", i % 60),
                Duration::from_millis(500),
                format!("第{i}条"),
            );
        }
        let list = history.entries();
        assert_eq!(list.len(), MAX_ENTRIES, "超过上限要自动截断");
        assert_eq!(
            list[0].text,
            format!("第{}条", MAX_ENTRIES + 2),
            "最新一条还在"
        );
        assert!(
            !list.iter().any(|e| e.text == "第0条"),
            "最旧的记录应该被删掉"
        );
    }

    #[test]
    fn persists_and_survives_restart_and_clear() {
        let dir = test_dir("persist");
        let path = dir.join("history.json");
        {
            let history = History::load_from(path.clone());
            history.record(
                "2026-12-20 01:00:00".into(),
                Duration::from_millis(800),
                "你好".into(),
            );
            history.record(
                "2026-12-20 01:01:00".into(),
                Duration::from_millis(1200),
                "世界".into(),
            );
        }
        let reloaded = History::load_from(path.clone());
        let list = reloaded.entries();
        assert_eq!(list.len(), 2, "重启后历史记录必须还在");
        assert_eq!(list[0].text, "世界");
        reloaded.clear().expect("清空写盘应成功");
        let after_clear = History::load_from(path.clone()).entries();
        assert!(after_clear.is_empty(), "清空后重启不能又冒出来");
        assert!(
            !dir.join(format!("history.{}.tmp", std::process::id()))
                .exists(),
            "临时文件不能残留"
        );
        cleanup(&dir);
    }

    #[test]
    fn missing_or_corrupt_file_starts_empty() {
        let dir = test_dir("corrupt");
        let path = dir.join("history.json");
        assert!(History::load_from(path.clone()).entries().is_empty());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "这不是 JSON").unwrap();
        assert!(
            History::load_from(path.clone()).entries().is_empty(),
            "文件坏了要从空列表开始，不能报错退出"
        );
        cleanup(&dir);
    }

    /// 清空时写盘失败：必须报错并把内存恢复原状，不能骗主人“已清空”。
    #[test]
    fn failed_clear_keeps_entries_in_memory_and_reports_error() {
        let dir = test_dir("clear_fail");
        let path = dir.join("history.json");
        let history = History::load_from(path.clone());
        history
            .record_checked(
                "2026-12-20 01:00:00".into(),
                Duration::from_millis(500),
                "不能丢的记录".into(),
            )
            .expect("首次写入应成功");
        // 先正常写入，再把文件路径换成同名目录，之后的清空写盘必然失败
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(&path).unwrap();
        assert_eq!(history.entries().len(), 1);
        assert!(
            history.clear().is_err(),
            "写盘失败必须把错误交给界面，绝不能报成功"
        );
        assert_eq!(
            history.entries().len(),
            1,
            "写盘失败后内存里的旧记录要恢复，界面不能显示成已清空"
        );
        cleanup(&dir);
    }

    /// 恢复备份：replace_all 整份替换内存并写盘；写盘失败要回滚内存并报错。
    #[test]
    fn replace_all_replaces_entries_and_rolls_back_on_failure() {
        let dir = test_dir("replace_all");
        let path = dir.join("history.json");
        let history = History::load_from(path.clone());
        history.record(
            "2026-12-20 01:00:00".into(),
            Duration::from_millis(500),
            "旧记录".into(),
        );
        let restored = vec![Entry {
            at: "2026-12-19 10:00:00".into(),
            ms: 900,
            text: "备份里的新记录".into(),
        }];
        history
            .replace_all(restored.clone())
            .expect("恢复历史写盘应成功");
        assert_eq!(history.entries().as_slice(), restored.as_slice());
        assert_eq!(
            History::load_from(path.clone()).entries().as_slice(),
            restored.as_slice(),
            "恢复后重启必须还是备份里的内容"
        );

        // 写盘失败（路径被同目录占据）：内存必须回滚到恢复前的内容
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(&path).unwrap();
        let err = history
            .replace_all(vec![Entry {
                at: "2026-12-21 00:00:00".into(),
                ms: 1,
                text: "不该生效".into(),
            }])
            .unwrap_err();
        assert!(!err.is_empty());
        assert_eq!(
            history.entries().as_slice(),
            restored.as_slice(),
            "写盘失败必须回滚，不能界面显示已恢复而内存是半截数据"
        );

        // 超过上限的备份条目会被截断
        let too_many: Vec<Entry> = (0..(MAX_ENTRIES + 5))
            .map(|i| Entry {
                at: "2026-12-20 00:00:00".into(),
                ms: 1,
                text: format!("第{i}条"),
            })
            .collect();
        let capped = History::memory();
        capped.replace_all(too_many).unwrap();
        assert_eq!(capped.entries().len(), MAX_ENTRIES);
        cleanup(&dir);
    }

    /// 已有历史文件损坏/读不出来：先另存 `.bad`，之后的新记录才能覆盖原路径，旧数据不丢。
    #[test]
    fn corrupt_history_is_backed_up_before_new_record() {
        let dir = test_dir("corrupt_backup");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.json");
        std::fs::write(&path, "不是 JSON 的历史").unwrap();
        let history = History::load_from(path.clone());
        assert!(history.entries().is_empty(), "坏文件按空历史启动");
        let backup = path.with_extension("json.bad");
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "不是 JSON 的历史",
            "原文件必须先原样另存为 .bad"
        );
        history
            .record_checked(
                "2026-12-20 01:00:00".into(),
                Duration::from_millis(500),
                "新记录".into(),
            )
            .expect("备份完成后可以正常写新历史");
        let reloaded = History::load_from(path);
        assert_eq!(reloaded.entries().len(), 1);
        assert_eq!(reloaded.entries()[0].text, "新记录");
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "不是 JSON 的历史",
            "新写入不能损坏 .bad 备份"
        );
        cleanup(&dir);
    }

    /// 写盘失败时 record_checked 必须把错误交给调用方（会话据此提示主人），不能假装保存成功。
    #[test]
    fn failed_record_reports_error() {
        let dir = test_dir("record_fail");
        let path = dir.join("history.json");
        let history = History::load_from(path.clone());
        history
            .record_checked(
                "2026-12-20 01:00:00".into(),
                Duration::from_millis(500),
                "第一条".into(),
            )
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(&path).unwrap();
        let result = history.record_checked(
            "2026-12-20 01:01:00".into(),
            Duration::from_millis(500),
            "第二条".into(),
        );
        assert!(result.is_err(), "写盘失败必须返回错误");
        assert_eq!(
            history.entries()[0].text,
            "第二条",
            "内存里仍保留刚记的内容"
        );
        cleanup(&dir);
    }

    #[test]
    fn empty_text_is_not_recorded() {
        let history = History::memory();
        history.record(
            "2026-12-20 01:00:00".into(),
            Duration::from_millis(100),
            String::new(),
        );
        assert!(history.entries().is_empty());
    }

    #[test]
    fn display_time_shows_clock_for_today_and_date_for_older() {
        let today = "2026-12-20";
        assert_eq!(display_time("2026-12-20 01:18:57", today), "01:18:57");
        assert_eq!(display_time("2026-12-19 23:10:05", today), "12-19 23:10");
        assert_eq!(
            display_time("2025-12-19 23:10:05", today),
            "2025-12-19 23:10"
        );
        // 手改成乱码也不能 panic
        assert_eq!(display_time("坏数据", today), "坏数据");
    }

    #[test]
    fn display_duration_formats_seconds_and_minutes() {
        assert_eq!(display_duration(800), "0.8s");
        assert_eq!(display_duration(0), "0.0s");
        assert_eq!(display_duration(59_900), "59.9s");
        assert_eq!(display_duration(60_000), "1分00秒");
        assert_eq!(display_duration(125_000), "2分05秒");
    }

    /// 识别线程记新记录、界面线程清空同时发生时：每次落盘顺序必须和内存一致，
    /// 不能出现"内存已清空、重启后旧记录又回来"的错位
    #[test]
    fn concurrent_record_and_clear_keep_disk_and_memory_in_sync() {
        let dir = test_dir("concurrent");
        let path = dir.join("history.json");
        let history = Arc::new(History::load_from(path.clone()));
        let mut threads = Vec::new();
        for t in 0..2 {
            let h = history.clone();
            threads.push(std::thread::spawn(move || {
                for i in 0..8 {
                    h.record(
                        format!("2026-12-20 01:00:{:02}", i),
                        Duration::from_millis(500),
                        format!("线程{t} 第{i}条"),
                    );
                }
            }));
        }
        {
            let h = history.clone();
            threads.push(std::thread::spawn(move || {
                for _ in 0..4 {
                    let _ = h.clear();
                    std::thread::yield_now();
                }
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
        let memory = history.entries();
        let disk = History::load_from(path.clone()).entries();
        assert_eq!(
            (*disk).clone(),
            (*memory).clone(),
            "磁盘上的历史必须和内存最后状态一致"
        );
        cleanup(&dir);
    }

    /// 延迟写盘：记录先在内存可见，flush 后才落盘；连续写入顺序和文本不丢。
    #[test]
    fn queued_records_flush_in_order_and_clear_does_not_resurrect() {
        let dir = test_dir("queued");
        let path = dir.join("history.json");
        let history = History::load_from(path.clone());
        assert!(history.record_queued(
            "2026-12-29 10:00:00".into(),
            Duration::from_secs(1),
            "第一句😀".into(),
        ));
        assert!(history.record_queued(
            "2026-12-29 10:00:01".into(),
            Duration::from_secs(1),
            "第二句𠮷".into(),
        ));
        assert!(!path.exists(), "只更新内存时不应该立刻写盘");
        let memory = history.entries();
        assert_eq!(memory.len(), 2);
        assert_eq!(memory[0].text, "第二句𠮷");
        history.flush_dirty().unwrap();
        let reloaded = History::load_from(path.clone());
        let entries = reloaded.entries();
        let texts: Vec<&str> = entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, vec!["第二句𠮷", "第一句😀"]);

        // 有待写盘记录时清空：随后的 flush 不能把已清掉的记录又写回来
        assert!(history.record_queued(
            "2026-12-29 10:00:02".into(),
            Duration::from_secs(1),
            "待清理".into(),
        ));
        history.clear().unwrap();
        history.flush_dirty().unwrap();
        assert!(History::load_from(path.clone()).entries().is_empty());

        // 用备份整份替换后，flush 也必须保持替换后的内容
        assert!(history.record_queued(
            "2026-12-29 10:00:03".into(),
            Duration::from_secs(1),
            "替换前".into(),
        ));
        history
            .replace_all(vec![Entry {
                at: "2026-12-29 11:00:00".into(),
                ms: 500,
                text: "恢复后的记录".into(),
            }])
            .unwrap();
        history.flush_dirty().unwrap();
        let reloaded = History::load_from(path.clone());
        assert_eq!(reloaded.entries().len(), 1);
        assert_eq!(reloaded.entries()[0].text, "恢复后的记录");
        cleanup(&dir);
    }

    fn disk_entries(path: &Path) -> Vec<Entry> {
        let text = std::fs::read_to_string(path).expect("历史文件应已落盘");
        let disk: Disk = serde_json::from_str(&text).expect("历史文件应为合法 JSON");
        disk.entries
    }

    /// 写盘失败后 dirty 必须保留：恢复正常写入条件并再次 flush，之前失败的数据要成功落盘。
    #[test]
    fn failed_flush_keeps_dirty_and_retries_until_persisted() {
        let dir = test_dir("flush_fail_retry");
        let path = dir.join("history.json");
        let history = History::load_from(path.clone());
        assert!(history.record_queued(
            "2026-12-29 12:00:00".into(),
            Duration::from_millis(750),
            "失败后重试的记录".into(),
        ));
        // 目标路径被同名目录占据：原子写改名必然失败
        std::fs::create_dir_all(&path).unwrap();
        let err = history.flush_dirty().expect_err("写盘失败必须返回错误");
        assert!(!err.is_empty());
        assert!(
            history.dirty.load(Ordering::Acquire),
            "写盘失败后 dirty 必须保持为 true"
        );
        assert!(
            !crate::storage::temp_path(&path).exists(),
            "失败后不能残留临时文件"
        );
        // 恢复正常写入条件，再次触发写盘
        std::fs::remove_dir(&path).unwrap();
        history.flush_dirty().expect("恢复条件后再次写盘应成功");
        assert!(
            !history.dirty.load(Ordering::Acquire),
            "成功落盘后 dirty 应清除"
        );
        let disk = disk_entries(&path);
        assert_eq!(disk.len(), 1);
        assert_eq!(disk[0].text, "失败后重试的记录");
        assert_eq!(disk[0].ms, 750);
        cleanup(&dir);
    }

    /// 后台写盘进行中并发加入新记录：最终内存与磁盘一致，新记录不能丢，
    /// 也不能被旧的写盘快照覆盖。
    #[test]
    fn concurrent_record_during_flush_keeps_new_record_and_matches_disk() {
        let dir = test_dir("record_during_flush");
        let path = dir.join("history.json");
        let history = Arc::new(History::load_from(path.clone()));
        for round in 0..8 {
            assert!(history.record_queued(
                format!("2026-12-29 13:00:{round:02}"),
                Duration::from_millis(400),
                format!("底稿{round}"),
            ));
            let barrier = Arc::new(Barrier::new(3));
            let flusher = {
                let h = Arc::clone(&history);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    h.flush_dirty().expect("后台写盘不应失败");
                })
            };
            let recorder = {
                let h = Arc::clone(&history);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    assert!(h.record_queued(
                        format!("2026-12-29 13:01:{round:02}"),
                        Duration::from_millis(500),
                        format!("新记录{round}"),
                    ));
                })
            };
            barrier.wait();
            flusher.join().unwrap();
            recorder.join().unwrap();
            history.flush_dirty().expect("收尾写盘应成功");
            let memory = history.entries();
            let disk = disk_entries(&path);
            assert_eq!(
                disk.as_slice(),
                memory.as_slice(),
                "第 {round} 轮内存与磁盘必须一致"
            );
            assert!(
                disk.iter().any(|e| e.text == format!("底稿{round}")),
                "第 {round} 轮底稿记录不能丢"
            );
            assert!(
                disk.iter().any(|e| e.text == format!("新记录{round}")),
                "第 {round} 轮并发加入的新记录不能丢"
            );
            history.clear().expect("清理本轮数据应成功");
        }
        cleanup(&dir);
    }

    /// 后台写盘进行中并发清空历史：最终必须保持清空，旧记录不能被后台写盘复活。
    #[test]
    fn concurrent_clear_during_flush_does_not_resurrect_entries() {
        let dir = test_dir("clear_during_flush");
        let path = dir.join("history.json");
        let history = Arc::new(History::load_from(path.clone()));
        for round in 0..8 {
            assert!(history.record_queued(
                format!("2026-12-29 13:10:{round:02}"),
                Duration::from_millis(500),
                format!("将被清空的记录{round}"),
            ));
            let barrier = Arc::new(Barrier::new(3));
            let flusher = {
                let h = Arc::clone(&history);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    h.flush_dirty().expect("后台写盘不应失败");
                })
            };
            let clearer = {
                let h = Arc::clone(&history);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    h.clear().expect("并发清空写盘应成功");
                })
            };
            barrier.wait();
            flusher.join().unwrap();
            clearer.join().unwrap();
            history.flush_dirty().expect("收尾写盘应成功");
            assert!(history.entries().is_empty(), "第 {round} 轮内存应已清空");
            assert!(
                disk_entries(&path).is_empty(),
                "第 {round} 轮旧记录不能复活到磁盘"
            );
        }
        cleanup(&dir);
    }

    /// 后台写盘进行中执行恢复替换：最终内存与磁盘都必须是恢复后的快照，
    /// 旧的写盘内容不能覆盖恢复结果。
    #[test]
    fn concurrent_replace_all_during_flush_keeps_restored_entries() {
        let dir = test_dir("replace_during_flush");
        let path = dir.join("history.json");
        let history = Arc::new(History::load_from(path.clone()));
        for round in 0..8 {
            assert!(history.record_queued(
                format!("2026-12-29 13:20:{round:02}"),
                Duration::from_millis(500),
                format!("替换前旧记录{round}"),
            ));
            let restored = vec![Entry {
                at: "2026-12-19 10:00:00".into(),
                ms: 900,
                text: format!("恢复后的记录{round}"),
            }];
            let barrier = Arc::new(Barrier::new(3));
            let flusher = {
                let h = Arc::clone(&history);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    h.flush_dirty().expect("后台写盘不应失败");
                })
            };
            let replacer = {
                let h = Arc::clone(&history);
                let b = Arc::clone(&barrier);
                let restored = restored.clone();
                std::thread::spawn(move || {
                    b.wait();
                    h.replace_all(restored).expect("并发恢复替换写盘应成功");
                })
            };
            barrier.wait();
            flusher.join().unwrap();
            replacer.join().unwrap();
            history.flush_dirty().expect("收尾写盘应成功");
            assert_eq!(
                history.entries().as_slice(),
                restored.as_slice(),
                "第 {round} 轮内存应为恢复内容"
            );
            assert_eq!(
                disk_entries(&path).as_slice(),
                restored.as_slice(),
                "第 {round} 轮磁盘应为恢复内容，旧写盘快照不能覆盖"
            );
        }
        cleanup(&dir);
    }

    /// 多线程连续并发记录：所有记录都必须保留，内存与磁盘最终一致。
    #[test]
    fn concurrent_queued_records_from_multiple_threads_all_persist() {
        let dir = test_dir("concurrent_records");
        let path = dir.join("history.json");
        let history = Arc::new(History::load_from(path.clone()));
        const THREADS: usize = 4;
        const PER_THREAD: usize = 30;
        let barrier = Arc::new(Barrier::new(THREADS));
        let mut handles = Vec::new();
        for t in 0..THREADS {
            let h = Arc::clone(&history);
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                for i in 0..PER_THREAD {
                    assert!(h.record_queued(
                        format!("2026-12-29 14:{:02}:{:02}", t, i),
                        Duration::from_millis(100 + i as u64),
                        format!("并发记录{t}-{i}"),
                    ));
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        history.flush_dirty().expect("多线程记录后写盘应成功");
        let memory = history.entries();
        let disk = disk_entries(&path);
        assert_eq!(
            disk.as_slice(),
            memory.as_slice(),
            "磁盘必须与内存最终状态一致"
        );
        assert_eq!(
            memory.len(),
            THREADS * PER_THREAD,
            "所有并发记录都应保留且不触发截断"
        );
        let mut texts: Vec<&str> = memory.iter().map(|e| e.text.as_str()).collect();
        texts.sort_unstable();
        texts.dedup();
        assert_eq!(
            texts.len(),
            THREADS * PER_THREAD,
            "并发记录不能互相覆盖丢失"
        );
        cleanup(&dir);
    }
}
