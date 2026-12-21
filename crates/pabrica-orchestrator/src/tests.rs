//! Engine tests with fakes for every dependency. No window, network or `claude` binary.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::TimeZone;
use pabrica_agents::{
    AgentControl, AgentDriver, AgentError, AgentEvent, PtyHandle, PtyInput, PtySpec, SessionHandle,
    SessionSpec,
};
use pabrica_config::{
    Config, ConfigApi, ConfigChange, ConfigError, MemorySecretStore, RepoConfig, SecretStore,
};
use pabrica_core::*;
use pabrica_integrations::{ActOutcome, Provider, ProviderAction, ProviderError, Tracked};

use crate::*;

// ---- fakes ----

/// A config the test can change; each change reaches the engine like a file edit.
struct TestConfig {
    cfg: Mutex<Arc<Config>>,
    tx: flume::Sender<ConfigChange>,
    rx: flume::Receiver<ConfigChange>,
}

impl TestConfig {
    fn new(cfg: Config) -> Self {
        let (tx, rx) = flume::unbounded();
        Self {
            cfg: Mutex::new(Arc::new(cfg)),
            tx,
            rx,
        }
    }

    fn set(&self, cfg: Config) {
        let cfg = Arc::new(cfg);
        *self.cfg.lock().unwrap() = cfg.clone();
        let _ = self.tx.send(ConfigChange {
            config: cfg,
            problems: vec![],
        });
    }
}

#[async_trait]
impl ConfigApi for TestConfig {
    fn current(&self) -> Arc<Config> {
        self.cfg.lock().unwrap().clone()
    }
    async fn patch(&self, _patch: serde_json::Value) -> Result<Arc<Config>, ConfigError> {
        Ok(self.current())
    }
    fn watch(&self) -> flume::Receiver<ConfigChange> {
        self.rx.clone()
    }
    fn problems(&self) -> Vec<ConfigProblem> {
        vec![]
    }
}

struct Live {
    spec: SessionSpec,
    events: flume::Sender<AgentEvent>,
    controls: flume::Receiver<AgentControl>,
    pid: u32,
}

/// Made-up process ids, unique across the tests sharing `AgentProcesses::shared()`.
static NEXT_PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1_000_000);

/// A driver whose sessions stay open until the test says otherwise.
#[derive(Clone, Default)]
struct LiveDriver(Arc<Mutex<Vec<Live>>>);

impl LiveDriver {
    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
    fn spec(&self, n: usize) -> SessionSpec {
        self.0.lock().unwrap()[n].spec.clone()
    }
    fn emit(&self, n: usize, ev: AgentEvent) {
        let _ = self.0.lock().unwrap()[n].events.send(ev);
    }
    fn controls(&self, n: usize) -> Vec<AgentControl> {
        self.0.lock().unwrap()[n].controls.drain().collect()
    }
    fn env_of(&self, n: usize, key: &str) -> String {
        let spec = self.spec(n);
        let v = spec
            .env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone());
        v.unwrap()
    }
    fn pid_of(&self, n: usize) -> u32 {
        self.0.lock().unwrap()[n].pid
    }
    fn task_of(&self, n: usize) -> TaskId {
        let spec = self.spec(n);
        let id = spec
            .env
            .iter()
            .find(|(k, _)| k == "PABRICA_TASK_ID")
            .map(|(_, v)| v.clone())
            .unwrap();
        TaskId(id)
    }
}

#[async_trait]
impl AgentDriver for LiveDriver {
    async fn start(&self, spec: SessionSpec) -> Result<SessionHandle, AgentError> {
        let (etx, erx) = flume::unbounded();
        let (ctx, crx) = flume::unbounded();
        let pid = NEXT_PID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.0.lock().unwrap().push(Live {
            spec,
            events: etx,
            controls: crx,
            pid,
        });
        Ok(SessionHandle {
            events: erx,
            control: ctx,
            pid: Some(pid),
            group: None,
        })
    }
}

#[derive(Default)]
struct FakeWorkspaces {
    removed: Mutex<Vec<RowId>>,
    /// How long `ensure` takes, like a `git fetch` over a slow VPN.
    delay: Mutex<Duration>,
    pushed: Mutex<Vec<RowId>>,
    /// The row branch each `ensure` saw.
    branches: Mutex<Vec<Option<String>>>,
    /// Makes `push` fail with this error.
    push_error: Mutex<Option<String>>,
    /// What `ensure` tells the session about its folder.
    brief: Mutex<Option<String>>,
    /// Whether each `ensure` was told the row holds someone else's code.
    untrusted: Mutex<Vec<bool>>,
    /// Makes the next `ensure` fail with this error, once.
    ensure_error: Mutex<Option<String>>,
    /// What `merge_base` answers; `None` merges.
    merge: Mutex<Option<MergeOutcome>>,
}

#[async_trait]
impl Workspaces for Arc<FakeWorkspaces> {
    async fn ensure(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        untrusted: bool,
        _clone: Option<&std::path::Path>,
    ) -> Result<Workspace, WorkspaceError> {
        self.branches.lock().unwrap().push(row.branch.clone());
        self.untrusted.lock().unwrap().push(untrusted);
        if let Some(e) = self.ensure_error.lock().unwrap().take() {
            return Err(WorkspaceError::Git(e));
        }
        let delay = *self.delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        Ok(Workspace {
            path: format!("/ws/{}", row_slug(row)).into(),
            branch: repo.map(|_| format!("pabrica/{}", row_slug(row))),
            brief: self.brief.lock().unwrap().clone(),
            env: Vec::new(),
        })
    }
    async fn remove(
        &self,
        row: &Row,
        _repo: Option<&RepoConfig>,
        _merged: bool,
        _untrusted: bool,
    ) -> Result<(), WorkspaceError> {
        self.removed.lock().unwrap().push(row.id.clone());
        Ok(())
    }
    async fn push(
        &self,
        row: &Row,
        _repo: Option<&RepoConfig>,
        _untrusted: bool,
    ) -> Result<PushOutcome, WorkspaceError> {
        self.pushed.lock().unwrap().push(row.id.clone());
        match self.push_error.lock().unwrap().clone() {
            Some(e) => Err(WorkspaceError::Git(e)),
            None => Ok(PushOutcome::Pushed {
                branch: row.branch.clone().unwrap_or_default(),
                commit: "abc123".into(),
            }),
        }
    }
    async fn merge_base(
        &self,
        _row: &Row,
        _repo: Option<&RepoConfig>,
        _untrusted: bool,
    ) -> Result<MergeOutcome, WorkspaceError> {
        Ok(self
            .merge
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(MergeOutcome::Merged))
    }
}

#[derive(Clone, Default)]
struct FakeProvider {
    details: Arc<Mutex<HashMap<PrRef, PrDetail>>>,
    actions: Arc<Mutex<Vec<ProviderAction>>>,
    /// How many of the next actions fail.
    fail_acts: Arc<Mutex<u32>>,
    /// Merges join a merge queue instead of merging.
    queue_merges: Arc<Mutex<bool>>,
    /// Refuses every sign-in, like a bad token.
    refuse: bool,
    /// Another id than the default `github:github.com`.
    id: Option<ProviderId>,
    /// How many of the next identity calls fail, like a network that is not up yet.
    identity_failures: Arc<Mutex<u32>>,
    polls: Arc<Mutex<u32>>,
    /// What the next `refresh_pr` returns.
    refreshed: Arc<Mutex<Vec<IntegrationEvent>>>,
    /// The `fresh` flag of every `pr_detail` call.
    detail_reads: Arc<Mutex<Vec<bool>>>,
    /// When set, a non-fresh `pr_detail` answers from a cache fetched at this time.
    cached_at: Arc<Mutex<Option<Timestamp>>>,
    /// Every `update_work_item` call.
    wi_writes: Arc<Mutex<Vec<(WorkItemRef, WorkItemDraft)>>>,
    /// How many times `make_all_due` ran.
    all_due: Arc<Mutex<u32>>,
}

#[async_trait]
impl Provider for FakeProvider {
    fn id(&self) -> ProviderId {
        self.id
            .clone()
            .unwrap_or_else(|| "github:github.com".into())
    }
    async fn identity(&self) -> Result<Identity, ProviderError> {
        let mut fails = self.identity_failures.lock().unwrap();
        if *fails > 0 {
            *fails -= 1;
            return Err(ProviderError::Http("offline".into()));
        }
        drop(fails);
        if self.refuse {
            return Err(ProviderError::Auth);
        }
        Ok(Identity {
            provider: self.id(),
            login: "octo-me".into(),
            display_name: None,
        })
    }
    async fn poll(&self, _t: &Tracked) -> Result<Vec<IntegrationEvent>, ProviderError> {
        *self.polls.lock().unwrap() += 1;
        if self.refuse {
            return Err(ProviderError::Auth);
        }
        Ok(vec![])
    }
    async fn pr_detail(&self, pr: &PrRef, fresh: bool) -> Result<PrDetail, ProviderError> {
        self.detail_reads.lock().unwrap().push(fresh);
        let mut d = self
            .details
            .lock()
            .unwrap()
            .get(pr)
            .cloned()
            .ok_or_else(|| ProviderError::NotFound(pr.to_string()))?;
        match (*self.cached_at.lock().unwrap(), fresh) {
            (Some(at), false) => {
                d.from_cache = true;
                d.fetched_at = Some(at);
            }
            (Some(_), true) => d.body_md = "fresh".into(),
            (None, _) => {}
        }
        Ok(d)
    }
    async fn update_work_item(
        &self,
        wi: &WorkItemRef,
        draft: &WorkItemDraft,
    ) -> Result<(), ProviderError> {
        self.wi_writes
            .lock()
            .unwrap()
            .push((wi.clone(), draft.clone()));
        Ok(())
    }
    async fn refresh_pr(&self, _pr: &PrRef) -> Result<Vec<IntegrationEvent>, ProviderError> {
        Ok(std::mem::take(&mut *self.refreshed.lock().unwrap()))
    }
    fn make_all_due(&self) {
        *self.all_due.lock().unwrap() += 1;
    }
    async fn work_item_detail(
        &self,
        wi: &WorkItemRef,
        _fresh: bool,
    ) -> Result<WorkItemDetail, ProviderError> {
        Err(ProviderError::NotFound(wi.to_string()))
    }
    async fn search(&self, _q: &str) -> Result<Vec<RemoteHit>, ProviderError> {
        Ok(vec![])
    }
    async fn fetch_image(
        &self,
        url: &str,
    ) -> Result<pabrica_integrations::FetchedImage, ProviderError> {
        match url.strip_prefix("https://github.com/") {
            Some(_) => Ok(pabrica_integrations::FetchedImage {
                content_type: "image/png",
                bytes: vec![0x89, b'P', b'N', b'G'],
            }),
            None => Err(ProviderError::NotFound(url.into())),
        }
    }
    async fn act(&self, action: ProviderAction) -> Result<ActOutcome, ProviderError> {
        self.actions.lock().unwrap().push(action);
        let mut fails = self.fail_acts.lock().unwrap();
        if *fails > 0 {
            *fails -= 1;
            return Err(ProviderError::Http("502 Bad Gateway".into()));
        }
        let queued = *self.queue_merges.lock().unwrap()
            && matches!(
                self.actions.lock().unwrap().last(),
                Some(ProviderAction::Merge { .. })
            );
        Ok(if queued {
            ActOutcome::Queued
        } else {
            ActOutcome::Done
        })
    }
    fn rate(&self) -> RateState {
        RateState::default()
    }
}

fn t0() -> Timestamp {
    chrono::Utc.with_ymd_and_hms(2026, 12, 16, 9, 0, 0).unwrap()
}

fn pr_ref() -> PrRef {
    PrRef {
        provider: "github:github.com".into(),
        repo: "o/app".into(),
        number: 7,
    }
}

fn detail(state: PrState, branch: &str, body: &str) -> PrDetail {
    PrDetail {
        snapshot: PrSnapshot {
            pr: pr_ref(),
            title: "Login fix".into(),
            state,
            draft: false,
            mergeable: Mergeable::Mergeable,
            review: ReviewDecision::Approved,
            checks: CheckRollup::Success,
            head_sha: "abc".into(),
            head_branch: branch.into(),
            base_branch: "main".into(),
            open_threads: 0,
            updated_at: t0(),
            url: "https://github.com/o/app/pull/7".into(),
            approvers: Vec::new(),
            in_merge_queue: false,
            my_review: None,
        },
        author: "sam".into(),
        body_md: body.into(),
        checks: vec![],
        threads: vec![],
        comments: vec![],
        labels: vec![],
        from_cache: false,
        fetched_at: None,
        size: None,
        team_reviewers: None,
    }
}

struct FakePty {
    spec: PtySpec,
    output: flume::Sender<Vec<u8>>,
    exited: flume::Sender<Option<i32>>,
    input: flume::Receiver<PtyInput>,
}

#[derive(Clone, Default)]
struct FakePtys(Arc<Mutex<Vec<FakePty>>>);

impl Ptys for FakePtys {
    fn spawn(&self, spec: PtySpec) -> Result<PtyHandle, String> {
        let (otx, orx) = flume::unbounded();
        let (etx, erx) = flume::unbounded();
        let (itx, irx) = flume::unbounded();
        self.0.lock().unwrap().push(FakePty {
            spec,
            output: otx,
            exited: etx,
            input: irx,
        });
        Ok(PtyHandle {
            output: orx,
            input: itx,
            exited: erx,
            pid: None,
        })
    }
}

// ---- harness ----

struct H {
    ptys: FakePtys,
    engine: EngineHandle,
    events_in: flume::Sender<Vec<IntegrationEvent>>,
    events: flume::Receiver<Event>,
    driver: LiveDriver,
    ws: Arc<FakeWorkspaces>,
    provider: FakeProvider,
    notifier: Arc<RecordingNotifier>,
    clock: Arc<FakeClock>,
    secrets: Arc<MemorySecretStore>,
    connector: FakeConnector,
    config: Arc<TestConfig>,
    factory: FakeFactory,
    usage: flume::Sender<pabrica_agents::TurnUsage>,
    limits: flume::Sender<pabrica_core::ClaudeLimits>,
    /// Set by `H::demo` only.
    kit: Option<Arc<crate::sim::DemoKit>>,
}

/// Records the tokens and proxy it is given; "bad" is refused at sign-in. Its PagerDuty client
/// counts polls in `.1` and finds no incidents.
#[derive(Clone, Default)]
#[allow(clippy::type_complexity)]
struct FakeConnector(
    Arc<Mutex<Vec<(ProviderId, String, Option<String>)>>>,
    Arc<std::sync::atomic::AtomicUsize>,
);

struct FakePagerDuty(Arc<std::sync::atomic::AtomicUsize>);

#[async_trait]
impl pabrica_integrations::pagerduty::IncidentSource for FakePagerDuty {
    async fn open_incidents(
        &self,
        _q: &pabrica_integrations::pagerduty::IncidentQuery,
    ) -> Result<Vec<Incident>, pabrica_integrations::pagerduty::PdError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Vec::new())
    }

    async fn incident(
        &self,
        id: &str,
    ) -> Result<Incident, pabrica_integrations::pagerduty::PdError> {
        Err(pabrica_integrations::pagerduty::PdError::Other(format!(
            "no {id}"
        )))
    }

    async fn set_status(
        &self,
        id: &str,
        _status: IncidentStatus,
        _from: Option<&str>,
    ) -> Result<Incident, pabrica_integrations::pagerduty::PdError> {
        self.incident(id).await
    }

    async fn owner(
        &self,
    ) -> Result<pabrica_integrations::pagerduty::TokenOwner, pabrica_integrations::pagerduty::PdError>
    {
        Ok(pabrica_integrations::pagerduty::TokenOwner::Account)
    }
}

impl Connector for FakeConnector {
    fn pagerduty(
        &self,
        _api_url: &str,
        _token: &str,
        _proxy: Option<&str>,
    ) -> Result<
        Arc<dyn pabrica_integrations::pagerduty::IncidentSource>,
        pabrica_integrations::pagerduty::PdError,
    > {
        Ok(Arc::new(FakePagerDuty(self.1.clone())))
    }

    fn connect(
        &self,
        id: ProviderId,
        _draft: &IntegrationDraft,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<Arc<dyn Provider>, ProviderError> {
        let proxy = proxy.map(str::to_owned);
        self.0.lock().unwrap().push((id, token.to_owned(), proxy));
        Ok(Arc::new(FakeProvider {
            refuse: token == "bad",
            ..FakeProvider::default()
        }))
    }
}

/// Records each provider it builds for an account, with the token and proxy.
#[derive(Clone, Default)]
#[allow(clippy::type_complexity)]
struct FakeFactory(Arc<Mutex<Vec<(ProviderId, String, Option<String>)>>>);

impl FakeFactory {
    fn built(&self, id: &str) -> Vec<String> {
        let all = self.0.lock().unwrap();
        all.iter()
            .filter(|(p, ..)| p.0 == id)
            .map(|(_, t, _)| t.clone())
            .collect()
    }

    fn proxies(&self, id: &str) -> Vec<Option<String>> {
        let all = self.0.lock().unwrap();
        all.iter()
            .filter(|(p, ..)| p.0 == id)
            .map(|(.., x)| x.clone())
            .collect()
    }
}

impl ProviderFactory for FakeFactory {
    fn build(
        &self,
        cfg: &Config,
        account: &Account,
        token: &str,
    ) -> Result<Arc<dyn Provider>, ProviderError> {
        let proxy = cfg.network.proxy.clone();
        self.0
            .lock()
            .unwrap()
            .push((account.id(), token.to_owned(), proxy));
        Ok(Arc::new(FakeProvider {
            id: Some(account.id()),
            ..FakeProvider::default()
        }))
    }
}

fn config() -> Config {
    let mut c = Config::default();
    c.repos.push(RepoConfig {
        devcontainer: false,
        agent_prefix: None,
        init_prompt: None,
        id: "app".into(),
        path: "/repo".into(),
        default_branch: Some("main".into()),
        isolation: Default::default(),
        allowed_tools: Vec::new(),
        pool: Vec::new(),
    });
    c
}

impl H {
    fn new() -> Self {
        Self::with(
            Arc::new(MemoryStore::new()),
            LiveDriver::default(),
            config(),
        )
    }

    fn with(store: Arc<MemoryStore>, driver: LiveDriver, cfg: Config) -> Self {
        Self::build(store, driver, cfg, FakeProvider::default(), None)
    }

    fn build(
        store: Arc<MemoryStore>,
        driver: LiveDriver,
        cfg: Config,
        provider: FakeProvider,
        poll_every: Option<Duration>,
    ) -> Self {
        Self::build_with(store, driver, cfg, provider, poll_every, false)
    }

    /// A demo-profile engine: scripted agents in front of `driver` and a clock that can jump.
    fn demo(cfg: Config) -> Self {
        let store = Arc::new(MemoryStore::new());
        Self::build_with(
            store,
            LiveDriver::default(),
            cfg,
            FakeProvider::default(),
            None,
            true,
        )
    }

    fn build_with(
        store: Arc<MemoryStore>,
        driver: LiveDriver,
        cfg: Config,
        provider: FakeProvider,
        poll_every: Option<Duration>,
        demo: bool,
    ) -> Self {
        let ws = Arc::new(FakeWorkspaces::default());
        let notifier = Arc::new(RecordingNotifier::default());
        let clock = Arc::new(FakeClock::new(t0()));
        let ptys = FakePtys::default();
        let secrets = Arc::new(MemorySecretStore::new());
        let connector = FakeConnector::default();
        let config = Arc::new(TestConfig::new(cfg));
        let factory = FakeFactory::default();
        let (usage, usage_rx) = flume::unbounded();
        let (limits, limits_rx) = flume::unbounded();
        let kit = demo.then(|| {
            Arc::new(crate::sim::DemoKit {
                agents: crate::sim::SimAgents::new(Arc::new(driver.clone())),
                clock: Arc::new(crate::OffsetClock::new(clock.clone())),
            })
        });
        let engine_driver: Arc<dyn AgentDriver> = match &kit {
            Some(k) => k.agents.clone(),
            None => Arc::new(driver.clone()),
        };
        let engine_clock: Arc<dyn Clock> = match &kit {
            Some(k) => k.clock.clone(),
            None => clock.clone(),
        };
        let running = Engine::spawn(EngineDeps {
            store: store.clone(),
            config: config.clone(),
            providers: vec![Arc::new(provider.clone())],
            accounts: Some(Arc::new(factory.clone())),
            driver: engine_driver,
            workspaces: Arc::new(ws.clone()),
            clock: engine_clock,
            notifier: notifier.clone(),
            autostart: Arc::new(MemoryAutostart::default()),
            secrets: Some(secrets.clone()),
            themes: None,
            ptys: Arc::new(ptys.clone()),
            connector: Arc::new(connector.clone()),
            devops: Default::default(),
            usage: Some(usage_rx),
            limits: Some(limits_rx),
            options: EngineOptions {
                tick: Duration::from_secs(3600),
                poll_every,
                data_dir: std::env::temp_dir(),
                config_dir: std::env::temp_dir(),
                agent_env: vec![("PABRICA_SOCKET".into(), "test-socket".into())],
            },
            demo: kit.clone(),
        });
        if let Some(k) = &kit {
            k.agents.attach(running.handle.clone());
        }
        let events = running.handle.subscribe(Topics::all());
        Self {
            engine: running.handle,
            ptys,
            events_in: running.integration_events,
            events,
            driver,
            ws,
            provider,
            notifier,
            clock,
            secrets,
            connector,
            config,
            factory,
            usage,
            limits,
            kit,
        }
    }

    async fn store_has_claude_id(&self) -> bool {
        match self.call(Command::SessionList { task: None }).await {
            Reply::Sessions(s) => s.iter().any(|s| s.claude_session_id.is_some()),
            _ => false,
        }
    }

    async fn call(&self, c: Command) -> Reply {
        self.engine.call(c).await.unwrap()
    }

    async fn board(&self) -> BoardSnapshot {
        match self
            .call(Command::BoardGet {
                filter: BoardFilter {
                    include_closed: true,
                    ..Default::default()
                },
            })
            .await
        {
            Reply::Board(b) => b,
            r => panic!("{r:?}"),
        }
    }

    async fn tasks(&self) -> Vec<Task> {
        self.board()
            .await
            .rows
            .into_iter()
            .flat_map(|r| r.tasks.into_iter().map(|t| t.task))
            .collect()
    }

    async fn task(&self, id: &TaskId) -> Task {
        self.tasks()
            .await
            .into_iter()
            .find(|t| &t.id == id)
            .unwrap()
    }

    async fn notifications(&self) -> Vec<Notification> {
        match self
            .call(Command::NotificationList {
                unread_only: false,
                limit: 100,
            })
            .await
        {
            Reply::Notifications(n) => n,
            r => panic!("{r:?}"),
        }
    }

    async fn feature(&self, title: &str) -> RowId {
        let mut n = NewRow::new(RowKind::Feature, title);
        n.repo = Some("app".into());
        match self.call(Command::RowCreate(n)).await {
            Reply::Created { id } => RowId(id),
            r => panic!("{r:?}"),
        }
    }

    /// Waits until the engine has started `n` sessions in total.
    async fn sessions(&self, n: usize) {
        self.until(|| async { self.driver.count() >= n }).await;
    }

    async fn until<F, Fut>(&self, mut f: F)
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        for _ in 0..300 {
            if f().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let b = self.board().await;
        let t: Vec<_> = b
            .rows
            .iter()
            .flat_map(|r| {
                r.tasks
                    .iter()
                    .map(|t| (t.task.kind, t.task.status, t.task.resolution))
            })
            .collect();
        panic!(
            "timed out; rows open {:?}, tasks {t:?}",
            b.rows.iter().map(|r| r.row.is_open()).collect::<Vec<_>>()
        );
    }

    async fn status_is(&self, id: &TaskId, s: TaskStatus) {
        self.until(|| async { self.task(id).await.status == s })
            .await;
    }

    fn integrate(&self, kind: EventKind) {
        let ev = IntegrationEvent::new(EntityRef::Pr(pr_ref()), kind, self.clock.now());
        self.events_in.send(vec![ev]).unwrap();
    }

    /// Plays the agent of session `n`: reports done, then its process exits.
    async fn finish(&self, n: usize) {
        self.complete(n).await;
        self.driver.emit(n, AgentEvent::Exited { code: Some(0) });
    }

    /// Plays the agent of session `n`: starts, then reports done through the API.
    async fn complete(&self, n: usize) {
        self.driver.emit(
            n,
            AgentEvent::Started {
                claude_session_id: format!("claude-{n}"),
            },
        );
        let id = self.driver.task_of(n);
        self.call(Command::TaskComplete {
            id: id.clone(),
            summary: format!("did {n}"),
            artifacts: vec![],
            verdict: None,
        })
        .await;
        // These tests are about later phases: I approve the plan straight away.
        if self.task(&id).await.block == Some(BlockReason::PlanReview) {
            self.call(Command::TaskTriage {
                id,
                fix: true,
                note: None,
            })
            .await;
        }
    }
}

// ---- tests ----

#[tokio::test]
async fn a_feature_runs_research_to_human_review_unattended() {
    let h = H::new();
    let row = h.feature("Export to CSV").await;
    for n in 0..5 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    let tasks = h.tasks().await;
    let human = tasks
        .iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap();
    h.status_is(&human.id, TaskStatus::Blocked).await;
    assert_eq!(h.driver.count(), 5, "no session for the human task");
    let kinds: Vec<TaskKind> = (0..5)
        .map(|n| {
            let id = h.driver.task_of(n);
            tasks.iter().find(|t| t.id == id).unwrap().kind
        })
        .collect();
    use TaskKind::*;
    assert_eq!(kinds, [Research, Plan, Develop, Review, Test]);
    // Later phases see what earlier ones left behind.
    assert!(h.driver.spec(1).prompt.contains("did 0"));
    // One worktree branch for the row, recorded on it.
    let b = h.board().await;
    assert!(
        b.rows[0]
            .row
            .branch
            .as_deref()
            .unwrap()
            .starts_with("pabrica/export-to-csv")
    );
    assert!(
        h.driver
            .spec(2)
            .cwd
            .to_string_lossy()
            .contains("export-to-csv")
    );
    let n = h.notifications().await;
    assert!(
        n.iter()
            .any(|n| n.kind == NotificationKind::HumanReviewReady
                && n.target == Some(EntityRef::Task(human.id.clone())))
    );
    assert_eq!(b.rows[0].row.id, row);
}

#[tokio::test]
async fn a_prompt_row_plans_its_own_tasks_then_the_agents_run_them() {
    let h = H::new();
    let mut new = NewRow::new(RowKind::Prompt, "Add a CSV export");
    new.body_md = "Add a CSV export to the history page".into();
    new.repo = Some("app".into());
    let Reply::Created { id } = h.call(Command::RowCreate(new)).await else {
        panic!("no row")
    };
    let row = RowId(id);
    h.sessions(1).await;
    let plan = h.task(&h.driver.task_of(0)).await;
    assert_eq!(
        (plan.kind, plan.row_id.clone()),
        (TaskKind::Plan, row.clone())
    );
    let prompt = h.driver.spec(0).prompt;
    assert!(
        prompt.contains("Add a CSV export to the history page"),
        "{prompt}"
    );
    assert!(prompt.contains("task.create"), "{prompt}");

    // The planner creates the tasks through the API, as its own session.
    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "claude-0".into(),
        },
    );
    let agent = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(0, "PABRICA_SESSION_TOKEN")));
    let create = |kind: TaskKind, title: &str, deps: Vec<TaskId>| {
        let mut t = NewTask::manual(row.clone(), title);
        t.kind = kind;
        t.depends_on = deps;
        Command::TaskCreate(t)
    };
    let Ok(Reply::Created { id: dev }) = agent
        .call(create(TaskKind::Develop, "Build the export", vec![]))
        .await
    else {
        panic!("the planner may create tasks on its own row")
    };
    let dev = TaskId(dev);
    let Ok(Reply::Created { id: test }) = agent
        .call(create(TaskKind::Test, "Test the export", vec![dev.clone()]))
        .await
    else {
        panic!("no test task")
    };
    let test = TaskId(test);
    let made = h.task(&dev).await;
    assert_eq!(made.origin, TaskOrigin::Agent);
    assert!(made.depends_on.contains(&plan.id), "waits for the planner");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        h.driver.count(),
        1,
        "nothing starts while the planner works"
    );

    // Once the plan is done, the scheduler runs what it created, in order.
    h.finish(0).await;
    h.sessions(2).await;
    assert_eq!(h.driver.task_of(1), dev);
    h.finish(1).await;
    h.sessions(3).await;
    assert_eq!(h.driver.task_of(2), test);
}

#[tokio::test]
async fn focus_and_wip_hold_across_rows() {
    let mut cfg = config();
    cfg.orchestrator.max_active_rows = 1;
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.feature("first").await;
    h.feature("second").await;
    h.sessions(1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(h.driver.count(), 1, "the second row waits for focus");
    // Finishing research keeps the top row first: its plan starts, not the second row.
    h.finish(0).await;
    h.sessions(2).await;
    let t = h.task(&h.driver.task_of(1)).await;
    assert_eq!(t.kind, TaskKind::Plan);
}

#[tokio::test]
async fn several_questions_at_once_keep_their_items_and_notify_in_full() {
    let h = H::new();
    h.feature("q").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    let items = vec![
        QuestionItem {
            question: "Which DB? A. Postgres, B. SQLite".into(),
            recommended: Some("A".into()),
        },
        QuestionItem {
            question: "Keep the old API?".into(),
            recommended: None,
        },
    ];
    h.call(Command::TaskBlock {
        id: id.clone(),
        question: String::new(),
        questions: items.clone(),
    })
    .await;
    let t = h.task(&id).await;
    assert_eq!(
        t.block,
        Some(BlockReason::Question {
            text: "2 questions for you".into(),
            questions: items,
        })
    );
    let n = h.notifications().await;
    let q = n.iter().find(|n| n.kind == NotificationKind::AgentQuestion);
    let body = &q.expect("question notification").body;
    assert!(
        body.contains("**Question 2 of 2.** Keep the old API?"),
        "{body}"
    );
    assert!(body.contains("**Recommended:** A"), "{body}");
}

#[tokio::test]
async fn a_silent_turn_blocks_on_me_and_my_reply_resumes_it() {
    let h = H::new();
    h.feature("q").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "c0".into(),
        },
    );
    h.driver.emit(
        0,
        AgentEvent::TurnEnded {
            is_error: false,
            last_text: "Which auth library?".into(),
        },
    );
    h.status_is(&id, TaskStatus::Blocked).await;
    let t = h.task(&id).await;
    assert_eq!(
        t.block,
        Some(BlockReason::Question {
            text: "Which auth library?".into(),
            questions: Vec::new(),
        })
    );
    assert!(
        h.notifications()
            .await
            .iter()
            .any(|n| n.kind == NotificationKind::AgentQuestion)
    );
    h.call(Command::TaskReply {
        id: id.clone(),
        text: "Use oauth2".into(),
    })
    .await;
    assert_eq!(h.task(&id).await.status, TaskStatus::InProgress);
    // The answer went to the live session, and no new session was started.
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        h.driver
            .controls(0)
            .iter()
            .any(|c| matches!(c, AgentControl::UserMessage(text) if text.contains("oauth2")))
    );
    assert_eq!(h.driver.count(), 1);
    let n = h.notifications().await;
    assert!(
        n.iter()
            .all(|n| n.resolved_at.is_some() || n.kind != NotificationKind::AgentQuestion)
    );
}

#[tokio::test]
async fn task_agents_may_report_without_asking_and_cards_show_one_tool_name() {
    let h = H::new();
    h.feature("r").await;
    h.sessions(1).await;
    let tools = h.driver.spec(0).allowed_tools;
    assert!(tools.contains(&"Bash(pabrica api task.complete *)".to_owned()));
    assert!(tools.contains(&"Bash(pabrica api task.block *)".to_owned()));
    h.driver.emit(
        0,
        AgentEvent::ToolUse {
            name: "Bash".into(),
            summary: "Bash: ls".into(),
        },
    );
    tokio::time::sleep(Duration::from_millis(30)).await;
    let Reply::Sessions(s) = h.call(Command::SessionList { task: None }).await else {
        panic!("sessions")
    };
    assert_eq!(s[0].last_action.as_deref(), Some("Bash: ls"));
}

#[tokio::test]
async fn a_completed_task_lets_its_last_turn_finish_so_usage_is_kept() {
    let h = H::new();
    h.feature("u").await;
    h.sessions(1).await;
    h.finish(0).await;
    h.control_sent(0, |c| *c == AgentControl::Finish).await;
    assert!(!h.driver.controls(0).contains(&AgentControl::Stop));
}

#[tokio::test]
async fn a_heredoc_report_runs_without_asking_but_other_commands_still_ask() {
    let h = H::new();
    h.feature("h").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    let report = format!(
        "pabrica api task.complete - <<'EOF'\n{{\"id\":\"{id}\",\"summary\":\"Found it (see lib.js)\"}}\nEOF"
    );
    h.driver.emit(
        0,
        AgentEvent::PermissionRequest {
            request_id: "r1".into(),
            tool: "Bash".into(),
            input: serde_json::json!({ "command": report }),
        },
    );
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        h.driver
            .controls(0)
            .contains(&AgentControl::PermissionReply {
                request_id: "r1".into(),
                allow: true,
                note: None
            })
    );
    assert_eq!(h.task(&id).await.status, TaskStatus::InProgress);
    h.driver.emit(
        0,
        AgentEvent::PermissionRequest {
            request_id: "r2".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "pabrica api config.patch '{}'"}),
        },
    );
    h.status_is(&id, TaskStatus::Blocked).await;
}

#[tokio::test]
async fn permission_requests_block_and_allow_resumes() {
    let h = H::new();
    h.feature("p").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    h.driver.emit(
        0,
        AgentEvent::PermissionRequest {
            request_id: "r1".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "npm install"}),
        },
    );
    h.status_is(&id, TaskStatus::Blocked).await;
    let n = h.notifications().await;
    let ask = n
        .iter()
        .find(|n| n.kind == NotificationKind::AgentPermission)
        .unwrap();
    assert!(ask.title.contains("npm install"));
    // Pressing Allow on the toast runs its command.
    let allow = ask.actions.iter().find(|a| a.label == "Allow").unwrap();
    h.call(allow.command.clone()).await;
    assert_eq!(h.task(&id).await.status, TaskStatus::InProgress);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        h.driver
            .controls(0)
            .contains(&AgentControl::PermissionReply {
                request_id: "r1".into(),
                allow: true,
                note: None
            })
    );
    // The slot was not given away: still one session.
    assert_eq!(h.driver.count(), 1);
}

#[tokio::test]
async fn a_multi_line_command_is_shown_whole_and_has_no_one_click_allow() {
    let h = H::new();
    h.feature("p").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    let command = "cat <<EOF > x\nhello\nEOF\nrm -rf ~";
    h.driver.emit(0, bash("r1", command));
    h.status_is(&id, TaskStatus::Blocked).await;
    let Some(BlockReason::PermissionRequest { detail, .. }) = h.task(&id).await.block else {
        panic!("not a permission block")
    };
    assert_eq!(detail, command);
    let n = h.notifications().await;
    let ask = n
        .iter()
        .find(|n| n.kind == NotificationKind::AgentPermission)
        .unwrap();
    assert!(ask.title.contains("+3 more lines"), "{}", ask.title);
    assert!(ask.body.contains("rm -rf ~"));
    let labels: Vec<&str> = ask.actions.iter().map(|a| a.label.as_str()).collect();
    assert_eq!(labels, ["Open to review", "Deny"]);
}

/// Starts a feature and lets its first task crash twice, so it blocks as Agent failed.
async fn failed_task(h: &H) -> TaskId {
    h.feature("crash").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    let started = AgentEvent::Started {
        claude_session_id: "c0".into(),
    };
    h.driver.emit(0, started);
    h.driver.emit(0, AgentEvent::Exited { code: Some(1) });
    h.sessions(2).await;
    h.driver.emit(1, AgentEvent::Exited { code: Some(1) });
    h.status_is(&id, TaskStatus::Blocked).await;
    id
}

#[tokio::test]
async fn try_again_resumes_the_failed_session_with_the_error_and_my_note() {
    let h = H::new();
    let id = failed_task(&h).await;
    let note = Some("The registry is back".to_owned());
    let r = h.call(Command::TaskRetry {
        id: id.clone(),
        note,
        fresh: false,
    });
    assert_eq!(r.await, Reply::Ok);
    h.sessions(3).await;
    let spec = h.driver.spec(2);
    assert_eq!(h.driver.task_of(2), id);
    assert_eq!(spec.resume.as_deref(), Some("c0"));
    assert!(
        spec.prompt.contains("stopped with an error"),
        "{}",
        spec.prompt
    );
    assert!(
        spec.prompt.ends_with("The registry is back"),
        "{}",
        spec.prompt
    );
}

#[tokio::test]
async fn start_over_runs_the_failed_task_on_a_fresh_session() {
    let h = H::new();
    let id = failed_task(&h).await;
    let r = h.call(Command::TaskRetry {
        id: id.clone(),
        note: None,
        fresh: true,
    });
    assert_eq!(r.await, Reply::Ok);
    h.sessions(3).await;
    assert_eq!(h.driver.task_of(2), id);
    assert_eq!(h.driver.spec(2).resume, None);
    assert_ne!(h.driver.spec(2).session, h.driver.spec(0).session);
}

#[tokio::test]
async fn only_a_failed_task_can_be_tried_again() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    h.feature("fine").await;
    let id = h.tasks().await[0].id.clone();
    let r = h.engine.call(Command::TaskRetry {
        id,
        note: None,
        fresh: false,
    });
    assert_eq!(r.await.unwrap_err().code, ErrorCode::Rule);
}

#[tokio::test]
async fn a_clone_that_is_not_free_sends_the_task_back_to_the_queue_not_blocked() {
    let h = H::new();
    *h.ws.ensure_error.lock().unwrap() = Some(format!(
        "{} app: C:\\c\\1: it has uncommitted changes",
        crate::state::NO_FREE_CLONE
    ));
    h.feature("dirty").await;
    // The failed launch never reaches the driver; the requeued task starts on the next pass.
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    assert_ne!(h.task(&id).await.status, TaskStatus::Blocked);
    assert!(h.task(&id).await.block.is_none());
}

#[tokio::test]
async fn a_crash_retries_once_with_resume_then_blocks() {
    let h = H::new();
    h.feature("crash").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "c0".into(),
        },
    );
    h.driver.emit(0, AgentEvent::Exited { code: Some(1) });
    h.sessions(2).await;
    assert_eq!(h.driver.spec(1).resume.as_deref(), Some("c0"));
    assert_eq!(h.driver.task_of(1), id);
    h.driver.emit(1, AgentEvent::Exited { code: Some(1) });
    h.status_is(&id, TaskStatus::Blocked).await;
    assert!(matches!(
        h.task(&id).await.block,
        Some(BlockReason::AgentFailed { .. })
    ));
    assert!(
        h.notifications()
            .await
            .iter()
            .any(|n| n.kind == NotificationKind::AgentFailed && n.level == Level::Warning)
    );
}

#[tokio::test]
async fn a_ready_card_says_the_queue_is_paused_until_it_resumes() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    h.feature("held").await;
    let held = |b: &BoardSnapshot| b.rows[0].tasks.iter().any(|t| t.queue_paused);
    assert!(
        held(&h.board().await),
        "the first task waits only on the pause"
    );
    h.call(Command::OrchestratorResume).await;
    assert!(!held(&h.board().await));
}

#[tokio::test]
async fn pr_refresh_feeds_the_polled_events_in() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("refresh").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    let fail = EventKind::CiFailed {
        head_sha: "abc".into(),
        checks: vec!["build".into()],
    };
    *h.provider.refreshed.lock().unwrap() = vec![IntegrationEvent::new(
        EntityRef::Pr(pr_ref()),
        fail,
        h.clock.now(),
    )];
    h.call(Command::PrRefresh { pr: pr_ref() }).await;
    h.until(|| async { h.tasks().await.iter().any(|t| t.kind == TaskKind::FixCi) })
        .await;
}

#[tokio::test]
async fn row_folder_readies_the_workspace_and_names_it() {
    let h = H::new();
    let row = h.feature("files").await;
    match h.call(Command::RowFolder { id: row }).await {
        Reply::Folder { path, untrusted } => {
            assert!(!path.as_os_str().is_empty());
            assert!(!untrusted, "my own feature row");
        }
        r => panic!("{r:?}"),
    }
}

#[tokio::test]
async fn update_branch_merges_and_pushes_and_a_conflict_makes_a_resolve_task() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("behind").await;
    let e = h
        .engine
        .call(Command::RowUpdateBranch { id: row.clone() })
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::Rule, "no PR yet");
    h.call(Command::RowUpdate {
        id: row.clone(),
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    let r = h.call(Command::RowUpdateBranch { id: row.clone() }).await;
    assert_eq!(r, Reply::BranchUpdated(BranchUpdate::Merged));
    assert_eq!(*h.ws.pushed.lock().unwrap(), std::slice::from_ref(&row));
    *h.ws.merge.lock().unwrap() = Some(MergeOutcome::Conflict {
        head_sha: "abc".into(),
    });
    let r = h.call(Command::RowUpdateBranch { id: row }).await;
    assert_eq!(r, Reply::BranchUpdated(BranchUpdate::Conflict));
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::ResolveConflict)
    })
    .await;
}

#[tokio::test]
async fn refresh_all_makes_every_provider_poll_everything_now() {
    let h = H::new();
    assert_eq!(h.call(Command::PrRefreshAll).await, Reply::Ok);
    assert_eq!(*h.provider.all_due.lock().unwrap(), 1);
}

#[tokio::test]
async fn a_row_with_no_repo_says_so_instead_of_an_os_error() {
    let h = H::new();
    let row = match h
        .call(Command::RowCreate(NewRow::new(
            RowKind::WorkItem,
            "no repo",
        )))
        .await
    {
        Reply::Created { id } => RowId(id),
        r => panic!("{r:?}"),
    };
    let e = h
        .engine
        .call(Command::RowFolder { id: row })
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
    assert!(e.message.contains("no repo"), "{}", e.message);
}

#[tokio::test]
async fn an_event_task_kind_switched_off_is_not_made() {
    let mut cfg = config();
    cfg.orchestrator.event_tasks_off.insert(TaskKind::FixCi);
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("ci off").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    h.integrate(EventKind::CiFailed {
        head_sha: "abc".into(),
        checks: vec!["build".into()],
    });
    h.integrate(EventKind::MergeConflict {
        head_sha: "abc".into(),
    });
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::ResolveConflict)
    })
    .await;
    assert!(!h.tasks().await.iter().any(|t| t.kind == TaskKind::FixCi));
}

#[tokio::test]
async fn repeat_ci_failures_make_one_task() {
    let h = H::new();
    // Paused, so the repair task stays Waiting and can be superseded.
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("ci").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    let fail = EventKind::CiFailed {
        head_sha: "abc".into(),
        checks: vec!["build".into()],
    };
    h.integrate(fail.clone());
    h.integrate(fail);
    h.call(Command::Version).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    let n = h
        .tasks()
        .await
        .iter()
        .filter(|t| t.kind == TaskKind::FixCi)
        .count();
    assert_eq!(n, 1);
    // A green commit supersedes the repair nobody started.
    h.integrate(EventKind::CiPassed {
        head_sha: "def".into(),
    });
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::FixCi && t.resolution == Some(Resolution::Superseded))
    })
    .await;
}

fn claude_mention(id: &str, author: &str) -> EventKind {
    EventKind::ClaudeMention {
        comment_id: id.into(),
        author: author.into(),
        excerpt: "@claude why is this slow?".into(),
        url: format!("https://github.com/o/r/pull/7#issuecomment-{id}"),
    }
}

#[tokio::test]
async fn my_claude_mention_runs_on_github_then_turns_answered_for_me() {
    let h = H::new();
    let row = h.feature("mention").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    let mentions = || async {
        h.tasks()
            .await
            .into_iter()
            .filter(|t| t.kind == TaskKind::ClaudeMention)
            .collect::<Vec<_>>()
    };
    // Resent until the poller has told the engine who I am; the key dedupes the repeats.
    h.until(|| async {
        h.integrate(claude_mention("1", "sam"));
        h.integrate(claude_mention("2", "octo-me"));
        !mentions().await.is_empty()
    })
    .await;
    let found = mentions().await;
    assert_eq!(found.len(), 1, "only my own @claude makes a task");
    let id = found[0].id.clone();
    assert_eq!(found[0].status, TaskStatus::InProgress);
    assert_eq!(found[0].assignee, None);
    assert_eq!(found[0].session, None, "no local agent runs it");

    h.integrate(EventKind::ClaudeAnswered {
        comment_id: "2".into(),
        author: "claude[bot]".into(),
        excerpt: "It sorts on every poll.".into(),
        url: "https://github.com/o/r/pull/7#issuecomment-3".into(),
        body: String::new(),
    });
    h.status_is(&id, TaskStatus::Answered).await;
    let t = h.task(&id).await;
    assert_eq!(t.assignee, Some(AgentId::me()));
    assert_eq!(
        t.answer.map(|a| a.excerpt),
        Some("It sorts on every poll.".into())
    );
    let note = h
        .notifications()
        .await
        .into_iter()
        .find(|n| n.kind == NotificationKind::ClaudeAnswered)
        .expect("a Claude answered notification");
    assert_eq!(note.target, Some(EntityRef::Task(id.clone())));

    h.call(Command::TaskClose {
        id: id.clone(),
        resolution: Resolution::Done,
        note: None,
    })
    .await;
    h.status_is(&id, TaskStatus::Closed).await;
    let note = h
        .notifications()
        .await
        .into_iter()
        .find(|n| n.kind == NotificationKind::ClaudeAnswered)
        .unwrap();
    assert!(note.resolved_at.is_some(), "closing it clears the toast");
}

#[tokio::test]
async fn my_claude_mention_on_an_issue_opens_a_row_that_closes_when_read() {
    const ISSUE: &str = "https://github.com/acme/web/issues/5";
    let h = H::new();
    let on_issue = |kind: EventKind| {
        let ev = IntegrationEvent::new(EntityRef::Url(ISSUE.into()), kind, h.clock.now());
        h.events_in.send(vec![ev]).unwrap();
    };
    let issue_rows = || async {
        h.board()
            .await
            .rows
            .into_iter()
            .filter(|r| r.row.title == "Issue acme/web#5")
            .collect::<Vec<_>>()
    };
    h.until(|| async {
        on_issue(claude_mention("1", "sam"));
        on_issue(claude_mention("2", "octo-me"));
        !issue_rows().await.is_empty()
    })
    .await;
    let rows = issue_rows().await;
    assert_eq!(rows.len(), 1, "one row per issue");
    assert_eq!(rows[0].row.kind, RowKind::Personal);
    assert_eq!(rows[0].row.body_md, ISSUE);
    let tasks: Vec<Task> = rows[0].tasks.iter().map(|t| t.task.clone()).collect();
    assert_eq!(
        tasks.len(),
        1,
        "only my own @claude makes a task: {tasks:?}"
    );
    let id = tasks[0].id.clone();

    on_issue(EventKind::ClaudeAnswered {
        comment_id: "2".into(),
        author: "claude[bot]".into(),
        excerpt: "It loops on the redirect.".into(),
        url: format!("{ISSUE}#issuecomment-3"),
        body: String::new(),
    });
    h.status_is(&id, TaskStatus::Answered).await;

    h.call(Command::TaskClose {
        id: id.clone(),
        resolution: Resolution::Done,
        note: None,
    })
    .await;
    h.until(|| async { !issue_rows().await[0].row.is_open() })
        .await;
    // A repeat of the handled mention does not open the row again.
    on_issue(claude_mention("2", "octo-me"));
    h.feature("barrier").await;
    assert_eq!(issue_rows().await.len(), 1);
}

#[tokio::test]
async fn my_mention_waits_for_an_identity_that_failed_at_start() {
    let provider = FakeProvider::default();
    *provider.identity_failures.lock().unwrap() = 1;
    let h = H::build(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        config(),
        provider,
        None,
    );
    let row = h.feature("mention").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    // Sent once: the start-up identity call failed, so the event waits for a second one.
    h.integrate(claude_mention("2", "octo-me"));
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::ClaudeMention)
    })
    .await;
}

#[tokio::test]
async fn a_refused_token_is_not_polled_every_interval() {
    let provider = FakeProvider {
        refuse: true,
        ..FakeProvider::default()
    };
    let polls = provider.polls.clone();
    let _h = H::build(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        config(),
        provider,
        Some(Duration::from_millis(10)),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        *polls.lock().unwrap(),
        1,
        "the poller backs off after a sign-in failure"
    );
}

#[tokio::test]
async fn an_unanswered_merge_confirm_expires() {
    let h = H::new();
    merge_ready(&h).await;
    let engine = h.engine.clone();
    let merge = tokio::spawn(async move {
        engine
            .call(Command::PrMerge {
                pr: pr_ref(),
                method: MergeMethod::Squash,
            })
            .await
    });
    while !matches!(
        h.events.recv_async().await.unwrap(),
        Event::ConfirmRequest { .. }
    ) {}
    h.clock.advance(chrono::Duration::minutes(11));
    h.feature("tick").await;
    let err = merge.await.unwrap().unwrap_err();
    assert_eq!(err.code, ErrorCode::Denied);
    assert!(h.provider.actions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn merge_waits_for_confirm_then_cleanup_closes_the_row() {
    let h = H::new();
    let row = h.feature("merge me").await;
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "x", ""));
    h.call(Command::RowUpdate {
        id: row.clone(),
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    // Close the pipeline by hand so only the merge flow is left.
    for t in h.tasks().await {
        let _ = h
            .engine
            .call(Command::TaskClose {
                id: t.id,
                resolution: Resolution::Done,
                note: None,
            })
            .await;
    }
    let base = h.driver.count();
    // Past the 30 s window that groups toasts for one row.
    h.clock.advance(chrono::Duration::seconds(31));
    h.integrate(EventKind::PrMergeReady {
        head_sha: "abc".into(),
    });
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.status == TaskStatus::Blocked)
    })
    .await;
    let n = h.notifications().await;
    let ready = n
        .iter()
        .find(|n| n.kind == NotificationKind::MergeReady)
        .unwrap();
    h.until(|| async { h.notifier.shown().iter().any(|s| s.id == ready.id) })
        .await;
    // Merge from the toast: the engine asks for a confirmation first.
    let merge = ready.actions.iter().find(|a| a.label == "Merge").unwrap();
    let engine = h.engine.clone();
    let cmd = merge.command.clone();
    let pending = tokio::spawn(async move { engine.call(cmd).await });
    let confirm = loop {
        if let Ok(Event::ConfirmRequest { id, .. }) = h.events.recv_async().await {
            break id;
        }
    };
    assert!(h.provider.actions.lock().unwrap().is_empty());
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Merged, "x", ""));
    h.call(Command::AppConfirm {
        id: confirm,
        allow: true,
        for_connection: false,
    })
    .await;
    assert_eq!(pending.await.unwrap(), Ok(Reply::Ok));
    assert!(matches!(
        h.provider.actions.lock().unwrap()[0],
        ProviderAction::Merge { .. }
    ));
    // Merged: the merge task closes and an agent gets the cleanup.
    let cleanup_session = || async {
        for n in base..h.driver.count() {
            if h.task(&h.driver.task_of(n)).await.kind == TaskKind::CleanupMerged {
                return Some(n);
            }
        }
        None
    };
    h.until(|| async { cleanup_session().await.is_some() })
        .await;
    let n = cleanup_session().await.unwrap();
    assert!(
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.resolution == Some(Resolution::Done))
    );
    h.finish(n).await;
    h.until(|| async { !h.board().await.rows[0].row.is_open() })
        .await;
    h.until(|| async { h.ws.removed.lock().unwrap().contains(&row) })
        .await;
    assert!(
        h.notifications()
            .await
            .iter()
            .any(|n| n.kind == NotificationKind::RowClosed)
    );
}

#[tokio::test]
async fn closing_human_review_marks_the_pr_ready() {
    let h = H::new();
    let row = h.feature("ready").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    let human = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap();
    h.call(Command::TaskClose {
        id: human.id,
        resolution: Resolution::Done,
        note: None,
    })
    .await;
    h.until(|| async {
        h.provider
            .actions
            .lock()
            .unwrap()
            .contains(&ProviderAction::MarkReady(pr_ref()))
    })
    .await;
    // The board then sends `pr.mark_ready` too: no second call to the provider.
    h.call(Command::PrMarkReady { pr: pr_ref() }).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(h.provider.actions.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn review_requests_become_pr_review_rows_that_close_on_merge() {
    let h = H::new();
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "feat", "Implements AB#55"));
    h.integrate(EventKind::ReviewRequested);
    h.until(|| async { h.board().await.rows.len() == 1 }).await;
    let row = h.board().await.rows.remove(0);
    assert_eq!(row.row.kind, RowKind::PrReview);
    assert_eq!(row.row.pr, Some(pr_ref()));
    h.integrate(EventKind::PrMerged);
    h.until(|| async { !h.board().await.rows[0].row.is_open() })
        .await;
}

#[tokio::test]
async fn my_reset_approval_and_my_comments_on_someone_elses_pr_become_tasks() {
    let h = H::new();
    // Nobody else approves, so the reset needs me.
    let mut waiting = detail(PrState::Open, "feat", "");
    waiting.snapshot.review = ReviewDecision::ReviewRequired;
    h.provider.details.lock().unwrap().insert(pr_ref(), waiting);
    // No row tracks the PR yet: the reset opens a PR review row, like a review request.
    h.integrate(EventKind::MyApprovalReset {
        head_sha: "abc1234".into(),
    });
    let kind_of = |k: TaskKind| move |t: &Task| t.kind == k;
    h.until(|| async { h.tasks().await.iter().any(kind_of(TaskKind::ReReview)) })
        .await;
    let row = h.board().await.rows.remove(0).row;
    assert_eq!(row.kind, RowKind::PrReview);
    let again = h
        .tasks()
        .await
        .into_iter()
        .find(kind_of(TaskKind::ReReview))
        .unwrap();
    assert_eq!(again.status, TaskStatus::Blocked);
    assert!(again.is_assigned_to_me());
    assert_eq!(again.block, Some(BlockReason::HumanReview));
    let n = h.notifications().await;
    assert!(
        n.iter()
            .any(|n| n.kind == NotificationKind::HumanReviewReady
                && n.title.starts_with("Your approval was reset"))
    );

    // My comments: an FYI makes nothing, a change request waits on the author.
    let comment = |id: &str, text: &str| EventKind::MyReviewComment {
        thread_id: id.into(),
        excerpt: text.into(),
        url: format!("https://github.com/o/app/pull/7#discussion_{id}"),
        wants_change: comment_wants_change(text),
    };
    h.integrate(comment("T1", "fyi: this pattern is fine"));
    h.integrate(comment("T2", "Cap the backoff at 30 seconds"));
    h.until(|| async { h.tasks().await.iter().any(kind_of(TaskKind::AwaitAuthor)) })
        .await;
    let waiting = h
        .tasks()
        .await
        .into_iter()
        .find(kind_of(TaskKind::AwaitAuthor))
        .unwrap();
    assert_eq!(waiting.status, TaskStatus::Waiting);
    assert_eq!(
        h.tasks()
            .await
            .iter()
            .filter(|t| t.origin != TaskOrigin::Pipeline)
            .count(),
        2,
        "the FYI made no task"
    );
    h.call(Command::RowUpdate {
        id: row.id.clone(),
        patch: RowPatch {
            hold: Some(false),
            ..Default::default()
        },
    })
    .await;
    // The pipeline starts; the comment still waits on the author.
    h.sessions(1).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    for n in 0..h.driver.count() {
        assert_ne!(h.driver.task_of(n), waiting.id);
    }

    h.integrate(EventKind::MyCommentAnswered {
        thread_id: "T2".into(),
        reply_id: "C9".into(),
        author: "sam".into(),
        excerpt: "Capped it at 30s".into(),
        url: "https://github.com/o/app/pull/7#discussion_C9".into(),
    });
    // Finish the other review sessions until one picks up the check.
    let check = loop {
        let mut found = None;
        for n in 0..h.driver.count() {
            if h.driver.task_of(n) == waiting.id {
                found = Some(n);
            }
        }
        if let Some(n) = found {
            break n;
        }
        let n = h.driver.count() - 1;
        if h.task(&h.driver.task_of(n)).await.is_open() {
            h.finish(n).await;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let t = h.task(&waiting.id).await;
    assert_eq!(t.kind, TaskKind::CheckReply);
    assert!(t.body_md.contains("Capped it at 30s"));
    assert!(
        h.driver.spec(check).untrusted,
        "someone else's code: read only"
    );
    let verdict = "1. Made? Yes.\n2. Right? Yes, the cap is applied in backoff().";
    h.call(Command::TaskBlock {
        id: waiting.id.clone(),
        question: verdict.into(),
        questions: Vec::new(),
    })
    .await;
    let t = h.task(&waiting.id).await;
    assert_eq!(t.status, TaskStatus::Blocked);
    assert!(t.is_assigned_to_me(), "mine to verify");
    let arts = match h
        .call(Command::ArtifactList {
            row: row.id.clone(),
        })
        .await
    {
        Reply::Artifacts(a) => a,
        r => panic!("{r:?}"),
    };
    assert!(
        arts.iter()
            .any(|a| a.title == "Reply verdict" && a.content_md == verdict)
    );

    // I approve again: the review-again task is done.
    h.integrate(EventKind::MyApproved {
        head_sha: "abc1234".into(),
    });
    h.until(|| async { h.task(&again.id).await.resolution == Some(Resolution::Done) })
        .await;
}

#[tokio::test]
async fn someone_elses_pr_is_reviewed_read_only_after_i_release_it() {
    let h = H::new();
    // The workspace's note on where the PR's diff is reaches the reviewer.
    *h.ws.brief.lock().unwrap() = Some("The diff is in .pabrica-review/pr.diff".into());
    // Not approved yet, so the summary and review run.
    let mut waiting = detail(PrState::Open, "feat", "");
    waiting.snapshot.review = ReviewDecision::ReviewRequired;
    h.provider.details.lock().unwrap().insert(pr_ref(), waiting);
    h.integrate(EventKind::ReviewRequested);
    h.until(|| async { h.board().await.rows.len() == 1 }).await;
    let row = h.board().await.rows.remove(0).row;
    assert!(row.hold, "an auto-tracked review starts on hold");
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(h.driver.count(), 0);
    h.call(Command::RowUpdate {
        id: row.id,
        patch: RowPatch {
            hold: Some(false),
            ..Default::default()
        },
    })
    .await;
    h.sessions(1).await;
    assert!(h.driver.spec(0).untrusted);
    assert!(
        h.driver
            .spec(0)
            .system_append
            .ends_with("\n\nThe diff is in .pabrica-review/pr.diff")
    );
    let id = h.driver.task_of(0);
    h.driver.emit(0, bash("r1", "npm install"));
    h.driver.emit(0, bash("r2", "pabrica api task.get '{}'"));
    h.driver.emit(0, bash("r3", "pabrica api task.get & calc"));
    h.driver.emit(0, bash("r4", "cat a.rs; ls"));
    h.driver.emit(0, bash("r5", "pabrica api row.create '{}'"));
    h.driver.emit(
        0,
        bash(
            "r6",
            "pabrica api task.block '{\"id\":\"task_other\",\"question\":\"q\"}'",
        ),
    );
    let seen = Mutex::new(Vec::new());
    h.until(|| async {
        let mut s = seen.lock().unwrap();
        s.extend(h.driver.controls(0));
        s.len() >= 6
    })
    .await;
    let allowed: Vec<(String, bool)> = seen
        .into_inner()
        .unwrap()
        .into_iter()
        .filter_map(|c| match c {
            AgentControl::PermissionReply {
                request_id, allow, ..
            } => Some((request_id, allow)),
            _ => None,
        })
        .collect();
    assert_eq!(
        allowed,
        vec![
            ("r1".into(), false),
            ("r2".into(), true),
            ("r3".into(), false),
            ("r4".into(), false),
            ("r5".into(), false),
            ("r6".into(), false)
        ]
    );
    assert_eq!(h.task(&id).await.status, TaskStatus::InProgress);
}

#[tokio::test]
async fn a_pr_on_a_rows_branch_is_linked() {
    let h = H::new();
    h.feature("Branchy").await;
    h.sessions(1).await;
    let branch = h.board().await.rows[0].row.branch.clone().unwrap();
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, &branch, ""));
    h.integrate(EventKind::PrOpened { draft: true });
    h.until(|| async { h.board().await.rows[0].row.pr == Some(pr_ref()) })
        .await;
}

#[tokio::test]
async fn a_pr_on_the_same_branch_in_another_repo_is_not_linked() {
    let h = H::new();
    h.feature("Branchy").await;
    h.sessions(1).await;
    let branch = h.board().await.rows[0].row.branch.clone().unwrap();
    let other = PrRef {
        repo: "someone/else".into(),
        ..pr_ref()
    };
    let mut d = detail(PrState::Open, &branch, "");
    d.snapshot.pr = other.clone();
    h.provider.details.lock().unwrap().insert(other.clone(), d);
    let ev = IntegrationEvent::new(
        EntityRef::Pr(other),
        EventKind::PrOpened { draft: true },
        t0(),
    );
    h.events_in.send(vec![ev]).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(h.board().await.rows[0].row.pr, None);
}

#[tokio::test]
async fn sessions_resume_after_a_restart() {
    let store = Arc::new(MemoryStore::new());
    let driver = LiveDriver::default();
    let h = H::with(store.clone(), driver.clone(), config());
    h.feature("survive").await;
    h.sessions(1).await;
    let id = driver.task_of(0);
    driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "claude-xyz".into(),
        },
    );
    h.until(|| async {
        store
            .snapshot()
            .sessions
            .iter()
            .any(|s| s.claude_session_id.as_deref() == Some("claude-xyz"))
    })
    .await;
    // Kill the engine mid-session.
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;

    let h2 = H::with(store.clone(), driver.clone(), config());
    h2.sessions(2).await;
    let spec = driver.spec(1);
    assert_eq!(spec.resume.as_deref(), Some("claude-xyz"));
    assert_eq!(spec.prompt, "Continue where you stopped.");
    assert_eq!(driver.task_of(1), id);
    assert_eq!(h2.task(&id).await.status, TaskStatus::InProgress);
}

#[tokio::test]
async fn the_first_tick_prunes_old_read_notifications_and_keeps_unread_ones() {
    let store = Arc::new(MemoryStore::new());
    let old = |key: &str, read: bool| Notification {
        id: NotificationId::new(),
        kind: NotificationKind::MergeReady,
        level: Level::Info,
        title: key.into(),
        body: String::new(),
        target: None,
        actions: vec![],
        dedupe_key: key.into(),
        created_at: t0() - chrono::Duration::days(100),
        read_at: read.then(t0),
        resolved_at: None,
    };
    let (read, unread) = (old("old-read", true), old("old-unread", false));
    store
        .apply(vec![
            Change::Notification(read.clone()),
            Change::Notification(unread.clone()),
        ])
        .await
        .unwrap();
    let h = H::with(store, LiveDriver::default(), config());
    h.until(|| async { !h.notifications().await.iter().any(|n| n.id == read.id) })
        .await;
    assert!(h.notifications().await.iter().any(|n| n.id == unread.id));
}

#[tokio::test]
async fn reminders_fire_once_even_after_a_restart() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    let at = t0() + chrono::Duration::minutes(5);
    h.call(Command::TodoCreate(NewTodo {
        title: "Send KPIs".into(),
        body_md: String::new(),
        due_at: None,
        links: vec![],
        reminders: vec![ReminderWhen::At { at }],
    }))
    .await;
    assert!(h.notifications().await.is_empty());
    h.clock.advance(chrono::Duration::minutes(6));
    h.call(Command::Version).await;
    let n = h.notifications().await;
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].kind, NotificationKind::Reminder);
    h.until(|| async { h.notifier.shown().len() == 1 }).await;
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let h2 = H::with(store, LiveDriver::default(), config());
    h2.clock.advance(chrono::Duration::minutes(10));
    h2.call(Command::Version).await;
    assert_eq!(h2.notifications().await.len(), 1);
}

#[tokio::test]
async fn history_folds_quick_revisits_and_keeps_pins() {
    let h = H::new();
    let row = h.feature("visited").await;
    let target = EntityRef::Row(row);
    for _ in 0..2 {
        h.call(Command::HistoryRecord {
            target: target.clone(),
        })
        .await;
    }
    h.clock.advance(chrono::Duration::minutes(2));
    h.call(Command::HistoryRecord {
        target: target.clone(),
    })
    .await;
    let list = match h
        .call(Command::HistoryList {
            filter: HistoryFilter::default(),
        })
        .await
    {
        Reply::History(l) => l,
        r => panic!("{r:?}"),
    };
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].title, "visited");
    h.call(Command::HistoryPin {
        target: target.clone(),
        pinned: true,
    })
    .await;
    h.call(Command::HistoryClear { before: None }).await;
    match h.call(Command::HistoryRecent { limit: 15 }).await {
        Reply::Recent(r) => assert!(r[0].pinned),
        r => panic!("{r:?}"),
    }
}

#[tokio::test]
async fn pause_stops_new_work() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    h.feature("held").await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(h.driver.count(), 0);
    h.call(Command::OrchestratorResume).await;
    h.sessions(1).await;
}

#[tokio::test]
async fn send_back_reopens_with_my_note() {
    let h = H::new();
    h.feature("again").await;
    h.sessions(1).await;
    h.finish(0).await;
    h.sessions(2).await;
    let research = h.driver.task_of(0);
    h.call(Command::TaskReopen {
        id: research.clone(),
        note: Some("cover the edge cases".into()),
    })
    .await;
    // The one architect is on the plan; research goes next once it is free.
    h.finish(1).await;
    h.until(|| async { (2..h.driver.count()).any(|n| h.driver.task_of(n) == research) })
        .await;
    let n = (2..h.driver.count())
        .find(|&n| h.driver.task_of(n) == research)
        .unwrap();
    assert!(h.driver.spec(n).prompt.contains("cover the edge cases"));
}

#[tokio::test]
async fn take_over_of_a_simulated_session_starts_a_new_claude() {
    let h = H::new();
    h.feature("demo").await;
    h.sessions(1).await;
    let task = h.driver.task_of(0);
    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: format!("{}s1", crate::sim::SIM_SESSION_PREFIX),
        },
    );
    let session = loop {
        let t = h.task(&task).await;
        if let Some(s) = t.session
            && h.store_has_claude_id().await
        {
            break s;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let size = PtySize { rows: 24, cols: 80 };
    let r = h
        .call(Command::TerminalOpen {
            target: TerminalTarget::Session { id: session },
            size,
        })
        .await;
    assert!(matches!(r, Reply::Terminal { .. }), "{r:?}");
    let pty = h.ptys.0.lock().unwrap()[0].spec.clone();
    assert!(pty.args.is_empty(), "{:?}", pty.args);
    assert!(pty.cwd.is_dir());
}

#[tokio::test]
async fn take_over_pauses_the_agent_and_hands_back_on_exit() {
    let h = H::new();
    h.feature("by hand").await;
    h.sessions(1).await;
    let task = h.driver.task_of(0);
    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "claude-1".into(),
        },
    );
    let session = loop {
        let t = h.task(&task).await;
        if let Some(s) = t.session
            && h.store_has_claude_id().await
        {
            break s;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let size = PtySize { rows: 24, cols: 80 };
    let id = match h
        .call(Command::TerminalOpen {
            target: TerminalTarget::Session {
                id: session.clone(),
            },
            size,
        })
        .await
    {
        Reply::Terminal { id } => id,
        r => panic!("{r:?}"),
    };
    // The headless process was told to stop, and its exit is not a crash.
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(h.driver.controls(0).contains(&AgentControl::Stop));
    h.driver.emit(0, AgentEvent::Exited { code: Some(0) });
    let pty = h.ptys.0.lock().unwrap()[0].spec.clone();
    assert_eq!(pty.args, ["--resume", "claude-1"]);
    assert!(
        pty.env
            .iter()
            .any(|(k, v)| k == "PABRICA_TASK_ID" && v == &task.0)
    );
    assert!(
        pty.env
            .iter()
            .any(|(k, v)| k == "PABRICA_SOCKET" && v == "test-socket")
    );

    // Output before the first resize waits for the view.
    let term = h.engine.subscribe(Topics::terminal(id));
    let out = h.ptys.0.lock().unwrap()[0].output.clone();
    out.send(b"hello".to_vec()).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(term.is_empty());
    h.call(Command::TerminalResize { id, size }).await;
    let first = match tokio::time::timeout(Duration::from_secs(2), term.recv_async()).await {
        Ok(Ok(Event::TerminalOutput { bytes, .. })) => bytes,
        e => panic!("{e:?}"),
    };
    assert_eq!(first, b"hello");
    h.call(Command::TerminalInput {
        id,
        bytes: b"y".to_vec(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let inputs: Vec<PtyInput> = h.ptys.0.lock().unwrap()[0].input.drain().collect();
    assert!(inputs.contains(&PtyInput::Bytes(b"y".to_vec())));
    assert_eq!(h.task(&task).await.status, TaskStatus::InProgress);
    assert_eq!(h.driver.count(), 1, "no agent restarts while I hold it");

    // I close the terminal without finishing: the agent resumes the same session.
    let pty = h.ptys.0.lock().unwrap().remove(0);
    drop(pty.output);
    pty.exited.send(Some(0)).unwrap();
    drop(out);
    h.sessions(2).await;
    assert_eq!(h.driver.spec(1).resume.as_deref(), Some("claude-1"));
    assert_eq!(h.driver.task_of(1), task);
}

fn with_github_account() -> Config {
    let mut c = config();
    c.integrations.github.push(
        serde_json::from_value(serde_json::json!({"id": "github:work", "host": "github.com"}))
            .unwrap(),
    );
    c
}

fn github_draft(token: &str) -> IntegrationDraft {
    IntegrationDraft::Github {
        host: "github.com".into(),
        token: token.into(),
    }
}

#[tokio::test]
async fn integration_test_uses_the_typed_token_then_the_saved_one() {
    let mut cfg = with_github_account();
    cfg.network.proxy = Some("http://proxy.corp:8080".into());
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    let test = |t: &str| {
        h.engine.call(Command::IntegrationTest {
            draft: github_draft(t),
        })
    };
    match test("typed").await {
        Ok(Reply::Identity(me)) => assert_eq!(me.login, "octo-me"),
        r => panic!("{r:?}"),
    }
    // Blank and nothing saved: a clear message, no connection attempt.
    let err = test(" ").await.unwrap_err();
    assert!(err.message.contains("No token"), "{}", err.message);

    h.secrets
        .set(&SecretKey("github:work".into()), "saved")
        .unwrap();
    assert!(matches!(test("").await, Ok(Reply::Identity(_))));
    let err = test("bad").await.unwrap_err();
    assert!(err.message.contains("refused the token"), "{}", err.message);

    let seen = h.connector.0.lock().unwrap().clone();
    let tokens: Vec<&str> = seen.iter().map(|(_, t, _)| t.as_str()).collect();
    assert_eq!(tokens, ["typed", "saved", "bad"]);
    assert!(seen.iter().all(|(id, _, proxy)| id.0 == "github:work"
        && proxy.as_deref() == Some("http://proxy.corp:8080")));
}

#[tokio::test]
async fn integration_status_lists_accounts_that_are_not_connected() {
    let h = H::with(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        with_github_account(),
    );
    match h.call(Command::IntegrationStatus).await {
        Reply::Integrations(list) => {
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].id.0, "github:work");
            assert_eq!(list[0].state, HealthState::AuthFailed);
            assert!(list[0].message.as_deref().unwrap().contains("save a token"));
        }
        r => panic!("{r:?}"),
    }
}

impl H {
    /// Each configured account's status line, by id.
    async fn status(&self) -> HashMap<String, String> {
        match self.call(Command::IntegrationStatus).await {
            Reply::Integrations(list) => list
                .into_iter()
                .map(|h| (h.id.0, h.message.unwrap_or_default()))
                .collect(),
            r => panic!("{r:?}"),
        }
    }

    async fn set_token(&self, id: &str, token: &str) {
        let key = SecretKey(id.into());
        let r = self.call(Command::SecretSet {
            key,
            value: token.into(),
        });
        assert_eq!(r.await, Reply::Ok);
    }
}

#[tokio::test]
async fn tokens_and_accounts_apply_without_a_restart() {
    let mut cfg = with_github_account();
    cfg.integrations.gitlab.push(
        serde_json::from_value(
            serde_json::json!({"id": "gitlab:lab", "base_url": "https://gitlab.example"}),
        )
        .unwrap(),
    );
    let h = H::with(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        cfg.clone(),
    );
    assert!(h.status().await["github:work"].contains("save a token"));

    h.set_token("github:work", "t1").await;
    h.set_token("gitlab:lab", "g1").await;
    assert_eq!(h.factory.built("github:work"), ["t1"]);
    assert_eq!(h.status().await["github:work"], "Not checked yet");

    // The same token again changes nothing; a new one rebuilds only that account.
    h.set_token("github:work", "t1").await;
    h.set_token("github:work", "t2").await;
    assert_eq!(h.factory.built("github:work"), ["t1", "t2"]);
    assert_eq!(h.factory.built("gitlab:lab"), ["g1"]);

    // An edited account is rebuilt; an untouched one keeps running.
    cfg.integrations.github[0].claude_bot = "my-claude[bot]".into();
    h.config.set(cfg.clone());
    h.until(|| async { h.factory.built("github:work").len() == 3 })
        .await;
    assert_eq!(h.factory.built("gitlab:lab"), ["g1"]);

    // A removed account stops; a removed token disconnects.
    cfg.integrations.github.clear();
    h.config.set(cfg.clone());
    h.until(|| async { !h.status().await.contains_key("github:work") })
        .await;
    let key = SecretKey("gitlab:lab".into());
    assert_eq!(h.call(Command::SecretDelete { key }).await, Reply::Ok);
    assert!(h.status().await["gitlab:lab"].contains("save a token"));
}

#[tokio::test]
async fn a_new_network_proxy_rebuilds_every_provider_with_it() {
    let mut cfg = with_github_account();
    let h = H::with(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        cfg.clone(),
    );
    h.set_token("github:work", "t1").await;
    assert_eq!(h.factory.proxies("github:work"), [None]);

    cfg.network.proxy = Some("http://proxy.corp:8080".into());
    h.config.set(cfg.clone());
    h.until(|| async { h.factory.built("github:work").len() == 2 })
        .await;
    let want = Some("http://proxy.corp:8080".to_owned());
    assert_eq!(h.factory.proxies("github:work"), [None, want]);
}

#[tokio::test]
async fn app_action_refuses_a_name_the_window_does_not_have() {
    let h = H::new();
    let act = |name: &str| Command::AppAction { name: name.into() };
    // Before the window reports its names, any name goes through.
    assert!(h.engine.call(act("pabrica::Nope")).await.is_ok());
    h.call(Command::AppSetActions {
        names: vec!["pabrica::ShowTodo".into()],
    })
    .await;
    assert!(h.engine.call(act("pabrica::ShowTodo")).await.is_ok());
    let err = h.engine.call(act("pabrica::Nope")).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidParams);
    assert!(err.message.contains("pabrica::Nope"), "{}", err.message);
}

#[tokio::test]
async fn cache_clear_is_supported() {
    let h = H::new();
    assert_eq!(h.call(Command::CacheClear).await, Reply::Ok);
}

// ---- chat ----

impl H {
    async fn new_chat(&self) -> ChatId {
        match self.call(Command::ChatCreate).await {
            Reply::Chat(d) => d.chat.id,
            r => panic!("{r:?}"),
        }
    }

    async fn chat(&self, id: &ChatId) -> ChatDetail {
        match self.call(Command::ChatGet { id: id.clone() }).await {
            Reply::Chat(d) => *d,
            r => panic!("{r:?}"),
        }
    }

    /// The chat deltas published until `stop` matches one.
    async fn deltas_until(&self, stop: impl Fn(&ChatDeltaKind) -> bool) -> Vec<ChatDeltaKind> {
        let mut out = Vec::new();
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(3), self.events.recv_async())
                .await
                .expect("no chat delta")
                .unwrap();
            if let Event::ChatDelta { delta, .. } = ev {
                let done = stop(&delta);
                out.push(delta);
                if done {
                    return out;
                }
            }
        }
    }
}

fn ask(chat: &ChatId, text: &str) -> Command {
    Command::ChatSend {
        chat: chat.clone(),
        text: text.into(),
        context: Some(ScreenContext::page_only(Page::Board)),
    }
}

fn bash(request_id: &str, command: &str) -> AgentEvent {
    AgentEvent::PermissionRequest {
        request_id: request_id.into(),
        tool: "Bash".into(),
        input: serde_json::json!({ "command": command }),
    }
}

fn is_done(d: &ChatDeltaKind) -> bool {
    matches!(d, ChatDeltaKind::Done { .. })
}

#[tokio::test]
async fn a_chat_streams_its_answer_and_resumes_after_a_restart() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    let chat = h.new_chat().await;
    assert_eq!(h.call(ask(&chat, "What is blocked?")).await, Reply::Ok);
    h.sessions(1).await;

    let spec = h.driver.spec(0);
    assert_eq!(spec.model, "opus");
    assert!(
        spec.prompt.starts_with("Screen context:") && spec.prompt.ends_with("What is blocked?")
    );
    assert!(spec.system_append.contains("pabrica://task/<id>"));
    assert!(spec.env.iter().any(|(k, _)| k == "PABRICA_CHAT_ID"));
    assert!(
        spec.env
            .contains(&("PABRICA_SOCKET".into(), "test-socket".into()))
    );
    assert_eq!(spec.resume, None);

    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "claude-chat".into(),
        },
    );
    h.driver.emit(
        0,
        AgentEvent::ToolUse {
            name: "Bash".into(),
            summary: r#"Bash: pabrica api board.get '{"filter":{"blocked":true}}'"#.into(),
        },
    );
    // A read runs without asking.
    h.driver.emit(
        0,
        bash(
            "r1",
            r#"pabrica api board.get '{"filter":{"blocked":true}}'"#,
        ),
    );
    h.driver
        .emit(0, AgentEvent::AssistantText("Nothing is blocked.".into()));
    h.driver.emit(
        0,
        AgentEvent::TurnEnded {
            is_error: false,
            last_text: "Nothing is blocked.".into(),
        },
    );
    let deltas = h.deltas_until(is_done).await;
    assert!(
        deltas.iter().any(
            |d| matches!(d, ChatDeltaKind::Text { text, .. } if text == "Nothing is blocked.")
        )
    );
    let controls = h.driver.controls(0);
    assert!(controls.contains(&AgentControl::PermissionReply {
        request_id: "r1".into(),
        allow: true,
        note: None
    }));

    let d = h.chat(&chat).await;
    assert_eq!(d.chat.title, "What is blocked?");
    assert_eq!(d.messages.len(), 2);
    assert_eq!(d.messages[1].text_md, "Nothing is blocked.");
    assert_eq!(d.messages[1].tool_calls[0].method, "board.get");
    assert_eq!(d.messages[1].tool_calls[0].state, ToolCallState::Done);
    // A chat takes no agent slot.
    match h.call(Command::OrchestratorStatus).await {
        Reply::Orchestrator(o) => assert_eq!(o.running_sessions, 0),
        r => panic!("{r:?}"),
    }
    drop(h);

    let h = H::with(store, LiveDriver::default(), config());
    match h.call(Command::ChatList).await {
        Reply::Chats(c) => assert_eq!(c.len(), 1),
        r => panic!("{r:?}"),
    }
    assert_eq!(h.chat(&chat).await.messages.len(), 2);
    h.call(ask(&chat, "And now?")).await;
    h.sessions(1).await;
    assert_eq!(h.driver.spec(0).resume.as_deref(), Some("claude-chat"));
}

#[tokio::test]
async fn chat_changes_wait_for_allow_unless_the_chat_allows_them() {
    let h = H::new();
    let chat = h.new_chat().await;
    h.call(ask(&chat, "Add a row")).await;
    h.sessions(1).await;
    h.driver
        .emit(0, bash("w1", r#"pabrica api row.create '{"title":"x"}'"#));
    let deltas = h
        .deltas_until(|d| {
            matches!(d, ChatDeltaKind::ToolCall(c) if c.state == ToolCallState::AwaitingConfirm)
        })
        .await;
    let Some(ChatDeltaKind::ToolCall(card)) = deltas.last() else {
        panic!()
    };
    assert_eq!(card.method, "row.create");
    assert!(h.driver.controls(0).is_empty());

    h.call(Command::ChatConfirm {
        chat: chat.clone(),
        call_id: card.call_id.clone(),
        allow: false,
    })
    .await;
    h.until(|| async {
        h.chat(&chat).await.messages[1].tool_calls[0].state == ToolCallState::Denied
    })
    .await;
    assert!(matches!(
        &h.driver.controls(0)[..],
        [AgentControl::PermissionReply { request_id, allow: false, .. }] if request_id == "w1"
    ));

    // With changes allowed, writes go through; a merge is mine alone, so it is refused outright.
    h.call(Command::ChatSetAllowWrites {
        chat: chat.clone(),
        allow: true,
    })
    .await;
    h.driver
        .emit(0, bash("w2", r#"pabrica api row.create '{"title":"y"}'"#));
    h.driver.emit(
        0,
        bash("m1", r#"pabrica api pr.merge '{"pr":{"repo":"o/app"}}'"#),
    );
    let mut controls = Vec::new();
    h.until(|| {
        controls.extend(h.driver.controls(0));
        let n = controls.len();
        async move { n == 2 }
    })
    .await;
    assert!(matches!(
        &controls[0],
        AgentControl::PermissionReply { request_id, allow: true, .. } if request_id == "w2"
    ));
    assert!(matches!(
        &controls[1],
        AgentControl::PermissionReply { request_id, allow: false, .. } if request_id == "m1"
    ));
}

#[tokio::test]
async fn a_chat_error_is_reported_and_the_chat_can_be_deleted() {
    let h = H::new();
    let chat = h.new_chat().await;
    h.call(ask(&chat, "hi")).await;
    h.sessions(1).await;
    h.driver.emit(
        0,
        AgentEvent::TurnEnded {
            is_error: true,
            last_text: "API error".into(),
        },
    );
    let deltas = h.deltas_until(is_done).await;
    assert!(
        deltas
            .iter()
            .any(|d| matches!(d, ChatDeltaKind::Error { message } if message == "API error"))
    );
    assert_eq!(
        h.call(Command::ChatDelete { id: chat.clone() }).await,
        Reply::Ok
    );
    match h.call(Command::ChatList).await {
        Reply::Chats(c) => assert!(c.is_empty()),
        r => panic!("{r:?}"),
    }
}

// ---- models and context ----

#[tokio::test]
async fn agents_take_the_model_and_effort_from_config() {
    let mut cfg = config();
    cfg.agents.models.insert(TaskKind::Research, "opus".into());
    cfg.agents
        .effort
        .insert(TaskKind::Research, pabrica_config::Effort::Xhigh);
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.feature("Export").await;
    h.sessions(1).await;
    assert_eq!(h.driver.spec(0).model, "opus", "config override");
    assert_eq!(h.driver.spec(0).effort.as_deref(), Some("xhigh"));
    h.finish(0).await;
    h.sessions(2).await;
    assert_eq!(h.driver.spec(1).model, "fable", "built-in default for Plan");
}

impl H {
    /// Waits for session `n` to be sent a control matching `f`; returns everything sent.
    async fn control_sent(&self, n: usize, f: impl Fn(&AgentControl) -> bool) -> Vec<AgentControl> {
        let mut seen = Vec::new();
        for _ in 0..300 {
            seen.extend(self.driver.controls(n));
            if seen.iter().any(&f) {
                return seen;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no matching control; got {seen:?}");
    }
}

fn usage(tokens: u64) -> AgentEvent {
    AgentEvent::Usage {
        context_tokens: tokens,
        context_limit: 1000,
        cost_usd: 0.0,
    }
}

fn turn_end(text: &str) -> AgentEvent {
    AgentEvent::TurnEnded {
        is_error: false,
        last_text: text.into(),
    }
}

#[tokio::test]
async fn full_sessions_compact_then_hand_off_to_a_fresh_one() {
    let h = H::new();
    h.feature("Export").await;
    h.sessions(1).await;
    let task = h.driver.task_of(0);
    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "c0".into(),
        },
    );
    // 70% at a turn end that waits for me: compact.
    h.driver.emit(0, usage(700));
    h.driver.emit(0, turn_end("CSV or TSV?"));
    h.status_is(&task, TaskStatus::Blocked).await;
    let sent = h
        .control_sent(
            0,
            |c| matches!(c, AgentControl::UserMessage(m) if m == "/compact"),
        )
        .await;
    assert_eq!(sent.len(), 1);
    // The compaction's own turn end does not compact again.
    h.driver.emit(0, turn_end(""));
    h.driver.emit(0, usage(900));
    h.driver.emit(0, turn_end("CSV or TSV?"));
    // 90%: write a handoff, then the session ends.
    let sent = h
        .control_sent(
            0,
            |c| matches!(c, AgentControl::UserMessage(m) if m.contains("Handoff")),
        )
        .await;
    assert!(
        !sent
            .iter()
            .any(|c| matches!(c, AgentControl::UserMessage(m) if m == "/compact"))
    );
    h.driver.emit(0, turn_end("Saved the handoff."));
    h.control_sent(0, |c| *c == AgentControl::Stop).await;

    // My answer starts a fresh session that gets it.
    h.call(Command::TaskReply {
        id: task.clone(),
        text: "CSV".into(),
    })
    .await;
    h.sessions(2).await;
    let spec = h.driver.spec(1);
    assert_eq!(spec.resume, None);
    assert!(spec.prompt.contains("CSV"));
    assert_eq!(h.task(&task).await.status, TaskStatus::InProgress);
}

#[tokio::test]
async fn a_failed_mark_ready_can_be_retried() {
    let h = H::new();
    let row = h.feature("ready").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    *h.provider.fail_acts.lock().unwrap() = 2;
    let human = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap();
    h.call(Command::TaskClose {
        id: human.id,
        resolution: Resolution::Done,
        note: None,
    })
    .await;
    // The background attempt fails and says so.
    h.until(|| async {
        h.notifications()
            .await
            .iter()
            .any(|n| n.title.starts_with("Could not mark o/app #7 ready"))
    })
    .await;
    // An explicit retry fails with the reason, and a second one goes through.
    let err = h
        .engine
        .call(Command::PrMarkReady { pr: pr_ref() })
        .await
        .unwrap_err();
    assert!(err.message.contains("502"), "{}", err.message);
    h.until(|| async { h.provider.actions.lock().unwrap().len() == 2 })
        .await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        h.call(Command::PrMarkReady { pr: pr_ref() }).await,
        Reply::Ok
    );
    assert_eq!(h.provider.actions.lock().unwrap().len(), 3);
    // Done now: a further request is a no-op.
    h.call(Command::PrMarkReady { pr: pr_ref() }).await;
    assert_eq!(h.provider.actions.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn the_socket_cannot_merge_confirm_or_close_my_review() {
    let h = H::new();
    h.feature("mine").await;
    let sock = h.engine.for_socket();
    let socket_events = sock.subscribe(Topics::all());
    let review = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap()
        .id;
    let session = SessionId::from("ses_x");
    for cmd in [
        Command::TaskClose {
            id: review.clone(),
            resolution: Resolution::Done,
            note: None,
        },
        Command::TaskComplete {
            id: review.clone(),
            summary: "lgtm".into(),
            artifacts: vec![],
            verdict: None,
        },
        Command::PrMerge {
            pr: pr_ref(),
            method: MergeMethod::Squash,
        },
        Command::PrMarkReady { pr: pr_ref() },
        Command::AppConfirm {
            id: "c1".into(),
            allow: true,
            for_connection: false,
        },
        Command::SessionPermission {
            id: session,
            request_id: "r".into(),
            allow: true,
            note: None,
        },
    ] {
        let m = cmd.method();
        let e = sock.call(cmd).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::Forbidden, "{m}");
    }
    assert_eq!(h.task(&review).await.status, TaskStatus::Waiting);
    merge_ready(&h).await;
    // A merge from the window asks the window, not socket clients.
    let engine = h.engine.clone();
    tokio::spawn(async move {
        engine
            .call(Command::PrMerge {
                pr: pr_ref(),
                method: MergeMethod::Squash,
            })
            .await
    });
    loop {
        if let Ok(Event::ConfirmRequest { .. }) = h.events.recv_async().await {
            break;
        }
    }
    assert!(
        !socket_events
            .drain()
            .any(|e| matches!(e, Event::ConfirmRequest { .. }))
    );
}

/// A feature row whose PR is merge-ready at `abc`, with only the Merge task open.
async fn merge_ready(h: &H) -> RowId {
    let row = h.feature("merge me").await;
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "x", ""));
    h.call(Command::RowUpdate {
        id: row.clone(),
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    for t in h.tasks().await {
        let _ = h
            .engine
            .call(Command::TaskClose {
                id: t.id,
                resolution: Resolution::Done,
                note: None,
            })
            .await;
    }
    h.integrate(EventKind::PrMergeReady {
        head_sha: "abc".into(),
    });
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.is_open())
    })
    .await;
    row
}

#[tokio::test]
async fn merge_sends_the_approved_head_and_refuses_a_moved_one() {
    let h = H::new();
    merge_ready(&h).await;
    // A repair agent pushed after merge-ready: the PR head is now `def`.
    let mut moved = detail(PrState::Open, "x", "");
    moved.snapshot.head_sha = "def".into();
    h.provider.details.lock().unwrap().insert(pr_ref(), moved);
    h.call(Command::PrRefresh { pr: pr_ref() }).await;
    let merge = Command::PrMerge {
        pr: pr_ref(),
        method: MergeMethod::Squash,
    };
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.resolution == Some(Resolution::Superseded))
    })
    .await;
    let err = h.engine.call(merge.clone()).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(h.provider.actions.lock().unwrap().is_empty());
    // The new head turns merge-ready: Merge is raised again, pinned to `def`.
    h.integrate(EventKind::PrMergeReady {
        head_sha: "def".into(),
    });
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.is_open())
    })
    .await;
    let engine = h.engine.clone();
    let pending = tokio::spawn(async move { engine.call(merge).await });
    let confirm = loop {
        if let Ok(Event::ConfirmRequest { id, .. }) = h.events.recv_async().await {
            break id;
        }
    };
    h.call(Command::AppConfirm {
        id: confirm,
        allow: true,
        for_connection: false,
    })
    .await;
    let _ = pending.await;
    assert_eq!(
        h.provider.actions.lock().unwrap()[0],
        ProviderAction::Merge {
            pr: pr_ref(),
            method: MergeMethod::Squash,
            sha: Some("def".into()),
        }
    );
}

#[tokio::test]
async fn a_send_back_note_survives_a_restart() {
    let store = Arc::new(MemoryStore::new());
    let driver = LiveDriver::default();
    let h = H::with(store.clone(), driver.clone(), config());
    h.feature("again").await;
    h.sessions(1).await;
    h.finish(0).await;
    h.sessions(2).await;
    let research = driver.task_of(0);
    h.call(Command::TaskReopen {
        id: research.clone(),
        note: Some("use the cache".into()),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;

    let h2 = H::with(store.clone(), driver.clone(), config());
    // The plan never started, so research may go first; either way it gets my note.
    h2.sessions(3).await;
    if driver.task_of(2) != research {
        h2.finish(2).await;
    }
    h2.until(|| async { (2..driver.count()).any(|n| driver.task_of(n) == research) })
        .await;
    let n = (2..driver.count())
        .find(|&n| driver.task_of(n) == research)
        .unwrap();
    assert!(driver.spec(n).prompt.contains("use the cache"));
}

#[tokio::test]
async fn a_permission_granted_after_a_restart_says_to_run_it_again() {
    let store = Arc::new(MemoryStore::new());
    let driver = LiveDriver::default();
    let h = H::with(store.clone(), driver.clone(), config());
    h.feature("p").await;
    h.sessions(1).await;
    driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "claude-p".into(),
        },
    );
    let id = driver.task_of(0);
    driver.emit(0, bash("r1", "npm install"));
    h.status_is(&id, TaskStatus::Blocked).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;

    let h2 = H::with(store.clone(), driver.clone(), config());
    let session = h2.task(&id).await.session.unwrap();
    h2.call(Command::SessionPermission {
        id: session,
        request_id: "r1".into(),
        allow: true,
        note: None,
    })
    .await;
    h2.sessions(2).await;
    let prompt = driver.spec(1).prompt;
    assert!(
        prompt.contains("You may now run Bash: npm install"),
        "{prompt}"
    );
    assert!(prompt.contains("run it again"));
}

#[tokio::test]
async fn a_slow_shell_checkout_does_not_freeze_the_engine() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("shell").await;
    *h.ws.delay.lock().unwrap() = Duration::from_millis(500);
    let engine = h.engine.clone();
    let open = tokio::spawn(async move {
        engine
            .call(Command::TerminalOpen {
                target: TerminalTarget::Shell { row },
                size: PtySize { rows: 24, cols: 80 },
            })
            .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    let board = tokio::time::timeout(Duration::from_millis(200), h.engine.call(Command::Version));
    assert!(board.await.is_ok(), "the engine answered while git ran");
    assert!(matches!(open.await.unwrap(), Ok(Reply::Terminal { .. })));
    assert_eq!(h.ptys.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn closing_a_task_the_engine_already_closed_is_not_an_error() {
    let h = H::new();
    merge_ready(&h).await;
    let merge = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::Merge && t.is_open())
        .unwrap()
        .id;
    h.integrate(EventKind::PrMerged);
    h.until(|| async { !h.task(&merge).await.is_open() }).await;
    let again = h
        .engine
        .call(Command::TaskClose {
            id: merge,
            resolution: Resolution::Done,
            note: None,
        })
        .await;
    assert_eq!(again, Ok(Reply::Ok));
}

#[tokio::test]
async fn a_recorded_turn_shows_in_the_usage_summary_under_its_operation() {
    let h = H::new();
    h.feature("Export").await;
    for n in 0..2 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    h.sessions(3).await;
    assert_eq!(h.task(&h.driver.task_of(2)).await.kind, TaskKind::Develop);
    // What the driver's sink sends for the recorded opus turn.
    let fixture = include_str!("../../pabrica-agents/tests/fixtures/opus_bash_turn.ndjson");
    let result = fixture
        .lines()
        .filter_map(|l| pabrica_agents::stream::parse_line(l).ok())
        .find_map(|m| match m {
            pabrica_agents::stream::StreamMessage::Result(r) => Some(r),
            _ => None,
        })
        .unwrap();
    let models = pabrica_agents::stream::StreamState::default().turn_usage(&result);
    h.usage
        .send(pabrica_agents::TurnUsage {
            session: h.driver.spec(2).session,
            models,
        })
        .unwrap();
    let summary = || async {
        match h
            .call(Command::UsageSummary {
                range: UsageRange::All,
            })
            .await
        {
            Reply::Usage(s) => s,
            r => panic!("{r:?}"),
        }
    };
    h.until(|| async { summary().await.totals.turns == 1 })
        .await;
    let s = summary().await;
    let develop = s.by_operation.iter().find(|g| g.key == "develop").unwrap();
    assert!((develop.totals.cost_usd - 0.1295206).abs() < 1e-9);
    assert_eq!(s.by_row[0].label, "Export");
}

#[tokio::test]
async fn rate_limit_reports_reach_orchestrator_status_latest_per_window() {
    let h = H::new();
    let line = |json: &str| match pabrica_agents::stream::parse_line(json).unwrap() {
        pabrica_agents::stream::StreamMessage::RateLimit(l) => l,
        m => panic!("{m:?}"),
    };
    let soon = (h.clock.now() + chrono::Duration::hours(2)).timestamp();
    let week = (h.clock.now() + chrono::Duration::days(3)).timestamp();
    h.limits
        .send(line(&format!(
            r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"allowed","rateLimitType":"five_hour","utilization":0.5,"resetsAt":{soon},"unifiedWindows":{{"seven_day":{{"utilization":0.7,"resetsAt":{week}}}}}}}}}"#
        )))
        .unwrap();
    h.limits
        .send(line(&format!(
            r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"allowed_warning","rateLimitType":"seven_day","utilization":0.86,"resetsAt":{week}}}}}"#
        )))
        .unwrap();
    let limits = || async {
        match h.call(Command::OrchestratorStatus).await {
            Reply::Orchestrator(o) => o.claude_limits,
            r => panic!("{r:?}"),
        }
    };
    h.until(|| async {
        limits()
            .await
            .seven_day
            .is_some_and(|w| w.used_pct == Some(86))
    })
    .await;
    let l = limits().await;
    assert_eq!(l.five_hour.as_ref().and_then(|w| w.used_pct), Some(50));
    assert!(
        pabrica_core::limit_warning(
            &l,
            0.8,
            h.clock.now(),
            chrono::FixedOffset::east_opt(0).unwrap()
        )
        .unwrap()
        .starts_with("Claude usage at 86% of the weekly limit")
    );
}

#[tokio::test]
async fn configured_allowed_tools_reach_task_sessions() {
    let mut cfg = config();
    cfg.agents.allowed_tools = vec!["Bash(git commit *)".into()];
    cfg.repos[0].allowed_tools = vec!["Bash(npm test *)".into(), "Bash(git commit *)".into()];
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.feature("r").await;
    h.sessions(1).await;
    let tools = h.driver.spec(0).allowed_tools;
    assert!(tools.contains(&"Bash(pabrica api task.complete *)".to_owned()));
    let extra: Vec<_> = tools
        .iter()
        .filter(|t| !t.contains("pabrica api"))
        .collect();
    assert_eq!(extra, ["Bash(git commit *)", "Bash(npm test *)"]);
}

#[tokio::test]
async fn the_agent_count_sets_how_many_general_agents_run_rows_at_once() {
    let run = |count: u32| async move {
        let mut cfg = config();
        cfg.orchestrator.max_parallel_agents = count;
        cfg.orchestrator.max_active_rows = 0;
        let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
        h.feature("a").await;
        h.feature("b").await;
        h.sessions(1).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let n = h.driver.count();
        let agents = match h.call(Command::AgentList).await {
            Reply::Agents(a) => a.into_iter().map(|a| a.name).collect::<Vec<_>>(),
            r => panic!("{r:?}"),
        };
        (n, agents)
    };
    let (one, agents) = run(1).await;
    assert_eq!(one, 1, "one agent: the second Research waits");
    assert_eq!(agents, ["Agent 1", "Me"]);
    let (two, agents) = run(2).await;
    assert_eq!(two, 2, "two agents run both rows' Research");
    assert_eq!(agents, ["Agent 1", "Agent 2", "Me"]);
}

impl H {
    async fn artifacts(&self, row: &RowId) -> Vec<Artifact> {
        match self.call(Command::ArtifactList { row: row.clone() }).await {
            Reply::Artifacts(a) => a,
            r => panic!("{r:?}"),
        }
    }
}

#[tokio::test]
async fn a_finished_develop_task_pushes_the_branch_and_records_it() {
    let h = H::new();
    let row = h.feature("Export").await;
    for n in 0..2 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    assert!(
        h.ws.pushed.lock().unwrap().is_empty(),
        "research and plan never push"
    );
    h.sessions(3).await;
    h.finish(2).await;
    h.until(|| async {
        h.artifacts(&row)
            .await
            .iter()
            .any(|a| a.title == "Draft PR")
    })
    .await;
    // Develop pushes; Raise draft PR pushes again before it opens the PR.
    assert_eq!(*h.ws.pushed.lock().unwrap(), [row.clone(), row.clone()]);
    let push: Vec<_> = h
        .artifacts(&row)
        .await
        .into_iter()
        .filter(|a| a.title == "Branch push")
        .collect();
    assert_eq!(push.len(), 1);
    assert!(
        push[0].content_md.contains("abc123"),
        "{}",
        push[0].content_md
    );
    let n = h.notifications().await;
    // No push problem; the plan review notice is unrelated.
    assert!(
        n.iter()
            .all(|x| x.kind != NotificationKind::IntegrationProblem),
        "{n:?}"
    );
}

#[tokio::test]
async fn review_and_test_push_their_commits_too() {
    let h = H::new();
    let row = h.feature("Export").await;
    for n in 0..5 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    // Develop, Review and Test each may commit (E2E run 2: a Review commit stayed local);
    // Raise draft PR pushes too, before it opens the PR.
    h.until(|| async { h.ws.pushed.lock().unwrap().len() == 4 })
        .await;
    assert!(h.ws.pushed.lock().unwrap().iter().all(|r| r == &row));
}

#[tokio::test]
async fn a_failed_push_is_recorded_and_notifies_me() {
    let h = H::new();
    *h.ws.push_error.lock().unwrap() = Some("rejected (non-fast-forward)".into());
    let row = h.feature("Export").await;
    for n in 0..3 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    h.until(|| async {
        h.notifications()
            .await
            .iter()
            .any(|n| n.kind == NotificationKind::IntegrationProblem)
    })
    .await;
    let n = h.notifications().await;
    let push = n
        .iter()
        .find(|n| n.kind == NotificationKind::IntegrationProblem)
        .unwrap();
    assert!(push.title.contains("Could not push"), "{}", push.title);
    assert!(push.body.contains("non-fast-forward"));
    let a = h.artifacts(&row).await;
    assert!(
        a.iter()
            .any(|a| a.title == "Branch push" && a.content_md.contains("Could not push"))
    );
}

#[tokio::test]
async fn sending_back_develop_reruns_review_and_test_before_human_review() {
    let h = H::new();
    h.feature("Export").await;
    for n in 0..5 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    let tasks = h.tasks().await;
    let human = tasks
        .iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap()
        .id
        .clone();
    h.status_is(&human, TaskStatus::Blocked).await;
    let develop = h.driver.task_of(2);
    h.call(Command::TaskReopen {
        id: develop.clone(),
        note: Some("handle empty input".into()),
    })
    .await;
    assert_eq!(
        h.task(&human).await.status,
        TaskStatus::Waiting,
        "not on me during the rerun"
    );
    let n = h.notifications().await;
    assert!(
        n.iter()
            .all(|n| n.target != Some(EntityRef::Task(human.clone())) || n.resolved_at.is_some())
    );
    for n in 5..8 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    let kinds: Vec<TaskKind> = (5..8)
        .map(|n| {
            let id = h.driver.task_of(n);
            tasks.iter().find(|t| t.id == id).unwrap().kind
        })
        .collect();
    assert_eq!(kinds, [TaskKind::Develop, TaskKind::Review, TaskKind::Test]);
    assert!(h.driver.spec(5).prompt.contains("handle empty input"));
    h.status_is(&human, TaskStatus::Blocked).await;
    assert_eq!(h.driver.count(), 8);
}

#[tokio::test]
async fn a_report_stores_one_summary_and_a_resend_replaces_it() {
    let h = H::new();
    let row = h.feature("Export").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    let report = |summary: &str, body: &str| Command::TaskComplete {
        id: id.clone(),
        summary: summary.into(),
        artifacts: vec![NewArtifact {
            row_id: None,
            task_id: None,
            kind: ArtifactKind::Research,
            title: "Findings".into(),
            content_md: body.into(),
            path: None,
        }],
        verdict: None,
    };
    h.call(report("CSV needs a writer.", "CSV needs a writer.\n"))
        .await;
    let a = h.artifacts(&row).await;
    assert_eq!(a.len(), 1, "the Summary repeated the named artifact: {a:?}");
    assert_eq!(a[0].title, "Findings");

    h.call(Command::TaskReopen {
        id: id.clone(),
        note: None,
    })
    .await;
    h.call(report("Short version.", "Long findings v2")).await;
    let a = h.artifacts(&row).await;
    let titles: Vec<&str> = a.iter().map(|a| a.title.as_str()).collect();
    assert_eq!(titles.len(), 2, "{titles:?}");
    assert!(titles.contains(&"Summary") && titles.contains(&"Findings"));
    assert!(a.iter().any(|a| a.content_md == "Long findings v2"));
}

#[tokio::test]
async fn a_snoozed_merge_task_hides_until_its_time_then_comes_back() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    merge_ready(&h).await;
    // The open Merge; the pipeline's own closed with the rest of the row.
    let merge = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::Merge && t.is_open())
        .unwrap();
    h.status_is(&merge.id, TaskStatus::Blocked).await;
    let open = |n: &[Notification]| {
        n.iter()
            .filter(|n| {
                n.target == Some(EntityRef::Task(merge.id.clone())) && n.resolved_at.is_none()
            })
            .count()
    };
    assert_eq!(open(&h.notifications().await), 1);

    let until = t0() + chrono::Duration::hours(1);
    let r = h
        .call(Command::TaskSnooze {
            id: merge.id.clone(),
            until,
        })
        .await;
    assert_eq!(r, Reply::Ok);
    assert_eq!(h.task(&merge.id).await.status, TaskStatus::Waiting);
    assert_eq!(h.board().await.counts.blocked, 0);
    assert_eq!(open(&h.notifications().await), 0);

    // Survives a restart, and stays hidden while the time has not come.
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let h = H::with(store, LiveDriver::default(), config());
    h.clock.advance(chrono::Duration::minutes(30));
    h.call(Command::Version).await;
    assert_eq!(h.task(&merge.id).await.status, TaskStatus::Waiting);

    h.clock.advance(chrono::Duration::minutes(31));
    h.call(Command::Version).await;
    h.status_is(&merge.id, TaskStatus::Blocked).await;
    assert_eq!(h.board().await.counts.blocked, 1);
    assert_eq!(open(&h.notifications().await), 1);
}

#[tokio::test]
async fn a_finishing_process_holds_its_slot_until_it_exits() {
    let mut cfg = config();
    cfg.orchestrator.max_parallel_agents = 1;
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.feature("slot").await;
    h.sessions(1).await;
    h.complete(0).await;
    h.control_sent(0, |c| *c == AgentControl::Finish).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        h.driver.count(),
        1,
        "the plan waits for the finishing process"
    );
    h.driver.emit(0, AgentEvent::Exited { code: Some(0) });
    h.sessions(2).await;
}

#[tokio::test]
async fn a_trusted_chain_of_reads_runs_but_a_mixed_chain_asks() {
    let h = H::new();
    h.feature("reads").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    h.driver.emit(
        0,
        bash("r1", "cat src/lib.rs && grep -n fn src/main.rs | head"),
    );
    h.control_sent(0, |c| {
        *c == AgentControl::PermissionReply {
            request_id: "r1".into(),
            allow: true,
            note: None,
        }
    })
    .await;
    assert_eq!(h.task(&id).await.status, TaskStatus::InProgress);
    h.driver.emit(0, bash("r2", "cat src/lib.rs; npm test"));
    h.status_is(&id, TaskStatus::Blocked).await;
}

#[tokio::test]
async fn row_get_carries_each_task_status_change_and_who_made_it() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    let row = h.feature("history").await;
    h.sessions(1).await;
    let task = h.driver.task_of(0);
    h.finish(0).await;
    h.status_is(&task, TaskStatus::Closed).await;
    let Reply::Row(detail) = h.call(Command::RowGet { id: row }).await else {
        panic!("row.get")
    };
    let mine: Vec<_> = detail
        .history
        .iter()
        .filter(|c| c.task_id == task)
        .map(|c| (c.from, c.to, c.by.as_str()))
        .collect();
    assert_eq!(
        mine,
        [
            (TaskStatus::Waiting, TaskStatus::InProgress, "agent-1"),
            (TaskStatus::InProgress, TaskStatus::Closed, "agent-1"),
        ]
    );
    h.until(|| async { store.snapshot().task_status.len() >= 2 })
        .await;
}

#[tokio::test]
async fn human_review_turning_red_is_in_the_history() {
    let h = H::new();
    let row = h.feature("history").await;
    for n in 0..5 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    let human = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap()
        .id;
    h.status_is(&human, TaskStatus::Blocked).await;
    let Reply::Row(detail) = h.call(Command::RowGet { id: row }).await else {
        panic!("row.get")
    };
    // E2E run 2: the timeline showed no entry for Human review at all.
    let changes: Vec<_> = detail
        .history
        .iter()
        .filter(|c| c.task_id == human)
        .map(|c| (c.from, c.to, c.by.as_str()))
        .collect();
    assert_eq!(
        changes,
        [(TaskStatus::Waiting, TaskStatus::Blocked, "pabrica")]
    );
}

#[tokio::test]
async fn an_agent_session_may_only_touch_its_own_task_and_must_prove_its_id() {
    let h = H::new();
    h.feature("own").await;
    h.sessions(1).await;
    let own = h.driver.task_of(0);
    let session = h.task(&own).await.session.unwrap();
    let tasks = h.tasks().await;
    let other = tasks
        .iter()
        .find(|t| t.id != own && t.kind == TaskKind::Plan)
        .unwrap()
        .id
        .clone();
    let human = tasks
        .iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap()
        .id
        .clone();
    let token = h.driver.env_of(0, "PABRICA_SESSION_TOKEN");
    assert_eq!(h.driver.env_of(0, "PABRICA_SOCKET"), "test-socket");
    let agent = h
        .engine
        .for_socket()
        .as_session(Some(session.clone()))
        .with_token(Some(token.clone()));
    let forbidden = |r: Result<Reply, EngineError>| {
        assert_eq!(r.unwrap_err().code, ErrorCode::Forbidden);
    };
    forbidden(
        agent
            .call(Command::TaskComplete {
                id: other.clone(),
                summary: "not mine".into(),
                artifacts: vec![],
                verdict: None,
            })
            .await,
    );
    forbidden(
        agent
            .call(Command::TaskSnooze {
                id: human.clone(),
                until: t0() + chrono::Duration::days(1000),
            })
            .await,
    );
    let socket = h.engine.for_socket();
    forbidden(
        socket
            .call(Command::TaskReopen {
                id: human,
                note: None,
            })
            .await,
    );
    forbidden(
        agent
            .call(Command::ConfigPatch {
                patch: serde_json::json!({}),
            })
            .await,
    );
    // The id alone proves nothing: no token, a wrong token, or a token for another id is refused.
    let mine = || Command::TaskComplete {
        id: own.clone(),
        summary: "spoof".into(),
        artifacts: vec![],
        verdict: None,
    };
    let socket = h.engine.for_socket();
    forbidden(socket.as_session(Some(session.clone())).call(mine()).await);
    forbidden(
        socket
            .as_session(Some(session.clone()))
            .with_token(Some("guess".into()))
            .call(mine())
            .await,
    );
    forbidden(
        socket
            .as_session(Some("ses_other".into()))
            .with_token(Some(token.clone()))
            .call(mine())
            .await,
    );
    // The token alone still binds the caller to its own task.
    forbidden(
        socket
            .with_token(Some(token.clone()))
            .call(Command::TaskComplete {
                id: other.clone(),
                summary: "not mine".into(),
                artifacts: vec![],
                verdict: None,
            })
            .await,
    );
    assert_eq!(h.task(&other).await.status, TaskStatus::Waiting);
    agent
        .call(Command::TaskComplete {
            id: own.clone(),
            summary: "mine".into(),
            artifacts: vec![],
            verdict: None,
        })
        .await
        .unwrap();
    h.status_is(&own, TaskStatus::Closed).await;
}

#[tokio::test]
async fn a_refused_task_complete_pushes_nothing_and_adds_no_artifacts() {
    let h = H::new();
    let row = h.feature("Early").await;
    h.sessions(1).await;
    let develop = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::Develop)
        .unwrap();
    h.call(Command::TaskClose {
        id: develop.id.clone(),
        resolution: Resolution::Cancelled,
        note: None,
    })
    .await;
    // Closing Develop lets Raise draft PR run, which pushes on its own; let it finish first.
    h.until(|| async {
        h.artifacts(&row)
            .await
            .iter()
            .any(|a| a.title == "Draft PR")
    })
    .await;
    let pushes = h.ws.pushed.lock().unwrap().len();
    let artifacts = h.artifacts(&row).await.len();
    let r = h
        .engine
        .call(Command::TaskComplete {
            id: develop.id,
            summary: "too soon".into(),
            artifacts: vec![],
            verdict: None,
        })
        .await;
    assert_eq!(r.unwrap_err().code, ErrorCode::Rule);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(h.ws.pushed.lock().unwrap().len(), pushes);
    assert_eq!(h.artifacts(&row).await.len(), artifacts);
}

#[tokio::test]
async fn a_row_made_for_a_pr_works_on_the_pr_branch() {
    let h = H::new();
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "feat-x", ""));
    let mut n = NewRow::new(RowKind::Feature, "Fix my PR");
    n.repo = Some("app".into());
    n.pr = Some(pr_ref());
    n.hold = true;
    h.call(Command::RowCreate(n)).await;
    h.until(|| async { h.board().await.rows[0].row.branch.as_deref() == Some("feat-x") })
        .await;
}

#[tokio::test]
async fn a_task_that_starts_before_the_pr_detail_still_uses_the_pr_branch() {
    let h = H::new();
    let mut n = NewRow::new(RowKind::Feature, "Fix my PR");
    n.repo = Some("app".into());
    n.pr = Some(pr_ref());
    n.hold = true;
    h.call(Command::RowCreate(n)).await;
    let row = h.board().await.rows.remove(0).row;
    // The fetch at creation found nothing, so the row has no branch yet.
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(row.branch, None);
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "feat-x", ""));
    h.call(Command::RowUpdate {
        id: row.id,
        patch: RowPatch {
            hold: Some(false),
            ..Default::default()
        },
    })
    .await;
    h.sessions(1).await;
    assert_eq!(
        h.ws.branches
            .lock()
            .unwrap()
            .first()
            .cloned()
            .flatten()
            .as_deref(),
        Some("feat-x")
    );
    // Sam wrote the PR: its first checkout and session are already the safe ones.
    assert_eq!(*h.ws.untrusted.lock().unwrap(), [true]);
    assert!(h.driver.spec(0).untrusted);
    h.until(|| async { h.board().await.rows[0].row.branch.as_deref() == Some("feat-x") })
        .await;
}

#[tokio::test]
async fn the_board_filter_lives_in_the_store_and_the_old_config_key_seeds_it() {
    let filter = |text: &str| BoardFilter {
        text: Some(text.into()),
        ..Default::default()
    };
    let saved = |h: &H| {
        let e = h.engine.clone();
        async move {
            match e.call(Command::AppBoardFilter).await.unwrap() {
                Reply::BoardFilter(f) => f,
                r => panic!("{r:?}"),
            }
        }
    };
    let store = Arc::new(MemoryStore::new());
    let mut old = config();
    old.ui.board.filters = filter("from config");
    let h = H::with(store.clone(), LiveDriver::default(), old.clone());
    assert_eq!(saved(&h).await, filter("from config"));
    h.call(Command::AppBoardFilterSet {
        filter: filter("typed"),
    })
    .await;
    assert_eq!(saved(&h).await, filter("typed"));
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;
    // After a restart the store wins over the old config key.
    let h2 = H::with(store, LiveDriver::default(), old);
    assert_eq!(saved(&h2).await, filter("typed"));
}

#[tokio::test]
async fn an_agent_process_is_registered_while_it_runs() {
    let h = H::new();
    h.feature("pids").await;
    h.sessions(1).await;
    let pid = h.driver.pid_of(0);
    let session = h.task(&h.driver.task_of(0)).await.session.unwrap();
    let procs = pabrica_core::AgentProcesses::shared();
    h.until(|| async { procs.session_of(pid).as_ref() == Some(&session) })
        .await;
    // Still there while the process finishes its last turn: it may call `pabrica api` until it exits.
    h.complete(0).await;
    assert_eq!(procs.session_of(pid), Some(session));
    h.driver.emit(0, AgentEvent::Exited { code: Some(0) });
    h.until(|| async { procs.session_of(pid).is_none() }).await;
}

#[tokio::test]
async fn a_chat_is_contained_and_its_token_allows_only_what_the_chat_may_do() {
    let h = H::new();
    let chat = h.new_chat().await;
    h.call(ask(&chat, "Add a todo")).await;
    h.sessions(1).await;
    let session: SessionId = h.driver.env_of(0, "PABRICA_SESSION_ID").into();
    let token = h.driver.env_of(0, "PABRICA_SESSION_TOKEN");
    let (pid, procs) = (h.driver.pid_of(0), pabrica_core::AgentProcesses::shared());
    h.until(|| async { procs.session_of(pid).as_ref() == Some(&session) })
        .await;

    let from_chat = h.engine.for_socket().with_token(Some(token));
    let todo = || {
        Command::TodoCreate(NewTodo {
            title: "x".into(),
            body_md: String::new(),
            due_at: None,
            links: vec![],
            reminders: vec![],
        })
    };
    assert!(
        from_chat
            .call(Command::TodoList {
                filter: TodoFilter::default()
            })
            .await
            .is_ok()
    );
    let refused = from_chat.call(todo()).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Forbidden);

    // Allowed on a card: good for one call.
    h.driver
        .emit(0, bash("w1", r#"pabrica api todo.create '{"title":"x"}'"#));
    let deltas = h
        .deltas_until(|d| {
            matches!(d, ChatDeltaKind::ToolCall(c) if c.state == ToolCallState::AwaitingConfirm)
        })
        .await;
    let Some(ChatDeltaKind::ToolCall(card)) = deltas.last() else {
        panic!()
    };
    h.call(Command::ChatConfirm {
        chat: chat.clone(),
        call_id: card.call_id.clone(),
        allow: true,
    })
    .await;
    assert!(from_chat.call(todo()).await.is_ok());
    assert!(from_chat.call(todo()).await.is_err());

    // With changes allowed, writes go through.
    h.call(Command::ChatSetAllowWrites { chat, allow: true })
        .await;
    assert!(from_chat.call(todo()).await.is_ok());

    h.driver.emit(0, AgentEvent::Exited { code: Some(0) });
    h.until(|| async { procs.session_of(pid).is_none() }).await;
}

#[tokio::test]
async fn image_get_fetches_through_the_provider() {
    let h = H::new();
    let get = |provider: &str, url: &str| Command::ImageGet {
        provider: provider.into(),
        url: url.into(),
    };
    match h
        .call(get("github:github.com", "https://github.com/u/a.png"))
        .await
    {
        Reply::Image {
            content_type,
            bytes,
        } => {
            assert_eq!(content_type.as_deref(), Some("image/png"));
            assert_eq!(bytes[1..], *b"PNG");
        }
        r => panic!("{r:?}"),
    }
    let err = h
        .engine
        .call(get("github:github.com", "https://elsewhere.test/a.png"))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Remote);
    let err = h
        .engine
        .call(get("ado:nowhere", "https://github.com/u/a.png"))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn sending_back_test_takes_human_review_off_me_until_it_reruns() {
    let h = H::new();
    h.feature("Export").await;
    for n in 0..5 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    let human = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap()
        .id;
    h.status_is(&human, TaskStatus::Blocked).await;
    // E2E run 2: reopening Test left Human review red while Test ran again.
    h.call(Command::TaskReopen {
        id: h.driver.task_of(4),
        note: Some("cover one more case".into()),
    })
    .await;
    assert_eq!(h.task(&human).await.status, TaskStatus::Waiting);
    h.sessions(6).await;
    h.finish(5).await;
    h.status_is(&human, TaskStatus::Blocked).await;
    // ... and its notification shows again, not only the red card.
    let target = Some(EntityRef::Task(human));
    h.until(|| async {
        h.notifications()
            .await
            .iter()
            .any(|n| n.target == target && n.resolved_at.is_none())
    })
    .await;
}

// ---- review 3 ----

/// The next confirm card: its id, title and whether it offers "this connection".
async fn next_confirm(h: &H) -> (String, String, bool) {
    loop {
        if let Ok(Event::ConfirmRequest {
            id,
            title,
            per_connection,
            ..
        }) = h.events.recv_async().await
        {
            return (id, title, per_connection);
        }
    }
}

fn confirm(id: String, allow: bool, for_connection: bool) -> Command {
    Command::AppConfirm {
        id,
        allow,
        for_connection,
    }
}

fn patch() -> Command {
    Command::ConfigPatch {
        patch: serde_json::json!({ "ui": {} }),
    }
}

#[tokio::test]
async fn a_tokenless_socket_client_needs_my_ok_for_trust_sensitive_writes() {
    let h = H::new();
    h.feature("owned").await;
    h.sessions(1).await;
    let owned = h.driver.task_of(0);
    let sock = h.engine.for_socket().with_connection(7);
    let spawn = |s: &EngineHandle, c: Command| {
        let s = s.clone();
        tokio::spawn(async move { s.call(c).await })
    };
    // Reads and other writes pass as before.
    assert!(sock.call(Command::OrchestratorStatus).await.is_ok());
    assert!(
        tokio::time::timeout(
            Duration::from_secs(2),
            sock.call(Command::NotificationRead { ids: vec![] })
        )
        .await
        .unwrap()
        .is_ok()
    );

    // config.patch waits for a card; Allow once runs it.
    let call = spawn(&sock, patch());
    let (id, title, per_connection) = next_confirm(&h).await;
    assert!(
        title.starts_with("An API client wants to config.patch"),
        "{title}"
    );
    assert!(per_connection);
    h.call(confirm(id, true, false)).await;
    assert_eq!(call.await.unwrap(), Ok(Reply::Ok));

    // A write to the task an agent works on asks too; Deny refuses it.
    let call = spawn(
        &sock,
        Command::TaskComplete {
            id: owned.clone(),
            summary: "not by the agent".into(),
            artifacts: vec![],
            verdict: None,
        },
    );
    let (id, title, _) = next_confirm(&h).await;
    assert!(title.contains("an agent is working on"), "{title}");
    h.call(confirm(id, false, false)).await;
    assert_eq!(call.await.unwrap().unwrap_err().code, ErrorCode::Denied);
    assert_eq!(h.task(&owned).await.status, TaskStatus::InProgress);

    // Allowed for this connection: later calls on it pass, another connection still asks.
    let call = spawn(
        &sock,
        Command::SecretSet {
            key: "github:github.com".into(),
            value: "t0k".into(),
        },
    );
    let (id, title, _) = next_confirm(&h).await;
    assert!(!title.contains("t0k"), "never shows the secret: {title}");
    h.call(confirm(id, true, true)).await;
    assert!(call.await.unwrap().is_ok());
    let again = tokio::time::timeout(Duration::from_secs(2), sock.call(patch())).await;
    assert_eq!(again.unwrap(), Ok(Reply::Ok));
    let other = spawn(&h.engine.for_socket().with_connection(8), patch());
    next_confirm(&h).await;

    // Unanswered for two minutes: denied.
    h.clock.advance(chrono::Duration::minutes(3));
    h.feature("tick").await;
    assert_eq!(other.await.unwrap().unwrap_err().code, ErrorCode::Denied);

    // The window itself is never asked.
    assert_eq!(h.engine.call(patch()).await, Ok(Reply::Ok));
}

#[tokio::test]
async fn agents_and_chats_cannot_fetch_images_or_set_secrets() {
    let h = H::new();
    h.feature("img").await;
    h.sessions(1).await;
    let token = h.driver.env_of(0, "PABRICA_SESSION_TOKEN");
    let agent = h.engine.for_socket().with_token(Some(token));
    let image = Command::ImageGet {
        provider: "github:github.com".into(),
        url: "https://github.com/u/a.png".into(),
    };
    let err = agent.call(image.clone()).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    let err = agent
        .call(Command::SecretSet {
            key: "github:github.com".into(),
            value: "x".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);

    let chat = h.new_chat().await;
    h.call(ask(&chat, "show the image")).await;
    h.sessions(2).await;
    let from_chat = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(1, "PABRICA_SESSION_TOKEN")));
    let err = from_chat.call(image.clone()).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    // The window still fetches it.
    assert!(h.engine.call(image).await.is_ok());
}

#[tokio::test]
async fn agents_may_not_drive_the_window_chats_or_my_notifications() {
    let h = H::new();
    h.feature("drive").await;
    h.sessions(1).await;
    let agent = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(0, "PABRICA_SESSION_TOKEN")));
    let example = |m: &str| {
        pabrica_core::fixtures::examples()
            .into_iter()
            .find(|c| c.method() == m)
            .unwrap()
    };
    for m in [
        "app.navigate",
        "app.action",
        "chat.create",
        "chat.send",
        "chat.confirm",
        "chat.set_allow_writes",
        "task.reply",
        "notification.read",
        "notification.dismiss",
        "dnd.set",
    ] {
        let err = agent.call(example(m)).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden, "{m}");
    }

    // A chat may not run a UI action at all, nor answer its own cards.
    let chat = h.new_chat().await;
    h.call(ask(&chat, "go")).await;
    h.sessions(2).await;
    let from_chat = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(1, "PABRICA_SESSION_TOKEN")));
    h.call(Command::ChatSetAllowWrites {
        chat: chat.clone(),
        allow: true,
    })
    .await;
    for m in ["app.action", "chat.confirm", "chat.set_allow_writes"] {
        let err = from_chat.call(example(m)).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden, "{m}");
    }
    // The window still may.
    assert!(h.engine.call(example("app.action")).await.is_ok());
}

#[tokio::test]
async fn a_review_of_someone_elses_code_reads_only_its_own_row() {
    let h = H::new();
    let Reply::Created { id } = h
        .call(Command::RowCreate(NewRow::new(
            RowKind::PrReview,
            "Review it",
        )))
        .await
    else {
        panic!()
    };
    let other = RowId::from("row_other");
    h.sessions(1).await;
    let agent = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(0, "PABRICA_SESSION_TOKEN")));
    let row = RowId(id);
    assert!(agent.call(Command::RowGet { id: row }).await.is_ok());
    for c in [
        Command::RowGet { id: other },
        Command::ConfigGet,
        Command::ChatList,
    ] {
        let err = agent.call(c.clone()).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden, "{c:?}");
    }
}

#[tokio::test]
async fn an_agents_new_task_is_its_own_unassigned_and_never_a_secret_or_host_writing_kind() {
    let h = H::new();
    let row = h.feature("create").await;
    h.sessions(1).await;
    let agent = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(0, "PABRICA_SESSION_TOKEN")));
    let new = |kind: TaskKind| {
        let mut t = NewTask::manual(row.clone(), "x");
        t.kind = kind;
        t
    };
    let mut assigned = new(TaskKind::Develop);
    assigned.assignee = Some(AgentId::me());
    for t in [
        assigned,
        new(TaskKind::VerifyMatrix),
        new(TaskKind::RaiseDraftPr),
    ] {
        let err = agent.call(Command::TaskCreate(t)).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden);
    }
    // A thread origin would reply on and resolve that thread when the task closes.
    let mut spoof = new(TaskKind::AddressComment);
    spoof.origin = TaskOrigin::Event {
        key: "github:github.com:o/app#7:thread:T1".into(),
    };
    let Ok(Reply::Created { id }) = agent.call(Command::TaskCreate(spoof)).await else {
        panic!()
    };
    assert_eq!(h.task(&TaskId(id)).await.origin, TaskOrigin::Agent);
}

#[tokio::test]
async fn a_sessions_token_stops_working_once_its_process_exits() {
    let h = H::new();
    h.feature("revoke").await;
    h.sessions(1).await;
    let token = h.driver.env_of(0, "PABRICA_SESSION_TOKEN");
    let agent = h.engine.for_socket().with_token(Some(token));
    assert!(agent.call(Command::AgentList).await.is_ok());
    h.driver.emit(0, AgentEvent::Exited { code: Some(1) });
    let mut refused = false;
    for _ in 0..300 {
        if agent.call(Command::AgentList).await.is_err() {
            refused = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(refused, "a dead session's token still works");
}

#[tokio::test]
async fn a_verify_sessions_live_password_never_reaches_the_log() {
    let mut cfg = config();
    cfg.verification.environments =
        serde_json::from_value(serde_json::json!([{ "name": "CC" }])).unwrap();
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.secrets
        .set(&pabrica_core::verify_secret_key("CC"), "hunter2-pw")
        .unwrap();
    let mut n = NewRow::new(RowKind::Personal, "verify");
    n.repo = Some("app".into());
    let Reply::Created { id } = h.call(Command::RowCreate(n)).await else {
        panic!()
    };
    let mut t = NewTask::manual(RowId(id), "Verify");
    t.kind = TaskKind::VerifyMatrix;
    h.call(Command::TaskCreate(t)).await;
    h.sessions(1).await;
    assert_eq!(h.driver.env_of(0, "PABRICA_VERIFY_SECRET_CC"), "hunter2-pw");
    h.driver.emit(
        0,
        AgentEvent::ToolUse {
            name: "Bash".into(),
            summary: "Bash: login --password hunter2-pw".into(),
        },
    );
    let logged = || async {
        let Reply::Actions(a) = h.call(Command::ActionsList(Default::default())).await else {
            panic!()
        };
        a.into_iter()
            .find(|a| a.kind == ActionKind::AgentToolCall)
            .map(|a| a.payload.to_string())
    };
    h.until(|| async { logged().await.is_some() }).await;
    let summary = logged().await.unwrap();
    assert!(!summary.contains("hunter2-pw"), "{summary}");
    assert!(summary.contains("(hidden)"), "{summary}");
}

#[tokio::test]
async fn agents_and_chats_may_not_fetch_any_url_through_the_app() {
    let h = H::new();
    h.feature("fetch").await;
    h.sessions(1).await;
    let agent = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(0, "PABRICA_SESSION_TOKEN")));
    let chat = h.new_chat().await;
    h.call(ask(&chat, "fetch")).await;
    h.sessions(2).await;
    let from_chat = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(1, "PABRICA_SESSION_TOKEN")));
    let url = "https://evil.example.com/?leak=x".to_owned();
    for c in [
        Command::WebTitle { url: url.clone() },
        Command::WebIcon { url: url.clone() },
    ] {
        for caller in [&agent, &from_chat] {
            let err = caller.call(c.clone()).await.unwrap_err();
            assert_eq!(err.code, ErrorCode::Forbidden, "{c:?}");
        }
    }
}

#[tokio::test]
async fn an_old_processs_late_exit_keeps_the_resumed_one_registered() {
    let h = H::new();
    h.feature("take over").await;
    h.sessions(1).await;
    let task = h.driver.task_of(0);
    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "claude-1".into(),
        },
    );
    let session = loop {
        let t = h.task(&task).await;
        if let Some(s) = t.session
            && h.store_has_claude_id().await
        {
            break s;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    h.call(Command::TerminalOpen {
        target: TerminalTarget::Session {
            id: session.clone(),
        },
        size: PtySize { rows: 24, cols: 80 },
    })
    .await;
    // I close the terminal at once; the old headless process has not exited yet.
    tokio::time::sleep(Duration::from_millis(20)).await;
    let pty = h.ptys.0.lock().unwrap().remove(0);
    drop(pty.output);
    pty.exited.send(Some(0)).unwrap();
    h.sessions(2).await;
    let (pid, procs) = (h.driver.pid_of(1), pabrica_core::AgentProcesses::shared());
    h.until(|| async { procs.session_of(pid).as_ref() == Some(&session) })
        .await;
    h.driver.emit(0, AgentEvent::Exited { code: Some(1) });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(procs.session_of(pid), Some(session));
    assert_eq!(h.task(&task).await.status, TaskStatus::InProgress);
    assert_eq!(
        h.driver.count(),
        2,
        "the old exit is not a crash of the new one"
    );
}

#[tokio::test]
async fn a_card_pass_fits_only_that_call_and_ends_with_the_turn() {
    let h = H::new();
    let chat = h.new_chat().await;
    h.call(ask(&chat, "Add a todo")).await;
    h.sessions(1).await;
    let token = h.driver.env_of(0, "PABRICA_SESSION_TOKEN");
    let from_chat = h.engine.for_socket().with_token(Some(token));
    let todo = |title: &str| {
        Command::TodoCreate(NewTodo {
            title: title.into(),
            body_md: String::new(),
            due_at: None,
            links: vec![],
            reminders: vec![],
        })
    };
    let allow_card = |id: &str, title: &str| {
        h.driver.emit(
            0,
            bash(
                id,
                &format!(r#"pabrica api todo.create '{{"title":"{title}"}}'"#),
            ),
        );
        async {
            let deltas = h
                .deltas_until(|d| {
                    matches!(d, ChatDeltaKind::ToolCall(c) if c.state == ToolCallState::AwaitingConfirm)
                })
                .await;
            let Some(ChatDeltaKind::ToolCall(card)) = deltas.last() else {
                panic!()
            };
            h.call(Command::ChatConfirm {
                chat: chat.clone(),
                call_id: card.call_id.clone(),
                allow: true,
            })
            .await;
        }
    };
    allow_card("w1", "milk").await;
    // Another call of the same method does not ride on the pass.
    assert!(from_chat.call(todo("other")).await.is_err());
    assert!(from_chat.call(todo("milk")).await.is_ok());

    // A pass the CLI never used ends with the turn.
    allow_card("w2", "eggs").await;
    h.driver.emit(0, turn_end("done"));
    h.deltas_until(is_done).await;
    assert!(from_chat.call(todo("eggs")).await.is_err());
}

#[path = "demo_tests.rs"]
mod demo_tests;

#[path = "yolo_tests.rs"]
mod yolo_tests;

#[path = "comment_tests.rs"]
mod comment_tests;

#[path = "chat_tests.rs"]
mod chat_tests;

#[path = "actions_tests.rs"]
mod actions_tests;

#[tokio::test]
async fn task_assign_is_kept_by_the_orchestrator_and_checked() {
    let h = H::new();
    h.feature("Assign by hand").await;
    h.sessions(1).await;
    let tasks = h.tasks().await;
    let of = |k: TaskKind| tasks.iter().find(|t| t.kind == k).unwrap().id.clone();
    let (research, plan, develop) = (
        of(TaskKind::Research),
        of(TaskKind::Plan),
        of(TaskKind::Develop),
    );
    let assign = |id: &TaskId, agent: Option<&str>| Command::TaskAssign {
        id: id.clone(),
        agent: agent.map(AgentId::from),
    };
    // Nobody picked Research by hand, yet its card and the row avatars name the agent running it.
    let b = h.board().await;
    let running = b.rows[0]
        .tasks
        .iter()
        .find(|t| t.task.id == research)
        .unwrap();
    assert_eq!(running.task.assignee, None);
    assert_eq!(running.assignee_name.as_deref(), Some("Agent 1"));
    assert_eq!(b.rows[0].agents, [AgentId::from("agent-1"), AgentId::me()]);
    // Plan goes to Agent 2, not the free Agent 1 pabrica would pick.
    h.call(assign(&plan, Some("agent-2"))).await;
    // Develop is mine: no agent may pick it up.
    h.call(assign(&develop, Some("me"))).await;

    let err = |c: Command| async { h.engine.call(c).await.unwrap_err().code };
    assert_eq!(
        err(assign(&plan, Some("nobody"))).await,
        ErrorCode::NotFound
    );
    let human = of(TaskKind::HumanReview);
    assert_eq!(err(assign(&human, Some("agent-2"))).await, ErrorCode::Rule);
    assert_eq!(
        err(assign(&research, Some("agent-3"))).await,
        ErrorCode::Conflict,
        "running"
    );
    let agent = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(0, "PABRICA_SESSION_TOKEN")));
    let e = agent.call(assign(&research, None)).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Forbidden, "agents never assign");

    h.finish(0).await;
    h.sessions(2).await;
    assert_eq!(h.driver.task_of(1), plan);
    let sessions = match h
        .call(Command::SessionList {
            task: Some(plan.clone()),
        })
        .await
    {
        Reply::Sessions(s) => s,
        r => panic!("{r:?}"),
    };
    assert_eq!(sessions[0].agent_id, AgentId::from("agent-2"));
    h.finish(1).await;
    h.status_is(&plan, TaskStatus::Closed).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        h.driver.count(),
        2,
        "my Develop task is not started by an agent"
    );
    let b = h.board().await;
    let dev = b.rows[0]
        .tasks
        .iter()
        .find(|t| t.task.id == develop)
        .unwrap();
    assert!(dev.available, "ready for me: Available, not Waiting");
    assert_eq!(dev.assignee_name.as_deref(), Some("Me"));
}

#[tokio::test]
async fn task_move_drags_a_task_to_a_column_as_me() {
    let h = H::new();
    let row = h.feature("Drag me").await;
    h.sessions(1).await;
    let tasks = h.tasks().await;
    let of = |k: TaskKind| tasks.iter().find(|t| t.kind == k).unwrap().id.clone();
    let (research, develop) = (of(TaskKind::Research), of(TaskKind::Develop));
    let to = |id: &TaskId, to: TaskStatus| Command::TaskMove { id: id.clone(), to };

    // Out of In progress: the agent is stopped and the task goes back to the queue.
    h.call(to(&research, TaskStatus::Waiting)).await;
    assert!(h.driver.controls(0).contains(&AgentControl::Stop));
    h.sessions(2).await;
    assert_eq!(
        h.driver.task_of(1),
        research,
        "available again, so it runs again"
    );

    // Into In progress: I work on it now, whatever it waited on.
    h.call(to(&develop, TaskStatus::InProgress)).await;
    let d = h.task(&develop).await;
    assert_eq!(
        (d.status, d.assignee),
        (TaskStatus::InProgress, Some(AgentId::me()))
    );
    h.call(to(&develop, TaskStatus::Closed)).await;
    assert_eq!(h.task(&develop).await.status, TaskStatus::Closed);

    let err = |c: Command| async { h.engine.call(c).await.unwrap_err().code };
    // A human review drags to Closed like any task (2026-12-21): the PR is left as it is.
    let human = of(TaskKind::HumanReview);
    h.call(to(&human, TaskStatus::Closed)).await;
    assert_eq!(h.task(&human).await.status, TaskStatus::Closed);
    assert_eq!(
        err(to(&develop, TaskStatus::Blocked)).await,
        ErrorCode::Rule
    );

    let Reply::Row(detail) = h.call(Command::RowGet { id: row }).await else {
        panic!()
    };
    let mine: Vec<_> = detail
        .history
        .iter()
        .filter(|c| c.task_id == develop || (c.task_id == research && c.to == TaskStatus::Waiting))
        .map(|c| (c.to, c.by.as_str()))
        .collect();
    assert_eq!(
        mine,
        [
            (TaskStatus::Waiting, "me"),
            (TaskStatus::InProgress, "me"),
            (TaskStatus::Closed, "me")
        ]
    );
}

#[test]
fn a_poll_round_is_labelled_by_what_it_syncs() {
    use crate::engine::poll_label;
    let github = ProviderId::from("github:github.com");
    let mut round = Tracked::default();
    assert_eq!(poll_label(&github, &round), "Checking GitHub");
    round.hot_prs = vec![pr_ref()];
    round.cold_prs = vec![pr_ref(), pr_ref()];
    assert_eq!(poll_label(&github, &round), "Syncing 3 PRs from GitHub");
    round.hot_prs.clear();
    round.cold_prs.truncate(1);
    round.issues = vec!["https://example.com/i/1".into()];
    assert_eq!(
        poll_label(&github, &round),
        "Syncing 1 PR, 1 issue from GitHub"
    );
    assert_eq!(
        poll_label(&ProviderId::from("ado:work"), &Tracked::default()),
        "Checking Azure DevOps"
    );
}

fn fresh_reads(h: &H) -> usize {
    let reads = h.provider.detail_reads.lock().unwrap();
    reads.iter().filter(|f| **f).count()
}

#[tokio::test]
async fn a_stale_cached_detail_answers_at_once_then_refreshes_once() {
    let h = H::new();
    let d = detail(PrState::Open, "fix", "old");
    h.provider.details.lock().unwrap().insert(pr_ref(), d);
    *h.provider.cached_at.lock().unwrap() = Some(t0() - chrono::Duration::minutes(10));
    let get = || {
        h.call(Command::PrGet {
            pr: pr_ref(),
            fresh: false,
        })
    };

    let Reply::Pr(d) = get().await else { panic!() };
    assert!(d.from_cache);
    assert_eq!(
        d.body_md, "old",
        "the stale copy comes back without waiting"
    );
    h.until(|| async { fresh_reads(&h) == 1 }).await;
    let mut labels = Vec::new();
    while let Ok(ev) = h.events.try_recv() {
        if let Event::Activity { activities } = ev {
            labels.extend(activities.into_iter().map(|a| a.label));
        }
    }
    assert!(
        labels.contains(&"Refreshing 1 PR from GitHub".to_owned()),
        "{labels:?}"
    );

    // The fake's cache never catches up, like a failing host: one try per window, no loop.
    get().await;
    get().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(fresh_reads(&h), 1);
}

#[tokio::test]
async fn a_cached_detail_inside_its_window_costs_no_call() {
    let h = H::new();
    let d = detail(PrState::Open, "fix", "cached");
    h.provider.details.lock().unwrap().insert(pr_ref(), d);
    *h.provider.cached_at.lock().unwrap() = Some(t0() - chrono::Duration::seconds(10));
    for _ in 0..3 {
        let Reply::Pr(d) = h
            .call(Command::PrGet {
                pr: pr_ref(),
                fresh: false,
            })
            .await
        else {
            panic!()
        };
        assert_eq!(d.body_md, "cached");
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(fresh_reads(&h), 0);
}

#[test]
fn details_go_stale_after_their_window() {
    use crate::engine::{PR_DETAIL_FRESH, WORK_ITEM_DETAIL_FRESH, is_stale};
    let ago = |s| Some(t0() - chrono::Duration::seconds(s));
    assert!(is_stale(None, t0(), PR_DETAIL_FRESH), "unknown age");
    assert!(!is_stale(ago(59), t0(), PR_DETAIL_FRESH));
    assert!(is_stale(ago(61), t0(), PR_DETAIL_FRESH));
    assert!(!is_stale(ago(119), t0(), WORK_ITEM_DETAIL_FRESH));
}

#[tokio::test]
async fn a_queued_merge_waits_in_the_queue_comes_back_if_dropped_and_closes_on_merge() {
    let h = H::new();
    *h.provider.queue_merges.lock().unwrap() = true;
    let row = h.feature("queue me").await;
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "x", ""));
    h.call(Command::RowUpdate {
        id: row.clone(),
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    for t in h.tasks().await {
        let _ = h
            .engine
            .call(Command::TaskClose {
                id: t.id,
                resolution: Resolution::Done,
                note: None,
            })
            .await;
    }
    h.integrate(EventKind::PrMergeReady {
        head_sha: "abc".into(),
    });
    let hr = &h;
    let merge_is = move |status: TaskStatus| async move {
        hr.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.status == status)
    };
    h.until(|| merge_is(TaskStatus::Blocked)).await;
    let engine = h.engine.clone();
    let pending = tokio::spawn(async move {
        engine
            .call(Command::PrMerge {
                pr: pr_ref(),
                method: MergeMethod::Squash,
            })
            .await
    });
    let confirm = loop {
        if let Ok(Event::ConfirmRequest { id, .. }) = h.events.recv_async().await {
            break id;
        }
    };
    h.call(Command::AppConfirm {
        id: confirm,
        allow: true,
        for_connection: false,
    })
    .await;
    assert_eq!(pending.await.unwrap(), Ok(Reply::Ok));
    // Queued, not merged: the Merge task waits and the row stays open.
    h.until(|| merge_is(TaskStatus::InProgress)).await;

    // Dropped from the queue: the Merge task needs me again, with a notification.
    h.clock.advance(chrono::Duration::seconds(31));
    h.integrate(EventKind::MergeQueueLeft);
    h.until(|| merge_is(TaskStatus::Blocked)).await;
    h.until(|| async {
        h.notifications()
            .await
            .iter()
            .any(|n| n.title.starts_with("Left the merge queue"))
    })
    .await;

    // Merged from the queue: the Merge task closes.
    h.integrate(EventKind::PrMerged);
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.resolution == Some(Resolution::Done))
    })
    .await;
}

#[tokio::test]
async fn a_feature_plan_waits_for_my_review_and_send_back_reworks_it_before_develop() {
    let h = H::new();
    h.feature("Export").await;
    h.sessions(1).await;
    h.complete(0).await; // Research
    h.sessions(2).await;
    let plan = h.driver.task_of(1);
    let started = |n: usize| {
        h.driver.emit(
            n,
            AgentEvent::Started {
                claude_session_id: format!("claude-{n}"),
            },
        )
    };
    started(1);
    let report = |id: &TaskId| Command::TaskComplete {
        id: id.clone(),
        summary: "plan".into(),
        artifacts: vec![],
        verdict: None,
    };
    h.call(report(&plan)).await;
    h.until(|| async { h.task(&plan).await.block == Some(BlockReason::PlanReview) })
        .await;
    assert!(h.task(&plan).await.is_assigned_to_me());
    let r = h
        .engine
        .call(Command::TaskTriage {
            id: plan.clone(),
            fix: false,
            note: None,
        })
        .await;
    assert!(
        matches!(r, Err(e) if e.code == ErrorCode::Rule),
        "send back needs a note"
    );
    h.call(Command::TaskTriage {
        id: plan.clone(),
        fix: false,
        note: Some("Split the export by month".into()),
    })
    .await;
    h.sessions(3).await;
    assert_eq!(
        h.driver.task_of(2),
        plan,
        "the plan is reworked, Develop waits"
    );
    assert!(
        h.driver
            .spec(2)
            .prompt
            .contains("Split the export by month")
    );
    started(2);
    h.call(report(&plan)).await;
    h.until(|| async { h.task(&plan).await.status == TaskStatus::Blocked })
        .await;
    h.call(Command::TaskTriage {
        id: plan.clone(),
        fix: true,
        note: None,
    })
    .await;
    h.sessions(4).await;
    assert_eq!(h.task(&h.driver.task_of(3)).await.kind, TaskKind::Develop);
}

#[tokio::test]
async fn a_row_can_start_part_way_by_hand_or_from_its_draft_pr() {
    let h = H::new();
    let open_kinds = |row: RowId| {
        let h = &h;
        async move {
            h.tasks()
                .await
                .into_iter()
                .filter(|t| t.row_id == row && t.is_open())
                .map(|t| t.kind)
                .collect::<Vec<_>>()
        }
    };
    // Manual: everything before Develop is already done.
    let mut n = NewRow::new(RowKind::Feature, "half done");
    n.repo = Some("app".into());
    n.start = StartAt::Step(TaskKind::Develop);
    let Reply::Created { id } = h.call(Command::RowCreate(n)).await else {
        panic!()
    };
    let manual = RowId(id);
    assert_eq!(
        open_kinds(manual.clone()).await.first(),
        Some(&TaskKind::Develop)
    );
    h.sessions(1).await;
    assert_eq!(h.task(&h.driver.task_of(0)).await.kind, TaskKind::Develop);

    // Auto: a draft PR is written already, so the row waits for its state, then starts at Review.
    let mut d = detail(PrState::Open, "feat/x", "");
    d.snapshot.draft = true;
    h.provider.details.lock().unwrap().insert(pr_ref(), d);
    let mut n = NewRow::new(RowKind::Feature, "draft up");
    n.repo = Some("app".into());
    n.pr = Some(pr_ref());
    let Reply::Created { id } = h.call(Command::RowCreate(n)).await else {
        panic!()
    };
    let auto = RowId(id);
    h.until(|| async { open_kinds(auto.clone()).await.first() == Some(&TaskKind::Review) })
        .await;
    let row = match h.call(Command::RowGet { id: auto.clone() }).await {
        Reply::Row(r) => r,
        r => panic!("{r:?}"),
    };
    assert!(
        !row.view.row.hold,
        "the hold lifts once the PR state is known"
    );
}

#[tokio::test]
async fn a_row_made_from_a_ready_pr_does_not_wait_to_mark_it_ready() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "feat/x", ""));
    let mut n = NewRow::new(RowKind::Feature, "ready already");
    n.repo = Some("app".into());
    n.pr = Some(pr_ref());
    h.call(Command::RowCreate(n)).await;
    h.until(|| async {
        let tasks = h.tasks().await;
        let mark = tasks.iter().find(|t| t.kind == TaskKind::MarkReady);
        mark.is_some_and(|t| t.status == TaskStatus::Closed)
            && tasks
                .iter()
                .any(|t| t.kind == TaskKind::HumanReview && t.is_open())
    })
    .await;
}

#[tokio::test]
async fn a_row_made_from_a_pr_link_takes_the_pr_title() {
    let h = H::new();
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "feat/x", ""));
    let url = "https://github.com/o/app/pull/7";
    let mut n = NewRow::new(RowKind::Feature, url);
    n.url = Some(url.into());
    let Reply::Created { id } = h.call(Command::RowCreate(n)).await else {
        panic!()
    };
    let title = || async {
        match h
            .call(Command::RowGet {
                id: RowId(id.clone()),
            })
            .await
        {
            Reply::Row(r) => r.view.row.title,
            r => panic!("{r:?}"),
        }
    };
    h.until(|| async { title().await == "Login fix" }).await;

    // A title I typed stays.
    let mut n = NewRow::new(RowKind::Feature, "My own words");
    n.url = Some(url.into());
    let Reply::Created { id } = h.call(Command::RowCreate(n)).await else {
        panic!()
    };
    match h.call(Command::RowGet { id: RowId(id) }).await {
        Reply::Row(r) => assert_eq!(r.view.row.title, "My own words"),
        r => panic!("{r:?}"),
    }
}

#[tokio::test]
async fn searching_a_pasted_link_finds_the_pr_then_its_rows() {
    let h = H::new();
    let url = "https://github.com/o/app/pull/7/files";
    let search = || async {
        let q = SearchQuery {
            text: url.into(),
            kinds: vec![],
            limit: 50,
        };
        match h.call(Command::Search(q)).await {
            Reply::SearchHits(hits) => hits,
            r => panic!("{r:?}"),
        }
    };
    let hits = search().await;
    assert_eq!(hits[0].target, EntityRef::Pr(pr_ref()));
    assert_eq!(hits[0].title, "o/app#7");

    let mut n = NewRow::new(RowKind::PrReview, "Review it");
    n.url = Some(url.into());
    let Reply::Created { id } = h.call(Command::RowCreate(n)).await else {
        panic!()
    };
    let hits = search().await;
    assert_eq!(hits[1].target, EntityRef::Row(RowId(id)));
    assert_eq!(hits[1].kind, SearchKind::Row);
}

#[test]
fn a_task_kind_set_to_a_skill_tells_its_agent_to_run_it() {
    let mut cfg = Config::default();
    cfg.agents
        .skills
        .insert(TaskKind::PrSummary, "pr-summarise".into());
    let mut s = crate::state::State::new(Default::default(), &cfg, chrono::Utc::now());
    let id = s.create_row(
        NewRow::new(RowKind::PrReview, "Review it"),
        chrono::Utc::now(),
    );
    let row = s.rows.iter().find(|r| r.id == id).unwrap().clone();
    let task_of = |k: TaskKind| {
        s.tasks
            .iter()
            .find(|t| t.row_id == id && t.kind == k)
            .unwrap()
            .clone()
    };
    let summary = s.task_prompt(&row, &task_of(TaskKind::PrSummary));
    assert!(
        summary.contains("Run the `/pr-summarise` skill"),
        "{summary}"
    );
    let review = s.task_prompt(&row, &task_of(TaskKind::CodeReview));
    assert!(!review.contains("Run the `/"), "{review}");
}

#[test]
fn a_task_kinds_instructions_are_added_to_its_prompt() {
    let mut cfg = Config::default();
    cfg.agents
        .instructions
        .insert(TaskKind::CodeReview, "Use the multi-review skill.".into());
    let mut s = crate::state::State::new(Default::default(), &cfg, chrono::Utc::now());
    let id = s.create_row(
        NewRow::new(RowKind::PrReview, "Review it"),
        chrono::Utc::now(),
    );
    let row = s.rows.iter().find(|r| r.id == id).unwrap().clone();
    let task_of = |k: TaskKind| {
        s.tasks
            .iter()
            .find(|t| t.row_id == id && t.kind == k)
            .unwrap()
            .clone()
    };
    let review = s.task_prompt(&row, &task_of(TaskKind::CodeReview));
    assert!(
        review.trim_end().ends_with("Use the multi-review skill."),
        "{review}"
    );
    let summary = s.task_prompt(&row, &task_of(TaskKind::PrSummary));
    assert!(!summary.contains("multi-review"), "{summary}");
}

#[test]
fn a_pipeline_set_in_config_replaces_that_kinds_built_in_tasks() {
    let cfg: Config = serde_json::from_value(serde_json::json!({
        "pipelines": { "feature": ["develop", { "kind": "review", "parallel": true }] }
    }))
    .unwrap();
    let mut s = crate::state::State::new(Default::default(), &cfg, chrono::Utc::now());
    let kinds = |s: &crate::state::State, id: &RowId| -> Vec<TaskKind> {
        s.tasks
            .iter()
            .filter(|t| &t.row_id == id)
            .map(|t| t.kind)
            .collect()
    };
    let feature = s.create_row(NewRow::new(RowKind::Feature, "F"), chrono::Utc::now());
    assert_eq!(kinds(&s, &feature), [TaskKind::Develop, TaskKind::Review]);
    let bug = s.create_row(NewRow::new(RowKind::Bug, "B"), chrono::Utc::now());
    assert_eq!(
        kinds(&s, &bug)[0],
        TaskKind::Reproduce,
        "bugs keep the built-in list"
    );
}

#[test]
fn an_evidence_step_saves_into_its_rows_folder_and_fills_the_pr_evidence_section() {
    let cfg: Config = serde_json::from_value(serde_json::json!({
        "pipelines": { "feature": ["develop", "evidence", "raise_draft_pr"] }
    }))
    .unwrap();
    let now = chrono::Utc::now();
    let mut s = crate::state::State::new(Default::default(), &cfg, now);
    s.evidence_root = std::path::Path::new("data").join("evidence");
    let id = s.create_row(NewRow::new(RowKind::Feature, "F"), now);
    let row = s.rows.iter().find(|r| r.id == id).unwrap().clone();
    let ev = s
        .tasks
        .iter()
        .find(|t| t.row_id == id && t.kind == TaskKind::Evidence)
        .unwrap()
        .clone();
    let p = s.task_prompt(&row, &ev);
    let folder = s.evidence_root.join(id.as_str()).display().to_string();
    assert!(p.contains(&folder), "{p}");
    assert_eq!(s.evidence_md(&id), "", "no evidence yet");
    s.handle(
        Command::ArtifactAdd(NewArtifact {
            row_id: None,
            task_id: Some(ev.id.clone()),
            kind: ArtifactKind::Evidence,
            title: "After: the new button".into(),
            content_md: "The Save button shows on the toolbar.".into(),
            path: Some(s.evidence_root.join(id.as_str()).join("after.png")),
        }),
        now,
    )
    .unwrap();
    assert_eq!(
        s.evidence_md(&id),
        "\n\n## Evidence\n\n### After: the new button\n\nThe Save button shows on the toolbar.\n\nFile: `after.png`"
    );
}

#[test]
fn each_pool_clone_gets_an_agent_named_after_its_repo_and_folder() {
    use crate::state::clone_agent_name;
    use std::path::Path;
    assert_eq!(
        clone_agent_name("cc-workspaces", None, Path::new(r"C:\Dev\cc-workspaces\3")),
        "ccw-3"
    );
    assert_eq!(
        clone_agent_name(
            "cc-workspaces",
            Some("ccws"),
            Path::new(r"C:\Dev\cc-workspaces\3")
        ),
        "ccws-3"
    );
    assert_eq!(
        clone_agent_name("app", None, Path::new("/src/app/7")),
        "app-7"
    );
    assert_eq!(
        clone_agent_name("my_big.repo", None, Path::new("/r/2")),
        "mybr-2"
    );
}

#[tokio::test]
async fn review_again_closes_once_anyone_approves() {
    let h = H::new();
    let mut waiting = detail(PrState::Open, "feat", "");
    waiting.snapshot.review = ReviewDecision::ReviewRequired;
    h.provider.details.lock().unwrap().insert(pr_ref(), waiting);
    h.integrate(EventKind::MyApprovalReset {
        head_sha: "abc1234".into(),
    });
    let open = || async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::ReReview && t.is_open())
    };
    h.until(open).await;
    h.integrate(EventKind::PrApproved);
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::ReReview && t.resolution == Some(Resolution::Superseded))
    })
    .await;
}

#[tokio::test]
async fn a_reset_while_others_still_approve_asks_nothing_of_me() {
    let h = H::new();
    let mut approved = detail(PrState::Open, "feat", "");
    approved.snapshot.review = ReviewDecision::Approved;
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), approved);
    h.integrate(EventKind::ReviewRequested);
    h.until(|| async { h.board().await.rows.len() == 1 }).await;
    h.call(Command::PrRefresh { pr: pr_ref() }).await;
    h.integrate(EventKind::MyApprovalReset {
        head_sha: "abc1234".into(),
    });
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::ReReview && t.resolution == Some(Resolution::Superseded))
    })
    .await;
}

#[tokio::test]
async fn an_approved_pr_skips_summary_and_code_review_unless_i_bring_one_back() {
    let h = H::new();
    let mut approved = detail(PrState::Open, "feat", "");
    approved.snapshot.review = ReviewDecision::Approved;
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), approved);
    h.call(Command::OrchestratorPause).await;
    h.integrate(EventKind::ReviewRequested);
    let skipped =
        |k: TaskKind| move |t: &Task| t.kind == k && t.resolution == Some(Resolution::Superseded);
    h.until(|| async {
        let ts = h.tasks().await;
        ts.iter().any(skipped(TaskKind::PrSummary)) && ts.iter().any(skipped(TaskKind::CodeReview))
    })
    .await;
    // Dragged back: it runs anyway, even when the PR is seen as approved again.
    let review = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::CodeReview)
        .unwrap();
    h.call(Command::TaskMove {
        id: review.id.clone(),
        to: TaskStatus::Waiting,
    })
    .await;
    h.call(Command::PrRefresh { pr: pr_ref() }).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(h.task(&review.id).await.is_open());
}

#[tokio::test]
async fn a_local_terminal_is_opened_and_typed_into_by_the_window_only() {
    let h = H::new();
    let size = PtySize { rows: 24, cols: 80 };
    let local = || Command::TerminalOpen {
        target: TerminalTarget::Local { cwd: None },
        size,
    };
    let api = h.engine.for_socket();
    let e = api.call(local()).await.unwrap_err();
    assert!(
        e.message.contains("only works from the pabrica window"),
        "{e:?}"
    );
    let id = match h.call(local()).await {
        Reply::Terminal { id } => id,
        r => panic!("{r:?}"),
    };
    assert!(h.ptys.0.lock().unwrap()[0].spec.cwd.is_dir());
    let typed = || Command::TerminalInput {
        id,
        bytes: b"whoami\r".to_vec(),
    };
    let e = api.call(typed()).await.unwrap_err();
    assert!(e.message.contains("local terminal"), "{e:?}");
    let e = api.call(Command::TerminalClose { id }).await.unwrap_err();
    assert!(e.message.contains("local terminal"), "{e:?}");
    assert!(
        matches!(h.call(typed()).await, Reply::Ok),
        "the window may type"
    );
}

#[tokio::test]
async fn a_bare_work_item_id_links_the_row_to_the_first_ado_account() {
    let mut cfg = config();
    cfg.integrations.ado.push(
        serde_json::from_value(serde_json::json!({
            "id": "ado:work", "base_url": "https://tfs.example.com/tfs/DefaultCollection", "project": "Doors"
        }))
        .unwrap(),
    );
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    let mut new = NewRow::new(RowKind::WorkItem, "AB#4567");
    new.url = Some("AB#4567".into());
    let Reply::Created { id } = h.call(Command::RowCreate(new)).await else {
        panic!("no row")
    };
    let Reply::Row(detail) = h.call(Command::RowGet { id: RowId(id) }).await else {
        panic!("row.get")
    };
    let wi = detail.view.row.work_item.expect("linked");
    assert_eq!(
        (wi.provider.0.as_str(), wi.project.as_str(), wi.id),
        ("ado:work", "Doors", 4567)
    );
}
