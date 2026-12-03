# 22 Rename binary to `lazytrack`, optional `lt` alias · S

**Goal:** no command-name collision. `lt` is short and likely taken; `lazytrack` is not. People who want the short name get it without remembering how.

**Design refs:** CLAUDE.md "the one rule".

## Scope

- Binary and clap `name` become `lazytrack`.
- Claude plugin hooks call `lazytrack event claude`.
- `lt` alias: the installer (`install.sh`, ticket 30) asks once "Also install `lt` as a short alias? [Y/n]", default yes. It reads the answer from `/dev/tty`; with no terminal it takes the default. If `lt` already exists on PATH and is not ours, it skips the question and says why. The alias is a symlink next to the binary, not a shell alias. `lazytrack setup` (ticket 20) reuses the same step later. Moved to ticket 30 (D3).
- Update docs, help text and tickets that name `lt`.

## Out of scope

Any other CLI changes.

## Acceptance

- `lazytrack status` works on a fresh install; `lt status` works only if the alias was accepted (alias part moved to ticket 30, D3).
- With another `lt` on PATH, the installer leaves it untouched. Moved to ticket 30 (D3).
- Claude hooks still record turns after the rename.

## Tests worth keeping after prune

- CLI name in `--help` and `--version` output.
- Installer alias step (ticket 30 shell test): accepted, declined, no tty, foreign `lt` on PATH.

**Depends on:** nothing. Part of v0.2.0.
