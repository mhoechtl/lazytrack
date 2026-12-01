//! The only code touching `overrides`.

use rusqlite::{Connection, OptionalExtension};

use super::model::{Action, Override};
use crate::core::error::Result;
use crate::core::time::Instant;
use crate::features::tracking::TopicId;

pub fn insert(
    conn: &Connection,
    start: Instant,
    end: Instant,
    action: Action,
    created_at: jiff::Timestamp,
) -> Result<()> {
    let (kind, topic) = match action {
        Action::Topic(t) => ("topic", Some(t.0)),
        Action::Break => ("break", None),
        Action::Delete => ("delete", None),
        Action::DropAgent => ("drop_agent", None),
    };
    conn.execute(
        "INSERT INTO overrides(start_ts, start_offset, end_ts, end_offset, action, topic_id, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (
            start.utc.as_millisecond(),
            start.offset.seconds(),
            end.utc.as_millisecond(),
            end.offset.seconds(),
            kind,
            topic,
            created_at.as_millisecond(),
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

/// Every override, oldest batch first.
pub fn all(conn: &Connection) -> Result<Vec<Override>> {
    let mut st = conn.prepare(
        "SELECT id, start_ts, start_offset, end_ts, end_offset, action, topic_id, created_at \
         FROM overrides ORDER BY created_at, id",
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
            created_at: jiff::Timestamp::from_millisecond(created)?,
        });
    }
    Ok(out)
}

/// Delete every row of one batch. Returns how many went.
pub fn delete_batch(conn: &Connection, created_at: jiff::Timestamp) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM overrides WHERE created_at = ?1",
        [created_at.as_millisecond()],
    )?)
}

/// The newest batch key, if any.
pub fn latest_batch(conn: &Connection) -> Result<Option<jiff::Timestamp>> {
    let ms: Option<i64> = conn
        .query_row("SELECT MAX(created_at) FROM overrides", [], |r| r.get(0))
        .optional()?
        .flatten();
    Ok(ms.map(jiff::Timestamp::from_millisecond).transpose()?)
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
        c.execute("INSERT INTO topics(project) VALUES ('a'), ('b')", [])
            .unwrap();
        let base = vec![Span {
            what: Slot::Topic(TopicId(1)),
            start: at(0),
            end: at(10_000),
        }];
        let batch = jiff::Timestamp::from_millisecond(5).unwrap();
        insert(c, at(2000), at(4000), Action::Topic(TopicId(2)), batch).unwrap();
        insert(c, at(6000), at(8000), Action::Delete, batch).unwrap();
        assert_eq!(latest_batch(c).unwrap(), Some(batch));
        assert_eq!(apply_overrides(&base, &all(c).unwrap()).len(), 4);
        assert_eq!(delete_batch(c, batch).unwrap(), 2);
        assert_eq!(apply_overrides(&base, &all(c).unwrap()), base);
        assert_eq!(latest_batch(c).unwrap(), None);
    }
}
