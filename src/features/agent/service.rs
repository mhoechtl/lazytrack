//! Agent use cases shared by every adapter: manual topic picks, attribution input and
//! the Today lane.

use rusqlite::Connection;

use super::logic;
use super::model::{Agent, LaneRow};
use super::store;
use crate::core::ctx::Ctx;
use crate::core::error::Result;
use crate::core::time::{Cutoff, Day, Instant, day_span_any_offset, row_day};

/// Pick a topic for one session by hand. Beats any rule and survives rebuilds.
pub fn assign(
    conn: &Connection,
    agent: Agent,
    session_id: &str,
    topic_id: i64,
    now_ms: i64,
) -> Result<()> {
    store::set_manual_topic(conn, agent, session_id, topic_id, now_ms)
}

/// Topic merge: point every session and manual pick of `from` at `to`.
pub fn move_topic(conn: &Connection, from: i64, to: i64) -> Result<()> {
    store::move_topic(conn, from, to)
}

/// `(cwd, git_remote, private)` of a session, for a repo rule.
pub fn place(
    conn: &Connection,
    agent: Agent,
    session_id: &str,
) -> Result<Option<(String, Option<String>, bool)>> {
    store::place(conn, agent, session_id)
}

/// `(agent, session_id, topic_id, start, end)` of one turn.
pub type TurnSpan = (Agent, String, Option<i64>, Instant, Instant);

/// Turns overlapping `[from_ms, to_ms)` for attribution: session id, topic, start,
/// end. No title or cwd leaves this feature.
pub fn turns_for_attribution(conn: &Connection, from_ms: i64, to_ms: i64) -> Result<Vec<TurnSpan>> {
    let mut out = Vec::new();
    for &agent in Agent::ALL {
        out.extend(
            store::turns_between(conn, agent, from_ms, to_ms)?
                .into_iter()
                .map(|t| (t.agent, t.session_id, t.topic_id, t.turn.start, t.turn.end)),
        );
    }
    out.sort_by_key(|t| t.3.utc);
    Ok(out)
}

/// `(start, topic_id, rule_id, branch)` of one turn worked on a branch.
pub type TurnBranch = (Instant, Option<i64>, Option<i64>, String);

/// Turns overlapping `[from_ms, to_ms)` that recorded a branch, with their session's
/// topic and placing rule, for branch notes. Private sessions store no branch, so they
/// never appear.
pub fn turn_branches(conn: &Connection, from_ms: i64, to_ms: i64) -> Result<Vec<TurnBranch>> {
    let mut out = Vec::new();
    for &agent in Agent::ALL {
        out.extend(
            store::turns_between(conn, agent, from_ms, to_ms)?
                .into_iter()
                .filter(|t| !t.private)
                .filter_map(|t| Some((t.turn.start, t.topic_id, t.rule_id, t.branch?))),
        );
    }
    out.sort_by_key(|t| t.0.utc);
    Ok(out)
}

/// Lane rows for `day`, using the day cutoff and the current offset.
pub fn day(
    ctx: &Ctx,
    day: Day,
    topic_name: &dyn Fn(i64) -> Option<String>,
) -> Result<Vec<LaneRow>> {
    let offset = ctx.clock.now().offset;
    let start = offset.to_timestamp(day.0.to_datetime(ctx.config.day_cutoff.0))?;
    let end = offset.to_timestamp(
        day.0
            .tomorrow()
            .map_err(crate::core::error::Error::Time)?
            .to_datetime(ctx.config.day_cutoff.0),
    )?;
    let mut turns = Vec::new();
    for &agent in Agent::ALL {
        turns.extend(store::turns_between(
            ctx.db.conn(),
            agent,
            start.as_millisecond(),
            end.as_millisecond(),
        )?);
    }
    let mut rows = logic::lane_rows(&turns, start, end);
    for r in &mut rows {
        r.topic = r.topic_id.and_then(topic_name);
    }
    Ok(rows)
}

/// Expire agent raw text of `day` (rows by their own offset): every turn starting on it
/// loses its branch, and a session it touched loses title, cwd, branch and remote once
/// `expired` holds for every tracking day one of its turns started or one of its
/// events fell on (the caller counts `day` as expired), so a turnless session expires too. Topic, rule and timing stay, so reports do not change.
/// Returns `(sessions, turns)` changed; a second run returns `(0, 0)`.
pub fn expire_text(
    conn: &Connection,
    day: Day,
    cutoff: Cutoff,
    expired: &dyn Fn(Day) -> Result<bool>,
) -> Result<(usize, usize)> {
    let (from, to) = day_span_any_offset(day, cutoff)?;
    let (mut sessions, mut turns) = (0, 0);
    for &agent in Agent::ALL {
        let mut touched = std::collections::BTreeSet::new();
        for (id, session, start, off, has_branch) in
            store::turns_starting_between(conn, agent, from, to)?
        {
            if row_day(start, off, cutoff) != Some(day) {
                continue;
            }
            if has_branch {
                store::clear_turn_branch(conn, id)?;
                turns += 1;
            }
            touched.insert(session);
        }
        // A session with no turn on the day (none at all) is still dated by its events.
        for (session, ts, off) in store::event_stamps_between(conn, agent, from, to)? {
            if row_day(ts, off, cutoff) == Some(day) {
                touched.insert(session);
            }
        }
        for session in touched {
            let mut starts = store::session_turn_starts(conn, agent, &session)?;
            starts.extend(store::session_event_stamps(conn, agent, &session)?);
            if logic::all_days_expired(&starts, cutoff, expired)?
                && store::clear_session_text(conn, agent, &session)?
            {
                sessions += 1;
            }
        }
    }
    Ok((sessions, turns))
}
