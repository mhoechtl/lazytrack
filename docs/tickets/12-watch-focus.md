# 12 `lazytrack watch`: focus events and service · L

**Goal:** a background service records which window is focused, exactly when it changes, with private windows redacted before anything is written.

**Design refs:** D4, D6, D7, D9, §4 (sensor health), §5.1. Assumes ticket 11 confirmed the native route.

## Scope

- Feature `watch`. `lazytrack watch` is a long-running foreground process meant for a systemd user unit (unit file shipped in the repo; installing it is ticket 20).
- Own tolerant socket2 parser (no `hyprland` crate): `activewindow>>CLASS,TITLE` split on the first comma, `activewindowv2>>ADDR`, `windowtitlev2>>ADDR,TITLE` filtered to the focused address, `workspacev2`. Unknown events are ignored.
- One `hyprctl activewindow -j` at start and after every reconnect.
- Reconnect with backoff; on reconnect rescan `$XDG_RUNTIME_DIR/hypr/` for the live instance instead of trusting the environment variable.
- Focus is stored as intervals: a change closes the previous interval and opens a new one. Debounce changes shorter than a threshold.
- Web-app domain parsed from classes of the form `chrome-<host>__<path>-<Profile>`.
- **Privacy filter in the sensor:** `matching`'s redact rules are evaluated on class/title/domain before the DB write; a redacted focus event stores duration and rule id only. Rules reload when they change.
- Writes SQLite directly. Heartbeat event every minute. `boot_id` and monotonic time on every event.
- Calls the spool reader (ticket 07) every minute.
- Clean shutdown on SIGTERM closes the open interval. A crash is bounded by the last heartbeat.
- Today view: a "Windows" lane.

## Out of scope

Idle/lock/sleep (ticket 13). Turning focus into topics (ticket 14).

## Acceptance

- A workday of focus changes is recorded with no interval overlap and no gap other than explicit ones.
- Restarting Hyprland while `lazytrack watch` runs resumes capture within seconds without restarting the service.
- A window matching a redact rule leaves no title or class in the DB file.
- Steady-state CPU is negligible (event-driven, no polling loop besides the one-minute tick).

## Tests worth keeping after prune

- Parser on fixtures: comma in title, empty class, unknown event, the escaping cases found in ticket 11, `windowtitlev2` for a non-focused window.
- Interval building: rapid switches, debounce, reconnect in the middle of an interval, crash recovery bounded by heartbeat.
- Web-app class parsing, including hosts with dashes and paths with underscores.
- Redaction before write.

**Depends on:** 07, 09, 11.
