//! 豆包（火山引擎）新版实时语音识别（纯 JSON 文本事件，官方推荐）。
//!
//! 官方文档：<https://docs.volcengine.com/docs/doubao-voice/real-time-speech-recognition?lang=zh>
//! 官方 Python 示例：文档页「sauc_realtime_python.zip」里的 `protocol.py`。
//!
//! 交互流程（每一步都与官方文档/示例核对过）：
//! 1. 连接 `wss://openspeech.bytedance.com/api/v3/speech-to-text/realtime`，请求头只带 `X-Api-Key`；
//! 2. 发送 `session.create`（含模型 `seed-asr-realtime-2.0`、`delay`、VAD、扩展参数），
//!    等收到 `session.created` 后才开始上传音频；
//! 3. 每包音频用 `input_audio_buffer.append` 文本事件发送（`audio` 是 PCM 的 Base64）；
//! 4. 说完发送 `session.close`，必须继续收包直到 `session.closed`（`completed` 不等于结束）；
//! 5. 临时文字在 `conversation.item.input_audio_transcription.partial` 的 `partial_transcript`，
//!    定稿在 `...completed` 的 `transcript`；同一 `item_id` 算同一句，临时结果整句覆盖。

use super::{hotword_list, pcm_bytes, Kind, Parsed};
use crate::config::{DoubaoConfig, Options, DOUBAO_MODEL};
use anyhow::Result;
use base64::Engine as _;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use tokio_tungstenite::tungstenite::Message;

/// 新版实时接口的扩展参数挂在 `session.create` 顶层的 `extension.request`
/// （不是旧版 `request`，也不在 `session.audio.input` 里面 —— 这是官方示例的写法）。
const EVENT_CREATED: &str = "session.created";
const EVENT_PARTIAL: &str = "conversation.item.input_audio_transcription.partial";
const EVENT_COMPLETED: &str = "conversation.item.input_audio_transcription.completed";
const EVENT_CLOSED: &str = "session.closed";
const EVENT_ERROR: &str = "error";
const EVENT_FAILED: &str = "session.failed";
const EVENT_SPEECH_STARTED: &str = "input_audio_buffer.speech_started";
const EVENT_ITEM_ADDED: &str = "conversation.item.added";
const EVENT_APPEND: &str = "input_audio_buffer.append";
const EVENT_SESSION_CREATE: &str = "session.create";
const EVENT_SESSION_CLOSE: &str = "session.close";

pub struct Doubao {
    /// 握手是否完成：收到 `session.created` 之前不能上传音频。
    pub ready: bool,
    cfg: DoubaoConfig,
    options: Options,
    /// 服务端 `item_id`（不透明字符串）按语音段开始/加入顺序映射成递增句子编号。
    /// 这样既保留同一句的幂等替换，又不依赖 item_id 的字符串格式。
    item_ids: HashMap<String, i64>,
    next_item_id: i64,
    /// 是否收到 `session.closed`：只有它才表示会话正常收尾。
    closed: bool,
}

impl Doubao {
    pub fn new(cfg: &DoubaoConfig, options: &Options) -> Self {
        Self {
            ready: false,
            cfg: cfg.clone(),
            options: options.clone(),
            item_ids: HashMap::new(),
            next_item_id: 1,
            closed: false,
        }
    }

    /// 会话创建事件。返回 Result 保持与统一接口一致（目前构建 JSON 不会失败）。
    pub fn start_messages(&self) -> Result<Vec<Message>> {
        Ok(vec![Message::text(
            build_session_create(&self.cfg, &self.options).to_string(),
        )])
    }

    /// 每来一帧音频就发一条追加事件：官方推荐 20～100 毫秒一包，会话层给豆包传 50 毫秒一帧，
    /// 按实时节奏到达，所以不需要旧版那种「先压一帧再发」的缓冲。
    pub fn audio_messages(&mut self, pcm: &[i16]) -> Vec<Message> {
        if pcm.is_empty() {
            return Vec::new();
        }
        let audio = base64::engine::general_purpose::STANDARD.encode(pcm_bytes(pcm));
        // type / event_id / base64 都是不含引号、反斜杠或控制字符的安全 ASCII 串，
        // 直接拼 JSON 文本可省掉 serde_json::Value 树与二次序列化复制。
        let event = format!(
            r#"{{"type":"{EVENT_APPEND}","event_id":"{}","audio":"{audio}"}}"#,
            new_event_id()
        );
        vec![Message::text(event)]
    }

    /// 松手后的结束指令：只发 session.close，然后继续等 session.closed。
    pub fn finish_messages(&mut self) -> Vec<Message> {
        let event = json!({ "type": EVENT_SESSION_CLOSE, "event_id": new_event_id() });
        vec![Message::text(event.to_string())]
    }

    pub fn parse(&mut self, msg: Message) -> Parsed {
        let text = match msg {
            Message::Text(t) => t.to_string(),
            Message::Binary(_) => {
                // 官方示例明确：新协议只收 JSON 文本帧，收到二进制说明协议不匹配
                return self.fail("豆包返回了二进制消息；新版实时接口应当只返回 JSON 文本事件");
            }
            Message::Close(frame) => {
                // 官方示例：没收到 session.closed 就断开，一律按失败处理，不能当正常结束
                // 异常关闭码无论何时都要把原因带出去，不能被“已收到 session.closed”吞掉。
                if let Some(f) = &frame {
                    if f.code != tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Normal {
                        return super::parse_close("豆包", frame);
                    }
                }
                if self.closed {
                    return Parsed::Finished;
                }
                return Parsed::Error(
                    "豆包连接在收到 session.closed 之前关闭，尾句结果可能不完整".into(),
                );
            }
            _ => return Parsed::Ignored,
        };
        let value: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                let head: String = text.chars().take(80).collect();
                return self.fail(&format!("豆包返回的内容不是合法 JSON（{e}）：{head}"));
            }
        };
        let kind = value["type"].as_str().unwrap_or("");
        match kind {
            EVENT_CREATED => {
                self.ready = true;
                if let Some(id) = value["session"]["id"].as_str() {
                    crate::log::log(format!("豆包实时会话已创建：{id}"));
                }
                Parsed::Ignored
            }
            // 官方在检测到语音开始时就分配 item_id；conversation.item.added 也带 item.id。
            // 提前在这里登记，句子编号才按说话先后排，而不是按哪个结果先回来排。
            EVENT_SPEECH_STARTED => {
                let _ = self.sentence_id(value["item_id"].as_str());
                Parsed::Ignored
            }
            EVENT_ITEM_ADDED => {
                let _ = self.sentence_id(value["item"]["id"].as_str());
                Parsed::Ignored
            }
            EVENT_PARTIAL => {
                let Some(text) = value["partial_transcript"].as_str() else {
                    crate::log::log("豆包临时结果缺少 partial_transcript，已忽略");
                    return Parsed::Ignored;
                };
                let id = self.sentence_id(value["item_id"].as_str());
                Parsed::Text {
                    kind: Kind::Partial,
                    text: text.trim().to_string(),
                    finished: false,
                    id,
                }
            }
            EVENT_COMPLETED => {
                let Some(text) = value["transcript"].as_str() else {
                    crate::log::log("豆包定稿结果缺少 transcript，已忽略");
                    return Parsed::Ignored;
                };
                let id = self.sentence_id(value["item_id"].as_str());
                Parsed::Text {
                    kind: Kind::Final,
                    text: text.trim().to_string(),
                    finished: false,
                    id,
                }
            }
            EVENT_CLOSED => {
                self.closed = true;
                Parsed::Finished
            }
            EVENT_ERROR => {
                let message = format_error("豆包返回错误", &value["error"]);
                if self.ready {
                    // 官方示例：会话建立后的 error 是可恢复的，记下来继续收包；
                    // 不能把它当会话结束，否则后面说的内容会全部丢掉。
                    crate::log::log(format!("{message}（可恢复，继续会话）"));
                    Parsed::Warning(message)
                } else {
                    // 还没建好会话就报错：连接没法继续，必须把官方原因报给主人
                    Parsed::Error(format_error("豆包创建会话被拒绝", &value["error"]))
                }
            }
            EVENT_FAILED => Parsed::Error(format_error("豆包会话失败", &value["error"])),
            _ => Parsed::Ignored,
        }
    }

    fn fail(&mut self, message: &str) -> Parsed {
        crate::log::log(message);
        Parsed::Error(message.to_string())
    }

    /// 给服务端的 item_id 分配稳定编号；同一句的临时/定稿结果拿到同一个号。
    fn sentence_id(&mut self, item_id: Option<&str>) -> Option<i64> {
        let key = item_id?.trim();
        if key.is_empty() {
            return None;
        }
        if let Some(id) = self.item_ids.get(key) {
            return Some(*id);
        }
        let id = self.next_item_id;
        self.next_item_id += 1;
        self.item_ids.insert(key.to_string(), id);
        Some(id)
    }
}

fn new_event_id() -> String {
    format!("evt_{}", uuid::Uuid::new_v4())
}

/// 拼装官方 `session.create` 事件（单独抽成纯函数方便测试逐项核对字段层级）。
pub(crate) fn build_session_create(cfg: &DoubaoConfig, options: &Options) -> Value {
    // 静音判停阈值：与旧版保持一致，没选档位就用官方默认 800ms；
    // 新版文档范围 [100, 5000]，这里再夹一次防手改配置越界。
    let silence_ms = if options.sentence_silence_ms > 0 {
        options.sentence_silence_ms.clamp(100, 5000)
    } else {
        800
    };

    let mut transcription = Map::new();
    transcription.insert("model".into(), json!(DOUBAO_MODEL));
    transcription.insert("delay".into(), json!(cfg.delay.as_api_str()));
    if options.hotwords_enabled {
        let words = hotword_list(&options.hotwords);
        if !words.is_empty() {
            // 新版文档：直传热词是字符串数组，挂在 transcription.keywords；
            // 旧版是 request.corpus.context 里的 JSON 字符串，位置和格式都不同。
            transcription.insert("keywords".into(), json!(words));
        }
    }

    // 文本处理等扩展参数：全部按新版文档字段名放进 extension.request。
    // 注意新版 sensitive_words_filter 是 JSON 对象（旧版是序列化后的字符串）。
    let mut request = Map::new();
    request.insert("enable_itn".into(), json!(options.itn));
    request.insert("enable_punc".into(), json!(options.auto_punctuation));
    request.insert("enable_ddc".into(), json!(options.smooth));
    if let Some(v) = options.zh_variant.api_value() {
        request.insert("output_zh_variant".into(), json!(v));
    }
    if options.first_word_accel {
        // 官方：加速强度默认 0（等于不加速），必须和开关一起发
        request.insert("enable_accelerate_text".into(), json!(true));
        request.insert("accelerate_score".into(), json!(10));
    }
    let sensitive = hotword_list(&options.sensitive_words);
    if !sensitive.is_empty() {
        request.insert(
            "sensitive_words_filter".into(),
            json!({
                "system_reserved_filter": false,
                "filter_with_signed": sensitive,
            }),
        );
    }

    json!({
        "type": EVENT_SESSION_CREATE,
        "event_id": new_event_id(),
        "session": {
            "id": uuid::Uuid::new_v4().to_string(),
            "type": "transcription",
            "audio": {
                "input": {
                    "format": { "type": "pcm", "rate": 16000 },
                    "transcription": Value::Object(transcription),
                    "turn_detection": {
                        "type": "server_vad",
                        "silence_duration_ms": silence_ms,
                    }
                }
            }
        },
        "extension": { "request": Value::Object(request) },
    })
}

/// 把 error / session.failed 里的错误详情拼成主人能看懂的一句话。
fn format_error(prefix: &str, err: &Value) -> String {
    let kind = err["type"].as_str().unwrap_or("");
    let code = match &err["code"] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    let message = err["message"]
        .as_str()
        .or_else(|| err.as_str())
        .unwrap_or("未知错误");
    let param = err["param"].as_str().unwrap_or("");
    let mut detail = String::new();
    if !kind.is_empty() {
        detail.push_str(kind);
    }
    if !code.is_empty() {
        if !detail.is_empty() {
            detail.push('，');
        }
        detail.push_str("code=");
        detail.push_str(&code);
    }
    if !param.is_empty() {
        if !detail.is_empty() {
            detail.push('，');
        }
        detail.push_str("参数=");
        detail.push_str(param);
    }
    if detail.is_empty() {
        format!("{prefix}：{message}")
    } else {
        format!("{prefix}（{detail}）：{message}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::Transcript;
    use crate::config::DoubaoDelay;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    fn cfg() -> DoubaoConfig {
        DoubaoConfig::default()
    }

    fn start_body(c: &DoubaoConfig, o: &Options) -> Value {
        let d = Doubao::new(c, o);
        let start = d.start_messages().expect("会话创建事件应能构建");
        let Message::Text(text) = &start[0] else {
            panic!("新版协议必须是 JSON 文本帧");
        };
        serde_json::from_str(text).unwrap()
    }

    fn event(v: Value) -> Message {
        Message::text(v.to_string())
    }

    fn created() -> Message {
        event(json!({
            "type": "session.created",
            "event_id": "evt_server_1",
            "session": { "id": "sess_1" }
        }))
    }

    fn partial(item: &str, text: &str) -> Message {
        event(json!({
            "type": EVENT_PARTIAL,
            "item_id": item,
            "content_index": 0,
            "partial_transcript": text,
        }))
    }

    fn completed(item: &str, text: &str) -> Message {
        event(json!({
            "type": EVENT_COMPLETED,
            "item_id": item,
            "content_index": 0,
            "transcript": text,
        }))
    }

    #[test]
    fn default_delay_is_high_in_session_create() {
        let body = start_body(&cfg(), &Options::default());
        assert_eq!(body["type"], "session.create");
        assert_eq!(body["session"]["type"], "transcription");
        assert_eq!(
            body["session"]["audio"]["input"]["transcription"]["model"],
            "seed-asr-realtime-2.0"
        );
        assert_eq!(
            body["session"]["audio"]["input"]["transcription"]["delay"],
            "high"
        );
        let input = &body["session"]["audio"]["input"];
        assert_eq!(input["format"]["type"], "pcm");
        assert_eq!(input["format"]["rate"], 16000);
        assert_eq!(input["turn_detection"]["type"], "server_vad");
        assert_eq!(input["turn_detection"]["silence_duration_ms"], 800);
    }

    #[test]
    fn every_delay_mode_reaches_official_field() {
        for mode in DoubaoDelay::ALL {
            let mut c = cfg();
            c.delay = mode;
            let body = start_body(&c, &Options::default());
            assert_eq!(
                body["session"]["audio"]["input"]["transcription"]["delay"],
                mode.as_api_str(),
                "{mode:?} 必须写到官方 transcription.delay"
            );
        }
    }

    #[test]
    fn end_window_size_uses_option_or_default() {
        let default = start_body(&cfg(), &Options::default());
        assert_eq!(
            default["session"]["audio"]["input"]["turn_detection"]["silence_duration_ms"],
            800
        );
        let chosen = start_body(
            &cfg(),
            &Options {
                sentence_silence_ms: 1500,
                ..Options::default()
            },
        );
        assert_eq!(
            chosen["session"]["audio"]["input"]["turn_detection"]["silence_duration_ms"],
            1500
        );
        // 手改配置越界时夹到官方 [100,5000]，不让服务端收到非法值
        let too_small = start_body(
            &cfg(),
            &Options {
                sentence_silence_ms: 10,
                ..Options::default()
            },
        );
        assert_eq!(
            too_small["session"]["audio"]["input"]["turn_detection"]["silence_duration_ms"],
            100
        );
    }

    /// 标点、顺滑、数字、繁体、敏感词、首字加速都必须在顶层 extension.request 下，
    /// 字段名与新版文档逐项对齐（不能残留旧版 request.* 结构）。
    #[test]
    fn text_options_go_into_top_level_extension_request() {
        let mut c = cfg();
        c.delay = DoubaoDelay::Medium;
        let body = start_body(
            &c,
            &Options {
                auto_punctuation: false,
                smooth: true,
                itn: false,
                zh_variant: crate::config::ZhVariant::Taiwan,
                first_word_accel: true,
                sensitive_words: " 密码 , 身份证， ,, ".into(),
                ..Options::default()
            },
        );
        assert!(body["request"].is_null(), "旧版顶层 request 不应再出现");
        assert!(body["audio"].is_null(), "旧版顶层 audio 不应再出现");
        let req = &body["extension"]["request"];
        assert_eq!(req["enable_punc"], false);
        assert_eq!(req["enable_ddc"], true);
        assert_eq!(req["enable_itn"], false);
        assert_eq!(req["output_zh_variant"], "tw");
        assert_eq!(req["enable_accelerate_text"], true);
        assert_eq!(req["accelerate_score"], 10);
        let filter = &req["sensitive_words_filter"];
        assert!(filter.is_object(), "新版敏感词必须是对象，不是转义字符串");
        assert_eq!(filter["system_reserved_filter"], false);
        assert_eq!(filter["filter_with_signed"][0], "密码");
        assert_eq!(filter["filter_with_signed"][1], "身份证");
        assert_eq!(
            filter["filter_with_signed"].as_array().map(Vec::len),
            Some(2)
        );
        // extension 不能错放进 session 里面
        assert!(body["session"]["extension"].is_null());
        assert!(body["session"]["audio"]["input"]["extension"].is_null());
    }

    #[test]
    fn off_options_are_sent_as_false_and_optional_fields_omitted() {
        let body = start_body(
            &cfg(),
            &Options {
                auto_punctuation: false,
                smooth: false,
                itn: false,
                zh_variant: crate::config::ZhVariant::Simplified,
                first_word_accel: false,
                sensitive_words: String::new(),
                ..Options::default()
            },
        );
        let req = &body["extension"]["request"];
        assert_eq!(req["enable_punc"], false);
        assert_eq!(req["enable_ddc"], false);
        assert_eq!(req["enable_itn"], false);
        assert!(req["output_zh_variant"].is_null());
        assert!(req["enable_accelerate_text"].is_null());
        assert!(req["accelerate_score"].is_null());
        assert!(req["sensitive_words_filter"].is_null());
    }

    #[test]
    fn traditional_variants_map_to_official_values() {
        for (variant, expect) in [
            (crate::config::ZhVariant::Traditional, "traditional"),
            (crate::config::ZhVariant::Taiwan, "tw"),
            (crate::config::ZhVariant::HongKong, "hk"),
        ] {
            let body = start_body(
                &cfg(),
                &Options {
                    zh_variant: variant,
                    ..Options::default()
                },
            );
            assert_eq!(body["extension"]["request"]["output_zh_variant"], expect);
        }
    }

    /// 新版直传热词是 transcription.keywords 字符串数组；隐藏/为空时不发。
    #[test]
    fn hotwords_go_into_transcription_keywords_as_string_array() {
        let body = start_body(
            &cfg(),
            &Options {
                hotwords: " 宝可梦 , 张三丰,宝可梦\nBBVoxi".into(),
                hotwords_enabled: true,
                ..Options::default()
            },
        );
        let keywords = &body["session"]["audio"]["input"]["transcription"]["keywords"];
        assert_eq!(
            keywords,
            &json!(["宝可梦", "张三丰", "宝可梦", "BBVoxi"]),
            "热词应是 transcription.keywords 字符串数组（顺序沿用词典）"
        );
        // 旧位置不能再出现
        assert!(body["request"]["corpus"].is_null());
        assert!(body["extension"]["request"]["corpus"].is_null());

        let empty = start_body(&cfg(), &Options::default());
        assert!(empty["session"]["audio"]["input"]["transcription"]["keywords"].is_null());

        let off = start_body(
            &cfg(),
            &Options {
                hotwords: "宝可梦".into(),
                hotwords_enabled: false,
                ..Options::default()
            },
        );
        assert!(off["session"]["audio"]["input"]["transcription"]["keywords"].is_null());
    }

    #[test]
    fn audio_is_base64_json_append_with_unique_event_id() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let first = d.audio_messages(&[1i16, -2]);
        assert_eq!(first.len(), 1, "1 帧音频对应 1 条追加事件，不需要旧版缓冲");
        let Message::Text(text) = &first[0] else {
            panic!("音频追加事件应是 JSON 文本帧");
        };
        let v: Value = serde_json::from_str(text).unwrap();
        assert_eq!(v["type"], "input_audio_buffer.append");
        let id1 = v["event_id"]
            .as_str()
            .expect("每条事件都要带 event_id")
            .to_string();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(v["audio"].as_str().unwrap())
            .unwrap();
        assert_eq!(decoded, vec![1, 0, 0xfe, 0xff], "PCM 小端字节、Base64 编码");
        assert!(d.audio_messages(&[]).is_empty(), "空帧不发送无意义事件");

        let second = d.audio_messages(&[3i16]);
        let Message::Text(text2) = &second[0] else {
            panic!()
        };
        let v2: Value = serde_json::from_str(text2).unwrap();
        assert_ne!(
            v2["event_id"].as_str().unwrap(),
            id1,
            "每个事件 ID 必须不同"
        );
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(v2["audio"].as_str().unwrap())
                .unwrap(),
            vec![3, 0]
        );
    }

    /// 豆包 50ms 帧：800 个 i16 采样（1600 字节 PCM）打包为 1 条 append，Base64 解码一致。
    #[test]
    fn doubao_50ms_frame_is_one_append_event_with_exact_pcm_bytes() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let pcm = vec![0x1234i16; crate::audio::DOUBAO_FRAME_SAMPLES];
        let messages = d.audio_messages(&pcm);
        assert_eq!(messages.len(), 1, "一帧 50ms 对应一条追加事件");
        let Message::Text(text) = &messages[0] else {
            panic!("必须是 JSON 文本帧");
        };
        let v: Value = serde_json::from_str(text).unwrap();
        assert_eq!(v["type"], "input_audio_buffer.append");
        assert!(v["event_id"]
            .as_str()
            .is_some_and(|s| s.starts_with("evt_")));
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(v["audio"].as_str().unwrap())
            .unwrap();
        assert_eq!(decoded.len(), crate::audio::DOUBAO_FRAME_SAMPLES * 2);
        assert_eq!(&decoded[..2], &0x1234i16.to_le_bytes());
        assert_eq!(&decoded[decoded.len() - 2..], &0x1234i16.to_le_bytes());
    }

    #[test]
    fn finish_sends_session_close_event() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let msgs = d.finish_messages();
        assert_eq!(msgs.len(), 1);
        let Message::Text(text) = &msgs[0] else {
            panic!()
        };
        let v: Value = serde_json::from_str(text).unwrap();
        assert_eq!(v["type"], "session.close");
        assert!(v["event_id"].as_str().is_some_and(|s| !s.is_empty()));
    }

    #[test]
    fn ready_only_after_session_created() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        assert!(!d.ready, "握手确认前不能上传音频");
        match d.parse(created()) {
            Parsed::Ignored => {}
            other => panic!("session.created 只表示就绪，应 Ignored，实际：{other:?}"),
        }
        assert!(d.ready);
    }

    /// partial 是当前句完整临时快照：同一 item_id 要整句覆盖，定稿后清掉预览；
    /// completed 是定稿但不是会话结束，必须等 session.closed。
    #[test]
    fn partial_and_completed_flow_with_item_ids() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let mut t = Transcript::default();
        assert!(matches!(d.parse(created()), Parsed::Ignored));

        match d.parse(partial("item_A", "今天")) {
            Parsed::Text {
                kind: Kind::Partial,
                text,
                finished: false,
                id: Some(id),
            } => {
                assert_eq!(text, "今天");
                assert_eq!(id, 1, "第一句编号从 1 开始");
            }
            other => panic!("应返回临时结果，实际：{other:?}"),
        }
        match d.parse(partial("item_A", "今天天气")) {
            Parsed::Text {
                kind: Kind::Partial,
                text,
                id: Some(id),
                ..
            } => {
                assert_eq!(text, "今天天气");
                assert_eq!(id, 1, "同一 item_id 必须拿到同一个句子编号");
            }
            other => panic!("应返回临时结果，实际：{other:?}"),
        }

        // 通过累积层走真实流程：临时结果覆盖显示 → 定稿替换 → 下一句
        let mut d2 = Doubao::new(&cfg(), &Options::default());
        let mut t2 = Transcript::default();
        for m in [
            created(),
            partial("item_A", "今天"),
            partial("item_A", "今天天气"),
            completed("item_A", "今天天气不错。"),
            partial("item_B", "明天"),
            completed("item_B", "明天见。"),
        ] {
            t2.absorb(d2.parse(m));
        }
        assert_eq!(t2.display_text(), "今天天气不错。明天见。");
        assert!(!t2.done, "completed 不代表会话结束，必须等 session.closed");
        assert!(t2.last_error.is_none());
        // 直接吸收旧变量，避免 unused 警告
        let _ = t.absorb(Parsed::Ignored);

        assert!(matches!(
            d.parse(event(json!({"type": EVENT_CLOSED}))),
            Parsed::Finished
        ));
        assert!(d.closed);
    }

    #[test]
    fn repeated_completed_replaces_and_revision_updates_same_sentence() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let mut t = Transcript::default();
        for m in [
            created(),
            completed("item_A", "今天天气不错。"),
            completed("item_A", "今天天气不错。"),
        ] {
            t.absorb(d.parse(m));
        }
        assert_eq!(t.final_text, "今天天气不错。", "重复定稿不能多打一份字");
        t.absorb(d.parse(completed("item_A", "今天天气不错呀。")));
        assert_eq!(
            t.final_text, "今天天气不错呀。",
            "同一句的修订版要替换旧文本"
        );
    }

    #[test]
    fn late_partial_after_completed_is_dropped_by_transcript() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let mut t = Transcript::default();
        for m in [created(), completed("item_A", "定稿了。")] {
            t.absorb(d.parse(m));
        }
        let late = d.parse(partial("item_A", "迟到的旧临时结果"));
        assert!(
            t.absorb(late).is_none(),
            "定稿之后迟到的同一句临时结果不得再显示"
        );
        assert_eq!(t.display_text(), "定稿了。");
    }

    #[test]
    fn english_sentences_get_space_when_joined() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let mut t = Transcript::default();
        for m in [
            created(),
            partial("a", "Hello"),
            completed("a", "Hello."),
            partial("b", "How are you"),
            completed("b", "How are you?"),
        ] {
            t.absorb(d.parse(m));
        }
        assert_eq!(t.display_text(), "Hello. How are you?");
    }

    /// item_id 是服务端给的不透明字符串，编号按「第一次见到」的先后递增，
    /// 不能按字符串大小排，也不能把 item_10 当成第 10 句。
    #[test]
    fn opaque_item_ids_are_mapped_by_first_seen_order() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let mut t = Transcript::default();
        for m in [
            created(),
            completed("zzz_first", "第一句。"),
            completed("aaa_second", "第二句。"),
            completed("zzz_first", "第一句。"),
            completed("mmm_third", "第三句。"),
        ] {
            t.absorb(d.parse(m));
        }
        assert_eq!(t.final_text, "第一句。第二句。第三句。");
    }

    #[test]
    fn missing_item_id_falls_back_to_unnumbered_text() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let _ = d.parse(created());
        match d.parse(partial("", "临时")) {
            Parsed::Text {
                kind: Kind::Partial,
                text,
                id: None,
                ..
            } => assert_eq!(text, "临时"),
            other => panic!("没有 item_id 时应返回 id=None，实际：{other:?}"),
        }
    }

    #[test]
    fn error_event_reports_code_message_param_and_fails_session() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let msg = event(json!({
            "type": "error",
            "event_id": "evt_server_err",
            "error": {
                "type": "invalid_request_error",
                "code": "invalid_value",
                "message": "delay must be low, medium or high",
                "param": "session.audio.input.transcription.delay",
                "event_id": null
            }
        }));
        match d.parse(msg) {
            Parsed::Error(e) => {
                assert!(e.contains("invalid_value"), "要带错误码：{e}");
                assert!(e.contains("invalid_request_error"), "要带错误类别：{e}");
                assert!(
                    e.contains("delay must be low, medium or high"),
                    "要带官方原因：{e}"
                );
                assert!(
                    e.contains("session.audio.input.transcription.delay"),
                    "有字段定位时要指出是哪个参数：{e}"
                );
            }
            other => panic!("error 事件必须上报错误，实际：{other:?}"),
        }
    }

    #[test]
    fn session_failed_reports_official_message() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let msg = event(json!({
            "type": "session.failed",
            "event_id": "evt_server_9",
            "error": { "type": "server_error", "code": "internal_error", "message": "服务暂不可用", "param": null }
        }));
        match d.parse(msg) {
            Parsed::Error(e) => {
                assert!(e.contains("服务暂不可用"), "{e}");
                assert!(e.contains("internal_error"), "{e}");
            }
            other => panic!("session.failed 必须上报错误，实际：{other:?}"),
        }
    }

    /// 官方示例：会话建立后的 error 是可恢复的，只记录并继续；不能把 done 置位。
    #[test]
    fn recoverable_error_after_ready_does_not_end_session() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let mut t = Transcript::default();
        assert!(matches!(d.parse(created()), Parsed::Ignored));
        let err = event(json!({
            "type": "error",
            "event_id": "evt_server_err",
            "error": {
                "type": "invalid_request_error",
                "code": "invalid_audio",
                "message": "单个音频包无效",
                "param": null
            }
        }));
        let parsed = d.parse(err);
        assert!(
            matches!(parsed, Parsed::Warning(_)),
            "ready 后的 error 应是可恢复警告"
        );
        assert!(t.absorb(parsed).is_none());
        assert!(!t.done, "可恢复警告不能把录制会话停掉");
        assert!(
            t.last_error
                .as_deref()
                .is_some_and(|e| e.contains("invalid_audio")),
            "警告原因要保留下来，收尾时提醒主人"
        );

        // 警告之后继续识别，文字照常收到；只有 session.closed 才结束
        for m in [partial("item_A", "继续"), completed("item_A", "继续说。")] {
            t.absorb(d.parse(m));
        }
        assert_eq!(t.display_text(), "继续说。");
        assert!(!t.done);
        assert!(matches!(
            d.parse(event(json!({"type": EVENT_CLOSED}))),
            Parsed::Finished
        ));
        t.absorb(Parsed::Finished);
        assert!(t.done);
    }

    /// 回归：前后两句同时识别时，后一句的临时/定稿可能先到。
    /// 句子编号按 speech_started 的先后排，累积层按编号保存，先到的后句不能把前句定稿挤掉。
    #[test]
    fn concurrent_items_with_out_of_order_results_keep_every_sentence_in_order() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let mut t = Transcript::default();
        let speech = |item: &str| {
            event(json!({
                "type": EVENT_SPEECH_STARTED,
                "event_id": "evt_s",
                "item_id": item,
                "audio_start_ms": 0
            }))
        };
        for m in [
            created(),
            speech("item_A"),
            speech("item_B"),
            partial("item_A", "前句"),
            partial("item_B", "后句"),
        ] {
            t.absorb(d.parse(m));
        }
        assert_eq!(t.display_text(), "前句后句");

        // 后一句先定稿：只清掉 B 的临时预览，前一句的临时预览还在
        t.absorb(d.parse(completed("item_B", "后句定稿。")));
        assert_eq!(t.display_text(), "前句后句定稿。");

        // 前一句的临时结果还被继续修正时，不能因为 B 已定稿就丢掉 A 的预览
        t.absorb(d.parse(partial("item_A", "前句修正")));
        assert_eq!(t.display_text(), "前句修正后句定稿。");

        // 迟到的 A 定稿到达后，应插在 B 前面；两句都在、顺序正确、不重复
        t.absorb(d.parse(completed("item_A", "前句定稿。")));
        assert_eq!(t.display_text(), "前句定稿。后句定稿。");
        // 重复的 B 定稿晚到，也只能原地替换，不能追加一遍
        t.absorb(d.parse(completed("item_B", "后句定稿。")));
        assert_eq!(t.display_text(), "前句定稿。后句定稿。");
    }

    /// 官方 conversation.item.added 也带 item.id：在没有任何 partial 的极短语音里，
    /// 靠它提前登记顺序；直接到来的定稿仍拿到正确编号。
    #[test]
    fn conversation_item_added_registers_order_before_completed() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let added = |item: &str| {
            event(json!({
                "type": EVENT_ITEM_ADDED,
                "event_id": "evt_a",
                "previous_item_id": null,
                "item": {
                    "id": item,
                    "type": "message",
                    "status": "completed",
                    "role": "user",
                    "content": [{ "type": "input_audio", "transcript": null }]
                }
            }))
        };
        let mut t = Transcript::default();
        for m in [
            created(),
            added("item_A"),
            added("item_B"),
            completed("item_B", "B 先到。"),
            completed("item_A", "A 后到。"),
        ] {
            t.absorb(d.parse(m));
        }
        assert_eq!(t.display_text(), "A 后到。B 先到。");
    }

    #[test]
    fn invalid_json_or_binary_is_reported_not_silently_swallowed() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        assert!(matches!(
            d.parse(Message::text("不是 JSON")),
            Parsed::Error(_)
        ));
        let mut d2 = Doubao::new(&cfg(), &Options::default());
        assert!(matches!(
            d2.parse(Message::binary(vec![1, 2, 3])),
            Parsed::Error(_)
        ));
        // 缺关键字段的事件只记日志忽略，不崩、不提前结束
        let mut d3 = Doubao::new(&cfg(), &Options::default());
        assert!(matches!(
            d3.parse(event(json!({"type": EVENT_PARTIAL, "item_id": "x"}))),
            Parsed::Ignored
        ));
        assert!(!d3.closed);
    }

    #[test]
    fn unknown_events_are_ignored_and_do_not_finish() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        for v in [
            json!({"type": "input_audio_buffer.speech_started", "item_id": "a", "audio_start_ms": 0}),
            json!({"type": "conversation.item.added", "id": "a"}),
            json!({"type": "conversation.item.done", "id": "a"}),
            json!({"type": "input_audio_buffer.committed", "item_id": "a"}),
            json!({"type": "some.future.event"}),
        ] {
            assert!(matches!(d.parse(event(v)), Parsed::Ignored));
        }
    }

    /// 正常收尾必须收到 session.closed；没收到就断连（哪怕关闭码是正常）也不能当作成功。
    #[test]
    fn close_before_session_closed_is_an_error_after_closed_is_finished() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let _ = d.parse(created());
        match d.parse(Message::Close(None)) {
            Parsed::Error(e) => assert!(e.contains("session.closed"), "{e}"),
            other => panic!("未收到 session.closed 就关闭必须报错，实际：{other:?}"),
        }

        let mut d2 = Doubao::new(&cfg(), &Options::default());
        let _ = d2.parse(created());
        assert!(matches!(
            d2.parse(event(json!({"type": EVENT_CLOSED}))),
            Parsed::Finished
        ));
        // 收到 session.closed 后再来的正常关闭帧仍按正常结束处理
        assert!(matches!(d2.parse(Message::Close(None)), Parsed::Finished));

        // 已收到 session.closed 后仍收到异常关闭码：不能吞掉原因
        let mut d2b = Doubao::new(&cfg(), &Options::default());
        let _ = d2b.parse(created());
        assert!(matches!(
            d2b.parse(event(json!({"type": EVENT_CLOSED}))),
            Parsed::Finished
        ));
        let close = Message::Close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
            code: CloseCode::Error,
            reason: "server busy".into(),
        }));
        match d2b.parse(close) {
            Parsed::Error(e) => assert!(e.contains("server busy"), "{e}"),
            other => panic!("收到 session.closed 后异常关闭码仍要报错，实际：{other:?}"),
        }

        // 异常关闭码仍然要带原因报错（即使已收到 session.closed 也不该出现，但别吞掉诊断）
        let mut d3 = Doubao::new(&cfg(), &Options::default());
        let _ = d3.parse(created());
        let close = Message::Close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
            code: CloseCode::Error,
            reason: "server busy".into(),
        }));
        match d3.parse(close) {
            Parsed::Error(e) => assert!(e.contains("server busy"), "{e}"),
            other => panic!("异常关闭码应报错，实际：{other:?}"),
        }
    }
}
