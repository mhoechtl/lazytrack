# 28 User privacy doc: what lazytrack reads and stores · S

**Goal:** a user can check in two minutes exactly what each sensor touches, stores and sends.

**Design refs:** CLAUDE.md second rule.

## Scope

- `docs/privacy.md`, one section per source: manual commands, Claude hook (hook fields kept, transcript tail lines read, git branch and remote; prompt never read), watcher (when built), Toggl (what is sent), usage counters (ticket 21).
- Each section: reads, stores, never touches, how to delete.
- Link from README and `lazytrack --help`.
- Docs-never-duplicate-code rule applies: link to the code that drops fields instead of copying lists where possible.

## Out of scope

Legal text.

## Acceptance

- Every field written by a hook or watcher is covered; a reviewer can trace each claim to code.

**Depends on:** 08. Update when 12, 17, 21 land.
