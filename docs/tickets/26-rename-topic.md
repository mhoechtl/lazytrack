# 26 Rename a topic · S

**Goal:** fix a typo or a changed project name once, and it is right everywhere, past and future.

**Design refs:** ticket 03 (topics).

## Scope

- `lazytrack topic rename OLD NEW` and a TUI key on the topic picker.
- One `UPDATE topics SET project`; history follows because entries reference the id.
- NEW equal to an existing topic (case-insensitive) offers a merge: all references move to the existing id, the old topic becomes inactive.

## Out of scope

Topics synced from a tracker (renamed there, ticket 17).

## Acceptance

- Rename shows up in Today, Week and past reports.
- Merging two topics sums their totals in every report.

## Tests worth keeping after prune

- Rename, case-only rename, merge into existing.

**Depends on:** 03.
