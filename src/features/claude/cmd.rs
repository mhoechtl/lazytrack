//! `lazytrack event claude`: silent, never fails, keeps only whitelisted hook fields.

use std::path::Path;

use serde_json::{Map, Value};

use super::{SOURCE, logic, service};
use crate::core::time::{Clock, SystemClock};
use crate::features::spool;

/// `UserPromptSubmit` input embeds the whole prompt; a pasted log can pass the spool's
/// cap, and a cut-off JSON would drop the event. Only whitelisted fields are kept.
const MAX_HOOK_BYTES: u64 = 64 * 1024 * 1024;

/// Append the filtered hook event to the claude spool. Prints nothing; every error is
/// swallowed so a broken `lazytrack` never blocks Claude Code. `redact` gives the redact rule
/// for a `cwd`, best effort (the drain redacts again before anything is stored).
pub fn event(redact: &dyn Fn(&str) -> Option<i64>) {
    let hook_version = std::env::var(super::HOOK_VERSION_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok());
    let Some(input) = spool::cmd::read_stdin(MAX_HOOK_BYTES) else {
        return;
    };
    let Some(line) = encode(&input, hook_version, redact, SystemClock.now()) else {
        return;
    };
    if let Ok(dir) = spool::service::dir() {
        let _ = spool::service::append(&dir, SOURCE, &line);
    }
    // Lets `lazytrack status` say when the hook runs another copy than the shell.
    if let Ok(dir) = service::hook_state_dir() {
        service::record_hook_binary(&dir);
    }
}

/// The spool line for one hook input. A private session keeps no `cwd` and no branch,
/// and its transcript is never read, so no title reaches the spool.
fn encode(
    input: &[u8],
    hook_version: Option<u32>,
    redact: &dyn Fn(&str) -> Option<i64>,
    now: crate::core::time::Instant,
) -> Option<Vec<u8>> {
    let hook = logic::filter_hook_input(input)?;
    let rule = Some(hook.cwd.as_str())
        .filter(|c| !c.is_empty())
        .and_then(redact);
    if let Some(rule) = rule {
        let mut out = Map::new();
        out.insert("session_id".into(), Value::String(hook.session_id));
        out.insert("cwd".into(), Value::String(String::new()));
        out.insert("kind".into(), Value::String(hook.hook_event_name));
        out.insert("redact_rule".into(), rule.into());
        if let Some(v) = hook_version {
            out.insert("hook_version".into(), v.into());
        }
        return spool::encode_line(&serde_json::to_vec(&Value::Object(out)).ok()?, now);
    }
    let kind = super::model::HookKind::from_name(&hook.hook_event_name);
    let mut out = Map::new();
    out.insert("session_id".into(), Value::String(hook.session_id));
    if let Some(b) = service::read_branch(&hook.cwd) {
        out.insert("branch".into(), Value::String(b));
    }
    out.insert("cwd".into(), Value::String(hook.cwd));
    out.insert("kind".into(), Value::String(hook.hook_event_name));
    if let Some(path) = hook.transcript_path {
        if kind.reads_tail() {
            let tail = service::read_tail(Path::new(&path));
            if let Some((ts, ms)) = tail.last_turn {
                out.insert("turn_ts".into(), ts.into());
                out.insert("turn_ms".into(), ms.into());
            }
            if let Some(t) = tail.title {
                out.insert("title".into(), Value::String(t));
            }
        }
        out.insert("transcript_path".into(), Value::String(path));
    }
    if let Some(v) = hook_version {
        out.insert("hook_version".into(), v.into());
    }
    spool::encode_line(&serde_json::to_vec(&Value::Object(out)).ok()?, now)
}

/// Print the one status line about the Claude hook, then remove the markers whose
/// news it carried. Best effort: a hook problem never fails `status`.
#[allow(clippy::print_stdout)]
pub fn status(conn: &rusqlite::Connection, offset: jiff::tz::Offset) {
    let Ok(dir) = service::hook_state_dir() else {
        return;
    };
    let Ok(facts) = service::hook_facts(conn, &dir) else {
        return;
    };
    let when = |ms: i64| {
        jiff::Timestamp::from_millisecond(ms).map_or_else(
            |_| "?".into(),
            |t| offset.to_datetime(t).strftime("%a %d %b %H:%M").to_string(),
        )
    };
    let line = logic::hook_line(facts, super::HOOK_VERSION, &when);
    println!("{}", line.text);
    let hook = service::hook_binary(&dir);
    if let Some(l) = logic::binary_line(hook.as_ref(), &service::this_binary()) {
        println!("{l}");
    }
    if line.clear_missing {
        let _ = std::fs::remove_file(dir.join(service::MISSING_MARKER));
    }
    if line.clear_failed {
        let _ = std::fs::remove_file(dir.join(service::FAILED_MARKER));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn now() -> crate::core::time::Instant {
        crate::core::time::Instant {
            utc: jiff::Timestamp::from_millisecond(1_800_000_000_000).unwrap(),
            offset: jiff::tz::Offset::UTC,
        }
    }

    #[test]
    fn private_cwd_keeps_no_title_and_skips_the_tail() {
        let dir = std::env::temp_dir().join(format!("lt-hook-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let t = dir.join("t.jsonl");
        std::fs::write(
            &t,
            "{\"type\":\"ai-title\",\"aiTitle\":\"LTMARKER-title\"}\n",
        )
        .unwrap();
        let input = format!(
            r#"{{"session_id":"s","cwd":"/p/x","hook_event_name":"Stop","transcript_path":"{}"}}"#,
            t.display()
        );
        let private = |c: &str| c.starts_with("/p").then_some(4);
        let line =
            String::from_utf8(encode(input.as_bytes(), Some(1), &private, now()).unwrap()).unwrap();
        assert!(!line.contains("LTMARKER"), "{line}");
        assert!(!line.contains("/p/x"), "{line}");
        assert!(line.contains(r#""redact_rule":4"#), "{line}");
        assert!(line.contains(r#""hook_version":1"#), "{line}");
        // A private session's line never carries the branch either.
        let repo = dir.join("p");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/LTBRANCH-1\n").unwrap();
        let cwd = repo.to_str().unwrap();
        let input2 = format!(r#"{{"session_id":"s","cwd":"{cwd}","hook_event_name":"Stop"}}"#);
        let all = |_: &str| Some(4);
        let line =
            String::from_utf8(encode(input2.as_bytes(), None, &all, now()).unwrap()).unwrap();
        assert!(!line.contains("LTBRANCH"), "{line}");
        let line =
            String::from_utf8(encode(input2.as_bytes(), None, &|_| None, now()).unwrap()).unwrap();
        assert!(line.contains(r#""branch":"LTBRANCH-1""#), "{line}");
        // No rule (e.g. the DB is missing or locked): the line is still written.
        let line =
            String::from_utf8(encode(input.as_bytes(), None, &|_| None, now()).unwrap()).unwrap();
        assert!(line.contains("LTMARKER-title"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
