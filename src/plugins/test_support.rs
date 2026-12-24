//! 测试专用的最小测试插件宿主辅助：定位示例插件 exe、准备临时插件目录。
//!
//! 只在 `cargo test` 编译进来；生产二进制不包含这里任何代码。
//! 最小测试插件位于 `examples/plugin-template.rs`，不放进生产 `plugins/` 目录，
//! 也绝不会被默认安装或自动启动。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

/// 找到 `examples/plugin-template` 编译出的 exe（`target/<profile>/examples/plugin-template.exe`）。
///
/// `cargo test` 默认只编译示例检查语法，不保证留着可执行文件；这里找不到时主动调用一次
/// `cargo build --example plugin-template`（每个测试进程只尝试一次）。
pub fn example_plugin_exe() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("BBVOXI_TEST_PLUGIN_EXE") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    static ENSURED: OnceLock<Option<PathBuf>> = OnceLock::new();
    ENSURED
        .get_or_init(|| {
            let exe = std::env::current_exe().ok()?;
            let candidate = example_candidate(&exe)?;
            if candidate.is_file() && !example_source_newer(&candidate) {
                return Some(candidate);
            }
            ensure_example_built();
            candidate.is_file().then_some(candidate)
        })
        .clone()
}

/// 从测试 exe 的位置推断示例插件 exe 的位置。
///
/// 带 `build.rs` 的工程会把测试二进制放到 `target/<profile>/build/<pkg>/<hash>/out/` 下，
/// 而不是 `target/<profile>/deps/`，所以这里沿祖先目录找第一个名为 `debug`/`release`
/// 的那层（即 `target/<profile>`），再看它的 `examples/plugin-template.exe`。
fn example_candidate(current_exe: &std::path::Path) -> Option<PathBuf> {
    let profile_dir = current_exe.ancestors().skip(1).find(|p| {
        matches!(
            p.file_name().and_then(|n| n.to_str()),
            Some("debug" | "release")
        )
    })?;
    Some(
        profile_dir
            .join("examples")
            .join(format!("plugin-template{}", std::env::consts::EXE_SUFFIX)),
    )
}

/// 示例源码比已编译的 exe 新（改了模板后忘了重建）：调用方应重新构建，避免测试用到旧行为。
fn example_source_newer(exe: &std::path::Path) -> bool {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("plugin-template.rs");
    match (
        std::fs::metadata(src).and_then(|m| m.modified()),
        std::fs::metadata(exe).and_then(|m| m.modified()),
    ) {
        (Ok(s), Ok(e)) => s > e,
        _ => false,
    }
}

fn ensure_example_built() {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let mut cmd = std::process::Command::new(env!("CARGO"));
    cmd.arg("build")
        .arg("--quiet")
        .arg("--example")
        .arg("plugin-template")
        .current_dir(manifest_dir);
    // 测试二进制是 debug 时构建 debug 示例，避免误建 release
    if !cfg!(debug_assertions) {
        cmd.arg("--release");
    }
    let _ = cmd.status();
}

/// 每个测试独占的临时插件数据/程序目录（带进程号与原子序号，避免并发测试互相干扰）。
pub fn test_plugin_dir(name: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "bbvoxi-plugin-data-test-{}-{}-{n}",
        std::process::id(),
        name
    ))
}

/// 把一个最小测试插件安装到临时插件目录（复制 exe + 写 plugin.json），返回插件目录。
pub fn install_example_plugin(root: &std::path::Path, id: &str) -> std::path::PathBuf {
    let exe = example_plugin_exe()
        .expect("缺少 examples/plugin-template.exe（请先 cargo build --example plugin-template）");
    let dir = root.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("plugin.exe");
    std::fs::copy(&exe, &entry).expect("复制测试插件 exe 失败");
    let manifest = serde_json::json!({
        "id": id,
        "name": "最小测试插件",
        "version": "1.0.0",
        "description": "仅用于验证插件框架的最小测试插件",
        "author": "BBVoxi",
        "entry": "plugin.exe",
        "api_version": 1,
        "capabilities": ["echo", "text_transform"],
        "events": ["app_start", "asr_result", "user_invoke"],
        "permissions": ["receive_events", "read_input_text", "return_text", "own_config"],
        "run_mode": "on_demand",
        "enabled_by_default": false,
        "config_file": "config.json",
        "idle_timeout_secs": 60
    });
    std::fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();
    dir
}
