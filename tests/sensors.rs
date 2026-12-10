//! Sensor log round trip: `sensorlog::Writer` files ingested into `events`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use lazytrack::core::db;
use lazytrack::features::sensors::{self, WindowFacts};
use lazytrack::sensorlog::{self, Line, Manifest, Shape, Writer};
use rusqlite::Connection;
use serde_json::{Value, json};

const SENSOR: &str = "hyprland";
const SENSORS: &[&str] = &[SENSOR];
const MIN: i64 = 60_000;

fn fresh(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("lt-sensors-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn ts(s: &str) -> jiff::Timestamp {
    s.parse().unwrap()
}

/// 2026-12-10 09:00 UTC.
fn t0() -> i64 {
    ts("2026-12-10T09:00:00Z").as_millisecond()
}

fn at(ms: i64) -> jiff::Timestamp {
    jiff::Timestamp::from_millisecond(ms).unwrap()
}

fn manifest() -> Manifest {
    Manifest {
        contract: 1,
        sensor: SENSOR.to_owned(),
        writer: "test".to_owned(),
        writer_version: "0".to_owned(),
        pulse_s: 60,
        min_dwell_ms: 1500,
        streams: BTreeMap::new(),
    }
}

struct W {
    w: Writer,
    root: PathBuf,
}

impl W {
    fn open(root: &Path) -> W {
        W {
            w: Writer::open(&root.join(SENSOR), &manifest(), t0()).unwrap(),
            root: root.to_path_buf(),
        }
    }

    fn put(&mut self, ms: i64, shape: Shape, stream: &str, data: &Value) -> String {
        self.put_at(ms, shape, stream, data, None, at(ms))
    }

    fn put_at(
        &mut self,
        ms: i64,
        shape: Shape,
        stream: &str,
        data: &Value,
        dur: Option<i64>,
        now: jiff::Timestamp,
    ) -> String {
        let id = self.w.next_id();
        let l = Line {
            v: 1,
            id: id.clone(),
            ts_ms: ms,
            off_s: 3600,
            shape,
            stream: stream.to_owned(),
            dur_ms: dur,
            data: data.as_object().unwrap().clone(),
            boot: "boot1".to_owned(),
            redact_rule: None,
        };
        self.w.write(&l, now).unwrap();
        id
    }

    fn window(&mut self, ms: i64, title: &str) -> String {
        self.put(
            ms,
            Shape::State,
            "window",
            &json!({"app": "kitty", "title": title}),
        )
    }

    fn pulse(&mut self, ms: i64) {
        self.put(ms, Shape::Pulse, "sensor", &json!({}));
    }

    fn file(&self, date: &str) -> PathBuf {
        self.root.join(SENSOR).join(format!("{date}.jsonl"))
    }
}

const NO_REDACT: sensors::Redact<'static> = &|_| None;

fn ingest(c: &mut Connection, root: &Path, now_ms: i64) -> sensors::IngestStats {
    sensors::ingest(c, root, SENSORS, at(now_ms), NO_REDACT).unwrap()
}

fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn durations(c: &Connection, kind: &str) -> Vec<Option<i64>> {
    c.prepare("SELECT duration_ms FROM events WHERE kind = ?1 ORDER BY ts")
        .unwrap()
        .query_map([kind], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn ingest_is_incremental_and_idempotent() {
    let root = fresh("idem");
    let mut w = W::open(&root);
    w.window(t0(), "a");
    let mut db = db::open_in_memory().unwrap();
    let s = ingest(db.conn_mut(), &root, t0() + MIN);
    assert_eq!(s.inserted, 1);
    w.window(t0() + 30_000, "b");
    let s = ingest(db.conn_mut(), &root, t0() + MIN);
    assert_eq!((s.inserted, s.corrupt), (1, 0));
    let s = ingest(db.conn_mut(), &root, t0() + MIN);
    assert_eq!(s.inserted, 0);
    let c = db.conn();
    assert_eq!(
        count(
            c,
            "SELECT count(*) FROM events WHERE source = 'sensor:hyprland'"
        ),
        2
    );
}

#[test]
fn fully_read_old_file_never_reopened() {
    let root = fresh("done");
    let mut w = W::open(&root);
    w.window(t0(), "a");
    let mut db = db::open_in_memory().unwrap();
    let next_day = ts("2026-12-11T09:00:00Z").as_millisecond();
    ingest(db.conn_mut(), &root, next_day);
    let f = w.file("2026-12-10");
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o000)).unwrap();
    let s = sensors::ingest(db.conn_mut(), &root, SENSORS, at(next_day + MIN), NO_REDACT);
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(s.is_ok());
    let done = count(
        db.conn(),
        "SELECT done FROM sensor_offsets WHERE file = '2026-12-10.jsonl'",
    );
    assert_eq!(done, 1);
}

#[test]
fn ingest_never_deletes_day_files() {
    let root = fresh("keepfiles");
    let mut w = W::open(&root);
    let d1 = ts("2026-12-09T09:00:00Z");
    let d2 = ts("2026-12-10T09:00:00Z");
    w.put_at(
        d1.as_millisecond(),
        Shape::State,
        "window",
        &json!({"app": "a"}),
        None,
        d1,
    );
    w.window(d2.as_millisecond(), "b");
    let mut db = db::open_in_memory().unwrap();
    let later = ts("2026-12-12T09:00:00Z").as_millisecond();
    ingest(db.conn_mut(), &root, later);
    ingest(db.conn_mut(), &root, later);
    for date in ["2026-12-09", "2026-12-10"] {
        assert!(w.file(date).exists(), "{date} kept");
    }
}

#[test]
fn today_file_is_not_done() {
    let root = fresh("today");
    let mut w = W::open(&root);
    w.window(t0(), "a");
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, t0() + MIN);
    assert_eq!(count(db.conn(), "SELECT done FROM sensor_offsets"), 0);
}

#[test]
fn crash_between_read_and_commit_rereads() {
    let root = fresh("crash");
    let mut w = W::open(&root);
    w.window(t0(), "a");
    let mut db = db::open_in_memory().unwrap();
    db.conn()
        .execute_batch("ALTER TABLE sensor_offsets RENAME TO hidden")
        .unwrap();
    assert!(sensors::ingest(db.conn_mut(), &root, SENSORS, at(t0() + MIN), NO_REDACT).is_err());
    assert_eq!(count(db.conn(), "SELECT count(*) FROM events"), 0);
    db.conn()
        .execute_batch("ALTER TABLE hidden RENAME TO sensor_offsets")
        .unwrap();
    let s = ingest(db.conn_mut(), &root, t0() + MIN);
    assert_eq!(s.inserted, 1);
    assert_eq!(count(db.conn(), "SELECT count(*) FROM events"), 1);
}

#[test]
fn inode_change_rereads_without_duplicates() {
    let root = fresh("inode");
    let mut w = W::open(&root);
    w.window(t0(), "a");
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, t0() + MIN);
    let f = w.file("2026-12-10");
    let mut bytes = std::fs::read(&f).unwrap();
    // Same content plus one line, as a new file (new inode).
    let extra = sensorlog::encode(&Line {
        v: 1,
        id: "other-1".to_owned(),
        ts_ms: t0() + 10_000,
        off_s: 0,
        shape: Shape::Point,
        stream: "sensor".to_owned(),
        dur_ms: None,
        data: json!({"event": "start"}).as_object().unwrap().clone(),
        boot: "boot1".to_owned(),
        redact_rule: None,
    });
    bytes.extend(extra);
    let tmp = f.with_extension("new");
    std::fs::write(&tmp, bytes).unwrap();
    std::fs::rename(&tmp, &f).unwrap();
    let s = ingest(db.conn_mut(), &root, t0() + MIN);
    assert_eq!(s.inserted, 1);
}

#[test]
fn carry_line_is_noop() {
    let root = fresh("carry");
    let mut w = W::open(&root);
    let late = ts("2026-12-10T23:59:00Z").as_millisecond();
    w.window(late, "a");
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, late + 1000);
    let next = ts("2026-12-11T00:00:30Z").as_millisecond();
    w.put(next, Shape::Point, "sensor", &json!({"event": "x"}));
    let s = ingest(db.conn_mut(), &root, next + 1000);
    assert_eq!((s.inserted, s.updated), (1, 0));
    assert_eq!(durations(db.conn(), "window"), [None]);
}

#[test]
fn state_closed_by_next_state() {
    let root = fresh("close");
    let mut w = W::open(&root);
    w.put(t0(), Shape::Point, "sensor", &json!({"event": "start"}));
    w.window(t0(), "a");
    w.pulse(t0() + 20_000);
    w.window(t0() + 30_000, "b");
    let mut db = db::open_in_memory().unwrap();
    let s = ingest(db.conn_mut(), &root, t0() + 40_000);
    assert_eq!(durations(db.conn(), "window"), [Some(30_000), None]);
    assert!(
        s.touched_ts
            .iter()
            .any(|(t, off)| *t == t0() && *off == 3600)
    );
}

#[test]
fn state_closed_at_pulse_timeout() {
    let root = fresh("timeout");
    let mut w = W::open(&root);
    w.put(t0(), Shape::Point, "sensor", &json!({"event": "start"}));
    w.window(t0(), "a");
    for i in 1..=3 {
        w.pulse(t0() + i * MIN);
    }
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, t0() + 3 * MIN + 1000);
    assert_eq!(durations(db.conn(), "window"), [None], "still live");
    ingest(db.conn_mut(), &root, t0() + 13 * MIN);
    assert_eq!(durations(db.conn(), "window"), [Some(3 * MIN)]);
    let cov = sensors::coverage(db.conn(), t0() - MIN, t0() + 20 * MIN).unwrap();
    assert_eq!(cov, [(t0(), t0() + 3 * MIN)]);
}

#[test]
fn state_after_suspend_gap_is_clamped_to_last_pulse() {
    let root = fresh("suspend");
    let mut w = W::open(&root);
    w.put(t0(), Shape::Point, "sensor", &json!({"event": "start"}));
    w.window(t0(), "a");
    w.pulse(t0() + MIN);
    let back = t0() + 8 * 60 * MIN;
    w.put_at(
        t0() + 2 * MIN,
        Shape::Span,
        "sleep",
        &json!({}),
        Some(back - t0() - 2 * MIN),
        at(back),
    );
    w.pulse(back);
    w.window(back + 2000, "a");
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, back + 3000);
    assert_eq!(durations(db.conn(), "window"), [Some(MIN), None]);
    let cov = sensors::coverage(db.conn(), t0(), back + MIN).unwrap();
    assert_eq!(cov, [(t0(), t0() + MIN), (back, back)]);
}

#[test]
fn stop_point_closes_states() {
    let root = fresh("stop");
    let mut w = W::open(&root);
    w.put(t0(), Shape::Point, "sensor", &json!({"event": "start"}));
    w.window(t0(), "a");
    w.put(
        t0() + 5000,
        Shape::Point,
        "sensor",
        &json!({"event": "stop"}),
    );
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, t0() + 6000);
    assert_eq!(durations(db.conn(), "window"), [Some(5000)]);
}

#[test]
fn pulse_never_stored_as_event() {
    let root = fresh("pulse");
    let mut w = W::open(&root);
    w.pulse(t0());
    w.pulse(t0() + MIN);
    let mut db = db::open_in_memory().unwrap();
    let s = ingest(db.conn_mut(), &root, t0() + MIN);
    assert_eq!(s.inserted, 0);
    assert_eq!(count(db.conn(), "SELECT count(*) FROM events"), 0);
}

#[test]
fn coverage_merges_pulses_and_splits_on_gap() {
    let root = fresh("cov");
    let mut w = W::open(&root);
    for i in 0..3 {
        w.pulse(t0() + i * MIN);
    }
    for i in 10..12 {
        w.pulse(t0() + i * MIN);
    }
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, t0() + 12 * MIN);
    w.pulse(t0() + 12 * MIN);
    ingest(db.conn_mut(), &root, t0() + 12 * MIN);
    let cov = sensors::coverage(db.conn(), t0(), t0() + 20 * MIN).unwrap();
    assert_eq!(
        cov,
        [(t0(), t0() + 2 * MIN), (t0() + 10 * MIN, t0() + 12 * MIN)]
    );
}

fn text_of(c: &Connection) -> (String, i64, Option<i64>) {
    c.query_row(
        "SELECT data_json, text_state, redact_rule_id FROM events WHERE kind = 'window'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

fn write_raw(w: &mut W, ms: i64, data: &Value, rule: Option<i64>, id: Option<&str>) {
    let id = id.map_or_else(|| w.w.next_id(), str::to_owned);
    let l = Line {
        v: 1,
        id,
        ts_ms: ms,
        off_s: 0,
        shape: Shape::State,
        stream: "window".to_owned(),
        dur_ms: None,
        data: data.as_object().unwrap().clone(),
        boot: "boot1".to_owned(),
        redact_rule: rule,
    };
    w.w.write(&l, at(ms)).unwrap();
}

#[test]
fn redacted_line_stored_without_text() {
    let root = fresh("redacted");
    let mut w = W::open(&root);
    write_raw(&mut w, t0(), &json!({"title": "stray"}), Some(0), None);
    let mut db = db::open_in_memory().unwrap();
    let s = ingest(db.conn_mut(), &root, t0() + 1000);
    assert_eq!(s.redacted, 1);
    assert_eq!(text_of(db.conn()), ("{}".to_owned(), 1, Some(0)));
}

#[test]
fn ingest_redacts_again() {
    let root = fresh("again");
    let mut w = W::open(&root);
    w.window(t0(), "private stuff");
    let mut db = db::open_in_memory().unwrap();
    let redact = |f: &WindowFacts<'_>| f.title.contains("private").then_some(7);
    sensors::ingest(db.conn_mut(), &root, SENSORS, at(t0() + 1000), &redact).unwrap();
    assert_eq!(text_of(db.conn()), ("{}".to_owned(), 1, Some(7)));
}

#[test]
fn upsert_never_restores_text() {
    let root = fresh("restore");
    let mut w = W::open(&root);
    write_raw(&mut w, t0(), &json!({}), Some(3), Some("same-1"));
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, t0() + 1000);
    write_raw(
        &mut w,
        t0(),
        &json!({"app": "x", "title": "back"}),
        None,
        Some("same-1"),
    );
    ingest(db.conn_mut(), &root, t0() + 2000);
    assert_eq!(text_of(db.conn()), ("{}".to_owned(), 1, Some(3)));
}

#[test]
fn upsert_redacts_a_stored_row() {
    let root = fresh("upredact");
    let mut w = W::open(&root);
    write_raw(
        &mut w,
        t0(),
        &json!({"app": "x", "title": "t"}),
        None,
        Some("same-1"),
    );
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, t0() + 1000);
    write_raw(&mut w, t0(), &json!({}), Some(4), Some("same-1"));
    let s = ingest(db.conn_mut(), &root, t0() + 2000);
    assert_eq!(s.updated, 1);
    assert_eq!(text_of(db.conn()), ("{}".to_owned(), 1, Some(4)));
}

#[test]
fn unsupported_version_stops_without_skipping() {
    let root = fresh("v2");
    let mut w = W::open(&root);
    w.window(t0(), "a");
    let f = w.file("2026-12-10");
    let before = std::fs::metadata(&f).unwrap().len();
    {
        use std::io::Write;
        let mut h = std::fs::OpenOptions::new().append(true).open(&f).unwrap();
        h.write_all(b"{\"v\":2,\"id\":\"n\"}\n").unwrap();
    }
    w.window(t0() + 5000, "b");
    let mut db = db::open_in_memory().unwrap();
    let s = ingest(db.conn_mut(), &root, t0() + MIN);
    assert_eq!((s.inserted, s.unsupported), (1, 1));
    let (off, unsupported): (i64, i64) = db
        .conn()
        .query_row("SELECT offset, unsupported FROM sensor_offsets", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((u64::try_from(off).unwrap(), unsupported), (before, 1));
    let b = sensors::backlog(db.conn(), &root).unwrap();
    assert_eq!(b.len(), 1);
    assert!(b[0].unsupported && b[0].unread_bytes > 0);
}

#[test]
fn unlisted_sensor_dir_ignored() {
    let root = fresh("unlisted");
    let mut other = Writer::open(&root.join("stranger"), &manifest(), t0()).unwrap();
    let id = other.next_id();
    let l = Line {
        v: 1,
        id,
        ts_ms: t0(),
        off_s: 0,
        shape: Shape::Point,
        stream: "sensor".to_owned(),
        dur_ms: None,
        data: serde_json::Map::new(),
        boot: "b".to_owned(),
        redact_rule: None,
    };
    other.write(&l, at(t0())).unwrap();
    let mut db = db::open_in_memory().unwrap();
    let s = ingest(db.conn_mut(), &root, t0() + MIN);
    assert_eq!(s.inserted, 0);
    assert_eq!(count(db.conn(), "SELECT count(*) FROM sensor_offsets"), 0);
}

// --- Task 10: compose wiring and the interfaces attribution reads ---

use lazytrack::compose;
use lazytrack::core::config::Config;
use lazytrack::core::ctx::Ctx;
use lazytrack::core::time::{Day, FixedClock, Instant};

fn instant(ms: i64) -> Instant {
    Instant {
        utc: at(ms),
        offset: jiff::tz::Offset::UTC,
    }
}

fn ms(i: Instant) -> i64 {
    i.utc.as_millisecond()
}

#[test]
fn focus_intervals_from_window_states() {
    let root = fresh("focus");
    let mut w = W::open(&root);
    w.put(t0(), Shape::Point, "sensor", &json!({"event": "start"}));
    w.put(
        t0(),
        Shape::State,
        "window",
        &json!({"app": "chrome-webapp", "title": "T", "domain": "h.io", "workspace": "2"}),
    );
    w.pulse(t0() + MIN);
    w.window(t0() + 2 * MIN, "b");
    w.put(
        t0() + 3 * MIN,
        Shape::State,
        "window",
        &json!({"app": "", "title": ""}),
    );
    w.pulse(t0() + 4 * MIN);
    w.pulse(t0() + 5 * MIN);
    w.window(t0() + 5 * MIN, "c");
    w.pulse(t0() + 6 * MIN);
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, t0() + 6 * MIN);
    let got = sensors::focus_intervals(db.conn(), t0() + 30_000, t0() + 10 * MIN).unwrap();
    let spans: Vec<(i64, i64, Option<&str>)> = got
        .iter()
        .map(|f| (ms(f.start) - t0(), ms(f.end) - t0(), f.title.as_deref()))
        .collect();
    // Clipped at `from`; the empty window is no focus; the open one runs to coverage end.
    assert_eq!(
        spans,
        [
            (30_000, 2 * MIN, Some("T")),
            (2 * MIN, 3 * MIN, Some("b")),
            (5 * MIN, 6 * MIN, Some("c"))
        ]
    );
    assert_eq!(got[0].domain.as_deref(), Some("h.io"));
    assert_eq!(got[0].workspace.as_deref(), Some("2"));
    assert_eq!(got[0].app.as_deref(), Some("chrome-webapp"));
    assert_eq!(got[0].start.offset.seconds(), 3600);
}

#[test]
fn redacted_focus_has_no_text() {
    let root = fresh("focus-redacted");
    let mut w = W::open(&root);
    write_raw(&mut w, t0(), &json!({}), Some(5), None);
    w.window(t0() + MIN, "next");
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, t0() + MIN);
    let got = sensors::focus_intervals(db.conn(), t0(), t0() + MIN).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(
        (got[0].app.as_deref(), got[0].title.as_deref()),
        (None, None)
    );
    assert_eq!(got[0].redact_rule_id, Some(5));
}

#[test]
fn away_merges_afk_and_sleep() {
    let root = fresh("away");
    let mut w = W::open(&root);
    w.put(t0(), Shape::Point, "sensor", &json!({"event": "start"}));
    w.put(t0(), Shape::State, "afk", &json!({"status": "afk"}));
    for i in 1..=5 {
        w.pulse(t0() + i * MIN);
    }
    // Suspended for 10 minutes: no pulses; the afk state ends at the last one.
    w.put_at(
        t0() + 5 * MIN,
        Shape::Span,
        "sleep",
        &json!({}),
        Some(10 * MIN),
        at(t0() + 15 * MIN),
    );
    w.pulse(t0() + 15 * MIN);
    w.put(
        t0() + 15 * MIN,
        Shape::State,
        "afk",
        &json!({"status": "not-afk"}),
    );
    for i in 16..=26 {
        let status = match i {
            20 => "afk",
            25 => "not-afk",
            _ => "",
        };
        if !status.is_empty() {
            w.put(
                t0() + i * MIN,
                Shape::State,
                "afk",
                &json!({ "status": status }),
            );
        }
        w.pulse(t0() + i * MIN);
    }
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, t0() + 26 * MIN);
    let got: Vec<(i64, i64)> = sensors::away_intervals(db.conn(), t0(), t0() + 60 * MIN)
        .unwrap()
        .into_iter()
        .map(|(s, e)| (ms(s) - t0(), ms(e) - t0()))
        .collect();
    assert_eq!(got, [(0, 15 * MIN), (20 * MIN, 25 * MIN)]);
}

fn rule(c: &Connection, kind: &str, pattern: &str) -> i64 {
    c.execute(
        "INSERT INTO rules(kind, pattern, redact, created_at_ts, confirmed_at_ts) VALUES (?1, ?2, 1, 0, 0)",
        [kind, pattern],
    )
    .unwrap();
    c.last_insert_rowid()
}

#[test]
fn export_redact_writes_only_window_kinds_and_is_stable() {
    let root = fresh("export");
    let db = db::open_in_memory().unwrap();
    let id = rule(db.conn(), "title_regex", "bank");
    rule(db.conn(), "cwd", "~/private");
    assert!(compose::export_redact(db.conn(), &root).unwrap());
    let text = std::fs::read_to_string(root.join(sensorlog::REDACT_FILE)).unwrap();
    assert!(text.contains("bank") && !text.contains("private"), "{text}");
    let r = sensorlog::Redactor::load(&root.join(sensorlog::REDACT_FILE));
    let subject = sensorlog::WindowSubject {
        app: "x",
        title: "My Bank",
        domain: None,
    };
    assert_eq!(r.check(&subject), Some(id));
    assert!(
        !compose::export_redact(db.conn(), &root).unwrap(),
        "unchanged"
    );
    let mode = std::fs::metadata(root.join(sensorlog::REDACT_FILE))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn new_redact_rule_scrubs_sensor_events() {
    let root = fresh("scrub");
    let mut w = W::open(&root);
    w.window(t0(), "online banking");
    w.window(t0() + MIN, "editor");
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, t0() + MIN);
    let c = db.conn();
    rule(c, "title_regex", "bank");
    compose::after_rules_change(c, "", at(t0()), true, Some(&root)).unwrap();
    let rows: Vec<(String, i64)> = c
        .prepare("SELECT data_json, text_state FROM events WHERE kind = 'window' ORDER BY ts")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(rows[0], ("{}".to_owned(), 1));
    assert!(rows[1].0.contains("editor"));
    assert!(root.join(sensorlog::REDACT_FILE).exists(), "exported");
}

#[test]
fn ingest_rebuilds_touched_days() {
    let root = fresh("touched");
    let three_days_ago = ts("2026-12-07T09:00:00Z").as_millisecond();
    let mut ctx = Ctx {
        db: db::open_in_memory().unwrap(),
        clock: Box::new(FixedClock(instant(three_days_ago))),
        config: Config::default(),
    };
    lazytrack::features::tracking::service::start(&mut ctx, Some("acme")).unwrap();
    ctx.clock = Box::new(FixedClock(instant(three_days_ago + 60 * MIN)));
    lazytrack::features::tracking::service::stop(&mut ctx).unwrap();
    ctx.clock = Box::new(FixedClock(instant(t0())));
    let day = Day(jiff::civil::date(2026, 12, 7));
    let blocks = |c: &Ctx| {
        lazytrack::features::attribution::service::blocks(c.db.conn(), day, day)
            .unwrap()
            .len()
    };
    assert_eq!(blocks(&ctx), 0, "not built yet");
    let mut w = W::open(&root);
    w.window(three_days_ago + 10 * MIN, "a");
    let dirs = compose::Dirs {
        spool: None,
        sensors: Some(root.clone()),
    };
    let report = compose::ingest_all(&mut ctx, &dirs);
    assert_eq!(report.problems, Vec::<String>::new());
    assert!(blocks(&ctx) > 0, "the touched day was rebuilt");
    assert!(
        root.join(sensorlog::REDACT_FILE).exists(),
        "export runs before ingest"
    );
}

/// One `window` line as raw JSONL, for files written by hand.
fn raw_window(id: &str, ms: i64, title: &str) -> Vec<u8> {
    sensorlog::encode(&Line {
        v: 1,
        id: id.to_owned(),
        ts_ms: ms,
        off_s: 0,
        shape: Shape::State,
        stream: "window".to_owned(),
        dur_ms: None,
        data: json!({"app": "kitty", "title": title})
            .as_object()
            .unwrap()
            .clone(),
        boot: "boot1".to_owned(),
        redact_rule: None,
    })
}

#[test]
fn same_inode_new_content_rereads_from_start() {
    let root = fresh("inode-reuse");
    let mut w = W::open(&root);
    w.window(t0(), "a");
    let mut db = db::open_in_memory().unwrap();
    ingest(db.conn_mut(), &root, t0() + MIN);
    // The file is deleted and recreated; the filesystem hands out the same inode. Here:
    // rewritten in place, longer than what was read before.
    let f = w.file("2026-12-10");
    let mut bytes = Vec::new();
    for i in 0..5 {
        bytes.extend(raw_window(&format!("new-{i}"), t0() + (i + 1) * 1000, "b"));
    }
    std::fs::write(&f, bytes).unwrap();
    let s = ingest(db.conn_mut(), &root, t0() + MIN);
    assert_eq!(s.inserted, 5);
}

#[test]
fn concurrent_ingests_close_every_state_once() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};
    let root = fresh("concurrent");
    let path = root.join("db.sqlite");
    drop(db::open(&path).unwrap());
    let mut w = W::open(&root);
    w.put(t0(), Shape::Point, "sensor", &json!({"event": "start"}));
    let n = 300;
    // Readers ingest just after the newest line, as a live process would; 0 = writer done.
    let latest = Arc::new(AtomicI64::new(t0()));
    let readers: Vec<_> = (0..2)
        .map(|_| {
            let (root, path, latest) = (root.clone(), path.clone(), latest.clone());
            std::thread::spawn(move || {
                let mut db = db::open(&path).unwrap();
                loop {
                    let now = latest.load(Ordering::Relaxed);
                    if now == 0 {
                        break;
                    }
                    sensors::ingest(db.conn_mut(), &root, SENSORS, at(now + 1000), NO_REDACT)
                        .unwrap();
                }
            })
        })
        .collect();
    for i in 0..n {
        let ms = t0() + i * 1000;
        if i % 10 == 0 {
            w.pulse(ms);
        }
        w.window(ms, &format!("w{i}"));
        latest.store(ms, Ordering::Relaxed);
    }
    latest.store(0, Ordering::Relaxed);
    for r in readers {
        r.join().unwrap();
    }
    let mut db = db::open(&path).unwrap();
    ingest(db.conn_mut(), &root, t0() + n * 1000);
    let got = durations(db.conn(), "window");
    let mut want = vec![Some(1000); usize::try_from(n - 1).unwrap()];
    want.push(None);
    assert_eq!(got, want);
}

/// Re-reading a sensor line after its day expired never brings its text back.
#[test]
fn reingest_after_expiry_adds_no_text() {
    let root = fresh("reingest-expired");
    let mut db = db::open(&root.join("lazytrack.db")).unwrap();
    let mut w = W::open(&root);
    w.window(t0(), "secret");
    ingest(db.conn_mut(), &root, t0() + MIN);
    let day = lazytrack::core::time::Day("2026-12-10".parse().unwrap());
    let cutoff = lazytrack::core::time::DEFAULT_DAY_CUTOFF;
    let n = lazytrack::features::retention::expire_events(db.conn(), day, cutoff).unwrap();
    assert_eq!(n, 1);
    db.conn().execute("DELETE FROM sensor_offsets", []).unwrap();
    ingest(db.conn_mut(), &root, t0() + MIN);
    let c = db.conn();
    assert_eq!(
        count(c, "SELECT count(*) FROM events WHERE kind = 'window'"),
        1
    );
    assert_eq!(
        count(
            c,
            "SELECT count(*) FROM events WHERE data_json LIKE '%secret%'"
        ),
        0
    );
    std::fs::remove_dir_all(&root).unwrap();
}
