# DB layout: flow and open decisions

The schema is [`migrations/001_initial.sql`](../../migrations/001_initial.sql) (ticket 23); it is the source of truth for tables and columns. This page keeps the flow and the decisions that are still open.

## Flow

```
sources                   guard                 raw (local only)         derived (rebuilt)          approved           out
CLI / TUI  ──────────────────────────────▶  manual_events, notes, overrides ─┐
Agent hooks ─▶ spool ─▶  field allowlist  ─▶  events, agent_turns ─┼─▶ allocations ─▶ blocks ─▶ entries ─▶ outbox ─▶ tracker API
Window watcher ───────▶  redact rules     ─▶  events (focus)     ─┘    agent_sessions                        └─▶ CSV / Markdown / agent
Shell hook ─▶ spool ──▶  redact rules     ─▶  events (cwd)
                                    rules, topics, batches, agent_session_topics (user edits, survive rebuilds)
```

- **Raw** is append-only except the private scrub. **Derived** is rebuilt for days that are not approved. **Entries** change only when a day is re-opened.
- The guard sits before the first DB write. Redacted rows keep duration and rule id, never text.
- Anything an LLM or agent sees is built from **entries/blocks + topics + notes** only, never from raw `events.data_json` or titles (CLAUDE.md second rule).

## Decisions behind the schema

Review outcome (Fable, 2026-12-03) and planning decisions D11–D17 in the [roadmap decision log](ROADMAP-v0.2.0.md#9-decision-log). Summary of the why:

- Only tables v0.2.0 code uses; later features add tables in additive migrations.
- No `CHECK (x IN …)` on open sets: SQLite cannot alter a CHECK. Rust enums validate.
- User input (`manual_events`, `notes`) is kept out of `events.data_json`, which holds raw activity agents must never read.
- `allocations` and `blocks` are a cache for every day; `days` + `entries` (later) will be the permanent record.
- A pre-release or newer database is refused before anything is written.
- Guard: source registry at spool drain and a test classifying every TEXT column (D5). Raw text expiry and an allowlist authorizer are deferred.
- Agents get exports (`lazytrack day --json`, ticket 31), never the DB. Topics are local; `topic_links` comes with ticket 17. Proposals get their own tables; day approval a `days` table.

Owner decisions (2026-12-03): notes are agent-readable user text; two-stage cleanup (deterministic first, optional agent second); sending topics, clients and notes to an LLM in the agent step is allowed and documented (ticket 28).

Still open:

- **Which evidence an agent may see to match topics.** Candidates: app class, web-app domain, repo name, cwd basename, agent name. Never: window titles, URLs, prompts, session titles.
- **Agent writing to a tracker via MCP** bypasses the outbox. Proposal: stable entry `uid`, agent acks with `lazytrack export --ack <uid> <external_id>`.

