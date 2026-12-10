//! The only file that names the ICS parser crate, so swapping it touches this file
//! alone (exit plan in `docs/dev/dependencies.md`). The crate speaks its own `jiff`
//! major version; values cross this boundary as an IANA name or epoch milliseconds.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "used by the calendar sync service")
)]

use std::fmt;
use std::str::FromStr;

use calcard_next::common::PartialDateTime;
use calcard_next::common::timezone::Tz;
use calcard_next::icalendar::dates::TimeOrDelta;
use calcard_next::icalendar::{
    ICalendar, ICalendarComponent, ICalendarComponentType, ICalendarEntry, ICalendarParameterName,
    ICalendarParameterValue, ICalendarParticipationStatus, ICalendarProperty, ICalendarStatus,
    ICalendarTransparency,
};
use jiff::Timestamp;
use jiff::tz::TimeZone;

/// Caps the instances recurrence rules may produce inside the window, across all
/// series. The crate counts only instances inside the window, so a series whose
/// DTSTART lies years back still reaches it.
const EXPANSION_LIMIT: usize = 20_000;

/// One instance of a VEVENT inside the requested window. No `Debug`: it holds the
/// event title.
pub(crate) struct Occurrence {
    pub(crate) uid: String,
    /// The instant of the instance this one is in its series, `None` for a single event.
    pub(crate) recurrence_ms: Option<i64>,
    pub(crate) start: Timestamp,
    pub(crate) end: Timestamp,
    /// DTSTART is a DATE without time.
    pub(crate) all_day: bool,
    pub(crate) summary: Option<String>,
    pub(crate) status: Option<Status>,
    pub(crate) transparent: bool,
    /// Lowercased `mailto:` address of the ORGANIZER.
    pub(crate) organizer: Option<String>,
    /// Lowercased `mailto:` address and participation of each ATTENDEE.
    pub(crate) attendees: Vec<(String, PartStat)>,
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
    /// The requested window is outside the range the parser handles.
    Window,
}

impl fmt::Display for IcsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotICalendar => "calendar feed is not valid iCalendar",
            Self::Window => "calendar window out of range",
        })
    }
}

impl std::error::Error for IcsError {}

/// Every VEVENT instance overlapping `[from, to)`, with recurrence (RRULE, RDATE,
/// EXDATE, RECURRENCE-ID) resolved. Floating times and unknown TZIDs fall back to
/// `tz`. Components the crate cannot expand are skipped, not fatal.
pub(crate) fn parse(
    text: &str,
    tz: &TimeZone,
    from: Timestamp,
    to: Timestamp,
) -> Result<Vec<Occurrence>, IcsError> {
    let cal = ICalendar::parse(text).map_err(|_| IcsError::NotICalendar)?;
    // The crate's own `jiff` timestamps, reached through its date-time type.
    let start = utc_date_time(from, false)
        .and_then(|d| d.to_date_time_with_tz(Tz::UTC))
        .ok_or(IcsError::Window)?
        .timestamp();
    let end = utc_date_time(to, true)
        .and_then(|d| d.to_date_time_with_tz(Tz::UTC))
        .ok_or(IcsError::Window)?
        .timestamp();
    let expand = cal.expand_dates_between(crate_tz(tz), start, end, EXPANSION_LIMIT);
    let mut out = Vec::with_capacity(expand.events.len());
    for event in expand.events {
        let Some(comp) = cal.components.get(event.comp_id as usize) else {
            continue;
        };
        if comp.component_type != ICalendarComponentType::VEvent {
            continue;
        }
        let Some(uid) = comp.uid() else { continue };
        let Some(start) = from_ms(event.start.timestamp().as_millisecond()) else {
            continue;
        };
        let end_ms = match &event.end {
            TimeOrDelta::Time(end) => Some(end.timestamp().as_millisecond()),
            TimeOrDelta::Delta(d) => i64::try_from(d.as_millis())
                .ok()
                .and_then(|d| start.as_millisecond().checked_add(d)),
        };
        let Some(end) = end_ms.and_then(from_ms) else {
            continue;
        };
        out.push(Occurrence {
            uid: uid.to_owned(),
            recurrence_ms: event
                .recurrence_id
                .as_ref()
                .map(|r| r.timestamp().as_millisecond()),
            start,
            end,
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
                .collect(),
        });
    }
    Ok(out)
}

/// The crate's time zone for `tz`, by IANA name; UTC when `tz` has none.
fn crate_tz(tz: &TimeZone) -> Tz {
    tz.iana_name()
        .and_then(|name| Tz::from_str(name).ok())
        .unwrap_or(Tz::UTC)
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
    use jiff::tz::TimeZone;

    const RECURRING: &str =
        include_str!("../../../tests/fixtures/calendar/recurring_windows_tz.ics");
    const FILTERS: &str = include_str!("../../../tests/fixtures/calendar/filters.ics");
    const DST: &str = include_str!("../../../tests/fixtures/calendar/dst.ics");

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn by_uid<'a>(occ: &'a [Occurrence], uid: &str) -> &'a Occurrence {
        occ.iter().find(|o| o.uid == uid).unwrap()
    }

    #[test]
    fn weekly_rrule_with_exdate_and_override() {
        let tz = TimeZone::get("Europe/Vienna").unwrap();
        let occ = parse(
            RECURRING,
            &tz,
            ts("2026-03-02T00:00:00Z"),
            ts("2026-03-24T00:00:00Z"),
        )
        .unwrap();
        let mut starts: Vec<_> = occ.iter().map(|o| o.start).collect();
        starts.sort();
        assert_eq!(
            starts,
            vec![
                ts("2026-03-02T09:00:00Z"),
                ts("2026-03-16T10:00:00Z"),
                ts("2026-03-23T09:00:00Z"),
            ]
        );
        let moved = occ
            .iter()
            .find(|o| o.start == ts("2026-03-16T10:00:00Z"))
            .unwrap();
        assert_eq!(
            moved.recurrence_ms,
            Some(ts("2026-03-16T09:00:00Z").as_millisecond())
        );
        assert_eq!(moved.end, ts("2026-03-16T10:30:00Z"));
        assert_eq!(moved.summary.as_deref(), Some("Synthetic weekly moved"));
        assert!(occ.iter().all(|o| o.uid == "weekly-1@example.invalid"));
    }

    #[test]
    fn all_day_flagged() {
        let occ = parse(
            FILTERS,
            &TimeZone::UTC,
            ts("2026-03-01T00:00:00Z"),
            ts("2026-03-05T00:00:00Z"),
        )
        .unwrap();
        assert_eq!(occ.len(), 4);
        assert!(by_uid(&occ, "allday@example.invalid").all_day);
        assert!(!by_uid(&occ, "invite@example.invalid").all_day);
    }

    #[test]
    fn status_transp_partstat_read() {
        let occ = parse(
            FILTERS,
            &TimeZone::UTC,
            ts("2026-03-01T00:00:00Z"),
            ts("2026-03-05T00:00:00Z"),
        )
        .unwrap();
        let cancelled = by_uid(&occ, "cancelled@example.invalid");
        assert_eq!(cancelled.status, Some(Status::Cancelled));
        assert_eq!(cancelled.recurrence_ms, None);
        let free = by_uid(&occ, "transparent@example.invalid");
        assert!(free.transparent);
        assert_eq!(free.status, Some(Status::Confirmed));
        let invite = by_uid(&occ, "invite@example.invalid");
        assert!(!invite.transparent);
        assert_eq!(invite.status, Some(Status::Tentative));
        assert_eq!(invite.organizer.as_deref(), Some("boss@example.invalid"));
        assert_eq!(
            invite.attendees,
            vec![
                ("me@example.invalid".to_owned(), PartStat::Declined),
                ("boss@example.invalid".to_owned(), PartStat::Accepted),
                ("other@example.invalid".to_owned(), PartStat::Tentative),
                ("quiet@example.invalid".to_owned(), PartStat::NeedsAction),
            ]
        );
        assert_eq!(by_uid(&occ, "allday@example.invalid").status, None);
    }

    #[test]
    fn dst_end_keeps_real_duration() {
        let tz = TimeZone::get("Europe/Vienna").unwrap();
        let occ = parse(
            DST,
            &tz,
            ts("2026-10-24T00:00:00Z"),
            ts("2026-10-26T00:00:00Z"),
        )
        .unwrap();
        assert_eq!(occ.len(), 1);
        assert_eq!(occ[0].start, ts("2026-10-24T23:00:00Z"));
        assert_eq!(occ[0].end, ts("2026-10-25T03:00:00Z"));
    }

    #[test]
    fn window_excludes_outside_events() {
        let occ = parse(
            FILTERS,
            &TimeZone::UTC,
            ts("2026-04-01T00:00:00Z"),
            ts("2026-04-05T00:00:00Z"),
        )
        .unwrap();
        assert!(occ.is_empty());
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
        assert!(!shown.contains("calendar SECRET"), "{shown}");
    }

    #[test]
    fn old_dtstart_series_reaches_window() {
        let text = [
            "BEGIN:VCALENDAR",
            "VERSION:2.0",
            "PRODID:-//lazytrack//synthetic//EN",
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
            "END:VCALENDAR",
        ]
        .join("\r\n");
        let occ = parse(
            &text,
            &TimeZone::UTC,
            ts("2026-03-02T00:00:00Z"),
            ts("2026-03-09T00:00:00Z"),
        )
        .unwrap();
        let daily = occ
            .iter()
            .filter(|o| o.uid == "daily-old@example.invalid")
            .count();
        let weekly: Vec<_> = occ
            .iter()
            .filter(|o| o.uid == "weekly-old@example.invalid")
            .map(|o| o.start)
            .collect();
        assert_eq!(daily, 7);
        assert_eq!(weekly, vec![ts("2026-03-02T13:00:00Z")]);
    }
}
