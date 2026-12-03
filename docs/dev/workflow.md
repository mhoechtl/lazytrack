# Workflow

## Workflow per issue

Work is tracked in GitHub issues; [ROADMAP.md](../../ROADMAP.md) says which come next.

1. Read the issue, its roadmap entry and the design sections they name.
2. Plan with superpowers: `superpowers:brainstorming` if the issue leaves a product question open, then `superpowers:writing-plans`. Do not write code before the plan exists.
3. Build with `superpowers:test-driven-development`. Write whatever tests help you build.
4. Verify with `superpowers:verification-before-completion`: run `mise run check` and the issue's acceptance checks, and show the output.
5. **Prune** (next section).
6. Close the issue from the commit or pull request (`Fixes #N`). If the work finishes a roadmap item, update `ROADMAP.md` in the same commit. If the build changed a design decision, update `lazy-track-design.md` in the same commit.

One issue per branch. Do not start work from a later issue inside an earlier one.

## Prune after an issue is fully implemented

TDD leaves scaffolding tests behind. Once the issue's acceptance checks pass, go through every test the issue added and delete the ones that no longer earn their keep. This is a required step, done as its own commit: `test: prune #<issue>`.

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
