//! Calendar (ICS) import: meetings from a feed claim tracked time. Only `ics.rs`
//! names the parser crate; the feed URL and event titles never leave this feature as text.

mod ics;
mod logic;
mod model;
mod store;

pub use model::{Error, FetchState, Meeting, NewEvent, Result, SecretUrl, Source, SourceKind};
pub use store::{
    delete_source, events_between, insert_source, replace_events, set_fetch_state, set_owner_email,
    source, sources,
};
