//! `SQLite` connection and migrations.

use std::fs::{self, DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;

use super::error::{Error, Result};
use super::xdg_dir;

/// Wait this long on a locked database before failing.
const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);
/// The hook gives up on a locked database quickly; the drain redacts later anyway.
const READ_ONLY_BUSY_TIMEOUT: Duration = Duration::from_millis(50);

/// An open database. The connection is private so callers go through accessors.
pub struct Db {
    conn: Connection,
}

impl Db {
    #[must_use]
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

/// One schema step, applied in `version` order and never edited after commit.
pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Every migration, oldest first. Files live in `migrations/`.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "events",
        sql: include_str!("../../migrations/001_events.sql"),
    },
    Migration {
        version: 2,
        name: "topics",
        sql: include_str!("../../migrations/002_topics.sql"),
    },
    Migration {
        version: 3,
        name: "overrides",
        sql: include_str!("../../migrations/003_overrides.sql"),
    },
    Migration {
        version: 4,
        name: "spool_offsets",
        sql: include_str!("../../migrations/004_spool_offsets.sql"),
    },
    Migration {
        version: 5,
        name: "claude",
        sql: include_str!("../../migrations/005_claude.sql"),
    },
    Migration {
        version: 6,
        name: "rules",
        sql: include_str!("../../migrations/006_rules.sql"),
    },
    Migration {
        version: 7,
        name: "attribution",
        sql: include_str!("../../migrations/007_attribution.sql"),
    },
    Migration {
        version: 8,
        name: "rule_ids",
        sql: include_str!("../../migrations/008_rule_ids.sql"),
    },
];

/// Default database location under `XDG_DATA_HOME`, falling back to `$HOME/.local/share`.
pub fn default_path() -> Result<PathBuf> {
    let base = xdg_dir(
        std::env::var_os("XDG_DATA_HOME"),
        std::env::var_os("HOME"),
        ".local/share",
    )?;
    Ok(base.join("lazytrack").join("lazytrack.db"))
}

/// The `--db` flag wins over the default location.
pub fn resolve_path(cli_db: Option<&Path>) -> Result<PathBuf> {
    match cli_db {
        Some(p) => Ok(p.to_path_buf()),
        None => default_path(),
    }
}

/// Open (creating if needed) the database at `path`, then migrate it.
///
/// Directories this call creates get mode 0700; an existing parent is never
/// touched. The file always ends up 0600, even if it pre-existed looser.
pub fn open(path: &Path) -> Result<Db> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    finish(Connection::open(path)?)
}

/// Open an existing database read-only, without migrating or creating it. For the
/// hook, which must stay fast and must never block on a writer for long.
pub fn open_read_only(path: &Path) -> Result<Db> {
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(READ_ONLY_BUSY_TIMEOUT)?;
    Ok(Db { conn })
}

/// In-memory database with the same pragmas and migrations as [`open`].
pub fn open_in_memory() -> Result<Db> {
    finish(Connection::open_in_memory()?)
}

fn finish(mut conn: Connection) -> Result<Db> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    // Zero freed pages so scrubbed titles do not linger in the file.
    conn.pragma_update(None, "secure_delete", true)?;
    migrate(&mut conn, MIGRATIONS)?;
    Ok(Db { conn })
}

/// Apply every migration not yet recorded, each in its own transaction.
/// Returns how many were applied.
pub fn migrate(conn: &mut Connection, migrations: &[Migration]) -> Result<usize> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations(
           version INTEGER PRIMARY KEY,
           name TEXT NOT NULL,
           applied_at INTEGER NOT NULL DEFAULT (unixepoch())
         )",
    )?;
    let current: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |r| r.get(0),
    )?;
    let mut applied = 0;
    for m in migrations.iter().filter(|m| i64::from(m.version) > current) {
        let step = |conn: &mut Connection| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            tx.execute_batch(m.sql)?;
            tx.execute(
                "INSERT INTO schema_migrations(version, name) VALUES (?1, ?2)",
                (m.version, m.name),
            )?;
            tx.commit()
        };
        step(conn).map_err(|source| Error::Migration {
            name: format!("{:03}_{}", m.version, m.name),
            source,
        })?;
        applied += 1;
    }
    Ok(applied)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::error::Error;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn temp_base() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("lt-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    fn count(c: &Connection, sql: &str) -> i64 {
        c.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn migrate_applies_once() {
        let mut c = Connection::open_in_memory().unwrap();
        let n = MIGRATIONS.len();
        assert_eq!(migrate(&mut c, MIGRATIONS).unwrap(), n);
        assert_eq!(migrate(&mut c, MIGRATIONS).unwrap(), 0);
        assert_eq!(
            count(&c, "SELECT count(*) FROM schema_migrations"),
            i64::try_from(n).unwrap()
        );
    }

    #[test]
    fn failing_migration_rolls_back() {
        let mut c = Connection::open_in_memory().unwrap();
        let ms = [
            Migration {
                version: 1,
                name: "ok",
                sql: "CREATE TABLE a(x)",
            },
            Migration {
                version: 2,
                name: "bad",
                sql: "CREATE TABLE b(x); INSERT INTO nope VALUES(1);",
            },
        ];
        let err = migrate(&mut c, &ms).unwrap_err();
        assert!(matches!(&err, Error::Migration { name, .. } if name == "002_bad"));
        assert_eq!(
            count(&c, "SELECT count(*) FROM sqlite_master WHERE name = 'b'"),
            0
        );
        assert_eq!(count(&c, "SELECT max(version) FROM schema_migrations"), 1);
    }

    #[test]
    fn open_creates_file_0600_dir_0700() {
        let base = temp_base();
        let path = base.join("sub").join("lazytrack.db");
        open(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&base.join("sub")), 0o700);
        assert_eq!(mode(&base), 0o700);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn open_tightens_existing_file() {
        let base = temp_base();
        fs::create_dir_all(&base).unwrap();
        let path = base.join("lazytrack.db");
        fs::write(&path, b"").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        open(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn existing_parent_untouched() {
        let base = temp_base();
        fs::create_dir_all(&base).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
        open(&base.join("lazytrack.db")).unwrap();
        assert_eq!(mode(&base), 0o755);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn open_twice_applies_once() {
        let base = temp_base();
        let path = base.join("lazytrack.db");
        drop(open(&path).unwrap());
        let db = open(&path).unwrap();
        assert_eq!(
            count(db.conn(), "SELECT count(*) FROM schema_migrations"),
            i64::try_from(MIGRATIONS.len()).unwrap()
        );
        drop(db);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn events_dedup_index() {
        let db = open_in_memory().unwrap();
        for _ in 0..2 {
            db.conn()
                .execute(
                    "INSERT OR IGNORE INTO events(ts, utc_offset, source, kind, data_json) \
                     VALUES (?1, 0, ?2, ?3, ?4)",
                    (1_i64, "s", "k", "{}"),
                )
                .unwrap();
        }
        assert_eq!(count(db.conn(), "SELECT count(*) FROM events"), 1);
    }

    #[test]
    fn open_read_only_never_creates() {
        let base = temp_base();
        let path = base.join("missing.db");
        assert!(open_read_only(&path).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn local_topic_names_unique_case_insensitive() {
        let db = open_in_memory().unwrap();
        db.conn()
            .execute("INSERT INTO topics(project) VALUES ('Acme')", [])
            .unwrap();
        assert!(
            db.conn()
                .execute("INSERT INTO topics(project) VALUES ('acme')", [])
                .is_err()
        );
    }

    #[test]
    fn overrides_survive_attribution_migration() {
        let mut c = Connection::open_in_memory().unwrap();
        migrate(&mut c, &MIGRATIONS[..6]).unwrap();
        c.execute_batch(
            "INSERT INTO overrides(id, start_ts, start_offset, end_ts, end_offset, action, created_at) \
             VALUES (42, 1, 0, 2, 0, 'break', 77)",
        )
        .unwrap();
        migrate(&mut c, MIGRATIONS).unwrap();
        assert_eq!(
            count(&c, "SELECT created_at FROM overrides WHERE id = 42"),
            77
        );
        c.execute_batch(
            "INSERT INTO overrides(start_ts, start_offset, end_ts, end_offset, action, created_at) \
             VALUES (1, 0, 2, 0, 'drop_agent', 78)",
        )
        .unwrap();
    }

    #[test]
    fn deleted_rule_id_is_never_reused() {
        let mut c = Connection::open_in_memory().unwrap();
        migrate(&mut c, &MIGRATIONS[..7]).unwrap();
        c.execute_batch(
            "INSERT INTO rules(id, kind, pattern, redact, created_at, confirmed_at) \
             VALUES (3, 'title_regex', 'x', 1, 1, 1)",
        )
        .unwrap();
        migrate(&mut c, MIGRATIONS).unwrap();
        assert_eq!(count(&c, "SELECT redact FROM rules WHERE id = 3"), 1);
        c.execute_batch(
            "DELETE FROM rules WHERE id = 3; \
             INSERT INTO rules(kind, pattern, created_at, confirmed_at) VALUES ('cwd', 'y', 2, 2)",
        )
        .unwrap();
        assert_eq!(count(&c, "SELECT id FROM rules"), 4);
    }
}
