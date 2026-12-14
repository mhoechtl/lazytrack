//! `lazytrack setup` output.
#![allow(clippy::print_stdout)]

use super::service::{self, DenyState, Outcome, PluginState};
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

/// `lazytrack setup claude [--remove]`: one line for the plugin, one for the deny rule.
pub fn claude(remove: bool) -> Result<()> {
    let out = service::claude(remove)?;
    match out.plugin {
        PluginState::NoClaude => println!("claude: skipped plugin, `claude` is not on PATH"),
        PluginState::Installed => println!("claude: plugin lazytrack installed"),
        PluginState::Failed => println!(
            "claude: plugin install failed, run `claude plugin marketplace add mhoechtl/lazytrack` and `claude plugin install lazytrack@lazytrack` yourself"
        ),
        PluginState::Removed => println!("claude: plugin lazytrack uninstalled"),
        PluginState::RemoveFailed => println!(
            "claude: plugin uninstall failed, run `claude plugin uninstall lazytrack@lazytrack` yourself"
        ),
    }
    match out.deny {
        DenyState::NoClaudeDir => println!("claude: skipped deny rule, ~/.claude is missing"),
        DenyState::AlreadyDone if remove => println!("claude: deny rule not present"),
        DenyState::AlreadyDone => println!("claude: deny rule already present"),
        DenyState::Changed { settings, backup } => {
            let verb = if remove { "removed from" } else { "added to" };
            println!("claude: deny rule {verb} {}", settings.display());
            println!("claude: previous settings saved to {}", backup.display());
        }
        DenyState::Unchanged(why) => println!("claude: deny rule left alone, {why}"),
    }
    Ok(())
}
