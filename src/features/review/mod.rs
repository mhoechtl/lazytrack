//! Time-range overrides: interval edits (reassign, edit, delete, merge, cut) and undo.
//! Stored events are never changed; edits are override rows applied on read.

pub mod logic;
pub mod model;
pub mod service;
mod store;

pub use logic::{apply_overrides, closed, join_at};
pub use model::{Action, Error, Override, Span};
