//! Pure tidy: one day's blocks, breaks and notes into a [`TidyDay`] (plan 06 spec,
//! "Algorithm"). No clock, no IO. Exact seconds always come from the input blocks;
//! rows only decide how the day is shown.

use std::cmp::Reverse;

use super::model::{Row, RowKind, TidyDay, TidyInput, TopicShare, UserText};
use crate::core::time::Instant;
use crate::features::attribution::logic::note_owner;
use crate::features::attribution::{ABSORB_MAX_S, Block};
use crate::features::report::logic::UNSORTED;
use crate::features::report::{largest_remainder, round_units};

/// Most rows one topic keeps (D13 daily cap); closer rows merge first.
pub const MAX_ROWS_PER_TOPIC: usize = 4;

/// Shortest hole (seconds) between rows that becomes a `Gap` row.
pub const GAP_MIN: i64 = 15 * 60;

/// Whole seconds since the epoch, floored. UTC, so offsets never change a duration.
fn sec(i: Instant) -> i64 {
    i.utc.as_millisecond().div_euclid(1000)
}

#[allow(clippy::option_option)] // outer: has a topic at all; inner: unsorted
/// Topic of a `Topic` or `AgentOnly` row; outer `None` for breaks and gaps.
fn topic_of(r: &Row) -> Option<Option<i64>> {
    match &r.kind {
        RowKind::Topic { id, .. } | RowKind::AgentOnly { id, .. } => Some(*id),
        RowKind::Break | RowKind::Gap => None,
    }
}

fn is_topic_row(r: &Row, topic: Option<i64>) -> bool {
    matches!(&r.kind, RowKind::Topic { id, .. } if *id == topic)
}

/// Some break overlaps the open span `(a, b)`.
fn crosses_break(breaks: &[(Instant, Instant)], a: i64, b: i64) -> bool {
    breaks.iter().any(|&(s, e)| sec(s) < b && sec(e) > a)
}

fn row(start: Instant, end: Instant, kind: RowKind, exact: i64) -> Row {
    Row {
        start,
        end,
        kind,
        seconds: exact,
        exact_seconds: exact,
        note: None,
        agent_in_gap_seconds: 0,
        parts: Vec::new(),
    }
}

/// Unsorted sorts last, as in attribution.
fn order_key(k: Option<i64>) -> (bool, i64) {
    (k.is_none(), k.unwrap_or(0))
}

fn rank(k: &RowKind) -> u8 {
    match k {
        RowKind::Topic { .. } => 0,
        RowKind::AgentOnly { .. } => 1,
        RowKind::Break => 2,
        RowKind::Gap => 3,
    }
}

/// Index of the row `b` extends: the last row when it is `b`'s topic within the absorb
/// threshold (step 1), or an earlier one when only short sorted interruptions lie
/// between (step 2). Never across a break; unsorted rows are never absorbed.
fn absorber(rows: &[Row], b: &Block, breaks: &[(Instant, Instant)]) -> Option<usize> {
    let mut next_start = sec(b.start);
    for (k, r) in rows.iter().enumerate().rev() {
        if next_start - sec(r.end) >= ABSORB_MAX_S || crosses_break(breaks, sec(r.end), next_start)
        {
            return None;
        }
        if is_topic_row(r, b.topic) {
            return Some(k);
        }
        let short_sorted =
            matches!(r.kind, RowKind::Topic { id: Some(_), .. }) && r.exact_seconds < ABSORB_MAX_S;
        if !short_sorted {
            return None;
        }
        next_start = sec(r.start);
    }
    None
}

/// Steps 1-2: foreground blocks into rows, merging runs and absorbing short interruptions.
fn foreground_rows(input: &TidyInput, name: &dyn Fn(Option<i64>) -> UserText) -> Vec<Row> {
    let mut fgs: Vec<&Block> = input.blocks.iter().filter(|b| !b.agent_only).collect();
    // Densest first at one start, so the foreground claimant covers a concurrent
    // background share of the same slices rather than the other way round.
    fgs.sort_by_key(|b| (b.start.utc, Reverse(density(b)), order_key(b.topic)));
    let mut rows: Vec<Row> = Vec::new();
    for b in fgs {
        let kind = RowKind::Topic {
            id: b.topic,
            name: name(b.topic),
        };
        // A concurrent background share (another topic's agent turn under the timer)
        // folds into the row covering it: no own row, seconds stay with its topic.
        // When it runs past that row, its own row starts at the row's end.
        if let Some(cover) = rows
            .iter()
            .filter(|r| {
                !is_topic_row(r, b.topic) && r.start.utc <= b.start.utc && b.start.utc < r.end.utc
            })
            .max_by_key(|r| r.end.utc)
        {
            if b.end.utc > cover.end.utc {
                rows.push(row(cover.end, b.end, kind, b.share_seconds));
            }
            continue;
        }
        if let Some(k) = absorber(&rows, b, &input.breaks) {
            rows.truncate(k + 1);
            let r = &mut rows[k];
            if b.end.utc > r.end.utc {
                r.end = b.end;
            }
            r.exact_seconds += b.share_seconds;
            continue;
        }
        rows.push(row(b.start, b.end, kind, b.share_seconds));
    }
    rows
}

/// Share seconds per wall-clock millisecond, scaled; the timer's block is denser
/// than a background share of the same slices.
fn density(b: &Block) -> i128 {
    let len = b.start.utc.duration_until(b.end.utc).as_millis().max(1);
    i128::from(b.share_seconds) * 1_000_000 / len
}

/// Step 3: merge each topic's closest pair of rows (ties: earliest) until it has at most
/// [`MAX_ROWS_PER_TOPIC`]. Never across a break, so a topic can stay above the cap.
fn cap(rows: &mut Vec<Row>, breaks: &[(Instant, Instant)]) {
    let mut ids: Vec<Option<i64>> = rows.iter().filter_map(topic_of).collect();
    ids.sort_by_key(|&k| order_key(k));
    ids.dedup();
    for id in ids {
        loop {
            let idx: Vec<usize> = (0..rows.len())
                .filter(|&k| is_topic_row(&rows[k], id))
                .collect();
            if idx.len() <= MAX_ROWS_PER_TOPIC {
                break;
            }
            let pair = idx
                .windows(2)
                .filter(|w| !crosses_break(breaks, sec(rows[w[0]].end), sec(rows[w[1]].start)))
                .min_by_key(|w| (sec(rows[w[1]].start) - sec(rows[w[0]].end), w[0]));
            let Some(&[a, b]) = pair else { break };
            let later = rows.remove(b);
            rows[a].end = later.end;
            rows[a].exact_seconds += later.exact_seconds;
        }
    }
}

/// Sorted, disjoint union of spans in seconds.
fn union(spans: impl IntoIterator<Item = (i64, i64)>) -> Vec<(i64, i64)> {
    let mut v: Vec<(i64, i64)> = spans.into_iter().filter(|(s, e)| s < e).collect();
    v.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::new();
    for (s, e) in v {
        match out.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

fn overlap_seconds(parts: &[(Instant, Instant)], gaps: &[(i64, i64)]) -> i64 {
    parts
        .iter()
        .map(|&(s, e)| {
            gaps.iter()
                .map(|&(gs, ge)| (sec(e).min(ge) - sec(s).max(gs)).max(0))
                .sum::<i64>()
        })
        .sum()
}

/// Step 6: one `AgentOnly` row per session row; agent-only blocks no session covers get
/// their own row (merged while touching) so no time disappears.
fn agent_rows(input: &TidyInput, name: &dyn Fn(Option<i64>) -> UserText) -> Vec<Row> {
    let covered = |b: &Block| {
        input.sessions.iter().any(|s| {
            s.topic_id == b.topic
                && s.parts
                    .iter()
                    .any(|p| p.0.utc <= b.start.utc && b.end.utc <= p.1.utc)
        })
    };
    let mut rows: Vec<Row> = input
        .sessions
        .iter()
        .map(|s| {
            let kind = RowKind::AgentOnly {
                id: s.topic_id,
                name: name(s.topic_id),
            };
            let mut r = row(s.start, s.end, kind, s.seconds);
            r.parts.clone_from(&s.parts);
            r
        })
        .collect();
    let mut loose: Vec<&Block> = input
        .blocks
        .iter()
        .filter(|b| b.agent_only && !covered(b))
        .collect();
    loose.sort_by_key(|b| (b.start.utc, order_key(b.topic)));
    let mut extra: Vec<Row> = Vec::new();
    for b in loose {
        if let Some(r) = extra
            .last_mut()
            .filter(|r| topic_of(r) == Some(b.topic) && b.start.utc <= r.end.utc)
        {
            if b.end.utc > r.end.utc {
                r.end = b.end;
            }
            r.exact_seconds += b.share_seconds;
            r.parts.push((b.start, b.end));
            continue;
        }
        let kind = RowKind::AgentOnly {
            id: b.topic,
            name: name(b.topic),
        };
        let mut r = row(b.start, b.end, kind, b.share_seconds);
        r.parts.push((b.start, b.end));
        extra.push(r);
    }
    rows.extend(extra);
    let idle = union(
        input
            .away
            .iter()
            .chain(&input.breaks)
            .map(|&(s, e)| (sec(s), sec(e))),
    );
    for r in &mut rows {
        r.agent_in_gap_seconds = overlap_seconds(&r.parts, &idle).min(r.exact_seconds);
    }
    rows
}

/// The parts of `parts` inside `away` or `breaks`: what `d` drops from a session row,
/// exactly the time [`Row::agent_in_gap_seconds`] counts.
#[must_use]
pub fn in_gap_parts(
    parts: &[(Instant, Instant)],
    away: &[(Instant, Instant)],
    breaks: &[(Instant, Instant)],
) -> Vec<(Instant, Instant)> {
    let mut spans: Vec<(Instant, Instant)> = away.iter().chain(breaks).copied().collect();
    spans.sort_by_key(|s| s.0.utc);
    let mut merged: Vec<(Instant, Instant)> = Vec::new();
    for (s, e) in spans {
        match merged.last_mut() {
            Some(last) if s.utc <= last.1.utc => {
                if e.utc > last.1.utc {
                    last.1 = e;
                }
            }
            _ => merged.push((s, e)),
        }
    }
    let mut out = Vec::new();
    for &(ps, pe) in parts {
        for &(gs, ge) in &merged {
            let s = if gs.utc > ps.utc { gs } else { ps };
            let e = if ge.utc < pe.utc { ge } else { pe };
            if s.utc < e.utc {
                out.push((s, e));
            }
        }
    }
    out
}

/// Step 7: holes of at least [`GAP_MIN`] between the first and last row.
fn gap_rows(rows: &[Row]) -> Vec<Row> {
    let mut spans: Vec<(Instant, Instant)> = Vec::new();
    for r in rows {
        if r.parts.is_empty() {
            spans.push((r.start, r.end));
        } else {
            spans.extend(r.parts.iter().copied());
        }
    }
    spans.sort_by_key(|s| s.0.utc);
    let mut out = Vec::new();
    let mut reach: Option<Instant> = None;
    for (s, e) in spans {
        if let Some(end) = reach
            && sec(s) - sec(end) >= GAP_MIN
        {
            out.push(row(end, s, RowKind::Gap, sec(s) - sec(end)));
        }
        if reach.is_none_or(|end| e.utc > end.utc) {
            reach = Some(e);
        }
    }
    out
}

/// Step 8: each note to the row showing the block that owns its time ([`note_owner`]
/// over the input blocks), branch notes by their start; several join with `; `.
fn attach_notes(input: &TidyInput, rows: &mut [Row]) {
    // Owner block from the input blocks, then the row showing it: its own topic's row
    // covering the moment, else whichever row covers it (absorbed or folded time).
    let row_at = |at: jiff::Timestamp| {
        let covers = |r: &Row| r.start.utc <= at && at < r.end.utc;
        let block = note_owner(&input.blocks, at).map(|k| &input.blocks[k])?;
        let agent = |r: &Row| matches!(r.kind, RowKind::AgentOnly { .. });
        rows.iter()
            .position(|r| {
                covers(r) && topic_of(r) == Some(block.topic) && agent(r) == block.agent_only
            })
            .or_else(|| rows.iter().position(|r| covers(r) && topic_of(r).is_some()))
    };
    let mut texts: Vec<(jiff::Timestamp, UserText)> = input
        .notes
        .iter()
        .map(|n| (n.at.utc, UserText::note(n)))
        .chain(
            input
                .branch_notes
                .iter()
                .map(|(s, _, t)| (s.utc, t.clone())),
        )
        .collect();
    texts.sort_by_key(|(at, _)| *at);
    let mut per_row: Vec<Vec<UserText>> = vec![Vec::new(); rows.len()];
    for (at, text) in texts {
        if let Some(k) = row_at(at) {
            let list = &mut per_row[k];
            if !list.contains(&text) {
                list.push(text);
            }
        }
    }
    for (r, list) in rows.iter_mut().zip(per_row) {
        r.note = UserText::joined(&list);
    }
}

/// Steps 4-5: rounded topic totals ([`round_units`], the report rule),
/// each topic's total spread over its rows, and permille. Topics are never dropped.
/// A topic whose time was all absorbed has no row; its seconds live only in `topics`.
fn shares(
    input: &TidyInput,
    rows: &mut [Row],
    name: &dyn Fn(Option<i64>) -> UserText,
) -> Vec<TopicShare> {
    let mut exact: Vec<(Option<i64>, i64)> = Vec::new();
    for b in &input.blocks {
        match exact.iter_mut().find(|(k, _)| *k == b.topic) {
            Some((_, s)) => *s += b.share_seconds,
            None => exact.push((b.topic, b.share_seconds)),
        }
    }
    exact.sort_by_key(|&(k, s)| (Reverse(s), order_key(k)));
    let weights: Vec<i64> = exact.iter().map(|e| e.1).collect();
    // Unit 0 means exact: one-second units round nothing.
    let unit = (i64::from(input.round_minutes) * 60).max(1);
    let units = round_units(&weights, unit);
    let permille = largest_remainder(&weights, 1000);
    let mut out = Vec::new();
    for (k, &(id, exact_seconds)) in exact.iter().enumerate() {
        let seconds = units[k] * unit;
        let idx: Vec<usize> = (0..rows.len())
            .filter(|&r| topic_of(&rows[r]) == Some(id))
            .collect();
        let row_weights: Vec<i64> = idx.iter().map(|&r| rows[r].exact_seconds).collect();
        for (&r, u) in idx.iter().zip(largest_remainder(&row_weights, units[k])) {
            rows[r].seconds = u * unit;
        }
        out.push(TopicShare {
            id,
            name: name(id),
            seconds,
            exact_seconds,
            permille: u16::try_from(permille[k]).unwrap_or(u16::MAX),
        });
    }
    out
}

/// Tidy one day (plan 06 spec, steps 1-8). Pure and deterministic.
#[must_use]
pub fn tidy(input: &TidyInput) -> TidyDay {
    let name = |id: Option<i64>| match id {
        None => UserText::topic(UNSORTED),
        Some(id) => input
            .names
            .iter()
            .find(|(k, _)| *k == id)
            .map_or_else(|| UserText::topic(&format!("#{id}")), |(_, n)| n.clone()),
    };
    let mut rows = foreground_rows(input, &name);
    cap(&mut rows, &input.breaks);
    rows.extend(agent_rows(input, &name));
    rows.extend(
        input
            .breaks
            .iter()
            .map(|&(s, e)| row(s, e, RowKind::Break, (sec(e) - sec(s)).max(0))),
    );
    rows.sort_by_key(|r| (r.start.utc, rank(&r.kind)));
    let gaps = gap_rows(&rows);
    rows.extend(gaps);
    rows.sort_by_key(|r| (r.start.utc, rank(&r.kind)));
    let topics = shares(input, &mut rows, &name);
    attach_notes(input, &mut rows);
    TidyDay {
        day: input.day,
        rows,
        topics,
        break_seconds: input
            .breaks
            .iter()
            .map(|&(s, e)| (sec(e) - sec(s)).max(0))
            .sum(),
        agent_only_seconds: input
            .blocks
            .iter()
            .filter(|b| b.agent_only)
            .map(|b| b.share_seconds)
            .sum(),
    }
}

/// The topic `Enter` picks for a gap: a tentative meeting overlapping it (plan 05),
/// else the topic of the row before it.
#[must_use]
pub fn gap_guess(input: &TidyInput, gap: &Row, before: Option<&Row>) -> Option<i64> {
    input
        .guesses
        .iter()
        .find(|(s, e, _)| s.utc < gap.end.utc && e.utc > gap.start.utc)
        .map(|g| g.2)
        .or_else(|| before.and_then(topic_of).flatten())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::time::Day;
    use crate::features::agent::SessionRow;
    use crate::features::attribution::ABSORB_MAX_S;
    use crate::features::tracking::Note;
    use jiff::civil::date;

    fn at(s: i64, offset: jiff::tz::Offset) -> Instant {
        Instant {
            utc: jiff::Timestamp::from_second(s).unwrap(),
            offset,
        }
    }

    const MIN: i64 = 60;
    const H: i64 = 3600;
    /// 2026-03-10 10:00 UTC.
    const T: i64 = 1_773_136_800;
    const A: i64 = 1;
    const B: i64 = 2;
    const C: i64 = 3;

    fn off(i: Instant, hours: i8) -> Instant {
        Instant {
            offset: jiff::tz::offset(hours),
            ..i
        }
    }

    fn i(s: i64) -> Instant {
        at(T + s, jiff::tz::Offset::UTC)
    }

    fn blk(topic: Option<i64>, s: i64, e: i64, agent_only: bool) -> Block {
        Block {
            day: Day(date(2026, 3, 10)),
            start: i(s),
            end: i(e),
            topic,
            share_seconds: e - s,
            agent_only,
        }
    }

    fn fg(topic: i64, s: i64, e: i64) -> Block {
        blk(Some(topic), s, e, false)
    }

    fn input(blocks: Vec<Block>) -> TidyInput {
        TidyInput {
            day: Day(date(2026, 3, 10)),
            blocks,
            breaks: Vec::new(),
            away: Vec::new(),
            sessions: Vec::new(),
            branch_notes: Vec::new(),
            notes: Vec::new(),
            names: vec![
                (A, UserText::topic("Acme")),
                (B, UserText::topic("Bolt")),
                (C, UserText::topic("Cove")),
            ],
            guesses: Vec::new(),
            round_minutes: 0,
            min_minutes: 0,
        }
    }

    fn topic_rows(d: &TidyDay, id: i64) -> Vec<&Row> {
        d.rows
            .iter()
            .filter(|r| matches!(&r.kind, RowKind::Topic { id: Some(x), .. } if *x == id))
            .collect()
    }

    fn share(d: &TidyDay, id: Option<i64>) -> &TopicShare {
        d.topics.iter().find(|t| t.id == id).unwrap()
    }

    fn gaps(d: &TidyDay) -> Vec<(i64, i64)> {
        d.rows
            .iter()
            .filter(|r| r.kind == RowKind::Gap)
            .map(|r| (sec(r.start) - T, sec(r.end) - T))
            .collect()
    }

    #[test]
    fn touching_same_topic_runs_merge() {
        let d = tidy(&input(vec![fg(A, 0, H), fg(A, H, 2 * H)]));
        assert_eq!(d.rows.len(), 1);
        assert_eq!(d.rows[0].exact_seconds, 2 * H);
    }

    #[test]
    fn short_interruption_absorbed_seconds_kept() {
        let b = ABSORB_MAX_S - 1;
        let d = tidy(&input(vec![
            fg(A, 0, H),
            fg(B, H, H + b),
            fg(A, H + b, 2 * H + b),
        ]));
        assert_eq!(d.rows.len(), 1);
        assert_eq!(
            (sec(d.rows[0].start) - T, sec(d.rows[0].end) - T),
            (0, 2 * H + b)
        );
        assert_eq!(share(&d, Some(A)).exact_seconds, 2 * H);
        assert_eq!(share(&d, Some(B)).exact_seconds, b);
    }

    #[test]
    fn break_and_agent_only_never_absorbed() {
        let mut inp = input(vec![
            fg(A, 0, H),
            fg(A, H + 4 * MIN, 2 * H),
            blk(Some(A), 2 * H, 2 * H + 10 * MIN, true),
        ]);
        inp.breaks = vec![(i(H), i(H + 4 * MIN))];
        let d = tidy(&inp);
        let kinds: Vec<&str> = d
            .rows
            .iter()
            .map(|r| match r.kind {
                RowKind::Topic { .. } => "topic",
                RowKind::AgentOnly { .. } => "agent",
                RowKind::Break => "break",
                RowKind::Gap => "gap",
            })
            .collect();
        assert_eq!(kinds, ["topic", "break", "topic", "agent"]);
        assert_eq!(d.break_seconds, 4 * MIN);
        assert_eq!(d.agent_only_seconds, 10 * MIN);
        assert_eq!(share(&d, Some(A)).exact_seconds, 2 * H - 4 * MIN + 10 * MIN);
    }

    #[test]
    fn unsorted_kept_separate() {
        let d = tidy(&input(vec![
            fg(A, 0, H),
            blk(None, H, H + 30, false),
            fg(A, H + 30, 2 * H),
        ]));
        assert_eq!(d.rows.len(), 3);
        assert!(matches!(d.rows[1].kind, RowKind::Topic { id: None, .. }));
    }

    #[test]
    fn cap_rows_per_topic() {
        let mut blocks = Vec::new();
        for k in 0..6 {
            blocks.push(fg(A, k * 2 * H, k * 2 * H + H));
            blocks.push(fg(B, k * 2 * H + H, (k + 1) * 2 * H));
        }
        let d = tidy(&input(blocks));
        assert_eq!(topic_rows(&d, A).len(), MAX_ROWS_PER_TOPIC);
        assert_eq!(share(&d, Some(A)).exact_seconds, 6 * H);
        let row_sum: i64 = topic_rows(&d, A).iter().map(|r| r.exact_seconds).sum();
        assert_eq!(row_sum, 6 * H);
    }

    #[test]
    fn rounding_consistent() {
        let mut inp = input(vec![
            fg(A, 0, 52 * MIN),
            fg(B, 52 * MIN, 120 * MIN),
            fg(C, 120 * MIN, 133 * MIN),
            fg(A, 140 * MIN, 150 * MIN),
        ]);
        inp.round_minutes = 5;
        let d = tidy(&inp);
        let unit = 5 * MIN;
        let exact: i64 = d.topics.iter().map(|t| t.exact_seconds).sum();
        let rounded: i64 = d.topics.iter().map(|t| t.seconds).sum();
        assert_eq!(rounded, (exact + unit / 2) / unit * unit);
        for t in &d.topics {
            assert_eq!(t.seconds % unit, 0);
            let rows: i64 = topic_rows(&d, t.id.unwrap())
                .iter()
                .map(|r| r.seconds)
                .sum();
            assert_eq!(rows, t.seconds);
        }
    }

    #[test]
    fn permille_sums_to_1000() {
        let d = tidy(&input(vec![
            fg(A, 0, 20 * MIN),
            fg(B, 20 * MIN, 40 * MIN),
            fg(C, 40 * MIN, 60 * MIN),
        ]));
        let sum: u32 = d.topics.iter().map(|t| u32::from(t.permille)).sum();
        assert_eq!(sum, 1000);
    }

    #[test]
    fn empty_day_has_no_permille() {
        let d = tidy(&input(Vec::new()));
        assert_eq!(d.rows, []);
        assert_eq!(d.topics, []);
        assert_eq!((d.break_seconds, d.agent_only_seconds), (0, 0));
    }

    #[test]
    fn gap_rows_from_15_min() {
        let d = tidy(&input(vec![fg(A, 0, H), fg(A, H + 14 * MIN, 2 * H)]));
        assert_eq!(gaps(&d), []);
        let d = tidy(&input(vec![fg(A, 0, H), fg(B, H + 15 * MIN, 2 * H)]));
        assert_eq!(gaps(&d), [(H, H + 15 * MIN)]);
    }

    #[test]
    fn note_goes_to_owner_row() {
        let mut inp = input(vec![fg(A, 0, H), fg(B, H, 2 * H)]);
        inp.notes = vec![
            Note {
                seq: 1,
                at: i(30 * MIN),
                text: "standup".to_owned(),
                hint: None,
            },
            Note {
                seq: 2,
                at: i(40 * MIN),
                text: "review".to_owned(),
                hint: None,
            },
        ];
        let d = tidy(&inp);
        assert_eq!(
            d.rows[0].note.as_ref().map(UserText::as_str),
            Some("standup; review")
        );
        assert_eq!(d.rows[1].note, None);
    }

    #[test]
    fn background_share_folds_into_covering_row() {
        let d = tidy(&input(vec![fg(B, 0, H), fg(A, 10 * MIN, 20 * MIN)]));
        assert_eq!(d.rows.len(), 1);
        assert!(is_topic_row(&d.rows[0], Some(B)));
        assert_eq!(share(&d, Some(A)).exact_seconds, 10 * MIN);
        let d = tidy(&input(vec![fg(B, 0, H), fg(A, 50 * MIN, H + 10 * MIN)]));
        let spans: Vec<(i64, i64)> = d
            .rows
            .iter()
            .map(|r| (sec(r.start) - T, sec(r.end) - T))
            .collect();
        assert_eq!(spans, [(0, H), (H, H + 10 * MIN)]);
    }

    #[test]
    fn note_owned_by_input_block() {
        // The note falls on the absorbed B block; its row is A's, which spans it.
        let b = ABSORB_MAX_S - 1;
        let mut inp = input(vec![
            fg(A, 0, H),
            fg(B, H, H + b),
            fg(A, H + b, 2 * H),
            fg(C, 2 * H, 3 * H),
        ]);
        inp.notes = vec![Note {
            seq: 1,
            at: i(H + 10),
            text: "ping".to_owned(),
            hint: None,
        }];
        let d = tidy(&inp);
        assert_eq!(d.rows[0].note.as_ref().map(UserText::as_str), Some("ping"));
    }

    #[test]
    fn dst_offsets_kept() {
        let mut a = fg(A, 0, H);
        a.start = off(a.start, 1);
        a.end = off(a.end, 1);
        let mut b = fg(B, H, 2 * H);
        b.start = off(b.start, 2);
        b.end = off(b.end, 2);
        let d = tidy(&input(vec![a, b]));
        assert_eq!(d.rows[0].start.offset, jiff::tz::offset(1));
        assert_eq!(d.rows[1].end.offset, jiff::tz::offset(2));
        assert_eq!((d.rows[0].exact_seconds, d.rows[1].exact_seconds), (H, H));
    }

    #[test]
    fn agent_in_idle_counted_on_session_row() {
        let part = (i(H), i(H + 20 * MIN));
        let mut inp = input(vec![fg(A, 0, H), blk(Some(B), H, H + 20 * MIN, true)]);
        inp.sessions = vec![SessionRow {
            topic_id: Some(B),
            start: part.0,
            end: part.1,
            active_seconds: 20 * MIN,
            seconds: 20 * MIN,
            parts: vec![part],
        }];
        inp.away = vec![(i(H + 5 * MIN), i(2 * H))];
        let d = tidy(&inp);
        let agent: Vec<&Row> = d
            .rows
            .iter()
            .filter(|r| matches!(r.kind, RowKind::AgentOnly { .. }))
            .collect();
        assert_eq!(agent.len(), 1);
        assert_eq!(agent[0].agent_in_gap_seconds, 15 * MIN);
        assert_eq!(agent[0].parts, vec![part]);
        assert_eq!(share(&d, Some(B)).exact_seconds, 20 * MIN);
    }

    #[test]
    fn gap_guess_prefers_tentative_meeting() {
        let mut inp = input(vec![fg(A, 0, H), fg(A, H + 30 * MIN, 2 * H)]);
        let d = tidy(&inp);
        let g = d.rows.iter().position(|r| r.kind == RowKind::Gap).unwrap();
        assert_eq!(gap_guess(&inp, &d.rows[g], Some(&d.rows[g - 1])), Some(A));
        inp.guesses = vec![(i(H + 10 * MIN), i(H + 20 * MIN), B)];
        assert_eq!(gap_guess(&inp, &d.rows[g], Some(&d.rows[g - 1])), Some(B));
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
    }

    /// Back-to-back spans with random holes over `window`: `(start, end)` relative to `T`.
    fn timeline(rng: &mut Rng, window: i64, max_len: u64) -> Vec<(i64, i64)> {
        let mut out = Vec::new();
        let mut at = rng.below(30 * 60);
        loop {
            let len = 1 + rng.below(max_len);
            if at + len > window {
                return out;
            }
            out.push((at, at + len));
            at += len + [0, 0, 30, 600, 1200][usize::try_from(rng.below(5)).unwrap()];
        }
    }

    fn overlap(a: &Row, b: &Row) -> bool {
        a.start.utc < b.end.utc && b.start.utc < a.end.utc
    }

    #[test]
    fn property_clean_preserves_time() {
        let window = 10 * H;
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for case in 0..500 {
            let mut inp = input(Vec::new());
            inp.round_minutes = [0, 5, 15][usize::try_from(rng.below(3)).unwrap()];
            for (s, e) in timeline(&mut rng, window, [90, 40 * 60, 90 * 60][case % 3]) {
                match rng.below(8) {
                    0 => inp.breaks.push((i(s), i(e))),
                    1 => inp.blocks.push(blk(None, s, e, false)),
                    k => {
                        let topic = (k % 3) + 1;
                        inp.blocks.push(fg(topic, s, e));
                        // Concurrent background share of another topic, inside the span.
                        if e - s > 2 && rng.below(3) == 0 {
                            let a = s + rng.below(u64::try_from(e - s).unwrap());
                            let b = a + 1 + rng.below(u64::try_from(e - a).unwrap());
                            let mut bg = fg(topic % 3 + 1, a, b);
                            bg.share_seconds = (b - a) / 3;
                            inp.blocks.push(bg);
                        }
                    }
                }
            }
            for (s, e) in timeline(&mut rng, window, 20 * 60) {
                if rng.below(3) == 0 {
                    let topic = Some(rng.below(4)).filter(|t| *t > 0);
                    inp.blocks.push(blk(topic, s, e, true));
                }
            }
            let d = tidy(&inp);
            let total: i64 = inp.blocks.iter().map(|b| b.share_seconds).sum();
            // (a) exact seconds per topic match the input.
            for t in &d.topics {
                let want: i64 = inp
                    .blocks
                    .iter()
                    .filter(|b| b.topic == t.id)
                    .map(|b| b.share_seconds)
                    .sum();
                assert_eq!(t.exact_seconds, want, "case {case}");
            }
            let exact: i64 = d.topics.iter().map(|t| t.exact_seconds).sum();
            assert_eq!(exact, total, "case {case}");
            // (b) permille sums to 1000 when any time exists.
            let permille: u32 = d.topics.iter().map(|t| u32::from(t.permille)).sum();
            assert_eq!(permille, if total > 0 { 1000 } else { 0 }, "case {case}");
            // (c) sorted; no two non-AgentOnly rows overlap and no two AgentOnly rows
            // overlap. Rows of one topic never overlap. One exception is unavoidable: a
            // cap merge (spec step 3) spans the gap between two rows of a topic, so it
            // covers other topics' rows in that gap, and two merged topics can
            // interleave. So only Topic rows of different topics may overlap, and only
            // when one of them was actually cap-merged.
            assert!(
                d.rows.windows(2).all(|w| w[0].start.utc <= w[1].start.utc),
                "case {case}"
            );
            let agent = |r: &Row| matches!(r.kind, RowKind::AgentOnly { .. });
            let topic = |r: &Row| matches!(r.kind, RowKind::Topic { .. });
            let uncapped = foreground_rows(&inp, &|_| UserText::topic("t"));
            let merged = |r: &Row| {
                let count = |rows: &[Row]| {
                    rows.iter()
                        .filter(|x| topic(x) && topic_of(x) == topic_of(r))
                        .count()
                };
                count(&uncapped) > count(&d.rows)
            };
            for (x, a) in d.rows.iter().enumerate() {
                for b in &d.rows[x + 1..] {
                    if agent(a) != agent(b) || !overlap(a, b) {
                        continue;
                    }
                    let exempt = topic(a)
                        && topic(b)
                        && topic_of(a) != topic_of(b)
                        && (merged(a) || merged(b));
                    assert!(exempt, "case {case}: {a:?} / {b:?}");
                }
            }
            // (d) per topic with rows, row seconds sum to the topic's seconds.
            for t in &d.topics {
                let rows: Vec<&Row> = d
                    .rows
                    .iter()
                    .filter(|r| topic_of(r) == Some(t.id))
                    .collect();
                if !rows.is_empty() {
                    let sum: i64 = rows.iter().map(|r| r.seconds).sum();
                    assert_eq!(sum, t.seconds, "case {case}");
                }
            }
            // (e) rounded day total is the exact total to the nearest unit.
            let unit = i64::from(inp.round_minutes) * 60;
            if unit > 0 {
                let rounded: i64 = d.topics.iter().map(|t| t.seconds).sum();
                assert_eq!(rounded, (total + unit / 2) / unit * unit, "case {case}");
            }
        }
    }
}
