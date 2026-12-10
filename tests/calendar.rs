//! Calendar sync end to end: synthetic feeds from a file or a loopback HTTP server
//! in the test. No real network, no real calendar, temp data dirs only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use jiff::tz::TimeZone;
use lazytrack::core::config::Config;
use lazytrack::core::ctx::Ctx;
use lazytrack::core::db;
use lazytrack::core::time::{Day, FixedClock, Instant};
use lazytrack::features::calendar::{self, SyncStatus};

const SECRET: &str = "s3cr3t-token";

struct Env {
    root: PathBuf,
    ctx: Ctx,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn now() -> Instant {
    Instant {
        utc: "2026-12-10T15:00:00Z".parse().unwrap(),
        offset: jiff::tz::Offset::UTC,
    }
}

fn day(s: &str) -> Day {
    Day(s.parse().unwrap())
}

fn window() -> (Day, Day) {
    (day("2026-12-09"), day("2026-12-11"))
}

fn open(_: Day) -> bool {
    false
}

fn keep(_: &str) -> bool {
    false
}

impl Env {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("lt-cal-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let ctx = Ctx {
            db: db::open(&root.join("data").join("lazytrack.db")).unwrap(),
            clock: Box::new(FixedClock(now())),
            config: Config::default(),
        };
        Self { root, ctx }
    }

    fn cache(&self, id: i64) -> PathBuf {
        self.root
            .join("data")
            .join("calendar")
            .join(format!("{id}.ics"))
    }

    fn sync(&mut self, frozen: &dyn Fn(Day) -> bool) -> Vec<calendar::SyncOutcome> {
        let cutoff = self.ctx.config.day_cutoff;
        calendar::sync(
            self.ctx.db.conn_mut(),
            None,
            window(),
            frozen,
            now(),
            cutoff,
            &TimeZone::UTC,
            &keep,
        )
        .unwrap()
    }

    /// `(start ms, title)` of every stored event, in order.
    fn events(&self) -> Vec<(i64, Option<String>)> {
        calendar::events_between(self.ctx.db.conn(), 0, i64::MAX)
            .unwrap()
            .into_iter()
            .map(|m| (m.start.as_millisecond(), m.title))
            .collect()
    }

    fn titles(&self) -> Vec<String> {
        self.events().into_iter().filter_map(|e| e.1).collect()
    }
}

/// A feed of `(uid, UTC start "YYYYMMDDTHHMMSS", title)` one-hour events.
fn feed(events: &[(&str, &str, &str)]) -> String {
    let mut s = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\n");
    for (uid, start, title) in events {
        let end = format!("{}{}", &start[..9], {
            let h: u32 = start[9..11].parse().unwrap();
            format!("{:02}{}", h + 1, &start[11..])
        });
        write!(
            s,
            "BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20261201T000000Z\r\nDTSTART:{start}Z\r\n\
             DTEND:{end}Z\r\nSUMMARY:{title}\r\nEND:VEVENT\r\n"
        )
        .unwrap();
    }
    s.push_str("END:VCALENDAR\r\n");
    s
}

fn two_days() -> String {
    feed(&[
        ("a", "20261209T120000", "Standup A"),
        ("b", "20261210T120000", "Review B"),
    ])
}

/// A loopback HTTP/1.1 server serving one feed body. It answers 304 when
/// `If-None-Match` carries the current `ETag` (unless `ignore_validators`), and keeps
/// every request head for inspection.
#[derive(Clone)]
struct Server {
    port: u16,
    body: Arc<Mutex<(String, u32)>>,
    requests: Arc<Mutex<Vec<String>>>,
    ignore_validators: Arc<Mutex<bool>>,
    /// While locked by the test, the server reads requests but does not answer.
    gate: Arc<Mutex<()>>,
}

impl Server {
    fn start(body: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let s = Self {
            port: listener.local_addr().unwrap().port(),
            body: Arc::new(Mutex::new((body, 1))),
            requests: Arc::new(Mutex::new(Vec::new())),
            ignore_validators: Arc::new(Mutex::new(false)),
            gate: Arc::new(Mutex::new(())),
        };
        let srv = s.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut head = Vec::new();
                let mut b = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") && stream.read(&mut b).unwrap_or(0) == 1 {
                    head.push(b[0]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                drop(srv.gate.lock());
                let (body, version) = srv.body.lock().unwrap().clone();
                let etag = format!("\"v{version}\"");
                let matches = head
                    .lines()
                    .any(|l| l.eq_ignore_ascii_case(&format!("if-none-match: {etag}")));
                srv.requests.lock().unwrap().push(head);
                let resp = if matches && !*srv.ignore_validators.lock().unwrap() {
                    format!(
                        "HTTP/1.1 304 Not Modified\r\nETag: {etag}\r\nConnection: close\r\n\r\n"
                    )
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nETag: {etag}\r\nContent-Type: text/calendar\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        s
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/{SECRET}/feed.ics", self.port)
    }

    fn set_body(&self, body: String) {
        let mut g = self.body.lock().unwrap();
        g.1 += 1;
        g.0 = body;
    }

    fn hold(&self) -> std::sync::MutexGuard<'_, ()> {
        self.gate.lock().unwrap()
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

#[test]
fn add_file_source_syncs_events() {
    let mut env = Env::new("file");
    let path = env.root.join("cal.ics");
    write(&path, &two_days());
    let added = calendar::add(
        &mut env.ctx,
        path.to_str().unwrap(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap();
    assert_eq!(added.outcome.status, SyncStatus::Fetched);
    assert_eq!(added.outcome.events, 2);
    assert_eq!(env.titles(), ["Standup A", "Review B"]);
    // File sources are read in place, never cached.
    assert!(!env.cache(added.outcome.source_id).exists());
}

#[test]
fn add_loopback_url_syncs_events() {
    let mut env = Env::new("url");
    let srv = Server::start(two_days());
    let added = calendar::add(
        &mut env.ctx,
        &srv.url(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap();
    assert_eq!(added.outcome.status, SyncStatus::Fetched);
    assert_eq!(added.outcome.events, 2);
    let cache = env.cache(added.outcome.source_id);
    let mode = std::fs::metadata(&cache).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let dir_mode = std::fs::metadata(cache.parent().unwrap())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(dir_mode & 0o777, 0o700);
    // The header dump and the temp body are gone.
    let names: Vec<_> = std::fs::read_dir(cache.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, [format!("{}.ics", added.outcome.source_id)]);
    // curl's own User-Agent, no lazytrack hint.
    let req = &srv.requests()[0];
    assert!(!req.to_ascii_lowercase().contains("lazytrack"), "{req}");

    // The stored ETag comes back as If-None-Match; a 304 keeps the events.
    let out = env.sync(&open);
    assert_eq!(out[0].status, SyncStatus::NotModified);
    assert_eq!(out[0].events, 2);
    let req = srv.requests().pop().unwrap();
    assert!(req.contains("If-None-Match: \"v1\""), "{req}");
    let src = calendar::source(env.ctx.db.conn(), added.outcome.source_id)
        .unwrap()
        .unwrap();
    assert_eq!(src.last_status.as_deref(), Some("not_modified"));
    assert_eq!(src.etag.as_deref(), Some("\"v1\""));
}

#[test]
fn second_sync_is_idempotent() {
    let mut env = Env::new("idem");
    let srv = Server::start(two_days());
    *srv.ignore_validators.lock().unwrap() = true;
    calendar::add(
        &mut env.ctx,
        &srv.url(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap();
    let before = env.events();
    let out = env.sync(&open);
    assert_eq!(out[0].status, SyncStatus::Fetched);
    let out = env.sync(&open);
    assert_eq!(out[0].status, SyncStatus::Fetched);
    assert_eq!(env.events(), before);
    assert_eq!(before.len(), 2);
}

#[test]
fn deleted_event_disappears_on_open_day() {
    let mut env = Env::new("deleted");
    let path = env.root.join("cal.ics");
    write(&path, &two_days());
    calendar::add(
        &mut env.ctx,
        path.to_str().unwrap(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap();
    write(&path, &feed(&[("a", "20261209T120000", "Standup A")]));
    env.sync(&open);
    assert_eq!(env.titles(), ["Standup A"]);
}

#[test]
fn locked_day_frozen() {
    let mut env = Env::new("locked");
    let path = env.root.join("cal.ics");
    write(&path, &two_days());
    calendar::add(
        &mut env.ctx,
        path.to_str().unwrap(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap();
    // Day A (12-09) is locked: its edited and deleted events must not change it.
    write(
        &path,
        &feed(&[
            ("a", "20261209T130000", "Edited A"),
            ("c", "20261209T150000", "New on A"),
            ("b", "20261210T130000", "Edited B"),
        ]),
    );
    let a = day("2026-12-09");
    env.sync(&|d| d == a);
    assert_eq!(env.titles(), ["Standup A", "Edited B"]);
}

#[test]
fn offline_keeps_cache() {
    let mut env = Env::new("offline");
    let srv = Server::start(two_days());
    let id = calendar::add(
        &mut env.ctx,
        &srv.url(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap()
    .outcome
    .source_id;
    let before = env.events();
    // Point the source at a loopback port nothing listens on.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    env.ctx
        .db
        .conn()
        .execute(
            "UPDATE calendar_sources SET url = ?1 WHERE id = ?2",
            rusqlite::params![format!("http://127.0.0.1:{port}/{SECRET}"), id],
        )
        .unwrap();
    let out = env.sync(&open);
    assert_eq!(out[0].status, SyncStatus::Cached);
    assert_eq!(env.events(), before);
    let src = calendar::source(env.ctx.db.conn(), id).unwrap().unwrap();
    assert_eq!(src.last_status.as_deref(), Some("cached"));
    assert_eq!(src.etag.as_deref(), Some("\"v1\""));

    // Without a cache there is nothing to fall back on: events stay as stored.
    std::fs::remove_file(env.cache(id)).unwrap();
    let out = env.sync(&open);
    assert_eq!(out[0].status, SyncStatus::Offline);
    assert_eq!(env.events(), before);
}

#[test]
fn offline_add_keeps_source() {
    let mut env = Env::new("offline-add");
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let url = format!("http://127.0.0.1:{port}/{SECRET}");
    let added = calendar::add(&mut env.ctx, &url, window(), &open, &TimeZone::UTC, &keep).unwrap();
    assert_eq!(added.outcome.status, SyncStatus::Offline);
    assert_eq!(calendar::list(&env.ctx).unwrap().len(), 1);
}

#[test]
fn changed_feed_is_refetched() {
    let mut env = Env::new("changed");
    let srv = Server::start(two_days());
    calendar::add(
        &mut env.ctx,
        &srv.url(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap();
    srv.set_body(feed(&[("b", "20261210T120000", "Review B")]));
    let out = env.sync(&open);
    assert_eq!(out[0].status, SyncStatus::Fetched);
    assert_eq!(env.titles(), ["Review B"]);
}

#[test]
fn bad_body_keeps_old_cache_and_events() {
    let mut env = Env::new("bad");
    let srv = Server::start(two_days());
    let id = calendar::add(
        &mut env.ctx,
        &srv.url(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap()
    .outcome
    .source_id;
    srv.set_body("not a calendar".into());
    let out = env.sync(&open);
    assert_eq!(out[0].status, SyncStatus::ParseError);
    assert_eq!(env.events().len(), 2);
    assert_eq!(std::fs::read_to_string(env.cache(id)).unwrap(), two_days());
    let src = calendar::source(env.ctx.db.conn(), id).unwrap().unwrap();
    assert_eq!(src.etag.as_deref(), Some("\"v1\""));
}

#[test]
fn remove_deletes_cache() {
    let mut env = Env::new("remove");
    let srv = Server::start(two_days());
    let id = calendar::add(
        &mut env.ctx,
        &srv.url(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap()
    .outcome
    .source_id;
    assert!(env.cache(id).exists());
    // Leftovers of a fetch cut short by a process exit.
    let tmp = env.cache(id).with_extension("tmp");
    let headers = env.cache(id).with_extension("headers");
    std::fs::write(&tmp, "x").unwrap();
    std::fs::write(&headers, "x").unwrap();
    assert!(calendar::remove(&env.ctx, id).unwrap());
    assert!(!env.cache(id).exists());
    assert!(!tmp.exists() && !headers.exists());
    assert_eq!(env.events(), []);
    assert!(!calendar::remove(&env.ctx, id).unwrap());
}

#[test]
fn list_never_shows_path() {
    let mut env = Env::new("list");
    let srv = Server::start(two_days());
    let input = format!(
        "http://user:pw@127.0.0.1:{}/{SECRET}/feed.ics?k={SECRET}",
        srv.port
    );
    let added =
        calendar::add(&mut env.ctx, &input, window(), &open, &TimeZone::UTC, &keep).unwrap();
    assert!(added.userinfo_stripped);
    let list = calendar::list(&env.ctx).unwrap();
    assert_eq!(list.len(), 1);
    let shown = format!("{list:?}");
    assert!(!shown.contains(SECRET), "{shown}");
    assert!(!shown.contains("feed.ics"), "{shown}");
    assert!(!shown.contains("pw"), "{shown}");
    assert_eq!(list[0].url, format!("http://127.0.0.1:{}/…", srv.port));
    assert_eq!(list[0].events, 2);
    assert_eq!(list[0].last_status.as_deref(), Some("fetched"));
    let src = calendar::source(env.ctx.db.conn(), added.outcome.source_id)
        .unwrap()
        .unwrap();
    assert!(!format!("{src:?}").contains(SECRET));
}

#[test]
fn not_modified_without_cache_recovers() {
    let mut env = Env::new("nocache");
    let srv = Server::start(two_days());
    let id = calendar::add(
        &mut env.ctx,
        &srv.url(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap()
    .outcome
    .source_id;
    std::fs::remove_file(env.cache(id)).unwrap();
    let out = env.sync(&open);
    assert_eq!(out[0].status, SyncStatus::Fetched);
    let req = srv.requests().pop().unwrap();
    assert!(!req.to_ascii_lowercase().contains("if-none-match"), "{req}");
    assert!(env.cache(id).exists());
    assert_eq!(env.events().len(), 2);
}

#[test]
fn offline_without_cache_clears_validators() {
    let mut env = Env::new("clear");
    let srv = Server::start(two_days());
    let id = calendar::add(
        &mut env.ctx,
        &srv.url(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap()
    .outcome
    .source_id;
    std::fs::remove_file(env.cache(id)).unwrap();
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    env.ctx
        .db
        .conn()
        .execute(
            "UPDATE calendar_sources SET url = ?1 WHERE id = ?2",
            rusqlite::params![format!("http://127.0.0.1:{port}/{SECRET}"), id],
        )
        .unwrap();
    assert_eq!(env.sync(&open)[0].status, SyncStatus::Offline);
    let src = calendar::source(env.ctx.db.conn(), id).unwrap().unwrap();
    assert_eq!((src.etag, src.last_modified), (None, None));
}

#[test]
fn cache_dir_failure_is_a_status_and_sync_continues() {
    let mut env = Env::new("cacheerr");
    let srv = Server::start(two_days());
    calendar::add(
        &mut env.ctx,
        &srv.url(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap();
    let path = env.root.join("cal.ics");
    write(&path, &two_days());
    calendar::add(
        &mut env.ctx,
        path.to_str().unwrap(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap();
    let dir = env.root.join("data").join("calendar");
    std::fs::remove_dir_all(&dir).unwrap();
    let elsewhere = env.root.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &dir).unwrap();
    let out = env.sync(&open);
    assert_eq!(out[0].status, SyncStatus::CacheError);
    assert_eq!(out[1].status, SyncStatus::Fetched);
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    let src = calendar::source(env.ctx.db.conn(), out[0].source_id)
        .unwrap()
        .unwrap();
    assert_eq!(src.last_status.as_deref(), Some("cache_error"));
}

/// One test owns the process-wide sync flag, so no other test calls spawn.
#[test]
fn spawn_sync_if_due_runs_one_at_a_time() {
    let mut env = Env::new("spawn");
    let srv = Server::start(two_days());
    calendar::add(
        &mut env.ctx,
        &srv.url(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap();
    let db_path = env.root.join("data").join("lazytrack.db");
    let cutoff = env.ctx.config.day_cutoff;
    let spawn = |at: Instant| {
        calendar::spawn_sync_if_due(
            db_path.clone(),
            window(),
            BTreeSet::default(),
            at,
            cutoff,
            TimeZone::UTC,
            Box::new(keep),
        )
    };
    // `add` stamped the attempt at `now`: not due yet.
    assert!(spawn(now()).is_none());
    let later = |n: i32| Instant {
        utc: now().utc + calendar::SYNC_EVERY * n,
        offset: now().offset,
    };
    srv.set_body(feed(&[("a", "20261209T120000", "Standup A")]));
    let hold = srv.hold();
    let h = spawn(later(1)).unwrap();
    // The first sync is stuck on the held server: a second one must not start.
    assert!(spawn(later(2)).is_none());
    drop(hold);
    let out = h.join().unwrap().unwrap();
    assert_eq!(out[0].status, SyncStatus::Fetched);
    assert_eq!(env.titles(), ["Standup A"]);
    // The flag is clear again once the thread ended.
    let h = spawn(later(3)).unwrap();
    assert_eq!(
        h.join().unwrap().unwrap()[0].status,
        SyncStatus::NotModified
    );
}

/// Review Focus 3: offline at the first `calendar add`, through the binary.
#[test]
fn add_offline_url_saves_source_and_exits_nonzero() {
    let env = Env::new("cli-offline");
    let dir = &env.root;
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let url = format!("http://127.0.0.1:{port}/{SECRET}/feed.ics");
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_lazytrack"))
            .args(args)
            .env("HOME", dir)
            .env("XDG_DATA_HOME", dir.join("xdg-data"))
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("XDG_STATE_HOME", dir.join("state"))
            .env("XDG_CACHE_HOME", dir.join("cache"))
            .env("LAZYTRACK_NO_UPDATE_CHECK", "1")
            .output()
            .unwrap()
    };
    let db = dir.join("cli").join("lazytrack.db");
    let db = db.to_str().unwrap();
    let out = run(&["--db", db, "calendar", "add", &url]);
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("fetch failed, will retry"), "{stderr}");
    for text in [&stdout, &stderr] {
        assert!(!text.contains(SECRET), "{text}");
    }
    let out = run(&["--db", db, "calendar", "list"]);
    assert!(out.status.success());
    let listed = String::from_utf8_lossy(&out.stdout);
    assert!(listed.starts_with("1\turl\t"), "{listed}");
    assert!(listed.contains("offline"), "{listed}");
    assert!(!listed.contains(SECRET), "{listed}");
}

#[test]
fn list_hides_file_path() {
    let mut env = Env::new("list-file");
    let path = env.root.join("private-name.ics");
    write(&path, &two_days());
    calendar::add(
        &mut env.ctx,
        path.to_str().unwrap(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap();
    let listed = calendar::list(&env.ctx).unwrap();
    assert_eq!(listed[0].url, "file");
}

#[test]
fn add_canonicalizes_file_path() {
    let mut env = Env::new("canon");
    std::fs::create_dir_all(env.root.join("sub")).unwrap();
    let path = env.root.join("cal.ics");
    write(&path, &two_days());
    let roundabout = env.root.join("sub").join("..").join("cal.ics");
    let id = calendar::add(
        &mut env.ctx,
        roundabout.to_str().unwrap(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap()
    .outcome
    .source_id;
    let src = calendar::source(env.ctx.db.conn(), id).unwrap().unwrap();
    assert_eq!(
        Path::new(src.url.expose()),
        std::fs::canonicalize(&path).unwrap()
    );
}

/// Events and validators are committed before the cache rename; a failed rename
/// keeps the events but drops the validators, so the next fetch asks for the body.
#[test]
fn cache_rename_failure_keeps_events_clears_validators() {
    let mut env = Env::new("rename-fail");
    let srv = Server::start(two_days());
    let id = calendar::add(
        &mut env.ctx,
        &srv.url(),
        window(),
        &open,
        &TimeZone::UTC,
        &keep,
    )
    .unwrap()
    .outcome
    .source_id;
    // A non-empty directory where the cache file goes: the rename cannot replace it.
    let cache = env.cache(id);
    std::fs::remove_file(&cache).unwrap();
    std::fs::create_dir_all(cache.join("block")).unwrap();
    srv.set_body(feed(&[("a", "20261209T120000", "Standup A")]));
    let out = env.sync(&open);
    assert_eq!(out[0].status, SyncStatus::CacheError);
    assert_eq!(env.titles(), ["Standup A"]);
    let src = calendar::source(env.ctx.db.conn(), id).unwrap().unwrap();
    assert_eq!(src.etag, None);
    assert_eq!(src.last_modified, None);
    assert_eq!(src.last_status.as_deref(), Some("cache_error"));
}
