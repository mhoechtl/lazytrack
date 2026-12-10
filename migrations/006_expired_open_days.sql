-- Days with nothing to lock (no allocations: off days, Hobby-only days) whose raw text
-- expired by age alone. Kept apart from `days`: such a day has no lock, no frozen copy
-- and no undo batch. A later lock still goes to `days` as usual.
CREATE TABLE expired_open_days (
  day            TEXT PRIMARY KEY,
  expired_at_ts  INTEGER NOT NULL
) STRICT;
