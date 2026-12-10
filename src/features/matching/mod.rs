//! Rules that map Claude sessions and focused windows to topics, plus privacy flags.
//! Owns the `rules` table. Never imports `claude`; the composition root wires them.

pub mod cmd;
mod logic;
mod model;
pub mod service;
mod store;

pub use logic::normalize_remote;
pub use model::{Hit, Matcher, Rule, RuleKind, Subject, WindowHit, WindowSubject};
