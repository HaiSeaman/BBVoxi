// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! WebDAV 同步引擎与界面之间共享的只读状态快照。
//!
//! 界面只从 [`WebdavSnapshot`] 取事实，不自行猜测「已连接 / 成功」；
//! 所有状态都由后台同步线程按真实网络结果更新。

use std::time::Instant;

use super::client::TestKind;

/// 最近一次同步/接收的内容类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentKind {
    Text,
    Image,
}

impl ContentKind {
    pub fn label(self) -> &'static str {
        match self {
            ContentKind::Text => "文字",
            ContentKind::Image => "图片",
        }
    }
}

/// WebDAV 同步后台的实际阶段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebdavPhase {
    /// 配置关闭，未启动监听与网络任务。
    Disabled,
    /// 已打开总开关但关闭了「自动双向同步」：只能点「立即同步」手动同步。
    Manual,
    /// 配置不完整或地址不合法（附中文原因）。
    Misconfigured(String),
    /// 已启用自动同步，正在首次连接 / 重连。
    Connecting,
    /// 已成功连接，处于自动轮询中（空闲）。
    Connected,
    /// 正在拉取或上传。
    Syncing,
    /// 最近一次请求失败（原因不含密码/认证头），后台会按退避自动重试。
    Error(String),
}

impl WebdavPhase {
    /// 界面上显示的「当前连接状态」文案。
    pub fn headline(&self) -> String {
        match self {
            WebdavPhase::Disabled => "未启用".to_string(),
            WebdavPhase::Manual => "已启用（仅手动同步）".to_string(),
            WebdavPhase::Misconfigured(reason) => format!("配置不完整：{reason}"),
            WebdavPhase::Connecting => "正在连接…".to_string(),
            WebdavPhase::Connected => "已连接".to_string(),
            WebdavPhase::Syncing => "正在同步…".to_string(),
            WebdavPhase::Error(reason) => format!("连接失败：{reason}"),
        }
    }

    pub fn is_error(&self) -> bool {
        matches!(self, WebdavPhase::Misconfigured(_) | WebdavPhase::Error(_))
    }
}

/// 正在进行的云端完整备份/恢复操作种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudOp {
    /// 「立即备份」：把整份数据上传到云端
    Backup,
    /// 「恢复备份」：从云端下载并校验备份（确认弹窗之前）
    Restore,
}

/// 一次云端备份/恢复操作的结果（后台线程返回，界面显示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebdavCloudResult {
    pub ok: bool,
    pub message: String,
    /// 仅用于界面按需刷新/调试，不持久化
    pub at: Instant,
}

/// 一次「测试连接」的结果（后台线程返回，界面显示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebdavTestResult {
    pub ok: bool,
    pub kind: TestKind,
    pub message: String,
    /// 仅用于界面按需刷新/调试，不持久化
    pub at: Instant,
}

/// 后台 WebDAV 服务发布给 UI 的完整快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebdavSnapshot {
    /// 已保存配置里的 WebDAV 总开关（与后台实际运行状态可能差一帧）
    pub enabled: bool,
    /// 已保存配置里的「自动双向同步」
    pub auto_sync: bool,
    pub phase: WebdavPhase,
    /// 最近一次服务器交互是否成功（认证通过且网络可达）
    pub connected: bool,
    /// 最近一次成功同步/接收的本地时间文本（如 2026-12-23 14:05:33）
    pub last_sync_time: Option<String>,
    /// 最近一次同步结果说明（成功/失败），不含敏感信息
    pub last_sync_result: Option<String>,
    /// 最近一次同步结果是否成功（None = 尚未同步过）
    pub last_sync_ok: Option<bool>,
    /// 最近一次同步/接收的内容类型
    pub last_content: Option<ContentKind>,
    /// 最近一次上传失败原因
    pub upload_error: Option<String>,
    /// 最近一次下载/解析失败原因
    pub download_error: Option<String>,
    /// 正在测试连接
    pub testing: bool,
    /// 最近一次测试连接结果
    pub test_result: Option<WebdavTestResult>,
    /// 手动「立即同步」请求是否待处理/正在跑（界面禁用按钮用）
    pub manual_sync_busy: bool,
    /// 正在进行的云端完整备份/恢复操作（None = 空闲；界面禁用按钮用）
    pub cloud_op: Option<CloudOp>,
    /// 最近一次云端备份/恢复操作的结果（成功或失败说明）
    pub cloud_result: Option<WebdavCloudResult>,
}

impl WebdavSnapshot {
    pub fn initial(enabled: bool, auto_sync: bool) -> Self {
        let phase = if !enabled {
            WebdavPhase::Disabled
        } else if auto_sync {
            WebdavPhase::Connecting
        } else {
            WebdavPhase::Manual
        };
        Self {
            enabled,
            auto_sync,
            phase,
            connected: false,
            last_sync_time: None,
            last_sync_result: None,
            last_sync_ok: None,
            last_content: None,
            upload_error: None,
            download_error: None,
            testing: false,
            test_result: None,
            manual_sync_busy: false,
            cloud_op: None,
            cloud_result: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 各阶段文案来自真实状态且不含假连接() {
        let s = WebdavSnapshot::initial(false, true);
        assert_eq!(s.phase, WebdavPhase::Disabled);
        assert_eq!(s.phase.headline(), "未启用");
        assert!(!s.connected);

        let s = WebdavSnapshot::initial(true, false);
        assert_eq!(s.phase, WebdavPhase::Manual);
        assert!(s.phase.headline().contains("手动同步"));

        let s = WebdavSnapshot::initial(true, true);
        assert_eq!(s.phase, WebdavPhase::Connecting);
        assert_eq!(s.phase.headline(), "正在连接…");

        assert!(WebdavPhase::Misconfigured("未填写地址".into()).is_error());
        assert!(WebdavPhase::Error("认证失败".into())
            .headline()
            .contains("连接失败"));
        assert_eq!(WebdavPhase::Connected.headline(), "已连接");
        assert_eq!(WebdavPhase::Syncing.headline(), "正在同步…");
        assert_eq!(ContentKind::Text.label(), "文字");
        assert_eq!(ContentKind::Image.label(), "图片");
    }
}
