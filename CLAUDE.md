# lazytrack

Terminal time tracker in Rust. Binary: `lt`. Design: `lazy-track-design.md`. Tickets: `docs/tickets/`.

## The one rule

**Every feature must make time tracking lazier.** If a change adds a step, a prompt, a setting, or something the user must remember, stop and raise it before building it. This outranks every other guideline here.

Second rule: raw activity (window titles, URLs, prompts, session titles) never leaves the machine and never reaches an LLM.

## Repo shape

One repo, one crate, one binary. No workspace and no second repo until a second binary exists. The Claude Code plugin (hooks) lives in this repo under `claude-plugin/`.

```
src/
  main.rs            # parse CLI, dispatch to a feature
  cli.rs             # clap definitions only
  core/              # shared kernel, no feature knowledge
    db.rs            # connection, migrations runner, transactions
    time.rs          # Instant/Day types, day boundary, UTC offset
    config.rs
    error.rs
  features/
    tracking/        # manual timer, breaks, notes
    claude/          # hook event, turns, sessions, titles
    spool/           # JSONL append + offset-tracked reader
    watch/           # Hyprland socket2, idle, lock, sleep, heartbeat
    matching/        # rules, priority, privacy flags
    attribution/     # timeline slices, weighted split, allocations
    review/          # inbox, overrides, approve
    report/          # day/week totals, Markdown/CSV
    export/          # Tracker trait, project sync, aggregation, outbox; trackers/toggl.rs
    setup/           # lt setup, lt doctor
  tui/               # app shell, layout, key routing, theme
migrations/          # NNN_name.sql
claude-plugin/       # hooks.json
```

### Inside a feature: four layers

```
features/<name>/
  mod.rs      # re-exports the feature's public API; the only path other code imports
  model.rs    # domain types
  logic.rs    # DOMAIN: pure functions. No IO, no clock, no DB, no ratatui.
  store.rs    # DATA: plain functions taking &Connection. Only file that touches this feature's tables.
  service.rs  # APPLICATION: one function per use case. Loads via store, decides via logic, saves via store.
  view.rs     # PRESENTATION (TUI): state, messages, update, draw
  cmd.rs      # PRESENTATION (CLI): parse args, call service, print
```

Create only the files a feature needs. `view.rs` and `cmd.rs` call `service.rs` and nothing below it, so the TUI and the CLI always behave the same.

### TUI pattern: Elm-style, not MVVM

ratatui redraws the whole frame from state on every tick. There are no bindings or observers, so MVVM's binding layer has nothing to attach to. Use the Elm architecture, per screen:

```rust
pub struct State { /* plain data, already shaped for display */ }
pub enum Msg { Key(KeyEvent), Tick, Loaded(Day), /* … */ }
pub enum Effect { None, StartTimer(TopicId), Reload, Quit }

pub fn update(state: &mut State, msg: Msg) -> Effect   // pure: no IO
pub fn draw(state: &State, frame: &mut Frame, area: Rect)   // pure: reads state only
```

- `State` plays the role of a view model: it holds display-ready data, never a DB handle.
- `update` returns an `Effect`; the app loop in `tui/` runs it by calling a service, then feeds the result back as a `Msg`. This keeps `update` testable without a terminal or a database.
- `tui/` owns the loop, the tab router and global keys. It contains no business logic and no SQL.

### Dependency injection: a context struct, no container

```rust
pub struct Ctx {
    pub db: Db,
    pub clock: Box<dyn Clock>,
    pub config: Config,
    pub tracker: Option<Box<dyn Tracker>>,
}
```

Built once in `main.rs`, passed by reference to services. No DI framework, no globals, no `lazy_static`.

Introduce a trait only at a real boundary, meaning one of:

1. a second implementation exists or is planned (`Tracker`: Toggl now, others later; `WindowSource`: Hyprland now, other compositors later);
2. the real thing cannot run in a test (`Clock`, network).

Stores are **not** traits. Test them against an in-memory SQLite database; a mock repository proves nothing.

### Adapters for external tools

The feature that needs the outside world owns the trait (the port). Each external tool is one module implementing it (an adapter):

```
features/export/            # tracker-agnostic: aggregation, outbox, weekly confirm
  tracker.rs                # trait Tracker + shared types (Entry, RemoteEntry, …)
  trackers/
    mod.rs                  # fn build(config) -> Box<dyn Tracker>
    toggl.rs                # the only file that knows Toggl's API
features/watch/
  source.rs                 # trait WindowSource
  sources/hyprland.rs
```

Adding another tracker is one new file in `trackers/` plus one match arm in `build`. No code outside `trackers/<name>.rs` may mention that tool's name, URLs or field names.

### Dependency rules

- `core` depends on nothing in `features` or `tui`.
- A feature may use `core` and another feature's `mod.rs` API. It never imports another feature's `store`, `logic` or `model` internals and never queries another feature's tables.
- `tui` composes features' `view` widgets and routes keys. It holds no business logic and no SQL.
- Dependencies point one way: `tracking`, `claude`, `watch` produce data → `matching` → `attribution` → `review`, `report` → `export`. No cycles.
- Put the decision in `logic.rs` as a pure function that takes data and the current time as arguments. `store.rs`, `service.rs` and `view.rs` stay thin. This is what makes the complex parts testable and the simple parts not worth testing.
- No async runtime. Concurrency is `std::thread` plus `std::sync::mpsc`.

## Code rules

- No `unsafe`. No `unwrap`/`expect`/`panic!` outside tests; return `Result`. Errors are plain enums with hand-written `Display` and `From` impls; `main.rs` returns `Result<(), Box<dyn Error>>`.
- No `println!`/`eprintln!` outside `cmd.rs` files and `main.rs`. **`lt event` prints nothing on stdout in any code path** (Claude Code feeds hook stdout to the model) and always exits 0.
- Never read the wall clock inside `logic.rs`; pass time in.
- SQL uses bound parameters only. Schema changes are a new file in `migrations/`, never an edit to an old one.
- Never log or print window titles, session titles, URLs or prompt text. Diagnostics use counts and ids.
- Test fixtures are synthetic. Never copy data from a real `lazytrack.db`, spool file or Claude transcript into the repo.

## Dependencies

Default answer to "should we add a crate?" is no.

1. **Standard library first.** If `std` does it in a screenful of code, write it. Do not add a crate for: paths and XDG directories (read the env vars), Unix sockets, threads and channels, simple globbing (translate to `regex`, which we already have), error types, argument-free helpers, a migrations runner, retry/backoff.
2. **Do not re-implement what is hard.** Add a crate when the alternative is writing something subtle ourselves: SQLite, terminal rendering, time zones, TLS/HTTP, regex, Wayland protocol, JSON/TOML parsing.
3. **A crate must be maintained and actually used.** Before adding: a release in the last 12 months, active issue handling, no open advisory, licence compatible. After adding: it is used for the thing it was added for. A dependency whose last use was removed is deleted in the same commit.
4. **Minimal surface.** `default-features = false` and only the features in use. Prefer the crate with fewer transitive dependencies.
5. **Every dependency has a row in the ledger below**, added in the same commit, with the reason. No row, no merge.
6. `Cargo.lock` is committed.

### Ledger

Planned for V1. Versions are pinned when each is first added; a crate is not added before the ticket that needs it.

| Crate | Ticket | Why not std |
|---|---|---|
| `rusqlite` (bundled) | 02 | embedded SQL database |
| `serde` | 02 | derive for config and rules (`toml`) |
| `serde_json` | 07 | JSONL spool, hook input |
| `toml` | 02 | config and rules file |
| `jiff` | 02 | local time, UTC offsets, DST; std has no time zones |
| `clap` (derive) | 02 | ~15 subcommands with help; hand-rolled parsing would be more code than logic |
| `ratatui`, `crossterm` | 05 | terminal UI |
| `regex` | 09 | `title_regex` rules; also backs cwd globs |
| `wayland-client`, `wayland-protocols` | 12 | idle and lock protocols |
| `signal-hook` | 12 | SIGTERM for clean shutdown; std cannot handle signals |
| `ureq` | 17 | blocking HTTPS for the tracker API; no async runtime needed |
| `proptest` (dev only) | 10 | property tests for the split |

Deliberately not used: `tokio`/`reqwest` (no async needed), `anyhow`/`thiserror`, `dirs`, `globset`, `chrono` (one time crate only), `hyprland` (lags Hyprland releases), `zbus` (suspend is detected from the gap between monotonic and wall-clock time), `refinery`/`sqlx`, any hashing crate (event de-duplication uses a SQLite unique index on the event's own columns).

## Toolchain: mise

Tool versions are pinned per repo with mise. Nobody installs Rust by hand.

- `mise.toml` pins exact versions: `rust` with the `clippy` and `rustfmt` components. No ranges, no `latest`.
- `mise.lock` is committed. Create or refresh it with `mise lock`; bump a tool with `mise lock <tool>@<version>` in a commit of its own.
- No `rust-toolchain.toml`: one source of truth.
- Tasks live in `mise.toml`, not in shell scripts:

| Task | Runs |
|---|---|
| `mise run fmt` | `cargo fmt --check` |
| `mise run lint` | `cargo clippy --all-targets -- -D warnings` |
| `mise run test` | `cargo test` |
| `mise run check` | all three; the pre-commit hook and CI call this |

### Lints (set up in ticket 01, then enforced)

`Cargo.toml`:

```toml
[lints.rust]
unsafe_code = "forbid"
unused_must_use = "deny"

[lints.clippy]
all = { level = "deny", priority = -1 }
pedantic = { level = "warn", priority = -1 }
unwrap_used = "deny"
expect_used = "deny"
panic = "deny"
todo = "deny"
dbg_macro = "deny"
print_stdout = "deny"
print_stderr = "deny"
module_name_repetitions = "allow"
missing_errors_doc = "allow"
```

`cmd.rs` files and `main.rs` opt back in with `#![allow(clippy::print_stdout, clippy::print_stderr)]`. Test modules allow `unwrap_used`, `expect_used`, `panic`.

Before every commit, `mise run check` must pass.

## Version control

- Git via the `git` CLI. Remote is GitHub (`origin`); `gh` only for GitHub-side actions git cannot do (creating the repo, PRs).
- **Conventional Commits** for every commit: `<type>(<optional scope>): <summary>`, imperative, lower case, no trailing period. Types: `feat`, `fix`, `refactor`, `test`, `docs`, `chore`, `ci`, `build`, `perf`. Scope is the feature or module name (`tracking`, `core`, `tui`, …). Breaking change: `!` after the type and a `BREAKING CHANGE:` footer.
- Branch per ticket: `ticket-NN-<slug>`, merged into `main`.
- Never commit plans or specs (`docs/plans/`, `.superpowers/`); they are git-ignored.

## Workflow per ticket

1. Read the ticket and the design sections it names.
2. Plan with superpowers: `superpowers:brainstorming` if the ticket leaves a product question open, then `superpowers:writing-plans`. Do not write code before the plan exists.
3. Build with `superpowers:test-driven-development`. Write whatever tests help you build.
4. Verify with `superpowers:verification-before-completion`: run `mise run check` and the ticket's acceptance checks, and show the output.
5. **Prune** (next section).
6. Mark the ticket done in `docs/tickets/README.md`. If the build changed a design decision, update `lazy-track-design.md` in the same commit.

One ticket per branch. Do not start work from a later ticket inside an earlier one.

## Prune after a ticket is fully implemented

TDD leaves scaffolding tests behind. Once the ticket's acceptance checks pass, go through every test the ticket added and delete the ones that no longer earn their keep. This is a required step, done as its own commit: `test: prune <ticket id>`.

**Delete**

- Tests of TUI rendering, layout, colours, or which widget appears.
- Tests of trivial logic: constructors, getters, `Default`, derives, serde round-trips of plain structs, simple insert-then-select CRUD, clap argument parsing.
- Tests that restate the implementation line by line, or that only prove a mock was called.
- Duplicates: several tests exercising the same branch. Keep the clearest one.
- Stepping-stone tests that a later, broader test now covers.

**Keep (and make sure these exist)**

- Attribution: slicing, weighted split, same-topic merge, breaks, `agent_only`, shares summing to wall-clock.
- Matching: rule priority, tie-breaks, sandwich inheritance, fallback.
- Privacy: redact and scrub. Keep these even when the logic looks simple; a regression here leaks data.
- Spool reader: partial last line, crash between read and commit, duplicate delivery, rotation.
- Time: day boundary, UTC offset change, suspend/resume, clock jumps, session crossing midnight.
- Parsers on realistic input: Hyprland socket2 lines (comma in title), Claude transcript tail, hook JSON with unknown fields.
- Toggl: aggregation, outbox state machine, reconcile after a crash, quota pacing.
- Any test written to reproduce a real bug.

**Rule of thumb:** keep a test if it would catch a bug that the compiler, clippy and running the app for a minute would not. If unsure, keep it and say so in the commit message.

After pruning, run `cargo test` again and report how many tests were removed and how many remain.
