// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! Xime 兼容的 WebDAV 云端剪贴板双向同步（文字 + 图片，独立于局域网 P2P）。
//!
//! 协议严格对齐 Xime 官方插件 `webdav-clipboard-sync` 1.1.0（见 [`protocol`]）：
//! - [`protocol`]：Profile JSON、SHA-256、URL/附件名、旧版纯文本兼容（纯逻辑）
//! - [`client`]：WebDAV HTTP 客户端（ureq + rustls 证书校验、Basic Auth、ETag、MKCOL）
//! - [`secret`]：密码的 Windows DPAPI 加密保存（不落明文）
//! - [`image_clipboard`]：Windows 剪贴板 PNG / DIB 与 Xime 图片格式互转
//! - [`watcher`]：独立的剪贴板变化监听线程（只发通知）
//! - [`sync_logic`]：回声抑制 / 防抖 / 去重的纯状态机
//! - [`state`] / [`service`]：后台同步引擎与 UI 控制器
//!
//! 界面只通过 [`WebdavService`] 发命令、读 [`WebdavSnapshot`] 快照。

mod client;
mod image_clipboard;
mod protocol;
pub(crate) mod secret;
mod service;
mod state;
mod sync_logic;
mod watcher;

#[cfg(test)]
mod mock_server;
#[cfg(test)]
mod tests;

pub use protocol::is_https;
pub use service::WebdavService;
#[cfg(test)]
pub use state::ContentKind;
pub use state::{CloudOp, WebdavPhase, WebdavSnapshot};
