//! Every repo here is a temporary one with a local folder as `origin`; no network.

use pabrica_config::Isolation::{Clone, Worktree};
use pabrica_config::{Isolation, RepoConfig};
use pabrica_core::{PrRef, RowId, RowKind, RowState};

use super::*;
use crate::workspace::Workspaces;

struct Repos {
    dir: tempfile::TempDir,
    ws: GitWorkspaces,
    repo: RepoConfig,
}

async fn git(dir: &Path, args: &[&str]) -> String {
    let me = ["-c", "user.email=a@b", "-c", "user.name=t"];
    Git(&[]).run(dir, &[&me, args].concat()).await.unwrap()
}

async fn commit_in(dir: &Path, what: &str) -> String {
    git(dir, &["commit", "-q", "--allow-empty", "-m", what]).await;
    git(dir, &["rev-parse", "HEAD"]).await
}

fn a_row(title: &str) -> Row {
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

impl Repos {
    /// `origin` with `main`, and my clone of it in config.
    async fn new(isolation: Isolation) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (origin, main) = (dir.path().join("origin.git"), dir.path().join("main"));
        std::fs::create_dir_all(&main).unwrap();
        let o = origin.to_string_lossy().to_string();
        git(dir.path(), &["init", "-q", "--bare", "-b", "main", &o]).await;
        git(&main, &["init", "-q", "-b", "main"]).await;
        std::fs::write(main.join("code.rs"), "fn main() {}\n").unwrap();
        std::fs::write(main.join(".gitignore"), "deps/\n").unwrap();
        git(&main, &["add", "."]).await;
        commit_in(&main, "first").await;
        git(&main, &["remote", "add", "origin", &o]).await;
        git(&main, &["push", "-q", "-u", "origin", "main"]).await;
        let repo = RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: main,
            default_branch: Some("main".into()),
            isolation,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        };
        let ws = GitWorkspaces::new(&dir.path().join("data"));
        Self { dir, ws, repo }
    }

    fn origin(&self) -> PathBuf {
        self.dir.path().join("origin.git")
    }

    async fn folder(&self, row: &Row) -> PathBuf {
        let w = self.ws.ensure(row, Some(&self.repo), false, None).await;
        w.unwrap().path
    }

    async fn remove(&self, row: &Row, pr_head: Option<&str>) -> Result<(), WorkspaceError> {
        let repo = Some(&self.repo);
        self.ws.remove(row, repo, pr_head, false).await?;
        self.ws.delete_removed(row, repo, false).await
    }

    /// The folder is kept as it was, and the reason names `what`.
    async fn kept(&self, row: &Row, pr_head: Option<&str>, what: &str) {
        let path = self.ws.place(row, Some(&self.repo));
        match self.remove(row, pr_head).await {
            Err(WorkspaceError::Kept { path: p, why }) => {
                assert_eq!(p, path.display().to_string());
                assert!(why.contains(what), "{why}");
            }
            other => panic!("{what}: {other:?}"),
        }
        assert!(is_checkout(Git(&[]), &path).await, "{what}");
        self.nothing_left_beside(&path, 1);
    }

    async fn gone(&self, row: &Row, pr_head: Option<&str>) {
        let path = self.ws.place(row, Some(&self.repo));
        self.remove(row, pr_head).await.unwrap();
        self.nothing_left_beside(&path, 0);
        let known = git(&self.repo.path, &["worktree", "list"]).await;
        assert_eq!(known.lines().count(), 1, "{known}");
    }

    fn nothing_left_beside(&self, path: &Path, count: usize) {
        let all: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(all.len(), count, "{all:?}");
    }

    /// `row` gets PR 7, whose head on origin is `sha`.
    async fn pr(&self, row: &mut Row, from: &Path, sha: &str) {
        let to = format!("+{sha}:refs/pull/7/head");
        git(from, &["push", "-q", &self.origin().to_string_lossy(), &to]).await;
        row.pr = Some(PrRef {
            provider: "github:github.com".into(),
            repo: "example/app".into(),
            number: 7,
        });
    }
}

#[tokio::test]
async fn a_merged_rows_folder_goes_only_when_all_its_commits_were_in_the_pr() {
    for isolation in [Worktree, Clone] {
        let r = Repos::new(isolation).await;
        let mut row = a_row("Merged");
        let dir = r.folder(&row).await;
        let head = commit_in(&dir, "in the PR").await;
        r.kept(&row, None, "1 commit that is not pushed").await;
        r.pr(&mut row, &dir, &head).await;
        commit_in(&dir, "after the merge").await;
        r.kept(&row, Some(&head), "1 commit that is not pushed")
            .await;
        git(&dir, &["reset", "-q", "--hard", &head]).await;
        r.gone(&row, Some(&head)).await;

        // The host merged main into the branch, so I do not have its last head.
        let mut row = a_row("Behind its PR");
        let dir = r.folder(&row).await;
        let mine = commit_in(&dir, "in the PR").await;
        let head = commit_in(&dir, "made on the host").await;
        r.pr(&mut row, &dir, &head).await;
        git(&dir, &["reset", "-q", "--hard", &mine]).await;
        r.gone(&row, Some("0123456789012345678901234567890123456789"))
            .await;
    }
}

#[tokio::test]
async fn a_worktree_with_commits_on_a_detached_head_is_kept() {
    let r = Repos::new(Worktree).await;
    let row = a_row("Detached");
    let dir = r.folder(&row).await;
    git(&dir, &["checkout", "-q", "--detach"]).await;
    commit_in(&dir, "on no branch").await;
    r.kept(&row, None, "1 commit that is not pushed").await;
    git(&dir, &["reset", "-q", "--hard", "origin/main"]).await;
    r.gone(&row, None).await;
}

#[tokio::test]
async fn a_review_folder_goes_unless_a_commit_was_made_in_it() {
    for isolation in [Worktree, Clone] {
        let r = Repos::new(isolation).await;
        // The PR's head is on no branch of origin, as with a fork.
        let theirs = commit_in(&r.repo.path, "their work").await;
        let mut row = a_row("Their PR");
        row.kind = RowKind::PrReview;
        r.pr(&mut row, &r.repo.path, &theirs).await;
        git(&r.repo.path, &["reset", "-q", "--hard", "origin/main"]).await;

        let dir = r.folder(&row).await;
        commit_in(&dir, "my fix").await;
        r.kept(&row, Some(&theirs), "1 commit that is not pushed")
            .await;
        git(&dir, &["reset", "-q", "--hard", &theirs]).await;
        r.gone(&row, Some(&theirs)).await;

        // They pushed other commits over it since.
        let _ = r.folder(&row).await;
        let other = commit_in(&r.repo.path, "their second try").await;
        r.pr(&mut row, &r.repo.path, &other).await;
        git(&r.repo.path, &["reset", "-q", "--hard", "origin/main"]).await;
        r.gone(&row, Some(&other)).await;
    }
}

#[tokio::test]
async fn a_clone_is_kept_for_any_branch_stash_or_tag_only_it_has() {
    let r = Repos::new(Clone).await;
    let mut row = a_row("Many branches");
    let dir = r.folder(&row).await;
    let own = git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]).await;
    let head = commit_in(&dir, "in the PR").await;
    r.pr(&mut row, &dir, &head).await;

    git(&dir, &["checkout", "-q", "-b", "idea"]).await;
    commit_in(&dir, "an idea").await;
    git(&dir, &["checkout", "-q", &own]).await;
    r.kept(&row, Some(&head), "1 commit that is not pushed on idea")
        .await;
    git(&dir, &["branch", "-q", "-D", "idea"]).await;

    // A commit on the clone's own `main` is in no other repo.
    git(&dir, &["checkout", "-q", "main"]).await;
    commit_in(&dir, "on main").await;
    git(&dir, &["checkout", "-q", &own]).await;
    r.kept(&row, Some(&head), "not pushed on main").await;
    git(&dir, &["branch", "-q", "-f", "main", "origin/main"]).await;

    std::fs::write(dir.join("code.rs"), "half\n").unwrap();
    git(&dir, &["stash", "-q"]).await;
    r.kept(&row, Some(&head), "a stash").await;
    git(&dir, &["stash", "drop", "-q"]).await;

    git(&dir, &["checkout", "-q", "--detach"]).await;
    commit_in(&dir, "tagged").await;
    git(&dir, &["tag", "mine"]).await;
    git(&dir, &["checkout", "-q", &own]).await;
    r.kept(&row, Some(&head), "not pushed on tags/mine").await;
    let origin = r.origin().to_string_lossy().to_string();
    git(&dir, &["push", "-q", &origin, "refs/tags/mine"]).await;
    r.gone(&row, Some(&head)).await;
}

#[tokio::test]
async fn a_clone_goes_when_the_repo_it_came_from_has_its_commits() {
    let r = Repos::new(Clone).await;
    git(&r.repo.path, &["remote", "remove", "origin"]).await;
    commit_in(&r.repo.path, "only on this PC").await;
    let row = a_row("No remote");
    let dir = r.folder(&row).await;
    commit_in(&dir, "new").await;
    r.kept(&row, None, "not pushed").await;
    git(&dir, &["reset", "-q", "--hard", "HEAD~1"]).await;
    r.gone(&row, None).await;
}

#[tokio::test]
async fn half_done_work_and_a_lock_keep_the_folder_and_are_named() {
    let r = Repos::new(Worktree).await;
    // Hides new files from a plain `git status`.
    git(&r.repo.path, &["config", "status.showUntrackedFiles", "no"]).await;
    let row = a_row("Half done");
    let dir = r.folder(&row).await;
    std::fs::write(dir.join("notes.txt"), "mine").unwrap();
    r.kept(&row, None, "uncommitted changes (notes.txt)").await;
    std::fs::remove_file(dir.join("notes.txt")).unwrap();

    let rebase = git(&dir, &["rev-parse", "--git-path", "rebase-merge"]).await;
    std::fs::create_dir_all(dir.join(&rebase)).unwrap();
    r.kept(&row, None, "a rebase that is not finished").await;
    std::fs::remove_dir_all(dir.join(&rebase)).unwrap();

    let d = dir.to_string_lossy().to_string();
    git(&r.repo.path, &["worktree", "lock", &d]).await;
    r.kept(&row, None, "a lock").await;
    git(&r.repo.path, &["worktree", "unlock", &d]).await;
    r.gone(&row, None).await;
}

#[tokio::test]
async fn a_repo_inside_the_folder_is_looked_at_too() {
    let r = Repos::new(Worktree).await;
    let origin = r.origin().to_string_lossy().to_string();
    let row = a_row("With a repo inside");
    // `deps/` is ignored, so the checkout says nothing about it.
    let inner = r.folder(&row).await.join("deps").join("lib");
    let i = inner.to_string_lossy().to_string();
    git(r.dir.path(), &["clone", "-q", &origin, &i]).await;
    commit_in(&inner, "a fix in the library").await;
    r.kept(&row, None, "1 commit that is not pushed on main in deps")
        .await;
    git(&inner, &["push", "-q"]).await;

    let e = (r.ws.remove(&row, Some(&r.repo), None, true)).await;
    assert!(
        matches!(&e, Err(WorkspaceError::Kept { why, .. }) if why.contains("a git repo in deps")),
        "{e:?}"
    );
    r.gone(&row, None).await;

    // A row with no repo: a plain folder goes, one with my commits in a repo does not.
    let row = a_row("Scratch");
    let dir = r.ws.ensure(&row, None, false, None).await.unwrap().path;
    let inner = dir.join("tool");
    let i = inner.to_string_lossy().to_string();
    git(r.dir.path(), &["clone", "-q", &origin, &i]).await;
    std::fs::write(inner.join("new.rs"), "").unwrap();
    let e = r.ws.remove(&row, None, None, false).await;
    assert!(matches!(&e, Err(WorkspaceError::Kept { .. })), "{e:?}");
    std::fs::remove_file(inner.join("new.rs")).unwrap();
    r.ws.remove(&row, None, None, false).await.unwrap();
    r.ws.delete_removed(&row, None, false).await.unwrap();
    assert!(!dir.exists());
}

#[tokio::test]
async fn a_pool_clone_that_goes_back_keeps_commits_of_a_detached_head_on_a_branch() {
    let mut r = Repos::new(Worktree).await;
    let theirs = commit_in(&r.repo.path, "their work").await;
    let mut row = a_row("Their PR");
    row.kind = RowKind::PrReview;
    r.pr(&mut row, &r.repo.path, &theirs).await;
    git(&r.repo.path, &["reset", "-q", "--hard", "origin/main"]).await;
    let clone = r.dir.path().join("clone");
    let (origin, c) = (r.origin(), clone.to_string_lossy().to_string());
    let origin = origin.to_string_lossy().to_string();
    git(r.dir.path(), &["clone", "-q", &origin, &c]).await;
    r.repo.pool = vec![clone.clone()];
    let kept = [
        "branch",
        "--list",
        "pabrica/kept-*",
        "--format=%(objectname)",
    ];
    for mine in [false, true] {
        assert_eq!(r.folder(&row).await, clone);
        let head = match mine {
            true => commit_in(&clone, "my fix").await,
            false => String::new(),
        };
        r.remove(&row, None).await.unwrap();
        let on = git(&clone, &["rev-parse", "--abbrev-ref", "HEAD"]).await;
        assert_eq!(on, "main");
        assert_eq!(git(&clone, &kept).await, head);
    }
}

/// Deleting stops halfway when a program has a file open. Nothing may be gone by then.
#[cfg(windows)]
#[tokio::test]
async fn a_folder_a_program_uses_is_left_whole_and_goes_later() {
    use std::os::windows::fs::OpenOptionsExt;
    for isolation in [Worktree, Clone] {
        let r = Repos::new(isolation).await;
        let row = a_row("In use");
        let dir = r.folder(&row).await;
        let mut open = std::fs::OpenOptions::new();
        let file = open.read(true).share_mode(1).open(dir.join("code.rs"));
        let e = r.remove(&row, None).await;
        assert!(
            matches!(&e, Err(WorkspaceError::Stuck { why, .. }) if why.contains("a program may still use it")),
            "{e:?}"
        );
        assert_eq!(git(&dir, &["status", "--porcelain"]).await, "");
        r.nothing_left_beside(&dir, 1);
        drop(file.unwrap());
        r.gone(&row, None).await;
    }
}

#[tokio::test]
async fn a_removal_that_was_cut_off_goes_on_at_the_next_try() {
    for isolation in [Worktree, Clone] {
        let r = Repos::new(isolation).await;
        let row = a_row("Cut off");
        // Between the two checks, with work in it.
        let dir = r.folder(&row).await;
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        std::fs::rename(&dir, aside(&dir, &row)).unwrap();
        r.kept(&row, None, "notes.txt").await;
        std::fs::remove_file(dir.join("notes.txt")).unwrap();
        // After them, with half of the files deleted.
        let moved = aside(&dir, &row);
        std::fs::rename(&dir, &moved).unwrap();
        if isolation == Worktree {
            let moved = moved.to_string_lossy();
            git(&r.repo.path, &["worktree", "repair", &moved]).await;
        }
        std::fs::rename(&moved, checked(&dir, &row)).unwrap();
        std::fs::remove_file(checked(&dir, &row).join("code.rs")).unwrap();
        r.gone(&row, None).await;
        // Both at once: the folder that was not checked yet is looked at, and not deleted unseen.
        let _ = r.folder(&row).await;
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        std::fs::rename(&dir, aside(&dir, &row)).unwrap();
        std::fs::create_dir_all(checked(&dir, &row)).unwrap();
        r.kept(&row, None, "notes.txt").await;
        std::fs::remove_file(dir.join("notes.txt")).unwrap();
        // The row opened again, and there is an old folder from before.
        std::fs::create_dir_all(checked(&dir, &row)).unwrap();
        assert!(r.folder(&row).await.join("code.rs").exists());
        r.gone(&row, None).await;
    }
}

/// The folder of a worktree is only away for now, and a row that starts again must not make git forget it.
#[tokio::test]
async fn a_worktree_git_still_knows_is_not_forgotten_when_its_row_starts_again() {
    let r = Repos::new(Worktree).await;
    let row = a_row("Away");
    let dir = r.folder(&row).await;
    let mine = commit_in(&dir, "mine").await;
    let away = dir.with_file_name("away");
    std::fs::rename(&dir, &away).unwrap();
    let _ = r.ws.ensure(&row, Some(&r.repo), false, None).await;
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(&away, &dir).unwrap();
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]).await, mine);
}

#[tokio::test]
async fn a_folder_git_does_not_know_is_neither_used_nor_deleted() {
    for isolation in [Worktree, Clone] {
        let r = Repos::new(isolation).await;
        let row = a_row("Unknown");
        let dir = r.ws.place(&row, Some(&r.repo));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("left.rs"), "").unwrap();
        let e = (r.ws.ensure(&row, Some(&r.repo), false, None)).await;
        assert!(e.unwrap_err().to_string().contains("git does not know it"));
        let e = r.remove(&row, None).await.unwrap_err();
        assert!(e.to_string().contains("git does not know"), "{e}");
        assert!(dir.join("left.rs").exists());
        // An empty one is no trouble.
        std::fs::remove_file(dir.join("left.rs")).unwrap();
        assert!(r.folder(&row).await.join("code.rs").exists());
    }
}

/// A check that fails says so, and is not taken for "nothing found".
#[tokio::test]
async fn a_folder_that_cannot_be_checked_is_kept_for_another_try() {
    let r = Repos::new(Clone).await;
    let row = a_row("Broken");
    let dir = r.folder(&row).await;
    std::fs::write(dir.join(".git").join("index"), "broken").unwrap();
    let e = r.remove(&row, None).await;
    assert!(matches!(&e, Err(WorkspaceError::Stuck { .. })), "{e:?}");
    assert!(dir.join("code.rs").exists());
}
