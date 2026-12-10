//! Conditional GET of a feed through the `curl` binary (see `docs/dev/dependencies.md`).
//!
//! The URL and validator headers reach curl as a config file on stdin, never in argv,
//! which `/proc/<pid>/cmdline` shows to every user. curl's stderr is discarded since
//! it can echo the URL. Files are created 0600 before curl opens them, so a feed body
//! is never readable by others, even briefly.

use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::ics::MAX_FEED_BYTES;
use super::logic;
use super::model::Source;

/// Seconds one fetch may take, redirects included.
const MAX_TIME_SECS: u32 = 30;
/// Redirects curl follows.
const MAX_REDIRS: u32 = 5;

/// How a fetch ended. Never carries curl output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchResult {
    /// 200: the body is in `dest`; validators to store.
    Fresh {
        etag: Option<String>,
        last_modified: Option<String>,
    },
    /// 304: keep the cache.
    NotModified,
    /// Anything else: no network, curl missing, an error status, a cut-off body.
    Failed,
}

/// The feed cache dir under the data dir, created and then set to 0700. `None`
/// when it is a symlink, not a directory, or owned by someone other than the owner
/// of the data dir.
pub(crate) fn cache_dir(data_dir: &Path) -> Option<PathBuf> {
    let dir = data_dir.join("calendar");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .ok()?;
    let meta = std::fs::symlink_metadata(&dir).ok()?;
    let owner = std::fs::metadata(data_dir).ok()?.uid();
    if !meta.file_type().is_dir() || meta.uid() != owner {
        return None;
    }
    std::fs::set_permissions(&dir, Permissions::from_mode(0o700)).ok()?;
    Some(dir)
}

/// Removes its files when dropped, so no exit path leaves a body or header dump.
pub(crate) struct TempFiles(pub(crate) Vec<PathBuf>);

impl Drop for TempFiles {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// The cache file of a source.
pub(crate) fn cache_path(dir: &Path, id: i64) -> PathBuf {
    dir.join(format!("{id}.ics"))
}

/// Creates `path` empty with mode 0600, replacing whatever was there. `create_new`
/// (`O_EXCL`) refuses to follow a symlink planted after the removal.
pub(crate) fn create_private(path: &Path) -> std::io::Result<File> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

/// The curl command for one fetch. The URL is not in it: it goes on stdin.
pub(crate) fn command(loopback: bool, dest: &Path, headers: &Path) -> Command {
    // Plain http only for the first request to a loopback feed: a redirect can name
    // any host, so it must be https.
    let proto = if loopback { "=https,http" } else { "=https" };
    let mut c = Command::new("curl");
    // `-q` must come first: it stops curl from reading a user `.curlrc`.
    c.args(["-q", "--config", "-", "-o"])
        .arg(dest)
        .arg("-D")
        .arg(headers)
        .args([
            "--fail",
            "--silent",
            "--show-error",
            // `{}` and `[]` in a feed URL are literal, never a curl glob.
            "--globoff",
            "--location",
            "--proto",
            proto,
            "--proto-redir",
            "=https",
        ])
        .arg("--max-time")
        .arg(MAX_TIME_SECS.to_string())
        .arg("--max-redirs")
        .arg(MAX_REDIRS.to_string())
        .arg("--max-filesize")
        .arg(MAX_FEED_BYTES.to_string())
        .args(["--write-out", "%{http_code}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    c
}

/// Fetches `src` into `dest` (created 0600), sending its stored validators. The
/// header dump sits next to `dest` and is deleted before this returns.
pub fn fetch(src: &Source, dest: &Path) -> FetchResult {
    let headers = dest.with_extension("headers");
    let _cleanup = TempFiles(vec![headers.clone()]);
    run(src, dest, &headers)
}

fn run(src: &Source, dest: &Path, headers: &Path) -> FetchResult {
    if create_private(dest).is_err() || create_private(headers).is_err() {
        return FetchResult::Failed;
    }
    let url = src.url.expose();
    let config = logic::curl_config(url, src.etag.as_deref(), src.last_modified.as_deref());
    let Ok(mut child) = command(logic::is_loopback_url(url), dest, headers).spawn() else {
        return FetchResult::Failed;
    };
    let wrote = child
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(config.as_bytes()).is_ok());
    let Ok(out) = child.wait_with_output() else {
        return FetchResult::Failed;
    };
    if !wrote || !out.status.success() {
        return FetchResult::Failed;
    }
    match out.stdout.as_slice() {
        b"200" => {
            let raw = std::fs::read(headers).unwrap_or_default();
            let (etag, last_modified) = logic::parse_headers(&String::from_utf8_lossy(&raw));
            FetchResult::Fresh {
                etag,
                last_modified,
            }
        }
        b"304" => FetchResult::NotModified,
        _ => FetchResult::Failed,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lt-cal-fetch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn curl_argv_has_no_url() {
        let url = "https://cal.example/secret-token/feed.ics";
        let c = command(false, Path::new("/d/1.tmp"), Path::new("/d/1.headers"));
        let argv: Vec<String> = std::iter::once(c.get_program())
            .chain(c.get_args())
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let max = MAX_FEED_BYTES.to_string();
        let expected = [
            "curl",
            "-q",
            "--config",
            "-",
            "-o",
            "/d/1.tmp",
            "-D",
            "/d/1.headers",
            "--fail",
            "--silent",
            "--show-error",
            "--globoff",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-time",
            "30",
            "--max-redirs",
            "5",
            "--max-filesize",
            &max,
            "--write-out",
            "%{http_code}",
        ];
        assert_eq!(argv, expected);
        let config = logic::curl_config(url, Some("\"e\""), None);
        assert!(config.contains(url), "stdin carries the URL");
        assert!(config.contains("If-None-Match"));
        let lo = command(true, Path::new("/d/x"), Path::new("/d/h"));
        let lo: Vec<_> = lo.get_args().collect();
        assert!(lo.windows(2).any(|w| w == ["--proto", "=https,http"]));
        assert!(
            lo.windows(2).any(|w| w == ["--proto-redir", "=https"]),
            "a loopback feed never redirects to plain http"
        );
    }

    #[test]
    fn existing_cache_dir_is_tightened_to_0700() {
        let data = tmp("loose");
        let dir = data.join("calendar");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(cache_dir(&data).unwrap(), dir);
        assert_eq!(mode(&dir), 0o700);
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn symlinked_cache_dir_is_refused() {
        let data = tmp("symlink");
        let elsewhere = data.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, data.join("calendar")).unwrap();
        assert!(cache_dir(&data).is_none());
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn private_file_replaces_a_loose_one() {
        let data = tmp("replace");
        std::fs::create_dir_all(&data).unwrap();
        let p = data.join("1.headers");
        std::fs::write(&p, "old").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        create_private(&p).unwrap();
        assert_eq!(mode(&p), 0o600);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "");
        // A symlink in the way is replaced, its target untouched.
        let target = data.join("target");
        std::fs::write(&target, "keep").unwrap();
        std::fs::remove_file(&p).unwrap();
        std::os::unix::fs::symlink(&target, &p).unwrap();
        create_private(&p).unwrap();
        assert!(
            !std::fs::symlink_metadata(&p)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn temp_files_go_on_drop() {
        let data = tmp("guard");
        std::fs::create_dir_all(&data).unwrap();
        let (a, b) = (data.join("1.tmp"), data.join("1.headers"));
        std::fs::write(&a, "x").unwrap();
        std::fs::write(&b, "x").unwrap();
        drop(TempFiles(vec![a.clone(), b.clone()]));
        assert!(!a.exists() && !b.exists());
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn cache_and_headers_are_0600_under_data_dir() {
        let data = tmp("modes");
        let dir = cache_dir(&data).unwrap();
        assert_eq!(dir, data.join("calendar"));
        assert_eq!(mode(&dir), 0o700);
        let cache = cache_path(&dir, 3);
        let headers = cache.with_extension("headers");
        create_private(&cache).unwrap();
        create_private(&headers).unwrap();
        assert_eq!(mode(&cache), 0o600);
        assert_eq!(mode(&headers), 0o600);
        std::fs::remove_dir_all(&data).unwrap();
    }
}
