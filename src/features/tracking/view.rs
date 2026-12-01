//! Today view: Elm-style `State`, `Msg`, `Effect`, pure `update` and `draw`.
//! Effects are run by `tui::app`, which calls `service` and sends back `Loaded`.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};

use super::logic::{format_elapsed, rank_topics};
use super::model::Topic;
use super::service::{Status, Today};
use crate::core::time::Instant;

/// Keys this view handles in normal mode, for the hint bar.
pub const HINTS: &[(&str, &str)] = &[("s", "start"), ("S", "stop"), ("b", "break"), ("n", "note")];

pub enum Mode {
    Normal,
    Picker { input: String, selected: usize },
    Note { input: String },
}

pub struct State {
    pub today: Option<Today>,
    pub mode: Mode,
    pub message: Option<String>,
}

pub enum Msg {
    Key(KeyEvent),
    Loaded(Today),
    Done(String),
    Failed(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Start or switch; `None` resumes the last topic. A name is always exact or new.
    Start(Option<String>),
    Stop,
    ToggleBreak,
    Note(String),
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    #[must_use]
    pub fn new() -> Self {
        Self {
            today: None,
            mode: Mode::Normal,
            message: None,
        }
    }

    /// True while a text input has focus, so global letter keys must not fire.
    #[must_use]
    pub fn is_typing(&self) -> bool {
        !matches!(self.mode, Mode::Normal)
    }
}

/// One picker row: an existing topic, or the final "create" row.
enum Row<'a> {
    Topic(&'a Topic),
    New(&'a str),
}

fn picker_rows<'a>(today: Option<&'a Today>, input: &'a str) -> Vec<Row<'a>> {
    let mut rows: Vec<Row<'a>> = today
        .map_or_else(Vec::new, |t| rank_topics(input, &t.topics, &t.recent))
        .into_iter()
        .map(Row::Topic)
        .collect();
    let typed = input.trim();
    let exact = rows
        .iter()
        .any(|r| matches!(r, Row::Topic(t) if t.name.to_lowercase() == typed.to_lowercase()));
    if !typed.is_empty() && !exact {
        rows.push(Row::New(typed));
    }
    rows
}

pub fn update(state: &mut State, msg: Msg) -> Effect {
    match msg {
        Msg::Key(key) => on_key(state, key),
        Msg::Loaded(today) => {
            state.today = Some(today);
            Effect::None
        }
        Msg::Done(m) | Msg::Failed(m) => {
            state.message = Some(m);
            Effect::None
        }
    }
}

fn on_key(state: &mut State, key: KeyEvent) -> Effect {
    let mode = std::mem::replace(&mut state.mode, Mode::Normal);
    match mode {
        Mode::Normal => match key.code {
            KeyCode::Char('s') => {
                state.mode = Mode::Picker {
                    input: String::new(),
                    selected: 0,
                };
                Effect::None
            }
            KeyCode::Char('S') => Effect::Stop,
            KeyCode::Char('b') => Effect::ToggleBreak,
            KeyCode::Char('n') => {
                state.mode = Mode::Note {
                    input: String::new(),
                };
                Effect::None
            }
            _ => Effect::None,
        },
        Mode::Picker {
            mut input,
            mut selected,
        } => {
            match key.code {
                KeyCode::Esc => return Effect::None,
                KeyCode::Enter => return pick(state.today.as_ref(), &input, selected),
                KeyCode::Char(c) => {
                    input.push(c);
                    selected = 0;
                }
                KeyCode::Backspace => {
                    input.pop();
                    selected = 0;
                }
                KeyCode::Up => selected = selected.saturating_sub(1),
                KeyCode::Down => {
                    let len = picker_rows(state.today.as_ref(), &input).len();
                    selected = (selected + 1).min(len.saturating_sub(1));
                }
                _ => {}
            }
            state.mode = Mode::Picker { input, selected };
            Effect::None
        }
        Mode::Note { mut input } => {
            match key.code {
                KeyCode::Esc => return Effect::None,
                KeyCode::Enter => {
                    let text = input.trim();
                    return if text.is_empty() {
                        Effect::None
                    } else {
                        Effect::Note(text.to_owned())
                    };
                }
                KeyCode::Char(c) => input.push(c),
                KeyCode::Backspace => {
                    input.pop();
                }
                _ => {}
            }
            state.mode = Mode::Note { input };
            Effect::None
        }
    }
}

fn pick(today: Option<&Today>, input: &str, selected: usize) -> Effect {
    if input.trim().is_empty() {
        return Effect::Start(None);
    }
    match picker_rows(today, input).get(selected) {
        Some(Row::Topic(t)) => Effect::Start(Some(t.name.clone())),
        _ => Effect::Start(Some(input.trim().to_owned())),
    }
}

fn hhmm(at: Instant) -> String {
    at.offset.to_datetime(at.utc).strftime("%H:%M").to_string()
}

fn header(today: Option<&Today>) -> Line<'static> {
    let Some(t) = today else {
        return Line::raw("Loading…");
    };
    match &t.status {
        Some(Status::Running { topic, since, .. }) => Line::from(vec![
            Span::styled(
                topic.name.clone(),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(
                "  {}",
                format_elapsed(since.utc.duration_until(t.now.utc))
            )),
        ]),
        Some(Status::OnBreak { since, .. }) => {
            Line::raw(format!("On break since {}", hhmm(*since)))
        }
        None => Line::styled("Not tracking", Style::default().add_modifier(Modifier::DIM)),
    }
}

fn timeline(t: &Today) -> Vec<ListItem<'static>> {
    t.rows
        .iter()
        .map(|r| {
            let end = r.end.map_or_else(|| "now  ".to_owned(), hhmm);
            let what = r.what.as_ref().map_or("break", |t| t.name.as_str());
            let len = format_elapsed(r.start.utc.duration_until(r.end.unwrap_or(t.now).utc));
            let style = if r.what.is_none() {
                Style::default().add_modifier(Modifier::DIM)
            } else {
                Style::default()
            };
            ListItem::new(Line::styled(
                format!("{}-{}  {what}  {len}", hhmm(r.start), end),
                style,
            ))
        })
        .collect()
}

/// Centred rect of at most `w` x `h`, clamped to `area`.
fn centred(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect {
        x: area.x + area.width.saturating_sub(w) / 2,
        y: area.y + area.height.saturating_sub(h) / 2,
        width: w,
        height: h,
    }
}

pub fn draw(state: &State, frame: &mut Frame, area: Rect) {
    let [head, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(area);
    frame.render_widget(Paragraph::new(header(state.today.as_ref())), head);
    if let Some(t) = &state.today {
        let items = timeline(t);
        let mut list = ListState::default();
        if !items.is_empty() {
            // Selecting the last row keeps the newest entry in view.
            list.select(Some(items.len() - 1));
        }
        frame.render_stateful_widget(List::new(items), body, &mut list);
    }
    if let Some(m) = &state.message {
        frame.render_widget(Paragraph::new(m.as_str()), foot);
    }
    match &state.mode {
        Mode::Normal => {}
        Mode::Picker { input, selected } => draw_picker(state, frame, area, input, *selected),
        Mode::Note { input } => {
            let r = centred(area, 60, 3);
            frame.render_widget(Clear, r);
            frame.render_widget(
                Paragraph::new(format!("{input}▏"))
                    .block(Block::default().borders(Borders::ALL).title(" Note ")),
                r,
            );
        }
    }
}

fn draw_picker(state: &State, frame: &mut Frame, area: Rect, input: &str, selected: usize) {
    let r = centred(area, 50, 14);
    frame.render_widget(Clear, r);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Start (Enter on empty = last topic) ");
    let inner = block.inner(r);
    frame.render_widget(block, r);
    let [line, rest] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(inner);
    frame.render_widget(Paragraph::new(format!("> {input}▏")), line);
    let items: Vec<ListItem> = picker_rows(state.today.as_ref(), input)
        .into_iter()
        .map(|row| match row {
            Row::Topic(t) => ListItem::new(t.name.clone()),
            Row::New(n) => ListItem::new(format!("+ new \"{n}\"")),
        })
        .collect();
    let mut list = ListState::default();
    if !items.is_empty() && !input.trim().is_empty() {
        list.select(Some(selected.min(items.len() - 1)));
    }
    frame.render_stateful_widget(
        List::new(items).highlight_style(Style::default().add_modifier(Modifier::REVERSED)),
        rest,
        &mut list,
    );
}
