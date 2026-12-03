#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lt-spool-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn spawn_event(dir: &Path, data: &Path, input: &[u8]) -> Child {
    spawn_source(dir, data, "claude", input)
}

fn spawn_source(dir: &Path, data: &Path, source: &str, input: &[u8]) -> Child {
    let mut c = Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .args(["event", source])
        .env("HOME", dir)
        .env("XDG_DATA_HOME", data)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(input).unwrap();
    c
}

fn event(dir: &Path, data: &Path, input: &[u8]) -> Output {
    spawn_event(dir, data, input).wait_with_output().unwrap()
}

fn assert_silent_ok(out: &Output) {
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}

fn status(dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .args(["--db", dir.join("t.db").to_str().unwrap(), "status"])
        .env("HOME", dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .output()
        .unwrap()
}

fn db_count(dir: &Path) -> i64 {
    let c = rusqlite::Connection::open(dir.join("t.db")).unwrap();
    c.query_row(
        "SELECT count(*) FROM events WHERE source='claude'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn thousand_concurrent_writers_drain_exactly_once() {
    let dir = fresh_dir("thousand");
    let data = dir.join("data");
    let mut children = Vec::new();
    for batch in 0..10 {
        for i in 0..100 {
            let n = batch * 100 + i;
            children.push(spawn_event(
                &dir,
                &data,
                format!(r#"{{"hook_event_name":"Notification","session_id":"s{n}","cwd":""}}"#)
                    .as_bytes(),
            ));
        }
        // Keep fds bounded while still overlapping many writers.
        if children.len() >= 200 {
            for c in children.drain(..100) {
                assert_silent_ok(&c.wait_with_output().unwrap());
            }
        }
    }
    for c in children {
        assert_silent_ok(&c.wait_with_output().unwrap());
    }
    let spool = std::fs::read_to_string(data.join("lazytrack/spool/claude.jsonl")).unwrap();
    assert_eq!(spool.lines().count(), 1000);
    assert!(status(&dir).status.success());
    assert_eq!(db_count(&dir), 1000);
    assert!(status(&dir).status.success());
    assert_eq!(db_count(&dir), 1000);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn event_is_silent_and_never_fails() {
    let dir = fresh_dir("silent");
    let data = dir.join("data");
    assert_silent_ok(&event(&dir, &data, b"not json"));

    std::fs::write(dir.join("file"), b"").unwrap();
    assert_silent_ok(&event(&dir, &dir.join("file/data"), b"{}"));

    assert_silent_ok(&event(
        &dir,
        &data,
        br#"{"hook_event_name":"Stop","session_id":"s","cwd":""}"#,
    ));
    let spool = data.join("lazytrack/spool");
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&spool), 0o700);
    assert_eq!(mode(&spool.join("claude.jsonl")), 0o600);
    assert!(!data.join("lazytrack/lazytrack.db").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn unknown_source_writes_nothing_and_status_counts_foreign_files() {
    let dir = fresh_dir("unknown");
    let data = dir.join("data");
    let out = spawn_source(&dir, &data, "stranger", br#"{"a":"LTMARKER"}"#)
        .wait_with_output()
        .unwrap();
    assert!(out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(
        err.contains("stranger") && !err.contains("LTMARKER"),
        "{err}"
    );
    let spool = data.join("lazytrack/spool");
    assert!(!spool.join("stranger.jsonl").exists());
    std::fs::create_dir_all(&spool).unwrap();
    std::fs::write(spool.join("stranger.jsonl"), b"{}\n").unwrap();
    let out = status(&dir);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("1 spool files from unknown sources"),
        "{text}"
    );
    assert!(spool.join("stranger.jsonl").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}
