//! Pure report logic: day splitting, totals, rounding, rendering. No clock, no IO.

use std::fmt::Write as _;

use jiff::ToSpan;

use super::model::{DayReport, Error, Format, Range, TopicNote, TopicTotal};
use crate::core::time::{Cutoff, Day, Instant, day_of};
use crate::features::attribution::Block;
use crate::features::attribution::logic::note_owner;
use crate::features::review::Span;
use crate::features::tracking::{Note, Slot, Topic};

/// Cut each span at every day cutoff it crosses (in the span start's offset).
#[must_use]
pub fn split_by_day(spans: &[Span], cutoff: Cutoff) -> Vec<(Day, Span)> {
    let mut out = Vec::new();
    for s in spans {
        let mut cur = *s;
        loop {
            let day = day_of(cur.start, cutoff);
            let boundary = day
                .0
                .checked_add(1.day())
                .ok()
                .map(|d| d.to_datetime(cutoff.0))
                .and_then(|dt| cur.start.offset.to_timestamp(dt).ok());
            match boundary {
                Some(b) if b < cur.end.utc => {
                    let at = crate::core::time::Instant {
                        utc: b,
                        offset: cur.start.offset,
                    };
                    out.push((day, Span { end: at, ..cur }));
                    cur.start = at;
                }
                _ => {
                    out.push((day, cur));
                    break;
                }
            }
        }
    }
    out
}

fn secs(s: &Span) -> i64 {
    s.start.utc.duration_until(s.end.utc).as_secs()
}

/// Name shown for time with no topic (an agent session no rule placed).
pub const UNSORTED: &str = "unsorted";

/// Exact totals for `day` from attribution blocks. Agent-only time counts toward its
/// topic and is also summed in `agent_only_seconds`. Breaks come from the effective
/// spans. Notes inside a block of that day become its topic's description, followed by
/// the distinct branch notes (`topic_notes`) of that day and topic.
#[must_use]
pub fn day_report(
    day: Day,
    blocks: &[Block],
    spans: &[(Day, Span)],
    topics: &[Topic],
    notes: &[Note],
    hinted: &[(i64, Instant, Instant)],
    topic_notes: &[TopicNote],
) -> DayReport {
    let name = |id: Option<i64>| match id {
        Some(id) => topics
            .iter()
            .find(|t| t.id.0 == id)
            .map_or_else(|| format!("#{id}"), |t| t.name.clone()),
        None => UNSORTED.to_owned(),
    };
    let today: Vec<&Block> = blocks.iter().filter(|b| b.day == day).collect();
    // Each note goes to one block: the densest covering it (the timer's, when shared).
    // A hint's note goes to the first block overlapping time its hint claimed (spec S5),
    // else to its time like any note.
    let owners: Vec<Option<usize>> = notes
        .iter()
        .map(|n| {
            // A hint that claimed no time (a timer covered it) keeps its note by time.
            n.hint
                .and_then(|h| {
                    today.iter().position(|b| {
                        !b.agent_only
                            && hinted.iter().any(|&(id, s, e)| {
                                id == h && s.utc < b.end.utc && b.start.utc < e.utc
                            })
                    })
                })
                .or_else(|| note_owner(today.iter().copied(), n.at.utc))
        })
        .collect();
    let mut totals: Vec<(TopicTotal, Vec<&Note>)> = Vec::new();
    let mut agent_only_seconds = 0;
    for (i, b) in today.iter().enumerate() {
        if b.agent_only {
            agent_only_seconds += b.share_seconds;
        }
        let n = name(b.topic);
        let inside = notes
            .iter()
            .zip(&owners)
            .filter(|(_, o)| **o == Some(i))
            .map(|(n, _)| n);
        if let Some((t, ns)) = totals.iter_mut().find(|(t, _)| t.topic == n) {
            t.seconds += b.share_seconds;
            ns.extend(inside);
        } else {
            totals.push((
                TopicTotal {
                    topic: n,
                    seconds: b.share_seconds,
                    description: String::new(),
                },
                inside.collect(),
            ));
        }
    }
    let break_seconds = spans
        .iter()
        .filter(|(d, s)| *d == day && s.what == Slot::Break)
        .map(|(_, s)| secs(s))
        .sum();
    let mut branch: Vec<&TopicNote> = topic_notes.iter().filter(|n| n.day == day).collect();
    branch.sort_by_key(|n| n.at.utc);
    let mut topics: Vec<TopicTotal> = totals
        .into_iter()
        .map(|(mut t, mut ns)| {
            ns.sort_by_key(|n| (n.at.utc, n.seq));
            let mut parts: Vec<&str> = ns.iter().map(|n| n.text.as_str()).collect();
            for b in branch.iter().filter(|b| name(b.topic_id) == t.topic) {
                if !parts.contains(&b.text.as_str()) {
                    parts.push(&b.text);
                }
            }
            t.description = parts.join("; ");
            t
        })
        .collect();
    sort(&mut topics);
    DayReport {
        day,
        tracked_seconds: topics.iter().map(|t| t.seconds).sum(),
        topics,
        break_seconds,
        agent_only_seconds,
    }
}

fn sort(topics: &mut [TopicTotal]) {
    topics.sort_by(|a, b| {
        b.seconds
            .cmp(&a.seconds)
            .then_with(|| a.topic.cmp(&b.topic))
    });
}

/// Split `total_units` over `weights` in proportion by largest remainder (Hamilton):
/// each gets the floor of its quota, leftover units go to the largest remainders,
/// ties to the earliest index. The result sums to `total_units` whenever any weight is
/// positive; negative weights count as zero; all zero weights get nothing.
#[must_use]
pub fn largest_remainder(weights: &[i64], total_units: i64) -> Vec<i64> {
    let w: Vec<i128> = weights.iter().map(|&x| i128::from(x.max(0))).collect();
    let sum: i128 = w.iter().sum();
    let total = i128::from(total_units.max(0));
    if sum == 0 {
        return vec![0; weights.len()];
    }
    let mut units: Vec<i128> = w.iter().map(|x| x * total / sum).collect();
    let short = usize::try_from(total - units.iter().sum::<i128>()).unwrap_or(0);
    let mut order: Vec<usize> = (0..w.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(w[i] * total % sum));
    for i in order.into_iter().take(short) {
        units[i] += 1;
    }
    units
        .into_iter()
        .map(|u| i64::try_from(u).unwrap_or(i64::MAX))
        .collect()
}

/// Round seconds to `unit` per day: the day total goes to the nearest unit; each
/// entry gets `seconds / unit` floored, and the leftover units go one each to the
/// largest `seconds % unit`, ties to the earliest index. Result in units; `unit > 0`.
#[must_use]
pub fn round_units(seconds: &[i64], unit: i64) -> Vec<i64> {
    let total: i64 = seconds.iter().sum();
    let target = (total + unit / 2) / unit;
    let mut units: Vec<i64> = seconds.iter().map(|s| s / unit).collect();
    let short = usize::try_from(target - units.iter().sum::<i64>()).unwrap_or(0);
    let mut order: Vec<usize> = (0..seconds.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(seconds[i] % unit));
    for i in order.into_iter().take(short) {
        units[i] += 1;
    }
    units
}

/// Drop topics under `min_minutes`, then round per day with [`round_units`].
/// `round_minutes == 0` leaves times exact. `tracked_seconds` and breaks stay exact.
#[must_use]
pub fn round(report: &DayReport, round_minutes: u32, min_minutes: u32) -> DayReport {
    let min = i64::from(min_minutes) * 60;
    let mut topics: Vec<TopicTotal> = report
        .topics
        .iter()
        .filter(|t| t.seconds >= min)
        .cloned()
        .collect();
    let unit = i64::from(round_minutes) * 60;
    if unit > 0 {
        let seconds: Vec<i64> = topics.iter().map(|t| t.seconds).collect();
        let units = round_units(&seconds, unit);
        for (t, u) in topics.iter_mut().zip(units) {
            t.seconds = u * unit;
        }
        sort(&mut topics);
    }
    DayReport {
        topics,
        ..report.clone()
    }
}

/// `1h15` style.
#[must_use]
pub fn hm(seconds: i64) -> String {
    let mins = seconds.max(0) / 60;
    format!("{}h{:02}", mins / 60, mins % 60)
}

fn md_cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_owned()
    }
}

fn is_empty(r: &DayReport) -> bool {
    r.topics.is_empty() && r.break_seconds == 0
}

/// Topic totals over several days, seconds descending.
#[must_use]
pub fn totals(reports: &[DayReport]) -> Vec<(String, i64)> {
    let mut out: Vec<(String, i64)> = Vec::new();
    for t in reports.iter().flat_map(|r| &r.topics) {
        match out.iter_mut().find(|(n, _)| *n == t.topic) {
            Some((_, s)) => *s += t.seconds,
            None => out.push((t.topic.clone(), t.seconds)),
        }
    }
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

/// Render reports. Days with nothing tracked are left out.
#[must_use]
pub fn render(reports: &[DayReport], format: Format) -> String {
    let days: Vec<&DayReport> = reports.iter().filter(|r| !is_empty(r)).collect();
    let mut out = String::new();
    match format {
        Format::Md => {
            if days.is_empty() {
                return "Nothing tracked.\n".to_owned();
            }
            for r in &days {
                let _ = writeln!(out, "## {}\n", r.day.0.strftime("%Y-%m-%d (%a)"));
                out.push_str("| Topic | Time | Description |\n|---|---|---|\n");
                for t in &r.topics {
                    let _ = writeln!(
                        out,
                        "| {} | {} | {} |",
                        md_cell(&t.topic),
                        hm(t.seconds),
                        md_cell(&t.description)
                    );
                }
                let sum: i64 = r.topics.iter().map(|t| t.seconds).sum();
                let _ = writeln!(out, "| **Total** | {} | |", hm(sum));
                if r.break_seconds > 0 {
                    let _ = writeln!(out, "\nBreaks: {}", hm(r.break_seconds));
                }
                if r.agent_only_seconds > 0 {
                    let _ = writeln!(out, "\nAgent-only: {}", hm(r.agent_only_seconds));
                }
                out.push('\n');
            }
            if reports.len() > 1 {
                out.push_str("## Week\n\n| Topic | Time |\n|---|---|\n");
                let all = totals(reports);
                for (n, s) in &all {
                    let _ = writeln!(out, "| {} | {} |", md_cell(n), hm(*s));
                }
                let sum: i64 = all.iter().map(|(_, s)| s).sum();
                let _ = writeln!(out, "| **Total** | {} |", hm(sum));
            }
        }
        Format::Csv => {
            out.push_str("day,topic,minutes,hours,description\n");
            for r in &days {
                let day = r.day.0.strftime("%Y-%m-%d").to_string();
                let rows = r
                    .topics
                    .iter()
                    .map(|t| (t.topic.as_str(), t.seconds, t.description.as_str()))
                    .chain((r.break_seconds > 0).then_some(("break", r.break_seconds, "")));
                for (topic, s, desc) in rows {
                    let hundredths = (s * 100 + 1800) / 3600;
                    let _ = writeln!(
                        out,
                        "{day},{},{},{}.{:02},{}",
                        csv_field(topic),
                        (s + 30) / 60,
                        hundredths / 100,
                        hundredths % 100,
                        csv_field(desc)
                    );
                }
            }
        }
    }
    out
}

/// `today` (or none), `yesterday`, `week` or `YYYY-MM-DD`.
pub fn parse_range(text: Option<&str>, today: Day) -> Result<Range, Error> {
    let bad = || Error::BadRange(text.unwrap_or_default().to_owned());
    match text.map(str::trim) {
        None | Some("today") => Ok(Range::Day(today)),
        Some("yesterday") => Ok(Range::Day(Day(today.0.yesterday().map_err(|_| bad())?))),
        Some("week") => {
            let back = i64::from(today.0.weekday().to_monday_zero_offset());
            Ok(Range::Week(Day(today
                .0
                .checked_sub(back.days())
                .map_err(|_| bad())?)))
        }
        Some(t) => t
            .parse::<jiff::civil::Date>()
            .map(|d| Range::Day(Day(d)))
            .map_err(|_| bad()),
    }
}

/// The days a range covers, oldest first.
#[must_use]
pub fn days(range: Range) -> Vec<Day> {
    match range {
        Range::Day(d) => vec![d],
        Range::Week(monday) => (0..7)
            .filter_map(|i: i64| monday.0.checked_add(i.days()).ok().map(Day))
            .collect(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::time::Instant;
    use crate::features::tracking::TopicId;
    use jiff::civil::date;

    const MIN: i64 = 60_000;
    const H: i64 = 60 * MIN;

    fn at(ms: i64) -> Instant {
        Instant {
            utc: jiff::Timestamp::from_millisecond(ms).unwrap(),
            offset: jiff::tz::Offset::UTC,
        }
    }

    fn topic(id: i64, name: &str) -> Topic {
        Topic {
            id: TopicId(id),
            name: name.to_owned(),
        }
    }

    fn total(topics: &[(&str, i64)]) -> DayReport {
        DayReport {
            day: Day(date(1970, 1, 1)),
            topics: topics
                .iter()
                .map(|(n, m)| TopicTotal {
                    topic: (*n).to_owned(),
                    seconds: m * 60,
                    description: String::new(),
                })
                .collect(),
            break_seconds: 0,
            agent_only_seconds: 0,
            tracked_seconds: topics.iter().map(|(_, m)| m * 60).sum(),
        }
    }

    fn block(topic: Option<i64>, s: i64, e: i64, share: i64, agent_only: bool) -> Block {
        Block {
            day: Day(date(1970, 1, 1)),
            start: at(s),
            end: at(e),
            topic,
            share_seconds: share,
            agent_only,
        }
    }

    #[test]
    fn hint_note_goes_to_the_hinted_block() {
        let base = 9 * H;
        let blocks = [
            block(Some(1), base, base + 30 * MIN, 1800, false),
            block(Some(2), base + 30 * MIN, base + 60 * MIN, 1800, false),
        ];
        let note = Note {
            at: at(base + 5 * MIN),
            seq: 0,
            text: "hinted".to_owned(),
            hint: Some(7),
        };
        let hinted = [(7, at(base + 40 * MIN), at(base + 50 * MIN))];
        let r = day_report(
            Day(date(1970, 1, 1)),
            &blocks,
            &[],
            &[topic(1, "a"), topic(2, "b")],
            &[note],
            &hinted,
            &[],
        );
        let got: Vec<(&str, &str)> = r
            .topics
            .iter()
            .map(|t| (t.topic.as_str(), t.description.as_str()))
            .collect();
        assert_eq!(got, vec![("a", ""), ("b", "hinted")]);
    }

    #[test]
    fn hint_note_without_hinted_time_falls_back_to_its_time() {
        let base = 9 * H;
        let blocks = [block(Some(1), base, base + 30 * MIN, 1800, false)];
        let note = Note {
            at: at(base + 5 * MIN),
            seq: 0,
            text: "PR 42".to_owned(),
            hint: Some(7),
        };
        let r = day_report(
            Day(date(1970, 1, 1)),
            &blocks,
            &[],
            &[topic(1, "a")],
            &[note],
            &[],
            &[],
        );
        assert_eq!(r.topics[0].description, "PR 42");
    }

    #[test]
    fn totals_from_blocks() {
        let base = 9 * H;
        let blocks = [
            block(Some(1), base, base + 30 * MIN, 1200, false),
            block(None, base, base + 30 * MIN, 600, false),
            block(None, base + 30 * MIN, base + 60 * MIN, 1800, true),
        ];
        let breaks = [(
            Day(date(1970, 1, 1)),
            Span {
                what: Slot::Break,
                start: at(base + 30 * MIN),
                end: at(base + 60 * MIN),
            },
        )];
        let note = Note {
            at: at(base + 40 * MIN),
            seq: 0,
            text: "n".to_owned(),
            hint: None,
        };
        let r = day_report(
            Day(date(1970, 1, 1)),
            &blocks,
            &breaks,
            &[topic(1, "a")],
            &[note],
            &[],
            &[],
        );
        let got: Vec<(&str, i64, &str)> = r
            .topics
            .iter()
            .map(|t| (t.topic.as_str(), t.seconds, t.description.as_str()))
            .collect();
        assert_eq!(got, vec![(UNSORTED, 2400, "n"), ("a", 1200, "")]);
        assert_eq!(r.tracked_seconds, 3600);
        assert_eq!(r.break_seconds, 1800);
        assert_eq!(r.agent_only_seconds, 1800);
    }

    #[test]
    fn branch_notes_fill_the_description_once_per_topic_and_day() {
        let base = 9 * H;
        let d = Day(date(1970, 1, 1));
        let blocks = [block(Some(1), base, base + 60 * MIN, 3600, true)];
        let tn = |m: i64, topic: Option<i64>, text: &str| TopicNote {
            day: d,
            at: at(base + m * MIN),
            topic_id: topic,
            text: text.to_owned(),
        };
        let note = Note {
            at: at(base + 5 * MIN),
            seq: 0,
            text: "typed".to_owned(),
            hint: None,
        };
        let notes = [
            tn(30, Some(1), "ABC-2"),
            tn(10, Some(1), "ABC-1"),
            tn(40, Some(1), "ABC-1"),
            tn(20, Some(2), "OTHER-9"),
        ];
        let r = day_report(d, &blocks, &[], &[topic(1, "a")], &[note], &[], &notes);
        assert_eq!(r.topics[0].description, "typed; ABC-1; ABC-2");
        assert_eq!(csv_field(&r.topics[0].description), "typed; ABC-1; ABC-2");
    }

    #[test]
    fn rounding_bound() {
        let cases: [&[i64]; 4] = [&[7; 7], &[22, 22, 22], &[1, 1, 1, 59], &[8, 8]];
        for mins in cases {
            let named: Vec<(String, i64)> = mins
                .iter()
                .enumerate()
                .map(|(i, m)| (format!("t{i}"), *m))
                .collect();
            let refs: Vec<(&str, i64)> = named.iter().map(|(n, m)| (n.as_str(), *m)).collect();
            let r = round(&total(&refs), 15, 0);
            let rounded: i64 = r.topics.iter().map(|t| t.seconds).sum();
            let diff = rounded - r.tracked_seconds;
            assert!(diff.abs() <= 15 * 60 / 2, "{mins:?}: {diff}");
            assert_eq!(rounded % (15 * 60), 0);
        }
    }

    /// Pins the per-unit rule: floors of `seconds / unit`, leftovers by `seconds % unit`.
    #[test]
    fn rounding_split_pinned() {
        let r = round(&total(&[("a", 1), ("b", 1), ("c", 6)]), 5, 0);
        let got: Vec<(&str, i64)> = r
            .topics
            .iter()
            .map(|t| (t.topic.as_str(), t.seconds))
            .collect();
        assert_eq!(got, [("a", 300), ("c", 300), ("b", 0)]);
    }

    #[test]
    fn min_drops_short() {
        let r = round(&total(&[("a", 30), ("b", 4)]), 0, 5);
        assert_eq!(r.topics.len(), 1);
        assert_eq!(r.topics[0].topic, "a");
    }

    #[test]
    fn csv_quotes_description() {
        let mut r = total(&[("a", 60)]);
        r.topics[0].description = "a, \"b\"".to_owned();
        let csv = render(&[r], Format::Csv);
        assert!(csv.contains(",\"a, \"\"b\"\"\"\n"), "{csv}");
    }

    #[test]
    fn range_week_is_monday() {
        // 2026-03-12 is a Thursday.
        assert_eq!(
            parse_range(Some("week"), Day(date(2026, 3, 12))).unwrap(),
            Range::Week(Day(date(2026, 3, 9)))
        );
        assert!(matches!(
            parse_range(Some("nope"), Day(date(2026, 3, 12))),
            Err(Error::BadRange(_))
        ));
    }
}
