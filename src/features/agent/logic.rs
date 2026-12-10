//! Pure agent rules shared by every adapter: the Today lane rows and session rows.

use super::model::{Agent, LaneRow, SessionRow, StoredTurn};
use crate::core::time::Instant;

fn basename(cwd: &str) -> String {
    cwd.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(cwd)
        .to_owned()
}

/// Topic name for a repo: the last path segment of its remote without `.git`, e.g.
/// `acme-api` for `git@github.com:acme/acme-api.git` or `https://host/acme/acme-api`.
#[must_use]
pub fn repo_topic(remote: &str) -> Option<String> {
    let last = remote
        .trim()
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty()).then(|| name.to_owned())
}

/// Lane rows for the window `[from, to)`: turns clipped to it, grouped by session in
/// order of first turn.
#[must_use]
pub fn lane_rows(turns: &[StoredTurn], from: jiff::Timestamp, to: jiff::Timestamp) -> Vec<LaneRow> {
    let mut rows: Vec<((Agent, String), LaneRow)> = Vec::new();
    let mut sorted: Vec<&StoredTurn> = turns.iter().collect();
    sorted.sort_by_key(|t| t.turn.start.utc);
    for t in sorted {
        let start = t.turn.start.utc.max(from);
        let end = t.turn.end.utc.min(to);
        if end <= start {
            continue;
        }
        let span = (
            Instant {
                utc: start,
                offset: t.turn.start.offset,
            },
            Instant {
                utc: end,
                offset: t.turn.end.offset,
            },
        );
        let secs = (end.as_millisecond() - start.as_millisecond()) / 1000;
        if let Some((_, row)) = rows
            .iter_mut()
            .find(|(key, _)| key.0 == t.agent && key.1 == t.session_id)
        {
            row.spans.push(span);
            row.active_seconds += secs;
        } else {
            rows.push((
                (t.agent, t.session_id.clone()),
                LaneRow {
                    agent: t.agent,
                    session_id: t.session_id.clone(),
                    label: if t.private {
                        "private".to_owned()
                    } else {
                        t.title.clone().unwrap_or_else(|| basename(&t.cwd))
                    },
                    topic_id: t.topic_id,
                    topic: None,
                    by_rule: t.rule_id.is_some(),
                    private: t.private,
                    branch: t.branch.clone(),
                    suggestion: (t.topic_id.is_none() && !t.private)
                        .then(|| t.git_remote.as_deref().and_then(repo_topic))
                        .flatten(),
                    spans: vec![span],
                    active_seconds: secs,
                },
            ));
        }
    }
    rows.into_iter().map(|(_, r)| r).collect()
}

/// An agent-only block as `(start, end, topic, allocated share seconds)`.
pub type AgentOnly = (Instant, Instant, Option<i64>, i64);

fn overlaps(a: (Instant, Instant), b: (Instant, Instant)) -> bool {
    a.0.utc < b.1.utc && b.0.utc < a.1.utc
}

/// One Today row per session for agent-only time. A session's window runs from its
/// first turn start to its last turn end, so a pause between turns stays inside the
/// row. Sessions on the same topic with overlapping windows share one row, because
/// attribution already merged their blocks. Each block goes to the first row with its
/// topic whose window overlaps it; a block with no such row becomes its own row, so no
/// time disappears. Sessions without an agent-only block (all turns under a timer)
/// produce no row. Rows are sorted by start.
#[must_use]
pub fn session_rows(lanes: &[LaneRow], agent_only: &[AgentOnly]) -> Vec<SessionRow> {
    let mut rows: Vec<SessionRow> = Vec::new();
    for lane in lanes {
        let (Some(first), Some(last)) = (
            lane.spans.iter().map(|s| s.0).min_by_key(|i| i.utc),
            lane.spans.iter().map(|s| s.1).max_by_key(|i| i.utc),
        ) else {
            continue;
        };
        rows.push(SessionRow {
            topic_id: lane.topic_id,
            start: first,
            end: last,
            active_seconds: lane.active_seconds,
            seconds: 0,
            parts: Vec::new(),
        });
    }
    // Merge rows of one topic whose windows overlap until none do.
    let mut merged = true;
    while merged {
        merged = false;
        'outer: for a in 0..rows.len() {
            for b in a + 1..rows.len() {
                if rows[a].topic_id == rows[b].topic_id
                    && overlaps((rows[a].start, rows[a].end), (rows[b].start, rows[b].end))
                {
                    let other = rows.remove(b);
                    let row = &mut rows[a];
                    if other.start.utc < row.start.utc {
                        row.start = other.start;
                    }
                    if other.end.utc > row.end.utc {
                        row.end = other.end;
                    }
                    row.active_seconds += other.active_seconds;
                    merged = true;
                    break 'outer;
                }
            }
        }
    }
    let lane_count = rows.len();
    for &(start, end, topic, share) in agent_only {
        let hit = rows[..lane_count]
            .iter_mut()
            .find(|r| r.topic_id == topic && overlaps((r.start, r.end), (start, end)));
        if let Some(row) = hit {
            row.parts.push((start, end));
            row.seconds += share;
        } else {
            rows.push(SessionRow {
                topic_id: topic,
                start,
                end,
                active_seconds: (end.utc.as_millisecond() - start.utc.as_millisecond()) / 1000,
                seconds: share,
                parts: vec![(start, end)],
            });
        }
    }
    rows.retain(|r| !r.parts.is_empty());
    for row in &mut rows {
        row.parts.sort_by_key(|p| p.0.utc);
        if let Some(p) = row.parts.first()
            && p.0.utc < row.start.utc
        {
            row.start = p.0;
        }
        if let Some(p) = row.parts.iter().max_by_key(|p| p.1.utc)
            && p.1.utc > row.end.utc
        {
            row.end = p.1;
        }
    }
    rows.sort_by_key(|r| r.start.utc);
    rows
}

/// Whether `expired` holds for every tracking day from the first to the last of these
/// `(start_ts, utc_offset)` turns. No turns, or one out of range: `false` (keep the text).
pub fn all_days_expired(
    starts: &[(i64, i32)],
    cutoff: crate::core::time::Cutoff,
    expired: &dyn Fn(crate::core::time::Day) -> bool,
) -> bool {
    let days: Option<Vec<crate::core::time::Day>> = starts
        .iter()
        .map(|&(ts, off)| crate::core::time::row_day(ts, off, cutoff))
        .collect();
    let Some(days) = days else {
        return false;
    };
    let (Some(first), Some(last)) = (
        days.iter().map(|d| d.0).min(),
        days.iter().map(|d| d.0).max(),
    ) else {
        return false;
    };
    let mut d = first;
    loop {
        if !expired(crate::core::time::Day(d)) {
            return false;
        }
        if d >= last {
            return true;
        }
        match d.tomorrow() {
            Ok(n) => d = n,
            Err(_) => return false,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::features::agent::model::{Turn, TurnSource};

    const MIN: i64 = 60 * 1000;

    fn ts(ms: i64) -> jiff::Timestamp {
        jiff::Timestamp::from_millisecond(ms).unwrap()
    }

    fn i(ms: i64) -> Instant {
        Instant {
            utc: ts(ms),
            offset: jiff::tz::Offset::UTC,
        }
    }

    fn turn(agent: Agent, id: &str, s: i64, e: i64) -> StoredTurn {
        StoredTurn {
            agent,
            session_id: id.to_owned(),
            cwd: "/w/proj/".to_owned(),
            branch: None,
            git_remote: None,
            title: None,
            topic_id: None,
            rule_id: None,
            private: false,
            turn: Turn {
                start: i(s),
                end: i(e),
                source: TurnSource::Hook,
            },
        }
    }

    #[test]
    fn repo_topic_from_ssh_and_https_and_only_when_unsorted() {
        assert_eq!(
            repo_topic("git@github.com:acme/acme-api.git").as_deref(),
            Some("acme-api")
        );
        assert_eq!(
            repo_topic("https://github.com/acme/acme-api/").as_deref(),
            Some("acme-api")
        );
        assert_eq!(repo_topic("git@host:solo.git").as_deref(), Some("solo"));
        let mut t = turn(Agent::Claude, "s", 0, MIN);
        t.git_remote = Some("git@github.com:acme/acme-api.git".to_owned());
        let rows = lane_rows(&[t.clone()], ts(0), ts(MIN));
        assert_eq!(rows[0].suggestion.as_deref(), Some("acme-api"));
        t.topic_id = Some(1);
        assert_eq!(lane_rows(&[t.clone()], ts(0), ts(MIN))[0].suggestion, None);
        t.topic_id = None;
        t.git_remote = None;
        assert_eq!(
            lane_rows(&[t], ts(0), ts(MIN))[0].suggestion,
            None,
            "no remote"
        );
    }

    #[test]
    fn session_crossing_midnight_shows_on_both_days() {
        let midnight: jiff::Timestamp = "2027-01-16T00:00:00Z".parse().unwrap();
        let m = midnight.as_millisecond();
        let stored = [turn(Agent::Claude, "s", m - 10 * MIN, m + 20 * MIN)];
        let day = 24 * 60 * MIN;
        let first = lane_rows(&stored, ts(m - day), midnight);
        let second = lane_rows(&stored, midnight, ts(m + day));
        assert_eq!(first[0].active_seconds, 600);
        assert_eq!(second[0].active_seconds, 1200);
        assert_eq!(first[0].label, "proj");
        assert_eq!(second[0].spans[0].0.utc, midnight);
    }

    fn at(ms: i64) -> Instant {
        i(ms)
    }

    fn lane(id: &str, topic: Option<i64>, spans: &[(i64, i64)]) -> LaneRow {
        let mut t = turn(Agent::Claude, id, 0, 1);
        t.topic_id = topic;
        let mut row = lane_rows(&[t], ts(0), ts(1)).remove(0);
        row.spans = spans.iter().map(|&(s, e)| (at(s), at(e))).collect();
        row.active_seconds = spans.iter().map(|&(s, e)| (e - s) / 1000).sum();
        row
    }

    #[test]
    fn session_rows_one_row_for_paused_session() {
        // one session, turns 10:00-10:10 and 11:30-11:40, no timer
        let lane = lane("s1", Some(1), &[(0, 10 * MIN), (90 * MIN, 100 * MIN)]);
        let blocks = [
            (at(0), at(10 * MIN), Some(1), 600),
            (at(90 * MIN), at(100 * MIN), Some(1), 600),
        ];
        let rows = session_rows(&[lane], &blocks);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].start, rows[0].end), (at(0), at(100 * MIN)));
        assert_eq!(rows[0].active_seconds, 20 * 60);
        assert_eq!(rows[0].parts.len(), 2);
        assert_eq!(rows[0].seconds, 20 * 60); // summed share, not end - start
    }

    #[test]
    fn session_rows_timer_inside_session_keeps_one_row_with_two_parts() {
        // turns 0-10, 20-30 (under a timer, no agent-only block), 40-50
        let lane = lane(
            "s1",
            Some(1),
            &[(0, 10 * MIN), (20 * MIN, 30 * MIN), (40 * MIN, 50 * MIN)],
        );
        let blocks = [
            (at(0), at(10 * MIN), Some(1), 600),
            (at(40 * MIN), at(50 * MIN), Some(1), 600),
        ];
        let rows = session_rows(&[lane], &blocks);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].parts,
            vec![(at(0), at(10 * MIN)), (at(40 * MIN), at(50 * MIN))]
        );
    }

    #[test]
    fn session_rows_overlapping_sessions_same_topic_merge() {
        let a = lane("a", Some(1), &[(0, 30 * MIN)]);
        let b = lane("b", Some(1), &[(20 * MIN, 60 * MIN)]);
        let rows = session_rows(&[a, b], &[(at(0), at(60 * MIN), Some(1), 3600)]);
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn session_rows_unsorted_and_unmatched_blocks_kept() {
        let u = lane("u", None, &[(0, 10 * MIN), (60 * MIN, 70 * MIN)]);
        let blocks = [
            (at(0), at(10 * MIN), None, 600),
            (at(60 * MIN), at(70 * MIN), None, 600),
            (at(200 * MIN), at(210 * MIN), Some(9), 600), // no lane
        ];
        let rows = session_rows(&[u], &blocks);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].topic_id, None);
        assert_eq!(rows[1].active_seconds, 10 * 60);
    }
}
