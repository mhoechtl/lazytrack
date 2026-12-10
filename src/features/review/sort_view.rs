//! Sort tab (spec S6): one card at a time, answered with one key. Elm-style `State`,
//! `Msg`, `Effect`, pure `update` and `draw`; `tui::app` runs the effects through
//! `compose` and reloads. Cards show the domain or app class only, never a title.

use crossterm::event::{KeyCode, KeyEvent};
use jiff::SignedDuration;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};

use super::blocked_view;
use super::model::Answer;
use super::sort::Card;
use crate::features::tracking::logic::{format_elapsed, rank_topics};
use crate::features::tracking::{Topic, TopicId};

/// Keys this view handles, for the hint bar.
pub const HINTS: &[(&str, &str)] = &[
    ("w →", "work"),
    ("W", "work as fallback"),
    ("h ←", "hobby"),
    ("b", "blocked"),
    ("z", "later"),
    ("u", "undo"),
    ("B", "blocked list"),
];

/// Shown when no card is left.
pub const DONE: &str = "All sorted. Nothing to answer.";

#[derive(Debug, Default)]
pub enum Mode {
    #[default]
    Cards,
    /// Topic picker for a Work answer.
    Picker {
        /// The card the picker opened on; reloads may reorder the cards.
        key: String,
        input: String,
        selected: usize,
        fallback: bool,
    },
    /// The Blocked list (`B`), until Esc.
    Blocked(blocked_view::State),
}

#[derive(Debug, Default)]
pub struct State {
    /// Ranked cards; the first is the one on screen.
    pub cards: Vec<Card>,
    pub topics: Vec<Topic>,
    /// Topics from history, most recent first (picker order).
    pub recent: Vec<TopicId>,
    pub mode: Mode,
    pub message: Option<String>,
}

pub enum Msg {
    Key(KeyEvent),
    Loaded {
        cards: Vec<Card>,
        topics: Vec<Topic>,
        recent: Vec<TopicId>,
    },
    Done(String),
    Failed(String),
    Blocked(blocked_view::Msg),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Answer the card with this key.
    Answer(String, Answer),
    /// Work on a topic typed in the picker that does not exist yet.
    WorkNew {
        key: String,
        topic: String,
        fallback: bool,
    },
    /// Sort-only undo of the last answer.
    Undo,
    Reload,
    OpenBlocked,
    /// An effect of the Blocked list.
    Blocked(blocked_view::Effect),
}

impl State {
    /// True while a text input has focus, so global letter keys must not fire.
    #[must_use]
    pub fn is_typing(&self) -> bool {
        match &self.mode {
            Mode::Cards => false,
            Mode::Picker { .. } => true,
            Mode::Blocked(b) => b.is_typing(),
        }
    }

    /// The Blocked list is open.
    #[must_use]
    pub fn in_blocked(&self) -> bool {
        matches!(self.mode, Mode::Blocked(_))
    }
}

/// One picker row: an existing topic, or the final "create" row.
enum Row<'a> {
    Topic(&'a Topic),
    New(&'a str),
}

fn picker_rows<'a>(state: &'a State, input: &'a str) -> Vec<Row<'a>> {
    let mut rows: Vec<Row<'a>> = rank_topics(input, &state.topics, &state.recent)
        .into_iter()
        .map(Row::Topic)
        .collect();
    let typed = input.trim();
    let exact = rows
        .iter()
        .any(|r| matches!(r, Row::Topic(t) if t.name.eq_ignore_ascii_case(typed)));
    if !typed.is_empty() && !exact {
        rows.push(Row::New(typed));
    }
    rows
}

pub fn update(state: &mut State, msg: Msg) -> Effect {
    match msg {
        Msg::Key(key) => on_key(state, key),
        Msg::Loaded {
            cards,
            topics,
            recent,
        } => {
            state.cards = cards;
            state.topics = topics;
            state.recent = recent;
            Effect::None
        }
        Msg::Done(m) => {
            state.mode = match std::mem::take(&mut state.mode) {
                Mode::Picker { .. } => Mode::Cards,
                other => other,
            };
            state.message = (!m.is_empty()).then_some(m);
            Effect::None
        }
        Msg::Failed(m) => {
            state.message = Some(m);
            Effect::None
        }
        Msg::Blocked(m) => {
            if let Mode::Blocked(b) = &mut state.mode {
                blocked_view::update(b, m);
            }
            Effect::None
        }
    }
}

fn on_key(state: &mut State, key: KeyEvent) -> Effect {
    match &mut state.mode {
        Mode::Blocked(b) => match blocked_view::update(b, blocked_view::Msg::Key(key)) {
            blocked_view::Effect::None => Effect::None,
            blocked_view::Effect::Close => {
                state.mode = Mode::Cards;
                Effect::Reload
            }
            other => Effect::Blocked(other),
        },
        Mode::Picker { .. } => on_picker(state, key),
        Mode::Cards => on_card(state, key),
    }
}

fn on_card(state: &mut State, key: KeyEvent) -> Effect {
    if key.code == KeyCode::Char('B') {
        state.mode = Mode::Blocked(blocked_view::State::default());
        return Effect::OpenBlocked;
    }
    if key.code == KeyCode::Char('u') {
        return Effect::Undo;
    }
    let Some(card) = state.cards.first() else {
        return Effect::None;
    };
    let k = card.key.clone();
    state.message = None;
    let work = |fallback| Mode::Picker {
        key: k.clone(),
        input: String::new(),
        selected: 0,
        fallback,
    };
    match key.code {
        KeyCode::Char('w') | KeyCode::Right => {
            state.mode = work(false);
            Effect::None
        }
        KeyCode::Char('W') => {
            state.mode = work(true);
            Effect::None
        }
        KeyCode::Char('h') | KeyCode::Left => Effect::Answer(k, Answer::Hobby),
        KeyCode::Char('b') => Effect::Answer(k, Answer::Blocked),
        KeyCode::Char('z') => Effect::Answer(k, Answer::Later),
        _ => Effect::None,
    }
}

fn on_picker(state: &mut State, key: KeyEvent) -> Effect {
    let Mode::Picker {
        key: k,
        input,
        selected,
        fallback,
    } = &mut state.mode
    else {
        return Effect::None;
    };
    let fallback = *fallback;
    match key.code {
        KeyCode::Esc => state.mode = Mode::Cards,
        KeyCode::Down => *selected += 1,
        KeyCode::Up => *selected = selected.saturating_sub(1),
        KeyCode::Backspace => {
            input.pop();
            *selected = 0;
        }
        KeyCode::Char(c) => {
            input.push(c);
            *selected = 0;
        }
        KeyCode::Enter => {
            let (k, input, selected) = (k.clone(), input.clone(), *selected);
            let rows = picker_rows(state, &input);
            let pick = rows.get(selected.min(rows.len().saturating_sub(1)));
            return match pick {
                Some(Row::Topic(t)) => Effect::Answer(
                    k,
                    Answer::Work {
                        topic: t.id,
                        fallback,
                    },
                ),
                Some(Row::New(n)) => Effect::WorkNew {
                    key: k,
                    topic: (*n).to_owned(),
                    fallback,
                },
                None => Effect::None,
            };
        }
        _ => {}
    }
    Effect::None
}

/// Lines of the card area: the card on top, or [`DONE`].
fn card_lines(state: &State) -> Vec<Line<'static>> {
    let Some(card) = state.cards.first() else {
        return vec![Line::raw(DONE)];
    };
    let days = if card.days == 1 { "day" } else { "days" };
    vec![
        Line::styled(
            card.label.clone(),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Line::raw(format!(
            "{} on {} {days}",
            format_elapsed(SignedDuration::from_secs(card.seconds)),
            card.days
        )),
        Line::styled(
            format!("{} more to sort", state.cards.len() - 1),
            Style::default().add_modifier(Modifier::DIM),
        ),
    ]
}

pub fn draw(state: &State, frame: &mut Frame, area: Rect) {
    if let Mode::Blocked(b) = &state.mode {
        blocked_view::draw(b, frame, area);
        return;
    }
    let [body, foot] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(area);
    frame.render_widget(Paragraph::new(card_lines(state)), body);
    if let Some(m) = &state.message {
        frame.render_widget(Paragraph::new(m.as_str()), foot);
    }
    if let Mode::Picker {
        input,
        key: _,
        selected,
        fallback,
    } = &state.mode
    {
        draw_picker(state, frame, area, input, *selected, *fallback);
    }
}

fn draw_picker(
    state: &State,
    frame: &mut Frame,
    area: Rect,
    input: &str,
    selected: usize,
    fallback: bool,
) {
    let w = 50.min(area.width);
    let h = 14.min(area.height);
    let r = Rect {
        x: area.x + area.width.saturating_sub(w) / 2,
        y: area.y + area.height.saturating_sub(h) / 2,
        width: w,
        height: h,
    };
    frame.render_widget(Clear, r);
    let title = if fallback {
        " Work as fallback: topic "
    } else {
        " Work: topic "
    };
    let block = Block::default().borders(Borders::ALL).title(title);
    let inner = block.inner(r);
    frame.render_widget(block, r);
    let [line, rest] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(inner);
    frame.render_widget(Paragraph::new(format!("> {input}▏")), line);
    let items: Vec<ListItem> = picker_rows(state, input)
        .into_iter()
        .map(|row| match row {
            Row::Topic(t) => ListItem::new(t.name.clone()),
            Row::New(n) => ListItem::new(format!("+ new \"{n}\"")),
        })
        .collect();
    let mut list = ListState::default();
    if !items.is_empty() {
        list.select(Some(selected.min(items.len() - 1)));
    }
    frame.render_stateful_widget(
        List::new(items).highlight_style(Style::default().add_modifier(Modifier::REVERSED)),
        rest,
        &mut list,
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn key(c: KeyCode) -> Msg {
        Msg::Key(KeyEvent::new(c, KeyModifiers::NONE))
    }

    fn ch(c: char) -> Msg {
        key(KeyCode::Char(c))
    }

    fn loaded() -> State {
        let mut s = State::default();
        update(
            &mut s,
            Msg::Loaded {
                cards: vec![Card {
                    key: "app:zzapp".to_owned(),
                    label: "zzapp".to_owned(),
                    seconds: 4800,
                    days: 2,
                }],
                topics: vec![Topic {
                    id: TopicId(7),
                    name: "acme".to_owned(),
                }],
                recent: vec![TopicId(7)],
            },
        );
        s
    }

    fn work(fallback: bool) -> Effect {
        Effect::Answer(
            "app:zzapp".to_owned(),
            Answer::Work {
                topic: TopicId(7),
                fallback,
            },
        )
    }

    #[test]
    fn w_then_topic_emits_work_answer() {
        let mut s = loaded();
        assert_eq!(update(&mut s, ch('w')), Effect::None);
        assert!(s.is_typing());
        for c in "ac".chars() {
            update(&mut s, ch(c));
        }
        assert_eq!(update(&mut s, key(KeyCode::Enter)), work(false));
        update(&mut s, Msg::Done(String::new()));
        assert!(!s.is_typing());
    }

    #[test]
    fn w_with_new_topic_emits_work_new() {
        let mut s = loaded();
        update(&mut s, ch('w'));
        for c in "beta".chars() {
            update(&mut s, ch(c));
        }
        assert_eq!(
            update(&mut s, key(KeyCode::Enter)),
            Effect::WorkNew {
                key: "app:zzapp".to_owned(),
                topic: "beta".to_owned(),
                fallback: false
            }
        );
    }

    #[test]
    fn picker_answers_card_it_opened_on() {
        let mut s = loaded();
        update(&mut s, ch('w'));
        let mut cards = s.cards.clone();
        cards.insert(
            0,
            Card {
                key: "app:other".to_owned(),
                label: "other".to_owned(),
                seconds: 9000,
                days: 1,
            },
        );
        let (topics, recent) = (s.topics.clone(), s.recent.clone());
        update(
            &mut s,
            Msg::Loaded {
                cards,
                topics,
                recent,
            },
        );
        assert_eq!(update(&mut s, key(KeyCode::Enter)), work(false));
    }

    #[test]
    fn shift_w_emits_fallback_work() {
        let mut s = loaded();
        update(&mut s, ch('W'));
        assert_eq!(update(&mut s, key(KeyCode::Enter)), work(true));
    }

    #[test]
    fn h_emits_hobby_b_emits_blocked() {
        let mut s = loaded();
        let k = "app:zzapp".to_owned();
        assert_eq!(
            update(&mut s, ch('h')),
            Effect::Answer(k.clone(), Answer::Hobby)
        );
        assert_eq!(update(&mut s, ch('b')), Effect::Answer(k, Answer::Blocked));
    }

    #[test]
    fn left_right_map_to_hobby_work() {
        let mut s = loaded();
        assert_eq!(
            update(&mut s, key(KeyCode::Left)),
            Effect::Answer("app:zzapp".to_owned(), Answer::Hobby)
        );
        update(&mut s, key(KeyCode::Right));
        assert_eq!(update(&mut s, key(KeyCode::Enter)), work(false));
    }

    #[test]
    fn z_emits_later() {
        let mut s = loaded();
        assert_eq!(
            update(&mut s, ch('z')),
            Effect::Answer("app:zzapp".to_owned(), Answer::Later)
        );
    }

    #[test]
    fn u_emits_undo() {
        let mut s = State::default();
        assert_eq!(
            update(&mut s, ch('u')),
            Effect::Undo,
            "undo works with no cards left"
        );
    }

    #[test]
    fn shift_b_opens_blocked_list() {
        let mut s = loaded();
        assert_eq!(update(&mut s, ch('B')), Effect::OpenBlocked);
        assert!(s.in_blocked());
        assert_eq!(update(&mut s, key(KeyCode::Esc)), Effect::Reload);
        assert!(!s.in_blocked());
    }

    #[test]
    fn empty_state_shows_done() {
        let s = State::default();
        let text: Vec<String> = card_lines(&s).iter().map(ToString::to_string).collect();
        assert_eq!(text, [DONE]);
        let mut s = State::default();
        assert_eq!(update(&mut s, ch('h')), Effect::None);
    }
}
