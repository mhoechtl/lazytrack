//! Pure timer logic. No clock, no IO.

use jiff::SignedDuration;

use super::model::{TimerEvent, TimerInterval, TimerKind, Topic, TopicId};
use crate::core::time::Instant;

/// Turn manual timer events into back-to-back intervals.
///
/// Sorted by (utc, seq) first, so events a few ms out of order are fine.
/// - Start while running another topic closes it at the same instant (switch).
/// - Start of the topic already running is ignored (keeps the earlier start).
/// - Stop with nothing running is ignored.
/// - A start with no stop stays open (`end: None`).
/// - Events after `now` are ignored.
#[must_use]
pub fn intervals(events: &[TimerEvent], now: Instant) -> Vec<TimerInterval> {
    let mut sorted: Vec<&TimerEvent> = events.iter().filter(|e| e.at.utc <= now.utc).collect();
    sorted.sort_by_key(|e| (e.at.utc, e.seq));
    let mut out = Vec::new();
    let mut open: Option<(TopicId, Instant)> = None;
    for e in sorted {
        match (e.kind, open) {
            (TimerKind::Start(t), Some((cur, _))) if t == cur => {}
            (TimerKind::Start(t), cur) => {
                if let Some((topic, start)) = cur {
                    out.push(TimerInterval {
                        topic,
                        start,
                        end: Some(e.at),
                    });
                }
                open = Some((t, e.at));
            }
            (TimerKind::Stop, Some((topic, start))) => {
                out.push(TimerInterval {
                    topic,
                    start,
                    end: Some(e.at),
                });
                open = None;
            }
            (TimerKind::Stop, None) => {}
        }
    }
    if let Some((topic, start)) = open {
        out.push(TimerInterval {
            topic,
            start,
            end: None,
        });
    }
    out
}

/// Topic of the most recent Start, for `lt start` with no argument.
#[must_use]
pub fn last_topic(events: &[TimerEvent]) -> Option<TopicId> {
    events
        .iter()
        .filter_map(|e| match e.kind {
            TimerKind::Start(t) => Some((e.at.utc, e.seq, t)),
            TimerKind::Stop => None,
        })
        .max_by_key(|&(utc, seq, _)| (utc, seq))
        .map(|(_, _, t)| t)
}

/// Outcome of matching typed text against known topics.
#[derive(Debug, PartialEq, Eq)]
pub enum Resolve<'a> {
    Found(&'a Topic),
    Ambiguous(Vec<&'a Topic>),
    New,
}

/// Resolve typed text against known topics: case-insensitive exact match wins,
/// else a unique case-insensitive prefix, else none (caller creates the topic).
#[must_use]
pub fn resolve<'a>(typed: &str, topics: &'a [Topic]) -> Resolve<'a> {
    let typed = typed.to_lowercase();
    if let Some(t) = topics.iter().find(|t| t.name.to_lowercase() == typed) {
        return Resolve::Found(t);
    }
    let mut hits: Vec<&Topic> = topics
        .iter()
        .filter(|t| t.name.to_lowercase().starts_with(&typed))
        .collect();
    match hits.len() {
        0 => Resolve::New,
        1 => hits.pop().map_or(Resolve::New, Resolve::Found),
        _ => Resolve::Ambiguous(hits),
    }
}

/// "1h05m" / "12m" / "0m". Negative durations show as "0m".
#[must_use]
pub fn format_elapsed(d: SignedDuration) -> String {
    let mins = d.as_secs().max(0) / 60;
    let (h, m) = (mins / 60, mins % 60);
    if h > 0 {
        format!("{h}h{m:02}m")
    } else {
        format!("{m}m")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn at(ms: i64) -> Instant {
        Instant {
            utc: jiff::Timestamp::from_millisecond(ms).unwrap(),
            offset: jiff::tz::Offset::UTC,
        }
    }

    fn ev(seq: i64, ms: i64, kind: TimerKind) -> TimerEvent {
        TimerEvent {
            seq,
            at: at(ms),
            kind,
        }
    }

    const A: TopicId = TopicId(1);
    const B: TopicId = TopicId(2);

    fn iv(topic: TopicId, s: i64, e: Option<i64>) -> TimerInterval {
        TimerInterval {
            topic,
            start: at(s),
            end: e.map(at),
        }
    }

    #[test]
    fn switch_without_stop() {
        let evs = [
            ev(1, 0, TimerKind::Start(A)),
            ev(2, 10, TimerKind::Start(B)),
            ev(3, 20, TimerKind::Stop),
        ];
        let r = intervals(&evs, at(100));
        assert_eq!(r, vec![iv(A, 0, Some(10)), iv(B, 10, Some(20))]);
        assert_eq!(r[0].end, Some(r[1].start));
    }

    #[test]
    fn double_start_same_topic() {
        let evs = [
            ev(1, 0, TimerKind::Start(A)),
            ev(2, 5, TimerKind::Start(A)),
            ev(3, 9, TimerKind::Stop),
        ];
        assert_eq!(intervals(&evs, at(100)), vec![iv(A, 0, Some(9))]);
    }

    #[test]
    fn stop_without_start() {
        let evs = [ev(1, 0, TimerKind::Stop), ev(2, 5, TimerKind::Start(A))];
        assert_eq!(intervals(&evs, at(100)), vec![iv(A, 5, None)]);
    }

    #[test]
    fn running_timer() {
        let r = intervals(&[ev(1, 0, TimerKind::Start(A))], at(100));
        assert_eq!(r, vec![iv(A, 0, None)]);
        assert_eq!(r[0].effective_end(at(100)), at(100));
    }

    #[test]
    fn out_of_order_millis() {
        let evs = [
            ev(3, 20, TimerKind::Stop),
            ev(2, 10, TimerKind::Start(B)),
            ev(1, 0, TimerKind::Start(A)),
        ];
        assert_eq!(
            intervals(&evs, at(100)),
            vec![iv(A, 0, Some(10)), iv(B, 10, Some(20))]
        );
    }

    #[test]
    fn events_after_now_ignored() {
        let evs = [ev(1, 0, TimerKind::Start(A)), ev(2, 50, TimerKind::Stop)];
        assert_eq!(intervals(&evs, at(40)), vec![iv(A, 0, None)]);
    }

    #[test]
    fn last_topic_picks_latest_start() {
        assert_eq!(last_topic(&[]), None);
        let evs = [
            ev(2, 10, TimerKind::Start(B)),
            ev(1, 0, TimerKind::Start(A)),
            ev(3, 20, TimerKind::Stop),
        ];
        assert_eq!(last_topic(&evs), Some(B));
    }

    #[test]
    fn resolve_exact_prefix_ambiguous_new() {
        let t = |id, n: &str| Topic {
            id: TopicId(id),
            name: n.to_owned(),
        };
        let ts = [t(1, "Acme"), t(2, "acme-int"), t(3, "Internal")];
        assert_eq!(resolve("ACME", &ts), Resolve::Found(&ts[0]));
        assert_eq!(resolve("int", &ts), Resolve::Found(&ts[2]));
        assert_eq!(resolve("ac", &ts), Resolve::Ambiguous(vec![&ts[0], &ts[1]]));
        assert_eq!(resolve("zzz", &ts), Resolve::New);
    }

    #[test]
    fn format_elapsed_shapes() {
        assert_eq!(format_elapsed(SignedDuration::from_secs(0)), "0m");
        assert_eq!(format_elapsed(SignedDuration::from_secs(12 * 60)), "12m");
        assert_eq!(format_elapsed(SignedDuration::from_secs(65 * 60)), "1h05m");
    }
}
