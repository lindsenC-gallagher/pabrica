//! The Timesheet page's files, all in `<config>/timesheet/`: `config.yml` (the same format as
//! timesheet-generator's) and one `weeks/<monday>.json` per week reviewed.

use std::path::{Path, PathBuf};

use pabrica_timesheet::jiff::civil::Date;
use pabrica_timesheet::{Config, ConfigFile, DEFAULT_CONFIG_YAML, WeekState, parse_config};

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

/// Writes the starting rules file.
pub fn create_config(dir: &Path) -> Result<Config, String> {
    let config = parse_config(DEFAULT_CONFIG_YAML, CONFIG_FILE).map_err(|e| e.to_string())?;
    write(&config_path(dir), DEFAULT_CONFIG_YAML)?;
    Ok(config)
}

/// Saves a changed rules file, keeping the one it replaces as `config.yml.bak`, as rewriting
/// drops the file's comments.
pub fn save_config(dir: &Path, file: &ConfigFile) -> Result<Config, String> {
    let yaml = file.to_yaml().map_err(|e| e.to_string())?;
    let config = parse_config(&yaml, CONFIG_FILE).map_err(|e| e.to_string())?;
    let path = config_path(dir);
    if path.is_file() {
        std::fs::copy(&path, dir.join(format!("{CONFIG_FILE}.bak")))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    write(&path, &yaml)?;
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
