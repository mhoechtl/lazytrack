//! Transcript tail reads, git branch lookup, ingest after the spool drain, and the Today lane.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Command, Stdio};

use rusqlite::Connection;
use serde::Deserialize;

use super::logic;
use super::model::{HookEvent, HookKind, LaneRow, TranscriptTail};
use super::store::{self, EventRow};
use crate::core::ctx::Ctx;
use crate::core::error::Result;
use crate::core::time::Day;

/// Bytes read from the end of a transcript at `Stop`. A turn's `turn_duration` line is
/// near the end; large tool outputs between it and the title lines fit well within this.
pub const TAIL_BYTES: u64 = 256 * 1024;

/// Read the transcript tail. Any IO error yields an empty tail.
#[must_use]
pub fn read_tail(path: &Path) -> TranscriptTail {
    let read = || -> std::io::Result<TranscriptTail> {
        let mut f = File::open(path)?;
        let len = f.metadata()?.len();
        let from = len.saturating_sub(TAIL_BYTES);
        f.seek(SeekFrom::Start(from))?;
        let mut buf = Vec::new();
        f.take(TAIL_BYTES).read_to_end(&mut buf)?;
        Ok(logic::parse_transcript_tail(&buf, from == 0))
    };
    read().unwrap_or_default()
}

/// Current branch in `cwd`, best effort: `None` on any failure.
#[must_use]
pub fn git_branch(cwd: &str) -> Option<String> {
    if cwd.is_empty() || !Path::new(cwd).is_dir() {
        return None;
    }
    let out = Command::new("git")
        .args(["-C", cwd, "rev-parse", "--abbrev-ref", "HEAD"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let b = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !b.is_empty()).then_some(b)
}

/// Spool `data` of a claude event as written by `cmd::event`.
#[derive(Deserialize)]
struct Stored {
    session_id: String,
    #[serde(default)]
    cwd: String,
    kind: String,
    turn_ms: Option<i64>,
    turn_ts: Option<i64>,
    title: Option<String>,
}

fn parse(row: &EventRow) -> Option<(String, HookEvent)> {
    let s: Stored = serde_json::from_str(&row.data_json).ok()?;
    Some((
        s.session_id,
        HookEvent {
            ts: store::row_instant(row)?,
            kind: HookKind::from_name(&s.kind),
            cwd: s.cwd,
            turn: s.turn_ts.zip(s.turn_ms),
            title: s.title,
        },
    ))
}

/// Counts from one ingest. Never carries event content.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct IngestStats {
    pub sessions: usize,
    pub corrupt: usize,
}

/// Rebuild turns and sessions for every session touched by claude events past the
/// watermark, then advance it. Full per-session rebuilds make this idempotent.
pub fn ingest(conn: &mut Connection, now: jiff::Timestamp) -> Result<IngestStats> {
    ingest_with(conn, now, git_branch)
}

fn ingest_with(
    conn: &mut Connection,
    now: jiff::Timestamp,
    branch_of: impl Fn(&str) -> Option<String>,
) -> Result<IngestStats> {
    let tx = conn.transaction()?;
    let mark = store::get_watermark(&tx)?;
    let new = store::events_after(&tx, mark)?;
    let mut stats = IngestStats::default();
    let mut touched = BTreeSet::new();
    let mut last = mark;
    for row in &new {
        last = last.max(row.id);
        match parse(row) {
            Some((id, _)) => {
                touched.insert(id);
            }
            None => stats.corrupt += 1,
        }
    }
    // A turn left open (no `Stop`) is emitted only once its cap passes, with no new
    // event to trigger it, so recent sessions are rebuilt too.
    let since = now.as_millisecond() - 2 * logic::TURN_CAP_MS;
    touched.extend(store::sessions_ended_since(&tx, since)?);
    for id in touched {
        let events: Vec<HookEvent> = store::session_events(&tx, &id)?
            .iter()
            .filter_map(parse)
            .map(|(_, e)| e)
            .collect();
        let turns = logic::derive_turns(&events, now);
        let cwd = events.iter().rev().find(|e| !e.cwd.is_empty());
        let branch = cwd
            .and_then(|e| branch_of(&e.cwd))
            .or(store::stored_branch(&tx, &id)?);
        if let Some(s) = logic::summarize_session(&id, &events, &turns, branch) {
            store::replace_session(&tx, &s, &turns)?;
            stats.sessions += 1;
        }
    }
    store::set_watermark(&tx, last)?;
    tx.commit()?;
    Ok(stats)
}

/// Lane rows for `day`, using the day cutoff and the current offset.
pub fn day(ctx: &Ctx, day: Day) -> Result<Vec<LaneRow>> {
    let offset = ctx.clock.now().offset;
    let start = offset.to_timestamp(day.0.to_datetime(ctx.config.day_cutoff.0))?;
    let end = offset.to_timestamp(
        day.0
            .tomorrow()
            .map_err(crate::core::error::Error::Time)?
            .to_datetime(ctx.config.day_cutoff.0),
    )?;
    let turns = store::turns_between(ctx.db.conn(), start.as_millisecond(), end.as_millisecond())?;
    Ok(logic::lane_rows(&turns, start, end))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const T0: i64 = 1_800_000_000_000;
    const MIN: i64 = 60_000;

    fn db() -> Connection {
        let mut c = Connection::open_in_memory().unwrap();
        crate::core::db::migrate(&mut c, crate::core::db::MIGRATIONS).unwrap();
        c
    }

    fn put(c: &Connection, ts: i64, data: &str) {
        c.execute(
            "INSERT INTO events(ts, utc_offset, source, kind, data_json) VALUES (?1, 0, 'claude', 'k', ?2)",
            rusqlite::params![ts, data],
        )
        .unwrap();
    }

    fn rows(c: &Connection) -> Vec<(i64, i64, String)> {
        c.prepare("SELECT start, end, source FROM claude_turns ORDER BY start")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn now() -> jiff::Timestamp {
        jiff::Timestamp::from_millisecond(T0 + 10 * MIN).unwrap()
    }

    #[test]
    fn ingest_is_idempotent_and_updates_partial_sessions() {
        let mut c = db();
        put(
            &c,
            T0,
            r#"{"session_id":"s","cwd":"/w","kind":"UserPromptSubmit"}"#,
        );
        ingest_with(&mut c, now(), |_| Some("main".to_owned())).unwrap();
        assert_eq!(rows(&c), []);
        put(
            &c,
            T0 + MIN,
            r#"{"session_id":"s","cwd":"/w","kind":"Stop","turn_ms":30000,"turn_ts":1800000059000,"title":"t"}"#,
        );
        put(&c, T0 + MIN + 1, "not json");
        let st = ingest_with(&mut c, now(), |_| Some("main".to_owned())).unwrap();
        assert_eq!(
            st,
            IngestStats {
                sessions: 1,
                corrupt: 1
            }
        );
        let want = vec![(T0 + 29_000, T0 + 59_000, "transcript".to_owned())];
        assert_eq!(rows(&c), want);
        // Watermark advanced; a rerun and a forced full rebuild give the same rows.
        assert_eq!(store::get_watermark(&c).unwrap(), 3);
        ingest_with(&mut c, now(), |_| None).unwrap();
        assert_eq!(rows(&c), want);
        store::set_watermark(&c, 0).unwrap();
        ingest_with(&mut c, now(), |_| None).unwrap();
        assert_eq!(rows(&c), want);
        let (branch, title, active): (Option<String>, Option<String>, i64) = c
            .query_row(
                "SELECT branch, title, active_seconds FROM claude_sessions",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(branch.as_deref(), Some("main"), "kept when git fails");
        assert_eq!(title.as_deref(), Some("t"));
        assert_eq!(active, 30);
    }
}
