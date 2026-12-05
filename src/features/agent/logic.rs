//! Pure agent rules shared by every adapter: the Today lane rows.

use super::model::{Agent, LaneRow, StoredTurn};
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
}
