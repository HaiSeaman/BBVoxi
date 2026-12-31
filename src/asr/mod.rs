//! ASR 客户端：三家统一抽象。
//! 连接后由一个后台任务持续读取 WebSocket 帧转发到 channel，会话任务只做「发音频 + 收事件」两件事。

pub mod doubao;
pub mod qwen;
pub mod tencent;

use anyhow::{bail, Context, Result};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::mpsc::{channel, Receiver, Sender};
#[cfg(test)]
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{
    connect_async_tls_with_config, Connector, MaybeTlsStream, WebSocketStream,
};

use crate::config::{Config, Provider};

/// 裸 PCM 二进制音频帧（千问、腾讯共用）：16 位小端、无文件头。
pub(crate) fn pcm_message(pcm: &[i16]) -> Vec<Message> {
    vec![Message::binary(pcm_bytes(pcm))]
}

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// 单次 WebSocket 发送的超时上限。
///
/// 为什么必须要有它：Wi-Fi 掉线（没有 RST）或服务端只读不读时，TCP 写缓冲会被
/// 填满，此时 `sink.send(...).await` **永远不会返回** —— 会话主循环就彻底卡死在
/// 这里，主人松开快捷键也收不到，之后所有热键都失灵。加超时后最坏 5 秒就报错收场。
const SEND_TIMEOUT: Duration = Duration::from_secs(5);

/// 服务端帧通道的容量。用有界通道：服务端帧若无上限地堆进内存，
/// 一旦上层一时处理不过来就会把内存吃光。
const MSG_CHANNEL_CAPACITY: usize = 64;

/// rustls 0.23 必须在使用前安装进程级加密后端，否则第一次 TLS 握手会 panic：
/// "Could not automatically determine the process-level CryptoProvider"。
/// 之前正是这个 panic 让「测试麦克风与连接」一点就闪退。
fn ensure_crypto_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // 已经被别处安装过会返回 Err，忽略即可
        let _ = rustls::crypto::ring::default_provider().install_default();
        crate::log::log("TLS 加密后端已就绪（ring）");
    });
}

/// 进程级复用的 TLS 客户端配置。
///
/// 以前每次 `connect_async` 都会重新构建 RootCertStore 与 ClientConfig；复用同一份配置
/// 既省掉每次建连的重复初始化，也让 rustls 默认的内存会话票据缓存（最多 256 项）在连续
/// 语音会话之间生效，从而有机会复用 TLS 会话、减少握手开销。
/// 这里只复用客户端配置/票据缓存，不复用 TCP、TLS 或 WebSocket 连接本身。
fn shared_tls_client_config() -> Arc<rustls::ClientConfig> {
    ensure_crypto_provider();
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            Arc::new(
                rustls::ClientConfig::builder()
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
            )
        })
        .clone()
}

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// WebSocket 关闭帧该怎么定性（三家共用一份，别各写各的）。
///
/// 只有 `Close(Normal)`（或者压根没给码）才算"服务端正常收尾"；其余关闭码都是
/// **异常**：过载、鉴权掉线、腾讯 60 秒引擎上限踢人……全都会以非常规码关连接。
/// 以前千问和腾讯把任何关闭帧都当成"识别正常结束"，关闭码和原因一起丢掉，
/// 于是主人看到的是「没有识别到内容，请靠近麦克风再说一次」—— 把服务端的问题
/// 说成了主人自己的问题，排障方向被彻底带偏。豆包那边早就按这个规矩处理了。
///
/// `who` 是服务商名，只用于拼错误文本。
pub(crate) fn parse_close(who: &str, frame: Option<CloseFrame>) -> Parsed {
    match frame {
        Some(f) if f.code != CloseCode::Normal => {
            let reason = if f.reason.is_empty() {
                "无附加信息"
            } else {
                f.reason.as_str()
            };
            Parsed::Error(format!(
                "{who}提前关闭连接（{}）：{reason}",
                close_hint(f.code)
            ))
        }
        _ => Parsed::Finished,
    }
}

/// WebSocket 关闭码的中文解释（给主人看的，不是给日志看的）
fn close_hint(code: CloseCode) -> &'static str {
    match code {
        CloseCode::Away => "服务端临时离开",
        CloseCode::Policy => "策略拒绝（多为鉴权或额度问题）",
        CloseCode::Size => "消息过大",
        CloseCode::Protocol => "协议错误",
        CloseCode::Unsupported => "不支持的数据类型",
        CloseCode::Abnormal => "连接异常中断",
        CloseCode::Invalid => "数据无效",
        CloseCode::Extension => "扩展协商失败",
        CloseCode::Error => "服务端内部错误",
        CloseCode::Restart => "服务端重启",
        CloseCode::Again => "服务端要求重试",
        _ => "连接被关闭",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 中间结果，用于设置窗的实时预览（不打字）
    Partial,
    /// 稳态结果，需要拼接进最终文本
    Final,
}

/// 一次 provider 帧的解析结果
#[derive(Debug)]
pub enum Parsed {
    /// 带文本的结果。
    ///
    /// `finished` = 这一包同时是会话的**最后一包**：腾讯（`final=1`）和豆包
    /// （最后一包 flags）都会把结束标记和最后一句的文本塞进同一个包，
    /// 所以"结束"必须能跟正文一起上报，否则就会被正文吞掉 —— 会话只能靠
    /// 8 秒超时收场。
    ///
    /// `id` = 这句在服务端那边的编号（千问的 `sentence_id`）。有了它才能对
    /// **重复上报**做幂等：同一句被报两次时，追加就会变成"打多一份字"。
    /// 腾讯的协议没有编号，这里恒为 `None`；豆包也没有服务端编号，但它会给
    /// "整段定稿快照"用一个固定编号（见 `doubao.rs`），靠"同号替换"实现二遍
    /// 识别改写的幂等。
    Text {
        kind: Kind,
        text: String,
        finished: bool,
        id: Option<i64>,
    },
    Finished,
    /// 可恢复的警告（例如豆包 `error` 事件：本次请求被拒绝，但会话还能继续）：
    /// 只记录原因、不结束会话，收尾时再提醒主人。
    Warning(String),
    Error(String),
    Ignored,
}

/// WebSocket 实时后端（千问 / 豆包 / 腾讯 Hy-ASR）。
pub enum Backend {
    Qwen(qwen::Qwen),
    Doubao(doubao::Doubao),
    Tencent(tencent::Tencent),
}

impl Backend {
    fn ready(&self) -> bool {
        match self {
            Backend::Qwen(q) => q.ready,
            Backend::Doubao(d) => d.ready,
            Backend::Tencent(t) => t.ready,
        }
    }

    /// 启动指令（千问：run-task；豆包：session.create；腾讯：握手信息在 URL 里）。
    /// 返回 Result 是为了统一处理构建失败，绝不把错误悄悄吞掉。
    fn start_messages(&self) -> Result<Vec<Message>> {
        match self {
            Backend::Qwen(q) => Ok(q.start_messages()),
            Backend::Doubao(d) => d.start_messages(),
            Backend::Tencent(t) => Ok(t.start_messages()),
        }
    }

    fn audio_message(&mut self, pcm: &[i16]) -> Vec<Message> {
        match self {
            Backend::Qwen(q) => q.audio_messages(pcm),
            Backend::Doubao(d) => d.audio_messages(pcm),
            Backend::Tencent(t) => t.audio_messages(pcm),
        }
    }

    fn finish_messages(&mut self) -> Vec<Message> {
        match self {
            Backend::Qwen(q) => q.finish_messages(),
            Backend::Doubao(d) => d.finish_messages(),
            Backend::Tencent(t) => t.finish_messages(),
        }
    }

    fn parse(&mut self, msg: Message) -> Parsed {
        match self {
            Backend::Qwen(q) => q.parse(msg),
            Backend::Doubao(d) => d.parse(msg),
            Backend::Tencent(t) => t.parse(msg),
        }
    }

    /// 接收识别结果后可能产生需要立即回给服务端的文本帧（千问 continue-task）。
    fn take_outgoing(&mut self) -> Vec<Message> {
        match self {
            Backend::Qwen(q) => q.take_outgoing(),
            Backend::Doubao(_) | Backend::Tencent(_) => Vec::new(),
        }
    }

    /// 控制帧已成功发出（千问上下文更新）。
    fn confirm_outgoing(&mut self) {
        if let Backend::Qwen(q) = self {
            q.confirm_outgoing();
        }
    }

    /// 控制帧发送失败：放回队列，下次重试。
    fn restore_outgoing(&mut self, messages: Vec<Message>) {
        if let Backend::Qwen(q) = self {
            q.restore_outgoing(messages);
        }
    }

    /// 实际收到并确认 `task-finished` 的单调时钟时间（目前仅千问协议支持记录）。
    fn task_finished_at(&self) -> Option<std::time::Instant> {
        match self {
            Backend::Qwen(q) => q.task_finished_at(),
            Backend::Doubao(_) | Backend::Tencent(_) => None,
        }
    }
}

/// 一条已经建立并完成握手的 WebSocket 连接
struct WsConn {
    sink: SplitSink<Ws, Message>,
    msgs: Receiver<Message>,
    reader: tokio::task::JoinHandle<()>,
    backend: Backend,
    /// 已从 `msgs` 取出、但关闭回执尚未刷完的 Close 帧。
    ///
    /// 会话用 `tokio::select!` 等 `recv()`，其他分支随时可能取消正在发送回执的
    /// future；Close 帧先暂存在这里，下次 `recv()` 补发回执后再交给会话，避免
    /// 「帧已取出却随 future 一起丢掉」。
    pending_close: Option<Message>,
    /// 是否已收到服务端发来的 Close 帧（独立于 pending_close/队列清理，永久标记不可复用）。
    peer_closed: bool,
}

impl WsConn {
    async fn connect(cfg: &Config, recent_newest_first: &[String]) -> Result<Self> {
        let (url, headers) = request_spec(cfg)?;
        let mut request = url
            .as_str()
            .into_client_request()
            .with_context(|| format!("非法接口地址：{url}"))?;
        for (name, value) in headers {
            let name = name
                .parse::<tokio_tungstenite::tungstenite::http::HeaderName>()
                .with_context(|| format!("非法请求头名：{name}"))?;
            request
                .headers_mut()
                .insert(name, HeaderValue::from_str(&value).context("非法请求头值")?);
        }

        // 复用同一份 TLS 配置；disable_nagle=true 让启动指令、音频帧与控制帧及时发出，
        // 避免 Nagle 把小包合并后再等待 ACK 造成额外延迟。
        let connector = Some(Connector::Rustls(shared_tls_client_config()));
        let (ws, _resp) = tokio::time::timeout(
            CONNECT_TIMEOUT,
            connect_async_tls_with_config(request, None, true, connector),
        )
        .await
        .context("连接 ASR 服务超时（5 秒）")?
        .context("连接 ASR 服务失败（请检查网络、API Key 与接口地址）")?;

        let (sink, stream) = ws.split();
        // 有界通道：服务端帧不能无上限地堆进内存（见 MSG_CHANNEL_CAPACITY）
        let (tx, msgs) = channel(MSG_CHANNEL_CAPACITY);
        let reader = tokio::spawn(forward_frames(stream, tx));

        let mut conn = Self {
            sink,
            msgs,
            reader,
            backend: build_backend(cfg, recent_newest_first),
            pending_close: None,
            peer_closed: false,
        };
        conn.handshake().await?;
        Ok(conn)
    }

    /// 发送启动指令并等待服务端就绪。
    /// 千问要等 task-started；豆包新版要等 session.created；腾讯要等 code=0 确认。
    async fn handshake(&mut self) -> Result<()> {
        for msg in self.backend.start_messages()? {
            self.send(msg, "发送启动指令").await?;
        }
        let deadline = tokio::time::Instant::now() + CONNECT_TIMEOUT;
        while !self.backend.ready() {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                bail!("服务端握手超时");
            }
            match tokio::time::timeout(remaining, self.msgs.recv()).await {
                Ok(Some(msg)) => match self.backend.parse(msg) {
                    Parsed::Error(e) => bail!(e),
                    Parsed::Finished => bail!("服务端在握手阶段结束了任务"),
                    _ => {}
                },
                Ok(None) => bail!("连接被服务端关闭"),
                Err(_) => bail!("服务端握手超时"),
            }
        }
        Ok(())
    }

    /// 同一 WebSocket 连接准备承载下一轮千问识别任务前：
    /// 只允许空的或仅心跳控制帧的干净状态；已收到 Close / 残留业务帧 / 读任务退出都视为不可复用。
    fn prepare_for_reuse(&mut self) -> Result<()> {
        if self.peer_closed
            || self.pending_close.is_some()
            || self.reader.is_finished()
            || self.msgs.is_closed()
        {
            bail!("旧连接已失效");
        }
        while let Ok(msg) = self.msgs.try_recv() {
            if matches!(msg, Message::Close(_)) {
                self.peer_closed = true;
                bail!("旧连接收到关闭帧");
            }
            if !matches!(msg, Message::Ping(_) | Message::Pong(_)) {
                bail!("旧连接有残留帧或已关闭");
            }
        }
        Ok(())
    }

    /// 发一帧，并强制带上超时。
    ///
    /// 为什么必须加超时：见 `SEND_TIMEOUT` 的说明 —— 网络半死时 `sink.send`
    /// 的 await 会永远不返回，整个会话就此卡死。这里统一包一层。
    async fn send(&mut self, msg: Message, what: &str) -> Result<()> {
        tokio::time::timeout(SEND_TIMEOUT, self.sink.send(msg))
            .await
            .with_context(|| format!("发送超时（网络可能已断开）：{what}"))?
            .with_context(|| format!("{what}失败"))?;
        Ok(())
    }

    async fn send_audio(&mut self, pcm: &[i16]) -> Result<()> {
        for msg in self.backend.audio_message(pcm) {
            self.send(msg, "发送音频").await?;
        }
        Ok(())
    }

    async fn finish(&mut self) -> Result<()> {
        for msg in self.backend.finish_messages() {
            self.send(msg, "发送结束指令").await?;
        }
        Ok(())
    }

    /// 主动发一条关闭帧并 flush，让服务端看到的是「正常关闭」而不是异常断开。
    ///
    /// 为什么要有它：以前全程不发关闭帧，`Drop` 又直接 `reader.abort()`，服务端
    /// 只能把连接当成异常中断，关闭原因/错误码的语义全部丢失，排障时看不到线索。
    /// `Drop` 里不能 await，所以只能由会话在收尾时显式调一次
    /// （见 `session::run_session` —— 以前它是个没人调用的死函数，等于白写）。
    async fn close(&mut self) -> Result<()> {
        self.send(Message::Close(None), "发送关闭帧").await?;
        // `send` 已隐含一次 flush，这里再显式刷一次，确保关闭帧真的落到线上
        tokio::time::timeout(SEND_TIMEOUT, self.sink.flush())
            .await
            .with_context(|| "刷新关闭帧超时（网络可能已断开）")?
            .context("刷新关闭帧失败")?;
        Ok(())
    }

    /// 取一条消息（None 表示连接已结束）。
    ///
    /// 必须取消安全：session 用 `tokio::select!` 等它，其他分支（pending_live
    /// 同步、控制指令等）随时可能抢占并丢弃正在等回执的 future。`msgs.recv()`
    /// 本身取消安全；Close 帧一旦取出就先暂存到 `pending_close` 再等回执，即使
    /// 回执发送期间被取消，下次 `recv()` 也会补发回执再把同一帧交出去。
    async fn recv(&mut self) -> Option<Message> {
        if self.pending_close.is_some() {
            self.flush_close_reply().await;
            return self.pending_close.take();
        }
        let msg = self.msgs.recv().await?;
        if matches!(msg, Message::Close(_)) {
            // 永久标记对端已关闭：即使 pending_close 随后被取走/队列清空，也不可再复用。
            self.peer_closed = true;
            self.pending_close = Some(msg);
            self.flush_close_reply().await;
            return self.pending_close.take();
        }
        Some(msg)
    }

    /// 把关闭应答帧刷出去。
    ///
    /// 读到对端 Close 时 tungstenite 已自动把应答 Close 排进发送队列，这里只
    /// 需要 flush（对端先关后再 send(Close) 会被 tungstenite 以 SendAfterClosing
    /// 拒绝）。flush 可重入：中途被取消/超时后未写完的数据仍留在缓冲里，
    /// 下次 flush 会接着写，不会重复入队。
    async fn flush_close_reply(&mut self) {
        let _ = tokio::time::timeout(SEND_TIMEOUT, self.sink.flush()).await;
    }

    fn handle(&mut self, msg: Message) -> Parsed {
        self.backend.parse(msg)
    }
}

impl Drop for WsConn {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

pub struct AsrClient {
    conn: WsConn,
    /// 识别结果的累积状态（定稿文本 / 中间结果 / 是否结束 / 服务端错误）
    pub state: Transcript,
}

/// 识别结果的累积状态。
///
/// 单独抽出来是为了能**脱离 WebSocket 单测**：「最后一包要不要结束会话」这类
/// 逻辑以前长在 `AsrClient::handle` 里，没有真连接就测不到 —— 而它恰好是
/// 「松手后白等 8 秒」那个 bug 的所在地。
#[derive(Default)]
pub struct Transcript {
    /// 已定稿的文本
    pub final_text: String,
    /// 还没定稿的中间结果（可能不止一句，按编号顺序拼接）
    pub partial_text: String,
    /// 服务端已明确结束（或出错）
    pub done: bool,
    /// 服务端返回的错误（需要在界面上提示，不能只写日志）
    pub last_error: Option<String>,
    /// 按句子编号分开存的定稿：同号再报就原地覆盖，不同号按编号顺序拼接。
    /// 服务端可能后一句先定稿（豆包新版一段语音还没收尾、后一段已经开始），
    /// 所以不能再用「只记最后一句」的旧办法，否则先到的高编号会把后到的低编号定稿丢掉。
    finals: BTreeMap<i64, String>,
    /// 按句子编号分开存的临时结果：同一编号整句覆盖，定稿时只清掉这一句的预览。
    partials: BTreeMap<i64, String>,
    /// 没有句子编号的服务商/旧包：保持「定稿无条件追加、临时结果整段覆盖」的原行为。
    legacy_final: String,
    legacy_partial: String,
}

impl Transcript {
    /// 吸收一条解析结果；返回界面要显示的完整文本（有文本可显示时）
    pub fn absorb(&mut self, parsed: Parsed) -> Option<(Kind, String)> {
        match parsed {
            Parsed::Text {
                kind,
                text,
                finished,
                id,
            } => {
                let changed = self.apply_text(kind, &text, id);
                // 先收正文再结束：顺序反了最后一句就丢了
                if finished {
                    self.done = true;
                }
                // 内容没变（重复上报被挡住）就不回报，界面才不会跟着抖一下。
                // 只有真的变了才拼装完整显示文本（旧实现每次先拼两遍再比对，句数多时纯属浪费）。
                changed.then(|| (kind, self.display_text()))
            }
            Parsed::Finished => {
                self.done = true;
                None
            }
            Parsed::Warning(e) => {
                crate::log::log(format!("ASR 返回可恢复警告：{e}"));
                self.last_error = Some(e);
                None
            }
            Parsed::Error(e) => {
                self.done = true;
                crate::log::log(format!("ASR 返回错误：{e}"));
                self.last_error = Some(e);
                None
            }
            Parsed::Ignored => None,
        }
    }

    /// 把一条文本并进累积状态，返回显示内容是否真的变了（重复上报返回 false）。
    fn apply_text(&mut self, kind: Kind, text: &str, id: Option<i64>) -> bool {
        match (kind, id) {
            (Kind::Final, Some(id)) => {
                let existed = self.finals.contains_key(&id);
                let same_final = self.finals.get(&id).map(String::as_str) == Some(text);
                let had_partial = self.partials.remove(&id).is_some();
                if existed {
                    crate::log::log(format!(
                        "同号定稿再次上报（句子 #{id}），已替换为最新内容：{text}"
                    ));
                } else {
                    crate::log::log(format!("定稿（句子 #{id}）：{text}"));
                }
                let changed = !same_final || had_partial;
                if !changed {
                    return false;
                }
                // 定稿进「该编号的最终槽位」：同号重复/修订都只替换这一句，不影响别的句子
                self.finals.insert(id, text.to_string());
                self.rebuild_final_text();
                // 只清掉「这一句」的临时预览；其他句（尤其是后开始的下一句）的预览不能误清
                if had_partial {
                    self.rebuild_partial_text();
                }
                true
            }
            (Kind::Final, None) => {
                let changed = !text.is_empty() || !self.legacy_partial.is_empty();
                if !changed {
                    return false;
                }
                append_piece(&mut self.legacy_final, text);
                self.legacy_partial.clear();
                self.rebuild_final_text();
                self.rebuild_partial_text();
                true
            }
            (Kind::Partial, Some(id)) => {
                // 已经定稿的句子又冒出一条"中间结果"，那是迟到的旧包；
                // 收下它就会在定稿后面再重复一份，丢掉即可。
                if self.finals.contains_key(&id) {
                    crate::log::log(format!("丢弃迟到的中间结果（句子 #{id} 已定稿）：{text}"));
                    return false;
                }
                if self.partials.get(&id).map(String::as_str) == Some(text) {
                    return false;
                }
                self.partials.insert(id, text.to_string());
                self.rebuild_partial_text();
                true
            }
            (Kind::Partial, None) => {
                if self.legacy_partial == text {
                    return false;
                }
                self.legacy_partial.clear();
                self.legacy_partial.push_str(text);
                self.rebuild_partial_text();
                true
            }
        }
    }

    /// 按编号重算定稿文本（编号顺序 = 句子顺序）。复用已有字符串容量。
    fn rebuild_final_text(&mut self) {
        let mut out = std::mem::take(&mut self.final_text);
        out.clear();
        for piece in self.finals.values() {
            append_piece(&mut out, piece);
        }
        append_piece(&mut out, &self.legacy_final);
        self.final_text = out;
    }

    /// 按编号重算临时文本。复用已有字符串容量。
    fn rebuild_partial_text(&mut self) {
        let mut out = std::mem::take(&mut self.partial_text);
        out.clear();
        for piece in self.partials.values() {
            append_piece(&mut out, piece);
        }
        append_piece(&mut out, &self.legacy_partial);
        self.partial_text = out;
    }

    /// 实时显示的完整文本：按句子编号从前往后，每句有定稿显示定稿，否则显示该句临时结果；
    /// 最后再接没有编号的旧式文本。这样前后句交叉到达时顺序也不会乱。
    /// 合并两张有序映射时双指针归并，不再为编号集合分配 BTreeSet。
    pub fn display_text(&self) -> String {
        let mut merged = String::with_capacity(self.final_text.len() + self.partial_text.len() + 8);
        let mut fi = self.finals.iter().peekable();
        let mut pi = self.partials.iter().peekable();
        loop {
            let next_piece = match (fi.peek(), pi.peek()) {
                (Some((fid, _)), Some((pid, _))) => match fid.cmp(pid) {
                    std::cmp::Ordering::Less => fi.next().map(|(_, t)| t),
                    std::cmp::Ordering::Greater => pi.next().map(|(_, t)| t),
                    std::cmp::Ordering::Equal => {
                        pi.next();
                        fi.next().map(|(_, t)| t)
                    }
                },
                (Some(_), None) => fi.next().map(|(_, t)| t),
                (None, Some(_)) => pi.next().map(|(_, t)| t),
                (None, None) => None,
            };
            match next_piece {
                Some(piece) => append_piece(&mut merged, piece),
                None => break,
            }
        }
        append_piece(&mut merged, &self.legacy_final);
        append_piece(&mut merged, &self.legacy_partial);
        merged
    }
}

/// 千问同一 WebSocket 可串行复用（官方：收到 task-finished 后用新 task_id 再发 run-task；
/// 连接空闲约 60 秒自动断开）。这里留安全余量，45 秒内才复用。
const QWEN_REUSE_IDLE_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(PartialEq, Eq)]
struct QwenIdentity {
    base_url: String,
    api_key: String,
    model: String,
}

impl QwenIdentity {
    fn from_config(cfg: &Config) -> Self {
        Self {
            base_url: cfg.qwen.active_url().trim().to_string(),
            api_key: cfg.qwen.api_key.trim().to_string(),
            model: cfg.qwen.model.trim().to_string(),
        }
    }
}

/// 会话正常结束后留给下一次千问识别复用的单条空闲 WebSocket。
/// 只缓存在会话 worker 本地（同一 tokio 运行时），不使用全局连接池或后台线程。
pub struct ReusableQwenConn {
    identity: QwenIdentity,
    idle_since: std::time::Instant,
    conn: WsConn,
}

impl ReusableQwenConn {
    fn is_usable_at(&self, cfg: &Config, now: std::time::Instant) -> bool {
        cfg.provider == Provider::Qwen
            && self.identity == QwenIdentity::from_config(cfg)
            && now.saturating_duration_since(self.idle_since) < QWEN_REUSE_IDLE_TIMEOUT
            && !self.conn.peer_closed
            && self.conn.pending_close.is_none()
            && !self.conn.reader.is_finished()
            && !self.conn.msgs.is_closed()
    }
}

/// 一次会话结束时对千问连接的处理：健康则留给下次复用，否则交回调用方走关闭帧流程。
pub enum QwenReuse {
    Reusable(ReusableQwenConn),
    Close(AsrClient),
}

impl AsrClient {
    /// `recent_newest_first`：最近已确认输入文本（最新在前），仅供千问 message 模型
    /// 的「上下文提示词」使用；其他服务商忽略。
    pub async fn connect(cfg: &Config, recent_newest_first: &[String]) -> Result<Self> {
        ensure_crypto_provider();
        let conn = WsConn::connect(cfg, recent_newest_first).await?;
        crate::log::log(format!("ASR 已连接：{}", cfg.provider.label()));
        Ok(Self {
            conn,
            state: Transcript::default(),
        })
    }

    /// 连接 ASR；若传入可复用的千问空闲连接且仍有效，则在原 WebSocket 上启动新任务
    /// （使用新的 task_id 与全新 Transcript 状态），失败则自动回退重新建连。
    pub async fn connect_reusing(
        cfg: &Config,
        recent_newest_first: &[String],
        reusable: Option<ReusableQwenConn>,
    ) -> Result<Self> {
        ensure_crypto_provider();
        if let Some(slot) = reusable {
            if slot.is_usable_at(cfg, std::time::Instant::now()) {
                let ReusableQwenConn { mut conn, .. } = slot;
                let started = async {
                    conn.prepare_for_reuse()?;
                    conn.backend = build_backend(cfg, recent_newest_first);
                    conn.handshake().await
                }
                .await;
                match started {
                    Ok(()) => {
                        crate::log::log("复用千问 WebSocket 连接启动新任务");
                        crate::log::log(format!("ASR 已连接：{}", cfg.provider.label()));
                        return Ok(Self {
                            conn,
                            state: Transcript::default(),
                        });
                    }
                    Err(e) => {
                        crate::log::log(format!("复用千问 WebSocket 连接失败，重新建连：{e:#}"));
                    }
                }
            }
        }
        Self::connect(cfg, recent_newest_first).await
    }

    /// 仅在任务正常完成（实际收到 task-finished 且无服务端错误）后，把健康连接交给下一次千问识别复用；
    /// 空闲时间从收到 `task-finished` 的时刻算起，若此时已超过 45 秒（如插件处理耗时太久）则直接丢弃，
    /// 由调用方走原有 Close 帧收尾流程，下次重新建连。
    pub fn into_reusable_qwen(self, cfg: &Config) -> QwenReuse {
        self.into_reusable_qwen_at(cfg, std::time::Instant::now())
    }

    fn into_reusable_qwen_at(mut self, cfg: &Config, now: std::time::Instant) -> QwenReuse {
        if cfg.provider != Provider::Qwen || !self.state.done || self.state.last_error.is_some() {
            return QwenReuse::Close(self);
        }
        let Some(idle_since) = self.conn.backend.task_finished_at() else {
            // 未真正收到 task-finished（例如仅收到 Close 帧就结束）：禁止进入复用槽位。
            return QwenReuse::Close(self);
        };
        if now.saturating_duration_since(idle_since) >= QWEN_REUSE_IDLE_TIMEOUT {
            crate::log::log("千问连接自 task-finished 起已空闲超过 45 秒，丢弃旧连接");
            return QwenReuse::Close(self);
        }
        if self.conn.prepare_for_reuse().is_err() {
            return QwenReuse::Close(self);
        }
        let identity = QwenIdentity::from_config(cfg);
        let AsrClient { conn, .. } = self;
        QwenReuse::Reusable(ReusableQwenConn {
            identity,
            idle_since,
            conn,
        })
    }

    pub async fn send_audio(&mut self, pcm: &[i16]) -> Result<()> {
        self.conn.send_audio(pcm).await
    }

    pub async fn finish(&mut self) -> Result<()> {
        self.conn.finish().await
    }

    pub async fn close(&mut self) -> Result<()> {
        self.conn.close().await
    }

    /// 取一条消息（None 表示连接已结束）
    pub async fn recv(&mut self) -> Option<Message> {
        self.conn.recv().await
    }

    pub fn handle(&mut self, msg: Message) -> Option<(Kind, String)> {
        let parsed = self.conn.handle(msg);
        self.state.absorb(parsed)
    }

    /// 发送后端在解析结果后排队的控制帧（目前是千问 continue-task）。
    /// 失败只影响后续上下文增强，由调用方决定只记日志、不中断识别。
    pub async fn flush_outgoing(&mut self) -> Result<()> {
        let mut messages = self.conn.backend.take_outgoing();
        if messages.is_empty() {
            return Ok(());
        }
        let mut iter = messages.drain(..);
        while let Some(msg) = iter.next() {
            // 用克隆发送：失败时要把这一帧连同后面的帧一起放回队列，下次重试；
            // 否则一帧丢失就永远记成"已发送"，本次会话后续上下文不再更新。
            if let Err(e) = self.conn.send(msg.clone(), "发送上下文更新").await {
                let mut rest = vec![msg];
                rest.extend(iter);
                rest.extend(self.conn.backend.take_outgoing());
                self.conn.backend.restore_outgoing(rest);
                return Err(e);
            }
        }
        self.conn.backend.confirm_outgoing();
        Ok(())
    }

    /// 最终交付文本：已定稿部分 + 还没定稿的尾部。
    ///
    /// 必须把未定稿的尾部也算进去：实时输入已经把这段字打进了目标程序，
    /// 若这里只返回已定稿部分，收尾对账时反而会把用户看到的字删掉。
    pub fn take_result(&self) -> String {
        self.state.display_text().trim().to_string()
    }
}

/// 往已有文本后面接一段：英文单词/句子之间补空格，中文直接接，空串跳过。
fn append_piece(out: &mut String, piece: &str) {
    if piece.is_empty() {
        return;
    }
    if needs_latin_space(out, piece) {
        out.push(' ');
    }
    out.push_str(piece);
}

/// 合并已定稿文本与未定稿尾部（去掉首尾空白）；仅测试用来核对空格/裁边规则，
/// 正式收尾统一走 [`AsrClient::take_result`]（按句子编号排序，能处理先后句交叉到达）。
#[cfg(test)]
pub fn merge_result(final_text: &str, partial_text: &str) -> String {
    if partial_text.is_empty() {
        final_text.trim().to_string()
    } else if final_text.is_empty() {
        partial_text.trim().to_string()
    } else {
        let mut merged = final_text.to_string();
        if needs_latin_space(&merged, partial_text) {
            merged.push(' ');
        }
        merged.push_str(partial_text);
        merged.trim().to_string()
    }
}

/// 英文单词/句子之间被服务商拆成多段后，拼接时补一个空格；中文之间不加。
/// 服务商会把每段首尾空白 trim 掉，所以英文两句直接 push_str 会粘成
/// `Hello.How are you?`，这里在公共累积层统一修掉（千问/腾讯每句一段、
/// 豆包按句定稿、未定稿尾巴都走这一处）。
fn needs_latin_space(left: &str, right: &str) -> bool {
    let Some(last) = left.chars().last() else {
        return false;
    };
    let Some(first) = right.chars().next() else {
        return false;
    };
    // 拉丁字母（含 é、ü 等带重音的常用拉丁字符）与 ASCII 数字算词内字符；
    // 不能直接用 is_alphanumeric()，否则中文/日文也会被当拉丁词，中文间会凭空加空格。
    let latin_word = |c: char| {
        c.is_ascii_alphanumeric() || (c.is_alphabetic() && ('\u{00C0}'..='\u{024F}').contains(&c))
    };
    // 左句末尾：词内字符，或闭合标点/引号/百分号（He said "Hi." / 100%）
    let left_word = latin_word(last)
        || matches!(
            last,
            '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '%' | '"' | '\'' | '”' | '’'
        );
    // 右句开头：词内字符，或开引号/括号（"Then / (World)）
    let right_word = latin_word(first) || matches!(first, '"' | '\'' | '“' | '‘' | '(' | '[' | '{');
    left_word && right_word
}

async fn forward_frames(mut stream: SplitStream<Ws>, tx: Sender<Message>) {
    // 通道满时用 await 反压而不是丢帧：服务端的定稿/错误/结束帧若被丢掉，
    // 会话可能白等到超时或漏掉末尾几个字。反压最多让读取任务短暂等一下消费者，
    // 通道仍有界、内存不会无上限增长；接收端退出时 send 返回错误自然收工。
    while let Some(item) = stream.next().await {
        match item {
            Ok(msg) => {
                if tx.send(msg).await.is_err() {
                    break;
                }
            }
            Err(e) => {
                crate::log::log(format!("WebSocket 读取结束：{e}"));
                break;
            }
        }
    }
}

fn build_backend(cfg: &Config, recent_newest_first: &[String]) -> Backend {
    match cfg.provider {
        Provider::Qwen => Backend::Qwen(qwen::Qwen::new(
            &cfg.qwen,
            &cfg.options,
            recent_newest_first,
        )),
        Provider::Doubao => Backend::Doubao(doubao::Doubao::new(&cfg.doubao, &cfg.options)),
        Provider::Tencent => Backend::Tencent(
            tencent::Tencent::new(&cfg.tencent, &cfg.options)
                .expect("腾讯实时后端构造只初始化状态，凭据校验在 request_spec 里"),
        ),
    }
}

/// 词表解析：用英文/中文逗号分隔（兼容旧配置里的换行），去首尾空格、去空项。
/// 个人词典（千问 vocabulary + context、豆包 corpus.context 热词、腾讯 hotword_list）和敏感词
/// 共用这一份解析，保证所有词表行为一致。
pub fn hotword_list(s: &str) -> Vec<String> {
    s.split([',', '，', '\n', '\r'])
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// 各家接口地址与鉴权请求头（地址写死在 config.rs）
pub fn request_spec(cfg: &Config) -> Result<(String, Vec<(String, String)>)> {
    match cfg.provider {
        Provider::Qwen => Ok((
            // 去首尾空白：粘贴地址时很容易带上空格或换行，校验会放行，建连却会失败。
            // 3.1/通用模型走 base_url，4.0 流式版走 base_url_v4。
            cfg.qwen.active_url().trim().to_string(),
            vec![(
                "Authorization".to_string(),
                format!("Bearer {}", cfg.qwen.api_key.trim()),
            )],
        )),
        Provider::Doubao => Ok((
            crate::config::DOUBAO_URL_REALTIME.to_string(),
            vec![(
                "X-Api-Key".to_string(),
                cfg.doubao.api_key.trim().to_string(),
            )],
        )),
        // 腾讯实时接口的握手参数与签名全在 URL 里，不需要额外的鉴权请求头。
        Provider::Tencent => Ok((tencent::signed_url(&cfg.tencent, &cfg.options)?, vec![])),
    }
}

/// i16 PCM → 小端字节流
pub fn pcm_bytes(pcm: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pcm.len() * 2);
    for s in pcm {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归测试：走一遍真实的 TLS 连接路径（故意用无效 Key）。
    /// 期望得到「明确的错误」，而不是 panic —— 之前 rustls 缺少加密后端时
    /// 会在这里 panic，那时的 release 配置是 `panic = "abort"`，表现为点测试
    /// 按钮直接闪退（现在已改为 `unwind` + panic hook，见 `Cargo.toml`）。
    #[tokio::test]
    async fn connect_with_invalid_key_returns_error_instead_of_crashing() {
        let mut cfg = Config::default();
        cfg.qwen.api_key = "sk-invalid-for-test".into();
        let result = AsrClient::connect(&cfg, &[]).await;
        assert!(result.is_err(), "无效 Key 必须返回错误而不是 panic / 成功");
        let msg = format!("{:#}", result.err().unwrap());
        assert!(!msg.is_empty());
    }

    /// 同一进程内多次建连必须复用同一份 TLS ClientConfig（含根证书与默认会话票据缓存），
    /// 不在每次语音输入时重建；这里只检查配置对象复用，不发起任何网络请求。
    #[test]
    fn tls_client_config_is_reused_across_connections() {
        let first = shared_tls_client_config();
        let second = shared_tls_client_config();
        assert!(
            Arc::ptr_eq(&first, &second),
            "TLS ClientConfig 必须复用同一实例"
        );
        match Connector::Rustls(shared_tls_client_config()) {
            Connector::Rustls(config) => assert!(Arc::ptr_eq(&config, &first)),
            _ => panic!("应构造 rustls Connector"),
        }
    }

    /// 收尾文本不能丢掉「还没定稿的尾部」：实时输入已经把它打进目标程序了，
    /// 少了它，收尾对账会把用户看到的字删掉。
    #[test]
    fn merge_result_keeps_unfinalized_tail() {
        assert_eq!(merge_result("已经说完。", ""), "已经说完。");
        assert_eq!(merge_result("", "还在这句"), "还在这句");
        assert_eq!(merge_result("第一句。", "还在这句"), "第一句。还在这句");
        assert_eq!(merge_result("  有空白  ", ""), "有空白");
        assert_eq!(
            merge_result("Hello.", "How are you?"),
            "Hello. How are you?",
            "英文句子拼接要有空格，不能粘成 Hello.How"
        );
    }

    /// 英文句子 / 英文预览与中文混排：拉丁字母边界补一个空格，中文之间保持原样；
    /// 同一句修订（同号替换）后再次拼接仍要保留空格。
    #[test]
    fn latin_sentence_boundaries_get_a_space_when_joined() {
        let mut t = Transcript::default();
        t.absorb(text(Kind::Final, "Hello world.", Some(1)));
        t.absorb(text(Kind::Final, "How are you?", Some(2)));
        assert_eq!(t.display_text(), "Hello world. How are you?");

        // 同号修订替换后，边界空格不能丢或多出来
        let mut revised = Transcript::default();
        revised.absorb(text(Kind::Final, "Hello.", Some(1)));
        revised.absorb(text(Kind::Final, "How are you", Some(2)));
        revised.absorb(text(Kind::Final, "How are you?", Some(2)));
        assert_eq!(revised.final_text, "Hello. How are you?");

        // 定稿 + 未定稿预览之间同样要空格
        let mut live = Transcript::default();
        live.absorb(text(Kind::Final, "First.", Some(1)));
        live.absorb(text(Kind::Partial, "Second", Some(2)));
        assert_eq!(live.display_text(), "First. Second");

        // 中文仍直接拼接，不凭空加空格
        let mut zh = Transcript::default();
        zh.absorb(text(Kind::Final, "第一句。", Some(1)));
        zh.absorb(text(Kind::Final, "第二句。", Some(2)));
        assert_eq!(zh.display_text(), "第一句。第二句。");
    }

    /// 回归：英文句子以引号/百分号等结尾、下一句以引号/括号开头，或含重音拉丁字母时，
    /// 也要像正常英文一样补一个空格，不能粘成 `"Hi."Then`。
    #[test]
    fn latin_spacing_handles_quotes_percent_and_accented_letters() {
        assert_eq!(
            merge_result("He said \"Hi.\"", "Then left."),
            "He said \"Hi.\" Then left."
        );
        assert_eq!(
            merge_result("He said “Hi.”", "Then left."),
            "He said “Hi.” Then left."
        );
        assert_eq!(merge_result("100%", "Ready."), "100% Ready.");
        assert_eq!(merge_result("Café", "au lait"), "Café au lait");
        assert_eq!(merge_result("\"Hi.\"", "\"Bye.\""), "\"Hi.\" \"Bye.\"");
        assert_eq!(merge_result("Hello.", "(World)"), "Hello. (World)");
        // 中文和英文直接相邻仍按原有规则处理：中文结尾不加空格
        assert_eq!(merge_result("你好。", "Hello."), "你好。Hello.");
    }

    /// 回归（结束标记与文本同包时 `done` 不置位 → 松手后白等 8 秒超时）：
    /// 腾讯和豆包都会把「最后一包」和「最后一句的文本」放进同一个包里。
    /// 解析层已经把这件事说清楚了，累积这一层不能把它吞掉。
    #[test]
    fn transcript_marks_done_when_a_text_packet_also_finishes() {
        let mut t = Transcript::default();
        let shown = t.absorb(Parsed::Text {
            kind: Kind::Final,
            text: "你好".into(),
            finished: true,
            id: None,
        });
        assert_eq!(shown.unwrap().1, "你好", "文本不能被结束标记吞掉");
        assert!(t.done, "带结束标记的文本包必须结束会话，否则只能白等到超时");
    }

    /// 普通文本包不能提前结束会话（否则后面的句子全丢）
    #[test]
    fn transcript_keeps_going_without_the_finish_flag() {
        let mut t = Transcript::default();
        t.absorb(Parsed::Text {
            kind: Kind::Final,
            text: "你好".into(),
            finished: false,
            id: None,
        });
        assert!(!t.done);
        assert_eq!(t.display_text(), "你好");
    }

    /// 服务端报错也必须结束会话，并把原因留给界面
    #[test]
    fn transcript_records_server_errors() {
        let mut t = Transcript::default();
        assert!(t.absorb(Parsed::Error("鉴权失败".into())).is_none());
        assert!(t.done);
        assert_eq!(t.last_error.as_deref(), Some("鉴权失败"));
    }

    /// 可恢复警告只记原因，不结束会话；随后到达的文本仍正常累积。
    #[test]
    fn transcript_records_warning_without_finishing() {
        let mut t = Transcript::default();
        assert!(t.absorb(Parsed::Warning("单个音频包无效".into())).is_none());
        assert!(!t.done, "可恢复警告不能结束会话");
        assert_eq!(t.last_error.as_deref(), Some("单个音频包无效"));
        t.absorb(text(Kind::Final, "后面的话还在。", Some(1)));
        assert!(!t.done);
        assert_eq!(t.display_text(), "后面的话还在。");
    }

    fn text(kind: Kind, s: &str, id: Option<i64>) -> Parsed {
        Parsed::Text {
            kind,
            text: s.into(),
            finished: false,
            id,
        }
    }

    /// 回归（"说话时会多打一份字"）：服务端把**同一句**的定稿又报了一次。
    /// 无条件 `push_str` 会把它接在后面，主人屏幕上就是同一句出现两遍。
    /// 有 `sentence_id` 时必须替换上一次那段，而不是再追加一段。
    #[test]
    fn repeated_final_for_the_same_sentence_replaces_instead_of_appending() {
        let mut t = Transcript::default();
        t.absorb(text(Kind::Final, "今天天气不错。", Some(1)));
        assert_eq!(t.final_text, "今天天气不错。");

        t.absorb(text(Kind::Final, "今天天气不错。", Some(1)));
        assert_eq!(
            t.final_text, "今天天气不错。",
            "同一句的定稿被重复上报时不能又追加一遍（这就是「多打一份字」）"
        );

        // 内容被修正时同样只留最新的一份
        t.absorb(text(Kind::Final, "今天天气不错呀。", Some(1)));
        assert_eq!(t.final_text, "今天天气不错呀。");
    }

    /// 回归（同上）：句子**已经定稿**之后，又迟到的来一条这句的"中间结果"。
    /// 收下它，`display_text` 就会在定稿那句后面再把中间结果拼一遍 ——
    /// 实时输入开着时那段就会被打进目标程序。
    #[test]
    fn late_partial_after_a_final_is_dropped() {
        let mut t = Transcript::default();
        t.absorb(text(Kind::Partial, "今天天气不错", Some(1)));
        t.absorb(text(Kind::Final, "今天天气不错。", Some(1)));
        assert_eq!(t.display_text(), "今天天气不错。");

        assert!(
            t.absorb(text(Kind::Partial, "今天天气不错", Some(1)))
                .is_none(),
            "定稿之后的迟到中间结果必须丢掉，且不该回报给界面"
        );
        assert_eq!(
            t.display_text(),
            "今天天气不错。",
            "迟到的中间结果被收下就会打出一份重复的字"
        );
    }

    /// 新句照常往后拼：幂等不能把正常的连续说话吃掉
    #[test]
    fn newer_sentences_still_append() {
        let mut t = Transcript::default();
        t.absorb(text(Kind::Final, "第一句。", Some(1)));
        t.absorb(text(Kind::Final, "第二句。", Some(2)));
        t.absorb(text(Kind::Partial, "第三句说了一半", Some(3)));
        assert_eq!(t.display_text(), "第一句。第二句。第三句说了一半");
    }

    /// 较早的句子再次上报同一定稿（重复包）：内容没变，不能重复追加。
    #[test]
    fn final_for_a_older_sentence_is_dropped() {
        let mut t = Transcript::default();
        t.absorb(text(Kind::Final, "第一句。", Some(1)));
        t.absorb(text(Kind::Final, "第二句。", Some(2)));
        assert!(t.absorb(text(Kind::Final, "第一句。", Some(1))).is_none());
        assert_eq!(t.final_text, "第一句。第二句。");
    }

    /// 服务端并发分句时，后一句定稿可能先到；按编号保存后，
    /// 前一句的定稿晚到也要插回前面，不能丢字或乱序。
    #[test]
    fn out_of_order_finals_and_interleaved_partials_keep_sentence_order() {
        let mut t = Transcript::default();
        t.absorb(text(Kind::Partial, "前句临时", Some(1)));
        t.absorb(text(Kind::Partial, "后句临时", Some(2)));
        assert_eq!(t.display_text(), "前句临时后句临时");

        // 后句先定稿：只清后句预览，前句预览保留
        t.absorb(text(Kind::Final, "后句定稿。", Some(2)));
        assert_eq!(t.display_text(), "前句临时后句定稿。");
        // 前句临时结果继续修正
        t.absorb(text(Kind::Partial, "前句修正", Some(1)));
        assert_eq!(t.display_text(), "前句修正后句定稿。");
        // 前句定稿晚到：插回前面
        t.absorb(text(Kind::Final, "前句定稿。", Some(1)));
        assert_eq!(t.display_text(), "前句定稿。后句定稿。");
        assert_eq!(t.final_text, "前句定稿。后句定稿。");
        // 重复后句定稿原地覆盖不追加
        assert!(t.absorb(text(Kind::Final, "后句定稿。", Some(2))).is_none());
        assert_eq!(t.display_text(), "前句定稿。后句定稿。");
        // 较早句子的修订是原地更新，而不是永久忽略
        assert!(t.absorb(text(Kind::Final, "前句修订。", Some(1))).is_some());
        assert_eq!(t.display_text(), "前句修订。后句定稿。");
    }

    /// 同一个编号又来了一条定稿（"第二句" → "第二句。"）：替换掉上一段，
    /// 而不是留下「第二句第二句。」
    #[test]
    fn same_id_that_is_a_revision_replaces_the_previous_part() {
        let mut t = Transcript::default();
        t.absorb(text(Kind::Final, "第一句。", Some(1)));
        t.absorb(text(Kind::Final, "第二句", Some(2)));
        t.absorb(text(Kind::Final, "第二句。", Some(2)));
        assert_eq!(t.final_text, "第一句。第二句。");
    }

    /// 没有句子编号（豆包/腾讯）时保持原来的"无条件追加"，不能把行为改坏
    #[test]
    fn text_without_ids_keeps_appending() {
        let mut t = Transcript::default();
        t.absorb(text(Kind::Final, "你好。", None));
        t.absorb(text(Kind::Final, "你好。", None));
        assert_eq!(t.final_text, "你好。你好。");
    }

    /// 个人词典改用英文逗号分隔；旧配置里的换行、中文逗号也要兼容，
    /// 不能因为升级就丢掉老用户填的词。
    #[test]
    fn hotword_list_splits_on_english_commas_and_old_newlines() {
        assert_eq!(
            hotword_list(" 宝可梦 , 张三丰,BBVoxi, ,"),
            vec!["宝可梦", "张三丰", "BBVoxi"]
        );
        assert_eq!(hotword_list("旧词一\n旧词二\n\n"), vec!["旧词一", "旧词二"]);
        assert_eq!(hotword_list("逗号一，逗号二"), vec!["逗号一", "逗号二"]);
        assert!(hotword_list("  ,， \n").is_empty());
    }

    /// 敏感词也用逗号分隔（和主人口头要求一致），同时兼容旧配置里的换行。
    #[test]
    fn sensitive_words_also_split_on_commas_and_old_newlines() {
        assert_eq!(
            hotword_list("密码, 身份证，手机号 ,"),
            vec!["密码", "身份证", "手机号"]
        );
        assert_eq!(hotword_list("旧词一\n旧词二\n\n"), vec!["旧词一", "旧词二"]);
    }

    /// 腾讯走 WebSocket 实时接口：缺凭据时 connect 必须在连网前就报错；
    /// 三项凭据齐全时 request_spec 生成签名地址（无额外请求头），
    /// 后端要等收到 code=0 的握手确认才就绪。此测试不发真实网络请求。
    #[tokio::test]
    async fn tencent_connect_requires_credentials_before_any_network() {
        let mut cfg = Config {
            provider: Provider::Tencent,
            ..Config::default()
        };
        let err = AsrClient::connect(&cfg, &[])
            .await
            .err()
            .expect("空凭据必须在开始录音前报错");
        assert!(
            format!("{err:#}").contains("AppID"),
            "错误要说清缺 AppID：{err:#}"
        );

        cfg.tencent = crate::config::TencentConfig {
            app_id: "1259223000".into(),
            secret_id: "AKIDtest".into(),
            secret_key: "secret-test".into(),
            ..Default::default()
        };
        let (url, headers) = request_spec(&cfg).expect("三项凭据齐全应能生成签名地址");
        assert!(url.starts_with("wss://asr.cloud.tencent.com/asr/v2/1259223000?"));
        assert!(url.contains("engine_model_type=Hy-ASR"));
        assert!(url.contains("signature="));
        assert!(headers.is_empty(), "腾讯鉴权在 URL 里，不该多带请求头");

        let mut backend = build_backend(&cfg, &[]);
        assert!(!backend.ready(), "还没握手确认时不能提前发音频");
        let ack = tokio_tungstenite::tungstenite::Message::text(
            r#"{"code":0,"message":"success","voice_id":"v1"}"#,
        );
        assert!(matches!(backend.parse(ack), Parsed::Ignored));
        assert!(backend.ready(), "收到 code=0 握手确认后必须就绪");
    }

    /// 豆包新版实时接口：固定新地址、请求头只带 X-Api-Key（不再带旧资源 ID），
    /// 且必须等收到 session.created 才算就绪。
    #[test]
    fn doubao_request_spec_uses_new_realtime_endpoint_and_waits_for_session_created() {
        let cfg = Config {
            provider: Provider::Doubao,
            doubao: crate::config::DoubaoConfig {
                api_key: "  sk-doubao-test  ".into(),
                resource_id: "vol.legacy-ignored".into(),
                delay: crate::config::DoubaoDelay::Low,
            },
            ..Config::default()
        };
        let (url, headers) = request_spec(&cfg).expect("豆包请求规格应能生成");
        assert_eq!(url, crate::config::DOUBAO_URL_REALTIME);
        assert_eq!(
            headers,
            vec![("X-Api-Key".to_string(), "sk-doubao-test".to_string())],
            "新接口只带 X-Api-Key，旧资源 ID 和连接 ID 都不再发送"
        );

        let mut backend = build_backend(&cfg, &[]);
        assert!(!backend.ready(), "会话创建确认前不能发音频");
        assert!(matches!(
            backend.parse(tokio_tungstenite::tungstenite::Message::text(
                r#"{"type":"session.created","session":{"id":"s1"}}"#
            )),
            Parsed::Ignored
        ));
        assert!(backend.ready(), "收到 session.created 后必须就绪");
    }

    // —— Close 帧回执竞态的真实 WebSocket 测试 ——
    // 用本地 TcpListener + tokio-tungstenite 服务端跑真实握手与帧收发；
    // 客户端用与正式链路相同的 split/有界通道/forward_frames 组装 WsConn。

    /// 用真实本地 WebSocket 连接组装一台与正式链路同构的 AsrClient。
    async fn connect_test_client(addr: std::net::SocketAddr) -> AsrClient {
        let url = format!("ws://{addr}/");
        let (ws, _) = connect_async(url.as_str())
            .await
            .expect("连接本地测试 WebSocket 失败");
        let (sink, stream) = ws.split();
        let (tx, msgs) = channel(MSG_CHANNEL_CAPACITY);
        let reader = tokio::spawn(forward_frames(stream, tx));
        let cfg = Config {
            provider: Provider::Qwen,
            ..Config::default()
        };
        AsrClient {
            conn: WsConn {
                sink,
                msgs,
                reader,
                backend: build_backend(&cfg, &[]),
                pending_close: None,
                peer_closed: false,
            },
            state: Transcript::default(),
        }
    }

    /// 起一个真实本地 WebSocket 服务端：握手后等 `send_gate` 再发 `pre_close`
    /// 与 `close_frame`，通知 `close_sent` 后等 `drain_gate` 才开始读取（用于
    /// 先灌满客户端写缓冲让回执挂起），返回是否在限时内读到客户端回发的 Close。
    async fn spawn_close_server(
        pre_close: Vec<Message>,
        close_frame: Message,
    ) -> (
        std::net::SocketAddr,
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<bool>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("绑定本地测试端口失败");
        let addr = listener.local_addr().expect("读取本地测试端口失败");
        let (send_gate_tx, send_gate_rx) = tokio::sync::oneshot::channel::<()>();
        let (close_sent_tx, close_sent_rx) = tokio::sync::oneshot::channel::<()>();
        let (drain_gate_tx, drain_gate_rx) = tokio::sync::oneshot::channel::<()>();
        let handle = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("测试服务端未接到连接");
            let mut server = tokio_tungstenite::accept_async(tcp)
                .await
                .expect("测试服务端 WS 握手失败");
            let _ = send_gate_rx.await;
            for frame in pre_close {
                server.send(frame).await.expect("服务端发送识别帧失败");
            }
            server
                .send(close_frame)
                .await
                .expect("服务端发送 Close 帧失败");
            let _ = close_sent_tx.send(());
            let _ = drain_gate_rx.await;
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    match server.next().await {
                        Some(Ok(Message::Close(_))) => return true,
                        Some(Ok(_)) => continue,
                        Some(Err(_)) | None => return false,
                    }
                }
            })
            .await
            .unwrap_or(false)
        });
        (addr, send_gate_tx, close_sent_rx, drain_gate_tx, handle)
    }

    fn qwen_result_frame(text: &str, id: i64, sentence_end: bool) -> Message {
        Message::text(
            serde_json::json!({
                "header": {"event": "result-generated"},
                "payload": {"output": {"sentence": {
                    "text": text,
                    "sentence_end": sentence_end,
                    "sentence_id": id
                }}}
            })
            .to_string(),
        )
    }

    fn close_frame(code: CloseCode, reason: &str) -> Message {
        Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        }))
    }

    /// 灌满客户端 TCP 写缓冲（此时服务端不读），让后续 Close 回执 flush
    /// 真正挂起在 Pending，从而能稳定复现「回执发送期间 recv future 被取消」。
    async fn fill_client_send_buffer(client: &mut AsrClient) {
        let chunk = Message::binary(vec![0u8; 32 * 1024]);
        for _ in 0..512 {
            let sent = tokio::time::timeout(
                Duration::from_millis(30),
                client.conn.sink.send(chunk.clone()),
            )
            .await;
            if sent.is_err() {
                return;
            }
        }
        panic!("客户端写缓冲未能在预期次数内灌满，无法复现回执挂起");
    }

    /// 真实 WebSocket 生命周期：正常 Partial/Final 接收不受影响；收到正常
    /// Close 帧后回执发回服务端，Transcript 置 done 且无错误，结果完整。
    #[tokio::test]
    async fn close_frame_is_acknowledged_and_marks_transcript_done() {
        let (addr, send_gate, _close_sent, drain_gate, server) = spawn_close_server(
            vec![
                qwen_result_frame("今天天气", 1, false),
                qwen_result_frame("今天天气不错。", 1, true),
            ],
            close_frame(CloseCode::Normal, "done"),
        )
        .await;
        let _ = send_gate.send(());
        let _ = drain_gate.send(());
        let mut client = connect_test_client(addr).await;

        let partial = tokio::time::timeout(Duration::from_secs(5), client.recv())
            .await
            .expect("等待中间结果超时")
            .expect("连接意外结束");
        assert_eq!(
            client.handle(partial),
            Some((Kind::Partial, "今天天气".to_string()))
        );
        assert!(!client.state.done);

        let final_msg = tokio::time::timeout(Duration::from_secs(5), client.recv())
            .await
            .expect("等待定稿超时")
            .expect("连接意外结束");
        assert_eq!(
            client.handle(final_msg),
            Some((Kind::Final, "今天天气不错。".to_string()))
        );
        assert!(!client.state.done);

        let close = tokio::time::timeout(Duration::from_secs(5), client.recv())
            .await
            .expect("等待 Close 帧超时")
            .expect("连接意外结束");
        assert!(
            matches!(close, Message::Close(_)),
            "应当收到服务端 Close 帧"
        );
        assert!(client.conn.peer_closed, "收到 Close 必须标记不可复用");
        assert!(client.handle(close).is_none());
        assert!(client.state.done, "收到 Close 后会话必须结束");
        assert!(client.state.last_error.is_none());
        assert!(
            client.conn.backend.task_finished_at().is_none(),
            "仅收到 Close 未收到 task-finished，不能记录正常结束时间"
        );
        assert_eq!(client.take_result(), "今天天气不错。");
        assert!(
            tokio::time::timeout(Duration::from_secs(5), server)
                .await
                .expect("等待服务端确认回执超时")
                .expect("服务端任务异常结束"),
            "服务端必须收到客户端回发的 Close 应答"
        );
    }

    /// 异常关闭码仍按原有协议报错并结束会话，回执同样要发回服务端。
    #[tokio::test]
    async fn abnormal_close_frame_keeps_error_semantics_and_is_acknowledged() {
        let (addr, send_gate, _close_sent, drain_gate, server) =
            spawn_close_server(vec![], close_frame(CloseCode::Policy, "quota exceeded")).await;
        let _ = send_gate.send(());
        let _ = drain_gate.send(());
        let mut client = connect_test_client(addr).await;

        let close = tokio::time::timeout(Duration::from_secs(5), client.recv())
            .await
            .expect("等待 Close 帧超时")
            .expect("连接意外结束");
        assert!(matches!(close, Message::Close(_)));
        assert!(client.conn.peer_closed, "异常 Close 同样必须标记不可复用");
        assert!(client.conn.prepare_for_reuse().is_err());
        assert!(
            client.conn.backend.task_finished_at().is_none(),
            "异常结束路径没有 task-finished，不能记录正常结束时间"
        );
        assert!(client.handle(close).is_none());
        assert!(client.state.done);
        let err = client
            .state
            .last_error
            .as_deref()
            .expect("异常关闭码必须留下错误原因");
        assert!(err.contains("策略拒绝"), "应给出关闭码含义：{err}");
        assert!(err.contains("quota exceeded"), "应带上服务端原因：{err}");
        assert!(
            tokio::time::timeout(Duration::from_secs(5), server)
                .await
                .expect("等待服务端确认回执超时")
                .expect("服务端任务异常结束"),
            "异常关闭的 Close 回应答也必须完成"
        );
    }

    /// 复现复核报告里的竞态：Close 帧已从队列取出、回执 flush 被写缓冲堵住时，
    /// session 主循环的 pending_live 分支抢占并取消 recv future。
    /// 修复后：Close 帧不丢、会话未被提前判结束、下次 recv 补发回执并完成 ack，
    /// 随后 Close 正常更新 done / 结果文本。
    #[tokio::test]
    async fn pending_live_cancellation_during_close_ack_keeps_close_and_completes_ack() {
        let (addr, send_gate, close_sent, drain_gate, server) = spawn_close_server(
            vec![qwen_result_frame("已经识别的话", 1, false)],
            close_frame(CloseCode::Normal, "done"),
        )
        .await;
        let mut client = connect_test_client(addr).await;
        fill_client_send_buffer(&mut client).await;
        let _ = send_gate.send(());
        tokio::time::timeout(Duration::from_secs(5), close_sent)
            .await
            .expect("等待服务端发出 Close 超时")
            .expect("close_sent 通道关闭");
        // 留出时间让读线程把 Partial 与 Close 依次送进 msgs 通道
        tokio::time::sleep(Duration::from_millis(40)).await;

        // 先收中间结果并攒进 pending_live（对应 session 收到 Partial 后的状态）
        let partial = tokio::time::timeout(Duration::from_secs(5), client.recv())
            .await
            .expect("等待 Partial 超时")
            .expect("连接意外结束");
        let (_, shown) = client.handle(partial).expect("Partial 应有显示文本");
        let mut pending_live = Some(shown);
        assert!(!client.state.done);

        // 模拟 session 主循环：recv 分支排在 pending_live 分支前；recv 取到
        // Close 后卡在回执 flush（Pending），随后 ready 分支被选中并取消 recv。
        let mut got_close = false;
        tokio::select! {
            biased;
            msg = client.recv() => {
                if let Some(msg) = msg {
                    got_close = matches!(msg, Message::Close(_));
                    let _ = client.handle(msg);
                }
            }
            _ = std::future::ready(()), if pending_live.is_some() => {
                pending_live = None; // 等价于 session 的 flush_pending_live
            }
        }
        assert!(!got_close, "回执被写缓冲堵住时 recv 不应提前返回 Close");
        assert_eq!(pending_live, None, "pending_live 分支应正常完成显隐");
        assert!(
            client.conn.pending_close.is_some(),
            "取消发生时 recv 必须已取出 Close 并停在回执阶段"
        );
        assert!(!client.state.done, "Close 尚未交付给会话，不能提前置 done");

        // 服务端开始读取、写缓冲腾空：下次 recv 先补发取消时未完成的回执，
        // 再把暂存的 Close 交给会话，done 与结果文本照常更新。
        let _ = drain_gate.send(());
        let close = tokio::time::timeout(Duration::from_secs(5), client.recv())
            .await
            .expect("补发回执并取回 Close 超时")
            .expect("连接意外结束");
        assert!(
            matches!(close, Message::Close(_)),
            "被取消后 Close 帧仍必须交给会话"
        );
        assert!(client.handle(close).is_none());
        assert!(client.state.done, "Close 帧必须正确更新会话结束状态");
        assert!(client.state.last_error.is_none());
        assert_eq!(client.take_result(), "已经识别的话");
        assert!(
            tokio::time::timeout(Duration::from_secs(5), server)
                .await
                .expect("等待服务端确认回执超时")
                .expect("服务端任务异常结束"),
            "被取消过的回执最终仍要发到服务端"
        );
    }

    /// 回执被写缓冲堵住期间，session 的 biased select 里命令分支（Stop / Cancel）
    /// 必须优先且及时返回，不能被 Close 回执处理无限拖住；被取消的 recv 仍保留
    /// Close 帧与待补发回执，放行后还能正常完成。
    #[tokio::test]
    async fn stop_and_cancel_are_not_delayed_by_pending_close_ack() {
        for command in ["Stop", "Cancel"] {
            let (addr, send_gate, close_sent, drain_gate, server) =
                spawn_close_server(vec![], close_frame(CloseCode::Normal, "done")).await;
            let mut client = connect_test_client(addr).await;
            fill_client_send_buffer(&mut client).await;
            let _ = send_gate.send(());
            tokio::time::timeout(Duration::from_secs(5), close_sent)
                .await
                .expect("等待服务端发出 Close 超时")
                .expect("close_sent 通道关闭");
            tokio::time::sleep(Duration::from_millis(40)).await;

            let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<&'static str>();
            let sender = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(30)).await;
                let _ = cmd_tx.send(command);
            });
            let started = std::time::Instant::now();
            // 与 session 主循环相同的 biased 顺序：控制指令优先于 client.recv()
            let picked = tokio::time::timeout(Duration::from_secs(1), async {
                tokio::select! {
                    biased;
                    cmd = cmd_rx.recv() => cmd,
                    msg = client.recv() => {
                        let _ = msg;
                        None
                    }
                }
            })
            .await
            .expect("Stop/Cancel 被 Close 回执处理拖住，超过 1 秒仍未响应");
            assert_eq!(picked, Some(command), "命令分支应优先于正在等回执的 recv");
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "{command} 响应耗时过长：{:?}",
                started.elapsed()
            );
            assert!(
                client.conn.pending_close.is_some(),
                "recv 应在回执阶段被取消并保留 Close 帧"
            );
            let _ = sender.await;

            // 放行服务端：后续 recv 仍能补发回执并交付 Close，不会无限等待
            let _ = drain_gate.send(());
            let close = tokio::time::timeout(Duration::from_secs(5), client.recv())
                .await
                .expect("补发回执超时")
                .expect("连接意外结束");
            assert!(matches!(close, Message::Close(_)));
            assert!(
                tokio::time::timeout(Duration::from_secs(5), server)
                    .await
                    .expect("等待服务端确认回执超时")
                    .expect("服务端任务异常结束"),
                "{command} 场景下回执也必须最终发到服务端"
            );
        }
    }

    /// 本地 Mock 千问 WebSocket：同一条连接串行处理两轮
    /// run-task → task-started → result-generated → finish-task → task-finished，
    /// 返回收到的两个 task_id。
    async fn spawn_qwen_serial_reuse_server(
        rounds: usize,
    ) -> (
        std::net::SocketAddr,
        tokio::sync::oneshot::Receiver<Vec<String>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("绑定本地测试端口失败");
        let addr = listener.local_addr().expect("读取本地测试端口失败");
        let (ids_tx, ids_rx) = tokio::sync::oneshot::channel();
        let handle = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("Mock 服务端未接到连接");
            let mut ws = tokio_tungstenite::accept_async(tcp)
                .await
                .expect("Mock 服务端 WS 握手失败");
            let texts = ["第一轮", "第二轮"];
            let mut task_ids: Vec<String> = Vec::new();
            for text in texts.into_iter().take(rounds) {
                let task_id = loop {
                    let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
                        .await
                        .expect("等待 run-task 超时")
                        .expect("连接提前结束")
                        .expect("读取帧失败");
                    if let Message::Text(text) = msg {
                        let v: serde_json::Value =
                            serde_json::from_str(&text).expect("run-task 非法 JSON");
                        if v["header"]["action"] == "run-task" {
                            break v["header"]["task_id"]
                                .as_str()
                                .expect("task_id 应为字符串")
                                .to_string();
                        }
                    }
                };
                assert!(
                    !task_ids.contains(&task_id),
                    "同一连接的新任务必须使用新的 task_id"
                );
                task_ids.push(task_id.clone());
                ws.send(Message::text(format!(
                    r#"{{"header":{{"event":"task-started","task_id":"{task_id}"}},"payload":{{}}}}"#
                )))
                .await
                .expect("发送 task-started 失败");
                ws.send(Message::text(format!(
                    r#"{{"header":{{"event":"result-generated","task_id":"{task_id}"}},"payload":{{"output":{{"sentence":{{"text":"{text}","sentence_end":true,"sentence_id":1}}}}}}}}"#
                )))
                .await
                .expect("发送 result-generated 失败");
                loop {
                    let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
                        .await
                        .expect("等待 finish-task 超时")
                        .expect("连接提前结束")
                        .expect("读取帧失败");
                    if let Message::Text(text) = msg {
                        let v: serde_json::Value =
                            serde_json::from_str(&text).expect("finish-task 非法 JSON");
                        if v["header"]["action"] == "finish-task" {
                            assert_eq!(v["header"]["task_id"], task_id.as_str());
                            break;
                        }
                    }
                }
                ws.send(Message::text(format!(
                    r#"{{"header":{{"event":"task-finished","task_id":"{task_id}"}},"payload":{{}}}}"#
                )))
                .await
                .expect("发送 task-finished 失败");
            }
            let _ = ids_tx.send(task_ids);
            // 等客户端主动关闭，避免服务端先关影响复用测试。
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                while let Some(Ok(msg)) = ws.next().await {
                    if matches!(msg, Message::Close(_)) {
                        break;
                    }
                }
            })
            .await;
        });
        (addr, ids_rx, handle)
    }

    /// 千问协议允许同一条 WebSocket 在 task-finished 后串行启动新任务（新 task_id）：
    /// 复用后不重新建连、新 Transcript 状态独立、不携带上一轮文本。
    #[tokio::test]
    async fn qwen_reuses_one_websocket_for_serial_tasks_with_fresh_state() {
        let (addr, ids_rx, server) = spawn_qwen_serial_reuse_server(2).await;
        let mut cfg = Config {
            provider: Provider::Qwen,
            ..Config::default()
        };
        cfg.qwen.base_url = format!("ws://{addr}");
        cfg.qwen.api_key = "sk-local-reuse-test".into();

        let mut first = AsrClient::connect(&cfg, &[]).await.expect("首次连接应成功");
        first.finish().await.expect("第一轮结束指令");
        while !first.state.done {
            let msg = tokio::time::timeout(Duration::from_secs(3), first.recv())
                .await
                .expect("等待第一轮 task-finished 超时")
                .expect("连接意外关闭");
            let _ = first.handle(msg);
        }
        assert_eq!(first.take_result(), "第一轮");
        let task_finished_at = first
            .conn
            .backend
            .task_finished_at()
            .expect("收到 task-finished 必须记录实际结束时间");
        let slot = match first.into_reusable_qwen(&cfg) {
            QwenReuse::Reusable(slot) => slot,
            QwenReuse::Close(_) => panic!("正常完成的千问连接应可复用"),
        };
        assert_eq!(
            slot.idle_since, task_finished_at,
            "复用空闲计时必须从实际 task-finished 到达时刻开始"
        );
        let now = slot.idle_since;
        assert!(slot.is_usable_at(&cfg, now), "同配置下应可复用");
        assert!(
            !slot.is_usable_at(&cfg, now + QWEN_REUSE_IDLE_TIMEOUT),
            "超过空闲复用窗口必须丢弃连接"
        );
        let mut changed_key = cfg.clone();
        changed_key.qwen.api_key = "sk-other".into();
        assert!(
            !slot.is_usable_at(&changed_key, now),
            "API Key 变化时不能复用旧连接"
        );
        let mut changed_provider = cfg.clone();
        changed_provider.provider = Provider::Doubao;
        assert!(
            !slot.is_usable_at(&changed_provider, now),
            "切换服务商后不能复用千问连接"
        );

        let mut second = AsrClient::connect_reusing(&cfg, &[], Some(slot))
            .await
            .expect("复用已有千问连接应成功");
        assert!(!second.state.done, "新任务结束状态必须重新开始");
        assert_eq!(second.take_result(), "", "上一轮文本不得带入新任务");
        second.finish().await.expect("第二轮结束指令");
        while !second.state.done {
            let msg = tokio::time::timeout(Duration::from_secs(3), second.recv())
                .await
                .expect("等待第二轮 task-finished 超时")
                .expect("连接意外关闭");
            let _ = second.handle(msg);
        }
        assert_eq!(second.take_result(), "第二轮");
        let _ = second.close().await;
        let task_ids = tokio::time::timeout(Duration::from_secs(3), ids_rx)
            .await
            .expect("等待 Mock 服务端 task_id 超时")
            .expect("Mock 服务端提前结束");
        assert_eq!(task_ids.len(), 2);
        assert_ne!(task_ids[0], task_ids[1], "每轮任务必须使用新的 task_id");
        tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .expect("等待 Mock 服务端退出超时")
            .expect("Mock 服务端任务异常");
    }

    /// 插件处理等耗时导致从实际 task-finished 到保留逻辑已满 45 秒：
    /// 必须直接丢弃旧连接（走 Close 收尾），不能放入复用槽位。
    #[tokio::test]
    async fn qwen_reuse_discards_connection_expired_since_task_finished() {
        let (addr, ids_rx, server) = spawn_qwen_serial_reuse_server(1).await;
        let mut cfg = Config {
            provider: Provider::Qwen,
            ..Config::default()
        };
        cfg.qwen.base_url = format!("ws://{addr}");
        cfg.qwen.api_key = "sk-local-expire-test".into();
        let mut client = AsrClient::connect(&cfg, &[]).await.expect("首次连接应成功");
        client.finish().await.expect("结束指令");
        while !client.state.done {
            let msg = tokio::time::timeout(Duration::from_secs(3), client.recv())
                .await
                .expect("等待 task-finished 超时")
                .expect("连接意外关闭");
            let _ = client.handle(msg);
        }
        let finished_at = client
            .conn
            .backend
            .task_finished_at()
            .expect("必须记录 task-finished 时间");
        // 模拟插件处理耗时达到 45 秒，不实际 sleep。
        match client.into_reusable_qwen_at(&cfg, finished_at + QWEN_REUSE_IDLE_TIMEOUT) {
            QwenReuse::Close(mut client) => {
                let _ = client.close().await;
            }
            QwenReuse::Reusable(_) => panic!("自 task-finished 起已满 45 秒的连接不能复用"),
        }
        let ids = tokio::time::timeout(Duration::from_secs(3), ids_rx)
            .await
            .expect("等待服务端 task_id 超时")
            .expect("服务端提前结束");
        assert_eq!(ids.len(), 1);
        tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .expect("等待 Mock 服务端退出超时")
            .expect("Mock 服务端任务异常");
    }

    /// 服务端发送 Close 帧结束会话后：peer_closed 永久置位，即使没有残留队列，
    /// prepare_for_reuse/into_reusable_qwen 也必须拒绝复用。
    #[tokio::test]
    async fn qwen_connection_that_received_close_is_never_reusable() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("绑定本地测试端口失败");
        let addr = listener.local_addr().expect("读取本地测试端口失败");
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("未接到连接");
            let mut ws = tokio_tungstenite::accept_async(tcp)
                .await
                .expect("WS 握手失败");
            ws.send(Message::Close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "".into(),
            })))
            .await
            .expect("发送 Close 失败");
            let _ = ws.next().await;
        });

        let mut client = connect_test_client(addr).await;
        let msg = tokio::time::timeout(Duration::from_secs(3), client.recv())
            .await
            .expect("等待 Close 超时")
            .expect("连接意外结束");
        assert!(matches!(msg, Message::Close(_)));
        assert!(client.conn.peer_closed, "收到 Close 必须立即标记不可复用");
        assert!(
            client.conn.prepare_for_reuse().is_err(),
            "已收到对端 Close 的连接禁止复用"
        );
        let _ = client.handle(msg);
        assert!(client.conn.backend.task_finished_at().is_none());
        let cfg = Config {
            provider: Provider::Qwen,
            ..Config::default()
        };
        match client.into_reusable_qwen(&cfg) {
            QwenReuse::Close(_) => {}
            QwenReuse::Reusable(_) => panic!("收到 Close 的连接绝不能进入复用槽位"),
        }
        let _ = tokio::time::timeout(Duration::from_secs(3), server).await;
    }

    /// 3.1 两个模型绑定 base_url，4.0 流式版绑定独立的 base_url_v4；
    /// request_spec 与连接复用身份都必须跟随当前模型切换。
    #[test]
    fn qwen_request_spec_and_reuse_identity_follow_active_model_url() {
        let mut cfg = Config {
            provider: Provider::Qwen,
            ..Config::default()
        };
        cfg.qwen.api_key = "sk-test".into();
        let ws4 = "wss://ws-example.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference";
        cfg.qwen.base_url_v4 = format!("  {ws4}  ");

        // 3.1 streaming 与 message 都使用 base_url
        for m in [
            "qwen-audio-3.1-asr-flash-streaming",
            "qwen-audio-3.1-asr-flash-message",
        ] {
            cfg.qwen.model = m.into();
            let (url, headers) = request_spec(&cfg).unwrap();
            assert_eq!(url, crate::config::QWEN_URL);
            assert_eq!(headers[0].1, "Bearer sk-test");
        }
        let id_31 = QwenIdentity::from_config(&cfg);
        let mut cfg_v4_changed = cfg.clone();
        cfg_v4_changed.qwen.base_url_v4 =
            "wss://other.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference".into();
        assert!(
            id_31 == QwenIdentity::from_config(&cfg_v4_changed),
            "改动 4.0 地址不影响 3.1 的连接复用身份"
        );

        // 切到 4.0 流式版：使用 base_url_v4 且去首尾空白；身份与 3.1 不同
        cfg.qwen.model = "qwen-audio-4-asr-streaming".into();
        let (url4, _) = request_spec(&cfg).unwrap();
        assert_eq!(url4, ws4);
        assert!(id_31 != QwenIdentity::from_config(&cfg));
        assert!(
            QwenIdentity::from_config(&cfg)
                != QwenIdentity::from_config(&Config {
                    qwen: crate::config::QwenConfig {
                        model: "qwen-audio-4-asr-streaming".into(),
                        base_url_v4: "wss://other.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference"
                            .into(),
                        ..cfg.qwen.clone()
                    },
                    ..cfg.clone()
                }),
            "改动 4.0 地址必须让旧 4.0 连接复用失效"
        );
    }
}
