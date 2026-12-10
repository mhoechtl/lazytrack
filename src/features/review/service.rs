//! Edit use cases. Each edit is one batch of override rows sharing one `batches` id.

use rusqlite::Connection;

use super::logic::{apply_overrides, closed, join_at};
use super::model::{Action, Error, Span, Undone};
use super::store;
use crate::core::ctx::Ctx;
use crate::core::time::{Day, Instant};
use crate::features::retention;
use crate::features::tracking::{self, Slot, TopicId};

/// Timer intervals up to now with every override applied, oldest first.
pub fn spans(ctx: &Ctx) -> Result<Vec<Span>, Error> {
    let now = ctx.clock.now();
    let conn = ctx.db.conn();
    let base = closed(&tracking::service::history(conn, now)?, now);
    Ok(apply_overrides(&base, &store::all(conn)?))
}

/// Start of the `start --at` backdate that ends at the running timer's start event
/// `since` on topic `topic`, if any (latest one wins).
fn backdated_start(ctx: &Ctx, topic: TopicId, since: Instant) -> Result<Option<Instant>, Error> {
    Ok(store::all(ctx.db.conn())?
        .iter()
        .rfind(|o| o.action == Action::Timer(topic) && o.end.utc == since.utc)
        .map(|o| o.start))
}

/// `stop` with the elapsed time counted from a backdated start.
pub fn stop(ctx: &mut Ctx) -> Result<tracking::service::Stopped, Error> {
    let since = match status(ctx)? {
        Some(tracking::service::Status::Running { since, .. }) => Some(since),
        _ => None,
    };
    let mut stopped = tracking::service::stop(ctx)?;
    if let (tracking::service::Stopped::Stopped { elapsed, .. }, Some(since)) =
        (&mut stopped, since)
    {
        *elapsed = since.utc.duration_until(ctx.clock.now().utc);
    }
    Ok(stopped)
}

/// End the running timer at `at`. Inside a backdated start (before the timer event),
/// one batch deletes `[at, now]` and stops the timer now, which ends it at `at`.
pub fn stop_at(ctx: &mut Ctx, at: Instant) -> Result<tracking::service::Stopped, Error> {
    let raw = tracking::service::status(ctx)?;
    let (
        Some(tracking::service::Status::Running {
            since: raw_since, ..
        }),
        Some(tracking::service::Status::Running { topic, since, .. }),
    ) = (raw, status(ctx)?)
    else {
        return Ok(tracking::service::stop_at(ctx, at)?);
    };
    if at.utc > raw_since.utc || at.utc <= since.utc {
        return Ok(tracking::service::stop_at(ctx, at)?);
    }
    let now = ctx.clock.now();
    let tx = ctx.db.conn_mut().transaction()?;
    let batch = store::new_batch(&tx, now.utc)?;
    store::insert(&tx, at, now, Action::Delete, batch)?;
    tracking::service::stop_in(&tx, now, batch)?;
    tx.commit()?;
    Ok(tracking::service::Stopped::Stopped {
        topic,
        elapsed: since.utc.duration_until(at.utc),
    })
}

/// Today's spans with a backdated start shown as one row with the timer (see
/// [`join_at`]).
pub fn rows(ctx: &Ctx) -> Result<Vec<Span>, Error> {
    let spans = spans(ctx)?;
    Ok(match tracking::service::status(ctx)? {
        Some(tracking::service::Status::Running { topic, since, .. })
            if backdated_start(ctx, topic.id, since)?.is_some() =>
        {
            join_at(&spans, since)
        }
        _ => spans,
    })
}

/// Timer status with a running timer's start taken from the effective spans, so a
/// backdated start (`start --at`) counts from the time it was backdated to.
pub fn status(ctx: &Ctx) -> Result<Option<tracking::service::Status>, Error> {
    let status = tracking::service::status(ctx)?;
    let Some(tracking::service::Status::Running { topic, since, .. }) = status else {
        return Ok(status);
    };
    let now = ctx.clock.now();
    let since = if backdated_start(ctx, topic.id, since)?.is_some() {
        spans(ctx)?
            .iter()
            .rfind(|s| s.what == Slot::Topic(topic.id) && s.end.utc == since.utc)
            .map_or(since, |s| s.start)
    } else {
        since
    };
    Ok(Some(tracking::service::Status::Running {
        topic,
        since,
        elapsed: since.utc.duration_until(now.utc),
    }))
}

/// A new, empty undo batch inside the caller's transaction (`tx` derefs to a
/// `Connection`), for another feature's edit that one `u` must remove (a day lock).
pub fn new_batch_in(tx: &Connection, now: jiff::Timestamp) -> crate::core::error::Result<i64> {
    store::new_batch(tx, now)
}

/// Write `rows` as one batch in one transaction.
fn write(ctx: &mut Ctx, rows: &[(Instant, Instant, Action)]) -> Result<(), Error> {
    write_batch(ctx, rows).map(|_| ())
}

/// [`write`], returning the undo batch id.
fn write_batch(ctx: &mut Ctx, rows: &[(Instant, Instant, Action)]) -> Result<i64, Error> {
    if rows.iter().any(|(s, e, _)| s.utc >= e.utc) {
        return Err(Error::Empty);
    }
    let now = ctx.clock.now().utc;
    let tx = ctx.db.conn_mut().transaction()?;
    let batch = store::new_batch(&tx, now)?;
    for (s, e, a) in rows {
        store::insert(&tx, *s, *e, *a, batch)?;
    }
    tx.commit()?;
    Ok(batch)
}

/// Put `what` over `[start, end]`. When `end` is now and a timer runs, the
/// timer follows: it switches to `what` so the row keeps growing as edited.
pub fn set_slot(ctx: &mut Ctx, start: Instant, end: Instant, what: Slot) -> Result<(), Error> {
    write(ctx, &[(start, end, Action::of(what))])?;
    if !reaches_running(ctx, end)? {
        return Ok(());
    }
    match what {
        Slot::Topic(id) => {
            let topics = tracking::service::topics(ctx.db.conn())?;
            if let Some(t) = topics.into_iter().find(|t| t.id == id) {
                tracking::service::start(ctx, Some(&t.name))?;
            }
        }
        Slot::Break => {
            if !matches!(
                tracking::service::status(ctx)?,
                Some(tracking::service::Status::OnBreak { .. })
            ) {
                tracking::service::take_break(ctx, None, None)?;
            }
        }
    }
    Ok(())
}

/// Whether a span ending at `end` is the row a running timer still grows.
fn reaches_running(ctx: &Ctx, end: Instant) -> Result<bool, Error> {
    Ok(end.utc == ctx.clock.now().utc && tracking::service::status(ctx)?.is_some())
}

pub fn reassign(ctx: &mut Ctx, span: &Span, topic: TopicId) -> Result<(), Error> {
    set_slot(ctx, span.start, span.end, Slot::Topic(topic))
}

/// Remove `span`. Deleting the running row also stops the timer.
pub fn delete(ctx: &mut Ctx, span: &Span) -> Result<(), Error> {
    write(ctx, &[(span.start, span.end, Action::Delete)])?;
    if reaches_running(ctx, span.end)? {
        tracking::service::stop(ctx)?;
    }
    Ok(())
}

/// Drop agent-only time in `[start, end]` (one undoable batch).
pub fn drop_agent(ctx: &mut Ctx, start: Instant, end: Instant) -> Result<(), Error> {
    write(ctx, &[(start, end, Action::DropAgent)])
}

/// Drop the agent-only time of every part in one undo batch, so one `u` restores a
/// whole session row. Returns the batch id.
pub fn drop_agent_parts(ctx: &mut Ctx, parts: &[(Instant, Instant)]) -> Result<i64, Error> {
    let rows: Vec<_> = parts
        .iter()
        .map(|&(s, e)| (s, e, Action::DropAgent))
        .collect();
    write_batch(ctx, &rows)
}

/// Every stored override, oldest batch first.
pub fn overrides(ctx: &Ctx) -> Result<Vec<super::model::Override>, Error> {
    Ok(store::all(ctx.db.conn())?)
}

/// Topic merge: point every override of `from` at `to`. Batches are kept, so undo
/// still removes a moved override with the rest of its edit.
pub fn move_topic(conn: &Connection, from: TopicId, to: TopicId) -> crate::core::error::Result<()> {
    store::move_topic(conn, from, to)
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

/// `lazytrack start TOPIC --at AT`: the timer runs `typed` from now on and a `Timer`
/// override puts it over `[at, now]` (new range wins). The start event and the override
/// share one batch, so one undo removes both. `None` resumes the last topic.
pub fn start_at(
    ctx: &mut Ctx,
    typed: Option<&str>,
    at: Instant,
) -> Result<tracking::service::Started, tracking::Error> {
    let now = ctx.clock.now();
    tracking::logic::check_start_at(at, now, ctx.config.day_cutoff)?;
    // A typed HH:MM in the current minute means now: no backdating batch.
    if now.utc.duration_since(at.utc) < jiff::SignedDuration::from_mins(1) {
        return tracking::service::start(ctx, typed);
    }
    let tx = ctx.db.conn_mut().transaction()?;
    let batch = store::new_batch(&tx, now.utc)?;
    let started = tracking::service::start_in(&tx, typed, now, Some(batch))?;
    store::insert(&tx, at, now, Action::Timer(started.topic().id), batch)?;
    tx.commit()?;
    Ok(started)
}

/// TUI `i`: put the timer on topic `name` over `[start, end]` (agent time kept) as one batch. The topic is found or
/// created in the same transaction; when the range ends at now on a running timer, the
/// timer switches to it inside the batch too, so one undo restores everything but the
/// topic row itself.
pub fn insert(ctx: &mut Ctx, start: Instant, end: Instant, name: &str) -> Result<(), Error> {
    if start.utc >= end.utc {
        return Err(Error::Empty);
    }
    let running = reaches_running(ctx, end)?;
    let now = ctx.clock.now();
    let tx = ctx.db.conn_mut().transaction()?;
    let topic = tracking::service::ensure_topic_in(&tx, name, now.utc)?;
    let batch = store::new_batch(&tx, now.utc)?;
    store::insert(&tx, start, end, Action::Timer(topic.id), batch)?;
    if running {
        tracking::service::start_in(&tx, Some(&topic.name), now, Some(batch))?;
    }
    tx.commit()?;
    Ok(())
}

/// Set a context hint (TUI `h`, `lazytrack hint`) as its own undo batch.
pub fn hint(
    ctx: &mut Ctx,
    topic: &str,
    note: Option<&str>,
) -> Result<tracking::Topic, tracking::Error> {
    let now = ctx.clock.now();
    let tx = ctx.db.conn_mut().transaction()?;
    let batch = store::new_batch(&tx, now.utc)?;
    let t = tracking::service::hint_in(&tx, topic, note, now, batch)?;
    tx.commit()?;
    Ok(t)
}

/// End the active hint as its own undo batch. `away` (see
/// `tracking::logic::hint_spans`) decides whether a hint is still active; an ended
/// one gives [`tracking::Error::NoHint`] and writes nothing.
pub fn end_hint(
    ctx: &mut Ctx,
    away: &[(Instant, Instant)],
) -> Result<tracking::Topic, tracking::Error> {
    let now = ctx.clock.now();
    let cutoff = ctx.config.day_cutoff;
    let tx = ctx.db.conn_mut().transaction()?;
    let batch = store::new_batch(&tx, now.utc)?;
    let t = tracking::service::end_hint_in(&tx, away, now, cutoff, batch)?;
    tx.commit()?;
    Ok(t)
}

/// Remove the newest edit and say what it was. `None` when there is nothing to undo.
pub fn undo(ctx: &mut Ctx) -> Result<Option<Undone>, Error> {
    let tx = ctx.db.conn_mut().transaction()?;
    let Some(latest) = store::latest_batch(&tx)? else {
        return Ok(None);
    };
    let undone = delete_in(&tx, latest)?;
    tx.commit()?;
    Ok(Some(undone))
}

/// Unlock `day` alone: delete only its lock batch, newer edits stay. `false` when the
/// day is not locked; [`Error::UndoBlocked`] after its raw text expired.
pub fn unlock(ctx: &mut Ctx, day: Day) -> Result<bool, Error> {
    let tx = ctx.db.conn_mut().transaction()?;
    let Some(batch) = retention::lock_batch(&tx, day).map_err(retention_err)? else {
        return Ok(false);
    };
    delete_in(&tx, batch)?;
    tx.commit()?;
    Ok(true)
}

fn retention_err(e: retention::Error) -> Error {
    match e {
        retention::Error::Core(e) => Error::Core(e),
        // Only `lock` returns `Locked`; reading never does.
        retention::Error::Locked => Error::UndoBlocked,
    }
}

/// Delete `batch` inside `tx` and say what it held.
fn delete_in(tx: &Connection, batch: i64) -> Result<Undone, Error> {
    let undone = if let Some(day) = retention::day_of_batch(tx, batch).map_err(retention_err)? {
        Undone::Unlocked(day)
    } else {
        let kinds = store::batch_kinds(tx, batch)?;
        if kinds.iter().any(|k| k == "hint") {
            Undone::Hint
        } else if kinds.iter().any(|k| k == "hint_end") {
            Undone::HintEnd
        } else {
            Undone::Edit
        }
    };
    match store::delete_batch(tx, batch) {
        Ok(_) => {}
        // The `days` trigger refuses to delete the batch of an expired lock; the
        // dropped transaction rolls back everything `delete_batch` did before.
        Err(crate::core::error::Error::Db(rusqlite::Error::SqliteFailure(e, Some(msg))))
            if e.code == rusqlite::ErrorCode::ConstraintViolation
                && msg.contains("locked day expired") =>
        {
            return Err(Error::UndoBlocked);
        }
        Err(e) => return Err(e.into()),
    }
    Ok(undone)
}

/// Record a sort answer (inside the caller's transaction). A rule answer passes its
/// rule and, when it overwrote one, the prior `(topic_id, flags, confirmed_at)`;
/// `Later` passes the card key, stored only as a hash with the snooze end.
pub fn record_answer(
    conn: &Connection,
    answer: super::Answer,
    rule_id: Option<i64>,
    prior: Option<(Option<i64>, i64, i64)>,
    key: &str,
    now_ms: i64,
) -> crate::core::error::Result<i64> {
    const DAY_MS: i64 = 86_400_000;
    let snooze = matches!(answer, super::Answer::Later).then(|| {
        (
            super::sort::key_hash(key),
            now_ms + super::sort::SNOOZE_DAYS * DAY_MS,
        )
    });
    let pending = matches!(answer, super::Answer::Blocked);
    store::insert_answer(
        conn,
        answer.as_str(),
        rule_id,
        snooze,
        prior,
        pending,
        now_ms,
    )
}

/// Key hashes of live snoozes, as [`super::sort::rank`] takes them.
pub fn snoozed(
    conn: &Connection,
    now_ms: i64,
) -> crate::core::error::Result<std::collections::HashSet<u64>> {
    Ok(super::sort::snooze_set(&store::snoozed(conn, now_ms)?))
}

/// The newest sort answer, if any.
pub fn last_answer(
    conn: &Connection,
) -> crate::core::error::Result<Option<super::model::LastAnswer>> {
    store::last_answer(conn)
}

pub fn delete_answer(conn: &Connection, id: i64) -> crate::core::error::Result<()> {
    store::delete_answer(conn, id)
}

/// How many Blocked answers still wait for their DB scrub.
pub fn pending_scrubs(conn: &Connection) -> crate::core::error::Result<usize> {
    store::pending_scrubs(conn)
}

pub fn clear_pending_scrubs(conn: &Connection) -> crate::core::error::Result<()> {
    store::clear_pending_scrubs(conn)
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

    fn count(ctx: &Ctx, sql: &str) -> i64 {
        ctx.db.conn().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn undo_deletes_the_hint_and_its_note() {
        let mut ctx = ctx_at(12 * H);
        hint(&mut ctx, "acme", Some("review")).unwrap();
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM notes"), 1);
        assert!(undo(&mut ctx).unwrap().is_some());
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM notes"), 0);
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM manual_events"), 0);
    }

    #[test]
    fn end_hint_after_long_away_writes_nothing() {
        let mut ctx = ctx_at(9 * H);
        hint(&mut ctx, "acme", None).unwrap();
        set_now(&mut ctx, 11 * H);
        let away = [(at(9 * H + H / 4), at(10 * H + H / 4))];
        assert!(matches!(
            end_hint(&mut ctx, &away),
            Err(tracking::Error::NoHint)
        ));
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM manual_events"), 1);
        assert!(end_hint(&mut ctx, &[]).is_ok());
    }

    #[test]
    fn drop_agent_parts_is_one_batch() {
        let mut ctx = ctx_at(12 * H);
        let parts = [(at(9 * H), at(10 * H)), (at(11 * H), at(12 * H))];
        let batch = drop_agent_parts(&mut ctx, &parts).unwrap();
        let all = overrides(&ctx).unwrap();
        assert_eq!(all.len(), 2);
        assert!(
            all.iter()
                .all(|o| o.batch == batch && o.action == Action::DropAgent)
        );
        assert!(undo(&mut ctx).unwrap().is_some());
        assert_eq!(overrides(&ctx).unwrap().len(), 0);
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
        assert!(undo(&mut ctx).unwrap().is_some());
        assert_eq!(spans(&ctx).unwrap(), before);
    }

    #[test]
    fn two_edits_in_the_same_ms_undo_separately() {
        let mut ctx = ctx_at(9 * H);
        tracking::service::start(&mut ctx, Some("a")).unwrap();
        set_now(&mut ctx, 11 * H);
        tracking::service::stop(&mut ctx).unwrap();
        let before = spans(&ctx).unwrap();
        edit(&mut ctx, &before[0], at(9 * H + H / 2), at(11 * H)).unwrap();
        let once = spans(&ctx).unwrap();
        edit(&mut ctx, &once[0], at(10 * H), at(11 * H)).unwrap();
        assert!(undo(&mut ctx).unwrap().is_some());
        assert_eq!(spans(&ctx).unwrap(), once);
        assert!(undo(&mut ctx).unwrap().is_some());
        assert_eq!(spans(&ctx).unwrap(), before);
        assert!(undo(&mut ctx).unwrap().is_none());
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

    fn running_name(ctx: &Ctx) -> Option<String> {
        match tracking::service::status(ctx).unwrap() {
            Some(tracking::service::Status::Running { topic, .. }) => Some(topic.name),
            _ => None,
        }
    }

    #[test]
    fn reassign_running_row_switches_timer() {
        let mut ctx = ctx_at(9 * H);
        tracking::service::start(&mut ctx, Some("internal")).unwrap();
        set_now(&mut ctx, 10 * H);
        let other = tracking::service::ensure_topic(&mut ctx, "other").unwrap();
        let s = spans(&ctx).unwrap();
        set_slot(&mut ctx, s[0].start, s[0].end, Slot::Topic(other.id)).unwrap();
        set_now(&mut ctx, 11 * H);
        assert_eq!(running_name(&ctx).as_deref(), Some("other"));
        let got = spans(&ctx).unwrap();
        assert_eq!(ms(&got), vec![(9 * H, 10 * H), (10 * H, 11 * H)]);
        assert!(got.iter().all(|s| s.what == Slot::Topic(other.id)));
    }

    #[test]
    fn reassign_running_row_to_break_starts_break() {
        let mut ctx = ctx_at(9 * H);
        tracking::service::start(&mut ctx, Some("internal")).unwrap();
        set_now(&mut ctx, 10 * H);
        let s = spans(&ctx).unwrap();
        set_slot(&mut ctx, s[0].start, s[0].end, Slot::Break).unwrap();
        set_now(&mut ctx, 11 * H);
        assert!(matches!(
            tracking::service::status(&ctx).unwrap(),
            Some(tracking::service::Status::OnBreak { .. })
        ));
    }

    #[test]
    fn delete_running_row_stops_timer() {
        let mut ctx = ctx_at(9 * H);
        tracking::service::start(&mut ctx, Some("internal")).unwrap();
        set_now(&mut ctx, 10 * H);
        let s = spans(&ctx).unwrap();
        delete(&mut ctx, &s[0]).unwrap();
        set_now(&mut ctx, 11 * H);
        assert!(tracking::service::status(&ctx).unwrap().is_none());
        assert_eq!(ms(&spans(&ctx).unwrap()), vec![]);
    }

    const MIN: i64 = 60_000;

    fn rows(ctx: &Ctx) -> Vec<(String, i64, i64)> {
        let names = tracking::service::topics(ctx.db.conn()).unwrap();
        spans(ctx)
            .unwrap()
            .iter()
            .map(|s| {
                let name = match s.what {
                    Slot::Topic(id) => names.iter().find(|t| t.id == id).unwrap().name.clone(),
                    Slot::Break => "break".to_owned(),
                };
                (
                    name,
                    s.start.utc.as_millisecond(),
                    s.end.utc.as_millisecond(),
                )
            })
            .collect()
    }

    #[test]
    fn start_at_and_insert_write_timer_overrides() {
        let mut ctx = ctx_at(9 * H);
        tracking::service::start(&mut ctx, Some("acme")).unwrap();
        set_now(&mut ctx, 10 * H);
        start_at(&mut ctx, Some("beta"), at(9 * H + 30 * MIN)).unwrap();
        insert(&mut ctx, at(7 * H), at(8 * H), "gamma").unwrap();
        let ovs = overrides(&ctx).unwrap();
        assert_eq!(ovs.len(), 2);
        assert!(ovs.iter().all(|o| matches!(o.action, Action::Timer(_))));
    }

    #[test]
    fn status_after_start_at_counts_from_at() {
        let mut ctx = ctx_at(10 * H);
        start_at(&mut ctx, Some("a"), at(9 * H)).unwrap();
        set_now(&mut ctx, 11 * H);
        let Some(tracking::service::Status::Running { since, elapsed, .. }) = status(&ctx).unwrap()
        else {
            panic!()
        };
        assert_eq!(since, at(9 * H));
        assert_eq!(elapsed, jiff::SignedDuration::from_hours(2));
    }

    #[test]
    fn stop_counts_from_the_backdated_start_and_stop_at_may_end_inside_it() {
        let mut ctx = ctx_at(10 * H);
        start_at(&mut ctx, Some("a"), at(9 * H)).unwrap();
        set_now(&mut ctx, 11 * H);
        let tracking::service::Stopped::Stopped { elapsed, .. } = stop(&mut ctx).unwrap() else {
            panic!()
        };
        assert_eq!(elapsed, jiff::SignedDuration::from_hours(2));
        let mut ctx = ctx_at(10 * H);
        start_at(&mut ctx, Some("a"), at(9 * H)).unwrap();
        set_now(&mut ctx, 11 * H);
        stop_at(&mut ctx, at(9 * H + 30 * MIN)).unwrap();
        assert_eq!(rows(&ctx), vec![("a".into(), 9 * H, 9 * H + 30 * MIN)]);
        assert!(undo(&mut ctx).unwrap().is_some());
        assert_eq!(running_name(&ctx).as_deref(), Some("a"));
    }

    #[test]
    fn status_ignores_an_earlier_reassigned_span_of_the_same_topic() {
        let mut ctx = ctx_at(9 * H);
        tracking::service::start(&mut ctx, Some("b")).unwrap();
        set_now(&mut ctx, 10 * H);
        tracking::service::start(&mut ctx, Some("a")).unwrap();
        let a = tracking::service::find_topic(ctx.db.conn(), "a")
            .unwrap()
            .id;
        set_now(&mut ctx, 11 * H);
        set_slot(&mut ctx, at(9 * H), at(10 * H), Slot::Topic(a)).unwrap();
        let Some(tracking::service::Status::Running { since, .. }) = status(&ctx).unwrap() else {
            panic!()
        };
        assert_eq!(since, at(10 * H));
    }

    #[test]
    fn rows_show_a_running_backdated_start_as_one_row() {
        let mut ctx = ctx_at(10 * H);
        start_at(&mut ctx, Some("a"), at(9 * H)).unwrap();
        set_now(&mut ctx, 11 * H);
        assert_eq!(ms(&super::rows(&ctx).unwrap()), vec![(9 * H, 11 * H)]);
    }

    #[test]
    fn undo_after_timer_moved_on_keeps_the_start() {
        let mut ctx = ctx_at(10 * H + 30 * MIN);
        start_at(&mut ctx, Some("a"), at(9 * H + 30 * MIN)).unwrap();
        set_now(&mut ctx, 12 * H + 30 * MIN);
        tracking::service::stop(&mut ctx).unwrap();
        assert!(undo(&mut ctx).unwrap().is_some());
        assert_eq!(
            rows(&ctx),
            vec![("a".into(), 10 * H + 30 * MIN, 12 * H + 30 * MIN)]
        );
    }

    #[test]
    fn start_at_trims_running_and_undo_restores() {
        let mut ctx = ctx_at(10 * H);
        tracking::service::start(&mut ctx, Some("acme")).unwrap();
        set_now(&mut ctx, 10 * H + 30 * MIN);
        start_at(&mut ctx, Some("beta"), at(9 * H + 30 * MIN)).unwrap();
        assert_eq!(
            rows(&ctx),
            vec![("beta".into(), 9 * H + 30 * MIN, 10 * H + 30 * MIN)]
        );
        assert_eq!(running_name(&ctx).as_deref(), Some("beta"));
        // Known seam: the timer grows as its own row from the start event on.
        set_now(&mut ctx, 11 * H);
        assert_eq!(
            rows(&ctx),
            vec![
                ("beta".into(), 9 * H + 30 * MIN, 10 * H + 30 * MIN),
                ("beta".into(), 10 * H + 30 * MIN, 11 * H),
            ]
        );
        assert!(undo(&mut ctx).unwrap().is_some());
        assert_eq!(running_name(&ctx).as_deref(), Some("acme"));
        assert_eq!(rows(&ctx), vec![("acme".into(), 10 * H, 11 * H)]);
        assert!(undo(&mut ctx).unwrap().is_none());
    }

    #[test]
    fn start_at_keeps_earlier_part_and_resumes_last_topic() {
        let mut ctx = ctx_at(8 * H);
        tracking::service::start(&mut ctx, Some("acme")).unwrap();
        set_now(&mut ctx, 9 * H);
        tracking::service::stop(&mut ctx).unwrap();
        set_now(&mut ctx, 10 * H);
        start_at(&mut ctx, None, at(8 * H + 30 * MIN)).unwrap();
        assert_eq!(
            rows(&ctx),
            vec![
                ("acme".into(), 8 * H, 8 * H + 30 * MIN),
                ("acme".into(), 8 * H + 30 * MIN, 10 * H)
            ]
        );
        assert_eq!(running_name(&ctx).as_deref(), Some("acme"));
    }

    #[test]
    fn start_at_during_break_covers_it() {
        let mut ctx = ctx_at(9 * H);
        tracking::service::start(&mut ctx, Some("acme")).unwrap();
        set_now(&mut ctx, 10 * H);
        tracking::service::take_break(&mut ctx, None, None).unwrap();
        set_now(&mut ctx, 11 * H);
        start_at(&mut ctx, Some("beta"), at(10 * H + 30 * MIN)).unwrap();
        assert_eq!(
            rows(&ctx),
            vec![
                ("acme".into(), 9 * H, 10 * H),
                ("break".into(), 10 * H, 10 * H + 30 * MIN),
                ("beta".into(), 10 * H + 30 * MIN, 11 * H),
            ]
        );
    }

    #[test]
    fn start_at_now_same_topic_leaves_no_batch() {
        let mut ctx = ctx_at(9 * H);
        tracking::service::start(&mut ctx, Some("acme")).unwrap();
        set_now(&mut ctx, 10 * H);
        start_at(&mut ctx, Some("acme"), at(10 * H)).unwrap();
        assert!(undo(&mut ctx).unwrap().is_none());
    }

    fn ins(ctx: &mut Ctx, s: i64, e: i64, name: &str) {
        insert(ctx, at(s), at(e), name).unwrap();
    }

    #[test]
    fn insert_up_to_now_switches_timer_in_the_batch() {
        let mut ctx = ctx_at(9 * H);
        tracking::service::start(&mut ctx, Some("acme")).unwrap();
        set_now(&mut ctx, 10 * H);
        ins(&mut ctx, 9 * H + 30 * MIN, 10 * H, "beta");
        assert_eq!(running_name(&ctx).as_deref(), Some("beta"));
        assert!(undo(&mut ctx).unwrap().is_some());
        assert_eq!(running_name(&ctx).as_deref(), Some("acme"));
        assert_eq!(rows(&ctx), vec![("acme".into(), 9 * H, 10 * H)]);
    }

    fn closed_run(ctx: &mut Ctx, topic: &str, s: i64, e: i64) {
        set_now(ctx, s);
        tracking::service::start(ctx, Some(topic)).unwrap();
        set_now(ctx, e);
        tracking::service::stop(ctx).unwrap();
    }

    #[test]
    fn insert_inside_row_splits_it_and_undo_restores() {
        let mut ctx = ctx_at(0);
        closed_run(&mut ctx, "acme", 9 * H, 12 * H);
        let before = rows(&ctx);
        ins(&mut ctx, 10 * H, 11 * H, "beta");
        assert_eq!(
            rows(&ctx),
            vec![
                ("acme".into(), 9 * H, 10 * H),
                ("beta".into(), 10 * H, 11 * H),
                ("acme".into(), 11 * H, 12 * H),
            ]
        );
        assert!(undo(&mut ctx).unwrap().is_some());
        assert_eq!(rows(&ctx), before);
    }

    #[test]
    fn insert_spanning_two_rows_and_covering_one() {
        let mut ctx = ctx_at(0);
        closed_run(&mut ctx, "a", 9 * H, 10 * H);
        closed_run(&mut ctx, "b", 10 * H, 11 * H);
        closed_run(&mut ctx, "c", 11 * H, 12 * H);
        ins(&mut ctx, 9 * H + 30 * MIN, 11 * H + 30 * MIN, "x");
        assert_eq!(
            rows(&ctx),
            vec![
                ("a".into(), 9 * H, 9 * H + 30 * MIN),
                ("x".into(), 9 * H + 30 * MIN, 11 * H + 30 * MIN),
                ("c".into(), 11 * H + 30 * MIN, 12 * H),
            ]
        );
    }

    #[test]
    fn insert_touching_a_break_keeps_it() {
        let mut ctx = ctx_at(9 * H);
        tracking::service::start(&mut ctx, Some("acme")).unwrap();
        set_now(&mut ctx, 10 * H);
        tracking::service::take_break(&mut ctx, None, None).unwrap();
        set_now(&mut ctx, 11 * H);
        tracking::service::take_break(&mut ctx, None, None).unwrap();
        set_now(&mut ctx, 12 * H);
        tracking::service::stop(&mut ctx).unwrap();
        ins(&mut ctx, 9 * H + 30 * MIN, 10 * H, "beta");
        assert_eq!(
            rows(&ctx),
            vec![
                ("acme".into(), 9 * H, 9 * H + 30 * MIN),
                ("beta".into(), 9 * H + 30 * MIN, 10 * H),
                ("break".into(), 10 * H, 11 * H),
                ("acme".into(), 11 * H, 12 * H),
            ]
        );
    }

    #[test]
    fn undo_empty_is_none() {
        let mut ctx = ctx_at(0);
        assert!(undo(&mut ctx).unwrap().is_none());
    }
}
