# Dependencies


Default answer to "should we add a crate?" is no.

1. **Standard library first.** If `std` does it in a screenful of code, write it. Do not add a crate for: paths and XDG directories (read the env vars), Unix sockets, threads and channels, simple globbing (translate to `regex`, which we already have), error types, argument-free helpers, a migrations runner, retry/backoff.
2. **Do not re-implement what is hard.** Add a crate when the alternative is writing something subtle ourselves: SQLite, terminal rendering, time zones, TLS/HTTP, regex, Wayland protocol, JSON/TOML parsing.
3. **A crate must be maintained and actually used.** Before adding: a release in the last 12 months, active issue handling, no open advisory, licence compatible. After adding: it is used for the thing it was added for. A dependency whose last use was removed is deleted in the same commit.
4. **Minimal surface.** `default-features = false` and only the features in use. Prefer the crate with fewer transitive dependencies.
5. **Every dependency has a row in the ledger below**, added in the same commit, with the reason. No row, no merge.
6. `Cargo.lock` is committed. Dependabot opens update PRs, see [`.github/dependabot.yml`](../../.github/dependabot.yml); each still passes rules 3–5.

### Ledger

Planned for V1. Versions are pinned when each is first added; a crate is not added before the ticket that needs it.

| Crate | Ticket | Why not std |
|---|---|---|
| `rusqlite` (bundled) | 02 | embedded SQL database |
| `serde` | 02 | derive for config and rules (`toml`) |
| `serde_json` | 07 | JSONL spool, hook input |
| `toml` | 02 | config and rules file (the `display` feature writes the `lazytrack rules edit` file) |
| `jiff` | 02 | local time, UTC offsets, DST; std has no time zones |
| `clap` (derive) | 02 | ~15 subcommands with help; hand-rolled parsing would be more code than logic |
| `ratatui`, `crossterm` | 05 | terminal UI |
| `regex` | 09 | `title_regex` rules; also backs cwd globs |
| `wayland-client`, `wayland-protocols` | 12 | idle and lock protocols |
| `signal-hook` | 12 | SIGTERM for clean shutdown; std cannot handle signals |
| `ureq` | 17 | blocking HTTPS for the tracker API; no async runtime needed |
| `proptest` (dev only) | 10 | property tests for the split |

Deliberately not used: `tokio`/`reqwest` (no async needed), `anyhow`/`thiserror`, `dirs`, `globset`, `chrono` (one time crate only), `hyprland` (lags Hyprland releases), `zbus` (suspend is detected from the gap between monotonic and wall-clock time), `refinery`/`sqlx`, any hashing crate (event de-duplication uses a SQLite unique index on the event's own columns).


### Build and release tools

Release binaries are static musl builds (targets in [`release.yml`](../../.github/workflows/release.yml)), each built natively on a GitHub runner with `musl-gcc` from Ubuntu's `musl-tools` for the bundled SQLite. A glibc build would need the runner's glibc and fail on older distros. No cargo-dist: [`install.sh`](../../install.sh) is our own (alias question, one-line checksum abort), so a plain matrix in [`release.yml`](../../.github/workflows/release.yml) is enough and uses the same mise toolchain as CI (D24 in the [roadmap](../tickets/ROADMAP-v0.2.0.md)).

`actionlint` and `shellcheck` are pinned in [`mise.toml`](../../mise.toml) and run by `mise run check`.
