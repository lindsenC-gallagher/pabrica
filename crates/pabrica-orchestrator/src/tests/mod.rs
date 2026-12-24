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
    /// How long `remove` takes, like `git worktree remove` on a big folder.
    remove_delay: Mutex<Duration>,
    /// Makes the next `remove` fail with this error, once.
    remove_error: Mutex<Option<WorkspaceError>>,
    undo_error: Mutex<Option<WorkspaceError>>,
    /// The rows a cut-off removal was looked for.
    put_back: Mutex<Vec<RowId>>,
    /// How long the host takes to say what it has.
    check_delay: Mutex<Duration>,
    /// The PR head each `remove` was given.
    pr_heads: Mutex<Vec<Option<String>>>,
    /// The rows whose clone was not free, at each look at the pool.
    pool_open: Mutex<Vec<std::collections::HashSet<RowId>>>,
    /// How long `ensure` takes, like a `git fetch` over a slow VPN.
    delay: Mutex<Duration>,
    pushed: Mutex<Vec<RowId>>,
    /// The row branch each `ensure` saw.
    branches: Mutex<Vec<Option<String>>>,
    /// Makes `push` fail with this error.
    push_error: Mutex<Option<String>>,
    push_hangs: Mutex<bool>,
    /// What `ensure` tells the session about its folder.
    brief: Mutex<Option<String>>,
    /// Whether each `ensure` was told the row holds someone else's code.
    untrusted: Mutex<Vec<bool>>,
    /// Makes the next `ensure` fail with this error, once.
    ensure_error: Mutex<Option<String>>,
    /// What `merge_base` answers; `None` merges.
    merge: Mutex<Option<MergeOutcome>>,
}

/// Records attaches and stops. `started` is the containers that run now.
#[derive(Default)]
struct FakeContainers {
    attached: Mutex<Vec<std::path::PathBuf>>,
    started: Mutex<HashMap<std::path::PathBuf, String>>,
    stopped: Mutex<Vec<String>>,
    /// A Claude started outside pabrica runs in each of them.
    claude: std::sync::atomic::AtomicBool,
    /// Makes the next `attach` fail with this error, once.
    attach_error: Mutex<Option<String>>,
}

#[async_trait]
impl crate::Containers for FakeContainers {
    async fn attach(
        &self,
        folder: &std::path::Path,
    ) -> Result<pabrica_agents::devcontainer::Container, String> {
        if let Some(e) = self.attach_error.lock().unwrap().take() {
            return Err(e);
        }
        self.attached.lock().unwrap().push(folder.into());
        let id = format!("c{}", self.attached.lock().unwrap().len());
        self.started
            .lock()
            .unwrap()
            .insert(folder.into(), id.clone());
        Ok(pabrica_agents::devcontainer::Container {
            id,
            user: "dev".into(),
            workdir: "/workspaces/app".into(),
        })
    }
    async fn find(&self, folder: &std::path::Path) -> Result<Option<String>, String> {
        Ok(self.started.lock().unwrap().get(folder).cloned())
    }
    async fn claude_inside(&self, _: &str) -> Result<bool, String> {
        Ok(self.claude.load(std::sync::atomic::Ordering::SeqCst))
    }
    async fn stop(&self, id: &str) -> Result<(), String> {
        self.started.lock().unwrap().retain(|_, c| c != id);
        self.stopped.lock().unwrap().push(id.into());
        Ok(())
    }
}

#[async_trait]
impl Workspaces for Arc<FakeWorkspaces> {
    async fn ensure(
        &self,
        row: &Row,
        repo: Option<&RepoConfig>,
        untrusted: bool,
        clone: Option<&std::path::Path>,
    ) -> Result<Workspace, WorkspaceError> {
        self.branches.lock().unwrap().push(row.branch.clone());
        self.untrusted.lock().unwrap().push(untrusted);
        if let Some(e) = self.ensure_error.lock().unwrap().take() {
            return Err(WorkspaceError::Git(e));
        }
        let delay = *self.delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        Ok(Workspace {
            // A row of a pooled repo holds its first clone, as a row shell finds it.
            path: clone
                .map(Into::into)
                .or_else(|| repo.and_then(|r| r.pool.first().cloned()))
                .unwrap_or_else(|| format!("/ws/{}", row_slug(row)).into()),
            branch: repo.map(|_| format!("pabrica/{}", row_slug(row))),
            brief: self.brief.lock().unwrap().clone(),
            env: Vec::new(),
        })
    }
    async fn undo_removal(
        &self,
        row: &Row,
        _repo: Option<&RepoConfig>,
        _untrusted: bool,
    ) -> Result<(), WorkspaceError> {
        self.put_back.lock().unwrap().push(row.id.clone());
        match self.undo_error.lock().unwrap().take() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
    async fn check_removal(
        &self,
        _row: &Row,
        _repo: Option<&RepoConfig>,
        pr_head: Option<&str>,
        _untrusted: bool,
    ) -> Result<Vec<String>, WorkspaceError> {
        let delay = *self.check_delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        Ok(pr_head.map(Into::into).into_iter().collect())
    }
    async fn remove(
        &self,
        row: &Row,
        _repo: Option<&RepoConfig>,
        saved: &[String],
        _untrusted: bool,
    ) -> Result<(), WorkspaceError> {
        let delay = *self.remove_delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        self.pr_heads.lock().unwrap().push(saved.first().cloned());
        if let Some(e) = self.remove_error.lock().unwrap().take() {
            return Err(e);
        }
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
        let hangs = *self.push_hangs.lock().unwrap();
        if hangs {
            std::future::pending::<()>().await;
        }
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
    /// Every clone free; enough for one row per pooled repo.
    fn pool(
        &self,
        repo: &RepoConfig,
        open: &std::collections::HashSet<RowId>,
    ) -> Option<PoolSlots> {
        self.pool_open.lock().unwrap().push(open.clone());
        (!repo.pool.is_empty()).then(|| PoolSlots {
            free: repo.pool.clone(),
            held: Default::default(),
        })
    }
}

#[derive(Clone, Default)]
struct FakeProvider {
    details: Arc<Mutex<HashMap<PrRef, PrDetail>>>,
    actions: Arc<Mutex<Vec<ProviderAction>>>,
    /// How many of the next actions fail.
    fail_acts: Arc<Mutex<u32>>,
    /// What the next action fails with.
    act_error: Arc<Mutex<Option<ProviderError>>>,
    /// Actions are sent and never answered.
    no_answer: Arc<Mutex<bool>>,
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
    /// Which checks the host says must pass. Empty: it does not say.
    required: Arc<Mutex<HashMap<String, bool>>>,
    /// How many of the next fresh reads say that the host does not know yet if it can merge.
    unknown_reads: Arc<Mutex<u32>>,
    /// What the next poll says it saw.
    polled: Arc<Mutex<Vec<(Timestamp, PrSnapshot)>>>,
    /// Fresh reads fail, like a host that is down.
    fail_fresh: Arc<Mutex<bool>>,
    /// The one work item there is, and how often it was asked for.
    work_item: Arc<Mutex<Option<WorkItemDetail>>>,
    work_item_reads: Arc<Mutex<u32>>,
    /// Every `update_work_item` call.
    wi_writes: Arc<Mutex<Vec<(WorkItemRef, WorkItemDraft)>>>,
    /// Answers written into a comment: its id and the HTML.
    wi_answers: Arc<Mutex<Vec<(String, String)>>>,
    /// The next answer is refused.
    wi_answer_fails: Arc<Mutex<bool>>,
    /// The fields of each work item `workitem.change` may write, by id.
    wi_fields: Arc<Mutex<HashMap<u64, pabrica_integrations::WorkItemFields>>>,
    /// What each `pr_glances` call asked for.
    glance_asks: Arc<Mutex<Vec<Vec<PrRef>>>>,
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
    fn has_copy(&self, target: &EntityRef) -> bool {
        match target {
            EntityRef::Pr(pr) => {
                let known = self.details.lock().unwrap().contains_key(pr);
                known && self.cached_at.lock().unwrap().is_some()
            }
            _ => self.work_item.lock().unwrap().is_some(),
        }
    }
    async fn pr_detail(&self, pr: &PrRef, fresh: bool) -> Result<PrDetail, ProviderError> {
        self.detail_reads.lock().unwrap().push(fresh);
        if fresh && *self.fail_fresh.lock().unwrap() {
            return Err(ProviderError::Http("503".into()));
        }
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
        let mut unknown = self.unknown_reads.lock().unwrap();
        if fresh && *unknown > 0 {
            *unknown -= 1;
            d.snapshot.mergeable = Mergeable::Unknown;
        }
        Ok(d)
    }
    async fn pr_glances(
        &self,
        prs: &[PrRef],
    ) -> Result<Vec<pabrica_core::ghplus::PrGlance>, ProviderError> {
        self.glance_asks.lock().unwrap().push(prs.to_vec());
        let details = self.details.lock().unwrap();
        Ok(prs
            .iter()
            .filter_map(|p| details.get(p))
            .map(|d| pabrica_core::ghplus::PrGlance {
                snapshot: d.snapshot.clone(),
                mine: false,
                asked: pabrica_core::ghplus::Asked::Me,
                bot: true,
                replied: false,
                pushed: false,
            })
            .collect())
    }
    async fn work_item_fields(
        &self,
        wi: &WorkItemRef,
    ) -> Result<pabrica_integrations::WorkItemFields, ProviderError> {
        let all = self.wi_fields.lock().unwrap();
        let found = all.get(&wi.id).cloned();
        found.ok_or_else(|| ProviderError::NotFound(wi.to_string()))
    }
    async fn change_work_item(
        &self,
        wi: &WorkItemRef,
        rev: u32,
        draft: &WorkItemDraft,
    ) -> Result<(), ProviderError> {
        let now = self.work_item_fields(wi).await?;
        if now.rev != rev || draft.fields.values().any(|v| v == "Broken") {
            return Err(ProviderError::Http("400 rule".into()));
        }
        self.update_work_item(wi, draft).await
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
    async fn answer_in_comment(
        &self,
        _wi: &WorkItemRef,
        comment_id: &str,
        html: &str,
    ) -> Result<(), ProviderError> {
        if std::mem::take(&mut *self.wi_answer_fails.lock().unwrap()) {
            return Err(ProviderError::Http("500".into()));
        }
        let answer = (comment_id.to_owned(), html.to_owned());
        self.wi_answers.lock().unwrap().push(answer);
        Ok(())
    }
    fn take_polled(&self) -> Vec<(Timestamp, PrSnapshot)> {
        std::mem::take(&mut self.polled.lock().unwrap())
    }
    async fn required_checks(&self, _pr: &PrRef) -> Result<HashMap<String, bool>, ProviderError> {
        Ok(self.required.lock().unwrap().clone())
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
        fresh: bool,
    ) -> Result<WorkItemDetail, ProviderError> {
        *self.work_item_reads.lock().unwrap() += 1;
        if fresh && *self.fail_fresh.lock().unwrap() {
            return Err(ProviderError::Http("503".into()));
        }
        let d = self.work_item.lock().unwrap().clone();
        let mut d = d.ok_or_else(|| ProviderError::NotFound(wi.to_string()))?;
        d.from_cache = !fresh;
        d.fetched_at = Some(t0());
        Ok(d)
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
        let unanswered = *self.no_answer.lock().unwrap();
        if unanswered {
            std::future::pending::<()>().await;
        }
        if let Some(e) = self.act_error.lock().unwrap().take() {
            return Err(e);
        }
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
            if let Some(ProviderAction::Merge { pr, .. }) = self.actions.lock().unwrap().last()
                && let Some(d) = self.details.lock().unwrap().get_mut(pr)
            {
                d.snapshot.state = PrState::Merged;
            }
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
        checks_cut: false,
        snapshot: PrSnapshot {
            host: Default::default(),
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
    containers: Arc<FakeContainers>,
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
/// counts polls in `.1` and has the incidents of `.2`.
#[derive(Clone, Default)]
#[allow(clippy::type_complexity)]
struct FakeConnector(
    Arc<Mutex<Vec<(ProviderId, String, Option<String>)>>>,
    Arc<std::sync::atomic::AtomicUsize>,
    pagerduty_engine::Desk,
);

struct FakePagerDuty(Arc<std::sync::atomic::AtomicUsize>, pagerduty_engine::Desk);

#[async_trait]
impl pabrica_integrations::pagerduty::IncidentSource for FakePagerDuty {
    async fn open_incidents(
        &self,
        _q: &pabrica_integrations::pagerduty::IncidentQuery,
    ) -> Result<Vec<Incident>, pabrica_integrations::pagerduty::PdError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(self.1.poll().await)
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
        status: IncidentStatus,
        _from: Option<&str>,
    ) -> Result<Incident, pabrica_integrations::pagerduty::PdError> {
        self.1.set(id, status)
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
        Ok(Arc::new(FakePagerDuty(self.1.clone(), self.2.clone())))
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
    c.orchestrator.remove_folders = true;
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
        Self::demo_on(Arc::new(MemoryStore::new()), cfg)
    }

    fn demo_on(store: Arc<MemoryStore>, cfg: Config) -> Self {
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
        let containers = Arc::new(FakeContainers::default());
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
            containers: containers.clone(),
            devops: Default::default(),
            usage: Some(usage_rx),
            limits: Some(limits_rx),
            options: EngineOptions {
                tick: Duration::from_secs(3600),
                poll_every,
                data_dir: std::env::temp_dir(),
                config_dir: std::env::temp_dir(),
                agent_env: vec![("PABRICA_SOCKET".into(), "test-socket".into())],
                restore_offer: None,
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
            containers,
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
        // Long, as a full run keeps every core busy. Only a failing test waits for all of it.
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while std::time::Instant::now() < end {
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

mod actions_tests;
mod api_security;
mod chat;
mod chat_tests;
mod comment_tests;
mod demo_tests;
mod flows;
mod folder_tests;
mod ghplus_tests;
mod idle_tests;
mod merge_tests;
mod models;
mod pagerduty_engine;
mod plan_tests;
mod restart_tests;
mod review3;
mod stopping_tests;
mod take_over_tests;
mod trash_tests;
mod undelivered_tests;
mod yolo_tests;
use chat::*;
use models::*;
