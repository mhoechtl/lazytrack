//! The only code touching `topics`, `manual_events` and `notes`.

use rusqlite::{Connection, OptionalExtension, Row};

use super::model::{Note, TimerEvent, TimerKind, Topic, TopicId};
use crate::core::error::Result;
use crate::core::time::Instant;

/// Reserved spool source name: nobody may forge user input through the spool.
pub const SOURCE: &str = "manual";

fn topic_row(r: &Row<'_>) -> rusqlite::Result<Topic> {
    Ok(Topic {
        id: TopicId(r.get(0)?),
        name: r.get(1)?,
    })
}

/// Active local topics, oldest first.
pub fn topics(conn: &Connection) -> Result<Vec<Topic>> {
    let mut st = conn.prepare("SELECT id, name FROM topics WHERE active = 1 ORDER BY id")?;
    let rows = st.query_map([], topic_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Every topic row, oldest first.
pub fn all_topics(conn: &Connection) -> Result<Vec<Topic>> {
    let mut st = conn.prepare("SELECT id, name FROM topics ORDER BY id")?;
    let rows = st.query_map([], topic_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// `(id, name, active)` of every topic, oldest first.
pub fn topic_index(conn: &Connection) -> Result<Vec<(TopicId, String, bool)>> {
    let mut st = conn.prepare("SELECT id, name, active FROM topics ORDER BY id")?;
    let rows = st.query_map([], |r| Ok((TopicId(r.get(0)?), r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn topic(conn: &Connection, id: TopicId) -> Result<Option<Topic>> {
    Ok(conn
        .query_row(
            "SELECT id, name FROM topics WHERE id = ?1",
            [id.0],
            topic_row,
        )
        .optional()?)
}

pub fn insert_topic(conn: &Connection, name: &str, now: jiff::Timestamp) -> Result<TopicId> {
    conn.execute(
        "INSERT INTO topics(name, created_at_ts) VALUES (?1, ?2)",
        (name, now.as_millisecond()),
    )?;
    Ok(TopicId(conn.last_insert_rowid()))
}

/// Store one timer event at `at`; `now` is when the user entered it.
pub fn insert_event(
    conn: &Connection,
    at: Instant,
    kind: TimerKind,
    now: jiff::Timestamp,
) -> Result<()> {
    let (k, topic, end) = match kind {
        TimerKind::Start(t) => ("start", Some(t.0), None),
        TimerKind::Stop => ("stop", None, None),
        TimerKind::BreakStart => ("break_start", None, None),
        TimerKind::BreakEnd => ("break_end", None, None),
        TimerKind::Break { end } => ("break", None, Some(end.utc.as_millisecond())),
    };
    conn.execute(
        "INSERT INTO manual_events(ts, utc_offset, kind, topic_id, end_ts, created_at_ts) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        (
            at.utc.as_millisecond(),
            at.offset.seconds(),
            k,
            topic,
            end,
            now.as_millisecond(),
        ),
    )?;
    Ok(())
}

/// Timer events, oldest first. Rows with an unknown kind or an out-of-range time are
/// skipped, so one bad row never locks out every command.
pub fn events(conn: &Connection) -> Result<Vec<TimerEvent>> {
    let mut st = conn.prepare(
        "SELECT id, ts, utc_offset, kind, topic_id, end_ts FROM manual_events ORDER BY ts, id",
    )?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i32>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<i64>>(4)?,
            r.get::<_, Option<i64>>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, ts, off, kind, topic, end) = row?;
        let kind = match (kind.as_str(), topic) {
            ("start", Some(t)) => TimerKind::Start(TopicId(t)),
            ("stop", _) => TimerKind::Stop,
            ("break_start", _) => TimerKind::BreakStart,
            ("break_end", _) => TimerKind::BreakEnd,
            ("break", _) => match end.and_then(|e| instant(e, off).ok()) {
                Some(end) => TimerKind::Break { end },
                None => continue,
            },
            _ => continue,
        };
        let Ok(at) = instant(ts, off) else { continue };
        out.push(TimerEvent { seq, at, kind });
    }
    Ok(out)
}

fn instant(ts: i64, off: i32) -> Result<Instant> {
    Ok(Instant {
        utc: jiff::Timestamp::from_millisecond(ts)?,
        offset: jiff::tz::Offset::from_seconds(off)?,
    })
}

/// Store a note at `at`; `now` is when the user typed it. Equal notes are both kept.
pub fn insert_note(conn: &Connection, at: Instant, text: &str, now: jiff::Timestamp) -> Result<()> {
    conn.execute(
        "INSERT INTO notes(ts, utc_offset, text, created_at_ts) VALUES (?1, ?2, ?3, ?4)",
        (
            at.utc.as_millisecond(),
            at.offset.seconds(),
            text,
            now.as_millisecond(),
        ),
    )?;
    Ok(())
}

/// Notes, oldest first.
pub fn notes(conn: &Connection) -> Result<Vec<Note>> {
    let mut st = conn.prepare("SELECT id, ts, utc_offset, text FROM notes ORDER BY ts, id")?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i32>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, ts, off, text) = row?;
        out.push(Note {
            seq,
            at: instant(ts, off)?,
            text,
        });
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::db::open_in_memory;

    fn at(ms: i64) -> Instant {
        instant(ms, 0).unwrap()
    }

    fn now() -> jiff::Timestamp {
        jiff::Timestamp::from_millisecond(99).unwrap()
    }

    #[test]
    fn unreadable_row_is_skipped_not_fatal() {
        let db = open_in_memory().unwrap();
        let conn = db.conn();
        conn.execute(
            "INSERT INTO manual_events(ts, utc_offset, kind, created_at_ts) \
             VALUES (5, 999999999, 'stop', 5)",
            [],
        )
        .unwrap();
        assert_eq!(events(conn).unwrap(), []);
    }

    #[test]
    fn start_needs_an_existing_topic() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        assert!(insert_event(c, at(1), TimerKind::Start(TopicId(7)), now()).is_err());
        let t = insert_topic(c, "acme", now()).unwrap();
        insert_event(c, at(1), TimerKind::Start(t), now()).unwrap();
        assert_eq!(events(c).unwrap()[0].kind, TimerKind::Start(t));
    }

    #[test]
    fn equal_notes_both_kept_and_never_in_events() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        insert_note(c, at(1), "same", now()).unwrap();
        insert_note(c, at(1), "same", now()).unwrap();
        assert_eq!(notes(c).unwrap().len(), 2);
        let n: i64 = c
            .query_row("SELECT count(*) FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }
}
