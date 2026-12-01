# 10 Attribution: timeline and weighted split · L

**Goal:** one honest account of the day when several things happen at once. Wall-clock time is never counted twice. End of P2.

**Design refs:** D16, D23, §5.4, §6 (allocations, blocks).

## Scope

- Feature `attribution`. The core is one pure function:
  `allocate(foreground_intervals, breaks, claude_turns, overrides, weights) -> Vec<Allocation>`.
- Slicing: cut the day at every boundary of every input.
- Claimants per slice:
  - foreground (weight 2 by default): the manual timer's topic, absent during a break. (The focused window joins as a foreground source in ticket 14.)
  - background (weight 1): each Claude turn active in the slice, with its matched topic.
- Same-topic claimants merge and keep the highest weight. Shares are proportional to weight and sum exactly to the slice length (integer seconds; remainder goes to the foreground topic).
- No foreground claimant (break, or nothing running): background claimants share equally and the allocation is marked `agent_only`.
- Turns with no matched topic claim under an "unsorted" topic so their time is visible, not dropped.
- Overrides apply last and replace everything in their range.
- `allocations(slice_start, slice_end, topic_id, share_seconds, agent_only, evidence)` and `blocks` built by merging adjacent allocations of one topic. Rebuilt on ingest for days that are not approved.
- Reports and the Today/Week views switch from timer intervals to blocks.
- Day view shows breaks and agent-only time side by side; one key (`d` on the block) drops an agent-only block for that day (stored as an override).
- Weights in config: `attribution.foreground_weight`, `attribution.background_weight`.

## Out of scope

Window focus as a claimant, idle-detected breaks (tickets 12–14). Toggl entry layout (ticket 18).

## Acceptance

- Timer on B for 30 min while an agent works on A the whole time: B 20, A 10.
- Timer on A while an agent works in A: A 30, once.
- 30 min break while an agent works on A: break 30 shown, A 30 marked agent-only.
- For any day, the sum of all shares equals the wall-clock time covered by at least one claimant.

## Tests worth keeping after prune

This ticket is the main reason the test suite exists. Keep generously:

- The three acceptance cases; two agents on different topics plus foreground on a third; agent turn starting mid-slice; turn spanning a break boundary; zero-length slices; remainder seconds; overrides cutting through a split.
- A property test: random intervals in, shares always sum to covered wall-clock and never go negative.

**Depends on:** 04, 06, 09. Open question §14.1 (is agent-only time exported by default) affects only the default of a flag; do not block on it.
