// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! WebDAV 剪贴板双向同步的纯决策逻辑（不碰网络、磁盘与真实剪贴板）。
//!
//! 负责回声抑制、短时防抖与重复内容过滤，保证「本地复制 → 上传 → 拉取 → 写回」
//! 不会形成无限循环；多设备同时修改时以「远端 hash 是否变化」为判断依据。
//!
//! 与 Xime Android 端 `ClipboardSyncBridge` 语义一致：
//! - 本地剪贴板变化：hash 与自己刚写回/刚同步的内容相同 → 视为回声跳过；300ms 内重复通知合并
//! - 远端条目：与当前本地内容相同 / 自己刚写回 / 上一条远端内容相同 → 跳过
//! - 写回本地后记录 hash 与剪贴板序号，后续同 hash 通知按回声抑制

use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::protocol::{text_hash, WireProfile};

/// 同一次本地复制触发的多次剪贴板通知合并窗口（与 P2P 一致）
pub const LOCAL_BURST_WINDOW: Duration = Duration::from_millis(300);
/// 自己写回剪贴板后，同内容通知按回声抑制的最长时间（与 P2P 一致）
pub const SELF_WRITE_TTL: Duration = Duration::from_secs(2);

/// 从本地剪贴板读到的待同步内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalClip {
    Text(String),
    /// 图片：`bytes` 为图片原始内容（位图来源已无损转成 PNG；复制图片文件时保留原格式），
    /// `ext` 为不含点的扩展名（png / jpg / gif / webp / bmp）
    Image {
        bytes: Vec<u8>,
        ext: String,
        hash: String,
    },
}

impl LocalClip {
    pub fn text(text: impl Into<String>) -> Self {
        LocalClip::Text(text.into())
    }

    /// PNG 图片快捷构造（测试用）
    #[cfg(test)]
    pub fn image(png_bytes: Vec<u8>) -> Self {
        Self::image_with_ext(png_bytes, "png")
    }

    pub fn image_with_ext(bytes: Vec<u8>, ext: &str) -> Self {
        let hash = sha256_hex(&bytes);
        LocalClip::Image {
            bytes,
            ext: ext.trim_start_matches('.').to_ascii_lowercase(),
            hash,
        }
    }

    pub fn kind(&self) -> super::state::ContentKind {
        match self {
            LocalClip::Text(_) => super::state::ContentKind::Text,
            LocalClip::Image { .. } => super::state::ContentKind::Image,
        }
    }

    /// 内容指纹（文本 = SHA256(UTF-8)，图片 = SHA256(字节)）。
    pub fn hash(&self) -> String {
        match self {
            LocalClip::Text(text) => text_hash(text),
            LocalClip::Image { hash, .. } => hash.clone(),
        }
    }

    /// 转成上传用的 wire Profile（图片附件名 `<hash>.<ext>`，与 Xime 内容寻址一致）。
    pub fn to_wire(&self, source: Option<&str>) -> (WireProfile, Option<Vec<u8>>) {
        match self {
            LocalClip::Text(text) => (WireProfile::text(text.clone(), source), None),
            LocalClip::Image { bytes, ext, .. } => {
                (WireProfile::image(bytes, ext, source), Some(bytes.clone()))
            }
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 自动同步的类型开关。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncOptions {
    pub sync_text: bool,
    pub sync_image: bool,
}

/// 本地变化判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalDecision {
    Upload,
    Skip(SkipReason),
}

/// 远端条目判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteDecision {
    Apply,
    Skip(SkipReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// 文本为空/纯空白
    Empty,
    /// 该类型在设置里关闭
    TypeDisabled,
    /// 自己刚写回剪贴板产生的通知（回声）
    SelfEcho,
    /// 同一次复制的连续通知（防抖）
    Burst,
    /// 远端条目与当前本地剪贴板内容相同
    LocalSame,
    /// 远端条目与上一条处理过的远端内容相同（服务器不支持 ETag 时防止反复写回）
    RemoteUnchanged,
}

/// 已从远端下载并校验过的候选条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCandidate {
    pub kind: super::state::ContentKind,
    /// 内容指纹（文本由文本计算，图片由附件字节计算/已校验）
    pub hash: String,
    pub text: Option<String>,
    /// 图片原图字节（写入剪贴板用）
    pub attachment: Option<Vec<u8>>,
}

/// 同步核心状态机：独占于引擎线程，单测可独立驱动。
#[derive(Debug, Default)]
pub struct SyncCore {
    last_local: Option<(String, Instant)>,
    self_written: Option<(String, Instant)>,
    last_remote_hash: Option<String>,
}

impl SyncCore {
    pub fn new() -> Self {
        Self::default()
    }

    /// 本地剪贴板出现新内容时调用，判定是否应该上传。
    pub fn decide_local(
        &mut self,
        clip: &LocalClip,
        opts: SyncOptions,
        now: Instant,
    ) -> LocalDecision {
        if let LocalClip::Text(text) = clip {
            if text.trim().is_empty() {
                return LocalDecision::Skip(SkipReason::Empty);
            }
        }
        match clip.kind() {
            super::state::ContentKind::Text if !opts.sync_text => {
                return LocalDecision::Skip(SkipReason::TypeDisabled);
            }
            super::state::ContentKind::Image if !opts.sync_image => {
                return LocalDecision::Skip(SkipReason::TypeDisabled);
            }
            _ => {}
        }
        let hash = clip.hash();
        if let Some((self_hash, at)) = &self.self_written {
            if *self_hash == hash && now.saturating_duration_since(*at) < SELF_WRITE_TTL {
                // 自己刚写回的内容：不反弹上传。即使剪贴板管理器把序号改了，
                // 极短窗口内同 hash 仍按回声处理（与 P2P EchoGuard 一致）。
                self.last_local = Some((hash, now));
                return LocalDecision::Skip(SkipReason::SelfEcho);
            }
        }
        if let Some((last_hash, at)) = &self.last_local {
            if *last_hash == hash && now.saturating_duration_since(*at) < LOCAL_BURST_WINDOW {
                return LocalDecision::Skip(SkipReason::Burst);
            }
        }
        self.last_local = Some((hash, now));
        LocalDecision::Upload
    }

    /// 决定一条远端条目是否要写回本地剪贴板。
    ///
    /// `local_current_hash` 是当前本地剪贴板内容的 hash（文本或图片，读不到传 None）。
    /// 无论 Apply 还是 Skip，调用方处理完后都应调用 [`Self::finish_remote`] 记录该远端 hash。
    pub fn decide_remote(
        &mut self,
        candidate: &RemoteCandidate,
        opts: SyncOptions,
        local_current_hash: Option<&str>,
        now: Instant,
    ) -> RemoteDecision {
        match candidate.kind {
            super::state::ContentKind::Text if !opts.sync_text => {
                return RemoteDecision::Skip(SkipReason::TypeDisabled);
            }
            super::state::ContentKind::Image if !opts.sync_image => {
                return RemoteDecision::Skip(SkipReason::TypeDisabled);
            }
            _ => {}
        }
        if self.last_remote_hash.as_deref() == Some(candidate.hash.as_str()) {
            return RemoteDecision::Skip(SkipReason::RemoteUnchanged);
        }
        if let Some((self_hash, at)) = &self.self_written {
            if *self_hash == candidate.hash && now.saturating_duration_since(*at) < SELF_WRITE_TTL {
                return RemoteDecision::Skip(SkipReason::SelfEcho);
            }
        }
        if local_current_hash == Some(candidate.hash.as_str()) {
            return RemoteDecision::Skip(SkipReason::LocalSame);
        }
        RemoteDecision::Apply
    }

    /// 记录一条远端条目已处理完（无论写入成功或被跳过）。
    pub fn finish_remote(&mut self, hash: &str) {
        self.last_remote_hash = Some(hash.to_string());
    }

    /// 记录本机刚成功上传的内容 hash：随后拉取到同一条内容时不再写回本地剪贴板
    /// （降低对服务器 ETag 与「当前剪贴板能否被读取」的依赖，也覆盖复制图片文件场景）。
    pub fn note_uploaded(&mut self, hash: &str) {
        self.last_remote_hash = Some(hash.to_string());
    }

    /// 记录「引擎刚把远端内容写进本地剪贴板」。
    pub fn mark_remote_written(&mut self, hash: &str, now: Instant) {
        self.mark_self_written(hash, now);
        self.last_remote_hash = Some(hash.to_string());
    }

    /// 登记一段「同步引擎自己写进剪贴板」的内容 hash（不影响远端已处理指纹）。
    ///
    /// 用于图片格式转换场景：远端 JPEG/WebP 写回 Windows 剪贴板时会被无损转成 PNG，
    /// 剪贴板里的字节 hash 与远端附件 hash 不同；把转换后的实际剪贴板 hash 也登记为
    /// 自写回声，监听线程收到通知时才不会把它当成新的本地图片再上传一遍。
    pub fn mark_self_written(&mut self, hash: &str, now: Instant) {
        self.self_written = Some((hash.to_string(), now));
        self.last_local = Some((hash.to_string(), now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts_all() -> SyncOptions {
        SyncOptions {
            sync_text: true,
            sync_image: true,
        }
    }

    fn text_candidate(text: &str) -> RemoteCandidate {
        let hash = text_hash(text);
        RemoteCandidate {
            kind: super::super::state::ContentKind::Text,
            hash,
            text: Some(text.to_string()),
            attachment: None,
        }
    }

    #[test]
    fn 本地新复制上传_重复通知防抖_稍后同内容再复制仍上传() {
        let t = Instant::now();
        let mut core = SyncCore::new();
        let clip = LocalClip::text("你好");
        assert_eq!(
            core.decide_local(&clip, opts_all(), t),
            LocalDecision::Upload
        );
        // 同一次复制的第二次通知（50ms 后）被合并
        assert_eq!(
            core.decide_local(&clip, opts_all(), t + Duration::from_millis(50)),
            LocalDecision::Skip(SkipReason::Burst)
        );
        // 超过防抖窗口，用户再复制同一段内容仍应上传
        assert_eq!(
            core.decide_local(
                &clip,
                opts_all(),
                t + LOCAL_BURST_WINDOW + Duration::from_millis(1)
            ),
            LocalDecision::Upload
        );
    }

    #[test]
    fn 空文本与关闭的类型不上传() {
        let t = Instant::now();
        let mut core = SyncCore::new();
        assert_eq!(
            core.decide_local(&LocalClip::text(""), opts_all(), t),
            LocalDecision::Skip(SkipReason::Empty)
        );
        assert_eq!(
            core.decide_local(&LocalClip::text("   \n"), opts_all(), t),
            LocalDecision::Skip(SkipReason::Empty)
        );
        assert_eq!(
            core.decide_local(
                &LocalClip::image(vec![1, 2, 3, 4, 5, 6, 7, 8]),
                SyncOptions {
                    sync_text: true,
                    sync_image: false
                },
                t
            ),
            LocalDecision::Skip(SkipReason::TypeDisabled)
        );
        assert_eq!(
            core.decide_local(
                &LocalClip::text("hi"),
                SyncOptions {
                    sync_text: false,
                    sync_image: true
                },
                t
            ),
            LocalDecision::Skip(SkipReason::TypeDisabled)
        );
    }

    #[test]
    fn 自己写回剪贴板触发的通知是回声不上传_窗口过期后可再上传() {
        let t = Instant::now();
        let mut core = SyncCore::new();
        let text = "手机复制来的文字";
        let hash = text_hash(text);
        core.mark_remote_written(&hash, t);
        // 刚写完剪贴板立刻收到通知：是回声，不上传
        assert_eq!(
            core.decide_local(
                &LocalClip::text(text),
                opts_all(),
                t + Duration::from_millis(10)
            ),
            LocalDecision::Skip(SkipReason::SelfEcho)
        );
        // 剪贴板管理器延迟触发通知，但仍在极短窗口内：同内容仍是回声
        assert_eq!(
            core.decide_local(
                &LocalClip::text(text),
                opts_all(),
                t + Duration::from_millis(200)
            ),
            LocalDecision::Skip(SkipReason::SelfEcho)
        );
        // 超过 TTL 后用户再复制相同内容：必须正常上传（不能一直误判回声）
        assert_eq!(
            core.decide_local(
                &LocalClip::text(text),
                opts_all(),
                t + SELF_WRITE_TTL + Duration::from_millis(1)
            ),
            LocalDecision::Upload
        );
    }

    #[test]
    fn 远端条目与本地相同或自己刚写回时跳过_不同内容则应用() {
        let t = Instant::now();
        let mut core = SyncCore::new();
        let cand = text_candidate("远端内容");
        // 本地当前已经是同一内容 → 跳过
        assert_eq!(
            core.decide_remote(&cand, opts_all(), Some(cand.hash.as_str()), t),
            RemoteDecision::Skip(SkipReason::LocalSame)
        );
        core.finish_remote(&cand.hash);
        // 上一条处理过的远端内容再次出现（服务器不支持 ETag）→ 跳过
        assert_eq!(
            core.decide_remote(&cand, opts_all(), None, t),
            RemoteDecision::Skip(SkipReason::RemoteUnchanged)
        );

        let other = text_candidate("另一条");
        assert_eq!(
            core.decide_remote(&other, opts_all(), Some("不同hash"), t),
            RemoteDecision::Apply
        );
        core.finish_remote(&other.hash);
        assert_eq!(core.last_remote_hash.as_deref(), Some(other.hash.as_str()));
    }

    #[test]
    fn 类型开关关闭时远端条目不写回() {
        let t = Instant::now();
        let mut core = SyncCore::new();
        let cand = text_candidate("远端内容");
        assert_eq!(
            core.decide_remote(
                &cand,
                SyncOptions {
                    sync_text: false,
                    sync_image: true
                },
                None,
                t
            ),
            RemoteDecision::Skip(SkipReason::TypeDisabled)
        );
    }

    #[test]
    fn 复制图片文件保留原始格式与字节_上传后不再反写回本地() {
        let jpg_like = vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 4, 5, 6, 7, 8];
        let clip = LocalClip::image_with_ext(jpg_like.clone(), ".JPG");
        let (profile, attachment) = clip.to_wire(Some("bbvoxi-windows"));
        assert_eq!(profile.kind, "image");
        assert!(profile.has_data);
        assert_eq!(profile.text, "");
        assert_eq!(profile.hash, sha256_hex(&jpg_like));
        assert_eq!(
            profile.data_name.as_deref(),
            Some(format!("{}.jpg", sha256_hex(&jpg_like)).as_str()),
            "扩展名应归一化为小写 jpg，不重新编码"
        );
        assert_eq!(profile.size, jpg_like.len() as u64);
        assert_eq!(attachment.as_deref(), Some(jpg_like.as_slice()));

        // 上传成功后登记 hash：随后拉取到同一条远端内容不再写回剪贴板
        let t = Instant::now();
        let mut core = SyncCore::new();
        let candidate = RemoteCandidate {
            kind: super::super::state::ContentKind::Image,
            hash: profile.hash.clone(),
            text: None,
            attachment: Some(jpg_like),
        };
        core.note_uploaded(&candidate.hash);
        assert_eq!(
            core.decide_remote(&candidate, opts_all(), None, t),
            RemoteDecision::Skip(SkipReason::RemoteUnchanged),
            "自己刚上传的图片不能被下一轮拉取又写回本地剪贴板"
        );
    }

    #[test]
    fn 远端有损格式转成剪贴板_png_后不会把转换结果当新图片回传() {
        // 场景：手机发来 JPEG（hash H1），Windows 写回剪贴板时无损转成 PNG（hash H2 不同）；
        // 必须把 H2 也登记为自写回声，否则监听线程读到 H2 会当成新复制再上传一遍。
        let t = Instant::now();
        let mut core = SyncCore::new();
        let remote_jpeg_hash = sha256_hex(&[0xFF, 0xD8, 0xFF, 1, 2, 3]);
        let clipboard_png_hash = sha256_hex(&[0x89, 0x50, 0x4E, 0x47, 9, 9, 9]);
        core.mark_remote_written(&remote_jpeg_hash, t);
        core.mark_self_written(&clipboard_png_hash, t);
        // 远端同一条 JPEG 再拉到时仍按「远端未变化」跳过
        let cand = RemoteCandidate {
            kind: super::super::state::ContentKind::Image,
            hash: remote_jpeg_hash.clone(),
            text: None,
            attachment: None,
        };
        assert_eq!(
            core.decide_remote(&cand, opts_all(), None, t),
            RemoteDecision::Skip(SkipReason::RemoteUnchanged)
        );
        // 剪贴板现在是转换后的 PNG，本地监听通知必须按自写回声跳过
        let converted = LocalClip::image(vec![0x89, 0x50, 0x4E, 0x47, 9, 9, 9]);
        assert_eq!(converted.hash(), clipboard_png_hash);
        assert_eq!(
            core.decide_local(&converted, opts_all(), t + Duration::from_millis(50)),
            LocalDecision::Skip(SkipReason::SelfEcho),
            "写回剪贴板产生的 PNG 转换结果不能被当成新图片再次上传"
        );
        // 窗口过期后用户自己复制同一张图仍可正常上传
        assert_eq!(
            core.decide_local(
                &converted,
                opts_all(),
                t + SELF_WRITE_TTL + Duration::from_millis(1)
            ),
            LocalDecision::Upload
        );
    }

    #[test]
    fn 图片同步流程不会形成回声循环() {
        let t = Instant::now();
        let mut core = SyncCore::new();
        let png = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];
        let hash = sha256_hex(&png);
        let cand = RemoteCandidate {
            kind: super::super::state::ContentKind::Image,
            hash: hash.clone(),
            text: None,
            attachment: Some(png.clone()),
        };
        // 本地剪贴板没有这张图 → 应用
        assert_eq!(
            core.decide_remote(&cand, opts_all(), None, t),
            RemoteDecision::Apply
        );
        // 引擎写回剪贴板并登记
        core.mark_remote_written(&hash, t);
        // 本地监听收到刚写回的通知 → 回声，不上传
        assert_eq!(
            core.decide_local(&LocalClip::image(png.clone()), opts_all(), t),
            LocalDecision::Skip(SkipReason::SelfEcho)
        );
        // 下一次轮询又拉到同一个远端条目（即使缓存失效重新 GET）→ 远端未变化，不写回
        assert_eq!(
            core.decide_remote(&cand, opts_all(), Some(hash.as_str()), t),
            RemoteDecision::Skip(SkipReason::RemoteUnchanged)
        );
        // 模拟「Android → Windows → Android」多轮：没有任何待上传动作产生
        let mut uploads = 0;
        for i in 0..20 {
            if core.decide_local(
                &LocalClip::image(png.clone()),
                opts_all(),
                t + Duration::from_millis(100 * i as u64),
            ) == LocalDecision::Upload
            {
                uploads += 1;
            }
            let _ = core.decide_remote(&cand, opts_all(), Some(hash.as_str()), t);
        }
        assert_eq!(uploads, 0, "写回本地后的图片通知不应再被上传（无循环）");
    }
}
