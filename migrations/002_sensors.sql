-- Sensor logs (src/sensorlog, ingested by src/features/sensors). Additive only.

-- Line id from a sensor log; NULL for every other source. Ingest upserts by it, so a
-- re-read or carried line is a no-op.
ALTER TABLE events ADD COLUMN ext_id TEXT;
CREATE UNIQUE INDEX events_ext_id ON events(source, ext_id) WHERE ext_id IS NOT NULL;

-- Read position per sensor day file. `offset` commits with the rows it produced.
CREATE TABLE sensor_offsets (
  sensor      TEXT NOT NULL,
  file        TEXT NOT NULL,     -- YYYY-MM-DD.jsonl inside sensors/<sensor>/
  inode       INTEGER NOT NULL,
  offset      INTEGER NOT NULL,  -- bytes consumed through the last newline
  tail        INTEGER NOT NULL DEFAULT 0,  -- FNV-1a of the bytes before offset: an inode can be reused
  done        INTEGER NOT NULL DEFAULT 0 CHECK (done IN (0, 1)),         -- old day, fully read: never opened again
  unsupported INTEGER NOT NULL DEFAULT 0 CHECK (unsupported IN (0, 1)),  -- stopped at a newer-contract line
  PRIMARY KEY (sensor, file)
) STRICT;

-- When a sensor was alive, from its pulses and start/stop points.
CREATE TABLE sensor_coverage (
  sensor   TEXT NOT NULL,
  boot_id  TEXT NOT NULL,
  start_ts INTEGER NOT NULL,
  end_ts   INTEGER NOT NULL,
  PRIMARY KEY (sensor, start_ts),
  CHECK (end_ts >= start_ts)
) STRICT;
