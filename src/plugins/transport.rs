//! 子进程管道上的 NDJSON 帧读写。
//!
//! 所有读写都带**硬上限**：单行超过协议上限（[`crate::plugins::protocol::MAX_MESSAGE_BYTES`]）
//! 立即报错，不继续往内存里攒数据 —— 损坏或恶意插件不能靠一行超长 JSON 把主程序撑爆。
//! 读取用 `BufRead::fill_buf` 手工扫描换行，而不是 `read_line`（后者没有上限）。

#[cfg(test)]
use std::io::Write;
use std::io::{self, BufRead};

/// 读一帧时可能出现的错误。
#[derive(Debug)]
pub enum FrameError {
    Io(io::Error),
    /// 单行超过上限（调用方应直接把插件判为协议错误并终止进程）。
    TooLarge,
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "读取管道失败：{e}"),
            Self::TooLarge => write!(f, "插件发出的单条消息超过上限"),
        }
    }
}

/// 从 `reader` 读一行（不含换行符，去掉行尾 `\r`）。
///
/// - `Ok(None)`：干净的 EOF（没有残留半截数据）；
/// - `Err(Io(UnexpectedEof))`：读到一半进程断开，残留数据不完整；
/// - `Err(TooLarge)`：这一行超过 `max` 字节。
pub fn read_frame<R: BufRead>(reader: &mut R, max: usize) -> Result<Option<Vec<u8>>, FrameError> {
    let mut out: Vec<u8> = Vec::new();
    loop {
        let buf = reader.fill_buf().map_err(FrameError::Io)?;
        if buf.is_empty() {
            if out.is_empty() {
                return Ok(None);
            }
            // 没有换行就 EOF：不把半截帧当正常消息
            return Err(FrameError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "插件在消息中途断开",
            )));
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            if out.len() + pos > max {
                return Err(FrameError::TooLarge);
            }
            out.extend_from_slice(&buf[..pos]);
            reader.consume(pos + 1);
            if out.last() == Some(&b'\r') {
                out.pop();
            }
            return Ok(Some(out));
        }
        let n = buf.len();
        if out.len() + n > max {
            return Err(FrameError::TooLarge);
        }
        out.extend_from_slice(buf);
        reader.consume(n);
    }
}

/// 写一帧（自动补换行并 flush），并检查大小上限。
/// 目前生产路径直接走 `Shared::write_line`（一次加锁写完），这是对应的测试/工具版本。
#[cfg(test)]
pub fn write_frame<W: Write>(writer: &mut W, payload: &[u8], max: usize) -> io::Result<()> {
    if payload.len() + 1 > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("消息超过上限（{} > {max} 字节）", payload.len() + 1),
        ));
    }
    writer.write_all(payload)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn read_all(bytes: &[u8], max: usize) -> Vec<Result<Option<Vec<u8>>, FrameError>> {
        let mut r = io::BufReader::new(Cursor::new(bytes.to_vec()));
        let mut out = Vec::new();
        loop {
            let item = read_frame(&mut r, max);
            match &item {
                Ok(None) => {
                    out.push(item);
                    break;
                }
                Err(FrameError::Io(e)) if e.kind() == io::ErrorKind::Other => {
                    out.push(item);
                    break;
                }
                _ => out.push(item),
            }
        }
        out
    }

    #[test]
    fn reads_multiple_lines_and_crlf_and_clean_eof() {
        let bytes = b"{\"a\":1}\n{\"b\":2}\r\n\nlast";
        let mut r = io::BufReader::new(Cursor::new(&bytes[..]));
        assert_eq!(read_frame(&mut r, 1024).unwrap().unwrap(), b"{\"a\":1}");
        assert_eq!(read_frame(&mut r, 1024).unwrap().unwrap(), b"{\"b\":2}");
        assert_eq!(read_frame(&mut r, 1024).unwrap().unwrap(), b"");
        // 最后一行没有换行就到 EOF：按不完整帧报错，不静默丢
        match read_frame(&mut r, 1024) {
            Err(FrameError::Io(e)) => assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof),
            other => panic!("应报不完整帧：{other:?}"),
        }
        // 换行后干净 EOF
        let mut r = io::BufReader::new(Cursor::new(b"ok\n"));
        assert_eq!(read_frame(&mut r, 1024).unwrap().unwrap(), b"ok");
        assert!(matches!(read_frame(&mut r, 1024), Ok(None)));
    }

    #[test]
    fn empty_input_is_clean_eof() {
        let mut r = io::BufReader::new(Cursor::new(Vec::new()));
        assert!(matches!(read_frame(&mut r, 16), Ok(None)));
    }

    #[test]
    fn oversized_line_is_rejected_without_unbounded_buffering() {
        let big = format!("{}\n", "x".repeat(200));
        let mut r = io::BufReader::new(Cursor::new(big.into_bytes()));
        match read_frame(&mut r, 100) {
            Err(FrameError::TooLarge) => {}
            other => panic!("应报 TooLarge：{other:?}"),
        }
        // 恰好等于上限可以通过
        let ok = format!("{}\n", "y".repeat(100));
        let mut r = io::BufReader::new(Cursor::new(ok.into_bytes()));
        assert_eq!(read_frame(&mut r, 100).unwrap().unwrap().len(), 100);
        // 一行超过上限、但分多次 fill_buf 到达（模拟小缓冲）：同样拒绝
        let mut reader = io::BufReader::with_capacity(8, Cursor::new("z".repeat(64).into_bytes()));
        assert!(matches!(
            read_frame(&mut reader, 16),
            Err(FrameError::TooLarge)
        ));
    }

    #[test]
    fn write_frame_roundtrip_and_limit() {
        let mut buf = Vec::new();
        write_frame(&mut buf, b"{\"ok\":true}", 1024).unwrap();
        assert_eq!(buf, b"{\"ok\":true}\n");
        let mut buf = Vec::new();
        let err = write_frame(&mut buf, &[b'a'; 10], 10).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        // 写失败发生在超限检查时：没有任何字节落进输出
        assert!(buf.is_empty());
        // 空行也接受
        let _ = read_all(b"\n", 16);
        let mut buf = Vec::new();
        write_frame(&mut buf, b"", 16).unwrap();
        assert_eq!(buf, b"\n");
    }
}
