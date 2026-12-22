//! Rolling backups: once a day, a consistent copy of the database and of the config folder in
//! `<data>/backups/<date>/`, keeping the last 7 days and one a week for 4 weeks before that.
//! Secrets live in the keystore and are never copied.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use chrono::{Datelike, NaiveDate};
use pabrica_core::{BackupInfo, RestoreOffer};
use pabrica_store::Store;

const DAILY: usize = 7;
const WEEKLY: usize = 4;

/// Today's backup, unless it is already there. Returns its folder when it made one.
pub fn daily(
    store: &Store,
    data_dir: &Path,
    config_dir: &Path,
    today: NaiveDate,
) -> anyhow::Result<Option<PathBuf>> {
    let dir = data_dir
        .join("backups")
        .join(today.format("%Y-%m-%d").to_string());
    if dir.join("pabrica.db").exists() {
        return Ok(None);
    }
    now(store, data_dir, config_dir, today).map(Some)
}

/// Today's backup, made now even if there is one already, which it replaces.
pub fn now(
    store: &Store,
    data_dir: &Path,
    config_dir: &Path,
    today: NaiveDate,
) -> anyhow::Result<PathBuf> {
    let root = data_dir.join("backups");
    let dir = root.join(today.format("%Y-%m-%d").to_string());
    store
        .backup_to(&dir.join("pabrica.db"))
        .context("backing up the database")?;
    let config_copy = dir.join("config");
    if config_copy.exists() {
        std::fs::remove_dir_all(&config_copy).context("replacing the config copy")?;
    }
    if config_dir.exists() {
        copy_dir(config_dir, &config_copy).context("backing up the config")?;
    }
    prune(&root)?;
    Ok(dir)
}

/// The marker naming the backup to put back at the next start.
const RESTORE_MARKER: &str = "restore-at-next-start";

/// Dated folders, then before-restore and before-migration copies, newest first.
pub fn list(data_dir: &Path) -> Vec<BackupInfo> {
    let root = data_dir.join("backups");
    let pending = std::fs::read_to_string(root.join(RESTORE_MARKER)).unwrap_or_default();
    let mut out: Vec<BackupInfo> = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let db = database_in(&root, &name)?;
            Some(BackupInfo {
                bytes: std::fs::metadata(&db).map(|m| m.len()).unwrap_or(0),
                has_config: root.join(&name).join("config").is_dir(),
                restore_pending: pending.trim() == name,
                name,
            })
        })
        .collect();
    // Dates sort newest first; the before-migration copies follow, highest version first.
    out.sort_by(|a, b| {
        let dated = |n: &str| NaiveDate::parse_from_str(n, "%Y-%m-%d").is_ok();
        (dated(&b.name), &b.name).cmp(&(dated(&a.name), &a.name))
    });
    out
}

/// The database file of backup `name`, if it is one.
fn database_in(root: &Path, name: &str) -> Option<PathBuf> {
    // One plain folder or file name under `backups`, never a path out of it (security review 2026-12-21).
    if name.contains(['/', '\\', ':']) || name.contains("..") {
        return None;
    }
    let dated = NaiveDate::parse_from_str(name, "%Y-%m-%d").is_ok();
    let path = if dated || name.starts_with("before-restore-") {
        root.join(name).join("pabrica.db")
    } else if name.starts_with("before-migration-v") && name.ends_with(".db") {
        root.join(name)
    } else {
        return None;
    };
    path.is_file().then_some(path)
}

/// Stages backup `name` to be put back when pabrica next starts.
pub fn stage_restore(data_dir: &Path, name: &str) -> anyhow::Result<()> {
    let root = data_dir.join("backups");
    anyhow::ensure!(
        database_in(&root, name).is_some(),
        "there is no backup called {name}"
    );
    std::fs::write(root.join(RESTORE_MARKER), name).context("staging the restore")
}

/// At start, before the database opens: puts a staged backup back. The database and config
/// it replaces go to `backups/before-restore-<stamp>/` first. Returns the backup's name.
pub fn apply_pending_restore(
    data_dir: &Path,
    config_dir: &Path,
    stamp: &str,
) -> anyhow::Result<Option<String>> {
    let root = data_dir.join("backups");
    let marker = root.join(RESTORE_MARKER);
    let Ok(name) = std::fs::read_to_string(&marker) else {
        return Ok(None);
    };
    let name = name.trim().to_owned();
    std::fs::remove_file(&marker).context("clearing the restore marker")?;
    let Some(from) = database_in(&root, &name) else {
        anyhow::bail!("the backup {name} to restore is gone");
    };
    let keep = root.join(format!("before-restore-{stamp}"));
    std::fs::create_dir_all(&keep)?;
    let db = data_dir.join("pabrica.db");
    // The WAL and shared-memory files belong to the database they sit beside.
    for suffix in ["", "-wal", "-shm"] {
        let f = PathBuf::from(format!("{}{suffix}", db.display()));
        if f.exists() {
            std::fs::rename(&f, keep.join(format!("pabrica.db{suffix}")))
                .with_context(|| format!("moving {} aside", f.display()))?;
        }
    }
    std::fs::copy(&from, &db).context("putting the database back")?;
    let config_copy = root.join(&name).join("config").join("config.yaml");
    let config_file = config_dir.join("config.yaml");
    if config_copy.is_file() {
        if config_file.exists() {
            std::fs::create_dir_all(keep.join("config"))?;
            std::fs::copy(&config_file, keep.join("config").join("config.yaml"))?;
        }
        std::fs::copy(&config_copy, &config_file).context("putting the config back")?;
    }
    Ok(Some(name))
}

/// At start, when the database will not open at all: moves it (and its WAL) to
/// `backups/broken-<stamp>/` and copies the newest dated backup in. `None` when there is none.
pub fn recover_unopenable(
    data_dir: &Path,
    stamp: &str,
    error: &str,
) -> anyhow::Result<Option<RestoreOffer>> {
    let root = data_dir.join("backups");
    let Some(name) = list(data_dir)
        .into_iter()
        .map(|b| b.name)
        .find(|n| NaiveDate::parse_from_str(n, "%Y-%m-%d").is_ok())
    else {
        return Ok(None);
    };
    let Some(from) = database_in(&root, &name) else {
        return Ok(None);
    };
    let keep = root.join(format!("broken-{stamp}"));
    std::fs::create_dir_all(&keep)?;
    let db = data_dir.join("pabrica.db");
    for suffix in ["", "-wal", "-shm"] {
        let f = PathBuf::from(format!("{}{suffix}", db.display()));
        if f.exists() {
            std::fs::rename(&f, keep.join(format!("pabrica.db{suffix}")))
                .with_context(|| format!("moving {} aside", f.display()))?;
        }
    }
    std::fs::copy(&from, &db).context("putting the database back")?;
    Ok(Some(RestoreOffer {
        problem: format!(
            "The database would not open ({error}), so pabrica put back the {name} copy. \
             The broken file is in backups/broken-{stamp}."
        ),
        backup: Some(name),
        config_only: false,
        restored: true,
    }))
}

/// At start: what is damaged and the newest dated backup that puts it right; `None` when all is well.
pub fn restore_offer(
    data_dir: &Path,
    db_problems: &[String],
    config_problem: Option<&str>,
) -> Option<RestoreOffer> {
    let root = data_dir.join("backups");
    let mut dated = list(data_dir)
        .into_iter()
        .filter(|b| NaiveDate::parse_from_str(&b.name, "%Y-%m-%d").is_ok())
        .map(|b| b.name);
    if let Some(first) = db_problems.first() {
        // Daily copies stop once the database is damaged, so the newest dated one is good.
        return Some(RestoreOffer {
            problem: format!("The database fails its integrity check: {first}"),
            backup: dated.next(),
            config_only: false,
            restored: false,
        });
    }
    let problem = config_problem?;
    Some(RestoreOffer {
        problem: format!("config.yaml does not load: {problem}"),
        backup: dated.find(|n| config_loads(&root.join(n).join("config").join("config.yaml"))),
        config_only: true,
        restored: false,
    })
}

fn config_loads(path: &Path) -> bool {
    path.is_file() && pabrica_config::ConfigStore::open(path).is_ok_and(|c| !c.is_broken())
}

/// Puts back just `config.yaml` from backup `name`, now; the file it replaces goes to
/// `backups/before-restore-<stamp>/config/`. The config watcher loads it.
pub fn restore_config(
    data_dir: &Path,
    config_dir: &Path,
    name: &str,
    stamp: &str,
) -> anyhow::Result<()> {
    let root = data_dir.join("backups");
    let from = root.join(name).join("config").join("config.yaml");
    anyhow::ensure!(
        NaiveDate::parse_from_str(name, "%Y-%m-%d").is_ok() && from.is_file(),
        "there is no config in a backup called {name}"
    );
    let file = config_dir.join("config.yaml");
    if file.exists() {
        let keep = root.join(format!("before-restore-{stamp}")).join("config");
        std::fs::create_dir_all(&keep)?;
        std::fs::copy(&file, keep.join("config.yaml")).context("keeping the broken config")?;
    }
    std::fs::copy(&from, &file).context("putting the config back")?;
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let (src, dest) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_dir(&src, &dest)?;
        } else {
            std::fs::copy(&src, &dest)?;
        }
    }
    Ok(())
}

/// The dated folders to delete: all but the newest 7, and the newest of each of the 4 weeks after.
pub fn to_prune(mut dates: Vec<NaiveDate>) -> Vec<NaiveDate> {
    dates.sort_unstable_by(|a, b| b.cmp(a));
    let mut weeks = Vec::new();
    dates
        .into_iter()
        .enumerate()
        .filter(|&(i, d)| {
            if i < DAILY {
                return false;
            }
            let week = (d.iso_week().year(), d.iso_week().week());
            if weeks.len() < WEEKLY && !weeks.contains(&week) {
                weeks.push(week);
                return false;
            }
            true
        })
        .map(|(_, d)| d)
        .collect()
}

/// Deletes old dated folders; anything else in `backups/` (the before-migration copies) stays.
fn prune(root: &Path) -> anyhow::Result<()> {
    let dates = std::fs::read_dir(root)?
        .flatten()
        .filter_map(|e| {
            NaiveDate::parse_from_str(&e.file_name().to_string_lossy(), "%Y-%m-%d").ok()
        })
        .collect();
    for d in to_prune(dates) {
        let dir = root.join(d.format("%Y-%m-%d").to_string());
        std::fs::remove_dir_all(&dir).with_context(|| format!("deleting {}", dir.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 1).unwrap() + chrono::Days::new(u64::from(d))
    }

    #[test]
    fn keeps_seven_days_then_one_a_week_for_four_weeks() {
        // 2026-12-01 to 2026-12-30, one a day.
        let gone = to_prune((0..30).map(day).collect());
        let kept: Vec<_> = (0..30).map(day).filter(|d| !gone.contains(d)).collect();
        assert_eq!(kept.len(), DAILY + WEEKLY, "{kept:?}");
        assert!(
            kept.contains(&day(29)) && kept.contains(&day(23)),
            "the last 7 days"
        );
        assert!(!kept.contains(&day(0)), "older than the weekly ones");
    }

    #[test]
    fn a_backup_name_cannot_reach_outside_the_backups_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("backups");
        let evil = dir.path().join("evil");
        std::fs::create_dir_all(&evil).unwrap();
        std::fs::create_dir_all(root.join("before-restore-x")).unwrap();
        std::fs::write(evil.join("pabrica.db"), "").unwrap();
        std::fs::write(root.join("before-restore-x").join("pabrica.db"), "").unwrap();
        assert!(database_in(&root, "before-restore-x").is_some());
        for name in [
            "before-restore-/../../evil",
            "before-restore-\\..\\..\\evil",
            "before-restore-..",
            "before-migration-v1/../../evil.db",
        ] {
            assert_eq!(database_in(&root, name), None, "{name}");
            assert!(stage_restore(dir.path(), name).is_err(), "{name}");
        }
    }

    #[test]
    fn a_database_that_will_not_open_is_swapped_for_the_newest_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (data, config) = (dir.path().join("data"), dir.path().join("config"));
        std::fs::create_dir_all(&config).unwrap();
        assert!(
            recover_unopenable(&data, "t1", "x").unwrap().is_none(),
            "no backup yet"
        );
        let db = data.join("pabrica.db");
        {
            let store = Store::open(&db).unwrap();
            store.kv_set("k", &"good").unwrap();
            now(&store, &data, &config, day(20)).unwrap();
        }
        std::fs::write(&db, b"not a database at all").unwrap();
        let _ = std::fs::remove_file(data.join("pabrica.db-wal"));
        assert!(Store::open(&db).is_err());

        let offer = recover_unopenable(&data, "t1", "file is not a database")
            .unwrap()
            .unwrap();
        assert!(offer.restored && !offer.config_only);
        assert!(offer.problem.contains("broken-t1"), "{}", offer.problem);
        let store = Store::open(&db).unwrap();
        assert_eq!(
            store.kv_get::<String>("k").unwrap().as_deref(),
            Some("good")
        );
        assert_eq!(
            std::fs::read(data.join("backups/broken-t1/pabrica.db")).unwrap(),
            b"not a database at all"
        );
    }

    #[test]
    fn a_staged_restore_puts_the_backup_back_and_keeps_what_it_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (data, config) = (dir.path().join("data"), dir.path().join("config"));
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("config.yaml"), "old: 1\n").unwrap();
        let db = data.join("pabrica.db");
        {
            let store = Store::open(&db).unwrap();
            store.kv_set("k", &"old").unwrap();
            now(&store, &data, &config, day(20)).unwrap();
            store.kv_set("k", &"new").unwrap();
        }
        std::fs::write(config.join("config.yaml"), "new: 1\n").unwrap();
        let listed = list(&data);
        assert_eq!(listed.len(), 1);
        assert!(listed[0].has_config && listed[0].bytes > 0 && !listed[0].restore_pending);
        assert!(
            stage_restore(&data, "../../etc").is_err(),
            "only a listed backup"
        );
        stage_restore(&data, &listed[0].name).unwrap();
        assert!(list(&data)[0].restore_pending);

        let put = apply_pending_restore(&data, &config, "t1").unwrap();
        assert_eq!(put.as_deref(), Some("2026-12-21"));
        let store = Store::open(&db).unwrap();
        assert_eq!(store.kv_get::<String>("k").unwrap().as_deref(), Some("old"));
        assert_eq!(
            std::fs::read_to_string(config.join("config.yaml")).unwrap(),
            "old: 1\n"
        );
        drop(store);
        let kept = Store::open(&data.join("backups/before-restore-t1/pabrica.db")).unwrap();
        assert_eq!(kept.kv_get::<String>("k").unwrap().as_deref(), Some("new"));
        assert!(
            list(&data)
                .iter()
                .any(|b| b.name == "before-restore-t1" && b.has_config)
        );
        assert_eq!(
            apply_pending_restore(&data, &config, "t2").unwrap(),
            None,
            "once"
        );
    }

    #[test]
    fn a_damaged_start_offers_the_newest_good_backup() {
        let dir = tempfile::tempdir().unwrap();
        let (data, config) = (dir.path().join("data"), dir.path().join("config"));
        std::fs::create_dir_all(&config).unwrap();
        assert_eq!(restore_offer(&data, &[], None), None, "all well");
        let store = Store::open(&data.join("pabrica.db")).unwrap();
        std::fs::write(config.join("config.yaml"), "app: {}\n").unwrap();
        now(&store, &data, &config, day(18)).unwrap();
        std::fs::write(config.join("config.yaml"), "app: [\n").unwrap();
        now(&store, &data, &config, day(19)).unwrap();

        let db = restore_offer(&data, &["page 3 is never used".into()], None).unwrap();
        assert_eq!(db.backup.as_deref(), Some("2026-12-20"), "the newest");
        assert!(!db.config_only && db.problem.contains("page 3"));

        let cfg = restore_offer(&data, &[], Some("line 1: bad")).unwrap();
        assert_eq!(
            cfg.backup.as_deref(),
            Some("2026-12-19"),
            "the newest whose config loads"
        );
        assert!(cfg.config_only);
        restore_config(&data, &config, "2026-12-19", "t1").unwrap();
        assert_eq!(
            std::fs::read_to_string(config.join("config.yaml")).unwrap(),
            "app: {}\n"
        );
        assert_eq!(
            std::fs::read_to_string(data.join("backups/before-restore-t1/config/config.yaml"))
                .unwrap(),
            "app: [\n",
            "the broken one is kept"
        );
        assert!(restore_config(&data, &config, "../x", "t2").is_err());
    }

    #[test]
    fn a_backup_holds_the_database_and_config_once_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let (data, config) = (dir.path().join("data"), dir.path().join("config"));
        std::fs::create_dir_all(config.join("themes")).unwrap();
        std::fs::write(config.join("config.yaml"), "app: {}\n").unwrap();
        std::fs::write(config.join("themes/mine.json"), "{}").unwrap();
        let store = Store::open(&data.join("pabrica.db")).unwrap();
        let made = daily(&store, &data, &config, day(20)).unwrap().unwrap();
        assert!(made.join("pabrica.db").exists());
        assert!(made.join("config/themes/mine.json").exists());
        assert_eq!(
            daily(&store, &data, &config, day(20)).unwrap(),
            None,
            "once a day"
        );
        for d in 0..41 {
            std::fs::create_dir_all(data.join(format!("backups/{}", day(d).format("%Y-%m-%d"))))
                .unwrap();
        }
        std::fs::write(data.join("backups/before-migration-v3.db"), "").unwrap();
        daily(&store, &data, &config, day(41)).unwrap();
        let left = std::fs::read_dir(data.join("backups")).unwrap().count();
        assert_eq!(left, DAILY + WEEKLY + 1, "plus the before-migration copy");
    }
}
