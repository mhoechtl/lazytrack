//! Tidy use cases: preview, gap fill, dropping agent work in idle, lock. Gathering a
//! day crosses features, so `compose` passes it in as a [`Gather`] callback.

use super::logic;
use super::model::{Error, LockNote, Row, RowKind, TidyDay, TidyInput};
use crate::core::ctx::Ctx;
use crate::core::time::{Day, day_of};
use crate::features::tracking::Slot;
use crate::features::{retention, review};

/// Refresh `day` and gather its [`TidyInput`] (`compose::tidy_input`).
pub type Gather<'a> = dyn Fn(&mut Ctx, Day) -> Result<TidyInput, Error> + 'a;

/// The tidied day. A locked day is its frozen copy, never recomputed (D20).
/// Stores nothing.
pub fn preview(ctx: &mut Ctx, day: Day, gather: &Gather) -> Result<TidyDay, Error> {
    if let Some(json) = retention::locked(ctx.db.conn(), day)? {
        return serde_json::from_str(&json).map_err(|_| Error::Frozen);
    }
    Ok(logic::tidy(&gather(ctx, day)?))
}

/// Day of a row, by the configured cutoff.
fn day_of_row(ctx: &Ctx, row: &Row) -> Day {
    day_of(row.start, ctx.config.day_cutoff)
}

/// Put a topic or a break over a gap row: one undo batch. Any other row kind writes
/// nothing. A locked day is refused.
pub fn fill_gap(ctx: &mut Ctx, gap: &Row, with: Slot) -> Result<(), Error> {
    if gap.kind != RowKind::Gap {
        return Ok(());
    }
    if retention::is_locked(ctx.db.conn(), day_of_row(ctx, gap))? {
        return Err(Error::Locked);
    }
    review::service::set_slot(ctx, gap.start, gap.end, with)?;
    Ok(())
}

/// Drop only the agent work of `row` that lies in idle or break time: one undo batch.
/// Needs the day's away and break spans, hence `gather`. Nothing in a gap: no batch.
pub fn drop_gap_agent(ctx: &mut Ctx, row: &Row, gather: &Gather) -> Result<(), Error> {
    if !matches!(row.kind, RowKind::AgentOnly { .. }) {
        return Ok(());
    }
    let day = day_of_row(ctx, row);
    if retention::is_locked(ctx.db.conn(), day)? {
        return Err(Error::Locked);
    }
    let input = gather(ctx, day)?;
    let parts = logic::in_gap_parts(&row.parts, &input.away, &input.breaks);
    if parts.is_empty() {
        return Ok(());
    }
    review::service::drop_agent_parts(ctx, &parts)?;
    Ok(())
}

/// Lock `day` (the user's `L` / `lazytrack lock`; the only caller of
/// `retention::lock`): refresh and tidy what the data says now, then store it with a
/// new undo batch in one transaction, so `u` unlocks until the raw text expires.
/// Gaps stay as they are. Today locks too and says so with [`LockNote::Today`]; a
/// day after today is refused, since a lock stops its attribution.
pub fn lock(
    ctx: &mut Ctx,
    day: Day,
    gather: &Gather,
) -> Result<(TidyDay, Option<LockNote>), Error> {
    let today = day_of(ctx.clock.now(), ctx.config.day_cutoff);
    if day > today {
        return Err(Error::Future);
    }
    if retention::is_locked(ctx.db.conn(), day)? {
        return Err(Error::Locked);
    }
    let tidied = logic::tidy(&gather(ctx, day)?);
    // Serializing plain data cannot fail; an error still never panics.
    let json = serde_json::to_string(&tidied).map_err(|_| Error::Frozen)?;
    let now = ctx.clock.now();
    let tx = ctx.db.conn_mut().transaction().map_err(core)?;
    let batch = review::new_batch_in(&tx, now.utc)?;
    retention::lock(&tx, day, &json, now.utc, batch)?;
    tx.commit().map_err(core)?;
    let note = (day == today).then_some(LockNote::Today);
    Ok((tidied, note))
}

/// Unlock `day` alone (`u` on a locked day in Week or the overlay): later edits stay.
/// `false` when it is not locked; [`Error::UndoBlocked`] once its raw text expired.
pub fn unlock(ctx: &mut Ctx, day: Day) -> Result<bool, Error> {
    Ok(review::service::unlock(ctx, day)?)
}

/// Whether `day` is locked.
pub fn is_locked(ctx: &Ctx, day: Day) -> Result<bool, Error> {
    Ok(retention::is_locked(ctx.db.conn(), day)?)
}

fn core(e: rusqlite::Error) -> Error {
    Error::Core(e.into())
}
