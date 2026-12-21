//! The engine loop: one task owns all state and answers `Command`s in order. Owned by stream S8.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use pabrica_agents::{
    AgentControl, AgentDriver, AgentEvent, PermissionMode, SessionHandle, SessionSpec,
    devcontainer::Container,
};
use pabrica_config::{ConfigApi, SecretStore, ThemeApi, secret_key_for};
use pabrica_core::*;
use pabrica_integrations::poller::{self, PollUpdate, PollerConfig, PollerHandle};
use pabrica_integrations::{ActOutcome, Provider, ProviderAction, ProviderError, Tracked};
use tokio::sync::watch;

use crate::chat::{ChatLaunch, Chats};
use crate::persist::{Change, EngineStore};
use crate::state::{Effect, Launch, State};
use crate::{Autostart, Clock, OsNotifier, Ptys, Workspace, Workspaces};
use pabrica_agents::{PtyInput, PtySpec};

pub struct EngineDeps {
    pub store: Arc<dyn EngineStore>,
    pub config: Arc<dyn ConfigApi>,
    /// Fixed providers, never rebuilt.
    pub providers: Vec<Arc<dyn Provider>>,
    /// Builds a provider per configured account that has a token, and rebuilds it when the
    /// account or token changes.
    pub accounts: Option<Arc<dyn crate::ProviderFactory>>,
    pub driver: Arc<dyn AgentDriver>,
    pub workspaces: Arc<dyn Workspaces>,
    pub clock: Arc<dyn Clock>,
    pub notifier: Arc<dyn OsNotifier>,
    pub autostart: Arc<dyn Autostart>,
    pub secrets: Option<Arc<dyn SecretStore>>,
    pub themes: Option<Arc<dyn ThemeApi>>,
    pub ptys: Arc<dyn Ptys>,
    /// Builds throwaway providers for `integration.test`.
    pub connector: Arc<dyn crate::Connector>,
    /// Kubernetes and CloudWatch clients for `devops.*`, kept so connections are reused.
    pub devops: Arc<pabrica_integrations::devops::Devops>,
    /// Per-turn token use from the driver (U3). `None` records nothing.
    pub usage: Option<flume::Receiver<pabrica_agents::TurnUsage>>,
    /// Claude rate-limit reports from the driver, for the usage banner. `None` keeps none.
    pub limits: Option<flume::Receiver<pabrica_core::ClaudeLimits>>,
    pub options: EngineOptions,
    /// The demo window's reach into the engine (U6); `None` refuses every `demo` command.
    pub demo: Option<Arc<crate::sim::DemoKit>>,
}

#[derive(Clone, Debug)]
pub struct EngineOptions {
    /// How often the scheduler and reminders run without any other event.
    pub tick: Duration,
    /// How often each provider is polled; `None` turns the built-in poller off.
    pub poll_every: Option<Duration>,
    /// Attachments go under `<data_dir>/attachments`.
    pub data_dir: PathBuf,
    /// The config folder, for backups.
    pub config_dir: PathBuf,
    /// Added to every agent, chat and terminal process, e.g. `PABRICA_SOCKET` so `pabrica api` finds this app.
    pub agent_env: Vec<(String, String)>,
    /// A damaged database or config found at start, for `backup.offer`.
    pub restore_offer: Option<pabrica_core::RestoreOffer>,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(5),
            poll_every: Some(Duration::from_secs(60)),
            data_dir: PathBuf::from("."),
            config_dir: PathBuf::from("."),
            agent_env: Vec::new(),
            restore_offer: None,
        }
    }
}

/// A started engine: the handle, plus a way to feed it events from an outside poller.
pub struct Running {
    pub handle: EngineHandle,
    pub integration_events: flume::Sender<Vec<IntegrationEvent>>,
}

pub struct Engine;

impl Engine {
    /// Spawns the loop on the current tokio runtime and returns the handle.
    pub fn start(deps: EngineDeps) -> EngineHandle {
        Self::spawn(deps).handle
    }

    pub fn spawn(deps: EngineDeps) -> Running {
        let (handle, inbox) = EngineHandle::channel();
        let (ext_tx, ext_rx) = flume::unbounded();
        tokio::spawn(run(deps, inbox, ext_rx));
        Running {
            handle,
            integration_events: ext_tx,
        }
    }
}

/// What spawned work reports back to the loop.
enum Internal {
    Launched {
        session: SessionId,
        workspace: Workspace,
        handle: SessionHandle,
        effort: Option<String>,
    },
    LaunchFailed {
        session: SessionId,
        error: String,
    },
    /// An event of the process started by launch `epoch`; a stale epoch is an older process.
    Agent {
        session: SessionId,
        epoch: u64,
        pid: Option<u32>,
        event: AgentEvent,
    },
    Gone {
        session: SessionId,
        epoch: u64,
        pid: Option<u32>,
    },
    Integration(Vec<IntegrationEvent>),
    Polled(IntegrationHealth),
    /// A poll round began; its `Polled` ends it.
    PollStarted(ProviderId, Tracked),
    Identity(Identity),
    PrDetail(Box<PrDetail>),
    WorkItemDetail(Box<WorkItemDetail>),
    /// A detail was answered from cache; a stale one is refreshed in the background.
    CacheServed {
        target: EntityRef,
        fetched_at: Option<Timestamp>,
    },
    /// A background refresh ended, either way.
    Revalidated(EntityRef),
    TerminalGone(TerminalId),
    Usage(pabrica_agents::TurnUsage),
    /// A logged command whose answer came after `execute` returned.
    Action(ActionRecord),
    Limits(pabrica_core::ClaudeLimits),
    ShellReady {
        row: RowId,
        workspace: Result<(Workspace, Option<Container>), String>,
        size: PtySize,
        reply: ReplyTx,
    },
    /// A take-over of a session that runs in a dev container, once the container is up.
    TakeOverReady {
        session: SessionId,
        container: Result<Container, String>,
        size: PtySize,
        reply: ReplyTx,
    },
    /// A closed row's folder still holds work, so it was not deleted.
    Pushed {
        row: RowId,
        result: Result<crate::PushOutcome, String>,
    },
    WorkspaceKept {
        row: Box<Row>,
        path: String,
        why: String,
    },
    /// Clears the "already asked" mark so a retry can try again.
    MarkReadyFailed {
        pr: PrRef,
        error: String,
        /// Raise a notification: nobody is waiting on a reply.
        notify: bool,
    },
    /// The host took pabrica's mark-ready request.
    MarkedReady(PrRef),
    /// A merge joined the merge queue; `PrMerged` comes from the poll.
    MergeQueued(PrRef),
    /// A Raise draft PR task's push and PR call ended.
    PrRaised {
        task: TaskId,
        result: Result<crate::pipeline::Raised, String>,
    },
    /// An approved work item draft was written, or not.
    WorkItemWritten {
        task: TaskId,
        wi: WorkItemRef,
        result: Result<(), String>,
    },
    ChatLaunched {
        chat: ChatId,
        epoch: u64,
        handle: SessionHandle,
    },
    ChatLaunchFailed {
        chat: ChatId,
        epoch: u64,
        error: String,
    },
    ChatEvent {
        chat: ChatId,
        epoch: u64,
        event: AgentEvent,
    },
    /// A PagerDuty poll finished.
    Incidents(crate::pagerduty::Polled),
    /// An acknowledge or resolve went through: poll PagerDuty now.
    PollPagerDuty,
    /// A `devops.*` call reached these clusters and sources (status bar lights).
    DevopsChecked(Vec<IntegrationHealth>),
    ChatGone {
        chat: ChatId,
        epoch: u64,
    },
    /// An approved chat card was posted, or not.
    CardPosted {
        chat: ChatId,
        message: MessageId,
        proposal: String,
        action: ProposedAction,
        result: Result<(), String>,
        refresh: Option<PrRef>,
    },
}

/// An open PTY. `ready` fires on the first resize, once the view listens.
struct Term {
    input: flume::Sender<PtyInput>,
    ready: Option<tokio::sync::oneshot::Sender<()>>,
    session: Option<SessionId>,
    /// A plain shell on this PC (`TerminalTarget::Local`): only the window may type into it.
    local: bool,
}

type ReplyTx = flume::Sender<Result<Reply, EngineError>>;

/// A socket call waiting for my OK in the window.
struct Approval {
    command: Command,
    connection: Option<u64>,
    reply: ReplyTx,
    asked: Timestamp,
}

struct Core {
    deps: Arc<EngineDeps>,
    state: State,
    bus: EventBus,
    tx: flume::Sender<Internal>,
    controls: HashMap<SessionId, flume::Sender<AgentControl>>,
    tracked: watch::Sender<Tracked>,
    /// Merges waiting for the human to confirm, with when each was asked.
    confirms: HashMap<String, (PrRef, MergeMethod, String, ReplyTx, Timestamp)>,
    last_orch: Option<OrchestratorState>,
    /// `pending_prompt` as last saved, so a note to an agent survives a restart.
    saved_prompts: HashMap<TaskId, String>,
    setup_lock: Arc<tokio::sync::Mutex<()>>,
    terminals: HashMap<TerminalId, Term>,
    next_terminal: u64,
    chats: Chats,
    /// The live chat processes, by epoch.
    chat_controls: HashMap<ChatId, (u64, flume::Sender<AgentControl>)>,
    providers: HashMap<ProviderId, LiveProvider>,
    /// Events waiting for my identity on their provider.
    held: Vec<IntegrationEvent>,
    /// The epoch of each task session's newest process.
    launches: HashMap<SessionId, u64>,
    /// The git env of a session on someone else's code, for "Take over in terminal".
    git_envs: HashMap<SessionId, crate::workspace::GitEnv>,
    next_launch: u64,
    /// API calls waiting for my OK (DECISIONS C7), by confirm id.
    approvals: HashMap<String, Approval>,
    /// Connections I allowed, until when.
    allowed: HashMap<u64, Timestamp>,
    /// Calls I allowed, run after the current message.
    approved: Vec<(Command, ReplyTx)>,
    /// Background work in flight, by key, for `Event::Activity`.
    activities: std::collections::BTreeMap<String, String>,
    /// Details being refreshed from their host in the background.
    revalidating: std::collections::BTreeSet<EntityRef>,
    /// When each detail was last refreshed in the background, so a failing host is tried once a window.
    revalidated_at: HashMap<EntityRef, Timestamp>,
    /// When old data was last pruned; the tick prunes once a day by the engine clock.
    last_prune: Option<Timestamp>,
    pagerduty: crate::pagerduty::Poller,
    /// The action log writer; nothing here waits on it.
    log: crate::action_sink::ActionSink,
    /// What each saved thing looked like last, so the log can say what changed.
    seen: crate::actions::Seen,
    /// Why each ready task did not start last pass, so a reason is logged once, not every pass.
    last_skips: HashMap<TaskId, &'static str>,
}

/// How long a cached PR detail is served without asking the host: one hot poll interval.
pub(crate) const PR_DETAIL_FRESH: chrono::Duration = chrono::Duration::seconds(60);
/// Work items change more slowly and cost two calls each.
pub(crate) const WORK_ITEM_DETAIL_FRESH: chrono::Duration = chrono::Duration::seconds(120);

fn detail_max_age(target: &EntityRef) -> chrono::Duration {
    match target {
        EntityRef::WorkItem(_) => WORK_ITEM_DETAIL_FRESH,
        _ => PR_DETAIL_FRESH,
    }
}

/// True when a copy fetched at `fetched_at` is older than `max_age`; an unknown age is stale.
pub(crate) fn is_stale(
    fetched_at: Option<Timestamp>,
    now: Timestamp,
    max_age: chrono::Duration,
) -> bool {
    fetched_at.is_none_or(|t| now - t > max_age)
}

fn cache_served(d: &WorkItemDetail, wi: WorkItemRef) -> Option<Internal> {
    d.from_cache.then(|| Internal::CacheServed {
        target: EntityRef::WorkItem(wi),
        fetched_at: d.fetched_at,
    })
}

fn provider_of(target: &EntityRef) -> Option<&ProviderId> {
    match target {
        EntityRef::Pr(pr) => Some(&pr.provider),
        EntityRef::WorkItem(wi) => Some(&wi.provider),
        _ => None,
    }
}

/// The account, token hash and `network.proxy` a provider was built from; a change rebuilds it.
type BuiltFrom = (crate::Account, u64, Option<String>);

fn poll_key(id: &ProviderId) -> String {
    format!("poll:{id}")
}

/// "Syncing 3 PRs, 1 work item from GitHub", for the board's busy line.
pub(crate) fn poll_label(id: &ProviderId, round: &Tracked) -> String {
    activity_label("Syncing", id, round)
}

/// "{verb} 3 PRs, 1 work item from GitHub".
fn activity_label(verb: &str, id: &ProviderId, round: &Tracked) -> String {
    let host = match id.0.split(':').next() {
        Some("github") => "GitHub",
        Some("gitlab") => "GitLab",
        Some("ado") => "Azure DevOps",
        _ => id.0.as_str(),
    };
    let count = |n: usize, what: &str| match n {
        0 => None,
        1 => Some(format!("1 {what}")),
        n => Some(format!("{n} {what}s")),
    };
    let parts: Vec<String> = [
        count(round.hot_prs.len() + round.cold_prs.len(), "PR"),
        count(round.work_items.len(), "work item"),
        count(round.issues.len(), "issue"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if parts.is_empty() {
        format!("Checking {host}")
    } else {
        format!("{verb} {} from {host}", parts.join(", "))
    }
}

struct LiveProvider {
    provider: Arc<dyn Provider>,
    /// What it was built from; `None` for a fixed provider.
    built_from: Option<BuiltFrom>,
    /// Dropping it stops the poller.
    poll: Option<PollerHandle>,
}

async fn run(
    mut deps: EngineDeps,
    inbox: EngineInbox,
    ext_rx: flume::Receiver<Vec<IntegrationEvent>>,
) {
    let log = crate::action_sink::ActionSink::spawn(deps.store.clone());
    deps.secrets = deps.secrets.take().map(|s| {
        Arc::new(crate::action_sink::LoggedSecrets::new(
            s,
            log.clone(),
            deps.clock.clone(),
        )) as Arc<dyn SecretStore>
    });
    let tap_log = log.clone();
    let tap_clock = deps.clock.clone();
    inbox.bus.set_tap(Arc::new(move |ev| {
        match crate::actions::event(ev, tap_clock.now()) {
            crate::actions::Logged::Line(a) => tap_log.record(a),
            crate::actions::Logged::Count(a, bytes) => {
                tap_log.count(a, bytes, crate::action_sink::COUNT_WINDOW)
            }
        }
    }));
    let started = deps.clock.now();
    log.record(crate::actions::system(
        ActionKind::Lifecycle,
        "app.start",
        None,
        serde_json::json!({ "version": env!("CARGO_PKG_VERSION"), "pid": std::process::id() }),
        started,
    ));
    log.record(crate::actions::config_loaded(
        "config.loaded",
        &deps.config.problems(),
        started,
    ));
    let deps = Arc::new(deps);
    let mut loaded = match deps.store.load().await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("engine could not load its state: {e}");
            while let Ok(env) = inbox.requests.recv_async().await {
                let _ = env.reply.send(Err(EngineError::new(
                    ErrorCode::Internal,
                    format!("the engine could not load its state: {e}"),
                )));
            }
            return;
        }
    };
    let chats = Chats::new(std::mem::take(&mut loaded.chats));
    let now = deps.clock.now();
    let (tx, rx) = flume::unbounded();
    let (tracked, _) = watch::channel(Tracked::default());
    let mut core = Core {
        state: State::new(loaded, &deps.config.current(), now),
        deps: deps.clone(),
        bus: inbox.bus.clone(),
        tx,
        controls: HashMap::new(),
        tracked,
        confirms: HashMap::new(),
        last_orch: None,
        saved_prompts: HashMap::new(),
        setup_lock: Arc::new(tokio::sync::Mutex::new(())),
        terminals: HashMap::new(),
        next_terminal: 0,
        chats,
        chat_controls: HashMap::new(),
        providers: HashMap::new(),
        held: Vec::new(),
        launches: HashMap::new(),
        git_envs: HashMap::new(),
        next_launch: 0,
        approvals: HashMap::new(),
        allowed: HashMap::new(),
        approved: Vec::new(),
        activities: Default::default(),
        revalidating: Default::default(),
        revalidated_at: HashMap::new(),
        last_prune: None,
        pagerduty: Default::default(),
        log: log.clone(),
        seen: Default::default(),
        last_skips: HashMap::new(),
    };
    core.state.evidence_root = deps.options.data_dir.join("evidence");
    for l in core.state.recover(now) {
        core.launch(l);
    }
    if let Some(usage) = deps.usage.clone() {
        let tx = core.tx.clone();
        tokio::spawn(async move {
            while let Ok(u) = usage.recv_async().await {
                if tx.send(Internal::Usage(u)).is_err() {
                    break;
                }
            }
        });
    }
    if let Some(limits) = deps.limits.clone() {
        let tx = core.tx.clone();
        tokio::spawn(async move {
            while let Ok(l) = limits.recv_async().await {
                if tx.send(Internal::Limits(l)).is_err() {
                    break;
                }
            }
        });
    }
    for p in &deps.providers {
        core.add_provider(p.clone(), None);
    }
    core.reconcile_providers();
    core.after().await;

    let cfg_rx = deps.config.watch();
    let mut tick = tokio::time::interval(deps.options.tick);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let (mut ext_open, mut cfg_open) = (true, true);
    loop {
        tokio::select! {
            env = inbox.requests.recv_async() => match env {
                Ok(env) => {
                    core.command(env).await;
                    core.run_approved().await;
                }
                Err(_) => break,
            },
            Ok(m) = rx.recv_async() => core.internal(m),
            evs = ext_rx.recv_async(), if ext_open => match evs {
                Ok(evs) => core.integration(evs),
                Err(_) => ext_open = false,
            },
            ch = cfg_rx.recv_async(), if cfg_open => match ch {
                Ok(ch) => {
                    let a = crate::actions::config_loaded("config.reloaded", &ch.problems, core.now());
                    core.log.record(a);
                    core.state.apply_config(&ch.config);
                    core.state.out.events.push(Event::ConfigChanged);
                    core.reconcile_providers();
                }
                Err(_) => cfg_open = false,
            },
            _ = tick.tick() => {
                let now = core.now();
                let a = crate::actions::system(ActionKind::Timer, "engine.tick", None, serde_json::Value::Null, now);
                core.log.count(a, 0, std::time::Duration::from_secs(60));
                core.on_tick(now);
            }
        }
        core.after().await;
    }
    // No orphaned shells or claude processes after the app quits.
    for t in core.terminals.values() {
        let _ = t.input.send(PtyInput::Kill);
    }
    let stopped = crate::actions::system(
        ActionKind::Lifecycle,
        "app.stop",
        None,
        serde_json::json!({ "version": env!("CARGO_PKG_VERSION") }),
        core.now(),
    );
    core.log.record(stopped);
    core.log.flush().await;
}

/// The log line for a message spawned work sent back to the loop. Every variant is listed, so a
/// new one cannot go unlogged; `None` marks those logged elsewhere.
fn internal_record(m: &Internal, at: Timestamp) -> Option<ActionRecord> {
    use serde_json::{Value, json};
    let line = |kind, name: &str, target: String, payload: Value| {
        Some(crate::actions::system(
            kind,
            name,
            Some(target),
            payload,
            at,
        ))
    };
    let failed = |kind, name: &str, target: String, error: Option<&String>| {
        let mut a = crate::actions::system(kind, name, Some(target), Value::Null, at);
        a.error = error.cloned();
        Some(a)
    };
    let pr = |p: &PrRef| EntityRef::Pr(p.clone()).key();
    let wi = |w: &WorkItemRef| EntityRef::WorkItem(w.clone()).key();
    use ActionKind::{Integration as Host, Poll, StateChange as State};
    match m {
        Internal::Launched {
            session,
            workspace,
            effort,
            ..
        } => line(
            State,
            "agent.launched",
            session.to_string(),
            json!({ "branch": workspace.branch, "effort": effort }),
        ),
        Internal::LaunchFailed { session, error } => failed(
            State,
            "agent.launch_failed",
            session.to_string(),
            Some(error),
        ),
        // The transcript mirror and tool calls log these.
        Internal::Agent { .. } => None,
        Internal::Gone { session, pid, .. } => line(
            State,
            "agent.exited",
            session.to_string(),
            json!({ "pid": pid }),
        ),
        // Each event is logged as it is applied, after any hold for my identity.
        Internal::Integration(_) => None,
        Internal::Polled(h) => {
            let mut a = crate::actions::system(
                Poll,
                "poll.done",
                Some(h.id.to_string()),
                json!({ "state": h.state, "rate": h.rate }),
                at,
            );
            a.error = h.message.clone();
            Some(a)
        }
        Internal::PollStarted(id, t) => line(
            Poll,
            "poll.start",
            id.to_string(),
            json!({
                "hot_prs": t.hot_prs.len(), "cold_prs": t.cold_prs.len(),
                "work_items": t.work_items.len(), "issues": t.issues.len(),
            }),
        ),
        Internal::Identity(i) => line(Poll, "identity.known", i.provider.to_string(), Value::Null),
        Internal::PrDetail(d) => line(Poll, "pr.detail", pr(&d.snapshot.pr), Value::Null),
        Internal::WorkItemDetail(d) => {
            line(Poll, "work_item.detail", wi(&d.snapshot.wi), Value::Null)
        }
        Internal::CacheServed { target, fetched_at } => line(
            Poll,
            "cache.hit",
            target.key(),
            json!({ "fetched_at": fetched_at }),
        ),
        Internal::Revalidated(t) => line(Poll, "cache.revalidated", t.key(), Value::Null),
        Internal::TerminalGone(id) => line(State, "terminal.gone", id.0.to_string(), Value::Null),
        // `Change::Usage` logs it when saved.
        Internal::Usage(_) => None,
        // Already a log line.
        Internal::Action(_) => None,
        Internal::Limits(l) => line(
            Poll,
            "claude.limits",
            String::new(),
            serde_json::to_value(l).unwrap_or(Value::Null),
        ),
        Internal::ShellReady { row, workspace, .. } => failed(
            State,
            "shell.ready",
            row.to_string(),
            workspace.as_ref().err(),
        ),
        Internal::TakeOverReady {
            session, container, ..
        } => failed(
            State,
            "take_over.ready",
            session.to_string(),
            container.as_ref().err(),
        ),
        Internal::Pushed { row, result } => failed(
            Host,
            "branch.pushed",
            row.to_string(),
            result.as_ref().err(),
        ),
        Internal::WorkspaceKept { row, .. } => {
            line(State, "workspace.kept", row.id.to_string(), Value::Null)
        }
        Internal::MarkReadyFailed { pr: p, error, .. } => {
            failed(Host, "pr.mark_ready_failed", pr(p), Some(error))
        }
        Internal::MarkedReady(p) => line(Host, "pr.marked_ready", pr(p), Value::Null),
        Internal::MergeQueued(p) => line(Host, "pr.merge_queued", pr(p), Value::Null),
        Internal::PrRaised { task, result } => {
            failed(Host, "pr.raised", task.to_string(), result.as_ref().err())
        }
        Internal::WorkItemWritten {
            task,
            wi: w,
            result,
        } => {
            let mut a = failed(
                Host,
                "work_item.written",
                task.to_string(),
                result.as_ref().err(),
            )?;
            a.payload = json!({ "work_item": wi(w) });
            Some(a)
        }
        Internal::ChatLaunched { chat, .. } => {
            line(State, "chat.launched", chat.to_string(), Value::Null)
        }
        Internal::ChatLaunchFailed { chat, error, .. } => {
            failed(State, "chat.launch_failed", chat.to_string(), Some(error))
        }
        // Chat deltas are counted on the bus, and tool calls logged in `internal`.
        Internal::ChatEvent { .. } => None,
        Internal::Incidents(r) => {
            let mut a = crate::actions::system(
                Poll,
                "pagerduty.polled",
                Some("pagerduty".into()),
                json!({ "incidents": r.as_ref().map(Vec::len).ok() }),
                at,
            );
            a.error = r.as_ref().err().cloned();
            Some(a)
        }
        Internal::PollPagerDuty => {
            line(Poll, "pagerduty.poll_now", "pagerduty".into(), Value::Null)
        }
        Internal::DevopsChecked(list) => line(
            Host,
            "devops.checked",
            "devops".into(),
            json!(
                list.iter()
                    .map(|h| json!({ "id": h.id, "state": h.state, "error": h.message }))
                    .collect::<Vec<_>>()
            ),
        ),
        Internal::ChatGone { chat, .. } => {
            line(State, "chat.exited", chat.to_string(), Value::Null)
        }
        Internal::CardPosted {
            chat,
            proposal,
            result,
            ..
        } => {
            let mut a = failed(
                Host,
                "chat.card_posted",
                chat.to_string(),
                result.as_ref().err(),
            )?;
            a.payload = json!({ "proposal": proposal });
            Some(a)
        }
    }
}

/// Forgets one agent process, so a newer process of the same session stays registered.
fn forget_process(session: &SessionId, pid: Option<u32>) {
    if let Some(pid) = pid {
        pabrica_core::AgentProcesses::shared().remove_process(session, pid);
    }
}

/// Commands an agent session may not send at all, even about its own task.
fn agent_may_not(command: &Command) -> bool {
    command.access().agent_denied()
        // Who does a task is my call, so an agent may not reassign even its own.
        || matches!(command, Command::TaskUpdate { patch, .. } if patch.assignee.is_some())
}

/// Why an agent or chat may not create `t`: only I pick who does a task, and some kinds carry
/// secrets or make the engine write to a code host or work item (security review S7).
fn session_may_not_create(t: &NewTask) -> Option<String> {
    use TaskKind::*;
    if t.assignee.is_some() {
        return Some("an agent session may not assign the task it creates".into());
    }
    matches!(
        t.kind,
        VerifyMatrix
            | RaiseDraftPr
            | MarkReady
            | Merge
            | HumanReview
            | Signoff
            | FillTfs
            | CleanupReady
            | CleanupMerged
            | ClaudeMention
    )
    .then(|| format!("an agent session may not create a {} task", t.kind.label()))
}

/// Debug builds only: lets an end-to-end run answer window-only prompts over the socket.
fn socket_acts_as_window() -> bool {
    cfg!(debug_assertions) && std::env::var_os("PABRICA_E2E_SOCKET_AS_UI").is_some()
}

/// `s` cut to `max` characters, with an ellipsis when cut.
fn short_text(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_owned(),
    }
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// The repo's dev container for `folder`, when the repo runs in one (`repos[].devcontainer`).
/// Never for untrusted code: `devcontainer up` runs the PR's `initializeCommand` on the host (S2).
async fn in_container(
    repo: Option<&pabrica_config::RepoConfig>,
    folder: &std::path::Path,
    untrusted: bool,
) -> Result<Option<Container>, String> {
    if untrusted || !repo.is_some_and(|r| r.devcontainer) {
        return Ok(None);
    }
    pabrica_agents::devcontainer::attach(folder)
        .await
        .map(Some)
        .map_err(|e| e.to_string())
}

/// Where `pabrica api` in a dev container reaches the app; set everywhere, used only in containers.
fn container_api_env() -> Option<(String, String)> {
    let host = pabrica_agents::devcontainer::HOST_FROM_CONTAINER;
    pabrica_core::container_api_port().map(|p| ("PABRICA_API_TCP".into(), format!("{host}:{p}")))
}

fn permission_mode(s: &str) -> PermissionMode {
    match s {
        "acceptEdits" => PermissionMode::AcceptEdits,
        "plan" => PermissionMode::Plan,
        "bypassPermissions" => PermissionMode::BypassPermissions,
        _ => PermissionMode::Default,
    }
}

fn remote(e: ProviderError) -> EngineError {
    EngineError::new(ErrorCode::Remote, e.to_string())
}

fn web_error(e: pabrica_integrations::HttpError) -> EngineError {
    EngineError::new(ErrorCode::Remote, e.to_string())
}

/// One provider's share of what is tracked. Issue URLs name no account; each provider keeps
/// its own host.
fn tracked_for(all: &Tracked, id: &ProviderId) -> Tracked {
    Tracked {
        hot_prs: all
            .hot_prs
            .iter()
            .filter(|r| &r.provider == id)
            .cloned()
            .collect(),
        cold_prs: all
            .cold_prs
            .iter()
            .filter(|r| &r.provider == id)
            .cloned()
            .collect(),
        work_items: all
            .work_items
            .iter()
            .filter(|r| &r.provider == id)
            .cloned()
            .collect(),
        issues: all.issues.clone(),
    }
}

impl Core {
    fn now(&self) -> Timestamp {
        self.deps.clock.now()
    }

    /// Timed upkeep, on the engine clock: usage windows, daily pruning and the PagerDuty poll.
    fn on_tick(&mut self, now: Timestamp) {
        self.state.claude_limits.expire(now);
        if self
            .last_prune
            .is_none_or(|t| now - t >= chrono::Duration::days(1))
        {
            self.last_prune = Some(now);
            let a = crate::actions::system(
                ActionKind::Timer,
                "data.prune",
                None,
                serde_json::Value::Null,
                now,
            );
            self.log.record(a);
            self.prune(now);
        }
        self.poll_pagerduty(now);
    }

    fn poll_pagerduty(&mut self, now: Timestamp) {
        let tx = self.tx.clone();
        self.pagerduty.tick(self.pd_deps(), now, move |r| {
            let _ = tx.send(Internal::Incidents(r));
        });
    }

    fn pd_deps(&self) -> crate::pagerduty::PdDeps {
        crate::pagerduty::PdDeps {
            config: self.deps.config.current(),
            secrets: self.deps.secrets.clone(),
            connector: self.deps.connector.clone(),
        }
    }

    /// A Verify matrix session's tool call with its live passwords hidden, before the log and the
    /// transcript see it (security review S12).
    fn hide_verify_secrets(&self, session: &SessionId, event: AgentEvent) -> AgentEvent {
        let AgentEvent::ToolUse { name, summary } = event else {
            return event;
        };
        let kind = self
            .state
            .session(session)
            .and_then(|s| self.state.task(s.task_id.as_ref()?).ok())
            .map(|t| t.kind);
        let secrets = match kind {
            Some(k @ TaskKind::VerifyMatrix) => crate::verify::verify_secret_env(
                k,
                &self.deps.config.current().verification.environments,
                self.deps.secrets.as_deref(),
            ),
            _ => Vec::new(),
        };
        let summary = secrets
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .fold(summary, |s, (_, v)| s.replace(v.as_str(), "(hidden)"));
        AgentEvent::ToolUse { name, summary }
    }

    /// For `web.*`: plain fetches with no sign-in, through `network.proxy`.
    fn web_options(&self) -> pabrica_integrations::TransportOptions {
        pabrica_integrations::TransportOptions {
            proxy: self.deps.config.current().network.proxy.clone(),
            timeout: Duration::from_secs(10),
            ..Default::default()
        }
    }

    /// Drops data past `data.*` retention, in memory and in the store. The action log stays.
    fn prune(&mut self, now: Timestamp) {
        let data = self.deps.config.current().data.clone();
        self.state.prune(&data, now);
        let store = self.deps.store.clone();
        tokio::spawn(async move {
            if let Err(e) = store.prune(&data, now).await {
                tracing::warn!("pruning old data failed: {e}");
            }
        });
    }

    fn provider(&self, id: &ProviderId) -> Option<Arc<dyn Provider>> {
        self.providers.get(id).map(|l| l.provider.clone())
    }

    /// Starts a provider (identity, then polling), replacing one with the same id.
    fn add_provider(&mut self, p: Arc<dyn Provider>, built_from: Option<BuiltFrom>) {
        let id = p.id();
        self.remove_provider(&id);
        let poll = self.start_provider(p.clone());
        let live = LiveProvider {
            provider: p,
            built_from,
            poll,
        };
        self.providers.insert(id, live);
    }

    /// Adds, changes or ends one piece of background work, and tells the board when that changes.
    fn set_activity(&mut self, key: String, label: Option<String>) {
        let changed = match label {
            Some(l) => self.activities.insert(key, l.clone()) != Some(l),
            None => self.activities.remove(&key).is_some(),
        };
        if changed {
            let activities = self
                .activities
                .iter()
                .map(|(key, label)| Activity {
                    key: key.clone(),
                    label: label.clone(),
                })
                .collect();
            self.bus.publish(Event::Activity { activities });
        }
    }

    /// Refreshes a detail served stale from cache, once per freshness window, in the background
    /// (stale-while-revalidate). The fresh copy lands as `PrDetail` / `WorkItemDetail`.
    fn revalidate(&mut self, target: EntityRef, fetched_at: Option<Timestamp>, now: Timestamp) {
        let max_age = detail_max_age(&target);
        let tried = self.revalidated_at.get(&target).copied();
        if !is_stale(fetched_at, now, max_age)
            || !is_stale(tried, now, max_age)
            || self.revalidating.contains(&target)
        {
            return;
        }
        let Some(p) = provider_of(&target).and_then(|id| self.provider(id)) else {
            return;
        };
        self.revalidated_at
            .retain(|_, t| now - *t < chrono::Duration::minutes(10));
        self.revalidated_at.insert(target.clone(), now);
        self.revalidating.insert(target.clone());
        self.refresh_activity(&p.id());
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let msg = match &target {
                EntityRef::Pr(pr) => p
                    .pr_detail(pr, true)
                    .await
                    .map(|d| Internal::PrDetail(Box::new(d))),
                EntityRef::WorkItem(wi) => p
                    .work_item_detail(wi, true)
                    .await
                    .map(|d| Internal::WorkItemDetail(Box::new(d))),
                _ => Err(ProviderError::Unsupported),
            };
            match msg {
                Ok(m) => {
                    let _ = tx.send(m);
                }
                // The cached copy stays; the next try waits out the window.
                Err(e) => tracing::debug!("background refresh of {}: {e}", target.key()),
            }
            let _ = tx.send(Internal::Revalidated(target));
        });
    }

    /// "Refreshing 2 PRs from GitHub" while any of that host's details refresh in the background.
    fn refresh_activity(&mut self, id: &ProviderId) {
        let mut round = Tracked::default();
        for t in self
            .revalidating
            .iter()
            .filter(|t| provider_of(t) == Some(id))
        {
            match t {
                EntityRef::Pr(pr) => round.hot_prs.push(pr.clone()),
                EntityRef::WorkItem(wi) => round.work_items.push(wi.clone()),
                _ => {}
            }
        }
        let busy = !round.hot_prs.is_empty() || !round.work_items.is_empty();
        let label = busy.then(|| activity_label("Refreshing", id, &round));
        self.set_activity(format!("refresh:{id}"), label);
    }

    /// Stops a provider's poller and forgets its health.
    fn remove_provider(&mut self, id: &ProviderId) {
        // Dropping the entry drops its poller handle, which stops the loop.
        self.providers.remove(id);
        self.set_activity(poll_key(id), None);
        if self.state.health.remove(id).is_some() {
            self.state
                .out
                .events
                .push(Event::changed(Topic::Integrations, vec![]));
        }
    }

    /// Brings the account-built providers in line with the config and the saved tokens.
    /// Unchanged providers keep running; fixed ones are never touched.
    fn reconcile_providers(&mut self) {
        let Some(factory) = self.deps.accounts.clone() else {
            return;
        };
        let cfg = self.deps.config.current();
        let accounts = crate::accounts(&cfg);
        let gone: Vec<ProviderId> = self
            .providers
            .iter()
            .filter(|(id, l)| l.built_from.is_some() && !accounts.iter().any(|a| &a.id() == *id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.remove_provider(&id);
        }
        for acct in accounts {
            let id = acct.id();
            let token = match crate::providers::account_token(&acct, self.deps.secrets.as_deref()) {
                Ok(Some(t)) => t,
                // A keystore or gh hiccup keeps what runs; only a missing token stops it.
                Err(e) => {
                    tracing::warn!("could not get the token for {id}: {e}");
                    if self.provider(&id).is_none() {
                        self.state.health.insert(
                            id.clone(),
                            IntegrationHealth {
                                id: id.clone(),
                                state: HealthState::AuthFailed,
                                identity: None,
                                last_poll: None,
                                rate: None,
                                message: Some(e),
                            },
                        );
                    }
                    continue;
                }
                Ok(None) => {
                    if self
                        .providers
                        .get(&id)
                        .is_some_and(|l| l.built_from.is_some())
                    {
                        self.remove_provider(&id);
                    }
                    continue;
                }
            };
            let from = (
                acct,
                crate::providers::token_hash(&token),
                cfg.network.proxy.clone(),
            );
            match self.providers.get(&id).map(|l| &l.built_from) {
                Some(None) => continue,
                Some(Some(have)) if have == &from => continue,
                _ => {}
            }
            match factory.build(&cfg, &from.0, &token) {
                Ok(p) => self.add_provider(p, Some(from)),
                Err(e) => {
                    tracing::warn!("{id} is off: {e}");
                    self.remove_provider(&id);
                }
            }
        }
    }

    /// Fetches the identity, then polls through S3's poller (backoff, quota, jitter) until
    /// the handle is dropped.
    fn start_provider(&self, p: Arc<dyn Provider>) -> Option<PollerHandle> {
        self.fetch_identity(p.clone());
        let every = self.deps.options.poll_every?;
        let id = p.id();
        let mut all = self.tracked.subscribe();
        let (mine_tx, mine_rx) = watch::channel(tracked_for(&all.borrow_and_update(), &id));
        let (out_tx, out_rx) = flume::unbounded::<PollUpdate>();
        let cfg = PollerConfig {
            interval: every,
            ..PollerConfig::default()
        };
        let (started_tx, started_rx) = flume::unbounded();
        let handle = poller::spawn_reporting(p, cfg, mine_rx, out_tx, Some(started_tx));
        let started = self.tx.clone();
        tokio::spawn(async move {
            while let Ok((id, round)) = started_rx.recv_async().await {
                if started.send(Internal::PollStarted(id, round)).is_err() {
                    break;
                }
            }
        });
        // Hands this provider its share of what is tracked, until the poller stops.
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = all.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let t = tracked_for(&all.borrow_and_update(), &id);
                        mine_tx.send_if_modified(|m| std::mem::replace(m, t.clone()) != t);
                    }
                    _ = mine_tx.closed() => break,
                }
            }
        });
        let tx = self.tx.clone();
        tokio::spawn(async move {
            while let Ok(u) = out_rx.recv_async().await {
                if tx.send(Internal::Polled(u.health)).is_err() {
                    break;
                }
                if !u.events.is_empty() && tx.send(Internal::Integration(u.events)).is_err() {
                    break;
                }
            }
        });
        Some(handle)
    }

    /// A merge nobody confirms within ten minutes is refused, so its caller gets an answer.
    fn expire_confirms(&mut self, now: Timestamp) {
        let cutoff = now - chrono::Duration::minutes(10);
        let old: Vec<String> = self
            .confirms
            .iter()
            .filter(|(_, c)| c.4 < cutoff)
            .map(|(id, _)| id.clone())
            .collect();
        for id in old {
            if let Some((_, _, _, reply, _)) = self.confirms.remove(&id) {
                let msg = "The merge was not confirmed in time";
                let _ = reply.send(Err(EngineError::new(ErrorCode::Denied, msg)));
            }
        }
        // An API call nobody answers is denied after two minutes.
        let cutoff = now - chrono::Duration::minutes(2);
        let late: Vec<String> = self
            .approvals
            .iter()
            .filter(|(_, a)| a.asked < cutoff)
            .map(|(id, _)| id.clone())
            .collect();
        for id in late {
            if let Some(a) = self.approvals.remove(&id) {
                let msg = "Nobody allowed this call in the pabrica window in time";
                let _ = a.reply.send(Err(EngineError::new(ErrorCode::Denied, msg)));
            }
        }
        self.allowed.retain(|_, until| *until > now);
    }

    fn fetch_identity(&self, p: Arc<dyn Provider>) {
        let tx = self.tx.clone();
        tokio::spawn(async move {
            if let Ok(me) = p.identity().await {
                let _ = tx.send(Internal::Identity(me));
            }
        });
    }

    fn knows_me_on(&self, id: &ProviderId) -> bool {
        self.state.identities.iter().any(|i| &i.provider == id)
    }

    /// Places events. Without my identity, "is it mine?" has no answer, so an event of a
    /// running provider that has none waits while the identity is fetched again.
    fn integration(&mut self, evs: Vec<IntegrationEvent>) {
        let now = self.now();
        self.state.batch_mentions.clear();
        let mut missing: Vec<ProviderId> = Vec::new();
        for e in evs {
            let provider = match &e.target {
                EntityRef::Pr(pr) => Some(pr.provider.clone()),
                EntityRef::WorkItem(wi) => Some(wi.provider.clone()),
                _ => None,
            };
            let unknown = match &provider {
                Some(p) => self.providers.contains_key(p) && !self.knows_me_on(p),
                None => self.state.identities.is_empty() && !self.providers.is_empty(),
            };
            if unknown {
                let ids = match provider {
                    Some(p) => vec![p],
                    None => self.providers.keys().cloned().collect(),
                };
                for p in ids {
                    if !missing.contains(&p) {
                        missing.push(p);
                    }
                }
                self.held.push(e);
            } else {
                // Logged here, not above: held events come back through this loop.
                let from = provider.unwrap_or_else(|| ProviderId("unknown".into()));
                let logged = crate::actions::integration(&e, from);
                self.state.out.changes.push(Change::Action(logged));
                self.state.on_integration(e, now);
            }
        }
        for id in missing {
            if let Some(p) = self.provider(&id) {
                self.fetch_identity(p);
            }
        }
    }

    fn internal(&mut self, m: Internal) {
        let now = self.now();
        if let Some(a) = internal_record(&m, now) {
            self.log.record(a);
        }
        match m {
            Internal::Launched {
                session,
                workspace,
                handle,
                effort,
            } => {
                if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session) {
                    s.effort = effort;
                }
                self.launched(session, workspace, handle, now)
            }
            Internal::LaunchFailed { session, error } => {
                self.state.session_failed(&session, error, now);
            }
            // An older process of a resumed session: forget only that process (review 3, finding 6).
            Internal::Agent {
                session,
                epoch,
                pid,
                event,
            } if self.launches.get(&session) != Some(&epoch) => {
                if matches!(event, AgentEvent::Exited { .. }) {
                    forget_process(&session, pid);
                }
            }
            Internal::Gone {
                session,
                epoch,
                pid,
            } if self.launches.get(&session) != Some(&epoch) => forget_process(&session, pid),
            // A finished task's process is gone: its slot is free.
            Internal::Agent {
                session,
                pid,
                event: AgentEvent::Exited { .. },
                ..
            }
            | Internal::Gone { session, pid, .. }
                if self.state.finishing.remove(&session) =>
            {
                self.controls.remove(&session);
                forget_process(&session, pid);
                self.state.revoke_token(&session);
            }
            // The stopped headless process of a session the human took over.
            Internal::Agent { session, pid, .. } | Internal::Gone { session, pid, .. }
                if self.state.is_interactive(&session) =>
            {
                self.controls.remove(&session);
                forget_process(&session, pid);
            }
            Internal::Agent {
                session,
                pid,
                event,
                ..
            } => {
                if matches!(event, AgentEvent::Exited { .. }) {
                    self.controls.remove(&session);
                    forget_process(&session, pid);
                    self.state.revoke_token(&session);
                }
                let event = self.hide_verify_secrets(&session, event);
                if let AgentEvent::ToolUse { name, summary } = &event
                    && let Some(s) = self.state.session(&session)
                {
                    let actor = Actor::Agent {
                        agent: s.agent_id.clone(),
                        session: session.clone(),
                    };
                    let task = s.task_id.as_ref().map(|t| t.0.clone());
                    let a = crate::actions::tool_call(actor, task, name, summary, now);
                    self.state.out.changes.push(Change::Action(a));
                }
                self.state.on_agent_event(&session, event, now);
            }
            Internal::Gone { session, pid, .. } => {
                self.controls.remove(&session);
                forget_process(&session, pid);
                self.state.revoke_token(&session);
                self.state.session_gone(&session, None, now);
            }
            Internal::Integration(evs) => self.integration(evs),
            // A poll that finished as its provider was stopped is stale.
            Internal::PollStarted(id, round) if self.providers.contains_key(&id) => {
                self.set_activity(poll_key(&id), Some(poll_label(&id, &round)));
            }
            Internal::PollStarted(..) => {}
            Internal::Polled(h) if !self.providers.contains_key(&h.id) => {
                self.set_activity(poll_key(&h.id), None)
            }
            Internal::Polled(mut h) => {
                self.set_activity(poll_key(&h.id), None);
                h.identity = self
                    .state
                    .identities
                    .iter()
                    .find(|i| i.provider == h.id)
                    .map(|i| i.login.clone());
                if h.identity.is_none()
                    && let Some(p) = self.provider(&h.id)
                {
                    // The start-up fetch may have failed while polls now work.
                    self.fetch_identity(p);
                }
                self.state.on_polled(h, now);
            }
            Internal::Identity(me) => {
                self.state.identities.retain(|i| i.provider != me.provider);
                if let Some(h) = self.state.health.get_mut(&me.provider) {
                    h.identity = Some(me.login.clone());
                }
                self.state.identities.push(me);
                let held = std::mem::take(&mut self.held);
                self.integration(held);
            }
            Internal::PrDetail(d) => self.state.on_pr_detail(*d, now),
            Internal::WorkItemDetail(d) => self.state.on_work_item_detail(*d),
            Internal::CacheServed { target, fetched_at } => {
                self.revalidate(target, fetched_at, now)
            }
            Internal::Revalidated(target) => {
                self.revalidating.remove(&target);
                if let Some(id) = provider_of(&target).cloned() {
                    self.refresh_activity(&id);
                }
            }
            Internal::MarkReadyFailed { pr, error, notify } => {
                self.state.mark_ready_failed(&pr, error, notify, now);
            }
            Internal::MarkedReady(pr) => self.state.on_pr_ready(&pr, now),
            Internal::MergeQueued(pr) => self.state.on_merge_queued(&pr, now),
            Internal::PrRaised { task, result } => self.state.on_pr_raised(&task, result, now),
            Internal::WorkItemWritten { task, wi, result } => {
                self.state.on_work_item_written(&task, wi, result, now)
            }
            Internal::Pushed { row, result } => self.state.on_push(&row, result, now),
            Internal::WorkspaceKept { row, path, why } => {
                self.state.notify(
                    NotificationKind::RowClosed,
                    format!("Kept the folder of {}: {why}", row.title),
                    format!("Nothing was deleted. Save or push the work in {path}, then delete the folder."),
                    Some(EntityRef::Row(row.id.clone())),
                    vec![crate::state::open_action(EntityRef::Row(row.id.clone()))],
                    format!("kept:{}", row.id),
                    now,
                );
            }
            Internal::ShellReady {
                row,
                workspace,
                size,
                reply,
            } => {
                let r = workspace
                    .map_err(|e| EngineError::new(ErrorCode::Internal, e))
                    .and_then(|(ws, container)| {
                        let mut spec = PtySpec::shell(ws.path, size);
                        spec.env = vec![("PABRICA_ROW_ID".into(), row.to_string())];
                        spec.env.extend(ws.env);
                        spec.env.extend(container_api_env());
                        if let Some(c) = &container {
                            spec = spec.in_container(c, "bash");
                        }
                        self.start_terminal(spec, None, now)
                    });
                let _ = reply.send(r);
            }
            Internal::TakeOverReady {
                session,
                container,
                size,
                reply,
            } => {
                let r = container
                    .map_err(|e| EngineError::new(ErrorCode::Internal, e))
                    .and_then(|c| self.open_session_terminal(session, size, Some(c), now));
                let _ = reply.send(r);
            }
            Internal::Usage(u) => crate::usage::record(&mut self.state, &self.chats, u, now),
            Internal::Action(a) => self.log.record(a),
            Internal::Limits(l) => self.state.claude_limits.merge(l, now),
            Internal::TerminalGone(id) => {
                if let Some(s) = self.terminals.remove(&id).and_then(|t| t.session) {
                    self.state.hand_back(&s, now);
                }
            }
            Internal::ChatLaunched {
                chat,
                epoch,
                handle,
            } => self.chat_launched(chat, epoch, handle),
            Internal::ChatLaunchFailed { chat, epoch, error } => {
                self.chats.launch_failed(&chat, epoch, error, now);
            }
            Internal::ChatEvent { chat, epoch, event } => {
                self.chats.fresh_at = self.state.context_policy.fresh_at;
                let cfg = self.deps.config.current();
                let model = crate::chat::chat_model(&cfg.agents.chat_model);
                let effort = cfg.agents.chat_effort.map(|e| e.as_str().to_owned());
                self.chats.footer = ai_footer(&model, effort.as_deref());
                if let AgentEvent::ToolUse { name, summary } = &event {
                    let actor = Actor::AskClaude { chat: chat.clone() };
                    let a = crate::actions::tool_call(actor, None, name, summary, now);
                    self.state.out.changes.push(Change::Action(a));
                }
                self.chats.on_event(&chat, epoch, event, now)
            }
            Internal::CardPosted {
                chat,
                message,
                proposal,
                action,
                result,
                refresh,
            } => {
                if result.is_ok()
                    && let Some(pr) = refresh
                {
                    self.refresh_pr(pr);
                }
                self.chats
                    .posted(&chat, &message, &proposal, action, result);
            }
            Internal::Incidents(polled) => {
                let cfg = self.deps.config.current();
                self.state.on_pagerduty(polled, &cfg.pagerduty, now);
            }
            Internal::PollPagerDuty => {
                self.pagerduty.soon();
                self.poll_pagerduty(now);
            }
            Internal::DevopsChecked(list) => self.state.on_devops_checked(list),
            Internal::ChatGone { chat, epoch } => {
                if self
                    .chat_controls
                    .get(&chat)
                    .is_some_and(|(g, _)| *g == epoch)
                {
                    self.chat_controls.remove(&chat);
                }
                self.chats.gone(&chat, epoch, now);
            }
        }
    }

    fn launched(
        &mut self,
        session: SessionId,
        workspace: Workspace,
        handle: SessionHandle,
        now: Timestamp,
    ) {
        let wanted = self
            .state
            .session(&session)
            .is_some_and(|s| s.state == SessionState::Starting);
        let pid = handle.pid;
        if !wanted {
            // The task closed while the workspace was being prepared. The launcher registered
            // the process; it stays registered until it is gone.
            let _ = handle.control.send(AgentControl::Stop);
            let events = handle.events;
            tokio::spawn(async move {
                while events.recv_async().await.is_ok() {}
                forget_process(&session, pid);
            });
            return;
        }
        self.state.live.insert(session.clone());
        // The launcher registered it before it ran; this also covers launchers that did not.
        if let Some(pid) = pid {
            pabrica_core::AgentProcesses::shared().insert_in(session.clone(), pid, handle.group);
        }
        self.next_launch += 1;
        let epoch = self.next_launch;
        self.launches.insert(session.clone(), epoch);
        if !workspace.env.is_empty() {
            self.git_envs.insert(session.clone(), workspace.env.clone());
        }
        self.controls.insert(session.clone(), handle.control);
        let task = self.state.session_mut(&session).and_then(|s| {
            s.cwd = workspace.path.clone();
            s.updated_at = now;
            s.task_id.clone()
        });
        self.state.save_session(&session);
        let row = task.and_then(|t| self.state.task(&t).ok().map(|t| t.row_id.clone()));
        if let (Some(b), Some(r)) = (workspace.branch, row)
            && let Ok(i) = self.state.row_index(&r)
            && self.state.rows[i].branch.is_none()
        {
            self.state.rows[i].branch = Some(b);
            self.state.save_row(i);
        }
        let (tx, events) = (self.tx.clone(), handle.events);
        tokio::spawn(async move {
            while let Ok(event) = events.recv_async().await {
                let _ = tx.send(Internal::Agent {
                    session: session.clone(),
                    epoch,
                    pid,
                    event,
                });
            }
            let _ = tx.send(Internal::Gone {
                session,
                epoch,
                pid,
            });
        });
    }

    /// Prepares the workspace and starts the session in the background.
    fn launch(&mut self, mut l: Launch) {
        let deps = self.deps.clone();
        let tx = self.tx.clone();
        let lock = self.setup_lock.clone();
        let mut untrusted = self.state.untrusted(&l.row);
        let token = self.state.session_token(&l.session.id);
        // A row with a PR works on its head branch, even when the PR's detail has not arrived yet (review 2, finding 4).
        let pr_source = l
            .row
            .pr
            .clone()
            .filter(|_| l.row.branch.is_none() && l.row.kind != RowKind::PrReview)
            .and_then(|pr| {
                let me = self.state.me_on(&pr.provider).login;
                Some((self.provider(&pr.provider)?, pr, me))
            });
        let clone = self.state.agent_clones.get(&l.session.agent_id).cloned();
        tokio::spawn(async move {
            let cfg = deps.config.current();
            let repo = l.row.repo.as_ref().and_then(|r| cfg.repo(r)).cloned();
            let ws = {
                // Two tasks of one row must not race to create its worktree.
                let _g = lock.lock().await;
                if let Some((p, pr, me)) = pr_source {
                    match p.pr_detail(&pr, false).await {
                        Ok(d) => {
                            // A PR first seen here may be someone else's: its checkout must be safe already.
                            untrusted |= !me.is_empty() && !me.eq_ignore_ascii_case(&d.author);
                            l.row.branch = crate::state::pr_branch(l.row.kind, Some(&d.snapshot));
                            let _ = tx.send(Internal::PrDetail(Box::new(d)));
                        }
                        Err(e) => tracing::warn!("PR {pr} detail before launch: {e}"),
                    }
                }
                deps.workspaces
                    .ensure(&l.row, repo.as_ref(), untrusted, clone.as_deref())
                    .await
            };
            let fail = |error: String| Internal::LaunchFailed {
                session: l.session.id.clone(),
                error,
            };
            let workspace = match ws {
                Ok(w) => w,
                Err(e) => {
                    let _ = tx.send(fail(e.to_string()));
                    return;
                }
            };
            let container = match in_container(repo.as_ref(), &workspace.path, untrusted).await {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(fail(e));
                    return;
                }
            };
            let effort = cfg
                .agents
                .effort
                .get(&l.task.kind)
                .map(|e| e.as_str().to_owned());
            let sandboxed = untrusted || l.task.kind == TaskKind::TriageComment;
            // Someone else's code: the task's skill comes alone, in a plugin built for this session.
            let skill = cfg.agents.skills.get(&l.task.kind).filter(|_| sandboxed);
            let skill_plugin = skill.and_then(|s| {
                let out = std::env::temp_dir()
                    .join("pabrica-skills")
                    .join(l.session.id.as_str());
                pabrica_agents::build_skill_plugin(&pabrica_agents::skills_root()?, s, &out)
                    .ok()
                    .flatten()
            });
            let prompt = match (skill, &skill_plugin) {
                (Some(s), Some(_)) => pabrica_agents::sandbox_skill(l.prompt.clone(), s),
                _ => l.prompt.clone(),
            };
            let spec = SessionSpec {
                container,
                session: l.session.id.clone(),
                resume: l.resume.clone(),
                cwd: workspace.path.clone(),
                model: l.session.model.clone(),
                effort: effort.clone(),
                prompt,
                system_append: match &workspace.brief {
                    Some(b) => format!("{}\n\n{b}", pabrica_agents::system_rules(&l.task)),
                    None => pabrica_agents::system_rules(&l.task),
                },
                permission_mode: permission_mode(&cfg.agents.permission_mode),
                // Triage only reads: the untrusted flags give it read tools and never acceptEdits.
                untrusted: sandboxed,
                skill_plugin,
                allowed_tools: [
                    pabrica_agents::task_agent_tools(),
                    cfg.allowed_tools(l.row.repo.as_ref()),
                ]
                .concat(),
                env: vec![
                    ("PABRICA_TASK_ID".into(), l.task.id.0.clone()),
                    ("PABRICA_ROW_ID".into(), l.row.id.0.clone()),
                    ("PABRICA_SESSION_ID".into(), l.session.id.0.clone()),
                    ("PABRICA_SESSION_TOKEN".into(), token),
                ]
                .into_iter()
                .chain(container_api_env())
                .chain(crate::verify::verify_secret_env(
                    l.task.kind,
                    &cfg.verification.environments,
                    deps.secrets.as_deref(),
                ))
                .chain(workspace.env.iter().cloned())
                .chain(deps.options.agent_env.iter().cloned())
                .collect(),
            };
            let msg = match deps.driver.start(spec).await {
                Ok(handle) => Internal::Launched {
                    session: l.session.id.clone(),
                    workspace,
                    handle,
                    effort,
                },
                Err(e) => fail(e.to_string()),
            };
            let _ = tx.send(msg);
        });
    }

    /// Runs after every message: reminders, the scheduling pass, then the outbox.
    async fn after(&mut self) {
        let now = self.now();
        self.state.fire_reminders(now);
        self.state.wake_tasks(now);
        self.expire_confirms(now);
        self.refresh_pools();
        let (picked, skips) = self.state.plan_explained();
        self.log_plan(&picked, skips, now);
        let launches: Vec<Launch> = picked
            .iter()
            .filter_map(|a| self.state.begin(a, now))
            .collect();
        // Save "started" before any process starts, so a crash never leaves one unrecorded.
        self.flush().await;
        for l in launches {
            self.launch(l);
        }
    }

    /// Logs each task the scheduler starts, and each new reason a ready task waits.
    fn log_plan(
        &mut self,
        picked: &[crate::Assignment],
        skips: Vec<crate::scheduler::Skip>,
        now: Timestamp,
    ) {
        for a in picked {
            let p = serde_json::json!({ "agent": a.agent, "model": a.model });
            let r = crate::actions::system(
                ActionKind::StateChange,
                "scheduler.pick",
                Some(a.task.to_string()),
                p,
                now,
            );
            self.log.record(r);
        }
        let skips: HashMap<TaskId, &'static str> = skips.into_iter().collect();
        for (task, why) in &skips {
            if self.last_skips.get(task) != Some(why) {
                let p = serde_json::json!({ "reason": why });
                let r = crate::actions::system(
                    ActionKind::StateChange,
                    "scheduler.wait",
                    Some(task.to_string()),
                    p,
                    now,
                );
                self.log.record(r);
            }
        }
        self.last_skips = skips;
    }

    /// Clone pools for the scheduler: free clones per repo and the rows that hold one.
    fn refresh_pools(&mut self) {
        let cfg = self.deps.config.current();
        let open: std::collections::HashSet<RowId> = self
            .state
            .rows
            .iter()
            .filter(|r| r.is_open())
            .map(|r| r.id.clone())
            .collect();
        self.state.pools = cfg
            .repos
            .iter()
            .filter_map(|r| Some((r.id.clone(), self.deps.workspaces.pool(r, &open)?)))
            .collect();
    }

    async fn flush(&mut self) {
        self.flush_chats();
        if self.state.pending_prompt != self.saved_prompts {
            self.saved_prompts = self.state.pending_prompt.clone();
            let v = serde_json::to_value(&self.saved_prompts).unwrap_or_default();
            self.state.kv(crate::state::kv::PENDING_PROMPTS, v);
        }
        let mut out = std::mem::take(&mut self.state.out);
        let now = self.now();
        let changes = std::mem::take(&mut out.changes);
        let mut saved = Vec::with_capacity(changes.len());
        for c in changes {
            match c {
                // Log lines go to the action log writer, off this loop.
                Change::Action(a) => self.log.record(a),
                c => {
                    for a in crate::actions::change(&c, &mut self.seen, now) {
                        self.log.record(a);
                    }
                    saved.push(c);
                }
            }
        }
        if !saved.is_empty()
            && let Err(e) = self.deps.store.apply(saved).await
        {
            tracing::error!("could not save engine state: {e}");
            let a = crate::actions::system(
                ActionKind::Notice,
                "store.error",
                None,
                serde_json::json!({ "error": e.to_string() }),
                now,
            );
            self.log.record(a);
        }
        for e in out.effects {
            self.log.record(crate::actions::effect(&e, now));
            self.effect(e);
        }
        for ev in coalesce(out.events) {
            self.bus.publish(ev);
        }
        let orch = self.state.orchestrator();
        if self.last_orch.as_ref() != Some(&orch) {
            self.last_orch = Some(orch.clone());
            self.bus.publish(Event::OrchestratorChanged { state: orch });
        }
        let next = tracked(&self.state);
        self.tracked.send_if_modified(|t| {
            let changed = *t != next;
            *t = next;
            changed
        });
    }

    fn effect(&mut self, e: Effect) {
        match e {
            Effect::Control(s, msg) => {
                let stop = msg.ends_session();
                if let Some(c) = self.controls.get(&s) {
                    let _ = c.send(msg);
                }
                if stop {
                    self.controls.remove(&s);
                    self.state.live.remove(&s);
                }
            }
            Effect::RemoveWorkspace(row) => {
                let (deps, tx) = (self.deps.clone(), self.tx.clone());
                let untrusted = self.state.untrusted(&row);
                let merged = row
                    .pr
                    .as_ref()
                    .and_then(|p| self.state.pr_snapshot(p))
                    .is_some_and(|s| s.state == PrState::Merged);
                tokio::spawn(async move {
                    let cfg = deps.config.current();
                    let repo = row.repo.as_ref().and_then(|r| cfg.repo(r)).cloned();
                    match deps
                        .workspaces
                        .remove(&row, repo.as_ref(), merged, untrusted)
                        .await
                    {
                        Ok(()) => {}
                        Err(crate::WorkspaceError::Kept { path, why }) => {
                            let row = Box::new(row);
                            let _ = tx.send(Internal::WorkspaceKept { row, path, why });
                        }
                        Err(e) => {
                            tracing::warn!("could not remove the workspace of {}: {e}", row.id)
                        }
                    }
                });
            }
            Effect::PushBranch(row) => {
                let (deps, tx) = (self.deps.clone(), self.tx.clone());
                let untrusted = self.state.untrusted(&row);
                tokio::spawn(async move {
                    let cfg = deps.config.current();
                    let repo = row.repo.as_ref().and_then(|r| cfg.repo(r)).cloned();
                    let result = deps.workspaces.push(&row, repo.as_ref(), untrusted).await;
                    let result = result.map_err(|e| e.to_string());
                    let _ = tx.send(Internal::Pushed {
                        row: row.id,
                        result,
                    });
                });
            }
            Effect::Toast(n) => {
                let notifier = self.deps.notifier.clone();
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = notifier.show(&n) {
                        tracing::warn!("{e}");
                    }
                });
            }
            Effect::Provider(action) => {
                let pr = action.pr().clone();
                if let Some(p) = self.provider(&pr.provider) {
                    let tx = self.tx.clone();
                    let ready = matches!(action, ProviderAction::MarkReady(_));
                    tokio::spawn(async move {
                        match p.act(action).await {
                            Err(e) => {
                                tracing::warn!("provider action on {pr} failed: {e}");
                                if ready {
                                    let error = e.to_string();
                                    let _ = tx.send(Internal::MarkReadyFailed {
                                        pr,
                                        error,
                                        notify: true,
                                    });
                                }
                            }
                            Ok(_) if ready => {
                                let _ = tx.send(Internal::MarkedReady(pr));
                            }
                            Ok(_) => {}
                        }
                    });
                } else {
                    let error = format!("no signed-in account for {}", pr.provider);
                    self.state
                        .mark_ready_failed(&pr, error, false, self.deps.clock.now());
                }
            }
            Effect::RaisePr {
                task,
                row,
                title,
                body,
            } => {
                let (deps, tx) = (self.deps.clone(), self.tx.clone());
                let untrusted = self.state.untrusted(&row);
                let providers: HashMap<ProviderId, Arc<dyn Provider>> = self
                    .providers
                    .iter()
                    .map(|(id, l)| (id.clone(), l.provider.clone()))
                    .collect();
                tokio::spawn(async move {
                    let cfg = deps.config.current();
                    let raised = crate::raise::raise_pr(
                        deps.workspaces.as_ref(),
                        &cfg,
                        &providers,
                        &row,
                        untrusted,
                        title,
                        body,
                    )
                    .await;
                    if let Some(pushed) = raised.pushed {
                        let _ = tx.send(Internal::Pushed {
                            row: row.id.clone(),
                            result: pushed,
                        });
                    }
                    let _ = tx.send(Internal::PrRaised {
                        task,
                        result: raised.result,
                    });
                });
            }
            Effect::AnswerMention {
                wi,
                comment_id,
                excerpt,
                url,
                yolo,
            } => {
                let now = self.deps.clock.now();
                let target = EntityRef::WorkItem(wi);
                if let Err(e) =
                    self.chats
                        .answer_mention(target, &comment_id, &excerpt, &url, yolo, now)
                {
                    tracing::warn!("could not ask Claude about @claude comment {comment_id}: {e}");
                }
                // Effects run after this round's chat flush: start the chat now.
                self.flush_chats();
            }
            Effect::WriteWorkItem { task, wi, draft } => {
                let tx = self.tx.clone();
                let Some(p) = self.provider(&wi.provider) else {
                    let result = Err(format!("no signed-in account for {}", wi.provider));
                    self.state
                        .on_work_item_written(&task, wi, result, self.deps.clock.now());
                    return;
                };
                tokio::spawn(async move {
                    let result = p
                        .update_work_item(&wi, &draft)
                        .await
                        .map_err(|e| e.to_string());
                    let _ = tx.send(Internal::WorkItemWritten { task, wi, result });
                });
            }
            Effect::FetchPr(pr) => self.fetch_pr(pr, false, None),
            Effect::FetchWorkItem(wi) => {
                if let Some(p) = self.provider(&wi.provider) {
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        if let Ok(d) = p.work_item_detail(&wi, false).await {
                            let served = cache_served(&d, wi);
                            let _ = tx.send(Internal::WorkItemDetail(Box::new(d)));
                            if let Some(m) = served {
                                let _ = tx.send(m);
                            }
                        }
                    });
                }
            }
        }
    }

    /// Polls one PR now: its events go in as a poll's would, then the pane gets fresh detail.
    fn refresh_pr(&self, pr: PrRef) {
        let Some(p) = self.provider(&pr.provider) else {
            return;
        };
        let tx = self.tx.clone();
        tokio::spawn(async move {
            match p.refresh_pr(&pr).await {
                Ok(evs) if !evs.is_empty() => {
                    let _ = tx.send(Internal::Integration(evs));
                }
                Ok(_) | Err(ProviderError::Unsupported) => {}
                Err(e) => tracing::warn!("pr.refresh {pr}: {e}"),
            }
            if let Ok(d) = p.pr_detail(&pr, true).await {
                let _ = tx.send(Internal::PrDetail(Box::new(d)));
            }
        });
    }

    fn fetch_pr(&self, pr: PrRef, fresh: bool, reply: Option<ReplyTx>) {
        let Some(p) = self.provider(&pr.provider) else {
            if let Some(r) = reply {
                let _ = r.send(Err(EngineError::not_found(format!(
                    "provider {}",
                    pr.provider
                ))));
            }
            return;
        };
        let tx = self.tx.clone();
        tokio::spawn(async move {
            match p.pr_detail(&pr, fresh).await {
                Ok(d) => {
                    let served = d.from_cache.then(|| Internal::CacheServed {
                        target: EntityRef::Pr(pr.clone()),
                        fetched_at: d.fetched_at,
                    });
                    let _ = tx.send(Internal::PrDetail(Box::new(d.clone())));
                    if let Some(r) = reply {
                        let _ = r.send(Ok(Reply::Pr(Box::new(d))));
                    }
                    if let Some(m) = served {
                        let _ = tx.send(m);
                    }
                }
                Err(e) => {
                    if let Some(r) = reply {
                        let _ = r.send(Err(remote(e)));
                    }
                }
            }
        });
    }

    /// The demo window's commands (U6). Refused unless this engine runs the demo profile.
    fn demo(&mut self, cmd: DemoCommand, now: Timestamp) -> Result<Reply, EngineError> {
        let Some(kit) = self.deps.demo.clone() else {
            return Err(EngineError::new(
                ErrorCode::Forbidden,
                "demo only works in the --demo profile",
            ));
        };
        match cmd {
            DemoCommand::Event { row, kind } => {
                let row = self.state.row(&row)?.clone();
                let target = match (&kind, &row.pr, &row.work_item) {
                    (EventKind::WorkItemChanged { .. }, _, Some(wi)) | (_, None, Some(wi)) => {
                        EntityRef::WorkItem(wi.clone())
                    }
                    (_, Some(pr), _) => EntityRef::Pr(pr.clone()),
                    _ => {
                        return Err(EngineError::new(
                            ErrorCode::InvalidParams,
                            format!("\"{}\" has no PR or work item", row.title),
                        ));
                    }
                };
                let provider = match &target {
                    EntityRef::WorkItem(wi) => wi.provider.clone(),
                    EntityRef::Pr(pr) => pr.provider.clone(),
                    _ => unreachable!("the target is a PR or a work item"),
                };
                // The demo has no accounts, so it says who "me" is, as a provider would.
                if !self.knows_me_on(&provider) {
                    self.internal(Internal::Identity(Identity {
                        provider,
                        login: crate::sim::DEMO_LOGIN.into(),
                        display_name: Some("Me (demo)".into()),
                    }));
                }
                self.integration(vec![IntegrationEvent::new(target, kind, now)]);
                Ok(Reply::Ok)
            }
            DemoCommand::Agents { simulated } => {
                kit.agents.set_simulated(simulated);
                Ok(Reply::Ok)
            }
            DemoCommand::Agent { task, act } => kit
                .agents
                .act(&task, act)
                .map(|()| Reply::Ok)
                .map_err(|e| EngineError::new(ErrorCode::NotFound, e)),
            DemoCommand::AutoPlay { secs } => {
                kit.agents.set_autoplay(secs);
                Ok(Reply::Ok)
            }
            // The loop schedules after every command, so this one only has to arrive.
            DemoCommand::Tick => {
                self.on_tick(now);
                Ok(Reply::Ok)
            }
            DemoCommand::FireDue => {
                if let Some(at) = self.next_due(now) {
                    kit.clock.jump_to(at + chrono::Duration::seconds(1));
                }
                Ok(Reply::Ok)
            }
            DemoCommand::Status => Ok(Reply::Demo(Box::new(self.demo_status(&kit)))),
            DemoCommand::Incident { incident } => {
                let cfg = self.deps.config.current();
                self.state
                    .on_incidents(vec![*incident], false, &cfg.pagerduty, now);
                Ok(Reply::Ok)
            }
            DemoCommand::Limits { limits } => {
                self.state.claude_limits.merge(limits, now);
                Ok(Reply::Ok)
            }
        }
    }

    /// The next reminder, snoozed task or snoozed notification after `now`.
    fn next_due(&self, now: Timestamp) -> Option<Timestamp> {
        let s = &self.state;
        let reminders = s
            .reminders
            .iter()
            .filter(|r| r.fired_at.is_none())
            .filter_map(|r| {
                r.snoozed_until.or(match r.when {
                    ReminderWhen::At { at } => Some(at),
                    ReminderWhen::BeforeDue { minutes } => {
                        let todo = s.todos.iter().find(|t| t.id == r.todo_id)?;
                        Some(todo.due_at? - chrono::Duration::minutes(minutes.into()))
                    }
                })
            });
        s.task_snoozes
            .values()
            .chain(s.snoozed.values())
            .copied()
            .chain(reminders)
            .filter(|t| *t > now)
            .min()
    }

    fn demo_status(&self, kit: &crate::sim::DemoKit) -> DemoStatus {
        let o = self.state.orchestrator();
        let running = self
            .state
            .live
            .iter()
            .filter_map(|id| self.state.session(id))
            .filter_map(|s| {
                let task = self.state.task(s.task_id.as_ref()?).ok()?;
                let agent = self.state.agents.iter().find(|a| a.id == s.agent_id);
                Some(DemoRunning {
                    agent: agent.map_or_else(|| s.agent_id.0.clone(), |a| a.name.clone()),
                    task: task.id.clone(),
                    task_title: task.title.clone(),
                    row_title: self
                        .state
                        .row(&task.row_id)
                        .map(|r| r.title.clone())
                        .unwrap_or_default(),
                    simulated: kit.agents.runs(&task.id),
                })
            })
            .collect();
        DemoStatus {
            simulated: kit.agents.simulated(),
            autoplay_secs: kit.agents.autoplay(),
            clock_offset_secs: kit.clock.offset().num_seconds(),
            paused: o.paused,
            max_parallel_agents: o.max_parallel_agents,
            running,
        }
    }

    /// Why a socket client may not send `command`, if it may not (review finding 3).
    fn ui_only(&self, command: &Command) -> Option<String> {
        if command.ui_only() {
            return Some(format!(
                "{} only works from the pabrica window, not the API",
                command.method()
            ));
        }
        // Typing into a local shell runs anything: the window only (the user's ask, 2026-12-20).
        if let Command::TerminalInput { id, .. }
        | Command::TerminalResize { id, .. }
        | Command::TerminalClose { id } = command
            && self.terminals.get(id).is_some_and(|t| t.local)
        {
            return Some(format!(
                "{} on a local terminal only works from the pabrica window",
                command.method()
            ));
        }
        let task = match command {
            Command::TaskClose { id, .. }
            | Command::TaskComplete { id, .. }
            | Command::TaskUpdate { id, .. }
            | Command::TaskReopen { id, .. }
            | Command::TaskSnooze { id, .. }
            | Command::TaskAssign { id, .. }
            | Command::TaskMove { id, .. }
            | Command::TaskTriage { id, .. } => self.state.task(id).ok()?,
            _ => return None,
        };
        matches!(
            task.kind,
            TaskKind::HumanReview | TaskKind::Signoff | TaskKind::Merge
        )
        .then(|| {
            format!(
                "{} on a {} task only works from the pabrica window",
                command.method(),
                task.kind.label()
            )
        })
    }

    /// Why an agent session may not send `command`: a write about another task or row (review 2, finding 2).
    fn foreign(&self, session: Option<&SessionId>, command: &Command) -> Option<String> {
        let task = session
            .and_then(|s| self.state.session(s))
            .and_then(|s| s.task_id.as_ref())
            .and_then(|t| self.state.task(t).ok())?;
        let params = serde_json::to_value(command).ok()?.get("params").cloned();
        let own = params.is_none_or(|p| crate::events::own_target(&p, task));
        let method = command.method();
        if agent_may_not(command) {
            return Some(format!("{method} does not work from an agent session"));
        }
        if !command.writes()
            && let Ok(row) = self.state.row(&task.row_id)
            && self.state.untrusted(row)
            && !crate::events::untrusted_read_ok(command, task, row)
        {
            return Some(format!(
                "{method} does not work from a review of someone else's code"
            ));
        }
        (command.writes() && !own).then(|| {
            format!(
                "{} from an agent session may only touch its own task {}",
                command.method(),
                task.id
            )
        })
    }

    /// `decision.add` from a task session defaults `made_by` and `task_id` to that session's.
    /// A task an agent session creates is the agent's, and waits for the agent's own task, so a
    /// Prompt row's planner finishes creating tasks before any of them starts.
    fn decision_defaults(&self, command: Command, session: Option<&SessionId>) -> Command {
        let s = session.and_then(|s| self.state.session(s));
        let command = match command {
            Command::TaskCreate(mut t) if session.is_some() => {
                // A session's task is always the agent's: an Event origin would reply on a thread (S7).
                t.origin = TaskOrigin::Agent;
                if let Some(own) = s.and_then(|s| s.task_id.clone())
                    && !t.depends_on.contains(&own)
                {
                    t.depends_on.push(own);
                }
                Command::TaskCreate(t)
            }
            c => c,
        };
        let Command::DecisionAdd(mut d) = command else {
            return command;
        };
        if let Some(s) = s {
            d.made_by.get_or_insert_with(|| s.agent_id.clone());
            if d.task_id.is_none() {
                d.task_id = s.task_id.clone();
            }
        }
        Command::DecisionAdd(d)
    }

    /// Answers one request and logs it with who sent it. Logging never changes the answer.
    async fn command(&mut self, mut env: Envelope) {
        let actor = self.actor_of(&env);
        if let Command::ActionsRecordMany { items } = &env.command {
            let now = self.now();
            for i in items {
                self.log.record(crate::actions::item(i, actor.clone(), now));
            }
        }
        let Some(draft) = crate::actions::draft(&env.command, actor, self.now()) else {
            return self.command_checked(env).await;
        };
        if crate::actions::COUNTED.contains(&draft.name.as_str()) {
            let bytes = match &env.command {
                Command::TerminalInput { bytes, .. } => bytes.len() as u64,
                _ => 0,
            };
            self.log
                .count(draft, bytes, crate::action_sink::COUNT_WINDOW);
            return self.command_checked(env).await;
        }
        let (tx, rx) = flume::bounded(1);
        let reply = std::mem::replace(&mut env.reply, tx);
        self.command_checked(env).await;
        match rx.try_recv() {
            Ok(r) => {
                let a = crate::actions::finish(draft, &r);
                self.log.record(a);
                let _ = reply.send(r);
            }
            // Answered later (a confirm, a shell, a clone): log it when the answer comes.
            Err(_) => {
                let internal = self.tx.clone();
                tokio::spawn(async move {
                    let r = rx
                        .recv_async()
                        .await
                        .unwrap_or_else(|_| Err(EngineError::new(ErrorCode::Stopped, "no answer")));
                    let _ = internal.send(Internal::Action(crate::actions::finish(draft, &r)));
                    let _ = reply.send(r);
                });
            }
        }
    }

    /// Who sent `env`: me in the window, an agent or chat by its session, or an API client.
    fn actor_of(&self, env: &Envelope) -> Actor {
        let claimed = self
            .state
            .claimed_session(env.session.as_ref(), env.token.as_deref());
        match (claimed, env.origin) {
            (Ok(Some(s)), _) => match self.chats.by_session(&s) {
                Some(chat) => Actor::AskClaude { chat },
                None => Actor::Agent {
                    agent: self
                        .state
                        .session(&s)
                        .map(|x| x.agent_id.clone())
                        .unwrap_or_else(|| AgentId("unknown".into())),
                    session: s,
                },
            },
            (Ok(None), Origin::Ui) => Actor::Me,
            _ => Actor::Api {
                connection: env.connection,
            },
        }
    }

    async fn command_checked(&mut self, env: Envelope) {
        let Envelope {
            command,
            origin,
            session,
            token,
            connection,
            reply,
        } = env;
        let session = match self
            .state
            .claimed_session(session.as_ref(), token.as_deref())
        {
            Ok(s) => s,
            Err(why) => {
                let _ = reply.send(Err(EngineError::new(ErrorCode::Forbidden, why)));
                return;
            }
        };
        // `R7`/`T42` become full ids once, here, before any check reads them.
        let command = match self
            .state
            .resolve_short_refs(command)
            .and_then(|c| pabrica_core::check_params(&c).map(|()| c))
        {
            Ok(c) => c,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let refused = (origin == Origin::Socket && !socket_acts_as_window())
            .then(|| self.ui_only(&command))
            .flatten()
            .or_else(|| self.foreign(session.as_ref(), &command))
            .or_else(|| {
                // Images are fetched with my token: never for an agent or a chat (review 3, finding 4).
                (session.is_some() && matches!(command, Command::ImageGet { .. }))
                    .then(|| "image.get does not work from an agent session or a chat".to_owned())
            })
            .or_else(|| {
                let s = session.as_ref()?;
                self.chats.refuses(s, &command)
            })
            .or_else(|| {
                // Only I switch YOLO on or off, never an agent or a chat (U9).
                let sets = match &command {
                    Command::RowUpdate { patch, .. } => patch.yolo.is_some(),
                    Command::RowCreate(new) => new.yolo,
                    _ => false,
                };
                (session.is_some() && sets)
                    .then(|| "an agent session may not switch YOLO mode".to_owned())
            })
            .or_else(|| match &command {
                Command::TaskCreate(t) if session.is_some() => session_may_not_create(t),
                _ => None,
            });
        if let Some(why) = refused {
            let _ = reply.send(Err(EngineError::new(ErrorCode::Forbidden, why)));
            return;
        }
        let command = self.decision_defaults(command, session.as_ref());
        let now = self.now();
        // A socket client without a session token may be an agent's escaped child (WMI, Task
        // Scheduler, COM), so trust-sensitive writes wait for my OK in the window (DECISIONS C7).
        if origin == Origin::Socket
            && !socket_acts_as_window()
            && session.is_none()
            && let Some(what) = self.needs_approval(&command)
            && !connection.is_some_and(|c| self.allowed.get(&c).is_some_and(|t| *t > now))
        {
            let id = NotificationId::new().0;
            self.bus.publish(Event::ConfirmRequest {
                id: id.clone(),
                title: format!("An API client wants to {what}"),
                command: Box::new(command.clone()),
                per_connection: connection.is_some(),
            });
            self.approvals.insert(
                id,
                Approval {
                    command,
                    connection,
                    reply,
                    asked: now,
                },
            );
            return;
        }
        self.execute(command, reply).await;
    }

    /// Runs the commands I allowed since the last message.
    async fn run_approved(&mut self) {
        for (command, reply) in std::mem::take(&mut self.approved) {
            self.execute(command, reply).await;
        }
    }

    /// What a write from a socket client without a token would do, when it needs my OK: config,
    /// secrets, terminals, and any write to a task or row a running agent session owns.
    fn needs_approval(&self, command: &Command) -> Option<String> {
        let method = command.method();
        let params = serde_json::to_value(command)
            .ok()
            .and_then(|v| v.get("params").cloned())
            .unwrap_or_default();
        let s = |k: &str| params.get(k).and_then(serde_json::Value::as_str);
        if method.starts_with("secret.") && command.writes() {
            return Some(format!("{method} {}", s("key").unwrap_or("")));
        }
        if command.access() == Access::Confirm {
            let mut p = params.to_string();
            if method == "terminal.input" {
                p = "(keystrokes)".into();
            }
            return Some(format!("{method} {}", short_text(&p, 160)));
        }
        if !command.writes() {
            return None;
        }
        let task = s("task_id").or_else(|| method.starts_with("task.").then(|| s("id")).flatten());
        let row = s("row_id").or_else(|| method.starts_with("row.").then(|| s("id")).flatten());
        let owned = self
            .state
            .live
            .iter()
            .filter_map(|id| self.state.session(id)?.task_id.as_ref())
            .filter_map(|t| self.state.task(t).ok())
            .find(|t| task == Some(t.id.0.as_str()) || row == Some(t.row_id.0.as_str()))?;
        Some(format!(
            "{method} on \"{}\", which an agent is working on",
            owned.title
        ))
    }

    /// Runs a command that passed every check.
    async fn execute(&mut self, command: Command, reply: ReplyTx) {
        let now = self.now();
        use Command::*;
        let result: Result<Reply, EngineError> = match command {
            Demo(cmd) => self.demo(cmd, now),
            Search(q) => {
                let mut hits: Vec<SearchHit> =
                    short_ref_hit(&q, &self.state.rows, &self.state.tasks)
                        .into_iter()
                        .collect();
                hits.extend(self.state.link_hits(&q));
                hits.extend(match self.deps.store.search(&q).await {
                    Ok(Some(found)) => found,
                    _ => self.state.search_local(&q),
                });
                Ok(Reply::SearchHits(hits))
            }
            SearchRemote { text, providers } => {
                let ps: Vec<Arc<dyn Provider>> = self
                    .providers
                    .iter()
                    .filter(|(id, _)| providers.is_empty() || providers.contains(id))
                    .map(|(_, l)| l.provider.clone())
                    .collect();
                tokio::spawn(async move {
                    let all = futures::future::join_all(ps.iter().map(|p| p.search(&text))).await;
                    let hits = all.into_iter().filter_map(Result::ok).flatten().collect();
                    let _ = reply.send(Ok(Reply::RemoteHits(hits)));
                });
                return;
            }
            SessionTranscript { id, after } => self
                .deps
                .store
                .transcript(&id, after)
                .await
                .map(Reply::Transcript)
                .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string())),
            PrGet { pr, fresh } => return self.fetch_pr(pr, fresh, Some(reply)),
            PrRefresh { pr } => {
                self.refresh_pr(pr);
                Ok(Reply::Ok)
            }
            PrRefreshAll => {
                for p in self.providers.values() {
                    p.provider.make_all_due();
                    if let Some(h) = &p.poll {
                        h.refresh_now();
                    }
                }
                Ok(Reply::Ok)
            }
            PrMarkReady { pr } => {
                // The UI sends `task.close` then `pr.mark_ready`; the second must not act again.
                if !self.state.needs_mark_ready(&pr) {
                    Ok(Reply::Ok)
                } else {
                    if self.provider(&pr.provider).is_some() {
                        self.state.marked_ready.insert(pr.clone());
                    }
                    return self.act(ProviderAction::MarkReady(pr), reply, None);
                }
            }
            PrMerge { pr, method } => {
                // Only the human merges (D11), only the head they approved, after an `app.confirm`.
                let sha = match self.state.approved_merge_sha(&pr, now) {
                    Ok(sha) => sha,
                    Err(e) => {
                        let _ = reply.send(Err(e));
                        return;
                    }
                };
                let id = NotificationId::new().0;
                self.bus.publish(Event::ConfirmRequest {
                    id: id.clone(),
                    title: format!("Merge {} #{} at {}?", pr.repo, pr.number, short(&sha)),
                    command: Box::new(PrMerge {
                        pr: pr.clone(),
                        method,
                    }),
                    per_connection: false,
                });
                self.confirms.insert(id, (pr, method, sha, reply, now));
                return;
            }
            AppConfirm {
                id,
                allow,
                for_connection,
            } if self.approvals.contains_key(&id) => {
                if let Some(a) = self.approvals.remove(&id) {
                    if !allow {
                        let msg = "The user denied this call in the pabrica window";
                        let _ = a.reply.send(Err(EngineError::new(ErrorCode::Denied, msg)));
                    } else {
                        if for_connection && let Some(c) = a.connection {
                            self.allowed.insert(c, now + chrono::Duration::minutes(10));
                        }
                        self.approved.push((a.command, a.reply));
                    }
                }
                Ok(Reply::Ok)
            }
            AppConfirm { id, allow, .. } => match self.confirms.remove(&id) {
                Some((pr, method, sha, waiting, _)) => {
                    // The head may have moved while the dialog was open.
                    let check = if allow {
                        self.state.approved_merge_sha(&pr, now)
                    } else {
                        Err(EngineError::new(
                            ErrorCode::Denied,
                            "The merge was not confirmed",
                        ))
                    };
                    match check {
                        Ok(now_sha) if now_sha == sha => {
                            let merged = IntegrationEvent::new(
                                EntityRef::Pr(pr.clone()),
                                EventKind::PrMerged,
                                now,
                            );
                            let sha = Some(sha);
                            self.act(
                                ProviderAction::Merge { pr, method, sha },
                                waiting,
                                Some(merged),
                            );
                        }
                        Ok(_) => {
                            let e = EngineError::new(ErrorCode::Conflict, "The PR head changed");
                            let _ = waiting.send(Err(e));
                        }
                        Err(e) => {
                            let _ = waiting.send(Err(e));
                        }
                    }
                    Ok(Reply::Ok)
                }
                None => Err(EngineError::not_found(format!("confirmation {id}"))),
            },
            WorkItemGet { wi, fresh } => {
                let Some(p) = self.provider(&wi.provider) else {
                    let _ = reply.send(Err(EngineError::not_found(format!(
                        "provider {}",
                        wi.provider
                    ))));
                    return;
                };
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let r = p.work_item_detail(&wi, fresh).await.map_err(remote);
                    let served = r.as_ref().ok().and_then(|d| cache_served(d, wi));
                    if let Ok(d) = &r {
                        let _ = tx.send(Internal::WorkItemDetail(Box::new(d.clone())));
                    }
                    let _ = reply.send(r.map(|d| Reply::WorkItem(Box::new(d))));
                    if let Some(m) = served {
                        let _ = tx.send(m);
                    }
                });
                return;
            }
            ImageGet { provider, url } => {
                let Some(p) = self.provider(&provider) else {
                    let _ = reply.send(Err(EngineError::not_found(format!("provider {provider}"))));
                    return;
                };
                tokio::spawn(async move {
                    let r = p.fetch_image(&url).await.map_err(remote);
                    let _ = reply.send(r.map(|img| Reply::Image {
                        content_type: Some(img.content_type.into()),
                        bytes: img.bytes,
                    }));
                });
                return;
            }
            WebIcon { url } => {
                let opts = self.web_options();
                tokio::spawn(async move {
                    let r = async {
                        let http = pabrica_integrations::ReqwestTransport::new(&opts)?;
                        pabrica_integrations::web::icon(&http, &url).await
                    };
                    let _ = reply.send(r.await.map_err(web_error).map(|i| Reply::Image {
                        content_type: Some(i.content_type.into()),
                        bytes: i.bytes,
                    }));
                });
                return;
            }
            WebTitle { url } => {
                let opts = self.web_options();
                tokio::spawn(async move {
                    let r = async {
                        let http = pabrica_integrations::ReqwestTransport::new(&opts)?;
                        pabrica_integrations::web::page_title(&http, &url).await
                    };
                    let _ = reply.send(
                        r.await
                            .map_err(web_error)
                            .map(|title| Reply::WebTitle { title }),
                    );
                });
                return;
            }
            ConfigGet => serde_json::to_value(&*self.deps.config.current())
                .map(Reply::Config)
                .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string())),
            ConfigPatch { patch } => {
                let r = self.deps.config.patch(patch).await;
                self.config_applied(r)
            }
            ConfigProblems => Ok(Reply::ConfigProblems(self.deps.config.problems())),
            SecretSet { key, value } => {
                let r = self.secrets(|s| s.set(&key, &value).map(|_| Reply::Ok));
                self.reconcile_providers();
                r
            }
            SecretDelete { key } => {
                let r = self.secrets(|s| s.delete(&key).map(|_| Reply::Ok));
                self.reconcile_providers();
                r
            }
            SecretStatus { keys } => {
                let keys = if keys.is_empty() {
                    let cfg = self.deps.config.current();
                    cfg.integrations.ids().iter().map(secret_key_for).collect()
                } else {
                    keys
                };
                self.secrets(|s| {
                    keys.into_iter()
                        .map(|key| {
                            s.get(&key).map(|v| SecretState {
                                set: v.is_some(),
                                key,
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()
                        .map(Reply::Secrets)
                })
            }
            ThemeList => self.themes(|t| Ok::<_, String>(Reply::Themes(t.list()))),
            ThemeGet { name } => {
                let name = name.unwrap_or_else(|| self.active_theme());
                self.themes(|t| t.load(&name).map(|th| Reply::Theme(Box::new(th))))
            }
            ThemeSave(theme) => {
                self.themes(|t| t.save(&theme).map(|path| Reply::ThemeSaved { path }))
            }
            ThemeSet { name } => {
                match self.themes(|t| t.load(&name).map(|th| Reply::Theme(Box::new(th)))) {
                    Ok(Reply::Theme(theme)) => {
                        let r = self.deps.config.set("app.theme", name.into()).await;
                        let r = self.config_applied(r);
                        if r.is_ok() {
                            self.state.out.events.push(Event::ThemeChanged { theme });
                        }
                        r
                    }
                    other => other,
                }
            }
            AutostartGet => self
                .deps
                .autostart
                .is_enabled()
                .map(|enabled| Reply::Autostart { enabled })
                .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string())),
            AutostartSet { enabled } => match self.deps.autostart.set_enabled(enabled) {
                Ok(()) => {
                    let r = self
                        .deps
                        .config
                        .set("app.launch_at_login", enabled.into())
                        .await;
                    self.config_applied(r)
                }
                Err(e) => Err(EngineError::new(ErrorCode::Internal, e.to_string())),
            },
            AttachmentAdd { todo, name, bytes } => self.attach(todo, name, bytes).await,
            IntegrationTest { draft } => {
                let deps = self.deps.clone();
                tokio::spawn(async move {
                    let cfg = deps.config.current();
                    let secrets = deps.secrets.as_deref();
                    let connector = deps.connector.as_ref();
                    let r = crate::connect::test_draft(connector, secrets, &cfg, &draft)
                        .await
                        .map(Reply::Identity)
                        .map_err(|m| EngineError::new(ErrorCode::Remote, m));
                    let _ = reply.send(r);
                });
                return;
            }
            IntegrationStatus => Ok(self.integration_status()),
            BackupList => Ok(Reply::Backups(crate::backup::list(
                &self.deps.options.data_dir,
            ))),
            BackupNow => {
                let o = &self.deps.options;
                let today = now.with_timezone(&chrono::Local).date_naive();
                self.deps
                    .store
                    .backup_now(o.data_dir.clone(), o.config_dir.clone(), today)
                    .await
                    .map(|_| Reply::Ok)
                    .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string()))
            }
            BackupOffer => Ok(Reply::RestoreOffer(self.deps.options.restore_offer.clone())),
            BackupRestore {
                name,
                config_only: true,
            } => {
                let o = &self.deps.options;
                let stamp = now.with_timezone(&chrono::Local).format("%Y%m%d-%H%M%S");
                crate::backup::restore_config(&o.data_dir, &o.config_dir, &name, &stamp.to_string())
                    .map(|_| Reply::Ok)
                    .map_err(|e| EngineError::new(ErrorCode::InvalidParams, format!("{e:#}")))
            }
            BackupRestore { name, .. } => {
                crate::backup::stage_restore(&self.deps.options.data_dir, &name)
                    .map(|_| Reply::Ok)
                    .map_err(|e| EngineError::new(ErrorCode::InvalidParams, format!("{e:#}")))
            }
            CacheClear => self
                .deps
                .store
                .clear_http_cache()
                .await
                .map(|_| Reply::Ok)
                .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string())),
            ChatList => Ok(self.chats.list()),
            ChatCreate => Ok(self.chats.create(now)),
            ChatGet { id } => self.chats.get(&id),
            ChatSend {
                chat,
                text,
                context,
            } => self.chats.send(&chat, text, context, now),
            ChatConfirm {
                chat,
                call_id,
                allow,
            } => self.chats.confirm(&chat, &call_id, allow),
            ChatStop { chat } => self.chats.stop(&chat, now),
            ChatDelete { id } => self.chats.delete(&id),
            ChatSetAllowWrites { chat, allow } => self.chats.set_allow_writes(&chat, allow, now),
            ChatFor { target } => self.chats.for_subject(target, now),
            ChatApprove {
                chat,
                message,
                proposal,
                approve: false,
                ..
            } => self.chats.reject(&chat, &message, &proposal),
            ChatApprove {
                chat,
                message,
                proposal,
                body,
                ..
            } => return self.post_card(chat, message, proposal, body, reply),
            PrDiff { pr } => {
                let Some(p) = self.provider(&pr.provider) else {
                    let _ = reply.send(Err(EngineError::not_found(format!(
                        "provider {}",
                        pr.provider
                    ))));
                    return;
                };
                tokio::spawn(async move {
                    let r = p.pr_diff(&pr).await.map_err(remote);
                    let _ = reply.send(r.map(|t| Reply::Diff(Box::new(PrDiffText::capped(t)))));
                });
                return;
            }
            EventsSubscribe { .. } => Err(EngineError::unsupported(command.method())),
            UsageSummary { range } => {
                crate::usage::summary(&self.deps.store, &self.state, range, now).await
            }
            c if crate::pagerduty::handles(&c) => {
                let tx = self.tx.clone();
                let poll_now = move || {
                    let _ = tx.send(Internal::PollPagerDuty);
                };
                crate::pagerduty::command(
                    &self.state.incidents,
                    c,
                    self.pd_deps(),
                    poll_now,
                    reply,
                );
                return;
            }
            c if crate::devops::handles(&c) => {
                let devops = self.deps.devops.clone();
                let tx = self.tx.clone();
                let checked = move |h| {
                    let _ = tx.send(Internal::DevopsChecked(h));
                };
                let cfg = self.deps.config.current();
                crate::devops::spawn(devops, c, cfg, now, reply, checked);
                return;
            }
            ActionsList(f) => {
                self.log.flush().await;
                self.deps
                    .store
                    .actions(&f)
                    .await
                    .map(Reply::Actions)
                    .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string()))
            }
            // `command` already logged these.
            ActionsRecord { .. } | ActionsRecordMany { .. } => Ok(Reply::Ok),
            RowUpdateBranch { id } => match self.state.row(&id) {
                Ok(r) if r.pr.is_none() => {
                    Err(EngineError::new(ErrorCode::Rule, "The row has no PR."))
                }
                Ok(r) if self.state.untrusted(r) => Err(EngineError::new(
                    ErrorCode::Rule,
                    "This is someone else's PR: pabrica does not push to it.",
                )),
                Ok(r) => {
                    self.update_branch(r.clone(), reply);
                    return;
                }
                Err(e) => Err(e),
            },
            RowFolder { id } => match self.state.row(&id) {
                Ok(r) => {
                    self.row_folder(r.clone(), reply);
                    return;
                }
                Err(e) => Err(e),
            },
            TerminalOpen {
                target: TerminalTarget::Shell { row },
                size,
            } => match self.state.row(&row) {
                Ok(r) => {
                    self.open_shell(r.clone(), size, reply);
                    return;
                }
                Err(e) => Err(e),
            },
            TerminalOpen {
                target: TerminalTarget::Local { cwd },
                size,
            } => {
                let dir = cwd
                    .map(std::path::PathBuf::from)
                    .filter(|p| p.is_dir())
                    .or_else(|| {
                        std::env::var_os("USERPROFILE")
                            .or_else(|| std::env::var_os("HOME"))
                            .map(Into::into)
                    })
                    .unwrap_or_else(|| ".".into());
                let r = self.start_terminal(PtySpec::shell(dir, size), None, now);
                if let Ok(Reply::Terminal { id }) = &r
                    && let Some(t) = self.terminals.get_mut(id)
                {
                    t.local = true;
                }
                r
            }
            TerminalOpen {
                target: TerminalTarget::Session { id },
                size,
            } => match self.container_folder(&id) {
                Some(folder) => {
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        let container = pabrica_agents::devcontainer::attach(&folder)
                            .await
                            .map_err(|e| e.to_string());
                        let _ = tx.send(Internal::TakeOverReady {
                            session: id,
                            container,
                            size,
                            reply,
                        });
                    });
                    return;
                }
                None => self.open_session_terminal(id, size, None, now),
            },
            TerminalInput { id, bytes } => self.to_terminal(id, PtyInput::Bytes(bytes)),
            TerminalResize { id, size } => {
                let r = self.to_terminal(id, PtyInput::Resize(size));
                // The view has subscribed by its first resize; release what was buffered.
                if let Some(ready) = self.terminals.get_mut(&id).and_then(|t| t.ready.take()) {
                    let _ = ready.send(());
                }
                r
            }
            TerminalClose { id } => self.to_terminal(id, PtyInput::Kill),
            other => {
                let mut r = self.state.handle(other, now);
                // Temp runs live outside the state: chats here, set-up prompts in the registry.
                if let Ok(Reply::Orchestrator(o)) = &mut r {
                    o.temp = self
                        .chats
                        .temp()
                        .into_iter()
                        .chain(crate::temp::list())
                        .collect();
                }
                r
            }
        };
        let _ = reply.send(result);
    }

    /// `chat.approve`: posts a chat card through the subject's provider, off the loop.
    fn post_card(
        &mut self,
        chat: ChatId,
        message: MessageId,
        proposal: String,
        body: Option<String>,
        reply: ReplyTx,
    ) {
        let taken = self
            .chats
            .take_for_posting(&chat, &message, &proposal, body);
        let (subject, action, footer) = match taken {
            Ok(t) => t,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let provider_id = match &subject {
            EntityRef::Pr(pr) => pr.provider.clone(),
            EntityRef::WorkItem(wi) => wi.provider.clone(),
            _ => ProviderId::from(""),
        };
        let refresh = match &subject {
            EntityRef::Pr(pr) => Some(pr.clone()),
            _ => None,
        };
        let tx = self.tx.clone();
        let p = self.provider(&provider_id);
        tokio::spawn(async move {
            let result = match p {
                Some(p) => crate::chat::post(p, subject, action.clone(), footer).await,
                None => Err(format!("no signed-in account for {provider_id}")),
            };
            let answer = result
                .clone()
                .map(|_| Reply::Ok)
                .map_err(|e| EngineError::new(ErrorCode::Remote, e));
            let _ = tx.send(Internal::CardPosted {
                chat,
                message,
                proposal,
                action,
                result,
                refresh,
            });
            let _ = reply.send(answer);
        });
    }

    /// Runs a provider action off the loop; `then` is fed back in when it succeeds.
    fn act(&self, action: ProviderAction, reply: ReplyTx, then: Option<IntegrationEvent>) {
        let pr = action.pr().clone();
        let Some(p) = self.provider(&pr.provider) else {
            let _ = reply.send(Err(EngineError::not_found(format!(
                "provider {}",
                pr.provider
            ))));
            return;
        };
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let ready = matches!(action, ProviderAction::MarkReady(_));
            let r = p.act(action).await.map_err(remote);
            if ready && r.is_ok() {
                let _ = tx.send(Internal::MarkedReady(pr.clone()));
            }
            if ready && let Err(e) = &r {
                let error = e.message.clone();
                let _ = tx.send(Internal::MarkReadyFailed {
                    pr: pr.clone(),
                    error,
                    notify: false,
                });
            }
            match (&r, then) {
                (Ok(ActOutcome::Queued), _) => {
                    let _ = tx.send(Internal::MergeQueued(pr));
                }
                (Ok(_), Some(ev)) => {
                    let _ = tx.send(Internal::Integration(vec![ev]));
                }
                _ => {}
            }
            let _ = reply.send(r.map(|_| Reply::Ok));
        });
    }

    /// Live health, plus a line for each configured account that is not connected.
    fn integration_status(&self) -> Reply {
        let mut list: Vec<IntegrationHealth> = self.state.health.values().cloned().collect();
        for id in self.deps.config.current().integrations.ids() {
            if list.iter().any(|h| h.id == id) {
                continue;
            }
            let running = self.provider(&id).is_some();
            let (state, message) = if running {
                (HealthState::Unreachable, "Not checked yet")
            } else {
                (HealthState::AuthFailed, "Not connected: save a token")
            };
            let identity = self
                .state
                .identities
                .iter()
                .find(|i| i.provider == id)
                .map(|i| i.login.clone());
            list.push(IntegrationHealth {
                id,
                state,
                identity,
                last_poll: None,
                rate: None,
                message: Some(message.into()),
            });
        }
        list.sort_by(|a, b| a.id.cmp(&b.id));
        Reply::Integrations(list)
    }

    fn config_applied(
        &mut self,
        r: Result<Arc<pabrica_config::Config>, pabrica_config::ConfigError>,
    ) -> Result<Reply, EngineError> {
        match r {
            Ok(c) => {
                self.state.apply_config(&c);
                self.state.out.events.push(Event::ConfigChanged);
                self.reconcile_providers();
                Ok(Reply::Ok)
            }
            Err(e) => Err(EngineError::new(ErrorCode::InvalidParams, e.to_string())),
        }
    }

    fn active_theme(&self) -> String {
        let cfg = self.deps.config.current();
        cfg.app.theme.name_for(Appearance::Dark).to_owned()
    }

    fn secrets<E: std::fmt::Display>(
        &self,
        f: impl FnOnce(&dyn SecretStore) -> Result<Reply, E>,
    ) -> Result<Reply, EngineError> {
        let s = self
            .deps
            .secrets
            .as_ref()
            .ok_or_else(|| EngineError::unsupported("secret"))?;
        f(s.as_ref()).map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string()))
    }

    fn themes<E: std::fmt::Display>(
        &self,
        f: impl FnOnce(&dyn ThemeApi) -> Result<Reply, E>,
    ) -> Result<Reply, EngineError> {
        let t = self
            .deps
            .themes
            .as_ref()
            .ok_or_else(|| EngineError::unsupported("theme"))?;
        f(t.as_ref()).map_err(|e| EngineError::new(ErrorCode::NotFound, e.to_string()))
    }

    async fn attach(
        &mut self,
        todo: TodoId,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<Reply, EngineError> {
        if !self.state.todos.iter().any(|t| t.id == todo) {
            return Err(EngineError::not_found(format!("todo {todo}")));
        }
        // Keep only the file name, so a name can never climb out of the folder.
        let file = std::path::Path::new(&name)
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
            .filter(|f| !f.is_empty())
            .ok_or_else(|| EngineError::new(ErrorCode::InvalidParams, "bad file name"))?;
        let dir = self
            .deps
            .options
            .data_dir
            .join("attachments")
            .join(todo.as_str());
        let io = |e: std::io::Error| EngineError::new(ErrorCode::Internal, e.to_string());
        tokio::fs::create_dir_all(&dir).await.map_err(io)?;
        tokio::fs::write(dir.join(&file), bytes).await.map_err(io)?;
        Ok(Reply::Attachment {
            url: format!("attachment://{todo}/{file}"),
        })
    }
}

/// What the poller should watch: PRs of rows in flight are hot.
fn tracked(s: &State) -> Tracked {
    let hot = crate::scheduler::in_flight_rows(&s.tasks);
    let mut t = Tracked::default();
    for r in s.rows.iter().filter(|r| r.is_open()) {
        if let Some(pr) = &r.pr {
            if hot.contains(&r.id) {
                t.hot_prs.push(pr.clone());
            } else {
                t.cold_prs.push(pr.clone());
            }
        }
        if let Some(wi) = &r.work_item {
            t.work_items.push(wi.clone());
        }
    }
    let open: std::collections::HashSet<&RowId> = s
        .rows
        .iter()
        .filter(|r| r.is_open())
        .map(|r| &r.id)
        .collect();
    for task in s.tasks.iter().filter(|k| open.contains(&k.row_id)) {
        if let Some(url) = crate::events::issue_url_of(task)
            && !t.issues.iter().any(|u| u == url)
        {
            t.issues.push(url.to_owned());
        }
    }
    t
}

/// One `Changed` per topic, with the refs merged, so the UI refetches once.
fn coalesce(events: Vec<Event>) -> Vec<Event> {
    let mut out: Vec<Event> = Vec::new();
    for ev in events {
        if let Event::Changed { topic, refs } = &ev
            && let Some(Event::Changed { refs: have, .. }) = out
                .iter_mut()
                .find(|e| matches!(e, Event::Changed { topic: t, .. } if t == topic))
        {
            for r in refs {
                if !have.contains(r) {
                    have.push(r.clone());
                }
            }
            continue;
        }
        if matches!(ev, Event::NotificationsChanged) && out.contains(&ev) {
            continue;
        }
        out.push(ev);
    }
    out
}

impl Core {
    fn to_terminal(&self, id: TerminalId, input: PtyInput) -> Result<Reply, EngineError> {
        let t = self
            .terminals
            .get(&id)
            .ok_or_else(|| EngineError::not_found(id.to_string()))?;
        // A send after the child exited is harmless; `TerminalExited` follows.
        let _ = t.input.send(input);
        Ok(Reply::Ok)
    }

    /// A shell in the row's folder. Preparing it may fetch, so it runs off the engine loop.
    /// Replies with the row's folder once its workspace is ready, as the row shell gets it.
    /// `row.update_branch`: merge the base in and push, in Rust; a conflict goes to a Resolve conflict task.
    fn update_branch(&self, row: Row, reply: ReplyTx) {
        let (deps, tx, lock) = (self.deps.clone(), self.tx.clone(), self.setup_lock.clone());
        tokio::spawn(async move {
            let cfg = deps.config.current();
            let repo = row.repo.as_ref().and_then(|id| cfg.repo(id)).cloned();
            let err = |code, m: String| Err(EngineError::new(code, m));
            let _g = lock.lock().await;
            let result = match deps.workspaces.merge_base(&row, repo.as_ref(), false).await {
                Ok(crate::MergeOutcome::Merged) => {
                    match deps.workspaces.push(&row, repo.as_ref(), false).await {
                        Ok(crate::PushOutcome::Pushed { .. }) => {
                            Ok(Reply::BranchUpdated(BranchUpdate::Merged))
                        }
                        Ok(crate::PushOutcome::Skipped(why)) => err(
                            ErrorCode::Unsupported,
                            format!("Merged, but not pushed: {why}."),
                        ),
                        Err(e) => err(
                            ErrorCode::Remote,
                            format!("Merged, but the push failed: {e}"),
                        ),
                    }
                }
                Ok(crate::MergeOutcome::UpToDate) => {
                    Ok(Reply::BranchUpdated(BranchUpdate::UpToDate))
                }
                Ok(crate::MergeOutcome::Conflict { head_sha }) => {
                    if let Some(pr) = row.pr.clone() {
                        let kind = EventKind::MergeConflict { head_sha };
                        let ev = IntegrationEvent::new(EntityRef::Pr(pr), kind, deps.clock.now());
                        let _ = tx.send(Internal::Integration(vec![ev]));
                    }
                    Ok(Reply::BranchUpdated(BranchUpdate::Conflict))
                }
                Ok(crate::MergeOutcome::Skipped(why)) => {
                    err(ErrorCode::Unsupported, format!("Not updated: {why}."))
                }
                Err(e) => err(ErrorCode::Internal, e.to_string()),
            };
            let _ = reply.send(result);
        });
    }

    fn row_folder(&self, row: Row, reply: ReplyTx) {
        let untrusted = self.state.untrusted(&row);
        let (deps, lock) = (self.deps.clone(), self.setup_lock.clone());
        tokio::spawn(async move {
            let cfg = deps.config.current();
            let repo = row.repo.as_ref().and_then(|id| cfg.repo(id)).cloned();
            // Say plainly why there is no folder, rather than a bare OS error (later.md).
            let missing = match (&row.repo, &repo) {
                (None, _) => Some("This row has no repo yet, so it has no files. Give it a repo to see them here.".to_owned()),
                (Some(id), None) => Some(format!("The row's repo \"{id}\" is not in Settings → Repos.")),
                _ => None,
            };
            if let Some(m) = missing {
                let _ = reply.send(Err(EngineError::new(ErrorCode::NotFound, m)));
                return;
            }
            let ws = {
                let _g = lock.lock().await;
                deps.workspaces
                    .ensure(&row, repo.as_ref(), untrusted, None)
                    .await
            };
            let _ = reply.send(
                ws.map(|w| Reply::Folder {
                    path: w.path,
                    untrusted,
                })
                .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string())),
            );
        });
    }

    fn open_shell(&self, row: Row, size: PtySize, reply: ReplyTx) {
        let untrusted = self.state.untrusted(&row);
        let (deps, tx, lock) = (self.deps.clone(), self.tx.clone(), self.setup_lock.clone());
        tokio::spawn(async move {
            let cfg = deps.config.current();
            let repo = row.repo.as_ref().and_then(|id| cfg.repo(id)).cloned();
            let ws = {
                let _g = lock.lock().await;
                deps.workspaces
                    .ensure(&row, repo.as_ref(), untrusted, None)
                    .await
            };
            let ws = match ws {
                Ok(w) => in_container(repo.as_ref(), &w.path, untrusted)
                    .await
                    .map(|c| (w, c)),
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(Internal::ShellReady {
                row: row.id,
                workspace: ws,
                size,
                reply,
            });
        });
    }

    fn open_session_terminal(
        &mut self,
        id: SessionId,
        size: PtySize,
        container: Option<Container>,
        now: Timestamp,
    ) -> Result<Reply, EngineError> {
        let t = self.state.take_over(&id, now)?;
        let claude = self
            .deps
            .config
            .current()
            .agents
            .claude_path
            .as_ref()
            .map_or_else(|| "claude".to_owned(), |p| p.to_string_lossy().into_owned());
        let mut spec = PtySpec::claude_resume(claude, &t.claude_id, t.cwd, size);
        // A demo agent never had a Claude conversation to resume: start a new one in its folder.
        if t.claude_id.starts_with(crate::sim::SIM_SESSION_PREFIX) {
            spec.args.clear();
            if !spec.cwd.is_dir() {
                spec.cwd = std::env::current_dir().unwrap_or_default();
            }
        }
        if t.untrusted {
            spec.args
                .extend(pabrica_agents::UNTRUSTED_ARGS.map(String::from));
        }
        spec.env = t.env;
        spec.env
            .extend(self.git_envs.get(&id).into_iter().flatten().cloned());
        spec.env.extend(container_api_env());
        if let Some(c) = &container {
            spec = spec.in_container(c, "claude");
        }
        self.start_terminal(spec, Some(id), now)
    }

    /// The folder whose dev container a session runs in, when its repo runs in one.
    fn container_folder(&self, id: &SessionId) -> Option<std::path::PathBuf> {
        let s = self.state.session(id)?;
        let row = self.state.task(s.task_id.as_ref()?).ok()?.row_id.clone();
        let row = self.state.row(&row).ok()?;
        let repo = row.repo.clone()?;
        let on = !self.state.untrusted(row) && self.deps.config.current().repo(&repo)?.devcontainer;
        on.then(|| s.cwd.clone())
    }

    fn start_terminal(
        &mut self,
        spec: PtySpec,
        session: Option<SessionId>,
        now: Timestamp,
    ) -> Result<Reply, EngineError> {
        let internal = |e: String| EngineError::new(ErrorCode::Internal, e);
        let mut spec = spec;
        spec.env.extend(self.deps.options.agent_env.iter().cloned());
        let pty = match self.deps.ptys.spawn(spec) {
            Ok(p) => p,
            Err(e) => {
                if let Some(s) = &session {
                    self.state.hand_back(s, now);
                }
                return Err(internal(e));
            }
        };
        let id = TerminalId(self.next_terminal);
        self.next_terminal += 1;
        let (ready_tx, mut ready_rx) = tokio::sync::oneshot::channel::<()>();
        let (bus, tx, output, exited) = (self.bus.clone(), self.tx.clone(), pty.output, pty.exited);
        tokio::spawn(async move {
            let out = |bytes| Event::TerminalOutput { id, bytes };
            let (mut buf, mut held, mut waiting) = (std::collections::VecDeque::new(), 0, true);
            loop {
                tokio::select! {
                    _ = &mut ready_rx, if waiting => {
                        waiting = false;
                        buf.drain(..).for_each(|b| bus.publish(out(b)));
                    }
                    chunk = output.recv_async() => match chunk {
                        Ok(b) if waiting => hold_output(&mut buf, &mut held, b, TERMINAL_HOLD_BYTES),
                        Ok(b) => bus.publish(out(b)),
                        Err(_) => break,
                    },
                }
            }
            buf.into_iter().for_each(|b| bus.publish(out(b)));
            let code = exited.recv_async().await.ok().flatten();
            bus.publish(Event::TerminalExited { id, code });
            let _ = tx.send(Internal::TerminalGone(id));
        });
        self.terminals.insert(
            id,
            Term {
                input: pty.input,
                ready: Some(ready_tx),
                session,
                local: false,
            },
        );
        Ok(Reply::Terminal { id })
    }
}

impl Core {
    /// Moves what the chats produced into the outbox, and sends or starts their processes.
    fn flush_chats(&mut self) {
        let out = std::mem::take(&mut self.chats.out);
        self.state.out.changes.extend(out.changes);
        self.state.out.events.extend(out.events);
        for (chat, msg) in out.controls {
            let stop = msg == AgentControl::Stop;
            if let Some((_, c)) = self.chat_controls.get(&chat) {
                let _ = c.send(msg);
            }
            if stop {
                self.chat_controls.remove(&chat);
            }
        }
        for l in out.launches {
            self.launch_chat(l);
        }
        for (chat, message, card) in out.posts {
            // Nobody waits on this reply; the card shows how posting went.
            let (reply, _) = flume::bounded(1);
            self.post_card(chat, message, card, None, reply);
        }
        let now = self.deps.clock.now();
        for target in out.drafted {
            let title = self.state.title_of(&target);
            self.state.notify(
                NotificationKind::ClaudeAnswered,
                format!("Claude drafted an answer on {title}"),
                "Open its Ask Claude chat to edit and post it.".into(),
                Some(target.clone()),
                vec![crate::state::open_action(target.clone())],
                format!("drafted:{}:{}", target.key(), now.timestamp_micros()),
                now,
            );
        }
    }

    fn launch_chat(&mut self, l: ChatLaunch) {
        let (deps, tx) = (self.deps.clone(), self.tx.clone());
        // Bound to the chat: the API server holds what the chat starts to this token.
        let token = self.state.session_token(&l.session);
        tokio::spawn(async move {
            let cfg = deps.config.current();
            // Chats run in a scratch folder: they read and change pabrica, not code.
            let cwd = deps.options.data_dir.join("chat");
            if let Err(e) = tokio::fs::create_dir_all(&cwd).await {
                tracing::warn!("could not create the chat folder: {e}");
            }
            let spec = SessionSpec {
                session: l.session.clone(),
                resume: l.resume,
                cwd,
                model: crate::chat::chat_model(&cfg.agents.chat_model),
                effort: cfg.agents.chat_effort.map(|e| e.as_str().to_owned()),
                prompt: l.prompt,
                system_append: crate::chat::system_prompt(),
                permission_mode: PermissionMode::Default,
                untrusted: false,
                skill_plugin: None,
                allowed_tools: Vec::new(),
                env: vec![
                    ("PABRICA_CHAT_ID".into(), l.chat.0.clone()),
                    ("PABRICA_SESSION_ID".into(), l.session.0.clone()),
                    ("PABRICA_SESSION_TOKEN".into(), token),
                ]
                .into_iter()
                .chain(deps.options.agent_env.iter().cloned())
                .collect(),
                container: None,
            };
            let (chat, epoch) = (l.chat, l.epoch);
            let msg = match deps.driver.start(spec).await {
                Ok(handle) => Internal::ChatLaunched {
                    chat,
                    epoch,
                    handle,
                },
                Err(e) => Internal::ChatLaunchFailed {
                    chat,
                    epoch,
                    error: e.to_string(),
                },
            };
            let _ = tx.send(msg);
        });
    }

    fn chat_launched(&mut self, chat: ChatId, epoch: u64, handle: SessionHandle) {
        if !self.chats.launched(&chat, epoch) {
            // The chat was deleted, or a newer process replaced this one.
            let _ = handle.control.send(AgentControl::Stop);
            let (events, pid) = (handle.events, handle.pid);
            tokio::spawn(async move {
                while events.recv_async().await.is_ok() {}
                if let Some(pid) = pid {
                    pabrica_core::AgentProcesses::shared().remove_pid(pid);
                }
            });
            return;
        }
        self.chat_controls
            .insert(chat.clone(), (epoch, handle.control));
        // Contained like a task agent. Keyed by pid: a newer process of this chat shares its session.
        let procs = pabrica_core::AgentProcesses::shared();
        if let (Some(pid), Some(session)) = (handle.pid, self.chats.session_of(&chat)) {
            procs.insert_in(session, pid, handle.group);
        }
        let (tx, events, pid) = (self.tx.clone(), handle.events, handle.pid);
        let forget = move || {
            if let Some(pid) = pid {
                procs.remove_pid(pid);
            }
        };
        tokio::spawn(async move {
            while let Ok(event) = events.recv_async().await {
                if matches!(event, AgentEvent::Exited { .. }) {
                    forget();
                }
                let _ = tx.send(Internal::ChatEvent {
                    chat: chat.clone(),
                    epoch,
                    event,
                });
            }
            forget();
            let _ = tx.send(Internal::ChatGone { chat, epoch });
        });
    }
}

/// Output kept for a terminal nobody has sized yet.
const TERMINAL_HOLD_BYTES: usize = 1 << 20;

/// Keeps the newest output, up to `cap` bytes, until the view listens.
fn hold_output(
    buf: &mut std::collections::VecDeque<Vec<u8>>,
    held: &mut usize,
    bytes: Vec<u8>,
    cap: usize,
) {
    *held += bytes.len();
    buf.push_back(bytes);
    while *held > cap && buf.len() > 1 {
        if let Some(old) = buf.pop_front() {
            *held -= old.len();
        }
    }
}

#[cfg(test)]
mod hold_tests {
    #[test]
    fn held_terminal_output_keeps_the_newest_bytes_under_the_cap() {
        let (mut buf, mut held) = (std::collections::VecDeque::new(), 0);
        for chunk in [b"aaaa".to_vec(), b"bbbb".to_vec(), b"cccc".to_vec()] {
            super::hold_output(&mut buf, &mut held, chunk, 8);
        }
        assert_eq!(buf, [b"bbbb".to_vec(), b"cccc".to_vec()]);
        assert_eq!(held, 8);
    }
}

#[cfg(test)]
mod agent_tests {
    use pabrica_core::{Command, TaskId, TaskPatch};

    #[test]
    fn an_agent_may_edit_its_task_but_not_reassign_it() {
        let update = |patch| Command::TaskUpdate {
            id: TaskId::from("t1"),
            patch,
        };
        let retitle = TaskPatch {
            title: Some("New title".into()),
            ..Default::default()
        };
        assert!(!super::agent_may_not(&update(retitle)));
        let reassign = TaskPatch {
            assignee: Some(None),
            ..Default::default()
        };
        assert!(super::agent_may_not(&update(reassign)));
        let assign = Command::TaskAssign {
            id: TaskId::from("t1"),
            agent: None,
        };
        assert!(super::agent_may_not(&assign));
    }
}

#[cfg(test)]
mod container_tests {
    #[tokio::test]
    async fn untrusted_code_never_starts_its_dev_container() {
        let repo: pabrica_config::RepoConfig = serde_json::from_value(serde_json::json!({
            "id": "app", "path": "C:/no/such/repo", "devcontainer": true,
        }))
        .unwrap();
        let folder = std::path::Path::new("C:/no/such/worktree");
        // `attach` is never reached: it would run `devcontainer up` on the PR's own config.
        assert_eq!(
            super::in_container(Some(&repo), folder, true).await,
            Ok(None)
        );
    }
}
