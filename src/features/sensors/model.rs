//! Types of the sensor consumer.

use crate::core::time::Instant;

/// `events.source` of a sensor's rows is this plus the sensor name. Spool sources
/// cannot contain `:`, so the two never collide.
pub const SOURCE_PREFIX: &str = "sensor:";

/// What one ingest run did. `touched_ts` holds `(ts, utc_offset)` of every inserted or
/// closed row, so the caller can rebuild the days they fall on.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct IngestStats {
    pub inserted: usize,
    pub updated: usize,
    pub corrupt: usize,
    pub unsupported: usize,
    pub redacted: usize,
    pub touched_ts: Vec<(i64, i32)>,
}

impl IngestStats {
    /// Add the counts of a committed sensor.
    pub fn merge(&mut self, o: IngestStats) {
        self.inserted += o.inserted;
        self.updated += o.updated;
        self.corrupt += o.corrupt;
        self.unsupported += o.unsupported;
        self.redacted += o.redacted;
        self.touched_ts.extend(o.touched_ts);
    }
}

/// The window facts a redact rule may look at.
#[derive(Debug, Clone, Copy)]
pub struct WindowFacts<'a> {
    pub app: &'a str,
    pub title: &'a str,
    pub domain: Option<&'a str>,
}

/// Rule id when the matching rules make this window private; supplied by `compose`.
pub type Redact<'a> = &'a dyn Fn(&WindowFacts<'_>) -> Option<i64>;

/// One stretch of one focused window. Raw text: never leaves matching/compose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusInterval {
    pub start: Instant,
    pub end: Instant,
    /// Window class; `None` when redacted.
    pub app: Option<String>,
    /// `None` when redacted or expired.
    pub title: Option<String>,
    /// Web-app host from the sensor's `domain` key.
    pub domain: Option<String>,
    /// Hyprland workspace name.
    pub workspace: Option<String>,
    pub redact_rule_id: Option<i64>,
}

/// Per sensor: bytes not yet ingested, and whether reading is stopped at a line of a
/// newer contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backlog {
    pub sensor: String,
    pub unread_bytes: u64,
    pub unsupported: bool,
}
