//! Printing for `lazytrack tidy` and `lazytrack lock`. Only topic names and the user's
//! notes reach the output (every text in a [`TidyDay`] is a `UserText`).
#![allow(clippy::print_stdout)]

use std::fmt::Write as _;

use super::model::{Error, LockNote, RowKind, TidyDay};
use super::service::{self, Gather};
use crate::core::ctx::Ctx;
use crate::core::time::{Day, Instant, day_of};
use crate::features::report::logic as range_logic;

/// The listed days that have started: a future day has nothing to show or lock.
fn days_of(ctx: &Ctx, range: Option<&str>) -> Result<Vec<Day>, Error> {
    let today = day_of(ctx.clock.now(), ctx.config.day_cutoff);
    let range = range_logic::parse_range(range, today)?;
    Ok(range_logic::days(range)
        .into_iter()
        .filter(|d| *d <= today)
        .collect())
}

fn clock(at: Instant) -> String {
    at.offset.to_datetime(at.utc).strftime("%H:%M").to_string()
}

/// One day as a table: rows in time order, then the topic totals.
fn render(day: &TidyDay) -> String {
    let mut out = format!("{}\n", day.day.0);
    for row in &day.rows {
        let label = match &row.kind {
            RowKind::Topic { name, .. } => name.to_string(),
            RowKind::AgentOnly { name, .. } => format!("{name} (agent only)"),
            RowKind::Break => "break".to_owned(),
            RowKind::Gap => "gap".to_owned(),
        };
        let note = row
            .note
            .as_ref()
            .map_or(String::new(), |n| format!("  {n}"));
        let agent = if row.agent_in_gap_seconds > 0 {
            "  (agent worked)"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "{}-{}  {}  {label}{note}{agent}",
            clock(row.start),
            clock(row.end),
            range_logic::hm(row.seconds),
        );
    }
    for t in &day.topics {
        let _ = writeln!(
            out,
            "total  {}  {}  {}.{}%",
            range_logic::hm(t.seconds),
            t.name,
            t.permille / 10,
            t.permille % 10,
        );
    }
    if day.break_seconds > 0 {
        let _ = writeln!(out, "break  {}", range_logic::hm(day.break_seconds));
    }
    out
}

/// Preview the range's days; stores nothing. `--json` prints the [`TidyDay`]s.
pub fn tidy(
    ctx: &mut Ctx,
    range: Option<&str>,
    json: bool,
    gather: &Gather<'_>,
) -> Result<(), Error> {
    let mut days = Vec::new();
    for day in days_of(ctx, range)? {
        days.push(service::preview(ctx, day, gather)?);
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&days).map_err(|_| Error::Frozen)?
        );
    } else {
        let tables: Vec<String> = days.iter().map(render).collect();
        print!("{}", tables.join("\n"));
    }
    Ok(())
}

/// Lock every listed unlocked day as it is (gaps stay); one line per day.
pub fn lock(ctx: &mut Ctx, range: Option<&str>, gather: &Gather<'_>) -> Result<(), Error> {
    for day in days_of(ctx, range)? {
        match service::lock(ctx, day, gather) {
            Ok((_, None)) => println!("{} locked", day.0),
            Ok((_, Some(LockNote::Today))) => {
                println!("{} locked, today is not over; `u` unlocks", day.0);
            }
            Err(Error::Locked) => println!("{} already locked", day.0),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
