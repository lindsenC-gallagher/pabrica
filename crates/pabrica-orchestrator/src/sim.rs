//! Demo controls (U6): the scripted agent driver and what the demo window reaches in the engine.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

/// Claude session ids of simulated agents; no real conversation exists behind them.
pub const SIM_SESSION_PREFIX: &str = "sim-";

use pabrica_agents::{
    AgentControl, AgentDriver, AgentError, AgentEvent, SessionHandle, SessionSpec,
};
use pabrica_core::{
    ArtifactKind, Command, CommentVerdict, DemoAct, EngineHandle, NewArtifact, NewDecision,
    OnBehalf, Reply, RowId, SessionId, Significance, TaskId, TaskKind,
};

/// Who "me" is on every demo provider; the sample board mentions `@octo-me`.
pub const DEMO_LOGIN: &str = "octo-me";

/// What the demo window reaches inside the engine. Only the demo profile builds one.
pub struct DemoKit {
    pub agents: Arc<SimAgents>,
    pub clock: Arc<crate::OffsetClock>,
}

/// The demo controls a restart keeps, under [`crate::state::kv::DEMO`].
#[derive(serde::Serialize, serde::Deserialize)]
struct Kept {
    offset_secs: i64,
    autoplay_secs: Option<u32>,
}

impl DemoKit {
    pub(crate) fn kept(&self) -> serde_json::Value {
        serde_json::json!(Kept {
            offset_secs: self.clock.offset().num_seconds(),
            autoplay_secs: self.agents.autoplay(),
        })
    }

    /// Puts back what [`Self::kept`] saved, so due times and auto-play carry on after a restart.
    pub(crate) fn restore(&self, kept: &serde_json::Value) {
        if let Ok(k) = serde_json::from_value::<Kept>(kept.clone()) {
            let by = chrono::Duration::try_seconds(k.offset_secs).unwrap_or_default();
            self.clock.jump_to(crate::Clock::now(&*self.clock) + by);
            self.agents.set_autoplay(k.autoplay_secs);
        }
    }
}

#[derive(Clone)]
struct SimSession {
    session: SessionId,
    token: String,
    events: flume::Sender<AgentEvent>,
    started: Instant,
    /// The row's folder, where a simulated code task commits.
    cwd: std::path::PathBuf,
}

/// The demo driver: task sessions run a scripted agent while `simulated` is on, else the real one.
/// Chats always use the real one.
pub struct SimAgents {
    real: Arc<dyn AgentDriver>,
    simulated: AtomicBool,
    autoplay: Mutex<Option<u32>>,
    engine: OnceLock<EngineHandle>,
    live: Mutex<HashMap<TaskId, SimSession>>,
    /// Sessions started on YOLO rows, to vary what each one decides.
    yolo_sessions: AtomicU64,
    me: Weak<SimAgents>,
}

impl SimAgents {
    /// Starts simulated: nothing reaches `claude` until the window says so.
    pub fn new(real: Arc<dyn AgentDriver>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            real,
            simulated: AtomicBool::new(true),
            autoplay: Mutex::new(None),
            engine: OnceLock::new(),
            live: Mutex::new(HashMap::new()),
            yolo_sessions: AtomicU64::new(0),
            me: me.clone(),
        })
    }

    /// The engine the scripted agents report to, set once it runs.
    pub fn attach(&self, engine: EngineHandle) {
        let _ = self.engine.set(engine);
    }

    pub fn simulated(&self) -> bool {
        self.simulated.load(Ordering::SeqCst)
    }

    pub fn set_simulated(&self, on: bool) {
        self.simulated.store(on, Ordering::SeqCst);
    }

    pub fn autoplay(&self) -> Option<u32> {
        *lock(&self.autoplay)
    }

    pub fn set_autoplay(&self, secs: Option<u32>) {
        *lock(&self.autoplay) = secs.map(|s| s.clamp(1, 30));
    }

    pub fn runs(&self, task: &TaskId) -> bool {
        lock(&self.live).contains_key(task)
    }

    /// Makes the scripted agent on `task` act now.
    pub fn act(self: &Arc<Self>, task: &TaskId, act: DemoAct) -> Result<(), String> {
        let s = lock(&self.live)
            .get(task)
            .cloned()
            .ok_or_else(|| format!("no simulated agent is working on {task}"))?;
        let ev = |e| {
            let _ = s.events.send(e);
        };
        match act {
            DemoAct::Complete { summary } => self.complete(&s, task.clone(), Some(summary)),
            DemoAct::Ask { question } => ev(AgentEvent::Question {
                request_id: format!("ask-{}", uuid::Uuid::new_v4()),
                text: question.clone(),
                input: serde_json::json!({ "questions": [{ "question": question }] }),
            }),
            DemoAct::Permission { tool } => ev(AgentEvent::PermissionRequest {
                request_id: format!("perm-{}", uuid::Uuid::new_v4()),
                tool,
                input: serde_json::json!({ "command": "npm test" }),
            }),
            DemoAct::ContextFull => {
                ev(AgentEvent::Usage {
                    context_tokens: 188_000,
                    context_limit: 200_000,
                    cost_usd: 0.0,
                });
                ev(AgentEvent::TurnEnded {
                    is_error: false,
                    last_text: "(simulated) The context is nearly full.".into(),
                });
            }
            DemoAct::Crash => {
                ev(AgentEvent::Exited { code: Some(1) });
                lock(&self.live).remove(task);
            }
        }
        Ok(())
    }

    /// Calls the engine the way an agent's `pabrica api` call does: over the socket path, as its session.
    fn report(&self, s: &SimSession, command: Command) {
        let Some(engine) = self.engine.get() else {
            return;
        };
        let api = engine
            .for_socket()
            .as_session(Some(s.session.clone()))
            .with_token(Some(s.token.clone()));
        tokio::spawn(async move {
            if let Err(e) = api.call(command).await {
                tracing::warn!("simulated agent report refused: {e}");
            }
        });
    }

    /// Reports the task done with what its kind leaves behind: a commit in the row's folder for
    /// code tasks, a work item draft for Fill in TFS, a verdict for a review comment, so the steps
    /// after it have something to act on. With no `summary` it writes its own.
    fn complete(&self, s: &SimSession, task: TaskId, summary: Option<String>) {
        let Some(engine) = self.engine.get().cloned() else {
            return;
        };
        let api = engine
            .for_socket()
            .as_session(Some(s.session.clone()))
            .with_token(Some(s.token.clone()));
        let cwd = s.cwd.clone();
        tokio::spawn(async move {
            let kind = match engine.call(Command::TaskGet { id: task.clone() }).await {
                Ok(Reply::Task(d)) => Some((d.view.task.kind, d.view.task.title.clone())),
                _ => None,
            };
            let mut artifacts = Vec::new();
            let triage = matches!(kind, Some((TaskKind::TriageComment, _)));
            match kind {
                Some((k, title)) if COMMITTING.contains(&k) => {
                    if let Err(e) = commit_change(&cwd, &title).await {
                        tracing::warn!(
                            "simulated agent could not commit in {}: {e}",
                            cwd.display()
                        );
                    }
                }
                Some((TaskKind::FillTfs, _)) => artifacts.push(NewArtifact {
                    row_id: None,
                    task_id: None,
                    kind: ArtifactKind::WorkItemDraft,
                    title: "Work item changes".into(),
                    content_md: WORK_ITEM_DRAFT.into(),
                    path: None,
                }),
                _ => {}
            }
            let done = Command::TaskComplete {
                id: task,
                summary: summary.unwrap_or_else(|| {
                    match triage {
                        true => "(simulated) The comment is right: the last slot is lost on save. Fix it, or dismiss the comment?",
                        false => "(simulated) Done by auto-play.",
                    }
                    .into()
                }),
                artifacts,
                // Only a person's comment is triaged; a bot's goes straight to a fix.
                verdict: triage.then_some(CommentVerdict {
                    ai_written: false,
                    agree: true,
                }),
            };
            if let Err(e) = api.call(done).await {
                tracing::warn!("simulated agent report refused: {e}");
            }
        });
    }

    /// On a YOLO row the agent decides for me: two calls from [`YOLO_CALLS`], and every other
    /// session first asks a question, which pabrica answers for me.
    fn decide_for_me(&self, s: &SimSession, row: &RowId) {
        let n = self.yolo_sessions.fetch_add(1, Ordering::SeqCst) as usize;
        if n % 2 == 1 {
            let text = "(simulated) Should the new endpoint be public or behind a feature flag?";
            let _ = s.events.send(AgentEvent::Question {
                request_id: format!("ask-{}", uuid::Uuid::new_v4()),
                text: text.into(),
                input: serde_json::json!({ "questions": [{ "question": text }] }),
            });
        }
        for i in 0..2 {
            let (question, choice, why, significance, alt, reverse) =
                YOLO_CALLS[(n * 2 + i) % YOLO_CALLS.len()];
            let decision = NewDecision {
                row_id: row.clone(),
                question: question.into(),
                choice: choice.into(),
                why: why.into(),
                made_by: None,
                task_id: None,
                yolo: OnBehalf {
                    on_behalf_of_user: true,
                    significance: Some(significance),
                    alternatives: vec![alt.into()],
                    how_to_reverse: reverse.into(),
                    review: None,
                },
            };
            self.report(s, Command::DecisionAdd(decision));
        }
    }

    fn script(
        self: Arc<Self>,
        task: TaskId,
        s: SimSession,
        controls: flume::Receiver<AgentControl>,
    ) {
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(250));
            let mut reported = false;
            loop {
                tokio::select! {
                    c = controls.recv_async() => match c {
                        Ok(AgentControl::Stop | AgentControl::Finish) | Err(_) => {
                            let _ = s.events.send(AgentEvent::Exited { code: Some(0) });
                            break;
                        }
                        Ok(AgentControl::Interrupt) => {}
                        Ok(_) => {
                            let _ = s.events.send(AgentEvent::AssistantText(
                                "(simulated) Thanks, carrying on.".into(),
                            ));
                        }
                    },
                    _ = tick.tick() => {
                        if !lock(&self.live).contains_key(&task) {
                            break;
                        }
                        let due = self
                            .autoplay()
                            .is_some_and(|n| s.started.elapsed() >= Duration::from_secs(n.into()));
                        if due && !reported {
                            reported = true;
                            self.complete(&s, task.clone(), None);
                        }
                    }
                }
            }
            lock(&self.live).remove(&task);
        });
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn env_of<'a>(spec: &'a SessionSpec, key: &str) -> Option<&'a str> {
    spec.env
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

#[async_trait::async_trait]
impl AgentDriver for SimAgents {
    async fn start(&self, spec: SessionSpec) -> Result<SessionHandle, AgentError> {
        let (Some(task), Some(token)) = (
            env_of(&spec, "PABRICA_TASK_ID"),
            env_of(&spec, "PABRICA_SESSION_TOKEN"),
        ) else {
            return self.real.start(spec).await;
        };
        if !self.simulated() {
            return self.real.start(spec).await;
        }
        let (events, rx) = flume::unbounded();
        let (control, controls) = flume::unbounded();
        let say = |e| {
            let _ = events.send(e);
        };
        say(AgentEvent::Started {
            claude_session_id: format!("{SIM_SESSION_PREFIX}{}", spec.session),
        });
        say(AgentEvent::AssistantText(format!(
            "(simulated {}) Reading the task and the code.",
            spec.model
        )));
        say(AgentEvent::ToolUse {
            name: "Read".into(),
            summary: "README.md".into(),
        });
        say(AgentEvent::Usage {
            context_tokens: 24_000,
            context_limit: 200_000,
            cost_usd: 0.0,
        });
        let task = TaskId(task.to_owned());
        let s = SimSession {
            session: spec.session.clone(),
            token: token.to_owned(),
            events: events.clone(),
            started: Instant::now(),
            cwd: spec.cwd.clone(),
        };
        lock(&self.live).insert(task.clone(), s.clone());
        // The task prompt carries the YOLO brief only on a YOLO row.
        if let Some(row) = env_of(&spec, "PABRICA_ROW_ID").map(RowId::from)
            && spec.prompt.contains(&pabrica_agents::yolo_brief(&row))
        {
            self.decide_for_me(&s, &row);
        }
        // The script task needs an owned handle; the engine only lends `&self`.
        if let Some(me) = self.me.upgrade() {
            me.script(task, s, controls);
        }
        Ok(SessionHandle {
            events: rx,
            control,
            pid: None,
            group: None,
        })
    }
}

/// Kinds whose simulated agent leaves a commit, so a branch has something to push and review.
const COMMITTING: [TaskKind; 6] = [
    TaskKind::Develop,
    TaskKind::Fix,
    TaskKind::FixCi,
    TaskKind::FixTests,
    TaskKind::AddressComment,
    TaskKind::ResolveConflict,
];

/// What a simulated Fill in TFS proposes; I approve it to write it to the work item.
const WORK_ITEM_DRAFT: &str = "(simulated) Repro steps and a comment for the work item.\n\n```json\n{\n  \"fields\": {\n    \"Microsoft.VSTS.TCM.ReproSteps\": \"<ol><li>Open the Front door schedule</li><li>Add a slot at 18:00</li><li>Save: the last slot is gone</li></ol>\"\n  },\n  \"comment\": \"Reproduced on the demo build. The editor drops the last slot on save.\"\n}\n```\n";

/// Appends a line to `CHANGES.md` and commits it, when `dir` is a git checkout.
async fn commit_change(dir: &std::path::Path, title: &str) -> Result<(), String> {
    if !dir.join(".git").exists() {
        return Ok(());
    }
    let file = dir.join("CHANGES.md");
    let mut text = std::fs::read_to_string(&file).unwrap_or_default();
    text.push_str(&format!("- {title} (simulated)\n"));
    std::fs::write(&file, text).map_err(|e| e.to_string())?;
    let msg = format!("{title} (simulated)");
    let ident = [
        "-c",
        "user.name=Octo Me",
        "-c",
        "user.email=octo-me@example.com",
        "-c",
        "commit.gpgsign=false",
    ];
    for args in [
        vec!["add", "CHANGES.md"],
        [&ident[..], &["commit", "-q", "--no-verify", "-m", &msg]].concat(),
    ] {
        let mut cmd = tokio::process::Command::new("git");
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let out = cmd
            .args(&args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
        }
    }
    Ok(())
}

/// Calls a simulated agent on a YOLO row makes for me, in turn: (question, choice, why, significance, alternatives, how to reverse).
const YOLO_CALLS: [(&str, &str, &str, Significance, &str, &str); 6] = [
    (
        "Store recurring slots as an RRULE or as expanded rows?",
        "RRULE string on the schedule",
        "One row per schedule keeps edits simple; expansion happens on read.",
        Significance::High,
        "Expanded rows per slot",
        "Migrate the column to expanded rows and backfill.",
    ),
    (
        "Name of the new settings section",
        "Schedules",
        "Matches the menu label users already see.",
        Significance::Low,
        "Timetables",
        "Rename the section and its route.",
    ),
    (
        "Retry a failed sync with backoff or fail fast?",
        "Three retries with exponential backoff",
        "Flaky networks are the common failure; the cap keeps it bounded.",
        Significance::Medium,
        "Fail fast and show an error",
        "Set the retry count to zero in sync.rs.",
    ),
    (
        "Return 404 or an empty list for a site with no schedules?",
        "Empty list with 200",
        "The site exists; no schedules is not an error.",
        Significance::High,
        "404 Not Found",
        "Change the handler and the OpenAPI response.",
    ),
    (
        "Split the long form into steps?",
        "Keep one form with sections",
        "Fewer clicks; the sections keep it readable.",
        Significance::Medium,
        "A three-step wizard",
        "Wrap the sections in the wizard component.",
    ),
    (
        "Test file layout",
        "One test file per module",
        "Matches the rest of the repo.",
        Significance::Low,
        "One file for the feature",
        "Move the tests.",
    ),
];
