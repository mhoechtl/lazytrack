# 11 Spike: native watcher vs awatcher · M

**Goal:** decide with data whether the native Hyprland watcher (D4) is worth owning, and learn the real event formats before designing around them. **Throwaway code**: nothing from this ticket is merged into `src/`.

**Design refs:** D4, §5.1, §12, §14 (verify list).

## Scope

- A scratch program (own directory outside `src/`, or a branch that is never merged) that:
  - connects to Hyprland socket2 and logs raw lines with timestamps to a file;
  - binds `ext_idle_notifier_v1` and requests an input-idle notification, logging idled/resumed;
  - checks whether `hyprland_lock_notifier_v1` is advertised and logs lock/unlock;
  - logs monotonic and wall-clock time every minute, to test detecting suspend from the gap between them (no D-Bus dependency).
- Run it for at least one full workday. Run awatcher (bundle) alongside for the same day.
- Deliberately exercise: suspend/resume, lock/unlock, Hyprland restart, a video playing with no input, an XWayland app, a title containing commas and one containing a newline, a Chromium `--app` window, a Firefox tab switch, an empty workspace.

## Deliverable

A short findings note appended to design §12:

- exact formats observed for `activewindow`, `activewindowv2`, `windowtitlev2`, `workspacev2`; how odd titles are escaped;
- whether lock notifier exists; idle behaviour during video;
- what happens to the socket on Hyprland restart;
- gaps and stale-focus periods: native vs awatcher, in minutes;
- a recommendation: native, or awatcher as the sensor with an importer.

## Out of scope

Storage, rules, redaction. Production-quality code.

## Acceptance

- The verify-list items in design §14 for the watcher are each marked confirmed or corrected.
- The user has seen the comparison and confirmed the sensor choice before ticket 12 starts.

## Tests worth keeping after prune

None; the code is discarded. Keep a few captured raw lines as **synthetic, hand-edited** fixtures for ticket 12 (replace real titles).

**Depends on:** nothing technically; scheduled after P2.
