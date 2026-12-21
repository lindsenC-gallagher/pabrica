//! Pool clones in use outside pabrica: a program I started myself (Claude Code, an editor,
//! docker) works inside the clone, so an agent must not take it. An idle shell does not count.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// One running program, as far as this check needs it.
pub struct Proc {
    pub pid: u32,
    pub parent: Option<u32>,
    pub name: String,
    pub cwd: Option<PathBuf>,
}

/// Each clone some program not started by pabrica (`own` and its descendants) is working in,
/// with that program, such as `claude.exe (pid 1234)`.
pub fn clones_in_use(procs: &[Proc], own: u32, clones: &[PathBuf]) -> HashMap<PathBuf, String> {
    let parent: HashMap<u32, Option<u32>> = procs.iter().map(|p| (p.pid, p.parent)).collect();
    let ours = |mut pid: u32| {
        // A parent chain is short; the cap guards against a pid reused into a loop.
        for _ in 0..64 {
            if pid == own {
                return true;
            }
            match parent.get(&pid).copied().flatten() {
                Some(p) if p != pid => pid = p,
                _ => return false,
            }
        }
        false
    };
    let mut out = HashMap::new();
    for p in procs.iter().filter(|p| !ours(p.pid) && !is_shell(&p.name)) {
        let Some(cwd) = &p.cwd else { continue };
        if let Some(c) = clones.iter().find(|c| inside(cwd, c)) {
            out.entry(c.clone())
                .or_insert_with(|| format!("{} (pid {})", p.name, p.pid));
        }
    }
    out
}

/// A shell waiting at its prompt is not work: many keep one open in every clone (herdr panes).
fn is_shell(name: &str) -> bool {
    const SHELLS: [&str; 9] = [
        "pwsh",
        "powershell",
        "cmd",
        "bash",
        "sh",
        "zsh",
        "nu",
        "conhost",
        "openconsole",
    ];
    let n = name.to_lowercase();
    SHELLS.contains(&n.trim_end_matches(".exe"))
}

/// `path` is `dir` or under it; case and slash direction do not count, as on Windows.
fn inside(path: &Path, dir: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/").to_lowercase();
        s.trim_end_matches('/').to_owned()
    };
    let (p, d) = (norm(path), norm(dir));
    p == d || p.starts_with(&format!("{d}/"))
}

/// The running programs, with their working folders.
pub fn running() -> Vec<Proc> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        ProcessRefreshKind::new().with_cwd(UpdateKind::Always),
    );
    sys.processes()
        .values()
        .map(|p| Proc {
            pid: p.pid().as_u32(),
            parent: p.parent().map(|x| x.as_u32()),
            name: p.name().to_string_lossy().into_owned(),
            cwd: p.cwd().map(Path::to_path_buf),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, parent: Option<u32>, name: &str, cwd: &str) -> Proc {
        Proc {
            pid,
            parent,
            name: name.into(),
            cwd: Some(PathBuf::from(cwd)),
        }
    }

    #[test]
    fn a_program_of_mine_in_a_clone_marks_it_but_pabricas_own_do_not() {
        let clones = [
            PathBuf::from("C:/Dev/ccws/1"),
            PathBuf::from("C:/Dev/ccws/2"),
            PathBuf::from("C:/Dev/ccws/3"),
        ];
        let procs = [
            proc(10, None, "pabrica.exe", "C:/Dev/pabrica"),
            // An agent pabrica started, and what it started in turn.
            proc(11, Some(10), "claude.exe", "C:/Dev/ccws/3"),
            proc(12, Some(11), "node.exe", "C:\\Dev\\ccws\\3\\web"),
            // Mine, outside pabrica.
            proc(20, Some(1), "pwsh.exe", "c:\\dev\\CCWS\\1\\src"),
            proc(21, Some(20), "claude.exe", "C:/Dev/ccws/1"),
            // An idle shell in clone 2 is not work.
            proc(25, Some(1), "pwsh.exe", "C:/Dev/ccws/2"),
            // A sibling folder whose name starts the same is not inside.
            proc(30, None, "Code.exe", "C:/Dev/ccws/10"),
        ];
        let used = clones_in_use(&procs, 10, &clones);
        assert_eq!(used.len(), 1, "{used:?}");
        assert_eq!(
            used[&clones[0]], "claude.exe (pid 21)",
            "a shell alone does not count"
        );
    }
}

#[cfg(test)]
mod live {
    /// Prints the programs working in `PABRICA_CLONES` (`;`-separated); reads this PC's processes.
    #[test]
    #[ignore]
    fn print_clones_in_use() {
        let clones: Vec<_> = std::env::var("PABRICA_CLONES")
            .unwrap_or_default()
            .split(';')
            .map(std::path::PathBuf::from)
            .collect();
        let used = super::clones_in_use(&super::running(), std::process::id(), &clones);
        println!("in use: {used:#?}");
    }
}
