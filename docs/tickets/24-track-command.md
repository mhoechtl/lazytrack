# 24 `/track` slash command for coding agents · S

**Goal:** start, stop, break or note without leaving the coding agent, at almost zero token cost.

**Design refs:** CLAUDE.md second rule (only text the user typed on purpose is passed).

## Scope

- `claude-plugin/commands/track.md`: `/track <args>` runs `lazytrack <args>` directly and shows its one-line output. Example: `/track start Lazytrack dev Issue 52`.
- Allow only the safe subcommands: `start`, `stop`, `status`, `break`, `note`. Anything else prints usage.
- Arguments are passed as data, never interpolated into a shell string.
- Plugin namespacing covers collisions (`/lazytrack:track`).

## Out of scope

A natural-language skill. The day-cleanup / export skill.

## Acceptance

- `/track start X` starts topic X; `lazytrack status` confirms.
- `/track start foo; rm -rf ~` starts a topic named `foo; rm -rf ~` and runs nothing else.

## Tests worth keeping after prune

- Argument passing with quotes, semicolons and `$()`.

**Depends on:** 08, 22.
