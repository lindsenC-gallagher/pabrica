//! Which files of the config folder an export holds.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use pabrica_config::{Config, pagerduty_secret, prometheus_secret, secret_key_for};
use pabrica_core::{SecretKey, verify_secret_key};

pub const CONFIG: &str = "config.yaml";
pub const REST_ENV: &str = "rest/http-client.env.json";

pub const FOLDERS: [&str; 4] = ["dashboards", "rest", "themes", "timesheet"];

/// Whether `path` (always with `/`) names a file an export may hold. An allow list, so a path
/// out of the config folder has no way to be written.
pub fn allowed(path: &str) -> bool {
    if path == CONFIG || path == REST_ENV || path == "timesheet/config.yml" {
        return true;
    }
    let Some((dir, name)) = path.split_once('/') else {
        return false;
    };
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let kind = match dir {
        "dashboards" | "themes" => matches!(ext, "yaml" | "yml"),
        "rest" => ext == "http",
        _ => false,
    };
    kind && plain_name(stem)
}

/// A file name that means the same everywhere: no separators, streams, devices or hidden files.
fn plain_name(stem: &str) -> bool {
    let device = stem
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let numbered = |p: &str| {
        device
            .strip_prefix(p)
            .is_some_and(|n| n.chars().count() == 1)
    };
    !stem.is_empty()
        && stem.len() <= 200
        && !stem.starts_with(['.', ' '])
        && !stem.ends_with([' ', '.'])
        && !stem
            .chars()
            .any(|c| c.is_control() || r#"/\:*?"<>|"#.contains(c))
        && !matches!(
            device.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !numbered("COM")
        && !numbered("LPT")
}

/// Whether `path` or a folder between it and `root` is a link. `root` itself may be one.
pub fn through_link(root: &Path, path: &str) -> io::Result<bool> {
    let mut at = root.to_path_buf();
    for part in path.split('/') {
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.file_type().is_symlink() => return Ok(true),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

/// Every file to export, by its path in the config folder, and the links left out.
pub fn collect(root: &Path) -> io::Result<(BTreeMap<String, String>, Vec<String>)> {
    let mut names = vec![CONFIG.to_owned()];
    for dir in FOLDERS {
        let entries = match std::fs::read_dir(root.join(dir)) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for e in entries {
            if let Ok(name) = e?.file_name().into_string() {
                names.push(format!("{dir}/{name}"));
            }
        }
    }
    let (mut files, mut links) = (BTreeMap::new(), Vec::new());
    for name in names.into_iter().filter(|n| allowed(n)) {
        // A link could pull in any file on this PC.
        if through_link(root, &name)? {
            links.push(name);
            continue;
        }
        let path = root.join(&name);
        if !path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))?;
        files.insert(name, text);
    }
    Ok((files, links))
}

/// The keystore names `config` and the REST environments file use. Nothing else is ever read.
pub fn secret_names(config: &Config, rest_env: Option<&str>) -> Vec<SecretKey> {
    let mut out: Vec<SecretKey> = config
        .integrations
        .ids()
        .iter()
        .map(secret_key_for)
        .collect();
    out.push(pagerduty_secret());
    for e in &config.devops.environments {
        out.push(prometheus_secret(&e.name));
        let region = |r: &pabrica_config::Region| format!("{}/{}", e.name, r.name);
        out.extend(e.regions.iter().map(|r| prometheus_secret(&region(r))));
    }
    out.extend(
        config
            .verification
            .environments
            .iter()
            .map(|e| verify_secret_key(&e.name)),
    );
    if let Some(env) = rest_env.and_then(|t| pabrica_http::parse_env(t).ok()) {
        out.extend(env.0.into_values().flatten().filter_map(|(_, v)| match v {
            pabrica_http::EnvValue::Secret { keystore } => Some(SecretKey(keystore)),
            _ => None,
        }));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup();
    out
}

/// Why `dir` is a poor place for the file: synced to a cloud, or inside a git repo.
pub fn place_warnings(dir: &Path, env: &dyn pabrica_config::Env) -> Vec<String> {
    // Resolved first, so a redirected Desktop or a junction shows where it really is.
    let real = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut out = Vec::new();
    let named = real.ancestors().chain(dir.ancestors()).any(|a| {
        a.file_name().is_some_and(|n| {
            let n = n.to_string_lossy().to_lowercase();
            ["onedrive", "dropbox", "google drive", "icloud"]
                .iter()
                .any(|s| n.starts_with(s))
        })
    });
    let set = ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"]
        .iter()
        .filter_map(|v| env.var(v).filter(|v| !v.is_empty()))
        .any(|v| {
            let root = std::fs::canonicalize(&v).unwrap_or_else(|_| PathBuf::from(&v));
            real.starts_with(root)
        });
    if named || set {
        out.push(
            "This folder is synced to the cloud (OneDrive or similar). The file will be copied there."
                .into(),
        );
    }
    if real.ancestors().any(|a| a.join(".git").exists()) {
        out.push(
            "This folder is inside a git repo. The file could be committed and pushed.".into(),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_config::MapEnv;

    #[test]
    fn only_known_files_in_the_config_folder_are_allowed() {
        for ok in [
            "config.yaml",
            "themes/pabrica-dark.yaml",
            "dashboards/over view.yml",
            "rest/Command Centre.http",
            REST_ENV,
            "timesheet/config.yml",
        ] {
            assert!(allowed(ok), "{ok}");
        }
        for bad in [
            "",
            "../config.yaml",
            "themes/../../x.yaml",
            "themes/..\\..\\x.yaml",
            "C:/Windows/x.yaml",
            "/etc/x.yaml",
            "\\\\host\\share\\x.yaml",
            "themes/a/b.yaml",
            "themes/a.yaml:stream.yaml",
            "themes/.hidden.yaml",
            "themes/.yaml",
            "themes/NUL.yaml",
            "themes/nul.x.yaml",
            "rest/com1.http",
            "rest/x.http ",
            "rest/run.ps1",
            "logs/settings.json",
            "presets/a.yaml",
            "config.yaml.bak",
            "CONFIG.YAML",
        ] {
            assert!(!allowed(bad), "{bad}");
        }
    }

    #[test]
    fn a_synced_folder_and_a_git_repo_are_warned_about() {
        let d = tempfile::tempdir().unwrap();
        let env = MapEnv::default().with(
            "OneDriveCommercial",
            d.path().join("work").to_string_lossy(),
        );
        for p in [
            "plain",
            "OneDrive - Corp/Desktop",
            "work/a",
            "repo/.git",
            "repo/sub",
        ] {
            std::fs::create_dir_all(d.path().join(p)).unwrap();
        }
        let n = |p: &str| place_warnings(&d.path().join(p), &env);
        assert!(n("plain").is_empty(), "{:?}", n("plain"));
        assert!(n("OneDrive - Corp/Desktop")[0].contains("cloud"));
        assert!(n("work/a")[0].contains("cloud"));
        assert!(n("repo/sub")[0].contains("git repo"));
    }
}
