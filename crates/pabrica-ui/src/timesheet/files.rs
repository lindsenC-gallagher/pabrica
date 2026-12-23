//! The Timesheet page's files, all in `<config>/timesheet/`: `config.yml` (the same format as
//! timesheet-generator's) and one `weeks/<monday>.json` per week reviewed.

use std::path::{Path, PathBuf};

use pabrica_timesheet::jiff::civil::Date;
use pabrica_timesheet::{
    Config, ConfigFile, DEFAULT_CONFIG_YAML, WeekState, parse_config, patch_config,
};

pub const CONFIG_FILE: &str = "config.yml";

pub fn config_path(dir: &Path) -> PathBuf {
    dir.join(CONFIG_FILE)
}

/// The rules file, or `None` when there is none yet.
pub fn load_config(dir: &Path) -> Result<Option<Config>, String> {
    match std::fs::read_to_string(config_path(dir)) {
        Ok(text) => parse_config(&text, CONFIG_FILE)
            .map(Some)
            .map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", config_path(dir).display())),
    }
}

/// timesheet-generator's own config, if it is on this machine: `TIMESHEET_CONFIG_PATH` first,
/// as that app reads it, then its usual clone.
fn import_source() -> Option<PathBuf> {
    let env = std::env::var_os("TIMESHEET_CONFIG_PATH").map(PathBuf::from);
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    env.into_iter()
        .chain([PathBuf::from("C:/Dev/timesheet-generator/config.yml")])
        .chain(home.map(|h| h.join("timesheet-generator").join(CONFIG_FILE)))
        .find(|p| p.is_file())
}

/// At startup: gives a first run timesheet-generator's rules as its own. Never in the demo.
pub fn import_timesheet_rules(paths: &pabrica_config::Paths) {
    if pabrica_config::profile().is_demo() {
        return;
    }
    if let Some(from) = import_source()
        && let Err(e) = import_config(&paths.config_dir.join("timesheet"), &from)
    {
        eprintln!("pabrica: timesheet rules not imported: {e}");
    }
}

/// Copies `from` in after checking it reads, unless there is a rules file already. True if copied.
pub(super) fn import_config(dir: &Path, from: &Path) -> Result<bool, String> {
    if config_path(dir).exists() {
        return Ok(false);
    }
    let text = std::fs::read_to_string(from).map_err(|e| format!("{}: {e}", from.display()))?;
    parse_config(&text, CONFIG_FILE).map_err(|e| e.to_string())?;
    write(&config_path(dir), &text)?;
    Ok(true)
}

/// Writes the starting rules file, unless one has turned up since the page looked.
pub fn create_config(dir: &Path) -> Result<Config, String> {
    if let Some(config) = load_config(dir)? {
        return Ok(config);
    }
    let config = parse_config(DEFAULT_CONFIG_YAML, CONFIG_FILE).map_err(|e| e.to_string())?;
    write(&config_path(dir), DEFAULT_CONFIG_YAML)?;
    Ok(config)
}

/// A saved change to the rules file: the config now, and the text either side of it.
pub struct Edited {
    pub config: Config,
    pub before: String,
    pub after: String,
}

/// Changes the rules file as it is on disk now, so an edit made elsewhere stays. The lines the
/// change does not touch keep their comments. Nothing is written if `edit` or the check fails.
pub fn edit_config<T>(
    dir: &Path,
    edit: impl FnOnce(&mut ConfigFile) -> Result<T, String>,
) -> Result<(T, Edited), String> {
    let path = config_path(dir);
    let before = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let old = parse_config(&before, CONFIG_FILE).map_err(|e| e.to_string())?;
    let mut file = old.file.clone();
    let out = edit(&mut file)?;
    if file.same(&old.file) {
        let after = before.clone();
        let config = old;
        return Ok((
            out,
            Edited {
                config,
                before,
                after,
            },
        ));
    }
    let patched = patch_config(&before, &old.file, &file);
    let after = match &patched {
        Some(text) => text.clone(),
        None => file.to_yaml().map_err(|e| e.to_string())?,
    };
    let config = parse_config(&after, CONFIG_FILE).map_err(|e| e.to_string())?;
    if patched.is_none() {
        // A full rewrite drops the comments, so the file it replaces is kept.
        write(&free_backup(dir), &before)?;
    }
    write(&path, &after)?;
    Ok((
        out,
        Edited {
            config,
            before,
            after,
        },
    ))
}

/// `config.yml.bak`, or the first `.bak2`, `.bak3` not taken: a backup is never replaced.
fn free_backup(dir: &Path) -> PathBuf {
    let name = |n: usize| match n {
        1 => format!("{CONFIG_FILE}.bak"),
        n => format!("{CONFIG_FILE}.bak{n}"),
    };
    let mut n = 1;
    while dir.join(name(n)).exists() {
        n += 1;
    }
    dir.join(name(n))
}

/// Puts back the text before a change, if nothing has changed the file since.
pub fn undo_edit(dir: &Path, edited: &Edited) -> Result<Config, String> {
    let path = config_path(dir);
    let now = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if now != edited.after {
        return Err(format!(
            "{CONFIG_FILE} has changed since, so it was left as it is."
        ));
    }
    let config = parse_config(&edited.before, CONFIG_FILE).map_err(|e| e.to_string())?;
    write(&path, &edited.before)?;
    Ok(config)
}

pub fn week_path(dir: &Path, monday: Date) -> PathBuf {
    dir.join("weeks").join(format!("{monday}.json"))
}

/// The saved week, or a blank one.
pub fn load_week(dir: &Path, monday: Date) -> WeekState {
    std::fs::read_to_string(week_path(dir, monday))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_week(dir: &Path, monday: Date, week: &WeekState) -> Result<(), String> {
    let text = serde_json::to_string_pretty(week).map_err(|e| e.to_string())?;
    write(&week_path(dir, monday), &text)
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(err)?;
    }
    std::fs::write(path, text).map_err(err)
}
