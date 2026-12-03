//! Claude Code adapter: `lazytrack event claude` hook input, transcript tail, and turning
//! its events into agent sessions. Generic session code lives in `agent`.

pub mod cmd;
mod logic;
mod model;
pub mod service;

/// Spool and `events.source` name for Claude Code hook events.
pub const SOURCE: &str = "claude";
