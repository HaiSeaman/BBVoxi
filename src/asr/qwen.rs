//! 千问（阿里云百炼）实时语音识别：run-task → 二进制音频流 → result-generated → finish-task。
//! 地址已核实：wss://dashscope.aliyuncs.com/api-ws/v1/inference（鉴权走 Authorization: Bearer）。
//!
//! 支持两种官方模型，参数能力不同（以官方文档为准，不能一股脑全传）：
//! - `qwen-audio-3.1-asr-flash-streaming`：持续返回中间+最终结果；**不支持**
//!   `semantic_punctuation_enabled` / `disfluency_removal_enabled` /
//!   `intermediate_result_enabled`；
//! - `qwen-audio-3.1-asr-flash-message`：默认只返回定稿，需显式开
//!   `intermediate_result_enabled` 才有中间结果；支持 `disfluency_removal_enabled`，
//!   采样率只支持 16000Hz。
//!
//! 两者都支持 `vad_model`（3.1）、`heartbeat`、`vocabulary`、`input.context`、`language_hints`。

use super::{hotword_list, pcm_bytes, Kind, Parsed};
use crate::config::{Options, QwenConfig};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

/// 千问上下文增强单轮文本上限（官方：每轮 user+assistant 总计不超过 400 字符，超出从末尾截断）。
const CONTEXT_MAX_CHARS: usize = 400;
/// 即时热词 `vocabulary` 合并后最多 2000 个。
const VOCAB_MAX_WORDS: usize = 2000;

/// 是否为千问整句模型（Qwen-Audio-ASR-Message，支持去语气词与中间结果开关）。
pub fn is_message_model(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    m.contains("asr-flash-message") || m.ends_with("-message")
}

/// 是否为千问流式模型（Qwen-Audio-ASR-Streaming / Fun-ASR-Realtime）。
pub fn is_streaming_model(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    m.contains("asr-flash-streaming") || m.starts_with("fun-asr")
}

fn is_fun_asr(model: &str) -> bool {
    model.trim().to_ascii_lowercase().starts_with("fun-asr")
}

fn is_paraformer(model: &str) -> bool {
    model.trim().to_ascii_lowercase().contains("paraformer")
}

/// 千问-Audio-ASR 家族（流式 / 整句）支持即时热词与上下文。
fn is_qwen_audio(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    m.contains("qwen-audio") || m.contains("asr-flash-streaming") || m.contains("asr-flash-message")
}

/// 「自动添加标点」开关是否对该模型有意义。
///
/// 千问实时模型没有关闭标点的参数（文档里 `semantic_punctuation_enabled`
/// 只属于 Paraformer）；只有用户自己填 Paraformer 模型时才传这个开关。
pub fn supports_auto_punctuation(model: &str) -> bool {
    is_paraformer(model)
}

/// 「口语顺滑 / 去语气词」是否对该模型有效。
///
/// 官方明确 `disfluency_removal_enabled` 只在
/// `qwen-audio-3.1-asr-flash-message` 上生效，流式模型不支持。
pub fn supports_smooth(model: &str) -> bool {
    is_message_model(model)
}

/// `vad_model` 仅适用于 3.1 模型（message 与 streaming 3.1）。
fn supports_vad_model(model: &str) -> bool {
    is_message_model(model) || (is_streaming_model(model) && model.contains("3.1"))
}

fn supports_language_hints(model: &str) -> bool {
    is_qwen_audio(model) || is_fun_asr(model)
}

fn supports_heartbeat(model: &str) -> bool {
    is_qwen_audio(model) || is_fun_asr(model)
}

fn supports_vocabulary(model: &str) -> bool {
    is_qwen_audio(model)
}

/// 界面语言代码 → 千问 `language_hints` 代码；`yue` 不在官方列表里，交给自动检测。
pub fn language_hint(lang: &str) -> Option<&'static str> {
    match lang {
        "zh" => Some("zh"),
        "en" => Some("en"),
        "ja" => Some("ja"),
        "ko" => Some("ko"),
        "fr" => Some("fr"),
        "de" => Some("de"),
        "ru" => Some("ru"),
        "es" => Some("es"),
        _ => None,
    }
}

/// 把热词拼进一条上下文文本；超过 400 字符的部分丢掉并返回丢弃数量。
fn context_text(hotwords: &[String]) -> (String, usize) {
    let mut text = String::new();
    let mut used = 0usize;
    let mut omitted = 0usize;
    for word in hotwords {
        let chars = word.chars().count();
        let sep = usize::from(!text.is_empty());
        if used + sep + chars > CONTEXT_MAX_CHARS {
            omitted += 1;
            continue;
        }
        if sep == 1 {
            text.push(' ');
        }
        text.push_str(word);
        used += sep + chars;
    }
    (text, omitted)
}

pub struct Qwen {
    task_id: String,
    model: String,
    options: Options,
    pub ready: bool,
}

impl Qwen {
    pub fn new(cfg: &QwenConfig, options: &Options) -> Self {
        Self {
            task_id: uuid::Uuid::new_v4().to_string(),
            model: cfg.model.trim().to_string(),
            options: options.clone(),
            ready: false,
        }
    }

    pub fn start_messages(&self) -> Vec<Message> {
        let model = self.model.trim();
        let mut parameters = json!({
            "format": "pcm",
            "sample_rate": 16_000,
        });
        if supports_vad_model(model) {
            // 近场听写 VAD。官方默认 far_field_meeting_16k 是「远场会议」场景，
            // 对麦克风说话的输入法场景用近场更准。
            parameters["vad_model"] = json!("near_meeting_16k");
        }
        if supports_heartbeat(model) {
            // 静音时保持连接，否则长时间不说话会被服务端断开。
            parameters["heartbeat"] = json!(true);
        }
        if supports_smooth(model) {
            parameters["disfluency_removal_enabled"] = json!(self.options.smooth);
        }
        if is_message_model(model) {
            // 整句模型默认只给最终结果，显式打开才有「边说边出字」。
            parameters["intermediate_result_enabled"] = json!(true);
        }
        if supports_auto_punctuation(model) {
            parameters["semantic_punctuation_enabled"] = json!(self.options.auto_punctuation);
        }
        if supports_language_hints(model) {
            if let Some(hint) = language_hint(&self.options.language) {
                parameters["language_hints"] = json!([hint]);
            }
        }

        let mut input = json!({});
        let hotwords = hotword_list(&self.options.hotwords);
        if !hotwords.is_empty() && supports_vocabulary(model) {
            // 即时热词：权重 4（官方范围 1~5，高优先但不过分抢占正常识别）。
            let vocab: serde_json::Map<String, serde_json::Value> = hotwords
                .iter()
                .take(VOCAB_MAX_WORDS)
                .map(|w| (w.clone(), json!(4)))
                .collect();
            parameters["vocabulary"] = json!(vocab);

            // 上下文增强：官方限制单轮总长 400 字符，超出会被服务端从末尾截断。
            let (ctx, omitted) = context_text(&hotwords);
            if omitted > 0 {
                crate::log::log(format!(
                    "千问上下文增强超过 {CONTEXT_MAX_CHARS} 字符上限，已忽略末尾 {omitted} 个词（即时热词词表不受影响）"
                ));
            }
            if !ctx.is_empty() {
                input["context"] = json!([{
                    "role": "user",
                    "content": [{ "type": "input_text", "text": ctx }]
                }]);
            }
        }

        let body = json!({
            "header": { "action": "run-task", "task_id": self.task_id, "streaming": "duplex" },
            "payload": {
                "task_group": "audio",
                "task": "asr",
                "function": "recognition",
                "model": self.model,
                "parameters": parameters,
                "input": input
            }
        });
        vec![Message::text(body.to_string())]
    }

    pub fn audio_messages(&mut self, pcm: &[i16]) -> Vec<Message> {
        vec![Message::binary(pcm_bytes(pcm))]
    }

    pub fn finish_messages(&mut self) -> Vec<Message> {
        let body = json!({
            "header": { "action": "finish-task", "task_id": self.task_id, "streaming": "duplex" },
            "payload": { "input": {} }
        });
        vec![Message::text(body.to_string())]
    }

    pub fn parse(&mut self, msg: Message) -> Parsed {
        let text = match msg {
            Message::Text(t) => t.to_string(),
            Message::Binary(b) => String::from_utf8_lossy(&b).to_string(),
            Message::Close(frame) => return super::parse_close("千问", frame),
            _ => return Parsed::Ignored,
        };
        parse_json(&text, &mut self.ready)
    }
}

fn parse_json(text: &str, ready: &mut bool) -> Parsed {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
        // 坏帧不能整帧静默吞掉：协议一变，现场就是"等 8 秒超时 → 没有识别到内容"，
        // 而日志里一条线索都没有（豆包那边早就这么记了，这里补齐）。
        // 只打前 16 个字符，不把整帧倒进日志。
        crate::log::log(format!(
            "千问响应不是合法 JSON（前 16 字符：{}）",
            text.chars().take(16).collect::<String>()
        ));
        return Parsed::Ignored;
    };
    match v["header"]["event"].as_str().unwrap_or("") {
        "task-started" => {
            *ready = true;
            Parsed::Ignored
        }
        "task-finished" => Parsed::Finished,
        "task-failed" => {
            let code = v["header"]["error_code"].as_str().unwrap_or("TASK_FAILED");
            let msg = v["header"]["error_message"].as_str().unwrap_or("");
            Parsed::Error(format!("{code}: {msg}"))
        }
        "result-generated" => {
            let sentence = &v["payload"]["output"]["sentence"];
            if sentence["heartbeat"].as_bool().unwrap_or(false) {
                return Parsed::Ignored; // 心跳包不计入
            }
            let text = sentence["text"].as_str().unwrap_or("").trim().to_string();
            if text.is_empty() {
                return Parsed::Ignored;
            }
            let kind = if sentence["sentence_end"].as_bool().unwrap_or(false) {
                Kind::Final
            } else {
                Kind::Partial
            };
            // 千问的结束是单独一条 task-finished，不会跟文本同包。
            // `sentence_id` 用来对"同一句被重复上报"做幂等（见 `Transcript`）：
            // 没有它，服务端把某句的定稿多发一次，主人屏幕上就是同一句两遍。
            Parsed::Text {
                kind,
                text,
                finished: false,
                id: sentence["sentence_id"].as_i64(),
            }
        }
        _ => Parsed::Ignored,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start_json(cfg: &QwenConfig, options: &Options) -> serde_json::Value {
        match &Qwen::new(cfg, options).start_messages()[0] {
            Message::Text(t) => serde_json::from_str(t).expect("启动帧应为合法 JSON"),
            _ => panic!("应为文本帧"),
        }
    }

    fn options_with(f: impl FnOnce(&mut Options)) -> Options {
        let mut o = Options::default();
        f(&mut o);
        o
    }

    /// 回归（断线被说成"没有识别到内容"）：千问收到**任何**关闭帧都当成
    /// "识别正常结束"，关闭码和原因全丢。过载、鉴权掉线时主人看到的是
    /// 「没有识别到内容，请靠近麦克风再说一次」—— 服务端的问题说成了主人的问题。
    /// 豆包那边早就按"只有 Close(Normal) 才算正常"处理，这里补齐。
    #[test]
    fn abnormal_close_reports_the_reason() {
        use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
        use tokio_tungstenite::tungstenite::protocol::CloseFrame;

        let mut q = Qwen::new(&QwenConfig::default(), &Options::default());
        let close = Message::Close(Some(CloseFrame {
            code: CloseCode::Error,
            reason: "server busy".into(),
        }));
        match q.parse(close) {
            Parsed::Error(e) => {
                assert!(e.contains("服务端内部错误"), "应给出关闭码含义：{e}");
                assert!(e.contains("server busy"), "应带上服务端原因：{e}");
            }
            other => panic!("异常关闭要报错，实际：{other:?}"),
        }

        // 正常收尾（关闭帧是 Normal 或压根没给码）仍算正常结束
        let mut normal = Qwen::new(&QwenConfig::default(), &Options::default());
        let frame = Message::Close(Some(CloseFrame {
            code: CloseCode::Normal,
            reason: "done".into(),
        }));
        assert!(matches!(normal.parse(frame), Parsed::Finished));
        let mut bare = Qwen::new(&QwenConfig::default(), &Options::default());
        assert!(matches!(bare.parse(Message::Close(None)), Parsed::Finished));
    }

    /// 千问流式模型不支持 `semantic_punctuation_enabled`（该参数只属于 Paraformer），
    /// 不能把「自动添加标点」开关塞给它；只有自定义 Paraformer 模型才传。
    #[test]
    fn streaming_model_does_not_send_unsupported_punctuation_param() {
        let off = start_json(
            &QwenConfig::default(),
            &options_with(|o| o.auto_punctuation = false),
        );
        assert!(off["payload"]["parameters"]["semantic_punctuation_enabled"].is_null());

        let cfg = QwenConfig {
            model: "paraformer-realtime-v2".into(),
            ..QwenConfig::default()
        };
        let on = start_json(&cfg, &options_with(|o| o.auto_punctuation = true));
        assert_eq!(
            on["payload"]["parameters"]["semantic_punctuation_enabled"],
            true
        );
    }

    /// 「口语顺滑」只对整句模型（qwen-audio-3.1-asr-flash-message）有效；
    /// 流式模型不能发官方不支持的 `disfluency_removal_enabled`。
    #[test]
    fn smooth_only_sent_to_message_model() {
        let streaming = start_json(&QwenConfig::default(), &options_with(|o| o.smooth = true));
        assert!(
            streaming["payload"]["parameters"]["disfluency_removal_enabled"].is_null(),
            "流式模型不支持去语气词参数"
        );

        let cfg = QwenConfig {
            model: crate::config::QWEN_MODEL_MESSAGE.into(),
            ..QwenConfig::default()
        };
        let on = start_json(&cfg, &options_with(|o| o.smooth = true));
        assert_eq!(
            on["payload"]["parameters"]["disfluency_removal_enabled"],
            true
        );
        let off = start_json(&cfg, &options_with(|o| o.smooth = false));
        assert_eq!(
            off["payload"]["parameters"]["disfluency_removal_enabled"],
            false
        );
    }

    /// 流式 3.1：只传近场 VAD，不传 `intermediate_result_enabled`
    /// （该参数仅属于整句模型，流式模型本来就持续返回中间结果）。
    #[test]
    fn streaming_31_uses_near_field_vad_without_message_only_param() {
        let body = start_json(&QwenConfig::default(), &Options::default());
        assert_eq!(
            body["payload"]["parameters"]["vad_model"],
            "near_meeting_16k"
        );
        assert!(body["payload"]["parameters"]["intermediate_result_enabled"].is_null());
    }

    /// 整句 3.1：近场 VAD + 显式打开中间结果（官方默认关，不开就没有「边说边出字」）。
    #[test]
    fn message_model_enables_intermediate_results_and_near_field_vad() {
        let cfg = QwenConfig {
            model: crate::config::QWEN_MODEL_MESSAGE.into(),
            ..QwenConfig::default()
        };
        let body = start_json(&cfg, &Options::default());
        assert_eq!(
            body["payload"]["parameters"]["vad_model"],
            "near_meeting_16k"
        );
        assert_eq!(
            body["payload"]["parameters"]["intermediate_result_enabled"],
            true
        );
    }

    /// 3.0 流式模型官方文档没有 `vad_model`（仅适用于 3.1），不能传。
    #[test]
    fn streaming_30_does_not_send_31_only_vad_model() {
        let cfg = QwenConfig {
            model: "qwen-audio-3.0-asr-flash-streaming".into(),
            ..QwenConfig::default()
        };
        let body = start_json(&cfg, &Options::default());
        assert!(body["payload"]["parameters"]["vad_model"].is_null());
    }

    /// 识别语言 → `language_hints`（官方支持 zh/en/ja/ko/fr/de/ru/es 等；
    /// 粤语不在列表里，保持自动检测）。
    #[test]
    fn language_selection_reaches_language_hints() {
        let en = start_json(
            &QwenConfig::default(),
            &options_with(|o| o.language = "en".into()),
        );
        assert_eq!(en["payload"]["parameters"]["language_hints"], json!(["en"]));
        let es = start_json(
            &QwenConfig::default(),
            &options_with(|o| o.language = "es".into()),
        );
        assert_eq!(es["payload"]["parameters"]["language_hints"], json!(["es"]));
        let auto = start_json(&QwenConfig::default(), &Options::default());
        assert!(auto["payload"]["parameters"]["language_hints"].is_null());
        let yue = start_json(
            &QwenConfig::default(),
            &options_with(|o| o.language = "yue".into()),
        );
        assert!(yue["payload"]["parameters"]["language_hints"].is_null());
    }

    /// 上下文 400 字符上限：超出部分不能发出去充数（服务端会截断），并保留完整即时热词。
    #[test]
    fn context_text_is_truncated_at_400_chars() {
        let words: Vec<String> = (0..80).map(|i| format!("热词{i:04}")).collect();
        let (ctx, omitted) = context_text(&words);
        assert!(ctx.chars().count() <= CONTEXT_MAX_CHARS);
        assert!(omitted > 0, "80 个 6 字词+空格会超过 400 字符");
        assert!(ctx.starts_with("热词0000 热词0001"));
    }

    /// 模型能力识别：界面据此决定开关是否可用，不能把流式/整句搞反。
    #[test]
    fn model_capabilities_are_detected() {
        use crate::config::{QWEN_MODEL, QWEN_MODEL_MESSAGE};
        assert!(!is_message_model(QWEN_MODEL));
        assert!(is_streaming_model(QWEN_MODEL));
        assert!(!supports_smooth(QWEN_MODEL));
        assert!(!supports_auto_punctuation(QWEN_MODEL));

        assert!(is_message_model(QWEN_MODEL_MESSAGE));
        assert!(supports_smooth(QWEN_MODEL_MESSAGE));
        assert!(supports_vad_model(QWEN_MODEL_MESSAGE));
        assert!(!supports_auto_punctuation(QWEN_MODEL_MESSAGE));

        assert!(supports_vad_model(QWEN_MODEL));
        assert!(!supports_vad_model("qwen-audio-3.0-asr-flash-streaming"));
        assert!(is_fun_asr("fun-asr-realtime"));
        assert!(!supports_vocabulary("fun-asr-realtime"));
        assert!(supports_vocabulary(QWEN_MODEL));
    }

    /// 个人词典（热词）：千问走「即时热词词表 + 上下文增强」两条通道，
    /// 没填词时一个字段都不能多（行为与升级前完全一致）。
    #[test]
    fn hotwords_reach_vocabulary_and_context() {
        let cfg = QwenConfig::default();
        // 没填词：不带 vocabulary / context
        let empty = start_json(&cfg, &Options::default());
        assert!(empty["payload"]["parameters"]["vocabulary"].is_null());
        assert!(empty["payload"]["input"]["context"].is_null());

        let o = options_with(|o| {
            o.hotwords = "  宝可梦 \n\n张三丰\n  \nBBVoxi\n".into();
        });
        let body = start_json(&cfg, &o);
        // 去空行、去首尾空格后恰好 3 个词
        assert_eq!(body["payload"]["parameters"]["vocabulary"]["宝可梦"], 4);
        assert_eq!(body["payload"]["parameters"]["vocabulary"]["张三丰"], 4);
        assert_eq!(body["payload"]["parameters"]["vocabulary"]["BBVoxi"], 4);
        assert_eq!(
            body["payload"]["parameters"]["vocabulary"]
                .as_object()
                .map(|m| m.len()),
            Some(3)
        );
        assert_eq!(
            body["payload"]["input"]["context"][0]["content"][0]["text"],
            "宝可梦 张三丰 BBVoxi"
        );
        assert_eq!(body["payload"]["input"]["context"][0]["role"], "user");
    }

    fn feed(raw: &str) -> Parsed {
        let mut ready = false;
        parse_json(raw, &mut ready)
    }

    #[test]
    fn parses_task_started_and_finished() {
        let mut ready = false;
        assert!(matches!(
            parse_json(
                r#"{"header":{"event":"task-started"},"payload":{}}"#,
                &mut ready
            ),
            Parsed::Ignored
        ));
        assert!(
            ready,
            "task-started 必须把 ready 置起来（否则不会开始送音频）"
        );

        let finished = parse_json(
            r#"{"header":{"event":"task-finished"},"payload":{}}"#,
            &mut ready,
        );
        assert!(
            matches!(finished, Parsed::Finished),
            "task-finished 必须以 Finished 结束会话，实际 {finished:?}"
        );
    }

    #[test]
    fn partial_and_final_sentences() {
        let partial = feed(
            r#"{"header":{"event":"result-generated"},"payload":{"output":{"sentence":{"text":"今天天气","sentence_end":false,"sentence_id":1}},"usage":null}}"#,
        );
        match partial {
            Parsed::Text {
                kind,
                text,
                finished,
                ..
            } => {
                assert_eq!(kind, Kind::Partial);
                assert_eq!(text, "今天天气");
                assert!(!finished, "千问普通中间结果不该结束会话");
            }
            _ => panic!("应解析出中间结果"),
        }

        let fin = feed(
            r#"{"header":{"event":"result-generated"},"payload":{"output":{"sentence":{"text":"今天天气不错。","sentence_end":true,"sentence_id":1}},"usage":{"duration":3}}}"#,
        );
        match fin {
            Parsed::Text { kind, text, id, .. } => {
                assert_eq!(kind, Kind::Final);
                assert_eq!(text, "今天天气不错。");
                assert_eq!(
                    id,
                    Some(1),
                    "必须把 sentence_id 带出来：没有它，同一句被重复上报时就会多打一份字"
                );
            }
            _ => panic!("应解析出最终结果"),
        }
    }

    #[test]
    fn heartbeat_is_ignored() {
        assert!(matches!(
            feed(
                r#"{"header":{"event":"result-generated"},"payload":{"output":{"sentence":{"text":"啊","heartbeat":true,"sentence_id":0}}}}"#
            ),
            Parsed::Ignored
        ));
    }

    #[test]
    fn task_failed_carries_server_message() {
        match feed(
            r#"{"header":{"event":"task-failed","error_code":"CLIENT_ERROR","error_message":"request timeout after 23 seconds."}}"#,
        ) {
            Parsed::Error(e) => assert!(e.contains("request timeout")),
            _ => panic!("应报错"),
        }
    }
}
