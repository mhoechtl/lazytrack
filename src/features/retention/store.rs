//! The only code touching `days`.

use rusqlite::{Connection, OptionalExtension};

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
        assert!(review::service::undo(&mut ctx).unwrap());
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
