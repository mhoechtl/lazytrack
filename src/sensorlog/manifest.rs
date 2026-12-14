//! `sensors/<sensor>/manifest.json` (contract S3).

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::Result;
use super::paths::write_atomic;

/// File name of the manifest inside a sensor dir.
pub const MANIFEST_FILE: &str = "manifest.json";

/// What a sensor writes; values come from the sensor's own constants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub contract: u32,
    pub sensor: String,
    pub writer: String,
    pub writer_version: String,
    pub pulse_s: u32,
    pub min_dwell_ms: u32,
    /// Stream name to shape name.
    pub streams: BTreeMap<String, String>,
}

/// The manifest of `dir`; `None` when missing or unreadable (the reader then uses defaults).
#[must_use]
pub fn read_manifest(dir: &Path) -> Option<Manifest> {
    let bytes = std::fs::read(dir.join(MANIFEST_FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(super) fn write_manifest(dir: &Path, m: &Manifest) -> Result<()> {
    let bytes = serde_json::to_vec(m)?;
    write_atomic(&dir.join(MANIFEST_FILE), &bytes)
}
