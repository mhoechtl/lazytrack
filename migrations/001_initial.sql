-- lazytrack v0.2.0 initial schema. Later migrations are additive and numbered from 2.
-- Conventions: every table STRICT; *_ts = UTC unix ms; *_offset = seconds east of UTC;
-- durations carry their unit (_ms, _s). Open sets (agent, rule kind, override action,
-- manual event kind, turn source) are validated in Rust, never by CHECK, so a new value
-- never needs a table copy.

-- Raw sensor and hook rows. AUTOINCREMENT: ingest reads id > watermark and the privacy
-- scrub deletes rows, so an id must never be handed out twice.
CREATE TABLE events (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  ts             INTEGER NOT NULL,
  utc_offset     INTEGER NOT NULL,
  mono_ts        INTEGER,
  boot_id        TEXT,
  duration_ms    INTEGER,
  source         TEXT NOT NULL,
  kind           TEXT NOT NULL,
  stream         TEXT,                         -- sub-stream of a source, e.g. agent session id
  data_json      TEXT NOT NULL DEFAULT '{}',   -- raw activity: never exported
  text_state     INTEGER NOT NULL DEFAULT 0 CHECK (text_state IN (0, 1, 2)),  -- 0 as captured, 1 redacted, 2 expired
  redact_rule_id INTEGER,                      -- no FK: kept after the rule is deleted
  dedup          INTEGER NOT NULL              -- hash of source, kind, data_json (src/core/hash.rs)
) STRICT;
CREATE UNIQUE INDEX events_dedup ON events(source, ts, kind, dedup);
CREATE INDEX events_stream ON events(source, stream, ts);

-- One user edit; undo removes the newest batch and every row that carries its id.
CREATE TABLE batches (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  created_at_ts INTEGER NOT NULL
) STRICT;

CREATE TABLE topics (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,  -- referenced forever: archive, never delete
  name          TEXT NOT NULL,
  client        TEXT,
  active        INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
  created_at_ts INTEGER NOT NULL,
  -- Set by a merge (archived too): the name still resolves, to this topic. Always the
  -- final target; a later merge repoints, so no chains (D21).
  merged_into   INTEGER REFERENCES topics(id)
) STRICT;
CREATE UNIQUE INDEX topics_name ON topics(lower(name));

-- Timer input typed by the user: never scrubbed, never expired.
CREATE TABLE manual_events (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  ts            INTEGER NOT NULL,
  utc_offset    INTEGER NOT NULL,
  kind          TEXT NOT NULL,
  topic_id      INTEGER REFERENCES topics(id),
  end_ts        INTEGER,
  batch_id      INTEGER REFERENCES batches(id),  -- NULL = not undoable
  created_at_ts INTEGER NOT NULL                 -- differs from ts for back-dated input
) STRICT;
CREATE INDEX manual_events_ts ON manual_events(ts);

-- User text that agents may read; kept out of events.data_json, which they must not.
CREATE TABLE notes (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  ts            INTEGER NOT NULL,
  utc_offset    INTEGER NOT NULL,
  text          TEXT NOT NULL,
  created_at_ts INTEGER NOT NULL
) STRICT;
CREATE INDEX notes_ts ON notes(ts);

CREATE TABLE spool_offsets (
  file   TEXT PRIMARY KEY,    -- file name inside the spool dir
  inode  INTEGER NOT NULL,
  offset INTEGER NOT NULL     -- bytes consumed
) STRICT;

-- Redacted events keep their rule id forever: AUTOINCREMENT.
CREATE TABLE rules (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  kind            TEXT NOT NULL,
  pattern         TEXT NOT NULL,
  topic_id        INTEGER REFERENCES topics(id),
  redact          INTEGER NOT NULL DEFAULT 0 CHECK (redact IN (0, 1)),    -- drop text, keep duration
  non_work        INTEGER NOT NULL DEFAULT 0 CHECK (non_work IN (0, 1)),  -- never exported
  priority        INTEGER NOT NULL DEFAULT 0,
  created_at_ts   INTEGER NOT NULL,
  confirmed_at_ts INTEGER NOT NULL,   -- tie-break for equal patterns
  note_regex      TEXT,               -- branch note override (src/features/matching); NULL = default
  last_hit_ts     INTEGER,
  hits            INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE UNIQUE INDEX rules_kind_pattern ON rules(kind, pattern);

-- Time-range edits laid over the timer intervals; deleting one restores the original.
CREATE TABLE overrides (
  id           INTEGER PRIMARY KEY,
  start_ts     INTEGER NOT NULL,
  start_offset INTEGER NOT NULL,
  end_ts       INTEGER NOT NULL,
  end_offset   INTEGER NOT NULL,
  action       TEXT NOT NULL,
  topic_id     INTEGER REFERENCES topics(id),
  batch_id     INTEGER NOT NULL REFERENCES batches(id),
  CHECK (action <> 'topic' OR topic_id IS NOT NULL),
  CHECK (end_ts > start_ts)
) STRICT;
CREATE INDEX overrides_batch ON overrides(batch_id);

-- Agent turns, derived from events on ingest. cwd lives on the session only; branch is
-- the one checked out during the turn (raw activity: never exported; NULL when redacted).
CREATE TABLE agent_turns (
  id         INTEGER PRIMARY KEY,
  agent      TEXT NOT NULL,
  session_id TEXT NOT NULL,
  start_ts   INTEGER NOT NULL,
  end_ts     INTEGER NOT NULL,
  utc_offset INTEGER NOT NULL,
  source     TEXT NOT NULL,         -- transcript or hook
  branch     TEXT
) STRICT;
CREATE INDEX agent_turns_start ON agent_turns(start_ts);
CREATE INDEX agent_turns_session ON agent_turns(agent, session_id);

-- Derived per session; title, cwd, branch and git_remote are raw activity: never exported.
-- topic_id, rule_id and redact_rule_id have no FK: rebuilt on every ingest, and a rule
-- or topic may be gone by then (a redacted session keeps its rule id forever).
CREATE TABLE agent_sessions (
  agent          TEXT NOT NULL,
  session_id     TEXT NOT NULL,
  cwd            TEXT,              -- NULL when redacted or unknown
  branch         TEXT,
  git_remote     TEXT,
  started_at_ts  INTEGER NOT NULL,
  ended_at_ts    INTEGER NOT NULL,
  active_ms      INTEGER NOT NULL,
  title          TEXT,
  topic_id       INTEGER,
  rule_id        INTEGER,
  redact_rule_id INTEGER,
  PRIMARY KEY (agent, session_id)
) STRICT;

-- Manual picks from the TUI; survive rebuilds of agent_sessions.
CREATE TABLE agent_session_topics (
  agent         TEXT NOT NULL,
  session_id    TEXT NOT NULL,
  topic_id      INTEGER NOT NULL REFERENCES topics(id),
  created_at_ts INTEGER NOT NULL,
  PRIMARY KEY (agent, session_id)
) STRICT;

CREATE TABLE agent_ingest (
  agent         TEXT PRIMARY KEY,
  last_event_id INTEGER NOT NULL
) STRICT;

-- allocations and blocks are a cache for every day: any later migration may drop and
-- rebuild them. Never edited by hand: see src/features/attribution.
CREATE TABLE allocations (
  id             INTEGER PRIMARY KEY,
  day            TEXT NOT NULL,     -- tracking day, YYYY-MM-DD
  slice_start_ts INTEGER NOT NULL,
  slice_end_ts   INTEGER NOT NULL,
  utc_offset     INTEGER NOT NULL,
  topic_id       INTEGER REFERENCES topics(id),  -- NULL = unsorted
  share_s        INTEGER NOT NULL CHECK (share_s >= 0),
  agent_only     INTEGER NOT NULL CHECK (agent_only IN (0, 1)),
  evidence       TEXT NOT NULL,     -- 'timer', 'override', 'agent:<agent>:<session_id>'; no raw activity
  CHECK (slice_end_ts > slice_start_ts)
) STRICT;
CREATE INDEX allocations_day ON allocations(day);

CREATE TABLE blocks (
  id         INTEGER PRIMARY KEY,
  day        TEXT NOT NULL,
  start_ts   INTEGER NOT NULL,
  end_ts     INTEGER NOT NULL,
  utc_offset INTEGER NOT NULL,
  topic_id   INTEGER REFERENCES topics(id),
  share_s    INTEGER NOT NULL CHECK (share_s >= 0),
  agent_only INTEGER NOT NULL CHECK (agent_only IN (0, 1)),
  CHECK (end_ts > start_ts)
) STRICT;
CREATE INDEX blocks_day ON blocks(day);
