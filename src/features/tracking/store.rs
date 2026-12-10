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

/// `(id, name, active)` of every topic, oldest first. A merged-away name maps to its
/// target's id and state (D21) and comes after every real topic, so an id-to-name
/// lookup finds the target's own name first.
pub fn topic_index(conn: &Connection) -> Result<Vec<(TopicId, String, bool)>> {
    let mut st = conn.prepare(
        "SELECT COALESCE(t.merged_into, t.id), t.name, COALESCE(m.active, t.active) \
         FROM topics t LEFT JOIN topics m ON m.id = t.merged_into \
         ORDER BY t.merged_into IS NOT NULL, t.id",
    )?;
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

/// The topic named `name` (any case), active or not. Compares with SQLite `lower`,
/// the same function as the unique index `topics_name`.
pub fn find_topic(conn: &Connection, name: &str) -> Result<Option<Topic>> {
    Ok(conn
        .query_row(
            "SELECT id, name FROM topics WHERE lower(name) = lower(?1)",
            [name],
            topic_row,
        )
        .optional()?)
}

/// Another topic than `id` whose name equals `name` in the unique index's sense.
pub fn name_taken(conn: &Connection, name: &str, id: TopicId) -> Result<Option<Topic>> {
    Ok(conn
        .query_row(
            "SELECT id, name FROM topics WHERE lower(name) = lower(?1) AND id <> ?2",
            (name, id.0),
            topic_row,
        )
        .optional()?)
}

/// The topic `id` was merged into, if any.
pub fn merged_into(conn: &Connection, id: TopicId) -> Result<Option<TopicId>> {
    Ok(conn
        .query_row(
            "SELECT merged_into FROM topics WHERE id = ?1",
            [id.0],
            |r| r.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten()
        .map(TopicId))
}

/// Record that `from` was merged into `into`, and repoint earlier merges into `from`.
pub fn set_merged(conn: &Connection, from: TopicId, into: TopicId) -> Result<()> {
    conn.execute(
        "UPDATE topics SET merged_into = ?2 WHERE id = ?1 OR merged_into = ?1",
        (from.0, into.0),
    )?;
    Ok(())
}

/// Insert a topic. Callers check the name is free first (see `service::named`).
pub fn insert_topic(conn: &Connection, name: &str, now: jiff::Timestamp) -> Result<Topic> {
    conn.execute(
        "INSERT INTO topics(name, created_at_ts) VALUES (?1, ?2)",
        (name, now.as_millisecond()),
    )?;
    Ok(Topic {
        id: TopicId(conn.last_insert_rowid()),
        name: name.to_owned(),
    })
}

pub fn rename_topic(conn: &Connection, id: TopicId, name: &str) -> Result<()> {
    conn.execute("UPDATE topics SET name = ?1 WHERE id = ?2", (name, id.0))?;
    Ok(())
}

pub fn set_active(conn: &Connection, id: TopicId, active: bool) -> Result<()> {
    conn.execute(
        "UPDATE topics SET active = ?1 WHERE id = ?2",
        (active, id.0),
    )?;
    Ok(())
}

/// Point every timer event of `from` at `to`.
pub fn move_events(conn: &Connection, from: TopicId, to: TopicId) -> Result<()> {
    conn.execute(
        "UPDATE manual_events SET topic_id = ?2 WHERE topic_id = ?1",
        (from.0, to.0),
    )?;
    Ok(())
}

/// Store one timer event at `at`; `now` is when the user entered it. `batch` makes it
/// part of an undo batch (`None` = not undoable).
pub fn insert_event(
    conn: &Connection,
    at: Instant,
    kind: TimerKind,
    now: jiff::Timestamp,
    batch: Option<i64>,
) -> Result<i64> {
    let (k, topic, end, note) = match kind {
        TimerKind::Start(t) => ("start", Some(t.0), None, None),
        TimerKind::Stop => ("stop", None, None, None),
        TimerKind::BreakStart => ("break_start", None, None, None),
        TimerKind::BreakEnd => ("break_end", None, None, None),
        TimerKind::Break { end } => ("break", None, Some(end.utc.as_millisecond()), None),
        TimerKind::Hint { topic, note_id } => ("hint", Some(topic.0), None, note_id),
        TimerKind::HintEnd => ("hint_end", None, None, None),
    };
    conn.execute(
        "INSERT INTO manual_events(ts, utc_offset, kind, topic_id, end_ts, created_at_ts, batch_id, note_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        (
            at.utc.as_millisecond(),
            at.offset.seconds(),
            k,
            topic,
            end,
            now.as_millisecond(),
            batch,
            note,
        ),
    )?;
    Ok(conn.last_insert_rowid())
}

/// Timer events, oldest first. Rows with an unknown kind or an out-of-range time are
/// skipped, so one bad row never locks out every command.
pub fn events(conn: &Connection) -> Result<Vec<TimerEvent>> {
    let mut st = conn.prepare(
        "SELECT id, ts, utc_offset, kind, topic_id, end_ts, note_id FROM manual_events \
         ORDER BY ts, id",
    )?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i32>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<i64>>(4)?,
            r.get::<_, Option<i64>>(5)?,
            r.get::<_, Option<i64>>(6)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, ts, off, kind, topic, end, note_id) = row?;
        let kind = match (kind.as_str(), topic) {
            ("start", Some(t)) => TimerKind::Start(TopicId(t)),
            ("stop", _) => TimerKind::Stop,
            ("break_start", _) => TimerKind::BreakStart,
            ("break_end", _) => TimerKind::BreakEnd,
            ("hint", Some(t)) => TimerKind::Hint {
                topic: TopicId(t),
                note_id,
            },
            ("hint_end", _) => TimerKind::HintEnd,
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
pub fn insert_note(
    conn: &Connection,
    at: Instant,
    text: &str,
    now: jiff::Timestamp,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO notes(ts, utc_offset, text, created_at_ts) VALUES (?1, ?2, ?3, ?4)",
        (
            at.utc.as_millisecond(),
            at.offset.seconds(),
            text,
            now.as_millisecond(),
        ),
    )?;
    Ok(conn.last_insert_rowid())
}

/// Notes, oldest first, each with the hint event that carries it.
pub fn notes(conn: &Connection) -> Result<Vec<Note>> {
    let mut st = conn.prepare(
        "SELECT n.id, n.ts, n.utc_offset, n.text, \
         (SELECT MIN(e.id) FROM manual_events e WHERE e.note_id = n.id) \
         FROM notes n ORDER BY n.ts, n.id",
    )?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i32>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<i64>>(4)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, ts, off, text, hint) = row?;
        out.push(Note {
            seq,
            at: instant(ts, off)?,
            text,
            hint,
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
            "INSERT INTO manual_events(ts, utc_offset, kind, created_at_ts) \
             VALUES (5, 999999999, 'stop', 5)",
            [],
        )
        .unwrap();
        assert_eq!(events(conn).unwrap(), []);
    }
}
