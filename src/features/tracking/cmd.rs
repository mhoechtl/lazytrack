//! Printing for `lazytrack start`, `lazytrack stop`, `lazytrack status`, `lazytrack break`, `lazytrack note`.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use super::logic::{self, format_elapsed};
use super::model::Error;
use super::service::{self, Breaked, MergeFn, Renamed, Started, Status, Stopped};
use crate::core::ctx::Ctx;
use crate::core::time::{Instant, day_of};

/// Backdated start, supplied by `main` (it lives in `review`, which owns undo batches).
pub type StartAtFn = dyn Fn(&mut Ctx, Option<&str>, Instant) -> Result<Started, Error>;

/// `lazytrack start [TOPIC] [--at HH:MM]`.
pub fn start(
    ctx: &mut Ctx,
    topic: Option<&str>,
    at: Option<&str>,
    start_at: &StartAtFn,
) -> Result<(), Error> {
    if let Some(text) = at {
        let at = logic::parse_start_at(text, ctx.clock.now(), ctx.config.day_cutoff)?;
        match start_at(ctx, topic, at)? {
            Started::Merged { from, to } => {
                println!(
                    "{from} was merged into {0}, {0} since {1}",
                    to.name,
                    hhmm(at)
                );
            }
            Started::New(t) => println!("{} since {} (new topic)", t.name, hhmm(at)),
            s => println!("{} since {}", s.topic().name, hhmm(at)),
        }
        return Ok(());
    }
    match service::start(ctx, topic)? {
        Started::New(t) => println!("started {} (new topic)", t.name),
        Started::Merged { from, to } => {
            println!("{from} was merged into {}, started {}", to.name, to.name);
        }
        Started::Resumed(t) => println!("started {}", t.name),
        Started::Switched { from, to } => println!("switched {} -> {}", from.name, to.name),
        Started::AlreadyRunning { topic, elapsed } => {
            println!("already on {} {}", topic.name, format_elapsed(elapsed));
        }
    }
    Ok(())
}

/// Print the result of a stop (`review::service::stop`, which sees backdated starts).
pub fn stop(stopped: Stopped) {
    match stopped {
        Stopped::Stopped { topic, elapsed } => {
            println!("stopped {} {}", topic.name, format_elapsed(elapsed));
        }
        Stopped::NothingRunning => println!("no timer running"),
    }
}

/// `HH:MM` today, or with the weekday and date when `at` is on another tracking day.
fn when(ctx: &Ctx, at: Instant) -> String {
    let cutoff = ctx.config.day_cutoff;
    let fmt = if day_of(at, cutoff) == day_of(ctx.clock.now(), cutoff) {
        "%H:%M"
    } else {
        "%a %d %b %H:%M"
    };
    at.offset.to_datetime(at.utc).strftime(fmt).to_string()
}

fn hhmm(at: Instant) -> String {
    at.offset.to_datetime(at.utc).strftime("%H:%M").to_string()
}

/// Print the outcome of `lazytrack hint` (`review::service::hint` / `end_hint`, which
/// own the undo batch). The note text is never echoed.
pub fn hint(set: bool, topic: &super::model::Topic) {
    if set {
        println!("hint: {}", topic.name);
    } else {
        println!("hint {} ended", topic.name);
    }
}

/// Print `status` (from `review::service::status`, which sees backdated starts).
pub fn status(ctx: &Ctx, status: Option<Status>) {
    match status {
        None => println!("no timer running"),
        Some(Status::Running {
            topic,
            since,
            elapsed,
        }) => println!(
            "{} {} since {}",
            topic.name,
            format_elapsed(elapsed),
            when(ctx, since)
        ),
        Some(Status::OnBreak { since, paused }) => match paused {
            Some(t) => println!("on break since {} ({} paused)", when(ctx, since), t.name),
            None => println!("on break since {}", when(ctx, since)),
        },
    }
}

pub fn take_break(ctx: &mut Ctx, at: Option<&str>, length: Option<&str>) -> Result<(), Error> {
    let at = at
        .map(|t| logic::parse_past(t, ctx.clock.now(), ctx.config.day_cutoff))
        .transpose()?;
    let length = length.map(logic::parse_duration).transpose()?;
    match service::take_break(ctx, at, length)? {
        Breaked::Started { at, paused } => match paused {
            Some(t) => println!("break since {} ({} paused)", when(ctx, at), t.name),
            None => println!("break since {}", when(ctx, at)),
        },
        Breaked::Ended {
            resumed, length, ..
        } => match resumed {
            Some(t) => println!("back on {} after {}", t.name, format_elapsed(length)),
            None => println!("break ended after {}", format_elapsed(length)),
        },
        Breaked::Recorded { start, end } => {
            println!("break {}-{} recorded", when(ctx, start), hhmm(end));
        }
    }
    Ok(())
}

/// Prints only the time: note text is never echoed.
pub fn note(ctx: &mut Ctx, at: Option<&str>, text: &str) -> Result<(), Error> {
    let at = at
        .map(|t| logic::parse_past(t, ctx.clock.now(), ctx.config.day_cutoff))
        .transpose()?;
    let at = service::note(ctx, at, text)?;
    println!("noted {}", when(ctx, at));
    Ok(())
}

/// `lazytrack topic rename OLD NEW`. A name taken by another topic asks once on stdin;
/// only `y` merges.
pub fn rename(ctx: &mut Ctx, old: &str, new: &str, merge: &MergeFn<'_>) -> Result<(), Error> {
    let found = service::find_topic(ctx.db.conn(), old)?;
    let id = found.id;
    let mut out = service::rename(ctx, id, new, None)?;
    if let Renamed::Conflict { into } = &out {
        print!(
            "\"{}\" exists. Merge \"{}\" into it (cannot be undone)? [y/N] ",
            into.name, found.name
        );
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let mut answer = String::new();
        let read = std::io::stdin().read_line(&mut answer).unwrap_or(0);
        if read == 0 {
            // No answer (script, closed stdin): fail so the caller notices.
            println!();
            return Err(Error::NameTaken(into.name.clone()));
        }
        if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
            eprintln!("not renamed");
            return Ok(());
        }
        out = service::rename(ctx, id, new, Some(merge))?;
    }
    match out {
        Renamed::Renamed { from, to } => println!("renamed {from} -> {}", to.name),
        Renamed::Merged { from, into } => println!("merged {from} into {}", into.name),
        Renamed::Conflict { .. } => {}
    }
    Ok(())
}
