-- Window rules, context hint and swipe sorting (src/features/matching). Additive only.

-- A fallback rule's window hit ranks below a context hint; privacy flags still apply.
ALTER TABLE rules ADD COLUMN fallback INTEGER NOT NULL DEFAULT 0 CHECK (fallback IN (0, 1));
-- Left out of every view and of `rules edit`; the rule still matches.
ALTER TABLE rules ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0 CHECK (hidden IN (0, 1));
-- Title regex of an `app_title` rule (pattern holds the app glob); NULL otherwise.
ALTER TABLE rules ADD COLUMN title_regex TEXT;
DROP INDEX rules_kind_pattern;
CREATE UNIQUE INDEX rules_kind_pattern_title ON rules(kind, pattern, coalesce(title_regex, ''));

-- The note typed with a context hint.
ALTER TABLE manual_events ADD COLUMN note_id INTEGER REFERENCES notes(id);

-- One answer per sorted card. No text: a rule answer points at its rule, a snooze
-- stores only a hash of the card key.
CREATE TABLE sort_answers (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  answer          TEXT NOT NULL CHECK (answer IN ('work', 'hobby', 'blocked', 'later')),
  rule_id         INTEGER REFERENCES rules(id) ON DELETE CASCADE,
  key_hash        INTEGER,
  snooze_until_ts INTEGER,
  scrub_pending   INTEGER NOT NULL DEFAULT 0,
  created_at_ts   INTEGER NOT NULL,
  -- What a rule answer overwrote, so undo restores it. Ids and flags only; all NULL
  -- when the answer created its rule. prior_flags bits: 1 redact, 2 non_work, 4 fallback.
  prior_topic_id        INTEGER,
  prior_flags           INTEGER,
  prior_confirmed_at_ts INTEGER,
  CHECK ((answer = 'later') = (rule_id IS NULL))
) STRICT;
