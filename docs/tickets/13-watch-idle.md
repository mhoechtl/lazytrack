# 13 Idle, lock, sleep and detected breaks · M

**Goal:** lazytrack knows when the user is away without being told, and reconciles that with breaks the user did record.

**Design refs:** D23, §4 (sensor health), §5.1, §5.4 (breaks and away time).

## Scope

- In feature `watch`:
  - `ext_idle_notifier_v1` v2 input-idle notification (ignores inhibitors) with a configurable threshold; the idle period starts at last input, not at the notification.
  - Lock/unlock via `hyprland_lock_notifier_v1` if ticket 11 confirmed it; otherwise idle only.
  - Suspend detection without D-Bus: on each one-minute tick compare elapsed monotonic time with elapsed wall-clock time; a wall-clock jump means the machine slept. Close the open focus interval at the last heartbeat before the jump and start fresh. (Ticket 11 confirms this is accurate enough; `zbus` is added only if it is not.)
- Away periods (idle, locked, asleep) become **detected breaks**: no foreground claimant in attribution (extends ticket 10's inputs).
- Merge with explicit breaks: overlapping explicit and detected breaks become one; the explicit one decides the boundaries on its side.
- Short idle gaps under a threshold are not breaks (reading, thinking).
- Each detected break gets a guess (lunch by time of day and length, otherwise "away") and goes into the list the inbox will show (ticket 15). Until then the Today view marks them and `a` reassigns one to a topic ("that was a meeting for Acme").
- Agent turns during a detected break are `agent_only`, as in ticket 10.
- A missing heartbeat for more than a threshold is a "sensor gap", shown differently from a break.

## Out of scope

Return-from-away notifications. Calendar.

## Acceptance

- Leaving the keyboard for 20 min with a video playing produces a detected break.
- Suspending the laptop overnight does not attribute the night to the last focused window.
- Pressing `b` at 12:00 and returning at 12:40 without pressing `b` again ends the break at first input and records one 40 min break.
- Killing `lazytrack watch` for 10 minutes shows a sensor gap, not a break.

## Tests worth keeping after prune

- Merging explicit and detected breaks (nested, overlapping at either end, adjacent).
- Idle start back-dated to last input; idle shorter than threshold; suspend during idle; lock without idle.
- Sensor gap vs break classification from heartbeats.

**Depends on:** 10, 12.
