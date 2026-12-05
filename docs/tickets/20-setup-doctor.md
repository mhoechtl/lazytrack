# 20 `lazytrack setup`, `lazytrack doctor`, first-terminal line · M

**Goal:** from a fresh machine to passive tracking with one command, and silent failures become visible.

**Design refs:** principle 8, §4 (sensor health), §5.5, §10.

## Scope

- Feature `setup`.
- `lazytrack setup`: detects what is present and offers each piece with y/n, default yes; every step is idempotent and prints what it changed.
  - Hyprland found → install and enable the `lazytrack watch` systemd user unit.
  - Claude Code found → install the plugin/hooks; offer a deny rule for `~/.local/share/lazytrack/**` in Claude Code's settings so coding agents cannot read the database.
  - zsh/bash → add the precmd hook (ticket 16) and the first-terminal line, inside a marked block that `lazytrack setup --remove` can delete.
  - Toggl → ask for the API token, store it in the token file, run `lazytrack topics sync`.
  - Defaults: day cutoff, fallback topic, shipped title-based privacy rules.
- Every file `lazytrack setup` edits is backed up first and the path is printed.
- `lazytrack setup --remove` undoes each step. It does not delete the database without a separate explicit confirmation.
- `lazytrack doctor`: checks watcher running and last heartbeat, events in the last hour per sensor, hook installed and responding fast, spool not growing, DB permissions, Toggl auth and remaining quota, pending outbox. Output is counts and states only, never titles.
- First-terminal line: once per day, one line (`lazytrack: yesterday 7h12 sorted, 2 in inbox`) or a sensor warning. Never opens the TUI, never delays the prompt noticeably.

## Out of scope

Packaging (AUR, `cargo install`): separate decision (design §14.6). Waybar.

## Acceptance

- On a clean user account with Hyprland and Claude Code: `lazytrack setup`, accept defaults, and events from window focus and a Claude session appear with no further steps.
- Running `lazytrack setup` twice changes nothing the second time.
- `lazytrack setup --remove` returns edited files to their previous content.
- Stopping the watcher makes the next first-terminal line and `lazytrack doctor` say so.

## Tests worth keeping after prune

- Editing rc and settings files: marked-block insert, re-run without duplication, removal, file that already contains a similar line, file missing a trailing newline.
- Doctor's "sensor silent" thresholds.

**Depends on:** 12, 16, 17 (each step is skipped if its feature is not built yet).
