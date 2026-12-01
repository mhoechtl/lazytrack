//! Report use case: effective spans, split by day, totalled and rounded.

use super::logic;
use super::model::{DayReport, Error, Range};
use crate::core::ctx::Ctx;
use crate::features::{review, tracking};

/// One rounded report per day of `range`, oldest first. Empty days included.
pub fn report(ctx: &Ctx, range: Range) -> Result<Vec<DayReport>, Error> {
    let conn = ctx.db.conn();
    let spans = review::service::spans(ctx)?;
    let split = logic::split_by_day(&spans, ctx.config.day_cutoff);
    let topics = tracking::service::topics(conn)?;
    let notes = tracking::service::notes(conn)?;
    let cfg = &ctx.config;
    Ok(logic::days(range)
        .into_iter()
        .map(|d| {
            logic::round(
                &logic::day_report(d, &split, &topics, &notes),
                cfg.round_minutes,
                cfg.min_minutes,
            )
        })
        .collect())
}
