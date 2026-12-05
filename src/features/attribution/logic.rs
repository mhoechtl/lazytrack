//! Pure attribution: slice the day at every boundary and split each slice by weight.
//! No clock, no IO.

use std::collections::BTreeMap;

use jiff::ToSpan;

use super::model::{
    AgentTurn, Allocation, Block, Interval, OverrideAction, RangeOverride, TopicKey, Weights,
};
use crate::core::time::{Cutoff, Instant, day_of};

/// Whole seconds since the epoch, floored.
fn sec(i: Instant) -> i64 {
    i.utc.as_millisecond().div_euclid(1000)
}

fn at(s: i64, offset: jiff::tz::Offset) -> Instant {
    Instant {
        utc: jiff::Timestamp::from_second(s).unwrap_or(jiff::Timestamp::UNIX_EPOCH),
        offset,
    }
}

/// Day-cutoff instants strictly inside `(start, end)`, in `start`'s offset.
fn cutoffs_inside(start: Instant, end: i64, cutoff: Cutoff) -> Vec<i64> {
    let mut out = Vec::new();
    let mut day = day_of(start, cutoff).0;
    loop {
        let Ok(next) = day.checked_add(1.day()) else {
            break;
        };
        let Ok(ts) = start.offset.to_timestamp(next.to_datetime(cutoff.0)) else {
            break;
        };
        let s = ts.as_second();
        if s >= end {
            break;
        }
        if s > sec(start) {
            out.push(s);
        }
        day = next;
    }
    out
}

/// Remainder order without a foreground claimant: ascending topic id, unsorted last.
fn order_key(k: TopicKey) -> (bool, i64) {
    (k.is_none(), k.unwrap_or(0))
}

struct Claim {
    weight: u64,
    evidence: Vec<String>,
}

/// Merge foreground and background into claimants; same topic keeps the higher weight.
fn claimants(
    fg: Option<(i64, &str)>,
    bg: BTreeMap<TopicKey, Vec<String>>,
    w: Weights,
) -> BTreeMap<TopicKey, Claim> {
    let mut claims: BTreeMap<TopicKey, Claim> = BTreeMap::new();
    if let Some((t, ev)) = fg {
        claims.insert(
            Some(t),
            Claim {
                weight: u64::from(w.foreground),
                evidence: vec![ev.to_owned()],
            },
        );
    }
    for (k, ids) in bg {
        let c = claims.entry(k).or_insert(Claim {
            weight: 0,
            evidence: Vec::new(),
        });
        c.weight = c.weight.max(u64::from(w.background));
        c.evidence.extend(ids);
    }
    claims
}

/// Integer shares of a `len`-second slice; `None` when nobody claims it.
fn split(
    claims: &BTreeMap<TopicKey, Claim>,
    fg: Option<i64>,
    len: i64,
) -> Option<BTreeMap<TopicKey, u64>> {
    let total: u64 = claims.values().map(|c| c.weight).sum();
    if total == 0 {
        return None;
    }
    let len = u64::try_from(len).unwrap_or(0);
    let mut shares: BTreeMap<TopicKey, u64> = claims
        .iter()
        .map(|(k, c)| (*k, len * c.weight / total))
        .collect();
    let mut left = len - shares.values().sum::<u64>();
    if let Some(t) = fg {
        if let Some(s) = shares.get_mut(&Some(t)) {
            *s += left;
        }
    } else {
        let mut keys: Vec<TopicKey> = shares.keys().copied().collect();
        keys.sort_by_key(|k| order_key(*k));
        for k in keys.iter().cycle() {
            if left == 0 {
                break;
            }
            if let Some(s) = shares.get_mut(k) {
                *s += 1;
            }
            left -= 1;
        }
    }
    Some(shares)
}

/// Split the day into allocations.
///
/// Every boundary (floored to the second) of every input, plus each day cutoff,
/// cuts a slice. Per slice the foreground claimant is the timer topic unless a
/// break covers it; background claimants are the topics of covering turns (same
/// topic merges). Overrides apply last, oldest first. Shares are
/// `floor(len * w / W)`; leftover seconds go to the foreground topic, or with no
/// foreground one each in ascending topic order (unsorted last).
#[must_use]
pub fn allocate(
    fg: &[Interval],
    breaks: &[(Instant, Instant)],
    turns: &[AgentTurn],
    overrides: &[RangeOverride],
    w: Weights,
    cutoff: Cutoff,
) -> Vec<Allocation> {
    let mut edges: Vec<(Instant, Instant)> = Vec::new();
    edges.extend(fg.iter().map(|i| (i.start, i.end)));
    edges.extend(breaks.iter().copied());
    edges.extend(turns.iter().map(|t| (t.start, t.end)));
    edges.extend(overrides.iter().map(|o| (o.start, o.end)));
    // Point -> offset of the first input that put it there.
    let mut points: BTreeMap<i64, jiff::tz::Offset> = BTreeMap::new();
    for (s, e) in &edges {
        let (a, b) = (sec(*s), sec(*e));
        if a >= b {
            continue;
        }
        points.entry(a).or_insert(s.offset);
        points.entry(b).or_insert(e.offset);
        for c in cutoffs_inside(*s, b, cutoff) {
            points.entry(c).or_insert(s.offset);
        }
    }
    let mut ordered: Vec<&RangeOverride> = overrides.iter().collect();
    ordered.sort_by_key(|o| o.order);
    let covers = |s: Instant, e: Instant, a: i64, b: i64| sec(s) <= a && b <= sec(e);
    let pts: Vec<(i64, jiff::tz::Offset)> = points.into_iter().collect();
    let mut out = Vec::new();
    for pair in pts.windows(2) {
        let [(a, off), (b, _)] = pair else { continue };
        let (a, b) = (*a, *b);
        let on_break = breaks.iter().any(|(s, e)| covers(*s, *e, a, b));
        let mut fg_topic = fg
            .iter()
            .find(|i| covers(i.start, i.end, a, b))
            .filter(|_| !on_break)
            .map(|i| (i.topic, "timer"));
        let mut bg: BTreeMap<TopicKey, Vec<String>> = BTreeMap::new();
        for t in turns.iter().filter(|t| covers(t.start, t.end, a, b)) {
            let ids = bg.entry(t.topic).or_default();
            let ev = format!("agent:{}:{}", t.agent, t.session_id);
            if !ids.contains(&ev) {
                ids.push(ev);
            }
        }
        for o in ordered.iter().filter(|o| covers(o.start, o.end, a, b)) {
            match o.action {
                OverrideAction::Topic(t) => {
                    fg_topic = Some((t, "override"));
                    bg.clear();
                }
                OverrideAction::Timer(t) => fg_topic = Some((t, "override")),
                OverrideAction::Delete => {
                    fg_topic = None;
                    bg.clear();
                }
                OverrideAction::Break => fg_topic = None,
                OverrideAction::DropAgent => bg.clear(),
            }
        }
        let claims = claimants(fg_topic, bg, w);
        let Some(shares) = split(&claims, fg_topic.map(|(t, _)| t), b - a) else {
            continue;
        };
        let start = at(a, *off);
        let day = day_of(start, cutoff);
        let agent_only = fg_topic.is_none();
        for (k, c) in claims {
            let share = shares.get(&k).copied().unwrap_or(0);
            if share == 0 {
                continue;
            }
            out.push(Allocation {
                day,
                slice_start: start,
                slice_end: at(b, *off),
                topic: k,
                share_seconds: i64::try_from(share).unwrap_or(i64::MAX),
                agent_only,
                evidence: c.evidence.join(","),
            });
        }
    }
    out
}

/// Merge touching allocations of one topic and kind within one day.
#[must_use]
pub fn blocks(allocs: &[Allocation]) -> Vec<Block> {
    let mut sorted: Vec<&Allocation> = allocs.iter().collect();
    sorted.sort_by_key(|a| (a.day.0, order_key(a.topic), a.agent_only, a.slice_start.utc));
    let mut out: Vec<Block> = Vec::new();
    for a in sorted {
        if let Some(last) = out.last_mut()
            && last.day == a.day
            && last.topic == a.topic
            && last.agent_only == a.agent_only
            && last.end.utc == a.slice_start.utc
        {
            last.end = a.slice_end;
            last.share_seconds += a.share_seconds;
            continue;
        }
        out.push(Block {
            day: a.day,
            start: a.slice_start,
            end: a.slice_end,
            topic: a.topic,
            share_seconds: a.share_seconds,
            agent_only: a.agent_only,
        });
    }
    out.sort_by_key(|b| (b.start.utc, order_key(b.topic)));
    out
}

/// Index of the block that owns a note at `at`: the densest block covering it
/// (`share_seconds` per wall-clock second), so the timer's block wins over a shared
/// agent block. Ties go to the earliest index. `None` when no block covers `at`.
#[must_use]
pub fn note_owner<'a>(
    blocks: impl IntoIterator<Item = &'a Block>,
    at: jiff::Timestamp,
) -> Option<usize> {
    let density = |b: &Block| {
        let len = b.start.utc.duration_until(b.end.utc).as_millis().max(1);
        i128::from(b.share_seconds) * 1_000_000 / len
    };
    blocks
        .into_iter()
        .enumerate()
        .filter(|(_, b)| b.start.utc <= at && at < b.end.utc)
        .max_by_key(|(i, b)| (density(b), std::cmp::Reverse(*i)))
        .map(|(i, _)| i)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::time::DEFAULT_DAY_CUTOFF;

    const MIN: i64 = 60;
    const H: i64 = 3600;
    /// 2026-03-10 10:00 UTC.
    const T: i64 = 1_773_136_800;
    const A: i64 = 1;
    const B: i64 = 2;
    const C: i64 = 3;
    const W: Weights = Weights {
        foreground: 2,
        background: 1,
    };

    fn i(s: i64) -> Instant {
        at(s, jiff::tz::Offset::UTC)
    }

    fn fg(topic: i64, s: i64, e: i64) -> Interval {
        Interval {
            start: i(s),
            end: i(e),
            topic,
        }
    }

    fn turn(topic: TopicKey, s: i64, e: i64, id: &str) -> AgentTurn {
        AgentTurn {
            start: i(s),
            end: i(e),
            topic,
            agent: "claude".to_owned(),
            session_id: id.to_owned(),
        }
    }

    fn ov(s: i64, e: i64, action: OverrideAction, order: i64) -> RangeOverride {
        RangeOverride {
            start: i(s),
            end: i(e),
            action,
            order: (order, order),
        }
    }

    fn run(
        f: &[Interval],
        b: &[(Instant, Instant)],
        t: &[AgentTurn],
        o: &[RangeOverride],
    ) -> Vec<Allocation> {
        allocate(f, b, t, o, W, DEFAULT_DAY_CUTOFF)
    }

    /// Total seconds per `(topic, agent_only)`.
    fn totals(a: &[Allocation]) -> BTreeMap<(TopicKey, bool), i64> {
        let mut m = BTreeMap::new();
        for x in a {
            *m.entry((x.topic, x.agent_only)).or_insert(0) += x.share_seconds;
        }
        m
    }

    fn tot(pairs: &[((TopicKey, bool), i64)]) -> BTreeMap<(TopicKey, bool), i64> {
        pairs.iter().copied().collect()
    }

    #[test]
    fn timer_b_agent_a_splits_two_to_one() {
        let got = run(
            &[fg(B, T, T + 30 * MIN)],
            &[],
            &[turn(Some(A), T, T + 30 * MIN, "s")],
            &[],
        );
        assert_eq!(
            totals(&got),
            tot(&[((Some(A), false), 600), ((Some(B), false), 1200)])
        );
    }

    #[test]
    fn same_topic_is_one_claimant() {
        let got = run(
            &[fg(A, T, T + 30 * MIN)],
            &[],
            &[turn(Some(A), T, T + 30 * MIN, "s1")],
            &[],
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].share_seconds, 1800);
        assert_eq!(got[0].evidence, "timer,agent:claude:s1");
    }

    #[test]
    fn break_with_agent_is_agent_only() {
        let got = run(
            &[],
            &[(i(T), i(T + 30 * MIN))],
            &[turn(Some(A), T, T + 30 * MIN, "s")],
            &[],
        );
        assert_eq!(totals(&got), tot(&[((Some(A), true), 1800)]));
    }

    #[test]
    fn two_agents_and_timer_two_one_one() {
        let got = run(
            &[fg(B, T, T + 30 * MIN)],
            &[],
            &[
                turn(Some(A), T, T + 30 * MIN, "a"),
                turn(Some(C), T, T + 30 * MIN, "c"),
            ],
            &[],
        );
        assert_eq!(
            totals(&got),
            tot(&[
                ((Some(A), false), 450),
                ((Some(B), false), 900),
                ((Some(C), false), 450)
            ])
        );
    }

    #[test]
    fn turn_starting_mid_slice() {
        let got = run(
            &[fg(B, T, T + 30 * MIN)],
            &[],
            &[turn(Some(A), T + 5 * MIN, T + 30 * MIN, "s")],
            &[],
        );
        // 5 min B alone, 25 min split 2:1.
        assert_eq!(
            totals(&got),
            tot(&[((Some(A), false), 500), ((Some(B), false), 300 + 1000)])
        );
    }

    #[test]
    fn turn_across_break_boundary() {
        let got = run(
            &[fg(B, T, T + 10 * MIN)],
            &[(i(T + 10 * MIN), i(T + 20 * MIN))],
            &[turn(Some(A), T, T + 20 * MIN, "s")],
            &[],
        );
        assert_eq!(
            totals(&got),
            tot(&[
                ((Some(A), false), 200),
                ((Some(A), true), 600),
                ((Some(B), false), 400)
            ])
        );
    }

    #[test]
    fn zero_and_sub_second_inputs_allocate_nothing() {
        let half = Instant {
            utc: jiff::Timestamp::from_millisecond(T * 1000 + 500).unwrap(),
            offset: jiff::tz::Offset::UTC,
        };
        let iv = Interval {
            start: i(T),
            end: half,
            topic: A,
        };
        assert_eq!(
            run(&[iv, fg(B, T, T)], &[], &[turn(Some(A), T, T, "s")], &[]),
            vec![]
        );
    }

    #[test]
    fn remainder_to_foreground_then_ascending() {
        let got = run(
            &[fg(B, T, T + 7)],
            &[],
            &[turn(Some(A), T, T + 7, "s")],
            &[],
        );
        assert_eq!(
            totals(&got),
            tot(&[((Some(A), false), 2), ((Some(B), false), 5)])
        );
        let got = run(
            &[],
            &[],
            &[turn(Some(C), T, T + 7, "c"), turn(Some(A), T, T + 7, "a")],
            &[],
        );
        assert_eq!(
            totals(&got),
            tot(&[((Some(A), true), 4), ((Some(C), true), 3)])
        );
        let got = run(
            &[],
            &[],
            &[turn(None, T, T + 7, "u"), turn(Some(A), T, T + 7, "a")],
            &[],
        );
        assert_eq!(
            totals(&got),
            tot(&[((None, true), 3), ((Some(A), true), 4)])
        );
    }

    #[test]
    fn unsorted_turn_kept() {
        let got = run(&[], &[], &[turn(None, T, T + MIN, "s")], &[]);
        assert_eq!(totals(&got), tot(&[((None, true), 60)]));
    }

    #[test]
    fn topic_override_through_split() {
        let got = run(
            &[fg(B, T, T + 30 * MIN)],
            &[],
            &[turn(Some(A), T, T + 30 * MIN, "s")],
            &[ov(T + 10 * MIN, T + 20 * MIN, OverrideAction::Topic(C), 1)],
        );
        assert_eq!(
            totals(&got),
            tot(&[
                ((Some(A), false), 400),
                ((Some(B), false), 800),
                ((Some(C), false), 600)
            ])
        );
    }

    #[test]
    fn timer_override_sets_foreground_and_keeps_agent_time() {
        let got = run(
            &[],
            &[],
            &[turn(Some(A), T, T + 30 * MIN, "s")],
            &[ov(T, T + 30 * MIN, OverrideAction::Timer(B), 1)],
        );
        assert_eq!(
            totals(&got),
            tot(&[((Some(A), false), 600), ((Some(B), false), 1200)])
        );
    }

    #[test]
    fn drop_agent_over_agent_only_leaves_nothing() {
        let got = run(
            &[],
            &[(i(T), i(T + 30 * MIN))],
            &[turn(Some(A), T, T + 30 * MIN, "s")],
            &[ov(T, T + 30 * MIN, OverrideAction::DropAgent, 1)],
        );
        assert_eq!(got, vec![]);
    }

    #[test]
    fn break_override_makes_agent_only() {
        let got = run(
            &[fg(B, T, T + 30 * MIN)],
            &[],
            &[turn(Some(A), T, T + 30 * MIN, "s")],
            &[ov(T, T + 30 * MIN, OverrideAction::Break, 1)],
        );
        assert_eq!(totals(&got), tot(&[((Some(A), true), 1800)]));
    }

    #[test]
    fn later_override_wins() {
        let got = run(
            &[fg(B, T, T + MIN)],
            &[],
            &[],
            &[
                ov(T, T + MIN, OverrideAction::Delete, 2),
                ov(T, T + MIN, OverrideAction::Topic(C), 1),
            ],
        );
        assert_eq!(got, vec![]);
    }

    #[test]
    fn day_cutoff_cuts_slice() {
        // 03:00-05:00 UTC crosses the 04:00 cutoff.
        let s = T - 7 * H;
        let got = run(&[fg(A, s, s + 2 * H)], &[], &[], &[]);
        let days: Vec<_> = got.iter().map(|a| (a.day, a.share_seconds)).collect();
        assert_eq!(days.len(), 2);
        assert_ne!(days[0].0, days[1].0);
        assert_eq!((days[0].1, days[1].1), (H, H));
    }

    #[test]
    fn blocks_merge_touching_same_kind() {
        let got = run(
            &[fg(B, T, T + 10 * MIN)],
            &[(i(T + 10 * MIN), i(T + 20 * MIN))],
            &[turn(Some(A), T + 5 * MIN, T + 20 * MIN, "s")],
            &[],
        );
        let b = blocks(&got);
        let summary: Vec<_> = b
            .iter()
            .map(|x| {
                (
                    x.topic,
                    x.agent_only,
                    sec(x.start) - T,
                    sec(x.end) - T,
                    x.share_seconds,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (Some(B), false, 0, 10 * MIN, 300 + 200),
                (Some(A), false, 5 * MIN, 10 * MIN, 100),
                (Some(A), true, 10 * MIN, 20 * MIN, 600),
            ]
        );
    }

    /// Tiny deterministic generator so the property test needs no crate.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> i64 {
            i64::try_from(self.next() % n).unwrap()
        }
        fn span(&mut self, window: i64) -> (i64, i64) {
            let a = self.below(u64::try_from(window).unwrap());
            let b = self.below(u64::try_from(window).unwrap());
            (T + a.min(b), T + a.max(b))
        }
    }

    #[test]
    fn property_shares_cover_claimed_time_exactly() {
        let window = 4 * H;
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for case in 0..500 {
            let count = |rng: &mut Rng| rng.below(7);
            let fgs: Vec<Interval> = (0..count(&mut rng))
                .map(|_| {
                    let (s, e) = rng.span(window);
                    fg(1 + rng.below(3), s, e)
                })
                .collect();
            let brks: Vec<(Instant, Instant)> = (0..count(&mut rng))
                .map(|_| {
                    let (s, e) = rng.span(window);
                    (i(s), i(e))
                })
                .collect();
            let tns: Vec<AgentTurn> = (0..count(&mut rng))
                .map(|k| {
                    let (s, e) = rng.span(window);
                    let topic = Some(rng.below(4)).filter(|x| *x > 0);
                    turn(topic, s, e, &k.to_string())
                })
                .collect();
            let ovs: Vec<RangeOverride> = (0..count(&mut rng))
                .map(|k| {
                    let (s, e) = rng.span(window);
                    let a = match rng.below(5) {
                        0 => OverrideAction::Topic(1 + rng.below(3)),
                        3 => OverrideAction::Timer(1 + rng.below(3)),
                        1 => OverrideAction::Delete,
                        2 => OverrideAction::Break,
                        _ => OverrideAction::DropAgent,
                    };
                    ov(s, e, a, k)
                })
                .collect();
            let got = run(&fgs, &brks, &tns, &ovs);
            assert!(got.iter().all(|a| a.share_seconds > 0), "case {case}");
            let mut per_slice: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
            for a in &got {
                let e = per_slice
                    .entry(sec(a.slice_start))
                    .or_insert((sec(a.slice_end) - sec(a.slice_start), 0));
                e.1 += a.share_seconds;
            }
            assert!(
                per_slice.values().all(|(len, sum)| len == sum),
                "case {case}"
            );
            // Brute force: seconds with at least one claimant after overrides.
            let mut ordered = ovs.clone();
            ordered.sort_by_key(|x| x.order);
            let inside = |s: Instant, e: Instant, x: i64| sec(s) <= x && x < sec(e);
            let claimed = (T..T + window)
                .filter(|&x| {
                    let mut fg_on = fgs.iter().any(|v| inside(v.start, v.end, x))
                        && !brks.iter().any(|(s, e)| inside(*s, *e, x));
                    let mut agent_on = tns.iter().any(|v| inside(v.start, v.end, x));
                    for v in ordered.iter().filter(|v| inside(v.start, v.end, x)) {
                        match v.action {
                            OverrideAction::Topic(_) => (fg_on, agent_on) = (true, false),
                            OverrideAction::Timer(_) => fg_on = true,
                            OverrideAction::Delete => (fg_on, agent_on) = (false, false),
                            OverrideAction::Break => fg_on = false,
                            OverrideAction::DropAgent => agent_on = false,
                        }
                    }
                    fg_on || agent_on
                })
                .count();
            let total: i64 = got.iter().map(|a| a.share_seconds).sum();
            assert_eq!(total, i64::try_from(claimed).unwrap(), "case {case}");
        }
    }

    fn blk(s: i64, e: i64, share: i64, agent_only: bool) -> Block {
        Block {
            day: day_of(i(s), DEFAULT_DAY_CUTOFF),
            start: i(s),
            end: i(e),
            topic: Some(A),
            share_seconds: share,
            agent_only,
        }
    }

    #[test]
    fn note_owner_is_densest_covering_block_first_on_tie() {
        // A shared hour: timer block got 2/3, agent block 1/3.
        let b = [blk(T, T + H, H / 3, true), blk(T, T + H, 2 * H / 3, false)];
        assert_eq!(note_owner(&b, i(T + 30 * MIN).utc), Some(1));
        let tie = [blk(T, T + H, H, false), blk(T, T + H, H, false)];
        assert_eq!(note_owner(&tie, i(T).utc), Some(0));
        // End is exclusive; outside every block is None.
        assert_eq!(note_owner(&b, i(T + H).utc), None);
    }
}
