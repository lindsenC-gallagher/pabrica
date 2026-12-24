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
use crate::state::{Effect, Launch, OpenTerm, State};
use crate::{Autostart, Clock, OsNotifier, Ptys, Workspace, Workspaces};
use pabrica_agents::{PtyInput, PtySpec};

mod chats;
mod commands;
mod effects;
#[cfg(test)]
pub(crate) use effects::answer_within;
/// What a call writes to a host, and whether people there read it as my words.
pub(crate) type HostWrite = (String, bool);
mod execute;
mod ghplus;
mod idle;
mod internal;
mod language;
pub(crate) mod outside;
mod plans;
mod providers;
mod record;
mod terminals;

use record::internal_record;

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
    /// Starts and stops dev containers (`devcontainer up`, `docker stop`).
    pub containers: Arc<dyn crate::Containers>,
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
    /// A closed row's folder is gone, or its clone is free.
    WorkspaceLeft(RowId),
    /// Its folder is where it was, and nothing is removed while the setting is off.
    WorkspaceBack(RowId),
    /// Its folder has work in it, so it is mine to look at.
    WorkspaceKept {
        row: Box<Row>,
        path: String,
        why: String,
    },
    /// Its folder is still there, and the removal is tried again later.
    WorkspaceStuck {
        row: Box<Row>,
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
    /// What a poll saw of each PR, and when it asked.
    PolledPrs(Vec<(Timestamp, PrSnapshot)>),
    /// The fresh read between my yes and the merge.
    MergeChecked(Box<(MergeAsk, Result<MergeRead, EngineError>)>),
    /// The work items of a `workitem.change`, as their host has them now.
    PlanRead(
        Box<(
            plans::PlanAsk,
            Result<Vec<pabrica_integrations::WorkItemFields>, EngineError>,
        )>,
    ),
    /// A merge joined the merge queue; `PrMerged` comes from the poll.
    MergeQueued(PrRef),
    /// A Raise draft PR task's push and PR call ended.
    PrRaised {
        task: TaskId,
        result: Result<crate::pipeline::Raised, String>,
    },
    /// What became of a review thread reply.
    ReplyPosted {
        task: TaskId,
        reply: ReplyPost,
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
    /// A PagerDuty on-call shift read finished.
    Shifts(crate::pagerduty::ShiftsPolled),
    /// The runs of one canary of an open incident.
    Canary(crate::canary::Watched, Vec<pabrica_core::devops::CanaryRun>),
    /// An acknowledge or resolve went through, or may have.
    PagerDutyAfter(crate::pagerduty::After),
    /// A `devops.*` call reached these clusters and sources (status bar lights).
    DevopsChecked(Vec<IntegrationHealth>),
    ChatGone {
        chat: ChatId,
        epoch: u64,
    },
    /// I clicked a Windows toast: what its button does.
    ToastPicked(Vec<Command>),
    /// An idle dev container agent has no container up, or a Claude from elsewhere is in it.
    IdleKept(AgentId),
    /// A dev container agent's idle container was stopped, or not.
    IdleStopped {
        agent: AgentId,
        folder: PathBuf,
        container: String,
        result: Result<(), String>,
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
    /// I closed it, so its session goes back as soon as it is gone.
    asked: bool,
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
    /// What the card says. My yes is for this.
    what: String,
}

struct Core {
    deps: Arc<EngineDeps>,
    state: State,
    bus: EventBus,
    tx: flume::Sender<Internal>,
    controls: HashMap<SessionId, flume::Sender<AgentControl>>,
    tracked: watch::Sender<Tracked>,
    /// Merges waiting for the human to confirm, with when each was asked.
    confirms: HashMap<String, (MergeAsk, Timestamp)>,
    /// Plans of work item changes waiting for my answer, with when each was asked.
    plans: HashMap<String, (plans::PlanAsk, Timestamp)>,
    /// The command that runs now came from a chat.
    from_chat: bool,
    last_orch: Option<OrchestratorState>,
    /// `pending_prompt` as last saved, so a note to an agent survives a restart.
    saved_prompts: HashMap<TaskId, String>,
    setup_lock: Arc<tokio::sync::Mutex<()>>,
    /// Attaching to a dev container reads it; an idle stop writes it, so neither runs mid-way through the other.
    container_gate: Arc<tokio::sync::RwLock<()>>,
    terminals: HashMap<TerminalId, Term>,
    /// Session terminals that ended by themselves: closing the view hands the session back.
    ended: HashMap<TerminalId, SessionId>,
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
    approved: Vec<(Command, ReplyTx, String)>,
    /// Background work in flight, by key, for `Event::Activity`.
    activities: std::collections::BTreeMap<String, String>,
    /// Details being refreshed from their host in the background.
    revalidating: std::collections::BTreeSet<EntityRef>,
    /// When each detail was last refreshed in the background, so a failing host is tried once a window.
    revalidated_at: HashMap<EntityRef, Timestamp>,
    /// Details that could not load, when and why: the same answer until [`FAILED_DETAIL_WAIT`] is over.
    failed_details: FailedDetails,
    /// When old data was last pruned; the tick prunes once a day by the engine clock.
    last_prune: Option<Timestamp>,
    pagerduty: crate::pagerduty::Poller,
    /// When the canaries of open incidents are read next.
    next_canaries: Option<Timestamp>,
    /// The action log writer; nothing here waits on it.
    log: crate::action_sink::ActionSink,
    /// What each saved thing looked like last, so the log can say what changed.
    seen: crate::actions::Seen,
    /// Why each ready task did not start last pass, so a reason is logged once, not every pass.
    last_skips: HashMap<TaskId, &'static str>,
    /// The Files tab's language servers (`lsp.*`).
    lsp: Arc<crate::lsp::Hub>,
}

/// How long a cached PR detail is served without asking the host: one hot poll interval.
pub(crate) const PR_DETAIL_FRESH: chrono::Duration = chrono::Duration::seconds(60);
/// Work items change more slowly and cost two calls each.
pub(crate) const WORK_ITEM_DETAIL_FRESH: chrono::Duration = chrono::Duration::seconds(120);
/// How long a detail that could not load is not asked for again, but for Refresh.
const FAILED_DETAIL_WAIT: chrono::Duration = chrono::Duration::seconds(60);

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

/// The PR as just read, and which of its checks must pass, by name.
type MergeRead = (PrDetail, HashMap<String, bool>);

/// A merge I was asked about.
struct MergeAsk {
    pr: PrRef,
    method: MergeMethod,
    sha: String,
    /// The review the question showed.
    review: Option<ReviewDecision>,
    /// I asked for it in the window, so I may merge past an optional check that failed.
    mine: bool,
    /// The failed checks the question named. `None`: I was not asked yet.
    told: Option<Vec<String>>,
    reply: ReplyTx,
}

/// Shared with the tasks that fetch.
type FailedDetails = Arc<std::sync::Mutex<HashMap<EntityRef, (Timestamp, EngineError)>>>;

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

fn host_name(id: &ProviderId) -> &str {
    match id.0.split(':').next() {
        Some("github") => "GitHub",
        Some("gitlab") => "GitLab",
        Some("ado") => "Azure DevOps",
        _ => id.0.as_str(),
    }
}

/// "{verb} 3 PRs, 1 work item from GitHub".
fn activity_label(verb: &str, id: &ProviderId, round: &Tracked) -> String {
    let host = host_name(id);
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
    // Before the first look at the clock: the demo's runs ahead by what it kept.
    if let (Some(kit), Some(kept)) = (&deps.demo, loaded.kv.get(crate::state::kv::DEMO)) {
        kit.restore(kept);
    }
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
        plans: HashMap::new(),
        from_chat: false,
        last_orch: None,
        saved_prompts: HashMap::new(),
        setup_lock: Arc::new(tokio::sync::Mutex::new(())),
        container_gate: Default::default(),
        terminals: HashMap::new(),
        ended: HashMap::new(),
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
        failed_details: Default::default(),
        last_prune: None,
        pagerduty: Default::default(),
        next_canaries: None,
        log: log.clone(),
        seen: Default::default(),
        last_skips: HashMap::new(),
        lsp: crate::lsp::Hub::new(
            Arc::new(crate::lsp::SystemLaunch {
                places: crate::lsp::servers::Places::system(&deps.options.data_dir),
                cache: pabrica_config::Paths::cache_dir_from_system(),
                containers: deps.containers.clone(),
            }),
            inbox.bus.clone(),
        ),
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
                core.lsp.stop_idle(crate::lsp::IDLE);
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
    containers: &dyn crate::Containers,
    repo: Option<&pabrica_config::RepoConfig>,
    folder: &std::path::Path,
    untrusted: bool,
) -> Result<Option<Container>, String> {
    if untrusted || !repo.is_some_and(|r| r.devcontainer) {
        return Ok(None);
    }
    containers.attach(folder).await.map(Some)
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
            super::in_container(&crate::DevContainers, Some(&repo), folder, true).await,
            Ok(None)
        );
    }
}
