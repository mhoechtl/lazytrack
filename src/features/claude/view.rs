//! Read-only Claude lane under the Today view: one line per session.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::model::LaneRow;
use crate::core::time::Instant;

/// Most session lines shown; the rest are summarised in the header.
pub const MAX_ROWS: usize = 6;

#[derive(Debug, Default)]
pub struct State {
    pub rows: Vec<LaneRow>,
}

impl State {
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

fn hhmm(i: Instant) -> String {
    i.offset.to_datetime(i.utc).strftime("%H:%M").to_string()
}

fn dur(secs: i64) -> String {
    format!("{}:{:02}", secs / 3600, secs % 3600 / 60)
}

fn row_line(r: &LaneRow) -> Line<'static> {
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
    parts.push(Span::styled(
        format!("  {spans}"),
        Style::default().add_modifier(Modifier::DIM),
    ));
    Line::from(parts)
}

pub fn draw(state: &State, frame: &mut Frame, area: Rect) {
    if state.rows.is_empty() {
        return;
    }
    let total: i64 = state.rows.iter().map(|r| r.active_seconds).sum();
    let more = state.rows.len().saturating_sub(MAX_ROWS);
    let head = if more > 0 {
        format!("Claude  {}  (+{more} more)", dur(total))
    } else {
        format!("Claude  {}", dur(total))
    };
    let mut lines = vec![Line::styled(
        head,
        Style::default().add_modifier(Modifier::BOLD),
    )];
    lines.extend(state.rows.iter().take(MAX_ROWS).map(row_line));
    frame.render_widget(Paragraph::new(lines), area);
}
