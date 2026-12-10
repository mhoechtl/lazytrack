//! Sensor log contract v1 (D27 in `lazy-track-design.md`): each long-running sensor
//! appends its own redacted JSONL log, and lazytrack ingests it. This module is the
//! contract only and imports nothing from the rest of the crate (`tests/boundaries.rs`),
//! so a sensor can be built from it alone.
//!
//! # Layout
//!
//! `sensors/<sensor>/` under the data dir ([`sensors_dir`]) holds `manifest.json`
//! ([`Manifest`], written atomically at writer start), `writer.lock` ([`LOCK_FILE`], held
//! for the writer's lifetime: a second writer gets [`Error::AlreadyRunning`]) and one
//! `YYYY-MM-DD.jsonl` per **UTC date of the write** (not of the line's `ts`). Next to the
//! sensor dirs, lazytrack writes [`REDACT_FILE`]. Dirs are 0700, files 0600.
//!
//! # Lines
//!
//! One JSON object per `\n`-terminated line ([`Line`], [`encode`], [`parse`]):
//! `v` (contract, [`CONTRACT`]), `id` (unique per sensor forever; consumers treat it as
//! opaque), `ts` (RFC 3339 UTC with milliseconds), `off` (local UTC offset in seconds),
//! `shape`, `stream`, `dur` (milliseconds, spans only), `data` (`{}` when redacted),
//! `boot` (kernel boot id) and `redact_rule` (present iff redacted; `0` = fail-closed).
//! Data keys use `ActivityWatch` names where one exists (`app`, `title`, `status`). A
//! title is capped at [`TITLE_MAX_BYTES`].
//!
//! Shapes ([`Shape`]): a **state** holds until the next state of the same stream, or
//! until no pulse came for twice the manifest's `pulse_s`; a **span** is
//! `[ts, ts + dur)`; a **point** is an instant (`sensor` `start`/`stop`); a **pulse** is
//! liveness, merged into coverage and never stored as an event.
//!
//! Unknown keys are ignored, so additive changes stay v1. A line with a newer `v` stops
//! the reader at that line ([`Chunk::unsupported`]) so nothing after it is skipped.
//!
//! # Writer
//!
//! [`Writer::write`] picks the file by write date, and before each append checks that
//! the open file is still the one at its path. On a new file (rollover, or the old one
//! deleted or replaced) it first copies every open state, byte for byte, so each day
//! file can be read alone; the consumer upserts by `id`, so the copy is a no-op.
//!
//! # Reader
//!
//! A consumer stores `(inode, offset)` per file and commits it with the rows it
//! produced; [`start_offset`] restarts at 0 for a new inode or a shorter file. A
//! deleted file's inode may be reused, so a consumer also checks a few bytes before the
//! offset still match what it read. [`parse_chunk`] leaves a torn last line for the next pass and skips corrupt lines.
//!
//! # `redact.toml`
//!
//! Written only by lazytrack ([`encode_redact`]): `contract` plus `[[rule]]` entries of
//! `id`, `kind`, `pattern`. A sensor reloads it when the file changes ([`Redactor`]).
//! A missing or invalid file, an unknown `contract` or `kind`, or a pattern that does not
//! compile makes every window redacted under rule 0 until a valid file appears.
mod error;
mod line;
mod manifest;
mod paths;
mod reader;
mod redact;
mod writer;

pub use error::{Error, Result};
pub use line::{Line, Parsed, Shape, TITLE_MAX_BYTES, encode, parse};
pub use manifest::{MANIFEST_FILE, Manifest, read_manifest};
pub use paths::{
    create_private_dir, date_of_file, day_file_name, sensors_dir, utc_date, write_atomic,
};
pub use reader::{
    Chunk, DayFile, last_ts, list_day_files, list_sensors, parse_chunk, remove_day, start_offset,
};
pub use redact::{REDACT_FILE, RedactRule, Redactor, WindowSubject, encode_redact};
pub use writer::{LOCK_FILE, Writer};

/// Contract version this build writes and reads.
pub const CONTRACT: u32 = 1;

/// Pulse interval a reader assumes when a sensor has no readable manifest.
pub const DEFAULT_PULSE_S: u32 = 60;
