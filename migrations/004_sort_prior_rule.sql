-- What a sort answer overwrote, so undo restores it (src/features/review). Ids and
-- flags only, no text. All NULL: the answer created its rule (undo deletes it).
ALTER TABLE sort_answers ADD COLUMN prior_topic_id INTEGER;
-- Bits: 1 redact, 2 non_work, 4 fallback.
ALTER TABLE sort_answers ADD COLUMN prior_flags INTEGER;
ALTER TABLE sort_answers ADD COLUMN prior_confirmed_at_ts INTEGER;
