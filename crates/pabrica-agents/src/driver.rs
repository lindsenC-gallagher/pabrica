//! Spawns `claude` in stream-json mode and drives one session. Owned by stream S6.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use pabrica_core::{ModelUsage, ProcessGroup, SessionId};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::session::run_session;

/// `path` with `exe_dir` in front, so an agent's `pabrica api` finds this binary.
pub fn path_with_exe_dir(
    path: Option<&std::ffi::OsStr>,
    exe_dir: &std::path::Path,
) -> std::ffi::OsString {
    let rest = path.map(|p| std::env::split_paths(p).collect::<Vec<_>>());
    let all = std::iter::once(exe_dir.to_path_buf()).chain(rest.into_iter().flatten());
    std::env::join_paths(all).unwrap_or_else(|_| exe_dir.as_os_str().to_owned())
}

/// PATH for a child process: the fast `pabrica api` client, this pabrica's folder, then the
/// inherited PATH.
pub fn child_path() -> Option<std::ffi::OsString> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let path = std::env::var_os("PATH");
    let path = path_with_exe_dir(path.as_deref(), dir);
    Some(match fast_cli_dir(dir) {
        Some(cli) => path_with_exe_dir(Some(&path), &cli),
        None => path,
    })
}

/// `<exe dir>/cli` with the small `pabrica-cli` copied in as `pabrica`, so an agent's
/// `pabrica api` skips loading the whole app (about half a second each). Refreshed after a
/// build; `None` when the build has no `pabrica-cli`.
pub fn fast_cli_dir(exe_dir: &std::path::Path) -> Option<PathBuf> {
    let exe = |name: &str| format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let modified = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let src = exe_dir.join(exe("pabrica-cli"));
    let cli = exe_dir.join("cli");
    let dst = cli.join(exe("pabrica"));
    let built = modified(&src)?;
    if modified(&dst).is_none_or(|d| d < built) {
        // A copy in use fails; the old one still answers until the next spawn.
        let _ = std::fs::create_dir_all(&cli);
        let _ = std::fs::copy(&src, &dst);
    }
    dst.exists().then_some(cli)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionMode {
    /// The CLI's own default: no flag is passed.
    #[default]
    Default,
    AcceptEdits,
    Plan,
    BypassPermissions,
}

impl PermissionMode {
    /// The `--permission-mode` value, or None to leave the CLI default.
    pub fn cli_value(self) -> Option<&'static str> {
        match self {
            PermissionMode::Default => None,
            PermissionMode::AcceptEdits => Some("acceptEdits"),
            PermissionMode::Plan => Some("plan"),
            PermissionMode::BypassPermissions => Some("bypassPermissions"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionSpec {
    pub session: SessionId,
    /// A stored Claude session id to `--resume`.
    pub resume: Option<String>,
    pub cwd: PathBuf,
    /// A CLI model alias such as `opus` or `fable`, or a full model name.
    pub model: String,
    /// `--effort` (low to max); `None` leaves Claude's default.
    pub effort: Option<String>,
    /// The first user turn. Empty sends nothing until the caller does.
    pub prompt: String,
    pub system_append: String,
    pub permission_mode: PermissionMode,
    /// Code from someone else (a PR I review): read-only tools, no repo settings, hooks or MCP.
    pub untrusted: bool,
    /// An untrusted session's one-skill plugin (see `build_skill_plugin`), loaded with the Skill tool.
    pub skill_plugin: Option<PathBuf>,
    /// Permission rules passed as `--allowedTools`; ignored for untrusted sessions.
    pub allowed_tools: Vec<String>,
    /// Tools that always send a permission request, above any rule, skill or hook that allows them.
    pub ask_first: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Run `claude` inside this dev container instead of on the host.
    pub container: Option<crate::devcontainer::Container>,
}

/// The `pabrica api` methods a task agent calls without asking: reporting and reading its row.
pub const TASK_AGENT_METHODS: [&str; 10] = [
    "task.complete",
    "task.block",
    "decision.add",
    "artifact.add",
    "docs",
    "help",
    "row.get",
    "task.get",
    "artifact.list",
    "decision.list",
];

/// `--allowedTools` rules for [`TASK_AGENT_METHODS`].
pub fn task_agent_tools() -> Vec<String> {
    TASK_AGENT_METHODS
        .iter()
        .flat_map(|m| {
            [
                format!("Bash(pabrica api {m})"),
                format!("Bash(pabrica api {m} *)"),
            ]
        })
        .collect()
}

pub struct SessionHandle {
    pub events: flume::Receiver<AgentEvent>,
    /// Send a user turn, answer a permission request, interrupt, or stop.
    pub control: flume::Sender<AgentControl>,
    /// The `claude` process id, so the API server can tell its descendants apart. `None` in fakes.
    pub pid: Option<u32>,
    /// The job object or process group the process and all it starts run in. `None` in fakes.
    pub group: Option<Arc<dyn ProcessGroup>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    /// Always the first event that carries data. Save the id at once.
    Started {
        claude_session_id: String,
    },
    AssistantText(String),
    ToolUse {
        name: String,
        summary: String,
    },
    /// The session pauses until `AgentControl::PermissionReply`.
    PermissionRequest {
        request_id: String,
        tool: String,
        input: serde_json::Value,
    },
    /// Claude used its ask-the-user tool. The session pauses until `AgentControl::Answer`.
    Question {
        request_id: String,
        text: String,
        input: serde_json::Value,
    },
    Usage {
        context_tokens: u64,
        context_limit: u64,
        cost_usd: f64,
    },
    /// A turn ended. If the agent did not report through the API, the engine asks the human (D9).
    TurnEnded {
        is_error: bool,
        last_text: String,
    },
    Exited {
        code: Option<i32>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum AgentControl {
    UserMessage(String),
    PermissionReply {
        request_id: String,
        allow: bool,
        note: Option<String>,
    },
    /// Answers a `Question`.
    Answer {
        request_id: String,
        text: String,
    },
    /// Stops the current turn; the process stays up for the next message.
    Interrupt,
    /// Ends the process.
    Stop,
    /// Ends the process once its turn is over, so the turn's usage is still reported.
    Finish,
}

impl AgentControl {
    /// Stop or Finish: the engine lets go of the session either way.
    pub fn ends_session(&self) -> bool {
        matches!(self, AgentControl::Stop | AgentControl::Finish)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("claude was not found: {0}")]
    NotFound(String),
    #[error("could not start claude: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

#[async_trait]
pub trait AgentDriver: Send + Sync {
    async fn start(&self, spec: SessionSpec) -> Result<SessionHandle, AgentError>;
}

/// The command line for one session.
#[derive(Clone, Debug, PartialEq)]
pub struct LaunchSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// The session it runs for; its process is registered for the API server before it runs.
    pub session: Option<SessionId>,
}

/// A started process with piped stdio.
pub struct ProcessIo {
    pub stdin: Box<dyn AsyncWrite + Send + Unpin>,
    pub stdout: Box<dyn AsyncRead + Send + Unpin>,
    pub child: Box<dyn ChildProcess>,
}

#[async_trait]
pub trait ChildProcess: Send {
    async fn wait(&mut self) -> std::io::Result<Option<i32>>;
    fn start_kill(&mut self) -> std::io::Result<()>;
    /// The OS process id, when there is a real process.
    fn id(&self) -> Option<u32> {
        None
    }
    /// The group the process was started in (see [`crate::contain`]).
    fn group(&self) -> Option<Arc<dyn ProcessGroup>> {
        None
    }
}

/// Starts processes. Tests swap in a fake that never runs `claude`.
pub trait Launcher: Send + Sync {
    fn launch(&self, spec: &LaunchSpec) -> Result<ProcessIo, AgentError>;
}

/// Spawns real processes with tokio.
#[derive(Clone, Copy, Debug, Default)]
pub struct TokioLauncher;

impl Launcher for TokioLauncher {
    fn launch(&self, spec: &LaunchSpec) -> Result<ProcessIo, AgentError> {
        use std::process::Stdio;
        use tokio::io::AsyncBufReadExt;

        let mut cmd = tokio::process::Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .envs(child_path().map(|p| ("PATH", p)))
            .envs(spec.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        crate::contain::prepare_contained(cmd.as_std_mut());
        let mut child = cmd.spawn()?;
        let group = match child
            .id()
            .map(|pid| start_contained(pid, spec.session.as_ref()))
        {
            None => None,
            Some(Ok(g)) => g,
            Some(Err(e)) => {
                let _ = child.start_kill();
                return Err(AgentError::Spawn(e));
            }
        };
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(AgentError::Other("claude stdio was not piped".into()));
        };
        tokio::spawn(async move {
            let mut lines = tokio::io::BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(target: "claude_stderr", "{line}");
            }
        });
        Ok(ProcessIo {
            stdin: Box::new(stdin),
            stdout: Box::new(stdout),
            child: Box::new(TokioChild(child, group)),
        })
    }
}

/// Contains process `pid`, registers it for the API server, then lets it run, so nothing it starts
/// can call `pabrica api` before the server knows it (review 3, finding 9).
fn start_contained(
    pid: u32,
    session: Option<&SessionId>,
) -> std::io::Result<Option<Arc<dyn ProcessGroup>>> {
    let group = crate::contain::contain(pid)?;
    let procs = pabrica_core::AgentProcesses::shared();
    if let Some(s) = session {
        procs.insert_in(s.clone(), pid, group.clone());
    }
    crate::contain::resume(pid).inspect_err(|_| {
        if let Some(s) = session {
            procs.remove_process(s, pid);
        }
    })?;
    Ok(group)
}

/// The process and its group; dropping the last group handle ends what the session left running.
struct TokioChild(tokio::process::Child, Option<Arc<dyn ProcessGroup>>);

#[async_trait]
impl ChildProcess for TokioChild {
    async fn wait(&mut self) -> std::io::Result<Option<i32>> {
        Ok(self.0.wait().await?.code())
    }

    fn start_kill(&mut self) -> std::io::Result<()> {
        self.0.start_kill()
    }

    fn id(&self) -> Option<u32> {
        self.0.id()
    }

    fn group(&self) -> Option<Arc<dyn ProcessGroup>> {
        self.1.clone()
    }
}

/// What each model used in one turn of a session, from its result message.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnUsage {
    pub session: SessionId,
    pub models: Vec<ModelUsage>,
}

/// Where [`ClaudeDriver`] sends [`TurnUsage`]. A side channel, so `AgentEvent` stays as is.
pub type UsageSink = flume::Sender<TurnUsage>;

/// Where [`ClaudeDriver`] sends each `rate_limit_event`; only the reported windows are set.
pub type LimitSink = flume::Sender<pabrica_core::ClaudeLimits>;

/// Runs Claude Code sessions through the `claude` CLI.
#[derive(Clone)]
pub struct ClaudeDriver {
    program: PathBuf,
    launcher: Arc<dyn Launcher>,
    usage: Option<UsageSink>,
    limits: Option<LimitSink>,
    baselines: Option<Arc<dyn crate::stream::UsageBaselines>>,
}

impl ClaudeDriver {
    /// Uses `program` if given (config `agents.claude_path`), else `claude` on PATH.
    pub fn locate(program: Option<PathBuf>) -> Result<Self, AgentError> {
        let program = match program {
            Some(p) => p,
            None => which::which("claude").map_err(|e| AgentError::NotFound(e.to_string()))?,
        };
        Ok(Self::with_launcher(program, Arc::new(TokioLauncher)))
    }

    pub fn with_launcher(program: PathBuf, launcher: Arc<dyn Launcher>) -> Self {
        Self {
            program,
            launcher,
            usage: None,
            limits: None,
            baselines: None,
        }
    }

    /// Sends every rate-limit report to `sink`, for the usage banner.
    pub fn with_limit_sink(mut self, sink: LimitSink) -> Self {
        self.limits = Some(sink);
        self
    }

    /// Sends every turn's usage to `sink` (DECISIONS U3).
    pub fn with_usage_sink(mut self, sink: UsageSink) -> Self {
        self.usage = Some(sink);
        self
    }

    /// Keeps each Claude session's usage totals in `baselines`, so a resume after a restart counts only new usage.
    pub fn with_baselines(mut self, baselines: Arc<dyn crate::stream::UsageBaselines>) -> Self {
        self.baselines = Some(baselines);
        self
    }

    pub fn launch_spec(&self, spec: &SessionSpec) -> LaunchSpec {
        let (program, args, env) = match &spec.container {
            // The env goes into the container by name; `claude` there is the container's own.
            Some(c) => (
                PathBuf::from(crate::pty::DOCKER),
                c.exec_args("claude", &claude_args(spec), &spec.env, false),
                spec.env.clone(),
            ),
            None => (self.program.clone(), claude_args(spec), spec.env.clone()),
        };
        LaunchSpec {
            program,
            args,
            cwd: spec.cwd.clone(),
            env,
            session: Some(spec.session.clone()),
        }
    }
}

#[async_trait]
impl AgentDriver for ClaudeDriver {
    async fn start(&self, spec: SessionSpec) -> Result<SessionHandle, AgentError> {
        let io = self.launcher.launch(&self.launch_spec(&spec))?;
        let (pid, group) = (io.child.id(), io.child.group());
        let (ev_tx, events) = flume::unbounded();
        let (control, ctl_rx) = flume::unbounded();
        let usage = self.usage.clone().map(|s| (spec.session.clone(), s));
        let state = crate::stream::StreamState::with_baselines(self.baselines.clone());
        let sinks = crate::session::Sinks {
            usage,
            limits: self.limits.clone(),
        };
        tokio::spawn(run_session(io, spec.prompt, ev_tx, ctl_rx, sinks, state));
        Ok(SessionHandle {
            events,
            control,
            pid,
            group,
        })
    }
}

/// Flags for a session in someone else's code: no repo `.claude/`, CLAUDE.md, hooks or MCP
/// servers, and only read tools plus Bash, whose every call comes to pabrica to decide.
pub const UNTRUSTED_ARGS: [&str; 5] = [
    "--restricted",
    "--safe-mode",
    "--strict-mcp-config",
    "--tools",
    "Read,Grep,Glob,Bash",
];

/// The CLI arguments for a session. The prompt goes over stdin, not argv.
pub fn claude_args(spec: &SessionSpec) -> Vec<String> {
    let mut a: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--permission-prompt-tool",
        "stdio",
        "--model",
    ]
    .map(String::from)
    .into();
    a.push(spec.model.clone());
    if let Some(e) = &spec.effort {
        a.extend(["--effort".into(), e.clone()]);
    }
    if let Some(id) = &spec.resume {
        a.extend(["--resume".into(), id.clone()]);
    }
    if spec.untrusted {
        // Never acceptEdits or bypass here, whatever the config says.
        match &spec.skill_plugin {
            // --safe-mode would hide the plugin; --restricted still keeps the repo's settings,
            // CLAUDE.md, skills and hooks out.
            Some(p) => {
                let p = p.display().to_string();
                a.extend(
                    [
                        "--restricted",
                        "--strict-mcp-config",
                        "--tools",
                        "Read,Grep,Glob,Bash,Skill",
                        "--plugin-dir",
                        &p,
                        "--add-dir",
                        &p,
                    ]
                    .map(String::from),
                );
            }
            None => a.extend(UNTRUSTED_ARGS.map(String::from)),
        }
    } else {
        if let Some(mode) = spec.permission_mode.cli_value() {
            a.extend(["--permission-mode".into(), mode.into()]);
        }
        if !spec.allowed_tools.is_empty() {
            a.extend(["--allowedTools".into(), spec.allowed_tools.join(",")]);
        }
        if !spec.ask_first.is_empty() {
            let rules = serde_json::json!({ "permissions": { "ask": spec.ask_first } });
            a.extend(["--settings".into(), rules.to_string()]);
        }
    }
    if !spec.system_append.is_empty() {
        a.extend(["--append-system-prompt".into(), spec.system_append.clone()]);
    }
    a
}

/// Replays scripted events, for orchestrator tests.
///
/// Each `start` takes the next script. Specs and control messages are recorded.
#[derive(Clone, Default)]
pub struct FakeDriver {
    inner: Arc<Mutex<FakeState>>,
}

#[derive(Default)]
struct FakeState {
    scripts: std::collections::VecDeque<Vec<AgentEvent>>,
    started: Vec<SessionSpec>,
    controls: Vec<flume::Receiver<AgentControl>>,
}

impl FakeDriver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues the events the next started session emits. They are sent at once.
    pub fn push_script(&self, events: Vec<AgentEvent>) {
        self.lock().scripts.push_back(events);
    }

    /// Every spec passed to `start`, in order.
    pub fn started(&self) -> Vec<SessionSpec> {
        self.lock().started.clone()
    }

    /// Control messages sent so far to the `n`th started session.
    pub fn controls(&self, n: usize) -> Vec<AgentControl> {
        self.lock()
            .controls
            .get(n)
            .map(|rx| rx.drain().collect())
            .unwrap_or_default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, FakeState> {
        // A poisoned lock only means a test already panicked.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[async_trait]
impl AgentDriver for FakeDriver {
    async fn start(&self, spec: SessionSpec) -> Result<SessionHandle, AgentError> {
        let mut st = self.lock();
        let script = st.scripts.pop_front().unwrap_or_default();
        st.started.push(spec);
        let (ev_tx, events) = flume::unbounded();
        for e in script {
            let _ = ev_tx.send(e);
        }
        let (control, ctl_rx) = flume::unbounded();
        st.controls.push(ctl_rx);
        // Dropping the sender closes the stream once the script is read.
        drop(ev_tx);
        Ok(SessionHandle {
            events,
            control,
            pid: None,
            group: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_path_puts_the_pabrica_folder_first() {
        let dir = std::path::Path::new("pabrica-bin");
        let old = std::env::join_paths(["a", "b"]).unwrap();
        let parts: Vec<_> = std::env::split_paths(&path_with_exe_dir(Some(&old), dir)).collect();
        assert_eq!(parts, ["pabrica-bin", "a", "b"].map(PathBuf::from));
        assert_eq!(path_with_exe_dir(None, dir), "pabrica-bin");
    }

    #[test]
    fn agents_get_the_small_api_client_first_on_path_when_the_build_has_one() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(fast_cli_dir(dir.path()), None, "no pabrica-cli built");
        let exe = |n: &str| format!("{n}{}", std::env::consts::EXE_SUFFIX);
        std::fs::write(dir.path().join(exe("pabrica-cli")), b"v1").unwrap();
        let cli = fast_cli_dir(dir.path()).expect("installed");
        assert_eq!(cli, dir.path().join("cli"));
        assert_eq!(std::fs::read(cli.join(exe("pabrica"))).unwrap(), b"v1");
    }

    fn spec() -> SessionSpec {
        SessionSpec {
            session: SessionId::from("ses_1"),
            resume: Some("abc".into()),
            cwd: PathBuf::from("."),
            model: "opus".into(),
            effort: None,
            prompt: "go".into(),
            system_append: "rules".into(),
            permission_mode: PermissionMode::AcceptEdits,
            untrusted: false,
            skill_plugin: None,
            allowed_tools: Vec::new(),
            ask_first: Vec::new(),
            env: vec![],
            container: None,
        }
    }

    #[test]
    fn a_chat_makes_its_shell_and_azure_devops_tools_ask_above_my_allow_rules() {
        let mut s = spec();
        assert!(!claude_args(&s).contains(&"--settings".to_owned()));
        s.ask_first = vec!["Bash".into(), "mcp__*tfs*".into()];
        let a = claude_args(&s);
        let i = a.iter().position(|x| x == "--settings").unwrap();
        assert_eq!(a[i + 1], r#"{"permissions":{"ask":["Bash","mcp__*tfs*"]}}"#);
    }

    #[test]
    fn effort_is_passed_only_when_set() {
        let mut s = spec();
        assert!(!claude_args(&s).contains(&"--effort".to_owned()));
        s.effort = Some("xhigh".into());
        let a = claude_args(&s);
        let i = a.iter().position(|x| x == "--effort").unwrap();
        assert_eq!(a[i + 1], "xhigh");
    }

    #[test]
    fn args_carry_model_resume_mode_and_rules() {
        let a = claude_args(&spec()).join(" ");
        assert!(
            a.starts_with("-p --input-format stream-json --output-format stream-json --verbose")
        );
        assert!(a.contains("--permission-prompt-tool stdio"));
        assert!(a.contains("--model opus"));
        assert!(a.contains("--resume abc"));
        assert!(a.contains("--permission-mode acceptEdits"));
        assert!(a.ends_with("--append-system-prompt rules"));
    }

    #[test]
    fn untrusted_sessions_drop_accept_edits_and_repo_settings() {
        let mut s = spec();
        s.untrusted = true;
        s.permission_mode = PermissionMode::BypassPermissions;
        let a = claude_args(&s).join(" ");
        assert!(!a.contains("--permission-mode"));
        assert!(a.contains("--restricted --safe-mode --strict-mcp-config"));
        assert!(a.contains("--tools Read,Grep,Glob,Bash"));
    }

    #[test]
    fn an_untrusted_session_with_a_skill_loads_only_that_plugin() {
        let mut s = spec();
        s.untrusted = true;
        s.skill_plugin = Some(PathBuf::from("plug"));
        let a = claude_args(&s).join(" ");
        assert!(!a.contains("--safe-mode"));
        assert!(a.contains("--restricted --strict-mcp-config"));
        assert!(a.contains("--tools Read,Grep,Glob,Bash,Skill --plugin-dir plug --add-dir plug"));
    }

    #[test]
    fn allowed_tools_pass_for_trusted_sessions_only() {
        let mut s = spec();
        s.allowed_tools = vec!["Bash(pabrica api task.complete *)".into(), "Read".into()];
        let a = claude_args(&s);
        let i = a.iter().position(|x| x == "--allowedTools").unwrap();
        assert_eq!(a[i + 1], "Bash(pabrica api task.complete *),Read");
        s.untrusted = true;
        assert!(!claude_args(&s).contains(&"--allowedTools".to_owned()));
    }

    #[test]
    fn default_mode_and_fresh_session_add_no_flags() {
        let mut s = spec();
        s.resume = None;
        s.permission_mode = PermissionMode::Default;
        s.system_append.clear();
        let a = claude_args(&s).join(" ");
        assert!(!a.contains("--resume") && !a.contains("--permission-mode"));
        assert!(!a.contains("--append-system-prompt"));
    }

    #[tokio::test]
    async fn fake_driver_replays_and_records() {
        let fake = FakeDriver::new();
        fake.push_script(vec![
            AgentEvent::Started {
                claude_session_id: "c1".into(),
            },
            AgentEvent::Exited { code: Some(0) },
        ]);
        let h = fake.start(spec()).await.unwrap();
        h.control.send(AgentControl::Stop).unwrap();
        let ev: Vec<_> = h.events.iter().collect();
        assert_eq!(ev.len(), 2);
        assert_eq!(fake.started()[0].model, "opus");
        assert_eq!(fake.controls(0), vec![AgentControl::Stop]);
    }
}
