//! Pure decisions for the update check: version order, install method, when to
//! check and when to tell. No IO, no clock.

use std::path::Path;

/// How long a fetched latest version counts as fresh, and the least time between two
/// network checks.
pub const CHECK_EVERY_MS: i64 = 24 * 60 * 60 * 1000;

/// Repository the releases come from; also used in upgrade hints.
pub const REPO_URL: &str = "https://github.com/mhoechtl/lazytrack";

/// `X.Y.Z` with an optional leading `v`; a pre-release or build suffix is ignored
/// (GitHub's "latest" release is never a pre-release).
#[must_use]
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim();
    let s = s.strip_prefix('v').unwrap_or(s);
    let core = s.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let v = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    parts.next().is_none().then_some(v)
}

/// True when `latest` is a strictly newer release than `current`. Garbled input: false.
#[must_use]
pub fn is_newer(latest: &str, current: &str) -> bool {
    matches!((parse_version(latest), parse_version(current)), (Some(l), Some(c)) if l > c)
}

/// Where the running binary came from, judged by its path only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// `install.sh`'s destination: the only one `lazytrack update` replaces.
    Installer,
    /// `cargo install`, in `$CARGO_HOME/bin`.
    Cargo,
    /// `/usr/bin`: a distribution package.
    Package,
    /// Anywhere else: a manual copy.
    Manual,
}

/// The install method of `exe`. `installer` is `install.sh`'s destination,
/// `cargo_bin` is cargo's bin dir.
#[must_use]
pub fn method_of(exe: &Path, installer: &Path, cargo_bin: &Path) -> Method {
    if exe == installer {
        Method::Installer
    } else if exe.parent() == Some(cargo_bin) {
        Method::Cargo
    } else if exe.parent() == Some(Path::new("/usr/bin")) {
        Method::Package
    } else {
        Method::Manual
    }
}

/// What the user runs to upgrade with `method`; one phrase, no trailing period.
#[must_use]
pub fn upgrade_hint(method: Method) -> String {
    match method {
        Method::Installer => "run lazytrack update".into(),
        Method::Cargo => format!("run cargo install --locked --force --git {REPO_URL}"),
        Method::Package => "upgrade it with your package manager".into(),
        Method::Manual => format!("download it from {REPO_URL}/releases/latest"),
    }
}

/// The one-line notice for a newer `latest`.
#[must_use]
pub fn notice(latest: &str, method: Method) -> String {
    let v = latest.trim().trim_start_matches('v');
    format!("lazytrack {v} is available: {}", upgrade_hint(method))
}

/// True when the last check attempt (ms) is missing or older than [`CHECK_EVERY_MS`].
/// A stamp in the future (clock moved back) counts as stale.
#[must_use]
pub fn check_due(last_attempt_ms: Option<i64>, now_ms: i64) -> bool {
    last_attempt_ms.is_none_or(|t| t > now_ms || now_ms - t >= CHECK_EVERY_MS)
}

/// The `tag_name` of a GitHub "latest release" API response.
#[must_use]
pub fn tag_of(json: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    let tag = v.get("tag_name")?.as_str()?;
    parse_version(tag).map(|_| tag.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_semver_not_text() {
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(is_newer("0.2.1", "0.2.0"));
        assert!(!is_newer("v0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(!is_newer("garbage", "0.2.0"));
        assert!(!is_newer("1.2", "0.2.0"));
        assert!(!is_newer("1.2.3.4", "0.2.0"));
        assert_eq!(parse_version("v1.2.3-rc.1"), Some((1, 2, 3)));
    }

    #[test]
    fn method_is_decided_by_path() {
        let inst = Path::new("/h/.local/bin/lazytrack");
        let cargo = Path::new("/h/.cargo/bin");
        let m = |p: &str| method_of(Path::new(p), inst, cargo);
        assert_eq!(m("/h/.local/bin/lazytrack"), Method::Installer);
        assert_eq!(m("/h/.cargo/bin/lazytrack"), Method::Cargo);
        assert_eq!(m("/usr/bin/lazytrack"), Method::Package);
        assert_eq!(m("/usr/local/bin/lazytrack"), Method::Manual);
        assert_eq!(m("/h/.local/bin/sub/lazytrack"), Method::Manual);
    }

    #[test]
    fn notice_names_the_method_command() {
        assert_eq!(
            notice("v0.3.0", Method::Installer),
            "lazytrack 0.3.0 is available: run lazytrack update"
        );
        assert!(notice("0.3.0", Method::Cargo).contains("cargo install"));
    }

    #[test]
    fn check_is_due_once_a_day_and_after_a_clock_jump_back() {
        assert!(check_due(None, 0));
        assert!(!check_due(Some(1000), 1000 + CHECK_EVERY_MS - 1));
        assert!(check_due(Some(1000), 1000 + CHECK_EVERY_MS));
        assert!(check_due(Some(5000), 1000));
    }

    #[test]
    fn tag_is_read_from_api_json_and_must_be_a_version() {
        assert_eq!(
            tag_of(br#"{"tag_name":"v0.3.0","body":"x"}"#).as_deref(),
            Some("v0.3.0")
        );
        assert_eq!(tag_of(br#"{"tag_name":"nightly"}"#), None);
        assert_eq!(tag_of(b"<html>"), None);
    }
}
