//! `lazytrack update`, the CLI update notice, and the binary line of `lazytrack status`.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::io::IsTerminal;

use super::logic::{self, Method};
use super::service::{self, VERSION};

/// Checks the latest release; replaces the binary only when `install.sh` put it here.
pub fn update() -> service::Result<()> {
    let latest = service::fetch_latest()?;
    if !logic::is_newer(&latest, VERSION) {
        println!("lazytrack {VERSION} is the latest version");
        return Ok(());
    }
    match service::method() {
        Method::Installer => service::self_update(),
        m => {
            let at = service::current_exe().map_or_else(String::new, |p| {
                format!(" ({} was not installed by install.sh)", p.display())
            });
            println!("{}{at}", logic::notice(&latest, m));
            Ok(())
        }
    }
}

/// At most once a day, one stderr line about a newer release, from the cache only;
/// a stale cache is refreshed in the background for next time. Only on a terminal, so
/// scripts and hooks never see it. `today` is the local date.
pub fn notice(today: &str, now_ms: i64) {
    if service::opted_out() || !std::io::stderr().is_terminal() {
        return;
    }
    // Dropped, not waited for: curl finishes after this command exits.
    drop(service::refresh(now_ms));
    if let Some(line) = service::notice()
        && service::notice_due_today(today)
    {
        eprintln!("{line}");
        service::mark_notice(today);
    }
}

/// `lazytrack status`: which binary is running.
pub fn status() {
    let path = service::current_exe().map_or_else(|| "?".into(), |p| p.display().to_string());
    println!("binary {path} (lazytrack {VERSION})");
}
