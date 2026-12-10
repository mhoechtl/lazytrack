//! Pure attribution: slice the day at every boundary and split each slice by weight.
//! No clock, no IO.

use std::collections::BTreeMap;

use jiff::ToSpan;

use super::model::{
    AgentTurn, Allocation, Block, FgCandidate, FgEvidence, FgSource, Interval, OverrideAction,
    RangeOverride, TopicKey, Weights,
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
    fg: Option<(TopicKey, &str)>,
    bg: BTreeMap<TopicKey, Vec<String>>,
    w: Weights,
) -> BTreeMap<TopicKey, Claim> {
    let mut claims: BTreeMap<TopicKey, Claim> = BTreeMap::new();
    if let Some((t, ev)) = fg {
        claims.insert(
            t,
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
    fg: Option<TopicKey>,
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
        if let Some(s) = shares.get_mut(&t) {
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
/// cuts a slice. Per slice the foreground claimant is the first covering `fg`
/// interval (topic `None`: unsorted focus) unless a break covers it; background
/// claimants are the topics of covering turns (same topic merges). Overrides apply last, oldest first. Shares are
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
    let pts: Vec<(i64, jiff::tz::Offset)> = points.into_iter().collect();
    let mut out = Vec::new();
    for pair in pts.windows(2) {
        let [(a, off), (b, _)] = pair else { continue };
        let (a, b) = (*a, *b);
        let on_break = breaks.iter().any(|(s, e)| covers(*s, *e, a, b));
        let fg_label = fg
            .iter()
            .find(|i| covers(i.start, i.end, a, b))
            .filter(|_| !on_break)
            .map(|i| (i.topic, i.evidence.label()));
        let mut fg_topic = fg_label.as_ref().map(|(t, l)| (*t, l.as_str()));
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
                    fg_topic = Some((Some(t), "override"));
                    bg.clear();
                }
                OverrideAction::Timer(t) => fg_topic = Some((Some(t), "override")),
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

/// Longest unsorted run (seconds) a sandwich absorbs (spec S4). Ticket 14's 40 s
/// Slack glance between two Acme windows fits.
pub const SANDWICH_MAX_S: i64 = 120;

/// Elementary slice points (whole seconds) of every span, with the offset first seen.
fn slice_points(
    spans: impl IntoIterator<Item = (Instant, Instant)>,
) -> Vec<(i64, jiff::tz::Offset)> {
    let mut points: BTreeMap<i64, jiff::tz::Offset> = BTreeMap::new();
    for (s, e) in spans {
        if sec(s) < sec(e) {
            points.entry(sec(s)).or_insert(s.offset);
            points.entry(sec(e)).or_insert(e.offset);
        }
    }
    points.into_iter().collect()
}

fn covers(s: Instant, e: Instant, a: i64, b: i64) -> bool {
    sec(s) <= a && b <= sec(e)
}

/// Automatic foreground (spec S3 ranks 4..=10) as intervals for `allocate`.
///
/// Per elementary slice: nothing where a timer or break span covers it; under an
/// away or non-work mask only a firm meeting claims; a tentative meeting claims
/// only slices with no other candidate and no mask. Otherwise the lowest
/// [`FgSource::rank`] wins, ties to the earliest start, then the lowest id.
/// Touching slices with the same winner merge.
#[must_use]
pub fn layer_foreground(
    timer_and_breaks: &[(Instant, Instant)],
    candidates: &[FgCandidate],
    away: &[(Instant, Instant)],
    non_work: &[(Instant, Instant)],
) -> Vec<Interval> {
    let pts = slice_points(
        candidates
            .iter()
            .map(|c| (c.start, c.end))
            .chain(timer_and_breaks.iter().copied())
            .chain(away.iter().copied())
            .chain(non_work.iter().copied()),
    );
    let hit = |spans: &[(Instant, Instant)], a, b| spans.iter().any(|(s, e)| covers(*s, *e, a, b));
    let mut out: Vec<(Interval, usize)> = Vec::new();
    for pair in pts.windows(2) {
        let [(a, off), (b, _)] = pair else { continue };
        let (a, b) = (*a, *b);
        if hit(timer_and_breaks, a, b) {
            continue;
        }
        let masked = hit(away, a, b) || hit(non_work, a, b);
        let here: Vec<(usize, &FgCandidate)> = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| covers(c.start, c.end, a, b))
            .collect();
        let only_tentative = here
            .iter()
            .all(|(_, c)| matches!(c.source, FgSource::TentativeMeeting(_)));
        let winner = here
            .iter()
            .filter(|(_, c)| match c.source {
                FgSource::Meeting(_) => true,
                FgSource::TentativeMeeting(_) => !masked && only_tentative,
                _ => !masked,
            })
            .min_by_key(|(_, c)| (c.source.rank(), c.start.utc, c.source.id()));
        let Some((idx, c)) = winner else { continue };
        if let Some((last, last_idx)) = out.last_mut()
            && *last_idx == *idx
            && sec(last.end) == a
        {
            last.end = at(b, *off);
            continue;
        }
        out.push((
            Interval {
                start: at(a, *off),
                end: at(b, *off),
                topic: c.topic.filter(|_| c.source != FgSource::Unsorted),
                evidence: FgEvidence::Auto(c.source),
            },
            *idx,
        ));
    }
    out.into_iter().map(|(v, _)| v).collect()
}

/// Away spans at least `min` long: the ones that cut the timer (spec S3).
#[must_use]
pub fn long_away(
    away: &[(Instant, Instant)],
    min: jiff::SignedDuration,
) -> Vec<(Instant, Instant)> {
    away.iter()
        .copied()
        .filter(|(s, e)| s.utc.duration_until(e.utc) >= min)
        .collect()
}

/// Timer intervals with every long-away span cut out. A mask, never a break, so a
/// firm meeting inside the span still claims.
#[must_use]
pub fn mask_timer(timer: &[Interval], long_away: &[(Instant, Instant)]) -> Vec<Interval> {
    let mut out = Vec::new();
    for t in timer {
        let mut parts = vec![*t];
        for (ms, me) in long_away {
            parts = parts
                .into_iter()
                .flat_map(|p| {
                    let mut kept = Vec::new();
                    if p.end.utc <= ms.utc || me.utc <= p.start.utc {
                        kept.push(p);
                        return kept;
                    }
                    if p.start.utc < ms.utc {
                        kept.push(Interval { end: *ms, ..p });
                    }
                    if me.utc < p.end.utc {
                        kept.push(Interval { start: *me, ..p });
                    }
                    kept
                })
                .collect();
        }
        out.extend(parts);
    }
    out
}

/// Spec S4: a run of `Unsorted` candidates chained end to start, at most
/// `max_secs` long in total, becomes a `Sandwich` on topic `t` when a side
/// candidate ending exactly at the run start and one starting exactly at the run
/// end both carry `t`. Runs and sides must touch at whole seconds: any gap breaks
/// a run. Sides are found by touch, not by sort order, so overlapping hints or
/// meetings do not interfere; unsorted and tentative candidates are never sides,
/// and the best-ranked touching side counts. Returns all candidates sorted by
/// start; every `Unsorted` left keeps topic `None`.
#[must_use]
pub fn sandwich(c: &[FgCandidate], max_secs: i64) -> Vec<FgCandidate> {
    let mut all = c.to_vec();
    all.sort_by_key(|x| (x.start.utc, x.end.utc));
    for x in &mut all {
        if x.source == FgSource::Unsorted {
            x.topic = None;
        }
    }
    let is_side = |x: &FgCandidate| {
        !matches!(x.source, FgSource::Unsorted | FgSource::TentativeMeeting(_)) && x.topic.is_some()
    };
    let side_topic = |all: &[FgCandidate], touch: &dyn Fn(&FgCandidate) -> bool| {
        all.iter()
            .filter(|x| is_side(x) && touch(x))
            .min_by_key(|x| (x.source.rank(), x.start.utc, x.source.id()))
            .and_then(|x| x.topic)
    };
    let runs_of: Vec<usize> = (0..all.len())
        .filter(|&n| all[n].source == FgSource::Unsorted)
        .collect();
    let mut pos = 0;
    while pos < runs_of.len() {
        let first = pos;
        while pos + 1 < runs_of.len()
            && sec(all[runs_of[pos]].end) == sec(all[runs_of[pos + 1]].start)
        {
            pos += 1;
        }
        let run = &runs_of[first..=pos];
        pos += 1;
        let len: i64 = run
            .iter()
            .map(|&n| sec(all[n].end) - sec(all[n].start))
            .sum();
        let (Some(&head), Some(&tail)) = (run.first(), run.last()) else {
            continue;
        };
        if len > max_secs {
            continue;
        }
        let (from, to) = (sec(all[head].start), sec(all[tail].end));
        let left = side_topic(&all, &|x| sec(x.end) == from);
        let right = side_topic(&all, &|x| sec(x.start) == to);
        if let (Some(lt), Some(rt)) = (left, right)
            && lt == rt
        {
            for &n in run {
                all[n].topic = Some(lt);
                all[n].source = FgSource::Sandwich;
            }
        }
    }
    all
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

/// Longest block (seconds) the overview absorbs into the surrounding same-topic row
/// (spec S4). The one absorb threshold: tidy (plan 06) imports it instead of a setting.
/// Below [`SANDWICH_MAX_S`]: attribution fills gaps up to two minutes, but the overview
/// only hides what is clearly a glance (ticket 14's 40 s Slack check), so a full minute
/// of real work never disappears from the list.
pub const ABSORB_MAX_S: i64 = 60;

/// Blocks shorter than this (seconds) that nothing absorbed fold into a per-topic
/// "+N short" row. Half of [`ABSORB_MAX_S`]: a visit worth half a minute is noise on
/// its own, but one the overview can still show beside its neighbours.
pub const MIN_BLOCK_S: i64 = 30;

/// One overview row (spec S4). Display only: stored blocks and totals are untouched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayBlock {
    /// The row itself. When rows merged, `start..end` spans them and `share_seconds` is
    /// the surrounding topic's own seconds, so `share_seconds + absorbed_s` is the row's
    /// whole share.
    pub block: Block,
    /// Seconds of other topics absorbed into this row ("Noise"). They still count to
    /// their own topic in every total; only this row hides them.
    pub absorbed_s: i64,
    /// Blocks absorbed into this row, or folded into this "+N short" remainder row.
    pub short_count: u32,
}

impl DisplayBlock {
    fn plain(block: Block) -> Self {
        Self {
            block,
            absorbed_s: 0,
            short_count: 0,
        }
    }
}

/// Fold overview noise into display rows (spec S4). Timer (non-agent-only) blocks only;
/// agent-only blocks pass through untouched. A run of blocks shorter than
/// `absorb_max_s` that sits between two blocks of one other topic (each gap and the
/// run's whole span at most `absorb_max_s`) is absorbed: the two neighbours become one
/// row with the run in `absorbed_s`. Remaining blocks shorter than `min_block_s` fold
/// into one remainder row per topic and day. The sum of `share_seconds + absorbed_s`
/// over all rows equals the sum over `blocks`; per-topic totals are always read from the
/// raw blocks, never from these rows. Rows come out in start order.
#[must_use]
pub fn display_blocks(blocks: &[Block], absorb_max_s: i64, min_block_s: i64) -> Vec<DisplayBlock> {
    let mut sorted: Vec<&Block> = blocks.iter().collect();
    sorted.sort_by_key(|b| (b.start.utc, order_key(b.topic)));
    let mut rows: Vec<DisplayBlock> = Vec::new();
    let mut loose: Vec<Block> = Vec::new();
    // Index into `rows` of the last absorbing-capable (long, timer) row.
    let mut anchor: Option<usize> = None;
    let mut run: Vec<&Block> = Vec::new();
    for b in sorted {
        if b.agent_only {
            rows.push(DisplayBlock::plain(b.clone()));
            continue;
        }
        if b.share_seconds < absorb_max_s {
            if let Some(last) = run.last()
                && sec(b.start) - sec(last.end) > absorb_max_s
            {
                loose.extend(run.drain(..).cloned());
            }
            if run.is_empty() && !anchor.is_some_and(|a| near(&rows[a].block, b, absorb_max_s)) {
                loose.push(b.clone());
                continue;
            }
            run.push(b);
            continue;
        }
        let merged = anchor.filter(|&a| {
            let l = &rows[a].block;
            !run.is_empty()
                && l.topic == b.topic
                && l.day == b.day
                && sec(b.start) - sec(l.end) <= absorb_max_s
                && sec(b.start) - sec(l.end) >= 0
                && run.iter().all(|r| r.topic != l.topic && r.day == l.day)
        });
        if let Some(a) = merged {
            let row = &mut rows[a];
            row.block.end = b.end;
            row.block.share_seconds += b.share_seconds;
            row.absorbed_s += run.iter().map(|r| r.share_seconds).sum::<i64>();
            row.short_count += u32::try_from(run.len()).unwrap_or(u32::MAX);
            run.clear();
            continue;
        }
        loose.extend(run.drain(..).cloned());
        rows.push(DisplayBlock::plain(b.clone()));
        anchor = Some(rows.len() - 1);
    }
    loose.extend(run.drain(..).cloned());
    // Fold what nothing absorbed: tiny blocks into one remainder per topic and day.
    let mut remainders: Vec<DisplayBlock> = Vec::new();
    for b in loose {
        if b.share_seconds >= min_block_s {
            rows.push(DisplayBlock::plain(b));
        } else if let Some(r) = remainders
            .iter_mut()
            .find(|r| r.block.topic == b.topic && r.block.day == b.day)
        {
            if b.start.utc < r.block.start.utc {
                r.block.start = b.start;
            }
            if b.end.utc > r.block.end.utc {
                r.block.end = b.end;
            }
            r.block.share_seconds += b.share_seconds;
            r.short_count += 1;
        } else {
            remainders.push(DisplayBlock {
                block: b,
                absorbed_s: 0,
                short_count: 1,
            });
        }
    }
    rows.extend(remainders);
    rows.sort_by_key(|r| (r.block.start.utc, order_key(r.block.topic)));
    rows
}

/// `b` starts within `max_s` after `left` ends, on the same day.
fn near(left: &Block, b: &Block, max_s: i64) -> bool {
    left.day == b.day && (0..=max_s).contains(&(sec(b.start) - sec(left.end)))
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
            topic: Some(topic),
            evidence: FgEvidence::Timer,
        }
    }

    fn cand(topic: TopicKey, source: FgSource, s: i64, e: i64) -> FgCandidate {
        FgCandidate {
            start: i(s),
            end: i(e),
            topic,
            source,
        }
    }

    fn span(s: i64, e: i64) -> (Instant, Instant) {
        (i(s), i(e))
    }

    /// `(start, end, topic, evidence)` relative to `T`.
    fn shape(v: &[Interval]) -> Vec<(i64, i64, TopicKey, String)> {
        v.iter()
            .map(|x| {
                (
                    sec(x.start) - T,
                    sec(x.end) - T,
                    x.topic,
                    x.evidence.label(),
                )
            })
            .collect()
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
            topic: Some(A),
            evidence: FgEvidence::Timer,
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
    fn unsorted_focus_sums_to_wall_clock() {
        let window = 4 * H;
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for case in 0..500 {
            let count = |rng: &mut Rng| rng.below(7);
            let fgs: Vec<Interval> = (0..count(&mut rng))
                .map(|_| {
                    let (s, e) = rng.span(window);
                    let mut v = fg(1 + rng.below(3), s, e);
                    if rng.below(3) == 0 {
                        v.topic = None;
                        v.evidence = FgEvidence::Auto(FgSource::Unsorted);
                    }
                    v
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

    #[test]
    fn precedence_table() {
        use FgSource::*;
        let rows = [
            (Rule(1), Hint(2), "rule:1"),
            (Hint(2), Fallback(3), "hint:2"),
            (Fallback(3), Sandwich, "fallback:3"),
            (Sandwich, Unsorted, "sandwich"),
            (Meeting(4), Rule(1), "meeting:4"),
            (Unsorted, TentativeMeeting(5), "focus"),
            (Meeting(4), TentativeMeeting(5), "meeting:4"),
            (Rule(1), Fallback(3), "rule:1"),
        ];
        for (x, y, want) in rows {
            for (p, q) in [(x, y), (y, x)] {
                let c = [cand(Some(A), p, T, T + MIN), cand(Some(B), q, T, T + MIN)];
                let got = layer_foreground(&[], &c, &[], &[]);
                assert_eq!(got.len(), 1, "{want}");
                assert_eq!(got[0].evidence.label(), want);
            }
        }
        // Same rank: earliest start, then lowest id.
        let c = [
            cand(Some(B), Rule(9), T + 10, T + MIN),
            cand(Some(A), Rule(1), T, T + MIN),
            cand(Some(C), Rule(2), T, T + MIN),
        ];
        let got = layer_foreground(&[], &c, &[], &[]);
        assert_eq!(shape(&got), vec![(0, MIN, Some(A), "rule:1".to_owned())]);
    }

    #[test]
    fn timer_beats_every_auto_layer() {
        let c = [
            cand(Some(A), FgSource::Meeting(1), T, T + 3 * MIN),
            cand(Some(A), FgSource::Rule(2), T, T + 3 * MIN),
        ];
        let got = layer_foreground(&[span(T + MIN, T + 2 * MIN)], &c, &[], &[]);
        assert_eq!(
            shape(&got),
            vec![
                (0, MIN, Some(A), "meeting:1".to_owned()),
                (2 * MIN, 3 * MIN, Some(A), "meeting:1".to_owned()),
            ]
        );
    }

    #[test]
    fn break_leaves_no_foreground() {
        let c = [cand(Some(A), FgSource::Rule(1), T, T + MIN)];
        let brk = [span(T, T + MIN)];
        let auto = layer_foreground(&brk, &c, &[], &[]);
        assert_eq!(auto, vec![]);
        let got = run(&auto, &brk, &[], &[]);
        assert_eq!(got, vec![]);
    }

    #[test]
    fn away_cuts_auto_layers_only() {
        let away = [span(T, T + 10 * MIN)];
        let c = [
            cand(Some(A), FgSource::Rule(1), T, T + 10 * MIN),
            cand(None, FgSource::Unsorted, T, T + 10 * MIN),
        ];
        let auto = layer_foreground(&[], &c, &away, &[]);
        assert_eq!(auto, vec![]);
        let got = run(&auto, &[], &[turn(Some(B), T, T + 10 * MIN, "s")], &[]);
        assert_eq!(totals(&got), tot(&[((Some(B), true), 600)]));
        let firm = [cand(Some(C), FgSource::Meeting(7), T, T + 10 * MIN)];
        assert_eq!(
            shape(&layer_foreground(&[], &firm, &away, &[])),
            vec![(0, 10 * MIN, Some(C), "meeting:7".to_owned())]
        );
        let tent = [cand(
            Some(C),
            FgSource::TentativeMeeting(8),
            T,
            T + 10 * MIN,
        )];
        assert_eq!(layer_foreground(&[], &tent, &away, &[]), vec![]);
    }

    #[test]
    fn non_work_masks_hint_and_tentative() {
        let nw = [span(T, T + MIN)];
        let c = [
            cand(Some(A), FgSource::Hint(1), T, T + MIN),
            cand(Some(B), FgSource::TentativeMeeting(2), T, T + MIN),
        ];
        assert_eq!(layer_foreground(&[], &c, &[], &nw), vec![]);
        let mut c2 = c.to_vec();
        c2.push(cand(Some(C), FgSource::Meeting(3), T, T + MIN));
        assert_eq!(
            shape(&layer_foreground(&[], &c2, &[], &nw)),
            vec![(0, MIN, Some(C), "meeting:3".to_owned())]
        );
    }

    #[test]
    fn tentative_claims_only_empty_slices() {
        let c = [
            cand(Some(B), FgSource::TentativeMeeting(2), T, T + 3 * MIN),
            cand(None, FgSource::Unsorted, T, T + MIN),
        ];
        let got = layer_foreground(&[], &c, &[span(T + 2 * MIN, T + 3 * MIN)], &[]);
        assert_eq!(
            shape(&got),
            vec![
                (0, MIN, None, "focus".to_owned()),
                (MIN, 2 * MIN, Some(B), "tentative:2".to_owned()),
            ]
        );
    }

    #[test]
    fn long_away_filters_by_length() {
        let away = [span(T, T + 29 * MIN), span(T + H, T + H + 31 * MIN)];
        let got = long_away(&away, jiff::SignedDuration::from_mins(30));
        assert_eq!(got, vec![span(T + H, T + H + 31 * MIN)]);
    }

    #[test]
    fn mask_timer_leaves_meeting_claim() {
        let (t9, t10, t12) = (T - H, T, T + 2 * H);
        let timer = [fg(A, t9, t12)];
        let away = long_away(
            &[span(t10, t10 + 40 * MIN)],
            jiff::SignedDuration::from_mins(30),
        );
        let masked = mask_timer(&timer, &away);
        assert_eq!(masked, vec![fg(A, t9, t10), fg(A, t10 + 40 * MIN, t12)]);
        let spans: Vec<_> = masked.iter().map(|v| (v.start, v.end)).collect();
        let c = [cand(Some(B), FgSource::Meeting(1), t10, t10 + 30 * MIN)];
        let mut all = masked.clone();
        all.extend(layer_foreground(&spans, &c, &away, &[]));
        let got = run(&all, &[], &[], &[]);
        let mut seq: Vec<_> = got
            .iter()
            .map(|a| {
                (
                    sec(a.slice_start) - T,
                    sec(a.slice_end) - T,
                    a.topic,
                    a.evidence.clone(),
                )
            })
            .collect();
        seq.sort();
        assert_eq!(
            seq,
            vec![
                (-H, 0, Some(A), "timer".to_owned()),
                (0, 30 * MIN, Some(B), "meeting:1".to_owned()),
                (40 * MIN, 2 * H, Some(A), "timer".to_owned()),
            ]
        );
    }

    #[test]
    fn sandwich_edges() {
        let acme = |s, e| cand(Some(A), FgSource::Rule(1), s, e);
        let unsorted = |s, e| cand(None, FgSource::Unsorted, s, e);
        let mid = |len: i64, right: TopicKey| {
            let c = [
                acme(T, T + MIN),
                unsorted(T + MIN, T + MIN + len),
                cand(right, FgSource::Rule(2), T + MIN + len, T + 3 * MIN + len),
            ];
            sandwich(&c, SANDWICH_MAX_S)
                .iter()
                .find(|x| sec(x.start) == T + MIN)
                .map(|x| (x.topic, x.source))
                .unwrap()
        };
        let won = (Some(A), FgSource::Sandwich);
        let lost = (None, FgSource::Unsorted);
        assert_eq!(mid(40, Some(A)), won);
        assert_eq!(mid(SANDWICH_MAX_S, Some(A)), won);
        assert_eq!(mid(SANDWICH_MAX_S + 1, Some(A)), lost);
        assert_eq!(mid(40, Some(B)), lost);
        let chain = [
            acme(T, T + MIN),
            unsorted(T + MIN, T + MIN + 30),
            unsorted(T + MIN + 30, T + MIN + 60),
            unsorted(T + MIN + 60, T + MIN + 90),
            acme(T + MIN + 90, T + 3 * MIN),
        ];
        let got = sandwich(&chain, SANDWICH_MAX_S);
        assert!(
            got[1..4].iter().all(|x| (x.topic, x.source) == won),
            "{got:?}"
        );
    }

    #[test]
    fn sandwich_sides_by_touch_not_sort_order() {
        let get = |c: &[FgCandidate]| {
            sandwich(c, SANDWICH_MAX_S)
                .into_iter()
                .find(|x| sec(x.start) == T + 60 && sec(x.end) == T + 100)
                .map(|x| (x.topic, x.source))
                .unwrap()
        };
        let won = (Some(A), FgSource::Sandwich);
        let base = [
            cand(Some(A), FgSource::Rule(1), T, T + 60),
            cand(None, FgSource::Unsorted, T + 60, T + 100),
            cand(Some(A), FgSource::Rule(1), T + 100, T + 200),
        ];
        let mut c = base.to_vec();
        c.push(cand(Some(B), FgSource::TentativeMeeting(9), T, T + H));
        assert_eq!(get(&c), won);
        let mut c = base.to_vec();
        c.push(cand(Some(C), FgSource::Hint(4), T - H, T + H));
        assert_eq!(get(&c), won);
    }

    #[test]
    fn unsorted_always_claims_none() {
        let c = [cand(Some(A), FgSource::Unsorted, T, T + MIN)];
        let got = layer_foreground(&[], &c, &[], &[]);
        assert_eq!(got[0].topic, None);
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
    fn tb(topic: i64, s: i64, e: i64, agent_only: bool) -> Block {
        Block {
            topic: Some(topic),
            ..blk(s, e, e - s, agent_only)
        }
    }

    #[test]
    fn absorb_short_interruption_into_surrounding_row() {
        // 40 s Slack glance between two Acme blocks (ticket 14).
        let b = [
            tb(A, T, T + 10 * MIN, false),
            tb(B, T + 10 * MIN + 5, T + 10 * MIN + 45, false),
            tb(A, T + 10 * MIN + 50, T + 20 * MIN, false),
        ];
        let d = display_blocks(&b, ABSORB_MAX_S, MIN_BLOCK_S);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].block.topic, Some(A));
        assert_eq!((d[0].block.start, d[0].block.end), (b[0].start, b[2].end));
        assert_eq!(d[0].absorbed_s, 40);
        assert_eq!(d[0].short_count, 1);
        // Own seconds stay A's; the whole row adds up to the raw sum.
        assert_eq!(d[0].block.share_seconds, 10 * MIN + (10 * MIN - 50));
        assert_eq!(
            d[0].block.share_seconds + d[0].absorbed_s,
            10 * MIN + (10 * MIN - 50) + 40
        );
    }

    #[test]
    fn long_or_unsurrounded_blocks_are_not_absorbed() {
        let long = [
            tb(A, T, T + 10 * MIN, false),
            tb(B, T + 10 * MIN, T + 10 * MIN + ABSORB_MAX_S, false),
            tb(A, T + 11 * MIN, T + 20 * MIN, false),
        ];
        assert_eq!(display_blocks(&long, ABSORB_MAX_S, MIN_BLOCK_S).len(), 3);
        let edge = [
            tb(A, T, T + 10 * MIN, false),
            tb(B, T + 10 * MIN, T + 10 * MIN + 40, false),
            tb(C, T + 10 * MIN + 40, T + 20 * MIN, false),
        ];
        let d = display_blocks(&edge, ABSORB_MAX_S, MIN_BLOCK_S);
        assert_eq!(d.len(), 3);
        assert!(d.iter().all(|r| r.absorbed_s == 0));
    }

    #[test]
    fn tiny_blocks_fold_into_per_topic_remainder() {
        let b = [
            tb(A, T, T + 10 * MIN, false),
            tb(B, T + 11 * MIN, T + 11 * MIN + 10, false),
            tb(B, T + 13 * MIN, T + 13 * MIN + 5, false),
            tb(C, T + 15 * MIN, T + 20 * MIN, false),
        ];
        let d = display_blocks(&b, ABSORB_MAX_S, MIN_BLOCK_S);
        assert_eq!(d.len(), 3);
        let r = d.iter().find(|r| r.block.topic == Some(B)).unwrap();
        assert_eq!((r.block.share_seconds, r.short_count), (15, 2));
    }

    #[test]
    fn agent_only_never_absorbed() {
        let b = [
            tb(A, T, T + 10 * MIN, false),
            tb(B, T + 10 * MIN + 5, T + 10 * MIN + 25, true),
            tb(A, T + 10 * MIN + 30, T + 20 * MIN, false),
        ];
        let d = display_blocks(&b, ABSORB_MAX_S, MIN_BLOCK_S);
        assert_eq!(d.len(), 3);
        assert!(d.iter().all(|r| r.absorbed_s == 0 && r.short_count == 0));
        // An agent-only block is never a surrounding row either.
        let c = [
            tb(A, T, T + 20, true),
            tb(B, T + 25, T + 45, false),
            tb(A, T + 50, T + 70, true),
        ];
        assert_eq!(display_blocks(&c, 100, 0).len(), 3);
    }

    #[test]
    fn totals_unchanged_by_display() {
        // Deterministic pseudo-random blocks; total seconds and every row's accounting hold.
        let mut x: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move |m: i64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            i64::try_from(x % u64::try_from(m).unwrap()).unwrap()
        };
        for _ in 0..200 {
            let mut t = T;
            let mut b = Vec::new();
            for _ in 0..=next(12) {
                t += next(90);
                let len = next(200) + 1;
                b.push(tb(next(3), t, t + len, next(6) == 0));
                t += len;
            }
            let rows = display_blocks(&b, ABSORB_MAX_S, MIN_BLOCK_S);
            let raw: i64 = b.iter().map(|x| x.share_seconds).sum();
            let shown: i64 = rows
                .iter()
                .map(|r| r.block.share_seconds + r.absorbed_s)
                .sum();
            assert_eq!(raw, shown);
            let agent = |v: i64, f: bool| {
                v + rows
                    .iter()
                    .filter(|r| r.block.agent_only == f)
                    .map(|r| r.block.share_seconds)
                    .sum::<i64>()
            };
            let raw_agent: i64 = b
                .iter()
                .filter(|x| x.agent_only)
                .map(|x| x.share_seconds)
                .sum();
            assert_eq!(agent(0, true), raw_agent);
            // Without absorbing or folding, rows are the blocks.
            let same = display_blocks(&b, 0, 0);
            assert_eq!(same.len(), b.len());
            assert!(same.iter().all(|r| r.absorbed_s == 0 && r.short_count == 0));
        }
    }
}
