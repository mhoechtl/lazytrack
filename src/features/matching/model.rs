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
}

impl RuleKind {
    pub const ALL: [Self; 3] = [Self::Cwd, Self::GitRemote, Self::TitleRegex];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cwd => "cwd",
            Self::GitRemote => "git_remote",
            Self::TitleRegex => "title_regex",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// One stored rule.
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
}

/// What a session offers for matching. Text never leaves this struct.
#[derive(Debug, Clone, Copy, Default)]
pub struct Subject<'a> {
    pub cwd: &'a str,
    pub git_remote: Option<&'a str>,
    pub title: Option<&'a str>,
}

/// A rule that assigns a topic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    pub rule_id: i64,
    pub topic_id: i64,
}

/// Rules compiled once, with the set of active topics.
pub struct Matcher {
    pub(super) rules: Vec<(Rule, Regex)>,
    pub(super) active: HashSet<i64>,
    /// Compiled `note_regex` of the rules that have a valid one.
    pub(super) notes: Vec<(i64, Regex)>,
    pub(super) default_note: Option<Regex>,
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
