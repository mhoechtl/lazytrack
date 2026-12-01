//! Edit use cases. Each edit is one batch of override rows sharing one `created_at`.

use super::logic::{apply_overrides, closed};
use super::model::{Action, Error, Span};
use super::store;
use crate::core::ctx::Ctx;
use crate::core::time::Instant;
use crate::features::tracking::{self, Slot, TopicId};

/// Timer intervals up to now with every override applied, oldest first.
pub fn spans(ctx: &Ctx) -> Result<Vec<Span>, Error> {
    let now = ctx.clock.now();
    let conn = ctx.db.conn();
    let base = closed(&tracking::service::history(conn, now)?, now);
    Ok(apply_overrides(&base, &store::all(conn)?))
}

/// Write `rows` as one batch in one transaction.
fn write(ctx: &mut Ctx, rows: &[(Instant, Instant, Action)]) -> Result<(), Error> {
    if rows.iter().any(|(s, e, _)| s.utc >= e.utc) {
        return Err(Error::Empty);
    }
    let mut created = ctx.clock.now().utc;
    let tx = ctx.db.conn_mut().transaction()?;
    if let Some(latest) = store::latest_batch(&tx)?
        && created <= latest
    {
        // Keep batches distinct so undo removes exactly one edit.
        created = latest.checked_add(jiff::SignedDuration::from_millis(1))?;
    }
    for (s, e, a) in rows {
        store::insert(&tx, *s, *e, *a, created)?;
    }
    tx.commit()?;
    Ok(())
}

/// Put `what` over `[start, end]`.
pub fn set_slot(ctx: &mut Ctx, start: Instant, end: Instant, what: Slot) -> Result<(), Error> {
    write(ctx, &[(start, end, Action::of(what))])
}

pub fn reassign(ctx: &mut Ctx, span: &Span, topic: TopicId) -> Result<(), Error> {
    set_slot(ctx, span.start, span.end, Slot::Topic(topic))
}

pub fn delete(ctx: &mut Ctx, span: &Span) -> Result<(), Error> {
    write(ctx, &[(span.start, span.end, Action::Delete)])
}

/// Extend `span` over the gap and `next`.
pub fn merge_next(ctx: &mut Ctx, span: &Span, next: &Span) -> Result<(), Error> {
    write(ctx, &[(span.start, next.end, Action::of(span.what))])
}

/// Split `span` in two at `at`.
pub fn cut(ctx: &mut Ctx, span: &Span, at: Instant) -> Result<(), Error> {
    if !(span.start.utc < at.utc && at.utc < span.end.utc) {
        return Err(Error::Empty);
    }
    let a = Action::of(span.what);
    write(ctx, &[(span.start, at, a), (at, span.end, a)])
}

/// Move `span` to `[start, end]`.
pub fn edit(ctx: &mut Ctx, span: &Span, start: Instant, end: Instant) -> Result<(), Error> {
    if start.utc >= end.utc {
        return Err(Error::Empty);
    }
    write(
        ctx,
        &[
            (span.start, span.end, Action::Delete),
            (start, end, Action::of(span.what)),
        ],
    )
}

/// Remove the newest edit. `false` when there is nothing to undo.
pub fn undo(ctx: &mut Ctx) -> Result<bool, Error> {
    let tx = ctx.db.conn_mut().transaction()?;
    let Some(latest) = store::latest_batch(&tx)? else {
        return Ok(false);
    };
    store::delete_batch(&tx, latest)?;
    tx.commit()?;
    Ok(true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::config::Config;
    use crate::core::db::open_in_memory;
    use crate::core::time::FixedClock;

    const H: i64 = 3_600_000;

    fn at(ms: i64) -> Instant {
        Instant {
            utc: jiff::Timestamp::from_millisecond(ms).unwrap(),
            offset: jiff::tz::Offset::UTC,
        }
    }

    fn ctx_at(ms: i64) -> Ctx {
        Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(FixedClock(at(ms))),
            config: Config::default(),
        }
    }

    fn set_now(ctx: &mut Ctx, ms: i64) {
        ctx.clock = Box::new(FixedClock(at(ms)));
    }

    fn ms(spans: &[Span]) -> Vec<(i64, i64)> {
        spans
            .iter()
            .map(|s| (s.start.utc.as_millisecond(), s.end.utc.as_millisecond()))
            .collect()
    }

    #[test]
    fn edit_shrink_then_undo_restores() {
        let mut ctx = ctx_at(9 * H);
        tracking::service::start(&mut ctx, Some("a")).unwrap();
        set_now(&mut ctx, 11 * H);
        tracking::service::stop(&mut ctx).unwrap();
        let before = spans(&ctx).unwrap();
        edit(&mut ctx, &before[0], at(9 * H + H / 2), at(10 * H)).unwrap();
        assert_eq!(ms(&spans(&ctx).unwrap()), vec![(9 * H + H / 2, 10 * H)]);
        assert!(undo(&mut ctx).unwrap());
        assert_eq!(spans(&ctx).unwrap(), before);
    }

    #[test]
    fn merge_fills_gap() {
        let mut ctx = ctx_at(9 * H);
        tracking::service::start(&mut ctx, Some("a")).unwrap();
        set_now(&mut ctx, 10 * H);
        tracking::service::stop(&mut ctx).unwrap();
        set_now(&mut ctx, 11 * H);
        tracking::service::start(&mut ctx, Some("b")).unwrap();
        set_now(&mut ctx, 12 * H);
        tracking::service::stop(&mut ctx).unwrap();
        let s = spans(&ctx).unwrap();
        merge_next(&mut ctx, &s[0], &s[1]).unwrap();
        let got = spans(&ctx).unwrap();
        assert_eq!(ms(&got), vec![(9 * H, 12 * H)]);
        assert_eq!(got[0].what, s[0].what);
    }

    #[test]
    fn undo_empty_is_none() {
        let mut ctx = ctx_at(0);
        assert!(!undo(&mut ctx).unwrap());
    }
}
