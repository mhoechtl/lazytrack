# 07 Spool: append and offset-tracked reader · M

**Goal:** short-lived writers (hooks) can record events in a few milliseconds without touching the database, and no event is ever lost or duplicated.

**Design refs:** D6, D7, §4 (how they communicate).

## Scope

- Feature `spool`.
- Writer: `append(source, event)` writes one JSON line with a single `write` call (`O_APPEND`) to `~/.local/share/lazytrack/spool/<source>.jsonl`; directory 0700, files 0600. No DB access, no locks.
- `lt event <source>`: reads JSON on stdin, adds `ts`, appends. Prints nothing on stdout, always exits 0, even on malformed input or an unwritable directory.
- Reader: for each spool file, read from the stored byte offset, parse complete lines only, insert events, and store the new offset **in the same transaction**. `spool_offsets(file, inode, offset)`.
- An unterminated last line is left for the next pass. A corrupt complete line is skipped and counted.
- A SQLite unique index on the event's own columns (`source, ts, kind, data_json`) makes re-delivery harmless; no hashing crate.
- Rotation: once a file is fully consumed and larger than a threshold, rename it away and delete it; detect the new inode.
- The reader runs at the start of every `lt` invocation that opens the DB. (`lt watch` will call it every minute in ticket 12.)

## Out of scope

Any specific event schema. The Claude hook itself.

## Acceptance

- 1,000 concurrent `lt event test` processes produce exactly 1,000 events.
- Killing the reader at any point and rerunning it yields the same final events.
- `lt event` median runtime under 10 ms on this machine; with the spool directory removed it still exits 0 and prints nothing.

## Tests worth keeping after prune

- Partial last line; crash between insert and offset update (simulated by a failed transaction); duplicate delivery; rotation while a writer appends; file truncated or replaced behind the reader; corrupt line in the middle.

**Depends on:** 02.
