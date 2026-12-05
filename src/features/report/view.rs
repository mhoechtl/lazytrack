//! Week tab: read-only grid of topic totals, Monday to Sunday.

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Paragraph, Row, Table};

use super::logic::hm;
use super::model::DayReport;

/// Keys this view handles, for the hint bar.
pub const HINTS: &[(&str, &str)] = &[];

#[derive(Default)]
pub struct State {
    pub reports: Option<Vec<DayReport>>,
    pub message: Option<String>,
}

pub enum Msg {
    Loaded(Vec<DayReport>),
    Failed(String),
}

pub fn update(state: &mut State, msg: Msg) {
    match msg {
        Msg::Loaded(r) => {
            state.reports = Some(r);
            state.message = None;
        }
        Msg::Failed(m) => state.message = Some(m),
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
    let mut header = vec!["Topic".to_owned()];
    header.extend(
        reports
            .iter()
            .map(|r| r.day.0.strftime("%a %d").to_string()),
    );
    header.push("Total".to_owned());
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
        Constraint::Length(7),
        reports.len() + 1,
    ));
    frame.render_widget(
        Table::new(rows, widths).header(Row::new(header).style(bold)),
        area,
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::time::Day;
    use crate::features::report::TopicTotal;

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
}
