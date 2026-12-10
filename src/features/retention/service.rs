//! Expiry of sensor rows and the WAL checkpoint after a run.

use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

use super::logic;
use super::model::{Error, Result};
use super::store;
use crate::core::db::BUSY_TIMEOUT;
use crate::core::time::{Cutoff, Day, day_span_any_offset};
use crate::features::sensors;
use crate::sensorlog;

/// Attempts at a `wal_checkpoint(TRUNCATE)` before leaving it to the next run.
pub const CHECKPOINT_TRIES: u32 = 3;
/// Wait for readers per attempt, and pause between attempts.
const CHECKPOINT_WAIT: Duration = Duration::from_millis(100);

/// Strip every sensor row of `day` (by its own offset) to [`logic::SENSOR_KEEP`] and mark
/// it expired. Returns how many rows changed; a second run returns 0.
pub fn expire_events(conn: &Connection, day: Day, cutoff: Cutoff) -> Result<usize> {
    let (from, to) = day_span_any_offset(day, cutoff)?;
    let rows = store::unexpired_sensor_rows(conn, from, to)?;
    let at: Vec<(i64, i32)> = rows.iter().map(|r| (r.1, r.2)).collect();
    let mine = logic::rows_of_day(&at, day, cutoff);
    for &i in &mine {
        let (id, _, _, _, _, data) = &rows[i];
        store::rewrite_expired(conn, *id, &logic::strip_sensor(data))?;
    }
    Ok(mine.len())
}

fn log_err(e: sensorlog::Error) -> Error {
    match e {
        sensorlog::Error::Io(e) => Error::Core(e.into()),
        // Display is text-free by contract.
        other => Error::Core(std::io::Error::other(other.to_string()).into()),
    }
}

/// Unlink the day files under `root` (the `sensors` dir) that [`logic::deletable`] says
/// are done: fully ingested, every day they touch expired, never today's. Goes through
/// `sensorlog` only; `redact.toml` and `manifest.json` are not day files. Returns how
/// many files were removed.
pub fn prune_sensor_files(
    conn: &Connection,
    root: &Path,
    today_utc: jiff::civil::Date,
    cutoff: Cutoff,
) -> Result<usize> {
    let expired = store::expired_days(conn)?;
    let mut removed = 0;
    for sensor in sensorlog::list_sensors(root).map_err(log_err)? {
        let dir = root.join(&sensor);
        for f in sensorlog::list_day_files(&dir).map_err(log_err)? {
            let ingested = sensors::ingested_len(conn, &sensor, &f.name)?;
            if logic::deletable(&f, ingested, &expired, cutoff, today_utc)
                && sensorlog::remove_day(&dir, f.date, today_utc).map_err(log_err)?
            {
                removed += 1;
            }
        }
    }
    Ok(removed)
}

/// `PRAGMA wal_checkpoint(TRUNCATE)`, so expired text leaves the `-wal` file too. Tried
/// [`CHECKPOINT_TRIES`] times while readers keep it busy; still busy = left for the next
/// run, not an error. Returns whether it completed.
pub fn checkpoint(conn: &Connection) -> Result<bool> {
    conn.busy_timeout(CHECKPOINT_WAIT)?;
    let r = try_checkpoint(conn);
    conn.busy_timeout(BUSY_TIMEOUT)?;
    r
}

fn try_checkpoint(conn: &Connection) -> Result<bool> {
    for i in 0..CHECKPOINT_TRIES {
        if i > 0 {
            std::thread::sleep(CHECKPOINT_WAIT);
        }
        let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        if busy == 0 {
            return Ok(true);
        }
    }
    Ok(false)
}
