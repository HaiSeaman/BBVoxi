//! 配置备份：把整份配置导出成 JSON 到软件所在目录，再一键导入恢复。
//!
//! 只包含配置（三家 API Key / 接口地址 / 模型、快捷键、主题、悬浮条、提示音、
//! 麦克风、个人词典、敏感词、设备互联与 WebDAV 开关等）；不含统计和历史记录。
//! 备份文件里 API Key 是明文，界面会提醒主人不要外传；
//! WebDAV 密码**不进入备份**（明文与 DPAPI 密文都不导出），导入后需要重新填写。

use crate::config::Config;
use crate::storage::atomic_write;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const BACKUP_FORMAT: &str = "bbvoxi-backup";
const BACKUP_VERSION: u32 = 1;
/// 备份固定放在 exe 同目录，文件名固定，导出覆盖、导入读它
pub const BACKUP_FILE_NAME: &str = "bbvoxi-backup.json";

/// 云端完整备份格式标识（与只含配置的本地备份 `bbvoxi-backup` 区分）
const FULL_BACKUP_FORMAT: &str = "bbvoxi-full-backup";
const FULL_BACKUP_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
struct BackupFile {
    format: String,
    format_version: u32,
    exported_at: String,
    app_version: String,
    config: Config,
}

/// 读出来的备份（弹窗确认用）
#[derive(Debug, Clone)]
pub struct ImportPreview {
    pub config: Config,
    pub exported_at: String,
    pub app_version: String,
    pub path: PathBuf,
}

impl ImportPreview {
    pub fn hotword_count(&self) -> usize {
        crate::asr::hotword_list(&self.config.options.hotwords).len()
    }
    pub fn sensitive_count(&self) -> usize {
        crate::asr::hotword_list(&self.config.options.sensitive_words).len()
    }
    pub fn has_any_key(&self) -> bool {
        !self.config.qwen.api_key.trim().is_empty()
            || !self.config.doubao.api_key.trim().is_empty()
            || !self.config.tencent.app_id.trim().is_empty()
            || !self.config.tencent.secret_id.trim().is_empty()
            || !self.config.tencent.secret_key.trim().is_empty()
            // 旧版 TokenHub 的 Key 实时接口不用，但备份里确实含密钥，预览不能谎称没有。
            || !self.config.tencent.api_key.trim().is_empty()
    }
}

/// 默认备份文件路径：`{exe 所在目录}/bbvoxi-backup.json`
pub fn default_path() -> Result<PathBuf> {
    if cfg!(test) {
        panic!("单元测试禁止调用 backup::default_path() 访问程序目录，请使用带路径的内部函数");
    }
    let exe = std::env::current_exe().context("无法定位当前程序的位置")?;
    let dir = exe
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .context("无法定位当前程序所在的文件夹")?;
    Ok(dir.join(BACKUP_FILE_NAME))
}

/// 把当前配置导出到默认备份路径
pub fn export(cfg: &Config) -> Result<PathBuf> {
    let path = default_path()?;
    write_backup(cfg, &path)?;
    Ok(path)
}

fn write_backup(cfg: &Config, path: &Path) -> Result<()> {
    let mut exported = cfg.clone();
    // 安全取舍：WebDAV 密码属于登录凭据，既不以明文也不以 DPAPI 密文进入备份
    exported.webdav.clear_password();
    let file = BackupFile {
        format: BACKUP_FORMAT.to_string(),
        format_version: BACKUP_VERSION,
        exported_at: crate::history::now_local_timestamp(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        config: exported,
    };
    let json = serde_json::to_string_pretty(&file).context("序列化配置备份失败")?;
    atomic_write(path, json.as_bytes())
        .with_context(|| format!("写入备份文件失败：{}", path.display()))?;
    Ok(())
}

/// 读取默认路径的备份供确认弹窗展示
pub fn preview_default() -> Result<ImportPreview> {
    let path = default_path()?;
    read_backup(&path)
}

fn read_backup(path: &Path) -> Result<ImportPreview> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!("没找到备份文件：{}（请先点「导出配置」）", path.display())
        }
        Err(e) => return Err(e).with_context(|| format!("读取备份文件失败：{}", path.display())),
    };
    let raw: serde_json::Value =
        serde_json::from_str(&text).context("备份文件不是合法的 JSON（可能已损坏）")?;
    if raw.get("format").and_then(|v| v.as_str()) != Some(BACKUP_FORMAT) {
        bail!("这不是 BBVoxi 的配置备份文件");
    }
    // 版本号必须在反序列化完整 Config 之前检查：未来新版备份里可能有本版不认识的
    // 枚举值/字段，先解析 config 会报成「内容不完整或格式不对」，误导主人以为备份坏了。
    let version_num = raw
        .get("format_version")
        .and_then(|v| v.as_u64())
        .context("备份文件缺少有效的 format_version")?;
    if version_num > BACKUP_VERSION as u64 {
        bail!(
            "备份文件版本较新（v{}），当前软件最高支持 v{}，请先升级软件",
            version_num,
            BACKUP_VERSION
        );
    }
    if version_num == 0 {
        bail!("备份文件版本无效（0）");
    }
    let file: BackupFile = serde_json::from_value(raw).context("备份文件内容不完整或格式不对")?;
    if file.format_version != version_num as u32 {
        bail!("备份文件版本号格式不正确");
    }
    let config = crate::config::normalize_imported(file.config);
    crate::hotkey::parse(&config.hotkey).context("备份里的快捷键格式无效，已拒绝导入")?;
    Ok(ImportPreview {
        config,
        exported_at: file.exported_at,
        app_version: file.app_version,
        path: path.to_path_buf(),
    })
}

// —— 云端完整备份（配置 + 历史记录 + 性能统计）——

/// 落盘的完整备份文件结构：比本地配置备份多了历史记录与性能统计。
#[derive(Debug, Serialize, Deserialize)]
struct FullBackupFile {
    format: String,
    format_version: u32,
    exported_at: String,
    app_version: String,
    config: Config,
    #[serde(default)]
    history: HistoryFile,
    #[serde(default)]
    perf: serde_json::Value,
}

/// 历史记录落盘结构（与 history.json 同构）
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct HistoryFile {
    entries: Vec<crate::history::Entry>,
}

/// 云端完整备份解析并校验后的结果（恢复确认弹窗用）
#[derive(Debug, Clone)]
pub struct FullBackupPreview {
    pub config: Config,
    pub exported_at: String,
    pub app_version: String,
    pub history: Vec<crate::history::Entry>,
    pub perf: serde_json::Value,
}

impl FullBackupPreview {
    pub fn hotword_count(&self) -> usize {
        crate::asr::hotword_list(&self.config.options.hotwords).len()
    }
    pub fn sensitive_count(&self) -> usize {
        crate::asr::hotword_list(&self.config.options.sensitive_words).len()
    }
    pub fn has_any_key(&self) -> bool {
        !self.config.qwen.api_key.trim().is_empty()
            || !self.config.doubao.api_key.trim().is_empty()
            || !self.config.tencent.app_id.trim().is_empty()
            || !self.config.tencent.secret_id.trim().is_empty()
            || !self.config.tencent.secret_key.trim().is_empty()
            || !self.config.tencent.api_key.trim().is_empty()
    }
    pub fn history_count(&self) -> usize {
        self.history.len()
    }
}

/// 把当前全部数据打包成云端完整备份 JSON。
///
/// 与本地配置备份同一安全口径：**WebDAV 密码（明文与 DPAPI 密文）不进入备份**；
/// 三家 API Key 是明文（恢复后要能直接使用），界面会提醒主人不要外传备份文件。
pub fn build_full_backup(
    cfg: &Config,
    history: &[crate::history::Entry],
    perf: serde_json::Value,
) -> Result<Vec<u8>> {
    let mut exported = cfg.clone();
    exported.webdav.clear_password();
    let mut entries = history.to_vec();
    entries.truncate(crate::history::MAX_ENTRIES);
    let file = FullBackupFile {
        format: FULL_BACKUP_FORMAT.to_string(),
        format_version: FULL_BACKUP_VERSION,
        exported_at: crate::history::now_local_timestamp(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        config: exported,
        history: HistoryFile { entries },
        perf,
    };
    serde_json::to_vec_pretty(&file).context("序列化云端备份失败")
}

/// 解析并校验从云端下载的完整备份：格式、版本、配置（含快捷键）、历史、性能统计
/// 全部先校验通过，才允许主人确认覆盖本机数据。
pub fn parse_full_backup(bytes: &[u8]) -> Result<FullBackupPreview> {
    let raw: serde_json::Value =
        serde_json::from_slice(bytes).context("云端备份不是合法的 JSON（可能已损坏）")?;
    if raw.get("format").and_then(|v| v.as_str()) != Some(FULL_BACKUP_FORMAT) {
        bail!("这不是 BBVoxi 的云端完整备份文件");
    }
    // 版本号先于完整反序列化检查：未来新版备份里出现本版不认识的字段时，
    // 要提示「版本较新，请先升级软件」，而不是误导成「内容格式不对」。
    let version_num = raw
        .get("format_version")
        .and_then(|v| v.as_u64())
        .context("云端备份缺少有效的 format_version")?;
    if version_num > FULL_BACKUP_VERSION as u64 {
        bail!(
            "云端备份版本较新（v{}），当前软件最高支持 v{}，请先升级软件",
            version_num,
            FULL_BACKUP_VERSION
        );
    }
    if version_num == 0 {
        bail!("云端备份版本无效（0）");
    }
    let file: FullBackupFile =
        serde_json::from_value(raw).context("云端备份内容不完整或格式不对")?;
    if file.format_version != version_num as u32 {
        bail!("云端备份版本号格式不正确");
    }
    let config = crate::config::normalize_imported(file.config);
    crate::hotkey::parse(&config.hotkey).context("云端备份里的快捷键格式无效，已拒绝恢复")?;
    crate::perf::validate_backup_json(&file.perf)
        .map_err(|e| anyhow::anyhow!("云端备份里的性能统计无效：{e}"))?;
    let mut history = file.history.entries;
    history.truncate(crate::history::MAX_ENTRIES);
    Ok(FullBackupPreview {
        config,
        exported_at: file.exported_at,
        app_version: file.app_version,
        history,
        perf: file.perf,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bbvoxi-backup-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join(BACKUP_FILE_NAME)
    }

    fn sample_cfg() -> Config {
        Config {
            provider: crate::config::Provider::Doubao,
            hotkey: "ctrl+alt+space".into(),
            qwen: crate::config::QwenConfig {
                api_key: "sk-qwen-test".into(),
                model: "qwen-audio-3.1-asr-flash-message".into(),
                base_url: "wss://example.com/api".into(),
                base_url_v4: "wss://ws-example.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference"
                    .into(),
            },
            doubao: crate::config::DoubaoConfig {
                api_key: "sk-doubao-test".into(),
                resource_id: "vol.custom".into(),
                delay: crate::config::DoubaoDelay::Low,
            },
            tencent: crate::config::TencentConfig {
                app_id: "1259223000".into(),
                secret_id: "AKIDtest".into(),
                secret_key: "secret-test".into(),
                ..Default::default()
            },
            options: crate::config::Options {
                hotwords: "宝可梦,张三丰".into(),
                sensitive_words: "密码,身份证".into(),
                hotwords_enabled: false,
                qwen_history_context_enabled: true,
                qwen_history_context_count: 5,
                qwen_vad_model: crate::config::QWEN_VAD_FAR.into(),
                qwen_smooth_level: 2,
                qwen_smooth_prompt: "去掉重复，保留原数字".into(),
                smooth: true,
                sound_volume: 135,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn export_then_import_roundtrip_restores_every_config_field() {
        let path = temp_path("roundtrip");
        let cfg = sample_cfg();
        write_backup(&cfg, &path).unwrap();
        let preview = read_backup(&path).unwrap();
        assert_eq!(
            preview.config,
            crate::config::normalize_imported(cfg.clone())
        );
        assert_eq!(preview.hotword_count(), 2);
        assert_eq!(preview.sensitive_count(), 2);
        assert!(preview.has_any_key());
        assert!(!preview.exported_at.is_empty());
        assert_eq!(preview.app_version, env!("CARGO_PKG_VERSION"));
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("sk-qwen-test"), "导出的是可恢复的明文配置");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn rejects_wrong_format_corrupt_and_bad_hotkey() {
        let path = temp_path("bad");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        std::fs::write(&path, "{\"format\":\"other\",\"format_version\":1}").unwrap();
        let err = read_backup(&path).unwrap_err().to_string();
        assert!(err.contains("不是 BBVoxi"), "{err}");

        std::fs::write(&path, "这不是 JSON").unwrap();
        let err = read_backup(&path).unwrap_err().to_string();
        assert!(err.contains("JSON"), "{err}");

        let mut cfg = sample_cfg();
        cfg.hotkey = "只按一个键".into();
        write_backup(&cfg, &path).unwrap();
        let err = read_backup(&path).unwrap_err().to_string();
        assert!(err.contains("快捷键"), "{err}");

        let mut cfg = sample_cfg();
        cfg.version = 999;
        let file = BackupFile {
            format: BACKUP_FORMAT.into(),
            format_version: 2,
            exported_at: "x".into(),
            app_version: "9".into(),
            config: cfg,
        };
        std::fs::write(&path, serde_json::to_string(&file).unwrap()).unwrap();
        let err = read_backup(&path).unwrap_err().to_string();
        assert!(err.contains("版本较新"), "{err}");

        let missing = path.with_file_name("missing.json");
        let err = read_backup(&missing).unwrap_err().to_string();
        assert!(err.contains("没找到"), "{err}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// 回归：未来新版备份里即使带了本版不认识的配置字段，也要先报「版本较新」，
    /// 不能先反序列化 Config 失败而误导成备份损坏。
    #[test]
    fn future_backup_reports_version_before_parsing_new_config_fields() {
        let path = temp_path("future");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let future = serde_json::json!({
            "format": BACKUP_FORMAT,
            "format_version": 2,
            "exported_at": "2027-01-01 00:00:00",
            "app_version": "2.0.0",
            "config": {
                "provider": "some_future_provider",
                "qwen": {}, "doubao": {}, "tencent": {}, "options": {}
            }
        });
        std::fs::write(&path, future.to_string()).unwrap();
        let err = read_backup(&path).unwrap_err().to_string();
        assert!(err.contains("版本较新"), "应先提示升级软件，实际：{err}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// WebDAV 配置能随备份恢复（地址、用户名、目录、开关、图片上限），
    /// 但密码绝不能出现在备份文件里，导入后也不能带回来。
    #[test]
    fn webdav_password_is_never_exported_or_imported() {
        let path = temp_path("webdav-password");
        let mut cfg = sample_cfg();
        cfg.webdav.enabled = true;
        cfg.webdav.server_url = "https://dav.example.com/dav".into();
        cfg.webdav.username = "alice".into();
        cfg.webdav.remote_path = "xime".into();
        cfg.webdav.image_max_mb = 10;
        cfg.webdav.auto_sync = false;
        cfg.webdav.password = "备份绝不该带的密码".into();
        cfg.webdav.password_enc = "ZmFrZS1kcGFwaS1jaXBoZXI=".into();
        write_backup(&cfg, &path).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("备份绝不该带的密码"), "备份不能有明文密码");
        assert!(!raw.contains("password_enc"), "备份不能带 DPAPI 密文");
        let preview = read_backup(&path).unwrap();
        assert!(preview.config.webdav.enabled);
        assert_eq!(
            preview.config.webdav.server_url,
            "https://dav.example.com/dav"
        );
        assert_eq!(preview.config.webdav.username, "alice");
        assert_eq!(preview.config.webdav.remote_path, "xime");
        assert_eq!(preview.config.webdav.image_max_mb, 10);
        assert!(!preview.config.webdav.auto_sync);
        assert!(preview.config.webdav.password.is_empty());
        assert!(preview.config.webdav.password_enc.is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn imported_old_config_is_migrated_and_trimmed() {
        let path = temp_path("old");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let old = serde_json::json!({
            "format": BACKUP_FORMAT,
            "format_version": 1,
            "exported_at": "2026-01-01 00:00:00",
            "app_version": "1.0.0",
            "config": {
                "version": 2,
                "provider": "qwen",
                "hotkey": "ctrl+win",
                "qwen": {"api_key":"k", "model":"qwen-audio-3.0-asr-flash-streaming", "base_url":" wss://x.test "},
                "doubao": {},
                "tencent": {"api_key":"sk-old-tokenhub", "base_url":" https://t.test ", "model":" hy-asr-3.0 "},
                "options": {"sound_volume": 999}
            }
        });
        std::fs::write(&path, old.to_string()).unwrap();
        let preview = read_backup(&path).unwrap();
        assert_eq!(preview.config.version, 3, "老版本的备份也要按当前版本升级");
        assert_eq!(
            preview.config.qwen.model,
            "qwen-audio-3.1-asr-flash-streaming"
        );
        assert_eq!(preview.config.qwen.base_url, "wss://x.test");
        assert_eq!(
            preview.config.qwen.base_url_v4, "",
            "旧备份没有 base_url_v4 时必须保持为空，不能误填 3.1 地址"
        );
        assert_eq!(
            preview.config.tencent.engine_model_type,
            crate::config::TENCENT_ENGINE,
            "旧 TokenHub 模型的备份要用现行实时默认引擎，不能发错模型名"
        );
        assert!(
            preview.config.tencent.app_id.is_empty()
                && preview.config.tencent.secret_id.is_empty()
                && preview.config.tencent.secret_key.is_empty(),
            "旧备份里只有 TokenHub 字段，不能当成腾讯实时凭据"
        );
        assert_eq!(
            preview.config.tencent.api_key, "sk-old-tokenhub",
            "旧 TokenHub Key 必须原样保留"
        );
        assert_eq!(preview.config.tencent.base_url, "https://t.test");
        assert_eq!(preview.config.tencent.model, "hy-asr-3.0");
        assert!(
            !preview.config.options.qwen_history_context_enabled,
            "旧备份没有新字段时默认关"
        );
        assert_eq!(preview.config.options.qwen_history_context_count, 3);
        assert_eq!(
            preview.config.options.qwen_vad_model,
            crate::config::QWEN_VAD_NEAR
        );
        assert_eq!(preview.config.options.qwen_smooth_level, 0);
        assert_eq!(preview.config.options.qwen_smooth_prompt, "");
        assert!(!preview.config.options.smooth, "旧备份没有平滑字段时默认关");
        assert_eq!(preview.config.options.sound_volume, 200);
        assert_eq!(
            preview.config.doubao.delay,
            crate::config::DoubaoDelay::High,
            "旧备份没有延迟档位字段时默认 high"
        );
        assert_eq!(
            preview.config.doubao.resource_id,
            crate::config::DOUBAO_RESOURCE
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// 云端完整备份：配置 + 历史 + 性能统计能完整还原；WebDAV 密码绝不进入备份。
    #[test]
    fn full_backup_roundtrip_and_never_contains_webdav_password() {
        let mut cfg = sample_cfg();
        cfg.webdav.enabled = true;
        cfg.webdav.server_url = "https://dav.example.com/dav".into();
        cfg.webdav.username = "alice".into();
        cfg.webdav.password = "绝不该上传的密码".into();
        cfg.webdav.password_enc = "ZmFrZS1kcGFwaQ==".into();
        let history = vec![
            crate::history::Entry {
                at: "2026-12-24 10:00:00".into(),
                ms: 800,
                text: "第一条".into(),
            },
            crate::history::Entry {
                at: "2026-12-24 10:01:00".into(),
                ms: 900,
                text: "第二条".into(),
            },
        ];
        let perf = serde_json::json!({
            "version": crate::perf::PERF_FILE_VERSION,
            "models": [],
            "successes": 3,
            "failures": 1,
        });
        let bytes = build_full_backup(&cfg, &history, perf.clone()).unwrap();
        let raw = String::from_utf8(bytes.clone()).unwrap();
        assert!(!raw.contains("绝不该上传的密码"), "备份不能有明文密码");
        assert!(!raw.contains("password_enc"), "备份不能带 DPAPI 密文");
        assert!(!raw.contains("ZmFrZS1kcGFwaQ=="), "密文值也不能出现");
        assert!(raw.contains("sk-qwen-test"), "API Key 要随备份保存");

        let preview = parse_full_backup(&bytes).unwrap();
        assert_eq!(
            preview.config,
            crate::config::normalize_imported(cfg.clone())
        );
        assert!(preview.config.webdav.password.is_empty());
        assert!(preview.config.webdav.password_enc.is_empty());
        assert_eq!(preview.history, history);
        assert_eq!(preview.history_count(), 2);
        assert_eq!(preview.perf, perf);
        assert_eq!(preview.hotword_count(), 2);
        assert_eq!(preview.sensitive_count(), 2);
        assert!(preview.has_any_key());
        assert_eq!(preview.app_version, env!("CARGO_PKG_VERSION"));
        assert!(!preview.exported_at.is_empty());
    }

    #[test]
    #[should_panic(expected = "单元测试禁止调用 backup::default_path()")]
    fn default_path_refuses_exe_dir_in_tests() {
        let _ = default_path();
    }

    /// 云端备份格式不对 / 损坏 / 版本较新 / 性能统计无效 / 快捷键非法都要拒绝。
    #[test]
    fn full_backup_rejects_bad_format_version_and_payload() {
        let raw = serde_json::json!({
            "format": "other",
            "format_version": 1,
        });
        let err = parse_full_backup(raw.to_string().as_bytes())
            .unwrap_err()
            .to_string();
        assert!(err.contains("不是 BBVoxi"), "{err}");

        let err = parse_full_backup(b"not json").unwrap_err().to_string();
        assert!(err.contains("JSON"), "{err}");

        let maybe = |format_version: u64, config: serde_json::Value, perf: serde_json::Value| {
            serde_json::json!({
                "format": FULL_BACKUP_FORMAT,
                "format_version": format_version,
                "exported_at": "2026-12-24 12:00:00",
                "app_version": "9.9.9",
                "config": config,
                "history": {"entries": []},
                "perf": perf,
            })
            .to_string()
        };

        // 未来版本：先报版本较新，不误报内容格式错误
        let future = maybe(
            2,
            serde_json::json!({"provider": "future_provider"}),
            serde_json::json!({}),
        );
        let err = parse_full_backup(future.as_bytes())
            .unwrap_err()
            .to_string();
        assert!(err.contains("版本较新"), "{err}");

        // 版本 0：无效
        let zero = maybe(0, serde_json::json!({}), serde_json::json!({}));
        let err = parse_full_backup(zero.as_bytes()).unwrap_err().to_string();
        assert!(err.contains("无效"), "{err}");

        // 快捷键非法：拒绝恢复
        let bad_hotkey = maybe(
            1,
            serde_json::json!({"hotkey": "只按一个键"}),
            serde_json::json!({"version": crate::perf::PERF_FILE_VERSION}),
        );
        let err = parse_full_backup(bad_hotkey.as_bytes())
            .unwrap_err()
            .to_string();
        assert!(err.contains("快捷键"), "{err}");

        // 缺少性能统计 / 性能统计版本较新：拒绝恢复
        let missing_perf = maybe(1, serde_json::json!({}), serde_json::Value::Null);
        let err = parse_full_backup(missing_perf.as_bytes())
            .unwrap_err()
            .to_string();
        assert!(err.contains("性能统计"), "{err}");
        let future_perf = maybe(
            1,
            serde_json::json!({}),
            serde_json::json!({"version": crate::perf::PERF_FILE_VERSION + 1}),
        );
        let err = parse_full_backup(future_perf.as_bytes())
            .unwrap_err()
            .to_string();
        assert!(err.contains("版本较新"), "{err}");
    }
}
