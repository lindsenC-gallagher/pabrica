//! The GitHub provider. Owned by stream S3. See `docs/specs/integrations-github.md`.
//!
//! Tracked PRs are polled with one GraphQL query per 50 PRs. Notifications (for @mentions)
//! and discovery searches (review requests, my PRs) are REST calls with conditional requests.

mod graphql;
mod rest;
mod teams;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use pabrica_core::ghplus::PrGlance;
use pabrica_core::{
    EntityRef, EventKind, Identity, IntegrationEvent, PrDetail, PrRef, ProviderId, RateState,
    RemoteHit, RemoteState, WorkItemDetail, WorkItemRef,
};
use regex::Regex;
use tokio::time::Instant;

use crate::diff::{
    Remark, claude_events_once, default_test_pattern, diff_pr, excerpt, my_thread_events,
};
use crate::http::{
    Auth, CachedClient, CachedRequest, HttpCache, Method, ReqwestTransport, TransportOptions,
};
use crate::provider::{
    ActOutcome, NewPr, Provider, ProviderAction, ProviderError, SnapshotStore, Tracked, after_post,
};

use graphql::{Part, PrNode, RepoNode, Response};

/// How long a PR read for the inbox stays good.
const GLANCE_MINS: i64 = 5;

/// Pages of 100 read per list at most: threads, checks or comments past 1,000 are not read.
const MAX_PAGES: usize = 10;

#[derive(Clone, Debug)]
pub struct GithubConfig {
    /// e.g. `github:github.com`.
    pub id: ProviderId,
    /// `https://api.github.com`, or `https://host/api/v3` on GitHub Enterprise.
    pub api_base: String,
    pub graphql_url: String,
    /// A failed check whose name matches is a test failure.
    pub test_check_pattern: Regex,
    /// Emit `ReviewRequested` for PRs that ask for your review.
    pub track_review_requests: bool,
    /// How often PRs on rows not in flight are polled.
    pub cold_interval: Duration,
    /// How often the review-requested and authored-by-me searches run.
    pub discovery_interval: Duration,
    /// PRs per GraphQL query.
    pub batch_size: usize,
    /// The Claude app's login; its reply after my `@claude` comment answers it.
    pub claude_bot: String,
    /// `network.proxy`; unset means the env, then the OS settings.
    pub proxy: Option<String>,
    /// The browser root, e.g. `https://github.com`; issue URLs on the board start with it.
    pub web_base: String,
    /// Watch issues I commented on for my `@claude` mentions and the bot's answers.
    pub track_claude_issues: bool,
    /// Bot review threads (Copilot and the like) raise no events (D12).
    pub ignore_bot_comments: bool,
}

impl GithubConfig {
    /// Settings for `host` (`github.com` or an Enterprise host name).
    pub fn new(id: impl Into<ProviderId>, host: &str) -> Self {
        let host = host.trim_end_matches('/');
        let (api_base, graphql_url, web_base) = if host == "github.com" || host == "api.github.com"
        {
            (
                "https://api.github.com".to_owned(),
                "https://api.github.com/graphql".to_owned(),
                "https://github.com".to_owned(),
            )
        } else {
            let root = if host.contains("://") {
                host.to_owned()
            } else {
                format!("https://{host}")
            };
            (
                format!("{root}/api/v3"),
                format!("{root}/api/graphql"),
                root,
            )
        };
        Self {
            id: id.into(),
            api_base,
            graphql_url,
            web_base,
            track_claude_issues: true,
            ignore_bot_comments: false,
            test_check_pattern: default_test_pattern(),
            track_review_requests: true,
            cold_interval: Duration::from_secs(5 * 60),
            discovery_interval: Duration::from_secs(5 * 60),
            batch_size: 50,
            claude_bot: "claude[bot]".into(),
            proxy: None,
        }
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
    last_discovery: Option<Instant>,
    next_notifications: Option<Instant>,
    /// Set when the token cannot read notifications (fine-grained tokens): mentions are skipped.
    notifications_off: bool,
    /// Issues read at least once by this process; before that, answered mentions are history.
    issues_seen: crate::provider::SeenKeys,
    /// Each searched issue's `updated_at`; an unchanged issue's comments are not fetched again.
    issue_updates: HashMap<String, pabrica_core::Timestamp>,
    /// Teams each open PR asked to review at the last poll, to put back the ones my review drops.
    teams: HashMap<PrRef, teams::TeamsSeen>,
}

pub struct GithubProvider {
    cfg: GithubConfig,
    client: CachedClient,
    snapshots: Arc<dyn SnapshotStore>,
    state: Mutex<State>,
    /// Held while `pr_glances` reads.
    glancing: tokio::sync::Mutex<()>,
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

impl GithubProvider {
    pub fn new(cfg: GithubConfig, client: CachedClient, snapshots: Arc<dyn SnapshotStore>) -> Self {
        Self {
            cfg,
            client,
            snapshots,
            state: Mutex::new(State::default()),
            glancing: Default::default(),
        }
    }

    /// The real thing: a reqwest transport with `token` (read by the engine from the keystore).
    pub fn connect(
        cfg: GithubConfig,
        token: &str,
        cache: Arc<dyn HttpCache>,
        snapshots: Arc<dyn SnapshotStore>,
    ) -> Result<Self, ProviderError> {
        let opts = TransportOptions {
            proxy: cfg.proxy.clone(),
            ..TransportOptions::default()
        };
        let transport = ReqwestTransport::new(&opts)?;
        let client = Self::client(&cfg, Arc::new(transport), token, cache);
        Ok(Self::new(cfg, client, snapshots))
    }

    /// A client with GitHub's headers and bearer auth over any transport.
    pub fn client(
        cfg: &GithubConfig,
        transport: Arc<dyn crate::http::HttpTransport>,
        token: &str,
        cache: Arc<dyn HttpCache>,
    ) -> CachedClient {
        CachedClient::new(
            transport,
            cache,
            Auth::Bearer(token.to_owned()),
            cfg.id.0.clone(),
        )
        .with_header("Accept", "application/vnd.github+json")
        .with_header("X-GitHub-Api-Version", "2022-11-28")
    }

    fn api(&self, path: &str) -> String {
        format!("{}{path}", self.cfg.api_base)
    }

    /// GitHub posts by the thread's id alone, so a thread of another PR is refused here.
    async fn thread_is_on(&self, thread: &str, pr: &PrRef) -> Result<(), ProviderError> {
        let asked = self.graphql(&graphql::thread_pr_request(thread, pr)).await;
        let resp: Response<serde_json::Value> = asked.map_err(|e| match e {
            ProviderError::Http(why) => ProviderError::Other(format!("Nothing was posted: {why}")),
            e => e,
        })?;
        let data = resp.data.unwrap_or_default();
        let on = &data["node"]["pullRequest"];
        let want = &data["repository"]["pullRequest"]["id"];
        if on["id"].is_string() && on["id"] == *want {
            return Ok(());
        }
        let why = match (on["number"].as_u64(), resp.errors.first()) {
            (Some(n), _) => {
                let repo = on["repository"]["nameWithOwner"].as_str();
                format!("it is on {}#{n}", repo.unwrap_or_default())
            }
            (None, Some(e)) => e.message.clone(),
            (None, None) => "GitHub has no such thread".into(),
        };
        Err(ProviderError::Other(format!(
            "Nothing was posted: {thread} is not a review thread on {}#{} ({why}).",
            pr.repo, pr.number
        )))
    }

    /// Posts a reply on a thread, or only resolves it. Done needs GitHub's own word for it: any
    /// other answer than a known refusal means that the reply may be on the thread.
    async fn post(&self, body: &serde_json::Value) -> Result<ActOutcome, ProviderError> {
        let url = &self.cfg.graphql_url;
        let sent = self.client.send_json(Method::Post, url, Some(body)).await;
        let resp: Response<serde_json::Value> = sent.map_err(after_post)?;
        let data = resp.data.unwrap_or_default();
        let field = match body["variables"]["body"].is_string() {
            true => "addPullRequestReviewThreadReply",
            false => "resolveReviewThread",
        };
        let why = resp.errors.first().map(|e| e.message.clone());
        match (data[field].is_object(), why) {
            (true, None) => Ok(ActOutcome::Done),
            (true, Some(why)) => Err(ProviderError::MaybePosted(format!(
                "GitHub has the reply, and refused to resolve the thread ({why})"
            ))),
            (false, Some(why)) if resp.errors.iter().all(|e| e.refused()) => {
                Err(ProviderError::Other(why))
            }
            (false, why) => {
                Err(ProviderError::MaybePosted(why.unwrap_or_else(|| {
                    "GitHub did not say that it has the reply".into()
                })))
            }
        }
    }

    async fn graphql<T: serde::de::DeserializeOwned>(
        &self,
        body: &serde_json::Value,
    ) -> Result<Response<T>, ProviderError> {
        let resp: Response<T> = self
            .client
            .send_json(Method::Post, &self.cfg.graphql_url, Some(body))
            .await?;
        if resp.data.is_none() {
            let msg = resp
                .errors
                .iter()
                .map(|e| e.message.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            return Err(ProviderError::Other(format!("GraphQL: {msg}")));
        }
        for e in &resp.errors {
            tracing::debug!(error = %e.message, "partial GraphQL error");
        }
        Ok(resp)
    }

    /// Returns events not yet sent by this process, and marks them sent.
    fn fresh(&self, evs: Vec<IntegrationEvent>) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let mut st = state!(self);
        Ok(evs
            .into_iter()
            .filter(|e| st.seen.insert(e.key.clone()))
            .collect())
    }

    async fn poll_prs(
        &self,
        prs: &[PrRef],
        me: &Identity,
    ) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let mut out = Vec::new();
        for chunk in prs.chunks(self.cfg.batch_size.max(1)) {
            let asked = chrono::Utc::now();
            let body = serde_json::json!({ "query": graphql::batch_query(chunk, &me.login) });
            let resp: Response<HashMap<String, Option<RepoNode>>> = match self.graphql(&body).await
            {
                Ok(r) => r,
                Err(e) => {
                    // Earlier chunks already saved their snapshots: keep their events for next time.
                    state!(self).pending.append(&mut out);
                    return Err(e);
                }
            };
            let mut data = resp.data.unwrap_or_default();
            for (i, pr) in chunk.iter().enumerate() {
                let Some(mut node) = data
                    .remove(&format!("p{i}"))
                    .flatten()
                    .and_then(|r| r.pull_request)
                else {
                    tracing::warn!(%pr, "PR not found or not visible");
                    continue;
                };
                let parts = [Part::Threads, Part::Checks];
                if let Err(e) = self.complete(pr, &mut node, &parts).await {
                    state!(self).pending.append(&mut out);
                    return Err(e);
                }
                out.extend(self.observe(pr, &node, me, asked)?);
                self.keep_teams(pr, &node, me).await?;
            }
        }
        Ok(out)
    }

    /// Reads the pages of `parts` past the first 100, up to `MAX_PAGES` each. Only a PR whose
    /// list is longer than one page costs a call.
    async fn complete(
        &self,
        pr: &PrRef,
        node: &mut PrNode,
        parts: &[Part],
    ) -> Result<(), ProviderError> {
        for &part in parts {
            for _ in 1..MAX_PAGES {
                let Some(after) = node.next_cursor(part) else {
                    break;
                };
                let resp: Response<graphql::PageData> = self
                    .graphql(&graphql::page_request(pr, part, &after))
                    .await?;
                let Some(page) = resp
                    .data
                    .and_then(|d| d.repository)
                    .and_then(|r| r.pull_request)
                else {
                    break;
                };
                node.absorb(part, page);
                if node.next_cursor(part).as_deref() == Some(after.as_str()) {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Asks again for review from teams GitHub dropped when I reviewed. A failed request is
    /// logged and not retried, so it never fails the round.
    async fn keep_teams(
        &self,
        pr: &PrRef,
        node: &PrNode,
        me: &Identity,
    ) -> Result<(), ProviderError> {
        if node.state != "OPEN" || me.login.is_empty() {
            state!(self).teams.remove(pr);
            return Ok(());
        }
        let mine: Vec<_> = node
            .reviews
            .iter()
            .filter(|r| me.is(&r.author_login()))
            .map(|r| r.created_at)
            .collect();
        let now = node.team_reviewers();
        let restore = {
            let mut st = state!(self);
            let (restore, seen) =
                teams::teams_to_restore(st.teams.get(pr), &now, &mine, node.is_draft);
            st.teams.insert(pr.clone(), seen);
            restore
        };
        if restore.is_empty() {
            return Ok(());
        }
        let url = self.api(&format!(
            "/repos/{}/pulls/{}/requested_reviewers",
            pr.repo, pr.number
        ));
        let body = serde_json::json!({ "team_reviewers": restore });
        match self.client.send(Method::Post, &url, Some(&body)).await {
            Ok(_) => tracing::info!(%pr, teams = ?restore, "re-requested teams my review dropped"),
            Err(e) => tracing::warn!(%pr, error = %e, "could not re-request teams"),
        }
        Ok(())
    }

    /// Diffs one PR against its last snapshot, stores the new one, and adds thread events.
    fn observe(
        &self,
        pr: &PrRef,
        node: &PrNode,
        me: &Identity,
        asked: pabrica_core::Timestamp,
    ) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let mut snap = node.snapshot(pr);
        // Only someone else's PR has a review of mine worth tracking.
        let theirs = !me.login.is_empty() && !me.is(&node.author_login());
        if theirs {
            snap.my_review = node.my_review();
        }
        let prev = self.snapshots.get(pr);
        let mut evs = diff_pr(
            prev.as_ref(),
            &snap,
            &node.failed_checks(),
            &self.cfg.test_check_pattern,
        );
        self.snapshots.put(&snap);
        state!(self).polled.push((asked, snap.clone()));
        if snap.state == pabrica_core::PrState::Open {
            let target = EntityRef::Pr(pr.clone());
            let threads = node
                .review_threads
                .iter()
                .filter(|t| !t.is_resolved)
                .filter_map(|t| Some((t, t.comments.iter().next()?)))
                .filter(|(_, c)| !me.is(&c.author_login()))
                .filter(|(_, c)| !(self.cfg.ignore_bot_comments && c.is_bot()))
                .map(|(t, c)| {
                    let kind = EventKind::ReviewThread {
                        thread_id: t.id.clone(),
                        author: c.author_login(),
                        is_bot: c.is_bot(),
                        excerpt: excerpt(&c.body),
                        url: c.url.clone(),
                    };
                    IntegrationEvent::new(target.clone(), kind, c.created_at)
                })
                .collect();
            evs.extend(self.fresh(threads)?);
            evs.extend(self.claude_fresh(&target, &node.remarks(), me, prev.is_none())?);
            if theirs {
                evs.extend(self.fresh(my_thread_events(&target, &node.seen_threads(), me))?);
            }
        }
        Ok(evs)
    }

    /// New `@claude` events. On first sight, answered mentions are history: they are marked
    /// sent, so a later poll does not raise them either.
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

    /// `https://github.com/o/r/issues/5` as `(o/r, 5)`, if it is an issue on this host.
    fn issue_of(&self, url: &str) -> Option<(String, u64)> {
        let rest = url.strip_prefix(&self.cfg.web_base)?.strip_prefix('/')?;
        let parts: Vec<&str> = rest.split('/').collect();
        match parts.as_slice() {
            [owner, repo, "issues", n] => Some((format!("{owner}/{repo}"), n.parse().ok()?)),
            _ => None,
        }
    }

    /// My `@claude` comments on issues and the bot's answers. Issues on the board are read
    /// every round; when `search` is set, open issues I commented on lately are found too,
    /// and read only when they changed since the last search.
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
        // Marked seen only once its comments are read, so a failed read is retried.
        let mut updated = HashMap::new();
        if search {
            let q = "is:issue is:open archived:false commenter:@me";
            for item in self.search_items(q, 20, true).await? {
                if item.pull_request.is_some() {
                    continue;
                }
                let before = state!(self).issue_updates.get(&item.html_url).copied();
                if before != Some(item.updated_at) && !urls.contains(&item.html_url) {
                    updated.insert(item.html_url.clone(), item.updated_at);
                    urls.push(item.html_url);
                }
            }
        }
        let mut evs = Vec::new();
        for url in urls {
            let Some((repo, n)) = self.issue_of(&url) else {
                continue;
            };
            let api = self.api(&format!("/repos/{repo}/issues/{n}/comments?per_page=100"));
            // One unreadable issue (gone, no access, a blip) never fails the round.
            let comments: Vec<rest::IssueComment> =
                match self.client.get_pages(&api, 100, MAX_PAGES).await {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::warn!(%url, error = %e, "issue comments not read; skipped");
                        continue;
                    }
                };
            if let Some(at) = updated.remove(&url) {
                state!(self).issue_updates.insert(url.clone(), at);
            }
            let remarks: Vec<Remark> = comments
                .into_iter()
                .map(|c| Remark {
                    id: c.id.to_string(),
                    author: c.user.map(|u| u.login).unwrap_or_default(),
                    body: c.body.unwrap_or_default(),
                    url: c.html_url,
                    at: c.created_at,
                })
                .collect();
            let first =
                !tracked.issues.contains(&url) && state!(self).issues_seen.insert(url.clone());
            let target = EntityRef::Url(url);
            evs.extend(self.claude_fresh(&target, &remarks, me, first)?);
        }
        Ok(evs)
    }

    async fn poll_notifications(
        &self,
        me: &Identity,
    ) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let url = self.api("/notifications?participating=true");
        let got = match self
            .client
            .get_json::<Vec<rest::Notification>>(CachedRequest::new(url))
            .await
        {
            Ok(got) => got,
            // Fine-grained tokens cannot read notifications; the rest of the poll still works.
            Err(crate::http::HttpError::Status { status: 403, .. }) => {
                tracing::warn!("GitHub token cannot read notifications; @mentions are off");
                state!(self).notifications_off = true;
                return Ok(Vec::new());
            }
            Err(e) => return Err(e.into()),
        };
        let wait = got
            .header("x-poll-interval")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(60)
            .max(60);
        state!(self).next_notifications = Some(Instant::now() + Duration::from_secs(wait));
        if got.from_cache {
            return Ok(Vec::new());
        }
        let mut evs = Vec::new();
        for n in got
            .value
            .iter()
            .filter(|n| matches!(n.reason.as_str(), "mention" | "team_mention"))
        {
            if let Some(ev) = self.mention(n, me).await {
                evs.push(ev);
            }
        }
        self.fresh(evs)
    }

    /// One mention event, checked against the latest comment so a later reply is not mistaken
    /// for the mention.
    async fn mention(&self, n: &rest::Notification, me: &Identity) -> Option<IntegrationEvent> {
        let pr = n
            .subject
            .url
            .as_deref()
            .filter(|_| n.subject.kind == "PullRequest")
            .and_then(|u| rest::pr_from_api_url(&self.cfg.id, u));
        let latest = match &n.subject.latest_comment_url {
            Some(u) => self
                .client
                .get_json::<rest::Authored>(CachedRequest::new(u.clone()))
                .await
                .map(|c| c.value)
                .map_err(|e| tracing::debug!(error = %e, "mention comment fetch failed"))
                .ok(),
            None => None,
        };
        let (author, excerpt_text, url) = match latest {
            Some(c) => {
                let body = c.body.unwrap_or_default();
                let owner = n.repository.full_name.split('/').next().unwrap_or_default();
                let tag = match n.reason.as_str() {
                    "mention" => format!("@{}", me.login),
                    _ => format!("@{owner}/"),
                };
                if !body.to_lowercase().contains(&tag.to_lowercase()) {
                    return None;
                }
                let author = c.user.map(|u| u.login).unwrap_or_default();
                (author, excerpt(&body), c.html_url)
            }
            None => (
                String::new(),
                n.subject.title.clone(),
                subject_html(n).unwrap_or_else(|| n.repository.html_url.clone()),
            ),
        };
        if me.is(&author) {
            return None;
        }
        let target = match pr {
            Some(pr) => EntityRef::Pr(pr),
            None => EntityRef::Url(url.clone()),
        };
        let kind = EventKind::Mention {
            author,
            excerpt: excerpt_text,
            url,
        };
        Some(IntegrationEvent::new(target, kind, n.updated_at))
    }

    async fn search_prs(
        &self,
        q: &str,
        per_page: u32,
    ) -> Result<Vec<rest::SearchItem>, ProviderError> {
        let items = self.search_items(q, per_page, false).await?;
        Ok(items
            .into_iter()
            .filter(|i| i.pull_request.is_some())
            .collect())
    }

    /// One page of the issue search; `recent` puts the last updated first.
    async fn search_items(
        &self,
        q: &str,
        per_page: u32,
        recent: bool,
    ) -> Result<Vec<rest::SearchItem>, ProviderError> {
        let q: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
        let sort = if recent {
            "&sort=updated&order=desc"
        } else {
            ""
        };
        let url = self.api(&format!("/search/issues?q={q}&per_page={per_page}{sort}"));
        let got = self
            .client
            .get_json::<rest::SearchResult>(CachedRequest::new(url))
            .await?;
        Ok(got.value.items)
    }

    fn item_pr(&self, item: &rest::SearchItem) -> Option<PrRef> {
        Some(PrRef {
            provider: self.cfg.id.clone(),
            repo: rest::repo_from_api_url(&item.repository_url)?,
            number: item.number,
        })
    }

    /// Review requests become `ReviewRequested`; my PRs that are not tracked become `PrOpened`.
    async fn discover(&self, tracked: &Tracked) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let mut evs = Vec::new();
        if self.cfg.track_review_requests {
            for item in self
                .search_prs("is:open is:pr archived:false review-requested:@me", 50)
                .await?
            {
                if let Some(pr) = self.item_pr(&item) {
                    let kind = EventKind::ReviewRequested;
                    evs.push(IntegrationEvent::new(
                        EntityRef::Pr(pr),
                        kind,
                        item.updated_at,
                    ));
                }
            }
        }
        let known: HashSet<&PrRef> = tracked.hot_prs.iter().chain(&tracked.cold_prs).collect();
        for item in self
            .search_prs("is:open is:pr archived:false author:@me", 50)
            .await?
        {
            if let Some(pr) = self.item_pr(&item).filter(|p| !known.contains(p)) {
                let kind = EventKind::PrOpened {
                    draft: item.draft.unwrap_or(false),
                };
                evs.push(IntegrationEvent::new(
                    EntityRef::Pr(pr),
                    kind,
                    item.updated_at,
                ));
            }
        }
        self.fresh(evs)
    }

    async fn round(&self, tracked: &Tracked) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let me = self.identity().await?;
        let now = Instant::now();
        let (cold_due, discovery_due, notifications_due) = {
            let st = state!(self);
            let due = |last: Option<Instant>, every| last.is_none_or(|t| now >= t + every);
            (
                due(st.last_cold, self.cfg.cold_interval),
                due(st.last_discovery, self.cfg.discovery_interval),
                !st.notifications_off && st.next_notifications.is_none_or(|t| now >= t),
            )
        };
        let cold = tracked.cold_prs.iter().filter(|_| cold_due);
        let mut once = HashSet::new();
        let prs: Vec<PrRef> = tracked
            .hot_prs
            .iter()
            .chain(cold)
            .filter(|p| p.provider == self.cfg.id && once.insert(*p))
            .cloned()
            .collect();

        let mut evs = Vec::new();
        let result = async {
            evs.extend(self.poll_prs(&prs, &me).await?);
            if cold_due {
                state!(self).last_cold = Some(now);
            }
            if notifications_due {
                evs.extend(self.poll_notifications(&me).await?);
            }
            if discovery_due {
                evs.extend(self.discover(tracked).await?);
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

    /// The PR's node id when its base branch merges through a merge queue, else `None`.
    async fn queued_merge_target(&self, pr: &PrRef) -> Result<Option<String>, ProviderError> {
        use serde_json::Value;
        let resp: Response<Value> = self.graphql(&graphql::pr_base_request(pr)).await?;
        if let Some(e) = resp.errors.first() {
            return Err(ProviderError::Other(e.message.clone()));
        }
        let data = resp.data.unwrap_or_default();
        let field = |k: &str| {
            data.pointer(&format!("/repository/pullRequest/{k}"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let (Some(id), Some(base)) = (field("id"), field("baseRefName")) else {
            return Err(ProviderError::NotFound(format!(
                "{}#{}",
                pr.repo, pr.number
            )));
        };
        let resp: Response<Value> = self
            .graphql(&graphql::merge_queue_request(pr, &base))
            .await?;
        let queued = resp
            .data
            .and_then(|d| d.pointer("/repository/mergeQueue/id").cloned())
            .is_some_and(|v| !v.is_null());
        Ok(queued.then_some(id))
    }

    async fn pull(&self, pr: &PrRef) -> Result<rest::Pull, ProviderError> {
        let url = self.api(&format!("/repos/{}/pulls/{}", pr.repo, pr.number));
        Ok(self.client.get_json(CachedRequest::new(url)).await?.value)
    }
}

#[async_trait]
impl Provider for GithubProvider {
    fn id(&self) -> ProviderId {
        self.cfg.id.clone()
    }

    async fn identity(&self) -> Result<Identity, ProviderError> {
        if let Some(me) = state!(self).me.clone() {
            return Ok(me);
        }
        let user: rest::User = self
            .client
            .get_json(CachedRequest::new(self.api("/user")))
            .await?
            .value;
        let me = Identity {
            provider: self.cfg.id.clone(),
            login: user.login,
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
        let resp: Response<graphql::DetailData> =
            self.graphql(&graphql::detail_request(pr)).await?;
        // GitHub says why (no access, SSO, rate) in `errors`; keep it in the message.
        let why: Vec<&str> = resp.errors.iter().map(|e| e.message.as_str()).collect();
        let mut node = resp
            .data
            .and_then(|d| d.repository)
            .and_then(|r| r.pull_request)
            .ok_or_else(|| match why.is_empty() {
                true => ProviderError::NotFound(pr.to_string()),
                false => ProviderError::NotFound(format!("{pr} ({})", why.join("; "))),
            })?;
        let parts = [Part::Threads, Part::Checks, Part::Comments];
        self.complete(pr, &mut node, &parts).await?;
        let detail = PrDetail {
            snapshot: node.snapshot(pr),
            author: node.author_login(),
            body_md: node.body.clone().unwrap_or_default(),
            checks: node.checks(),
            checks_cut: node.next_cursor(Part::Checks).is_some(),
            threads: node.thread_views(),
            comments: node.comments(),
            labels: node.labels.iter().map(|l| l.name.clone()).collect(),
            from_cache: false,
            fetched_at: Some(asked),
            size: node.size(),
            team_reviewers: Some(node.team_reviewers()),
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
        let items = self.search_prs(&format!("{query} is:pr"), 20).await?;
        Ok(items
            .into_iter()
            .filter_map(|i| {
                let pr = self.item_pr(&i)?;
                let state = match (i.state.as_str(), i.draft.unwrap_or(false)) {
                    ("open", true) => RemoteState::Draft,
                    ("open", false) => RemoteState::Open,
                    _ if i
                        .pull_request
                        .as_ref()
                        .is_some_and(|p| p.merged_at.is_some()) =>
                    {
                        RemoteState::Merged
                    }
                    _ => RemoteState::Closed,
                };
                Some(RemoteHit {
                    provider: self.cfg.id.clone(),
                    subtitle: Some(format!("{}#{}", pr.repo, pr.number)),
                    target: EntityRef::Pr(pr),
                    title: i.title,
                    state: Some(state),
                    url: i.html_url,
                })
            })
            .collect())
    }

    /// Only the engine calls this, and only after an explicit human `Command`.
    async fn act(&self, action: ProviderAction) -> Result<ActOutcome, ProviderError> {
        match action {
            ProviderAction::MarkReady(pr) => {
                let pull = self.pull(&pr).await?;
                if !pull.draft {
                    return Ok(ActOutcome::Done);
                }
                let body = serde_json::json!({
                    "query": graphql::MARK_READY,
                    "variables": { "id": pull.node_id },
                });
                let resp: Response<serde_json::Value> = self.graphql(&body).await?;
                match resp.errors.first() {
                    Some(e) => Err(ProviderError::Other(e.message.clone())),
                    None => Ok(ActOutcome::Done),
                }
            }
            ProviderAction::Merge { pr, method, sha } => {
                // A branch with a merge queue takes no direct merge: join the queue instead.
                if let Some(id) = self.queued_merge_target(&pr).await? {
                    let req = serde_json::json!({
                        "query": graphql::ENQUEUE,
                        "variables": { "id": id, "sha": sha },
                    });
                    let resp: Response<serde_json::Value> = self.graphql(&req).await?;
                    return match resp.errors.first() {
                        Some(e) => Err(ProviderError::Other(e.message.clone())),
                        None => Ok(ActOutcome::Queued),
                    };
                }
                let url = self.api(&format!("/repos/{}/pulls/{}/merge", pr.repo, pr.number));
                let method = match method {
                    pabrica_core::MergeMethod::Merge => "merge",
                    pabrica_core::MergeMethod::Squash => "squash",
                    pabrica_core::MergeMethod::Rebase => "rebase",
                };
                let mut body = serde_json::json!({ "merge_method": method });
                if let Some(sha) = sha {
                    body["sha"] = sha.into();
                }
                match self.client.send(Method::Put, &url, Some(&body)).await {
                    Ok(_) => Ok(ActOutcome::Done),
                    Err(crate::HttpError::Status { status: 409, .. }) => Err(ProviderError::Other(
                        "merge refused: the PR head changed since you approved it".into(),
                    )),
                    Err(e) => Err(e.into()),
                }
            }
            ProviderAction::ResolveThread {
                pr,
                thread_id,
                body,
            } => {
                self.thread_is_on(&thread_id, &pr).await?;
                let req = match body.trim() {
                    "" => serde_json::json!({
                        "query": graphql::RESOLVE,
                        "variables": { "thread": thread_id },
                    }),
                    _ => serde_json::json!({
                        "query": graphql::REPLY_AND_RESOLVE,
                        "variables": { "thread": thread_id, "body": body },
                    }),
                };
                self.post(&req).await
            }
            ProviderAction::Reply {
                pr,
                thread_id: Some(thread),
                body,
            } => {
                self.thread_is_on(&thread, &pr).await?;
                let req = serde_json::json!({
                    "query": graphql::REPLY,
                    "variables": { "thread": thread, "body": body },
                });
                self.post(&req).await
            }
            ProviderAction::Reply {
                pr,
                thread_id: None,
                body,
            } => {
                let url = self.api(&format!("/repos/{}/issues/{}/comments", pr.repo, pr.number));
                let body = serde_json::json!({ "body": body });
                let sent = self.client.send(Method::Post, &url, Some(&body)).await;
                sent.map_err(after_post)?;
                Ok(ActOutcome::Done)
            }
            ProviderAction::Comment {
                pr,
                path,
                line,
                start_line,
                body,
            } => {
                let url = self.api(&format!("/repos/{}/pulls/{}", pr.repo, pr.number));
                let now: serde_json::Value =
                    self.client.get_json(CachedRequest::new(&url)).await?.value;
                let mut req = serde_json::json!({
                    "body": body, "path": path, "commit_id": now["head"]["sha"],
                });
                match line {
                    Some(l) => {
                        req["line"] = l.into();
                        req["side"] = "RIGHT".into();
                    }
                    None => req["subject_type"] = "file".into(),
                }
                if let Some(s) = start_line {
                    req["start_line"] = s.into();
                    req["start_side"] = "RIGHT".into();
                }
                let url = format!("{url}/comments");
                match self.client.send(Method::Post, &url, Some(&req)).await {
                    Ok(_) => Ok(ActOutcome::Done),
                    Err(crate::HttpError::Status { status: 422, .. }) => {
                        Err(ProviderError::Other(
                            "GitHub takes a comment only on a file and line that the diff of the PR shows"
                                .into(),
                        ))
                    }
                    Err(e) => Err(after_post(e)),
                }
            }
            ProviderAction::UpdateDescription { pr, body } => {
                let url = self.api(&format!("/repos/{}/pulls/{}", pr.repo, pr.number));
                let body = serde_json::json!({ "body": body });
                self.client.send(Method::Patch, &url, Some(&body)).await?;
                Ok(ActOutcome::Done)
            }
        }
    }

    async fn pr_diff(&self, pr: &PrRef) -> Result<String, ProviderError> {
        let url = self.api(&format!("/repos/{}/pulls/{}", pr.repo, pr.number));
        Ok(self
            .client
            .get_text(&url, "application/vnd.github.diff")
            .await?)
    }

    async fn pr_glances(&self, prs: &[PrRef]) -> Result<Vec<PrGlance>, ProviderError> {
        // One at a time, so two quick calls do not ask for the same PRs twice.
        let _one = self.glancing.lock().await;
        let key = |pr: &PrRef| format!("glance {pr}");
        let mut got: HashMap<&PrRef, Option<PrGlance>> = HashMap::new();
        let mut due = Vec::new();
        for pr in prs {
            let kept = self.client.cached_json::<Option<PrGlance>>(&key(pr));
            let age = kept.as_ref().map(|c| chrono::Utc::now() - c.fetched_at);
            if age.is_none_or(|a| a >= chrono::Duration::minutes(GLANCE_MINS)) {
                due.push(pr.clone());
            }
            // An old copy still shows when the host cannot be asked.
            got.insert(pr, kept.and_then(|c| c.value));
        }
        // Polling my own PRs matters more than these: stop at the last tenth of the quota.
        let rate = self.client.rate();
        let spare = !matches!((rate.remaining, rate.limit), (Some(r), Some(l)) if u64::from(r) * 10 < u64::from(l));
        if !due.is_empty()
            && spare
            && let Ok(me) = self.identity().await
        {
            for chunk in due.chunks(self.cfg.batch_size.max(1)) {
                let body = serde_json::json!({ "query": graphql::glance_query(chunk, &me.login) });
                let mut data = match self
                    .graphql::<HashMap<String, Option<RepoNode>>>(&body)
                    .await
                {
                    Ok(r) => r.data.unwrap_or_default(),
                    Err(e) => {
                        tracing::warn!(error = %e, "PR inbox rows not read");
                        break;
                    }
                };
                for (i, pr) in chunk.iter().enumerate() {
                    let node = data
                        .remove(&format!("p{i}"))
                        .flatten()
                        .and_then(|r| r.pull_request);
                    let glance = node.map(|n| {
                        let mine = me.is(&n.author_login());
                        let mut snapshot = n.snapshot(pr);
                        snapshot.my_review = (!mine).then(|| n.my_review()).flatten();
                        let (replied, pushed) = n.since_me(&me);
                        PrGlance {
                            snapshot,
                            mine,
                            asked: n.asked(&me),
                            bot: n.by_bot(),
                            replied,
                            pushed,
                        }
                    });
                    // A PR it cannot see is kept as `None`, so it is not asked for again soon.
                    self.client.remember(&key(pr), &glance);
                    if let Some(slot) = got.get_mut(pr) {
                        *slot = glance;
                    }
                }
            }
        }
        Ok(prs.iter().filter_map(|p| got.remove(p).flatten()).collect())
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

    /// Uploads live on the web host (`/user-attachments/...`) and redirect to GitHub's image
    /// CDN; the CDN hop and `*.githubusercontent.com` are fetched without the token.
    async fn fetch_image(&self, url: &str) -> Result<crate::http::FetchedImage, ProviderError> {
        let mut hosts = crate::http::ImageHosts::roots(&[&self.cfg.api_base, &self.cfg.web_base])
            .routes(crate::http::ImageRoutes::GitHub);
        if self.cfg.web_base == "https://github.com" {
            hosts = hosts.anonymous(".githubusercontent.com");
        }
        Ok(self.client.get_image(url, &hosts).await?)
    }

    /// GitHub answers 422 when the head already has an open PR; that one is returned instead.
    async fn create_pr(&self, new: &NewPr) -> Result<PrRef, ProviderError> {
        let url = self.api(&format!("/repos/{}/pulls", new.repo));
        let body = serde_json::json!({
            "title": new.title,
            "head": new.head,
            "base": new.base,
            "body": new.body,
            "draft": new.draft,
        });
        let as_ref = |number| PrRef {
            provider: self.cfg.id.clone(),
            repo: new.repo.clone(),
            number,
        };
        match self
            .client
            .send_json::<rest::PullNumber>(Method::Post, &url, Some(&body))
            .await
        {
            Ok(p) => Ok(as_ref(p.number)),
            Err(crate::HttpError::Status { status: 422, body }) => {
                let owner = new.repo.split('/').next().unwrap_or_default();
                let list = format!("{url}?state=open&head={owner}:{}", new.head);
                let open: Vec<rest::PullNumber> =
                    self.client.send_json(Method::Get, &list, None).await?;
                open.first()
                    .map(|p| as_ref(p.number))
                    .ok_or(ProviderError::Other(format!(
                        "GitHub refused the PR: {body}"
                    )))
            }
            Err(e) => Err(e.into()),
        }
    }

    async fn required_checks(&self, pr: &PrRef) -> Result<HashMap<String, bool>, ProviderError> {
        let mut out = HashMap::new();
        let mut after: Option<String> = None;
        let mut sure = true;
        for _ in 0..MAX_PAGES {
            let resp: Response<serde_json::Value> = self
                .graphql(&graphql::required_request(pr, after.as_deref()))
                .await?;
            sure &= resp.errors.is_empty();
            let data = resp.data.unwrap_or_default();
            let commit = "/repository/pullRequest/commits/nodes/0/commit";
            let contexts = data.pointer(&format!("{commit}/statusCheckRollup/contexts"));
            let Some(contexts) = contexts else { break };
            for c in contexts["nodes"].as_array().into_iter().flatten() {
                let name = c["name"].as_str().or(c["context"].as_str());
                if let (Some(name), Some(required)) = (name, c["isRequired"].as_bool()) {
                    // Two workflows can have a job of one name.
                    *out.entry(name.to_owned()).or_default() |= required;
                }
            }
            let page = &contexts["pageInfo"];
            after = page["endCursor"].as_str().map(str::to_owned);
            if page["hasNextPage"] != true || after.is_none() {
                break;
            }
        }
        if !sure {
            out.retain(|_, required| *required);
        }
        Ok(out)
    }

    async fn refresh_pr(&self, pr: &PrRef) -> Result<Vec<IntegrationEvent>, ProviderError> {
        if pr.provider != self.cfg.id {
            return Err(ProviderError::Unsupported);
        }
        let me = self.identity().await?;
        self.poll_prs(std::slice::from_ref(pr), &me).await
    }
}

/// The browser URL of a notification subject, built from its API URL.
fn subject_html(n: &rest::Notification) -> Option<String> {
    let api = n.subject.url.as_deref()?;
    let (_, tail) = api.split_once("/repos/")?;
    let mut parts = tail.splitn(4, '/');
    let (_, _, kind, num) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let kind = if kind == "pulls" { "pull" } else { kind };
    Some(format!("{}/{kind}/{num}", n.repository.html_url))
}
