//! Printing for `lt report`.
#![allow(clippy::print_stdout)]

use super::logic;
use super::model::{Error, Format};
use super::service;
use crate::core::ctx::Ctx;
use crate::core::time::day_of;

pub fn report(ctx: &Ctx, range: Option<&str>, format: Format) -> Result<(), Error> {
    let today = day_of(ctx.clock.now(), ctx.config.day_cutoff);
    let range = logic::parse_range(range, today)?;
    print!("{}", logic::render(&service::report(ctx, range)?, format));
    Ok(())
}
