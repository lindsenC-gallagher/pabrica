//! Finds the git clones under a folder and turns them into `repos` entries.

use std::path::{Path, PathBuf};

use pabrica_core::RepoId;

use crate::config::{Isolation, RepoConfig};

/// What a scan changed, for the Settings notice.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScanReport {
    /// The whole `repos` list after the scan: existing entries first, then new ones.
    pub repos: Vec<RepoConfig>,
    pub added: Vec<RepoId>,
    /// Existing entries that gained a home or pool clones, with their old id when renamed.
    pub updated: Vec<(RepoId, Option<RepoId>)>,
}

/// The folder Settings scans: `C:\Dev` on Windows, `~/Dev` elsewhere.
pub fn default_scan_root() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\Dev")
    } else {
        dirs::home_dir().unwrap_or_default().join("Dev")
    }
}

/// Scans `root` and one level below it for clones. Clones of one origin in one subfolder
/// (`cc-workspaces\main`, `\1`, `\2`) become one entry: `main` (or `master`) is its path
/// and the rest are its pool. Every other clone is an entry of its own.
pub fn scan_repos(root: &Path, existing: &[RepoConfig]) -> ScanReport {
    let mut groups: Vec<(String, Vec<PathBuf>)> = Vec::new();
    for clone in find_clones(root) {
        let nested = clone.parent().is_some_and(|p| !same_path(p, root));
        let key = match origin(&clone).filter(|_| nested) {
            Some(u) => format!("{}@{}", normalise_url(&u), parent_key(&clone)),
            None => clone.to_string_lossy().to_lowercase(),
        };
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, g)) => g.push(clone),
            None => groups.push((key, vec![clone])),
        }
    }
    let mut report = ScanReport {
        repos: existing.to_vec(),
        ..ScanReport::default()
    };
    for (_, mut clones) in groups {
        clones.sort_by_key(|p| clone_order(p));
        let home = clones.remove(0);
        let name = repo_name(&home, !clones.is_empty());
        let held = report.repos.iter().position(|r| {
            std::iter::once(&home)
                .chain(&clones)
                .any(|c| same_path(&r.path, c) || r.pool.iter().any(|p| same_path(p, c)))
        });
        match held {
            Some(i) => {
                let mut r = report.repos[i].clone();
                r.path = home;
                let extra = r
                    .pool
                    .iter()
                    .filter(|p| !same_path(p, &r.path) && !clones.iter().any(|c| same_path(p, c)))
                    .cloned()
                    .collect::<Vec<_>>();
                r.pool = clones.into_iter().chain(extra).collect();
                // PR rows find their repo by id or folder name, so a pooled entry takes the repo's name.
                let renamed = (r.pool != report.repos[i].pool
                    && !r.pool.is_empty()
                    && r.id.as_str() != name
                    && !taken(&report.repos, &name))
                .then(|| std::mem::replace(&mut r.id, RepoId::from(name.as_str())));
                if r != report.repos[i] {
                    report.updated.push((r.id.clone(), renamed));
                    report.repos[i] = r;
                }
            }
            None => {
                let base = name;
                let mut id = base.clone();
                let mut n = 2;
                while taken(&report.repos, &id) {
                    id = format!("{base}-{n}");
                    n += 1;
                }
                let id = RepoId::from(id.as_str());
                report.added.push(id.clone());
                report.repos.push(RepoConfig {
                    devcontainer: false,
                    agent_prefix: None,
                    init_prompt: None,
                    id,
                    path: home,
                    default_branch: None,
                    // A lone checkout is mine to work in; a pool gives each row its own clone instead.
                    isolation: if clones.is_empty() {
                        Isolation::InPlace
                    } else {
                        Isolation::Worktree
                    },
                    allowed_tools: Vec::new(),
                    pool: clones,
                });
            }
        }
    }
    report
}

/// Folders under `root`, and one level further down, with a `.git` folder. Worktrees have a
/// `.git` file and are skipped.
fn find_clones(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in subfolders(root) {
        if is_clone(&dir) {
            out.push(dir);
        } else {
            out.extend(subfolders(&dir).into_iter().filter(|d| is_clone(d)));
        }
    }
    out
}

fn subfolders(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

fn is_clone(dir: &Path) -> bool {
    dir.join(".git").is_dir()
}

/// `remote "origin"`'s url from the clone's `.git/config`.
fn origin(clone: &Path) -> Option<String> {
    let text = std::fs::read_to_string(clone.join(".git").join("config")).ok()?;
    let mut in_origin = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_origin = line == r#"[remote "origin"]"#;
        } else if in_origin
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == "url"
        {
            return Some(v.trim().to_owned());
        }
    }
    None
}

/// `https://u@github.com/O/r.git` and `git@github.com:O/r` both become `github.com/o/r`.
fn normalise_url(url: &str) -> String {
    let url = url.trim().to_lowercase();
    let url = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
    let url = url.split_once('@').map_or(url, |(_, rest)| rest);
    url.replacen(':', "/", 1)
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_owned()
}

/// The folder's name, or its parent's for a pool or a `main`/`master` folder. PR rows find
/// their repo by id or folder name, so `cc-workspaces\main` must be `cc-workspaces`.
fn repo_name(home: &Path, pooled: bool) -> String {
    let parent = || home.parent().and_then(folder_name);
    match folder_name(home) {
        Some(f)
            if !pooled && !f.eq_ignore_ascii_case("main") && !f.eq_ignore_ascii_case("master") =>
        {
            f
        }
        own => parent().or(own).unwrap_or_else(|| "repo".into()),
    }
}

fn folder_name(p: &Path) -> Option<String> {
    p.file_name().map(|f| f.to_string_lossy().into_owned())
}

fn parent_key(p: &Path) -> String {
    p.parent()
        .map(|p| p.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// `main` first, then numbered clones in number order, then the rest by name.
fn clone_order(p: &Path) -> (u8, u64, String) {
    let name = p
        .file_name()
        .map(|f| f.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match name.as_str() {
        "main" | "master" => (0, 0, name),
        _ => match name.parse::<u64>() {
            Ok(n) => (1, n, name),
            Err(_) => (2, 0, name),
        },
    }
}

fn taken(repos: &[RepoConfig], id: &str) -> bool {
    repos.iter().any(|r| r.id.as_str() == id)
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        let s = s.trim_end_matches('/').to_owned();
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    norm(a) == norm(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clone_at(dir: &Path, url: Option<&str>) {
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let config = url.map_or(String::new(), |u| {
            format!("[core]\n\tbare = false\n[remote \"origin\"]\n\turl = {u}\n")
        });
        std::fs::write(dir.join(".git").join("config"), config).unwrap();
    }

    fn repo(id: &str, path: &Path) -> RepoConfig {
        RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: id.into(),
            path: path.into(),
            default_branch: None,
            isolation: Isolation::Worktree,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        }
    }

    #[test]
    fn clones_of_one_origin_become_one_repo_with_main_home_and_the_rest_pooled() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("cc-workspaces");
        for n in ["main", "10", "2", "1"] {
            clone_at(
                &ws.join(n),
                Some("https://github.com/GGLSecDev/cc-workspaces"),
            );
        }
        // Not clones: a plain folder, and a worktree with a `.git` file.
        std::fs::create_dir_all(ws.join("6").join("frontend")).unwrap();
        std::fs::create_dir_all(ws.join("wt")).unwrap();
        std::fs::write(ws.join("wt").join(".git"), "gitdir: x").unwrap();
        clone_at(
            &dir.path().join("pabrica"),
            Some("git@github.com:me/Pabrica.git"),
        );
        clone_at(&dir.path().join("scratch"), None);

        let r = scan_repos(dir.path(), &[]);

        let ids: Vec<&str> = r.repos.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["cc-workspaces", "pabrica", "scratch"]);
        let cc = &r.repos[0];
        assert_eq!(cc.path, ws.join("main"));
        assert_eq!(cc.pool, [ws.join("1"), ws.join("2"), ws.join("10")]);
        assert!(r.repos[1].pool.is_empty());
        assert_eq!(
            r.repos[1].isolation,
            Isolation::InPlace,
            "a lone checkout runs in place"
        );
        assert_eq!(cc.isolation, Isolation::Worktree);
        assert_eq!(r.added.len(), 3);
    }

    #[test]
    fn a_rescan_changes_nothing_and_an_entry_on_one_clone_is_fixed_up() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("cc-workspaces");
        for n in ["main", "1", "3"] {
            clone_at(&ws.join(n), Some("https://github.com/o/cc-workspaces.git"));
        }
        let mine = repo("cc-workspaces 3", &ws.join("3"));
        let r = scan_repos(dir.path(), &[mine]);
        assert_eq!(r.repos.len(), 1);
        assert_eq!(r.repos[0].id.as_str(), "cc-workspaces");
        assert_eq!(r.repos[0].path, ws.join("main"));
        assert_eq!(r.repos[0].pool, [ws.join("1"), ws.join("3")]);
        assert_eq!(
            r.updated,
            [("cc-workspaces".into(), Some("cc-workspaces 3".into()))]
        );
        assert!(r.added.is_empty());

        let again = scan_repos(dir.path(), &r.repos);
        assert_eq!(again.repos, r.repos);
        assert!(again.added.is_empty() && again.updated.is_empty());
    }

    #[test]
    fn a_new_repo_never_takes_an_id_in_use() {
        let dir = tempfile::tempdir().unwrap();
        clone_at(&dir.path().join("app"), Some("https://github.com/o/app"));
        let other = repo("app", Path::new("/elsewhere/app"));
        let r = scan_repos(dir.path(), &[other]);
        assert_eq!(r.added, [RepoId::from("app-2")]);
    }

    #[test]
    fn the_same_repo_in_another_folder_is_its_own_entry_not_pooled() {
        let dir = tempfile::tempdir().unwrap();
        clone_at(
            &dir.path().join("token-store"),
            Some("https://github.com/o/token-store"),
        );
        clone_at(
            &dir.path().join("Keystore"),
            Some("https://github.com/o/token-store"),
        );
        clone_at(
            &dir.path().join("web").join("web"),
            Some("https://github.com/o/token-store"),
        );
        let r = scan_repos(dir.path(), &[]);
        let ids: Vec<&str> = r.repos.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["Keystore", "token-store", "web"]);
        assert!(r.repos.iter().all(|r| r.pool.is_empty()));
    }

    #[test]
    fn a_rescan_never_renames_a_single_repo() {
        let dir = tempfile::tempdir().unwrap();
        clone_at(
            &dir.path().join("pabrica"),
            Some("https://github.com/o/pabrica"),
        );
        let mine = repo("app", &dir.path().join("pabrica"));
        let r = scan_repos(dir.path(), std::slice::from_ref(&mine));
        assert_eq!(r.repos, [mine]);
        assert!(r.updated.is_empty());
    }
}
