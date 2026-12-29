//! 本机数据目录与原子写盘工具：配置 / 统计 / 历史三处共用同一份。
//!
//! 以前三处各写一套「临时文件 + 落盘 + 改名」，其中配置那条在写临时文件中途
//! 失败时还会把带明文 API Key 的半截临时文件留在磁盘上；收成一处后行为一致：
//! 要么完整替换成功，要么清理临时文件、旧文件原封不动。

use std::path::{Path, PathBuf};

/// 程序的数据目录：`{系统配置目录}/BBVoxi`
///
/// 单元测试下严禁访问真实用户目录（与 `log.rs` 防止污染真实日志同一原则）：
/// 曾有 UI 单测误点「保存」，直接覆盖了真实的 `%APPDATA%\BBVoxi\config.json`。
/// 测试必须显式注入临时路径，而不是回落到这里。
pub fn data_dir() -> Option<PathBuf> {
    if cfg!(test) {
        panic!("单元测试禁止调用 storage::data_dir() 访问真实用户数据目录，请显式传入临时路径");
    }
    dirs::config_dir().map(|d| d.join("BBVoxi"))
}

/// 原子写用的临时文件路径：`{原文件名}.{进程id}.tmp`。
///
/// 文件名必须带进程 id：两个实例同时保存时会各写各的临时文件，不会互相覆盖
/// 写到一半的内容，也就不会把半截文件改名成正式配置。
pub fn temp_path(path: &Path) -> PathBuf {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("data");
    path.with_file_name(format!("{stem}.{}.tmp", std::process::id()))
}

/// 原子写文件：先写同目录临时文件并刷盘，成功后再改名覆盖目标。
/// 任何一步失败都会删掉临时文件并返回错误，旧文件保持原样。
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = temp_path(path);
    let written = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut f, bytes)?;
        // 先落盘再改名：只改名不落盘的话，断电时"改名成功、数据还在缓存里"，
        // 留下的就是一个 0 字节的正式文件。
        f.sync_all()
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// 给已存在但读不出来/解析失败的数据文件留一份不覆盖旧备份的副本（`.json.bad`、`.json.bad.2`…）。
pub fn backup_bad_file(path: &Path) -> std::io::Result<PathBuf> {
    let first = path.with_extension("json.bad");
    if !first.exists() {
        std::fs::copy(path, &first)?;
        return Ok(first);
    }
    for n in 2..=9999u32 {
        let candidate = path.with_extension(format!("json.bad.{n}"));
        if !candidate.exists() {
            std::fs::copy(path, &candidate)?;
            return Ok(candidate);
        }
    }
    // 极端情况（1 万份坏文件备份都占满了）：带进程号兜底，绝不覆盖最早那份可恢复的备份
    let fallback = path.with_extension(format!("json.bad.{}", std::process::id()));
    std::fs::copy(path, &fallback)?;
    Ok(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bbvoxi-storage-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn atomic_write_replaces_file_and_leaves_no_temp() {
        let dir = test_dir("ok");
        let path = dir.join("data.json");
        atomic_write(&path, b"first").unwrap();
        atomic_write(&path, b"second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        assert!(!temp_path(&path).exists(), "成功后不能残留临时文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 改名失败（目标是个目录）时：临时文件要被清掉，不能留在磁盘上
    #[test]
    fn atomic_write_cleans_temp_when_rename_fails() {
        let dir = test_dir("fail");
        let path = dir.join("data.json");
        std::fs::create_dir_all(&path).unwrap();
        assert!(
            atomic_write(&path, b"payload").is_err(),
            "目标是目录时改名必然失败"
        );
        assert!(
            !temp_path(&path).exists(),
            "失败后临时文件必须删掉，不能留在磁盘上"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[should_panic(expected = "单元测试禁止调用 storage::data_dir()")]
    fn data_dir_refuses_real_user_dir_in_tests() {
        let _ = data_dir();
    }
}
