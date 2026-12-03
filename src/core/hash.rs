//! Stable 64-bit FNV-1a, for the `events.dedup` column. `std`'s `DefaultHasher` may
//! change between Rust releases, which would break dedup of rows already stored.

const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const PRIME: u64 = 0x0100_0000_01b3;

/// FNV-1a over `bytes`, as the signed value `SQLite` stores (bit pattern kept).
#[must_use]
pub fn fnv1a64(bytes: &[u8]) -> i64 {
    let h = bytes
        .iter()
        .fold(OFFSET, |h, &b| (h ^ u64::from(b)).wrapping_mul(PRIME));
    i64::from_ne_bytes(h.to_ne_bytes())
}

/// Dedup key of one `events` row: `source`, `kind` and `data_json`, NUL-separated.
#[must_use]
pub fn event_dedup(source: &str, kind: &str, data_json: &str) -> i64 {
    let mut buf = Vec::with_capacity(source.len() + kind.len() + data_json.len() + 2);
    buf.extend_from_slice(source.as_bytes());
    buf.push(0);
    buf.extend_from_slice(kind.as_bytes());
    buf.push(0);
    buf.extend_from_slice(data_json.as_bytes());
    fnv1a64(&buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixed vectors; the one-off owner DB copy script must reproduce them.
    #[test]
    fn known_vectors() {
        assert_eq!(fnv1a64(b""), -3_750_763_034_362_895_579);
        assert_eq!(event_dedup("claude", "Stop", "{}"), VEC_STOP);
        assert_eq!(fnv1a64("Zürich ✓".as_bytes()), VEC_UTF8);
    }

    const VEC_STOP: i64 = -3_167_043_199_433_584_781;
    const VEC_UTF8: i64 = -7_504_548_083_079_573_561;
}
