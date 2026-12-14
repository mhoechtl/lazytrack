//! Pure calendar decisions: which feed address is accepted, how it is shown and
//! handed to curl, whose calendar it is, and which occurrences count as meetings.
//! No I/O and no clock here.
use std::collections::{HashMap, HashSet};
use std::fmt;

use jiff::ToSpan;

use super::SourceKind;
use super::ics::{Occurrence, PartStat, Status};
use crate::core::time::Day;

/// Share of events (per mille) an address must appear in to count as the owner.
/// Below it no address is trusted and PARTSTAT is ignored.
pub(crate) const OWNER_DOMINANCE_PERMILLE: usize = 500;

/// How many days before today a sync may reach back, however old the oldest
/// unlocked day is.
pub const SYNC_BACK_MAX_DAYS: i64 = 14;

/// Days a sync replaces: from the oldest unlocked day (at most
/// `SYNC_BACK_MAX_DAYS` back, never after today) to tomorrow, both included.
#[must_use]
pub fn sync_window(today: Day, oldest_unlocked: Option<Day>) -> (Day, Day) {
    let floor = today.0.saturating_sub(SYNC_BACK_MAX_DAYS.days());
    let start = oldest_unlocked.map_or(today.0, |d| d.0.min(today.0).max(floor));
    (Day(start), Day(today.0.saturating_add(1.day())))
}

/// Whether the URL's host is loopback, the only host plain http may reach.
#[must_use]
pub fn is_loopback_url(url: &str) -> bool {
    let Some((_, rest)) = split_scheme(url) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix("//") else {
        return false;
    };
    let (authority, _) = split_authority(rest);
    let (hostport, _) = strip_userinfo(authority);
    host_port(hostport).is_some_and(|(h, _)| is_loopback(h))
}

/// Why a calendar address was refused. Carries no input text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlError {
    /// `http://` to a host other than loopback.
    PlainHttp,
    /// A scheme other than https, webcal(s) or loopback http.
    Scheme,
    /// No host, or control characters or whitespace in the address.
    Invalid,
}

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::PlainHttp => "calendar address must use https",
            Self::Scheme => "calendar address scheme is not supported",
            Self::Invalid => "calendar address is not valid",
        })
    }
}

impl std::error::Error for UrlError {}

/// Splits `scheme:rest` when the input starts like a URL (`^[A-Za-z][A-Za-z0-9+.-]+:`);
/// `None` means a file path. A one-letter scheme stays a path (`C:/x`).
fn split_scheme(input: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = input.split_once(':')?;
    let valid = scheme.len() >= 2
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then_some((scheme, rest))
}

/// Splits `rest` (after `://`) into authority and the path/query remainder.
fn split_authority(rest: &str) -> (&str, &str) {
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    rest.split_at(end)
}

/// Authority without `userinfo@`.
fn strip_userinfo(authority: &str) -> (&str, bool) {
    match authority.rsplit_once('@') {
        Some((_, host)) => (host, true),
        None => (authority, false),
    }
}

/// Host (IPv6 without brackets) and port of an authority without userinfo.
/// `None` when the port is not empty or all digits, or text follows `]`.
fn host_port(hostport: &str) -> Option<(&str, &str)> {
    let (host, port) = if let Some(inner) = hostport.strip_prefix('[') {
        let (host, after) = inner.split_once(']')?;
        let port = if after.is_empty() {
            ""
        } else {
            after.strip_prefix(':')?
        };
        (host, port)
    } else {
        hostport.split_once(':').unwrap_or((hostport, ""))
    };
    port.chars()
        .all(|c| c.is_ascii_digit())
        .then_some((host, port))
}

/// Shows a host and port: IPv6 in brackets, the port only when non-empty.
fn join_host_port(host: &str, port: &str) -> String {
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    if port.is_empty() {
        host
    } else {
        format!("{host}:{port}")
    }
}

fn is_loopback(host: &str) -> bool {
    host == "127.0.0.1" || host == "::1" || host.eq_ignore_ascii_case("localhost")
}

/// Accepts a calendar address as given to `calendar add`. Returns its kind, the
/// form to store, and whether userinfo (`user:pass@`) was removed. Input without a
/// scheme is a file path, returned as given.
pub fn normalize_url(input: &str) -> Result<(SourceKind, String, bool), UrlError> {
    let Some((scheme, rest)) = split_scheme(input) else {
        return Ok((SourceKind::File, input.to_owned(), false));
    };
    // A fragment is never sent; dropping it leaves nothing for a URL parser to
    // misread as userinfo (`http://localhost#@evil.example`).
    let rest = rest.split('#').next().unwrap_or_default();
    let rest = rest.strip_prefix("//").ok_or(UrlError::Invalid)?;
    if input.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(UrlError::Invalid);
    }
    let out_scheme = match scheme.to_ascii_lowercase().as_str() {
        "https" | "webcal" | "webcals" => "https",
        "http" => "http",
        _ => return Err(UrlError::Scheme),
    };
    let (authority, tail) = split_authority(rest);
    if authority.contains('\\') {
        return Err(UrlError::Invalid);
    }
    let (hostport, stripped) = strip_userinfo(authority);
    let (host, _) = host_port(hostport).ok_or(UrlError::Invalid)?;
    if host.is_empty() {
        return Err(UrlError::Invalid);
    }
    if out_scheme == "http" && !is_loopback(host) {
        return Err(UrlError::PlainHttp);
    }
    Ok((
        SourceKind::Url,
        format!("{out_scheme}://{hostport}{tail}"),
        stripped,
    ))
}

/// A URL safe to show: scheme and host only, since feeds often carry a token in
/// the path or query. A port is kept only when it is all digits. A file path is
/// returned as is.
pub fn redact_url(url: &str) -> String {
    let Some((scheme, rest)) = split_scheme(url) else {
        return url.to_owned();
    };
    let scheme = scheme.to_ascii_lowercase();
    let Some(rest) = rest.strip_prefix("//") else {
        return format!("{scheme}:…");
    };
    let (authority, _) = split_authority(rest);
    let (hostport, _) = strip_userinfo(authority);
    let shown = if let Some((host, port)) = host_port(hostport) {
        join_host_port(host, port)
    } else {
        let host = match hostport.strip_prefix('[') {
            Some(inner) => inner.split(']').next().unwrap_or_default(),
            None => hostport.split(':').next().unwrap_or_default(),
        };
        join_host_port(host, "")
    };
    format!("{scheme}://{shown}/…")
}

/// Quotes a value for curl's config file: inside double quotes, `\` and `"` are
/// escaped, and CR/LF/TAB become escapes so no value can start a new config line.
fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The config curl reads on stdin (`--config -`), so the URL never reaches argv.
/// Adds conditional-GET headers for the stored validators; a validator holding a
/// control character is omitted, not escaped. The URL has passed `normalize_url`,
/// which refuses control characters; `quote` still escapes newlines as a backstop.
pub fn curl_config(url: &str, etag: Option<&str>, lm: Option<&str>) -> String {
    let mut lines = vec![format!("url = {}", quote(url))];
    let clean = |v: &&str| !v.chars().any(char::is_control);
    if let Some(etag) = etag.filter(clean) {
        lines.push(format!(
            "header = {}",
            quote(&format!("If-None-Match: {etag}"))
        ));
    }
    if let Some(lm) = lm.filter(clean) {
        lines.push(format!(
            "header = {}",
            quote(&format!("If-Modified-Since: {lm}"))
        ));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// `(ETag, Last-Modified)` from a curl `-D` dump. Only the last response block
/// counts (earlier ones are redirects); header names match case-insensitively. A
/// value holding a control character is dropped. On a 304 the 304 block is the
/// one read; the caller stores validators only after a 200.
pub fn parse_headers(raw: &str) -> (Option<String>, Option<String>) {
    let normalized = raw.replace("\r\n", "\n");
    let last = normalized
        .split("\n\n")
        .filter(|b| b.trim_start().starts_with("HTTP/"))
        .last()
        .unwrap_or_default();
    let mut etag = None;
    let mut lm = None;
    for line in last.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() || value.chars().any(char::is_control) {
            continue;
        }
        if name.trim().eq_ignore_ascii_case("etag") {
            etag = Some(value.to_owned());
        } else if name.trim().eq_ignore_ascii_case("last-modified") {
            lm = Some(value.to_owned());
        }
    }
    (etag, lm)
}

/// Guesses the calendar owner's address: the one appearing (as ORGANIZER or
/// ATTENDEE, once per event) in the most events, if it reaches
/// `OWNER_DOMINANCE_PERMILLE` of them and no other address ties it. Instances of one series count once: the
/// first occurrence seen per UID is the one whose addresses are counted.
pub fn owner_email(occ: &[Occurrence]) -> Option<String> {
    let mut seen = HashSet::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut events = 0usize;
    for o in occ {
        let d = &o.details;
        if !seen.insert(&*d.uid) {
            continue;
        }
        events += 1;
        let addrs: HashSet<&str> = d
            .organizer
            .as_deref()
            .into_iter()
            .chain(d.attendees.iter().map(|(a, _)| a.as_str()))
            .collect();
        for a in addrs {
            *counts.entry(a).or_default() += 1;
        }
    }
    let mut ranked: Vec<(&str, usize)> = counts.into_iter().collect();
    ranked.sort_by_key(|a| std::cmp::Reverse(a.1));
    let (addr, n) = *ranked.first()?;
    // A tie means the feed does not say whose calendar it is: no owner, no filter.
    if ranked.get(1).is_some_and(|r| r.1 == n) {
        return None;
    }
    (n * 1000 >= events * OWNER_DOMINANCE_PERMILLE).then(|| addr.to_owned())
}

/// `None` drops the occurrence (cancelled, free, all-day, or declined by the
/// owner); `Some(tentative)` keeps it. Without an owner PARTSTAT is ignored.
pub fn keep(o: &Occurrence, owner: Option<&str>) -> Option<bool> {
    let d = &o.details;
    if d.status == Some(Status::Cancelled) || d.transparent || d.all_day {
        return None;
    }
    let mut tentative = d.status == Some(Status::Tentative);
    if let Some(owner) = owner
        && d.organizer.as_deref() != Some(owner)
        && let Some((_, part)) = d.attendees.iter().find(|(a, _)| a == owner)
    {
        match part {
            PartStat::Declined => return None,
            PartStat::Tentative | PartStat::NeedsAction => tentative = true,
            PartStat::Accepted | PartStat::Other => {}
        }
    }
    Some(tentative)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::sync::Arc;

    use jiff::Timestamp;

    use super::*;
    use crate::features::calendar::ics::Details;

    fn occ(
        uid: &str,
        status: Option<Status>,
        transparent: bool,
        all_day: bool,
        organizer: Option<&str>,
        attendees: &[(&str, PartStat)],
    ) -> Occurrence {
        Occurrence {
            details: Arc::new(Details {
                uid: Arc::from(uid),
                all_day,
                summary: None,
                status,
                transparent,
                organizer: organizer.map(str::to_owned),
                attendees: attendees
                    .iter()
                    .map(|(a, p)| ((*a).to_owned(), *p))
                    .collect(),
            }),
            recurrence_ms: None,
            start: Timestamp::UNIX_EPOCH,
            end: Timestamp::from_second(3600).unwrap(),
        }
    }

    fn plain(uid: &str) -> Occurrence {
        occ(uid, None, false, false, None, &[])
    }

    const ME: &str = "me@example.invalid";

    #[test]
    fn webcal_becomes_https() {
        for input in [
            "webcal://h.example/a.ics",
            "WEBCAL://h.example/a.ics",
            "webcals://h.example/a.ics",
            "https://h.example/a.ics",
        ] {
            assert_eq!(
                normalize_url(input),
                Ok((SourceKind::Url, "https://h.example/a.ics".to_owned(), false)),
                "{input}"
            );
        }
        assert_eq!(
            normalize_url("/home/u/cal.ics"),
            Ok((SourceKind::File, "/home/u/cal.ics".to_owned(), false))
        );
        assert_eq!(normalize_url("file:///etc/x"), Err(UrlError::Scheme));
        assert_eq!(normalize_url("ftp://h.example/x"), Err(UrlError::Scheme));
    }

    #[test]
    fn plain_http_refused_except_loopback() {
        assert_eq!(
            normalize_url("http://h.example/a.ics"),
            Err(UrlError::PlainHttp)
        );
        assert_eq!(
            normalize_url("http://127.0.0.1.evil.example/a"),
            Err(UrlError::PlainHttp)
        );
        for ok in [
            "http://127.0.0.1:8080/a.ics",
            "http://[::1]:8080/a.ics",
            "http://localhost/a.ics",
            "HTTP://LOCALHOST/a.ics",
        ] {
            let (kind, url, _) = normalize_url(ok).unwrap();
            assert_eq!(kind, SourceKind::Url);
            assert!(url.starts_with("http://"), "{ok}");
        }
        assert_eq!(normalize_url("https:///a"), Err(UrlError::Invalid));
        assert_eq!(
            normalize_url("https://h.example/a\nb"),
            Err(UrlError::Invalid)
        );
    }

    #[test]
    fn userinfo_stripped() {
        assert_eq!(
            normalize_url("https://user:p%40ss@h.example/a.ics?t=1"),
            Ok((
                SourceKind::Url,
                "https://h.example/a.ics?t=1".to_owned(),
                true
            ))
        );
    }

    #[test]
    fn url_error_display_is_text_free() {
        for e in [UrlError::PlainHttp, UrlError::Scheme, UrlError::Invalid] {
            assert!(!e.to_string().contains("example"));
        }
    }

    #[test]
    fn redact_drops_path_and_query() {
        assert_eq!(
            redact_url("https://h.example/x/tok?k=v"),
            "https://h.example/…"
        );
        assert_eq!(
            redact_url("https://u:p@h.example:8443/tok"),
            "https://h.example:8443/…"
        );
    }

    /// Reads back a curl config value the way curl does: inside double quotes,
    /// `\\`, `\"`, `\n`, `\r`, `\t` are escapes.
    fn unquote(line: &str) -> String {
        let inner = line
            .split_once(" = \"")
            .unwrap()
            .1
            .strip_suffix('"')
            .unwrap();
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next().unwrap() {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            } else {
                assert_ne!(c, '"', "unescaped quote");
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn curl_config_quotes_values() {
        let url = r#"https://h.example/a"b\c.ics"#;
        let cfg = curl_config(url, Some(r#"W/"x""#), Some("Tue, 01 Dec 2026 10:00:00 GMT"));
        let lines: Vec<_> = cfg.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(unquote(lines[0]), url);
        assert_eq!(unquote(lines[1]), r#"If-None-Match: W/"x""#);
        assert_eq!(
            unquote(lines[2]),
            "If-Modified-Since: Tue, 01 Dec 2026 10:00:00 GMT"
        );
    }

    #[test]
    fn curl_config_newline_cannot_inject() {
        let url = "https://h.example/a\"\noutput = \"/tmp/x\r\nurl = \"https://evil.example/";
        let cfg = curl_config(url, Some("e\nproxy = \"x\""), Some("Tue\r\nproxy = x"));
        let lines: Vec<_> = cfg.lines().collect();
        assert_eq!(lines.len(), 1, "headers with control chars are omitted");
        assert!(lines[0].starts_with("url = "));
        assert!(!cfg.contains('\r'));
        assert_eq!(unquote(lines[0]), url);
        let ok = curl_config(
            "https://h.example/",
            Some("\"v\""),
            Some("Tue, 01 Dec 2026"),
        );
        for line in ok.lines().skip(1) {
            let decoded = unquote(line);
            assert!(!decoded.contains(['\r', '\n']), "{decoded:?}");
        }
        assert_eq!(ok.lines().count(), 3);
    }

    #[test]
    fn parse_headers_drops_control_chars() {
        let raw = "HTTP/1.1 200 OK\nETag: \"a\u{7}b\"\nLast-Modified: x\u{0}y\n\n";
        assert_eq!(parse_headers(raw), (None, None));
    }

    #[test]
    fn parse_headers_redirect_then_304() {
        let raw = "HTTP/1.1 302 Found\r\nETag: \"r\"\r\n\r\nHTTP/1.1 304 Not Modified\r\nETag: \"n\"\r\n\r\n";
        assert_eq!(parse_headers(raw), (Some("\"n\"".to_owned()), None));
    }

    #[test]
    fn malformed_urls_invalid() {
        for bad in [
            "https:h.example/a",
            "webcal:/h.example/a",
            "http:localhost/a",
            "https://[::1]x/a",
            "https://[::1]:8x/a",
            "https://h.example:8x/a",
        ] {
            assert_eq!(normalize_url(bad), Err(UrlError::Invalid), "{bad}");
        }
        assert_eq!(
            normalize_url("C:/cal.ics"),
            Ok((SourceKind::File, "C:/cal.ics".to_owned(), false))
        );
        assert!(normalize_url("https://[::1]:8443/a").is_ok());
        assert!(normalize_url("https://[::1]/a").is_ok());
    }

    #[test]
    fn hostile_userinfo() {
        assert_eq!(
            normalize_url("http://localhost@evil.example"),
            Err(UrlError::PlainHttp)
        );
        assert_eq!(
            normalize_url("http://127.0.0.1:80@evil.example"),
            Err(UrlError::PlainHttp)
        );
        assert_eq!(
            normalize_url("http://evil.example\\@localhost/"),
            Err(UrlError::Invalid)
        );
        // `#` ends the authority: the request goes to localhost. The fragment is
        // dropped, so no curl can read `localhost#` as userinfo of evil.example.
        assert_eq!(
            normalize_url("http://localhost#@evil.example"),
            Ok((SourceKind::Url, "http://localhost".to_owned(), false))
        );
        assert_eq!(
            normalize_url("https://h.example/c.ics?a=1#x@y"),
            Ok((
                SourceKind::Url,
                "https://h.example/c.ics?a=1".to_owned(),
                false
            ))
        );
    }

    #[test]
    fn redact_hides_non_numeric_port() {
        assert_eq!(redact_url("https://h.example:tok/x"), "https://h.example/…");
        assert_eq!(redact_url("https://[::1]:tok/x"), "https://[::1]/…");
        assert_eq!(redact_url("https://[::1]:8443/x"), "https://[::1]:8443/…");
    }

    #[test]
    fn parse_headers_takes_last_block_case_insensitive() {
        let raw = "HTTP/1.1 301 Moved\r\nLocation: https://x/\r\nETag: \"old\"\r\n\r\n\
                   HTTP/2 200\r\netag: \"new\"\r\nLAST-MODIFIED: Tue, 01 Dec 2026 10:00:00 GMT\r\n\r\n";
        assert_eq!(
            parse_headers(raw),
            (
                Some("\"new\"".to_owned()),
                Some("Tue, 01 Dec 2026 10:00:00 GMT".to_owned())
            )
        );
        let only_redirect_had = "HTTP/1.1 302 Found\nETag: \"r\"\n\nHTTP/1.1 200 OK\nX: y\n\n";
        assert_eq!(parse_headers(only_redirect_had), (None, None));
        assert_eq!(parse_headers(""), (None, None));
    }

    #[test]
    fn drops_cancelled_declined_transparent_all_day() {
        let cases = [
            (
                "cancelled",
                occ("a", Some(Status::Cancelled), false, false, None, &[]),
            ),
            ("transparent", occ("b", None, true, false, None, &[])),
            ("all-day", occ("c", None, false, true, None, &[])),
            (
                "declined",
                occ(
                    "d",
                    None,
                    false,
                    false,
                    Some("boss@example.invalid"),
                    &[(ME, PartStat::Declined)],
                ),
            ),
        ];
        for (name, o) in &cases {
            assert_eq!(keep(o, Some(ME)), None, "{name}");
        }
        assert_eq!(keep(&plain("e"), Some(ME)), Some(false));
        assert_eq!(
            keep(
                &occ("f", Some(Status::Confirmed), false, false, None, &[]),
                None
            ),
            Some(false)
        );
    }

    #[test]
    fn tentative_partstat_and_status_mark_tentative() {
        assert_eq!(
            keep(
                &occ("a", Some(Status::Tentative), false, false, None, &[]),
                Some(ME)
            ),
            Some(true)
        );
        assert_eq!(
            keep(
                &occ("b", None, false, false, None, &[(ME, PartStat::Tentative)]),
                Some(ME)
            ),
            Some(true)
        );
        assert_eq!(
            keep(
                &occ(
                    "c",
                    None,
                    false,
                    false,
                    None,
                    &[(ME, PartStat::NeedsAction)]
                ),
                Some(ME)
            ),
            Some(true)
        );
        assert_eq!(
            keep(
                &occ("d", None, false, false, None, &[(ME, PartStat::Accepted)]),
                Some(ME)
            ),
            Some(false)
        );
    }

    #[test]
    fn declined_by_other_attendee_kept() {
        let o = occ(
            "a",
            None,
            false,
            false,
            None,
            &[
                (ME, PartStat::Accepted),
                ("x@example.invalid", PartStat::Declined),
            ],
        );
        assert_eq!(keep(&o, Some(ME)), Some(false));
    }

    #[test]
    fn owner_counts_organizer() {
        // ME organizes 6 of 10 events and attends one more; each guest appears once.
        let guest = |i: usize| format!("g{i}@example.invalid");
        let mut v: Vec<_> = (0..6)
            .map(|i| {
                occ(
                    &format!("o{i}"),
                    None,
                    false,
                    false,
                    Some(ME),
                    &[(&guest(i), PartStat::Accepted)],
                )
            })
            .collect();
        v.push(occ(
            "a",
            None,
            false,
            false,
            Some("y@example.invalid"),
            &[(ME, PartStat::Accepted)],
        ));
        v.extend((0..3).map(|i| {
            occ(
                &format!("x{i}"),
                None,
                false,
                false,
                Some(&guest(10 + i)),
                &[],
            )
        }));
        assert_eq!(owner_email(&v).as_deref(), Some(ME));
        // Instances of one series count once.
        let series: Vec<_> = (0..20)
            .map(|_| occ("s", None, false, false, Some("z@example.invalid"), &[]))
            .chain((0..3).map(|i| occ(&format!("m{i}"), None, false, false, Some(ME), &[])))
            .collect();
        assert_eq!(owner_email(&series).as_deref(), Some(ME));
    }

    #[test]
    fn tied_owner_disables_declined_filter() {
        // Same team in every event: every address ties, so no one is the owner.
        let team = [
            ("aaron@example.invalid", PartStat::Declined),
            (ME, PartStat::Accepted),
        ];
        let v = vec![
            occ("a", None, false, false, None, &team),
            occ("b", None, false, false, None, &team),
        ];
        assert_eq!(owner_email(&v), None);
    }

    #[test]
    fn no_dominant_owner_disables_declined_filter() {
        let v: Vec<_> = (0..10)
            .map(|i| {
                occ(
                    &format!("e{i}"),
                    None,
                    false,
                    false,
                    Some(&format!("p{i}@example.invalid")),
                    &[],
                )
            })
            .collect();
        assert_eq!(owner_email(&v), None);
        assert_eq!(owner_email(&[]), None);
        let declined = occ("d", None, false, false, None, &[(ME, PartStat::Declined)]);
        assert_eq!(keep(&declined, None), Some(false));
    }

    #[test]
    fn organizer_owner_never_declined() {
        let o = occ(
            "a",
            None,
            false,
            false,
            Some(ME),
            &[(ME, PartStat::Declined)],
        );
        assert_eq!(keep(&o, Some(ME)), Some(false));
    }

    fn d(s: &str) -> Day {
        Day(s.parse().unwrap())
    }

    #[test]
    fn sync_window_starts_at_oldest_unlocked_bounded() {
        let today = d("2026-12-10");
        assert_eq!(sync_window(today, None), (today, d("2026-12-11")));
        assert_eq!(
            sync_window(today, Some(d("2026-12-07"))),
            (d("2026-12-07"), d("2026-12-11"))
        );
        assert_eq!(
            sync_window(today, Some(d("2026-01-01"))),
            (d("2026-11-26"), d("2026-12-11"))
        );
        assert_eq!(sync_window(today, Some(d("2026-12-12"))).0, today);
    }

    #[test]
    fn loopback_url_hosts() {
        assert!(is_loopback_url("http://127.0.0.1:8080/x"));
        assert!(is_loopback_url("http://[::1]/x"));
        assert!(is_loopback_url("http://u:p@LOCALHOST/x"));
        assert!(!is_loopback_url("http://127.0.0.1.evil.example/x"));
        assert!(!is_loopback_url("https://example.com/127.0.0.1"));
        assert!(!is_loopback_url("/tmp/x.ics"));
    }
}
