# 15 Inbox: one-key sorting and rule creation · L

**Goal:** everything that needs a decision is one list, biggest first, one key per item, and each answer teaches the system. End of P3: passive tracking with under a minute of daily review.

**Design refs:** principles 2–4, §7 (learning and upkeep), §10.

## Scope

- Feature `review`: the Inbox tab.
- Items, all in one list sorted by duration: unsorted and fallback-flagged blocks, detected breaks with a guess, unmatched Claude sessions, agent-only blocks awaiting keep/drop.
- Identical evidence is grouped ("Figma · 'Acme dashboard' · 1h40 over 3 days") so one answer clears many blocks.
- Keys: `Enter` accept the guess, `a` assign a topic, `p` private (choose redact / non-work / both), `d` drop, `u` undo last.
- After `a`: offer rule scopes on one line, e.g. `[1] this app  [2] this app + "acme"  [3] just this once`. No exact-title rules. Before saving, show "N open blocks would change".
- After `p`: create the privacy rule and scrub matching past events.
- Guesses come from deterministic sources only: nearest matching rule, last topic used for the same app, time-of-day for breaks.
- Skipped days: items older than N days resolve to the best guess and are marked "auto"; unconfirmed detected breaks stay non-exported.
- `A` approves a day: its blocks become entries and the day is frozen against rule changes; re-opening is explicit.
- First line of the tab: total sorted vs unsorted time.

## Out of scope

Weekly confirm and export (ticket 18). Token classifier.

## Acceptance

- A first watched day's top items can be cleared at one key each, and the rules created apply to the previous 14 open days.
- After two weeks of rules, a normal day's inbox is cleared in under 60 seconds (measure on real use).
- Returning after a skipped week shows no backlog that must be worked through.
- `u` restores the previous state including any rule it created.

## Tests worth keeping after prune

- Grouping of evidence; ordering.
- Rule-scope proposals from an app/title pair (which word is offered, never the full title).
- "Blocks that would change" preview equals what actually changes.
- Auto-resolve cutoff; approved days untouched by new rules; undo of an assignment that created a rule and scrubbed events (scrub is not undoable: assert the UI says so).

**Depends on:** 13, 14.
