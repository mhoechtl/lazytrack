//! Sensor log contract v1: each long-running sensor appends its own redacted JSONL log
//! under `sensors/<sensor>/`, one file per UTC write day; lazytrack ingests it.
//!
//! This module is the contract only and imports nothing from the rest of the crate
//! (`tests/boundaries.rs`), so a sensor can be built from it alone.

mod error;

pub use error::{Error, Result};
