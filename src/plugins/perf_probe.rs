//! 插件系统性能/资源实测工具（只在 `cargo test` 下编译，通过 `--ignored` 手动运行）。
//!
//! 测量口径（全部用 Release 构建 `cargo test --release -- --ignored --nocapture` 跑）：
//! - **主程序无插件开销**：对比「未创建 PluginManager」与「创建空管理器」前后本进程
//!   私有内存/工作集/线程数/句柄数（用 GetProcessMemoryInfo + GetProcessHandleCount）；
//! - **插件启动时间**：`PluginManager::start`（拉起进程+握手）耗时；
//! - **IPC 调用延迟**：`invoke(..., "echo", ...)` 的 P50/P95/P99/均值（微秒）；
//! - **插件进程内存**：GetProcessMemoryInfo 取插件子进程工作集/私有内存；
//! - **空闲 CPU**：插件运行且空闲 3 秒期间，本进程与插件进程的 CPU 时间增量（用户+内核）；
//! - **空闲退出**：空闲超时后进程消失、句柄/线程/工作集回落到运行前附近；
//! - **长时间运行内存变化**：连续 300 次调用 + 多次启停后主程序工作集/句柄/线程增量；
//! - **多插件运行总内存**：3 个插件同时运行的主程序+子进程总工作集。
//!
//! 输出用 `PERF ...` 前缀打印关键数值，供性能报告直接引用。

use super::test_support::{install_example_plugin, test_plugin_dir};
use super::PluginManager;
use serde_json::json;
use std::time::Instant;

#[cfg(windows)]
pub(crate) mod proc_stats {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetProcessHandleCount, GetProcessTimes, OpenProcess,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    #[derive(Debug, Clone, Copy, Default)]
    pub struct MemStats {
        pub working_set: u64,
        pub private_bytes: u64,
    }

    pub fn mem_of(pid: u32) -> Option<MemStats> {
        unsafe {
            let h: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
            let ok = GetProcessMemoryInfo(
                h,
                &mut pmc as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            )
            .is_ok();
            let _ = CloseHandle(h);
            ok.then_some(MemStats {
                working_set: pmc.WorkingSetSize as u64,
                private_bytes: pmc.PrivateUsage as u64,
            })
        }
    }

    pub fn self_mem() -> MemStats {
        unsafe {
            let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
            let ok = GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut pmc as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            )
            .is_ok();
            if ok {
                MemStats {
                    working_set: pmc.WorkingSetSize as u64,
                    private_bytes: pmc.PrivateUsage as u64,
                }
            } else {
                MemStats::default()
            }
        }
    }

    pub fn self_handles() -> u32 {
        unsafe {
            let mut count = 0u32;
            let _ = GetProcessHandleCount(GetCurrentProcess(), &mut count);
            count
        }
    }

    /// 进程累计 CPU 时间（用户+内核，100ns 单位）
    pub fn cpu_time_of(pid: u32) -> Option<u64> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut creation = windows::Win32::Foundation::FILETIME::default();
            let mut exit = windows::Win32::Foundation::FILETIME::default();
            let mut kernel = windows::Win32::Foundation::FILETIME::default();
            let mut user = windows::Win32::Foundation::FILETIME::default();
            let ok = GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user).is_ok();
            let _ = CloseHandle(h);
            if !ok {
                return None;
            }
            let k = ((kernel.dwHighDateTime as u64) << 32) | kernel.dwLowDateTime as u64;
            let u = ((user.dwHighDateTime as u64) << 32) | user.dwLowDateTime as u64;
            Some(k + u)
        }
    }

    pub fn process_alive(pid: u32) -> bool {
        let Some(_) = mem_of(pid) else {
            return false;
        };
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code).is_ok();
            let _ = CloseHandle(h);
            ok && code == windows::Win32::Foundation::STILL_ACTIVE.0 as u32
        }
    }
}

fn make_mgr(name: &str, plugin_count: usize) -> (PluginManager, std::path::PathBuf) {
    let root = test_plugin_dir(name);
    let _ = std::fs::remove_dir_all(&root);
    let program = root.join("program");
    let data = root.join("data");
    std::fs::create_dir_all(&program).unwrap();
    for i in 0..plugin_count {
        let dir = install_example_plugin(&program, &format!("bench-plugin-{i}"));
        // 空闲超时改小便于测空闲退出
        let mut m: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("plugin.json")).unwrap())
                .unwrap();
        m["idle_timeout_secs"] = json!(3);
        std::fs::write(dir.join("plugin.json"), m.to_string()).unwrap();
    }
    let mgr = PluginManager::new(program, Some(data));
    (mgr, root)
}

fn percentile(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

/// 单次耗时（微秒），失败时返回 None。
fn measure_us(f: impl FnOnce() -> Result<(), String>) -> Option<u64> {
    let t = Instant::now();
    match f() {
        Ok(()) => Some(t.elapsed().as_micros() as u64),
        Err(e) => {
            eprintln!("PERF measure error: {e}");
            None
        }
    }
}

#[test]
#[ignore = "性能实测（Release 下 cargo test --release -- --ignored --nocapture）"]
fn plugin_perf_probe() {
    #[cfg(windows)]
    {
        use proc_stats as stats;
        println!(
            "PERF build={}",
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            }
        );

        // 1) 无插件空管理器：主程序新增内存/句柄
        let before = stats::self_mem();
        let handles_before = stats::self_handles();
        let empty = PluginManager::new(
            std::env::temp_dir().join("bbvoxi-perf-empty-program"),
            Some(std::env::temp_dir().join("bbvoxi-perf-empty-data")),
        );
        let after = stats::self_mem();
        let handles_after = stats::self_handles();
        println!(
            "PERF empty_manager_ws_delta_kb={} private_delta_kb={} handles_delta={} list_len={} running={}",
            (after.working_set as i64 - before.working_set as i64) / 1024,
            (after.private_bytes as i64 - before.private_bytes as i64) / 1024,
            handles_after as i64 - handles_before as i64,
            empty.list().len(),
            empty.running_count()
        );

        // 2) 单插件：启动/调用/内存/空闲 CPU/空闲退出
        let (mgr, root) = make_mgr("perf-single", 1);
        let info = mgr.set_enabled("bench-plugin-0", true, None).unwrap();
        assert!(info.pid.is_none());
        let mem_before_run = stats::self_mem();
        let start_us = measure_us(|| mgr.start("bench-plugin-0").map(|_| ())).unwrap_or(0);
        let started = mgr.get("bench-plugin-0").unwrap();
        let pid = started.pid.expect("插件应已启动");
        let child_mem = stats::mem_of(pid).unwrap_or_default();
        let main_mem_running = stats::self_mem();
        println!(
            "PERF single_start_us={start_us} pid={pid} child_ws_kb={} child_private_kb={} main_ws_delta_kb={} main_private_delta_kb={}",
            child_mem.working_set / 1024,
            child_mem.private_bytes / 1024,
            (main_mem_running.working_set as i64 - mem_before_run.working_set as i64) / 1024,
            (main_mem_running.private_bytes as i64 - mem_before_run.private_bytes as i64) / 1024
        );

        // 3) IPC 延迟：200 次 echo 调用
        let mut latency_us: Vec<u64> = Vec::with_capacity(200);
        for i in 0..200 {
            let us = measure_us(|| {
                mgr.invoke(
                    "bench-plugin-0",
                    "echo",
                    json!({"mode": "echo", "value": i}),
                    std::time::Duration::from_secs(2),
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
            });
            if let Some(us) = us {
                latency_us.push(us);
            }
        }
        latency_us.sort_unstable();
        let sum: u64 = latency_us.iter().sum();
        println!(
            "PERF ipc_echo_n={} p50_us={} p95_us={} p99_us={} mean_us={:.1}",
            latency_us.len(),
            percentile(&latency_us, 0.50),
            percentile(&latency_us, 0.95),
            percentile(&latency_us, 0.99),
            if latency_us.is_empty() {
                0.0
            } else {
                sum as f64 / latency_us.len() as f64
            }
        );

        // 4) 插件语音文本处理耗时（单插件选定后调用，含权限校验与输出校验）
        mgr.set_active_text_plugin(Some("bench-plugin-0")).unwrap();
        let t = Instant::now();
        let out = mgr.transform_text_with_active_plugin("hello", None);
        assert_eq!(
            out,
            super::manager::TransformOutcome::Transformed {
                text: "HELLO".into(),
                plugins: vec!["bench-plugin-0".to_string()]
            }
        );
        println!("PERF text_transform_us={}", t.elapsed().as_micros());

        // 5) 空闲 CPU：插件运行且空闲 3 秒期间，主程序与插件进程 CPU 时间增量
        //    （注意：先重置活动时间，避免触发空闲退出。调用一次 health 让 idle 从此刻起算）
        mgr.health("bench-plugin-0").unwrap();
        let main_cpu0 = stats::cpu_time_of(std::process::id()).unwrap_or(0);
        let child_cpu0 = stats::cpu_time_of(pid).unwrap_or(0);
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let main_cpu1 = stats::cpu_time_of(std::process::id()).unwrap_or(0);
        let child_cpu1 = stats::cpu_time_of(pid).unwrap_or(0);
        // 100ns 单位 → 毫秒
        println!(
            "PERF idle_1500ms_main_cpu_ms={:.1} idle_1500ms_child_cpu_ms={:.1}",
            (main_cpu1.saturating_sub(main_cpu0)) as f64 / 10_000.0,
            (child_cpu1.saturating_sub(child_cpu0)) as f64 / 10_000.0
        );

        // 6) 空闲退出：等待超过空闲超时 3 秒后进程自动退出，资源回落
        let deadline = Instant::now() + std::time::Duration::from_secs(8);
        loop {
            if mgr.running_count() == 0 && mgr.get("bench-plugin-0").unwrap().pid.is_none() {
                break;
            }
            assert!(Instant::now() < deadline, "空闲退出未在限定时间内完成");
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let process_gone = !stats::process_alive(pid);
        let after_idle = stats::self_mem();
        let handles_after_idle = stats::self_handles();
        println!(
            "PERF idle_exit_state={:?} running={} process_gone={} handles_after_idle={} main_ws_after_idle_kb={} main_private_after_idle_kb={}",
            mgr.get("bench-plugin-0").unwrap().state,
            mgr.running_count(),
            process_gone,
            handles_after_idle,
            after_idle.working_set / 1024,
            after_idle.private_bytes / 1024
        );

        // 7) 长时间运行：连续 300 次调用 + 5 次启停循环，看内存/句柄增长
        mgr.set_enabled("bench-plugin-0", true, None).unwrap();
        mgr.start("bench-plugin-0").unwrap();
        let mem_loop0 = stats::self_mem();
        let handles_loop0 = stats::self_handles();
        for i in 0..300 {
            mgr.invoke(
                "bench-plugin-0",
                "echo",
                json!({"mode": "echo", "value": i}),
                std::time::Duration::from_secs(2),
            )
            .unwrap();
        }
        for _ in 0..5 {
            mgr.stop("bench-plugin-0").unwrap();
            mgr.start("bench-plugin-0").unwrap();
        }
        let mem_loop1 = stats::self_mem();
        let handles_loop1 = stats::self_handles();
        println!(
            "PERF long_run_300_calls main_ws_delta_kb={} main_private_delta_kb={} handles_delta={} running={}",
            (mem_loop1.working_set as i64 - mem_loop0.working_set as i64) / 1024,
            (mem_loop1.private_bytes as i64 - mem_loop0.private_bytes as i64) / 1024,
            handles_loop1 as i64 - handles_loop0 as i64,
            mgr.running_count()
        );
        mgr.shutdown();
        let _ = std::fs::remove_dir_all(&root);

        // 8) 多插件同时运行：3 个插件进程总内存
        let (mgr3, root3) = make_mgr("perf-multi", 3);
        for i in 0..3 {
            let id = format!("bench-plugin-{i}");
            mgr3.set_enabled(&id, true, None).unwrap();
            mgr3.start(&id).unwrap();
        }
        let main3 = stats::self_mem();
        let mut child_total_ws = 0u64;
        let mut child_total_private = 0u64;
        let mut pids = Vec::new();
        for i in 0..3 {
            let id = format!("bench-plugin-{i}");
            let pid = mgr3.get(&id).unwrap().pid.unwrap();
            pids.push(pid);
            let m = stats::mem_of(pid).unwrap_or_default();
            child_total_ws += m.working_set;
            child_total_private += m.private_bytes;
        }
        println!(
            "PERF multi3 main_ws_kb={} main_private_kb={} children_ws_total_kb={} children_private_total_kb={} total_ws_kb={} total_private_kb={}",
            main3.working_set / 1024,
            main3.private_bytes / 1024,
            child_total_ws / 1024,
            child_total_private / 1024,
            (main3.working_set + child_total_ws) / 1024,
            (main3.private_bytes + child_total_private) / 1024
        );
        // 全部关闭并确认进程消失
        mgr3.shutdown();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let still_alive: Vec<u32> = pids
            .into_iter()
            .filter(|&pid| stats::process_alive(pid))
            .collect();
        println!(
            "PERF after_shutdown running={} pids_still_alive={:?}",
            mgr3.running_count(),
            still_alive
        );
        let _ = std::fs::remove_dir_all(&root3);
    }
    #[cfg(not(windows))]
    {
        println!("PERF probe only runs on Windows");
    }
}
