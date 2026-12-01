#![allow(clippy::print_stdout, clippy::print_stderr)]

mod core;
mod features;
mod tui;

use std::ffi::OsStr;
use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let arg = std::env::args_os().nth(1);
    let is_version = arg
        .as_deref()
        .is_some_and(|a| a == OsStr::new("--version") || a == OsStr::new("-V"));
    let result = if is_version {
        writeln!(std::io::stdout(), "lt {}", env!("CARGO_PKG_VERSION")).map(|()| ExitCode::SUCCESS)
    } else {
        writeln!(std::io::stderr(), "usage: lt [--version]").map(|()| ExitCode::from(2))
    };
    result.unwrap_or(ExitCode::FAILURE)
}
