//! Today view: Elm-style `State`, `Msg`, `Effect`, pure `update` and `draw`.
//! Effects are run by `tui::app`, which calls `service` and sends back `Loaded`.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};

use super::logic::{format_elapsed, parse_hm, rank_topics};
use super::model::{Topic, TopicId};
use super::service::{Status, Today, TodayRow};
use crate::core::time::Instant;
use jiff::SignedDuration;

/// Keys this view handles in normal mode, for the hint bar.
pub const HINTS: &[(&str, &str)] = &[
    ("s", "start"),
    ("S", "stop"),
    ("b", "break"),
    ("n", "note"),
    ("h", "hint"),
    ("i", "insert"),
    ("a", "reassign"),
    ("e", "edit"),
    ("d", "delete / drop agent"),
    ("m", "merge"),
    ("c", "split"),
    ("T", "tidy"),
    ("L", "lock"),
    ("u", "undo"),
    ("E", "end at"),
];

pub enum Mode {
    Normal,
    Picker {
        input: String,
        selected: usize,
    },
    Note {
        input: TextInput,
    },
    /// Pick a new topic for the selected row; Enter on empty = break.
    Reassign {
        input: String,
        selected: usize,
    },
    /// `HH:MM-HH:MM` for the selected row.
    EditTime {
        input: TextInput,
    },
    /// `HH:MM-HH:MM topic`: a past entry over whatever ran then.
    Insert {
        input: TextInput,
    },
    /// `HH:MM` to split the selected row at.
    Cut {
        input: TextInput,
    },
    /// New name for a topic, opened with F2 on a picker row.
    RenameTopic {
        id: TopicId,
        input: TextInput,
    },
    /// The new name belongs to `into`: `y` merges, any other key cancels.
    ConfirmMerge {
        id: TopicId,
        name: String,
        into: String,
    },
    /// Context hint modal (`h`): topic list filtered by `input`, then a note field
    /// (Tab). With a hint active the list starts with "End hint", preselected.
    Hint {
        input: String,
        note: TextInput,
        selected: usize,
        end_preselected: bool,
        /// Keys go to the note field (after Tab).
        on_note: bool,
    },
    /// End the running timer: Enter on empty uses `hint`.
    EndAt {
        input: TextInput,
        hint: Option<Instant>,
    },
}

/// One-line text input with a cursor and an optional validation warning.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TextInput {
    pub text: String,
    /// Cursor position in chars, `0..=text.chars().count()`.
    pub cursor: usize,
    /// Shown below the input after a rejected Enter; cleared on the next edit.
    pub error: Option<String>,
}

impl TextInput {
    #[must_use]
    pub fn new(text: String) -> Self {
        let cursor = text.chars().count();
        Self {
            text,
            cursor,
            error: None,
        }
    }

    fn byte_at(&self, cursor: usize) -> usize {
        self.text
            .char_indices()
            .nth(cursor)
            .map_or(self.text.len(), |(i, _)| i)
    }

    /// Apply an editing or cursor key. Returns false for keys it ignores.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        let len = self.text.chars().count();
        match key.code {
            KeyCode::Char(c) => {
                let at = self.byte_at(self.cursor);
                self.text.insert(at, c);
                self.cursor += 1;
            }
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                let at = self.byte_at(self.cursor);
                self.text.remove(at);
            }
            KeyCode::Delete if self.cursor < len => {
                let at = self.byte_at(self.cursor);
                self.text.remove(at);
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(len),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = len,
            KeyCode::Backspace | KeyCode::Delete => {}
            _ => return false,
        }
        self.error = None;
        true
    }
}

/// `HH:MM`.
fn valid_clock(text: &str) -> bool {
    parse_hm(text).is_ok()
}

/// `HH:MM-HH:MM`.
fn valid_range(text: &str) -> bool {
    text.split_once('-')
        .is_some_and(|(a, b)| valid_clock(a) && valid_clock(b))
}

/// `HH:MM-HH:MM topic`.
fn valid_insert(text: &str) -> bool {
    text.trim()
        .split_once(char::is_whitespace)
        .is_some_and(|(range, name)| valid_range(range) && !name.trim().is_empty())
}

fn valid_name(text: &str) -> bool {
    !text.is_empty()
}

fn any_text(_: &str) -> bool {
    true
}

pub struct State {
    pub today: Option<Today>,
    pub mode: Mode,
    pub message: Option<String>,
    /// Selected timeline row; follows the newest row while it is selected.
    pub selected: Option<usize>,
    /// Sort cards waiting and their total seconds (spec S6), for the banner.
    pub to_sort: (usize, i64),
    /// One line above the timeline, set by the caller; none when there is nothing to say.
    pub banner: Option<String>,
}

pub enum Msg {
    Key(KeyEvent),
    Loaded(Today),
    Done(String),
    Failed(String),
    /// A rename hit an existing name; ask before merging.
    ConfirmMerge {
        id: TopicId,
        name: String,
        into: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Start or switch; `None` resumes the last topic. A name is always exact or new.
    Start(Option<String>),
    Stop,
    ToggleBreak,
    Note(String),
    /// Insert a past entry from `HH:MM-HH:MM topic`.
    Insert(String),
    /// Rows are identified by their start. `topic: None` = break.
    Reassign {
        start: Instant,
        topic: Option<String>,
    },
    Delete {
        start: Instant,
    },
    /// Drop the agent-only time of a row: each agent-only block it covers.
    DropAgent {
        parts: Vec<(Instant, Instant)>,
    },
    MergeNext {
        start: Instant,
    },
    Cut {
        start: Instant,
        at: String,
    },
    Edit {
        start: Instant,
        text: String,
    },
    /// Set a context hint; `note: None` when the note field was empty.
    Hint {
        topic: String,
        note: Option<String>,
    },
    EndHint,
    /// End the running timer at a typed `HH:MM`; `None` = at the hint.
    EndAt(Option<String>),
    Undo,
    /// Rename a topic; `merge` = merge into the topic that has the name.
    RenameTopic {
        id: TopicId,
        name: String,
        merge: bool,
    },
    /// Open the tidy overlay; the app picks the day (nudged oldest unlocked, else today).
    Tidy,
    /// Lock a day; the app picks it as for [`Effect::Tidy`].
    Lock,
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
            selected: None,
            to_sort: (0, 0),
            banner: None,
        }
    }

    fn selected_row(&self) -> Option<&TodayRow> {
        self.today.as_ref()?.rows.get(self.selected?)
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
        .any(|r| matches!(r, Row::Topic(t) if t.name.eq_ignore_ascii_case(typed)));
    if !typed.is_empty() && !exact {
        rows.push(Row::New(typed));
    }
    rows
}

/// F2 in a picker: rename the highlighted topic. `Char` keys stay text, so the key
/// must not be a letter. Returns false on the "create" row.
fn rename_mode(state: &mut State, input: &str, selected: usize) -> bool {
    let picked = match picker_rows(state.today.as_ref(), input).get(selected) {
        Some(Row::Topic(t)) => (t.id, t.name.clone()),
        _ => return false,
    };
    state.mode = Mode::RenameTopic {
        id: picked.0,
        input: TextInput::new(picked.1),
    };
    true
}

/// Tab in a picker: copy the highlighted topic's name into the input
/// without picking it, so it can be edited before Enter.
fn fill(today: Option<&Today>, input: &mut String, selected: &mut usize) {
    if let Some(Row::Topic(t)) = picker_rows(today, input).get(*selected) {
        *input = t.name.clone();
        *selected = 0;
    }
}

pub fn update(state: &mut State, msg: Msg) -> Effect {
    match msg {
        Msg::Key(key) => on_key(state, key),
        Msg::Loaded(today) => {
            let old = state.today.as_ref().map_or(0, |t| t.rows.len());
            let len = today.rows.len();
            let follow = state.selected.is_none_or(|i| i + 1 >= old || i >= len);
            state.selected = if len == 0 {
                None
            } else if follow {
                Some(len - 1)
            } else {
                state.selected
            };
            state.today = Some(today);
            Effect::None
        }
        Msg::ConfirmMerge { id, name, into } => {
            state.mode = Mode::ConfirmMerge { id, name, into };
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
            KeyCode::Char('h') => {
                let active = state
                    .today
                    .as_ref()
                    .is_some_and(|t| t.context_hint.is_some());
                state.mode = Mode::Hint {
                    input: String::new(),
                    note: TextInput::default(),
                    selected: 0,
                    end_preselected: active,
                    on_note: false,
                };
                Effect::None
            }
            KeyCode::Char('n') => {
                state.mode = Mode::Note {
                    input: TextInput::default(),
                };
                Effect::None
            }
            KeyCode::Char('j') | KeyCode::Down => {
                let len = state.today.as_ref().map_or(0, |t| t.rows.len());
                state.selected = state.selected.map(|i| (i + 1).min(len.saturating_sub(1)));
                Effect::None
            }
            KeyCode::Char('k') | KeyCode::Up => {
                state.selected = state.selected.map(|i| i.saturating_sub(1));
                Effect::None
            }
            KeyCode::Char('i') => {
                state.mode = Mode::Insert {
                    input: TextInput::default(),
                };
                Effect::None
            }
            KeyCode::Char('T') => Effect::Tidy,
            KeyCode::Char('L') => Effect::Lock,
            KeyCode::Char('u') => Effect::Undo,
            KeyCode::Char('E') => end_at_mode(state),
            KeyCode::Char(c @ ('a' | 'e' | 'd' | 'm' | 'c')) => row_key(state, c),
            _ => Effect::None,
        },
        Mode::Note { mut input } => match key.code {
            KeyCode::Esc => Effect::None,
            KeyCode::Enter if input.text.trim().is_empty() => Effect::None,
            _ => {
                if let Some(text) = text_key(&mut input, key, any_text, "") {
                    Effect::Note(text)
                } else {
                    state.mode = Mode::Note { input };
                    Effect::None
                }
            }
        },
        Mode::Hint {
            input,
            note,
            selected,
            end_preselected,
            on_note,
        } => hint_key(state, input, note, selected, end_preselected, on_note, key),
        other => edit_key(state, other, key),
    }
}

/// One row of the hint modal list.
enum HintRow<'a> {
    End,
    Pick(Row<'a>),
}

/// "End hint" first while a hint is active and nothing is typed, then the picker rows.
fn hint_rows<'a>(today: Option<&'a Today>, input: &'a str, end: bool) -> Vec<HintRow<'a>> {
    let mut rows = Vec::new();
    if end && input.trim().is_empty() {
        rows.push(HintRow::End);
    }
    rows.extend(picker_rows(today, input).into_iter().map(HintRow::Pick));
    rows
}

/// Keys in the hint modal: typing filters (or edits the note after Tab), Enter
/// confirms the selected row, Esc cancels without change.
fn hint_key(
    state: &mut State,
    mut input: String,
    mut note: TextInput,
    mut selected: usize,
    end: bool,
    mut on_note: bool,
    key: KeyEvent,
) -> Effect {
    match key.code {
        KeyCode::Esc => return Effect::None,
        KeyCode::Enter => {
            let text = note.text.trim();
            let note = (!text.is_empty()).then(|| text.to_owned());
            return match hint_rows(state.today.as_ref(), &input, end).get(selected) {
                Some(HintRow::End) => Effect::EndHint,
                Some(HintRow::Pick(Row::Topic(t))) => Effect::Hint {
                    topic: t.name.clone(),
                    note,
                },
                Some(HintRow::Pick(Row::New(n))) => Effect::Hint {
                    topic: (*n).to_owned(),
                    note,
                },
                None => Effect::None,
            };
        }
        KeyCode::Tab => on_note = !on_note,
        KeyCode::Up if !on_note => selected = selected.saturating_sub(1),
        KeyCode::Down if !on_note => {
            let len = hint_rows(state.today.as_ref(), &input, end).len();
            selected = (selected + 1).min(len.saturating_sub(1));
        }
        _ if on_note => {
            note.key(key);
        }
        KeyCode::Char(c) => {
            input.push(c);
            selected = 0;
        }
        KeyCode::Backspace => {
            input.pop();
            selected = 0;
        }
        _ => {}
    }
    state.mode = Mode::Hint {
        input,
        note,
        selected,
        end_preselected: end,
        on_note,
    };
    Effect::None
}

fn reassign_key(
    state: &mut State,
    mut input: String,
    mut selected: usize,
    key: KeyEvent,
) -> Effect {
    match key.code {
        KeyCode::Esc => return Effect::None,
        KeyCode::Enter => {
            let Some(start) = state.selected_row().map(|r| r.start) else {
                return Effect::None;
            };
            let topic = match pick(state.today.as_ref(), &input, selected) {
                Effect::Start(t) => t,
                _ => None,
            };
            return Effect::Reassign { start, topic };
        }
        KeyCode::Char(c) => {
            input.push(c);
            selected = 0;
        }
        KeyCode::Backspace => {
            input.pop();
            selected = 0;
        }
        KeyCode::Tab => fill(state.today.as_ref(), &mut input, &mut selected),
        KeyCode::F(2) if rename_mode(state, &input, selected) => return Effect::None,
        KeyCode::Up => selected = selected.saturating_sub(1),
        KeyCode::Down => {
            let len = picker_rows(state.today.as_ref(), &input).len();
            selected = (selected + 1).min(len.saturating_sub(1));
        }
        _ => {}
    }
    state.mode = Mode::Reassign { input, selected };
    Effect::None
}

/// Keys for the row-edit and end-at inputs.
fn edit_key(state: &mut State, mode: Mode, key: KeyEvent) -> Effect {
    match mode {
        Mode::Reassign { input, selected } => reassign_key(state, input, selected, key),
        Mode::EditTime { mut input } => match text_key(
            &mut input,
            key,
            valid_range,
            "use HH:MM-HH:MM, e.g. 09:00-10:30",
        ) {
            Some(text) => match state.selected_row() {
                Some(r) => Effect::Edit {
                    start: r.start,
                    text,
                },
                None => Effect::None,
            },
            None if key.code == KeyCode::Esc => Effect::None,
            None => {
                state.mode = Mode::EditTime { input };
                Effect::None
            }
        },
        m @ (Mode::RenameTopic { .. } | Mode::ConfirmMerge { .. }) => rename_key(state, m, key),
        Mode::Insert { mut input } => match text_key(
            &mut input,
            key,
            valid_insert,
            "use HH:MM-HH:MM topic, e.g. 10:00-11:00 acme",
        ) {
            Some(text) => Effect::Insert(text),
            None if key.code == KeyCode::Esc => Effect::None,
            None => {
                state.mode = Mode::Insert { input };
                Effect::None
            }
        },
        Mode::Cut { mut input } => {
            match text_key(&mut input, key, valid_clock, "use HH:MM, e.g. 12:30") {
                Some(at) => match state.selected_row() {
                    Some(r) => Effect::Cut { start: r.start, at },
                    None => Effect::None,
                },
                None if key.code == KeyCode::Esc => Effect::None,
                None => {
                    state.mode = Mode::Cut { input };
                    Effect::None
                }
            }
        }
        Mode::EndAt { mut input, hint } => {
            if key.code == KeyCode::Enter && input.text.trim().is_empty() {
                if hint.is_some() {
                    return Effect::EndAt(None);
                }
                state.message = Some("type the end time, e.g. 18:30".to_owned());
                state.mode = Mode::EndAt { input, hint };
                return Effect::None;
            }
            match text_key(&mut input, key, valid_clock, "use HH:MM, e.g. 18:30") {
                Some(text) => Effect::EndAt(Some(text)),
                None if key.code == KeyCode::Esc => Effect::None,
                None => {
                    state.mode = Mode::EndAt { input, hint };
                    Effect::None
                }
            }
        }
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
                KeyCode::Tab => fill(state.today.as_ref(), &mut input, &mut selected),
                KeyCode::F(2) if rename_mode(state, &input, selected) => return Effect::None,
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
        other => {
            state.mode = other;
            Effect::None
        }
    }
}

/// Keys for the topic rename input and the merge question.
fn rename_key(state: &mut State, mode: Mode, key: KeyEvent) -> Effect {
    match mode {
        Mode::RenameTopic { id, mut input } => {
            match text_key(&mut input, key, valid_name, "type a name") {
                Some(name) => Effect::RenameTopic {
                    id,
                    name,
                    merge: false,
                },
                None if key.code == KeyCode::Esc => Effect::None,
                None => {
                    state.mode = Mode::RenameTopic { id, input };
                    Effect::None
                }
            }
        }
        Mode::ConfirmMerge { id, name, .. } => match key.code {
            KeyCode::Char('y' | 'Y') => Effect::RenameTopic {
                id,
                name,
                merge: true,
            },
            _ => Effect::None,
        },
        other => {
            state.mode = other;
            Effect::None
        }
    }
}

/// Edit a one-line input. On Enter returns the trimmed text if `valid`
/// accepts it; otherwise keeps the input open and sets `warning` below it.
fn text_key(
    input: &mut TextInput,
    key: KeyEvent,
    valid: fn(&str) -> bool,
    warning: &str,
) -> Option<String> {
    if key.code != KeyCode::Enter {
        input.key(key);
        return None;
    }
    let t = input.text.trim();
    if valid(t) {
        Some(t.to_owned())
    } else {
        input.error = Some(warning.to_owned());
        None
    }
}

fn end_at_mode(state: &mut State) -> Effect {
    let running = matches!(
        state.today.as_ref().and_then(|t| t.status.as_ref()),
        Some(Status::Running { .. })
    );
    if running {
        state.mode = Mode::EndAt {
            input: TextInput::default(),
            hint: state.today.as_ref().and_then(|t| t.end_hint),
        };
    } else {
        state.message = Some("no timer running".to_owned());
    }
    Effect::None
}

/// Keys acting on the selected row.
fn row_key(state: &mut State, key: char) -> Effect {
    let Some(row) = state.selected_row() else {
        state.message = Some("no row selected".to_owned());
        return Effect::None;
    };
    if row.auto.is_some() {
        state.message = Some("auto-tracked time: not editable".to_owned());
        return Effect::None;
    }
    let start = row.start;
    let now = state.today.as_ref().map_or(row.start, |t| t.now);
    if row.agent {
        let end = row.end.unwrap_or(now);
        if key == 'd' {
            let parts = if row.parts.is_empty() {
                vec![(start, end)]
            } else {
                row.parts.clone()
            };
            return Effect::DropAgent { parts };
        }
        state.message = Some("agent-only time: d drops it".to_owned());
        return Effect::None;
    }
    let prefill = format!("{}-{}", hhmm(row.start), hhmm(row.end.unwrap_or(now)));
    let is_last = state
        .today
        .as_ref()
        .is_none_or(|t| state.selected.is_none_or(|i| i + 1 >= t.rows.len()));
    match key {
        'a' => {
            state.mode = Mode::Reassign {
                input: String::new(),
                selected: 0,
            };
            Effect::None
        }
        'e' => {
            state.mode = Mode::EditTime {
                input: TextInput::new(prefill),
            };
            Effect::None
        }
        'c' => {
            state.mode = Mode::Cut {
                input: TextInput::default(),
            };
            Effect::None
        }
        'd' => Effect::Delete { start },
        'm' if is_last => {
            state.message = Some("no next row to merge".to_owned());
            Effect::None
        }
        'm' => Effect::MergeNext { start },
        _ => Effect::None,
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

/// Today's one-line sort banner `N to sort · 1h20 · 1` (the trailing `1` is the key
/// of the Sort tab); `None` when no card waits.
///
/// The unlocked-days nudge (`State::banner`) shares this line and wins when both apply.
#[must_use]
pub fn sort_banner(cards: usize, seconds: i64) -> Option<String> {
    if cards == 0 {
        return None;
    }
    let mins = seconds.max(0) / 60;
    let time = if mins >= 60 {
        format!("{}h{:02}", mins / 60, mins % 60)
    } else {
        format!("{mins}m")
    };
    Some(format!("{cards} to sort · {time} · 1"))
}

/// Marks a locked day: Today's header and the Week tab.
pub const LOCK_MARK: &str = "\u{1f512}";

fn header(today: Option<&Today>) -> Line<'static> {
    let Some(t) = today else {
        return Line::raw("Loading…");
    };
    let mut line = status_line(t);
    if t.locked {
        line.spans.push(Span::raw(format!("  {LOCK_MARK} locked")));
    }
    if let Some(h) = &t.context_hint {
        line.spans.push(Span::styled(
            format!("  hint: {}", h.name),
            Style::default().add_modifier(Modifier::DIM),
        ));
    }
    line
}

fn status_line(t: &Today) -> Line<'static> {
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

/// `text` on one line (control characters become spaces), cut to at most `room`
/// display columns, ending in `…` when cut.
fn fit(text: &str, room: usize) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let text = text.as_str();
    if Span::raw(text).width() <= room {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = Span::raw(c.to_string()).width();
        if used + w + 1 > room {
            break;
        }
        out.push(c);
        used += w;
    }
    if room > 0 {
        out.push('…');
    }
    out
}

/// One line per row: `HH:MM-HH:MM  topic  length`, then the row's notes dimmed and cut
/// to `width`. Notes come last so they never move the other columns.
fn timeline(t: &Today, width: u16) -> Vec<ListItem<'static>> {
    t.rows
        .iter()
        .map(|r| {
            let end = r.end.map_or_else(|| "now  ".to_owned(), hhmm);
            let name = r.what.as_ref().map_or(
                if r.agent || r.auto.is_some() {
                    "unsorted"
                } else {
                    "break"
                },
                |t| t.name.as_str(),
            );
            let what = if r.agent {
                format!("agent: {name}")
            } else if let Some(n @ 1..) = r.auto {
                format!("{name} +{n} short")
            } else {
                name.to_owned()
            };
            let len = r.seconds.map_or_else(
                || format_elapsed(r.start.utc.duration_until(r.end.unwrap_or(t.now).utc)),
                |s| format_elapsed(SignedDuration::from_secs(s)),
            );
            let dim = Style::default().add_modifier(Modifier::DIM);
            let style = if r.what.is_none() || r.agent || r.auto.is_some() {
                dim
            } else {
                Style::default()
            };
            let head = Span::styled(format!("{}-{}  {what}  {len}", hhmm(r.start), end), style);
            let mut spans = vec![head];
            if let Some(s) = r.active_seconds {
                let active = format_elapsed(SignedDuration::from_secs(s));
                spans.push(Span::styled(format!("  · {active} active"), dim));
            }
            if !r.notes.is_empty() {
                let used: usize = spans.iter().map(Span::width).sum();
                let room = usize::from(width).saturating_sub(used + 2);
                let text = fit(&r.notes.join(" · "), room);
                if !text.is_empty() {
                    spans.push(Span::styled(format!("  {text}"), dim));
                }
            }
            ListItem::new(Line::from(spans))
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
    // One banner line: the caller's (unlocked-day nudge) wins over the sort banner.
    let sort = sort_banner(state.to_sort.0, state.to_sort.1);
    let shown = state.banner.is_some() || sort.is_some();
    let [head, banner_area, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(u16::from(shown)),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(area);
    frame.render_widget(Paragraph::new(header(state.today.as_ref())), head);
    if let Some(b) = &state.banner {
        let line = Line::styled(
            fit(b, usize::from(banner_area.width)),
            Style::default().add_modifier(Modifier::BOLD),
        );
        frame.render_widget(Paragraph::new(line), banner_area);
    } else if let Some(b) = sort {
        frame.render_widget(
            Paragraph::new(Line::styled(
                b,
                Style::default().add_modifier(Modifier::DIM),
            )),
            banner_area,
        );
    }
    if let Some(t) = &state.today {
        let items = timeline(t, body.width);
        let mut list = ListState::default();
        list.select(state.selected.filter(|i| *i < items.len()));
        frame.render_stateful_widget(
            List::new(items).highlight_style(Style::default().add_modifier(Modifier::REVERSED)),
            body,
            &mut list,
        );
    }
    if let Some(m) = &state.message {
        frame.render_widget(Paragraph::new(m.as_str()), foot);
    }
    match &state.mode {
        Mode::Normal => {}
        Mode::Picker { input, selected } => draw_picker(
            state,
            frame,
            area,
            input,
            *selected,
            " Start (Tab = fill, F2 = rename, Enter on empty = last topic) ",
        ),
        Mode::Reassign { input, selected } => draw_picker(
            state,
            frame,
            area,
            input,
            *selected,
            " Reassign (Tab = fill, F2 = rename, Enter on empty = break) ",
        ),
        Mode::Note { input } => draw_input(frame, area, input, " Note "),
        Mode::Hint {
            input,
            note,
            selected,
            end_preselected,
            on_note,
        } => draw_hint(
            state,
            frame,
            area,
            input,
            note,
            *selected,
            *end_preselected,
            *on_note,
        ),
        Mode::EditTime { input } => draw_input(frame, area, input, " Edit HH:MM-HH:MM "),
        Mode::Cut { input } => draw_input(frame, area, input, " Cut at HH:MM "),
        Mode::Insert { input } => draw_input(frame, area, input, " Insert HH:MM-HH:MM topic "),
        Mode::RenameTopic { input, .. } => draw_input(frame, area, input, " Rename topic "),
        Mode::ConfirmMerge { into, .. } => {
            let confirm = TextInput {
                error: Some(
                    "y = merge both topics (cannot be undone), any other key = cancel".to_owned(),
                ),
                ..TextInput::new(String::new())
            };
            draw_input(
                frame,
                area,
                &confirm,
                &format!(" \"{into}\" exists. Merge into it? "),
            );
        }
        Mode::EndAt { input, hint } => {
            let title = match hint {
                Some(h) => format!(" End at HH:MM (Enter = {}) ", hhmm(*h)),
                None => " End at HH:MM ".to_owned(),
            };
            draw_input(frame, area, input, &title);
        }
    }
}

fn draw_input(frame: &mut Frame, area: Rect, input: &TextInput, title: &str) {
    let r = centred(area, 60, if input.error.is_some() { 4 } else { 3 });
    frame.render_widget(Clear, r);
    let at = input.byte_at(input.cursor);
    let (before, after) = input.text.split_at(at);
    let mut lines = vec![Line::raw(format!("{before}▏{after}"))];
    if let Some(e) = &input.error {
        lines.push(Line::styled(e.clone(), Style::default().fg(Color::Red)));
    }
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::default()
                .borders(Borders::ALL)
                .title(title.to_owned()),
        ),
        r,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_hint(
    state: &State,
    frame: &mut Frame,
    area: Rect,
    input: &str,
    note: &TextInput,
    selected: usize,
    end: bool,
    on_note: bool,
) {
    let r = centred(area, 50, 15);
    frame.render_widget(Clear, r);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Hint (Tab = note, Enter = set, Esc = cancel) ");
    let inner = block.inner(r);
    frame.render_widget(block, r);
    let [line, note_line, rest] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(inner);
    let cursor = |on: bool| if on { "▏" } else { "" };
    frame.render_widget(
        Paragraph::new(format!("> {input}{}", cursor(!on_note))),
        line,
    );
    let at = note.byte_at(note.cursor);
    let (before, after) = note.text.split_at(at);
    let note_text = if on_note {
        format!("note: {before}▏{after}")
    } else {
        format!("note: {}", note.text)
    };
    frame.render_widget(
        Paragraph::new(note_text).style(Style::default().add_modifier(Modifier::DIM)),
        note_line,
    );
    let items: Vec<ListItem> = hint_rows(state.today.as_ref(), input, end)
        .into_iter()
        .map(|row| match row {
            HintRow::End => ListItem::new("End hint"),
            HintRow::Pick(Row::Topic(t)) => ListItem::new(t.name.clone()),
            HintRow::Pick(Row::New(n)) => ListItem::new(format!("+ new \"{n}\"")),
        })
        .collect();
    let mut list = ListState::default();
    // Always highlighted: Enter picks `selected` even before anything is typed.
    if !items.is_empty() {
        list.select(Some(selected.min(items.len() - 1)));
    }
    frame.render_stateful_widget(
        List::new(items).highlight_style(Style::default().add_modifier(Modifier::REVERSED)),
        rest,
        &mut list,
    );
}

fn draw_picker(
    state: &State,
    frame: &mut Frame,
    area: Rect,
    input: &str,
    selected: usize,
    title: &str,
) {
    let r = centred(area, 50, 14);
    frame.render_widget(Clear, r);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title.to_owned());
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn at(ms: i64) -> Instant {
        Instant {
            utc: jiff::Timestamp::from_millisecond(ms).unwrap(),
            offset: jiff::tz::Offset::UTC,
        }
    }

    #[test]
    fn edit_keys_on_an_auto_row_do_nothing() {
        let mut s = loaded(1, None, None);
        if let Some(t) = s.today.as_mut() {
            t.rows[0].auto = Some(0);
        }
        s.selected = Some(0);
        for k in ['a', 'e', 'd', 'm', 'c'] {
            assert_eq!(update(&mut s, key(KeyCode::Char(k))), Effect::None);
            assert!(!s.is_typing(), "{k} opened an input");
            assert!(s.message.is_some());
        }
    }

    fn key(c: KeyCode) -> Msg {
        Msg::Key(KeyEvent::new(c, KeyModifiers::NONE))
    }

    fn loaded(rows: usize, status: Option<Status>, hint: Option<Instant>) -> State {
        let mut s = State::new();
        let rows = (0..rows)
            .map(|i| {
                let i = i64::try_from(i).unwrap();
                TodayRow {
                    what: None,
                    agent: false,
                    start: at(i * 1000),
                    end: Some(at(i * 1000 + 500)),
                    notes: vec![],
                    seconds: None,
                    active_seconds: None,
                    parts: vec![],
                    auto: None,
                }
            })
            .collect();
        update(
            &mut s,
            Msg::Loaded(Today {
                rows,
                status,
                topics: vec![],
                recent: vec![],
                now: at(100_000),
                end_hint: hint,
                context_hint: None,
                locked: false,
            }),
        );
        s
    }

    #[test]
    fn header_marks_locked_today() {
        let mut s = loaded(0, None, None);
        let text = |s: &State| header(s.today.as_ref()).to_string();
        assert!(!text(&s).contains(LOCK_MARK));
        if let Some(t) = s.today.as_mut() {
            t.locked = true;
        }
        assert!(text(&s).contains(LOCK_MARK));
    }

    fn with_topics(mut s: State, active: bool) -> State {
        let acme = Topic {
            id: TopicId(1),
            name: "acme".to_owned(),
        };
        if let Some(t) = s.today.as_mut() {
            t.topics = vec![acme.clone()];
            t.context_hint = active.then_some(acme);
        }
        s
    }

    #[test]
    fn h_opens_modal_without_typing_in_normal_mode() {
        let mut s = with_topics(loaded(1, None, None), false);
        assert_eq!(update(&mut s, key(KeyCode::Char('h'))), Effect::None);
        assert!(matches!(s.mode, Mode::Hint { ref input, .. } if input.is_empty()));
        for c in "ac".chars() {
            update(&mut s, key(KeyCode::Char(c)));
        }
        update(&mut s, key(KeyCode::Tab));
        for c in "review".chars() {
            update(&mut s, key(KeyCode::Char(c)));
        }
        assert_eq!(
            update(&mut s, key(KeyCode::Enter)),
            Effect::Hint {
                topic: "acme".to_owned(),
                note: Some("review".to_owned())
            }
        );
        // An empty note sets none.
        update(&mut s, key(KeyCode::Char('h')));
        update(&mut s, key(KeyCode::Char('a')));
        assert_eq!(
            update(&mut s, key(KeyCode::Enter)),
            Effect::Hint {
                topic: "acme".to_owned(),
                note: None
            }
        );
    }

    #[test]
    fn esc_in_hint_modal_changes_nothing() {
        let mut s = with_topics(loaded(1, None, None), true);
        update(&mut s, key(KeyCode::Char('h')));
        update(&mut s, key(KeyCode::Char('a')));
        assert_eq!(update(&mut s, key(KeyCode::Esc)), Effect::None);
        assert!(matches!(s.mode, Mode::Normal));
    }

    #[test]
    fn d_emits_delete_for_selected() {
        let mut s = loaded(3, None, None);
        update(&mut s, key(KeyCode::Char('k')));
        assert_eq!(
            update(&mut s, key(KeyCode::Char('d'))),
            Effect::Delete { start: at(1000) }
        );
    }

    #[test]
    fn m_on_last_row_is_noop() {
        let mut s = loaded(2, None, None);
        assert_eq!(update(&mut s, key(KeyCode::Char('m'))), Effect::None);
        assert!(s.message.is_some());
    }

    #[test]
    #[allow(non_snake_case)]
    fn E_enter_uses_hint() {
        let status = Status::Running {
            topic: Topic {
                id: super::super::model::TopicId(1),
                name: "a".to_owned(),
            },
            since: at(0),
            elapsed: jiff::SignedDuration::ZERO,
        };
        let mut s = loaded(1, Some(status), Some(at(500)));
        update(&mut s, key(KeyCode::Char('E')));
        assert_eq!(update(&mut s, key(KeyCode::Enter)), Effect::EndAt(None));
    }

    fn typed(keys: &[KeyCode]) -> TextInput {
        let mut i = TextInput::new("09:00-10:00".to_owned());
        for k in keys {
            i.key(KeyEvent::new(*k, KeyModifiers::NONE));
        }
        i
    }

    #[test]
    fn input_cursor_moves_and_edits_in_place() {
        let i = typed(&[KeyCode::Home, KeyCode::Delete, KeyCode::Char('1')]);
        assert_eq!((i.text.as_str(), i.cursor), ("19:00-10:00", 1));
        let i = typed(&[
            KeyCode::Home,
            KeyCode::End,
            KeyCode::Left,
            KeyCode::Backspace,
        ]);
        assert_eq!((i.text.as_str(), i.cursor), ("09:00-10:0", 9));
    }

    #[test]
    fn edit_rejects_bad_time_and_warns() {
        let mut s = loaded(1, None, None);
        update(&mut s, key(KeyCode::Char('e')));
        update(&mut s, key(KeyCode::Backspace));
        update(&mut s, key(KeyCode::Char('x')));
        assert_eq!(update(&mut s, key(KeyCode::Enter)), Effect::None);
        let Mode::EditTime { input } = &s.mode else {
            panic!("edit closed on bad input")
        };
        assert!(input.error.is_some());
        update(&mut s, key(KeyCode::Backspace));
        let Mode::EditTime { input } = &s.mode else {
            panic!()
        };
        assert!(input.error.is_none(), "edit clears the warning");
    }

    #[test]
    fn picker_tab_fills_without_starting() {
        let mut s = loaded(0, None, None);
        s.today.as_mut().unwrap().topics = vec![Topic {
            id: super::super::model::TopicId(1),
            name: "acme".to_owned(),
        }];
        update(&mut s, key(KeyCode::Char('s')));
        update(&mut s, key(KeyCode::Char('a')));
        assert_eq!(update(&mut s, key(KeyCode::Tab)), Effect::None);
        update(&mut s, key(KeyCode::Char('2')));
        assert_eq!(
            update(&mut s, key(KeyCode::Enter)),
            Effect::Start(Some("acme2".to_owned()))
        );
    }

    /// Ticket 26: F2 renames from the picker; letters stay text; a conflict asks.
    #[test]
    fn picker_f2_renames_and_conflict_asks_before_merge() {
        let mut s = loaded(0, None, None);
        let id = super::super::model::TopicId(1);
        s.today.as_mut().unwrap().topics = vec![Topic {
            id,
            name: "acme".to_owned(),
        }];
        update(&mut s, key(KeyCode::Char('s')));
        update(&mut s, key(KeyCode::Char('r')));
        assert!(matches!(&s.mode, Mode::Picker { input, .. } if input == "r"));
        update(&mut s, key(KeyCode::Backspace));
        update(&mut s, key(KeyCode::F(2)));
        update(&mut s, key(KeyCode::Char('X')));
        let e = update(&mut s, key(KeyCode::Enter));
        let name = "acmeX".to_owned();
        assert_eq!(
            e,
            Effect::RenameTopic {
                id,
                name: name.clone(),
                merge: false
            }
        );
        let ask = || Msg::ConfirmMerge {
            id,
            name: name.clone(),
            into: "AcmeX".to_owned(),
        };
        update(&mut s, ask());
        assert_eq!(update(&mut s, key(KeyCode::Char('n'))), Effect::None);
        assert!(matches!(s.mode, Mode::Normal));
        update(&mut s, ask());
        assert_eq!(
            update(&mut s, key(KeyCode::Char('y'))),
            Effect::RenameTopic {
                id,
                name: name.clone(),
                merge: true
            }
        );
    }

    #[test]
    fn d_on_session_row_drops_each_part() {
        let mut s = loaded(2, None, None);
        if let Some(t) = s.today.as_mut() {
            t.rows[1].agent = true;
            t.rows[1].parts = vec![(at(1000), at(1100)), (at(1400), at(1500))];
        }
        assert_eq!(
            update(&mut s, key(KeyCode::Char('d'))),
            Effect::DropAgent {
                parts: vec![(at(1000), at(1100)), (at(1400), at(1500))]
            }
        );
    }

    fn render(notes: &[&str], width: u16) -> String {
        let mut s = loaded(1, None, None);
        if let Some(t) = s.today.as_mut() {
            t.rows[0].notes = notes.iter().map(|n| (*n).to_owned()).collect();
        }
        let mut term =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 3)).unwrap();
        term.draw(|f| draw(&s, f, f.area())).unwrap();
        let buf = term.backend().buffer().clone();
        (0..width)
            .filter_map(|x| buf.cell((x, 1)).map(|c| c.symbol().to_owned()))
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    #[test]
    fn nudge_banner_wins_over_sort_banner() {
        let mut s = loaded(1, None, None);
        s.banner = Some("3 days not locked (oldest 2026-01-01) \u{2014} T".to_owned());
        s.to_sort = (2, 600);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 4)).unwrap();
        term.draw(|f| draw(&s, f, f.area())).unwrap();
        let buf = term.backend().buffer().clone();
        let row = |y| {
            (0..60)
                .filter_map(|x| buf.cell((x, y)).map(|c| c.symbol().to_owned()))
                .collect::<String>()
                .trim_end()
                .to_owned()
        };
        assert_eq!(row(1), "3 days not locked (oldest 2026-01-01) \u{2014} T");
        assert_eq!(
            row(2),
            "00:00-00:00  break  0m",
            "one banner line, nudge wins"
        );
    }

    /// Ticket 27: zero, one, several notes; a narrow row cuts wide-char notes by display
    /// width and leaves the columns in place.
    #[test]
    fn today_rows_show_notes_cut_to_width() {
        let row = "00:00-00:00  break  0m";
        assert_eq!(render(&[], 60), row);
        assert_eq!(render(&["fix bug"], 60), format!("{row}  fix bug"));
        assert_eq!(render(&["a", "b\nc"], 60), format!("{row}  a · b c"));
        // 30 columns leave 6 for notes: two 2-column glyphs and `…`. A wide glyph's second
        // cell reads back as a space.
        assert_eq!(render(&["日本語のノート"], 30), format!("{row}  日 本 …"));
        assert_eq!(render(&["x"], 20), row[..20].trim_end());
    }
}
