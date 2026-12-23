// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! WebDAV 同步的 Windows 剪贴板监听线程（只发通知，不读内容）。
//!
//! 与 P2P 的监听线程分开：本线程收到 `WM_CLIPBOARDUPDATE` 只把剪贴板序号通过
//! mpsc 交给 WebDAV 同步引擎线程，真正读取文本/图片（可能较重）由引擎线程做，
//! 绝不在消息循环里做网络或图片编解码，也不会阻塞 Windows 主线程。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::thread::JoinHandle;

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
        self.stop_inner();
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

struct ListenerWindow {
    hwnd: Option<HWND>,
    instance: Option<windows::Win32::Foundation::HINSTANCE>,
    class_name: Option<Vec<u16>>,
}

impl ListenerWindow {
    fn create(&mut self) -> Result<HWND, String> {
        unsafe {
            let hmodule = GetModuleHandleW(None).map_err(|e| format!("取模块句柄失败：{e}"))?;
            let hinstance: windows::Win32::Foundation::HINSTANCE = hmodule.into();
            let id = NEXT_CLASS_ID.fetch_add(1, Ordering::Relaxed);
            let class_name = wide(&format!("BBVoxiWebdavClipboardListener{id}"));
            let window_name = wide("BBVoxi WebDAV Clipboard Listener");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinstance,
                lpszClassName: windows::core::PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                return Err(format!(
                    "注册 WebDAV 剪贴板监听窗口类失败（win32 错误 {}）",
                    GetLastError().0
                ));
            }
            self.instance = Some(hinstance);
            self.class_name = Some(class_name);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::PCWSTR(self.class_name.as_ref().unwrap().as_ptr()),
                windows::core::PCWSTR(window_name.as_ptr()),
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
            .map_err(|e| format!("创建隐藏 WebDAV 剪贴板监听窗口失败：{e}"))?;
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
                let _ =
                    UnregisterClassW(windows::core::PCWSTR(class_name.as_ptr()), Some(instance));
            }
        }
    }
}

/// 启动隐藏消息窗口线程。成功返回时线程已完成窗口创建与监听注册。
pub fn spawn(tx: Sender<u32>) -> Result<WatcherHandle, String> {
    let stop_event = unsafe { CreateEventW(None, true, false, windows::core::PCWSTR::null()) }
        .map_err(|e| format!("创建监听停止事件失败：{e}"))?;
    let stop_event_raw = stop_event.0 as isize;
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
    let join = match std::thread::Builder::new()
        .name("bbvoxi-webdav-clip".into())
        .spawn(move || listener_thread(stop_event_raw, tx, ready_tx))
    {
        Ok(join) => join,
        Err(e) => {
            unsafe {
                let _ = CloseHandle(stop_event);
            }
            return Err(format!("无法创建 WebDAV 剪贴板监听线程：{e}"));
        }
    };
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(WatcherHandle {
            stop_event_raw,
            join: Some(join),
        }),
        Ok(Err(e)) => {
            let _ = join.join();
            unsafe {
                let _ = CloseHandle(stop_event);
            }
            Err(e)
        }
        Err(_) => {
            let _ = join.join();
            unsafe {
                let _ = CloseHandle(stop_event);
            }
            Err("WebDAV 剪贴板监听线程意外退出".into())
        }
    }
}

fn listener_thread(stop_event_raw: isize, tx: Sender<u32>, ready: SyncSender<Result<(), String>>) {
    let mut window = ListenerWindow {
        hwnd: None,
        instance: None,
        class_name: None,
    };
    if let Err(e) = window.create() {
        let _ = ready.send(Err(e));
        return;
    }
    if ready.send(Ok(())).is_err() {
        return;
    }
    let stop_handle = HANDLE(stop_event_raw as *mut core::ffi::c_void);
    let handles = [stop_handle];
    unsafe {
        loop {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_CLIPBOARDUPDATE
                    && tx.send(GetClipboardSequenceNumber()).is_err()
                {
                    return;
                }
            }
            let r = MsgWaitForMultipleObjects(Some(&handles), false, INFINITE, QS_ALLINPUT);
            if r == WAIT_OBJECT_0 || r == WAIT_FAILED {
                return;
            }
        }
    }
}
