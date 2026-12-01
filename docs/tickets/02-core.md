# 02 Core: store, time, config, CLI skeleton · M

**Goal:** the shared kernel every feature builds on.

**Design refs:** §4 (how they communicate), §6 (data model, files).

## Scope

- `core/db.rs`: open SQLite at `~/.local/share/lazytrack/lazytrack.db` (XDG), WAL, `busy_timeout`, foreign keys on, file mode 0600 and directory 0700. Embedded migrations runner over `migrations/NNN_name.sql`, applied in one transaction each, recorded in a `schema_migrations` table.
- `core/time.rs`: timestamp type stored as UTC plus the local UTC offset at capture; `Day` type; `day_of(ts, cutoff)` with a configurable day-boundary cutoff; a `Clock` trait so logic never reads the wall clock.
- `core/config.rs`: `~/.config/lazytrack/config.toml`, all fields optional with defaults; unknown keys are an error with the key name.
- `core/error.rs`: plain enum, hand-written `Display` and `From`; no error crates.
- `cli.rs` + `main.rs`: clap skeleton with `lt --version`, `lt --db PATH` (for tests and experiments) and an empty subcommand dispatch.
- First migration: `events(id, ts, utc_offset, mono_ts, boot_id, duration, source, kind, data_json, redacted)` with a unique index on `(source, ts, kind, data_json)`.

## Out of scope

Feature tables other than `events`. TUI.

## Acceptance

- Fresh machine: `lt --version` creates nothing; first DB use creates the file with mode 0600.
- Running twice applies migrations once.
- A migration that fails leaves the DB unchanged.

## Tests worth keeping after prune

- `day_of` around the cutoff, across a UTC-offset change (travel, DST), and for a timestamp just before/after midnight.
- Migration runner: failing migration rolls back; already-applied migrations are skipped.

**Depends on:** 01. Needs the day-boundary decision (design §14.3) as a default value.
