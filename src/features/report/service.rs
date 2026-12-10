//! Report use case: attribution blocks per day, totalled and rounded.
//! Callers refresh attribution for the range first (see `compose::report`).

use super::logic;
use super::model::{DayReport, Error, Range, TopicNote};
use crate::core::ctx::Ctx;
use crate::features::{attribution, review, tracking};

/// One rounded report per day of `range`, oldest first. Empty days included.
/// `topic_notes` are the branch notes of the range (`compose::branch_notes`).
pub fn report(ctx: &Ctx, range: Range, topic_notes: &[TopicNote]) -> Result<Vec<DayReport>, Error> {
    let conn = ctx.db.conn();
    let days = logic::days(range);
    let (Some(first), Some(last)) = (days.first(), days.last()) else {
        return Ok(Vec::new());
    };
    let blocks = attribution::service::blocks(conn, *first, *last)?;
    let spans = review::service::spans(ctx)?;
    let split = logic::split_by_day(&spans, ctx.config.day_cutoff);
    let topics = tracking::service::topics(conn)?;
    let notes = tracking::service::notes(conn)?;
    let cfg = &ctx.config;
    let mut out = Vec::with_capacity(days.len());
    for d in days {
        let hinted = attribution::service::hinted(conn, d)?;
        out.push(logic::round(
            &logic::day_report(d, &blocks, &split, &topics, &notes, &hinted, topic_notes),
            cfg.round_minutes,
            cfg.min_minutes,
        ));
    }
    Ok(out)
}
