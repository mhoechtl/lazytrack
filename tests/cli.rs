#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::{Command, Output};

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lt-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(dir: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .args(args)
        .env("HOME", dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .output()
        .unwrap()
}

#[test]
fn version_creates_nothing() {
    let dir = fresh_dir("version");
    let out = run(&dir, &["--version"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("lazytrack "));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn no_terminal_is_an_error_not_a_panic() {
    let dir = fresh_dir("notty");
    let out = run(&dir, &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("needs a terminal"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn help_names_lazytrack() {
    let dir = fresh_dir("help");
    let out = run(&dir, &["--help"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("Usage: lazytrack"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn bad_config_reports_key() {
    let dir = fresh_dir("badcfg");
    let cfg = dir.join("config").join("lazytrack");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("config.toml"), "nope = 1\n").unwrap();
    let out = run(&dir, &[]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("unknown config key: nope"), "stderr: {err}");
    std::fs::remove_dir_all(&dir).unwrap();
}

fn db_arg(dir: &std::path::Path) -> String {
    dir.join("t.db").to_string_lossy().into_owned()
}

#[test]
fn start_switch_stop_back_to_back() {
    use lazytrack::core::time::{Clock, SystemClock};
    let dir = fresh_dir("switch");
    let db = db_arg(&dir);
    for args in [&["start", "acme"][..], &["start", "internal"], &["stop"]] {
        let mut a = vec!["--db", db.as_str()];
        a.extend_from_slice(args);
        assert!(run(&dir, &a).status.success());
    }
    let conn = lazytrack::core::db::open(std::path::Path::new(&db)).unwrap();
    let ivs =
        lazytrack::features::tracking::service::history(conn.conn(), SystemClock.now()).unwrap();
    assert_eq!(ivs.len(), 2);
    assert_eq!(ivs[0].end, Some(ivs[1].start));
    assert!(ivs[1].end.is_some());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn start_without_history_fails() {
    let dir = fresh_dir("nohist");
    let db = db_arg(&dir);
    let out = run(&dir, &["--db", &db, "start"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("lazytrack start <topic>"), "stderr: {err}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn status_shows_running_and_stop_idle_is_ok() {
    let dir = fresh_dir("status");
    let db = db_arg(&dir);
    assert!(run(&dir, &["--db", &db, "stop"]).status.success());
    assert!(run(&dir, &["--db", &db, "start", "acme"]).status.success());
    let out = run(&dir, &["--db", &db, "status"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("acme"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn break_toggle_splits_timer() {
    use lazytrack::core::time::{Clock, SystemClock};
    use lazytrack::features::tracking::Slot;
    let dir = fresh_dir("break");
    let db = db_arg(&dir);
    for args in [&["start", "acme"][..], &["break"], &["break"], &["status"]] {
        let mut a = vec!["--db", db.as_str()];
        a.extend_from_slice(args);
        assert!(run(&dir, &a).status.success(), "{args:?}");
    }
    let conn = lazytrack::core::db::open(std::path::Path::new(&db)).unwrap();
    let ivs =
        lazytrack::features::tracking::service::history(conn.conn(), SystemClock.now()).unwrap();
    let what: Vec<bool> = ivs.iter().map(|i| i.what == Slot::Break).collect();
    assert_eq!(what, [false, true, false]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn report_csv_one_row_per_topic() {
    use lazytrack::core::time::{Clock, DEFAULT_DAY_CUTOFF, SystemClock, day_of};
    let dir = fresh_dir("report");
    let cfg = dir.join("config").join("lazytrack");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("config.toml"), "round_minutes = 0\n").unwrap();
    let db = db_arg(&dir);
    for args in [&["start", "acme"][..], &["start", "beta"], &["stop"]] {
        let mut a = vec!["--db", db.as_str()];
        a.extend_from_slice(args);
        assert!(run(&dir, &a).status.success());
    }
    let out = run(&dir, &["--db", &db, "report", "--format", "csv"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let csv = String::from_utf8_lossy(&out.stdout);
    let today = day_of(SystemClock.now(), DEFAULT_DAY_CUTOFF).0.to_string();
    assert!(
        csv.starts_with("day,topic,minutes,hours,description\n"),
        "{csv}"
    );
    // Attribution works in whole seconds, so these sub-second spans may be empty;
    // a topic never gets more than one row.
    for topic in ["acme", "beta"] {
        let prefix = format!("{today},{topic},");
        assert!(
            csv.lines().filter(|l| l.starts_with(&prefix)).count() <= 1,
            "{csv}"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn rules_edit_with_closed_stdin_applies_nothing() {
    let dir = fresh_dir("rules-eof");
    let db = dir.join("t.db");
    let out = Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .args(["--db", db.to_str().unwrap(), "rules", "edit"])
        .env("HOME", &dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env_remove("VISUAL")
        .env(
            "EDITOR",
            r#"printf '[[rule]]\nkind = "cwd"\npattern = "~/x"\nredact = true\n' >>"#,
        )
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let c = rusqlite::Connection::open(&db).unwrap();
    let n: i64 = c
        .query_row("SELECT count(*) FROM rules", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0, "{}", String::from_utf8_lossy(&out.stdout));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `rules edit` with `$EDITOR` set to `editor_script` (a `sh` script that gets the file
/// as `$1`), the temp file kept inside `dir`, and `stdin` piped in.
fn rules_edit(dir: &std::path::Path, editor_script: &str, stdin: &str) -> Output {
    use std::io::Write;
    let script = dir.join("editor.sh");
    std::fs::write(&script, editor_script).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .args(["--db", dir.join("t.db").to_str().unwrap(), "rules", "edit"])
        .env("HOME", dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("VISUAL")
        .env("EDITOR", format!("sh {}", script.display()))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// Issue #7: reopened with an error, the user quits without fixing it. The text is
/// kept in the fixed draft file and the command fails instead of saying "no changes".
#[test]
fn rules_edit_quit_after_error_keeps_text_and_fails() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fresh_dir("rules-discard");
    let out = rules_edit(
        &dir,
        r#"[ -e "$HOME/once" ] || { touch "$HOME/once"; printf '[[rule]]\nkind = "path"\npattern = "/x"\nredact = true\n' >> "$1"; }"#,
        "",
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stdout}{stderr}");
    assert!(!stdout.contains("no changes"), "{stdout}");
    assert!(
        stderr.contains("edit discarded: 1 errors not fixed"),
        "{stderr}"
    );
    let draft = dir.join("state").join("lazytrack").join("rules-draft.toml");
    assert!(stderr.contains(draft.to_str().unwrap()), "{stderr}");
    let meta = std::fs::metadata(&draft).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert!(
        std::fs::read_to_string(&draft)
            .unwrap()
            .contains(r#"kind = "path""#)
    );
    let left: Vec<_> = std::fs::read_dir(dir.join("data").join("lazytrack"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("rules-"))
        .collect();
    assert!(left.is_empty(), "temp file left behind");
    let c = rusqlite::Connection::open(dir.join("t.db")).unwrap();
    let n: i64 = c
        .query_row("SELECT count(*) FROM rules", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The editor fails on the round that shows an error: the text is still kept in the
/// draft file and the command fails.
#[test]
fn rules_edit_editor_fails_after_error_keeps_text() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fresh_dir("rules-editor-fails");
    let out = rules_edit(
        &dir,
        r#"[ -e "$HOME/once" ] && exit 1; touch "$HOME/once"; printf '[[rule]]\nkind = "path"\npattern = "/x"\nredact = true\n' >> "$1""#,
        "",
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stdout}{stderr}");
    let draft = dir.join("state").join("lazytrack").join("rules-draft.toml");
    assert!(stderr.contains(draft.to_str().unwrap()), "{stderr}");
    let meta = std::fs::metadata(&draft).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert!(
        std::fs::read_to_string(&draft)
            .unwrap()
            .contains(r#"kind = "path""#)
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Issue #7 repro: a rule naming a topic the DB does not know creates it on apply and
/// lists it in the confirm diff.
#[test]
fn rules_edit_creates_topic() {
    let dir = fresh_dir("rules-topic");
    let out = rules_edit(
        &dir,
        r#"[ -e "$HOME/once" ] || { touch "$HOME/once"; printf '[[rule]]\nkind = "cwd"\npattern = "~/work/foo"\ntopic = "foo"\n' >> "$1"; }"#,
        "\n",
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("  + topic foo"), "{stdout}");
    assert!(stdout.contains("rules saved"), "{stdout}");
    let c = rusqlite::Connection::open(dir.join("t.db")).unwrap();
    let n: i64 = c
        .query_row(
            "SELECT count(*) FROM rules JOIN topics ON topics.id = rules.topic_id \
             WHERE topics.name = 'foo'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A DB from a dev build before v0.2.0.
fn prerelease_db(path: &std::path::Path) {
    let c = rusqlite::Connection::open(path).unwrap();
    c.execute_batch(
        "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, name TEXT NOT NULL);
         INSERT INTO schema_migrations VALUES (1, 'events');
         CREATE TABLE rules(id INTEGER PRIMARY KEY, kind TEXT, pattern TEXT, redact INTEGER);",
    )
    .unwrap();
}

#[test]
fn prerelease_db_refused_with_one_line_and_left_unchanged() {
    let dir = fresh_dir("prerelease");
    let db = dir.join("old.db");
    prerelease_db(&db);
    let before = std::fs::read(&db).unwrap();
    let out = run(&dir, &["--db", db.to_str().unwrap(), "status"]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(err.lines().count(), 1, "stderr: {err}");
    assert!(err.starts_with("lazytrack: "), "stderr: {err}");
    assert!(
        err.contains("old.db") && err.contains("pre-release"),
        "stderr: {err}"
    );
    assert_eq!(std::fs::read(&db).unwrap(), before);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn hook_on_prerelease_db_is_quiet() {
    let dir = fresh_dir("prerelease-hook");
    let db = dir.join("old.db");
    prerelease_db(&db);
    let before = std::fs::read(&db).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .args(["--db", db.to_str().unwrap(), "event", "claude"])
        .env("HOME", &dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(br#"{"hook_event_name":"Stop","session_id":"s","cwd":"/tmp"}"#)
            .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(out.stderr.is_empty() && out.stdout.is_empty());
    assert_eq!(std::fs::read(&db).unwrap(), before);
    std::fs::remove_dir_all(&dir).unwrap();
}

fn run_with_stdin(dir: &std::path::Path, args: &[&str], stdin: &str) -> Output {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .args(args)
        .env("HOME", dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// Ticket 26: rename shows in the report; a name taken by another topic merges only
/// after `y`.
#[test]
fn topic_rename_and_merge_on_yes() {
    let dir = fresh_dir("rename");
    std::fs::create_dir_all(dir.join("config/lazytrack")).unwrap();
    // A cutoff ~12h away keeps the test off the day boundary.
    let ts = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(12);
    let t = jiff::tz::TimeZone::system().to_offset(ts).to_datetime(ts);
    std::fs::write(
        dir.join("config/lazytrack/config.toml"),
        format!("day_cutoff = \"{:02}:{:02}\"\n", t.hour(), t.minute()),
    )
    .unwrap();
    // Blocks need whole seconds to show up in a report.
    let wait = || std::thread::sleep(std::time::Duration::from_millis(1100));
    run(&dir, &["start", "acme"]);
    wait();
    run(&dir, &["start", "b"]);
    wait();
    run(&dir, &["stop"]);
    let out = run(&dir, &["topic", "rename", "acme", "Acme Corp"]);
    assert!(out.status.success());
    let report = |dir| {
        String::from_utf8_lossy(&run(dir, &["report", "--format", "csv"]).stdout).into_owned()
    };
    let r = report(&dir);
    assert!(r.contains(",Acme Corp,") && r.contains(",b,"), "{r}");
    let out = run_with_stdin(&dir, &["topic", "rename", "b", "acme corp"], "\n");
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("cannot be undone"));
    assert_eq!(report(&dir), r);
    let out = run_with_stdin(&dir, &["topic", "rename", "b", "acme corp"], "");
    assert!(
        !out.status.success(),
        "no answer must not look like success"
    );
    assert_eq!(report(&dir), r);
    run_with_stdin(&dir, &["topic", "rename", "b", "acme corp"], "y\n");
    let r = report(&dir);
    assert!(r.contains(",acme corp,") && !r.contains(",b,"), "{r}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Run `lazytrack watch` against temp dirs only (no Hyprland socket there) until the old
/// day file `date` is gone or a few seconds pass; returns whether it was removed and
/// the stderr.
fn watch_prunes(name: &str, config: Option<&str>, date: &str) -> (bool, String) {
    use std::process::Stdio;
    let dir = fresh_dir(name);
    let runtime = dir.join("run");
    let sensor = dir.join("data/lazytrack/sensors/hyprland");
    std::fs::create_dir_all(&runtime).unwrap();
    std::fs::create_dir_all(&sensor).unwrap();
    if let Some(text) = config {
        let cfg = dir.join("config/lazytrack");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(cfg.join("config.toml"), text).unwrap();
    }
    let file = sensor.join(format!("{date}.jsonl"));
    std::fs::write(&file, b"x\n").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .arg("watch")
        .env("HOME", &dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("XDG_RUNTIME_DIR", &runtime)
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("WAYLAND_DISPLAY")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut gone = false;
    for _ in 0..60 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if !file.exists() {
            gone = true;
            break;
        }
    }
    let _ = child.kill();
    let out = child.wait_with_output().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    (gone, String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn watch_starts_with_broken_config() {
    // Default retention (30 days) applies: a 2020 file goes. The broken config text
    // never reaches stderr, which holds the config line and the idle notice only.
    let (gone, err) = watch_prunes("watchbad", Some("secret-text = [\n"), "2020-01-01");
    assert!(gone, "default cap pruned the old file; stderr: {err}");
    assert_eq!(err.matches("config not readable").count(), 1, "{err}");
    assert!(!err.contains("secret-text"), "{err}");
    assert!(
        err.lines().all(|l| l.starts_with("lazytrack watch:")),
        "{err}"
    );
}

/// `lazytrack ARGS` on a pseudo-terminal (`script`), stdout and stderr merged into the
/// terminal unless the command redirects them. Returns what `script` captured.
fn run_pty(dir: &std::path::Path, args: &str) -> Output {
    Command::new("script")
        .args([
            "-qec",
            &format!("{} {args}", env!("CARGO_BIN_EXE_lazytrack")),
            "/dev/null",
        ])
        .env("HOME", dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

/// A temp home with a database and a `~/.claude` without a deny rule, so the doctor
/// checks hold one warning for `status --line` to print.
fn home_with_warning(name: &str) -> PathBuf {
    let dir = fresh_dir(name);
    assert!(run(&dir, &["start", "work"]).status.success());
    std::fs::create_dir_all(dir.join(".claude")).unwrap();
    dir
}

#[test]
fn status_line_prints_once() {
    let dir = home_with_warning("line-once");
    let first = run_pty(&dir, "status --line");
    assert!(first.status.success());
    let text = String::from_utf8_lossy(&first.stdout);
    assert_eq!(text.lines().count(), 1, "{text:?}");
    assert!(text.starts_with("lazytrack: "), "{text:?}");
    let second = run_pty(&dir, "status --line");
    assert!(second.status.success());
    assert!(second.stdout.is_empty(), "{:?}", second.stdout);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn status_line_silent_without_tty() {
    let dir = home_with_warning("line-notty");
    let out = run(&dir, &["status", "--line"]);
    assert!(out.status.success());
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
    assert!(!dir.join("state/lazytrack/status-line").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn status_line_silent_on_corrupt_db() {
    let dir = fresh_dir("line-corrupt");
    let db = dir.join("garbage.db");
    std::fs::write(&db, vec![0xA5u8; 8192]).unwrap();
    let err = dir.join("err.txt");
    let out = run_pty(
        &dir,
        &format!("--db {} status --line 2>{}", db.display(), err.display()),
    );
    assert!(out.status.success());
    assert!(out.stdout.is_empty(), "{:?}", out.stdout);
    assert_eq!(std::fs::read(&err).unwrap(), [] as [u8; 0]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn status_line_silent_on_missing_db() {
    let dir = fresh_dir("line-missing");
    let out = run_pty(&dir, "status --line");
    assert!(out.status.success());
    assert!(out.stdout.is_empty(), "{:?}", out.stdout);
    assert!(!dir.join("data").exists(), "nothing created");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn retention_runs_once_per_day_not_on_event() {
    use lazytrack::core::time::{Clock, SystemClock, day_of};
    let dir = fresh_dir("retention-daily");
    // Creates and migrates the database (this is itself a non-hook command; its daily
    // run finds nothing due), then the marker is removed so the next command may run.
    assert!(run(&dir, &["status"]).status.success());
    let marker = dir.join("state/lazytrack/retention-run");
    assert!(marker.exists(), "status wrote the daily marker");
    std::fs::remove_file(&marker).unwrap();
    let now = SystemClock.now();
    let old =
        jiff::Timestamp::from_millisecond(now.utc.as_millisecond() - 40 * 86_400_000).unwrap();
    let day = day_of(
        lazytrack::core::time::Instant {
            utc: old,
            offset: now.offset,
        },
        lazytrack::core::time::DEFAULT_DAY_CUTOFF,
    );
    let db = dir.join("data/lazytrack/lazytrack.db");
    let c = rusqlite::Connection::open(&db).unwrap();
    c.execute("INSERT INTO batches(created_at_ts) VALUES (1)", [])
        .unwrap();
    let batch = c.last_insert_rowid();
    c.execute(
        "INSERT INTO days(day, locked_at_ts, clean_json, batch_id) VALUES (?1, ?2, '{}', ?3)",
        rusqlite::params![
            day.0.to_string(),
            now.utc.as_millisecond() - 31 * 86_400_000,
            batch
        ],
    )
    .unwrap();
    c.execute(
        "INSERT INTO events(ts, utc_offset, source, kind, data_json, dedup, ext_id) \
         VALUES (?1, 0, 'sensor:hyprland', 'window', '{\"app\":\"x\",\"title\":\"secret\"}', ?2, 'e')",
        rusqlite::params![
            old.as_millisecond(),
            lazytrack::core::hash::event_dedup("sensor:hyprland", "window", "e")
        ],
    )
    .unwrap();
    let expired = || -> i64 {
        c.query_row(
            "SELECT count(*) FROM days WHERE expired_at_ts IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let hook = run_with_stdin(&dir, &["event", "claude"], "");
    assert!(hook.status.success());
    assert_eq!(expired(), 0, "event never expires");
    assert!(!marker.exists());
    assert!(run(&dir, &["status"]).status.success());
    assert_eq!(expired(), 1, "status expires");
    let left: i64 = c
        .query_row(
            "SELECT count(*) FROM events WHERE data_json LIKE '%secret%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
    assert!(marker.exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn status_line_silent_on_locked_db() {
    let dir = home_with_warning("line-locked");
    let db = dir.join("data/lazytrack/lazytrack.db");
    let c = rusqlite::Connection::open(&db).unwrap();
    c.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE")
        .unwrap();
    let err = dir.join("err.txt");
    let start = std::time::Instant::now();
    let out = run_pty(&dir, &format!("status --line 2>{}", err.display()));
    assert!(out.status.success());
    assert!(out.stdout.is_empty(), "{:?}", out.stdout);
    assert_eq!(std::fs::read(&err).unwrap(), [] as [u8; 0]);
    assert!(start.elapsed() < std::time::Duration::from_secs(1));
    drop(c);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Two 30 minute timer spans on `date` (a fixed past day) with a 20 minute gap between.
fn seed_gap_day(dir: &std::path::Path, db: &str, date: &str, first: bool) {
    if first {
        assert!(run(dir, &["--db", db, "start", "acme"]).status.success());
        assert!(run(dir, &["--db", db, "stop"]).status.success());
    }
    let day: jiff::civil::Date = date.parse().unwrap();
    let ms = |h: i8, m: i8| {
        jiff::tz::Offset::UTC
            .to_timestamp(day.at(h, m, 0, 0))
            .unwrap()
            .as_millisecond()
    };
    let conn = lazytrack::core::db::open(std::path::Path::new(db)).unwrap();
    let topic: i64 = conn
        .conn()
        .query_row("SELECT id FROM topics LIMIT 1", [], |r| r.get(0))
        .unwrap();
    for (ts, kind, t) in [
        (ms(12, 0), "start", Some(topic)),
        (ms(12, 30), "stop", None),
        (ms(12, 50), "start", Some(topic)),
        (ms(13, 20), "stop", None),
    ] {
        conn.conn()
            .execute(
                "INSERT INTO manual_events(ts, utc_offset, kind, topic_id, created_at_ts) \
                 VALUES (?1, 0, ?2, ?3, ?1)",
                (ts, kind, t),
            )
            .unwrap();
    }
}

fn locked_count(db: &str) -> i64 {
    let conn = lazytrack::core::db::open(std::path::Path::new(db)).unwrap();
    conn.conn()
        .query_row("SELECT count(*) FROM days", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn tidy_json_has_no_raw_titles() {
    let dir = fresh_dir("tidy-json");
    let db = db_arg(&dir);
    let repo = dir.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(
        repo.join(".git/HEAD"),
        "ref: refs/heads/feat/ABC-123-secret-branch\n",
    )
    .unwrap();
    let cwd = repo.to_str().unwrap();
    let transcript = dir.join("t.jsonl");
    let turn_ts = "2026-03-09T12:00:00Z";
    std::fs::write(
        &transcript,
        format!(
            "{{\"type\":\"ai-title\",\"aiTitle\":\"SECRET-TITLE\"}}\n\
             {{\"type\":\"system\",\"subtype\":\"turn_duration\",\"durationMs\":240000,\"timestamp\":\"{turn_ts}\"}}\n"
        ),
    )
    .unwrap();
    let t = transcript.to_str().unwrap();
    for kind in ["UserPromptSubmit", "Stop"] {
        let out = run_with_stdin(
            &dir,
            &["--db", &db, "event", "claude"],
            &format!(
                r#"{{"session_id":"s1","cwd":"{cwd}","hook_event_name":"{kind}","transcript_path":"{t}"}}"#
            ),
        );
        assert!(out.status.success());
    }
    let out = run(&dir, &["--db", &db, "tidy", "--json", "2026-03-09"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(parsed.is_array(), "{text}");
    assert!(!text.contains("SECRET-TITLE") && !text.contains("secret-branch"));
    // Only the derived branch note (D38) shows, never the branch.
    assert!(text.contains("ABC-123"), "{text}");
    let table = run(&dir, &["--db", &db, "tidy", "2026-03-09"]);
    let table = String::from_utf8_lossy(&table.stdout);
    assert!(!table.contains("SECRET-TITLE") && !table.contains("secret-branch"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn tidy_does_not_lock() {
    let dir = fresh_dir("tidy-nolock");
    let db = db_arg(&dir);
    seed_gap_day(&dir, &db, "2026-03-09", true);
    let out = run(&dir, &["--db", &db, "tidy", "2026-03-09"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("acme") && text.contains("gap"), "{text}");
    assert_eq!(locked_count(&db), 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn lock_week_locks_days_with_gaps_as_leave() {
    let dir = fresh_dir("lock-week");
    let db = db_arg(&dir);
    let days = ["2026-03-09", "2026-03-10"];
    seed_gap_day(&dir, &db, days[0], true);
    seed_gap_day(&dir, &db, days[1], false);
    for day in days {
        let out = run(&dir, &["--db", &db, "lock", day]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("{day} locked\n")
        );
    }
    assert_eq!(locked_count(&db), 2);
    for day in days {
        // The frozen day keeps its gap.
        let json = run(&dir, &["--db", &db, "tidy", "--json", day]);
        assert!(String::from_utf8_lossy(&json.stdout).contains("\"Gap\""));
        // Locking again is not a failure.
        let again = run(&dir, &["--db", &db, "lock", day]);
        assert!(again.status.success());
        assert_eq!(
            String::from_utf8_lossy(&again.stdout),
            format!("{day} already locked\n")
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `lazytrack blocked` into a pipe (an agent's shell) prints ids and hit counts, never
/// the patterns the user marked as most private.
#[test]
fn blocked_into_a_pipe_hides_patterns() {
    let dir = fresh_dir("blocked-pipe");
    let db = dir.join("t.db");
    let db_arg = db.to_str().unwrap();
    assert!(run(&dir, &["--db", db_arg, "status"]).status.success());
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO rules(kind, pattern, redact, non_work, created_at_ts, confirmed_at_ts)
             VALUES ('domain', 'bank.example', 1, 1, 0, 0)",
            [],
        )
        .unwrap();
    let out = run(&dir, &["--db", db_arg, "blocked"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(!stdout.contains("bank"), "{stdout}");
    assert!(stdout.contains("0 hits"), "{stdout}");
    std::fs::remove_dir_all(&dir).unwrap();
}
