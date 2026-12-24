//! The Azure DevOps work item provider. Owned by stream S4. See `docs/specs/integrations-ado.md`.
//!
//! Works against Azure DevOps Server (on-prem TFS) and dev.azure.com, which share the REST
//! shape. Read-only: work items only, no pull requests (D21). Tracked items are fetched in
//! batches of 200 with relations; a raised `rev` becomes `WorkItemChanged`, and comments are
//! read only when the comment count moved, to find @mentions of you.

#[cfg(test)]
mod tests;
mod wire;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use pabrica_core::{
    Comment, EntityRef, EventKind, Identity, IntegrationEvent, PrDetail, PrRef, ProviderId,
    RateState, RemoteHit, RemoteState, WorkItemDetail, WorkItemDraft, WorkItemRef,
    WorkItemSnapshot,
};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use crate::http::{
    Auth, CachedClient, CachedRequest, HttpCache, HttpError, HttpTransport, Method,
    ReqwestTransport, TransportOptions,
};
use crate::provider::{
    ActOutcome, Provider, ProviderAction, ProviderError, Tracked, WorkItemFields,
};

use wire::{
    AdoComment, CommentList, ConnectionData, ItemList, Person, WiqlResult, WorkItem, person,
};
pub use wire::{WorkItemLink, ab_refs, html_to_markdown, parse_work_item_id};

/// Open items: excludes the closed states of the Agile, Scrum, CMMI and Basic processes.
const OPEN: &str = "[System.State] NOT IN ('Closed', 'Done', 'Removed')";
/// ADO caps a batch GET at 200 ids.
const MAX_BATCH: usize = 200;
const SEARCH_TTL: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Debug)]
pub struct AdoConfig {
    /// e.g. `ado:work`.
    pub id: ProviderId,
    /// The collection URL: `https://tfs.example.com/tfs/DefaultCollection` or
    /// `https://dev.azure.com/acme`.
    pub base_url: String,
    pub project: String,
    /// `7.0` by default; older servers need `6.0` or `5.1`.
    pub api_version: String,
    /// Extra PEM roots for a private certificate authority.
    pub tls_ca_file: Option<PathBuf>,
    /// `network.proxy`; unset means the env, then the OS settings.
    pub proxy: Option<String>,
    /// How often the assigned / followed / mentioned queries run.
    pub discovery_interval: Duration,
    pub batch_size: usize,
}

impl AdoConfig {
    pub fn new(id: impl Into<ProviderId>, base_url: &str, project: &str) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.trim_end_matches('/').to_owned(),
            project: project.to_owned(),
            api_version: "7.0".into(),
            tls_ca_file: None,
            proxy: None,
            discovery_interval: Duration::from_secs(10 * 60),
            batch_size: MAX_BATCH,
        }
    }

    pub fn from_account(a: &pabrica_config::AdoAccount) -> Self {
        Self {
            api_version: a.api_version.clone(),
            tls_ca_file: a.tls_ca_file.clone(),
            ..Self::new(a.id.as_str(), &a.base_url, &a.project)
        }
    }
}

/// What the poller last saw of one work item, kept so the next poll can be diffed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeenItem {
    pub snapshot: WorkItemSnapshot,
    /// Field reference name to flattened value; see `changed_fields`.
    pub fields: BTreeMap<String, String>,
}

/// Last seen state per work item. The store (S1) can back it so restarts diff correctly.
pub trait WorkItemStore: Send + Sync {
    fn get(&self, wi: &WorkItemRef) -> Option<SeenItem>;
    fn put(&self, item: &SeenItem);
}

#[derive(Default)]
pub struct MemoryWorkItems {
    map: Mutex<HashMap<WorkItemRef, SeenItem>>,
}

impl WorkItemStore for MemoryWorkItems {
    fn get(&self, wi: &WorkItemRef) -> Option<SeenItem> {
        self.map.lock().ok()?.get(wi).cloned()
    }

    fn put(&self, item: &SeenItem) {
        if let Ok(mut m) = self.map.lock() {
            m.insert(item.snapshot.wi.clone(), item.clone());
        }
    }
}

/// The native detail pane's data: the core detail plus what only ADO has.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdoWorkItem {
    pub detail: WorkItemDetail,
    #[serde(default)]
    pub area: Option<String>,
    #[serde(default)]
    pub links: Vec<WorkItemLink>,
}

#[derive(Clone)]
struct Me {
    identity: Identity,
    /// The identity GUID, as used in mention anchors and `createdBy.id`.
    id: String,
}

impl Me {
    fn is(&self, p: &wire::Person) -> bool {
        p.id.as_deref()
            .is_some_and(|i| i.eq_ignore_ascii_case(&self.id))
            || p.unique.as_deref().is_some_and(|u| self.identity.is(u))
            || self.identity.is(&p.display)
    }
}

#[derive(Default)]
struct State {
    me: Option<Me>,
    /// Event keys already sent by this process.
    seen: HashSet<String>,
    /// Events built in a round that later failed; sent with the next good round.
    pending: Vec<IntegrationEvent>,
    /// Assigned to me or followed, open.
    watch: Vec<u64>,
    /// Mentioned me in the last 30 days.
    mentioned: Vec<u64>,
    last_discovery: Option<Instant>,
    /// The server rejected `@Follows` / `@RecentMentions` (older than ADO Server 2019).
    no_macros: bool,
    /// The server has no work item search (the Search extension is not installed).
    no_search: bool,
    search: HashMap<String, (Instant, Vec<RemoteHit>)>,
}

pub struct AdoProvider {
    cfg: AdoConfig,
    client: CachedClient,
    store: Arc<dyn WorkItemStore>,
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

impl AdoProvider {
    /// The one write, after the operations in `ops`. The comment goes in as `System.History`,
    /// which every server version takes in the same PATCH.
    async fn patch(
        &self,
        wi: &WorkItemRef,
        mut ops: Vec<serde_json::Value>,
        draft: &WorkItemDraft,
    ) -> Result<(), ProviderError> {
        let fields = draft.fields.iter();
        ops.extend(fields.map(
            |(f, v)| serde_json::json!({ "op": "add", "path": format!("/fields/{f}"), "value": v }),
        ));
        if let Some(c) = draft.comment.as_ref().filter(|c| !c.trim().is_empty()) {
            ops.push(
                serde_json::json!({ "op": "add", "path": "/fields/System.History", "value": c }),
            );
        }
        let url = format!(
            "{}/_apis/wit/workitems/{}?api-version={}",
            self.cfg.base_url, wi.id, self.cfg.api_version
        );
        let body = serde_json::Value::Array(ops);
        self.client
            .send_as(
                Method::Patch,
                &url,
                Some(&body),
                "application/json-patch+json",
            )
            .await?;
        Ok(())
    }

    pub fn new(cfg: AdoConfig, client: CachedClient, store: Arc<dyn WorkItemStore>) -> Self {
        Self {
            cfg,
            client,
            store,
            state: Mutex::new(State::default()),
        }
    }

    /// The real thing: a reqwest transport honouring `tls_ca_file`, with the PAT `token`.
    pub fn connect(
        cfg: AdoConfig,
        token: &str,
        cache: Arc<dyn HttpCache>,
        store: Arc<dyn WorkItemStore>,
    ) -> Result<Self, ProviderError> {
        let opts = TransportOptions {
            ca_file: cfg.tls_ca_file.clone(),
            proxy: cfg.proxy.clone(),
            ..TransportOptions::default()
        };
        let transport = ReqwestTransport::new(&opts)?;
        let client = Self::client(&cfg, Arc::new(transport), token, cache);
        Ok(Self::new(cfg, client, store))
    }

    /// A client with PAT basic auth and at most two requests in flight, over any transport.
    pub fn client(
        cfg: &AdoConfig,
        transport: Arc<dyn HttpTransport>,
        token: &str,
        cache: Arc<dyn HttpCache>,
    ) -> CachedClient {
        CachedClient::new(
            transport,
            cache,
            Auth::Basic {
                user: String::new(),
                password: token.to_owned(),
            },
            cfg.id.0.clone(),
        )
        .with_header("Accept", "application/json")
        // A bad PAT then gets 401, not a 203 sign-in page.
        .with_header("X-TFS-FedAuthRedirect", "Suppress")
        .with_max_concurrent(2)
    }

    fn project_url(&self, project: &str) -> String {
        format!("{}/{}", self.cfg.base_url, path_segment(project))
    }

    /// The browser URL of a work item.
    pub fn web_url(&self, wi: &WorkItemRef) -> String {
        format!(
            "{}/_workitems/edit/{}",
            self.project_url(&wi.project),
            wi.id
        )
    }

    fn item_url(&self, id: u64) -> String {
        format!(
            "{}/_apis/wit/workitems/{id}?$expand=relations&api-version={}",
            self.cfg.base_url, self.cfg.api_version
        )
    }

    fn comments_url(&self, wi: &WorkItemRef) -> String {
        format!(
            "{}/_apis/wit/workItems/{}/comments?api-version={}-preview.{}",
            self.project_url(&wi.project),
            wi.id,
            self.cfg.api_version,
            comments_preview(&self.cfg.api_version)
        )
    }

    async fn me(&self) -> Result<Me, ProviderError> {
        if let Some(me) = state!(self).me.clone() {
            return Ok(me);
        }
        let url = format!("{}/_apis/connectionData", self.cfg.base_url);
        let data: ConnectionData = self.client.get_json(CachedRequest::new(url)).await?.value;
        let user = data.authenticated_user;
        let me = Me {
            identity: Identity {
                provider: self.cfg.id.clone(),
                login: user.account().unwrap_or_else(|| user.id.clone()),
                display_name: user.provider_display_name.clone(),
            },
            id: user.id,
        };
        state!(self).me = Some(me.clone());
        Ok(me)
    }

    /// Ids matching a WIQL condition in the configured project, newest change first.
    async fn wiql(&self, condition: &str, top: u32) -> Result<Vec<u64>, HttpError> {
        let url = format!(
            "{}/_apis/wit/wiql?$top={top}&api-version={}",
            self.project_url(&self.cfg.project),
            self.cfg.api_version
        );
        let query = format!(
            "SELECT [System.Id] FROM WorkItems WHERE [System.TeamProject] = @project \
             AND {condition} ORDER BY [System.ChangedDate] DESC"
        );
        let body = serde_json::json!({ "query": query });
        let res: WiqlResult = self
            .client
            .send_json(Method::Post, &url, Some(&body))
            .await?;
        Ok(res.work_items.into_iter().map(|w| w.id).collect())
    }

    /// The work item search URL: `almsearch.dev.azure.com` in the cloud, the collection on a server.
    fn search_url(&self) -> String {
        let base = match self.cfg.base_url.split_once("://dev.azure.com/") {
            Some((scheme, org)) => format!("{scheme}://almsearch.dev.azure.com/{org}"),
            None => self.cfg.base_url.clone(),
        };
        let version = match self.cfg.api_version.split('.').next() {
            Some(major) if major.parse::<u32>().is_ok_and(|m| m >= 7) => {
                self.cfg.api_version.clone()
            }
            _ => format!("{}-preview.1", self.cfg.api_version),
        };
        format!(
            "{base}/{}/_apis/search/workitemsearchresults?api-version={version}",
            path_segment(&self.cfg.project)
        )
    }

    /// Ids from the work item search, best match first. `None` when the server cannot search
    /// (no extension, or the index is not ready), so the caller falls back to WIQL.
    async fn search_ids(&self, text: &str) -> Result<Option<Vec<u64>>, ProviderError> {
        if state!(self).no_search {
            return Ok(None);
        }
        let body = serde_json::json!({
            "searchText": text,
            "$skip": 0,
            "$top": 20,
            "filters": { "System.TeamProject": [self.cfg.project] },
            "includeFacets": false,
        });
        let url = self.search_url();
        match self
            .client
            .send_json::<wire::SearchResults>(Method::Post, &url, Some(&body))
            .await
        {
            Ok(r) if r.info_code == 0 || !r.results.is_empty() => {
                Ok(Some(r.results.iter().filter_map(|r| r.id()).collect()))
            }
            Ok(r) => {
                tracing::debug!(info = r.info_code, "work item search not ready; using WIQL");
                Ok(None)
            }
            Err(e @ (HttpError::Auth | HttpError::RateLimited { .. })) => Err(e.into()),
            Err(e) => {
                tracing::info!(error = %e, "no work item search; using WIQL title search");
                state!(self).no_search = true;
                Ok(None)
            }
        }
    }

    /// Fetches items with relations, in the order asked. Missing or hidden ids are skipped.
    async fn fetch(&self, ids: &[u64]) -> Result<Vec<WorkItem>, ProviderError> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(self.cfg.batch_size.clamp(1, MAX_BATCH)) {
            let list = chunk
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let url = format!(
                "{}/_apis/wit/workitems?ids={list}&$expand=relations&errorPolicy=omit&api-version={}",
                self.cfg.base_url, self.cfg.api_version
            );
            let got: ItemList = self.client.get_json(CachedRequest::new(url)).await?.value;
            out.extend(got.value.into_iter().flatten());
        }
        Ok(out)
    }

    fn work_ref(&self, item: &WorkItem) -> WorkItemRef {
        WorkItemRef {
            provider: self.cfg.id.clone(),
            project: item
                .str("System.TeamProject")
                .unwrap_or(&self.cfg.project)
                .to_owned(),
            id: item.id,
        }
    }

    fn snapshot(&self, wi: WorkItemRef, item: &WorkItem) -> WorkItemSnapshot {
        let text = |f: &str| item.str(f).map(str::to_owned);
        WorkItemSnapshot {
            url: self.web_url(&wi),
            wi,
            rev: item.rev,
            title: text("System.Title").unwrap_or_default(),
            kind: text("System.WorkItemType").unwrap_or_default(),
            state: text("System.State").unwrap_or_default(),
            assigned_to: item
                .fields
                .get("System.AssignedTo")
                .and_then(wire::person)
                .map(|p| p.display),
            iteration: text("System.IterationPath"),
            updated_at: item.changed_at().unwrap_or_else(Utc::now),
            parent: None,
        }
    }

    /// Title and type of each item's parent, in one batch. Best effort: a failure gives none.
    async fn parents(&self, items: &[WorkItem]) -> HashMap<u64, (String, String)> {
        let info = |i: &WorkItem| {
            let text = |f: &str| i.str(f).unwrap_or_default().to_owned();
            (i.id, (text("System.Title"), text("System.WorkItemType")))
        };
        let mut out: HashMap<u64, (String, String)> = items.iter().map(info).collect();
        let mut want: Vec<u64> = items
            .iter()
            .filter_map(parent_id)
            .filter(|p| !out.contains_key(p))
            .collect();
        want.sort_unstable();
        want.dedup();
        if !want.is_empty()
            && let Ok(found) = self.fetch(&want).await
        {
            out.extend(found.iter().map(info));
        }
        out
    }

    /// `item`'s parent, when its title is known.
    fn parent_of(
        &self,
        wi: &WorkItemRef,
        item: &WorkItem,
        parents: &HashMap<u64, (String, String)>,
    ) -> Option<pabrica_core::WorkItemParent> {
        let id = parent_id(item)?;
        let (title, kind) = parents.get(&id)?.clone();
        let pwi = WorkItemRef {
            provider: self.cfg.id.clone(),
            project: wi.project.clone(),
            id,
        };
        Some(pabrica_core::WorkItemParent {
            url: self.web_url(&pwi),
            wi: pwi,
            title,
            kind,
        })
    }

    /// Discussion comments, oldest first. A server without the comments API gives none.
    async fn comments(&self, wi: &WorkItemRef) -> Result<Vec<AdoComment>, ProviderError> {
        let req = CachedRequest::new(self.comments_url(wi));
        match self.client.get_json::<CommentList>(req).await {
            Ok(c) => {
                let mut list: Vec<AdoComment> = c
                    .value
                    .comments
                    .into_iter()
                    .filter(|c| !c.is_deleted)
                    .collect();
                list.sort_by_key(|c| c.created_date);
                Ok(list)
            }
            Err(e @ (HttpError::Auth | HttpError::RateLimited { .. })) => Err(e.into()),
            Err(e) => {
                tracing::debug!(%wi, error = %e, "work item comments unavailable");
                Ok(Vec::new())
            }
        }
    }

    /// Mentions of me by others, and my own `@claude` comments with pabrica's answers (`ClaudeMention`
    /// and `ClaudeAnswered`, as on GitHub). On first sight, answered asks are history; asks over a week old are left.
    async fn mentions(
        &self,
        wi: &WorkItemRef,
        me: &Me,
        first_sight: bool,
    ) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let display = me.identity.display_name.as_deref().unwrap_or_default();
        let names = [display, me.identity.login.as_str()];
        let web = self.web_url(wi);
        let comments = self.comments(wi).await?;
        let remarks: Vec<crate::diff::Remark> = comments
            .iter()
            .filter_map(|c| {
                let person = wire::person(&c.created_by).unwrap_or_default();
                let text = c.text.as_deref()?;
                // Answered inside the comment: nothing to ask, and no answer to another comment.
                if wire::request_part(text) != text {
                    return None;
                }
                let author = match me.is(&person) {
                    true => me.identity.login.clone(),
                    false => person.display,
                };
                Some(crate::diff::Remark {
                    id: c.id.to_string(),
                    author,
                    body: html_to_markdown(&wire::without_person_mentions(text)),
                    url: format!("{web}#comment-{}", c.id),
                    at: c.created_date,
                })
            })
            .collect();
        let target = EntityRef::WorkItem(wi.clone());
        let week_ago = Utc::now() - chrono::Duration::days(7);
        let asks = crate::diff::claude_events(&target, &remarks, &me.identity, "", first_sight)
            .into_iter()
            .filter(|e| !matches!(e.kind, EventKind::ClaudeMention { .. }) || e.at > week_ago);
        Ok(asks
            .chain(comments.into_iter().filter_map(|c| {
                let html = c.text.as_deref()?;
                let author = wire::person(&c.created_by).unwrap_or_default();
                if me.is(&author) || !wire::mentions(html, Some(&me.id), &names) {
                    return None;
                }
                let kind = EventKind::Mention {
                    author: author.display,
                    excerpt: excerpt(&html_to_markdown(html)),
                    url: format!("{web}#comment-{}", c.id),
                };
                Some(IntegrationEvent::new(
                    EntityRef::WorkItem(wi.clone()),
                    kind,
                    c.created_date,
                ))
            }))
            .collect())
    }

    /// Refreshes the assigned / followed and recently-mentioned id lists.
    async fn discover(&self) -> Result<(), ProviderError> {
        let assigned = format!("[System.AssignedTo] = @Me AND {OPEN}");
        let with_macros = async {
            if state!(self).no_macros {
                return Ok(None);
            }
            let watch = format!("([System.AssignedTo] = @Me OR [System.Id] IN (@Follows)) AND {OPEN}");
            let found = async {
                let watch = self.wiql(&watch, MAX_BATCH as u32).await?;
                let mentioned = self.wiql("[System.Id] IN (@RecentMentions)", 50).await?;
                Ok::<_, HttpError>((watch, mentioned))
            }
            .await;
            match found {
                Ok(lists) => Ok(Some(lists)),
                Err(HttpError::Status { status: 400, body }) => {
                    tracing::info!(%body, "server lacks @Follows/@RecentMentions; using assigned only");
                    state!(self).no_macros = true;
                    Ok(None)
                }
                Err(e) => Err(ProviderError::from(e)),
            }
        }
        .await?;
        let (watch, mentioned) = match with_macros {
            Some(lists) => lists,
            None => (self.wiql(&assigned, MAX_BATCH as u32).await?, Vec::new()),
        };
        let mut st = state!(self);
        st.watch = watch;
        st.mentioned = mentioned;
        Ok(())
    }

    async fn round(&self, tracked: &Tracked) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let me = self.me().await?;
        let now = Instant::now();
        let due = state!(self)
            .last_discovery
            .is_none_or(|t| now >= t + self.cfg.discovery_interval);
        if due {
            self.discover().await?;
            state!(self).last_discovery = Some(now);
        }
        let (watch, mentioned) = {
            let st = state!(self);
            (st.watch.clone(), st.mentioned.clone())
        };
        let mine: HashMap<u64, &WorkItemRef> = tracked
            .work_items
            .iter()
            .filter(|w| w.provider == self.cfg.id)
            .map(|w| (w.id, w))
            .collect();
        let mut once = HashSet::new();
        let ids: Vec<u64> = tracked
            .work_items
            .iter()
            .filter(|w| w.provider == self.cfg.id)
            .map(|w| w.id)
            .chain(watch.iter().copied())
            .chain(mentioned.iter().copied())
            .filter(|id| once.insert(*id))
            .collect();

        let mut evs = Vec::new();
        let result = async {
            let items = self.fetch(&ids).await?;
            let parents = self.parents(&items).await;
            for item in items {
                let wi = mine
                    .get(&item.id)
                    .map(|w| (*w).clone())
                    .unwrap_or_else(|| self.work_ref(&item));
                let fields = item.watched_fields();
                let mut snapshot = self.snapshot(wi.clone(), &item);
                snapshot.parent = self.parent_of(&wi, &item, &parents);
                let wants_changes = mine.contains_key(&item.id) || watch.contains(&item.id);
                let check_comments = match self.store.get(&wi) {
                    Some(prev) if item.rev > prev.snapshot.rev => {
                        let changed = wire::changed_fields(&prev.fields, &fields);
                        let comments_moved = item.comment_count().is_none()
                            || changed.iter().any(|f| f == "System.CommentCount");
                        if wants_changes {
                            let kind = EventKind::WorkItemChanged {
                                rev: item.rev,
                                fields: changed,
                            };
                            let at = snapshot.updated_at;
                            evs.extend(self.fresh(vec![IntegrationEvent::new(
                                EntityRef::WorkItem(wi.clone()),
                                kind,
                                at,
                            )])?);
                        }
                        comments_moved
                    }
                    Some(_) => false,
                    None => mentioned.contains(&item.id),
                };
                if check_comments {
                    let first = self.store.get(&wi).is_none();
                    let found = self.mentions(&wi, &me, first).await?;
                    evs.extend(self.fresh(found)?);
                }
                // Stored last, so a failed comment read is retried next round.
                self.store.put(&SeenItem { snapshot, fields });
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

    /// Returns events not yet sent by this process, and marks them sent.
    fn fresh(&self, evs: Vec<IntegrationEvent>) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let mut st = state!(self);
        Ok(evs
            .into_iter()
            .filter(|e| st.seen.insert(e.key.clone()))
            .collect())
    }

    /// The last snapshot the poller saw, for the board chip.
    pub fn last_snapshot(&self, wi: &WorkItemRef) -> Option<WorkItemSnapshot> {
        self.store.get(wi).map(|s| s.snapshot)
    }

    /// Open work items assigned to me, newest change first, for the New row import list.
    pub async fn assigned_to_me(&self) -> Result<Vec<WorkItemSnapshot>, ProviderError> {
        let ids = self
            .wiql(
                &format!("[System.AssignedTo] = @Me AND {OPEN}"),
                MAX_BATCH as u32,
            )
            .await?;
        Ok(self
            .fetch(&ids)
            .await?
            .iter()
            .map(|i| self.snapshot(self.work_ref(i), i))
            .collect())
    }

    /// Everything the detail pane shows. Without `fresh`, a cached copy is served first.
    pub async fn work_item(
        &self,
        wi: &WorkItemRef,
        fresh: bool,
    ) -> Result<AdoWorkItem, ProviderError> {
        let key = format!("detail {wi}");
        if !fresh && let Some(c) = self.client.cached_json::<AdoWorkItem>(&key) {
            let mut v = c.value;
            v.detail.from_cache = true;
            v.detail.fetched_at = Some(c.fetched_at);
            return Ok(v);
        }
        let item: WorkItem = self
            .client
            .get_json(CachedRequest::new(self.item_url(wi.id)))
            .await?
            .value;
        let comments = self.comments(wi).await?;
        let web = self.web_url(wi);
        let md = |f: &str| item.str(f).map(html_to_markdown).unwrap_or_default();
        let links: Vec<WorkItemLink> = item
            .relations
            .iter()
            .map(|r| wire::link(r, &wi.project, &self.cfg.id))
            .collect();
        let related = |rel: &str| -> Vec<WorkItemRef> {
            item.relations
                .iter()
                .filter(|r| r.rel == rel)
                .filter_map(|r| wire::related_id(&r.url))
                .map(|id| WorkItemRef {
                    provider: self.cfg.id.clone(),
                    project: wi.project.clone(),
                    id,
                })
                .collect()
        };
        let detail = WorkItemDetail {
            snapshot: self.snapshot(wi.clone(), &item),
            description_md: md("System.Description"),
            repro_md: md("Microsoft.VSTS.TCM.ReproSteps"),
            system_info_md: md("Microsoft.VSTS.TCM.SystemInfo"),
            reason: item.str("System.Reason").map(str::to_owned),
            details: wire::details(&item.fields),
            acceptance_md: md("Microsoft.VSTS.Common.AcceptanceCriteria"),
            comments: comments
                .into_iter()
                .map(|c| Comment {
                    id: c.id.to_string(),
                    author: wire::person(&c.created_by)
                        .map(|p| p.display)
                        .unwrap_or_default(),
                    is_bot: false,
                    body_md: c.text.as_deref().map(html_to_markdown).unwrap_or_default(),
                    created_at: c.created_date,
                    url: Some(format!("{web}#comment-{}", c.id)),
                })
                .collect(),
            parent: related("System.LinkTypes.Hierarchy-Reverse")
                .into_iter()
                .next(),
            children: related("System.LinkTypes.Hierarchy-Forward"),
            from_cache: false,
            fetched_at: Some(chrono::Utc::now()),
            area: item.str("System.AreaPath").map(str::to_owned),
            links: links.clone(),
        };
        let out = AdoWorkItem {
            area: detail.area.clone(),
            detail,
            links,
        };
        self.client.remember(&key, &out);
        Ok(out)
    }
}

#[async_trait]
impl Provider for AdoProvider {
    fn id(&self) -> ProviderId {
        self.cfg.id.clone()
    }

    async fn identity(&self) -> Result<Identity, ProviderError> {
        Ok(self.me().await?.identity)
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

    /// ADO pull requests are out of scope in v1 (D21).
    async fn pr_detail(&self, _pr: &PrRef, _fresh: bool) -> Result<PrDetail, ProviderError> {
        Err(ProviderError::Unsupported)
    }

    fn has_copy(&self, target: &EntityRef) -> bool {
        let EntityRef::WorkItem(wi) = target else {
            return false;
        };
        let copy = self
            .client
            .cached_json::<AdoWorkItem>(&format!("detail {wi}"));
        copy.is_some()
    }

    async fn work_item_detail(
        &self,
        wi: &WorkItemRef,
        fresh: bool,
    ) -> Result<WorkItemDetail, ProviderError> {
        Ok(self.work_item(wi, fresh).await?.detail)
    }

    /// An id, `AB#id` or work item URL finds that item; other text matches titles.
    async fn search(&self, query: &str) -> Result<Vec<RemoteHit>, ProviderError> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        if let Some((at, hits)) = state!(self).search.get(q)
            && at.elapsed() < SEARCH_TTL
        {
            return Ok(hits.clone());
        }
        let ids = match parse_work_item_id(q) {
            Some(id) => vec![id],
            None => match self.search_ids(q).await? {
                Some(ids) => ids,
                None => {
                    let cond = format!("[System.Title] CONTAINS '{}'", wire::wiql_str(q));
                    self.wiql(&cond, 20).await?
                }
            },
        };
        let hits: Vec<RemoteHit> = self
            .fetch(&ids)
            .await?
            .iter()
            .map(|item| {
                let s = self.snapshot(self.work_ref(item), item);
                let state = if wire::is_closed_state(&s.state) {
                    RemoteState::Closed
                } else {
                    RemoteState::Open
                };
                RemoteHit {
                    provider: self.cfg.id.clone(),
                    title: format!("{} {}", s.wi.id, s.title),
                    subtitle: Some(format!("{} · {}", s.kind, s.state)),
                    state: Some(state),
                    url: s.url,
                    target: EntityRef::WorkItem(s.wi),
                }
            })
            .collect();
        state!(self)
            .search
            .insert(q.to_owned(), (Instant::now(), hits.clone()));
        Ok(hits)
    }

    /// No PR actions: ADO pull requests are out of scope (D21).
    async fn act(&self, _action: ProviderAction) -> Result<ActOutcome, ProviderError> {
        Err(ProviderError::Unsupported)
    }

    async fn work_item_fields(&self, wi: &WorkItemRef) -> Result<WorkItemFields, ProviderError> {
        let req = CachedRequest::new(self.item_url(wi.id));
        let item: WorkItem = self.client.get_json(req).await?.value;
        let text = |v: &serde_json::Value| match v {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Object(_) => match person(v) {
                Some(Person {
                    display,
                    unique: Some(u),
                    ..
                }) => format!("{display} <{u}>"),
                Some(p) => p.display,
                None => v.to_string(),
            },
            other => other.to_string(),
        };
        let fields = item.fields.iter().map(|(k, v)| (k.clone(), text(v)));
        Ok(WorkItemFields {
            rev: item.rev,
            fields: fields.filter(|(_, v)| !v.is_empty()).collect(),
        })
    }

    async fn change_work_item(
        &self,
        wi: &WorkItemRef,
        rev: u32,
        draft: &WorkItemDraft,
    ) -> Result<(), ProviderError> {
        let test = serde_json::json!({ "op": "test", "path": "/rev", "value": rev });
        self.patch(wi, vec![test], draft).await
    }

    async fn update_work_item(
        &self,
        wi: &WorkItemRef,
        draft: &WorkItemDraft,
    ) -> Result<(), ProviderError> {
        self.patch(wi, Vec::new(), draft).await
    }

    async fn answer_in_comment(
        &self,
        wi: &WorkItemRef,
        comment_id: &str,
        html: &str,
    ) -> Result<(), ProviderError> {
        // Older servers have no call that edits a comment.
        if comments_preview(&self.cfg.api_version) < 3 {
            return Err(ProviderError::Unsupported);
        }
        let me = self.me().await?;
        let all = self.comments(wi).await?;
        let found = all.iter().find(|c| c.id.to_string() == comment_id);
        let Some((c, text)) = found.and_then(|c| Some((c, c.text.as_deref()?))) else {
            let e = "your @claude comment is not on the work item any more";
            return Err(ProviderError::Other(e.into()));
        };
        let mine = me.is(&wire::person(&c.created_by).unwrap_or_default());
        let ask = html_to_markdown(&wire::without_person_mentions(wire::request_part(text)));
        if !mine || !crate::diff::mentions_claude(&ask) {
            let e = "an answer only goes into your own @claude comment";
            return Err(ProviderError::Other(e.into()));
        }
        let url =
            (self.comments_url(wi)).replacen("/comments?", &format!("/comments/{}?", c.id), 1);
        let body = serde_json::json!({ "text": wire::with_answer(text, html) });
        self.client.send(Method::Patch, &url, Some(&body)).await?;
        Ok(())
    }

    async fn my_item_facts(
        &self,
        pr_items: &[u64],
    ) -> Result<pabrica_core::ghplus::MineFacts, ProviderError> {
        let me = self.me().await?;
        let cond = "[System.WorkItemType] = 'Feature Backlog' AND [System.AssignedTo] = @Me \
                    AND [System.State] NOT IN ('Closed', 'Removed')";
        let fb_ids = self.wiql(cond, MAX_BATCH as u32).await?;
        let backlogs: Vec<_> = self.fetch(&fb_ids).await?.iter().map(facts).collect();
        let mut kid_ids: Vec<u64> = backlogs.iter().flat_map(|b| b.children.clone()).collect();
        kid_ids.sort_unstable();
        kid_ids.dedup();
        Ok(pabrica_core::ghplus::MineFacts {
            me_id: me.id,
            pr_items: self.fetch(pr_items).await?.iter().map(facts).collect(),
            kids: self.fetch(&kid_ids).await?.iter().map(facts).collect(),
            backlogs,
        })
    }

    fn make_all_due(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.last_discovery = None;
        }
    }

    fn rate(&self) -> RateState {
        self.client.rate()
    }

    /// Attachments (`_apis/wit/attachments/...`) need the PAT; only the collection's host gets it.
    async fn fetch_image(&self, url: &str) -> Result<crate::http::FetchedImage, ProviderError> {
        let hosts = crate::http::ImageHosts::roots(&[&self.cfg.base_url])
            .routes(crate::http::ImageRoutes::Ado);
        Ok(self.client.get_image(url, &hosts).await?)
    }
}

/// The comments API went from `preview.2` (revision-keyed, up to 5.0) to `preview.3` in 5.1.
fn comments_preview(api_version: &str) -> u8 {
    let mut parts = api_version
        .split('.')
        .map(|p| p.parse::<u32>().unwrap_or(0));
    match (parts.next().unwrap_or(0), parts.next().unwrap_or(0)) {
        (major, _) if major < 5 => 2,
        (5, 0) => 2,
        _ => 3,
    }
}

/// Percent-encodes one URL path segment (project names may hold spaces).
fn path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The first 200 characters of a comment, on one line.
fn excerpt(body: &str) -> String {
    let flat = body.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(200) {
        Some((i, _)) => format!("{}...", &flat[..i]),
        None => flat,
    }
}

/// The id an item's Parent link points at.
fn parent_id(item: &WorkItem) -> Option<u64> {
    item.relations
        .iter()
        .find(|r| r.rel == "System.LinkTypes.Hierarchy-Reverse")
        .and_then(|r| wire::related_id(&r.url))
}

/// What the checks on my items need from one work item.
fn facts(item: &WorkItem) -> pabrica_core::ghplus::WiFacts {
    let text = |f: &str| item.str(f).unwrap_or_default().to_owned();
    let who = item.fields.get("System.AssignedTo").and_then(wire::person);
    pabrica_core::ghplus::WiFacts {
        id: item.id,
        kind: text("System.WorkItemType"),
        state: text("System.State"),
        title: text("System.Title"),
        assigned_id: who.as_ref().and_then(|p| p.id.clone()),
        assigned_name: who.as_ref().map(|p| p.display.clone()),
        assigned_unique: who.and_then(|p| p.unique),
        size: item
            .fields
            .get(pabrica_core::ghplus::SIZE_FIELD)
            .and_then(serde_json::Value::as_f64),
        children: item
            .relations
            .iter()
            .filter(|r| r.rel == "System.LinkTypes.Hierarchy-Forward")
            .filter_map(|r| wire::related_id(&r.url))
            .collect(),
        iteration: item.str("System.IterationPath").map(str::to_owned),
    }
}
