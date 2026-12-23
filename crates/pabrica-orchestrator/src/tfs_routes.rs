//! What a chat may do with TFS or Azure DevOps beside `workitem.change`: read, and nothing else.
//! A write that cannot show me its plan first is refused, with the route that can.

use std::path::{Path, PathBuf};

use pabrica_config::Config;
use serde_json::Value;

/// What the chat is told, so it takes the route with the plan.
pub(crate) const USE_PLAN: &str = "pabrica does not run this from a chat, because the person must see \
the whole plan before anything changes in TFS or Azure DevOps. Put every field change and comment in \
one `pabrica api workitem.change` call, and read work items with `pabrica api workitem.get`. Do not \
try another way. New items, links and pull requests in Azure DevOps are for the person to do.";

/// Every shell command and Azure DevOps tool of a chat asks pabrica, also one my own Claude
/// settings, a skill or a hook allows: Claude Code puts an ask rule above those.
pub(crate) const ASK_FIRST: [&str; 6] = [
    "Bash",
    "PowerShell",
    "Monitor",
    "mcp__*devops*",
    "mcp__*tfs*",
    "mcp__*ado*",
];

/// How a permission request of a chat is answered.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Ruling {
    /// By a card, or the chat's own settings.
    #[default]
    Usual,
    Allow,
    Refuse(&'static str),
}

/// The host of each Azure DevOps account, in lower case.
pub(crate) fn hosts(config: &Config) -> Vec<String> {
    let of = |url: &str| {
        let rest = url.split_once("://").map_or(url, |(_, r)| r);
        let host = rest.split(['/', ':']).next().unwrap_or_default();
        host.trim().to_lowercase()
    };
    let all = config.integrations.ado.iter().map(|a| of(&a.base_url));
    all.filter(|h| !h.is_empty()).collect()
}

/// Rules on a request that is not a plain `pabrica api` call.
pub(crate) fn rule(tool: &str, input: &Value, cwd: &Path, hosts: &[String]) -> Ruling {
    if let Some((server, action)) = tool.strip_prefix("mcp__").and_then(|t| t.split_once("__")) {
        return match (is_ado(server), reads(action)) {
            (false, _) => Ruling::Usual,
            (true, true) => Ruling::Allow,
            (true, false) => Ruling::Refuse(USE_PLAN),
        };
    }
    let Some(command) = input.get("command").and_then(Value::as_str) else {
        return Ruling::Usual;
    };
    if tool == "Bash"
        && crate::shell::is_read_only_in(command, cwd)
        && !crate::shell::starts_repo_programs(command, cwd)
    {
        return Ruling::Allow;
    }
    match names_tfs(command, hosts) || scripts(command, cwd).iter().any(|t| names_tfs(t, hosts)) {
        true => Ruling::Refuse(USE_PLAN),
        false => Ruling::Usual,
    }
}

fn is_ado(server: &str) -> bool {
    let s = server.to_lowercase();
    s.contains("devops") || s.contains("tfs") || s.split(['-', '_']).any(|p| p == "ado")
}

/// A tool of the Azure DevOps server that only reads. One not known here counts as a write.
fn reads(action: &str) -> bool {
    const READS: [&str; 4] = ["get", "list", "query", "search"];
    const WRITES: [&str; 14] = [
        "write", "update", "add", "create", "delete", "remove", "link", "unlink", "set", "run",
        "queue", "assign", "vote", "upload",
    ];
    // Each of these has a `_write` twin.
    const TWINS: [&str; 4] = [
        "wit_work_item",
        "wit_work_item_comment",
        "repo_pull_request",
        "repo_pull_request_thread",
    ];
    let action = action.to_lowercase();
    let any = |list: &[&str]| action.split(['_', '-']).any(|w| list.contains(&w));
    TWINS.contains(&action.as_str()) || (any(&READS) && !any(&WRITES))
}

/// Whether `text` names the host or a tool of TFS or Azure DevOps.
pub(crate) fn names_tfs(text: &str, hosts: &[String]) -> bool {
    // A shell drops these, so `dev.az""ure.com` is the same host.
    let flat: String = text
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, '"' | '\'' | '\\' | '^' | '`'))
        .collect();
    let known = ["_apis/", "dev.azure.com", "visualstudio.com", "tfs.ps1"];
    let host = |h: &String| match h.contains('.') {
        true => flat.contains(h.as_str()),
        // A short name such as `tfs` is a word of its own too.
        false => flat.contains(&format!("//{h}")),
    };
    known.iter().any(|k| flat.contains(k)) || hosts.iter().any(host) || az_devops(&flat)
}

fn az_devops(flat: &str) -> bool {
    const GROUPS: [&str; 5] = ["boards", "devops", "repos", "pipelines", "rest"];
    let ends = |c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '/');
    let words: Vec<&str> = flat.split(ends).filter(|w| !w.is_empty()).collect();
    words.iter().enumerate().any(|(i, w)| {
        let az = *w == "az" || w.ends_with("az.cmd") || w.ends_with("az.exe");
        az && words[i + 1..].iter().take(8).any(|w| GROUPS.contains(w))
    })
}

/// The text of each script file `command` names.
fn scripts(command: &str, cwd: &Path) -> Vec<String> {
    const KINDS: [&str; 12] = [
        "ps1", "psm1", "sh", "bash", "bat", "cmd", "py", "js", "mjs", "cjs", "ts", "rb",
    ];
    const MAX: u64 = 1024 * 1024;
    let home = std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let home = home.unwrap_or_default();
    let ends = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ';' | '&' | '|' | '(' | ')');
    let words: Vec<String> = command
        .split(ends)
        .filter(|w| !w.is_empty())
        .map(|w| {
            let w = w.replace("$HOME", &home).replace("$env:USERPROFILE", &home);
            let w = match w.strip_prefix("~/") {
                Some(rest) => format!("{home}/{rest}"),
                None => w,
            };
            crate::yolo::native(&w)
        })
        .collect();
    let mut dirs: Vec<PathBuf> = vec![cwd.to_owned()];
    for pair in words.windows(2) {
        if ["cd", "pushd", "set-location"].contains(&pair[0].to_lowercase().as_str()) {
            dirs.push(cwd.join(&pair[1]));
        }
    }
    let script = |w: &&String| {
        let kind = Path::new(w.as_str()).extension().and_then(|e| e.to_str());
        kind.is_some_and(|k| KINDS.contains(&k.to_lowercase().as_str()))
    };
    let files = words.iter().filter(script);
    files
        .flat_map(|w| dirs.iter().map(move |d| d.join(w)))
        .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX))
        .filter_map(|p| std::fs::read(p).ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn of(tool: &str, command: &str, cwd: &Path) -> Ruling {
        let hosts = ["tfs.example.com".to_owned(), "tfs".to_owned()];
        rule(tool, &json!({ "command": command }), cwd, &hosts)
    }

    #[test]
    fn the_azure_devops_tools_only_read_from_a_chat() {
        let d = tempfile::tempdir().unwrap();
        let mcp = |t: &str| of(&format!("mcp__{t}"), "", d.path());
        for t in [
            "azure-devops-onprem__wit_work_item",
            "azure-devops-onprem__wit_get_work_item",
            "azure-devops-onprem__wit_query_by_wiql",
            "azure-devops-onprem__work_list_iterations",
        ] {
            assert_eq!(mcp(t), Ruling::Allow, "{t}");
        }
        for t in [
            "azure-devops-onprem__wit_update_work_item",
            "azure-devops-onprem__wit_add_work_item_comment",
            "azure-devops-onprem__wit_work_item_write",
            "azure-devops-onprem__wit_work_item_comment_write",
            "azure-devops-onprem__wit_get_and_update",
            "azure-devops-onprem__something_new",
            "tfs__wit_create_work_item",
            "my_ado__wit_create_work_item",
        ] {
            assert_eq!(mcp(t), Ruling::Refuse(USE_PLAN), "{t}");
        }
        assert_eq!(mcp("github-rw__create_pull_request"), Ruling::Usual);
        assert_eq!(mcp("shadow__update"), Ruling::Usual);
    }

    #[test]
    fn a_shell_command_that_names_tfs_is_refused() {
        let d = tempfile::tempdir().unwrap();
        for (tool, c) in [
            ("Bash", "curl -X PATCH https://tfs.example.com/x/12"),
            ("Bash", "curl -X PATCH https://tfs.exa\"\"mple.com/x/12"),
            ("Bash", "curl http://tfs:8080/tfs/x"),
            (
                "PowerShell",
                "Invoke-RestMethod $u/_apis/wit/workitems/1 -Method Patch",
            ),
            ("Bash", "az boards work-item update --id 1 --state Active"),
            (
                "PowerShell",
                "& 'C:\\cli\\az.cmd' --output json boards query",
            ),
            ("Bash", "pwsh -File .claude/scripts/tfs.ps1 comment 1 hi"),
            ("Monitor", "curl https://dev.azure.com/o"),
        ] {
            assert_eq!(of(tool, c, d.path()), Ruling::Refuse(USE_PLAN), "{c}");
        }
        assert_eq!(of("Bash", "npm test", d.path()), Ruling::Usual);
        assert_eq!(of("Bash", "az account show", d.path()), Ruling::Usual);
        assert_eq!(of("Bash", "ls", d.path()), Ruling::Allow);
        assert_eq!(of("PowerShell", "ls", d.path()), Ruling::Usual);
    }

    #[test]
    fn a_script_file_that_names_tfs_is_refused() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("in")).unwrap();
        std::fs::write(d.path().join("in/go.py"), "url = 'https://dev.azure.com/o'").unwrap();
        std::fs::write(d.path().join("ok.py"), "print(1)").unwrap();
        for c in [
            "python in/go.py",
            "cd in && python go.py",
            "python './in/go.py'",
        ] {
            assert_eq!(of("Bash", c, d.path()), Ruling::Refuse(USE_PLAN), "{c}");
        }
        assert_eq!(of("Bash", "python ok.py", d.path()), Ruling::Usual);
    }
}
