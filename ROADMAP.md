# Roadmap

Where lazytrack is going, what is being built now, and how an idea gets onto this page.

lazytrack is built by one person in spare time, so there are no dates. Items move up when the one before them ships. This page is reviewed with every release; what shipped is in the [release notes](https://github.com/mhoechtl/lazytrack/releases).

## Direction

> **Track time without tracking time.**
> lazytrack watches, sorts and drafts your day on your own machine. You just confirm.

**The one rule: every feature must make time tracking lazier.** If a change adds a step, a prompt, a setting, or something you must remember, it is reworked or dropped. Every item below is judged against this first.

**Raw activity never leaves your machine.** Window titles, URLs, prompts and session titles stay local and never reach an LLM or any online service. Only what you confirm at export leaves: topic, time, and the description you saw.

The target end state: you install lazytrack once, do nothing during the day, spend under a minute sorting leftovers, and send a clean week to your time tracker in about two minutes. The reasoning behind each decision is in the [design doc](lazy-track-design.md).

## Shipped in 0.3.0

Passive, offline tracking on Omarchy / Hyprland. Details are in the [release notes](https://github.com/mhoechtl/lazytrack/releases) and the [design doc](lazy-track-design.md) (D27 to D34).

- **Window watcher** writing its own log, with private windows redacted before anything is written; **away detection** from idle and suspend.
- **Window rules** by app, web app, window title or workspace, with fallback rules and short interruptions kept with the surrounding work.
- **Sort by swipe** (Work, Hobby, Blocked) instead of an inbox list, and a **context hint** for time no rule matches.
- **Tidy and lock**: a clean preview of a day, one-key gap fill, and a lock that approves the day and starts the clock for deleting its raw text. Nothing locks a day by itself.
- **Calendar meetings** from an ICS file or URL fill time away from the keyboard.
- **Setup and health**: `install.sh` sets up the watcher and the Claude Code hook after one question; `lazytrack doctor` and one line in your first terminal of the day report a stopped sensor or days left unlocked.

## Up next: 0.4.0

Being built now or about to start, in this order.

### Toggl integration

Your week lands in Toggl without typing it twice.

- **Your Toggl projects are your topics.** One command imports them and links the topics you already have.
- **A clean week, confirmed once.** Locked days are sent as their tidied rows. You check the week on one screen and approve it with one key. Nothing is sent before you approve.
- **Sent exactly once, even on the Free plan.** The export paces itself to the Free plan's request limit and finishes on its own if the week does not fit in one go. A crash halfway creates no duplicates, and edits you make in Toggl afterwards are never overwritten.

Other trackers can be added later behind the same interface.

### Less sorting

- **Link a meeting to a topic in one key.** Pick a topic for a meeting's title from the TUI; every later meeting with that title goes to it. Today this needs a `calendar_title` rule in `lazytrack rules edit`.
- **Matching UI rework.** See and change the rules behind a block where you look at it, instead of in a TOML file.
- **Let your coding agent tidy a day (agent skill).** A skill hands your coding agent a cleaned-up export of your day (topics, durations, notes, never raw activity). The agent proposes merges, descriptions and topic matches; you accept or reject the proposal with one key.
- **Schedule.** Your usual working days and hours, so nudges and gaps follow your week instead of a fixed default.

### Known issues to fix

- **Meeting across a DST change.** A meeting that crosses a daylight-saving change is split at the wrong local day cutoff (`cutoffs_inside` in [`src/features/attribution/logic.rs`](src/features/attribution/logic.rs) uses the start offset; ignored test `meeting_across_dst_splits_at_local_cutoff` in [`src/compose.rs`](src/compose.rs)).
- **Text ingested after a day expired** keeps its raw text (review finding M3). Needs a per-day "text present" check across sensors, Claude and agent rows.
- **Report from the frozen day.** `report` still rebuilds a locked day instead of reading its tidied copy (`clean_json`), so a topic merge or rename after the lock changes it (rest of review finding M10).
- **Status line speed** (M11): one query for the oldest unlocked day, without hiding a later warning that day.
- **Snooze keys** (M18): salt the hash of a snoozed sort card; needs a migration.
- **Write transactions** (M19): use `BEGIN IMMEDIATE` for every main-thread write in one pass; not reproduced as a bug.

## Soon

Planned next, once "Up next" ships. The order may change.

- **Plain terminal work.** Time in a terminal without a coding agent is sorted to the repository you are working in, through a small shell hook. Commands are never recorded.
- **Undo for topic merges.** Merging two topics can be undone like any other edit. Today the prompt warns that it cannot.

## Down the road

Ideas that fit the direction but are not scheduled. Reactions on a matching issue help decide what moves up.

- **Local usage counters, off by default.** If you opt in, lazytrack counts which features and keys you use, on your machine only, so the features people use most get easier and unused ones get cut. No content, no identifiers, nothing sent; sharing would need its own opt-in.
- **Normal browser tabs by site.** A browser extension for Firefox and Chromium, so websites in ordinary tabs can be sorted like web apps.
- **Descriptions drafted for you.** Entry descriptions suggested from your git branches and commit subjects.
- **More places.** Other Wayland compositors, other coding agents, other time trackers, a status bar module, and an importer for ActivityWatch data.

## Not planned

These go against the one rule or the privacy rule, so they are declined even when popular.

- Sending raw activity anywhere: no cloud sync of events, no team dashboards, no account.
- An LLM deciding which topic your time belongs to. Sorting stays deterministic, and every block shows the rule that sorted it.
- Exporting to a tracker without your confirmation.
- Recording commands, keystrokes, screenshots, or prompt and reply text.
- Pop-ups and reminders during the day by default.

## How an idea gets onto this page

1. **Search first.** If an [issue](https://github.com/mhoechtl/lazytrack/issues) already covers it, add a 👍 reaction to its first post. Please do not comment "+1": it notifies everyone and is not counted. Do comment if you have a new use case.
2. **Otherwise open a [feature request](https://github.com/mhoechtl/lazytrack/issues/new/choose).** Describe the step it would remove from your day. A request that adds a step needs a strong reason.
3. **Review.** Open requests are read when this page is reviewed, sorted by 👍 count. Requests with support that pass the one rule move into "Down the road" or higher. Reactions are a signal, not a vote: fit with the direction decides.
4. **Linking.** Once an item has an issue, its entry here links to it, and the issue is where progress is tracked.

Bugs use the [bug report form](https://github.com/mhoechtl/lazytrack/issues/new/choose); questions go to [Discussions](https://github.com/mhoechtl/lazytrack/discussions).
