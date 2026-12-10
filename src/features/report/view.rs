//! Week tab: grid of topic totals, Monday to Sunday. A day is selected to tidy or lock.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Cell, Paragraph, Row, Table};

use super::logic::hm;
use super::model::DayReport;
use crate::core::time::Day;

/// Keys this view handles, for the hint bar.
pub const HINTS: &[(&str, &str)] = &[("h l", "day"), ("T", "tidy"), ("L", "lock"), ("u", "undo")];

use crate::features::tracking::view::LOCK_MARK;

#[derive(Default)]
pub struct State {
    pub reports: Option<Vec<DayReport>>,
    pub message: Option<String>,
    /// Selected day column; the app starts it on today.
    pub selected: Option<usize>,
    /// Locked flag per report day, set by the app.
    pub locked: Vec<bool>,
}

pub enum Msg {
    Key(KeyEvent),
    Loaded(Vec<DayReport>),
    Failed(String),
    Done(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    None,
    Tidy(Day),
    Lock(Day),
    /// `u` on a locked day: unlock that day alone.
    Unlock(Day),
    Undo,
}

impl State {
    fn selected_day(&self) -> Option<Day> {
        Some(self.reports.as_ref()?.get(self.selected?)?.day)
    }
}

pub fn update(state: &mut State, msg: Msg) -> Effect {
    match msg {
        Msg::Loaded(r) => {
            let last = r.len().saturating_sub(1);
            state.selected = state.selected.map(|i| i.min(last));
            state.reports = Some(r);
            state.message = None;
            Effect::None
        }
        Msg::Failed(m) | Msg::Done(m) => {
            state.message = Some(m);
            Effect::None
        }
        Msg::Key(key) => {
            let len = state.reports.as_ref().map_or(0, Vec::len);
            let i = state.selected.unwrap_or(0);
            match key.code {
                KeyCode::Char('h') | KeyCode::Left => {
                    state.selected = Some(i.saturating_sub(1));
                    Effect::None
                }
                KeyCode::Char('l') | KeyCode::Right => {
                    state.selected = Some((i + 1).min(len.saturating_sub(1)));
                    Effect::None
                }
                KeyCode::Char('T') => state.selected_day().map_or(Effect::None, Effect::Tidy),
                KeyCode::Char('L') => state.selected_day().map_or(Effect::None, Effect::Lock),
                KeyCode::Char('u') => match state.selected_day() {
                    Some(d) if state.locked.get(i).copied().unwrap_or(false) => Effect::Unlock(d),
                    _ => Effect::Undo,
                },
                _ => Effect::None,
            }
        }
    }
}

/// One row per topic: seconds per weekday (Monday first) and the week total.
#[must_use]
pub fn grid(reports: &[DayReport]) -> Vec<(String, [i64; 7], i64)> {
    let mut rows: Vec<(String, [i64; 7], i64)> = Vec::new();
    for (day, r) in reports.iter().take(7).enumerate() {
        for t in &r.topics {
            let i = if let Some(i) = rows.iter().position(|(n, _, _)| *n == t.topic) {
                i
            } else {
                rows.push((t.topic.clone(), [0; 7], 0));
                rows.len() - 1
            };
            rows[i].1[day] += t.seconds;
            rows[i].2 += t.seconds;
        }
    }
    rows.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    rows
}

fn cell(seconds: i64) -> String {
    if seconds == 0 {
        String::new()
    } else {
        hm(seconds)
    }
}

pub fn draw(state: &State, frame: &mut Frame, area: Rect) {
    let Some(reports) = &state.reports else {
        let text = state.message.as_deref().unwrap_or("Loading…");
        frame.render_widget(Paragraph::new(text.to_owned()), area);
        return;
    };
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut header = vec![Cell::from("Topic")];
    header.extend(reports.iter().enumerate().map(|(i, r)| {
        let mut text = r.day.0.strftime("%a %d").to_string();
        if state.locked.get(i).copied().unwrap_or(false) {
            text.push_str(LOCK_MARK);
        }
        let cell = Cell::from(text);
        if state.selected == Some(i) {
            cell.style(Style::default().add_modifier(Modifier::REVERSED))
        } else {
            cell
        }
    }));
    header.push(Cell::from("Total"));
    let mut rows: Vec<Row> = grid(reports)
        .into_iter()
        .map(|(name, days, total)| {
            let mut cells = vec![name];
            cells.extend(days.iter().take(reports.len()).map(|s| cell(*s)));
            cells.push(hm(total));
            Row::new(cells)
        })
        .collect();
    let breaks: i64 = reports.iter().map(|r| r.break_seconds).sum();
    if breaks > 0 {
        let mut cells = vec!["Breaks".to_owned()];
        cells.extend(reports.iter().map(|r| cell(r.break_seconds)));
        cells.push(hm(breaks));
        rows.push(Row::new(cells).style(Style::default().add_modifier(Modifier::DIM)));
    }
    let mut widths = vec![Constraint::Min(12)];
    widths.extend(std::iter::repeat_n(
        // "Thu 10" plus the two-column lock mark.
        Constraint::Length(8),
        reports.len() + 1,
    ));
    let [table, foot] =
        ratatui::layout::Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(area);
    frame.render_widget(
        Table::new(rows, widths).header(Row::new(header).style(bold)),
        table,
    );
    if let Some(m) = &state.message {
        frame.render_widget(Paragraph::new(m.clone()), foot);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::features::report::TopicTotal;
    use crossterm::event::KeyModifiers;

    fn day(i: i8, topics: &[(&str, i64)]) -> DayReport {
        DayReport {
            day: Day(jiff::civil::date(2026, 3, 9 + i)),
            topics: topics
                .iter()
                .map(|(n, s)| TopicTotal {
                    topic: (*n).to_owned(),
                    seconds: *s,
                    description: String::new(),
                })
                .collect(),
            break_seconds: 0,
            agent_only_seconds: 0,
            tracked_seconds: 0,
        }
    }

    #[test]
    fn week_view_totals_column() {
        let g = grid(&[day(0, &[("a", 60), ("b", 30)]), day(2, &[("a", 120)])]);
        assert_eq!(g[0].0, "a");
        assert_eq!(g[0].1[0], 60);
        assert_eq!(g[0].1[1], 120);
        assert_eq!(g[0].2, 180);
        assert_eq!(g[1].2, 30);
    }

    fn key(c: char) -> Msg {
        Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
    }

    #[test]
    fn week_keys_act_on_the_selected_day() {
        let mut s = State::default();
        update(
            &mut s,
            Msg::Loaded(vec![day(0, &[]), day(1, &[]), day(2, &[])]),
        );
        s.selected = Some(2);
        assert_eq!(update(&mut s, key('h')), Effect::None);
        assert_eq!(update(&mut s, key('L')), Effect::Lock(day(1, &[]).day));
        assert_eq!(update(&mut s, key('T')), Effect::Tidy(day(1, &[]).day));
        update(&mut s, key('l'));
        update(&mut s, key('l'));
        assert_eq!(s.selected, Some(2), "stops at the last day");
    }

    #[test]
    fn u_on_a_locked_day_unlocks_only_it() {
        let mut s = State::default();
        update(&mut s, Msg::Loaded(vec![day(0, &[]), day(1, &[])]));
        s.locked = vec![false, true];
        s.selected = Some(0);
        assert_eq!(update(&mut s, key('u')), Effect::Undo);
        s.selected = Some(1);
        assert_eq!(update(&mut s, key('u')), Effect::Unlock(day(1, &[]).day));
    }
}
