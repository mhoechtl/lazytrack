//! JSONL spool: `lt event <source>` appends without the DB; every DB-opening run drains it into `events`.

pub mod cmd;
mod logic;
mod model;
pub mod service;
mod store;

pub use model::DrainStats;
