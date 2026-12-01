-- Redacted events keep their rule id forever, so a deleted rule's id must never be
-- handed to a new rule: same columns as 006, plus AUTOINCREMENT.
CREATE TABLE rules_new (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  kind TEXT NOT NULL CHECK(kind IN ('cwd', 'git_remote', 'title_regex')),
  pattern TEXT NOT NULL,
  topic_id INTEGER REFERENCES topics(id),
  redact INTEGER NOT NULL DEFAULT 0,
  non_work INTEGER NOT NULL DEFAULT 0,
  priority INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  confirmed_at INTEGER NOT NULL,
  last_hit INTEGER,
  hits INTEGER NOT NULL DEFAULT 0
);
INSERT INTO rules_new SELECT id, kind, pattern, topic_id, redact, non_work, priority,
  created_at, confirmed_at, last_hit, hits FROM rules;
DROP TABLE rules;
ALTER TABLE rules_new RENAME TO rules;
CREATE UNIQUE INDEX rules_kind_pattern ON rules(kind, pattern);
