//! Swipe sorting (spec S6): which instances become cards, in what order. Pure; keys
//! are `app:<class>` or `domain:<host>` and never hold a title.

use std::collections::{BTreeMap, HashSet};
use std::hash::BuildHasher;

use crate::core::hash::fnv1a64;
use crate::core::time::Day;

/// An instance needs this much candidate time on the open days to become a card.
pub const SORT_MIN_S: i64 = 5 * 60;
/// How long `later` hides a card.
pub const SNOOZE_DAYS: i64 = 7;

/// One card: what the user answers for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// In-memory instance key; never stored.
    pub key: String,
    /// Domain or app class only.
    pub label: String,
    pub seconds: i64,
    /// Distinct days the instance was seen on.
    pub days: u32,
}

/// Hash of a card key as `sort_answers.key_hash` stores it (bit pattern of
/// [`fnv1a64`]).
#[must_use]
pub fn key_hash(key: &str) -> i64 {
    fnv1a64(key.as_bytes())
}

fn hash_u64(key: &str) -> u64 {
    u64::from_ne_bytes(key_hash(key).to_ne_bytes())
}

/// Stored `key_hash` as the set [`rank`] takes.
#[must_use]
pub fn snooze_set(stored: &[i64]) -> HashSet<u64> {
    stored
        .iter()
        .map(|h| u64::from_ne_bytes(h.to_ne_bytes()))
        .collect()
}

/// Group `(key, day, seconds)` by key into cards, drop snoozed (by key hash), ruled
/// and short ones, and order by total seconds desc, then key.
#[must_use]
pub fn rank<S: BuildHasher, R: BuildHasher>(
    items: &[(String, Day, i64)],
    snoozed: &HashSet<u64, S>,
    ruled: &HashSet<String, R>,
    min_s: i64,
) -> Vec<Card> {
    let mut by_key: BTreeMap<&str, (i64, Vec<Day>)> = BTreeMap::new();
    for (key, day, s) in items {
        let e = by_key.entry(key.as_str()).or_default();
        e.0 += s;
        if !e.1.contains(day) {
            e.1.push(*day);
        }
    }
    let mut cards: Vec<Card> = by_key
        .into_iter()
        .filter(|(k, (s, _))| *s >= min_s && !ruled.contains(*k) && !snoozed.contains(&hash_u64(k)))
        .map(|(k, (seconds, days))| Card {
            key: k.to_owned(),
            label: k.split_once(':').map_or(k, |(_, v)| v).to_owned(),
            seconds,
            days: u32::try_from(days.len()).unwrap_or(u32::MAX),
        })
        .collect();
    cards.sort_by(|a, b| b.seconds.cmp(&a.seconds).then_with(|| a.key.cmp(&b.key)));
    cards
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn day(d: i8) -> Day {
        Day(jiff::civil::date(2026, 3, d))
    }

    fn item(k: &str, d: i8, s: i64) -> (String, Day, i64) {
        (k.to_owned(), day(d), s)
    }

    #[test]
    fn rank_orders_by_time_then_key() {
        let items = [
            item("app:b", 1, 600),
            item("domain:a.example", 1, 400),
            item("domain:a.example", 2, 200),
            item("app:a", 2, 600),
            item("app:c", 2, 900),
        ];
        let got = rank(&items, &HashSet::new(), &HashSet::new(), 0);
        let keys: Vec<&str> = got.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["app:c", "app:a", "app:b", "domain:a.example"]);
        assert_eq!(got[0].label, "c");
        let dom = &got[3];
        assert_eq!(
            (dom.label.as_str(), dom.seconds, dom.days),
            ("a.example", 600, 2)
        );
    }

    #[test]
    fn snoozed_and_ruled_hidden() {
        let items = [
            item("app:a", 1, 600),
            item("app:b", 1, 600),
            item("app:c", 1, 600),
            item("app:short", 1, 10),
        ];
        let snoozed = snooze_set(&[key_hash("app:a")]);
        let ruled = HashSet::from(["app:b".to_owned()]);
        let got = rank(&items, &snoozed, &ruled, 60);
        let keys: Vec<&str> = got.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["app:c"]);
    }
}
