//! 插件运行时入口（`plugin.exe`）：由 BBVoxi 以独立子进程启动，通过 stdin/stdout
//! 交换 NDJSON 协议消息。不弹窗口、不写控制台。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let code = bbvoxi_ai_translator::protocol::run_plugin();
    std::process::exit(code);
}
