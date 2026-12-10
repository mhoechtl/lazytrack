//! The only code touching `agent_turns`, `agent_sessions`, `agent_session_topics`,
//! `agent_ingest`, and agent rows in `events` (read, and rewritten only by a privacy
//! scrub or raw-text expiry). An agent's `events.source` is its name.

use rusqlite::{Connection, OptionalExtension, params};

use super::model::{Agent, Session, StoredTurn, Turn, TurnSource};
use crate::core::error::Result;
use crate::core::hash::event_dedup;
use crate::core::time::Instant;

/// One `events` row of an agent source.
pub struct EventRow {
    pub id: i64,
    pub ts_ms: i64,
    pub utc_offset: i32,
    pub data_json: String,
    pub redact_rule_id: Option<i64>,
    /// Raw text expired (`text_state = 2`): the row carries no text facts.
    pub expired: bool,
}

fn instant(ms: i64, offset: i32) -> Option<Instant> {
    Some(Instant {
        utc: jiff::Timestamp::from_millisecond(ms).ok()?,
        offset: jiff::tz::Offset::from_seconds(offset).ok()?,
    })
}

fn event_rows(
    conn: &Connection,
    agent: Agent,
    sql: &str,
    args: &[&dyn rusqlite::ToSql],
) -> Result<Vec<EventRow>> {
    let mut stmt = conn.prepare(sql)?;
    let source = agent.as_str();
    let mut all: Vec<&dyn rusqlite::ToSql> = vec![&source];
    all.extend_from_slice(args);
    let rows = stmt
        .query_map(all.as_slice(), |r| {
            Ok(EventRow {
                id: r.get(0)?,
                ts_ms: r.get(1)?,
                utc_offset: r.get(2)?,
                data_json: r.get(3)?,
                redact_rule_id: r.get(4)?,
                expired: r.get::<_, i64>(5)? == 2,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Claude events with an id above `last_id`.
pub fn events_after(conn: &Connection, agent: Agent, last_id: i64) -> Result<Vec<EventRow>> {
    event_rows(
        conn,
        agent,
        "SELECT id, ts, utc_offset, data_json, redact_rule_id, text_state FROM events
         WHERE source = ?1 AND id > ?2 ORDER BY id",
        &[&last_id],
    )
}

/// Every event of one session, oldest first.
pub fn session_events(conn: &Connection, agent: Agent, session_id: &str) -> Result<Vec<EventRow>> {
    event_rows(
        conn,
        agent,
        "SELECT id, ts, utc_offset, data_json, redact_rule_id, text_state FROM events
         WHERE source = ?1
           AND stream = ?2
         ORDER BY ts, id",
        &[&session_id],
    )
}

/// Claude events not yet redacted, for a scrub.
pub fn unredacted_events(conn: &Connection, agent: Agent) -> Result<Vec<EventRow>> {
    event_rows(
        conn,
        agent,
        "SELECT id, ts, utc_offset, data_json, redact_rule_id, text_state FROM events
         WHERE source = ?1 AND text_state = ?2 ORDER BY id",
        &[&0],
    )
}

/// Replace one event's data with its redacted form. When an identical redacted row
/// already exists (the dedup index), this row is deleted instead: both said the same.
pub fn rewrite_redacted(conn: &Connection, id: i64, data_json: &str, rule_id: i64) -> Result<()> {
    rewrite(conn, id, data_json, 1, Some(rule_id))
}

/// Replace one event's data with its expired form (`text_state = 2`), keeping its
/// redact rule id. Duplicates merge as in [`rewrite_redacted`].
pub fn rewrite_expired(conn: &Connection, id: i64, data_json: &str) -> Result<()> {
    rewrite(conn, id, data_json, 2, None)
}

/// `rule_id` `None` keeps the stored one.
fn rewrite(
    conn: &Connection,
    id: i64,
    data_json: &str,
    state: i64,
    rule_id: Option<i64>,
) -> Result<()> {
    let row: Option<(String, String)> = conn
        .query_row("SELECT source, kind FROM events WHERE id = ?1", [id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let Some((source, kind)) = row else {
        return Ok(());
    };
    // A hash of a short title can be confirmed by guessing: rehash the stripped form.
    let r = conn.execute(
        "UPDATE events SET data_json = ?2, text_state = ?5, dedup = ?3,
           redact_rule_id = COALESCE(?4, redact_rule_id)
         WHERE id = ?1",
        params![
            id,
            data_json,
            event_dedup(&source, &kind, data_json),
            rule_id,
            state
        ],
    );
    match r {
        Ok(_) => Ok(()),
        Err(rusqlite::Error::SqliteFailure(e, _))
            if e.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
        {
            conn.execute("DELETE FROM events WHERE id = ?1", params![id])?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

/// Events of `agent` in `[from_ms, to_ms)` whose text has not expired.
pub fn unexpired_events_between(
    conn: &Connection,
    agent: Agent,
    from_ms: i64,
    to_ms: i64,
) -> Result<Vec<EventRow>> {
    event_rows(
        conn,
        agent,
        "SELECT id, ts, utc_offset, data_json, redact_rule_id, text_state FROM events
         WHERE source = ?1 AND ts >= ?2 AND ts < ?3 AND text_state <> 2 ORDER BY id",
        &[&from_ms, &to_ms],
    )
}

/// `(id, session_id, start_ts, utc_offset, has_branch)` of every turn of `agent` starting
/// in `[from_ms, to_ms)`.
pub type TurnDay = (i64, String, i64, i32, bool);

pub fn turns_starting_between(
    conn: &Connection,
    agent: Agent,
    from_ms: i64,
    to_ms: i64,
) -> Result<Vec<TurnDay>> {
    let mut st = conn.prepare(
        "SELECT id, session_id, start_ts, utc_offset, branch IS NOT NULL FROM agent_turns
         WHERE agent = ?1 AND start_ts >= ?2 AND start_ts < ?3",
    )?;
    let rows = st
        .query_map(params![agent.as_str(), from_ms, to_ms], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// `(start_ts, utc_offset)` of every turn of one session.
pub fn session_turn_starts(
    conn: &Connection,
    agent: Agent,
    session_id: &str,
) -> Result<Vec<(i64, i32)>> {
    let mut st = conn.prepare(
        "SELECT start_ts, utc_offset FROM agent_turns WHERE agent = ?1 AND session_id = ?2",
    )?;
    let rows = st
        .query_map(params![agent.as_str(), session_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// `(session_id, ts, utc_offset)` of every event of `agent` in `[from_ms, to_ms)`.
pub fn event_stamps_between(
    conn: &Connection,
    agent: Agent,
    from_ms: i64,
    to_ms: i64,
) -> Result<Vec<(String, i64, i32)>> {
    let mut st = conn.prepare(
        "SELECT stream, ts, utc_offset FROM events
         WHERE source = ?1 AND stream IS NOT NULL AND ts >= ?2 AND ts < ?3",
    )?;
    let rows = st
        .query_map(params![agent.as_str(), from_ms, to_ms], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// `(ts, utc_offset)` of every event of one session.
pub fn session_event_stamps(
    conn: &Connection,
    agent: Agent,
    session_id: &str,
) -> Result<Vec<(i64, i32)>> {
    let mut st =
        conn.prepare("SELECT ts, utc_offset FROM events WHERE source = ?1 AND stream = ?2")?;
    let rows = st
        .query_map(params![agent.as_str(), session_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Drop one turn's branch.
pub fn clear_turn_branch(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("UPDATE agent_turns SET branch = NULL WHERE id = ?1", [id])?;
    Ok(())
}

/// Drop a session's raw text (title, cwd, branch, remote); topic, rule and timing stay.
/// Returns whether it held any.
pub fn clear_session_text(conn: &Connection, agent: Agent, session_id: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE agent_sessions SET title = NULL, cwd = NULL, branch = NULL, git_remote = NULL
         WHERE agent = ?1 AND session_id = ?2
           AND (title IS NOT NULL OR cwd IS NOT NULL OR branch IS NOT NULL
                OR git_remote IS NOT NULL)",
        params![agent.as_str(), session_id],
    )?;
    Ok(n > 0)
}

/// `(topic_id, rule_id)` stored on a session at its last rebuild.
pub fn stored_topic(
    conn: &Connection,
    agent: Agent,
    session_id: &str,
) -> Result<Option<(Option<i64>, Option<i64>)>> {
    Ok(conn
        .query_row(
            "SELECT topic_id, rule_id FROM agent_sessions WHERE agent = ?2 AND session_id = ?1",
            params![session_id, agent.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// Every session id seen in claude events.
pub fn all_session_ids(conn: &Connection, agent: Agent) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare("SELECT DISTINCT stream FROM events WHERE source = ?1 AND stream IS NOT NULL")?;
    let ids = stmt
        .query_map(params![agent.as_str()], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids)
}

/// Remote stored for a session, kept when git is unavailable at a later ingest.
pub fn stored_remote(conn: &Connection, agent: Agent, session_id: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT git_remote FROM agent_sessions WHERE agent = ?2 AND session_id = ?1",
            params![session_id, agent.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .flatten())
}

/// The topic picked by hand for a session.
pub fn manual_topic(conn: &Connection, agent: Agent, session_id: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT topic_id FROM agent_session_topics WHERE agent = ?2 AND session_id = ?1",
            params![session_id, agent.as_str()],
            |r| r.get(0),
        )
        .optional()?)
}

/// Record a manual pick and show it on the session at once.
pub fn set_manual_topic(
    conn: &Connection,
    agent: Agent,
    session_id: &str,
    topic_id: i64,
    now_ms: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO agent_session_topics(agent, session_id, topic_id, created_at_ts)
         VALUES (?4, ?1, ?2, ?3)
         ON CONFLICT(agent, session_id) DO UPDATE SET topic_id = excluded.topic_id",
        params![session_id, topic_id, now_ms, agent.as_str()],
    )?;
    conn.execute(
        "UPDATE agent_sessions SET topic_id = ?2, rule_id = NULL WHERE agent = ?3 AND session_id = ?1",
        params![session_id, topic_id, agent.as_str()],
    )?;
    Ok(())
}

/// Point every session and manual pick of topic `from` at `to`. Sessions are
/// rebuilt on ingest, but stay stale until then: keep the session update.
pub fn move_topic(conn: &Connection, from: i64, to: i64) -> Result<()> {
    for sql in [
        "UPDATE agent_sessions SET topic_id = ?2 WHERE topic_id = ?1",
        "UPDATE agent_session_topics SET topic_id = ?2 WHERE topic_id = ?1",
    ] {
        conn.execute(sql, params![from, to])?;
    }
    Ok(())
}

/// `(cwd, git_remote, private)` of a session.
pub fn place(
    conn: &Connection,
    agent: Agent,
    session_id: &str,
) -> Result<Option<(String, Option<String>, bool)>> {
    Ok(conn
        .query_row(
            "SELECT COALESCE(cwd, ''), git_remote, redact_rule_id IS NOT NULL FROM agent_sessions
             WHERE agent = ?2 AND session_id = ?1",
            params![session_id, agent.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?)
}

pub fn get_watermark(conn: &Connection, agent: Agent) -> Result<i64> {
    Ok(conn
        .query_row(
            "SELECT last_event_id FROM agent_ingest WHERE agent = ?1",
            [agent.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

pub fn set_watermark(conn: &Connection, agent: Agent, last_id: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO agent_ingest(agent, last_event_id) VALUES (?2, ?1)
         ON CONFLICT(agent) DO UPDATE SET last_event_id = excluded.last_event_id",
        params![last_id, agent.as_str()],
    )?;
    Ok(())
}

/// Sessions whose last event is at or after `since_ms`.
pub fn sessions_ended_since(conn: &Connection, agent: Agent, since_ms: i64) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare("SELECT session_id FROM agent_sessions WHERE agent = ?2 AND ended_at_ts >= ?1")?;
    let ids = stmt
        .query_map(params![since_ms, agent.as_str()], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids)
}

/// Branch stored for a session, kept when git is unavailable at a later ingest.
pub fn stored_branch(conn: &Connection, agent: Agent, session_id: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT branch FROM agent_sessions WHERE agent = ?2 AND session_id = ?1",
            params![session_id, agent.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .flatten())
}

/// The rule that assigned a session's topic at its last rebuild.
pub fn stored_rule(conn: &Connection, agent: Agent, session_id: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT rule_id FROM agent_sessions WHERE agent = ?2 AND session_id = ?1",
            params![session_id, agent.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .flatten())
}

/// Replace one session's row and all of its turns. `branches[i]` is the branch of
/// `turns[i]` (missing entries store NULL).
pub fn replace_session(
    conn: &Connection,
    s: &Session,
    turns: &[Turn],
    branches: &[Option<String>],
) -> Result<()> {
    let agent = s.agent;
    conn.execute(
        "DELETE FROM agent_turns WHERE agent = ?2 AND session_id = ?1",
        params![s.session_id, agent.as_str()],
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO agent_sessions
         (agent, session_id, cwd, branch, started_at_ts, ended_at_ts, active_ms, title,
          git_remote, topic_id, rule_id, redact_rule_id)
         VALUES (?12, ?1, ?2, ?3, ?4, ?5, ?6 * 1000, ?7, ?8, ?9, ?10, ?11)",
        params![
            s.session_id,
            (!s.cwd.is_empty()).then_some(&s.cwd),
            s.branch,
            s.started_at.utc.as_millisecond(),
            s.ended_at.utc.as_millisecond(),
            s.active_seconds,
            s.title,
            s.git_remote,
            s.topic_id,
            s.rule_id,
            s.redact_rule_id,
            s.agent.as_str()
        ],
    )?;
    let mut stmt = conn.prepare(
        "INSERT INTO agent_turns(agent, session_id, start_ts, end_ts, utc_offset, source, branch)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for (i, t) in turns.iter().enumerate() {
        stmt.execute(params![
            agent.as_str(),
            s.session_id,
            t.start.utc.as_millisecond(),
            t.end.utc.as_millisecond(),
            t.start.offset.seconds(),
            t.source.as_str(),
            branches.get(i).cloned().flatten()
        ])?;
    }
    Ok(())
}

/// Turns overlapping `[from, to)`, with their session's title.
pub fn turns_between(
    conn: &Connection,
    agent: Agent,
    from_ms: i64,
    to_ms: i64,
) -> Result<Vec<StoredTurn>> {
    let mut stmt = conn.prepare(
        "SELECT t.session_id, COALESCE(s.cwd, ''), t.branch, s.title, t.start_ts, t.end_ts,
                t.utc_offset, t.source, s.topic_id, s.rule_id, s.redact_rule_id IS NOT NULL,
                s.git_remote
         FROM agent_turns t LEFT JOIN agent_sessions s USING (agent, session_id)
         WHERE t.agent = ?3 AND t.end_ts > ?1 AND t.start_ts < ?2 ORDER BY t.start_ts",
    )?;
    let rows = stmt
        .query_map(params![from_ms, to_ms, agent.as_str()], |r| {
            let off: i32 = r.get(6)?;
            let src: String = r.get(7)?;
            let tags = (
                r.get::<_, Option<i64>>(8)?,
                r.get::<_, Option<i64>>(9)?,
                r.get::<_, Option<bool>>(10)?.unwrap_or(false),
                r.get::<_, Option<String>>(11)?,
            );
            Ok((
                tags,
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                instant(r.get(4)?, off),
                instant(r.get(5)?, off),
                TurnSource::parse(&src),
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(
            |(
                (topic_id, rule_id, private, git_remote),
                session_id,
                cwd,
                branch,
                title,
                start,
                end,
                source,
            )| {
                Some(StoredTurn {
                    agent,
                    session_id,
                    cwd,
                    branch,
                    git_remote,
                    title,
                    topic_id,
                    rule_id,
                    private,
                    turn: Turn {
                        start: start?,
                        end: end?,
                        source,
                    },
                })
            },
        )
        .collect())
}

/// The `Instant` of one event row; `None` when out of range.
#[must_use]
pub fn row_instant(row: &EventRow) -> Option<Instant> {
    instant(row.ts_ms, row.utc_offset)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::db::open_in_memory;

    fn at(ms: i64) -> Instant {
        instant(ms, 0).unwrap()
    }

    /// `agent` is open text in SQL; a second adapter is only a new `Agent` variant.
    #[test]
    fn same_session_id_under_two_agents_stays_two_sessions() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        c.execute(
            "INSERT INTO agent_sessions(agent, session_id, cwd, started_at_ts, ended_at_ts, active_ms, title)
             VALUES ('other', 's', '/other', 0, 1, 0, 'theirs')",
            [],
        )
        .unwrap();
        let s = Session {
            agent: Agent::Claude,
            session_id: "s".to_owned(),
            cwd: "/mine".to_owned(),
            branch: None,
            started_at: at(0),
            ended_at: at(1000),
            active_seconds: 1,
            title: None,
            git_remote: None,
            topic_id: None,
            rule_id: None,
            redact_rule_id: None,
        };
        replace_session(c, &s, &[], &[]).unwrap();
        replace_session(c, &s, &[], &[]).unwrap();
        let n: i64 = c
            .query_row(
                "SELECT count(*) FROM agent_sessions WHERE session_id = 's'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 2);
        assert_eq!(
            place(c, Agent::Claude, "s").unwrap().unwrap().0,
            "/mine".to_owned()
        );
        c.execute(
            "INSERT INTO agent_ingest(agent, last_event_id) VALUES ('other', 50)",
            [],
        )
        .unwrap();
        assert_eq!(get_watermark(c, Agent::Claude).unwrap(), 0);
        set_watermark(c, Agent::Claude, 7).unwrap();
        assert_eq!(get_watermark(c, Agent::Claude).unwrap(), 7);
    }

    /// A hash of a short title can be confirmed by guessing, so redaction rehashes.
    #[test]
    fn rewrite_redacted_rehashes_and_merges_duplicates() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        let put = |data: &str| {
            c.execute(
                "INSERT INTO events(ts, utc_offset, source, kind, data_json, dedup)
                 VALUES (1, 0, 'claude', 'Stop', ?1, ?2)",
                params![data, event_dedup("claude", "Stop", data)],
            )
            .unwrap();
            c.last_insert_rowid()
        };
        let a = put(r#"{"title":"secret a"}"#);
        let b = put(r#"{"title":"secret b"}"#);
        rewrite_redacted(c, a, "{}", 9).unwrap();
        let row: (i64, i64, Option<i64>) = c
            .query_row(
                "SELECT dedup, text_state, redact_rule_id FROM events WHERE id = ?1",
                [a],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, (event_dedup("claude", "Stop", "{}"), 1, Some(9)));
        rewrite_redacted(c, b, "{}", 9).unwrap();
        let n: i64 = c
            .query_row("SELECT count(*) FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "identical once redacted: one row left");
    }
}
