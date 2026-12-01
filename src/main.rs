#![allow(clippy::print_stdout, clippy::print_stderr)]

use clap::Parser;
use lazytrack::cli::{Cli, Command};
use lazytrack::core::config;
use lazytrack::core::ctx::Ctx;
use lazytrack::core::db;
use lazytrack::core::time::SystemClock;
use lazytrack::features::tracking;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    // Read-only: a missing config file yields defaults and creates nothing.
    let config = config::load(&config::default_path()?)?;
    // Later: no subcommand opens the TUI.
    let Some(command) = cli.command else {
        return Ok(());
    };
    let mut ctx = Ctx {
        db: db::open(&db::resolve_path(cli.db.as_deref())?)?,
        clock: Box::new(SystemClock),
        config,
    };
    match command {
        Command::Start { topic } => {
            let joined = topic.join(" ");
            tracking::cmd::start(&mut ctx, Some(joined.as_str()).filter(|s| !s.is_empty()))?;
        }
        Command::Stop => tracking::cmd::stop(&mut ctx)?,
        Command::Status => tracking::cmd::status(&ctx)?,
        Command::Break { length, at } => {
            tracking::cmd::take_break(&mut ctx, at.as_deref(), length.as_deref())?;
        }
        Command::Note { at, text } => {
            tracking::cmd::note(&mut ctx, at.as_deref(), &text.join(" "))?;
        }
    }
    Ok(())
}
