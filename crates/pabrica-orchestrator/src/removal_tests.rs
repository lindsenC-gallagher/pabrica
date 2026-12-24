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

#[tokio::test]
async fn a_folder_with_unsaved_text_in_the_window_is_kept_until_it_is_saved() {
    for isolation in [Worktree, Clone] {
        let r = Repos::new(isolation).await;
        let row = a_row("Door log");
        let path = r.folder(&row).await;
        let file = path.join("code.rs");
        let new = path.join("not").join("there.rs");
        let shouted = PathBuf::from(file.to_string_lossy().to_uppercase());
        let mut names = vec![file.clone(), file.canonicalize().unwrap(), new];
        names.extend(cfg!(windows).then_some(shouted));
        for name in names {
            r.ws.note_unsaved(&[r.repo.path.join("code.rs"), name.clone()]);
            match r.remove(&row, None).await {
                Err(WorkspaceError::Stuck { why, .. }) => {
                    assert!(why.contains("unsaved text in the window"), "{why}")
                }
                other => panic!("{}: {other:?}", name.display()),
            }
            assert!(is_checkout(Git(&[]), &path).await);
        }
        // Typed after the first look.
        r.ws.note_unsaved(&[]);
        let repo = Some(&r.repo);
        let saved = r.ws.check_removal(&row, repo, None, false).await.unwrap();
        r.ws.note_unsaved(&[file]);
        assert!(r.ws.remove(&row, repo, &saved, false).await.is_err());
        assert!(is_checkout(Git(&[]), &path).await);

        // One in another folder, whose name starts the same, stops nothing.
        r.ws.note_unsaved(&[path.with_extension("2").join("code.rs")]);
        r.gone(&row, None).await;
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
        self.remove_as(row, Some(&self.repo), pr_head, false).await
    }

    /// As the engine does it.
    async fn remove_as(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        pr_head: Option<&str>,
        untrusted: bool,
    ) -> Result<(), WorkspaceError> {
        self.ws.undo_removal(row, repo, untrusted).await?;
        let saved = (self.ws.check_removal(row, repo, pr_head, untrusted)).await?;
        self.ws.remove(row, repo, &saved, untrusted).await?;
        self.ws.delete_removed(row, repo, untrusted).await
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

    let e = r.remove_as(&row, Some(&r.repo), None, true).await;
    assert!(
        matches!(&e, Err(WorkspaceError::Kept { why, .. }) if why.contains("a git repo in deps")),
        "{e:?}"
    );
    r.gone(&row, None).await;

    // A row with no repo: only what a repo in it has pushed may go.
    let row = a_row("Scratch");
    let dir = r.ws.ensure(&row, None, false, None).await.unwrap().path;
    let inner = dir.join("tool");
    let i = inner.to_string_lossy().to_string();
    git(r.dir.path(), &["clone", "-q", &origin, &i]).await;
    std::fs::write(inner.join("new.rs"), "").unwrap();
    let e = r.remove_as(&row, None, None, false).await;
    assert!(matches!(&e, Err(WorkspaceError::Kept { .. })), "{e:?}");
    std::fs::remove_file(inner.join("new.rs")).unwrap();
    std::fs::write(dir.join("findings.md"), "mine").unwrap();
    let e = r.remove_as(&row, None, None, false).await;
    assert!(
        matches!(&e, Err(WorkspaceError::Kept { why, .. }) if why == "it has files (findings.md)"),
        "{e:?}"
    );
    std::fs::remove_file(dir.join("findings.md")).unwrap();
    r.remove_as(&row, None, None, false).await.unwrap();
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
        let there = moved.to_string_lossy();
        if isolation == Worktree {
            git(&r.repo.path, &["worktree", "repair", &there]).await;
        }
        std::fs::rename(&moved, checked(&dir, &row)).unwrap();
        if isolation == Worktree {
            git(&r.repo.path, &["worktree", "remove", &there]).await;
        }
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

#[tokio::test]
async fn a_row_that_opens_after_a_cut_off_removal_gets_its_work_back() {
    for isolation in [Worktree, Clone] {
        let r = Repos::new(isolation).await;
        let row = a_row("Opened again");
        let dir = r.folder(&row).await;
        let mine = commit_in(&dir, "mine").await;
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        let moved = aside(&dir, &row);
        std::fs::rename(&dir, &moved).unwrap();
        // What was made at the old place meanwhile, with nothing in it.
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(r.folder(&row).await, dir);
        assert!(dir.join("notes.txt").exists());
        assert_eq!(git(&dir, &["rev-parse", "HEAD"]).await, mine);
        r.nothing_left_beside(&dir, 1);

        // The setting is off by now, so nothing else puts it back.
        std::fs::rename(&dir, &moved).unwrap();
        (r.ws.undo_removal(&row, Some(&r.repo), false))
            .await
            .unwrap();
        assert!(dir.join("notes.txt").exists());

        if isolation == Worktree {
            // Cut off just before git was told.
            std::fs::rename(&dir, &moved).unwrap();
            let there = moved.to_string_lossy();
            git(&r.repo.path, &["worktree", "repair", &there]).await;
            std::fs::rename(&moved, checked(&dir, &row)).unwrap();
            assert_eq!(r.folder(&row).await, dir);
            assert!(dir.join("notes.txt").exists());
            r.nothing_left_beside(&dir, 1);
        }
    }
}

#[tokio::test]
async fn a_row_with_a_new_title_keeps_its_folder() {
    for isolation in [Worktree, Clone] {
        let r = Repos::new(isolation).await;
        let mut row = a_row("Old title");
        let dir = r.folder(&row).await;
        row.branch = Some(git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]).await);
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        row.title = "A new title".into();
        assert_eq!(r.folder(&row).await, dir);
        r.nothing_left_beside(&dir, 1);
        assert_ne!(r.folder(&a_row("Old title")).await, dir);
        let e = r.remove(&row, None).await;
        assert!(matches!(&e, Err(WorkspaceError::Kept { .. })), "{e:?}");
    }
    let r = Repos::new(Worktree).await;
    let mut row = a_row("Scratch");
    let dir = r.ws.ensure(&row, None, false, None).await.unwrap().path;
    row.title = "Other".into();
    assert_eq!(
        r.ws.ensure(&row, None, false, None).await.unwrap().path,
        dir
    );
}

#[tokio::test]
async fn a_new_file_on_a_very_long_path_keeps_the_folder() {
    let r = Repos::new(Worktree).await;
    let row = a_row("Deep");
    let dir = r.folder(&row).await;
    let mut deep = dir.clone();
    while deep.as_os_str().len() < 330 {
        deep.push("a-folder-with-a-long-name-in-it");
    }
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("notes.txt"), "mine").unwrap();
    r.kept(&row, None, "uncommitted changes").await;
    std::fs::remove_dir_all(dir.join("a-folder-with-a-long-name-in-it")).unwrap();
    r.gone(&row, None).await;
}

#[tokio::test]
async fn a_changed_file_that_git_was_told_to_skip_keeps_the_folder() {
    let r = Repos::new(Worktree).await;
    let row = a_row("Marked");
    let dir = r.folder(&row).await;
    std::fs::write(dir.join("code.rs"), "mine").unwrap();
    for (on, off) in [
        ("--skip-worktree", "--no-skip-worktree"),
        ("--assume-unchanged", "--no-assume-unchanged"),
    ] {
        git(&dir, &["update-index", on, "code.rs"]).await;
        assert_eq!(git(&dir, &["status", "--porcelain"]).await, "");
        r.kept(&row, None, "not to look at (code.rs)").await;
        git(&dir, &["update-index", off, "code.rs"]).await;
    }
    git(&dir, &["checkout", "-q", "code.rs"]).await;
    // Not on disk, as in a sparse checkout: nothing to lose.
    git(&dir, &["update-index", "--skip-worktree", "code.rs"]).await;
    std::fs::remove_file(dir.join("code.rs")).unwrap();
    r.gone(&row, None).await;
}

#[tokio::test]
async fn a_clone_is_the_only_copy_once_its_branch_is_gone_from_the_host() {
    let r = Repos::new(Clone).await;
    let row = a_row("Branch deleted");
    let dir = r.folder(&row).await;
    let own = git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]).await;
    commit_in(&dir, "pushed once").await;
    git(&dir, &["push", "-q", "-u", "origin", &own]).await;
    let theirs = format!("refs/heads/{own}");
    git(&r.origin(), &["update-ref", "-d", &theirs]).await;
    // A prune with refspecs like these would delete my branches and tags.
    let all = [
        "config",
        "--add",
        "remote.origin.fetch",
        "+refs/heads/*:refs/heads/*",
    ];
    git(&dir, &all).await;
    git(&dir, &["config", "fetch.pruneTags", "true"]).await;
    git(&dir, &["tag", "mine"]).await;
    r.kept(&row, None, "1 commit that is not pushed").await;
    assert_eq!(git(&dir, &["tag"]).await, "mine");
    assert!(!git(&dir, &["branch", "--list", &own]).await.is_empty());
    git(&dir, &["tag", "-d", "mine"]).await;

    // The host cannot be asked.
    let origin = r.origin();
    std::fs::rename(&origin, origin.with_extension("away")).unwrap();
    let e = r.remove(&row, None).await;
    assert!(matches!(&e, Err(WorkspaceError::Stuck { .. })), "{e:?}");
    std::fs::rename(origin.with_extension("away"), &origin).unwrap();
    assert!(dir.join("code.rs").exists());

    git(&dir, &["push", "-q", "origin", &own]).await;
    r.gone(&row, None).await;
}

#[tokio::test]
async fn commits_in_a_submodule_keep_the_folder_also_when_it_is_not_checked_out() {
    for isolation in [Clone, Worktree] {
        let r = Repos::new(isolation).await;
        let row = a_row("Submodule");
        let dir = r.folder(&row).await;
        let origin = r.origin().to_string_lossy().to_string();
        let file = ["-c", "protocol.file.allow=always"];
        let add = ["submodule", "--quiet", "add", &origin, "lib"];
        git(&dir, &[&file[..], &add].concat()).await;
        let head = commit_in(&dir, "with a submodule").await;
        let to = format!("{head}:refs/heads/sub");
        git(&dir, &["push", "-q", &origin, &to]).await;
        if isolation == Worktree {
            r.kept(&row, Some(&head), "a submodule").await;
            continue;
        }
        let lib = dir.join("lib");
        git(&lib, &["checkout", "-q", "-b", "fix"]).await;
        commit_in(&lib, "a fix in it").await;
        git(&lib, &["checkout", "-q", "main"]).await;
        git(&dir, &["submodule", "--quiet", "deinit", "lib"]).await;
        r.kept(&row, Some(&head), "not pushed on fix in the submodule lib")
            .await;
        let module = dir.join(".git").join("modules").join("lib");
        git(&module, &["update-ref", "-d", "refs/heads/fix"]).await;
        r.gone(&row, Some(&head)).await;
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
