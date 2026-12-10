//! Sensor log consumer: reads `sensors/<sensor>/*.jsonl` (contract in
//! [`crate::sensorlog`]) incrementally into `events`, redacting again on the way, and
//! keeps `sensor_coverage` from pulses.

mod logic;
mod model;
pub mod service;
mod store;

pub use model::{Backlog, IngestStats, Redact, SOURCE_PREFIX, WindowFacts};
pub use service::{backlog, coverage, ingest, ingested_len, scrub};
