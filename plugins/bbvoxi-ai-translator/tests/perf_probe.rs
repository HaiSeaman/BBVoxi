//! AI 翻译插件性能/资源实测（手动运行，`--ignored`，使用 Release 版本数据最准确）。
//!
//! 运行：
//! `cargo test --release --manifest-path plugins/bbvoxi-ai-translator/Cargo.toml --test perf_probe -- --ignored --nocapture`
//!
//! 测量口径：
//! - 插件启动时间：拉起 `plugin.exe` 到收到 `hello` 响应（含进程创建）；
//! - 空闲内存：启动并握手后静置 1 秒的工作集/私有内存（GetProcessMemoryInfo）；
//! - 空载 CPU：静置 2 秒期间插件进程的内核+用户 CPU 时间增量（期望 ≈ 0）；
//! - 设置窗口内存：拉起 `settings.exe` 静置后的工作集（Win32 进程统计；无法在无桌面会话下
//!   测量时如实标注）；
//! - API 请求耗时：本地模拟服务（127.0.0.1）的纯远程往返耗时；
//! - 翻译端到端耗时：`task` 请求 → 响应（含本地提示词构建、IPC、JSON 解析、结果校验）；
//! - 连续调用后的内存变化：连续 200 次翻译前后插件工作集/私有内存。

mod support;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bbvoxi_ai_translator::config::Config;
use serde_json::{json, Value};
use support::{MockApi, MockResponse};

#[cfg(windows)]
mod stats {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    #[derive(Default, Clone, Copy)]
    pub struct Mem {
        pub ws: u64,
        pub private: u64,
    }

    pub fn mem_of(pid: u32) -> Mem {
        unsafe {
            let Ok(h): Result<HANDLE, _> =
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            else {
                return Mem::default();
            };
            let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
            let ok = GetProcessMemoryInfo(
                h,
                &mut pmc as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            )
            .is_ok();
            let _ = CloseHandle(h);
            if ok {
                Mem {
                    ws: pmc.WorkingSetSize as u64,
                    private: pmc.PrivateUsage as u64,
                }
            } else {
                Mem::default()
            }
        }
    }

    pub fn cpu_ms(pid: u32) -> Option<f64> {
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
            Some((k + u) as f64 / 10_000.0)
        }
    }

    pub fn process_alive(pid: u32) -> bool {
        unsafe {
            use windows::Win32::System::Threading::GetExitCodeProcess;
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

struct Host {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Host {
    fn spawn(data_dir: &std::path::Path) -> Self {
        let exe = env!("CARGO_BIN_EXE_plugin");
        let mut child = Command::new(exe)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("BBVOXI_PLUGIN_DATA_DIR", data_dir)
            .env("BBVOXI_PLUGIN_CONFIG", data_dir.join("config.json"))
            .spawn()
            .expect("应能启动 plugin.exe");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if tx.send(line.clone()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            lines: rx,
        }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn send(&mut self, value: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(format!("{value}\n").as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    fn recv_raw(&mut self, timeout: Duration) -> Option<Value> {
        let line = self.lines.recv_timeout(timeout).ok()?;
        let text = line.trim();
        if text.is_empty() {
            return None;
        }
        serde_json::from_str(text).ok()
    }

    fn recv_response(&mut self, id: &str, timeout: Duration, config: &Config) -> Value {
        let deadline = Instant::now() + timeout;
        loop {
            let remain = deadline.saturating_duration_since(Instant::now());
            let value = self
                .recv_raw(remain)
                .unwrap_or_else(|| panic!("等待响应 {id} 超时"));
            if let Some(kind) = value.get("kind").and_then(Value::as_str) {
                let req_id = value.get("id").and_then(Value::as_str).unwrap_or("");
                if kind == "config_get" {
                    self.send(&json!({
                        "id": req_id, "status": "ok",
                        "data": serde_json::to_value(config).unwrap()
                    }));
                }
                continue;
            }
            if value.get("id").and_then(Value::as_str) == Some(id) {
                return value;
            }
        }
    }

    fn hello(&mut self, config: &Config) -> Value {
        self.send(&json!({
            "api_version": 1, "id": "host-1", "kind": "hello",
            "data": {
                "plugin_id": "bbvoxi-ai-translator",
                "host_version": "1.10.0-test",
                "api_version": 1,
                "capabilities": ["text_transform"],
                "events": [],
                "permissions": ["read_input_text", "return_text", "own_config"],
                "config": serde_json::to_value(config).unwrap(),
            },
            "timeout_ms": 3000
        }));
        self.recv_response("host-1", Duration::from_secs(2), config)
    }

    fn translate(&mut self, id: &str, text: &str, config: &Config) -> Value {
        self.send(&json!({
            "api_version": 1, "id": id, "kind": "task",
            "data": {"capability": "text_transform", "payload": {"text": text, "mode": ""}},
            "timeout_ms": 10000
        }));
        self.recv_response(id, Duration::from_secs(10), config)
    }

    fn shutdown(mut self) {
        self.send(&json!({"api_version": 1, "id": "bye", "kind": "shutdown", "data": null, "timeout_ms": 2000}));
        let _ = self.recv_raw(Duration::from_secs(2));
        self.stdin.take();
        let _ = self.child.wait();
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[test]
#[ignore = "性能实测（Release 下运行并加 --nocapture 查看 PERF 数据）"]
fn translator_perf_probe() {
    #[cfg(not(windows))]
    {
        println!("PERF probe only runs on Windows");
        return;
    }
    #[cfg(windows)]
    {
        let dir =
            std::env::temp_dir().join(format!("bbvoxi-translator-perf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        println!(
            "PERF build={}",
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            }
        );

        // 1) 本地模拟 API：固定 0ms 延迟（纯本地往返基线）
        let api = MockApi::start(|_| {
            MockResponse::ok_content("Let's meet at 3 p.m. today to discuss this project.")
        });
        let mut cfg = Config {
            enabled: true,
            mode: "fixed".into(),
            target_language: "en".into(),
            ..Config::default()
        };
        cfg.api.base_url = api.base_url();
        cfg.api.model = "mock-model".into();
        cfg.api.timeout_ms = 5000;
        cfg.api.api_key_enc = bbvoxi_ai_translator::secret::protect("sk-perf-key").unwrap();
        let src = "今天下午三点我们一起开会讨论这个项目。";
        let n = 60usize;

        // 2) 纯本地翻译（不经 HTTP：智能模式原文已是目标语言 → 只走本地判断），
        //    与纯远程 API 往返分开测量
        let local_api = MockApi::start(|_| MockResponse::ok_content("ok"));
        let mut local_cfg = cfg.clone();
        local_cfg.mode = "smart".into();
        local_cfg.target_language = "en".into();
        let local_src = "This is already English with the best words.";
        let mut local_ns: Vec<f64> = Vec::with_capacity(n);
        for _ in 0..n {
            let t = Instant::now();
            let out = bbvoxi_ai_translator::translate::translate_with_cancel(
                &local_cfg, local_src, None, None,
            );
            assert!(!out.translated && out.error.is_none());
            local_ns.push(t.elapsed().as_secs_f64() * 1e6);
        }
        local_ns.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "PERF local_only_us p50={:.1} p95={:.1} mean={:.1}",
            percentile(&local_ns, 0.5),
            percentile(&local_ns, 0.95),
            local_ns.iter().sum::<f64>() / local_ns.len() as f64
        );
        drop(local_api);

        // 3) 插件启动时间（拉起进程 + 握手），测 5 次
        let mut starts_ms: Vec<f64> = Vec::new();
        for _ in 0..5 {
            let t = Instant::now();
            let mut host = Host::spawn(&dir);
            let hello = host.hello(&cfg);
            assert_eq!(hello["status"], "ok");
            starts_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            host.shutdown();
        }
        starts_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "PERF start_ms n={} min={:.1} p50={:.1} max={:.1}",
            starts_ms.len(),
            starts_ms[0],
            percentile(&starts_ms, 0.5),
            starts_ms[starts_ms.len() - 1]
        );

        // 4) 长驻进程：空闲内存、空载 CPU、API 耗时、端到端耗时、连续调用内存变化
        let t = Instant::now();
        let mut host = Host::spawn(&dir);
        assert_eq!(host.hello(&cfg)["status"], "ok");
        let hello_ms = t.elapsed().as_secs_f64() * 1000.0;
        let pid = host.pid();
        std::thread::sleep(Duration::from_millis(800));
        let idle = stats::mem_of(pid);
        println!(
            "PERF spawn_to_hello_ms={hello_ms:.1} pid={pid} idle_ws_kb={} idle_private_kb={}",
            idle.ws / 1024,
            idle.private / 1024
        );

        // 空载 CPU：静置 2 秒（插件在读 stdin 上阻塞，预期 0）
        let cpu0 = stats::cpu_ms(pid).unwrap_or(0.0);
        std::thread::sleep(Duration::from_millis(2000));
        let cpu1 = stats::cpu_ms(pid).unwrap_or(0.0);
        println!("PERF idle_2000ms_cpu_ms={:.2}", cpu1 - cpu0);

        // 5) 端到端翻译耗时（含 IPC + config_get + 本地模拟 API）+ API 耗时
        let mut e2e_ms: Vec<f64> = Vec::with_capacity(n);
        let mut api_ns: Vec<f64> = Vec::with_capacity(n);
        for i in 0..n {
            let id = format!("p-{i}");
            let started = Instant::now();
            let resp = host.translate(&id, src, &cfg);
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(resp["status"], "ok", "{resp}");
            e2e_ms.push(elapsed);
            // 纯 API 往返：同一插件进程内、同一模拟服务、同一超时，单独测一次不带 IPC 的路径
            let t = Instant::now();
            let res = bbvoxi_ai_translator::translate::translate_test_with_key(
                &cfg,
                "sk-perf-key",
                src,
                None,
            );
            assert!(res.translated, "{:?}", res.error);
            api_ns.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        e2e_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        api_ns.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "PERF translate_e2e_ms n={} p50={:.2} p95={:.2} p99={:.2} mean={:.2}",
            e2e_ms.len(),
            percentile(&e2e_ms, 0.5),
            percentile(&e2e_ms, 0.95),
            percentile(&e2e_ms, 0.99),
            e2e_ms.iter().sum::<f64>() / e2e_ms.len() as f64
        );
        println!(
            "PERF remote_api_ms n={} p50={:.2} p95={:.2} mean={:.2}",
            api_ns.len(),
            percentile(&api_ns, 0.5),
            percentile(&api_ns, 0.95),
            api_ns.iter().sum::<f64>() / api_ns.len() as f64
        );
        println!(
            "PERF local_overhead_per_call_ms={:.2} (端到端中位数 − 纯远程 API 中位数)",
            percentile(&e2e_ms, 0.5) - percentile(&api_ns, 0.5)
        );

        // 6) 连续 200 次翻译 + 若干取消，检查内存/线程是否增长
        let mem0 = stats::mem_of(pid);
        for i in 0..200 {
            let id = format!("loop-{i}");
            let resp = host.translate(&id, src, &cfg);
            assert_eq!(resp["status"], "ok");
        }
        std::thread::sleep(Duration::from_millis(300));
        let mem1 = stats::mem_of(pid);
        println!(
            "PERF after_200_calls ws_kb={} (delta_kb={}) private_kb={} (delta_kb={}) alive={}",
            mem1.ws / 1024,
            (mem1.ws as i64 - mem0.ws as i64) / 1024,
            mem1.private / 1024,
            (mem1.private as i64 - mem0.private as i64) / 1024,
            stats::process_alive(pid)
        );
        host.shutdown();

        // 7) 设置窗口内存：拉起 settings.exe 静置后测工作集，然后结束进程
        let settings_exe = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            })
            .join("settings.exe");
        if settings_exe.is_file() {
            // 用临时配置路径，不触碰真实用户数据
            let mut child = Command::new(&settings_exe)
                .env("BBVOXI_PLUGIN_CONFIG", dir.join("settings-config.json"))
                .env("BBVOXI_PLUGIN_DATA_DIR", &dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("应能启动 settings.exe");
            std::thread::sleep(Duration::from_millis(1500));
            if let Some(status) = child.try_wait().unwrap() {
                println!(
                    "PERF settings_window unavailable_in_this_session (exited early: {:?})",
                    status.code()
                );
            } else {
                let m = stats::mem_of(child.id());
                println!(
                    "PERF settings_window ws_kb={} private_kb={}",
                    m.ws / 1024,
                    m.private / 1024
                );
                let _ = child.kill();
                let _ = child.wait();
            }
        } else {
            println!(
                "PERF settings_window skipped (missing {})",
                settings_exe.display()
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
        let _ = Arc::new(());
    }
}
