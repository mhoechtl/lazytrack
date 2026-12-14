//! `lazytrack watch` against a fake Hyprland (Unix sockets in a temp
//! `XDG_RUNTIME_DIR`), and `lazytrack setup watcher` against a fake `systemctl`.
//! Never the live desktop.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use lazytrack::sensorlog::{self, Line, Parsed, RedactRule, Shape};
use lazytrack::watch::{self, RunOpts, Sources};

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lt-watch-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const FAKE_SYSTEMCTL: &str = r#"#!/bin/sh
echo "$*" >> "$FAKE_LOG"
case "$*" in
  *is-active*) [ -f "$FAKE_MARK" ]; exit $? ;;
  *enable*) touch "$FAKE_MARK" ;;
  *disable*) rm -f "$FAKE_MARK" ;;
esac
exit 0
"#;

fn setup(dir: &Path, args: &[&str]) -> std::process::Output {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let sc = bin.join("systemctl");
    std::fs::write(&sc, FAKE_SYSTEMCTL).unwrap();
    std::fs::set_permissions(&sc, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    Command::new(env!("CARGO_BIN_EXE_lazytrack"))
        .args([
            "--db",
            dir.join("t.db").to_str().unwrap(),
            "setup",
            "watcher",
        ])
        .args(args)
        .env("HOME", dir)
        .env("PATH", path)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("XDG_RUNTIME_DIR", dir.join("run"))
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("WAYLAND_DISPLAY")
        .env("LAZYTRACK_NO_UPDATE_CHECK", "1")
        .env("FAKE_LOG", dir.join("systemctl.log"))
        .env("FAKE_MARK", dir.join("enabled"))
        .output()
        .unwrap()
}

fn log(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("systemctl.log")).unwrap_or_default()
}

#[test]
fn setup_watcher_is_idempotent() {
    let dir = fresh_dir("setup");
    std::fs::create_dir_all(dir.join("run/hypr")).unwrap();
    let unit = dir.join("config/systemd/user/lazytrack-watch.service");

    let out = setup(&dir, &[]);
    assert!(out.status.success(), "{out:?}");
    let text = std::fs::read_to_string(&unit).unwrap();
    let exe = env!("CARGO_BIN_EXE_lazytrack");
    assert!(text.contains(&format!("ExecStart={exe} watch\n")), "{text}");
    assert!(text.contains("Restart=always"));
    assert!(log(&dir).contains("--user daemon-reload"));
    assert!(log(&dir).contains("--user enable --now lazytrack-watch.service"));

    std::fs::remove_file(dir.join("systemctl.log")).unwrap();
    let out = setup(&dir, &[]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "watcher: already set up\n"
    );
    assert!(!log(&dir).contains("enable"), "{}", log(&dir));

    std::fs::write(&unit, "old").unwrap();
    let out = setup(&dir, &[]);
    assert!(out.status.success());
    assert_eq!(
        std::fs::read_to_string(unit.with_extension("service.bak")).unwrap(),
        "old"
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains(".bak"));

    let out = setup(&dir, &["--remove"]);
    assert!(out.status.success());
    assert!(!unit.exists());
    assert!(log(&dir).contains("--user disable --now lazytrack-watch.service"));
}

#[test]
fn setup_watcher_skips_without_hyprland() {
    let dir = fresh_dir("setup-skip");
    let out = setup(&dir, &[]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("skipped"));
    assert!(
        !dir.join("config/systemd/user/lazytrack-watch.service")
            .exists()
    );
    assert_eq!(log(&dir), "");
}

/// A fake Hyprland instance `<runtime>/hypr/<sig>/`: the request socket answers every
/// `j/activewindow` with `seed`; each socket2 connection is handed to the test.
fn fake_instance(runtime: &Path, sig: &str, seed: &str) -> (PathBuf, Receiver<UnixStream>) {
    let dir = runtime.join("hypr").join(sig);
    std::fs::create_dir_all(&dir).unwrap();
    let req = UnixListener::bind(dir.join(".socket.sock")).unwrap();
    let seed = seed.to_owned();
    thread::spawn(move || {
        for mut c in req.incoming().flatten() {
            let mut buf = [0u8; 256];
            let n = c.read(&mut buf).unwrap_or(0);
            if &buf[..n] == b"j/activewindow" {
                let _ = c.write_all(seed.as_bytes());
            }
        }
    });
    let ev = UnixListener::bind(dir.join(".socket2.sock")).unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for c in ev.incoming().flatten() {
            if tx.send(c).is_err() {
                return;
            }
        }
    });
    (dir, rx)
}

fn seed_json(class: &str, title: &str) -> String {
    format!(
        r#"{{"address":"0x1","class":"{class}","title":"{title}","workspace":{{"id":1,"name":"1"}}}}"#
    )
}

static NO_IDLE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn record_notice(n: watch::Notice) {
    if n == watch::Notice::NoIdle {
        NO_IDLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

struct Running {
    sensors: PathBuf,
    stop: Sender<()>,
    handle: JoinHandle<watch::Result<()>>,
}

fn start(runtime: &Path, rules: &[RedactRule]) -> Running {
    let sensors = runtime.join("sensors");
    std::fs::create_dir_all(&sensors).unwrap();
    std::fs::write(
        sensors.join(sensorlog::REDACT_FILE),
        sensorlog::encode_redact(rules),
    )
    .unwrap();
    let (stop, rx) = mpsc::channel();
    let src = Sources {
        runtime_dir: runtime.to_path_buf(),
        wayland: false,
        sensors_dir: sensors.clone(),
        stop: rx,
        notice: record_notice,
    };
    let handle = thread::spawn(move || watch::run(src, RunOpts { keep_days: 30 }));
    Running {
        sensors,
        stop,
        handle,
    }
}

/// Stop the watcher; every line it wrote, once per id, in file order.
fn stop(r: Running) -> (Vec<Line>, String) {
    r.stop.send(()).unwrap();
    r.handle.join().unwrap().unwrap();
    let dir = r.sensors.join(watch::SENSOR);
    let mut raw = String::new();
    let mut lines: Vec<Line> = Vec::new();
    for f in sensorlog::list_day_files(&dir).unwrap() {
        let text = std::fs::read_to_string(&f.path).unwrap();
        for l in text.lines() {
            let Parsed::Ok(line) = sensorlog::parse(l.as_bytes()) else {
                panic!("bad line");
            };
            if !lines.iter().any(|x| x.id == line.id) {
                lines.push(line);
            }
        }
        raw.push_str(&text);
    }
    (lines, raw)
}

fn windows(lines: &[Line]) -> Vec<&Line> {
    lines.iter().filter(|l| l.stream == "window").collect()
}

fn title(l: &Line) -> &str {
    l.data
        .get("title")
        .and_then(|t| t.as_str())
        .unwrap_or("<none>")
}

fn send(s: &mut UnixStream, line: &str) {
    s.write_all(line.as_bytes()).unwrap();
    s.write_all(b"\n").unwrap();
}

const WAIT: Duration = Duration::from_secs(5);
const HOLD: Duration = Duration::from_millis(2000);

#[test]
fn harness_writes_debounced_focus() {
    let rt = fresh_dir("focus");
    let (_dir, conns) = fake_instance(&rt, "sig", &seed_json("a", "A"));
    let r = start(&rt, &[]);
    let mut s2 = conns.recv_timeout(WAIT).unwrap();
    thread::sleep(HOLD);
    send(&mut s2, "activewindowv2>>1");
    send(&mut s2, "activewindow>>b,B");
    let sent_b = jiff::Timestamp::now().as_millisecond();
    thread::sleep(HOLD);
    // A flicker shorter than the dwell writes nothing.
    send(&mut s2, "activewindow>>c,C");
    thread::sleep(Duration::from_millis(300));
    send(&mut s2, "activewindow>>a,A");
    thread::sleep(HOLD);
    let (lines, _) = stop(r);
    let got: Vec<&str> = windows(&lines).into_iter().map(title).collect();
    assert_eq!(got, ["A", "B", "A"]);
    let b = windows(&lines)[1];
    assert!(
        (b.ts_ms - sent_b).abs() < 300,
        "B starts when focused: {}",
        b.ts_ms - sent_b
    );
    assert_eq!(lines.first().unwrap().data["event"], "start");
    assert_eq!(lines.last().unwrap().data["event"], "stop");
    assert!(
        lines
            .iter()
            .all(|l| l.shape != Shape::Pulse || l.stream == "sensor")
    );
}

#[test]
fn harness_redacts_via_redact_toml() {
    let rt = fresh_dir("redact");
    let (_dir, conns) = fake_instance(&rt, "sig", &seed_json("bankapp", "my secret doc"));
    let rule = RedactRule {
        id: 7,
        kind: "title_regex".to_owned(),
        pattern: "SECRET".to_owned(),
        title_regex: None,
    };
    let r = start(&rt, &[rule]);
    let _s2 = conns.recv_timeout(WAIT).unwrap();
    thread::sleep(HOLD);
    let (lines, raw) = stop(r);
    let w = windows(&lines);
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].redact_rule, Some(7));
    assert!(w[0].data.is_empty());
    assert!(!raw.contains("secret") && !raw.contains("bankapp"));
}

#[test]
fn harness_reconnects_after_socket_drop() {
    let rt = fresh_dir("reconnect");
    let (sig1, conns1) = fake_instance(&rt, "sig1", &seed_json("a", "A"));
    let r = start(&rt, &[]);
    let s2 = conns1.recv_timeout(WAIT).unwrap();
    thread::sleep(HOLD);
    let (_sig2, conns2) = fake_instance(&rt, "sig2", &seed_json("c", "C"));
    std::fs::remove_file(sig1.join(".socket2.sock")).unwrap();
    drop(s2);
    let _s2 = conns2.recv_timeout(WAIT).unwrap();
    thread::sleep(HOLD);
    let (lines, _) = stop(r);
    let got: Vec<&str> = windows(&lines).into_iter().map(title).collect();
    assert_eq!(got, ["A", "C"]);
}

#[test]
fn harness_webapp_path_never_written() {
    let rt = fresh_dir("webapp");
    let (_dir, conns) = fake_instance(
        &rt,
        "sig",
        &seed_json("chrome-h.io__secret_path-Default", "T"),
    );
    let r = start(&rt, &[]);
    let mut s2 = conns.recv_timeout(WAIT).unwrap();
    thread::sleep(HOLD);
    send(&mut s2, "activewindow>>chrome-g.io__other_path-Profile_1,U");
    thread::sleep(HOLD);
    let (lines, raw) = stop(r);
    let w = windows(&lines);
    assert_eq!(w.len(), 2);
    assert_eq!(w[0].data["app"], watch::hypr::WEBAPP_CLASS);
    assert_eq!(w[0].data["domain"], "h.io");
    assert_eq!(w[1].data["domain"], "g.io");
    assert!(
        !raw.contains("secret_path") && !raw.contains("other_path"),
        "{raw}"
    );
}

#[test]
fn harness_without_wayland_reports_no_idle() {
    let rt = fresh_dir("noidle");
    let (_dir, conns) = fake_instance(&rt, "sig", &seed_json("a", "A"));
    let r = start(&rt, &[]);
    let _s2 = conns.recv_timeout(WAIT).unwrap();
    stop(r);
    assert!(NO_IDLE.load(std::sync::atomic::Ordering::Relaxed) > 0);
}
