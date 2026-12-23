//! 提示音：开始录音时「咚」一声，识别出文字后「叮」一声。
//!
//! 为什么这样做：
//! - **不依赖音频文件**：两声都是第一次用到时用正弦波合成的（基频 + 两个泛音、
//!   2 毫秒起音、指数衰减），少一个文件就少一处「文件丢了 / 被杀毒拦掉」的故障点。
//! - **两声一样响**：按有效值（RMS）而不是峰值归一化。「叮」频率高、衰减快，
//!   同样峰值下能量比「咚」小约 20%，以前拉满音量时就会显得开始大声、结束小声。
//! - **不卡线程**：用 Win32 `PlaySoundW` 直接播内存里的 WAV，`SND_ASYNC` 立刻返回，
//!   录音与识别线程不会等它。
//! - **缓冲区是进程级静态数据**：异步播放期间一直有效，不会播到一半变成垃圾内存。

use crate::config::SOUND_VOLUME_MAX;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use windows::core::PCWSTR;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

/// 采样率（Hz）
const SAMPLE_RATE: u32 = 44_100;
/// 音量 100% 时的有效值（RMS，0~1）：两声都按它归一化，保证实际响度一致。
///
/// 取 0.10 而不是按「咚」原来的 0.124：峰值因数更高的「叮」在 200% 时峰值约 0.98，
/// 正好卡在满幅以内不削波；「咚」峰值约 0.81，两声听感一样响且都不会破音。
const RMS_AT_100: f32 = 0.10;
/// 音量缓存的档距（百分比）：按 5% 一档近似播放。
///
/// 为什么按档缓存而不是每 1% 一档：人耳听不出 5%（约 0.4dB）的差别；
/// 按 1% 缓存的话主人把滑块从头拖到尾就会生成 400 段 WAV、白占十多 MB 内存。
const VOLUME_STEP: u32 = 5;

/// 「叮」：G6（1568 Hz），高而亮
const DING_HZ: f32 = 1568.0;
/// 「咚」：G5（784 Hz），比「叮」低一个八度，圆一些
const DONG_HZ: f32 = 784.0;

/// 音色：`(频率倍数, 音量, 衰减时间常数/秒)`。
/// 高泛音衰减得更快 —— 开头亮、收尾干净，听起来就是「清脆」。
const DING_PARTIALS: [(f32, f32, f32); 3] =
    [(1.0, 1.0, 0.06), (2.0, 0.30, 0.04), (2.76, 0.16, 0.025)];
const DONG_PARTIALS: [(f32, f32, f32); 3] =
    [(1.0, 1.0, 0.075), (2.0, 0.20, 0.045), (3.0, 0.07, 0.03)];
/// 总时长（秒）：短到不拖音（尾巴比开头弱 20 倍以上，见测试）
const DING_SECS: f32 = 0.26;
const DONG_SECS: f32 = 0.30;

/// 两种音色
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// 高音「叮」
    Ding,
    /// 低音「咚」
    Dong,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Ding => "叮",
            Kind::Dong => "咚",
        }
    }

    /// (基频 Hz, 泛音表, 总时长秒)
    fn spec(self) -> (f32, &'static [(f32, f32, f32)], f32) {
        match self {
            Kind::Ding => (DING_HZ, &DING_PARTIALS, DING_SECS),
            Kind::Dong => (DONG_HZ, &DONG_PARTIALS, DONG_SECS),
        }
    }
}

/// 开始录音时响的音色：主人指定的「咚」（低音）
const START_KIND: Kind = Kind::Dong;
/// 识别出文字后响的音色：主人指定的「叮」（高音）
const DONE_KIND: Kind = Kind::Ding;

/// 合成好的 WAV 缓存：键 =（是否叮，音量档位），值 = 对应的 WAV 字节。
///
/// 缓存值用 `Box::leak` 变成 `'static`：异步播放期间内存必须一直有效。
/// 最多 41 档 × 2 种声音 × 约 26KB ≈ 2.2MB，可接受。
type WavCache = Mutex<HashMap<(bool, u32), &'static [u8]>>;
static CACHE: OnceLock<WavCache> = OnceLock::new();

/// 开始录音时「咚」一声（快捷键按下、麦克风开始录音时）。
/// 关闭开关或音量为 0 时静默不动。
pub fn start(enabled: bool, volume: u32) {
    chime(START_KIND, enabled, volume);
}

/// 识别出文字后「叮」一声。
/// 关闭开关或音量为 0 时静默不动。
pub fn done(enabled: bool, volume: u32) {
    chime(DONE_KIND, enabled, volume);
}

fn chime(kind: Kind, enabled: bool, volume: u32) {
    if !enabled {
        return;
    }
    let volume = volume.min(SOUND_VOLUME_MAX);
    if volume == 0 {
        return;
    }
    play(wav_for(kind, volume), kind.name());
}

/// 取某音色、某音量对应的 WAV（没有就现场合成并缓存）
fn wav_for(kind: Kind, volume: u32) -> &'static [u8] {
    let bucket = volume_bucket(volume);
    let key = (kind == Kind::Ding, bucket);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&wav) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return wav;
    }
    let wav: &'static [u8] = Box::leak(chime_wav(kind, bucket).into_boxed_slice());
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, wav);
    wav
}

/// 把音量四舍五入到 5% 一档；0 仍是 0（静音），大于 0 最少按 5% 播。
fn volume_bucket(volume: u32) -> u32 {
    let v = volume.min(SOUND_VOLUME_MAX);
    if v == 0 {
        return 0;
    }
    let rounded = (v + VOLUME_STEP / 2) / VOLUME_STEP * VOLUME_STEP;
    rounded.clamp(VOLUME_STEP, SOUND_VOLUME_MAX)
}

/// 某档音量对应的有效值（RMS，0~1）：100% = 0.10，200% = 0.20
fn rms_for(volume: u32) -> f32 {
    RMS_AT_100 * volume.min(SOUND_VOLUME_MAX) as f32 / 100.0
}

/// 播放内存里的一段 WAV。失败只记日志：提示音放不出来不该影响录音与识别。
fn play(wav: &'static [u8], name: &str) {
    // SND_MEMORY：第一个参数直接指向内存里的 WAV 数据（不是字符串）
    let data = PCWSTR(wav.as_ptr() as *const u16);
    // SAFETY: wav 来自 `Box::leak` 的进程级静态数据，整个进程生命周期内都有效；
    // `SND_ASYNC` 让 `PlaySoundW` 立刻返回，不阻塞调用线程。
    let ok = unsafe { PlaySoundW(data, None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT) };
    if !ok.as_bool() {
        crate::log::log(format!(
            "提示音「{name}」播放失败（可能没有可用的音频输出设备）"
        ));
    }
}

/// 合成一声提示音，返回 16 位单声道 PCM 的 WAV 字节。
fn chime_wav(kind: Kind, volume: u32) -> Vec<u8> {
    let (fundamental_hz, partials, seconds) = kind.spec();
    let n = (SAMPLE_RATE as f32 * seconds) as usize;
    // 结尾 5 毫秒淡出，保证最后一个样本回到 0（不然会"啪"一声）
    let fade = (SAMPLE_RATE as f32 * 0.005) as usize;
    let mut samples = Vec::with_capacity(n);
    let mut sum_sq = 0.0f32;
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        // 2 毫秒起音：避开爆音
        let attack = (t / 0.002).min(1.0);
        let mut s = 0.0;
        for &(ratio, amp, tau) in partials {
            let w = 2.0 * std::f32::consts::PI * fundamental_hz * ratio * t;
            s += w.sin() * amp * attack * (-t / tau).exp();
        }
        let tail = ((n - i) as f32 / fade as f32).min(1.0);
        let v = s * tail;
        sum_sq += v * v;
        samples.push(v);
    }
    // 按有效值（RMS）归一化：两声的波形形状与音量无关，且同一音量下实际响度一致。
    // 峰值由波形本身决定（「叮」峰值因数高一点），靠 RMS_AT_100 保证 200% 不削波。
    let rms = (sum_sq / n.max(1) as f32).sqrt().max(1e-6);
    let scale = rms_for(volume) / rms;
    let pcm: Vec<u8> = samples
        .iter()
        .flat_map(|s| ((s * scale * 32767.0).round().clamp(-32767.0, 32767.0) as i16).to_le_bytes())
        .collect();
    wav_bytes(&pcm)
}

/// 给 PCM 数据套上标准 WAV 头（RIFF/WAVE、16 位、单声道）
fn wav_bytes(pcm: &[u8]) -> Vec<u8> {
    let data_len = pcm.len() as u32;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt 块长度
    out.extend_from_slice(&1u16.to_le_bytes()); // 1 = PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // 1 = 单声道
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // 字节率 = 采样率 × 2
    out.extend_from_slice(&2u16.to_le_bytes()); // 块对齐 = 2 字节
    out.extend_from_slice(&16u16.to_le_bytes()); // 16 位
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(b: &[u8], i: usize) -> u32 {
        u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
    }
    fn u16_at(b: &[u8], i: usize) -> u16 {
        u16::from_le_bytes([b[i], b[i + 1]])
    }
    fn samples(wav: &[u8]) -> Vec<f32> {
        wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes(*c) as f32 / 32767.0)
            .collect()
    }
    /// 过零率估出来的基频（Hz）
    fn zero_cross_hz(s: &[f32]) -> f32 {
        let crossings = s.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        crossings as f32 / (s.len() as f32 / SAMPLE_RATE as f32)
    }
    fn rms(s: &[f32]) -> f32 {
        (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt()
    }
    fn peak(s: &[f32]) -> f32 {
        s.iter().fold(0.0f32, |m, x| m.max(x.abs()))
    }

    #[test]
    fn wav_header_is_16bit_mono_pcm_at_44k() {
        for wav in [chime_wav(Kind::Ding, 100), chime_wav(Kind::Dong, 100)] {
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[12..16], b"fmt ");
            assert_eq!(u32_at(&wav, 16), 16, "fmt 块长度");
            assert_eq!(u16_at(&wav, 20), 1, "PCM");
            assert_eq!(u16_at(&wav, 22), 1, "单声道");
            assert_eq!(u32_at(&wav, 24), SAMPLE_RATE);
            assert_eq!(u32_at(&wav, 28), SAMPLE_RATE * 2, "字节率");
            assert_eq!(u16_at(&wav, 32), 2, "块对齐");
            assert_eq!(u16_at(&wav, 34), 16, "16 位");
            assert_eq!(&wav[36..40], b"data");
            let data_len = u32_at(&wav, 40) as usize;
            assert_eq!(data_len, wav.len() - 44, "data 长度与实际数据一致");
            assert_eq!(u32_at(&wav, 4) as usize, wav.len() - 8, "RIFF 长度");
            assert_eq!(data_len % 2, 0, "16 位数据必须是整样本");
        }
    }

    #[test]
    fn chimes_are_short_clean_ended_and_loudness_follows_volume() {
        for kind in [Kind::Ding, Kind::Dong] {
            let (_, _, secs) = kind.spec();
            let s = samples(&chime_wav(kind, 100));
            assert_eq!(s.len(), (SAMPLE_RATE as f32 * secs) as usize);
            assert!(s[0].abs() < 0.01, "第一个样本接近 0，不能有爆音：{}", s[0]);
            assert!(
                s[s.len() - 1].abs() < 0.01,
                "最后一个样本回到 0：{}",
                s[s.len() - 1]
            );
            assert!(s.iter().all(|x| x.is_finite()));
            // 三档音量的有效值：50% → 0.05，100% → 0.10，200% → 0.20，
            // 同时任何音量下峰值都不能超过满幅（不削波破音）
            for (volume, expect) in [(50, 0.05), (100, RMS_AT_100), (200, 0.20)] {
                let w = samples(&chime_wav(kind, volume));
                let r = rms(&w);
                assert!(
                    (r - expect).abs() < 0.002,
                    "{kind:?} 在 {volume}% 时有效值应为 {expect}，实际 {r}"
                );
                let p = peak(&w);
                assert!(p <= 1.0 + 1e-4, "{kind:?} 在 {volume}% 时峰值越界削波：{p}");
            }
            // 超出上限的音量夹到 200%，同样不越界
            let w = samples(&chime_wav(kind, 999));
            assert!((rms(&w) - 0.20).abs() < 0.002, "超限音量必须夹到 200%");
            assert!(peak(&w) <= 1.0 + 1e-4, "超限音量不能破音");
        }
    }

    /// 回归（主人反馈「开始很大声、结束很小声」）：同一音量下「咚」和「叮」
    /// 的实际响度（RMS）必须一致，不能因为音高/衰减不同而一响一轻。
    #[test]
    fn dong_and_ding_have_equal_loudness() {
        for volume in [25, 50, 100, 150, 200] {
            let dong = rms(&samples(&chime_wav(Kind::Dong, volume)));
            let ding = rms(&samples(&chime_wav(Kind::Ding, volume)));
            assert!(
                (dong - ding).abs() < 0.002,
                "{volume}% 时「咚」有效值 {dong} 与「叮」有效值 {ding} 不一致"
            );
        }
    }

    #[test]
    fn start_is_dong_and_done_is_ding() {
        assert_eq!(START_KIND, Kind::Dong, "开始录音必须是「咚」");
        assert_eq!(DONE_KIND, Kind::Ding, "识别出文字后必须是「叮」");
        assert_eq!(START_KIND.name(), "咚");
        assert_eq!(DONE_KIND.name(), "叮");
        let (start_hz, _, _) = START_KIND.spec();
        let (done_hz, _, _) = DONE_KIND.spec();
        assert_eq!(start_hz, DONG_HZ);
        assert_eq!(done_hz, DING_HZ);
    }

    #[test]
    fn ding_is_about_an_octave_above_dong() {
        let ding = samples(&chime_wav(Kind::Ding, 100));
        let dong = samples(&chime_wav(Kind::Dong, 100));
        let (fd, fg) = (zero_cross_hz(&ding), zero_cross_hz(&dong));
        assert!(
            fd > 1400.0 && fd < 1800.0,
            "「叮」应落在 1568 Hz 附近，实际 {fd}"
        );
        assert!(
            fg > 700.0 && fg < 950.0,
            "「咚」应落在 784 Hz 附近，实际 {fg}"
        );
        assert!(fd > fg * 1.6, "「叮」要比「咚」明显高");
    }

    #[test]
    fn chimes_decay_fast_so_they_sound_crisp() {
        for kind in [Kind::Ding, Kind::Dong] {
            let s = samples(&chime_wav(kind, 100));
            let fifth = s.len() / 5;
            let head = rms(&s[..fifth]);
            let tail = rms(&s[s.len() - fifth..]);
            assert!(
                tail < head * 0.05,
                "尾巴要比开头弱 20 倍以上（清脆、不拖音）：头 {head} 尾 {tail}"
            );
        }
    }

    #[test]
    fn volume_is_bucketed_rounded_and_scaled() {
        assert_eq!(volume_bucket(0), 0);
        assert_eq!(
            volume_bucket(1),
            5,
            "大于 0 的音量最少按 5% 播，不能变成静音"
        );
        assert_eq!(volume_bucket(13), 15, "四舍五入到最近的 5%");
        assert_eq!(volume_bucket(100), 100);
        assert_eq!(volume_bucket(200), 200);
        assert_eq!(volume_bucket(999), 200, "超上限夹到 200%");
        assert_eq!(rms_for(0), 0.0);
        assert_eq!(rms_for(100), RMS_AT_100);
        assert_eq!(rms_for(200), 0.20);
        assert_eq!(rms_for(999), 0.20, "超上限不能算出更大的响度");
        // 0% 与 100% 的波形长度相同、振幅不同（同一份波形按音量缩放）
        let zero = samples(&chime_wav(Kind::Ding, 0));
        let full = samples(&chime_wav(Kind::Ding, 100));
        assert_eq!(zero.len(), full.len());
        assert!(peak(&zero) < 1e-6, "0% 应完全无声");
    }

    #[test]
    fn cached_buffers_are_identical_to_fresh_ones() {
        let a = wav_for(Kind::Ding, 100);
        let b = wav_for(Kind::Ding, 100);
        assert!(std::ptr::eq(a, b), "同一音量应命中缓存、不重复生成");
        assert_eq!(
            a,
            chime_wav(Kind::Ding, 100).as_slice(),
            "缓存内容与现合成一致"
        );
        // 13% 归到 15% 档：与 15% 共用同一份缓存
        assert!(
            std::ptr::eq(wav_for(Kind::Ding, 15), wav_for(Kind::Ding, 13)),
            "同一档位应命中同一份缓存"
        );
        // 12% 归到 10% 档、13% 归到 15% 档：不同档位是两份不同的数据
        assert!(
            !std::ptr::eq(wav_for(Kind::Ding, 12), wav_for(Kind::Ding, 13)),
            "不同档位不能混用同一份缓存"
        );
    }
}
