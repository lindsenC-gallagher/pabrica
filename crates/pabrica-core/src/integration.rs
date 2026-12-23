//! Normalized remote state from GitHub, GitLab and Azure DevOps.

use serde::{Deserialize, Serialize};

use crate::ids::*;
use crate::refs::*;

/// A change seen by a provider, normalized so the rules do not care which host it came from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IntegrationEvent {
    /// Stable dedupe key; a repeat poll or a restart yields the same key.
    pub key: String,
    pub at: Timestamp,
    pub target: EntityRef,
    pub kind: EventKind,
}

impl IntegrationEvent {
    /// Builds an event with the standard key `<target>:<kind suffix>`.
    pub fn new(target: EntityRef, kind: EventKind, at: Timestamp) -> Self {
        let key = format!("{}:{}", target.key(), kind.key_suffix(at));
        Self {
            key,
            at,
            target,
            kind,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventKind {
    PrOpened {
        draft: bool,
    },
    PrDraft,
    PrReady,
    /// `approvers` in the review events: who approves it now.
    PrApproved {
        #[serde(default)]
        approvers: Vec<String>,
    },
    PrChangesRequested {
        #[serde(default)]
        approvers: Vec<String>,
    },
    /// An approval or a request for changes stopped counting, for example dismissed.
    PrReviewDropped {
        review: ReviewDecision,
        #[serde(default)]
        approvers: Vec<String>,
    },
    /// Approved, green, mergeable and not a draft.
    PrMergeReady {
        head_sha: String,
    },
    PrMerged,
    PrClosed,
    /// Left the merge queue without merging, for example when CI failed in the queue.
    MergeQueueLeft,
    ReviewThread {
        thread_id: String,
        author: String,
        is_bot: bool,
        excerpt: String,
        url: String,
    },
    CiFailed {
        head_sha: String,
        checks: Vec<String>,
    },
    TestsFailed {
        head_sha: String,
        checks: Vec<String>,
    },
    CiPassed {
        head_sha: String,
    },
    MergeConflict {
        head_sha: String,
    },
    BranchBehind {
        head_sha: String,
    },
    Mention {
        author: String,
        excerpt: String,
        url: String,
    },
    ReviewRequested,
    WorkItemChanged {
        rev: u32,
        fields: Vec<String>,
    },
    /// A comment that says `@claude`, by anyone. The event time is the comment's.
    ClaudeMention {
        comment_id: String,
        author: String,
        excerpt: String,
        url: String,
    },
    /// The Claude bot replied after the mention `comment_id`. The rest describes the reply.
    ClaudeAnswered {
        comment_id: String,
        author: String,
        excerpt: String,
        url: String,
        /// The whole reply, for the task detail; `excerpt` is for notifications.
        #[serde(default)]
        body: String,
    },
    /// My approval on someone else's PR stopped counting: dismissed, vote reset, or removed.
    MyApprovalReset {
        head_sha: String,
    },
    /// I approved someone else's PR again after my approval had stopped counting.
    MyApproved {
        head_sha: String,
    },
    /// An open review thread I started on someone else's PR.
    MyReviewComment {
        thread_id: String,
        excerpt: String,
        url: String,
        /// From [`crate::comment_wants_change`] on the whole first comment.
        wants_change: bool,
    },
    /// The author answered my thread: a reply after my last note, or the code under it changed.
    MyCommentAnswered {
        thread_id: String,
        /// The reply's id, or `outdated` when only the code changed.
        reply_id: String,
        author: String,
        excerpt: String,
        url: String,
    },
    /// A thread I started was resolved.
    MyCommentResolved {
        thread_id: String,
    },
}

/// The dedupe key of the `MyReviewComment` event, and so of its task, for one thread.
pub fn my_comment_key(target: &EntityRef, thread_id: &str) -> String {
    format!("{}:my_comment:{thread_id}", target.key())
}

/// The dedupe key of the `ClaudeMention` event, and so of its task, for one comment.
pub fn claude_mention_key(target: &EntityRef, comment_id: &str) -> String {
    format!("{}:claude_mention:{comment_id}", target.key())
}

impl EventKind {
    /// The per-occurrence part of a dedupe key. Sha-scoped kinds fire again for a new commit.
    pub fn key_suffix(&self, at: Timestamp) -> String {
        match self {
            EventKind::PrOpened { .. } => "opened".into(),
            EventKind::PrDraft => "draft".into(),
            EventKind::PrReady => "ready".into(),
            EventKind::PrApproved { .. } => "approved".into(),
            EventKind::PrChangesRequested { .. } => format!("changes_requested@{}", at.timestamp()),
            EventKind::PrReviewDropped { .. } => format!("review_dropped@{}", at.timestamp()),
            EventKind::PrMergeReady { head_sha } => format!("merge_ready@{head_sha}"),
            EventKind::PrMerged => "merged".into(),
            EventKind::PrClosed => "closed".into(),
            // A PR can be queued and dropped more than once.
            EventKind::MergeQueueLeft => format!("queue_left@{}", at.timestamp()),
            EventKind::ReviewThread { thread_id, .. } => format!("thread:{thread_id}"),
            EventKind::CiFailed { head_sha, .. } => format!("ci_failed@{head_sha}"),
            EventKind::TestsFailed { head_sha, .. } => format!("tests_failed@{head_sha}"),
            EventKind::CiPassed { head_sha } => format!("ci_passed@{head_sha}"),
            EventKind::MergeConflict { head_sha } => format!("conflict@{head_sha}"),
            EventKind::BranchBehind { head_sha } => format!("behind@{head_sha}"),
            EventKind::Mention { url, .. } => format!("mention:{url}"),
            EventKind::ReviewRequested => "review_requested".into(),
            EventKind::WorkItemChanged { rev, .. } => format!("rev:{rev}"),
            EventKind::ClaudeMention { comment_id, .. } => format!("claude_mention:{comment_id}"),
            EventKind::ClaudeAnswered { comment_id, .. } => {
                format!("claude_answered:{comment_id}")
            }
            EventKind::MyApprovalReset { head_sha } => {
                format!("approval_reset@{head_sha}:{}", at.timestamp())
            }
            EventKind::MyApproved { head_sha } => {
                format!("my_approved@{head_sha}:{}", at.timestamp())
            }
            EventKind::MyReviewComment { thread_id, .. } => format!("my_comment:{thread_id}"),
            EventKind::MyCommentAnswered {
                thread_id,
                reply_id,
                ..
            } => format!("my_comment_answered:{thread_id}:{reply_id}"),
            EventKind::MyCommentResolved { thread_id } => {
                format!("my_comment_resolved:{thread_id}")
            }
        }
    }
}

/// Who you are on a provider, so mentions and "not by me" rules work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub provider: ProviderId,
    pub login: String,
    #[serde(default)]
    pub display_name: Option<String>,
}

impl Identity {
    /// Logins only on GitHub and GitLab, where a display name is free text anyone can pick.
    /// ADO reports people by display name, so it also matches that.
    pub fn is(&self, who: &str) -> bool {
        self.login.eq_ignore_ascii_case(who)
            || self.provider.as_str().starts_with("ado")
                && self
                    .display_name
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case(who))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrState {
    Open,
    Merged,
    Closed,
}

/// What the host itself says about merging a PR now, with all its rules.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostMerge {
    /// Nothing, or nothing that `Mergeable` does not say.
    #[default]
    Silent,
    /// Still working it out.
    Checking,
    Allows,
    /// Why not, in plain words.
    Refuses(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mergeable {
    Mergeable,
    Conflict,
    Behind,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    None,
    ReviewRequired,
    Approved,
    ChangesRequested,
}

/// Where my own review stands on someone else's PR.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MyReviewState {
    Approved,
    ChangesRequested,
    Commented,
    /// Dismissed, or my vote reset by a push.
    Dismissed,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MyReview {
    pub state: MyReviewState,
    /// The commit the review was on, when the host says.
    #[serde(default)]
    pub commit: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckRollup {
    None,
    Pending,
    Success,
    Failure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

/// What the poller keeps per PR and diffs against.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrSnapshot {
    pub pr: PrRef,
    pub title: String,
    pub state: PrState,
    pub draft: bool,
    pub mergeable: Mergeable,
    pub review: ReviewDecision,
    pub checks: CheckRollup,
    pub head_sha: String,
    pub head_branch: String,
    pub base_branch: String,
    pub open_threads: u32,
    pub updated_at: Timestamp,
    pub url: String,
    /// My review, only on a PR someone else wrote: `None` on mine, or before I review.
    #[serde(default)]
    pub my_review: Option<MyReview>,
    /// Waiting in the provider's merge queue (GitHub), not merged yet.
    #[serde(default)]
    pub in_merge_queue: bool,
    /// Who approved it, by their latest review.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvers: Vec<String>,
    #[serde(default)]
    pub host: HostMerge,
}

impl PrSnapshot {
    pub fn is_done(&self) -> bool {
        matches!(self.state, PrState::Merged | PrState::Closed)
    }

    /// The board chip state.
    pub fn remote_state(&self) -> RemoteState {
        match (self.state, self.draft, self.review) {
            (PrState::Merged, _, _) => RemoteState::Merged,
            (PrState::Closed, _, _) => RemoteState::Closed,
            (PrState::Open, _, _) if self.in_merge_queue => RemoteState::Queued,
            (PrState::Open, true, _) => RemoteState::Draft,
            (PrState::Open, false, ReviewDecision::Approved) => RemoteState::Approved,
            (PrState::Open, false, ReviewDecision::ChangesRequested) => {
                RemoteState::ChangesRequested
            }
            (PrState::Open, false, _) => RemoteState::Open,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub author: String,
    #[serde(default)]
    pub is_bot: bool,
    pub body_md: String,
    pub created_at: Timestamp,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewThreadView {
    pub id: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    pub resolved: bool,
    pub comments: Vec<Comment>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CheckRun {
    pub name: String,
    pub state: CheckRollup,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
}

/// A PR's unified diff against its base (`pr.diff`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrDiffText {
    pub text: String,
    /// The diff was longer and was cut.
    #[serde(default)]
    pub truncated: bool,
}

impl PrDiffText {
    /// Longest diff `pr.diff` returns, in bytes.
    pub const CAP: usize = 200_000;

    /// `text` cut to [`Self::CAP`] at a line end.
    pub fn capped(text: String) -> Self {
        if text.len() <= Self::CAP {
            return Self {
                text,
                truncated: false,
            };
        }
        let mut end = Self::CAP;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let end = text[..end].rfind('\n').map_or(end, |i| i + 1);
        Self {
            text: text[..end].to_owned(),
            truncated: true,
        }
    }
}

/// Everything the native PR pane shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrDetail {
    pub snapshot: PrSnapshot,
    pub author: String,
    pub body_md: String,
    pub checks: Vec<CheckRun>,
    /// It has more checks than pabrica reads.
    #[serde(default)]
    pub checks_cut: bool,
    pub threads: Vec<ReviewThreadView>,
    pub comments: Vec<Comment>,
    #[serde(default)]
    pub labels: Vec<String>,
    /// True when served from cache without asking the host.
    #[serde(default)]
    pub from_cache: bool,
    /// When the host last gave this detail; `None` from an older cache, so it counts as stale.
    #[serde(default)]
    pub fetched_at: Option<Timestamp>,
    /// Lines and files changed; `None` where the host does not say.
    #[serde(default)]
    pub size: Option<PrSize>,
    /// Teams asked to review now; `None` where the host has no teams.
    #[serde(default)]
    pub team_reviewers: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrSize {
    pub additions: u32,
    pub deletions: u32,
    pub changed_files: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkItemSnapshot {
    pub wi: WorkItemRef,
    pub rev: u32,
    pub title: String,
    /// Bug, Task, Feature Backlog...
    pub kind: String,
    pub state: String,
    #[serde(default)]
    pub assigned_to: Option<String>,
    #[serde(default)]
    pub iteration: Option<String>,
    pub url: String,
    pub updated_at: Timestamp,
    /// The parent item (a Task's FBI), with its title, for the row header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<WorkItemParent>,
}

/// A work item's parent, as the poll last saw it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkItemParent {
    pub wi: WorkItemRef,
    pub title: String,
    pub kind: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkItemDetail {
    pub snapshot: WorkItemSnapshot,
    pub description_md: String,
    pub acceptance_md: String,
    pub comments: Vec<Comment>,
    #[serde(default)]
    pub parent: Option<WorkItemRef>,
    #[serde(default)]
    pub children: Vec<WorkItemRef>,
    #[serde(default)]
    pub from_cache: bool,
    /// When the host last gave this detail; `None` from an older cache, so it counts as stale.
    #[serde(default)]
    pub fetched_at: Option<Timestamp>,
    /// The area path, e.g. `Door Works\Locks`.
    #[serde(default)]
    pub area: Option<String>,
    /// Every relation on the item: parent, children, related items, PRs, hyperlinks.
    #[serde(default)]
    pub links: Vec<WorkItemLink>,
    /// Why the item is in its state, e.g. `Approved`.
    #[serde(default)]
    pub reason: Option<String>,
    /// A Bug's repro steps; empty when the item has none.
    #[serde(default)]
    pub repro_md: String,
    /// A Bug's system info; empty when the item has none.
    #[serde(default)]
    pub system_info_md: String,
    /// The Details group (priority, effort, tags, builds), only the fields the item has.
    #[serde(default)]
    pub details: Vec<WorkItemField>,
}

/// One labelled value in a work item's Details group, e.g. `Priority: 2`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkItemField {
    pub label: String,
    pub value: String,
}

/// A link on a work item, ready for the detail pane.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkItemLink {
    /// `Parent`, `Child`, `Related`, `GitHub Pull Request`, `Hyperlink`...
    pub name: String,
    pub url: String,
    /// What pabrica can open natively: a work item, or a GitHub PR from a hyperlink.
    #[serde(default)]
    pub target: Option<EntityRef>,
}

/// The state dot on recent items and remote search hits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteState {
    Draft,
    Open,
    Approved,
    ChangesRequested,
    /// Waiting in the merge queue.
    Queued,
    Merged,
    Closed,
}

/// A result from a provider's own search.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemoteHit {
    pub provider: ProviderId,
    pub target: EntityRef,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub state: Option<RemoteState>,
    pub url: String,
}

/// Rate limit state from the provider's response headers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RateState {
    pub remaining: Option<u32>,
    pub limit: Option<u32>,
    pub reset_at: Option<Timestamp>,
    /// Set after a 403/429 with `retry-after`.
    pub paused_until: Option<Timestamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Connected,
    AuthFailed,
    RateLimited,
    Unreachable,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IntegrationHealth {
    pub id: ProviderId,
    pub state: HealthState,
    #[serde(default)]
    pub identity: Option<String>,
    #[serde(default)]
    pub last_poll: Option<Timestamp>,
    #[serde(default)]
    pub rate: Option<RateState>,
    #[serde(default)]
    pub message: Option<String>,
}

/// An account being set up in Settings, tested before it is saved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IntegrationDraft {
    Github {
        host: String,
        token: String,
    },
    Ado {
        base_url: String,
        project: String,
        api_version: String,
        token: String,
    },
    Gitlab {
        base_url: String,
        token: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr() -> EntityRef {
        EntityRef::Pr(PrRef {
            provider: "github:github.com".into(),
            repo: "o/r".into(),
            number: 7,
        })
    }

    #[test]
    fn event_keys_are_stable_and_sha_scoped() {
        let at = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let later = chrono::DateTime::from_timestamp(1_800_000_600, 0).unwrap();
        let kind = EventKind::CiFailed {
            head_sha: "abc".into(),
            checks: vec!["build".into()],
        };
        let a = IntegrationEvent::new(pr(), kind.clone(), at);
        let b = IntegrationEvent::new(pr(), kind, later);
        assert_eq!(a.key, b.key);
        assert_eq!(a.key, "github:github.com/o/r#7:ci_failed@abc");

        let c = IntegrationEvent::new(
            pr(),
            EventKind::CiFailed {
                head_sha: "def".into(),
                checks: vec![],
            },
            at,
        );
        assert_ne!(a.key, c.key);
    }

    #[test]
    fn claude_keys_follow_the_mention_comment() {
        let at = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let m = IntegrationEvent::new(
            pr(),
            EventKind::ClaudeMention {
                comment_id: "C1".into(),
                author: "sam".into(),
                excerpt: "@claude fix it".into(),
                url: "u".into(),
            },
            at,
        );
        assert_eq!(m.key, "github:github.com/o/r#7:claude_mention:C1");
        assert_eq!(m.key, claude_mention_key(&pr(), "C1"));
        let a = IntegrationEvent::new(
            pr(),
            EventKind::ClaudeAnswered {
                comment_id: "C1".into(),
                author: "claude[bot]".into(),
                excerpt: "Done".into(),
                url: "v".into(),
                body: String::new(),
            },
            at,
        );
        assert_eq!(a.key, "github:github.com/o/r#7:claude_answered:C1");
    }

    #[test]
    fn identity_matches_case_insensitively() {
        let me = Identity {
            provider: "github:github.com".into(),
            login: "octo-me".into(),
            display_name: Some("Sam".into()),
        };
        assert!(me.is("OCTO-ME"));
        // Another user may have my display name as their login.
        assert!(!me.is("sam"));
        let ado = Identity {
            provider: "ado:work".into(),
            ..me
        };
        assert!(ado.is("sam"));
        assert!(!ado.is("alex"));
    }
}
