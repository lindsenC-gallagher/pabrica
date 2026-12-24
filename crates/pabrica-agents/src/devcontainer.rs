//! Runs agents, take-overs and shells inside a folder's dev container (`repos[].devcontainer`).
//! See `docs/specs/agents-claude.md`, "Dev containers".

use std::path::Path;

use tokio::io::AsyncWriteExt;

use crate::AgentError;

/// A running dev container, the user commands run as, and where the folder is inside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    pub id: String,
    pub user: String,
    /// The folder's path inside the container, e.g. `/workspaces/app`.
    pub workdir: String,
}

/// The host as a container sees it; Docker Desktop forwards it to the host's loopback.
pub const HOST_FROM_CONTAINER: &str = "host.docker.internal";

/// Where the client script goes inside the container.
const CLI_PATH: &str = "/usr/local/bin/pabrica";

impl Container {
    /// `docker exec` arguments that run `program args` in the container's folder with `env`.
    /// Only the names go on the command line (`-e NAME`): set the values in docker's own env (S8).
    /// `tty` for a terminal, else stdin and stdout are piped (an agent's stream-json).
    pub fn exec_args(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
        tty: bool,
    ) -> Vec<String> {
        let mut a: Vec<String> = vec!["exec".into(), "-i".into()];
        if tty {
            a.push("-t".into());
        }
        a.extend([
            "-u".into(),
            self.user.clone(),
            "-w".into(),
            self.workdir.clone(),
        ]);
        for (k, _) in env {
            a.extend(["-e".into(), k.clone()]);
        }
        a.push(self.id.clone());
        a.push(program.into());
        a.extend(args.iter().cloned());
        a
    }
}

/// The folder's dev container, started with `devcontainer up` when none runs, with the `pabrica`
/// client installed in it. Errors say what to fix: no `.devcontainer`, no Docker, no CLI.
pub async fn attach(folder: &Path) -> Result<Container, AgentError> {
    if !folder.join(".devcontainer").is_dir() {
        return Err(AgentError::Other(format!(
            "{} has no .devcontainer folder; turn off the repo's dev container setting",
            folder.display()
        )));
    }
    let (workdir, user) = configuration(folder).await?;
    let id = match find_container(folder).await? {
        Some(id) => id,
        None => {
            devcontainer(&["up", "--workspace-folder", &path_arg(folder)]).await?;
            let id = find_container(folder).await?.ok_or_else(|| {
                AgentError::Other(format!(
                    "devcontainer up ran, but no container is labelled with {}",
                    folder.display()
                ))
            })?;
            id
        }
    };
    let c = Container { id, user, workdir };
    within(LIMIT, "docker", install_cli(&c)).await??;
    Ok(c)
}

/// The folder's dev container if it runs now. It starts nothing and writes nothing in it.
pub async fn running(folder: &Path) -> Result<Option<Container>, AgentError> {
    if !folder.join(".devcontainer").is_dir() {
        return Ok(None);
    }
    let Some(id) = find_container(folder).await? else {
        return Ok(None);
    };
    let (workdir, user) = configuration(folder).await?;
    Ok(Some(Container { id, user, workdir }))
}

/// What a language server can use in a container's folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tools {
    /// `node_modules` has something in it.
    pub packages: bool,
    /// The first program found: its name and its path.
    pub program: Option<(String, String)>,
}

const FIND_TOOLS: &str = r#"[ -n "$(ls -A node_modules 2>/dev/null)" ] && echo packages
for n in "$@"; do
  p="$PWD/node_modules/.bin/$n"
  [ -x "$p" ] || p=$(command -v "$n") || continue
  printf '%s\t%s\n' "$n" "$p"; break
done; exit 0"#;

/// The first of `names` that the repo in the container has installed, or that is on its PATH.
pub async fn tools(c: &Container, names: &[&str]) -> Result<Tools, AgentError> {
    let mut args = vec!["-c".to_owned(), FIND_TOOLS.into(), "sh".into()];
    args.extend(names.iter().map(|n| (*n).to_owned()));
    let args = c.exec_args("sh", &args, &[], false);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    Ok(parse_tools(&run("docker", &args).await?))
}

fn parse_tools(out: &str) -> Tools {
    let program = out.lines().find_map(|l| l.trim_end().split_once('\t'));
    Tools {
        packages: out.lines().any(|l| l.trim_end() == "packages"),
        program: program.map(|(n, p)| (n.to_owned(), p.to_owned())),
    }
}

async fn configuration(folder: &Path) -> Result<(String, String), AgentError> {
    let config = devcontainer(&[
        "read-configuration",
        "--workspace-folder",
        &path_arg(folder),
    ])
    .await?;
    parse_configuration(&config).ok_or_else(|| {
        AgentError::Other(format!(
            "could not read the dev container config of {}",
            folder.display()
        ))
    })
}

/// The workspace folder inside the container and the user to run as, from `devcontainer read-configuration`.
pub fn parse_configuration(json: &str) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let s = |p: &str| {
        v.pointer(p)
            .and_then(|x| x.as_str())
            .filter(|x| !x.is_empty())
            .map(str::to_owned)
    };
    let workdir =
        s("/workspace/workspaceFolder").or_else(|| s("/configuration/workspaceFolder"))?;
    let user = s("/configuration/remoteUser")
        .or_else(|| s("/configuration/containerUser"))
        .unwrap_or_else(|| "root".into());
    Some((workdir, user))
}

pub use pabrica_core::same_folder;

/// Stops (never removes) a container: `docker stop`. The next `attach` starts it again.
pub async fn stop(id: &str) -> Result<(), AgentError> {
    run("docker", &["stop", id]).await.map(drop)
}

/// Whether any Claude Code runs in the container, pabrica's or one started elsewhere.
pub async fn claude_inside(id: &str) -> Result<bool, AgentError> {
    Ok(has_claude(
        &run("docker", &["top", id, "-eo", "pid,args"]).await?,
    ))
}

/// Claude Code is a program called `claude`, or Node running its package.
fn has_claude(top: &str) -> bool {
    top.lines().skip(1).any(|l| {
        let mut words = l.split_whitespace().skip(1);
        let program = words.next().unwrap_or_default();
        program.rsplit('/').next() == Some("claude")
            || words.next().is_some_and(|w| w.contains("/claude-code/"))
    })
}

/// The id of the folder's dev container if it runs now.
pub async fn find_container(folder: &Path) -> Result<Option<String>, AgentError> {
    let out = run(
        "docker",
        &[
            "ps",
            "--filter",
            "label=devcontainer.local_folder",
            "--format",
            "{{.ID}}\t{{.Label \"devcontainer.local_folder\"}}",
        ],
    )
    .await?;
    Ok(out
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .find(|(_, label)| same_folder(label, folder))
        .map(|(id, _)| id.to_owned()))
}

/// Writes the `pabrica` client into the container, as root, every time: it follows the app's docs.
async fn install_cli(c: &Container) -> Result<(), AgentError> {
    let mut child = no_window(tokio::process::Command::new("docker"))
        .args(["exec", "-i", "-u", "root", &c.id, "sh", "-c"])
        .arg(format!("cat > {CLI_PATH} && chmod 755 {CLI_PATH}"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(cli_script().as_bytes()).await?;
    }
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        return Err(AgentError::Other(format!(
            "could not install pabrica in container {}: {}",
            c.id,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

/// The `pabrica api` client for a container: same arguments and output as the real one, over TCP
/// to `PABRICA_API_TCP`. `docs`, `help` and `--list` are answered from text baked in here.
pub fn cli_script() -> String {
    let list: String = pabrica_core::Command::METHODS
        .iter()
        .map(|m| {
            let rw = if m.writes { "write" } else { "read " };
            format!("{:<24} {rw}  {}\n", m.name, m.help)
        })
        .collect();
    CLI_SCRIPT
        .replace("@DOCS@", include_str!("../../../docs/api.md").trim_end())
        .replace("@LIST@", list.trim_end())
}

const CLI_SCRIPT: &str = r#####"#!/usr/bin/env bash
# pabrica's API client for agents in a dev container, written by pabrica at each launch.
docs() { cat <<'PABRICA_EOF'
@DOCS@
PABRICA_EOF
}
list() { cat <<'PABRICA_EOF'
@LIST@
PABRICA_EOF
}
usage='usage: pabrica api <method> [json|-] [--pretty]'
[ "$1" = api ] || { echo "$usage" >&2; exit 1; }
shift
pretty=; rest=()
for a in "$@"; do case "$a" in --pretty) pretty=1 ;; *) rest+=("$a") ;; esac; done
method=${rest[0]}; params=${rest[1]}
case "$method" in
  "") echo "$usage" >&2; exit 1 ;;
  --list) list; exit 0 ;;
  docs) docs; exit 0 ;;
  help)
    [ -z "$params" ] && { echo "$usage"; exit 0; }
    out=$(docs | awk -v h="#### \`$params\`" 'f && (/^#### / || /^### / || /^<!--/) {exit} $0 == h {f = 1} f')
    [ -n "$out" ] && { printf '%s\n' "$out"; exit 0; }
    echo 'unknown method; see `pabrica api --list`' >&2; exit 1 ;;
  subscribe) echo "subscribe does not work in a dev container" >&2; exit 1 ;;
esac
[ "$params" = - ] && params=$(cat)
# One request per line: JSON allows any whitespace between tokens.
params=${params//$'\r'/ }; params=${params//$'\n'/ }
[ -n "${params//[[:space:]]/}" ] || params=null
addr=${PABRICA_API_TCP:?PABRICA_API_TCP is not set: this shell is not a pabrica session}
exec 3<>"/dev/tcp/${addr%:*}/${addr##*:}" 2>/dev/null || { echo "pabrica is not reachable at $addr" >&2; exit 2; }
esc() { local s=${1//\\/\\\\}; printf '%s' "${s//\"/\\\"}"; }
printf '{"id":1,"method":"%s","params":%s,"session":"%s","token":"%s"}\n' \
  "$(esc "$method")" "$params" "$(esc "${PABRICA_SESSION_ID:-}")" "$(esc "${PABRICA_SESSION_TOKEN:-}")" >&3
IFS= read -r line <&3 || { echo "pabrica closed the connection" >&2; exit 2; }
if command -v jq >/dev/null; then
  if [ -n "$pretty" ]; then printf '%s\n' "$line" | jq 'del(.id)'; else printf '%s\n' "$line" | jq -c 'del(.id)'; fi
else
  printf '%s\n' "$line"
fi
case "$line" in *'"ok":true'*) exit 0 ;; *) exit 1 ;; esac
"#####;

/// `devcontainer` is a `.cmd` on Windows, which `Command` runs only by its full name.
async fn devcontainer(args: &[&str]) -> Result<String, AgentError> {
    let exe = which::which("devcontainer")
        .or_else(|e| npm_global("devcontainer.cmd").ok_or(e))
        .map_err(|e| {
            AgentError::NotFound(format!(
                "devcontainer CLI ({e}); install it with `npm i -g @devcontainers/cli`"
            ))
        })?;
    run(&exe.to_string_lossy(), args).await
}

/// The longest `docker` and `devcontainer` may take.
const LIMIT: std::time::Duration = std::time::Duration::from_secs(3 * 60);
/// `devcontainer up` may build an image first.
const UP_LIMIT: std::time::Duration = std::time::Duration::from_secs(45 * 60);

fn run_limit(args: &[&str]) -> std::time::Duration {
    match args.first() {
        Some(&"up") => UP_LIMIT,
        _ => LIMIT,
    }
}

async fn within<T>(
    limit: std::time::Duration,
    program: &str,
    run: impl Future<Output = T>,
) -> Result<T, AgentError> {
    let late = |_| {
        let secs = limit.as_secs();
        AgentError::Other(format!("{program} was stopped after {secs} seconds"))
    };
    tokio::time::timeout(limit, run).await.map_err(late)
}

async fn run(program: &str, args: &[&str]) -> Result<String, AgentError> {
    let run = no_window(tokio::process::Command::new(program))
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = within(run_limit(args), program, run)
        .await?
        .map_err(|e| AgentError::Other(format!("{program}: {e}")))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let last = err
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim();
        return Err(AgentError::Other(format!(
            "{program} {} failed: {last}",
            args.join(" ")
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn path_arg(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// No console window per call: the app runs without one of its own.
fn no_window(cmd: tokio::process::Command) -> tokio::process::Command {
    #[cfg(windows)]
    let cmd = {
        let mut cmd = cmd;
        cmd.creation_flags(0x0800_0000);
        cmd
    };
    cmd
}

/// npm's global bin folder on Windows, for an app started with a PATH that lacks it.
fn npm_global(file: &str) -> Option<std::path::PathBuf> {
    let p = std::path::Path::new(&std::env::var_os("APPDATA")?)
        .join("npm")
        .join(file);
    p.is_file().then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_gives_the_folder_inside_and_the_user() {
        let json = r#"{"configuration":{"workspaceFolder":"/workspaces/x","remoteUser":"dev"},
                       "workspace":{"workspaceFolder":"/workspaces/app"}}"#;
        assert_eq!(
            parse_configuration(json),
            Some(("/workspaces/app".into(), "dev".into()))
        );
        let bare = r#"{"configuration":{"workspaceFolder":"/w"}}"#;
        assert_eq!(
            parse_configuration(bare),
            Some(("/w".into(), "root".into()))
        );
        assert_eq!(parse_configuration(r#"{"configuration":{}}"#), None);
    }

    #[test]
    fn the_look_for_a_language_server_gives_its_path_and_the_packages() {
        let out = "packages\ntsgo\t/w/node_modules/.bin/tsgo\n";
        let want = Tools {
            packages: true,
            program: Some(("tsgo".into(), "/w/node_modules/.bin/tsgo".into())),
        };
        assert_eq!(parse_tools(out), want);
        assert_eq!(parse_tools(""), Tools::default());
    }

    #[test]
    fn a_container_label_matches_its_folder_whatever_the_case_or_slashes() {
        assert!(same_folder(
            r"c:\Dev\cc-workspaces\2",
            Path::new(r"C:\Dev\cc-workspaces\2")
        ));
        assert!(same_folder("C:/Dev/app/", Path::new(r"C:\Dev\app")));
        assert!(!same_folder(
            r"c:\Dev\cc-workspaces\2",
            Path::new(r"C:\Dev\cc-workspaces\3")
        ));
    }

    #[test]
    fn a_claude_from_anywhere_is_seen_and_a_file_named_after_it_is_not() {
        let top = |l: &str| has_claude(&format!("PID                 COMMAND\n{l}\n"));
        assert!(top("1924                claude -n seed cred types"));
        assert!(top(
            "7   /home/dev/.vscode-server/extensions/anthropic.claude-code-2/bin/claude --x"
        ));
        assert!(top(
            "8   node /usr/lib/node_modules/@anthropic-ai/claude-code/cli.js -p"
        ));
        assert!(!top("9   tail -f /home/dev/.claude/log"));
        assert!(!top("10  nvim claude"));
        assert!(!top("11  bash"));
        assert!(!has_claude("PID COMMAND\n"));
    }

    #[test]
    fn exec_runs_the_program_in_the_folder_as_the_user_with_the_env() {
        let c = Container {
            id: "abc".into(),
            user: "dev".into(),
            workdir: "/workspaces/app".into(),
        };
        let env = [("PABRICA_TASK_ID".to_owned(), "t1".to_owned())];
        let a = c.exec_args("claude", &["-p".into()], &env, false);
        assert_eq!(
            a,
            [
                "exec",
                "-i",
                "-u",
                "dev",
                "-w",
                "/workspaces/app",
                "-e",
                "PABRICA_TASK_ID",
                "abc",
                "claude",
                "-p"
            ]
        );
        assert!(
            c.exec_args("bash", &[], &[], true)
                .contains(&"-t".to_owned())
        );
    }

    #[test]
    fn secrets_stay_off_the_docker_command_line() {
        let c = Container {
            id: "abc".into(),
            user: "dev".into(),
            workdir: "/w".into(),
        };
        let env = [
            ("PABRICA_SESSION_TOKEN".to_owned(), "tok-123".to_owned()),
            (
                "PABRICA_VERIFY_SECRET_ADMIN".to_owned(),
                "hunter2".to_owned(),
            ),
        ];
        let pty = crate::PtySpec {
            program: "bash".into(),
            args: vec![],
            cwd: "/w".into(),
            size: pabrica_core::PtySize { rows: 24, cols: 80 },
            env: env.to_vec(),
        }
        .in_container(&c, "bash");
        for args in [c.exec_args("claude", &[], &env, false), pty.args] {
            assert!(
                args.iter()
                    .all(|a| !a.contains("tok-123") && !a.contains("hunter2"))
            );
            assert!(args.contains(&"PABRICA_SESSION_TOKEN".to_owned()));
        }
        // The values reach docker through its own env, which `-e NAME` passes on.
        assert_eq!(pty.env, env);
        assert_eq!(
            pty.program,
            crate::pty::DOCKER,
            "never the extensionless script on Windows"
        );
    }

    #[test]
    fn the_container_client_carries_the_docs_and_every_method() {
        let s = cli_script();
        assert!(!s.contains("@DOCS@") && !s.contains("@LIST@"));
        assert!(s.contains("task.complete"));
        // The docs must not end the heredoc early.
        assert_eq!(s.lines().filter(|l| *l == "PABRICA_EOF").count(), 2);
    }
}
