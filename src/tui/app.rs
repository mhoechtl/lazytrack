//! Terminal setup, event loop, tabs, hint bar and help overlay.
//! Every effect commits through `tracking::service`; the TUI keeps no unsaved state.

use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::core::ctx::Ctx;
use crate::features::tracking::service::{self, Breaked, Started, Stopped};
use crate::features::tracking::view::{self, Effect, HINTS, Msg, State};

const TABS: &[&str] = &["Inbox", "Today", "Week", "Rules"];
const ACTIVE_TAB: usize = 1;
const GLOBAL_HINTS: &[(&str, &str)] = &[("q", "quit"), ("?", "help")];
const TICK: Duration = Duration::from_secs(1);

/// Restores the terminal on every exit path, including `?` errors.
struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        ratatui::restore();
    }
}

/// Open the TUI and run until quit. `ratatui::init` also installs a panic hook
/// that restores the terminal.
pub fn run(ctx: &mut Ctx) -> Result<(), Box<dyn std::error::Error>> {
    let mut terminal = ratatui::init();
    let _restore = Restore;
    let mut state = State::new();
    let mut help = false;
    reload(ctx, &mut state);
    loop {
        terminal.draw(|f| draw(f, &state, help))?;
        if !event::poll(TICK)? {
            // Reload so CLI changes from other terminals and day rollover show up.
            reload(ctx, &mut state);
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
        if help {
            // Any key closes help; it never leaks through to the view.
            help = false;
            continue;
        }
        if !state.is_typing() {
            match key.code {
                KeyCode::Char('q') => return Ok(()),
                KeyCode::Char('?') => {
                    help = !help;
                    continue;
                }
                _ => {}
            }
        }
        let effect = view::update(&mut state, Msg::Key(key));
        if effect != Effect::None {
            let msg = run_effect(ctx, effect);
            view::update(&mut state, msg);
            reload(ctx, &mut state);
        }
    }
}

fn reload(ctx: &Ctx, state: &mut State) {
    let msg = match service::today(ctx) {
        Ok(t) => Msg::Loaded(t),
        Err(e) => Msg::Failed(e.to_string()),
    };
    view::update(state, msg);
}

fn run_effect(ctx: &mut Ctx, effect: Effect) -> Msg {
    let done = match effect {
        Effect::None => return Msg::Done(String::new()),
        Effect::Start(t) => service::start(ctx, t.as_deref()).map(|s| match s {
            Started::New(t) => format!("started new topic {}", t.name),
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

fn draw(frame: &mut Frame, state: &State, help: bool) {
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
        let style = if i == ACTIVE_TAB {
            Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        };
        spans.push(Span::styled(*name, style));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), tabs);
    view::draw(state, frame, body);
    let all: Vec<(&str, &str)> = HINTS.iter().chain(GLOBAL_HINTS).copied().collect();
    frame.render_widget(Paragraph::new(hint_line(&all)), hints);
    if help {
        draw_help(frame);
    }
}

fn draw_help(frame: &mut Frame) {
    let lines = [
        "s      start / switch (Enter on empty = last topic)",
        "S      stop",
        "b      break on / off",
        "n      add a note",
        "↑ ↓    move in picker",
        "Esc    cancel input",
        "q      quit (timer keeps running)",
        "Ctrl-C quit",
        "?      toggle this help",
    ];
    let area = frame.area();
    let w = 56.min(area.width);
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
