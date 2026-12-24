//! GraphQL queries and their response shapes. One batched query covers up to 50 PRs.

use pabrica_core::ghplus::Asked;
use pabrica_core::{
    CheckRollup, CheckRun, Comment, HostMerge, Mergeable, MyReview, MyReviewState, PrRef,
    PrSnapshot, PrState, ReviewDecision, ReviewThreadView, Timestamp,
};
use serde::Deserialize;

use crate::diff::{Remark, SeenThread};

const POLL_FIELDS: &str = r#"
fragment Poll on PullRequest {
  number title url state isDraft isInMergeQueue mergeable mergeStateStatus reviewDecision updatedAt
  headRefOid headRefName baseRefName
  author { login __typename }
  commits(last: 1) { nodes { commit { statusCheckRollup { state contexts(first: 100) { pageInfo { hasNextPage endCursor } nodes {
    __typename
    ... on CheckRun { name conclusion status detailsUrl }
    ... on StatusContext { context state targetUrl }
  } } } } } }
  reviewThreads(first: 100) { pageInfo { hasNextPage endCursor } nodes { id isResolved isOutdated path line
    comments(first: 20) { nodes { id author { login __typename } body url createdAt } } } }
  comments(last: 50) { nodes { id author { login __typename } body url createdAt } }
  reviews(last: 20) { nodes { id author { login __typename } body url createdAt } }
  latestReviews(first: 20) { nodes { author { login __typename } state } }
  reviewRequests(first: 30) { nodes { requestedReviewer { __typename ... on Team { slug } } } }
}
"#;

/// What a row of the PR inbox shows; short lists, so 50 PRs cost about 13 points.
const GLANCE_FIELDS: &str = r#"
fragment Glance on PullRequest {
  title url state isDraft isInMergeQueue mergeable mergeStateStatus reviewDecision updatedAt
  headRefOid headRefName baseRefName
  author { login __typename }
  commits(last: 1) { nodes { commit { committedDate statusCheckRollup { state } } } }
  talk: comments(last: 30) { nodes { author { login __typename } createdAt } }
  threads: reviewThreads(last: 20) { nodes { talk: comments(last: 10) { nodes { author { login __typename } createdAt } } } }
  reviewRequests(first: 30) { nodes { requestedReviewer { __typename ... on User { login } } } }
  viewerLatestReviewRequest { requestedReviewer { __typename ... on User { login } } }
}
"#;

const DETAIL_QUERY: &str = r#"
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) {
    number title url state isDraft isInMergeQueue mergeable mergeStateStatus reviewDecision updatedAt
    headRefOid headRefName baseRefName body additions deletions changedFiles
    author { login __typename }
    labels(first: 20) { nodes { name } }
    reviewRequests(first: 30) { nodes { requestedReviewer { __typename ... on Team { slug } } } }
    comments(first: 100) { pageInfo { hasNextPage endCursor } nodes { id author { login __typename } body url createdAt } }
    commits(last: 1) { nodes { commit { statusCheckRollup { state contexts(first: 100) { pageInfo { hasNextPage endCursor } nodes {
      __typename
      ... on CheckRun { name conclusion status detailsUrl summary }
      ... on StatusContext { context state targetUrl description }
    } } } } } }
    reviewThreads(first: 100) { pageInfo { hasNextPage endCursor } nodes { id isResolved isOutdated path line
      comments(first: 50) { nodes { id author { login __typename } body url createdAt } } } }
    latestReviews(first: 20) { nodes { author { login __typename } state } }
  } }
}
"#;

const THREAD_PR: &str = r#"
query($thread: ID!, $owner: String!, $name: String!, $number: Int!) {
  node(id: $thread) { ... on PullRequestReviewThread { pullRequest { id number repository { nameWithOwner } } } }
  repository(owner: $owner, name: $name) { pullRequest(number: $number) { id } }
}
"#;

/// Which PR a review thread is on, and the id of `pr`: a renamed repo still has the same id.
pub fn thread_pr_request(thread: &str, pr: &PrRef) -> serde_json::Value {
    let mut req = detail_request(pr);
    req["query"] = THREAD_PR.into();
    req["variables"]["thread"] = thread.into();
    req
}

pub const REPLY_AND_RESOLVE: &str = r#"
mutation($thread: ID!, $body: String!) {
  addPullRequestReviewThreadReply(input: { pullRequestReviewThreadId: $thread, body: $body }) { comment { id } }
  resolveReviewThread(input: { threadId: $thread }) { thread { isResolved } }
}
"#;

pub const REPLY: &str = r#"
mutation($thread: ID!, $body: String!) {
  addPullRequestReviewThreadReply(input: { pullRequestReviewThreadId: $thread, body: $body }) { comment { id } }
}
"#;

pub const RESOLVE: &str = r#"
mutation($thread: ID!) { resolveReviewThread(input: { threadId: $thread }) { thread { isResolved } } }
"#;

pub const MARK_READY: &str = r#"
mutation($id: ID!) { markPullRequestReadyForReview(input: { pullRequestId: $id }) { pullRequest { isDraft } } }
"#;

/// One query for many PRs, aliased `p0`, `p1`, ... in the order given. With my login, each
/// PR also carries my latest approving, change-requesting or dismissed review.
pub fn batch_query(prs: &[PrRef], me: &str) -> String {
    aliased(prs, me, "Poll", POLL_FIELDS)
}

/// As [`batch_query`], with only what [`GLANCE_FIELDS`] asks.
pub fn glance_query(prs: &[PrRef], me: &str) -> String {
    let said = match me {
        "" => String::new(),
        login => format!(
            " said: reviews(last: 10, author: {}, states: [COMMENTED, CHANGES_REQUESTED]) {{ nodes {{ author {{ login __typename }} createdAt }} }}",
            quote(login)
        ),
    };
    aliased(prs, me, &format!("Glance{said}"), GLANCE_FIELDS)
}

fn aliased(prs: &[PrRef], me: &str, fragment: &str, fields: &str) -> String {
    let mine = match me {
        "" => String::new(),
        login => format!(
            " myReviews: reviews(last: 1, author: {}, states: [APPROVED, CHANGES_REQUESTED, DISMISSED]) {{ nodes {{ state commit {{ oid }} }} }}",
            quote(login)
        ),
    };
    let mut q = String::from("query {\n");
    for (i, pr) in prs.iter().enumerate() {
        let (owner, name) = pr.repo.split_once('/').unwrap_or((pr.repo.as_str(), ""));
        q.push_str(&format!(
            "  p{i}: repository(owner: {}, name: {}) {{ pullRequest(number: {}) {{ ...{fragment}{mine} }} }}\n",
            quote(owner),
            quote(name),
            pr.number
        ));
    }
    q.push_str("}\n");
    q.push_str(fields);
    q
}

pub fn detail_request(pr: &PrRef) -> serde_json::Value {
    let (owner, name) = pr.repo.split_once('/').unwrap_or((pr.repo.as_str(), ""));
    serde_json::json!({
        "query": DETAIL_QUERY,
        "variables": { "owner": owner, "name": name, "number": pr.number },
    })
}

const PR_BASE: &str = r#"
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) { id baseRefName } }
}
"#;

const MERGE_QUEUE: &str = r#"
query($owner: String!, $name: String!, $branch: String!) {
  repository(owner: $owner, name: $name) { mergeQueue(branch: $branch) { id } }
}
"#;

/// Joins the merge queue, refused if the head moved off the approved `sha`.
pub const ENQUEUE: &str = r#"
mutation($id: ID!, $sha: GitObjectID) {
  enqueuePullRequest(input: { pullRequestId: $id, expectedHeadOid: $sha }) { mergeQueueEntry { position } }
}
"#;

/// The PR's node id and base branch.
pub fn pr_base_request(pr: &PrRef) -> serde_json::Value {
    let (owner, name) = pr.repo.split_once('/').unwrap_or((pr.repo.as_str(), ""));
    serde_json::json!({
        "query": PR_BASE,
        "variables": { "owner": owner, "name": name, "number": pr.number },
    })
}

/// Whether `branch` merges through a merge queue: `repository.mergeQueue` is null when not.
pub fn merge_queue_request(pr: &PrRef, branch: &str) -> serde_json::Value {
    let (owner, name) = pr.repo.split_once('/').unwrap_or((pr.repo.as_str(), ""));
    serde_json::json!({
        "query": MERGE_QUEUE,
        "variables": { "owner": owner, "name": name, "branch": branch },
    })
}

fn quote(s: &str) -> String {
    serde_json::Value::String(s.to_owned()).to_string()
}

#[derive(Debug, Deserialize)]
pub struct Response<T> {
    pub data: Option<T>,
    #[serde(default)]
    pub errors: Vec<GqlError>,
}

#[derive(Debug, Deserialize)]
pub struct GqlError {
    pub message: String,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
}

impl GqlError {
    /// GitHub turned the request down before it did anything.
    pub fn refused(&self) -> bool {
        let known = [
            "FORBIDDEN",
            "NOT_FOUND",
            "UNPROCESSABLE",
            "INSUFFICIENT_SCOPES",
            "RATE_LIMITED",
        ];
        self.kind.as_deref().is_some_and(|k| known.contains(&k))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoNode {
    pub pull_request: Option<PrNode>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetailData {
    pub repository: Option<RepoNode>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInfo {
    #[serde(default)]
    pub has_next_page: bool,
    #[serde(default)]
    pub end_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Conn<T> {
    #[serde(default = "Vec::new")]
    pub nodes: Vec<Option<T>>,
    #[serde(default, rename = "pageInfo")]
    pub page_info: PageInfo,
}

impl<T> Default for Conn<T> {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            page_info: PageInfo::default(),
        }
    }
}

impl<T> Conn<T> {
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.nodes.iter().flatten()
    }

    fn next_cursor(&self) -> Option<String> {
        self.page_info
            .has_next_page
            .then(|| self.page_info.end_cursor.clone())
            .flatten()
    }

    fn absorb(&mut self, more: Conn<T>) {
        self.nodes.extend(more.nodes);
        self.page_info = more.page_info;
    }
}

/// A list on a PR that can run past its first page of 100.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Threads,
    Checks,
    Comments,
}

const THREADS_PAGE: &str = r#"
query($owner: String!, $name: String!, $number: Int!, $after: String!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) {
    reviewThreads(first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes {
      id isResolved isOutdated path line
      comments(first: 50) { nodes { id author { login __typename } body url createdAt } } } }
  } }
}
"#;

const CHECKS_PAGE: &str = r#"
query($owner: String!, $name: String!, $number: Int!, $after: String!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) {
    commits(last: 1) { nodes { commit { statusCheckRollup { state
      contexts(first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes {
        __typename
        ... on CheckRun { name conclusion status detailsUrl summary }
        ... on StatusContext { context state targetUrl description }
    } } } } } }
  } }
}
"#;

const REQUIRED_CHECKS: &str = r#"
query($owner: String!, $name: String!, $number: Int!, $after: String) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) {
    commits(last: 1) { nodes { commit { statusCheckRollup {
      contexts(first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes {
        __typename
        ... on CheckRun { name isRequired(pullRequestNumber: $number) }
        ... on StatusContext { context isRequired(pullRequestNumber: $number) }
    } } } } } }
  } }
}
"#;

/// One page of which checks of `pr` must pass. It is a query of its own, because an error on
/// `isRequired` drops that check from the answer.
pub fn required_request(pr: &PrRef, after: Option<&str>) -> serde_json::Value {
    let mut req = detail_request(pr);
    req["query"] = REQUIRED_CHECKS.into();
    req["variables"]["after"] = after.into();
    req
}

const COMMENTS_PAGE: &str = r#"
query($owner: String!, $name: String!, $number: Int!, $after: String!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) {
    comments(first: 100, after: $after) { pageInfo { hasNextPage endCursor }
      nodes { id author { login __typename } body url createdAt } }
  } }
}
"#;

/// The next page of `part` on `pr`, after `after`.
pub fn page_request(pr: &PrRef, part: Part, after: &str) -> serde_json::Value {
    let (owner, name) = pr.repo.split_once('/').unwrap_or((pr.repo.as_str(), ""));
    let query = match part {
        Part::Threads => THREADS_PAGE,
        Part::Checks => CHECKS_PAGE,
        Part::Comments => COMMENTS_PAGE,
    };
    serde_json::json!({
        "query": query,
        "variables": { "owner": owner, "name": name, "number": pr.number, "after": after },
    })
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageData {
    pub repository: Option<PageRepo>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageRepo {
    pub pull_request: Option<PageNode>,
}

/// One page of a PR's list; only the asked-for list is present.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageNode {
    #[serde(default)]
    pub review_threads: Conn<ThreadNode>,
    #[serde(default)]
    pub commits: Conn<CommitNode>,
    #[serde(default)]
    pub comments: Conn<CommentNode>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Actor {
    pub login: String,
    #[serde(rename = "__typename", default)]
    pub typename: String,
}

impl Actor {
    pub fn is_bot(&self) -> bool {
        self.typename == "Bot" || self.login.ends_with("[bot]")
    }
}

/// One reviewer's latest review.
#[derive(Debug, Deserialize)]
pub struct LatestReview {
    #[serde(default)]
    pub author: Option<Actor>,
    pub state: String,
}

/// A deleted account shows as `ghost` on GitHub.
fn login(a: &Option<Actor>) -> String {
    a.as_ref()
        .map_or_else(|| "ghost".into(), |a| a.login.clone())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrNode {
    pub title: String,
    pub url: String,
    pub state: String,
    pub is_draft: bool,
    #[serde(default)]
    pub is_in_merge_queue: bool,
    pub mergeable: String,
    #[serde(default)]
    pub merge_state_status: Option<String>,
    #[serde(default)]
    pub review_decision: Option<String>,
    pub updated_at: Timestamp,
    pub head_ref_oid: String,
    pub head_ref_name: String,
    pub base_ref_name: String,
    #[serde(default)]
    pub author: Option<Actor>,
    #[serde(default)]
    pub commits: Conn<CommitNode>,
    #[serde(default)]
    pub review_threads: Conn<ThreadNode>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub labels: Conn<Label>,
    #[serde(default)]
    pub comments: Conn<CommentNode>,
    /// Review bodies; only the poll asks for them, to find `@claude`.
    #[serde(default)]
    pub reviews: Conn<CommentNode>,
    /// Each reviewer's latest review state, for who approved.
    #[serde(default)]
    pub latest_reviews: Conn<LatestReview>,
    /// My latest opinionated review, when the poll asked with my login.
    #[serde(default)]
    pub my_reviews: Conn<MyReviewNode>,
    #[serde(default)]
    pub additions: Option<u32>,
    #[serde(default)]
    pub deletions: Option<u32>,
    #[serde(default)]
    pub changed_files: Option<u32>,
    #[serde(default)]
    pub review_requests: Conn<ReviewRequest>,
    /// A request to me or a team of mine; only the glance asks.
    #[serde(default)]
    pub viewer_latest_review_request: Option<ReviewRequest>,
    /// Who said something when: the PR's comments, its threads' and my reviews. Glance only.
    #[serde(default)]
    pub talk: Conn<Said>,
    #[serde(default)]
    pub threads: Conn<Talk>,
    #[serde(default)]
    pub said: Conn<Said>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Said {
    #[serde(default)]
    pub author: Option<Actor>,
    pub created_at: Timestamp,
}

#[derive(Debug, Deserialize)]
pub struct Talk {
    #[serde(default)]
    pub talk: Conn<Said>,
}

impl PrNode {
    /// Lines and files changed; only the detail query asks.
    pub fn size(&self) -> Option<pabrica_core::PrSize> {
        Some(pabrica_core::PrSize {
            additions: self.additions?,
            deletions: self.deletions?,
            changed_files: self.changed_files?,
        })
    }

    /// Opened by a bot. Some post from plain user accounts, so their names count too, as in gh-plus.
    pub fn by_bot(&self) -> bool {
        self.author.as_ref().is_some_and(|a| {
            let login = a.login.to_ascii_lowercase();
            a.is_bot()
                || login.ends_with("-bot")
                || ["snyk", "renovate", "crowdin", "dependabot"]
                    .iter()
                    .any(|b| login.starts_with(b))
        })
    }

    /// Whether the author replied, and whether they pushed, after I last said something.
    pub fn since_me(&self, me: &pabrica_core::Identity) -> (bool, bool) {
        let threads = self.threads.iter().flat_map(|t| t.talk.iter());
        let all: Vec<&Said> = self.talk.iter().chain(threads).collect();
        let by = |s: &&&Said, who: &dyn Fn(&str) -> bool| {
            s.author.as_ref().is_some_and(|a| who(&a.login))
        };
        let mine = all.iter().filter(|s| by(s, &|l| me.is(l))).copied();
        let Some(last) = mine.chain(self.said.iter()).map(|s| s.created_at).max() else {
            return (false, false);
        };
        let author = self.author_login();
        let replied = (all.iter().filter(|s| by(s, &|l| l == author))).any(|s| s.created_at > last);
        let commit = self.commits.iter().last();
        let pushed = commit.and_then(|c| c.commit.committed_date);
        (replied, pushed.is_some_and(|at| at > last))
    }

    /// Whose review the PR waits for now. A token that may not see teams gets no name for
    /// them, so a team request is one to me that does not name me.
    pub fn asked(&self, me: &pabrica_core::Identity) -> Asked {
        let by_name = self
            .review_requests
            .iter()
            .chain(&self.viewer_latest_review_request)
            .filter_map(|r| r.requested_reviewer.as_ref()?.login.as_deref())
            .any(|l| me.is(l));
        if by_name {
            Asked::Me
        } else if self.viewer_latest_review_request.is_some() {
            Asked::Team
        } else {
            Asked::Nobody
        }
    }

    /// Teams asked to review now.
    pub fn team_reviewers(&self) -> Vec<String> {
        self.review_requests
            .nodes
            .iter()
            .filter_map(|r| r.as_ref()?.requested_reviewer.as_ref()?.slug.clone())
            .collect()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRequest {
    #[serde(default)]
    pub requested_reviewer: Option<Reviewer>,
}

/// A user or a team; only a team has a slug. Only the glance asks for a user's login.
#[derive(Debug, Deserialize)]
pub struct Reviewer {
    #[serde(default)]
    pub login: Option<String>,
    #[serde(default)]
    pub slug: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Label {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct CommitNode {
    pub commit: Commit,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    #[serde(default)]
    pub committed_date: Option<Timestamp>,
    #[serde(default)]
    pub status_check_rollup: Option<Rollup>,
}

#[derive(Debug, Deserialize)]
pub struct Rollup {
    pub state: String,
    #[serde(default)]
    pub contexts: Conn<Context>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "__typename")]
pub enum Context {
    #[serde(rename_all = "camelCase")]
    CheckRun {
        name: String,
        #[serde(default)]
        conclusion: Option<String>,
        #[serde(default)]
        details_url: Option<String>,
        #[serde(default)]
        summary: Option<String>,
    },
    #[serde(rename = "StatusContext", rename_all = "camelCase")]
    Status {
        context: String,
        state: String,
        #[serde(default)]
        target_url: Option<String>,
        #[serde(default)]
        description: Option<String>,
    },
    #[serde(other)]
    Other,
}

impl Context {
    fn to_check(&self) -> Option<CheckRun> {
        match self {
            Context::CheckRun {
                name,
                conclusion,
                details_url,
                summary,
            } => Some(CheckRun {
                name: name.clone(),
                state: conclusion
                    .as_deref()
                    .map_or(CheckRollup::Pending, run_state),
                url: details_url.clone(),
                summary: summary.clone(),
            }),
            Context::Status {
                context,
                state,
                target_url,
                description,
            } => Some(CheckRun {
                name: context.clone(),
                state: rollup(state),
                url: target_url.clone(),
                summary: description.clone(),
            }),
            Context::Other => None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadNode {
    pub id: String,
    pub is_resolved: bool,
    #[serde(default)]
    pub is_outdated: bool,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub comments: Conn<CommentNode>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentNode {
    pub id: String,
    #[serde(default)]
    pub author: Option<Actor>,
    pub body: String,
    pub url: String,
    pub created_at: Timestamp,
}

impl CommentNode {
    pub fn author_login(&self) -> String {
        login(&self.author)
    }

    pub fn is_bot(&self) -> bool {
        self.author.as_ref().is_some_and(Actor::is_bot)
    }

    fn to_comment(&self) -> Comment {
        Comment {
            id: self.id.clone(),
            author: self.author_login(),
            is_bot: self.is_bot(),
            body_md: self.body.clone(),
            created_at: self.created_at,
            url: Some(self.url.clone()),
        }
    }
}

/// A check run conclusion as a rollup state.
fn run_state(conclusion: &str) -> CheckRollup {
    match conclusion {
        "SUCCESS" | "NEUTRAL" | "SKIPPED" => CheckRollup::Success,
        "FAILURE" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => {
            CheckRollup::Failure
        }
        _ => CheckRollup::Pending,
    }
}

/// A rollup or status-context state.
fn rollup(state: &str) -> CheckRollup {
    match state {
        "SUCCESS" => CheckRollup::Success,
        "FAILURE" | "ERROR" => CheckRollup::Failure,
        "PENDING" | "EXPECTED" => CheckRollup::Pending,
        _ => CheckRollup::None,
    }
}

impl PrNode {
    fn rollup(&self) -> Option<&Rollup> {
        self.commits
            .iter()
            .last()?
            .commit
            .status_check_rollup
            .as_ref()
    }

    fn rollup_mut(&mut self) -> Option<&mut Rollup> {
        let commit = self.commits.nodes.iter_mut().flatten().last()?;
        commit.commit.status_check_rollup.as_mut()
    }

    /// The cursor of the next page of `part`, if the server said there is one.
    pub fn next_cursor(&self, part: Part) -> Option<String> {
        match part {
            Part::Threads => self.review_threads.next_cursor(),
            Part::Checks => self.rollup()?.contexts.next_cursor(),
            Part::Comments => self.comments.next_cursor(),
        }
    }

    /// Adds a fetched page of `part`.
    pub fn absorb(&mut self, part: Part, mut page: PageNode) {
        match part {
            Part::Threads => self.review_threads.absorb(page.review_threads),
            Part::Comments => self.comments.absorb(page.comments),
            Part::Checks => {
                let more = page
                    .commits
                    .nodes
                    .iter_mut()
                    .flatten()
                    .last()
                    .and_then(|c| c.commit.status_check_rollup.take());
                if let (Some(r), Some(more)) = (self.rollup_mut(), more) {
                    r.contexts.absorb(more.contexts);
                }
            }
        }
    }

    pub fn snapshot(&self, pr: &PrRef) -> PrSnapshot {
        let mergeable = match (self.mergeable.as_str(), self.merge_state_status.as_deref()) {
            ("CONFLICTING", _) | (_, Some("DIRTY")) => Mergeable::Conflict,
            (_, Some("BEHIND")) => Mergeable::Behind,
            ("MERGEABLE", _) => Mergeable::Mergeable,
            _ => Mergeable::Unknown,
        };
        let host = match self.merge_state_status.as_deref() {
            _ if mergeable == Mergeable::Unknown => HostMerge::Checking,
            Some("CLEAN" | "UNSTABLE" | "HAS_HOOKS") => HostMerge::Allows,
            _ => HostMerge::Silent,
        };
        PrSnapshot {
            host,
            pr: pr.clone(),
            title: self.title.clone(),
            state: match self.state.as_str() {
                "MERGED" => PrState::Merged,
                "CLOSED" => PrState::Closed,
                _ => PrState::Open,
            },
            draft: self.is_draft,
            mergeable,
            review: match self.review_decision.as_deref() {
                Some("APPROVED") => ReviewDecision::Approved,
                Some("CHANGES_REQUESTED") => ReviewDecision::ChangesRequested,
                Some("REVIEW_REQUIRED") => ReviewDecision::ReviewRequired,
                _ => ReviewDecision::None,
            },
            checks: self
                .rollup()
                .map_or(CheckRollup::None, |r| rollup(&r.state)),
            head_sha: self.head_ref_oid.clone(),
            head_branch: self.head_ref_name.clone(),
            base_branch: self.base_ref_name.clone(),
            open_threads: self
                .review_threads
                .iter()
                .filter(|t| !t.is_resolved)
                .count() as u32,
            updated_at: self.updated_at,
            url: self.url.clone(),
            in_merge_queue: self.is_in_merge_queue,
            my_review: None,
            approvers: self
                .latest_reviews
                .iter()
                .filter(|r| r.state == "APPROVED")
                .map(|r| login(&r.author))
                .collect(),
        }
    }

    pub fn checks(&self) -> Vec<CheckRun> {
        self.rollup()
            .map(|r| r.contexts.iter().filter_map(Context::to_check).collect())
            .unwrap_or_default()
    }

    pub fn failed_checks(&self) -> Vec<String> {
        self.checks()
            .into_iter()
            .filter(|c| c.state == CheckRollup::Failure)
            .map(|c| c.name)
            .collect()
    }

    pub fn author_login(&self) -> String {
        login(&self.author)
    }

    pub fn thread_views(&self) -> Vec<ReviewThreadView> {
        self.review_threads
            .iter()
            .map(|t| ReviewThreadView {
                id: t.id.clone(),
                path: t.path.clone(),
                line: t.line,
                resolved: t.is_resolved,
                comments: t.comments.iter().map(CommentNode::to_comment).collect(),
            })
            .collect()
    }

    pub fn comments(&self) -> Vec<Comment> {
        self.comments.iter().map(CommentNode::to_comment).collect()
    }

    /// Every comment the poll saw: conversation, review bodies and review thread replies.
    pub fn remarks(&self) -> Vec<Remark> {
        let threads = self.review_threads.iter().flat_map(|t| t.comments.iter());
        self.comments
            .iter()
            .chain(self.reviews.iter())
            .chain(threads)
            .map(|c| {
                let login = c.author_login();
                // GraphQL drops the `[bot]` suffix that REST and the config use.
                let author = if c.is_bot() && !login.ends_with("[bot]") {
                    format!("{login}[bot]")
                } else {
                    login
                };
                Remark {
                    id: c.id.clone(),
                    author,
                    body: c.body.clone(),
                    url: c.url.clone(),
                    at: c.created_at,
                }
            })
            .collect()
    }

    /// My latest opinionated review, as the snapshot keeps it.
    pub fn my_review(&self) -> Option<MyReview> {
        let r = self.my_reviews.iter().last()?;
        let state = match r.state.as_str() {
            "APPROVED" => MyReviewState::Approved,
            "CHANGES_REQUESTED" => MyReviewState::ChangesRequested,
            "DISMISSED" => MyReviewState::Dismissed,
            _ => MyReviewState::Commented,
        };
        Some(MyReview {
            state,
            commit: r.commit.as_ref().map(|c| c.oid.clone()),
        })
    }

    /// Review threads for the my-comment scan, without bots' replies.
    pub fn seen_threads(&self) -> Vec<SeenThread> {
        self.review_threads
            .iter()
            .map(|t| SeenThread {
                id: t.id.clone(),
                resolved: t.is_resolved,
                outdated: t.is_outdated,
                notes: t
                    .comments
                    .iter()
                    .enumerate()
                    .filter(|(i, c)| *i == 0 || !c.is_bot())
                    .map(|(_, c)| Remark {
                        id: c.id.clone(),
                        author: c.author_login(),
                        body: c.body.clone(),
                        url: c.url.clone(),
                        at: c.created_at,
                    })
                    .collect(),
            })
            .collect()
    }
}

#[derive(Debug, Deserialize)]
pub struct MyReviewNode {
    pub state: String,
    #[serde(default)]
    pub commit: Option<Oid>,
}

#[derive(Debug, Deserialize)]
pub struct Oid {
    pub oid: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_query_aliases_each_pr_and_escapes_names() {
        let pr = |repo: &str, n| PrRef {
            provider: "github:github.com".into(),
            repo: repo.into(),
            number: n,
        };
        let q = batch_query(&[pr("o/r", 1), pr("a\"b/c", 2)], "octo-me");
        assert!(q.contains(r#"p0: repository(owner: "o", name: "r") { pullRequest(number: 1)"#));
        assert!(q.contains(r#"p1: repository(owner: "a\"b", name: "c")"#));
        assert!(q.contains("fragment Poll on PullRequest"));
        assert!(q.contains(r#"myReviews: reviews(last: 1, author: "octo-me", states: [APPROVED, CHANGES_REQUESTED, DISMISSED])"#));
        assert!(!batch_query(&[pr("o/r", 1)], "").contains("myReviews"));
    }
}
