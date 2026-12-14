-- Locked days (D20). `batch_id` ties the lock to its undo batch; undoing the lock
-- deletes the batch and the row follows through ON DELETE CASCADE.
CREATE TABLE days (
  day            TEXT PRIMARY KEY,
  locked_at_ts   INTEGER NOT NULL,
  expired_at_ts  INTEGER,
  clean_json     TEXT NOT NULL,
  batch_id       INTEGER NOT NULL REFERENCES batches(id) ON DELETE CASCADE
) STRICT;

-- Once raw text expired, the lock can no longer be undone.
CREATE TRIGGER days_no_unlock_after_expiry BEFORE DELETE ON batches
WHEN EXISTS (SELECT 1 FROM days WHERE batch_id = OLD.id AND expired_at_ts IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'locked day expired'); END;
