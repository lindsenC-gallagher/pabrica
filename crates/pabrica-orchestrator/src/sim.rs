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
    Command, DemoAct, EngineHandle, NewDecision, OnBehalf, RowId, SessionId, Significance, TaskId,
};

/// Who "me" is on every demo provider; the sample board mentions `@octo-me`.
pub const DEMO_LOGIN: &str = "octo-me";

/// What the demo window reaches inside the engine. Only the demo profile builds one.
pub struct DemoKit {
    pub agents: Arc<SimAgents>,
    pub clock: Arc<crate::OffsetClock>,
}

#[derive(Clone)]
struct SimSession {
    session: SessionId,
    token: String,
    events: flume::Sender<AgentEvent>,
    started: Instant,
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
            DemoAct::Complete { summary } => self.report(
                &s,
                Command::TaskComplete {
                    id: task.clone(),
                    summary,
                    artifacts: Vec::new(),
                    verdict: None,
                },
            ),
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
                            self.report(&s, Command::TaskComplete {
                                id: task.clone(),
                                summary: "(simulated) Done by auto-play.".into(),
                                artifacts: Vec::new(),
                                verdict: None,
                            });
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
