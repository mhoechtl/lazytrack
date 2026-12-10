//! Sensor log contract v1: each long-running sensor appends its own redacted JSONL log
//! under `sensors/<sensor>/`, one file per UTC write day; lazytrack ingests it.
//!
//! This module is the contract only and imports nothing from the rest of the crate
//! (`tests/boundaries.rs`), so a sensor can be built from it alone.

mod error;
mod line;

pub use error::{Error, Result};
pub use line::{Line, Parsed, Shape, TITLE_MAX_BYTES, encode, parse};

/// Contract version this build writes and reads.
pub const CONTRACT: u32 = 1;
