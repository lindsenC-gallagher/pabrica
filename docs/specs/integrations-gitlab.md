# GitLab integration

## What it does

The GitLab provider does for merge requests (MRs) what the GitHub provider does for pull requests. It watches tracked MRs and your GitLab to-do items, emits the same normalized `IntegrationEvent`s, serves MR detail from cache, and can mark an MR ready or merge it when you say so.

Inside pabrica an MR is a `PrRef` with a GitLab provider id. The board, the orchestrator and the dynamic task rules do not know the difference.

## Behaviour the user sees

- **MR chips, dynamic tasks and PR review rows** behave exactly as they do for GitHub.
- **Your own `@claude` notes become Claude mention tasks**, and a later note by the Claude bot turns them **Answered** (green), as on GitHub (decision U2). Other people's `@claude` notes are ignored.
- **gitlab.com and self-hosted instances** both work. You can configure several.
- **Opening an MR** shows title, description, pipeline status, approvals and discussion threads in the native pane. `o` opens it in the browser.

## Polling design

| Loop | Call (REST v4) | Interval |
|---|---|---|
| **Tracked MRs** | `GET /projects/:id/merge_requests/:iid` per MR | 60 s for rows in flight, 5 min for the rest |
| **To-dos** | `GET /todos?state=pending` | 2 min |
| **Discovery** | `GET /merge_requests?scope=all&reviewer_username=<me>&state=opened` and `scope=created_by_me` | 5 min |
| **Detail** | discussions, pipelines, approvals for one MR | when `updated_at` changed, or on open |

- **Conditional requests**: every call goes through `CachedClient` with `If-None-Match`. GitLab returns ETags on most GET endpoints.
- **Rate limits**: the provider reads `RateLimit-Remaining` and `Retry-After` and applies the same slow-down rules as GitHub.
- **Diffing** uses the same snapshot comparison as GitHub.

## Field mapping

| pabrica | GitLab source |
|---|---|
| `draft` | `draft` (or `work_in_progress` on old servers) |
| `mergeable: Conflict` | `detailed_merge_status == "conflict"` or `has_conflicts` |
| `BranchBehind` | `detailed_merge_status == "need_rebase"` |
| `review: Approved` | approvals endpoint: `approved == true` |
| `checks` | `head_pipeline.status` |
| `CiFailed` / `TestsFailed` | failed jobs of the head pipeline, split by `test_check_pattern` on job name |
| `ReviewThread` | unresolved, resolvable discussions not started by you |
| `Mention` | to-do with `action_name` `mentioned` or `directly_addressed` |
| `ClaudeMention` | a non-system note on a tracked open MR, written by you, that says `@claude` as a whole word in any case (thread notes and plain notes alike); key = note id |
| `ClaudeAnswered` | a later non-system note by the username in `claude_bot` (default `claude`); the Claude Code "working" placeholder does not count; on first sight of an MR, mentions already answered make nothing |
| `ReviewRequested` | to-do with `action_name` `review_requested` |
| `PrMergeReady` | approved, pipeline success, `detailed_merge_status == "mergeable"`, not draft |

## Key types

```rust
pub struct GitlabConfig {
    pub id: String,              // "gitlab:gitlab.com"
    pub base_url: String,        // https://gitlab.com
    pub tls_ca_file: Option<PathBuf>,
    pub claude_bot: String,      // default "claude"
    pub track_claude_issues: bool, // default true
}

pub struct GitlabProvider { /* CachedClient, GitlabConfig, token */ }
impl Provider for GitlabProvider {
    // poll, pr_detail, search, act(MarkReady | Merge); work_item_detail returns Unsupported
}

// core: a PR on any host
pub struct PrRef {
    pub provider: ProviderId,    // "github:github.com", "gitlab:gitlab.example.com"
    pub repo: String,            // "group/sub/project" or "owner/repo"
    pub number: u64,             // MR iid or PR number
}
```

- **Auth**: a personal access token sent as `PRIVATE-TOKEN`, stored in the keyring. It needs `read_api`, plus `api` if you want mark-ready and merge from pabrica.
- **URL parsing**: `https://host/group/sub/project/-/merge_requests/42` becomes a `PrRef`. Project paths are URL-encoded in API calls.
- **MarkReady** removes the draft flag by updating the title through `PUT /projects/:id/merge_requests/:iid`. The implementer must check the current API for a dedicated field first.
- **Merge** calls `PUT .../merge` and only runs from an explicit `Command`.
- **GitLab issues are not work items** in version 1. A row can still link to an issue URL as a plain `EntityRef::Url`.
- **`@claude` on issues (U2)**: on the discovery interval, `GET /events?action=commented` (my last 50 comments, conditional GET) finds issues where my comment says `@claude`; `GET /projects/:id/issues/:iid` gives each one's page. Their notes (`/projects/:path/issues/:iid/notes?sort=asc`, paged) are read on discovery rounds, and every round for issues in `Tracked::issues` on this instance. The same rules as MRs apply: only my mentions, the bot's later note answers, first sight of an issue not on the board treats answered mentions as history. Events target `EntityRef::Url(<issue page>)`; note links are `<issue page>#note_<id>`. `track_claude_issues` turns it off.
- **Paging**: discussions, jobs and issue notes follow the `Link` header's `rel="next"`, 100 a page, at most 10 pages. A list of one page costs one call.
- **Refresh now** (`pr.refresh`): `Provider::refresh_pr(&pr)` polls one MR at once and returns its events; to-dos and discovery do not run.

## Build order

This provider comes after GitHub. It reuses `provider.rs`, `http.rs` and `poller.rs` unchanged. If it needs a change in one of those files, it asks stream S3 for it.

## Acceptance criteria

1. Tests run against recorded fixtures from a mock server.
2. Each row of the field mapping table has a test.
3. Diffing yields the same events as GitHub for the same scenario: draft to ready, approval, failed pipeline, conflict, merge.
4. A self-hosted base URL with a sub-path and a custom CA file works.
5. A 304 response returns the cached body.
6. A mention to-do produces one `Mention` event, and a second poll produces none.
7. Nested group paths parse and encode correctly.

## Status

**Done (S5, 2026-12-16).** Tests: `cargo test -p pabrica-integrations gitlab` (recorded fixtures through `FakeTransport`, no network). All seven acceptance criteria have tests.

- **`GitlabConfig::new(id, base_url)`** takes gitlab.com or a self-hosted root with a sub-path. `tls_ca_file` goes to the transport in `GitlabProvider::connect`.
- **Polling** is REST v4 with conditional GETs. Per tracked MR: the MR, its approvals and its discussions. Failed jobs of the head pipeline are read only when a failure is new. Cold MRs poll every 5 min, to-dos every 2 min, discovery every 5 min.
- **Snapshots** use the shared `PrSnapshot`, so `diff_pr` runs unchanged. The transition test matches the GitHub one event for event.
- **Review decision**: approved only when `approved` is true and someone approved (GitLab says `approved: true` when no rules apply). `requested_changes` maps to changes requested.
- **Merge status**: while GitLab rechecks (`checking`, `unchecked`), the last status holds for the same commit.
- **Events**: unresolved resolvable threads not started by you (bots flagged), mentions and review requests from to-dos, review requests and untracked MRs of mine from discovery.
- **`pr_detail`**: description, labels, all head-pipeline jobs, threads with file and line, and plain comments. Cached for instant opens.
- **`act`**: `MarkReady` uses the GraphQL `mergeRequestSetDraft` mutation, because REST has no draft field. `Merge` calls `PUT .../merge` with `squash` and the last seen head SHA, so GitLab refuses if the branch moved. `Rebase` is refused: GitLab sets fast-forward per project.
- **`GitlabProvider::parse_url`** turns an MR URL into a `PrRef`, nested groups and sub-paths included.
- **`@claude` (U2, 2026-12-17)**: all MR notes from the discussions call go through the shared `diff::claude_events`. Config key `integrations.gitlab.*.claude_bot`. Test: a two-poll fixture run where only my mention fires, then the bot's reply answers it.

- **Paging, issues and refresh (2026-12-17)**: see the bullets above. History found on first sight is now marked sent for MRs too. Tests: `discussions_past_the_first_page_are_read`, `my_claude_mentions_on_issues_then_the_bot_reply_become_events`, `issue_urls_parse_with_sub_paths_and_anchors`, `refresh_pr_polls_only_that_mr_now`.
- **Review fix (2026-12-17):** one MR that fails (other than sign-in or rate limit) is skipped and logged; the rest of the round goes on.
- **Inline images (2026-12-17):** relative `/uploads/<secret>/<file>` links in descriptions and notes become absolute project URLs (`rest::absolute_uploads`). `fetch_image` reads them through `GET /api/v4/projects/:id/uploads/:secret/:file` (`rest::upload_api_url`), which takes the token. Only the instance host gets the token. A redirect to object storage (GitLab.com sends signed Google Cloud Storage URLs) is followed without the token, over https to a public address only, or through the proxy when one applies (see `integrations-github.md`). Test: `uploads_become_absolute_then_api_urls`.

**Left**

- The engine (S8) must call `refresh_pr` for `pr.refresh`, and pass GitLab issue URLs from `ClaudeMention` rows back in `Tracked::issues`, as it does for GitHub.
- The engine (S8) must build `GitlabProvider` from `GitlabAccount` and call `act` only from explicit commands.
- **Unreadable issues (review 2 finding 8):** an issue or its notes that fail to read (403, 404, anything) are logged and skipped, so one issue never fails the round. Test: `an_issue_i_cannot_read_never_fails_the_round`.
- **My review on someone else's MR (2026-12-17):** `Approvals.approved_by` is read; my name there is `my_review: Approved` on an MR another person wrote. When the project drops approvals on a push, my approval disappears and `diff_pr` gives `MyApprovalReset`. Threads I started give the same `MyReviewComment` / `MyCommentAnswered` / `MyCommentResolved` events as GitHub; GitLab has no outdated flag, so only a reply counts as an answer. Test: `my_approval_removed_by_a_push_and_my_thread_answered_on_someone_elses_mr`.
