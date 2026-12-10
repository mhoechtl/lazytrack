//! Command-line definitions. Clap types only; dispatch lives in `main.rs`.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
// Installed users have no repo checkout, so `--help` links the doc on GitHub.
#[command(
    name = "lazytrack",
    version,
    after_help = "Once a day lazytrack asks GitHub for the latest version number and says when\none is out; LAZYTRACK_NO_UPDATE_CHECK=1 turns that off.\n\nPrivacy: what lazytrack reads, stores and contacts:\nhttps://github.com/mhoechtl/lazytrack/blob/main/docs/privacy.md"
)]
pub struct Cli {
    /// Use this database file instead of the default location.
    #[arg(long, global = true)]
    pub db: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start or switch the timer. No topic resumes the last one.
    Start {
        /// Topic name; several words are joined with spaces.
        topic: Vec<String>,
        /// Started earlier today, e.g. 9:30; the topic wins over whatever ran since.
        #[arg(long)]
        at: Option<String>,
    },
    /// Stop the running timer.
    Stop,
    /// Show the running topic and elapsed time.
    Status {
        /// For a shell prompt: at most one line, at most once a day, only on a terminal,
        /// and only when something needs attention. Silent on any error.
        #[arg(long)]
        line: bool,
    },
    /// Start or end a break. The running topic resumes when it ends.
    Break {
        /// Record a finished break of this length, e.g. 30m or 1h15m.
        #[arg(long = "for")]
        length: Option<String>,
        /// When it started (or ended, if on break), e.g. 12:15.
        #[arg(long)]
        at: Option<String>,
    },
    /// Attach a note to now, or to `--at` time.
    Note {
        /// When, e.g. 9:30.
        #[arg(long)]
        at: Option<String>,
        /// Note text; several words are joined with spaces.
        text: Vec<String>,
    },
    /// Set a context hint: unsorted and fallback window time goes to TOPIC until the
    /// next hint, timer start, break, long away or the day cutoff.
    Hint {
        /// Topic name.
        #[arg(required_unless_present = "end")]
        topic: Option<String>,
        /// Note for the hinted time; several words are joined with spaces.
        note: Vec<String>,
        /// End the active hint instead.
        #[arg(long, conflicts_with_all = ["topic", "note"])]
        end: bool,
    },
    /// Sort unsorted app and site time one card at a time (opens the TUI on Sort).
    Sort,
    /// List Blocked apps and sites: id, pattern, hits (the pattern only on a terminal).
    /// Hidden ones are left out.
    Blocked,
    /// Print topic totals per day: today (default), yesterday, week or YYYY-MM-DD.
    Report {
        /// today, yesterday, week or a date like 2026-03-09.
        range: Option<String>,
        #[arg(long, value_enum, default_value = "md")]
        format: FormatArg,
    },
    /// Preview a tidied day (nothing is stored): today (default), yesterday, week or
    /// YYYY-MM-DD. A locked day shows its frozen copy.
    Tidy {
        /// today, yesterday, week or a date like 2026-03-09.
        range: Option<String>,
        /// Print the tidied days as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Lock days as they are (gaps are left): today (default), yesterday, week or
    /// YYYY-MM-DD. One line per day.
    Lock {
        /// today, yesterday, week or a date like 2026-03-09.
        range: Option<String>,
    },
    /// Rules that map sessions to topics and mark private work.
    Rules {
        #[command(subcommand)]
        command: RulesCommand,
    },
    /// Calendar feeds (ICS): meetings claim tracked time. Synced in the background.
    Calendar {
        #[command(subcommand)]
        command: CalendarCommand,
    },
    /// Manage topics.
    Topic {
        #[command(subcommand)]
        command: TopicCommand,
    },
    /// Record window focus, idle and suspend on Hyprland. Runs in the background as a
    /// systemd user unit (`lazytrack setup watcher`); writes no database.
    Watch,
    /// One-time installation steps.
    Setup {
        #[command(subcommand)]
        what: SetupWhat,
    },
    /// Check that tracking is healthy: sensors alive, redaction working, nothing piling
    /// up. One line per check; exit 1 when any check fails. Prints counts and states only.
    Doctor,
    /// Update to the latest release. Replaces the binary only if install.sh put it
    /// in ~/.local/bin; for a cargo or package install, prints the command to run.
    Update,
    /// Append stdin JSON to the spool (for hooks). Silent, always exits 0.
    Event {
        /// Spool name: letters, digits, `_` or `-`.
        source: String,
        /// Ignored: a newer plugin may pass flags this binary does not know, and a
        /// usage error (exit 2) would block the user's prompt (D7).
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        rest: Vec<String>,
    },
}

impl Command {
    /// Whether the startup block starts a background calendar sync for this command.
    /// The TUI (`sort` opens it too) starts its own so it can refresh when it ends;
    /// `calendar` commands sync in the foreground.
    #[must_use]
    pub fn syncs_calendar_in_background(&self) -> bool {
        !matches!(self, Self::Sort | Self::Calendar { .. })
    }

    /// Whether the command refreshes attribution and so waits a short while for that
    /// background sync (`status --line` never gets here).
    #[must_use]
    pub fn waits_for_calendar(&self) -> bool {
        matches!(
            self,
            Self::Report { .. } | Self::Tidy { .. } | Self::Lock { .. } | Self::Status { .. }
        )
    }
}

#[derive(Debug, Subcommand)]
pub enum RulesCommand {
    /// Edit all rules as TOML in `$EDITOR`; shows the changes before saving.
    Edit,
}

#[derive(Debug, Subcommand)]
pub enum CalendarCommand {
    /// Add a feed: a local .ics path or an https/webcal URL. Syncs it once now.
    Add {
        /// Path or URL. A user name and password in the URL are removed.
        source: String,
    },
    /// List feeds: id, kind, host only (`file` for a file), last sync, events, status.
    List,
    /// Remove a feed, its events and its cache.
    Remove {
        /// Id from `calendar list`.
        id: i64,
    },
    /// Fetch every feed now instead of waiting for the background sync.
    Sync,
}

#[derive(Debug, Subcommand)]
pub enum SetupWhat {
    /// Install, enable and start the systemd user unit that runs `lazytrack watch`.
    Watcher {
        /// Stop, disable and delete the unit instead.
        #[arg(long)]
        remove: bool,
    },
    /// Install the Claude Code plugin and deny Claude reading lazytrack's data dir
    /// (`permissions.deny` in ~/.claude/settings.json; a backup is written first).
    Claude {
        /// Uninstall the plugin and drop the deny rule instead.
        #[arg(long)]
        remove: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum TopicCommand {
    /// Rename a topic everywhere, past and future. If NEW already exists, offers to
    /// merge OLD into it. Quote names with spaces: `topic rename "acme corp" Acme`.
    Rename {
        /// Current name, any case.
        old: String,
        /// New name. Changing only the case is fine.
        new: String,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum FormatArg {
    Md,
    Csv,
}
