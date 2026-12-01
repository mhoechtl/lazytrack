//! Printing for `lt start`, `lt stop`, `lt status`.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use super::logic::format_elapsed;
use super::model::Error;
use super::service::{self, Started, Stopped};
use crate::core::ctx::Ctx;
use crate::core::time::day_of;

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

pub fn status(ctx: &Ctx) -> Result<(), Error> {
    let Some(s) = service::status(ctx)? else {
        println!("no timer running");
        return Ok(());
    };
    let local = s.since.offset.to_datetime(s.since.utc);
    let cutoff = ctx.config.day_cutoff;
    let fmt = if day_of(s.since, cutoff) == day_of(ctx.clock.now(), cutoff) {
        "%H:%M"
    } else {
        "%a %d %b %H:%M"
    };
    println!(
        "{} {} since {}",
        s.topic.name,
        format_elapsed(s.elapsed),
        local.strftime(fmt)
    );
    Ok(())
}
