//! Reader helpers for consumers (contract S5): chunk parsing, resume offsets, and the
//! only sensor-file operations other code needs (list, newest timestamp, remove a day).

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::Result;
use super::line::{Line, Parsed, parse};
use super::paths::{date_of_file, day_file_name};
#[cfg(test)]
use super::{Manifest, Shape, Writer, encode};

/// Complete lines of one read, and how far they reach.
#[derive(Debug, Default)]
pub struct Chunk {
    pub lines: Vec<Line>,
    /// Bytes through the last consumed `\n`; the next read starts here.
    pub consumed: usize,
    pub corrupt: usize,
    /// Reading stopped before a line of a newer contract.
    pub unsupported: bool,
}

/// Parse every complete line of `bytes`. A torn last line is left for the next pass; a
/// corrupt line is consumed and counted; a newer-contract line stops the chunk before it,
/// so nothing after it is skipped.
#[must_use]
pub fn parse_chunk(bytes: &[u8]) -> Chunk {
    let mut chunk = Chunk::default();
    let mut pos = 0;
    while let Some(nl) = bytes[pos..].iter().position(|&b| b == b'\n') {
        let raw = &bytes[pos..pos + nl];
        if !raw.is_empty() {
            match parse(raw) {
                Parsed::Ok(l) => chunk.lines.push(l),
                Parsed::Corrupt => chunk.corrupt += 1,
                Parsed::Unsupported => {
                    chunk.unsupported = true;
                    break;
                }
            }
        }
        pos += nl + 1;
        chunk.consumed = pos;
    }
    chunk
}

/// Where to resume a file: 0 when unseen, replaced (inode differs) or truncated.
#[must_use]
pub fn start_offset(stored: Option<(u64, u64)>, inode: u64, len: u64) -> u64 {
    match stored {
        Some((ino, off)) if ino == inode && off <= len => off,
        _ => 0,
    }
}

/// One `YYYY-MM-DD.jsonl` file of a sensor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayFile {
    pub name: String,
    pub date: jiff::civil::Date,
    pub path: PathBuf,
    pub len: u64,
}

/// The day files of one sensor dir, oldest first. A missing dir has none; every other
/// name (lock, manifest, temp files) is ignored.
pub fn list_day_files(sensor_dir: &Path) -> Result<Vec<DayFile>> {
    let entries = match fs::read_dir(sensor_dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut out = Vec::new();
    for e in entries {
        let e = e?;
        let Ok(name) = e.file_name().into_string() else {
            continue;
        };
        let Some(date) = date_of_file(&name) else {
            continue;
        };
        let meta = e.metadata()?;
        if meta.is_file() {
            out.push(DayFile {
                name,
                date,
                path: e.path(),
                len: meta.len(),
            });
        }
    }
    out.sort_by_key(|f| f.date);
    Ok(out)
}

fn valid_sensor_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Sensor dirs under `sensors_dir` (names of lower-case letters, digits, `_`, `-`),
/// sorted. A missing dir has none.
pub fn list_sensors(sensors_dir: &Path) -> Result<Vec<String>> {
    let entries = match fs::read_dir(sensors_dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut out = Vec::new();
    for e in entries {
        let e = e?;
        if let Ok(name) = e.file_name().into_string()
            && valid_sensor_name(&name)
            && e.file_type()?.is_dir()
        {
            out.push(name);
        }
    }
    out.sort();
    Ok(out)
}

/// How much of a file's end `last_ts` reads; lines are far shorter.
const TAIL_BYTES: u64 = 64 * 1024;

/// Newest line `ts` (UTC ms) in the file, pulses included; reads the tail only. For
/// health checks. `None` when the tail holds no complete line.
pub fn last_ts(file: &Path) -> Result<Option<i64>> {
    let mut f = File::open(file)?;
    let len = f.metadata()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    // Mid-file, the first fragment is part of a line that started before the tail.
    let from = if start == 0 {
        0
    } else {
        buf.iter()
            .position(|&b| b == b'\n')
            .map_or(buf.len(), |i| i + 1)
    };
    Ok(parse_chunk(&buf[from..])
        .lines
        .iter()
        .map(|l| l.ts_ms)
        .max())
}

/// Unlink one day file. Never takes `writer.lock`: the watcher calls this for its own
/// prune while it holds the lock. Deletes nothing and returns `Ok(false)` when
/// `date >= today_utc` (the writer's current day or later) or the file is absent. A file
/// unlinked under a writer is recreated by its inode check.
pub fn remove_day(
    sensor_dir: &Path,
    date: jiff::civil::Date,
    today_utc: jiff::civil::Date,
) -> Result<bool> {
    if date >= today_utc {
        return Ok(false);
    }
    match fs::remove_file(sensor_dir.join(day_file_name(date))) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lt-reader-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn line(id: &str, ts_ms: i64, shape: Shape) -> Line {
        Line {
            v: 1,
            id: id.to_owned(),
            ts_ms,
            off_s: 0,
            shape,
            stream: "sensor".to_owned(),
            dur_ms: None,
            data: serde_json::Map::new(),
            boot: "b".to_owned(),
            redact_rule: None,
        }
    }

    fn bytes(lines: &[Line]) -> Vec<u8> {
        lines.iter().flat_map(encode).collect()
    }

    const T: i64 = 1_796_000_000_000;

    #[test]
    fn partial_last_line_left() {
        let mut b = bytes(&[line("a", T, Shape::Pulse)]);
        let full = b.len();
        b.extend_from_slice(br#"{"v":1,"id":"b""#);
        let c = parse_chunk(&b);
        assert_eq!((c.lines.len(), c.consumed, c.corrupt), (1, full, 0));
    }

    #[test]
    fn corrupt_line_consumed() {
        let mut b = b"garbage\n".to_vec();
        b.extend(bytes(&[line("a", T, Shape::Pulse)]));
        let c = parse_chunk(&b);
        assert_eq!((c.lines.len(), c.consumed, c.corrupt), (1, b.len(), 1));
    }

    #[test]
    fn unsupported_line_stops_chunk() {
        let first = bytes(&[line("a", T, Shape::Pulse)]);
        let mut b = first.clone();
        b.extend_from_slice(b"{\"v\":2}\n");
        b.extend(bytes(&[line("c", T, Shape::Pulse)]));
        let c = parse_chunk(&b);
        assert!(c.unsupported);
        assert_eq!((c.lines.len(), c.consumed), (1, first.len()));
    }

    #[test]
    fn start_offset_resets_on_new_inode_or_truncate() {
        assert_eq!(start_offset(None, 1, 100), 0);
        assert_eq!(start_offset(Some((1, 50)), 1, 100), 50);
        assert_eq!(start_offset(Some((1, 50)), 2, 100), 0);
        assert_eq!(start_offset(Some((1, 50)), 1, 40), 0);
    }

    #[test]
    fn list_ignores_lock_manifest_and_tmp() {
        let d = temp("list");
        for n in [
            "2026-12-11.jsonl",
            "2026-12-10.jsonl",
            "writer.lock",
            "manifest.json",
            ".manifest.json.1.tmp",
            "notes.jsonl",
        ] {
            fs::write(d.join(n), b"x").unwrap();
        }
        let got: Vec<String> = list_day_files(&d)
            .unwrap()
            .into_iter()
            .map(|f| f.name)
            .collect();
        assert_eq!(got, ["2026-12-10.jsonl", "2026-12-11.jsonl"]);
        assert_eq!(list_day_files(&d.join("missing")).unwrap(), []);
        let root = temp("sensors");
        for s in ["hyprland", "Bad Name", "x.y"] {
            fs::create_dir_all(root.join(s)).unwrap();
        }
        fs::write(root.join("redact.toml"), b"").unwrap();
        assert_eq!(list_sensors(&root).unwrap(), ["hyprland"]);
    }

    #[test]
    fn last_ts_reads_tail() {
        let d = temp("last");
        let f = d.join("2026-12-10.jsonl");
        let mut b: Vec<u8> = (0..2000)
            .flat_map(|i| encode(&line(&format!("{i}"), T + i, Shape::Pulse)))
            .collect();
        b.extend_from_slice(b"{\"torn");
        fs::write(&f, &b).unwrap();
        assert_eq!(last_ts(&f).unwrap(), Some(T + 1999));
        fs::write(&f, b"").unwrap();
        assert_eq!(last_ts(&f).unwrap(), None);
    }

    #[test]
    fn remove_day_refuses_today_and_later() {
        let d = temp("remove");
        let date = |s: &str| s.parse::<jiff::civil::Date>().unwrap();
        for n in ["2026-12-09", "2026-12-10", "2026-12-11"] {
            fs::write(d.join(format!("{n}.jsonl")), b"x").unwrap();
        }
        let today = date("2026-12-10");
        assert!(!remove_day(&d, date("2026-12-10"), today).unwrap());
        assert!(!remove_day(&d, date("2026-12-11"), today).unwrap());
        assert!(remove_day(&d, date("2026-12-09"), today).unwrap());
        assert!(
            !remove_day(&d, date("2026-12-09"), today).unwrap(),
            "already gone"
        );
        assert_eq!(list_day_files(&d).unwrap().len(), 2);
    }

    #[test]
    fn remove_day_works_while_writer_holds_lock() {
        let d = temp("remove-locked");
        let m = Manifest {
            contract: 1,
            sensor: "t".to_owned(),
            writer: "t".to_owned(),
            writer_version: "0".to_owned(),
            pulse_s: 60,
            min_dwell_ms: 0,
            streams: BTreeMap::new(),
        };
        let mut w = Writer::open(&d, &m, 1).unwrap();
        fs::write(d.join("2026-12-09.jsonl"), b"x").unwrap();
        let today = "2026-12-10".parse().unwrap();
        assert!(remove_day(&d, "2026-12-09".parse().unwrap(), today).unwrap());
        let now: jiff::Timestamp = "2026-12-10T10:00:00Z".parse().unwrap();
        w.write(&line("p", now.as_millisecond(), Shape::Pulse), now)
            .unwrap();
    }
}
