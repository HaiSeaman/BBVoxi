// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! P2P 同步的剪贴板监听：复用共享的隐藏消息窗口（见 `clipboard_watcher`），
//! 每次剪贴板变化顺手读出文本，连同剪贴板序号一起交给协调线程。
//!
//! 通知只把文本和序号通过标准 mpsc 发出去，不在监听线程里做任何网络操作或写盘。
//! 读取复用 `clipboard.rs` 的 RAII 锁管理（传入监听窗口句柄，避免消息循环线程上
//! `OpenClipboard(None)` 的关联问题）。

use std::sync::mpsc::Sender;

pub use crate::clipboard_watcher::WatcherHandle;

/// 一次剪贴板变化通知：UTF-16 转好的文本 + 当时系统剪贴板序号。
#[derive(Debug, Clone)]
pub struct LocalChange {
    pub text: String,
    pub seq: u32,
}

/// 启动 P2P 剪贴板监听线程。成功返回时线程已完成窗口创建与监听注册。
pub fn spawn(tx: Sender<LocalChange>) -> Result<WatcherHandle, String> {
    crate::clipboard_watcher::spawn(
        "BBVoxiP2PClipboardListener",
        "BBVoxi P2P Clipboard Listener",
        "bbvoxi-p2p-clip",
        move |seq, hwnd| {
            // OpenClipboard 传隐藏窗口句柄；失败（被占用 / 非文本）返回 None，
            // 忽略即可——不是错误，下一次复制还会再通知。
            if let Some(text) = crate::clipboard::read_text_with_owner(Some(hwnd)) {
                if !text.is_empty() {
                    return tx.send(LocalChange { text, seq }).is_ok();
                }
            }
            true
        },
    )
}
