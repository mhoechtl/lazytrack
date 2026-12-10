//! Install or remove the watcher's systemd user unit.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::core::error::Result;
use crate::core::xdg_dir;

/// Unit name under `systemd/user/`.
pub const UNIT_NAME: &str = "lazytrack-watch.service";
/// The unit file, embedded so an installed binary can write it.
pub const UNIT: &str = include_str!("../../../contrib/systemd/lazytrack-watch.service");

/// What `setup watcher` did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// No `$XDG_RUNTIME_DIR/hypr`: not a Hyprland session, nothing written.
    NoHyprland,
    /// `systemctl --user` failed; the unit file may be written but is not started.
    NoSystemd,
    AlreadySetUp,
    Installed {
        unit: PathBuf,
        /// Where a different existing unit was saved.
        backup: Option<PathBuf>,
    },
    Removed {
        unit: PathBuf,
    },
    NotInstalled,
}

fn unit_path() -> Result<PathBuf> {
    let base = xdg_dir(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
        ".config",
    )?;
    Ok(base.join("systemd").join("user").join(UNIT_NAME))
}

/// `systemctl --user <args>`; `false` when it cannot run or exits non-zero.
fn systemctl(args: &[&str]) -> bool {
    Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn hyprland_session() -> bool {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .is_some_and(|d| d.is_absolute() && d.join("hypr").is_dir())
}

/// Install (write the unit, `daemon-reload`, `enable --now`) or, with `remove`, disable
/// and delete it. Idempotent: an identical, active unit is left alone. The caller has
/// already written `sensors/redact.toml` (every DB-opening run does), so the first
/// start is not fail-closed.
pub fn watcher(remove: bool) -> Result<Outcome> {
    let unit = unit_path()?;
    if remove {
        return remove_unit(&unit);
    }
    if !hyprland_session() {
        return Ok(Outcome::NoHyprland);
    }
    let existing = fs::read_to_string(&unit).ok();
    if existing.as_deref() == Some(UNIT) && systemctl(&["is-active", "--quiet", UNIT_NAME]) {
        return Ok(Outcome::AlreadySetUp);
    }
    let mut backup = None;
    if let Some(old) = existing.filter(|old| old != UNIT) {
        let bak = unit.with_extension("service.bak");
        fs::write(&bak, old)?;
        backup = Some(bak);
    }
    if let Some(parent) = unit.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&unit, UNIT)?;
    if !systemctl(&["daemon-reload"]) || !systemctl(&["enable", "--now", UNIT_NAME]) {
        return Ok(Outcome::NoSystemd);
    }
    Ok(Outcome::Installed { unit, backup })
}

fn remove_unit(unit: &Path) -> Result<Outcome> {
    if !unit.exists() {
        return Ok(Outcome::NotInstalled);
    }
    // Stop it even if systemd is gone; the file goes either way.
    systemctl(&["disable", "--now", UNIT_NAME]);
    fs::remove_file(unit)?;
    systemctl(&["daemon-reload"]);
    Ok(Outcome::Removed {
        unit: unit.to_path_buf(),
    })
}
