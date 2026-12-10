//! `SQLite` connection and migrations.

use std::fs::{self, DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;

use super::error::{Error, Result};
use super::xdg_dir;

/// Wait this long on a locked database before failing.
pub const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);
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

/// Every migration, oldest first. Files live in `migrations/`. Later migrations are
/// additive and numbered from 2; `001_initial` is never edited once released.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "initial",
        sql: include_str!("../../migrations/001_initial.sql"),
    },
    Migration {
        version: 2,
        name: "sensors",
        sql: include_str!("../../migrations/002_sensors.sql"),
    },
    Migration {
        version: 3,
        name: "window_rules",
        sql: include_str!("../../migrations/003_window_rules.sql"),
    },
    Migration {
        version: 4,
        name: "days",
        sql: include_str!("../../migrations/004_days.sql"),
    },
    Migration {
        version: 5,
        name: "calendar",
        sql: include_str!("../../migrations/005_calendar.sql"),
    },
    Migration {
        version: 6,
        name: "expired_open_days",
        sql: include_str!("../../migrations/006_expired_open_days.sql"),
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
/// A pre-release or newer database is refused before anything is created or written.
/// Directories this call creates get mode 0700; an existing parent is never
/// touched. The file always ends up 0600, even if it pre-existed looser.
pub fn open(path: &Path) -> Result<Db> {
    if fs::metadata(path).is_ok_and(|m| m.len() > 0) {
        // Plain read-only: it never checkpoints, so the file and its -wal stay as they are.
        // With a -wal present SQLite may create or update -shm (the shared index, no
        // data); `immutable=1` would avoid that but ignores the -wal, where a dev DB
        // keeps most of its rows.
        let probe = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        check_schema(&probe, path, false)?;
    }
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
    let conn = Connection::open(path)?;
    // Again on the real connection, before the WAL pragma writes: another process may
    // have replaced the file since the probe.
    check_schema(&conn, path, false)?;
    finish(conn)
}

/// Open an existing database read-only, without migrating or creating it. For the
/// hook, which must stay fast and must never block on a writer for long. A database
/// this binary does not know is an error, so callers never read a foreign layout.
pub fn open_read_only(path: &Path) -> Result<Db> {
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(READ_ONLY_BUSY_TIMEOUT)?;
    check_schema(&conn, path, true)?;
    Ok(Db { conn })
}

/// Highest version this binary knows.
fn latest() -> u32 {
    MIGRATIONS.last().map_or(0, |m| m.version)
}

/// Refuse a dev database (version 1 under another name, or tables without
/// `schema_migrations`) and one newer than this binary. `need_schema`: an empty
/// database counts as unknown too (the read-only hook path cannot migrate it).
fn check_schema(conn: &Connection, path: &Path, need_schema: bool) -> Result<()> {
    let has = |name: &str| -> rusqlite::Result<bool> {
        conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n > 0)
    };
    if !has("schema_migrations")? {
        let tables: i64 = conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )?;
        return if tables > 0 || need_schema {
            Err(Error::PreRelease(path.to_path_buf()))
        } else {
            Ok(())
        };
    }
    let dev: i64 = conn.query_row(
        "SELECT count(*) FROM schema_migrations WHERE version = 1 AND name <> 'initial'",
        [],
        |r| r.get(0),
    )?;
    if dev > 0 {
        return Err(Error::PreRelease(path.to_path_buf()));
    }
    let max: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |r| r.get(0),
    )?;
    if max > i64::from(latest()) {
        return Err(Error::NewerSchema(path.to_path_buf()));
    }
    if need_schema && max == 0 {
        return Err(Error::PreRelease(path.to_path_buf()));
    }
    Ok(())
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
           applied_at_ts INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER))
         ) STRICT",
    )?;
    let current: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |r| r.get(0),
    )?;
    let known = migrations.last().map_or(0, |m| m.version);
    if current > i64::from(known) {
        let path = conn.path().unwrap_or_default();
        return Err(Error::NewerSchema(PathBuf::from(path)));
    }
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
    fn open_read_only_never_creates() {
        let base = temp_base();
        let path = base.join("missing.db");
        assert!(open_read_only(&path).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn fresh_open_creates_layout() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        let rows: Vec<(i64, String)> = c
            .prepare("SELECT version, name FROM schema_migrations")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                (1, "initial".to_owned()),
                (2, "sensors".to_owned()),
                (3, "window_rules".to_owned()),
                (4, "days".to_owned()),
                (5, "calendar".to_owned()),
                (6, "expired_open_days".to_owned())
            ]
        );
        for t in [
            "events",
            "batches",
            "topics",
            "manual_events",
            "notes",
            "spool_offsets",
            "rules",
            "overrides",
            "agent_turns",
            "agent_sessions",
            "agent_session_topics",
            "agent_ingest",
            "allocations",
            "blocks",
            "sensor_offsets",
            "sensor_coverage",
            "sort_answers",
            "schema_migrations",
        ] {
            let strict: i64 = c
                .query_row(
                    "SELECT strict FROM pragma_table_list WHERE schema = 'main' AND name = ?1",
                    [t],
                    |r| r.get(0),
                )
                .unwrap_or_else(|_| panic!("missing table {t}"));
            assert_eq!(strict, 1, "{t} not STRICT");
        }
    }

    /// A DB as the dev builds left it: version 1 named `events`.
    fn dev_db(path: &Path, wal: bool) -> Connection {
        let c = Connection::open(path).unwrap();
        if wal {
            c.pragma_update(None, "journal_mode", "WAL").unwrap();
            c.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        }
        c.execute_batch(
            "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER);
             INSERT INTO schema_migrations VALUES (1, 'events', 0), (8, 'rule_ids', 0);
             CREATE TABLE topics(id INTEGER PRIMARY KEY, project TEXT);
             INSERT INTO topics(project) VALUES ('acme');",
        )
        .unwrap();
        c
    }

    fn snapshot(p: &Path) -> (Vec<u8>, u32) {
        (fs::read(p).unwrap(), mode(p))
    }

    fn sidecar(p: &Path, suffix: &str) -> PathBuf {
        PathBuf::from(format!("{}{suffix}", p.display()))
    }

    #[test]
    fn prerelease_db_refused_untouched_delete_mode() {
        let base = temp_base();
        fs::create_dir_all(&base).unwrap();
        let path = base.join("lazytrack.db");
        drop(dev_db(&path, false));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let before = snapshot(&path);
        let list = || {
            let mut v: Vec<_> = fs::read_dir(&base)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            v.sort();
            v
        };
        let files = list();
        assert!(matches!(open(&path), Err(Error::PreRelease(p)) if p == path));
        assert_eq!(snapshot(&path), before);
        assert_eq!(list(), files);
        assert!(!sidecar(&path, "-wal").exists());
        assert!(!sidecar(&path, "-shm").exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn prerelease_db_refused_untouched_wal_mode() {
        let base = temp_base();
        let (src, dst) = (base.join("src"), base.join("dst"));
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        let writer = dev_db(&src.join("lazytrack.db"), true);
        // Copy while the writer is open, so the data sits only in -wal.
        for f in ["lazytrack.db", "lazytrack.db-wal"] {
            fs::copy(src.join(f), dst.join(f)).unwrap();
        }
        drop(writer);
        let path = dst.join("lazytrack.db");
        let wal = sidecar(&path, "-wal");
        assert!(fs::metadata(&wal).unwrap().len() > 0);
        let (db_before, wal_before) = (snapshot(&path), fs::read(&wal).unwrap());
        assert!(matches!(open(&path), Err(Error::PreRelease(_))));
        assert_eq!(snapshot(&path), db_before);
        assert_eq!(fs::read(&wal).unwrap(), wal_before);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn tables_without_schema_migrations_refused() {
        let base = temp_base();
        fs::create_dir_all(&base).unwrap();
        let path = base.join("lazytrack.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE events(id INTEGER)")
            .unwrap();
        assert!(matches!(open(&path), Err(Error::PreRelease(_))));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn newer_db_refused() {
        let base = temp_base();
        let path = base.join("lazytrack.db");
        drop(open(&path).unwrap());
        Connection::open(&path)
            .unwrap()
            .execute(
                "INSERT INTO schema_migrations(version, name) VALUES (99, 'future')",
                [],
            )
            .unwrap();
        assert!(matches!(open(&path), Err(Error::NewerSchema(_))));
        assert!(matches!(open_read_only(&path), Err(Error::NewerSchema(_))));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn read_only_open_refuses_prerelease() {
        let base = temp_base();
        fs::create_dir_all(&base).unwrap();
        let path = base.join("lazytrack.db");
        drop(dev_db(&path, false));
        assert!(matches!(open_read_only(&path), Err(Error::PreRelease(_))));
        drop(open(&base.join("ok.db")).unwrap());
        assert!(open_read_only(&base.join("ok.db")).is_ok());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn events_id_never_reused() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        c.execute_batch(
            "INSERT INTO events(ts, utc_offset, source, kind, dedup) VALUES (1, 0, 's', 'k', 1), (2, 0, 's', 'k', 2);
             DELETE FROM events WHERE id = 2;
             INSERT INTO events(ts, utc_offset, source, kind, dedup) VALUES (3, 0, 's', 'k', 3);",
        )
        .unwrap();
        assert_eq!(count(c, "SELECT max(id) FROM events"), 3);
    }

    #[test]
    fn topic_names_unique_case_insensitive() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        c.execute(
            "INSERT INTO topics(name, created_at_ts) VALUES ('Acme', 0)",
            [],
        )
        .unwrap();
        assert!(
            c.execute(
                "INSERT INTO topics(name, created_at_ts) VALUES ('acme', 0)",
                []
            )
            .is_err()
        );
    }

    /// What a TEXT column may hold. Agent-facing output may read `Struct` and `Label`
    /// columns only; `Raw` is activity that never leaves the machine.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Class {
        /// Ids, enums, dates: no user or activity text.
        Struct,
        /// Text the user typed on purpose and expects to export.
        Label,
        /// Captured activity: titles, paths, branches, remotes, patterns.
        Raw,
    }

    /// Every TEXT column of the schema. A new TEXT column fails the test below until
    /// it is classified here. `events.stream` is Raw although it holds a session id
    /// today: later sources put a shell tty or a window address there. The
    /// `session_id` columns only ever hold an agent's opaque id, so they are Struct.
    const TEXT_COLUMNS: &[(&str, &str, Class)] = &[
        ("events", "boot_id", Class::Struct),
        ("events", "source", Class::Struct),
        ("events", "kind", Class::Struct),
        ("events", "stream", Class::Raw),
        ("events", "data_json", Class::Raw),
        ("topics", "name", Class::Label),
        ("topics", "client", Class::Label),
        ("manual_events", "kind", Class::Struct),
        ("notes", "text", Class::Label),
        ("spool_offsets", "file", Class::Struct),
        ("rules", "kind", Class::Struct),
        ("rules", "pattern", Class::Raw),
        ("rules", "note_regex", Class::Raw),
        ("rules", "title_regex", Class::Raw),
        ("sort_answers", "answer", Class::Struct),
        ("overrides", "action", Class::Struct),
        ("agent_turns", "agent", Class::Struct),
        ("agent_turns", "session_id", Class::Struct),
        ("agent_turns", "source", Class::Struct),
        ("agent_turns", "branch", Class::Raw),
        ("agent_sessions", "agent", Class::Struct),
        ("agent_sessions", "session_id", Class::Struct),
        ("agent_sessions", "cwd", Class::Raw),
        ("agent_sessions", "branch", Class::Raw),
        ("agent_sessions", "git_remote", Class::Raw),
        ("agent_sessions", "title", Class::Raw),
        ("agent_session_topics", "agent", Class::Struct),
        ("agent_session_topics", "session_id", Class::Struct),
        ("agent_ingest", "agent", Class::Struct),
        ("allocations", "day", Class::Struct),
        // Only `timer`, `override` and `agent:<agent>:<session_id>`.
        ("allocations", "evidence", Class::Struct),
        ("blocks", "day", Class::Struct),
        ("schema_migrations", "name", Class::Struct),
        // Sensor line ids, names and boot ids: no raw activity.
        ("events", "ext_id", Class::Struct),
        ("sensor_offsets", "sensor", Class::Struct),
        ("sensor_offsets", "file", Class::Struct),
        ("sensor_coverage", "sensor", Class::Struct),
        ("sensor_coverage", "boot_id", Class::Struct),
        ("days", "day", Class::Struct),
        // Frozen tidied day: topic names, notes and branch notes. Branch notes come from
        // branch names; they are user-visible tidy text by decision and stay with the day.
        ("days", "clean_json", Class::Label),
        // The feed URL often carries a token; uid, title and owner email are feed text.
        ("calendar_sources", "kind", Class::Struct),
        ("calendar_sources", "url", Class::Raw),
        ("calendar_sources", "etag", Class::Struct),
        ("calendar_sources", "last_modified", Class::Struct),
        ("calendar_sources", "last_status", Class::Struct),
        ("calendar_sources", "owner_email", Class::Raw),
        ("calendar_events", "uid", Class::Raw),
        ("calendar_events", "title", Class::Raw),
        ("calendar_events", "day", Class::Struct),
        ("expired_open_days", "day", Class::Struct),
    ];

    #[test]
    fn every_text_column_is_classified() {
        let db = open_in_memory().unwrap();
        let c = db.conn();
        let mut found: Vec<(String, String)> = c
            .prepare(
                "SELECT m.name, p.name FROM sqlite_master m, pragma_table_info(m.name) p
                 WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%'
                   AND p.type IN ('TEXT', 'ANY', 'BLOB')",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        found.sort();
        let mut listed: Vec<(String, String)> = TEXT_COLUMNS
            .iter()
            .map(|(t, col, _)| ((*t).to_owned(), (*col).to_owned()))
            .collect();
        listed.sort();
        for col in &found {
            assert!(listed.contains(col), "unclassified TEXT column {col:?}");
        }
        for col in &listed {
            assert!(
                found.contains(col),
                "classified column {col:?} does not exist"
            );
        }
        // D16, amended by D38: a turn may keep its branch (it can differ from the
        // session's), never a copy of the session's cwd, title or remote.
        let raw: Vec<_> = TEXT_COLUMNS
            .iter()
            .filter(|(t, c, k)| *k == Class::Raw && *t == "agent_turns" && *c != "branch")
            .collect();
        assert!(raw.is_empty(), "agent_turns keeps no other raw text (D16)");
    }
}
