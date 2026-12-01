# 05 TUI shell and Today view · L

**Goal:** `lt` opens a lazygit-style TUI where starting, switching, breaking and noting are one key each.

**Design refs:** §10.

## Scope

- `tui/`: ratatui + crossterm app shell, event loop, terminal restore on panic and on Ctrl-C, key routing, key-hint bar, tabs (only Today is filled now).
- Today view from feature `tracking`'s `view.rs`: timeline of today's intervals, current topic with a live elapsed counter, break state.
- Keys: `s` start/switch (picker over topics, typing filters, Enter on empty input = last topic, typing a new name creates it), `S` stop, `b` break toggle, `n` note, `q` quit, `?` help.
- The TUI holds no business logic: every key calls the same functions the CLI commands call.
- Uses the terminal's colours (no hard-coded theme) so it follows Omarchy themes.

## Out of scope

Inbox, Week, Rules tabs. Editing past intervals (ticket 06). Mouse support.

## Acceptance

- Starting work on the last topic from a closed terminal is: `lt`, `s`, `Enter`.
- Starting and ending a break is `b`, `b`.
- Killing the terminal mid-session leaves the timer running and the DB consistent.
- Terminal is restored after a panic.
- Usable at 80×24.

## Tests worth keeping after prune

- Topic picker filtering/ranking, if it is more than a prefix match.
- Nothing about rendering or layout. Delete those.

**Depends on:** 03, 04.
