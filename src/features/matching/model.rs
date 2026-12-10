//! Matching types.

use std::collections::HashSet;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// What a rule's pattern is matched against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleKind {
    /// Glob on the session's working directory.
    Cwd,
    /// Glob on the normalized `origin` URL.
    GitRemote,
    /// Case-insensitive regex on the session title.
    TitleRegex,
    /// Case-insensitive glob on the focused window's class.
    App,
    /// App glob in `pattern` plus a case-insensitive regex on the window title in
    /// `title_regex`.
    AppTitle,
    /// Case-insensitive glob on the web-app domain the sensor parsed.
    Domain,
    /// Exact workspace name.
    Workspace,
    /// Case-insensitive regex on a calendar meeting's title. Never matches a window
    /// or a session.
    CalendarTitle,
}

impl RuleKind {
    pub const ALL: [Self; 8] = [
        Self::Cwd,
        Self::GitRemote,
        Self::TitleRegex,
        Self::App,
        Self::AppTitle,
        Self::Domain,
        Self::Workspace,
        Self::CalendarTitle,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cwd => "cwd",
            Self::GitRemote => "git_remote",
            Self::TitleRegex => "title_regex",
            Self::App => "app",
            Self::AppTitle => "app_title",
            Self::Domain => "domain",
            Self::Workspace => "workspace",
            Self::CalendarTitle => "calendar_title",
        }
    }

    /// Whether the rule matches focused windows rather than Claude sessions.
    #[must_use]
    pub fn is_window(self) -> bool {
        matches!(
            self,
            Self::App | Self::AppTitle | Self::Domain | Self::Workspace
        )
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// One stored rule. Its flags mirror the `rules` columns one to one.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub id: i64,
    pub kind: RuleKind,
    pub pattern: String,
    pub topic_id: Option<i64>,
    /// Drop text (title, cwd), keep duration.
    pub redact: bool,
    /// Never exported. Stored now, read by export later.
    pub non_work: bool,
    /// UTC unix ms of creation, last edit or last re-pick; newer wins a length tie.
    pub confirmed_at: i64,
    /// Regex that pulls the note out of a branch name for sessions this rule placed,
    /// instead of [`DEFAULT_NOTE_REGEX`](super::logic::DEFAULT_NOTE_REGEX).
    pub note_regex: Option<String>,
    /// A window hit of this rule ranks below a context hint (spec S3 rank 7). Privacy
    /// flags apply regardless.
    pub fallback: bool,
    /// Left out of every view and of `rules edit`; still matches.
    pub hidden: bool,
    /// Title regex of an `app_title` rule; `None` for every other kind.
    pub title_regex: Option<String>,
}

/// What a session offers for matching. Text never leaves this struct.
#[derive(Debug, Clone, Copy, Default)]
pub struct Subject<'a> {
    pub cwd: &'a str,
    pub git_remote: Option<&'a str>,
    pub title: Option<&'a str>,
    /// A calendar meeting's title; only `calendar_title` rules read it.
    pub calendar: Option<&'a str>,
}

/// A rule that assigns a topic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    pub rule_id: i64,
    pub topic_id: i64,
}

/// What a focused window offers for matching. Empty or missing text never matches.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowSubject<'a> {
    pub app: Option<&'a str>,
    pub title: Option<&'a str>,
    pub domain: Option<&'a str>,
    pub workspace: Option<&'a str>,
}

/// A window rule that assigns a topic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowHit {
    pub rule_id: i64,
    pub topic_id: i64,
    pub fallback: bool,
}

/// Rules compiled once, with the set of active topics.
pub struct Matcher {
    /// Each rule with its pattern regex and, for `app_title`, its title regex.
    pub(super) rules: Vec<(Rule, Regex, Option<Regex>)>,
    pub(super) active: HashSet<i64>,
    /// Compiled `note_regex` of the rules that have a valid one.
    pub(super) notes: Vec<(i64, Regex)>,
    pub(super) default_note: Option<Regex>,
    /// Redact rules that did not compile.
    pub(super) skipped_redact: usize,
}

/// A rule as written in the `lazytrack rules edit` file. `topic` is a topic name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleDoc {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub kind: String,
    pub pattern: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub redact: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub non_work: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_regex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_regex: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fallback: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(b: &bool) -> bool {
    !*b
}

/// One problem in an edited rules file. Never echoes the pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleError {
    /// 1-based `[[rule]]` index; `None` for a file-level error.
    pub rule: Option<usize>,
    pub message: String,
}

impl std::fmt::Display for RuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.rule {
            Some(n) => write!(f, "rule {n}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

/// Changes between the stored rules and an edited file, matched by `id`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Diff {
    pub added: Vec<RuleDoc>,
    pub changed: Vec<RuleDoc>,
    pub removed: Vec<i64>,
}

impl Diff {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.changed.is_empty() && self.removed.is_empty()
    }
}

/// What one sort card stands for (spec S6): a web-app domain, else an app class.
/// Never holds a title; lives in memory only.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum InstanceKey {
    App(String),
    Domain(String),
}

impl InstanceKey {
    /// `app:<class>` or `domain:<host>`.
    #[must_use]
    pub fn as_str(&self) -> String {
        match self {
            Self::App(a) => format!("app:{a}"),
            Self::Domain(d) => format!("domain:{d}"),
        }
    }

    /// The inverse of [`Self::as_str`]; `None` for anything else or an empty value.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let (kind, value) = s.split_once(':')?;
        if value.is_empty() {
            return None;
        }
        match kind {
            "app" => Some(Self::App(value.to_owned())),
            "domain" => Some(Self::Domain(value.to_owned())),
            _ => None,
        }
    }

    /// Rule kind and pattern a sort answer creates for this key.
    #[must_use]
    pub fn rule(&self) -> (RuleKind, &str) {
        match self {
            Self::App(a) => (RuleKind::App, a),
            Self::Domain(d) => (RuleKind::Domain, d),
        }
    }
}

/// One Blocked rule (redact and non-work, app or domain) as the Blocked list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedEntry {
    pub rule_id: i64,
    pub pattern: String,
    /// UTC unix ms.
    pub created_at: i64,
    pub hits: i64,
}

/// Topic, flags and confirmation time of a rule before a sort answer overwrote it.
/// Ids and flags only, so it may be stored with the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriorRule {
    pub topic_id: Option<i64>,
    pub redact: bool,
    pub non_work: bool,
    pub fallback: bool,
    pub confirmed_at: i64,
}

impl PriorRule {
    /// Bits: 1 `redact`, 2 `non_work`, 4 `fallback`.
    #[must_use]
    pub fn flags(self) -> i64 {
        i64::from(self.redact) | i64::from(self.non_work) << 1 | i64::from(self.fallback) << 2
    }

    #[must_use]
    pub fn from_flags(topic_id: Option<i64>, flags: i64, confirmed_at: i64) -> Self {
        Self {
            topic_id,
            redact: flags & 1 != 0,
            non_work: flags & 2 != 0,
            fallback: flags & 4 != 0,
            confirmed_at,
        }
    }
}
