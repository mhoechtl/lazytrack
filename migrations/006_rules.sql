CREATE TABLE rules (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL CHECK(kind IN ('cwd', 'git_remote', 'title_regex')),
  pattern TEXT NOT NULL,
  topic_id INTEGER REFERENCES topics(id),
  redact INTEGER NOT NULL DEFAULT 0,    -- drop text, keep duration
  non_work INTEGER NOT NULL DEFAULT 0,  -- never exported
  priority INTEGER NOT NULL DEFAULT 0,  -- unused until the cross-kind table
  created_at INTEGER NOT NULL,          -- UTC unix ms
  confirmed_at INTEGER NOT NULL,        -- UTC unix ms; tie-break for equal patterns
  last_hit INTEGER,
  hits INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX rules_kind_pattern ON rules(kind, pattern);
ALTER TABLE claude_sessions ADD COLUMN git_remote TEXT;
ALTER TABLE claude_sessions ADD COLUMN topic_id INTEGER;
ALTER TABLE claude_sessions ADD COLUMN rule_id INTEGER;
ALTER TABLE claude_sessions ADD COLUMN redact_rule_id INTEGER;
-- Manual picks from the TUI; survive rebuilds of the derived claude_sessions.
CREATE TABLE claude_session_topics (
  session_id TEXT PRIMARY KEY,
  topic_id INTEGER NOT NULL REFERENCES topics(id),
  created_at INTEGER NOT NULL
);
