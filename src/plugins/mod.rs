//! 插件系统（v1）：纯框架，不包含任何具体业务插件。
//!
//! 模块划分：
//! - [`protocol`]：版本化 NDJSON 协议、上限常量、错误状态；
//! - [`manifest`]：`plugin.json` 清单解析与严格校验；
//! - [`transport`]：有界单行帧读写；
//! - [`process`]：子进程创建、Windows Job Object 回收；
//! - [`config`]：插件用户配置隔离存储；
//! - [`runtime`]：单插件运行时会话（握手/请求/超时/取消/停止）；
//! - [`manager`]：插件管理器（发现/状态机/权限/事件/安装卸载/空闲调度）。
//!
//! 后续阶段再接入主程序钩子与管理界面；接入完成前，先准备好、尚未被主程序调用的
//! 公开接口统一临时放行 `dead_code`。

pub mod config;
pub mod manager;
pub mod manifest;
pub mod process;
pub mod protocol;
pub mod runtime;
pub mod transport;

pub use manager::{PluginManager, PluginState, TransformOutcome};

#[cfg(test)]
mod ai_translator_e2e;
#[cfg(test)]
pub mod perf_probe;
#[cfg(test)]
pub mod test_support;
