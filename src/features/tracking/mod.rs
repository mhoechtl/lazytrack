//! Topics and the manual timer: `lt start`, `lt stop`, `lt status`.

pub mod cmd;
pub mod logic;
pub mod model;
pub mod service;
mod store;

pub use logic::intervals;
pub use model::{Error, TimerEvent, TimerInterval, Topic, TopicId};
