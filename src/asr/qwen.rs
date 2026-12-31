//! 千问（阿里云百炼）实时语音识别：run-task → 二进制音频流 → result-generated → finish-task。
//! 地址已核实：wss://dashscope.aliyuncs.com/api-ws/v1/inference（鉴权走 Authorization: Bearer）。

use super::{hotword_list, Kind, Parsed};
use crate::config::{
    canonical_qwen_smooth_level, canonical_qwen_vad_model, qwen_model_is_message,
    qwen_model_supports_context, qwen_model_supports_intermediate, qwen_model_supports_smooth,
    qwen_model_supports_smooth_tuning, qwen_model_supports_vad_and_dialect, Options, QwenConfig,
    QWEN_CONTEXT_RECENT_MAX, QWEN_CONTEXT_RECENT_MIN, QWEN_CONTEXT_TEXT_MAX_CHARS,
};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

pub struct Qwen {
    task_id: String,
    model: String,
    options: Options,
    pub ready: bool,
    /// 开启上下文提示词时，run-task 携带的初始上下文（时间顺序：旧 → 新）。
    initial_context: Vec<String>,
    /// 本次识别期间已定稿的句子（sentence_id, 文本），用于通过 continue-task 更新上下文。
    session_finals: Vec<(Option<i64>, String)>,
    /// 上一次已发送（或已放入 run-task）的上下文文本，避免重复发相同的 continue-task。
    sent_context: Vec<String>,
    /// 已生成、尚未成功发出的 continue-task 对应的上下文文本。
    pending_context: Vec<String>,
    /// 待发送给服务端的文本帧（目前只有 continue-task）。
    outgoing: Vec<Message>,
    /// 已经发出 finish-task：之后即使再收到定稿结果，也不能再发 continue-task。
    finish_sent: bool,
    /// 实际收到服务端 `task-finished` 时的单调时钟时间，用于计算连接空闲起点。
    finished_at: Option<std::time::Instant>,
}

impl Qwen {
    /// `recent_newest_first`：已确认输入文本，最新在前（与历史记录列表顺序一致）。
    pub fn new(cfg: &QwenConfig, options: &Options, recent_newest_first: &[String]) -> Self {
        let model = cfg.model.trim().to_string();
        let initial_context =
            if qwen_model_supports_context(&model) && options.qwen_history_context_enabled {
                initial_context(recent_newest_first, options.qwen_history_context_count)
            } else {
                Vec::new()
            };
        let sent_context = initial_context.clone();
        Self {
            task_id: uuid::Uuid::new_v4().to_string(),
            model,
            options: options.clone(),
            ready: false,
            initial_context,
            session_finals: Vec::new(),
            sent_context,
            pending_context: Vec::new(),
            outgoing: Vec::new(),
            finish_sent: false,
            finished_at: None,
        }
    }

    /// 收到 `task-finished` 时记录的单调时钟时间（仅任务正常结束时有值）。
    pub fn task_finished_at(&self) -> Option<std::time::Instant> {
        self.finished_at
    }

    fn context_active(&self) -> bool {
        qwen_model_supports_context(&self.model) && self.options.qwen_history_context_enabled
    }

    /// 当前应发送的上下文文本：初始最近 N 条 + 本次已定稿句子，取最新 N 条（旧 → 新）。
    fn context_texts(&self) -> Vec<String> {
        if !self.context_active() {
            return Vec::new();
        }
        let mut all = self.initial_context.clone();
        all.extend(self.session_finals.iter().map(|(_, t)| t.clone()));
        let n = self
            .options
            .qwen_history_context_count
            .clamp(QWEN_CONTEXT_RECENT_MIN, QWEN_CONTEXT_RECENT_MAX) as usize;
        if all.len() > n {
            all = all[all.len() - n..].to_vec();
        }
        all
    }

    pub fn start_messages(&self) -> Vec<Message> {
        let is_message = qwen_model_is_message(&self.model);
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
                    // 静音时保持连接，否则长时间不说话会被服务端断开
                    "heartbeat": true
                },
                "input": {}
            }
        });
        // 拾音模式：官方 3.1 streaming / message 与 4.0 streaming 支持 vad_model，
        // 3.0 或其他自定义模型不硬塞（可能被判参数无效）。
        if qwen_model_supports_vad_and_dialect(&self.model) {
            body["payload"]["parameters"]["vad_model"] =
                json!(canonical_qwen_vad_model(&self.options.qwen_vad_model));
        }
        // 停顿多久判一句话说完。0 = 不传，用官方默认 800ms（行为与升级前一致）。
        // 官方范围 [200, 6000]，界面上只给安全档位；手改配置写出的越界值在这里夹住
        // （和豆包一样），否则服务端会直接拒绝整个会话。
        if self.options.sentence_silence_ms > 0 {
            body["payload"]["parameters"]["max_sentence_silence"] =
                json!(self.options.sentence_silence_ms.clamp(200, 6000));
        }
        // 保留方言说法：官方 3.1 与 4.0 流式版支持，老模型名不硬塞
        if self.options.keep_dialect && qwen_model_supports_vad_and_dialect(&self.model) {
            body["payload"]["parameters"]["keep_dialect"] = json!(true);
        }
        // 中间结果：官方 message 与 4.0 流式版默认都是 false（不传就不会边说边出字），
        // 直接跟随现有「实时输入」开关；3.1 流式版天生返回中间结果，不传此参数。
        if qwen_model_supports_intermediate(&self.model) {
            body["payload"]["parameters"]["intermediate_result_enabled"] =
                json!(self.options.live_typing);
        }
        // 口语顺滑/润色：官方 message 与 4.0 流式版支持（默认 false，只作用于最终结果）。
        if qwen_model_supports_smooth(&self.model) {
            body["payload"]["parameters"]["disfluency_removal_enabled"] =
                json!(self.options.smooth);
        }
        // 千问 4.0 流式版专属润色调节：仅在「口语顺滑」开启时生效；
        // 官方要求 smooth_level 与非空白 smooth_prompt 互斥（同时传会报参数校验错误），
        // 因此填了自定义指令时只发 smooth_prompt，否则仅在档位 1~4 时发 smooth_level。
        if qwen_model_supports_smooth_tuning(&self.model) && self.options.smooth {
            let prompt = self.options.qwen_smooth_prompt.trim();
            let level = canonical_qwen_smooth_level(self.options.qwen_smooth_level);
            if !prompt.is_empty() {
                if level > 0 {
                    crate::log::log(
                        "千问 4.0 同时设置了润色档位与自定义润色指令，已优先使用 smooth_prompt 避免参数冲突",
                    );
                }
                body["payload"]["parameters"]["smooth_prompt"] = json!(prompt);
            } else if level > 0 {
                body["payload"]["parameters"]["smooth_level"] = json!(level);
            }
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
        if !sensitive.is_empty() && !is_message {
            body["payload"]["parameters"]["special_word_filter"] = json!(json!({
                "filter_with_signed": { "word_list": sensitive },
                "system_reserved_filter": false
            })
            .to_string());
        }
        // 个人词典（热词）：即时热词表走 parameters.vocabulary；与上下文提示词无关。
        let hotwords = if self.options.hotwords_enabled {
            hotword_list(&self.options.hotwords)
        } else {
            Vec::new()
        };
        if !hotwords.is_empty() {
            // 词 → 权重（官方范围 1~5，4 = 高优先但不过分抢占正常识别）
            let vocab: serde_json::Map<String, serde_json::Value> =
                hotwords.iter().map(|w| (w.clone(), json!(4))).collect();
            body["payload"]["parameters"]["vocabulary"] = json!(vocab);
        }
        // 上下文提示词：支持 3.1 / message / 4.0 流式版；开启时携带最近 N 条已确认输入文本，
        // 每条是独立的 user / input_text 消息（旧 → 新）。
        if self.context_active() {
            let texts = self.context_texts();
            if !texts.is_empty() {
                body["payload"]["input"]["context"] = context_messages(&texts);
            }
        }
        vec![Message::text(body.to_string())]
    }

    pub fn audio_messages(&mut self, pcm: &[i16]) -> Vec<Message> {
        super::pcm_message(pcm)
    }

    pub fn finish_messages(&mut self) -> Vec<Message> {
        self.finish_sent = true;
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
        let parsed = parse_json(&text, &mut self.ready);
        if matches!(parsed, Parsed::Finished) {
            self.finished_at.get_or_insert_with(std::time::Instant::now);
        }
        if let Parsed::Text {
            kind: Kind::Final,
            text,
            id,
            ..
        } = &parsed
        {
            self.on_final_sentence(text, *id);
        }
        parsed
    }

    /// 取走待发送的 continue-task（由会话在收到结果后立即发送）。
    pub fn take_outgoing(&mut self) -> Vec<Message> {
        std::mem::take(&mut self.outgoing)
    }

    /// 上一条控制帧已成功发出：把待确认的上下文记为已发送。
    pub fn confirm_outgoing(&mut self) {
        if !self.pending_context.is_empty() {
            self.sent_context = std::mem::take(&mut self.pending_context);
        }
    }

    /// 上一条控制帧发送失败：把同一帧放回队列，下次再试。
    pub fn restore_outgoing(&mut self, messages: Vec<Message>) {
        self.outgoing = messages;
    }

    /// 收到一句定稿（sentence_end=true）后，把它并入「最近 N 条已确认输入文本」；
    /// 只有上下文真的变化、且还没发 finish-task，才生成一条 continue-task。
    fn on_final_sentence(&mut self, raw: &str, id: Option<i64>) {
        if !self.context_active() || self.finish_sent {
            return;
        }
        let Some(text) = cap_context_text(raw) else {
            return;
        };
        match id {
            Some(sid) => {
                if let Some((_, slot)) = self
                    .session_finals
                    .iter_mut()
                    .find(|(existing, _)| *existing == Some(sid))
                {
                    *slot = text;
                } else {
                    self.session_finals.push((Some(sid), text));
                }
            }
            None => self.session_finals.push((None, text)),
        }
        // 本次会话只保留最近 5 条已定稿句子，长录音也不会让内存无限增长。
        let keep = QWEN_CONTEXT_RECENT_MAX as usize;
        if self.session_finals.len() > keep {
            let drop_n = self.session_finals.len() - keep;
            self.session_finals.drain(0..drop_n);
        }
        let texts = self.context_texts();
        if texts.is_empty() || texts == self.sent_context || texts == self.pending_context {
            return;
        }
        self.pending_context = texts.clone();
        let body = json!({
            "header": {
                "action": "continue-task",
                "task_id": self.task_id,
                "streaming": "duplex"
            },
            "payload": { "input": { "context": context_messages(&texts) } }
        });
        self.outgoing.push(Message::text(body.to_string()));
    }
}

/// 单条上下文文本：去掉首尾空白、跳过空文本，最多保留官方上限 400 个字符
/// （按字符数计，超出从末尾截断；中文、英文、数字、空格、标点都各算 1 个）。
fn cap_context_text(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    Some(
        text.chars()
            .take(QWEN_CONTEXT_TEXT_MAX_CHARS)
            .collect::<String>(),
    )
}

/// 初始上下文：最近 N 条已确认输入文本，入参最新在前，返回按对话轮次（旧 → 新）。
fn initial_context(recent_newest_first: &[String], count: u32) -> Vec<String> {
    let n = count.clamp(QWEN_CONTEXT_RECENT_MIN, QWEN_CONTEXT_RECENT_MAX) as usize;
    let mut out: Vec<String> = recent_newest_first
        .iter()
        .filter_map(|t| cap_context_text(t))
        .take(n)
        .collect();
    out.reverse();
    out
}

fn context_messages(texts: &[String]) -> serde_json::Value {
    json!(texts
        .iter()
        .map(|t| json!({
            "role": "user",
            "content": [{ "type": "input_text", "text": t }]
        }))
        .collect::<Vec<_>>())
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

    fn message_cfg() -> QwenConfig {
        QwenConfig {
            model: "qwen-audio-3.1-asr-flash-message".into(),
            ..QwenConfig::default()
        }
    }

    fn start_json_with_history(
        cfg: &QwenConfig,
        options: &Options,
        history_newest_first: &[String],
    ) -> serde_json::Value {
        match &Qwen::new(cfg, options, history_newest_first).start_messages()[0] {
            Message::Text(t) => serde_json::from_str(t).expect("启动帧应为合法 JSON"),
            _ => panic!("应为文本帧"),
        }
    }

    fn start_json(cfg: &QwenConfig, options: &Options) -> serde_json::Value {
        start_json_with_history(cfg, options, &[])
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

        let mut q = Qwen::new(&QwenConfig::default(), &Options::default(), &[]);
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
        let mut normal = Qwen::new(&QwenConfig::default(), &Options::default(), &[]);
        let frame = Message::Close(Some(CloseFrame {
            code: CloseCode::Normal,
            reason: "done".into(),
        }));
        assert!(matches!(normal.parse(frame), Parsed::Finished));
        let mut bare = Qwen::new(&QwenConfig::default(), &Options::default(), &[]);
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

    /// 现有「实时输入」开关映射到 message 模型的 `intermediate_result_enabled`
    /// （开=true，关=false），不新增重复开关；streaming 模型不传该参数。
    #[test]
    fn message_intermediate_follows_live_typing_toggle() {
        let cfg = message_cfg();
        let on = start_json(&cfg, &options_with(|o| o.live_typing = true));
        assert_eq!(
            on["payload"]["parameters"]["intermediate_result_enabled"], true,
            "实时输入开启时 message 模型返回中间结果"
        );
        let off = start_json(&cfg, &options_with(|o| o.live_typing = false));
        assert_eq!(
            off["payload"]["parameters"]["intermediate_result_enabled"], false,
            "实时输入关闭时 message 模型的中间结果也必须关闭"
        );
        // streaming 模型天生流式，不带这个 message 专属参数
        for live in [true, false] {
            let body = start_json(
                &QwenConfig::default(),
                &options_with(|o| o.live_typing = live),
            );
            assert!(body["payload"]["parameters"]["intermediate_result_enabled"].is_null());
        }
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
        assert_eq!(
            chosen["payload"]["parameters"]["max_sentence_silence"],
            1000
        );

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
            parsed["filter_with_signed"]["word_list"]
                .as_array()
                .map(Vec::len),
            Some(2),
            "逗号分隔后应得到两个词，空项必须被去掉"
        );
        assert_eq!(parsed["system_reserved_filter"], false);
    }

    /// 现有「口语顺滑」开关映射到 message 模型的 `disfluency_removal_enabled`，
    /// 默认 false（仅最终结果生效）；streaming 文档没有该参数，不发送。
    #[test]
    fn smooth_toggle_maps_to_disfluency_and_defaults_false() {
        let cfg = message_cfg();
        let default = start_json(&cfg, &Options::default());
        assert_eq!(
            default["payload"]["parameters"]["disfluency_removal_enabled"], false,
            "口语顺滑默认必须是 false"
        );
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
        let streaming = start_json(&QwenConfig::default(), &options_with(|o| o.smooth = true));
        assert!(
            streaming["payload"]["parameters"]["disfluency_removal_enabled"].is_null(),
            "streaming 模型不支持润色参数，不能按 message 的映射硬塞"
        );
    }

    /// 拾音模式映射到 `parameters.vad_model`：默认近场，可切远场；非法手改值回落近场。
    #[test]
    fn vad_model_follows_pickup_mode_with_near_default() {
        for cfg in [QwenConfig::default(), message_cfg()] {
            let near = start_json(&cfg, &Options::default());
            assert_eq!(
                near["payload"]["parameters"]["vad_model"], "near_meeting_16k",
                "默认必须是近场"
            );
            let far = start_json(
                &cfg,
                &options_with(|o| o.qwen_vad_model = "far_field_meeting_16k".into()),
            );
            assert_eq!(
                far["payload"]["parameters"]["vad_model"], "far_field_meeting_16k",
                "选远场要映射到官方远场取值"
            );
            let bogus = start_json(&cfg, &options_with(|o| o.qwen_vad_model = "bogus".into()));
            assert_eq!(
                bogus["payload"]["parameters"]["vad_model"], "near_meeting_16k",
                "手改配置写出非法值时要回落近场"
            );
        }
        // 官方仅 3.1 streaming / message 支持 vad_model；旧 3.0 或自定义模型不能硬塞
        let old = QwenConfig {
            model: "qwen-audio-3.0-asr-flash-streaming".into(),
            ..QwenConfig::default()
        };
        let body = start_json(&old, &Options::default());
        assert!(
            body["payload"]["parameters"]["vad_model"].is_null(),
            "3.0 模型不支持 vad_model，不能因新下拉框就给它发不支持的参数"
        );
    }

    /// 个人词典（热词）只走 parameters.vocabulary；不再把热词拼成上下文提示词。
    #[test]
    fn hotwords_only_go_to_vocabulary_and_not_context() {
        let cfg = message_cfg();
        let empty = start_json(&cfg, &Options::default());
        assert!(empty["payload"]["parameters"]["vocabulary"].is_null());
        assert!(empty["payload"]["input"]["context"].is_null());

        let o = options_with(|o| {
            o.hotwords = "  宝可梦 \n\n张三丰\n  \nBBVoxi\n".into();
            o.qwen_history_context_enabled = true;
            o.qwen_history_context_count = 3;
        });
        let history = vec!["上一句文本".to_string()];
        let body = start_json_with_history(&cfg, &o, &history);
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
        // 上下文只来自历史确认文本，不能混入热词
        let ctx = body["payload"]["input"]["context"].as_array().unwrap();
        assert_eq!(ctx.len(), 1);
        assert_eq!(ctx[0]["content"][0]["text"], "上一句文本");

        let off = options_with(|o| {
            o.hotwords = "宝可梦".into();
            o.hotwords_enabled = false;
        });
        let body = start_json(&cfg, &off);
        assert!(body["payload"]["parameters"]["vocabulary"].is_null());
        assert!(body["payload"]["input"]["context"].is_null());
    }

    fn context_texts_of(body: &serde_json::Value) -> Vec<String> {
        body["payload"]["input"]["context"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|m| m["content"][0]["text"].as_str().unwrap().to_string())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 上下文提示词默认关；官方文档确认 3.1 streaming 与 message 都支持 run-task 的
    /// input.context；3.0/未知老模型不硬塞。开启后取最近 N 条（最新在前入参，发送旧 → 新）。
    #[test]
    fn history_context_defaults_off_and_applies_to_3_1_streaming_and_message() {
        // 历史记录列表：最新在前
        let history = vec![
            "第三条".to_string(),
            "第二条".to_string(),
            "第一条".to_string(),
        ];
        let cfg = message_cfg();
        let default = start_json_with_history(&cfg, &Options::default(), &history);
        assert!(
            default["payload"]["input"]["context"].is_null(),
            "未配置时上下文提示词默认关闭"
        );
        assert_eq!(
            default["payload"]["parameters"]["vad_model"],
            "near_meeting_16k"
        );
        assert_eq!(
            default["payload"]["parameters"]["disfluency_removal_enabled"],
            false
        );
        assert_eq!(
            default["payload"]["parameters"]["intermediate_result_enabled"], true,
            "默认实时输入开启，message 模型的中间结果跟随它打开"
        );

        let enabled = options_with(|o| {
            o.qwen_history_context_enabled = true;
            o.qwen_history_context_count = 3;
        });
        let body = start_json_with_history(&cfg, &enabled, &history);
        assert_eq!(
            context_texts_of(&body),
            vec!["第一条", "第二条", "第三条"],
            "取最近 3 条，按对话轮次旧到新排列"
        );
        let ctx = body["payload"]["input"]["context"].as_array().unwrap();
        assert_eq!(ctx.len(), 3);
        for msg in ctx {
            assert_eq!(msg["role"], "user");
            assert_eq!(msg["content"][0]["type"], "input_text");
        }

        // 3.1 streaming 模型：官方『Qwen-Audio-ASR-Streaming 客户端事件』明确支持 input.context
        let streaming = start_json_with_history(&QwenConfig::default(), &enabled, &history);
        assert_eq!(
            context_texts_of(&streaming),
            vec!["第一条", "第二条", "第三条"],
            "默认 3.1 streaming 模型也应携带上下文"
        );
        // 旧 3.0 streaming 不在官方支持范围：即使配置开着也不发
        let old_streaming = start_json_with_history(
            &QwenConfig {
                model: "qwen-audio-3.0-asr-flash-streaming".into(),
                ..QwenConfig::default()
            },
            &enabled,
            &history,
        );
        assert!(
            old_streaming["payload"]["input"]["context"].is_null(),
            "旧 3.0 streaming 不支持上下文，不能硬发"
        );
    }

    /// 取最近 N 条：N 夹在 1~5；每条不超过 400 个字符（超出从末尾截断）；空文本跳过。
    #[test]
    fn history_context_count_and_text_length_are_capped() {
        let cfg = message_cfg();
        let history = vec![
            "最新".to_string(),
            "  ".to_string(),
            "四条".to_string(),
            "三条".to_string(),
            "二条".to_string(),
            "一条".to_string(),
        ];
        let n3 = start_json_with_history(
            &cfg,
            &options_with(|o| {
                o.qwen_history_context_enabled = true;
                o.qwen_history_context_count = 3;
            }),
            &history,
        );
        assert_eq!(context_texts_of(&n3), vec!["三条", "四条", "最新"]);

        // 超过 5 夹回 5；0 夹回 1
        let high = start_json_with_history(
            &cfg,
            &options_with(|o| {
                o.qwen_history_context_enabled = true;
                o.qwen_history_context_count = 99;
            }),
            &history,
        );
        assert_eq!(
            context_texts_of(&high),
            vec!["一条", "二条", "三条", "四条", "最新"]
        );
        let low = start_json_with_history(
            &cfg,
            &options_with(|o| {
                o.qwen_history_context_enabled = true;
                o.qwen_history_context_count = 0;
            }),
            &history,
        );
        assert_eq!(context_texts_of(&low), vec!["最新"]);

        // 每条最多 400 字符，超出从末尾截断
        let long = vec!["甲".repeat(500), "乙".repeat(401)];
        let body = start_json_with_history(
            &cfg,
            &options_with(|o| {
                o.qwen_history_context_enabled = true;
                o.qwen_history_context_count = 5;
            }),
            &long,
        );
        let texts = context_texts_of(&body);
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[0].chars().count(), 400, "较早那条截到 400 字");
        assert_eq!(texts[1].chars().count(), 400, "最新那条截到 400 字");
        assert!(
            texts[0].chars().all(|c| c == '乙'),
            "较早的是乙（按旧 → 新排列）"
        );
        assert!(texts[1].chars().all(|c| c == '甲'), "最新的是甲");
    }

    fn result_frame(text: &str, id: i64, sentence_end: bool) -> Message {
        let raw = json!({
            "header": { "event": "result-generated" },
            "payload": {
                "output": { "sentence": {
                    "sentence_id": id,
                    "text": text,
                    "sentence_end": sentence_end
                } }
            }
        })
        .to_string();
        Message::text(raw)
    }

    fn text_of(msg: &Message) -> String {
        match msg {
            Message::Text(t) => t.to_string(),
            other => panic!("应为文本帧，实际：{other:?}"),
        }
    }

    /// 识别过程中收到定稿句（sentence_end=true）时，把新句子并入最近 N 条，
    /// 并用 continue-task 更新上下文；中间结果变化不发送、重复定稿不重复发送。
    #[test]
    fn continue_task_updates_context_when_sentence_is_confirmed() {
        let options = options_with(|o| {
            o.qwen_history_context_enabled = true;
            o.qwen_history_context_count = 2;
        });
        // 最新在前：上一条、上上条 → 初始上下文（旧 → 新）：上上条、上一条
        let history = vec!["上一条".to_string(), "上上条".to_string()];
        let mut q = Qwen::new(&message_cfg(), &options, &history);
        let start: serde_json::Value =
            serde_json::from_str(&text_of(&q.start_messages()[0])).unwrap();
        let task_id = start["header"]["task_id"].as_str().unwrap().to_string();
        assert_eq!(context_texts_of(&start), vec!["上上条", "上一条"]);
        assert!(q.take_outgoing().is_empty());

        let _ = q.parse(Message::text(r#"{"header":{"event":"task-started"}}"#));
        // 中间结果多次变化：不是确认文本，不发 continue-task
        let _ = q.parse(result_frame("今天", 1, false));
        let _ = q.parse(result_frame("今天天气", 1, false));
        assert!(
            q.take_outgoing().is_empty(),
            "中间结果变化不能触发 continue-task"
        );

        // 定稿：加入最近 N 条（丢最旧的），生成 continue-task
        let _ = q.parse(result_frame("今天天气不错。", 1, true));
        let out = q.take_outgoing();
        assert_eq!(out.len(), 1);
        let continue_msg: serde_json::Value = serde_json::from_str(&text_of(&out[0])).unwrap();
        assert_eq!(continue_msg["header"]["action"], "continue-task");
        assert_eq!(continue_msg["header"]["task_id"], task_id);
        assert_eq!(continue_msg["header"]["streaming"], "duplex");
        assert_eq!(
            context_texts_of(&continue_msg),
            vec!["上一条", "今天天气不错。"],
            "新定稿并入后取最近 2 条"
        );
        // 模拟这帧发送失败、放回队列重试：重试成功后同一内容不能再生成第二帧；
        // 没确认成功前，重复定稿也不能被当成"已经发过"而丢掉。
        q.restore_outgoing(out);
        let _ = q.parse(result_frame("今天天气不错。", 1, true));
        let retry = q.take_outgoing();
        assert_eq!(retry.len(), 1, "发送失败后重复定稿必须仍能取回待重试的帧");
        q.restore_outgoing(retry);
        let retry = q.take_outgoing();
        assert_eq!(retry.len(), 1);
        q.confirm_outgoing();
        assert!(
            q.take_outgoing().is_empty(),
            "发送成功后没有新内容就不应再生成帧"
        );
        let _ = q.parse(result_frame("今天天气不错。", 1, true));
        assert!(q.take_outgoing().is_empty(), "已确认发送后重复定稿不再发");
        for msg in continue_msg["payload"]["input"]["context"]
            .as_array()
            .unwrap()
        {
            assert_eq!(msg["role"], "user");
            assert_eq!(msg["content"][0]["type"], "input_text");
        }

        // 重复定稿同一句：文本没变，不重复发
        let _ = q.parse(result_frame("今天天气不错。", 1, true));
        assert!(
            q.take_outgoing().is_empty(),
            "重复定稿不能重复发 continue-task"
        );
        // 同一句被修订：替换该句并更新上下文
        let _ = q.parse(result_frame("今天天气很好。", 1, true));
        let out = q.take_outgoing();
        assert_eq!(out.len(), 1);
        let revised: serde_json::Value = serde_json::from_str(&text_of(&out[0])).unwrap();
        assert_eq!(
            context_texts_of(&revised),
            vec!["上一条", "今天天气很好。"],
            "同句修订要替换上下文里的旧版本，不能重复成两条"
        );

        // 已发 finish-task 后不再发 continue-task（协议要求只在任务运行期间）
        let _ = q.finish_messages();
        let _ = q.parse(result_frame("最后一句。", 2, true));
        assert!(
            q.take_outgoing().is_empty(),
            "finish-task 之后不能再发 continue-task"
        );
    }

    /// 官方客户端事件文档：qwen-audio-3.1-asr-flash-streaming 收到 task-started 后
    /// 也能用 continue-task 更新上下文。默认 streaming 模型必须和 message 一样生效。
    #[test]
    fn streaming_31_sends_context_in_run_task_and_continue_task() {
        let options = options_with(|o| {
            o.qwen_history_context_enabled = true;
            o.qwen_history_context_count = 2;
        });
        let history = vec!["上一条".to_string(), "上上条".to_string()];
        let mut q = Qwen::new(&QwenConfig::default(), &options, &history);
        let start: serde_json::Value =
            serde_json::from_str(&text_of(&q.start_messages()[0])).unwrap();
        assert_eq!(
            start["payload"]["model"],
            "qwen-audio-3.1-asr-flash-streaming"
        );
        assert_eq!(context_texts_of(&start), vec!["上上条", "上一条"]);
        // streaming 专属参数照旧生效
        assert_eq!(
            start["payload"]["parameters"]["vad_model"],
            "near_meeting_16k"
        );
        assert!(
            start["payload"]["parameters"]["intermediate_result_enabled"].is_null(),
            "message 专属参数不能硬塞给 streaming"
        );

        let _ = q.parse(Message::text(r#"{"header":{"event":"task-started"}}"#));
        let _ = q.parse(result_frame("今天天气不错。", 1, true));
        let out = q.take_outgoing();
        assert_eq!(out.len(), 1, "3.1 streaming 定稿后也应发 continue-task");
        let continue_msg: serde_json::Value = serde_json::from_str(&text_of(&out[0])).unwrap();
        assert_eq!(continue_msg["header"]["action"], "continue-task");
        assert_eq!(
            continue_msg["header"]["task_id"],
            start["header"]["task_id"]
        );
        assert_eq!(
            context_texts_of(&continue_msg),
            vec!["上一条", "今天天气不错。"]
        );
    }

    fn qwen4_cfg() -> QwenConfig {
        QwenConfig {
            model: "qwen-audio-4-asr-streaming".into(),
            ..QwenConfig::default()
        }
    }

    /// 千问 4.0 流式模型：支持中间结果（默认 false 必须显式发）、口语顺滑、拾音模式、
    /// 保留方言、敏感词、热词、上下文（含 continue-task）及互斥的 smooth_level / smooth_prompt。
    #[test]
    fn qwen_4_streaming_sends_all_supported_params_and_enforces_mutual_exclusion() {
        let cfg = qwen4_cfg();
        let history = vec!["上一句".to_string(), "上上句".to_string()];

        // 1) 默认关顺滑 + 开实时输入 + 远场 + 方言 + 敏感词 + 热词 + 上下文 + 填了润色配置
        let o = options_with(|o| {
            o.live_typing = true;
            o.smooth = false;
            o.qwen_vad_model = "far_field_meeting_16k".into();
            o.keep_dialect = true;
            o.sensitive_words = "密码,身份证".into();
            o.hotwords = "BBVoxi".into();
            o.qwen_history_context_enabled = true;
            o.qwen_history_context_count = 2;
            o.qwen_smooth_level = 3;
            o.qwen_smooth_prompt = "去掉重复，保留原数字".into();
        });
        let body = start_json_with_history(&cfg, &o, &history);
        let params = &body["payload"]["parameters"];
        assert_eq!(params["vad_model"], "far_field_meeting_16k");
        assert_eq!(params["keep_dialect"], true);
        assert_eq!(params["intermediate_result_enabled"], true);
        assert_eq!(params["disfluency_removal_enabled"], false);
        assert!(params["special_word_filter"].is_string());
        assert_eq!(params["vocabulary"]["BBVoxi"], 4);
        assert_eq!(context_texts_of(&body), vec!["上上句", "上一句"]);
        assert!(
            params["smooth_level"].is_null() && params["smooth_prompt"].is_null(),
            "口语顺滑关闭时不能发 smooth_level 或 smooth_prompt"
        );

        // 2) 关闭实时输入时，必须显式传 intermediate_result_enabled = false
        let live_off = start_json(&cfg, &options_with(|o| o.live_typing = false));
        assert_eq!(
            live_off["payload"]["parameters"]["intermediate_result_enabled"],
            false
        );

        // 3) 口语顺滑开启 + 同时设置了 level 与 prompt：只发 trimmed smooth_prompt，绝不同时发
        let both = start_json(
            &cfg,
            &options_with(|o| {
                o.smooth = true;
                o.qwen_smooth_level = 2;
                o.qwen_smooth_prompt = "  保留原数字  ".into();
            }),
        );
        assert_eq!(
            both["payload"]["parameters"]["disfluency_removal_enabled"],
            true
        );
        assert_eq!(both["payload"]["parameters"]["smooth_prompt"], "保留原数字");
        assert!(
            both["payload"]["parameters"]["smooth_level"].is_null(),
            "smooth_prompt 非空时绝不能同时发 smooth_level"
        );

        // 4) 口语顺滑开启 + prompt 仅空白 + 合法档位 1~4：只发 smooth_level
        let level_only = start_json(
            &cfg,
            &options_with(|o| {
                o.smooth = true;
                o.qwen_smooth_level = 4;
                o.qwen_smooth_prompt = "   ".into();
            }),
        );
        assert_eq!(level_only["payload"]["parameters"]["smooth_level"], 4);
        assert!(level_only["payload"]["parameters"]["smooth_prompt"].is_null());

        // 5) 口语顺滑开启 + 档位 0 或越界 99 + 空 prompt：两者都不传（走官方默认）
        for bad_level in [0, 99] {
            let default_smooth = start_json(
                &cfg,
                &options_with(|o| {
                    o.smooth = true;
                    o.qwen_smooth_level = bad_level;
                    o.qwen_smooth_prompt = String::new();
                }),
            );
            assert_eq!(
                default_smooth["payload"]["parameters"]["disfluency_removal_enabled"],
                true
            );
            assert!(default_smooth["payload"]["parameters"]["smooth_level"].is_null());
            assert!(default_smooth["payload"]["parameters"]["smooth_prompt"].is_null());
        }

        // 6) 旧模型（3.1 流式 / 3.1 message / 3.0 流式）及非流式 4.0 HTTP 名均不发送 smooth_level / smooth_prompt
        for other_model in [
            "qwen-audio-3.1-asr-flash-streaming",
            "qwen-audio-3.1-asr-flash-message",
            "qwen-audio-3.0-asr-flash-streaming",
            "qwen-audio-4-asr",
        ] {
            let other = start_json(
                &QwenConfig {
                    model: other_model.into(),
                    ..QwenConfig::default()
                },
                &options_with(|o| {
                    o.smooth = true;
                    o.qwen_smooth_level = 2;
                    o.qwen_smooth_prompt = "只去口头禅".into();
                }),
            );
            assert!(
                other["payload"]["parameters"]["smooth_level"].is_null()
                    && other["payload"]["parameters"]["smooth_prompt"].is_null(),
                "{other_model} 不支持 smooth_level / smooth_prompt，不能硬发"
            );
        }

        // 7) 4.0 定稿后同样通过 continue-task 更新上下文
        let mut q = Qwen::new(&cfg, &o, &history);
        let _ = q.parse(Message::text(r#"{"header":{"event":"task-started"}}"#));
        let _ = q.parse(result_frame("你好世界。", 1, true));
        let out = q.take_outgoing();
        assert_eq!(out.len(), 1, "4.0 流式版定稿后应发 continue-task");
        let cont: serde_json::Value = serde_json::from_str(&text_of(&out[0])).unwrap();
        assert_eq!(cont["header"]["action"], "continue-task");
        assert_eq!(context_texts_of(&cont), vec!["上一句", "你好世界。"]);
    }

    /// 中间结果按 sentence_id 整句替换显示，不逐条追加；定稿替换该句。
    #[test]
    fn partials_replace_by_sentence_id_and_final_replaces_sentence() {
        use crate::asr::Transcript;

        let mut q = Qwen::new(&message_cfg(), &options_with(|o| o.live_typing = true), &[]);
        let mut t = Transcript::default();
        let _ = q.parse(Message::text(r#"{"header":{"event":"task-started"}}"#));
        t.absorb(q.parse(result_frame("今天", 1, false)));
        assert_eq!(t.display_text(), "今天");
        t.absorb(q.parse(result_frame("今天天气", 1, false)));
        assert_eq!(t.display_text(), "今天天气", "同一句新中间结果要整句替换");
        t.absorb(q.parse(result_frame("今天天气不错。", 1, true)));
        assert_eq!(t.display_text(), "今天天气不错。", "定稿替换该句中间结果");
        // 同一句定稿再次修订：仍然只留最新版本
        t.absorb(q.parse(result_frame("今天天气很好。", 1, true)));
        assert_eq!(t.display_text(), "今天天气很好。");
        // 下一句的中间结果只显示在定稿之后，不覆盖或追加前一句
        t.absorb(q.parse(result_frame("明天", 2, false)));
        assert_eq!(t.display_text(), "今天天气很好。明天");
        t.absorb(q.parse(result_frame("明天见。", 2, true)));
        assert_eq!(t.display_text(), "今天天气很好。明天见。");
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

    /// 排障用：真实连接千问 message 模型，用同一段真人语音对比「口语顺滑」
    /// （disfluency_removal_enabled）开 / 关的最终结果。
    ///
    /// 必需：`BBVOXI_QWEN_KEY`，`BBVOXI_QWEN_PCM`（16k / 16bit / 单声道裸 PCM）
    /// 跑法：`$env:BBVOXI_QWEN_KEY="sk-…"` 后
    ///       `cargo test live_smooth_probe -- --ignored --nocapture`
    #[ignore]
    #[tokio::test]
    async fn live_smooth_probe_compares_output() {
        let key = std::env::var("BBVOXI_QWEN_KEY").expect("需要 BBVOXI_QWEN_KEY");
        let path = std::env::var("BBVOXI_QWEN_PCM")
            .expect("需要 BBVOXI_QWEN_PCM（16k/16bit/mono 裸 PCM）");
        let raw = std::fs::read(&path).expect("读取 PCM 文件失败");
        let samples: Vec<i16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes(*c))
            .collect();

        let mut outs = Vec::new();
        for smooth in [true, false] {
            let mut cfg = crate::config::Config::default();
            cfg.qwen.api_key = key.clone();
            cfg.qwen.model = "qwen-audio-3.1-asr-flash-message".into();
            cfg.options.smooth = smooth;
            let mut client = crate::asr::AsrClient::connect(&cfg, &[])
                .await
                .expect("连接失败");
            // 100ms 一包（16k × 0.1s = 1600 采样），边发边收
            for chunk in samples.chunks(1600) {
                client.send_audio(chunk).await.expect("发送音频失败");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                while let Ok(Some(msg)) =
                    tokio::time::timeout(std::time::Duration::from_millis(1), client.recv()).await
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

    /// `task-finished` 真正到达并解析为 Finished 时才记录单调时钟结束时间；
    /// 仅收到 Close 帧的异常/普通关闭不能冒充 `task-finished` 计时。
    #[test]
    fn task_finished_records_monotonic_finish_time_but_close_does_not() {
        let mut q = Qwen::new(&QwenConfig::default(), &Options::default(), &[]);
        assert!(q.task_finished_at().is_none());
        let before = std::time::Instant::now();
        assert!(matches!(
            q.parse(Message::text(r#"{"header":{"event":"task-started"}}"#)),
            Parsed::Ignored
        ));
        assert!(q.task_finished_at().is_none(), "task-started 不能开始计时");
        assert!(matches!(
            q.parse(Message::text(r#"{"header":{"event":"task-finished"}}"#)),
            Parsed::Finished
        ));
        let finished_at = q.task_finished_at().expect("task-finished 必须记录时间");
        assert!(finished_at >= before);
        assert!(finished_at <= std::time::Instant::now());

        let mut closed = Qwen::new(&QwenConfig::default(), &Options::default(), &[]);
        assert!(matches!(
            closed.parse(Message::Close(None)),
            Parsed::Finished
        ));
        assert!(
            closed.task_finished_at().is_none(),
            "只收到 Close 未收到 task-finished 时不能记录结束时间"
        );
    }
}
