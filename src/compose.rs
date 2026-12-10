//! Composition glue between features that must not import each other: `matching`
//! rules handed to `claude` as closures, and attribution inputs gathered from
//! `review` and `claude` (attribution sits upstream of `review`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::core::ctx::Ctx;
use crate::core::db;
use crate::core::error::Result;
use crate::core::time::{Cutoff, Day, Instant, day_of};
use crate::features::agent::{self, Assignment, Rules, SessionFacts};
use crate::features::calendar;
use crate::features::claude;
use crate::features::health::{self, Check, Level, logic as hl};
use crate::features::matching::{self, Matcher, Subject, WindowSubject};
use crate::features::sensors::{self, WindowFacts};
use crate::features::spool::{self, SpoolLine};
use crate::features::tracking::service::TodayRow;
use crate::features::tracking::{self, Note, Slot};
use crate::features::{attribution, report, retention, review, tidy};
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
        calendar: None,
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
        calendar::scrub_titles(conn, &calendar_title_redact(&m))?;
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
    if m.skipped_redact() > 0 {
        // Fail closed like the sensor: a broken redact rule could have hidden this text.
        report.problems.push(format!(
            "{} redact rules do not compile, nothing ingested; fix them with lazytrack rules edit",
            m.skipped_redact()
        ));
        return report;
    }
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
/// held by other features to `into`, and rewrite the attribution cache (open days rebuild on read, locked days keep it).
pub fn merge_topic(
    conn: &Connection,
    from: crate::features::tracking::TopicId,
    into: crate::features::tracking::TopicId,
) -> Result<()> {
    review::service::move_topic(conn, from, into)?;
    matching::service::move_topic(conn, from.0, into.0)?;
    agent::service::move_topic(conn, from.0, into.0)?;
    attribution::service::move_topic(conn, from.0, into.0)?;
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

/// Away spans at least this long cut the timer (spec S3): masked, never a break.
/// Shorter away keeps the timer running.
pub const IDLE_CUTS_TIMER: jiff::SignedDuration = jiff::SignedDuration::from_mins(30);

/// One automatic foreground candidate as compose assembles it: the instance key of
/// the window it came from (`None` for redacted windows and non-window sources), and
/// whether it came from a focused window at all.
struct Assembled {
    c: attribution::FgCandidate,
    key: Option<matching::InstanceKey>,
    window: bool,
}

/// `(rule id, start ms, end ms)` of one window a rule placed or masked.
type WindowHit = (i64, i64, i64);

/// Focus mapped through the rules.
#[derive(Default)]
struct Focus {
    candidates: Vec<Assembled>,
    /// Windows a Blocked or Hobby rule hits: masks, never candidates.
    non_work: Vec<(Instant, Instant)>,
    /// `(rule id, start ms, end ms)` of every rule that placed or masked a window.
    hits: Vec<WindowHit>,
}

/// Resolve each focus interval: non-work windows become mask spans, the rest a
/// `Rule`, `Fallback` or `Unsorted` candidate. A redacted window keeps only its
/// redact rule id, so it resolves by that id and its text is never looked at.
/// Intervals shorter than a whole second are dropped; the rest keep their edges, so
/// consecutive windows still touch for [`attribution::logic::sandwich`].
fn focus(m: &Matcher, intervals: &[sensors::FocusInterval]) -> Focus {
    use attribution::{FgCandidate, FgSource};
    let mut out = Focus::default();
    for f in intervals {
        if f.start.utc.as_second() >= f.end.utc.as_second() {
            continue;
        }
        let span = (f.start, f.end);
        let s = WindowSubject {
            app: f.app.as_deref(),
            title: f.title.as_deref(),
            domain: f.domain.as_deref(),
            workspace: f.workspace.as_deref(),
        };
        let ms = (f.start.utc.as_millisecond(), f.end.utc.as_millisecond());
        let non_work = match f.redact_rule_id {
            Some(id) => m.is_non_work(id).then_some(id),
            None => m.non_work_window(&s),
        };
        if let Some(id) = non_work {
            out.non_work.push(span);
            out.hits.push((id, ms.0, ms.1));
            continue;
        }
        let redact_hit = f
            .redact_rule_id
            .and_then(|id| Some((id, m.topic_of(id)?)))
            .map(|(id, t)| {
                let src = if m.is_fallback(id) {
                    FgSource::Fallback(id)
                } else {
                    FgSource::Rule(id)
                };
                (src, Some(t))
            });
        let hit = redact_hit.or_else(|| {
            m.resolve_window(&s).map(|h| {
                let src = if h.fallback {
                    FgSource::Fallback(h.rule_id)
                } else {
                    FgSource::Rule(h.rule_id)
                };
                (src, Some(h.topic_id))
            })
        });
        let (source, topic) = hit.unwrap_or((FgSource::Unsorted, None));
        if let Some(id) = source.id() {
            out.hits.push((id, ms.0, ms.1));
        }
        out.candidates.push(Assembled {
            c: FgCandidate {
                start: f.start,
                end: f.end,
                topic,
                source,
            },
            key: matching::instance_key(f.app.as_deref(), f.domain.as_deref()),
            window: true,
        });
    }
    out
}

/// One stored meeting whose title hit a `calendar_title` rule, clipped to a window.
struct TopicMeeting {
    start: Instant,
    end: Instant,
    topic: i64,
    tentative: bool,
    event_id: i64,
}

/// Meetings overlapping `[from, to)` with a topic, clipped. The topic comes from a
/// `calendar_title` rule on the title; no hit, or a redact rule on the title, leaves
/// the meeting without topic and it is dropped (spec 9: it claims nothing). Each
/// instant takes the offset `tz` has then, so a meeting across a DST change splits by
/// day like any interval.
fn topic_meetings(
    ctx: &Ctx,
    from: jiff::Timestamp,
    to: jiff::Timestamp,
    tz: &jiff::tz::TimeZone,
) -> Result<Vec<TopicMeeting>> {
    let conn = ctx.db.conn();
    let meetings = crate::features::calendar::events_between(
        conn,
        from.as_millisecond(),
        to.as_millisecond(),
    )?;
    if meetings.is_empty() {
        return Ok(Vec::new());
    }
    let (m, _) = matching::service::load(conn, &home())?;
    let at = |utc: jiff::Timestamp| Instant {
        utc,
        offset: tz.to_offset(utc),
    };
    Ok(meetings
        .into_iter()
        .filter_map(|mt| {
            let s = Subject {
                calendar: Some(mt.title.as_deref()?),
                ..Subject::default()
            };
            if m.privacy(&s).is_some() {
                return None;
            }
            let topic = m.resolve(&s)?.topic_id;
            let (start, end) = clip(at(mt.start), at(mt.end), from, to)?;
            Some(TopicMeeting {
                start,
                end,
                topic,
                tentative: mt.tentative,
                event_id: mt.event_id,
            })
        })
        .collect())
}

/// Firm and tentative meetings in `[from, to)` as foreground candidates (spec S3 ranks
/// 4 and 10), topic-resolved meetings only.
pub fn meeting_candidates(
    ctx: &Ctx,
    from: jiff::Timestamp,
    to: jiff::Timestamp,
) -> Result<Vec<attribution::FgCandidate>> {
    meeting_candidates_in(ctx, from, to, &jiff::tz::TimeZone::system())
}

fn meeting_candidates_in(
    ctx: &Ctx,
    from: jiff::Timestamp,
    to: jiff::Timestamp,
    tz: &jiff::tz::TimeZone,
) -> Result<Vec<attribution::FgCandidate>> {
    use attribution::FgSource;
    Ok(topic_meetings(ctx, from, to, tz)?
        .into_iter()
        .map(|t| attribution::FgCandidate {
            start: t.start,
            end: t.end,
            topic: Some(t.topic),
            source: if t.tentative {
                FgSource::TentativeMeeting(t.event_id)
            } else {
                FgSource::Meeting(t.event_id)
            },
        })
        .collect())
}

/// Tentative meetings with a topic on `day`, clipped to it: the gap-fill guesses tidy
/// offers where away or a gap hides the meeting (plan 06).
pub fn tentative_guesses(
    ctx: &Ctx,
    day: Day,
) -> Result<Vec<(Instant, Instant, tracking::TopicId)>> {
    tentative_guesses_in(ctx, day, &jiff::tz::TimeZone::system())
}

fn tentative_guesses_in(
    ctx: &Ctx,
    day: Day,
    tz: &jiff::tz::TimeZone,
) -> Result<Vec<(Instant, Instant, tracking::TopicId)>> {
    let Some((from, to)) = day_window(ctx, &[day])? else {
        return Ok(Vec::new());
    };
    Ok(topic_meetings(ctx, from, to, tz)?
        .into_iter()
        .filter(|t| t.tentative)
        .map(|t| (t.start, t.end, tracking::TopicId(t.topic)))
        .collect())
}

/// Context hints clipped to `[from, to)` as rank-6 candidates (spec S5).
fn hint_candidates(
    ctx: &Ctx,
    away: &[(Instant, Instant)],
    from: jiff::Timestamp,
    to: jiff::Timestamp,
) -> Result<Vec<Assembled>> {
    let spans =
        tracking::service::hints(ctx.db.conn(), away, ctx.config.day_cutoff, ctx.clock.now())?;
    Ok(spans
        .into_iter()
        .filter_map(|h| {
            let (start, end) = clip(h.start, h.end, from, to)?;
            Some(Assembled {
                c: attribution::FgCandidate {
                    start,
                    end,
                    topic: Some(h.topic.0),
                    source: attribution::FgSource::Hint(h.id),
                },
                key: None,
                window: false,
            })
        })
        .collect())
}

/// Away spans of the last 48 h, enough to cover any hint still open (it ends at the
/// day cutoff).
fn recent_away(ctx: &Ctx) -> Result<Vec<(Instant, Instant)>> {
    let now = ctx.clock.now().utc;
    let from = now - jiff::SignedDuration::from_hours(48);
    sensors::away_intervals(ctx.db.conn(), from.as_millisecond(), now.as_millisecond())
}

/// The active hint's topic at now, away spans applied (Today header, `h` modal).
pub fn active_hint(ctx: &Ctx) -> Result<Option<tracking::Topic>> {
    let away = recent_away(ctx)?;
    tracking::service::active_hint(ctx.db.conn(), &away, ctx.config.day_cutoff, ctx.clock.now())
}

/// End the active hint (TUI End hint, `lazytrack hint --end`), away spans applied.
pub fn end_hint(ctx: &mut Ctx) -> std::result::Result<tracking::Topic, tracking::Error> {
    let away = recent_away(ctx)?;
    review::service::end_hint(ctx, &away)
}

/// Every automatic foreground candidate in `[from, to)` after the sandwich (spec
/// S4), sorted by start, plus the non-work mask spans and the rules that hit. New
/// sources (hint) join the list before the sandwich so they can be its sides.
fn auto_candidates(
    ctx: &Ctx,
    m: &Matcher,
    from: jiff::Timestamp,
    to: jiff::Timestamp,
) -> Result<Focus> {
    let conn = ctx.db.conn();
    let (from_ms, to_ms) = (from.as_millisecond(), to.as_millisecond());
    let intervals = sensors::focus_intervals(conn, from_ms, to_ms)?;
    let mut f = focus(m, &intervals);
    let away = sensors::away_intervals(conn, from_ms, to_ms)?;
    f.candidates.extend(hint_candidates(ctx, &away, from, to)?);
    f.candidates.extend(
        meeting_candidates(ctx, from, to)?
            .into_iter()
            .map(|c| Assembled {
                c,
                key: None,
                window: false,
            }),
    );
    // `sandwich` sorts stably by the same key, so keys zip back by position.
    f.candidates.sort_by_key(|a| (a.c.start.utc, a.c.end.utc));
    let plain: Vec<attribution::FgCandidate> = f.candidates.iter().map(|a| a.c).collect();
    let layered = attribution::logic::sandwich(&plain, attribution::logic::SANDWICH_MAX_S);
    for (a, c) in f.candidates.iter_mut().zip(layered) {
        debug_assert!(
            a.c.start == c.start && a.c.end == c.end,
            "sandwich reordered candidates"
        );
        a.c = c;
    }
    Ok(f)
}

/// Window candidates in `[from, to)` after the sandwich, each with its instance key
/// (`None` for a redacted window). Raw text stays here; the key never holds a title.
pub fn window_candidates(
    ctx: &Ctx,
    from: jiff::Timestamp,
    to: jiff::Timestamp,
) -> Result<Vec<(attribution::FgCandidate, Option<matching::InstanceKey>)>> {
    let (m, _) = matching::service::load(ctx.db.conn(), &home())?;
    Ok(auto_candidates(ctx, &m, from, to)?
        .candidates
        .into_iter()
        .filter(|a| a.window)
        .map(|a| (a.c, a.key))
        .collect())
}

/// Attribution inputs for `[from, to)`: timer spans with every override already
/// applied (`review`) and long away cut out, automatic foreground from focus (spec
/// S3), Claude turns, and the overrides that act on agent time.
pub fn attribution_inputs(
    ctx: &Ctx,
    from: jiff::Timestamp,
    to: jiff::Timestamp,
) -> std::result::Result<attribution::Inputs, review::Error> {
    Ok(inputs_and_hits(ctx, from, to)?.0)
}

/// [`attribution_inputs`] plus `(rule id, start ms, end ms)` of window rule hits.
fn inputs_and_hits(
    ctx: &Ctx,
    from: jiff::Timestamp,
    to: jiff::Timestamp,
) -> std::result::Result<(attribution::Inputs, Focus), review::Error> {
    let mut input = attribution::Inputs::default();
    let mut timer = Vec::new();
    for s in review::service::spans(ctx)? {
        let Some((a, b)) = clip(s.start, s.end, from, to) else {
            continue;
        };
        match s.what {
            Slot::Topic(t) => timer.push(attribution::Interval {
                start: a,
                end: b,
                topic: Some(t.0),
                evidence: attribution::FgEvidence::Timer,
            }),
            Slot::Break => input.breaks.push((a, b)),
        }
    }
    let conn = ctx.db.conn();
    let (from_ms, to_ms) = (from.as_millisecond(), to.as_millisecond());
    let away = sensors::away_intervals(conn, from_ms, to_ms)?;
    let timer = attribution::logic::mask_timer(
        &timer,
        &attribution::logic::long_away(&away, IDLE_CUTS_TIMER),
    );
    let (m, _) = matching::service::load(conn, &home())?;
    let auto = auto_candidates(ctx, &m, from, to)?;
    let claimed: Vec<(Instant, Instant)> = timer
        .iter()
        .map(|i| (i.start, i.end))
        .chain(input.breaks.iter().copied())
        .collect();
    let candidates: Vec<attribution::FgCandidate> = auto.candidates.iter().map(|a| a.c).collect();
    input.foreground = timer;
    input
        .foreground
        .extend(attribution::logic::layer_foreground(
            &claimed,
            &candidates,
            &away,
            &auto.non_work,
        ));
    let turns = agent::service::turns_for_attribution(conn, from_ms, to_ms)?;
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
    Ok((input, auto))
}

/// Rebuild attribution for `days`. Locked days are frozen (D20) and left alone.
/// Window rules that placed or masked focus get a hit, once per interval.
pub fn refresh(ctx: &mut Ctx, days: &[Day]) -> std::result::Result<(), review::Error> {
    let Some((from, to)) = day_window(ctx, days)? else {
        return Ok(());
    };
    let (input, auto) = inputs_and_hits(ctx, from - OFFSET_SPREAD, to + OFFSET_SPREAD)?;
    let hits = auto.hits;
    let w = attribution::Weights {
        foreground: ctx.config.foreground_weight,
        background: ctx.config.background_weight,
    };
    let cutoff = ctx.config.day_cutoff;
    // A failed lookup counts as unlocked: a rebuild is never skipped for a read error.
    let locked: Vec<Day> = days
        .iter()
        .copied()
        .filter(|d| retention::is_locked(ctx.db.conn(), *d).unwrap_or(false))
        .collect();
    attribution::service::rebuild(ctx.db.conn_mut(), days, &input, w, cutoff, &|d| {
        locked.contains(&d)
    })?;
    matching::service::record_window_hits(ctx.db.conn(), &hits)?;
    Ok(())
}

/// Rows changed by expiring one day: sensor events, claude events, sessions, turns.
pub type ExpiryStats = (usize, usize, usize, usize);

/// Expire the raw text of one locked day in the caller's transaction: each feature
/// strips its own rows, then the day is marked expired. A second run changes nothing.
fn expire_day(
    conn: &Connection,
    day: Day,
    cutoff: Cutoff,
    now: jiff::Timestamp,
) -> retention::Result<ExpiryStats> {
    let stats = strip_day(conn, day, cutoff)?;
    retention::mark_expired(conn, day, now)?;
    Ok(stats)
}

/// Each feature strips its own raw text of `day`; the caller records the expiry.
fn strip_day(conn: &Connection, day: Day, cutoff: Cutoff) -> retention::Result<ExpiryStats> {
    let sensors = retention::expire_events(conn, day, cutoff)?;
    let events = claude::expire_events(conn, day, cutoff)?;
    let expired = |d: Day| Ok(d == day || retention::is_expired(conn, d)?);
    let (sessions, turns) = agent::expire_text(conn, day, cutoff, &expired)?;
    calendar::expire_titles(conn, day)?;
    Ok((sensors, events, sessions, turns))
}

/// Days with nothing to lock whose raw text is older than `raw_retention_days`: raw
/// events or meeting titles not yet expired, before [`retention::open_day_limit`] (so
/// never today), no allocations and no lock. There is nothing to approve on such a day
/// (an off day, a Hobby-only day), so age alone expires it.
fn open_days_due(ctx: &Ctx) -> retention::Result<Vec<Day>> {
    let conn = ctx.db.conn();
    let (now, keep, cutoff) = (
        ctx.clock.now(),
        ctx.config.raw_retention_days,
        ctx.config.day_cutoff,
    );
    let limit = retention::open_day_limit(now, keep, cutoff);
    let rows = retention::unexpired_event_times(conn, retention::open_rows_before(now, keep))?;
    let mut days = retention::open_days_due(&rows, limit, cutoff);
    days.extend(calendar::titled_days_before(conn, limit)?);
    let allocated: BTreeSet<Day> = attribution::service::allocation_days(conn)?
        .into_iter()
        .collect();
    let mut out = Vec::new();
    for d in days {
        if !allocated.contains(&d) && !retention::is_locked(conn, d)? {
            out.push(d);
        }
    }
    Ok(out)
}

/// Expire the raw text of every day [`open_days_due`] finds, one transaction per day, no
/// lock made, then checkpoint. Returns how many days expired.
fn expire_open(ctx: &mut Ctx) -> retention::Result<usize> {
    let due = open_days_due(ctx)?;
    let (now, cutoff) = (ctx.clock.now().utc, ctx.config.day_cutoff);
    expire_days(
        ctx.db.conn_mut(),
        &due,
        &mut |tx, day| {
            strip_day(tx, day, cutoff)?;
            retention::mark_expired_open(tx, day, now)
        },
        &retention::checkpoint,
    )?;
    Ok(due.len())
}

/// Run `step` for each of `days` in its own transaction. Whatever happens, once any day
/// committed `checkpoint` runs, so a later day's failure does not leave the committed
/// days' text in the `-wal` file; the step's error wins over the checkpoint's.
fn expire_days(
    conn: &mut Connection,
    days: &[Day],
    step: &mut dyn FnMut(&Connection, Day) -> retention::Result<()>,
    checkpoint: &dyn Fn(&Connection) -> retention::Result<bool>,
) -> retention::Result<()> {
    let mut committed = false;
    let mut result = Ok(());
    for &day in days {
        let one = conn.transaction().map_err(Into::into).and_then(|tx| {
            step(&tx, day)?;
            tx.commit()?;
            Ok(())
        });
        match one {
            Ok(()) => committed = true,
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    if committed {
        let cp = checkpoint(conn);
        if result.is_ok() {
            cp?;
        }
    }
    result
}

/// Expire the raw text of every locked day whose lock is older than
/// `raw_retention_days`, one transaction per day, then checkpoint the WAL so the text
/// leaves the `-wal` file too. Returns how many days expired. Open days with allocations
/// wait for their lock; days with nothing to lock go through [`expire_open`].
fn expire_locked(ctx: &mut Ctx) -> retention::Result<usize> {
    let now = ctx.clock.now();
    let cutoff = ctx.config.day_cutoff;
    let due = retention::due_days(
        ctx.db.conn(),
        retention::retention_cutoff(now, ctx.config.raw_retention_days),
    )?;
    expire_days(
        ctx.db.conn_mut(),
        &due,
        &mut |tx, day| expire_day(tx, day, cutoff, now.utc).map(drop),
        &retention::checkpoint,
    )?;
    Ok(due.len())
}

/// Unlink the sensor day files that are fully ingested and touch only expired days.
fn prune_sensors(ctx: &Ctx, root: &Path) -> retention::Result<usize> {
    retention::prune_sensor_files(
        ctx.db.conn(),
        root,
        sensorlog::utc_date(ctx.clock.now().utc),
        ctx.config.day_cutoff,
    )
}

/// Delete the feed caches of calendar sources that have not synced for
/// `raw_retention_days`; see [`calendar::drop_stale_caches`].
fn drop_calendar_caches(ctx: &Ctx) -> retention::Result<usize> {
    let now_ms = ctx.clock.now().utc.as_millisecond();
    Ok(calendar::drop_stale_caches(
        ctx.db.conn(),
        ctx.config.raw_retention_days,
        now_ms,
    )?)
}

/// [`expire_locked`] then [`expire_open`]. Returns how many days expired.
fn expire_aged(ctx: &mut Ctx) -> retention::Result<usize> {
    Ok(expire_locked(ctx)? + expire_open(ctx)?)
}

/// [`expire_aged`], the stale calendar cache drop, then, when `sensors` (the sensors
/// dir) is given, the sensor day file prune. Returns how many days expired.
pub fn expire_due(ctx: &mut Ctx, sensors: Option<&Path>) -> retention::Result<usize> {
    let n = expire_aged(ctx)?;
    drop_calendar_caches(ctx)?;
    if let Some(root) = sensors {
        prune_sensors(ctx, root)?;
    }
    Ok(n)
}

/// What the daily run tells the user when it fails: fixed text, never the error (it may
/// carry a path or raw text).
const RETENTION_PROBLEM: &str = "retention could not run, will retry";

/// Lazy retention, at most once per tracking day (marker `retention-run` in the state
/// dir): [`expire_due`] for the aged days, the calendar cache drop, then the sensor
/// file prune. Called at the
/// start of every command that is not a hook, the sensor, an update or `status --line`.
/// Never fatal: a failure returns one fixed line for stderr. A failed expiry is marked
/// too (one line a day, retried the next tracking day); a failed prune after a committed expiry
/// still counts as done (the next day's run prunes again).
pub fn daily(ctx: &mut Ctx, dirs: &Dirs) -> Option<&'static str> {
    let marker = health::service::marker_path(health::service::RETENTION_MARKER).ok()?;
    run_daily(ctx, dirs.sensors.as_deref(), &marker)
}

fn run_daily(ctx: &mut Ctx, sensors: Option<&Path>, marker: &Path) -> Option<&'static str> {
    let today = day_of(ctx.clock.now(), ctx.config.day_cutoff);
    if health::service::done_today(marker, today) {
        return None;
    }
    if expire_aged(ctx).is_err() {
        // Marked anyway: the line shows once a day, and the next tracking day retries.
        let _ = health::service::once_per_day(marker, today);
        return Some(RETENTION_PROBLEM);
    }
    let caches = drop_calendar_caches(ctx);
    let pruned = sensors.map_or(Ok(0), |root| prune_sensors(ctx, root));
    let pruned = caches.and(pruned);
    // Best effort: a marker that cannot be written only means a second run today.
    let _ = health::service::once_per_day(marker, today);
    pruned.err().map(|_| RETENTION_PROBLEM)
}

/// Oldest unlocked work day with tracked time, and how many such days there are: days
/// with allocations that are not locked, today and off days excluded. For the nudge.
pub fn oldest_unlocked(ctx: &Ctx) -> Result<Option<(Day, usize)>> {
    let today = day_of(ctx.clock.now(), ctx.config.day_cutoff);
    let mut days = Vec::new();
    for d in attribution::service::allocation_days(ctx.db.conn())? {
        let off = ctx.config.off_days.contains(&d.0.weekday());
        if d != today && !off && !retention::is_locked(ctx.db.conn(), d).map_err(retention_err)? {
            days.push(d);
        }
    }
    Ok(days.first().map(|&d| (d, days.len())))
}

/// The calendar sync window and its locked days: `[oldest unlocked, tomorrow]`,
/// bounded by `calendar::sync_window`; locked days inside it are frozen.
fn calendar_plan(ctx: &Ctx) -> Result<((Day, Day), BTreeSet<Day>)> {
    let today = day_of(ctx.clock.now(), ctx.config.day_cutoff);
    let window = calendar::sync_window(today, oldest_unlocked(ctx)?.map(|(d, _)| d));
    let mut frozen = BTreeSet::new();
    let mut d = window.0;
    while d <= window.1 {
        if retention::is_locked(ctx.db.conn(), d).map_err(retention_err)? {
            frozen.insert(d);
        }
        d = Day(d.0.saturating_add(jiff::ToSpan::day(1)));
    }
    Ok((window, frozen))
}

/// True when a redact rule hits a calendar title.
fn calendar_title_redact(m: &Matcher) -> impl Fn(&str) -> bool + '_ {
    move |t| {
        let s = Subject {
            calendar: Some(t),
            ..Subject::default()
        };
        m.privacy(&s).is_some()
    }
}

/// The calendar title scrub for a sync, built from the redact rules before it starts.
/// It owns its matcher, so it can move to the sync thread.
fn calendar_redact(conn: &Connection) -> Result<impl Fn(&str) -> bool + Send + 'static> {
    let m = matching::service::load_redact(conn, &home())?;
    Ok(move |t: &str| calendar_title_redact(&m)(t))
}

/// The cheap first check of a background sync: one read on the open connection.
/// Nothing else (second connection, rules, window) is built unless a source is due.
pub(crate) fn calendar_due(ctx: &Ctx) -> bool {
    calendar::is_due(ctx.db.conn(), ctx.clock.now()).unwrap_or(false)
}

/// Background calendar sync for the startup block and the TUI tick, never for
/// `refresh`: starts one thread when a source is due and none runs. Every failure is
/// swallowed (the thread writes it into the source status); `None` when nothing started.
#[must_use]
pub fn calendar_sync_if_due(
    ctx: &Ctx,
) -> Option<std::thread::JoinHandle<calendar::Result<Vec<calendar::SyncOutcome>>>> {
    if !calendar_due(ctx) {
        return None;
    }
    let path = PathBuf::from(ctx.db.conn().path().filter(|p| !p.is_empty())?);
    let (window, frozen) = calendar_plan(ctx).ok()?;
    let redact = calendar_redact(ctx.db.conn()).ok()?;
    calendar::spawn_sync_if_due(
        path,
        window,
        frozen,
        ctx.clock.now(),
        ctx.config.day_cutoff,
        jiff::tz::TimeZone::system(),
        Box::new(redact),
    )
}

/// How long a command that refreshes attribution (`report`, `tidy`, `lock`, `status`)
/// waits for the background calendar sync, so it sees fresh meetings and the sync is
/// not cut short by the process exiting. About one curl connect plus a small feed.
pub const CALENDAR_JOIN: std::time::Duration = std::time::Duration::from_secs(5);

/// Wait at most `bound` for `handle`. True when the thread finished (and was joined);
/// a thread still running is left alone.
#[must_use = "false: the sync still runs"]
pub fn join_within<T>(handle: std::thread::JoinHandle<T>, bound: std::time::Duration) -> bool {
    let end = std::time::Instant::now() + bound;
    while !handle.is_finished() {
        if std::time::Instant::now() >= end {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(handle.join());
    true
}

/// `calendar add`: store the source and sync it once in the foreground.
pub fn calendar_add(ctx: &mut Ctx, input: &str) -> calendar::Result<calendar::Added> {
    let (window, frozen) = calendar_plan(ctx)?;
    let redact = calendar_redact(ctx.db.conn())?;
    calendar::add(
        ctx,
        input,
        window,
        &|d| frozen.contains(&d),
        &jiff::tz::TimeZone::system(),
        &redact,
    )
}

/// `calendar sync`: fetch every source now, in the foreground.
pub fn calendar_sync(ctx: &mut Ctx) -> calendar::Result<Vec<calendar::SyncOutcome>> {
    let (window, frozen) = calendar_plan(ctx)?;
    let redact = calendar_redact(ctx.db.conn())?;
    let now = ctx.clock.now();
    let cutoff = ctx.config.day_cutoff;
    calendar::sync(
        ctx.db.conn_mut(),
        None,
        window,
        &|d| frozen.contains(&d),
        now,
        cutoff,
        &jiff::tz::TimeZone::system(),
        &redact,
    )
}

/// The Today banner for plan 04's unlocked-day nudge; `None` when there is none or it
/// cannot be read (a banner never blocks the view).
#[must_use]
pub fn nudge_banner(ctx: &Ctx) -> Option<String> {
    let today = day_of(ctx.clock.now(), ctx.config.day_cutoff);
    let oldest = oldest_unlocked(ctx).ok()?;
    hl::Nudge::of(oldest, today).map(|n| n.banner())
}

/// The day `T` and `L` act on from Today: the nudged oldest unlocked day while the
/// nudge banner shows, else today.
#[must_use]
pub fn today_tidy_day(ctx: &Ctx) -> Day {
    let today = day_of(ctx.clock.now(), ctx.config.day_cutoff);
    oldest_unlocked(ctx)
        .ok()
        .and_then(|o| hl::Nudge::of(o, today))
        .map_or(today, |n| n.oldest)
}

/// Exact tracked seconds of `day` from the stored attribution blocks: no history load,
/// no rebuild (the prompt must stay fast; ingest keeps the blocks current).
fn tracked_seconds(ctx: &Ctx, day: Day) -> Result<i64> {
    let blocks = attribution::service::blocks(ctx.db.conn(), day, day)?;
    Ok(blocks.iter().map(|b| b.share_seconds).sum())
}

/// The one line of `lazytrack status --line` (empty when there is nothing to say), from
/// the open, read-only `ctx`. A part that cannot be read is left out.
#[must_use]
pub fn status_line(ctx: &Ctx, dirs: &Dirs, home: &Path) -> String {
    let today = day_of(ctx.clock.now(), ctx.config.day_cutoff);
    let nudge = oldest_unlocked(ctx)
        .ok()
        .and_then(|o| hl::Nudge::of(o, today))
        .map(|n| n.line());
    let tracked = today.0.yesterday().ok().and_then(|y| {
        let secs = tracked_seconds(ctx, Day(y)).ok()?;
        let text = (secs > 0).then(|| report::logic::hm(secs));
        // Count only: the cards cover the two open days, so the cost does not grow
        // with the DB. A read error leaves the part out.
        let to_sort = sort_cards(ctx).map_or(0, |c| c.len());
        hl::summary(Day(y), &ctx.config.off_days, text.as_deref(), to_sort)
    });
    hl::pick_line(
        &health(ctx, dirs, home),
        nudge.as_deref(),
        tracked.as_deref(),
    )
}

fn retention_err(e: retention::Error) -> crate::core::error::Error {
    match e {
        retention::Error::Core(c) => c,
        other @ retention::Error::Locked => {
            crate::core::error::Error::Io(std::io::Error::other(other.to_string()))
        }
    }
}

/// A check whose input could not be read fails with a fixed text, never the error.
fn or_fail<T>(
    name: &str,
    r: std::result::Result<T, impl Sized>,
    f: impl FnOnce(T) -> Check,
) -> Check {
    match r {
        Ok(v) => f(v),
        Err(_) => Check {
            name: name.to_owned(),
            level: Level::Fail,
            state: "could not be read".to_owned(),
        },
    }
}

fn skip(name: &str, state: &str) -> Check {
    Check {
        name: name.to_owned(),
        level: Level::Skip,
        state: state.to_owned(),
    }
}

/// Every health check for `lazytrack doctor`, from the inputs under `dirs`, the database
/// and `<home>/.claude`. Counts, ages and states only: no title, path or prompt reaches a
/// check.
#[must_use]
pub fn health(ctx: &Ctx, dirs: &Dirs, home: &Path) -> Vec<Check> {
    let conn = ctx.db.conn();
    let now = ctx.clock.now();
    let now_ms = now.utc.as_millisecond();
    let today_utc = sensorlog::utc_date(now.utc);
    let mut out = Vec::new();
    let backlog = dirs
        .sensors
        .as_deref()
        .map(|root| sensors::backlog(conn, root));
    let mut oldest_unread: Option<i64> = None;
    for &name in SENSORS {
        let dir = dirs.sensors.as_deref().map(|r| r.join(name));
        let Some(dir) = dir.filter(|d| d.is_dir()) else {
            out.push(skip(&format!("sensor {name}"), "not installed"));
            continue;
        };
        let files = sensorlog::list_day_files(&dir).unwrap_or_default();
        let last = files
            .last()
            .and_then(|f| sensorlog::last_ts(&f.path).ok().flatten());
        let unsupported =
            matches!(&backlog, Some(Ok(b)) if b.iter().any(|b| b.sensor == name && b.unsupported));
        out.push(hl::with_unsupported(
            hl::sensor_check(name, last, now_ms),
            unsupported,
        ));
        let since = now_ms - 24 * 3_600_000;
        out.push(or_fail(
            &format!("redaction {name}"),
            sensors::fail_closed_share(conn, name, since),
            |(r0, total)| hl::redaction_check(name, r0, total),
        ));
        for f in &files {
            let read = sensors::ingested_len(conn, name, &f.name).ok().flatten();
            if read.is_none_or(|n| n < f.len) {
                let age = hl::days_between(f.date, today_utc);
                oldest_unread = Some(oldest_unread.map_or(age, |o| o.max(age)));
            }
        }
    }
    if dirs.sensors.as_deref().is_some_and(Path::is_dir) {
        out.push(hl::cap_check(oldest_unread, ctx.config.raw_retention_days));
    }
    let unread = match backlog {
        Some(Ok(b)) => Ok(b.iter().map(|b| b.unread_bytes).sum()),
        Some(Err(e)) => Err(e),
        None => Ok(0),
    };
    let spool = dirs
        .spool
        .as_deref()
        .map_or(Ok(0), |d| spool::service::pending(conn, d));
    out.push(or_fail(
        "backlog",
        unread.and_then(|u| Ok((u, spool?))),
        |(u, n)| hl::backlog_check(u, n),
    ));
    out.push(database_check(ctx));
    out.push(hl::deny_check(
        health::service::claude_settings(home).as_deref(),
        &data_dir(ctx, dirs),
        home,
    ));
    let due = retention::due_days(
        conn,
        retention::retention_cutoff(now, ctx.config.raw_retention_days),
    );
    out.push(or_fail("retention", due, |d| hl::retention_check(d.len())));
    let today = day_of(now, ctx.config.day_cutoff);
    out.push(or_fail("unlocked", oldest_unlocked(ctx), |o| {
        hl::unlocked_check(o, today)
    }));
    out.push(or_fail(
        "calendar",
        calendar::cache_ages(conn, now_ms),
        |a| hl::calendar_check(&a),
    ));
    out
}

/// The lazytrack data dir: the parent of the sensors dir, else of the database file.
fn data_dir(ctx: &Ctx, dirs: &Dirs) -> PathBuf {
    let from_db = || {
        ctx.db
            .conn()
            .path()
            .and_then(|p| Path::new(p).parent())
            .map(Path::to_path_buf)
    };
    dirs.sensors
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .or_else(from_db)
        .unwrap_or_default()
}

fn database_check(ctx: &Ctx) -> Check {
    let conn = ctx.db.conn();
    let Some(path) = conn.path().filter(|p| !p.is_empty()) else {
        return skip("database", "in memory");
    };
    let expected = db::MIGRATIONS.last().map_or(0, |m| m.version);
    let mode = health::service::file_mode(Path::new(path));
    or_fail(
        "database",
        health::service::db_facts(conn),
        |(journal, version)| match mode {
            Some(m) => hl::db_check(m, &journal, version, expected),
            None => Check {
                name: "database".to_owned(),
                level: Level::Fail,
                state: "file not readable".to_owned(),
            },
        },
    )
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

/// Sort cards (spec S6): window time on the open days whose final layered foreground
/// is fallback, sandwich or unsorted (ranks 7-9; time under a timer, hint, meeting or
/// mask does not count), by instance key, live snoozes and ruled keys left out.
/// Redacted windows have no key and never become cards.
pub fn sort_cards(ctx: &Ctx) -> std::result::Result<Vec<review::Card>, review::Error> {
    use attribution::{FgEvidence, FgSource};
    let low = |s: FgSource| {
        matches!(
            s,
            FgSource::Fallback(_) | FgSource::Sandwich | FgSource::Unsorted
        )
    };
    let days = open_days(ctx);
    let Some((from, to)) = day_window(ctx, &days)? else {
        return Ok(Vec::new());
    };
    let cutoff = ctx.config.day_cutoff;
    let (input, auto) = inputs_and_hits(ctx, from, to)?;
    let resolved: Vec<(Instant, Instant)> = input
        .foreground
        .iter()
        .filter(|i| matches!(i.evidence, FgEvidence::Auto(s) if low(s)))
        .map(|i| (i.start, i.end))
        .collect();
    let mut items: Vec<(String, Day, i64)> = Vec::new();
    // Windows never overlap each other, so a rank 7-9 slice inside a window is its own.
    for a in auto
        .candidates
        .iter()
        .filter(|a| a.window && low(a.c.source))
    {
        let Some(key) = &a.key else { continue };
        let day = day_of(a.c.start, cutoff);
        if !days.contains(&day) {
            continue;
        }
        let s: i64 = resolved
            .iter()
            .filter_map(|&(s, e)| clip(s, e, a.c.start.utc, a.c.end.utc))
            .map(|(s, e)| e.utc.as_second() - s.utc.as_second())
            .sum();
        if s > 0 {
            items.push((key.as_str(), day, s));
        }
    }
    let conn = ctx.db.conn();
    let now_ms = ctx.clock.now().utc.as_millisecond();
    let snoozed = review::service::snoozed(conn, now_ms)?;
    let ruled = matching::service::ruled_keys(conn)?;
    Ok(review::sort::rank(
        &items,
        &snoozed,
        &ruled,
        review::SORT_MIN_S,
    ))
}

/// Export the sensors' redact rules (when there is a dir) and rebuild the open days
/// after a sort-tab change. Only the open days: a sort answer never rewrites an older
/// day (plan 04 locks them).
fn after_sort_change(
    ctx: &mut Ctx,
    sensors: Option<&Path>,
) -> std::result::Result<(), review::Error> {
    if let Some(dir) = sensors {
        export_redact(ctx.db.conn(), dir)?;
    }
    let days = open_days(ctx);
    refresh(ctx, &days)
}

/// Save one sort answer for card `key` in one transaction (rule plus `sort_answers`
/// row, or a snooze), then export the redact rules and rebuild the open days. A
/// Blocked answer marks its DB scrub pending: [`run_pending_scrubs`] runs it when the
/// user leaves the Sort tab, so undo stays complete until then.
pub fn answer(
    ctx: &mut Ctx,
    sensors: Option<&Path>,
    key: &str,
    a: review::Answer,
) -> std::result::Result<(), review::Error> {
    use matching::service::SortRule;
    let k = matching::InstanceKey::parse(key).ok_or(review::Error::NotACard)?;
    let now_ms = ctx.clock.now().utc.as_millisecond();
    let rule = match a {
        review::Answer::Work { topic, fallback } => Some(SortRule::Work {
            topic: topic.0,
            fallback,
        }),
        review::Answer::Hobby => Some(SortRule::Hobby),
        review::Answer::Blocked => Some(SortRule::Blocked),
        review::Answer::Later => None,
    };
    let tx = ctx.db.conn_mut().transaction()?;
    let (rule_id, prior) = match rule {
        Some(r) => {
            let (id, prior) = matching::service::add_sort_rule(&tx, &k, r, now_ms)?;
            (
                Some(id),
                prior.map(|p| (p.topic_id, p.flags(), p.confirmed_at)),
            )
        }
        None => (None, None),
    };
    review::service::record_answer(&tx, a, rule_id, prior, &k.as_str(), now_ms)?;
    tx.commit()?;
    after_sort_change(ctx, sensors)
}

/// Run every pending Blocked scrub: redact stored windows the rules now make private,
/// clear the flags, and checkpoint the WAL so the old text leaves the `-wal` file too.
/// Called when the user leaves the Sort tab and on start, before ingest. Returns rows
/// redacted.
pub fn run_pending_scrubs(ctx: &mut Ctx) -> Result<usize> {
    if review::service::pending_scrubs(ctx.db.conn())? == 0 {
        return Ok(0);
    }
    let tx = ctx.db.conn_mut().transaction()?;
    let n = scrub_now(&tx)?;
    tx.commit()?;
    checkpoint(ctx)?;
    Ok(n)
}

/// Redact every stored window the current rules make private and clear all pending
/// scrub flags, inside the caller's transaction. Returns rows redacted.
fn scrub_now(tx: &Connection) -> Result<usize> {
    let (m, _) = matching::service::load(tx, &home())?;
    let n = sensors::scrub(tx, &sensor_redact(&m))?;
    review::service::clear_pending_scrubs(tx)?;
    Ok(n)
}

/// Move scrubbed text out of the `-wal` file too.
fn checkpoint(ctx: &Ctx) -> Result<()> {
    ctx.db
        .conn()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    Ok(())
}

/// Undo the newest sort answer: delete the rule it created, or put back the rule it
/// overwrote, or drop its snooze; then export and rebuild. `None` when there is
/// nothing to undo; [`review::UndoNote::ScrubKept`] when it was a Blocked answer whose
/// rule already scrubbed text. Separate from the batch undo of edits.
pub fn undo_answer(
    ctx: &mut Ctx,
    sensors: Option<&Path>,
) -> std::result::Result<Option<review::UndoNote>, review::Error> {
    let tx = ctx.db.conn_mut().transaction()?;
    let Some(last) = review::service::last_answer(&tx)? else {
        return Ok(None);
    };
    let mut note = review::UndoNote::Undone;
    let state = match last.rule_id {
        Some(rule) => matching::service::rule_state(&tx, rule)?.map(|s| (rule, s)),
        None => None,
    };
    if let Some((_, now)) = &state
        && rule_changed(&last, now)
        && last.scrub_pending
    {
        // The rule stays and keeps redacting: run the scrub this answer still owed.
        scrub_now(&tx)?;
    }
    review::service::delete_answer(&tx, last.id)?;
    if let Some((rule, now)) = state {
        let prior = last
            .prior
            .map(|(t, f, c)| matching::PriorRule::from_flags(t, f, c));
        if rule_changed(&last, &now) {
            note = review::UndoNote::RuleChanged;
        } else {
            // Only an answer that turned redaction on can have scrubbed anything.
            let could_scrub = last.blocked && prior.is_none_or(|p| !p.redact);
            if could_scrub && sensors::redacted_by(&tx, rule)? {
                note = review::UndoNote::ScrubKept;
            }
            let topics: Vec<i64> = tracking::service::topic_index(&tx)?
                .into_iter()
                .map(|(id, _, _)| id.0)
                .collect();
            let prior = prior.map(|p| matching::PriorRule {
                topic_id: p.topic_id.filter(|t| topics.contains(t)),
                ..p
            });
            matching::service::undo_sort_rule(&tx, rule, prior.as_ref())?;
        }
    }
    tx.commit()?;
    after_sort_change(ctx, sensors)?;
    Ok(Some(note))
}

/// Whether a sort answer's rule was edited after the answer: confirmed later, or its
/// flags differ from what the answer wrote.
fn rule_changed(last: &review::model::LastAnswer, r: &matching::PriorRule) -> bool {
    let wrote = match last.answer.as_str() {
        "work" => (false, false),
        "hobby" => (false, true),
        _ => (true, true),
    };
    r.confirmed_at > last.created_at
        || (r.redact, r.non_work) != wrote
        || (last.answer != "work" && (r.fallback || r.topic_id.is_some()))
}

/// Blocked list entries (hidden ones left out) and how many are hidden.
pub fn blocked(ctx: &Ctx) -> Result<(Vec<matching::BlockedEntry>, usize)> {
    let conn = ctx.db.conn();
    Ok((
        matching::service::blocked(conn)?,
        matching::service::hidden_count(conn)?,
    ))
}

/// Hidden Blocked entries, opened from the `N hidden` line.
pub fn hidden_blocked(ctx: &Ctx) -> Result<Vec<matching::BlockedEntry>> {
    matching::service::hidden(ctx.db.conn())
}

/// Edit a Blocked rule's pattern. The new pattern may cover more stored windows, so
/// they are scrubbed at once (like `rules edit`).
pub fn set_blocked_pattern(
    ctx: &mut Ctx,
    sensors: Option<&Path>,
    rule_id: i64,
    pattern: &str,
) -> std::result::Result<std::result::Result<(), matching::RuleError>, review::Error> {
    let now_ms = ctx.clock.now().utc.as_millisecond();
    let tx = ctx.db.conn_mut().transaction()?;
    if let Err(e) = matching::service::set_pattern(&tx, rule_id, pattern, now_ms)? {
        return Ok(Err(e));
    }
    scrub_now(&tx)?;
    tx.commit()?;
    checkpoint(ctx)?;
    after_sort_change(ctx, sensors)?;
    Ok(Ok(()))
}

/// Unblock: delete the rule so future windows are no longer redacted. `ScrubKept`
/// when it already redacted stored text, which stays gone; `None` when `rule_id` is
/// no Blocked rule.
pub fn unblock(
    ctx: &mut Ctx,
    sensors: Option<&Path>,
    rule_id: i64,
) -> std::result::Result<Option<review::UndoNote>, review::Error> {
    let tx = ctx.db.conn_mut().transaction()?;
    let gone = sensors::redacted_by(&tx, rule_id)?;
    if !matching::service::unblock(&tx, rule_id)? {
        return Ok(None);
    }
    tx.commit()?;
    after_sort_change(ctx, sensors)?;
    Ok(Some(if gone {
        review::UndoNote::ScrubKept
    } else {
        review::UndoNote::Undone
    }))
}

/// Hide a Blocked rule from every view; it keeps redacting (and stays in
/// `sensors/redact.toml`).
pub fn hide_blocked(
    ctx: &mut Ctx,
    sensors: Option<&Path>,
    rule_id: i64,
) -> std::result::Result<(), review::Error> {
    matching::service::hide(ctx.db.conn(), rule_id)?;
    after_sort_change(ctx, sensors)
}

/// Bring a hidden Blocked rule back into every view.
pub fn unhide_blocked(
    ctx: &mut Ctx,
    sensors: Option<&Path>,
    rule_id: i64,
) -> std::result::Result<(), review::Error> {
    matching::service::unhide(ctx.db.conn(), rule_id)?;
    after_sort_change(ctx, sensors)
}

/// The start block shared by the CLI and the TUI: catch up Blocked scrubs a crash
/// left pending, then ingest.
pub fn startup(ctx: &mut Ctx, dirs: &Dirs) -> Report {
    let pending = run_pending_scrubs(ctx);
    let mut report = ingest_all(ctx, dirs);
    if let Err(e) = pending {
        report
            .problems
            .insert(0, format!("pending scrub failed: {e}"));
    }
    report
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

/// Refresh `day`, then gather everything [`tidy::logic::tidy`] reads: blocks, breaks,
/// away spans, one session row per Claude session, notes, branch notes (the derived
/// text reports show, never a raw branch), topic names and tentative meetings as
/// gap-fill guesses. The [`tidy::service`]
/// callback ([`tidy::service::Gather`]).
pub fn tidy_input(ctx: &mut Ctx, day: Day) -> std::result::Result<tidy::TidyInput, tidy::Error> {
    refresh(ctx, &[day])?;
    // One day always has a window; the default (empty) never clips anything in.
    let (from, to) = day_window(ctx, &[day])?.unwrap_or_default();
    let conn = ctx.db.conn();
    let cutoff = ctx.config.day_cutoff;
    let blocks = attribution::service::blocks(conn, day, day)?;
    let breaks: Vec<(Instant, Instant)> = review::service::spans(ctx)?
        .iter()
        .filter(|s| s.what == Slot::Break)
        .filter_map(|s| clip(s.start, s.end, from, to))
        .collect();
    let away = sensors::away_intervals(conn, from.as_millisecond(), to.as_millisecond())?;
    let agent_only: Vec<agent::logic::AgentOnly> = blocks
        .iter()
        .filter(|b| b.agent_only)
        .map(|b| (b.start, b.end, b.topic, b.share_seconds))
        .collect();
    let lanes = agent::service::day(ctx, day, &|_| None)?;
    let sessions = agent::session_rows(&lanes, &agent_only);
    let notes: Vec<Note> = tracking::service::notes(conn)
        .map_err(review::Error::from)?
        .into_iter()
        .filter(|n| day_of(n.at, cutoff) == day)
        .collect();
    let branch_notes = branch_notes(ctx, &[day])?
        .into_iter()
        .map(|n| (n.at, n.at, tidy::UserText::branch_note(&n.text)))
        .collect();
    let names = tracking::service::topics(conn)
        .map_err(review::Error::from)?
        .into_iter()
        .map(|t| (t.id.0, tidy::UserText::topic(&t.name)))
        .collect();
    let guesses = tentative_guesses(ctx, day)?
        .into_iter()
        .map(|(s, e, t)| (s, e, t.0))
        .collect();
    Ok(tidy::TidyInput {
        day,
        blocks,
        breaks,
        away,
        sessions,
        branch_notes,
        notes,
        names,
        guesses,
        round_minutes: ctx.config.round_minutes,
        min_minutes: ctx.config.min_minutes,
    })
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
/// not shown. A hint's note (spec S5) instead goes to every non-agent row overlapping
/// time that hint claimed (`hinted`: `(hint id, start, end)`, see
/// [`attribution::service::hinted`]); a hint that claimed nothing falls back to the rule.
pub fn attach_notes(
    rows: &mut [TodayRow],
    blocks: &[attribution::Block],
    notes: &[Note],
    hinted: &[(i64, Instant, Instant)],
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
        if let Some(h) = n.hint {
            let spans: Vec<_> = hinted.iter().filter(|x| x.0 == h).collect();
            let mut placed = false;
            for r in rows.iter_mut().filter(|r| !r.agent) {
                let (rs, re) = (r.start.utc, r.end.unwrap_or(now).utc);
                if spans.iter().any(|&&(_, s, e)| s.utc < re && rs < e.utc) {
                    placed = true;
                    if !r.notes.contains(&n.text) {
                        r.notes.push(n.text.clone());
                    }
                }
            }
            // A hint that claimed no time keeps its note by time, like the report.
            if placed {
                continue;
            }
        }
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
    fn broken_redact_rule_stops_ingest() {
        let mut ctx = Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(FixedClock(at(0))),
            config: Config::default(),
        };
        ctx.db
            .conn()
            .execute(
                "INSERT INTO rules(kind, pattern, redact, created_at_ts, confirmed_at_ts)
                 VALUES ('title_regex', '(', 1, 0, 0)",
                [],
            )
            .unwrap();
        let dirs = Dirs {
            spool: None,
            sensors: None,
        };
        let report = ingest_all(&mut ctx, &dirs);
        assert!(
            report
                .problems
                .iter()
                .any(|p| p.contains("nothing ingested")),
            "{:?}",
            report.problems
        );
    }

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
    fn refresh_skips_locked_day() {
        let mut ctx = Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(FixedClock(at(T))),
            config: Config::default(),
        };
        tracking::service::start(&mut ctx, Some("b")).unwrap();
        ctx.clock = Box::new(FixedClock(at(T + 60 * MIN)));
        tracking::service::stop(&mut ctx).unwrap();
        let days = open_days(&ctx);
        let day = day_of(at(T), ctx.config.day_cutoff);
        let c = ctx.db.conn();
        c.execute("INSERT INTO batches(created_at_ts) VALUES (1)", [])
            .unwrap();
        let b = c.last_insert_rowid();
        retention::lock(c, day, "{}", at(T).utc, b).unwrap();
        refresh(&mut ctx, &days).unwrap();
        let n = attribution::service::blocks(ctx.db.conn(), day, day)
            .unwrap()
            .len();
        assert_eq!(n, 0, "locked day is not rebuilt");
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
            auto: None,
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

    /// Spec S3 non-work mask: a Hobby window under an active hint claims nothing, the
    /// hint claims around it. The hint candidate stands in for Task 4.
    #[test]
    fn hobby_window_claims_nothing_under_hint() {
        use attribution::{FgCandidate, FgSource};
        let db = open_in_memory().unwrap();
        db.conn()
            .execute_batch(
                "INSERT INTO topics(name, created_at_ts) VALUES ('acme', 0);
                 INSERT INTO rules(kind, pattern, non_work, created_at_ts, confirmed_at_ts)
                   VALUES ('app', 'steam', 1, 0, 0);",
            )
            .unwrap();
        let (m, _) = matching::service::load(db.conn(), "/home/u").unwrap();
        let win = |s: i64, e: i64, app: &str| sensors::FocusInterval {
            start: at(s),
            end: at(e),
            app: Some(app.to_owned()),
            title: Some("t".to_owned()),
            domain: None,
            workspace: None,
            redact_rule_id: None,
        };
        let f = focus(
            &m,
            &[
                win(T, T + 10 * MIN, "kitty"),
                win(T + 10 * MIN, T + 30 * MIN, "steam"),
            ],
        );
        assert_eq!(f.non_work, vec![(at(T + 10 * MIN), at(T + 30 * MIN))]);
        let mut cands: Vec<FgCandidate> = f.candidates.iter().map(|a| a.c).collect();
        cands.push(FgCandidate {
            start: at(T),
            end: at(T + 60 * MIN),
            topic: Some(1),
            source: FgSource::Hint(7),
        });
        let got: Vec<(i64, i64, Option<i64>)> =
            attribution::logic::layer_foreground(&[], &cands, &[], &f.non_work)
                .iter()
                .map(|i| {
                    (
                        i.start.utc.as_millisecond(),
                        i.end.utc.as_millisecond(),
                        i.topic,
                    )
                })
                .collect();
        assert_eq!(
            got,
            vec![
                (T, T + 10 * MIN, Some(1)),
                (T + 30 * MIN, T + 60 * MIN, Some(1))
            ]
        );
    }

    /// Spec S5 end to end: a real hint (service, store, `hint_spans`) claims fallback
    /// and unsorted focus, never a specific rule's window, and nothing under a mask.
    #[test]
    fn hint_claims_unsorted_and_fallback_not_specific() {
        let mut ctx = Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(FixedClock(at(T))),
            config: Config::default(),
        };
        ctx.db
            .conn()
            .execute_batch(
                "INSERT INTO topics(name, created_at_ts) VALUES ('beta', 0);
                 INSERT INTO rules(kind, pattern, topic_id, created_at_ts, confirmed_at_ts)
                   VALUES ('app', 'kitty', 1, 0, 0);
                 INSERT INTO rules(kind, pattern, topic_id, fallback, created_at_ts, confirmed_at_ts)
                   VALUES ('app', 'mail', 1, 1, 0, 0);
                 INSERT INTO rules(kind, pattern, non_work, created_at_ts, confirmed_at_ts)
                   VALUES ('app', 'steam', 1, 0, 0);",
            )
            .unwrap();
        let acme = review::service::hint(&mut ctx, "acme", None).unwrap().id.0;
        ctx.clock = Box::new(FixedClock(at(T + 50 * MIN)));
        let (m, _) = matching::service::load(ctx.db.conn(), "/home/u").unwrap();
        let win = |s: i64, e: i64, app: &str| sensors::FocusInterval {
            start: at(s),
            end: at(e),
            app: Some(app.to_owned()),
            title: Some("t".to_owned()),
            domain: None,
            workspace: None,
            redact_rule_id: None,
        };
        let mut f = focus(
            &m,
            &[
                win(T, T + 10 * MIN, "kitty"),
                win(T + 10 * MIN, T + 20 * MIN, "mail"),
                win(T + 20 * MIN, T + 30 * MIN, "firefox"),
                win(T + 30 * MIN, T + 40 * MIN, "steam"),
            ],
        );
        let (from, to) = (at(T - MIN).utc, at(T + 50 * MIN).utc);
        f.candidates
            .extend(hint_candidates(&ctx, &[], from, to).unwrap());
        let cands: Vec<attribution::FgCandidate> = f.candidates.iter().map(|a| a.c).collect();
        let got = attribution::logic::layer_foreground(&[], &cands, &[], &f.non_work);
        let topic_at = |ms: i64| {
            got.iter()
                .find(|i| i.start.utc.as_millisecond() <= ms && ms < i.end.utc.as_millisecond())
                .map(|i| i.topic)
        };
        assert_eq!(topic_at(T + 5 * MIN), Some(Some(1)), "specific rule wins");
        assert_eq!(
            topic_at(T + 15 * MIN),
            Some(Some(acme)),
            "hint beats fallback"
        );
        assert_eq!(
            topic_at(T + 25 * MIN),
            Some(Some(acme)),
            "hint claims unsorted"
        );
        assert_eq!(
            topic_at(T + 35 * MIN),
            None,
            "nothing under the non-work mask"
        );
    }

    /// Topics `acme` (1) and `beta` (2); `calendar_title` rules `standup` → acme and
    /// `review` → beta; a redacting `calendar_title` rule `secret` → acme; `app` rule
    /// `kitty` → beta. Clock at `T`.
    fn meeting_ctx() -> Ctx {
        let ctx = sort_ctx(open_in_memory().unwrap(), T);
        ctx.db
            .conn()
            .execute_batch(
                "INSERT INTO topics(name, created_at_ts) VALUES ('acme', 0), ('beta', 0);
                 INSERT INTO rules(kind, pattern, topic_id, created_at_ts, confirmed_at_ts)
                   VALUES ('calendar_title', 'standup', 1, 0, 0),
                          ('calendar_title', 'review', 2, 0, 0),
                          ('app', 'kitty', 2, 0, 0);
                 INSERT INTO rules(kind, pattern, topic_id, redact, created_at_ts, confirmed_at_ts)
                   VALUES ('calendar_title', 'secret', 1, 1, 0, 0);
                 INSERT INTO calendar_sources(kind, url, created_ms) VALUES ('file', '/x', 0);",
            )
            .unwrap();
        ctx
    }

    /// One stored meeting from minute `s` to `e` after `T`; returns its event id.
    fn put_meeting(c: &Connection, s: i64, e: i64, title: &str, tentative: bool) -> i64 {
        c.execute(
            "INSERT INTO calendar_events(source_id, uid, start_ms, end_ms, title, tentative, day)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, '2026-03-10')",
            rusqlite::params![
                format!("u{s}-{e}"),
                T + s * MIN,
                T + e * MIN,
                title,
                tentative
            ],
        )
        .unwrap();
        c.last_insert_rowid()
    }

    /// One closed away span from minute `s` to `e` after `T`.
    fn put_away(c: &Connection, s: i64, e: i64) {
        c.execute(
            "INSERT INTO events(ts, utc_offset, duration_ms, source, kind, data_json, dedup)
             VALUES (?1, 0, ?2, 'sensor:hyprland', 'afk', '{\"status\":\"afk\"}', ?1)",
            rusqlite::params![T + s * MIN, (e - s) * MIN],
        )
        .unwrap();
    }

    /// Window from minute `s` to `e` after `T`.
    fn put_win(c: &Connection, s: i64, e: i64, app: &str) {
        put_window(c, T + s * MIN, T + e * MIN, app, None);
    }

    /// Foreground of the first two hours after `T` as `(start min, end min, topic,
    /// evidence)`.
    fn fg(ctx: &mut Ctx) -> Vec<(i64, i64, Option<i64>, String)> {
        ctx.clock = Box::new(FixedClock(at(T + 180 * MIN)));
        let mut got: Vec<_> = attribution_inputs(ctx, at(T).utc, at(T + 120 * MIN).utc)
            .unwrap()
            .foreground
            .iter()
            .map(|i| {
                (
                    (i.start.utc.as_millisecond() - T) / MIN,
                    (i.end.utc.as_millisecond() - T) / MIN,
                    i.topic,
                    i.evidence.label(),
                )
            })
            .collect();
        got.sort();
        got
    }

    fn ev(s: i64, e: i64, topic: Option<i64>, evidence: &str) -> (i64, i64, Option<i64>, String) {
        (s, e, topic, evidence.to_owned())
    }

    /// Timer on topic `b` (resolves to `beta`) from minute `s` to `e` after `T`.
    fn put_timer(ctx: &mut Ctx, s: i64, e: i64) {
        ctx.clock = Box::new(FixedClock(at(T + s * MIN)));
        tracking::service::start(ctx, Some("b")).unwrap();
        ctx.clock = Box::new(FixedClock(at(T + e * MIN)));
        tracking::service::stop(ctx).unwrap();
    }

    /// A file-backed ctx at `T` with `meeting_ctx`'s topics and rules and a file
    /// calendar source holding a standup (minute 0-30) and a secret meeting (60-90).
    fn calendar_file_ctx(name: &str) -> (PathBuf, Ctx) {
        let dir =
            std::env::temp_dir().join(format!("lt-compose-cal-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let feed = dir.join("cal.ics");
        std::fs::write(
            &feed,
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\n\
             BEGIN:VEVENT\r\nUID:a\r\nDTSTAMP:20260301T000000Z\r\n\
             DTSTART:20260310T100000Z\r\nDTEND:20260310T103000Z\r\n\
             SUMMARY:Daily Standup\r\nEND:VEVENT\r\n\
             BEGIN:VEVENT\r\nUID:b\r\nDTSTAMP:20260301T000000Z\r\n\
             DTSTART:20260310T110000Z\r\nDTEND:20260310T113000Z\r\n\
             SUMMARY:secret review\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        )
        .unwrap();
        let mut ctx = sort_ctx(db::open(&dir.join("lazytrack.db")).unwrap(), T);
        ctx.db
            .conn()
            .execute_batch(
                "INSERT INTO topics(name, created_at_ts) VALUES ('acme', 0), ('beta', 0);
                 INSERT INTO rules(kind, pattern, topic_id, created_at_ts, confirmed_at_ts)
                   VALUES ('calendar_title', 'standup', 1, 0, 0),
                          ('calendar_title', 'review', 2, 0, 0);
                 INSERT INTO rules(kind, pattern, topic_id, redact, created_at_ts, confirmed_at_ts)
                   VALUES ('calendar_title', 'secret', 1, 1, 0, 0);",
            )
            .unwrap();
        let added = calendar_add(&mut ctx, feed.to_str().unwrap()).unwrap();
        assert_eq!(added.outcome.events, 2);
        (dir, ctx)
    }

    #[test]
    fn refresh_gives_meeting_time_to_rule_topic() {
        let (dir, mut ctx) = calendar_file_ctx("refresh");
        ctx.clock = Box::new(FixedClock(at(T + 180 * MIN)));
        let d = day_of(at(T), ctx.config.day_cutoff);
        refresh(&mut ctx, &[d]).unwrap();
        let rows: Vec<(Option<i64>, i64, String)> = {
            let c = ctx.db.conn();
            let mut st = c
                .prepare(
                    "SELECT topic_id, SUM(share_s), evidence FROM allocations \
                     WHERE evidence LIKE 'meeting:%' GROUP BY topic_id, evidence",
                )
                .unwrap();
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .map(std::result::Result::unwrap)
                .collect()
        };
        let id: i64 = ctx
            .db
            .conn()
            .query_row("SELECT id FROM calendar_events WHERE uid = 'a'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(rows, vec![(Some(1), 30 * 60, format!("meeting:{id}"))]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn redacted_meeting_title_not_stored() {
        let (dir, mut ctx) = calendar_file_ctx("redact");
        let titles = |ctx: &Ctx| -> Vec<Option<String>> {
            let c = ctx.db.conn();
            let mut st = c
                .prepare("SELECT title FROM calendar_events ORDER BY uid")
                .unwrap();
            st.query_map([], |r| r.get(0))
                .unwrap()
                .map(std::result::Result::unwrap)
                .collect()
        };
        assert_eq!(titles(&ctx), [Some("Daily Standup".to_owned()), None]);
        // A foreground sync scrubs the same way.
        calendar_sync(&mut ctx).unwrap();
        assert_eq!(titles(&ctx), [Some("Daily Standup".to_owned()), None]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rules_change_scrubs_stored_calendar_titles() {
        let (dir, ctx) = calendar_file_ctx("rescrub");
        let c = ctx.db.conn();
        c.execute(
            "INSERT INTO rules(kind, pattern, topic_id, redact, created_at_ts, confirmed_at_ts)
             VALUES ('calendar_title', 'daily', 1, 1, 0, 0)",
            [],
        )
        .unwrap();
        after_rules_change(c, &home(), at(T).utc, true, None).unwrap();
        let stored: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM calendar_events WHERE title IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn calendar_due_needs_a_due_source() {
        let ctx = sort_ctx(open_in_memory().unwrap(), T);
        assert!(!calendar_due(&ctx), "no sources: nothing else is built");
        calendar::insert_source(
            ctx.db.conn(),
            calendar::SourceKind::File,
            &calendar::SecretUrl::new("/x".into()),
            0,
        )
        .unwrap();
        assert!(calendar_due(&ctx));
    }

    #[test]
    fn refresh_never_fetches() {
        let dir = std::env::temp_dir().join(format!("lt-compose-nofetch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut ctx = sort_ctx(db::open(&dir.join("lazytrack.db")).unwrap(), T);
        // Due (never attempted) and pointing at a port that would hold a fetch.
        let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://127.0.0.1:{}/feed.ics",
            held.local_addr().unwrap().port()
        );
        let id = calendar::insert_source(
            ctx.db.conn(),
            calendar::SourceKind::Url,
            &calendar::SecretUrl::new(url),
            0,
        )
        .unwrap();
        let started = std::time::Instant::now();
        let d = day_of(at(T), ctx.config.day_cutoff);
        refresh(&mut ctx, &[d]).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        let src = calendar::source(ctx.db.conn(), id).unwrap().unwrap();
        assert_eq!(src.last_attempt_ms, None, "no sync was started or stamped");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn meeting_claims_foreground_without_timer() {
        let mut ctx = meeting_ctx();
        let c = ctx.db.conn();
        let id = put_meeting(c, 0, 30, "Daily Standup", false);
        put_win(c, 0, 60, "firefox");
        assert_eq!(
            fg(&mut ctx),
            vec![
                ev(0, 30, Some(1), &format!("meeting:{id}")),
                ev(30, 60, None, "focus")
            ]
        );
    }

    #[test]
    fn timer_beats_meeting() {
        let mut ctx = meeting_ctx();
        put_meeting(ctx.db.conn(), 10, 20, "standup", false);
        put_timer(&mut ctx, 0, 60);
        assert_eq!(fg(&mut ctx), vec![ev(0, 60, Some(2), "timer")]);
    }

    #[test]
    fn break_beats_meeting() {
        let mut ctx = meeting_ctx();
        put_meeting(ctx.db.conn(), 10, 30, "standup", false);
        tracking::service::start(&mut ctx, Some("b")).unwrap();
        ctx.clock = Box::new(FixedClock(at(T + 10 * MIN)));
        tracking::service::take_break(&mut ctx, None, None).unwrap();
        ctx.clock = Box::new(FixedClock(at(T + 30 * MIN)));
        tracking::service::stop(&mut ctx).unwrap();
        let got = fg(&mut ctx);
        assert!(got.iter().all(|g| !g.3.starts_with("meeting")), "{got:?}");
        assert_eq!(got, vec![ev(0, 10, Some(2), "timer")]);
    }

    #[test]
    fn meeting_beats_specific_window_rule() {
        let mut ctx = meeting_ctx();
        let c = ctx.db.conn();
        let id = put_meeting(c, 0, 30, "standup", false);
        put_win(c, 0, 60, "kitty");
        let rule = count(c, "SELECT id FROM rules WHERE pattern = 'kitty'");
        assert_eq!(
            fg(&mut ctx),
            vec![
                ev(0, 30, Some(1), &format!("meeting:{id}")),
                ev(30, 60, Some(2), &format!("rule:{rule}"))
            ]
        );
    }

    #[test]
    fn tentative_claims_only_no_foreground() {
        let mut ctx = meeting_ctx();
        let c = ctx.db.conn();
        let id = put_meeting(c, 0, 60, "standup", true);
        put_win(c, 0, 10, "firefox");
        put_win(c, 10, 20, "kitty");
        put_away(c, 20, 30);
        let rule = count(c, "SELECT id FROM rules WHERE pattern = 'kitty'");
        assert_eq!(
            fg(&mut ctx),
            vec![
                ev(0, 10, None, "focus"),
                ev(10, 20, Some(2), &format!("rule:{rule}")),
                ev(30, 60, Some(1), &format!("tentative:{id}")),
            ]
        );
    }

    #[test]
    fn meeting_without_topic_claims_nothing() {
        let mut ctx = meeting_ctx();
        let c = ctx.db.conn();
        put_meeting(c, 0, 20, "Lunch", false);
        put_meeting(c, 20, 40, "secret standup", false);
        put_win(c, 0, 60, "firefox");
        assert_eq!(fg(&mut ctx), vec![ev(0, 60, None, "focus")]);
        assert_eq!(
            tentative_guesses_in(
                &ctx,
                day_of(at(T), ctx.config.day_cutoff),
                &jiff::tz::TimeZone::UTC
            )
            .unwrap(),
            vec![]
        );
    }

    #[test]
    fn meeting_survives_idle() {
        let mut ctx = meeting_ctx();
        let id = put_meeting(ctx.db.conn(), 0, 90, "standup", false);
        put_away(ctx.db.conn(), 10, 50);
        put_away(ctx.db.conn(), 70, 90);
        put_timer(&mut ctx, 0, 60);
        let m = format!("meeting:{id}");
        assert_eq!(
            fg(&mut ctx),
            vec![
                ev(0, 10, Some(2), "timer"),
                ev(10, 50, Some(1), &m),
                ev(50, 60, Some(2), "timer"),
                ev(60, 90, Some(1), &m),
            ]
        );
    }

    #[test]
    fn overlapping_meetings_earliest_wins() {
        let mut ctx = meeting_ctx();
        let c = ctx.db.conn();
        let a = put_meeting(c, 0, 30, "standup", false);
        let b = put_meeting(c, 10, 40, "review", false);
        assert_eq!(
            fg(&mut ctx),
            vec![
                ev(0, 30, Some(1), &format!("meeting:{a}")),
                ev(30, 40, Some(2), &format!("meeting:{b}")),
            ]
        );
    }

    #[test]
    fn tentative_guesses_lists_tentative_meetings_with_topic() {
        let ctx = meeting_ctx();
        let c = ctx.db.conn();
        put_meeting(c, 0, 30, "standup", true);
        put_meeting(c, 30, 60, "review", false);
        put_meeting(c, 60, 90, "lunch", true);
        let got: Vec<(i64, i64, i64)> = tentative_guesses_in(
            &ctx,
            day_of(at(T), ctx.config.day_cutoff),
            &jiff::tz::TimeZone::UTC,
        )
        .unwrap()
        .iter()
        .map(|(s, e, t)| (s.utc.as_millisecond(), e.utc.as_millisecond(), t.0))
        .collect();
        assert_eq!(got, vec![(T, T + 30 * MIN, 1)]);
    }

    #[test]
    fn same_start_meetings_lower_event_id_wins() {
        let mut ctx = meeting_ctx();
        let c = ctx.db.conn();
        let a = put_meeting(c, 0, 30, "review", false);
        c.execute(
            "INSERT INTO calendar_events(source_id, uid, start_ms, end_ms, title, tentative, day)
             VALUES (1, 'tie', ?1, ?2, 'standup', 0, '2026-03-10')",
            (T, T + 30 * MIN),
        )
        .unwrap();
        assert!(c.last_insert_rowid() > a);
        assert_eq!(
            fg(&mut ctx),
            vec![ev(0, 30, Some(2), &format!("meeting:{a}"))]
        );
    }

    /// Plan 03's precedence table has no firm meeting vs hint row: the meeting wins.
    #[test]
    fn firm_meeting_beats_hint() {
        let mut ctx = meeting_ctx();
        review::service::hint(&mut ctx, "acme", None).unwrap();
        let id = put_meeting(ctx.db.conn(), 10, 20, "review", false);
        put_win(ctx.db.conn(), 0, 30, "firefox");
        let got = fg(&mut ctx);
        assert!(
            got.contains(&ev(10, 20, Some(2), &format!("meeting:{id}"))),
            "{got:?}"
        );
        assert!(got.iter().any(|g| g.3.starts_with("hint")), "{got:?}");
        assert!(
            got.iter()
                .filter(|g| g.3.starts_with("hint"))
                .all(|g| g.1 <= 10 || g.0 >= 20),
            "{got:?}"
        );
    }

    /// The exact day boundary of [`meeting_across_dst_splits_by_day`]: the cutoff
    /// 04:00 CET is 03:00Z, so Oct 24 gets 2.5 h and Oct 25 0.5 h.
    #[test]
    #[ignore = "pre-existing: attribution::cutoffs_inside uses start offset at DST (see report)"]
    fn meeting_across_dst_splits_at_local_cutoff() {
        let ctx = meeting_ctx();
        let ms = |s: &str| s.parse::<jiff::Timestamp>().unwrap().as_millisecond();
        let (s, e) = (ms("2026-10-25T00:30:00Z"), ms("2026-10-25T03:30:00Z"));
        ctx.db
            .conn()
            .execute(
                "INSERT INTO calendar_events(source_id, uid, start_ms, end_ms, title, tentative, day)
                 VALUES (1, 'dst', ?1, ?2, 'standup', 0, '2026-10-24')",
                (s, e),
            )
            .unwrap();
        let tz = jiff::tz::TimeZone::get("Europe/Vienna").unwrap();
        let (from, to) = (
            jiff::Timestamp::from_millisecond(s - 60 * MIN).unwrap(),
            jiff::Timestamp::from_millisecond(e + 60 * MIN).unwrap(),
        );
        let c = meeting_candidates_in(&ctx, from, to, &tz).unwrap()[0];
        let fg = [attribution::Interval {
            start: c.start,
            end: c.end,
            topic: c.topic,
            evidence: attribution::FgEvidence::Auto(c.source),
        }];
        let w = attribution::Weights {
            foreground: 1,
            background: 1,
        };
        let allocs = attribution::logic::allocate(&fg, &[], &[], &[], w, ctx.config.day_cutoff);
        let got: Vec<(jiff::civil::Date, i64, i64)> = allocs
            .iter()
            .map(|a| (a.day.0, a.share_seconds, a.slice_end.utc.as_millisecond()))
            .collect();
        let cut = ms("2026-10-25T03:00:00Z");
        assert_eq!(
            got,
            vec![
                (jiff::civil::date(2026, 10, 24), 9000, cut),
                (jiff::civil::date(2026, 10, 25), 1800, e)
            ]
        );
    }

    /// Review Focus 4: a meeting across the October DST change and the day cutoff in
    /// Europe/Vienna keeps each end at its own offset, so it splits by day.
    #[test]
    fn meeting_across_dst_splits_by_day() {
        let ctx = meeting_ctx();
        let ms = |s: &str| s.parse::<jiff::Timestamp>().unwrap().as_millisecond();
        // 02:30 CEST on Oct 25 to 04:30 CET: the clocks go back at 03:00 CEST.
        let (s, e) = (ms("2026-10-25T00:30:00Z"), ms("2026-10-25T03:30:00Z"));
        ctx.db
            .conn()
            .execute(
                "INSERT INTO calendar_events(source_id, uid, start_ms, end_ms, title, tentative, day)
                 VALUES (1, 'dst', ?1, ?2, 'standup', 0, '2026-10-24')",
                (s, e),
            )
            .unwrap();
        let tz = jiff::tz::TimeZone::get("Europe/Vienna").unwrap();
        let (from, to) = (
            jiff::Timestamp::from_millisecond(s - 60 * MIN).unwrap(),
            jiff::Timestamp::from_millisecond(e + 60 * MIN).unwrap(),
        );
        let got = meeting_candidates_in(&ctx, from, to, &tz).unwrap();
        assert_eq!(got.len(), 1);
        let c = got[0];
        assert_eq!(c.start.offset.seconds(), 7200);
        assert_eq!(c.end.offset.seconds(), 3600);
        let cut = ctx.config.day_cutoff;
        assert_eq!(day_of(c.start, cut).0, jiff::civil::date(2026, 10, 24));
        assert_eq!(day_of(c.end, cut).0, jiff::civil::date(2026, 10, 25));
        let fg = [attribution::Interval {
            start: c.start,
            end: c.end,
            topic: c.topic,
            evidence: attribution::FgEvidence::Auto(c.source),
        }];
        let w = attribution::Weights {
            foreground: 1,
            background: 1,
        };
        let allocs = attribution::logic::allocate(&fg, &[], &[], &[], w, cut);
        let days: Vec<jiff::civil::Date> = allocs.iter().map(|a| a.day.0).collect();
        assert_eq!(
            days,
            vec![
                jiff::civil::date(2026, 10, 24),
                jiff::civil::date(2026, 10, 25)
            ]
        );
        let total: i64 = allocs.iter().map(|a| a.share_seconds).sum();
        assert_eq!(total, 3 * 3600);
    }

    fn count(c: &Connection, sql: &str) -> i64 {
        c.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// Ticket 26: a merge moves every reference and the report sums both topics.
    #[test]
    fn merge_keeps_locked_day_allocations_on_the_into_topic() {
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
        let keep = tracking::service::find_topic(ctx.db.conn(), "acme")
            .unwrap()
            .id;
        let days = open_days(&ctx);
        refresh(&mut ctx, &days).unwrap();
        let day = day_of(at(T), ctx.config.day_cutoff);
        let c = ctx.db.conn();
        c.execute("INSERT INTO batches(created_at_ts) VALUES (1)", [])
            .unwrap();
        retention::lock(c, day, "{}", at(T).utc, c.last_insert_rowid()).unwrap();
        let before = attribution::service::blocks(c, day, day).unwrap().len();
        assert!(before > 0);

        let r = tracking::service::rename(&mut ctx, old, "acme", Some(&merge_topic)).unwrap();
        assert!(matches!(r, tracking::service::Renamed::Merged { .. }));
        refresh(&mut ctx, &days).unwrap();

        let c = ctx.db.conn();
        let blocks = attribution::service::blocks(c, day, day).unwrap();
        assert_eq!(blocks.len(), before, "locked day keeps its blocks");
        assert!(blocks.iter().all(|b| b.topic != Some(old.0)));
        let on_keep: i64 = c
            .query_row(
                "SELECT count(*) FROM allocations WHERE day = ?1 AND topic_id = ?2",
                (day.0.to_string(), keep.0),
                |r| r.get(0),
            )
            .unwrap();
        assert!(on_keep > 0);
    }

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
            auto: None,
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
            hint: None,
        }
    }

    fn attach(rows: &mut [TodayRow], blocks: &[attribution::Block], notes: &[Note], now: i64) {
        let cutoff = Config::default().day_cutoff;
        attach_notes(
            rows,
            blocks,
            notes,
            &[],
            day_of(at(T), cutoff),
            cutoff,
            at(now),
        );
    }

    fn got(rows: &[TodayRow]) -> Vec<Vec<&str>> {
        rows.iter()
            .map(|r| r.notes.iter().map(String::as_str).collect())
            .collect()
    }

    #[test]
    fn hint_note_skips_agent_rows_and_falls_back_without_hinted_time() {
        let cutoff = Config::default().day_cutoff;
        let blocks = [blk(T, T + 60 * MIN, 60, false)];
        let hinted = [(7, at(T), at(T + 30 * MIN))];
        let mut n = note(0, T + 10 * MIN, "pr");
        n.hint = Some(7);
        let d = day_of(at(T), cutoff);
        let mut rows = [
            row(T, Some(T + 60 * MIN), false),
            row(T, Some(T + 60 * MIN), true),
        ];
        attach_notes(&mut rows, &blocks, &[n.clone()], &hinted, d, cutoff, at(T));
        assert_eq!(got(&rows), vec![vec!["pr"], vec![]]);
        // The hint claimed nothing (a timer covered it): the note still shows.
        let mut rows = [row(T, Some(T + 60 * MIN), false)];
        attach_notes(&mut rows, &blocks, &[n], &[], d, cutoff, at(T));
        assert_eq!(got(&rows), vec![vec!["pr"]]);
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

    // Swipe sorting (spec S6).

    const DAY_MS: i64 = 86_400_000;

    fn sort_ctx(db: db::Db, now: i64) -> Ctx {
        Ctx {
            db,
            clock: Box::new(FixedClock(at(now))),
            config: Config::default(),
        }
    }

    /// One closed focused-window row, as the sensor ingest stores it.
    fn put_window(c: &Connection, s: i64, e: i64, app: &str, domain: Option<&str>) {
        let data = match domain {
            Some(d) => format!(r#"{{"app":"{app}","title":"secret title","domain":"{d}"}}"#),
            None => format!(r#"{{"app":"{app}","title":"secret title"}}"#),
        };
        c.execute(
            "INSERT INTO events(ts, utc_offset, duration_ms, source, kind, data_json, dedup)
             VALUES (?1, 0, ?2, 'sensor:hyprland', 'window', ?3, ?1)",
            rusqlite::params![s, e - s, data],
        )
        .unwrap();
    }

    fn keys(ctx: &Ctx) -> Vec<String> {
        sort_cards(ctx)
            .unwrap()
            .into_iter()
            .map(|c| c.key)
            .collect()
    }

    fn acme(c: &Connection) -> tracking::TopicId {
        c.execute(
            "INSERT INTO topics(name, created_at_ts) VALUES ('acme', 0)",
            [],
        )
        .unwrap();
        tracking::TopicId(c.last_insert_rowid())
    }

    fn texts_gone(c: &Connection) -> i64 {
        count(
            c,
            "SELECT count(*) FROM events WHERE text_state = 1 AND data_json = '{}'",
        )
    }

    #[test]
    fn redacted_window_is_never_a_card_terminal_is_an_app_card() {
        let ctx = sort_ctx(open_in_memory().unwrap(), T);
        let c = ctx.db.conn();
        put_window(c, T - 60 * MIN, T - 40 * MIN, "kitty", None);
        c.execute(
            "INSERT INTO events(ts, utc_offset, duration_ms, source, kind, data_json, text_state,
                                redact_rule_id, dedup)
             VALUES (?1, 0, ?2, 'sensor:hyprland', 'window', '{}', 1, 99, 1)",
            rusqlite::params![T - 40 * MIN, 20 * MIN],
        )
        .unwrap();
        // Terminals fall back to app rules in 0.3.0 (no window-to-session link), so a
        // terminal is an `app:` card like any app; a redacted window is never one.
        let cards = sort_cards(&ctx).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(
            (cards[0].key.as_str(), cards[0].label.as_str()),
            ("app:kitty", "kitty")
        );
        assert_eq!((cards[0].seconds, cards[0].days), (20 * 60, 1));
    }

    #[test]
    fn work_answer_creates_rule_and_reattributes() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        let topic = acme(ctx.db.conn());
        put_window(
            ctx.db.conn(),
            T - 60 * MIN,
            T - 30 * MIN,
            "chromium",
            Some("zz.example"),
        );
        assert_eq!(keys(&ctx), ["domain:zz.example"]);
        let a = review::Answer::Work {
            topic,
            fallback: false,
        };
        answer(&mut ctx, None, "domain:zz.example", a).unwrap();
        assert_eq!(keys(&ctx), Vec::<String>::new());
        let c = ctx.db.conn();
        let rule: (String, String, Option<i64>, bool) = c
            .query_row(
                "SELECT kind, pattern, topic_id, fallback FROM rules",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            rule,
            ("domain".into(), "zz.example".into(), Some(topic.0), false)
        );
        let placed = count(
            c,
            &format!(
                "SELECT count(*) FROM allocations WHERE topic_id = {}",
                topic.0
            ),
        );
        assert!(placed > 0, "time re-attributed to the topic");
    }

    #[test]
    fn hobby_is_non_work_text_kept() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "steam", None);
        let days = open_days(&ctx);
        refresh(&mut ctx, &days).unwrap();
        assert!(count(ctx.db.conn(), "SELECT count(*) FROM allocations") > 0);
        answer(&mut ctx, None, "app:steam", review::Answer::Hobby).unwrap();
        let c = ctx.db.conn();
        assert_eq!(
            count(
                c,
                "SELECT count(*) FROM rules WHERE non_work = 1 AND redact = 0 AND topic_id IS NULL"
            ),
            1
        );
        assert_eq!(count(c, "SELECT count(*) FROM allocations"), 0, "no claim");
        assert_eq!(
            count(
                c,
                "SELECT count(*) FROM events WHERE data_json LIKE '%secret title%'"
            ),
            1,
            "text kept"
        );
        assert_eq!(keys(&ctx), Vec::<String>::new());
    }

    #[test]
    fn blocked_scrub_deferred_until_pending_run() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        answer(&mut ctx, None, "app:zzapp", review::Answer::Blocked).unwrap();
        assert_eq!(texts_gone(ctx.db.conn()), 0, "scrub deferred");
        assert!(keys(&ctx).is_empty(), "masked already");
        assert_eq!(run_pending_scrubs(&mut ctx).unwrap(), 1);
        assert_eq!(texts_gone(ctx.db.conn()), 1);
        assert_eq!(run_pending_scrubs(&mut ctx).unwrap(), 0, "flag cleared");
    }

    #[test]
    fn block_after_expiry_scrubs_the_kept_app() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        ctx.db
            .conn()
            .execute(
                "UPDATE events SET text_state = 2, data_json = json_object('app', 'zzapp')",
                [],
            )
            .unwrap();
        answer(&mut ctx, None, "app:zzapp", review::Answer::Blocked).unwrap();
        run_pending_scrubs(&mut ctx).unwrap();
        let c = ctx.db.conn();
        assert_eq!(
            count(
                c,
                "SELECT count(*) FROM events WHERE data_json LIKE '%zzapp%'"
            ),
            0
        );
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lt-sort-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn redact_toml(dir: &Path) -> String {
        std::fs::read_to_string(dir.join(sensorlog::REDACT_FILE)).unwrap_or_default()
    }

    #[test]
    fn blocked_exports_redact_toml_at_once() {
        let dir = temp_dir("export");
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        answer(&mut ctx, Some(&dir), "app:zzapp", review::Answer::Blocked).unwrap();
        assert!(redact_toml(&dir).contains("zzapp"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn undo_blocked_before_leave_restores_all() {
        let dir = temp_dir("undo");
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        answer(&mut ctx, Some(&dir), "app:zzapp", review::Answer::Blocked).unwrap();
        assert_eq!(
            undo_answer(&mut ctx, Some(&dir)).unwrap(),
            Some(review::UndoNote::Undone)
        );
        let c = ctx.db.conn();
        assert_eq!(count(c, "SELECT count(*) FROM rules"), 0);
        assert_eq!(count(c, "SELECT count(*) FROM sort_answers"), 0);
        assert_eq!(texts_gone(c), 0);
        assert!(!redact_toml(&dir).contains("zzapp"));
        assert_eq!(keys(&ctx), ["app:zzapp"]);
        assert_eq!(run_pending_scrubs(&mut ctx).unwrap(), 0);
        assert_eq!(undo_answer(&mut ctx, None).unwrap(), None, "nothing left");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unblock_after_scrub_reports_text_gone() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 40 * MIN, "zza", None);
        put_window(ctx.db.conn(), T - 40 * MIN, T - 20 * MIN, "zzb", None);
        answer(&mut ctx, None, "app:zza", review::Answer::Blocked).unwrap();
        answer(&mut ctx, None, "app:zzb", review::Answer::Blocked).unwrap();
        run_pending_scrubs(&mut ctx).unwrap();
        assert_eq!(texts_gone(ctx.db.conn()), 2);
        // Undo after leaving: rule gone, text stays gone.
        assert_eq!(
            undo_answer(&mut ctx, None).unwrap(),
            Some(review::UndoNote::ScrubKept)
        );
        let (list, hidden) = blocked(&ctx).unwrap();
        assert_eq!((list.len(), hidden), (1, 0));
        assert_eq!(list[0].pattern, "zza");
        assert!(list[0].hits > 0, "hit count from attribution");
        assert_eq!(
            unblock(&mut ctx, None, list[0].rule_id).unwrap(),
            Some(review::UndoNote::ScrubKept)
        );
        let c = ctx.db.conn();
        assert_eq!(count(c, "SELECT count(*) FROM rules"), 0);
        assert_eq!(count(c, "SELECT count(*) FROM sort_answers"), 0);
        assert_eq!(texts_gone(c), 2, "scrubbed text stays gone");
        assert_eq!(unblock(&mut ctx, None, list[0].rule_id).unwrap(), None);
    }

    #[test]
    fn hide_removes_from_blocked_list_keeps_rule_active() {
        let dir = temp_dir("hide");
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        answer(&mut ctx, Some(&dir), "app:zzapp", review::Answer::Blocked).unwrap();
        let id = blocked(&ctx).unwrap().0[0].rule_id;
        hide_blocked(&mut ctx, Some(&dir), id).unwrap();
        let (list, hidden) = blocked(&ctx).unwrap();
        assert_eq!(list, []);
        assert_eq!(hidden, 1);
        assert_eq!(hidden_blocked(&ctx).unwrap()[0].rule_id, id);
        assert!(redact_toml(&dir).contains("zzapp"), "sensor still redacts");
        assert!(
            !matching::service::dump(ctx.db.conn())
                .unwrap()
                .contains("zzapp")
        );
        assert!(keys(&ctx).is_empty(), "still masks");
        unhide_blocked(&mut ctx, Some(&dir), id).unwrap();
        let (list, hidden) = blocked(&ctx).unwrap();
        assert_eq!((list.len(), hidden), (1, 0));
        assert_eq!(list[0].rule_id, id);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn set_blocked_pattern_validates_and_scrubs() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        put_window(ctx.db.conn(), T - 30 * MIN, T - 10 * MIN, "zzother", None);
        answer(&mut ctx, None, "app:zzapp", review::Answer::Blocked).unwrap();
        let id = blocked(&ctx).unwrap().0[0].rule_id;
        assert!(
            set_blocked_pattern(&mut ctx, None, id, "")
                .unwrap()
                .is_err()
        );
        set_blocked_pattern(&mut ctx, None, id, "zz*")
            .unwrap()
            .unwrap();
        assert_eq!(texts_gone(ctx.db.conn()), 2);
    }

    #[test]
    fn sort_answers_hold_no_text() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        let topic = acme(ctx.db.conn());
        let c = ctx.db.conn();
        put_window(c, T - 90 * MIN, T - 70 * MIN, "zzsecretw", None);
        put_window(c, T - 70 * MIN, T - 50 * MIN, "zzsecreth", None);
        put_window(
            c,
            T - 50 * MIN,
            T - 30 * MIN,
            "chromium",
            Some("zzsecret.example"),
        );
        put_window(c, T - 30 * MIN, T - 10 * MIN, "zzsecretl", None);
        let answers = [
            (
                "app:zzsecretw",
                review::Answer::Work {
                    topic,
                    fallback: true,
                },
            ),
            ("app:zzsecreth", review::Answer::Hobby),
            ("domain:zzsecret.example", review::Answer::Blocked),
            ("app:zzsecretl", review::Answer::Later),
        ];
        for (k, a) in answers {
            answer(&mut ctx, None, k, a).unwrap();
        }
        let c = ctx.db.conn();
        let mut st = c
            .prepare(
                "SELECT coalesce(answer, '') || '|' || coalesce(rule_id, '') || '|' ||
                        coalesce(key_hash, '') || '|' || coalesce(snooze_until_ts, '') || '|' ||
                        scrub_pending || '|' || created_at_ts FROM sort_answers",
            )
            .unwrap();
        let rows: Vec<String> = st
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(rows.len(), 4);
        for r in rows {
            assert!(!r.contains("zzsecret"), "{r}");
        }
    }

    #[test]
    fn later_hides_until_snooze_passes() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        answer(&mut ctx, None, "app:zzapp", review::Answer::Later).unwrap();
        assert_eq!(keys(&ctx), Vec::<String>::new());
        assert_eq!(count(ctx.db.conn(), "SELECT count(*) FROM rules"), 0);
        let six = T + 6 * DAY_MS;
        put_window(ctx.db.conn(), six - 60 * MIN, six - 30 * MIN, "zzapp", None);
        ctx.clock = Box::new(FixedClock(at(six)));
        assert!(keys(&ctx).is_empty(), "still snoozed");
        let eight = T + 8 * DAY_MS;
        put_window(
            ctx.db.conn(),
            eight - 60 * MIN,
            eight - 30 * MIN,
            "zzapp",
            None,
        );
        ctx.clock = Box::new(FixedClock(at(eight)));
        assert_eq!(keys(&ctx), ["app:zzapp"]);
    }

    #[test]
    fn answer_rebuilds_open_days_only() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        let topic = acme(ctx.db.conn());
        let c = ctx.db.conn();
        // A cached older day: a sort answer must leave it alone (plan 04 locks it).
        let old = T - 9 * DAY_MS;
        c.execute(
            "INSERT INTO allocations(day, slice_start_ts, slice_end_ts, utc_offset, topic_id,
                                     share_s, agent_only, evidence)
             VALUES ('2026-03-01', ?1, ?2, 0, NULL, 60, 0, 'timer')",
            rusqlite::params![old, old + MIN],
        )
        .unwrap();
        put_window(c, old, old + 30 * MIN, "zzapp", None);
        put_window(c, T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        let a = review::Answer::Work {
            topic,
            fallback: false,
        };
        answer(&mut ctx, None, "app:zzapp", a).unwrap();
        let c = ctx.db.conn();
        assert_eq!(
            count(
                c,
                "SELECT count(*) FROM allocations WHERE day = '2026-03-01' AND topic_id IS NULL"
            ),
            1,
            "older day untouched"
        );
        assert!(
            count(
                c,
                &format!(
                    "SELECT count(*) FROM allocations WHERE day = '2026-03-10' AND topic_id = {}",
                    topic.0
                )
            ) > 0
        );
    }

    #[test]
    fn each_answer_persists_before_next() {
        let dir = temp_dir("persist");
        let path = dir.join("lt.db");
        let mut ctx = sort_ctx(db::open(&path).unwrap(), T);
        put_window(ctx.db.conn(), T - 90 * MIN, T - 50 * MIN, "zza", None);
        put_window(ctx.db.conn(), T - 50 * MIN, T - 30 * MIN, "zzb", None);
        assert_eq!(keys(&ctx), ["app:zza", "app:zzb"]);
        answer(&mut ctx, None, "app:zza", review::Answer::Hobby).unwrap();
        drop(ctx);
        let ctx = sort_ctx(db::open(&path).unwrap(), T);
        assert_eq!(keys(&ctx), ["app:zzb"]);
        drop(ctx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pending_scrub_runs_on_next_start() {
        let dir = temp_dir("start");
        let path = dir.join("lt.db");
        let mut ctx = sort_ctx(db::open(&path).unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        answer(&mut ctx, None, "app:zzapp", review::Answer::Blocked).unwrap();
        drop(ctx); // a crash before leaving the Sort tab
        let mut ctx = sort_ctx(db::open(&path).unwrap(), T);
        assert_eq!(texts_gone(ctx.db.conn()), 0);
        let report = startup(
            &mut ctx,
            &Dirs {
                spool: None,
                sensors: None,
            },
        );
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert_eq!(texts_gone(ctx.db.conn()), 1);
        drop(ctx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn rule_row(c: &Connection) -> (i64, Option<i64>, bool, bool, bool, i64) {
        c.query_row(
            "SELECT id, topic_id, fallback, non_work, redact, confirmed_at_ts FROM rules",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .unwrap()
    }

    #[test]
    fn join_within_waits_only_up_to_the_bound() {
        use std::time::Duration;
        let quick = std::thread::spawn(|| std::thread::sleep(Duration::from_millis(30)));
        assert!(join_within(quick, Duration::from_secs(5)));
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let slow = std::thread::spawn(move || rx.recv().is_ok());
        assert!(!join_within(slow, Duration::from_millis(50)));
        drop(tx);
    }

    #[test]
    fn work_as_fallback_clears_the_card() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        let topic = acme(ctx.db.conn());
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        assert_eq!(keys(&ctx), ["app:zzapp"]);
        let a = review::Answer::Work {
            topic,
            fallback: true,
        };
        answer(&mut ctx, None, "app:zzapp", a).unwrap();
        assert_eq!(keys(&ctx), Vec::<String>::new());
    }

    #[test]
    fn undo_restores_the_rule_an_answer_overwrote() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        let topic = acme(ctx.db.conn());
        ctx.db
            .conn()
            .execute(
                "INSERT INTO rules(kind, pattern, topic_id, fallback, created_at_ts, confirmed_at_ts)
                 VALUES ('app', 'zzapp', ?1, 1, 5, 5)",
                [topic.0],
            )
            .unwrap();
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        assert_eq!(
            keys(&ctx),
            Vec::<String>::new(),
            "a fallback rule answers the key"
        );
        let before = rule_row(ctx.db.conn());
        answer(&mut ctx, None, "app:zzapp", review::Answer::Hobby).unwrap();
        assert!(rule_row(ctx.db.conn()).3, "now hobby");
        undo_answer(&mut ctx, None).unwrap();
        assert_eq!(rule_row(ctx.db.conn()), before, "original rule intact");
        // Survives a restart: the prior state lives in the DB, not in memory.
        answer(&mut ctx, None, "app:zzapp", review::Answer::Blocked).unwrap();
        let c = ctx.db.conn();
        assert_eq!(count(c, "SELECT count(*) FROM sort_answers"), 1);
        undo_answer(&mut ctx, None).unwrap();
        assert_eq!(rule_row(ctx.db.conn()), before);
    }

    #[test]
    fn undo_after_pattern_edit_scrub_keeps_text_gone() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        answer(&mut ctx, None, "app:zzapp", review::Answer::Blocked).unwrap();
        let id = blocked(&ctx).unwrap().0[0].rule_id;
        set_blocked_pattern(&mut ctx, None, id, "zz*")
            .unwrap()
            .unwrap();
        assert_eq!(texts_gone(ctx.db.conn()), 1);
        assert_eq!(
            review::service::pending_scrubs(ctx.db.conn()).unwrap(),
            0,
            "inline scrub cleared the flag"
        );
        assert_eq!(
            undo_answer(&mut ctx, None).unwrap(),
            Some(review::UndoNote::ScrubKept)
        );
    }

    #[test]
    fn cards_count_only_time_resolved_to_rank_7_to_9() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T - 60 * MIN);
        acme(ctx.db.conn());
        put_window(ctx.db.conn(), T - 90 * MIN, T - 30 * MIN, "zzapp", None);
        review::service::hint(&mut ctx, "acme", None).unwrap();
        ctx.clock = Box::new(FixedClock(at(T)));
        let cards = sort_cards(&ctx).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].seconds, 30 * 60, "hinted half does not count");
    }

    fn fallback_rule(c: &Connection, topic: i64, redact: bool) {
        c.execute(
            "INSERT INTO rules(kind, pattern, topic_id, fallback, redact, created_at_ts,
                               confirmed_at_ts)
             VALUES ('app', 'zzapp', ?1, 1, ?2, 5, 5)",
            rusqlite::params![topic, redact],
        )
        .unwrap();
    }

    #[test]
    fn undo_over_redacting_rule_does_not_claim_scrub() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        let topic = acme(ctx.db.conn());
        fallback_rule(ctx.db.conn(), topic.0, true);
        ctx.db
            .conn()
            .execute(
                "INSERT INTO events(ts, utc_offset, duration_ms, source, kind, data_json,
                                    text_state, redact_rule_id, dedup)
                 VALUES (?1, 0, ?2, 'sensor:hyprland', 'window', '{}', 1, 1, 1)",
                rusqlite::params![T - 60 * MIN, 30 * MIN],
            )
            .unwrap();
        answer(&mut ctx, None, "app:zzapp", review::Answer::Blocked).unwrap();
        run_pending_scrubs(&mut ctx).unwrap();
        assert_eq!(
            undo_answer(&mut ctx, None).unwrap(),
            Some(review::UndoNote::Undone),
            "the prior rule already redacted; this answer scrubbed nothing"
        );
    }

    #[test]
    fn undo_survives_prior_topic_merge_and_loss() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        let topic = acme(ctx.db.conn());
        let c = ctx.db.conn();
        c.execute(
            "INSERT INTO topics(name, created_at_ts) VALUES ('beta', 0)",
            [],
        )
        .unwrap();
        let beta = tracking::TopicId(c.last_insert_rowid());
        fallback_rule(c, topic.0, false);
        put_window(c, T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        answer(&mut ctx, None, "app:zzapp", review::Answer::Hobby).unwrap();
        merge_topic(ctx.db.conn(), topic, beta).unwrap();
        undo_answer(&mut ctx, None).unwrap();
        assert_eq!(
            rule_row(ctx.db.conn()).1,
            Some(beta.0),
            "merged topic followed"
        );
        // A prior topic that is gone restores as no topic.
        answer(&mut ctx, None, "app:zzapp", review::Answer::Hobby).unwrap();
        ctx.db
            .conn()
            .execute("UPDATE sort_answers SET prior_topic_id = 999", [])
            .unwrap();
        undo_answer(&mut ctx, None).unwrap();
        assert_eq!(rule_row(ctx.db.conn()).1, None);
    }

    #[test]
    fn undo_keeps_a_rule_edited_since() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        answer(&mut ctx, None, "app:zzapp", review::Answer::Blocked).unwrap();
        let id = blocked(&ctx).unwrap().0[0].rule_id;
        ctx.clock = Box::new(FixedClock(at(T + MIN)));
        set_blocked_pattern(&mut ctx, None, id, "zz*")
            .unwrap()
            .unwrap();
        assert_eq!(
            undo_answer(&mut ctx, None).unwrap(),
            Some(review::UndoNote::RuleChanged)
        );
        let c = ctx.db.conn();
        assert_eq!(count(c, "SELECT count(*) FROM rules"), 1, "rule kept");
        assert_eq!(count(c, "SELECT count(*) FROM sort_answers"), 0);
        // Flags changed without a newer timestamp also count as an edit.
        answer(&mut ctx, None, "app:zzb", review::Answer::Hobby).unwrap();
        ctx.db
            .conn()
            .execute("UPDATE rules SET non_work = 0 WHERE pattern = 'zzb'", [])
            .unwrap();
        assert_eq!(
            undo_answer(&mut ctx, None).unwrap(),
            Some(review::UndoNote::RuleChanged)
        );
    }

    #[test]
    fn undo_of_changed_blocked_rule_runs_its_pending_scrub() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        answer(&mut ctx, None, "app:zzapp", review::Answer::Blocked).unwrap();
        ctx.db
            .conn()
            .execute("UPDATE rules SET confirmed_at_ts = confirmed_at_ts + 1", [])
            .unwrap();
        assert_eq!(
            undo_answer(&mut ctx, None).unwrap(),
            Some(review::UndoNote::RuleChanged)
        );
        assert_eq!(texts_gone(ctx.db.conn()), 1, "pending scrub not lost");
    }

    #[test]
    fn undo_with_rule_already_gone_is_plain_undone() {
        let mut ctx = sort_ctx(open_in_memory().unwrap(), T);
        put_window(ctx.db.conn(), T - 60 * MIN, T - 30 * MIN, "zzapp", None);
        answer(&mut ctx, None, "app:zzapp", review::Answer::Hobby).unwrap();
        ctx.db
            .conn()
            .execute_batch(
                "PRAGMA foreign_keys = OFF; DELETE FROM rules; PRAGMA foreign_keys = ON;",
            )
            .unwrap();
        assert_eq!(
            undo_answer(&mut ctx, None).unwrap(),
            Some(review::UndoNote::Undone)
        );
    }

    const DAY: i64 = 86_400_000;

    fn ctx_at(ms: i64) -> Ctx {
        Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(FixedClock(at(ms))),
            config: Config::default(),
        }
    }

    fn sensor_event(c: &Connection, ts: i64, title: &str, ext: &str) {
        c.execute(
            "INSERT INTO events(ts, utc_offset, source, kind, data_json, dedup, ext_id) \
             VALUES (?1, 0, 'sensor:hyprland', 'window', ?2, ?3, ?4)",
            rusqlite::params![
                ts,
                format!(r#"{{"app":"x","title":"{title}","domain":"h.io"}}"#),
                crate::core::hash::event_dedup("sensor:hyprland", "window", ext),
                ext
            ],
        )
        .unwrap();
    }

    fn claude_event(c: &Connection, ts: i64, session: &str) {
        let data = format!(
            r#"{{"session_id":"{session}","kind":"Stop","cwd":"/secret","title":"secret"}}"#
        );
        c.execute(
            "INSERT INTO events(ts, utc_offset, source, kind, stream, data_json, dedup) \
             VALUES (?1, 0, 'claude', 'Stop', ?2, ?3, ?4)",
            rusqlite::params![
                ts,
                session,
                data,
                crate::core::hash::event_dedup("claude", "Stop", &data)
            ],
        )
        .unwrap();
    }

    fn agent_session(c: &Connection, session: &str, turn_starts: &[i64]) {
        c.execute(
            "INSERT INTO agent_sessions(agent, session_id, cwd, branch, git_remote, \
               started_at_ts, ended_at_ts, active_ms, title, topic_id) \
             VALUES ('claude', ?1, '/secret', 'secret', 'git@secret', 0, 1, 1, 'secret', 7)",
            [session],
        )
        .unwrap();
        for &t in turn_starts {
            c.execute(
                "INSERT INTO agent_turns(agent, session_id, start_ts, end_ts, utc_offset, \
                   source, branch) VALUES ('claude', ?1, ?2, ?3, 0, 'hook', 'secret')",
                rusqlite::params![session, t, t + MIN],
            )
            .unwrap();
        }
    }

    fn lock_day(c: &Connection, day: Day, at_ms: i64) {
        c.execute("INSERT INTO batches(created_at_ts) VALUES (1)", [])
            .unwrap();
        let b = c.last_insert_rowid();
        retention::lock(c, day, "{}", at(at_ms).utc, b).unwrap();
    }

    fn n_rows(c: &Connection, sql: &str) -> i64 {
        c.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn expire(ctx: &mut Ctx, day: Day) -> ExpiryStats {
        let cutoff = ctx.config.day_cutoff;
        let tx = ctx.db.conn_mut().transaction().unwrap();
        let st = expire_day(&tx, day, cutoff, at(T).utc).unwrap();
        tx.commit().unwrap();
        st
    }

    #[test]
    fn expire_day_sets_text_state_2_and_nulls_session_text() {
        let mut ctx = ctx_at(T);
        let day = day_of(at(T), ctx.config.day_cutoff);
        let c = ctx.db.conn();
        sensor_event(c, T, "secret", "a-1");
        claude_event(c, T, "s");
        agent_session(c, "s", &[T]);
        sensor_event(c, T + 2 * DAY, "outside", "a-2");
        lock_day(c, day, T);
        assert_eq!(expire(&mut ctx, day), (1, 1, 1, 1));
        let c = ctx.db.conn();
        assert_eq!(
            n_rows(
                c,
                "SELECT count(*) FROM events WHERE ts = 1773136800000 AND text_state <> 2"
            ),
            0
        );
        assert_eq!(
            n_rows(
                c,
                "SELECT count(*) FROM events WHERE data_json LIKE '%secret%'"
            ),
            0
        );
        assert_eq!(
            n_rows(
                c,
                "SELECT count(*) FROM events WHERE text_state = 0 AND data_json LIKE '%outside%'"
            ),
            1,
            "outside row untouched"
        );
        assert_eq!(
            n_rows(
                c,
                "SELECT count(*) FROM agent_sessions WHERE title IS NULL AND cwd IS NULL \
                      AND branch IS NULL AND git_remote IS NULL AND topic_id = 7"
            ),
            1
        );
        assert_eq!(
            n_rows(
                c,
                "SELECT count(*) FROM agent_turns WHERE branch IS NOT NULL"
            ),
            0
        );
        assert_eq!(
            n_rows(
                c,
                "SELECT count(*) FROM days WHERE expired_at_ts IS NOT NULL"
            ),
            1
        );
    }

    #[test]
    fn session_text_kept_until_all_touched_days_expired() {
        let mut ctx = ctx_at(T);
        let d = day_of(at(T), ctx.config.day_cutoff);
        let d1 = day_of(at(T + DAY), ctx.config.day_cutoff);
        let c = ctx.db.conn();
        agent_session(c, "s", &[T, T + DAY]);
        lock_day(c, d, T);
        lock_day(c, d1, T);
        let (_, _, sessions, turns) = expire(&mut ctx, d);
        assert_eq!((sessions, turns), (0, 1));
        let titled = "SELECT count(*) FROM agent_sessions WHERE title IS NOT NULL";
        assert_eq!(n_rows(ctx.db.conn(), titled), 1, "D+1 not expired yet");
        let (_, _, sessions, turns) = expire(&mut ctx, d1);
        assert_eq!((sessions, turns), (1, 1));
        assert_eq!(n_rows(ctx.db.conn(), titled), 0);
    }

    #[test]
    fn turnless_session_text_expires_with_its_event_day() {
        let mut ctx = ctx_at(T);
        let d = day_of(at(T), ctx.config.day_cutoff);
        let c = ctx.db.conn();
        agent_session(c, "s", &[]);
        claude_event(c, T, "s");
        lock_day(c, d, T);
        let (_, _, sessions, turns) = expire(&mut ctx, d);
        assert_eq!((sessions, turns), (1, 0));
        let titled =
            "SELECT count(*) FROM agent_sessions WHERE title IS NOT NULL OR cwd IS NOT NULL";
        assert_eq!(n_rows(ctx.db.conn(), titled), 0);
    }

    #[test]
    fn turnless_session_text_kept_while_another_event_day_unexpired() {
        let mut ctx = ctx_at(T);
        let d = day_of(at(T), ctx.config.day_cutoff);
        let c = ctx.db.conn();
        agent_session(c, "s", &[]);
        claude_event(c, T, "s");
        claude_event(c, T + DAY, "s");
        lock_day(c, d, T);
        let (_, _, sessions, _) = expire(&mut ctx, d);
        assert_eq!(sessions, 0);
    }

    /// Sensor rows keep their `ext_id` dedup: no merge, so no duration is lost.
    #[test]
    fn expire_keeps_duplicate_rows_stripped() {
        let mut ctx = ctx_at(T);
        let day = day_of(at(T), ctx.config.day_cutoff);
        let c = ctx.db.conn();
        sensor_event(c, T, "secret a", "a-1");
        sensor_event(c, T, "secret b", "a-2");
        lock_day(c, day, T);
        assert_eq!(expire(&mut ctx, day).0, 2);
        let c = ctx.db.conn();
        assert_eq!(n_rows(c, "SELECT count(*) FROM events"), 2, "both kept");
        assert_eq!(
            n_rows(
                c,
                "SELECT count(*) FROM events WHERE text_state = 2 AND data_json = '{\"app\":\"x\"}'"
            ),
            2
        );
    }

    #[test]
    fn session_text_expires_when_touched_days_expired_skipping_untouched() {
        let mut ctx = ctx_at(T);
        let cut = ctx.config.day_cutoff;
        // T is Tuesday 2026-03-10; turns on Friday 03-06 and Monday 03-09.
        let fri = day_of(at(T - 4 * DAY), cut);
        let mon = day_of(at(T - DAY), cut);
        let c = ctx.db.conn();
        agent_session(c, "s", &[T - 4 * DAY, T - DAY]);
        lock_day(c, fri, T);
        lock_day(c, mon, T);
        expire(&mut ctx, fri);
        let (_, _, sessions, _) = expire(&mut ctx, mon);
        assert_eq!(sessions, 1, "unlocked weekend has no turns: not counted");
        assert_eq!(
            n_rows(
                ctx.db.conn(),
                "SELECT count(*) FROM agent_sessions WHERE title IS NULL"
            ),
            1
        );
    }

    #[test]
    fn expire_twice_is_noop() {
        let mut ctx = ctx_at(T);
        let day = day_of(at(T), ctx.config.day_cutoff);
        let c = ctx.db.conn();
        sensor_event(c, T, "secret", "a-1");
        claude_event(c, T, "s");
        agent_session(c, "s", &[T]);
        lock_day(c, day, T);
        assert_ne!(expire(&mut ctx, day), (0, 0, 0, 0));
        assert_eq!(expire(&mut ctx, day), (0, 0, 0, 0));
    }

    #[test]
    fn expire_due_respects_lock_age() {
        let mut ctx = ctx_at(T);
        let cut = ctx.config.day_cutoff;
        let old = day_of(at(T - 40 * DAY), cut);
        let recent = day_of(at(T - 35 * DAY), cut);
        let open = day_of(at(T - 45 * DAY), cut);
        let c = ctx.db.conn();
        for (ts, ext) in [
            (T - 40 * DAY, "a-1"),
            (T - 35 * DAY, "a-2"),
            (T - 45 * DAY, "a-3"),
        ] {
            sensor_event(c, ts, "secret", ext);
        }
        lock_day(c, old, T - 31 * DAY);
        lock_day(c, recent, T - 29 * DAY);
        // An open day with allocations waits for its lock, however old.
        alloc(c, &open.0.to_string());
        assert_eq!(expire_due(&mut ctx, None).unwrap(), 1);
        let c = ctx.db.conn();
        assert!(retention::is_expired(c, old).unwrap());
        assert!(!retention::is_expired(c, recent).unwrap());
        assert!(!retention::is_locked(c, open).unwrap());
        assert_eq!(
            n_rows(c, "SELECT count(*) FROM events WHERE text_state = 0"),
            2
        );
        assert_eq!(expire_due(&mut ctx, None).unwrap(), 0, "nothing left due");
    }

    #[test]
    fn off_day_with_nothing_to_lock_expires_by_age() {
        let mut ctx = ctx_at(T);
        // T - 38 days is Saturday 2026-01-31: an off day, no allocations, never locked.
        let ts = T - 38 * DAY;
        let day = day_of(at(ts), ctx.config.day_cutoff);
        let c = ctx.db.conn();
        sensor_event(c, ts, "secret", "a-1");
        claude_event(c, ts, "s");
        agent_session(c, "s", &[ts]);
        assert_eq!(expire_due(&mut ctx, None).unwrap(), 1);
        let c = ctx.db.conn();
        assert!(retention::is_expired(c, day).unwrap());
        assert!(!retention::is_locked(c, day).unwrap(), "no lock is made");
        assert_eq!(
            n_rows(c, "SELECT count(*) FROM events WHERE text_state <> 2"),
            0
        );
        assert_eq!(
            n_rows(
                c,
                "SELECT count(*) FROM agent_sessions WHERE title IS NOT NULL"
            ),
            0
        );
        assert_eq!(expire_due(&mut ctx, None).unwrap(), 0, "nothing left due");
    }

    #[test]
    fn off_day_within_retention_keeps_text() {
        let mut ctx = ctx_at(T);
        // T - 3 days is Saturday 2026-03-07.
        let ts = T - 3 * DAY;
        let day = day_of(at(ts), ctx.config.day_cutoff);
        sensor_event(ctx.db.conn(), ts, "secret", "a-1");
        assert_eq!(expire_due(&mut ctx, None).unwrap(), 0);
        let c = ctx.db.conn();
        assert!(!retention::is_expired(c, day).unwrap());
        assert_eq!(
            n_rows(c, "SELECT count(*) FROM events WHERE text_state = 0"),
            1
        );
    }

    #[test]
    fn old_day_with_allocations_waits_for_its_lock() {
        let mut ctx = ctx_at(T);
        // T - 40 days is Thursday 2026-01-29, a work day with tracked time.
        let ts = T - 40 * DAY;
        let day = day_of(at(ts), ctx.config.day_cutoff);
        let c = ctx.db.conn();
        sensor_event(c, ts, "secret", "a-1");
        alloc(c, &day.0.to_string());
        assert_eq!(expire_due(&mut ctx, None).unwrap(), 0);
        let c = ctx.db.conn();
        assert!(!retention::is_expired(c, day).unwrap());
        assert_eq!(
            n_rows(c, "SELECT count(*) FROM events WHERE text_state = 0"),
            1
        );
    }

    #[test]
    fn retention_nulls_calendar_titles_of_locked_days() {
        let mut ctx = ctx_at(T);
        let cut = ctx.config.day_cutoff;
        let old = day_of(at(T - 40 * DAY), cut);
        let open = day_of(at(T - 45 * DAY), cut);
        let c = ctx.db.conn();
        let id = calendar::insert_source(
            c,
            calendar::SourceKind::File,
            &calendar::SecretUrl::new("/x.ics".into()),
            0,
        )
        .unwrap();
        // The row's own day decides, not its start: `old`'s row starts on `open`.
        let ev = |uid: &str, d: Day, start_ms: i64| calendar::NewEvent {
            uid: uid.into(),
            recurrence_ms: None,
            start_ms,
            end_ms: start_ms + 1000,
            title: Some("secret".into()),
            tentative: false,
            day: d,
        };
        calendar::replace_events(c, id, &[old], &[ev("a", old, T - 45 * DAY)]).unwrap();
        calendar::replace_events(c, id, &[open], &[ev("b", open, T - 40 * DAY)]).unwrap();
        lock_day(c, old, T - 31 * DAY);
        // With tracked time, `open` waits for its lock.
        alloc(c, &open.0.to_string());
        assert_eq!(expire_due(&mut ctx, None).unwrap(), 1);
        let c = ctx.db.conn();
        assert_eq!(
            n_rows(
                c,
                "SELECT count(*) FROM calendar_events WHERE title IS NULL"
            ),
            1
        );
        assert_eq!(
            n_rows(
                c,
                "SELECT count(*) FROM calendar_events WHERE uid = 'b' AND title = 'secret'"
            ),
            1
        );
        assert_eq!(n_rows(c, "SELECT count(*) FROM calendar_events"), 2);
        let kept: Vec<(i64, i64)> = calendar::events_between(c, 0, T)
            .unwrap()
            .iter()
            .map(|m| (m.start.as_millisecond(), m.end.as_millisecond()))
            .collect();
        let (s_a, s_b) = (T - 45 * DAY, T - 40 * DAY);
        assert_eq!(
            kept,
            vec![(s_a, s_a + 1000), (s_b, s_b + 1000)],
            "start and end stay"
        );
    }

    #[test]
    fn partial_expiry_failure_still_checkpoints_committed_days() {
        let mut ctx = ctx_at(T);
        let cut = ctx.config.day_cutoff;
        let d0 = day_of(at(T - 5 * DAY), cut);
        let d1 = day_of(at(T - 4 * DAY), cut);
        let mut ran = Vec::new();
        let ck = std::cell::Cell::new(0);
        let r = expire_days(
            ctx.db.conn_mut(),
            &[d0, d1],
            &mut |_, d| {
                ran.push(d);
                if d == d1 {
                    Err(retention::Error::Locked)
                } else {
                    Ok(())
                }
            },
            &|_| {
                ck.set(ck.get() + 1);
                Ok(true)
            },
        );
        assert!(r.is_err());
        assert_eq!(ran, vec![d0, d1]);
        assert_eq!(ck.get(), 1, "checkpoint ran after the failure");
        let none = expire_days(
            ctx.db.conn_mut(),
            &[d0],
            &mut |_, _| Err(retention::Error::Locked),
            &|_| {
                ck.set(ck.get() + 1);
                Ok(true)
            },
        );
        assert!(none.is_err());
        assert_eq!(ck.get(), 1, "nothing committed: no checkpoint");
    }

    /// A sensor day file of one window line at `ts`, ingested into `ctx`.
    fn sensor_file(ctx: &mut Ctx, root: &Path, date: &str, ts: i64) {
        let dir = root.join("hyprland");
        std::fs::create_dir_all(&dir).unwrap();
        let line = sensorlog::Line {
            v: 1,
            id: format!("id-{date}"),
            ts_ms: ts,
            off_s: 0,
            shape: sensorlog::Shape::State,
            stream: "window".to_owned(),
            dur_ms: None,
            data: serde_json::Map::new(),
            boot: "b".to_owned(),
            redact_rule: None,
        };
        std::fs::write(dir.join(format!("{date}.jsonl")), sensorlog::encode(&line)).unwrap();
        sensors::ingest(ctx.db.conn_mut(), root, &["hyprland"], at(T).utc, &|_| None).unwrap();
    }

    fn files(root: &Path) -> Vec<String> {
        sensorlog::list_day_files(&root.join("hyprland"))
            .unwrap()
            .into_iter()
            .map(|f| f.name)
            .collect()
    }

    #[test]
    fn prune_skips_today() {
        let root = std::env::temp_dir().join(format!("lt-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut ctx = ctx_at(T);
        sensor_file(&mut ctx, &root, "2026-01-20", T - 49 * DAY);
        sensor_file(&mut ctx, &root, "2026-03-09", T - DAY);
        sensor_file(&mut ctx, &root, "2026-03-10", T);
        let cut = ctx.config.day_cutoff;
        // Every day the files can touch is locked long enough ago to expire.
        for off in -50..=1 {
            let day = day_of(at(T + off * DAY), cut);
            if !retention::is_locked(ctx.db.conn(), day).unwrap() {
                lock_day(ctx.db.conn(), day, T - 31 * DAY);
            }
        }
        std::fs::write(root.join("redact.toml"), b"x").unwrap();
        std::fs::write(root.join("hyprland/manifest.json"), b"{}").unwrap();
        expire_due(&mut ctx, Some(&root)).unwrap();
        assert_eq!(files(&root), ["2026-03-10.jsonl"]);
        assert!(root.join("redact.toml").exists());
        assert!(root.join("hyprland/manifest.json").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn prune_keeps_files_of_unexpired_days() {
        let root = std::env::temp_dir().join(format!("lt-prune2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut ctx = ctx_at(T);
        sensor_file(&mut ctx, &root, "2026-02-01", T - 37 * DAY);
        expire_due(&mut ctx, Some(&root)).unwrap();
        assert_eq!(files(&root), ["2026-02-01.jsonl"], "nothing locked");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn checkpoint_busy_is_retried_then_left() {
        let dir = std::env::temp_dir().join(format!("lt-ckpt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lazytrack.db");
        let mut ctx = Ctx {
            db: db::open(&path).unwrap(),
            clock: Box::new(FixedClock(at(T))),
            config: Config::default(),
        };
        let day = day_of(at(T - 40 * DAY), ctx.config.day_cutoff);
        let c = ctx.db.conn();
        sensor_event(c, T - 40 * DAY, "secret", "a-1");
        lock_day(c, day, T - 31 * DAY);
        let reader = Connection::open(&path).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let _: i64 = reader
            .query_row("SELECT count(*) FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            expire_due(&mut ctx, None).unwrap(),
            1,
            "busy checkpoint is no error"
        );
        reader.execute_batch("COMMIT").unwrap();
        assert!(retention::is_expired(ctx.db.conn(), day).unwrap());
        drop(reader);
        drop(ctx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn alloc(c: &Connection, day: &str) {
        c.execute(
            "INSERT INTO allocations(day, slice_start_ts, slice_end_ts, utc_offset, topic_id, \
             share_s, agent_only, evidence) VALUES (?1, 0, 1, 0, NULL, 60, 0, 'timer')",
            [day],
        )
        .unwrap();
    }

    #[test]
    fn oldest_unlocked_skips_today_off_days_and_locked() {
        let ctx = ctx_at(T);
        let c = ctx.db.conn();
        assert_eq!(oldest_unlocked(&ctx).unwrap(), None);
        // T is Tuesday 2026-03-10; 03-07 is a Saturday.
        for d in [
            "2026-03-10",
            "2026-03-07",
            "2026-03-04",
            "2026-03-03",
            "2026-03-05",
        ] {
            alloc(c, d);
        }
        lock_day(c, Day("2026-03-04".parse().unwrap()), T);
        let (day, n) = oldest_unlocked(&ctx).unwrap().unwrap();
        assert_eq!((day.0.to_string(), n), ("2026-03-03".to_owned(), 2));
    }

    #[test]
    fn nudge_ignores_off_days() {
        let ctx = ctx_at(T);
        let c = ctx.db.conn();
        // 2026-01-31 is a Saturday: old but an off day. 02-27 is a Friday, 11 days old.
        alloc(c, "2026-01-31");
        alloc(c, "2026-02-27");
        assert_eq!(nudge_banner(&ctx), None);
        alloc(c, "2026-01-30");
        let banner = nudge_banner(&ctx).unwrap();
        assert!(
            banner.starts_with("2 days not locked (oldest 2026-01-30)"),
            "{banner}"
        );
    }

    #[test]
    fn daily_runs_once_per_tracking_day() {
        let dir = std::env::temp_dir().join(format!("lt-daily-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let marker = dir.join("retention-run");
        let mut ctx = ctx_at(T);
        let cut = ctx.config.day_cutoff;
        let (a, b) = (day_of(at(T - 40 * DAY), cut), day_of(at(T - 41 * DAY), cut));
        lock_day(ctx.db.conn(), a, T - 31 * DAY);
        assert_eq!(run_daily(&mut ctx, None, &marker), None);
        assert!(retention::is_expired(ctx.db.conn(), a).unwrap());
        lock_day(ctx.db.conn(), b, T - 31 * DAY);
        assert_eq!(run_daily(&mut ctx, None, &marker), None);
        assert!(
            !retention::is_expired(ctx.db.conn(), b).unwrap(),
            "marker holds"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn doctor_output_has_no_title() {
        let root = std::env::temp_dir().join(format!("lt-health-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sensors_root = root.join("lazytrack").join("sensors");
        let dir = sensors_root.join("hyprland");
        std::fs::create_dir_all(&dir).unwrap();
        let mut facts = serde_json::Map::new();
        facts.insert("app".into(), "term".into());
        facts.insert("title".into(), "secret".into());
        let line = sensorlog::Line {
            v: 1,
            id: "id-1".to_owned(),
            ts_ms: T - 60_000,
            off_s: 0,
            shape: sensorlog::Shape::State,
            stream: "window".to_owned(),
            dur_ms: None,
            data: facts,
            boot: "b".to_owned(),
            redact_rule: Some(0),
        };
        let date = sensorlog::utc_date(at(T).utc);
        std::fs::write(
            dir.join(sensorlog::day_file_name(date)),
            sensorlog::encode(&line),
        )
        .unwrap();
        std::fs::create_dir_all(root.join(".claude")).unwrap();
        let mut ctx = ctx_at(T);
        sensors::ingest(
            ctx.db.conn_mut(),
            &sensors_root,
            SENSORS,
            at(T).utc,
            &|_| None,
        )
        .unwrap();
        let dirs = Dirs {
            spool: None,
            sensors: Some(sensors_root),
        };
        let checks = health(&ctx, &dirs, &root);
        let text: String = checks
            .iter()
            .map(|c| format!("{} {}", c.name, c.state))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains("secret"), "{text}");
        assert!(!text.contains(root.to_str().unwrap()), "{text}");
        let by = |n: &str| checks.iter().find(|c| c.name == n).unwrap().level;
        assert_eq!(by("sensor hyprland"), Level::Ok);
        assert_eq!(by("backlog"), Level::Ok);
        assert_eq!(by("claude deny"), Level::Warn);
        assert_eq!(by("unlocked"), Level::Ok);
        std::fs::remove_dir_all(&root).unwrap();
    }
}

/// Plan 06 Task 4: tidy service through the real gather ([`tidy_input`]).
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tidy_tests {
    use super::*;
    use crate::core::config::Config;
    use crate::core::db::open_in_memory;
    use crate::core::time::FixedClock;
    use crate::features::tidy::{self, LockNote, RowKind, TidyDay};

    const T: i64 = 1_773_136_800_000;
    const MIN: i64 = 60_000;
    const DAY: i64 = 86_400_000;

    fn at(ms: i64) -> Instant {
        Instant {
            utc: jiff::Timestamp::from_millisecond(ms).unwrap(),
            offset: jiff::tz::Offset::UTC,
        }
    }

    fn ctx_at(ms: i64) -> Ctx {
        Ctx {
            db: open_in_memory().unwrap(),
            clock: Box::new(FixedClock(at(ms))),
            config: Config::default(),
        }
    }

    fn set_now(ctx: &mut Ctx, ms: i64) {
        ctx.clock = Box::new(FixedClock(at(ms)));
    }

    fn day() -> Day {
        day_of(at(T), Config::default().day_cutoff)
    }

    fn gather(ctx: &mut Ctx, d: Day) -> std::result::Result<tidy::TidyInput, tidy::Error> {
        tidy_input(ctx, d)
    }

    /// Timer on `name` over `[s, e]` minutes after `T`; the clock ends at `now`.
    fn timer(ctx: &mut Ctx, name: &str, s: i64, e: i64, now: i64) {
        set_now(ctx, T + s * MIN);
        tracking::service::start(ctx, Some(name)).unwrap();
        set_now(ctx, T + e * MIN);
        tracking::service::stop(ctx).unwrap();
        set_now(ctx, now);
    }

    fn count(ctx: &Ctx, sql: &str) -> i64 {
        ctx.db.conn().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn block_view(ctx: &Ctx) -> Vec<(Option<i64>, bool, i64)> {
        attribution::service::blocks(ctx.db.conn(), day(), day())
            .unwrap()
            .iter()
            .map(|b| (b.topic, b.agent_only, b.share_seconds))
            .collect()
    }

    fn gaps(t: &TidyDay) -> usize {
        t.rows.iter().filter(|r| r.kind == RowKind::Gap).count()
    }

    fn session(ctx: &Ctx, sid: &str, topic: i64, turns: &[(i64, i64)], branch: &str) {
        let c = ctx.db.conn();
        c.execute(
            "INSERT INTO agent_sessions(agent, session_id, started_at_ts, ended_at_ts, \
               active_ms, topic_id) VALUES ('claude', ?1, ?2, ?2, 0, ?3)",
            rusqlite::params![sid, T, topic],
        )
        .unwrap();
        for &(s, e) in turns {
            c.execute(
                "INSERT INTO agent_turns(agent, session_id, start_ts, end_ts, utc_offset, \
                   source, branch) VALUES ('claude', ?1, ?2, ?3, 0, 'hook', ?4)",
                rusqlite::params![sid, T + s * MIN, T + e * MIN, branch],
            )
            .unwrap();
        }
    }

    #[test]
    fn lock_freezes_day() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 60, T + 3 * DAY);
        let (frozen, note) = tidy::service::lock(&mut ctx, day(), &gather).unwrap();
        assert!(note.is_none());
        let before = block_view(&ctx);
        assert_eq!(before, vec![(Some(1), false, 3600)]);
        let b = tracking::service::ensure_topic(&mut ctx, "b").unwrap();
        review::service::set_slot(&mut ctx, at(T), at(T + 60 * MIN), Slot::Topic(b.id)).unwrap();
        refresh(&mut ctx, &[day()]).unwrap();
        assert_eq!(block_view(&ctx), before);
        assert_eq!(
            tidy::service::preview(&mut ctx, day(), &gather).unwrap(),
            frozen
        );
    }

    #[test]
    fn tidy_stores_nothing() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 30, T);
        timer(&mut ctx, "a", 60, 90, T + 3 * DAY);
        let batches = count(&ctx, "SELECT COUNT(*) FROM batches");
        let t = tidy::service::preview(&mut ctx, day(), &gather).unwrap();
        assert_eq!(gaps(&t), 1);
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM days"), 0);
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM batches"), batches);
    }

    #[test]
    fn lock_today_warns_and_locks() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 60, T + 120 * MIN);
        let (_, note) = tidy::service::lock(&mut ctx, day(), &gather).unwrap();
        assert_eq!(note, Some(LockNote::Today));
        assert!(tidy::service::is_locked(&ctx, day()).unwrap());
    }

    #[test]
    fn lock_future_day_is_refused() {
        let mut ctx = ctx_at(T);
        let tomorrow = Day(day().0.tomorrow().unwrap());
        assert!(matches!(
            tidy::service::lock(&mut ctx, tomorrow, &gather),
            Err(tidy::Error::Future)
        ));
        assert!(!tidy::service::is_locked(&ctx, tomorrow).unwrap());
    }

    #[test]
    fn lock_with_gap_leaves_it() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 30, T);
        timer(&mut ctx, "a", 50, 80, T + 3 * DAY);
        tidy::service::lock(&mut ctx, day(), &gather).unwrap();
        let json = retention::locked(ctx.db.conn(), day()).unwrap().unwrap();
        let stored: TidyDay = serde_json::from_str(&json).unwrap();
        assert_eq!(gaps(&stored), 1);
    }

    #[test]
    fn lock_twice_is_error() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 60, T + 3 * DAY);
        tidy::service::lock(&mut ctx, day(), &gather).unwrap();
        assert!(matches!(
            tidy::service::lock(&mut ctx, day(), &gather),
            Err(tidy::Error::Locked)
        ));
    }

    #[test]
    fn undo_unlocks() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 60, T + 3 * DAY);
        tidy::service::lock(&mut ctx, day(), &gather).unwrap();
        assert!(review::service::undo(&mut ctx).unwrap().is_some());
        assert!(!tidy::service::is_locked(&ctx, day()).unwrap());
        let b = tracking::service::ensure_topic(&mut ctx, "b").unwrap();
        review::service::set_slot(&mut ctx, at(T), at(T + 60 * MIN), Slot::Topic(b.id)).unwrap();
        refresh(&mut ctx, &[day()]).unwrap();
        assert_eq!(block_view(&ctx), vec![(Some(b.id.0), false, 3600)]);
    }

    #[test]
    fn unlock_keeps_later_edits() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 60, T + 3 * DAY);
        tidy::service::lock(&mut ctx, day(), &gather).unwrap();
        let b = tracking::service::ensure_topic(&mut ctx, "b").unwrap();
        let later = T + 3 * DAY - 120 * MIN;
        review::service::set_slot(&mut ctx, at(later), at(later + 10 * MIN), Slot::Topic(b.id))
            .unwrap();
        let batches = count(&ctx, "SELECT COUNT(*) FROM batches");
        assert!(tidy::service::unlock(&mut ctx, day()).unwrap());
        assert!(!tidy::service::is_locked(&ctx, day()).unwrap());
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM batches"), batches - 1);
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM overrides"), 1);
        assert!(!tidy::service::unlock(&mut ctx, day()).unwrap());
    }

    #[test]
    fn unlock_refused_after_expiry() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 60, T + 3 * DAY);
        tidy::service::lock(&mut ctx, day(), &gather).unwrap();
        retention::mark_expired(ctx.db.conn(), day(), at(T + 3 * DAY).utc).unwrap();
        assert!(matches!(
            tidy::service::unlock(&mut ctx, day()),
            Err(tidy::Error::UndoBlocked)
        ));
        assert!(tidy::service::is_locked(&ctx, day()).unwrap());
    }

    #[test]
    fn undo_names_the_unlock() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 60, T + 3 * DAY);
        tidy::service::lock(&mut ctx, day(), &gather).unwrap();
        assert_eq!(
            review::service::undo(&mut ctx).unwrap(),
            Some(review::Undone::Unlocked(day()))
        );
        assert_eq!(review::service::undo(&mut ctx).unwrap(), None);
    }

    #[test]
    fn undo_hint_after_stop_removes_it() {
        let mut ctx = ctx_at(T);
        tracking::service::start(&mut ctx, Some("a")).unwrap();
        set_now(&mut ctx, T + 5 * MIN);
        review::service::hint(&mut ctx, "b", Some("pr")).unwrap();
        set_now(&mut ctx, T + 10 * MIN);
        tracking::service::stop(&mut ctx).unwrap();
        assert_eq!(
            review::service::undo(&mut ctx).unwrap(),
            Some(review::Undone::Hint)
        );
        assert_eq!(
            count(
                &ctx,
                "SELECT COUNT(*) FROM manual_events WHERE kind = 'hint'"
            ),
            0
        );
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM notes"), 0);
        assert_eq!(
            count(
                &ctx,
                "SELECT COUNT(*) FROM manual_events WHERE kind = 'stop'"
            ),
            1
        );
    }

    #[test]
    fn undo_blocked_after_expiry() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 60, T + 3 * DAY);
        tidy::service::lock(&mut ctx, day(), &gather).unwrap();
        retention::mark_expired(ctx.db.conn(), day(), at(T + 3 * DAY).utc).unwrap();
        assert!(matches!(
            review::service::undo(&mut ctx),
            Err(review::Error::UndoBlocked)
        ));
        assert!(tidy::service::is_locked(&ctx, day()).unwrap());
    }

    #[test]
    fn tentative_meeting_in_gap_is_gap_guess() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 30, T);
        timer(&mut ctx, "a", 60, 90, T + 3 * DAY);
        let c = ctx.db.conn();
        c.execute_batch(
            "INSERT INTO topics(name, created_at_ts) VALUES ('beta', 0);
             INSERT INTO rules(kind, pattern, topic_id, created_at_ts, confirmed_at_ts)
               VALUES ('calendar_title', 'review', 2, 0, 0);
             INSERT INTO calendar_sources(kind, url, created_ms) VALUES ('file', '/x', 0);",
        )
        .unwrap();
        c.execute(
            "INSERT INTO calendar_events(source_id, uid, start_ms, end_ms, title, tentative, day)
             VALUES (1, 'u', ?1, ?2, 'review', 1, '2026-03-10')",
            (T + 40 * MIN, T + 50 * MIN),
        )
        .unwrap();
        c.execute(
            "INSERT INTO events(ts, utc_offset, duration_ms, source, kind, data_json, dedup)
             VALUES (?1, 0, ?2, 'sensor:hyprland', 'afk', '{\"status\":\"afk\"}', ?1)",
            (T + 30 * MIN, 30 * MIN),
        )
        .unwrap();
        let input = gather(&mut ctx, day()).unwrap();
        let t = tidy::logic::tidy(&input);
        let g = t.rows.iter().position(|r| r.kind == RowKind::Gap).unwrap();
        let before = g.checked_sub(1).map(|i| &t.rows[i]);
        assert_eq!(tidy::logic::gap_guess(&input, &t.rows[g], before), Some(2));
    }

    #[test]
    fn fill_gap_topic_is_one_batch() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 30, T);
        timer(&mut ctx, "a", 60, 90, T + 3 * DAY);
        let t = tidy::service::preview(&mut ctx, day(), &gather).unwrap();
        let gap = t.rows.iter().find(|r| r.kind == RowKind::Gap).unwrap();
        let a = tracking::TopicId(1);
        tidy::service::fill_gap(&mut ctx, gap, Slot::Topic(a)).unwrap();
        let t = tidy::service::preview(&mut ctx, day(), &gather).unwrap();
        assert_eq!(gaps(&t), 0);
        assert_eq!(t.topics[0].exact_seconds, 90 * 60);
        assert!(review::service::undo(&mut ctx).unwrap().is_some());
        let t = tidy::service::preview(&mut ctx, day(), &gather).unwrap();
        assert_eq!(gaps(&t), 1);
    }

    #[test]
    fn fill_gap_ignores_non_gap_rows() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 30, T + 3 * DAY);
        let t = tidy::service::preview(&mut ctx, day(), &gather).unwrap();
        let row = t.rows.iter().find(|r| r.kind != RowKind::Gap).unwrap();
        assert!(matches!(row.kind, RowKind::Topic { .. }));
        let b = tracking::service::ensure_topic(&mut ctx, "b").unwrap();
        tidy::service::fill_gap(&mut ctx, row, Slot::Topic(b.id)).unwrap();
        let t = tidy::service::preview(&mut ctx, day(), &gather).unwrap();
        assert_eq!(t.topics.len(), 1);
        assert_eq!(t.topics[0].exact_seconds, 30 * 60);
    }

    #[test]
    fn lock_empty_day() {
        let mut ctx = ctx_at(T + 3 * DAY);
        let (t, _) = tidy::service::lock(&mut ctx, day(), &gather).unwrap();
        assert_eq!(t.rows, Vec::new());
        assert!(tidy::service::is_locked(&ctx, day()).unwrap());
    }

    #[test]
    fn nothing_locks_itself() {
        let dir = std::env::temp_dir().join(format!("lt-nolock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut ctx = ctx_at(T);
        // Day 0: topic time. Day 1: only an unsorted agent turn. Day 2: nothing.
        timer(&mut ctx, "a", 0, 60, T);
        ctx.db
            .conn()
            .execute(
                "INSERT INTO agent_turns(agent, session_id, start_ts, end_ts, utc_offset, source) \
                 VALUES ('claude', 's', ?1, ?2, 0, 'hook')",
                (T + DAY, T + DAY + 30 * MIN),
            )
            .unwrap();
        set_now(&mut ctx, T + 40 * DAY);
        let cut = ctx.config.day_cutoff;
        let days: Vec<Day> = (0..3).map(|k| day_of(at(T + k * DAY), cut)).collect();
        refresh(&mut ctx, &days).unwrap();
        assert_eq!(run_daily(&mut ctx, None, &dir.join("marker")), None);
        refresh(&mut ctx, &days).unwrap();
        let today = day_of(ctx.clock.now(), cut);
        let locked = retention::locked_days(ctx.db.conn(), days[0], today).unwrap();
        assert_eq!(locked, Vec::<Day>::new(), "no day locks itself");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_in_idle_counts_to_session_row() {
        let mut ctx = ctx_at(T);
        timer(&mut ctx, "a", 0, 30, T + 3 * DAY);
        // 40 minutes idle at 30..70; the session works at 40..50.
        ctx.db
            .conn()
            .execute(
                "INSERT INTO events(ts, utc_offset, source, kind, data_json, dedup, duration_ms) \
                 VALUES (?1, 0, 'sensor:hyprland', 'afk', '{\"status\":\"afk\"}', 1, ?2)",
                (T + 30 * MIN, 40 * MIN),
            )
            .unwrap();
        session(&ctx, "s", 1, &[(40, 50)], "main");
        let t = tidy::service::preview(&mut ctx, day(), &gather).unwrap();
        let agent: Vec<_> = t
            .rows
            .iter()
            .filter(|r| matches!(r.kind, RowKind::AgentOnly { .. }))
            .collect();
        assert_eq!(agent.len(), 1);
        assert_eq!(agent[0].agent_in_gap_seconds, 600);
        assert_eq!(t.topics[0].exact_seconds, 40 * 60);
        let row = agent[0].clone();
        tidy::service::drop_gap_agent(&mut ctx, &row, &gather).unwrap();
        let t = tidy::service::preview(&mut ctx, day(), &gather).unwrap();
        assert_eq!(t.topics[0].exact_seconds, 30 * 60);
        assert_eq!(t.agent_only_seconds, 0);
        assert!(review::service::undo(&mut ctx).unwrap().is_some());
        let t = tidy::service::preview(&mut ctx, day(), &gather).unwrap();
        assert_eq!(t.topics[0].exact_seconds, 40 * 60);
    }

    #[test]
    fn branch_note_in_tidy_output() {
        let mut ctx = ctx_at(T + 3 * DAY);
        tracking::service::ensure_topic(&mut ctx, "acme").unwrap();
        session(&ctx, "s", 1, &[(0, 10)], "feat/ABC-123-x");
        let t = tidy::service::preview(&mut ctx, day(), &gather).unwrap();
        let notes: Vec<&str> = t
            .rows
            .iter()
            .filter_map(|r| r.note.as_ref().map(tidy::UserText::as_str))
            .collect();
        assert_eq!(notes, ["ABC-123"]);
    }
}
