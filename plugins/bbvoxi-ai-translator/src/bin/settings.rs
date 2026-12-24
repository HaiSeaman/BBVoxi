//! 插件独立设置窗口入口（`settings.exe`）：由 BBVoxi 插件管理页「插件设置」按钮拉起，
//! 关闭设置窗口不会影响主程序。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // 设置窗口是独立 GUI 进程：eframe 运行失败时只影响本进程，不影响 BBVoxi 主程序
    let _ = bbvoxi_ai_translator::ui::run_settings();
}
