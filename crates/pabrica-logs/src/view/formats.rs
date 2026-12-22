//! Reading the user's own log formats from `formats.json`.
//!
//! Seven layouts are built in, and the eighth is always somebody's in-house
//! format. This file is how you describe one without the viewer needing a
//! release. It sits beside `config.json` and is hand-edited:
//!
//! ```json
//! [
//!   {
//!     "name": "house format",
//!     "pattern": "^(?<timestamp>\\S+) (?<level>\\w+) \\[(?<thread>[^\\]]+)\\] (?<logger>\\S+): (?<message>.*)$"
//!   }
//! ]
//! ```
//!
//! Reading never stops the app starting. A missing file means no custom
//! formats, and a damaged one is reported rather than thrown away silently.

use crate::custom::{self, CustomFormat};
use std::path::{Path, PathBuf};

/// One entry as it is written in the file.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Definition {
    pub name: String,
    pub pattern: String,
}

/// Full path to `formats.json` in `dir`.
pub fn formats_path(dir: &Path) -> PathBuf {
    dir.join("formats.json")
}

/// Installs the formats in `formats.json`, returning anything wrong with it.
///
/// Called once at startup, before any file is opened, because the set is read
/// once and a format has to be known before a log is sampled against it.
pub fn install(dir: &Path) -> Vec<String> {
    let (formats, problems) = load_from(&formats_path(dir));
    custom::set_formats(formats);
    problems
}

/// Reads and compiles a formats file, keeping the good entries and describing
/// the bad ones. A file that is not there is not a problem.
fn load_from(path: &Path) -> (Vec<CustomFormat>, Vec<String>) {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Vec::new(), Vec::new()),
        Err(e) => return (Vec::new(), vec![format!("{}: {e}", path.display())]),
    };

    let defined: Vec<Definition> = match serde_json::from_str(&text) {
        Ok(defined) => defined,
        Err(e) => return (Vec::new(), vec![format!("{}: {e}", path.display())]),
    };

    let mut formats = Vec::new();
    let mut problems = Vec::new();
    for definition in defined {
        match CustomFormat::new(&definition.name, &definition.pattern) {
            Ok(format) => formats.push(format),
            Err(e) => problems.push(e),
        }
    }
    (formats, problems)
}

#[cfg(test)]
mod tests {
    use super::load_from;
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn temp_file(body: &str) -> std::path::PathBuf {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "pabrica-formats-{}-{}.json",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&path, body).expect("write formats");
        path
    }

    #[test]
    fn a_missing_file_is_no_formats_and_no_complaint() {
        let path = std::env::temp_dir().join("pabrica-formats-does-not-exist.json");
        let _ = fs::remove_file(&path);
        let (formats, problems) = load_from(&path);
        assert!(formats.is_empty());
        assert!(problems.is_empty());
    }

    #[test]
    fn good_entries_are_compiled() {
        let path =
            temp_file(r#"[{"name": "house", "pattern": "^(?<level>\\w+) (?<message>.*)$"}]"#);
        let (formats, problems) = load_from(&path);
        assert_eq!(formats.len(), 1);
        assert_eq!(formats[0].name, "house");
        assert!(problems.is_empty());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_bad_entry_is_reported_and_the_rest_still_load() {
        let path = temp_file(
            r#"[
                {"name": "good", "pattern": "^(?<message>.*)$"},
                {"name": "broken", "pattern": "^(?<message>[a-"}
            ]"#,
        );
        let (formats, problems) = load_from(&path);
        assert_eq!(formats.len(), 1);
        assert_eq!(formats[0].name, "good");
        assert_eq!(problems.len(), 1);
        assert!(problems[0].starts_with("broken: "), "{:?}", problems[0]);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_damaged_file_is_reported_rather_than_ignored() {
        let path = temp_file("{ not json at all");
        let (formats, problems) = load_from(&path);
        assert!(formats.is_empty());
        assert_eq!(problems.len(), 1);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_pattern_naming_no_field_is_reported() {
        let path = temp_file(r#"[{"name": "odd", "pattern": "^(?<other>.*)$"}]"#);
        let (formats, problems) = load_from(&path);
        assert!(formats.is_empty());
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("names none of"), "{:?}", problems[0]);
        let _ = fs::remove_file(&path);
    }
}
