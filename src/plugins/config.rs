//! 插件用户配置存储：与插件程序目录彻底分离，统一放在 `%APPDATA%\BBVoxi\plugins\<id>\<config_file>`。
//!
//! 读写规则与主程序其它数据文件保持一致：
//! - 原子写盘（复用 `storage::atomic_write`），失败不留下半截文件；
//! - 单文件大小上限（协议里的 `MAX_CONFIG_BYTES`），拒绝无限膨胀；
//! - 损坏的配置文件先另存为 `.json.bad` / `.json.bad.N` 再按空配置继续，不让一个坏文件卡死插件。

use serde_json::Value;
use std::path::{Path, PathBuf};

use super::protocol::MAX_CONFIG_BYTES;

/// 插件用户数据根目录：`%APPDATA%\BBVoxi\plugins`。
pub fn plugins_data_root() -> Option<PathBuf> {
    crate::storage::data_dir().map(|d| d.join("plugins"))
}

/// 某个插件的用户配置目录：`%APPDATA%\BBVoxi\plugins\<id>`。
pub fn plugin_data_dir(plugin_id: &str) -> Option<PathBuf> {
    plugins_data_root().map(|root| root.join(plugin_id))
}

/// 插件自身配置文件的读写句柄。
#[derive(Debug, Clone)]
pub struct PluginConfigStore {
    plugin_id: String,
    file: PathBuf,
}

impl PluginConfigStore {
    /// 按系统数据目录创建（正式运行用）。
    pub fn for_plugin(plugin_id: &str, config_file: &str) -> Result<Self, String> {
        let dir = plugin_data_dir(plugin_id).ok_or_else(|| "无法定位系统配置目录".to_string())?;
        Ok(Self::at(plugin_id, dir.join(config_file)))
    }

    /// 指定完整路径创建（测试与特殊场景用）。
    pub fn at(plugin_id: &str, file: PathBuf) -> Self {
        Self {
            plugin_id: plugin_id.to_string(),
            file,
        }
    }

    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// 配置所在目录（界面的「打开插件配置目录」用）。
    pub fn dir(&self) -> Option<&Path> {
        self.file.parent()
    }

    /// 读取配置：文件不存在返回 `Null`；损坏则先另存坏文件副本再返回 `Null`（并写日志），
    /// 绝不让一个坏夹具把插件启动流程卡死。
    pub fn load(&self) -> Value {
        let meta = match std::fs::metadata(&self.file) {
            Ok(m) => m,
            Err(_) => return Value::Null,
        };
        if !meta.is_file() {
            return Value::Null;
        }
        if meta.len() > MAX_CONFIG_BYTES as u64 {
            crate::log::log(format!(
                "插件 {} 的配置文件过大（{} 字节 > {}），按空配置处理",
                self.plugin_id,
                meta.len(),
                MAX_CONFIG_BYTES
            ));
            // 超大文件不复制备份，避免把空间再占一份；直接按空配置，下次保存会覆盖
            return Value::Null;
        }
        let text = match std::fs::read_to_string(&self.file) {
            Ok(t) => t,
            Err(e) => {
                crate::log::log(format!(
                    "插件 {} 的配置文件读取失败（{e}），按空配置处理",
                    self.plugin_id
                ));
                return Value::Null;
            }
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(v) => v,
            Err(e) => {
                let backup = crate::storage::backup_bad_file(&self.file)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|be| format!("另存失败：{be}"));
                crate::log::log(format!(
                    "插件 {} 的配置文件损坏（{e}），已另存为 {backup}，按空配置继续",
                    self.plugin_id
                ));
                Value::Null
            }
        }
    }

    /// 保存配置（必须是 JSON 对象，原子写盘，受大小上限约束）。
    pub fn save(&self, value: &Value) -> Result<(), String> {
        if !value.is_object() {
            return Err("插件配置必须是 JSON 对象".into());
        }
        let bytes = serde_json::to_vec_pretty(value).map_err(|e| format!("序列化配置失败：{e}"))?;
        if bytes.len() > MAX_CONFIG_BYTES {
            return Err(format!(
                "插件配置过大（{} > {} 字节）",
                bytes.len(),
                MAX_CONFIG_BYTES
            ));
        }
        crate::storage::atomic_write(&self.file, &bytes)
            .map_err(|e| format!("写入插件配置失败：{e}"))
    }

    /// 确保配置目录存在（首次保存前/打开目录时用）。
    pub fn ensure_dir(&self) -> std::io::Result<()> {
        if let Some(dir) = self.dir() {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bbvoxi-plugin-config-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_config_loads_as_null() {
        let dir = temp_dir("missing");
        let store = PluginConfigStore::at("demo", dir.join("config.json"));
        assert_eq!(store.load(), Value::Null);
        assert_eq!(store.plugin_id(), "demo");
        assert_eq!(store.file(), dir.join("config.json"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_load_roundtrip_and_atomic_overwrite() {
        let dir = temp_dir("roundtrip");
        let store = PluginConfigStore::at("demo", dir.join("sub").join("config.json"));
        let cfg = json!({"theme": "dark", "count": 3, "nested": {"a": [1, 2]}});
        store.save(&cfg).unwrap();
        assert_eq!(store.load(), cfg);
        let cfg2 = json!({"theme": "light"});
        store.save(&cfg2).unwrap();
        assert_eq!(store.load(), cfg2);
        // 不残留临时文件
        let leftovers: Vec<_> = std::fs::read_dir(dir.join("sub"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "原子写盘后不应残留临时文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_config_is_backed_up_and_reset_not_fatal() {
        let dir = temp_dir("corrupt");
        let file = dir.join("config.json");
        std::fs::write(&file, "{ this is not json").unwrap();
        let store = PluginConfigStore::at("demo", file.clone());
        assert_eq!(store.load(), Value::Null, "损坏配置按空配置继续");
        let bad = dir.join("config.json.bad");
        assert!(bad.exists(), "损坏配置必须先另存坏文件副本");
        // 第二次损坏再另存，不覆盖上一份坏文件副本
        std::fs::write(&file, "still broken").unwrap();
        assert_eq!(store.load(), Value::Null);
        assert!(dir.join("config.json.bad.2").exists());
        // 恢复可用
        store.save(&json!({"ok": true})).unwrap();
        assert_eq!(store.load(), json!({"ok": true}));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_rejects_non_object_and_oversized_config() {
        let dir = temp_dir("limits");
        let store = PluginConfigStore::at("demo", dir.join("config.json"));
        assert!(store.save(&json!([1, 2, 3])).is_err());
        assert!(store.save(&json!("text")).is_err());
        assert!(store.save(&Value::Null).is_err());
        // 超限配置被拒，且不会留下文件
        let big = json!({"blob": "x".repeat(MAX_CONFIG_BYTES)});
        let err = store.save(&big).unwrap_err();
        assert!(err.contains("过大"), "{err}");
        assert!(!store.file().exists(), "写入被拒时不能留下半截配置");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_existing_config_is_ignored_safely() {
        let dir = temp_dir("oversized");
        let file = dir.join("config.json");
        std::fs::write(&file, "x".repeat(MAX_CONFIG_BYTES + 10)).unwrap();
        let store = PluginConfigStore::at("demo", file);
        assert_eq!(store.load(), Value::Null);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_dir_creates_parent() {
        let dir = temp_dir("ensure");
        let store = PluginConfigStore::at("demo", dir.join("deep").join("config.json"));
        store.ensure_dir().unwrap();
        assert!(dir.join("deep").is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
