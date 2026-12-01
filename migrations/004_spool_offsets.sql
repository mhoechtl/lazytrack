CREATE TABLE spool_offsets (
  file TEXT PRIMARY KEY,        -- file name inside the spool dir
  inode INTEGER NOT NULL,
  offset INTEGER NOT NULL       -- bytes consumed
);
