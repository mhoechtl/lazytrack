//! Printing for `lazytrack report`.
#![allow(clippy::print_stdout)]

use super::logic;
use super::model::{Error, Format};
use super::service;
use crate::core::ctx::Ctx;
use crate::core::time::{Day, day_of};

/// Brings attribution for the given days up to date.
pub type Refresh<'a> = dyn Fn(&mut Ctx, &[Day]) -> Result<(), Error> + 'a;

/// `refresh` brings the range's attribution up to date before it is read.
pub fn report(
    ctx: &mut Ctx,
    range: Option<&str>,
    format: Format,
    refresh: &Refresh<'_>,
) -> Result<(), Error> {
    let today = day_of(ctx.clock.now(), ctx.config.day_cutoff);
    let range = logic::parse_range(range, today)?;
    refresh(ctx, &logic::days(range))?;
    print!("{}", logic::render(&service::report(ctx, range)?, format));
    Ok(())
}
