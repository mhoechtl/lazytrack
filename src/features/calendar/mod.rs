//! Calendar (ICS) import: meetings from a feed claim tracked time. Only `ics.rs`
//! names the parser crate; the feed URL and event titles never leave this feature as text.

pub mod cmd;
mod fetch;
mod ics;
mod logic;
mod model;
mod service;
mod store;

pub use fetch::FetchResult;
pub use logic::{SYNC_BACK_MAX_DAYS, UrlError, sync_window};
pub use model::{
    Added, Error, FetchState, Meeting, NewEvent, Result, SecretUrl, Source, SourceKind, SourceView,
    SyncOutcome, SyncStatus,
};
pub use service::{
    Redact, SYNC_EVERY, SYNC_LEASE, add, cache_ages, drop_stale_caches, is_due, list, remove,
    spawn_sync_if_due, sync,
};
pub use store::{
    delete_source, events_between, expire_titles, insert_source, replace_events, scrub_titles,
    set_fetch_state, set_owner_email, source, sources, titled_days_before,
};
