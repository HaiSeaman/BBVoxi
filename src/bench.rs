//! 性能基准与压力测试（只在 `cargo test` 下编译，手动用 `--ignored --nocapture` 跑）。
//!
//! 运行方式（Release 构建，数字才有比较意义）：
//! - `cargo test --release bench_ -- --ignored --nocapture --test-threads=1`
//! - 真实 SendInput 基准会创建一个前台测试窗口，必须在本机桌面会话里手动跑。
//!
//! 输出统一用 `BENCH ...` 前缀，供优化前后对比直接引用。

use std::time::{Duration, Instant};

use crate::asr::{Kind, Parsed, Transcript};
use crate::injector::test_sink;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VK_BACK, VK_RETURN, VK_TAB,
};

/// 把纳秒样本排序后取 P50 / P95（最近秩法，样本少也稳定）。
fn percentiles_us(samples: &mut [u64]) -> (f64, f64) {
    samples.sort_unstable();
    let pick = |p: usize| -> f64 {
        if samples.is_empty() {
            0.0
        } else {
            let idx = (samples.len() - 1) * p / 100;
            samples[idx] as f64 / 1000.0
        }
    };
    (pick(50), pick(95))
}

fn time_ns(f: impl FnOnce()) -> u64 {
    let t0 = Instant::now();
    f();
    u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

// ───────────────────────────── 真实 SendInput 批大小对比 ─────────────────────────────

const WARMUP_REPS: usize = 2;
const MEASURED_REPS: usize = 10;
const BATCH_SIZES: [usize; 3] = [16, 32, 64];
const _: () = assert!(MEASURED_REPS >= 10);

/// 三组批大小共用同一批文本，确保长度都足够跨多个批次。
fn batch_scenarios() -> Vec<(&'static str, String)> {
    vec![
        (
            "en_digits",
            "Hello BBVoxi 2026 test 12345 67890. ".repeat(5),
        ),
        (
            "chinese",
            "今天天气不错我们开始测试语音输入速度。".repeat(8),
        ),
        ("emoji", "🙂🚀🎉✨🔥".repeat(14)),
        ("rare", "𠮷𠀀𠀁𠀂𠀃".repeat(14)),
        (
            "mixed_long",
            "BBVoxi 语音识别 2026 测试 English mixed 12345。".repeat(6),
        ),
    ]
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct MetricStats {
    avg: f64,
    median: f64,
    min: f64,
    max: f64,
}

fn summarize(samples: &mut [f64]) -> MetricStats {
    if samples.is_empty() {
        return MetricStats::default();
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let len = samples.len();
    let avg = samples.iter().sum::<f64>() / len as f64;
    let median = if len % 2 == 1 {
        samples[len / 2]
    } else {
        (samples[len / 2 - 1] + samples[len / 2]) / 2.0
    };
    MetricStats {
        avg,
        median,
        min: samples[0],
        max: samples[len - 1],
    }
}

fn units_per_sec(units: usize, total_ms: f64) -> f64 {
    if total_ms > 0.0 {
        units as f64 * 1000.0 / total_ms
    } else {
        0.0
    }
}

fn received_matches(expected: &[u16], actual: &[u16]) -> bool {
    expected == actual
}

#[derive(Debug, Clone, Copy)]
struct RunRecord {
    calls: usize,
    api_ms: f64,
    total_ms: f64,
    throughput: f64,
}

#[derive(Debug, Clone, Copy, Default)]
struct RunCounters {
    partial: usize,
    failed: usize,
    invalid: usize,
}

impl RunCounters {
    fn record_abort(&mut self, abort: &RunAbort) {
        if abort.partial {
            self.partial += 1;
        }
        if abort.failed {
            self.failed += 1;
        }
        if abort.invalid {
            self.invalid += 1;
        }
    }
}

#[derive(Debug, Clone)]
struct RunAbort {
    partial: bool,
    failed: bool,
    invalid: bool,
    reason: String,
}

impl RunAbort {
    fn invalid(reason: impl Into<String>) -> Self {
        Self {
            partial: false,
            failed: false,
            invalid: true,
            reason: reason.into(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct BatchStats {
    batch_units: usize,
    reps: usize,
    calls: MetricStats,
    api_ms: MetricStats,
    total_ms: MetricStats,
    throughput: MetricStats,
    partial: usize,
    failed: usize,
    invalid: usize,
}

fn aggregate_runs(batch_units: usize, runs: &[RunRecord], counters: RunCounters) -> BatchStats {
    let mut calls: Vec<f64> = runs.iter().map(|run| run.calls as f64).collect();
    let mut api_times: Vec<f64> = runs.iter().map(|run| run.api_ms).collect();
    let mut total_times: Vec<f64> = runs.iter().map(|run| run.total_ms).collect();
    let mut throughputs: Vec<f64> = runs.iter().map(|run| run.throughput).collect();
    BatchStats {
        batch_units,
        reps: runs.len(),
        calls: summarize(&mut calls),
        api_ms: summarize(&mut api_times),
        total_ms: summarize(&mut total_times),
        throughput: summarize(&mut throughputs),
        partial: counters.partial,
        failed: counters.failed,
        invalid: counters.invalid,
    }
}

// ───────────────────────────── 文字差异计算 ─────────────────────────────

#[test]
#[ignore]
fn bench_diff_scenarios() {
    let short_sent = "今天天气";
    let short_desired = "今天天气不错";
    // ~800 字的长文本
    let long_sent = "这是一段比较长的中文识别文本用于测量长文本下的差异计算性能，".repeat(25);
    let long_append = format!("{long_sent}再加一句。");
    let tail_fix = {
        let chars: Vec<char> = long_sent.chars().collect();
        let mut s: String = chars[..chars.len() - 4].iter().collect();
        s.push_str("修改后的结尾");
        s
    };
    let mid_fix = {
        let mut s = long_sent.clone();
        let cut = s.char_indices().nth(300).unwrap().0;
        s.replace_range(cut..cut + 3, "替换");
        s
    };
    let crlf_sent = "第一行\r\n第二行内容";
    let crlf_desired = "第一行\n第二行内容，改好了。";
    let ascii_sent = "the quick brown fox jumps over the lazy dog. ".repeat(20);
    let ascii_desired = format!("{ascii_sent}and keeps running.");

    let scenarios: Vec<(&str, &str, &str)> = vec![
        ("short_append", short_sent, short_desired),
        ("long_append", &long_sent, &long_append),
        ("long_tail_fix", &long_sent, &tail_fix),
        ("long_mid_fix", &long_sent, &mid_fix),
        ("crlf", crlf_sent, crlf_desired),
        ("ascii_long_append", &ascii_sent, &ascii_desired),
    ];
    let iters = 20_000usize;
    for (name, sent, desired) in scenarios {
        for _ in 0..100 {
            std::hint::black_box(crate::typer::diff(sent, desired));
        }
        let (_, allocs, bytes) =
            crate::test_alloc::measure(|| std::hint::black_box(crate::typer::diff(sent, desired)));
        let mut samples = Vec::with_capacity(iters);
        for _ in 0..iters {
            samples.push(time_ns(|| {
                std::hint::black_box(crate::typer::diff(sent, desired));
            }));
        }
        let (p50, p95) = percentiles_us(&mut samples);
        println!(
            "BENCH diff {name}: sent_chars={} desired_chars={} p50={p50:.3}us p95={p95:.3}us allocs={allocs} bytes={bytes}",
            sent.chars().count(),
            desired.chars().count()
        );
    }
}

// ───────────────────────────── ASR 文本累积 ─────────────────────────────

fn text_parsed(kind: Kind, text: &str, id: Option<i64>) -> Parsed {
    Parsed::Text {
        kind,
        text: text.to_string(),
        finished: false,
        id,
    }
}

/// 基准里需要把同一串消息重复喂很多遍；`Parsed` 正式类型不带 Clone，这里只复制用到的变体。
fn clone_parsed(p: &Parsed) -> Parsed {
    match p {
        Parsed::Text {
            kind,
            text,
            finished,
            id,
        } => Parsed::Text {
            kind: *kind,
            text: text.clone(),
            finished: *finished,
            id: *id,
        },
        Parsed::Finished => Parsed::Finished,
        Parsed::Warning(s) => Parsed::Warning(s.clone()),
        Parsed::Error(s) => Parsed::Error(s.clone()),
        Parsed::Ignored => Parsed::Ignored,
    }
}

fn short_sequence() -> Vec<Parsed> {
    vec![
        text_parsed(Kind::Partial, "今天", Some(1)),
        text_parsed(Kind::Partial, "今天天气", Some(1)),
        text_parsed(Kind::Partial, "今天天气不错", Some(1)),
        text_parsed(Kind::Final, "今天天气不错。", Some(1)),
    ]
}

fn long_sequence() -> Vec<Parsed> {
    let mut out = Vec::new();
    for i in 1..=30i64 {
        let sentence = format!("第{i}句是一段连续语音识别出来的文字内容用来模拟长文本。");
        let chars: Vec<char> = sentence.chars().collect();
        for k in 1..=4 {
            let upto = chars.len() * k / 5;
            let partial: String = chars[..upto].iter().collect();
            out.push(text_parsed(Kind::Partial, &partial, Some(i)));
        }
        out.push(text_parsed(Kind::Final, &sentence, Some(i)));
    }
    out
}

fn corrections_sequence() -> Vec<Parsed> {
    let mut out = Vec::new();
    let base: Vec<char> = "今天天气很好我们一起去公园散步吧顺便买点水果回来"
        .chars()
        .collect();
    for round in 0..24usize {
        let mut v = base.clone();
        // 每轮都改写一个靠前/中间位置的字，制造真实的退格重打（频繁修正场景）
        let pos = (round * 5) % (base.len() - 4);
        v[pos] = ['天', '气', '好', '去', '买', '果'][round % 6];
        let mut s: String = v.into_iter().collect();
        s.push_str(&format!("第{round}轮"));
        out.push(text_parsed(Kind::Partial, &s, Some(1)));
    }
    out.push(text_parsed(
        Kind::Final,
        "今天天气很好，我们一起去公园散步吧，顺便买点水果回来。",
        Some(1),
    ));
    out
}

fn interleaved_sequence() -> Vec<Parsed> {
    // 两句交叉到达：后一句中间结果先回来，前一句晚定稿，验证顺序稳定与频繁替换
    let mut out = Vec::new();
    for round in 0..12usize {
        let a = format!("前一句还在说第{round}个字");
        let b = format!("后一句已经开始第{round}个字");
        out.push(text_parsed(Kind::Partial, &a, Some(1)));
        out.push(text_parsed(Kind::Partial, &b, Some(2)));
    }
    out.push(text_parsed(Kind::Final, "前一句说完了。", Some(1)));
    out.push(text_parsed(Kind::Partial, "后一句继续修订", Some(2)));
    out.push(text_parsed(Kind::Final, "后一句也说完了。", Some(2)));
    out
}

#[test]
#[ignore]
fn bench_transcript_scenarios() {
    let scenarios: Vec<(&str, Vec<Parsed>)> = vec![
        ("short", short_sequence()),
        ("long", long_sequence()),
        ("frequent_corrections", corrections_sequence()),
        ("interleaved", interleaved_sequence()),
    ];
    let repeats = 200usize;
    for (name, seq) in scenarios {
        let mut max_chars = 0usize;
        let mut total_alloc = 0u64;
        let mut total_bytes = 0u64;
        let mut total_msgs = 0u64;
        let mut t0 = Transcript::default();
        for parsed in seq.iter().map(clone_parsed) {
            let _ = t0.absorb(parsed);
            max_chars = max_chars.max(t0.display_text().chars().count());
        }
        let mut samples = Vec::with_capacity(seq.len() * repeats);
        for _ in 0..repeats {
            let mut t = Transcript::default();
            for parsed in seq.iter().map(clone_parsed) {
                let (ns, a, b) = crate::test_alloc::measure(|| {
                    time_ns(|| {
                        std::hint::black_box(t.absorb(parsed));
                    })
                });
                total_alloc += a;
                total_bytes += b;
                total_msgs += 1;
                samples.push(ns);
            }
        }
        let (p50, p95) = percentiles_us(&mut samples);
        let msgs = total_msgs.max(1) as f64;
        println!(
            "BENCH transcript {name}: msgs={} max_chars={max_chars} p50={p50:.3}us p95={p95:.3}us allocs/msg={:.1} bytes/msg={:.1}",
            seq.len(),
            total_alloc as f64 / msgs,
            total_bytes as f64 / msgs
        );
    }
}

// ───────────────────────────── 完整上屏链路 ─────────────────────────────

/// 把注入事件按"按 UTF-16 编码单元编辑"的目标程序模型回放成最终文本。
/// 返回 (最终文本, 退格事件数, 字符事件数)。
fn replay_events(events: &[INPUT]) -> (String, usize, usize) {
    let mut units: Vec<u16> = Vec::new();
    let mut backs = 0usize;
    let mut typed = 0usize;
    for ev in events {
        let ki = unsafe { ev.Anonymous.ki };
        if ki.dwFlags.0 & KEYEVENTF_KEYUP.0 != 0 {
            continue;
        }
        if ki.dwFlags.0 & KEYEVENTF_UNICODE.0 != 0 {
            units.push(ki.wScan);
            typed += 1;
        } else if ki.wVk == VK_BACK {
            units.pop();
            backs += 1;
        } else if ki.wVk == VK_RETURN {
            units.push(b'\n' as u16);
            typed += 1;
        } else if ki.wVk == VK_TAB {
            units.push(b'\t' as u16);
            typed += 1;
        }
    }
    (String::from_utf16_lossy(&units), backs, typed)
}

fn live_scenarios() -> Vec<(&'static str, Vec<String>)> {
    // 短文本：几次中间结果逐步变长 + 定稿标点
    let short: Vec<String> = ["今天", "今天天气", "今天天气不错", "今天天气不错。"]
        .into_iter()
        .map(String::from)
        .collect();
    // 长文本：每次追加约 25 字，总计约 750 字，中途夹两次修正
    let mut long = Vec::new();
    let mut acc = String::new();
    for i in 0..30 {
        acc.push_str(&format!("第{i}段连续语音识别的内容用于测量长文本上屏性能。"));
        long.push(acc.clone());
        if i % 10 == 9 {
            long.push(format!("{acc}（已修正）"));
        }
    }
    long.push(format!("{acc}。"));
    // 频繁修正：每步都在句尾/中间改字，触发退格重打
    let mut frequent = Vec::new();
    let base: Vec<char> = "今天天气很好我们一起去公园散步吧顺便买点水果回来"
        .chars()
        .collect();
    for round in 0..24usize {
        let mut v = base.clone();
        let pos = (round * 5) % (v.len() - 4);
        v[pos] = ['天', '气', '好', '去', '买', '果'][round % 6];
        let mut s: String = v.into_iter().collect();
        s.push_str(&format!("第{round}轮"));
        frequent.push(s);
    }
    frequent.push("今天天气很好，我们一起去公园散步吧，顺便买点水果回来。".to_string());
    // 多语言/生僻字/emoji/组合字符
    let multilingual: Vec<String> = [
        "Hello",
        "Hello 世界",
        "Hello 世界 𠮷",
        "Hello 世界 𠮷🙂",
        "Hello 世界 𠮷🙂 e\u{0301}",
        "Hello 世界 𠮷🙂 e\u{0301} こんにちは",
        "Hello 世界 𠮷🙂 e\u{0301} こんにちは 안녕하세요",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    vec![
        ("short", short),
        ("long", long),
        ("frequent_corrections", frequent),
        ("multilingual", multilingual),
    ]
}

#[test]
#[ignore]
fn bench_live_typer_scenarios() {
    use crate::typer::LiveTyper;
    let _guard = test_sink::install();
    for (name, desired_steps) in live_scenarios() {
        test_sink::clear();
        let mut t = LiveTyper::new(true, Some(100));
        let mut total_alloc = 0u64;
        let mut total_bytes = 0u64;
        let mut samples = Vec::with_capacity(desired_steps.len());
        for step in &desired_steps {
            let (_, a, b) = crate::test_alloc::measure(|| {
                let t0 = Instant::now();
                t.sync(step, Some(100)).expect("测试注入不应失败");
                samples.push(u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX));
            });
            total_alloc += a;
            total_bytes += b;
        }
        let final_text = desired_steps.last().expect("场景不能为空").clone();
        t.finish(&final_text, Some(100)).expect("收尾不应失败");
        let events = test_sink::take().expect("已安装测试接收端");
        let (replayed, backs, typed) = replay_events(&events);
        assert_eq!(
            replayed, final_text,
            "{name} 场景回放结果与期望文本不一致（可能漏字/重复/退格错位）"
        );
        let (p50, p95) = percentiles_us(&mut samples);
        let n = desired_steps.len() as f64;
        println!(
            "BENCH typer {name}: steps={} final_chars={} backspaces={backs} typed_units={typed} events={} p50={p50:.1}us p95={p95:.1}us allocs/step={:.1} bytes/step={:.1}",
            desired_steps.len(),
            final_text.chars().count(),
            events.len(),
            total_alloc as f64 / n,
            total_bytes as f64 / n
        );
    }
}

// ───────────────────────────── 真实 SendInput 基准 ─────────────────────────────

#[cfg(windows)]
mod real_send_input {
    use super::*;
    use std::sync::{mpsc, Mutex};
    use windows::core::w;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow,
        GetMessageW, GetWindowThreadProcessId, PostMessageW, PostQuitMessage, RegisterClassExW,
        SetForegroundWindow, ShowWindow, TranslateMessage, UnregisterClassW, MSG, SW_SHOW,
        WM_CHAR, WM_CLOSE, WNDCLASSEXW, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    static RECEIVED: Mutex<Vec<u16>> = Mutex::new(Vec::new());

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_CHAR => {
                RECEIVED
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(wparam.0 as u16);
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    struct WindowThread {
        hwnd: isize,
        join: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for WindowThread {
        fn drop(&mut self) {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.hwnd as *mut _)),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }

    fn spawn_window() -> Option<WindowThread> {
        let (tx, rx) = mpsc::channel::<Result<isize, String>>();
        let join = std::thread::spawn(move || unsafe {
            let module = match GetModuleHandleW(None) {
                Ok(m) => m,
                Err(e) => {
                    let _ = tx.send(Err(format!("GetModuleHandleW: {e}")));
                    return;
                }
            };
            let hinstance = HINSTANCE(module.0);
            let class_name = w!("BBVoxiBenchWnd");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinstance,
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!("BBVoxiBench"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                60,
                60,
                420,
                220,
                None,
                None,
                Some(hinstance),
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    let _ = tx.send(Err(format!("CreateWindowExW: {e}")));
                    return;
                }
            };
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = tx.send(Ok(hwnd.0 as isize));
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = UnregisterClassW(class_name, Some(hinstance));
        });
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(hwnd)) => Some(WindowThread {
                hwnd,
                join: Some(join),
            }),
            Ok(Err(e)) => {
                println!("BENCH sendinput 跳过：{e}");
                None
            }
            Err(_) => {
                println!("BENCH sendinput 跳过：创建测试窗口超时");
                None
            }
        }
    }

    fn force_foreground(hwnd: isize) -> bool {
        unsafe {
            let target = HWND(hwnd as *mut _);
            let fg = GetForegroundWindow();
            let fg_tid = GetWindowThreadProcessId(fg, None);
            let cur_tid = GetCurrentThreadId();
            let attached = AttachThreadInput(cur_tid, fg_tid, true).as_bool();
            let _ = ShowWindow(target, SW_SHOW);
            let _ = SetForegroundWindow(target);
            if attached {
                let _ = AttachThreadInput(cur_tid, fg_tid, false);
            }
            GetForegroundWindow() == target
        }
    }

    fn clear_received() {
        RECEIVED.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    fn received_units() -> Vec<u16> {
        RECEIVED.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn is_foreground(hwnd: isize) -> bool {
        unsafe { GetForegroundWindow() == HWND(hwnd as *mut _) }
    }

    /// 保存测试开始前的前台窗口，结束时（含提前 return/panic 展开）尽力恢复。
    struct ForegroundRestore(HWND);

    impl Drop for ForegroundRestore {
        fn drop(&mut self) {
            unsafe {
                if !self.0.is_invalid() {
                    let _ = SetForegroundWindow(self.0);
                }
            }
        }
    }

    fn received_len() -> usize {
        RECEIVED.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    fn wait_received(expected: usize) -> bool {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if received_len() >= expected {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }

    /// 真实 `SendInput` 吞吐基准：注入到本基准自己创建的前台窗口并核对收到的字符。
    /// 只在本机交互桌面手动运行；如果抢不到前台就跳过，绝不往别的窗口打字。
    pub fn run() {
        let Some(win) = spawn_window() else {
            return;
        };
        if !force_foreground(win.hwnd) {
            println!("BENCH sendinput 跳过：无法把测试窗口切到前台（请在本机桌面交互会话运行）");
            return;
        }
        let short: String = "今天天气不错我们开始测试语音输入速度。".chars().take(12).collect();
        let medium: String = "这是一段用于测量注入速度的中文文本，包含标点符号和English words mixed in. "
            .repeat(2);
        let long: String = "这是一段很长的中文识别结果用于测量批量注入性能，包含标点符号与English words。"
            .repeat(10);
        let cases: Vec<(&str, String)> = vec![("short12", short), ("medium", medium), ("long", long)];
        for (name, text) in cases {
            let expected = crate::injector::typeable_units(&text);
            let reps = if expected > 300 { 3 } else { 8 };
            let mut totals = Vec::new();
            let mut api_times = Vec::new();
            for _ in 0..reps {
                if !force_foreground(win.hwnd) {
                    println!("BENCH sendinput 跳过：测试窗口失去前台");
                    return;
                }
                clear_received();
                std::thread::sleep(Duration::from_millis(5));
                let t0 = Instant::now();
                let out = crate::injector::type_text(&text);
                let api_elapsed = t0.elapsed();
                assert!(out.is_complete(expected), "注入应全部提交成功：{out:?}");
                let ok = wait_received(expected);
                let total = t0.elapsed();
                if !ok {
                    println!(
                        "BENCH sendinput {name} 跳过：收到 {} / {expected} 个编码单元（窗口可能失去焦点）",
                        received_len()
                    );
                    return;
                }
                totals.push(total.as_secs_f64() * 1000.0);
                api_times.push(api_elapsed.as_secs_f64() * 1000.0);
            }
            totals.sort_by(|a, b| a.partial_cmp(b).unwrap());
            api_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let mid = totals.len() / 2;
            let api_mid = api_times.len() / 2;
            println!(
                "BENCH sendinput {name}: units={expected} reps={reps} api_p50={:.3}ms total_p50={:.3}ms (min {:.3}ms max {:.3}ms)",
                api_times[api_mid], totals[mid], totals[0], totals[totals.len() - 1]
            );
        }
        // 退格基准（只注入到自己的窗口；目标窗口没有文本，收到 VK_BACK 不会影响别处）
        if force_foreground(win.hwnd) {
            let mut samples = Vec::new();
            for _ in 0..8 {
                let t0 = Instant::now();
                let r = crate::injector::backspace(100);
                samples.push(t0.elapsed().as_secs_f64() * 1000.0);
                if let Err(e) = r {
                    println!("BENCH sendinput backspace 失败：{e:?}");
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            if !samples.is_empty() {
                samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
                println!(
                    "BENCH sendinput backspace100: p50={:.3}ms min={:.3}ms",
                    samples[samples.len() / 2],
                    samples[0]
                );
            }
        }
    }

    /// 单轮真实注入：每批 SendInput 之前检查前台窗口；任何焦点丢失、失败、部分提交、
    /// 接收超时或内容不一致都会立即返回错误并停止后续发送。
    fn run_single(
        win: &WindowThread,
        text: &str,
        expected_units: &[u16],
        batch_units: usize,
    ) -> Result<RunRecord, RunAbort> {
        if !force_foreground(win.hwnd) {
            return Err(RunAbort::invalid("无法把测试窗口切到前台"));
        }
        clear_received();
        let mut calls = 0usize;
        let mut focus_lost = false;
        let t0 = Instant::now();
        let out =
            crate::injector::type_text_with_batch_for_bench(text, batch_units, |buf, units, h| {
                if !is_foreground(win.hwnd) {
                    focus_lost = true;
                    return Err(anyhow::anyhow!("前台窗口已变化，中止后续批次"));
                }
                calls += 1;
                crate::injector::flush_batch_for_bench(buf, units, h)
            });
        let api_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let expected_len = expected_units.len();
        if focus_lost {
            return Err(RunAbort::invalid(format!(
                "发送中途焦点丢失（已尝试 {calls} 批，committed={}/{expected_len}）",
                out.committed
            )));
        }
        if let Some(err) = &out.error {
            return Err(RunAbort {
                partial: out.committed < expected_len,
                failed: true,
                invalid: false,
                reason: format!(
                    "SendInput 失败（committed={}/{expected_len}，calls={calls}）：{err:#}",
                    out.committed
                ),
            });
        }
        if out.committed < expected_len {
            return Err(RunAbort {
                partial: true,
                failed: false,
                invalid: false,
                reason: format!(
                    "部分提交：committed={}/{expected_len}（calls={calls}）",
                    out.committed
                ),
            });
        }
        if !wait_received(expected_len) {
            return Err(RunAbort::invalid(format!(
                "接收端超时：收到 {}/{} 个 UTF-16 单元",
                received_len(),
                expected_len
            )));
        }
        let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let received = received_units();
        if !received_matches(expected_units, &received) {
            return Err(RunAbort::invalid(format!(
                "接收内容不一致：期望 {expected_len} 个 UTF-16 单元，实际 {} 个",
                received.len()
            )));
        }
        Ok(RunRecord {
            calls,
            api_ms,
            total_ms,
            throughput: units_per_sec(expected_len, total_ms),
        })
    }

    /// 16/32/64 批大小真实 SendInput 对比基准。
    /// 只在用户确认的本地交互桌面环境手动运行；不自动启动。
    pub fn run_batch_sizes() {
        let previous = unsafe { GetForegroundWindow() };
        let _restore = ForegroundRestore(previous);
        let Some(win) = spawn_window() else {
            return;
        };
        if !force_foreground(win.hwnd) {
            println!("BENCH sendinput batch_sizes 跳过：无法把测试窗口切到前台");
            return;
        }
        let mut counters = RunCounters::default();
        for (name, text) in batch_scenarios() {
            let expected_units: Vec<u16> = text.encode_utf16().collect();
            if expected_units.len() != crate::injector::typeable_units(&text) {
                println!("BENCH sendinput batch_sizes 跳过：场景 {name} 含 \\r，无法按内容核对");
                return;
            }
            for round in 0..WARMUP_REPS {
                for offset in 0..BATCH_SIZES.len() {
                    let batch_units = BATCH_SIZES[(round + offset) % BATCH_SIZES.len()];
                    if let Err(abort) = run_single(&win, &text, &expected_units, batch_units) {
                        counters.record_abort(&abort);
                        println!(
                            "BENCH sendinput batch_sizes abort scenario={name} batch={batch_units} warmup_round={round} reason={} partial={} failed={} invalid={}",
                            abort.reason, counters.partial, counters.failed, counters.invalid
                        );
                        return;
                    }
                }
            }
            let mut runs: Vec<Vec<RunRecord>> = vec![Vec::new(); BATCH_SIZES.len()];
            for round in 0..MEASURED_REPS {
                for offset in 0..BATCH_SIZES.len() {
                    let idx = (round + offset) % BATCH_SIZES.len();
                    let batch_units = BATCH_SIZES[idx];
                    match run_single(&win, &text, &expected_units, batch_units) {
                        Ok(record) => runs[idx].push(record),
                        Err(abort) => {
                            counters.record_abort(&abort);
                            println!(
                                "BENCH sendinput batch_sizes abort scenario={name} batch={batch_units} round={round} reason={} partial={} failed={} invalid={}",
                                abort.reason, counters.partial, counters.failed, counters.invalid
                            );
                            return;
                        }
                    }
                }
            }
            for (idx, &batch_units) in BATCH_SIZES.iter().enumerate() {
                let stats = aggregate_runs(batch_units, &runs[idx], counters);
                println!(
                    "BENCH sendinput batch={} scenario={name} units={} warmup={WARMUP_REPS} reps={} calls_avg={:.2} calls_median={:.2} calls_min={:.2} calls_max={:.2} api_ms_avg={:.3} api_ms_median={:.3} api_ms_min={:.3} api_ms_max={:.3} total_ms_avg={:.3} total_ms_median={:.3} total_ms_min={:.3} total_ms_max={:.3} units_per_sec_avg={:.1} units_per_sec_median={:.1} units_per_sec_min={:.1} units_per_sec_max={:.1} partial={} failed={} invalid={}",
                    stats.batch_units,
                    expected_units.len(),
                    stats.reps,
                    stats.calls.avg,
                    stats.calls.median,
                    stats.calls.min,
                    stats.calls.max,
                    stats.api_ms.avg,
                    stats.api_ms.median,
                    stats.api_ms.min,
                    stats.api_ms.max,
                    stats.total_ms.avg,
                    stats.total_ms.median,
                    stats.total_ms.min,
                    stats.total_ms.max,
                    stats.throughput.avg,
                    stats.throughput.median,
                    stats.throughput.min,
                    stats.throughput.max,
                    stats.partial,
                    stats.failed,
                    stats.invalid
                );
            }
        }
    }
}

#[test]
#[ignore]
fn bench_real_sendinput() {
    #[cfg(windows)]
    real_send_input::run();
}

/// 16/32/64 批大小真实 SendInput 对比基准（手动运行，禁止自动执行）。
/// 会创建自己的测试窗口并真实调用 SendInput；只运行本测试：
/// `cargo test --release bench_real_sendinput_batch_sizes -- --ignored --nocapture --test-threads=1`
#[test]
#[ignore]
fn bench_real_sendinput_batch_sizes() {
    #[cfg(windows)]
    real_send_input::run_batch_sizes();
}

// ───────────────────────────── 压力与资源占用 ─────────────────────────────

/// 连续跑大量"识别 → 实时上屏"会话（含频繁修正），输出每次会话 CPU 时间与内存增量。
#[test]
#[ignore]
fn bench_stress_cpu_memory() {
    use crate::typer::LiveTyper;
    let _guard = test_sink::install();
    let sessions = 120usize;
    let warmup = 10usize;
    let run_one = |i: usize| {
        let mut t = Transcript::default();
        let mut typer = LiveTyper::new(true, Some(100));
        for s in 0..4usize {
            let id = s as i64 + 1;
            let base = format!("第{i}场第{s}句语音识别的模拟内容，用来制造连续上屏压力。");
            let chars: Vec<char> = base.chars().collect();
            for k in 1..=4 {
                let upto = chars.len() * k / 4;
                let mut text: String = chars[..upto].iter().collect();
                if k == 3 {
                    text.push('改');
                }
                let parsed = Parsed::Text {
                    kind: if k == 4 { Kind::Final } else { Kind::Partial },
                    text,
                    finished: false,
                    id: Some(id),
                };
                if let Some((_, shown)) = t.absorb(parsed) {
                    let _ = typer.sync(&shown, Some(100));
                }
            }
        }
        let final_text = t.display_text();
        let _ = typer.finish(&final_text, Some(100));
        test_sink::clear();
    };
    for i in 0..warmup {
        run_one(i);
    }
    #[cfg(windows)]
    let (cpu0, mem0) = {
        use crate::plugins::perf_probe::proc_stats;
        let pid = std::process::id();
        (
            proc_stats::cpu_time_of(pid).unwrap_or(0),
            proc_stats::self_mem(),
        )
    };
    let t0 = Instant::now();
    for i in warmup..warmup + sessions {
        run_one(i);
    }
    let wall = t0.elapsed();
    #[cfg(windows)]
    {
        use crate::plugins::perf_probe::proc_stats;
        let pid = std::process::id();
        let cpu1 = proc_stats::cpu_time_of(pid).unwrap_or(0);
        let mem1 = proc_stats::self_mem();
        // FILETIME 单位 100ns
        let cpu_secs = (cpu1.saturating_sub(cpu0)) as f64 / 1e7;
        println!(
            "BENCH stress: sessions={sessions} wall={:.2}ms/session cpu={:.3}ms/session mem_before_ws={}KB mem_after_ws={}KB mem_delta_ws={}KB private_delta={}KB",
            wall.as_secs_f64() * 1000.0 / sessions as f64,
            cpu_secs * 1000.0 / sessions as f64,
            mem0.working_set / 1024,
            mem1.working_set / 1024,
            (mem1.working_set as i64 - mem0.working_set as i64) / 1024,
            (mem1.private_bytes as i64 - mem0.private_bytes as i64) / 1024,
        );
    }
}

/// 单次超长录音（10 分钟级别：约 3000 次增量上屏、文本涨到约 6000 字）观察内存与耗时是否线性。
#[test]
#[ignore]
fn bench_long_recording_growth() {
    use crate::typer::LiveTyper;
    let _guard = test_sink::install();
    let steps = 3000usize;
    let mut acc = String::new();
    let mut typer = LiveTyper::new(true, Some(100));
    let mut transcript = Transcript::default();
    let mut samples = Vec::with_capacity(steps);
    let start_mem = {
        #[cfg(windows)]
        {
            crate::plugins::perf_probe::proc_stats::self_mem().private_bytes
        }
        #[cfg(not(windows))]
        {
            0u64
        }
    };
    for i in 0..steps {
        acc.push_str(if i % 6 == 5 {
            "。我们继续往下说。"
        } else {
            "字"
        });
        let parsed = Parsed::Text {
            kind: Kind::Partial,
            text: acc.clone(),
            finished: false,
            id: Some(1),
        };
        let t0 = Instant::now();
        if let Some((_, shown)) = transcript.absorb(parsed) {
            typer.sync(&shown, Some(100)).unwrap();
        }
        samples.push(u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX) / 1000);
    }
    let end_mem = {
        #[cfg(windows)]
        {
            crate::plugins::perf_probe::proc_stats::self_mem().private_bytes
        }
        #[cfg(not(windows))]
        {
            0u64
        }
    };
    let events = test_sink::take().expect("已安装测试接收端");
    let (replayed, backs, _) = replay_events(&events);
    assert_eq!(
        replayed, acc,
        "超长录音回放结果与最终期望文本不一致（漏字/重复/错位）"
    );
    let first_100: f64 = samples[..100].iter().sum::<u64>() as f64 / 100.0;
    let last_100: f64 = samples[steps - 100..].iter().sum::<u64>() as f64 / 100.0;
    let (p50, p95) = percentiles_us(&mut samples);
    println!(
        "BENCH long_recording: steps={steps} chars={} backspaces={backs} events={} p50={p50:.1}us p95={p95:.1}us first100_avg={first_100:.1}us last100_avg={last_100:.1}us private_mem_delta={}KB",
        acc.chars().count(),
        events.len(),
        (end_mem as i64 - start_mem as i64) / 1024
    );
}

// ───────────────────────────── 基准统计与安全辅助的普通单元测试 ─────────────────────────────
// 以下测试完全不调用 SendInput、不创建真实窗口，只验证统计与配置逻辑。

#[test]
fn bench_stats_summarize_handles_odd_even_and_empty() {
    let even = summarize(&mut [3.0, 1.0, 4.0, 2.0]);
    assert_eq!(even.avg, 2.5);
    assert_eq!(even.median, 2.5);
    assert_eq!(even.min, 1.0);
    assert_eq!(even.max, 4.0);

    let odd = summarize(&mut [30.0, 10.0, 20.0]);
    assert_eq!(odd.avg, 20.0);
    assert_eq!(odd.median, 20.0);
    assert_eq!(odd.min, 10.0);
    assert_eq!(odd.max, 30.0);

    assert_eq!(summarize(&mut []), MetricStats::default());
}

#[test]
fn bench_stats_throughput_and_aggregate_runs() {
    assert!((units_per_sec(1000, 500.0) - 2000.0).abs() < 1e-9);
    assert_eq!(units_per_sec(100, 0.0), 0.0);

    let runs = vec![
        RunRecord {
            calls: 2,
            api_ms: 10.0,
            total_ms: 20.0,
            throughput: 500.0,
        },
        RunRecord {
            calls: 4,
            api_ms: 30.0,
            total_ms: 40.0,
            throughput: 250.0,
        },
    ];
    let stats = aggregate_runs(
        16,
        &runs,
        RunCounters {
            partial: 1,
            failed: 2,
            invalid: 3,
        },
    );
    assert_eq!(stats.batch_units, 16);
    assert_eq!(stats.reps, 2);
    assert_eq!(stats.calls.avg, 3.0);
    assert_eq!(stats.calls.median, 3.0);
    assert_eq!(stats.calls.min, 2.0);
    assert_eq!(stats.calls.max, 4.0);
    assert_eq!(stats.api_ms.avg, 20.0);
    assert_eq!(stats.api_ms.median, 20.0);
    assert_eq!(stats.api_ms.min, 10.0);
    assert_eq!(stats.api_ms.max, 30.0);
    assert_eq!(stats.total_ms.avg, 30.0);
    assert_eq!(stats.total_ms.median, 30.0);
    assert_eq!(stats.total_ms.min, 20.0);
    assert_eq!(stats.total_ms.max, 40.0);
    assert_eq!(stats.throughput.avg, 375.0);
    assert_eq!(stats.throughput.median, 375.0);
    assert_eq!(stats.throughput.min, 250.0);
    assert_eq!(stats.throughput.max, 500.0);
    assert_eq!(
        (stats.partial, stats.failed, stats.invalid),
        (1, 2, 3)
    );
}

#[test]
fn bench_counters_track_partial_failed_invalid() {
    let mut counters = RunCounters::default();
    counters.record_abort(&RunAbort {
        partial: true,
        failed: true,
        invalid: false,
        reason: "partial".into(),
    });
    counters.record_abort(&RunAbort::invalid("invalid"));
    assert_eq!(
        (counters.partial, counters.failed, counters.invalid),
        (1, 1, 1)
    );
}

#[test]
fn bench_content_validation_detects_mismatch() {
    let expected: Vec<u16> = "你好🙂𠮷".encode_utf16().collect();
    assert!(received_matches(&expected, &expected.clone()));
    let mut missing = expected.clone();
    missing.pop();
    assert!(!received_matches(&expected, &missing));
    let mut swapped = expected.clone();
    swapped.swap(0, 1);
    assert!(!received_matches(&expected, &swapped));
}

#[test]
fn bench_scenarios_cover_required_types_and_are_multi_batch() {
    let scenarios = batch_scenarios();
    assert_eq!(scenarios.len(), 5);
    let names: Vec<&str> = scenarios.iter().map(|(name, _)| *name).collect();
    for required in ["en_digits", "chinese", "emoji", "rare", "mixed_long"] {
        assert!(names.contains(&required), "缺少场景：{required}");
    }
    for (name, text) in &scenarios {
        let units = text.encode_utf16().count();
        assert_eq!(
            units,
            crate::injector::typeable_units(text),
            "{name} 含 \\r 会导致内容核对口径不一致"
        );
        assert!(units > 59 + 64, "{name} 应足够跨多个批次，实际 {units} 单元");
    }
}

#[test]
fn bench_production_default_batch_units_remains_64() {
    assert_eq!(crate::injector::BATCH_UNITS, 64);
    assert_eq!(std::hint::black_box(BATCH_SIZES), [16, 32, 64]);
}
