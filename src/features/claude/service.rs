//! Transcript tail reads, git lookups, redaction, ingest after the spool drain, topic
//! assignment and the Today lane.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Command, Stdio};

use rusqlite::Connection;
use serde::Deserialize;
use serde_json::Value;

use super::logic;
use super::model::{HookEvent, HookKind, LaneRow, Rules, SessionFacts, TranscriptTail};
use super::store::{self, EventRow};
use crate::core::ctx::Ctx;
use crate::core::error::Result;
use crate::core::time::{Day, Instant};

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

/// `origin` URL in `cwd`, best effort: `None` on any failure.
#[must_use]
pub fn git_remote(cwd: &str) -> Option<String> {
    if cwd.is_empty() || !Path::new(cwd).is_dir() {
        return None;
    }
    let out = Command::new("git")
        .args(["-C", cwd, "remote", "get-url", "origin"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let r = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !r.is_empty()).then_some(r)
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
    redact_rule: Option<i64>,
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
            redact_rule: s.redact_rule,
        },
    ))
}

/// The redacted `data_json` of one claude event when a redact rule covers it (or it
/// already carries one), else `None`. Used before an event is first stored and by
/// the scrub.
pub fn redact_event(
    data_json: &str,
    rules: &Rules<'_>,
    remote_of: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(data_json) else {
        return None;
    };
    if let Some(id) = map.get("redact_rule").and_then(Value::as_i64) {
        return Some(logic::redact_data(&map, id));
    }
    let cwd = map.get("cwd").and_then(Value::as_str).unwrap_or("");
    let remote = if cwd.is_empty() { None } else { remote_of(cwd) };
    let facts = SessionFacts {
        cwd,
        git_remote: remote.as_deref(),
        title: map.get("title").and_then(Value::as_str),
    };
    (rules.redact)(&facts).map(|id| logic::redact_data(&map, id))
}

/// `remote_of` memoized per `cwd`, so a scan spawns `git` once per directory.
fn cached(remote_of: &dyn Fn(&str) -> Option<String>) -> impl Fn(&str) -> Option<String> + '_ {
    let cache: RefCell<HashMap<String, Option<String>>> = RefCell::new(HashMap::new());
    move |cwd: &str| {
        if let Some(r) = cache.borrow().get(cwd) {
            return r.clone();
        }
        let r = remote_of(cwd);
        cache.borrow_mut().insert(cwd.to_owned(), r.clone());
        r
    }
}

/// [`git_remote`] memoized per `cwd`, for a drain run.
pub fn cached_remote() -> impl Fn(&str) -> Option<String> {
    cached(&git_remote)
}

/// Counts from one ingest. Never carries event content.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct IngestStats {
    pub sessions: usize,
    pub corrupt: usize,
    /// Ids of rules that assigned a topic, one per rebuilt session.
    pub hit_rules: Vec<i64>,
}

/// Lookups of the outside world, injectable for tests.
struct Git<'a> {
    branch_of: &'a dyn Fn(&str) -> Option<String>,
    remote_of: &'a dyn Fn(&str) -> Option<String>,
}

/// Rebuild turns and sessions for every session touched by claude events past the
/// watermark, then advance it. Full per-session rebuilds make this idempotent.
pub fn ingest(
    conn: &mut Connection,
    now: jiff::Timestamp,
    rules: &Rules<'_>,
) -> Result<IngestStats> {
    let branch_of = cached(&git_branch);
    let remote_of = cached(&git_remote);
    let git = Git {
        branch_of: &branch_of,
        remote_of: &remote_of,
    };
    ingest_with(conn, now, rules, &git)
}

fn ingest_with(
    conn: &mut Connection,
    now: jiff::Timestamp,
    rules: &Rules<'_>,
    git: &Git<'_>,
) -> Result<IngestStats> {
    let tx = conn.transaction()?;
    let mark = store::get_watermark(&tx)?;
    let new = store::events_after(&tx, mark)?;
    let mut stats = IngestStats::default();
    let mut touched: BTreeSet<String> = BTreeSet::new();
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
    let recent: BTreeSet<String> = store::sessions_ended_since(&tx, since)?
        .into_iter()
        .filter(|id| !touched.contains(id))
        .collect();
    for id in &touched {
        rebuild(&tx, id, now, rules, git, true, &mut stats)?;
    }
    for id in &recent {
        rebuild(&tx, id, now, rules, git, false, &mut stats)?;
    }
    store::set_watermark(&tx, last)?;
    tx.commit()?;
    Ok(stats)
}

/// Rebuild every session, e.g. after rules changed. Runs in the caller's transaction.
pub fn reassign_all(
    conn: &Connection,
    now: jiff::Timestamp,
    rules: &Rules<'_>,
) -> Result<IngestStats> {
    let branch_of = cached(&git_branch);
    let remote_of = cached(&git_remote);
    let git = Git {
        branch_of: &branch_of,
        remote_of: &remote_of,
    };
    reassign_with(conn, now, rules, &git)
}

fn reassign_with(
    conn: &Connection,
    now: jiff::Timestamp,
    rules: &Rules<'_>,
    git: &Git<'_>,
) -> Result<IngestStats> {
    let mut stats = IngestStats::default();
    for id in store::all_session_ids(conn)? {
        rebuild(conn, &id, now, rules, git, false, &mut stats)?;
    }
    Ok(stats)
}

/// `fresh`: the session has new events, so its branch is read from git again;
/// otherwise the stored branch wins (the repo may have moved on since).
#[allow(clippy::too_many_arguments)]
fn rebuild(
    conn: &Connection,
    id: &str,
    now: jiff::Timestamp,
    rules: &Rules<'_>,
    git: &Git<'_>,
    fresh: bool,
    stats: &mut IngestStats,
) -> Result<()> {
    let rows = store::session_events(conn, id)?;
    let parsed: Vec<(&EventRow, HookEvent)> = rows
        .iter()
        .filter_map(|r| parse(r).map(|(_, e)| (r, e)))
        .collect();
    let events: Vec<HookEvent> = parsed.iter().map(|(_, e)| e.clone()).collect();
    let turns = logic::derive_turns(&events, now);
    let cwd = events
        .iter()
        .rev()
        .find(|e| !e.cwd.is_empty())
        .map(|e| e.cwd.as_str());
    let title = events.iter().rev().find_map(|e| e.title.as_deref());
    let remote = match cwd.and_then(git.remote_of) {
        Some(r) => Some(r),
        None => store::stored_remote(conn, id)?,
    };
    let facts = SessionFacts {
        cwd: cwd.unwrap_or(""),
        git_remote: remote.as_deref(),
        title,
    };
    let redact = events
        .iter()
        .find_map(|e| e.redact_rule)
        .or_else(|| (rules.redact)(&facts));
    let branch = match redact {
        Some(_) => None,
        None if fresh => match cwd.and_then(git.branch_of) {
            Some(b) => Some(b),
            None => store::stored_branch(conn, id)?,
        },
        None => match store::stored_branch(conn, id)? {
            Some(b) => Some(b),
            None => cwd.and_then(git.branch_of),
        },
    };
    let assign = (rules.assign)(&facts);
    let Some(mut s) = logic::summarize_session(id, &events, &turns, branch) else {
        return Ok(());
    };
    let manual = store::manual_topic(conn, id)?;
    if let Some(rule) = redact {
        // Events stored before the session became private lose their text too.
        for (row, e) in &parsed {
            if e.redact_rule.is_none()
                && let Ok(Value::Object(m)) = serde_json::from_str::<Value>(&row.data_json)
            {
                store::rewrite_redacted(conn, row.id, &logic::redact_data(&m, rule))?;
            }
        }
        s.cwd = String::new();
        s.title = None;
        s.git_remote = None;
        s.redact_rule_id = Some(rule);
        s.topic_id = manual;
        if manual.is_none()
            && let Some(t) = (rules.topic_of)(rule)
        {
            s.topic_id = Some(t);
            s.rule_id = Some(rule);
        }
    } else {
        s.git_remote = remote;
        s.redact_rule_id = None;
        s.topic_id = manual;
        if manual.is_none()
            && let Some(a) = assign
        {
            s.topic_id = Some(a.topic_id);
            s.rule_id = Some(a.rule_id);
        }
    }
    // A hit is a rule newly assigning the session, not every rebuild of it.
    if s.rule_id.is_some() && s.rule_id != store::stored_rule(conn, id)? {
        stats.hit_rules.extend(s.rule_id);
    }
    store::replace_session(conn, &s, &turns)?;
    stats.sessions += 1;
    Ok(())
}

/// Redact every stored claude event a rule now makes private (the one permitted
/// mutation of `events`). Runs in the caller's transaction; follow it with
/// [`reassign_all`] so sessions drop their text too. Returns how many sessions were
/// touched.
pub fn scrub(conn: &Connection, rules: &Rules<'_>) -> Result<usize> {
    let remote_of = cached(&git_remote);
    let mut sessions = BTreeSet::new();
    for row in store::unredacted_events(conn)? {
        if let Some(json) = redact_event(&row.data_json, rules, &remote_of) {
            store::rewrite_redacted(conn, row.id, &json)?;
            if let Some((id, _)) = parse(&row) {
                sessions.insert(id);
            }
        }
    }
    Ok(sessions.len())
}

/// Pick a topic for one session by hand. Beats any rule and survives rebuilds.
pub fn assign(conn: &Connection, session_id: &str, topic_id: i64, now_ms: i64) -> Result<()> {
    store::set_manual_topic(conn, session_id, topic_id, now_ms)
}

/// `(cwd, git_remote, private)` of a session, for a repo rule.
pub fn place(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<(String, Option<String>, bool)>> {
    store::place(conn, session_id)
}

/// `(session_id, topic_id, start, end)` of one turn.
pub type TurnSpan = (String, Option<i64>, Instant, Instant);

/// Turns overlapping `[from_ms, to_ms)` for attribution: session id, topic, start,
/// end. No title or cwd leaves this feature.
pub fn turns_for_attribution(conn: &Connection, from_ms: i64, to_ms: i64) -> Result<Vec<TurnSpan>> {
    Ok(store::turns_between(conn, from_ms, to_ms)?
        .into_iter()
        .map(|t| (t.session_id, t.topic_id, t.turn.start, t.turn.end))
        .collect())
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
    let turns = store::turns_between(ctx.db.conn(), start.as_millisecond(), end.as_millisecond())?;
    let mut rows = logic::lane_rows(&turns, start, end);
    for r in &mut rows {
        r.topic = r.topic_id.and_then(topic_name);
    }
    Ok(rows)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::features::claude::model::Assignment;

    const T0: i64 = 1_800_000_000_000;
    const MIN: i64 = 60_000;

    fn db() -> Connection {
        let mut c = Connection::open_in_memory().unwrap();
        crate::core::db::migrate(&mut c, crate::core::db::MIGRATIONS).unwrap();
        c
    }

    fn put(c: &Connection, ts: i64, data: &str) {
        c.execute(
            "INSERT INTO events(ts, utc_offset, source, kind, stream, data_json, dedup) \
             VALUES (?1, 0, 'claude', 'k', \
               CASE WHEN json_valid(?2) THEN json_extract(?2, '$.session_id') END, ?2, \
               (SELECT COALESCE(MAX(id), 0) + 1 FROM events))",
            rusqlite::params![ts, data],
        )
        .unwrap();
    }

    fn rows(c: &Connection) -> Vec<(i64, i64, String)> {
        c.prepare("SELECT start_ts, end_ts, source FROM agent_turns ORDER BY start_ts")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn now() -> jiff::Timestamp {
        jiff::Timestamp::from_millisecond(T0 + 10 * MIN).unwrap()
    }

    fn git(branch: Option<&'static str>) -> Git<'static> {
        if branch.is_some() {
            Git {
                branch_of: &|_| Some("main".to_owned()),
                remote_of: &|_| None,
            }
        } else {
            Git {
                branch_of: &|_| None,
                remote_of: &|_| None,
            }
        }
    }

    /// Topic 1 for `/home/u/code/acme-*`; redact rule 9 (topic 2) for `/home/u/private*`.
    fn rules() -> Rules<'static> {
        Rules {
            redact: Box::new(|f| f.cwd.starts_with("/home/u/private").then_some(9)),
            assign: Box::new(|f| {
                f.cwd
                    .starts_with("/home/u/code/acme-")
                    .then_some(Assignment {
                        topic_id: 1,
                        rule_id: 4,
                    })
            }),
            topic_of: Box::new(|r| (r == 9).then_some(2)),
        }
    }

    type SessionRow = (
        String,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
    );

    fn session(c: &Connection) -> SessionRow {
        c.query_row(
            "SELECT COALESCE(cwd, ''), title, branch, topic_id, rule_id, redact_rule_id FROM agent_sessions",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .unwrap()
    }

    fn topics(c: &Connection) {
        c.execute_batch(
            "INSERT INTO topics(name, created_at_ts) VALUES ('Acme', 0), ('Private', 0)",
        )
        .unwrap();
    }

    #[test]
    fn rule_assigns_topic_and_manual_pick_wins() {
        let mut c = db();
        topics(&c);
        put(
            &c,
            T0,
            r#"{"session_id":"s","cwd":"/home/u/code/acme-api","kind":"SessionStart"}"#,
        );
        let st = ingest_with(&mut c, now(), &rules(), &git(Some("main"))).unwrap();
        assert_eq!(st.hit_rules, [4]);
        let again = ingest_with(&mut c, now(), &rules(), &git(Some("main"))).unwrap();
        assert_eq!(
            again.hit_rules,
            [] as [i64; 0],
            "a rebuild is not a new hit"
        );
        let s = session(&c);
        assert_eq!((s.3, s.4), (Some(1), Some(4)));
        assign(&c, "s", 2, T0).unwrap();
        store::set_watermark(&c, 0).unwrap();
        ingest_with(&mut c, now(), &rules(), &git(None)).unwrap();
        let s = session(&c);
        assert_eq!((s.3, s.4), (Some(2), None), "manual pick beats the rule");
    }

    #[test]
    fn reassign_keeps_the_stored_branch() {
        let mut c = db();
        topics(&c);
        put(
            &c,
            T0,
            r#"{"session_id":"s","cwd":"/home/u/code/acme-api","kind":"SessionStart"}"#,
        );
        ingest_with(&mut c, now(), &rules(), &git(Some("main"))).unwrap();
        let later = Git {
            branch_of: &|_| Some("other".to_owned()),
            remote_of: &|_| None,
        };
        reassign_with(&c, now(), &rules(), &later).unwrap();
        assert_eq!(session(&c).2.as_deref(), Some("main"));
    }

    #[test]
    fn private_session_keeps_no_text() {
        let mut c = db();
        topics(&c);
        put(
            &c,
            T0,
            r#"{"session_id":"s","cwd":"/home/u/private-x","kind":"UserPromptSubmit"}"#,
        );
        put(
            &c,
            T0 + MIN,
            r#"{"session_id":"s","cwd":"/home/u/private-x","kind":"Stop","title":"LTMARKER"}"#,
        );
        ingest_with(&mut c, now(), &rules(), &git(Some("main"))).unwrap();
        assert_eq!(
            session(&c),
            (String::new(), None, None, Some(2), Some(9), Some(9))
        );
        let leaks: i64 = c
            .query_row(
                "SELECT count(*) FROM events WHERE data_json LIKE '%LTMARKER%' OR data_json LIKE '%private-x%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(leaks, 0, "stored events lose their text too");
        let cwd: Option<String> = c
            .query_row("SELECT cwd FROM agent_sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cwd, None);
    }

    #[test]
    fn drain_layer_redacts_by_remote_and_title() {
        let by_remote = Rules {
            redact: Box::new(|f| {
                (f.git_remote == Some("git@x:acme/secret.git") || f.title == Some("LTMARKER"))
                    .then_some(3)
            }),
            ..Rules::none()
        };
        let remote = |cwd: &str| (cwd == "/r").then(|| "git@x:acme/secret.git".to_owned());
        let out = redact_event(
            r#"{"session_id":"s","cwd":"/r","kind":"Stop"}"#,
            &by_remote,
            &remote,
        )
        .unwrap();
        assert!(
            !out.contains("/r") && out.contains(r#""redact_rule":3"#),
            "{out}"
        );
        let out = redact_event(
            r#"{"session_id":"s","cwd":"/o","kind":"Stop","title":"LTMARKER"}"#,
            &by_remote,
            &remote,
        )
        .unwrap();
        assert!(!out.contains("LTMARKER"), "{out}");
        assert!(
            redact_event(
                r#"{"session_id":"s","cwd":"/o","kind":"Stop"}"#,
                &by_remote,
                &remote
            )
            .is_none()
        );
    }

    #[test]
    fn scrub_removes_title_from_the_db_file() {
        let dir = std::env::temp_dir().join(format!("lt-scrub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("lt.db");
        let mut d = crate::core::db::open(&path).unwrap();
        let c = d.conn_mut();
        topics(c);
        let marker = "ZZ-SECRET-TITLE-9f3";
        put(
            c,
            T0,
            r#"{"session_id":"s","cwd":"/home/u/private-x","kind":"UserPromptSubmit"}"#,
        );
        put(
            c,
            T0 + MIN,
            &format!(
                r#"{{"session_id":"s","cwd":"/home/u/private-x","kind":"Stop","title":"{marker}"}}"#
            ),
        );
        // Two events identical once redacted collide on the dedup index.
        put(
            c,
            T0 + MIN,
            r#"{"session_id":"s","cwd":"/home/u/private-x","kind":"Stop","title":"other"}"#,
        );
        put(
            c,
            T0,
            r#"{"session_id":"o","cwd":"/w","kind":"Stop","title":"keep"}"#,
        );
        ingest_with(c, now(), &Rules::none(), &git(None)).unwrap();
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        let tx = c.transaction().unwrap();
        assert_eq!(scrub(&tx, &rules()).unwrap(), 1);
        assert_eq!(scrub(&tx, &rules()).unwrap(), 0, "idempotent");
        reassign_all(&tx, now(), &rules()).unwrap();
        tx.commit().unwrap();
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        let titles: Vec<Option<String>> = c
            .prepare("SELECT title FROM agent_sessions ORDER BY session_id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(titles, [Some("keep".to_owned()), None]);
        drop(d);
        for f in ["lt.db", "lt.db-wal"] {
            let bytes = std::fs::read(dir.join(f)).unwrap_or_default();
            let found = bytes.windows(marker.len()).any(|w| w == marker.as_bytes());
            assert!(!found, "{f} still holds the title");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ingest_is_idempotent_and_updates_partial_sessions() {
        let mut c = db();
        put(
            &c,
            T0,
            r#"{"session_id":"s","cwd":"/w","kind":"UserPromptSubmit"}"#,
        );
        ingest_with(&mut c, now(), &Rules::none(), &git(Some("main"))).unwrap();
        assert_eq!(rows(&c), []);
        put(
            &c,
            T0 + MIN,
            r#"{"session_id":"s","cwd":"/w","kind":"Stop","turn_ms":30000,"turn_ts":1800000059000,"title":"t"}"#,
        );
        put(&c, T0 + MIN + 1, "not json");
        let st = ingest_with(&mut c, now(), &Rules::none(), &git(Some("main"))).unwrap();
        assert_eq!((st.sessions, st.corrupt), (1, 1));
        let want = vec![(T0 + 29_000, T0 + 59_000, "transcript".to_owned())];
        assert_eq!(rows(&c), want);
        // Watermark advanced; a rerun and a forced full rebuild give the same rows.
        assert_eq!(store::get_watermark(&c).unwrap(), 3);
        ingest_with(&mut c, now(), &Rules::none(), &git(None)).unwrap();
        assert_eq!(rows(&c), want);
        store::set_watermark(&c, 0).unwrap();
        ingest_with(&mut c, now(), &Rules::none(), &git(None)).unwrap();
        assert_eq!(rows(&c), want);
        let (branch, title, active): (Option<String>, Option<String>, i64) = c
            .query_row(
                "SELECT branch, title, active_ms FROM agent_sessions",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(branch.as_deref(), Some("main"), "kept when git fails");
        assert_eq!(title.as_deref(), Some("t"));
        assert_eq!(active, 30_000);
    }
}
