//! Printing for `lazytrack calendar`. Ids, counts, status codes and a feed's host (a
//! file source shows as `file`) only: never a feed path, file name or event title.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use super::model::{Added, Result, SyncOutcome, SyncStatus};
use super::service;
use crate::core::ctx::Ctx;

/// Prints what `calendar add` did. True when the first fetch failed: the source is
/// saved and a later sync fills it, but the command exits non-zero.
#[must_use]
pub fn added(a: &Added) -> bool {
    if a.userinfo_stripped {
        println!("user name and password removed from the address before storing it");
    }
    let o = a.outcome;
    if o.status == SyncStatus::Offline {
        eprintln!("calendar {} added: fetch failed, will retry", o.source_id);
        return true;
    }
    println!("calendar {} added: {} events", o.source_id, o.events);
    if !o.status.reached() {
        println!("status: {}", o.status.code());
    }
    false
}

/// `calendar list`: `id  kind  host  last sync  events  status`, tab separated; the
/// host column of a file source is just `file`.
pub fn list(ctx: &Ctx) -> Result<()> {
    let offset = ctx.clock.now().offset;
    for s in service::list(ctx)? {
        let synced = s
            .last_ok_ms
            .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
            .map_or_else(
                || "never".to_owned(),
                |t| offset.to_datetime(t).strftime("%Y-%m-%d %H:%M").to_string(),
            );
        println!(
            "{}\t{}\t{}\t{}\t{} events\t{}",
            s.id,
            s.kind.as_str(),
            s.url,
            synced,
            s.events,
            s.last_status.as_deref().unwrap_or("-"),
        );
    }
    Ok(())
}

/// `calendar remove <id>`. True when there was no such source.
pub fn remove(ctx: &Ctx, id: i64) -> Result<bool> {
    if service::remove(ctx, id)? {
        println!("calendar {id} removed");
        return Ok(false);
    }
    eprintln!("no calendar {id}");
    Ok(true)
}

/// `calendar sync`: one line per source. True when no source was reached.
#[must_use]
pub fn synced(outcomes: &[SyncOutcome]) -> bool {
    if outcomes.is_empty() {
        println!("no calendars; add one with `lazytrack calendar add <path|url>`");
        return false;
    }
    for o in outcomes {
        println!(
            "calendar {}: {} events, {}",
            o.source_id,
            o.events,
            o.status.code()
        );
    }
    !outcomes.iter().any(|o| o.status.reached())
}
