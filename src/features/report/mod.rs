//! Reports: `lazytrack report [DAY|week] --format md|csv` and the TUI Week tab.
//! Totals come from `attribution` blocks, breaks from `review` spans; rounding
//! happens only when rendering.

pub mod cmd;
pub mod logic;
pub mod model;
pub mod service;
pub mod view;

pub use logic::{largest_remainder, round_units};
pub use model::{DayReport, Error, Format, Range, TopicNote, TopicTotal};
