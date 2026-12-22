//! The demo's git repo: a small `doors` project with a bare "origin" beside it, so worktrees,
//! pushes, the Files tab and Update branch run for real in `--demo`.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context;

/// The repo id the sample board's rows name.
pub const REPO_ID: &str = "doors";
/// `owner/repo` of the demo PRs.
pub const SLUG: &str = "example/doors";
/// What `origin` looks like to pabrica: the demo GitHub serves PRs for it.
pub const REMOTE: &str = "https://github.com/example/doors.git";

/// Where the demo repo lives under the demo data folder.
pub struct DemoRepo {
    /// The clone the config names; worktrees branch off it.
    pub work: PathBuf,
    /// The bare repo standing in for GitHub.
    pub origin: PathBuf,
}

impl DemoRepo {
    pub fn under(data_dir: &Path) -> Self {
        let root = data_dir.join("demo-repo");
        Self {
            work: root.join(REPO_ID),
            origin: root.join("origin").join(format!("{SLUG}.git")),
        }
    }

    pub fn exists(&self) -> bool {
        self.work.join(".git").exists() && self.origin.join("HEAD").exists()
    }

    /// Creates both repos unless they are there. A half-made attempt is cleared and made again.
    pub fn ensure(&self) -> anyhow::Result<()> {
        if self.exists() {
            return Ok(());
        }
        let root = self.work.parent().context("the demo repo has no parent")?;
        if root.exists() {
            std::fs::remove_dir_all(root)
                .with_context(|| format!("clearing {}", root.display()))?;
        }
        let made = self.make();
        if made.is_err() {
            let _ = std::fs::remove_dir_all(root);
        }
        made
    }

    fn make(&self) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.work)?;
        std::fs::create_dir_all(&self.origin)?;
        let w = &self.work;
        git(w, &["init", "-q", "-b", "main"])?;
        for (k, v) in [
            ("user.name", "Octo Me"),
            ("user.email", "octo-me@example.com"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
        ] {
            git(w, &["config", k, v])?;
        }
        write(w, ".gitignore", "target/\n.pabrica-review/\n")?;
        write(w, "README.md", README)?;
        write(w, "src/doors.rs", DOORS)?;
        write(w, "src/schedule.rs", SCHEDULE)?;
        commit(w, ME, "Initial commit: doors and schedules")?;
        write(w, "src/api.rs", API)?;
        commit(w, ME, "Add the door list endpoint")?;
        write(w, "src/schedule.rs", &format!("{SCHEDULE}{VALIDATE}"))?;
        commit(w, SAM, "Validate schedule slots before saving")?;

        let branches = [
            (
                "pabrica/door-schedule-editor",
                42,
                ME,
                "Schedule editor: list and save slots",
                "src/editor.rs",
                EDITOR,
            ),
            (
                "sam/retry",
                57,
                SAM,
                "Add a retry policy for controller syncs",
                "src/retry.rs",
                RETRY,
            ),
            (
                "sam/audit-log",
                61,
                SAM,
                "Audit log for door overrides",
                "src/audit.rs",
                AUDIT,
            ),
        ];
        for (branch, _, who, msg, file, text) in branches {
            git(w, &["checkout", "-q", "-b", branch, "main"])?;
            write(w, file, text)?;
            commit(w, who, msg)?;
        }
        git(w, &["checkout", "-q", "main"])?;

        let origin = self.origin.to_string_lossy().into_owned();
        git(&self.origin, &["init", "-q", "--bare", "-b", "main"])?;
        git(w, &["remote", "add", "origin", &origin])?;
        let mut push = vec!["push", "-q", "--no-verify", "origin", "main"];
        push.extend(branches.iter().map(|b| b.0));
        git(w, &push)?;
        for (branch, number, ..) in branches {
            let pull = format!("refs/pull/{number}/head");
            git(
                &self.origin,
                &["update-ref", &pull, &format!("refs/heads/{branch}")],
            )?;
            // Like a fresh clone: the branches live on origin only.
            git(w, &["branch", "-q", "-D", branch])?;
        }
        git(w, &["fetch", "-q", "origin"])?;
        git(
            w,
            &["branch", "-q", "--set-upstream-to=origin/main", "main"],
        )?;
        Ok(())
    }
}

const ME: (&str, &str) = ("Octo Me", "octo-me@example.com");
const SAM: (&str, &str) = ("Sam Example", "sam@example.com");

fn write(dir: &Path, name: &str, text: &str) -> anyhow::Result<()> {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&p, text).with_context(|| format!("writing {}", p.display()))
}

fn commit(dir: &Path, (name, email): (&str, &str), msg: &str) -> anyhow::Result<()> {
    git(dir, &["add", "-A"])?;
    let n = format!("user.name={name}");
    let e = format!("user.email={email}");
    git(
        dir,
        &["-c", &n, "-c", &e, "commit", "-q", "--no-verify", "-m", msg],
    )?;
    Ok(())
}

/// Runs git in `dir`, with no prompt and no console window.
pub fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .context("running git")?;
    anyhow::ensure!(
        out.status.success(),
        "git {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

const README: &str = "# doors\n\nThe door and schedule service the pabrica demo works on.\n\n\
- `src/doors.rs`: doors and their state\n- `src/schedule.rs`: weekly unlock schedules\n";

const DOORS: &str = r#"/// A door the controller drives.
pub struct Door {
    pub id: u32,
    pub name: String,
    pub locked: bool,
}

impl Door {
    pub fn unlock(&mut self) {
        self.locked = false;
    }

    pub fn lock(&mut self) {
        self.locked = true;
    }
}
"#;

const SCHEDULE: &str = r#"/// One unlocked window in a week, in minutes from Monday 00:00.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub start: u32,
    pub end: u32,
}

/// A door's weekly unlock schedule.
pub struct Schedule {
    pub door_id: u32,
    pub slots: Vec<Slot>,
}

impl Schedule {
    pub fn is_open_at(&self, minute: u32) -> bool {
        self.slots.iter().any(|s| s.start <= minute && minute < s.end)
    }
}
"#;

const VALIDATE: &str = r#"
/// Slots must not be empty or overlap.
pub fn validate(slots: &[Slot]) -> Result<(), String> {
    let mut sorted = slots.to_vec();
    sorted.sort_by_key(|s| s.start);
    for pair in sorted.windows(2) {
        if pair[0].end > pair[1].start {
            return Err(format!("slots at {} and {} overlap", pair[0].start, pair[1].start));
        }
    }
    match sorted.iter().find(|s| s.start >= s.end) {
        Some(s) => Err(format!("the slot at {} is empty", s.start)),
        None => Ok(()),
    }
}
"#;

const API: &str = r#"use crate::doors::Door;

/// GET /doors
pub fn list_doors(doors: &[Door]) -> Vec<(u32, String)> {
    doors.iter().map(|d| (d.id, d.name.clone())).collect()
}
"#;

const EDITOR: &str = r#"use crate::schedule::{Schedule, Slot, validate};

/// GET /schedules/{id}: the door's slots.
pub fn list_slots(s: &Schedule) -> Vec<Slot> {
    s.slots.clone()
}

/// PUT /schedules/{id}: replaces every slot, after validation.
pub fn save_slots(s: &mut Schedule, slots: Vec<Slot>) -> Result<(), String> {
    validate(&slots)?;
    s.slots = slots;
    Ok(())
}
"#;

const RETRY: &str = r#"use std::time::Duration;

/// Waits before each retry of a failed controller sync.
pub fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(2u64.saturating_pow(attempt))
}
"#;

const AUDIT: &str = r#"/// One manual override of a door, kept for the audit trail.
pub struct Override {
    pub door_id: u32,
    pub operator: String,
    pub unlocked: bool,
    pub at: u64,
}

/// Appends an override; the log is never edited.
pub fn record(log: &mut Vec<Override>, o: Override) {
    log.push(o);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeds_a_clone_and_a_bare_origin_with_pr_heads() {
        let dir = tempfile::tempdir().unwrap();
        let r = DemoRepo::under(dir.path());
        r.ensure().unwrap();
        assert!(r.exists());
        let log = git(&r.work, &["log", "--format=%s", "main"]).unwrap();
        assert_eq!(log.lines().count(), 3, "{log}");
        for n in [42, 57, 61] {
            git(&r.origin, &["rev-parse", &format!("refs/pull/{n}/head")]).unwrap();
        }
        let url = git(&r.work, &["remote", "get-url", "origin"]).unwrap();
        assert!(Path::new(&url).ends_with("doors.git"), "{url}");
        // A second run leaves it alone.
        let head = git(&r.work, &["rev-parse", "HEAD"]).unwrap();
        r.ensure().unwrap();
        assert_eq!(git(&r.work, &["rev-parse", "HEAD"]).unwrap(), head);
    }
}
