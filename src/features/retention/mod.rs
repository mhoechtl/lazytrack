//! Day locks: a locked day is frozen (D20) and starts the raw-text retention clock.
//! Expiry of sensor rows lives here; each other feature expires its own rows.

mod logic;
mod model;
mod service;
mod store;

pub use logic::{SENSOR_KEEP, retention_cutoff, rows_of_day, strip_sensor};
pub use model::{Error, Result};
pub use service::{CHECKPOINT_TRIES, checkpoint, expire_events};
pub use store::{due_days, is_expired, is_locked, lock, locked, locked_days, mark_expired};
