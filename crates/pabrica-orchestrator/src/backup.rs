//! Rolling backups: once a day, a consistent copy of the database and of the config folder in
//! `<data>/backups/<date>/`, keeping the last 7 days and one a week for 4 weeks before that.
//! Secrets live in the keystore and are never copied.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use chrono::{Datelike, NaiveDate};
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
    let root = data_dir.join("backups");
    let dir = root.join(today.format("%Y-%m-%d").to_string());
    if dir.join("pabrica.db").exists() {
        return Ok(None);
    }
    store
        .backup_to(&dir.join("pabrica.db"))
        .context("backing up the database")?;
    if config_dir.exists() {
        copy_dir(config_dir, &dir.join("config")).context("backing up the config")?;
    }
    prune(&root)?;
    Ok(Some(dir))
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
