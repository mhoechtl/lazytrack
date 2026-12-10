//! One contract-v1 line: encode and parse. Pure.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::CONTRACT;

/// A longer `title` is cut to this many bytes, on a char boundary, before encoding.
pub const TITLE_MAX_BYTES: usize = 1024;

/// How a line's interval is read (contract S1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    /// Holds until the next state of the same stream or the pulse timeout.
    State,
    /// `[ts, ts + dur)`, known at write time.
    Span,
    /// An instant.
    Point,
    /// Liveness; merged into coverage, never stored as an event.
    Pulse,
}

/// One decoded line. Times are UTC milliseconds; `off_s` is the local offset at `ts`.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub v: u32,
    pub id: String,
    pub ts_ms: i64,
    pub off_s: i32,
    pub shape: Shape,
    pub stream: String,
    pub dur_ms: Option<i64>,
    pub data: Map<String, Value>,
    pub boot: String,
    pub redact_rule: Option<i64>,
}

/// Result of parsing one line.
#[derive(Debug)]
pub enum Parsed {
    Ok(Line),
    /// Complete but not a valid v1 line: skipped.
    Corrupt,
    /// Written by a newer contract: the reader stops before it.
    Unsupported,
}

#[derive(Serialize, Deserialize)]
struct Wire {
    v: u32,
    id: String,
    ts: String,
    off: i32,
    shape: Shape,
    stream: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dur: Option<i64>,
    data: Map<String, Value>,
    boot: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    redact_rule: Option<i64>,
}

const TS_FORMAT: &str = "%Y-%m-%dT%H:%M:%S%.3fZ";

fn cap(s: &mut String, max: usize) {
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
}

/// One JSON object plus `\n`. The title is capped at [`TITLE_MAX_BYTES`]; serde escapes
/// newlines, so a title can never break the line.
#[must_use]
pub fn encode(line: &Line) -> Vec<u8> {
    let ts = jiff::Timestamp::from_millisecond(line.ts_ms).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let mut data = line.data.clone();
    if let Some(Value::String(t)) = data.get_mut("title") {
        cap(t, TITLE_MAX_BYTES);
    }
    let wire = Wire {
        v: line.v,
        id: line.id.clone(),
        ts: ts.strftime(TS_FORMAT).to_string(),
        off: line.off_s,
        shape: line.shape,
        stream: line.stream.clone(),
        dur: line.dur_ms,
        data,
        boot: line.boot.clone(),
        redact_rule: line.redact_rule,
    };
    // A map of JSON values with string keys always serializes; an empty result would be
    // a lone newline, which the reader skips as corrupt.
    let mut out = serde_json::to_vec(&wire).unwrap_or_default();
    out.push(b'\n');
    out
}

/// Parse one line without its `\n`. A `v` above [`CONTRACT`] is `Unsupported` whatever
/// else the line holds; any other defect is `Corrupt`.
#[must_use]
pub fn parse(bytes: &[u8]) -> Parsed {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return Parsed::Corrupt;
    };
    match value.get("v").and_then(Value::as_u64) {
        Some(v) if v > u64::from(CONTRACT) => return Parsed::Unsupported,
        Some(_) => {}
        None => return Parsed::Corrupt,
    }
    let Ok(w) = serde_json::from_value::<Wire>(value) else {
        return Parsed::Corrupt;
    };
    let Ok(ts) = w.ts.parse::<jiff::Timestamp>() else {
        return Parsed::Corrupt;
    };
    let dur_ok = match (w.shape, w.dur) {
        (Shape::Span, Some(d)) => d >= 0,
        (Shape::Span, None) => false,
        (_, d) => d.is_none(),
    };
    if !dur_ok {
        return Parsed::Corrupt;
    }
    Parsed::Ok(Line {
        v: w.v,
        id: w.id,
        ts_ms: ts.as_millisecond(),
        off_s: w.off,
        shape: w.shape,
        stream: w.stream,
        dur_ms: w.dur,
        data: w.data,
        boot: w.boot,
        redact_rule: w.redact_rule,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn line(shape: Shape, dur: Option<i64>, data: &Value) -> Line {
        Line {
            v: CONTRACT,
            id: "k1-0".to_owned(),
            ts_ms: 1_796_000_000_123,
            off_s: 3600,
            shape,
            stream: "window".to_owned(),
            dur_ms: dur,
            data: data.as_object().unwrap().clone(),
            boot: "b".to_owned(),
            redact_rule: None,
        }
    }

    fn strip(b: &[u8]) -> &[u8] {
        b.strip_suffix(b"\n").unwrap()
    }

    #[test]
    fn encode_escapes_and_caps_title() {
        let title = format!("a\nb\"c, d >> e{}", "ü".repeat(5000));
        let l = line(Shape::State, None, &json!({"app": "kitty", "title": title}));
        let b = encode(&l);
        assert_eq!(b.split(|&c| c == b'\n').count(), 2);
        assert_eq!(b.last(), Some(&b'\n'));
        let Parsed::Ok(back) = parse(strip(&b)) else {
            panic!("did not parse back");
        };
        let t = back.data["title"].as_str().unwrap();
        assert!(t.len() <= TITLE_MAX_BYTES);
        assert!(t.starts_with("a\nb\"c, d >> e"));
        assert_eq!(back.ts_ms, l.ts_ms);
        assert_eq!(back.off_s, 3600);
    }

    #[test]
    fn ts_is_rfc3339_utc_millis() {
        let b = encode(&line(Shape::Point, None, &json!({})));
        let v: Value = serde_json::from_slice(strip(&b)).unwrap();
        let ts: jiff::Timestamp = v["ts"].as_str().unwrap().parse().unwrap();
        assert_eq!(ts.as_millisecond(), 1_796_000_000_123);
        assert_eq!(&v["ts"].as_str().unwrap()[19..], ".123Z");
        assert!(v.get("dur").is_none() && v.get("redact_rule").is_none());
    }

    #[test]
    fn span_requires_dur() {
        let span = encode(&line(Shape::Span, None, &json!({})));
        assert!(matches!(parse(strip(&span)), Parsed::Corrupt));
        let state = encode(&line(Shape::State, Some(5), &json!({})));
        assert!(matches!(parse(strip(&state)), Parsed::Corrupt));
        let neg = encode(&line(Shape::Span, Some(-1), &json!({})));
        assert!(matches!(parse(strip(&neg)), Parsed::Corrupt));
        let ok = encode(&line(Shape::Span, Some(5), &json!({})));
        assert!(matches!(parse(strip(&ok)), Parsed::Ok(l) if l.dur_ms == Some(5)));
    }

    #[test]
    fn newer_version_is_unsupported() {
        let raw = br#"{"v":2,"whatever":true}"#;
        assert!(matches!(parse(raw), Parsed::Unsupported));
        assert!(matches!(parse(b"not json"), Parsed::Corrupt));
        assert!(matches!(parse(br#"{"v":1}"#), Parsed::Corrupt));
    }

    #[test]
    fn unknown_keys_ignored() {
        let raw = br#"{"v":1,"id":"x","ts":"2026-12-10T09:15:02.123Z","off":0,"shape":"pulse","stream":"sensor","data":{},"boot":"b","future":[1]}"#;
        assert!(matches!(parse(raw), Parsed::Ok(l) if l.shape == Shape::Pulse));
        let bad_shape = br#"{"v":1,"id":"x","ts":"2026-12-10T09:15:02.123Z","off":0,"shape":"blob","stream":"sensor","data":{},"boot":"b"}"#;
        assert!(matches!(parse(bad_shape), Parsed::Corrupt));
    }

    #[test]
    fn redacted_line_round_trips() {
        let mut l = line(Shape::State, None, &json!({}));
        l.redact_rule = Some(0);
        let Parsed::Ok(back) = parse(strip(&encode(&l))) else {
            panic!();
        };
        assert_eq!(back, l);
    }
}
