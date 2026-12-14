# Privacy: what lazytrack reads and stores

lazytrack runs on your machine only. It calls no LLM. Its network calls are the update check below, which sends nothing about you or your work, and the calendar feeds you add yourself. Everything it records stays in local files you can read and delete.

This page covers what the current version builds. Field lists live in the code; each section links to the code that decides them.

## Where the files are

| What | Where | Code |
|---|---|---|
| Database | `$XDG_DATA_HOME/lazytrack/lazytrack.db`, usually `~/.local/share/lazytrack/`. `--db PATH` uses another file. | `default_path` in [`src/core/db.rs`](../src/core/db.rs) |
| Spool (hook events waiting to be stored) | `$XDG_DATA_HOME/lazytrack/spool/` | `dir` in [`src/features/spool/service.rs`](../src/features/spool/service.rs) |
| Hook markers | `$XDG_STATE_HOME/lazytrack/`, usually `~/.local/state/lazytrack/` | [`claude-plugin/bin/lazytrack-hook`](../claude-plugin/bin/lazytrack-hook), `hook_state_dir` in [`src/features/claude/service.rs`](../src/features/claude/service.rs) |
| Update check cache | `$XDG_CACHE_HOME/lazytrack/`, usually `~/.cache/lazytrack/` | `cache_dir` in [`src/features/update/service.rs`](../src/features/update/service.rs) |
| Sensor logs (window watcher) and the redact rules exported for it | `$XDG_DATA_HOME/lazytrack/sensors/` | `sensors_dir` in [`src/sensorlog/paths.rs`](../src/sensorlog/paths.rs) |
| Watcher systemd unit | `$XDG_CONFIG_HOME/systemd/user/lazytrack-watch.service` | [`src/features/setup/service.rs`](../src/features/setup/service.rs) |
| Config (rules you write) | `$XDG_CONFIG_HOME/lazytrack/config.toml` | `default_path` in [`src/core/config.rs`](../src/core/config.rs) |

The spool is independent of `--db`: hook events always go to the default spool, and whichever database the next `lazytrack` run opens drains it.

## Retention

Raw activity text does not live forever. Expiry starts when you **lock** a day (`L` in the TUI, or `lazytrack lock`; a day after today cannot be locked, and `u` on a locked day in Week or the tidy view unlocks it until its text expires). Days are never locked automatically, so an unlocked day with tracked work time keeps everything until you lock it. A day with nothing to lock (no tracked work time: an off day, a day of Hobby apps only) needs no lock: its raw text expires by age alone (see **When**). `lazytrack doctor` and the once-a-day status line nudge you when old days stay unlocked (`UNLOCKED_NUDGE_DAYS` in [`src/features/health/logic.rs`](../src/features/health/logic.rs)). Weekdays in `off_days` get no nudge (`DEFAULT_OFF_DAYS` in [`src/core/config.rs`](../src/core/config.rs)).

**When:** a locked day expires `raw_retention_days` after its lock (`DEFAULT_RAW_RETENTION_DAYS` in [`src/core/config.rs`](../src/core/config.rs), the same file validates the range). A day with nothing to lock expires once the day itself is older than `raw_retention_days`; it is not locked, and today never expires (`open_days_due` in [`src/compose.rs`](../src/compose.rs)). An off day that does hold tracked work time waits for its lock like any other. Expiry runs lazily at the start of a command or the TUI, at most once per tracking day, never from the hook, the watcher or `status --line` (`expire_due` in [`src/compose.rs`](../src/compose.rs)). A day belongs to a row by the row's own time and UTC offset, so a late-night row expires with the day you tracked it on.

**What expires, per owner**

- Window events: all `data_json` keys except `SENSOR_KEEP` ([`src/features/retention/logic.rs`](../src/features/retention/logic.rs)); title, web-app host and workspace are gone. The row keeps its `ext_id` dedup, so a re-read of the sensor log does not bring a row back.
- Claude events: everything outside `REDACTED_KEEP` ([`src/features/claude/logic.rs`](../src/features/claude/logic.rs)), the same keys a private session keeps, so a rebuild gives identical turns.
- Claude sessions: title, directory, branch and git remote are cleared once **every** day the session touched (its turn starts and its events) has expired; a turn's branch is cleared with its day.
- Notes and topic names are yours, not raw activity: they stay, as do times, topics and the tidied copy of each locked day (kept forever: topic names, notes and branch notes, see below).

**Sensor day files:** ingest never deletes them, so a sensor works alone. After a day expires, its files are unlinked once ingest has fully read them (`prune_sensor_files` in [`src/features/retention/service.rs`](../src/features/retention/service.rs)). Today's file, `redact.toml` and `manifest.json` are never removed. Independently, the watcher deletes its own day files older than `raw_retention_days`, read or not, on start and once per UTC day (`RunOpts.keep_days` in [`src/watch/mod.rs`](../src/watch/mod.rs)); `lazytrack doctor` warns when unread files come within `CAP_WARN_DAYS` of that (see [`src/features/health/logic.rs`](../src/features/health/logic.rs)).

**Cannot be undone:** once a day's text has expired, unlocking it is refused.

**Best effort, not a guarantee.** SQLite `secure_delete`, the WAL checkpoint after expiry (`CHECKPOINT_TRIES` in [`src/features/retention/service.rs`](../src/features/retention/service.rs); a busy database leaves it for the next run) and unlinking files overwrite or release space, but on SSDs and copy-on-write filesystems such as btrfs old blocks can survive. Full-disk encryption is the real control; use it if the text matters.

**Known limitation:** a lock freezes attribution rebuilds only, so a topic merge or rename after locking still changes what `report` shows for that day.

## Manual commands

`start`, `stop`, `break`, `topic rename`, the TUI and `report` store what you type: topic names, times and your edits. Nothing else is read.

**Delete:** edit or undo entries in the TUI, or delete the database file.

## Notes

`lazytrack note <text>` and `/track note <text>` store the text and its time in the `notes` table ([`migrations/001_initial.sql`](../migrations/001_initial.sql)). Notes are kept apart from hook data on purpose.

**Delete:** v0.2.0 has no command that deletes a note. Delete the database file, or remove notes with SQLite while lazytrack is not running:

```sh
sqlite3 ~/.local/share/lazytrack/lazytrack.db "DELETE FROM notes WHERE text LIKE '%word%';"
```

A redact rule does not touch notes.

## Claude Code hook

The plugin's hook wrapper ([`claude-plugin/bin/lazytrack-hook`](../claude-plugin/bin/lazytrack-hook)) runs `lazytrack event claude` on Claude Code hook events and passes the hook's JSON on stdin.

**Reads**

- From the hook JSON: only the fields of `HookInput` in [`src/features/claude/model.rs`](../src/features/claude/model.rs). Every other field, including your prompt, is ignored by the parser and never held in a variable.
- The hook version, from the environment variable named by `HOOK_VERSION_ENV` in [`src/features/claude/mod.rs`](../src/features/claude/mod.rs), set by the wrapper (an env var, not a flag; roadmap D19).
- The end of the session transcript, only on the events where `HookKind::reads_tail` says so ([`model.rs`](../src/features/claude/model.rs)). `read_tail` reads at most `TAIL_BYTES` from the end of the file ([`service.rs`](../src/features/claude/service.rs)). `parse_transcript_tail` ([`logic.rs`](../src/features/claude/logic.rs)) keeps only the last turn's start time and duration and the session title. Messages, tool calls and outputs in that tail are parsed past and dropped.
- The current git branch, read by the hook on each event from the repository's `HEAD` file in or above the session's directory (`read_branch` in [`service.rs`](../src/features/claude/service.rs)); no `git` process is started. Not read for a private session.
- Git, run in the session's directory when `lazytrack` stores the session (`ingest`, on your next `lazytrack` command, not inside the hook): the `origin` URL (`git_remote`), and the branch only for events from older builds that did not record one (`git_branch`), both in [`service.rs`](../src/features/claude/service.rs). A user name or token in an `https://user:token@host/...` remote is removed before the URL is used or stored (`strip_userinfo` in [`logic.rs`](../src/features/claude/logic.rs)). Sessions stored by earlier builds may still hold the full URL; see "Delete" below.

**Stores**

- One spool line per hook event, built by `encode` in [`src/features/claude/cmd.rs`](../src/features/claude/cmd.rs). It holds no prompt or message text; besides ids and timing it can hold the working directory, the git branch, the transcript file path and the session title.
- When the spool is drained, only the keys in `SPOOL_FIELDS` ([`mod.rs`](../src/features/claude/mod.rs)) are copied into `events.data_json` (`vet` in [`src/features/spool/logic.rs`](../src/features/spool/logic.rs)). Anything else on the line is dropped.
- Per session, in `agent_sessions`: directory, branch, git remote, title, times and the topic; per turn, in `agent_turns`, the branch it ran on ([`migrations/001_initial.sql`](../migrations/001_initial.sql)). These are rebuilt from `events` and never exported.
- Branch names are raw activity: stored locally, never sent anywhere, and the raw branch expires with its day. The note made from a branch (roadmap D38) is user-visible tidy text by design: Today, `tidy` and the report description you print or copy show it. Without a ticket key (`note_regex`) the note is the whole branch name. Locking a day freezes its branch notes into the tidied copy, which is kept forever.

**Private work (redact rules):** a rule with `redact = true` (`lazytrack rules edit`) marks matching sessions private. The hook then writes no directory and no branch and reads no transcript for them. If the database exists but the hook cannot read its rules (for example a database from another version), it spools every event redacted, without a rule id (`hook_redact` in [`src/compose.rs`](../src/compose.rs)). The drain applies the rules again before anything is stored. A redacted event keeps only the keys in `REDACTED_KEEP` ([`logic.rs`](../src/features/claude/logic.rs)): enough for durations, no text and no branch. A private session and its turns keep no branch either, so it gives no note. Adding or changing a redact rule also rewrites past events and sessions it matches (`needs_scrub` in [`src/features/matching/logic.rs`](../src/features/matching/logic.rs), `scrub` in [`service.rs`](../src/features/claude/service.rs)).

**Never touches:** your prompts, Claude's replies, file contents, the transcript outside its tail.

**On disk until drained:** spool files under the spool dir hold the lines above until the next `lazytrack` command stores them. A drained file is deleted after `ROT_GRACE` ([`src/features/spool/service.rs`](../src/features/spool/service.rs)).

**Unknown sources (roadmap D18):** `lazytrack event <name>` for a name lazytrack does not know writes nothing and prints one line naming only the source ([`src/features/spool/cmd.rs`](../src/features/spool/cmd.rs)). A spool file of an unknown source, for example from a newer plugin, is never stored and is deleted after the same grace (`drain_with` in [`src/features/spool/service.rs`](../src/features/spool/service.rs)).

**Marker files** in the hook markers dir hold a time or a date, nothing else:

- `hook-missing`: the wrapper found no `lazytrack` binary (first miss in the content, last miss as the file time).
- `hook-failed`: the binary exited with an error.
- `hook-notice-day`: the date the "lazytrack not found" notice was last shown in Claude Code.
- `hook-binary`: the path and version of the `lazytrack` binary the hook last ran, written by `lazytrack event claude` (`record_hook_binary` in [`service.rs`](../src/features/claude/service.rs)). `lazytrack status` names it when it differs from the binary you ran.

`lazytrack status` reports the first two and removes them once reported (`status` in [`cmd.rs`](../src/features/claude/cmd.rs)). `hook-notice-day` stays until you delete it.

**Delete**

- Private from now on and in the past: add a redact rule with `lazytrack rules edit`.
- Pending events: `rm -r ~/.local/share/lazytrack/spool/`.
- Markers: `rm -r ~/.local/state/lazytrack/`.
- Stored remotes from earlier builds: `sqlite3 ~/.local/share/lazytrack/lazytrack.db "UPDATE agent_sessions SET git_remote = NULL WHERE git_remote LIKE '%://%@%';"`
- Everything: delete the database file, the spool dir and the markers dir, and uninstall the plugin in Claude Code.

## Window watcher (Hyprland)

`lazytrack watch` runs in the background as a systemd user unit, installed by `lazytrack setup watcher` ([`src/watch/`](../src/watch/)). It never opens the database and never uses the network.

**Reads**

- From Hyprland's event socket and one "focused window" request per (re)connect: the focused window's class, title and workspace name ([`src/watch/hypr.rs`](../src/watch/hypr.rs)). For a web app (class `<browser>-<host>__<path>-<Profile>` of any Chromium-family browser) only the host is kept, or nothing when the host is unusual; the path and profile are dropped by the parser (`normalize_class`).
- From the compositor: whether you have been idle for the idle threshold (`IDLE_MS` in [`src/watch/idle.rs`](../src/watch/idle.rs)), never what you typed.
- Suspend is inferred from the clocks ([`src/watch/clock.rs`](../src/watch/clock.rs)); the kernel boot id tells reboots apart.

**Stores**

- One line per focus change (after it held `MIN_DWELL_MS`, [`src/watch/focus.rs`](../src/watch/focus.rs)), idle change, suspend and a liveness pulse a minute, in a file per day under the sensor logs dir. Titles longer than `TITLE_MAX_BYTES` are cut ([`src/sensorlog/line.rs`](../src/sensorlog/line.rs)).
- Every `lazytrack` run, and the open TUI each minute, copies new lines into `events` (`ingest` in [`src/features/sensors/service.rs`](../src/features/sensors/service.rs)).

**Private windows (redact rules):** redact rules of the window kinds (`title_regex`, `app`, `app_title`, `domain`; see `export_redact` in [`src/compose.rs`](../src/compose.rs)) are exported to `sensors/redact.toml`. The watcher checks every window against it before writing; a match writes the line with no class, title or workspace. If the file is missing or unreadable, every window is written that way until it is fixed. Ingest applies the rules again, and a new redact rule also rewrites matching window rows already in the database (`scrub` in [`src/features/sensors/service.rs`](../src/features/sensors/service.rs)). The sensor log files themselves are not rewritten: lines written before the rule keep their text until the files go with retention (see "Sensor day files" above). To remove them sooner, delete the files as shown under "Delete".

**Delete**

- Stop recording: `lazytrack setup watcher --remove`.
- Recorded windows not yet or already ingested: `rm -r ~/.local/share/lazytrack/sensors/hyprland/`, and the rows with `sqlite3 ~/.local/share/lazytrack/lazytrack.db "DELETE FROM events WHERE source LIKE 'sensor:%';"`.

## Setup and doctor

`lazytrack setup watcher` writes the systemd unit with the path of the binary you ran into `ExecStart` ([`src/features/setup/service.rs`](../src/features/setup/service.rs)). `lazytrack setup claude` installs the plugin and adds a `permissions.deny` rule for lazytrack's data dir to `~/.claude/settings.json`, in `~/...` form or `//abs...` outside the home. It keeps your other settings, but the file comes back with keys sorted; the first time, your original is saved as `settings.json.lazytrack.bak`. `--remove` undoes each. `install.sh` asks one question before running both.

The deny rule is best effort. It blocks Claude Code's file tools and the shell commands Claude Code recognises as reads, but not a program that opens the files itself, such as `sqlite3` on the database. Turn on Claude Code's sandbox for an OS-level block, and keep `--db` inside the data dir, since only that dir is denied.

`lazytrack doctor` prints one line per check with states, counts and ages only, never titles, paths from titles, directories or prompts, and exits 1 when a check fails. `lazytrack status --line` prints at most one such line a tracking day, only to a terminal, opens the database read-only and never prints an error. Its once-a-day marker holds a date (`STATUS_LINE_MARKER` in [`src/features/health/service.rs`](../src/features/health/service.rs)).

## `/track` in Claude Code

`/track start|stop|status|break|note` ([`claude-plugin/commands/track.md`](../claude-plugin/commands/track.md)) runs [`claude-plugin/bin/lazytrack-track`](../claude-plugin/bin/lazytrack-track), which calls `lazytrack`. Your arguments never pass through a shell.

**Sent to the model:** the command's output, at most a few lines with topic names and times, enters the Claude conversation, and so reaches the model. The text you type after `/track` (for example a note) is part of your message to Claude anyway. Do not use `/track` for anything you would not type into Claude.

**Stores:** the same as the matching manual command.

## Not built in this version

- Toggl sync: not built in this version; nothing is sent to Toggl.
- Usage counters: not built in this version; nothing counts or sends usage.

## Calendar feeds

`lazytrack calendar add <path|url>` stores the feed address in the database (`calendar_sources.url`); a user name and password in it are removed first. lazytrack hands the address to `curl` on stdin, never on the command line, so other processes cannot read it; only https is allowed (plain http only to your own machine), and curl sends its own generic User-Agent with nothing about lazytrack or you ([`src/features/calendar/fetch.rs`](../src/features/calendar/fetch.rs)). The downloaded feed is cached under the data dir in `calendar/`, readable only by you; `calendar remove` deletes it, and so does retention once the feed has not synced for `raw_retention_days`. Event titles stay local: a title a redact rule matches is never stored, `calendar list` shows only the host of a URL and just `file` for a file (its name can be text you chose), and titles expire with raw retention like the rest of the raw text: counted from the day's lock, so an unlocked day with tracked work time keeps them until it is locked, and a day with nothing to lock loses them by age (see [Retention](#retention)); start, end and topic stay. An event's `uid` is kept, because it is the key a sync matches events by. The address guessed as the feed owner's (`calendar_sources.owner_email`, used to spot meetings you declined) is kept for the life of the source and deleted by `calendar remove`.

## Update check

**Contacts:** GitHub's latest-release API, `LATEST_API` in [`src/features/update/service.rs`](../src/features/update/service.rs), with a plain `curl` GET. The only thing sent besides what any HTTPS request carries (your IP address) is the User-Agent `lazytrack/<version>`. No activity, topic, path or id is sent.

**When:**

- A CLI command run in a terminal, or the TUI, starts the check in the background when the last attempt is a day old (`CHECK_EVERY_MS` in [`logic.rs`](../src/features/update/logic.rs)). No command waits for it; a command whose stderr is not a terminal never starts it. `lazytrack event` (the hook) and `report --format csv` never check or print a notice.
- `lazytrack update` checks right away. If the binary is the one `install.sh` put in `~/.local/bin`, it downloads that release's `install.sh` from GitHub and runs it, which fetches the tarball and `SHA256SUMS` and replaces the binary only if the checksum matches. Other copies are never replaced.

**Stores:** in the update cache dir, GitHub's response (only `tag_name` is read) and an empty stamp file whose time is the last attempt. In the hook markers dir, `update-notice-day`: the date the CLI last showed the notice.

**Turn off:** set `LAZYTRACK_NO_UPDATE_CHECK=1` in your environment. `lazytrack update` still works when you run it.

**Delete:** `rm -r ~/.cache/lazytrack/ ~/.local/state/lazytrack/update-notice-day`.
