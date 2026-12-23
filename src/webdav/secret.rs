// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! WebDAV 密码本地加密：Windows DPAPI（绑定当前 Windows 用户）。
//!
//! 配置文件 `config.json` 里只保存 Base64 的 DPAPI 密文，绝不写明文密码；
//! 换电脑或换 Windows 账户后无法解密，需要重新填写密码。
//! 加解密失败时返回错误（调用方据此阻止保存），日志与错误消息里都不打印密码或密文。

use anyhow::{anyhow, Result};
use base64::Engine as _;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

fn blob_from(data: &mut [u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_mut_ptr(),
    }
}

/// 把 DPAPI 输出缓冲区拷出来并释放系统分配的内存。
unsafe fn copy_and_free(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if out.pbData.is_null() || out.cbData == 0 {
        if !out.pbData.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(out.pbData as *mut core::ffi::c_void)));
            }
        }
        return Vec::new();
    }
    let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    unsafe {
        let _ = LocalFree(Some(HLOCAL(out.pbData as *mut core::ffi::c_void)));
    }
    bytes
}

/// 加密密码为 Base64 文本（空密码返回空串）。失败返回错误，绝不回退成明文保存。
pub fn protect(password: &str) -> Result<String> {
    if password.is_empty() {
        return Ok(String::new());
    }
    let mut input = password.as_bytes().to_vec();
    let in_blob = blob_from(&mut input);
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &in_blob,
            windows::core::PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
        .map_err(|e| anyhow!("DPAPI 加密失败：{e}"))?;
    }
    let bytes = unsafe { copy_and_free(out) };
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// 解密 Base64 的 DPAPI 密文（空串返回空串）。
pub fn unprotect(encoded: &str) -> Result<String> {
    let trimmed = encoded.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let mut input = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .map_err(|_| anyhow!("密码密文格式不正确"))?;
    let in_blob = blob_from(&mut input);
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
        .map_err(|e| anyhow!("DPAPI 解密失败：{e}"))?;
    }
    let bytes = unsafe { copy_and_free(out) };
    String::from_utf8(bytes).map_err(|_| anyhow!("密码内容不是合法的 UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 空密码不加密直接返回空串() {
        assert_eq!(protect("").unwrap(), "");
        assert_eq!(unprotect("").unwrap(), "");
        assert_eq!(unprotect("   ").unwrap(), "");
    }

    #[test]
    fn 密码加密后能原样解回且密文不含明文() {
        let password = "s3cret-密码-!@#";
        let enc = protect(password).unwrap();
        assert!(!enc.is_empty());
        assert!(!enc.contains("s3cret"), "密文里不能出现明文片段");
        assert_ne!(enc, password);
        assert_eq!(unprotect(&enc).unwrap(), password);
        // 二次加密同一密码得到不同密文（DPAPI 随机盐）
        assert_ne!(protect(password).unwrap(), enc);
    }

    #[test]
    fn 损坏或伪造的密文解密失败且不崩溃() {
        assert!(unprotect("not-base64!!!").is_err());
        assert!(unprotect("aGVsbG8=").is_err());
        let err = unprotect("aGVsbG8=").unwrap_err().to_string();
        assert!(!err.contains("hello"), "错误消息不能泄露解码后的内容");
    }
}
