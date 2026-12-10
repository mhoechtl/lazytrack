//! Focused windows reach attribution through rules (plan 03 Task 3, spec S3/S4).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lazytrack::compose;
use lazytrack::core::config::Config;
use lazytrack::core::ctx::Ctx;
use lazytrack::core::db::open_in_memory;
use lazytrack::core::time::{Day, FixedClock, Instant, day_of};
use lazytrack::features::review;
use lazytrack::features::tracking::{self, Slot};
use rusqlite::params;

/// 2026-03-10 09:00 UTC, in ms.
const NINE: i64 = 1_773_133_200_000;
const MIN: i64 = 60_000;
const SEC: i64 = 1_000;

fn at(ms: i64) -> Instant {
    Instant {
        utc: jiff::Timestamp::from_millisecond(ms).unwrap(),
        offset: jiff::tz::Offset::UTC,
    }
}

fn ctx(now: i64) -> Ctx {
    Ctx {
        db: open_in_memory().unwrap(),
        clock: Box::new(FixedClock(at(now))),
        config: Config::default(),
    }
}

fn day() -> Day {
    day_of(at(NINE), Config::default().day_cutoff)
}

fn topic(c: &Ctx, name: &str) -> i64 {
    c.db.conn()
        .execute(
            "INSERT INTO topics(name, created_at_ts) VALUES (?1, 0)",
            [name],
        )
        .unwrap();
    c.db.conn().last_insert_rowid()
}

/// A window rule; `topic` `None` with `non_work` is a Hobby rule.
fn rule(c: &Ctx, kind: &str, pattern: &str, topic: Option<i64>, fallback: bool, non_work: bool) {
    c.db.conn()
        .execute(
            "INSERT INTO rules(kind, pattern, topic_id, fallback, non_work, created_at_ts, \
               confirmed_at_ts) VALUES (?1, ?2, ?3, ?4, ?5, 0, 0)",
            params![
                kind,
                pattern,
                topic,
                i64::from(fallback),
                i64::from(non_work)
            ],
        )
        .unwrap();
}

/// A closed `window` state of `app` from `s` to `e` (ms).
fn window(c: &Ctx, s: i64, e: i64, app: &str) {
    let data = serde_json::json!({ "app": app, "title": format!("{app} window") }).to_string();
    let ext = format!("w{s}");
    c.db.conn()
        .execute(
            "INSERT INTO events(ts, utc_offset, boot_id, duration_ms, source, kind, data_json, \
               text_state, dedup, ext_id) VALUES (?1, 0, 'b', ?2, 'sensor:hyprland', 'window', ?3, 0, ?4, ?5)",
            params![s, e - s, data, s, ext],
        )
        .unwrap();
}

fn away(c: &Ctx, s: i64, e: i64) {
    c.db.conn()
        .execute(
            "INSERT INTO events(ts, utc_offset, boot_id, duration_ms, source, kind, data_json, \
               text_state, dedup, ext_id) VALUES (?1, 0, 'b', ?2, 'sensor:hyprland', 'afk', \
               '{\"status\":\"afk\"}', 0, ?3, ?4)",
            params![s, e - s, -s, format!("a{s}")],
        )
        .unwrap();
}

fn timer(c: &mut Ctx, s: i64, e: i64, name: &str) {
    c.clock = Box::new(FixedClock(at(s)));
    tracking::service::start(c, Some(name)).unwrap();
    c.clock = Box::new(FixedClock(at(e)));
    tracking::service::stop(c).unwrap();
}

fn turn(c: &Ctx, s: i64, e: i64) {
    c.db.conn()
        .execute(
            "INSERT INTO agent_turns(agent, session_id, start_ts, end_ts, utc_offset, source) \
             VALUES ('claude', 's', ?1, ?2, 0, 'hook')",
            (s, e),
        )
        .unwrap();
}

fn refresh(c: &mut Ctx, now: i64) {
    c.clock = Box::new(FixedClock(at(now)));
    compose::refresh(c, &[day()]).unwrap();
}

/// `(start, end, topic, share_s, agent_only, evidence)` of every allocation.
type Row = (i64, i64, Option<i64>, i64, bool, String);

fn allocs(c: &Ctx) -> Vec<Row> {
    let mut st =
        c.db.conn()
            .prepare(
                "SELECT slice_start_ts, slice_end_ts, topic_id, share_s, agent_only, evidence \
             FROM allocations ORDER BY slice_start_ts, topic_id",
            )
            .unwrap();
    st.query_map([], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
        ))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

/// Seconds of `[s, e)` (ms; slices are stored in ms) claimed by allocations `keep` accepts.
fn secs_in(rows: &[Row], s: i64, e: i64, keep: impl Fn(&Row) -> bool) -> i64 {
    rows.iter()
        .filter(|r| keep(r))
        .map(|r| {
            let (lo, hi) = (r.0.max(s), r.1.min(e));
            if lo < hi {
                r.3 * (hi - lo) / (r.1 - r.0)
            } else {
                0
            }
        })
        .sum()
}

/// Ticket 14 acceptance: five app rules sort at least 80 % of a synthetic day.
#[test]
fn five_app_rules_attribute_most_of_day() {
    let mut c = ctx(NINE + 9 * 60 * MIN);
    let apps = ["code", "firefox", "slack", "zoom", "obsidian"];
    for (n, app) in apps.iter().enumerate() {
        let t = topic(&c, &format!("t{n}"));
        rule(&c, "app", app, Some(t), false, false);
    }
    // 8 h of 10-minute windows cycling through the five apps, with an unknown
    // 2-minute window every hour.
    let mut s = NINE;
    let mut i = 0;
    while s < NINE + 8 * 60 * MIN {
        let (app, len) = if i % 6 == 5 {
            ("mystery", 2 * MIN)
        } else {
            (apps[i % 5], 10 * MIN)
        };
        window(&c, s, s + len, app);
        s += len;
        i += 1;
    }
    refresh(&mut c, NINE + 9 * 60 * MIN);
    let rows = allocs(&c);
    let total: i64 = rows.iter().filter(|r| !r.4).map(|r| r.3).sum();
    let sorted: i64 = rows
        .iter()
        .filter(|r| !r.4 && r.2.is_some())
        .map(|r| r.3)
        .sum();
    assert_eq!(total, (s - NINE) / SEC);
    assert!(sorted * 100 >= total * 80, "sorted {sorted} of {total}");
    assert!(
        rows.iter()
            .all(|r| !r.5.contains("code") || r.5.starts_with("rule:"))
    );
}

#[test]
fn timer_hides_focus() {
    let mut c = ctx(NINE);
    let acme = topic(&c, "acme");
    rule(&c, "app", "code", Some(acme), false, false);
    window(&c, NINE, NINE + 60 * MIN, "code");
    timer(&mut c, NINE + 20 * MIN, NINE + 40 * MIN, "other");
    refresh(&mut c, NINE + 120 * MIN);
    let rows = allocs(&c);
    let other = tracking::service::find_topic(c.db.conn(), "other")
        .unwrap()
        .id
        .0;
    assert_eq!(
        secs_in(&rows, NINE + 20 * MIN, NINE + 40 * MIN, |r| r.2
            == Some(other)),
        20 * 60
    );
    assert_eq!(
        secs_in(&rows, NINE + 20 * MIN, NINE + 40 * MIN, |r| r.2
            == Some(acme)),
        0
    );
    assert_eq!(
        secs_in(&rows, NINE, NINE + 60 * MIN, |r| r.2 == Some(acme)),
        40 * 60
    );
}

#[test]
fn slack_40s_between_acme_stays_acme() {
    let mut c = ctx(NINE);
    let acme = topic(&c, "acme");
    rule(&c, "app", "code", Some(acme), false, false);
    window(&c, NINE, NINE + 10 * MIN, "code");
    window(&c, NINE + 10 * MIN, NINE + 10 * MIN + 40 * SEC, "slack");
    window(&c, NINE + 10 * MIN + 40 * SEC, NINE + 20 * MIN, "code");
    refresh(&mut c, NINE + 60 * MIN);
    let rows = allocs(&c);
    assert_eq!(
        secs_in(&rows, NINE, NINE + 20 * MIN, |r| r.2 == Some(acme)),
        20 * 60
    );
    assert!(rows.iter().any(|r| r.5 == "sandwich"));
}

/// Timer 9-12, away 10:00-10:40: nothing claims the away span, no break is stored,
/// the timer claims again from 10:40, and a turn at 10:10 is agent-only.
#[test]
fn idle_over_30_min_masks_timer() {
    let mut c = ctx(NINE);
    timer(&mut c, NINE, NINE + 180 * MIN, "acme");
    away(&c, NINE + 60 * MIN, NINE + 100 * MIN);
    turn(&c, NINE + 70 * MIN, NINE + 75 * MIN);
    refresh(&mut c, NINE + 240 * MIN);
    let rows = allocs(&c);
    let (s, e) = (NINE + 60 * MIN, NINE + 100 * MIN);
    assert_eq!(secs_in(&rows, s, e, |r| !r.4), 0);
    assert_eq!(secs_in(&rows, s, e, |r| r.4), 5 * 60);
    assert_eq!(secs_in(&rows, e, NINE + 180 * MIN, |r| !r.4), 80 * 60);
    assert_eq!(secs_in(&rows, NINE, s, |r| !r.4), 60 * 60);
    let spans = review::service::spans(&c).unwrap();
    assert!(spans.iter().all(|x| !matches!(x.what, Slot::Break)));
}

#[test]
fn idle_under_30_min_keeps_timer() {
    let mut c = ctx(NINE);
    timer(&mut c, NINE, NINE + 180 * MIN, "acme");
    away(&c, NINE + 60 * MIN, NINE + 89 * MIN);
    refresh(&mut c, NINE + 240 * MIN);
    let rows = allocs(&c);
    assert_eq!(secs_in(&rows, NINE, NINE + 180 * MIN, |r| !r.4), 180 * 60);
}

fn hits(c: &Ctx, pattern: &str) -> i64 {
    c.db.conn()
        .query_row(
            "SELECT hits FROM rules WHERE pattern = ?1",
            [pattern],
            |r| r.get(0),
        )
        .unwrap()
}

/// A Blocked/Hobby window claims nothing but still counts as a hit of its rule.
#[test]
fn non_work_window_hit_is_recorded() {
    let mut c = ctx(NINE);
    rule(&c, "app", "steam", None, false, true);
    window(&c, NINE, NINE + 10 * MIN, "steam");
    refresh(&mut c, NINE + 60 * MIN);
    assert_eq!(hits(&c, "steam"), 1);
}

/// Rebuilding the same day again counts no new hits.
#[test]
fn refresh_twice_keeps_window_hits() {
    let mut c = ctx(NINE);
    let acme = topic(&c, "acme");
    rule(&c, "app", "code", Some(acme), false, false);
    window(&c, NINE, NINE + 10 * MIN, "code");
    window(&c, NINE + 10 * MIN, NINE + 20 * MIN, "slack");
    window(&c, NINE + 20 * MIN, NINE + 30 * MIN, "code");
    refresh(&mut c, NINE + 60 * MIN);
    assert_eq!(hits(&c, "code"), 2);
    refresh(&mut c, NINE + 61 * MIN);
    assert_eq!(hits(&c, "code"), 2);
    window(&c, NINE + 30 * MIN, NINE + 40 * MIN, "slack");
    window(&c, NINE + 40 * MIN, NINE + 50 * MIN, "code");
    refresh(&mut c, NINE + 62 * MIN);
    assert_eq!(hits(&c, "code"), 3);
}

/// A redacted window placed by a fallback redact rule claims as a fallback.
#[test]
fn redacted_window_keeps_rule_fallback() {
    let mut c = ctx(NINE);
    let acme = topic(&c, "acme");
    c.db.conn()
        .execute(
            "INSERT INTO rules(kind, pattern, topic_id, redact, fallback, created_at_ts, \
               confirmed_at_ts) VALUES ('app', 'keepass', ?1, 1, 1, 0, 0)",
            [acme],
        )
        .unwrap();
    let id = c.db.conn().last_insert_rowid();
    c.db.conn()
        .execute(
            "INSERT INTO events(ts, utc_offset, boot_id, duration_ms, source, kind, data_json, \
               text_state, redact_rule_id, dedup, ext_id) VALUES (?1, 0, 'b', ?2, \
               'sensor:hyprland', 'window', '{}', 1, ?3, 1, 'r')",
            params![NINE, 10 * MIN, id],
        )
        .unwrap();
    refresh(&mut c, NINE + 60 * MIN);
    let rows = allocs(&c);
    assert_eq!(secs_in(&rows, NINE, NINE + 10 * MIN, |_| true), 10 * 60);
    assert!(
        rows.iter()
            .all(|r| r.2 == Some(acme) && r.5 == format!("fallback:{id}"))
    );
}

/// A still-focused window whose end grows between rebuilds counts once.
#[test]
fn growing_window_counts_once() {
    let mut c = ctx(NINE);
    let acme = topic(&c, "acme");
    rule(&c, "app", "code", Some(acme), false, false);
    window(&c, NINE, NINE + 10 * MIN, "code");
    refresh(&mut c, NINE + 10 * MIN);
    c.db.conn()
        .execute("UPDATE events SET duration_ms = ?1", [20 * MIN])
        .unwrap();
    refresh(&mut c, NINE + 20 * MIN);
    assert_eq!(hits(&c, "code"), 1);
}
