//! `lazytrack event <source>`: silent for known sources, never fails, never touches the DB.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::io::Read;

use super::model::Source;
use super::{logic, service};
use crate::core::time::{Clock, SystemClock};

/// Cap on stdin read; anything beyond is ignored (and the line then fails to parse).
const MAX_INPUT_BYTES: u64 = 1024 * 1024;

/// Append stdin JSON to the spool. Every error is swallowed: hooks must never break.
/// An unregistered source writes nothing, says so in one stderr line (the source
/// name only), and still exits 0.
pub fn event(source: &str, sources: &[Source]) {
    if logic::registered(sources, source).is_none() {
        eprintln!("lazytrack: unknown event source `{source}`; nothing recorded");
        return;
    }
    let Some(input) = read_stdin(MAX_INPUT_BYTES) else {
        return;
    };
    let Some(line) = logic::encode_line(&input, SystemClock.now()) else {
        return;
    };
    if let Ok(dir) = service::dir() {
        let _ = service::append(&dir, source, &line);
    }
}

/// Stdin up to `limit` bytes; `None` on a read error.
#[must_use]
pub fn read_stdin(limit: u64) -> Option<Vec<u8>> {
    let mut input = Vec::new();
    std::io::stdin().take(limit).read_to_end(&mut input).ok()?;
    Some(input)
}
