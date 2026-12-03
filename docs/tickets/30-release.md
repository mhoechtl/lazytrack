# 30 v0.2.0 release: binaries, installer, plugin marketplace, install docs · M

**Goal:** a stranger goes from nothing to tracked Claude sessions with two copy-paste commands from the README.

**Design refs:** docs/dev/version-control.md (release), design §14.6 (packaging), ticket 22, 29.

## Scope

- **Release workflow** `.github/workflows/release.yml`, triggered by a `v*` tag: runs `mise run check`, builds `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` (musl if `rusqlite` bundled builds cleanly; decide in the plan), uploads tarballs plus `SHA256SUMS` to a GitHub Release named after the tag. Prefer `cargo-dist` if it fits the pinned toolchain; otherwise a plain matrix. Record the choice in dependencies.md.
- **Installer** `install.sh` in the repo, served from the release: detects arch, downloads the tarball, verifies the checksum, installs to `~/.local/bin/lazytrack`, prints one line if `~/.local/bin` is not on `PATH`. No `sudo`. Re-running upgrades in place. Includes the `lt` alias question from ticket 22.
- **Plugin marketplace:** `.claude-plugin/marketplace.json` at the repo root listing `./claude-plugin`. Install: `/plugin marketplace add <owner>/lazytrack`, then `/plugin install lazytrack@lazytrack`.
- **README install section**, three parts:
  1. Binary: the `curl … | sh` line, and the manual tarball alternative.
  2. Claude Code hook: the two `/plugin` commands, what the hook records and what it never reads (link to the privacy doc, ticket 28), how to check it works (`lazytrack status` after one prompt), how to remove it.
  3. First use: `lazytrack start <topic>`, `lazytrack` for the TUI.
- Bump `Cargo.toml` and plugin manifest to `0.2.0`; follow the release steps in version-control.md.
- Release notes: what works (manual tracking, TUI, Claude hook, attribution), what does not yet (watcher, Toggl).

## Out of scope

AUR, crates.io, Homebrew, signed binaries, auto-update.

## Acceptance

- On a clean Linux user account: the README's commands, in order, give a working `lazytrack status` and a recorded Claude session with no other step.
- Installer re-run upgrades without touching the DB or config.
- Checksum mismatch aborts the install with one line.

## Tests worth keeping after prune

- `install.sh` with a local fake release dir: arch detection, checksum mismatch, upgrade in place (shell test).

**Depends on:** 22, 23, 28, 29.
