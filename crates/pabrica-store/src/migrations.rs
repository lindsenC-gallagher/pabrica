//! Numbered SQL migrations tracked by `PRAGMA user_version`. Owned by stream S1.

use rusqlite::Connection;

use crate::StoreError;

/// Migration `n` (1-based) is `MIGRATIONS[n - 1]`. Only ever append.
pub(crate) const MIGRATIONS: &[&str] = &[
    include_str!("migrations/0001_init.sql"),
    include_str!("migrations/0002_usage.sql"),
    include_str!("migrations/0003_task_status.sql"),
    include_str!("migrations/0004_actions.sql"),
    include_str!("migrations/0005_actions_name.sql"),
];

/// The schema version this build writes.
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

/// Applies every migration newer than the database, each in its own transaction.
pub(crate) fn migrate(conn: &mut Connection, migrations: &[&str]) -> Result<u32, StoreError> {
    let found: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let supported = migrations.len() as u32;
    if found > supported {
        return Err(StoreError::TooNew { found, supported });
    }
    for (i, sql) in migrations.iter().enumerate().skip(found as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", i as u32 + 1)?;
        tx.commit()?;
        tracing::info!(version = i + 1, "applied store migration");
    }
    Ok(supported)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(conn: &Connection) -> u32 {
        conn.pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn empty_database_migrates_to_latest() {
        let mut conn = Connection::open_in_memory().unwrap();
        assert_eq!(migrate(&mut conn, MIGRATIONS).unwrap(), SCHEMA_VERSION);
        assert_eq!(version(&conn), SCHEMA_VERSION);
        // Running again is a no-op.
        migrate(&mut conn, MIGRATIONS).unwrap();
        assert_eq!(version(&conn), SCHEMA_VERSION);
    }

    #[test]
    fn version_one_upgrades_without_data_loss() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &MIGRATIONS[..1]).unwrap();
        conn.execute(
            "INSERT INTO kv(key, value) VALUES ('filter', '{\"blocked\":true}')",
            [],
        )
        .unwrap();

        let next = [MIGRATIONS[0], "ALTER TABLE kv ADD COLUMN note TEXT;"];
        assert_eq!(migrate(&mut conn, &next).unwrap(), 2);
        let value: String = conn
            .query_row("SELECT value FROM kv WHERE key = 'filter'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(value, "{\"blocked\":true}");
    }

    #[test]
    fn a_failed_migration_rolls_back() {
        let mut conn = Connection::open_in_memory().unwrap();
        let bad = [
            MIGRATIONS[0],
            "CREATE TABLE t(x); SELECT nope FROM missing;",
        ];
        assert!(migrate(&mut conn, &bad).is_err());
        assert_eq!(version(&conn), 1);
        let t: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 't'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(t, 0);
    }

    #[test]
    fn newer_database_is_refused() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        match migrate(&mut conn, MIGRATIONS) {
            Err(StoreError::TooNew { found, supported }) => {
                assert_eq!((found, supported), (SCHEMA_VERSION + 1, SCHEMA_VERSION));
            }
            other => panic!("expected TooNew, got {other:?}"),
        }
    }
}
