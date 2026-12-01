//! Composition glue between `matching` and `claude`. Neither feature imports the
//! other; this module hands `claude` the rules as plain closures.

use std::path::Path;

use rusqlite::Connection;

use crate::core::db;
use crate::core::error::Result;
use crate::features::claude::{self, Assignment, Rules, SessionFacts};
use crate::features::matching::{self, Matcher, Subject};
use crate::features::spool::SpoolLine;

/// `$HOME`, or empty (then `~` rules match nothing).
#[must_use]
pub fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

fn subject<'a>(f: &SessionFacts<'a>) -> Subject<'a> {
    Subject {
        cwd: f.cwd,
        git_remote: f.git_remote,
        title: f.title,
    }
}

/// The matcher as `claude` rule lookups.
#[must_use]
pub fn of(m: &Matcher) -> Rules<'_> {
    Rules {
        redact: Box::new(|f| m.privacy(&subject(f))),
        assign: Box::new(|f| {
            m.resolve(&subject(f)).map(|h| Assignment {
                topic_id: h.topic_id,
                rule_id: h.rule_id,
            })
        }),
        topic_of: Box::new(|id| m.topic_of(id)),
    }
}

/// Drain step: redact claude lines a rule makes private before they are stored.
/// Remotes are looked up once per directory for the run.
pub fn drain_scrub<'a>(r: &'a Rules<'a>) -> impl Fn(&str, &mut SpoolLine) -> bool + 'a {
    let remote_of = claude::service::cached_remote();
    move |source, line| {
        if source != claude::SOURCE {
            return false;
        }
        match claude::service::redact_event(&line.data_json, r, &remote_of) {
            Some(json) => {
                line.data_json = json;
                true
            }
            None => false,
        }
    }
}

/// Hook step: the redact rule for `cwd`, from a read-only DB. Any failure is `None`;
/// the drain redacts again before anything is stored.
#[must_use]
pub fn hook_redact(cli_db: Option<&Path>, cwd: &str) -> Option<i64> {
    let path = db::resolve_path(cli_db).ok()?;
    let d = db::open_read_only(&path).ok()?;
    let m = matching::service::load_redact(d.conn(), &home()).ok()?;
    m.privacy(&Subject {
        cwd,
        ..Subject::default()
    })
}

/// After rules change (inside their transaction): scrub past events when a redact rule
/// was added, then rebuild every session's topic. Returns sessions redacted.
pub fn after_rules_change(
    conn: &Connection,
    home: &str,
    now: jiff::Timestamp,
    scrub: bool,
) -> Result<usize> {
    let (m, _) = matching::service::load(conn, home)?;
    let r = of(&m);
    let n = if scrub {
        claude::service::scrub(conn, &r)?
    } else {
        0
    };
    claude::service::reassign_all(conn, now, &r)?;
    Ok(n)
}
