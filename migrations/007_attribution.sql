-- Derived from timer, breaks, claude turns and overrides; rebuilt per open day.
-- Never edited by hand: see src/features/attribution.
CREATE TABLE allocations (
  id INTEGER PRIMARY KEY,
  day TEXT NOT NULL,              -- tracking day, YYYY-MM-DD
  slice_start INTEGER NOT NULL,   -- UTC ms
  slice_end INTEGER NOT NULL,     -- UTC ms
  utc_offset INTEGER NOT NULL,    -- seconds east of UTC at slice_start
  topic_id INTEGER REFERENCES topics(id),  -- NULL = unsorted
  share_seconds INTEGER NOT NULL CHECK (share_seconds >= 0),
  agent_only INTEGER NOT NULL CHECK (agent_only IN (0, 1)),
  evidence TEXT NOT NULL,         -- 'timer', 'override' and/or 'claude:<session_id>'; no raw activity
  CHECK (slice_end > slice_start)
);
CREATE INDEX allocations_day ON allocations(day);
CREATE TABLE blocks (
  id INTEGER PRIMARY KEY,
  day TEXT NOT NULL,
  start_ts INTEGER NOT NULL,      -- UTC ms
  end_ts INTEGER NOT NULL,        -- UTC ms
  utc_offset INTEGER NOT NULL,    -- seconds east of UTC at start_ts
  topic_id INTEGER REFERENCES topics(id),  -- NULL = unsorted
  share_seconds INTEGER NOT NULL CHECK (share_seconds >= 0),
  agent_only INTEGER NOT NULL CHECK (agent_only IN (0, 1)),
  CHECK (end_ts > start_ts)
);
CREATE INDEX blocks_day ON blocks(day);
-- Allow 'drop_agent' (removes agent-only time). SQLite cannot alter a CHECK, so copy
-- the table; ids and created_at (the undo batch key) are kept.
CREATE TABLE overrides_new (
  id INTEGER PRIMARY KEY,
  start_ts INTEGER NOT NULL,      -- UTC ms
  start_offset INTEGER NOT NULL,  -- seconds east of UTC
  end_ts INTEGER NOT NULL,
  end_offset INTEGER NOT NULL,
  action TEXT NOT NULL CHECK (action IN ('topic', 'break', 'delete', 'drop_agent')),
  topic_id INTEGER REFERENCES topics(id),
  created_at INTEGER NOT NULL,    -- UTC ms; batch key
  CHECK ((action = 'topic') = (topic_id IS NOT NULL)),
  CHECK (end_ts > start_ts)
);
INSERT INTO overrides_new(id, start_ts, start_offset, end_ts, end_offset, action, topic_id, created_at)
  SELECT id, start_ts, start_offset, end_ts, end_offset, action, topic_id, created_at FROM overrides;
DROP TABLE overrides;
ALTER TABLE overrides_new RENAME TO overrides;
CREATE INDEX overrides_created_at ON overrides(created_at);
