//! Pure Claude rules: hook input filter, transcript tail parser, turn derivation. No IO, no clock.

use serde_json::{Map, Value};

use super::model::{HookEvent, HookInput, HookKind, TranscriptTail};
use crate::core::time::Instant;
use crate::features::agent::{Agent, Session, Turn, TurnSource};

/// A turn without a `Stop` ends this long after its prompt at the latest. Long agent
/// turns rarely run past an hour; anything longer is more likely a lost `Stop`.
pub const TURN_CAP_MS: i64 = 60 * 60 * 1000;
/// A `turn_duration` line may be written a little after the `Stop` hook fires.
pub const MATCH_SLACK_MS: i64 = 10 * 1000;
/// A turn closed by anything but `Stop` (interrupt, crash, a later prompt or
/// `SessionEnd`) and with no matching `turn_duration` counts at most this long: the
/// time after it is more likely idle than agent work.
pub const NO_STOP_CAP_MS: i64 = 10 * 60 * 1000;

/// Keep only the whitelisted hook fields. `None` when the input is not a hook object
/// or lacks `session_id` or `hook_event_name`.
#[must_use]
pub fn filter_hook_input(input: &[u8]) -> Option<HookInput> {
    let h: HookInput = serde_json::from_slice(input).ok()?;
    (!h.session_id.is_empty() && !h.hook_event_name.is_empty()).then_some(h)
}

/// Fields a redacted event keeps: enough for turns and durations, no text.
pub(super) const REDACTED_KEEP: &[&str] =
    &["session_id", "kind", "turn_ts", "turn_ms", "hook_version"];

/// Redacted form of a claude event's `data`: a whitelist (unknown fields are dropped
/// too). The rule id is stored in `events.redact_rule_id`, not here. Canonical, like
/// every stored `data_json`.
#[must_use]
pub fn redact_data(data: &Map<String, Value>) -> String {
    let out: Map<String, Value> = data
        .iter()
        .filter(|(k, _)| REDACTED_KEEP.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Value::Object(out).to_string()
}

/// A `scheme://` remote without its userinfo (`user:token@`), which an HTTPS remote can
/// carry; the scp form `git@host:path` holds no secret and is kept. The host part ends at
/// the first `/`, as in `matching::normalize_remote`, so matching sees the same value.
#[must_use]
pub fn strip_userinfo(url: &str) -> String {
    let Some(i) = url.find("://") else {
        return url.to_owned();
    };
    let (scheme, rest) = url.split_at(i + 3);
    let slash = rest.find('/').unwrap_or(rest.len());
    match rest[..slash].rfind('@') {
        Some(at) => format!("{scheme}{}", &rest[at + 1..]),
        None => url.to_owned(),
    }
}

/// Branch named by a `.git/HEAD` file: `ref: refs/heads/<name>` gives `<name>`. A
/// detached HEAD (a bare commit id) or anything else gives `None`.
#[must_use]
pub fn parse_head(content: &str) -> Option<String> {
    content
        .trim()
        .strip_prefix("ref:")?
        .trim()
        .strip_prefix("refs/heads/")
        .filter(|b| !b.is_empty())
        .map(str::to_owned)
}

/// Target of a `.git` *file* (worktree or submodule): `gitdir: <path>`.
#[must_use]
pub fn parse_gitdir(content: &str) -> Option<&str> {
    content
        .trim()
        .strip_prefix("gitdir:")
        .map(str::trim)
        .filter(|p| !p.is_empty())
}

/// Branch of each turn: the newest event carrying a branch at or before the turn's end
/// (plus [`MATCH_SLACK_MS`], since a transcript turn ends a little before its `Stop`),
/// else the first later one. A branch switch mid-session thus splits its turns by
/// branch. `fallback` (the ingest-time branch) fills every turn when no event carries
/// a branch, as for events spooled by builds before the hook recorded one.
#[must_use]
pub fn turn_branches(
    events: &[HookEvent],
    turns: &[Turn],
    fallback: Option<&str>,
) -> Vec<Option<String>> {
    let tagged: Vec<(i64, &str)> = events
        .iter()
        .filter_map(|e| e.branch.as_deref().map(|b| (ms(e.ts), b)))
        .collect();
    turns
        .iter()
        .map(|t| {
            if tagged.is_empty() {
                return fallback.map(str::to_owned);
            }
            let end = ms(t.end) + MATCH_SLACK_MS;
            tagged
                .iter()
                .rev()
                .find(|(ts, _)| *ts <= end)
                .or_else(|| tagged.first())
                .map(|(_, b)| (*b).to_owned())
        })
        .collect()
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Read the last `turn_duration` and the title from a transcript tail. The first line
/// is dropped unless the tail starts at file offset 0, since it may be cut off.
/// Lines that fail to parse or have unknown types are ignored.
#[must_use]
pub fn parse_transcript_tail(bytes: &[u8], from_start: bool) -> TranscriptTail {
    let body = if from_start {
        bytes
    } else {
        match bytes.iter().position(|&b| b == b'\n') {
            Some(i) => &bytes[i + 1..],
            None => &[],
        }
    };
    let mut tail = TranscriptTail::default();
    let (mut custom, mut ai) = (None, None);
    for line in body.split(|&b| b == b'\n') {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("system") if v.get("subtype").and_then(Value::as_str) == Some("turn_duration") => {
                let ms = v.get("durationMs").and_then(Value::as_i64);
                let ts = v
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(|t| t.parse::<jiff::Timestamp>().ok());
                if let (Some(ms), Some(ts)) = (ms, ts) {
                    tail.last_turn = Some((ts.as_millisecond(), ms));
                }
            }
            Some("custom-title") => custom = str_field(&v, "customTitle").or(custom),
            Some("ai-title") => ai = str_field(&v, "aiTitle").or(ai),
            _ => {}
        }
    }
    tail.title = custom.or(ai);
    tail
}

fn at(ms: i64, offset: jiff::tz::Offset) -> Option<Instant> {
    Some(Instant {
        utc: jiff::Timestamp::from_millisecond(ms).ok()?,
        offset,
    })
}

fn ms(i: Instant) -> i64 {
    i.utc.as_millisecond()
}

/// A `turn_duration` seen in some tail, deduplicated by its timestamp.
struct Duration {
    ts: i64,
    ms: i64,
    offset: jiff::tz::Offset,
    used: bool,
}

/// Turn for an open window `[start, window_end]`: transcript times when an unused
/// `turn_duration` ends inside the window (plus slack), else `[start, end]`.
fn close(
    start: Instant,
    window_end: Instant,
    end: Instant,
    durations: &mut [Duration],
) -> Option<Turn> {
    let (lo, hi) = (ms(start), ms(window_end) + MATCH_SLACK_MS);
    if let Some(d) = durations
        .iter_mut()
        .find(|d| !d.used && d.ts >= lo && d.ts <= hi)
    {
        d.used = true;
        return Some(Turn {
            start: at(d.ts - d.ms, d.offset)?,
            end: at(d.ts, d.offset)?,
            source: TurnSource::Transcript,
        });
    }
    Some(Turn {
        start,
        end,
        source: TurnSource::Hook,
    })
}

/// `next`, or `start + NO_STOP_CAP_MS` when that comes first.
fn capped(start: Instant, next: Instant) -> Instant {
    let cap = ms(start) + NO_STOP_CAP_MS;
    if ms(next) <= cap {
        next
    } else {
        at(cap, start.offset).unwrap_or(next)
    }
}

/// Turns of one session from its events (sorted by `ts`). A turn opens at a prompt and
/// closes at the next `Stop`; `SubagentStop` does not close it. A turn with no `Stop`
/// ends at the next prompt, `SessionStart` or `SessionEnd`, capped at `NO_STOP_CAP_MS`
/// unless a `turn_duration` matches; if nothing follows and `TURN_CAP_MS` has not
/// passed by `now`, it is still open and not returned.
#[must_use]
pub fn derive_turns(events: &[HookEvent], now: jiff::Timestamp) -> Vec<Turn> {
    let mut durations: Vec<Duration> = Vec::new();
    for e in events {
        if let Some((ts, d)) = e.turn
            && d >= 0
            && !durations.iter().any(|x| x.ts == ts)
        {
            durations.push(Duration {
                ts,
                ms: d,
                offset: e.ts.offset,
                used: false,
            });
        }
    }
    let mut turns = Vec::new();
    let mut open: Option<Instant> = None;
    for e in events {
        match (e.kind, open) {
            (HookKind::Prompt, None) => open = Some(e.ts),
            (HookKind::Prompt | HookKind::SessionStart | HookKind::SessionEnd, Some(s)) => {
                // No `Stop`: close the old turn and (for a prompt) open a new one.
                turns.extend(close(s, e.ts, capped(s, e.ts), &mut durations));
                open = (e.kind == HookKind::Prompt).then_some(e.ts);
            }
            (HookKind::Stop, Some(s)) => {
                turns.extend(close(s, e.ts, e.ts, &mut durations));
                open = None;
            }
            _ => {}
        }
    }
    if let Some(s) = open
        && now.as_millisecond() - ms(s) >= TURN_CAP_MS
    {
        let window = at(ms(s) + TURN_CAP_MS, s.offset);
        turns.extend(window.and_then(|w| close(s, w, capped(s, w), &mut durations)));
    }
    // A `Stop` without a prompt still yields its unused transcript turn, unless it
    // overlaps a turn already counted.
    for d in durations.iter().filter(|d| !d.used) {
        let overlaps = turns
            .iter()
            .any(|t| ms(t.start) < d.ts && d.ts - d.ms < ms(t.end));
        if !overlaps
            && let (Some(start), Some(end)) = (at(d.ts - d.ms, d.offset), at(d.ts, d.offset))
        {
            turns.push(Turn {
                start,
                end,
                source: TurnSource::Transcript,
            });
        }
    }
    turns.sort_by_key(|t| ms(t.start));
    turns
}

/// Session row from its sorted events and derived turns. `None` without events.
#[must_use]
pub fn summarize_session(
    session_id: &str,
    events: &[HookEvent],
    turns: &[Turn],
    branch: Option<String>,
) -> Option<Session> {
    let first = events.first()?;
    let last = events.last()?;
    let ended_at = events
        .iter()
        .rev()
        .find(|e| e.kind == HookKind::SessionEnd)
        .unwrap_or(last)
        .ts;
    let cwd = events
        .iter()
        .rev()
        .find(|e| !e.cwd.is_empty())
        .map_or_else(String::new, |e| e.cwd.clone());
    let active_ms: i64 = turns.iter().map(|t| ms(t.end) - ms(t.start)).sum();
    Some(Session {
        agent: Agent::Claude,
        session_id: session_id.to_owned(),
        cwd,
        branch,
        started_at: first.ts,
        ended_at,
        active_seconds: active_ms / 1000,
        title: events.iter().rev().find_map(|e| e.title.clone()),
        git_remote: None,
        topic_id: None,
        rule_id: None,
        redact_rule_id: events.iter().find_map(|e| e.redact_rule),
    })
}

/// What the hook's markers and the newest claude event say; all times in ms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HookFacts {
    /// Newest claude event: time and the hook version it was sent with.
    pub last_event: Option<(i64, Option<u32>)>,
    /// `hook-missing`: first and last time the wrapper found no binary.
    pub missing: Option<(i64, i64)>,
    /// `hook-failed`: last time the binary exited non-zero.
    pub failed: Option<i64>,
}

/// The one status line about the Claude hook, and which markers it used up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookLine {
    pub text: String,
    pub clear_missing: bool,
    pub clear_failed: bool,
}

/// Status wording for the hook. A marker is cleared once its line has been shown, or
/// silently when a later event shows it is stale (only `hook-failed` can be stale; a
/// `hook-missing` older than the last event is the reinstall case and is always shown).
/// `when` formats a time in ms.
#[must_use]
pub fn hook_line(f: HookFacts, supported: u32, when: &dyn Fn(i64) -> String) -> HookLine {
    let last_ts = f.last_event.map(|(t, _)| t);
    let after = |t: i64| last_ts.is_some_and(|l| l > t);
    let mut out = HookLine {
        text: String::new(),
        clear_missing: false,
        clear_failed: f.failed.is_some(),
    };
    if f.failed.is_some_and(|t| !after(t)) {
        out.text = "hook failed (lazytrack too old or broken): update lazytrack".into();
        return out;
    }
    if let Some((first, last)) = f.missing {
        out.text = if after(last) {
            out.clear_missing = true;
            format!(
                "hook could not find lazytrack from {} to {}; those Claude sessions were not recorded",
                when(first),
                when(last)
            )
        } else {
            format!("hook could not find lazytrack since {}", when(first))
        };
        return out;
    }
    out.text = match f.last_event {
        None => "no Claude events yet".into(),
        Some((t, v)) if v.is_some_and(|v| v > supported) => {
            format!(
                "last Claude event {}; plugin is newer than lazytrack: update lazytrack",
                when(t)
            )
        }
        Some((t, _)) => format!("last Claude event {}", when(t)),
    };
    out
}

/// One line when the hook last ran another binary or version than `me`; both are
/// `(path, version)`.
#[must_use]
pub fn binary_line(hook: Option<&(String, String)>, me: &(String, String)) -> Option<String> {
    let (path, version) = hook.filter(|h| *h != me)?;
    Some(format!(
        "Claude hook last ran {path} (lazytrack {version}), not this binary"
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    #[test]
    fn binary_line_only_when_hook_ran_another_copy() {
        let me = ("/a/lazytrack".to_string(), "0.2.0".to_string());
        assert_eq!(super::binary_line(None, &me), None);
        assert_eq!(super::binary_line(Some(&me.clone()), &me), None);
        let old = ("/a/lazytrack".to_string(), "0.1.0".to_string());
        let line = super::binary_line(Some(&old), &me).unwrap();
        assert!(line.contains("0.1.0"), "{line}");
        let other = ("/b/lazytrack".to_string(), "0.2.0".to_string());
        assert!(
            super::binary_line(Some(&other), &me)
                .unwrap()
                .contains("/b/")
        );
    }

    use super::*;

    fn hl(f: HookFacts) -> HookLine {
        hook_line(f, 1, &|t| format!("T{t}"))
    }

    #[test]
    fn userinfo_is_stripped_from_url_remotes_only() {
        let cases = [
            (
                "https://user:tok@github.com/a/b.git",
                "https://github.com/a/b.git",
            ),
            ("https://user@host/a/b", "https://host/a/b"),
            ("https://host/a/b.git", "https://host/a/b.git"),
            ("ssh://git@host:22/a/b", "ssh://host:22/a/b"),
            ("git@host:a/b.git", "git@host:a/b.git"),
            ("https://u@host/a@b", "https://host/a@b"),
        ];
        for (raw, want) in cases {
            assert_eq!(strip_userinfo(raw), want, "{raw}");
            assert_eq!(
                crate::features::matching::normalize_remote(raw),
                crate::features::matching::normalize_remote(want),
            );
        }
    }

    #[test]
    fn head_and_gitdir_parsing() {
        assert_eq!(
            parse_head("ref: refs/heads/feat/ABC-12-x\n").as_deref(),
            Some("feat/ABC-12-x")
        );
        assert_eq!(parse_head("3f2a9c0d1e\n"), None, "detached");
        assert_eq!(parse_head("ref: refs/remotes/origin/x"), None);
        assert_eq!(
            parse_gitdir("gitdir: /r/.git/worktrees/w\n"),
            Some("/r/.git/worktrees/w")
        );
        assert_eq!(parse_gitdir("ref: x"), None);
    }

    #[test]
    fn branch_switch_mid_session_splits_turns() {
        let b = |mut e: HookEvent, name: &str| {
            e.branch = Some(name.to_owned());
            e
        };
        let events = [
            b(ev(T0, HookKind::Prompt), "a"),
            b(ev(T0 + 60_000, HookKind::Stop), "a"),
            b(ev(T0 + 120_000, HookKind::Prompt), "b"),
            b(ev(T0 + 180_000, HookKind::Stop), "b"),
        ];
        let turns = derive_turns(&events, ts(T0 + 3_600_000));
        let got = turn_branches(&events, &turns, Some("old"));
        assert_eq!(got, [Some("a".to_owned()), Some("b".to_owned())]);
        let legacy = [ev(T0, HookKind::Prompt), ev(T0 + 60_000, HookKind::Stop)];
        let turns = derive_turns(&legacy, ts(T0 + 3_600_000));
        assert_eq!(
            turn_branches(&legacy, &turns, Some("old")),
            [Some("old".to_owned())]
        );
    }

    #[test]
    fn hook_line_states() {
        let none = HookFacts::default();
        assert_eq!(hl(none).text, "no Claude events yet");
        let ok = HookFacts {
            last_event: Some((50, Some(1))),
            ..none
        };
        assert_eq!(hl(ok).text, "last Claude event T50");
        let newer = HookFacts {
            last_event: Some((50, Some(2))),
            ..none
        };
        assert!(hl(newer).text.ends_with("update lazytrack"));
        // Missing, not back yet: keep the marker.
        let gone = HookFacts {
            last_event: Some((5, None)),
            missing: Some((10, 20)),
            ..none
        };
        let l = hl(gone);
        assert_eq!(l.text, "hook could not find lazytrack since T10");
        assert!(!l.clear_missing);
        // Back after reinstall: name the missed period once.
        let back = HookFacts {
            last_event: Some((30, Some(1))),
            ..gone
        };
        let l = hl(back);
        assert!(
            l.text
                .starts_with("hook could not find lazytrack from T10 to T20"),
            "{}",
            l.text
        );
        assert!(l.clear_missing);
        // Failed after the last event: say update; a stale failure is cleared silently.
        let failed = HookFacts {
            last_event: Some((30, None)),
            failed: Some(40),
            ..none
        };
        let l = hl(failed);
        assert_eq!(
            l.text,
            "hook failed (lazytrack too old or broken): update lazytrack"
        );
        assert!(l.clear_failed);
        let stale = HookFacts {
            failed: Some(20),
            ..failed
        };
        let l = hl(stale);
        assert_eq!(l.text, "last Claude event T30");
        assert!(l.clear_failed);
    }

    const MIN: i64 = 60 * 1000;
    const T0: i64 = 1_800_000_000_000;

    fn i(ms: i64) -> Instant {
        at(ms, jiff::tz::Offset::UTC).unwrap()
    }

    fn ev(ms: i64, kind: HookKind) -> HookEvent {
        HookEvent {
            ts: i(ms),
            kind,
            cwd: "/w/proj".to_owned(),
            turn: None,
            title: None,
            redact_rule: None,
            branch: None,
        }
    }

    fn with_turn(mut e: HookEvent, ts: i64, d: i64) -> HookEvent {
        e.turn = Some((ts, d));
        e
    }

    fn span(t: &Turn) -> (i64, i64, TurnSource) {
        (ms(t.start) - T0, ms(t.end) - T0, t.source)
    }

    fn ts(ms: i64) -> jiff::Timestamp {
        jiff::Timestamp::from_millisecond(ms).unwrap()
    }

    fn line(v: &str) -> String {
        format!("{v}\n")
    }

    #[test]
    fn hook_filter_drops_prompt_and_unknown_fields() {
        let input = br#"{"session_id":"s1","cwd":"/w","hook_event_name":"UserPromptSubmit",
            "prompt":"LTMARKER secret","transcript_path":"/t.jsonl","extra":{"a":1}}"#;
        let h = filter_hook_input(input).unwrap();
        assert_eq!(
            h,
            HookInput {
                session_id: "s1".to_owned(),
                cwd: "/w".to_owned(),
                hook_event_name: "UserPromptSubmit".to_owned(),
                transcript_path: Some("/t.jsonl".to_owned()),
            }
        );
        assert!(!format!("{h:?}").contains("LTMARKER"));
        assert!(filter_hook_input(br#"{"cwd":"/w","hook_event_name":"Stop"}"#).is_none());
        assert!(filter_hook_input(br#"{"session_id":"","hook_event_name":"Stop"}"#).is_none());
        assert!(filter_hook_input(b"garbage").is_none());
    }

    #[test]
    fn redacted_data_is_a_whitelist() {
        let v: Value = serde_json::from_str(
            r#"{"session_id":"s","kind":"Stop","cwd":"/p","title":"LTMARKER",
               "transcript_path":"/t","turn_ts":5,"turn_ms":3,"other":"LTMARKER"}"#,
        )
        .unwrap();
        let out = redact_data(v.as_object().unwrap());
        assert_eq!(
            out,
            r#"{"kind":"Stop","session_id":"s","turn_ms":3,"turn_ts":5}"#
        );
    }

    #[test]
    fn tail_last_ai_title_wins() {
        let t = [
            line(r#"{"type":"ai-title","aiTitle":"first"}"#),
            line(r#"{"type":"ai-title","aiTitle":"second"}"#),
        ]
        .concat();
        assert_eq!(
            parse_transcript_tail(t.as_bytes(), true).title.as_deref(),
            Some("second")
        );
    }

    #[test]
    fn tail_custom_title_beats_later_ai_title() {
        let t = [
            line(r#"{"type":"custom-title","customTitle":"mine"}"#),
            line(r#"{"type":"ai-title","aiTitle":"model"}"#),
        ]
        .concat();
        assert_eq!(
            parse_transcript_tail(t.as_bytes(), true).title.as_deref(),
            Some("mine")
        );
    }

    #[test]
    fn tail_without_title_and_with_unknown_lines() {
        let t = [
            line(r#"{"type":"user","message":"x"}"#),
            line("not json"),
            line(r#"{"type":"system","subtype":"turn_duration","durationMs":4200,"timestamp":"2027-01-15T08:00:05Z"}"#),
            line(r#"{"type":"system","subtype":"other","durationMs":1}"#),
        ]
        .concat();
        let tail = parse_transcript_tail(t.as_bytes(), true);
        assert_eq!(tail.title, None);
        let want = "2027-01-15T08:00:05Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        assert_eq!(tail.last_turn, Some((want, 4200)));
    }

    #[test]
    fn tail_drops_truncated_first_line() {
        let t = [
            r#"tle","aiTitle":"cut"}"#.to_owned() + "\n",
            line(r#"{"type":"ai-title","aiTitle":"whole"}"#),
        ]
        .concat();
        assert_eq!(
            parse_transcript_tail(t.as_bytes(), false).title.as_deref(),
            Some("whole")
        );
        // A truncated first line that happens to parse is still dropped.
        let t = line(r#"{"type":"ai-title","aiTitle":"maybe cut"}"#);
        assert_eq!(parse_transcript_tail(t.as_bytes(), false).title, None);
        assert_eq!(
            parse_transcript_tail(t.as_bytes(), true).title.as_deref(),
            Some("maybe cut")
        );
    }

    #[test]
    fn transcript_duration_preferred_over_hook_times() {
        let evs = [
            ev(T0, HookKind::Prompt),
            with_turn(
                ev(T0 + 5 * MIN, HookKind::Stop),
                T0 + 5 * MIN - 1000,
                3 * MIN,
            ),
        ];
        let turns = derive_turns(&evs, ts(T0 + 10 * MIN));
        assert_eq!(
            turns.iter().map(span).collect::<Vec<_>>(),
            [(2 * MIN - 1000, 5 * MIN - 1000, TurnSource::Transcript)]
        );
    }

    #[test]
    fn duration_from_a_later_tail_matches_by_timestamp() {
        // `turn_duration` written after the `Stop` hook ran: the next tail carries it.
        let evs = [
            ev(T0, HookKind::Prompt),
            ev(T0 + 5 * MIN, HookKind::Stop),
            ev(T0 + 20 * MIN, HookKind::Prompt),
            with_turn(
                ev(T0 + 22 * MIN, HookKind::Stop),
                T0 + 5 * MIN + 500,
                4 * MIN,
            ),
        ];
        let got: Vec<_> = derive_turns(&evs, ts(T0 + 30 * MIN))
            .iter()
            .map(span)
            .collect();
        assert_eq!(
            got,
            [
                (MIN + 500, 5 * MIN + 500, TurnSource::Transcript),
                (20 * MIN, 22 * MIN, TurnSource::Hook),
            ]
        );
    }

    #[test]
    fn late_session_end_without_stop_adds_only_the_no_stop_cap() {
        let evs = [
            ev(T0, HookKind::Prompt),
            ev(T0 + 12 * TURN_CAP_MS, HookKind::SessionEnd),
        ];
        let got: Vec<_> = derive_turns(&evs, ts(T0 + 13 * TURN_CAP_MS))
            .iter()
            .map(span)
            .collect();
        assert_eq!(got, [(0, NO_STOP_CAP_MS, TurnSource::Hook)]);
    }

    #[test]
    fn idle_gap_between_prompts_without_stop_is_not_counted() {
        let evs = [
            ev(T0, HookKind::Prompt),
            ev(T0 + 45 * MIN, HookKind::Prompt),
            ev(T0 + 46 * MIN, HookKind::Stop),
        ];
        let got: Vec<_> = derive_turns(&evs, ts(T0 + 50 * MIN))
            .iter()
            .map(span)
            .collect();
        assert_eq!(
            got,
            [
                (0, NO_STOP_CAP_MS, TurnSource::Hook),
                (45 * MIN, 46 * MIN, TurnSource::Hook)
            ]
        );
    }

    #[test]
    fn session_end_uses_a_matching_transcript_duration() {
        let evs = [
            ev(T0, HookKind::Prompt),
            with_turn(
                ev(T0 + 2 * TURN_CAP_MS, HookKind::SessionEnd),
                T0 + 30 * MIN,
                29 * MIN,
            ),
        ];
        let got: Vec<_> = derive_turns(&evs, ts(T0 + 3 * TURN_CAP_MS))
            .iter()
            .map(span)
            .collect();
        assert_eq!(got, [(MIN, 30 * MIN, TurnSource::Transcript)]);
    }

    #[test]
    fn two_prompts_before_one_stop_cover_the_same_span() {
        let evs = [
            ev(T0, HookKind::Prompt),
            ev(T0 + MIN, HookKind::Prompt),
            ev(T0 + 2 * MIN, HookKind::SubagentStop),
            ev(T0 + 3 * MIN, HookKind::Stop),
        ];
        let got: Vec<_> = derive_turns(&evs, ts(T0 + 4 * MIN))
            .iter()
            .map(span)
            .collect();
        assert_eq!(
            got,
            [(0, MIN, TurnSource::Hook), (MIN, 3 * MIN, TurnSource::Hook)]
        );
    }

    #[test]
    fn missing_stop_under_and_over_cap() {
        let open = [ev(T0, HookKind::Prompt)];
        assert_eq!(derive_turns(&open, ts(T0 + TURN_CAP_MS - 1)), []);
        let got: Vec<_> = derive_turns(&open, ts(T0 + TURN_CAP_MS + MIN))
            .iter()
            .map(span)
            .collect();
        assert_eq!(got, [(0, NO_STOP_CAP_MS, TurnSource::Hook)]);

        // Next event inside the cap ends the turn there; past the cap, the cap wins.
        let evs = [
            ev(T0, HookKind::Prompt),
            ev(T0 + 10 * MIN, HookKind::SessionStart),
            ev(T0 + 20 * MIN, HookKind::Prompt),
            ev(T0 + 20 * MIN + TURN_CAP_MS + MIN, HookKind::Prompt),
            ev(T0 + 30 * MIN + TURN_CAP_MS, HookKind::Stop),
        ];
        let got: Vec<_> = derive_turns(&evs, ts(T0 + 3 * TURN_CAP_MS))
            .iter()
            .map(span)
            .collect();
        assert_eq!(
            got,
            [
                (0, 10 * MIN, TurnSource::Hook),
                (20 * MIN, 20 * MIN + NO_STOP_CAP_MS, TurnSource::Hook),
                (
                    20 * MIN + TURN_CAP_MS + MIN,
                    30 * MIN + TURN_CAP_MS,
                    TurnSource::Hook
                ),
            ]
        );
    }

    #[test]
    fn stop_without_prompt_uses_unused_transcript_turn() {
        let evs = [
            ev(T0, HookKind::SessionStart),
            with_turn(ev(T0 + 5 * MIN, HookKind::Stop), T0 + 5 * MIN, 2 * MIN),
            ev(T0 + 6 * MIN, HookKind::Stop),
        ];
        let got: Vec<_> = derive_turns(&evs, ts(T0 + 9 * MIN))
            .iter()
            .map(span)
            .collect();
        assert_eq!(got, [(3 * MIN, 5 * MIN, TurnSource::Transcript)]);
    }

    #[test]
    fn unmatched_duration_overlapping_a_hook_turn_is_not_counted_twice() {
        let evs = [
            ev(T0, HookKind::Prompt),
            with_turn(ev(T0 + 5 * MIN, HookKind::Stop), T0 + 6 * MIN, 3 * MIN),
        ];
        let got: Vec<_> = derive_turns(&evs, ts(T0 + 9 * MIN))
            .iter()
            .map(span)
            .collect();
        assert_eq!(got, [(0, 5 * MIN, TurnSource::Hook)]);
    }

    #[test]
    fn idle_hour_adds_nothing_to_active_seconds() {
        let evs = [
            ev(T0, HookKind::SessionStart),
            ev(T0 + MIN, HookKind::Prompt),
            ev(T0 + 2 * MIN, HookKind::Stop),
            ev(T0 + 62 * MIN, HookKind::Prompt),
            ev(T0 + 63 * MIN, HookKind::Stop),
            ev(T0 + 64 * MIN, HookKind::SessionEnd),
        ];
        let turns = derive_turns(&evs, ts(T0 + 70 * MIN));
        let s = summarize_session("s", &evs, &turns, None).unwrap();
        assert_eq!(s.active_seconds, 120);
        assert_eq!(ms(s.started_at), T0);
        assert_eq!(ms(s.ended_at), T0 + 64 * MIN);
    }
}
