CREATE TABLE events (
  id INTEGER PRIMARY KEY,
  ts INTEGER NOT NULL,          -- UTC unix ms
  utc_offset INTEGER NOT NULL,  -- seconds
  mono_ts INTEGER,
  boot_id TEXT,
  duration INTEGER,             -- ms
  source TEXT NOT NULL,
  kind TEXT NOT NULL,
  data_json TEXT NOT NULL DEFAULT '{}',  -- spec column list, unchanged
  redacted INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX events_dedup ON events(source, ts, kind, data_json);
