//! Tidy: a deterministic, tidied copy of one day (plan 06): preview, gap fill, lock.

pub mod cmd;
pub mod logic;
pub mod model;
pub mod service;
pub mod view;

pub use model::{Error, LockNote, Row, RowKind, TidyDay, TidyInput, TopicShare, UserText};
