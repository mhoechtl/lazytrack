-- Time-range edits laid over the timer intervals. Stored events are never changed;
-- deleting an override restores the original. Rows sharing created_at form one undo batch.
CREATE TABLE overrides (
  id INTEGER PRIMARY KEY,
  start_ts INTEGER NOT NULL,      -- UTC ms
  start_offset INTEGER NOT NULL,  -- seconds east of UTC
  end_ts INTEGER NOT NULL,
  end_offset INTEGER NOT NULL,
  action TEXT NOT NULL CHECK (action IN ('topic', 'break', 'delete')),
  topic_id INTEGER REFERENCES topics(id),
  created_at INTEGER NOT NULL,    -- UTC ms; batch key
  CHECK ((action = 'topic') = (topic_id IS NOT NULL)),
  CHECK (end_ts > start_ts)
);
CREATE INDEX overrides_created_at ON overrides(created_at);
