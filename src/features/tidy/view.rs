//! Tidy overlay: the tidied day over Today or Week. Elm-style `State`, `Msg`, `Effect`,
//! pure `update` and `draw`. Gap fills and drops are effects the app runs through
//! [`service`](super::service); "leave" lives only here.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use super::model::{LockNote, RowKind, TidyDay};
use crate::core::time::{Day, Instant};
use crate::features::report::logic::hm;
use crate::features::tracking::view::TextInput;

/// Keys the overlay handles, for the hint bar.
pub const HINTS: &[(&str, &str)] = &[
    ("j k", "select"),
    ("t b l", "gap: topic / break / leave"),
    ("d", "drop agent in idle"),
    ("L", "lock"),
    ("u", "undo"),
    ("Esc", "close"),
];

pub struct State {
    pub day: TidyDay,
    pub selected: usize,
    /// The topic picker over a gap row; Enter with an empty filter takes the guess.
    pub picking: Option<TextInput>,
    /// Highlighted row of the picker ([`picker_rows`]); back to the best match on edit.
    pub pick_row: usize,
    pub message: Option<String>,
    /// Topic names for the picker, set by the app.
    pub topics: Vec<String>,
    /// Guessed topic name per row (gap rows only), set by the app from `gap_guess`.
    pub guesses: Vec<Option<String>>,
    /// Starts of the gap rows left empty on purpose. Preview state only, never stored.
    pub left: Vec<Instant>,
    pub locked: bool,
}

pub enum Msg {
    Key(KeyEvent),
    Loaded(TidyDay),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GapFill {
    Topic(String),
    Break,
    /// Stores nothing; the app only redraws.
    Leave,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    None,
    Close,
    Lock(Day),
    FillGap { row: usize, with: GapFill },
    DropGapAgent { row: usize },
    Undo,
}

impl State {
    #[must_use]
    pub fn new(day: TidyDay) -> Self {
        Self {
            day,
            selected: 0,
            picking: None,
            pick_row: 0,
            message: None,
            topics: Vec::new(),
            guesses: Vec::new(),
            left: Vec::new(),
            locked: false,
        }
    }

    fn is_gap(&self, i: usize) -> bool {
        self.day
            .rows
            .get(i)
            .is_some_and(|r| matches!(r.kind, RowKind::Gap))
    }
}

pub fn update(state: &mut State, msg: Msg) -> Effect {
    match msg {
        Msg::Loaded(day) => {
            state.selected = state.selected.min(day.rows.len().saturating_sub(1));
            state.day = day;
            Effect::None
        }
        Msg::Key(key) => {
            if state.picking.is_some() {
                return on_picker(state, key);
            }
            on_key(state, key)
        }
    }
}

fn on_key(state: &mut State, key: KeyEvent) -> Effect {
    let i = state.selected;
    match key.code {
        KeyCode::Esc => Effect::Close,
        KeyCode::Char('j') | KeyCode::Down => {
            state.selected = (i + 1).min(state.day.rows.len().saturating_sub(1));
            Effect::None
        }
        KeyCode::Char('k') | KeyCode::Up => {
            state.selected = i.saturating_sub(1);
            Effect::None
        }
        KeyCode::Char('L') => Effect::Lock(state.day.day),
        KeyCode::Char('u') => Effect::Undo,
        KeyCode::Char('t') if state.is_gap(i) => {
            state.picking = Some(TextInput::default());
            state.pick_row = 0;
            Effect::None
        }
        KeyCode::Char('b') if state.is_gap(i) => Effect::FillGap {
            row: i,
            with: GapFill::Break,
        },
        KeyCode::Char('l') if state.is_gap(i) => {
            if let Some(r) = state.day.rows.get(i)
                && !state.left.contains(&r.start)
            {
                state.left.push(r.start);
            }
            if let Some(next) = (i + 1..state.day.rows.len())
                .find(|&j| state.is_gap(j) && !state.left.contains(&state.day.rows[j].start))
            {
                state.selected = next;
            }
            Effect::FillGap {
                row: i,
                with: GapFill::Leave,
            }
        }
        KeyCode::Char('d')
            if state
                .day
                .rows
                .get(i)
                .is_some_and(|r| r.agent_in_gap_seconds > 0) =>
        {
            Effect::DropGapAgent { row: i }
        }
        _ => Effect::None,
    }
}

fn on_picker(state: &mut State, key: KeyEvent) -> Effect {
    let Some(mut input) = state.picking.take() else {
        return Effect::None;
    };
    match key.code {
        KeyCode::Esc => Effect::None,
        KeyCode::Enter => {
            let typed = input.text.trim();
            let name = if typed.is_empty() {
                state.guesses.get(state.selected).cloned().flatten()
            } else {
                picker_rows(&state.topics, typed)
                    .get(state.pick_row)
                    .map(|r| r.name().to_owned())
            };
            if let Some(name) = name {
                Effect::FillGap {
                    row: state.selected,
                    with: GapFill::Topic(name),
                }
            } else {
                input.error = Some("no guess; type a topic".to_owned());
                state.picking = Some(input);
                Effect::None
            }
        }
        KeyCode::Up | KeyCode::Down => {
            let n = picker_rows(&state.topics, &input.text).len();
            state.pick_row = match key.code {
                // Up from the best match wraps to the last row: the new name, if offered.
                KeyCode::Up if state.pick_row == 0 => n.saturating_sub(1),
                KeyCode::Up => state.pick_row - 1,
                _ => (state.pick_row + 1).min(n.saturating_sub(1)),
            };
            state.picking = Some(input);
            Effect::None
        }
        _ => {
            if input.key(key) {
                state.pick_row = 0;
            }
            state.picking = Some(input);
            Effect::None
        }
    }
}

/// One row of the gap topic picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickRow<'a> {
    Topic(&'a str),
    /// The typed name as a new topic; offered when no topic matches it exactly.
    New(&'a str),
}

impl PickRow<'_> {
    fn name(&self) -> &str {
        match self {
            Self::Topic(n) | Self::New(n) => n,
        }
    }
}

/// The picker's rows as one line: the highlighted one in brackets, a new name as
/// `+ create <name>`. Shows at most five topics, plus the new name, which Up reaches.
fn pick_hint(topics: &[String], typed: &str, highlighted: usize) -> String {
    let rows = picker_rows(topics, typed);
    let last = rows.len().saturating_sub(1);
    rows.iter()
        .enumerate()
        .filter(|(i, r)| *i < 5 || (*i == last && matches!(r, PickRow::New(_))))
        .map(|(i, r)| {
            let label = match r {
                PickRow::Topic(n) => (*n).to_owned(),
                PickRow::New(n) => format!("+ create {n}"),
            };
            if i == highlighted {
                format!("[{label}]")
            } else {
                label
            }
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The picker's rows for `typed`: matching topics, best first, then the typed name as a
/// new topic unless one matches it exactly. Same shape as the Today picker.
fn picker_rows<'a>(topics: &'a [String], typed: &'a str) -> Vec<PickRow<'a>> {
    let typed = typed.trim();
    let mut rows: Vec<PickRow<'a>> = matches(topics, typed)
        .into_iter()
        .map(PickRow::Topic)
        .collect();
    let q = crate::core::fold_name(typed);
    let exact = topics.iter().any(|t| crate::core::fold_name(t) == q);
    if !typed.is_empty() && !exact {
        rows.push(PickRow::New(typed));
    }
    rows
}

/// Topics matching `typed`: exact first, then prefix, then substring (case folded).
fn matches<'a>(topics: &'a [String], typed: &str) -> Vec<&'a str> {
    let q = crate::core::fold_name(typed.trim());
    let mut ranked: Vec<(u8, &str)> = topics
        .iter()
        .filter_map(|t| {
            let n = crate::core::fold_name(t);
            let g = if q.is_empty() || n == q {
                0
            } else if n.starts_with(&q) {
                1
            } else if n.contains(&q) {
                2
            } else {
                return None;
            };
            Some((g, t.as_str()))
        })
        .collect();
    ranked.sort_by_key(|r| r.0);
    ranked.into_iter().map(|r| r.1).collect()
}

/// The status line after a lock. Today says once that data may still arrive; no prompt.
#[must_use]
pub fn locked_line(day: Day, note: Option<LockNote>) -> String {
    match note {
        Some(LockNote::Today) => format!("locked {} · today is not over; `u` unlocks", day.0),
        None => format!("locked {} (u to undo)", day.0),
    }
}

fn clock(i: Instant) -> String {
    i.offset.to_datetime(i.utc).strftime("%H:%M").to_string()
}

fn row_line(state: &State, i: usize) -> Line<'static> {
    let Some(r) = state.day.rows.get(i) else {
        return Line::raw("");
    };
    let span = format!("{}-{} ", clock(r.start), clock(r.end));
    let (label, style) = match &r.kind {
        RowKind::Topic { name, .. } => (name.to_string(), Style::default()),
        RowKind::AgentOnly { name, .. } => (format!("{name} (agent)"), Style::default()),
        RowKind::Break => (
            "break".to_owned(),
            Style::default().add_modifier(Modifier::DIM),
        ),
        RowKind::Gap if state.left.contains(&r.start) => (
            "gap · left empty".to_owned(),
            Style::default().add_modifier(Modifier::DIM),
        ),
        RowKind::Gap => {
            let guess = state
                .guesses
                .get(i)
                .cloned()
                .flatten()
                .map_or_else(String::new, |g| format!(" · guess {g}"));
            (
                format!("gap{guess}"),
                Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            )
        }
    };
    let mut spans = vec![
        Span::raw(span),
        Span::styled(format!("{label:<28}"), style),
        Span::raw(format!(" {:>6}", hm(r.seconds))),
    ];
    if r.agent_in_gap_seconds > 0 {
        spans.push(Span::styled(
            format!("  agent worked {}", hm(r.agent_in_gap_seconds)),
            Style::default().add_modifier(Modifier::ITALIC),
        ));
    }
    if let Some(n) = &r.note {
        spans.push(Span::styled(
            format!("  {n}"),
            Style::default().add_modifier(Modifier::DIM),
        ));
    }
    let line = Line::from(spans);
    if i == state.selected {
        line.style(Style::default().add_modifier(Modifier::REVERSED))
    } else {
        line
    }
}

fn totals(state: &State) -> Vec<Line<'static>> {
    let mut lines: Vec<Line> = state
        .day
        .topics
        .iter()
        .map(|t| {
            let text = format!(
                "{:<28} {:>6}  {:>3}.{}%",
                t.name.as_str(),
                hm(t.seconds),
                t.permille / 10,
                t.permille % 10
            );
            // Rounded to zero: still listed, greyed.
            if t.seconds == 0 {
                Line::styled(text, Style::default().add_modifier(Modifier::DIM))
            } else {
                Line::raw(text)
            }
        })
        .collect();
    if state.day.break_seconds > 0 {
        lines.push(Line::styled(
            format!("{:<28} {:>6}", "Breaks", hm(state.day.break_seconds)),
            Style::default().add_modifier(Modifier::DIM),
        ));
    }
    lines
}

pub fn draw(state: &State, frame: &mut Frame, area: Rect) {
    frame.render_widget(Clear, area);
    let title = if state.locked {
        format!(" Tidy {} · locked ", state.day.day.0)
    } else {
        format!(" Tidy {} ", state.day.day.0)
    };
    let block = Block::default().borders(Borders::ALL).title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let n_topics = u16::try_from(state.day.topics.len()).unwrap_or(u16::MAX);
    let [rows, sum, foot] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(n_topics.saturating_add(2)),
        Constraint::Length(2),
    ])
    .areas(inner);
    let lines: Vec<Line> = (0..state.day.rows.len())
        .map(|i| row_line(state, i))
        .collect();
    let height = usize::from(rows.height.max(1));
    let skip = state.selected.saturating_sub(height - 1);
    frame.render_widget(
        Paragraph::new(lines.into_iter().skip(skip).collect::<Vec<_>>()),
        rows,
    );
    let mut sum_lines = vec![Line::styled(
        "Totals",
        Style::default().add_modifier(Modifier::BOLD),
    )];
    sum_lines.extend(totals(state));
    frame.render_widget(Paragraph::new(sum_lines), sum);
    let foot_lines = if let Some(input) = &state.picking {
        let guess = state.guesses.get(state.selected).cloned().flatten();
        let hint = if input.text.trim().is_empty() {
            guess.map_or_else(String::new, |g| format!("  Enter = {g}"))
        } else {
            format!(
                "  {}",
                pick_hint(&state.topics, &input.text, state.pick_row)
            )
        };
        vec![
            Line::raw(format!("topic: {}{hint}", input.text)),
            Line::raw(input.error.clone().unwrap_or_default()),
        ]
    } else {
        vec![Line::raw(state.message.clone().unwrap_or_default())]
    };
    frame.render_widget(Paragraph::new(foot_lines), foot);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::features::tidy::model::{Row, UserText};
    use crossterm::event::KeyModifiers;

    fn at(s: i64) -> Instant {
        Instant {
            utc: jiff::Timestamp::from_second(1_800_000_000 + s).unwrap(),
            offset: jiff::tz::Offset::UTC,
        }
    }

    fn day() -> Day {
        Day(jiff::civil::date(2027, 1, 15))
    }

    fn row(i: i64, kind: RowKind, agent_in_gap: i64) -> Row {
        Row {
            start: at(i * 600),
            end: at(i * 600 + 600),
            kind,
            seconds: 600,
            exact_seconds: 600,
            note: None,
            agent_in_gap_seconds: agent_in_gap,
            parts: Vec::new(),
        }
    }

    fn topic(name: &str) -> RowKind {
        RowKind::Topic {
            id: Some(1),
            name: UserText::topic(name),
        }
    }

    /// Rows: 0 topic, 1 gap, 2 agent-only worked in idle, 3 gap.
    fn state() -> State {
        let mut s = State::new(TidyDay {
            day: day(),
            rows: vec![
                row(0, topic("Acme"), 0),
                row(1, RowKind::Gap, 0),
                row(
                    2,
                    RowKind::AgentOnly {
                        id: Some(1),
                        name: UserText::topic("Acme"),
                    },
                    120,
                ),
                row(3, RowKind::Gap, 0),
            ],
            topics: Vec::new(),
            break_seconds: 0,
            agent_only_seconds: 0,
        });
        s.topics = vec!["Acme".to_owned(), "Beta".to_owned()];
        s.guesses = vec![None, Some("Acme".to_owned()), None, None];
        s
    }

    fn key(c: KeyCode) -> Msg {
        Msg::Key(KeyEvent::new(c, KeyModifiers::NONE))
    }

    #[test]
    fn shift_l_locks() {
        let mut s = state();
        assert_eq!(update(&mut s, key(KeyCode::Char('L'))), Effect::Lock(day()));
    }

    #[test]
    fn enter_does_not_lock() {
        let mut s = state();
        assert_eq!(update(&mut s, key(KeyCode::Enter)), Effect::None);
        s.selected = 1;
        update(&mut s, key(KeyCode::Char('t')));
        assert!(matches!(
            update(&mut s, key(KeyCode::Enter)),
            Effect::FillGap { .. }
        ));
    }

    #[test]
    fn l_on_gap_leaves_and_moves_to_next_gap() {
        let mut s = state();
        s.selected = 1;
        assert_eq!(
            update(&mut s, key(KeyCode::Char('l'))),
            Effect::FillGap {
                row: 1,
                with: GapFill::Leave
            }
        );
        assert_eq!(s.selected, 3);
        assert_eq!(s.left, vec![at(600)]);
    }

    #[test]
    fn t_enter_empty_uses_gap_guess() {
        let mut s = state();
        s.selected = 1;
        update(&mut s, key(KeyCode::Char('t')));
        assert_eq!(
            update(&mut s, key(KeyCode::Enter)),
            Effect::FillGap {
                row: 1,
                with: GapFill::Topic("Acme".to_owned())
            }
        );
        // No guess: Enter on empty asks for a name and keeps the picker open.
        s.selected = 3;
        update(&mut s, key(KeyCode::Char('t')));
        assert_eq!(update(&mut s, key(KeyCode::Enter)), Effect::None);
        assert!(s.picking.as_ref().is_some_and(|p| p.error.is_some()));
        // Typed text picks the best match.
        update(&mut s, key(KeyCode::Char('b')));
        assert_eq!(
            update(&mut s, key(KeyCode::Enter)),
            Effect::FillGap {
                row: 3,
                with: GapFill::Topic("Beta".to_owned())
            }
        );
    }

    fn fill(s: &mut State, keys: &[KeyCode]) -> Effect {
        update(s, key(KeyCode::Char('t')));
        for &k in keys {
            update(s, key(k));
        }
        update(s, key(KeyCode::Enter))
    }

    fn filled(name: &str) -> Effect {
        Effect::FillGap {
            row: 1,
            with: GapFill::Topic(name.to_owned()),
        }
    }

    #[test]
    fn typed_name_inside_another_topic_can_be_created() {
        let mut s = state();
        s.topics = vec!["devops".to_owned(), "acme-dev".to_owned()];
        s.selected = 1;
        // The picker lists the matches, then the typed name as a new topic.
        assert_eq!(
            picker_rows(&s.topics, "dev"),
            vec![
                PickRow::Topic("devops"),
                PickRow::Topic("acme-dev"),
                PickRow::New("dev")
            ]
        );
        let chars = |t: &str| t.chars().map(KeyCode::Char).collect::<Vec<_>>();
        let with = |t: &str, more: &[KeyCode]| [chars(t), more.to_vec()].concat();
        let (up, down) = (KeyCode::Up, KeyCode::Down);
        // Enter takes the highlighted row: the best match first, the new name after Up.
        assert_eq!(fill(&mut s, &chars("dev")), filled("devops"));
        assert_eq!(fill(&mut s, &with("dev", &[up])), filled("dev"));
        assert_eq!(fill(&mut s, &with("dev", &[down, down])), filled("dev"));
        assert_eq!(fill(&mut s, &with("dev", &[down])), filled("acme-dev"));
        // Editing the text resets the highlight to the best match.
        let edited = [with("de", &[up]), chars("v")].concat();
        assert_eq!(fill(&mut s, &edited), filled("devops"));
        assert_eq!(
            pick_hint(&s.topics, "dev", 2),
            "devops · acme-dev · [+ create dev]"
        );
        // An exact match (case folded) offers no "create" row.
        assert_eq!(
            picker_rows(&s.topics, "DEVOPS"),
            vec![PickRow::Topic("devops")]
        );
        // No match at all: the typed name is the only row.
        assert_eq!(fill(&mut s, &chars("zq")), filled("zq"));
    }

    #[test]
    fn d_on_agent_worked_row_drops_gap_agent() {
        let mut s = state();
        assert_eq!(update(&mut s, key(KeyCode::Char('d'))), Effect::None);
        s.selected = 2;
        assert_eq!(
            update(&mut s, key(KeyCode::Char('d'))),
            Effect::DropGapAgent { row: 2 }
        );
    }
}
