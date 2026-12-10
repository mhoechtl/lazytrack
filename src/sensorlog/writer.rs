//! The writer side of the contract (S4): one process per sensor dir, append-only day
//! files named by the UTC date of the write, open states carried into every new file.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use super::line::{Line, Shape, encode};
use super::manifest::{Manifest, write_manifest};
use super::paths::{create_private_dir, day_file_name, utc_date};
use super::{Error, Result};

/// Lock file inside a sensor dir; held by the writer for its lifetime.
pub const LOCK_FILE: &str = "writer.lock";

/// Appends lines to one sensor dir. Only one `Writer` per dir can exist at a time.
pub struct Writer {
    dir: PathBuf,
    /// Held, never read: dropping it releases the lock.
    _lock: File,
    seed: String,
    seq: u64,
    file: Option<(jiff::civil::Date, File)>,
    /// Encoded line of the current state of each stream, for carry.
    open_states: BTreeMap<String, Vec<u8>>,
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[usize::try_from(n % 36).unwrap_or(0)]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

impl Writer {
    /// Take `writer.lock` in `dir` (created 0700) and write the manifest. Another
    /// holder of the lock gives [`Error::AlreadyRunning`]. `id_seed_ms` is the writer's
    /// start time; it prefixes every id, so ids stay unique across restarts.
    pub fn open(dir: &Path, manifest: &Manifest, id_seed_ms: i64) -> Result<Writer> {
        create_private_dir(dir)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(dir.join(LOCK_FILE))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(Error::AlreadyRunning),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        write_manifest(dir, manifest)?;
        Ok(Writer {
            dir: dir.to_path_buf(),
            _lock: lock,
            seed: base36(u64::try_from(id_seed_ms).unwrap_or(0)),
            seq: 0,
            file: None,
            open_states: BTreeMap::new(),
        })
    }

    /// The next unique line id: `<seed base36>-<seq base36>`.
    pub fn next_id(&mut self) -> String {
        let id = format!("{}-{}", self.seed, base36(self.seq));
        self.seq += 1;
        id
    }

    /// Append `line` to the file of `now_utc`'s UTC date. Opens a new file on rollover,
    /// or when the current one was deleted or replaced, and first copies every open
    /// state into it.
    pub fn write(&mut self, line: &Line, now_utc: jiff::Timestamp) -> Result<()> {
        let date = utc_date(now_utc);
        let path = self.dir.join(day_file_name(date));
        let current = match &self.file {
            Some((d, f)) if *d == date => same_inode(f, &path)?,
            _ => false,
        };
        if !current {
            let mut f = OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(&path)?;
            for carried in self.open_states.values() {
                f.write_all(carried)?;
            }
            self.file = Some((date, f));
        }
        let bytes = encode(line);
        if let Some((_, f)) = &mut self.file {
            f.write_all(&bytes)?;
        }
        if line.shape == Shape::State {
            self.open_states.insert(line.stream.clone(), bytes);
        }
        Ok(())
    }

    /// `fdatasync` the current day file; called once per pulse.
    pub fn sync(&mut self) -> Result<()> {
        if let Some((_, f)) = &self.file {
            f.sync_data()?;
        }
        Ok(())
    }
}

/// The open file is still the one at `path` (not unlinked or replaced).
fn same_inode(f: &File, path: &Path) -> Result<bool> {
    let open = f.metadata()?.ino();
    match fs::metadata(path) {
        Ok(m) => Ok(m.ino() == open),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lt-sensorlog-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn manifest() -> Manifest {
        Manifest {
            contract: 1,
            sensor: "test".to_owned(),
            writer: "test".to_owned(),
            writer_version: "0".to_owned(),
            pulse_s: 60,
            min_dwell_ms: 1500,
            streams: BTreeMap::from([("window".to_owned(), "state".to_owned())]),
        }
    }

    fn ts(s: &str) -> jiff::Timestamp {
        s.parse().unwrap()
    }

    fn line(w: &mut Writer, shape: Shape, stream: &str, at: jiff::Timestamp) -> Line {
        Line {
            v: 1,
            id: w.next_id(),
            ts_ms: at.as_millisecond(),
            off_s: 0,
            shape,
            stream: stream.to_owned(),
            dur_ms: None,
            data: serde_json::Map::new(),
            boot: "b".to_owned(),
            redact_rule: None,
        }
    }

    fn lines(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn second_writer_refused() {
        let d = temp("lock");
        let _w = Writer::open(&d, &manifest(), 1).unwrap();
        assert!(matches!(
            Writer::open(&d, &manifest(), 2),
            Err(Error::AlreadyRunning)
        ));
    }

    #[test]
    fn rollover_carries_open_states() {
        let d = temp("roll");
        let mut w = Writer::open(&d, &manifest(), 1).unwrap();
        let t1 = ts("2026-12-10T23:59:59Z");
        let s = line(&mut w, Shape::State, "window", t1);
        w.write(&s, t1).unwrap();
        let t2 = ts("2026-12-11T00:00:01Z");
        let p = line(&mut w, Shape::Point, "sensor", t2);
        w.write(&p, t2).unwrap();
        let old = lines(&d.join("2026-12-10.jsonl"));
        let new = lines(&d.join("2026-12-11.jsonl"));
        assert_eq!(old.len(), 1);
        assert_eq!(new.len(), 2);
        assert_eq!(new[0], old[0], "carried byte-identical");
    }

    #[test]
    fn write_after_unlink_reopens_and_carries() {
        let d = temp("unlink");
        let mut w = Writer::open(&d, &manifest(), 1).unwrap();
        let t = ts("2026-12-10T10:00:00Z");
        let s = line(&mut w, Shape::State, "window", t);
        w.write(&s, t).unwrap();
        let file = d.join("2026-12-10.jsonl");
        let first = lines(&file);
        fs::remove_file(&file).unwrap();
        let pulse = line(&mut w, Shape::Pulse, "sensor", t);
        w.write(&pulse, t).unwrap();
        let again = lines(&file);
        assert_eq!(again.len(), 2);
        assert_eq!(again[0], first[0]);
    }

    #[test]
    fn modes_are_private() {
        let d = temp("modes");
        let mut w = Writer::open(&d, &manifest(), 1).unwrap();
        let t = ts("2026-12-10T10:00:00Z");
        let p = line(&mut w, Shape::Pulse, "sensor", t);
        w.write(&p, t).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&d), 0o700);
        for f in ["writer.lock", "manifest.json", "2026-12-10.jsonl"] {
            assert_eq!(mode(&d.join(f)), 0o600, "{f}");
        }
    }

    #[test]
    fn manifest_written_atomically() {
        let d = temp("manifest");
        let _w = Writer::open(&d, &manifest(), 1).unwrap();
        let m: Manifest =
            serde_json::from_slice(&fs::read(d.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(m, manifest());
        let names: Vec<String> = fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(
            !names
                .iter()
                .any(|n| Path::new(n).extension().is_some_and(|x| x == "tmp")),
            "{names:?}"
        );
    }

    #[test]
    fn ids_are_unique_per_writer_start() {
        let d = temp("ids");
        let mut w = Writer::open(&d, &manifest(), 36).unwrap();
        assert_eq!(w.next_id(), "10-0");
        assert_eq!(w.next_id(), "10-1");
    }
}
