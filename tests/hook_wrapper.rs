//! The plugin's POSIX `sh` hook wrapper (`claude-plugin/bin/lazytrack-hook`), run with a
//! fake `HOME` and a minimal `PATH` the way a desktop-launched Claude Code runs it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const WRAPPER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/claude-plugin/bin/lazytrack-hook"
);

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lt-wrapper-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A fake `lazytrack` that logs its name, args and stdin to `<home>/calls`, then
/// prints noise and exits with `rc`.
fn fake(home: &Path, at: &Path, rc: i32) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    let log = home.join("calls");
    std::fs::write(
        at,
        format!(
            "#!/bin/sh\necho \"{} $* v$LAZYTRACK_HOOK_VERSION\" >> '{}'\ncat >> '{}'\necho noise\necho err >&2\nexit {rc}\n",
            at.display(),
            log.display(),
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn run(home: &Path, path: &str, extra: &[(&str, &Path)], event: &str, input: &[u8]) -> Output {
    let mut c = Command::new("/bin/sh");
    c.arg(WRAPPER)
        .arg(event)
        .env_clear()
        .env("HOME", home)
        .env("XDG_STATE_HOME", home.join("state"))
        .env("PATH", path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in extra {
        c.env(k, v);
    }
    let mut child = c.spawn().unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn calls(home: &Path) -> String {
    let s = std::fs::read_to_string(home.join("calls")).unwrap_or_default();
    std::fs::remove_file(home.join("calls")).ok();
    s
}

/// Expected binary, `PATH`, extra env.
type Case<'a> = (&'a Path, &'a str, &'a [(&'a str, &'a Path)]);

#[test]
fn lookup_order_args_stdin_and_silence() {
    let home = fresh_dir("order");
    let pathdir = home.join("pathbin");
    let env_bin = home.join("envbin/lazytrack");
    let on_path = pathdir.join("lazytrack");
    let local = home.join(".local/bin/lazytrack");
    let cargo = home.join(".cargo/bin/lazytrack");
    for p in [&env_bin, &on_path, &local, &cargo] {
        fake(&home, p, 0);
    }
    let path = format!("{}:/usr/bin:/bin", pathdir.display());
    let env = [("LAZYTRACK_BIN", env_bin.as_path())];
    let order: [Case; 4] = [
        (&env_bin, &path, &env),
        (&on_path, &path, &[]),
        (&local, "/usr/bin:/bin", &[]),
        (&cargo, "", &[]),
    ];
    for (want, path, extra) in order {
        let out = run(&home, path, extra, "Stop", b"{\"x\":1}");
        assert!(out.status.success());
        assert_eq!(out.stdout, b"");
        assert_eq!(out.stderr, b"");
        assert_eq!(
            calls(&home),
            format!("{} event claude v1\n{{\"x\":1}}", want.display())
        );
        std::fs::remove_file(want).unwrap();
    }
    std::fs::remove_dir_all(&home).unwrap();
}

/// The fallback list ends with the system dirs; `LAZYTRACK_BIN` still wins over them.
#[test]
fn find_falls_back_to_system_dirs_after_home_dirs() {
    let lib = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/claude-plugin/bin/lazytrack-find.sh"
    );
    let s = std::fs::read_to_string(lib).unwrap();
    let pos = |needle: &str| s.find(needle).unwrap_or_else(|| panic!("{needle} missing"));
    assert!(pos("LAZYTRACK_BIN") < pos("command -v lazytrack"));
    assert!(pos("/.cargo/bin/lazytrack") < pos("/usr/local/bin/lazytrack"));
    assert!(pos("/usr/local/bin/lazytrack") < pos("/usr/bin/lazytrack"));
    let home = fresh_dir("sysfind");
    let out = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!(". '{lib}'; lazytrack_find"))
        .env_clear()
        .env("HOME", &home)
        .env("PATH", "")
        .env("LAZYTRACK_BIN", "/bin/sh")
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "/bin/sh\n");
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn failing_binary_exits_zero_and_leaves_a_marker() {
    let home = fresh_dir("fail");
    let failed = home.join("state/lazytrack/hook-failed");
    fake(&home, &home.join(".local/bin/lazytrack"), 0);
    let out = run(&home, "/usr/bin:/bin", &[], "UserPromptSubmit", b"{}");
    assert!(out.status.success());
    assert!(!failed.exists());
    fake(&home, &home.join(".local/bin/lazytrack"), 2);
    let out = run(&home, "/usr/bin:/bin", &[], "UserPromptSubmit", b"{}");
    assert!(out.status.success(), "exit 2 would block the prompt");
    assert_eq!(
        (out.stdout.as_slice(), out.stderr.as_slice()),
        (&b""[..], &b""[..])
    );
    let stamp = std::fs::read_to_string(&failed).unwrap();
    assert!(
        !stamp.trim().is_empty() && stamp.trim().bytes().all(|b| b.is_ascii_digit()),
        "{stamp:?}"
    );
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn missing_binary_drains_marks_and_notifies_once_a_day() {
    let home = fresh_dir("missing");
    let marker = home.join("state/lazytrack/hook-missing");
    let big = vec![b'x'; 1 << 20];
    let out = run(&home, "/usr/bin:/bin", &[], "Stop", &big);
    assert!(out.status.success());
    assert_eq!(out.stdout, b"", "only SessionStart may notify");
    let first = std::fs::read_to_string(&marker).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let out = run(&home, "/usr/bin:/bin", &[], "SessionStart", b"{}");
    assert!(out.status.success());
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap(),
        first,
        "first miss is kept"
    );
    let notice: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        notice["systemMessage"]
            .as_str()
            .unwrap()
            .contains("lazytrack")
    );
    let out = run(&home, "/usr/bin:/bin", &[], "SessionStart", b"{}");
    assert_eq!(out.stdout, b"", "one notice per day");
    assert_eq!(out.stderr, b"");
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_directory_as_lazytrack_bin_is_skipped() {
    let home = fresh_dir("bindir");
    let found = home.join(".local/bin/lazytrack");
    fake(&home, &found, 0);
    let out = run(
        &home,
        "/usr/bin:/bin",
        &[("LAZYTRACK_BIN", &home)],
        "Stop",
        b"{}",
    );
    assert!(out.status.success());
    assert!(calls(&home).starts_with(&found.display().to_string()));
    std::fs::remove_dir_all(&home).unwrap();
}

/// State dir is a plain file: no marker can be written. Still silent, exit 0, and no
/// notice repeated on every `SessionStart`.
#[test]
fn unwritable_state_dir_stays_silent() {
    let home = fresh_dir("nostate");
    std::fs::write(home.join("state"), "file").unwrap();
    for event in ["Stop", "SessionStart", "SessionStart"] {
        let out = run(&home, "/usr/bin:/bin", &[], event, b"{}");
        assert!(out.status.success());
        assert_eq!(out.stderr, b"", "{event}");
        assert_eq!(out.stdout, b"", "{event}");
    }
    fake(&home, &home.join(".local/bin/lazytrack"), 2);
    let out = run(&home, "/usr/bin:/bin", &[], "Stop", b"{}");
    assert!(out.status.success());
    assert_eq!(out.stderr, b"");
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn wrapper_hook_version_matches_the_binary() {
    let s = std::fs::read_to_string(WRAPPER).unwrap();
    assert!(
        s.contains(&format!(
            "LAZYTRACK_HOOK_VERSION={} ",
            lazytrack::features::claude::HOOK_VERSION
        )),
        "wrapper and claude::HOOK_VERSION differ"
    );
}

#[test]
fn symlinked_wrapper_drains_and_exits_zero() {
    let home = fresh_dir("link");
    let link = home.join("elsewhere/lazytrack-hook");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(WRAPPER, &link).unwrap();
    let mut child = Command::new("/bin/sh")
        .arg(&link)
        .arg("SessionStart")
        .env_clear()
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&vec![b'x'; 1 << 20])
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        (out.stdout.as_slice(), out.stderr.as_slice()),
        (&b""[..], &b""[..])
    );
    std::fs::remove_dir_all(&home).unwrap();
}
