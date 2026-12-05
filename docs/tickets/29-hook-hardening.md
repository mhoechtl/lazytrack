# 29 Claude hook works out of the box · M

**Goal:** after installing the binary and the plugin, Claude sessions are recorded with no further step. When they are not, the user finds out once, not never.

**Design refs:** design §5.2, §4 (sensor health), ticket 07, 08, 22.

## Problem

`hooks.json` runs a bare command name and ends in `|| true`. Claude Code runs hooks with its own environment. When it was started from a desktop launcher or an IDE, `~/.local/bin` is often not on its `PATH`. The hook then fails silently and nothing is tracked.

## Scope

- **Wrapper script** shipped in the plugin, `claude-plugin/bin/lazytrack-hook` (POSIX `sh`, no bashisms). `hooks.json` calls `"${CLAUDE_PLUGIN_ROOT}/bin/lazytrack-hook"`.
  - Finds the binary in order: `$LAZYTRACK_BIN`, `command -v lazytrack`, `$HOME/.local/bin/lazytrack`, `$HOME/.cargo/bin/lazytrack`.
  - Found: run it with `event claude`; stdin passes through unchanged. (Clarified in the plan: not `exec`, the wrapper keeps the exit code and always exits 0, per roadmap D7.)
  - Not found: drains stdin, writes a marker file under `$XDG_STATE_HOME/lazytrack/` (fallback `~/.local/state/lazytrack/`), exits 0. Never blocks Claude.
- **One notice when missing:** on `SessionStart`, if the binary is not found, show the user one line with the install URL, at most once per day (marker date). Use the hook output field that shows a message to the user, not one that adds text to Claude's context. First step: check which field does that in the current Claude Code docs.
- **Version contract:** the wrapper passes `N` in the environment variable `LAZYTRACK_HOOK_VERSION` (roadmap D19: an older binary ignores it but would reject a flag). The binary ignores unknown hook fields and accepts older versions. A newer plugin with an older binary still records events, and `lazytrack status` says to update. Bump `N` only for a breaking hook change (version-control.md).
- **Hot path budget:** `lazytrack event claude` stays fast (ticket 07 rules). Add a test that times a cold start against a missing DB and a locked DB.
- **`lazytrack status`** shows the hook state in one line: last Claude event time, or "no Claude events yet", or "hook could not find lazytrack" (from the marker).
- The plugin manifest version follows `Cargo.toml` (a check in `mise run check` fails if they differ).

## Out of scope

`lazytrack doctor` (ticket 20). Windows and macOS paths.

## Acceptance

- Claude Code started from a desktop launcher with a minimal `PATH`, binary in `~/.local/bin`: a session shows up in `lazytrack status`.
- Binary removed: Claude Code runs normally, the user sees one install notice per day, `lazytrack status` (after reinstall) mentions the missed period.
- Hook input with extra unknown fields is recorded; prompt text never reaches disk.

## Tests worth keeping after prune

- Wrapper lookup order with a fake `HOME` and empty `PATH` (shell test run from `cargo test` or `mise run check`).
- Missing binary: exit 0, stdin drained, marker written once.
- Plugin and Cargo versions match.

**Depends on:** 08, 22.
