//! The PR's changes for the Files tab: what changed in the row's folder since it left the default
//! branch (the merge base with `origin/HEAD`), read with git, shown inline or side by side.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

/// How a file changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Added,
    Modified,
    Deleted,
    Renamed,
}

impl Status {
    /// The letter the tree shows, as git and VS Code do.
    pub fn letter(self) -> &'static str {
        match self {
            Status::Added => "A",
            Status::Modified => "M",
            Status::Deleted => "D",
            Status::Renamed => "R",
        }
    }
}

/// One changed file, by its `/` path under the folder (and where it was, for a rename).
#[derive(Clone, Debug, PartialEq)]
pub struct Changed {
    pub rel: String,
    pub old_rel: Option<String>,
    pub status: Status,
}

/// One `@@ -a,b +c,d @@` block of a `-U0` diff, as git numbers it (lines from 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_len: u32,
    pub new_start: u32,
    pub new_len: u32,
}

impl Hunk {
    /// The removed old lines, from 0.
    fn old_lines(&self) -> Range<usize> {
        let s = self.old_start.saturating_sub(1) as usize;
        s..s + self.old_len as usize
    }

    /// Where the new side's lines go, from 0; empty for a pure deletion, placed after line `c`.
    fn new_lines(&self) -> Range<usize> {
        let s = if self.new_len > 0 {
            self.new_start - 1
        } else {
            self.new_start
        } as usize;
        s..s + self.new_len as usize
    }
}

/// `git diff --name-status -z` output (plus untracked files as added).
pub fn parse_name_status(z: &str) -> Vec<Changed> {
    let mut out = Vec::new();
    let mut it = z.split('\0').filter(|s| !s.is_empty());
    while let Some(code) = it.next() {
        let status = match code.chars().next() {
            Some('A') => Status::Added,
            Some('D') => Status::Deleted,
            Some('R') | Some('C') => Status::Renamed,
            _ => Status::Modified,
        };
        let Some(first) = it.next() else { break };
        if status == Status::Renamed {
            let Some(to) = it.next() else { break };
            out.push(Changed {
                rel: to.into(),
                old_rel: Some(first.into()),
                status,
            });
        } else {
            out.push(Changed {
                rel: first.into(),
                old_rel: None,
                status,
            });
        }
    }
    out
}

/// The hunk headers of a unified diff.
pub fn parse_hunks(diff: &str) -> Vec<Hunk> {
    fn range(s: &str) -> Option<(u32, u32)> {
        let (a, b) = s.split_once(',').unwrap_or((s, "1"));
        Some((a.parse().ok()?, b.parse().ok()?))
    }
    diff.lines()
        .filter_map(|l| {
            let rest = l.strip_prefix("@@ -")?;
            let (old, rest) = rest.split_once(" +")?;
            let new = rest.split(' ').next()?;
            let ((old_start, old_len), (new_start, new_len)) = (range(old)?, range(new)?);
            Some(Hunk {
                old_start,
                old_len,
                new_start,
                new_len,
            })
        })
        .collect()
}

/// What a line is in a diff view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    Added,
    Removed,
}

/// Blank rows on one side so the two sides stay level: `(line, rows, above)`.
pub type Pad = (usize, usize, bool);

/// The side-by-side view: each side's coloured lines and padding.
#[derive(Debug, Default, PartialEq)]
pub struct Split {
    pub old_bands: Vec<(usize, Band)>,
    pub new_bands: Vec<(usize, Band)>,
    pub old_pad: Vec<Pad>,
    pub new_pad: Vec<Pad>,
}

/// Where `rows` blank rows go after a block at `lines` (or after line `after` when it is empty).
fn pad_after(lines: &Range<usize>, rows: usize) -> Pad {
    match lines.end.checked_sub(1) {
        Some(last) => (last, rows, false),
        None => (0, rows, true),
    }
}

pub fn split(hunks: &[Hunk]) -> Split {
    let mut s = Split::default();
    for h in hunks {
        let (old, new) = (h.old_lines(), h.new_lines());
        s.old_bands.extend(old.clone().map(|l| (l, Band::Removed)));
        s.new_bands.extend(new.clone().map(|l| (l, Band::Added)));
        // An empty side pads after the line before the change.
        let old_at = if old.is_empty() {
            0..h.old_start as usize
        } else {
            old.clone()
        };
        let new_at = if new.is_empty() {
            0..h.new_start as usize
        } else {
            new.clone()
        };
        match old.len().cmp(&new.len()) {
            std::cmp::Ordering::Greater => {
                s.new_pad.push(pad_after(&new_at, old.len() - new.len()))
            }
            std::cmp::Ordering::Less => s.old_pad.push(pad_after(&old_at, new.len() - old.len())),
            std::cmp::Ordering::Equal => {}
        }
    }
    s
}

/// The inline view: the new text with the removed lines put back above each change.
#[derive(Debug, Default, PartialEq)]
pub struct Inline {
    pub text: String,
    pub bands: Vec<(usize, Band)>,
}

pub fn inline(old: &str, new: &str, hunks: &[Hunk]) -> Inline {
    let (old, new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let mut lines: Vec<&str> = Vec::new();
    let mut bands = Vec::new();
    let mut at = 0;
    for h in hunks {
        let (o, n) = (h.old_lines(), h.new_lines());
        let start = n.start.min(new.len());
        lines.extend(new.get(at..start).unwrap_or_default());
        for l in old.get(o).unwrap_or_default() {
            bands.push((lines.len(), Band::Removed));
            lines.push(l);
        }
        for l in new.get(n.clone()).unwrap_or_default() {
            bands.push((lines.len(), Band::Added));
            lines.push(l);
        }
        at = n.end.min(new.len()).max(at);
    }
    lines.extend(new.get(at..).unwrap_or_default());
    Inline {
        text: lines.join("\n"),
        bands,
    }
}

/// A mark beside a changed file's lines in the plain editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    Added(Range<usize>),
    Modified(Range<usize>),
    /// Lines were removed before this line.
    Deleted(usize),
}

pub fn marks(hunks: &[Hunk]) -> Vec<Mark> {
    hunks
        .iter()
        .map(|h| {
            let n = h.new_lines();
            match (h.old_len, h.new_len) {
                (_, 0) => Mark::Deleted(n.start),
                (0, _) => Mark::Added(n),
                _ => Mark::Modified(n),
            }
        })
        .collect()
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = std::process::Command::new("git");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    let out = cmd
        // A program the repo's config names as fsmonitor must not run for a look at a diff.
        .args(["-c", "core.quotepath=off", "-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// Where the branch left the default branch: the base's name and the merge-base commit.
pub fn merge_base(root: &Path) -> Result<(String, String), String> {
    let head = git(
        root,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
    )
    .ok()
    .and_then(|r| r.trim().strip_prefix("refs/remotes/").map(str::to_owned));
    let candidates = head
        .into_iter()
        .chain(["origin/main", "origin/master", "main", "master"].map(String::from));
    for base in candidates {
        if git(root, &["rev-parse", "--verify", "--quiet", &base]).is_err() {
            continue;
        }
        let sha = git(root, &["merge-base", "HEAD", &base])?;
        return Ok((base, sha.trim().to_owned()));
    }
    Err("no default branch to compare with (origin/HEAD, main or master)".into())
}

/// Every file changed since `base`, the working tree's edits and new files included.
pub fn changed_files(root: &Path, base: &str) -> Result<Vec<Changed>, String> {
    let mut out = parse_name_status(&git(root, &["diff", "--name-status", "-z", "-M", base])?);
    let untracked = git(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    out.extend(
        untracked
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(|rel| Changed {
                rel: rel.into(),
                old_rel: None,
                status: Status::Added,
            }),
    );
    Ok(out)
}

/// The text of `rel` at `base`; empty for a file that is new since.
pub fn old_text(root: &Path, base: &str, c: &Changed) -> String {
    if c.status == Status::Added {
        return String::new();
    }
    let rel = c.old_rel.as_deref().unwrap_or(&c.rel);
    git(root, &["show", &format!("{base}:{rel}")]).unwrap_or_default()
}

/// The hunks of one changed file against `base`.
pub fn file_hunks(root: &Path, base: &str, c: &Changed, new_text: &str) -> Vec<Hunk> {
    let mut args = vec![
        "diff",
        "-U0",
        "--no-color",
        "--no-ext-diff",
        "-M",
        base,
        "--",
    ];
    if let Some(old) = &c.old_rel {
        args.push(old);
    }
    args.push(&c.rel);
    match git(root, &args) {
        Ok(d) if !d.trim().is_empty() => parse_hunks(&d),
        // Untracked: git knows nothing of it, so all of it is new.
        _ if c.status == Status::Added => vec![Hunk {
            old_start: 0,
            old_len: 0,
            new_start: 1,
            new_len: new_text.lines().count() as u32,
        }],
        _ => Vec::new(),
    }
}

/// Changed files by path, and the folders holding them, for the tree's marks.
pub fn by_path(
    changed: &[Changed],
) -> (HashMap<String, Status>, std::collections::HashSet<String>) {
    let mut dirs = std::collections::HashSet::new();
    for c in changed {
        let mut rel = c.rel.as_str();
        while let Some((parent, _)) = rel.rsplit_once('/') {
            dirs.insert(parent.to_owned());
            rel = parent;
        }
    }
    let files = changed.iter().map(|c| (c.rel.clone(), c.status)).collect();
    (files, dirs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(a: u32, b: u32, c: u32, d: u32) -> Hunk {
        Hunk {
            old_start: a,
            old_len: b,
            new_start: c,
            new_len: d,
        }
    }

    #[test]
    fn name_status_and_hunk_headers_parse() {
        let z = "M\0src/a.rs\0R087\0old.rs\0new.rs\0A\0b.txt\0D\0gone.md\0";
        let c = parse_name_status(z);
        assert_eq!(
            c.iter()
                .map(|c| (c.rel.as_str(), c.status))
                .collect::<Vec<_>>(),
            [
                ("src/a.rs", Status::Modified),
                ("new.rs", Status::Renamed),
                ("b.txt", Status::Added),
                ("gone.md", Status::Deleted)
            ]
        );
        assert_eq!(c[1].old_rel.as_deref(), Some("old.rs"));
        let d = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -3 +3 @@ fn x\n-a\n+b\n@@ -10,2 +9,0 @@\n-c\n-d\n@@ -20,0 +18,3 @@\n+e\n";
        assert_eq!(
            parse_hunks(d),
            [h(3, 1, 3, 1), h(10, 2, 9, 0), h(20, 0, 18, 3)]
        );
        let (files, dirs) = by_path(&c);
        assert_eq!(files["src/a.rs"], Status::Modified);
        assert!(dirs.contains("src") && !dirs.contains(""));
    }

    #[test]
    fn inline_puts_removed_lines_above_their_replacement() {
        let old = "a\nb\nc\nd\n";
        let new = "a\nB\nc\nd\ne\n";
        // b -> B, then e added at the end.
        let hunks = [h(2, 1, 2, 1), h(4, 0, 5, 1)];
        let i = inline(old, new, &hunks);
        assert_eq!(i.text, "a\nb\nB\nc\nd\ne");
        assert_eq!(
            i.bands,
            [(1, Band::Removed), (2, Band::Added), (5, Band::Added)]
        );
        // c removed.
        let i = inline("a\nc\nd", "a\nd", &[h(2, 1, 1, 0)]);
        assert_eq!(
            (i.text.as_str(), i.bands),
            ("a\nc\nd", vec![(1, Band::Removed)])
        );
        let added = inline("", "x\ny", &[h(0, 0, 1, 2)]);
        assert_eq!(added.bands, [(0, Band::Added), (1, Band::Added)]);
    }

    #[test]
    fn side_by_side_pads_the_shorter_side() {
        let s = split(&[h(2, 1, 2, 3), h(10, 2, 12, 0), h(0, 0, 1, 1)]);
        assert_eq!(
            s.old_bands,
            [(1, Band::Removed), (9, Band::Removed), (10, Band::Removed)]
        );
        assert_eq!(
            s.new_bands,
            [
                (1, Band::Added),
                (2, Band::Added),
                (3, Band::Added),
                (0, Band::Added)
            ]
        );
        // Two more new lines: the old side pads after its line 1; two removed: the new side
        // pads after line 12 (0-based 11); a line added at the top pads above old line 0.
        assert_eq!(s.old_pad, [(1, 2, false), (0, 1, true)]);
        assert_eq!(s.new_pad, [(11, 2, false)]);
        assert_eq!(
            marks(&[h(2, 1, 2, 3), h(10, 2, 12, 0), h(4, 0, 5, 2)]),
            [Mark::Modified(1..4), Mark::Deleted(12), Mark::Added(4..6)]
        );
    }

    #[test]
    fn a_repo_lists_its_changes_since_the_default_branch() {
        let root = std::env::temp_dir().join(format!("pabrica-diff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let run = |args: &[&str]| {
            let who: &[&str] = &["-c", "user.name=t", "-c", "user.email=t@t"];
            git(&root, &[who, args].concat()).unwrap()
        };
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "base"]);
        run(&["switch", "-q", "-c", "feature"]);
        std::fs::write(root.join("a.txt"), "one\n2\n").unwrap();
        std::fs::write(root.join("new.txt"), "x\n").unwrap();
        let (name, base) = merge_base(&root).unwrap();
        assert_eq!(name, "main");
        let changed = changed_files(&root, &base).unwrap();
        assert_eq!(
            changed
                .iter()
                .map(|c| (c.rel.as_str(), c.status))
                .collect::<Vec<_>>(),
            [("a.txt", Status::Modified), ("new.txt", Status::Added)]
        );
        assert_eq!(old_text(&root, &base, &changed[0]), "one\ntwo\n");
        assert_eq!(file_hunks(&root, &base, &changed[0], ""), [h(2, 1, 2, 1)]);
        assert_eq!(
            file_hunks(&root, &base, &changed[1], "x\n"),
            [h(0, 0, 1, 1)]
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
