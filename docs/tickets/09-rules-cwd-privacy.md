# 09 Rules v1: cwd rules and privacy flags · M

**Goal:** a Claude session maps to a topic automatically from its directory or title, and private work is redacted before it is stored.

**Design refs:** D9, D10, D11, D19, D24, §7.

## Scope

- Feature `matching`.
- `rules(id, kind, pattern…, topic_id, flags, priority, created_at, last_hit, hits)` in the DB.
- Rule kinds in this ticket: `cwd` (glob), `git_remote`, `title_regex` (applies to Claude session titles now, window titles in ticket 14).
- Flags `redact` (drop text, keep duration) and `non_work` (never exported), independent of each other.
- `lt rules edit`: dump rules as TOML into `$EDITOR`, validate on save, show a diff summary (added/changed/removed) before applying; invalid input reopens the editor with the error.
- Redaction happens at ingest, before the event is written: a session whose `cwd` matches a `redact` rule stores no title and no cwd beyond a rule id.
- Adding a `redact` rule scrubs matching past events in one transaction (the one permitted mutation of `events`).
- TUI: on an unmatched Claude session, `a` assigns a topic and offers "always for this repo" as a one-key rule.
- Resolution within these kinds: longer pattern wins, then most recently confirmed. Each match records `rule_id`.

## Out of scope

Window rules, cross-kind priority table, inheritance, fallback (ticket 14). Inbox (ticket 15).

## Acceptance

- With a rule `cwd = "~/code/acme-*"`, a new session in `~/code/acme-api` is assigned without any input.
- With a `redact` rule on a directory, a session there leaves no title on disk (checked by searching the DB file for the title string).
- Adding the `redact` rule afterwards removes the title from earlier sessions.

## Tests worth keeping after prune

- Resolution: overlapping globs, tie on length, rule pointing at an inactive topic.
- Redact at ingest and retroactive scrub. Keep all privacy tests.
- TOML round-trip of rules with every kind and flag (this one is not trivial: order, escaping, regex validation).

**Depends on:** 08.
