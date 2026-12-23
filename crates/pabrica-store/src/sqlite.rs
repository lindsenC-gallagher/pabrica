//! The SQLite store: one connection behind a mutex. Owned by stream S1.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use pabrica_core::Timestamp;
use rusqlite::{Connection, OptionalExtension, Params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::StoreError;
use crate::migrations::{MIGRATIONS, migrate};

/// The pabrica database. Cheap to clone; every clone shares one connection.
///
/// Calls are synchronous and short. From async code, run them on a blocking thread.
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").finish_non_exhaustive()
    }
}

impl Store {
    /// Opens (or creates) the database file in WAL mode and runs migrations.
    pub fn open(path: &Path) -> Result<Store, StoreError> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)
                .map_err(|e| StoreError::Other(format!("create {}: {e}", dir.display())))?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
        backup_before_migration(&conn, path)?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Self::init(conn)
    }

    /// A consistent copy of the open database at `dest` (`VACUUM INTO`), never a plain file copy.
    pub fn backup_to(&self, dest: &Path) -> Result<(), StoreError> {
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| StoreError::Other(format!("create {}: {e}", dir.display())))?;
        }
        if dest.exists() {
            std::fs::remove_file(dest)
                .map_err(|e| StoreError::Other(format!("replace {}: {e}", dest.display())))?;
        }
        let to = dest.to_string_lossy().into_owned();
        self.read(|c| Ok(c.execute("VACUUM INTO ?1", [to]).map(|_| ())?))
    }

    /// `PRAGMA integrity_check`'s complaints; empty when the database is sound.
    pub fn integrity_problems(&self) -> Result<Vec<String>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare("PRAGMA integrity_check")?;
            let rows = st.query_map([], |r| r.get::<_, String>(0))?;
            let found = rows.collect::<Result<Vec<_>, _>>()?;
            Ok(found.into_iter().filter(|r| r != "ok").collect())
        })
    }

    /// An in-memory database, for tests.
    pub fn open_in_memory() -> Result<Store, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Store, StoreError> {
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        migrate(&mut conn, MIGRATIONS)?;
        Ok(Store {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        // A panic mid-call leaves SQLite consistent (the transaction rolls back), so carry on.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn read<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        f(&self.lock())
    }

    /// Runs `f` in one savepoint: entity, its links and its search line change together.
    /// Inside [`batch`](Self::batch) it nests in the batch's transaction.
    pub(crate) fn write<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let mut conn = self.lock();
        let sp = conn.savepoint()?;
        let out = f(&sp)?;
        sp.commit()?;
        Ok(out)
    }

    /// Runs `f` in one transaction, so a crash keeps all of its writes or none.
    /// A write that fails inside is rolled back alone; the rest still commit.
    pub fn batch<T>(&self, f: impl FnOnce(&Store) -> T) -> Result<T, StoreError> {
        self.lock().execute_batch("BEGIN IMMEDIATE")?;
        let out = f(self);
        let conn = self.lock();
        if let Err(e) = conn.execute_batch("COMMIT") {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(e.into());
        }
        Ok(out)
    }

    // ---- Small state ----

    /// Reads a value saved with [`Store::kv_set`]: filters, window size, poll cursors.
    pub fn kv_get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, StoreError> {
        self.read(|c| query_one(c, "SELECT value FROM kv WHERE key = ?1", [key]))
    }

    pub fn kv_set<T: Serialize>(&self, key: &str, value: &T) -> Result<(), StoreError> {
        let json = to_json(value)?;
        self.write(|tx| {
            tx.execute(
                "INSERT INTO kv(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                (key, json),
            )?;
            Ok(())
        })
    }

    pub fn kv_delete(&self, key: &str) -> Result<(), StoreError> {
        self.write(|tx| {
            tx.execute("DELETE FROM kv WHERE key = ?1", [key])?;
            Ok(())
        })
    }

    /// Every key that starts with `prefix`.
    pub fn kv_keys(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT key FROM kv WHERE key >= ?1 AND key < ?2")?;
            let end = format!("{prefix}\u{10ffff}");
            let keys = st.query_map([prefix, &end], |r| r.get(0))?;
            Ok(keys.collect::<Result<_, _>>()?)
        })
    }

    /// Records an integration event key. False if it was already seen.
    pub fn mark_event_seen(&self, key: &str, now: Timestamp) -> Result<bool, StoreError> {
        self.write(|tx| {
            let n = tx.execute(
                "INSERT INTO events_seen(key, seen_at) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
                (key, ms(now)),
            )?;
            Ok(n == 1)
        })
    }

    pub fn event_seen(&self, key: &str) -> Result<bool, StoreError> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT 1 FROM events_seen WHERE key = ?1",
                [key],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
        })
    }

    // ---- Upkeep ----

    /// Deletes old cache entries, transcripts, history and read notifications. The engine runs
    /// it daily. The action log, task status history and seen event keys are kept.
    pub fn prune(&self, r: &Retention, now: Timestamp) -> Result<PruneReport, StoreError> {
        let days = |d: u32| ms(now) - i64::from(d) * 86_400_000;
        self.write(|tx| {
            let http_cache = tx.execute(
                "DELETE FROM http_cache WHERE used_at < ?1",
                [days(r.http_cache_days)],
            )?;
            let session_events = tx.execute(
                "DELETE FROM session_events WHERE at < ?1 AND session_id IN (
                     SELECT s.id FROM sessions s
                     JOIN tasks t ON t.id = s.task_id
                     JOIN rows r ON r.id = t.row_id
                     WHERE r.state = 'closed')",
                [days(r.session_events_days)],
            )?;
            let history = tx.execute(
                "DELETE FROM history WHERE visited_at < ?1
                 AND target_key NOT IN (SELECT target_key FROM pins)",
                [days(r.history_days)],
            )?;
            let notifications = tx.execute(
                "DELETE FROM notifications WHERE created_at < ?1
                 AND (read_at IS NOT NULL OR resolved_at IS NOT NULL)",
                [days(r.notifications_days)],
            )?;
            Ok(PruneReport {
                http_cache,
                session_events,
                history,
                notifications,
            })
        })
    }
}

/// How long old data is kept. The defaults match the specs; config can override them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retention {
    /// HTTP cache entries not used for this long are deleted.
    pub http_cache_days: u32,
    /// Transcript events of closed rows older than this are deleted.
    pub session_events_days: u32,
    /// History entries older than this are deleted, except pinned targets.
    pub history_days: u32,
    /// Read or resolved notifications older than this are deleted; unread ones stay.
    pub notifications_days: u32,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            http_cache_days: 30,
            session_events_days: 90,
            history_days: 180,
            notifications_days: 90,
        }
    }
}

/// How many lines [`Store::prune`] deleted per table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PruneReport {
    pub http_cache: usize,
    pub session_events: usize,
    pub history: usize,
    pub notifications: usize,
}

// ---- Helpers shared by the table modules ----

pub(crate) fn ms(t: Timestamp) -> i64 {
    t.timestamp_millis()
}

pub(crate) fn to_json<T: Serialize + ?Sized>(v: &T) -> Result<String, StoreError> {
    Ok(serde_json::to_string(v)?)
}

/// The serde name of a unit enum variant, e.g. `in_progress`.
pub(crate) fn tag<T: Serialize>(v: &T) -> Result<String, StoreError> {
    Ok(match serde_json::to_value(v)? {
        serde_json::Value::String(s) => s,
        other => other.to_string(),
    })
}

/// Runs a query whose first column is JSON and decodes every line.
pub(crate) fn query_all<T: DeserializeOwned, P: Params>(
    c: &Connection,
    sql: &str,
    params: P,
) -> Result<Vec<T>, StoreError> {
    let mut st = c.prepare_cached(sql)?;
    let rows = st.query_map(params, |r| r.get::<_, String>(0))?;
    rows.map(|json| Ok(serde_json::from_str(&json?)?)).collect()
}

pub(crate) fn query_one<T: DeserializeOwned, P: Params>(
    c: &Connection,
    sql: &str,
    params: P,
) -> Result<Option<T>, StoreError> {
    let json: Option<String> = c
        .prepare_cached(sql)?
        .query_row(params, |r| r.get(0))
        .optional()?;
    json.map(|j| serde_json::from_str(&j))
        .transpose()
        .map_err(Into::into)
}

/// Before a schema migration, a copy of the database as it was, in `backups/` beside it.
fn backup_before_migration(conn: &Connection, path: &Path) -> Result<(), StoreError> {
    let found: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if found == 0 || found >= crate::SCHEMA_VERSION {
        return Ok(());
    }
    let dir = path.parent().unwrap_or(Path::new(".")).join("backups");
    let dest = dir.join(format!("before-migration-v{found}.db"));
    if dest.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(&dir)
        .map_err(|e| StoreError::Other(format!("create {}: {e}", dir.display())))?;
    conn.execute("VACUUM INTO ?1", [dest.to_string_lossy().into_owned()])?;
    tracing::info!(
        "backed up the database to {} before migrating",
        dest.display()
    );
    Ok(())
}

#[cfg(test)]
mod backup_tests {
    use super::*;

    #[test]
    fn a_backup_is_a_whole_database_and_old_schemas_are_copied_before_migrating() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("pabrica.db");
        {
            let mut conn = Connection::open(&db).unwrap();
            crate::migrations::migrate(&mut conn, &crate::migrations::MIGRATIONS[..1]).unwrap();
        }
        let store = Store::open(&db).unwrap();
        assert!(dir.path().join("backups/before-migration-v1.db").exists());
        store.kv_set("k", &"v").unwrap();
        let copy = dir.path().join("backups/2026-12-21/pabrica.db");
        store.backup_to(&copy).unwrap();
        store.backup_to(&copy).unwrap();
        let back = Store::open(&copy).unwrap();
        assert_eq!(back.kv_get::<String>("k").unwrap().as_deref(), Some("v"));
        assert_eq!(back.integrity_problems().unwrap(), Vec::<String>::new());
    }
}
