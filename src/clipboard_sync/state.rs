// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! 后台 P2P 服务与界面之间共享的只读状态快照。
//!
//! 界面只从 [`SyncSnapshot`] 取事实，不自己猜「在线 / 成功」：
//! 每个阶段都由协调线程按真实启动结果、Node 事件和剪贴板写入结果更新。

use std::time::{Duration, Instant};

/// 「正在同步」提示保留时长。只是短暂的过程提示，不代表对端已确认收到。
pub const SYNCING_VISIBLE: Duration = Duration::from_millis(1500);

/// P2P 后台节点的实际阶段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncPhase {
    /// 配置关闭，未启动任何监听 / 后台网络任务。
    Disabled,
    /// 已打开总开关，正在创建监听与剪贴板监听线程。
    Starting,
    /// Node 已启动并监听；是否有设备在线另看 peers。
    Running,
    /// 已打开总开关，但还没有已配对设备（不启动 Node，省资源）。
    Unpaired,
    /// 正在关闭 Node / 释放监听。
    Stopping,
    /// 启动失败（身份、配对表、监听窗口或端口等原因）。
    Failed(String),
    /// 本机网络不可用或无法监听（系统 I/O 错误）。
    NetworkUnavailable(String),
}

/// 设备与节点的连接状态（来自 Node::status，不自行推测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerConnectivity {
    /// 已建立加密会话，可立即同步。
    Online,
    /// 最近收到过对端公告，但当前未连上。
    Nearby,
    /// 既没有会话也没有近期公告。
    Offline,
}

/// 界面里的一个已配对设备。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerRow {
    pub did: String,
    pub name: String,
    pub state: PeerConnectivity,
    pub last_addr: Option<String>,
    pub last_seen: Option<i64>,
    pub since: Option<i64>,
}

/// 一次真实完成的同步动作（用于短暂显示「正在同步…」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncDirection {
    ToAndroid,
    ToWindows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncActivity {
    pub at: Instant,
    pub direction: SyncDirection,
}

/// 显示端配对码视图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayView {
    /// 形如 `482 719`，只显示给用户看，绝不写日志。
    pub code: String,
    pub started: Instant,
    /// 实际监听端口（可能因端口占用顺延）。
    pub port: u16,
}

impl DisplayView {
    pub fn remaining(&self, now: Instant) -> Duration {
        xime_p2p::CODE_TTL.saturating_sub(now.saturating_duration_since(self.started))
    }

    /// 剩余有效秒数（向上取整；刚生成时显示 60，过期后为 0）。
    pub fn remaining_secs(&self, now: Instant) -> u64 {
        let ms = self.remaining(now).as_millis();
        u64::try_from(ms.div_ceil(1000)).unwrap_or(u64::MAX)
    }
}

/// 配对区的一条结果提示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairMessage {
    pub text: String,
    pub ok: bool,
}

/// 配对界面状态：显示端会话、输入端等待、最近一次结果提示。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PairingView {
    pub display: Option<DisplayView>,
    pub joining: bool,
    pub join_started: Option<Instant>,
    pub message: Option<PairMessage>,
}

/// 后台服务发布给 UI 的完整快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncSnapshot {
    /// 已保存配置里的总开关（与当前实际运行的阶段可能差一帧）。
    pub enabled: bool,
    pub phase: SyncPhase,
    pub local_name: String,
    pub local_did: Option<String>,
    pub local_port: Option<u16>,
    pub listening: bool,
    pub peers: Vec<PeerRow>,
    /// 本轮节点运行中曾经连上过设备、现在全部断开（等待重连）。
    pub connection_interrupted: bool,
    pub activity: Option<SyncActivity>,
    /// 最近一次非致命错误（远端写入失败 / 文本过长等）。
    pub last_error: Option<String>,
    pub pairing: PairingView,
}

impl SyncSnapshot {
    pub fn initial(enabled: bool, local_name: String) -> Self {
        Self {
            enabled,
            phase: if enabled {
                SyncPhase::Starting
            } else {
                SyncPhase::Disabled
            },
            local_name,
            local_did: None,
            local_port: None,
            listening: false,
            peers: Vec::new(),
            connection_interrupted: false,
            activity: None,
            last_error: None,
            pairing: PairingView::default(),
        }
    }

    pub fn has_online(&self) -> bool {
        self.peers
            .iter()
            .any(|p| p.state == PeerConnectivity::Online)
    }

    /// 当前同步状态的人话文案（唯一来源，界面直接显示）。
    pub fn headline(&self, now: Instant) -> String {
        match &self.phase {
            SyncPhase::Disabled => "未启用".to_string(),
            SyncPhase::Starting => "正在启动…".to_string(),
            SyncPhase::Stopping => "正在停止…".to_string(),
            SyncPhase::Running => {
                if self
                    .activity
                    .as_ref()
                    .is_some_and(|a| now.saturating_duration_since(a.at) < SYNCING_VISIBLE)
                {
                    "正在同步…".to_string()
                } else if self.has_online() {
                    "已连接".to_string()
                } else if self.connection_interrupted {
                    "连接中断，等待重连…".to_string()
                } else {
                    "等待设备连接".to_string()
                }
            }
            SyncPhase::Unpaired => "设备未配对".to_string(),
            SyncPhase::Failed(reason) => format!("启动失败：{reason}"),
            SyncPhase::NetworkUnavailable(reason) => format!("网络不可用：{reason}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running_snapshot() -> SyncSnapshot {
        let mut s = SyncSnapshot::initial(true, "测试电脑".into());
        s.phase = SyncPhase::Running;
        s.enabled = true;
        s
    }

    fn peer(state: PeerConnectivity) -> PeerRow {
        PeerRow {
            did: "0123456789abcdef0123456789abcdef".into(),
            name: "手机".into(),
            state,
            last_addr: None,
            last_seen: None,
            since: None,
        }
    }

    #[test]
    fn 各阶段文案来自真实状态() {
        let now = Instant::now();
        let mut s = SyncSnapshot::initial(false, "测试电脑".into());
        assert_eq!(s.headline(now), "未启用");
        s.enabled = true;
        s.phase = SyncPhase::Starting;
        assert_eq!(s.headline(now), "正在启动…");
        s.phase = SyncPhase::Unpaired;
        assert_eq!(s.headline(now), "设备未配对");
        s.phase = SyncPhase::Failed("配对表损坏".into());
        assert!(s.headline(now).contains("启动失败"));
        s.phase = SyncPhase::NetworkUnavailable("网络不可达".into());
        assert!(s.headline(now).contains("网络不可用"));
    }

    #[test]
    fn 运行阶段按在线和同步活动显示() {
        let now = Instant::now();
        let mut s = running_snapshot();
        assert_eq!(s.headline(now), "等待设备连接");

        s.peers.push(peer(PeerConnectivity::Online));
        assert_eq!(s.headline(now), "已连接");

        s.activity = Some(SyncActivity {
            at: now,
            direction: SyncDirection::ToAndroid,
        });
        assert_eq!(s.headline(now), "正在同步…");
        // 活动提示过期后回到真实连接状态
        assert_eq!(s.headline(now + SYNCING_VISIBLE), "已连接");

        s.peers.clear();
        s.connection_interrupted = true;
        let after_activity = now + SYNCING_VISIBLE;
        assert!(s.headline(after_activity).contains("连接中断"));
        s.peers.push(peer(PeerConnectivity::Nearby));
        // 附近但没连上不能显示成已连接
        assert!(s.headline(after_activity).contains("连接中断"));
    }

    #[test]
    fn 倒计时向上取整且过期归零() {
        let start = Instant::now();
        let view = DisplayView {
            code: "482 719".into(),
            started: start,
            port: 47823,
        };
        assert_eq!(view.remaining_secs(start), 60);
        assert_eq!(view.remaining_secs(start + Duration::from_millis(500)), 60);
        assert_eq!(
            view.remaining_secs(start + Duration::from_millis(59_500)),
            1
        );
        assert_eq!(view.remaining_secs(start + Duration::from_secs(59)), 1);
        assert_eq!(view.remaining_secs(start + xime_p2p::CODE_TTL), 0);
    }
}
