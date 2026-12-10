//! Update check and self-update. HTTP goes through `curl` (already required by
//! `install.sh`), so lazytrack links no HTTP or TLS crate. The request is a plain GET
//! with the User-Agent `lazytrack/<version>`; it carries no activity data.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use super::logic::{self, Method};

/// Set to anything but `0` or empty to turn the update check and notice off.
pub const OPT_OUT_ENV: &str = "LAZYTRACK_NO_UPDATE_CHECK";
/// Overrides the latest-release URL (tests; `file://` works).
pub const LATEST_URL_ENV: &str = "LAZYTRACK_LATEST_URL";
/// Overrides where `install.sh` comes from; `install.sh` reads the same variable for
/// the release files.
pub const BASE_URL_ENV: &str = "LAZYTRACK_BASE_URL";

const LATEST_API: &str = "https://api.github.com/repos/mhoechtl/lazytrack/releases/latest";
const DOWNLOAD_BASE: &str = "https://github.com/mhoechtl/lazytrack/releases/latest/download";
/// Whole-request cap for the version check, in seconds.
const TIMEOUT_SECS: &str = "5";
/// The GitHub response; only `tag_name` is read.
const LATEST_FILE: &str = "latest-release.json";
/// Its mtime is the last check attempt, so an offline machine tries once a day too.
const STAMP_FILE: &str = "update-checked";
/// The date the CLI last showed the notice.
const NOTICE_DAY_FILE: &str = "update-notice-day";

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug)]
pub enum Error {
    NoHome,
    Io(std::io::Error),
    /// curl missing, offline, or the server said no.
    Fetch(String),
    /// The server has no latest release (HTTP 404, or a missing `file://` file).
    NoRelease,
    /// The released `install.sh` exited non-zero; it already said why.
    Install,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoHome => write!(f, "cannot locate home: HOME is not set"),
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::NoRelease => write!(f, "no published release found"),
            Self::Fetch(url) => write!(f, "could not fetch {url} (needs curl and a network)"),
            Self::Install => write!(f, "update failed; the installed binary is unchanged"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// True when the user turned the check off.
#[must_use]
pub fn opted_out() -> bool {
    std::env::var(OPT_OUT_ENV).is_ok_and(|v| !v.is_empty() && v != "0")
}

fn xdg(var: &str, fallback: &str) -> Result<PathBuf> {
    crate::core::xdg_dir(std::env::var_os(var), std::env::var_os("HOME"), fallback)
        .map(|p| p.join("lazytrack"))
        .map_err(|_| Error::NoHome)
}

fn cache_dir() -> Result<PathBuf> {
    xdg("XDG_CACHE_HOME", ".cache")
}

fn state_dir() -> Result<PathBuf> {
    crate::core::state_dir().map_err(|_| Error::NoHome)
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

fn resolve(p: PathBuf) -> PathBuf {
    std::fs::canonicalize(&p).unwrap_or(p)
}

/// The running binary, symlinks resolved.
#[must_use]
pub fn current_exe() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// `install.sh`'s destination; keep in step with `dest` in `install.sh`.
#[must_use]
pub fn installer_path() -> Option<PathBuf> {
    home().map(|h| h.join(".local/bin/lazytrack"))
}

/// The install method of the running binary.
#[must_use]
pub fn method() -> Method {
    let (Some(exe), Some(home)) = (current_exe(), home()) else {
        return Method::Manual;
    };
    let installer = installer_path().map_or_else(PathBuf::new, resolve);
    let cargo_bin = std::env::var_os("CARGO_HOME")
        .filter(|c| !c.is_empty())
        .map_or_else(|| home.join(".cargo"), PathBuf::from)
        .join("bin");
    logic::method_of(&exe, &installer, &resolve(cargo_bin))
}

fn latest_url() -> String {
    std::env::var(LATEST_URL_ENV).unwrap_or_else(|_| LATEST_API.into())
}

fn curl(url: &str, out: &Path) -> Command {
    let mut c = Command::new("curl");
    c.args(["-fsSL", "--max-time", TIMEOUT_SECS, "-A"])
        .arg(format!("lazytrack/{VERSION}"))
        .arg("-o")
        .arg(out)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    c
}

/// The cached latest release tag, whatever its age. No network.
#[must_use]
pub fn cached_latest() -> Option<String> {
    let bytes = std::fs::read(cache_dir().ok()?.join(LATEST_FILE)).ok()?;
    logic::tag_of(&bytes)
}

/// The notice for the cached latest release, if it is newer than this binary.
#[must_use]
pub fn notice() -> Option<String> {
    let latest = cached_latest()?;
    logic::is_newer(&latest, VERSION).then(|| logic::notice(&latest, method()))
}

fn mtime_ms(p: &Path) -> Option<i64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    let d = t.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(d.as_millis()).ok()
}

/// Starts a background refresh of the cache when the last attempt is a day old.
/// Never waits: the caller may drop the child (a CLI command exits, curl finishes on
/// its own) or wait for it on a thread (the TUI). Best effort, silent.
#[must_use]
pub fn refresh(now_ms: i64) -> Option<Child> {
    let dir = cache_dir().ok()?;
    let stamp = dir.join(STAMP_FILE);
    if !logic::check_due(mtime_ms(&stamp), now_ms) {
        return None;
    }
    std::fs::create_dir_all(&dir).ok()?;
    // Stamp first: an offline or curl-less machine retries tomorrow, not every run.
    std::fs::write(&stamp, b"").ok()?;
    let out = dir.join(LATEST_FILE);
    let tmp = dir.join(format!("{LATEST_FILE}.{}", std::process::id()));
    let c = curl(&latest_url(), &tmp);
    // Rename only on success, so a cut-off response never replaces a good cache.
    // `$0` is the temp file, `"$@"` the curl command line.
    Command::new("sh")
        .arg("-c")
        .arg(r#""$@" && mv -f "$0" "$OUT" || rm -f "$0""#)
        .arg(&tmp)
        .arg(c.get_program())
        .args(c.get_args())
        .env("OUT", &out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

/// The TUI's check: refresh on a thread when due, then the notice from the cache.
#[must_use]
pub fn refresh_on_thread(now_ms: i64) -> Option<std::thread::JoinHandle<Option<String>>> {
    let mut child = refresh(now_ms)?;
    Some(std::thread::spawn(move || {
        let _ = child.wait();
        notice()
    }))
}

/// Fetches the latest release tag now (for `lazytrack update`) and refreshes the cache.
pub fn fetch_latest() -> Result<String> {
    let url = latest_url();
    let dir = cache_dir()?;
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!("{LATEST_FILE}.{}", std::process::id()));
    let status = curl(&url, &tmp).status();
    // curl -f exits 22 on any HTTP status >= 400; for this URL that is 404 (no release
    // yet), rarely a 403 rate limit. 37: a missing file:// file (tests). The background
    // refresh discards all output, so it stays silent either way.
    if matches!(
        status
            .as_ref()
            .ok()
            .and_then(std::process::ExitStatus::code),
        Some(22 | 37)
    ) {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::NoRelease);
    }
    let ok = status.is_ok_and(|s| s.success());
    let bytes = if ok { std::fs::read(&tmp).ok() } else { None };
    let tag = bytes.as_deref().and_then(logic::tag_of);
    if let Some(tag) = tag {
        std::fs::rename(&tmp, dir.join(LATEST_FILE))?;
        let _ = std::fs::write(dir.join(STAMP_FILE), b"");
        Ok(tag)
    } else {
        let _ = std::fs::remove_file(&tmp);
        Err(Error::Fetch(url))
    }
}

/// Replaces the installer's binary by running the released `install.sh`: it already
/// downloads the tarball, checks it against `SHA256SUMS`, aborts on a mismatch and
/// swaps the binary in with one `mv`. One code path for install and update means one
/// place to get checksums and atomic replacement right. Its output goes to the user.
pub fn self_update() -> Result<()> {
    let base = std::env::var(BASE_URL_ENV).unwrap_or_else(|_| DOWNLOAD_BASE.into());
    let url = format!("{base}/install.sh");
    let dir = cache_dir()?.join(format!("update-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let script = dir.join("install.sh");
    let fetched = curl(&url, &script).status().is_ok_and(|s| s.success());
    let result = if !fetched {
        Err(Error::Fetch(url))
    } else if Command::new("sh")
        .arg(&script)
        .stdin(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
    {
        Ok(())
    } else {
        Err(Error::Install)
    };
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// True when the CLI has not shown the notice on `today` yet.
#[must_use]
pub fn notice_due_today(today: &str) -> bool {
    state_dir()
        .ok()
        .and_then(|d| std::fs::read_to_string(d.join(NOTICE_DAY_FILE)).ok())
        .is_none_or(|d| d.trim() != today)
}

/// Records that the CLI showed the notice on `today`. Best effort.
pub fn mark_notice(today: &str) {
    if let Ok(d) = state_dir() {
        let _ = std::fs::create_dir_all(&d);
        let _ = std::fs::write(d.join(NOTICE_DAY_FILE), format!("{today}\n"));
    }
}
