//! Agent lane under the Today view: one line per session. `a` picks a topic for a
//! session, then `r` makes it a rule for the repo. Enter on an unsorted session with a
//! suggested repo topic does both at once.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::model::{Agent, LaneRow};

/// A session is named by its agent and the agent's session id.
pub type SessionKey = (Agent, String);
use crate::core::time::Instant;

/// Most session lines shown; the rest are summarised in the header.
pub const MAX_ROWS: usize = 6;

/// Input state of the lane.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Normal,
    /// Typing a topic name for the selected session.
    Assign { session: SessionKey, input: String },
}

#[derive(Debug, Default)]
pub struct State {
    pub rows: Vec<LaneRow>,
    /// Topic names for Tab completion, oldest first.
    pub topics: Vec<String>,
    /// Keys go to the lane, not the timeline.
    pub focused: bool,
    pub selected: usize,
    pub mode: Mode,
    /// Session and topic just assigned; `r` turns it into a repo rule.
    pub offer: Option<(SessionKey, String)>,
    pub message: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Leave the lane (back to the timeline).
    Blur,
    /// Pick this topic (exact name, or new) for one session.
    AssignSession {
        session: SessionKey,
        topic: String,
    },
    /// Always use this topic for the session's repo.
    RuleForRepo {
        session: SessionKey,
        topic: String,
    },
}

pub enum Msg {
    Key(KeyEvent),
    Done(String),
    Failed(String),
}

impl State {
    /// True while a text input has focus, so global letter keys must not fire.
    #[must_use]
    pub fn is_typing(&self) -> bool {
        self.mode != Mode::Normal
    }

    /// Move focus into the lane, on its first row.
    pub fn focus(&mut self) {
        self.focused = !self.rows.is_empty();
        self.selected = 0;
    }

    /// Clamp the selection after a reload.
    pub fn loaded(&mut self) {
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        if self.rows.is_empty() {
            self.focused = false;
        }
    }

    /// Lines the lane needs: 0 without sessions, else a header plus capped rows.
    #[must_use]
    pub fn height(&self) -> u16 {
        if self.rows.is_empty() {
            0
        } else {
            u16::try_from(self.rows.len().min(MAX_ROWS) + 1).unwrap_or(0)
        }
    }
}

pub fn update(state: &mut State, msg: Msg) -> Effect {
    match msg {
        Msg::Key(key) => on_key(state, key),
        Msg::Done(m) => {
            state.message = Some(m);
            Effect::None
        }
        Msg::Failed(m) => {
            state.offer = None;
            state.message = Some(m);
            Effect::None
        }
    }
}

fn on_key(state: &mut State, key: KeyEvent) -> Effect {
    let offer = state.offer.take();
    match std::mem::take(&mut state.mode) {
        Mode::Assign { session, mut input } => match key.code {
            KeyCode::Esc => Effect::None,
            KeyCode::Enter if input.trim().is_empty() => Effect::None,
            KeyCode::Enter => {
                let topic = input.trim().to_owned();
                state.offer = Some((session.clone(), topic.clone()));
                Effect::AssignSession { session, topic }
            }
            KeyCode::Tab => {
                let typed = crate::core::fold_name(input.trim());
                if let Some(t) = state
                    .topics
                    .iter()
                    .find(|t| crate::core::fold_name(t).starts_with(&typed))
                {
                    input.clone_from(t);
                }
                state.mode = Mode::Assign { session, input };
                Effect::None
            }
            KeyCode::Backspace => {
                input.pop();
                state.mode = Mode::Assign { session, input };
                Effect::None
            }
            KeyCode::Char(c) => {
                input.push(c);
                state.mode = Mode::Assign { session, input };
                Effect::None
            }
            _ => {
                state.mode = Mode::Assign { session, input };
                Effect::None
            }
        },
        Mode::Normal => match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                state.selected = (state.selected + 1).min(state.rows.len().saturating_sub(1));
                Effect::None
            }
            KeyCode::Char('k') | KeyCode::Up if state.selected == 0 => {
                state.focused = false;
                Effect::Blur
            }
            KeyCode::Char('k') | KeyCode::Up => {
                state.selected -= 1;
                Effect::None
            }
            KeyCode::Esc => {
                state.focused = false;
                Effect::Blur
            }
            KeyCode::Char('a') => {
                if let Some(r) = state.rows.get(state.selected) {
                    state.mode = Mode::Assign {
                        session: (r.agent, r.session_id.clone()),
                        input: String::new(),
                    };
                }
                Effect::None
            }
            KeyCode::Enter => match state.rows.get(state.selected) {
                Some(r) if !r.private => match &r.suggestion {
                    Some(topic) => Effect::RuleForRepo {
                        session: (r.agent, r.session_id.clone()),
                        topic: topic.clone(),
                    },
                    None => Effect::None,
                },
                _ => Effect::None,
            },
            KeyCode::Char('r') => match offer {
                Some((session, topic))
                    if state.rows.iter().any(|r| {
                        r.agent == session.0 && r.session_id == session.1 && !r.private
                    }) =>
                {
                    Effect::RuleForRepo { session, topic }
                }
                _ => Effect::None,
            },
            _ => Effect::None,
        },
    }
}

fn hhmm(i: Instant) -> String {
    i.offset.to_datetime(i.utc).strftime("%H:%M").to_string()
}

fn dur(secs: i64) -> String {
    format!("{}:{:02}", secs / 3600, secs % 3600 / 60)
}

fn row_line(r: &LaneRow, selected: bool) -> Line<'static> {
    let spans = r
        .spans
        .iter()
        .map(|(s, e)| format!("{}–{}", hhmm(*s), hhmm(*e)))
        .collect::<Vec<_>>()
        .join(" ");
    let mut parts = vec![
        Span::raw(format!("{:>5}  ", dur(r.active_seconds))),
        Span::styled(
            r.label.clone(),
            Style::default().add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(b) = &r.branch {
        parts.push(Span::styled(
            format!(" [{b}]"),
            Style::default().add_modifier(Modifier::DIM),
        ));
    }
    match (&r.topic, &r.suggestion) {
        (Some(t), _) => parts.push(Span::raw(format!("  → {t}"))),
        (None, Some(s)) => parts.push(Span::styled(
            format!("  ? {s} (Enter)"),
            Style::default().add_modifier(Modifier::DIM),
        )),
        (None, None) => parts.push(Span::raw("  ?")),
    }
    parts.push(Span::styled(
        format!("  {spans}"),
        Style::default().add_modifier(Modifier::DIM),
    ));
    let line = Line::from(parts);
    if selected {
        line.style(Style::default().add_modifier(Modifier::REVERSED))
    } else {
        line
    }
}

pub fn draw(state: &State, frame: &mut Frame, area: Rect) {
    if state.rows.is_empty() {
        return;
    }
    let total: i64 = state.rows.iter().map(|r| r.active_seconds).sum();
    let more = state.rows.len().saturating_sub(MAX_ROWS);
    let mut head = if more > 0 {
        format!("Claude  {}  (+{more} more)", dur(total))
    } else {
        format!("Claude  {}", dur(total))
    };
    if let Mode::Assign { input, .. } = &state.mode {
        head = format!("{head}  topic: {input}_  (Tab fill, Enter pick, Esc cancel)");
    } else if let Some(m) = &state.message {
        head = format!("{head}  {m}");
    }
    let mut lines = vec![Line::styled(
        head,
        Style::default().add_modifier(Modifier::BOLD),
    )];
    let first = (state.selected + 1).saturating_sub(MAX_ROWS);
    lines.extend(
        state
            .rows
            .iter()
            .enumerate()
            .skip(first)
            .take(MAX_ROWS)
            .map(|(i, r)| row_line(r, state.focused && i == state.selected)),
    );
    frame.render_widget(Paragraph::new(lines), area);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn row(suggestion: Option<&str>) -> LaneRow {
        LaneRow {
            agent: Agent::Claude,
            session_id: "s".to_owned(),
            label: "x".to_owned(),
            topic_id: None,
            topic: None,
            by_rule: false,
            private: false,
            branch: None,
            suggestion: suggestion.map(str::to_owned),
            spans: Vec::new(),
            active_seconds: 0,
        }
    }

    fn enter() -> Msg {
        Msg::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    }

    #[test]
    fn enter_accepts_the_suggested_repo_topic_as_a_repo_rule() {
        let mut st = State {
            rows: vec![row(Some("acme-api"))],
            focused: true,
            ..State::default()
        };
        assert_eq!(
            update(&mut st, enter()),
            Effect::RuleForRepo {
                session: (Agent::Claude, "s".to_owned()),
                topic: "acme-api".to_owned(),
            }
        );
        let mut st = State {
            rows: vec![row(None)],
            focused: true,
            ..State::default()
        };
        assert_eq!(
            update(&mut st, enter()),
            Effect::None,
            "no suggestion, no rule"
        );
    }
}
