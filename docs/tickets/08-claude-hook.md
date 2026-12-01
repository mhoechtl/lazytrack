# 08 Claude hook: turns, sessions, titles · M

**Goal:** Claude Code work shows up in lazytrack with no typing: when each session worked, for how long, in which directory, and what it was about.

**Design refs:** D3, D15, D24, §5.2, §5.5.

## Scope

- `claude-plugin/` with `hooks.json` wiring `SessionStart`, `UserPromptSubmit`, `Stop`, `SubagentStop`, `SessionEnd` to `lt event claude`.
- `lt event claude`: from the hook JSON keep only `session_id`, `cwd`, `hook_event_name`, `transcript_path`. Never read the `prompt` field. Silent, exit 0, fast (ticket 07 rules).
- At `Stop`: read only the tail of the transcript (bounded bytes) and pick the last `turn_duration` line (`durationMs`, `timestamp`) and the last `custom-title` or `ai-title` line. Unknown or missing lines are not errors.
- Feature `claude`, derived on ingest:
  - `claude_turns(session_id, cwd, branch, start, end, source)`; `source` is `transcript` when `turn_duration` was found, else `hook` (`UserPromptSubmit` → `Stop`), with a cap for a turn that never gets a `Stop`.
  - `claude_sessions(session_id, cwd, started_at, ended_at, active_seconds, title)`; `active_seconds` = sum of turn durations; `ended_at` falls back to the last event.
- `branch` from git in `cwd` at ingest time, best effort.
- Today view: a "Claude" lane showing turns per session with title.
- **First step of this ticket is a check, not code:** confirm on this machine whether `turn_duration` is already in the transcript when the `Stop` hook runs, whether `Stop` fires on interrupt, and which hook inputs exist. Record the result in the design's verify list.

## Out of scope

Mapping sessions to topics (ticket 09). Splitting time (ticket 10). Other agents.

## Acceptance

- A real session with three turns yields three turn rows whose durations match the transcript within a second.
- A session left open and idle for an hour adds nothing to `active_seconds`.
- Breaking `lt` (rename the binary) does not block or slow Claude Code.
- No prompt text anywhere in the DB or spool: verified by searching both for a marker string typed as a prompt.

## Tests worth keeping after prune

- Transcript-tail parser on synthetic fixtures: several `ai-title` lines (last wins), `custom-title` beats `ai-title`, no title, truncated first line of the tail, unknown line types.
- Turn derivation: missing `Stop`, two prompts before a stop, session crossing midnight, `Stop` without a prompt.

**Depends on:** 07.
