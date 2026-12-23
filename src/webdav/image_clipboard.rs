// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! Windows 剪贴板图片读写（与 Xime 图片协议互转）。
//!
//! ## 读取（Windows → Android）
//! 1. 优先取注册格式 `PNG`：原字节直传，完全不重新压缩。
//! 2. 其次取 `CF_DIBV5` / `CF_DIB`：解析 DIB → RGBA → 无损编码 PNG。
//! 3. 尺寸限制与 Xime 一致：最长边 4096 像素；字节上限由设置里的「图片大小限制」决定。
//!
//! ## 写入（Android → Windows）
//! 把收到的图片字节解码为 RGBA（PNG/JPEG/GIF/WebP/BMP），同时写入：
//! - 注册格式 `PNG`：PNG 原字节或无损编码（现代程序优先读它，保留透明通道）
//! - `CF_DIB`：32bpp BGRA 的 DIB，兜底只认位图的旧程序
//!
//! 不进行有损压缩：只有 JPEG 等本身有损的源格式需要解码，转成 PNG/DIB 是无损的。
//!
//! ## 为什么自己处理剪贴板锁
//! 复用 `clipboard.rs` 同样的 RAII 关锁与重试：`OpenClipboard` 是全系统唯一的一把锁，
//! 拿了不还整台机器都没法复制粘贴。解码/编码全部在开锁**之前**完成，避免长时间占锁。

use std::sync::OnceLock;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP};

use super::protocol::{png_dimensions, MAX_IMAGE_EDGE};

const OPEN_RETRIES: usize = 5;
const OPEN_RETRY_DELAY: Duration = Duration::from_millis(20);
/// 读 DIB 时的绝对安全上限（4096×4096×4 约 64 MiB，再留余量）。
/// 单张字节上限只在编码成 PNG 后检查（与 Xime 对「传输的图片字节」的限制口径一致）。
const MAX_DIB_READ_BYTES: u64 = 128 * 1024 * 1024;

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const BI_ALPHABITFIELDS: u32 = 6;

struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn open_clipboard() -> Result<Guard, String> {
    for attempt in 0..OPEN_RETRIES {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return Ok(Guard);
        }
        if attempt + 1 < OPEN_RETRIES {
            std::thread::sleep(OPEN_RETRY_DELAY);
        }
    }
    Err("剪贴板正被其他程序占用".into())
}

/// 注册的 `PNG` 剪贴板格式 ID（浏览器、截图工具、Office 都认这个格式）。
fn png_clipboard_format() -> u32 {
    static FORMAT: OnceLock<u32> = OnceLock::new();
    *FORMAT.get_or_init(|| unsafe { RegisterClipboardFormatW(windows::core::w!("PNG")) })
}

fn cf(format: windows::Win32::System::Ole::CLIPBOARD_FORMAT) -> u32 {
    format.0 as u32
}

enum ReadDataError {
    TooLarge,
    Unreadable,
}

/// 在剪贴板已打开的前提下，把指定格式的全局内存拷出来。
unsafe fn read_format_bytes(format: u32, max_bytes: u64) -> Result<Vec<u8>, ReadDataError> {
    let handle = unsafe { GetClipboardData(format) }.map_err(|_| ReadDataError::Unreadable)?;
    let hglobal = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 {
        return Err(ReadDataError::Unreadable);
    }
    if size as u64 > max_bytes {
        return Err(ReadDataError::TooLarge);
    }
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return Err(ReadDataError::Unreadable);
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, size) }.to_vec();
    let _ = unsafe { GlobalUnlock(hglobal) };
    Ok(bytes)
}

/// 分配可移动全局内存并填好字节。成功返回句柄，失败返回错误（句柄已由这里释放掉）。
unsafe fn alloc_global_bytes(bytes: &[u8]) -> Result<HGLOBAL, String> {
    if bytes.is_empty() {
        return Err("要写入剪贴板的数据为空".into());
    }
    unsafe {
        let hglobal = GlobalAlloc(GMEM_MOVEABLE, bytes.len())
            .map_err(|e| format!("分配剪贴板内存失败：{e}"))?;
        let dst = GlobalLock(hglobal);
        if dst.is_null() {
            let _ = GlobalFree(Some(hglobal));
            return Err("锁定剪贴板内存失败".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, bytes.len());
        let _ = GlobalUnlock(hglobal);
        Ok(hglobal)
    }
}

/// 读取剪贴板图片的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardImageRead {
    /// 剪贴板里没有任何图片格式（或正被占用读不到）
    Absent,
    /// 读取成功；`bytes` 为图片原始内容（位图来源会转成无损 PNG，文件来源保留原格式），
    /// `ext` 为不含点的图片扩展名（png / jpg / gif / webp / bmp）
    Image { bytes: Vec<u8>, ext: &'static str },
    /// 有图片格式但超过限制 / 不支持，附带中文原因
    Rejected(String),
}

/// 从系统剪贴板读取图片（PNG 字节）。`max_bytes` 是设置里的单张图片字节上限。
pub fn read_image_from_clipboard(max_bytes: u64) -> ClipboardImageRead {
    let Ok(_guard) = open_clipboard() else {
        return ClipboardImageRead::Absent;
    };
    unsafe {
        let png_fmt = png_clipboard_format();
        if IsClipboardFormatAvailable(png_fmt).is_ok() {
            return match read_format_bytes(png_fmt, max_bytes) {
                Err(ReadDataError::TooLarge) => {
                    ClipboardImageRead::Rejected("图片超过设置的大小上限，未同步".into())
                }
                Err(ReadDataError::Unreadable) => {
                    ClipboardImageRead::Rejected("剪贴板 PNG 图片读取失败".into())
                }
                Ok(bytes) => match png_dimensions(&bytes) {
                    Some((w, h)) if w > MAX_IMAGE_EDGE || h > MAX_IMAGE_EDGE => {
                        ClipboardImageRead::Rejected(format!(
                            "图片尺寸 {w}×{h} 超过 {MAX_IMAGE_EDGE} 像素上限，未同步"
                        ))
                    }
                    Some(_) => ClipboardImageRead::Image { bytes, ext: "png" },
                    None => ClipboardImageRead::Rejected("剪贴板 PNG 图片数据损坏".into()),
                },
            };
        }
        let format = if IsClipboardFormatAvailable(cf(CF_DIBV5)).is_ok() {
            cf(CF_DIBV5)
        } else if IsClipboardFormatAvailable(cf(CF_DIB)).is_ok() {
            cf(CF_DIB)
        } else {
            return ClipboardImageRead::Absent;
        };
        let dib = match read_format_bytes(format, MAX_DIB_READ_BYTES) {
            Ok(dib) => dib,
            Err(ReadDataError::TooLarge) => {
                return ClipboardImageRead::Rejected("剪贴板图片过大，未同步".into());
            }
            Err(ReadDataError::Unreadable) => {
                return ClipboardImageRead::Rejected("剪贴板图片读取失败".into());
            }
        };
        match dib_to_rgba(&dib) {
            Ok((width, height, rgba)) => match encode_png(width, height, &rgba) {
                Ok(png) => {
                    if png.len() as u64 > max_bytes {
                        ClipboardImageRead::Rejected("图片超过设置的大小上限，未同步".into())
                    } else {
                        ClipboardImageRead::Image {
                            bytes: png,
                            ext: "png",
                        }
                    }
                }
                Err(e) => ClipboardImageRead::Rejected(e),
            },
            Err(DibError::TooLarge) => {
                ClipboardImageRead::Rejected(format!("图片超过 {MAX_IMAGE_EDGE} 像素上限，未同步"))
            }
            Err(DibError::Unsupported(reason)) => {
                ClipboardImageRead::Rejected(format!("剪贴板图片格式不支持：{reason}"))
            }
        }
    }
}

/// DIB 解码失败原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DibError {
    TooLarge,
    Unsupported(String),
}

/// 读取「资源管理器里复制的单个图片文件」（CF_HDROP 文件列表）。
///
/// 复制图片文件与复制图片内容不同：资源管理器复制文件时剪贴板只有文件路径
/// （`CF_HDROP`），没有任何位图/PNG 数据。这里只处理「恰好一个常见图片文件」的
/// 情况，直接读取该文件原始字节按图片同步（保留 jpg/png 等原格式，不重新压缩）；
/// 多个文件或非图片文件返回 `None`（不引入文件管理系统）。
pub fn read_image_file_from_clipboard(max_bytes: u64) -> Option<ClipboardImageRead> {
    let paths = {
        let _guard = open_clipboard().ok()?;
        unsafe {
            if IsClipboardFormatAvailable(cf(CF_HDROP)).is_err() {
                return None;
            }
            // CF_HDROP 只是一个文件路径列表，正常只有几 KB；给 4 MiB 上限防止异常数据
            let bytes = read_format_bytes(cf(CF_HDROP), 4 * 1024 * 1024).ok()?;
            parse_hdrop_paths(&bytes)
        }
    };
    if paths.len() != 1 {
        return None;
    }
    let path = &paths[0];
    let ext_hint = path
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(
        ext_hint.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
    ) {
        return None;
    }
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => {
            return Some(ClipboardImageRead::Rejected(format!(
                "读取复制的图片文件失败：{e}"
            )));
        }
    };
    if !meta.is_file() {
        return None;
    }
    if meta.len() > max_bytes {
        return Some(ClipboardImageRead::Rejected(format!(
            "复制的图片文件超过设置的大小上限（{:.1} MB，上限 {:.0} MB），未同步",
            meta.len() as f64 / 1024.0 / 1024.0,
            max_bytes as f64 / 1024.0 / 1024.0
        )));
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            return Some(ClipboardImageRead::Rejected(format!(
                "读取复制的图片文件失败：{e}"
            )));
        }
    };
    if bytes.is_empty() {
        return Some(ClipboardImageRead::Rejected("复制的图片文件为空".into()));
    }
    let Some(ext) = super::protocol::sniff_image_ext(&bytes) else {
        return Some(ClipboardImageRead::Rejected(
            "复制的文件不是可识别的图片（PNG/JPEG/GIF/WebP/BMP）".into(),
        ));
    };
    if !matches!(ext, "png" | "jpg" | "gif" | "webp" | "bmp") {
        return Some(ClipboardImageRead::Rejected(format!(
            "暂不支持同步 {ext} 格式的图片文件"
        )));
    }
    // 只读图片头取尺寸，不整图解码（与 Xime 采集上限 4096 像素一致）
    let dims = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok());
    if let Some((width, height)) = dims {
        if width > MAX_IMAGE_EDGE || height > MAX_IMAGE_EDGE {
            return Some(ClipboardImageRead::Rejected(format!(
                "复制的图片尺寸 {width}×{height} 超过 {MAX_IMAGE_EDGE} 像素上限，未同步"
            )));
        }
    }
    Some(ClipboardImageRead::Image { bytes, ext })
}

/// 解析 CF_HDROP 的内存布局（DROPFILES 头 + 宽字符/ANSI 双 NUL 结尾路径列表）。
fn parse_hdrop_paths(bytes: &[u8]) -> Vec<String> {
    if bytes.len() < 20 {
        return Vec::new();
    }
    let offset = le_u32(&bytes[0..4]) as usize;
    let wide = le_u32(&bytes[16..20]) != 0;
    if offset >= bytes.len() {
        return Vec::new();
    }
    let data = &bytes[offset..];
    let mut out = Vec::new();
    if wide {
        let mut current: Vec<u16> = Vec::new();
        let mut i = 0;
        while i + 1 < data.len() {
            let unit = u16::from_le_bytes([data[i], data[i + 1]]);
            i += 2;
            if unit == 0 {
                if current.is_empty() {
                    break; // 双 NUL 结束
                }
                out.push(String::from_utf16_lossy(&current));
                current.clear();
            } else {
                current.push(unit);
            }
        }
    } else {
        let mut start = 0;
        let mut i = 0;
        while i < data.len() {
            if data[i] == 0 {
                if i == start {
                    break;
                }
                out.push(String::from_utf8_lossy(&data[start..i]).into_owned());
                start = i + 1;
            }
            i += 1;
        }
    }
    out
}

fn le_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn le_i32(bytes: &[u8]) -> i32 {
    i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn extract_channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = (mask >> shift).count_ones();
    let raw = (value & mask) >> shift;
    if bits >= 8 {
        // 超过 8 位的取最高 8 位（例如 10-10-10 位深）
        (raw >> (bits - 8)).min(255) as u8
    } else {
        let max = (1u32 << bits) - 1;
        ((raw * 255 + max / 2) / max) as u8
    }
}

/// 把 Windows `CF_DIB` / `CF_DIBV5` 字节解码为 RGBA8（顶行在前）。
/// 支持常见的 BI_RGB（1/4/8/16/24/32 bpp，含调色板）与 BI_BITFIELDS / BI_ALPHABITFIELDS。
pub fn dib_to_rgba(dib: &[u8]) -> Result<(u32, u32, Vec<u8>), DibError> {
    if dib.len() < 40 {
        return Err(DibError::Unsupported("DIB 数据太短".into()));
    }
    let header_size = le_u32(&dib[0..4]) as usize;
    if header_size < 40 || header_size > dib.len() {
        return Err(DibError::Unsupported("DIB 头大小非法".into()));
    }
    let width_raw = le_i32(&dib[4..8]);
    let height_raw = le_i32(&dib[8..12]);
    let planes = le_u16(&dib[12..14]);
    let bit_count = le_u16(&dib[14..16]) as u32;
    let compression = le_u32(&dib[16..20]);
    let clr_used = le_u32(&dib[32..36]);
    if width_raw <= 0 || height_raw == 0 || planes != 1 {
        return Err(DibError::Unsupported("DIB 头部尺寸/平面数非法".into()));
    }
    let width = width_raw as u32;
    let top_down = height_raw < 0;
    let height = height_raw.unsigned_abs();
    if width > MAX_IMAGE_EDGE || height > MAX_IMAGE_EDGE {
        return Err(DibError::TooLarge);
    }
    if !matches!(bit_count, 1 | 4 | 8 | 16 | 24 | 32) {
        return Err(DibError::Unsupported(format!(
            "不支持的位深（{bit_count} bpp）"
        )));
    }
    if !matches!(compression, BI_RGB | BI_BITFIELDS | BI_ALPHABITFIELDS) {
        return Err(DibError::Unsupported(format!(
            "不支持的压缩方式（{compression}）"
        )));
    }
    if compression != BI_RGB && !matches!(bit_count, 16 | 32) {
        return Err(DibError::Unsupported("位域压缩只支持 16/32 位".into()));
    }

    // 位域掩码：V4/V5 头内直接带；40 字节头 + BITFIELDS 时紧跟头部
    let mut r_mask = 0u32;
    let mut g_mask = 0u32;
    let mut b_mask = 0u32;
    let mut a_mask = 0u32;
    let mut data_offset = header_size;
    if header_size >= 108 {
        r_mask = le_u32(&dib[40..44]);
        g_mask = le_u32(&dib[44..48]);
        b_mask = le_u32(&dib[48..52]);
        a_mask = le_u32(&dib[52..56]);
    } else if compression == BI_BITFIELDS || compression == BI_ALPHABITFIELDS {
        let count = if compression == BI_ALPHABITFIELDS {
            4
        } else {
            3
        };
        let end = header_size + count * 4;
        if end > dib.len() {
            return Err(DibError::Unsupported("DIB 位域掩码缺失".into()));
        }
        r_mask = le_u32(&dib[header_size..header_size + 4]);
        g_mask = le_u32(&dib[header_size + 4..header_size + 8]);
        b_mask = le_u32(&dib[header_size + 8..header_size + 12]);
        if count == 4 {
            a_mask = le_u32(&dib[header_size + 12..header_size + 16]);
        }
        data_offset = end;
    }

    // 调色板（8 位及以下）
    let palette_entries = if bit_count <= 8 {
        let n = if clr_used > 0 {
            clr_used as usize
        } else {
            1usize << bit_count
        };
        if n > 256 {
            return Err(DibError::Unsupported("调色板条目过多".into()));
        }
        n
    } else {
        0
    };
    let palette_start = data_offset;
    let pixels_start = palette_start
        .checked_add(palette_entries * 4)
        .ok_or_else(|| DibError::Unsupported("DIB 尺寸溢出".into()))?;
    let row_stride = (width as usize)
        .checked_mul(bit_count as usize)
        .ok_or_else(|| DibError::Unsupported("DIB 尺寸溢出".into()))?
        .div_ceil(32)
        * 4;
    let pixel_bytes = row_stride
        .checked_mul(height as usize)
        .ok_or_else(|| DibError::Unsupported("DIB 尺寸溢出".into()))?;
    if pixels_start
        .checked_add(pixel_bytes)
        .is_none_or(|end| end > dib.len())
    {
        return Err(DibError::Unsupported("DIB 像素数据不完整".into()));
    }

    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| DibError::Unsupported("DIB 尺寸溢出".into()))?;
    let mut rgba = vec![0u8; pixel_count * 4];
    let mut any_alpha = false;
    let palette = &dib[palette_start..pixels_start];

    for row in 0..height as usize {
        let src_row = if top_down {
            row
        } else {
            height as usize - 1 - row
        };
        let src = &dib
            [pixels_start + src_row * row_stride..pixels_start + src_row * row_stride + row_stride];
        let dst_row = &mut rgba[row * width as usize * 4..(row + 1) * width as usize * 4];
        for x in 0..width as usize {
            let (r, g, b, a) = match bit_count {
                32 => {
                    let v = le_u32(&src[x * 4..x * 4 + 4]);
                    if compression == BI_RGB || (r_mask == 0 && g_mask == 0 && b_mask == 0) {
                        (src[x * 4 + 2], src[x * 4 + 1], src[x * 4], src[x * 4 + 3])
                    } else {
                        (
                            extract_channel(v, r_mask),
                            extract_channel(v, g_mask),
                            extract_channel(v, b_mask),
                            if a_mask != 0 {
                                extract_channel(v, a_mask)
                            } else {
                                255
                            },
                        )
                    }
                }
                24 => (src[x * 3 + 2], src[x * 3 + 1], src[x * 3], 255),
                16 => {
                    let v = le_u16(&src[x * 2..x * 2 + 2]) as u32;
                    if compression == BI_RGB || (r_mask == 0 && g_mask == 0 && b_mask == 0) {
                        let r = (v >> 10) & 0x1f;
                        let g = (v >> 5) & 0x1f;
                        let b = v & 0x1f;
                        (
                            ((r * 255 + 15) / 31) as u8,
                            ((g * 255 + 15) / 31) as u8,
                            ((b * 255 + 15) / 31) as u8,
                            255,
                        )
                    } else {
                        (
                            extract_channel(v, r_mask),
                            extract_channel(v, g_mask),
                            extract_channel(v, b_mask),
                            if a_mask != 0 {
                                extract_channel(v, a_mask)
                            } else {
                                255
                            },
                        )
                    }
                }
                8 | 4 | 1 => {
                    let bpp = bit_count as usize;
                    let bit_index = x * bpp;
                    let byte = src[bit_index / 8];
                    let shift = (8 - bpp - (bit_index % 8)) as u32;
                    // 用 u16 计算掩码：8 位时 (1u8 << 8) 会溢出
                    let index = (((byte as u16) >> shift) & ((1u16 << bpp) - 1)) as usize;
                    if index >= palette_entries {
                        return Err(DibError::Unsupported("DIB 调色板索引越界".into()));
                    }
                    let p = &palette[index * 4..index * 4 + 4];
                    (p[2], p[1], p[0], 255)
                }
                _ => unreachable!("位深已在前面校验"),
            };
            if a != 0 {
                any_alpha = true;
            }
            let i = x * 4;
            dst_row[i] = r;
            dst_row[i + 1] = g;
            dst_row[i + 2] = b;
            dst_row[i + 3] = a;
        }
    }
    // 32 位 BI_RGB 的 alpha 字节常被程序填 0（表示未使用）：整张图全 0 时按不透明处理
    if !any_alpha {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
    }
    Ok((width, height, rgba))
}

/// 把 RGBA8（顶行在前）编码成 PNG（无损）。
pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    if width == 0 || height == 0 || rgba.len() != width as usize * height as usize * 4 {
        return Err("图片像素数据尺寸不一致".into());
    }
    let mut out = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut out);
    encoder
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| format!("PNG 编码失败：{e}"))?;
    Ok(out)
}

/// 把 RGBA8（顶行在前）构造成 `CF_DIB` 字节（BITMAPINFOHEADER + 32bpp BGRA，bottom-up）。
pub fn rgba_to_dib(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let pixel_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "图片尺寸过大".to_string())?;
    if rgba.len() != pixel_bytes {
        return Err("图片像素数据尺寸不一致".into());
    }
    let mut out = Vec::with_capacity(40 + pixel_bytes);
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(width as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&(height as i32).to_le_bytes()); // biHeight（正数 = bottom-up）
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&BI_RGB.to_le_bytes()); // biCompression
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes()); // biSizeImage
    out.extend_from_slice(&2835i32.to_le_bytes()); // biXPelsPerMeter（72 DPI）
    out.extend_from_slice(&2835i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant
    for y in (0..height as usize).rev() {
        for x in 0..width as usize {
            let i = (y * width as usize + x) * 4;
            out.push(rgba[i + 2]); // B
            out.push(rgba[i + 1]); // G
            out.push(rgba[i]); // R
            out.push(rgba[i + 3]); // A
        }
    }
    Ok(out)
}

/// 准备写入系统剪贴板的数据：PNG 原字节（或无损编码）+ CF_DIB 字节。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImageData {
    pub png: Vec<u8>,
    pub dib: Vec<u8>,
}

/// 把远端图片字节转换成可写入 Windows 剪贴板的两种格式。
/// 支持 PNG/JPEG/GIF/WebP/BMP；其它格式（如 HEIC/AVIF）如实返回不支持。
pub fn prepare_clipboard_data(bytes: &[u8]) -> Result<ClipboardImageData, String> {
    if bytes.is_empty() {
        return Err("图片数据为空".into());
    }
    // 按魔数明确识别手机常见但本程序未内置解码器的格式，给出可读原因
    if let Some(ext @ ("heic" | "avif")) = super::protocol::sniff_image_ext(bytes) {
        return Err(format!(
            "暂不支持将 {ext} 格式图片写入 Windows 剪贴板（请改用 PNG/JPEG/GIF/WebP/BMP）"
        ));
    }
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("无法识别图片格式：{e}"))?;
    let format = reader
        .format()
        .ok_or_else(|| "无法识别图片格式（不是支持的图片）".to_string())?;
    let supported = matches!(
        format,
        image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::Gif
            | image::ImageFormat::WebP
            | image::ImageFormat::Bmp
    );
    if !supported {
        return Err(format!(
            "暂不支持将该图片格式（{:?}）写入 Windows 剪贴板",
            format
        ));
    }
    let (width, height) = reader
        .into_dimensions()
        .map_err(|e| format!("读取图片尺寸失败：{e}"))?;
    if width == 0 || height == 0 {
        return Err("图片尺寸非法".into());
    }
    if width > MAX_IMAGE_EDGE || height > MAX_IMAGE_EDGE {
        return Err(format!(
            "图片尺寸 {width}×{height} 超过 {MAX_IMAGE_EDGE} 像素上限"
        ));
    }
    let decoded = image::load_from_memory(bytes).map_err(|e| format!("解码图片失败：{e}"))?;
    let rgba = decoded.to_rgba8();
    let dib = rgba_to_dib(rgba.as_raw(), width, height)?;
    // PNG 源图原样保留原字节（不重新编码）；其他格式解码后无损编码成 PNG
    let png = if format == image::ImageFormat::Png {
        // 验证一下确实是完整 PNG（防止同名魔数但内容损坏）
        if png_dimensions(bytes).is_none() {
            return Err("PNG 图片数据不完整".into());
        }
        bytes.to_vec()
    } else {
        encode_png(width, height, rgba.as_raw())?
    };
    Ok(ClipboardImageData { png, dib })
}

/// 把图片字节写入 Windows 剪贴板（`PNG` + `CF_DIB` 两种格式一起放）。
/// 解码/编码都在打开剪贴板之前完成，不会长时间占用剪贴板锁。
pub fn write_image_to_clipboard(bytes: &[u8]) -> Result<(), String> {
    let data = prepare_clipboard_data(bytes)?;
    let _guard = open_clipboard()?;
    let png_handle = unsafe { alloc_global_bytes(&data.png)? };
    let dib_handle = match unsafe { alloc_global_bytes(&data.dib) } {
        Ok(h) => h,
        Err(e) => {
            unsafe {
                let _ = GlobalFree(Some(png_handle));
            }
            return Err(e);
        }
    };
    unsafe {
        if let Err(e) = EmptyClipboard() {
            let _ = GlobalFree(Some(png_handle));
            let _ = GlobalFree(Some(dib_handle));
            return Err(format!("清空剪贴板失败：{e}"));
        }
        let png_fmt = png_clipboard_format();
        let png_ok = match SetClipboardData(png_fmt, Some(HANDLE(png_handle.0))) {
            Ok(_) => true, // 成功后所有权归系统，不能再 GlobalFree
            Err(_) => {
                let _ = GlobalFree(Some(png_handle));
                false
            }
        };
        let dib_ok = match SetClipboardData(cf(CF_DIB), Some(HANDLE(dib_handle.0))) {
            Ok(_) => true,
            Err(_) => {
                let _ = GlobalFree(Some(dib_handle));
                false
            }
        };
        if png_ok || dib_ok {
            Ok(())
        } else {
            Err("写入剪贴板图片失败".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rgba() -> (u32, u32, Vec<u8>) {
        // 2×2：左上红、右上绿、左下蓝、右下半透明白
        let rgba = vec![
            255, 0, 0, 255, // (0,0)
            0, 255, 0, 255, // (1,0)
            0, 0, 255, 255, // (0,1)
            255, 255, 255, 128, // (1,1)
        ];
        (2, 2, rgba)
    }

    #[test]
    fn rgba_转_dib_再转回像素一致且方向正确() {
        let (w, h, rgba) = sample_rgba();
        let dib = rgba_to_dib(&rgba, w, h).unwrap();
        let (dw, dh, back) = dib_to_rgba(&dib).unwrap();
        assert_eq!((dw, dh), (w, h));
        assert_eq!(back, rgba, "像素顺序/颜色（含 alpha）必须原样还原");
    }

    #[test]
    fn 二十四位_bmp_带行填充的_dib_解码正确() {
        // 2×2、24bpp、行步长 8 字节（2×3=6 补 2 个 0）
        // bottom-up：第 0 行是图像最下面一行（蓝、绿），第 1 行是红、白
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&24u16.to_le_bytes());
        dib.extend_from_slice(&BI_RGB.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        // 最下面一行：左蓝(0,0,255) BGR=(255,0,0)，右绿(0,255,0) BGR=(0,255,0)
        dib.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0]);
        // 最上面一行：左红(255,0,0) BGR=(0,0,255)，右白(255,255,255)
        dib.extend_from_slice(&[0, 0, 255, 255, 255, 255, 0, 0]);
        let (w, h, rgba) = dib_to_rgba(&dib).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(
            rgba,
            vec![255, 0, 0, 255, 255, 255, 255, 255, 0, 0, 255, 255, 0, 255, 0, 255]
        );
    }

    #[test]
    fn 三十二位_bi_rgb_全零_alpha_按不透明处理() {
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&1i32.to_le_bytes());
        dib.extend_from_slice(&1i32.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&BI_RGB.to_le_bytes());
        dib.extend_from_slice(&4u32.to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]); // xppm / yppm / clrUsed / clrImportant
        dib.extend_from_slice(&[10, 20, 30, 0]); // B G R A=0
        let (_, _, rgba) = dib_to_rgba(&dib).unwrap();
        assert_eq!(rgba, vec![30, 20, 10, 255]);
    }

    #[test]
    fn 八位调色板_dib_解码正确() {
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&1i32.to_le_bytes());
        dib.extend_from_slice(&1i32.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&8u16.to_le_bytes());
        dib.extend_from_slice(&BI_RGB.to_le_bytes());
        dib.extend_from_slice(&4u32.to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]); // xppm / yppm / clrUsed / clrImportant
                                           // 调色板只声明 2 个（clrUsed=2），避免真的放 256 项
        dib[32..36].copy_from_slice(&2u32.to_le_bytes());
        dib.extend_from_slice(&[0, 0, 255, 0]); // 索引 0 = 红
        dib.extend_from_slice(&[255, 0, 0, 0]); // 索引 1 = 蓝
        dib.extend_from_slice(&[1, 0, 0, 0]); // 1 像素、行填充 3 字节
        let (_, _, rgba) = dib_to_rgba(&dib).unwrap();
        assert_eq!(rgba, vec![0, 0, 255, 255]);
    }

    #[test]
    fn 位域压缩_32_位解码正确() {
        // 40 字节头 + BI_BITFIELDS 的 3 个掩码，像素数据在 52 偏移
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&1i32.to_le_bytes());
        dib.extend_from_slice(&1i32.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&BI_BITFIELDS.to_le_bytes());
        dib.extend_from_slice(&4u32.to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]); // xppm / yppm / clrUsed / clrImportant
        dib.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // R
        dib.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // G
        dib.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // B
        dib.extend_from_slice(&0x0012_3456u32.to_le_bytes()); // R=0x12 G=0x34 B=0x56
        let (_, _, rgba) = dib_to_rgba(&dib).unwrap();
        assert_eq!(rgba, vec![0x12, 0x34, 0x56, 255]);
    }

    #[test]
    fn 超大尺寸_dib_直接拒绝避免占内存() {
        let mut dib = vec![0u8; 64];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&5000i32.to_le_bytes());
        dib[8..12].copy_from_slice(&10i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        assert_eq!(dib_to_rgba(&dib), Err(DibError::TooLarge));
    }

    #[test]
    fn png_无损编码后可解码回原像素() {
        let (w, h, rgba) = sample_rgba();
        let png = encode_png(w, h, &rgba).unwrap();
        assert_eq!(png_dimensions(&png), Some((2, 2)));
        let data = prepare_clipboard_data(&png).unwrap();
        assert_eq!(data.png, png, "PNG 源图应保留原始字节，不重新压缩");
        let decoded = image::load_from_memory(&data.png).unwrap().to_rgba8();
        assert_eq!(decoded.as_raw(), &rgba);
        let (_, _, dib_back) = dib_to_rgba(&data.dib).unwrap();
        assert_eq!(dib_back, rgba, "PNG 转出的 CF_DIB 像素应与原图一致");
    }

    #[test]
    #[ignore = "会动真实剪贴板；手动跑：cargo test real_clipboard_read_probe -- --ignored --nocapture"]
    fn real_clipboard_read_probe() {
        match read_image_from_clipboard(20 * 1024 * 1024) {
            ClipboardImageRead::Image { bytes, ext } => {
                let dims = png_dimensions(&bytes);
                eprintln!(
                    "[clip-probe] bitmap read OK: ext={ext} bytes={} dims={:?}",
                    bytes.len(),
                    dims
                );
            }
            ClipboardImageRead::Rejected(r) => eprintln!("[clip-probe] bitmap Rejected: {r}"),
            ClipboardImageRead::Absent => {
                eprintln!("[clip-probe] bitmap Absent (no PNG/DIB/DIBV5)");
                match read_image_file_from_clipboard(20 * 1024 * 1024) {
                    Some(ClipboardImageRead::Image { bytes, ext }) => {
                        eprintln!(
                            "[clip-probe] HDROP image file OK: ext={ext} bytes={}",
                            bytes.len()
                        );
                    }
                    Some(ClipboardImageRead::Rejected(r)) => {
                        eprintln!("[clip-probe] HDROP Rejected: {r}");
                    }
                    other => eprintln!("[clip-probe] HDROP none: {other:?}"),
                }
            }
        }
    }

    #[test]
    fn hdrop_路径列表解析支持宽字符与_ansi() {
        fn make(wide: bool, paths: &[&str]) -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(&20u32.to_le_bytes()); // pFiles 偏移
            out.extend_from_slice(&[0u8; 12]); // POINT + fNC
            out.extend_from_slice(&(if wide { 1u32 } else { 0 }).to_le_bytes()); // fWide
            if wide {
                for path in paths {
                    for unit in path.encode_utf16() {
                        out.extend_from_slice(&unit.to_le_bytes());
                    }
                    out.extend_from_slice(&0u16.to_le_bytes());
                }
                out.extend_from_slice(&0u16.to_le_bytes());
            } else {
                for path in paths {
                    out.extend_from_slice(path.as_bytes());
                    out.push(0);
                }
                out.push(0);
            }
            out
        }
        assert_eq!(
            parse_hdrop_paths(&make(true, &[r"C:\a\图.jpg"])),
            vec![r"C:\a\图.jpg".to_string()]
        );
        assert_eq!(
            parse_hdrop_paths(&make(true, &[r"C:\a.png", r"C:\b.webp"])),
            vec![r"C:\a.png".to_string(), r"C:\b.webp".to_string()]
        );
        assert_eq!(
            parse_hdrop_paths(&make(false, &[r"C:\a\b.png"])),
            vec![r"C:\a\b.png".to_string()]
        );
        assert!(parse_hdrop_paths(&[]).is_empty());
        assert!(parse_hdrop_paths(&[0u8; 10]).is_empty());
    }

    #[test]
    #[ignore = "会动真实剪贴板；手动跑：cargo test real_clipboard_write_probe -- --ignored --nocapture"]
    fn real_clipboard_write_probe() {
        // 4x3 渐变图
        let (w, h) = (4u32, 3u32);
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[(x * 60) as u8, (y * 80) as u8, 128, 255]);
            }
        }
        let png = encode_png(w, h, &rgba).unwrap();
        write_image_to_clipboard(&png).expect("write_image_to_clipboard 失败");
        eprintln!("[clip-probe] write OK: png bytes={}", png.len());
    }

    #[test]
    fn 手机发来的_jpeg_能解码并转成_png_与_dib_写入剪贴板() {
        // 8×6 渐变 RGB 图 → JPEG（手机照片常见格式）→ 我们的 prepare_clipboard_data
        let (w, h) = (8u32, 6u32);
        let mut rgb = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgb.extend_from_slice(&[(x * 30) as u8, (y * 40) as u8, 90]);
            }
        }
        let mut jpeg = Vec::new();
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90);
        image::ImageEncoder::write_image(encoder, &rgb, w, h, image::ExtendedColorType::Rgb8)
            .expect("生成测试 JPEG 失败");
        assert_eq!(super::super::protocol::sniff_image_ext(&jpeg), Some("jpg"));

        let data = prepare_clipboard_data(&jpeg).expect("JPEG 应能写入剪贴板");
        assert!(data.png.starts_with(&[0x89, 0x50, 0x4E, 0x47]));
        let from_png = image::load_from_memory(&data.png).unwrap().to_rgba8();
        assert_eq!(from_png.dimensions(), (w, h));
        let (dw, dh, from_dib) = dib_to_rgba(&data.dib).unwrap();
        assert_eq!((dw, dh), (w, h));
        assert_eq!(
            from_dib.as_slice(),
            from_png.as_raw().as_slice(),
            "写入剪贴板的 PNG 与 CF_DIB 像素必须一致"
        );
    }

    #[test]
    fn 不支持或损坏的图片字节给出中文原因() {
        assert!(prepare_clipboard_data(&[]).unwrap_err().contains("为空"));
        let err = prepare_clipboard_data(b"not an image at all").unwrap_err();
        assert!(err.contains("无法识别") || err.contains("解码"), "{err}");
        // HEIC 魔数：image 未启用该解码器，应明确说不支持
        let mut heic = vec![0u8; 32];
        heic[4..8].copy_from_slice(b"ftyp");
        heic[8..12].copy_from_slice(b"heic");
        let err = prepare_clipboard_data(&heic).unwrap_err();
        assert!(
            err.contains("暂不支持") || err.contains("无法识别"),
            "{err}"
        );
    }
}
