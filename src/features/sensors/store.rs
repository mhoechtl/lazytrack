//! SQL of the sensor consumer: `events` rows with an `ext_id`, `sensor_offsets`,
//! `sensor_coverage`.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};

use super::logic::{Cov, Open};
use crate::core::error::Result;
use crate::core::hash::event_dedup;

/// One new `events` row.
pub struct NewRow<'a> {
    pub source: &'a str,
    pub ext_id: &'a str,
    pub kind: &'a str,
    pub ts: i64,
    pub off: i32,
    pub duration_ms: Option<i64>,
    pub boot: &'a str,
    pub data_json: &'a str,
    pub redact_rule: Option<i64>,
}

/// `text_state` of the stored row with this id, if any.
pub fn text_state(conn: &Connection, source: &str, ext_id: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT text_state FROM events WHERE source = ?1 AND ext_id = ?2",
            params![source, ext_id],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn insert(conn: &Connection, row: &NewRow<'_>) -> Result<()> {
    conn.execute(
        "INSERT INTO events(ts, utc_offset, boot_id, duration_ms, source, kind, data_json,
           text_state, redact_rule_id, dedup, ext_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            row.ts,
            row.off,
            row.boot,
            row.duration_ms,
            row.source,
            row.kind,
            row.data_json,
            i64::from(row.redact_rule.is_some()),
            row.redact_rule,
            event_dedup(row.source, row.kind, row.ext_id),
            row.ext_id
        ],
    )?;
    Ok(())
}

/// Drop a row's text; never the reverse.
pub fn redact(conn: &Connection, source: &str, ext_id: &str, rule: i64) -> Result<bool> {
    let n = conn.execute(
        "UPDATE events SET data_json = '{}', text_state = 1, redact_rule_id = ?3
         WHERE source = ?1 AND ext_id = ?2 AND text_state = 0",
        params![source, ext_id, rule],
    )?;
    Ok(n > 0)
}

/// Close an open state; a closed one keeps its duration.
pub fn set_duration(conn: &Connection, source: &str, ext_id: &str, dur: i64) -> Result<()> {
    conn.execute(
        "UPDATE events SET duration_ms = ?3
         WHERE source = ?1 AND ext_id = ?2 AND duration_ms IS NULL",
        params![source, ext_id, dur],
    )?;
    Ok(())
}

/// Newest unclosed state per stream (`kind`). Points and spans always have a duration.
pub fn open_states(conn: &Connection, source: &str) -> Result<BTreeMap<String, Open>> {
    let mut stmt = conn.prepare(
        "SELECT kind, ext_id, ts, utc_offset FROM events
         WHERE source = ?1 AND ext_id IS NOT NULL AND duration_ms IS NULL ORDER BY ts, id",
    )?;
    let rows = stmt.query_map([source], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Open {
                ext_id: r.get(1)?,
                ts: r.get(2)?,
                off: r.get(3)?,
            },
        ))
    })?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (kind, open) = row?;
        out.insert(kind, open);
    }
    Ok(out)
}

/// Coverage rows of `sensor` ending at or after `from`, plus each boot's newest row.
pub fn coverage_rows(conn: &Connection, sensor: &str, from: i64) -> Result<Vec<Cov>> {
    let mut stmt = conn.prepare(
        "SELECT boot_id, start_ts, end_ts FROM sensor_coverage c
         WHERE sensor = ?1 AND (end_ts >= ?2 OR start_ts = (
           SELECT max(start_ts) FROM sensor_coverage d
           WHERE d.sensor = c.sensor AND d.boot_id = c.boot_id))",
    )?;
    let rows = stmt.query_map(params![sensor, from], |r| {
        Ok(Cov {
            boot: r.get(0)?,
            start: r.get(1)?,
            end: r.get(2)?,
            dirty: false,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn save_coverage(conn: &Connection, sensor: &str, c: &Cov) -> Result<()> {
    conn.execute(
        "INSERT INTO sensor_coverage(sensor, boot_id, start_ts, end_ts) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(sensor, start_ts) DO UPDATE SET end_ts = max(end_ts, excluded.end_ts)",
        params![sensor, c.boot, c.start, c.end],
    )?;
    Ok(())
}

/// Coverage rows of every sensor overlapping `[from, to)`, oldest first.
pub fn coverage_between(conn: &Connection, from: i64, to: i64) -> Result<Vec<(i64, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT start_ts, end_ts FROM sensor_coverage
         WHERE end_ts >= ?1 AND start_ts < ?2 ORDER BY start_ts",
    )?;
    let rows = stmt.query_map(params![from, to], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Stored read position of one file.
pub struct Offset {
    pub inode: u64,
    pub consumed: u64,
    /// FNV-1a of the bytes just before `consumed`.
    pub tail: i64,
    pub done: bool,
    pub unsupported: bool,
}

fn to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

pub fn offset(conn: &Connection, sensor: &str, file: &str) -> Result<Option<Offset>> {
    Ok(conn
        .query_row(
            "SELECT inode, offset, tail, done, unsupported FROM sensor_offsets
             WHERE sensor = ?1 AND file = ?2",
            params![sensor, file],
            |r| {
                Ok(Offset {
                    inode: to_u64(r.get(0)?),
                    consumed: to_u64(r.get(1)?),
                    tail: r.get(2)?,
                    done: r.get::<_, i64>(3)? == 1,
                    unsupported: r.get::<_, i64>(4)? == 1,
                })
            },
        )
        .optional()?)
}

pub fn set_offset(conn: &Connection, sensor: &str, file: &str, o: &Offset) -> Result<()> {
    conn.execute(
        "INSERT INTO sensor_offsets(sensor, file, inode, offset, tail, done, unsupported)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(sensor, file) DO UPDATE SET inode = excluded.inode,
           offset = excluded.offset, tail = excluded.tail, done = excluded.done,
           unsupported = excluded.unsupported",
        params![
            sensor,
            file,
            to_i64(o.inode),
            to_i64(o.consumed),
            o.tail,
            i64::from(o.done),
            i64::from(o.unsupported)
        ],
    )?;
    Ok(())
}

/// One stored state or span overlapping a range.
pub struct Row {
    pub source: String,
    pub ts: i64,
    pub off: i32,
    pub duration_ms: Option<i64>,
    pub data_json: String,
    pub redact_rule_id: Option<i64>,
}

/// Sensor rows of `kind` that may overlap `[from, to)`, oldest first. Open rows (no
/// duration yet) are included whatever their start.
pub fn rows_of_kind(conn: &Connection, kind: &str, from: i64, to: i64) -> Result<Vec<Row>> {
    let mut stmt = conn.prepare(
        "SELECT source, ts, utc_offset, duration_ms, data_json, redact_rule_id FROM events
         WHERE source LIKE 'sensor:%' AND kind = ?1 AND ts < ?3
           AND (duration_ms IS NULL OR ts + duration_ms > ?2)
         ORDER BY ts, id",
    )?;
    let rows = stmt.query_map(params![kind, from, to], |r| {
        Ok(Row {
            source: r.get(0)?,
            ts: r.get(1)?,
            off: r.get(2)?,
            duration_ms: r.get(3)?,
            data_json: r.get(4)?,
            redact_rule_id: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// End of the coverage row of `sensor` that holds `ts` (the newest starting at or
/// before it).
pub fn coverage_end(conn: &Connection, sensor: &str, ts: i64) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT end_ts FROM sensor_coverage WHERE sensor = ?1 AND start_ts <= ?2
             ORDER BY start_ts DESC LIMIT 1",
            params![sensor, ts],
            |r| r.get(0),
        )
        .optional()?)
}

/// Unredacted `window` rows of sensor sources, expired ones (app class kept) too:
/// `(id, data_json)`.
pub fn unredacted_windows(conn: &Connection) -> Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT id, data_json FROM events
         WHERE source LIKE 'sensor:%' AND kind = 'window' AND text_state IN (0, 2)",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Whether any stored row was redacted by rule `rule`.
pub fn redacted_by(conn: &Connection, rule: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE source LIKE 'sensor:%'
                       AND text_state = 1 AND redact_rule_id = ?1)",
        [rule],
        |r| r.get(0),
    )?)
}

pub fn redact_id(conn: &Connection, id: i64, rule: i64) -> Result<()> {
    conn.execute(
        "UPDATE events SET data_json = '{}', text_state = 1, redact_rule_id = ?2
         WHERE id = ?1 AND text_state IN (0, 2)",
        params![id, rule],
    )?;
    Ok(())
}

/// `(rows stored under fail-closed rule 0, all rows)` of `window` events of `sensor`
/// at or after `since_ms`. Counts only.
pub fn fail_closed_share(conn: &Connection, sensor: &str, since_ms: i64) -> Result<(u64, u64)> {
    let (rule0, total): (i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(redact_rule_id = 0), 0), COUNT(*) FROM events
         WHERE source = ?1 AND kind = 'window' AND ts >= ?2",
        params![format!("sensor:{sensor}"), since_ms],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((to_u64(rule0), to_u64(total)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::db;

    #[test]
    fn set_duration_never_recloses() {
        let db = db::open_in_memory().unwrap();
        let c = db.conn();
        let row = NewRow {
            source: "sensor:x",
            ext_id: "a-1",
            kind: "window",
            ts: 0,
            off: 0,
            duration_ms: None,
            boot: "b",
            data_json: "{}",
            redact_rule: None,
        };
        insert(c, &row).unwrap();
        set_duration(c, "sensor:x", "a-1", 5).unwrap();
        set_duration(c, "sensor:x", "a-1", 9).unwrap();
        let d: i64 = c
            .query_row("SELECT duration_ms FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(d, 5);
    }

    #[test]
    fn fail_closed_share_counts_rule_zero_windows_since() {
        let db = db::open_in_memory().unwrap();
        let c = db.conn();
        for (i, (ts, rule)) in [(10, Some(0)), (20, Some(0)), (30, None), (5, Some(0))]
            .into_iter()
            .enumerate()
        {
            let ext = format!("a-{i}");
            insert(
                c,
                &NewRow {
                    source: "sensor:x",
                    ext_id: &ext,
                    kind: "window",
                    ts,
                    off: 0,
                    duration_ms: None,
                    boot: "b",
                    data_json: "{}",
                    redact_rule: rule,
                },
            )
            .unwrap();
        }
        assert_eq!(fail_closed_share(c, "x", 10).unwrap(), (2, 3));
        assert_eq!(fail_closed_share(c, "y", 0).unwrap(), (0, 0));
    }
}
