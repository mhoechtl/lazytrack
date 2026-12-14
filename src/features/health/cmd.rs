//! `lazytrack doctor` output.
#![allow(clippy::print_stdout)]

use super::model::{Check, Level};

/// Print `ok|warn|fail|skip  <name>  <state>` per check. Returns whether any failed.
#[must_use]
pub fn doctor(checks: &[Check]) -> bool {
    for c in checks {
        println!("{:<4}  {}  {}", c.level.word(), c.name, c.state);
    }
    checks.iter().any(|c| c.level == Level::Fail)
}
