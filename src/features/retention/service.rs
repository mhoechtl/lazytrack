//! Expiry of sensor rows and the WAL checkpoint after a run.

use std::time::Duration;

use rusqlite::Connection;

use super::logic;
use super::model::Result;
use super::store;
use crate::core::db::BUSY_TIMEOUT;
use crate::core::time::{Cutoff, Day, day_span_any_offset};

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
        let (id, _, _, source, kind, data) = &rows[i];
        store::rewrite_expired(conn, *id, source, kind, &logic::strip_sensor(data))?;
    }
    Ok(mine.len())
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
