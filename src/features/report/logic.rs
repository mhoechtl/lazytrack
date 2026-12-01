//! Pure report logic: day splitting, totals, rounding, rendering. No clock, no IO.

use std::fmt::Write as _;

use jiff::ToSpan;

use super::model::{DayReport, Error, Format, Range, TopicTotal};
use crate::core::time::{Cutoff, Day, day_of};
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

/// Exact totals for `day`. Notes inside a topic span of that day become its description.
#[must_use]
pub fn day_report(day: Day, spans: &[(Day, Span)], topics: &[Topic], notes: &[Note]) -> DayReport {
    let name = |slot: Slot| match slot {
        Slot::Topic(id) => topics
            .iter()
            .find(|t| t.id == id)
            .map_or_else(|| format!("#{}", id.0), |t| t.name.clone()),
        Slot::Break => String::new(),
    };
    let mut totals: Vec<(TopicTotal, Vec<&Note>)> = Vec::new();
    let mut break_seconds = 0;
    for (_, s) in spans.iter().filter(|(d, _)| *d == day) {
        if s.what == Slot::Break {
            break_seconds += secs(s);
            continue;
        }
        let n = name(s.what);
        let inside = notes
            .iter()
            .filter(|note| s.start.utc <= note.at.utc && note.at.utc < s.end.utc);
        if let Some((t, ns)) = totals.iter_mut().find(|(t, _)| t.topic == n) {
            t.seconds += secs(s);
            ns.extend(inside);
        } else {
            totals.push((
                TopicTotal {
                    topic: n,
                    seconds: secs(s),
                    description: String::new(),
                },
                inside.collect(),
            ));
        }
    }
    let mut topics: Vec<TopicTotal> = totals
        .into_iter()
        .map(|(mut t, mut ns)| {
            ns.sort_by_key(|n| (n.at.utc, n.seq));
            t.description = ns
                .iter()
                .map(|n| n.text.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            t
        })
        .collect();
    sort(&mut topics);
    DayReport {
        day,
        tracked_seconds: topics.iter().map(|t| t.seconds).sum(),
        topics,
        break_seconds,
    }
}

fn sort(topics: &mut [TopicTotal]) {
    topics.sort_by(|a, b| {
        b.seconds
            .cmp(&a.seconds)
            .then_with(|| a.topic.cmp(&b.topic))
    });
}

/// Drop topics under `min_minutes`, then round per day by largest remainder:
/// the day total goes to the nearest unit and units go to topics by floor,
/// then largest remainder. `round_minutes == 0` leaves times exact.
/// `tracked_seconds` and breaks stay exact.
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
        let total: i64 = topics.iter().map(|t| t.seconds).sum();
        let target = (total + unit / 2) / unit;
        let mut units: Vec<i64> = topics.iter().map(|t| t.seconds / unit).collect();
        let short = usize::try_from(target - units.iter().sum::<i64>()).unwrap_or(0);
        let mut order: Vec<usize> = (0..topics.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(topics[i].seconds % unit));
        for i in order.into_iter().take(short) {
            units[i] += 1;
        }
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
    use crate::core::time::{DEFAULT_DAY_CUTOFF, Instant};
    use crate::features::review::closed;
    use crate::features::tracking::{TimerInterval, TopicId};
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
            tracked_seconds: topics.iter().map(|(_, m)| m * 60).sum(),
        }
    }

    #[test]
    fn rows_sum_to_wall_clock() {
        let iv = |what, s: i64, e: Option<i64>| TimerInterval {
            what,
            start: at(s),
            end: e.map(at),
        };
        let a = Slot::Topic(TopicId(1));
        let b = Slot::Topic(TopicId(2));
        let c = Slot::Topic(TopicId(3));
        let base = 9 * H;
        let intervals = [
            iv(a, base, Some(base + 80 * MIN)),
            iv(Slot::Break, base + 80 * MIN, Some(base + 110 * MIN)),
            iv(b, base + 110 * MIN, Some(base + 187 * MIN)),
            iv(c, base + 187 * MIN, None),
        ];
        let spans = closed(&intervals, at(base + 210 * MIN));
        let split = split_by_day(&spans, DEFAULT_DAY_CUTOFF);
        let topics = [topic(1, "a"), topic(2, "b"), topic(3, "c")];
        let r = day_report(Day(date(1970, 1, 1)), &split, &topics, &[]);
        let rows: i64 = r.topics.iter().map(|t| t.seconds).sum();
        assert_eq!(rows, r.tracked_seconds);
        assert_eq!(rows, 3 * 3600);
        assert_eq!(r.break_seconds, 30 * 60);
    }

    #[test]
    fn split_spans_cutoff() {
        let day2 = 24 * H;
        let spans = [Span {
            what: Slot::Topic(TopicId(1)),
            start: at(day2 + 2 * H),
            end: at(day2 + 5 * H),
        }];
        let split = split_by_day(&spans, DEFAULT_DAY_CUTOFF);
        let topics = [topic(1, "a")];
        let d1 = day_report(Day(date(1970, 1, 1)), &split, &topics, &[]);
        let d2 = day_report(Day(date(1970, 1, 2)), &split, &topics, &[]);
        assert_eq!(d1.tracked_seconds, 2 * 3600);
        assert_eq!(d2.tracked_seconds, 3600);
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
