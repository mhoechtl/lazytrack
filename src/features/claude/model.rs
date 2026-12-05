//! Claude Code hook and transcript types.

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
    /// Set when the event was redacted (in the hook, at drain or by a scrub).
    pub redact_rule: Option<i64>,
    /// Git branch checked out in `cwd` when the hook ran; `None` when redacted,
    /// detached, outside a repo, or spooled by an older build.
    pub branch: Option<String>,
}
