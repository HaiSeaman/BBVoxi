// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! 剪贴板同步的纯逻辑：远端条目校验、Hash 计算与回声 / 重复抑制。
//!
//! 所有 Hash 都来自官方 `Profile::from_text`，不自己实现哈希算法。
//! 这里的逻辑不碰真实剪贴板，便于用单测钉住「不来回倒腾」和「重复复制仍能同步」。

use std::time::{Duration, Instant};

use xime_p2p::{Profile, ProfileType, MAX_PAYLOAD};

/// 同一次本地复制通常会触发多次 `WM_CLIPBOARDUPDATE`：短时间去重窗口。
pub const LOCAL_BURST_WINDOW: Duration = Duration::from_millis(300);
/// 远端写入后，即使剪贴板序号被剪贴板管理器改掉，这段时间内同内容仍认作自写回声。
pub const REMOTE_ECHO_WINDOW: Duration = Duration::from_millis(800);
/// 自写抑制的最长有效期。过期后用户再次复制相同内容必须照常发出去。
pub const REMOTE_WRITE_TTL: Duration = Duration::from_secs(2);
/// 连续两条远端条目 Hash 相同时的去重窗口。
pub const REMOTE_DUP_TTL: Duration = Duration::from_secs(2);

/// 官方帧 payload 上限内给 JSON 外壳与加密分片头尾留的余量（字节）。
/// 1 MiB 明文按 60 KiB 分片最多 18 段，每段只多 2 字节长度 + 16 字节标签，
/// 再加 `ClipboardSet` 的 `{"profile":…,"seq":N}` 外壳，512 字节绰绰有余。
const PROFILE_JSON_MARGIN: usize = 512;
const MAX_PROFILE_JSON_BYTES: usize = MAX_PAYLOAD as usize - PROFILE_JSON_MARGIN;

/// 与本机实际剪贴板变化有关的判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalAction {
    /// 真正的新本地复制，应提交给 Node 同步。
    Send,
    /// 本机刚写回远端内容触发的通知，不能反弹回手机。
    SuppressEcho,
    /// 同一次复制的连续重复通知，短时间内合并。
    SuppressBurst,
    /// 空文本不同步。
    IgnoreEmpty,
}

#[derive(Debug, Clone)]
struct RemoteWrite {
    hash: String,
    seq: u32,
    at: Instant,
    until: Instant,
}

/// 本地 / 远端回声与重复保护状态，归同步线程独占。
#[derive(Debug, Default)]
pub struct EchoGuard {
    last_local: Option<(String, Instant)>,
    remote_write: Option<RemoteWrite>,
    last_remote: Option<(String, Instant)>,
}

impl EchoGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录「刚把远端文本写进 Windows 剪贴板」。
    ///
    /// `seq` 是写入完成后的 `GetClipboardSequenceNumber()`：之后该序号触发的
    /// 剪贴板通知就是这次写入的回声，不是用户新复制的内容。
    pub fn note_remote_write(&mut self, hash: &str, seq: u32, now: Instant) {
        self.remote_write = Some(RemoteWrite {
            hash: hash.to_string(),
            seq,
            at: now,
            until: now + REMOTE_WRITE_TTL,
        });
    }

    /// 处理一次本地剪贴板通知（来自隐藏窗口线程）。
    ///
    /// 关键取舍：抑制只针对「自己写入产生的那次通知」和 300ms 内的连续通知；
    /// 抑制窗口过期后，即使用户再次复制完全相同的文本也照常返回 [`LocalAction::Send`]，
    /// 不会出现「重复复制同一句话同步失效」。
    pub fn on_local(&mut self, text: &str, seq: u32, now: Instant) -> LocalAction {
        if text.is_empty() {
            return LocalAction::IgnoreEmpty;
        }
        let hash = text_hash(text);

        if let Some(rw) = self.remote_write.take() {
            if now <= rw.until
                && rw.hash == hash
                && (rw.seq == seq || now.saturating_duration_since(rw.at) < REMOTE_ECHO_WINDOW)
            {
                // 序号相同 = 确认是我们自己刚写的那一次；序号变了但在极短窗口内
                // （剪贴板管理器改写 / 序号读取时序）仍按回声处理。
                self.remote_write = Some(rw);
                self.last_local = Some((hash, now));
                return LocalAction::SuppressEcho;
            }
            // 其它变化（或已过期）：旧的自写标记立即失效，继续按正常本地复制判断。
        }

        if let Some((last_hash, at)) = &self.last_local {
            if *last_hash == hash && now.saturating_duration_since(*at) < LOCAL_BURST_WINDOW {
                return LocalAction::SuppressBurst;
            }
        }
        self.last_local = Some((hash, now));
        LocalAction::Send
    }

    /// 连续两条远端条目 Hash 相同且在短窗口内时返回 `true`（应忽略）。
    ///
    /// 只和**上一条**远端条目比较，而不是保留最近若干条的集合：
    /// 手机快速「复制 A → 复制 B → 再复制 A」时，第二个 A 的前一条是 B，
    /// 必须正常同步；只有「A、A」这种连续重复才合并。当前剪贴板是否已是同一
    /// 内容另由系统剪贴板回读判断。
    pub fn remote_duplicate(&mut self, hash: &str, now: Instant) -> bool {
        if let Some((last_hash, at)) = &self.last_remote {
            if last_hash == hash && now.saturating_duration_since(*at) < REMOTE_DUP_TTL {
                return true;
            }
        }
        self.last_remote = Some((hash.to_string(), now));
        false
    }
}

/// 官方文本 Hash：`Profile::from_text` 的 SHA256(UTF-8(text)) 小写 hex。
pub fn text_hash(text: &str) -> String {
    Profile::from_text(text, None).hash
}

/// 序列化后的 Profile 是否装得进官方 1 MiB 帧上限。
pub fn profile_fits(profile: &Profile) -> bool {
    serde_json::to_vec(profile)
        .map(|json| json.len() <= MAX_PROFILE_JSON_BYTES)
        .unwrap_or(false)
}

/// 远端条目的校验结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteCheck {
    /// 合法纯文本，可写入本机剪贴板。
    Accept { text: String, hash: String },
    /// 来源是本机 did，属于反射 / 回环，静默忽略。
    IgnoreEcho,
    /// 非法或不符合协议限制，忽略并记录原因（不打印正文）。
    Reject(&'static str),
}

/// 校验一条 `Event::Clipboard(Profile)`：只收纯文本、大小合法、Hash 对得上。
pub fn check_remote(profile: &Profile, local_did: &str) -> RemoteCheck {
    if profile.r#type != ProfileType::Text {
        return RemoteCheck::Reject("不是纯文本类型");
    }
    if profile.has_data || profile.data.is_some() {
        return RemoteCheck::Reject("带有附件数据（本版只同步纯文本）");
    }
    if profile.source.as_deref() == Some(local_did) {
        return RemoteCheck::IgnoreEcho;
    }
    if profile.text.is_empty() {
        return RemoteCheck::Reject("文本为空");
    }
    if profile.text.len() > MAX_PAYLOAD as usize {
        return RemoteCheck::Reject("文本超过官方帧大小上限");
    }
    if !profile_fits(profile) {
        return RemoteCheck::Reject("序列化后超过官方帧大小上限");
    }
    let expected = text_hash(&profile.text);
    if !profile.hash.is_empty() && !profile.hash.eq_ignore_ascii_case(&expected) {
        return RemoteCheck::Reject("Hash 与文本不一致");
    }
    RemoteCheck::Accept {
        text: profile.text.clone(),
        hash: expected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 官方_hash_与官方构造函数一致() {
        for text in ["hello", "你好", "带 Emoji 😀 和换行\n第二行", ""] {
            let official = Profile::from_text(text, None).hash;
            assert_eq!(text_hash(text), official);
        }
    }

    #[test]
    fn 自己写回剪贴板触发的通知被抑制() {
        let t = Instant::now();
        let mut guard = EchoGuard::new();
        let hash = text_hash("手机复制的内容");
        guard.note_remote_write(&hash, 42, t);

        // 序号一致：正是我们刚写的那次
        assert_eq!(
            guard.on_local("手机复制的内容", 42, t + Duration::from_millis(20)),
            LocalAction::SuppressEcho
        );
        // 序号被剪贴板管理器改写，但仍在极短回声窗口内，同内容也不能反弹
        assert_eq!(
            guard.on_local("手机复制的内容", 43, t + Duration::from_millis(200)),
            LocalAction::SuppressEcho
        );
    }

    #[test]
    fn 用户稍后再次复制相同内容仍会同步() {
        let t = Instant::now();
        let mut guard = EchoGuard::new();
        let hash = text_hash("同一句话");
        guard.note_remote_write(&hash, 1, t);
        assert_eq!(
            guard.on_local("同一句话", 1, t + Duration::from_millis(10)),
            LocalAction::SuppressEcho
        );
        // 超过自写抑制 TTL 后：正常本地复制，必须 Send（回归：不能长时间忽略重复文本）
        assert_eq!(
            guard.on_local(
                "同一句话",
                2,
                t + REMOTE_WRITE_TTL + Duration::from_millis(1)
            ),
            LocalAction::Send
        );
        // 再复制一次相同内容（距上次已过防抖窗口）仍然 Send
        assert_eq!(
            guard.on_local("同一句话", 3, t + REMOTE_WRITE_TTL + Duration::from_secs(1)),
            LocalAction::Send
        );
    }

    #[test]
    fn 同一次复制的高频重复通知被短时间去重() {
        let t = Instant::now();
        let mut guard = EchoGuard::new();
        assert_eq!(guard.on_local("新复制", 5, t), LocalAction::Send);
        assert_eq!(
            guard.on_local("新复制", 6, t + Duration::from_millis(50)),
            LocalAction::SuppressBurst
        );
        assert_eq!(
            guard.on_local("新复制", 7, t + Duration::from_millis(150)),
            LocalAction::SuppressBurst
        );
        // 超过 300ms 防抖窗口后用户再次复制同一内容 → 仍然发出
        assert_eq!(
            guard.on_local(
                "新复制",
                8,
                t + LOCAL_BURST_WINDOW + Duration::from_millis(1)
            ),
            LocalAction::Send
        );
    }

    #[test]
    fn 连续复制不同内容都会发出且空文本忽略() {
        let t = Instant::now();
        let mut guard = EchoGuard::new();
        assert_eq!(guard.on_local("", 1, t), LocalAction::IgnoreEmpty);
        assert_eq!(guard.on_local("第一段", 2, t), LocalAction::Send);
        assert_eq!(
            guard.on_local("第二段", 3, t + Duration::from_millis(10)),
            LocalAction::Send
        );
        // 切回第一段也是新变化，必须同步
        assert_eq!(
            guard.on_local("第一段", 4, t + Duration::from_millis(20)),
            LocalAction::Send
        );
    }

    #[test]
    fn 远端重复_hash_在短窗口内只处理一次() {
        let t = Instant::now();
        let mut guard = EchoGuard::new();
        let a = text_hash("远端内容 A");
        let b = text_hash("远端内容 B");
        assert!(!guard.remote_duplicate(&a, t));
        assert!(guard.remote_duplicate(&a, t + Duration::from_millis(500)));
        assert!(!guard.remote_duplicate(&a, t + REMOTE_DUP_TTL));

        // A → B → A：即使前后都在 2 秒内，也必须依次处理（不能把第二个 A 当重复丢掉）
        let t2 = t + Duration::from_secs(10);
        let mut guard = EchoGuard::new();
        assert!(!guard.remote_duplicate(&a, t2));
        assert!(!guard.remote_duplicate(&b, t2 + Duration::from_millis(100)));
        assert!(!guard.remote_duplicate(&a, t2 + Duration::from_millis(200)));
        // 紧接着的 A、A 才去重
        assert!(guard.remote_duplicate(&a, t2 + Duration::from_millis(300)));
    }

    fn profile(text: &str) -> Profile {
        Profile::from_text(text, Some("手机did".to_string()))
    }

    #[test]
    fn 只接受合法纯文本条目() {
        let p = profile("你好，世界 😀");
        assert_eq!(
            check_remote(&p, "本机did"),
            RemoteCheck::Accept {
                text: p.text.clone(),
                hash: p.hash.clone()
            }
        );

        let mut image = p.clone();
        image.r#type = ProfileType::Image;
        assert!(matches!(
            check_remote(&image, "本机did"),
            RemoteCheck::Reject(_)
        ));

        let mut attachment = p.clone();
        attachment.has_data = true;
        assert!(matches!(
            check_remote(&attachment, "本机did"),
            RemoteCheck::Reject(_)
        ));

        let mut empty = Profile::from_text("", Some("手机did".into()));
        empty.hash = text_hash("");
        assert!(matches!(
            check_remote(&empty, "本机did"),
            RemoteCheck::Reject(_)
        ));

        let mut bad_hash = p.clone();
        bad_hash.hash = "00".repeat(32);
        assert!(matches!(
            check_remote(&bad_hash, "本机did"),
            RemoteCheck::Reject(_)
        ));

        // 旧版可能留空 hash：按官方算法补算后接受
        let mut legacy = p.clone();
        legacy.hash.clear();
        assert!(matches!(
            check_remote(&legacy, "本机did"),
            RemoteCheck::Accept { .. }
        ));

        // 来源是本机 did → 回环，静默忽略
        let mut loopback = p.clone();
        loopback.source = Some("本机did".into());
        assert_eq!(check_remote(&loopback, "本机did"), RemoteCheck::IgnoreEcho);
    }

    #[test]
    fn 超过官方上限的文本被拒绝() {
        let huge = "a".repeat(MAX_PAYLOAD as usize + 1);
        let p = Profile::from_text(huge, None);
        assert!(matches!(
            check_remote(&p, "本机did"),
            RemoteCheck::Reject(_)
        ));
        // JSON 转义后膨胀（控制字符 ×6）也要按序列化大小拒绝
        let escaped = "\u{0001}".repeat(MAX_PAYLOAD as usize / 6 + 100);
        let p = Profile::from_text(escaped, None);
        assert!(!profile_fits(&p));
        assert!(matches!(
            check_remote(&p, "本机did"),
            RemoteCheck::Reject(_)
        ));
    }

    #[test]
    fn 正常文本在帧限制内() {
        let p = Profile::from_text("普通剪贴板文本\n第二行", Some("本机did".into()));
        assert!(profile_fits(&p));
    }
}
