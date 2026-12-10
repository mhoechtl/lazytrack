//! Agent session data types, shared by every adapter.

use crate::core::time::Instant;

/// A coding agent lazytrack has an adapter for. Stored as `agent` text; new agents
/// are new variants, never a schema change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Agent {
    Claude,
}

impl Agent {
    /// Every agent, in ingest order.
    pub const ALL: &'static [Agent] = &[Agent::Claude];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|a| a.as_str() == s)
    }
}

/// What rules see of a session. Built and dropped in memory; never stored or logged.
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionFacts<'a> {
    pub cwd: &'a str,
    pub git_remote: Option<&'a str>,
    pub title: Option<&'a str>,
}

/// A topic picked for a session by a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Assignment {
    pub topic_id: i64,
    pub rule_id: i64,
}

/// Redact rule matching a session.
pub type RedactFn<'a> = Box<dyn Fn(&SessionFacts<'_>) -> Option<i64> + 'a>;
/// Topic rule matching a session.
pub type AssignFn<'a> = Box<dyn Fn(&SessionFacts<'_>) -> Option<Assignment> + 'a>;

/// Rule lookups the composition root hands in, so `agent` never imports `matching`.
pub struct Rules<'a> {
    /// Redact rule matching a session.
    pub redact: RedactFn<'a>,
    /// Topic rule matching a session.
    pub assign: AssignFn<'a>,
    /// Active topic of a rule (for a redact rule that also names a topic).
    pub topic_of: Box<dyn Fn(i64) -> Option<i64> + 'a>,
}

impl Rules<'_> {
    /// No rules at all.
    #[must_use]
    pub fn none() -> Rules<'static> {
        Rules {
            redact: Box::new(|_| None),
            assign: Box::new(|_| None),
            topic_of: Box::new(|_| None),
        }
    }
}

/// Where a turn's times come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnSource {
    /// Claude's own `turn_duration` line.
    Transcript,
    /// `UserPromptSubmit` to `Stop` hook timestamps.
    Hook,
}

impl TurnSource {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transcript => "transcript",
            Self::Hook => "hook",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Self {
        if s == "transcript" {
            Self::Transcript
        } else {
            Self::Hook
        }
    }
}

/// One period where Claude worked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Turn {
    pub start: Instant,
    pub end: Instant,
    pub source: TurnSource,
}

/// One agent session, derived from its events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub agent: Agent,
    pub session_id: String,
    pub cwd: String,
    pub branch: Option<String>,
    pub started_at: Instant,
    pub ended_at: Instant,
    /// Sum of turn durations; idle time between turns is not counted.
    pub active_seconds: i64,
    /// Local only, never exported or logged. `None` for a redacted session.
    pub title: Option<String>,
    /// Normalized later by `matching`; `None` for a redacted session.
    pub git_remote: Option<String>,
    pub topic_id: Option<i64>,
    /// Rule that picked `topic_id`; `None` for a manual pick.
    pub rule_id: Option<i64>,
    /// Set when the session is private: `cwd` is empty and no text is kept.
    pub redact_rule_id: Option<i64>,
}

/// A stored turn with its session's label data, for the Today lane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTurn {
    pub agent: Agent,
    pub session_id: String,
    pub cwd: String,
    /// Branch checked out during this turn (`agent_turns.branch`).
    pub branch: Option<String>,
    /// The session's `origin` URL; `None` when redacted or not a repo.
    pub git_remote: Option<String>,
    pub title: Option<String>,
    pub topic_id: Option<i64>,
    pub rule_id: Option<i64>,
    pub private: bool,
    pub turn: Turn,
}

/// One session's line in the Today lane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneRow {
    pub agent: Agent,
    pub session_id: String,
    /// Title, else the `cwd` basename; "private" for a redacted session.
    pub label: String,
    pub topic_id: Option<i64>,
    /// Topic name, filled in by the service.
    pub topic: Option<String>,
    /// The topic came from a rule rather than a manual pick.
    pub by_rule: bool,
    /// Redacted: no `cwd` to build a repo rule from.
    pub private: bool,
    pub branch: Option<String>,
    /// Topic name offered for an unsorted session with an `origin` remote: the repo
    /// name ([`repo_topic`](super::logic::repo_topic)). Enter accepts it as a repo rule.
    pub suggestion: Option<String>,
    /// Turns clipped to the day window.
    pub spans: Vec<(Instant, Instant)>,
    pub active_seconds: i64,
}

/// One Today row for agent-only time: the sessions on one topic whose windows
/// overlap, from first to last turn activity. Built by
/// [`session_rows`](super::logic::session_rows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub topic_id: Option<i64>,
    pub start: Instant,
    pub end: Instant,
    /// Sum of `active_seconds` of the sessions grouped into this row.
    pub active_seconds: i64,
    /// Summed allocated share of `parts` (the row's displayed duration).
    pub seconds: i64,
    /// The agent-only blocks this row covers, oldest first; `d` drops these.
    pub parts: Vec<(Instant, Instant)>,
}
