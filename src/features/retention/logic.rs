//! Pure retention rules: what an expired sensor row keeps, when a lock is old enough,
//! and which rows belong to a day.

use serde_json::{Map, Value};

use crate::core::time::{Cutoff, Day, Instant, row_day};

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

/// Indexes of the `(ts ms, utc_offset s)` rows that belong to `day` by their own offset.
#[must_use]
pub fn rows_of_day(rows: &[(i64, i32)], day: Day, cutoff: Cutoff) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, (ts, off))| row_day(*ts, *off, cutoff) == Some(day))
        .map(|(i, _)| i)
        .collect()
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

    #[test]
    fn cutoff_counts_whole_days_back() {
        let now = Instant {
            utc: jiff::Timestamp::from_millisecond(40 * DAY_MS).unwrap(),
            offset: jiff::tz::Offset::UTC,
        };
        assert_eq!(retention_cutoff(now, 30), 10 * DAY_MS);
    }
}
