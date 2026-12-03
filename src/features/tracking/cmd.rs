//! Printing for `lazytrack start`, `lazytrack stop`, `lazytrack status`, `lazytrack break`, `lazytrack note`.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use super::logic::{self, format_elapsed};
use super::model::Error;
use super::service::{self, Breaked, Started, Status, Stopped};
use crate::core::ctx::Ctx;
use crate::core::time::{Instant, day_of};

pub fn start(ctx: &mut Ctx, topic: Option<&str>) -> Result<(), Error> {
    match service::start(ctx, topic)? {
        Started::New(t) => println!("started {} (new topic)", t.name),
        Started::Resumed(t) => println!("started {}", t.name),
        Started::Switched { from, to } => println!("switched {} -> {}", from.name, to.name),
        Started::AlreadyRunning { topic, elapsed } => {
            println!("already on {} {}", topic.name, format_elapsed(elapsed));
        }
    }
    Ok(())
}

pub fn stop(ctx: &mut Ctx) -> Result<(), Error> {
    match service::stop(ctx)? {
        Stopped::Stopped { topic, elapsed } => {
            println!("stopped {} {}", topic.name, format_elapsed(elapsed));
        }
        Stopped::NothingRunning => println!("no timer running"),
    }
    Ok(())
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

pub fn status(ctx: &Ctx) -> Result<(), Error> {
    match service::status(ctx)? {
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
    Ok(())
}

pub fn take_break(ctx: &mut Ctx, at: Option<&str>, length: Option<&str>) -> Result<(), Error> {
    let at = at
        .map(|t| logic::parse_clock(t, ctx.clock.now()))
        .transpose()?;
    let length = length.map(logic::parse_duration).transpose()?;
    match service::take_break(ctx, at, length)? {
        Breaked::Started { at, paused } => match paused {
            Some(t) => println!("break since {} ({} paused)", hhmm(at), t.name),
            None => println!("break since {}", hhmm(at)),
        },
        Breaked::Ended {
            resumed, length, ..
        } => match resumed {
            Some(t) => println!("back on {} after {}", t.name, format_elapsed(length)),
            None => println!("break ended after {}", format_elapsed(length)),
        },
        Breaked::Recorded { start, end } => {
            println!("break {}-{} recorded", hhmm(start), hhmm(end));
        }
    }
    Ok(())
}

/// Prints only the time: note text is never echoed.
pub fn note(ctx: &mut Ctx, at: Option<&str>, text: &str) -> Result<(), Error> {
    let at = at
        .map(|t| logic::parse_clock(t, ctx.clock.now()))
        .transpose()?;
    let at = service::note(ctx, at, text)?;
    println!("noted {}", hhmm(at));
    Ok(())
}
