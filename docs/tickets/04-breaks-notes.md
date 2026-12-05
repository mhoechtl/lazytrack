# 04 Breaks and notes · S

**Goal:** documenting a break or a remark costs one command (one key once the TUI exists).

**Design refs:** D22, D23, §5.4 (breaks and away time), §7 priority 1–2.

## Scope

- In feature `tracking`.
- `lt break`: toggles. Starting a break pauses the running timer; ending it resumes the topic that was running. Events `source = "manual"`, kinds `break_start`, `break_end`; a retroactive `lt break --for` is one `break` event carrying its end, so it never pairs with other break rows.
- `lt break --for 30m` and `lt break --at 12:15` for a break noticed late.
- `lt note TEXT` and `lt note --at 9:30 TEXT`: stored as an event attached to that moment; becomes the description of the block it falls in.
- `lt status` shows "on break since …" when applicable.
- Extend `intervals` so a break splits the timer interval and yields a `Break` interval.

## Out of scope

Detected (idle) breaks: ticket 13. Agent-only time during breaks: ticket 10.

## Acceptance

- `lt start acme`, `lt break`, `lt break` yields acme · break · acme.
- A break that is never ended is capped by the next `lt start` or shown as running.
- `lt break --for 30m` issued at 13:00 records 12:30–13:00 and removes that span from the timer interval.

## Tests worth keeping after prune

- Break inside a timer interval, break with no timer running, retroactive break overlapping two topics, unterminated break.

**Depends on:** 03.
