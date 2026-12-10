//! Attribution: one honest account of the day. Timer (foreground) and Claude turns
//! (background) are sliced and split by weight so wall-clock time is never counted twice.
//! Inputs come in as plain data (gathered by `compose`); results land in `allocations`
//! and `blocks`, which reports and Today read.

pub mod logic;
pub mod model;
pub mod service;
mod store;

pub use logic::{ABSORB_MAX_S, DisplayBlock, MIN_BLOCK_S, display_blocks};
pub use model::{
    AgentTurn, Allocation, Block, FgCandidate, FgEvidence, FgSource, Inputs, Interval,
    OverrideAction, RangeOverride, TopicKey, Weights,
};
