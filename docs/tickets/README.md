# Tickets

Build order: setup → TUI with manual tracking → Claude hook → Hyprland watcher → Toggl → setup command.
Each phase ends with a tool that is usable by itself.

Every ticket follows the workflow in `docs/dev/workflow.md`: plan with superpowers, build test-first, verify, **prune tests**, tick the box here.

Sizes: S = up to half a day, M = about a day, L = two to three days. Split an L further when planning if it helps.

## P0 Setup

- [x] [01 Repo setup](01-repo-setup.md) · S
- [x] [02 Core: store, time, config, CLI skeleton](02-core.md) · M

## P1 TUI with tracking

- [x] [03 Topics and manual timer](03-manual-timer.md) · M
- [x] [04 Breaks and notes](04-breaks-notes.md) · S
- [ ] [05 TUI shell and Today view](05-tui-shell.md) · L
- [ ] [06 Reports and time-range edits](06-report-overrides.md) · M

## P2 Claude hook

- [ ] [07 Spool: append and offset-tracked reader](07-spool.md) · M
- [ ] [08 Claude hook: turns, sessions, titles](08-claude-hook.md) · M
- [ ] [09 Rules v1: cwd rules and privacy flags](09-rules-cwd-privacy.md) · M
- [ ] [10 Attribution: timeline and weighted split](10-attribution.md) · L

## P3 Hyprland watcher

- [ ] [11 Spike: native watcher vs awatcher](11-watcher-spike.md) · M
- [ ] [12 `lt watch`: focus events and service](12-watch-focus.md) · L
- [ ] [13 Idle, lock, sleep and detected breaks](13-watch-idle.md) · M
- [ ] [14 Window rules: priority, inheritance, fallback](14-window-rules.md) · M
- [ ] [15 Inbox: one-key sorting and rule creation](15-inbox.md) · L
- [ ] [16 Shell precmd hook](16-shell-hook.md) · S

## P4 Toggl

- [ ] [17 Tracker trait and Toggl project sync](17-toggl-projects.md) · M
- [ ] [18 Aggregation and weekly confirm](18-aggregation-confirm.md) · M
- [ ] [19 Outbox export within the Free quota](19-toggl-outbox.md) · L

## P5 Setup

- [ ] [20 `lt setup`, `lt doctor`, first-terminal line](20-setup-doctor.md) · M

## Ticket format

Goal · Design refs · Scope · Out of scope · Acceptance · Tests worth keeping after prune · Depends on.
