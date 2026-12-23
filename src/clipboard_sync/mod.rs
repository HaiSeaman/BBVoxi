// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! 设备互联：官方 XIME P2P 配对 + 双向纯文本剪贴板同步。
//!
//! 协议、加密、设备发现全部来自官方 `libximep2p`（固定提交见 `Cargo.toml`），
//! 本模块只做 Windows 宿主集成：
//! - [`devices`]：本机身份 / 配对表文件（用户数据目录 `p2p/`）
//! - [`watcher`]：隐藏消息窗口监听剪贴板（独立线程）
//! - [`pairing`]：官方配对接口的后台封装
//! - [`events`]：回声 / 重复抑制与远端条目校验（纯逻辑）
//! - [`state`]：界面读取的状态快照
//! - [`service`]：独占 Node 的协调线程、配对生命周期、启动 / 关闭
//!
//! 界面只通过 [`ClipboardSync`] 发命令、读快照，绝不直接操作 Node 或剪贴板。

mod devices;
mod events;
mod pairing;
mod service;
pub(crate) mod shared_echo;
mod state;
mod watcher;

pub use pairing::normalize_code_input;
pub use service::ClipboardSync;
#[cfg(test)]
pub use state::{DisplayView, PairMessage, PeerRow};
pub use state::{PeerConnectivity, SyncPhase, SyncSnapshot};
