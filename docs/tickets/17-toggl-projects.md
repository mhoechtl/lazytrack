# 17 Tracker trait and Toggl project sync · M

**Goal:** topics are the user's real Toggl projects, imported with one command, behind an interface other trackers can implement later.

**Design refs:** D12, D25, principle 7, §9.

## Scope

- Feature `export`. The `Tracker` trait from design §9 (`projects`, `list`, `push`, `update`, `delete`) in `tracker.rs`; Toggl is the only implementation, in `trackers/toggl.rs`. No code outside that file mentions Toggl (see `docs/dev/architecture.md`, adapters).
- Auth: API token in a 0600 file under `~/.config/lazytrack/` (std only). A keyring crate is added only if the user asks for it; never in `config.toml`, never logged.
- `lazytrack topics sync`: pull workspaces, clients, projects into `topic_links` (adds the table; see the review outcome in [db-layout.md](db-layout.md)), each linked to a local topic named `client/project`. Archived projects become `active = false`; rules pointing at them are flagged (ticket 14's Rules tab).
- Linking existing local topics (created by hand since ticket 03) to Toggl projects: exact-name matches link automatically; the rest are offered one by one with a guess, one key each.
- Request budget: the sync uses as few requests as the API allows and records each request in a small `api_calls(ts)` table that ticket 19's pacing reads.
- HTTP through one small client module with timeouts; all network code is behind the trait so tests use a fake.
- **First step is a check:** confirm the current Free-plan quota, whether a bulk-create endpoint exists, and whether overlapping entries are accepted. Record results in the design's verify list.

## Out of scope

Pushing entries (ticket 19). Tasks, tags, billable (open question §14.2; add fields only if the user uses them).

## Acceptance

- `lazytrack topics sync` on a real Free account imports projects and links hand-made topics without losing their history or rules.
- Running it twice changes nothing.
- The token never appears in the DB, logs, or error messages.

## Tests worth keeping after prune

- Mapping remote hierarchy to topics: project without client, renamed project (same `external_id`), archived project, two workspaces with the same project name.
- Linking local topics: exact, case-different, ambiguous.

**Depends on:** 03. Can be built in parallel with P3.
