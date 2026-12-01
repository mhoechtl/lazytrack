//! Topics, the manual timer, breaks and notes: `lt start`, `lt stop`, `lt status`, `lt break`, `lt note`.

pub mod cmd;
pub mod logic;
pub mod model;
pub mod service;
mod store;
pub mod view;

pub use logic::{intervals, note_slot};
pub use model::{Error, Note, Slot, TimerEvent, TimerInterval, Topic, TopicId};
pub use store::SOURCE;
