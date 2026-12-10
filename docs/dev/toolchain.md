# Toolchain

## mise

Tool versions are pinned per repo with mise. Nobody installs Rust, uv or graphify by hand.

- [`mise.toml`](../../mise.toml) pins exact versions. No ranges, no `latest`.
- `mise.lock` is committed. Create or refresh it with `mise lock`; bump a tool with `mise lock <tool>@<version>` in a commit of its own.
- No `rust-toolchain.toml`: one source of truth.
- `rust-version` in `Cargo.toml` must equal the rust pin in `mise.toml`; the `rust-version` task (part of `check`) fails otherwise. Bump both in the same commit.
- Tasks live in `mise.toml`, not in shell scripts. `mise tasks` lists them. `mise run check` is the gate: the pre-commit hook and CI call it, and it must pass before every commit.

## Lints

The lint levels live in the `[lints]` block of [`Cargo.toml`](../../Cargo.toml). Read them there.

`cmd.rs` files and `main.rs` opt back in to printing with `#![allow(clippy::print_stdout, clippy::print_stderr)]`. Test modules allow `unwrap_used`, `expect_used`, `panic`.

Shell scripts (`install.sh`, `claude-plugin/bin/*`) are POSIX `sh`, checked by the `lint-sh` task; workflows by `lint-workflows`. Both are part of `check`, so run `mise install` after pulling a change to `mise.toml`.

## Supply chain

The `deny` and `audit` tasks in [`mise.toml`](../../mise.toml) check dependencies against [`deny.toml`](../../deny.toml) and the RustSec advisory database. They fetch advisory data, so they run in CI ([`check.yml`](../../.github/workflows/check.yml)) and not in `check`; run them locally before adding or bumping a crate.

## graphify (code search for agents)

graphify builds a knowledge graph of the repo in `graphify-out/` (git-ignored, rebuilt locally). mise installs it with uv (`pipx:` backend, `uvx` enabled).

- Build or refresh: `mise run graph`. It runs `graphify update .`, which parses code locally with no LLM.
- Search: `graphify query "<question>"`, `graphify explain "<symbol>"`, `graphify path "A" "B"`, `graphify affected "<symbol>"`.
- Never run `graphify extract`, `label` or `add` on this repo: they send content to an LLM backend.
