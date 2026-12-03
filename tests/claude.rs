#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lt-claude-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn lazytrack(dir: &Path, args: &[&str], input: &[u8]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .args(args)
        .env("HOME", dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(input).unwrap();
    c.wait_with_output().unwrap()
}

fn hook(dir: &Path, input: &str) {
    let out = lazytrack(dir, &["event", "claude"], input.as_bytes());
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}

fn spool(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("data/lazytrack/spool/claude.jsonl")).unwrap_or_default()
}

#[test]
fn hook_keeps_no_prompt_and_reads_transcript_tail() {
    let dir = fresh_dir("e2e");
    let transcript = dir.join("t.jsonl");
    let t = transcript.to_str().unwrap();

    hook(&dir, "garbage");
    assert_eq!(spool(&dir), "");

    hook(
        &dir,
        &format!(
            r#"{{"session_id":"s1","cwd":"/nowhere","hook_event_name":"UserPromptSubmit","prompt":"LTMARKER-08-x9","transcript_path":"{t}"}}"#
        ),
    );
    // Written after the prompt hook, as Claude does when the turn ends.
    let turn_ts = jiff::Timestamp::now();
    std::fs::write(
        &transcript,
        format!(
            "{{\"type\":\"user\",\"message\":\"x\"}}\n\
             {{\"type\":\"ai-title\",\"aiTitle\":\"Synthetic title\"}}\n\
             {{\"type\":\"system\",\"subtype\":\"turn_duration\",\"durationMs\":4000,\"timestamp\":\"{turn_ts}\"}}\n"
        ),
    )
    .unwrap();
    hook(
        &dir,
        &format!(
            r#"{{"session_id":"s1","cwd":"/nowhere","hook_event_name":"Stop","stop_hook_active":false,"transcript_path":"{t}"}}"#
        ),
    );
    let s = spool(&dir);
    assert_eq!(s.lines().count(), 2);
    assert!(!s.contains("LTMARKER"));
    assert!(s.contains(r#""turn_ms":4000"#));
    assert!(s.contains(r#""title":"Synthetic title""#));

    let db = dir.join("t.db");
    let out = lazytrack(&dir, &["--db", db.to_str().unwrap(), "status"], b"");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let c = rusqlite::Connection::open(&db).unwrap();
    let (n, len, src): (i64, i64, String) = c
        .query_row(
            "SELECT count(*), max(end_ts - start_ts), max(source) FROM agent_turns",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((n, len, src.as_str()), (1, 4000, "transcript"));
    let dump: String = c
        .query_row("SELECT group_concat(data_json) FROM events", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(!dump.contains("LTMARKER"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn hook_version_and_extra_args_are_accepted_and_unknown_fields_dropped() {
    let dir = fresh_dir("ver");
    let input = r#"{"session_id":"s1","cwd":"/nowhere","hook_event_name":"UserPromptSubmit","prompt":"LTMARKER-29","future_field":{"a":1}}"#;
    for args in [
        &[
            "event",
            "claude",
            "--hook-version",
            "9",
            "--future-flag",
            "x",
        ][..],
        &["event", "claude", "--x", "--hook-version", "1"][..],
    ] {
        let out = lazytrack(&dir, args, input.as_bytes());
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    }
    let s = spool(&dir);
    assert_eq!(s.lines().count(), 2, "{s}");
    assert!(s.contains(r#""hook_version":9"#), "{s}");
    assert!(
        !s.contains("LTMARKER") && !s.contains("future_field"),
        "{s}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
