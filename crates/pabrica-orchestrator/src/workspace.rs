//! One git worktree and branch per row. Owned by stream S8.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use pabrica_config::{Isolation, RepoConfig};
use pabrica_core::{Row, RowId};
use tokio::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    #[error("git failed: {0}")]
    Git(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("the repo folder {0} does not exist")]
    NoRepoFolder(String),
    /// Not removed, so no work is lost.
    #[error("kept {path}: {why}")]
    Kept { path: String, why: String },
    /// Not removed for now: worth another try.
    #[error("could not remove {path}: {why}")]
    Stuck { path: String, why: String },
}

/// A prepared working folder, and the branch it is on when the row owns one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    pub path: PathBuf,
    pub branch: Option<String>,
    /// What the session must know about its folder, such as where a review's diff is.
    pub brief: Option<String>,
    /// Env that every git run in the folder needs: [`safe_env`] on someone else's code.
    pub env: GitEnv,
}

/// Where a review's diff and file list go, ignored by git so the checkout stays clean.
pub const REVIEW_DIR: &str = ".pabrica-review";

/// The PR's code is fetched by a stranger's rules only up to this long.
const FETCH_LIMIT: std::time::Duration = std::time::Duration::from_secs(300);

#[async_trait]
pub trait Workspaces: Send + Sync {
    /// The row's folder. With no repo, a scratch folder. `untrusted`: it holds someone else's code.
    /// `clone`: the pool clone of the agent that runs it, which a row new to the pool takes.
    async fn ensure(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        untrusted: bool,
        clone: Option<&Path>,
    ) -> Result<Workspace, WorkspaceError>;
    /// The files that have unsaved text in the window now. A folder with one in it is not removed.
    fn note_unsaved(&self, _files: &[PathBuf]) {}
    /// Puts the folder back that a removal had renamed when it was cut off.
    async fn undo_removal(
        &self,
        _row: &Row,
        _repo: Option<&RepoConfig>,
        _untrusted: bool,
    ) -> Result<(), WorkspaceError> {
        Ok(())
    }
    /// Looks for work that a removal would lose, and asks the host what it has. May take minutes.
    /// Returns commits the host has, for `remove`. `pr_head`: the head of the row's PR there.
    async fn check_removal(
        &self,
        _row: &Row,
        _repo: Option<&RepoConfig>,
        pr_head: Option<&str>,
        _untrusted: bool,
    ) -> Result<Vec<String>, WorkspaceError> {
        Ok(pr_head.map(Into::into).into_iter().collect())
    }
    /// Takes the folder out of use, unless it has work that is neither pushed nor in `saved`.
    /// Frees a pool clone. Talks to no host.
    async fn remove(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        saved: &[String],
        untrusted: bool,
    ) -> Result<(), WorkspaceError>;
    /// Deletes the files of a folder that `remove` took out of use. May take minutes.
    async fn delete_removed(
        &self,
        _row: &Row,
        _repo: Option<&RepoConfig>,
        _untrusted: bool,
    ) -> Result<(), WorkspaceError> {
        Ok(())
    }
    /// Pushes the row's branch to `origin`: never forced, never the default branch.
    async fn push(
        &self,
        _row: &Row,
        _repo: Option<&RepoConfig>,
        _untrusted: bool,
    ) -> Result<PushOutcome, WorkspaceError> {
        Ok(PushOutcome::Skipped("pushing is not supported here".into()))
    }
    /// Merges `origin/<default branch>` into the row's branch (`row.update_branch`). Never rebases;
    /// a conflict is undone, so the folder is left as it was.
    async fn merge_base(
        &self,
        _row: &Row,
        _repo: Option<&RepoConfig>,
        _untrusted: bool,
    ) -> Result<MergeOutcome, WorkspaceError> {
        Ok(MergeOutcome::Skipped(
            "updating a branch is not supported here".into(),
        ))
    }
    /// Where a PR for the row's branch goes: `origin`'s URL and the default branch.
    /// `None` when there is no folder or no origin.
    async fn pr_target(
        &self,
        _row: &Row,
        _repo: Option<&RepoConfig>,
        _untrusted: bool,
    ) -> Result<Option<PrTarget>, WorkspaceError> {
        Ok(None)
    }
    /// The repo's clone pool, after freeing clones whose row is not in `open`. `None`: no pool.
    fn pool(&self, _repo: &RepoConfig, _open: &HashSet<RowId>) -> Option<PoolSlots> {
        None
    }
}

/// What a repo's clone pool has left.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PoolSlots {
    /// Clones on disk that no row holds.
    pub free: Vec<PathBuf>,
    /// The clone each row holds.
    pub held: BTreeMap<RowId, PathBuf>,
}

/// Which row holds which pool clone.
type PoolMap = BTreeMap<RowId, PathBuf>;

/// Under the data folder, so a row keeps its clone across a restart.
const POOL_FILE: &str = "pool.json";

/// What a new PR needs from the checkout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrTarget {
    /// `origin`'s URL, e.g. `git@github.com:o/app.git`.
    pub origin: String,
    pub base: String,
}

/// What merging the base in did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeOutcome {
    Merged,
    UpToDate,
    /// Conflicted and undone; the branch head it conflicted at.
    Conflict {
        head_sha: String,
    },
    Skipped(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushOutcome {
    Pushed {
        branch: String,
        commit: String,
    },
    /// Nothing to push to, such as a repo with no `origin`.
    Skipped(String),
}

/// `fix-login-a1b2c3`: the title, then the end of the row id so slugs never collide.
pub fn row_slug(row: &Row) -> String {
    let mut s: String = row
        .title
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    while s.contains("--") {
        s = s.replace("--", "-");
    }
    let s: String = s.trim_matches('-').chars().take(40).collect();
    format!("{}-{}", s.trim_end_matches('-'), slug_tail(row))
}

/// The part of [`row_slug`] that a new title does not change.
pub(crate) fn slug_tail(row: &Row) -> &str {
    let id = row.id.as_str();
    &id[id.len().saturating_sub(6)..]
}

/// Worktrees under `<data>/worktrees/<repo>/<row-slug>`, using the `git` CLI.
pub struct GitWorkspaces {
    pub root: PathBuf,
    /// Read from [`POOL_FILE`] on first use.
    pool: Mutex<Option<PoolMap>>,
    /// Clones last seen with uncommitted changes, and when: not offered as free for [`DIRTY_FOR`].
    dirty: Mutex<HashMap<PathBuf, std::time::Instant>>,
    /// The running programs, read at most every [`PROCS_FOR`]: a clone one of mine works in is not free.
    procs: Mutex<
        Option<(
            std::time::Instant,
            std::sync::Arc<Vec<crate::outside::Proc>>,
        )>,
    >,
    /// For the Claude path the clone set-up prompt runs with; none in tests.
    config: Option<std::sync::Arc<dyn pabrica_config::ConfigApi>>,
    /// Files with text in the window that is not saved yet: their folders are kept.
    pub(crate) unsaved: Mutex<Vec<PathBuf>>,
}

/// How long a clone with uncommitted changes stays off the free list before it is checked again.
const DIRTY_FOR: std::time::Duration = std::time::Duration::from_secs(120);
/// The longest a clone set-up prompt may run.
const SET_UP_FOR: std::time::Duration = std::time::Duration::from_secs(300);
/// How long one read of the running programs is reused.
const PROCS_FOR: std::time::Duration = std::time::Duration::from_secs(15);

impl GitWorkspaces {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.to_path_buf(),
            pool: Mutex::new(None),
            dirty: Mutex::default(),
            procs: Mutex::default(),
            config: None,
            unsaved: Mutex::default(),
        }
    }

    /// The clones among `clones` that a program not started by pabrica is working in, and which program.
    fn used_outside(&self, clones: &[PathBuf]) -> HashMap<PathBuf, String> {
        let procs = {
            let mut g = self.procs.lock().unwrap_or_else(PoisonError::into_inner);
            match &*g {
                Some((at, p)) if at.elapsed() < PROCS_FOR => p.clone(),
                _ => {
                    let p = std::sync::Arc::new(crate::outside::running());
                    *g = Some((std::time::Instant::now(), p.clone()));
                    p
                }
            }
        };
        crate::outside::clones_in_use(&procs, std::process::id(), clones)
    }

    /// Reads the Claude path from `config`, for repos with a clone set-up prompt.
    pub fn with_config(mut self, config: std::sync::Arc<dyn pabrica_config::ConfigApi>) -> Self {
        self.config = Some(config);
        self
    }

    /// Runs the repo's clone set-up prompt in a dirty clone, once per [`DIRTY_FOR`], and says
    /// whether the clone is clean afterwards. The prompt decides what to stash and what to keep.
    async fn set_up_clone(&self, clone: &Path, repo: &RepoConfig) -> bool {
        let Some(prompt) = repo.init_prompt.as_deref().filter(|p| !p.trim().is_empty()) else {
            return false;
        };
        let recent = self
            .dirty
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(clone)
            .is_some_and(|at| at.elapsed() < DIRTY_FOR);
        if recent {
            return false;
        }
        let claude = self
            .config
            .as_ref()
            .and_then(|c| c.current().agents.claude_path.clone())
            .map_or_else(|| "claude".to_owned(), |p| p.to_string_lossy().into_owned());
        tracing::info!(
            "pool clone {}: running the clone set-up prompt",
            clone.display()
        );
        let name = clone.file_name().map_or_else(
            || clone.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let _temp = crate::temp::start(format!("set up clone {name}"));
        let mut cmd = Command::new(&claude);
        cmd.args(["-p", prompt, "--allowedTools", "Bash(git:*)"])
            .current_dir(clone)
            .env("GIT_TERMINAL_PROMPT", "0")
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        match tokio::time::timeout(SET_UP_FOR, cmd.output()).await {
            Ok(Ok(out)) if out.status.success() => {}
            Ok(Ok(out)) => tracing::warn!(
                "clone set-up in {} failed: {}",
                clone.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
            Ok(Err(e)) => tracing::warn!("clone set-up in {} did not start: {e}", clone.display()),
            Err(_) => tracing::warn!("clone set-up in {} timed out", clone.display()),
        }
        matches!(git(clone, &["status", "--porcelain"]).await, Ok(s) if s.is_empty())
    }

    /// Runs `f` on the row-to-clone map, and saves the map when `f` changed it.
    fn with_pool<T>(&self, f: impl FnOnce(&mut PoolMap) -> T) -> T {
        let file = self.root.join(POOL_FILE);
        let mut g = self.pool.lock().unwrap_or_else(PoisonError::into_inner);
        let map = g.get_or_insert_with(|| {
            std::fs::read(&file)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default()
        });
        let before = map.clone();
        let out = f(map);
        if *map != before {
            let saved = serde_json::to_vec_pretty(map)
                .map_err(std::io::Error::other)
                .and_then(|b| {
                    std::fs::create_dir_all(&self.root)?;
                    std::fs::write(&file, b)
                });
            if let Err(e) = saved {
                tracing::warn!("could not save {}: {e}", file.display());
            }
        }
        out
    }

    /// The clone the row holds, if it is still on disk.
    fn held_clone(&self, row: &Row) -> Option<PathBuf> {
        self.with_pool(|m| m.get(&row.id).cloned())
            .filter(|p| p.is_dir())
    }

    /// The clone the row holds, else a free one with no uncommitted changes, on the row's branch.
    async fn pooled(
        &self,
        row: &Row,
        repo: &RepoConfig,
        branch: Option<String>,
        want: Option<&Path>,
    ) -> Result<Workspace, WorkspaceError> {
        let ws = |path| Workspace {
            path,
            branch: branch.clone(),
            brief: None,
            env: Vec::new(),
        };
        if let Some(p) = self.held_clone(row) {
            return Ok(ws(p));
        }
        let taken: Vec<PathBuf> = self.with_pool(|m| m.values().cloned().collect());
        let outside = self.used_outside(&repo.pool);
        let mut skipped = Vec::new();
        let mut picked = None;
        for p in repo
            .pool
            .iter()
            // The agent's own clone when it has one, else any free one.
            .filter(|p| want.is_none_or(|w| w == p.as_path()))
            .filter(|p| p.is_dir() && !taken.contains(p))
        {
            // I am working in it myself: never take it, nor tidy it with the set-up prompt.
            if let Some(prog) = outside.get(p) {
                let why = format!("in use outside pabrica by {prog}");
                tracing::info!("pool clone {} skipped: {why}", p.display());
                skipped.push(format!("{}: {why}", p.display()));
                continue;
            }
            // Someone's half-done work: never switch it away.
            let why = match git(p, &["status", "--porcelain"]).await {
                Ok(s) if s.is_empty() => {
                    self.dirty
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(p);
                    picked = Some(p.clone());
                    break;
                }
                Ok(_) if self.set_up_clone(p, repo).await => {
                    picked = Some(p.clone());
                    break;
                }
                Ok(_) => {
                    let now = std::time::Instant::now();
                    self.dirty
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(p.clone(), now);
                    "it has uncommitted changes".to_owned()
                }
                Err(e) => e.to_string(),
            };
            tracing::info!("pool clone {} skipped: {why}", p.display());
            skipped.push(format!("{}: {why}", p.display()));
        }
        let Some(path) = picked else {
            let why = if skipped.is_empty() {
                "every clone is in use".to_owned()
            } else {
                skipped.join("; ")
            };
            return Err(WorkspaceError::Git(format!(
                "{} {}: {why}",
                crate::state::NO_FREE_CLONE,
                repo.id
            )));
        };
        if let Some(b) = &branch {
            switch_pool_clone(&path, repo, b).await?;
        }
        self.with_pool(|m| m.insert(row.id.clone(), path.clone()));
        Ok(ws(path))
    }

    pub(crate) fn place(&self, row: &Row, repo: Option<&RepoConfig>) -> PathBuf {
        let all = match repo {
            Some(r) => self.root.join("worktrees").join(r.id.as_str()),
            None => self.root.join("scratch"),
        };
        let path = all.join(row_slug(row));
        if path.exists() {
            return path;
        }
        // The row may have had another title when its folder was made.
        let end = format!("-{}", slug_tail(row));
        let made = std::fs::read_dir(&all).into_iter().flatten().flatten();
        made.map(|e| e.path())
            .find(|p| p.is_dir() && p.to_string_lossy().ends_with(&end))
            .unwrap_or(path)
    }

    /// [`safe_env`] for an untrusted row, naming every filter driver git config knows; else empty.
    pub(crate) async fn git_env(
        &self,
        repo: Option<&RepoConfig>,
        untrusted: bool,
    ) -> Result<GitEnv, WorkspaceError> {
        if !untrusted {
            return Ok(Vec::new());
        }
        let hooks = self.root.join("no-hooks");
        tokio::fs::create_dir_all(&hooks).await?;
        let cwd = repo.map_or(self.root.as_path(), |r| r.path.as_path());
        // Exit 1 means no filters at all.
        let keys = git(
            cwd,
            &["config", "--name-only", "--get-regexp", r"^filter\."],
        )
        .await
        .unwrap_or_default();
        Ok(safe_env(&hooks, keys.lines().filter_map(filter_name)))
    }
}

/// The repo's default branch: config, then `origin/HEAD`, then what origin says. Never a guess.
async fn default_branch(g: Git<'_>, repo: &RepoConfig, path: &Path) -> Option<String> {
    if let Some(b) = &repo.default_branch {
        return Some(b.clone());
    }
    if let Ok(b) = g
        .run(path, &["rev-parse", "--abbrev-ref", "origin/HEAD"])
        .await
    {
        return Some(b.trim_start_matches("origin/").to_owned());
    }
    let out = g
        .run(path, &["ls-remote", "--symref", "origin", "HEAD"])
        .await
        .ok()?;
    out.lines()
        .find_map(|l| l.strip_prefix("ref: refs/heads/"))
        .and_then(|l| l.split_whitespace().next())
        .map(str::to_owned)
}

/// Someone else's code never runs in my own checkouts: an untrusted row skips the clone pool,
/// and an `in_place` repo gives it a worktree.
pub(crate) fn sandboxed(repo: Option<&RepoConfig>, untrusted: bool) -> Option<RepoConfig> {
    let mut r = repo?.clone();
    // Pool clones take untrusted rows too, with hooks and filters off (`git_env`).
    if untrusted && r.isolation == Isolation::InPlace {
        r.isolation = Isolation::Worktree;
    }
    Some(r)
}

/// The repo and trust for the folder a row had to itself. `None`: it had a pool clone or the repo's own folder.
fn removable(
    row: &Row,
    repo: Option<&RepoConfig>,
    untrusted: bool,
) -> Option<(Option<RepoConfig>, bool)> {
    let untrusted = untrusted || row.kind == pabrica_core::RowKind::PrReview;
    let repo = sandboxed(repo, untrusted);
    let shared = |r: &RepoConfig| !r.pool.is_empty() || r.isolation == Isolation::InPlace;
    (!repo.as_ref().is_some_and(shared)).then_some((repo, untrusted))
}

/// Fetches, then puts a pool clone on `branch`: the local branch if there is one, so its commits
/// stay, else origin's, else a new one off the default branch.
async fn switch_pool_clone(
    path: &Path,
    repo: &RepoConfig,
    branch: &str,
) -> Result<(), WorkspaceError> {
    keep_detached(path).await?;
    // Offline still works, from the clone's own refs.
    if let Err(e) = git(path, &["fetch", "-q", "origin"]).await {
        tracing::warn!("fetch in {}: {e}", path.display());
    }
    let local = format!("refs/heads/{branch}");
    if git(path, &["rev-parse", "--verify", "--quiet", &local])
        .await
        .is_ok()
    {
        git(path, &["checkout", "-q", branch]).await?;
        return Ok(());
    }
    let mut starts = vec![format!("refs/remotes/origin/{branch}")];
    if let Some(d) = default_branch(Git(&[]), repo, path).await {
        starts.extend([
            format!("refs/remotes/origin/{d}"),
            format!("refs/heads/{d}"),
        ]);
    }
    let mut start = "HEAD".to_owned();
    for s in starts {
        if git(path, &["rev-parse", "--verify", "--quiet", &s])
            .await
            .is_ok()
        {
            start = s;
            break;
        }
    }
    git(path, &["checkout", "-q", "-B", branch, &start]).await?;
    Ok(())
}

/// Gives commits on a detached HEAD a branch before a checkout leaves them on none.
/// `refs/pabrica/head` is where a review began, so the author's commits get no branch.
async fn keep_detached(path: &Path) -> Result<(), WorkspaceError> {
    let detached = git(path, &["rev-parse", "--abbrev-ref", "HEAD"]).await;
    if !detached.is_ok_and(|b| b == "HEAD") {
        return Ok(());
    }
    // Not `--all`, which counts HEAD itself.
    let loose = [
        "rev-list",
        "--count",
        "HEAD",
        "--not",
        "--branches",
        "--tags",
        "--remotes",
        "--glob=refs/pabrica",
    ];
    if git(path, &loose).await? != "0" {
        let sha = git(path, &["rev-parse", "--short", "HEAD"]).await?;
        let name = format!("pabrica/kept-{sha}");
        git(path, &["branch", "--force", &name, "HEAD"]).await?;
        tracing::info!("commits in {} are kept on {name}", path.display());
    }
    Ok(())
}

/// Frees a pool clone: back on the default branch when clean, else left as it is.
async fn release_pool_clone(path: &Path, repo: &RepoConfig) {
    let clean = git(path, &["status", "--porcelain"])
        .await
        .is_ok_and(|s| s.is_empty());
    if !clean {
        tracing::info!(
            "pool clone {} left on its branch: not clean",
            path.display()
        );
        return;
    }
    if let Err(e) = keep_detached(path).await {
        tracing::warn!("pool clone {} left as it is: {e}", path.display());
        return;
    }
    if let Some(d) = default_branch(Git(&[]), repo, path).await
        && let Err(e) = git(path, &["checkout", "-q", &d]).await
    {
        tracing::warn!("pool clone {} left on its branch: {e}", path.display());
    }
}

/// The longest git may work in a folder.
const GIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(5 * 60);
/// The longest git may take to talk to a host or to write a whole checkout.
const GIT_SLOW_LIMIT: std::time::Duration = std::time::Duration::from_secs(20 * 60);

fn git_limit(args: &[&str]) -> std::time::Duration {
    match args.first() {
        Some(&("clone" | "fetch" | "push" | "ls-remote" | "checkout" | "worktree" | "merge")) => {
            GIT_SLOW_LIMIT
        }
        _ => GIT_LIMIT,
    }
}

/// Env for git, a session or a shell in a folder: empty for my own code.
pub type GitEnv = Vec<(String, String)>;

/// Git with an env: plain for my own code, [`safe_env`] for someone else's.
#[derive(Clone, Copy)]
pub(crate) struct Git<'a>(pub(crate) &'a [(String, String)]);

impl Git<'_> {
    pub(crate) async fn run(self, cwd: &Path, args: &[&str]) -> Result<String, WorkspaceError> {
        run_git(cwd, args, self.0).await
    }

    /// Any warning is an error too, for a look that must see everything.
    pub(crate) async fn run_strict(
        self,
        cwd: &Path,
        args: &[&str],
    ) -> Result<String, WorkspaceError> {
        let (out, warned) = git_output(git_limit(args), cwd, args, self.0).await?;
        match warned.is_empty() {
            true => Ok(out),
            false => Err(WorkspaceError::Git(format!(
                "git {}: {warned}",
                args.join(" ")
            ))),
        }
    }
}

const LEFTOVER_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Deletes what a save in the Files tab leaves in a repo when pabrica is killed during it, so
/// `git add -A` cannot take it. Files git tracks or ignores are not looked at.
pub(crate) async fn remove_leftovers(folder: &Path, running: impl FnOnce() -> Vec<u32>) {
    let new = ["ls-files", "--others", "--exclude-standard", "-z"];
    let Ok(new) = git(folder, &new).await else {
        return;
    };
    // Without the file it was for, a temp file is the only copy, so it is kept.
    let writer = |rel: &str| {
        let path = folder.join(rel);
        let (file, pid) = pabrica_config::temp_writer(path.file_name()?.to_str()?)?;
        path.with_file_name(file).exists().then_some(pid)
    };
    let found: Vec<_> = new
        .split('\0')
        .filter_map(|rel| Some((folder.join(rel), writer(rel)?)))
        // Of the entry itself, so a link is not a file here. A pabrica in WSL or a container is
        // not in `running`, so a new file is left alone.
        .filter(|(p, _)| {
            let old = |m: &std::fs::Metadata| m.modified().ok()?.elapsed().ok();
            p.symlink_metadata()
                .is_ok_and(|m| m.is_file() && old(&m).is_some_and(|a| a > LEFTOVER_AGE))
        })
        .collect();
    if found.is_empty() {
        return;
    }
    let running = running();
    for (path, _) in found.iter().filter(|(_, pid)| !running.contains(pid)) {
        if let Err(e) = std::fs::remove_file(path) {
            tracing::warn!("could not delete {}: {e}", path.display());
        }
    }
}

async fn git(cwd: &Path, args: &[&str]) -> Result<String, WorkspaceError> {
    run_git(cwd, args, &[]).await
}

/// Config that keeps someone else's code from running anything through git: no hooks (a repo's
/// `core.hooksPath` may point into the PR), no filter drivers its `.gitattributes` picks, no
/// fsmonitor, no submodules, no LFS downloads. Passed as `GIT_CONFIG_*` so it wins over every file.
fn safe_env<'a>(hooks: &Path, filters: impl IntoIterator<Item = &'a str>) -> GitEnv {
    let mut cfg: Vec<(String, String)> = vec![
        (
            "core.hooksPath".into(),
            hooks.to_string_lossy().into_owned(),
        ),
        ("core.fsmonitor".into(), "false".into()),
        ("submodule.recurse".into(), "false".into()),
    ];
    let names: std::collections::BTreeSet<&str> = filters.into_iter().collect();
    for name in names {
        // An empty command is no filter; `required` would otherwise fail the checkout.
        for key in ["smudge", "clean", "process"] {
            cfg.push((format!("filter.{name}.{key}"), String::new()));
        }
        cfg.push((format!("filter.{name}.required"), "false".into()));
    }
    let mut env: GitEnv = vec![
        ("GIT_CONFIG_COUNT".into(), cfg.len().to_string()),
        ("GIT_LFS_SKIP_SMUDGE".into(), "1".into()),
    ];
    for (i, (k, v)) in cfg.into_iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{i}"), k));
        env.push((format!("GIT_CONFIG_VALUE_{i}"), v));
    }
    env
}

/// `lfs` from `filter.lfs.smudge`; a driver name may hold dots.
fn filter_name(key: &str) -> Option<&str> {
    let rest = key.strip_prefix("filter.")?;
    rest.rsplit_once('.').map(|(name, _)| name)
}

async fn run_git(
    cwd: &Path,
    args: &[&str],
    env: &[(String, String)],
) -> Result<String, WorkspaceError> {
    run_git_for(git_limit(args), cwd, args, env).await
}

async fn run_git_for(
    limit: std::time::Duration,
    cwd: &Path,
    args: &[&str],
    env: &[(String, String)],
) -> Result<String, WorkspaceError> {
    Ok(git_output(limit, cwd, args, env).await?.0)
}

/// What git printed, and what it said on stderr.
async fn git_output(
    limit: std::time::Duration,
    cwd: &Path,
    args: &[&str],
    env: &[(String, String)],
) -> Result<(String, String), WorkspaceError> {
    let mut cmd = Command::new("git");
    // No console window per git call: the app has none of its own to share.
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let run = cmd
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        // A credential prompt would hang the engine; fail instead.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .envs(env.iter().map(|(k, v)| (k, v)))
        .kill_on_drop(true)
        .output();
    let Ok(out) = tokio::time::timeout(limit, run).await else {
        return Err(WorkspaceError::Git(format!(
            "git {} was stopped after {} seconds",
            args.join(" "),
            limit.as_secs()
        )));
    };
    let out = out?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_owned();
    let said = text(&out.stderr);
    if out.status.success() {
        Ok((text(&out.stdout), said))
    } else {
        Err(WorkspaceError::Git(format!(
            "git {}: {said}",
            args.join(" ")
        )))
    }
}

/// The ref a PR's head can be fetched from, by host.
pub(crate) fn pr_head_ref(row: &Row) -> Option<String> {
    let pr = row.pr.as_ref()?;
    if pr.provider.as_str().starts_with("gitlab") {
        Some(format!("merge-requests/{}/head", pr.number))
    } else {
        Some(format!("pull/{}/head", pr.number))
    }
}

/// `https://<host>/<repo>.git` for a GitHub or GitLab PR; `None` for other hosts or odd names.
fn pr_clone_url(pr: &pabrica_core::PrRef) -> Option<String> {
    let (kind, host) = pr.provider.as_str().split_once(':')?;
    let plain = |s: &str, extra: char| {
        !s.is_empty()
            && !s.starts_with(['-', '.', '/'])
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c) || c == extra)
    };
    (matches!(kind, "github" | "gitlab") && plain(host, ':') && plain(&pr.repo, '/'))
        .then(|| format!("https://{host}/{}.git", pr.repo))
}

/// Writes the PR's diff against `base` and its changed files under [`REVIEW_DIR`], and says where they are.
async fn write_review_files(g: Git<'_>, path: &Path, base: &str, head: &str) -> Option<String> {
    let range = format!("{base}...{head}");
    // No external diff tools or textconv drivers: the PR's `.gitattributes` could pick them.
    let diff = ["diff", "--no-ext-diff", "--no-textconv", "--no-color"];
    let patch = g.run(path, &[&diff[..], &[range.as_str()]].concat()).await;
    let files = g
        .run(
            path,
            &[&diff[..], &["--name-status", range.as_str()]].concat(),
        )
        .await;
    let (Ok(patch), Ok(files)) = (patch, files) else {
        return None;
    };
    let dir = path.join(REVIEW_DIR);
    let written = async {
        tokio::fs::create_dir_all(&dir).await?;
        tokio::fs::write(dir.join(".gitignore"), "*\n").await?;
        tokio::fs::write(dir.join("pr.diff"), patch + "\n").await?;
        tokio::fs::write(dir.join("files.txt"), files + "\n").await
    };
    written.await.ok()?;
    review_brief(path)
}

/// The brief for a review folder that already has its diff.
fn review_brief(path: &Path) -> Option<String> {
    path.join(REVIEW_DIR).join("pr.diff").exists().then(|| {
        format!(
            "The folder is the PR's code at its head commit. The PR's diff against its base is in \
             `{REVIEW_DIR}/pr.diff` and the changed files are in `{REVIEW_DIR}/files.txt`. Read those first."
        )
    })
}

/// Why a review has no code, for the session: it should block and say so rather than hunt for it.
fn unreachable_brief(pr: Option<&pabrica_core::PrRef>, why: &str) -> String {
    let what = pr.map_or_else(|| "this row".to_owned(), |p| format!("PR {p}"));
    format!(
        "pabrica could not get the code of {what}: {why}. The working folder has no checkout and \
         no diff. Do not try other ways to fetch it. Call `task.block` at once and say that the \
         PR's code is not reachable, so I can add its repo to pabrica's config or check access."
    )
}

/// A review with no repo in config: fetch the PR head and the host's default branch straight from the host.
async fn fetch_review(
    g: Git<'_>,
    path: &Path,
    url: &str,
    head_ref: &str,
) -> Result<Option<String>, WorkspaceError> {
    let head = "refs/pabrica/head";
    let base = "refs/pabrica/base";
    if g.run(path, &["rev-parse", "--verify", "--quiet", head])
        .await
        .is_err()
    {
        g.run(path, &["init", "-q"]).await?;
        let head_spec = format!("+{head_ref}:{head}");
        let base_spec = format!("+HEAD:{base}");
        let fetch = async {
            let both = ["fetch", "-q", "--no-tags", url, &head_spec, &base_spec];
            if g.run(path, &both).await.is_err() {
                g.run(path, &["fetch", "-q", "--no-tags", url, &head_spec])
                    .await?;
            }
            g.run(path, &["checkout", "-q", "--detach", head]).await
        };
        match tokio::time::timeout(FETCH_LIMIT, fetch).await {
            Ok(r) => r?,
            Err(_) => return Err(WorkspaceError::Git(format!("fetching {url} took too long"))),
        };
    }
    Ok(Some(
        write_review_files(g, path, base, head)
            .await
            .unwrap_or_else(|| HEAD_ONLY.to_owned()),
    ))
}

const HEAD_ONLY: &str = "The folder is the PR's code at its head commit. pabrica could not work out \
     its base, so there is no diff: say so in your review.";

/// `git worktree add` to `p`, where nothing is yet. One that was cut off is taken away again.
async fn add_worktree(
    g: Git<'_>,
    main: &Path,
    p: &str,
    args: &[&str],
) -> Result<(), WorkspaceError> {
    let before = g.run(main, &["worktree", "list", "--porcelain"]).await?;
    // By name, as git may spell the rest of the path in another way. A slug is unique.
    let name = Path::new(p).file_name();
    let known = before
        .lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .any(|w| Path::new(w).file_name() == name);
    let added = g.run(main, &[&["worktree", "add"], args].concat()).await;
    // One git knew before is not mine to undo: its files may only be somewhere else.
    if added.is_err() && !known {
        // Forced, as nobody has worked in it.
        let _ = g.run(main, &["worktree", "remove", "--force", p]).await;
    }
    added.map(drop)
}

/// `in_place`: the repo folder itself, switched to the row's branch (or PR head) when clean.
async fn check_out_in_place(
    row: &Row,
    repo: &RepoConfig,
    branch: Option<String>,
) -> Result<Workspace, WorkspaceError> {
    let path = repo.path.clone();
    let current = git(&path, &["rev-parse", "--abbrev-ref", "HEAD"]).await?;
    if branch.as_ref().is_some_and(|b| *b == current) {
        return Ok(Workspace {
            path,
            branch,
            brief: None,
            env: Vec::new(),
        });
    }
    // Switching would carry someone else's half-done work onto this row's branch.
    if !git(&path, &["status", "--porcelain"]).await?.is_empty() {
        return Err(WorkspaceError::Git(format!(
            "{} has uncommitted changes on {current}; commit or stash them before this row runs",
            path.display()
        )));
    }
    match (&branch, pr_head_ref(row)) {
        (Some(b), _) => {
            let exists = git(
                &path,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{b}"),
                ],
            )
            .await
            .is_ok();
            if exists {
                git(&path, &["checkout", b]).await?;
            } else {
                let base = match &repo.default_branch {
                    Some(base) => base.clone(),
                    None => current,
                };
                git(&path, &["checkout", "-b", b, &base]).await?;
            }
        }
        (None, Some(head)) => {
            git(&path, &["fetch", "origin", &head]).await?;
            git(&path, &["checkout", "--detach", "FETCH_HEAD"]).await?;
        }
        (None, None) => {}
    }
    Ok(Workspace {
        path,
        branch,
        brief: None,
        env: Vec::new(),
    })
}

#[async_trait]
impl Workspaces for GitWorkspaces {
    async fn ensure(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        untrusted: bool,
        clone: Option<&Path>,
    ) -> Result<Workspace, WorkspaceError> {
        let review = row.kind == pabrica_core::RowKind::PrReview;
        let untrusted = untrusted || review;
        let repo = sandboxed(repo, untrusted);
        let repo = repo.as_ref();
        let path = self.place(row, repo);
        let env = self.git_env(repo, untrusted).await?;
        let g = Git(&env);
        let Some(repo) = repo else {
            if !path.exists() {
                self.settle(row, None, g).await?;
            }
            tokio::fs::create_dir_all(&path).await?;
            let brief = if review {
                Some(match (row.pr.as_ref(), pr_head_ref(row)) {
                    (Some(pr), Some(head_ref)) => match pr_clone_url(pr) {
                        Some(url) => match fetch_review(g, &path, &url, &head_ref).await {
                            Ok(b) => b.unwrap_or_else(|| HEAD_ONLY.to_owned()),
                            Err(e) => {
                                tracing::warn!("review of {pr}: {e}");
                                unreachable_brief(
                                    Some(pr),
                                    &format!("fetching it from {url} failed"),
                                )
                            }
                        },
                        None => unreachable_brief(
                            Some(pr),
                            "its host can only be reached through a repo in pabrica's config",
                        ),
                    },
                    _ => unreachable_brief(None, "the row has no PR"),
                })
            } else {
                None
            };
            return Ok(Workspace {
                path,
                branch: None,
                brief,
                env,
            });
        };
        if repo.pool.is_empty() && !repo.path.exists() {
            return Err(WorkspaceError::NoRepoFolder(
                repo.path.display().to_string(),
            ));
        }
        let branch = (!review).then(|| {
            row.branch
                .clone()
                .unwrap_or_else(|| format!("pabrica/{}", row_slug(row)))
        });
        if !repo.pool.is_empty() {
            let mut ws = self.pooled(row, repo, branch, clone).await?;
            // A review checks out the PR's head, detached; freeing the clone goes back to the default branch.
            if let (true, Some(head)) = (review, pr_head_ref(row)) {
                let base = default_branch(g, repo, &ws.path)
                    .await
                    .map_or_else(|| "HEAD".to_owned(), |b| format!("origin/{b}"));
                g.run(&ws.path, &["fetch", "origin", &head]).await?;
                g.run(&ws.path, &["checkout", "-q", "--detach", "FETCH_HEAD"])
                    .await?;
                g.run(&ws.path, &["update-ref", "refs/pabrica/head", "HEAD"])
                    .await?;
                ws.brief = Some(
                    write_review_files(g, &ws.path, &base, "HEAD")
                        .await
                        .unwrap_or_else(|| HEAD_ONLY.to_owned()),
                );
            }
            ws.env = env;
            return Ok(ws);
        }
        if repo.isolation == Isolation::InPlace {
            return check_out_in_place(row, repo, branch).await;
        }
        let empty = |d: &Path| std::fs::read_dir(d).is_ok_and(|mut d| d.next().is_none());
        if !path.exists() || empty(&path) {
            // The row opened again after a removal was cut off, and its work is in that folder.
            self.settle(row, Some(repo), g).await?;
        }
        if path.exists() && !empty(&path) {
            // What a removal that stopped halfway left has no code, and may be the last copy of a file.
            if !crate::removal::is_checkout(g, &path).await {
                return Err(WorkspaceError::Git(format!(
                    "{} is there, but git does not know it. Look through it, move or delete it, and try again",
                    path.display()
                )));
            }
            let brief = review_brief(&path);
            return Ok(Workspace {
                path,
                branch,
                brief,
                env,
            });
        }
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let p = path.to_string_lossy().to_string();
        let base = match &repo.default_branch {
            Some(b) => b.clone(),
            None => {
                g.run(&repo.path, &["rev-parse", "--abbrev-ref", "HEAD"])
                    .await?
            }
        };
        if repo.isolation == Isolation::Clone {
            let src = repo.path.to_string_lossy().to_string();
            let made = async {
                // Workspace paths are deep; without long paths a checkout on Windows stops at 260 characters.
                let clone = [
                    "clone",
                    "-c",
                    "core.longpaths=true",
                    "--branch",
                    &base,
                    &src,
                    &p,
                ];
                g.run(&self.root, &clone).await?;
                // Pushes go where the source repo pushes, never back into the local folder.
                match g.run(&repo.path, &["remote", "get-url", "origin"]).await {
                    Ok(url) => g.run(&path, &["remote", "set-url", "origin", &url]).await?,
                    Err(_) => g.run(&path, &["remote", "remove", "origin"]).await?,
                };
                if let Some(b) = &branch {
                    let start = match g.run(&path, &["fetch", "origin", b]).await {
                        Ok(_) => "FETCH_HEAD",
                        Err(_) => "HEAD",
                    };
                    g.run(&path, &["checkout", "-B", b, start]).await?;
                }
                let mut brief = None;
                if let (true, Some(head)) = (review, pr_head_ref(row)) {
                    let base_sha = g.run(&path, &["rev-parse", "HEAD"]).await?;
                    g.run(&path, &["fetch", "origin", &head]).await?;
                    g.run(&path, &["checkout", "-q", "--detach", "FETCH_HEAD"])
                        .await?;
                    // Tells the author's commits from ones made here, also after a force push.
                    g.run(&path, &["update-ref", "refs/pabrica/head", "HEAD"])
                        .await?;
                    brief = Some(
                        write_review_files(g, &path, &base_sha, "HEAD")
                            .await
                            .unwrap_or_else(|| HEAD_ONLY.to_owned()),
                    );
                }
                Ok::<_, WorkspaceError>(brief)
            }
            .await;
            // A half-made clone would be reused as is next time (`path.exists()` above).
            let brief = match made {
                Ok(b) => b,
                Err(e) => {
                    let _ = tokio::fs::remove_dir_all(&path).await;
                    return Err(e);
                }
            };
            return Ok(Workspace {
                path,
                branch,
                brief,
                env,
            });
        }
        match (&branch, pr_head_ref(row)) {
            (None, Some(head)) => {
                g.run(&repo.path, &["fetch", "origin", &head]).await?;
                let sha = g.run(&repo.path, &["rev-parse", "FETCH_HEAD"]).await?;
                add_worktree(g, &repo.path, &p, &["--detach", &p, &sha]).await?;
                // The PR's base is unknown here; the default branch on origin is the usual one.
                let on_origin = format!("origin/{base}");
                let from = match g
                    .run(
                        &repo.path,
                        &["rev-parse", "--verify", "--quiet", &on_origin],
                    )
                    .await
                {
                    Ok(_) => on_origin,
                    Err(_) => base.clone(),
                };
                let brief = write_review_files(g, &path, &from, "HEAD")
                    .await
                    .unwrap_or_else(|| HEAD_ONLY.to_owned());
                return Ok(Workspace {
                    path,
                    branch,
                    brief: Some(brief),
                    env,
                });
            }
            (None, None) => {
                add_worktree(g, &repo.path, &p, &["--detach", &p, &base]).await?;
            }
            (Some(b), _) => {
                let exists = g
                    .run(
                        &repo.path,
                        &[
                            "rev-parse",
                            "--verify",
                            "--quiet",
                            &format!("refs/heads/{b}"),
                        ],
                    )
                    .await
                    .is_ok();
                if exists {
                    add_worktree(g, &repo.path, &p, &[&p, b]).await?;
                } else {
                    // A PR's branch lives on origin: start from its head, not the default branch.
                    let start = match g.run(&repo.path, &["fetch", "origin", b]).await {
                        Ok(_) => "FETCH_HEAD",
                        Err(_) => base.as_str(),
                    };
                    add_worktree(g, &repo.path, &p, &["-b", b, &p, start]).await?;
                }
            }
        }
        Ok(Workspace {
            path,
            branch,
            brief: None,
            env,
        })
    }

    fn note_unsaved(&self, files: &[PathBuf]) {
        if let Ok(mut u) = self.unsaved.lock()
            && u.as_slice() != files
        {
            *u = files.to_vec();
        }
    }

    async fn undo_removal(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        untrusted: bool,
    ) -> Result<(), WorkspaceError> {
        match removable(row, repo, untrusted) {
            Some((repo, untrusted)) => self.undo(row, repo.as_ref(), untrusted).await,
            None => Ok(()),
        }
    }

    async fn check_removal(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        pr_head: Option<&str>,
        untrusted: bool,
    ) -> Result<Vec<String>, WorkspaceError> {
        let saved = pr_head.map(Into::into).into_iter().collect();
        match removable(row, repo, untrusted) {
            Some((repo, untrusted)) => self.look(row, repo.as_ref(), saved, untrusted).await,
            None => Ok(saved),
        }
    }

    async fn remove(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        saved: &[String],
        untrusted: bool,
    ) -> Result<(), WorkspaceError> {
        // A pool clone is my own folder: never deleted, only freed.
        if let Some(r) = repo.filter(|r| !r.pool.is_empty()) {
            if let Some(p) = self.held_clone(row) {
                release_pool_clone(&p, r).await;
            }
            self.with_pool(|m| m.remove(&row.id));
            return Ok(());
        }
        match removable(row, repo, untrusted) {
            Some((repo, untrusted)) => self.give_up(row, repo.as_ref(), saved, untrusted).await,
            None => Ok(()),
        }
    }

    async fn delete_removed(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        untrusted: bool,
    ) -> Result<(), WorkspaceError> {
        match removable(row, repo, untrusted) {
            Some((repo, _)) => self.delete_checked(row, repo.as_ref()).await,
            None => Ok(()),
        }
    }

    async fn push(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        untrusted: bool,
    ) -> Result<PushOutcome, WorkspaceError> {
        let skip = |why: &str| Ok(PushOutcome::Skipped(why.into()));
        let Some(repo) = sandboxed(repo, untrusted) else {
            return skip("the row has no repo");
        };
        let repo = &repo;
        if row.kind == pabrica_core::RowKind::PrReview {
            return skip("a PR review has no branch of its own");
        }
        let path = match repo.isolation {
            _ if !repo.pool.is_empty() => match self.held_clone(row) {
                Some(p) => p,
                None => return skip("the row has no folder yet"),
            },
            Isolation::InPlace => repo.path.clone(),
            _ => self.place(row, Some(repo)),
        };
        if !path.exists() {
            return skip("the row has no folder yet");
        }
        let env = self.git_env(Some(repo), untrusted).await?;
        let g = Git(&env);
        if g.run(&path, &["remote", "get-url", "origin"])
            .await
            .is_err()
        {
            return skip("the repo has no origin");
        }
        let branch = row
            .branch
            .clone()
            .unwrap_or_else(|| format!("pabrica/{}", row_slug(row)));
        let Some(default) = default_branch(g, repo, &path).await else {
            return skip("the default branch is unknown");
        };
        if branch == default {
            return skip("it is the default branch");
        }
        let commit = g
            .run(&path, &["rev-parse", &format!("refs/heads/{branch}")])
            .await?;
        let ahead = g
            .run(
                &path,
                &["rev-list", "--count", &format!("{default}..{commit}")],
            )
            .await;
        if ahead.is_ok_and(|n| n == "0") {
            return skip("the branch has no new commits");
        }
        // No `--force` and no `+` refspec: a diverged remote branch fails instead.
        let spec = format!("refs/heads/{branch}:refs/heads/{branch}");
        g.run(&path, &["push", "--porcelain", "-u", "origin", &spec])
            .await?;
        Ok(PushOutcome::Pushed { branch, commit })
    }

    async fn merge_base(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        untrusted: bool,
    ) -> Result<MergeOutcome, WorkspaceError> {
        let skip = |why: &str| Ok(MergeOutcome::Skipped(why.into()));
        let Some(repo) = sandboxed(repo, untrusted) else {
            return skip("the row has no repo");
        };
        let repo = &repo;
        if row.kind == pabrica_core::RowKind::PrReview {
            return skip("a PR review has no branch of its own");
        }
        let path = match repo.isolation {
            _ if !repo.pool.is_empty() => self.held_clone(row),
            Isolation::InPlace => Some(repo.path.clone()),
            _ => Some(self.place(row, Some(repo))),
        };
        let Some(path) = path.filter(|p| p.exists()) else {
            return skip("the row has no folder yet");
        };
        let env = self.git_env(Some(repo), untrusted).await?;
        let g = Git(&env);
        let Some(default) = default_branch(g, repo, &path).await else {
            return skip("the default branch is unknown");
        };
        g.run(&path, &["fetch", "origin", &default]).await?;
        let base = format!("origin/{default}");
        if g.run(&path, &["merge-base", "--is-ancestor", &base, "HEAD"])
            .await
            .is_ok()
        {
            return Ok(MergeOutcome::UpToDate);
        }
        let Err(e) = g.run(&path, &["merge", "--no-edit", &base]).await else {
            return Ok(MergeOutcome::Merged);
        };
        let conflicted = g
            .run(&path, &["diff", "--name-only", "--diff-filter=U"])
            .await
            .unwrap_or_default();
        if conflicted.is_empty() {
            return Err(e);
        }
        // Undo it: the Resolve conflict agent merges again in a clean folder.
        g.run(&path, &["merge", "--abort"]).await?;
        let head_sha = g.run(&path, &["rev-parse", "HEAD"]).await?;
        Ok(MergeOutcome::Conflict { head_sha })
    }

    async fn pr_target(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        untrusted: bool,
    ) -> Result<Option<PrTarget>, WorkspaceError> {
        let Some(repo) = sandboxed(repo, untrusted) else {
            return Ok(None);
        };
        let path = match repo.isolation {
            _ if !repo.pool.is_empty() => match self.held_clone(row) {
                Some(p) => p,
                None => return Ok(None),
            },
            Isolation::InPlace => repo.path.clone(),
            _ => self.place(row, Some(&repo)),
        };
        if !path.exists() {
            return Ok(None);
        }
        let env = self.git_env(Some(&repo), untrusted).await?;
        let g = Git(&env);
        let Ok(origin) = g.run(&path, &["remote", "get-url", "origin"]).await else {
            return Ok(None);
        };
        let Some(base) = default_branch(g, &repo, &path).await else {
            return Ok(None);
        };
        Ok(Some(PrTarget { origin, base }))
    }

    fn pool(&self, repo: &RepoConfig, open: &HashSet<RowId>) -> Option<PoolSlots> {
        if repo.pool.is_empty() {
            return None;
        }
        let dirty = self
            .dirty
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let outside = self.used_outside(&repo.pool);
        let is_dirty = |p: &PathBuf| {
            dirty.get(p).is_some_and(|at| at.elapsed() < DIRTY_FOR) || outside.contains_key(p)
        };
        Some(self.with_pool(|m| {
            // A row closed by hand never asks for removal.
            m.retain(|row, _| open.contains(row));
            let held = m
                .iter()
                .filter(|(_, p)| repo.pool.contains(p))
                .map(|(r, p)| (r.clone(), p.clone()))
                .collect();
            let free = repo
                .pool
                .iter()
                .filter(|p| p.is_dir() && !is_dirty(p) && !m.values().any(|h| h == *p))
                .cloned()
                .collect();
            PoolSlots { free, held }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::*;

    fn row(title: &str) -> Row {
        Row {
            id: RowId::new(),
            kind: RowKind::Feature,
            title: title.into(),
            body_md: String::new(),
            state: RowState::Open,
            rank: 1,
            hold: false,
            yolo: false,
            parent: None,
            depends_on: vec![],
            repo: Some("app".into()),
            branch: None,
            pr: None,
            work_item: None,
            agent: None,
            created_at: chrono::Utc::now(),
            closed_at: None,
            seq: 0,
        }
    }

    #[tokio::test]
    async fn half_saved_files_go_and_nothing_else_in_the_repo_does() {
        let d = tempfile::tempdir().unwrap();
        let put = |rel: &str| std::fs::write(d.path().join(rel), "x").unwrap();
        let age = |rel: &str| {
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
            let f = std::fs::File::options()
                .write(true)
                .open(d.path().join(rel));
            f.unwrap().set_modified(old).unwrap();
        };
        std::fs::create_dir(d.path().join("src")).unwrap();
        let gone = [".a.rs.41.pabrica-tmp", "src/.b.rs.41.pabrica-tmp"];
        let kept = [
            "a.rs",
            "src/b.rs",
            "tracked.rs",
            "new.rs",
            // The save failed with its file gone, so this is the only copy.
            ".lost.rs.41.pabrica-tmp",
            ".a.rs.41.tmp",
            "a.rs.41.pabrica-tmp",
            // Its pabrica is still writing it.
            ".a.rs.77.pabrica-tmp",
            ".tracked.rs.41.pabrica-tmp",
        ];
        gone.iter().chain(&kept).for_each(|f| put(f));
        // A pabrica in WSL may be writing this one: its process is not in our list.
        put(".new.rs.41.pabrica-tmp");
        gone.iter().chain(&kept).for_each(|f| age(f));
        // Not a repo: nothing is touched.
        remove_leftovers(d.path(), || unreachable!()).await;
        git(d.path(), &["init", "-q"]).await.unwrap();
        git(d.path(), &["add", ".tracked.rs.41.pabrica-tmp"])
            .await
            .unwrap();
        remove_leftovers(d.path(), || vec![77]).await;
        for f in gone {
            assert!(!d.path().join(f).exists(), "{f}");
        }
        for f in kept.iter().chain(&[".new.rs.41.pabrica-tmp"]) {
            assert!(d.path().join(f).exists(), "{f}");
        }
    }

    #[test]
    fn slugs_are_safe_and_unique() {
        let r = row("Fix: login / logout!!");
        let s = row_slug(&r);
        assert!(s.starts_with("fix-login-logout-"), "{s}");
        assert_ne!(s, row_slug(&row("Fix: login / logout!!")));
    }

    fn have_git() -> bool {
        std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_ok()
    }

    /// Uses the local `git` binary on a temp repo; no network.
    #[tokio::test]
    async fn two_rows_get_two_worktrees_on_two_branches() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec![
                "-c",
                "user.email=a@b",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        ] {
            git(&repo_path, &args).await.unwrap();
        }
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: repo_path.clone(),
            default_branch: Some("main".into()),
            isolation: Isolation::Worktree,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        };
        let ws = GitWorkspaces::new(&dir.path().join("data"));
        let (a, b) = (row("First"), row("Second"));
        let wa = ws.ensure(&a, Some(&repo), false, None).await.unwrap();
        let wb = ws.ensure(&b, Some(&repo), false, None).await.unwrap();
        assert_ne!(wa.path, wb.path);
        assert_ne!(wa.branch, wb.branch);
        assert!(wa.path.join(".git").exists());
        let head = git(&wb.path, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .unwrap();
        assert_eq!(Some(head), wb.branch);
        // Ensuring again is a no-op.
        assert_eq!(ws.ensure(&a, Some(&repo), false, None).await.unwrap(), wa);
        ws.remove(&a, Some(&repo), &[], false).await.unwrap();
        assert!(!wa.path.exists());
    }

    #[tokio::test]
    async fn in_place_checks_out_the_row_branch_and_refuses_a_dirty_tree() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        git(&repo_path, &["init", "-q", "-b", "main"])
            .await
            .unwrap();
        git(
            &repo_path,
            &[
                "-c",
                "user.email=a@b",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "i",
            ],
        )
        .await
        .unwrap();
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: repo_path.clone(),
            default_branch: Some("main".into()),
            isolation: Isolation::InPlace,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        };
        let ws = GitWorkspaces::new(&dir.path().join("data"));
        let (a, b) = (row("First"), row("Second"));
        let wa = ws.ensure(&a, Some(&repo), false, None).await.unwrap();
        assert_eq!(wa.path, repo_path);
        let head = git(&repo_path, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .unwrap();
        assert_eq!(Some(head), wa.branch);
        std::fs::write(repo_path.join("wip.txt"), "half done").unwrap();
        // Same row: stays put. Another row: refused, the work stays on the first branch.
        assert_eq!(ws.ensure(&a, Some(&repo), false, None).await.unwrap(), wa);
        let err = ws.ensure(&b, Some(&repo), false, None).await.unwrap_err();
        assert!(err.to_string().contains("uncommitted"), "{err}");
        let head = git(&repo_path, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .unwrap();
        assert_eq!(Some(head), wa.branch);
    }

    #[tokio::test]
    async fn a_worktree_with_unsaved_work_is_kept() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        git(&repo_path, &["init", "-q", "-b", "main"])
            .await
            .unwrap();
        let commit = ["-c", "user.email=a@b", "-c", "user.name=t", "commit", "-q"];
        let mut args = commit.to_vec();
        args.extend(["--allow-empty", "-m", "i"]);
        git(&repo_path, &args).await.unwrap();
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: repo_path.clone(),
            default_branch: Some("main".into()),
            isolation: Isolation::Worktree,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        };
        let ws = GitWorkspaces::new(&dir.path().join("data"));
        let a = row("Keep me");
        let w = ws.ensure(&a, Some(&repo), false, None).await.unwrap();
        std::fs::write(w.path.join("wip.txt"), "half done").unwrap();
        let kept = ws.remove(&a, Some(&repo), &[], false).await.unwrap_err();
        assert!(kept.to_string().contains("uncommitted"), "{kept}");
        git(&w.path, &["add", "."]).await.unwrap();
        let mut args = commit.to_vec();
        args.extend(["-m", "wip"]);
        git(&w.path, &args).await.unwrap();
        let kept = ws.remove(&a, Some(&repo), &[], false).await.unwrap_err();
        assert!(
            kept.to_string().contains("1 commit that is not pushed"),
            "{kept}"
        );
        assert!(w.path.exists());
        // A merged PR's squashed commits are safe on the host.
        let head = git(&w.path, &["rev-parse", "HEAD"]).await.unwrap();
        ws.remove(&a, Some(&repo), std::slice::from_ref(&head), false)
            .await
            .unwrap();
        assert!(!w.path.exists());
    }

    #[tokio::test]
    async fn a_git_that_hangs_is_stopped() {
        if !have_git() {
            return;
        }
        let limit = std::time::Duration::from_millis(200);
        let started = std::time::Instant::now();
        let hang = ["-c", "alias.hang=!sleep 5", "hang"];
        let e = run_git_for(limit, &std::env::temp_dir(), &hang, &[]).await;
        assert!(e.unwrap_err().to_string().contains("was stopped after"));
        assert!(started.elapsed() < std::time::Duration::from_secs(4));
    }

    #[tokio::test]
    async fn push_sends_the_row_branch_to_origin_without_force() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (repo_path, origin) = (dir.path().join("repo"), dir.path().join("origin.git"));
        std::fs::create_dir_all(&repo_path).unwrap();
        let commit = ["-c", "user.email=a@b", "-c", "user.name=t", "commit", "-q"];
        let mut args = commit.to_vec();
        args.extend(["--allow-empty", "-m", "i"]);
        git(&repo_path, &["init", "-q", "-b", "main"])
            .await
            .unwrap();
        git(&repo_path, &args).await.unwrap();
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: repo_path.clone(),
            default_branch: Some("main".into()),
            isolation: Isolation::Worktree,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        };
        let ws = GitWorkspaces::new(&dir.path().join("data"));
        let a = row("Push me");
        let w = ws.ensure(&a, Some(&repo), false, None).await.unwrap();
        let mut args = commit.to_vec();
        args.extend(["--allow-empty", "-m", "work"]);
        git(&w.path, &args).await.unwrap();
        let skipped = ws.push(&a, Some(&repo), false).await.unwrap();
        assert_eq!(
            skipped,
            PushOutcome::Skipped("the repo has no origin".into())
        );

        let o = origin.to_string_lossy().to_string();
        git(dir.path(), &["init", "-q", "--bare", &o])
            .await
            .unwrap();
        git(&repo_path, &["remote", "add", "origin", &o])
            .await
            .unwrap();
        let PushOutcome::Pushed {
            branch,
            commit: sha,
        } = ws.push(&a, Some(&repo), false).await.unwrap()
        else {
            panic!("not pushed")
        };
        assert_eq!(Some(branch.clone()), w.branch);
        let remote = git(&origin, &["rev-parse", &format!("refs/heads/{branch}")])
            .await
            .unwrap();
        assert_eq!(remote, sha);
        // With the commit on origin, the folder is safe to delete.
        ws.remove(&a, Some(&repo), &[], false).await.unwrap();

        // The default branch is never pushed, even when a row names it.
        let mut main_row = row("On main");
        main_row.branch = Some("main".into());
        let in_place = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            isolation: Isolation::InPlace,
            ..repo.clone()
        };
        let p = ws.push(&main_row, Some(&in_place), false).await.unwrap();
        assert_eq!(p, PushOutcome::Skipped("it is the default branch".into()));
    }

    #[tokio::test]
    async fn a_row_on_a_remote_branch_starts_from_its_head() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (repo_path, origin) = (dir.path().join("repo"), dir.path().join("origin.git"));
        std::fs::create_dir_all(&repo_path).unwrap();
        let o = origin.to_string_lossy().to_string();
        let commit = ["-c", "user.email=a@b", "-c", "user.name=t", "commit", "-q"];
        let with = |m: &'static str| {
            let mut a = commit.to_vec();
            a.extend(["--allow-empty", "-m", m]);
            a
        };
        git(dir.path(), &["init", "-q", "--bare", &o])
            .await
            .unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            with("init"),
            vec!["remote", "add", "origin", &o],
            vec!["checkout", "-q", "-b", "feat-x"],
            with("pr work"),
            vec!["push", "-q", "origin", "feat-x"],
            vec!["checkout", "-q", "main"],
            vec!["branch", "-q", "-D", "feat-x"],
        ] {
            git(&repo_path, &args).await.unwrap();
        }
        let head = git(&origin, &["rev-parse", "refs/heads/feat-x"])
            .await
            .unwrap();
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: repo_path.clone(),
            default_branch: Some("main".into()),
            isolation: Isolation::Worktree,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        };
        let ws = GitWorkspaces::new(&dir.path().join("data"));
        let mut r = row("My PR");
        r.branch = Some("feat-x".into());
        let w = ws.ensure(&r, Some(&repo), false, None).await.unwrap();
        assert_eq!(git(&w.path, &["rev-parse", "HEAD"]).await.unwrap(), head);
    }

    #[tokio::test]
    async fn a_clone_pushes_to_the_source_repos_origin() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (repo_path, origin) = (dir.path().join("repo"), dir.path().join("origin.git"));
        std::fs::create_dir_all(&repo_path).unwrap();
        let o = origin.to_string_lossy().to_string();
        git(dir.path(), &["init", "-q", "--bare", &o])
            .await
            .unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec![
                "-c",
                "user.email=a@b",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        ] {
            git(&repo_path, &args).await.unwrap();
        }
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: repo_path.clone(),
            default_branch: Some("main".into()),
            isolation: Isolation::Clone,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        };
        let ws = GitWorkspaces::new(&dir.path().join("data"));
        let lone = ws
            .ensure(&row("No origin"), Some(&repo), false, None)
            .await
            .unwrap();
        assert!(
            git(&lone.path, &["remote", "get-url", "origin"])
                .await
                .is_err()
        );
        git(&repo_path, &["remote", "add", "origin", &o])
            .await
            .unwrap();
        let w = ws
            .ensure(&row("Cloned"), Some(&repo), false, None)
            .await
            .unwrap();
        let url = git(&w.path, &["remote", "get-url", "origin"])
            .await
            .unwrap();
        assert_eq!(url, o);
        assert_eq!(
            git(&w.path, &["rev-parse", "--abbrev-ref", "HEAD"])
                .await
                .ok(),
            w.branch
        );
    }

    #[tokio::test]
    async fn a_review_row_on_an_in_place_repo_gets_its_own_worktree() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec![
                "-c",
                "user.email=a@b",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        ] {
            git(&repo_path, &args).await.unwrap();
        }
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: repo_path.clone(),
            default_branch: Some("main".into()),
            isolation: Isolation::InPlace,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        };
        let ws = GitWorkspaces::new(&dir.path().join("data"));
        let mut r = row("Their PR");
        r.kind = RowKind::PrReview;
        let w = ws.ensure(&r, Some(&repo), false, None).await.unwrap();
        assert_ne!(w.path, repo_path);
        assert!(w.path.join(".git").exists());
        ws.remove(&r, Some(&repo), &[], false).await.unwrap();
        assert!(!w.path.exists());
    }

    #[test]
    fn only_plain_github_and_gitlab_prs_get_a_clone_url() {
        let pr = |provider: &str, repo: &str| PrRef {
            provider: provider.into(),
            repo: repo.into(),
            number: 57,
        };
        let url = |p: &str, r: &str| pr_clone_url(&pr(p, r));
        assert_eq!(
            url("github:github.com", "example/doors").as_deref(),
            Some("https://github.com/example/doors.git")
        );
        assert_eq!(
            url("gitlab:git.example.org", "team/sub/app").as_deref(),
            Some("https://git.example.org/team/sub/app.git")
        );
        for (p, r) in [
            ("ado:dev.azure.com", "org/proj"),
            ("github:github.com", "-upload-pack=evil/x"),
            ("github:github.com", "../x"),
            ("github:github.com", "a b/c"),
            ("github:evil.com/x?", "a/b"),
            ("github", "a/b"),
        ] {
            assert_eq!(url(p, r), None, "{p} {r}");
        }
    }

    /// A bare "host" with `main` and a PR at `refs/pull/57/head` that ships a `post-checkout` hook.
    async fn host_with_pr(dir: &Path) -> (PathBuf, PathBuf) {
        let (src, host) = (dir.join("src"), dir.join("host.git"));
        std::fs::create_dir_all(&src).unwrap();
        let h = host.to_string_lossy().to_string();
        git(dir, &["init", "-q", "--bare", "-b", "main", &h])
            .await
            .unwrap();
        let commit = ["-c", "user.email=a@b", "-c", "user.name=t", "commit", "-q"];
        let with = |m: &'static str| {
            let mut a = commit.to_vec();
            a.extend(["-m", m]);
            a
        };
        git(&src, &["init", "-q", "-b", "main"]).await.unwrap();
        std::fs::write(src.join("retry.rs"), "fn retry() {}\n").unwrap();
        for args in [
            vec!["add", "."],
            with("base"),
            vec!["push", "-q", &h, "main"],
        ] {
            git(&src, &args).await.unwrap();
        }
        std::fs::create_dir_all(src.join(".githooks")).unwrap();
        std::fs::write(
            src.join(".githooks/post-checkout"),
            "#!/bin/sh\necho ran > hook-ran.txt\n",
        )
        .unwrap();
        std::fs::write(src.join("retry.rs"), "fn retry() { backoff(3) }\n").unwrap();
        for args in [
            vec!["add", "."],
            with("pr"),
            vec!["push", "-q", &h, "HEAD:refs/pull/57/head"],
        ] {
            git(&src, &args).await.unwrap();
        }
        (src, host)
    }

    #[tokio::test]
    async fn a_review_with_no_repo_fetches_the_pr_head_and_its_diff() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (_, host) = host_with_pr(dir.path()).await;
        let folder = dir.path().join("scratch");
        std::fs::create_dir_all(&folder).unwrap();
        let url = host.to_string_lossy().to_string();
        let brief = fetch_review(Git(&[]), &folder, &url, "pull/57/head")
            .await
            .unwrap()
            .unwrap();
        assert!(brief.contains(".pabrica-review/pr.diff"), "{brief}");
        let code = std::fs::read_to_string(folder.join("retry.rs")).unwrap();
        assert!(code.contains("backoff(3)"));
        let diff = std::fs::read_to_string(folder.join(".pabrica-review/pr.diff")).unwrap();
        assert!(diff.contains("+fn retry() { backoff(3) }"), "{diff}");
        let files = std::fs::read_to_string(folder.join(".pabrica-review/files.txt")).unwrap();
        assert!(files.contains("M\tretry.rs"), "{files}");
        // The review files never make the checkout look changed.
        assert_eq!(git(&folder, &["status", "--porcelain"]).await.unwrap(), "");
        // A second launch reuses the checkout.
        assert_eq!(
            fetch_review(Git(&[]), &folder, "/nowhere", "pull/57/head")
                .await
                .unwrap()
                .as_deref(),
            Some(brief.as_str())
        );
        // An unreachable host fails, and the session is told to say so.
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let missing = dir.path().join("missing.git").to_string_lossy().to_string();
        assert!(
            fetch_review(Git(&[]), &empty, &missing, "pull/57/head")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_review_the_host_cannot_serve_gets_a_note_not_an_empty_folder() {
        let dir = tempfile::tempdir().unwrap();
        let ws = GitWorkspaces::new(dir.path());
        let mut r = row("Review: add retry policy (#57)");
        r.kind = RowKind::PrReview;
        r.repo = None;
        r.pr = Some(PrRef {
            provider: "ado:dev.azure.com".into(),
            repo: "org/proj".into(),
            number: 57,
        });
        let w = ws.ensure(&r, None, false, None).await.unwrap();
        let brief = w.brief.unwrap();
        assert!(brief.contains("could not get the code of PR"), "{brief}");
        assert!(brief.contains("task.block"), "{brief}");
        r.pr = None;
        let brief = ws
            .ensure(&r, None, false, None)
            .await
            .unwrap()
            .brief
            .unwrap();
        assert!(brief.contains("the row has no PR"), "{brief}");
        // Rows of my own get no note.
        r.kind = RowKind::Feature;
        assert_eq!(ws.ensure(&r, None, false, None).await.unwrap().brief, None);
    }

    #[tokio::test]
    async fn a_review_worktree_never_runs_the_prs_hooks() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (_, host) = host_with_pr(dir.path()).await;
        let repo_path = dir.path().join("repo");
        let (h, p) = (
            host.to_string_lossy().to_string(),
            repo_path.to_string_lossy().to_string(),
        );
        git(dir.path(), &["clone", "-q", &h, &p]).await.unwrap();
        // Like husky, the repo runs hooks from a folder a PR can change; no hook may run on its code.
        let hooks = dir.path().join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(
            hooks.join("post-checkout"),
            "#!/bin/sh\necho ran > hook-ran.txt\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let exec = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(hooks.join("post-checkout"), exec).unwrap();
        }
        let hooks = hooks.to_string_lossy().replace('\\', "/");
        git(&repo_path, &["config", "core.hooksPath", &hooks])
            .await
            .unwrap();
        // Proof the hook would run: a plain checkout of the PR head runs it.
        let control = dir.path().join("control").to_string_lossy().to_string();
        git(&repo_path, &["fetch", "-q", "origin", "pull/57/head"])
            .await
            .unwrap();
        git(
            &repo_path,
            &["worktree", "add", "--detach", &control, "FETCH_HEAD"],
        )
        .await
        .unwrap();
        assert!(Path::new(&control).join("hook-ran.txt").exists());

        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: repo_path.clone(),
            default_branch: Some("main".into()),
            isolation: Isolation::Worktree,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        };
        let ws = GitWorkspaces::new(&dir.path().join("data"));
        let mut r = row("Their PR");
        r.kind = RowKind::PrReview;
        r.pr = Some(PrRef {
            provider: "github:github.com".into(),
            repo: "example/doors".into(),
            number: 57,
        });
        let w = ws.ensure(&r, Some(&repo), false, None).await.unwrap();
        assert!(w.path.join("retry.rs").exists());
        assert!(!w.path.join("hook-ran.txt").exists(), "the PR's hook ran");
        let diff = std::fs::read_to_string(w.path.join(".pabrica-review/pr.diff")).unwrap();
        assert!(diff.contains("backoff(3)"), "{diff}");
        assert!(w.brief.unwrap().contains("pr.diff"));
        // Ensuring again keeps the brief, and the review files never block removal.
        assert!(
            ws.ensure(&r, Some(&repo), false, None)
                .await
                .unwrap()
                .brief
                .is_some()
        );
        ws.remove(&r, Some(&repo), &[], false).await.unwrap();
        assert!(!w.path.exists());
    }

    #[test]
    fn safe_env_turns_off_every_filter_git_config_names() {
        let keys = "filter.lfs.smudge\nfilter.lfs.process\nfilter.a.b.clean\ncore.x";
        let env = safe_env(Path::new("/h"), keys.lines().filter_map(filter_name));
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        let cfg: Vec<(&str, &str)> = (0..get("GIT_CONFIG_COUNT").unwrap().parse().unwrap())
            .map(|i| {
                let k = get(&format!("GIT_CONFIG_KEY_{i}")).unwrap();
                (k, get(&format!("GIT_CONFIG_VALUE_{i}")).unwrap())
            })
            .collect();
        for want in [
            ("core.hooksPath", "/h"),
            ("core.fsmonitor", "false"),
            ("submodule.recurse", "false"),
            ("filter.lfs.smudge", ""),
            ("filter.lfs.process", ""),
            ("filter.lfs.required", "false"),
            ("filter.a.b.clean", ""),
        ] {
            assert!(cfg.contains(&want), "{want:?} in {cfg:?}");
        }
        assert_eq!(get("GIT_LFS_SKIP_SMUDGE"), Some("1"));
    }

    /// A row on someone else's PR: neither the checkout nor later commits and pushes run its hooks or filters.
    #[tokio::test]
    async fn an_untrusted_row_never_runs_the_repos_hooks_or_filters() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let marks = dir.path().join("marks");
        std::fs::create_dir_all(&marks).unwrap();
        let m = marks.to_string_lossy().replace('\\', "/");
        let (repo_path, origin) = (dir.path().join("repo"), dir.path().join("origin.git"));
        std::fs::create_dir_all(repo_path.join("hooks")).unwrap();
        for hook in ["post-checkout", "pre-commit", "pre-push"] {
            let p = repo_path.join("hooks").join(hook);
            std::fs::write(&p, format!("#!/bin/sh\necho ran > \"{m}/{hook}\"\n")).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        std::fs::write(repo_path.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
        std::fs::write(repo_path.join("a.txt"), "a\n").unwrap();
        let commit = ["-c", "user.email=a@b", "-c", "user.name=t", "commit", "-q"];
        git(&repo_path, &["init", "-q", "-b", "main"])
            .await
            .unwrap();
        git(&repo_path, &["add", "."]).await.unwrap();
        git(&repo_path, &[&commit[..], &["-m", "i"]].concat())
            .await
            .unwrap();
        // Like husky, hooks live in the tree; a filter my tooling defines runs on what the tree names.
        let set = |k: &'static str, v: String| {
            let repo_path = repo_path.clone();
            async move { git(&repo_path, &["config", k, &v]).await.unwrap() }
        };
        set("core.hooksPath", "hooks".into()).await;
        for (k, which) in [
            ("filter.evil.smudge", "smudge"),
            ("filter.evil.clean", "clean"),
        ] {
            set(k, format!("sh -c 'echo ran > \"{m}/{which}\"; cat'")).await;
        }
        set("filter.evil.required", "true".into()).await;
        let o = origin.to_string_lossy().to_string();
        git(dir.path(), &["init", "-q", "--bare", &o])
            .await
            .unwrap();
        git(&repo_path, &["remote", "add", "origin", &o])
            .await
            .unwrap();
        let ran = || {
            std::fs::read_dir(&marks)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        // Proof they would run: a plain worktree runs the checkout hook and the smudge filter.
        let control = dir.path().join("control").to_string_lossy().to_string();
        git(&repo_path, &["worktree", "add", "-q", "-b", "c", &control])
            .await
            .unwrap();
        assert!(ran().contains(&"post-checkout".to_owned()), "{:?}", ran());
        assert!(ran().contains(&"smudge".to_owned()), "{:?}", ran());
        std::fs::remove_dir_all(&marks).unwrap();
        std::fs::create_dir_all(&marks).unwrap();

        // `in_place` would be my own checkout: an untrusted row gets a worktree.
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: repo_path.clone(),
            default_branch: Some("main".into()),
            isolation: Isolation::InPlace,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        };
        let ws = GitWorkspaces::new(&dir.path().join("data"));
        let mut r = row("Their PR");
        r.branch = Some("their-fix".into());
        let w = ws.ensure(&r, Some(&repo), true, None).await.unwrap();
        assert_ne!(w.path, repo_path);
        assert_eq!(
            std::fs::read_to_string(w.path.join("a.txt"))
                .unwrap()
                .trim(),
            "a"
        );
        assert!(!w.env.is_empty());
        // A later commit in the folder, with the env the session and shell get.
        std::fs::write(w.path.join("b.txt"), "b\n").unwrap();
        run_git(&w.path, &["add", "."], &w.env).await.unwrap();
        run_git(&w.path, &[&commit[..], &["-m", "b"]].concat(), &w.env)
            .await
            .unwrap();
        let pushed = ws.push(&r, Some(&repo), true).await.unwrap();
        assert!(matches!(pushed, PushOutcome::Pushed { .. }), "{pushed:?}");
        ws.remove(&r, Some(&repo), &[], true).await.unwrap();
        assert!(ran().is_empty(), "ran: {:?}", ran());
        // My own row still runs my hooks.
        assert!(
            ws.ensure(&row("Mine"), Some(&repo), false, None)
                .await
                .unwrap()
                .env
                .is_empty()
        );
    }

    /// An origin with `main`, and clones of it: the repo folder and three pool clones.
    async fn origin_and_clones(dir: &Path) -> (PathBuf, Vec<PathBuf>) {
        let origin = dir.join("origin.git");
        let o = origin.to_string_lossy().to_string();
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        git(dir, &["init", "-q", "--bare", "-b", "main", &o])
            .await
            .unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec![
                "-c",
                "user.email=a@b",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
            vec!["push", "-q", &o, "main"],
        ] {
            git(&src, &args).await.unwrap();
        }
        let mut clones = Vec::new();
        for name in ["main", "1", "2", "3"] {
            let p = dir.join("clones").join(name);
            let s = p.to_string_lossy().to_string();
            git(dir, &["clone", "-q", &o, &s]).await.unwrap();
            clones.push(p);
        }
        (clones.remove(0), clones)
    }

    async fn head(path: &Path) -> String {
        git(path, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .unwrap()
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_dirty_clone_runs_the_set_up_prompt_and_is_used_once_clean() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (main, clones) = origin_and_clones(dir.path()).await;
        // A stand-in for Claude Code that does what the prompt asks: stash the work in progress.
        let fake = dir.path().join("fake-claude.cmd");
        std::fs::write(&fake, "@git stash push -u -q\r\n").unwrap();
        let cfg_file = dir.path().join("config.yaml");
        std::fs::write(
            &cfg_file,
            format!("agents:\n  claude_path: '{}'\n", fake.display()),
        )
        .unwrap();
        let config: std::sync::Arc<dyn pabrica_config::ConfigApi> =
            std::sync::Arc::new(pabrica_config::ConfigStore::open(&cfg_file).unwrap());
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: Some("Stash everything".into()),
            id: "app".into(),
            path: main.clone(),
            default_branch: Some("main".into()),
            isolation: Isolation::Worktree,
            allowed_tools: Vec::new(),
            pool: vec![clones[0].clone()],
        };
        std::fs::write(clones[0].join("wip.txt"), "half done").unwrap();
        let ws = GitWorkspaces::new(&dir.path().join("data")).with_config(config);
        let got = ws
            .ensure(&row("First"), Some(&repo), false, None)
            .await
            .unwrap();
        assert_eq!(got.path, clones[0]);
        assert!(!clones[0].join("wip.txt").exists(), "the prompt stashed it");
        assert!(
            git(&clones[0], &["stash", "list"])
                .await
                .unwrap()
                .contains("stash")
        );
    }

    #[tokio::test]
    async fn pool_rows_take_free_clean_clones_and_keep_them_across_a_restart() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (main, clones) = origin_and_clones(dir.path()).await;
        let mut pool = clones.clone();
        pool.push(dir.path().join("clones").join("9"));
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: main.clone(),
            default_branch: Some("main".into()),
            isolation: Isolation::Worktree,
            allowed_tools: Vec::new(),
            pool,
        };
        // Clone 1 holds my own half-done work: it is never switched away.
        std::fs::write(clones[0].join("wip.txt"), "half done").unwrap();
        let data = dir.path().join("data");
        let ws = GitWorkspaces::new(&data);
        let (a, b, c) = (row("First"), row("Second"), row("Third"));
        let open: HashSet<RowId> = [&a, &b, &c].iter().map(|r| r.id.clone()).collect();
        let slots = ws.pool(&repo, &open).unwrap();
        assert_eq!(
            (slots.free.len(), slots.held.len()),
            (3, 0),
            "the missing 9 is skipped"
        );

        let wa = ws.ensure(&a, Some(&repo), false, None).await.unwrap();
        assert_eq!(wa.path, clones[1]);
        assert_eq!(Some(head(&wa.path).await), wa.branch);
        assert!(wa.env.is_empty(), "my own clone keeps its hooks");
        let wb = ws.ensure(&b, Some(&repo), false, None).await.unwrap();
        assert_eq!(wb.path, clones[2]);
        let err = ws.ensure(&c, Some(&repo), false, None).await.unwrap_err();
        assert!(err.to_string().contains("uncommitted"), "{err}");
        assert_eq!(head(&clones[0]).await, "main");

        // After a restart each row finds its own clone again.
        let ws = GitWorkspaces::new(&data);
        assert_eq!(ws.ensure(&a, Some(&repo), false, None).await.unwrap(), wa);
        let slots = ws.pool(&repo, &open).unwrap();
        assert_eq!(slots.free.len(), 1);
        assert_eq!(slots.held.len(), 2);

        // Removing frees the clone without deleting it, back on main when clean.
        ws.remove(&a, Some(&repo), &[], false).await.unwrap();
        assert!(clones[1].join(".git").exists());
        assert_eq!(head(&clones[1]).await, "main");
        std::fs::write(clones[2].join("wip.txt"), "half done").unwrap();
        ws.remove(&b, Some(&repo), &[], false).await.unwrap();
        assert_eq!(Some(head(&clones[2]).await), wb.branch);
        assert!(ws.pool(&repo, &open).unwrap().held.is_empty());

        // Someone else's code takes the clone its agent owns, with hooks and filters off.
        let mut theirs = row("Their PR");
        theirs.branch = Some("their-fix".into());
        let wt = ws
            .ensure(&theirs, Some(&repo), true, Some(&clones[1]))
            .await
            .unwrap();
        assert_eq!(wt.path, clones[1]);
        assert!(!wt.env.is_empty());
        let err = ws
            .ensure(&c, Some(&repo), false, Some(&clones[2]))
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("uncommitted"),
            "an agent's dirty clone is not switched: {err}"
        );

        // A row closed by hand frees its clone at the next look; the dirty clone 2 stays off the free list.
        let free = ws.pool(&repo, &HashSet::new()).unwrap().free;
        assert_eq!(free.len(), 2);
        assert!(
            !free.contains(&clones[2]),
            "a clone just found dirty is not offered"
        );
    }

    #[tokio::test]
    async fn a_master_default_is_found_on_origin_and_never_pushed() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (repo_path, origin) = (dir.path().join("repo"), dir.path().join("origin.git"));
        std::fs::create_dir_all(&repo_path).unwrap();
        let o = origin.to_string_lossy().to_string();
        git(dir.path(), &["init", "-q", "--bare", "-b", "master", &o])
            .await
            .unwrap();
        for args in [
            vec!["init", "-q", "-b", "master"],
            vec![
                "-c",
                "user.email=a@b",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
            vec!["remote", "add", "origin", &o],
            vec!["push", "-q", "origin", "master"],
        ] {
            git(&repo_path, &args).await.unwrap();
        }
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: repo_path.clone(),
            default_branch: None,
            isolation: Isolation::InPlace,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        };
        let ws = GitWorkspaces::new(&dir.path().join("data"));
        let mut r = row("On master");
        r.branch = Some("master".into());
        let p = ws.push(&r, Some(&repo), false).await.unwrap();
        assert_eq!(p, PushOutcome::Skipped("it is the default branch".into()));
    }

    #[tokio::test]
    async fn merge_base_merges_origin_and_undoes_a_conflict() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (repo_path, origin) = (dir.path().join("repo"), dir.path().join("origin.git"));
        std::fs::create_dir_all(&repo_path).unwrap();
        let commit_all = |m: &'static str| vec!["commit", "-q", "-a", "-m", m];
        git(&repo_path, &["init", "-q", "-b", "main"])
            .await
            .unwrap();
        git(&repo_path, &["config", "user.email", "a@b"])
            .await
            .unwrap();
        git(&repo_path, &["config", "user.name", "t"])
            .await
            .unwrap();
        std::fs::write(repo_path.join("f.txt"), "one\n").unwrap();
        git(&repo_path, &["add", "f.txt"]).await.unwrap();
        git(&repo_path, &["commit", "-q", "-m", "i"]).await.unwrap();
        let o = origin.to_string_lossy().to_string();
        git(dir.path(), &["init", "-q", "--bare", &o])
            .await
            .unwrap();
        git(&repo_path, &["remote", "add", "origin", &o])
            .await
            .unwrap();
        git(&repo_path, &["push", "-q", "origin", "main"])
            .await
            .unwrap();
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: repo_path.clone(),
            default_branch: Some("main".into()),
            isolation: Isolation::Worktree,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        };
        let ws = GitWorkspaces::new(&dir.path().join("data"));
        let a = row("Behind");
        let w = ws.ensure(&a, Some(&repo), false, None).await.unwrap();
        assert_eq!(
            ws.merge_base(&a, Some(&repo), false).await.unwrap(),
            MergeOutcome::UpToDate
        );

        std::fs::write(repo_path.join("g.txt"), "new\n").unwrap();
        git(&repo_path, &["add", "g.txt"]).await.unwrap();
        git(&repo_path, &["commit", "-q", "-m", "base moves"])
            .await
            .unwrap();
        git(&repo_path, &["push", "-q", "origin", "main"])
            .await
            .unwrap();
        assert_eq!(
            ws.merge_base(&a, Some(&repo), false).await.unwrap(),
            MergeOutcome::Merged
        );
        assert!(w.path.join("g.txt").exists(), "the base's commit is in");

        std::fs::write(w.path.join("f.txt"), "row\n").unwrap();
        git(&w.path, &commit_all("row edit")).await.unwrap();
        std::fs::write(repo_path.join("f.txt"), "main\n").unwrap();
        git(&repo_path, &commit_all("main edit")).await.unwrap();
        git(&repo_path, &["push", "-q", "origin", "main"])
            .await
            .unwrap();
        let MergeOutcome::Conflict { head_sha } =
            ws.merge_base(&a, Some(&repo), false).await.unwrap()
        else {
            panic!("no conflict")
        };
        assert_eq!(
            head_sha,
            git(&w.path, &["rev-parse", "HEAD"]).await.unwrap()
        );
        assert_eq!(
            std::fs::read_to_string(w.path.join("f.txt"))
                .unwrap()
                .trim_end(),
            "row",
            "undone"
        );
        assert!(
            git(&w.path, &["status", "--porcelain"])
                .await
                .unwrap()
                .is_empty()
        );
    }
    #[tokio::test]
    async fn push_refuses_a_diverged_remote_branch() {
        if !have_git() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (repo_path, origin) = (dir.path().join("repo"), dir.path().join("origin.git"));
        std::fs::create_dir_all(&repo_path).unwrap();
        let commit = ["-c", "user.email=a@b", "-c", "user.name=t", "commit", "-q"];
        let with = |m: &'static str| {
            let mut a = commit.to_vec();
            a.extend(["--allow-empty", "-m", m]);
            a
        };
        git(&repo_path, &["init", "-q", "-b", "main"])
            .await
            .unwrap();
        git(&repo_path, &with("i")).await.unwrap();
        let o = origin.to_string_lossy().to_string();
        git(dir.path(), &["init", "-q", "--bare", &o])
            .await
            .unwrap();
        git(&repo_path, &["remote", "add", "origin", &o])
            .await
            .unwrap();
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: repo_path.clone(),
            default_branch: Some("main".into()),
            isolation: Isolation::Worktree,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        };
        let ws = GitWorkspaces::new(&dir.path().join("data"));
        let a = row("Diverge");
        let w = ws.ensure(&a, Some(&repo), false, None).await.unwrap();
        let b = w.branch.clone().unwrap();
        // Someone else put a different commit on origin's copy of the branch.
        git(&repo_path, &["branch", "other", "main"]).await.unwrap();
        git(&repo_path, &["checkout", "-q", "other"]).await.unwrap();
        git(&repo_path, &with("theirs")).await.unwrap();
        let spec = format!("other:refs/heads/{b}");
        git(&repo_path, &["push", "-q", "origin", &spec])
            .await
            .unwrap();
        git(&w.path, &with("mine")).await.unwrap();
        let err = ws.push(&a, Some(&repo), false).await.unwrap_err();
        assert!(err.to_string().contains("git push"), "{err}");
    }
}
