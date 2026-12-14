//! Pure health rules: thresholds and the state line of each check.

use std::path::Path;

use jiff::civil::{Date, Weekday};
use serde_json::Value;

use super::model::{Check, Level};
use crate::core::time::{Day, HOUR_MS};

const MINUTE_MS: i64 = 60_000;
/// A sensor heartbeat older than this warns.
pub const SENSOR_WARN_MIN: i64 = 5;
/// A sensor heartbeat older than this fails.
pub const SENSOR_FAIL_MIN: i64 = 60;
/// Unread sensor bytes above this warn.
pub const BACKLOG_WARN_BYTES: u64 = 1024 * 1024;
/// Waiting spool files above this warn.
pub const BACKLOG_WARN_FILES: usize = 10;
/// Fewer window lines than this in 24 h say nothing about redaction.
pub const FAIL_CLOSED_MIN_LINES: u64 = 20;
/// Share of rule-0 lines (per mille) above which the watcher counts as redacting everything.
pub const FAIL_CLOSED_WARN_PERMILLE: u64 = 500;
/// Oldest unlocked work day older than this (days) warns.
pub const UNLOCKED_NUDGE_DAYS: i64 = 30;
/// Un-ingested sensor files this close (days) to the self-delete cap warn.
pub const CAP_WARN_DAYS: i64 = 3;

fn check(name: &str, level: Level, state: impl Into<String>) -> Check {
    Check {
        name: name.to_owned(),
        level,
        state: state.into(),
    }
}

/// `sensor <name>`: age of the newest line of today's file, pulses included.
#[must_use]
pub fn sensor_check(name: &str, last_ts: Option<i64>, now_ms: i64) -> Check {
    let name = format!("sensor {name}");
    let Some(ts) = last_ts else {
        return check(&name, Level::Fail, "no heartbeat");
    };
    let min = (now_ms - ts).max(0) / MINUTE_MS;
    let level = if min > SENSOR_FAIL_MIN {
        Level::Fail
    } else if min > SENSOR_WARN_MIN {
        Level::Warn
    } else {
        Level::Ok
    };
    check(&name, level, format!("heartbeat {min} min ago"))
}

/// A sensor stopped at a newer-contract line: an otherwise fine check turns into a warning.
#[must_use]
pub fn with_unsupported(c: Check, unsupported: bool) -> Check {
    if unsupported && c.level == Level::Ok {
        return Check {
            level: Level::Warn,
            state: "unsupported, update lazytrack".to_owned(),
            ..c
        };
    }
    c
}

/// `redaction <name>`: share of recent window lines stored under fail-closed rule 0.
#[must_use]
pub fn redaction_check(name: &str, rule0: u64, total: u64) -> Check {
    let name = format!("redaction {name}");
    let permille = (rule0 * 1000).checked_div(total).unwrap_or(0);
    if total >= FAIL_CLOSED_MIN_LINES && permille > FAIL_CLOSED_WARN_PERMILLE {
        return check(
            &name,
            Level::Warn,
            format!(
                "watcher redacts everything ({rule0} of {total} lines), run lazytrack update or restart it"
            ),
        );
    }
    check(
        &name,
        Level::Ok,
        format!("{rule0} of {total} lines redacted by default"),
    )
}

/// `backlog`: bytes of sensor files and spool files not yet ingested.
#[must_use]
pub fn backlog_check(unread_bytes: u64, spool_files: usize) -> Check {
    let level = if unread_bytes > BACKLOG_WARN_BYTES || spool_files > BACKLOG_WARN_FILES {
        Level::Warn
    } else {
        Level::Ok
    };
    check(
        "backlog",
        level,
        format!("{unread_bytes} bytes unread, {spool_files} spool files waiting"),
    )
}

/// `database`: file mode, journal and migration level.
#[must_use]
pub fn db_check(mode: u32, journal: &str, version: u32, expected: u32) -> Check {
    let mode = mode & 0o777;
    let mut bad = Vec::new();
    if mode != 0o600 {
        bad.push(format!("mode {mode:04o}, want 0600"));
    }
    if !journal.eq_ignore_ascii_case("wal") {
        bad.push(format!("journal {journal}, want wal"));
    }
    if version != expected {
        bad.push(format!("migration {version}, want {expected}"));
    }
    if bad.is_empty() {
        return check(
            "database",
            Level::Ok,
            format!("mode {mode:04o}, wal, migration {version}"),
        );
    }
    check("database", Level::Fail, bad.join("; "))
}

/// Forms a deny entry for `dir` may take. Claude Code paths: `//abs` is absolute and
/// `~/x` is under home; a single leading `/` is relative to the settings file, so
/// `/abs` does not count.
fn deny_targets(dir: &Path, home: &Path) -> Vec<String> {
    let mut forms = vec![format!("/{}", dir.display())];
    if let Ok(rest) = dir.strip_prefix(home) {
        forms.push(format!("~/{}", rest.display()));
    }
    forms
        .into_iter()
        .flat_map(|d| [d.clone(), format!("{d}/**")])
        .collect()
}

/// `claude deny`: `~/.claude/settings.json` denies reading the data dir. `None` means
/// `~/.claude` is absent: nothing to check.
#[must_use]
pub fn deny_check(settings_json: Option<&str>, data_dir: &Path, home: &Path) -> Check {
    let name = "claude deny";
    let Some(text) = settings_json else {
        return check(name, Level::Skip, "no ~/.claude");
    };
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return check(name, Level::Warn, "settings.json is not readable JSON");
    };
    let targets = deny_targets(data_dir, home);
    let covered = v
        .pointer("/permissions/deny")
        .and_then(Value::as_array)
        .is_some_and(|rules| {
            rules.iter().filter_map(Value::as_str).any(|r| {
                r.strip_prefix("Read(")
                    .and_then(|r| r.strip_suffix(')'))
                    .is_some_and(|t| targets.iter().any(|x| x == t))
            })
        });
    if covered {
        check(
            name,
            Level::Ok,
            "data dir denied to Claude file reads (best effort, see docs/privacy.md)",
        )
    } else {
        check(
            name,
            Level::Warn,
            "data dir is not denied, run lazytrack setup claude",
        )
    }
}

/// `retention`: locked days whose raw text is due but not yet expired.
#[must_use]
pub fn retention_check(waiting: usize) -> Check {
    let level = if waiting == 0 { Level::Ok } else { Level::Warn };
    check(
        "retention",
        level,
        format!("{waiting} locked days waiting for expiry"),
    )
}

/// Hours after which a calendar source counts as stale.
const CALENDAR_STALE_HOURS: i64 = 24;

/// `calendar`: per source id, the age in ms of its last successful sync or, for a file
/// source, read (`None`: never). Warns when one is older than `CALENDAR_STALE_HOURS`;
/// skips without sources. Ids and ages only, never an address.
#[must_use]
pub fn calendar_check(ages: &[(String, Option<i64>)]) -> Check {
    if ages.is_empty() {
        return check("calendar", Level::Skip, "no sources");
    }
    let stale: Vec<String> = ages
        .iter()
        .filter(|(_, a)| a.is_none_or(|a| a > CALENDAR_STALE_HOURS * HOUR_MS))
        .map(|(id, a)| match a {
            Some(a) => format!("source {id} synced {} ago", hours(a / HOUR_MS)),
            None => format!("source {id} never synced"),
        })
        .collect();
    if stale.is_empty() {
        let n = ages.len();
        let noun = if n == 1 { "source" } else { "sources" };
        return check(
            "calendar",
            Level::Ok,
            format!("{n} {noun} synced within {}", hours(CALENDAR_STALE_HOURS)),
        );
    }
    check(
        "calendar",
        Level::Warn,
        format!("{}, run lazytrack calendar sync", stale.join(", ")),
    )
}

/// `n` hours as words, singular for one.
fn hours(n: i64) -> String {
    if n == 1 {
        "1 hour".to_owned()
    } else {
        format!("{n} hours")
    }
}

/// `unlocked`: oldest unlocked work day with tracked time, and how many there are.
#[must_use]
pub fn unlocked_check(oldest: Option<(Day, usize)>, today: Day) -> Check {
    let Some((day, count)) = oldest else {
        return check("unlocked", Level::Ok, "no unlocked days");
    };
    let age = days_between(day.0, today.0);
    let level = if age > UNLOCKED_NUDGE_DAYS {
        Level::Warn
    } else {
        Level::Ok
    };
    check(
        "unlocked",
        level,
        format!(
            "{count} days not locked, oldest {day_text} ({age} days ago)",
            day_text = day.0
        ),
    )
}

/// `sensor files`: oldest un-ingested file (age in days, `None` when all are ingested)
/// against the watcher's self-delete cap of `keep_days`.
#[must_use]
pub fn cap_check(oldest_unread_age: Option<i64>, keep_days: u32) -> Check {
    let Some(age) = oldest_unread_age else {
        return check("sensor files", Level::Ok, "all ingested");
    };
    let left = i64::from(keep_days) - age;
    if left <= CAP_WARN_DAYS {
        return check(
            "sensor files",
            Level::Warn,
            format!("un-ingested file {age} days old, the watcher deletes it at {keep_days}"),
        );
    }
    check(
        "sensor files",
        Level::Ok,
        format!("oldest un-ingested file {age} days old"),
    )
}

/// Whole days from `from` to `to`; negative when `to` is earlier.
#[must_use]
pub fn days_between(from: Date, to: Date) -> i64 {
    i64::from(from.until(to).map_or(0, |s| s.get_days()))
}

/// The strong "old days are still unlocked" nudge, present only past
/// [`UNLOCKED_NUDGE_DAYS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nudge {
    pub count: usize,
    pub oldest: Day,
    pub age_days: i64,
}

impl Nudge {
    /// `oldest` is [`compose::oldest_unlocked`](crate::compose::oldest_unlocked)'s answer.
    #[must_use]
    pub fn of(oldest: Option<(Day, usize)>, today: Day) -> Option<Nudge> {
        let (day, count) = oldest?;
        let age_days = days_between(day.0, today.0);
        (age_days > UNLOCKED_NUDGE_DAYS).then_some(Nudge {
            count,
            oldest: day,
            age_days,
        })
    }

    /// The `status --line` text.
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "lazytrack: {} days not locked, oldest {} days, run lazytrack tidy",
            self.count, self.age_days
        )
    }

    /// The Today banner text; `T` opens tidy for the oldest day.
    #[must_use]
    pub fn banner(&self) -> String {
        format!(
            "{} days not locked (oldest {}) \u{2014} T",
            self.count, self.oldest.0
        )
    }
}

/// `lazytrack: yesterday 7h12 tracked, 3 to sort`, or `None` when `yesterday` is an off
/// day or nothing was tracked. `tracked` is the formatted time; `to_sort` the number of
/// sort cards waiting, left out when zero.
#[must_use]
pub fn summary(
    yesterday: Day,
    off_days: &[Weekday],
    tracked: Option<&str>,
    to_sort: usize,
) -> Option<String> {
    if off_days.contains(&yesterday.0.weekday()) {
        return None;
    }
    let sort = if to_sort > 0 {
        format!(", {to_sort} to sort")
    } else {
        String::new()
    };
    tracked.map(|t| format!("lazytrack: yesterday {t} tracked{sort}"))
}

/// The one `status --line` line, first match wins: a failing check, the unlocked nudge,
/// a warning check, the summary. Empty when none applies.
#[must_use]
pub fn pick_line(checks: &[Check], nudge: Option<&str>, summary: Option<&str>) -> String {
    let of = |level: Level| {
        checks.iter().find(|c| c.level == level).map(|c| {
            let hint = if c.state.contains("run ") {
                ""
            } else {
                ", run lazytrack doctor"
            };
            format!("lazytrack: {} {}{hint}", c.name, c.state)
        })
    };
    of(Level::Fail)
        .or_else(|| nudge.map(str::to_owned))
        .or_else(|| of(Level::Warn))
        .or_else(|| summary.map(str::to_owned))
        .unwrap_or_default()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use jiff::ToSpan;

    const NOW: i64 = 10_000_000_000;

    fn ago(min: i64) -> i64 {
        NOW - min * MINUTE_MS
    }

    fn day(s: &str) -> Day {
        Day(s.parse().unwrap())
    }

    #[test]
    fn sensor_silent_thresholds() {
        assert_eq!(sensor_check("h", Some(ago(4)), NOW).level, Level::Ok);
        assert_eq!(sensor_check("h", Some(ago(6)), NOW).level, Level::Warn);
        assert_eq!(sensor_check("h", Some(ago(61)), NOW).level, Level::Fail);
        assert_eq!(sensor_check("h", None, NOW).level, Level::Fail);
        assert_eq!(sensor_check("h", Some(NOW + 5), NOW).level, Level::Ok);
    }

    #[test]
    fn unsupported_sensor_warns() {
        let ok = sensor_check("h", Some(ago(1)), NOW);
        assert_eq!(with_unsupported(ok.clone(), false), ok);
        let w = with_unsupported(ok, true);
        assert_eq!(w.level, Level::Warn);
        assert_eq!(w.state, "unsupported, update lazytrack");
        let f = sensor_check("h", None, NOW);
        assert_eq!(with_unsupported(f, true).level, Level::Fail);
    }

    #[test]
    fn redaction_warns_on_high_rule0_share() {
        let few = FAIL_CLOSED_MIN_LINES - 1;
        assert_eq!(redaction_check("h", few, few).level, Level::Ok);
        assert_eq!(redaction_check("h", 90, 100).level, Level::Warn);
        assert_eq!(redaction_check("h", 0, 100).level, Level::Ok);
        assert_eq!(redaction_check("h", 0, 0).level, Level::Ok);
    }

    #[test]
    fn backlog_thresholds() {
        assert_eq!(backlog_check(0, 0).level, Level::Ok);
        assert_eq!(backlog_check(BACKLOG_WARN_BYTES, 10).level, Level::Ok);
        assert_eq!(backlog_check(BACKLOG_WARN_BYTES + 1, 0).level, Level::Warn);
        assert_eq!(backlog_check(0, 11).level, Level::Warn);
    }

    #[test]
    fn db_check_flags_0644_and_delete_journal() {
        assert_eq!(db_check(0o100_600, "wal", 4, 4).level, Level::Ok);
        let bad = db_check(0o100_644, "wal", 4, 4);
        assert_eq!(bad.level, Level::Fail);
        assert!(bad.state.contains("0644"));
        assert_eq!(db_check(0o600, "delete", 4, 4).level, Level::Fail);
        assert_eq!(db_check(0o600, "wal", 3, 4).level, Level::Fail);
    }

    #[test]
    fn deny_rule_detected_tilde_and_absolute() {
        let dir = Path::new("/home/u/.local/share/lazytrack");
        let home = Path::new("/home/u");
        let tilde = r#"{"permissions":{"deny":["Read(~/.local/share/lazytrack/**)"]}}"#;
        let abs = r#"{"permissions":{"deny":["Read(//home/u/.local/share/lazytrack/**)"]}}"#;
        let single = r#"{"permissions":{"deny":["Read(/home/u/.local/share/lazytrack/**)"]}}"#;
        assert_eq!(deny_check(Some(tilde), dir, home).level, Level::Ok);
        assert_eq!(deny_check(Some(abs), dir, home).level, Level::Ok);
        assert_eq!(deny_check(Some(single), dir, home).level, Level::Warn);
        assert_eq!(deny_check(Some("{}"), dir, home).level, Level::Warn);
        let other = r#"{"permissions":{"deny":["Read(~/.ssh/**)"]}}"#;
        assert_eq!(deny_check(Some(other), dir, home).level, Level::Warn);
        assert_eq!(deny_check(Some("{nope"), dir, home).level, Level::Warn);
        assert_eq!(deny_check(None, dir, home).level, Level::Skip);
    }

    #[test]
    fn unlocked_warns_after_30_days() {
        let today = day("2026-06-30");
        let at = |d: &str| unlocked_check(Some((day(d), 2)), today).level;
        assert_eq!(at("2026-06-01"), Level::Ok); // 29
        assert_eq!(at("2026-05-31"), Level::Ok); // 30
        assert_eq!(at("2026-05-30"), Level::Warn); // 31
        assert_eq!(unlocked_check(None, today).level, Level::Ok);
    }

    #[test]
    fn cap_warns_within_three_days() {
        assert_eq!(cap_check(None, 30).level, Level::Ok);
        assert_eq!(cap_check(Some(26), 30).level, Level::Ok);
        assert_eq!(cap_check(Some(27), 30).level, Level::Warn);
    }

    #[test]
    fn retention_waiting_warns() {
        assert_eq!(retention_check(0).level, Level::Ok);
        assert_eq!(retention_check(2).level, Level::Warn);
    }

    #[test]
    fn calendar_check_warns_after_24h_and_skips_without_sources() {
        let h = 3_600_000;
        assert_eq!(calendar_check(&[]).level, Level::Skip);
        let fresh = [("1".to_owned(), Some(23 * h))];
        assert_eq!(calendar_check(&fresh).level, Level::Ok);
        let stale = [("1".to_owned(), Some(h)), ("2".to_owned(), Some(25 * h))];
        let c = calendar_check(&stale);
        assert_eq!(c.level, Level::Warn);
        assert!(c.state.contains("source 2 synced 25 hours ago"));
        assert!(c.state.ends_with(", run lazytrack calendar sync"));
        let one = [("1".to_owned(), Some(h))];
        assert_eq!(
            calendar_check(&one).state,
            "1 source synced within 24 hours"
        );
        assert_eq!(calendar_check(&[("3".to_owned(), None)]).level, Level::Warn);
    }

    fn c(name: &str, level: Level) -> Check {
        check(name, level, "state")
    }

    fn nudge(age: i64) -> Option<Nudge> {
        Nudge::of(
            Some((day("2026-01-01"), 3)),
            Day(day("2026-01-01").0 + age.days()),
        )
    }

    #[test]
    fn pick_line_prefers_worst_check() {
        let checks = [c("a", Level::Warn), c("b", Level::Fail), c("c", Level::Ok)];
        assert_eq!(
            pick_line(&checks, Some("nudge"), Some("sum")),
            "lazytrack: b state, run lazytrack doctor"
        );
    }

    #[test]
    fn pick_line_nudge_beats_warn_not_fail() {
        let warn = [c("a", Level::Warn)];
        assert_eq!(pick_line(&warn, Some("nudge"), Some("sum")), "nudge");
        let fail = [c("a", Level::Fail)];
        assert!(pick_line(&fail, Some("nudge"), None).contains("a state"));
        assert!(pick_line(&warn, None, Some("sum")).contains("a state"));
    }

    #[test]
    fn summary_skipped_for_off_day() {
        let sat = day("2026-03-07");
        let mon = day("2026-03-09");
        let off = [Weekday::Saturday, Weekday::Sunday];
        assert_eq!(summary(sat, &off, Some("7h12"), 3), None);
        assert_eq!(
            summary(mon, &off, Some("7h12"), 0).as_deref(),
            Some("lazytrack: yesterday 7h12 tracked")
        );
        assert_eq!(
            summary(mon, &off, Some("7h12"), 3).as_deref(),
            Some("lazytrack: yesterday 7h12 tracked, 3 to sort")
        );
        assert_eq!(summary(mon, &off, None, 3), None);
    }

    #[test]
    fn nudge_only_past_the_threshold() {
        assert_eq!(nudge(UNLOCKED_NUDGE_DAYS), None);
        let n = nudge(UNLOCKED_NUDGE_DAYS + 4).unwrap();
        assert_eq!(
            n.line(),
            "lazytrack: 3 days not locked, oldest 34 days, run lazytrack tidy"
        );
        assert_eq!(
            n.banner(),
            "3 days not locked (oldest 2026-01-01) \u{2014} T"
        );
    }
}
