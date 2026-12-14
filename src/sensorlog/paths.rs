//! File layout of the sensor log: `sensors/<sensor>/YYYY-MM-DD.jsonl`, private modes.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use super::Result;

/// `$XDG_DATA_HOME/lazytrack/sensors`, falling back to `$HOME/.local/share`. Resolved
/// here, not through `core`, so the contract stays importable alone.
pub fn sensors_dir() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_DATA_HOME").map(PathBuf::from) {
        Some(p) if p.is_absolute() => p,
        _ => match std::env::var_os("HOME") {
            Some(h) if !h.is_empty() => Path::new(&h).join(".local/share"),
            _ => return Err(std::io::Error::from(std::io::ErrorKind::NotFound).into()),
        },
    };
    Ok(base.join("lazytrack").join("sensors"))
}

/// `YYYY-MM-DD.jsonl` for a UTC write date.
#[must_use]
pub fn day_file_name(utc_date: jiff::civil::Date) -> String {
    format!("{utc_date}.jsonl")
}

/// The UTC date a day file stands for; `None` for any other name.
#[must_use]
pub fn date_of_file(name: &str) -> Option<jiff::civil::Date> {
    let stem = name.strip_suffix(".jsonl")?;
    if stem.len() != 10 {
        return None;
    }
    stem.parse().ok()
}

/// Create `dir` and missing parents with mode 0700.
pub fn create_private_dir(dir: &Path) -> Result<()> {
    DirBuilder::new().mode(0o700).recursive(true).create(dir)?;
    Ok(())
}

/// Replace `path` atomically: write a 0600 temp file in the same dir, sync, rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    // A leftover from a crash goes first; `create_new` never follows a planted symlink.
    let _ = fs::remove_file(&tmp);
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let written = f.write_all(bytes).and_then(|()| f.sync_all());
    if let Err(e) = written.and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// The UTC calendar date of `t`.
#[must_use]
pub fn utc_date(t: jiff::Timestamp) -> jiff::civil::Date {
    jiff::tz::Offset::UTC.to_datetime(t).date()
}
