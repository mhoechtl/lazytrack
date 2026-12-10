//! The only code touching `allocations` and `blocks`.

use rusqlite::{Connection, params};

use super::model::{Allocation, Block};
use crate::core::error::Result;
use crate::core::time::{Day, Instant};

fn day_text(d: Day) -> String {
    d.0.to_string()
}

/// Replace one day's rows.
pub fn replace_day(
    conn: &Connection,
    day: Day,
    allocs: &[Allocation],
    blocks: &[Block],
) -> Result<()> {
    let d = day_text(day);
    conn.execute("DELETE FROM allocations WHERE day = ?1", [&d])?;
    conn.execute("DELETE FROM blocks WHERE day = ?1", [&d])?;
    let mut a = conn.prepare(
        "INSERT INTO allocations(day, slice_start_ts, slice_end_ts, utc_offset, topic_id, share_s, agent_only, evidence) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for x in allocs.iter().filter(|x| x.day == day) {
        a.execute(params![
            d,
            x.slice_start.utc.as_millisecond(),
            x.slice_end.utc.as_millisecond(),
            x.slice_start.offset.seconds(),
            x.topic,
            x.share_seconds,
            x.agent_only,
            x.evidence,
        ])?;
    }
    let mut b = conn.prepare(
        "INSERT INTO blocks(day, start_ts, end_ts, utc_offset, topic_id, share_s, agent_only) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for x in blocks.iter().filter(|x| x.day == day) {
        b.execute(params![
            d,
            x.start.utc.as_millisecond(),
            x.end.utc.as_millisecond(),
            x.start.offset.seconds(),
            x.topic,
            x.share_seconds,
            x.agent_only,
        ])?;
    }
    Ok(())
}

/// Every day that has cached allocations, oldest first. Unparsable text is skipped.
pub fn allocation_days(conn: &Connection) -> Result<Vec<Day>> {
    let mut st = conn.prepare("SELECT DISTINCT day FROM allocations ORDER BY day")?;
    let texts = st
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(texts
        .iter()
        .filter_map(|t| t.parse().ok().map(Day))
        .collect())
}

/// Point every cached allocation and block of topic `from` at `to`, keeping the rows.
pub fn move_topic(conn: &Connection, from: i64, to: i64) -> Result<()> {
    conn.execute(
        "UPDATE allocations SET topic_id = ?2 WHERE topic_id = ?1",
        (from, to),
    )?;
    conn.execute(
        "UPDATE blocks SET topic_id = ?2 WHERE topic_id = ?1",
        (from, to),
    )?;
    Ok(())
}

fn instant(ms: i64, off: i32) -> Result<Instant> {
    Ok(Instant {
        utc: jiff::Timestamp::from_millisecond(ms)?,
        offset: jiff::tz::Offset::from_seconds(off)?,
    })
}

/// Blocks of days `from..=to`, ordered by start.
pub fn blocks(conn: &Connection, from: Day, to: Day) -> Result<Vec<Block>> {
    let mut st = conn.prepare(
        "SELECT day, start_ts, end_ts, utc_offset, topic_id, share_s, agent_only \
         FROM blocks WHERE day >= ?1 AND day <= ?2 ORDER BY start_ts, topic_id IS NULL, topic_id",
    )?;
    let rows = st
        .query_map([day_text(from), day_text(to)], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i32>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, bool>(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for (day, s, e, off, topic, share, agent_only) in rows {
        out.push(Block {
            day: Day(day.parse()?),
            start: instant(s, off)?,
            end: instant(e, off)?,
            topic,
            share_seconds: share,
            agent_only,
        });
    }
    Ok(out)
}

/// `(start, end, evidence)` of day `day`'s allocations whose evidence contains `needle`.
pub fn allocations_with(
    conn: &Connection,
    day: Day,
    needle: &str,
) -> Result<Vec<(Instant, Instant, String)>> {
    let mut st = conn.prepare(
        "SELECT slice_start_ts, slice_end_ts, utc_offset, evidence FROM allocations \
         WHERE day = ?1 AND instr(evidence, ?2) > 0 ORDER BY slice_start_ts",
    )?;
    let rows = st
        .query_map(params![day_text(day), needle], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i32>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for (s, e, off, ev) in rows {
        out.push((instant(s, off)?, instant(e, off)?, ev));
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::db::open_in_memory;
    use jiff::civil::date;

    fn block(day: Day, s: i64) -> Block {
        Block {
            day,
            start: instant(s, 0).unwrap(),
            end: instant(s + 1000, 0).unwrap(),
            topic: None,
            share_seconds: 1,
            agent_only: true,
        }
    }

    #[test]
    fn replace_day_leaves_other_days() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        let (d1, d2) = (Day(date(2026, 3, 10)), Day(date(2026, 3, 11)));
        replace_day(c, d1, &[], &[block(d1, 5000)]).unwrap();
        replace_day(c, d2, &[], &[block(d2, 1000)]).unwrap();
        replace_day(c, d1, &[], &[block(d1, 9000)]).unwrap();
        let got = blocks(c, d1, d2).unwrap();
        assert_eq!(got, vec![block(d2, 1000), block(d1, 9000)]);
    }
}
