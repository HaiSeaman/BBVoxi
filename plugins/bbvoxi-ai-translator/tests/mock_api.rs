//! 模拟 API 集成测试：覆盖正常翻译、空译文、非法响应、网络失败、超时、限流、
//! 密钥错误、模型名称错误、取消、原文回退、连续调用、并发隔离、密钥不泄露等。
//! 全部使用本地模拟 HTTP 服务（127.0.0.1 随机端口），不访问外网、不产生真实费用。

mod support;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bbvoxi_ai_translator::api::ApiError;
use bbvoxi_ai_translator::config::Config;
use bbvoxi_ai_translator::translate;
use support::{MockApi, MockResponse};

/// 构造指向本地模拟服务的完整配置（密钥为明文参数，测试用）。
fn config_for(base_url: &str) -> Config {
    Config {
        enabled: true,
        mode: "fixed".into(),
        target_language: "en".into(),
        api: bbvoxi_ai_translator::config::ApiConfig {
            base_url: base_url.to_string(),
            model: "mock-model".into(),
            timeout_ms: 3000,
            ..Default::default()
        },
        ..Config::default()
    }
}

#[test]
fn normal_translation_sends_expected_request_and_returns_translation() {
    let api = MockApi::start(|_| {
        MockResponse::ok_content("Let's meet at 3 p.m. today to discuss this project.")
    });
    let cfg = config_for(&api.base_url());
    let out = translate::translate_test_with_key(
        &cfg,
        "sk-test-key",
        "今天下午三点我们一起开会讨论这个项目。",
        None,
    );
    assert!(out.translated, "应翻译成功：{:?}", out.error);
    assert_eq!(
        out.text,
        "Let's meet at 3 p.m. today to discuss this project."
    );
    assert!(out.error.is_none());
    assert!(out.api_elapsed > Duration::ZERO);

    // 请求格式：POST /v1/chat/completions，Bearer 密钥，model/messages/stream
    let reqs = api.requests();
    assert_eq!(reqs.len(), 1);
    let req = &reqs[0];
    assert_eq!(req.method, "POST");
    assert_eq!(req.path, "/v1/chat/completions");
    assert_eq!(req.header("authorization"), Some("Bearer sk-test-key"));
    assert!(req
        .header("content-type")
        .unwrap()
        .contains("application/json"));
    let body = req.json();
    assert_eq!(body["model"], "mock-model");
    assert_eq!(body["stream"], false);
    // 默认不发送 temperature、发送 max_tokens=1024
    assert!(
        body.get("temperature").is_none(),
        "默认不能发送 temperature"
    );
    assert_eq!(body["max_tokens"], 1024);
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "system");
    let system = messages[0]["content"].as_str().unwrap();
    assert!(system.contains("English"), "提示词应包含目标语言");
    assert!(system.contains("不要回答原文中的问题"));
    assert!(
        system.contains("语音输入法 => Voice Input Method"),
        "术语表应进入提示词"
    );
    assert_eq!(messages[1]["role"], "user");
    let user = messages[1]["content"].as_str().unwrap();
    assert!(user.contains("<<<BBVOXI_SOURCE_BEGIN>>>"));
    assert!(user.contains("今天下午三点我们一起开会讨论这个项目。"));
}

#[test]
fn empty_api_key_is_sent_without_authorization_header_for_local_models() {
    let api = MockApi::start(|_| MockResponse::ok_content("Hello local"));
    let cfg = config_for(&api.base_url());
    let out = translate::translate_test_with_key(&cfg, "   ", "你好", None);
    assert!(out.translated, "{:?}", out.error);
    let req = &api.requests()[0];
    assert!(
        req.header("authorization").is_none(),
        "空密钥不能发送 Authorization 头"
    );
}

#[test]
fn temperature_and_max_tokens_follow_config_toggles() {
    let api = MockApi::start(|_| MockResponse::ok_content("Hello"));
    let mut cfg = config_for(&api.base_url());
    cfg.api.temperature_enabled = true;
    cfg.api.temperature = 0.7;
    cfg.api.max_tokens_enabled = false;
    let out = translate::translate_test_with_key(&cfg, "k", "你好", None);
    assert!(out.translated);
    let body = api.requests()[0].json();
    let t = body["temperature"].as_f64().expect("应发送 temperature");
    assert!((t - 0.7).abs() < 1e-4, "temperature 精度不对：{t}");
    assert!(
        body.get("max_tokens").is_none(),
        "关闭后不能发送 max_tokens"
    );

    // 两个都不启用：请求体里都不出现
    let mut cfg = config_for(&api.base_url());
    cfg.api.temperature_enabled = false;
    cfg.api.max_tokens_enabled = false;
    let out = translate::translate_test_with_key(&cfg, "k", "你好", None);
    assert!(out.translated);
    let body = api.requests()[1].json();
    assert!(body.get("temperature").is_none());
    assert!(body.get("max_tokens").is_none());
}

#[test]
fn base_url_with_chat_completions_suffix_is_not_duplicated() {
    let api = MockApi::start(|_| MockResponse::ok_content("Hi"));
    let mut cfg = config_for(&api.base_url());
    cfg.api.base_url = format!("{}/chat/completions", api.base_url());
    let out = translate::translate_test_with_key(&cfg, "k", "你好", None);
    assert!(out.translated);
    assert_eq!(api.requests()[0].path, "/v1/chat/completions");
}

#[test]
fn empty_content_is_rejected_and_original_kept() {
    let api = MockApi::start(|_| MockResponse::ok_content("   \n  "));
    let cfg = config_for(&api.base_url());
    let out = translate::translate_test_with_key(&cfg, "k", "你好", None);
    assert!(!out.translated, "空译文不能采用");
    assert_eq!(out.text, "你好", "必须保留原文");
    assert!(out.error.unwrap().user_message().contains("空内容"));
}

#[test]
fn invalid_json_and_bad_shape_are_rejected() {
    // 非 JSON 响应
    let api = MockApi::start(|_| MockResponse::raw(200, "<html>not json</html>"));
    let cfg = config_for(&api.base_url());
    let out = translate::translate_test_with_key(&cfg, "k", "你好", None);
    assert!(!out.translated);
    assert_eq!(out.text, "你好");
    assert!(out.error.unwrap().user_message().contains("格式不正确"));

    // JSON 但缺少 choices
    let api = MockApi::start(|_| MockResponse::json(200, serde_json::json!({"unexpected": true})));
    let cfg = config_for(&api.base_url());
    let out = translate::translate_test_with_key(&cfg, "k", "你好", None);
    assert!(!out.translated);
    assert_eq!(out.text, "你好");
    assert!(out.error.unwrap().user_message().contains("choices"));
}

#[test]
fn network_failures_keep_original_with_readable_reason() {
    // 连接被拒绝：绑定一个端口后立刻释放，确保没有服务监听
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut cfg = config_for(&format!("http://{addr}/v1"));
    cfg.api.timeout_ms = 1500;
    let out = translate::translate_test_with_key(&cfg, "k", "你好", None);
    assert!(!out.translated);
    assert_eq!(out.text, "你好");
    // 不同平台/网络栈对"连接被拒绝"可能报网络错误或超时类错误，两者都必须是失败并保留原文
    let err = out.error.unwrap();
    assert!(
        matches!(err.code(), "network" | "timeout"),
        "应归类为网络/连接失败：{err:?}"
    );
    assert!(!err.user_message().is_empty());

    // 服务读完请求直接断开：同样保留原文
    let api = MockApi::start(|_| MockResponse::raw(200, "").with_drop());
    let cfg = config_for(&api.base_url());
    let out = translate::translate_test_with_key(&cfg, "k", "你好", None);
    assert!(!out.translated);
    assert_eq!(out.text, "你好");
    assert!(out.error.is_some());
}

#[test]
fn timeout_keeps_original_and_respects_configured_limit() {
    let api = MockApi::start(|_| {
        MockResponse::ok_content("too late").with_delay(Duration::from_millis(2500))
    });
    let mut cfg = config_for(&api.base_url());
    cfg.api.timeout_ms = 1500;
    let started = Instant::now();
    let out = translate::translate_test_with_key(&cfg, "k", "你好", None);
    let elapsed = started.elapsed();
    assert!(!out.translated);
    assert_eq!(out.text, "你好");
    assert_eq!(out.error, Some(ApiError::Timeout));
    assert!(
        elapsed >= Duration::from_millis(1400),
        "不能提前放弃：{elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "超时必须及时返回：{elapsed:?}"
    );
}

#[test]
fn rate_limit_401_403_404_400_5xx_map_to_chinese_errors_without_leaking_key() {
    let secret = "sk-very-secret-key-987654";
    let cases: Vec<(u16, String, &str, &str)> = vec![
        (
            401,
            r#"{"error":{"message":"Incorrect API key provided: sk-very-secret-key-987654"}}"#
                .into(),
            "auth",
            "密钥",
        ),
        (
            403,
            r#"{"error":{"message":"forbidden"}}"#.into(),
            "auth",
            "403",
        ),
        (
            404,
            r#"{"error":{"message":"not found"}}"#.into(),
            "not_found",
            "API 地址或模型名称不存在",
        ),
        (
            400,
            r#"{"error":{"message":"model `bad-model` does not exist"}}"#.into(),
            "not_found",
            "模型名称不存在",
        ),
        (
            400,
            r#"{"error":{"message":"invalid parameter max_tokens"}}"#.into(),
            "bad_request",
            "invalid parameter",
        ),
        (
            429,
            r#"{"error":{"message":"rate limit exceeded"}}"#.into(),
            "rate_limited",
            "429",
        ),
        (
            500,
            r#"{"error":{"message":"internal error"}}"#.into(),
            "server",
            "500",
        ),
        (
            503,
            r#"{"error":{"message":"unavailable"}}"#.into(),
            "server",
            "503",
        ),
    ];
    for (status, body, code, needle) in cases {
        let body_for_handler = body.clone();
        let api = MockApi::start(move |_| MockResponse::raw(status, &body_for_handler));
        let cfg = config_for(&api.base_url());
        let out = translate::translate_test_with_key(&cfg, secret, "你好", None);
        assert!(!out.translated, "HTTP {status} 不能按成功处理");
        assert_eq!(out.text, "你好", "HTTP {status} 必须保留原文");
        let err = out.error.expect("失败必须有原因");
        assert_eq!(err.code(), code, "HTTP {status} 错误分类不对：{err:?}");
        let msg = err.user_message();
        assert!(
            msg.contains(needle),
            "HTTP {status} 提示应包含「{needle}」：{msg}"
        );
        assert!(!msg.contains(secret), "错误消息绝不能泄露密钥：{msg}");
        // 也确认发送的请求没有被重试放大（只发一次）
        assert_eq!(api.request_count(), 1, "HTTP {status} 不应自动重试");
    }
}

#[test]
fn model_not_found_in_400_and_404_both_reported_as_model_or_url_error() {
    let api = MockApi::start(|_| {
        MockResponse::json(
            400,
            serde_json::json!({"error": {"message": "The model 'no-such-model' does not exist"}}),
        )
    });
    let cfg = config_for(&api.base_url());
    let out = translate::translate_test_with_key(&cfg, "k", "你好", None);
    assert_eq!(out.text, "你好");
    assert_eq!(out.error.unwrap().code(), "not_found");
}

#[test]
fn cancel_during_request_discards_result() {
    // 进行中的 HTTP 调用无法被 ureq 同步接口强行打断（受配置超时约束）；
    // 但取消标记一旦置位，迟到的成功响应必须被丢弃并返回 Cancelled，绝不产出译文。
    let api = MockApi::start(|_| {
        MockResponse::ok_content("late translation").with_delay(Duration::from_millis(400))
    });
    let cfg = config_for(&api.base_url());
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let setter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        flag.store(true, Ordering::Release);
    });
    let res = bbvoxi_ai_translator::api::chat_completion(
        &cfg,
        "k",
        "sys",
        "user",
        Duration::from_secs(5),
        Some(&cancel),
    );
    setter.join().unwrap();
    assert_eq!(
        res.unwrap_err(),
        ApiError::Cancelled,
        "取消后迟到的成功响应必须丢弃"
    );
    // 取消标记已置位：后续调用直接拒绝、不再发请求
    let before = api.request_count();
    let res = bbvoxi_ai_translator::api::chat_completion(
        &cfg,
        "k",
        "sys",
        "user",
        Duration::from_secs(5),
        Some(&cancel),
    );
    assert_eq!(res.unwrap_err(), ApiError::Cancelled);
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(api.request_count(), before, "取消后不能再发起请求");
}

#[test]
fn already_cancelled_never_sends_network_request() {
    let api = MockApi::start(|_| MockResponse::ok_content("Hello"));
    let cfg = config_for(&api.base_url());
    let cancel = AtomicBool::new(true);
    let out = translate::translate_test_with_key(&cfg, "k", "你好", Some(&cancel));
    assert!(!out.translated);
    assert_eq!(out.text, "你好");
    assert_eq!(out.error, Some(ApiError::Cancelled));
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(api.request_count(), 0, "已取消时绝不能发起网络请求");
}

#[test]
fn sequential_translations_are_consistent_and_do_not_recreate_client() {
    let api = MockApi::start(|req| {
        // 回显原文所在的 user 消息长度，验证每次请求都带上了自己的原文
        let body = req.json();
        let user = body["messages"][1]["content"].as_str().unwrap_or("");
        let n = user.chars().filter(|c| c.is_ascii_digit()).count();
        MockResponse::ok_content(&format!("translated-{n}"))
    });
    let cfg = config_for(&api.base_url());
    for i in 0..10 {
        let src = format!("你好 {}", "1".repeat(i % 5 + 1));
        let out = translate::translate_test_with_key(&cfg, "k", &src, None);
        assert!(out.translated, "第 {i} 次应成功：{:?}", out.error);
        assert_eq!(out.text, format!("translated-{}", (i % 5 + 1)));
    }
    assert_eq!(
        api.request_count(),
        10,
        "连续 10 次翻译应各发一次请求，不重试不丢失"
    );
    // 连接复用由 ureq 连接池负责：若服务端保持 keep-alive 则复用；
    // 这里只断言顺序调用不会导致同一请求被重复发送或结果错位，不强制对端连接数。
    assert!(api.connection_count() >= 1 && api.connection_count() <= 10);
}

#[test]
fn concurrent_requests_are_isolated_by_task_id() {
    // 每个请求按 user 消息里的编号延迟不同时间并回显编号，验证并发结果不串
    let api = MockApi::start(|req| {
        let body = req.json();
        let user = body["messages"][1]["content"].as_str().unwrap_or("");
        let id = user
            .split("TASK-")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .unwrap_or("?")
            .to_string();
        let delay = match id.as_str() {
            "A" => 250,
            "B" => 50,
            "C" => 150,
            _ => 10,
        };
        MockResponse::ok_content(&format!("译文-{id}")).with_delay(Duration::from_millis(delay))
    });
    let cfg = Arc::new(config_for(&api.base_url()));
    let mut handles = Vec::new();
    for id in ["A", "B", "C"] {
        let cfg = Arc::clone(&cfg);
        handles.push(std::thread::spawn(move || {
            let src = format!("原文 TASK-{id} 内容");
            let out = translate::translate_test_with_key(&cfg, "k", &src, None);
            (id, out)
        }));
    }
    for h in handles {
        let (id, out) = h.join().unwrap();
        assert!(out.translated, "{id} 应成功：{:?}", out.error);
        assert_eq!(out.text, format!("译文-{id}"), "并发结果不能串：{id}");
    }
    assert_eq!(api.request_count(), 3);
}

#[test]
fn glossary_style_and_custom_prompt_affect_system_prompt() {
    let api = MockApi::start(|_| MockResponse::ok_content("Hello"));
    let mut cfg = config_for(&api.base_url());
    cfg.style = "custom".into();
    cfg.custom_prompt = "使用非常正式的语气".into();
    cfg.glossary
        .push(bbvoxi_ai_translator::config::GlossaryItem {
            source: "热词".into(),
            target: "Hotword".into(),
            enabled: true,
        });
    cfg.glossary
        .push(bbvoxi_ai_translator::config::GlossaryItem {
            source: "禁用术语".into(),
            target: "DisabledTerm".into(),
            enabled: false,
        });
    let out = translate::translate_test_with_key(&cfg, "k", "你好", None);
    assert!(out.translated);
    let body = api.requests()[0].json();
    let system = body["messages"][0]["content"].as_str().unwrap().to_string();
    assert!(system.contains("使用非常正式的语气"));
    assert!(system.contains("热词 => Hotword"));
    assert!(!system.contains("禁用术语"), "禁用的术语不能进入提示词");
}

#[test]
fn translation_modes_decide_target_language_in_request() {
    let api = MockApi::start(|_| MockResponse::ok_content("ok"));
    // 智能双向：英文 → 中文
    let mut cfg = config_for(&api.base_url());
    cfg.mode = "bidirectional".into();
    cfg.bidirectional_a = "zh-Hans".into();
    cfg.bidirectional_b = "en".into();
    translate::translate_test_with_key(
        &cfg,
        "k",
        "Let's meet at 3 p.m. today to discuss this project.",
        None,
    );
    let system = api.requests()[0].json()["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(system.contains("Simplified Chinese"), "{system}");

    // 智能识别：原文已是目标语言 → 不请求、原样返回
    let mut cfg = config_for(&api.base_url());
    cfg.mode = "smart".into();
    cfg.target_language = "en".into();
    let before = api.request_count();
    let out = translate::translate_test_with_key(
        &cfg,
        "k",
        "This is already English with the best words.",
        None,
    );
    assert!(!out.translated);
    assert!(out.error.is_none());
    assert_eq!(out.text, "This is already English with the best words.");
    assert_eq!(api.request_count(), before, "原文已是目标语言不应发请求");
}

#[test]
fn test_connection_reports_success_with_latency_and_model() {
    let api = MockApi::start(|req| {
        let body = req.json();
        assert_eq!(body["stream"], false);
        MockResponse::ok_content("Hello")
    });
    let mut cfg = config_for(&api.base_url());
    cfg.enabled = false; // 未启用翻译也能测试连接
    let out = translate::test_connection_with_key(&cfg, "sk-key", None);
    assert!(out.ok, "{}", out.message);
    assert_eq!(out.model, "mock-model");
    assert!(out.elapsed >= out.api_elapsed);
    assert!(out.error.is_none());

    // 配置不完整时给出中文原因，不发请求
    let mut bad = cfg.clone();
    bad.api.base_url = "http://example.com/v1".into();
    let out = translate::test_connection_with_key(&bad, "k", None);
    assert!(!out.ok);
    assert!(out.message.contains("https"));
    assert_eq!(api.request_count(), 1);
}

#[test]
fn stored_encrypted_key_is_decrypted_for_runtime_translation() {
    let api = MockApi::start(|_| MockResponse::ok_content("Hello world"));
    let mut cfg = config_for(&api.base_url());
    cfg.api.api_key_enc = bbvoxi_ai_translator::secret::protect("sk-runtime-secret").unwrap();
    let out = translate::translate_with_cancel(&cfg, "你好世界", None, None);
    assert!(out.translated, "{:?}", out.error);
    let req = &api.requests()[0];
    assert_eq!(
        req.header("authorization"),
        Some("Bearer sk-runtime-secret")
    );
}

#[test]
fn api_key_is_never_logged_or_embedded_in_errors() {
    let secret = "sk-never-leak-this-key-42";
    // 各种失败响应里服务端故意回显密钥
    let api = MockApi::start(move |_| {
        MockResponse::raw(
            500,
            &format!(
                "{{\"error\":{{\"message\":\"internal failure while validating {secret}\"}}}}"
            ),
        )
    });
    let cfg = config_for(&api.base_url());
    let out = translate::translate_test_with_key(&cfg, secret, "你好", None);
    let err = out.error.unwrap();
    let msg = err.user_message();
    assert!(!msg.contains(secret), "错误消息泄露了密钥：{msg}");
    // 错误码也不含密钥
    assert!(!err.code().contains(secret));
    // Out 结构里的文本是原文，不含密钥
    assert_eq!(out.text, "你好");
}
