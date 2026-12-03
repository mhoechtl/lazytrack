#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lt-attr-it-{name}-{}", std::process::id()));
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

/// A `day_cutoff` line about 12 hours from now, so a test never straddles the day
/// boundary (the default cutoff falls in the small hours).
fn far_cutoff() -> String {
    let ts = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(12);
    let t = jiff::tz::TimeZone::system().to_offset(ts).to_datetime(ts);
    format!("day_cutoff = \"{:02}:{:02}\"\n", t.hour(), t.minute())
}

/// A finished two-minute Claude turn with no topic shows in the report as
/// unsorted agent-only time, with no manual step.
#[test]
fn report_counts_agent_only_turn() {
    let dir = fresh_dir("report");
    std::fs::create_dir_all(dir.join("config/lazytrack")).unwrap();
    std::fs::write(
        dir.join("config/lazytrack/config.toml"),
        format!("round_minutes = 0\n{}", far_cutoff()),
    )
    .unwrap();
    let transcript = dir.join("t.jsonl");
    let t = transcript.to_str().unwrap();
    let ev = |name: &str| {
        format!(
            r#"{{"session_id":"s1","cwd":"/nowhere","hook_event_name":"{name}","transcript_path":"{t}"}}"#
        )
    };
    assert!(
        lazytrack(
            &dir,
            &["event", "claude"],
            ev("UserPromptSubmit").as_bytes()
        )
        .status
        .success()
    );
    let end = jiff::Timestamp::now();
    std::fs::write(
        &transcript,
        format!(
            "{{\"type\":\"system\",\"subtype\":\"turn_duration\",\"durationMs\":120000,\"timestamp\":\"{end}\"}}\n"
        ),
    )
    .unwrap();
    assert!(
        lazytrack(&dir, &["event", "claude"], ev("Stop").as_bytes())
            .status
            .success()
    );
    let db = dir.join("t.db");
    let out = lazytrack(
        &dir,
        &["--db", db.to_str().unwrap(), "report", "today"],
        b"",
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("| unsorted | 0h02 |"), "{text}");
    assert!(text.contains("Agent-only: 0h02"), "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
}
