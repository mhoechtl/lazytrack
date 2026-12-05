# 14 Window rules: priority, inheritance, fallback · M

**Goal:** focused-window time is sorted into topics automatically, including the awkward cases (chat, mail, generic tabs).

**Design refs:** D11, §5.4, §7.

## Scope

- In feature `matching`: rule kinds `app` (window class), `app` + `title_regex`, `domain` (from web-app class), `workspace`.
- The cross-kind priority table from design §7, implemented as one explicit ordering function. Within a kind: longer pattern, then most recently confirmed.
- Terminal windows: topic from the cwd of the session/shell active in that window when known (Claude session cwd now; shell hook in ticket 16).
- Sandwich inheritance: a focus interval shorter than a threshold between two intervals of the same topic takes that topic.
- Fallback topic (config, e.g. "Internal") for unmatched stretches above the threshold; these are flagged for the inbox rather than left unsorted.
- Focus becomes a **foreground** source in attribution: manual timer if running, else the focused window's topic. A running manual timer always wins.
- Rule bookkeeping: `hits`, `last_hit`. Rules tab in the TUI: list, sort by hits, flag unused rules and rules pointing at inactive topics, delete with one key.
- `lazytrack reprocess [--days N]` re-applies rules to days that are not approved.

## Out of scope

Creating rules from the inbox (ticket 15). URL-based domain rules for normal tabs (needs the post-V1 extension).

## Acceptance

- After adding five rules for the top five apps, a watched day with no manual input is mostly attributed.
- A 40-second Slack check between two stretches of editor work on Acme stays Acme.
- With a manual timer running, window focus does not change the foreground topic.
- Every block shows which rule matched.

## Tests worth keeping after prune

- The priority ordering across all kinds, as a table-driven test that mirrors design §7.
- Sandwich inheritance: threshold edges, different topics on each side, chain of short intervals.
- Fallback application and flagging.
- Manual timer vs focus precedence.

**Depends on:** 10, 12, 13.
