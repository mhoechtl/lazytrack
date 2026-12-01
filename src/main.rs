#![allow(clippy::print_stdout, clippy::print_stderr)]

use clap::Parser;
use lazytrack::cli::Cli;
use lazytrack::core::config;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    // Read-only: a missing config file yields defaults and creates nothing.
    let _config = config::load(&config::default_path()?)?;
    match cli.command {
        // Later: open the TUI.
        None => {}
    }
    Ok(())
}
