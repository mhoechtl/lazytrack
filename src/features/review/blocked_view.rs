//! Blocked list (spec S6), opened with `B` on the Sort tab: Elm-style `State`, `Msg`,
//! `Effect`, pure `update` and `draw`. Labels are the user's own patterns.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{List, ListItem, ListState, Paragraph};

use crate::features::matching::BlockedEntry;
use crate::features::tracking::view::TextInput;

/// Keys this view handles, for the hint bar.
pub const HINTS: &[(&str, &str)] = &[
    ("e", "edit"),
    ("x", "unblock"),
    ("H", "hide / unhide"),
    ("Enter", "open hidden"),
    ("Esc", "back"),
];

#[derive(Debug)]
pub struct State {
    pub entries: Vec<BlockedEntry>,
    /// Loaded with the list but shown only after Enter on the `N hidden` line.
    pub hidden: Vec<BlockedEntry>,
    /// The hidden entries are open below the count line.
    pub open: bool,
    pub selected: usize,
    /// Inline pattern edit of the selected entry.
    pub edit: Option<(i64, TextInput)>,
    pub message: Option<String>,
    /// Local offset for the created dates.
    pub offset: jiff::tz::Offset,
}

impl Default for State {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            hidden: Vec::new(),
            open: false,
            selected: 0,
            edit: None,
            message: None,
            offset: jiff::tz::Offset::UTC,
        }
    }
}

pub enum Msg {
    Key(KeyEvent),
    Loaded {
        entries: Vec<BlockedEntry>,
        hidden: Vec<BlockedEntry>,
        offset: jiff::tz::Offset,
    },
    Done(String),
    Failed(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    /// New pattern for a rule.
    Edit(i64, String),
    Unblock(i64),
    Hide(i64),
    Unhide(i64),
    Close,
}

/// One selectable line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row<'a> {
    Entry(&'a BlockedEntry),
    HiddenCount(usize),
    Hidden(&'a BlockedEntry),
}

impl State {
    /// True while the pattern edit has focus, so global letter keys must not fire.
    #[must_use]
    pub fn is_typing(&self) -> bool {
        self.edit.is_some()
    }

    fn rows(&self) -> Vec<Row<'_>> {
        let mut rows: Vec<Row<'_>> = self.entries.iter().map(Row::Entry).collect();
        if !self.hidden.is_empty() {
            rows.push(Row::HiddenCount(self.hidden.len()));
            if self.open {
                rows.extend(self.hidden.iter().map(Row::Hidden));
            }
        }
        rows
    }
}

pub fn update(state: &mut State, msg: Msg) -> Effect {
    match msg {
        Msg::Key(key) => on_key(state, key),
        Msg::Loaded {
            entries,
            hidden,
            offset,
        } => {
            state.offset = offset;
            state.entries = entries;
            state.hidden = hidden;
            if state.hidden.is_empty() {
                state.open = false;
            }
            state.selected = state.selected.min(state.rows().len().saturating_sub(1));
            Effect::None
        }
        Msg::Done(m) => {
            state.edit = None;
            state.message = (!m.is_empty()).then_some(m);
            Effect::None
        }
        Msg::Failed(m) => {
            if let Some((_, input)) = &mut state.edit {
                input.error = Some(m);
            } else {
                state.message = Some(m);
            }
            Effect::None
        }
    }
}

fn on_key(state: &mut State, key: KeyEvent) -> Effect {
    if let Some((id, input)) = &mut state.edit {
        match key.code {
            KeyCode::Esc => state.edit = None,
            KeyCode::Enter => return Effect::Edit(*id, input.text.trim().to_owned()),
            _ => {
                if input.key(key) {
                    input.error = None;
                }
            }
        }
        return Effect::None;
    }
    state.message = None;
    let rows = state.rows();
    let row = rows.get(state.selected).copied();
    match key.code {
        KeyCode::Esc => Effect::Close,
        KeyCode::Char('j') | KeyCode::Down => {
            state.selected = (state.selected + 1).min(rows.len().saturating_sub(1));
            Effect::None
        }
        KeyCode::Char('k') | KeyCode::Up => {
            state.selected = state.selected.saturating_sub(1);
            Effect::None
        }
        KeyCode::Enter => {
            if let Some(Row::HiddenCount(_)) = row {
                state.open = !state.open;
            }
            Effect::None
        }
        KeyCode::Char('e') => {
            if let Some(Row::Entry(e) | Row::Hidden(e)) = row {
                state.edit = Some((e.rule_id, TextInput::new(e.pattern.clone())));
            }
            Effect::None
        }
        KeyCode::Char('x') => match row {
            Some(Row::Entry(e) | Row::Hidden(e)) => Effect::Unblock(e.rule_id),
            _ => Effect::None,
        },
        KeyCode::Char('H') => match row {
            Some(Row::Entry(e)) => Effect::Hide(e.rule_id),
            Some(Row::Hidden(e)) => Effect::Unhide(e.rule_id),
            _ => Effect::None,
        },
        _ => Effect::None,
    }
}

/// Creation date at the local `offset` as `YYYY-MM-DD`.
fn created(ms: i64, offset: jiff::tz::Offset) -> String {
    jiff::Timestamp::from_millisecond(ms).map_or_else(
        |_| String::new(),
        |t| offset.to_datetime(t).date().to_string(),
    )
}

fn entry_line(e: &BlockedEntry, hidden: bool, offset: jiff::tz::Offset) -> Line<'static> {
    let mark = if hidden { "  (hidden)" } else { "" };
    let text = format!(
        "{}  {}  {} hits{mark}",
        e.pattern,
        created(e.created_at, offset),
        e.hits
    );
    if hidden {
        Line::styled(text, Style::default().add_modifier(Modifier::DIM))
    } else {
        Line::raw(text)
    }
}

pub fn draw(state: &State, frame: &mut Frame, area: Rect) {
    let [head, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(area);
    frame.render_widget(
        Paragraph::new(Line::styled(
            "Blocked: redacted at the sensor, never tracked as text",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        head,
    );
    let rows = state.rows();
    let items: Vec<ListItem> = rows
        .iter()
        .map(|r| match r {
            Row::Entry(e) => ListItem::new(entry_line(e, false, state.offset)),
            Row::Hidden(e) => ListItem::new(entry_line(e, true, state.offset)),
            Row::HiddenCount(n) => ListItem::new(Line::styled(
                format!("{n} hidden"),
                Style::default().add_modifier(Modifier::DIM),
            )),
        })
        .collect();
    if items.is_empty() {
        frame.render_widget(Paragraph::new("Nothing blocked."), body);
    } else {
        let mut list = ListState::default();
        list.select(Some(state.selected.min(items.len() - 1)));
        frame.render_stateful_widget(
            List::new(items).highlight_style(Style::default().add_modifier(Modifier::REVERSED)),
            body,
            &mut list,
        );
    }
    if let Some((_, input)) = &state.edit {
        let at = input
            .text
            .char_indices()
            .nth(input.cursor)
            .map_or(input.text.len(), |(i, _)| i);
        let (before, after) = input.text.split_at(at);
        let line = match &input.error {
            Some(e) => Line::styled(e.clone(), Style::default().fg(Color::Red)),
            None => Line::raw(format!("pattern: {before}▏{after}")),
        };
        frame.render_widget(Paragraph::new(line), foot);
    } else if let Some(m) = &state.message {
        frame.render_widget(Paragraph::new(m.as_str()), foot);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn key(c: KeyCode) -> Msg {
        Msg::Key(KeyEvent::new(c, KeyModifiers::NONE))
    }

    fn entry(id: i64, p: &str) -> BlockedEntry {
        BlockedEntry {
            rule_id: id,
            pattern: p.to_owned(),
            created_at: 0,
            hits: 3,
        }
    }

    fn loaded(entries: Vec<BlockedEntry>, hidden: Vec<BlockedEntry>) -> State {
        let mut s = State::default();
        update(
            &mut s,
            Msg::Loaded {
                entries,
                hidden,
                offset: jiff::tz::Offset::UTC,
            },
        );
        s
    }

    fn labels(s: &State) -> Vec<String> {
        s.rows()
            .iter()
            .map(|r| match r {
                Row::Entry(e) => e.pattern.clone(),
                Row::Hidden(e) => format!("hidden:{}", e.pattern),
                Row::HiddenCount(n) => format!("{n} hidden"),
            })
            .collect()
    }

    #[test]
    fn created_date_is_local() {
        // 2026-03-09 23:00 UTC is already the 10th at UTC+2.
        let ms = 1_773_097_200_000;
        let plus2 = jiff::tz::Offset::from_hours(2).unwrap();
        assert_eq!(created(ms, plus2), "2026-03-10");
        assert_eq!(created(ms, jiff::tz::Offset::UTC), "2026-03-09");
    }

    #[test]
    fn x_unblocks() {
        let mut s = loaded(vec![entry(1, "a"), entry(2, "b")], vec![]);
        update(&mut s, key(KeyCode::Char('j')));
        assert_eq!(update(&mut s, key(KeyCode::Char('x'))), Effect::Unblock(2));
    }

    #[test]
    fn shift_h_hides() {
        let mut s = loaded(vec![entry(1, "a")], vec![]);
        assert_eq!(update(&mut s, key(KeyCode::Char('H'))), Effect::Hide(1));
    }

    #[test]
    fn hidden_entries_show_as_count_only() {
        let s = loaded(vec![entry(1, "a")], vec![entry(2, "b"), entry(3, "c")]);
        assert_eq!(labels(&s), ["a", "2 hidden"]);
    }

    #[test]
    fn enter_on_hidden_count_reveals_entries() {
        let mut s = loaded(vec![entry(1, "a")], vec![entry(2, "b")]);
        update(&mut s, key(KeyCode::Char('j')));
        update(&mut s, key(KeyCode::Enter));
        assert_eq!(labels(&s), ["a", "1 hidden", "hidden:b"]);
        update(&mut s, key(KeyCode::Enter));
        assert_eq!(labels(&s), ["a", "1 hidden"]);
    }

    #[test]
    fn shift_h_on_hidden_entry_unhides() {
        let mut s = loaded(vec![entry(1, "a")], vec![entry(2, "b")]);
        update(&mut s, key(KeyCode::Char('j')));
        update(&mut s, key(KeyCode::Enter));
        update(&mut s, key(KeyCode::Char('j')));
        assert_eq!(update(&mut s, key(KeyCode::Char('H'))), Effect::Unhide(2));
        // The reload after the effect puts it back in the main list.
        update(
            &mut s,
            Msg::Loaded {
                entries: vec![entry(1, "a"), entry(2, "b")],
                hidden: vec![],
                offset: jiff::tz::Offset::UTC,
            },
        );
        assert_eq!(labels(&s), ["a", "b"]);
    }

    #[test]
    fn e_edits_pattern_inline() {
        let mut s = loaded(vec![entry(1, "a")], vec![]);
        update(&mut s, key(KeyCode::Char('e')));
        assert!(s.is_typing());
        update(&mut s, key(KeyCode::Char('b')));
        assert_eq!(
            update(&mut s, key(KeyCode::Enter)),
            Effect::Edit(1, "ab".to_owned())
        );
        update(&mut s, Msg::Failed("bad".to_owned()));
        assert!(s.is_typing(), "a rejected edit stays open");
        assert_eq!(update(&mut s, key(KeyCode::Esc)), Effect::None);
        assert_eq!(update(&mut s, key(KeyCode::Esc)), Effect::Close);
    }
}
