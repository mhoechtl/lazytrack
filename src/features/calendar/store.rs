//! The only code touching `calendar_sources` and `calendar_events`.

use rusqlite::{Connection, OptionalExtension, params};

use super::model::{Error, FetchState, Meeting, NewEvent, Result, SecretUrl, Source, SourceKind};
use crate::core::time::Day;

fn day_text(d: Day) -> String {
    d.0.to_string()
}

const SOURCE_COLS: &str = "id, kind, url, etag, last_modified, last_attempt_ms, last_ok_ms, \
                           last_status";

fn source_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(Source, bool)> {
    let kind: String = r.get(1)?;
    let parsed = SourceKind::parse(&kind);
    Ok((
        Source {
            id: r.get(0)?,
            kind: parsed.unwrap_or(SourceKind::File),
            url: SecretUrl::new(r.get(2)?),
            etag: r.get(3)?,
            last_modified: r.get(4)?,
            last_attempt_ms: r.get(5)?,
            last_ok_ms: r.get(6)?,
            last_status: r.get(7)?,
        },
        parsed.is_some(),
    ))
}

fn checked((s, ok): (Source, bool)) -> Result<Source> {
    if ok { Ok(s) } else { Err(Error::BadRow(s.id)) }
}

/// Store a new source and return its id.
pub fn insert_source(
    conn: &Connection,
    kind: SourceKind,
    url: &SecretUrl,
    created_ms: i64,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO calendar_sources(kind, url, created_ms) VALUES (?1, ?2, ?3)",
        params![kind.as_str(), url.expose(), created_ms],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Every source, by id.
pub fn sources(conn: &Connection) -> Result<Vec<Source>> {
    let mut st = conn.prepare(&format!(
        "SELECT {SOURCE_COLS} FROM calendar_sources ORDER BY id"
    ))?;
    let rows = st
        .query_map([], source_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(checked).collect()
}

pub fn source(conn: &Connection, id: i64) -> Result<Option<Source>> {
    conn.query_row(
        &format!("SELECT {SOURCE_COLS} FROM calendar_sources WHERE id = ?1"),
        [id],
        source_row,
    )
    .optional()?
    .map(checked)
    .transpose()
}

/// Delete the source; its events follow through `ON DELETE CASCADE`. False when absent.
/// Events of locked days go too: the frozen tidied day in `days` keeps what was locked.
pub fn delete_source(conn: &Connection, id: i64) -> Result<bool> {
    Ok(conn.execute("DELETE FROM calendar_sources WHERE id = ?1", [id])? > 0)
}

pub fn set_fetch_state(conn: &Connection, id: i64, st: &FetchState) -> Result<()> {
    conn.execute(
        "UPDATE calendar_sources SET etag = ?2, last_modified = ?3, last_attempt_ms = ?4, \
         last_ok_ms = ?5, last_status = ?6 WHERE id = ?1",
        params![
            id,
            st.etag,
            st.last_modified,
            st.last_attempt_ms,
            st.last_ok_ms,
            st.last_status
        ],
    )?;
    Ok(())
}

/// Replace the source's events of `days` with those of `events` that fall on them.
/// Events on other days are ignored, and other days' rows are never touched. Run it
/// inside the caller's transaction so a sync is all or nothing.
pub fn replace_events(
    conn: &Connection,
    source_id: i64,
    days: &[Day],
    events: &[NewEvent],
) -> Result<()> {
    let mut del = conn.prepare("DELETE FROM calendar_events WHERE source_id = ?1 AND day = ?2")?;
    for d in days {
        del.execute(params![source_id, day_text(*d)])?;
    }
    let mut ins = conn.prepare(
        "INSERT OR REPLACE INTO calendar_events \
         (source_id, uid, recurrence_ms, start_ms, end_ms, title, tentative, day) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for e in events.iter().filter(|e| days.contains(&e.day)) {
        ins.execute(params![
            source_id,
            e.uid,
            e.recurrence_ms,
            e.start_ms,
            e.end_ms,
            e.title,
            e.tentative,
            day_text(e.day)
        ])?;
    }
    Ok(())
}

/// Events of every source overlapping `[from_ms, to_ms)`, earliest start first, then id.
pub fn events_between(conn: &Connection, from_ms: i64, to_ms: i64) -> Result<Vec<Meeting>> {
    let mut st = conn.prepare(
        "SELECT id, start_ms, end_ms, title, tentative FROM calendar_events \
         WHERE start_ms < ?2 AND end_ms > ?1 ORDER BY start_ms, id",
    )?;
    let rows = st
        .query_map([from_ms, to_ms], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, bool>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(event_id, s, e, title, tentative)| {
            Ok(Meeting {
                start: jiff::Timestamp::from_millisecond(s)?,
                end: jiff::Timestamp::from_millisecond(e)?,
                title,
                tentative,
                event_id,
            })
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::db::open_in_memory;

    fn day(s: &str) -> Day {
        Day(s.parse().unwrap())
    }

    fn ev(uid: &str, d: &str, start_ms: i64) -> NewEvent {
        NewEvent {
            uid: uid.into(),
            recurrence_ms: None,
            start_ms,
            end_ms: start_ms + 1000,
            title: Some("t".into()),
            tentative: false,
            day: day(d),
        }
    }

    fn url() -> SecretUrl {
        SecretUrl::new("https://h/tok".into())
    }

    #[test]
    fn secret_url_debug_hides_value() {
        assert!(!format!("{:?}", url()).contains("tok"));
        let db = open_in_memory().unwrap();
        let id = insert_source(db.conn(), SourceKind::Url, &url(), 1).unwrap();
        let s = source(db.conn(), id).unwrap().unwrap();
        assert!(!format!("{s:?}").contains("tok"));
        assert_eq!(s.url.expose(), "https://h/tok");
    }

    #[test]
    fn replace_events_only_touches_given_days() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        let id = insert_source(c, SourceKind::File, &url(), 1).unwrap();
        let (a, b) = ("2026-12-01", "2026-12-02");
        replace_events(c, id, &[day(a), day(b)], &[ev("x", a, 10), ev("y", b, 20)]).unwrap();
        replace_events(c, id, &[day(b)], &[]).unwrap();
        let left = events_between(c, 0, 100).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].start.as_millisecond(), 10);
    }

    #[test]
    fn replace_events_is_idempotent_and_ignores_other_days() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        let id = insert_source(c, SourceKind::File, &url(), 1).unwrap();
        let a = "2026-12-01";
        let evs = [ev("x", a, 10), ev("z", "2026-12-05", 30)];
        replace_events(c, id, &[day(a)], &evs).unwrap();
        replace_events(c, id, &[day(a)], &evs).unwrap();
        assert_eq!(events_between(c, 0, 100).unwrap().len(), 1);
    }

    #[test]
    fn delete_source_cascades() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        let id = insert_source(c, SourceKind::Url, &url(), 1).unwrap();
        replace_events(c, id, &[day("2026-12-01")], &[ev("x", "2026-12-01", 10)]).unwrap();
        assert!(delete_source(c, id).unwrap());
        assert_eq!(events_between(c, 0, 100).unwrap(), vec![]);
        assert_eq!(sources(c).unwrap(), vec![]);
        assert!(!delete_source(c, id).unwrap());
    }

    #[test]
    fn fetch_state_round_trips() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        let id = insert_source(c, SourceKind::Url, &url(), 1).unwrap();
        let st = FetchState {
            etag: Some("e".into()),
            last_modified: None,
            last_attempt_ms: Some(5),
            last_ok_ms: Some(5),
            last_status: Some("ok".into()),
        };
        set_fetch_state(c, id, &st).unwrap();
        let s = source(c, id).unwrap().unwrap();
        assert_eq!(s.etag.as_deref(), Some("e"));
        assert_eq!(s.last_ok_ms, Some(5));
        assert!(source(c, id + 1).unwrap().is_none());
    }
}
