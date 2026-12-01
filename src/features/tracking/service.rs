//! Timer use cases. Glue between store and logic.

use jiff::SignedDuration;
use rusqlite::Connection;

use super::logic::{self, Resolve};
use super::model::{Error, TimerInterval, TimerKind, Topic, TopicId};
use super::store;
use crate::core::ctx::Ctx;
use crate::core::time::Instant;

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
}

pub enum Stopped {
    Stopped {
        topic: Topic,
        elapsed: SignedDuration,
    },
    NothingRunning,
}

pub struct Status {
    pub topic: Topic,
    pub since: Instant,
    pub elapsed: SignedDuration,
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
    let events = store::events(&tx)?;
    let current = logic::intervals(&events, now)
        .into_iter()
        .last()
        .filter(|i| i.end.is_none());
    let typed = typed.map(str::trim).filter(|t| !t.is_empty());
    let (target, is_new) = match typed {
        None => (
            load(&tx, logic::last_topic(&events).ok_or(Error::NoLastTopic)?)?,
            false,
        ),
        Some(t) => {
            let topics = store::topics(&tx)?;
            match logic::resolve(t, &topics) {
                Resolve::Found(found) => (found.clone(), false),
                Resolve::Ambiguous(hits) => {
                    return Err(Error::Ambiguous {
                        typed: t.to_owned(),
                        names: hits.into_iter().map(|h| h.name.clone()).collect(),
                    });
                }
                Resolve::New => (
                    Topic {
                        id: store::insert_topic(&tx, t)?,
                        name: t.to_owned(),
                    },
                    true,
                ),
            }
        }
    };
    let result = match current {
        Some(c) if c.topic == target.id => {
            return Ok(Started::AlreadyRunning {
                topic: target,
                elapsed: c.start.utc.duration_until(now.utc),
            });
        }
        Some(c) => Started::Switched {
            from: load(&tx, c.topic)?,
            to: target.clone(),
        },
        None if is_new => Started::New(target.clone()),
        None => Started::Resumed(target.clone()),
    };
    store::insert_event(&tx, now, TimerKind::Start(target.id))?;
    tx.commit()?;
    Ok(result)
}

/// Stop the running timer, if any.
pub fn stop(ctx: &mut Ctx) -> Result<Stopped, Error> {
    let now = ctx.clock.now();
    let tx = ctx.db.conn_mut().transaction()?;
    let Some(cur) = running(&tx, now)? else {
        return Ok(Stopped::NothingRunning);
    };
    store::insert_event(&tx, now, TimerKind::Stop)?;
    let topic = load(&tx, cur.topic)?;
    tx.commit()?;
    Ok(Stopped::Stopped {
        topic,
        elapsed: cur.start.utc.duration_until(now.utc),
    })
}

/// The running timer, if any. Overnight timers stay running.
pub fn status(ctx: &Ctx) -> Result<Option<Status>, Error> {
    let now = ctx.clock.now();
    let conn = ctx.db.conn();
    let Some(cur) = running(conn, now)? else {
        return Ok(None);
    };
    Ok(Some(Status {
        topic: load(conn, cur.topic)?,
        since: cur.start,
        elapsed: cur.start.utc.duration_until(now.utc),
    }))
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
}
