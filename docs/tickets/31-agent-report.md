# 31 Agent report and cleanup: `/track-report`, `lazytrack propose` · L

**Goal:** a coding agent turns a messy day or week into a clean one, and helps match entries to tracker projects early on, without reading the DB and without seeing raw activity.

**Design refs:** CLAUDE.md second rule, [db-layout.md](db-layout.md) (review outcome, owner decisions), ticket 10, 18, 24.

## Scope

- `lazytrack day [DATE|--week] --format json|csv|md`: blocks after lazytrack's own cleanup, with topic, tracker project (if linked), duration, agent_only flag, notes, and the allowed evidence fields only (see open decision in db-layout.md). JSON has a `schema_version`.
- Built from a field allowlist; a test fails if any field outside it appears in the output.
- `lazytrack propose FILE|-`: reads the agent's proposal (merges, descriptions, topic/project assignments), validates it against existing blocks and topics, and stores it as a proposal. Nothing is approved or exported by this command.
- The TUI shows a pending proposal as a diff against the current day; one key accepts it, one rejects it. Accepted topic assignments offer a rule, as in the inbox.
- Plugin slash command `/track-report [day|week]`: runs `lazytrack day --format json`, asks the agent to clean up and match, then pipes the result into `lazytrack propose`.

## Out of scope

Writing to a tracker from the agent (outbox, ticket 19). Generating descriptions from git.

## Acceptance

- `/track-report` on a real day produces a proposal visible in the TUI; accepting it changes Today and the report, rejecting it changes nothing.
- No window title, URL, prompt or session title appears in any export format.

## Tests worth keeping after prune

- Export allowlist test. Proposal with an unknown block or topic is rejected with one line.

**Depends on:** 10, 23, 24. Topic-to-project matching needs 17.
