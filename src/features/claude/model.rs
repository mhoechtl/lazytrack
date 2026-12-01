//! Claude feature data types.

use serde::Deserialize;

use crate::core::time::Instant;

/// Hook event names lazytrack cares about; everything else is `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookKind {
    SessionStart,
    Prompt,
    Stop,
    SubagentStop,
    SessionEnd,
    Other,
}

impl HookKind {
    /// Map a Claude Code `hook_event_name`.
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        match name {
            "SessionStart" => Self::SessionStart,
            "UserPromptSubmit" => Self::Prompt,
            "Stop" => Self::Stop,
            "SubagentStop" => Self::SubagentStop,
            "SessionEnd" => Self::SessionEnd,
            _ => Self::Other,
        }
    }

    /// Whether the hook reads the transcript tail for this event.
    #[must_use]
    pub fn reads_tail(self) -> bool {
        matches!(self, Self::Stop | Self::SubagentStop | Self::SessionEnd)
    }
}

/// The whitelisted part of a hook's stdin. Serde ignores every other field,
/// so the prompt is never bound to a value.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HookInput {
    pub session_id: String,
    #[serde(default)]
    pub cwd: String,
    pub hook_event_name: String,
    #[serde(default)]
    pub transcript_path: Option<String>,
}

/// What a bounded transcript tail yields.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TranscriptTail {
    /// `(timestamp ms, durationMs)` of the last `turn_duration` line.
    pub last_turn: Option<(i64, i64)>,
    /// Last `custom-title`, else last `ai-title`.
    pub title: Option<String>,
}

/// One stored hook event of a session, read back from `events`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookEvent {
    pub ts: Instant,
    pub kind: HookKind,
    pub cwd: String,
    /// `(timestamp ms, durationMs)` from the tail read at this event.
    pub turn: Option<(i64, i64)>,
    pub title: Option<String>,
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

/// One Claude Code session, derived from its events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub session_id: String,
    pub cwd: String,
    pub branch: Option<String>,
    pub started_at: Instant,
    pub ended_at: Instant,
    /// Sum of turn durations; idle time between turns is not counted.
    pub active_seconds: i64,
    /// Local only, never exported or logged. Redaction by `cwd` rule is ticket 09.
    pub title: Option<String>,
}

/// A stored turn with its session's label data, for the Today lane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTurn {
    pub session_id: String,
    pub cwd: String,
    pub branch: Option<String>,
    pub title: Option<String>,
    pub turn: Turn,
}

/// One session's line in the Today lane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneRow {
    /// Title, else the `cwd` basename.
    pub label: String,
    pub branch: Option<String>,
    /// Turns clipped to the day window.
    pub spans: Vec<(Instant, Instant)>,
    pub active_seconds: i64,
}
