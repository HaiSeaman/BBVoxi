//! 腾讯云实时语音识别（WebSocket，Hy-ASR）：边说边传、边说边出字。
//!
//! 官方接口：<https://cloud.tencent.com/document/product/1093/48982>（2026-12-15）
//! 混元正式版：<https://cloud.tencent.com/document/product/1093/135476>（2026-12-21）
//! - 地址：`wss://asr.cloud.tencent.com/asr/v2/<AppID>?参数&signature=...`（固定官方域名）
//! - 鉴权：AppID + SecretID + SecretKey，参数按 key 字典序拼成签名原文，
//!   HMAC-SHA1 后用 Base64 编码，再对整个 URL 参数与签名做 URL 编码。
//! - 识别：连上并收到 `{"code":0,...}` 握手确认后，持续发二进制 PCM（16k/16bit/单声道）；
//!   结果 `slice_type` 0=开始、1=识别中（非稳态）、2=一句定稿；`final=1` 表示整条音频结束。
//! - 松手后客户端发文本帧 `{"type":"end"}`，等 `final=1` 再收尾。

use super::{Kind, Parsed};
use crate::config::{Options, TencentConfig};
use anyhow::{bail, Result};
use base64::Engine as _;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use ring::hmac;
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;

const HOST: &str = "asr.cloud.tencent.com";
/// 和官方 Python SDK 的 `urllib.parse.quote(value, safe='')` 一致：
/// 只保留字母数字和 `-_.~`，其余（含中文、`|`、`,`、`+`、`/`、`=`）全部百分号编码。
const QUERY_ENCODE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');
const MAX_HOTWORDS: usize = 128;
/// 官方限制单个热词不超过 30 个字符（最多 10 个汉字）——按 UTF-8 字节算正好是
/// 10 个汉字 × 3 字节或 30 个英文/数字，与官方 Python SDK 的旧说明一致。
const MAX_HOTWORD_BYTES: usize = 30;
/// 官方权重范围 1~11（100 仅限 8k_zh/16k_zh，Hy-ASR 不用）；取中间偏稳的 5。
const HOTWORD_WEIGHT: u8 = 5;

/// 腾讯实时识别后端：只负责收发帧与解析；握手确认前 `ready=false`。
pub struct Tencent {
    pub ready: bool,
}

impl Tencent {
    pub fn new(_cfg: &TencentConfig, _options: &Options) -> Result<Self> {
        Ok(Self { ready: false })
    }

    /// 握手信息全在连接地址里，没有额外的启动 JSON。
    pub fn start_messages(&self) -> Vec<Message> {
        Vec::new()
    }

    /// 官方实时接口接收裸 PCM 二进制帧（不是 WAV，不能加文件头）。
    pub fn audio_messages(&mut self, pcm: &[i16]) -> Vec<Message> {
        super::pcm_message(pcm)
    }

    /// 松手后的结束指令（文本帧，官方固定格式）。
    pub fn finish_messages(&mut self) -> Vec<Message> {
        vec![Message::text(r#"{"type":"end"}"#)]
    }

    pub fn parse(&mut self, msg: Message) -> Parsed {
        let text = match msg {
            Message::Text(t) => t.to_string(),
            Message::Binary(b) => String::from_utf8_lossy(&b).to_string(),
            Message::Close(frame) => return super::parse_close("腾讯云", frame),
            _ => return Parsed::Ignored,
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            crate::log::log(format!(
                "腾讯云实时识别响应不是合法 JSON（前 16 字符：{}）",
                text.chars().take(16).collect::<String>()
            ));
            return Parsed::Ignored;
        };
        // 官方响应必须带整数 code：缺字段或类型不对时绝不能当成成功（默认 0），
        // 否则握手会被误判为已就绪、字符串错误码会被静默吞掉。
        let Some(code) = v.get("code").and_then(Value::as_i64) else {
            return Parsed::Error(format!(
                "腾讯云实时识别响应缺少有效的整数 code（前 80 字符：{}）",
                text.chars().take(80).collect::<String>()
            ));
        };
        if code != 0 {
            let message = v["message"].as_str().unwrap_or("未知错误");
            return Parsed::Error(format!("腾讯云实时识别返回错误（code={code}）：{message}"));
        }
        // 握手确认：通常只有 code/message/voice_id，没有 result/final。
        // 收到 code=0 就说明签名校验通过、可以开始送音频了。
        if !self.ready {
            self.ready = true;
            if v.get("result").is_none() && v.get("final").is_none() {
                return Parsed::Ignored;
            }
        }
        let final_flag = v["final"].as_i64() == Some(1);
        if let Some(result) = v.get("result").filter(|r| !r.is_null()) {
            let voice = result["voice_text_str"].as_str().unwrap_or("").trim();
            if voice.is_empty() {
                return if final_flag {
                    Parsed::Finished
                } else {
                    Parsed::Ignored
                };
            }
            let id = result["index"].as_i64();
            return match result["slice_type"].as_i64().unwrap_or(-1) {
                0 | 1 => Parsed::Text {
                    kind: Kind::Partial,
                    text: voice.to_string(),
                    finished: final_flag,
                    id,
                },
                2 => Parsed::Text {
                    kind: Kind::Final,
                    text: voice.to_string(),
                    finished: final_flag,
                    id,
                },
                _ => {
                    if final_flag {
                        Parsed::Finished
                    } else {
                        Parsed::Ignored
                    }
                }
            };
        }
        if final_flag {
            Parsed::Finished
        } else {
            Parsed::Ignored
        }
    }
}

/// 当前时刻生成官方实时接口签名地址（每次连接都用新的 `voice_id`）。
pub fn signed_url(cfg: &TencentConfig, options: &Options) -> Result<String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| anyhow::anyhow!("系统时间异常（早于 1970 年），无法生成腾讯云签名"))?
        .as_secs();
    let voice_id = uuid::Uuid::new_v4().to_string();
    let nonce = now.to_string();
    signed_url_at(cfg, options, now, now + 86_400, &nonce, &voice_id)
}

/// 固定时间/随机数的签名实现，供单测核对；`timestamp/expired` 为 Unix 秒。
fn signed_url_at(
    cfg: &TencentConfig,
    options: &Options,
    timestamp: u64,
    expired: u64,
    nonce: &str,
    voice_id: &str,
) -> Result<String> {
    let app_id = cfg.app_id.trim();
    if app_id.is_empty() {
        bail!("腾讯云实时识别需要填写 AppID");
    }
    if !app_id.chars().all(|c| c.is_ascii_digit()) {
        bail!("腾讯云 AppID 应为纯数字（在腾讯云账号中心查看）");
    }
    let secret_id = cfg.secret_id.trim();
    if secret_id.is_empty() {
        bail!("腾讯云实时识别需要填写 SecretID");
    }
    let secret_key = cfg.secret_key.trim();
    if secret_key.is_empty() {
        bail!("腾讯云实时识别需要填写 SecretKey");
    }
    let engine = crate::config::canonical_tencent_engine(&cfg.engine_model_type);
    if engine.is_empty() {
        bail!("腾讯云实时识别需要填写引擎（默认 Hy-ASR）");
    }
    if voice_id.is_empty() || voice_id.chars().count() > 128 {
        bail!("腾讯云实时识别生成的 voice_id 非法");
    }

    let mut params: Vec<(&str, String)> = vec![
        ("engine_model_type", engine.to_string()),
        ("expired", expired.to_string()),
        ("nonce", nonce.to_string()),
        ("secretid", secret_id.to_string()),
        ("timestamp", timestamp.to_string()),
        ("voice_format", "1".to_string()), // 1 = PCM
        ("voice_id", voice_id.to_string()),
        // 官方建议超过 60 秒的音频开启 VAD 提升断句质量（Hy-ASR 单次最长 5 分钟）；
        // 参数表没有把它限制在旧引擎，且会参与下方按字典序签名。
        ("needvad", "1".to_string()),
    ];
    if options.hotwords_enabled {
        let list = tencent_hotword_list(&options.hotwords);
        if !list.is_empty() {
            params.push(("hotword_list", list));
        }
    }
    params.sort_by(|a, b| a.0.cmp(b.0));

    let mut canonical = format!("{HOST}/asr/v2/{app_id}?");
    for (i, (k, v)) in params.iter().enumerate() {
        if i > 0 {
            canonical.push('&');
        }
        canonical.push_str(k);
        canonical.push('=');
        canonical.push_str(v);
    }
    let signature = hmac_sha1_base64(secret_key, &canonical);

    let mut url = format!("wss://{HOST}/asr/v2/{app_id}?");
    for (k, v) in &params {
        url.push_str(k);
        url.push('=');
        url.push_str(&utf8_percent_encode(v, QUERY_ENCODE).to_string());
        url.push('&');
    }
    url.push_str("signature=");
    url.push_str(&utf8_percent_encode(&signature, QUERY_ENCODE).to_string());
    Ok(url)
}

fn hmac_sha1_base64(secret_key: &str, data: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret_key.as_bytes());
    let tag = hmac::sign(&key, data.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(tag.as_ref())
}

/// 把个人词典变成腾讯官方临时热词表参数：`词|权重,词|权重`。
/// 官方限制：最多 128 个、单个不超过 30 字符（最多 10 个汉字）、不能含空格；
/// 权重 100 仅支持 8k_zh/16k_zh（不是 Hy-ASR），所以这里统一用 5。
/// 不合格的词记日志后跳过，不把整条识别请求带崩。
fn tencent_hotword_list(raw: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for w in super::hotword_list(raw) {
        if w.chars().any(|c| c.is_whitespace() || c == '|') {
            crate::log::log(format!("腾讯实时热词含空格或竖线，已跳过：{w}"));
            continue;
        }
        if w.len() > MAX_HOTWORD_BYTES {
            crate::log::log(format!(
                "腾讯实时热词超过 {MAX_HOTWORD_BYTES} 字节（最多 10 个汉字），已跳过：{w}"
            ));
            continue;
        }
        if words.contains(&w) {
            continue;
        }
        if words.len() >= MAX_HOTWORDS {
            crate::log::log(format!("腾讯实时热词最多 {MAX_HOTWORDS} 个，后面的已忽略"));
            break;
        }
        words.push(w);
    }
    words
        .iter()
        .map(|w| format!("{w}|{HOTWORD_WEIGHT}"))
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TENCENT_ENGINE;
    use percent_encoding::percent_decode_str;

    fn cfg() -> TencentConfig {
        TencentConfig {
            app_id: "1259223000".into(),
            secret_id: "AKID+/=".into(),
            secret_key: "secret-test".into(),
            engine_model_type: TENCENT_ENGINE.into(),
            ..Default::default()
        }
    }

    fn url_with(options: &Options) -> String {
        signed_url_at(
            &cfg(),
            options,
            1_700_000_000,
            1_700_086_400,
            "1234567890",
            "voice-test",
        )
        .expect("合法凭据应能生成签名地址")
    }

    /// 从最终 URL 里取一个查询参数并做 URL 解码（测试专用）。
    fn query_value(url: &str, key: &str) -> Option<String> {
        let query = url.split_once('?')?.1;
        for pair in query.split('&') {
            let (k, v) = pair.split_once('=')?;
            if k == key {
                return Some(percent_decode_str(v).decode_utf8().ok()?.into_owned());
            }
        }
        None
    }

    fn sign(secret_key: &str, sign_str: &str) -> String {
        // 独立参考实现：直接按官方公式 HMAC-SHA1 + Base64，验证生产代码没有写反参数。
        use base64::Engine;
        use ring::hmac;
        let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret_key.as_bytes());
        let tag = hmac::sign(&key, sign_str.as_bytes());
        base64::engine::general_purpose::STANDARD.encode(tag.as_ref())
    }

    #[test]
    fn hmac_sha1_signature_matches_known_vector() {
        assert_eq!(
            sign("key", "The quick brown fox jumps over the lazy dog"),
            "3nybhbi3iqa8ino29wqQcBydtNk="
        );
    }

    #[test]
    fn invalid_credentials_are_rejected_before_connecting() {
        for (field, broken) in [
            (
                "AppID",
                TencentConfig {
                    app_id: "  ".into(),
                    ..cfg()
                },
            ),
            (
                "AppID",
                TencentConfig {
                    app_id: "12abc".into(),
                    ..cfg()
                },
            ),
            (
                "SecretID",
                TencentConfig {
                    secret_id: " ".into(),
                    ..cfg()
                },
            ),
            (
                "SecretKey",
                TencentConfig {
                    secret_key: "".into(),
                    ..cfg()
                },
            ),
            (
                "引擎",
                TencentConfig {
                    engine_model_type: " ".into(),
                    ..cfg()
                },
            ),
        ] {
            let err =
                signed_url(&broken, &Options::default()).expect_err("缺凭据或格式不对时必须拒绝");
            let msg = err.to_string();
            assert!(
                msg.contains(field),
                "错误里要说清缺哪项（应含 {field}）：{msg}"
            );
        }
    }

    /// 回归（实机报错 4001 `Not support [engine_model_type: hy-asr-3.0]`）：
    /// `hy-asr-3.0` 是 TokenHub 同步接口的模型名，不是实时 WebSocket 引擎名；
    /// 实时接口必须发官方引擎名 `Hy-ASR`。旧预览名同样归一到 `Hy-ASR`。
    #[test]
    fn legacy_engine_names_are_sent_as_current_hy_asr() {
        for legacy in [
            "hy-asr-3.0",
            "Hy-ASR-3.0-preview",
            "hy-asr-3.0-preview",
            "  hy-asr-3.0  ",
        ] {
            let cfg = TencentConfig {
                engine_model_type: legacy.into(),
                ..cfg()
            };
            let url = signed_url_at(
                &cfg,
                &Options::default(),
                1_700_000_000,
                1_700_086_400,
                "1234567890",
                "voice-test",
            )
            .expect("旧引擎名应自动归一，而不是原样发出去撞 4001");
            assert_eq!(
                query_value(&url, "engine_model_type").as_deref(),
                Some("Hy-ASR"),
                "旧引擎名 {legacy:?} 必须映射成官方实时引擎 Hy-ASR"
            );
        }
        // 主人明确填写的其他官方实时引擎名保持原样（不硬改自定义设置）
        let custom = TencentConfig {
            engine_model_type: "16k_zh_en".into(),
            ..cfg()
        };
        let url = signed_url_at(
            &custom,
            &Options::default(),
            1_700_000_000,
            1_700_086_400,
            "1234567890",
            "voice-test",
        )
        .unwrap();
        assert_eq!(
            query_value(&url, "engine_model_type").as_deref(),
            Some("16k_zh_en")
        );
    }

    #[test]
    fn signed_url_follows_official_host_path_sorted_params_and_hmac() {
        let url = url_with(&Options::default());
        assert!(
            url.starts_with("wss://asr.cloud.tencent.com/asr/v2/1259223000?"),
            "地址不符合官方格式：{url}"
        );
        assert_eq!(
            query_value(&url, "engine_model_type").as_deref(),
            Some("Hy-ASR")
        );
        assert_eq!(query_value(&url, "secretid").as_deref(), Some("AKID+/="));
        assert_eq!(
            query_value(&url, "timestamp").as_deref(),
            Some("1700000000")
        );
        assert_eq!(query_value(&url, "expired").as_deref(), Some("1700086400"));
        assert_eq!(query_value(&url, "nonce").as_deref(), Some("1234567890"));
        assert_eq!(query_value(&url, "voice_format").as_deref(), Some("1"));
        assert_eq!(query_value(&url, "voice_id").as_deref(), Some("voice-test"));
        assert_eq!(
            query_value(&url, "needvad").as_deref(),
            Some("1"),
            "官方建议较长音频开启 VAD 提升断句质量，Hy-ASR 支持 5 分钟，这里固定开启"
        );
        assert!(
            !url.contains("secret-test") && !query_value(&url, "secret_key").is_some(),
            "SecretKey 绝不能出现在 URL 里"
        );

        let canonical = "asr.cloud.tencent.com/asr/v2/1259223000\
            ?engine_model_type=Hy-ASR&expired=1700086400&needvad=1&nonce=1234567890\
            &secretid=AKID+/=&timestamp=1700000000&voice_format=1&voice_id=voice-test";
        assert_eq!(
            query_value(&url, "signature").as_deref(),
            Some(sign("secret-test", canonical).as_str()),
            "签名原文必须是按 key 字典序排列的原始值（编码前），再做 HMAC-SHA1 并 Base64"
        );
        // URL 中 signature 必须 URL 编码过（+ / = 不能裸着出现）
        let raw_query = url.split_once('?').unwrap().1;
        let sig_raw = raw_query
            .split("signature=")
            .nth(1)
            .expect("URL 必须带 signature");
        assert!(
            !sig_raw.contains(['+', '/', '=']),
            "signature 里的 + / = 必须做 URL 编码：{sig_raw}"
        );
        assert!(
            raw_query.contains("secretid=AKID%2B%2F%3D"),
            "参数值要 URL 编码"
        );
        let keys: Vec<&str> = raw_query
            .split('&')
            .filter_map(|p| p.split_once('=').map(|(k, _)| k))
            .filter(|k| *k != "signature")
            .collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted, "签名参数必须按字典序拼接");
    }

    #[test]
    fn hotwords_go_into_url_only_when_enabled_and_are_sanitized() {
        let mut options = Options {
            hotwords: "宝可梦,张三丰,宝可梦,带 空格,一二三四五六七八九十百".into(),
            hotwords_enabled: true,
            ..Options::default()
        };
        let url = url_with(&options);
        assert_eq!(
            query_value(&url, "hotword_list").as_deref(),
            Some("宝可梦|5,张三丰|5"),
            "临时热词表应为 词|权重 逗号分隔、去重、跳过含空格与超过 30 字节的词"
        );
        // 签名要把 hotword_list 算进去，改了词表签名必须变
        let signature_with = query_value(&url, "signature");
        options.hotwords_enabled = false;
        let url_off = url_with(&options);
        assert_eq!(query_value(&url_off, "hotword_list"), None);
        assert_ne!(signature_with, query_value(&url_off, "signature"));

        let empty = Options::default();
        assert_eq!(query_value(&url_with(&empty), "hotword_list"), None);
    }

    #[test]
    fn audio_is_raw_little_endian_pcm_and_finish_sends_end_text_frame() {
        let mut t = Tencent::new(&cfg(), &Options::default()).unwrap();
        assert!(
            t.start_messages().is_empty(),
            "握手靠 URL，不需要额外启动帧"
        );
        let frames = t.audio_messages(&[1i16, -2]);
        match &frames[0] {
            Message::Binary(b) => assert_eq!(b.as_ref(), &[1, 0, 0xfe, 0xff]),
            other => panic!("音频应是二进制帧，实际：{other:?}"),
        }
        let end = t.finish_messages();
        match &end[0] {
            Message::Text(s) => assert_eq!(s.as_str(), r#"{"type":"end"}"#),
            other => panic!("结束指令应是文本帧，实际：{other:?}"),
        }
        assert!(!t.ready, "还没收到握手确认不能算就绪");
    }

    #[test]
    fn parses_handshake_begin_change_end_and_final() {
        let mut t = Tencent::new(&cfg(), &Options::default()).unwrap();
        let ack = r#"{"code":0,"message":"success","voice_id":"v1"}"#;
        assert!(matches!(t.parse(Message::text(ack)), Parsed::Ignored));
        assert!(t.ready, "收到 code=0 握手确认后必须就绪");

        let begin = r#"{"code":0,"message":"success","voice_id":"v1","message_id":"m1","result":{"slice_type":0,"index":0,"start_time":0,"end_time":1240,"voice_text_str":"实时","word_size":0,"word_list":[]}}"#;
        match t.parse(Message::text(begin)) {
            Parsed::Text {
                kind: Kind::Partial,
                text,
                finished: false,
                id,
            } => {
                assert_eq!(text, "实时");
                assert_eq!(id, Some(0), "index 要作为句子编号带出去，供重复结果幂等");
            }
            other => panic!("slice_type=0 应作为中间结果，实际：{other:?}"),
        }
        let change = r#"{"code":0,"message":"success","voice_id":"v1","message_id":"m2","result":{"slice_type":1,"index":0,"start_time":0,"end_time":2000,"voice_text_str":"实时语音","word_size":0,"word_list":[]}}"#;
        match t.parse(Message::text(change)) {
            Parsed::Text {
                kind: Kind::Partial,
                text,
                finished: false,
                id: Some(0),
            } => {
                assert_eq!(text, "实时语音")
            }
            other => panic!("slice_type=1 应作为中间结果，实际：{other:?}"),
        }
        let end = r#"{"code":0,"message":"success","voice_id":"v1","message_id":"m3","result":{"slice_type":2,"index":0,"start_time":0,"end_time":2840,"voice_text_str":"实时语音识别。","word_size":0,"word_list":[]}}"#;
        match t.parse(Message::text(end)) {
            Parsed::Text {
                kind: Kind::Final,
                text,
                finished: false,
                id: Some(0),
            } => {
                assert_eq!(text, "实时语音识别。")
            }
            other => panic!("slice_type=2 应作为定稿，实际：{other:?}"),
        }
        let final_msg =
            r#"{"code":0,"message":"success","voice_id":"v1","message_id":"m4","final":1}"#;
        assert!(matches!(
            t.parse(Message::text(final_msg)),
            Parsed::Finished
        ));
        // 空/未知帧不能让会话崩掉
        assert!(matches!(
            t.parse(Message::text("not json")),
            Parsed::Ignored
        ));
    }

    #[test]
    fn final_flag_with_text_keeps_text_and_finishes_in_same_packet() {
        let mut t = Tencent::new(&cfg(), &Options::default()).unwrap();
        let _ = t.parse(Message::text(
            r#"{"code":0,"message":"success","voice_id":"v1"}"#,
        ));
        let both = r#"{"code":0,"message":"success","voice_id":"v1","final":1,"result":{"slice_type":2,"index":0,"voice_text_str":"最后一句"}}"#;
        match t.parse(Message::text(both)) {
            Parsed::Text {
                kind: Kind::Final,
                text,
                finished: true,
                id: Some(0),
            } => {
                assert_eq!(text, "最后一句")
            }
            other => panic!("最后一包同时带文本时不能丢字或漏结束标记，实际：{other:?}"),
        }
    }

    #[test]
    fn server_error_reports_code_and_message_and_marks_state() {
        let mut t = Tencent::new(&cfg(), &Options::default()).unwrap();
        match t.parse(Message::text(
            r#"{"code":4002,"message":"鉴权失败","voice_id":"v1"}"#,
        )) {
            Parsed::Error(e) => {
                assert!(e.contains("4002"), "要带错误码：{e}");
                assert!(e.contains("鉴权失败"), "要带官方说明：{e}");
            }
            other => panic!("非零 code 必须报错，实际：{other:?}"),
        }
    }

    /// 回归：缺少 code 或 code 不是整数时不能当成成功（旧实现默认 0，
    /// 会让握手提前就绪、字符串错误码被吞掉）。
    #[test]
    fn missing_or_non_integer_code_is_an_error_not_success() {
        for raw in [
            r#"{}"#,
            r#"{"message":"bad"}"#,
            r#"{"code":"4002","message":"鉴权失败"}"#,
            r#"{"code":null,"message":"bad"}"#,
        ] {
            let mut t = Tencent::new(&cfg(), &Options::default()).unwrap();
            match t.parse(Message::text(raw)) {
                Parsed::Error(e) => assert!(e.contains("code"), "应说明缺 code：{e}"),
                other => panic!("{raw} 不应被当成成功，实际：{other:?}"),
            }
            assert!(!t.ready, "无效响应不能让握手就绪：{raw}");
        }
    }

    #[test]
    fn transcript_uses_index_for_idempotent_live_text() {
        use crate::asr::Transcript;
        let mut t = Tencent::new(&cfg(), &Options::default()).unwrap();
        let mut state = Transcript::default();
        let _ = state.absorb(t.parse(Message::text(
            r#"{"code":0,"message":"success","voice_id":"v1"}"#,
        )));
        for raw in [
            r#"{"code":0,"result":{"slice_type":1,"index":0,"voice_text_str":"今天"}}"#,
            r#"{"code":0,"result":{"slice_type":1,"index":0,"voice_text_str":"今天天气"}}"#,
            r#"{"code":0,"result":{"slice_type":2,"index":0,"voice_text_str":"今天天气不错。"}}"#,
            r#"{"code":0,"result":{"slice_type":1,"index":0,"voice_text_str":"今天天气（迟到的旧中间结果）"}}"#,
            r#"{"code":0,"result":{"slice_type":1,"index":1,"voice_text_str":"明天"}}"#,
            r#"{"code":0,"result":{"slice_type":2,"index":1,"voice_text_str":"明天见。"}}"#,
        ] {
            state.absorb(t.parse(Message::text(raw)));
        }
        assert_eq!(state.display_text(), "今天天气不错。明天见。");
        assert!(!state.done, "没收到 final=1 之前不能提前结束会话");
        assert!(state.last_error.is_none());
    }
}
