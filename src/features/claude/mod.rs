//! Claude Code sessions: `lazytrack event claude` hook input, turns and sessions derived on ingest, and the Today lane.

pub mod cmd;
mod logic;
mod model;
pub mod service;
mod store;
pub mod view;

pub use model::{Assignment, LaneRow, Rules, Session, SessionFacts, Turn, TurnSource};

/// Spool and `events.source` name for Claude Code hook events.
pub const SOURCE: &str = "claude";
