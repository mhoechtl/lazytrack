# Target DB layout (all planned tickets)

Planning summary for ticket 23, which squashes everything into one initial migration for v0.2.0. Once 23 lands, the migration file is the source of truth and this page shrinks to the flow and the open decisions.

## Flow

```
sources                   guard                 raw (local only)         derived (rebuilt)          approved           out
CLI / TUI  ─────────────────────────────────▶  events, overrides  ─┐
Agent hooks ─▶ spool ─▶  field allowlist  ─▶  events, agent_turns ─┼─▶ allocations ─▶ blocks ─▶ entries ─▶ outbox ─▶ tracker API
Window watcher ───────▶  redact rules     ─▶  events (focus)     ─┘    agent_sessions                        └─▶ CSV / Markdown / agent
Shell hook ─▶ spool ──▶  redact rules     ─▶  events (cwd)
                                    rules, topics, agent_session_topics (user edits, survive rebuilds)
```

- **Raw** is append-only except the private scrub. **Derived** is rebuilt for days that are not approved. **Entries** change only when a day is re-opened.
- The guard sits before the first DB write. Redacted rows keep duration and rule id, never text.
- Anything an LLM or agent sees is built from **entries/blocks + topics + notes** only, never from raw `events.data_json` or titles (CLAUDE.md second rule).

## Tables

| Layer | Table | From | Key columns | Notes |
|---|---|---|---|---|
| meta | `schema_migrations` | 02 | version, name | |
| raw | `events` | 02 | ts (UTC ms), utc_offset, mono_ts, boot_id, duration, source, kind, data_json, redacted | dedup index `(source, ts, kind, data_json)`. Sources: `cli`, `claude`, `hyprland`, `shell`, heartbeat. |
| raw | `spool_offsets` | 07 | file, inode, offset | |
| raw | `agent_turns` | 08 → 23 | agent, session_id, cwd, branch, start, end, utc_offset, source(`transcript`/`hook`) | |
| derived | `agent_sessions` | 08/09 → 23 | (agent, session_id), cwd, branch, git_remote, started_at, ended_at, active_seconds, title, topic_id, rule_id, redact_rule_id | title is raw activity: never exported |
| state | `agent_ingest` | 08 → 23 | agent, last_event_id | one row per agent |
| user | `agent_session_topics` | 09 → 23 | (agent, session_id), topic_id, created_at | manual picks |
| user | `topics` | 03/17 | tracker, workspace_id, external_id, client, project, active | local topics have `tracker IS NULL`; unique local name, case-insensitive |
| user | `rules` | 09/14 | kind, pattern, topic_id, redact, non_work, priority, created_at, confirmed_at, last_hit, hits | AUTOINCREMENT ids. Kinds now: `cwd`, `git_remote`, `title_regex`. 14 adds `app`, `domain`, `workspace`. |
| user | `overrides` | 06/10 | start_ts/offset, end_ts/offset, action(`topic`/`break`/`delete`/`drop_agent`), topic_id, created_at | `created_at` = undo batch key |
| derived | `allocations` | 10 | day, slice_start, slice_end, utc_offset, topic_id, share_seconds, agent_only, evidence | evidence: `timer`, `override`, `agent:<agent>:<session_id>` |
| derived | `blocks` | 10 | day, start_ts, end_ts, utc_offset, topic_id, share_seconds, agent_only | design §6 also lists rule_id, confidence, description, state: not built yet |
| raw | focus intervals | 12 | in `events` (`source='hyprland'`, `kind='focus'`, duration) | class/title/domain in `data_json`, or rule id only when redacted |
| raw | detected breaks | 13 | in `events` or own table: undecided | |
| user | day approval | 15 | `approved_at` per day: no table named yet | |
| approved | `entries` | 18 | day, start, duration, topic_id, description, billable, tags, approved_at | |
| out | `outbox` | 19 | entry_id, state(`pending`/`sending`/`confirmed`/`failed`/`conflict`), external_id, attempts, last_error, updated_at | |
| out | `api_calls` | 17 | ts | request budget |
| meta | `usage_counts` | 21 | (week, version, event), count | WITHOUT ROWID, opt-in |

## Review outcome (Fable, 2026-12-03)

Adopted for ticket 23's initial migration:

1. **Only tables v0.2.0 code uses.** `days`, `entries`, `outbox`, `topic_links`, `api_calls`, proposals and `usage_counts` come later as additive migrations.
2. **No `CHECK (x IN …)` on open sets** (`agent`, `rules.kind`, `overrides.action`). SQLite cannot alter a CHECK, so a new value would mean a table copy (as `007_attribution.sql` already did). Validate in Rust enums instead.
3. **Timer events and notes leave `events.data_json`** for `manual_events` (topic_id with a real FK) and `notes`. Notes are user text that agents may see; `data_json` holds raw activity that they must not.
4. **`events.id` AUTOINCREMENT.** Ingest reads `id > last_event_id` and the scrub deletes rows, so a reused rowid would be skipped (inferred from code, not reproduced).
5. **Dedup on a hash column**, not on `data_json` (the index copies every title). Add a `stream` column (e.g. session id) instead of `json_extract` lookups.
6. **`allocations` and `blocks` are a disposable cache for every day.** `days` + `entries` (later) are the only permanent record, and `days` freezes the day window, since it is computed from the config cutoff and the current offset.
7. **STRICT tables, unit-suffixed names** (`_ts` UTC ms, `_ms`, `_s`).
8. **Refuse a DB newer than the binary** (`migrate` currently lets an old binary run on it).

Decided by the review:

- **Guard:** no separate raw file (it does not stop a same-user agent). Instead: a source registry at spool drain (unknown sources rejected), a test that classifies every TEXT column as safe/raw, raw text expiring after a day is approved, and a read-only allowlist authorizer on the connection that serves agents.
- **Agent surface:** versioned JSON from `lazytrack day --json`; write-back via `lazytrack propose`. No SQL view.
- **Topics:** local only now; `topic_links` with a task/issue ref arrives with ticket 17 (Harvest needs a task, Jira logs on issues).
- **Proposals:** own tables, not a draft flag on `entries`. Entries exist only for approved days.
- **Day approval:** a `days` table. Detected breaks stay in `events`; user answers are overrides.
- **Multi-machine:** nothing in the schema; the tracker is the merge point.

Owner decisions (2026-12-03):

- **Notes are agent-readable** user text and may become entry descriptions. That is why they leave `events.data_json`, which holds raw activity.
- **Two-stage cleanup.** lazytrack does a deterministic first pass (rules, weighted split, merging). An agent then does a second pass: merging, descriptions, and matching unsorted or local topics to tracker projects, which matters most in the first weeks. The agent is optional. The weighted split stays in lazytrack.
- **Agents get exports, never the DB.** A slash command fetches a day or week as JSON, CSV or Markdown and writes back a proposal (ticket 31).
- Sending topics, client names and notes to an LLM during that agent step is allowed and is stated in the privacy doc (ticket 28).

Still open:

- **Which evidence an agent may see to match topics.** Candidates: app class, web-app domain, repo name, cwd basename, agent name. Never: window titles, URLs, prompts, session titles.
- **Agent writing to a tracker via MCP** bypasses the outbox. Proposal: stable entry `uid`, agent acks with `lazytrack export --ack <uid> <external_id>`.

Full review kept outside the repo.
