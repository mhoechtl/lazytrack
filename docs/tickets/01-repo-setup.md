# 01 Repo setup · S

**Goal:** an empty project where tool versions are locked and formatting, lints and tests are enforced from the first commit.

**Design refs:** `CLAUDE.md` (repo shape, toolchain, lints, dependencies).

## Scope

- `git init`, `.gitignore` (target, `*.db`, spool files), default branch `main`.
- **mise:**
  - `mise.toml` pinning an exact Rust version (latest stable on the day; 1.100.1 on 2026-12-01) with components `clippy` and `rustfmt`.
  - `mise lock` to create `mise.lock`; commit both. Enable the lockfile setting in `mise.toml` if this mise version needs it (the setting is unset by default on mise 2026.11.1; check `mise lock --help` and `mise settings`).
  - Tasks `fmt`, `lint`, `test`, `check` as in `CLAUDE.md`.
  - No `rust-toolchain.toml`. Confirm `cargo` resolves to the mise-managed toolchain inside the repo (`mise exec -- rustc --version`).
- `cargo init --name lazytrack`, binary name `lt` (`[[bin]] name = "lt"`), `rust-version` in `Cargo.toml` equal to the pinned version. `Cargo.lock` committed.
- `[lints]` block exactly as in `CLAUDE.md`. `rustfmt.toml` with project defaults.
- Folders `src/core/`, `src/features/`, `src/tui/`, `migrations/`, `claude-plugin/`. Feature folders are created by the tickets that need them.
- Git `pre-commit` hook running `mise run check`, installed by a `mise run install-hooks` task.
- CI workflow file that installs mise and runs `mise run check` (kept ready for when a remote exists).
- `lt --version` works. **Zero dependencies in this ticket**: the version flag is read from `std::env::args`; `clap` arrives in ticket 02.

## Out of scope

Any feature code, database, TUI, any crate.

## Acceptance

- On a machine with only mise installed: `mise install` then `mise run check` passes.
- `mise.lock` pins the Rust version with a checksum where mise provides one.
- Adding `let x: Option<u8> = None; x.unwrap();` to `src/main.rs` makes `mise run check` fail.
- Adding `println!` to a file under `src/core/` makes it fail.
- `cargo tree` shows no dependencies.

## Tests worth keeping after prune

None. This ticket has no logic.

**Depends on:** nothing. Open question to settle first: licence (design §14.6).
