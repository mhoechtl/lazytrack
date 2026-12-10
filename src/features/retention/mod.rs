//! Day locks: a locked day is frozen (D20) and starts the raw-text retention clock.

mod model;
mod store;

pub use model::{Error, Result};
pub use store::{due_days, is_locked, lock, locked, locked_days, mark_expired};
