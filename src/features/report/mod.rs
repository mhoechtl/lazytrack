//! Reports: `lt report [DAY|week] --format md|csv` and the TUI Week tab.
//! Reads effective spans from `review`; rounding happens only when rendering.

pub mod cmd;
pub mod logic;
pub mod model;
pub mod service;
pub mod view;

pub use model::{DayReport, Error, Format, Range, TopicTotal};
