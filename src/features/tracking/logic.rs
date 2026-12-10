//! Pure timer logic. No clock, no IO.

use jiff::SignedDuration;

use super::model::{
    Error, HintSpan, Note, Slot, TimerEvent, TimerInterval, TimerKind, Topic, TopicId,
};
use crate::core::time::{Cutoff, Instant, day_of};

/// Topic intervals from start/stop only (breaks not applied).
///
/// Sorted by (utc, seq) first, so events a few ms out of order are fine.
/// - Start while running another topic closes it at the same instant (switch).
/// - Start of the topic already running is ignored (keeps the earlier start).
/// - Stop with nothing running is ignored.
/// - A start with no stop stays open (`end: None`).
fn topic_spans(sorted: &[&TimerEvent]) -> Vec<(TopicId, Instant, Option<Instant>)> {
    let mut out = Vec::new();
    let mut open: Option<(TopicId, Instant)> = None;
    for e in sorted {
        match (e.kind, open) {
            (TimerKind::Start(t), Some((cur, _))) if t == cur => {}
            (TimerKind::Start(t), cur) => {
                if let Some((topic, start)) = cur {
                    out.push((topic, start, Some(e.at)));
                }
                open = Some((t, e.at));
            }
            (TimerKind::Stop, Some((topic, start))) => {
                out.push((topic, start, Some(e.at)));
                open = None;
            }
            (
                TimerKind::Stop
                | TimerKind::BreakStart
                | TimerKind::BreakEnd
                | TimerKind::Break { .. }
                | TimerKind::Hint { .. }
                | TimerKind::HintEnd,
                _,
            ) => {}
        }
    }
    if let Some((topic, start)) = open {
        out.push((topic, start, None));
    }
    out
}

/// Break spans, sorted by start and merged where they overlap.
/// - A `Break` event (retroactive) is a span by itself and never pairs with other rows.
/// - `break_start`/`break_end` pair in (utc, seq) order. `break_start` while a break is open is ignored; `break_end` with none open is ignored.
/// - An open break ends at the first Start/Stop recorded after it (higher seq), so
///   `lazytrack start` while on break caps it, but a retroactive break written later is not
///   cut by switches recorded before it.
fn break_spans(sorted: &[&TimerEvent]) -> Vec<(Instant, Option<Instant>)> {
    let mut out = Vec::new();
    let mut open: Option<(Instant, i64)> = None;
    for e in sorted {
        match (e.kind, open) {
            (TimerKind::Break { end }, _) => out.push((e.at, Some(end))),
            (TimerKind::BreakStart, None) => open = Some((e.at, e.seq)),
            (TimerKind::BreakEnd, Some((start, _))) => {
                out.push((start, Some(e.at)));
                open = None;
            }
            (TimerKind::Start(_) | TimerKind::Stop, Some((start, seq))) if e.seq > seq => {
                out.push((start, Some(e.at)));
                open = None;
            }
            _ => {}
        }
    }
    if let Some((start, _)) = open {
        out.push((start, None));
    }
    merge(out)
}

/// Sort spans by start and join overlapping or touching ones; `None` ends run forever.
fn merge(mut spans: Vec<(Instant, Option<Instant>)>) -> Vec<(Instant, Option<Instant>)> {
    spans.sort_by_key(|s| s.0.utc);
    let mut out: Vec<(Instant, Option<Instant>)> = Vec::new();
    for (s, e) in spans {
        if let Some(last) = out.last_mut()
            && last.1.is_none_or(|le| s.utc <= le.utc)
        {
            if let Some(le) = last.1 {
                last.1 = e.filter(|e| e.utc < le.utc).map_or(e, |_| Some(le));
            }
            continue;
        }
        out.push((s, e));
    }
    out
}

fn sorted_until(events: &[TimerEvent], now: Instant) -> Vec<&TimerEvent> {
    let mut sorted: Vec<&TimerEvent> = events.iter().filter(|e| e.at.utc <= now.utc).collect();
    sorted.sort_by_key(|e| (e.at.utc, e.seq));
    sorted
}

/// Turn manual timer events into intervals sorted by start.
///
/// Topic time comes from start/stop (see `topic_spans`); break spans (see `break_spans`)
/// are cut out of it and emitted as `Slot::Break`, so ending a break resumes the topic
/// underneath. Events after `now` are ignored.
#[must_use]
pub fn intervals(events: &[TimerEvent], now: Instant) -> Vec<TimerInterval> {
    let sorted = sorted_until(events, now);
    let breaks = break_spans(&sorted);
    let mut out: Vec<TimerInterval> = breaks
        .iter()
        .map(|&(start, end)| TimerInterval {
            what: Slot::Break,
            start,
            end,
        })
        .collect();
    let before = |a: Instant, b: Option<Instant>| b.is_none_or(|b| a.utc < b.utc);
    for (topic, s, e) in topic_spans(&sorted) {
        let mut cur = Some(s);
        for &(bs, be) in &breaks {
            let Some(c) = cur else { break };
            if !(before(bs, e) && before(c, be)) {
                continue;
            }
            if bs.utc > c.utc {
                out.push(TimerInterval {
                    what: Slot::Topic(topic),
                    start: c,
                    end: Some(bs),
                });
            }
            cur = be;
        }
        if let Some(c) = cur
            && before(c, e)
        {
            out.push(TimerInterval {
                what: Slot::Topic(topic),
                start: c,
                end: e,
            });
        }
    }
    out.retain(|i| i.end != Some(i.start));
    out.sort_by_key(|i| i.start.utc);
    out
}

/// Away at least this long ends an open hint at the away start (decision: 30 min), the
/// same bound that cuts a timer.
pub const HINT_AWAY_END: SignedDuration = SignedDuration::from_mins(30);

/// Context hint spans up to `now`, sorted by start (spec S5). A hint ends at the first
/// of: another hint, a `HintEnd`, any timer `Start`, a break (start or recorded), the
/// start of an away span of at least [`HINT_AWAY_END`], the next day cutoff. A stop
/// does not end it, and nothing resumes it. Empty spans are dropped.
#[must_use]
pub fn hint_spans(
    events: &[TimerEvent],
    away: &[(Instant, Instant)],
    cutoff: Cutoff,
    now: Instant,
) -> Vec<HintSpan> {
    let mut raw: Vec<HintSpan> = Vec::new();
    let mut open: Option<HintSpan> = None;
    for e in sorted_until(events, now) {
        let ends = matches!(
            e.kind,
            TimerKind::Hint { .. }
                | TimerKind::HintEnd
                | TimerKind::Start(_)
                | TimerKind::BreakStart
                | TimerKind::Break { .. }
        );
        if ends && let Some(mut h) = open.take() {
            h.end = e.at;
            raw.push(h);
        }
        if let TimerKind::Hint { topic, note_id } = e.kind {
            open = Some(HintSpan {
                id: e.seq,
                start: e.at,
                end: now,
                topic,
                note_id,
            });
        }
    }
    raw.extend(open);
    raw.into_iter()
        .filter_map(|mut h| {
            if let Some(c) = next_cutoff(h.start, cutoff)
                && c.utc < h.end.utc
            {
                h.end = c;
            }
            if let Some(&(a, _)) = away.iter().find(|&&(a, b)| {
                a.utc.duration_until(b.utc) >= HINT_AWAY_END
                    && a.utc < h.end.utc
                    && b.utc > h.start.utc
            }) {
                h.end = if a.utc > h.start.utc { a } else { h.start };
            }
            (h.start.utc < h.end.utc).then_some(h)
        })
        .collect()
}

/// The first day cutoff strictly after `at`, in `at`'s offset.
fn next_cutoff(at: Instant, cutoff: Cutoff) -> Option<Instant> {
    let day = day_of(at, cutoff).0.tomorrow().ok()?;
    let utc = at.offset.to_timestamp(day.to_datetime(cutoff.0)).ok()?;
    Some(Instant {
        utc,
        offset: at.offset,
    })
}

/// The topic whose timer is running at `now` (also while on break), with its start.
#[must_use]
pub fn running_topic(events: &[TimerEvent], now: Instant) -> Option<(TopicId, Instant)> {
    topic_spans(&sorted_until(events, now))
        .into_iter()
        .last()
        .filter(|(_, _, end)| end.is_none())
        .map(|(t, s, _)| (t, s))
}

/// Topic of the most recent Start, for `lazytrack start` with no argument.
#[must_use]
pub fn last_topic(events: &[TimerEvent]) -> Option<TopicId> {
    events
        .iter()
        .filter_map(|e| match e.kind {
            TimerKind::Start(t) => Some((e.at.utc, e.seq, t)),
            _ => None,
        })
        .max_by_key(|&(utc, seq, _)| (utc, seq))
        .map(|(_, _, t)| t)
}

/// Index of the interval a note at `at` falls in (`start <= at < end`).
/// A note exactly on a boundary belongs to the later interval.
#[must_use]
pub fn note_slot(intervals: &[TimerInterval], at: Instant, now: Instant) -> Option<usize> {
    intervals
        .iter()
        .rposition(|i| i.start.utc <= at.utc && at.utc < i.effective_end(now).utc)
}

/// `HH:MM` or `H:MM` as the most recent past occurrence in `now`'s offset.
pub fn parse_hm(text: &str) -> Result<jiff::civil::Time, Error> {
    let bad = || Error::BadTime(text.to_owned());
    let (h, m) = text.trim().split_once(':').ok_or_else(bad)?;
    if m.len() != 2 || h.is_empty() || h.len() > 2 {
        return Err(bad());
    }
    let h: i8 = h.parse().map_err(|_| bad())?;
    let m: i8 = m.parse().map_err(|_| bad())?;
    jiff::civil::Time::new(h, m, 0, 0).map_err(|_| bad())
}

pub fn parse_clock(text: &str, now: Instant) -> Result<Instant, Error> {
    let time = parse_hm(text)?;
    let date = now.offset.to_datetime(now.utc).date();
    let mut utc = now.offset.to_timestamp(date.to_datetime(time))?;
    if utc > now.utc {
        utc = utc.checked_sub(SignedDuration::from_hours(24))?;
    }
    Ok(Instant {
        utc,
        offset: now.offset,
    })
}

/// `HH:MM` for `lazytrack start --at`: that clock time on `now`'s local date. A time later
/// than now means yesterday only while `now` is still before the day cutoff (the same
/// tracking day, after midnight); otherwise it is the future and rejected, unlike
/// [`parse_clock`], which silently wraps 24 hours. Like `parse_clock` it uses `now`'s
/// fixed offset, so on a DST switch night a time across the switch is off by the shift.
pub fn parse_start_at(text: &str, now: Instant, cutoff: Cutoff) -> Result<Instant, Error> {
    parse_past(text, now, cutoff).map_err(|e| match e {
        Error::TimeFuture => Error::StartFuture,
        e => e,
    })
}

/// `HH:MM` in the past, by the [`parse_start_at`] rule: later than now is yesterday
/// only before the day cutoff, else [`Error::TimeFuture`]; before the previous
/// tracking day began is [`Error::StartTooEarly`].
pub fn parse_past(text: &str, now: Instant, cutoff: Cutoff) -> Result<Instant, Error> {
    let time = parse_hm(text)?;
    let local = now.offset.to_datetime(now.utc);
    let mut utc = now.offset.to_timestamp(local.date().to_datetime(time))?;
    if utc > now.utc && local.time() < cutoff.0 {
        utc = utc.checked_sub(SignedDuration::from_hours(24))?;
    }
    let at = Instant {
        utc,
        offset: now.offset,
    };
    check_start_at(at, now, cutoff).map_err(|e| match e {
        Error::StartFuture => Error::TimeFuture,
        e => e,
    })?;
    Ok(at)
}

/// A backdated start must lie between the previous tracking day's start and now.
pub fn check_start_at(at: Instant, now: Instant, cutoff: Cutoff) -> Result<(), Error> {
    if at.utc > now.utc {
        return Err(Error::StartFuture);
    }
    let today = day_of(now, cutoff).0;
    let earliest = now
        .offset
        .to_timestamp(today.yesterday()?.to_datetime(cutoff.0))?;
    if at.utc < earliest {
        return Err(Error::StartTooEarly);
    }
    Ok(())
}

/// `HH:MM-HH:MM topic` for an inserted past entry: the range (start as [`parse_past`],
/// end as [`parse_clock_after`]) and the trimmed topic name.
pub fn parse_insert(
    text: &str,
    now: Instant,
    cutoff: Cutoff,
) -> Result<(Instant, Instant, &str), Error> {
    let bad = || Error::BadInsert(text.to_owned());
    let (range, name) = text
        .trim()
        .split_once(char::is_whitespace)
        .ok_or_else(bad)?;
    let (a, b) = range.split_once('-').ok_or_else(bad)?;
    let name = name.trim();
    if name.is_empty() {
        return Err(bad());
    }
    let start = parse_past(a, now, cutoff)?;
    Ok((start, parse_clock_after(b, start, now)?, name))
}

/// First occurrence of `HH:MM` strictly after `after` (in `after`'s offset).
/// [`Error::FutureEnd`] when that is later than `now`.
pub fn parse_clock_after(text: &str, after: Instant, now: Instant) -> Result<Instant, Error> {
    let time = parse_hm(text)?;
    let date = after.offset.to_datetime(after.utc).date();
    let mut utc = after.offset.to_timestamp(date.to_datetime(time))?;
    if utc <= after.utc {
        utc = utc.checked_add(SignedDuration::from_hours(24))?;
    }
    if utc > now.utc {
        return Err(Error::FutureEnd);
    }
    Ok(Instant {
        utc,
        offset: after.offset,
    })
}

/// Latest manual event or note strictly after `since`.
#[must_use]
pub fn last_activity(events: &[TimerEvent], notes: &[Note], since: Instant) -> Option<Instant> {
    events
        .iter()
        .map(|e| e.at)
        .chain(notes.iter().map(|n| n.at))
        .filter(|a| a.utc > since.utc)
        .max_by_key(|a| a.utc)
}

/// A break length like `30m` or `1h15m`: more than zero, at most 24h.
pub fn parse_duration(text: &str) -> Result<SignedDuration, Error> {
    match text.trim().parse::<SignedDuration>() {
        Ok(d) if d.is_positive() && d <= SignedDuration::from_hours(24) => Ok(d),
        _ => Err(Error::BadDuration(text.to_owned())),
    }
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
    let typed = crate::core::fold_name(typed);
    if let Some(t) = topics
        .iter()
        .find(|t| crate::core::fold_name(&t.name) == typed)
    {
        return Resolve::Found(t);
    }
    let mut hits: Vec<&Topic> = topics
        .iter()
        .filter(|t| crate::core::fold_name(&t.name).starts_with(&typed))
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

/// Topics matching `query` for the picker, best first: exact, then prefix, then
/// substring (case-insensitive). Ties break by position in `recent`, then name.
/// An empty query keeps every topic.
#[must_use]
pub fn rank_topics<'a>(query: &str, topics: &'a [Topic], recent: &[TopicId]) -> Vec<&'a Topic> {
    let q = crate::core::fold_name(query.trim());
    let mut ranked: Vec<(u8, usize, String, &Topic)> = topics
        .iter()
        .filter_map(|t| {
            let name = crate::core::fold_name(&t.name);
            let group = if q.is_empty() || name == q {
                0
            } else if name.starts_with(&q) {
                1
            } else if name.contains(&q) {
                2
            } else {
                return None;
            };
            let pos = recent.iter().position(|r| *r == t.id).unwrap_or(usize::MAX);
            Some((group, pos, name, t))
        })
        .collect();
    ranked.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
    ranked.into_iter().map(|(_, _, _, t)| t).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn clock_after_crosses_midnight() {
        let utc = |t: &str| Instant {
            utc: t.parse().unwrap(),
            offset: jiff::tz::Offset::UTC,
        };
        let start = utc("2026-03-09T17:00:00Z");
        let now = utc("2026-03-10T09:00:00Z");
        assert_eq!(
            parse_clock_after("18:30", start, now).unwrap(),
            utc("2026-03-09T18:30:00Z")
        );
        assert_eq!(
            parse_clock_after("08:00", start, now).unwrap(),
            utc("2026-03-10T08:00:00Z")
        );
        assert!(matches!(
            parse_clock_after("09:30", start, now),
            Err(Error::FutureEnd)
        ));
    }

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
            what: Slot::Topic(topic),
            start: at(s),
            end: e.map(at),
        }
    }

    fn brk(s: i64, e: Option<i64>) -> TimerInterval {
        TimerInterval {
            what: Slot::Break,
            start: at(s),
            end: e.map(at),
        }
    }

    const M: i64 = 60_000;

    fn hint(seq: i64, ms: i64, t: TopicId) -> TimerEvent {
        ev(
            seq,
            ms,
            TimerKind::Hint {
                topic: t,
                note_id: None,
            },
        )
    }

    fn spans(evs: &[TimerEvent], away: &[(i64, i64)], now: i64) -> Vec<(i64, i64, i64)> {
        let away: Vec<(Instant, Instant)> = away.iter().map(|&(a, b)| (at(a), at(b))).collect();
        hint_spans(evs, &away, crate::core::time::DEFAULT_DAY_CUTOFF, at(now))
            .iter()
            .map(|h| {
                (
                    h.id,
                    h.start.utc.as_millisecond(),
                    h.end.utc.as_millisecond(),
                )
            })
            .collect()
    }

    /// 2026-03-10 10:00 UTC.
    const D: i64 = 1_773_136_800_000;

    #[test]
    fn hint_ends_at_next_hint() {
        let evs = [hint(1, D, A), hint(2, D + 10 * M, B)];
        assert_eq!(
            spans(&evs, &[], D + 20 * M),
            vec![(1, D, D + 10 * M), (2, D + 10 * M, D + 20 * M)]
        );
    }

    #[test]
    fn timer_ends_hint() {
        let evs = [
            hint(1, D, A),
            ev(2, D + 5 * M, TimerKind::Start(B)),
            ev(3, D + 9 * M, TimerKind::Stop),
        ];
        // Not resumed after the stop.
        assert_eq!(spans(&evs, &[], D + 20 * M), vec![(1, D, D + 5 * M)]);
        // A stop alone does not end it.
        let evs = [hint(1, D, A), ev(2, D + 5 * M, TimerKind::Stop)];
        assert_eq!(spans(&evs, &[], D + 20 * M), vec![(1, D, D + 20 * M)]);
    }

    #[test]
    fn break_ends_hint() {
        let evs = [hint(1, D, A), ev(2, D + 5 * M, TimerKind::BreakStart)];
        assert_eq!(spans(&evs, &[], D + 20 * M), vec![(1, D, D + 5 * M)]);
        let evs = [
            hint(1, D, A),
            ev(2, D + 7 * M, TimerKind::Break { end: at(D + 9 * M) }),
        ];
        assert_eq!(spans(&evs, &[], D + 20 * M), vec![(1, D, D + 7 * M)]);
    }

    #[test]
    fn hint_ends_after_long_away() {
        let evs = [hint(1, D, A)];
        let short = [(D + 10 * M, D + 39 * M)];
        assert_eq!(spans(&evs, &short, D + 60 * M), vec![(1, D, D + 60 * M)]);
        let long = [(D + 10 * M, D + 41 * M)];
        assert_eq!(spans(&evs, &long, D + 60 * M), vec![(1, D, D + 10 * M)]);
        // Exactly 30 min ends it, as it cuts a timer.
        let exact = [(D + 10 * M, D + 40 * M)];
        assert_eq!(spans(&evs, &exact, D + 60 * M), vec![(1, D, D + 10 * M)]);
    }

    #[test]
    fn hint_ends_at_cutoff() {
        // 23:00 UTC; the next 04:00 cutoff is 5 h later.
        let late = D + 13 * 60 * M;
        let evs = [hint(1, late, A)];
        assert_eq!(
            spans(&evs, &[], late + 8 * 60 * M),
            vec![(1, late, late + 5 * 60 * M)]
        );
    }

    #[test]
    fn open_hint_runs_to_now() {
        let evs = [hint(1, D, A)];
        assert_eq!(spans(&evs, &[], D + 3 * M), vec![(1, D, D + 3 * M)]);
        assert_eq!(spans(&evs, &[], D - M), vec![]);
    }

    #[test]
    fn hint_end_event_ends_hint() {
        let evs = [hint(1, D, A), ev(2, D + 4 * M, TimerKind::HintEnd)];
        assert_eq!(spans(&evs, &[], D + 20 * M), vec![(1, D, D + 4 * M)]);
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
    fn break_splits_timer() {
        let evs = [
            ev(1, 0, TimerKind::Start(A)),
            ev(2, 10, TimerKind::BreakStart),
            ev(3, 20, TimerKind::BreakEnd),
        ];
        assert_eq!(
            intervals(&evs, at(100)),
            vec![iv(A, 0, Some(10)), brk(10, Some(20)), iv(A, 20, None)]
        );
    }

    #[test]
    fn break_without_timer() {
        let evs = [
            ev(1, 10, TimerKind::BreakStart),
            ev(2, 20, TimerKind::BreakEnd),
        ];
        assert_eq!(intervals(&evs, at(100)), vec![brk(10, Some(20))]);
    }

    #[test]
    fn retro_break_overlaps_two_topics() {
        let evs = [
            ev(1, 0, TimerKind::Start(A)),
            ev(2, 45, TimerKind::Start(B)),
            ev(3, 30, TimerKind::BreakStart),
            ev(4, 60, TimerKind::BreakEnd),
        ];
        assert_eq!(
            intervals(&evs, at(100)),
            vec![iv(A, 0, Some(30)), brk(30, Some(60)), iv(B, 60, None)]
        );
    }

    #[test]
    fn unterminated_break_runs() {
        let evs = [
            ev(1, 0, TimerKind::Start(A)),
            ev(2, 10, TimerKind::BreakStart),
        ];
        assert_eq!(
            intervals(&evs, at(50)),
            vec![iv(A, 0, Some(10)), brk(10, None)]
        );
    }

    #[test]
    fn start_caps_open_break() {
        let evs = [
            ev(1, 0, TimerKind::Start(A)),
            ev(2, 10, TimerKind::BreakStart),
            ev(3, 30, TimerKind::Start(B)),
        ];
        assert_eq!(
            intervals(&evs, at(100)),
            vec![iv(A, 0, Some(10)), brk(10, Some(30)), iv(B, 30, None)]
        );
    }

    #[test]
    fn stop_during_break() {
        let evs = [
            ev(1, 0, TimerKind::Start(A)),
            ev(2, 10, TimerKind::BreakStart),
            ev(3, 30, TimerKind::Stop),
        ];
        assert_eq!(
            intervals(&evs, at(100)),
            vec![iv(A, 0, Some(10)), brk(10, Some(30))]
        );
    }

    #[test]
    fn note_slot_picks_interval() {
        let ivs = [iv(A, 10, Some(20)), brk(20, Some(30)), iv(A, 30, None)];
        let now = at(100);
        assert_eq!(note_slot(&ivs, at(15), now), Some(0));
        assert_eq!(note_slot(&ivs, at(20), now), Some(1));
        assert_eq!(note_slot(&ivs, at(35), now), Some(2));
        assert_eq!(note_slot(&ivs, at(5), now), None);
    }

    fn local(utc: &str) -> Instant {
        Instant {
            utc: utc.parse().unwrap(),
            offset: jiff::tz::offset(1),
        }
    }

    #[test]
    fn clock_time_today() {
        let r = parse_clock("12:15", local("2026-03-10T12:00:00Z")).unwrap();
        assert_eq!(r, local("2026-03-10T11:15:00Z"));
        let r = parse_clock("9:30", local("2026-03-10T12:00:00Z")).unwrap();
        assert_eq!(r, local("2026-03-10T08:30:00Z"));
    }

    #[test]
    fn clock_time_wraps_to_yesterday() {
        // now 00:10 local on 03-10; 23:50 means 03-09 23:50 local.
        let r = parse_clock("23:50", local("2026-03-09T23:10:00Z")).unwrap();
        assert_eq!(r, local("2026-03-09T22:50:00Z"));
    }

    #[test]
    fn start_at_today_and_after_midnight() {
        let cutoff = crate::core::time::DEFAULT_DAY_CUTOFF;
        // 10:30 local; 9:30 is today.
        let now = local("2026-03-10T09:30:00Z");
        let r = parse_start_at("9:30", now, cutoff).unwrap();
        assert_eq!(r, local("2026-03-10T08:30:00Z"));
        // 00:30 local, still yesterday's tracking day: 23:00 is yesterday.
        let now = local("2026-03-09T23:30:00Z");
        let r = parse_start_at("23:00", now, cutoff).unwrap();
        assert_eq!(r, local("2026-03-09T22:00:00Z"));
    }

    #[test]
    fn start_at_rejects_future_and_too_early() {
        let cutoff = crate::core::time::DEFAULT_DAY_CUTOFF;
        // 23:00 at 10:30 is the future, not yesterday 23:00.
        let now = local("2026-03-10T09:30:00Z");
        assert!(matches!(
            parse_start_at("23:00", now, cutoff),
            Err(Error::StartFuture)
        ));
        // Previous tracking day starts 03-09 04:00 local.
        assert!(check_start_at(local("2026-03-09T03:00:00Z"), now, cutoff).is_ok());
        assert!(matches!(
            check_start_at(local("2026-03-09T02:59:00Z"), now, cutoff),
            Err(Error::StartTooEarly)
        ));
    }

    const CUT: Cutoff = crate::core::time::DEFAULT_DAY_CUTOFF;

    #[test]
    fn past_rejects_a_later_clock_time_after_the_cutoff() {
        // 10:30 local: 23:00 is not silently yesterday.
        let now = local("2026-03-10T09:30:00Z");
        assert!(matches!(
            parse_past("23:00", now, CUT),
            Err(Error::TimeFuture)
        ));
        assert!(matches!(
            parse_insert("23:00-23:30 x", now, CUT),
            Err(Error::TimeFuture)
        ));
        // 00:30 local, still yesterday's tracking day: 23:00 is yesterday.
        let now = local("2026-03-09T23:30:00Z");
        assert_eq!(
            parse_past("23:00", now, CUT).unwrap(),
            local("2026-03-09T22:00:00Z")
        );
    }

    #[test]
    fn insert_parses_range_and_name() {
        let now = local("2026-03-10T12:00:00Z");
        let (s, e, n) = parse_insert(" 10:00-11:30  acme web ", now, CUT).unwrap();
        assert_eq!(
            (s, e, n),
            (
                local("2026-03-10T09:00:00Z"),
                local("2026-03-10T10:30:00Z"),
                "acme web"
            )
        );
        for t in ["10:00-11:00", "10:00 acme", "acme"] {
            assert!(
                matches!(parse_insert(t, now, CUT), Err(Error::BadInsert(_))),
                "{t}"
            );
        }
        assert!(matches!(
            parse_insert("12:30-14:00 x", local("2026-03-10T12:00:00Z"), CUT),
            Err(Error::FutureEnd)
        ));
    }

    #[test]
    fn clock_rejects() {
        let now = local("2026-03-10T12:00:00Z");
        for t in ["25:00", "abc", "", "12:5", "12:60"] {
            assert!(matches!(parse_clock(t, now), Err(Error::BadTime(_))), "{t}");
        }
    }

    #[test]
    fn duration_parses_and_rejects() {
        assert_eq!(parse_duration("30m").unwrap().as_secs(), 1800);
        assert_eq!(parse_duration("1h30m").unwrap().as_secs(), 5400);
        for t in ["0m", "abc", "25h", "-5m"] {
            assert!(
                matches!(parse_duration(t), Err(Error::BadDuration(_))),
                "{t}"
            );
        }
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

    fn topics(names: &[&str]) -> Vec<Topic> {
        names
            .iter()
            .zip(1..)
            .map(|(n, i)| Topic {
                id: TopicId(i),
                name: (*n).to_owned(),
            })
            .collect()
    }

    fn names(ranked: &[&Topic]) -> Vec<String> {
        ranked.iter().map(|t| t.name.clone()).collect()
    }

    #[test]
    fn rank_empty_query_recent_first() {
        let ts = topics(&["a", "b", "c"]);
        let r = rank_topics("", &ts, &[TopicId(3), TopicId(1)]);
        assert_eq!(names(&r), ["c", "a", "b"]);
    }

    #[test]
    fn rank_exact_before_prefix_before_substring() {
        let ts = topics(&["rapid", "api-docs", "api"]);
        assert_eq!(
            names(&rank_topics("API", &ts, &[])),
            ["api", "api-docs", "rapid"]
        );
    }

    #[test]
    fn rank_drops_non_matches() {
        assert_eq!(
            rank_topics("zz", &topics(&["a", "b"]), &[]),
            Vec::<&Topic>::new()
        );
    }

    #[test]
    fn rank_recent_breaks_ties() {
        let ts = topics(&["web-a", "web-b"]);
        assert_eq!(
            names(&rank_topics("web", &ts, &[TopicId(2)])),
            ["web-b", "web-a"]
        );
    }
}
