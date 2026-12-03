# lazytrack

> **Track time without tracking time.**
> lazytrack watches, sorts and drafts your day on your own machine. You just confirm.

## The one rule

**Every feature must make time tracking lazier.**
If it adds a step, a prompt, a setting, or something to remember, we reconsider it or drop it.

Three checks before anything ships:

1. **Does it work if the user does nothing?** Passive data alone must give a usable day.
2. **Is every question answerable with one key?** A pre-filled guess, Enter to accept.
3. **Does raw activity stay on the machine?** Raw events never reach an LLM or any service.

Design: [lazy-track-design.md](lazy-track-design.md)

## Status

Early development, version 0.x. The manual timer, breaks, notes, reports, the TUI and the Claude Code hook work. Automatic tracking (window watcher, rules, Toggl sync) is not built yet.

The roadmap, build order and progress are in [docs/tickets/README.md](docs/tickets/README.md).

## Install

lazytrack builds from source. There are no prebuilt binaries yet.

You need Rust at the version set by `rust-version` in [`Cargo.toml`](Cargo.toml), and a C compiler, because SQLite is compiled in.

```sh
cargo install --locked --git https://github.com/mhoechtl/lazytrack
```

This puts `lazytrack` in `~/.cargo/bin`. Run the same command again to update.

The Claude Code plugin finds the binary even when Claude Code was started without `~/.cargo/bin` or `~/.local/bin` on its `PATH` (lookup order in [`claude-plugin/bin/lazytrack-find.sh`](claude-plugin/bin/lazytrack-find.sh)). For any other location, set `LAZYTRACK_BIN` to the binary's path. If the hook cannot find or run `lazytrack`, Claude Code shows a notice at most once a day and `lazytrack status` says so.

Inside Claude Code, `/lazytrack:track start <topic>` (also `stop`, `status`, `break`, `note`) runs `lazytrack` with what you typed, taken literally: quotes and shell syntax become part of the topic. It shows the short reply. See [`claude-plugin/commands/track.md`](claude-plugin/commands/track.md).

Upgrading from a build named `lt`: `cargo install` does not remove `~/.cargo/bin/lt`. Until the installer offers the `lt` alias (ticket 30), that old file keeps running old code, and an old Claude plugin hook keeps calling it. Delete it with `rm ~/.cargo/bin/lt` and update or reinstall the lazytrack plugin from Claude Code's `/plugin` menu so its hooks call `lazytrack`.

## Usage

`lazytrack` with no command opens the TUI. `lazytrack --help` lists the commands; the common ones:

```sh
lazytrack start acme      # start or switch the timer; no topic resumes the last one
lazytrack start acme --at 9:30   # forgot to start: acme since 9:30 wins over what ran since
lazytrack break           # start or end a break
lazytrack note "call"     # attach a note to now
lazytrack stop
lazytrack status
lazytrack report week     # totals per day; --help for formats and ranges
lazytrack topic rename "acme corp" Acme   # rename everywhere; a taken name offers a merge
```

`--db PATH` uses another database file.

## Where your data lives

Everything stays on your machine. Default locations follow the XDG base directories:

- Database: `$XDG_DATA_HOME/lazytrack/lazytrack.db`, usually `~/.local/share/lazytrack/lazytrack.db`.
- Spool for hook events: `$XDG_DATA_HOME/lazytrack/spool/`.
- Config (optional): `$XDG_CONFIG_HOME/lazytrack/config.toml`, usually `~/.config/lazytrack/config.toml`.

See `default_path` in [`src/core/db.rs`](src/core/db.rs) and [`src/core/config.rs`](src/core/config.rs).

What each source reads, stores and never touches, and how to delete it: [docs/privacy.md](docs/privacy.md).

## Development

You need [mise](https://mise.jdx.dev). It installs the pinned Rust toolchain and the other tools listed in [`mise.toml`](mise.toml).

```sh
git clone https://github.com/mhoechtl/lazytrack.git
cd lazytrack
mise install
cargo build
```

The debug binary is `target/debug/lazytrack`; `cargo run -- <args>` runs it. After `mise install`, run once:

```sh
mise run install-hooks
```

This makes the pre-commit hook run the check gate.

`mise run check` is the gate. It must pass before every commit, and CI runs it on every push and pull request. `mise tasks` lists all tasks; their definitions are in [`mise.toml`](mise.toml).

Commit and branch conventions are in [docs/dev/version-control.md](docs/dev/version-control.md).

## Docs

| Doc | Covers |
|---|---|
| [lazy-track-design.md](lazy-track-design.md) | product design, decisions, data model |
| [docs/privacy.md](docs/privacy.md) | what lazytrack reads and stores, how to delete it |
| [docs/tickets/README.md](docs/tickets/README.md) | roadmap and ticket status |
| [docs/dev/architecture.md](docs/dev/architecture.md) | repo layout, feature layers, dependency rules |
| [docs/dev/code-rules.md](docs/dev/code-rules.md) | Rust rules: errors, printing, SQL, privacy |
| [docs/dev/dependencies.md](docs/dev/dependencies.md) | crate policy and ledger |
| [docs/dev/toolchain.md](docs/dev/toolchain.md) | mise, lints, CI, graphify |
| [docs/dev/version-control.md](docs/dev/version-control.md) | commits, branches, SemVer, releases |
| [docs/dev/workflow.md](docs/dev/workflow.md) | per-ticket workflow: plan, TDD, verify, prune |

AI coding agents read [CLAUDE.md](CLAUDE.md) for their rules.

## License

See [LICENSE](LICENSE).
