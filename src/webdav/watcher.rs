// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! WebDAV 同步的剪贴板监听：复用共享的隐藏消息窗口（见 `clipboard_watcher`），
//! 每次 `WM_CLIPBOARDUPDATE` 只把剪贴板序号通过 mpsc 交给 WebDAV 同步引擎线程。
//!
//! 真正读取文本/图片（可能较重）由引擎线程做，绝不在消息循环里做网络或图片编解码，
//! 也不会阻塞 Windows 主线程。

use std::sync::mpsc::Sender;

pub use crate::clipboard_watcher::WatcherHandle;

/// 启动 WebDAV 剪贴板监听线程。成功返回时线程已完成窗口创建与监听注册。
pub fn spawn(tx: Sender<u32>) -> Result<WatcherHandle, String> {
    crate::clipboard_watcher::spawn(
        "BBVoxiWebdavClipboardListener",
        "BBVoxi WebDAV Clipboard Listener",
        "bbvoxi-webdav-clip",
        move |seq, _hwnd| tx.send(seq).is_ok(),
    )
}
