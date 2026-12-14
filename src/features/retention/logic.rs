//! Pure retention rules: what an expired sensor row keeps, when a lock is old enough,
//! and which rows belong to a day.

use std::collections::BTreeSet;

use jiff::civil::Date;
use serde_json::{Map, Value};

use crate::core::time::{Cutoff, Day, Instant, day_of, row_day};
use crate::sensorlog::DayFile;

/// Keys an expired sensor row keeps. Everything else (`title`, `domain`, `workspace`,
/// unknown keys) is dropped.
pub const SENSOR_KEEP: &[&str] = &["app"];

const DAY_MS: i64 = 86_400_000;

/// Expired form of a sensor row's `data_json`: the [`SENSOR_KEEP`] allowlist, canonical.
/// Anything that is not a JSON object becomes `{}` (fails closed).
#[must_use]
pub fn strip_sensor(data_json: &str) -> String {
    let out: Map<String, Value> = match serde_json::from_str::<Value>(data_json) {
        Ok(Value::Object(m)) => m
            .into_iter()
            .filter(|(k, _)| SENSOR_KEEP.contains(&k.as_str()))
            .collect(),
        _ => Map::new(),
    };
    Value::Object(out).to_string()
}

/// Locks at or before this UTC ms are old enough for their raw text to expire.
#[must_use]
pub fn retention_cutoff(now: Instant, days: u32) -> i64 {
    now.utc.as_millisecond() - i64::from(days) * DAY_MS
}

/// The first tracking day whose raw text is still young: a day with nothing to lock
/// expires by age when it is before this one. Never later than today.
#[must_use]
pub fn open_day_limit(now: Instant, days: u32, cutoff: Cutoff) -> Day {
    let at = jiff::Timestamp::from_millisecond(retention_cutoff(now, days)).unwrap_or(now.utc);
    day_of(
        Instant {
            utc: at.min(now.utc),
            offset: now.offset,
        },
        cutoff,
    )
}

/// Upper bound (UTC ms, exclusive) for the rows of any day before `limit`, under any
/// real offset; a superset that [`open_days_due`] narrows.
#[must_use]
pub fn open_rows_before(now: Instant, days: u32) -> i64 {
    retention_cutoff(now, days) + DAY_MS
}

/// Tracking days, by each row's own offset, of the `(ts ms, utc_offset s)` rows that fall
/// before `limit`.
#[must_use]
pub fn open_days_due(rows: &[(i64, i32)], limit: Day, cutoff: Cutoff) -> BTreeSet<Day> {
    rows.iter()
        .filter_map(|&(ts, off)| row_day(ts, off, cutoff))
        .filter(|d| *d < limit)
        .collect()
}

/// Indexes of the `(ts ms, utc_offset s)` rows that belong to `day` by their own offset.
#[must_use]
pub fn rows_of_day(rows: &[(i64, i32)], day: Day, cutoff: Cutoff) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, (ts, off))| row_day(*ts, *off, cutoff) == Some(day))
        .map(|(i, _)| i)
        .collect()
}

/// Westmost and eastmost real UTC offsets, in seconds.
const MIN_OFFSET_S: i32 = -12 * 3600;
const MAX_OFFSET_S: i32 = 14 * 3600;

/// Every tracking day a UTC date can touch under any real offset (a line's `ts` may
/// differ from the write date, and the offset is the row's own, not today's).
fn touched_days(date: Date, cutoff: Cutoff) -> Vec<Day> {
    let utc = jiff::tz::Offset::UTC;
    let at = |d: Date, off_s: i32| {
        let start = utc
            .to_timestamp(d.to_datetime(jiff::civil::time(0, 0, 0, 0)))
            .ok()?;
        let offset = jiff::tz::Offset::from_seconds(off_s).ok()?;
        Some(day_of(Instant { utc: start, offset }, cutoff))
    };
    let (Some(first), Some(end)) = (
        at(date, MIN_OFFSET_S),
        date.tomorrow().ok().and_then(|n| at(n, MAX_OFFSET_S)),
    ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut d = first.0;
    while d <= end.0 {
        out.push(Day(d));
        match d.tomorrow() {
            Ok(n) => d = n,
            Err(_) => break,
        }
    }
    out
}

/// Whether a sensor day file can be unlinked after DB expiry: fully ingested
/// (`ingested` is the committed offset, equal to the length), every tracking day it can
/// touch expired, and strictly before `today_utc` (today's file is never touched).
#[must_use]
pub fn deletable(
    file: &DayFile,
    ingested: Option<u64>,
    expired: &BTreeSet<Day>,
    cutoff: Cutoff,
    today_utc: Date,
) -> bool {
    if file.date >= today_utc || ingested.is_none_or(|n| n < file.len) {
        return false;
    }
    let days = touched_days(file.date, cutoff);
    !days.is_empty() && days.iter().all(|d| expired.contains(d))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::time::DEFAULT_DAY_CUTOFF;

    #[test]
    fn strip_sensor_keeps_app_drops_title_domain() {
        assert_eq!(
            strip_sensor(r#"{"app":"x","title":"secret","domain":"h.io"}"#),
            r#"{"app":"x"}"#
        );
        assert_eq!(strip_sensor("not json"), "{}");
    }

    #[test]
    fn rows_of_day_uses_row_offset() {
        let d = Day("2026-03-28".parse().unwrap());
        // 01:30Z is 03:30 at +02:00: before the 04:00 cutoff, so day D.
        let early: i64 = "2026-03-29T01:30:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        // 02:30Z is 04:30 at +02:00 (D+1), but 03:30 at +01:00 (D). The row's own
        // offset decides, not the offset expiry runs at.
        let late: i64 = "2026-03-29T02:30:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        let rows = [(early, 7200), (late, 7200), (late, 3600)];
        assert_eq!(rows_of_day(&rows, d, DEFAULT_DAY_CUTOFF), vec![0, 2]);
    }

    fn file(date: &str, len: u64) -> DayFile {
        DayFile {
            name: format!("{date}.jsonl"),
            date: date.parse().unwrap(),
            path: std::path::PathBuf::new(),
            len,
        }
    }

    fn days(list: &[&str]) -> BTreeSet<Day> {
        list.iter().map(|s| Day(s.parse().unwrap())).collect()
    }

    #[test]
    fn deletable_needs_full_ingest_and_both_days_expired() {
        let today: Date = "2026-12-10".parse().unwrap();
        let f = file("2026-11-01", 100);
        let all = days(&["2026-10-31", "2026-11-01", "2026-11-02"]);
        let c = DEFAULT_DAY_CUTOFF;
        assert!(deletable(&f, Some(100), &all, c, today));
        assert!(deletable(&f, Some(120), &all, c, today), "offset past len");
        assert!(!deletable(&f, Some(99), &all, c, today), "partial ingest");
        assert!(!deletable(&f, None, &all, c, today), "never ingested");
        let one_short = days(&["2026-10-31", "2026-11-01"]);
        assert!(
            !deletable(&f, Some(100), &one_short, c, today),
            "day unexpired"
        );
        assert!(!deletable(&f, Some(100), &BTreeSet::new(), c, today));
        let t = file("2026-12-10", 100);
        let everything = days(&["2026-12-09", "2026-12-10", "2026-12-11"]);
        assert!(!deletable(&t, Some(100), &everything, c, today), "today");
    }

    #[test]
    fn cutoff_counts_whole_days_back() {
        let now = Instant {
            utc: jiff::Timestamp::from_millisecond(40 * DAY_MS).unwrap(),
            offset: jiff::tz::Offset::UTC,
        };
        assert_eq!(retention_cutoff(now, 30), 10 * DAY_MS);
    }
}
