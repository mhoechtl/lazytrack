//! The only code touching `rules`.

use rusqlite::{Connection, OptionalExtension, Row, params};

use super::model::{BlockedEntry, PriorRule, Rule, RuleKind};
use crate::core::error::Result;

const COLS: &str = "id, kind, pattern, topic_id, redact, non_work, confirmed_at_ts, note_regex, \
                    fallback, hidden, title_regex";

fn rule_row(r: &Row<'_>) -> rusqlite::Result<Option<Rule>> {
    let kind: String = r.get(1)?;
    let Some(kind) = RuleKind::parse(&kind) else {
        return Ok(None);
    };
    Ok(Some(Rule {
        id: r.get(0)?,
        kind,
        pattern: r.get(2)?,
        topic_id: r.get(3)?,
        redact: r.get(4)?,
        non_work: r.get(5)?,
        confirmed_at: r.get(6)?,
        note_regex: r.get(7)?,
        fallback: r.get(8)?,
        hidden: r.get(9)?,
        title_regex: r.get(10)?,
    }))
}

fn query(conn: &Connection, filter: &str) -> Result<Vec<Rule>> {
    let mut st = conn.prepare(&format!("SELECT {COLS} FROM rules {filter} ORDER BY id"))?;
    let rows = st.query_map([], rule_row)?;
    Ok(rows
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect())
}

/// Every rule, hidden ones included, oldest first.
pub fn all(conn: &Connection) -> Result<Vec<Rule>> {
    query(conn, "")
}

/// Rules a user sees and edits: every rule except hidden ones, oldest first.
pub fn shown(conn: &Connection) -> Result<Vec<Rule>> {
    query(conn, "WHERE hidden = 0")
}

/// Redact rules only; the hook needs nothing else.
pub fn redact_rules(conn: &Connection) -> Result<Vec<Rule>> {
    query(conn, "WHERE redact = 1")
}

/// Fields a user sets on a rule.
pub struct Fields<'a> {
    pub kind: RuleKind,
    pub pattern: &'a str,
    pub topic_id: Option<i64>,
    pub redact: bool,
    pub non_work: bool,
    pub note_regex: Option<&'a str>,
    pub fallback: bool,
    pub title_regex: Option<&'a str>,
}

pub fn insert(conn: &Connection, f: &Fields<'_>, now_ms: i64) -> Result<i64> {
    conn.execute(
        "INSERT INTO rules(kind, pattern, topic_id, redact, non_work, created_at_ts, confirmed_at_ts,
                           note_regex, fallback, title_regex)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8, ?9)",
        params![
            f.kind.as_str(),
            f.pattern,
            f.topic_id,
            f.redact,
            f.non_work,
            now_ms,
            f.note_regex,
            f.fallback,
            f.title_regex
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Update a rule's fields and mark it confirmed now; `hits` and `last_hit` are kept.
pub fn update(conn: &Connection, id: i64, f: &Fields<'_>, now_ms: i64) -> Result<()> {
    conn.execute(
        "UPDATE rules SET kind = ?2, pattern = ?3, topic_id = ?4, redact = ?5, non_work = ?6,
         confirmed_at_ts = ?7, note_regex = ?8, fallback = ?9, title_regex = ?10 WHERE id = ?1",
        params![
            id,
            f.kind.as_str(),
            f.pattern,
            f.topic_id,
            f.redact,
            f.non_work,
            now_ms,
            f.note_regex,
            f.fallback,
            f.title_regex
        ],
    )?;
    Ok(())
}

/// Move a rule's pattern out of the way so a swap of patterns in one edit does not
/// hit the `(kind, pattern, title_regex)` unique index mid-way.
pub fn park(conn: &Connection, id: i64) -> Result<()> {
    conn.execute(
        "UPDATE rules SET pattern = char(0) || id WHERE id = ?1",
        params![id],
    )?;
    Ok(())
}

pub fn delete(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("DELETE FROM rules WHERE id = ?1", params![id])?;
    Ok(())
}

/// Create a topic rule, or point the existing `(kind, pattern)` rule (no title regex)
/// at `topic_id`.
/// Either way it counts as confirmed now. Flags of an existing rule are kept.
pub fn upsert_topic_rule(
    conn: &Connection,
    kind: RuleKind,
    pattern: &str,
    topic_id: i64,
    now_ms: i64,
) -> Result<i64> {
    Ok(conn.query_row(
        "INSERT INTO rules(kind, pattern, topic_id, created_at_ts, confirmed_at_ts)
         VALUES (?1, ?2, ?3, ?4, ?4)
         ON CONFLICT(kind, pattern, coalesce(title_regex, '')) DO UPDATE
           SET topic_id = excluded.topic_id, confirmed_at_ts = excluded.confirmed_at_ts
         RETURNING id",
        params![kind.as_str(), pattern, topic_id, now_ms],
        |r| r.get(0),
    )?)
}

/// Create the rule of a sort answer, or overwrite the flags and topic of the existing
/// `(kind, pattern)` rule without a title regex. Either way it counts as confirmed now.
pub fn upsert_sort_rule(conn: &Connection, f: &Fields<'_>, now_ms: i64) -> Result<i64> {
    Ok(conn.query_row(
        "INSERT INTO rules(kind, pattern, topic_id, redact, non_work, fallback, created_at_ts,
                           confirmed_at_ts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
         ON CONFLICT(kind, pattern, coalesce(title_regex, '')) DO UPDATE
           SET topic_id = excluded.topic_id, redact = excluded.redact,
               non_work = excluded.non_work, fallback = excluded.fallback,
               confirmed_at_ts = excluded.confirmed_at_ts
         RETURNING id",
        params![
            f.kind.as_str(),
            f.pattern,
            f.topic_id,
            f.redact,
            f.non_work,
            f.fallback,
            now_ms
        ],
        |r| r.get(0),
    )?)
}

/// Topic and flags of the `(kind, pattern)` rule without a title regex, if any.
pub fn prior(conn: &Connection, kind: RuleKind, pattern: &str) -> Result<Option<PriorRule>> {
    Ok(conn
        .query_row(
            "SELECT topic_id, redact, non_work, fallback, confirmed_at_ts FROM rules
             WHERE kind = ?1 AND pattern = ?2 AND title_regex IS NULL",
            params![kind.as_str(), pattern],
            |r| {
                Ok(PriorRule {
                    topic_id: r.get(0)?,
                    redact: r.get(1)?,
                    non_work: r.get(2)?,
                    fallback: r.get(3)?,
                    confirmed_at: r.get(4)?,
                })
            },
        )
        .optional()?)
}

/// Put a rule's topic, flags and confirmation time back.
pub fn restore(conn: &Connection, id: i64, p: &PriorRule) -> Result<()> {
    conn.execute(
        "UPDATE rules SET topic_id = ?2, redact = ?3, non_work = ?4, fallback = ?5,
         confirmed_at_ts = ?6 WHERE id = ?1",
        params![
            id,
            p.topic_id,
            p.redact,
            p.non_work,
            p.fallback,
            p.confirmed_at
        ],
    )?;
    Ok(())
}

/// What makes a rule Blocked: redact and non-work on an app or domain, no topic.
const BLOCKED: &str = "redact = 1 AND non_work = 1 AND topic_id IS NULL AND title_regex IS NULL \
                       AND kind IN ('app', 'domain')";

/// Blocked rules with `hidden` as given, oldest first.
pub fn hidden_count(conn: &Connection) -> Result<usize> {
    let n: i64 = conn.query_row(
        &format!("SELECT count(*) FROM rules WHERE {BLOCKED} AND hidden = 1"),
        [],
        |r| r.get(0),
    )?;
    Ok(usize::try_from(n).unwrap_or(0))
}

pub fn blocked(conn: &Connection, hidden: bool) -> Result<Vec<BlockedEntry>> {
    let mut st = conn.prepare(&format!(
        "SELECT id, pattern, created_at_ts, hits FROM rules WHERE {BLOCKED} AND hidden = ?1
         ORDER BY id"
    ))?;
    let rows = st.query_map([hidden], |r| {
        Ok(BlockedEntry {
            rule_id: r.get(0)?,
            pattern: r.get(1)?,
            created_at: r.get(2)?,
            hits: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Kind of a Blocked rule; `None` when `id` is no Blocked rule.
pub fn blocked_kind(conn: &Connection, id: i64) -> Result<Option<RuleKind>> {
    let kind: Option<String> = conn
        .query_row(
            &format!("SELECT kind FROM rules WHERE id = ?1 AND {BLOCKED}"),
            [id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(kind.as_deref().and_then(RuleKind::parse))
}

/// Whether another rule of `kind` already has `pattern` (no title regex).
pub fn pattern_taken(conn: &Connection, kind: RuleKind, pattern: &str, id: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM rules WHERE kind = ?1 AND pattern = ?2
                       AND title_regex IS NULL AND id <> ?3)",
        params![kind.as_str(), pattern, id],
        |r| r.get(0),
    )?)
}

pub fn set_pattern(conn: &Connection, id: i64, pattern: &str, now_ms: i64) -> Result<()> {
    conn.execute(
        "UPDATE rules SET pattern = ?2, confirmed_at_ts = ?3 WHERE id = ?1",
        params![id, pattern, now_ms],
    )?;
    Ok(())
}

pub fn set_hidden(conn: &Connection, id: i64, hidden: bool) -> Result<()> {
    conn.execute(
        "UPDATE rules SET hidden = ?2 WHERE id = ?1",
        params![id, hidden],
    )?;
    Ok(())
}

/// Point every rule of topic `from` at `to`.
pub fn move_topic(conn: &Connection, from: i64, to: i64) -> Result<()> {
    conn.execute(
        "UPDATE rules SET topic_id = ?2 WHERE topic_id = ?1",
        params![from, to],
    )?;
    Ok(())
}

pub fn record_hits(conn: &Connection, ids: &[i64], now_ms: i64) -> Result<()> {
    let mut st =
        conn.prepare("UPDATE rules SET hits = hits + 1, last_hit_ts = ?2 WHERE id = ?1")?;
    for id in ids {
        st.execute(params![id, now_ms])?;
    }
    Ok(())
}

/// Count window hits idempotently: per `(rule id, start ms, end ms)`, only intervals
/// starting at or after the rule's `last_hit_ts` count, and `last_hit_ts` moves to the
/// latest end. Rebuilding the same focus data, or a still-growing window, adds nothing.
pub fn record_window_hits(conn: &Connection, hits: &[(i64, i64, i64)]) -> Result<()> {
    let mut ids: Vec<i64> = hits.iter().map(|h| h.0).collect();
    ids.sort_unstable();
    ids.dedup();
    for id in ids {
        let last: Option<i64> = conn
            .query_row("SELECT last_hit_ts FROM rules WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?
            .flatten();
        let of_rule = hits.iter().filter(|h| h.0 == id);
        let Some(max) = of_rule.clone().map(|h| h.2).max() else {
            continue;
        };
        let fresh = of_rule.filter(|h| last.is_none_or(|l| h.1 >= l)).count();
        if last.is_some_and(|l| max <= l) {
            continue;
        }
        conn.execute(
            "UPDATE rules SET hits = hits + ?2, last_hit_ts = ?3 WHERE id = ?1",
            params![id, i64::try_from(fresh).unwrap_or(i64::MAX), max],
        )?;
    }
    Ok(())
}
