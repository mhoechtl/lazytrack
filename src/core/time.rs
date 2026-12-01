//! Time types shared across features. Behaviour is added by the time task.

/// A UTC moment plus the local UTC offset in force at that moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instant {
    pub utc: jiff::Timestamp,
    pub offset: jiff::tz::Offset,
}

/// A tracking day (local date after applying the day cutoff).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Day(pub jiff::civil::Date);

/// Local wall-clock time at which one tracking day ends and the next begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cutoff(pub jiff::civil::Time);

/// Default day cutoff, 04:00 local (design §14.3).
pub const DEFAULT_DAY_CUTOFF: Cutoff = Cutoff(jiff::civil::time(4, 0, 0, 0));
