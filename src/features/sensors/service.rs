//! Incremental ingest of sensor logs (contract S5) and the queries other features use.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Map, Value};

use super::logic::{Close, Open, Pass};
use super::model::{Backlog, FocusInterval, IngestStats, Redact, SOURCE_PREFIX, WindowFacts};
use super::store::{self, NewRow, Offset};
use crate::core::error::{Error, Result};
use crate::core::hash::fnv1a64;
use crate::core::time::Instant;
use crate::sensorlog::{self, CONTRACT, DEFAULT_PULSE_S, DayFile, Line, Shape};

/// Coverage rows ending this long before a chunk's first line are loaded too, so a
/// re-read pulse lands in its existing row instead of a new one.
const COVERAGE_LOOKBACK_MS: i64 = 2 * 60 * 60 * 1000;

fn log_err(e: sensorlog::Error) -> Error {
    match e {
        sensorlog::Error::Io(e) => Error::Io(e),
        // Display is text-free by contract.
        other => Error::Io(std::io::Error::other(other.to_string())),
    }
}

fn facts(data: &Map<String, Value>) -> WindowFacts<'_> {
    let text = |k: &str| data.get(k).and_then(Value::as_str);
    WindowFacts {
        app: text("app").unwrap_or_default(),
        title: text("title").unwrap_or_default(),
        domain: text("domain"),
    }
}

/// Read every listed sensor's new lines into `events`, each sensor's rows and offsets
/// in one transaction. Fully read day files before today (UTC) are marked done and never
/// opened again. Sensors not in `sensors` are not read.
pub fn ingest(
    conn: &mut Connection,
    dir: &Path,
    sensors: &[&str],
    now: jiff::Timestamp,
    redact: Redact<'_>,
) -> Result<IngestStats> {
    let mut stats = IngestStats::default();
    for sensor in sensors {
        let sdir = dir.join(sensor);
        if !sdir.is_dir() {
            continue;
        }
        let pulse_s = match sensorlog::read_manifest(&sdir) {
            Some(m) if m.contract > CONTRACT => {
                stats.unsupported += 1;
                continue;
            }
            Some(m) => m.pulse_s,
            None => DEFAULT_PULSE_S,
        };
        ingest_sensor(conn, sensor, &sdir, pulse_s, now, redact, &mut stats)?;
    }
    Ok(stats)
}

/// One sensor in one `IMMEDIATE` transaction: open states and offsets are read under
/// the write lock, so two lazytrack processes ingesting at once cannot close a state
/// from a stale view or insert the same line twice; the second waits for the first.
fn ingest_sensor(
    conn: &mut Connection,
    sensor: &str,
    sdir: &Path,
    pulse_s: u32,
    now: jiff::Timestamp,
    redact: Redact<'_>,
    stats: &mut IngestStats,
) -> Result<()> {
    let source = format!("{SOURCE_PREFIX}{sensor}");
    let today = sensorlog::utc_date(now);
    let files = sensorlog::list_day_files(sdir).map_err(log_err)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut pass = Pass::new(pulse_s, store::open_states(&tx, &source)?);
    let mut file_stats = IngestStats::default();
    for file in &files {
        ingest_file(
            &tx,
            sensor,
            &source,
            file,
            today,
            &mut pass,
            redact,
            &mut file_stats,
        )?;
    }
    let from = pass.oldest_open().unwrap_or(now.as_millisecond());
    pass.add_covs(store::coverage_rows(&tx, sensor, from)?);
    let closed = pass.finish(now.as_millisecond());
    apply_closes(&tx, &source, &closed, &mut file_stats)?;
    for c in pass.take_dirty() {
        store::save_coverage(&tx, sensor, &c)?;
    }
    tx.commit()?;
    stats.merge(file_stats);
    Ok(())
}

/// Bytes before a stored offset that must still match for the file to be the one read
/// before (the inode alone is not enough: a deleted file's inode is often reused).
const TAIL_BYTES: u64 = 256;

#[allow(clippy::too_many_arguments)]
fn ingest_file(
    conn: &Connection,
    sensor: &str,
    source: &str,
    file: &DayFile,
    today: jiff::civil::Date,
    pass: &mut Pass,
    redact: Redact<'_>,
    stats: &mut IngestStats,
) -> Result<()> {
    let stored = store::offset(conn, sensor, &file.name)?;
    if stored.as_ref().is_some_and(|o| o.done) {
        return Ok(());
    }
    let mut f = match File::open(&file.path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let meta = f.metadata()?;
    let inode = meta.ino();
    let tail = stored.as_ref().map_or(0, |o| o.tail);
    let mut start =
        sensorlog::start_offset(stored.map(|o| (o.inode, o.consumed)), inode, meta.len());
    let mut back = start.min(TAIL_BYTES);
    let mut buf = read_from(&mut f, start - back)?;
    if start > 0 && fnv1a64(&buf[..to_usize(back)]) != tail {
        (start, back) = (0, 0);
        buf = read_from(&mut f, 0)?;
    }
    let body = &buf[to_usize(back)..];
    let chunk = sensorlog::parse_chunk(body);
    let end = to_usize(back) + chunk.consumed;
    let new_tail = fnv1a64(&buf[end.saturating_sub(to_usize(TAIL_BYTES))..end]);
    let consumed = u64::try_from(chunk.consumed).unwrap_or(0);
    let read = u64::try_from(body.len()).unwrap_or(0);

    let first = chunk.lines.iter().map(|l| l.ts_ms).min();
    let from = [first, pass.oldest_open()].into_iter().flatten().min();
    if let Some(from) = from {
        pass.add_covs(store::coverage_rows(
            conn,
            sensor,
            from - COVERAGE_LOOKBACK_MS,
        )?);
    }
    for line in &chunk.lines {
        apply_line(conn, source, line, pass, redact, stats)?;
    }
    for c in pass.take_dirty() {
        store::save_coverage(conn, sensor, &c)?;
    }
    let offset = Offset {
        inode,
        consumed: start + consumed,
        tail: new_tail,
        done: file.date < today && consumed == read && !chunk.unsupported,
        unsupported: chunk.unsupported,
    };
    store::set_offset(conn, sensor, &file.name, &offset)?;
    stats.corrupt += chunk.corrupt;
    stats.unsupported += usize::from(chunk.unsupported);
    Ok(())
}

fn to_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

/// The rest of `f` from byte `pos`.
fn read_from(f: &mut File, pos: u64) -> Result<Vec<u8>> {
    f.seek(SeekFrom::Start(pos))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    Ok(buf)
}

fn apply_line(
    conn: &Connection,
    source: &str,
    line: &Line,
    pass: &mut Pass,
    redact: Redact<'_>,
    stats: &mut IngestStats,
) -> Result<()> {
    if line.shape == Shape::Pulse {
        pass.pulse(&line.boot, line.ts_ms);
        return Ok(());
    }
    // A line marked redacted stays so whatever its data holds; a window passes the
    // matching rules again.
    let rule = line.redact_rule.or_else(|| {
        (line.stream == "window")
            .then(|| redact(&facts(&line.data)))
            .flatten()
    });
    if let Some(state) = store::text_state(conn, source, &line.id)? {
        // Re-read or carried copy: may only drop text, never restore it or reclose.
        if let Some(r) = rule
            && state == 0
            && store::redact(conn, source, &line.id, r)?
        {
            stats.updated += 1;
            stats.redacted += 1;
        }
        return Ok(());
    }
    let data_json = if rule.is_some() {
        "{}".to_owned()
    } else {
        serde_json::to_string(&line.data).map_err(|e| log_err(e.into()))?
    };
    let duration_ms = match line.shape {
        Shape::Span => line.dur_ms,
        // Instants get 0, so `duration_ms IS NULL` means an open state.
        Shape::Point => Some(0),
        Shape::State | Shape::Pulse => None,
    };
    store::insert(
        conn,
        &NewRow {
            source,
            ext_id: &line.id,
            kind: &line.stream,
            ts: line.ts_ms,
            off: line.off_s,
            duration_ms,
            boot: &line.boot,
            data_json: &data_json,
            redact_rule: rule,
        },
    )?;
    stats.inserted += 1;
    stats.redacted += usize::from(rule.is_some());
    stats.touched_ts.push((line.ts_ms, line.off_s));
    let event = line.data.get("event").and_then(Value::as_str);
    let closed = match (line.shape, event) {
        (Shape::State, _) => pass
            .state(
                &line.stream,
                Open {
                    ext_id: line.id.clone(),
                    ts: line.ts_ms,
                    off: line.off_s,
                },
            )
            .into_iter()
            .collect(),
        (Shape::Point, Some("start")) => pass.start(&line.boot, line.ts_ms),
        (Shape::Point, Some("stop")) => pass.stop(&line.boot, line.ts_ms),
        _ => Vec::new(),
    };
    apply_closes(conn, source, &closed, stats)
}

fn apply_closes(
    conn: &Connection,
    source: &str,
    closed: &[Close],
    stats: &mut IngestStats,
) -> Result<()> {
    for c in closed {
        store::set_duration(conn, source, &c.ext_id, c.dur)?;
        stats.touched_ts.push((c.ts, c.off));
    }
    Ok(())
}

/// Redact stored sensor windows a rule now makes private (D9). Returns rows redacted.
pub fn scrub(conn: &Connection, redact: Redact<'_>) -> Result<usize> {
    let mut n = 0;
    for (id, json) in store::unredacted_windows(conn)? {
        let data: Map<String, Value> = serde_json::from_str(&json).unwrap_or_default();
        if let Some(rule) = redact(&facts(&data)) {
            store::redact_id(conn, id, rule)?;
            n += 1;
        }
    }
    Ok(n)
}

/// Whether rule `rule` already redacted stored windows (their text is gone for good).
pub fn redacted_by(conn: &Connection, rule: i64) -> Result<bool> {
    store::redacted_by(conn, rule)
}

/// Coverage rows overlapping `[from_ms, to_ms)`, oldest first: when sensors were alive.
pub fn coverage(conn: &Connection, from_ms: i64, to_ms: i64) -> Result<Vec<(i64, i64)>> {
    store::coverage_between(conn, from_ms, to_ms)
}

/// Committed offset of one day file; equal to the file length means fully read.
pub fn ingested_len(conn: &Connection, sensor: &str, file: &str) -> Result<Option<u64>> {
    Ok(store::offset(conn, sensor, file)?.map(|o| o.consumed))
}

/// Per sensor dir under `dir`: bytes not yet ingested, and whether reading is stopped at
/// a newer-contract line.
pub fn backlog(conn: &Connection, dir: &Path) -> Result<Vec<Backlog>> {
    let mut out = Vec::new();
    for sensor in sensorlog::list_sensors(dir).map_err(log_err)? {
        let mut b = Backlog {
            sensor: sensor.clone(),
            unread_bytes: 0,
            unsupported: false,
        };
        for f in sensorlog::list_day_files(&dir.join(&sensor)).map_err(log_err)? {
            match store::offset(conn, &sensor, &f.name)? {
                Some(o) if o.done => {}
                Some(o) => {
                    b.unread_bytes += f.len.saturating_sub(o.consumed);
                    b.unsupported |= o.unsupported;
                }
                None => b.unread_bytes += f.len,
            }
        }
        out.push(b);
    }
    Ok(out)
}

/// `(rows stored under fail-closed rule 0, all rows)` of `sensor`'s `window` events
/// since `since_ms`: the watcher redacts everything when its rules are unreadable.
pub fn fail_closed_share(conn: &Connection, sensor: &str, since_ms: i64) -> Result<(u64, u64)> {
    store::fail_closed_share(conn, sensor, since_ms)
}

fn instant(ms: i64, off: i32) -> Result<Instant> {
    Ok(Instant {
        utc: jiff::Timestamp::from_millisecond(ms)?,
        offset: jiff::tz::Offset::from_seconds(off)?,
    })
}

/// `[start, end)` of a stored row clipped to `[from, to)`: a closed row by its duration,
/// an open state up to the end of its coverage. `None` when nothing is left.
fn span_of(conn: &Connection, r: &store::Row, from: i64, to: i64) -> Result<Option<(i64, i64)>> {
    let end = if let Some(d) = r.duration_ms {
        r.ts + d
    } else {
        let sensor = r.source.strip_prefix(SOURCE_PREFIX).unwrap_or_default();
        store::coverage_end(conn, sensor, r.ts)?.unwrap_or(r.ts)
    };
    let (s, e) = (r.ts.max(from), end.min(to));
    Ok((s < e).then_some((s, e)))
}

/// Focused-window stretches in `[from_ms, to_ms)`, oldest first, clipped. A state with
/// empty `app` and `title` (no window focused) is not a focus.
pub fn focus_intervals(conn: &Connection, from_ms: i64, to_ms: i64) -> Result<Vec<FocusInterval>> {
    let mut out = Vec::new();
    for r in store::rows_of_kind(conn, "window", from_ms, to_ms)? {
        let Some((s, e)) = span_of(conn, &r, from_ms, to_ms)? else {
            continue;
        };
        let data: Map<String, Value> = serde_json::from_str(&r.data_json).unwrap_or_default();
        let text = |k: &str| {
            data.get(k)
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        let (app, title) = (text("app"), text("title"));
        if r.redact_rule_id.is_none() && app.is_none() && title.is_none() {
            continue;
        }
        out.push(FocusInterval {
            start: instant(s, r.off)?,
            end: instant(e, r.off)?,
            app,
            title,
            domain: text("domain"),
            workspace: text("workspace"),
            redact_rule_id: r.redact_rule_id,
        });
    }
    Ok(out)
}

/// Stretches in `[from_ms, to_ms)` when the user was away: `afk` states with
/// `status = "afk"` and `sleep` spans, merged and clipped, oldest first.
pub fn away_intervals(
    conn: &Connection,
    from_ms: i64,
    to_ms: i64,
) -> Result<Vec<(Instant, Instant)>> {
    let mut spans: Vec<(i64, i64, i32)> = Vec::new();
    for r in store::rows_of_kind(conn, "afk", from_ms, to_ms)? {
        let data: Map<String, Value> = serde_json::from_str(&r.data_json).unwrap_or_default();
        if data.get("status").and_then(Value::as_str) != Some("afk") {
            continue;
        }
        if let Some((s, e)) = span_of(conn, &r, from_ms, to_ms)? {
            spans.push((s, e, r.off));
        }
    }
    for r in store::rows_of_kind(conn, "sleep", from_ms, to_ms)? {
        if let Some((s, e)) = span_of(conn, &r, from_ms, to_ms)? {
            spans.push((s, e, r.off));
        }
    }
    spans.sort_unstable();
    let mut merged: Vec<(i64, i64, i32, i32)> = Vec::new();
    for (s, e, off) in spans {
        match merged.last_mut() {
            Some(last) if s <= last.1 => {
                if e > last.1 {
                    last.1 = e;
                    last.3 = off;
                }
            }
            _ => merged.push((s, e, off, off)),
        }
    }
    merged
        .into_iter()
        .map(|(s, e, so, eo)| Ok((instant(s, so)?, instant(e, eo)?)))
        .collect()
}
