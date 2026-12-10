//! Terminal setup, event loop, tabs, hint bar and help overlay.
//! Every effect commits through a feature service; the TUI keeps no unsaved state.

use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::compose;
use crate::core::ctx::Ctx;
use crate::core::time::{Day, day_of};
use crate::features::agent;
use crate::features::attribution;
use crate::features::calendar;
use crate::features::matching;
use crate::features::report;
use crate::features::review;
use crate::features::review::{blocked_view, sort_view};
use crate::features::tidy;
use crate::features::tidy::view as tidy_view;
use crate::features::tracking::service::{self, Breaked, Started, Status, Stopped, TodayRow};
use crate::features::tracking::view::{self, Effect, HINTS, Msg, State};
use crate::features::tracking::{Slot, Topic, TopicId, logic};
use crate::features::update;

const TABS: &[&str] = &["Sort", "Today", "Week", "Rules"];
const SORT: usize = 0;
const TODAY: usize = 1;
const WEEK: usize = 2;
/// Tabs that have a view; the others are placeholders and are skipped.
const LIVE_TABS: &[usize] = &[SORT, TODAY, WEEK];
const GLOBAL_HINTS: &[(&str, &str)] = &[("Tab", "switch"), ("q", "quit"), ("?", "help")];
const TICK: Duration = Duration::from_secs(1);
/// How often the open TUI pulls in sensor logs, the spool and Claude events.
const INGEST_EVERY: Duration = Duration::from_secs(60);

/// Decides when the idle tick runs an ingest. Pure: time is passed in.
struct IngestTimer {
    last_ms: i64,
}

impl IngestTimer {
    fn started(now_ms: i64) -> IngestTimer {
        IngestTimer { last_ms: now_ms }
    }

    /// True at most once per [`INGEST_EVERY`]; a clock set back counts as due.
    fn due(&mut self, now_ms: i64) -> bool {
        let every = i64::try_from(INGEST_EVERY.as_millis()).unwrap_or(i64::MAX);
        let due = now_ms - self.last_ms >= every || now_ms < self.last_ms;
        if due {
            self.last_ms = now_ms;
        }
        due
    }
}

/// Restores the terminal on every exit path, including `?` errors.
struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        ratatui::restore();
    }
}

/// The tab the TUI opens on. Only `lazytrack sort` opens [`StartTab::Sort`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartTab {
    Today,
    Sort,
}

struct App {
    tab: usize,
    sort: sort_view::State,
    today: State,
    lane: agent::view::State,
    week: report::view::State,
    help: bool,
    /// The tidy overlay over Today or Week; owns every key while open.
    tidy: Option<tidy_view::State>,
    /// "New version" line, shown once per launch in the tab bar.
    update: Option<String>,
    /// Background refresh of the update cache; never waited on by the loop.
    update_check: Option<std::thread::JoinHandle<Option<String>>>,
    /// Background calendar sync; never waited on by the loop.
    calendar_sync: Option<CalendarSync>,
}

type CalendarSync = std::thread::JoinHandle<calendar::Result<Vec<calendar::SyncOutcome>>>;

/// Calendar step of a tick: when `due`, start a background sync unless one runs. True
/// once a started sync has ended, so the caller reloads; its result is already in the
/// source status.
fn calendar_tick(ctx: &Ctx, slot: &mut Option<CalendarSync>, due: bool) -> bool {
    if slot
        .as_ref()
        .is_some_and(std::thread::JoinHandle::is_finished)
    {
        if let Some(h) = slot.take() {
            drop(h.join());
        }
        return true;
    }
    if due && slot.is_none() {
        *slot = compose::calendar_sync_if_due(ctx);
    }
    false
}

impl App {
    fn new(tab: usize) -> App {
        App {
            tab,
            sort: sort_view::State::default(),
            today: State::new(),
            lane: agent::view::State::default(),
            week: report::view::State::default(),
            help: false,
            tidy: None,
            update: None,
            update_check: None,
            calendar_sync: None,
        }
    }
}

/// Open the TUI on Today and run until quit.
pub fn run(ctx: &mut Ctx) -> Result<(), Box<dyn std::error::Error>> {
    run_at(ctx, StartTab::Today)
}

/// Open the TUI on `start` and run until quit. Blocked scrubs the Sort tab deferred run
/// on the way out, whatever ended the loop. `ratatui::init` also installs a panic hook
/// that restores the terminal.
pub fn run_at(ctx: &mut Ctx, start: StartTab) -> Result<(), Box<dyn std::error::Error>> {
    let result = event_loop(ctx, start);
    finish(ctx, result)
}

/// Run the Blocked scrubs the Sort tab deferred, whatever ended the loop.
fn finish(
    ctx: &mut Ctx,
    result: Result<(), Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let scrubbed = compose::run_pending_scrubs(ctx);
    result?;
    scrubbed?;
    Ok(())
}

/// The app on its start tab, with the update check and first calendar sync started.
fn open_app(ctx: &mut Ctx, start: StartTab) -> App {
    let mut app = App::new(match start {
        StartTab::Today => TODAY,
        StartTab::Sort => SORT,
    });
    if !update::service::opted_out() {
        app.update = update::service::notice();
        app.update_check = update::service::refresh_on_thread(ctx.clock.now().utc.as_millisecond());
    }
    calendar_tick(ctx, &mut app.calendar_sync, true);
    reload(ctx, &mut app);
    app
}

fn event_loop(ctx: &mut Ctx, start: StartTab) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        return Err(
            "the TUI needs a terminal; run a command instead (see lazytrack --help)".into(),
        );
    }
    let mut terminal = ratatui::init();
    let _restore = Restore;
    let mut app = open_app(ctx, start);
    // `main` ingested just before the TUI opened.
    let mut ingest = IngestTimer::started(ctx.clock.now().utc.as_millisecond());
    let dirs = compose::Dirs::from_env();
    loop {
        terminal.draw(|f| draw(f, &app))?;
        if !event::poll(TICK)? {
            on_idle(ctx, &mut app, &mut ingest, &dirs);
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Ok(());
        }
        if app.help {
            // Any key closes help; it never leaks through to the view.
            app.help = false;
            continue;
        }
        if tidy_key(ctx, &mut app, key) {
            continue;
        }
        if !app.today.is_typing() && !app.lane.is_typing() && !app.sort.is_typing() {
            let switch = match key.code {
                KeyCode::Char('q') => return Ok(()),
                KeyCode::Char('?') => {
                    app.help = true;
                    continue;
                }
                KeyCode::Tab => Some(step(app.tab, true)),
                KeyCode::BackTab => Some(step(app.tab, false)),
                KeyCode::Char(c @ '1'..='4') => {
                    let i = (c as usize) - ('1' as usize);
                    LIVE_TABS.contains(&i).then_some(i)
                }
                _ => None,
            };
            if let Some(tab) = switch {
                switch_tab(ctx, &mut app, tab);
                continue;
            }
        }
        if app.tab == SORT {
            let effect = sort_view::update(&mut app.sort, sort_view::Msg::Key(key));
            if effect != sort_view::Effect::None {
                if let Some(msg) = run_sort_effect(ctx, effect) {
                    sort_view::update(&mut app.sort, msg);
                }
                reload(ctx, &mut app);
            }
            continue;
        }
        if app.tab == WEEK {
            let effect = report::view::update(&mut app.week, report::view::Msg::Key(key));
            run_week_effect(ctx, &mut app, effect);
        }
        if app.tab != TODAY {
            continue;
        }
        if app.lane.focused {
            let effect = agent::view::update(&mut app.lane, agent::view::Msg::Key(key));
            if !matches!(
                effect,
                agent::view::Effect::None | agent::view::Effect::Blur
            ) {
                let msg = run_lane_effect(ctx, effect);
                agent::view::update(&mut app.lane, msg);
                reload(ctx, &mut app);
            }
            continue;
        }
        if at_last_row(&app.today)
            && !app.today.is_typing()
            && matches!(key.code, KeyCode::Char('j') | KeyCode::Down)
            && !app.lane.rows.is_empty()
        {
            app.lane.focus();
            continue;
        }
        today_key(ctx, &mut app, key);
    }
}

/// A key on Today's timeline: `T`/`L` act on the nudged day, the rest are edits.
fn today_key(ctx: &mut Ctx, app: &mut App, key: event::KeyEvent) {
    match view::update(&mut app.today, Msg::Key(key)) {
        Effect::None => {}
        Effect::Tidy => {
            let day = compose::today_tidy_day(ctx);
            open_tidy(ctx, app, day);
        }
        Effect::Lock => {
            let day = compose::today_tidy_day(ctx);
            let msg = done_msg(lock_day(ctx, day));
            reload(ctx, app);
            view::update(&mut app.today, msg);
        }
        effect => {
            let msg = run_effect(ctx, effect);
            view::update(&mut app.today, msg);
            reload(ctx, app);
        }
    }
}

/// While the tidy overlay is open it takes every key. True when it took `key`.
fn tidy_key(ctx: &mut Ctx, app: &mut App, key: event::KeyEvent) -> bool {
    let Some(st) = app.tidy.as_mut() else {
        return false;
    };
    let effect = tidy_view::update(st, tidy_view::Msg::Key(key));
    if effect != tidy_view::Effect::None {
        run_tidy_effect(ctx, app, effect);
    }
    true
}

fn done_msg(r: Result<String, String>) -> Msg {
    match r {
        Ok(m) => Msg::Done(m),
        Err(m) => Msg::Failed(m),
    }
}

/// Lock `day` (`L` on Today, Week or the overlay); the line to show.
fn lock_day(ctx: &mut Ctx, day: Day) -> Result<String, String> {
    tidy::service::lock(ctx, day, &compose::tidy_input)
        .map(|(_, note)| tidy_view::locked_line(day, note))
        .map_err(|e| e.to_string())
}

/// The overlay state for `day`: the preview, topic names and a guess per gap row.
/// `prev` keeps the selection, the left gaps and the message across a recompute.
fn tidy_state(
    ctx: &mut Ctx,
    day: Day,
    prev: Option<tidy_view::State>,
) -> Result<tidy_view::State, String> {
    let err = |e: tidy::Error| e.to_string();
    let locked = tidy::service::is_locked(ctx, day).map_err(err)?;
    // Gather once: the guesses need the same input the preview tidies.
    let input = if locked {
        None
    } else {
        Some(compose::tidy_input(ctx, day).map_err(err)?)
    };
    let tidied = match &input {
        Some(i) => tidy::service::preview(ctx, day, &|_, _| Ok(i.clone())),
        None => tidy::service::preview(ctx, day, &compose::tidy_input),
    }
    .map_err(err)?;
    let guesses = input.as_ref().map_or_else(Vec::new, |input| {
        tidied
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                if !matches!(row.kind, tidy::RowKind::Gap) {
                    return None;
                }
                let before = i.checked_sub(1).and_then(|j| tidied.rows.get(j));
                let id = tidy::logic::gap_guess(input, row, before)?;
                input
                    .names
                    .iter()
                    .find(|(n, _)| *n == id)
                    .map(|(_, name)| name.as_str().to_owned())
            })
            .collect()
    });
    let topics = service::topics(ctx.db.conn())
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|t| t.name)
        .collect();
    let mut st = match prev {
        Some(mut p) => {
            tidy_view::update(&mut p, tidy_view::Msg::Loaded(tidied));
            p
        }
        None => tidy_view::State::new(tidied),
    };
    st.topics = topics;
    st.guesses = guesses;
    st.locked = locked;
    Ok(st)
}

/// Open the overlay on `day`; a failure is said on the active tab.
fn open_tidy(ctx: &mut Ctx, app: &mut App, day: Day) {
    match tidy_state(ctx, day, None) {
        Ok(st) => app.tidy = Some(st),
        Err(m) => tab_message(app, Err(m)),
    }
}

fn tab_message(app: &mut App, r: Result<String, String>) {
    if app.tab == WEEK {
        let msg = match r {
            Ok(m) => report::view::Msg::Done(m),
            Err(m) => report::view::Msg::Failed(m),
        };
        report::view::update(&mut app.week, msg);
    } else {
        view::update(&mut app.today, done_msg(r));
    }
}

fn run_week_effect(ctx: &mut Ctx, app: &mut App, effect: report::view::Effect) {
    use report::view::Effect as E;
    let r = match effect {
        E::None => return,
        E::Tidy(day) => return open_tidy(ctx, app, day),
        E::Lock(day) => lock_day(ctx, day),
        E::Unlock(day) => unlock_day(ctx, day),
        E::Undo => undo_line(ctx),
    };
    reload(ctx, app);
    tab_message(app, r);
}

fn undo_line(ctx: &mut Ctx) -> Result<String, String> {
    review::service::undo(ctx)
        .map(|done| done.map_or_else(|| "nothing to undo".to_owned(), |u| u.to_string()))
        .map_err(|e| e.to_string())
}

/// Unlock `day` alone (`u` on a locked day in Week or the overlay); the line to show.
fn unlock_day(ctx: &mut Ctx, day: Day) -> Result<String, String> {
    tidy::service::unlock(ctx, day)
        .map(|done| {
            if done {
                review::Undone::Unlocked(day).to_string()
            } else {
                "nothing to undo".to_owned()
            }
        })
        .map_err(|e| e.to_string())
}

/// Run an overlay effect, then recompute the preview (gather refreshes the day).
fn run_tidy_effect(ctx: &mut Ctx, app: &mut App, effect: tidy_view::Effect) {
    use tidy_view::{Effect as E, GapFill};
    let Some(st) = app.tidy.take() else {
        return;
    };
    let day = st.day.day;
    let row = |i: usize| st.day.rows.get(i).cloned();
    let r: Result<String, String> = match effect {
        E::None
        | E::FillGap {
            with: GapFill::Leave,
            ..
        } => {
            app.tidy = Some(st);
            return;
        }
        E::Close => {
            reload(ctx, app);
            return;
        }
        E::Lock(d) => lock_day(ctx, d),
        E::Undo if st.locked => unlock_day(ctx, day),
        E::Undo => undo_line(ctx),
        E::FillGap { row: i, with } => match row(i) {
            None => Err("that row changed; try again".to_owned()),
            Some(gap) => (match with {
                GapFill::Topic(name) => service::ensure_topic(ctx, &name)
                    .map(|t| Slot::Topic(t.id))
                    .map_err(|e| e.to_string()),
                _ => Ok(Slot::Break),
            })
            .and_then(|slot| {
                tidy::service::fill_gap(ctx, &gap, slot)
                    .map(|()| "gap filled (u to undo)".to_owned())
                    .map_err(|e| e.to_string())
            }),
        },
        E::DropGapAgent { row: i } => match row(i) {
            None => Err("that row changed; try again".to_owned()),
            Some(r) => tidy::service::drop_gap_agent(ctx, &r, &compose::tidy_input)
                .map(|()| "agent time in idle dropped (u to undo)".to_owned())
                .map_err(|e| e.to_string()),
        },
    };
    let message = match r {
        Ok(m) | Err(m) => m,
    };
    match tidy_state(ctx, day, Some(st)) {
        Ok(mut st) => {
            st.message = Some(message);
            app.tidy = Some(st);
        }
        Err(m) => tab_message(app, Err(m)),
    }
}

/// Switch tabs. Leaving Sort runs the Blocked scrubs it deferred (so `u` could undo
/// while still on the tab).
fn switch_tab(ctx: &mut Ctx, app: &mut App, tab: usize) {
    if app.tab == SORT
        && tab != SORT
        && let Err(e) = compose::run_pending_scrubs(ctx)
    {
        view::update(&mut app.today, Msg::Failed(format!("scrub failed: {e}")));
    }
    if tab == SORT && app.tab != SORT {
        app.sort.answered = 0;
    }
    app.tab = tab;
    reload(ctx, app);
}

/// Run a Sort tab effect; `None` when nothing needs saying.
fn run_sort_effect(ctx: &mut Ctx, effect: sort_view::Effect) -> Option<sort_view::Msg> {
    use sort_view::{Effect as E, Msg as M};
    let sensors = crate::sensorlog::sensors_dir().ok();
    let sensors = sensors.as_deref();
    let res: Result<String, String> = match effect {
        E::None | E::Reload | E::OpenBlocked => return None,
        E::Answer(key, a) => compose::answer(ctx, sensors, &key, a)
            .map(|()| answered(ctx, a))
            .map_err(|e| e.to_string()),
        E::WorkNew {
            key,
            topic,
            fallback,
        } => service::ensure_topic(ctx, &topic)
            .map_err(|e| e.to_string())
            .and_then(|t| {
                let a = review::Answer::Work {
                    topic: t.id,
                    fallback,
                };
                compose::answer(ctx, sensors, &key, a)
                    .map(|()| answered(ctx, a))
                    .map_err(|e| e.to_string())
            }),
        E::Undo => compose::undo_answer(ctx, sensors)
            .map(|n| match n {
                None => "nothing to undo".to_owned(),
                Some(review::UndoNote::Undone) => "undone".to_owned(),
                Some(review::UndoNote::ScrubKept) => {
                    "rule removed, scrubbed text stays gone".to_owned()
                }
                Some(review::UndoNote::RuleChanged) => "rule changed since; kept".to_owned(),
            })
            .map_err(|e| e.to_string()),
        E::Blocked(b) => {
            return Some(M::Blocked(match blocked_effect(ctx, sensors, b) {
                Ok(m) => blocked_view::Msg::Done(m),
                Err(m) => blocked_view::Msg::Failed(m),
            }));
        }
    };
    Some(match res {
        Ok(m) => M::Done(m),
        Err(m) => M::Failed(m),
    })
}

/// Status line after an answer: names the topic at most, never the card.
fn answered(ctx: &Ctx, a: review::Answer) -> String {
    match a {
        review::Answer::Work { topic, fallback } => {
            let name = service::topics(ctx.db.conn())
                .ok()
                .and_then(|ts| ts.into_iter().find(|t| t.id == topic))
                .map_or_else(|| format!("#{}", topic.0), |t| t.name);
            let kind = if fallback { "work (fallback)" } else { "work" };
            format!("{kind}: {name} (u to undo)")
        }
        review::Answer::Hobby => "hobby: not work, never exported (u to undo)".to_owned(),
        review::Answer::Blocked => "blocked: redacted from now on (u to undo)".to_owned(),
        review::Answer::Later => format!("later: back in {} days (u to undo)", review::SNOOZE_DAYS),
    }
}

fn blocked_effect(
    ctx: &mut Ctx,
    sensors: Option<&std::path::Path>,
    effect: blocked_view::Effect,
) -> Result<String, String> {
    let err = |e: &dyn std::fmt::Display| e.to_string();
    match effect {
        blocked_view::Effect::Edit(id, pattern) => {
            match compose::set_blocked_pattern(ctx, sensors, id, &pattern).map_err(|e| err(&e))? {
                Ok(()) => Ok("pattern saved".to_owned()),
                Err(e) => Err(e.to_string()),
            }
        }
        blocked_view::Effect::Unblock(id) => Ok(
            match compose::unblock(ctx, sensors, id).map_err(|e| err(&e))? {
                Some(review::UndoNote::ScrubKept) => {
                    "unblocked; already scrubbed text stays gone".to_owned()
                }
                Some(review::UndoNote::Undone) => "unblocked".to_owned(),
                Some(review::UndoNote::RuleChanged) => "rule changed since; kept".to_owned(),
                None => "already gone".to_owned(),
            },
        ),
        blocked_view::Effect::Hide(id) => compose::hide_blocked(ctx, sensors, id)
            .map(|()| "hidden; it keeps redacting".to_owned())
            .map_err(|e| err(&e)),
        blocked_view::Effect::Unhide(id) => compose::unhide_blocked(ctx, sensors, id)
            .map(|()| "unhidden".to_owned())
            .map_err(|e| err(&e)),
        blocked_view::Effect::None | blocked_view::Effect::Close => Ok(String::new()),
    }
}

/// The timeline cursor is on its last row (or there are no rows).
fn at_last_row(today: &State) -> bool {
    let len = today.today.as_ref().map_or(0, |t| t.rows.len());
    today.selected.is_none_or(|i| i + 1 >= len)
}

fn lane_effect(ctx: &mut Ctx, effect: agent::view::Effect) -> Result<String, String> {
    let err = |e: &dyn std::fmt::Display| e.to_string();
    let now = ctx.clock.now().utc;
    match effect {
        agent::view::Effect::AssignSession {
            session: (agent, session_id),
            topic,
        } => {
            let t = service::ensure_topic(ctx, &topic).map_err(|e| err(&e))?;
            agent::service::assign(
                ctx.db.conn(),
                agent,
                &session_id,
                t.id.0,
                now.as_millisecond(),
            )
            .map_err(|e| err(&e))?;
            Ok(format!("assigned to {} · r: always for this repo", t.name))
        }
        agent::view::Effect::RuleForRepo {
            session: (agent, session_id),
            topic,
        } => {
            let t = service::ensure_topic(ctx, &topic).map_err(|e| err(&e))?;
            let (cwd, remote, private) = agent::service::place(ctx.db.conn(), agent, &session_id)
                .map_err(|e| err(&e))?
                .ok_or_else(|| "that session is gone".to_owned())?;
            if private || cwd.is_empty() {
                return Err("a private session has no directory for a rule".to_owned());
            }
            let home = crate::compose::home();
            let tx = ctx.db.conn_mut().transaction().map_err(|e| err(&e))?;
            matching::service::add_repo_rule(
                &tx,
                &cwd,
                remote.as_deref(),
                t.id.0,
                now.as_millisecond(),
            )
            .map_err(|e| err(&e))?;
            let sensors = crate::sensorlog::sensors_dir().ok();
            crate::compose::after_rules_change(&tx, &home, now, false, sensors.as_deref())
                .map_err(|e| err(&e))?;
            tx.commit().map_err(|e| err(&e))?;
            Ok(format!("rule saved: this repo → {}", t.name))
        }
        _ => Ok(String::new()),
    }
}

/// One idle tick: ingest and start a calendar sync when due, reload after either or once
/// a calendar sync ended, reload so CLI changes from other terminals and day
/// rollover show up, and pick up a finished update check. Sort cards (and the Today
/// banner) are recomputed only after an ingest.
fn on_idle(ctx: &mut Ctx, app: &mut App, ingest: &mut IngestTimer, dirs: &compose::Dirs) {
    let due = ingest.due(ctx.clock.now().utc.as_millisecond());
    let synced = calendar_tick(ctx, &mut app.calendar_sync, due);
    if due {
        let report = compose::ingest_all(ctx, dirs);
        if let Some(p) = report.problems.into_iter().next() {
            view::update(&mut app.today, Msg::Failed(p));
        }
        reload(ctx, app);
    } else if synced {
        reload(ctx, app);
    } else {
        reload_tick(ctx, app);
    }
    if app
        .update_check
        .as_ref()
        .is_some_and(std::thread::JoinHandle::is_finished)
        && let Some(h) = app.update_check.take()
    {
        app.update = h.join().ok().flatten().or(app.update.take());
    }
}

fn run_lane_effect(ctx: &mut Ctx, effect: agent::view::Effect) -> agent::view::Msg {
    match lane_effect(ctx, effect) {
        Ok(m) => agent::view::Msg::Done(m),
        Err(m) => agent::view::Msg::Failed(m),
    }
}

/// Next (or previous) live tab.
fn step(tab: usize, forward: bool) -> usize {
    let i = LIVE_TABS.iter().position(|t| *t == tab).unwrap_or(0);
    let n = LIVE_TABS.len();
    let j = if forward {
        (i + 1) % n
    } else {
        (i + n - 1) % n
    };
    LIVE_TABS.get(j).copied().unwrap_or(TODAY)
}

/// Reload the active tab only, sort cards included: on entering a tab, after an
/// effect and after an ingest.
fn reload(ctx: &mut Ctx, app: &mut App) {
    if app.tab == SORT {
        reload_sort(ctx, app);
        return;
    }
    reload_view(ctx, app);
    if app.tab == TODAY {
        // Best effort: a failure hides the banner.
        let cards = compose::sort_cards(ctx).unwrap_or_default();
        app.today.to_sort = (cards.len(), cards.iter().map(|c| c.seconds).sum());
    }
}

/// Idle-tick reload: Today and Week as before, but the Sort tab and the cached banner
/// are left alone (cards cost an attribution rebuild).
fn reload_tick(ctx: &mut Ctx, app: &mut App) {
    if app.tab != SORT {
        reload_view(ctx, app);
    }
}

/// Today or Week, without sort cards.
fn reload_view(ctx: &mut Ctx, app: &mut App) {
    if app.tab == WEEK {
        let today = day_of(ctx.clock.now(), ctx.config.day_cutoff);
        let msg = match report::logic::parse_range(Some("week"), today)
            .and_then(|r| compose::report(ctx, r))
        {
            Ok(r) => report::view::Msg::Loaded(r),
            Err(e) => report::view::Msg::Failed(e.to_string()),
        };
        let _ = report::view::update(&mut app.week, msg);
        let days: Vec<Day> = app
            .week
            .reports
            .as_ref()
            .map_or_else(Vec::new, |r| r.iter().map(|d| d.day).collect());
        // Best effort: an unreadable lock shows no marker.
        app.week.locked = days
            .iter()
            .map(|d| tidy::service::is_locked(ctx, *d).unwrap_or(false))
            .collect();
        if app.week.selected.is_none() {
            app.week.selected = Some(days.iter().position(|d| *d == today).unwrap_or(0));
        }
        return;
    }
    // Best effort: a failed rebuild shows the last stored blocks.
    let days = compose::open_days(ctx);
    let _ = compose::refresh(ctx, &days);
    let msg = match load_today(ctx) {
        Ok(t) => {
            // The lane is best effort; a failure leaves it empty.
            let day = day_of(t.now, ctx.config.day_cutoff);
            let names = |id: i64| {
                t.topics
                    .iter()
                    .find(|x| x.id.0 == id)
                    .map(|x| x.name.clone())
            };
            app.lane.rows = agent::service::day(ctx, day, &names).unwrap_or_default();
            app.lane.topics = t.topics.iter().map(|x| x.name.clone()).collect();
            app.lane.loaded();
            Msg::Loaded(t)
        }
        Err(e) => Msg::Failed(e),
    };
    view::update(&mut app.today, msg);
    // Only the nudge exists so far; plan 03's sort banner shares this line and loses.
    app.today.banner = compose::nudge_banner(ctx);
}

fn reload_sort(ctx: &mut Ctx, app: &mut App) {
    let days = compose::open_days(ctx);
    let _ = compose::refresh(ctx, &days);
    let msg = match (compose::sort_cards(ctx), service::today(ctx)) {
        (Ok(cards), Ok(t)) => sort_view::Msg::Loaded {
            cards,
            topics: t.topics,
            recent: t.recent,
        },
        (Err(e), _) => sort_view::Msg::Failed(e.to_string()),
        (_, Err(e)) => sort_view::Msg::Failed(e.to_string()),
    };
    sort_view::update(&mut app.sort, msg);
    if app.sort.in_blocked() {
        let msg = match compose::blocked(ctx).and_then(|(entries, _)| {
            Ok(blocked_view::Msg::Loaded {
                entries,
                hidden: compose::hidden_blocked(ctx)?,
                offset: ctx.clock.now().offset,
            })
        }) {
            Ok(m) => m,
            Err(e) => blocked_view::Msg::Failed(e.to_string()),
        };
        sort_view::update(&mut app.sort, sort_view::Msg::Blocked(msg));
    }
}

/// Today's read model with rows taken from the effective (overridden) spans.
fn load_today(ctx: &Ctx) -> Result<service::Today, String> {
    let mut today = service::today(ctx).map_err(|e| e.to_string())?;
    today.status = review::service::status(ctx).map_err(|e| e.to_string())?;
    today.context_hint = compose::active_hint(ctx).map_err(|e| e.to_string())?;
    let day = day_of(today.now, ctx.config.day_cutoff);
    today.locked = tidy::service::is_locked(ctx, day).map_err(|e| e.to_string())?;
    let spans = review::service::rows(ctx).map_err(|e| e.to_string())?;
    let cutoff = ctx.config.day_cutoff;
    let day = day_of(today.now, cutoff);
    let running = today.status.is_some();
    let name = |slot: Slot| match slot {
        Slot::Topic(id) => Some(today.topics.iter().find(|t| t.id == id).cloned().unwrap_or(
            Topic {
                id,
                name: format!("#{}", id.0),
            },
        )),
        Slot::Break => None,
    };
    let mut rows: Vec<TodayRow> = spans
        .iter()
        .filter(|s| day_of(s.end, cutoff) == day)
        .map(|s| TodayRow {
            what: name(s.what),
            agent: false,
            start: s.start,
            end: Some(s.end),
            notes: Vec::new(),
            seconds: None,
            active_seconds: None,
            parts: Vec::new(),
            auto: None,
        })
        .collect();
    // One row per Claude session for agent-only time, next to the breaks it overlaps.
    let blocks =
        attribution::service::blocks(ctx.db.conn(), day, day).map_err(|e| e.to_string())?;
    let lanes = agent::service::day(ctx, day, &|_| None).map_err(|e| e.to_string())?;
    let agent_only: Vec<agent::logic::AgentOnly> = blocks
        .iter()
        .filter(|b| b.agent_only)
        .map(|b| (b.start, b.end, b.topic, b.share_seconds))
        .collect();
    rows.extend(
        agent::session_rows(&lanes, &agent_only)
            .into_iter()
            .map(|r| TodayRow {
                what: r.topic_id.and_then(|id| name(Slot::Topic(TopicId(id)))),
                agent: true,
                start: r.start,
                end: Some(r.end),
                notes: Vec::new(),
                seconds: Some(r.seconds),
                active_seconds: Some(r.active_seconds),
                parts: r.parts,
                auto: None,
            }),
    );
    rows.extend(auto_rows(&blocks, &spans, &name));
    rows.sort_by_key(|r| (r.start.utc, r.agent));
    if running
        && let Some(last) = rows.iter_mut().rev().find(|r| !r.agent && r.auto.is_none())
        && last.end.is_some_and(|e| e.utc == today.now.utc)
    {
        last.end = None;
    }
    let notes = service::notes(ctx.db.conn()).map_err(|e| e.to_string())?;
    let hinted = attribution::service::hinted(ctx.db.conn(), day).map_err(|e| e.to_string())?;
    compose::attach_notes(&mut rows, &blocks, &notes, &hinted, day, cutoff, today.now);
    let branch = compose::branch_notes(ctx, &[day]).map_err(|e| e.to_string())?;
    compose::attach_topic_notes(&mut rows, &branch, day, today.now);
    today.rows = rows;
    Ok(today)
}

/// Rows for foreground time that rules or a hint attributed outside every timer span
/// (the timer owns overlap), folded by [`attribution::display_blocks`]. Labels are topic
/// names or "unsorted", never window text. Display only: not editable (`auto`).
fn auto_rows(
    blocks: &[attribution::Block],
    spans: &[review::Span],
    name: &dyn Fn(Slot) -> Option<Topic>,
) -> Vec<TodayRow> {
    let outside: Vec<attribution::Block> = blocks
        .iter()
        .filter(|b| !b.agent_only)
        .filter(|b| {
            !spans.iter().any(|s| {
                s.what != Slot::Break && s.start.utc < b.end.utc && b.start.utc < s.end.utc
            })
        })
        .cloned()
        .collect();
    attribution::display_blocks(
        &outside,
        attribution::ABSORB_MAX_S,
        attribution::MIN_BLOCK_S,
    )
    .into_iter()
    .map(|d| TodayRow {
        what: d.block.topic.and_then(|id| name(Slot::Topic(TopicId(id)))),
        agent: false,
        start: d.block.start,
        end: Some(d.block.end),
        notes: Vec::new(),
        seconds: Some(d.block.share_seconds + d.absorbed_s),
        active_seconds: None,
        parts: Vec::new(),
        auto: Some(if d.absorbed_s == 0 { d.short_count } else { 0 }),
    })
    .collect()
}

fn span_at(
    ctx: &Ctx,
    start: crate::core::time::Instant,
) -> Result<(review::Span, Option<review::Span>), String> {
    // Same rows as Today shows, so an edit acts on the whole visible row.
    let spans = review::service::rows(ctx).map_err(|e| e.to_string())?;
    let i = spans
        .iter()
        .position(|s| s.start.utc == start.utc)
        .ok_or_else(|| "that row changed; try again".to_owned())?;
    Ok((spans[i], spans.get(i + 1).copied()))
}

fn edit_effect(ctx: &mut Ctx, effect: Effect) -> Result<String, String> {
    let now = ctx.clock.now();
    let err = |e: &dyn std::fmt::Display| e.to_string();
    match effect {
        Effect::Undo => undo_line(ctx),
        Effect::Reassign { start, topic } => {
            let (span, _) = span_at(ctx, start)?;
            let slot = match topic {
                Some(n) => Slot::Topic(service::ensure_topic(ctx, &n).map_err(|e| err(&e))?.id),
                None => Slot::Break,
            };
            review::service::set_slot(ctx, span.start, span.end, slot).map_err(|e| err(&e))?;
            Ok("reassigned".to_owned())
        }
        Effect::Insert(text) => {
            let (s, e, name) =
                logic::parse_insert(&text, now, ctx.config.day_cutoff).map_err(|e| err(&e))?;
            review::service::insert(ctx, s, e, name).map_err(|e| err(&e))?;
            Ok("inserted (u to undo)".to_owned())
        }
        Effect::Delete { start } => {
            let (span, _) = span_at(ctx, start)?;
            review::service::delete(ctx, &span).map_err(|e| err(&e))?;
            Ok("deleted (u to undo)".to_owned())
        }
        Effect::DropAgent { parts } => {
            review::service::drop_agent_parts(ctx, &parts).map_err(|e| err(&e))?;
            Ok("agent time dropped (u to undo)".to_owned())
        }
        Effect::MergeNext { start } => {
            let (span, next) = span_at(ctx, start)?;
            let next = next.ok_or_else(|| "no next row to merge".to_owned())?;
            review::service::merge_next(ctx, &span, &next).map_err(|e| err(&e))?;
            Ok("merged".to_owned())
        }
        Effect::Cut { start, at } => {
            let (span, _) = span_at(ctx, start)?;
            let at = logic::parse_clock_after(&at, span.start, now).map_err(|e| err(&e))?;
            review::service::cut(ctx, &span, at).map_err(|e| err(&e))?;
            Ok("split".to_owned())
        }
        Effect::Edit { start, text } => {
            let (span, _) = span_at(ctx, start)?;
            let (s, e) = text
                .split_once('-')
                .ok_or_else(|| format!("`{text}` is not HH:MM-HH:MM"))?;
            let s = logic::parse_past(s, now, ctx.config.day_cutoff).map_err(|e| err(&e))?;
            let e = logic::parse_clock_after(e, s, now).map_err(|e| err(&e))?;
            review::service::edit(ctx, &span, s, e).map_err(|e| err(&e))?;
            Ok("edited".to_owned())
        }
        Effect::EndAt(text) => {
            let Some(Status::Running { since, .. }) =
                review::service::status(ctx).map_err(|e| err(&e))?
            else {
                return Err("no timer running".to_owned());
            };
            let at = match text {
                Some(t) => logic::parse_clock_after(&t, since, now).map_err(|e| err(&e))?,
                None => service::overnight_hint(ctx)
                    .map_err(|e| err(&e))?
                    .ok_or_else(|| "type the end time, e.g. 18:30".to_owned())?,
            };
            review::service::stop_at(ctx, at).map_err(|e| err(&e))?;
            Ok(format!(
                "ended at {}",
                at.offset.to_datetime(at.utc).strftime("%H:%M")
            ))
        }
        _ => Ok(String::new()),
    }
}

/// Rename from the picker; a taken name comes back as a merge question.
fn rename_effect(ctx: &mut Ctx, id: TopicId, name: &str, merge: bool) -> Msg {
    let merge_fn: Option<&service::MergeFn<'_>> = merge.then_some(&compose::merge_topic);
    match service::rename(ctx, id, name, merge_fn) {
        Ok(service::Renamed::Renamed { from, to }) => {
            Msg::Done(format!("renamed {from} → {}", to.name))
        }
        Ok(service::Renamed::Merged { from, into }) => {
            Msg::Done(format!("merged {from} into {}", into.name))
        }
        Ok(service::Renamed::Conflict { into }) => Msg::ConfirmMerge {
            id,
            name: name.to_owned(),
            into: into.name,
        },
        Err(e) => Msg::Failed(e.to_string()),
    }
}

fn run_effect(ctx: &mut Ctx, effect: Effect) -> Msg {
    let done = match effect {
        Effect::None => return Msg::Done(String::new()),
        Effect::Start(t) => service::start(ctx, t.as_deref()).map(|s| match s {
            Started::New(t) => format!("started new topic {}", t.name),
            Started::Merged { from, to } => {
                format!("{from} was merged into {}, started {}", to.name, to.name)
            }
            Started::Resumed(t) => format!("resumed {}", t.name),
            Started::Switched { from, to } => format!("switched {} → {}", from.name, to.name),
            Started::AlreadyRunning { topic, .. } => format!("{} already running", topic.name),
        }),
        Effect::Stop => service::stop(ctx).map(|s| match s {
            Stopped::Stopped { topic, .. } => format!("stopped {}", topic.name),
            Stopped::NothingRunning => "nothing running".to_owned(),
        }),
        Effect::ToggleBreak => service::take_break(ctx, None, None).map(|b| match b {
            Breaked::Started { .. } => "break started".to_owned(),
            Breaked::Ended { .. } => "break ended".to_owned(),
            Breaked::Recorded { .. } => "break recorded".to_owned(),
        }),
        Effect::Note(t) => service::note(ctx, None, &t).map(|_| "note saved".to_owned()),
        Effect::Hint { topic, note } => {
            review::service::hint(ctx, &topic, note.as_deref()).map(|t| format!("hint: {}", t.name))
        }
        Effect::EndHint => compose::end_hint(ctx).map(|t| format!("hint {} ended", t.name)),
        Effect::RenameTopic { id, name, merge } => return rename_effect(ctx, id, &name, merge),
        other => {
            return match edit_effect(ctx, other) {
                Ok(m) => Msg::Done(m),
                Err(m) => Msg::Failed(m),
            };
        }
    };
    match done {
        Ok(m) => Msg::Done(m),
        Err(e) => Msg::Failed(e.to_string()),
    }
}

fn hint_line(hints: &[(&str, &str)]) -> Line<'static> {
    let mut spans = Vec::new();
    for (key, what) in hints {
        spans.push(Span::styled(
            (*key).to_owned(),
            Style::default().add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(format!(" {what}  ")));
    }
    Line::from(spans)
}

fn draw(frame: &mut Frame, app: &App) {
    let [tabs, body, hints] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    let mut spans = Vec::new();
    for (i, name) in TABS.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(" · "));
        }
        let style = if i == app.tab {
            Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        };
        spans.push(Span::styled(*name, style));
    }
    if let Some(u) = &app.update {
        spans.push(Span::raw("   "));
        spans.push(Span::styled(
            u.as_str(),
            Style::default().add_modifier(Modifier::BOLD),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), tabs);
    let view_hints = if app.tab == SORT {
        sort_view::draw(&app.sort, frame, body);
        if app.sort.in_blocked() {
            blocked_view::HINTS
        } else {
            sort_view::HINTS
        }
    } else if app.tab == WEEK {
        report::view::draw(&app.week, frame, body);
        report::view::HINTS
    } else {
        let lane_h = app.lane.height().min(body.height / 2);
        let [rows, lane] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(lane_h)]).areas(body);
        view::draw(&app.today, frame, rows);
        agent::view::draw(&app.lane, frame, lane);
        HINTS
    };
    let view_hints = if let Some(st) = &app.tidy {
        tidy_view::draw(st, frame, body);
        tidy_view::HINTS
    } else {
        view_hints
    };
    // Globals first: on a narrow terminal the end of the line is cut, never `? help`.
    let all: Vec<(&str, &str)> = GLOBAL_HINTS.iter().chain(view_hints).copied().collect();
    frame.render_widget(Paragraph::new(hint_line(&all)), hints);
    if app.help {
        draw_help(frame);
    }
}

fn draw_help(frame: &mut Frame) {
    let lines = [
        "s      start / switch (Enter on empty = last topic)",
        "S      stop",
        "b      break on / off",
        "n      add a note",
        "h      context hint: topic + note (h again = end hint)",
        "i      insert a past entry HH:MM-HH:MM topic",
        "j k    select row (↑ ↓ too); j at the end enters lane",
        "a r    in lane: pick topic, r = always this repo",
        "Enter  in lane: accept the suggested repo topic (and rule)",
        "a      reassign row (Enter on empty = break)",
        "e      edit row times HH:MM-HH:MM",
        "d      delete row",
        "m      merge row with the next",
        "c      split row at HH:MM",
        "F2     in a picker: rename topic (taken name = merge, no undo)",
        "u      undo last edit; on a locked day (Week, tidy): unlock it",
        "E      end running timer at last activity or HH:MM",
        "T      tidy: Today = nudged day or today; Week = selected",
        "L      lock that day (approve, not after today); h l pick on Week",
        "t b l  in tidy, on a gap: topic (Enter empty = guess), break, leave",
        "d      in tidy: drop agent time inside idle",
        "w → W  on Sort: work (W = fallback); h ← hobby; b blocked",
        "z u B  on Sort: later; undo an answer of this visit; Blocked list",
        "e x H  in Blocked: edit, unblock (y confirms), hide / unhide",
        "Tab    switch Sort / Today / Week (or 1, 2, 3)",
        "Esc    cancel input",
        "q      quit (timer keeps running)",
        "Ctrl-C quit",
        "?      toggle this help",
    ];
    let area = frame.area();
    let w = 60.min(area.width);
    let h = (u16::try_from(lines.len()).unwrap_or(u16::MAX) + 2).min(area.height);
    let r = ratatui::layout::Rect {
        x: area.x + area.width.saturating_sub(w) / 2,
        y: area.y + area.height.saturating_sub(h) / 2,
        width: w,
        height: h,
    };
    frame.render_widget(Clear, r);
    frame.render_widget(
        Paragraph::new(lines.iter().map(|l| Line::raw(*l)).collect::<Vec<_>>())
            .block(Block::default().borders(Borders::ALL).title(" Keys ")),
        r,
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn mem_ctx() -> Ctx {
        Ctx {
            db: crate::core::db::open_in_memory().unwrap(),
            clock: Box::new(crate::core::time::FixedClock(at(0))),
            config: crate::core::config::Config::default(),
        }
    }

    #[test]
    fn idle_tick_keeps_cached_banner_and_cards() {
        let mut ctx = mem_ctx();
        let mut app = App::new(TODAY);
        app.today.to_sort = (99, 1);
        reload_tick(&mut ctx, &mut app);
        assert_eq!(app.today.to_sort, (99, 1), "tick does not recompute cards");
        reload(&mut ctx, &mut app);
        assert_eq!(app.today.to_sort, (0, 0));
        let mut app = App::new(SORT);
        app.sort.cards = vec![review::Card {
            key: "app:x".to_owned(),
            label: "x".to_owned(),
            seconds: 600,
            days: 1,
        }];
        reload_tick(&mut ctx, &mut app);
        assert_eq!(app.sort.cards.len(), 1, "tick leaves Sort alone");
    }

    #[test]
    fn quitting_runs_pending_scrubs_even_on_error() {
        let mut ctx = mem_ctx();
        compose::answer(&mut ctx, None, "app:zzapp", review::Answer::Blocked).unwrap();
        let r = finish(&mut ctx, Err("loop failed".into()));
        assert!(r.is_err());
        assert_eq!(review::service::pending_scrubs(ctx.db.conn()).unwrap(), 0);
    }

    #[test]
    fn leaving_sort_tab_runs_pending_scrubs() {
        let mut ctx = Ctx {
            db: crate::core::db::open_in_memory().unwrap(),
            clock: Box::new(crate::core::time::FixedClock(at(0))),
            config: crate::core::config::Config::default(),
        };
        compose::answer(&mut ctx, None, "app:zzapp", review::Answer::Blocked).unwrap();
        let pending = || review::service::pending_scrubs(ctx.db.conn()).unwrap();
        assert_eq!(pending(), 1);
        let mut app = App::new(SORT);
        switch_tab(&mut ctx, &mut app, SORT);
        assert_eq!(
            review::service::pending_scrubs(ctx.db.conn()).unwrap(),
            1,
            "staying on Sort keeps undo possible"
        );
        switch_tab(&mut ctx, &mut app, TODAY);
        assert_eq!(review::service::pending_scrubs(ctx.db.conn()).unwrap(), 0);
    }

    /// The only unit test that starts a background sync: the in-process sync flag is
    /// global to this test binary.
    #[test]
    fn tui_tick_spawns_one_sync() {
        let dir = std::env::temp_dir().join(format!("lt-tui-cal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = Ctx {
            db: crate::core::db::open(&dir.join("lazytrack.db")).unwrap(),
            clock: Box::new(crate::core::time::FixedClock(at(0))),
            config: crate::core::config::Config::default(),
        };
        // A port that takes the connection but never answers holds the sync.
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
        let mut slot = None;
        assert!(
            !calendar_tick(&ctx, &mut slot, false),
            "not due: nothing starts"
        );
        assert!(slot.is_none());
        assert!(!calendar_tick(&ctx, &mut slot, true));
        let first = slot.as_ref().unwrap().thread().id();
        assert!(!calendar_tick(&ctx, &mut slot, true));
        assert_eq!(
            slot.as_ref().unwrap().thread().id(),
            first,
            "one sync at a time"
        );
        drop(held);
        while !slot.as_ref().unwrap().is_finished() {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            calendar_tick(&ctx, &mut slot, false),
            "an ended sync asks for a reload"
        );
        assert!(slot.is_none());
        let src = calendar::source(ctx.db.conn(), id).unwrap().unwrap();
        assert_eq!(src.last_status.as_deref(), Some("offline"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tick_ingests_at_most_once_a_minute() {
        let every = i64::try_from(INGEST_EVERY.as_millis()).unwrap();
        let mut t = IngestTimer::started(1_000);
        assert!(!t.due(1_000 + every - 1));
        assert!(t.due(1_000 + every));
        assert!(!t.due(1_000 + every + 1_000), "once per interval");
        assert!(t.due(1_000 + 2 * every + 5));
        // A clock set back does not stall ingest for the size of the jump.
        assert!(t.due(0));
    }

    fn at(s: i64) -> crate::core::time::Instant {
        crate::core::time::Instant {
            utc: jiff::Timestamp::from_second(1_800_000_000 + s).unwrap(),
            offset: jiff::tz::Offset::UTC,
        }
    }

    fn blk(topic: i64, s: i64, e: i64) -> attribution::Block {
        attribution::Block {
            day: crate::core::time::day_of(at(s), crate::core::time::DEFAULT_DAY_CUTOFF),
            start: at(s),
            end: at(e),
            topic: Some(topic),
            share_seconds: e - s,
            agent_only: false,
        }
    }

    fn named(slot: Slot) -> Option<Topic> {
        match slot {
            Slot::Topic(id) => Some(Topic {
                id,
                name: format!("t{}", id.0),
            }),
            Slot::Break => None,
        }
    }

    #[test]
    fn auto_rows_skip_time_a_timer_span_owns() {
        let span = review::Span {
            what: Slot::Topic(TopicId(9)),
            start: at(0),
            end: at(700),
        };
        let blocks = [blk(1, 100, 400), blk(1, 800, 1200)];
        let rows = auto_rows(&blocks, &[span], &named);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].start, at(800));
    }
}
