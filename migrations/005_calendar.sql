-- ICS calendar feeds and their stored occurrences. `url` is secret (feeds carry a
-- token in the path). `title` is raw text and expires like other raw text; `uid` is
-- kept because it is the sync key. `owner_email` lives as long as its source.
CREATE TABLE calendar_sources (
  id               INTEGER PRIMARY KEY,
  kind             TEXT NOT NULL CHECK (kind IN ('url', 'file')),
  url              TEXT NOT NULL,
  etag             TEXT,
  last_modified    TEXT,
  last_attempt_ms  INTEGER,
  last_ok_ms       INTEGER,
  last_status      TEXT,
  owner_email      TEXT,
  created_ms       INTEGER NOT NULL
) STRICT;

-- One row per occurrence. `day` is the tracking day of `start_ms`, computed at sync,
-- so a sync replaces open days only and expiry never depends on the current offset.
CREATE TABLE calendar_events (
  id             INTEGER PRIMARY KEY,
  source_id      INTEGER NOT NULL REFERENCES calendar_sources(id) ON DELETE CASCADE,
  uid            TEXT NOT NULL,
  recurrence_ms  INTEGER,
  start_ms       INTEGER NOT NULL,
  end_ms         INTEGER NOT NULL,
  title          TEXT,
  tentative      INTEGER NOT NULL,
  day            TEXT NOT NULL
) STRICT;

-- One occurrence per day: an edit moving it to another day never touches a locked
-- day's row. A missing RECURRENCE-ID counts as one value (-1), not distinct NULLs.
CREATE UNIQUE INDEX calendar_events_key
  ON calendar_events(source_id, uid, COALESCE(recurrence_ms, -1), day);

CREATE INDEX calendar_events_start ON calendar_events(start_ms);
CREATE INDEX calendar_events_day ON calendar_events(source_id, day);
