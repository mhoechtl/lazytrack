//! Pure matching rules: glob and remote translation, resolution, privacy, the rules
//! file format and its diff. No IO, no clock.

use std::collections::{HashMap, HashSet};

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use super::model::{
    Diff, Hit, InstanceKey, Matcher, Rule, RuleDoc, RuleError, RuleKind, Subject, WindowHit,
    WindowSubject,
};

/// Upper bound on a compiled rule, so a pathological pattern cannot eat memory.
const REGEX_SIZE_LIMIT: usize = 1 << 20;

/// Ticket key pulled from a branch name for its note, e.g. `ABC-123` from
/// `feat/ABC-123-login`. A rule's `note_regex` replaces it for the sessions it places.
pub const DEFAULT_NOTE_REGEX: &str = r"[A-Z][A-Z0-9]+-\d+";

/// Branches that name no piece of work, so they give no note. `HEAD` is what git
/// reports for a detached HEAD.
const NO_NOTE_BRANCHES: &[&str] = &["main", "master", "develop", "HEAD"];

fn note_regex(pattern: &str) -> Option<Regex> {
    RegexBuilder::new(pattern)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .ok()
}

/// The note for work on `branch`: the first capture group of `re`, else its whole
/// match, else the whole branch name. `None` for main, master, develop and HEAD.
#[must_use]
pub fn branch_note(branch: &str, re: Option<&Regex>) -> Option<String> {
    let branch = branch.trim();
    if branch.is_empty() || NO_NOTE_BRANCHES.contains(&branch) {
        return None;
    }
    let found = re.and_then(|re| re.captures(branch)).and_then(|c| {
        c.get(1)
            .or_else(|| c.get(0))
            .map(|m| m.as_str().to_owned())
            .filter(|s| !s.is_empty())
    });
    Some(found.unwrap_or_else(|| branch.to_owned()))
}

/// Translate a path glob into an anchored regex. `*` and `?` stay inside one path
/// segment, `**` crosses segments, a leading `~` is `home`, and a match also covers
/// every subdirectory. `None` for an empty glob or `~` without a home.
#[must_use]
pub fn glob_regex(glob: &str, home: &str) -> Option<String> {
    let home = home.trim_end_matches('/');
    let expanded = if glob == "~" {
        home.to_owned()
    } else if let Some(rest) = glob.strip_prefix("~/") {
        if home.is_empty() {
            return None;
        }
        format!("{home}/{rest}")
    } else {
        glob.to_owned()
    };
    let body = expanded.trim_end_matches('/');
    if body.is_empty() {
        return None;
    }
    let mut re = String::from("^");
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                re.push_str(".*");
            }
            '*' => re.push_str("[^/]*"),
            '?' => re.push_str("[^/]"),
            c => re.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    re.push_str("(/.*)?$");
    Some(re)
}

/// A remote URL as `host/path`: scheme, user info and a trailing `.git` dropped, and
/// the SSH `host:path` form turned into `host/path`, so SSH and HTTPS remotes match
/// the same rule.
#[must_use]
pub fn normalize_remote(url: &str) -> String {
    let s = url.trim().trim_end_matches('/');
    let s = s.strip_suffix(".git").unwrap_or(s);
    let (rest, scp) = match s.find("://") {
        Some(i) => (&s[i + 3..], false),
        None => (s, true),
    };
    let slash = rest.find('/').unwrap_or(rest.len());
    let rest = match rest[..slash].rfind('@') {
        Some(i) => &rest[i + 1..],
        None => rest,
    };
    let slash = rest.find('/').unwrap_or(rest.len());
    match rest[..slash].find(':') {
        Some(i) if scp => format!("{}/{}", &rest[..i], &rest[i + 1..]),
        _ => rest.to_owned(),
    }
}

/// Translate a window glob (app class, domain) into an anchored regex: `*` is any run
/// of characters, `?` one character, no `~` expansion. `None` for an empty glob.
#[must_use]
pub fn window_glob_regex(glob: &str) -> Option<String> {
    if glob.is_empty() {
        return None;
    }
    let mut re = String::from("^");
    for c in glob.chars() {
        match c {
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            c => re.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    re.push('$');
    Some(re)
}

/// Instance key of a focused window (spec S6): its domain when it has one, else its
/// app class. A redacted window (no app) has none. Never built from a title.
#[must_use]
pub fn instance_key(app: Option<&str>, domain: Option<&str>) -> Option<InstanceKey> {
    let app = app.filter(|a| !a.is_empty())?;
    Some(match domain.filter(|d| !d.is_empty()) {
        Some(d) => InstanceKey::Domain(d.to_owned()),
        None => InstanceKey::App(app.to_owned()),
    })
}

/// `.` also matches a newline, so a title with an embedded newline cannot slip past.
fn ci_regex(src: &str) -> Option<Regex> {
    RegexBuilder::new(src)
        .case_insensitive(true)
        .dot_matches_new_line(true)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .ok()
}

/// Compile one pattern. `None` when it does not compile. For `app_title` this is the
/// app glob; the title regex compiles with [`compile_title`].
#[must_use]
pub fn compile(kind: RuleKind, pattern: &str, home: &str) -> Option<Regex> {
    let src = match kind {
        RuleKind::Cwd => glob_regex(pattern, home)?,
        RuleKind::GitRemote => glob_regex(&normalize_remote(pattern), "")?,
        RuleKind::TitleRegex | RuleKind::CalendarTitle => return ci_regex(pattern),
        RuleKind::App | RuleKind::AppTitle | RuleKind::Domain => {
            return ci_regex(&window_glob_regex(pattern)?);
        }
        RuleKind::Workspace if pattern.is_empty() => return None,
        RuleKind::Workspace => format!("^{}$", regex::escape(pattern)),
    };
    RegexBuilder::new(&src)
        .dot_matches_new_line(true)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .ok()
}

/// The case-insensitive title regex of an `app_title` rule.
#[must_use]
pub fn compile_title(pattern: &str) -> Option<Regex> {
    ci_regex(pattern)
}

/// Rank of a window kind in spec S2 order: higher is more specific.
fn window_rank(kind: RuleKind) -> u8 {
    match kind {
        RuleKind::AppTitle => 3,
        RuleKind::Domain => 2,
        RuleKind::App => 1,
        _ => 0,
    }
}

impl Matcher {
    /// Compile `rules`. Returns the matcher and how many rules failed to compile
    /// (skipped, never a crash).
    #[must_use]
    pub fn new(rules: Vec<Rule>, active: HashSet<i64>, home: &str) -> (Self, usize) {
        let mut skipped = 0;
        let mut skipped_redact = 0;
        let mut compiled = Vec::with_capacity(rules.len());
        let notes = rules
            .iter()
            .filter_map(|r| Some((r.id, note_regex(r.note_regex.as_deref()?)?)))
            .collect();
        for r in rules {
            let title = match (r.kind, r.title_regex.as_deref()) {
                (RuleKind::AppTitle, Some(t)) => compile_title(t).map(Some),
                (RuleKind::AppTitle, None) => None,
                _ => Some(None),
            };
            if let (Some(re), Some(title)) = (compile(r.kind, &r.pattern, home), title) {
                compiled.push((r, re, title));
            } else {
                skipped += 1;
                skipped_redact += usize::from(r.redact);
            }
        }
        (
            Self {
                rules: compiled,
                active,
                notes,
                default_note: note_regex(DEFAULT_NOTE_REGEX),
                skipped_redact,
            },
            skipped,
        )
    }

    /// How many redact rules did not compile. Ingest must not store text then: one of
    /// them might have redacted it.
    #[must_use]
    pub fn skipped_redact(&self) -> usize {
        self.skipped_redact
    }

    fn matching<'s>(&'s self, s: &'s Subject<'_>) -> impl Iterator<Item = &'s Rule> + 's {
        self.rules.iter().filter_map(move |(r, re, _)| {
            let text = match r.kind {
                RuleKind::Cwd => Some(s.cwd).filter(|c| !c.is_empty()).map(str::to_owned),
                RuleKind::GitRemote => s.git_remote.map(normalize_remote),
                RuleKind::TitleRegex => s.title.map(str::to_owned),
                RuleKind::CalendarTitle => s.calendar.map(str::to_owned),
                RuleKind::App | RuleKind::AppTitle | RuleKind::Domain | RuleKind::Workspace => None,
            };
            text.is_some_and(|t| re.is_match(&t)).then_some(r)
        })
    }

    /// Rules matching a focused window: the window kinds, plus `title_regex` on the
    /// window title when `with_title` (privacy only; it never assigns a window topic).
    fn matching_window<'s>(
        &'s self,
        s: &'s WindowSubject<'_>,
        with_title: bool,
    ) -> impl Iterator<Item = &'s Rule> + 's {
        let text = |t: Option<&'s str>| t.filter(|t| !t.is_empty());
        self.rules.iter().filter_map(move |(r, re, title)| {
            let hit = match r.kind {
                RuleKind::App => text(s.app).is_some_and(|a| re.is_match(a)),
                RuleKind::AppTitle => {
                    text(s.app).is_some_and(|a| re.is_match(a))
                        && text(s.title)
                            .is_some_and(|t| title.as_ref().is_some_and(|tr| tr.is_match(t)))
                }
                RuleKind::Domain => text(s.domain).is_some_and(|d| re.is_match(d)),
                RuleKind::Workspace => text(s.workspace).is_some_and(|w| re.is_match(w)),
                RuleKind::TitleRegex => with_title && text(s.title).is_some_and(|t| re.is_match(t)),
                RuleKind::Cwd | RuleKind::GitRemote | RuleKind::CalendarTitle => false,
            };
            hit.then_some(r)
        })
    }

    /// The topic rule for a window (spec S2): `app_title` > `domain` > `app` >
    /// `workspace`, then longer pattern, newer `confirmed_at`, higher id. A non-fallback
    /// hit beats every fallback one. Rules without an active topic are skipped.
    #[must_use]
    pub fn resolve_window(&self, s: &WindowSubject<'_>) -> Option<WindowHit> {
        self.matching_window(s, false)
            .filter_map(|r| Some((r, r.topic_id.filter(|t| self.active.contains(t))?)))
            .max_by_key(|(r, _)| {
                let len = r.pattern.chars().count()
                    + r.title_regex.as_deref().map_or(0, |t| t.chars().count());
                (!r.fallback, window_rank(r.kind), len, r.confirmed_at, r.id)
            })
            .map(|(r, topic_id)| WindowHit {
                rule_id: r.id,
                topic_id,
                fallback: r.fallback,
            })
    }

    /// The redact rule for a window, lowest id. `workspace` is not a privacy kind;
    /// `title_regex` rules apply to the window title.
    #[must_use]
    pub fn privacy_window(&self, s: &WindowSubject<'_>) -> Option<i64> {
        self.matching_window(s, true)
            .filter(|r| r.redact && r.kind != RuleKind::Workspace)
            .map(|r| r.id)
            .min()
    }

    /// The Blocked or Hobby (`non_work`) rule hitting this window, lowest id: it masks
    /// the foreground (spec S3).
    #[must_use]
    pub fn non_work_window(&self, s: &WindowSubject<'_>) -> Option<i64> {
        self.matching_window(s, true)
            .filter(|r| r.non_work)
            .map(|r| r.id)
            .min()
    }

    /// The topic rule for `s`: longest pattern, then most recently confirmed, then
    /// highest id. Rules without an active topic are skipped.
    #[must_use]
    pub fn resolve(&self, s: &Subject<'_>) -> Option<Hit> {
        self.matching(s)
            .filter_map(|r| {
                let t = r.topic_id.filter(|t| self.active.contains(t))?;
                Some((r, t))
            })
            .max_by_key(|(r, _)| (r.pattern.chars().count(), r.confirmed_at, r.id))
            .map(|(r, topic_id)| Hit {
                rule_id: r.id,
                topic_id,
            })
    }

    /// The redact rule for `s`, if any. Privacy never loses a tie: any matching
    /// `redact` rule applies, whatever its length or topic. Lowest id wins.
    #[must_use]
    pub fn privacy(&self, s: &Subject<'_>) -> Option<i64> {
        self.matching(s).filter(|r| r.redact).map(|r| r.id).min()
    }

    /// Note for work on `branch` in a session placed by `rule_id` (none: a manual pick
    /// or unsorted): that rule's `note_regex` when it has one, else the default.
    #[must_use]
    pub fn branch_note(&self, rule_id: Option<i64>, branch: &str) -> Option<String> {
        let re = rule_id
            .and_then(|id| self.notes.iter().find(|(r, _)| *r == id))
            .map(|(_, re)| re)
            .or(self.default_note.as_ref());
        branch_note(branch, re)
    }

    /// Whether rule `rule_id` is a Blocked or Hobby (`non_work`) rule: a redacted window
    /// keeps only this id, so its mask is looked up by id (spec S3).
    #[must_use]
    pub fn is_non_work(&self, rule_id: i64) -> bool {
        self.rules
            .iter()
            .any(|(r, _, _)| r.id == rule_id && r.non_work)
    }

    /// Whether rule `rule_id` is a fallback rule (spec S2).
    #[must_use]
    pub fn is_fallback(&self, rule_id: i64) -> bool {
        self.rules
            .iter()
            .any(|(r, _, _)| r.id == rule_id && r.fallback)
    }

    /// Active topic of one redact rule; `None` for any other rule, so a stale id
    /// never pulls a private session onto an unrelated topic.
    #[must_use]
    pub fn topic_of(&self, rule_id: i64) -> Option<i64> {
        self.rules
            .iter()
            .find(|(r, _, _)| r.id == rule_id && r.redact)
            .and_then(|(r, _, _)| r.topic_id)
            .filter(|t| self.active.contains(t))
    }
}

/// Lines starting with this are error notes from the last save; dropped on read.
pub const ERROR_PREFIX: &str = "# error: ";

const HEADER: &str = "\
# lazytrack rules. Save to apply, quit without saving to cancel.
#
# [[rule]]
# kind = \"cwd\"          # cwd | git_remote | title_regex | app | app_title | domain | workspace | calendar_title
# pattern = \"~/code/acme-*\"
# topic = \"Acme\"        # a topic name, created when new; optional
# redact = true         # keep duration, drop title and directory
# non_work = true       # never exported
# note_regex = \"(\\d+)\"  # branch note: first group or match; default a ticket key
# fallback = true       # window rule: a context hint or neighbouring work wins
#
# cwd and git_remote take globs: * and ? stay inside one directory, ** crosses
# directories, ~ is your home, and a match covers every subdirectory.
# git_remote matches host/path, e.g. \"github.com/acme/*\", for SSH and HTTPS.
# title_regex is a case-insensitive regex on the session title.
# app matches the window class and domain the web-app domain, as case-insensitive
# globs (* is anything, ? one character). app_title takes an app glob as pattern plus
# title_regex = \"...\", a case-insensitive regex on the window title. workspace is an
# exact workspace name. app_title beats domain beats app beats workspace.
# Longer patterns win; delete a [[rule]] block to delete the rule.

";

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    rule: Vec<RuleDoc>,
}

fn kind_rank(kind: &str) -> usize {
    RuleKind::ALL
        .iter()
        .position(|k| k.as_str() == kind)
        .unwrap_or(RuleKind::ALL.len())
}

/// The rules file: a header comment and one `[[rule]]` per rule, ordered by kind,
/// pattern, id.
#[must_use]
pub fn to_toml(docs: &[RuleDoc]) -> String {
    let mut rule = docs.to_vec();
    rule.sort_by(|a, b| {
        (kind_rank(&a.kind), &a.pattern, a.id).cmp(&(kind_rank(&b.kind), &b.pattern, b.id))
    });
    let body = if rule.is_empty() {
        String::new()
    } else {
        toml::to_string(&File { rule }).unwrap_or_default()
    };
    format!("{HEADER}{body}")
}

/// Drop error notes added by the last failed save.
#[must_use]
pub fn strip_errors(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for l in text.lines().filter(|l| !l.starts_with(ERROR_PREFIX)) {
        out.push_str(l);
        out.push('\n');
    }
    out
}

/// Prepend error notes to the user's text.
#[must_use]
pub fn with_errors(text: &str, errors: &[RuleError]) -> String {
    let mut out = String::new();
    for e in errors {
        out.push_str(ERROR_PREFIX);
        out.push_str(&e.to_string());
        out.push('\n');
    }
    out.push_str(&strip_errors(text));
    out
}

/// What `rules edit` does with the text the editor left behind.
#[derive(Debug, PartialEq, Eq)]
pub enum EditOutcome {
    /// Same as the stored rules: nothing to do.
    Unchanged,
    /// Left unchanged after an error round: the user gave up.
    Discarded,
    /// Changed: validate it.
    Check,
}

/// `shown` is what lazytrack wrote to the file this round; `errored` is whether
/// `shown` carries error notes from a failed round. Reverting to the stored rules
/// after an error round is `Unchanged`, not `Discarded`.
#[must_use]
pub fn edit_outcome(edited: &str, shown: &str, original: &str, errored: bool) -> EditOutcome {
    if strip_errors(edited) == strip_errors(original) {
        EditOutcome::Unchanged
    } else if errored && edited == shown {
        EditOutcome::Discarded
    } else {
        EditOutcome::Check
    }
}

fn err(rule: usize, message: String) -> RuleError {
    RuleError {
        rule: Some(rule),
        message,
    }
}

/// Parse and validate an edited rules file. `topics` are `(id, name)` of every topic;
/// `known_ids` are ids of stored rules. Topic names are matched case-insensitively and
/// returned in their stored spelling; an unknown name is kept trimmed in the user's
/// spelling and created on apply (see [`new_topics`]).
pub fn parse_rules(
    text: &str,
    topics: &[(i64, String)],
    known_ids: &[i64],
) -> Result<Vec<RuleDoc>, Vec<RuleError>> {
    let file: File = toml::from_str(&strip_errors(text)).map_err(|e| {
        vec![RuleError {
            rule: None,
            message: format!("not a valid rules file: {}", e.message()),
        }]
    })?;
    let mut errors = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen: HashMap<(RuleKind, String, Option<String>), usize> = HashMap::new();
    let mut out = Vec::with_capacity(file.rule.len());
    for (i, mut d) in file.rule.into_iter().enumerate() {
        let n = i + 1;
        if let Some(id) = d.id {
            if !known_ids.contains(&id) {
                errors.push(err(
                    n,
                    format!("unknown id {id}; remove it to add a new rule"),
                ));
            } else if !seen_ids.insert(id) {
                errors.push(err(n, format!("id {id} is used twice")));
            }
        }
        let Some(kind) = RuleKind::parse(&d.kind) else {
            errors.push(err(
                n,
                "kind must be cwd, git_remote, title_regex, app, app_title, domain, workspace \
                 or calendar_title"
                    .to_owned(),
            ));
            continue;
        };
        if d.pattern.trim().is_empty() {
            errors.push(err(n, "pattern is empty".to_owned()));
            continue;
        }
        // Validate with a placeholder home; `~` must still translate.
        if compile(kind, &d.pattern, "/home").is_none() {
            let what = if matches!(kind, RuleKind::TitleRegex | RuleKind::CalendarTitle) {
                "pattern is not a valid regex"
            } else {
                "pattern is not a valid glob"
            };
            errors.push(err(n, what.to_owned()));
        }
        if let Some(t) = &d.title_regex
            && t.trim().is_empty()
        {
            d.title_regex = None;
        }
        match (kind, &d.title_regex) {
            (RuleKind::AppTitle, None) => {
                errors.push(err(n, "app_title needs title_regex".to_owned()));
            }
            (RuleKind::AppTitle, Some(t)) if compile_title(t).is_none() => {
                errors.push(err(n, "title_regex is not a valid regex".to_owned()));
            }
            (RuleKind::AppTitle, Some(_)) | (_, None) => {}
            (_, Some(_)) => errors.push(err(n, "title_regex is only for app_title".to_owned())),
        }
        if d.fallback && !kind.is_window() {
            errors.push(err(n, "fallback is only for window kinds".to_owned()));
        }
        if let Some(re) = &d.note_regex {
            if re.trim().is_empty() {
                d.note_regex = None;
            } else if note_regex(re).is_none() {
                errors.push(err(n, "note_regex is not a valid regex".to_owned()));
            }
        }
        let key = (kind, d.pattern.clone(), d.title_regex.clone());
        match seen.get(&key) {
            Some(first) => errors.push(err(n, format!("same kind and pattern as rule {first}"))),
            None => {
                seen.insert(key, n);
            }
        }
        if let Some(name) = &d.topic
            && name.trim().is_empty()
        {
            errors.push(err(
                n,
                "topic is empty; remove the line for no topic".to_owned(),
            ));
        } else if let Some(name) = &d.topic {
            let lower = crate::core::fold_name(name.trim());
            d.topic = Some(
                topics
                    .iter()
                    .find(|(_, t)| crate::core::fold_name(t) == lower)
                    .map_or_else(|| name.trim().to_owned(), |(_, t)| t.clone()),
            );
        }
        out.push(d);
    }
    if errors.is_empty() {
        Ok(out)
    } else {
        Err(errors)
    }
}

/// Topic names in `docs` that no topic in `topics` has (compared with
/// [`fold_name`](crate::core::fold_name)), once each in file order, first spelling wins.
#[must_use]
pub fn new_topics(docs: &[RuleDoc], topics: &[(i64, String)]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in docs.iter().filter_map(|d| d.topic.as_deref()) {
        let lower = crate::core::fold_name(name);
        let known = topics
            .iter()
            .any(|(_, t)| crate::core::fold_name(t) == lower)
            || out.iter().any(|t| crate::core::fold_name(t) == lower);
        if !known {
            out.push(name.to_owned());
        }
    }
    out
}

/// Added (no id), changed (id with other fields) and removed (id gone) rules.
#[must_use]
pub fn diff(old: &[RuleDoc], new: &[RuleDoc]) -> Diff {
    let mut d = Diff::default();
    for n in new {
        match n.id.and_then(|id| old.iter().find(|o| o.id == Some(id))) {
            None => d.added.push(n.clone()),
            Some(o) if o != n => d.changed.push(n.clone()),
            Some(_) => {}
        }
    }
    d.removed = old
        .iter()
        .filter_map(|o| o.id)
        .filter(|id| !new.iter().any(|n| n.id == Some(*id)))
        .collect();
    d
}

/// Whether applying `d` makes past events private: a new redact rule, or a redact rule
/// whose kind or pattern changed or that just became redacting.
#[must_use]
pub fn needs_scrub(old: &[RuleDoc], d: &Diff) -> bool {
    d.added.iter().any(|n| n.redact)
        || d.changed.iter().any(|n| {
            n.redact
                && old.iter().find(|o| o.id == n.id).is_none_or(|o| {
                    !o.redact
                        || o.kind != n.kind
                        || o.pattern != n.pattern
                        || o.title_regex != n.title_regex
                })
        })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const HOME: &str = "/home/u";

    fn rule(id: i64, kind: RuleKind, pattern: &str, topic: Option<i64>) -> Rule {
        Rule {
            id,
            kind,
            pattern: pattern.to_owned(),
            topic_id: topic,
            redact: false,
            non_work: false,
            confirmed_at: 0,
            note_regex: None,
            fallback: false,
            hidden: false,
            title_regex: None,
        }
    }

    fn matcher(rules: Vec<Rule>, active: &[i64]) -> Matcher {
        let (m, skipped) = Matcher::new(rules, active.iter().copied().collect(), HOME);
        assert_eq!(skipped, 0);
        m
    }

    fn cwd(c: &str) -> Subject<'_> {
        Subject {
            cwd: c,
            ..Subject::default()
        }
    }

    fn hit(m: &Matcher, s: &Subject<'_>) -> Option<i64> {
        m.resolve(s).map(|h| h.rule_id)
    }

    #[test]
    fn title_regex_matches_across_a_newline() {
        let re = compile(RuleKind::TitleRegex, "secret.*bank", "/h").unwrap();
        assert!(re.is_match("secret\nbank"));
        assert!(
            compile_title("secret.*bank")
                .unwrap()
                .is_match("secret\nbank")
        );
    }

    #[test]
    fn edit_outcome_cases() {
        let orig = "a\n";
        let bad = with_errors("b\n", &[err(1, "x".to_owned())]);
        assert_eq!(
            edit_outcome(orig, orig, orig, false),
            EditOutcome::Unchanged
        );
        assert_eq!(edit_outcome("b\n", orig, orig, false), EditOutcome::Check);
        // issue #7: reopened with errors, quit without changes
        assert_eq!(edit_outcome(&bad, &bad, orig, true), EditOutcome::Discarded);
        // edited after the error round
        assert_eq!(edit_outcome("c\n", &bad, orig, true), EditOutcome::Check);
        // reverted to stored rules after the error round
        assert_eq!(
            edit_outcome(&with_errors(orig, &[]), &bad, orig, true),
            EditOutcome::Unchanged
        );
    }

    #[test]
    fn cwd_glob_segments_home_and_subdirs() {
        let m = matcher(vec![rule(1, RuleKind::Cwd, "~/code/acme-*", Some(1))], &[1]);
        assert_eq!(hit(&m, &cwd("/home/u/code/acme-api")), Some(1));
        assert_eq!(hit(&m, &cwd("/home/u/code/acme-api/src/x")), Some(1));
        assert_eq!(hit(&m, &cwd("/home/u/code/acme")), None);
        assert_eq!(hit(&m, &cwd("/home/u/code/other/acme-x")), None);
        let deep = matcher(vec![rule(2, RuleKind::Cwd, "/w/**/x?.d", Some(1))], &[1]);
        assert_eq!(hit(&deep, &cwd("/w/a/b/x1.d")), Some(2));
        assert_eq!(hit(&deep, &cwd("/w/a/b/x1+d")), None, "dot is literal");
        assert_eq!(
            hit(&deep, &cwd("/w/a/b/x/1.d")),
            None,
            "? stays in a segment"
        );
    }

    #[test]
    fn remote_normalized_for_ssh_and_https() {
        for url in [
            "git@github.com:acme/api.git",
            "https://user:pw@github.com/acme/api",
            "ssh://git@github.com/acme/api.git/",
        ] {
            assert_eq!(normalize_remote(url), "github.com/acme/api", "{url}");
        }
        let m = matcher(
            vec![rule(1, RuleKind::GitRemote, "github.com/acme/*", Some(1))],
            &[1],
        );
        let s = Subject {
            git_remote: Some("git@github.com:acme/api.git"),
            ..Subject::default()
        };
        assert_eq!(hit(&m, &s), Some(1));
    }

    #[test]
    fn resolution_longest_then_newest_then_inactive_skipped() {
        let mut a = rule(1, RuleKind::Cwd, "~/code/*", Some(1));
        let b = rule(2, RuleKind::Cwd, "~/code/acme-*", Some(2));
        let m = matcher(vec![a.clone(), b.clone()], &[1, 2]);
        assert_eq!(
            hit(&m, &cwd("/home/u/code/acme-api")),
            Some(2),
            "longer wins"
        );
        // Equal length: the more recently confirmed wins.
        a.pattern = "~/code/acme?*".to_owned();
        a.confirmed_at = 5;
        let m = matcher(vec![a.clone(), b.clone()], &[1, 2]);
        assert_eq!(hit(&m, &cwd("/home/u/code/acme-api")), Some(1));
        a.confirmed_at = -5;
        let m = matcher(vec![a, b.clone()], &[1, 2]);
        assert_eq!(hit(&m, &cwd("/home/u/code/acme-api")), Some(2));
        // The longer rule points at an inactive topic: the next rule is used.
        let m = matcher(vec![rule(1, RuleKind::Cwd, "~/code/*", Some(1)), b], &[1]);
        assert_eq!(
            m.resolve(&cwd("/home/u/code/acme-api")).unwrap().topic_id,
            1
        );
    }

    #[test]
    fn title_regex_case_insensitive() {
        let m = matcher(
            vec![rule(1, RuleKind::TitleRegex, "invoice|bill", Some(1))],
            &[1],
        );
        let s = Subject {
            title: Some("Fix INVOICE export"),
            ..Subject::default()
        };
        assert_eq!(hit(&m, &s), Some(1));
    }

    #[test]
    fn calendar_title_rule_matches_only_calendar_subject() {
        let m = matcher(
            vec![
                rule(1, RuleKind::TitleRegex, "standup", Some(1)),
                rule(2, RuleKind::CalendarTitle, "standup", Some(2)),
            ],
            &[1, 2],
        );
        let meeting = Subject {
            calendar: Some("Daily STANDUP"),
            ..Subject::default()
        };
        let session = Subject {
            title: Some("Daily STANDUP"),
            ..Subject::default()
        };
        assert_eq!(hit(&m, &meeting), Some(2));
        assert_eq!(hit(&m, &session), Some(1));
        let window = WindowSubject {
            app: Some("standup"),
            title: Some("standup"),
            domain: Some("standup"),
            workspace: Some("standup"),
        };
        assert_eq!(m.resolve_window(&window), None);
        let mut red = rule(3, RuleKind::CalendarTitle, "standup", None);
        red.redact = true;
        red.non_work = true;
        let m = matcher(vec![red], &[]);
        assert_eq!(m.privacy_window(&window), None);
        assert_eq!(m.non_work_window(&window), None);
        assert_eq!(m.privacy(&session), None);
        assert_eq!(m.privacy(&meeting), Some(3));
    }

    #[test]
    fn privacy_wins_over_longer_topic_rule_and_needs_no_topic() {
        let mut red = rule(9, RuleKind::Cwd, "~/p", None);
        red.redact = true;
        let m = matcher(
            vec![red, rule(1, RuleKind::Cwd, "~/p/very-long-name", Some(1))],
            &[1],
        );
        let s = cwd("/home/u/p/very-long-name");
        assert_eq!(m.privacy(&s), Some(9));
        assert_eq!(hit(&m, &s), Some(1));
        assert_eq!(m.privacy(&cwd("/home/u/q")), None);
        let mut by_title = rule(3, RuleKind::TitleRegex, "secret", None);
        by_title.redact = true;
        let m = matcher(vec![by_title], &[]);
        let s = Subject {
            title: Some("my SECRET plan"),
            ..Subject::default()
        };
        assert_eq!(m.privacy(&s), Some(3));
    }

    #[test]
    fn topic_of_only_answers_for_redact_rules() {
        let mut red = rule(9, RuleKind::Cwd, "~/p", Some(1));
        red.redact = true;
        let m = matcher(vec![red, rule(3, RuleKind::Cwd, "~/q", Some(1))], &[1]);
        assert_eq!(m.topic_of(9), Some(1));
        assert_eq!(m.topic_of(3), None);
    }

    fn doc(id: Option<i64>, kind: &str, pattern: &str) -> RuleDoc {
        RuleDoc {
            id,
            kind: kind.to_owned(),
            pattern: pattern.to_owned(),
            topic: None,
            redact: false,
            non_work: false,
            note_regex: None,
            title_regex: None,
            fallback: false,
        }
    }

    fn topics() -> Vec<(i64, String)> {
        vec![(1, "Acme".to_owned()), (2, "Ünï \"q\"".to_owned())]
    }

    #[test]
    fn toml_round_trip_every_kind_flag_and_escape() {
        let mut docs = vec![
            doc(Some(3), "title_regex", r#"(?-i)^Fix "x" \d+ #1 'q'$"#),
            doc(Some(1), "cwd", "~/code/ünï-*"),
            doc(Some(2), "git_remote", "github.com/acme/*"),
            doc(Some(4), "cwd", r"/w/a\b[1]"),
        ];
        docs[0].redact = true;
        docs[1].topic = Some("Ünï \"q\"".to_owned());
        docs[1].non_work = true;
        docs[2].topic = Some("Acme".to_owned());
        docs[2].redact = true;
        docs[2].non_work = true;
        let text = to_toml(&docs);
        assert_eq!(
            text,
            to_toml(&[
                docs[3].clone(),
                docs[0].clone(),
                docs[2].clone(),
                docs[1].clone()
            ]),
            "order is stable"
        );
        let back = parse_rules(&text, &topics(), &[1, 2, 3, 4]).unwrap();
        let order = |d: &[RuleDoc]| d.iter().map(|d| d.id).collect::<Vec<_>>();
        assert_eq!(order(&back), [Some(4), Some(1), Some(2), Some(3)]);
        let mut want = docs.clone();
        want.sort_by_key(|d| back.iter().position(|b| b.id == d.id));
        assert_eq!(back, want);
        // Error notes from a failed save are ignored on the next read.
        let noted = with_errors(&text, &[err(1, "x".to_owned())]);
        assert_eq!(parse_rules(&noted, &topics(), &[1, 2, 3, 4]).unwrap(), back);
    }

    #[test]
    fn branch_note_key_then_branch_then_none_for_trunks() {
        let def = note_regex(DEFAULT_NOTE_REGEX);
        let n = |b: &str| branch_note(b, def.as_ref());
        assert_eq!(n("feat/ABC-123-login").as_deref(), Some("ABC-123"));
        assert_eq!(n("fix-typo").as_deref(), Some("fix-typo"));
        for trunk in ["main", "master", "develop", "HEAD"] {
            assert_eq!(n(trunk), None, "{trunk}");
        }
        let mut r = rule(4, RuleKind::Cwd, "/w", Some(1));
        r.note_regex = Some(r"issue-(\d+)".to_owned());
        let m = matcher(vec![r], &[1]);
        assert_eq!(m.branch_note(Some(4), "issue-77-x").as_deref(), Some("77"));
        assert_eq!(
            m.branch_note(None, "AB-1-issue-77").as_deref(),
            Some("AB-1")
        );
    }

    #[test]
    fn unknown_topic_is_kept_and_listed() {
        let text = "[[rule]]\nkind = \"cwd\"\npattern = \"/x\"\ntopic = \" Foo \"\n\
                    [[rule]]\nkind = \"cwd\"\npattern = \"/y\"\ntopic = \"foo\"\n\
                    [[rule]]\nkind = \"cwd\"\npattern = \"/z\"\ntopic = \"ACME\"";
        let docs = parse_rules(text, &topics(), &[7]).unwrap();
        assert_eq!(docs[0].topic.as_deref(), Some("Foo"));
        assert_eq!(docs[2].topic.as_deref(), Some("Acme"));
        assert_eq!(new_topics(&docs, &topics()), vec!["Foo".to_owned()]);
    }

    #[test]
    fn validation_errors() {
        let bad = |text: &str| parse_rules(text, &topics(), &[7]).unwrap_err();
        let one = |text: &str| {
            bad(text)
                .into_iter()
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
                .join("|")
        };
        assert!(one("[[rule]]\nkind = \"title_regex\"\npattern = \"(\"").contains("regex"));
        assert!(one("[[rule]]\nkind = \"window\"\npattern = \"x\"").contains("kind"));
        assert!(
            one("[[rule]]\nkind = \"cwd\"\npattern = \"/x\"\ntopic = \"  \"")
                .contains("topic is empty")
        );
        assert!(one("[[rule]]\nkind = \"cwd\"\npattern = \"/x\"\n[[rule]]\nkind = \"cwd\"\npattern = \"/x\"").contains("rule 2: same kind"));
        assert!(one("[[rule]]\nid = 8\nkind = \"cwd\"\npattern = \"/x\"").contains("unknown id 8"));
        assert!(
            one("[[rule]]\nkind = \"cwd\"\npattern = \"/x\"\ncolour = 1")
                .contains("not a valid rules file")
        );
        assert!(
            one("[[rule]]\nkind = \"cwd\"\npattern = \"/x\"\nnote_regex = \"(\"")
                .contains("note_regex")
        );
        let ok = parse_rules(
            "[[rule]]\nkind = \"cwd\"\npattern = \"/x\"\ntopic = \"acme\"",
            &topics(),
            &[],
        )
        .unwrap();
        assert_eq!(ok[0].topic.as_deref(), Some("Acme"));
    }

    #[test]
    fn diff_by_id_and_scrub_need() {
        let old = vec![
            doc(Some(1), "cwd", "/a"),
            doc(Some(2), "cwd", "/b"),
            doc(Some(3), "cwd", "/c"),
        ];
        let mut changed = doc(Some(2), "cwd", "/b");
        changed.redact = true;
        let new = vec![
            doc(Some(1), "cwd", "/a"),
            changed.clone(),
            doc(None, "cwd", "/d"),
        ];
        let d = diff(&old, &new);
        assert_eq!(d.added, [doc(None, "cwd", "/d")]);
        assert_eq!(d.changed, [changed]);
        assert_eq!(d.removed, [3]);
        assert!(needs_scrub(&old, &d));
        let d = diff(&old, &[doc(Some(1), "cwd", "/a2")]);
        assert!(!needs_scrub(&old, &d));
    }

    fn wrule(id: i64, kind: RuleKind, pattern: &str, topic: i64) -> Rule {
        rule(id, kind, pattern, Some(topic))
    }

    fn app_title(id: i64, app: &str, title: &str, topic: i64) -> Rule {
        let mut r = wrule(id, RuleKind::AppTitle, app, topic);
        r.title_regex = Some(title.to_owned());
        r
    }

    fn win<'a>(app: &'a str, title: &'a str, domain: Option<&'a str>) -> WindowSubject<'a> {
        WindowSubject {
            app: Some(app),
            title: Some(title),
            domain,
            workspace: Some("2"),
        }
    }

    fn whit(m: &Matcher, s: &WindowSubject<'_>) -> Option<i64> {
        m.resolve_window(s).map(|h| h.rule_id)
    }

    #[test]
    fn window_priority_table() {
        let s = win("firefox", "Linear - Issue", Some("x.linear.app"));
        let ws = wrule(1, RuleKind::Workspace, "2", 1);
        let app = wrule(2, RuleKind::App, "firefox", 1);
        let dom = wrule(3, RuleKind::Domain, "*.linear.app", 1);
        let at = app_title(4, "fire*", "linear", 1);
        let long_app = wrule(5, RuleKind::App, "firefo*", 1);
        let mut new_app = wrule(6, RuleKind::App, "firef?x", 1);
        new_app.confirmed_at = 9;
        let same_app = wrule(7, RuleKind::App, "f?refox", 1);
        let rows: Vec<(Vec<Rule>, i64)> = vec![
            (vec![ws.clone()], 1),
            (vec![ws.clone(), app.clone()], 2),
            (vec![ws.clone(), app.clone(), dom.clone()], 3),
            (vec![ws.clone(), app.clone(), dom.clone(), at.clone()], 4),
            (vec![at.clone(), dom.clone()], 4),
            (vec![dom.clone(), app.clone()], 3),
            (vec![wrule(8, RuleKind::App, "fi*", 1), long_app.clone()], 5),
            (vec![long_app.clone(), new_app.clone()], 6),
            (vec![new_app.clone(), same_app.clone()], 6),
            (vec![app.clone(), same_app.clone()], 7),
        ];
        for (i, (rules, want)) in rows.into_iter().enumerate() {
            let m = matcher(rules, &[1]);
            assert_eq!(whit(&m, &s), Some(want), "row {i}");
        }
    }

    #[test]
    fn non_fallback_hit_preferred() {
        let s = win("Slack", "general", None);
        let mut fb = app_title(1, "slack", "gen", 1);
        fb.fallback = true;
        let ws = wrule(2, RuleKind::Workspace, "2", 2);
        let m = matcher(vec![fb.clone(), ws], &[1, 2]);
        let h = m.resolve_window(&s).unwrap();
        assert_eq!((h.rule_id, h.topic_id, h.fallback), (2, 2, false));
        let m = matcher(vec![fb], &[1]);
        let h = m.resolve_window(&s).unwrap();
        assert_eq!((h.rule_id, h.fallback), (1, true));
    }

    #[test]
    fn empty_app_matches_nothing() {
        let m = matcher(vec![wrule(1, RuleKind::App, "*", 1)], &[1]);
        for app in [None, Some("")] {
            let s = WindowSubject {
                app,
                title: Some("t"),
                domain: None,
                workspace: None,
            };
            assert_eq!(whit(&m, &s), None, "{app:?}");
        }
        assert_eq!(whit(&m, &win("Kitty", "t", None)), Some(1));
        let ws = matcher(vec![wrule(1, RuleKind::Workspace, "2", 1)], &[1]);
        let s = WindowSubject {
            workspace: Some("22"),
            ..win("a", "t", None)
        };
        assert_eq!(whit(&ws, &s), None, "workspace is exact");
    }

    #[test]
    fn domain_rule_matches_subject_domain() {
        let m = matcher(vec![wrule(1, RuleKind::Domain, "*.linear.app", 1)], &[1]);
        assert_eq!(whit(&m, &win("webapp", "t", Some("x.linear.app"))), Some(1));
        assert_eq!(whit(&m, &win("x.linear.app", "x.linear.app", None)), None);
    }

    #[test]
    fn window_privacy_and_non_work() {
        let mut red = wrule(5, RuleKind::App, "keepass*", 1);
        red.redact = true;
        let mut hobby = wrule(6, RuleKind::Domain, "youtube.com", 1);
        hobby.non_work = true;
        let mut ws = wrule(7, RuleKind::Workspace, "2", 1);
        ws.redact = true;
        let m = matcher(vec![red, hobby, ws], &[1]);
        assert_eq!(m.privacy_window(&win("KeePassXC", "db", None)), Some(5));
        assert_eq!(
            m.privacy_window(&win("kitty", "db", None)),
            None,
            "workspace is not private"
        );
        assert!(
            m.non_work_window(&win("webapp", "v", Some("youtube.com")))
                .is_some()
        );
        assert_eq!(m.non_work_window(&win("kitty", "v", None)), None);
    }

    #[test]
    fn rules_edit_roundtrip_window_kinds() {
        let mut a = doc(Some(1), "app_title", "slack");
        a.title_regex = Some("secret-(\\d+)".to_owned());
        a.fallback = true;
        let docs = vec![
            a,
            doc(Some(2), "app", "Kitty"),
            doc(Some(3), "domain", "*.linear.app"),
            doc(Some(4), "workspace", "2"),
        ];
        let back = parse_rules(&to_toml(&docs), &topics(), &[1, 2, 3, 4]).unwrap();
        assert_eq!(back.len(), 4);
        assert!(back.contains(&docs[0]));
        let e = parse_rules(
            "[[rule]]\nkind = \"app_title\"\npattern = \"zzapp\"",
            &topics(),
            &[],
        )
        .unwrap_err();
        let msg = e[0].to_string();
        assert!(msg.contains("title_regex"), "{msg}");
        assert!(!msg.contains("zzapp"));
        let e = parse_rules(
            "[[rule]]\nkind = \"app_title\"\npattern = \"a\"\ntitle_regex = \"(zz\"",
            &topics(),
            &[],
        )
        .unwrap_err();
        assert!(!e[0].to_string().contains("(zz"));
    }

    #[test]
    fn instance_key_prefers_domain_and_skips_redacted() {
        let k = instance_key(Some("chromium"), Some("mail.example")).unwrap();
        assert_eq!(k.as_str(), "domain:mail.example");
        assert_eq!(k.rule(), (RuleKind::Domain, "mail.example"));
        let k = instance_key(Some("kitty"), None).unwrap();
        assert_eq!(k.as_str(), "app:kitty");
        assert_eq!(InstanceKey::parse("app:kitty"), Some(k));
        assert_eq!(instance_key(None, Some("x.example")), None);
        assert_eq!(instance_key(Some(""), None), None);
        assert_eq!(InstanceKey::parse("title:x"), None);
        assert_eq!(InstanceKey::parse("app:"), None);
    }
}
