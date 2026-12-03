# 27 Notes shown inline in Today · S

**Goal:** see what a block was about without opening a report.

**Design refs:** ticket 04, 05.

## Scope

- Today rows show their notes after the topic, dimmed, truncated to the row width; several notes joined with ` · `.
- Same block assignment as the report (densest covering block).

## Out of scope

Editing notes.

## Acceptance

- A note at 9:30 shows on the row covering 9:30 and nowhere else.
- Long notes never wrap or push columns.

## Tests worth keeping after prune

- Render snapshot: row with zero, one, several notes; narrow terminal.

**Depends on:** 05.
