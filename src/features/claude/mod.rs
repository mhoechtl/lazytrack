//! Claude Code adapter: `lazytrack event claude` hook input, transcript tail, and turning
//! its events into agent sessions. Generic session code lives in `agent`.

pub mod cmd;
mod logic;
mod model;
pub mod service;

pub use service::expire_events;

/// Spool and `events.source` name for Claude Code hook events.
pub const SOURCE: &str = "claude";

/// Spool line keys the drain stores for this source (built in `cmd`). `redact_rule`
/// is moved into `events.redact_rule_id` before storing.
pub const SPOOL_FIELDS: &[&str] = &[
    "session_id",
    "cwd",
    "kind",
    "turn_ts",
    "turn_ms",
    "title",
    "transcript_path",
    "hook_version",
    "branch",
];

/// Highest hook contract version this binary understands; the plugin wrapper
/// (`claude-plugin/bin/lazytrack-hook`) passes its own in [`HOOK_VERSION_ENV`]: an
/// environment variable, because older binaries ignore it where they reject an unknown
/// flag (roadmap D19). Bump both
/// only for a breaking hook change (docs/dev/version-control.md), including any new
/// source the plugin sends: an older binary drops unregistered sources (D18), and
/// `lazytrack status` says "update" only through this number. `event` also ignores trailing
/// arguments, so a newer plugin's extra flags never cause a usage error (D7).
pub const HOOK_VERSION: u32 = 1;

/// Environment variable carrying the plugin's hook version to `lazytrack event claude`.
pub const HOOK_VERSION_ENV: &str = "LAZYTRACK_HOOK_VERSION";
