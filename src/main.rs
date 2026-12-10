#![allow(clippy::print_stdout, clippy::print_stderr)]

use clap::Parser;
use lazytrack::cli::{
    CalendarCommand, Cli, Command, FormatArg, RulesCommand, SetupWhat, TopicCommand,
};
use lazytrack::compose as rules;
use lazytrack::core::config;
use lazytrack::core::ctx::Ctx;
use lazytrack::core::db;
use lazytrack::core::time::{SystemClock, day_of};
use lazytrack::features::{
    calendar, claude, health, matching, report, retention, review, setup, spool, tidy, tracking,
    update,
};

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    // The sensor never opens the database: a broken one must not stop recording. It
    // reads only `raw_retention_days` from the config, and a broken config falls back to
    // the default. It prints its own lines and picks its exit code.
    if let Some(Command::Watch) = &cli.command {
        return lazytrack::watch::cmd::watch(watch_keep_days());
    }
    // Wired into a shell prompt: no config, DB or other error may ever show.
    if let Some(Command::Status { line: true }) = &cli.command {
        status_line(cli.db.as_deref());
        return std::process::ExitCode::SUCCESS;
    }
    match run(cli) {
        Ok(false) => std::process::ExitCode::SUCCESS,
        Ok(true) => std::process::ExitCode::FAILURE,
        Err(e) => {
            // One line, prefixed once; e.g. a refused pre-release database.
            eprintln!("lazytrack: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// `raw_retention_days` for the watcher's file cap. A config that does not load gives the
/// default and one stderr line; never the file's content or the parser's message.
fn watch_keep_days() -> u32 {
    let loaded = config::default_path().and_then(|p| config::load(&p));
    if let Ok(c) = loaded {
        return c.raw_retention_days;
    }
    eprintln!("lazytrack watch: config not readable, using the default retention");
    config::Config::default().raw_retention_days
}

/// `status --line`: reads only, prints at most one line, never an error. The terminal
/// check comes first so a script or pipe costs nothing and leaves no marker.
fn status_line(db_path: Option<&std::path::Path>) {
    use std::io::{IsTerminal, Write};
    if !std::io::stdout().is_terminal() {
        return;
    }
    let _: Option<()> = (|| {
        let marker = health::service::marker_path(health::service::STATUS_LINE_MARKER).ok()?;
        let config = config::load(&config::default_path().ok()?).ok()?;
        let ctx = Ctx {
            db: db::open_read_only(&db::resolve_path(db_path).ok()?).ok()?,
            clock: Box::new(SystemClock),
            config,
        };
        let today = day_of(ctx.clock.now(), ctx.config.day_cutoff);
        if health::service::done_today(&marker, today) {
            return None;
        }
        let home = rules::home();
        let line = rules::status_line(&ctx, &rules::Dirs::from_env(), std::path::Path::new(&home));
        if line.is_empty() || !health::service::once_per_day(&marker, today).ok()? {
            return None;
        }
        writeln!(std::io::stdout(), "{line}").ok()
    })();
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

fn hint(
    ctx: &mut Ctx,
    topic: Option<&str>,
    note: &[String],
    end: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if end {
        tracking::cmd::hint(false, &rules::end_hint(ctx)?);
    } else {
        let note = note.join(" ");
        let t = review::service::hint(ctx, topic.unwrap_or(""), Some(note.as_str()))?;
        tracking::cmd::hint(true, &t);
    }
    Ok(())
}

fn report_cmd(
    ctx: &mut Ctx,
    range: Option<&str>,
    format: FormatArg,
) -> Result<(), Box<dyn std::error::Error>> {
    let format = match format {
        FormatArg::Md => report::Format::Md,
        FormatArg::Csv => report::Format::Csv,
    };
    report::cmd::report(ctx, range, format, &|c, days| {
        rules::refresh(c, days)?;
        Ok(rules::branch_notes(c, days)?)
    })?;
    Ok(())
}

/// The background calendar sync of the startup block (see
/// [`Command::syncs_calendar_in_background`]). Commands that refresh attribution wait
/// up to [`rules::CALENDAR_JOIN`] for it; others do not, and a sync cut short by the
/// process exiting is retried once its lease runs out.
fn calendar_in_background(ctx: &Ctx, command: Option<&Command>) {
    let Some(command) = command.filter(|c| c.syncs_calendar_in_background()) else {
        return;
    };
    let Some(handle) = rules::calendar_sync_if_due(ctx) else {
        return;
    };
    if command.waits_for_calendar() {
        let _finished = rules::join_within(handle, rules::CALENDAR_JOIN);
    }
}

/// `calendar …`; `Ok(true)` asks for exit code 1.
fn calendar_cmd(
    ctx: &mut Ctx,
    command: CalendarCommand,
) -> Result<bool, Box<dyn std::error::Error>> {
    Ok(match command {
        CalendarCommand::Add { source } => {
            calendar::cmd::added(&rules::calendar_add(ctx, &source)?)
        }
        CalendarCommand::List => {
            calendar::cmd::list(ctx)?;
            false
        }
        CalendarCommand::Remove { id } => calendar::cmd::remove(ctx, id)?,
        CalendarCommand::Sync => calendar::cmd::synced(&rules::calendar_sync(ctx)?),
    })
}

/// `Ok(true)` when the command ran but asks for exit code 1 (`doctor` found a failure).
fn run(cli: Cli) -> Result<bool, Box<dyn std::error::Error>> {
    // Hooks call this; it must not depend on config, and only reads the DB.
    if let Some(Command::Event { source, .. }) = &cli.command {
        event(cli.db.as_deref(), source);
        return Ok(false);
    }
    // Needs no config or database; a broken database must not block the fix.
    if let Some(Command::Update) = &cli.command {
        update::cmd::update()?;
        return Ok(false);
    }
    // Read-only: a missing config file yields defaults and creates nothing.
    let config = config::load(&config::default_path()?)?;
    let mut ctx = Ctx {
        db: db::open(&db::resolve_path(cli.db.as_deref())?)?,
        clock: Box::new(SystemClock),
        config,
    };
    let home = rules::home();
    let dirs = rules::Dirs::from_env();
    // Before ingest, so the backlog and heartbeat it shows are what is really waiting.
    if let Some(Command::Doctor) = &cli.command {
        let checks = rules::health(&ctx, &dirs, std::path::Path::new(&home));
        return Ok(health::cmd::doctor(&checks));
    }
    let report = rules::startup(&mut ctx, &dirs);
    for p in &report.problems {
        eprintln!("lazytrack: {p}");
    }
    let unknown_spool = report.unknown_spool;
    // After ingest, so sensor files read in this run can be pruned in it.
    if let Some(problem) = rules::daily(&mut ctx, &dirs) {
        eprintln!("lazytrack: {problem}");
    }
    calendar_in_background(&ctx, cli.command.as_ref());
    let Some(command) = cli.command else {
        lazytrack::tui::run(&mut ctx)?;
        return Ok(false);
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
        Command::Status { .. } => status(&ctx, unknown_spool)?,
        Command::Break { length, at } => {
            tracking::cmd::take_break(&mut ctx, at.as_deref(), length.as_deref())?;
        }
        Command::Note { at, text } => {
            tracking::cmd::note(&mut ctx, at.as_deref(), &text.join(" "))?;
        }
        Command::Hint { topic, note, end } => hint(&mut ctx, topic.as_deref(), &note, end)?,
        Command::Sort => lazytrack::tui::run_at(&mut ctx, lazytrack::tui::StartTab::Sort)?,
        Command::Blocked => {
            // The user's own patterns, only to a terminal: into a pipe (an agent's
            // shell) only ids and hit counts. Hidden entries never print.
            use std::io::IsTerminal;
            let show = std::io::stdout().is_terminal();
            for e in rules::blocked(&ctx)?.0 {
                if show {
                    println!("{}\t{}\t{} hits", e.rule_id, e.pattern, e.hits);
                } else {
                    println!("{}\t{} hits", e.rule_id, e.hits);
                }
            }
        }
        Command::Report { range, format } => report_cmd(&mut ctx, range.as_deref(), format)?,
        Command::Tidy { range, json } => {
            tidy::cmd::tidy(&mut ctx, range.as_deref(), json, &rules::tidy_input)?;
        }
        Command::Lock { range } => tidy::cmd::lock(&mut ctx, range.as_deref(), &rules::tidy_input)?,
        Command::Rules {
            command: RulesCommand::Edit,
        } => {
            let now = ctx.clock.now().utc;
            matching::cmd::edit(&mut ctx, &|conn, scrub| {
                rules::after_rules_change(conn, &home, now, scrub, dirs.sensors.as_deref())
            })?;
            // A new redact rule scrubbed text; move it out of the `-wal` file too. A
            // busy WAL is left to SQLite's own checkpoint.
            drop(retention::checkpoint(ctx.db.conn()));
        }
        Command::Calendar { command } => return calendar_cmd(&mut ctx, command),
        Command::Topic {
            command: TopicCommand::Rename { old, new },
        } => tracking::cmd::rename(&mut ctx, &old, &new, &rules::merge_topic)?,
        Command::Setup {
            what: SetupWhat::Watcher { remove },
        } => setup::cmd::watcher(remove)?,
        Command::Setup {
            what: SetupWhat::Claude { remove },
        } => setup::cmd::claude(remove)?,
        Command::Event { .. } | Command::Update | Command::Watch | Command::Doctor => {}
    }
    Ok(false)
}
