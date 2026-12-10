//! Sensor log consumer: reads `sensors/<sensor>/*.jsonl` (contract in
//! [`crate::sensorlog`]) incrementally into `events`, redacting again on the way, and
//! keeps `sensor_coverage` from pulses.

mod logic;
mod model;
pub mod service;
mod store;

pub use model::{Backlog, FocusInterval, IngestStats, Redact, SOURCE_PREFIX, WindowFacts};
pub use service::{
    away_intervals, backlog, coverage, fail_closed_share, focus_intervals, ingest, ingested_len,
    redacted_by, scrub,
};
