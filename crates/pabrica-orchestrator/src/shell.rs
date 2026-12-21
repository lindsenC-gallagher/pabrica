//! Spots shell commands that only read, so trusted task sessions run them without asking.

/// True when every command in a `;`, `&&`, `||` or `|` chain is a known read.
///
/// Approval depends on this, so anything it cannot read plainly (redirects, substitution,
/// escapes, background jobs, unknown commands) is not a read.
pub fn is_read_only(command: &str) -> bool {
    const META: &[char] = &['`', '$', '(', ')', '<', '>', '\\', '{', '}', '!', '\0'];
    if command.contains(META) || command.chars().any(|c| c.is_control()) {
        return false;
    }
    segments(command).is_some_and(|s| !s.is_empty() && s.iter().all(|w| is_read(w)))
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

fn is_read(words: &[String]) -> bool {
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
