//! YOLO rows (U9): agents decide for me, pabrica records each call, and a Signoff collects them.

use std::collections::HashSet;
use std::path::Path;

use pabrica_core::*;
use serde_json::Value;

use crate::persist::Change;
use crate::state::State;

/// What pabrica tells an agent in a YOLO row that asks a question.
pub const YOLO_ANSWER: &str = "YOLO: decide yourself and record the decision. \
Pick the most reasonable and most reversible option, record it with `pabrica api decision.add` \
(on_behalf_of_user true, with significance, alternatives, reason and how_to_reverse), and carry on.";

/// What the Signoff gets when nothing was decided for me.
const NOTHING_DECIDED: &str = "No decisions were made on your behalf. Approve all to finish.";

#[derive(Debug, Default)]
pub struct YoloState {
    /// Tasks whose question pabrica already answered once; the next one goes to me.
    pub nudged: HashSet<TaskId>,
    /// Tasks that blocked mid-turn: the answer goes out when the turn ends.
    pub deferred: HashSet<TaskId>,
}

/// Why a permission request stays with me even in a YOLO row, or `None` when pabrica may allow it.
///
/// These are the hard limits from DECISIONS U9. When in doubt the answer is "ask me".
/// `web_hosts` are the hosts `WebFetch` may reach without asking (`agents.web_hosts`).
pub fn hard_limit(
    tool: &str,
    input: &Value,
    cwd: &Path,
    web_hosts: &[String],
) -> Option<&'static str> {
    let field = |k: &str| input.get(k).and_then(Value::as_str);
    match tool {
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "Read" | "Grep" | "Glob" => {
            let path = field("file_path")
                .or_else(|| field("notebook_path"))
                .or_else(|| field("path"))
                .unwrap_or(".");
            if !inside(path, cwd) {
                return Some("it is outside the row's worktree");
            }
            // `.git/config` can repoint origin or set a hook (security review 2026-12-21, finding 3).
            let writes = !matches!(tool, "Read" | "Grep" | "Glob");
            (writes
                && path
                    .split(['/', '\\'])
                    .any(|c| c.eq_ignore_ascii_case(".git")))
            .then_some("it changes git's own files")
        }
        "Bash" => bash_limit(field("command").unwrap_or(""), cwd),
        // Text the agent read could tell it to send the row's code to a page (security review S6).
        "WebFetch" => (!field("url").is_some_and(|u| allowed_host(u, web_hosts)))
            .then_some("it reaches a web host not in agents.web_hosts"),
        "WebSearch" => Some("a web search can carry what the agent read off the machine"),
        _ => Some("pabrica cannot tell what this tool touches"),
    }
}

/// Whether `url` is `https` on one of `hosts` or a subdomain of one.
fn allowed_host(url: &str, hosts: &[String]) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    hosts
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .any(|h| !h.is_empty() && (host == h || host.ends_with(&format!(".{h}"))))
}

fn bash_limit(command: &str, cwd: &Path) -> Option<&'static str> {
    if let Some((m, _)) =
        crate::chat::api_call(command).or_else(|| crate::chat::heredoc_api_call(command))
    {
        let mine = Command::info(&m).is_some_and(|i| i.access.agent_denied());
        return mine.then_some("only you make this pabrica api call");
    }
    if command.contains(['`', '\n', '\r']) || command.contains("$(") {
        return Some("pabrica cannot read this command plainly");
    }
    let Some(segments) = crate::shell::segments(command) else {
        return Some("pabrica cannot read this command plainly");
    };
    for words in &segments {
        let low: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
        let has = |seq: &[&str]| low.windows(seq.len()).any(|w| w == seq);
        if let Some(why) = git_limit(words) {
            return Some(why);
        }
        if has(&["glab", "mr", "merge"]) || has(&["az", "repos", "pr"]) {
            return Some("only you merge or mark a PR ready");
        }
        if let Some(why) = gh_limit(&low) {
            return Some(why);
        }
        if runs_inline_code(&low) {
            return Some("it runs code given on the command line");
        }
        if low
            .first()
            .is_some_and(|c| matches!(c.as_str(), "sudo" | "runas" | "su"))
        {
            return Some("it runs as another user");
        }
        if is_network_install(&low) {
            return Some("a network install that is not in allowed_tools");
        }
        if words.iter().any(|w| leaves(w, cwd)) {
            return Some("it is outside the row's worktree");
        }
    }
    None
}

fn is_network_install(low: &[String]) -> bool {
    const PAIRS: &[(&str, &[&str])] = &[
        ("npm", &["install", "i", "add", "ci", "update"]),
        ("pnpm", &["add", "install", "i", "update"]),
        ("yarn", &["add", "install", "upgrade"]),
        ("pip", &["install"]),
        ("pip3", &["install"]),
        ("uv", &["add", "pip"]),
        ("cargo", &["install", "add", "update"]),
        ("go", &["get", "install"]),
        ("dotnet", &["add", "tool"]),
        ("nuget", &["install"]),
        ("gem", &["install"]),
        ("brew", &["install"]),
        ("apt", &["install"]),
        ("apt-get", &["install"]),
    ];
    const ANY: &[&str] = &[
        "curl",
        "wget",
        "winget",
        "choco",
        "scoop",
        "npx",
        "invoke-webrequest",
        "iwr",
        "invoke-restmethod",
        "irm",
        "start-bitstransfer",
        "bitsadmin",
        "certutil",
        "ssh",
        "scp",
        "sftp",
        "rsync",
        "ftp",
        "nc",
        "ncat",
        "telnet",
    ];
    low.iter().enumerate().any(|(i, w)| {
        ANY.contains(&program(w))
            || PAIRS.iter().any(|(cmd, subs)| {
                w == cmd && low.get(i + 1).is_some_and(|s| subs.contains(&s.as_str()))
            })
    })
}

/// A command word without its folder and `.exe`: `C:/x/node.exe` is `node`.
fn program(word: &str) -> &str {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    base.strip_suffix(".exe").unwrap_or(base)
}

/// The git hard limits. Parses past global options so `git -C . push` reads as a push.
fn git_limit(words: &[String]) -> Option<&'static str> {
    let at = words
        .iter()
        .position(|w| program(&w.to_lowercase()) == "git")?;
    let mut rest = words[at + 1..].iter();
    let sub = loop {
        let w = rest.next()?;
        match w.as_str() {
            // `-c` can set core.sshCommand, an alias or a remote URL for this one call.
            "-c" => return Some("it changes git's config for this call"),
            "-C" => {
                rest.next();
            }
            w if w.starts_with("--config-env")
                || w.starts_with("--exec-path=")
                || w.starts_with("--git-dir")
                || w.starts_with("--work-tree") =>
            {
                return Some("it points git somewhere else");
            }
            w if w.starts_with('-') => {}
            w => break w.to_lowercase(),
        }
    };
    let args: Vec<String> = rest.map(|a| a.to_lowercase()).collect();
    let positional = |takes_value: &[&str]| {
        let mut out = Vec::new();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if takes_value.contains(&a.as_str()) {
                it.next();
            } else if !a.starts_with('-') {
                out.push(a.as_str());
            }
        }
        out
    };
    let other_remote = |takes_value: &[&str]| {
        positional(takes_value)
            .first()
            .is_some_and(|r| *r != "origin")
            || args.iter().any(|a| {
                a.starts_with("--repo")
                    || a.starts_with("--receive-pack")
                    || a.starts_with("--upload-pack")
                    || a.starts_with("--exec")
            })
    };
    match sub.as_str() {
        "push" => {
            if args.iter().any(|a| {
                a.starts_with("--force")
                    || a.starts_with('+')
                    || a.starts_with(':')
                    || matches!(a.as_str(), "-f" | "-d" | "--delete" | "--mirror" | "--all")
                    || a == "main"
                    || a == "master"
                    || a.ends_with(":main")
                    || a.ends_with(":master")
            }) {
                return Some("a force push, a branch delete or a push to the default branch");
            }
            other_remote(&["-o", "--push-option"])
                .then_some("it pushes somewhere other than origin")
        }
        "fetch" | "pull" => other_remote(&["-o", "--depth", "-j", "--jobs"])
            .then_some("it fetches from somewhere other than origin"),
        "remote" => (!positional(&[])
            .first()
            .is_none_or(|s| matches!(*s, "show" | "get-url")))
        .then_some("it changes the repo's remotes"),
        "config" => {
            let writes = args.iter().any(|a| {
                [
                    "--add",
                    "--unset",
                    "--replace",
                    "--rename",
                    "--remove",
                    "--edit",
                ]
                .iter()
                .any(|f| a.starts_with(f))
                    || a == "-e"
            });
            let pos = positional(&["-f", "--file", "--blob", "--type"]);
            let reads = matches!(pos.first(), Some(&"get" | &"list"))
                || args
                    .iter()
                    .any(|a| a.starts_with("--get") || matches!(a.as_str(), "--list" | "-l"));
            (writes || (!reads && pos.len() > 1)).then_some("it changes git's config")
        }
        // Lowercased, so `-D` reads as `-d`.
        "branch" => args
            .iter()
            .any(|a| matches!(a.as_str(), "-d" | "--delete"))
            .then_some("it deletes a branch"),
        "worktree" => matches!(args.first().map(String::as_str), Some("remove" | "prune"))
            .then_some("it removes a worktree"),
        _ => None,
    }
}

/// `gh` may only read: anything else (comments, merges, releases, gists, API writes) asks.
fn gh_limit(low: &[String]) -> Option<&'static str> {
    let at = low.iter().position(|w| program(w) == "gh")?;
    let args = &low[at + 1..];
    let (group, sub) = (
        args.first().map_or("", String::as_str),
        args.get(1).map_or("", String::as_str),
    );
    if group == "pr" && matches!(sub, "merge" | "ready") {
        return Some("only you merge or mark a PR ready");
    }
    let reads = match group {
        "pr" => matches!(sub, "view" | "list" | "status" | "diff" | "checks"),
        "issue" | "release" | "repo" | "run" | "workflow" | "gist" | "label" => {
            matches!(sub, "view" | "list" | "status" | "watch")
        }
        "search" | "status" | "browse" | "help" | "--version" | "version" => true,
        "api" => !args.iter().enumerate().any(|(i, a)| {
            let method = a
                .strip_prefix("--method")
                .or_else(|| a.strip_prefix("-x"))
                .map(|m| m.trim_start_matches('='))
                .map(|m| {
                    if m.is_empty() {
                        args.get(i + 1).map_or("", String::as_str)
                    } else {
                        m
                    }
                });
            method.is_some_and(|m| m != "get")
                || matches!(a.as_str(), "-f" | "--field" | "--raw-field" | "--input")
                || a.starts_with("--field=")
                || a.starts_with("--raw-field=")
                || a.starts_with("--input=")
        }),
        _ => false,
    };
    (!reads).then_some("a gh command that writes to the code host")
}

/// An interpreter or shell given code on its command line (`node -e`, `python -c`, `sh -c`).
fn runs_inline_code(low: &[String]) -> bool {
    // A short-flag cluster such as `-lc` or `-pe` that holds `letter`.
    let short = |a: &str, letter: char| {
        a.strip_prefix('-').is_some_and(|f| {
            !f.starts_with('-') && f.chars().all(|c| c.is_ascii_alphabetic()) && f.contains(letter)
        })
    };
    low.iter().enumerate().any(|(i, w)| {
        let args = &low[i + 1..];
        let any = |f: &dyn Fn(&str) -> bool| args.iter().any(|a| f(a));
        match program(w) {
            // PowerShell reads a bare argument as a command, and takes any prefix of -Command.
            "powershell" | "pwsh" | "cmd" | "eval" | "invoke-expression" | "iex" => true,
            "node" | "nodejs" | "bun" | "deno" => any(&|a| {
                short(a, 'e')
                    || short(a, 'p')
                    || a.starts_with("--eval")
                    || a.starts_with("--print")
                    || a == "eval"
                    || a.contains("data:")
            }),
            "python" | "python3" | "py" | "pypy" => any(&|a| short(a, 'c')),
            "ruby" | "perl" | "lua" | "rscript" => any(&|a| short(a, 'e')),
            "php" => any(&|a| short(a, 'r')),
            "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "busybox" => any(&|a| short(a, 'c')),
            _ => false,
        }
    })
}

/// A shell word that names a path outside `cwd`: absolute elsewhere, `~`, or `..`.
pub(crate) fn leaves(word: &str, cwd: &Path) -> bool {
    word.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '<' | '>' | '&'))
        .split('=')
        .filter(|p| !p.is_empty() && !p.contains("://") && *p != "/dev/null")
        .any(|p| {
            p.starts_with('~')
                || p.starts_with("$HOME")
                || p.starts_with('%')
                || (looks_absolute(p) || p.split(['/', '\\']).any(|c| c == "..")) && !inside(p, cwd)
        })
}

fn looks_absolute(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with('/')
        || p.starts_with('\\')
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
}

/// `path` as this system spells it: Git Bash writes `C:/x` as `/c/x`.
pub(crate) fn native(path: &str) -> String {
    match path.as_bytes() {
        [b'/', d, b'/', ..] if cfg!(windows) && d.is_ascii_alphabetic() => {
            format!("{}:{}", *d as char, &path[2..])
        }
        _ => path.to_owned(),
    }
}

/// True when `path` (relative to `cwd`, or absolute) stays inside `cwd`.
pub fn inside(path: &str, cwd: &Path) -> bool {
    let norm = |s: &str| {
        let s = s.replace('\\', "/").to_lowercase();
        // Git Bash spells C:/x as /c/x.
        let b = s.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/' {
            format!("{}:{}", b[1] as char, &s[2..])
        } else {
            s
        }
    };
    let base = norm(&cwd.to_string_lossy());
    let base = base.trim_end_matches('/');
    let p = norm(path);
    let full = if looks_absolute(&p) {
        p
    } else {
        format!("{base}/{p}")
    };
    // Resolve `.` and `..` by hand: the path may not exist yet.
    let mut parts: Vec<&str> = Vec::new();
    for c in full.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return false;
                }
            }
            c => parts.push(c),
        }
    }
    let base_parts: Vec<&str> = base.split('/').filter(|c| !c.is_empty()).collect();
    !base_parts.is_empty() && parts.starts_with(&base_parts)
}

impl State {
    /// An open YOLO row whose code is mine.
    pub(crate) fn yolo_row(&self, row: &RowId) -> bool {
        self.row(row)
            .is_ok_and(|r| r.yolo && r.is_open() && !self.untrusted(r))
    }

    pub(crate) fn add_decision(
        &mut self,
        d: NewDecision,
        now: Timestamp,
    ) -> Result<DecisionId, EngineError> {
        let row = self.row(&d.row_id)?.clone();
        let made_by = d.made_by.unwrap_or_else(AgentId::me);
        let mut yolo = d.yolo;
        yolo.review = None;
        // In a YOLO row, every choice an agent or pabrica makes is made for me.
        yolo.on_behalf_of_user |= row.yolo && !made_by.is_me();
        if yolo.on_behalf_of_user && yolo.significance.is_none() {
            yolo.significance = Some(Significance::Medium);
        }
        let dec = Decision {
            id: DecisionId::new(),
            row_id: row.id.clone(),
            question: d.question,
            choice: d.choice,
            why: d.why,
            made_by,
            at: now,
            task_id: d.task_id,
            yolo,
        };
        let id = dec.id.clone();
        self.decisions.push(dec);
        self.save_decision(self.decisions.len() - 1);
        self.refresh_signoff(&row.id);
        Ok(id)
    }

    fn save_decision(&mut self, i: usize) {
        let d = self.decisions[i].clone();
        self.board_changed(EntityRef::Row(d.row_id.clone()));
        self.out.changes.push(Change::Decision(d));
    }

    /// My Accept or Reject on the Signoff. A reject sends the deciding task back with my note.
    pub(crate) fn review_decision(
        &mut self,
        id: &DecisionId,
        accept: bool,
        note: Option<String>,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        let i = self
            .decisions
            .iter()
            .position(|d| &d.id == id)
            .ok_or_else(|| EngineError::not_found(format!("decision {id}")))?;
        if !self.decisions[i].yolo.on_behalf_of_user {
            return Err(EngineError::new(
                ErrorCode::Rule,
                "only a decision made on your behalf in a YOLO row takes a verdict",
            ));
        }
        let note = note.filter(|n| !n.trim().is_empty());
        if !accept && note.is_none() {
            return Err(EngineError::new(
                ErrorCode::InvalidParams,
                "a reject needs a note for the agent",
            ));
        }
        let target = if accept {
            None
        } else {
            Some(self.deciding_task(&self.decisions[i]).ok_or_else(|| {
                EngineError::new(ErrorCode::Rule, "no agent task to send this back to")
            })?)
        };
        self.decisions[i].yolo.review = Some(DecisionReview {
            accepted: accept,
            note: note.clone(),
            at: now,
        });
        self.save_decision(i);
        let d = self.decisions[i].clone();
        if let Some(t) = target {
            self.send_back(&d, &t, note.unwrap_or_default(), now)?;
        }
        self.refresh_signoff(&d.row_id);
        Ok(())
    }

    /// The task whose agent made a decision, else the row's last finished writing phase.
    fn deciding_task(&self, d: &Decision) -> Option<TaskId> {
        let agent_task = |t: &&Task| t.row_id == d.row_id && role_for(t.kind) != AgentRole::Human;
        if let Some(t) = d
            .task_id
            .as_ref()
            .and_then(|id| self.task(id).ok())
            .filter(agent_task)
        {
            return Some(t.id.clone());
        }
        let mut own: Vec<&Task> = self.tasks.iter().filter(agent_task).collect();
        own.sort_by_key(|t| t.order);
        own.iter()
            .rev()
            .find(|t| writes_worktree(t.kind))
            .or_else(|| own.last())
            .map(|t| t.id.clone())
    }

    /// Reruns `target` and what follows it, and puts a new Signoff at the end.
    fn send_back(
        &mut self,
        d: &Decision,
        target: &TaskId,
        note: String,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        let red: Vec<Task> = self
            .tasks
            .iter()
            .filter(|t| {
                t.row_id == d.row_id
                    && t.kind == TaskKind::Signoff
                    && t.status == TaskStatus::Blocked
            })
            .cloned()
            .collect();
        if self.task(target)?.status == TaskStatus::Closed {
            self.move_task(target, TaskStatus::Waiting, TransitionCause::Reopen, now)?;
            self.requeue_after(target, now);
        }
        self.add_note(
            target,
            format!(
                "Sent back from Signoff. I rejected the decision \"{}\" (the choice was: {}). \
                 My note: {note}\nRework it to match my note, record the new decision, then report as usual.",
                d.question, d.choice
            ),
        );
        for old in red {
            let mut depends_on = old.depends_on.clone();
            if !depends_on.contains(target) {
                depends_on.push(target.clone());
            }
            self.add_tasks(
                vec![NewTask {
                    row_id: old.row_id.clone(),
                    kind: TaskKind::Signoff,
                    title: old.title.clone(),
                    body_md: String::new(),
                    assignee: Some(AgentId::me()),
                    depends_on,
                    after_previous: false,
                    origin: TaskOrigin::Pipeline,
                    url: None,
                    from_bot: false,
                }],
                now,
            );
            self.move_task(
                &old.id,
                TaskStatus::Closed,
                TransitionCause::Close {
                    resolution: Resolution::Superseded,
                },
                now,
            )?;
        }
        Ok(())
    }

    /// "Approve all": every decision still waiting on the Signoff is accepted.
    pub(crate) fn accept_all(&mut self, row: &RowId, now: Timestamp) {
        let waiting: Vec<usize> = (0..self.decisions.len())
            .filter(|&i| &self.decisions[i].row_id == row && self.decisions[i].awaits_signoff())
            .collect();
        for i in waiting {
            self.decisions[i].yolo.review = Some(DecisionReview {
                accepted: true,
                note: None,
                at: now,
            });
            self.save_decision(i);
        }
    }

    /// Rewrites the body of the row's open Signoff tasks from its decisions.
    pub(crate) fn refresh_signoff(&mut self, row: &RowId) {
        let open: Vec<usize> = (0..self.tasks.len())
            .filter(|&i| {
                let t = &self.tasks[i];
                &t.row_id == row && t.kind == TaskKind::Signoff && t.is_open()
            })
            .collect();
        if open.is_empty() {
            return;
        }
        let body = self.signoff_body(row);
        for i in open {
            if self.tasks[i].body_md != body {
                self.tasks[i].body_md = body.clone();
                self.save_task(i);
            }
        }
    }

    /// Every decision made on my behalf in the row, most significant first.
    pub fn signoff_decisions(&self, row: &RowId) -> Vec<&Decision> {
        let mut ds: Vec<&Decision> = self
            .decisions
            .iter()
            .filter(|d| &d.row_id == row && d.yolo.on_behalf_of_user)
            .collect();
        ds.sort_by_key(|d| d.signoff_key());
        ds
    }

    fn signoff_body(&self, row: &RowId) -> String {
        let ds = self.signoff_decisions(row);
        if ds.is_empty() {
            return NOTHING_DECIDED.into();
        }
        let waiting = ds.iter().filter(|d| d.awaits_signoff()).count();
        let mut out = format!(
            "{} decisions were made on your behalf, most significant first. {waiting} wait for you.\n",
            ds.len()
        );
        for (k, d) in ds.iter().enumerate() {
            let sig = d.yolo.significance.map_or("Unrated", Significance::label);
            out.push_str(&format!("\n### {}. {sig}: {}\n\n", k + 1, d.question));
            out.push_str(&format!("- **Choice:** {}\n", d.choice));
            let alts = if d.yolo.alternatives.is_empty() {
                "none recorded".to_owned()
            } else {
                d.yolo.alternatives.join("; ")
            };
            out.push_str(&format!("- **Alternatives:** {alts}\n"));
            out.push_str(&format!("- **Reason:** {}\n", or_dash(&d.why)));
            out.push_str(&format!(
                "- **How to reverse:** {}\n",
                or_dash(&d.yolo.how_to_reverse)
            ));
            let task = d
                .task_id
                .as_ref()
                .and_then(|t| self.task(t).ok())
                .map_or_else(String::new, |t| format!(", task \"{}\"", t.title));
            out.push_str(&format!(
                "- **Made by:** {}{task}\n",
                self.agent_name(&d.made_by)
            ));
            let verdict = match &d.yolo.review {
                None => "waiting".to_owned(),
                Some(r) if r.accepted => "accepted".to_owned(),
                Some(r) => format!("rejected: {}", r.note.as_deref().unwrap_or("")),
            };
            out.push_str(&format!("- **Your verdict:** {verdict}\n"));
        }
        out
    }

    /// Answers an agent's first question in a YOLO row for me. True when it did.
    pub(crate) fn yolo_answer(
        &mut self,
        id: &TaskId,
        question: &str,
        now: Timestamp,
    ) -> Result<bool, EngineError> {
        let task = self.task(id)?.clone();
        let applies = self.yolo_row(&task.row_id)
            && task.status == TaskStatus::InProgress
            && !task.is_assigned_to_me()
            && role_for(task.kind) != AgentRole::Human;
        if !applies || !self.yolo.nudged.insert(id.clone()) {
            return Ok(false);
        }
        // Saved, so a restart never allows a second auto-answer; deleted tasks drop out.
        let spent: Vec<&TaskId> = (self.yolo.nudged.iter())
            .filter(|t| self.task(t).is_ok())
            .collect();
        let v = serde_json::to_value(spent).unwrap_or_default();
        self.kv(crate::state::kv::YOLO_NUDGED, v);
        self.add_decision(
            NewDecision {
                row_id: task.row_id.clone(),
                question: question.trim().to_owned(),
                choice: "pabrica told the agent to decide for itself".into(),
                why: "YOLO row: pabrica answers a task's first question instead of asking you."
                    .into(),
                made_by: Some(AgentId::from("pabrica")),
                task_id: Some(id.clone()),
                yolo: OnBehalf {
                    on_behalf_of_user: true,
                    significance: Some(Significance::Medium),
                    alternatives: vec!["Stop and ask you".into()],
                    how_to_reverse: "Reject this with your answer; the task runs again with it."
                        .into(),
                    review: None,
                },
            },
            now,
        )?;
        let session = task.session.clone();
        // An agent that blocked through the API is still in its turn: answer when it ends.
        let mid_turn = session.as_ref().is_some_and(|s| {
            self.live.contains(s)
                && !self.pending_questions.contains_key(s)
                && self
                    .session(s)
                    .is_some_and(|s| s.state != SessionState::WaitingHuman)
        });
        self.move_task(
            id,
            TaskStatus::Blocked,
            TransitionCause::Block {
                reason: BlockReason::Question {
                    text: question.to_owned(),
                    questions: Vec::new(),
                },
            },
            now,
        )?;
        if let Some(s) = &session {
            self.set_session_state(s, SessionState::WaitingHuman, now);
        }
        if mid_turn {
            self.yolo.deferred.insert(id.clone());
        } else {
            self.reply(id, YOLO_ANSWER.into(), now)?;
        }
        Ok(true)
    }

    /// The turn of a task that blocked mid-turn ended: send the YOLO answer now.
    pub(crate) fn yolo_turn_ended(&mut self, id: &TaskId, now: Timestamp) {
        if self.yolo.deferred.remove(id)
            && let Err(e) = self.reply(id, YOLO_ANSWER.into(), now)
        {
            tracing::warn!("could not send the YOLO answer to {id}: {e}");
        }
    }

    /// True when pabrica may allow this permission request for me in a YOLO row.
    pub(crate) fn yolo_allows(
        &self,
        task: &Task,
        session: &SessionId,
        tool: &str,
        input: &Value,
    ) -> bool {
        self.yolo_row(&task.row_id)
            && !task.is_assigned_to_me()
            && self
                .session(session)
                .is_some_and(|s| hard_limit(tool, input, &s.cwd, &self.web_hosts).is_none())
    }

    /// Records an automatic Allow as one low decision per task and tool, listing what ran.
    pub(crate) fn record_auto_allow(
        &mut self,
        task: &Task,
        tool: &str,
        detail: &str,
        now: Timestamp,
    ) {
        const MAX_LISTED: usize = 10;
        let question = format!("Allow {tool} without asking you?");
        let item = format!("`{}`", detail.replace('`', "'"));
        let found = self.decisions.iter().position(|d| {
            d.row_id == task.row_id
                && d.task_id.as_ref() == Some(&task.id)
                && d.question == question
        });
        if let Some(i) = found {
            let d = &mut self.decisions[i];
            let listed = d.choice.matches("\n- ").count();
            if d.choice.contains(&item) || listed >= MAX_LISTED {
                if listed >= MAX_LISTED && !d.choice.ends_with("and more") {
                    d.choice.push_str("\n- and more");
                } else {
                    return;
                }
            } else {
                d.choice.push_str(&format!("\n- {item}"));
            }
            // A new verdict is needed for what was added since.
            d.yolo.review = None;
            self.save_decision(i);
            self.refresh_signoff(&task.row_id);
            return;
        }
        let made_by = task
            .assignee
            .clone()
            .unwrap_or_else(|| AgentId::from("pabrica"));
        let _ = self.add_decision(
            NewDecision {
                row_id: task.row_id.clone(),
                question,
                choice: format!("Allowed:\n- {item}"),
                why: "YOLO row: it stays inside the row's worktree and is not on the hard-limit list."
                    .into(),
                made_by: Some(made_by),
                task_id: Some(task.id.clone()),
                yolo: OnBehalf {
                    on_behalf_of_user: true,
                    significance: Some(Significance::Low),
                    alternatives: vec!["Ask you first".into()],
                    how_to_reverse: "Reject this to send the task back, or revert its commit."
                        .into(),
                    review: None,
                },
            },
            now,
        );
    }

    /// Notifications a running YOLO row keeps quiet: all but a task that now waits on me.
    pub(crate) fn yolo_quiet(&self, kind: NotificationKind, target: Option<&EntityRef>) -> bool {
        !matches!(
            kind,
            NotificationKind::AgentPermission
                | NotificationKind::AgentQuestion
                | NotificationKind::AgentFailed
                | NotificationKind::HumanReviewReady
                | NotificationKind::MergeReady
        ) && target
            .and_then(|t| self.row_of(t))
            .is_some_and(|r| self.yolo_row(&r))
    }

    /// After `row.update` flips YOLO: Human review and Signoff swap on the open tasks.
    pub(crate) fn yolo_switched(&mut self, row: &RowId) {
        let Ok(yolo) = self.row(row).map(|r| r.yolo) else {
            return;
        };
        for i in 0..self.tasks.len() {
            let t = &self.tasks[i];
            if &t.row_id != row || !t.is_open() {
                continue;
            }
            let kind = review_kind(t.kind, yolo);
            if kind == t.kind {
                continue;
            }
            let t = &mut self.tasks[i];
            if t.title == t.kind.label() {
                t.title = kind.label().to_owned();
            }
            t.kind = kind;
            if t.status == TaskStatus::Blocked {
                t.block = Some(match kind {
                    TaskKind::Signoff => BlockReason::Signoff,
                    _ => BlockReason::HumanReview,
                });
            }
            if kind == TaskKind::HumanReview {
                t.body_md.clear();
            }
            self.save_task(i);
        }
        self.refresh_signoff(row);
    }
}

fn or_dash(s: &str) -> &str {
    if s.trim().is_empty() { "-" } else { s }
}
