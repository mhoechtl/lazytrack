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
        .env("XDG_STATE_HOME", dir.join("state"))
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
fn hook_version_env_and_extra_args_are_accepted_and_unknown_fields_dropped() {
    let dir = fresh_dir("ver");
    let input = r#"{"session_id":"s1","cwd":"/nowhere","hook_event_name":"UserPromptSubmit","prompt":"LTMARKER-29","future_field":{"a":1}}"#;
    let mut c = Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .args(["event", "claude", "--future-flag", "x"])
        .env("HOME", &dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("LAZYTRACK_HOOK_VERSION", "9")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = c.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    let s = spool(&dir);
    assert_eq!(s.lines().count(), 1, "{s}");
    assert!(s.contains(r#""hook_version":9"#), "{s}");
    assert!(
        !s.contains("LTMARKER") && !s.contains("future_field"),
        "{s}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Hot path (ticket 07 rules): the hook never waits on the write busy timeout. The
/// bound sits far above `READ_ONLY_BUSY_TIMEOUT` (50 ms) to absorb a loaded CI machine,
/// and below the write `BUSY_TIMEOUT` (5 s, `src/core/db.rs`), so waiting on the
/// write lock fails it.
#[test]
fn hook_is_fast_without_db_and_with_locked_db() {
    let dir = fresh_dir("hot");
    let db = dir.join("t.db");
    let input = br#"{"session_id":"s1","cwd":"/nowhere","hook_event_name":"Stop"}"#;
    let args = ["--db", db.to_str().unwrap(), "event", "claude"];
    let timed = |label: &str| {
        let t = std::time::Instant::now();
        let out = lazytrack(&dir, &args, input);
        let ms = t.elapsed().as_millis();
        assert!(out.status.success());
        assert!(ms < 2000, "{label}: {ms} ms");
    };
    timed("missing db");
    assert!(!db.exists(), "the hook must not create the DB");
    assert!(
        lazytrack(&dir, &["--db", db.to_str().unwrap(), "status"], b"")
            .status
            .success()
    );
    let c = rusqlite::Connection::open(&db).unwrap();
    // WAL readers pass a plain write lock; exclusive locking mode shuts them out too.
    c.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT; BEGIN EXCLUSIVE")
        .unwrap();
    timed("locked db");
    drop(c);
    assert!(spool(&dir).contains(r#""kind":"Stop""#));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Reinstall after a gap: status names the missed period once, then the last event.
#[test]
fn status_reports_missed_period_once() {
    let dir = fresh_dir("missed");
    let db = dir.join("t.db");
    let st = |dir: &Path| {
        let out = lazytrack(dir, &["--db", db.to_str().unwrap(), "status"], b"");
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(st(&dir).contains("no Claude events yet"));
    let state = dir.join("state/lazytrack");
    std::fs::create_dir_all(&state).unwrap();
    let past = jiff::Timestamp::now().as_second() - 3600;
    std::fs::write(state.join("hook-missing"), format!("{past}\n")).unwrap();
    std::fs::File::options()
        .write(true)
        .open(state.join("hook-missing"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
        .unwrap();
    assert!(st(&dir).contains("hook could not find lazytrack since"));
    hook(
        &dir,
        r#"{"session_id":"s1","cwd":"/nowhere","hook_event_name":"SessionStart"}"#,
    );
    let s = st(&dir);
    assert!(s.contains("those Claude sessions were not recorded"), "{s}");
    assert!(!state.join("hook-missing").exists());
    assert!(st(&dir).contains("last Claude event"));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The hook records which binary it ran; status names this binary, and the hook's
/// only when it differs.
#[test]
fn status_names_the_binary_and_a_different_hook_binary() {
    let dir = fresh_dir("binary");
    let db = dir.join("t.db");
    let st = || {
        let out = lazytrack(&dir, &["--db", db.to_str().unwrap(), "status"], b"");
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let me = std::fs::canonicalize(env!("CARGO_BIN_EXE_lazytrack")).unwrap();
    let line = format!(
        "binary {} (lazytrack {})",
        me.display(),
        env!("CARGO_PKG_VERSION")
    );
    hook(
        &dir,
        r#"{"session_id":"s1","cwd":"/nowhere","hook_event_name":"SessionStart"}"#,
    );
    let s = st();
    assert!(s.contains(&line), "{s}");
    assert!(!s.contains("Claude hook last ran"), "{s}");
    let marker = dir.join("state/lazytrack/hook-binary");
    std::fs::write(&marker, "/opt/old/lazytrack\n0.1.0\n").unwrap();
    let s = st();
    assert!(
        s.contains("Claude hook last ran /opt/old/lazytrack (lazytrack 0.1.0)"),
        "{s}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
