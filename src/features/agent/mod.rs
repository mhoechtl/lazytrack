//! Coding agent sessions, generic over adapters: turns and sessions derived on ingest,
//! topic picks, and the Today lane. Adapters (`claude`) parse their own hook input.

pub mod logic;
mod model;
pub mod service;
pub mod store;
pub mod view;

pub use model::{
    Agent, AssignFn, Assignment, LaneRow, RedactFn, Rules, Session, SessionFacts, StoredTurn, Turn,
    TurnSource,
};
