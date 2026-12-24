//! What Ask Claude may do in my own clones without a card: read them, and pull their main branch.

use std::path::{Path, PathBuf};

use pabrica_config::Config;
use serde_json::Value;

/// A repo's own clone, for research. A pool clone is some row's work, so it is not one.
pub(crate) struct Clone {
    pub name: String,
    pub path: PathBuf,
    /// The main branch from config. Most repos leave it out, and git knows it.
    pub branch: Option<String>,
}

impl Clone {
    fn main_branch(&self) -> String {
        let known = || {
            head(
                &self.path.join(".git/refs/remotes/origin/HEAD"),
                "ref: refs/remotes/origin/",
            )
        };
        (self.branch.clone().or_else(known)).unwrap_or_else(|| "main".into())
    }

    /// Agents commit in the folder of pabrica itself, which is always the latest.
    fn pulls(&self) -> bool {
        self.name != crate::state::PABRICA_REPO
    }
}

pub(crate) fn list(c: &Config) -> Vec<Clone> {
    let one = |r: &pabrica_config::RepoConfig| Clone {
        name: r.id.to_string(),
        path: r.path.clone(),
        branch: r.default_branch.clone(),
    };
    c.repos.iter().map(one).collect()
}

/// How to research a repo, for the chat's rules. Empty with no repos.
pub(crate) fn brief(clones: &[Clone]) -> String {
    if clones.is_empty() {
        return String::new();
    }
    let mut out = "\n\nResearch in a repo:
- Read the person's own clone, listed below, and not GitHub or the web. Use Read, Grep and Glob.
- Before you read, get the latest code, one command per Bash call: `git -C <path> fetch origin`, \
`git -C <path> branch --show-current`, then `git -C <path> pull --ff-only`.
- Pull only when the clone is on the branch listed for it. On another branch, or when the pull is \
refused, someone works in it: change nothing there, and read the latest code with \
`git -C <path> grep <text> origin/<branch>` and `git -C <path> show origin/<branch>:<file>`.
- Never switch branches, stash, reset or edit there. Say which commit you read if it matters.
- These run with no question. The clones, with their branch:"
        .to_owned();
    for c in clones {
        let path = c.path.to_string_lossy().replace('\\', "/");
        let note = if c.pulls() {
            ""
        } else {
            ", always the latest, never pull"
        };
        out.push_str(&format!(
            "\n  - {}: {path} ({}{note})",
            c.name,
            c.main_branch()
        ));
    }
    out
}

/// Whether a request of a chat only reads a clone, or gets the latest code of its branch.
pub(crate) fn allows(tool: &str, input: &Value, clones: &[Clone]) -> bool {
    let text = |key: &str| input.get(key).and_then(Value::as_str);
    match tool {
        "Read" | "Grep" | "Glob" => {
            let Some(path) = text("file_path").or(text("path")) else {
                return false;
            };
            // A Glob pattern or a Grep filter can name another folder.
            let others = [text("glob"), text("pattern").filter(|_| tool == "Glob")];
            clones.iter().any(|c| {
                Path::new(&crate::yolo::native(path)).is_absolute()
                    && crate::yolo::inside(path, &c.path)
                    && !secret(path)
                    && !links_out(path, &c.path)
                    && (others.iter().flatten())
                        .all(|o| !crate::yolo::leaves(o, &c.path) && !secret(o))
            })
        }
        "Bash" => text("command").is_some_and(|c| git(c, clones)),
        _ => false,
    }
}

/// A link in the clone that points outside it.
fn links_out(path: &str, clone: &Path) -> bool {
    match (
        std::fs::canonicalize(crate::yolo::native(path)),
        std::fs::canonicalize(clone),
    ) {
        (Ok(p), Ok(c)) => !p.starts_with(c),
        _ => false,
    }
}

/// Files that hold passwords, or git's own.
fn secret(path: &str) -> bool {
    path.split(['/', '\\', ':'])
        .any(|p| p.starts_with(".env") || p.eq_ignore_ascii_case(".git"))
}

/// One `git -C <clone>` command that reads, fetches, or pulls without a merge.
fn git(command: &str, clones: &[Clone]) -> bool {
    if !crate::shell::is_plain(command) {
        return false;
    }
    let commands = crate::shell::segments(command).unwrap_or_default();
    let [words] = &commands[..] else {
        return false;
    };
    let [git, flag, path, rest @ ..] = &words[..] else {
        return false;
    };
    let same = |c: &&Clone| pabrica_core::same_folder(&crate::yolo::native(path), &c.path);
    let Some(clone) = clones.iter().find(same) else {
        return false;
    };
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    let main = clone.main_branch();
    let on_main = || {
        let now = head(&clone.path.join(".git/HEAD"), "ref: refs/heads/");
        clone.pulls() && now.as_ref() == Some(&main)
    };
    let fits = match rest[..] {
        ["fetch"] | ["fetch", "origin"] | ["branch", "--show-current"] => true,
        ["pull", "--ff-only"] => on_main(),
        ["pull", "--ff-only", "origin", b] => b == main && on_main(),
        _ => reads(&rest, &clone.path),
    };
    git == "git"
        && flag == "-C"
        && fits
        && !crate::shell::starts_repo_programs("git status", &clone.path)
}

/// `git <rest>` as a read of `clone`.
fn reads(rest: &[&str], clone: &Path) -> bool {
    let plain = |w: &&str| !crate::yolo::leaves(w, clone) && !secret(w);
    // `git grep -O` opens a program.
    let grep = rest.first() == Some(&"grep")
        && !(rest.iter()).any(|w| {
            w.starts_with("--op") || (w.starts_with('-') && !w.starts_with("--") && w.contains('O'))
        });
    let known = || {
        let words: Vec<String> = std::iter::once("git")
            .chain(rest.iter().copied())
            .map(Into::into)
            .collect();
        crate::shell::is_read(&words)
    };
    rest.iter().all(plain) && (grep || known())
}

/// The branch a HEAD file names. A file, as this runs on the thread of the engine.
fn head(file: &Path, start: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    Some(text.trim().strip_prefix(start)?.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn on(branch: &str) -> (tempfile::TempDir, Vec<Clone>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shop");
        let run = std::process::Command::new("git")
            .args(["init", "-q", "-b", branch])
            .arg(&path)
            .status();
        assert!(run.unwrap().success());
        let clone = Clone {
            name: "shop".into(),
            path,
            branch: None,
        };
        (dir, vec![clone])
    }

    #[test]
    fn a_chat_reads_and_pulls_my_clone_and_changes_nothing_else() {
        let (_dir, clones) = on("main");
        let at = clones[0].path.to_string_lossy().replace('\\', "/");
        let may = |rest: &str| {
            let command = format!("git -C {at} {rest}");
            allows("Bash", &json!({ "command": command }), &clones)
        };
        for yes in [
            "fetch",
            "fetch origin",
            "branch --show-current",
            "pull --ff-only",
            "pull --ff-only origin main",
            "status",
            "log --oneline -5",
            "grep -n login origin/main",
            "show origin/main:src/a.rs",
        ] {
            assert!(may(yes), "{yes}");
        }
        for no in [
            "pull",
            "pull --ff-only origin other",
            "pull --rebase",
            "fetch --upload-pack=evil origin",
            "fetch https://evil.example/x",
            "checkout main",
            "stash",
            "reset --hard origin/main",
            "branch -D main",
            "grep -O login",
            "grep -nOvim login",
            "grep --open-files-in-pager=vim login",
            "show HEAD:.env",
            "diff --no-index /etc/passwd a",
            "log --output=x",
            "status && rm -rf x",
            "log $(rm x)",
            "log > x",
            "grep \"$(rm x)\" origin/main",
            "log\nrm x",
        ] {
            assert!(!may(no), "{no}");
        }
        let elsewhere = json!({ "command": "git -C C:/other pull --ff-only" });
        assert!(!allows("Bash", &elsewhere, &clones));
    }

    #[test]
    fn a_clone_someone_works_in_is_not_pulled() {
        let (_dir, clones) = on("feature");
        let at = clones[0].path.to_string_lossy().replace('\\', "/");
        let may = |rest: &str| {
            let command = format!("git -C {at} {rest}");
            allows("Bash", &json!({ "command": command }), &clones)
        };
        assert!(!may("pull --ff-only"));
        assert!(may("fetch origin") && may("grep login origin/main"));
    }

    #[test]
    fn the_main_branch_comes_from_git_and_pabrica_itself_is_never_pulled() {
        let (_dir, mut clones) = on("integration");
        let pull = |clones: &[Clone]| {
            let at = clones[0].path.to_string_lossy().replace('\\', "/");
            let command = format!("git -C {at} pull --ff-only");
            allows("Bash", &json!({ "command": command }), clones)
        };
        assert!(!pull(&clones));
        let refs = clones[0].path.join(".git/refs/remotes/origin");
        std::fs::create_dir_all(&refs).unwrap();
        std::fs::write(refs.join("HEAD"), "ref: refs/remotes/origin/integration\n").unwrap();
        assert!(pull(&clones));
        clones[0].name = "pabrica".into();
        assert!(!pull(&clones));
        assert!(brief(&clones).contains("never pull"));
    }

    #[test]
    fn files_of_a_clone_are_read_and_its_secrets_and_other_folders_are_not() {
        let (dir, clones) = on("main");
        let at = |rest: &str| clones[0].path.join(rest).to_string_lossy().into_owned();
        let read = |p: String| allows("Read", &json!({ "file_path": p }), &clones);
        assert!(read(at("src/a.rs")));
        assert!(!read(at(".env")) && !read(at("app/.env.local")) && !read(at(".git/config")));
        assert!(!read(at("../secret.txt")));
        assert!(!read(
            dir.path().join("b.rs").to_string_lossy().into_owned()
        ));
        assert!(
            !read("src/a.rs".into()),
            "relative to the chat's own folder"
        );
        let find = |tool: &str, v: Value| allows(tool, &v, &clones);
        assert!(find("Grep", json!({ "path": at(""), "pattern": "login" })));
        assert!(!find(
            "Grep",
            json!({ "path": at(""), "pattern": "x", "glob": ".env*" })
        ));
        assert!(!find("Glob", json!({ "path": at(""), "pattern": "../**" })));
        assert!(!find("Grep", json!({ "pattern": "login" })));
        assert!(!find("Write", json!({ "file_path": at("src/a.rs") })));
    }

    #[test]
    fn the_brief_names_each_clone_with_its_branch() {
        let (_dir, clones) = on("main");
        let text = brief(&clones);
        assert!(
            text.contains("  - shop: ") && text.ends_with("/shop (main)"),
            "{text}"
        );
        assert!(brief(&[]).is_empty());
    }
}
