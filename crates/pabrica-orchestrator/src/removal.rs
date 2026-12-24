//! Gives up a row's folder without ever deleting the only copy of something git knows.

use std::path::{Path, PathBuf};

use pabrica_config::{Isolation, RepoConfig};
use pabrica_core::Row;

use crate::workspace::{Git, GitWorkspaces, WorkspaceError, pr_head_ref, slug_tail};

/// What is in a folder that a removal would lose, in words that follow "it has".
type Found = Vec<String>;

/// How often a folder that something still uses is tried before the removal gives up for now.
const RENAME_TRIES: u32 = 4;

/// Where a folder is while it is checked for the last time, beside its own place. Short, so no
/// path in it gets longer.
fn aside(path: &Path, row: &Row) -> PathBuf {
    path.with_file_name(format!("~{}", slug_tail(row)))
}

/// The name of a folder that passed every check, so only deleting it is left.
fn checked(path: &Path, row: &Row) -> PathBuf {
    let mut name = aside(path, row).into_os_string();
    name.push(".deleted");
    name.into()
}

fn stuck(path: &Path, why: impl std::fmt::Display) -> WorkspaceError {
    WorkspaceError::Stuck {
        path: path.display().to_string(),
        why: why.to_string(),
    }
}

/// A path to compare: with no `\\?\` in front, and in one letter case on Windows.
fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match cfg!(windows) {
        true => text.trim_start_matches(r"\\?\").to_lowercase().into(),
        false => text.into_owned().into(),
    }
}

/// The files of `unsaved` that are in `folder`, for a reason that follows "it has".
fn unsaved_in(folder: &Path, unsaved: &[PathBuf]) -> Option<String> {
    let real = |p: &Path| p.canonicalize().map(|p| plain(&p));
    let mut roots = vec![plain(folder)];
    roots.extend(real(folder));
    let here = |f: &&PathBuf| {
        let mut names = vec![plain(f)];
        // The file itself may be gone; its folder still tells.
        names.extend(real(f).or_else(|_| real(f.parent().unwrap_or(f))));
        names.iter().any(|n| roots.iter().any(|r| n.starts_with(r)))
    };
    let found: Vec<_> = unsaved.iter().filter(here).collect();
    let name = found.first()?.file_name()?.to_string_lossy().into_owned();
    Some(match found.len() {
        1 => format!("unsaved text in the window: {name}"),
        n => format!("unsaved text in the window: {name} (and {} more)", n - 1),
    })
}

/// The repo whose worktree the folder is.
fn main_of(repo: Option<&RepoConfig>) -> Option<&Path> {
    repo.filter(|r| r.isolation == Isolation::Worktree)
        .map(|r| r.path.as_path())
}

impl GitWorkspaces {
    /// Puts a folder back that a removal had renamed when it was cut off.
    pub(crate) async fn undo(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        untrusted: bool,
    ) -> Result<(), WorkspaceError> {
        let path = self.place(row, repo);
        if !aside(&path, row).exists() && !checked(&path, row).exists() {
            return Ok(());
        }
        let env = self.git_env(repo, untrusted).await?;
        self.settle(row, repo, Git(&env)).await
    }

    pub(crate) async fn settle(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        g: Git<'_>,
    ) -> Result<(), WorkspaceError> {
        let path = self.place(row, repo);
        let (aside, checked) = (aside(&path, row), checked(&path, row));
        let main = main_of(repo);
        if let Some(main) = main.filter(|_| checked.exists() && !aside.exists()) {
            // Files are deleted only once git has dropped its entry, so this one still has them all.
            let known = g.run(main, &["worktree", "list", "--porcelain"]).await?;
            let mut known = known.lines().filter_map(|l| l.strip_prefix("worktree "));
            if known.any(|w| Path::new(w).file_name() == aside.file_name()) {
                put_back(g, Some(main), &checked, &path).await?;
            }
        }
        if aside.exists() {
            put_back(g, main, &aside, &path).await?;
        }
        Ok(())
    }

    /// Checks the row's folder, with the help of the host. Returns `saved` and what the host has.
    pub(crate) async fn look(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        saved: Vec<String>,
        untrusted: bool,
    ) -> Result<Vec<String>, WorkspaceError> {
        // It passed every check of an earlier try, also when the folder beside it is kept now.
        self.delete_checked(row, repo).await?;
        let path = self.place(row, repo);
        if !tokio::fs::try_exists(&path).await? {
            return Ok(saved);
        }
        self.no_unsaved(&path)?;
        let env = self.git_env(repo, untrusted).await?;
        let mut look = Look {
            g: Git(&env),
            row,
            repo,
            saved,
            online: true,
            untrusted,
        };
        look.keep_if_needed(&path, &path).await?;
        Ok(look.saved)
    }

    /// Fails while the window has unsaved text of a file in the folder. It is tried again later.
    fn no_unsaved(&self, path: &Path) -> Result<(), WorkspaceError> {
        let unsaved = match self.unsaved.lock() {
            Ok(u) => u.clone(),
            Err(e) => e.into_inner().clone(),
        };
        match unsaved_in(path, &unsaved) {
            Some(what) => Err(stuck(path, format!("it has {what}"))),
            None => Ok(()),
        }
    }

    /// Checks the row's folder and takes it out of use. [`Self::delete_checked`] deletes it.
    pub(crate) async fn give_up(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        saved: &[String],
        untrusted: bool,
    ) -> Result<(), WorkspaceError> {
        let path = self.place(row, repo);
        let (aside, checked) = (aside(&path, row), checked(&path, row));
        let env = self.git_env(repo, untrusted).await?;
        let g = Git(&env);
        let main = main_of(repo);
        self.settle(row, repo, g).await?;
        // An earlier removal passed its checks and then stopped.
        self.delete_checked(row, repo).await?;
        if !tokio::fs::try_exists(&path).await? {
            return Ok(());
        }
        // Read now: the folder is away under another name in the last check.
        let real = path.canonicalize().unwrap_or_else(|_| path.clone());
        let mut look = Look {
            g,
            row,
            repo,
            saved: saved.to_vec(),
            online: false,
            untrusted,
        };
        look.keep_if_needed(&path, &path).await?;
        // As late as can be: I may type while git runs.
        self.no_unsaved(&path)?;
        // Fails with no harm while a program uses the folder (Windows), where deleting would stop halfway.
        rename(&path, &aside)
            .await
            .map_err(|e| stuck(&path, format!("a program may still use it: {e}")))?;
        let ready = async {
            if let Some(main) = main {
                g.run(main, &["worktree", "repair", &aside.to_string_lossy()])
                    .await
                    .map_err(|e| stuck(&path, e))?;
            }
            look.keep_if_needed(&aside, &path).await?;
            self.no_unsaved(&path)?;
            self.no_unsaved(&real)
        };
        if let Err(e) = ready.await {
            put_back(g, main, &aside, &path).await?;
            return Err(e);
        }
        rename(&aside, &checked)
            .await
            .map_err(|e| stuck(&aside, e))?;
        if let Some(main) = main {
            // The files are elsewhere by now, so this only drops git's own entry: no `--force`.
            let gone = ["worktree", "remove", &aside.to_string_lossy()];
            if let Err(e) = g.run(main, &gone).await {
                put_back(g, Some(main), &checked, &path).await?;
                return Err(stuck(&path, e));
            }
        }
        Ok(())
    }

    /// Deletes what [`Self::give_up`] left, also what an earlier try could not delete.
    pub(crate) async fn delete_checked(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
    ) -> Result<(), WorkspaceError> {
        let checked = checked(&self.place(row, repo), row);
        if !tokio::fs::try_exists(&checked).await? {
            return Ok(());
        }
        (tokio::fs::remove_dir_all(&checked).await).map_err(|e| stuck(&checked, e))
    }
}

async fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 1;
    loop {
        match tokio::fs::rename(from, to).await {
            // An agent that has just ended may need a moment to let go of the folder.
            Err(_) if tries < RENAME_TRIES => tries += 1,
            r => return r,
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// Undoes a removal: `from` goes back to `path`, and git is told.
async fn put_back(
    g: Git<'_>,
    main: Option<&Path>,
    from: &Path,
    path: &Path,
) -> Result<(), WorkspaceError> {
    // Only when it is empty.
    let _ = tokio::fs::remove_dir(path).await;
    if tokio::fs::try_exists(path).await? {
        return Err(stuck(from, format!("{} is there too", path.display())));
    }
    rename(from, path).await.map_err(|e| stuck(from, e))?;
    if let Some(main) = main {
        g.run(main, &["worktree", "repair", &path.to_string_lossy()])
            .await
            .map_err(|e| stuck(path, e))?;
    }
    Ok(())
}

/// Whether `path` is the top of a checkout that git knows.
pub(crate) async fn is_checkout(g: Git<'_>, path: &Path) -> bool {
    // Empty at the top. A folder git does not know fails, or is a subfolder of some other repo.
    path.join(".git").exists()
        && matches!(g.run(path, &["rev-parse", "--show-cdup"]).await, Ok(s) if s.is_empty())
}

/// One look through a row's folder.
struct Look<'a> {
    g: Git<'a>,
    row: &'a Row,
    repo: Option<&'a RepoConfig>,
    /// Commits the host has, such as the head of the row's PR. A squash merge leaves it on no branch there.
    saved: Vec<String>,
    /// Whether to ask the host.
    online: bool,
    untrusted: bool,
}

impl Look<'_> {
    /// `now` is where the folder is, `home` the path I know it by.
    async fn keep_if_needed(&mut self, now: &Path, home: &Path) -> Result<(), WorkspaceError> {
        let found = self.found(now).await.map_err(|e| stuck(home, e))?;
        if found.is_empty() {
            return Ok(());
        }
        Err(WorkspaceError::Kept {
            path: home.display().to_string(),
            why: format!("it has {}", found.join(", ")),
        })
    }

    async fn found(&mut self, folder: &Path) -> Result<Found, WorkspaceError> {
        let mut found = Found::new();
        let top = folder.join(".git").exists();
        if top || self.repo.is_some() {
            if !is_checkout(self.g, folder).await {
                let empty = std::fs::read_dir(folder)?.next().is_none();
                return Ok(match empty {
                    true => found,
                    false => vec!["files, but git does not know the folder".into()],
                });
            }
            found.extend(self.in_repo(folder, folder, true).await?);
        }
        let dir = folder.to_path_buf();
        let (inner, loose) = tokio::task::spawn_blocking(move || inner_repos(&dir))
            .await
            .map_err(std::io::Error::other)??;
        if !loose.is_empty() {
            // The folder of a row with no repo: nothing else has these.
            found.push(format!(
                "files ({})",
                names(loose.iter().map(String::as_str))
            ));
        }
        for repo in inner {
            let name = repo
                .strip_prefix(folder)
                .unwrap_or(&repo)
                .display()
                .to_string();
            if self.untrusted {
                // Its git config may be someone else's, so git is not run there.
                found.push(format!("a git repo in {name}"));
                continue;
            }
            let more = self.in_repo(&repo, folder, false).await?;
            found.extend(more.into_iter().map(|f| format!("{f} in {name}")));
        }
        Ok(found)
    }

    /// `top`: the row's own checkout, where the PR and the repo in config tell what is saved.
    async fn in_repo(
        &mut self,
        dir: &Path,
        folder: &Path,
        top: bool,
    ) -> Result<Found, WorkspaceError> {
        let g = self.g;
        let mut found = Found::new();
        let dirs = [
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ];
        let dirs = g.run(dir, &dirs).await?;
        let (own, common) = dirs
            .split_once('\n')
            .ok_or_else(|| WorkspaceError::Git(format!("no git folder for {}", dir.display())))?;
        let (own, common) = (Path::new(own.trim()), Path::new(common.trim()));
        // The branches and stashes of a worktree are in its main repo, which is not deleted.
        let worktree = own != common && !common.canonicalize()?.starts_with(folder.canonicalize()?);

        let status = [
            "-c",
            "core.longpaths=true",
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ];
        let changed = g.run_strict(dir, &status).await?;
        if !changed.is_empty() {
            // The output is trimmed, so the first line may lack its leading space.
            let changed = changed
                .lines()
                .filter_map(|l| l.trim_start().split_once(' '))
                .map(|(_, name)| name.trim());
            found.push(format!("uncommitted changes ({})", names(changed)));
        }
        // `status` says nothing about files with these marks. One that is not there loses nothing.
        let marked = g.run_strict(dir, &["ls-files", "-v", "-z"]).await?;
        let marked: Vec<&str> = marked
            .split('\0')
            .filter_map(|l| l.split_once(' '))
            .filter(|(mark, _)| *mark == "S" || mark.chars().any(char::is_lowercase))
            .map(|(_, name)| name)
            .filter(|name| {
                let there = dir.join(name).symlink_metadata();
                !there.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            })
            .collect();
        if !marked.is_empty() {
            let marked = names(marked.into_iter());
            found.push(format!("files git was told not to look at ({marked})"));
        }
        if ["rebase-merge", "rebase-apply"]
            .iter()
            .any(|d| own.join(d).exists())
        {
            found.push("a rebase that is not finished".into());
        }
        if own.join("locked").exists() {
            found.push("a lock from `git worktree lock`".into());
        }
        let modules = git_folders(&own.join("modules"))?;
        if worktree && !modules.is_empty() {
            // Its paths break when the folder is renamed, and git does not remove such a worktree.
            found.push("a submodule, which pabrica does not delete".into());
        }
        if !worktree {
            for m in &modules {
                let name = m.strip_prefix(own.join("modules")).unwrap_or(m).display();
                if self.untrusted {
                    found.push(format!("a submodule ({name})"));
                    continue;
                }
                let stash = self.stash(m).await?;
                let more = (stash.into_iter()).chain(self.unpushed(m, false, false).await?);
                found.extend(more.map(|f| format!("{f} in the submodule {name}")));
            }
            found.extend(self.stash(dir).await?);
            let others = std::fs::read_dir(common.join("worktrees"));
            if others.is_ok_and(|mut d| d.next().is_some()) {
                found.push("a worktree that depends on it".into());
            }
        }
        found.extend(self.unpushed(dir, worktree, top).await?);
        Ok(found)
    }

    async fn stash(&self, dir: &Path) -> Result<Option<String>, WorkspaceError> {
        let refs = self.g.run(dir, &["for-each-ref", "refs/stash"]).await?;
        Ok((!refs.is_empty()).then(|| "a stash".into()))
    }

    /// Fetches what every remote has now, into refs that only this check uses.
    async fn ask_remotes(&self, dir: &Path) -> Result<(), WorkspaceError> {
        for remote in self.g.run(dir, &["remote"]).await?.lines() {
            // No other ref changes: with the refspecs in config a prune may delete my own branches.
            let fetch = [
                "fetch",
                "-q",
                "--prune",
                "--no-prune-tags",
                "--no-tags",
                "--refmap=",
                "--no-write-fetch-head",
                "--no-auto-maintenance",
                "--recurse-submodules=no",
                remote,
                &format!("+refs/heads/*:refs/pabrica/now/{remote}/heads/*"),
                &format!("+refs/tags/*:refs/pabrica/now/{remote}/tags/*"),
            ];
            self.g.run(dir, &fetch).await?;
        }
        Ok(())
    }

    /// Commits that are on no remote, in the checkout and, in a clone, on every branch and tag.
    async fn unpushed(
        &mut self,
        dir: &Path,
        worktree: bool,
        top: bool,
    ) -> Result<Option<String>, WorkspaceError> {
        let g = self.g;
        let mut tips = Vec::new();
        // A repo with no commit yet has no HEAD.
        if let Ok(head) = g
            .run(dir, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
            .await
        {
            tips.push((head, "HEAD".to_owned()));
        }
        if !worktree {
            let refs = g
                .run(dir, &["for-each-ref", "--format=%(objectname) %(refname)"])
                .await?;
            let mine = |name: &str| {
                !["refs/remotes/", "refs/pabrica/", "refs/stash"]
                    .iter()
                    .any(|p| name.starts_with(p))
            };
            tips.extend(
                refs.lines()
                    .filter_map(|l| l.split_once(' '))
                    .filter(|(_, name)| mine(name))
                    .map(|(sha, name)| (sha.to_owned(), name.to_owned())),
            );
        }
        let mut saved = if top { self.saved.clone() } else { Vec::new() };
        if top && worktree {
            // What the base branch of the main repo has is kept there.
            if let Some(r) = self.repo {
                let base = r.default_branch.as_ref();
                let base = base.map_or("HEAD".to_owned(), |b| format!("refs/heads/{b}"));
                saved.extend(commit(g, &r.path, &base).await);
            }
            if self.row.kind == pabrica_core::RowKind::PrReview {
                // Where the checkout began: the PR's head at that time, which the author has.
                let log = g.run(dir, &["reflog", "show", "--format=%H", "HEAD"]).await;
                saved.extend(log.ok().and_then(|l| Some(l.lines().last()?.to_owned())));
            }
        }
        let mut risky = self.risky(dir, &tips, &saved, worktree, top).await?;
        if self.online && !worktree && !risky.is_empty() {
            // The refs of a remote here may be old: its branch may be gone there.
            self.ask_remotes(dir).await?;
            risky = self.risky(dir, &tips, &saved, worktree, top).await?;
        }
        if self.online
            && top
            && !risky.is_empty()
            && let Some(head) = pr_head_ref(self.row)
            && g.run(dir, &["fetch", "-q", "origin", &head]).await.is_ok()
            && let Some(sha) = commit(g, dir, "FETCH_HEAD").await
        {
            self.saved.push(sha.clone());
            saved.push(sha);
            risky = self.risky(dir, &tips, &saved, worktree, top).await?;
        }
        let Some(most) = risky.iter().map(|(n, _)| *n).max() else {
            return Ok(None);
        };
        let what = match most {
            1 => "commit that is",
            _ => "commits that are",
        };
        let names: Vec<&str> = risky
            .iter()
            .filter_map(|(_, r)| {
                r.strip_prefix("refs/heads/")
                    .or_else(|| r.strip_prefix("refs/"))
            })
            .collect();
        let on = match names.is_empty() {
            true => String::new(),
            false => format!(" on {}", names.join(" and ")),
        };
        Ok(Some(format!("{most} {what} not pushed{on}")))
    }

    /// The tips with commits that nothing outside the folder has, and how many.
    async fn risky(
        &self,
        dir: &Path,
        tips: &[(String, String)],
        saved: &[String],
        worktree: bool,
        top: bool,
    ) -> Result<Vec<(u64, String)>, WorkspaceError> {
        let mut known = Vec::new();
        for sha in saved {
            known.extend(commit(self.g, dir, sha).await);
        }
        let risky = ahead(self.g, dir, tips, &known, worktree).await?;
        let Some(source) = self.repo.filter(|_| top && !worktree) else {
            return Ok(risky);
        };
        // The repo a clone came from may have them too, on a branch or tag of its own.
        let mut left = Vec::new();
        for (n, name) in risky {
            let args = ["for-each-ref", "--count=1", "--contains"];
            let has = match commit(self.g, dir, &name).await {
                Some(sha) => {
                    let args = [&args[..], &[&sha, "refs/heads", "refs/tags"]].concat();
                    (self.g.run(&source.path, &args).await).is_ok_and(|s| !s.is_empty())
                }
                None => false,
            };
            if !has {
                left.push((n, name));
            }
        }
        Ok(left)
    }
}

/// The first three, and how many more there are.
fn names<'a>(all: impl Iterator<Item = &'a str>) -> String {
    let all: Vec<&str> = all.collect();
    let first = all.iter().take(3).copied().collect::<Vec<_>>().join(", ");
    match all.len().saturating_sub(3) {
        0 => first,
        n => format!("{first} and {n} more"),
    }
}

async fn commit(g: Git<'_>, dir: &Path, name: &str) -> Option<String> {
    let name = format!("{name}^{{commit}}");
    g.run(dir, &["rev-parse", "--verify", "--quiet", &name])
        .await
        .ok()
}

/// The tips with commits that are neither on a remote nor in `saved`, and how many. Only for a
/// worktree do its refs of a remote count: they are in the main repo, which is not deleted.
async fn ahead(
    g: Git<'_>,
    dir: &Path,
    tips: &[(String, String)],
    saved: &[String],
    worktree: bool,
) -> Result<Vec<(u64, String)>, WorkspaceError> {
    let count = async |shas: Vec<&str>| {
        let mut args = vec!["rev-list", "--count"];
        args.extend(shas);
        // `refs/pabrica` is what I fetched: the base and head of a review, and `ask_remotes`.
        args.extend(["--not", "--glob=refs/pabrica"]);
        args.extend(worktree.then_some("--remotes"));
        args.extend(saved.iter().map(String::as_str));
        let n = g.run(dir, &args).await?;
        (n.parse::<u64>()).map_err(|_| WorkspaceError::Git(format!("rev-list said {n}")))
    };
    let mut out = Vec::new();
    // Many at once first: a clone may have hundreds of tags, all of them on origin.
    for some in tips.chunks(100) {
        if count(some.iter().map(|(sha, _)| sha.as_str()).collect()).await? == 0 {
            continue;
        }
        for (sha, name) in some {
            match count(vec![sha]).await? {
                0 => {}
                n => out.push((n, name.clone())),
            }
        }
    }
    Ok(out)
}

/// The git repos inside `folder`, without the one it is, and the files outside all of them. Links
/// are not followed.
fn inner_repos(folder: &Path) -> std::io::Result<(Vec<PathBuf>, Vec<String>)> {
    let (mut found, mut loose) = (Vec::new(), Vec::new());
    let mut todo = vec![(folder.to_path_buf(), false)];
    while let Some((dir, in_repo)) = todo.pop() {
        let repo = dir.join(".git").symlink_metadata().is_ok();
        if repo && dir != folder {
            found.push(dir.clone());
        }
        let in_repo = in_repo || repo;
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_name() == ".git" {
                continue;
            }
            if entry.file_type()?.is_dir() {
                todo.push((path, in_repo));
            } else if !in_repo {
                let name = path.strip_prefix(folder).unwrap_or(&path);
                loose.push(name.display().to_string());
            }
        }
    }
    found.sort();
    loose.sort();
    Ok((found, loose))
}

/// The git folders of submodules, also of ones that are not checked out.
fn git_folders(modules: &Path) -> std::io::Result<Vec<PathBuf>> {
    let (mut found, mut todo) = (Vec::new(), vec![modules.to_path_buf()]);
    while let Some(dir) = todo.pop() {
        if !dir.exists() {
            continue;
        }
        if dir.join("HEAD").exists() && dir.join("objects").exists() {
            todo.push(dir.join("modules"));
            found.push(dir);
            continue;
        }
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                todo.push(entry.path());
            }
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(test)]
#[path = "removal_tests.rs"]
mod tests;
