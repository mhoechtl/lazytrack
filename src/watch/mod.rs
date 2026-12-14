//! `lazytrack watch`: the Hyprland sensor. Writes through `crate::sensorlog` only and
//! never opens the database (`tests/boundaries.rs`).
//!
//! Threads (socket2 reader, Wayland idle, a 60 s tick, the stop trigger) send [`Msg`]s
//! into one channel; the writer loop turns each into lines with the pure [`step`] and
//! appends them through a [`Writer`].

pub mod clock;
pub mod cmd;
pub mod focus;
pub mod hypr;
mod idle;
mod socket;

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

use serde_json::{Map, Value};

use crate::sensorlog::{
    self, CONTRACT, Line, Manifest, REDACT_FILE, Redactor, Shape, WindowSubject, Writer,
};
use clock::Drift;
use focus::{Focus, MIN_DWELL_MS, Window};
use hypr::{HyprEvent, Seed};
pub use idle::IDLE_MS;

/// Sensor dir name under `sensors/`.
pub const SENSOR: &str = "hyprland";
/// Liveness pulse and suspend check interval.
pub const PULSE_S: u32 = 60;

/// Where the watcher reads from and writes to. `cmd` fills it from the environment;
/// tests point it at temp dirs with fake sockets.
pub struct Sources {
    /// `$XDG_RUNTIME_DIR`; Hyprland instances live under `hypr/`.
    pub runtime_dir: PathBuf,
    /// Subscribe to input idle on the Wayland display.
    pub wayland: bool,
    /// The `sensors` dir; this sensor writes to `sensors/hyprland/`.
    pub sensors_dir: PathBuf,
    /// One message (or the sender dropping) stops the watcher cleanly.
    pub stop: Receiver<()>,
    /// Called for conditions worth one stderr line that do not stop the watcher.
    pub notice: fn(Notice),
}

/// Settings the caller passes in; `watch` imports no config, so no default lives here.
#[derive(Debug, Clone, Copy)]
pub struct RunOpts {
    /// Day files older than this many UTC days are deleted, ingested or not.
    pub keep_days: u32,
}

/// Delete this sensor's day files older than `keep_days` (a file dated `today - keep_days`
/// stays), whether ingested or not, and return how many went. Only
/// `sensorlog::{list_day_files, remove_day}` run, and neither takes the writer lock, so
/// this is safe while the [`Writer`] holds it. `remove_day` itself never removes today's.
pub fn prune_old(
    sensor_dir: &std::path::Path,
    today: jiff::civil::Date,
    keep_days: u32,
) -> sensorlog::Result<usize> {
    let Ok(keep) = jiff::Span::new().try_days(i64::from(keep_days)) else {
        return Ok(0);
    };
    let Ok(limit) = today.checked_sub(keep) else {
        return Ok(0);
    };
    let mut removed = 0;
    for f in sensorlog::list_day_files(sensor_dir)? {
        if f.date < limit && sensorlog::remove_day(sensor_dir, f.date, today)? {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Non-fatal conditions reported through [`Sources::notice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// No Wayland idle notifier: no `afk` stream this run.
    NoIdle,
}

/// Why the watcher stopped with an error.
#[derive(Debug)]
pub enum Error {
    Log(sensorlog::Error),
    /// The Wayland connection broke after start (compositor restart).
    WaylandLost,
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Log(e) => e.fmt(f),
            Error::WaylandLost => write!(f, "Wayland connection lost"),
        }
    }
}

impl std::error::Error for Error {}

impl From<sensorlog::Error> for Error {
    fn from(e: sensorlog::Error) -> Self {
        Error::Log(e)
    }
}

/// Input of the writer loop. Times are wall-clock UTC ms.
#[derive(Debug)]
pub enum Msg {
    Hypr(HyprEvent, i64),
    Seed(Seed, i64),
    Idled(i64),
    Resumed(i64),
    WaylandLost(i64),
    Tick {
        wall_ms: i64,
        mono_ms: i64,
    },
    /// A focus deadline passed.
    Poll(i64),
    Stop(i64),
}

/// How the loop ends after a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Stopped,
    WaylandLost,
}

/// Lines to append (ids left empty; the loop assigns them) and what to do next.
#[derive(Debug, Default)]
pub struct Out {
    pub lines: Vec<Line>,
    /// Ask Hyprland for the focused window again (after a suspend).
    pub reseed: bool,
    pub exit: Option<Exit>,
}

/// Everything [`step`] remembers between messages.
pub struct LoopState {
    focus: Focus,
    drift: Drift,
    boot: String,
    tz: jiff::tz::TimeZone,
}

impl LoopState {
    #[must_use]
    pub fn new(boot: String, tz: jiff::tz::TimeZone, wall_ms: i64, mono_ms: i64) -> LoopState {
        LoopState {
            focus: Focus::default(),
            drift: Drift::new(wall_ms, mono_ms),
            boot,
            tz,
        }
    }

    fn line(&self, ts_ms: i64, shape: Shape, stream: &str, data: Map<String, Value>) -> Line {
        let off_s =
            jiff::Timestamp::from_millisecond(ts_ms).map_or(0, |t| self.tz.to_offset(t).seconds());
        Line {
            v: CONTRACT,
            id: String::new(),
            ts_ms,
            off_s,
            shape,
            stream: stream.to_owned(),
            dur_ms: None,
            data,
            boot: self.boot.clone(),
            redact_rule: None,
        }
    }

    fn sensor_point(&self, ts_ms: i64, event: &str) -> Line {
        self.line(ts_ms, Shape::Point, "sensor", obj([("event", event)]))
    }

    fn window_line(&self, start_ms: i64, w: &Window, redactor: &Redactor) -> Line {
        let subject = WindowSubject {
            app: &w.class,
            title: &w.title,
            domain: w.domain.as_deref(),
        };
        if let Some(rule) = redactor.check(&subject) {
            // D9: the class goes too.
            let mut l = self.line(start_ms, Shape::State, "window", Map::new());
            l.redact_rule = Some(rule);
            return l;
        }
        let mut data = obj([("app", w.class.as_str()), ("title", w.title.as_str())]);
        if let Some(d) = &w.domain {
            data.insert("domain".to_owned(), Value::from(d.as_str()));
        }
        if let Some(ws) = &w.workspace {
            data.insert("workspace".to_owned(), Value::from(ws.as_str()));
        }
        self.line(start_ms, Shape::State, "window", data)
    }
}

fn obj<const N: usize>(pairs: [(&str, &str); N]) -> Map<String, Value> {
    pairs
        .into_iter()
        .map(|(k, v)| (k.to_owned(), Value::from(v)))
        .collect()
}

/// Handle one message. Pure: no IO, times come in the message. Every window passes
/// `redactor` before it becomes a line.
pub fn step(st: &mut LoopState, msg: Msg, redactor: &Redactor) -> Out {
    let mut out = Out::default();
    let now = match msg {
        Msg::Hypr(e, now) => {
            st.focus.on_event(e, now);
            now
        }
        Msg::Seed(s, now) => {
            st.focus.seed(s, now);
            now
        }
        Msg::Poll(now) => now,
        Msg::Idled(now) => {
            let l = st.line(now - IDLE_MS, Shape::State, "afk", obj([("status", "afk")]));
            out.lines.push(l);
            return out;
        }
        Msg::Resumed(now) => {
            let l = st.line(now, Shape::State, "afk", obj([("status", "not-afk")]));
            out.lines.push(l);
            return out;
        }
        Msg::Tick { wall_ms, mono_ms } => {
            if let Some((start, dur)) = st.drift.tick(wall_ms, mono_ms) {
                let mut l = st.line(start, Shape::Span, "sleep", Map::new());
                l.dur_ms = Some(dur);
                out.lines.push(l);
                st.focus.forget_committed();
                out.reseed = true;
            }
            out.lines
                .push(st.line(wall_ms, Shape::Pulse, "sensor", Map::new()));
            return out;
        }
        Msg::WaylandLost(now) => {
            out.lines.push(st.sensor_point(now, "stop"));
            out.exit = Some(Exit::WaylandLost);
            return out;
        }
        Msg::Stop(now) => {
            out.lines.push(st.sensor_point(now, "stop"));
            out.exit = Some(Exit::Stopped);
            return out;
        }
    };
    if let Some((start, w)) = st.focus.poll(now) {
        out.lines.push(st.window_line(start, &w, redactor));
    }
    out
}

/// Wall-clock now in UTC ms.
#[must_use]
pub fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn manifest() -> Manifest {
    let streams = [
        ("window", "state"),
        ("afk", "state"),
        ("sleep", "span"),
        ("sensor", "point"),
    ];
    Manifest {
        contract: CONTRACT,
        sensor: SENSOR.to_owned(),
        writer: "lazytrack watch".to_owned(),
        writer_version: env!("CARGO_PKG_VERSION").to_owned(),
        pulse_s: PULSE_S,
        min_dwell_ms: u32::try_from(MIN_DWELL_MS).unwrap_or(u32::MAX),
        streams: streams
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map_or_else(|_| String::new(), |s| s.trim().to_owned())
}

/// Lowers the flag when the loop ends, so helper threads stop reconnecting.
struct Running(Arc<AtomicBool>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// Run the watcher until `sources.stop` fires (Ok) or the Wayland connection breaks.
/// Another writer on the sensor dir gives [`sensorlog::Error::AlreadyRunning`] before
/// anything is written. Old day files are pruned per [`RunOpts`] on start and once per
/// UTC day; a failed prune is skipped, never fatal.
pub fn run(sources: Sources, opts: RunOpts) -> Result<()> {
    let start = std::time::Instant::now();
    let dir = sources.sensors_dir.join(SENSOR);
    let redact_path = sources.sensors_dir.join(REDACT_FILE);
    let mut writer = Writer::open(&dir, &manifest(), now_ms())?;
    let mut pruned_on = prune_today(&dir, opts, None);
    let running = Running(Arc::new(AtomicBool::new(true)));
    let (tx, rx) = mpsc::channel::<Msg>();

    if sources.wayland {
        match idle::connect(tx.clone()) {
            Some(idle) => {
                std::thread::spawn(move || idle.run());
            }
            None => (sources.notice)(Notice::NoIdle),
        }
    } else {
        (sources.notice)(Notice::NoIdle);
    }
    {
        let tx = tx.clone();
        let runtime = sources.runtime_dir.clone();
        let flag = Arc::clone(&running.0);
        std::thread::spawn(move || socket::read_events(&runtime, &tx, &flag));
    }
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(u64::from(PULSE_S)));
                let mono_ms = i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
                if tx
                    .send(Msg::Tick {
                        wall_ms: now_ms(),
                        mono_ms,
                    })
                    .is_err()
                {
                    return;
                }
            }
        });
    }
    {
        let tx = tx.clone();
        let stop = sources.stop;
        std::thread::spawn(move || {
            let _ = stop.recv();
            let _ = tx.send(Msg::Stop(now_ms()));
        });
    }
    drop(tx);

    let mut st = LoopState::new(boot_id(), jiff::tz::TimeZone::system(), now_ms(), 0);
    let mut redactor = Redactor::load(&redact_path);
    let first = st.sensor_point(now_ms(), "start");
    write_lines(&mut writer, vec![first])?;
    loop {
        let msg = match st.focus.next_deadline() {
            Some(due) => {
                let wait = u64::try_from(due - now_ms()).unwrap_or(0);
                match rx.recv_timeout(Duration::from_millis(wait)) {
                    Ok(m) => m,
                    Err(RecvTimeoutError::Timeout) => Msg::Poll(now_ms()),
                    Err(RecvTimeoutError::Disconnected) => Msg::Stop(now_ms()),
                }
            }
            None => rx.recv().unwrap_or_else(|_| Msg::Stop(now_ms())),
        };
        let tick = matches!(msg, Msg::Tick { .. });
        if tick {
            pruned_on = prune_today(&dir, opts, pruned_on);
        }
        // Before each possible window write and each pulse (contract S6).
        if tick || matches!(msg, Msg::Hypr(..) | Msg::Seed(..) | Msg::Poll(_)) {
            redactor.reload_if_changed(&redact_path);
        }
        let out = step(&mut st, msg, &redactor);
        write_lines(&mut writer, out.lines)?;
        if out.reseed
            && let Some(seed) = socket::seed_now(&sources.runtime_dir)
        {
            let again = step(&mut st, Msg::Seed(seed, now_ms()), &redactor);
            write_lines(&mut writer, again.lines)?;
        }
        if tick || out.exit.is_some() {
            writer.sync()?;
        }
        match out.exit {
            Some(Exit::Stopped) => return Ok(()),
            Some(Exit::WaylandLost) => return Err(Error::WaylandLost),
            None => {}
        }
    }
}

/// Prune once per UTC date: `done` is the date of the last prune. Returns the date now
/// pruned for (`done` itself when it already was today).
fn prune_today(
    dir: &std::path::Path,
    opts: RunOpts,
    done: Option<jiff::civil::Date>,
) -> Option<jiff::civil::Date> {
    let today = sensorlog::utc_date(jiff::Timestamp::now());
    if done == Some(today) {
        return done;
    }
    let _ = prune_old(dir, today, opts.keep_days);
    Some(today)
}

fn write_lines(writer: &mut Writer, lines: Vec<Line>) -> Result<()> {
    for mut l in lines {
        l.id = writer.next_id();
        writer.write(&l, jiff::Timestamp::now())?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::sensorlog::{Redactor, Shape};

    fn state() -> LoopState {
        LoopState::new("boot".to_owned(), jiff::tz::TimeZone::UTC, 0, 0)
    }

    fn fail_closed() -> Redactor {
        Redactor::load(std::path::Path::new("/nonexistent/redact.toml"))
    }

    fn seed(class: &str, title: &str) -> Seed {
        Seed {
            class: class.to_owned(),
            title: title.to_owned(),
            ..Seed::default()
        }
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("lt-watch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn watch_prune_old_respects_cap_while_holding_lock() {
        let sensors = temp("prune");
        let dir = sensors.join(SENSOR);
        let mut writer = Writer::open(&dir, &manifest(), 1).unwrap();
        std::fs::write(sensors.join(REDACT_FILE), b"r").unwrap();
        let today: jiff::civil::Date = "2026-12-10".parse().unwrap();
        for d in ["2026-11-09", "2026-11-10", "2026-12-09"] {
            std::fs::write(dir.join(format!("{d}.jsonl")), b"x").unwrap();
        }
        assert_eq!(prune_old(&dir, today, 30).unwrap(), 1);
        let left: Vec<String> = sensorlog::list_day_files(&dir)
            .unwrap()
            .into_iter()
            .map(|f| f.name)
            .collect();
        assert_eq!(left, ["2026-11-10.jsonl", "2026-12-09.jsonl"]);
        assert!(sensors.join(REDACT_FILE).exists());
        assert!(dir.join(sensorlog::MANIFEST_FILE).exists());
        let now: jiff::Timestamp = "2026-12-10T10:00:00Z".parse().unwrap();
        let mut line = Line {
            v: CONTRACT,
            id: writer.next_id(),
            ts_ms: now.as_millisecond(),
            off_s: 0,
            shape: Shape::Pulse,
            stream: "sensor".to_owned(),
            dur_ms: None,
            data: Map::new(),
            boot: String::new(),
            redact_rule: None,
        };
        writer.write(&line, now).unwrap();
        line.id = writer.next_id();
        assert_eq!(
            prune_old(&dir, today, 0).unwrap(),
            2,
            "today is never removed"
        );
        writer.write(&line, now).unwrap();
        assert!(dir.join("2026-12-10.jsonl").exists());
        std::fs::remove_dir_all(&sensors).unwrap();
    }

    #[test]
    fn step_redacts_window_before_write() {
        let mut st = state();
        let r = fail_closed();
        let held = step(&mut st, Msg::Seed(seed("bank", "secret"), 1000), &r);
        assert_eq!(held.lines, []);
        let out = step(&mut st, Msg::Poll(3000), &r);
        let [l] = out.lines.as_slice() else {
            panic!("{:?}", out.lines);
        };
        assert_eq!(
            (l.stream.as_str(), l.shape, l.ts_ms),
            ("window", Shape::State, 1000)
        );
        assert!(l.data.is_empty());
        assert_eq!(l.redact_rule, Some(0));
    }

    #[test]
    fn step_window_keeps_facts_when_no_rule_matches() {
        let dir = std::env::temp_dir().join(format!("lt-step-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("redact.toml");
        std::fs::write(&p, crate::sensorlog::encode_redact(&[])).unwrap();
        let r = Redactor::load(&p);
        let mut st = state();
        let mut s = seed("kitty", "vim");
        s.workspace = Some("2".to_owned());
        step(&mut st, Msg::Seed(s, 0), &r);
        let out = step(&mut st, Msg::Poll(2000), &r);
        let l = &out.lines[0];
        assert_eq!(l.data["app"], "kitty");
        assert_eq!(l.data["title"], "vim");
        assert_eq!(l.data["workspace"], "2");
        assert!(l.data.get("domain").is_none());
        assert_eq!(l.redact_rule, None);
    }

    #[test]
    fn step_idle_backdates() {
        let mut st = state();
        let out = step(&mut st, Msg::Idled(1_000_000), &fail_closed());
        let l = &out.lines[0];
        assert_eq!((l.stream.as_str(), l.ts_ms), ("afk", 1_000_000 - IDLE_MS));
        assert_eq!(l.data["status"], "afk");
        let out = step(&mut st, Msg::Resumed(1_100_000), &fail_closed());
        assert_eq!(out.lines[0].data["status"], "not-afk");
        assert_eq!(out.lines[0].ts_ms, 1_100_000);
    }

    #[test]
    fn step_tick_writes_pulse_and_sleep() {
        let mut st = state();
        let r = fail_closed();
        let out = step(
            &mut st,
            Msg::Tick {
                wall_ms: 60_000,
                mono_ms: 60_000,
            },
            &r,
        );
        let shapes: Vec<Shape> = out.lines.iter().map(|l| l.shape).collect();
        assert_eq!(shapes, [Shape::Pulse]);
        assert!(!out.reseed);
        let h8 = 8 * 3_600_000;
        let out = step(
            &mut st,
            Msg::Tick {
                wall_ms: 60_000 + h8,
                mono_ms: 120_000,
            },
            &r,
        );
        let shapes: Vec<Shape> = out.lines.iter().map(|l| l.shape).collect();
        assert_eq!(shapes, [Shape::Span, Shape::Pulse]);
        let sleep = &out.lines[0];
        assert_eq!(
            (sleep.stream.as_str(), sleep.ts_ms, sleep.dur_ms),
            ("sleep", 120_000, Some(h8 - 60_000))
        );
        assert!(out.reseed);
    }

    #[test]
    fn step_wayland_lost_stops_with_error() {
        let mut st = state();
        let out = step(&mut st, Msg::WaylandLost(5000), &fail_closed());
        assert_eq!(out.lines.len(), 1);
        assert_eq!(out.lines[0].data["event"], "stop");
        assert_eq!(out.exit, Some(Exit::WaylandLost));
        let out = step(&mut st, Msg::Stop(6000), &fail_closed());
        assert_eq!(out.lines[0].data["event"], "stop");
        assert_eq!(out.exit, Some(Exit::Stopped));
    }
}
