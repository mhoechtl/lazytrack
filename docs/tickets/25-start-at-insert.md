# 25 Start at a past time and insert a past entry · M

**Goal:** fixing "I forgot to start" or "between 10 and 11 I did X" is one command or one key, and neighbours adjust themselves.

**Design refs:** §6 (overrides), ticket 06.

## Scope

- `lazytrack start TOPIC --at 9:00`: timer starts at 9:00. Whatever overlaps 9:00–now is trimmed by an override (new range wins).
- TUI `i` on Today: insert `HH:MM-HH:MM topic`. Writes one `topic` override; overlapping rows shrink, a fully covered row disappears.
- Both are one undo batch (`u` restores).
- `--at` in the future or before the previous day start is rejected with a one-line reason.

## Out of scope

Bulk reassign of many rows.

## Acceptance

- Timer acme since 10:00; `start beta --at 9:30` at 10:30 yields beta 9:30–10:30 and acme trimmed to before 9:30.
- Insert 10:00-11:00 inside a 9–12 row yields three rows; `u` restores one.

## Tests worth keeping after prune

- Insert spanning two rows, covering a whole row, touching a break.

**Depends on:** 06.
