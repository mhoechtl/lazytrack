//! Incremental ingest of sensor logs (contract S5) and the queries other features use.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rusqlite::Connection;
use serde_json::{Map, Value};

use super::logic::{Close, Open, Pass};
use super::model::{Backlog, IngestStats, Redact, SOURCE_PREFIX, WindowFacts};
use super::store::{self, NewRow, Offset};
use crate::core::error::{Error, Result};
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

/// Read every listed sensor's new lines into `events`, each file's rows and offset in
/// one transaction. Fully read day files before today (UTC) are marked done and never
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
    let mut pass = Pass::new(pulse_s, store::open_states(conn, &source)?);
    let today = sensorlog::utc_date(now);
    for file in sensorlog::list_day_files(sdir).map_err(log_err)? {
        ingest_file(
            conn, sensor, &source, &file, today, &mut pass, redact, stats,
        )?;
    }
    let tx = conn.transaction()?;
    let from = pass.oldest_open().unwrap_or(now.as_millisecond());
    pass.add_covs(store::coverage_rows(&tx, sensor, from)?);
    let closed = pass.finish(now.as_millisecond());
    apply_closes(&tx, &source, &closed, stats)?;
    for c in pass.take_dirty() {
        store::save_coverage(&tx, sensor, &c)?;
    }
    tx.commit()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn ingest_file(
    conn: &mut Connection,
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
    let start = sensorlog::start_offset(stored.map(|o| (o.inode, o.consumed)), inode, meta.len());
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    let chunk = sensorlog::parse_chunk(&buf);
    let consumed = u64::try_from(chunk.consumed).unwrap_or(0);
    let read = u64::try_from(buf.len()).unwrap_or(0);

    let tx = conn.transaction()?;
    let first = chunk.lines.iter().map(|l| l.ts_ms).min();
    let from = [first, pass.oldest_open()].into_iter().flatten().min();
    if let Some(from) = from {
        pass.add_covs(store::coverage_rows(
            &tx,
            sensor,
            from - COVERAGE_LOOKBACK_MS,
        )?);
    }
    for line in &chunk.lines {
        apply_line(&tx, source, line, pass, redact, stats)?;
    }
    for c in pass.take_dirty() {
        store::save_coverage(&tx, sensor, &c)?;
    }
    let offset = Offset {
        inode,
        consumed: start + consumed,
        done: file.date < today && consumed == read && !chunk.unsupported,
        unsupported: chunk.unsupported,
    };
    store::set_offset(&tx, sensor, &file.name, &offset)?;
    tx.commit()?;
    stats.corrupt += chunk.corrupt;
    stats.unsupported += usize::from(chunk.unsupported);
    Ok(())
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
