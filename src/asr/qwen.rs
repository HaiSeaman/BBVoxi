//! 千问（阿里云百炼）实时语音识别：run-task → 二进制音频流 → result-generated → finish-task。
//! 地址已核实：wss://dashscope.aliyuncs.com/api-ws/v1/inference（鉴权走 Authorization: Bearer）。

use super::{hotword_list, pcm_bytes, Kind, Parsed};
use crate::config::{qwen_model_is_message, Options, QwenConfig};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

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
        let mut body = json!({
            "header": { "action": "run-task", "task_id": self.task_id, "streaming": "duplex" },
            "payload": {
                "task_group": "audio",
                "task": "asr",
                "function": "recognition",
                "model": self.model,
                "parameters": {
                    "format": "pcm",
                    "sample_rate": 16_000,
                    // 去语气词（跟随「口语顺滑」开关）。官方只在短语音版
                    // （qwen-audio-3.1-asr-flash-message）文档里定义了这个参数，
                    // 流式模型文档里没有 —— 先保留发送（它不会报错，删了反而可能
                    // 丢掉实际存在的效果），界面上已如实标注"未提供"。
                    "disfluency_removal_enabled": self.options.smooth,
                    // 近场听写 VAD。官方默认 far_field_meeting_16k 是「远场会议」场景
                    // （会议室麦克风收全场声音），对麦克风说话的输入法场景用近场更准
                    "vad_model": "near_meeting_16k",
                    // 静音时保持连接，否则长时间不说话会被服务端断开
                    "heartbeat": true
                },
                "input": {}
            }
        });
        // 停顿多久判一句话说完。0 = 不传，用官方默认 800ms（行为与升级前一致）。
        // 官方范围 [200, 6000]，界面上只给安全档位；手改配置写出的越界值在这里夹住
        // （和豆包一样），否则服务端会直接拒绝整个会话。
        if self.options.sentence_silence_ms > 0 {
            body["payload"]["parameters"]["max_sentence_silence"] =
                json!(self.options.sentence_silence_ms.clamp(200, 6000));
        }
        // 保留方言说法：官方注明仅 3.1 系列支持，用户改成老模型名时不硬塞
        if self.options.keep_dialect && self.model.contains("3.1") {
            body["payload"]["parameters"]["keep_dialect"] = json!(true);
        }
        // message（语音消息）模型的流式中间结果默认是关的（官方
        // `intermediate_result_enabled` 默认 false），不显式打开就会一个字一个字
        // 地"憋到最后才出"，实时输入变成松手后一次性出字。
        // 流式模型没有这个参数（天生返回中间结果），不能硬塞。
        if qwen_model_is_message(&self.model) {
            body["payload"]["parameters"]["intermediate_result_enabled"] = json!(true);
        }
        // 敏感词：官方最多 32 个，格式是**序列化后的 JSON 字符串**，
        // 替换成等长星号的规则放在 filter_with_signed.word_list 里。
        let all_sensitive = hotword_list(&self.options.sensitive_words);
        if all_sensitive.len() > 32 {
            // 截断不能悄无声息：主人填了 40 个却只生效 32 个，日志里要留线索
            crate::log::log(format!(
                "千问敏感词最多 32 个，已忽略后面 {} 个",
                all_sensitive.len() - 32
            ));
        }
        let sensitive: Vec<String> = all_sensitive.into_iter().take(32).collect();
        // 官方 message 模型的参数表里没有 `special_word_filter`（只有流式模型才有），
        // 硬发未知参数有被服务端判"参数无效"的风险，所以只在流式模型上带。
        if !sensitive.is_empty() && !qwen_model_is_message(&self.model) {
            body["payload"]["parameters"]["special_word_filter"] = json!(json!({
                "filter_with_signed": { "word_list": sensitive },
                "system_reserved_filter": false
            })
            .to_string());
        }
        // 个人词典（热词）：即时热词词表 + 上下文增强，两条都上，
        // 专有名词（人名/品牌/术语）的命中率才明显。
        // 开关关闭时一个热词参数都不发（官方没有独立开关参数，由本程序决定是否启用）。
        let hotwords = if self.options.hotwords_enabled {
            hotword_list(&self.options.hotwords)
        } else {
            Vec::new()
        };
        if !hotwords.is_empty() {
            // 词 → 权重（官方范围 1~5，4 = 高优先但不过分抢占正常识别）
            let vocab: serde_json::Map<String, serde_json::Value> = hotwords
                .iter()
                .map(|w| (w.clone(), json!(4)))
                .collect();
            body["payload"]["parameters"]["vocabulary"] = json!(vocab);
            body["payload"]["input"]["context"] = json!([{
                "role": "user",
                "content": [{ "type": "input_text", "text": hotwords.join(" ") }]
            }]);
        }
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

    /// 回归（假开关）：`semantic_punctuation_enabled` 在官方文档里是
    /// **Paraformer 的"语义断句"开关**，不是"加不加标点"；3.1 流式模型的标点是
    /// 固定开启、不支持修改的。把它当标点开关发出去，等于给主人一个假开关，
    /// 还可能顺手改了断句方式。所以一个都不能再发。
    #[test]
    fn legacy_punctuation_param_is_not_sent() {
        let cfg = QwenConfig::default();
        for on in [true, false] {
            let body = start_json(&cfg, &options_with(|o| o.auto_punctuation = on));
            assert!(
                body["payload"]["parameters"]["semantic_punctuation_enabled"].is_null(),
                "3.1 流式模型不能收到这个参数（它控制的是断句方式，不是标点）"
            );
        }
    }

    /// 回归（无效参数）：`intermediate_result_enabled` 是短语音版（Message）
    /// 的参数，流式模型天生就返回中间结果 —— 发了也白发，只会误导排障。
    #[test]
    fn intermediate_result_param_is_not_sent() {
        let body = start_json(&QwenConfig::default(), &Options::default());
        assert!(body["payload"]["parameters"]["intermediate_result_enabled"].is_null());
    }

    /// message（语音消息）模型：官方默认不返回流式中间结果（`intermediate_result_enabled`
    /// 默认 false），必须显式打开，否则实时输入要等松手才出字。
    #[test]
    fn message_model_enables_intermediate_results() {
        let cfg = QwenConfig {
            model: "qwen-audio-3.1-asr-flash-message".into(),
            ..QwenConfig::default()
        };
        let body = start_json(&cfg, &Options::default());
        assert_eq!(
            body["payload"]["parameters"]["intermediate_result_enabled"],
            true,
            "message 模型必须打开中间结果，实时输入才会边说话边出字"
        );
    }

    /// message 模型的官方参数表里没有 `special_word_filter`（只有流式模型有），
    /// 不能把敏感词参数硬塞给它，免得服务端回"参数无效"。
    #[test]
    fn message_model_does_not_send_undocumented_sensitive_words() {
        let cfg = QwenConfig {
            model: "qwen-audio-3.1-asr-flash-message".into(),
            ..QwenConfig::default()
        };
        let o = options_with(|o| o.sensitive_words = "密码\n身份证".into());
        let body = start_json(&cfg, &o);
        assert!(
            body["payload"]["parameters"]["special_word_filter"].is_null(),
            "message 模型官方没有敏感词过滤参数，不能硬塞"
        );
        // 流式模型照旧发送
        let streaming = start_json(&QwenConfig::default(), &o);
        assert!(streaming["payload"]["parameters"]["special_word_filter"].is_string());
    }

    /// 停顿断句时长：选了就落到 `max_sentence_silence`；选「官方默认」就不传，
    /// 让服务端用 800ms（行为与升级前一致）。
    #[test]
    fn silence_option_reaches_max_sentence_silence() {
        let cfg = QwenConfig::default();
        let chosen = start_json(&cfg, &options_with(|o| o.sentence_silence_ms = 1000));
        assert_eq!(chosen["payload"]["parameters"]["max_sentence_silence"], 1000);

        let default = start_json(&cfg, &options_with(|o| o.sentence_silence_ms = 0));
        assert!(
            default["payload"]["parameters"]["max_sentence_silence"].is_null(),
            "选官方默认时不能自作主张传一个值"
        );
    }

    /// 保留方言：开启才传 `keep_dialect`；而且只有 3.1 模型才认这个参数，
    /// 用户改成老模型名时不能硬塞。
    #[test]
    fn keep_dialect_only_when_enabled_and_31() {
        let cfg = QwenConfig::default();
        let on = start_json(&cfg, &options_with(|o| o.keep_dialect = true));
        assert_eq!(on["payload"]["parameters"]["keep_dialect"], true);

        let off = start_json(&cfg, &options_with(|o| o.keep_dialect = false));
        assert!(off["payload"]["parameters"]["keep_dialect"].is_null());

        // 老模型（3.0）不认这个参数：即使开关开着也不能传
        let old = QwenConfig {
            model: "qwen-audio-3.0-asr-flash-streaming".into(),
            ..QwenConfig::default()
        };
        let body = start_json(&old, &options_with(|o| o.keep_dialect = true));
        assert!(
            body["payload"]["parameters"]["keep_dialect"].is_null(),
            "老模型不认识 keep_dialect，不能硬塞"
        );
    }

    /// 敏感词：官方要求 `special_word_filter` 是**序列化后的 JSON 字符串**，
    /// 且替换规则放在 `filter_with_signed.word_list` 里（不是纯数组）。
    #[test]
    fn sensitive_words_reach_special_word_filter() {
        let cfg = QwenConfig::default();
        let empty = start_json(&cfg, &Options::default());
        assert!(empty["payload"]["parameters"]["special_word_filter"].is_null());

        let o = options_with(|o| o.sensitive_words = " 密码 , 身份证， ,, ".into());
        let body = start_json(&cfg, &o);
        let raw = body["payload"]["parameters"]["special_word_filter"]
            .as_str()
            .expect("special_word_filter 必须是字符串（官方格式）");
        let parsed: serde_json::Value = serde_json::from_str(raw).expect("字符串里应是合法 JSON");
        assert_eq!(parsed["filter_with_signed"]["word_list"][0], "密码");
        assert_eq!(parsed["filter_with_signed"]["word_list"][1], "身份证");
        assert_eq!(
            parsed["filter_with_signed"]["word_list"].as_array().map(Vec::len),
            Some(2),
            "逗号分隔后应得到两个词，空项必须被去掉"
        );
        assert_eq!(parsed["system_reserved_filter"], false);
    }

    /// 回归（千问 3.1）：「口语顺滑」开关必须落到 disfluency_removal_enabled。
    /// 之前千问的启动帧从不带这个参数，开关对千问是摆设、界面还显示"暂不支持"。
    #[test]
    fn smooth_toggle_reaches_disfluency_removal() {
        let cfg = QwenConfig::default();
        let on = start_json(&cfg, &options_with(|o| o.smooth = true));
        assert_eq!(on["payload"]["parameters"]["disfluency_removal_enabled"], true);
        let off = start_json(&cfg, &options_with(|o| o.smooth = false));
        assert_eq!(
            off["payload"]["parameters"]["disfluency_removal_enabled"],
            false
        );
    }

    /// 千问 3.1 固定参数：近场 VAD。
    /// 官方默认远场（far_field_meeting_16k）是会议室场景，对麦克风说话的
    /// 输入法场景必须显式用近场，否则出字又慢又少。
    #[test]
    fn near_field_vad_is_explicit() {
        let body = start_json(&QwenConfig::default(), &Options::default());
        assert_eq!(body["payload"]["parameters"]["vad_model"], "near_meeting_16k");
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
        assert_eq!(body["payload"]["parameters"]["vocabulary"].as_object().map(|m| m.len()), Some(3));
        assert_eq!(
            body["payload"]["input"]["context"][0]["content"][0]["text"],
            "宝可梦 张三丰 BBVoxi"
        );
        assert_eq!(body["payload"]["input"]["context"][0]["role"], "user");

        // 关闭「热词增强」开关：即使词典里填了词，也不发送任何热词参数
        let off = options_with(|o| {
            o.hotwords = "宝可梦".into();
            o.hotwords_enabled = false;
        });
        let body = start_json(&cfg, &off);
        assert!(body["payload"]["parameters"]["vocabulary"].is_null());
        assert!(body["payload"]["input"]["context"].is_null());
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

    /// 排障用：真实连接千问，验证「口语顺滑」到底流不流式生效。
    ///
    /// 为什么需要它：官方流式文档里**没有** `disfluency_removal_enabled`，
    /// 但代码一直在发。与其猜，不如用同一段真人语音跑两次（开 / 关）比对结果：
    /// - 两次文本一样 → 参数确实是摆设，可以放心删；
    /// - 关掉后语气词变多 → 说明官方没公开但实际生效，界面就不能写"不支持"。
    ///
    /// 必需：`BBVOXI_QWEN_KEY`，`BBVOXI_QWEN_PCM`（16k / 16bit / 单声道裸 PCM）
    /// 跑法：`$env:BBVOXI_QWEN_KEY="sk-…"` 后
    ///       `cargo test live_smooth_probe -- --ignored --nocapture`
    #[ignore]
    #[tokio::test]
    async fn live_smooth_probe_compares_output() {
        let key = std::env::var("BBVOXI_QWEN_KEY").expect("需要 BBVOXI_QWEN_KEY");
        let path =
            std::env::var("BBVOXI_QWEN_PCM").expect("需要 BBVOXI_QWEN_PCM（16k/16bit/mono 裸 PCM）");
        let raw = std::fs::read(&path).expect("读取 PCM 文件失败");
        let samples: Vec<i16> = raw
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();

        let mut outs = Vec::new();
        for smooth in [true, false] {
            let mut cfg = crate::config::Config::default();
            cfg.qwen.api_key = key.clone();
            cfg.options.smooth = smooth;
            let mut client = crate::asr::AsrClient::connect(&cfg).await.expect("连接失败");
            // 100ms 一包（16k × 0.1s = 1600 采样），边发边收
            for chunk in samples.chunks(1600) {
                client.send_audio(chunk).await.expect("发送音频失败");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                while let Ok(Some(msg)) = tokio::time::timeout(
                    std::time::Duration::from_millis(1),
                    client.recv(),
                )
                .await
                {
                    client.handle(msg);
                }
            }
            client.finish().await.expect("发送结束指令失败");
            while !client.state.done {
                match tokio::time::timeout(std::time::Duration::from_secs(8), client.recv()).await {
                    Ok(Some(msg)) => {
                        client.handle(msg);
                    }
                    _ => break,
                }
            }
            let text = client.take_result();
            println!("口语顺滑={smooth} => {text}");
            outs.push(text);
        }
        assert!(
            !outs[0].is_empty() || !outs[1].is_empty(),
            "两次都没有识别结果：检查 Key 与 PCM 文件是否 16k/16bit/单声道"
        );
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
