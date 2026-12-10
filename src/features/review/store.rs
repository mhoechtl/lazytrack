//! The only code touching `overrides`, `batches` and `sort_answers`.

use rusqlite::{Connection, OptionalExtension};

use super::model::{Action, LastAnswer, Override};
use crate::core::error::Result;
use crate::core::time::Instant;
use crate::features::tracking::TopicId;

pub fn insert(
    conn: &Connection,
    start: Instant,
    end: Instant,
    action: Action,
    batch: i64,
) -> Result<()> {
    let (kind, topic) = match action {
        Action::Topic(t) => ("topic", Some(t.0)),
        Action::Timer(t) => ("timer", Some(t.0)),
        Action::Break => ("break", None),
        Action::Delete => ("delete", None),
        Action::DropAgent => ("drop_agent", None),
    };
    conn.execute(
        "INSERT INTO overrides(start_ts, start_offset, end_ts, end_offset, action, topic_id, batch_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (
            start.utc.as_millisecond(),
            start.offset.seconds(),
            end.utc.as_millisecond(),
            end.offset.seconds(),
            kind,
            topic,
            batch,
        ),
    )?;
    Ok(())
}

fn instant(ts: i64, off: i32) -> Result<Instant> {
    Ok(Instant {
        utc: jiff::Timestamp::from_millisecond(ts)?,
        offset: jiff::tz::Offset::from_seconds(off)?,
    })
}

/// Open a new undo batch; every row of one user edit carries its id.
pub fn new_batch(conn: &Connection, now: jiff::Timestamp) -> Result<i64> {
    conn.execute(
        "INSERT INTO batches(created_at_ts) VALUES (?1)",
        [now.as_millisecond()],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Every override, oldest batch first.
pub fn all(conn: &Connection) -> Result<Vec<Override>> {
    let mut st = conn.prepare(
        "SELECT id, start_ts, start_offset, end_ts, end_offset, action, topic_id, batch_id \
         FROM overrides ORDER BY batch_id, id",
    )?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i32>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i32>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, Option<i64>>(6)?,
            r.get::<_, i64>(7)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, s, so, e, eo, kind, topic, created) = row?;
        let action = match (kind.as_str(), topic) {
            ("topic", Some(t)) => Action::Topic(TopicId(t)),
            ("timer", Some(t)) => Action::Timer(TopicId(t)),
            ("break", _) => Action::Break,
            ("delete", _) => Action::Delete,
            ("drop_agent", _) => Action::DropAgent,
            _ => continue,
        };
        out.push(Override {
            id,
            start: instant(s, so)?,
            end: instant(e, eo)?,
            action,
            batch: created,
        });
    }
    Ok(out)
}

/// Point every override of topic `from` at `to`.
pub fn move_topic(conn: &Connection, from: TopicId, to: TopicId) -> Result<()> {
    conn.execute(
        "UPDATE overrides SET topic_id = ?2 WHERE topic_id = ?1",
        (from.0, to.0),
    )?;
    conn.execute(
        "UPDATE sort_answers SET prior_topic_id = ?2 WHERE prior_topic_id = ?1",
        (from.0, to.0),
    )?;
    Ok(())
}

/// Delete one batch: its rows in every table that carries `batch_id`, then the batch.
/// When a later timer event exists (the timer moved on since), the batch's timer
/// events stay and lose their batch: only the overrides go, so no tracked time is lost
/// (D26). Hint events never move the timer: they always go, and a later hint does not
/// count as the timer moving on. Returns how many rows went.
pub fn delete_batch(conn: &Connection, batch: i64) -> Result<usize> {
    // A hint's note goes with it; the event references it, so it is deleted after.
    let mut st = conn
        .prepare("SELECT note_id FROM manual_events WHERE batch_id = ?1 AND note_id IS NOT NULL")?;
    let notes = st
        .query_map([batch], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut events = conn.execute(
        "DELETE FROM manual_events WHERE batch_id = ?1 AND kind IN ('hint', 'hint_end')",
        [batch],
    )?;
    for id in notes {
        conn.execute("DELETE FROM notes WHERE id = ?1", [id])?;
    }
    let moved_on: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM manual_events WHERE kind NOT IN ('hint', 'hint_end') \
         AND id > (SELECT MAX(id) FROM manual_events WHERE batch_id = ?1))",
        [batch],
        |r| r.get(0),
    )?;
    if moved_on {
        conn.execute(
            "UPDATE manual_events SET batch_id = NULL WHERE batch_id = ?1",
            [batch],
        )?;
    } else {
        events += conn.execute("DELETE FROM manual_events WHERE batch_id = ?1", [batch])?;
    }
    let n = conn.execute("DELETE FROM overrides WHERE batch_id = ?1", [batch])? + events;
    conn.execute("DELETE FROM batches WHERE id = ?1", [batch])?;
    Ok(n)
}

/// The timer event kinds stored in `batch`.
pub fn batch_kinds(conn: &Connection, batch: i64) -> Result<Vec<String>> {
    let mut st = conn.prepare("SELECT kind FROM manual_events WHERE batch_id = ?1")?;
    Ok(st
        .query_map([batch], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

/// The newest batch, if any.
pub fn latest_batch(conn: &Connection) -> Result<Option<i64>> {
    Ok(conn
        .query_row("SELECT MAX(id) FROM batches", [], |r| r.get(0))
        .optional()?
        .flatten())
}

/// Store one sort answer. No text: a rule answer has `rule_id`, a snooze `key_hash`.
pub fn insert_answer(
    conn: &Connection,
    answer: &str,
    rule_id: Option<i64>,
    snooze: Option<(i64, i64)>,
    prior: Option<(Option<i64>, i64, i64)>,
    scrub_pending: bool,
    now_ms: i64,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO sort_answers(answer, rule_id, key_hash, snooze_until_ts, scrub_pending,
                                  created_at_ts, prior_topic_id, prior_flags,
                                  prior_confirmed_at_ts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![
            answer,
            rule_id,
            snooze.map(|s| s.0),
            snooze.map(|s| s.1),
            scrub_pending,
            now_ms,
            prior.and_then(|p| p.0),
            prior.map(|p| p.1),
            prior.map(|p| p.2),
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Key hashes of snoozes still running at `now_ms`.
pub fn snoozed(conn: &Connection, now_ms: i64) -> Result<Vec<i64>> {
    let mut st = conn.prepare(
        "SELECT key_hash FROM sort_answers
         WHERE answer = 'later' AND key_hash IS NOT NULL AND snooze_until_ts > ?1",
    )?;
    let rows = st.query_map([now_ms], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn last_answer(conn: &Connection) -> Result<Option<LastAnswer>> {
    Ok(conn
        .query_row(
            "SELECT id, answer = 'blocked', rule_id, scrub_pending, prior_topic_id, prior_flags,
                    prior_confirmed_at_ts, answer, created_at_ts
             FROM sort_answers ORDER BY id DESC LIMIT 1",
            [],
            |r| {
                let flags: Option<i64> = r.get(5)?;
                let confirmed: Option<i64> = r.get(6)?;
                let topic: Option<i64> = r.get(4)?;
                Ok(LastAnswer {
                    id: r.get(0)?,
                    blocked: r.get(1)?,
                    rule_id: r.get(2)?,
                    scrub_pending: r.get(3)?,
                    prior: flags.zip(confirmed).map(|(f, c)| (topic, f, c)),
                    answer: r.get(7)?,
                    created_at: r.get(8)?,
                })
            },
        )
        .optional()?)
}

pub fn delete_answer(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("DELETE FROM sort_answers WHERE id = ?1", [id])?;
    Ok(())
}

pub fn pending_scrubs(conn: &Connection) -> Result<usize> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM sort_answers WHERE scrub_pending = 1",
        [],
        |r| r.get(0),
    )?;
    Ok(usize::try_from(n).unwrap_or(0))
}

pub fn clear_pending_scrubs(conn: &Connection) -> Result<()> {
    conn.execute(
        "UPDATE sort_answers SET scrub_pending = 0 WHERE scrub_pending = 1",
        [],
    )?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::db::open_in_memory;
    use crate::features::review::logic::apply_overrides;
    use crate::features::review::model::Span;
    use crate::features::tracking::Slot;

    fn at(ms: i64) -> Instant {
        Instant {
            utc: jiff::Timestamp::from_millisecond(ms).unwrap(),
            offset: jiff::tz::Offset::UTC,
        }
    }

    #[test]
    fn insert_then_delete_batch_restores() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        c.execute(
            "INSERT INTO topics(name, created_at_ts) VALUES ('a', 0), ('b', 0)",
            [],
        )
        .unwrap();
        let base = vec![Span {
            what: Slot::Topic(TopicId(1)),
            start: at(0),
            end: at(10_000),
        }];
        let batch = new_batch(c, jiff::Timestamp::from_millisecond(5).unwrap()).unwrap();
        insert(c, at(2000), at(4000), Action::Topic(TopicId(2)), batch).unwrap();
        insert(c, at(6000), at(8000), Action::Delete, batch).unwrap();
        assert_eq!(latest_batch(c).unwrap(), Some(batch));
        assert_eq!(apply_overrides(&base, &all(c).unwrap()).len(), 4);
        assert_eq!(delete_batch(c, batch).unwrap(), 2);
        assert_eq!(apply_overrides(&base, &all(c).unwrap()), base);
        assert_eq!(latest_batch(c).unwrap(), None);
    }
}
