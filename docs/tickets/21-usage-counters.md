# 21 Local usage counters (opt-in) · M

**Goal:** know which features, keys and entry points are actually used, so the most-used ones can be made more prominent, unused ones cut, and awkward ones fixed. This counts features, not work. It is off by default and never leaves the machine.

**Design refs:** CLAUDE.md "the one rule" and "second rule"; prior art: Go telemetry (local counters, separate upload consent), Syncthing usage reporting (versioned consent, payload preview).

## Privacy guardrails (outrank everything else in this ticket)

These hold for this ticket and for every later change to usage counting. A change that weakens one needs an explicit decision recorded in the design doc, not just a code review.

1. **Off by default.** One config key turns it on. No prompt in `lazytrack setup`, on startup or anywhere else, because a prompt would add a step and break the one rule.
2. **Local only.** No network code in the feature. Sharing is a separate future ticket that needs its own explicit opt-in, a preview of the exact payload, and a versioned consent (re-ask when the schema grows).
3. **Count features, never content.** Event names are `&'static str` from a fixed list. Never build a name with `format!` or from user input.
4. **Never record:** topic names, note text or length, rule patterns, cwd, repo, branch, session ids, durations, `--at` or `--for` values, time of day, number of topics, or error messages. Record only the error class.
5. **Coarse time only.** Bucket by ISO week. No timestamps.
6. **No identifiers.** No install id, machine id or user id.
7. **Easy to see, easy to erase.** The user can always see everything stored. Turning the key off deletes all rows.
8. **Never in the way.** Recording swallows every error and never slows or blocks an action. `lazytrack event` (the hook hot path) is never counted.

## Scope

- Migration: `usage_counts(week, version, event, count)`, primary key `(week, version, event)`, `WITHOUT ROWID`. Each use is an upsert `count = count + 1`.
- Feature `usage` with `store` and `service`. `service::record(ctx, event)` checks the config key and ignores errors. Only `main.rs` and `tui/` call it, and no other feature depends on it.
- Event names: `<surface>.<area>.<action>[.<variant>]`, e.g. `cli.start.topic`, `cli.start.resume`, `tui.today.reassign`, `tui.today.note.cancel`, plus `.err`, and regret signals such as `tui.undo.after.reassign`. Each `Effect` gets a pure `usage_name()`.
- Hook points: CLI dispatch in `src/main.rs`, global keys and effect dispatch in `src/tui/app.rs`.
- `lazytrack usage` shows counts sorted by use and lists known events with zero uses. `--json` prints exactly what a future share would contain. `reset` deletes all rows.
- Keep the table out of any export.
- User doc: add a usage section to the privacy doc listing exactly what is counted.

## Out of scope

Sharing or sync to a backend. Dashboards. Any automatic decision based on the counts.

## Acceptance

- With the key unset, using every feature leaves `usage_counts` empty.
- With the key set, a TUI session and a few CLI calls produce one row per (week, version, event) with correct counts.
- Typing a marker string as a topic, note and rule leaves no trace of it in `usage_counts`.
- Turning the key off deletes all rows.
- Making the DB read-only does not break any action while counting is on.

## Tests worth keeping after prune

- Every event name matches `^[a-z0-9_.]+$` and comes from the fixed list.
- Disabled means no writes. Off deletes rows.
- A failure while recording never fails the action that was counted.

**Depends on:** 05, 20 (config key location). Low counts suggest a feature is hard to find, not that it is useless: review them before cutting anything.
