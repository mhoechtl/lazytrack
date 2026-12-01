//! Claude Code sessions: `lt event claude` hook input, turns and sessions derived on ingest, and the Today lane.

pub mod cmd;
mod logic;
mod model;
pub mod service;
mod store;
pub mod view;

pub use model::{LaneRow, Session, Turn, TurnSource};

/// Spool and `events.source` name for Claude Code hook events.
pub const SOURCE: &str = "claude";
