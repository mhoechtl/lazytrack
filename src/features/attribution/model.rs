//! Attribution types. Topic ids are plain `i64` so this feature does not import `tracking`.

use crate::core::time::{Day, Instant};

/// A topic id, or `None` for unsorted time (a turn whose session has no topic).
pub type TopicKey = Option<i64>;

/// Foreground (timer) time on one topic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interval {
    pub start: Instant,
    pub end: Instant,
    pub topic: i64,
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
    /// `timer`, `override` and/or `agent:<agent>:<session_id>`, joined with `,`.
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
