//! Tidy: a deterministic, tidied copy of one day (plan 06). Pure model and logic only;
//! the service, CLI and preview come later.

pub mod logic;
pub mod model;

pub use model::{Error, Row, RowKind, TidyDay, TidyInput, TopicShare, UserText};
