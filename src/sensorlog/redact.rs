//! `sensors/redact.toml` (contract S6): the window redact rules lazytrack exports for
//! sensors, and the sensor-side [`Redactor`] that fails closed on anything it cannot use.

use std::os::unix::fs::MetadataExt;
use std::path::Path;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use super::CONTRACT;

/// File name inside the sensors dir (not inside one sensor's dir).
pub const REDACT_FILE: &str = "redact.toml";

/// Same cap as `matching` uses for rule patterns.
const REGEX_SIZE_LIMIT: usize = 1 << 20;

/// Rule kinds a sensor applies. A kind not listed here makes the whole file unusable,
/// so an older sensor fails closed on a newer file instead of skipping a rule.
const TITLE_REGEX: &str = "title_regex";
const APP: &str = "app";
const APP_TITLE: &str = "app_title";
const DOMAIN: &str = "domain";

/// One exported redact rule. An unknown field fails the whole file closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedactRule {
    pub id: i64,
    pub kind: String,
    pub pattern: String,
    /// Title regex of an `app_title` rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_regex: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RedactFile {
    contract: u32,
    #[serde(default)]
    rule: Vec<RedactRule>,
}

/// The `redact.toml` text for `rules`; lazytrack writes it with `write_atomic`.
#[must_use]
pub fn encode_redact(rules: &[RedactRule]) -> String {
    let file = RedactFile {
        contract: CONTRACT,
        rule: rules.to_vec(),
    };
    // Plain strings and integers always serialize; an empty file fails closed.
    toml::to_string(&file).unwrap_or_default()
}

/// What a window rule can look at.
#[derive(Debug, Clone, Copy)]
pub struct WindowSubject<'a> {
    pub app: &'a str,
    pub title: &'a str,
    pub domain: Option<&'a str>,
}

/// What a compiled rule looks at.
#[derive(Debug)]
enum Target {
    Title(Regex),
    App(Regex),
    AppTitle(Regex, Regex),
    Domain(Regex),
}

impl Target {
    fn is_match(&self, s: &WindowSubject<'_>) -> bool {
        let app = || Some(s.app).filter(|a| !a.is_empty());
        let title = || Some(s.title).filter(|t| !t.is_empty());
        match self {
            Target::Title(re) => title().is_some_and(|t| re.is_match(t)),
            Target::App(re) => app().is_some_and(|a| re.is_match(a)),
            Target::AppTitle(a, t) => {
                app().is_some_and(|x| a.is_match(x)) && title().is_some_and(|x| t.is_match(x))
            }
            Target::Domain(re) => s
                .domain
                .filter(|d| !d.is_empty())
                .is_some_and(|d| re.is_match(d)),
        }
    }
}

#[derive(Debug)]
enum Rules {
    /// No usable file: everything is redacted under rule 0.
    FailClosed,
    Rules(Vec<(i64, Target)>),
}

/// Compiled rules of `redact.toml`, reloaded when the file's identity changes.
#[derive(Debug)]
pub struct Redactor {
    rules: Rules,
    /// `(inode, mtime s, mtime ns, len)` of the file last loaded; `None` = missing.
    stamp: Option<(u64, i64, i64, u64)>,
}

fn stamp(path: &Path) -> Option<(u64, i64, i64, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.ino(), m.mtime(), m.mtime_nsec(), m.len()))
}

// As `matching::logic::compile`; duplicated, not imported, so the contract stays free
// of crate code.
fn regex(src: &str) -> Option<Regex> {
    RegexBuilder::new(src)
        .case_insensitive(true)
        .dot_matches_new_line(true)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .ok()
}

/// A window glob (app class, domain): `*` any run, `?` one character, anchored.
fn glob(pattern: &str) -> Option<Regex> {
    if pattern.is_empty() {
        return None;
    }
    let mut re = String::from("^");
    for c in pattern.chars() {
        match c {
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            c => re.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    re.push('$');
    regex(&re)
}

fn compile(text: &str) -> Option<Vec<(i64, Target)>> {
    let file: RedactFile = toml::from_str(text).ok()?;
    if file.contract != CONTRACT {
        return None;
    }
    file.rule
        .iter()
        .map(|r| {
            let target = match r.kind.as_str() {
                TITLE_REGEX => Target::Title(regex(&r.pattern)?),
                APP => Target::App(glob(&r.pattern)?),
                APP_TITLE => Target::AppTitle(glob(&r.pattern)?, regex(r.title_regex.as_deref()?)?),
                DOMAIN => Target::Domain(glob(&r.pattern)?),
                _ => return None,
            };
            Some((r.id, target))
        })
        .collect()
}

impl Redactor {
    /// Load `path`. Never fails: a missing, unreadable or invalid file, an unknown
    /// `contract` or `kind`, or a pattern that does not compile gives a fail-closed
    /// redactor.
    #[must_use]
    pub fn load(path: &Path) -> Redactor {
        let stamp = stamp(path);
        let rules = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| compile(&t))
            .map_or(Rules::FailClosed, Rules::Rules);
        Redactor { rules, stamp }
    }

    /// Reload when the file was replaced, changed or removed; a stat only otherwise.
    pub fn reload_if_changed(&mut self, path: &Path) {
        if stamp(path) != self.stamp {
            *self = Redactor::load(path);
        }
    }

    /// The rule that makes this window private; `Some(0)` when failing closed.
    #[must_use]
    pub fn check(&self, s: &WindowSubject<'_>) -> Option<i64> {
        match &self.rules {
            Rules::FailClosed => Some(0),
            Rules::Rules(rules) => rules.iter().find(|(_, t)| t.is_match(s)).map(|(id, _)| *id),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lt-redact-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join(REDACT_FILE)
    }

    fn subject(title: &str) -> WindowSubject<'_> {
        WindowSubject {
            app: "firefox",
            title,
            domain: None,
        }
    }

    fn rule(id: i64, pattern: &str) -> RedactRule {
        kind_rule(id, "title_regex", pattern)
    }

    fn kind_rule(id: i64, kind: &str, pattern: &str) -> RedactRule {
        RedactRule {
            id,
            kind: kind.to_owned(),
            pattern: pattern.to_owned(),
            title_regex: None,
        }
    }

    /// Replace the file with a new inode, as `write_atomic` does.
    fn replace(path: &Path, text: &str) {
        let tmp = path.with_extension("new");
        std::fs::write(&tmp, text).unwrap();
        std::fs::rename(&tmp, path).unwrap();
    }

    #[test]
    fn missing_file_fails_closed() {
        let r = Redactor::load(&temp("missing"));
        assert_eq!(r.check(&subject("anything")), Some(0));
    }

    #[test]
    fn title_rule_redacts_case_insensitive() {
        let p = temp("title");
        replace(&p, &encode_redact(&[rule(12, "bank")]));
        let r = Redactor::load(&p);
        assert_eq!(r.check(&subject("My BANK login")), Some(12));
        assert_eq!(r.check(&subject("editor")), None);
    }

    #[test]
    fn reload_invalid_file_fails_closed() {
        let p = temp("reload");
        replace(&p, &encode_redact(&[rule(1, "bank")]));
        let mut r = Redactor::load(&p);
        assert_eq!(r.check(&subject("editor")), None);
        replace(
            &p,
            "contract = 1\n[[rule]]\nid = 1\nkind = \"title_regex\"\npattern = \"(\"\n",
        );
        r.reload_if_changed(&p);
        assert_eq!(r.check(&subject("editor")), Some(0));
        assert_eq!(r.check(&subject("")), Some(0));
        replace(&p, "contract = 1\n[[rule");
        r.reload_if_changed(&p);
        assert_eq!(r.check(&subject("editor")), Some(0));
        replace(&p, &encode_redact(&[rule(1, "bank")]));
        r.reload_if_changed(&p);
        assert_eq!(r.check(&subject("editor")), None, "valid file recovers");
        std::fs::remove_file(&p).unwrap();
        r.reload_if_changed(&p);
        assert_eq!(r.check(&subject("editor")), Some(0), "deleted file");
    }

    #[test]
    fn unknown_kind_fails_closed() {
        let p = temp("kind");
        replace(
            &p,
            "contract = 1\n[[rule]]\nid = 3\nkind = \"cwd\"\npattern = \"/x\"\n",
        );
        assert_eq!(Redactor::load(&p).check(&subject("editor")), Some(0));
    }

    #[test]
    fn unknown_contract_fails_closed() {
        let p = temp("contract");
        replace(&p, "contract = 2\n");
        assert_eq!(Redactor::load(&p).check(&subject("editor")), Some(0));
    }

    #[test]
    fn unknown_field_fails_closed() {
        let p = temp("field");
        replace(
            &p,
            "contract = 1\n[[rule]]\nid = 3\nkind = \"app\"\npattern = \"x\"\nexcept = \"y\"\n",
        );
        assert_eq!(Redactor::load(&p).check(&subject("editor")), Some(0));
        replace(&p, "contract = 1\nextra = 1\n");
        assert_eq!(Redactor::load(&p).check(&subject("editor")), Some(0));
    }

    #[test]
    fn title_pattern_matches_across_a_newline() {
        let p = temp("newline");
        replace(&p, &encode_redact(&[rule(4, "secret.*bank")]));
        let r = Redactor::load(&p);
        assert_eq!(r.check(&subject("secret\nbank")), Some(4));
    }

    #[test]
    fn empty_rule_list_redacts_nothing() {
        let p = temp("empty");
        replace(&p, &encode_redact(&[]));
        assert_eq!(Redactor::load(&p).check(&subject("editor")), None);
    }

    #[test]
    fn sensor_redacts_blocked_domain() {
        let p = temp("domain");
        let mut at = kind_rule(4, "app_title", "slack");
        at.title_regex = Some("payroll".to_owned());
        replace(
            &p,
            &encode_redact(&[
                kind_rule(2, "domain", "*.bank.example"),
                kind_rule(3, "app", "KeePass*"),
                at,
            ]),
        );
        let r = Redactor::load(&p);
        let w = |app, title, domain| WindowSubject { app, title, domain };
        assert_eq!(r.check(&w("webapp", "x", Some("my.bank.example"))), Some(2));
        assert_eq!(r.check(&w("webapp", "x", Some("bank.example.org"))), None);
        assert_eq!(r.check(&w("webapp", "x", None)), None);
        assert_eq!(r.check(&w("keepassxc", "db", None)), Some(3));
        assert_eq!(r.check(&w("Slack", "Payroll Q3", None)), Some(4));
        assert_eq!(r.check(&w("Slack", "general", None)), None);
        assert_eq!(
            r.check(&w("", "payroll", None)),
            None,
            "empty app matches nothing"
        );
    }

    #[test]
    fn app_title_without_title_regex_fails_closed() {
        let p = temp("apptitle");
        replace(&p, &encode_redact(&[kind_rule(4, "app_title", "slack")]));
        assert_eq!(Redactor::load(&p).check(&subject("editor")), Some(0));
    }
}
