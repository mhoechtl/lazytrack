//! JSONL spool: `lazytrack event <source>` appends without the DB; every DB-opening run drains it into `events`.

pub mod cmd;
mod logic;
mod model;
pub mod service;
mod store;

pub use logic::encode_line;
pub use model::{DrainStats, Source, SpoolLine};
