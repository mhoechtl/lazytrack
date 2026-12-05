//! Spool data types.

/// One parsed spool line, ready for insertion into `events`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpoolLine {
    pub ts_ms: i64,
    pub utc_offset: i32,
    pub kind: String,
    /// Canonical (key-sorted) JSON, so re-delivery yields identical bytes.
    pub data_json: String,
}

/// Result of parsing a byte chunk read from a spool file.
#[derive(Debug, Default)]
pub struct Chunk {
    pub lines: Vec<SpoolLine>,
    /// Bytes up to and including the last newline.
    pub consumed: usize,
    /// Complete lines that could not be parsed (skipped, still consumed).
    pub corrupt: usize,
}

/// Counts from one drain pass. Never carries event content.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DrainStats {
    pub inserted: usize,
    pub duplicates: usize,
    pub corrupt: usize,
    pub rotated: usize,
    /// Spool files of unregistered sources: left on disk, never stored.
    pub unknown: usize,
}

/// A source the drain stores. Anything else in the spool is ignored, so no writer
/// can put text into the DB that no adapter vetted.
#[derive(Debug, Clone, Copy)]
pub struct Source {
    pub name: &'static str,
    /// Top-level `data` keys kept; every other key is dropped before storing.
    pub fields: &'static [&'static str],
    /// `data` key whose string value becomes `events.stream`.
    pub stream: Option<&'static str>,
}
