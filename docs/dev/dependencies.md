# Dependencies


Default answer to "should we add a crate?" is no.

1. **Standard library first.** If `std` does it in a screenful of code, write it. Do not add a crate for: paths and XDG directories (read the env vars), Unix sockets, threads and channels, simple globbing (translate to `regex`, which we already have), error types, argument-free helpers, a migrations runner, retry/backoff.
2. **Do not re-implement what is hard.** Add a crate when the alternative is writing something subtle ourselves: SQLite, terminal rendering, time zones, TLS/HTTP, regex, Wayland protocol, JSON/TOML parsing.
3. **A crate must be maintained and actually used.** Before adding: a release in the last 12 months, active issue handling, no open advisory, licence compatible. After adding: it is used for the thing it was added for. A dependency whose last use was removed is deleted in the same commit.
4. **Minimal surface.** `default-features = false` and only the features in use. Prefer the crate with fewer transitive dependencies.
5. **Every dependency has a row in the ledger below**, added in the same commit, with the reason. No row, no merge.
6. `Cargo.lock` is committed. Dependabot opens update PRs, see [`.github/dependabot.yml`](../../.github/dependabot.yml); each still passes rules 3–5.

### Ledger

Versions live in [`Cargo.toml`](../../Cargo.toml). A crate is not added before the feature that needs it is built; rows marked planned are not in `Cargo.toml` yet.

| Crate | Used by | Why not std |
|---|---|---|
| `rusqlite` (bundled) | `core` | embedded SQL database |
| `serde` | `core` | derive for config and rules (`toml`) |
| `serde_json` | `spool`, `sensorlog` | JSONL spool, hook input, sensor log lines |
| `toml` | `core` | config and rules file (the `display` feature writes the `lazytrack rules edit` file) |
| `jiff` | `core` | local time, UTC offsets, DST; std has no time zones |
| `clap` (derive) | CLI | ~15 subcommands with help; hand-rolled parsing would be more code than logic |
| `ratatui`, `crossterm` | `tui` | terminal UI |
| `regex` | `matching`, `sensorlog` | `title_regex` rules, also backs globs; the sensor's `redact.toml` patterns |
| `wayland-client`, `wayland-protocols` | `watch` | input idle (`ext_idle_notifier_v1`, in `wayland-protocols`' `staging` feature); `wayland-client` without default features is the pure-Rust backend, so the static musl build needs no libwayland |
| `signal-hook` | `watch` | SIGTERM for clean shutdown; std cannot handle signals |
| `calcard-next` (exact pin, no default features) | `calendar` | ICS parsing and recurrence expansion (RRULE, EXDATE, RECURRENCE-ID, Windows TZIDs) is subtle; jiff-native so no `chrono`. Community fork, pinned exactly. It depends on `jiff` 0.2 while we use 1.x, so the binary carries a second `jiff` and a second bundled tzdb; `ics.rs` alone converts (time zone by IANA name, timestamps by epoch). **Exit plan:** only `features/calendar/ics.rs` names the crate and maps to the internal `Occurrence`; if unmaintained or an advisory appears, vendor the pinned source under `vendor/calcard-next` or switch to `calcard =0.3.14` by rewriting `ics.rs` (chrono at that boundary only, converted to jiff there, then flagged in "Deliberately not used"). `cargo vendor --offline` of the whole tree, this crate included, was verified to work when it was added. |
| `ureq` | `export` (planned, 0.4.0) | blocking HTTPS for the tracker API; no async runtime needed |

The update check and `lazytrack update` shell out to `curl` instead of adding `ureq` early: `install.sh` already needs curl, one GET a day does not justify a TLS stack, and self-update reuses `install.sh` (D37 in the [v0.2.0 decision log](../tickets/ROADMAP-v0.2.0.md#9-decision-log)).

The calendar fetch ([`src/features/calendar/fetch.rs`](../../src/features/calendar/fetch.rs)) uses `curl` for the same reason as the update check.

Deliberately not used: `tokio`/`reqwest` (no async needed), `anyhow`/`thiserror`, `dirs`, `globset`, `chrono` (one time crate only), `hyprland` (lags Hyprland releases), `zbus` (suspend is detected from the gap between monotonic and wall-clock time), `refinery`/`sqlx`, any hashing crate (event de-duplication uses a SQLite unique index on the event's own columns).


### Build and release tools

Release binaries are static musl builds (targets in [`release.yml`](../../.github/workflows/release.yml)), each built natively on a GitHub runner with `musl-gcc` from Ubuntu's `musl-tools` for the bundled SQLite. A glibc build would need the runner's glibc and fail on older distros. No cargo-dist: [`install.sh`](../../install.sh) is our own (alias question, one-line checksum abort), so a plain matrix in [`release.yml`](../../.github/workflows/release.yml) is enough and uses the same mise toolchain as CI (D24 in the [v0.2.0 decision log](../tickets/ROADMAP-v0.2.0.md#9-decision-log)).

Versions, the changelog and the release tag come from release-please (googleapis/release-please-action in [`release.yml`](../../.github/workflows/release.yml)), not from a crate or a local tool (D39 in the [v0.2.0 decision log](../tickets/ROADMAP-v0.2.0.md#9-decision-log)).

`cargo-deny` and `cargo-audit` check the tree in CI (see [toolchain](toolchain.md#supply-chain)); licences allowed and the advisory policy are in [`deny.toml`](../../deny.toml).

`actionlint` and `shellcheck` are pinned in [`mise.toml`](../../mise.toml) and run by `mise run check`.
