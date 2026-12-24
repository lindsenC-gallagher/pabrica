//! The GitLab merge request provider. Owned by stream S5. See `docs/specs/integrations-gitlab.md`.
//!
//! REST v4 throughout, with conditional GETs. Tracked MRs are read one by one (MR, approvals,
//! discussions, and failed jobs when the head pipeline fails). To-dos drive @mentions and review
//! requests; discovery finds MRs I review and MRs I opened. Mark-ready is the one GraphQL call,
//! because REST has no draft field.

mod rest;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use pabrica_core::{
    CheckRollup, EntityRef, EventKind, Identity, IntegrationEvent, MergeMethod, PrDetail, PrRef,
    PrSnapshot, PrState, ProviderId, RateState, RemoteHit, RemoteState, WorkItemDetail,
    WorkItemRef,
};
use regex::Regex;
use tokio::time::Instant;

use crate::diff::{
    Remark, SeenThread, claude_events_once, default_test_pattern, diff_pr, excerpt,
    my_thread_events,
};
use crate::http::{
    Auth, CachedClient, CachedRequest, HttpCache, HttpError, HttpTransport, Method,
    ReqwestTransport, TransportOptions,
};
use crate::provider::{
    ActOutcome, Provider, ProviderAction, ProviderError, SnapshotStore, Tracked, after_post,
};

pub use rest::{encode_path, pr_from_url};

const MARK_READY: &str = r#"
mutation($projectPath: ID!, $iid: String!) {
  mergeRequestSetDraft(input: { projectPath: $projectPath, iid: $iid, draft: false }) {
    errors mergeRequest { draft }
  }
}
"#;

/// Pages of 100 read per list at most: discussions and jobs past 1,000 are not read.
const MAX_PAGES: usize = 10;

#[derive(Clone, Debug)]
pub struct GitlabConfig {
    /// e.g. `gitlab:gitlab.com`.
    pub id: ProviderId,
    /// The instance root: `https://gitlab.com`, or `https://host/sub` when self-hosted.
    pub base_url: String,
    /// Extra PEM roots for a private certificate authority.
    pub tls_ca_file: Option<PathBuf>,
    /// `network.proxy`; unset means the env, then the OS settings.
    pub proxy: Option<String>,
    /// A failed job whose name matches is a test failure.
    pub test_check_pattern: Regex,
    /// Emit `ReviewRequested` for MRs that ask for your review.
    pub track_review_requests: bool,
    /// How often MRs on rows not in flight are polled.
    pub cold_interval: Duration,
    pub todos_interval: Duration,
    /// How often the reviewer and created-by-me lists run.
    pub discovery_interval: Duration,
    /// The Claude bot's username; its reply after my `@claude` comment answers it.
    pub claude_bot: String,
    /// Watch issues where I asked `@claude` for the bot's answers.
    pub track_claude_issues: bool,
}

impl GitlabConfig {
    pub fn new(id: impl Into<ProviderId>, base_url: &str) -> Self {
        let base = base_url.trim_end_matches('/');
        let base_url = if base.contains("://") {
            base.to_owned()
        } else {
            format!("https://{base}")
        };
        Self {
            id: id.into(),
            base_url,
            tls_ca_file: None,
            proxy: None,
            test_check_pattern: default_test_pattern(),
            track_review_requests: true,
            cold_interval: Duration::from_secs(5 * 60),
            todos_interval: Duration::from_secs(2 * 60),
            discovery_interval: Duration::from_secs(5 * 60),
            claude_bot: "claude".into(),
            track_claude_issues: true,
        }
    }

    pub fn api_base(&self) -> String {
        format!("{}/api/v4", self.base_url)
    }

    pub fn graphql_url(&self) -> String {
        format!("{}/api/graphql", self.base_url)
    }
}

#[derive(Default)]
struct State {
    me: Option<Identity>,
    /// Keys of thread, mention and discovery events already sent by this process.
    seen: crate::provider::SeenKeys,
    /// Events built in a round that later failed; sent with the next good round.
    pending: Vec<IntegrationEvent>,
    /// Handed over by `take_polled`.
    polled: Vec<(pabrica_core::Timestamp, pabrica_core::PrSnapshot)>,
    last_cold: Option<Instant>,
    last_todos: Option<Instant>,
    last_discovery: Option<Instant>,
    /// Issues read at least once by this process; before that, answered mentions are history.
    issues_seen: crate::provider::SeenKeys,
    /// Issues where my recent comments asked `@claude`, from the last events read.
    found_issues: Vec<String>,
}

pub struct GitlabProvider {
    cfg: GitlabConfig,
    client: CachedClient,
    snapshots: Arc<dyn SnapshotStore>,
    state: Mutex<State>,
}

/// Holds the state lock for one short, await-free step.
macro_rules! state {
    ($self:ident) => {
        $self
            .state
            .lock()
            .map_err(|_| ProviderError::Other("state lock poisoned".into()))?
    };
}

/// Everything one poll learns about one MR.
struct Observed {
    mr: rest::Mr,
    approvals: rest::Approvals,
    snap: PrSnapshot,
    discussions: Vec<rest::Discussion>,
    failed: Vec<String>,
}

impl GitlabProvider {
    pub fn new(cfg: GitlabConfig, client: CachedClient, snapshots: Arc<dyn SnapshotStore>) -> Self {
        Self {
            cfg,
            client,
            snapshots,
            state: Mutex::new(State::default()),
        }
    }

    /// The real thing: a reqwest transport (with the custom CA, if any) and `token`.
    pub fn connect(
        cfg: GitlabConfig,
        token: &str,
        cache: Arc<dyn HttpCache>,
        snapshots: Arc<dyn SnapshotStore>,
    ) -> Result<Self, ProviderError> {
        let opts = TransportOptions {
            ca_file: cfg.tls_ca_file.clone(),
            proxy: cfg.proxy.clone(),
            ..TransportOptions::default()
        };
        let transport = ReqwestTransport::new(&opts)?;
        let client = Self::client(&cfg, Arc::new(transport), token, cache);
        Ok(Self::new(cfg, client, snapshots))
    }

    /// A client with `PRIVATE-TOKEN` auth over any transport.
    pub fn client(
        cfg: &GitlabConfig,
        transport: Arc<dyn HttpTransport>,
        token: &str,
        cache: Arc<dyn HttpCache>,
    ) -> CachedClient {
        let auth = Auth::Header {
            name: "PRIVATE-TOKEN".into(),
            value: token.to_owned(),
        };
        CachedClient::new(transport, cache, auth, cfg.id.0.clone())
            .with_header("Accept", "application/json")
    }

    /// `https://host/sub/group/project/-/merge_requests/42` as a `PrRef` on this instance.
    pub fn parse_url(&self, url: &str) -> Option<PrRef> {
        pr_from_url(&self.cfg.id, &self.cfg.base_url, url)
    }

    fn api(&self, path: &str) -> String {
        format!("{}{path}", self.cfg.api_base())
    }

    fn mr_api(&self, pr: &PrRef, tail: &str) -> String {
        self.api(&format!(
            "/projects/{}/merge_requests/{}{tail}",
            encode_path(&pr.repo),
            pr.number
        ))
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, url: String) -> Result<T, ProviderError> {
        Ok(self.client.get_json(CachedRequest::new(url)).await?.value)
    }

    /// Returns events not yet sent by this process, and marks them sent.
    fn fresh(&self, evs: Vec<IntegrationEvent>) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let mut st = state!(self);
        Ok(evs
            .into_iter()
            .filter(|e| st.seen.insert(e.key.clone()))
            .collect())
    }

    /// Reads one MR with its approvals, discussions and, if the pipeline failed, failed jobs.
    async fn observe(
        &self,
        pr: &PrRef,
        prev: Option<&PrSnapshot>,
    ) -> Result<Observed, ProviderError> {
        let mr: rest::Mr = self.get(self.mr_api(pr, "")).await?;
        let approvals: rest::Approvals = self.get(self.mr_api(pr, "/approvals")).await?;
        let discussions: Vec<rest::Discussion> = self
            .client
            .get_pages(
                &self.mr_api(pr, "/discussions?per_page=100"),
                100,
                MAX_PAGES,
            )
            .await?;
        let open = discussions.iter().filter(|d| d.is_open()).count() as u32;
        let snap = mr.snapshot(pr, &approvals, open, prev);
        // Failed job names only matter when a failure is new; diff_pr ignores them otherwise.
        let new_failure = snap.state == PrState::Open
            && snap.checks == CheckRollup::Failure
            && prev.is_none_or(|p| p.checks != CheckRollup::Failure || p.head_sha != snap.head_sha);
        let failed = if new_failure {
            self.jobs(&mr, pr, true)
                .await?
                .iter()
                .filter(|j| j.is_blocking_failure())
                .map(|j| j.name.clone())
                .collect()
        } else {
            Vec::new()
        };
        Ok(Observed {
            mr,
            approvals,
            snap,
            discussions,
            failed,
        })
    }

    /// Jobs of the head pipeline; it may live in a fork, so its own project id wins.
    async fn jobs(
        &self,
        mr: &rest::Mr,
        pr: &PrRef,
        failed_only: bool,
    ) -> Result<Vec<rest::Job>, ProviderError> {
        let Some(p) = &mr.head_pipeline else {
            return Ok(Vec::new());
        };
        let project = p
            .project_id
            .map_or_else(|| encode_path(&pr.repo), |id| id.to_string());
        let scope = if failed_only {
            "scope%5B%5D=failed&"
        } else {
            ""
        };
        let url = self.api(&format!(
            "/projects/{project}/pipelines/{}/jobs?{scope}per_page=100",
            p.id
        ));
        Ok(self.client.get_pages(&url, 100, MAX_PAGES).await?)
    }

    async fn poll_mr(
        &self,
        pr: &PrRef,
        me: &Identity,
    ) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let asked = chrono::Utc::now();
        let prev = self.snapshots.get(pr);
        let mut o = match self.observe(pr, prev.as_ref()).await {
            Err(ProviderError::NotFound(_)) => {
                tracing::warn!(%pr, "MR not found or not visible");
                return Ok(Vec::new());
            }
            other => other?,
        };
        // Only someone else's MR has a review of mine worth tracking.
        let theirs =
            !me.login.is_empty() && o.mr.author.as_ref().is_some_and(|a| !me.is(&a.username));
        if theirs {
            o.snap.my_review = o.approvals.mine(me);
        }
        let mut evs = diff_pr(
            prev.as_ref(),
            &o.snap,
            &o.failed,
            &self.cfg.test_check_pattern,
        );
        self.snapshots.put(&o.snap);
        state!(self).polled.push((asked, o.snap.clone()));
        if o.snap.state == PrState::Open {
            let target = EntityRef::Pr(pr.clone());
            let threads = o
                .discussions
                .iter()
                .filter(|d| d.is_open())
                .filter_map(|d| Some((d, d.notes.first()?)))
                .filter(|(_, n)| !me.is(&n.author.username))
                .map(|(d, n)| {
                    let kind = EventKind::ReviewThread {
                        thread_id: d.id.clone(),
                        author: n.author.username.clone(),
                        is_bot: n.author.is_bot(),
                        excerpt: excerpt(&n.body),
                        url: n.url(&o.mr.web_url),
                    };
                    IntegrationEvent::new(target.clone(), kind, n.created_at)
                })
                .collect();
            evs.extend(self.fresh(threads)?);
            let remarks: Vec<Remark> = o
                .discussions
                .iter()
                .flat_map(|d| &d.notes)
                .filter(|n| !n.system)
                .map(|n| Remark {
                    id: n.id.to_string(),
                    author: n.author.username.clone(),
                    body: n.body.clone(),
                    url: n.url(&o.mr.web_url),
                    at: n.created_at,
                })
                .collect();
            evs.extend(self.claude_fresh(&target, &remarks, me, prev.is_none())?);
            if theirs {
                let threads: Vec<SeenThread> = o
                    .discussions
                    .iter()
                    .filter(|d| d.is_thread())
                    .map(|d| SeenThread {
                        id: d.id.clone(),
                        resolved: !d.is_open(),
                        outdated: false,
                        notes: (d.notes.iter().enumerate())
                            .filter(|(i, n)| !n.system && (*i == 0 || !n.author.is_bot()))
                            .map(|(_, n)| Remark {
                                id: n.id.to_string(),
                                author: n.author.username.clone(),
                                body: n.body.clone(),
                                url: n.url(&o.mr.web_url),
                                at: n.created_at,
                            })
                            .collect(),
                    })
                    .collect();
                evs.extend(self.fresh(my_thread_events(&target, &threads, me))?);
            }
        }
        Ok(evs)
    }

    /// New `@claude` events. History found on first sight is marked sent, so a later poll
    /// does not raise it either.
    fn claude_fresh(
        &self,
        target: &EntityRef,
        remarks: &[Remark],
        me: &Identity,
        first_sight: bool,
    ) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let snaps = self.snapshots.as_ref();
        let bot = &self.cfg.claude_bot;
        let (events, history) = claude_events_once(snaps, target, remarks, me, bot, first_sight);
        let mut st = state!(self);
        for k in history {
            st.seen.insert(k);
        }
        drop(st);
        self.fresh(events)
    }

    /// `https://host/sub/group/project/-/issues/5` as `(group/project, 5)` on this instance.
    fn issue_of(&self, url: &str) -> Option<(String, u64)> {
        let rest = url.strip_prefix(&self.cfg.base_url)?.strip_prefix('/')?;
        let (path, tail) = rest.split_once("/-/issues/")?;
        let iid = tail.split(['#', '?', '/']).next()?.parse().ok()?;
        Some((path.to_owned(), iid))
    }

    /// My `@claude` comments on issues and the bot's answers. Issues on the board are read
    /// every round. When `search` is set, my recent comments (the events API) find issues
    /// where I asked Claude something, and those are read too.
    async fn poll_issues(
        &self,
        tracked: &Tracked,
        me: &Identity,
        search: bool,
    ) -> Result<Vec<IntegrationEvent>, ProviderError> {
        if !self.cfg.track_claude_issues {
            return Ok(Vec::new());
        }
        let mut urls: Vec<String> = tracked
            .issues
            .iter()
            .filter(|u| self.issue_of(u).is_some())
            .cloned()
            .collect();
        if search {
            let got = self
                .client
                .get_json::<Vec<rest::Event>>(CachedRequest::new(
                    self.api("/events?action=commented&per_page=50"),
                ))
                .await?;
            if !got.from_cache {
                let mut found = Vec::new();
                for (project, iid, body) in got.value.iter().filter_map(rest::Event::issue) {
                    if !crate::diff::mentions_claude(body) {
                        continue;
                    }
                    let url = self.api(&format!("/projects/{project}/issues/{iid}"));
                    match self.get::<rest::Issue>(url).await {
                        Ok(issue) if !found.contains(&issue.web_url) => found.push(issue.web_url),
                        Ok(_) | Err(ProviderError::NotFound(_)) => {}
                        Err(e) => {
                            tracing::warn!(%project, iid, error = %e, "issue not read; skipped")
                        }
                    }
                }
                state!(self).found_issues = found;
            }
            for u in state!(self).found_issues.clone() {
                if !urls.contains(&u) {
                    urls.push(u);
                }
            }
        }
        let mut evs = Vec::new();
        for url in urls {
            let Some((path, iid)) = self.issue_of(&url) else {
                continue;
            };
            let api = self.api(&format!(
                "/projects/{}/issues/{iid}/notes?sort=asc&per_page=100",
                encode_path(&path)
            ));
            let notes: Vec<rest::Note> = match self.client.get_pages(&api, 100, MAX_PAGES).await {
                Ok(n) => n,
                // One unreadable issue never fails the round.
                Err(e) => {
                    tracing::warn!(%url, error = %e, "issue notes not read; skipped");
                    continue;
                }
            };
            let remarks: Vec<Remark> = notes
                .iter()
                .filter(|n| !n.system)
                .map(|n| Remark {
                    id: n.id.to_string(),
                    author: n.author.username.clone(),
                    body: n.body.clone(),
                    url: n.url(&url),
                    at: n.created_at,
                })
                .collect();
            let first =
                !tracked.issues.contains(&url) && state!(self).issues_seen.insert(url.clone());
            let target = EntityRef::Url(url);
            evs.extend(self.claude_fresh(&target, &remarks, me, first)?);
        }
        Ok(evs)
    }

    /// Mentions and review requests from pending to-dos.
    async fn poll_todos(&self, me: &Identity) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let got = self
            .client
            .get_json::<Vec<rest::Todo>>(CachedRequest::new(
                self.api("/todos?state=pending&per_page=100"),
            ))
            .await?;
        if got.from_cache {
            return Ok(Vec::new());
        }
        let mut evs = Vec::new();
        for t in &got.value {
            let pr = match (&t.project, &t.target) {
                (Some(p), Some(target)) if t.target_type == "MergeRequest" => {
                    target.iid.map(|number| PrRef {
                        provider: self.cfg.id.clone(),
                        repo: p.path_with_namespace.clone(),
                        number,
                    })
                }
                _ => None,
            };
            let author = t
                .author
                .as_ref()
                .map(|a| a.username.clone())
                .unwrap_or_default();
            match t.action_name.as_str() {
                "mentioned" | "directly_addressed" if !me.is(&author) => {
                    let target =
                        pr.map_or_else(|| EntityRef::Url(t.target_url.clone()), EntityRef::Pr);
                    let kind = EventKind::Mention {
                        author,
                        excerpt: excerpt(t.body.as_deref().unwrap_or_default()),
                        url: t.target_url.clone(),
                    };
                    evs.push(IntegrationEvent::new(target, kind, t.created_at));
                }
                "review_requested" if self.cfg.track_review_requests => {
                    if let Some(pr) = pr {
                        let kind = EventKind::ReviewRequested;
                        evs.push(IntegrationEvent::new(EntityRef::Pr(pr), kind, t.created_at));
                    }
                }
                _ => {}
            }
        }
        self.fresh(evs)
    }

    async fn list_mrs(&self, query: &str) -> Result<Vec<rest::Mr>, ProviderError> {
        self.get(self.api(&format!("/merge_requests?{query}")))
            .await
    }

    /// MRs asking for my review become `ReviewRequested`; my untracked MRs become `PrOpened`.
    async fn discover(
        &self,
        tracked: &Tracked,
        me: &Identity,
    ) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let mut evs = Vec::new();
        if self.cfg.track_review_requests {
            let user = encode_path(&me.login);
            let q = format!("scope=all&state=opened&reviewer_username={user}&per_page=50");
            for mr in self.list_mrs(&q).await? {
                if let Some(pr) = mr.pr(&self.cfg.id) {
                    let kind = EventKind::ReviewRequested;
                    evs.push(IntegrationEvent::new(
                        EntityRef::Pr(pr),
                        kind,
                        mr.updated_at,
                    ));
                }
            }
        }
        let known: HashSet<&PrRef> = tracked.hot_prs.iter().chain(&tracked.cold_prs).collect();
        for mr in self
            .list_mrs("scope=created_by_me&state=opened&per_page=50")
            .await?
        {
            if let Some(pr) = mr.pr(&self.cfg.id).filter(|p| !known.contains(p)) {
                let kind = EventKind::PrOpened {
                    draft: mr.draft || mr.work_in_progress,
                };
                evs.push(IntegrationEvent::new(
                    EntityRef::Pr(pr),
                    kind,
                    mr.updated_at,
                ));
            }
        }
        self.fresh(evs)
    }

    async fn round(&self, tracked: &Tracked) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let me = self.identity().await?;
        let now = Instant::now();
        let (cold_due, todos_due, discovery_due) = {
            let st = state!(self);
            let due = |last: Option<Instant>, every| last.is_none_or(|t| now >= t + every);
            (
                due(st.last_cold, self.cfg.cold_interval),
                due(st.last_todos, self.cfg.todos_interval),
                due(st.last_discovery, self.cfg.discovery_interval),
            )
        };
        let cold = tracked.cold_prs.iter().filter(|_| cold_due);
        let mut once = HashSet::new();
        let prs: Vec<&PrRef> = tracked
            .hot_prs
            .iter()
            .chain(cold)
            .filter(|p| p.provider == self.cfg.id && once.insert(*p))
            .collect();

        let mut evs = Vec::new();
        let result = async {
            for pr in prs {
                match self.poll_mr(pr, &me).await {
                    Ok(more) => evs.extend(more),
                    // These fail every MR alike, so the round stops.
                    Err(e @ (ProviderError::Auth | ProviderError::RateLimited)) => return Err(e),
                    Err(e) => tracing::warn!(%pr, error = %e, "MR poll failed; skipped"),
                }
            }
            if cold_due {
                state!(self).last_cold = Some(now);
            }
            if todos_due {
                evs.extend(self.poll_todos(&me).await?);
                state!(self).last_todos = Some(now);
            }
            if discovery_due {
                evs.extend(self.discover(tracked, &me).await?);
            }
            evs.extend(self.poll_issues(tracked, &me, discovery_due).await?);
            if discovery_due {
                state!(self).last_discovery = Some(now);
            }
            Ok::<(), ProviderError>(())
        }
        .await;
        if let Err(e) = result {
            state!(self).pending.append(&mut evs);
            return Err(e);
        }
        Ok(evs)
    }

    async fn graphql(&self, body: &serde_json::Value) -> Result<serde_json::Value, ProviderError> {
        let resp: rest::GqlResponse = self
            .client
            .send_json(Method::Post, &self.cfg.graphql_url(), Some(body))
            .await?;
        if let Some(e) = resp.errors.first() {
            return Err(ProviderError::Other(format!("GraphQL: {}", e.message)));
        }
        resp.data
            .ok_or_else(|| ProviderError::Other("GraphQL: empty response".into()))
    }
}

/// The path of a discussion under its merge request. An id with `/` or `..` could leave it.
fn discussion(id: &str) -> Result<String, ProviderError> {
    let ok = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric());
    match ok {
        true => Ok(format!("/discussions/{id}")),
        false => Err(ProviderError::Other(format!(
            "Nothing was posted: {id:?} is not a discussion id."
        ))),
    }
}

#[async_trait]
impl Provider for GitlabProvider {
    fn id(&self) -> ProviderId {
        self.cfg.id.clone()
    }

    async fn identity(&self) -> Result<Identity, ProviderError> {
        if let Some(me) = state!(self).me.clone() {
            return Ok(me);
        }
        let user: rest::User = self.get(self.api("/user")).await?;
        let me = Identity {
            provider: self.cfg.id.clone(),
            login: user.username,
            display_name: user.name,
        };
        state!(self).me = Some(me.clone());
        Ok(me)
    }

    async fn poll(&self, tracked: &Tracked) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let mut evs = std::mem::take(&mut state!(self).pending);
        match self.round(tracked).await {
            Ok(more) => {
                evs.extend(more);
                Ok(evs)
            }
            Err(e) => {
                let mut st = state!(self);
                evs.append(&mut st.pending);
                st.pending = evs;
                Err(e)
            }
        }
    }

    fn take_polled(&self) -> Vec<(pabrica_core::Timestamp, pabrica_core::PrSnapshot)> {
        let st = self.state.lock();
        st.map_or_else(|_| Vec::new(), |mut s| std::mem::take(&mut s.polled))
    }

    fn has_copy(&self, target: &EntityRef) -> bool {
        let EntityRef::Pr(pr) = target else {
            return false;
        };
        let copy = self.client.cached_json::<PrDetail>(&format!("detail {pr}"));
        copy.is_some()
    }

    async fn pr_detail(&self, pr: &PrRef, fresh: bool) -> Result<PrDetail, ProviderError> {
        let key = format!("detail {pr}");
        if !fresh && let Some(c) = self.client.cached_json::<PrDetail>(&key) {
            return Ok(PrDetail {
                from_cache: true,
                fetched_at: Some(c.fetched_at),
                ..c.value
            });
        }
        let asked = chrono::Utc::now();
        let prev = self.snapshots.get(pr);
        let o = self.observe(pr, prev.as_ref()).await?;
        let url = &o.mr.web_url;
        let (threads, notes): (Vec<_>, Vec<_>) = o.discussions.iter().partition(|d| d.is_thread());
        let jobs = self.jobs(&o.mr, pr, false).await?;
        let detail = PrDetail {
            author: o
                .mr
                .author
                .as_ref()
                .map(|a| a.username.clone())
                .unwrap_or_default(),
            body_md: rest::absolute_uploads(o.mr.description.as_deref().unwrap_or_default(), url),
            checks_cut: jobs.len() >= 100 * MAX_PAGES,
            checks: jobs.iter().map(rest::Job::check).collect(),
            threads: threads.iter().map(|d| d.view(url)).collect(),
            comments: notes
                .iter()
                .flat_map(|d| &d.notes)
                .filter(|n| !n.system)
                .map(|n| n.comment(url))
                .collect(),
            labels: o.mr.labels.clone(),
            snapshot: o.snap,
            from_cache: false,
            fetched_at: Some(asked),
            size: None,
            team_reviewers: None,
        };
        self.client.remember(&key, &detail);
        Ok(detail)
    }

    async fn work_item_detail(
        &self,
        _wi: &WorkItemRef,
        _fresh: bool,
    ) -> Result<WorkItemDetail, ProviderError> {
        Err(ProviderError::Unsupported)
    }

    async fn search(&self, query: &str) -> Result<Vec<RemoteHit>, ProviderError> {
        let q = encode_path(query);
        let mrs = self
            .list_mrs(&format!(
                "scope=all&search={q}&order_by=updated_at&per_page=20"
            ))
            .await?;
        Ok(mrs
            .into_iter()
            .filter_map(|mr| {
                let pr = mr.pr(&self.cfg.id)?;
                let state = match mr.state.as_str() {
                    "merged" => RemoteState::Merged,
                    "closed" => RemoteState::Closed,
                    _ if mr.draft || mr.work_in_progress => RemoteState::Draft,
                    _ => RemoteState::Open,
                };
                Some(RemoteHit {
                    provider: self.cfg.id.clone(),
                    subtitle: Some(format!("{}!{}", pr.repo, pr.number)),
                    target: EntityRef::Pr(pr),
                    title: mr.title,
                    state: Some(state),
                    url: mr.web_url,
                })
            })
            .collect())
    }

    /// Only the engine calls this, and only after an explicit human `Command`.
    async fn act(&self, action: ProviderAction) -> Result<ActOutcome, ProviderError> {
        match action {
            ProviderAction::MarkReady(pr) => {
                let mr: rest::Mr = self.get(self.mr_api(&pr, "")).await?;
                if !(mr.draft || mr.work_in_progress) {
                    return Ok(ActOutcome::Done);
                }
                let body = serde_json::json!({
                    "query": MARK_READY,
                    "variables": { "projectPath": pr.repo, "iid": pr.number.to_string() },
                });
                let data = self.graphql(&body).await?;
                match data["mergeRequestSetDraft"]["errors"]
                    .as_array()
                    .and_then(|e| e.first())
                {
                    Some(e) => Err(ProviderError::Other(e.as_str().unwrap_or("").to_owned())),
                    None => Ok(ActOutcome::Done),
                }
            }
            ProviderAction::Merge { pr, method, sha } => {
                let squash = match method {
                    MergeMethod::Merge => false,
                    MergeMethod::Squash => true,
                    MergeMethod::Rebase => {
                        return Err(ProviderError::Other(
                            "GitLab sets fast-forward merges per project; choose merge or squash"
                                .into(),
                        ));
                    }
                };
                let mut body = serde_json::json!({ "squash": squash });
                // Refuse to merge a commit we have not seen: GitLab answers 409 if the head moved.
                let seen = self
                    .snapshots
                    .get(&pr)
                    .map(|s| s.head_sha)
                    .filter(|s| !s.is_empty());
                if let Some(s) = sha.or(seen) {
                    body["sha"] = s.into();
                }
                let url = self.mr_api(&pr, "/merge");
                match self.client.send(Method::Put, &url, Some(&body)).await {
                    Ok(_) => Ok(ActOutcome::Done),
                    Err(HttpError::Status { status, body }) => Err(ProviderError::Other(format!(
                        "merge refused ({status}): {body}"
                    ))),
                    Err(e) => Err(e.into()),
                }
            }
            ProviderAction::ResolveThread {
                pr,
                thread_id,
                body,
            } => {
                let d = discussion(&thread_id)?;
                if !body.trim().is_empty() {
                    let note = serde_json::json!({ "body": body });
                    let url = self.mr_api(&pr, &format!("{d}/notes"));
                    let sent = self.client.send(Method::Post, &url, Some(&note)).await;
                    sent.map_err(after_post)?;
                }
                let url = self.mr_api(&pr, &format!("{d}?resolved=true"));
                let resolved = self.client.send(Method::Put, &url, None).await;
                resolved.map_err(|e| match body.trim() {
                    "" => e.into(),
                    _ => ProviderError::MaybePosted(e.to_string()),
                })?;
                Ok(ActOutcome::Done)
            }
            ProviderAction::Reply {
                pr,
                thread_id,
                body,
            } => {
                let path = match thread_id {
                    Some(t) => format!("{}/notes", discussion(&t)?),
                    None => "/notes".into(),
                };
                let note = serde_json::json!({ "body": body });
                let url = self.mr_api(&pr, &path);
                let sent = self.client.send(Method::Post, &url, Some(&note)).await;
                sent.map_err(after_post)?;
                Ok(ActOutcome::Done)
            }
            ProviderAction::Comment { .. } => Err(ProviderError::Other(
                "pabrica cannot comment on a line on GitLab yet. Ask for a plain comment".into(),
            )),
            ProviderAction::UpdateDescription { pr, body } => {
                let url = self.mr_api(&pr, "");
                let body = serde_json::json!({ "description": body });
                self.client.send(Method::Put, &url, Some(&body)).await?;
                Ok(ActOutcome::Done)
            }
        }
    }

    fn make_all_due(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.last_cold = None;
            st.last_discovery = None;
        }
    }

    fn rate(&self) -> RateState {
        self.client.rate()
    }

    /// Project uploads are read through the API route, which accepts the token.
    async fn fetch_image(&self, url: &str) -> Result<crate::http::FetchedImage, ProviderError> {
        let hosts = crate::http::ImageHosts::roots(&[&self.cfg.base_url])
            .routes(crate::http::ImageRoutes::GitLab);
        let target = rest::upload_api_url(&self.cfg.base_url, url);
        Ok(self
            .client
            .get_image(target.as_deref().unwrap_or(url), &hosts)
            .await?)
    }

    /// GitLab requires the pipeline as a whole, and only a job without `allow_failure` fails it.
    async fn required_checks(&self, pr: &PrRef) -> Result<HashMap<String, bool>, ProviderError> {
        let mr: rest::Mr = self.get(self.mr_api(pr, "")).await?;
        let pipeline = match mr.detailed_merge_status.as_deref() {
            Some("ci_must_pass" | "ci_still_running" | "security_policy_pipeline_check") => {
                Some(true)
            }
            Some("mergeable") => Some(false),
            // It names one reason only, so another one can hide the pipeline.
            _ => None,
        };
        let mut out = HashMap::new();
        for job in self.jobs(&mr, pr, false).await? {
            let required = if job.allow_failure {
                Some(false)
            } else {
                pipeline
            };
            if let Some(required) = required {
                *out.entry(job.name).or_default() |= required;
            }
        }
        Ok(out)
    }

    async fn refresh_pr(&self, pr: &PrRef) -> Result<Vec<IntegrationEvent>, ProviderError> {
        if pr.provider != self.cfg.id {
            return Err(ProviderError::Unsupported);
        }
        let me = self.identity().await?;
        self.poll_mr(pr, &me).await
    }
}
