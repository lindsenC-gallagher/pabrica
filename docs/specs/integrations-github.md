# GitHub integration

## What it does

The GitHub provider watches the pull requests (PRs) pabrica tracks and your notifications. It turns changes into normalized `IntegrationEvent`s, serves PR detail from cache, and performs the two write actions the app needs: mark ready for review, and merge. It also defines the `Provider` trait and the shared HTTP cache client that ADO and GitLab reuse.

## Behaviour the user sees

- **PR chips on rows update by themselves**: draft, open, approved, changes requested, merged, with check status.
- **New review comments, failed checks, conflicts and @mentions become tasks** within about a minute.
- **Your own `@claude` comments become Claude mention tasks** on the PR's row (decision U2). When the Claude app replies, the task turns **Answered** and green. Other people's `@claude` comments are ignored. The same goes for issues I commented on: my `@claude` there opens a row for the issue (see `orchestrator.md`).
- **PRs that ask for your review appear as PR review rows** (setting, on by default).
- **Opening a PR shows it at once** from cache, then refreshes quietly.
- **You do not hit rate limits.** The status bar shows remaining quota, and polling slows down when it runs low.
- **Several accounts and hosts work**, including GitHub Enterprise.

## Polling design

| Loop | Call | Interval | Cost control |
|---|---|---|---|
| **Tracked PRs** | One GraphQL query for up to 50 PRs by node id: state, draft, mergeable, review decision, check rollup, head SHA, thread count, `updatedAt`, the last 50 conversation comments, the last 20 review bodies and the first 20 comments of each review thread | 60 s for rows in flight, 5 min for the rest | About 1 point per batch |
| **Notifications** | REST `GET /notifications?participating=true` | The server's `X-Poll-Interval`, at least 60 s | `If-Modified-Since`; a 304 is free |
| **Discovery** | Search `is:open is:pr review-requested:@me` and `author:@me` | 5 min | 2 calls |
| **Detail** | REST threads, comments, check runs for one PR | When its `updatedAt` changed, or when you open it | `If-None-Match` with the stored ETag |

- **Diffing**: the poller keeps the last `PrSnapshot` per PR in the store and compares it with the new one. Each difference is one event.
- **Rate limits**: every response updates `RateState` from the `x-ratelimit-*` headers. Under 20% remaining, intervals double. Under 5%, only rows in flight are polled. A 403 or 429 with `retry-after` pauses the provider until then.
- **Refresh now**: `r` on a row forces one poll for that PR.

## Key types

```rust
// provider.rs (shared)
#[async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> ProviderId;                       // e.g. "github:github.com"
    async fn identity(&self) -> Result<Identity, ProviderError>;
    async fn poll(&self, tracked: &Tracked) -> Result<Vec<IntegrationEvent>, ProviderError>;
    async fn pr_detail(&self, pr: &PrRef, fresh: bool) -> Result<PrDetail, ProviderError>;
    async fn work_item_detail(&self, wi: &WorkItemRef, fresh: bool) -> Result<WorkItemDetail, ProviderError>;
    async fn search(&self, query: &str) -> Result<Vec<RemoteHit>, ProviderError>;
    async fn act(&self, action: ProviderAction) -> Result<(), ProviderError>;
    fn rate(&self) -> RateState;
}

pub enum ProviderAction {
    MarkReady(PrRef),
    Merge { pr: PrRef, method: MergeMethod },
}

// core
pub struct IntegrationEvent { pub key: String, pub at: Timestamp, pub target: EntityRef, pub kind: EventKind }

pub enum EventKind {
    PrOpened { draft: bool }, PrDraft, PrReady, PrApproved, PrChangesRequested,
    PrMergeReady, PrMerged, PrClosed,
    ReviewThread { thread_id: String, author: String, is_bot: bool, excerpt: String, url: String },
    CiFailed { head_sha: String, checks: Vec<String> },
    TestsFailed { head_sha: String, checks: Vec<String> },
    CiPassed { head_sha: String },
    MergeConflict, BranchBehind,
    Mention { author: String, excerpt: String, url: String },
    ReviewRequested,
    WorkItemChanged { fields: Vec<String> },
    ClaudeMention { comment_id: String, author: String, excerpt: String, url: String },
    // comment_id is the mention's; the rest describes the reply.
    ClaudeAnswered { comment_id: String, author: String, excerpt: String, url: String },
}

pub struct PrSnapshot {
    pub pr: PrRef, pub title: String, pub state: PrState, pub draft: bool,
    pub mergeable: Mergeable, pub review: ReviewDecision, pub checks: CheckRollup,
    pub head_sha: String, pub head_branch: String, pub base_branch: String,
    pub open_threads: u32, pub updated_at: Timestamp, pub url: String,
}
```

```rust
// http.rs (shared)
pub struct CachedClient { /* reqwest::Client, Arc<dyn HttpCache> */ }
impl CachedClient {
    /// Sends If-None-Match / If-Modified-Since from the cache. On 304 returns the cached body.
    pub async fn get_json<T: DeserializeOwned>(&self, req: CachedRequest) -> Result<Cached<T>, HttpError>;
}
pub struct Cached<T> { pub value: T, pub from_cache: bool, pub fetched_at: Timestamp }
```

`poller.rs` runs one loop per provider, calls `poll`, saves snapshots and sends events to the engine.

## Event rules

- **`PrMergeReady`** fires once when a PR is approved, its checks pass, it is mergeable and it is not a draft.
- **`TestsFailed` or `CiFailed`**: a failed check whose name matches `test_check_pattern` (default `(?i)test`) is a test failure. Failures on one head SHA are grouped into one event.
- **`ReviewThread`** fires per unresolved thread not started by you, human or bot (D12). Copilot's inline comments are ordinary threads by `copilot-pull-request-reviewer` (`__typename: Bot`), one thread each, so each gets its own event. Copilot's review summary (the review body) only lists those threads, so it raises nothing. `ignore_bot_comments: true` drops bot threads. The event key is the thread id.
- **`Mention`** comes from notifications with reason `mention` or `team_mention`.
- **`ClaudeMention`** fires once per comment that you wrote and that says `@claude` as a whole word, in any case (`@claude-bot`, `@claudette` and `x@claude.ai` do not count; code spans and quotes do). It scans conversation comments, review bodies and review thread comments on tracked open PRs. The key is the comment id.
- **Issues**: on the discovery interval, the search `is:issue is:open archived:false commenter:@me` (20 most recently updated, conditional GET) finds issues I commented on. An issue's comments (`/issues/{n}/comments`, 100 a page, up to 10 pages) are read when its `updated_at` changed since the last search, and every round for issues in `Tracked::issues`. Events target `EntityRef::Url(<issue page>)`. First sight of an issue that is not on the board treats answered mentions as history. `track_claude_issues` turns it off.
- **`ClaudeAnswered`** fires once when a later comment by the account in `claude_bot` (default `claude[bot]`) exists. GraphQL drops the `[bot]` suffix, so a bot author gets it back before the match, and a person called `claude` never counts. The app's "Claude Code is working…" placeholder is not an answer; the same comment counts once it is edited into the reply. The key is the mention's comment id.
- **First sight of a PR**: a mention that is already answered is history and makes no events.
- **Event keys are stable**, so a restart or a repeat poll never duplicates a task.
- **Paging**: the poll and detail queries ask for `pageInfo` on review threads and check contexts (detail: conversation comments too). Only a list that runs past 100 costs a follow-up query, one per extra page, at most 10 pages (1,000 items). REST lists follow the `Link` header's `rel="next"`; when a 304 drops that header, a full page leads to `page=N+1`.
- **Refresh now** (`pr.refresh`): `Provider::refresh_pr(&pr)` polls that one PR at once, outside the hot/cold schedule. It stores the snapshot and returns the new events, like a poll. Notifications and discovery do not run. Other providers return `Unsupported`.

## Auth

A personal access token per account, stored in the keyring (see `config-and-secrets.md`). Classic or fine-grained both work.

- **Fine-grained:** resource owner is the org (one owner per token). Repository permissions: **Contents** read and write (merge), **Pull requests** read and write (draft PR, mark ready, reply and resolve), **Issues** read, **Metadata** read. Fine-grained tokens cannot read notifications, so @mentions are off: on a 403 from `/notifications` the provider stops asking for the rest of the run and the poll carries on (test `a_token_that_cannot_read_notifications_still_polls_the_rest`).
- **Classic:** `repo` and `notifications`. Authorize it for the org's SSO.

## Acceptance criteria

1. Tests use recorded JSON fixtures and a mock HTTP server. None touch the network.
2. Diffing two snapshots yields exactly the expected events for: draft to ready, approval, failed check, conflict, merge.
3. A second identical poll yields no events.
4. A 304 response returns the cached body and `from_cache: true`.
5. Low quota doubles the interval; a `retry-after` pauses polling.
6. `MarkReady` and `Merge` call the right endpoints and are only reachable through an explicit `Command`.
7. `pr_detail` returns title, markdown body, checks and threads for the native pane.

## Status

**Done (S3, 2026-12-16).** Tests: `cargo test -p pabrica-integrations` (fixtures and a fake transport, no network).

- **`http.rs`**: `CachedClient` over an `HttpTransport` trait (`ReqwestTransport` for real, `FakeTransport` in tests). Conditional GETs from `pabrica_store::HttpCache`; `MemoryCache` until the store backs it. Rate state per `x-ratelimit-resource` (GitLab `ratelimit-*` too). A 429, or a 403 with `retry-after` or zero remaining, pauses the client, and nothing is sent until the pause ends. `Auth` covers Bearer, Basic (ADO) and a custom header (GitLab), plus a custom CA file and a concurrency cap.
- **`provider.rs`**: the `Provider` trait as above, `HttpError` to `ProviderError` mapping, and `SnapshotStore` with `MemorySnapshots`.
- **`diff.rs`** (shared with GitLab): `diff_pr(prev, next, failed_checks, test_pattern)`, `is_merge_ready`, `split_failures`. The first sight of a PR reports only standing conditions.
- **`poller.rs`**: `spawn(provider, cfg, watch<Tracked>, flume::Sender<PollUpdate>)` returns a `PollerHandle` with `refresh_now()`. It applies jitter, error backoff, doubling under 20% quota, hot-only under 5%, and honours `retry-after`.
- **`github/`**: one GraphQL batch per 50 PRs, with threads and failed check names. Cold PRs poll every 5 min. Notifications drive @mentions, checked against the latest comment. Discovery finds review requests and untracked PRs of mine (`PrOpened`). `pr_detail` uses one GraphQL query and is cached for instant opens. `act` does mark-ready (GraphQL mutation) and merge (`PUT .../merge` with the approved `sha`; a 409 means the head moved).
- **`@claude` (U2, 2026-12-17)**: `diff::claude_events` (shared with GitLab) turns the poll's comments into `ClaudeMention` / `ClaudeAnswered`. Config key `integrations.github.*.claude_bot`. Tests: whole-word and case matching, only my mentions, the working placeholder, first sight, and a two-poll fixture run.
- **`@claude` on issues (2026-12-17)**: see Issues above. History found on first sight is marked sent, so a later poll does not raise it (PRs too). Test: `my_claude_mentions_on_issues_then_the_bot_reply_become_events`.
- **Paging and refresh (2026-12-17)**: see Paging and Refresh now above. `CachedClient::get_pages` and `http::next_link` are shared with GitLab. Tests: `threads_and_checks_past_the_first_page_are_read`, `a_pr_with_one_page_costs_one_query`, `refresh_pr_polls_only_that_pr_now`, and the `get_pages_*` tests in `http.rs`.
- **Review comments (2026-12-17):** `ignore_bot_comments` now reaches the provider (it was read from config but never used). New `ProviderAction::ResolveThread { pr, thread_id, body }`: one GraphQL request with `addPullRequestReviewThreadReply` then `resolveReviewThread` (GitLab: a discussion note, then `PUT ...?resolved=true`). Tests: `each_open_copilot_comment_is_its_own_thread_event_and_the_summary_is_not` (fixture `copilot_review.json`, shaped like a live Copilot review), `ignore_bot_comments_drops_copilot_threads_only`, `resolve_thread_replies_then_resolves_in_one_mutation`, and GitLab's `resolve_thread_adds_a_note_then_resolves_the_discussion`. The orchestrator side is in `orchestrator.md`.
- **Review fixes (2026-12-17):** a failed GraphQL chunk keeps the earlier chunks' events for the next round; one bot reply answers only one of my mentions (in order); the sent-key set is capped at 20,000.
- **Rate limits and cache (2026-12-17):** `StoreProviders` backs `HttpCache` and `SnapshotStore` with the SQLite store, so ETags and cached details survive a restart. A REST 304 does not count against the primary limit and keeps the stored body with a new `fetched_at`. GraphQL has no conditional requests, so the pane detail is served from cache and refreshed at most once a minute (see `orchestrator.md`). `CachedClient::observe` now also pauses on: a GraphQL 200 with no data and a rate-limit error (until `x-ratelimit-reset`); a 403 whose body names a secondary rate limit; and a 2xx with `Retry-After` (ADO sends this) or zero remaining, which still returns its body. With no `Retry-After` and quota left, the pause is 1 min, doubling per throttle in a row up to 15 min; a reset time is used only when the quota is spent. Tests: `graphql_rate_limit_on_a_200_pauses_until_reset`, `secondary_limit_without_a_time_waits_a_minute_not_the_hour`, `fallback_pause_doubles_up_to_fifteen_minutes`, `retry_after_on_a_success_keeps_the_body_then_pauses`, `not_modified_keeps_the_body_and_moves_fetched_at`, `a_reply_with_data_that_mentions_rate_limits_is_not_a_throttle`.

**Left**

- AC 6: the engine (S8) must call `act` only from `PrMarkReady` / `PrMerge` commands.
- The engine (S8) must call `refresh_pr` for `pr.refresh`, send the events as a poll update, then call `pr_detail(pr, true)` for the pane.
- **Unreadable issues (review 2 finding 7):** an issue is marked seen only after its comments are read; one that fails to read is logged and skipped, never failing the round. Test: `an_unreadable_issue_is_skipped_and_not_marked_seen`.
- **Inline images (2026-12-17):** bodies and comments show their images instead of broken links. Tests: the `images_*`, `a_sign_in_page_*`, `oversized_images_are_refused` and `sniffs_image_types` tests in `http.rs`.
  - **`Provider::fetch_image(url) -> FetchedImage`** (`content_type`, `bytes`). The default is `Unsupported`.
  - **`CachedClient::get_image(url, &ImageHosts)`** follows up to five redirects by hand. The token goes only to `ImageHosts::signed_in` (the provider's own `host[:port]`); every other hop is sent without it. A URL whose first host is not the provider's is refused before any request.
  - **Redirects to object storage** (GitLab.com to Google Cloud Storage, GitHub to `*.githubusercontent.com`, S3, Azure Blob) are followed. A hop off the provider's image routes must be `https` and every address its name resolves to must be public: loopback, private, link-local (cloud metadata), CGNAT, unique-local, IPv4-in-IPv6 forms and `localhost` names are refused. With no proxy, the name is resolved once and the connection is pinned to that address, with no token or cookies (`HttpTransport::resolve`, `send_pinned`). Tests: `a_signed_redirect_to_public_storage_is_followed_without_the_token`, `off_host_redirects_to_plain_http_or_private_addresses_are_refused`, `public_addresses_are_told_from_reserved_ones`.
  - **Behind a proxy (2026-12-17)**: when a proxy applies to the hop (`HttpTransport::uses_proxy`), the hop goes through that proxy as an https CONNECT tunnel to `host:443`, still without the token (`send_proxied`). `https`, `localhost` names and literal private or loopback addresses are still refused. The proxy resolves the name, so the public-address check cannot run on the address it connects to: the proxy is trusted network infrastructure. Without this, networks that force a proxy could not load object-storage images. Tests: `behind_a_proxy_an_off_host_hop_goes_through_it_without_the_token`, `behind_a_proxy_literal_private_addresses_and_localhost_are_still_refused`.
  - **Proxies for provider calls**: reqwest (feature `system-proxy`) reads `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY`, then the OS settings (on Windows the Internet Options proxy in the registry; a PAC script or WPAD auto-detect is not read). `network.proxy` (`TransportOptions::proxy`, `*Config::proxy`) replaces all of them, including `NO_PROXY`. The same rules decide the image hop route (`proxy_matcher`). Tests: `network_proxy_overrides_the_environment`, `a_bad_network_proxy_is_a_setup_error`.
  - **Limits**: bodies over `MAX_IMAGE_BYTES` (10 MB) are refused, by `Content-Length` and while streaming. The type is read from the bytes, so a sign-in page (HTML) is never taken for an image.
  - **Cache**: a good image is kept in the HTTP cache under `image <url>` and served without a request after that. Upload URLs never change content.
  - **GitHub**: API and web hosts are signed in. On github.com, `*.githubusercontent.com` (the image CDN) is fetched without the token.
  - **UI**: `markdown::RemoteImages` is the PR and work item panes' `image_source`. Web URLs load through the `image.get` command as a gpui `Asset`; other sources are untouched.
- **Left (engine, S8):** answer `Command::ImageGet { provider, url }` by calling that provider's `fetch_image(&url)` in a spawned task, like `workitem.get`, and reply `Reply::Image { content_type: Some(img.content_type.into()), bytes: img.bytes }`. An unknown provider is `not_found`.
- **My review on someone else's PR (2026-12-17):** the poll query adds `myReviews: reviews(last: 1, author: <my login>, states: [APPROVED, CHANGES_REQUESTED, DISMISSED])` per PR and `isOutdated` on threads. On a PR another person wrote, `PrSnapshot.my_review` holds my latest opinionated review; on mine it stays `None`. `diff_pr` gives `MyApprovalReset` when it leaves Approved (a stale-review dismissal) and `MyApproved` when it comes back. Threads I started give `MyReviewComment` (with `wants_change` from `rules::comment_wants_change`), `MyCommentAnswered` once a reply follows my last note or the thread goes outdated, and `MyCommentResolved` (`diff::my_thread_events`). Tests: `my_review_on_someone_elses_pr_tracks_approval_and_my_threads`, `my_own_pr_has_no_review_of_mine_and_no_my_comment_events`, `diff::my_approval_reset_and_reapproval`, `diff::my_thread_tests`.
- **Merge queue (2026-12-18):** the poll and detail queries read `isInMergeQueue` into `PrSnapshot::in_merge_queue`; the diff fires `MergeQueueLeft` when it goes from true to false on an open PR. A merge first asks whether the base branch has a merge queue (`repository.mergeQueue(branch)`). If so it enqueues the PR, with `expectedHeadOid` set to the approved head, and reports `ActOutcome::Queued`; otherwise it merges as before. Tests: `a_branch_with_a_merge_queue_gets_the_pr_queued_not_merged`, `leaving_the_merge_queue_unmerged_fires_once_and_merging_from_it_is_a_merge`.
- **Posts from Ask Claude cards (2026-12-20):** new `ProviderAction::Reply { pr, thread_id, body }` (a thread reply through `addPullRequestReviewThreadReply`, or a PR comment through `POST /issues/{n}/comments` when `thread_id` is `None`) and `ProviderAction::UpdateDescription { pr, body }` (`PATCH /pulls/{n}`). `ResolveThread` with an empty body now only resolves. `Provider::pr_diff(pr)` reads `GET /pulls/{n}` with `Accept: application/vnd.github.diff`; a header the caller sets replaces the client's default one. GitLab gets the same three: discussion or MR notes, and `PUT` of the MR description. The engine calls these only for a card I approve in the window (see `chat.md`). Test: `replies_comments_descriptions_and_diffs_go_to_the_right_routes`.
- **Comment on a line (2026-12-24):** `ProviderAction::Comment` reads the PR for its head commit, then posts to `POST /pulls/{n}/comments` on the new side of the diff, or on the whole file with no line. A 422 becomes a message that the line must be in the diff. Test: `a_review_comment_goes_on_its_file_and_line`.
- **PR size and team reviewers (2026-12-20):** `pr_detail` also asks for `additions`, `deletions`, `changedFiles` and the teams in `reviewRequests`, as `PrDetail.size` and `PrDetail.team_reviewers`. The PR pane's small checks use them (see `chat.md`). GitLab gives `None` for both.
