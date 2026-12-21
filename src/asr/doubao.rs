//! 豆包（火山引擎）大模型流式语音识别。
//! 地址已核实：双向流式 wss://openspeech.bytedance.com/api/v3/sauc/bigmodel_async
//!             高精度   wss://openspeech.bytedance.com/api/v3/sauc/bigmodel_nostream
//! 二进制协议：4 字节头 + 4 字节 payload 长度(大端) + payload；JSON 体 gzip 压缩。
//! 2.0 资源（volc.seedasr.sauc.duration）的 StreamMode 只能是 1 或 2。

use super::{hotword_list, pcm_bytes, Kind, Parsed};
use crate::config::{DoubaoConfig, Options};
use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::json;
use std::io::{Read, Write};
use tokio_tungstenite::tungstenite::Message;

const MSG_FULL_CLIENT_REQUEST: u8 = 0b0001;
const MSG_AUDIO_ONLY: u8 = 0b0010;
const MSG_ERROR_RESPONSE: u8 = 0b1111;
/// flags：帧头后带 4 字节序号
const FLAG_WITH_SEQUENCE: u8 = 0b0001;
/// flags：最后一包
const FLAG_LAST_PACKET: u8 = 0b0010;
/// flags：帧头后带 4 字节事件号
const FLAG_WITH_EVENT: u8 = 0b0100;
const SERIALIZATION_JSON: u8 = 0b0001;
const COMPRESSION_GZIP: u8 = 0b0001;

/// 上报定稿时使用的固定片段编号（**不是**服务端编号，豆包协议里没有句子编号）。
///
/// 为什么需要它：二遍识别（`definite=true`）会**改写**前面的结果，而改写后的版本
/// 必须"替换"旧内容而不是"追加"（否则主人屏幕上就是同一句出现两遍）。
/// `Transcript` 的替换语义是按编号触发的 —— 给豆包整段定稿快照固定用同一个编号，
/// 就能让上层把它当成"同一个片段"，后到的快照整段覆盖前一个（见本文件 `parse`）。
const DOUBAO_FINAL_ID: i64 = 0;

/// 解压一帧的字节上限（见 `decode_frame` 里的说明）。
/// 正常帧是几百字节到几十 KB，8MB 留足了余量；超过就按"这帧解不出来"处理。
const MAX_DECOMPRESSED_FRAME: usize = 8 * 1024 * 1024;

/// 连续解帧失败多少次就上报错误（坏帧不能无限被静默吞掉）。
const DECODE_FAILURE_LIMIT: u32 = 5;

pub struct Doubao {
    stream_mode: u8,
    options: Options,
    /// 留一帧缓冲，最后一帧要打「结束包」标记
    buffered: Option<Vec<u8>>,
    /// 已经上报过的「完整定稿文本」快照。
    ///
    /// 以前这里放的是 **服务端 utterances 数组下标**（只增不减的游标），但二遍
    /// 识别会改写/重排/缩短那个数组，游标必然错位：数组一缩，`while consumed <
    /// list.len()` 就再也不成立，后面的定稿全丢；改写版落到新下标又会被当成新句
    /// 追加，变成"多打一份字"。改用「上次报出去的完整快照」做比较基准，彻底不依赖
    /// 下标。
    reported: String,
    /// 上次已上报过的「未定稿尾巴」文本快照。
    /// 二遍识别可能把尾巴改写或整段撤回；只比较非空尾巴会让撤回后的旧尾巴
    /// 永远留在累积层里，所以空尾巴也必须与上次不同就上报，让上层清掉。
    reported_partial: String,
    /// 连续解帧失败次数（成功一次即清零）
    decode_failures: u32,
    finished: bool,
}

/// 豆包官方 language 参数取值（BCP-47 格式）。
///
/// 官方限制：language **只在整句（bigmodel_nostream）端点上生效**，
/// 所以选了语言就必须同时切整句端点 + StreamMode=1（见 `Doubao::new`
/// 与 `request_spec` 里同一个判定条件）。
pub fn language_code(lang: &str) -> Option<&'static str> {
    match lang {
        "auto" => None,
        "zh" => Some("zh-CN"),
        "en" => Some("en-US"),
        "yue" => Some("yue-CN"),
        "ja" => Some("ja-JP"),
        "ko" => Some("ko-KR"),
        "fr" => Some("fr-FR"),
        "de" => Some("de-DE"),
        "ru" => Some("ru-RU"),
        "es" => Some("es-MX"),
        _ => None,
    }
}

impl Doubao {
    pub fn new(cfg: &DoubaoConfig, options: &Options) -> Self {
        Self {
            // 2.0 资源只接受 1（整句）或 2（双向流式 + 二次识别）；高精度模式用
            // nostream 端点配 1。选了识别语言（非 auto）也强制 1：官方的 language
            // 参数只在整句端点上生效（见 `language_code` 的说明）。
            stream_mode: if cfg.high_accuracy || options.language != "auto" {
                1
            } else {
                2
            },
            options: options.clone(),
            buffered: None,
            reported: String::new(),
            reported_partial: String::new(),
            decode_failures: 0,
            finished: false,
        }
    }

    /// 启动指令（返回 Result：压缩失败要往上抛，见 `gzip`）
    pub fn start_messages(&self) -> Result<Vec<Message>> {
        // 静音判停阈值：0 = 用官方默认 800ms（与升级前一致）；否则用用户选的档位。
        // 官方范围 [300, 5000]，界面上只给安全档位，这里再 clamp 一次防手改配置。
        let end_window = if self.options.sentence_silence_ms > 0 {
            self.options.sentence_silence_ms.clamp(300, 5000)
        } else {
            800
        };
        let mut body = json!({
            "audio": { "format": "pcm", "codec": "raw", "rate": 16_000, "bits": 16, "channel": 1 },
            "request": {
                "model_name": "bigmodel",
                "StreamMode": self.stream_mode,
                "enable_itn": self.options.itn,
                "enable_punc": self.options.auto_punctuation,
                "enable_ddc": self.options.smooth,
                "enable_nonstream": self.stream_mode == 2,
                "show_utterances": true,
                "result_type": "full",
                "end_window_size": end_window
            }
        });
        // 繁体输出（官方 output_zh_variant）。简体是「不传该参数」，
        // 所以这里只在选了繁体时才写进去，默认行为与升级前完全一致。
        if let Some(v) = self.options.zh_variant.api_value() {
            body["request"]["output_zh_variant"] = json!(v);
        }
        // 首字加速：官方的加速分数默认 0（= 不加速），所以必须跟开关一起发，
        // 只发开关等于没开。
        if self.options.first_word_accel {
            body["request"]["enable_accelerate_text"] = json!(true);
            body["request"]["accelerate_score"] = json!(10);
        }
        // 敏感词：官方要求值是**序列化后的 JSON 字符串**，列表是纯字符串数组
        // （和千问的 `word_list` 对象格式不同，别抄错）。
        let sensitive = hotword_list(&self.options.sensitive_words);
        if !sensitive.is_empty() {
            let rule = json!({
                "system_reserved_filter": false,
                "filter_with_signed": sensitive
            });
            body["request"]["sensitive_words_filter"] = json!(rule.to_string());
        }
        // 识别语言（官方参数表在 audio.language，仅整句端点生效——
        // stream_mode/端点选择已在上面联动）
        if let Some(code) = language_code(&self.options.language) {
            body["audio"]["language"] = json!(code);
        }
        // 个人词典（热词）。官方层级是 request.corpus.context，值是**序列化后的
        // JSON 字符串**，不是嵌套对象（{"hotwords":[{"word":"..."}]} 要整体当字符串传）。
        // 开关关闭时不传 corpus（官方没有独立开关参数，由本程序决定是否启用）。
        let hotwords = if self.options.hotwords_enabled {
            hotword_list(&self.options.hotwords)
        } else {
            Vec::new()
        };
        if !hotwords.is_empty() {
            let ctx = json!({ "hotwords": hotwords.iter().map(|w| json!({ "word": w })).collect::<Vec<_>>() });
            body["request"]["corpus"] = json!({ "context": ctx.to_string() });
        }
        let payload = gzip(body.to_string().as_bytes())?;
        Ok(vec![frame(
            MSG_FULL_CLIENT_REQUEST,
            0,
            SERIALIZATION_JSON,
            COMPRESSION_GZIP,
            &payload,
        )])
    }

    pub fn audio_messages(&mut self, pcm: &[i16]) -> Vec<Message> {
        let bytes = pcm_bytes(pcm);
        let mut out = Vec::new();
        if let Some(prev) = self.buffered.replace(bytes) {
            out.push(audio_frame(&prev, false));
        }
        out
    }

    pub fn finish_messages(&mut self) -> Vec<Message> {
        let last = self.buffered.take().unwrap_or_default();
        vec![audio_frame(&last, true)]
    }

    pub fn parse(&mut self, msg: Message) -> Parsed {
        let bytes = match msg {
            Message::Binary(b) => b.to_vec(),
            Message::Close(frame) => {
                self.finished = true;
                // 正常收尾是 Close(Normal, "finish last sequence")；
                // 异常关闭（过载、鉴权掉线）不能糊成"没有识别到内容"，
                // 要把码和原因说清楚 —— 判定逻辑三家共用，见 `super::parse_close`
                return super::parse_close("豆包", frame);
            }
            _ => return Parsed::Ignored,
        };
        let Some(frame) = decode(&bytes) else {
            // 坏帧不能整帧静默吞掉（以前直接变成 Ignored，排障时完全无从下手）。
            // 记一条日志，且只打印**前 16 个字节**的 hex，不打印整帧（帧可能很大）。
            self.decode_failures += 1;
            let head: String = bytes
                .iter()
                .take(16)
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join("");
            crate::log::log(format!(
                "豆包响应无法解帧（连续第 {} 次）：帧长 {} 字节，前 16 字节 {head}",
                self.decode_failures,
                bytes.len()
            ));
            // 连续多次都解不出来，说明协议对不上（而不是偶发坏帧）：上报错误结束会话
            if self.decode_failures >= DECODE_FAILURE_LIMIT {
                self.finished = true;
                return Parsed::Error(format!(
                    "豆包连续 {} 帧无法解析（协议疑似不匹配），最近一帧前 16 字节：{head}",
                    self.decode_failures
                ));
            }
            return Parsed::Ignored;
        };
        // 解帧成功：连续失败计数清零
        self.decode_failures = 0;
        // v3 的响应正文里根本没有 code 字段（顶层就是 audio_info / result），
        // 错误码只在「错误帧」的帧头里。之前用 unwrap_or(-1) 兜底，
        // 于是每一条正常的响应都被当成 code=-1 的错误 —— 一开录就报错。
        // 仍保留「正文里有显式 code」这条分支：资源 ID 可在设置里改，
        // 换成 1.0 资源（volc.bigasr.sauc.*）时响应结构未必一致。
        let json_code = frame.payload["code"].as_i64().unwrap_or(0);
        if frame.msg_type == MSG_ERROR_RESPONSE || frame.code != 0 || json_code != 0 {
            self.finished = true;
            let code = if frame.code != 0 {
                frame.code
            } else {
                json_code as i32
            };
            return Parsed::Error(describe(code, &frame.payload));
        }

        let result = &frame.payload["result"];
        // 每次都把**当前全部定稿片段**拼成一个「完整快照」，不再维护"已消费下标"当游标。
        //
        // 为什么这么改：二遍识别（definite=true）会改写、甚至重排/缩短 utterances
        // 数组。用下标游标时——数组一缩，`while consumed < list.len()` 就永不成立，
        // 后面所有定稿直接丢失（主人后半段话没了）；改写版落到"新下标"又会被当成
        // 新句无条件追加（主人看到"多打一份字"）。改成快照 + 内容比较后，重复帧被
        // 挡掉、改写帧整段替换（替换靠下面固定的 `DOUBAO_FINAL_ID`，见字段注释）。
        let mut definite = String::new();
        let mut partial = String::new();
        // `.filter(|l| !l.is_empty())` 是必须的：`as_array()` 对**空数组**也返回
        // `Some`，于是 `utterances: []` 时整段逻辑什么都不做、又轮不到下面
        // "退回整段文本"那条分支 —— 一帧里明明带着 `result.text`，却被当成空帧
        // 默默丢掉（连日志都没有）。
        if let Some(list) = result["utterances"].as_array().filter(|l| !l.is_empty()) {
            for u in list {
                let text = u["text"].as_str().unwrap_or("").trim();
                if text.is_empty() {
                    continue;
                }
                if u["definite"].as_bool().unwrap_or(false) {
                    definite.push_str(text);
                } else {
                    // 还没定稿的尾部：不止一条非定稿片段时要全部接上。
                    // 只取最后一条会把前面的非定稿片段既不算定稿、也不算中间结果，
                    // 凭空从预览和最终文本里消失。
                    partial.push_str(text);
                }
            }
        } else if let Some(text) = result["text"].as_str() {
            // 没有 utterances 时 result.text 是整段文本快照：按定稿快照处理，
            // 才能覆盖（或撤回成空）旧定稿，而不是当成尾巴拼到旧定稿后面。
            definite = text.trim().to_string();
        }

        // 结束标记在帧头的 flags 里（服务端实测最后一包 flags=0b0011），JSON 里没有该字段
        if frame.flags & FLAG_LAST_PACKET != 0 {
            self.finished = true;
        }
        // 定稿快照和上次一样（重复帧）就不再上报：不重复是"多打一份字"的另一半保证
        // 空快照也算变化：二遍识别可能把之前定稿的内容整段撤回，
        // 只比"非空才更新"会让旧文字永远留着、或者和整段文本拼出重复。
        let final_snapshot_changed = definite != self.reported;
        // `finished` 必须跟着文本一起上报：最后一包可能同时带着新定稿的句子，
        // 只回文本的话会话就等不到结束（主人松手后白等 8 秒超时）。
        if final_snapshot_changed {
            self.reported = definite.clone();
            self.reported_partial = partial.clone();
            // 定稿快照和未定稿尾巴可能在同一包里一起变化（尤其二遍识别改写定稿时，
            // 这一包还带着下一句的临时结果）。两条都交给累积层：定稿走同号替换，
            // 尾巴留在 partial_text 里，后续帧仍可修正它；最后一包同理。
            if partial.is_empty() {
                Parsed::Text {
                    kind: Kind::Final,
                    text: definite,
                    finished: self.finished,
                    id: Some(DOUBAO_FINAL_ID),
                }
            } else {
                Parsed::TextAndPartial {
                    kind: Kind::Final,
                    text: definite,
                    partial,
                    finished: self.finished,
                    id: Some(DOUBAO_FINAL_ID),
                }
            }
        } else if partial != self.reported_partial {
            // 包括「尾巴被撤回成空」：必须上报空 Partial，让 Transcript 清掉旧尾巴。
            self.reported_partial = partial.clone();
            Parsed::Text {
                kind: Kind::Partial,
                text: partial,
                finished: self.finished,
                id: None,
            }
        } else if self.finished {
            Parsed::Finished
        } else {
            Parsed::Ignored
        }
    }
}

/// 组装一个协议帧
fn frame(msg_type: u8, flags: u8, serialization: u8, compression: u8, payload: &[u8]) -> Message {
    let header = [
        0b0001_0001, // 协议版本 1 + 头长度 1（4 字节）
        (msg_type << 4) | flags,
        (serialization << 4) | compression,
        0x00,
    ];
    let mut buf = Vec::with_capacity(8 + payload.len());
    buf.extend_from_slice(&header);
    buf.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    buf.extend_from_slice(payload);
    Message::binary(buf)
}

fn audio_frame(pcm: &[u8], last: bool) -> Message {
    let flags = if last { FLAG_LAST_PACKET } else { 0 };
    frame(MSG_AUDIO_ONLY, flags, 0, 0, pcm)
}

/// 解出来的一帧服务端响应
struct Frame {
    msg_type: u8,
    flags: u8,
    /// 错误码，只有错误帧（0b1111）才在帧头里带；正常帧为 0
    code: i32,
    /// 正文（JSON；无序列化时为纯文本字符串）
    payload: serde_json::Value,
}

/// 按官方 v3 协议拆帧：header(4B) + [序号 4B] + [事件 4B] + [错误码 4B] + 长度 4B + 正文。
/// 返回 None 表示帧不完整或无法解析。
fn decode(bytes: &[u8]) -> Option<Frame> {
    if bytes.len() < 4 {
        return None;
    }
    let header_size = (bytes[0] & 0x0f) as usize * 4;
    let msg_type = bytes[1] >> 4;
    let flags = bytes[1] & 0x0f;
    let serialization = bytes[2] >> 4;
    let compression = bytes[2] & 0x0f;
    let mut offset = header_size;
    if flags & FLAG_WITH_SEQUENCE != 0 {
        offset += 4;
    }
    if flags & FLAG_WITH_EVENT != 0 {
        offset += 4;
    }
    // 错误帧的帧头里先放错误码，再放长度
    let mut code = 0i32;
    if msg_type == MSG_ERROR_RESPONSE {
        code = i32::from_be_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?);
        offset += 4;
    }
    let size = u32::from_be_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize;
    offset += 4;
    let payload = bytes.get(offset..offset + size)?;
    let data = if compression == COMPRESSION_GZIP {
        // 解压要设上限：对端（或中间环节）出问题时不至于让我们按"声明的长度"一路
        // 解到一个天文数字，把常驻进程的内存吃光。正常一帧几百字节到几十 KB，
        // 8MB 已经高得离谱 —— 超过就按"这帧解不出来"处理（跟校验失败同一条路）。
        let mut out = Vec::new();
        GzDecoder::new(payload)
            .take(MAX_DECOMPRESSED_FRAME as u64)
            .read_to_end(&mut out)
            .ok()?;
        out
    } else {
        payload.to_vec()
    };
    let value = if serialization == SERIALIZATION_JSON {
        serde_json::from_slice(&data).ok()?
    } else {
        serde_json::Value::String(String::from_utf8_lossy(&data).into_owned())
    };
    Some(Frame {
        msg_type,
        flags,
        code,
        payload: value,
    })
}

/// 错误响应里尽量挖出可读信息
fn describe(code: i32, value: &serde_json::Value) -> String {
    let body = ["message", "error", "err_msg", "payload_msg"]
        .iter()
        .find_map(|k| value[k].as_str())
        .map(str::to_string)
        .or_else(|| value.as_str().map(str::to_string))
        .unwrap_or_else(|| value.to_string());
    match error_hint(code) {
        Some(hint) => format!("豆包返回错误（code={code}，{hint}）：{body}"),
        None => format!("豆包返回错误（code={code}）：{body}"),
    }
}

/// 官方错误码的中文解释，便于用户自查
fn error_hint(code: i32) -> Option<&'static str> {
    match code {
        45_000_001 => Some("请求参数无效"),
        45_000_002 => Some("空音频"),
        45_000_081 => Some("等包超时"),
        45_000_151 => Some("音频格式不正确"),
        55_000_031 => Some("服务器繁忙"),
        _ if (55_000_000..56_000_000).contains(&code) => Some("服务内部错误"),
        _ => None,
    }
}

/// gzip 压缩；失败**必须**往上返回 Err。
///
/// 之前是 `let _ = enc.write_all(...)` + `finish().unwrap_or_default()`：压缩一出错
/// 就悄悄回退成空 payload，可帧头里还写着「已压缩」标志 —— 服务端只会回一个语义
/// 模糊的协议错误，排障时完全看不出真正原因。宁可报错，也不发出标志与实际内容
/// 自相矛盾的帧。
fn gzip(data: &[u8]) -> Result<Vec<u8>> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).context("gzip 压缩启动指令失败")?;
    enc.finish().context("gzip 压缩启动指令失败")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ZhVariant;

    fn cfg() -> DoubaoConfig {
        DoubaoConfig::default()
    }

    /// 取出启动帧解压后的 JSON（新用例统一走它，免得每处重复解压代码）
    fn start_body(c: &DoubaoConfig, o: &Options) -> serde_json::Value {
        let d = Doubao::new(c, o);
        let start = d.start_messages().expect("启动帧压缩不应失败");
        let Message::Binary(bytes) = &start[0] else {
            panic!("应为二进制帧")
        };
        let mut out = Vec::new();
        GzDecoder::new(&bytes[8..]).read_to_end(&mut out).unwrap();
        serde_json::from_slice(&out).unwrap()
    }

    /// 数字转书面格式：跟随「数字转书面格式」开关（之前写死 true）
    #[test]
    fn itn_toggle_reaches_enable_itn() {
        let on = start_body(&cfg(), &Options::default());
        assert_eq!(on["request"]["enable_itn"], true);
        let off = start_body(
            &cfg(),
            &Options {
                itn: false,
                ..Options::default()
            },
        );
        assert_eq!(off["request"]["enable_itn"], false);
    }

    /// 停顿断句时长：选了用选项，没选保持官方的 800ms（行为与升级前一致）
    #[test]
    fn end_window_size_uses_option_or_default() {
        let default = start_body(&cfg(), &Options::default());
        assert_eq!(default["request"]["end_window_size"], 800);
        let chosen = start_body(
            &cfg(),
            &Options {
                sentence_silence_ms: 1500,
                ..Options::default()
            },
        );
        assert_eq!(chosen["request"]["end_window_size"], 1500);
    }

    /// 繁体输出：简体（默认）不传该参数；其余三种按官方取值传
    #[test]
    fn zh_variant_only_sent_when_not_simplified() {
        let simple = start_body(&cfg(), &Options::default());
        assert!(simple["request"]["output_zh_variant"].is_null());

        for (v, expect) in [
            (ZhVariant::Traditional, "traditional"),
            (ZhVariant::Taiwan, "tw"),
            (ZhVariant::HongKong, "hk"),
        ] {
            let body = start_body(
                &cfg(),
                &Options {
                    zh_variant: v,
                    ..Options::default()
                },
            );
            assert_eq!(body["request"]["output_zh_variant"], expect);
        }
    }

    /// 首字加速：开的时候两个字段必须一起出现（只发开关、不发分数等于没加速）
    #[test]
    fn first_word_accel_sets_flag_and_score() {
        let off = start_body(&cfg(), &Options::default());
        assert!(off["request"]["enable_accelerate_text"].is_null());

        let on = start_body(
            &cfg(),
            &Options {
                first_word_accel: true,
                ..Options::default()
            },
        );
        assert_eq!(on["request"]["enable_accelerate_text"], true);
        assert_eq!(on["request"]["accelerate_score"], 10);
    }

    /// 敏感词：官方要求值是**序列化后的 JSON 字符串**，列表是纯字符串数组；
    /// 没填词时字段完全不出现。
    #[test]
    fn sensitive_words_filter_is_json_string() {
        let empty = start_body(&cfg(), &Options::default());
        assert!(empty["request"]["sensitive_words_filter"].is_null());

        let body = start_body(
            &cfg(),
            &Options {
                sensitive_words: " 密码 , 身份证， ,, ".into(),
                ..Options::default()
            },
        );
        let raw = body["request"]["sensitive_words_filter"]
            .as_str()
            .expect("sensitive_words_filter 必须是字符串（官方格式）");
        let parsed: serde_json::Value = serde_json::from_str(raw).expect("字符串里应是合法 JSON");
        assert_eq!(parsed["filter_with_signed"][0], "密码");
        assert_eq!(parsed["filter_with_signed"][1], "身份证");
        assert_eq!(parsed["filter_with_signed"].as_array().map(Vec::len), Some(2));
        assert_eq!(parsed["system_reserved_filter"], false);
    }

    #[test]
    fn full_client_request_header_matches_protocol() {
        let d = Doubao::new(&cfg(), &Options::default());
        let msgs = d.start_messages().expect("启动帧压缩不应失败");
        let Message::Binary(bytes) = &msgs[0] else {
            panic!("应为二进制帧")
        };
        assert_eq!(&bytes[0..4], &[0x11, 0x10, 0x11, 0x00]);
        let size = u32::from_be_bytes(bytes[4..8].try_into().unwrap()) as usize;
        assert_eq!(size, bytes.len() - 8);
        // payload 为 gzip
        let mut out = Vec::new();
        GzDecoder::new(&bytes[8..])
            .read_to_end(&mut out)
            .expect("payload 应能解压");
        let body: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(body["audio"]["rate"], 16_000);
        assert_eq!(body["request"]["StreamMode"], 2);
        assert_eq!(body["request"]["model_name"], "bigmodel");
    }

    #[test]
    fn high_accuracy_mode_uses_stream_mode_1() {
        let mut c = cfg();
        c.high_accuracy = true;
        let d = Doubao::new(&c, &Options::default());
        let start = d.start_messages().expect("启动帧压缩不应失败");
        let Message::Binary(bytes) = &start[0] else {
            panic!()
        };
        let mut out = Vec::new();
        GzDecoder::new(&bytes[8..]).read_to_end(&mut out).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(body["request"]["StreamMode"], 1);
        assert_eq!(body["request"]["enable_nonstream"], false);
    }

    /// 识别语言联动：选了语言（非 auto）→ StreamMode 强制 1（整句）+ 传官方
    /// language 参数；「自动」则一个都不带，行为与升级前完全一致。
    /// （官方限制：language 仅整句端点生效，端点切换在 request_spec 里联动。）
    #[test]
    fn language_selection_forces_nostream_and_sends_language() {
        let o = Options {
            language: "ja".into(),
            ..Options::default()
        };
        let d = Doubao::new(&cfg(), &o);
        let start = d.start_messages().expect("启动帧压缩不应失败");
        let Message::Binary(bytes) = &start[0] else {
            panic!()
        };
        let mut out = Vec::new();
        GzDecoder::new(&bytes[8..]).read_to_end(&mut out).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(body["request"]["StreamMode"], 1, "选语言必须强制整句模式");
        // 官方参数表：language 挂在 audio 下，不是 request 下
        assert_eq!(body["audio"]["language"], "ja-JP");
        assert!(body["request"]["language"].is_null(), "request 下没有 language 字段");
        assert_eq!(body["request"]["enable_nonstream"], false);

        // 自动：不传 language
        let auto = Doubao::new(&cfg(), &Options::default());
        let start = auto.start_messages().expect("启动帧压缩不应失败");
        let Message::Binary(bytes) = &start[0] else {
            panic!()
        };
        let mut out = Vec::new();
        GzDecoder::new(&bytes[8..]).read_to_end(&mut out).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert!(body["audio"]["language"].is_null(), "自动模式不带 language");
    }

    /// 个人词典（热词）：豆包的 request.corpus.context 必须是**序列化后的 JSON 字符串**
    /// （官方文档格式），不是嵌套对象；没填词时字段完全不出现。
    #[test]
    fn hotwords_go_into_context_as_serialized_string() {
        let o = Options {
            hotwords: " 宝可梦 \n张三丰\n\n".into(),
            ..Options::default()
        };
        let d = Doubao::new(&cfg(), &o);
        let start = d.start_messages().expect("启动帧压缩不应失败");
        let Message::Binary(bytes) = &start[0] else {
            panic!()
        };
        let mut out = Vec::new();
        GzDecoder::new(&bytes[8..]).read_to_end(&mut out).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&out).unwrap();
        // 官方参数表：request.corpus.context，且值必须是序列化后的 JSON 字符串
        // （不是嵌套对象）。旧代码漏了 corpus 这一层，服务端不会把它当热词。
        assert!(
            body["request"]["context"].is_null(),
            "不能把 context 直接挂在 request 下面"
        );
        let ctx = body["request"]["corpus"]["context"]
            .as_str()
            .expect("request.corpus.context 必须是字符串");
        let parsed: serde_json::Value = serde_json::from_str(ctx).unwrap();
        assert_eq!(parsed["hotwords"][0]["word"], "宝可梦");
        assert_eq!(parsed["hotwords"][1]["word"], "张三丰");
        assert_eq!(parsed["hotwords"].as_array().map(|a| a.len()), Some(2));

        // 没填词：不带 context
        let d = Doubao::new(&cfg(), &Options::default());
        let start = d.start_messages().expect("启动帧压缩不应失败");
        let Message::Binary(bytes) = &start[0] else {
            panic!()
        };
        let mut out = Vec::new();
        GzDecoder::new(&bytes[8..]).read_to_end(&mut out).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert!(body["request"]["corpus"].is_null(), "没填词不带 corpus");

        // 关闭「热词增强」开关：即使填了词也不发 context
        let off = Options {
            hotwords: "宝可梦".into(),
            hotwords_enabled: false,
            ..Options::default()
        };
        let d = Doubao::new(&cfg(), &off);
        let start = d.start_messages().expect("启动帧压缩不应失败");
        let Message::Binary(bytes) = &start[0] else {
            panic!()
        };
        let mut out = Vec::new();
        GzDecoder::new(&bytes[8..]).read_to_end(&mut out).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert!(body["request"]["corpus"].is_null(), "开关关闭时不能发 hotwords");
    }

    #[test]
    fn audio_frames_buffer_one_and_last_packet_is_flagged() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        // 第一帧被缓冲，不立即发送
        assert!(d.audio_messages(&[1, 2, 3]).is_empty());
        // 第二帧到达时发出第一帧（非结束包）
        let first = d.audio_messages(&[4, 5, 6]);
        assert_eq!(first.len(), 1);
        let Message::Binary(bytes) = &first[0] else {
            panic!()
        };
        assert_eq!(bytes[1], 0x20);
        assert_eq!(&bytes[8..], &[1, 0, 2, 0, 3, 0]);
        // 结束包带 LAST_PACKET 标记
        let last = d.finish_messages();
        let Message::Binary(bytes) = &last[0] else {
            panic!()
        };
        assert_eq!(bytes[1], 0x22);
        assert_eq!(&bytes[8..], &[4, 0, 5, 0, 6, 0]);
    }

    /// 回归（结束标记与文本同包 → `done` 不置位，松手后白等 8 秒）：
    /// 服务端实测最后一包 flags=0b0011，它可能**同时**带着新定稿的文本。
    /// 解析必须把"这一包是最后一包"这个信息一起交给上层，不能被文本吞掉。
    #[test]
    fn last_packet_with_text_also_finishes() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let body = json!({
            "result": { "utterances": [ { "text": "最后一句", "definite": true } ] }
        });
        match d.parse(real_frame(0b0011, Some(1), &body.to_string(), false)) {
            Parsed::Text { text, finished, .. } => {
                assert_eq!(text, "最后一句");
                assert!(finished, "带着文本的最后一包也要结束会话");
            }
            other => panic!("应返回文本，实际：{other:?}"),
        }
    }

    /// 最后一包同时带着「新定稿」和「未定稿的尾巴」：定稿会清空上一帧的尾巴，
    /// 这一包又是终点，尾巴不跟着交出去就会丢字。
    #[test]
    fn last_packet_with_definite_and_tail_keeps_the_tail() {
        use crate::asr::Transcript;

        let mut d = Doubao::new(&cfg(), &Options::default());
        let mut t = Transcript::default();
        let body = json!({
            "result": { "utterances": [
                { "text": "今天天气", "definite": true },
                { "text": "真不错", "definite": false }
            ] }
        });
        t.absorb(d.parse(real_frame(0b0011, Some(1), &body.to_string(), false)));
        assert!(t.done, "最后一包必须结束会话");
        assert_eq!(
            t.final_text + &t.partial_text,
            "今天天气真不错",
            "最后一包的尾巴不能丢"
        );
    }

    /// 一帧里有多条非定稿片段时，不能只取最后一条（前面的字会凭空消失）。
    #[test]
    fn multiple_partial_utterances_are_joined() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let body = json!({ "result": { "utterances": [
            { "text": "先说一半", "definite": false },
            { "text": "再说一半", "definite": false }
        ] } });
        match d.parse(server_frame(&body.to_string())) {
            Parsed::Text {
                kind: Kind::Partial,
                text,
                ..
            } => assert_eq!(text, "先说一半再说一半"),
            other => panic!("应返回中间结果，实际：{other:?}"),
        }
    }

    /// 定稿改成了「整段快照」上报：每包给出的是**当前全部定稿片段**的拼接，
    /// 由上层按固定编号做"同号替换"，从而既不会重复、也能覆盖被改写的旧版本。
    #[test]
    fn parses_streaming_and_definite_utterances() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        // 真实响应顶层就是 audio_info / result，没有 code、也没有 payload_msg 包装
        let body = json!({
            "audio_info": { "duration": 2000 },
            "result": {
                "text": "你好世界",
                "utterances": [
                    { "text": "你好", "definite": true },
                    { "text": "世界", "definite": false }
                ]
            }
        });
        let parsed = d.parse(server_frame(&body.to_string()));
        match parsed {
            Parsed::TextAndPartial { kind, text, partial, .. } => {
                assert_eq!(kind, Kind::Final);
                assert_eq!(text, "你好");
                assert_eq!(partial, "世界", "同包的未定稿尾巴不能被稳态结果吞掉");
            }
            other => panic!("应同时返回稳态快照与未定稿尾巴，实际：{other:?}"),
        }
        // 下一包：第二句也变为稳态，且标记为最后一包 → 快照为全部定稿
        let body2 = json!({
            "audio_info": { "duration": 3696 },
            "result": { "utterances": [
                { "text": "你好", "definite": true },
                { "text": "世界", "definite": true }
            ] }
        });
        match d.parse(real_frame(0b0011, Some(1), &body2.to_string(), false)) {
            Parsed::Text { kind, text, .. } => {
                assert_eq!(kind, Kind::Final);
                assert_eq!(text, "你好世界"); // 整段快照，靠上层同号替换覆盖
            }
            _ => panic!("应返回稳态结果"),
        }
        assert!(d.finished);
    }

    /// 非末包：定稿快照与未定稿尾巴同时变化时，两条都必须上报给累积层；
    /// 英文定稿与英文尾巴之间要补空格，不能粘成 Hello.How。
    #[test]
    fn rewritten_definite_with_tail_keeps_tail_and_english_spacing() {
        use crate::asr::Transcript;

        let mut d = Doubao::new(&cfg(), &Options::default());
        let mut t = Transcript::default();
        let body = json!({ "result": { "utterances": [
            { "text": "Hello world.", "definite": true },
            { "text": "How are you", "definite": false }
        ] } });
        t.absorb(d.parse(server_frame(&body.to_string())));
        assert_eq!(t.display_text(), "Hello world. How are you");

        // 定稿被二遍识别改写，同时新的尾词也换了
        let body2 = json!({ "result": { "utterances": [
            { "text": "Hello, world!", "definite": true },
            { "text": "Nice to meet you", "definite": false }
        ] } });
        t.absorb(d.parse(server_frame(&body2.to_string())));
        assert_eq!(t.display_text(), "Hello, world! Nice to meet you");
        // 最终包即使仍带定稿与尾词，也要保持空格且不丢尾巴
        assert_eq!(
            crate::asr::merge_result(&t.final_text, &t.partial_text),
            "Hello, world! Nice to meet you"
        );
    }

    /// 回归：定稿不变、未定稿尾巴被二遍识别撤回为空时，必须通知上层清掉旧尾词；
    /// 否则最终交付仍会带上已经撤回的文字。
    #[test]
    fn retracted_partial_tail_is_cleared_and_not_delivered() {
        use crate::asr::Transcript;

        let mut d = Doubao::new(&cfg(), &Options::default());
        let mut t = Transcript::default();
        let b1 = json!({ "result": { "utterances": [
            { "text": "第一句", "definite": true },
            { "text": "不要的尾巴", "definite": false }
        ] } });
        t.absorb(d.parse(server_frame(&b1.to_string())));
        assert_eq!(t.display_text(), "第一句不要的尾巴");

        // 同一份定稿，尾巴被撤回（同一包只剩定稿）
        let b2 = json!({ "result": { "utterances": [
            { "text": "第一句", "definite": true }
        ] } });
        let parsed = d.parse(server_frame(&b2.to_string()));
        assert!(
            matches!(&parsed, Parsed::Text { kind: Kind::Partial, text, .. } if text.is_empty()),
            "尾巴撤回为空必须上报空 Partial 以清除旧预览，实际：{parsed:?}"
        );
        t.absorb(parsed);
        assert_eq!(t.display_text(), "第一句");
        assert_eq!(
            crate::asr::merge_result(&t.final_text, &t.partial_text),
            "第一句",
            "被撤回的尾巴不能出现在最终结果里"
        );
    }

    /// 回归（"后半段话没了"）：二遍识别会把 utterances 数组改写变短。
    /// 旧实现用只增不减的下标当游标，数组一缩 `while consumed < list.len()`
    /// 就永不成立，之后所有定稿都被丢掉。改按内容快照后必须能继续收到新定稿。
    #[test]
    fn later_definite_is_not_lost_when_the_array_shrinks() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let b1 = json!({ "result": { "utterances": [
            { "text": "甲", "definite": true },
            { "text": "乙", "definite": true }
        ] } });
        d.parse(server_frame(&b1.to_string()));
        // 数组被改写缩短（只剩甲）
        let b2 = json!({ "result": { "utterances": [ { "text": "甲", "definite": true } ] } });
        d.parse(server_frame(&b2.to_string()));
        // 数组回来且新增丙的定稿 —— 用旧游标这里会永远收不到
        let b3 = json!({ "result": { "utterances": [
            { "text": "甲", "definite": true },
            { "text": "乙", "definite": true },
            { "text": "丙", "definite": true }
        ] } });
        match d.parse(server_frame(&b3.to_string())) {
            Parsed::Text { text, .. } => {
                assert!(
                    text.contains('丙'),
                    "数组缩短后，后续定稿不能被丢掉：{text}"
                )
            }
            other => panic!("应上报定稿，实际：{other:?}"),
        }
    }

    /// 回归（"多打一份字"）：定稿被二遍识别改写后必须**替换**旧版本，而不是追加；
    /// 同一句话重复上报也不能重复。
    #[test]
    fn rewritten_definite_replaces_instead_of_appending() {
        use crate::asr::Transcript;

        let mut d = Doubao::new(&cfg(), &Options::default());
        let mut t = Transcript::default();
        let b1 = json!({ "result": { "utterances": [
            { "text": "你好", "definite": true },
            { "text": "世界", "definite": false }
        ] } });
        t.absorb(d.parse(server_frame(&b1.to_string())));
        assert_eq!(t.final_text, "你好");

        // 改写版（带标点）落进新下标、且数组变短：必须整段替换
        let b2 =
            json!({ "result": { "utterances": [ { "text": "你好，世界。", "definite": true } ] } });
        t.absorb(d.parse(server_frame(&b2.to_string())));
        assert_eq!(
            t.final_text, "你好，世界。",
            "改写后的定稿必须替换旧版本，不能追加成两份"
        );

        // 同一句话再上报一次：内容没变，不重复
        t.absorb(d.parse(server_frame(&b2.to_string())));
        assert_eq!(t.final_text, "你好，世界。", "重复上报不能多打一份字");
    }

    /// 回归：定稿快照被撤回成空、或没有 utterances 时整段 result.text 当成修订版，
    /// 都必须替换旧定稿，不能留着已撤回内容，也不能把整段拼成重复。
    #[test]
    fn empty_snapshot_and_plain_text_revision_replace_old_final() {
        use crate::asr::Transcript;

        let mut d = Doubao::new(&cfg(), &Options::default());
        let mut t = Transcript::default();
        let b1 = json!({ "result": { "utterances": [ { "text": "甲", "definite": true } ] } });
        t.absorb(d.parse(server_frame(&b1.to_string())));
        assert_eq!(t.final_text, "甲");

        // 定稿被整段撤回：空快照也要上报替换，旧文字不能留在结果里
        let b2 = json!({ "result": { "utterances": [] } });
        let parsed = d.parse(server_frame(&b2.to_string()));
        assert!(
            matches!(&parsed, Parsed::Text { kind: Kind::Final, text, .. } if text.is_empty()),
            "空定稿快照应作为空定稿上报，实际：{parsed:?}"
        );
        t.absorb(parsed);
        assert_eq!(t.final_text, "", "被撤回的定稿不能继续留着");
        assert!(t.display_text().is_empty());

        // 重新出定稿后再收到整段文本修订：应当替换而不是拼成“乙乙丙”
        let b3 = json!({ "result": { "utterances": [ { "text": "乙", "definite": true } ] } });
        t.absorb(d.parse(server_frame(&b3.to_string())));
        assert_eq!(t.final_text, "乙");
        let b4 = json!({ "result": { "utterances": [], "text": "乙丙" } });
        let parsed = d.parse(server_frame(&b4.to_string()));
        assert!(
            matches!(&parsed, Parsed::Text { kind: Kind::Final, text, .. } if text == "乙丙"),
            "整段文本应作为定稿快照上报，实际：{parsed:?}"
        );
        t.absorb(parsed);
        assert_eq!(t.final_text, "乙丙", "整段文本必须替换旧定稿");
        assert!(t.partial_text.is_empty(), "整段文本不能再当成尾巴拼在旧定稿后面");
    }

    /// 坏帧不能被整帧静默吞掉：先记日志，连续多次解不出来再上报错误。
    #[test]
    fn undecodable_frames_are_logged_then_reported_as_error() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        // 帧头声称带序号（flags=0x01）但总长只有 4 字节 → decode 取不到序号，返回 None
        let junk = Message::binary(vec![0x11u8, 0x91, 0x00, 0x00]);
        for i in 1..DECODE_FAILURE_LIMIT {
            assert!(
                matches!(d.parse(junk.clone()), Parsed::Ignored),
                "坏帧第 {i} 次只记日志，不该直接结束会话"
            );
        }
        match d.parse(junk.clone()) {
            Parsed::Error(e) => assert!(e.contains("无法解析"), "连续坏帧应上报错误：{e}"),
            other => panic!("连续 {DECODE_FAILURE_LIMIT} 次坏帧应上报错误，实际：{other:?}"),
        }
    }

    /// 回归：服务端在建连后立刻下发的这条「只有 log_id」的帧，
    /// 曾因为正文里没有 code 字段被误判成 code=-1 的错误，一开录就失败。
    #[test]
    fn handshake_frame_without_code_is_not_an_error() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let body = r#"{"result":{"additions":{"log_id":"20260911023351F39AC493AB93B01E9883"}}}"#;
        match d.parse(real_frame(0b0000, None, body, false)) {
            Parsed::Ignored => {}
            other => panic!("只有 log_id 的空结果应被忽略，实际：{other:?}"),
        }
        assert!(!d.finished);
    }

    /// 回归：最后一包靠帧头 flags 的 0b0010 位识别，正文里没有 is_last_package。
    #[test]
    fn last_package_flag_marks_finished() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let body = r#"{"audio_info":{"duration":2100},"result":{"additions":{"log_id":"x"}}}"#;
        match d.parse(real_frame(0b0011, Some(1), body, false)) {
            Parsed::Finished => {}
            other => panic!("最后一包应结束会话，实际：{other:?}"),
        }
        assert!(d.finished);
    }

    #[test]
    fn non_zero_code_is_an_error() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let body = json!({ "code": 45000001, "message": "invalid resource id" });
        match d.parse(server_frame(&body.to_string())) {
            Parsed::Error(e) => {
                assert!(e.contains("invalid resource id"));
                assert!(e.contains("请求参数无效"));
            }
            _ => panic!("应报错"),
        }
    }

    /// 错误帧的错误码在帧头里（正文之前），不在 JSON 中
    #[test]
    fn error_frame_code_comes_from_header() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let f = error_frame(45000002, r#"{"message":"empty audio"}"#);
        match d.parse(f) {
            Parsed::Error(e) => {
                assert!(e.contains("45000002"), "应带上错误码：{e}");
                assert!(e.contains("空音频"), "应给出中文解释：{e}");
                assert!(e.contains("empty audio"), "应带上原始信息：{e}");
            }
            _ => panic!("应报错"),
        }
        assert!(d.finished);
    }

    /// 服务端异常关闭不能糊成"没有识别到内容"，要把原因说出来
    #[test]
    fn abnormal_close_reports_the_reason() {
        use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
        use tokio_tungstenite::tungstenite::protocol::CloseFrame;

        let mut d = Doubao::new(&cfg(), &Options::default());
        let close = Message::Close(Some(CloseFrame {
            code: CloseCode::Error,
            reason: "server busy".into(),
        }));
        match d.parse(close) {
            Parsed::Error(e) => {
                assert!(e.contains("服务端内部错误"), "应给出关闭码含义：{e}");
                assert!(e.contains("server busy"), "应带上服务端原因：{e}");
            }
            other => panic!("异常关闭应报错，实际：{other:?}"),
        }

        // 正常收尾：豆包会发 Close(Normal, "finish last sequence")
        let mut d2 = Doubao::new(&cfg(), &Options::default());
        assert!(matches!(d2.parse(Message::Close(None)), Parsed::Finished));
    }

    /// 排障用：真实连接豆包，打印服务端原始帧结构与 parse 的判定结果。
    /// 二进制 crate 没有别的办法走线协议，协议一变只能靠它抓真帧。
    ///
    /// 必需：BBVOXI_DOUBAO_KEY
    /// 可选：BBVOXI_DOUBAO_URL（默认 bigmodel_async）、BBVOXI_DOUBAO_NOSTREAM=1（高精度端点）、
    ///       BBVOXI_DOUBAO_WAV（16k/16bit/mono 裸 PCM，不发语音时发静音）
    /// 跑法：cargo test live_probe -- --ignored --nocapture
    #[ignore]
    #[tokio::test]
    async fn live_probe_dump_frames() {
        use tokio_tungstenite::connect_async;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        use tokio_tungstenite::tungstenite::http::HeaderValue;

        let key = std::env::var("BBVOXI_DOUBAO_KEY").expect("需要 BBVOXI_DOUBAO_KEY");
        let url = std::env::var("BBVOXI_DOUBAO_URL")
            .unwrap_or_else(|_| "wss://openspeech.bytedance.com/api/v3/sauc/bigmodel_async".into());
        let res = std::env::var("BBVOXI_DOUBAO_RES")
            .unwrap_or_else(|_| "volc.seedasr.sauc.duration".into());
        let _ = rustls::crypto::ring::default_provider().install_default();

        let mut req = url.as_str().into_client_request().unwrap();
        req.headers_mut()
            .insert("X-Api-Key", HeaderValue::from_str(&key).unwrap());
        req.headers_mut()
            .insert("X-Api-Resource-Id", HeaderValue::from_str(&res).unwrap());
        req.headers_mut().insert(
            "X-Api-Connect-Id",
            HeaderValue::from_str(&uuid::Uuid::new_v4().to_string()).unwrap(),
        );
        let (ws, resp) = connect_async(req).await.expect("连接失败");
        println!("=== 握手响应状态：{}", resp.status());
        for (k, v) in resp.headers() {
            println!("    {k}: {}", v.to_str().unwrap_or("?"));
        }

        use futures_util::{SinkExt, StreamExt};
        let (mut sink, mut stream) = ws.split();

        // 全量客户端请求（BBVOXI_DOUBAO_NOSTREAM=1 时走高精度 nostream 端点）
        let mut c = cfg();
        if std::env::var("BBVOXI_DOUBAO_NOSTREAM")
            .map(|v| v == "1")
            .unwrap_or(false)
        {
            c.high_accuracy = true;
        }
        let d = Doubao::new(&c, &Options::default());
        let start = d.start_messages().expect("启动帧压缩不应失败");
        println!(
            "=== 发送启动帧 {} 字节：{:02x?}",
            start[0].clone().into_data().len(),
            &start[0].clone().into_data()[..8]
        );
        sink.send(start[0].clone()).await.unwrap();
        let mut parser = Doubao::new(&cfg(), &Options::default());

        // 默认 20 帧 × 100ms 静音；设置 BBVOXI_DOUBAO_WAV 时改发真实语音（16k/16bit/mono 裸 PCM）
        let audio: Vec<u8> = match std::env::var("BBVOXI_DOUBAO_WAV") {
            Ok(p) => std::fs::read(&p).expect("读取 PCM 失败"),
            Err(_) => pcm_bytes(&vec![0i16; 1600 * 20]),
        };
        let chunks: Vec<Vec<u8>> = audio.chunks(3200).map(|c| c.to_vec()).collect();
        let total = chunks.len();
        println!("=== 共 {total} 个音频分片（100ms/片）");
        for (i, bytes) in chunks.iter().enumerate() {
            let last = i + 1 == total;
            sink.send(audio_frame(bytes, last)).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            // 边发边收
            while let Ok(Some(Ok(msg))) =
                tokio::time::timeout(std::time::Duration::from_millis(1), stream.next()).await
            {
                dump(&msg, &mut parser);
            }
        }

        while let Ok(Some(Ok(msg))) =
            tokio::time::timeout(std::time::Duration::from_secs(6), stream.next()).await
        {
            dump(&msg, &mut parser);
        }
        println!("=== 探测结束");
    }

    /// 刻意不复用 `decode`：坏帧也要能打印出来，用它解析就什么都不剩了。
    fn dump(msg: &Message, parser: &mut Doubao) {
        let parsed = format!("{:?}", parser.parse(msg.clone()));
        let Message::Binary(bytes) = msg else {
            println!("[非二进制帧] {msg:?}\n     解析结果：{parsed}");
            return;
        };
        if bytes.len() < 4 {
            println!("[过短] {bytes:02x?}");
            return;
        }
        // 取 4 字节大端整数；帧被截断时**不能直接切片**（越界就 panic，
        // 而这段代码的全部意义就是"坏帧也要能打印出来"，自己先崩掉就白写了）
        let be32 = |at: usize| -> Option<u32> {
            bytes
                .get(at..at + 4)
                .and_then(|s| <[u8; 4]>::try_from(s).ok())
                .map(u32::from_be_bytes)
        };
        let mt = bytes[1] >> 4;
        let flags = bytes[1] & 0x0f;
        let ser = bytes[2] >> 4;
        let comp = bytes[2] & 0x0f;
        // 头长**按真实协议取**（`bytes[0] & 0x0f` 个单位、每单位 4 字节），
        // 不能写死 4：`decode` 就是这么读的，而这段探测代码存在的意义正是
        // "协议一变要能看出来" —— 写死了它就会跟着一起错。
        // 兜底 `.max(4)`：坏帧里那个半字节可能是 0，取 0 会把帧头当正文打出来。
        let mut off = ((bytes[0] & 0x0f) as usize * 4).max(4);
        let mut seq = None;
        if flags & 0x01 != 0 {
            seq = be32(off).map(|v| v as i32);
            off += 4;
        }
        if flags & 0x04 != 0 {
            off += 4;
        }
        let mut code = None;
        if mt == 0b1111 {
            code = be32(off);
            off += 4;
        }
        let Some(size) = be32(off).map(|v| v as usize) else {
            println!("[帧头不完整] {bytes:02x?}\n     解析结果：{parsed}");
            return;
        };
        off += 4;
        // 同样不能直接切片：`off` 是从帧头算出来的，坏帧上完全可能超出长度
        let payload = bytes.get(off..).unwrap_or_default();
        let payload = &payload[..std::cmp::min(size, payload.len())];
        let text = if comp == 1 {
            let mut out = Vec::new();
            std::io::Read::read_to_end(&mut GzDecoder::new(payload), &mut out)
                .map(|_| String::from_utf8_lossy(&out).to_string())
                .unwrap_or_else(|e| format!("<解压失败 {e}>"))
        } else {
            String::from_utf8_lossy(payload).to_string()
        };
        println!(
            "[帧] type={mt:#06b} flags={flags:#06b} ser={ser} comp={comp} seq={seq:?} code={code:?} size={size}\n     正文：{}",
            // 按**字符**截断，不能按字节切 String：正文是中文时按字节切必然 panic
            // （byte index 800 is not a char boundary）
            text.chars().take(800).collect::<String>()
        );
        println!("     解析结果：{parsed}");
    }

    /// 回归（"坏帧也要能打印出来"的那件工具自己被坏帧搞崩）：`dump` 是按帧头里的
    /// 各个 flag 一位一位往后取的，帧被截断时旧实现直接对 `bytes[off..off+4]` 切片
    /// —— 越界 panic。用真连接抓帧时正好碰上一条截断帧，探测就先崩了，什么都没看到。
    /// （`parse` 那条路对同一帧是安全的：它走 `decode` 里的 `bytes.get`。）
    #[test]
    fn dump_survives_a_truncated_frame() {
        // 只有 4 字节，但帧头声称"后面还有序号字段"：旧实现会在 bytes[4..8] 越界
        let short = Message::binary(vec![0x11u8, 0x91, 0x00, 0x00]);
        let mut parser = Doubao::new(&cfg(), &Options::default());
        dump(&short, &mut parser);

        // 空帧同样不能崩
        dump(&Message::binary(Vec::new()), &mut parser);
    }

    /// 回归（空 utterances 吞掉整帧）：`as_array()` 对 `[]` 也返回 `Some`，
    /// 于是"退回整段文本"那条分支**永远轮不到** —— 一帧里明明带着 `result.text`，
    /// 却被当成空帧默默丢掉（连日志都没有，排障时完全看不出文本去哪了）。
    #[test]
    fn empty_utterances_falls_back_to_the_plain_text() {
        let mut d = Doubao::new(&cfg(), &Options::default());
        let frame = server_frame(r#"{"result":{"utterances":[],"text":"你好世界"}}"#);
        match d.parse(frame) {
            Parsed::Text { text, .. } => assert_eq!(text, "你好世界"),
            other => panic!("空 utterances 时应当退回整段文本，实际：{other:?}"),
        }
    }

    /// 按真实协议拼一条服务端 full server response（0b1001）
    fn real_frame(flags: u8, seq: Option<i32>, json_body: &str, gz: bool) -> Message {
        let payload: Vec<u8> = if gz {
            gzip(json_body.as_bytes()).expect("测试帧压缩不应失败")
        } else {
            json_body.as_bytes().to_vec()
        };
        let comp = if gz { COMPRESSION_GZIP } else { 0 };
        let header = [
            0x11u8,
            (0b1001 << 4) | flags,
            (SERIALIZATION_JSON << 4) | comp,
            0x00,
        ];
        let mut buf = Vec::new();
        buf.extend_from_slice(&header);
        if let Some(s) = seq {
            buf.extend_from_slice(&s.to_be_bytes());
        }
        buf.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        buf.extend_from_slice(&payload);
        Message::binary(buf)
    }

    /// 默认响应帧：带序号 + gzip
    fn server_frame(json_body: &str) -> Message {
        real_frame(FLAG_WITH_SEQUENCE, Some(7), json_body, true)
    }

    /// 错误帧（0b1111）：帧头后紧跟 4 字节错误码，再是长度和正文
    fn error_frame(code: i32, json_body: &str) -> Message {
        let mut buf = Vec::new();
        buf.extend_from_slice(&[0x11u8, 0b1111_0000, SERIALIZATION_JSON << 4, 0x00]);
        buf.extend_from_slice(&code.to_be_bytes());
        buf.extend_from_slice(&(json_body.len() as u32).to_be_bytes());
        buf.extend_from_slice(json_body.as_bytes());
        Message::binary(buf)
    }
}
