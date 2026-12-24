//! 插件子进程的创建、回收与 Windows Job Object 管理。
//!
//! 关键点：
//! - 子进程直接 `CreateProcessW`（经 `Command`），不经过 `cmd.exe`，路径含空格也不会被拆词；
//! - 每启动一个插件就建一个独立 Job Object 并设置 `KILL_ON_JOB_CLOSE`：
//!   主程序正常退出、崩溃或被强杀时，系统会自动终止该插件及其派生的子进程，
//!   不留孤儿进程；同一插件重启前旧 Job 必须先关闭；
//! - 不弹出控制台黑窗（CREATE_NO_WINDOW），stderr 丢弃（插件错误走协议响应/自己的日志）；
//! - 等待进程退出只在停止路径里短轮询（5ms 间隔），运行期间零轮询。

use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// 杀掉一个子进程后等待它真正退出的上限（超时只记日志，不再死等）。
const KILL_WAIT: Duration = Duration::from_secs(2);
/// 等进程退出时的轮询间隔：只在停止/回收路径使用，运行期间零轮询。
const EXIT_POLL: Duration = Duration::from_millis(5);

/// 一个已启动的插件进程。Drop 时自动终止、等待退出并关闭 Job，防止调用方漏收尾留下僵尸进程。
pub struct PluginProcess {
    child: Option<Child>,
    pid: u32,
    #[cfg(windows)]
    job: Option<windows::Win32::Foundation::HANDLE>,
}

impl PluginProcess {
    /// 启动插件进程：stdin/stdout 走管道（NDJSON 协议），stderr 丢弃，不弹控制台窗口。
    pub fn spawn(entry: &Path, plugin_dir: &Path) -> Result<Self, String> {
        #[cfg(windows)]
        let (child, job) = spawn_windows(entry, plugin_dir)?;
        #[cfg(not(windows))]
        let (child, job) = (spawn_portable(entry, plugin_dir)?, ());
        let pid = child.id();
        Ok(Self {
            child: Some(child),
            pid,
            #[cfg(windows)]
            job,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.as_mut().and_then(|c| c.stdout.take())
    }

    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.as_mut().and_then(|c| c.stdin.take())
    }

    /// 进程是否已经退出（不阻塞）。查询失败也按已退出处理，避免把死进程当成活着一直等。
    pub fn has_exited(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            return true;
        };
        !matches!(child.try_wait(), Ok(None))
    }

    /// 强制终止并等待进程退出，随后关闭 Job Object。
    pub fn terminate(&mut self) {
        let Some(child) = self.child.as_mut() else {
            self.close_job();
            return;
        };
        if matches!(child.try_wait(), Ok(Some(_))) {
            self.child = None;
            self.close_job();
            return;
        }
        // `Child::kill` 在 Windows 上就是 TerminateProcess；失败（进程已退出）忽略
        let _ = child.kill();
        let deadline = Instant::now() + KILL_WAIT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) => {}
            }
            if Instant::now() >= deadline {
                crate::log::log(format!(
                    "插件进程 pid={} 终止后 {}ms 内未确认退出，放弃等待",
                    self.pid,
                    KILL_WAIT.as_millis()
                ));
                break;
            }
            std::thread::sleep(EXIT_POLL);
        }
        self.child = None;
        self.close_job();
    }

    /// 等待进程自行退出（最多等 `timeout`），返回是否已退出；退出后顺手释放句柄。
    pub fn wait_exit(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.has_exited() {
                self.child = None;
                self.close_job();
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(EXIT_POLL);
        }
    }

    /// 关闭 Job Object 句柄。带 `KILL_ON_JOB_CLOSE` 的 Job 关闭时会杀掉组内进程，
    /// 所以只在进程已退出或决定强杀之后才调用。
    fn close_job(&mut self) {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(job);
            }
        }
    }
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// 这个 pid 的进程当前是否还活着（测试/诊断用，不持有进程句柄）。
#[cfg(test)]
pub fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // 只查询不等待：SYNCHRONIZE 在 windows crate 里挂在 Storage_FileSystem 特性下。
        // 还要看退出码：刚终止的进程对象可能短暂残留，OpenProcess 仍能打开，
        // 必须用 GetExitCodeProcess 判断是否仍为 STILL_ACTIVE。
        match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(h) => {
                let mut code: u32 = 0;
                let ok = unsafe { GetExitCodeProcess(h, &mut code) }.is_ok();
                unsafe {
                    let _ = CloseHandle(h);
                }
                ok && code == STILL_ACTIVE.0 as u32
            }
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

#[cfg(windows)]
fn spawn_windows(
    entry: &Path,
    plugin_dir: &Path,
) -> Result<(Child, Option<windows::Win32::Foundation::HANDLE>), String> {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;

    // 先建 Job：创建失败不影响拉起进程（只是失去自动清理兜底，必须留日志）
    let job = match unsafe { CreateJobObjectW(None, None) } {
        Ok(h) => {
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if let Err(e) = unsafe {
                SetInformationJobObject(
                    h,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            } {
                crate::log::log(format!(
                    "设置插件 Job Object 限制失败（将只依赖显式回收）：{e}"
                ));
            }
            Some(h)
        }
        Err(e) => {
            crate::log::log(format!("创建插件 Job Object 失败（将只依赖显式回收）：{e}"));
            None
        }
    };

    let mut cmd = Command::new(entry);
    cmd.current_dir(plugin_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0);
    let child = cmd.spawn().map_err(|e| {
        if let Some(h) = job {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        format!("启动插件进程失败（{}）：{e}", entry.display())
    })?;

    if let Some(h) = job {
        let process_handle = windows::Win32::Foundation::HANDLE(child.as_raw_handle());
        if let Err(e) = unsafe { AssignProcessToJobObject(h, process_handle) } {
            crate::log::log(format!(
                "把插件进程 pid={} 加入 Job Object 失败（将只依赖显式回收）：{e}",
                child.id()
            ));
        }
    }
    Ok((child, job))
}

#[cfg(not(windows))]
fn spawn_portable(entry: &Path, plugin_dir: &Path) -> Result<Child, String> {
    Command::new(entry)
        .current_dir(plugin_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("启动插件进程失败（{}）：{e}", entry.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawning_missing_entry_fails_cleanly_without_panic() {
        let dir = std::env::temp_dir();
        let err = match PluginProcess::spawn(&dir.join("__no_such_plugin__.exe"), &dir) {
            Ok(_) => panic!("不存在的入口不应启动成功"),
            Err(e) => e,
        };
        assert!(err.contains("启动插件进程失败"), "{err}");
    }

    /// 验证真实子进程的拉起、stdin 管道、终止与句柄回收（用最小测试插件 exe）。
    #[test]
    fn process_lifecycle_spawn_and_terminate() {
        let Some(exe) = crate::plugins::test_support::example_plugin_exe() else {
            panic!(
                "未找到插件示例 exe，请先执行 `cargo build --examples` 或直接 cargo test（会一并构建 examples）"
            );
        };
        let dir = crate::plugins::test_support::test_plugin_dir("proc-lifecycle");
        std::fs::create_dir_all(&dir).unwrap();
        let mut p = PluginProcess::spawn(&exe, &dir).expect("应能拉起最小测试插件");
        let pid = p.pid();
        assert!(process_alive(pid), "刚启动的进程应存活");
        assert!(p.take_stdin().is_some(), "应拿到 stdin 管道");
        assert!(p.take_stdout().is_some(), "应拿到 stdout 管道");
        assert!(!p.has_exited(), "插件应还在运行等待指令");
        p.terminate();
        assert!(!process_alive(pid), "终止后进程必须消失");
        assert!(p.has_exited(), "终止后 has_exited 应为 true");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
