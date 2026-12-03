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
- [x] [05 TUI shell and Today view](05-tui-shell.md) · L
- [x] [06 Reports and time-range edits](06-report-overrides.md) · M

## P2 Claude hook

- [x] [07 Spool: append and offset-tracked reader](07-spool.md) · M
- [x] [08 Claude hook: turns, sessions, titles](08-claude-hook.md) · M
- [x] [09 Rules v1: cwd rules and privacy flags](09-rules-cwd-privacy.md) · M
- [x] [10 Attribution: timeline and weighted split](10-attribution.md) · L

## P3 Hyprland watcher

- [ ] [11 Spike: native watcher vs awatcher](11-watcher-spike.md) · M
- [ ] [12 `lazytrack watch`: focus events and service](12-watch-focus.md) · L
- [ ] [13 Idle, lock, sleep and detected breaks](13-watch-idle.md) · M
- [ ] [14 Window rules: priority, inheritance, fallback](14-window-rules.md) · M
- [ ] [15 Inbox: one-key sorting and rule creation](15-inbox.md) · L
- [ ] [16 Shell precmd hook](16-shell-hook.md) · S

## P4 Toggl

- [ ] [17 Tracker trait and Toggl project sync](17-toggl-projects.md) · M
- [ ] [18 Aggregation and weekly confirm](18-aggregation-confirm.md) · M
- [ ] [19 Outbox export within the Free quota](19-toggl-outbox.md) · L

## P5 Setup

- [ ] [20 `lazytrack setup`, `lazytrack doctor`, first-terminal line](20-setup-doctor.md) · M

## P6 Product feedback

- [ ] [21 Local usage counters (opt-in)](21-usage-counters.md) · M

## P7 Polish

- [x] [24 `/track` slash command](24-track-command.md) · S
- [ ] [25 Start at a past time and insert a past entry](25-start-at-insert.md) · M
- [ ] [26 Rename a topic](26-rename-topic.md) · S
- [ ] [27 Notes shown inline in Today](27-inline-notes.md) · S
- [ ] [31 Agent report and cleanup: `/track-report`, `lazytrack propose`](31-agent-report.md) · L

## v0.2.0 release (first public, installable)

Do these before anything else left above. Order: 22 → 23 → 29 → 28 → 30.

The release also includes 24–27 from P7. The full order (22 → 23 → 29 → 24 → 26 → 27 → 25 → 28 → 30) lives in [ROADMAP-v0.2.0.md](ROADMAP-v0.2.0.md).

- [x] [22 Rename binary to `lazytrack`](22-rename-binary.md) · S
- [x] [23 Initial schema: generic agent tables, one migration](23-agent-tables.md) · L
- [x] [29 Claude hook works out of the box](29-hook-hardening.md) · M
- [ ] [28 User privacy doc](28-privacy-doc.md) · S
- [ ] [30 Release: binaries, installer, plugin marketplace, install docs](30-release.md) · M

Target DB layout for all planned tickets: [db-layout.md](db-layout.md).

## Ticket format

Goal · Design refs · Scope · Out of scope · Acceptance · Tests worth keeping after prune · Depends on.
