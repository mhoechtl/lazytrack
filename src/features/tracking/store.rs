//! The only code touching `topics` and manual timer rows in `events`.

use rusqlite::{Connection, OptionalExtension, Row};

use super::model::{Note, TimerEvent, TimerKind, Topic, TopicId};
use crate::core::error::Result;
use crate::core::time::Instant;

/// `events.source` for manual timer rows.
pub const SOURCE: &str = "manual";

fn topic_row(r: &Row<'_>) -> rusqlite::Result<Topic> {
    Ok(Topic {
        id: TopicId(r.get(0)?),
        name: r.get(1)?,
    })
}

/// Active local topics, oldest first.
pub fn topics(conn: &Connection) -> Result<Vec<Topic>> {
    let mut st = conn.prepare(
        "SELECT id, project FROM topics WHERE tracker IS NULL AND active = 1 ORDER BY id",
    )?;
    let rows = st.query_map([], topic_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Every topic row, oldest first.
pub fn all_topics(conn: &Connection) -> Result<Vec<Topic>> {
    let mut st = conn.prepare("SELECT id, project FROM topics ORDER BY id")?;
    let rows = st.query_map([], topic_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// `(id, name, active)` of every topic, oldest first.
pub fn topic_index(conn: &Connection) -> Result<Vec<(TopicId, String, bool)>> {
    let mut st = conn.prepare("SELECT id, project, active FROM topics ORDER BY id")?;
    let rows = st.query_map([], |r| Ok((TopicId(r.get(0)?), r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn topic(conn: &Connection, id: TopicId) -> Result<Option<Topic>> {
    Ok(conn
        .query_row(
            "SELECT id, project FROM topics WHERE id = ?1",
            [id.0],
            topic_row,
        )
        .optional()?)
}

pub fn insert_topic(conn: &Connection, name: &str) -> Result<TopicId> {
    conn.execute("INSERT INTO topics(project) VALUES (?1)", [name])?;
    Ok(TopicId(conn.last_insert_rowid()))
}

pub fn insert_event(conn: &Connection, at: Instant, kind: TimerKind) -> Result<()> {
    let (k, data) = match kind {
        TimerKind::Start(t) => ("start", format!("{{\"topic\":{}}}", t.0)),
        TimerKind::Stop => ("stop", "{}".to_owned()),
        TimerKind::BreakStart => ("break_start", "{}".to_owned()),
        TimerKind::BreakEnd => ("break_end", "{}".to_owned()),
        TimerKind::Break { end } => ("break", format!("{{\"end\":{}}}", end.utc.as_millisecond())),
    };
    conn.execute(
        "INSERT OR IGNORE INTO events(ts, utc_offset, source, kind, data_json) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        (
            at.utc.as_millisecond(),
            at.offset.seconds(),
            SOURCE,
            k,
            data,
        ),
    )?;
    Ok(())
}

/// Manual timer events, oldest first. Rows with another kind (e.g. `note`) or an
/// out-of-range time are skipped, so one bad row never locks out every command.
pub fn events(conn: &Connection) -> Result<Vec<TimerEvent>> {
    let mut st = conn.prepare(
        "SELECT id, ts, utc_offset, kind, json_extract(data_json, '$.topic'), \
         json_extract(data_json, '$.end') \
         FROM events WHERE source = ?1 ORDER BY ts, id",
    )?;
    let rows = st.query_map([SOURCE], |r| {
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

/// Store a note; the JSON is built by SQLite so the text needs no escaping here.
pub fn insert_note(conn: &Connection, at: Instant, text: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO events(ts, utc_offset, source, kind, data_json) \
         VALUES (?1, ?2, ?3, 'note', json_object('text', ?4))",
        (at.utc.as_millisecond(), at.offset.seconds(), SOURCE, text),
    )?;
    Ok(())
}

/// Manual notes, oldest first.
pub fn notes(conn: &Connection) -> Result<Vec<Note>> {
    let mut st = conn.prepare(
        "SELECT id, ts, utc_offset, json_extract(data_json, '$.text') \
         FROM events WHERE source = ?1 AND kind = 'note' ORDER BY ts, id",
    )?;
    let rows = st.query_map([SOURCE], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i32>(2)?,
            r.get::<_, Option<String>>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, ts, off, text) = row?;
        out.push(Note {
            seq,
            at: instant(ts, off)?,
            text: text.unwrap_or_default(),
        });
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::db::open_in_memory;

    #[test]
    fn unreadable_row_is_skipped_not_fatal() {
        let db = open_in_memory().unwrap();
        let conn = db.conn();
        conn.execute(
            "INSERT INTO events(ts, utc_offset, source, kind, data_json) \
             VALUES (5, 999999999, ?1, 'start', '{\"topic\":1}')",
            [SOURCE],
        )
        .unwrap();
        assert_eq!(events(conn).unwrap(), []);
    }
}
