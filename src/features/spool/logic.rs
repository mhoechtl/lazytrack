//! Pure spool rules: line encoding, parsing and offset decisions. No IO, no clock.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::model::{Chunk, Source, SpoolLine};
use crate::core::time::Instant;

/// `kind` stored when the input object has no top-level `"kind"` string.
pub const DEFAULT_KIND: &str = "event";
/// Longest encoded line kept; longer ones are dropped so one `O_APPEND` write stays atomic in practice.
pub const MAX_LINE_BYTES: usize = 64 * 1024;
/// Longest source name accepted.
const MAX_SOURCE_LEN: usize = 64;

#[derive(Serialize, Deserialize)]
struct Envelope {
    ts: i64,
    utc_offset: i32,
    kind: String,
    data: Map<String, Value>,
}

/// Sources lazytrack writes itself; external spool writers must not forge them.
const RESERVED_SOURCES: &[&str] = &[crate::features::tracking::SOURCE];

/// Source names are `[a-z0-9_-]{1,64}`: no path separators, no dots, not reserved.
/// Lowercase only, so a mistyped `Claude` cannot dodge the claude prompt filter.
#[must_use]
pub fn valid_source(source: &str) -> bool {
    !RESERVED_SOURCES.contains(&source)
        && !source.is_empty()
        && source.len() <= MAX_SOURCE_LEN
        && source
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// The registered source named `name`.
#[must_use]
pub fn registered<'a>(sources: &'a [Source], name: &str) -> Option<&'a Source> {
    sources.iter().find(|s| s.name == name)
}

/// Keep only the source's allowed keys of a canonical `data_json`, and return the
/// stream value. `None` when the JSON is not an object.
#[must_use]
pub fn vet(source: &Source, data_json: &str) -> Option<(String, Option<String>)> {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(data_json) else {
        return None;
    };
    let kept: Map<String, Value> = map
        .into_iter()
        .filter(|(k, _)| source.fields.contains(&k.as_str()))
        .collect();
    let stream = source
        .stream
        .and_then(|k| kept.get(k))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some((Value::Object(kept).to_string(), stream))
}

/// Wrap a JSON object from stdin into one spool line ending in `\n`.
/// Returns `None` for non-objects, invalid JSON or oversize lines.
#[must_use]
pub fn encode_line(input: &[u8], now: Instant) -> Option<Vec<u8>> {
    let Ok(Value::Object(data)) = serde_json::from_slice::<Value>(input) else {
        return None;
    };
    let kind = match data.get("kind") {
        Some(Value::String(k)) => k.clone(),
        _ => DEFAULT_KIND.to_owned(),
    };
    let env = Envelope {
        ts: now.utc.as_millisecond(),
        utc_offset: now.offset.seconds(),
        kind,
        data,
    };
    let mut line = serde_json::to_vec(&env).ok()?;
    line.push(b'\n');
    (line.len() <= MAX_LINE_BYTES).then_some(line)
}

fn parse_line(line: &[u8]) -> Option<SpoolLine> {
    let env: Envelope = serde_json::from_slice(line).ok()?;
    // Rows that cannot become an `Instant` would poison every later read.
    jiff::Timestamp::from_millisecond(env.ts).ok()?;
    jiff::tz::Offset::from_seconds(env.utc_offset).ok()?;
    Some(SpoolLine {
        ts_ms: env.ts,
        utc_offset: env.utc_offset,
        kind: env.kind,
        data_json: serde_json::to_string(&env.data).ok()?,
    })
}

/// Parse complete lines; the unterminated tail is left for the next pass.
#[must_use]
pub fn parse_chunk(bytes: &[u8]) -> Chunk {
    let consumed = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let mut chunk = Chunk {
        consumed,
        ..Chunk::default()
    };
    for line in bytes[..consumed].split(|&b| b == b'\n') {
        if line.is_empty() {
            continue;
        }
        match parse_line(line) {
            Some(l) => chunk.lines.push(l),
            None => chunk.corrupt += 1,
        }
    }
    chunk
}

/// Where to resume reading: 0 when unseen, replaced (inode differs) or truncated.
#[must_use]
pub fn start_offset(stored: Option<(u64, u64)>, inode: u64, len: u64) -> u64 {
    match stored {
        Some((ino, off)) if ino == inode && off <= len => off,
        _ => 0,
    }
}

/// Source name of a spool file: `src.jsonl` or `src.<inode>.rot`.
#[must_use]
pub fn source_of(file_name: &str) -> Option<&str> {
    let src = file_name.strip_suffix(".jsonl").or_else(|| {
        file_name
            .strip_suffix(".rot")
            .and_then(|r| r.split('.').next())
    })?;
    valid_source(src).then_some(src)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn now() -> Instant {
        Instant {
            utc: jiff::Timestamp::from_millisecond(1_700_000_000_123).unwrap(),
            offset: jiff::tz::Offset::from_seconds(3600).unwrap(),
        }
    }

    fn line(json: &str) -> Vec<u8> {
        encode_line(json.as_bytes(), now()).unwrap()
    }

    #[test]
    fn partial_last_line_left_for_next_pass() {
        let mut b = line(r#"{"a":1}"#);
        let first = b.len();
        b.extend_from_slice(br#"{"ts":1"#);
        let c = parse_chunk(&b);
        assert_eq!(c.lines.len(), 1);
        assert_eq!(c.consumed, first);
    }

    #[test]
    fn corrupt_line_in_middle_skipped_and_consumed() {
        let mut b = line(r#"{"a":1}"#);
        b.extend_from_slice(b"not json\n");
        b.extend_from_slice(br#"{"ts":1,"utc_offset":0,"kind":"k","data":3}"#);
        b.push(b'\n');
        b.extend_from_slice(br#"{"ts":1,"utc_offset":0,"data":{}}"#);
        b.push(b'\n');
        b.extend(line(r#"{"kind":"x"}"#));
        let c = parse_chunk(&b);
        assert_eq!(c.lines.len(), 2);
        assert_eq!(c.corrupt, 3);
        assert_eq!(c.consumed, b.len());
        assert_eq!(c.lines[1].kind, "x");
        assert_eq!(c.lines[0].kind, DEFAULT_KIND);
    }

    #[test]
    fn out_of_range_time_is_corrupt() {
        let b = b"{\"ts\":5,\"utc_offset\":999999999,\"kind\":\"k\",\"data\":{}}\n\
{\"ts\":9223372036854775807,\"utc_offset\":0,\"kind\":\"k\",\"data\":{}}\n";
        let c = parse_chunk(b);
        assert_eq!(c.lines, []);
        assert_eq!(c.corrupt, 2);
    }

    #[test]
    fn data_json_is_canonical() {
        let a = parse_chunk(&line(r#"{"b":1,"a":2}"#));
        let b = parse_chunk(&line(r#"{"a":2,"b":1}"#));
        assert_eq!(a.lines[0].data_json, b.lines[0].data_json);
    }

    #[test]
    fn encode_rejects_non_objects_and_oversize() {
        assert!(encode_line(b"[1]", now()).is_none());
        assert!(encode_line(b"not json", now()).is_none());
        let big = format!(r#"{{"x":"{}"}}"#, "a".repeat(MAX_LINE_BYTES));
        assert!(encode_line(big.as_bytes(), now()).is_none());
    }

    #[test]
    fn start_offset_resets_on_replace_or_truncate() {
        assert_eq!(start_offset(None, 1, 10), 0);
        assert_eq!(start_offset(Some((1, 5)), 1, 10), 5);
        assert_eq!(start_offset(Some((1, 5)), 2, 10), 0);
        assert_eq!(start_offset(Some((1, 5)), 1, 4), 0);
    }

    #[test]
    fn valid_source_blocks_traversal() {
        for ok in ["test", "claude", "a_b-1"] {
            assert!(valid_source(ok), "{ok}");
        }
        for bad in ["", "../x", "a.b", "Claude", &"a".repeat(65)] {
            assert!(!valid_source(bad), "{bad}");
        }
    }

    #[test]
    fn valid_source_rejects_reserved_timer_source() {
        assert!(!valid_source(crate::features::tracking::SOURCE));
        assert_eq!(source_of("manual.jsonl"), None);
    }

    #[test]
    fn source_of_parses_names() {
        assert_eq!(source_of("test.jsonl"), Some("test"));
        assert_eq!(source_of("test.123.rot"), Some("test"));
        assert_eq!(source_of("x.txt"), None);
    }
}
