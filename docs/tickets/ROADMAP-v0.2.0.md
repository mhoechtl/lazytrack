# Roadmap: v0.2.0 (first public, installable release)

This page tells a workflow agent how to build v0.2.0 from start to finish without asking questions. Ticket files hold the scope. This page holds the order, the branch plan, the gotchas found in the code, and the decision log.

Read [CLAUDE.md](../../CLAUDE.md), [workflow.md](../dev/workflow.md), [version-control.md](../dev/version-control.md), [toolchain.md](../dev/toolchain.md), [README.md](README.md) and [db-layout.md](db-layout.md) before starting.

## 1. Goal and definition of done

**Goal:** a stranger installs lazytrack with two copy-paste commands from the README, and their Claude Code sessions are tracked with no further step. The schema they get is the one later features build on.

**In scope:** 22, 23, 29, 24, 26, 27, 25, 28, 30.
**Out of scope:** 11–21 (P3–P5, P6) and 31.

v0.2.0 is done when every box below is ticked. Each check is run and its output is shown in the final report.

- [x] All nine tickets are ticked in [README.md](README.md) and their branches are merged into `release-v0.2.0`.
- [x] `mise run check` is green on the tip of `release-v0.2.0`. It includes the plugin/Cargo version check (29) and the shell tests (29, 30).
- [x] `cargo build --release` produces a binary named `lazytrack`. `lazytrack --version` prints the name and `0.2.0`. No binary named `lt` is built.
- [x] A fresh DB has exactly one row in `schema_migrations`. A pre-release DB is refused with one line and its `.db` and `.db-wal` bytes are unchanged (compare `sha256sum` before and after; the read-only open may touch `-shm`, the WAL index).
- [x] **Simulated clean account** (scratch `HOME`, all `XDG_*` dirs in scratch, `PATH=/usr/bin:/bin`): `install.sh` run against a local fake release dir installs `~/.local/bin/lazytrack`. A checksum mismatch aborts with one line. A re-run upgrades in place and leaves DB and config untouched.
- [x] **Hook records a session:** with the same minimal `PATH`, recorded `SessionStart`, `UserPromptSubmit` and `Stop` inputs piped through `claude-plugin/bin/lazytrack-hook` make `lazytrack status` show a Claude event. A marker string placed in the prompt is found nowhere in the spool or the DB (`grep -r`).
- [x] **Real Claude Code** (if the `claude` CLI works headless): `XDG_DATA_HOME=<scratch> XDG_STATE_HOME=<scratch> claude -p "say ok" --plugin-dir ./claude-plugin` records a session that `lazytrack --db <scratch db> status` shows. If it cannot run, say why in the report and rely on the check above.
- [x] `docs/privacy.md` exists. A reviewer can trace each claim to code. README and `lazytrack --help` link to it.
- [x] README has the three-part install section from ticket 30, including the Claude hook part.
- [x] `Cargo.toml`, the plugin manifest and `.claude-plugin/marketplace.json` say `0.2.0`. The last commit on `release-v0.2.0` is `chore(release): v0.2.0`. `main` is fast-forwarded to it locally. No tag exists and nothing is pushed.
- [x] The owner's real DB: a backup exists, a v0.2.0 copy exists and was verified, and the original `.db` and `.db-wal` files have the same `sha256sum` as before the workflow started (`-shm` excluded: any read-only open may rewrite the WAL index).
- [x] The Fable full-branch review is done and every finding is fixed or recorded as deferred in the decision log.

**Owner checks after push** (cannot be done before a tag exists, listed in the final report): the release workflow builds both targets, `curl … | sh` on a real clean account works, `/plugin marketplace add` and `/plugin install` work from GitHub.

## 2. Order

Rule of thumb: rename first (every later diff uses the new name), schema second (every feature after it touches tables), hook third (24 reuses its binary lookup), privacy doc after every feature whose data it describes, release last.

| # | Ticket | Size | Depends on | Branch | Key risks |
|---|---|---|---|---|---|
| 0 | Setup (below) | S | – | `release-v0.2.0` | `main` lacks tickets 02–10 |
| 1 | [22 Rename binary](22-rename-binary.md) | S | – | `ticket-22-rename-binary` | alias asked in `install.sh` (D3); test helpers hard-code the old binary name |
| 2 | [23 Initial schema](23-agent-tables.md) | L | 10 (done) | `ticket-23-agent-tables` | owner's real DB; drain of the real spool during checks; WAL holds most data |
| 3 | [29 Hook hardening](29-hook-hardening.md) | M | 08, 22 | `ticket-29-hook-hardening` | exit code 2 blocks the user's prompt; clap rejects unknown flags |
| 4 | [24 /track command](24-track-command.md) | S | 08, 22 (+29 in practice) | `ticket-24-track-command` | slash command argument substitution is a shell injection path |
| 5 | [26 Rename topic](26-rename-topic.md) | S | 03 (done) | `ticket-26-rename-topic` | merge must move every topic reference; case-only rename hits the unique index |
| 6 | [27 Inline notes](27-inline-notes.md) | S | 05 (done) | `ticket-27-inline-notes` | note owner must match the report exactly |
| 7 | [25 Start at / insert](25-start-at-insert.md) | M | 06 (done) | `ticket-25-start-at-insert` | undo today covers overrides only; `parse_clock` silently wraps to yesterday |
| 8 | [28 Privacy doc](28-privacy-doc.md) | S | 08 | `ticket-28-privacy-doc` | must not describe unbuilt sources as built; must cover 24 and 29 |
| 9 | [30 Release](30-release.md) | M | 22, 23, 28, 29 | `ticket-30-release` | aarch64 build of bundled SQLite; clean-account check needs a pushed tag |
| 10 | Final review and release prep | M | all | `review-v0.2.0-fixes` | – |

### Dependency check

Every "Depends on" was checked against the in-scope set. Conflicts with excluded tickets:

- **22 → 20.** Ticket 22 moves the optional `lt` alias into `lazytrack setup` (ticket 20, excluded). Resolution (owner): the alias is one y/n question in `install.sh`, default yes. See D3.
- **28 → 12, 17, 21.** The ticket says "update when 12, 17, 21 land". None land in v0.2.0. Resolution: the doc covers only what v0.2.0 builds. Watcher, Toggl and usage counters get one line each: "not built in this version". See D4.
- **28 and the owner decision on the agent cleanup step (31, excluded).** db-layout.md says the privacy doc states that topics, clients and notes may go to an LLM during agent cleanup. That step ships with 31. Resolution: 28 documents what 24 already sends (see ticket 28 section) and leaves the cleanup step for 31. See D4.
- **23 and the guard items "decided by the review".** Raw text expiry needs `days` (ticket 15) and the read-only authorizer needs an agent-serving connection (ticket 31). Both are excluded. Resolution: 23 builds the source registry and the TEXT-column classification test; expiry and the authorizer are deferred. See D5.
- **24 → 29 (not listed).** `/track` runs the binary from Claude Code's environment, which has the same `PATH` problem ticket 29 solves. Resolution: 24 goes after 29 and reuses its lookup. See D6.
- **30 → 23, 28, 29.** All in scope and before 30. No conflict.
- **25, 26, 27** depend only on done tickets. They go after 23 because 23 moves timer events and notes into new tables and renames topic columns.

## 3. Step 0: setup

`main` is at `4133798`. Tickets 02–10 and their fixes (34 commits) exist only on `ticket-02-core`. A release branch cut from today's `main` would lack the whole app. Tickets 21–31, `db-layout.md`, this roadmap and the edit to `README.md` are not committed yet.

1. On `ticket-02-core`: add a line to the v0.2.0 section of [README.md](README.md) saying the release also includes 24–27 and that the order lives in this roadmap. Commit the ticket files 21–31, `db-layout.md`, `README.md` and this roadmap as `docs(tickets): add v0.2.0 tickets and roadmap`. Never stage `docs/plans/`.
2. `git switch main && git merge --ff-only ticket-02-core`. This is local and reversible. See D2.
3. `git switch -c release-v0.2.0`.
4. Record the `sha256sum` of every file in `~/.local/share/lazytrack/` in the decision log (read only).
5. Run `mise run check` and `mise run graph`. Both must pass before ticket 22.

## 4. Tickets

Each section gives the goal, the decisions that apply, where acceptance lives, and gotchas found in the code. Line numbers are from `ticket-02-core` at `e6dca3a`; they shift as tickets land, so search for the named item.

**Safety rule for every ticket:** never run a dev binary against the owner's data. Every manual run sets `HOME`, `XDG_DATA_HOME`, `XDG_CONFIG_HOME` and `XDG_STATE_HOME` to a scratch dir. Every non-`event` command drains the spool dir it finds and rotates drained files (`src/main.rs:33-67`, spool dir from `XDG_DATA_HOME` in `src/features/spool/service.rs:25-32`). `--db` alone does not protect the real spool.

### 4.1 Ticket 22: rename binary

**Goal:** the binary is `lazytrack`. See [22-rename-binary.md](22-rename-binary.md).
**Decisions:** `lt` alias asked by `install.sh` (D3); the symlink logic is built and tested in 30.
**Acceptance:** the ticket's Acceptance section, plus `--help`/`--version` show `lazytrack`.

Gotchas:
- `Cargo.toml:9-11`: the `[[bin]]` name is `lt`. The package name is already `lazytrack`.
- `src/cli.rs:8`: clap `name = "lt"`.
- Test helpers use `env!("CARGO_BIN_EXE_lt")`: `tests/cli.rs:14,152`, `tests/spool.rs:16,41`, `tests/claude.rs:15`, `tests/attribution.rs:15`. `tests/cli.rs:27` asserts stdout starts with `lt `.
- User-facing text: the `lt:` prefix on stderr lines in `src/main.rs:37-63`; error messages that name commands in `src/features/tracking/model.rs:105-119`; doc comments in `src/features/claude/cmd.rs:1,16` and `src/features/matching/cmd.rs`.
- Plugin: every hook in `claude-plugin/hooks/hooks.json` calls `lt event claude`; the description in `claude-plugin/.claude-plugin/plugin.json:3` names `lt`. Ticket 29 replaces the hook command; here only rename it.
- Docs: `README.md` (9 hits), `lazy-track-design.md` (35 hits), `docs/dev/*.md` (one each), tickets 11–21. Temp dir prefixes like `lt-test-` are cosmetic; rename only if cheap.

### 4.2 Ticket 23: initial schema

**Goal:** one `001_initial.sql` with generic agent tables and every adopted review item. See [23-agent-tables.md](23-agent-tables.md).
**Decisions:** all eight items under "Review outcome → Adopted" in [db-layout.md](db-layout.md#review-outcome-fable-2026-12-03); the "Decided by the review" guard items as limited by D5; owner decision that notes are agent-readable user text. Use the full review (kept outside the repo, §5 "Schema changes") as the baseline SQL wherever it does not conflict with the adopted items. Where it adds things beyond the adopted list (topics `project` → `name`, dropping the unused tracker columns, `batch_id` on overrides, `created_at` on `manual_events`, `UNIQUE(agent, session_id, start_ts)` on turns, nullable `cwd`), decide in the plan via the mediator and log it.
**Acceptance:** the ticket's Acceptance section, plus the TEXT-column classification test passes.

Plan it in phases, each ending green: (1) migration and runner guards, (2) tracking store on `manual_events` and `notes`, (3) `features/agent` plus the thin `claude` adapter, (4) source registry and classification test, (5) the one-off copy of the owner's DB.

Gotchas:
- **Runner guards must run before anything writes.** `open` creates the file and forces mode 0600 (`src/core/db.rs:107-121`). `finish` sets `journal_mode=WAL` before `migrate` (`src/core/db.rs:140-148`). A refused DB must be checked before both, or "left unchanged" fails. `migrate` today applies only versions above the current max and ignores newer DBs (`src/core/db.rs:152-183`).
- **The hook opens the DB read-only** for redact rules (`src/compose.rs:69-77`, `src/core/db.rs:126-133`). After 23 it must not fail loudly on a pre-release DB; a `None` there is fine because the drain redacts again.
- **Timer and notes in `data_json`:** `src/features/tracking/store.rs:57-77` (topic id inside JSON, no FK), `:125-132` (note text). `INSERT OR IGNORE` plus the dedup index (`migrations/001_events.sql:13`) silently merges two equal notes in the same millisecond; decide the dedup rule for the new tables.
- **Topic column:** reads use `project` and `tracker IS NULL` in `src/features/tracking/store.rs:22-53`; tests insert `topics(project)` in `src/compose.rs:304`, `src/features/review/store.rs:122`, `src/features/claude/service.rs:494`, `src/features/matching/service.rs:178`.
- **Agent tables:** single-row `claude_ingest` at `src/features/claude/store.rs:165-176`; the scrub deletes events at `:85` (why AUTOINCREMENT matters); evidence string built at `src/features/attribution/logic.rs:173`.
- **Source registry:** today any lowercase name passes `valid_source` (`src/features/spool/logic.rs:30-37`) and is stored by the drain.
- **Architecture doc:** the repo shape in [architecture.md](../dev/architecture.md) lists `features/claude/`. Update it in the same commit. Shrink [db-layout.md](db-layout.md) to the flow and open decisions, as its header says.
- **The owner's real DB** (`~/.local/share/lazytrack/`, path from `default_path` in `src/core/db.rs:86-93`). Most data sits in `lazytrack.db-wal`, not in `lazytrack.db`. Rules:
  1. Back up first: `cp -p` the `.db`, `.db-wal` and `.db-shm` together into a new dir `~/.local/share/lazytrack/backup-pre-v0.2.0/`. Do not open the originals with any SQLite tool: closing the last connection checkpoints the WAL and changes the files.
  2. Work only on copies. Build the old binary from `main` in a `git worktree` and run it on a copy; run the new binary on the new DB. Both with scratch `XDG_*` dirs.
  3. Write the new DB to `~/.local/share/lazytrack/lazytrack-v0.2.0.db`. Copy topics, timer events, notes, overrides, rules and manual session picks as the ticket says. Keep the SQL script in `docs/plans/`.
  4. Verify: `report` output in md for every day with data, and the Today view of the last active day, are identical between old binary on the copy and new binary on the new DB.
  5. Never delete, move or overwrite the original files. Swapping the new DB into place and installing the new binary are owner steps, listed in the final report.
  6. Check the original files' `sha256sum` against step 0.4.

### 4.3 Ticket 29: Claude hook works out of the box

**Goal:** after binary and plugin install, sessions are recorded; when not, the user sees it once. See [29-hook-hardening.md](29-hook-hardening.md).
**Decisions:** D6 (24 reuses the lookup), D7 (hook exit code).
**Acceptance:** the ticket's Acceptance section.

Gotchas:
- **Exit code 2 blocks the user.** For `UserPromptSubmit`, Claude Code treats exit code 2 as "block this prompt". clap exits with code 2 on a usage error. Today `|| true` in `claude-plugin/hooks/hooks.json:8` hides that. A wrapper that `exec`s the binary loses that protection: a newer plugin passing a flag an older binary does not know would block every prompt. The wrapper must always exit 0, and the `event` subcommand (`src/cli.rs:57-61`) must accept unknown trailing arguments. Verify the exit-code semantics in the current Claude Code hook docs (ask a `claude-code-guide` subagent).
- **Notice field:** hook stdout on `SessionStart` is added to Claude's context. The user-visible message is a JSON output field. The ticket says to check which; the same subagent can answer.
- **Hook version must be stored** for `lazytrack status` to say "update". That adds a field to the spool line built in `src/features/claude/cmd.rs:50-66`. Keep the field allowlist strict; 28 must list it.
- **Status today shows only the timer** (`src/features/tracking/cmd.rs:47-66`). Status already drains the spool first (`src/main.rs:33-67`), so the last Claude event time is fresh.
- **Hot path test:** the read-only open has a short busy timeout (`READ_ONLY_BUSY_TIMEOUT` in `src/core/db.rs`). Time a cold start with a missing DB and a locked DB as the ticket says.
- **Manifest version:** `claude-plugin/.claude-plugin/plugin.json` has no `version` field yet. Add it and the check task in `mise.toml`, next to the existing `rust-version` task.
- **Unknown sources are dropped** (ticket 23, D18): `lazytrack event <unknown>` writes nothing, prints one stderr line and exits 0. A newer plugin sending a source an older binary does not register loses those events, so the hook-version check must cover a newer plugin against an older binary.
- No `shellcheck` on this machine. If the plan wants it, pin it via mise (toolchain.md) and log the decision; otherwise keep the wrapper small and test it from `cargo test`.

### 4.4 Ticket 24: `/track` slash command

**Goal:** start, stop, break or note from inside Claude Code at almost zero token cost. See [24-track-command.md](24-track-command.md).
**Decisions:** D6.
**Acceptance:** the ticket's Acceptance section, especially the `foo; rm -rf ~` case.

Gotchas:
- **Argument substitution is textual.** A command file's `!` shell line has `$ARGUMENTS` pasted into the shell string before the shell parses it. That is exactly the injection the ticket forbids. Check the current Claude Code docs for a way to pass arguments as data (subagent `claude-code-guide`). If none exists, a small POSIX script in `claude-plugin/bin/` that receives the arguments in a way the shell never parses is the likely route. Decide with the mediator if unclear; log it.
- **Binary lookup:** reuse ticket 29's lookup order; do not call a bare `lazytrack`.
- **Topic words:** `start` joins its words (`src/cli.rs:19-23`, `src/main.rs:72-74`), so `/track start Lazytrack dev Issue 52` works if each word arrives as an argument or the whole string arrives as one.
- **Allowed subcommands** `start`, `stop`, `status`, `break`, `note` all exist (`src/cli.rs:20-44`). The allowlist check belongs in the script, not in the prompt text.
- Every call runs a full drain and attribution rebuild (`src/main.rs:33-67`). Check the latency is acceptable for a slash command.

### 4.5 Ticket 26: rename a topic

**Goal:** rename or merge a topic once, and it is right everywhere. See [26-rename-topic.md](26-rename-topic.md).
**Decisions:** whatever 23 decided for the topic column name and topic id stability (AUTOINCREMENT, archive not delete).
**Acceptance:** the ticket's Acceptance section.

Gotchas:
- **Merge must move every reference.** After 23: `manual_events`, `overrides`, `rules`, `agent_sessions`, `agent_session_topics`. `allocations` and `blocks` are a cache: clear or rebuild them, do not patch them. Reports rebuild only the days they show (`src/main.rs:89-91`) and the startup refresh covers open days only.
- **Case-only rename** (`acme` → `Acme`) matches itself in the case-insensitive unique index (`migrations/002_topics.sql:10`, or its 23 successor). Exclude the topic's own id when looking for a merge target.
- **CLI with spaces:** topics may contain spaces, so `topic rename OLD NEW` needs quoted arguments. Say so in `--help`.
- **TUI key:** the picker sends every `Char` key to its text input (`src/features/tracking/view.rs:335`, and the picker handler near `:420`). The rename key must be a modifier or function key.

### 4.6 Ticket 27: notes inline in Today

**Goal:** Today rows show their notes, dimmed and truncated. See [27-inline-notes.md](27-inline-notes.md).
**Decisions:** none beyond the ticket.
**Acceptance:** the ticket's Acceptance section.

Gotchas:
- **Reuse the report's owner rule.** The densest-covering-block logic lives inside the report builder (`src/features/report/logic.rs:72-84`). Extract it into a shared pure function; do not copy it.
- Today rows and report blocks may not be the same objects. Check that a note lands on exactly one Today row, also when two blocks overlap.
- Truncate by display width, not by bytes or chars, so wide characters do not push columns.

### 4.7 Ticket 25: start at a past time, insert a past entry

**Goal:** fix "I forgot to start" with one command or one key. See [25-start-at-insert.md](25-start-at-insert.md).
**Decisions:** whatever 23 decided on `batch_id` and `manual_events.created_at`.
**Acceptance:** the ticket's Acceptance section.

Gotchas:
- **`parse_clock` never returns the future.** It moves a later time back 24 hours (`src/features/tracking/logic.rs:193-204`). `--at 23:00` at 10:30 means yesterday 23:00, not an error. The ticket wants "future" rejected and "before the previous day start" rejected; both need an explicit check, with the day start taken from the config cutoff.
- **Undo** deletes the newest `batches` id from `overrides` and `manual_events` (`delete_batch` in `src/features/review/store.rs`, D13). `start --at` writes a timer start and an override: give both the same `batch_id` so one `u` undoes both.
- **Key `i`** is free in Normal mode (`src/features/tracking/view.rs:271-299`).
- Reuse the existing time-range edit path from ticket 06 for "new range wins"; do not write a second overlap algorithm.

### 4.8 Ticket 28: privacy doc

**Goal:** a user checks in two minutes what each source reads, stores and sends. See [28-privacy-doc.md](28-privacy-doc.md).
**Decisions:** D4; owner decision that topics, clients and notes may reach an LLM in the agent step (documented with 31, not now).
**Acceptance:** the ticket's Acceptance section.

Gotchas:
- **Hook fields:** the stored spool line is built in `src/features/claude/cmd.rs:50-66` (plus the hook version from 29). The input allowlist is `HookInput` in `src/features/claude/model.rs:42-49`. Link these; do not copy the field list.
- **Transcript tail:** `read_tail` in `src/features/claude/service.rs` reads only the end of the transcript for turn timing and the title.
- **Git remote is stored raw** (`git_remote`, `src/features/claude/service.rs:59-71`). An HTTPS remote can carry a user name or token. The doc must say so, or the code must strip userinfo first. Decide via the mediator; a fix is a separate `fix(claude):` commit inside this ticket's branch.
- **`/track` (24):** its output, which includes topic names and times, enters the agent's context, and so reaches the model. Note text typed after `/track note` is sent by the user anyway. Both belong in the doc.
- **Marker files (29)** under `XDG_STATE_HOME` and the **spool files** under `XDG_DATA_HOME` hold data on disk until drained. Say where and how to delete.
- **`--help` link:** installed users have no repo checkout. Link the GitHub URL of `docs/privacy.md`, not a relative path.

### 4.9 Ticket 30: release

**Goal:** two README commands take a stranger to tracked Claude sessions. See [30-release.md](30-release.md).
**Decisions:** D8 (version bump happens in release prep, after the final review).
**Acceptance:** the ticket's Acceptance section. The clean-account check is simulated before push (section 1) and repeated by the owner after push.

Gotchas:
- **README is stale:** `README.md:21` says rules are not built; `README.md:27,35` say build from source and name `~/.cargo/bin`.
- **aarch64 with bundled SQLite** (`rusqlite` `bundled` in `Cargo.toml`) needs a C cross compiler. Native GitHub arm64 runners avoid that. Decide musl vs glibc in the plan and record the build tool in [dependencies.md](../dev/dependencies.md).
- **Toolchain pin:** the release job must use the same mise setup as `.github/workflows/check.yml:11-13`, so the pinned Rust is used. If cargo-dist is chosen, pin it in `mise.toml`.
- **install.sh and the release URL:** serve it from `releases/latest/download/`. The owner is in `git remote get-url origin`. Test with a local fake release dir, as the ticket says.
- **Marketplace:** the marketplace name must be `lazytrack` for `/plugin install lazytrack@lazytrack` to work.
- Do not bump the version in this ticket. Release prep does it after the final review (D8).

## 5. The per-ticket loop

The workflow agent runs this loop for each ticket in the order of section 2. Every subagent prompt that explores code includes: "graphify-out/graph.json exists. Run `graphify query`, `explain` or `path` before reading source files."

**(a) Plan.** Create `ticket-NN-<slug>` from the tip of `release-v0.2.0`. Use `superpowers:writing-plans` to write `docs/plans/NN-<slug>.md`. Use `superpowers:brainstorming` first only if the ticket leaves a product question open. The plan starts with a line `Status: draft`. It cites this roadmap's section for the ticket and resolves every gotcha listed there. Never commit `docs/plans/`.

**(b) Plan review.** A separate reviewer subagent (model opus) reads the ticket, this roadmap section and the plan. It checks: scope matches the ticket, every gotcha is handled, the one rule and the second rule hold, the tests worth keeping are planned, nothing from a later ticket is pulled in. Revise the plan. Repeat once if the reviewer found a blocking issue. Set `Status: reviewed`.

**(c) Build.** Set `Status: implementing`. Build test-first per [workflow.md](../dev/workflow.md), with `superpowers:subagent-driven-development` (implementer subagents, model opus) or `superpowers:executing-plans`. Commit in small Conventional Commits. The pre-commit hook runs `mise run check`; never bypass it.

**(d) Review and finish.**
1. A code review subagent (model opus) reviews `git diff release-v0.2.0...HEAD` against the ticket, the plan and [code-rules.md](../dev/code-rules.md). Fix every real finding with a test where it makes sense. Use `superpowers:receiving-code-review`.
2. Run `superpowers:verification-before-completion`: `mise run check` green and each acceptance check run with its output shown.
3. Prune per [workflow.md](../dev/workflow.md). Commit `test: prune NN`. Run `cargo test` and note tests removed and remaining.
4. Tick the ticket in [README.md](README.md). Fix any doc the change made stale. Commit `docs(tickets): mark ticket NN done`.
5. Run `graphify update .`.
6. `git switch release-v0.2.0 && git merge --ff-only ticket-NN-<slug>`. If it is not a fast-forward, rebase the ticket branch onto `release-v0.2.0` (local only), rerun `mise run check`, then merge.
7. Set the plan to `Status: done`.

**(e) Next ticket.**

## 6. End of branch

1. **Fable full-branch review.** A subagent with model `fable` reviews `git diff main...release-v0.2.0` as a whole. Brief: correctness; the one rule; the second rule (no raw activity in any export, LLM path or doc example); migration safety and the pre-release guard; hook exit codes and the hot path; installer security (checksum, no `sudo`, failure modes of `curl | sh`); docs that restate code; leftover `lt` references. It returns findings ranked by severity with file:line.
2. **Fix loop.** Create `review-v0.2.0-fixes` from `release-v0.2.0`. For each finding: fix test-first, or record "deferred" with a reason in the decision log (only for low severity, after the mediator agrees). Then the same (d) steps: code review subagent (opus), `mise run check`, `graphify update .`, fast-forward into `release-v0.2.0`.
3. **Release prep** per ticket 30 and [version-control.md](../dev/version-control.md), on `release-v0.2.0`:
   1. Bump `version` in `Cargo.toml` and the plugin manifest (and marketplace entry if it carries one) to `0.2.0`.
   2. `mise run check`.
   3. Commit `chore(release): v0.2.0`.
   4. Rerun the definition-of-done checks from section 1 and capture their output.
   5. `git switch main && git merge --ff-only release-v0.2.0` (local).
   6. **Stop.** Do not tag. Do not push. Write the final report.

## 7. Decision protocol

- Never ask the user a question and never wait for an answer.
- When unsure, consult a mediator: a subagent with model `fable` and effort `medium`. Give it the question, the options with their costs, the relevant ticket and roadmap text, CLAUDE.md's two rules, and any code citations. Ask for one choice and a one-paragraph reason.
- Follow the mediator's choice. Append it to the decision log below: id, date, ticket, question, options, choice, reason, who decided (mediator or roadmap). Commit the log change with the ticket's next commit.
- Prefer the option that adds no step for the user (the one rule) and keeps raw activity local (the second rule).

**Never do, never stop for: skip and hand off.**
- Never run `git push`, `git tag`, create a PR or a repo, or any `gh` or network action that writes to GitHub. Not even at the end.
- Never delete, move, overwrite or rewrite files in `~/.local/share/lazytrack/` other than creating the backup dir and the new `lazytrack-v0.2.0.db`.
- Any step that needs one of these, a human, a real clean account, a GUI, or a pushed release is skipped. Log it in the handoff list and keep going with the next local step.

The workflow runs local development to the end without interruption, then writes the handoff report (see the init prompt).

## 8. Deferred: open decisions outside v0.2.0

From [db-layout.md](db-layout.md) "Still open":

- **Which evidence an agent may see to match topics** (app class, domain, repo name, cwd basename, agent name). Belongs to ticket 31. Not decided in v0.2.0.
- **Agent writing to a tracker via MCP** and the `lazytrack export --ack <uid> <external_id>` proposal. Needs `entries` and `outbox` (18, 19). Not decided in v0.2.0.

Also deferred by D5: raw text expiry after day approval (needs 15) and the read-only allowlist authorizer (needs 31).

## 9. Decision log

Entries D1–D9 were made while writing this roadmap. The workflow agent appends D10 onward.

| Id | Date | Ticket | Question | Choice | Reason | By |
|---|---|---|---|---|---|---|
| D1 | 2026-12-03 | all | Order of the nine tickets | 22 → 23 → 29 → 24 → 26 → 27 → 25 → 28 → 30 | Rename first, schema before table users, hook before `/track`, privacy doc after the features it describes, release last | roadmap |
| D2 | 2026-12-03 | 0 | `main` lacks tickets 02–10 | Fast-forward local `main` to `ticket-02-core` in step 0, then cut `release-v0.2.0` | Those tickets are done; version-control.md merges ticket branches into `main`; the final review then covers only v0.2.0 work. Reversible: `git branch -f main 4133798` | roadmap |
| D3 | 2026-12-03 | 22 | `lt` alias needs ticket 20 | One y/n question in `install.sh`, default yes, `/dev/tty`, skip if a foreign `lt` exists | Owner wants the alias in v0.2.0; one defaulted question at install costs no later step | owner |
| D4 | 2026-12-03 | 28 | Unbuilt sources and the agent cleanup step | Document only what v0.2.0 builds; one "not built yet" line for watcher, Toggl, usage; cleanup step documented with 31 | Docs follow code; nothing to trace to yet | roadmap |
| D5 | 2026-12-03 | 23 | Which guard items from the review land now | Source registry and TEXT-column classification test in 23; raw text expiry and the authorizer deferred | Expiry needs `days` (15); the authorizer needs an agent connection (31) | roadmap |
| D6 | 2026-12-03 | 24 | `/track` has the same `PATH` problem as the hook | Run 24 after 29 and reuse its binary lookup | One lookup, one place to fix | roadmap |
| D7 | 2026-12-03 | 29 | Wrapper exit code | Wrapper always exits 0; `event` accepts unknown trailing arguments | Exit code 2 from clap would block the user's prompt | roadmap |
| D8 | 2026-12-03 | 30 | When to bump to 0.2.0 | In release prep after the Fable review, not inside ticket 30 | The release commit must be the reviewed state | roadmap |
| D9 | 2026-12-03 | branching | Ticket branches merge into `main` per version-control.md | Merge them into `release-v0.2.0` with fast-forward; `release-v0.2.0` goes to `main` after the final review. version-control.md stays unchanged | One release branch is reviewed as a whole; fast-forward keeps history linear and avoids merge commits that are not Conventional Commits | roadmap |
| D10 | 2026-12-03 | 0 | Resume point and real DB baseline | Started at step 0. sha256 of `~/.local/share/lazytrack/`: `lazytrack.db` 89a2318c…8362, `lazytrack.db-shm` f9260d20…faae, `lazytrack.db-wal` 0d620e3e…b3a2. Backup copied to `backup-pre-v0.2.0/` at step 0 (identical hashes) | Baseline for the final unchanged-originals check; the installed `lt` hook may still touch `-shm`/`-wal` outside this workflow | workflow |
| D11 | 2026-12-03 | 23 | `topics.project` column name | Options: rename to `name` / keep `project`. Chosen: rename to `name` | Squash is the free moment; with `topic_links` (17) `project` would mean the tracker's project. 26 uses `topics.name` | mediator |
| D12 | 2026-12-03 | 23 | Unused `tracker`, `workspace_id`, `external_id`; unique key | Options: drop / keep; key with or without client. Chosen: drop all three; `UNIQUE (lower(name))` without client | No v0.2.0 code writes them; 17 replaces them with `topic_links`. 26 merge detection is name-only; an index swap later needs no copy | mediator |
| D13 | 2026-12-03 | 23 | Undo batch key | Options: `batch_id` now / keep `created_at` ms / defer. Chosen: `batches(id AUTOINCREMENT, created_at_ts)`, `overrides.batch_id NOT NULL`, nullable `manual_events.batch_id` | NOT NULL later costs a table copy; one allocator spans tables for 25 (timer + overrides) and 15 (rules, nullable `rules.batch_id`). Undo = delete `MAX(batches.id)` rows everywhere in one tx | mediator |
| D14 | 2026-12-03 | 23 | `created_at` on `manual_events` | Options: add NOT NULL now / wait for 25. Chosen: add now, owner copy fills from `ts` | NOT NULL fact of every row; later backfill would invent values. Audit only, never the undo key | mediator |
| D15 | 2026-12-03 | 23 | `UNIQUE(agent, session_id, start_ts)` on turns | Options: add / plain index. Chosen: plain index | Turns are replaced per session in one call; the constraint could only abort ingest on an unverified hook/transcript collision. Addable later as an index | mediator |
| D16 | 2026-12-03 | 23 | `cwd` nullability; cwd/branch on turns | Options: nullable vs `''` sentinel; keep vs drop on turns. Chosen: `agent_sessions.cwd` nullable; drop `cwd`, `branch` from `agent_turns` | NOT NULL→nullable is a copy later; turn copies duplicate raw text with no extra information (rule 2). Read via the session join | mediator |
| D17 | 2026-12-03 | 23 | `notes.origin` column from the review | Options: keep with default `user` / drop. Chosen: drop | No v0.2.0 code reads it; agent-authored notes arrive with 31 as an additive nullable column | driver (plan review) |
| D18 | 2026-12-03 | 23 | Spool files of unknown sources and a typo'd `event <source>` | Options: (a) status names the spool dir; (b) drain deletes unregistered files after the rotation grace; (c) `event <unknown>` prints one stderr line, exits 0; (d) leave as is. Chosen: (b) + (c) | (b) is the only option with no user step and removes possibly raw third-party text from disk; the status line becomes transient. (c) makes a typo findable at no cost; the line names only the source, never payload | mediator |
| D19 | 2026-12-03 | 29 | How the plugin tells the binary its hook version | Options: `--hook-version` flag / env var `LAZYTRACK_HOOK_VERSION`. Chosen: env var; flag dropped | An older binary rejects an unknown flag with a usage error and records nothing; it ignores an unknown env var, so the event is still recorded | driver (code review) |
| D20 | 2026-12-03 | 24 | `/track` arguments as data, and the permission rule for its `!` block | Options: `$ARGUMENTS` in a shell string / model runs the script via Bash / quoted heredoc into `claude-plugin/bin/lazytrack-track`. Chosen: quoted heredoc in a fenced `!` block with `allowed-tools: Bash("${CLAUDE_PLUGIN_ROOT}"/bin/lazytrack-track:*)` | Claude Code has no data channel for arguments; a quoted heredoc is never expanded and costs no model tokens. Whether the allow rule matches a heredoc command needs a live run (manual step). Fallback A (no `allowed-tools`) is rule-1-suspect; fallback B is the model running the script. Known limit: a second line the user types that equals the heredoc delimiter ends the data and the rest runs as their own shell (tested); single-line input never runs anything | driver (plan review) |
| D21 | 2026-12-03 | 26 | Typing a merged-away topic name again | Options: (a) start the merge target; (b) reactivate the archived topic; (c) ask each time. Chosen: (a), via `topics.merged_into` (always the final target, repointed on merge) | A merge says OLD and NEW are the same thing. (b) silently undoes the merge when muscle memory types OLD, which adds a step and something to remember (rule 1); (c) adds a step on every slip. One notice line, no prompt. Accepted for v0.2.0: OLD can no longer become its own topic again | mediator |
| D22 | 2026-12-03 | 25 | How `start --at` backdates, and what "future" means for `HH:MM` | Options: start event at `at` / start event at now plus a `Topic` override over `[at, now]`; wrap like `parse_clock` / reject. Chosen: event at now plus override, one batch; a clock time later than now is yesterday only before the day cutoff, else rejected | A start event at `at` loses to any later start of another topic. Known seam: Today shows the override row and the timer row separately, `status` counts from the start event | driver (plan review) |
| D23 | 2026-12-03 | 28 | Git remote with userinfo stored raw in `agent_sessions.git_remote` | Options: document only / strip userinfo at capture. Chosen: strip in `git_remote` for `scheme://` URLs; scp form kept | A credential in clear is something the user must know and fix (rule 1); about ten lines, no setting; matching unchanged because `normalize_remote` already drops userinfo | mediator |
| D24 | 2026-12-03 | 30 | Release targets and build tool | Options: glibc / musl; cargo-dist / plain matrix. Chosen: musl, plain matrix on native x86_64 and arm64 runners, `musl-gcc` for bundled SQLite | glibc from ubuntu-24.04 needs glibc 2.39 and breaks on older distros (a stranger's extra step); native arm runner needs no cross C compiler; cargo-dist brings its own installer while ours carries the D3 alias question and one-line checksum abort | driver |
| D25 | 2026-12-03 | review H1 | `start --at` and TUI insert erased agent time in their range (a `Topic` override clears agent claimants) | Options: name `timer` / `backdate` / `fg`; insert keeps `Topic` / insert uses the new action. Chosen: new `timer` override action (sets the foreground, keeps agent time), used by both `start --at` and insert | `timer` names the effect: the range counts as if the timer had run there. Insert has the same intent (fill time the timer missed); silently dropping auto-captured agent time is a thing the user must remember. Explicit replace stays via reassign, drop-agent and delete. `action` is open TEXT, so no migration | mediator |
| D26 | 2026-12-03 | review M3 | Undo of a `start --at` batch after the timer moved on deleted the start event and lost the hours since | Options: (a) delete only the override, keep the start event; (b) refuse with a message. Chosen: (a), also for insert's timer switch | (b) leaves the user stuck with another route to find (rule 1). (a) needs no prompt and loses no tracked work | mediator |
| D27 | 2026-12-03 | review M1 | How to close the D22 seam (two Today rows, `status` "since now") | Options: join all touching same-topic rows / join only at the running timer's start event. Chosen: join only at that seam (`review::join_at`), for Today, TUI edits and `status` | Joining every touching row would hide a TUI cut. After `stop` the two rows show again; totals are unaffected | driver |
| D28 | 2026-12-03 | review M4 | Topic merge has no undo, and `u` after a merge pops an older edit | Options: say so in both prompts now / redesign merge as read-time `COALESCE(merged_into, id)` so it can be undone. Chosen: prompts say "cannot be undone" now; the redesign is deferred to a later ticket | No added step; the redesign touches every topic read and is too large for the end of the branch | mediator |
| D29 | 2026-12-03 | review L3 | DST ambiguity in `parse_start_at` on a switch night | Deferred | Two nights a year, already documented on the function; any fix adds a prompt or a rule to remember | mediator |
| D30 | 2026-12-03 | review L5 | Topic uniqueness uses SQLite's ASCII-only `lower()`, Rust lowercases Unicode | Deferred | Rare non-ASCII case collisions only; a fix needs a schema or collation change | mediator |
| D31 | 2026-12-03 | review L8 | Release actions pinned by tag, not commit SHA; no check that the tag commit is on `main` | Deferred (the build job now installs only rust) | SHAs cannot be looked up offline and a guessed SHA is worse than a tag; the `main` check is optional hardening with no user impact | mediator |
| D32 | 2026-12-03 | review L10 | `/lazytrack:track start` cannot backdate: `--at` becomes part of the topic name | Deferred to a later ticket | Optional feature. The follow-up must note that the swallowed flag silently creates a wrong topic such as "beta --at 9:30" today | mediator |
| D33 | 2026-12-03 | review | Final review done | Outcomes: H1 fixed (D25); M1 fixed (D27); M2 fixed; M3 fixed (D26); M4 prompts fixed, redesign deferred (D28); M5 fixed (fail closed, privacy.md); M6 fixed; L1 fixed; L2 fixed; L3 deferred (D29); L4 fixed (DoD checks exclude `-shm`); L5 deferred (D30); L6 fixed (directory refused; `--proto '=https'` not added, `LAZYTRACK_BASE_URL` takes `file://`); L7 fixed; L8 build job fixed, rest deferred (D31); L9 fixed (privacy.md SQL kept: the user needs it to delete); L10 deferred (D32); L11 fixed. Code review (opus): `stop` and TUI end-at now see the backdated start; the seam joins only after a `timer` override; TUI edit uses `parse_past`; design doc names the `timer` action. Kept: hook fails closed on any read error of an existing DB (privacy over cwd/title), undo keeps the start after any later timer event | Commits on `review-v0.2.0-fixes` | driver |
| D34 | 2026-12-03 | D32 | `/lazytrack:track start` now backdates: one `--at <time>` pair is lifted from any position and passed before `--`; a missing, repeated or `-`-prefixed value prints usage | Fixed (D32 closed) | Same flag as the CLI, no new syntax to learn; other `-` words stay topic text | mediator |
| D35 | 2026-12-03 | D30 | Topic names fold ASCII-only in Rust, matching SQLite `lower()` | Fixed (D30 closed): `fold_name` in `src/core/mod.rs` and `eq_ignore_ascii_case` replace `to_lowercase` at every topic match | No schema change or migration; `Übung` and `übung` are two topics, `Acme` and `acme` stay one | agent |
| D36 | 2026-12-03 | D31 | Release hardening done | Fixed: every action in `.github/workflows/` pinned to the commit SHA its tag pointed to (looked up with `git ls-remote`, tag kept as comment); the release `check` job fails unless the tagged commit is an ancestor of `origin/main`, and `build` needs it | Dependabot `github-actions` already bumps the pins; push `main` before the tag | driver |
| D37 | 2026-12-05 | install methods | Several copies (installer `~/.local/bin`, `cargo install`, a future package in `/usr/bin`) run the wrong one silently; how to update and tell about new versions | Options: (a) a `ureq`+rustls client; (b) shell out to `curl`. Self-update: (a) reimplement download, checksum, swap in Rust; (b) run the released `install.sh`. Chosen: `curl` (already needed by `install.sh`, no HTTP or TLS crate), and `lazytrack update` runs the released `install.sh`, so checksum and atomic `mv` live in one place. Only a binary at `install.sh`'s destination replaces itself; cargo and `/usr/bin` copies get their own one command. Notice: cache-only, refreshed in the background at most once a day (stamp mtime), shown once per TUI launch and once a day on a terminal for CLI commands; never in `event` or `report --format csv`; `LAZYTRACK_NO_UPDATE_CHECK=1` turns it off. `install.sh` names other copies; `status` names the running binary and a different one the hook ran | No new step: nothing is asked; the only network use is one GET with a generic User-Agent, documented in docs/privacy.md. Code: `src/features/update/` | agent |
| D38 | 2026-12-05 | owner | Repo → topic in one key; branch → note; branch read at event time | Chosen: (1) an unsorted session with an `origin` remote shows the repo name as a suggested topic; Enter in the agent lane reuses or creates it and saves the `git_remote` rule (same path as `r`); nothing is created without the key. (2) The note is derived on read from `agent_turns.branch`, never stored as note rows: a ticket key (`DEFAULT_NOTE_REGEX` in `src/features/matching/logic.rs`), else the whole branch, none for trunk branches; a rule's optional `note_regex` overrides it. Notes show on the topic's Today row and join the report description after typed notes. (3) The hook reads `HEAD` from disk (no subprocess, worktree `.git` files followed) and spools `branch`; each turn keeps its own branch. Schema: `001_initial.sql` edited in place (`agent_turns.branch`, `rules.note_regex`), amending D16: a turn's branch can now differ from its session's | Repo sorting becomes one key instead of typing a name; descriptions fill themselves from work already done. Deriving on read means a `note_regex` edit or a re-sort fixes past days with no rewrite. A per-rule override needs a stored column, so the schema change could not be avoided; a v0.2.0 DB made before it must be regenerated | agent |
| D39 | 2026-12-06 | owner | Releases needed a manual version bump in two files and a hand-pushed tag | Chosen: release-please (`release.yml`, `release-please-config.json`). Over release-plz: it bumps `plugin.json` through `extra-files`. Over semantic-release: no Node toolchain and no bypass key pushing to `main`. Token: the workflow's `GITHUB_TOKEN`, no PAT, GitHub App or ruleset bypass (ruleset 28444819 keeps no bypass actors). A PR opened with `GITHUB_TOKEN` starts no workflow, so `release.yml` starts `check` on the release PR by `workflow_dispatch`, the one event that token may trigger; a PAT was rejected as a personal credential that expires, an App as setup for one repo. Before 1.0 `feat` and breaking both bump MINOR (`bump-minor-pre-major`), replacing the old "feature → PATCH" rule. The release is a draft (with `force-tag-creation`) until both binaries, `install.sh` and `SHA256SUMS` are attached, so `releases/latest` never serves a release without files. `docs/releases/vX.Y.Z.md` stays an optional override of the generated notes. First release: manifest `0.1.0` (main before v0.2.0) and `bootstrap-sha` = that commit; the branch's `feat`/`feat!` commits compute 0.2.0, so no `release-as` override; PR #1 is merged with a merge commit so those commits reach `main`. Supersedes D36's tag-on-main and tag-matches-Cargo checks: release-please tags only the merged release PR on `main` with the version it wrote | Releasing is one merge: no version to pick, no file to edit, no tag to push | agent |

## Context: Fable DB review

Full review of the data model: `docs/plans/fable-db-review.md` (git-ignored, local only). Its adopted items are summarized in [db-layout.md](db-layout.md); read the full review before planning ticket 23 and before the end-of-branch review.

## 10. Init prompt

Paste this into a fresh Claude Code session started in the repo root.

```text
You run the lazytrack v0.2.0 release workflow unattended, from where it stands now to the end. Do not ask me anything. Do not stop for questions.

Source of truth: docs/tickets/ROADMAP-v0.2.0.md. Read it in full first, then CLAUDE.md, docs/dev/workflow.md, docs/dev/version-control.md, docs/dev/toolchain.md, docs/tickets/README.md and docs/tickets/db-layout.md. Follow the roadmap's order (section 2), step 0 (section 3), per-ticket gotchas (section 4), the per-ticket loop (section 5), the end-of-branch steps (section 6) and the decision protocol (section 7) exactly.

Models:
- Planner, plan reviewer, implementers and per-ticket code reviewers: model opus.
- Final full-branch review: model fable.
- Mediator for any decision you are unsure about: model fable, effort medium.
Every subagent prompt that explores code must say: "graphify-out/graph.json exists. Run graphify query, explain or path before reading source files."

Resume first. Before doing anything, find where the workflow stands:
1. git status, git branch --list 'release-v0.2.0' 'ticket-*' 'review-v0.2.0-fixes', git log --oneline -15 on each existing branch.
2. If release-v0.2.0 does not exist, start at step 0.
3. Otherwise, on release-v0.2.0, read the ticks in docs/tickets/README.md. A ticket is done only if it is ticked there AND its branch is merged (git branch --merged release-v0.2.0). The first ticket in roadmap order that is not done is the current ticket.
4. For the current ticket, read the "Status:" line of docs/plans/NN-<slug>.md if it exists (draft, reviewed, implementing, done) and resume at the matching loop step. No plan file means step (a). A ticket branch with commits but no plan means: write the plan from the ticket and the existing commits, review it, then continue.
5. Uncommitted changes belong to the current ticket. Inspect them and run the tests before continuing. Never discard them, never git reset --hard, never git checkout -- on them.
6. If all nine tickets are done: check the decision log for "final review done" and whether review-v0.2.0-fixes is merged and whether a "chore(release): v0.2.0" commit exists, and resume at the matching end-of-branch step.
Log the resume point in the decision log.

Hard rules:
- Never commit docs/plans/ or .superpowers/. They are git-ignored; keep it that way.
- Every commit is a Conventional Commit and passes mise run check through the pre-commit hook. Never use --no-verify.
- Never run a dev binary with the real HOME or XDG dirs. Set HOME, XDG_DATA_HOME, XDG_CONFIG_HOME and XDG_STATE_HOME to a scratch dir for every manual run. --db alone does not protect the real spool.
- The owner's DB in ~/.local/share/lazytrack/ is read only for you, except: creating the backup dir and writing lazytrack-v0.2.0.db, as roadmap section 4.2 describes. Back up before anything else. Never open the original files with a SQLite tool. Never delete, move or overwrite them.
- Run graphify update . after each ticket.

When mise run check fails:
1. Read the failure and fix the cause.
2. If the same failure survives three attempts, use superpowers:systematic-debugging.
3. If it still fails, ask the mediator with the failure output and the options, then apply the smallest fix it picks.
4. Never disable, weaken or silence a lint, never add #[allow] beyond the conventions in docs/dev/toolchain.md, never #[ignore] or delete a failing test to get green, never edit mise.toml tasks to skip a step. Deleting tests is allowed only in the prune step, by the rules in docs/dev/workflow.md.
5. If the mediator concludes a polish ticket (24, 25, 26, 27) is blocked, leave its branch unmerged, log it as deferred, and continue. Tickets 22, 23, 29, 28 and 30 cannot be deferred: keep working them through the mediator.

Decisions: when unsure, ask the mediator as roadmap section 7 says, follow its choice, and append a row to the decision log in the roadmap (id, date, ticket, question, choice, reason, by). Commit log changes with the ticket's next commit.

Never push, tag, open a PR, or write to GitHub in any way, and never change the original files in ~/.local/share/lazytrack/. Skip every step that needs those, a human, a GUI or a pushed release; add it to the handoff list and continue. The run ends after release prep step 6 in roadmap section 6: release commit made locally, no tag, no push.

Final report (print it, and also append it to the roadmap under "## 11. Final report" in the release commit or, if stopped early, in the current branch's next commit):
- Where you stopped and why.
- Per ticket: status, branch, key commits (short hashes), tests removed in prune and tests remaining.
- Definition-of-done checklist from roadmap section 1, each item with pass/fail and the command output that proves it.
- Fable review: findings, how each was fixed, what was deferred and why.
- Decision log entries added in this run, one line each.
- Owner's real DB: backup path, new DB path, verification result, sha256 of the originals before and after.
- Exact commands left for the owner, in order: review, git tag v0.2.0, git push of main and the tag, the post-push checks from roadmap section 1, and the steps to swap in the new DB and install the new binary.
- Anything left open or deferred.
```

## 11. Final report

Run ended after release prep (section 6, step 3.6): release commit made locally, `main` fast-forwarded, no tag, nothing pushed.

**Tickets** (all merged into `release-v0.2.0` by fast-forward):

| Ticket | Branch | Key commits | Prune |
|---|---|---|---|
| 22 | `ticket-22-rename-binary` | 0c93397, f10a072, f66103c | 0 removed |
| 23 | `ticket-23-agent-tables` | 750ef6f, 50bd041, 26c55fb, 0c1b0fe, 6b21846, cf63c1a | 2 removed |
| 29 | `ticket-29-hook-hardening` | c97101c, 0cc996b, 2682ddb, cfbb8d7, ad6ae65, e9a81ff | 1 removed |
| 24 | `ticket-24-track-command` | ca7e0e4, 806a3a5, 0b24d72 | 0 removed |
| 26 | `ticket-26-rename-topic`, `ticket-26-merged-into` | b0de9d8, 3036d12, 85733fb, df69471, 6d8adf3, ba7d529 | 0 removed |
| 27 | `ticket-27-inline-notes` | 4ff9d2e, c86efaf, 2fd5398, b5cac78, 99afad4 | 0 removed |
| 25 | `ticket-25-start-at-insert` | 2671daf, 2c954c9, 0119d44, bdb7515, d4e2372 | 2 removed |
| 28 | `ticket-28-privacy-doc` | a9f839d, 17da3a9, edabed6 | 0 removed |
| 30 | `ticket-30-release` | eee2d4a, 18b468d, 21b07b0, 1d5e1dd, 22f9bc5, d78b509 | 0 removed |
| review | `review-v0.2.0-fixes` | d49fb07 … 02d3f0e (15 commits) | – |

249 tests pass on the tip.

**Definition of done:** all boxes in section 1 ticked. Evidence from the release-prep run (scratch `HOME` and `XDG_*`, `PATH=/usr/bin:/bin`):
- `lazytrack --version` prints `lazytrack 0.2.0`; `target/release/` holds `lazytrack`, no `lt`.
- Fresh DB: `schema_migrations` = `1|1:initial`. Backup copy of the pre-release DB: refused with one line, exit 1; `.db` and `-wal` sha256 OK (`-shm` excluded, D33/L4).
- `install.sh` against a local fake release dir: installs `~/.local/bin/lazytrack`; re-run keeps DB and config sha256 OK; checksum mismatch prints one line and exits 1.
- Hook: SessionStart, UserPromptSubmit and Stop through `claude-plugin/bin/lazytrack-hook` exit 0; `status` shows `last Claude event …`; the prompt marker is nowhere under the scratch home.
- Real Claude Code: run once during ticket 30 with scratch `XDG_DATA_HOME`/`XDG_STATE_HOME` and `LAZYTRACK_BIN`; printed `ok`, spool appeared only in scratch. The status time matched the earlier hook check in the same scratch dir, so the run is weak proof; the owner repeats it after install.
- Owner DB: originals still match D10; backup and `lazytrack-v0.2.0.db` exist; the new DB's day reports match the old binary's.

**Fable review:** H1, M1–M3, M5, M6 and L1, L2, L4, L6, L7, L9, L11 fixed; M4 prompts fixed, redesign deferred (D28); L3, L5, L8 (SHA pins), L10 deferred (D29–D32). See D33.

**Decisions added in this run:** D10–D33.

**Owner DB:** backup `~/.local/share/lazytrack/backup-pre-v0.2.0/`; new DB `~/.local/share/lazytrack/lazytrack-v0.2.0.db`; originals unchanged (sha256 equal to D10 before and after).

**Left for the owner:** review, tag, push, post-push checks (section 1 "Owner checks after push"), DB swap, binary and plugin install, the TUI checks in a real terminal, the live `/lazytrack:track` permission check (D20).

