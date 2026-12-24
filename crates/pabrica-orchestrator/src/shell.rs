//! Spots shell commands that only read, so trusted task sessions run them without asking.

/// True when every command in a `;`, `&&`, `||` or `|` chain is a known read.
///
/// Approval depends on this, so anything it cannot read plainly (redirects, substitution,
/// escapes, background jobs, unknown commands) is not a read.
pub fn is_read_only(command: &str) -> bool {
    is_plain(command)
        && segments(command).is_some_and(|s| !s.is_empty() && s.iter().all(|w| is_read(w)))
}

/// No redirect, substitution, escape or second line: `segments` reads the rest as the shell does.
pub(crate) fn is_plain(command: &str) -> bool {
    const META: &[char] = &['`', '$', '(', ')', '<', '>', '\\', '{', '}', '!', '\0'];
    !command.contains(META) && !command.chars().any(|c| c.is_control())
}

/// A read chain whose every word stays inside `cwd`: no `~`, `%VAR%`, `..` out of it,
/// or absolute path elsewhere (`/proc`, `~/.ssh`). Anything else asks (security review 2026-12-21).
pub fn is_read_only_in(command: &str, cwd: &std::path::Path) -> bool {
    is_read_only(command)
        && segments(command)
            .is_some_and(|s| s.iter().flatten().all(|w| !crate::yolo::leaves(w, cwd)))
}

/// Splits on chain operators outside quotes into the words of each command.
pub(crate) fn segments(command: &str) -> Option<Vec<Vec<String>>> {
    let mut out = vec![Vec::new()];
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = command.chars().peekable();
    let end_word = |word: &mut String, started: &mut bool, out: &mut Vec<Vec<String>>| {
        if *started && let Some(s) = out.last_mut() {
            s.push(std::mem::take(word));
            *started = false;
        }
    };
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (None, ' ') => end_word(&mut word, &mut started, &mut out),
            (None, ';' | '|' | '&') => {
                if c == '&' && chars.next_if_eq(&'&').is_none() {
                    return None;
                }
                if c == '|' {
                    chars.next_if_eq(&'|');
                }
                end_word(&mut word, &mut started, &mut out);
                if out.last().is_none_or(Vec::is_empty) {
                    return None;
                }
                out.push(Vec::new());
            }
            (None, c) => {
                word.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    end_word(&mut word, &mut started, &mut out);
    if out.last().is_some_and(Vec::is_empty) {
        out.pop();
    }
    Some(out)
}

/// Whether git, run by a read chain in `cwd`, would start a program that a repo's own config
/// names: an fsmonitor, a diff or textconv driver, a filter.
pub fn starts_repo_programs(command: &str, cwd: &std::path::Path) -> bool {
    let (mut git, mut dirs) = (false, vec![cwd.to_path_buf()]);
    for words in segments(command).unwrap_or_default() {
        git |= words.first().is_some_and(|w| w == "git");
        // Every folder it passes counts, as a `cd` may fail and leave it in the one before.
        if let [cd, .., to] = &words[..]
            && cd == "cd"
        {
            let next: Vec<_> = dirs
                .iter()
                .map(|d| d.join(crate::yolo::native(to)))
                .collect();
            dirs.extend(next);
            dirs.sort();
            dirs.dedup();
        }
        // Far more than a read needs.
        if dirs.len() > 16 {
            return true;
        }
    }
    git && dirs.iter().any(|d| d.is_dir() && repo_programs(d))
}

/// Reads the config only, which starts nothing. When that fails, the answer is yes.
fn repo_programs(dir: &std::path::Path) -> bool {
    let mut cmd = std::process::Command::new("git");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    let out = cmd
        .args(["config", "--list", "--show-scope", "-z"])
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .output();
    match out {
        Ok(o) if o.status.success() => names_a_program(&String::from_utf8_lossy(&o.stdout)),
        _ => true,
    }
}

/// `list` is `scope\0key\nvalue\0` for each entry. My own config, global or system, is trusted.
fn names_a_program(list: &str) -> bool {
    const LFS: [&str; 3] = [
        "git-lfs clean -- %f",
        "git-lfs smudge -- %f",
        "git-lfs filter-process",
    ];
    let mut parts = list.split('\0');
    while let (Some(scope), Some(entry)) = (parts.next(), parts.next()) {
        if !matches!(scope, "local" | "worktree") {
            continue;
        }
        let (key, value) = entry.split_once('\n').unwrap_or((entry, "true"));
        let key = key.to_lowercase();
        let starts = match key.split('.').next().unwrap_or_default() {
            "core" if key == "core.fsmonitor" => {
                let value = value.to_lowercase();
                !matches!(
                    value.as_str(),
                    "" | "true" | "false" | "yes" | "no" | "on" | "off" | "1" | "0"
                )
            }
            "diff" => {
                key == "diff.external" || key.ends_with(".command") || key.ends_with(".textconv")
            }
            "filter" => {
                [".clean", ".smudge", ".process"]
                    .iter()
                    .any(|e| key.ends_with(e))
                    && !LFS.contains(&value)
            }
            "gpg" => key.ends_with("program"),
            _ => false,
        };
        if starts && !value.is_empty() {
            return true;
        }
    }
    false
}

pub(crate) fn is_read(words: &[String]) -> bool {
    let Some((cmd, args)) = words.split_first() else {
        return false;
    };
    let has = |bad: &[&str]| {
        args.iter().any(|a| {
            bad.iter()
                .any(|b| a == b || a.starts_with(&format!("{b}=")))
        })
    };
    match cmd.as_str() {
        "cat" | "head" | "tail" | "wc" | "ls" | "pwd" | "echo" | "cd" | "tree" | "cut"
        | "basename" | "dirname" | "realpath" | "grep" | "egrep" | "fgrep" => true,
        "rg" => !has(&["--pre"]),
        "find" => !has(&[
            "-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprint0", "-fprintf",
            "-fls",
        ]),
        "git" => {
            matches!(
                args.first().map(String::as_str),
                Some("status" | "log" | "diff" | "show" | "blame" | "ls-files" | "rev-parse")
            ) && !has(&["--output", "--ext-diff", "--textconv"])
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{is_read_only, is_read_only_in};

    #[test]
    fn chains_of_reads_are_reads() {
        for c in [
            "cat src/lib.rs",
            "cat a.rs; ls -la",
            "cd crates && grep -rn \"fn main\" . | head -20",
            "git status && git log --oneline -5",
            "find . -name '*.rs' | wc -l",
            "rg 'a;b|c' src || echo none",
        ] {
            assert!(is_read_only(c), "{c}");
        }
    }

    #[test]
    fn a_read_outside_the_worktree_is_not_trusted() {
        let cwd = std::path::Path::new("C:/data/worktrees/app/export");
        for ok in [
            "cat src/x.rs",
            "git diff",
            "rg foo",
            "cat C:/data/worktrees/app/export/README.md",
            "cat /c/data/worktrees/app/export/src/a.rs",
            "cd src && cat lib.rs",
        ] {
            assert!(is_read_only_in(ok, cwd), "{ok}");
        }
        for asks in [
            "cat ~/.ssh/id_rsa",
            "cat ~/.claude/.credentials.json",
            "head -c 4000 ~/.config/gh/hosts.yml",
            "grep -r token ~/.azure",
            "cat /proc/self/environ",
            "cat C:/Users/me/.ssh/id_rsa",
            "cat %USERPROFILE%/.ssh/id_rsa",
            "cat ../../other/secret.txt",
            "cd .. && cat other/x",
            "git -C /c/other log",
            "rg --file=/etc/passwd x",
        ] {
            assert!(!is_read_only_in(asks, cwd), "{asks}");
        }
    }

    #[test]
    fn a_git_read_asks_when_the_repos_config_names_a_program() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let git = |args: &[&str]| {
            let mut c = std::process::Command::new("git");
            assert!(c.args(args).current_dir(&sub).status().unwrap().success());
        };
        git(&["init", "-q"]);
        let starts = |c: &str| super::starts_repo_programs(c, dir.path());
        assert!(!starts("cd sub && git diff"));
        for (key, value) in [
            ("core.fsmonitor", "./run"),
            ("diff.external", "./run"),
            ("diff.x.textconv", "./run"),
            ("diff.X.command", "./run"),
            ("filter.x.clean", "./run"),
        ] {
            git(&["config", key, value]);
            assert!(starts("cd sub && git diff"), "{key}");
            assert!(starts("cd sub; cat a.rs && git status"), "{key}");
            assert!(!starts("cd sub && cat a.rs"), "{key}: no git");
            git(&["config", "--unset", key]);
        }
        for (key, value) in [
            ("core.fsmonitor", "true"),
            ("filter.lfs.clean", "git-lfs clean -- %f"),
            ("core.hooksPath", ".husky"),
        ] {
            git(&["config", key, value]);
            assert!(!starts("cd sub && git diff"), "{key}");
        }
    }

    #[test]
    fn a_chain_with_any_other_part_is_not() {
        for c in [
            "cat a.rs; npm test",
            "ls && rm -rf target",
            "cat a > b",
            "grep x $(cat list)",
            "echo `whoami`",
            "find . -delete",
            "find . -exec rm {} ;",
            "git diff --output=x",
            "git checkout main",
            "rg --pre ./run x",
            "ls & npm test",
            "cat a.rs\nnpm test",
            "cat 'a.rs",
            "; ls",
            "ls ;; ls",
            "",
            "sed -i s/a/b/ f",
        ] {
            assert!(!is_read_only(c), "{c}");
        }
    }
}
