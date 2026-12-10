# Roadmap

Where lazytrack is going, what is being built now, and how an idea gets onto this page.

lazytrack is built by one person in spare time, so there are no dates. Items move up when the one before them ships. This page is reviewed with every release; what shipped is in the [release notes](https://github.com/mhoechtl/lazytrack/releases).

## Direction

> **Track time without tracking time.**
> lazytrack watches, sorts and drafts your day on your own machine. You just confirm.

**The one rule: every feature must make time tracking lazier.** If a change adds a step, a prompt, a setting, or something you must remember, it is reworked or dropped. Every item below is judged against this first.

**Raw activity never leaves your machine.** Window titles, URLs, prompts and session titles stay local and never reach an LLM or any online service. Only what you confirm at export leaves: topic, time, and the description you saw.

The target end state: you install lazytrack once, do nothing during the day, spend under a minute sorting leftovers, and send a clean week to your time tracker in about two minutes. The reasoning behind each decision is in the [design doc](lazy-track-design.md).

## Up next

Being built now or about to start, in this order.

### Passive tracking on Omarchy / Hyprland

Your day fills itself in from the windows you use, without starting a timer.

- **Window watcher.** A background service records which window has focus and for how long. Windows you mark private are redacted before anything is written to disk.
- **Away detection.** Idle, screen lock and suspend become breaks on their own. A video playing with no input still counts as away, and a night with the laptop asleep is not booked to the last window.
- **Window rules.** Focused time is sorted into topics by app, web app, window title or workspace. A short check of chat or mail between two stretches of the same work stays with that work.
- **Sort by swipe.** Unmatched apps and web apps come up as cards: one key says Work, Hobby or Blocked, and the answer becomes a rule. Blocked is redacted at once; nothing opens the sorter by itself, and Today shows a one-line banner when cards wait.
- **Context hint.** `lazytrack hint <topic>` (or `h`) names what you are doing for time no rule matches. It ends on its own and never beats a rule or the timer.
- **Inbox.** Whatever lazytrack could not sort is one list, biggest first, cleared with one key per item. Each answer can become a rule, so the list shrinks day by day. Skipped days resolve to the best guess instead of piling up.
- **Tidy and lock.** `T` previews a day as a few clean rows with the small interruptions folded in; gaps fill with one key each, or stay as they are. `L` locks the day, which approves it and starts the clock for deleting its raw window titles. Nothing locks a day by itself, and an unlock undoes it until that raw text is gone.

Done when a day with no manual input is mostly sorted and the leftovers take under a minute.

### Toggl integration

Your week lands in Toggl without typing it twice.

- **Your Toggl projects are your topics.** One command imports them and links the topics you already have.
- **A clean week, confirmed once.** Fragments are merged into a few entries per day. You check the week on one screen and approve it with one key. Nothing is sent before you approve.
- **Sent exactly once, even on the Free plan.** The export paces itself to the Free plan's request limit and finishes on its own if the week does not fit in one go. A crash halfway creates no duplicates, and edits you make in Toggl afterwards are never overwritten.

Other trackers can be added later behind the same interface.

## Soon

Planned next, once "Up next" ships. The order may change.

- **One-command setup and a health check.** From a fresh machine to passive tracking with one command that detects Hyprland, Claude Code, your shell and Toggl, and can undo every change it made. A doctor command and one line in your first terminal of the day tell you when a sensor has stopped, so a silent failure does not cost you a day.
- **Plain terminal work.** Time in a terminal without a coding agent is sorted to the repository you are working in, through a small shell hook. Commands are never recorded.
- **Let your coding agent tidy a day.** A slash command hands your coding agent a cleaned-up export of your day (topics, durations, notes, never raw activity). The agent proposes merges, descriptions and topic matches; you accept or reject the proposal with one key.
- **Complete days and weeks.** Meetings from your calendar fill time away from the keyboard, so a day with calls is not full of gaps. Reminders nudge you when a day or week still has unsorted time or is not yet approved, as one quiet line where you already look (terminal, status), never a pop-up by default.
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
