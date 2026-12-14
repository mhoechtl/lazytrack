//! The only code touching `days`, and the one that rewrites sensor rows in `events` when
//! their raw text expires.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::model::{Error, Result};
use crate::core::time::Day;

fn day_text(d: Day) -> String {
    d.0.to_string()
}

/// Insert the lock row. `conn` is usually a `&Transaction` (derefs). `Locked` when `day`
/// already has one; the existing row is untouched.
pub fn lock(
    conn: &Connection,
    day: Day,
    clean_json: &str,
    at: jiff::Timestamp,
    batch: i64,
) -> Result<()> {
    let n = conn.execute(
        "INSERT OR IGNORE INTO days(day, locked_at_ts, clean_json, batch_id) \
         VALUES (?1, ?2, ?3, ?4)",
        (day_text(day), at.as_millisecond(), clean_json, batch),
    )?;
    if n == 0 {
        return Err(Error::Locked);
    }
    Ok(())
}

pub fn is_locked(conn: &Connection, day: Day) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM days WHERE day = ?1)",
        [day_text(day)],
        |r| r.get(0),
    )?)
}

/// The undo batch of `day`'s lock, if locked.
pub fn lock_batch(conn: &Connection, day: Day) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT batch_id FROM days WHERE day = ?1",
            [day_text(day)],
            |r| r.get(0),
        )
        .optional()?)
}

/// The day locked by undo batch `batch`, if any.
pub fn day_of_batch(conn: &Connection, batch: i64) -> Result<Option<Day>> {
    Ok(
        days_of(conn, "SELECT day FROM days WHERE batch_id = ?1", [batch])?
            .into_iter()
            .next(),
    )
}

/// The frozen tidied day, if locked.
pub fn locked(conn: &Connection, day: Day) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT clean_json FROM days WHERE day = ?1",
            [day_text(day)],
            |r| r.get(0),
        )
        .optional()?)
}

fn days_of(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<Vec<Day>> {
    let mut st = conn.prepare(sql)?;
    let texts = st
        .query_map(params, |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    texts
        .iter()
        .map(|t| Ok(Day(t.parse()?)))
        .collect::<Result<_>>()
}

/// Locked days `from..=to`, oldest first.
pub fn locked_days(conn: &Connection, from: Day, to: Day) -> Result<Vec<Day>> {
    days_of(
        conn,
        "SELECT day FROM days WHERE day >= ?1 AND day <= ?2 ORDER BY day",
        [day_text(from), day_text(to)],
    )
}

/// Locked days whose raw text has not expired and whose lock is at or before
/// `cutoff_ts` (ms), oldest first.
pub fn due_days(conn: &Connection, cutoff_ts: i64) -> Result<Vec<Day>> {
    days_of(
        conn,
        "SELECT day FROM days WHERE locked_at_ts <= ?1 AND expired_at_ts IS NULL ORDER BY day",
        [cutoff_ts],
    )
}

/// Record that `day`'s raw text expired. From now on the lock cannot be undone.
pub fn mark_expired(conn: &Connection, day: Day, now: jiff::Timestamp) -> Result<()> {
    conn.execute(
        "UPDATE days SET expired_at_ts = ?2 WHERE day = ?1 AND expired_at_ts IS NULL",
        (day_text(day), now.as_millisecond()),
    )?;
    Ok(())
}

/// Record that the raw text of `day`, which has nothing to lock, expired by age. No lock
/// row is made. A second call keeps the first timestamp.
pub fn mark_expired_open(conn: &Connection, day: Day, now: jiff::Timestamp) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO expired_open_days(day, expired_at_ts) VALUES (?1, ?2)",
        (day_text(day), now.as_millisecond()),
    )?;
    Ok(())
}

/// Whether `day`'s raw text already expired, through its lock or by age. Only SQL can
/// fail, so the error is core's, usable from any feature's callback.
pub fn is_expired(conn: &Connection, day: Day) -> crate::core::error::Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM days WHERE day = ?1 AND expired_at_ts IS NOT NULL) \
         OR EXISTS(SELECT 1 FROM expired_open_days WHERE day = ?1)",
        [day_text(day)],
        |r| r.get(0),
    )?)
}

/// `(ts, utc_offset)` of every event before `before_ts` (ms) whose text has not expired.
/// The caller maps them to tracking days by their own offset.
pub fn unexpired_event_times(conn: &Connection, before_ts: i64) -> Result<Vec<(i64, i32)>> {
    let mut st = conn
        .prepare("SELECT DISTINCT ts, utc_offset FROM events WHERE ts < ?1 AND text_state <> 2")?;
    let rows = st
        .query_map([before_ts], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Every tracking day whose raw text has expired, through its lock or by age.
pub fn expired_days(conn: &Connection) -> crate::core::error::Result<BTreeSet<Day>> {
    let mut stmt = conn.prepare(
        "SELECT day FROM days WHERE expired_at_ts IS NOT NULL \
         UNION SELECT day FROM expired_open_days",
    )?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut out = BTreeSet::new();
    for r in rows {
        if let Ok(d) = r?.parse() {
            out.insert(Day(d));
        }
    }
    Ok(out)
}

/// One sensor row not yet expired: `(id, ts, utc_offset, source, kind, data_json)`.
pub type SensorRow = (i64, i64, i32, String, String, String);

/// Sensor rows (`sensor:*`) in `[from, to)` UTC ms whose text has not expired.
pub fn unexpired_sensor_rows(conn: &Connection, from: i64, to: i64) -> Result<Vec<SensorRow>> {
    let mut st = conn.prepare(
        "SELECT id, ts, utc_offset, source, kind, data_json FROM events
         WHERE source LIKE 'sensor:%' AND ts >= ?1 AND ts < ?2 AND text_state <> 2
         ORDER BY id",
    )?;
    let rows = st
        .query_map(params![from, to], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Store a sensor row's expired `data_json` (`text_state = 2`). `dedup` stays: sensor
/// rows hash their `ext_id`, not their text, so no row merges and a re-read line still
/// finds its row instead of coming back with text.
pub fn rewrite_expired(conn: &Connection, id: i64, data: &str) -> Result<()> {
    conn.execute(
        "UPDATE events SET data_json = ?2, text_state = 2 WHERE id = ?1",
        params![id, data],
    )?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::config::Config;
    use crate::core::db::open_in_memory;
    use crate::core::time::{Clock, Instant};
    use crate::features::review;

    fn ts(ms: i64) -> jiff::Timestamp {
        jiff::Timestamp::from_millisecond(ms).unwrap()
    }

    fn d(s: &str) -> Day {
        Day(s.parse().unwrap())
    }

    fn batch(c: &Connection) -> i64 {
        c.execute("INSERT INTO batches(created_at_ts) VALUES (1)", [])
            .unwrap();
        c.last_insert_rowid()
    }

    #[test]
    fn lock_twice_is_error() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        let b = batch(c);
        lock(c, d("2026-01-01"), "{\"a\":1}", ts(10), b).unwrap();
        let err = lock(c, d("2026-01-01"), "{\"a\":2}", ts(20), b);
        assert!(matches!(err, Err(Error::Locked)));
        assert_eq!(
            locked(c, d("2026-01-01")).unwrap().as_deref(),
            Some("{\"a\":1}")
        );
        let t: i64 = c
            .query_row("SELECT locked_at_ts FROM days", [], |r| r.get(0))
            .unwrap();
        assert_eq!(t, 10);
    }

    fn ctx() -> crate::core::ctx::Ctx {
        crate::core::ctx::Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(Fixed),
            config: Config::default(),
        }
    }

    struct Fixed;
    impl Clock for Fixed {
        fn now(&self) -> Instant {
            Instant {
                utc: ts(100),
                offset: jiff::tz::Offset::UTC,
            }
        }
    }

    #[test]
    fn delete_batch_unlocks() {
        let mut ctx = ctx();
        let b = batch(ctx.db.conn());
        lock(ctx.db.conn(), d("2026-01-01"), "{}", ts(10), b).unwrap();
        assert!(is_locked(ctx.db.conn(), d("2026-01-01")).unwrap());
        assert!(review::service::undo(&mut ctx).unwrap().is_some());
        let c = ctx.db.conn();
        assert!(!is_locked(c, d("2026-01-01")).unwrap());
        assert_eq!(locked(c, d("2026-01-01")).unwrap(), None);
    }

    #[test]
    fn undo_blocked_after_expiry() {
        let mut ctx = ctx();
        let c = ctx.db.conn();
        let b = batch(c);
        lock(c, d("2026-01-01"), "{}", ts(10), b).unwrap();
        c.execute(
            "INSERT INTO overrides(start_ts, start_offset, end_ts, end_offset, action, batch_id) \
             VALUES (0, 0, 1, 0, 'delete', ?1)",
            [b],
        )
        .unwrap();
        mark_expired(c, d("2026-01-01"), ts(50)).unwrap();
        let r = review::service::undo(&mut ctx);
        assert!(matches!(r, Err(review::Error::UndoBlocked)));
        let c = ctx.db.conn();
        assert!(is_locked(c, d("2026-01-01")).unwrap());
        let n: i64 = c
            .query_row(
                "SELECT count(*) FROM overrides WHERE batch_id = ?1",
                [b],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "refused undo deletes nothing");
    }

    #[test]
    fn mark_expired_keeps_the_first_timestamp() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        let b = batch(c);
        lock(c, d("2026-01-01"), "{}", ts(10), b).unwrap();
        mark_expired(c, d("2026-01-01"), ts(50)).unwrap();
        mark_expired(c, d("2026-01-01"), ts(60)).unwrap();
        let t: i64 = c
            .query_row("SELECT expired_at_ts FROM days", [], |r| r.get(0))
            .unwrap();
        assert_eq!(t, 50);
    }

    #[test]
    fn due_days_excludes_expired_and_recent() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        let b = batch(c);
        lock(c, d("2026-01-03"), "{}", ts(900), b).unwrap();
        lock(c, d("2026-01-01"), "{}", ts(100), b).unwrap();
        lock(c, d("2026-01-02"), "{}", ts(100), b).unwrap();
        mark_expired(c, d("2026-01-02"), ts(500)).unwrap();
        assert_eq!(due_days(c, 500).unwrap(), vec![d("2026-01-01")]);
        assert_eq!(
            locked_days(c, d("2026-01-01"), d("2026-01-02")).unwrap(),
            vec![d("2026-01-01"), d("2026-01-02")]
        );
    }
}
