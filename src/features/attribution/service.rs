//! Rebuild and read use cases.

use rusqlite::Connection;

use super::logic;
use super::model::{Block, Inputs, Weights};
use super::store;
use crate::core::error::Result;
use crate::core::time::{Cutoff, Day, Instant};

/// Days that have allocations (tracked time), oldest first.
pub fn allocation_days(conn: &Connection) -> Result<Vec<Day>> {
    store::allocation_days(conn)
}

/// Recompute `days` from `input` and replace their rows in one transaction.
/// Days for which `is_approved` is true are left untouched.
pub fn rebuild(
    conn: &mut Connection,
    days: &[Day],
    input: &Inputs,
    w: Weights,
    cutoff: Cutoff,
    is_approved: &dyn Fn(Day) -> bool,
) -> Result<()> {
    let allocs = logic::allocate(
        &input.foreground,
        &input.breaks,
        &input.turns,
        &input.overrides,
        w,
        cutoff,
    );
    let blocks = logic::blocks(&allocs);
    let tx = conn.transaction()?;
    for d in days.iter().filter(|d| !is_approved(**d)) {
        store::replace_day(&tx, *d, &allocs, &blocks)?;
    }
    tx.commit()?;
    Ok(())
}

/// Topic merge: rewrite the topic of cached rows instead of dropping them, so frozen
/// (locked) days, which are never rebuilt, keep their time on the surviving topic.
pub fn move_topic(conn: &Connection, from: i64, to: i64) -> Result<()> {
    store::move_topic(conn, from, to)
}

/// Stored blocks of days `from..=to`, ordered by start.
pub fn blocks(conn: &Connection, from: Day, to: Day) -> Result<Vec<Block>> {
    store::blocks(conn, from, to)
}

/// `(hint id, start, end)` of day `day`'s allocations a hint claimed (evidence
/// token `hint:<id>`), ordered by start.
pub fn hinted(conn: &Connection, day: Day) -> Result<Vec<(i64, Instant, Instant)>> {
    Ok(store::allocations_with(conn, day, "hint:")?
        .into_iter()
        .flat_map(|(s, e, ev)| {
            ev.split(',')
                .filter_map(|t| t.strip_prefix("hint:")?.parse().ok())
                .map(|id| (id, s, e))
                .collect::<Vec<_>>()
        })
        .collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::db::open_in_memory;
    use crate::core::time::{DEFAULT_DAY_CUTOFF, Instant};
    use crate::features::attribution::model::AgentTurn;
    use jiff::civil::date;

    fn i(s: i64) -> Instant {
        Instant {
            utc: jiff::Timestamp::from_second(s).unwrap(),
            offset: jiff::tz::Offset::UTC,
        }
    }

    #[test]
    fn rebuild_idempotent_and_skips_approved() {
        let mut db = open_in_memory().unwrap();
        let day = Day(date(2026, 3, 10));
        let t = 1_773_136_800;
        let input = Inputs {
            turns: vec![AgentTurn {
                start: i(t),
                end: i(t + 600),
                topic: None,
                agent: "claude".to_owned(),
                session_id: "s".to_owned(),
            }],
            ..Inputs::default()
        };
        let w = Weights {
            foreground: 2,
            background: 1,
        };
        let c = db.conn_mut();
        rebuild(c, &[day], &input, w, DEFAULT_DAY_CUTOFF, &|_| false).unwrap();
        let first = blocks(c, day, day).unwrap();
        rebuild(c, &[day], &input, w, DEFAULT_DAY_CUTOFF, &|_| false).unwrap();
        assert_eq!(blocks(c, day, day).unwrap(), first);
        assert_eq!(first.len(), 1);
        rebuild(
            c,
            &[day],
            &Inputs::default(),
            w,
            DEFAULT_DAY_CUTOFF,
            &|_| true,
        )
        .unwrap();
        assert_eq!(blocks(c, day, day).unwrap(), first);
    }
}
