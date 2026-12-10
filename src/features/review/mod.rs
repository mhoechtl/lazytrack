//! Time-range overrides: interval edits (reassign, edit, delete, merge, cut) and undo.
//! Stored events are never changed; edits are override rows applied on read.

pub mod blocked_view;
pub mod logic;
pub mod model;
pub mod service;
pub mod sort;
pub mod sort_view;
mod store;

pub use logic::{apply_overrides, closed, join_at};
pub use model::{Action, Answer, Error, Override, Span, UndoNote, Undone};
pub use service::new_batch_in;
pub use sort::{Card, SNOOZE_DAYS, SORT_MIN_S};
