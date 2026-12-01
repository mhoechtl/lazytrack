# 03 Topics and manual timer · M

**Goal:** track a day by hand from the CLI: say what you are working on, switch, stop.

**Design refs:** D22, §5.4 (foreground claimant), §7 priority 1, §10.

## Scope

- Feature `tracking`.
- `topics(id, tracker, workspace_id, external_id, client, project, active)`; in this ticket topics are local (`tracker = NULL`) and created by typing a new name.
- Manual timer as events (`source = "manual"`, kinds `start`, `stop`), not a mutable "current timer" row, so history is rebuildable.
- `lt start [TOPIC]`: no argument resumes the last topic; a new name creates the topic; starting while another runs switches (closes the old one at the same instant).
- `lt stop`, `lt status` (current topic and elapsed time, one line).
- Pure function `intervals(events, now) -> Vec<TimerInterval>` that turns events into closed intervals, treating an unterminated start as running until `now`.

## Out of scope

Breaks, notes, TUI, reports. Fuzzy matching of topic names beyond case-insensitive prefix.

## Acceptance

- `lt start acme`, wait, `lt start internal`, `lt stop` yields two back-to-back intervals with no gap or overlap.
- `lt start` with no topic and no history explains what to type and exits non-zero.
- A timer left running overnight is shown as running, not silently closed (closing it is ticket 06's edit).

## Tests worth keeping after prune

- `intervals`: switch without stop, double start of the same topic, stop without start, running timer, events out of order by a few milliseconds.

**Depends on:** 02.
