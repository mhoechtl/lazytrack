# lazytrack — Design Decisions & Plan

*Status: design draft v0.4 · 2026-12-01 · v0.3 plus user decisions on breaks, split weights, agent-away time, build order*

---

## 0. North star

> **Track time without tracking time.**
> lazytrack watches, sorts and drafts your day on your own machine. You just confirm.

**The one rule: every feature must make time tracking lazier.** If it adds a step, a prompt, a setting, or something to remember, we reconsider it or drop it. Every decision below is judged against this first.

Three checks before anything ships:

1. **Does it work if the user does nothing?** Passive data alone must give a usable day.
2. **Is every question answerable with one key?** A pre-filled guess, Enter to accept.
3. **Does raw activity stay on the machine?** Raw events (window titles, URLs, prompts, session titles) never reach an LLM or any service. Only what the user confirmed at export leaves: topic, time, and the description shown on the confirm screen.

---

## 1. Goal

Make daily time tracking cost almost nothing, and still end each week with accurate entries in the user's real time tracker (Toggl first).

**Pipeline:** passive capture → local deterministic matching to the tracker's own projects → one-key review of leftovers → weekly confirm → export.

**Interaction budget (honest version)**

| When | Effort |
|---|---|
| Setup | One command, `lazytrack setup`. |
| First days | 15–30 min in total building rules from the top apps, repos and titles. |
| Normal day, after ~2 weeks of rules | 0 required actions during the day; 30–60 s in the inbox. |
| Skipped days | No backlog duty: old items auto-resolve to the best guess and are flagged. |
| Weekly | ~2 min to confirm and send. |

---

## 2. Design principles

1. **Works if the user types nothing.**
2. **One inbox.** Unsorted time, away gaps and rule suggestions are one list, biggest first, one key each. The weekly confirm is the same list filtered to "flagged", then one key to send.
3. **No interruptions by default.** Away gaps go to the inbox with a guess.
4. **Skipped days don't pile up.** Items older than N days resolve to the best guess; unconfirmed away gaps are not exported.
5. **Private by construction.** Private activity is redacted by the sensor before anything touches the disk.
6. **No LLM in matching.** Deterministic, and every block shows the rule that matched it.
7. **Topics are the tracker's projects.** Imported, not maintained twice.
8. **Everything but `lazytrack` is optional.**
9. **Wall-clock is never counted twice.** Parallel work is split, not added.

---

## 3. Decisions

"User" = decided by the user. "Proposed" = my call, open to correction.

| # | Decision | Status | Notes |
|---|---|---|---|
| D1 | Language: Rust, one binary | User | |
| D2 | V1 platform: Linux, Omarchy / Hyprland | User | |
| D3 | V1 coding-agent integration: Claude Code hooks only | User | |
| D4 | Native window + idle watcher inside `lazytrack` (`lazytrack watch`) | Proposed; research and review both support it | More code for us (~400–600 lines), nothing for the user to install. M0 compares it against awatcher for one day. |
| D5 | ActivityWatch is an optional importer only | Proposed | |
| D6 | ~~`lazytrack watch` writes SQLite directly.~~ **Superseded (0.3.0):** every long-running sensor, `lazytrack watch` included, writes its own append-only JSONL log under `sensors/<sensor>/` (contract v1, D27); lazytrack ingests it. The spool stays for short-lived writers (Claude hook). | Superseded | A sensor that never opens the DB cannot be blocked by a locked DB or a failed migration, and works standalone. |
| D7 | ~~`lazytrack watch` drains the spool every minute.~~ **Superseded (0.3.0):** `lazytrack watch` never opens the DB; every `lazytrack` run, and the open TUI every minute, ingests sensor logs and drains the spool (`compose::ingest_all` in [`src/compose.rs`](src/compose.rs)). | Superseded | No separate timer unit. |
| D8 | Layers: events → allocations/blocks → entries | Proposed | |
| D9 | **Private rules run inside the sensor, before write.** A new private rule also scrubs matching past events | Proposed | Scrubbing is the first allowed mutation of events; raw-text expiry of a locked day is the second (D20, §5.5), see "Retention" in [docs/privacy.md](docs/privacy.md). Built in 09: the Claude hook drops a private session's `cwd` and never reads its transcript; the spool drain redacts again (by `cwd`, `git_remote` or title) before the row is written, see `compose::drain_scrub` in [`src/compose.rs`](src/compose.rs). `secure_delete` (see `finish` in [`src/core/db.rs`](src/core/db.rs)) and a WAL checkpoint after a scrub keep old text out of the file. A drained spool file is rotated at once and deleted after a short grace, see `ROTATE_BYTES` in [`src/features/spool/service.rs`](src/features/spool/service.rs). The watcher redacts with `sensors/redact.toml`, exported from the DB's window redact rules (`compose::export_redact`), and fails closed when it cannot use that file; ingest redacts again (`compose::sensor_redact`). |
| D10 | Two separate flags: `redact` (drop text) and `non_work` (do not export) | Proposed, from review | A client portal can be billable and redacted. |
| D11 | Matching = rules engine + label-to-rule suggestions, no LLM | User | |
| D12 | Target tracker: Toggl first, behind a `Tracker` trait | User | |
| D13 | **Export is aggregated:** one entry per topic per contiguous run, merged up to a daily cap | Proposed, from review | Toggl API quotas make one-entry-per-block unworkable. |
| D14 | UI: lazygit-style TUI (`lazytrack`) + CLI, ratatui | User | |
| D15 | Claude sessions stored with `started_at`, `active_seconds`, `ended_at`, `title` | User | Turn intervals are the underlying data; the integer is derived. The Today timeline shows one row per session, from first to last turn activity ([`session_rows`](src/features/agent/logic.rs)); turn time is shown as active-time detail, and a pause inside a session is inactive and claims nothing. |
| D16 | **Parallel work is split**; the focused window weighs more than a background agent (2 : 1, configurable) | User | §5.4. |
| D17 | No automatic export | User | |
| D18 | **No LLM, no git, no Waybar in V1** | User | V1 descriptions are the user's notes, editable at the weekly confirm. |
| D19 | Rules live in the DB; `lazytrack rules edit` round-trips them as TOML in `$EDITOR` | Proposed | One-key rules from the TUI must persist without rewriting a hand-edited file. A topic name the DB does not know is created on apply and listed as `+ topic <name>` in the confirm diff, so a typo is visible before Enter (amended in 0.3.0, issue #7). Leaving the editor unchanged after an error round discards the edit with a non-zero exit and keeps the text in a draft file. |
| D20 | Approved days are frozen against rule changes | Built (0.3.0) | A day is approved by locking it (`L`, separate from tidying with `T`, which only previews). A lock is a row in `days` ([`migrations/004_days.sql`](migrations/004_days.sql)): the tidied day ([`tidy::logic::tidy`](src/features/tidy/logic.rs)), kept forever, and the start of the raw-text retention clock. Nothing locks a day by itself, not even an empty one; only the user does (`L`, `lazytrack lock`), and gaps left unfilled stay as they are. A day with nothing to lock (no allocations) expires its raw text by age instead, recorded in `expired_open_days` ([`migrations/006_expired_open_days.sql`](migrations/006_expired_open_days.sql)) without a lock. Known limitation: frozen means attribution rebuilds only; a topic merge or rename after the lock still changes what `report` shows for that day, and expiry strips raw text the frozen copy never needed. |
| D21 | One repo, one crate, feature-based modules; name and binary `lazytrack`, optional `lt` alias (ticket 22) | Proposed | Not multi-repo: one binary, one release, one version. See `docs/dev/architecture.md`. |
| D22 | **Manual tracking comes first:** start/switch/stop a topic and start/stop a break from the TUI with one key | User | The tool is usable before any sensor exists. |
| D23 | **Agent work while the user is away is tracked** and shown next to breaks | User | Marked `agent_only` so it can be reviewed and excluded. |
| D24 | **Titles (window and Claude session) are matching input** and are structurally excluded from anything that leaves the machine | User + proposed | §5.5. |
| D25 | Toggl export must work on the **Free plan** quota | User | 30 requests/hour reported; the outbox paces itself. |
| D26 | Build order: TUI with manual tracking → Claude hook → Hyprland watcher → Toggl | User | §11. |
| D27 | **Sensor log contract v1**: one append-only JSONL file per sensor and UTC write day, line shapes `state`/`span`/`point`/`pulse`, redacted in the sensor, ingested incrementally by offset and upserted by line id | User (0.3.0) | The contract is the module doc of [`src/sensorlog/mod.rs`](src/sensorlog/mod.rs); `tests/boundaries.rs` keeps `sensorlog` free of crate code and `watch` limited to `sensorlog`. |
| D28 | **Window rules have kinds** (`app`, `app_title`, `domain`, `workspace`, plus `calendar_title` for meetings) and a **`fallback` flag**: a fallback rule ("Gmail is Mail unless something else claims it") ranks below a context hint and the sandwich | User (0.3.0) | Kinds are [`RuleKind`](src/features/matching/model.rs); the most specific kind wins on one window (`kind_rank` in [`src/features/matching/logic.rs`](src/features/matching/logic.rs)). `fallback` replaces the earlier "generic" flag and is distinct from the Hobby answer (not work). |
| D29 | **One attribution precedence**: override > break > timer > firm meeting > specific rule > hint > fallback rule > sandwich > unsorted focus > tentative meeting. Detected away and a non-work window (Hobby, Blocked) leave no foreground; a long idle also cuts the timer | User (0.3.0) | The table is [`FgSource::rank`](src/features/attribution/model.rs) plus `allocate` for ranks 1–3; §5.4 has the prose. |
| D30 | **Context hint** (`h` modal in the TUI, `lazytrack hint`): a topic plus optional note that claims only fallback and unmatched focus. It ends at the next hint or timer, a break, a long idle, the day cutoff, or by hand | User (0.3.0) | One typing surface: the modal; normal mode never takes free text. End rules: [`hint_spans`](src/features/tracking/logic.rs). The note goes to the blocks the hint claimed. |
| D31 | **Swipe sorting replaces the inbox list**: frequent unsorted apps and web apps become cards, biggest first, answered with one key: **Work** (topic, optionally fallback), **Hobby** (tracked, never exported), **Blocked** (redacted at the sensor and in the DB), or later; every answer is a rule, saved at once, undoable | User (0.3.0) | Answers: [`Answer`](src/features/review/model.rs); card order: [`src/features/review/sort.rs`](src/features/review/sort.rs). The DB scrub for Blocked waits until the user leaves the Sort tab so `u` truly undoes. `sort_answers` keeps the rule id, never the text. Never auto-opens; a banner and `s` lead to it. |
| D32 | **Raw-text retention**: titles, cwd, branch, remote and calendar titles expire `raw_retention_days` after a day is locked, or by age for a day with nothing to lock; app class stays. Standalone sensors delete their own day files after the same cap. Unlocked days with time never expire silently; they get a strong nudge | User (0.3.0) | [`src/features/retention/`](src/features/retention/) and `compose::run_daily`. Details and the FDE caveat: "Retention" in [docs/privacy.md](docs/privacy.md). Days off (`off_days` in [`src/core/config.rs`](src/core/config.rs)) are never nudged. |
| D33 | **Tidy and lock are separate**: tidy (`T`, `lazytrack tidy`) is a deterministic, no-LLM preview (merge, absorb short interruptions, cap rows per topic, 5-minute rounding with totals kept, gap rows with one-key fill) that writes nothing but gap fills; lock (`L`, `lazytrack lock`) approves the day (D20). Nothing locks a day by itself | User (0.3.0) | Algorithm: [`tidy::logic::tidy`](src/features/tidy/logic.rs). Its output holds no raw titles ([`UserText`](src/features/tidy/model.rs)); branch names are kept as notes. Toggl export (0.4.0) reuses the tidied day (D13). |
| D34 | **ICS calendar import**: `lazytrack calendar add <path|url>` once; synced in the background by conditional GET into a private cache, works offline. Firm meetings with a `calendar_title` rule claim time; tentative ones only fill empty time and guess gap fills; locked days are frozen | User (0.3.0) | Parsing is isolated in [`src/features/calendar/ics.rs`](src/features/calendar/ics.rs) (`tests/boundaries.rs` enforces it) on `calcard-next`, see the ledger in [docs/dev/dependencies.md](docs/dev/dependencies.md). The URL never reaches argv or logs ([`fetch.rs`](src/features/calendar/fetch.rs)). Known bug: a meeting across a DST change can split at the wrong local cutoff (ROADMAP 0.4.0). |

---

## 4. Architecture

```
 lazytrack watch (systemd user unit, never opens the DB)
 ├─ Hyprland socket2 ─ focus, title, workspace ─┐
 ├─ Wayland idle, suspend (clock drift) ────────┼─► redact.toml ─► sensors/hyprland/YYYY-MM-DD.jsonl
 └─ pulse every minute ─────────────────────────┘                          │
                                                                           ▼
 every lazytrack run, TUI every minute: ingest + redact again ──► events (SQLite, WAL)
                                                                           ▲
 short-lived writers (append one JSONL line, exit)                         │
 ├─ Claude Code hook   lazytrack event claude ──► spool/claude.jsonl ──────┘
 └─ shell precmd hook  lazytrack event shell  ──► spool/shell.jsonl

 events ─► timeline slices ─► allocations (split) ─► blocks ─► inbox (TUI)
                                                                  │
 Toggl ─► project list ─► topics                   weekly confirm ▼
                                              entries ─► outbox ─► Toggl
```

### Components

| Piece | Required | What it does | Must never |
|---|---|---|---|
| `lazytrack` TUI + CLI | **yes** | Store, match, inbox, approve, export. Works alone as a manual tracker. | Call an LLM during matching |
| `lazytrack watch` | no (on by default; `lazytrack setup watcher`) | Focus, idle, sleep, liveness into its sensor log. | Write unredacted private text; open the DB |
| Claude Code hook | no | Turn start/stop with session id and cwd; session title. | Store prompt text; block Claude (<50 ms, exit 0) |
| Shell precmd hook | no | cwd of the focused terminal, so terminals without Claude still map to a repo. | |
| Tracker (Toggl) | for export only | Pull projects, push entries. | Push without confirmation |
| Waybar module, git descriptions, AW importer, browser extension, LLM descriptions, calendar | no, post-V1 | | |

### How they communicate

- **`lazytrack watch` → sensor log → DB:** the watcher appends redacted lines to `~/.local/share/lazytrack/sensors/hyprland/`, one file per UTC write day, and holds `writer.lock` so only one instance writes. Every DB-opening run reads each file from its stored offset, committing offsets and rows in one write transaction per sensor (two lazytrack processes take turns), and upserts by line id, so a re-read or a line carried into the next day's file is a no-op. Fully read old day files are never opened again (`src/features/sensors/`).
- **Short-lived writers → spool:** one JSON object per line appended to `~/.local/share/lazytrack/spool/<source>.jsonl`, directory mode 0700. No lock and no running `lazytrack` needed, so a hook costs a few milliseconds.
- **Spool → DB:** the reader never truncates. It stores a byte offset per file **in the same transaction** as the events it inserted, keeps an unterminated last line for the next pass, and relies on a unique index on the event columns so a crash cannot duplicate. Files rotate once fully consumed (see `ROTATE_BYTES` in [`src/features/spool/service.rs`](src/features/spool/service.rs)).
- **`lazytrack` ↔ tracker:** HTTPS to Toggl on `lazytrack topics sync` and on confirmed export only.

### Sensor health

- `lazytrack watch` writes a `pulse` line every minute; ingest merges pulses into `sensor_coverage`, so "sensor dead" and "user idle" are distinguishable.
- Sensor lines carry `boot_id`; `events.mono_ts` stays empty for them.
- Suspend is detected from the gap between monotonic and wall-clock time at the one-minute tick and written as a `sleep` span; an open state is closed at the last pulse before a gap, so a suspend does not stretch the last window across the night.
- On Hyprland restart the socket path changes; the watcher rescans `$XDG_RUNTIME_DIR/hypr/` instead of trusting `HYPRLAND_INSTANCE_SIGNATURE`.
- The first-terminal line and `lazytrack doctor` report a dead sensor.

---

## 5. Sensors and attribution

### 5.1 `lazytrack watch` (native, Hyprland)

- **Focus:** socket2 lines `EVENT>>DATA`. `activewindow>>CLASS,TITLE` (split on the first comma), `activewindowv2>>ADDR` to know the focused address, `windowtitlev2>>ADDR,TITLE` filtered to that address (it fires for every window), `workspacev2>>ID,NAME`. One `hyprctl activewindow -j` at start and on reconnect.
- **Idle:** `ext_idle_notifier_v1` v2 `get_input_idle_notification`, which ignores inhibitors, so a playing video is not presence. The `afk` state is back-dated to the last input (see `IDLE_MS` in [`src/watch/idle.rs`](src/watch/idle.rs)).
- **Lock:** not recorded in 0.3.0; hypridle locks after idle, so `afk` covers it.
- **Suspend:** monotonic vs wall-clock drift at each tick ([`src/watch/clock.rs`](src/watch/clock.rs)); no logind.
- **Debounce:** a focus is written only after it held `MIN_DWELL_MS` ([`src/watch/focus.rs`](src/watch/focus.rs)), with the time it started.
- **Web-app domain:** Chromium-family `--app` windows have class `<browser>-<host>__<path>-<Profile>`; the parser turns it into `app = WEBAPP_CLASS` plus `domain = <host>` (no domain when the host is unusual) and drops path and profile before anything else sees them (`normalize_class` in [`src/watch/hypr.rs`](src/watch/hypr.rs)).
- **Normal browser tabs:** title only in V1. The daily browser here is Firefox, so `domain` rules do not apply to normal tabs until an extension exists. Consequences: default private rules are title-based, and the post-V1 extension must cover Firefox.
- **Crates:** `wayland-client`, `wayland-protocols`, own tolerant socket2 parser.

### 5.2 Claude Code hook

`UserPromptSubmit` and `Stop` (plus `SessionStart`, `SessionEnd`, `SubagentStop`) call the plugin wrapper [`claude-plugin/bin/lazytrack-hook`](claude-plugin/bin/lazytrack-hook), which finds the binary and runs `lazytrack event claude`. That appends `{ts, session_id, cwd, kind}`. The hook input contains the prompt; `lazytrack` does not read that field. The wrapper always exits 0, because exit 2 would block the prompt; what it could not do it leaves as a marker for `lazytrack status` (see `HOOK_VERSION` in [`src/features/claude/mod.rs`](src/features/claude/mod.rs) for the version contract).

**Working time, in order of preference**

1. Transcript line `{"type":"system","subtype":"turn_duration","durationMs":N,"timestamp":…}`: Claude's own per-turn working time. Read from the tail of the file at `Stop`.
2. Fallback: `UserPromptSubmit` → `Stop` timestamps from the hook, capped when a `Stop` never arrives.

Claude Code exposes no ready-made "working time" parameter: hooks carry no duration, and the status-line values are wall-clock since start (`total_duration_ms`, idle included) and model API time only (`total_api_duration_ms`).

**Stored**

`agent_turns` (the data everything else uses) and `agent_sessions` (derived; active time = sum of turn durations), keyed by `(agent, session_id)`. Columns: [`migrations/001_initial.sql`](migrations/001_initial.sql).

- `branch` is read by the hook from `HEAD` on disk at each event (`read_branch` in [`src/features/claude/service.rs`](src/features/claude/service.rs)), so each turn keeps the branch it ran on; events from older builds fall back to running git at ingest. Not stored for a private session.
- `title`: last `custom-title` line, else last `ai-title` line, read from the transcript tail only. It is a model summary of the user's prompts, so it is treated like prompt text: used for local matching (§5.5), never exported, never sent to an LLM, and not stored when `cwd` matches a redact rule.
- **The hook prints nothing.** Claude Code adds `UserPromptSubmit` hook stdout to the model's context, so `lazytrack event claude` must be silent on stdout in every code path.
- Transcript format is internal to Claude Code. Missing lines never fail the hook.

### 5.3 Shell precmd hook

One line in the shell rc, added by `lazytrack setup`: on each prompt, append `{ts, cwd, tty/pid}`. Gives terminal windows a cwd without Claude, so `cwd` and `git_remote` rules apply to plain terminal work.

### 5.4 Attribution: the timeline and the split

1. Cut the day into slices at every change (focus, idle, lock, turn start/end).
2. Each slice has **claimants**:
   - the **foreground** topic, only while the user is present (not idle, not locked, not on a break): the manual timer if one is running, else the focused window's topic. Weight 2.
   - each Claude session that is mid-turn: a **background** claimant. Weight 1.
3. Claimants with the same topic merge and keep the highest weight. The slice is divided between the distinct topics in proportion to weight. Shares always sum to the slice's wall-clock length. Weights are two config values; with no foreground claimant the background ones share the slice equally.
4. Results are stored as `allocations(slice_start, slice_end, topic_id, share, agent_only, evidence)`. Blocks and entries are built from allocations.

Implementation choices (code: [`src/features/attribution/logic.rs`](src/features/attribution/logic.rs), inputs gathered in [`src/compose.rs`](src/compose.rs)):
- **Unsorted.** A turn whose session has no topic claims as unsorted, and so does focus no rule matched; neither is dropped or given a made-up topic.
- **Away.** Detected away time takes the foreground away; see Masks in section 7.
- **Overrides last.** Per slice, oldest first: a topic override gives the whole slice to that topic and drops agent time; a timer override (`start --at`, insert) sets the foreground topic and keeps agent time; delete empties it; a break override removes only the foreground, so agent time becomes agent-only; `drop_agent` (the `d` key on an agent-only row) removes only agent time. Leftover seconds go to the foreground topic.
- **Claims per turn, shown per session.** Attribution claims per turn; the Today view groups a session's agent-only blocks into one row ([`session_rows`](src/features/agent/logic.rs)), and `d` on it drops each of those blocks. A session paused while a timer runs on another topic claims only its turn time.
- **Rebuilt, never stale.** Allocations and blocks for today and yesterday are rebuilt after every ingest, and a report or the Today view rebuilds its days before reading. Nothing to run by hand.

Examples:
- Agent works 30 min in repo A while the user is focused on project B → B 20, A 10.
- Two sessions in the same repo plus focus on that repo's editor → 100% to that topic, once.
- User takes a 30 min break while an agent works in repo A → A 30, marked `agent_only`.

**Breaks and away time.** A break is a period where the user is not working: started explicitly (`b` in the TUI, `lazytrack break`) or detected as an idle/lock gap by the watcher. During a break there is no foreground claimant. Agent turns during a break are still tracked to their topic and marked `agent_only`. The day view shows break time and agent-only time side by side, so the user can see "45 min lunch, agent worked 30 of it on A" and keep or drop the agent-only share with one key. Explicit breaks and detected gaps that overlap are merged, the explicit one wins on boundaries. An explicit break that is never ended runs until the next `lazytrack start`/`lazytrack stop` recorded after it; a break recorded later for a past span (`lazytrack break --for`) is cut out of whatever topics it overlaps.

### 5.5 Titles: used for matching, kept from leaving

Window titles and Claude session titles are good matching input (`title_regex` applies to both). Matching runs locally in Rust with no model involved, so using a title for matching exposes it to nothing. The leak paths, and how each is closed:

| Path | Closed by |
|---|---|
| Export to the tracker | Entries carry topic, time and the description shown on the confirm screen. Titles are evidence and are not a field of `Entry`. |
| A future LLM feature | Its payload type has no title field; adding one is a code change, not a config slip. V1 has no LLM call at all. |
| The hook leaking into Claude's context | `lazytrack event claude` writes to the spool and prints nothing (§5.2). |
| A coding agent reading the database | Same-user file permissions cannot stop this. `lazytrack setup claude` adds, without asking, a deny rule for `~/.local/share/lazytrack/**` to Claude Code's settings. |
| Raw text kept forever | A locked day's titles, branches, cwd and git remotes expire after `raw_retention_days` ([`src/core/config.rs`](src/core/config.rs)). What stays is listed in [docs/privacy.md](docs/privacy.md) "Retention". |
| Tests and bug reports | Fixtures are synthetic. `lazytrack doctor` output contains counts, never titles. |

---

## 6. Data model

| Layer | Tables | Mutable? |
|---|---|---|
| Events | `events` · `agent_turns` · `spool_offsets` · `sensor_offsets` · `sensor_coverage` | Append-only, except the private scrub (D9) and closing a sensor state |
| User input | `manual_events` · `notes` · `rules` · `overrides` · `batches` · `topics` · `agent_session_topics` | Edited by the user |
| Derived | `allocations` · `blocks` · `agent_sessions` | Cache, rebuilt for days that are not approved |
| Entries (later) | `entries` · `outbox` | Changed only by re-opening a day |

Columns live in [`migrations/`](migrations/); the layering and open decisions in [docs/tickets/db-layout.md](docs/tickets/db-layout.md).

- **User edits survive reprocessing** because they are stored as time-range overrides and applied last, not as labels on blocks whose boundaries can move.
- **Approved days are frozen.** New rules re-apply to open days only.
- **Day boundary** is a config value fixed before the schema ships (open question 3); events also store their UTC offset.

**Files:** `~/.config/lazytrack/config.toml` (settings), `~/.local/share/lazytrack/lazytrack.db`, `~/.local/share/lazytrack/spool/*.jsonl`, `~/.local/share/lazytrack/sensors/<sensor>/{manifest.json,writer.lock,YYYY-MM-DD.jsonl}`, `~/.local/share/lazytrack/sensors/redact.toml`, `~/.config/systemd/user/lazytrack-watch.service`.

---

## 7. Matching (no LLM)

**Rule kinds and priority, highest first**

Per slice, the foreground claimant is the highest present layer. The order is `FgSource::rank` in [`src/features/attribution/model.rs`](src/features/attribution/model.rs); ranks 1 to 3 live in `allocate`.

| Layer | Example |
|---|---|
| override, explicit break, manual timer | "09:00–10:30 is Acme" |
| firm meeting (with a topic) | a call with no input |
| specific rule: `cwd` / `git_remote`, `app` + `title_regex`, `domain`, `app`, `workspace` | `~/code/acme-*`, Figma with "acme" in the title |
| hint (`lazytrack hint`, `h` in the TUI) | "doing Acme review" |
| fallback rule | Slack, mail |
| sandwich | a short Slack visit between two Acme stretches |
| unsorted focus | nothing above matched |
| tentative meeting (with a topic) | only where no foreground exists at all |

**Masks.** Away and a non-work window (Hobby or Blocked rule) leave no foreground below the firm meeting; agent time inside becomes `agent_only`. A long idle gap also masks the manual timer for its span (see `IDLE_CUTS_TIMER` in [`src/compose.rs`](src/compose.rs)).

Within a layer, the longer pattern wins, then the most recently confirmed rule.

**The hard cases**

- **Chat, email, generic tabs:** short visits (under a threshold) between two stretches of the same topic inherit that topic ("sandwich"). Longer unmatched stretches go to a configurable fallback topic (e.g. "Internal") and are flagged, instead of flooding the inbox.
- **Same app for several clients:** `app` + `title_regex`.
- **Terminals:** shell hook cwd; Claude session cwd.
- **Context hint:** `lazytrack hint <topic>` gives unmatched time a topic until it ends; it never beats a specific rule or the timer.
- **Meetings and away:** a gap with a guess; calendar sensor after V1.

**Learning and upkeep**

- Answering a sort card (Work, Hobby, Blocked, later) creates a rule for the app or web app. Rule scopes offered elsewhere (this app / this app + a word from the title / this repo). No exact-title rules, they overfit.
- Before a rule is saved, the TUI shows how many open blocks would change.
- Rules track hits and last-hit date; unused rules and rules pointing at archived Toggl projects are flagged in the Rules tab.

**Privacy rules** have the same matchers and set `redact` and/or `non_work`. Defaults ship title-based (banking, health, "Private Browsing"). Pressing `p` on a block creates a rule and scrubs matching past events.

---

## 8. Descriptions

V1: the description is the user's notes for that block, followed by the distinct branch notes of that topic and day (roadmap D38; `branch_notes` in [`src/compose.rs`](src/compose.rs)), or empty. It is visible and editable on the weekly confirm screen before it leaves the machine.

Post-V1: commit subjects from git. Post-V1 LLM option: direct API call (not `claude -p`, which would fire our own hook and load project context), allowlisted fields only, `--dry-run` shows the payload, reply restricted to `{block_id: description}`.

---

## 9. Tracker integration

```rust
trait Tracker {
    fn projects(&self) -> Result<Vec<Topic>>;
    fn list(&self, range: DateRange) -> Result<Vec<RemoteEntry>>;   // reconcile
    fn push(&self, entry: &Entry) -> Result<ExternalId>;
    fn update(&self, entry: &Entry) -> Result<()>;
    fn delete(&self, id: &ExternalId) -> Result<()>;
}
```

- **Aggregation:** contiguous allocations of one topic become one entry; small fragments merge until the day has at most N entries per topic. This avoids six-minute fragments in client reports.
- **Sized for the Free plan:** 30 requests/hour reported, no bulk create found. A week of 5 days × ~4 entries plus one project sync and one reconcile fits in one hour. When it does not, the user still confirms once; the outbox sends what the quota allows and the next `lazytrack` run (or the open TUI) sends the rest when the quota resets. Quota is a config value so higher plans go faster.
- **Split time needs concrete start times.** Shares are laid out one after another inside the slice they came from, so entries do not overlap.
- **Idempotent export:** each entry goes through the outbox (`pending → sent → confirmed`). Before retrying after a failure, `list(range)` is fetched once and matched, so a crash between POST and saving the id cannot create a duplicate.
- **Edits made in Toggl after export** win; `lazytrack` shows the difference and does not overwrite.
- **No tracker configured:** topics are typed by hand; export is Markdown/CSV.

---

## 10. TUI and CLI

**Panes:** `Days` │ `Blocks (timeline)` │ `Evidence` + key-hint bar. **Tabs:** Sort · Today · Week · Rules

| Key | Action |
|---|---|
| `s` | start / switch the manual timer (fuzzy topic picker, Enter = last topic) |
| `b` | start / end a break |
| `S` | stop the manual timer |
| `Enter` | accept the suggested topic |
| `a` | assign another topic → offer a rule |
| `p` | mark private → offer a rule, scrub past |
| `m` / `c` | merge / split |
| `d` | delete an interval / drop an agent-only block |
| `n` | note |
| `A` | approve day / week |
| `T` / `L` | tidy a day (preview overlay, writes nothing) / lock it, which approves it and starts the retention clock. Today: today or the nudged oldest unlocked day. Week: `h`/`l` select a day, `T` / `L` act on it, `u` undoes a lock |
| `t` / `b` / `l` | in the tidy overlay, on a gap: fill with a topic / a break / leave it |
| `d` | in the tidy overlay, on a row marked "agent worked": drop the agent time inside the gap |
| `x` | export |

**CLI:** `lazytrack`, `lazytrack start [TOPIC]`, `lazytrack stop`, `lazytrack break`, `lazytrack setup`, `lazytrack doctor`, `lazytrack watch`, `lazytrack event <source>`, `lazytrack note`, `lazytrack status`, `lazytrack report [DAY|WEEK]`, `lazytrack tidy [DAY|WEEK] [--json]`, `lazytrack lock [DAY|WEEK]`, `lazytrack reprocess`, `lazytrack rules edit`, `lazytrack topic rename OLD NEW`, `lazytrack topics sync`, `lazytrack export`.

First terminal of the day prints one line (`lazytrack: yesterday 7h12 sorted, 2 in inbox`, or a sensor warning). It never opens the TUI.

---

## 11. V1 scope and milestones

**In V1:** manual timer and breaks · notes · reports · Claude hook with turns, sessions, titles · rules engine with weighted split · Hyprland watcher · shell hook · TUI inbox · Toggl import/export.
**After V1:** Waybar module, git descriptions, LLM descriptions, calendar sensor, browser extension (Firefox + Chromium), AW importer, other compositors, other agents.

Each phase ends with a tool that is usable by itself. What is left and in which order: [ROADMAP.md](ROADMAP.md).

| Phase | Deliverable | Done when |
|---|---|---|
| **P0 Setup** | Repo, lints, module skeleton, store, CLI skeleton | `cargo fmt`, `clippy` and `test` pass on an empty feature set |
| **P1 TUI with tracking** | Manual timer, breaks, notes, TUI, day/week report | A day is tracked by hand with one key per switch and prints as topic totals |
| **P2 Claude hook** | Spool, hook, turns and sessions, cwd rules, weighted split | Agent work appears in the day without any typing and is split against the manual timer and breaks |
| **P3 Hyprland watcher** | Spike, `lazytrack watch`, idle/lock, window rules, inbox, shell hook | A day with no manual input is mostly sorted; leftovers clear in <60 s |
| **P4 Toggl** | Project sync, aggregation, weekly confirm, outbox | A week lands in Toggl in ~2 min on the Free plan; a killed export creates no duplicates |
| **P5 Setup** | `lazytrack setup`, `lazytrack doctor`, first-terminal line | Fresh machine to tracking with one command |

---

## 12. Sensor research summary (2026-12-01)

| Candidate | Maintained | On Hyprland | Main problem |
|---|---|---|---|
| aw-server-rust | Yes | n/a | Extra daemon on `:5600`; HTTP API we do not control |
| awatcher | Yes (v0.4.0) | Yes, polls 1 s / 4 s | Needs an AW server; open issues for gaps and stale focus; idle obeys inhibitors |
| aw-watcher-window-hyprland | No (2025-06) | Spawns `hyprctl` per poll | Abandoned, no AFK |
| aw-watcher-web | Yes (MV3) | Browser-side | Needs the AW server; one install per profile |
| **Native (chosen)** | Ours | Yes, event-driven | More code to own; Hyprland IPC may drift; Hyprland only |

Native is not simpler to build. It is chosen because it removes installs for the user and gives event-accurate, input-only idle data. awatcher is the fallback if M0 shows the native watcher is not clearly better.

---

## 13. Review outcome (2026-12-01)

An independent review of v0.2 found four blockers; all are addressed above.

| Finding | Change |
|---|---|
| One Toggl entry per block exceeds API quotas; export not idempotent | Aggregated entries, outbox, reconcile (§9) |
| Attribution contradicted the split decision; `blocks.topic_id` could not hold a split | Timeline + allocations (§5.4, §6) |
| Spool truncation could lose or duplicate events | Watcher writes the DB directly; offset-tracked spool (§4) |
| Private titles sat on disk before filtering; domain rules do not work in Firefox tabs; titles are prompt content | Filter in the sensor, scrub, title-based defaults, titles local-only (§5, §7) |
| Matching under-specified | Priority table, sandwich inheritance, fallback topic, shell hook (§7) |
| Edits lost on reprocess | Time-range overrides, frozen approved days (§6) |

Kept against the review's advice: Claude session titles stay in V1, because the user asked for them. They are local-only.

---

## 14. Open questions

1. **Agent-only time at export:** exported by default and removable with one key, or held back until confirmed? (Current: shown flagged, exported unless dropped.)
2. **Toggl:** are tasks, tags or the billable flag in use?
3. **Day boundary:** Decided: see `DEFAULT_DAY_CUTOFF` in src/core/time.rs.
4. **Granularity:** Decided: rounding unit and minimum entry length are config keys, see `DEFAULT_ROUND_MINUTES` and `DEFAULT_MIN_MINUTES` in src/core/config.rs. Reports round per day by largest remainder (day total to the nearest unit, then units to topics), so the day never drifts more than half a unit from wall-clock. Rounding is applied only when rendering, never stored. One entry per topic per day.
5. **Event retention:** keep events forever, or compact after N days?
6. **Project:** open source from the start, licence, AUR and/or `cargo install`?

**To verify in the P3 spike (hook items in P2):** live socket2 formats and title escaping; `hyprland_lock_notifier_v1` availability; `--app` class format; whether `Stop` fires on interrupt and whether `turn_duration` is written before the `Stop` hook runs (still open: ticket 08 matches each `turn_duration` to its turn by timestamp from any later tail, so either answer works; local transcripts confirm the `turn_duration` keys `durationMs` (number) and `timestamp` (RFC 3339) and the `ai-title` key `aiTitle`; `custom-title`/`customTitle` is assumed, no sample yet); Toggl bulk-create and overlapping-entry behaviour.

---

## 15. References

- Hyprland IPC — https://github.com/hyprwm/hyprland-wiki/blob/main/content/ipc/_index.md
- ext-idle-notify-v1 — https://wayland.app/protocols/ext-idle-notify-v1
- Claude Code hooks — https://code.claude.com/docs/en/hooks
- Toggl API limits — https://support.toggl.com/api-webhook-limits
- Toggl time entries — https://engineering.toggl.com/docs/track/api/time_entries/
- awatcher — https://github.com/2e3s/awatcher
