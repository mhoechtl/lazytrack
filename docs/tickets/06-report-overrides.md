# 06 Reports and time-range edits · M

**Goal:** see a day or week as topic totals, fix mistakes, and paste the result into a tracker. End of P1: a complete manual tracker.

**Design refs:** §6 (overrides), §7 priority 1, §10.

## Scope

- Feature `report`: `lt report [DAY|week]` with `--format md|csv`, totals per topic, breaks listed separately, notes as descriptions.
- Feature `review` (first part): `overrides(start, end, topic_id | break | delete, created_at)`. An override replaces whatever was in its time range and is applied last, so it survives any later rebuild.
- TUI: Week tab (days × topics totals). In Today/Week: select an interval, `a` reassign topic, `e` edit start/end, `d` delete, `m` merge with next, `c` cut (split) at a time.
- Closing a timer that was left running overnight: one key suggests "end at last activity / at a typed time".
- Rounding and minimum length as config values, applied at report time only, never to stored data.

## Out of scope

Rules, inbox, approval, Toggl.

## Acceptance

- A day tracked with tickets 03–05 prints as a table whose rows sum to the tracked wall-clock time.
- An override covering half of an interval splits it correctly; removing the override restores the original.
- CSV opens in a spreadsheet with one row per topic per day.

## Tests worth keeping after prune

- Applying overlapping overrides (later one wins), override spanning midnight, override partly outside any interval.
- Rounding: totals after rounding do not exceed the day's wall-clock by more than one rounding unit.

**Depends on:** 05. Needs the rounding decision (design §14.4) as defaults.
