//! `lazytrack setup claude` against a fake `claude` on `PATH` and a scratch `HOME`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("lt-setup-claude-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("bin")).unwrap();
    d
}

fn run(dir: &Path, with_claude: bool, args: &[&str]) -> Output {
    let claude = dir.join("bin/claude");
    if with_claude {
        std::fs::write(&claude, "#!/bin/sh\necho \"$*\" >> \"$FAKE_LOG\"\n").unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // Only the scratch bin and /usr/bin:/bin without a real `claude` in them.
    Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .args([
            "--db",
            dir.join("t.db").to_str().unwrap(),
            "setup",
            "claude",
        ])
        .args(args)
        .env_clear()
        .env("HOME", dir)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", dir.join("bin").display()),
        )
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("LAZYTRACK_NO_UPDATE_CHECK", "1")
        .env("FAKE_LOG", dir.join("claude.log"))
        .output()
        .unwrap()
}

const ENTRY: &str = "Read(~/data/lazytrack/**)";

#[test]
fn installs_plugin_and_deny_rule_once_with_backup() {
    let dir = scratch("ok");
    std::fs::create_dir_all(dir.join(".claude")).unwrap();
    let settings = dir.join(".claude/settings.json");
    std::fs::write(
        &settings,
        r#"{"model":"x","permissions":{"allow":["Bash(ls)"]}}"#,
    )
    .unwrap();

    let out = run(&dir, true, &[]);
    assert!(out.status.success(), "{out:?}");
    let log = std::fs::read_to_string(dir.join("claude.log")).unwrap();
    assert_eq!(
        log,
        "plugin marketplace add mhoechtl/lazytrack\nplugin install lazytrack@lazytrack\n"
    );
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(v["model"], "x");
    assert_eq!(v["permissions"]["allow"][0], "Bash(ls)");
    assert_eq!(v["permissions"]["deny"][0], ENTRY);
    let bak = std::fs::read_to_string(dir.join(".claude/settings.json.lazytrack.bak")).unwrap();
    assert!(bak.contains("Bash(ls)") && !bak.contains("deny"));

    let again = run(&dir, true, &[]);
    assert!(String::from_utf8_lossy(&again.stdout).contains("already present"));

    let rm = run(&dir, true, &["--remove"]);
    assert!(rm.status.success());
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(v["permissions"]["deny"].as_array().unwrap().len(), 0);
    assert!(
        std::fs::read_to_string(dir.join("claude.log"))
            .unwrap()
            .contains("plugin uninstall lazytrack@lazytrack")
    );
}

#[test]
fn skips_without_claude_and_without_dir_and_never_prints_file_text() {
    let dir = scratch("skip");
    let out = run(&dir, false, &[]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        text.contains("not on PATH") && text.contains("~/.claude is missing"),
        "{text}"
    );
    assert!(!dir.join(".claude").exists());

    std::fs::create_dir_all(dir.join(".claude")).unwrap();
    std::fs::write(dir.join(".claude/settings.json"), "{secret-token").unwrap();
    let out = run(&dir, false, &[]);
    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("secret-token"));
    assert_eq!(
        std::fs::read_to_string(dir.join(".claude/settings.json")).unwrap(),
        "{secret-token"
    );
}

#[test]
fn writes_through_a_symlink_and_keeps_the_first_backup() {
    let dir = scratch("link");
    std::fs::create_dir_all(dir.join(".claude")).unwrap();
    let real = dir.join("dotfiles.json");
    std::fs::write(&real, r#"{"model":"x"}"#).unwrap();
    let link = dir.join(".claude/settings.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    assert!(run(&dir, false, &[]).status.success());
    assert!(link.is_symlink());
    assert!(std::fs::read_to_string(&real).unwrap().contains(ENTRY));
    assert!(run(&dir, false, &["--remove"]).status.success());
    let bak = std::fs::read_to_string(dir.join(".claude/settings.json.lazytrack.bak")).unwrap();
    assert_eq!(bak, r#"{"model":"x"}"#);
}

#[test]
fn data_dir_outside_home_uses_double_slash() {
    let dir = scratch("abs");
    std::fs::create_dir_all(dir.join(".claude")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .args([
            "--db",
            dir.join("t.db").to_str().unwrap(),
            "setup",
            "claude",
        ])
        .env_clear()
        .env("HOME", dir.join("home"))
        .env("PATH", "/usr/bin:/bin")
        .env("XDG_DATA_HOME", "/srv/lt-data")
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("LAZYTRACK_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    // HOME has no ~/.claude here, so only the entry form is checked via the state line.
    assert!(out.status.success(), "{out:?}");
    std::fs::create_dir_all(dir.join("home/.claude")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .args([
            "--db",
            dir.join("t.db").to_str().unwrap(),
            "setup",
            "claude",
        ])
        .env_clear()
        .env("HOME", dir.join("home"))
        .env("PATH", "/usr/bin:/bin")
        .env("XDG_DATA_HOME", "/srv/lt-data")
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("LAZYTRACK_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = std::fs::read_to_string(dir.join("home/.claude/settings.json")).unwrap();
    assert!(text.contains("Read(//srv/lt-data/lazytrack/**)"), "{text}");
}
