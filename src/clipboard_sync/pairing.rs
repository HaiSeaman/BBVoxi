// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! 官方 `libximep2p` 配对接口的薄封装。
//!
//! 配对协议（SPAKE2、方向分离确认、身份交换、动态码有效期）全部由官方库完成，
//! 这里只负责：解析用户输入、在独立后台线程等待、把取消标志传进去。
//!
//! 取消语义：显示端可以用 `StopHandle` 立刻打断等待；`xime_p2p::join` 没有取消参数，
//! 输入端按 2 秒小片反复调用官方 `join()`，每片之间检查取消标志，因此取消后最多
//! 约 2 秒线程就会退出；同时用 [`GatedPeerBook`] 拦住取消之后才完成的保存。
//! 切片只用于及时响应取消，设备发现、SPAKE2 与身份交换仍全部由官方 `join()` 执行。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use xime_p2p::{DisplaySession, Error, Identity, PairedPeer, PeerBook, PublicIdentity, StopHandle};

/// 输入端等待一个完整动态码有效期的上限（秒数与官方 `CODE_TTL` 一致）。
pub const AUTO_JOIN_TIMEOUT: Duration = xime_p2p::CODE_TTL;
/// 输入端每片官方 `join()` 的最长等待：决定「取消」后线程收尾的最长延迟。
const JOIN_SLICE: Duration = Duration::from_secs(2);
/// 显示端线程等的上限：比码有效期多 5 秒，`wait` 自己会先因过期返回。
const DISPLAY_WAIT_LIMIT: Duration = Duration::from_secs(xime_p2p::CODE_TTL.as_secs() + 5);

/// 配对结果。`Paired` 表示官方协议已完成且设备已写入设备表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairOutcome {
    Paired { name: String, did: String },
    Failed { reason: String, cancelled: bool },
}

/// 显示端任务句柄（由协调线程持有）。
pub struct DisplayJob {
    pub generation: u64,
    pub code: String,
    pub port: u16,
    pub started: Instant,
    pub stop: StopHandle,
    pub thread: JoinHandle<()>,
}

/// 输入端任务句柄（由协调线程持有）。
pub struct JoinJob {
    pub generation: u64,
    pub cancel: Arc<AtomicBool>,
    pub thread: JoinHandle<()>,
}

/// 把用户输入的 6 位码整理成纯 ASCII 数字：
/// 容忍半角/全角数字、空格、全角空格、连字符与制表符，其余字符一律拒绝。
pub fn normalize_code_input(raw: &str) -> Result<String, &'static str> {
    let mut digits = String::with_capacity(6);
    for ch in raw.chars() {
        match ch {
            '0'..='9' => digits.push(ch),
            '０'..='９' => {
                // 全角数字转半角：官方 join 只保留 ASCII 数字，不转换会被滤掉
                let d = (ch as u32 - '０' as u32) as u8 + b'0';
                digits.push(d as char);
            }
            c if c.is_whitespace() || c == '-' || c == '－' => {}
            _ => return Err("配对码只能包含 6 位数字（可带空格或连字符）"),
        }
    }
    if digits.len() != 6 {
        return Err("请输入手机显示的 6 位数字配对码（例如 482 719）");
    }
    Ok(digits)
}

/// 输入端专用设备表代理：一旦用户取消，就不允许后台线程把迟到的成功结果写进设备表。
struct GatedPeerBook {
    inner: Arc<dyn PeerBook>,
    cancelled: Arc<AtomicBool>,
}

impl PeerBook for GatedPeerBook {
    fn get(&self, did: &str) -> Option<PairedPeer> {
        self.inner.get(did)
    }

    fn by_x25519(&self, pub_x25519: &[u8; 32]) -> Option<PairedPeer> {
        self.inner.by_x25519(pub_x25519)
    }

    fn all(&self) -> Vec<PairedPeer> {
        self.inner.all()
    }

    fn upsert(&self, peer: PairedPeer) -> Result<(), Error> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(Error::Store("配对已取消，未保存设备".into()));
        }
        self.inner.upsert(peer)
    }

    fn remove(&self, did: &str) -> Result<bool, Error> {
        self.inner.remove(did)
    }

    fn set_last_addr(&self, did: &str, addr: &str) -> Result<(), Error> {
        self.inner.set_last_addr(did, addr)
    }

    fn set_last_seen(&self, did: &str, at: i64) -> Result<(), Error> {
        self.inner.set_last_seen(did, at)
    }
}

fn outcome_from_result(result: Result<PublicIdentity, Error>, cancelled: bool) -> PairOutcome {
    match result {
        Ok(public) => PairOutcome::Paired {
            name: public.name().to_string(),
            did: public.did().to_hex(),
        },
        Err(e) => PairOutcome::Failed {
            reason: e.user_hint(),
            cancelled,
        },
    }
}

/// 启动显示端会话：`DisplaySession::start` 在当前线程同步绑定端口，`wait` 放进后台线程。
pub fn spawn_display(
    generation: u64,
    identity: Arc<Identity>,
    peers: Arc<dyn PeerBook>,
    name: String,
    on_done: impl FnOnce(PairOutcome) + Send + 'static,
) -> Result<DisplayJob, String> {
    let started = Instant::now();
    let mut session = DisplaySession::start(identity, peers, name)
        .map_err(|e| format!("无法开始显示配对码：{}", e.user_hint()))?;
    let code = session.code_text();
    let port = session.local_port().unwrap_or(0);
    let stop = session.stop_handle();
    let stop_for_thread = stop.clone();
    let thread = std::thread::Builder::new()
        .name("bbvoxi-pair-display".into())
        .spawn(move || {
            let result = session.wait(DISPLAY_WAIT_LIMIT);
            let cancelled = stop_for_thread.is_cancelled();
            on_done(outcome_from_result(result, cancelled));
        })
        .map_err(|e| format!("无法启动配对等待线程：{e}"))?;
    Ok(DisplayJob {
        generation,
        code,
        port,
        started,
        stop,
        thread,
    })
}

/// 启动输入端会话：分片调用官方 `xime_p2p::join`（局域网自动发现 + SPAKE2 + 身份交换）。
///
/// 分片只为让「取消」在最多 [`JOIN_SLICE`] 内生效（官方 join 没有取消参数）；
/// 总等待上限仍是完整动态码有效期。非致命错误（如上一线程收尾暂时占着发现端口）
/// 会在下一片重试，直到成功、明确认证失败或超时。
pub fn spawn_join(
    generation: u64,
    identity: Arc<Identity>,
    peers: Arc<dyn PeerBook>,
    code: String,
    name: String,
    on_done: impl FnOnce(PairOutcome) + Send + 'static,
) -> Result<JoinJob, String> {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_for_thread = Arc::clone(&cancel);
    let gated: Arc<dyn PeerBook> = Arc::new(GatedPeerBook {
        inner: peers,
        cancelled: Arc::clone(&cancel),
    });
    let thread = std::thread::Builder::new()
        .name("bbvoxi-pair-join".into())
        .spawn(move || {
            let deadline = Instant::now() + AUTO_JOIN_TIMEOUT;
            let mut last_err: Option<Error> = None;
            loop {
                if cancel_for_thread.load(Ordering::SeqCst) {
                    break;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let slice = remaining.min(JOIN_SLICE);
                match xime_p2p::join(
                    Arc::clone(&identity),
                    Arc::clone(&gated),
                    &code,
                    name.clone(),
                    slice,
                ) {
                    Ok(public) => {
                        on_done(outcome_from_result(Ok(public), false));
                        return;
                    }
                    Err(e) => {
                        if cancel_for_thread.load(Ordering::SeqCst) {
                            last_err = Some(e);
                            break;
                        }
                        // 对端明确答复了配对协议（码错 / 过期 / 次数过多 / 忙碌 / 版本不符）
                        // 或设备表写入失败：重试没有意义，立即结束并显示真实原因。
                        let definitive = matches!(
                            e,
                            Error::AuthFailed
                                | Error::CodeExpired
                                | Error::TooManyAttempts
                                | Error::Busy
                                | Error::VersionMismatch { .. }
                                | Error::Identity(_)
                                | Error::Store(_)
                        );
                        let has_time = Instant::now() < deadline;
                        last_err = Some(e);
                        if definitive || !has_time {
                            break;
                        }
                        // 非致命（本片未发现设备 / 发现端口被上一线程短暂占用）：稍等再试，
                        // 避免端口绑定失败时高速空转。
                        std::thread::sleep(Duration::from_millis(120));
                    }
                }
            }
            let cancelled = cancel_for_thread.load(Ordering::SeqCst);
            let result = Err(last_err.unwrap_or_else(|| {
                Error::Internal(if cancelled {
                    "已取消配对".into()
                } else {
                    "未发现在线设备".into()
                })
            }));
            on_done(outcome_from_result(result, cancelled));
        })
        .map_err(|e| format!("无法启动配对线程：{e}"))?;
    Ok(JoinJob {
        generation,
        cancel,
        thread,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 配对码整理容忍空格连字符与全角数字() {
        assert_eq!(normalize_code_input("482 719").unwrap(), "482719");
        assert_eq!(normalize_code_input(" 482-719 ").unwrap(), "482719");
        assert_eq!(normalize_code_input("４８２　７１９").unwrap(), "482719");
    }

    #[test]
    fn 非法配对码被拒绝() {
        for bad in ["", "12345", "1234567", "12ab56", "482 719 0", "abc"] {
            assert!(normalize_code_input(bad).is_err(), "{bad:?} 不应通过");
        }
    }

    #[test]
    fn 取消后的设备表代理拒绝写入() {
        let dir = std::env::temp_dir().join(format!(
            "bbvoxi-pair-gate-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let book = Arc::new(
            crate::clipboard_sync::devices::FilePeerBook::open(dir.join("peers.json")).unwrap(),
        );
        let cancelled = Arc::new(AtomicBool::new(true));
        let gate = GatedPeerBook {
            inner: book.clone(),
            cancelled,
        };
        let id = Identity::generate().unwrap();
        let peer = PairedPeer::from_public(&id.public("手机"), None);
        assert!(gate.upsert(peer).is_err(), "取消后不得保存设备");
        assert!(book.all().is_empty());
    }
}
