# lazytrack

Terminal time tracker in Rust. Binary: `lazytrack`. Design: `lazy-track-design.md`. Planned work: `ROADMAP.md`; work items are GitHub issues.

## The one rule

**Every feature must make time tracking lazier.** If a change adds a step, a prompt, a setting, or something the user must remember, stop and raise it before building it. This outranks every other guideline here.

Second rule: raw activity (window titles, URLs, prompts, session titles) never leaves the machine and never reaches an LLM.

## Docs: read the one you need, when you need it

| Doc | Read before |
|---|---|
| [docs/dev/architecture.md](docs/dev/architecture.md) | adding a module or feature, crossing a feature boundary, TUI work, adding a trait or adapter |
| [docs/dev/code-rules.md](docs/dev/code-rules.md) | writing any Rust code |
| [docs/dev/dependencies.md](docs/dev/dependencies.md) | adding, removing or bumping a crate (has the ledger) |
| [docs/dev/toolchain.md](docs/dev/toolchain.md) | touching `mise.toml`, lints, CI, hooks; searching the code with graphify |
| [docs/dev/version-control.md](docs/dev/version-control.md) | committing, branching, releasing, bumping the version |
| [docs/dev/workflow.md](docs/dev/workflow.md) | starting or finishing an issue (plan, TDD, verify, prune) |

Always: `mise run check` passes before every commit. Commits follow Conventional Commits.

## Docs never duplicate code

Code is the source of truth. Docs explain *why* and *where*, never restate *what* the code already says.

- Do not copy values (constants, defaults, versions, lint levels, task commands, schema columns, config keys) into docs. Link to the file, e.g. "see `DAY_START` in [`src/core/time.rs`](src/core/time.rs)". A value written in two places will drift.
- When code needs explaining, write a doc comment on the item, not a paragraph in `docs/`.
- When you change code that a doc describes, fix or delete the doc in the same commit. When you find a doc that restates code, replace it with a link.

## graphify

This project has a knowledge graph at graphify-out/ with god nodes, community structure, and cross-file relationships.

Rules:
- For codebase questions, first run `graphify query "<question>"` when graphify-out/graph.json exists. Use `graphify path "<A>" "<B>"` for relationships and `graphify explain "<concept>"` for focused concepts. These return a scoped subgraph, usually much smaller than GRAPH_REPORT.md or raw grep output.
- If graphify-out/wiki/index.md exists, use it for broad navigation instead of raw source browsing.
- Read graphify-out/GRAPH_REPORT.md only for broad architecture review or when query/path/explain do not surface enough context.
- After modifying code, run `graphify update .` to keep the graph current (AST-only, no API cost).
