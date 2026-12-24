//! 真实插件（AI 翻译）与 BBVoxi 插件管理器的端到端集成测试（手动运行，`--ignored`）。
//!
//! 前置：先 Release 构建插件并暂存到 `dist/plugins/bbvoxi-ai-translator/`
//! （`plugin.exe`、`settings.exe`、`plugin.json`），然后运行：
//! `cargo test --release -- --ignored ai_translator_e2e --nocapture`
//!
//! 覆盖：通过管理器安装/启用/授权/开启文本处理/翻译/失败回退/取消/禁用/卸载，
//! 全程使用本地模拟 HTTP 服务（127.0.0.1），不访问外网、不产生真实费用。

use super::manager::{PluginManager, PluginState, TransformOutcome};
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 模拟 OpenAI Chat Completions 服务：按 `delay` 延迟后返回固定译文。
///
/// 返回 `(base_url, 收到的请求数, 是否收到 Authorization 头, 停止标记)`：
/// 请求数用于断言"关闭翻译不请求 API"，密钥头用于断言"密钥确实随请求发送"。
fn spawn_mock_api(
    delay: Duration,
) -> (
    String,
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<AtomicBool>,
    Arc<AtomicBool>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定模拟服务端口失败");
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let requests_flag = Arc::clone(&requests);
    let saw_auth = Arc::new(AtomicBool::new(false));
    let saw_auth_flag = Arc::clone(&saw_auth);
    std::thread::spawn(move || {
        while !stop_flag.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    // 读请求头与请求体（直到 Content-Length 读完）
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let mut content_length = 0usize;
                    let mut header_done = false;
                    loop {
                        match stream.read(&mut tmp) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                buf.extend_from_slice(&tmp[..n]);
                                if !header_done {
                                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                                    {
                                        header_done = true;
                                        let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                                        for line in head.lines() {
                                            if let Some((k, v)) = line.split_once(':') {
                                                if k.eq_ignore_ascii_case("content-length") {
                                                    content_length = v.trim().parse().unwrap_or(0);
                                                }
                                                if k.eq_ignore_ascii_case("authorization") {
                                                    saw_auth_flag.store(true, Ordering::Release);
                                                }
                                            }
                                        }
                                    }
                                }
                                if header_done && buf.len() >= content_length + 4 {
                                    break;
                                }
                            }
                        }
                    }
                    requests_flag.fetch_add(1, Ordering::AcqRel);
                    if !delay.is_zero() {
                        std::thread::sleep(delay);
                    }
                    let body = serde_json::json!({
                        "choices": [{"message": {"role": "assistant", "content": "Let's meet at 3 p.m. today to discuss this project."}}]
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    (format!("http://{addr}/v1"), requests, saw_auth, stop)
}

fn plugin_dist_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("BBVOXI_AI_TRANSLATOR_DIR") {
        return PathBuf::from(dir);
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("dist")
        .join("plugins")
        .join("bbvoxi-ai-translator")
}

fn base_config(api_base: &str, enabled: bool, api_key_enc: &str) -> serde_json::Value {
    json!({
        "config_version": 1,
        "enabled": enabled,
        "mode": "fixed",
        "target_language": "en",
        "custom_target_language": "",
        "bidirectional_a": "zh-Hans",
        "bidirectional_b": "en",
        "style": "natural",
        "custom_prompt": "",
        "api": {
            "base_url": api_base,
            "api_key_enc": api_key_enc,
            "model": "mock-model",
            "timeout_ms": 3000,
            "temperature_enabled": false,
            "temperature": 0.3,
            "max_tokens_enabled": true,
            "max_tokens": 1024
        },
        "glossary": [],
        "debug_log": false,
        "theme": "system"
    })
}

/// 测试用的 DPAPI 密文（模拟设置窗口保存的密钥）。
fn test_key_enc() -> String {
    // 直接调插件工程导出的 secret 模块不现实（独立工程），这里用 Windows DPAPI 自己加密一次：
    // 与插件 secret.rs 同一套 API（CryptProtectData + Base64）。
    use base64::Engine as _;
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    let mut input = b"sk-e2e-test-key".to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &in_blob,
            windows::core::PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
        .expect("DPAPI 加密测试密钥失败");
    }
    let bytes = unsafe {
        let s = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(
            out.pbData as *mut core::ffi::c_void,
        )));
        s
    };
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[test]
#[ignore = "真实插件端到端测试：需先 Release 构建并暂存 dist/plugins/bbvoxi-ai-translator"]
fn ai_translator_e2e_install_translate_fail_cancel_disable_uninstall() {
    let dist = plugin_dist_dir();
    assert!(
        dist.join("plugin.json").is_file() && dist.join("plugin.exe").is_file(),
        "缺少 Release 插件产物：{}（先 cargo build --release --manifest-path plugins/bbvoxi-ai-translator/Cargo.toml --bins 并复制到 dist/plugins/bbvoxi-ai-translator）",
        dist.display()
    );
    let root = std::env::temp_dir().join(format!(
        "bbvoxi-translator-e2e-{}-{}",
        std::process::id(),
        super::protocol::next_request_id()
    ));
    let program = root.join("program");
    let data = root.join("data");
    std::fs::create_dir_all(&program).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let mgr = PluginManager::new(program.clone(), Some(data.clone()));

    // —— 1) 通过插件管理器安装本地插件 ——
    let info = mgr.install_from_dir(&dist).expect("安装应成功");
    assert_eq!(info.id, "bbvoxi-ai-translator");
    assert_eq!(info.name, "AI 翻译");
    assert_eq!(info.version, "1.0.0");
    assert!(!info.enabled, "安装后默认禁用");
    assert_eq!(info.state, PluginState::Disabled);
    assert!(info.has_settings, "应识别 settings_entry 并显示设置入口");
    assert_eq!(
        info.permissions,
        vec!["read_input_text", "return_text", "own_config"]
    );
    assert!(info.events.is_empty(), "不申请事件权限");
    assert_eq!(info.capabilities, vec!["text_transform"]);
    assert!(info.text_transform_timeout_ms == 10_000);
    assert!(program
        .join("bbvoxi-ai-translator")
        .join("settings.exe")
        .is_file());
    assert_eq!(mgr.running_count(), 0, "安装不启动进程");

    // —— 2) 启用并授权（不立即启动进程；插件语音输入需用户显式选定） ——
    let info = mgr.set_enabled("bbvoxi-ai-translator", true, None).unwrap();
    assert!(info.enabled);
    assert_eq!(info.state, PluginState::Available);
    assert!(info.pid.is_none(), "启用后按需启动，不立即启动");
    // 启用后是候选，但未选定前插件语音输入不会调用它
    assert!(mgr.is_text_transform_candidate("bbvoxi-ai-translator"));
    assert_eq!(mgr.active_text_plugin(), None);

    // —— 3) 写入配置（模拟用户保存设置：地址 + 模型 + DPAPI 加密密钥） ——
    let key_enc = test_key_enc();
    let (api_base, requests, saw_auth, stop_api) = spawn_mock_api(Duration::from_millis(30));
    mgr.write_config(
        "bbvoxi-ai-translator",
        &base_config(&api_base, true, &key_enc),
    )
    .unwrap();

    // 未选定活动文本处理插件：不调用、不启动进程（普通语音输入永远走不到这里）
    assert_eq!(
        mgr.transform_text_with_active_plugin("今天下午三点我们一起开会讨论这个项目。", None),
        TransformOutcome::KeepOriginal
    );
    assert_eq!(mgr.running_count(), 0);

    // —— 4) 用户在详情页选定该插件 → 插件语音输入翻译成功 ——
    mgr.set_active_text_plugin(Some("bbvoxi-ai-translator"))
        .unwrap();
    let outcome =
        mgr.transform_text_with_active_plugin("今天下午三点我们一起开会讨论这个项目。", None);
    let TransformOutcome::Transformed {
        text: out,
        plugins: applied,
    } = outcome
    else {
        panic!("应翻译成功，实际：{outcome:?}");
    };
    assert_eq!(out, "Let's meet at 3 p.m. today to discuss this project.");
    assert_eq!(applied, vec!["bbvoxi-ai-translator".to_string()]);
    assert!(mgr.running_count() == 1, "翻译时按需启动进程");
    let pid = mgr.get("bbvoxi-ai-translator").unwrap().pid.unwrap();
    assert!(super::process::process_alive(pid));
    // 密钥确实随请求发出（验证 DPAPI 密文 → 明文 → Authorization 头整条链路）
    assert!(
        saw_auth.load(Ordering::Acquire),
        "请求应携带 Authorization 头"
    );
    assert_eq!(requests.load(Ordering::Acquire), 1, "一次翻译只发一次请求");

    // —— 5) 关闭翻译开关（插件配置 enabled=false）：原样返回识别文本、不发请求 ——
    mgr.write_config(
        "bbvoxi-ai-translator",
        &base_config(&api_base, false, &key_enc),
    )
    .unwrap();
    let outcome = mgr.transform_text_with_active_plugin("原样文字", None);
    let TransformOutcome::Transformed { text: out, .. } = outcome else {
        panic!("插件应原样返回：{outcome:?}");
    };
    assert_eq!(out, "原样文字");
    assert_eq!(
        requests.load(Ordering::Acquire),
        1,
        "关闭翻译后不能再请求 API"
    );

    // —— 6) 失败回退：API 不可达时保留原文，不丢字 ——
    let dead_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        drop(l);
        p
    };
    let mut bad = base_config(&format!("http://127.0.0.1:{dead_port}/v1"), true, &key_enc);
    bad["api"]["timeout_ms"] = json!(1500);
    mgr.write_config("bbvoxi-ai-translator", &bad).unwrap();
    let started = Instant::now();
    assert_eq!(
        mgr.transform_text_with_active_plugin("API 不可达时保留原文", None),
        TransformOutcome::KeepOriginal,
        "失败时必须返回 KeepOriginal（由调用方保留原文）"
    );
    assert!(started.elapsed() < Duration::from_secs(4), "失败应及时返回");
    assert!(mgr.get("bbvoxi-ai-translator").unwrap().state != PluginState::Incompatible);

    // —— 7) 取消：处理期间置位取消标记 → 立刻返回 Cancelled，不输出迟到结果 ——
    stop_api.store(true, Ordering::Release);
    let (slow_api, slow_requests, _slow_auth, stop_slow) =
        spawn_mock_api(Duration::from_millis(2500));
    mgr.write_config(
        "bbvoxi-ai-translator",
        &base_config(&slow_api, true, &key_enc),
    )
    .unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let setter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        flag.store(true, Ordering::Release);
    });
    let started = Instant::now();
    let outcome = mgr.transform_text_with_active_plugin("需要取消的文字", Some(&cancel));
    setter.join().unwrap();
    assert_eq!(outcome, TransformOutcome::Cancelled);
    assert!(
        started.elapsed() < Duration::from_millis(1200),
        "取消应尽快返回，不等 2.5 秒慢请求：{:?}",
        started.elapsed()
    );
    assert_eq!(
        slow_requests.load(Ordering::Acquire),
        1,
        "取消前应已发出一请求且不重试"
    );
    stop_slow.store(true, Ordering::Release);
    // 取消后插件仍可用：换回正常模拟服务，下一次翻译拿到自己的结果
    let (api_base2, _req2, _auth2, stop_api2) = spawn_mock_api(Duration::from_millis(20));
    mgr.write_config(
        "bbvoxi-ai-translator",
        &base_config(&api_base2, true, &key_enc),
    )
    .unwrap();
    let outcome = mgr.transform_text_with_active_plugin("取消之后的新请求", None);
    let TransformOutcome::Transformed { text: out, .. } = outcome else {
        panic!("取消后的新请求应成功：{outcome:?}");
    };
    assert_eq!(out, "Let's meet at 3 p.m. today to discuss this project.");
    stop_api2.store(true, Ordering::Release);

    // —— 8) 禁用：进程停止、配置保留、不再是候选 ——
    let info = mgr
        .set_enabled("bbvoxi-ai-translator", false, None)
        .unwrap();
    assert!(!info.enabled);
    assert_eq!(info.state, PluginState::Disabled);
    assert_eq!(mgr.running_count(), 0);
    assert!(
        !super::process::process_alive(pid),
        "禁用后插件进程必须退出"
    );
    assert!(data
        .join("bbvoxi-ai-translator")
        .join("config.json")
        .is_file());
    assert!(!mgr.is_text_transform_candidate("bbvoxi-ai-translator"));
    assert!(mgr.active_text_plugin_ready().is_none());
    assert_eq!(
        mgr.transform_text_with_active_plugin("禁用后不能调用", None),
        TransformOutcome::KeepOriginal
    );

    // —— 9) 更新（同 ID 新版本号）：保留用户配置、旧进程已停、新版本可用 ——
    let src_v2 = root.join("src-v2").join("bbvoxi-ai-translator");
    std::fs::create_dir_all(&src_v2).unwrap();
    for name in ["plugin.exe", "settings.exe", "plugin.json"] {
        std::fs::copy(dist.join(name), src_v2.join(name)).unwrap();
    }
    let mut manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(src_v2.join("plugin.json")).unwrap())
            .unwrap();
    manifest["version"] = json!("1.0.1");
    std::fs::write(src_v2.join("plugin.json"), manifest.to_string()).unwrap();
    let updated = mgr.install_from_dir(&src_v2).expect("更新应成功");
    assert_eq!(updated.version, "1.0.1");
    assert_eq!(
        mgr.read_config("bbvoxi-ai-translator")["api"]["model"],
        json!("mock-model"),
        "更新必须保留用户配置"
    );
    assert_eq!(mgr.running_count(), 0);

    // —— 10) 卸载：停止进程、删除程序目录；默认保留用户配置 ——
    let summary = mgr.uninstall("bbvoxi-ai-translator", false).unwrap();
    assert!(summary.data_kept);
    assert!(!program.join("bbvoxi-ai-translator").exists());
    assert!(mgr.list().is_empty());
    assert!(data
        .join("bbvoxi-ai-translator")
        .join("config.json")
        .is_file());
    // 彻底卸载（连同配置）
    mgr.install_from_dir(&dist).unwrap();
    let summary = mgr.uninstall("bbvoxi-ai-translator", true).unwrap();
    assert!(!summary.data_kept);
    assert!(!data.join("bbvoxi-ai-translator").exists());

    mgr.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

/// 正式插件的清单必须通过宿主清单校验规则（不依赖 exe 是否已构建：只解析校验字段）。
#[test]
fn ai_translator_manifest_passes_host_validation() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins")
        .join("bbvoxi-ai-translator");
    let text = std::fs::read_to_string(dir.join("plugin.json"))
        .expect("源码树中应存在 plugins/bbvoxi-ai-translator/plugin.json");
    let m = super::manifest::parse_manifest_str(&text).expect("正式插件清单必须通过宿主校验");
    assert_eq!(m.id, "bbvoxi-ai-translator");
    assert_eq!(m.name, "AI 翻译");
    assert_eq!(m.version, "1.0.0");
    assert_eq!(m.api_version, 1);
    assert_eq!(m.capabilities, vec!["text_transform"]);
    assert!(m.events.is_empty(), "不订阅事件（最小权限）");
    assert_eq!(
        m.permissions,
        vec!["read_input_text", "return_text", "own_config"]
    );
    assert!(!m.enabled_by_default, "不得默认启用");
    assert_eq!(m.entry, "plugin.exe");
    assert_eq!(m.settings_entry.as_deref(), Some("settings.exe"));
    assert_eq!(m.config_file, "config.json");
    // 文本处理超时声明在宿主允许范围内（在线翻译需要比旧默认 1.5 秒更长）
    assert_eq!(m.text_transform_timeout_ms, Some(10_000));
    assert_eq!(m.text_transform_timeout(), Duration::from_secs(10));
    assert!(super::manifest::check_api_compatible(m.api_version).is_ok());
    // 目录名必须与 id 一致
    assert_eq!(dir.file_name().unwrap().to_str().unwrap(), m.id);
}

/// 插件异常（进程被杀/配置损坏）不影响主程序：下一次翻译失败保留原文，管理器仍可正常服务。
#[test]
#[ignore = "真实插件端到端测试：需先 Release 构建并暂存 dist/plugins/bbvoxi-ai-translator"]
fn ai_translator_crash_and_broken_config_do_not_break_host() {
    let dist = plugin_dist_dir();
    assert!(dist.join("plugin.exe").is_file(), "缺少 Release 插件产物");
    let root = std::env::temp_dir().join(format!(
        "bbvoxi-translator-fault-{}-{}",
        std::process::id(),
        super::protocol::next_request_id()
    ));
    let program = root.join("program");
    let data = root.join("data");
    std::fs::create_dir_all(&program).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let mgr = PluginManager::new(program, Some(data.clone()));
    mgr.install_from_dir(&dist).unwrap();
    mgr.set_enabled("bbvoxi-ai-translator", true, None).unwrap();
    mgr.set_active_text_plugin(Some("bbvoxi-ai-translator"))
        .unwrap();
    let key_enc = test_key_enc();
    let (api_base, _req, _auth, stop_api) = spawn_mock_api(Duration::from_millis(20));
    mgr.write_config(
        "bbvoxi-ai-translator",
        &base_config(&api_base, true, &key_enc),
    )
    .unwrap();
    // 先成功一次，确保进程在运行（原文要足够长，模拟译文约 50 字符，过短会触发异常长度校验）
    let outcome =
        mgr.transform_text_with_active_plugin("今天下午三点我们一起开会讨论这个项目。", None);
    assert!(matches!(outcome, TransformOutcome::Transformed { .. }));
    let pid = mgr.get("bbvoxi-ai-translator").unwrap().pid.unwrap();

    // 强行杀掉插件进程（模拟插件崩溃）
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(h, 1);
                let _ = CloseHandle(h);
            }
        }
    }
    std::thread::sleep(Duration::from_millis(150));
    // 下一次调用：宿主按需重启插件并成功（不会卡死、不会崩溃）
    let outcome =
        mgr.transform_text_with_active_plugin("崩溃之后的下一次请求需要重新启动插件进程", None);
    assert!(
        matches!(outcome, TransformOutcome::Transformed { .. }),
        "崩溃后下一次调用应能按需重启并成功：{outcome:?}"
    );

    // 损坏的配置文件：宿主配置存储会自动另存 .bad 并按空配置/上次握手快照继续
    // （插件可能按"关闭翻译"原样返回，也可能沿用上次有效的配置快照；关键是不崩溃、
    //  不产生乱码/半截结果，宿主功能保持正常）
    let cfg_path = data.join("bbvoxi-ai-translator").join("config.json");
    std::fs::write(&cfg_path, "{ broken json").unwrap();
    let outcome = mgr.transform_text_with_active_plugin("配置损坏时保留原文", None);
    match outcome {
        TransformOutcome::KeepOriginal => {}
        TransformOutcome::Transformed { text, .. } => assert!(
            text == "配置损坏时保留原文"
                || text == "Let's meet at 3 p.m. today to discuss this project.",
            "损坏配置不能产生错的译文：{text}"
        ),
        TransformOutcome::Cancelled => panic!("不应被取消"),
    }
    assert!(
        data.join("bbvoxi-ai-translator")
            .join("config.json.bad")
            .is_file(),
        "损坏的配置应先另存备份"
    );
    // 损坏之后主程序与插件仍可正常服务：恢复有效配置后再次翻译成功
    mgr.write_config(
        "bbvoxi-ai-translator",
        &base_config(&api_base, true, &key_enc),
    )
    .unwrap();
    let outcome = mgr.transform_text_with_active_plugin("配置恢复后的翻译请求", None);
    let TransformOutcome::Transformed { text: out, .. } = outcome else {
        panic!("恢复配置后应能正常翻译：{outcome:?}");
    };
    assert_eq!(out, "Let's meet at 3 p.m. today to discuss this project.");
    stop_api.store(true, Ordering::Release);
    mgr.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}
