//! Rule use cases: load a matcher, apply an edited rules file, one-key repo rules, hits.

use std::collections::HashSet;

use rusqlite::Connection;

use super::logic;
use super::model::{Diff, Matcher, RuleDoc, RuleError, RuleKind};
use super::store::{self, Fields};
use crate::core::error::Result;
use crate::features::tracking;

fn topics(conn: &Connection) -> Result<Vec<(i64, String, bool)>> {
    Ok(tracking::service::topic_index(conn)?
        .into_iter()
        .map(|(id, name, active)| (id.0, name, active))
        .collect())
}

/// Every rule compiled, with the active topics. Also returns how many stored rules did
/// not compile (skipped).
pub fn load(conn: &Connection, home: &str) -> Result<(Matcher, usize)> {
    let active: HashSet<i64> = topics(conn)?
        .into_iter()
        .filter_map(|(id, _, a)| a.then_some(id))
        .collect();
    Ok(Matcher::new(store::all(conn)?, active, home))
}

/// Redact rules only, without topics: the hook's fast path.
pub fn load_redact(conn: &Connection, home: &str) -> Result<Matcher> {
    Ok(Matcher::new(store::redact_rules(conn)?, HashSet::new(), home).0)
}

/// `(id, kind, pattern, title_regex)` of one window redact rule.
pub type WindowRedactRule = (i64, String, String, Option<String>);

/// Redact rules a sensor can apply to windows, hidden ones included, as
/// `(id, kind, pattern, title_regex)`, oldest first. Exported to `sensors/redact.toml`;
/// other kinds (cwd, remote) never reach a sensor and `workspace` is not a privacy kind.
pub fn window_redact_rules(conn: &Connection) -> Result<Vec<WindowRedactRule>> {
    let mut rules: Vec<_> = store::redact_rules(conn)?
        .into_iter()
        .filter(|r| {
            matches!(
                r.kind,
                RuleKind::TitleRegex | RuleKind::App | RuleKind::AppTitle | RuleKind::Domain
            )
        })
        .map(|r| (r.id, r.kind.as_str().to_owned(), r.pattern, r.title_regex))
        .collect();
    rules.sort();
    Ok(rules)
}

/// Stored rules in file form, with topic names. Hidden rules never become docs, so an
/// edit can neither show nor delete them.
pub fn docs(conn: &Connection) -> Result<Vec<RuleDoc>> {
    let topics = topics(conn)?;
    Ok(store::shown(conn)?
        .into_iter()
        .map(|r| RuleDoc {
            id: Some(r.id),
            kind: r.kind.as_str().to_owned(),
            pattern: r.pattern,
            topic: r.topic_id.and_then(|t| {
                topics
                    .iter()
                    .find(|(id, _, _)| *id == t)
                    .map(|(_, n, _)| n.clone())
            }),
            redact: r.redact,
            non_work: r.non_work,
            note_regex: r.note_regex,
            title_regex: r.title_regex,
            fallback: r.fallback,
        })
        .collect())
}

/// The rules file for the stored rules.
pub fn dump(conn: &Connection) -> Result<String> {
    Ok(logic::to_toml(&docs(conn)?))
}

/// What an edited file would change.
pub struct Plan {
    pub old: Vec<RuleDoc>,
    pub new: Vec<RuleDoc>,
    pub diff: Diff,
    /// Whether past sessions must be scrubbed.
    pub scrub: bool,
    /// Topic names no topic has yet; `apply` creates them.
    pub new_topics: Vec<String>,
}

/// Parse and validate an edited file against the stored rules.
pub fn plan(conn: &Connection, text: &str) -> Result<std::result::Result<Plan, Vec<RuleError>>> {
    let old = docs(conn)?;
    let names: Vec<(i64, String)> = topics(conn)?
        .into_iter()
        .map(|(id, n, _)| (id, n))
        .collect();
    let ids: Vec<i64> = old.iter().filter_map(|d| d.id).collect();
    Ok(logic::parse_rules(text, &names, &ids).map(|new| {
        let diff = logic::diff(&old, &new);
        let scrub = logic::needs_scrub(&old, &diff);
        let new_topics = logic::new_topics(&new, &names);
        Plan {
            old,
            new,
            diff,
            scrub,
            new_topics,
        }
    }))
}

/// Create the plan's new topics, write its rule changes, then run `after` (scrub and re-assign sessions) in the same
/// transaction. With `commit = false` everything is rolled back: a dry run that
/// returns what `after` reports. A scrub is followed by a WAL checkpoint so the old
/// text leaves the `-wal` file too.
pub fn apply(
    conn: &mut Connection,
    plan: &Plan,
    now_ms: i64,
    commit: bool,
    after: impl FnOnce(&Connection, bool) -> Result<usize>,
) -> Result<usize> {
    let tx = conn.transaction()?;
    let now = jiff::Timestamp::from_millisecond(now_ms)?;
    for name in &plan.new_topics {
        tracking::service::named(&tx, name, now)?;
    }
    let topics = topics(&tx)?;
    let topic_id = |d: &RuleDoc| {
        d.topic.as_ref().and_then(|n| {
            topics
                .iter()
                .find(|(_, t, _)| t.eq_ignore_ascii_case(n))
                .map(|(id, _, _)| *id)
        })
    };
    for id in &plan.diff.removed {
        store::delete(&tx, *id)?;
    }
    for d in &plan.diff.changed {
        if let Some(id) = d.id {
            store::park(&tx, id)?;
        }
    }
    for d in plan.diff.changed.iter().chain(&plan.diff.added) {
        let Some(kind) = RuleKind::parse(&d.kind) else {
            continue;
        };
        let f = Fields {
            kind,
            pattern: &d.pattern,
            topic_id: topic_id(d),
            redact: d.redact,
            non_work: d.non_work,
            note_regex: d.note_regex.as_deref(),
            fallback: d.fallback,
            title_regex: d.title_regex.as_deref(),
        };
        match d.id {
            Some(id) => store::update(&tx, id, &f, now_ms)?,
            None => {
                store::insert(&tx, &f, now_ms)?;
            }
        }
    }
    let n = after(&tx, plan.scrub)?;
    if commit {
        tx.commit()?;
        if plan.scrub {
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
        }
    }
    Ok(n)
}

/// One-key "always for this repo": a `git_remote` rule on the normalized remote when
/// there is one, else a `cwd` rule on the exact directory.
pub fn add_repo_rule(
    conn: &Connection,
    cwd: &str,
    git_remote: Option<&str>,
    topic_id: i64,
    now_ms: i64,
) -> Result<i64> {
    let (kind, pattern) = match git_remote.map(logic::normalize_remote) {
        Some(r) if !r.is_empty() => (RuleKind::GitRemote, r),
        _ => (RuleKind::Cwd, cwd.to_owned()),
    };
    store::upsert_topic_rule(conn, kind, &pattern, topic_id, now_ms)
}

/// Topic merge: point every rule of `from` at `to`.
pub fn move_topic(conn: &Connection, from: i64, to: i64) -> Result<()> {
    store::move_topic(conn, from, to)
}

/// Count window hits `(rule id, start ms, end ms)` once each, however often the same
/// focus data is rebuilt.
pub fn record_window_hits(conn: &Connection, hits: &[(i64, i64, i64)]) -> Result<()> {
    store::record_window_hits(conn, hits)
}

/// Count a match for each rule id and stamp it.
pub fn record_hits(conn: &Connection, ids: &[i64], now_ms: i64) -> Result<()> {
    store::record_hits(conn, ids, now_ms)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::db;

    #[test]
    fn apply_creates_unknown_topic_only_on_commit() {
        let mut handle = db::open_in_memory().unwrap();
        let c = handle.conn_mut();
        let text = "[[rule]]\nkind = \"cwd\"\npattern = \"/w/foo\"\ntopic = \"foo\"\n\
                    [[rule]]\nkind = \"cwd\"\npattern = \"/w/bar\"\ntopic = \"Foo\"\n";
        let pl = plan(c, text).unwrap().unwrap();
        assert_eq!(pl.new_topics, vec!["foo".to_owned()]);
        let count = |c: &Connection| -> i64 {
            c.query_row("SELECT count(*) FROM topics", [], |r| r.get(0))
                .unwrap()
        };
        apply(c, &pl, 9, false, |_, _| Ok(0)).unwrap();
        assert_eq!(count(c), 0, "dry run creates nothing");
        apply(c, &pl, 9, true, |_, _| Ok(0)).unwrap();
        assert_eq!(count(c), 1);
        let id: i64 = c
            .query_row("SELECT id FROM topics WHERE name = 'foo'", [], |r| r.get(0))
            .unwrap();
        let rules = store::all(c).unwrap();
        assert_eq!(rules.len(), 2);
        assert!(rules.iter().all(|r| r.topic_id == Some(id)));
    }

    #[test]
    fn apply_keeps_stats_of_unchanged_and_swaps_patterns() {
        let mut handle = db::open_in_memory().unwrap();
        let c = handle.conn_mut();
        c.execute(
            "INSERT INTO topics(name, created_at_ts) VALUES ('Acme', 0)",
            [],
        )
        .unwrap();
        let ra = add_repo_rule(c, "/a", None, 1, 1).unwrap();
        let rb = add_repo_rule(c, "/b", None, 1, 1).unwrap();
        record_hits(c, &[ra], 7).unwrap();
        // Swap the two patterns and add one: the unique index must not trip.
        let text = format!(
            "[[rule]]\nid = {ra}\nkind = \"cwd\"\npattern = \"/b\"\n\
             [[rule]]\nid = {rb}\nkind = \"cwd\"\npattern = \"/a\"\ntopic = \"acme\"\n\
             [[rule]]\nkind = \"title_regex\"\npattern = \"x\"\nredact = true\n"
        );
        let pl = plan(c, &text).unwrap().unwrap();
        assert!(pl.scrub);
        let redacted = apply(c, &pl, 9, false, |_, s| Ok(usize::from(s))).unwrap();
        assert_eq!(redacted, 1);
        assert_eq!(store::all(c).unwrap().len(), 2, "dry run rolled back");
        apply(c, &pl, 9, true, |_, _| Ok(0)).unwrap();
        let rules = store::all(c).unwrap();
        assert_eq!(rules.len(), 3);
        assert_eq!(rules[0].pattern, "/b");
        assert_eq!(rules[0].topic_id, None);
        assert_eq!(rules[1].topic_id, Some(1));
        let hits: i64 = c
            .query_row("SELECT hits FROM rules WHERE id = ?1", [ra], |r| r.get(0))
            .unwrap();
        assert_eq!(hits, 1);
        // Upsert on an existing (kind, pattern) re-points it and confirms it.
        let again = add_repo_rule(c, "/b", None, 1, 20).unwrap();
        assert_eq!(again, ra);
        let r = &store::all(c).unwrap()[0];
        assert_eq!((r.topic_id, r.confirmed_at), (Some(1), 20));
    }

    #[test]
    fn rules_edit_keeps_hidden_rules() {
        let mut handle = db::open_in_memory().unwrap();
        let c = handle.conn_mut();
        c.execute(
            "INSERT INTO topics(name, created_at_ts) VALUES ('Acme', 0)",
            [],
        )
        .unwrap();
        let shown = add_repo_rule(c, "/a", None, 1, 1).unwrap();
        c.execute(
            "INSERT INTO rules(kind, pattern, redact, non_work, hidden, created_at_ts, confirmed_at_ts)
             VALUES ('domain', 'zzhidden.example', 1, 1, 1, 1, 1)",
            [],
        )
        .unwrap();
        let text = dump(c).unwrap();
        assert!(
            !text.contains("zzhidden"),
            "hidden rule left out of the dump"
        );
        let edited = text.replace("pattern = \"/a\"", "pattern = \"/b\"");
        let pl = plan(c, &edited).unwrap().unwrap();
        assert_eq!(pl.diff.removed, [] as [i64; 0]);
        apply(c, &pl, 9, true, |_, _| Ok(0)).unwrap();
        let rules = store::all(c).unwrap();
        assert_eq!(rules.len(), 2, "hidden rule kept");
        assert!(
            rules
                .iter()
                .any(|r| r.hidden && r.pattern == "zzhidden.example")
        );
        assert!(rules.iter().any(|r| r.id == shown && r.pattern == "/b"));
        let empty = plan(c, "").unwrap().unwrap();
        apply(c, &empty, 10, true, |_, _| Ok(0)).unwrap();
        assert_eq!(
            store::all(c).unwrap().len(),
            1,
            "deleting all shown keeps hidden"
        );
    }
}
