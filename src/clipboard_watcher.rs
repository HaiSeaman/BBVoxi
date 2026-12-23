// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! 共享的 Windows 剪贴板监听线程（不可见 `HWND_MESSAGE` 窗口 + `WM_CLIPBOARDUPDATE`）。
//!
//! P2P 与 WebDAV 各起一个独立监听线程，只是收到通知后的处理不同（一个顺手读出文本，
//! 一个只发剪贴板序号）。窗口创建、消息循环、启动握手、停止事件这套 Win32 代码以前
//! 在两个模块里各写了一份（几乎逐行相同），现在收成一份，行为保持完全一致。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread::JoinHandle;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WAIT_FAILED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, GetClipboardSequenceNumber, RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, INFINITE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, MsgWaitForMultipleObjects, PeekMessageW,
    RegisterClassW, UnregisterClassW, HWND_MESSAGE, MSG, PM_REMOVE, QS_ALLINPUT, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_CLIPBOARDUPDATE, WNDCLASSW,
};

static NEXT_CLASS_ID: AtomicU64 = AtomicU64::new(1);

/// 正在运行的剪贴板监听线程。
pub struct WatcherHandle {
    stop_event_raw: isize,
    join: Option<JoinHandle<()>>,
}

impl WatcherHandle {
    /// 通知监听线程退出并等待它收尾（移除监听、销毁隐藏窗口、注销窗口类）。
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        let Some(join) = self.join.take() else {
            return;
        };
        let event = HANDLE(self.stop_event_raw as *mut core::ffi::c_void);
        if !join.is_finished() {
            unsafe {
                let _ = SetEvent(event);
            }
        }
        let _ = join.join();
        unsafe {
            let _ = CloseHandle(event);
        }
    }
}

impl Drop for WatcherHandle {
    fn drop(&mut self) {
        // 任何提前返回路径都不能把监听线程和隐藏窗口留在后台。
        self.stop_inner();
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 窗口类必须使用 `extern "system"` 回调；这里只转发给默认窗口过程。
unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// 只在监听线程里存活：Drop 负责注销窗口类并移除监听。
struct ListenerWindow {
    hwnd: Option<HWND>,
    instance: Option<windows::Win32::Foundation::HINSTANCE>,
    class_name: Option<Vec<u16>>,
}

impl ListenerWindow {
    fn create(&mut self, class_prefix: &str, window_title: &str) -> Result<HWND, String> {
        unsafe {
            let hmodule = GetModuleHandleW(None).map_err(|e| format!("取模块句柄失败：{e}"))?;
            let hinstance: windows::Win32::Foundation::HINSTANCE = hmodule.into();
            let id = NEXT_CLASS_ID.fetch_add(1, Ordering::Relaxed);
            let class_name = wide(&format!("{class_prefix}{id}"));
            let window_name = wide(window_title);
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinstance,
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                return Err(format!(
                    "注册剪贴板监听窗口类失败（win32 错误 {}）",
                    GetLastError().0
                ));
            }
            self.instance = Some(hinstance);
            self.class_name = Some(class_name);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                // 上一行刚把 class_name 放进来，这里一定是 Some；不必 unwrap 冒风险
                PCWSTR(self.class_name.as_deref().unwrap_or(&[]).as_ptr()),
                PCWSTR(window_name.as_ptr()),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinstance),
                None,
            )
            .map_err(|e| format!("创建隐藏剪贴板监听窗口失败：{e}"))?;
            self.hwnd = Some(hwnd);
            AddClipboardFormatListener(hwnd).map_err(|e| format!("注册剪贴板格式监听失败：{e}"))?;
            Ok(hwnd)
        }
    }
}

impl Drop for ListenerWindow {
    fn drop(&mut self) {
        unsafe {
            if let Some(hwnd) = self.hwnd.take() {
                let _ = RemoveClipboardFormatListener(hwnd);
                let _ = DestroyWindow(hwnd);
            }
            if let (Some(class_name), Some(instance)) = (self.class_name.as_ref(), self.instance) {
                let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), Some(instance));
            }
        }
    }
}

/// 启动隐藏消息窗口线程。成功返回时线程已完成窗口创建与监听注册。
///
/// 每次剪贴板变化调用 `on_change(剪贴板序号, 隐藏窗口句柄)`；返回 `false` 表示
/// 接收端已退出，监听线程随之结束（`ListenerWindow` 的 Drop 会清掉窗口与监听）。
pub fn spawn(
    class_prefix: &str,
    window_title: &str,
    thread_name: &str,
    on_change: impl FnMut(u32, HWND) -> bool + Send + 'static,
) -> Result<WatcherHandle, String> {
    let stop_event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
        .map_err(|e| format!("创建监听停止事件失败：{e}"))?;
    let stop_event_raw = stop_event.0 as isize;
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
    let class_prefix = class_prefix.to_string();
    let window_title = window_title.to_string();
    let join = match std::thread::Builder::new()
        .name(thread_name.to_string())
        .spawn(move || {
            listener_thread(
                stop_event_raw,
                &class_prefix,
                &window_title,
                on_change,
                ready_tx,
            )
        }) {
        Ok(join) => join,
        Err(e) => {
            unsafe {
                let _ = CloseHandle(stop_event);
            }
            return Err(format!("无法创建剪贴板监听线程：{e}"));
        }
    };
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(WatcherHandle {
            stop_event_raw,
            join: Some(join),
        }),
        Ok(Err(e)) => {
            // 线程已发送失败并退出；回收线程并关闭停止事件
            let _ = join.join();
            unsafe {
                let _ = CloseHandle(stop_event);
            }
            Err(e)
        }
        Err(_) => {
            // 线程启动时 panic：通道关闭。事件句柄仍要关闭，线程已不存在。
            let _ = join.join();
            unsafe {
                let _ = CloseHandle(stop_event);
            }
            Err("剪贴板监听线程意外退出".into())
        }
    }
}

fn listener_thread(
    stop_event_raw: isize,
    class_prefix: &str,
    window_title: &str,
    mut on_change: impl FnMut(u32, HWND) -> bool,
    ready: SyncSender<Result<(), String>>,
) {
    let mut window = ListenerWindow {
        hwnd: None,
        instance: None,
        class_name: None,
    };
    let hwnd = match window.create(class_prefix, window_title) {
        Ok(hwnd) => hwnd,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    if ready.send(Ok(())).is_err() {
        return; // 启动方已放弃，window 的 Drop 会清理
    }

    let stop_handle = HANDLE(stop_event_raw as *mut core::ffi::c_void);
    let handles = [stop_handle];
    unsafe {
        loop {
            // 先把本线程队列里的窗口消息取空。
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_CLIPBOARDUPDATE {
                    let seq = GetClipboardSequenceNumber();
                    if !on_change(seq, hwnd) {
                        return; // 接收端已退出，结束监听
                    }
                }
            }
            // 阻塞等待「停止事件」或「窗口消息到达」，空闲时零 CPU 占用。
            let r = MsgWaitForMultipleObjects(Some(&handles), false, INFINITE, QS_ALLINPUT);
            if r == WAIT_OBJECT_0 || r == WAIT_FAILED {
                return;
            }
        }
    }
}
