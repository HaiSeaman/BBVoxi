// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! 同步引擎写回剪贴板的共享回声登记表（P2P 与 WebDAV 两条渠道共用）。
//!
//! 为什么需要它：局域网 P2P 与 WebDAV 云端同步同时开启时，两者各有自己的剪贴板
//! 监听线程。WebDAV 引擎把远端内容写进 Windows 剪贴板后，P2P 监听线程会收到通知；
//! 没有共享登记的话，P2P 会把它当成「本地新复制」又通过局域网发回手机（重复同步）。
//! 反过来 P2P 写回的内容也不能被 WebDAV 再上传一遍。
//!
//! 用法（两个引擎都按同一套规矩）：
//! 1. 任一方把同步来的内容写回剪贴板成功后，调用 [`note_engine_write`] 登记 hash 与剪贴板序号；
//! 2. 任一方收到本地剪贴板通知时，先用 [`is_engine_echo`] 查一下：命中就跳过本次上行同步。
//!
//! 只保留极短时间窗口（3 秒）内的记录，窗口过期后用户再次复制相同内容仍会正常同步。

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 登记最长保留时间
pub const ENGINE_ECHO_TTL: Duration = Duration::from_secs(3);
/// 剪贴板管理器可能改写序号，极短窗口内同 hash 仍按回声处理
pub const ENGINE_ECHO_SEQ_SLACK: Duration = Duration::from_millis(800);

#[derive(Debug, Clone)]
struct Entry {
    hash: String,
    seq: u32,
    at: Instant,
}

fn entries() -> &'static Mutex<Vec<Entry>> {
    static ENTRIES: OnceLock<Mutex<Vec<Entry>>> = OnceLock::new();
    ENTRIES.get_or_init(|| Mutex::new(Vec::new()))
}

fn prune(list: &mut Vec<Entry>, now: Instant) {
    list.retain(|e| now.saturating_duration_since(e.at) < ENGINE_ECHO_TTL);
}

/// 登记「同步引擎刚把某内容写回剪贴板」。`hash` 是内容指纹（文本 SHA256 / 图片 SHA256），
/// `seq` 是写入后的 `GetClipboardSequenceNumber()`。
pub fn note_engine_write(hash: &str, seq: u32) {
    if hash.is_empty() {
        return;
    }
    let now = Instant::now();
    let mut list = entries().lock().unwrap_or_else(|e| e.into_inner());
    prune(&mut list, now);
    list.push(Entry {
        hash: hash.to_ascii_lowercase(),
        seq,
        at: now,
    });
}

/// 这次本地剪贴板通知是不是某个同步引擎刚写回的回声（P2P 或 WebDAV 都算）。
pub fn is_engine_echo(hash: &str, seq: u32, now: Instant) -> bool {
    if hash.is_empty() {
        return false;
    }
    let mut list = entries().lock().unwrap_or_else(|e| e.into_inner());
    echo_matches(&mut list, hash, seq, now)
}

/// 纯逻辑：在给定登记表里按 hash/序号/时间窗口判断是否为回声（抽出来便于单测不污染全局表）。
fn echo_matches(list: &mut Vec<Entry>, hash: &str, seq: u32, now: Instant) -> bool {
    let hash = hash.to_ascii_lowercase();
    prune(list, now);
    list.iter().any(|e| {
        e.hash == hash
            && (e.seq == seq || now.saturating_duration_since(e.at) < ENGINE_ECHO_SEQ_SLACK)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_hash() -> String {
        format!("test-{}-{}", std::process::id(), uuid::Uuid::new_v4())
    }

    #[test]
    fn 登记后同_hash_与序号被识别为回声_不同内容不受影响() {
        let h = unique_hash();
        let other = unique_hash();
        note_engine_write(&h, 100);
        let now = Instant::now();
        assert!(is_engine_echo(&h, 100, now));
        // 剪贴板管理器改写序号但仍在极短窗口内：同 hash 仍判回声
        assert!(is_engine_echo(&h, 101, now));
        // 大小写不敏感
        assert!(is_engine_echo(&h.to_ascii_uppercase(), 100, now));
        // 不同内容不误伤
        assert!(!is_engine_echo(&other, 100, now));
        assert!(!is_engine_echo("", 100, now));
    }

    #[test]
    fn 窗口过期后同内容再次复制不再判成回声() {
        let h = unique_hash();
        // 用独立登记表验证过期逻辑，避免用未来时间裁剪全局表干扰并行测试
        let mut list = vec![Entry {
            hash: h.clone(),
            seq: 55,
            at: Instant::now(),
        }];
        let future = Instant::now() + ENGINE_ECHO_TTL + Duration::from_millis(1);
        assert!(
            !echo_matches(&mut list, &h, 56, future),
            "过期后必须放行用户的新复制"
        );
    }
}
