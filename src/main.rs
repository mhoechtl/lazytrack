#![allow(clippy::print_stdout, clippy::print_stderr)]

use clap::Parser;
use lazytrack::cli::{Cli, Command, FormatArg, RulesCommand, SetupWhat, TopicCommand};
use lazytrack::compose as rules;
use lazytrack::core::config;
use lazytrack::core::ctx::Ctx;
use lazytrack::core::db;
use lazytrack::core::time::SystemClock;
use lazytrack::features::{claude, matching, report, review, setup, spool, tracking, update};

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    // The sensor never opens the database or reads the config: a broken one of either
    // must not stop recording. It prints its own lines and picks its exit code.
    if let Some(Command::Watch) = &cli.command {
        return lazytrack::watch::cmd::watch();
    }
    match run(cli) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            // One line, prefixed once; e.g. a refused pre-release database.
            eprintln!("lazytrack: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn event(db: Option<&std::path::Path>, source: &str) {
    // Claude hook input carries the prompt; only the claude command may write that source.
    if source.eq_ignore_ascii_case(claude::SOURCE) {
        claude::cmd::event(&|cwd| rules::hook_redact(db, cwd));
    } else {
        spool::cmd::event(source, rules::SOURCES);
    }
}

/// The once-a-day "new version" line. Never on output a script parses; the TUI shows
/// its own, and `event` and `update` never get here.
fn update_notice(ctx: &Ctx, command: &Command) {
    if matches!(
        command,
        Command::Report {
            format: FormatArg::Csv,
            ..
        }
    ) {
        return;
    }
    let now = ctx.clock.now();
    let today = now.offset.to_datetime(now.utc).date().to_string();
    update::cmd::notice(&today, now.utc.as_millisecond());
}

fn status(ctx: &Ctx, unknown_spool: usize) -> Result<(), Box<dyn std::error::Error>> {
    tracking::cmd::status(ctx, review::service::status(ctx)?);
    update::cmd::status();
    claude::cmd::status(ctx.db.conn(), ctx.clock.now().offset);
    if unknown_spool > 0 {
        println!("{unknown_spool} spool files from unknown sources (not stored)");
    }
    Ok(())
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    // Hooks call this; it must not depend on config, and only reads the DB.
    if let Some(Command::Event { source, .. }) = &cli.command {
        event(cli.db.as_deref(), source);
        return Ok(());
    }
    // Needs no config or database; a broken database must not block the fix.
    if let Some(Command::Update) = &cli.command {
        return Ok(update::cmd::update()?);
    }
    // Read-only: a missing config file yields defaults and creates nothing.
    let config = config::load(&config::default_path()?)?;
    let mut ctx = Ctx {
        db: db::open(&db::resolve_path(cli.db.as_deref())?)?,
        clock: Box::new(SystemClock),
        config,
    };
    let home = rules::home();
    let mut unknown_spool = 0;
    if let Ok(dir) = spool::service::dir() {
        let now = ctx.clock.now().utc;
        match matching::service::load(ctx.db.conn(), &home) {
            // Without rules a drain could store a private title: skip it this run.
            Err(e) => eprintln!("lazytrack: rules unreadable, spool not drained: {e}"),
            Ok((m, skipped)) => {
                if skipped > 0 {
                    eprintln!("lazytrack: skipped {skipped} rules that do not compile");
                }
                let r = rules::of(&m);
                let scrub = rules::drain_scrub(&r);
                match spool::service::drain(ctx.db.conn_mut(), rules::SOURCES, &dir, now, &scrub) {
                    Ok(s) => unknown_spool = s.unknown,
                    Err(e) => eprintln!("lazytrack: spool drain failed: {e}"),
                }
                match claude::service::ingest(ctx.db.conn_mut(), now, &r) {
                    Ok(s) => {
                        if s.corrupt > 0 {
                            eprintln!("lazytrack: skipped {} bad claude events", s.corrupt);
                        }
                        let ms = now.as_millisecond();
                        if let Err(e) =
                            matching::service::record_hits(ctx.db.conn(), &s.hit_rules, ms)
                        {
                            eprintln!("lazytrack: rule hits not recorded: {e}");
                        }
                    }
                    Err(e) => eprintln!("lazytrack: claude ingest failed: {e}"),
                }
                let days = rules::open_days(&ctx);
                if let Err(e) = rules::refresh(&mut ctx, &days) {
                    eprintln!("lazytrack: attribution rebuild failed: {e}");
                }
            }
        }
    }
    let Some(command) = cli.command else {
        return lazytrack::tui::run(&mut ctx);
    };
    update_notice(&ctx, &command);
    match command {
        Command::Start { topic, at } => {
            let joined = topic.join(" ");
            tracking::cmd::start(
                &mut ctx,
                Some(joined.as_str()).filter(|s| !s.is_empty()),
                at.as_deref(),
                &review::service::start_at,
            )?;
        }
        Command::Stop => tracking::cmd::stop(review::service::stop(&mut ctx)?),
        Command::Status => status(&ctx, unknown_spool)?,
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
            report::cmd::report(&mut ctx, range.as_deref(), format, &|c, days| {
                rules::refresh(c, days)?;
                Ok(rules::branch_notes(c, days)?)
            })?;
        }
        Command::Rules {
            command: RulesCommand::Edit,
        } => {
            let now = ctx.clock.now().utc;
            matching::cmd::edit(&mut ctx, &|conn, scrub| {
                rules::after_rules_change(conn, &home, now, scrub)
            })?;
        }
        Command::Topic {
            command: TopicCommand::Rename { old, new },
        } => tracking::cmd::rename(&mut ctx, &old, &new, &rules::merge_topic)?,
        Command::Setup {
            what: SetupWhat::Watcher { remove },
        } => setup::cmd::watcher(remove)?,
        Command::Event { .. } | Command::Update | Command::Watch => {}
    }
    Ok(())
}
