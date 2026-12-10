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

Early development, version 0.x. The manual timer, breaks, notes, reports, the TUI and the Claude Code hook work. Directory rules for Claude sessions work. The window watcher records focus, idle and suspend (`lazytrack setup watcher` on Hyprland); window rules, swipe sorting and hints sort that time into topics, and meetings from an ICS calendar fill time away from the keyboard. `tidy` previews a clean day and `lock` approves it, which starts the clock for deleting its raw text. Toggl sync is not built yet (0.4.0).

What is planned next, and how to suggest something: [ROADMAP.md](ROADMAP.md). Bugs and ideas go to [GitHub issues](https://github.com/mhoechtl/lazytrack/issues/new/choose), questions to [Discussions](https://github.com/mhoechtl/lazytrack/discussions).

## Install

### 1. The binary

Upgrading from a build named `lt` in `~/.cargo/bin`: that old file keeps running old code, and an old plugin hook keeps calling it. Delete it with `rm ~/.cargo/bin/lt` before installing, so the installer can offer `lt` again, and update the plugin from Claude Code's `/plugin` menu.

```sh
curl -fsSL https://github.com/mhoechtl/lazytrack/releases/latest/download/install.sh | sh
```

This installs `~/.local/bin/lazytrack` for the Linux targets built in [`release.yml`](.github/workflows/release.yml) after an integrity check against the release's `SHA256SUMS`. It needs no `sudo`. On a first install it offers the short command `lt` (Enter for yes); an existing `lt` is never touched. It then asks one yes/no question (Enter for yes; see [`install.sh`](install.sh)) about automatic tracking: that runs `lazytrack setup watcher` and `lazytrack setup claude`, each skipping itself when Hyprland or `claude` is absent. `setup claude` installs the plugin and adds a `permissions.deny` rule for lazytrack's data dir to `~/.claude/settings.json` (backup written first); undo with `--remove`. Without a terminal, pass the answers as flags: `curl ... | sh -s -- --watcher --claude-hook` (or `--no-watcher --no-claude-hook`); with neither, nothing is set up and the installer says so. Every install or upgrade restarts a running watcher so it runs the new binary. Upgrade with `lazytrack update` (or run the same line again); your database and config stay as they are. If another copy of `lazytrack` (an old `cargo install`, a package) would run instead, the installer names it and how to remove it, and `lazytrack status` shows which binary is running.

lazytrack tells you in one line when a new version is out, at most once a day. It asks GitHub for the latest version number once a day in the background, sending nothing but its version; set `LAZYTRACK_NO_UPDATE_CHECK=1` to turn that off ([docs/privacy.md](docs/privacy.md#update-check)). For a `cargo install` or package copy, `lazytrack update` prints the command to upgrade it instead of replacing it.

Without the script: download `lazytrack-<arch>-unknown-linux-musl.tar.gz` and `SHA256SUMS` from the [latest release](https://github.com/mhoechtl/lazytrack/releases/latest), run `sha256sum -c --ignore-missing SHA256SUMS`, and unpack `lazytrack` into a directory on your `PATH`.

### 2. The Claude Code hook

Inside Claude Code:

```text
/plugin marketplace add mhoechtl/lazytrack
/plugin install lazytrack@lazytrack
```

The hook records when a Claude Code session starts, when you send a prompt and when Claude stops, plus the session's directory and title; lazytrack later adds its git branch and remote. It never stores your prompts or Claude's replies. Details and how to delete what it stored: [docs/privacy.md](docs/privacy.md).

Check it works: send one prompt, then run `lazytrack status`; it shows the Claude session. Remove it with `/plugin uninstall lazytrack@lazytrack`.

The hook finds the binary even when Claude Code was started without `~/.local/bin` on its `PATH` (lookup order in [`claude-plugin/bin/lazytrack-find.sh`](claude-plugin/bin/lazytrack-find.sh)). For any other location, set `LAZYTRACK_BIN` to the binary's path. If the hook cannot find `lazytrack`, Claude Code shows a notice at most once a day. If it cannot find or run it, `lazytrack status` says so.

Inside Claude Code, `/lazytrack:track start <topic>` (also `stop`, `status`, `break`, `note`; `start` and `note` take `--at` like the CLI) runs `lazytrack` with what you typed, taken literally: quotes and shell syntax become part of the topic. It shows the short reply. See [`claude-plugin/commands/track.md`](claude-plugin/commands/track.md).

### 3. First use

```sh
lazytrack start acme      # start a timer on topic "acme"
lazytrack                 # open the TUI
```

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
lazytrack hint acme       # name what you are doing for time no rule matches
lazytrack sort            # answer cards for unsorted apps: Work, Hobby or Blocked
lazytrack tidy            # preview today as clean rows; lazytrack lock approves it
lazytrack calendar add <path|url>   # once: meetings from an ICS feed
lazytrack doctor          # check sensors, hook and retention
```

`--db PATH` uses another database file.

## Where your data lives

Everything stays on your machine. Default locations follow the XDG base directories:

- Database: `$XDG_DATA_HOME/lazytrack/lazytrack.db`, usually `~/.local/share/lazytrack/lazytrack.db`.
- Spool for hook events: `$XDG_DATA_HOME/lazytrack/spool/`.
- Sensor logs from the window watcher: `$XDG_DATA_HOME/lazytrack/sensors/`.
- Calendar feed cache: `$XDG_DATA_HOME/lazytrack/calendar/`.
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

To install your own build instead of a release: `cargo install --locked --path .` (puts `lazytrack` in `~/.cargo/bin`; SQLite is compiled in, so a C compiler is needed).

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
| [ROADMAP.md](ROADMAP.md) | direction, planned work, how feature requests get in |
| [docs/dev/architecture.md](docs/dev/architecture.md) | repo layout, feature layers, dependency rules |
| [docs/dev/code-rules.md](docs/dev/code-rules.md) | Rust rules: errors, printing, SQL, privacy |
| [docs/dev/dependencies.md](docs/dev/dependencies.md) | crate policy and ledger |
| [docs/dev/toolchain.md](docs/dev/toolchain.md) | mise, lints, CI, graphify |
| [docs/dev/version-control.md](docs/dev/version-control.md) | commits, branches, SemVer, releases |
| [docs/dev/workflow.md](docs/dev/workflow.md) | per-issue workflow: plan, TDD, verify, prune |

AI coding agents read [CLAUDE.md](CLAUDE.md) for their rules.

## License

See [LICENSE](LICENSE).
