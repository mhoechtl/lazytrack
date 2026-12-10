//! Day locks: a locked day is frozen (D20) and starts the raw-text retention clock.
//! Expiry of sensor rows lives here; each other feature expires its own rows.

mod logic;
mod model;
mod service;
mod store;

pub use logic::{
    SENSOR_KEEP, deletable, open_day_limit, open_days_due, open_rows_before, retention_cutoff,
    rows_of_day, strip_sensor,
};
pub use model::{Error, Result};
pub use service::{CHECKPOINT_TRIES, checkpoint, expire_events, prune_sensor_files};
pub use store::{
    day_of_batch, due_days, expired_days, is_expired, is_locked, lock, lock_batch, locked,
    locked_days, mark_expired, mark_expired_open, unexpired_event_times,
};
