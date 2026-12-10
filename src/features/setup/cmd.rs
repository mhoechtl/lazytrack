//! `lazytrack setup` output.
#![allow(clippy::print_stdout)]

use super::service::{self, Outcome};
use crate::core::error::Result;

/// `lazytrack setup watcher [--remove]`: one line per outcome.
pub fn watcher(remove: bool) -> Result<()> {
    match service::watcher(remove)? {
        Outcome::NoHyprland => {
            println!("watcher: skipped, no Hyprland session ($XDG_RUNTIME_DIR/hypr is missing)");
        }
        Outcome::NoSystemd => println!("watcher: skipped, `systemctl --user` failed"),
        Outcome::AlreadySetUp => println!("watcher: already set up"),
        Outcome::Installed { unit, backup } => {
            if let Some(b) = backup {
                println!("watcher: previous unit saved to {}", b.display());
            }
            println!("watcher: installed {}, enabled and started", unit.display());
        }
        Outcome::Removed { unit } => println!("watcher: removed {}", unit.display()),
        Outcome::NotInstalled => println!("watcher: not installed"),
    }
    Ok(())
}
