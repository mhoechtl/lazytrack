//! Hyprland sockets: find the live instance under `$XDG_RUNTIME_DIR/hypr/`, read socket2
//! events with reconnect, and ask the request socket for the focused window.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use super::hypr::{Seed, parse_activewindow_json, parse_line};
use super::{Msg, now_ms};

const SOCKET2: &str = ".socket2.sock";
const REQUEST: &str = ".socket.sock";
const BACKOFF_START: Duration = Duration::from_millis(250);
const BACKOFF_MAX: Duration = Duration::from_secs(10);
/// A reply from the request socket must arrive within this.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

/// Instance dir names to try, newest first, of those that have a socket2 file. Input:
/// `(dir name, mtime, has .socket2.sock)`.
#[must_use]
pub fn instance_order(mut list: Vec<(String, i64, bool)>) -> Vec<String> {
    list.retain(|(_, _, live)| *live);
    list.sort_by_key(|e| std::cmp::Reverse(e.1));
    list.into_iter().map(|(n, _, _)| n).collect()
}

fn instances(runtime_dir: &Path) -> Vec<PathBuf> {
    let hypr = runtime_dir.join("hypr");
    let Ok(entries) = std::fs::read_dir(&hypr) else {
        return Vec::new();
    };
    let list = entries
        .filter_map(std::result::Result::ok)
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let mtime = e.metadata().ok()?.mtime();
            let live = e.path().join(SOCKET2).exists();
            Some((name, mtime, live))
        })
        .collect();
    instance_order(list)
        .into_iter()
        .map(|n| hypr.join(n))
        .collect()
}

/// The first instance, newest first, whose socket2 accepts a connection.
fn connect(runtime_dir: &Path) -> Option<(PathBuf, UnixStream)> {
    instances(runtime_dir).into_iter().find_map(|dir| {
        UnixStream::connect(dir.join(SOCKET2))
            .ok()
            .map(|s| (dir, s))
    })
}

/// Ask an instance's request socket for the focused window (`j/activewindow`).
fn request_activewindow(instance: &Path) -> Option<Seed> {
    let mut s = UnixStream::connect(instance.join(REQUEST)).ok()?;
    s.set_read_timeout(Some(REQUEST_TIMEOUT)).ok()?;
    s.write_all(b"j/activewindow").ok()?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).ok()?;
    parse_activewindow_json(&buf)
}

/// Focused window of the newest live instance; used to restate focus after a suspend.
#[must_use]
pub fn seed_now(runtime_dir: &Path) -> Option<Seed> {
    instances(runtime_dir)
        .iter()
        .find_map(|dir| request_activewindow(dir))
}

/// socket2 reader thread body: connect, seed, forward events; on disconnect rescan with
/// backoff. Returns when `running` turns false or the loop is gone.
pub fn read_events(runtime_dir: &Path, tx: &Sender<Msg>, running: &Arc<AtomicBool>) {
    let mut backoff = BACKOFF_START;
    while running.load(Ordering::Relaxed) {
        let Some((dir, stream)) = connect(runtime_dir) else {
            std::thread::sleep(backoff);
            backoff = (backoff * 2).min(BACKOFF_MAX);
            continue;
        };
        backoff = BACKOFF_START;
        if let Some(seed) = request_activewindow(&dir)
            && tx.send(Msg::Seed(seed, now_ms())).is_err()
        {
            return;
        }
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let line = String::from_utf8_lossy(&buf);
            if let Some(e) = parse_line(line.trim_end_matches('\n'))
                && tx.send(Msg::Hypr(e, now_ms())).is_err()
            {
                return;
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn rescan_prefers_newest_live_instance() {
        let list = vec![
            ("old".to_owned(), 10, true),
            ("dead-newest".to_owned(), 30, false),
            ("new".to_owned(), 20, true),
        ];
        assert_eq!(instance_order(list), ["new", "old"]);
        assert_eq!(
            instance_order(vec![("x".to_owned(), 1, false)]),
            Vec::<String>::new()
        );
    }
}
