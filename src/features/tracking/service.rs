//! Timer use cases. Glue between store and logic.

use jiff::SignedDuration;
use rusqlite::Connection;

use super::logic::{self, Resolve};
use super::model::{Error, HintSpan, Note, Slot, TimerInterval, TimerKind, Topic, TopicId};
use super::store;
use crate::core::ctx::Ctx;
use crate::core::time::{Cutoff, Instant, day_of};

pub enum Started {
    New(Topic),
    Resumed(Topic),
    Switched {
        from: Topic,
        to: Topic,
    },
    AlreadyRunning {
        topic: Topic,
        elapsed: SignedDuration,
    },
    /// The typed name `from` was merged away; its target `to` was started instead.
    Merged {
        from: String,
        to: Topic,
    },
}

impl Started {
    /// The topic running (or kept running) afterwards.
    #[must_use]
    pub fn topic(&self) -> &Topic {
        match self {
            Self::New(t) | Self::Resumed(t) => t,
            Self::Switched { to, .. } | Self::Merged { to, .. } => to,
            Self::AlreadyRunning { topic, .. } => topic,
        }
    }
}

pub enum Stopped {
    Stopped {
        topic: Topic,
        elapsed: SignedDuration,
    },
    NothingRunning,
}

pub enum Status {
    Running {
        topic: Topic,
        since: Instant,
        elapsed: SignedDuration,
    },
    OnBreak {
        since: Instant,
        paused: Option<Topic>,
    },
}

pub enum Breaked {
    Started {
        at: Instant,
        paused: Option<Topic>,
    },
    Ended {
        at: Instant,
        resumed: Option<Topic>,
        length: SignedDuration,
    },
    Recorded {
        start: Instant,
        end: Instant,
    },
}

/// All manual timer intervals up to `now`.
pub fn history(conn: &Connection, now: Instant) -> Result<Vec<TimerInterval>, Error> {
    Ok(logic::intervals(&store::events(conn)?, now))
}

fn running(conn: &Connection, now: Instant) -> Result<Option<TimerInterval>, Error> {
    Ok(history(conn, now)?
        .into_iter()
        .last()
        .filter(|i| i.end.is_none()))
}

fn load(conn: &Connection, id: TopicId) -> Result<Topic, Error> {
    // A topic id in events always exists; fall back to the id if a row was removed by hand.
    Ok(store::topic(conn, id)?.unwrap_or(Topic {
        id,
        name: format!("#{}", id.0),
    }))
}

/// Start or switch the timer. `None` (or blank) resumes the last topic.
pub fn start(ctx: &mut Ctx, typed: Option<&str>) -> Result<Started, Error> {
    let now = ctx.clock.now();
    let tx = ctx.db.conn_mut().transaction()?;
    let result = start_in(&tx, typed, now, None)?;
    tx.commit()?;
    Ok(result)
}

/// [`start`] inside the caller's transaction; the start event joins undo `batch`.
pub fn start_in(
    tx: &Connection,
    typed: Option<&str>,
    now: Instant,
    batch: Option<i64>,
) -> Result<Started, Error> {
    let events = store::events(tx)?;
    let current = logic::running_topic(&events, now);
    let on_break = open_break(&events, now).is_some();
    let typed = typed.map(str::trim).filter(|t| !t.is_empty());
    let (target, how) = match typed {
        None => (
            load(tx, logic::last_topic(&events).ok_or(Error::NoLastTopic)?)?,
            Named::Existing,
        ),
        Some(t) => typed_topic(tx, t, now.utc)?,
    };
    let result = match current {
        Some((t, since)) if t == target.id && !on_break => {
            return Ok(Started::AlreadyRunning {
                topic: target,
                elapsed: since.utc.duration_until(now.utc),
            });
        }
        Some((t, _)) if t == target.id => Started::Resumed(target.clone()),
        Some((t, _)) => Started::Switched {
            from: load(tx, t)?,
            to: target.clone(),
        },
        None if how == Named::New => Started::New(target.clone()),
        None => Started::Resumed(target.clone()),
    };
    // One notice instead of a prompt: the typed name was merged away (D21). It wins
    // over the switch message; the notice names the topic now running.
    let result = match how {
        Named::Merged(from) => Started::Merged {
            from,
            to: target.clone(),
        },
        _ => result,
    };
    store::insert_event(tx, now, TimerKind::Start(target.id), now.utc, batch)?;
    Ok(result)
}

/// The topic for typed text: exact or unique prefix of an active topic, else an
/// archived or merged-away name, else a new topic.
fn typed_topic(tx: &Connection, t: &str, now: jiff::Timestamp) -> Result<(Topic, Named), Error> {
    let topics = store::topics(tx)?;
    // An exact archived or merged-away name wins over a prefix of an active one.
    let archived = store::find_topic(tx, t)?.filter(|f| !topics.contains(f));
    Ok(match logic::resolve(t, &topics) {
        _ if archived.is_some() => named(tx, t, now)?,
        Resolve::Found(found) => (found.clone(), Named::Existing),
        Resolve::Ambiguous(hits) => {
            return Err(Error::Ambiguous {
                typed: t.to_owned(),
                names: hits.into_iter().map(|h| h.name.clone()).collect(),
            });
        }
        Resolve::New => named(tx, t, now)?,
    })
}

/// Set a context hint on `typed` at `now` inside `tx`, part of undo `batch`. A
/// non-blank `note` becomes a `notes` row the hint carries. Returns the topic.
pub fn hint_in(
    tx: &Connection,
    typed: &str,
    note: Option<&str>,
    now: Instant,
    batch: i64,
) -> Result<Topic, Error> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err(Error::NoHintTopic);
    }
    let (topic, _) = typed_topic(tx, typed, now.utc)?;
    let note_id = match note.map(str::trim).filter(|n| !n.is_empty()) {
        Some(text) => Some(store::insert_note(tx, now, text, now.utc)?),
        None => None,
    };
    let kind = TimerKind::Hint {
        topic: topic.id,
        note_id,
    };
    store::insert_event(tx, now, kind, now.utc, Some(batch))?;
    Ok(topic)
}

/// End the open hint at `now` inside `tx`, part of undo `batch`. Returns its topic.
pub fn end_hint_in(
    tx: &Connection,
    away: &[(Instant, Instant)],
    now: Instant,
    cutoff: Cutoff,
    batch: i64,
) -> Result<Topic, Error> {
    let Some(h) = open_hint(&store::events(tx)?, away, cutoff, now) else {
        return Err(Error::NoHint);
    };
    store::insert_event(tx, now, TimerKind::HintEnd, now.utc, Some(batch))?;
    load(tx, h.topic)
}

/// The hint still running at `now`, if any (`away`: see [`logic::hint_spans`]).
#[must_use]
pub fn open_hint(
    events: &[super::model::TimerEvent],
    away: &[(Instant, Instant)],
    cutoff: Cutoff,
    now: Instant,
) -> Option<HintSpan> {
    logic::hint_spans(events, away, cutoff, now)
        .into_iter()
        .last()
        .filter(|h| h.end.utc == now.utc)
}

/// Every hint span up to `now`, sorted by start.
pub fn hints(
    conn: &Connection,
    away: &[(Instant, Instant)],
    cutoff: Cutoff,
    now: Instant,
) -> crate::core::error::Result<Vec<HintSpan>> {
    Ok(logic::hint_spans(&store::events(conn)?, away, cutoff, now))
}

/// The active hint's topic, for the Today header and the `h` modal.
pub fn active_hint(
    conn: &Connection,
    away: &[(Instant, Instant)],
    cutoff: Cutoff,
    now: Instant,
) -> crate::core::error::Result<Option<Topic>> {
    match open_hint(&store::events(conn)?, away, cutoff, now) {
        Some(h) => Ok(Some(store::topic(conn, h.topic)?.unwrap_or(Topic {
            id: h.topic,
            name: format!("#{}", h.topic.0),
        }))),
        None => Ok(None),
    }
}

/// Stop the running timer, if any.
pub fn stop(ctx: &mut Ctx) -> Result<Stopped, Error> {
    let now = ctx.clock.now();
    let tx = ctx.db.conn_mut().transaction()?;
    let Some((id, since)) = logic::running_topic(&store::events(&tx)?, now) else {
        return Ok(Stopped::NothingRunning);
    };
    // Also ends an open break (see `logic::intervals`).
    store::insert_event(&tx, now, TimerKind::Stop, now.utc, None)?;
    let topic = load(&tx, id)?;
    tx.commit()?;
    Ok(Stopped::Stopped {
        topic,
        elapsed: since.utc.duration_until(now.utc),
    })
}

/// Store a `Stop` event at `now` inside `tx`, part of undo batch `batch`.
pub fn stop_in(tx: &Connection, now: Instant, batch: i64) -> Result<(), Error> {
    store::insert_event(tx, now, TimerKind::Stop, now.utc, Some(batch))?;
    Ok(())
}

/// End the running timer at `at` (a past moment), as a backdated `Stop` event.
pub fn stop_at(ctx: &mut Ctx, at: Instant) -> Result<Stopped, Error> {
    let now = ctx.clock.now();
    if at.utc > now.utc {
        return Err(Error::FutureEnd);
    }
    let tx = ctx.db.conn_mut().transaction()?;
    let Some((id, since)) = logic::running_topic(&store::events(&tx)?, now) else {
        return Err(Error::NotRunning);
    };
    if at.utc <= since.utc {
        return Err(Error::BeforeStart);
    }
    store::insert_event(&tx, at, TimerKind::Stop, now.utc, None)?;
    let topic = load(&tx, id)?;
    tx.commit()?;
    Ok(Stopped::Stopped {
        topic,
        elapsed: since.utc.duration_until(at.utc),
    })
}

/// Suggested end for a timer left running: the last manual event or note after its start.
pub fn overnight_hint(ctx: &Ctx) -> Result<Option<Instant>, Error> {
    let now = ctx.clock.now();
    let conn = ctx.db.conn();
    let events = store::events(conn)?;
    let Some((_, since)) = logic::running_topic(&events, now) else {
        return Ok(None);
    };
    Ok(logic::last_activity(&events, &store::notes(conn)?, since))
}

/// The running timer or open break, if any. Overnight timers stay running.
pub fn status(ctx: &Ctx) -> Result<Option<Status>, Error> {
    let now = ctx.clock.now();
    let conn = ctx.db.conn();
    let events = store::events(conn)?;
    if let Some(since) = open_break(&events, now) {
        return Ok(Some(Status::OnBreak {
            since,
            paused: paused_topic(conn, &events, now)?,
        }));
    }
    let Some(cur) = running(conn, now)? else {
        return Ok(None);
    };
    let Slot::Topic(id) = cur.what else {
        return Ok(None);
    };
    Ok(Some(Status::Running {
        topic: load(conn, id)?,
        since: cur.start,
        elapsed: cur.start.utc.duration_until(now.utc),
    }))
}

/// Start of the open break at `now`, if any.
fn open_break(events: &[super::model::TimerEvent], now: Instant) -> Option<Instant> {
    logic::intervals(events, now)
        .into_iter()
        .rfind(|i| i.what == Slot::Break && i.end.is_none())
        .map(|i| i.start)
}

fn paused_topic(
    conn: &Connection,
    events: &[super::model::TimerEvent],
    now: Instant,
) -> Result<Option<Topic>, Error> {
    logic::running_topic(events, now)
        .map(|(id, _)| load(conn, id))
        .transpose()
}

fn shift(i: Instant, d: SignedDuration) -> Result<Instant, Error> {
    Ok(Instant {
        utc: i.utc.checked_add(d)?,
        offset: i.offset,
    })
}

/// `lazytrack break`: toggle at `at` (default now), or record a closed span of `length`
/// (`[now - length, now]`, or `[at, at + length]` with `at`).
pub fn take_break(
    ctx: &mut Ctx,
    at: Option<Instant>,
    length: Option<SignedDuration>,
) -> Result<Breaked, Error> {
    let now = ctx.clock.now();
    let tx = ctx.db.conn_mut().transaction()?;
    let events = store::events(&tx)?;
    let open = open_break(&events, now);
    let result = if let Some(len) = length {
        if open.is_some() {
            return Err(Error::AlreadyOnBreak);
        }
        let (start, end) = match at {
            Some(a) => (a, shift(a, len)?),
            None => (shift(now, -len)?, now),
        };
        if end.utc > now.utc {
            return Err(Error::Future);
        }
        store::insert_event(&tx, start, TimerKind::Break { end }, now.utc, None)?;
        Breaked::Recorded { start, end }
    } else if let Some(since) = open {
        let at = at.unwrap_or(now);
        if at.utc < since.utc {
            return Err(Error::BeforeBreakStart);
        }
        store::insert_event(&tx, at, TimerKind::BreakEnd, now.utc, None)?;
        Breaked::Ended {
            at,
            resumed: paused_topic(&tx, &events, now)?,
            length: since.utc.duration_until(at.utc),
        }
    } else {
        let at = at.unwrap_or(now);
        store::insert_event(&tx, at, TimerKind::BreakStart, now.utc, None)?;
        Breaked::Started {
            at,
            paused: paused_topic(&tx, &events, now)?,
        }
    };
    tx.commit()?;
    Ok(result)
}

/// Store a note at `at` (default now). Returns the moment stored.
pub fn note(ctx: &mut Ctx, at: Option<Instant>, text: &str) -> Result<Instant, Error> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::EmptyNote);
    }
    let now = ctx.clock.now();
    let at = at.unwrap_or(now);
    store::insert_note(ctx.db.conn(), at, text, now.utc)?;
    Ok(at)
}

/// Every topic (including inactive and tracker ones), oldest first, for name lookup.
pub fn topics(conn: &Connection) -> Result<Vec<Topic>, Error> {
    Ok(store::all_topics(conn)?)
}

/// `(id, name, active)` of every topic, for rule matching and the rules file.
pub fn topic_index(conn: &Connection) -> crate::core::error::Result<Vec<(TopicId, String, bool)>> {
    store::topic_index(conn)
}

/// The topic named exactly `name` (any case), created when missing.
pub fn ensure_topic(ctx: &mut Ctx, name: &str) -> Result<Topic, Error> {
    let now = ctx.clock.now().utc;
    ensure_topic_in(ctx.db.conn(), name, now)
}

/// [`ensure_topic`] inside the caller's transaction.
pub fn ensure_topic_in(
    conn: &Connection,
    name: &str,
    now: jiff::Timestamp,
) -> Result<Topic, Error> {
    let name = name.trim();
    let topics = store::topics(conn)?;
    if let Some(t) = topics.iter().find(|t| t.name.eq_ignore_ascii_case(name)) {
        return Ok(t.clone());
    }
    Ok(named(conn, name, now)?.0)
}

/// How a typed name became a topic.
#[derive(Debug, PartialEq, Eq)]
pub enum Named {
    /// An active topic matched.
    Existing,
    New,
    /// An archived topic of that name, made active again.
    Reactivated,
    /// The name (as stored) was merged away; the topic is its merge target.
    Merged(String),
}

/// The one place a typed name that no active topic has becomes a topic: the target of
/// a merged-away topic of that name (D21), an archived topic made active again, or a
/// new one. Inserting blindly would collide with the archived name in the unique index.
pub fn named(
    conn: &Connection,
    name: &str,
    now: jiff::Timestamp,
) -> crate::core::error::Result<(Topic, Named)> {
    let Some(old) = store::find_topic(conn, name)? else {
        return Ok((store::insert_topic(conn, name, now)?, Named::New));
    };
    if let Some(into) = store::merged_into(conn, old.id)? {
        store::set_active(conn, into, true)?;
        // Same fallback as `load`; the FK keeps the row in practice.
        let target = store::topic(conn, into)?.unwrap_or(Topic {
            id: into,
            name: format!("#{}", into.0),
        });
        return Ok((target, Named::Merged(old.name)));
    }
    store::set_active(conn, old.id, true)?;
    Ok((old, Named::Reactivated))
}

/// Outcome of a topic rename.
pub enum Renamed {
    Renamed {
        from: String,
        to: Topic,
    },
    /// `from` was archived and its history now belongs to `into`.
    Merged {
        from: String,
        into: Topic,
    },
    /// Another topic already has the name; nothing changed. Ask, then call again
    /// with a merge.
    Conflict {
        into: Topic,
    },
}

/// Moves every reference of one topic to another inside the caller's transaction.
/// Supplied by `compose`, since the references live in other features' tables.
pub type MergeFn<'a> = dyn Fn(&Connection, TopicId, TopicId) -> crate::core::error::Result<()> + 'a;

/// The topic named exactly `name` (any case), archived ones included.
pub fn find_topic(conn: &Connection, name: &str) -> Result<Topic, Error> {
    let name = name.trim();
    store::find_topic(conn, name)?.ok_or_else(|| Error::NoSuchTopic(name.to_owned()))
}

/// Rename topic `id` to `new`. History follows the id. When another topic (active or
/// archived) has that name, `merge: None` reports the conflict; with a merge every
/// reference moves to it, it takes `new` as typed and is active, and `id` is archived.
pub fn rename(
    ctx: &mut Ctx,
    id: TopicId,
    new: &str,
    merge: Option<&MergeFn<'_>>,
) -> Result<Renamed, Error> {
    let new = new.trim();
    if new.is_empty() {
        return Err(Error::EmptyName);
    }
    let tx = ctx.db.conn_mut().transaction()?;
    let from = load(&tx, id)?.name;
    // A merged-away topic is only a name for its target now (D21).
    if let Some(root) = store::merged_into(&tx, id)? {
        return Err(Error::MergedInto {
            name: from,
            into: load(&tx, root)?.name,
        });
    }
    // The merge target, and whether it takes `new`: a merged-away name belongs to its
    // target, which keeps its own name (the merged row still holds `new` in the index).
    let target = match store::name_taken(&tx, new, id)? {
        None => None,
        Some(taken) => match store::merged_into(&tx, taken.id)? {
            Some(root) if root == id => {
                return Err(Error::MergedInto {
                    name: taken.name,
                    into: from,
                });
            }
            Some(root) => Some((load(&tx, root)?, false)),
            None => Some((taken, true)),
        },
    };
    let out = match (target, merge) {
        (None, _) => {
            store::rename_topic(&tx, id, new)?;
            Renamed::Renamed {
                from,
                to: Topic {
                    id,
                    name: new.to_owned(),
                },
            }
        }
        (Some((into, _)), None) => return Ok(Renamed::Conflict { into }),
        (Some((mut into, takes_name)), Some(merge)) => {
            if takes_name {
                store::rename_topic(&tx, into.id, new)?;
                new.clone_into(&mut into.name);
            }
            store::move_events(&tx, id, into.id)?;
            merge(&tx, id, into.id)?;
            store::set_active(&tx, id, false)?;
            store::set_merged(&tx, id, into.id)?;
            store::set_active(&tx, into.id, true)?;
            Renamed::Merged { from, into }
        }
    };
    tx.commit()?;
    Ok(out)
}

/// All notes, oldest first.
pub fn notes(conn: &Connection) -> Result<Vec<Note>, Error> {
    Ok(store::notes(conn)?)
}

/// One line of the Today timeline. `what == None` is a break, or unsorted when `agent`.
pub struct TodayRow {
    pub what: Option<Topic>,
    /// Agent-only time (no timer ran); `d` drops it.
    pub agent: bool,
    pub start: Instant,
    pub end: Option<Instant>,
    /// Texts of the notes this row owns, oldest first (see `compose::attach_notes`).
    pub notes: Vec<String>,
    /// Displayed duration when it is not `end - start`: a session row shows the summed
    /// share of its parts, so the rows still add up to the day total. `None` otherwise.
    pub seconds: Option<i64>,
    /// Turn time of a session row, shown as detail. `None` for timer and break rows.
    pub active_seconds: Option<i64>,
    /// Agent-only blocks a session row covers; `d` drops these. Empty otherwise.
    pub parts: Vec<(Instant, Instant)>,
    /// Foreground time attributed from window rules or a hint, outside every timer span
    /// (spec S4 display rows, not editable spans). `Some(n)`: `n` folded "+N short"
    /// blocks when this is a remainder row, else `Some(0)`. `None` for span and agent rows.
    pub auto: Option<u32>,
}

/// Everything the Today view shows, read in one go.
pub struct Today {
    /// Intervals whose (effective) end falls on today's tracking day, oldest first.
    /// Not clipped: a timer running since yesterday shows its real start.
    pub rows: Vec<TodayRow>,
    pub status: Option<Status>,
    pub topics: Vec<Topic>,
    /// Distinct topics from history, most recent first.
    pub recent: Vec<TopicId>,
    pub now: Instant,
    /// Suggested end for a running timer (see [`overnight_hint`]).
    pub end_hint: Option<Instant>,
    /// Topic of the active context hint (spec S5); filled by the TUI loader, which
    /// knows the away spans.
    pub context_hint: Option<Topic>,
    /// Today is locked: attribution stops until it is unlocked. Filled by the TUI
    /// loader, which knows the lock.
    pub locked: bool,
}

/// Read model for the TUI Today view.
pub fn today(ctx: &Ctx) -> Result<Today, Error> {
    let now = ctx.clock.now();
    let conn = ctx.db.conn();
    let topics = store::topics(conn)?;
    let all = history(conn, now)?;
    let cutoff = ctx.config.day_cutoff;
    let day = day_of(now, cutoff);
    let name = |id: TopicId| {
        topics
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .unwrap_or(Topic {
                id,
                name: format!("#{}", id.0),
            })
    };
    let mut recent: Vec<TopicId> = Vec::new();
    for i in all.iter().rev() {
        if let Slot::Topic(id) = i.what
            && !recent.contains(&id)
        {
            recent.push(id);
        }
    }
    let rows = all
        .iter()
        .filter(|i| day_of(i.effective_end(now), cutoff) == day)
        .map(|i| TodayRow {
            what: match i.what {
                Slot::Topic(id) => Some(name(id)),
                Slot::Break => None,
            },
            agent: false,
            start: i.start,
            end: i.end,
            notes: Vec::new(),
            seconds: None,
            active_seconds: None,
            parts: Vec::new(),
            auto: None,
        })
        .collect();
    Ok(Today {
        rows,
        status: status(ctx)?,
        topics,
        recent,
        now,
        end_hint: overnight_hint(ctx)?,
        context_hint: None,
        locked: false,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::config::Config;
    use crate::core::db::open_in_memory;
    use crate::core::time::FixedClock;

    fn ctx_at(ms: i64) -> Ctx {
        Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(FixedClock(at(ms))),
            config: Config::default(),
        }
    }

    fn at(ms: i64) -> Instant {
        Instant {
            utc: jiff::Timestamp::from_millisecond(ms).unwrap(),
            offset: jiff::tz::Offset::UTC,
        }
    }

    /// `manual_events` has no dedup index: a same-ms double start must still fold to one.
    #[test]
    fn same_ms_duplicate_start_folds_to_one_interval() {
        let ctx = ctx_at(0);
        let c = ctx.db.conn();
        let t = store::insert_topic(c, "acme", at(0).utc).unwrap().id;
        for _ in 0..2 {
            store::insert_event(c, at(1000), TimerKind::Start(t), at(1000).utc, None).unwrap();
        }
        store::insert_event(c, at(5000), TimerKind::Stop, at(5000).utc, None).unwrap();
        let got = history(c, at(9000)).unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
    }

    #[test]
    fn resume_last_and_prefix() {
        let mut ctx = ctx_at(0);
        assert!(matches!(start(&mut ctx, None), Err(Error::NoLastTopic)));
        assert!(matches!(start(&mut ctx, Some("Acme")), Ok(Started::New(_))));
        ctx.clock = Box::new(FixedClock(at(1000)));
        assert!(matches!(stop(&mut ctx), Ok(Stopped::Stopped { .. })));
        ctx.clock = Box::new(FixedClock(at(2000)));
        assert!(matches!(start(&mut ctx, None), Ok(Started::Resumed(t)) if t.name == "Acme"));
        assert!(matches!(
            start(&mut ctx, Some("ac")),
            Ok(Started::AlreadyRunning { .. })
        ));
        assert_eq!(history(ctx.db.conn(), at(3000)).unwrap().len(), 2);
    }

    fn set_now(ctx: &mut Ctx, ms: i64) {
        ctx.clock = Box::new(FixedClock(at(ms)));
    }

    fn slots(ctx: &Ctx, now: i64) -> Vec<(Slot, i64, Option<i64>)> {
        history(ctx.db.conn(), at(now))
            .unwrap()
            .into_iter()
            .map(|i| {
                (
                    i.what,
                    i.start.utc.as_millisecond(),
                    i.end.map(|e| e.utc.as_millisecond()),
                )
            })
            .collect()
    }

    #[test]
    fn stop_at_backdates() {
        let h = 3_600_000;
        let mut ctx = ctx_at(17 * h);
        start(&mut ctx, Some("a")).unwrap();
        set_now(&mut ctx, 33 * h);
        stop_at(&mut ctx, at(18 * h + h / 2)).unwrap();
        assert_eq!(slots(&ctx, 33 * h)[0].2, Some(18 * h + h / 2));
        assert!(status(&ctx).unwrap().is_none());
    }

    #[test]
    fn break_toggle_resumes() {
        let mut ctx = ctx_at(0);
        start(&mut ctx, Some("acme")).unwrap();
        set_now(&mut ctx, 1000);
        assert!(matches!(
            take_break(&mut ctx, None, None),
            Ok(Breaked::Started {
                paused: Some(_),
                ..
            })
        ));
        assert!(matches!(
            status(&ctx),
            Ok(Some(Status::OnBreak { paused: Some(t), .. })) if t.name == "acme"
        ));
        set_now(&mut ctx, 2000);
        assert!(matches!(
            take_break(&mut ctx, None, None),
            Ok(Breaked::Ended { resumed: Some(t), .. }) if t.name == "acme"
        ));
        let s = slots(&ctx, 3000);
        assert_eq!(s.len(), 3);
        assert_eq!(s[1], (Slot::Break, 1000, Some(2000)));
        assert_eq!(s[2].2, None);
    }

    #[test]
    fn break_for_records_span() {
        let min = 60_000;
        let mut ctx = ctx_at(0);
        start(&mut ctx, Some("acme")).unwrap();
        set_now(&mut ctx, 60 * min);
        let len = SignedDuration::from_mins(30);
        assert!(matches!(
            take_break(&mut ctx, None, Some(len)),
            Ok(Breaked::Recorded { .. })
        ));
        let s = slots(&ctx, 60 * min);
        assert_eq!(s[0].1..s[0].2.unwrap(), 0..30 * min);
        assert_eq!(s[1], (Slot::Break, 30 * min, Some(60 * min)));
        assert!(matches!(
            take_break(&mut ctx, Some(at(50 * min)), Some(len)),
            Err(Error::Future)
        ));
    }

    #[test]
    fn retro_break_covers_earlier_break() {
        let min = 60_000;
        let mut ctx = ctx_at(0);
        start(&mut ctx, Some("acme")).unwrap();
        set_now(&mut ctx, 60 * min);
        take_break(
            &mut ctx,
            Some(at(40 * min)),
            Some(SignedDuration::from_mins(5)),
        )
        .unwrap();
        take_break(&mut ctx, None, Some(SignedDuration::from_mins(30))).unwrap();
        let s = slots(&ctx, 60 * min);
        assert_eq!(s.len(), 3);
        assert_eq!(s[1], (Slot::Break, 30 * min, Some(60 * min)));
    }

    #[test]
    fn retro_break_at_same_start() {
        let min = 60_000;
        let mut ctx = ctx_at(0);
        start(&mut ctx, Some("acme")).unwrap();
        set_now(&mut ctx, 60 * min);
        take_break(
            &mut ctx,
            Some(at(10 * min)),
            Some(SignedDuration::from_mins(5)),
        )
        .unwrap();
        take_break(
            &mut ctx,
            Some(at(10 * min)),
            Some(SignedDuration::from_mins(30)),
        )
        .unwrap();
        let s = slots(&ctx, 60 * min);
        assert_eq!(s[1], (Slot::Break, 10 * min, Some(40 * min)));
        assert_eq!(s[2].1, 40 * min);
    }

    fn event_count(ctx: &Ctx) -> i64 {
        ctx.db
            .conn()
            .query_row("SELECT count(*) FROM events", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn break_end_before_start_errors() {
        let min = 60_000;
        let mut ctx = ctx_at(10 * min);
        take_break(&mut ctx, None, None).unwrap();
        set_now(&mut ctx, 20 * min);
        let n = event_count(&ctx);
        assert!(matches!(
            take_break(&mut ctx, Some(at(5 * min)), None),
            Err(Error::BeforeBreakStart)
        ));
        assert!(matches!(
            take_break(&mut ctx, None, Some(SignedDuration::from_mins(5))),
            Err(Error::AlreadyOnBreak)
        ));
        assert_eq!(event_count(&ctx), n);
    }

    #[test]
    fn note_at_past_time() {
        let mut ctx = ctx_at(10_000);
        assert!(matches!(note(&mut ctx, None, "  "), Err(Error::EmptyNote)));
        let text = "fixed \"login\" bug — ü";
        assert_eq!(note(&mut ctx, Some(at(5000)), text).unwrap(), at(5000));
        let ns = notes(ctx.db.conn()).unwrap();
        assert_eq!(ns.len(), 1);
        assert_eq!((ns[0].at, ns[0].text.as_str()), (at(5000), text));
        assert_eq!(history(ctx.db.conn(), at(20_000)).unwrap(), vec![]);
    }

    #[test]
    fn today_excludes_yesterday_keeps_running() {
        let h = 3_600_000;
        // Default cutoff 04:00 UTC; "today" = day of 34h (10:00 on day 2).
        let mut ctx = ctx_at(10 * h);
        start(&mut ctx, Some("a")).unwrap();
        set_now(&mut ctx, 11 * h);
        stop(&mut ctx).unwrap();
        set_now(&mut ctx, 23 * h);
        start(&mut ctx, Some("b")).unwrap();
        set_now(&mut ctx, 34 * h);
        let t = today(&ctx).unwrap();
        assert_eq!(t.rows.len(), 1);
        assert_eq!(t.rows[0].what.as_ref().map(|t| t.name.as_str()), Some("b"));
        assert_eq!(t.rows[0].end, None);
    }

    #[test]
    fn today_recent_is_most_recent_first() {
        let mut ctx = ctx_at(0);
        start(&mut ctx, Some("a")).unwrap();
        set_now(&mut ctx, 1000);
        start(&mut ctx, Some("b")).unwrap();
        set_now(&mut ctx, 2000);
        start(&mut ctx, Some("a")).unwrap();
        let t = today(&ctx).unwrap();
        let a = t.topics.iter().find(|t| t.name == "a").unwrap().id;
        let b = t.topics.iter().find(|t| t.name == "b").unwrap().id;
        assert_eq!(t.recent, vec![a, b]);
    }

    fn names(ctx: &Ctx) -> Vec<(String, bool)> {
        let c = ctx.db.conn();
        let mut st = c
            .prepare("SELECT name, active FROM topics ORDER BY id")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn rename_and_case_only_rename_keep_the_id() {
        let mut ctx = ctx_at(0);
        let Started::New(t) = start(&mut ctx, Some("acme")).unwrap() else {
            panic!()
        };
        assert!(matches!(
            rename(&mut ctx, t.id, "Acme", None).unwrap(),
            Renamed::Renamed { .. }
        ));
        assert!(matches!(
            rename(&mut ctx, t.id, " Acme Corp ", None).unwrap(),
            Renamed::Renamed { .. }
        ));
        assert_eq!(names(&ctx), [("Acme Corp".to_owned(), true)]);
        let Some(Status::Running { topic, .. }) = status(&ctx).unwrap() else {
            panic!()
        };
        assert_eq!(topic.name, "Acme Corp");
        assert!(matches!(
            rename(&mut ctx, t.id, "  ", None),
            Err(Error::EmptyName)
        ));
    }

    /// The merged-away name stays in the unique index: typing it again reactivates
    /// the archived topic instead of failing (D21).
    #[test]
    fn merge_into_archived_reactivates_and_old_name_is_reusable() {
        let mut ctx = ctx_at(0);
        let a = ensure_topic(&mut ctx, "a").unwrap();
        let b = ensure_topic(&mut ctx, "b").unwrap();
        store::set_active(ctx.db.conn(), b.id, false).unwrap();
        assert!(matches!(
            rename(&mut ctx, a.id, "B", None).unwrap(),
            Renamed::Conflict { .. }
        ));
        assert_eq!(
            names(&ctx),
            [("a".to_owned(), true), ("b".to_owned(), false)]
        );
        let no_refs = |_: &Connection, _: TopicId, _: TopicId| Ok(());
        rename(&mut ctx, a.id, "B", Some(&no_refs)).unwrap();
        assert_eq!(
            names(&ctx),
            [("a".to_owned(), false), ("B".to_owned(), true)]
        );
        assert_eq!(
            ensure_topic(&mut ctx, "A").unwrap().id,
            b.id,
            "D21: merged name"
        );
        assert_eq!(names(&ctx)[0], ("a".to_owned(), false));
    }

    /// D30: names fold ASCII-only like SQLite `lower()`, so `Übung` and `übung`
    /// are two topics while `Acme` and `acme` stay one.
    #[test]
    fn topic_names_fold_ascii_only_like_sqlite() {
        let mut ctx = ctx_at(0);
        let upper = ensure_topic(&mut ctx, "Übung").unwrap();
        let lower = ensure_topic(&mut ctx, "übung").unwrap();
        assert_ne!(upper.id, lower.id);
        assert_eq!(lower.name, "übung");
        let acme = ensure_topic(&mut ctx, "Acme").unwrap();
        assert_eq!(ensure_topic(&mut ctx, "acme").unwrap().id, acme.id);
        start(&mut ctx, Some("übung")).unwrap();
        let topics = store::topics(ctx.db.conn()).unwrap();
        assert!(
            matches!(logic::resolve("übung", &topics), logic::Resolve::Found(t) if t.id == lower.id)
        );
    }

    /// D21: a merged-away name starts its merge target, also through a chain
    /// (x into a, then a into b).
    #[test]
    fn start_merged_name_starts_target_through_chain() {
        let mut ctx = ctx_at(0);
        let x = ensure_topic(&mut ctx, "x").unwrap();
        let a = ensure_topic(&mut ctx, "a").unwrap();
        let b = ensure_topic(&mut ctx, "b").unwrap();
        let no_refs = |_: &Connection, _: TopicId, _: TopicId| Ok(());
        rename(&mut ctx, x.id, "a", Some(&no_refs)).unwrap();
        rename(&mut ctx, a.id, "B", Some(&no_refs)).unwrap();
        for typed in ["X", "a"] {
            let Started::Merged { from, to } = start(&mut ctx, Some(typed)).unwrap() else {
                panic!("{typed}: no merge notice")
            };
            assert_eq!(
                (from.as_str(), to.id),
                (typed.to_ascii_lowercase().as_str(), b.id)
            );
            stop(&mut ctx).unwrap();
        }
        assert_eq!(
            names(&ctx),
            [
                ("x".to_owned(), false),
                ("a".to_owned(), false),
                ("B".to_owned(), true)
            ]
        );
        // An exact merged name beats a prefix of an active topic.
        ensure_topic(&mut ctx, "xyz").unwrap();
        assert!(matches!(
            start(&mut ctx, Some("x")).unwrap(),
            Started::Merged { .. }
        ));
        // A merged-away topic cannot be renamed, nor can b take a name merged into it.
        assert!(matches!(
            rename(&mut ctx, x.id, "fresh", None),
            Err(Error::MergedInto { .. })
        ));
        assert!(matches!(
            rename(&mut ctx, b.id, "a", None),
            Err(Error::MergedInto { .. })
        ));
        // Merging into a merged-away name asks about, and lands on, its target.
        let c = ensure_topic(&mut ctx, "c").unwrap();
        let Renamed::Conflict { into } = rename(&mut ctx, c.id, "x", None).unwrap() else {
            panic!()
        };
        assert_eq!(into.id, b.id);
        rename(&mut ctx, c.id, "x", Some(&no_refs)).unwrap();
        // Rules files resolve merged names to the target.
        let idx = topic_index(ctx.db.conn()).unwrap();
        assert!(idx.contains(&(b.id, "a".to_owned(), true)));
        assert_eq!(idx.iter().find(|t| t.0 == b.id).unwrap().1, "B");
    }
}
