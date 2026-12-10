//! Sensor log contract v1: each long-running sensor appends its own redacted JSONL log
//! under `sensors/<sensor>/`, one file per UTC write day; lazytrack ingests it.
//!
//! This module is the contract only and imports nothing from the rest of the crate
//! (`tests/boundaries.rs`), so a sensor can be built from it alone.

mod error;
mod line;
mod manifest;
mod paths;
mod reader;
mod redact;
mod writer;

pub use error::{Error, Result};
pub use line::{Line, Parsed, Shape, TITLE_MAX_BYTES, encode, parse};
pub use manifest::{MANIFEST_FILE, Manifest, read_manifest};
pub use paths::{
    create_private_dir, date_of_file, day_file_name, sensors_dir, utc_date, write_atomic,
};
pub use reader::{
    Chunk, DayFile, last_ts, list_day_files, list_sensors, parse_chunk, remove_day, start_offset,
};
pub use redact::{REDACT_FILE, RedactRule, Redactor, WindowSubject, encode_redact};
pub use writer::{LOCK_FILE, Writer};

/// Contract version this build writes and reads.
pub const CONTRACT: u32 = 1;

/// Pulse interval a reader assumes when a sensor has no readable manifest.
pub const DEFAULT_PULSE_S: u32 = 60;
