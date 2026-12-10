//! Composition glue between features that must not import each other: `matching`
//! rules handed to `claude` as closures, and attribution inputs gathered from
//! `review` and `claude` (attribution sits upstream of `review`).

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::core::ctx::Ctx;
use crate::core::db;
use crate::core::error::Result;
use crate::core::time::{Cutoff, Day, Instant, day_of};
use crate::features::agent::{self, Assignment, Rules, SessionFacts};
use crate::features::claude;
use crate::features::matching::{self, Matcher, Subject, WindowSubject};
use crate::features::sensors::{self, WindowFacts};
use crate::features::spool::{self, SpoolLine};
use crate::features::tracking::service::TodayRow;
use crate::features::tracking::{Note, Slot};
use crate::features::{attribution, report, review};
use crate::sensorlog;

/// `$HOME`, or empty (then `~` rules match nothing).
#[must_use]
pub fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

fn subject<'a>(f: &SessionFacts<'a>) -> Subject<'a> {
    Subject {
        cwd: f.cwd,
        git_remote: f.git_remote,
        title: f.title,
    }
}

/// The matcher as `claude` rule lookups.
#[must_use]
pub fn of(m: &Matcher) -> Rules<'_> {
    Rules {
        redact: Box::new(|f| m.privacy(&subject(f))),
        assign: Box::new(|f| {
            m.resolve(&subject(f)).map(|h| Assignment {
                topic_id: h.topic_id,
                rule_id: h.rule_id,
            })
        }),
        topic_of: Box::new(|id| m.topic_of(id)),
    }
}

/// Sources the spool drain stores. A new source is a code change here, never a
/// runtime setting.
pub const SOURCES: &[spool::Source] = &[spool::Source {
    name: claude::SOURCE,
    fields: claude::SPOOL_FIELDS,
    stream: Some("session_id"),
}];

/// Drain step: redact claude lines a rule makes private before they are stored.
/// Remotes are looked up once per directory for the run.
pub fn drain_scrub<'a>(r: &'a Rules<'a>) -> impl Fn(&str, &mut SpoolLine) -> Option<i64> + 'a {
    let remote_of = claude::service::cached_remote();
    move |source, line| {
        if source != claude::SOURCE {
            return None;
        }
        let (json, rule) = claude::service::redact_event(&line.data_json, r, &remote_of)?;
        line.data_json = json;
        Some(rule)
    }
}

/// Redact rule id the hook writes when it cannot read the rules of an existing DB.
pub const UNKNOWN_RULE: i64 = 0;

/// Hook step: the redact rule for `cwd`, from a read-only DB. No DB file yet means no
/// rules (`None`). A DB that exists but cannot be read (refused schema, unreadable
/// rules) fails closed: the event is spooled redacted under [`UNKNOWN_RULE`].
#[must_use]
pub fn hook_redact(cli_db: Option<&Path>, cwd: &str) -> Option<i64> {
    let path = db::resolve_path(cli_db).ok()?;
    if !path.exists() {
        return None;
    }
    let Ok(d) = db::open_read_only(&path) else {
        return Some(UNKNOWN_RULE);
    };
    let Ok(m) = matching::service::load_redact(d.conn(), &home()) else {
        return Some(UNKNOWN_RULE);
    };
    m.privacy(&Subject {
        cwd,
        ..Subject::default()
    })
}

/// After rules change (inside their transaction): scrub past events when a redact rule
/// was added, then rebuild every session's topic, and re-export the sensors' redact
/// rules into `sensors` (`None`: no data dir, nothing exported). Returns sessions
/// redacted.
pub fn after_rules_change(
    conn: &Connection,
    home: &str,
    now: jiff::Timestamp,
    scrub: bool,
    sensors: Option<&Path>,
) -> Result<usize> {
    let (m, _) = matching::service::load(conn, home)?;
    let r = of(&m);
    let n = if scrub {
        sensors::scrub(conn, &sensor_redact(&m))?;
        claude::service::scrub(conn, &r)?
    } else {
        0
    };
    claude::service::reassign_all(conn, now, &r)?;
    if let Some(dir) = sensors {
        export_redact(conn, dir)?;
    }
    Ok(n)
}

/// Sensor dirs ingest reads. A new sensor is a code change here, never a runtime
/// setting; other dirs under `sensors/` are not read.
pub const SENSORS: &[&str] = &["hyprland"];

/// The matcher as the sensors' second redaction on ingest.
pub fn sensor_redact(m: &Matcher) -> impl Fn(&WindowFacts<'_>) -> Option<i64> + '_ {
    move |f| {
        m.privacy_window(&WindowSubject {
            app: Some(f.app),
            title: Some(f.title),
            domain: f.domain,
            workspace: None,
        })
    }
}

/// Write `<dir>/redact.toml` from the window redact rules when its content would
/// change. Returns whether it was written.
pub fn export_redact(conn: &Connection, dir: &Path) -> Result<bool> {
    let rules: Vec<sensorlog::RedactRule> = matching::service::window_redact_rules(conn)?
        .into_iter()
        .map(|(id, kind, pattern, title_regex)| sensorlog::RedactRule {
            id,
            kind,
            pattern,
            title_regex,
        })
        .collect();
    let text = sensorlog::encode_redact(&rules);
    let path = dir.join(sensorlog::REDACT_FILE);
    if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    let io = |e: sensorlog::Error| match e {
        sensorlog::Error::Io(e) => crate::core::error::Error::Io(e),
        other => crate::core::error::Error::Io(std::io::Error::other(other.to_string())),
    };
    sensorlog::create_private_dir(dir).map_err(io)?;
    sensorlog::write_atomic(&path, text.as_bytes()).map_err(io)?;
    Ok(true)
}

/// Tracking days of `(ts, utc_offset)` pairs, sorted, once each.
#[must_use]
pub fn touched_days(ctx: &Ctx, ts: &[(i64, i32)]) -> Vec<Day> {
    let mut days: Vec<Day> = ts
        .iter()
        .filter_map(|&(ms, off)| {
            Some(Instant {
                utc: jiff::Timestamp::from_millisecond(ms).ok()?,
                offset: jiff::tz::Offset::from_seconds(off).ok()?,
            })
        })
        .map(|i| day_of(i, ctx.config.day_cutoff))
        .collect();
    days.sort_by_key(|d| d.0);
    days.dedup();
    days
}

/// Where the background inputs live; `None` skips that input.
pub struct Dirs {
    pub spool: Option<PathBuf>,
    pub sensors: Option<PathBuf>,
}

impl Dirs {
    /// The XDG data dirs; unset when there is no home.
    #[must_use]
    pub fn from_env() -> Dirs {
        Dirs {
            spool: spool::service::dir().ok(),
            sensors: sensorlog::sensors_dir().ok(),
        }
    }
}

/// What an ingest run wants the user to know: one line each, never raw activity.
#[derive(Debug, Default)]
pub struct Report {
    /// Spool files of unknown sources (not stored).
    pub unknown_spool: usize,
    pub problems: Vec<String>,
}

/// Bring every background input into the DB, then rebuild the open days and every day
/// the sensors touched: drain the spool, ingest Claude events, export the sensors'
/// redact rules, ingest sensor logs. Shared by the CLI start and the TUI tick. Without
/// readable rules nothing is ingested (it could store a private title).
pub fn ingest_all(ctx: &mut Ctx, dirs: &Dirs) -> Report {
    let mut report = Report::default();
    let now = ctx.clock.now().utc;
    let (m, skipped) = match matching::service::load(ctx.db.conn(), &home()) {
        Ok(x) => x,
        Err(e) => {
            report
                .problems
                .push(format!("rules unreadable, nothing ingested: {e}"));
            return report;
        }
    };
    if skipped > 0 {
        report
            .problems
            .push(format!("skipped {skipped} rules that do not compile"));
    }
    let r = of(&m);
    if let Some(dir) = &dirs.spool {
        let scrub = drain_scrub(&r);
        match spool::service::drain(ctx.db.conn_mut(), SOURCES, dir, now, &scrub) {
            Ok(s) => report.unknown_spool = s.unknown,
            Err(e) => report.problems.push(format!("spool drain failed: {e}")),
        }
    }
    match claude::service::ingest(ctx.db.conn_mut(), now, &r) {
        Ok(s) => {
            if s.corrupt > 0 {
                report
                    .problems
                    .push(format!("skipped {} bad claude events", s.corrupt));
            }
            let ms = now.as_millisecond();
            if let Err(e) = matching::service::record_hits(ctx.db.conn(), &s.hit_rules, ms) {
                report.problems.push(format!("rule hits not recorded: {e}"));
            }
        }
        Err(e) => report.problems.push(format!("claude ingest failed: {e}")),
    }
    let mut days = open_days(ctx);
    if let Some(dir) = &dirs.sensors {
        // Before ingest, so a running sensor gets new rules as early as possible.
        if let Err(e) = export_redact(ctx.db.conn(), dir) {
            report
                .problems
                .push(format!("sensor redact rules not exported: {e}"));
        }
        let redact = sensor_redact(&m);
        match sensors::ingest(ctx.db.conn_mut(), dir, SENSORS, now, &redact) {
            Ok(s) => {
                if s.corrupt > 0 {
                    report
                        .problems
                        .push(format!("skipped {} bad sensor lines", s.corrupt));
                }
                days.extend(touched_days(ctx, &s.touched_ts));
            }
            Err(e) => report.problems.push(format!("sensor ingest failed: {e}")),
        }
    }
    days.sort_by_key(|d| d.0);
    days.dedup();
    if let Err(e) = refresh(ctx, &days) {
        report
            .problems
            .push(format!("attribution rebuild failed: {e}"));
    }
    report
}

/// Topic merge step for `tracking::service::rename`: move every reference of `from`
/// held by other features to `into`, and drop the attribution cache (rebuilt on read).
pub fn merge_topic(
    conn: &Connection,
    from: crate::features::tracking::TopicId,
    into: crate::features::tracking::TopicId,
) -> Result<()> {
    review::service::move_topic(conn, from, into)?;
    matching::service::move_topic(conn, from.0, into.0)?;
    agent::service::move_topic(conn, from.0, into.0)?;
    attribution::service::clear(conn)?;
    Ok(())
}

/// Widest gap between two UTC offsets (-12:00 to +14:00). Inputs are read this far
/// beyond the day window, since a slice's day uses its own offset, not the current one;
/// `rebuild` keeps only the requested days.
const OFFSET_SPREAD: jiff::SignedDuration = jiff::SignedDuration::from_hours(26);

/// Tracking-day window `[start, end)` covering `days`, in the current offset.
fn day_window(ctx: &Ctx, days: &[Day]) -> Result<Option<(jiff::Timestamp, jiff::Timestamp)>> {
    let (Some(first), Some(last)) = (
        days.iter().min_by_key(|d| d.0),
        days.iter().max_by_key(|d| d.0),
    ) else {
        return Ok(None);
    };
    let offset = ctx.clock.now().offset;
    let cut = ctx.config.day_cutoff.0;
    let start = offset.to_timestamp(first.0.to_datetime(cut))?;
    let end = offset.to_timestamp(last.0.tomorrow()?.to_datetime(cut))?;
    Ok(Some((start, end)))
}

fn clip(
    s: Instant,
    e: Instant,
    from: jiff::Timestamp,
    to: jiff::Timestamp,
) -> Option<(Instant, Instant)> {
    let s = if s.utc < from {
        Instant { utc: from, ..s }
    } else {
        s
    };
    let e = if e.utc > to {
        Instant { utc: to, ..e }
    } else {
        e
    };
    (s.utc < e.utc).then_some((s, e))
}

/// Attribution inputs for `[from, to)`: timer spans with every override already
/// applied (`review`), Claude turns, and the overrides that act on agent time.
pub fn attribution_inputs(
    ctx: &Ctx,
    from: jiff::Timestamp,
    to: jiff::Timestamp,
) -> std::result::Result<attribution::Inputs, review::Error> {
    let mut input = attribution::Inputs::default();
    for s in review::service::spans(ctx)? {
        let Some((a, b)) = clip(s.start, s.end, from, to) else {
            continue;
        };
        match s.what {
            Slot::Topic(t) => input.foreground.push(attribution::Interval {
                start: a,
                end: b,
                topic: Some(t.0),
                evidence: attribution::FgEvidence::Timer,
            }),
            Slot::Break => input.breaks.push((a, b)),
        }
    }
    let turns = agent::service::turns_for_attribution(
        ctx.db.conn(),
        from.as_millisecond(),
        to.as_millisecond(),
    )?;
    for (agent, session_id, topic, s, e) in turns {
        if let Some((start, end)) = clip(s, e, from, to) {
            input.turns.push(attribution::AgentTurn {
                start,
                end,
                topic,
                agent: agent.as_str().to_owned(),
                session_id,
            });
        }
    }
    // Overrides also act on agent time; replaying Break keeps a later break above an
    // older Topic override on the same range.
    for o in review::service::overrides(ctx)? {
        let action = match o.action {
            review::Action::Topic(t) => attribution::OverrideAction::Topic(t.0),
            review::Action::Timer(t) => attribution::OverrideAction::Timer(t.0),
            review::Action::Delete => attribution::OverrideAction::Delete,
            review::Action::DropAgent => attribution::OverrideAction::DropAgent,
            review::Action::Break => attribution::OverrideAction::Break,
        };
        input.overrides.push(attribution::RangeOverride {
            start: o.start,
            end: o.end,
            action,
            order: (o.batch, o.id),
        });
    }
    Ok(input)
}

/// Rebuild attribution for `days`. No day can be approved yet, so all are rebuilt.
pub fn refresh(ctx: &mut Ctx, days: &[Day]) -> std::result::Result<(), review::Error> {
    let Some((from, to)) = day_window(ctx, days)? else {
        return Ok(());
    };
    let input = attribution_inputs(ctx, from - OFFSET_SPREAD, to + OFFSET_SPREAD)?;
    let w = attribution::Weights {
        foreground: ctx.config.foreground_weight,
        background: ctx.config.background_weight,
    };
    let cutoff = ctx.config.day_cutoff;
    attribution::service::rebuild(ctx.db.conn_mut(), days, &input, w, cutoff, &|_| false)?;
    Ok(())
}

/// Today and yesterday: the days a fresh ingest can touch.
#[must_use]
pub fn open_days(ctx: &Ctx) -> Vec<Day> {
    let today = day_of(ctx.clock.now(), ctx.config.day_cutoff);
    let mut days = vec![today];
    if let Ok(y) = today.0.yesterday() {
        days.insert(0, Day(y));
    }
    days
}

/// Branch notes for `days` (D38): derived on every read from the branch each turn
/// recorded (`agent_turns.branch`), never stored as note rows, so a rule's `note_regex`
/// edit or a re-sort applies to past days too. Each note sits under its session's topic
/// with the day and time of the first turn that gave it.
pub fn branch_notes(ctx: &Ctx, days: &[Day]) -> Result<Vec<report::TopicNote>> {
    let Some((from, to)) = day_window(ctx, days)? else {
        return Ok(Vec::new());
    };
    let conn = ctx.db.conn();
    let (m, _) = matching::service::load(conn, &home())?;
    let cutoff = ctx.config.day_cutoff;
    let mut out: Vec<report::TopicNote> = Vec::new();
    let turns = agent::service::turn_branches(
        conn,
        (from - OFFSET_SPREAD).as_millisecond(),
        (to + OFFSET_SPREAD).as_millisecond(),
    )?;
    for (at, topic_id, rule_id, branch) in turns {
        let day = day_of(at, cutoff);
        if !days.contains(&day) {
            continue;
        }
        let Some(text) = m.branch_note(rule_id, &branch) else {
            continue;
        };
        if !out
            .iter()
            .any(|n| n.day == day && n.topic_id == topic_id && n.text == text)
        {
            out.push(report::TopicNote {
                day,
                at,
                topic_id,
                text,
            });
        }
    }
    Ok(out)
}

/// Rebuild the range's days, then build the report from their blocks.
pub fn report(
    ctx: &mut Ctx,
    range: report::Range,
) -> std::result::Result<Vec<report::DayReport>, report::Error> {
    let days = report::logic::days(range);
    refresh(ctx, &days)?;
    let notes = branch_notes(ctx, &days)?;
    report::service::report(ctx, range, &notes)
}

/// Put each branch note of `day` on one Today row of its topic: the row of that topic
/// covering the note's time, else the first row of that topic (`None`: an unsorted
/// agent row). A note already on the row is not repeated; a topic with no row that
/// day shows none.
pub fn attach_topic_notes(
    rows: &mut [TodayRow],
    notes: &[report::TopicNote],
    day: Day,
    now: Instant,
) {
    let mut sorted: Vec<&report::TopicNote> = notes.iter().filter(|n| n.day == day).collect();
    sorted.sort_by_key(|n| n.at.utc);
    for n in sorted {
        let same = |r: &TodayRow| match n.topic_id {
            Some(t) => r.what.as_ref().is_some_and(|w| w.id.0 == t),
            None => r.agent && r.what.is_none(),
        };
        let at = n.at.utc;
        let i = rows
            .iter()
            .position(|r| same(r) && r.start.utc <= at && at < r.end.unwrap_or(now).utc)
            .or_else(|| rows.iter().position(&same));
        if let Some(r) = i.and_then(|i| rows.get_mut(i))
            && !r.notes.contains(&n.text)
        {
            r.notes.push(n.text.clone());
        }
    }
}

/// Put each note on exactly one Today row. The owner is the report's rule
/// ([`attribution::logic::note_owner`]) over `day`'s blocks: an agent-only owner sends the
/// note to the agent row built from it (one of a session row's `parts`); anything else goes to the non-agent row covering the note
/// (blocks merge same-topic neighbours, so a block can span several rows). A row covers
/// `[start, end)`, an open row up to `now`. Notes of other days or covered by no row are
/// not shown.
pub fn attach_notes(
    rows: &mut [TodayRow],
    blocks: &[attribution::Block],
    notes: &[Note],
    day: Day,
    cutoff: Cutoff,
    now: Instant,
) {
    let blocks: Vec<&attribution::Block> = blocks.iter().filter(|b| b.day == day).collect();
    let mut sorted: Vec<&Note> = notes
        .iter()
        .filter(|n| day_of(n.at, cutoff) == day)
        .collect();
    sorted.sort_by_key(|n| (n.at.utc, n.seq));
    for n in sorted {
        let at = n.at.utc;
        let owner = attribution::logic::note_owner(blocks.iter().copied(), at)
            .and_then(|i| blocks.get(i))
            .filter(|b| b.agent_only);
        let row = rows.iter_mut().find(|r| match owner {
            Some(b) => {
                let same = |s: Instant, e: Option<Instant>| {
                    s.utc == b.start.utc && e.map(|e| e.utc) == Some(b.end.utc)
                };
                r.agent
                    && (r.parts.iter().any(|&(s, e)| same(s, Some(e)))
                        || (r.parts.is_empty() && same(r.start, r.end)))
                    && r.what.as_ref().map(|t| t.id.0) == b.topic
            }
            None => !r.agent && r.start.utc <= at && at < r.end.unwrap_or(now).utc,
        });
        if let Some(r) = row {
            r.notes.push(n.text.clone());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::config::Config;
    use crate::core::db::open_in_memory;
    use crate::core::time::FixedClock;
    use crate::features::tracking;

    #[test]
    fn hook_redact_fails_closed_on_a_refused_db() {
        let dir = std::env::temp_dir().join(format!("lt-redact-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lazytrack.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE events(id INTEGER)")
            .unwrap();
        assert_eq!(hook_redact(Some(&path), "/work"), Some(UNKNOWN_RULE));
        assert_eq!(hook_redact(Some(&dir.join("missing.db")), "/work"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 2026-03-10 10:00 UTC, in ms.
    const T: i64 = 1_773_136_800_000;
    const MIN: i64 = 60_000;

    fn at(ms: i64) -> Instant {
        Instant {
            utc: jiff::Timestamp::from_millisecond(ms).unwrap(),
            offset: jiff::tz::Offset::UTC,
        }
    }

    #[test]
    fn refresh_splits_timer_and_turn_and_honours_drop_agent() {
        let mut ctx = Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(FixedClock(at(T))),
            config: Config::default(),
        };
        tracking::service::start(&mut ctx, Some("b")).unwrap();
        ctx.clock = Box::new(FixedClock(at(T + 30 * MIN)));
        tracking::service::take_break(&mut ctx, None, None).unwrap();
        ctx.clock = Box::new(FixedClock(at(T + 60 * MIN)));
        tracking::service::stop(&mut ctx).unwrap();
        ctx.db
            .conn()
            .execute(
                "INSERT INTO agent_turns(agent, session_id, start_ts, end_ts, utc_offset, source) \
                 VALUES ('claude', 's', ?1, ?2, 0, 'hook')",
                (T, T + 60 * MIN),
            )
            .unwrap();
        let days = open_days(&ctx);
        refresh(&mut ctx, &days).unwrap();
        let day = day_of(at(T), ctx.config.day_cutoff);
        let got: Vec<(Option<i64>, bool, i64)> =
            attribution::service::blocks(ctx.db.conn(), day, day)
                .unwrap()
                .iter()
                .map(|b| (b.topic, b.agent_only, b.share_seconds))
                .collect();
        assert_eq!(
            got,
            vec![
                (Some(1), false, 1200),
                (None, false, 600),
                (None, true, 1800)
            ]
        );
        review::service::drop_agent(&mut ctx, at(T + 30 * MIN), at(T + 60 * MIN)).unwrap();
        refresh(&mut ctx, &days).unwrap();
        let n = attribution::service::blocks(ctx.db.conn(), day, day)
            .unwrap()
            .len();
        assert_eq!(n, 2);
    }

    /// #6: a timer on topic b while a session on topic a pauses between two turns. Only
    /// the turn time claims a background share; the pause claims nothing.
    #[test]
    fn timer_on_other_topic_takes_session_pause() {
        let mut ctx = Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(FixedClock(at(T))),
            config: Config::default(),
        };
        tracking::service::start(&mut ctx, Some("b")).unwrap();
        ctx.clock = Box::new(FixedClock(at(T + 120 * MIN)));
        tracking::service::stop(&mut ctx).unwrap();
        let c = ctx.db.conn();
        c.execute(
            "INSERT INTO topics(name, created_at_ts) VALUES ('a', 0)",
            [],
        )
        .unwrap();
        let a = c.last_insert_rowid();
        c.execute(
            "INSERT INTO agent_sessions(agent, session_id, started_at_ts, ended_at_ts, \
               active_ms, topic_id) VALUES ('claude', 's', ?1, ?2, 0, ?3)",
            rusqlite::params![T, T + 110 * MIN, a],
        )
        .unwrap();
        for (s, e) in [(0, 10), (100, 110)] {
            c.execute(
                "INSERT INTO agent_turns(agent, session_id, start_ts, end_ts, utc_offset, source) \
                 VALUES ('claude', 's', ?1, ?2, 0, 'hook')",
                (T + s * MIN, T + e * MIN),
            )
            .unwrap();
        }
        let days = open_days(&ctx);
        refresh(&mut ctx, &days).unwrap();
        let day = day_of(at(T), ctx.config.day_cutoff);
        let blocks = attribution::service::blocks(ctx.db.conn(), day, day).unwrap();
        let sum = |t: i64| -> i64 {
            blocks
                .iter()
                .filter(|b| b.topic == Some(t))
                .map(|b| b.share_seconds)
                .sum()
        };
        let (fg, bg) = (
            i64::from(ctx.config.foreground_weight),
            i64::from(ctx.config.background_weight),
        );
        assert_eq!(sum(a), 2 * 10 * 60 * bg / (fg + bg));
        assert_eq!(sum(a) + sum(1), 7200);
    }

    /// Turns on `feat/ABC-1-x`, `main` and (rule 1's override) `issue-42`, all on topic
    /// 1: the report and the Today row list each note once; trunks give none.
    #[test]
    fn branch_notes_reach_report_and_today_row() {
        let mut ctx = Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(FixedClock(at(T + 120 * MIN))),
            config: Config::default(),
        };
        let c = ctx.db.conn();
        c.execute_batch(
            "INSERT INTO topics(name, created_at_ts) VALUES ('acme', 0);
             INSERT INTO rules(kind, pattern, topic_id, created_at_ts, confirmed_at_ts, note_regex)
               VALUES ('cwd', '/w', 1, 0, 0, 'issue-(\\d+)');",
        )
        .unwrap();
        let turn = |sid: &str, rule: Option<i64>, s: i64, branch: &str| {
            c.execute(
                "INSERT OR IGNORE INTO agent_sessions(agent, session_id, started_at_ts, ended_at_ts, \
                   active_ms, topic_id, rule_id) VALUES ('claude', ?1, ?2, ?2, 0, 1, ?3)",
                rusqlite::params![sid, T, rule],
            )
            .unwrap();
            c.execute(
                "INSERT INTO agent_turns(agent, session_id, start_ts, end_ts, utc_offset, source, branch) \
                 VALUES ('claude', ?1, ?2, ?3, 0, 'hook', ?4)",
                rusqlite::params![sid, T + s * MIN, T + (s + 10) * MIN, branch],
            )
            .unwrap();
        };
        turn("a", None, 0, "feat/ABC-1-x");
        turn("a", None, 20, "main");
        turn("a", None, 40, "feat/ABC-1-x");
        turn("b", Some(1), 60, "issue-42-y");
        let day = day_of(at(T), ctx.config.day_cutoff);
        let r = report(&mut ctx, report::Range::Day(day)).unwrap();
        assert_eq!(r[0].topics[0].description, "ABC-1; 42");
        let notes = branch_notes(&ctx, &[day]).unwrap();
        let mut rows = vec![TodayRow {
            what: Some(tracking::Topic {
                id: tracking::TopicId(1),
                name: "acme".to_owned(),
            }),
            agent: true,
            start: at(T),
            end: Some(at(T + 70 * MIN)),
            notes: vec!["ABC-1".to_owned()],
            seconds: None,
            active_seconds: None,
            parts: Vec::new(),
        }];
        attach_topic_notes(&mut rows, &notes, day, at(T + 120 * MIN));
        assert_eq!(rows[0].notes, ["ABC-1", "42"]);
    }

    #[test]
    fn break_over_older_topic_override_is_not_counted_as_work() {
        let mut ctx = Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(FixedClock(at(T))),
            config: Config::default(),
        };
        tracking::service::start(&mut ctx, Some("a")).unwrap();
        ctx.clock = Box::new(FixedClock(at(T + 120 * MIN)));
        tracking::service::stop(&mut ctx).unwrap();
        ctx.db
            .conn()
            .execute(
                "INSERT INTO topics(name, created_at_ts) VALUES ('b', 0)",
                (),
            )
            .unwrap();
        let b = tracking::TopicId(ctx.db.conn().last_insert_rowid());
        ctx.clock = Box::new(FixedClock(at(T + 130 * MIN)));
        review::service::set_slot(&mut ctx, at(T), at(T + 30 * MIN), Slot::Topic(b)).unwrap();
        ctx.clock = Box::new(FixedClock(at(T + 140 * MIN)));
        review::service::set_slot(&mut ctx, at(T + 15 * MIN), at(T + 30 * MIN), Slot::Break)
            .unwrap();
        let days = open_days(&ctx);
        refresh(&mut ctx, &days).unwrap();
        let day = day_of(at(T), ctx.config.day_cutoff);
        let on_b: i64 = attribution::service::blocks(ctx.db.conn(), day, day)
            .unwrap()
            .iter()
            .filter(|x| x.topic == Some(b.0))
            .map(|x| x.share_seconds)
            .sum();
        assert_eq!(on_b, 15 * 60);
    }

    #[test]
    fn turn_in_another_offset_near_the_cutoff_is_kept() {
        let plus_one = jiff::tz::Offset::from_seconds(3600).unwrap();
        let mut ctx = Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(FixedClock(Instant {
                utc: at(T).utc,
                offset: plus_one,
            })),
            config: Config::default(),
        };
        // 04:10-04:50 at +02:00: after the cutoff, so tracking day 2026-03-10.
        let start = T - 470 * MIN;
        ctx.db
            .conn()
            .execute(
                "INSERT INTO agent_turns(agent, session_id, start_ts, end_ts, utc_offset, source) \
                 VALUES ('claude', 's', ?1, ?2, 7200, 'hook')",
                (start, start + 40 * MIN),
            )
            .unwrap();
        let day = Day(jiff::civil::date(2026, 3, 10));
        refresh(&mut ctx, &[day]).unwrap();
        let total: i64 = attribution::service::blocks(ctx.db.conn(), day, day)
            .unwrap()
            .iter()
            .map(|b| b.share_seconds)
            .sum();
        assert_eq!(total, 40 * 60);
    }

    fn count(c: &Connection, sql: &str) -> i64 {
        c.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// Ticket 26: a merge moves every reference and the report sums both topics.
    #[test]
    fn merge_into_existing_moves_every_reference_and_sums_report() {
        let mut ctx = Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(FixedClock(at(T))),
            config: Config::default(),
        };
        tracking::service::start(&mut ctx, Some("acme")).unwrap();
        ctx.clock = Box::new(FixedClock(at(T + 30 * MIN)));
        tracking::service::start(&mut ctx, Some("acme corp")).unwrap();
        ctx.clock = Box::new(FixedClock(at(T + 60 * MIN)));
        tracking::service::stop(&mut ctx).unwrap();
        let old = tracking::service::find_topic(ctx.db.conn(), "acme corp")
            .unwrap()
            .id;
        review::service::set_slot(
            &mut ctx,
            at(T + 10 * MIN),
            at(T + 20 * MIN),
            Slot::Topic(old),
        )
        .unwrap();
        let c = ctx.db.conn();
        c.execute(
            "INSERT INTO rules(kind, pattern, topic_id, created_at_ts, confirmed_at_ts) \
             VALUES ('cwd', '/x', ?1, 0, 0)",
            [old.0],
        )
        .unwrap();
        c.execute(
            "INSERT INTO agent_sessions(agent, session_id, started_at_ts, ended_at_ts, active_ms, topic_id) \
             VALUES ('claude', 's', 0, 1, 1, ?1)",
            [old.0],
        )
        .unwrap();
        agent::service::assign(c, agent::Agent::Claude, "s", old.0, 0).unwrap();
        let days = open_days(&ctx);
        refresh(&mut ctx, &days).unwrap();

        let r = tracking::service::rename(&mut ctx, old, "Acme", None).unwrap();
        assert!(matches!(r, tracking::service::Renamed::Conflict { .. }));
        let r = tracking::service::rename(&mut ctx, old, "Acme", Some(&merge_topic)).unwrap();
        assert!(matches!(r, tracking::service::Renamed::Merged { .. }));

        let c = ctx.db.conn();
        for table in [
            "manual_events",
            "overrides",
            "rules",
            "agent_sessions",
            "agent_session_topics",
            "allocations",
            "blocks",
        ] {
            let n = count(
                c,
                &format!("SELECT count(*) FROM {table} WHERE topic_id = {}", old.0),
            );
            assert_eq!(n, 0, "{table}");
        }
        assert_eq!(count(c, "SELECT count(*) FROM topics WHERE active = 1"), 1);
        let day = day_of(at(T), ctx.config.day_cutoff);
        let rep = report(&mut ctx, report::Range::Day(day)).unwrap();
        let totals: Vec<(String, i64)> = rep[0]
            .topics
            .iter()
            .map(|t| (t.topic.clone(), t.seconds))
            .collect();
        assert_eq!(totals.len(), 1);
        assert_eq!(totals[0].0, "Acme");
        assert_eq!(rep[0].tracked_seconds, 60 * 60);
    }

    fn row(s: i64, e: Option<i64>, agent: bool) -> TodayRow {
        TodayRow {
            what: None,
            agent,
            start: at(s),
            end: e.map(at),
            notes: vec![],
            seconds: None,
            active_seconds: None,
            parts: Vec::new(),
        }
    }

    fn blk(s: i64, e: i64, share_min: i64, agent_only: bool) -> attribution::Block {
        attribution::Block {
            day: day_of(at(s), Config::default().day_cutoff),
            start: at(s),
            end: at(e),
            topic: Some(1),
            share_seconds: share_min * 60,
            agent_only,
        }
    }

    fn note(seq: i64, ms: i64, text: &str) -> Note {
        Note {
            seq,
            at: at(ms),
            text: text.to_owned(),
        }
    }

    fn attach(rows: &mut [TodayRow], blocks: &[attribution::Block], notes: &[Note], now: i64) {
        let cutoff = Config::default().day_cutoff;
        attach_notes(rows, blocks, notes, day_of(at(T), cutoff), cutoff, at(now));
    }

    fn got(rows: &[TodayRow]) -> Vec<Vec<&str>> {
        rows.iter()
            .map(|r| r.notes.iter().map(String::as_str).collect())
            .collect()
    }

    /// Acceptance: a note lands on the row covering it and nowhere else, also when one
    /// same-topic block spans two rows.
    #[test]
    fn note_lands_on_the_one_covering_row() {
        let mut rows = [
            row(T, Some(T + 60 * MIN), false),
            row(T + 60 * MIN, Some(T + 120 * MIN), false),
        ];
        let blocks = [blk(T, T + 120 * MIN, 120, false)];
        let notes = [note(2, T + 90 * MIN, "b"), note(1, T + 30 * MIN, "a")];
        attach(&mut rows, &blocks, &notes, T + 200 * MIN);
        assert_eq!(got(&rows), vec![vec!["a"], vec!["b"]]);
    }

    /// #6: a session row covers several agent-only blocks; a note in any of them lands on
    /// that row.
    #[test]
    fn note_in_any_part_lands_on_the_session_row() {
        let parts = vec![
            (at(T), at(T + 10 * MIN)),
            (at(T + 90 * MIN), at(T + 100 * MIN)),
        ];
        let mut rows = [TodayRow {
            what: Some(tracking::Topic {
                id: tracking::TopicId(1),
                name: String::new(),
            }),
            parts,
            ..row(T, Some(T + 100 * MIN), true)
        }];
        let blocks = [
            blk(T, T + 10 * MIN, 10, true),
            blk(T + 90 * MIN, T + 100 * MIN, 10, true),
        ];
        let notes = [note(1, T + 5 * MIN, "a"), note(2, T + 95 * MIN, "b")];
        attach(&mut rows, &blocks, &notes, T + 200 * MIN);
        assert_eq!(got(&rows), vec![vec!["a", "b"]]);
    }

    /// Overlap: an agent-only block during a break owns the note; with a timer present the
    /// denser timer block wins, like the report.
    #[test]
    fn overlapping_agent_row_gets_the_note_only_when_it_owns_it() {
        // 10:00-11:00 break row, agent-only block 10:00-11:00; then timer 11:00-12:00 shared.
        // Two agent-only rows share a start; the second topic's block is denser.
        let agent = |topic: i64| TodayRow {
            what: Some(tracking::Topic {
                id: tracking::TopicId(topic),
                name: String::new(),
            }),
            ..row(T, Some(T + 60 * MIN), true)
        };
        let mut rows = [
            row(T, Some(T + 60 * MIN), false),
            agent(1),
            agent(2),
            row(T + 60 * MIN, Some(T + 120 * MIN), false),
        ];
        let blocks = [
            blk(T, T + 60 * MIN, 20, true),
            attribution::Block {
                topic: Some(2),
                ..blk(T, T + 60 * MIN, 40, true)
            },
            blk(T + 60 * MIN, T + 120 * MIN, 40, false),
            blk(T + 60 * MIN, T + 120 * MIN, 20, false),
        ];
        let notes = [
            note(1, T + 30 * MIN, "agent"),
            note(2, T + 90 * MIN, "timer"),
        ];
        attach(&mut rows, &blocks, &notes, T + 200 * MIN);
        assert_eq!(
            got(&rows),
            vec![vec![], vec![], vec!["agent"], vec!["timer"]]
        );
    }

    #[test]
    fn running_tail_counts_and_other_days_do_not() {
        let mut rows = [row(T, None, false)];
        // No block yet for the running tail; a note a day earlier is dropped.
        let notes = [
            note(1, T + 10 * MIN, "now"),
            note(2, T - 24 * 60 * MIN, "old"),
        ];
        attach(&mut rows, &[], &notes, T + 20 * MIN);
        assert_eq!(got(&rows), vec![vec!["now"]]);
    }
}
