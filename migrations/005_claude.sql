CREATE TABLE claude_turns (
  id INTEGER PRIMARY KEY,
  session_id TEXT NOT NULL,
  cwd TEXT NOT NULL,
  branch TEXT,
  start INTEGER NOT NULL,       -- UTC unix ms
  end INTEGER NOT NULL,         -- UTC unix ms
  utc_offset INTEGER NOT NULL,  -- seconds
  source TEXT NOT NULL CHECK(source IN ('transcript', 'hook'))
);
CREATE INDEX claude_turns_start ON claude_turns(start);
CREATE INDEX claude_turns_session ON claude_turns(session_id);
CREATE TABLE claude_sessions (
  session_id TEXT PRIMARY KEY,
  cwd TEXT NOT NULL,
  branch TEXT,
  started_at INTEGER NOT NULL,  -- UTC unix ms
  ended_at INTEGER NOT NULL,    -- UTC unix ms
  active_seconds INTEGER NOT NULL,
  title TEXT
);
CREATE TABLE claude_ingest (
  id INTEGER PRIMARY KEY CHECK(id = 1),
  last_event_id INTEGER NOT NULL
);
