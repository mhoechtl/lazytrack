//! Spool writer (`append`) and reader (`drain`).

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;

use super::model::{DrainStats, Source, SpoolLine};
use super::{logic, store};
use crate::core::error::Result;
use crate::core::xdg_dir;

/// A fully consumed `.jsonl` larger than this is rotated to `.rot`. Zero, so consumed
/// lines (raw text a later redact rule may have to hide) leave the disk once the
/// `.rot` passes `ROT_GRACE`, instead of waiting for the file to grow.
pub const ROTATE_BYTES: u64 = 0;
/// A drained `.rot` file is deleted only once untouched this long, so late writers that
/// opened it before the rename still get drained.
pub const ROT_GRACE: Duration = Duration::from_secs(60);

/// Spool directory under `XDG_DATA_HOME`, independent of `--db`.
pub fn dir() -> Result<PathBuf> {
    let base = xdg_dir(
        std::env::var_os("XDG_DATA_HOME"),
        std::env::var_os("HOME"),
        ".local/share",
    )?;
    Ok(base.join("lazytrack").join("spool"))
}

/// Append one encoded line with a single `O_APPEND` write. Invalid sources write nothing.
pub fn append(dir: &Path, source: &str, line: &[u8]) -> Result<()> {
    if !logic::valid_source(source) {
        return Ok(());
    }
    DirBuilder::new().mode(0o700).recursive(true).create(dir)?;
    let mut f = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(dir.join(format!("{source}.jsonl")))?;
    // One syscall on purpose; a short write leaves a corrupt line the reader skips.
    let _ = f.write(line)?;
    Ok(())
}

/// Drain tuning; tests shrink the thresholds.
pub struct DrainOpts {
    pub rotate_bytes: u64,
    pub rot_grace: Duration,
}

/// Rewrites a line before it is stored; `Some(rule id)` marks it redacted. Gets the source name,
/// so the spool stays source-agnostic.
pub type Scrub<'a> = &'a dyn Fn(&str, &mut SpoolLine) -> Option<i64>;

/// Move every complete spool line into `events` exactly once, passing each through
/// `scrub` first. A missing dir drains nothing.
pub fn drain(
    conn: &mut Connection,
    sources: &[Source],
    dir: &Path,
    now: jiff::Timestamp,
    scrub: Scrub<'_>,
) -> Result<DrainStats> {
    drain_with(
        conn,
        sources,
        dir,
        now,
        scrub,
        &DrainOpts {
            rotate_bytes: ROTATE_BYTES,
            rot_grace: ROT_GRACE,
        },
    )
}

fn drain_with(
    conn: &mut Connection,
    sources: &[Source],
    dir: &Path,
    now: jiff::Timestamp,
    scrub: Scrub<'_>,
    opts: &DrainOpts,
) -> Result<DrainStats> {
    let mut stats = DrainStats::default();
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(stats),
        Err(e) => return Err(e.into()),
    };
    let mut names: Vec<String> = entries
        .filter_map(std::result::Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| logic::source_of(n).is_some())
        .collect();
    names.sort();
    for name in names {
        let Some(reg) = logic::source_of(&name).and_then(|s| logic::registered(sources, s)) else {
            // Never stored; may hold raw text. Kept only through the rotation grace.
            let path = dir.join(&name);
            match fs::metadata(&path) {
                Ok(meta) if older_than(&meta, now, opts.rot_grace) => fs::remove_file(&path)?,
                Ok(_) => stats.unknown += 1,
                Err(_) => {}
            }
            continue;
        };
        let s = drain_file(conn, reg, dir, &name, now, scrub, opts)?;
        stats.inserted += s.inserted;
        stats.duplicates += s.duplicates;
        stats.corrupt += s.corrupt;
        stats.rotated += s.rotated;
    }
    Ok(stats)
}

fn drain_file(
    conn: &mut Connection,
    reg: &Source,
    dir: &Path,
    name: &str,
    now: jiff::Timestamp,
    scrub: Scrub<'_>,
    opts: &DrainOpts,
) -> Result<DrainStats> {
    let mut stats = DrainStats::default();
    let source = reg.name;
    let path = dir.join(name);
    let mut f = match File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(stats),
        Err(e) => return Err(e.into()),
    };
    let meta = f.metadata()?;
    let (inode, len) = (meta.ino(), meta.len());
    let start = logic::start_offset(store::get_offset(conn, name)?, inode, len);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    let chunk = logic::parse_chunk(&buf);
    let end = start + u64::try_from(chunk.consumed).unwrap_or(0);

    let tx = conn.transaction()?;
    for mut line in chunk.lines {
        let redact_rule = scrub(source, &mut line);
        let Some((data_json, stream)) = logic::vet(reg, &line.data_json) else {
            stats.corrupt += 1;
            continue;
        };
        line.data_json = data_json;
        if store::insert_event(&tx, source, &line, stream.as_deref(), redact_rule)? {
            stats.inserted += 1;
        } else {
            stats.duplicates += 1;
        }
    }
    store::set_offset(&tx, name, inode, end)?;
    tx.commit()?;
    stats.corrupt += chunk.corrupt;

    let fully_read = end == start + u64::try_from(buf.len()).unwrap_or(0);
    if name.strip_suffix(".jsonl").is_some() {
        if fully_read && end > opts.rotate_bytes {
            let rot = format!("{source}.{inode}.rot");
            fs::rename(&path, dir.join(&rot))?;
            let tx = conn.transaction()?;
            store::rename_offset(&tx, name, &rot)?;
            tx.commit()?;
            stats.rotated += 1;
        }
    } else if fully_read && older_than(&meta, now, opts.rot_grace) {
        fs::remove_file(&path)?;
        store::delete_offset(conn, name)?;
    }
    Ok(stats)
}

/// Spool files of known-format names that hold bytes not yet drained. Counts only.
pub fn pending(conn: &Connection, dir: &Path) -> Result<usize> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    let mut n = 0;
    for e in entries.filter_map(std::result::Result::ok) {
        let Ok(name) = e.file_name().into_string() else {
            continue;
        };
        let Ok(meta) = e.metadata() else { continue };
        if logic::source_of(&name).is_none() || !meta.is_file() {
            continue;
        }
        let start = logic::start_offset(store::get_offset(conn, &name)?, meta.ino(), meta.len());
        if start < meta.len() {
            n += 1;
        }
    }
    Ok(n)
}

fn older_than(meta: &fs::Metadata, now: jiff::Timestamp, grace: Duration) -> bool {
    let Ok(mtime) = jiff::Timestamp::new(meta.mtime(), 0) else {
        return false;
    };
    let grace_s = i64::try_from(grace.as_secs()).unwrap_or(i64::MAX);
    now.as_second() - mtime.as_second() > grace_s
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::db;
    use crate::core::time::Instant;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lt-spool-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn line(n: u32) -> Vec<u8> {
        let now = Instant {
            utc: jiff::Timestamp::from_millisecond(1_700_000_000_000).unwrap(),
            offset: jiff::tz::Offset::UTC,
        };
        logic::encode_line(format!(r#"{{"n":{n}}}"#).as_bytes(), now).unwrap()
    }

    fn count(c: &Connection) -> i64 {
        c.query_row("SELECT count(*) FROM events WHERE source='test'", [], |r| {
            r.get(0)
        })
        .unwrap()
    }

    const NO_SCRUB: Scrub<'static> = &|_, _| None;
    const TEST_SOURCES: &[Source] = &[Source {
        name: "test",
        fields: &["n", "kind"],
        stream: None,
    }];

    #[test]
    fn pending_counts_undrained_files() {
        let d = temp("pending");
        let mut db = db::open_in_memory().unwrap();
        assert_eq!(pending(db.conn(), &d).unwrap(), 0, "missing dir");
        append(&d, "test", &line(1)).unwrap();
        assert_eq!(pending(db.conn(), &d).unwrap(), 1);
        let now = jiff::Timestamp::from_millisecond(1_700_000_000_000).unwrap();
        drain_with(
            db.conn_mut(),
            TEST_SOURCES,
            &d,
            now,
            NO_SCRUB,
            &DrainOpts {
                rotate_bytes: u64::MAX,
                rot_grace: ROT_GRACE,
            },
        )
        .unwrap();
        assert_eq!(pending(db.conn(), &d).unwrap(), 0);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn unregistered_source_is_counted_then_deleted_after_grace() {
        let d = temp("unknown");
        append(&d, "stranger", &line(1)).unwrap();
        let mut db = db::open_in_memory().unwrap();
        let s = drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB).unwrap();
        assert_eq!((s.inserted, s.unknown), (0, 1));
        assert!(d.join("stranger.jsonl").exists());
        let later = t0()
            + jiff::SignedDuration::from_secs(i64::try_from(ROT_GRACE.as_secs()).unwrap() + 60);
        let s = drain(db.conn_mut(), TEST_SOURCES, &d, later, NO_SCRUB).unwrap();
        assert_eq!(s.unknown, 0);
        assert!(
            !d.join("stranger.jsonl").exists(),
            "deleted after the grace"
        );
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn unlisted_fields_are_dropped() {
        let d = temp("fields");
        let now = crate::core::time::Instant {
            utc: t0(),
            offset: jiff::tz::Offset::UTC,
        };
        let l = logic::encode_line(br#"{"n":1,"secret":"LTMARKER"}"#, now).unwrap();
        append(&d, "test", &l).unwrap();
        let mut db = db::open_in_memory().unwrap();
        drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB).unwrap();
        let data: String = db
            .conn()
            .query_row("SELECT data_json FROM events", [], |r| r.get(0))
            .unwrap();
        assert!(!data.contains("LTMARKER"), "{data}");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn scrub_rewrites_and_marks_redacted() {
        let d = temp("scrub");
        append(&d, "test", &line(1)).unwrap();
        append(&d, "test", &line(2)).unwrap();
        let mut db = db::open_in_memory().unwrap();
        let scrub: Scrub<'_> = &|src, l| {
            if src == "test" && l.data_json.contains("\"n\":1") {
                l.data_json = "{}".to_owned();
                return Some(4);
            }
            None
        };
        drain(db.conn_mut(), TEST_SOURCES, &d, t0(), scrub).unwrap();
        let rows: Vec<(String, i64)> = db
            .conn()
            .prepare("SELECT data_json, text_state FROM events ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(rows, [("{}".to_owned(), 1), (r#"{"n":2}"#.to_owned(), 0)]);
        fs::remove_dir_all(&d).unwrap();
    }

    fn t0() -> jiff::Timestamp {
        jiff::Timestamp::now()
    }

    #[test]
    fn consumed_lines_do_not_linger_in_the_spool() {
        let d = temp("linger");
        append(&d, "test", &line(1)).unwrap();
        let mut db = db::open_in_memory().unwrap();
        let now = t0();
        drain(db.conn_mut(), TEST_SOURCES, &d, now, NO_SCRUB).unwrap();
        assert!(!d.join("test.jsonl").exists());
        let later = now + jiff::SignedDuration::from_secs(3600);
        drain(db.conn_mut(), TEST_SOURCES, &d, later, NO_SCRUB).unwrap();
        assert_eq!(fs::read_dir(&d).unwrap().count(), 0);
        assert_eq!(count(db.conn()), 1);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn drain_twice_inserts_once() {
        let d = temp("twice");
        append(&d, "test", &line(1)).unwrap();
        append(&d, "test", &line(2)).unwrap();
        let mut db = db::open_in_memory().unwrap();
        assert_eq!(
            drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB)
                .unwrap()
                .inserted,
            2
        );
        assert_eq!(
            drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB)
                .unwrap()
                .inserted,
            0
        );
        assert_eq!(count(db.conn()), 2);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn partial_last_line_completed_later() {
        let d = temp("partial");
        let l2 = line(2);
        let (a, b) = l2.split_at(5);
        append(&d, "test", &line(1)).unwrap();
        append(&d, "test", a).unwrap();
        let mut db = db::open_in_memory().unwrap();
        drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB).unwrap();
        assert_eq!(count(db.conn()), 1);
        append(&d, "test", b).unwrap();
        drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB).unwrap();
        assert_eq!(count(db.conn()), 2);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn crash_before_offset_update_rolls_back() {
        let d = temp("crash");
        append(&d, "test", &line(1)).unwrap();
        append(&d, "test", &line(2)).unwrap();
        let mut db = db::open_in_memory().unwrap();
        db.conn()
            .execute_batch(
                "CREATE TEMP TRIGGER fi BEFORE INSERT ON spool_offsets BEGIN SELECT RAISE(ABORT, 'boom'); END;
                 CREATE TEMP TRIGGER fu BEFORE UPDATE ON spool_offsets BEGIN SELECT RAISE(ABORT, 'boom'); END;",
            )
            .unwrap();
        assert!(drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB).is_err());
        assert_eq!(count(db.conn()), 0);
        db.conn()
            .execute_batch("DROP TRIGGER fi; DROP TRIGGER fu;")
            .unwrap();
        drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB).unwrap();
        assert_eq!(count(db.conn()), 2);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn duplicate_delivery_absorbed() {
        let d = temp("dup");
        append(&d, "test", &line(1)).unwrap();
        let mut db = db::open_in_memory().unwrap();
        drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB).unwrap();
        db.conn().execute("DELETE FROM spool_offsets", []).unwrap();
        let s = drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB).unwrap();
        assert_eq!((s.inserted, s.duplicates), (0, 1));
        assert_eq!(count(db.conn()), 1);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn replaced_or_truncated_file_rereads_from_start() {
        let d = temp("replace");
        let keep = DrainOpts {
            rotate_bytes: u64::MAX,
            rot_grace: ROT_GRACE,
        };
        let drain = |c: &mut Connection, srcs: &[Source], d: &Path, now, s| {
            drain_with(c, srcs, d, now, s, &keep)
        };
        for n in 1..=3 {
            append(&d, "test", &line(n)).unwrap();
        }
        let mut db = db::open_in_memory().unwrap();
        drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB).unwrap();
        let p = d.join("test.jsonl");
        fs::remove_file(&p).unwrap();
        append(&d, "test", &line(4)).unwrap();
        assert_eq!(
            drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB)
                .unwrap()
                .inserted,
            1
        );
        append(&d, "test", &line(5)).unwrap();
        drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB).unwrap();
        // Truncate in place: same inode, len below stored offset.
        let f = OpenOptions::new().write(true).open(&p).unwrap();
        f.set_len(0).unwrap();
        append(&d, "test", &line(6)).unwrap();
        assert_eq!(
            drain(db.conn_mut(), TEST_SOURCES, &d, t0(), NO_SCRUB)
                .unwrap()
                .inserted,
            1
        );
        assert_eq!(count(db.conn()), 6);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn rotation_while_writer_appends() {
        let d = temp("rotate");
        let opts = DrainOpts {
            rotate_bytes: 1,
            rot_grace: Duration::from_secs(60),
        };
        append(&d, "test", &line(1)).unwrap();
        let mut old = OpenOptions::new()
            .append(true)
            .open(d.join("test.jsonl"))
            .unwrap();
        let mut db = db::open_in_memory().unwrap();
        let now = t0();
        assert_eq!(
            drain_with(db.conn_mut(), TEST_SOURCES, &d, now, NO_SCRUB, &opts)
                .unwrap()
                .rotated,
            1
        );
        assert!(!d.join("test.jsonl").exists());
        old.write_all(&line(2)).unwrap();
        append(&d, "test", &line(3)).unwrap();
        drain_with(db.conn_mut(), TEST_SOURCES, &d, now, NO_SCRUB, &opts).unwrap();
        assert_eq!(count(db.conn()), 3);
        let rots = || {
            fs::read_dir(&d)
                .unwrap()
                .filter(|e| {
                    e.as_ref()
                        .unwrap()
                        .path()
                        .extension()
                        .is_some_and(|x| x == "rot")
                })
                .count()
        };
        assert!(rots() >= 1);
        let later = now + jiff::SignedDuration::from_secs(3600);
        drain_with(db.conn_mut(), TEST_SOURCES, &d, later, NO_SCRUB, &opts).unwrap();
        drain_with(db.conn_mut(), TEST_SOURCES, &d, later, NO_SCRUB, &opts).unwrap();
        assert_eq!(rots(), 0);
        let offset_rows: i64 = db
            .conn()
            .query_row(
                "SELECT count(*) FROM spool_offsets WHERE file LIKE '%.rot'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(offset_rows, 0);
        assert_eq!(count(db.conn()), 3);
        fs::remove_dir_all(&d).unwrap();
    }
}
