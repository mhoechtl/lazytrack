#![allow(clippy::print_stdout, clippy::print_stderr)]

use clap::Parser;
use lazytrack::cli::{Cli, Command, FormatArg};
use lazytrack::core::config;
use lazytrack::core::ctx::Ctx;
use lazytrack::core::db;
use lazytrack::core::time::SystemClock;
use lazytrack::features::{claude, report, spool, tracking};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    // Hooks call this; it must not depend on config or the DB.
    if let Some(Command::Event { source }) = &cli.command {
        // Claude hook input carries the prompt; only the claude command may write that source.
        if source == claude::SOURCE {
            claude::cmd::event();
        } else {
            spool::cmd::event(source);
        }
        return Ok(());
    }
    // Read-only: a missing config file yields defaults and creates nothing.
    let config = config::load(&config::default_path()?)?;
    let mut ctx = Ctx {
        db: db::open(&db::resolve_path(cli.db.as_deref())?)?,
        clock: Box::new(SystemClock),
        config,
    };
    if let Ok(dir) = spool::service::dir() {
        let now = ctx.clock.now().utc;
        if let Err(e) = spool::service::drain(ctx.db.conn_mut(), &dir, now) {
            eprintln!("lt: spool drain failed: {e}");
        }
        match claude::service::ingest(ctx.db.conn_mut(), now) {
            Ok(s) if s.corrupt > 0 => eprintln!("lt: skipped {} bad claude events", s.corrupt),
            Ok(_) => {}
            Err(e) => eprintln!("lt: claude ingest failed: {e}"),
        }
    }
    let Some(command) = cli.command else {
        return lazytrack::tui::run(&mut ctx);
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
        Command::Report { range, format } => {
            let format = match format {
                FormatArg::Md => report::Format::Md,
                FormatArg::Csv => report::Format::Csv,
            };
            report::cmd::report(&ctx, range.as_deref(), format)?;
        }
        Command::Event { .. } => {}
    }
    Ok(())
}
