# Architecture

## Repo shape

One repo, one crate, one binary. No workspace and no second repo until a second binary exists. The Claude Code plugin (hooks) lives in this repo under `claude-plugin/`.

```
src/
  lib.rs             # module tree; main.rs and tests/ use it as `lazytrack::`
  main.rs            # parse CLI, dispatch to a feature
  cli.rs             # clap definitions only
  compose.rs         # glue between features that must not import each other: ingest, gather for attribution and tidy, daily retention run
  core/              # shared kernel, no feature knowledge
    db.rs            # connection, migrations runner, transactions
    time.rs          # Instant/Day types, day boundary, UTC offset
    config.rs
    ctx.rs           # Ctx, passed to every service
    hash.rs          # stable dedup keys
    error.rs
  sensorlog/         # sensor log contract v1 (line, writer, reader, redact.toml); imports no crate code
  watch/             # `lazytrack watch`: Hyprland socket2, idle, suspend; uses only sensorlog, never the DB
  features/
    tracking/        # manual timer, breaks, notes
    agent/           # agent sessions and turns, topic picks, Today lane (generic)
    claude/          # Claude Code adapter: hook input, transcript tail, ingest
    spool/           # JSONL append + offset-tracked reader
    sensors/         # sensor log consumer: incremental ingest, coverage, focus/away intervals
    matching/        # rules (window kinds, fallback), priority, privacy flags, rules edit
    attribution/     # timeline slices, weighted split, allocations
    tidy/            # tidy a day (pure rows, gap fill) and lock it; overlay and CLI
    review/          # overrides, undo, context hints, Sort tab (swipe cards) and Blocked list
    calendar/        # ICS sources: fetch (curl, conditional GET, private cache), parse (ics.rs only), meetings
    report/          # day/week totals, Markdown/CSV
    export/          # planned (0.4.0): Tracker trait, project sync, aggregation, outbox; trackers/toggl.rs
    setup/           # lazytrack setup watcher|claude: systemd unit, Claude plugin and settings.json deny rule
    retention/       # day locks (`days` table), raw-text expiry of sensor rows and sensor day files; other features expire their own
    health/          # lazytrack doctor and status --line: checks (counts and states only)
    update/          # update check, notice, lazytrack update (via curl and install.sh)
  tui/               # app shell, layout, key routing, theme
migrations/          # NNN_name.sql
claude-plugin/       # hooks.json, bin/ scripts, commands/ (`/track`)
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

1. a second implementation exists or is planned (`Tracker`: Toggl now, others later);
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
```

Window sensors are not adapters behind a trait: each is its own writer of the sensor log contract (`src/sensorlog/`), so a second compositor is a second sensor dir and one entry in `compose::SENSORS`, not a trait. `src/watch/` is the Hyprland one; add a trait there only when a second compositor shares its loop.

Adding another tracker is one new file in `trackers/` plus one match arm in `build`. No code outside `trackers/<name>.rs` may mention that tool's name, URLs or field names.

### Dependency rules

- `core` depends on nothing in `features` or `tui`.
- A feature may use `core` and another feature's `mod.rs` API. It never imports another feature's `store`, `logic` or `model` internals and never queries another feature's tables.
- `tui` composes features' `view` widgets and routes keys. It holds no business logic and no SQL.
- Dependencies point one way: `tracking`, `claude`, `sensors` produce data → `matching` → `attribution` → `review`, `report` → `export`. No cycles.
- `sensorlog` imports nothing from the crate; `watch` imports only `sensorlog`; nothing but `main.rs` names `watch`; no feature uses `sensorlog::Writer`. [`tests/boundaries.rs`](../../tests/boundaries.rs) enforces all four.
- Only `features/calendar/ics.rs` names the ICS crate, so swapping or vendoring it touches one file. Only `features/tidy/model.rs` builds a `UserText`, the type that marks text allowed to leave the day. Both are enforced in the same test file.
- `compose.rs` is the one place that wires features which must not import each other (for example `matching` rules into `claude` and `sensors`, or `calendar` meetings into attribution). Put such glue there, not in a feature.
- Put the decision in `logic.rs` as a pure function that takes data and the current time as arguments. `store.rs`, `service.rs` and `view.rs` stay thin. This is what makes the complex parts testable and the simple parts not worth testing.
- No async runtime. Concurrency is `std::thread` plus `std::sync::mpsc`.

