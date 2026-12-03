# 19 Outbox export within the Free quota · L

**Goal:** after one confirmation the week arrives in Toggl exactly once, even on the Free plan and even if the machine dies halfway. End of P4.

**Design refs:** D17, D25, §9 (idempotent export, edits in Toggl).

## Scope

- `outbox(entry_id, state, external_id, attempts, last_error, updated_at)` with states `pending → sending → confirmed`, plus `failed` and `conflict`.
- `lazytrack export` (and `x` in the TUI): sends pending entries of approved days. Nothing is ever sent for a day that is not approved.
- Pacing: a request budget per hour from config (default: the Free-plan value confirmed in ticket 17), tracked in `api_calls`. When the budget is used up, export stops cleanly and reports "N sent, M waiting, resumes at HH:MM".
- Resume without user action: `lazytrack watch`'s one-minute tick and every `lazytrack` run continue a started export when budget is available. The user confirms once.
- Crash safety: an entry found in `sending` on startup is not re-posted blindly. Fetch the remote entries for that date range once (`Tracker::list`) and match on start, duration and project; adopt the remote id if found, otherwise post.
- Re-opened days: changed entries are `update`d, removed ones `delete`d, new ones pushed.
- Edits made in Toggl after export win: on the next reconcile, a differing remote entry puts the row in `conflict`, shown in the Week tab; `lazytrack` never overwrites it silently.
- Errors: auth failure, rate-limit responses (respect `Retry-After`), network down. All leave the outbox consistent and are shown in one line.
- Week tab shows per-entry state.

## Out of scope

Other trackers. Two-way sync beyond conflict detection.

## Acceptance

- A confirmed week reaches a real Free-plan Toggl workspace with correct projects, times and descriptions.
- Killing `lazytrack` at a random moment during export and rerunning it yields no duplicates and no missing entries (repeat several times).
- A week larger than the hourly budget completes by itself over the following hours.
- Changing an entry in Toggl and exporting again reports a conflict and leaves Toggl untouched.

## Tests worth keeping after prune

Against a fake `Tracker`:

- State machine transitions, including crash in `sending` with and without the remote entry present.
- Reconcile matching (same start and duration on two projects; near-identical entries).
- Pacing across the hour boundary; `Retry-After`; resume.
- Re-opened day: update, delete, add.
- Conflict detection.

**Depends on:** 17, 18.
