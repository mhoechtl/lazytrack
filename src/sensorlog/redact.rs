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

/// One exported redact rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactRule {
    pub id: i64,
    pub kind: String,
    pub pattern: String,
}

#[derive(Debug, Serialize, Deserialize)]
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

#[derive(Debug)]
enum Rules {
    /// No usable file: everything is redacted under rule 0.
    FailClosed,
    Rules(Vec<(i64, Regex)>),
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

fn compile(text: &str) -> Option<Vec<(i64, Regex)>> {
    let file: RedactFile = toml::from_str(text).ok()?;
    if file.contract != CONTRACT {
        return None;
    }
    file.rule
        .iter()
        .map(|r| match r.kind.as_str() {
            // As `title_regex` in `matching::logic::compile`; duplicated, not imported,
            // so the contract stays free of crate code.
            TITLE_REGEX => RegexBuilder::new(&r.pattern)
                .case_insensitive(true)
                .size_limit(REGEX_SIZE_LIMIT)
                .build()
                .ok()
                .map(|re| (r.id, re)),
            _ => None,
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
            Rules::Rules(rules) => rules
                .iter()
                .find(|(_, re)| re.is_match(s.title))
                .map(|(id, _)| *id),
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
        RedactRule {
            id,
            kind: "title_regex".to_owned(),
            pattern: pattern.to_owned(),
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
    fn empty_rule_list_redacts_nothing() {
        let p = temp("empty");
        replace(&p, &encode_redact(&[]));
        assert_eq!(Redactor::load(&p).check(&subject("editor")), None);
    }

    #[test]
    fn encode_round_trips() {
        let rules = vec![rule(12, "(?i)ba\"nk\\d"), rule(13, "x")];
        let f: RedactFile = toml::from_str(&encode_redact(&rules)).unwrap();
        assert_eq!(f.contract, CONTRACT);
        assert_eq!(f.rule, rules);
    }
}
