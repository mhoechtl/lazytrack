CREATE TABLE topics (
  id INTEGER PRIMARY KEY,
  tracker TEXT,               -- NULL = local topic typed by the user
  workspace_id TEXT,
  external_id TEXT,
  client TEXT,
  project TEXT NOT NULL,      -- display name of a local topic
  active INTEGER NOT NULL DEFAULT 1
);
CREATE UNIQUE INDEX topics_local_name ON topics(lower(project)) WHERE tracker IS NULL;
CREATE INDEX events_source_ts ON events(source, ts);
