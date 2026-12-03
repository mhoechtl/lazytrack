# 23 Initial schema: generic agent tables, one migration · L

**Goal:** v0.2.0 ships one clean initial schema that later features build on, not a pile of dev migrations. Adding Codex or another coding agent later is a new adapter, not a schema change. Name things after what they are (agent work), not after one vendor.

**Design refs:** docs/dev/architecture.md (adapters), design §6, ticket 08, 10, [db-layout.md](db-layout.md).

## Scope

- **Squash** `migrations/001`–`008` into one `001_initial.sql` that creates the reviewed target layout from [db-layout.md](db-layout.md). The dev migrations are deleted, not kept as history: no public user has them.
- Rename `claude_turns` → `agent_turns`, `claude_sessions` → `agent_sessions`, `claude_session_topics` → `agent_session_topics`, `claude_ingest` → `agent_ingest`.
- New column `agent TEXT NOT NULL`, validated by an `Agent` enum in Rust (no SQL CHECK on open sets; see db-layout.md review outcome).
- Apply every "adopted" item from the review outcome in [db-layout.md](db-layout.md): `manual_events` and `notes` tables, `events.id` AUTOINCREMENT, hash dedup and `stream` column, STRICT tables, unit-suffixed names, refusing a newer DB.
- Session key becomes `(agent, session_id)` in sessions and session_topics; `agent_ingest` has one row per agent.
- `allocations.evidence` uses `agent:<agent>:<session_id>`.
- Code: generic `features/agent` (turns, sessions, rule matching, lane) plus a thin `claude` adapter (hook input parsing, transcript tail). Spool name and `events.source` stay `claude`: they name the raw source.
- Only tables v0.2.0 code uses. Later features add tables in additive migrations.
- **Dev DB guard:** on open, a DB whose `schema_migrations` has a version above 1 or a name other than `initial` is a pre-release DB. `lazytrack` refuses to touch it, prints one line naming the file, and says to move it aside. No migration code for it.
- Manual one-off for the developer's own DB (not shipped): back it up, then a throwaway SQL script copies topics, events, overrides, rules and manual session picks into a fresh v0.2.0 DB. Kept in `docs/plans/`, never committed.

## Out of scope

Any second adapter. Upgrading pre-release DBs automatically.

## Acceptance

- A fresh DB has exactly one row in `schema_migrations`.
- After the one-off copy, the developer's real data shows the same Today view, attribution and reports as before.
- A pre-release DB is refused with a one-line message and left unchanged.

## Tests worth keeping after prune

- Fresh open creates the full layout. Same session id under two agents stays two sessions. Pre-release DB is refused untouched.

**Depends on:** 10.
