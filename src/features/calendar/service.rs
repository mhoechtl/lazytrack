//! Calendar use cases: add, list, remove and sync. A fetch failure is a status, not
//! an error: stored events stay and the next sync retries.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use jiff::ToSpan;
use jiff::tz::TimeZone;
use rusqlite::Connection;

use super::fetch::{self, FetchResult};
use super::ics::{self, MAX_FEED_BYTES};
use super::logic;
use super::model::{
    Added, Error, FetchState, NewEvent, Result, SecretUrl, Source, SourceKind, SourceView,
    SyncOutcome, SyncStatus,
};
use super::store;
use crate::core::ctx::Ctx;
use crate::core::time::{Cutoff, Day, Instant, day_of, day_span_any_offset};

/// How long after the last attempt a background sync is due.
pub const SYNC_EVERY: jiff::SignedDuration = jiff::SignedDuration::from_mins(30);

/// Most days one sync replaces; a guard against a malformed window.
const MAX_WINDOW_DAYS: usize = 64;

/// Set while this process runs a background sync.
static SYNCING: AtomicBool = AtomicBool::new(false);

/// Clears `SYNCING` when the background sync ends, however it ends.
struct SyncGuard;

impl Drop for SyncGuard {
    fn drop(&mut self) {
        SYNCING.store(false, Ordering::Release);
    }
}

/// The data dir: the directory of the database file.
fn data_dir(conn: &Connection) -> Result<PathBuf> {
    conn.path()
        .filter(|p| !p.is_empty())
        .and_then(|p| Path::new(p).parent())
        .map(Path::to_path_buf)
        .ok_or(Error::NoDataDir)
}

/// Title scrub: true when a redact rule hits the title, which is then stored as NULL.
pub type Redact = dyn Fn(&str) -> bool;

/// Stores a new source and syncs it once. When the first fetch fails the source
/// stays stored and the outcome says so; a later sync fills it.
pub fn add(
    ctx: &mut Ctx,
    input: &str,
    window: (Day, Day),
    frozen: &dyn Fn(Day) -> bool,
    tz: &TimeZone,
    redact: &Redact,
) -> Result<Added> {
    let (kind, url, userinfo_stripped) = logic::normalize_url(input)?;
    let now = ctx.clock.now();
    let cutoff = ctx.config.day_cutoff;
    let conn = ctx.db.conn_mut();
    data_dir(conn)?;
    let id = store::insert_source(conn, kind, &SecretUrl::new(url), now.utc.as_millisecond())?;
    let outcome = sync(conn, Some(id), window, frozen, now, cutoff, tz, redact)?
        .into_iter()
        .next()
        .unwrap_or(SyncOutcome {
            source_id: id,
            events: 0,
            status: SyncStatus::Offline,
        });
    Ok(Added {
        outcome,
        userinfo_stripped,
    })
}

/// Every source with a redacted address and its stored event count.
pub fn list(ctx: &Ctx) -> Result<Vec<SourceView>> {
    let conn = ctx.db.conn();
    store::sources(conn)?
        .into_iter()
        .map(|s| {
            Ok(SourceView {
                id: s.id,
                kind: s.kind,
                url: logic::redact_url(s.url.expose()),
                last_ok_ms: s.last_ok_ms,
                last_status: s.last_status,
                events: store::count_events(conn, s.id)?,
            })
        })
        .collect()
}

/// Deletes a source, its events (see [`store::delete_source`]) and its cache file.
/// False when there is no such source.
pub fn remove(ctx: &Ctx, id: i64) -> Result<bool> {
    let conn = ctx.db.conn();
    let found = store::delete_source(conn, id)?;
    if let Ok(dir) = data_dir(conn) {
        let cache = fetch::cache_path(&dir.join("calendar"), id);
        match std::fs::remove_file(cache) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(found)
}

/// Syncs one source (`id`) or all: fetch, parse, replace the events of the open days
/// in `window` (both ends included). Days where `frozen` holds are never touched.
/// Titles `redact` hits are stored as NULL.
#[allow(clippy::too_many_arguments)]
pub fn sync(
    conn: &mut Connection,
    id: Option<i64>,
    window: (Day, Day),
    frozen: &dyn Fn(Day) -> bool,
    now: Instant,
    cutoff: Cutoff,
    tz: &TimeZone,
    redact: &Redact,
) -> Result<Vec<SyncOutcome>> {
    // An unusable cache dir is a per-source status, not an error: file sources
    // still sync.
    let dir = fetch::cache_dir(&data_dir(conn)?);
    let sources = match id {
        Some(id) => store::source(conn, id)?.into_iter().collect(),
        None => store::sources(conn)?,
    };
    let days = open_days(window, frozen);
    sources
        .iter()
        .map(|s| {
            sync_one(
                conn,
                dir.as_deref(),
                s,
                window,
                &days,
                (tz, redact),
                now,
                cutoff,
            )
        })
        .collect()
}

/// Starts one background sync when no sync runs in this process and some source's
/// last attempt is older than `SYNC_EVERY`. The attempt is stamped before the thread
/// starts. The thread opens its own connection to `db_path`; `redact` is owned so it
/// can move there.
#[must_use]
pub fn spawn_sync_if_due(
    db_path: PathBuf,
    window: (Day, Day),
    frozen_days: BTreeSet<Day>,
    now: Instant,
    cutoff: Cutoff,
    tz: TimeZone,
    redact: Box<dyn Fn(&str) -> bool + Send>,
) -> Option<JoinHandle<Result<Vec<SyncOutcome>>>> {
    if SYNCING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return None;
    }
    let guard = SyncGuard;
    let mut db = crate::core::db::open(&db_path).ok()?;
    if !stamp_if_due(db.conn_mut(), now).ok()? {
        return None;
    }
    drop(db);
    Some(std::thread::spawn(move || {
        let _guard = guard;
        let mut db = crate::core::db::open(&db_path)?;
        sync(
            db.conn_mut(),
            None,
            window,
            &|d| frozen_days.contains(&d),
            now,
            cutoff,
            &tz,
            &*redact,
        )
    }))
}

/// Stamps `last_attempt_ms` on every source when any is due. True when due. The
/// check and the stamp run under one write lock (`BEGIN IMMEDIATE`), so of two
/// processes only one sees the sources due.
fn stamp_if_due(conn: &mut Connection, now: Instant) -> Result<bool> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let now_ms = now.utc.as_millisecond();
    let every = i64::try_from(SYNC_EVERY.as_millis()).unwrap_or(i64::MAX);
    let sources = store::sources(&tx)?;
    let due = sources
        .iter()
        .any(|s| s.last_attempt_ms.is_none_or(|t| now_ms - t >= every));
    if due {
        for s in &sources {
            store::set_last_attempt(&tx, s.id, now_ms)?;
        }
    }
    tx.commit()?;
    Ok(due)
}

/// Days in `window` (both ends included) that are not frozen.
fn open_days(window: (Day, Day), frozen: &dyn Fn(Day) -> bool) -> Vec<Day> {
    let mut out = Vec::new();
    let mut d = window.0.0;
    while d <= window.1.0 && out.len() < MAX_WINDOW_DAYS {
        if !frozen(Day(d)) {
            out.push(Day(d));
        }
        d = d.saturating_add(1.day());
    }
    out
}

/// Parsed rows and the guessed owner address.
type Rows = (Vec<NewEvent>, Option<String>);

/// What reading a source gave: its status and, when usable, its rows.
type Outcome = (SyncStatus, Option<Rows>);

#[allow(clippy::too_many_arguments)]
fn sync_one(
    conn: &mut Connection,
    dir: Option<&Path>,
    src: &Source,
    window: (Day, Day),
    days: &[Day],
    (tz, redact): (&TimeZone, &Redact),
    now: Instant,
    cutoff: Cutoff,
) -> Result<SyncOutcome> {
    let now_ms = now.utc.as_millisecond();
    let mut state = FetchState {
        etag: src.etag.clone(),
        last_modified: src.last_modified.clone(),
        last_attempt_ms: Some(now_ms),
        last_ok_ms: src.last_ok_ms,
        last_status: None,
    };
    let parse = |text: Option<String>, status| match text {
        None => (SyncStatus::Offline, None),
        Some(t) => match events_of(&t, window, tz, cutoff, redact) {
            Some(rows) => (status, Some(rows)),
            None => (SyncStatus::ParseError, None),
        },
    };
    let (status, rows) = match (src.kind, dir) {
        (SourceKind::File, _) => parse(
            read_bounded(Path::new(src.url.expose())),
            SyncStatus::Fetched,
        ),
        (SourceKind::Url, None) => (SyncStatus::CacheError, None),
        (SourceKind::Url, Some(dir)) => sync_url(dir, src, &mut state, &parse),
    };
    if status == SyncStatus::Offline && src.kind == SourceKind::Url {
        // No cache to revalidate: the next fetch must ask for the full body.
        state.etag = None;
        state.last_modified = None;
    }
    if status.reached() && rows.is_some() {
        state.last_ok_ms = Some(now_ms);
    }
    state.last_status = Some(status.code().to_owned());
    let tx = conn.transaction()?;
    let mut stored = 0;
    if let Some((evs, owner)) = &rows {
        store::replace_events(&tx, src.id, days, evs)?;
        store::set_owner_email(&tx, src.id, owner.as_deref())?;
        stored = evs.iter().filter(|e| days.contains(&e.day)).count();
    }
    store::set_fetch_state(&tx, src.id, &state)?;
    tx.commit()?;
    Ok(SyncOutcome {
        source_id: src.id,
        events: stored,
        status,
    })
}

/// Fetches a URL source into its cache dir. A new body replaces the cache (and its
/// validators go into `state`) only once it parsed; otherwise the old cache and
/// validators stay. Without a cache file no validators are sent.
fn sync_url(
    dir: &Path,
    src: &Source,
    state: &mut FetchState,
    parse: &dyn Fn(Option<String>, SyncStatus) -> Outcome,
) -> Outcome {
    let cache = fetch::cache_path(dir, src.id);
    let tmp = dir.join(format!("{}.tmp", src.id));
    let _cleanup = fetch::TempFiles(vec![tmp.clone()]);
    let mut req = src.clone();
    if !cache.is_file() {
        req.etag = None;
        req.last_modified = None;
    }
    match fetch::fetch(&req, &tmp) {
        FetchResult::Fresh {
            etag,
            last_modified,
        } => {
            let Some(text) = read_bounded(&tmp) else {
                return (SyncStatus::ParseError, None);
            };
            let read = parse(Some(text), SyncStatus::Fetched);
            if read.1.is_none() {
                return read;
            }
            if std::fs::rename(&tmp, &cache).is_err() {
                return (SyncStatus::CacheError, None);
            }
            state.etag = etag;
            state.last_modified = last_modified;
            read
        }
        FetchResult::NotModified => parse(read_bounded(&cache), SyncStatus::NotModified),
        FetchResult::Failed => parse(read_bounded(&cache), SyncStatus::Cached),
    }
}

/// The file's text, or `None` when unreadable, not UTF-8 or over `MAX_FEED_BYTES`.
fn read_bounded(path: &Path) -> Option<String> {
    let f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(u64::try_from(MAX_FEED_BYTES).ok()? + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_FEED_BYTES {
        return None;
    }
    String::from_utf8(buf).ok()
}

/// Kept occurrences around `window` as rows, each on its tracking day by the local
/// offset at its start, plus the guessed owner address. A redacted title is `None`. `None` when the text does not
/// parse.
fn events_of(
    text: &str,
    window: (Day, Day),
    tz: &TimeZone,
    cutoff: Cutoff,
    redact: &Redact,
) -> Option<(Vec<NewEvent>, Option<String>)> {
    let from = day_span_any_offset(window.0, cutoff).ok()?.0;
    let to = day_span_any_offset(window.1, cutoff).ok()?.1;
    let from = jiff::Timestamp::from_millisecond(from).ok()?;
    let to = jiff::Timestamp::from_millisecond(to).ok()?;
    let parsed = ics::parse(text, tz, from, to).ok()?;
    let owner = logic::owner_email(&parsed.occurrences);
    let events = parsed
        .occurrences
        .iter()
        .filter_map(|o| {
            let tentative = logic::keep(o, owner.as_deref())?;
            let at = Instant {
                utc: o.start,
                offset: tz.to_offset(o.start),
            };
            Some(NewEvent {
                uid: o.details.uid.to_string(),
                recurrence_ms: o.recurrence_ms,
                start_ms: o.start.as_millisecond(),
                end_ms: o.end.as_millisecond(),
                title: o.details.summary.clone().filter(|t| !redact(t)),
                tentative,
                day: day_of(at, cutoff),
            })
        })
        .collect();
    Some((events, owner))
}
