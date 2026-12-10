//! The only file that names the ICS parser crate, so swapping it touches this file
//! alone (exit plan in `docs/dev/dependencies.md`). The crate speaks its own `jiff`
//! major version; values cross this boundary as an IANA name or epoch milliseconds.
//!
//! A feed is untrusted input: its size, component count, recurrence density and
//! attendee lists are bounded here before they can cost memory or CPU.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use calcard_next::common::PartialDateTime;
use calcard_next::common::timezone::Tz;
use calcard_next::icalendar::dates::{CalendarExpand, TimeOrDelta};
use calcard_next::icalendar::{
    ICalendar, ICalendarComponent, ICalendarComponentType, ICalendarEntry, ICalendarFrequency,
    ICalendarParameterName, ICalendarParameterValue, ICalendarParticipationStatus,
    ICalendarProperty, ICalendarRecurrenceRule, ICalendarStatus, ICalendarTransparency,
    ICalendarValue,
};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

/// Largest feed accepted, checked before parsing.
pub(crate) const MAX_FEED_BYTES: usize = 20 * 1024 * 1024;
/// Most components (any kind, nested ones included) a feed may have.
pub(crate) const MAX_COMPONENTS: usize = 10_000;
/// Upper bound on the instances a recurrence rule may make the crate step through,
/// from its DTSTART to the window end. A rule estimated above it is skipped: the
/// crate walks every instance from DTSTART, so `FREQ=SECONDLY` from 1970 would spin.
pub(crate) const MAX_CANDIDATES: u64 = 200_000;
/// Most instances one series may contribute to a window, so one dense series cannot
/// starve the others.
pub(crate) const SERIES_CAP: usize = 1_000;
/// Most series expanded alone because they may exceed `SERIES_CAP`; further ones are
/// skipped.
const MAX_DENSE_SERIES: usize = 16;
/// Most attendees kept per component.
pub(crate) const MAX_ATTENDEES: usize = 200;

/// A component's properties, built once and shared by all its instances. No
/// `Debug`: it holds the event title.
pub(crate) struct Details {
    pub(crate) uid: Arc<str>,
    /// DTSTART is a DATE without time.
    pub(crate) all_day: bool,
    pub(crate) summary: Option<String>,
    pub(crate) status: Option<Status>,
    pub(crate) transparent: bool,
    /// Lowercased `mailto:` address of the ORGANIZER.
    pub(crate) organizer: Option<String>,
    /// Lowercased `mailto:` address and participation of each ATTENDEE, at most
    /// `MAX_ATTENDEES`.
    pub(crate) attendees: Vec<(String, PartStat)>,
}

/// One VEVENT instance overlapping the requested window. No `Debug` (see `Details`).
pub(crate) struct Occurrence {
    pub(crate) details: Arc<Details>,
    /// With `details.uid`, the identity of an instance across syncs: the instant of
    /// its RECURRENCE-ID (the slot it fills in its series, unchanged when an override
    /// moves it), `None` for a single event. It does not depend on the window. For a
    /// floating series (no TZID, no `Z`) it does depend on the `tz` passed to
    /// `parse`, so a change of the local zone re-keys those instances.
    pub(crate) recurrence_ms: Option<i64>,
    pub(crate) start: Timestamp,
    /// Always after `start`.
    pub(crate) end: Timestamp,
}

/// The result of one parse: occurrences plus counts for diagnostics (never text).
pub(crate) struct Parsed {
    pub(crate) occurrences: Vec<Occurrence>,
    /// Components or instances dropped: expansion errors, missing UID, unusable or
    /// non-positive end, series skipped by the CPU guard.
    pub(crate) skipped: usize,
    /// A series hit `SERIES_CAP` (or the total limit) and lost instances.
    pub(crate) truncated: bool,
    /// The given zone has no IANA name the crate knows; floating times used UTC.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "diagnostic for the doctor check, not wired yet")
    )]
    pub(crate) tz_fallback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Confirmed,
    Tentative,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PartStat {
    Accepted,
    Declined,
    Tentative,
    NeedsAction,
    Other,
}

/// Why a feed could not be read. Carries no input text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IcsError {
    /// The input is not an iCalendar object.
    NotICalendar,
    /// The feed exceeds `MAX_FEED_BYTES` or `MAX_COMPONENTS`.
    TooLarge,
    /// The requested window is outside the range the parser handles.
    Window,
}

impl fmt::Display for IcsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotICalendar => "calendar feed is not valid iCalendar",
            Self::TooLarge => "calendar feed is too large",
            Self::Window => "calendar window out of range",
        })
    }
}

impl std::error::Error for IcsError {}

/// Every VEVENT instance overlapping `[from, to)`, with recurrence (RRULE, RDATE,
/// EXDATE, RECURRENCE-ID) resolved. Floating times and unknown TZIDs fall back to
/// `tz`. Unusable components are skipped and counted, not fatal.
pub(crate) fn parse(
    text: &str,
    tz: &TimeZone,
    from: Timestamp,
    to: Timestamp,
) -> Result<Parsed, IcsError> {
    if text.len() > MAX_FEED_BYTES {
        return Err(IcsError::TooLarge);
    }
    let mut cal = ICalendar::parse(text).map_err(|_| IcsError::NotICalendar)?;
    if cal.components.len() > MAX_COMPONENTS {
        return Err(IcsError::TooLarge);
    }
    // The crate's own `jiff` timestamps, reached through its date-time type.
    let start = utc_date_time(from, false)
        .and_then(|d| d.to_date_time_with_tz(Tz::UTC))
        .ok_or(IcsError::Window)?
        .timestamp();
    let end = utc_date_time(to, true)
        .and_then(|d| d.to_date_time_with_tz(Tz::UTC))
        .ok_or(IcsError::Window)?
        .timestamp();
    let (default_tz, tz_fallback) = crate_tz(tz);
    let mut out = Parsed {
        occurrences: Vec::new(),
        skipped: 0,
        truncated: false,
        tz_fallback,
    };

    let plan = plan_series(&cal, from, to);
    out.skipped += plan.skipped.len();

    // VEVENTs keep their kind only while expanded; every other time-ranged kind
    // (VTODO, ...) is never expanded. `VAlarm` has no time range for the crate.
    let vevents: Vec<usize> = (0..cal.components.len())
        .filter(|&i| cal.components[i].component_type == ICalendarComponentType::VEvent)
        .collect();
    let uid_of: Vec<Option<Arc<str>>> = cal
        .components
        .iter()
        .map(|c| c.uid().map(Arc::from))
        .collect();
    for comp in &mut cal.components {
        if comp.component_type.has_time_ranges() {
            comp.component_type = ICalendarComponentType::VAlarm;
        }
    }
    let mut details: HashMap<u32, Arc<Details>> = HashMap::new();

    // One pass for the light series and single events, then one per dense series.
    let light = |uid: Option<&Arc<str>>| {
        uid.is_none_or(|u| !plan.dense.iter().any(|d| **d == **u) && !plan.skipped.contains(&**u))
    };
    activate(&mut cal, &vevents, |i| light(uid_of[i].as_ref()));
    let limit = SERIES_CAP.saturating_mul(plan.light_series.max(1));
    let expand = cal.expand_dates_between(default_tz, start, end, limit);
    collect(&cal, expand, limit, &mut details, &mut out);
    for uid in &plan.dense {
        activate(&mut cal, &vevents, |i| uid_of[i].as_deref() == Some(&**uid));
        let expand = cal.expand_dates_between(default_tz, start, end, SERIES_CAP);
        collect(&cal, expand, SERIES_CAP, &mut details, &mut out);
    }
    Ok(out)
}

/// How the recurring series of a feed are expanded.
struct SeriesPlan {
    /// UIDs whose rule exceeds `MAX_CANDIDATES` (or the dense-series budget).
    skipped: HashSet<String>,
    /// UIDs that may exceed `SERIES_CAP` in the window: expanded alone, capped.
    dense: Vec<String>,
    /// Recurring series expanded together.
    light_series: usize,
}

fn plan_series(cal: &ICalendar, from: Timestamp, to: Timestamp) -> SeriesPlan {
    let mut plan = SeriesPlan {
        skipped: HashSet::new(),
        dense: Vec::new(),
        light_series: 0,
    };
    for comp in &cal.components {
        if comp.component_type != ICalendarComponentType::VEvent {
            continue;
        }
        let (Some(uid), Some(rule)) = (comp.uid(), rrule(comp)) else {
            continue;
        };
        let Some(dtstart) = comp
            .property(&ICalendarProperty::Dtstart)
            .and_then(|e| e.values.first())
            .and_then(ICalendarValue::as_partial_date_time)
            .and_then(day_start)
        else {
            continue;
        };
        if plan.skipped.contains(uid) || plan.dense.iter().any(|d| d == uid) {
            continue;
        }
        let stop = rule.until.as_ref().and_then(day_start).map_or(to, |u| {
            // UNTIL is inclusive and given to the day here: allow its whole day.
            u.checked_add(jiff::SignedDuration::from_hours(24))
                .map_or(to, |u| u.min(to))
        });
        let total = estimate(rule, dtstart, stop);
        // Instances that may overlap the window, with a day of slack for long events.
        let early = from
            .checked_sub(jiff::SignedDuration::from_hours(24))
            .unwrap_or(from)
            .max(dtstart);
        let in_window = estimate(rule, early, stop);
        if total > MAX_CANDIDATES {
            plan.skipped.insert(uid.to_owned());
        } else if in_window > SERIES_CAP as u64 {
            if plan.dense.len() < MAX_DENSE_SERIES {
                plan.dense.push(uid.to_owned());
            } else {
                plan.skipped.insert(uid.to_owned());
            }
        } else {
            plan.light_series += 1;
        }
    }
    plan
}

fn rrule(comp: &ICalendarComponent) -> Option<&ICalendarRecurrenceRule> {
    comp.property(&ICalendarProperty::Rrule)?
        .values
        .iter()
        .find_map(|v| match v {
            ICalendarValue::RecurrenceRule(r) => Some(&**r),
            _ => None,
        })
}

/// Upper bound on the instances `rule` generates in `[from, to)`: periods times
/// the product of the `BYxxx` list lengths, capped by COUNT.
fn estimate(rule: &ICalendarRecurrenceRule, from: Timestamp, to: Timestamp) -> u64 {
    let base: u64 = match rule.freq {
        ICalendarFrequency::Secondly => 1,
        ICalendarFrequency::Minutely => 60,
        ICalendarFrequency::Hourly => 3_600,
        ICalendarFrequency::Daily => 86_400,
        ICalendarFrequency::Weekly => 7 * 86_400,
        ICalendarFrequency::Monthly => 28 * 86_400,
        ICalendarFrequency::Yearly => 365 * 86_400,
    };
    let period = base.saturating_mul(u64::from(rule.interval.unwrap_or(1).max(1)));
    let span = u64::try_from(to.as_second().saturating_sub(from.as_second())).unwrap_or(0);
    let lens = [
        rule.bysecond.len(),
        rule.byminute.len(),
        rule.byhour.len(),
        rule.byday.len(),
        rule.bymonthday.len(),
        rule.byyearday.len(),
        rule.byweekno.len(),
        rule.bymonth.len(),
    ];
    let multiplier = lens.iter().fold(1u64, |m, &n| {
        m.saturating_mul(u64::try_from(n.max(1)).unwrap_or(u64::MAX))
    });
    let periods = (span / period).saturating_add(1);
    let n = periods.saturating_mul(multiplier);
    rule.count.map_or(n, |c| n.min(u64::from(c)))
}

/// Midnight UTC of the date in `d`; ignores time and zone (the estimate is coarse).
fn day_start(d: &PartialDateTime) -> Option<Timestamp> {
    let date = Date::new(
        i16::try_from(d.year?).ok()?,
        i8::try_from(d.month?).ok()?,
        i8::try_from(d.day?).ok()?,
    )
    .ok()?;
    TimeZone::UTC
        .to_timestamp(date.to_datetime(jiff::civil::Time::midnight()))
        .ok()
}

/// Gives the VEVENT kind back to the components in `vevents` for which `active`
/// holds, and hides the others from the crate's expansion.
fn activate(cal: &mut ICalendar, vevents: &[usize], active: impl Fn(usize) -> bool) {
    for &i in vevents {
        if let Some(comp) = cal.components.get_mut(i) {
            comp.component_type = if active(i) {
                ICalendarComponentType::VEvent
            } else {
                ICalendarComponentType::VAlarm
            };
        }
    }
}

/// Moves one expansion's instances into `out`, at most `SERIES_CAP` per series.
fn collect(
    cal: &ICalendar,
    expand: CalendarExpand,
    limit: usize,
    details: &mut HashMap<u32, Arc<Details>>,
    out: &mut Parsed,
) {
    out.skipped += expand.errors.len();
    if expand.events.len() >= limit {
        out.truncated = true;
    }
    let mut per_series: HashMap<u32, usize> = HashMap::new();
    for event in expand.events {
        let Some(comp) = cal.components.get(event.comp_id as usize) else {
            out.skipped += 1;
            continue;
        };
        let series = event.series_comp_id.unwrap_or(event.comp_id);
        let n = per_series.entry(series).or_insert(0);
        if *n >= SERIES_CAP {
            out.truncated = true;
            continue;
        }
        *n += 1;
        let Some(start) = from_ms(event.start.timestamp().as_millisecond()) else {
            out.skipped += 1;
            continue;
        };
        let end_ms = match &event.end {
            TimeOrDelta::Time(end) => Some(end.timestamp().as_millisecond()),
            TimeOrDelta::Delta(d) => i64::try_from(d.as_millis())
                .ok()
                .and_then(|d| start.as_millisecond().checked_add(d)),
        };
        let Some(end) = end_ms.and_then(from_ms).filter(|e| *e > start) else {
            out.skipped += 1;
            continue;
        };
        let shared = if let Some(d) = details.get(&event.comp_id) {
            Arc::clone(d)
        } else {
            let Some(d) = build_details(comp) else {
                out.skipped += 1;
                continue;
            };
            let d = Arc::new(d);
            details.insert(event.comp_id, Arc::clone(&d));
            d
        };
        out.occurrences.push(Occurrence {
            details: shared,
            recurrence_ms: event
                .recurrence_id
                .as_ref()
                .map(|r| r.timestamp().as_millisecond()),
            start,
            end,
        });
    }
}

/// `None` without a UID.
fn build_details(comp: &ICalendarComponent) -> Option<Details> {
    Some(Details {
        uid: Arc::from(comp.uid()?),
        all_day: all_day(comp),
        summary: text_of(comp.property(&ICalendarProperty::Summary)),
        status: comp.status().and_then(status),
        transparent: comp.transparency() == Some(&ICalendarTransparency::Transparent),
        organizer: comp
            .property(&ICalendarProperty::Organizer)
            .and_then(mailto),
        attendees: comp
            .properties(&ICalendarProperty::Attendee)
            .filter_map(|e| Some((mailto(e)?, partstat(e))))
            .take(MAX_ATTENDEES)
            .collect(),
    })
}

/// The crate's time zone for `tz`, by IANA name, and whether it fell back to UTC
/// because `tz` has no name the crate knows.
fn crate_tz(tz: &TimeZone) -> (Tz, bool) {
    match tz.iana_name().and_then(|name| Tz::from_str(name).ok()) {
        Some(t) => (t, false),
        None => (Tz::UTC, true),
    }
}

/// `ts` as the crate's UTC date-time in whole seconds (rounded up when `ceil`): the
/// crate re-exports no `jiff`, so its timestamps are built from this.
fn utc_date_time(ts: Timestamp, ceil: bool) -> Option<PartialDateTime> {
    let secs = ts.as_second() + i64::from(ceil && ts.subsec_nanosecond() > 0);
    let dt = TimeZone::UTC.to_datetime(Timestamp::from_second(secs).ok()?);
    let pdt = PartialDateTime {
        year: u16::try_from(dt.year()).ok(),
        month: u8::try_from(dt.month()).ok(),
        day: u8::try_from(dt.day()).ok(),
        hour: u8::try_from(dt.hour()).ok(),
        minute: u8::try_from(dt.minute()).ok(),
        second: u8::try_from(dt.second()).ok(),
        ..PartialDateTime::default()
    };
    pdt.year.and(pdt.month).and(pdt.day).map(|_| pdt)
}

fn from_ms(ms: i64) -> Option<Timestamp> {
    Timestamp::from_millisecond(ms).ok()
}

fn all_day(comp: &ICalendarComponent) -> bool {
    comp.property(&ICalendarProperty::Dtstart)
        .and_then(|e| e.values.first())
        .and_then(|v| v.as_partial_date_time())
        .is_some_and(|d| d.hour.is_none())
}

fn text_of(entry: Option<&ICalendarEntry>) -> Option<String> {
    entry?.values.first()?.as_text().map(str::to_owned)
}

/// The lowercased address of a `mailto:` value; `None` for any other URI.
fn mailto(entry: &ICalendarEntry) -> Option<String> {
    let value = entry.values.first()?.as_text()?.trim();
    let (scheme, addr) = value.split_once(':')?;
    (scheme.eq_ignore_ascii_case("mailto") && !addr.is_empty()).then(|| addr.to_lowercase())
}

fn status(s: &ICalendarStatus) -> Option<Status> {
    match s {
        ICalendarStatus::Confirmed => Some(Status::Confirmed),
        ICalendarStatus::Tentative => Some(Status::Tentative),
        ICalendarStatus::Cancelled => Some(Status::Cancelled),
        _ => None,
    }
}

/// PARTSTAT of an ATTENDEE; absent means NEEDS-ACTION (RFC 5545, 3.2.12).
fn partstat(entry: &ICalendarEntry) -> PartStat {
    match entry.parameter(&ICalendarParameterName::Partstat) {
        None => PartStat::NeedsAction,
        Some(ICalendarParameterValue::Partstat(p)) => match p {
            ICalendarParticipationStatus::Accepted => PartStat::Accepted,
            ICalendarParticipationStatus::Declined => PartStat::Declined,
            ICalendarParticipationStatus::Tentative => PartStat::Tentative,
            ICalendarParticipationStatus::NeedsAction => PartStat::NeedsAction,
            _ => PartStat::Other,
        },
        Some(_) => PartStat::Other,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use jiff::tz::{Offset, TimeZone};

    const RECURRING: &str =
        include_str!("../../../tests/fixtures/calendar/recurring_windows_tz.ics");
    const FILTERS: &str = include_str!("../../../tests/fixtures/calendar/filters.ics");
    const DST: &str = include_str!("../../../tests/fixtures/calendar/dst.ics");

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn vienna() -> TimeZone {
        TimeZone::get("Europe/Vienna").unwrap()
    }

    /// A VCALENDAR around the given content lines, CRLF-joined.
    fn cal(lines: &[&str]) -> String {
        let mut all = vec![
            "BEGIN:VCALENDAR",
            "VERSION:2.0",
            "PRODID:-//lazytrack//synthetic//EN",
        ];
        all.extend_from_slice(lines);
        all.push("END:VCALENDAR");
        all.join("\r\n")
    }

    fn run(text: &str, tz: &TimeZone, from: &str, to: &str) -> Parsed {
        match parse(text, tz, ts(from), ts(to)) {
            Ok(p) => p,
            Err(e) => panic!("parse failed: {e}"),
        }
    }

    fn by_uid<'a>(occ: &'a [Occurrence], uid: &str) -> &'a Occurrence {
        occ.iter().find(|o| &*o.details.uid == uid).unwrap()
    }

    fn count_uid(occ: &[Occurrence], uid: &str) -> usize {
        occ.iter().filter(|o| &*o.details.uid == uid).count()
    }

    #[test]
    fn weekly_rrule_with_exdate_and_override() {
        let p = run(
            RECURRING,
            &vienna(),
            "2026-03-02T00:00:00Z",
            "2026-03-24T00:00:00Z",
        );
        let mut starts: Vec<_> = p.occurrences.iter().map(|o| o.start).collect();
        starts.sort();
        assert_eq!(
            starts,
            vec![
                ts("2026-03-02T09:00:00Z"),
                ts("2026-03-16T10:00:00Z"),
                ts("2026-03-23T09:00:00Z"),
            ]
        );
        let moved = p
            .occurrences
            .iter()
            .find(|o| o.start == ts("2026-03-16T10:00:00Z"))
            .unwrap();
        assert_eq!(
            moved.recurrence_ms,
            Some(ts("2026-03-16T09:00:00Z").as_millisecond())
        );
        assert_eq!(moved.end, ts("2026-03-16T10:30:00Z"));
        assert_eq!(
            moved.details.summary.as_deref(),
            Some("Synthetic weekly moved")
        );
        assert!(
            p.occurrences
                .iter()
                .all(|o| &*o.details.uid == "weekly-1@example.invalid")
        );
        assert_eq!((p.skipped, p.truncated, p.tz_fallback), (0, false, false));
    }

    #[test]
    fn all_day_flagged() {
        let p = run(
            FILTERS,
            &TimeZone::UTC,
            "2026-03-01T00:00:00Z",
            "2026-03-05T00:00:00Z",
        );
        assert_eq!(p.occurrences.len(), 4);
        assert!(
            by_uid(&p.occurrences, "allday@example.invalid")
                .details
                .all_day
        );
        assert!(
            !by_uid(&p.occurrences, "invite@example.invalid")
                .details
                .all_day
        );
    }

    #[test]
    fn all_day_weekly_series_in_vienna_starts_at_local_midnight() {
        let text = cal(&[
            "BEGIN:VEVENT",
            "UID:allday-weekly@example.invalid",
            "DTSTART;VALUE=DATE:20260302",
            "DTEND;VALUE=DATE:20260303",
            "RRULE:FREQ=WEEKLY",
            "END:VEVENT",
        ]);
        let p = run(
            &text,
            &vienna(),
            "2026-03-01T00:00:00Z",
            "2026-03-15T00:00:00Z",
        );
        let starts: Vec<_> = p.occurrences.iter().map(|o| o.start).collect();
        assert_eq!(
            starts,
            vec![ts("2026-03-01T23:00:00Z"), ts("2026-03-08T23:00:00Z")]
        );
        assert!(p.occurrences.iter().all(|o| o.details.all_day));
    }

    #[test]
    fn status_transp_partstat_read() {
        let p = run(
            FILTERS,
            &TimeZone::UTC,
            "2026-03-01T00:00:00Z",
            "2026-03-05T00:00:00Z",
        );
        let occ = &p.occurrences;
        let cancelled = by_uid(occ, "cancelled@example.invalid");
        assert_eq!(cancelled.details.status, Some(Status::Cancelled));
        assert_eq!(cancelled.recurrence_ms, None);
        let free = by_uid(occ, "transparent@example.invalid");
        assert!(free.details.transparent);
        assert_eq!(free.details.status, Some(Status::Confirmed));
        let invite = by_uid(occ, "invite@example.invalid");
        assert!(!invite.details.transparent);
        assert_eq!(invite.details.status, Some(Status::Tentative));
        assert_eq!(
            invite.details.organizer.as_deref(),
            Some("boss@example.invalid")
        );
        assert_eq!(
            invite.details.attendees,
            vec![
                ("me@example.invalid".to_owned(), PartStat::Declined),
                ("boss@example.invalid".to_owned(), PartStat::Accepted),
                ("other@example.invalid".to_owned(), PartStat::Tentative),
                ("quiet@example.invalid".to_owned(), PartStat::NeedsAction),
            ]
        );
        assert_eq!(by_uid(occ, "allday@example.invalid").details.status, None);
    }

    #[test]
    fn instances_of_one_component_share_details() {
        let p = run(
            RECURRING,
            &vienna(),
            "2026-03-02T00:00:00Z",
            "2026-03-24T00:00:00Z",
        );
        let series: Vec<_> = p
            .occurrences
            .iter()
            .filter(|o| o.recurrence_ms != Some(ts("2026-03-16T09:00:00Z").as_millisecond()))
            .collect();
        assert_eq!(series.len(), 2);
        assert!(Arc::ptr_eq(&series[0].details, &series[1].details));
    }

    #[test]
    fn attendees_are_capped() {
        let addrs: Vec<String> = (0..MAX_ATTENDEES + 5)
            .map(|i| format!("ATTENDEE:mailto:a{i}@example.invalid"))
            .collect();
        let mut lines = vec![
            "BEGIN:VEVENT",
            "UID:crowd@example.invalid",
            "DTSTART:20260302T090000Z",
            "DTEND:20260302T100000Z",
        ];
        lines.extend(addrs.iter().map(String::as_str));
        lines.push("END:VEVENT");
        let p = run(
            &cal(&lines),
            &TimeZone::UTC,
            "2026-03-01T00:00:00Z",
            "2026-03-05T00:00:00Z",
        );
        assert_eq!(p.occurrences[0].details.attendees.len(), MAX_ATTENDEES);
    }

    #[test]
    fn dst_end_keeps_real_duration() {
        let p = run(
            DST,
            &vienna(),
            "2026-10-24T00:00:00Z",
            "2026-10-26T00:00:00Z",
        );
        assert_eq!(p.occurrences.len(), 1);
        assert_eq!(p.occurrences[0].start, ts("2026-10-24T23:00:00Z"));
        assert_eq!(p.occurrences[0].end, ts("2026-10-25T03:00:00Z"));
    }

    #[test]
    fn floating_time_uses_given_tz() {
        let text = cal(&[
            "BEGIN:VEVENT",
            "UID:floating@example.invalid",
            "DTSTART:20260302T100000",
            "DTEND:20260302T110000",
            "END:VEVENT",
        ]);
        let p = run(
            &text,
            &vienna(),
            "2026-03-01T00:00:00Z",
            "2026-03-05T00:00:00Z",
        );
        assert_eq!(p.occurrences[0].start, ts("2026-03-02T09:00:00Z"));
        assert!(!p.tz_fallback);
    }

    #[test]
    fn tz_without_iana_name_is_reported() {
        let tz = TimeZone::fixed(Offset::constant(3));
        let p = run(FILTERS, &tz, "2026-03-01T00:00:00Z", "2026-03-05T00:00:00Z");
        assert!(p.tz_fallback);
    }

    #[test]
    fn window_excludes_outside_events() {
        let p = run(
            FILTERS,
            &TimeZone::UTC,
            "2026-04-01T00:00:00Z",
            "2026-04-05T00:00:00Z",
        );
        assert!(p.occurrences.is_empty());
    }

    #[test]
    fn empty_or_negative_events_are_skipped() {
        let text = cal(&[
            "BEGIN:VEVENT",
            "UID:zero@example.invalid",
            "DTSTART:20260302T090000Z",
            "DTEND:20260302T090000Z",
            "END:VEVENT",
            "BEGIN:VEVENT",
            "UID:backwards@example.invalid",
            "DTSTART:20260302T100000Z",
            "DTEND:20260302T093000Z",
            "END:VEVENT",
            "BEGIN:VEVENT",
            "DTSTART:20260302T120000Z",
            "DTEND:20260302T130000Z",
            "END:VEVENT",
            "BEGIN:VEVENT",
            "UID:fine@example.invalid",
            "DTSTART:20260302T140000Z",
            "DTEND:20260302T150000Z",
            "END:VEVENT",
        ]);
        let p = run(
            &text,
            &TimeZone::UTC,
            "2026-03-01T00:00:00Z",
            "2026-03-05T00:00:00Z",
        );
        let uids: Vec<_> = p.occurrences.iter().map(|o| &*o.details.uid).collect();
        assert_eq!(uids, vec!["fine@example.invalid"]);
        assert_eq!(p.skipped, 3);
    }

    #[test]
    fn garbage_input_is_error_without_text() {
        let input = "this is not a calendar SECRETTOKEN";
        let Err(err) = parse(
            input,
            &TimeZone::UTC,
            ts("2026-03-01T00:00:00Z"),
            ts("2026-03-05T00:00:00Z"),
        ) else {
            panic!("garbage parsed");
        };
        let shown = format!("{err} {err:?}");
        assert!(!shown.contains("SECRETTOKEN"), "{shown}");
    }

    #[test]
    fn oversized_feed_is_rejected_before_parsing() {
        let text = "X".repeat(MAX_FEED_BYTES + 1);
        let res = parse(
            &text,
            &TimeZone::UTC,
            ts("2026-03-01T00:00:00Z"),
            ts("2026-03-05T00:00:00Z"),
        );
        assert!(matches!(res, Err(IcsError::TooLarge)));
    }

    #[test]
    fn too_many_components_is_rejected() {
        let one = "BEGIN:VEVENT\r\nUID:x\r\nDTSTART:20260302T090000Z\r\nEND:VEVENT";
        let body = vec![one; MAX_COMPONENTS + 1].join("\r\n");
        let text = format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{body}\r\nEND:VCALENDAR");
        let res = parse(
            &text,
            &TimeZone::UTC,
            ts("2026-03-01T00:00:00Z"),
            ts("2026-03-05T00:00:00Z"),
        );
        assert!(matches!(res, Err(IcsError::TooLarge)));
    }

    #[test]
    fn old_dtstart_series_reaches_window() {
        let text = cal(&[
            "BEGIN:VEVENT",
            "UID:daily-old@example.invalid",
            "DTSTART:20200302T080000Z",
            "DTEND:20200302T081500Z",
            "RRULE:FREQ=DAILY",
            "END:VEVENT",
            "BEGIN:VEVENT",
            "UID:weekly-old@example.invalid",
            "DTSTART;TZID=Europe/Vienna:20200302T140000",
            "DTEND;TZID=Europe/Vienna:20200302T150000",
            "RRULE:FREQ=WEEKLY",
            "END:VEVENT",
        ]);
        let p = run(
            &text,
            &TimeZone::UTC,
            "2026-03-02T00:00:00Z",
            "2026-03-09T00:00:00Z",
        );
        assert_eq!(count_uid(&p.occurrences, "daily-old@example.invalid"), 7);
        let weekly: Vec<_> = p
            .occurrences
            .iter()
            .filter(|o| &*o.details.uid == "weekly-old@example.invalid")
            .map(|o| o.start)
            .collect();
        assert_eq!(weekly, vec![ts("2026-03-02T13:00:00Z")]);
    }

    #[test]
    fn hostile_secondly_series_is_skipped_quickly() {
        let text = cal(&[
            "BEGIN:VEVENT",
            "UID:hostile@example.invalid",
            "DTSTART:19700101T000000Z",
            "DTEND:19700101T000001Z",
            "RRULE:FREQ=SECONDLY",
            "END:VEVENT",
            "BEGIN:VEVENT",
            "UID:hostile@example.invalid",
            "RECURRENCE-ID:19700101T000005Z",
            "DTSTART:20260302T120000Z",
            "DTEND:20260302T130000Z",
            "END:VEVENT",
            "BEGIN:VEVENT",
            "UID:normal@example.invalid",
            "DTSTART:20260302T090000Z",
            "DTEND:20260302T093000Z",
            "RRULE:FREQ=DAILY",
            "END:VEVENT",
        ]);
        let began = std::time::Instant::now();
        let p = run(
            &text,
            &TimeZone::UTC,
            "2026-03-02T00:00:00Z",
            "2026-03-05T00:00:00Z",
        );
        assert!(began.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!(count_uid(&p.occurrences, "normal@example.invalid"), 3);
        assert_eq!(count_uid(&p.occurrences, "hostile@example.invalid"), 0);
        assert_eq!(p.skipped, 1);
    }

    #[test]
    fn dense_series_is_capped_without_starving_others() {
        // Every minute for 8 days: under the CPU guard, over the per-series cap.
        let text = cal(&[
            "BEGIN:VEVENT",
            "UID:dense@example.invalid",
            "DTSTART:20260301T000000Z",
            "DTEND:20260301T000030Z",
            "RRULE:FREQ=MINUTELY",
            "END:VEVENT",
            "BEGIN:VEVENT",
            "UID:normal@example.invalid",
            "DTSTART:20260302T090000Z",
            "DTEND:20260302T093000Z",
            "RRULE:FREQ=DAILY",
            "END:VEVENT",
        ]);
        let p = run(
            &text,
            &TimeZone::UTC,
            "2026-03-02T00:00:00Z",
            "2026-03-09T00:00:00Z",
        );
        assert_eq!(
            count_uid(&p.occurrences, "dense@example.invalid"),
            SERIES_CAP
        );
        assert_eq!(count_uid(&p.occurrences, "normal@example.invalid"), 7);
        assert!(p.truncated);
    }

    #[test]
    fn recurrence_identity_is_stable_across_windows() {
        let a = run(
            RECURRING,
            &vienna(),
            "2026-03-02T00:00:00Z",
            "2026-03-24T00:00:00Z",
        );
        let b = run(
            RECURRING,
            &vienna(),
            "2026-03-10T00:00:00Z",
            "2026-04-07T00:00:00Z",
        );
        let keys = |p: &Parsed| -> Vec<(String, Option<i64>)> {
            p.occurrences
                .iter()
                .map(|o| (o.details.uid.to_string(), o.recurrence_ms))
                .collect()
        };
        let (ka, kb) = (keys(&a), keys(&b));
        let shared: Vec<_> = ka.iter().filter(|k| kb.contains(k)).collect();
        assert_eq!(shared.len(), 2, "{ka:?} {kb:?}");
    }
}
