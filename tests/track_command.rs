//! The plugin's `/track` command (`claude-plugin/commands/track.md`). Each test renders
//! the command's `!` block the way Claude Code does (plain text substitution, once,
//! inserted values never re-scanned) and runs it with `bash`. Not covered: Claude
//! Code's permission parser and its handling of the fenced block; see ticket 24's
//! manual steps.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PLUGIN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/claude-plugin");

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lt-track-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The shell text of the command's single ```` ```! ```` block.
fn block() -> String {
    let md = std::fs::read_to_string(format!("{PLUGIN}/commands/track.md")).unwrap();
    let start = md.find("```!\n").expect("no ```! block") + 5;
    let len = md[start..].find("\n```").unwrap();
    md[start..start + len].to_string()
}

/// Runs `/track <args>` with a scratch `HOME`; `bin` is what `LAZYTRACK_BIN` points at.
fn track(home: &Path, bin: Option<&Path>, args: &str) -> Output {
    let shell = block()
        .replace("${CLAUDE_PLUGIN_ROOT}", PLUGIN)
        .replace("$ARGUMENTS", args);
    let mut c = Command::new("bash");
    c.arg("-c")
        .arg(shell)
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("PATH", "/usr/bin:/bin");
    if let Some(b) = bin {
        c.env("LAZYTRACK_BIN", b);
    }
    c.output().unwrap()
}

fn real() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_lazytrack"))
}

fn text(o: &Output) -> String {
    assert!(o.status.success(), "a non-zero exit aborts the command");
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// A fake `lazytrack` that logs each argument on its own line to `<home>/calls`.
fn fake(home: &Path) -> PathBuf {
    let at = home.join("fake/lazytrack");
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(
        &at,
        format!(
            "#!/bin/sh\nfor a; do printf '[%s]' \"$a\"; done >> '{0}'\necho >> '{0}'\necho ok\n",
            home.join("calls").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
    at
}

fn calls(home: &Path) -> String {
    let s = std::fs::read_to_string(home.join("calls")).unwrap_or_default();
    std::fs::remove_file(home.join("calls")).ok();
    s
}

#[test]
fn shell_syntax_in_arguments_is_stored_as_topic_text() {
    let home = fresh_dir("inject");
    let canary = home.join("canary");
    std::fs::write(&canary, "x").unwrap();
    let out = text(&track(&home, Some(real()), "start foo; rm -rf ~"));
    assert_eq!(out, "started foo; rm -rf ~ (new topic)\n");
    assert!(canary.exists(), "rm ran");
    assert!(text(&track(&home, Some(real()), "status")).contains("foo; rm -rf ~"));

    let nasty =
        r#"start a $(touch P) "q b" 'r' `touch B` * $ARGUMENTS ${CLAUDE_PLUGIN_ROOT} $1 -rf"#;
    let out = text(&track(&home, Some(real()), nasty));
    assert!(out.contains(&nasty[6..]), "{out}");
    assert!(!home.join("P").exists() && !home.join("B").exists());
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn start_backdates_and_resumes_through_the_real_binary() {
    let home = fresh_dir("start-at");
    let out = text(&track(&home, Some(real()), "start beta --at 0:01"));
    assert_eq!(out, "beta since 00:01 (new topic)\n");
    assert!(!out.contains("--at"), "{out}");
    assert_eq!(text(&track(&home, Some(real()), "stop")).lines().count(), 1);
    let out = text(&track(&home, Some(real()), "start"));
    assert!(out.contains("beta"), "no topic resumes the last one: {out}");
    text(&track(&home, Some(real()), "stop"));
    let out = text(&track(&home, Some(real()), "start --at 0:02"));
    assert!(out.contains("beta"), "backdated resume: {out}");
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn block_uses_only_the_whole_argument_string() {
    let b = block();
    assert!(!b.contains("$ARGUMENTS["), "indexed args are not quoted");
    for d in 0..10 {
        assert!(!b.contains(&format!("${d}")), "positional ${d}");
    }
}

#[test]
fn allowlist_and_flag_passing() {
    let home = fresh_dir("allow");
    let bin = fake(&home);
    for (args, want) in [
        (
            "start  Lazytrack dev  Issue 52",
            "[start][--][Lazytrack][dev][Issue][52]",
        ),
        ("start", "[start][--]"),
        ("start beta --at 9:30", "[start][--at][9:30][--][beta]"),
        ("start --at 9:30 beta", "[start][--at][9:30][--][beta]"),
        ("start a --at 9:30 b", "[start][--at][9:30][--][a][b]"),
        ("start --at 9:30", "[start][--at][9:30][--]"),
        ("start foo -rf", "[start][--][foo][-rf]"),
        ("start foo; rm -rf ~", "[start][--][foo;][rm][-rf][~]"),
        ("stop", "[stop]"),
        ("status", "[status]"),
        ("break", "[break]"),
        (
            "break --for 30m --at 12:15",
            "[break][--for][30m][--at][12:15]",
        ),
        ("note --at 9:30 hi -x", "[note][--at][9:30][--][hi][-x]"),
        ("note --at", "[note][--][--at]"),
        ("note hi", "[note][--][hi]"),
        ("stop\r", "[stop]"),
    ] {
        assert_eq!(text(&track(&home, Some(&bin), args)), "ok\n", "{args}");
        assert_eq!(calls(&home), format!("{want}\n"), "{args}");
    }
    for args in [
        "",
        "rm -rf /",
        "report",
        "status --db /x",
        "stop now",
        "break --db /x",
        "break --for",
        "break 30m",
        "break --for --db",
        "note --at --db=/x hi",
        "start beta --at",
        "start --at",
        "start --at -1:00 beta",
        "start --at 9:30 beta --at 10:00",
    ] {
        let out = text(&track(&home, Some(&bin), args));
        assert!(out.starts_with("usage: /lazytrack:track"), "{args}: {out}");
        assert_eq!(calls(&home), "", "{args} reached the binary");
    }
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_second_line_is_never_passed_but_a_delimiter_line_ends_the_data() {
    let home = fresh_dir("lines");
    let bin = fake(&home);
    assert_eq!(text(&track(&home, Some(&bin), "stop\nstart x")), "ok\n");
    assert_eq!(calls(&home), "[stop]\n");
    // The user's own second line equal to the delimiter ends the data; what follows
    // runs as their own shell command, like typing it into a terminal (accepted, plan 24).
    let delim = block().lines().last().unwrap().to_string();
    // The leftover delimiter line then fails as a command; Claude Code would abort.
    track(&home, Some(&bin), &format!("stop\n{delim}\ntouch P"));
    assert_eq!(calls(&home), "[stop]\n");
    assert!(home.join("P").exists());
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn missing_binary_prints_one_line_and_exits_zero() {
    let home = fresh_dir("missing");
    let out = text(&track(&home, None, "status"));
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(out.contains("lazytrack not found"), "{out}");
    std::fs::remove_dir_all(&home).unwrap();
}
