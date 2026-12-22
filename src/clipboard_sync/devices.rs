// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 HaiSeaman（BBVoxi 项目）
//! 本机身份、已配对设备表（`peers.json`）与本机设备名。
//!
//! 官方 `xime-p2p`（安卓当前使用的提交 `db9dbc8`）把设备表存储交给宿主：
//! 协议层只认 [`PeerBook`] 接口。这里提供文件实现：仍是宿主用户数据目录下的
//! `p2p/peers.json`，格式兼容旧版 `{ "version": 1, "peers": [...] }`，原子写盘；
//! 文件损坏时拒绝启动而不是悄悄清空（清空等于把所有设备退回未配对）。
//!
//! 身份文件 `p2p/identity.bin` 只由官方 [`xime_p2p::load_or_create_identity`] 读写；
//! 本模块不读取、不打印其中内容。Windows 上它位于 `%APPDATA%\BBVoxi\p2p`，继承
//! 当前用户配置目录的访问控制（仅当前用户 / 管理员 / SYSTEM 可访问）。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use xime_p2p::{Error, PairedPeer, PeerBook};

/// 配对表格式版本。与旧版官方 `PeerStore` 落盘格式一致，便于兼容。
const STORE_VERSION: u32 = 1;

/// BBVoxi 的 P2P 数据目录：`{用户配置目录}/BBVoxi/p2p`。
pub fn p2p_dir() -> Option<PathBuf> {
    crate::storage::data_dir().map(|dir| dir.join("p2p"))
}

/// 本机在对方设备列表里显示的名字。
///
/// 只用于界面辨认，不参与身份校验（身份一律用 did）。每次配对时现算，
/// 不额外写配置文件；改 Windows 计算机名后重新配对即可更新。
pub fn default_device_name() -> String {
    let raw = std::env::var("COMPUTERNAME").unwrap_or_default();
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(32)
        .collect();
    if cleaned.is_empty() {
        "Windows 电脑".to_string()
    } else {
        cleaned
    }
}

/// 日志里用的短设备标识（did 前 8 位）。
pub fn short_did(did: &str) -> String {
    did.chars().take(8).collect()
}

fn lock_error() -> Error {
    Error::Store("设备表锁不可用".into())
}

/// 文件版已配对设备表。
pub struct FilePeerBook {
    path: PathBuf,
    peers: Mutex<BTreeMap<String, PairedPeer>>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct StoreFile {
    version: u32,
    #[serde(default)]
    peers: Vec<PairedPeer>,
}

impl FilePeerBook {
    /// 从磁盘加载；文件不存在视为空表，存在但读不出 / 解析失败 / 版本过高则报错。
    pub fn open(path: PathBuf) -> Result<Self, String> {
        let peers = if path.exists() {
            let raw = std::fs::read_to_string(&path)
                .map_err(|e| format!("读取失败（{}）：{e}", path.display()))?;
            let file: StoreFile = serde_json::from_str(&raw)
                .map_err(|e| format!("解析失败（{}）：{e}。文件未改动", path.display()))?;
            if file.version > STORE_VERSION {
                return Err(format!(
                    "配对表版本 {} 高于本程序支持的 {STORE_VERSION}（{}）",
                    file.version,
                    path.display()
                ));
            }
            file.peers.into_iter().map(|p| (p.did.clone(), p)).collect()
        } else {
            BTreeMap::new()
        };
        Ok(Self {
            path,
            peers: Mutex::new(peers),
        })
    }

    /// 整个表写入临时文件、刷盘、改名覆盖；失败由调用方把内存回滚。
    fn save_locked(&self, peers: &BTreeMap<String, PairedPeer>) -> Result<(), Error> {
        let file = StoreFile {
            version: STORE_VERSION,
            peers: peers.values().cloned().collect(),
        };
        let bytes = serde_json::to_vec_pretty(&file)
            .map_err(|e| Error::Store(format!("序列化配对表失败：{e}")))?;
        crate::storage::atomic_write(&self.path, &bytes)
            .map_err(|e| Error::Store(format!("写入配对表失败（{}）：{e}", self.path.display())))
    }
}

/// 字节转小写 hex（避免为一个查找再引入依赖）。
fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

impl PeerBook for FilePeerBook {
    fn get(&self, did: &str) -> Option<PairedPeer> {
        self.peers.lock().ok()?.get(did).cloned()
    }

    fn by_x25519(&self, pub_x25519: &[u8; 32]) -> Option<PairedPeer> {
        let want = hex_lower(pub_x25519);
        let guard = self.peers.lock().ok()?;
        guard.values().find(|p| p.pub_x25519 == want).cloned()
    }

    fn all(&self) -> Vec<PairedPeer> {
        self.peers
            .lock()
            .map(|guard| guard.values().cloned().collect())
            .unwrap_or_default()
    }

    fn upsert(&self, peer: PairedPeer) -> Result<(), Error> {
        let mut guard = self.peers.lock().map_err(|_| lock_error())?;
        let did = peer.did.clone();
        let mut merged = peer;
        // 重配对更新信任锚，但不清掉学到的运行时连接信息（与官方 MemoryPeerBook 一致）。
        if let Some(existing) = guard.get(&did) {
            if merged.last_addr.is_none() {
                merged.last_addr = existing.last_addr.clone();
            }
            if merged.last_seen.is_none() {
                merged.last_seen = existing.last_seen;
            }
        }
        let previous = guard.insert(did.clone(), merged);
        if let Err(e) = self.save_locked(&guard) {
            match previous {
                Some(old) => {
                    guard.insert(did, old);
                }
                None => {
                    guard.remove(&did);
                }
            }
            crate::log::log(format!("P2P 设备表保存失败：{e}"));
            return Err(e);
        }
        Ok(())
    }

    fn remove(&self, did: &str) -> Result<bool, Error> {
        let mut guard = self.peers.lock().map_err(|_| lock_error())?;
        let Some(previous) = guard.remove(did) else {
            return Ok(false);
        };
        if let Err(e) = self.save_locked(&guard) {
            guard.insert(previous.did.clone(), previous);
            crate::log::log(format!("P2P 设备表保存失败：{e}"));
            return Err(e);
        }
        Ok(true)
    }

    fn set_last_addr(&self, did: &str, addr: &str) -> Result<(), Error> {
        let mut guard = self.peers.lock().map_err(|_| lock_error())?;
        let Some(peer) = guard.get_mut(did) else {
            return Err(Error::Store(format!("未找到已配对设备 {did}")));
        };
        if peer.last_addr.as_deref() == Some(addr) {
            return Ok(());
        }
        let old = peer.last_addr.replace(addr.to_string());
        if let Err(e) = self.save_locked(&guard) {
            if let Some(peer) = guard.get_mut(did) {
                peer.last_addr = old;
            }
            crate::log::log(format!("P2P 设备表保存失败：{e}"));
            return Err(e);
        }
        Ok(())
    }

    fn set_last_seen(&self, did: &str, at: i64) -> Result<(), Error> {
        let mut guard = self.peers.lock().map_err(|_| lock_error())?;
        let Some(peer) = guard.get_mut(did) else {
            return Err(Error::Store(format!("未找到已配对设备 {did}")));
        };
        if peer.last_seen.is_some_and(|prev| at <= prev) {
            return Ok(());
        }
        let old = peer.last_seen.replace(at);
        if let Err(e) = self.save_locked(&guard) {
            if let Some(peer) = guard.get_mut(did) {
                peer.last_seen = old;
            }
            crate::log::log(format!("P2P 设备表保存失败：{e}"));
            return Err(e);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xime_p2p::Identity;

    fn temp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bbvoxi-p2p-store-{}-{}-{tag}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        dir.join("p2p").join("peers.json")
    }

    fn peer(seed: u8, name: &str) -> PairedPeer {
        let id = Identity::from_seed(&[seed; 32]);
        PairedPeer::from_public(&id.public(name), None)
    }

    #[test]
    fn 设备表写入后可重新读取且字段完整() {
        let path = temp_path("roundtrip");
        let book = FilePeerBook::open(path.clone()).unwrap();
        assert!(book.all().is_empty());

        let p = peer(1, "手机");
        book.upsert(p.clone()).unwrap();
        book.set_last_addr(&p.did, "192.168.1.23:47821").unwrap();
        book.set_last_seen(&p.did, 1_700_000_000).unwrap();

        let reloaded = FilePeerBook::open(path.clone()).unwrap();
        let got = reloaded.get(&p.did).expect("重新加载后应还能查到设备");
        assert_eq!(got.name, "手机");
        assert_eq!(got.pub_ed, p.pub_ed);
        assert_eq!(got.pub_x25519, p.pub_x25519);
        assert_eq!(got.last_addr.as_deref(), Some("192.168.1.23:47821"));
        assert_eq!(got.last_seen, Some(1_700_000_000));
        assert_eq!(reloaded.all().len(), 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn 按_x25519_公钥能反查到设备() {
        let path = temp_path("x25519");
        let book = FilePeerBook::open(path.clone()).unwrap();
        let p = peer(2, "电脑");
        let x: [u8; 32] = hex_decode_32(&p.pub_x25519);
        book.upsert(p.clone()).unwrap();
        assert_eq!(book.by_x25519(&x).unwrap().did, p.did);
        assert!(book.by_x25519(&[0u8; 32]).is_none());
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    fn hex_decode_32(s: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, chunk) in s.as_bytes().chunks(2).enumerate() {
            out[i] = u8::from_str_radix(std::str::from_utf8(chunk).unwrap(), 16).unwrap();
        }
        out
    }

    #[test]
    fn 重配对保留上次地址与在线时间但更新名字() {
        let path = temp_path("merge");
        let book = FilePeerBook::open(path.clone()).unwrap();
        let p = peer(3, "旧名字");
        let did = p.did.clone();
        book.upsert(p.clone()).unwrap();
        book.set_last_addr(&did, "10.0.0.9:47821").unwrap();
        book.set_last_seen(&did, 100).unwrap();

        let mut renamed = p.clone();
        renamed.name = "新名字".into();
        book.upsert(renamed).unwrap();

        let got = book.get(&did).unwrap();
        assert_eq!(got.name, "新名字");
        assert_eq!(got.last_addr.as_deref(), Some("10.0.0.9:47821"));
        assert_eq!(got.last_seen, Some(100));
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn 删除设备会落盘且旧设备不再存在() {
        let path = temp_path("remove");
        let book = FilePeerBook::open(path.clone()).unwrap();
        let p = peer(4, "旧手机");
        let did = p.did.clone();
        book.upsert(p).unwrap();
        assert!(book.remove(&did).unwrap());
        assert!(!book.remove(&did).unwrap());
        assert!(FilePeerBook::open(path.clone()).unwrap().all().is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn 损坏的配对表报错且不覆盖原文件() {
        let path = temp_path("corrupt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"{ not json").unwrap();
        let err = FilePeerBook::open(path.clone())
            .err()
            .expect("解析失败必须报错");
        assert!(err.contains("解析失败"), "错误应说清原因：{err}");
        assert_eq!(std::fs::read(&path).unwrap(), b"{ not json");
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn 高版本配对表被拒绝() {
        let path = temp_path("version");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"version":99,"peers":[]}"#).unwrap();
        let err = FilePeerBook::open(path).err().expect("高版本应被拒绝");
        assert!(err.contains("版本 99"));
    }

    #[test]
    fn 未配对设备不能写入地址() {
        let path = temp_path("unpaired");
        let book = FilePeerBook::open(path.clone()).unwrap();
        assert!(book.set_last_addr("deadbeef", "1.2.3.4:1").is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn 设备名非空且干净() {
        let name = default_device_name();
        assert!(!name.trim().is_empty());
        assert!(name.chars().count() <= 32);
        assert!(!name.chars().any(char::is_control));
    }
}
