//! Topics, the manual timer, breaks and notes: `lazytrack start`, `lazytrack stop`, `lazytrack status`, `lazytrack break`, `lazytrack note`.

pub mod cmd;
pub mod logic;
pub mod model;
pub mod service;
mod store;
pub mod view;

pub use logic::{intervals, note_slot};
pub use model::{Error, HintSpan, Note, Slot, TimerEvent, TimerInterval, Topic, TopicId};
pub use store::SOURCE;
