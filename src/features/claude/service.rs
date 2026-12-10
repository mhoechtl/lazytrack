//! Transcript tail reads, git lookups, redaction, and ingest of claude events into agent
//! sessions after the spool drain.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Command, Stdio};

use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::Value;

use super::logic;
use super::model::{HookEvent, HookKind, TranscriptTail};
use crate::core::error::Result;
use crate::core::time::{Cutoff, Day, day_span_any_offset, row_day};
use crate::features::agent::store::{self, EventRow};
use crate::features::agent::{Agent, Rules, SessionFacts};

/// This adapter's agent.
const AGENT: Agent = Agent::Claude;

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

/// Branch checked out in `cwd`, read from `HEAD` on disk without spawning `git`, so the
/// hook stays fast. Walks up to the nearest `.git`; a `.git` file (worktree, submodule)
/// points at the real git dir with `gitdir:`. Best effort: `None` on any failure or a
/// detached HEAD.
#[must_use]
pub fn read_branch(cwd: &str) -> Option<String> {
    if cwd.is_empty() {
        return None;
    }
    let dot = Path::new(cwd)
        .ancestors()
        .map(|d| d.join(".git"))
        .find(|p| p.exists())?;
    let git_dir = if dot.is_dir() {
        dot
    } else {
        let text = std::fs::read_to_string(&dot).ok()?;
        let target = Path::new(logic::parse_gitdir(&text)?);
        match dot.parent() {
            Some(parent) if target.is_relative() => parent.join(target),
            _ => target.to_path_buf(),
        }
    };
    logic::parse_head(&std::fs::read_to_string(git_dir.join("HEAD")).ok()?)
}

/// `origin` URL in `cwd` without userinfo, best effort: `None` on any failure.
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
    (out.status.success() && !r.is_empty()).then(|| logic::strip_userinfo(&r))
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
    branch: Option<String>,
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
            redact_rule: row.redact_rule_id,
            branch: s.branch.filter(|b| !b.is_empty()),
        },
    ))
}

/// The redacted `data_json` of one claude event and the rule id when a redact rule
/// covers it (or the hook already set `redact_rule` on the spool line), else `None`.
/// Used before an event is first stored and by the scrub.
pub fn redact_event(
    data_json: &str,
    rules: &Rules<'_>,
    remote_of: &dyn Fn(&str) -> Option<String>,
) -> Option<(String, i64)> {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(data_json) else {
        return None;
    };
    if let Some(id) = map.get("redact_rule").and_then(Value::as_i64) {
        return Some((logic::redact_data(&map), id));
    }
    let cwd = map.get("cwd").and_then(Value::as_str).unwrap_or("");
    let remote = if cwd.is_empty() { None } else { remote_of(cwd) };
    let facts = SessionFacts {
        cwd,
        git_remote: remote.as_deref(),
        title: map.get("title").and_then(Value::as_str),
    };
    (rules.redact)(&facts).map(|id| (logic::redact_data(&map), id))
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
    let mark = store::get_watermark(&tx, AGENT)?;
    let new = store::events_after(&tx, AGENT, mark)?;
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
    let recent: BTreeSet<String> = store::sessions_ended_since(&tx, AGENT, since)?
        .into_iter()
        .filter(|id| !touched.contains(id))
        .collect();
    for id in &touched {
        rebuild(&tx, id, now, rules, git, true, &mut stats)?;
    }
    for id in &recent {
        rebuild(&tx, id, now, rules, git, false, &mut stats)?;
    }
    store::set_watermark(&tx, AGENT, last)?;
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
    for id in store::all_session_ids(conn, AGENT)? {
        rebuild(conn, &id, now, rules, git, false, &mut stats)?;
    }
    Ok(stats)
}

/// A turn of an expired day never gets a branch back from a later day's events: a turn
/// with an expired event in its span keeps none.
fn drop_expired_branches(
    parsed: &[(&EventRow, HookEvent)],
    turns: &[crate::features::agent::Turn],
    branches: &mut [Option<String>],
) {
    let expired_at: Vec<i64> = parsed
        .iter()
        .filter(|(r, _)| r.expired)
        .map(|(r, _)| r.ts_ms)
        .collect();
    for (b, t) in branches.iter_mut().zip(turns) {
        let start = t.start.utc.as_millisecond();
        let end = t.end.utc.as_millisecond() + logic::MATCH_SLACK_MS;
        if expired_at.iter().any(|&ts| ts >= start && ts <= end) {
            *b = None;
        }
    }
}

/// The session's branch is the newest one its events recorded (read by the hook at
/// event time). Events from older builds carry none; then `fresh` (the session has new
/// events) reads it from git again, otherwise the stored branch wins (the repo may have
/// moved on since). A private session keeps no branch, on the session or its turns.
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
    let rows = store::session_events(conn, AGENT, id)?;
    let parsed: Vec<(&EventRow, HookEvent)> = rows
        .iter()
        .filter_map(|r| parse(r).map(|(_, e)| (r, e)))
        .collect();
    let events: Vec<HookEvent> = parsed.iter().map(|(_, e)| e.clone()).collect();
    let turns = logic::derive_turns(&events, now);
    // Every event expired: no text facts are left, so rules cannot re-run; the topic
    // and rule of the last rebuild stay.
    let all_expired = !parsed.is_empty() && parsed.iter().all(|(r, _)| r.expired);
    let cwd = events
        .iter()
        .rev()
        .find(|e| !e.cwd.is_empty())
        .map(|e| e.cwd.as_str());
    let title = events.iter().rev().find_map(|e| e.title.as_deref());
    let remote = match cwd.and_then(git.remote_of) {
        Some(r) => Some(r),
        None => store::stored_remote(conn, AGENT, id)?,
    };
    let facts = SessionFacts {
        cwd: cwd.unwrap_or(""),
        git_remote: remote.as_deref(),
        title,
    };
    let redact = events
        .iter()
        .find_map(|e| e.redact_rule)
        .or_else(|| (!all_expired).then(|| (rules.redact)(&facts)).flatten());
    let event_branch = events.iter().rev().find_map(|e| e.branch.clone());
    let branch = match redact {
        Some(_) => None,
        None if event_branch.is_some() => event_branch,
        None if fresh => match cwd.and_then(git.branch_of) {
            Some(b) => Some(b),
            None => store::stored_branch(conn, AGENT, id)?,
        },
        None => match store::stored_branch(conn, AGENT, id)? {
            Some(b) => Some(b),
            None => cwd.and_then(git.branch_of),
        },
    };
    let assign = (rules.assign)(&facts);
    let mut turn_branches = match redact {
        Some(_) => vec![None; turns.len()],
        None => logic::turn_branches(&events, &turns, branch.as_deref()),
    };
    drop_expired_branches(&parsed, &turns, &mut turn_branches);
    let Some(mut s) = logic::summarize_session(id, &events, &turns, branch) else {
        return Ok(());
    };
    let manual = store::manual_topic(conn, AGENT, id)?;
    if let Some(rule) = redact {
        // Events stored before the session became private lose their text too.
        for (row, e) in &parsed {
            if e.redact_rule.is_none()
                && !row.expired
                && let Ok(Value::Object(m)) = serde_json::from_str::<Value>(&row.data_json)
            {
                store::rewrite_redacted(conn, row.id, &logic::redact_data(&m), rule)?;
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
    } else if all_expired {
        let (topic, rule) = store::stored_topic(conn, AGENT, id)?.unwrap_or((None, None));
        s.git_remote = remote;
        s.redact_rule_id = None;
        s.topic_id = manual.or(topic);
        s.rule_id = if manual.is_some() { None } else { rule };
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
    if s.rule_id.is_some() && s.rule_id != store::stored_rule(conn, AGENT, id)? {
        stats.hit_rules.extend(s.rule_id);
    }
    store::replace_session(conn, &s, &turns, &turn_branches)?;
    stats.sessions += 1;
    Ok(())
}

/// Expire the raw text of every claude event of `day` (by its own offset): `data_json`
/// keeps only the redaction whitelist, the same keys ingest and [`reassign_all`] read, so
/// a rebuild yields identical turns. Returns how many rows changed; a second run, 0.
pub fn expire_events(conn: &Connection, day: Day, cutoff: Cutoff) -> Result<usize> {
    let (from, to) = day_span_any_offset(day, cutoff)?;
    let mut n = 0;
    for row in store::unexpired_events_between(conn, AGENT, from, to)? {
        if row_day(row.ts_ms, row.utc_offset, cutoff) != Some(day) {
            continue;
        }
        let data = match serde_json::from_str::<Value>(&row.data_json) {
            Ok(Value::Object(m)) => logic::redact_data(&m),
            _ => "{}".to_owned(),
        };
        store::rewrite_expired(conn, row.id, &data)?;
        n += 1;
    }
    Ok(n)
}

/// Redact every stored claude event a rule now makes private (the one permitted
/// mutation of `events` besides expiry). Runs in the caller's transaction; follow it with
/// [`reassign_all`] so sessions drop their text too. Returns how many sessions were
/// touched.
pub fn scrub(conn: &Connection, rules: &Rules<'_>) -> Result<usize> {
    let remote_of = cached(&git_remote);
    let mut sessions = BTreeSet::new();
    for row in store::unredacted_events(conn, AGENT)? {
        if let Some((json, rule)) = redact_event(&row.data_json, rules, &remote_of) {
            store::rewrite_redacted(conn, row.id, &json, rule)?;
            if let Some((id, _)) = parse(&row) {
                sessions.insert(id);
            }
        }
    }
    Ok(sessions.len())
}

/// Where the plugin's hook wrapper leaves its markers (`claude-plugin/bin/lazytrack-hook`).
pub fn hook_state_dir() -> Result<std::path::PathBuf> {
    crate::core::state_dir()
}

/// Marker names written by the hook wrapper.
pub const MISSING_MARKER: &str = "hook-missing";
pub const FAILED_MARKER: &str = "hook-failed";
/// Written by `lazytrack event claude`: the path and version of the binary the hook ran.
pub const BINARY_MARKER: &str = "hook-binary";

/// The running binary as `(path, version)`.
#[must_use]
pub fn this_binary() -> (String, String) {
    let path = std::env::current_exe().map_or_else(|_| "?".into(), |p| p.display().to_string());
    (path, env!("CARGO_PKG_VERSION").to_string())
}

/// Records this binary in [`BINARY_MARKER`] when it differs from what is there, so
/// a hook event costs one small read. Best effort, silent.
pub fn record_hook_binary(state_dir: &Path) {
    let (path, version) = this_binary();
    let content = format!("{path}\n{version}\n");
    let file = state_dir.join(BINARY_MARKER);
    if std::fs::read_to_string(&file).is_ok_and(|c| c == content) {
        return;
    }
    let tmp = state_dir.join(format!("{BINARY_MARKER}.{}", std::process::id()));
    let _ = std::fs::create_dir_all(state_dir);
    if std::fs::write(&tmp, content).is_ok() && std::fs::rename(&tmp, &file).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// The `(path, version)` the hook last ran, if recorded.
#[must_use]
pub fn hook_binary(state_dir: &Path) -> Option<(String, String)> {
    let s = std::fs::read_to_string(state_dir.join(BINARY_MARKER)).ok()?;
    let mut lines = s.lines();
    Some((lines.next()?.to_string(), lines.next()?.to_string()))
}

/// Epoch seconds in a marker's content, in ms. Unreadable or garbled: `None`.
fn marker_ms(path: &Path) -> Option<i64> {
    let s = std::fs::read_to_string(path).ok()?;
    s.trim().parse::<i64>().ok()?.checked_mul(1000)
}

fn mtime_ms(path: &Path) -> Option<i64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    let d = t.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(d.as_millis()).ok()
}

/// The newest claude event and the hook markers in `state_dir`.
pub fn hook_facts(conn: &Connection, state_dir: &Path) -> Result<logic::HookFacts> {
    let last_event = conn
        .query_row(
            "SELECT ts, json_extract(data_json, '$.hook_version') FROM events \
             WHERE source = ?1 ORDER BY ts DESC LIMIT 1",
            [super::SOURCE],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?)),
        )
        .optional()?
        .map(|(t, v)| (t, v.and_then(|v| u32::try_from(v).ok())));
    let missing_path = state_dir.join(MISSING_MARKER);
    let missing = marker_ms(&missing_path)
        .map(|first| (first, mtime_ms(&missing_path).unwrap_or(first).max(first)));
    let failed = marker_ms(&state_dir.join(FAILED_MARKER));
    Ok(logic::HookFacts {
        last_event,
        missing,
        failed,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::features::agent::Assignment;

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
        crate::features::agent::service::assign(&c, AGENT, "s", 2, T0).unwrap();
        store::set_watermark(&c, AGENT, 0).unwrap();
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
        let (out, rule) = redact_event(
            r#"{"session_id":"s","cwd":"/r","kind":"Stop"}"#,
            &by_remote,
            &remote,
        )
        .unwrap();
        assert!(!out.contains("/r") && rule == 3, "{out}");
        let (out, _) = redact_event(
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
    fn read_branch_follows_worktree_gitdir_files() {
        let dir = std::env::temp_dir().join(format!("lt-head-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let main = dir.join("repo");
        let wt_git = main.join(".git/worktrees/w");
        std::fs::create_dir_all(&wt_git).unwrap();
        std::fs::create_dir_all(main.join("src/deep")).unwrap();
        std::fs::write(main.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(wt_git.join("HEAD"), "ref: refs/heads/ABC-7-fix\n").unwrap();
        let wt = dir.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: ../repo/.git/worktrees/w\n").unwrap();
        let s = |p: &Path| p.to_str().unwrap().to_owned();
        assert_eq!(
            read_branch(&s(&main.join("src/deep"))).as_deref(),
            Some("main")
        );
        assert_eq!(read_branch(&s(&wt)).as_deref(), Some("ABC-7-fix"));
        std::fs::write(main.join(".git/HEAD"), "0123abcd\n").unwrap();
        assert_eq!(read_branch(&s(&main)), None, "detached");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn turn_branches_stored(c: &Connection) -> Vec<Option<String>> {
        c.prepare("SELECT branch FROM agent_turns ORDER BY start_ts")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn event_branches_reach_turns_and_private_keeps_none() {
        let mut c = db();
        topics(&c);
        let ev = |kind: &str, b: &str, cwd: &str| {
            format!(r#"{{"session_id":"s","cwd":"{cwd}","kind":"{kind}","branch":"{b}"}}"#)
        };
        let w = "/home/u/code/acme-api";
        put(&c, T0, &ev("UserPromptSubmit", "ABC-1-a", w));
        put(&c, T0 + MIN, &ev("Stop", "ABC-1-a", w));
        put(&c, T0 + 2 * MIN, &ev("UserPromptSubmit", "ABC-2-b", w));
        put(&c, T0 + 3 * MIN, &ev("Stop", "ABC-2-b", w));
        ingest_with(&mut c, now(), &rules(), &git(Some("main"))).unwrap();
        assert_eq!(
            turn_branches_stored(&c),
            [Some("ABC-1-a".to_owned()), Some("ABC-2-b".to_owned())]
        );
        assert_eq!(session(&c).2.as_deref(), Some("ABC-2-b"), "event beats git");

        let mut c = db();
        topics(&c);
        let p = "/home/u/private-x";
        put(&c, T0, &ev("UserPromptSubmit", "LTBRANCH", p));
        put(&c, T0 + MIN, &ev("Stop", "LTBRANCH", p));
        ingest_with(&mut c, now(), &rules(), &git(Some("main"))).unwrap();
        assert_eq!(turn_branches_stored(&c), [None]);
        let leaks: i64 = c
            .query_row(
                "SELECT (SELECT count(*) FROM events WHERE data_json LIKE '%LTBRANCH%') \
                 + (SELECT count(*) FROM agent_sessions WHERE branch IS NOT NULL)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(leaks, 0, "a private session keeps no branch");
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
        assert_eq!(store::get_watermark(&c, AGENT).unwrap(), 3);
        ingest_with(&mut c, now(), &Rules::none(), &git(None)).unwrap();
        assert_eq!(rows(&c), want);
        store::set_watermark(&c, AGENT, 0).unwrap();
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

    fn t0_day() -> Day {
        crate::core::time::day_of(
            store::row_instant(&EventRow {
                id: 0,
                ts_ms: T0,
                utc_offset: 0,
                data_json: String::new(),
                redact_rule_id: None,
                expired: false,
            })
            .unwrap(),
            crate::core::time::DEFAULT_DAY_CUTOFF,
        )
    }

    #[test]
    fn claude_expire_uses_redacted_keep() {
        let c = db();
        put(
            &c,
            T0,
            r#"{"session_id":"s","kind":"Stop","turn_ts":1,"turn_ms":2,"hook_version":1,"cwd":"/secret","prompt":"secret","transcript_path":"/secret.jsonl","title":"secret"}"#,
        );
        let cutoff = crate::core::time::DEFAULT_DAY_CUTOFF;
        assert_eq!(expire_events(&c, t0_day(), cutoff).unwrap(), 1);
        let (data, state): (String, i64) = c
            .query_row("SELECT data_json, text_state FROM events", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        let Value::Object(m) = serde_json::from_str::<Value>(&data).unwrap() else {
            panic!("object");
        };
        let mut keys: Vec<&str> = m.keys().map(String::as_str).collect();
        keys.sort_unstable();
        let mut want = logic::REDACTED_KEEP.to_vec();
        want.sort_unstable();
        assert_eq!(keys, want);
        assert_eq!(state, 2);
        assert_eq!(
            expire_events(&c, t0_day(), cutoff).unwrap(),
            0,
            "second run"
        );
    }

    type TurnSnap = Vec<(i64, i64, String, Option<String>)>;
    type SessionSnap = (Option<i64>, Option<i64>, i64, i64, i64);

    fn snapshot(c: &Connection) -> (TurnSnap, SessionSnap) {
        let turns = c
            .prepare("SELECT start_ts, end_ts, source, branch FROM agent_turns ORDER BY start_ts")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let s = c
            .query_row(
                "SELECT topic_id, rule_id, started_at_ts, ended_at_ts, active_ms FROM agent_sessions",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        (turns, s)
    }

    /// Review blocker 4: a rebuild after expiry brings back no text and the same turns.
    #[test]
    fn rebuild_after_expiry_yields_identical_turns() {
        let mut c = db();
        topics(&c);
        put(
            &c,
            T0,
            r#"{"session_id":"s","cwd":"/home/u/code/acme-x","kind":"UserPromptSubmit","branch":"feat/secret"}"#,
        );
        put(
            &c,
            T0 + MIN,
            r#"{"session_id":"s","cwd":"/home/u/code/acme-x","kind":"Stop","turn_ms":30000,"turn_ts":1800000059000,"title":"secret","branch":"feat/secret"}"#,
        );
        ingest_with(&mut c, now(), &rules(), &git(Some("main"))).unwrap();
        assert_eq!(session(&c).3, Some(1), "rule assigned the topic");
        let cutoff = crate::core::time::DEFAULT_DAY_CUTOFF;
        let day = t0_day();
        assert_eq!(expire_events(&c, day, cutoff).unwrap(), 2);
        let (sessions, turns) =
            crate::features::agent::service::expire_text(&c, day, cutoff, &|_| Ok(true)).unwrap();
        assert_eq!((sessions, turns), (1, 1));
        let before = snapshot(&c);
        assert_eq!(before.0[0].3, None, "turn branch expired");
        store::set_watermark(&c, AGENT, 0).unwrap();
        ingest_with(&mut c, now(), &rules(), &git(Some("main"))).unwrap();
        reassign_with(&c, now(), &rules(), &git(Some("main"))).unwrap();
        assert_eq!(snapshot(&c), before);
        let (cwd, title, branch, _, _, redact) = session(&c);
        assert_eq!(
            (cwd.as_str(), title, branch, redact),
            ("", None, None, None)
        );
        let leaks: i64 = c
            .query_row(
                "SELECT count(*) FROM events WHERE data_json LIKE '%secret%' OR text_state <> 2",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(leaks, 0);
    }
}
