//! Pure override application. No clock, no IO.

use super::model::{Action, Override, Span};
use crate::core::time::Instant;
use crate::features::tracking::{Slot, TimerInterval};

/// Close running intervals at `now` and drop zero-length ones.
#[must_use]
pub fn closed(intervals: &[TimerInterval], now: Instant) -> Vec<Span> {
    intervals
        .iter()
        .map(|i| Span {
            what: i.what,
            start: i.start,
            end: i.effective_end(now),
        })
        .filter(|s| s.start.utc < s.end.utc)
        .collect()
}

/// Lay `overrides` over `spans`, oldest first by `(batch, id)`.
///
/// Each override cuts its range out of the current spans (outside pieces stay),
/// then `Topic`/`Break` fill the range; `Delete` leaves it empty. Adjacent
/// spans are never merged, so a cut stays visible. Result sorted by start.
#[must_use]
pub fn apply_overrides(spans: &[Span], overrides: &[Override]) -> Vec<Span> {
    let mut ordered: Vec<&Override> = overrides.iter().collect();
    ordered.sort_by_key(|o| (o.batch, o.id));
    let mut out: Vec<Span> = spans.to_vec();
    for o in ordered {
        if o.action == Action::DropAgent {
            continue;
        }
        let mut next = Vec::with_capacity(out.len() + 2);
        for s in out {
            if s.end.utc <= o.start.utc || s.start.utc >= o.end.utc {
                next.push(s);
                continue;
            }
            if s.start.utc < o.start.utc {
                next.push(Span { end: o.start, ..s });
            }
            if s.end.utc > o.end.utc {
                next.push(Span { start: o.end, ..s });
            }
        }
        let what = match o.action {
            Action::Topic(t) | Action::Timer(t) => Some(Slot::Topic(t)),
            Action::Break => Some(Slot::Break),
            Action::Delete | Action::DropAgent => None,
        };
        if let Some(what) = what {
            next.push(Span {
                what,
                start: o.start,
                end: o.end,
            });
        }
        out = next;
    }
    out.sort_by_key(|s| s.start.utc);
    out
}

/// Join touching spans of the same slot whose boundary is exactly `seam` (the running
/// timer's start event), so a backdated start (`timer` override, then the timer event)
/// reads as one row. Other boundaries stay, so a cut stays visible. Input sorted by start.
#[must_use]
pub fn join_at(spans: &[Span], seam: Instant) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::with_capacity(spans.len());
    for s in spans {
        if let Some(last) = out.last_mut()
            && last.what == s.what
            && last.end.utc == s.start.utc
            && s.start.utc == seam.utc
        {
            last.end = s.end;
            continue;
        }
        out.push(*s);
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::features::tracking::TopicId;

    const H: i64 = 3_600_000;
    const A: Slot = Slot::Topic(TopicId(1));
    const B: Slot = Slot::Topic(TopicId(2));

    fn at(ms: i64) -> Instant {
        Instant {
            utc: jiff::Timestamp::from_millisecond(ms).unwrap(),
            offset: jiff::tz::Offset::UTC,
        }
    }

    fn span(what: Slot, s: i64, e: i64) -> Span {
        Span {
            what,
            start: at(s),
            end: at(e),
        }
    }

    fn ov(id: i64, created: i64, s: i64, e: i64, action: Action) -> Override {
        Override {
            id,
            start: at(s),
            end: at(e),
            action,
            batch: created,
        }
    }

    #[test]
    fn join_at_joins_only_at_the_seam() {
        let got = join_at(
            &[
                span(A, 8 * H, 9 * H),
                span(A, 9 * H, 10 * H),
                span(A, 10 * H, 11 * H),
                span(B, 11 * H, 12 * H),
            ],
            at(10 * H),
        );
        assert_eq!(
            got,
            vec![
                span(A, 8 * H, 9 * H),
                span(A, 9 * H, 11 * H),
                span(B, 11 * H, 12 * H)
            ]
        );
    }

    #[test]
    fn half_override_splits() {
        let got = apply_overrides(
            &[span(A, 9 * H, 11 * H)],
            &[ov(1, 0, 10 * H, 11 * H, Action::of(B))],
        );
        assert_eq!(got, vec![span(A, 9 * H, 10 * H), span(B, 10 * H, 11 * H)]);
    }

    #[test]
    fn later_override_wins() {
        let base = [span(A, 9 * H, 12 * H)];
        let first = ov(1, 10, 9 * H, 11 * H, Action::of(B));
        let second = ov(2, 20, 10 * H, 12 * H, Action::Break);
        let want = vec![span(B, 9 * H, 10 * H), span(Slot::Break, 10 * H, 12 * H)];
        assert_eq!(apply_overrides(&base, &[first, second]), want);
        assert_eq!(apply_overrides(&base, &[second, first]), want);
    }

    #[test]
    fn override_spanning_midnight() {
        let got = apply_overrides(
            &[span(A, 22 * H, 26 * H)],
            &[ov(1, 0, 23 * H + H / 2, 24 * H + H / 2, Action::Break)],
        );
        assert_eq!(
            got,
            vec![
                span(A, 22 * H, 23 * H + H / 2),
                span(Slot::Break, 23 * H + H / 2, 24 * H + H / 2),
                span(A, 24 * H + H / 2, 26 * H),
            ]
        );
    }

    #[test]
    fn override_partly_outside() {
        let got = apply_overrides(
            &[span(A, 9 * H, 10 * H)],
            &[ov(1, 0, 9 * H + H / 2, 11 * H, Action::of(B))],
        );
        assert_eq!(
            got,
            vec![
                span(A, 9 * H, 9 * H + H / 2),
                span(B, 9 * H + H / 2, 11 * H)
            ]
        );
    }

    #[test]
    fn delete_over_empty_noop() {
        let base = [span(A, 9 * H, 10 * H)];
        assert_eq!(
            apply_overrides(&base, &[ov(1, 0, 11 * H, 12 * H, Action::Delete)]),
            base.to_vec()
        );
    }

    #[test]
    fn drop_agent_keeps_timer_span() {
        let base = [span(A, 9 * H, 11 * H)];
        assert_eq!(
            apply_overrides(&base, &[ov(1, 0, 9 * H, 10 * H, Action::DropAgent)]),
            base.to_vec()
        );
    }

    #[test]
    fn cut_keeps_two_spans() {
        let got = apply_overrides(
            &[span(A, 9 * H, 11 * H)],
            &[
                ov(1, 0, 9 * H, 10 * H, Action::of(A)),
                ov(2, 0, 10 * H, 11 * H, Action::of(A)),
            ],
        );
        assert_eq!(got, vec![span(A, 9 * H, 10 * H), span(A, 10 * H, 11 * H)]);
    }
}
