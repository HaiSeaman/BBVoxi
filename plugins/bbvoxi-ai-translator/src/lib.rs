//! BBVoxi AI 翻译插件：把语音识别结果通过 OpenAI Chat Completions 兼容接口翻译为目标语言。
//!
//! 模块划分：
//! - [`config`]：插件配置结构、校验/归一化、原子保存与损坏恢复；
//! - [`secret`]：API 密钥的 Windows DPAPI 加密保护；
//! - [`lang`]：目标语言列表、自定义语言与轻量语言检测；
//! - [`prompt`]：翻译风格预设与提示词构建（规则、术语表、原文隔离）；
//! - [`api`]：HTTP 请求（超时、取消、错误中文化、密钥不泄露）；
//! - [`translate`]：翻译模式决策（固定 / 双向 / 智能）与结果校验；
//! - [`protocol`]：与 BBVoxi 宿主通信的 NDJSON 协议实现（供 `plugin.exe` 使用）；
//! - [`ui`]：独立设置窗口界面（供 `settings.exe` 使用）。

pub mod api;
pub mod config;
pub mod lang;
pub mod prompt;
pub mod protocol;
pub mod secret;
pub mod translate;
pub mod ui;

/// 插件 ID（与 plugin.json / 目录名一致）。
pub const PLUGIN_ID: &str = "bbvoxi-ai-translator";
/// 插件名称。
pub const PLUGIN_NAME: &str = "AI 翻译";
/// 插件版本。
pub const PLUGIN_VERSION: &str = "1.0.0";
/// 插件实现的宿主协议接口版本。
pub const API_VERSION: u32 = 1;
/// 插件声明的能力（仅文本处理）。
pub const CAPABILITIES: [&str; 1] = ["text_transform"];
/// 插件声明的事件（不订阅事件，最小权限）。
pub const EVENTS: [&str; 0] = [];
/// 插件声明的权限（读输入文本、返回文本、读写自己配置）。
pub const PERMISSIONS: [&str; 3] = ["read_input_text", "return_text", "own_config"];

/// 默认主题：跟随系统浅色/深色。
pub const DEFAULT_THEME: &str = "system";
