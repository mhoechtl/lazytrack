//! Health checks for `lazytrack doctor`: silent failures (a dead sensor, a watcher that
//! redacts everything, a growing backlog) made visible. Counts, ages and states only,
//! never raw activity.

pub mod cmd;
pub mod logic;
pub mod model;
pub mod service;

pub use model::{Check, Level};
