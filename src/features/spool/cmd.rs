//! `lt event <source>`: silent, never fails, never touches the DB.

use std::io::Read;

use super::{logic, service};
use crate::core::time::{Clock, SystemClock};

/// Cap on stdin read; anything beyond is ignored (and the line then fails to parse).
const MAX_INPUT_BYTES: u64 = 1024 * 1024;

/// Append stdin JSON to the spool. Every error is swallowed: hooks must never break.
pub fn event(source: &str) {
    let mut input = Vec::new();
    if std::io::stdin()
        .take(MAX_INPUT_BYTES)
        .read_to_end(&mut input)
        .is_err()
    {
        return;
    }
    let Some(line) = logic::encode_line(&input, SystemClock.now()) else {
        return;
    };
    if let Ok(dir) = service::dir() {
        let _ = service::append(&dir, source, &line);
    }
}
