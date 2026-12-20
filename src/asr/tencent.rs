//! 腾讯云 TokenHub 混元语音识别（同步接口）。
//!
//! 官方文档：<https://cloud.tencent.com/document/product/1823/141837>
//! 默认接口：`POST https://tokenhub.tencentmaas.com/v1/tenlai/asrproxy/hy/sentence_recognition`
//! 鉴权方式：`Authorization: Bearer <API Key>`，只需要在 TokenHub 控制台创建一个 API Key，
//! 不再需要 App ID / Secret ID / Secret Key 三元组，也不需要本地签名。
//! 模型名与接口地址都可在设置里改（默认 `hy-asr-3.0` + 官方 Hy ASR 3.0 同步地址）；
//! `/v1/wand/asrproxy/sync_transcribe` 等官方同步接口也能工作（请求体字段略有差异，见 `request_body`）。
//!
//! 官方限制：默认接口单次请求音频时长 ≤ 60 秒、Base64 后 ≤ 3MB。本程序在本地录音结束后，
//! 把 PCM 包成 WAV、按 ≤ 55 秒切成多段依次识别，再把各段文本拼起来。

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use std::time::Duration;

use super::{Kind, Parsed};
use crate::config::TencentConfig;

const SAMPLE_RATE: u32 = 16_000;
/// 单次请求最多送 55 秒：官方上限 60 秒 / Base64 后 ≤ 3MB；
/// 55 秒 16k 16bit 单声道 WAV 转 Base64 约 2.35MB，给请求体留足余量。
const MAX_CHUNK_SECS: usize = 55;
const MAX_CHUNK_SAMPLES: usize = MAX_CHUNK_SECS * SAMPLE_RATE as usize;

/// 同步接口客户端：录音期间先把 PCM 存在内存里，松手后再一次性发给 TokenHub。
pub struct Tencent {
    api_key: String,
    model: String,
    base_url: String,
    samples: Vec<i16>,
}

impl Tencent {
    pub fn new(cfg: &TencentConfig) -> Result<Self> {
        let api_key = cfg.api_key.trim().to_string();
        if api_key.is_empty() {
            bail!("腾讯云需要填写 API Key");
        }
        let model = cfg.model.trim().to_string();
        if model.is_empty() {
            bail!("腾讯云需要填写模型名称");
        }
        let base_url = cfg.base_url.trim().to_string();
        if base_url.is_empty() {
            bail!("腾讯云需要填写接口地址");
        }
        if !crate::config::valid_endpoint(&base_url, &["https://"]) {
            bail!(
                "腾讯云接口地址格式不对（应为 https://主机名/路径，且不能含空格）：{base_url}"
            );
        }
        Ok(Self {
            api_key,
            model,
            base_url,
            samples: Vec::new(),
        })
    }

    /// 录音期间累积 16kHz 单声道 PCM（同步接口没有「边录边传」）。
    pub fn push_audio(&mut self, pcm: &[i16]) {
        // 上限 30 分钟：正常录音远到不了，但万一快捷键状态卡住一直录下去，
        // 不设上限内存会无限涨（每秒 32KB）。
        const MAX_SAMPLES: usize = 16_000 * 60 * 30;
        let room = MAX_SAMPLES.saturating_sub(self.samples.len());
        if room < pcm.len() {
            if room > 0 {
                self.samples.extend_from_slice(&pcm[..room]);
                crate::log::log("腾讯云录音已达 30 分钟上限，超出部分不再累积");
            }
            return;
        }
        self.samples.extend_from_slice(pcm);
    }

    /// 松手后把整段录音分段发给同步接口，返回要并入识别状态的结果序列。
    pub async fn recognize(&mut self) -> Vec<Parsed> {
        let samples = std::mem::take(&mut self.samples);
        let api_key = self.api_key.clone();
        let model = self.model.clone();
        let base_url = self.base_url.clone();
        // HTTP 是阻塞调用：放到阻塞线程池里跑，别卡住 tokio 的工作线程
        match tokio::task::spawn_blocking(move || {
            recognize_blocking(&api_key, &model, &base_url, &samples)
        })
        .await
        {
            Ok(results) => results,
            Err(e) => vec![Parsed::Error(format!("腾讯云识别任务异常中断：{e}"))],
        }
    }
}

/// 按官方单次时长上限切块（空音频返回空列表）。
pub fn chunk_samples(samples: &[i16]) -> Vec<&[i16]> {
    samples.chunks(MAX_CHUNK_SAMPLES).collect()
}

/// 16kHz / 16bit / 单声道 PCM → 标准 WAV 字节流。
///
/// 用自描述的 WAV 而不是裸 PCM：官方接口 `voice_encode_format` 默认就是 `wav`，
/// 采样率、位深、声道都写在文件头里，不依赖服务端默认值。
pub fn wav_bytes(samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt 块长度
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM 编码
    out.extend_from_slice(&1u16.to_le_bytes()); // 单声道
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // 每秒字节数 = 采样率 × 块对齐
    out.extend_from_slice(&2u16.to_le_bytes()); // 块对齐 = 声道数 × 位深/8
    out.extend_from_slice(&16u16.to_le_bytes()); // 位深
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// 官方两个同步接口的 body 字段不同（2026-12-19 核对官方文档）：
/// - `.../v1/tenlai/asrproxy/hy/sentence_recognition`（Hy ASR 3.0 / `hy-asr-3.0`）：
///   `source_type: 1` 必填，且 `source_type=1` 时 `data_len` 必填（未 Base64 的字节数）；
/// - `.../v1/wand/asrproxy/sync_transcribe`（Hy 同步 / WAND 同步：`hy-asr-3.0-preview`、`wand-asr-v1`）：
///   只需要 `model` / `data` / `voice_encode_format`，不要求 `source_type` / `data_len`。
pub fn request_body(model: &str, base_url: &str, samples: &[i16]) -> String {
    let wav = wav_bytes(samples);
    let mut body = json!({
        "model": model,
        "voice_encode_format": "wav",
        "data": STANDARD.encode(&wav),
    });
    if !base_url.contains("/v1/wand/asrproxy/sync_transcribe") {
        body["source_type"] = json!(1);
        body["data_len"] = json!(wav.len());
    }
    body.to_string()
}

fn recognize_blocking(api_key: &str, model: &str, base_url: &str, samples: &[i16]) -> Vec<Parsed> {
    let chunks = chunk_samples(samples);
    if chunks.is_empty() {
        return vec![Parsed::Finished];
    }
    let agent = build_agent();
    let mut out = Vec::new();
    let mut text = String::new();
    for (i, chunk) in chunks.iter().enumerate() {
        if chunks.len() > 1 {
            crate::log::log(format!(
                "腾讯云同步识别：第 {}/{} 段（约 {} 秒）",
                i + 1,
                chunks.len(),
                chunk.len() / SAMPLE_RATE as usize
            ));
        }
        match call_once(
            &agent,
            api_key,
            base_url,
            &request_body(model, base_url, chunk),
        ) {
            Ok(piece) => append_chunk_text(&mut text, &piece),
            Err(e) => {
                // 前面已经识别成功的段落留在 out 里，会话照常交付并提示这次不完整
                if !text.is_empty() {
                    out.push(Parsed::Text {
                        kind: Kind::Final,
                        text,
                        finished: false,
                        id: None,
                    });
                }
                out.push(Parsed::Error(format!("{e:#}")));
                return out;
            }
        }
    }
    if !text.is_empty() {
        out.push(Parsed::Text {
            kind: Kind::Final,
            text,
            finished: false,
            id: None,
        });
    }
    out.push(Parsed::Finished);
    out
}

/// 把一段识别结果接到总文本后面。
/// 每段结果会先去首尾空白；若段尾/段首都是英文或数字（或英文标点后接英文），
/// 中间补一个空格，避免 55 秒分段边界把 `hello` + `world` 粘成 `helloworld`；
/// 中文等非 ASCII 字符之间直接拼接，不凭空加空格。
fn append_chunk_text(acc: &mut String, piece: &str) {
    let piece = piece.trim();
    if piece.is_empty() {
        return;
    }
    if let (Some(last), Some(first)) = (acc.chars().last(), piece.chars().next()) {
        let ascii_word = last.is_ascii_alphanumeric()
            || matches!(last, ',' | '.' | ';' | ':' | '!' | '?');
        if ascii_word && first.is_ascii_alphanumeric() {
            acc.push(' ');
        }
    }
    acc.push_str(piece);
}

fn build_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        // 单段最长 55 秒 WAV（Base64 后约 2.35MB），要覆盖上传 + 服务端识别 + 回包；
        // 旧值 30 秒在慢网/代理下可能连正常语音都传不完就误报超时。
        .timeout_global(Some(Duration::from_secs(90)))
        // 非 2xx 也把响应体读回来，才能把 TokenHub 的中文错误说明展示给主人
        .http_status_as_error(false)
        .user_agent(concat!("BBVoxi/", env!("CARGO_PKG_VERSION")))
        .build()
        .new_agent()
}

fn call_once(agent: &ureq::Agent, api_key: &str, base_url: &str, body: &str) -> Result<String> {
    let mut resp = agent
        .post(base_url)
        .header("Authorization", format!("Bearer {api_key}"))
        .content_type("application/json")
        .send(body)
        .map_err(|e| anyhow::anyhow!("连接腾讯云 TokenHub 失败：{}", friendly_net_error(&e)))?;
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .read_to_string()
        .context("读取腾讯云返回内容失败")?;
    if !(200..300).contains(&status) {
        bail!("腾讯云返回错误（{}）", parse_error_body(status, &text));
    }
    parse_ok_body(&text)
}

fn friendly_net_error(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Timeout(_) => "请求超时（网络太慢或被拦截）".into(),
        ureq::Error::HostNotFound => "域名解析失败（检查网络/DNS）".into(),
        ureq::Error::ConnectionFailed => "连接失败（检查网络或系统代理）".into(),
        ureq::Error::Io(io) => format!("网络连接失败：{io}"),
        other => format!("{other}"),
    }
}

/// 从 TokenHub 的错误 JSON 里提取能看懂的中文说明（含错误码）。
fn extract_error_message(v: &Value) -> Option<String> {
    let err = if !v["error"].is_null() {
        &v["error"]
    } else {
        &v["output"]["error"]
    };
    // 每一项先过滤空白串再回退：否则 `message_zh: ""` 会挡住后面真正的 message
    fn non_empty(s: Option<&str>) -> Option<&str> {
        s.filter(|s| !s.trim().is_empty())
    }
    let msg = non_empty(err["message_zh"].as_str())
        .or_else(|| non_empty(err["message"].as_str()))
        .or_else(|| non_empty(err.as_str()))
        .or_else(|| non_empty(v["message_zh"].as_str()))
        .or_else(|| non_empty(v["message"].as_str()));
    let code = err["code"]
        .as_str()
        .map(str::to_string)
        .or_else(|| err["code"].as_i64().map(|c| c.to_string()))
        .or_else(|| v["code"].as_str().map(str::to_string))
        .or_else(|| v["code"].as_i64().map(|c| c.to_string()));
    match (code, msg) {
        (Some(c), Some(m)) => Some(format!("{c}：{m}")),
        (Some(c), None) => Some(format!("错误码 {c}")),
        (None, Some(m)) => Some(m.to_string()),
        (None, None) => None,
    }
}

/// 解析失败时的响应体（官方错误结构见 TokenHub API 错误码说明）。
pub fn parse_error_body(status: u16, body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        if let Some(msg) = extract_error_message(&v) {
            return msg;
        }
    }
    let head: String = body.chars().take(120).collect();
    let head = head.trim();
    if head.is_empty() {
        format!("HTTP {status}，无返回内容")
    } else {
        format!("HTTP {status}：{head}")
    }
}

/// 解析成功响应：官方返回 `{"output":{"text":"...","status":"completed"}}`。
pub fn parse_ok_body(body: &str) -> Result<String> {
    let v: Value = serde_json::from_str(body).context("腾讯云返回内容不是合法 JSON")?;
    let status = v["output"]["status"]
        .as_str()
        .or_else(|| v["status"].as_str());
    if let Some(st) = status {
        if !st.eq_ignore_ascii_case("completed") {
            let detail = extract_error_message(&v).unwrap_or_else(|| format!("状态：{st}"));
            bail!("腾讯云识别未完成（{detail}）");
        }
    }
    if !v["error"].is_null() {
        if let Some(msg) = extract_error_message(&v) {
            bail!("腾讯云返回错误：{msg}");
        }
    }
    // 既没有 `output` 也没有 `text`：这根本不是识别接口的返回（网关/代理回了
    // `{"code":0,"msg":"ok"}` 这类东西）。当成"没说话"会把这一段悄悄吞掉，
    // 主人只会看到一句误导的「没有识别到内容」。
    if v.get("output").is_none() && v.get("text").is_none() {
        bail!("腾讯云返回结构异常（没有 output / text 字段）：{body}");
    }
    Ok(v["output"]["text"]
        .as_str()
        .or_else(|| v["text"].as_str())
        .unwrap_or("")
        .trim()
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{TENCENT_MODEL, TENCENT_URL};

    fn cfg(api_key: &str) -> TencentConfig {
        TencentConfig {
            api_key: api_key.into(),
            ..TencentConfig::default()
        }
    }

    /// 回归（官方文档核对）：默认模型/地址有内置默认值，只填 API Key 就能用；
    /// 空 Key、空模型、空地址、非法地址必须在发起请求前就拦下。
    #[test]
    fn api_key_is_the_only_required_credential() {
        let t = Tencent::new(&cfg("  sk-test  ")).expect("有 API Key 就该成功");
        assert_eq!(t.api_key, "sk-test", "首尾空格要去掉");
        assert_eq!(t.model, TENCENT_MODEL, "模型默认用官方 hy-asr-3.0");
        assert_eq!(t.base_url, TENCENT_URL, "地址默认用官方同步接口地址");

        for (what, broken, need) in [
            (
                "空 API Key",
                TencentConfig {
                    api_key: "   ".into(),
                    ..TencentConfig::default()
                },
                "API Key",
            ),
            (
                "空模型",
                TencentConfig {
                    api_key: "sk-test".into(),
                    model: "  ".into(),
                    ..TencentConfig::default()
                },
                "模型",
            ),
            (
                "空接口地址",
                TencentConfig {
                    api_key: "sk-test".into(),
                    base_url: " ".into(),
                    ..TencentConfig::default()
                },
                "接口地址",
            ),
            (
                "非法接口地址",
                TencentConfig {
                    api_key: "sk-test".into(),
                    base_url: "tokenhub.tencentmaas.com/xx".into(),
                    ..TencentConfig::default()
                },
                "接口地址格式不对",
            ),
            (
                "只有协议头没有主机",
                TencentConfig {
                    api_key: "sk-test".into(),
                    base_url: "https://".into(),
                    ..TencentConfig::default()
                },
                "接口地址格式不对",
            ),
        ] {
            let err = match Tencent::new(&broken) {
                Ok(_) => panic!("{what} 必须报错"),
                Err(e) => e,
            };
            assert!(
                err.to_string().contains(need),
                "{what} 的错误要说清缺什么/怎么改（应含 {need}）：{err}"
            );
        }
    }

    /// 官方文档核对（Hy ASR 3.0 同步接口）：
    /// 请求字段是 model=hy-asr-3.0、source_type=1（post body）、data_len（未 Base64 的字节数）、
    /// data（Base64）、voice_encode_format=wav。
    #[test]
    fn request_body_matches_official_sync_interface() {
        let samples = [1i16, -2, 3, -4, 5];
        let body: Value =
            serde_json::from_str(&request_body(TENCENT_MODEL, TENCENT_URL, &samples)).unwrap();
        assert_eq!(body["model"], "hy-asr-3.0");
        assert_eq!(body["source_type"], 1);
        assert_eq!(body["voice_encode_format"], "wav");
        let data = body["data"].as_str().unwrap();
        let wav = STANDARD.decode(data).unwrap();
        assert_eq!(
            body["data_len"].as_u64().unwrap() as usize,
            wav.len(),
            "data_len 必须是未 Base64 前的字节数"
        );
        // WAV 头：RIFF ... WAVE，16kHz / 16bit / 单声道
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        let u16_at = |off: usize| u16::from_le_bytes([wav[off], wav[off + 1]]);
        let u32_at = |off: usize| {
            u32::from_le_bytes([wav[off], wav[off + 1], wav[off + 2], wav[off + 3]])
        };
        assert_eq!(u16_at(22), 1, "单声道");
        assert_eq!(u32_at(24), 16_000, "采样率 16k");
        assert_eq!(u16_at(34), 16, "16bit");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32_at(40) as usize, samples.len() * 2);
        // 音频样本按小端原样写入
        assert_eq!(&wav[44..], &[1, 0, 0xfe, 0xff, 3, 0, 0xfc, 0xff, 5, 0]);
    }

    /// 模型名与接口地址必须真的进入请求：换模型/换官方 WAND 同步接口都按文档组包。
    #[test]
    fn custom_model_and_wand_sync_endpoint_are_respected() {
        let wand_url = "https://tokenhub.tencentmaas.com/v1/wand/asrproxy/sync_transcribe";
        let samples = [7i16, -8];
        // 默认 Hy ASR 3.0 地址：自定义模型名要原样发送
        let hy: Value = serde_json::from_str(&request_body("my-custom-model", TENCENT_URL, &samples))
            .unwrap();
        assert_eq!(hy["model"], "my-custom-model");
        assert_eq!(hy["source_type"], 1);
        assert!(hy.get("data_len").is_some());
        // 官方 WAND 同步接口（hy-asr-3.0-preview / wand-asr-v1）：不需要 source_type / data_len
        let wand: Value =
            serde_json::from_str(&request_body("hy-asr-3.0-preview", wand_url, &samples)).unwrap();
        assert_eq!(wand["model"], "hy-asr-3.0-preview");
        assert_eq!(wand["voice_encode_format"], "wav");
        assert!(wand["data"].as_str().is_some());
        assert!(wand.get("source_type").is_none(), "WAND 同步接口不要求 source_type");
        assert!(wand.get("data_len").is_none(), "WAND 同步接口不要求 data_len");
    }

    /// 超过官方 60 秒上限的录音要自动切段，且每段 Base64 后都在 3MB 以内。
    #[test]
    fn long_audio_is_chunked_under_official_limits() {
        // 60 秒 = 正好超过 55 秒的单段上限 → 切成 2 段
        let samples = vec![0i16; 60 * 16_000];
        let chunks = chunk_samples(&samples);
        assert_eq!(chunks.len(), 2, "60 秒超 55 秒上限，必须切成两段");
        assert_eq!(chunks[0].len(), MAX_CHUNK_SAMPLES);
        assert_eq!(chunks[1].len(), 5 * 16_000);
        for chunk in chunks {
            let body = request_body(TENCENT_MODEL, TENCENT_URL, chunk);
            let v: Value = serde_json::from_str(&body).unwrap();
            let encoded = v["data"].as_str().unwrap();
            assert!(
                encoded.len() <= 3 * 1024 * 1024,
                "单段 Base64 {} 字节超过官方 3MB 上限",
                encoded.len()
            );
        }
        // 空音频不产生请求
        assert!(chunk_samples(&[]).is_empty());
    }

    /// 多段结果拼接：英文/数字边界补空格，中文直接拼，空段忽略
    #[test]
    fn chunk_texts_join_without_gluing_english_words() {
        let mut acc = String::new();
        append_chunk_text(&mut acc, "  hello ");
        append_chunk_text(&mut acc, "world ");
        assert_eq!(acc, "hello world");
        let mut zh = String::new();
        append_chunk_text(&mut zh, "你好");
        append_chunk_text(&mut zh, "世界。");
        assert_eq!(zh, "你好世界。");
        let mut punct = String::new();
        append_chunk_text(&mut punct, "hello,");
        append_chunk_text(&mut punct, "world");
        assert_eq!(punct, "hello, world");
        append_chunk_text(&mut zh, "   ");
        assert_eq!(zh, "你好世界。", "空段不能改变已有文本");
    }

    /// 官方返回体：{"output":{"text":"...","status":"completed"}}
    #[test]
    fn parses_completed_response_text() {
        let body = r#"{
            "output": {
                "duration_ms": 15230,
                "text": " 大家好，欢迎来到今天的会议 ",
                "request_id": "fd8a1c2f",
                "status": "completed"
            }
        }"#;
        assert_eq!(parse_ok_body(body).unwrap(), "大家好，欢迎来到今天的会议");
    }

    /// 官方错误体：HTTP 4xx + {"error":{"code":"401002","message_zh":"...","message":"..."}}
    #[test]
    fn parses_official_error_body_in_chinese() {
        let body = r#"{
            "error": {
                "message": "Invalid API key",
                "message_zh": "API Key 不存在或签名校验失败",
                "code": "401002",
                "type": "gateway_error"
            }
        }"#;
        let msg = parse_error_body(401, body);
        assert!(msg.contains("401002"), "错误码要带上：{msg}");
        assert!(msg.contains("API Key 不存在"), "优先展示中文说明：{msg}");

        // message_zh 是空串 / 空白时不能挡住后面真正的 message
        let body = r#"{"error":{"message_zh":"  ","message":"Invalid API key","code":"401002"}}"#;
        let msg = parse_error_body(401, body);
        assert!(
            msg.contains("Invalid API key"),
            "空的中文说明应回退到 message：{msg}"
        );
    }

    /// 返回 failed 状态不能被当成「成功但空文本」糊弄过去
    #[test]
    fn failed_status_is_reported_as_error() {
        let body = r#"{
            "output": { "status": "failed", "text": "" },
            "error": { "code": "502001", "message_zh": "上游模型服务异常" }
        }"#;
        let err = parse_ok_body(body).unwrap_err().to_string();
        assert!(err.contains("未完成") || err.contains("失败"), "{err}");
        assert!(err.contains("上游模型服务异常") || err.contains("502001"), "{err}");
    }

    /// 不是 JSON 的错误响应要带上 HTTP 状态码和截断的内容，不能只报一句“失败了”
    #[test]
    fn non_json_error_body_falls_back_to_status_and_head() {
        let msg = parse_error_body(502, "<html>Bad Gateway</html>");
        assert!(msg.contains("502"));
        assert!(msg.contains("Bad Gateway"));
    }
}
