//! Time types, day-boundary logic and the clock.

use jiff::ToSpan;

/// A UTC moment plus the local UTC offset in force at that moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instant {
    pub utc: jiff::Timestamp,
    pub offset: jiff::tz::Offset,
}

/// A tracking day (local date after applying the day cutoff).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Day(pub jiff::civil::Date);

/// Local wall-clock time at which one tracking day ends and the next begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cutoff(pub jiff::civil::Time);

/// Default day cutoff, 04:00 local (design §14.3).
pub const DEFAULT_DAY_CUTOFF: Cutoff = Cutoff(jiff::civil::time(4, 0, 0, 0));

/// Tracking day of `ts`: the local date, or the day before when the local
/// time is earlier than `cutoff`. A time exactly at `cutoff` starts the new day.
#[must_use]
pub fn day_of(ts: Instant, cutoff: Cutoff) -> Day {
    let local = ts.offset.to_datetime(ts.utc);
    if local.time() < cutoff.0 {
        Day(local.date().saturating_sub(1.day()))
    } else {
        Day(local.date())
    }
}

/// One hour in ms.
pub const HOUR_MS: i64 = 3_600_000;

/// One day of 24 hours in ms.
pub const DAY_MS: i64 = 24 * HOUR_MS;

/// Largest distance of any UTC offset from UTC (+14:00), in ms.
const MAX_OFFSET_MS: i64 = 14 * HOUR_MS;

/// UTC ms range `[from, to)` holding every instant that belongs to `day` under any
/// UTC offset. Callers select rows in it and keep those [`row_day`] puts in `day`, so a
/// row's day follows its own offset, not the current one.
pub fn day_span_any_offset(day: Day, cutoff: Cutoff) -> Result<(i64, i64), jiff::Error> {
    let utc = jiff::tz::Offset::UTC;
    let start = utc.to_timestamp(day.0.to_datetime(cutoff.0))?;
    let end = utc.to_timestamp(day.0.tomorrow()?.to_datetime(cutoff.0))?;
    Ok((
        start.as_millisecond() - MAX_OFFSET_MS,
        end.as_millisecond() + MAX_OFFSET_MS,
    ))
}

/// Tracking day of a stored `(ts ms, utc_offset s)` row; `None` when out of range.
#[must_use]
pub fn row_day(ts: i64, offset: i32, cutoff: Cutoff) -> Option<Day> {
    let i = Instant {
        utc: jiff::Timestamp::from_millisecond(ts).ok()?,
        offset: jiff::tz::Offset::from_seconds(offset).ok()?,
    };
    Some(day_of(i, cutoff))
}

/// Source of "now". Logic takes a `Clock` instead of reading the wall clock.
pub trait Clock {
    fn now(&self) -> Instant;
}

/// The only place that reads the wall clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        let utc = jiff::Timestamp::now();
        let offset = jiff::tz::TimeZone::system().to_offset(utc);
        Instant { utc, offset }
    }
}

/// Clock frozen at one instant, for tests.
pub struct FixedClock(pub Instant);

impl Clock for FixedClock {
    fn now(&self) -> Instant {
        self.0
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use jiff::civil::{date, time};
    use jiff::tz::offset;

    fn at(utc: &str, hours: i8) -> Instant {
        Instant {
            utc: utc.parse().unwrap(),
            offset: offset(hours),
        }
    }

    fn day(y: i16, m: i8, d: i8) -> Day {
        Day(date(y, m, d))
    }

    #[test]
    fn before_cutoff_is_previous_day() {
        // local 2026-03-10 03:59:59 +01:00
        let ts = at("2026-03-10T02:59:59Z", 1);
        assert_eq!(day_of(ts, DEFAULT_DAY_CUTOFF), day(2026, 3, 9));
    }

    #[test]
    fn at_cutoff_is_same_day() {
        let ts = at("2026-03-10T03:00:00Z", 1);
        assert_eq!(day_of(ts, DEFAULT_DAY_CUTOFF), day(2026, 3, 10));
    }

    #[test]
    fn just_before_and_after_midnight() {
        let before = at("2026-03-10T22:59:59Z", 1);
        assert_eq!(day_of(before, DEFAULT_DAY_CUTOFF), day(2026, 3, 10));
        let after = at("2026-03-10T23:00:01Z", 1);
        assert_eq!(day_of(after, DEFAULT_DAY_CUTOFF), day(2026, 3, 10));
    }

    #[test]
    fn offset_change_dst() {
        // Europe DST switch 2026-03-29 01:00Z.
        assert_eq!(
            day_of(at("2026-03-29T01:59:59Z", 2), DEFAULT_DAY_CUTOFF),
            day(2026, 3, 28)
        );
        assert_eq!(
            day_of(at("2026-03-29T02:00:00Z", 2), DEFAULT_DAY_CUTOFF),
            day(2026, 3, 29)
        );
        assert_eq!(
            day_of(at("2026-03-29T02:00:00Z", 1), DEFAULT_DAY_CUTOFF),
            day(2026, 3, 28)
        );
    }

    #[test]
    fn travel_offset() {
        assert_eq!(
            day_of(at("2026-03-10T20:00:00Z", -8), DEFAULT_DAY_CUTOFF),
            day(2026, 3, 10)
        );
        assert_eq!(
            day_of(at("2026-03-10T20:00:00Z", 9), DEFAULT_DAY_CUTOFF),
            day(2026, 3, 11)
        );
    }

    #[test]
    fn zero_cutoff_is_midnight() {
        let cutoff = Cutoff(time(0, 0, 0, 0));
        assert_eq!(
            day_of(at("2026-03-10T00:30:00Z", 0), cutoff),
            day(2026, 3, 10)
        );
    }
}
