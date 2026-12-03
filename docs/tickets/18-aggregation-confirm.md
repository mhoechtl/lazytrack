# 18 Aggregation and weekly confirm · M

**Goal:** a week of fine-grained allocations becomes a small set of clean entries that the user checks once.

**Design refs:** D13, D17, §8, §9 (aggregation, split start times), §10.

## Scope

- In feature `export` (aggregation is tracker-agnostic; it lives in `logic.rs` and uses no Toggl types):
  - Contiguous allocations of one topic become one entry.
  - Fragments merge until a day has at most N entries per topic (config); the merged entry keeps the earliest start and the summed duration.
  - Split shares get concrete, non-overlapping start times: laid out one after another inside the slice they came from.
  - Minimum entry length and rounding from config; rounding never makes a day exceed its wall-clock time.
  - `non_work` time, breaks and dropped agent-only blocks are excluded.
- `entries(id, day, start, duration, topic_id, description, billable, tags, approved_at)` created when a day is approved.
- Description: the notes that fall inside the entry, joined; otherwise empty. Editable on the confirm screen. Titles are never a source.
- Weekly confirm screen (Week tab): per day, entries with topic, duration, description; flagged items (auto-resolved, fallback, agent-only) highlighted; `e` edit description, `Enter` on a flagged item to accept, `A` approve the week.
- A footer shows how many entries will be sent and, from the quota, roughly how long the export will take.
- With no tracker configured, `A` just approves and `lazytrack report` is the export.

## Out of scope

Sending anything (ticket 19).

## Acceptance

- A realistic fragmented week produces no more than about 4–5 entries per day.
- Daily entry totals equal daily allocation totals for exported topics (before rounding).
- No two entries of the same day overlap.
- Confirming an ordinary week takes about two minutes.

## Tests worth keeping after prune

- Merging to the per-topic cap; layout of split shares without overlap; rounding bound; exclusion of non-work, breaks and dropped agent-only time; entry crossing the day boundary.
- Property test: entries never overlap and never exceed wall-clock.

**Depends on:** 10, 15 (approval), 17.
