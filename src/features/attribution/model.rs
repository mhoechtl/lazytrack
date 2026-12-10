//! Attribution types. Topic ids are plain `i64` so this feature does not import `tracking`.

use crate::core::time::{Day, Instant};

/// A topic id, or `None` for unsorted time (a turn whose session has no topic).
pub type TopicKey = Option<i64>;

/// Where an automatic foreground claim comes from. Ids are the source row (meeting,
/// rule, hint). [`FgSource::rank`] is the one precedence table (spec S3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FgSource {
    /// Firm meeting with a resolved topic (plan 05).
    Meeting(i64),
    /// Specific window or session rule (`fallback = false`).
    Rule(i64),
    /// Active context hint.
    Hint(i64),
    /// Fallback window rule.
    Fallback(i64),
    /// Short unsorted run between two claims of one topic.
    Sandwich,
    /// Focus with nothing above it: claims on `TopicKey::None`.
    Unsorted,
    /// Tentative meeting (plan 05): only slices with nothing else and no mask.
    TentativeMeeting(i64),
}

impl FgSource {
    /// Precedence; lower wins. Ranks 1..=3 (override, break, timer) live in `allocate`.
    #[must_use]
    pub fn rank(self) -> u8 {
        match self {
            Self::Meeting(_) => 4,
            Self::Rule(_) => 5,
            Self::Hint(_) => 6,
            Self::Fallback(_) => 7,
            Self::Sandwich => 8,
            Self::Unsorted => 9,
            Self::TentativeMeeting(_) => 10,
        }
    }

    /// Row id for tie-breaking; `None` for derived sources.
    #[must_use]
    pub fn id(self) -> Option<i64> {
        match self {
            Self::Meeting(i)
            | Self::Rule(i)
            | Self::Hint(i)
            | Self::Fallback(i)
            | Self::TentativeMeeting(i) => Some(i),
            Self::Sandwich | Self::Unsorted => None,
        }
    }
}

/// One automatic foreground candidate before layering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FgCandidate {
    pub start: Instant,
    pub end: Instant,
    pub topic: TopicKey,
    pub source: FgSource,
}

/// Why an interval claims the foreground.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FgEvidence {
    Timer,
    Auto(FgSource),
}

impl FgEvidence {
    /// The `allocations.evidence` token. Ids only, never raw activity.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::Timer => "timer".to_owned(),
            Self::Auto(FgSource::Meeting(i)) => format!("meeting:{i}"),
            Self::Auto(FgSource::TentativeMeeting(i)) => format!("tentative:{i}"),
            Self::Auto(FgSource::Rule(i)) => format!("rule:{i}"),
            Self::Auto(FgSource::Hint(i)) => format!("hint:{i}"),
            Self::Auto(FgSource::Fallback(i)) => format!("fallback:{i}"),
            Self::Auto(FgSource::Sandwich) => "sandwich".to_owned(),
            Self::Auto(FgSource::Unsorted) => "focus".to_owned(),
        }
    }
}

/// Foreground time on one topic (`None`: unsorted focus).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interval {
    pub start: Instant,
    pub end: Instant,
    pub topic: TopicKey,
    pub evidence: FgEvidence,
}

/// Background time: one agent turn. `agent` and `session_id` are opaque; no title or cwd.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTurn {
    pub start: Instant,
    pub end: Instant,
    pub topic: TopicKey,
    pub agent: String,
    pub session_id: String,
}

/// What an override does to the slices it covers (applied last, oldest first).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverrideAction {
    /// The whole slice goes to this topic as foreground; agent time is dropped.
    Topic(i64),
    /// The foreground goes to this topic; agent time stays (a backdated timer).
    Timer(i64),
    /// Nothing is allocated.
    Delete,
    /// Removes the foreground claimant only; agent time becomes agent-only.
    Break,
    /// Removes the background claimants only.
    DropAgent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangeOverride {
    pub start: Instant,
    pub end: Instant,
    pub action: OverrideAction,
    /// `(batch id, id)`: lower applies first, so later edits win.
    pub order: (i64, i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Weights {
    pub foreground: u32,
    pub background: u32,
}

/// Everything [`crate::features::attribution::logic::allocate`] reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inputs {
    pub foreground: Vec<Interval>,
    pub breaks: Vec<(Instant, Instant)>,
    pub turns: Vec<AgentTurn>,
    pub overrides: Vec<RangeOverride>,
}

/// One claimant's share of one slice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Allocation {
    pub day: Day,
    pub slice_start: Instant,
    pub slice_end: Instant,
    pub topic: TopicKey,
    pub share_seconds: i64,
    /// No foreground claimant in this slice.
    pub agent_only: bool,
    /// The foreground token ([`FgEvidence::label`] or `override`) and/or `agent:<agent>:<session_id>`, joined with `,`.
    pub evidence: String,
}

/// Touching allocations of one topic and kind on one day, merged for display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub day: Day,
    pub start: Instant,
    pub end: Instant,
    pub topic: TopicKey,
    pub share_seconds: i64,
    pub agent_only: bool,
}
