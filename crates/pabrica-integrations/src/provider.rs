//! The provider trait every host implements. Owned by stream S3.

use std::collections::HashMap;

use async_trait::async_trait;

use crate::http::FetchedImage;
use pabrica_core::{
    EntityRef, Identity, IntegrationEvent, MergeMethod, PrDetail, PrRef, PrSnapshot, ProviderId,
    RateState, RemoteHit, Timestamp, WorkItemDetail, WorkItemDraft, WorkItemRef,
};

/// What the poller should watch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tracked {
    /// PRs on rows in flight poll faster.
    pub hot_prs: Vec<PrRef>,
    pub cold_prs: Vec<PrRef>,
    pub work_items: Vec<WorkItemRef>,
    /// Web pages of issues on the board (rows following an `@claude` mention on an issue).
    pub issues: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProviderAction {
    MarkReady(PrRef),
    /// `sha` is the head I approved; the host refuses the merge if the head moved.
    Merge {
        pr: PrRef,
        method: MergeMethod,
        sha: Option<String>,
    },
    /// Replies `body` on the review thread `thread_id` (when not empty), then resolves it.
    ResolveThread {
        pr: PrRef,
        thread_id: String,
        body: String,
    },
    /// Replies `body` on review thread `thread_id`, or comments on the PR when `None`.
    Reply {
        pr: PrRef,
        thread_id: Option<String>,
        body: String,
    },
    /// A review comment on `path` in the PR: on `line`, or on the whole file when `None`.
    Comment {
        pr: PrRef,
        path: String,
        line: Option<u32>,
        start_line: Option<u32>,
        body: String,
    },
    /// Replaces the PR description.
    UpdateDescription {
        pr: PrRef,
        body: String,
    },
}

impl ProviderAction {
    pub fn pr(&self) -> &PrRef {
        match self {
            ProviderAction::MarkReady(pr)
            | ProviderAction::Merge { pr, .. }
            | ProviderAction::ResolveThread { pr, .. }
            | ProviderAction::Reply { pr, .. }
            | ProviderAction::Comment { pr, .. }
            | ProviderAction::UpdateDescription { pr, .. } => pr,
        }
    }
}

/// A pull request for the engine to open (the Raise draft PR task).
#[derive(Clone, Debug, PartialEq)]
pub struct NewPr {
    /// `owner/repo` on this provider.
    pub repo: String,
    pub head: String,
    pub base: String,
    pub title: String,
    pub body: String,
    pub draft: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("sign-in failed")]
    Auth,
    #[error("rate limited")]
    RateLimited,
    #[error("not supported by this provider")]
    Unsupported,
    #[error("not found: {0}")]
    NotFound(String),
    #[error("http error: {0}")]
    Http(String),
    /// A comment that was sent, with no clear answer. Sending it again may post it twice.
    #[error("It may have been posted, so look at the thread first: {0}")]
    MaybePosted(String),
    #[error("{0}")]
    Other(String),
}

#[async_trait]
pub trait Provider: Send + Sync {
    /// e.g. `github:github.com`.
    fn id(&self) -> ProviderId;
    async fn identity(&self) -> Result<Identity, ProviderError>;
    async fn poll(&self, tracked: &Tracked) -> Result<Vec<IntegrationEvent>, ProviderError>;
    async fn pr_detail(&self, pr: &PrRef, fresh: bool) -> Result<PrDetail, ProviderError>;
    async fn work_item_detail(
        &self,
        wi: &WorkItemRef,
        fresh: bool,
    ) -> Result<WorkItemDetail, ProviderError>;
    /// Whether a detail read without `fresh` is answered from a saved copy.
    fn has_copy(&self, _target: &EntityRef) -> bool {
        false
    }
    async fn search(&self, query: &str) -> Result<Vec<RemoteHit>, ProviderError>;
    async fn act(&self, action: ProviderAction) -> Result<ActOutcome, ProviderError>;
    fn rate(&self) -> RateState;
    /// Polls one PR now, outside its hot/cold schedule (`pr.refresh`). Returns its new events
    /// and stores its snapshot, as a poll would; nothing else (notifications, discovery) runs.
    async fn refresh_pr(&self, _pr: &PrRef) -> Result<Vec<IntegrationEvent>, ProviderError> {
        Err(ProviderError::Unsupported)
    }
    /// What the polls since the last call saw of each PR, and when each was asked for. An event
    /// tells only what changed since the poll before.
    fn take_polled(&self) -> Vec<(Timestamp, PrSnapshot)> {
        Vec::new()
    }
    /// Whether each check of `pr` must pass before the host lets it merge, by name. A check that
    /// is not in the answer: the host did not say.
    async fn required_checks(&self, _pr: &PrRef) -> Result<HashMap<String, bool>, ProviderError> {
        Ok(HashMap::new())
    }
    /// Makes the next poll take cold PRs and discovery too, not waiting out their intervals.
    fn make_all_due(&self) {}
    /// An image a body on this host shows (`image.get`), fetched with this account's sign-in.
    /// Refuses URLs on any other host, so the token never leaves the provider.
    async fn fetch_image(&self, _url: &str) -> Result<FetchedImage, ProviderError> {
        Err(ProviderError::Unsupported)
    }
    /// The PR's unified diff against its base (`pr.diff`), capped by the caller.
    async fn pr_diff(&self, _pr: &PrRef) -> Result<String, ProviderError> {
        Err(ProviderError::Unsupported)
    }
    /// PRs pabrica does not track, read in one batch and cached for a few minutes. Ones the
    /// account cannot see are left out.
    async fn pr_glances(
        &self,
        _prs: &[PrRef],
    ) -> Result<Vec<pabrica_core::ghplus::PrGlance>, ProviderError> {
        Err(ProviderError::Unsupported)
    }
    /// Opens a PR, or returns the open one that already has `head`.
    async fn create_pr(&self, _pr: &NewPr) -> Result<PrRef, ProviderError> {
        Err(ProviderError::Unsupported)
    }
    /// Facts for the checks on my own work items: the items `pr_items` name, my open Feature
    /// Backlogs and their children.
    async fn my_item_facts(
        &self,
        _pr_items: &[u64],
    ) -> Result<pabrica_core::ghplus::MineFacts, ProviderError> {
        Err(ProviderError::Unsupported)
    }
    /// The fields of a work item as the host has them now, for a plan of changes.
    async fn work_item_fields(&self, _wi: &WorkItemRef) -> Result<WorkItemFields, ProviderError> {
        Err(ProviderError::Unsupported)
    }
    /// As `update_work_item`, but only while the item is still at revision `rev`.
    async fn change_work_item(
        &self,
        _wi: &WorkItemRef,
        _rev: u32,
        _draft: &WorkItemDraft,
    ) -> Result<(), ProviderError> {
        Err(ProviderError::Unsupported)
    }
    /// Writes a work item draft I approved: its fields, then its comment.
    async fn update_work_item(
        &self,
        _wi: &WorkItemRef,
        _draft: &WorkItemDraft,
    ) -> Result<(), ProviderError> {
        Err(ProviderError::Unsupported)
    }
    /// Writes `html` under "Answer:" inside my own `@claude` comment on a work item. Refuses any other comment.
    async fn answer_in_comment(
        &self,
        _wi: &WorkItemRef,
        _comment_id: &str,
        _html: &str,
    ) -> Result<(), ProviderError> {
        Err(ProviderError::Unsupported)
    }
}

/// A work item's fields by reference name, as text. An empty field is not there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkItemFields {
    pub rev: u32,
    pub fields: std::collections::BTreeMap<String, String>,
}

/// What a provider action did. A merge on a branch with a merge queue only joins the queue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActOutcome {
    #[default]
    Done,
    Queued,
}

impl From<crate::http::HttpError> for ProviderError {
    fn from(e: crate::http::HttpError) -> Self {
        use crate::http::HttpError as H;
        match e {
            H::Auth => ProviderError::Auth,
            H::RateLimited { .. } => ProviderError::RateLimited,
            H::Status { status: 404, body } => ProviderError::NotFound(body),
            H::Status { .. } | H::Transport(_) => ProviderError::Http(e.to_string()),
            H::Decode(_) | H::Setup(_) => ProviderError::Other(e.to_string()),
        }
    }
}

/// The error of a comment that was sent: with no clear answer, it may still have been posted.
pub(crate) fn after_post(e: crate::http::HttpError) -> ProviderError {
    use crate::http::HttpError as H;
    match e {
        H::Transport(_) | H::Decode(_) | H::Status { status: 500.., .. } => {
            ProviderError::MaybePosted(e.to_string())
        }
        e => e.into(),
    }
}

/// The last snapshot per PR, kept so a poll can be diffed. The store (S1) can back it.
pub trait SnapshotStore: Send + Sync {
    fn get(&self, pr: &PrRef) -> Option<PrSnapshot>;
    fn put(&self, snap: &PrSnapshot);
    /// Event keys never to raise for `pr`: `@claude` mentions answered before it was tracked.
    fn history(&self, _pr: &PrRef) -> Vec<String> {
        Vec::new()
    }
    fn add_history(&self, _pr: &PrRef, _keys: &[String]) {}
}

#[derive(Default)]
pub struct MemorySnapshots {
    map: std::sync::Mutex<std::collections::HashMap<PrRef, PrSnapshot>>,
    history: std::sync::Mutex<std::collections::HashMap<PrRef, Vec<String>>>,
}

impl SnapshotStore for MemorySnapshots {
    fn get(&self, pr: &PrRef) -> Option<PrSnapshot> {
        self.map.lock().ok()?.get(pr).cloned()
    }

    fn put(&self, snap: &PrSnapshot) {
        if let Ok(mut m) = self.map.lock() {
            m.insert(snap.pr.clone(), snap.clone());
        }
    }

    fn history(&self, pr: &PrRef) -> Vec<String> {
        let h = self.history.lock();
        h.ok().and_then(|h| h.get(pr).cloned()).unwrap_or_default()
    }

    fn add_history(&self, pr: &PrRef, keys: &[String]) {
        if let Ok(mut h) = self.history.lock() {
            h.entry(pr.clone()).or_default().extend_from_slice(keys);
        }
    }
}

/// Keys of events already sent, forgetting the oldest past a cap so a long run stays small.
/// A forgotten key may be sent again; the engine dedupes tasks by key.
pub(crate) struct SeenKeys {
    set: std::collections::HashSet<String>,
    order: std::collections::VecDeque<String>,
    cap: usize,
}

impl Default for SeenKeys {
    fn default() -> Self {
        Self::with_cap(20_000)
    }
}

impl SeenKeys {
    pub(crate) fn with_cap(cap: usize) -> Self {
        Self {
            set: Default::default(),
            order: Default::default(),
            cap,
        }
    }

    /// True when `key` is new.
    pub(crate) fn insert(&mut self, key: String) -> bool {
        if !self.set.insert(key.clone()) {
            return false;
        }
        self.order.push_back(key);
        while self.order.len() > self.cap {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        true
    }
}

/// Markdown as the HTML a work item comment takes. Raw HTML in it is escaped.
pub fn markdown_to_html(md: &str) -> String {
    markdown::to_html(md)
}

#[cfg(test)]
mod seen_tests {
    use super::SeenKeys;

    #[test]
    fn seen_keys_forget_the_oldest_past_the_cap() {
        let mut s = SeenKeys::with_cap(2);
        assert!(s.insert("a".into()));
        assert!(!s.insert("a".into()));
        assert!(s.insert("b".into()));
        assert!(s.insert("c".into()));
        assert_eq!(s.order.len(), 2);
        assert!(s.insert("a".into()), "the oldest was forgotten");
    }
}
