//! rho — 轻量本地 agent REPL（库入口）。
//!
//! 集成测试（tests/）经此访问 crate 内部；bin 只是壳。
//! 模块布局与依赖方向（单向向下）：
//! repl → commands/chat/ui；commands → chat/completion，chat → provider → sse/message，
//! chat → prompt → message，chat → tools → term，chat → store → message；
//! ui → completion/render → text，render → markdown → style；context → text；
//! config 被所有层读，不反向依赖。

pub mod agents;
pub mod chat;
pub mod commands;
pub mod completion;
pub mod config;
pub mod context;
pub mod markdown;
pub mod message;
pub mod prompt;
pub mod provider;
pub mod render;
pub mod repl;
pub mod sse;
pub mod store;
mod style;
pub mod term;
pub mod text;
pub mod tools;
pub mod ui;
