# Azure DevOps integration

## What it does

The Azure DevOps (ADO) provider connects pabrica to an on-premises ADO / TFS server. You subscribe to a work item and it becomes a row. You link a work item to any other row. The provider watches for changes, serves a native detail view and feeds global search.

Version 1 covers work items only. ADO-hosted pull requests are out of scope (decision D21).

## Behaviour the user sees

- **Subscribe to a work item**: paste its URL or id in "New row". You get a work item row titled `<id> <title>`, with no pipeline. You add your own tasks, such as "Follow up with Sam in Teams" or "Attend the design meeting", and assign them to yourself or an agent.
- **Link a work item to a feature, bug or PR review row**: the row header shows a chip with id, type and state. A PR whose title or body has `AB#1234` links itself.
- **Open the work item** in the detail pane: title, type, state, assignee, iteration, description, acceptance criteria and comments, rendered as markdown. `o` opens it in the browser.
- **Changes show up**: when the state, assignee or comment count changes, the chip updates and you get a quiet notification. A comment that mentions you creates a Mention task assigned to you.
- **"Assigned to me" import**: the New row dialog lists your active work items so you can subscribe with one key.
- **Viewed work items appear in history** and in the sidebar's recent list.

## Polling design

| Loop | Call | Interval |
|---|---|---|
| **Tracked items** | `GET {base}/_apis/wit/workitems?ids=<up to 200>&$expand=relations` | 2 min |
| **Comments** | `GET .../workItems/{id}/comments` only for items whose `rev` changed | on change |
| **My items** | WIQL: assigned to me and not closed | 10 min, and when the dialog opens |
| **Search** | Work item search API when present, else WIQL `[System.Title] CONTAINS` | on demand, cached 5 min |

- **Change detection**: the store keeps the last `rev` per item. A higher `rev` means a `WorkItemChanged` event listing the changed fields.
- **Caching**: detail responses go through `CachedClient`. Opening an item shows the cached copy first.
- **On-prem care**: no public rate limit applies, but the poller still batches ids and never runs more than two requests at once.

## Key types

```rust
pub struct AdoConfig {
    pub id: String,                 // "ado:work"
    pub base_url: String,           // https://tfs.example.com/tfs/DefaultCollection
    pub project: String,
    pub api_version: String,        // default "6.0"; older servers need "5.0"
    pub tls_ca_file: Option<PathBuf>, // for a private certificate authority
}

pub struct AdoProvider { /* CachedClient, AdoConfig, token */ }
impl Provider for AdoProvider { /* poll, work_item_detail, search; pr_detail returns Unsupported */ }

// core
pub struct WorkItemRef { pub provider: ProviderId, pub project: String, pub id: u64 }

pub struct WorkItemSnapshot {
    pub wi: WorkItemRef, pub rev: u32, pub title: String, pub kind: String,   // Bug, Task, Feature Backlog...
    pub state: String, pub assigned_to: Option<String>, pub iteration: Option<String>,
    pub url: String, pub updated_at: Timestamp,
}

pub struct WorkItemDetail {
    pub snapshot: WorkItemSnapshot,
    pub description_md: String, pub acceptance_md: String,
    pub comments: Vec<Comment>, pub parent: Option<WorkItemRef>, pub children: Vec<WorkItemRef>,
    pub area: Option<String>, pub links: Vec<WorkItemLink>,   // serde default
    pub reason: Option<String>, pub repro_md: String, pub system_info_md: String,
    pub details: Vec<WorkItemField>,   // serde default; WorkItemField { label, value }
}
```

- **Auth**: a personal access token (PAT) sent as HTTP Basic with an empty user name. It lives in the keyring. It needs work item read scope.
- **HTML to markdown**: ADO stores rich text as HTML. The provider converts it once and caches the markdown. Inline images keep their attachment URLs; the detail pane loads them through `image.get`, which fetches them with the PAT (see Status).
- **Identity**: `identity()` reads the connection data endpoint so "assigned to me" and mention detection know who you are.
- **Read-only**: the provider writes nothing to ADO in version 1. Agents that need to update a work item use their own tools.

## Row behaviour

- A work item row stays open until you close it. It does not close when the work item closes, because your follow-up tasks may outlive it. A notification offers to close it.
- Manual tasks assigned to you sit in Waiting, not Blocked (see `data-model.md`).
- Removing the subscription keeps the row and drops the link.

## Acceptance criteria

1. Tests run against recorded fixtures from a mock server. None need a real ADO server.
2. Pasting `https://host/tfs/Collection/Project/_workitems/edit/1234` or `1234` resolves the same work item.
3. A raised `rev` produces one `WorkItemChanged` event naming the changed fields; an unchanged `rev` produces none.
4. A comment mentioning the configured identity produces one `Mention` event.
5. `AB#1234` in a PR title links the row to work item 1234.
6. Description HTML with a table, a list and an image converts to readable markdown.
7. A wrong PAT gives a clear "sign-in failed" state in Settings, and polling stops until it is fixed.
8. `api_version` and a custom CA file are honoured.

## Status

**Done (S4)** in `crates/pabrica-integrations/src/ado/`:

- **`AdoProvider`** implements `Provider` over `CachedClient`: PAT as Basic auth, `X-TFS-FedAuthRedirect: Suppress` so a bad PAT gives 401 (`ProviderError::Auth`), at most two requests at once, `api_version` (default `7.0`) and `tls_ca_file` from `AdoConfig::from_account`.
- **Identity** from `_apis/connectionData`.
- **Polling**: tracked items plus WIQL discovery every 10 min (assigned to me or `@Follows`, open; `@RecentMentions`). Servers without those macros fall back to "assigned to me". Items are batch-fetched (200 per call, `$expand=relations`).
- **Changes**: a raised `rev` gives one `WorkItemChanged` naming the changed fields (key `…:rev:N`). The first sighting is a baseline. Last-seen state sits behind the `WorkItemStore` trait (`MemoryWorkItems` for now).
- **Mentions**: comments are read only when `System.CommentCount` moved, or on first sight of a recently-mentioned item. A mention by id or `@Name`, not by me, gives one `Mention` event.
- **Detail**: the core `WorkItemDetail` carries the area path and every link (`WorkItemLink`: name, URL, and a native target: a work item, or a GitHub PR resolved from a hyperlink). `work_item()` still returns `AdoWorkItem` with the same two fields beside it. Description, repro steps, acceptance criteria and comments go through `htmd`. Cached copy first.
- **TFS form fields (2026-12-20)**: the detail also carries `reason` (`System.Reason`), `repro_md` and `system_info_md` (a Bug's Repro Steps and System Info, each in its own field; `description_md` is now only `System.Description`, and the search index reads both) and `details`: the Details group in form order, built by `wire::details` from the fields the item fetch already returns. Covered: Priority, Severity, Story Points, Effort, Size, Original Estimate, Remaining Work, Completed Work, Activity, Value Area, Risk, Tags, Found In, any `*.FixedIn` custom field as Fixed In, and Integrated In. A missing or empty field is left out; `3.0` shows as `3`. No extra request. Tests: `details_keep_form_order_and_skip_missing_or_empty_fields`, `detail_converts_html_and_reads_links`.
- **Search**: id, `AB#id` or URL fetches the item. Other text goes to the work item search API (`POST .../{project}/_apis/search/workitemsearchresults`, on `almsearch.dev.azure.com` in the cloud, `-preview.1` below 7.0), best match first. A server without it (any status but 401 or 429) falls back to a WIQL title search for the rest of the run; an index still building (non-zero `infoCode`, no results) falls back for that query only. Cached 5 min.
- **Comments on 5.0 and older**: api-version `5.0` and below use the `preview.2` comments API, which keys comments by revision with `revisedBy` / `revisedDate`. Both shapes are read.
- **Helpers**: `parse_work_item_id`, `ab_refs`, `html_to_markdown`, `assigned_to_me()`, `last_snapshot()`, `web_url()`.
- 17 tests on recorded fixtures through `FakeTransport`.

- **2026-12-17**: area and links on the core detail, 5.0 comments, work item search. Tests: `api_5_0_reads_the_revision_keyed_comments`, `comments_preview_follows_the_api_version`, `search_uses_the_work_item_search_api_when_there_is_one`, `search_falls_back_to_wiql_while_the_index_builds`, `search_url_on_the_cloud_and_old_servers`.

- **Inline images (2026-12-17)**: `Provider::fetch_image(url)` reads `_apis/wit/attachments/...` with the PAT through `CachedClient::get_image`. Only the collection's host gets the PAT; other hosts are refused before any request. A redirect to blob storage is followed without the PAT, over https to a public address only, or through the proxy when one applies (see `integrations-github.md`). The UI loads them through the `image.get` command (see `integrations-github.md`). Test: `attachment_images_are_fetched_with_the_pat_from_the_collection_host_only`.
- **Fake engine**: `workitem.get` answers from `fixtures::sample::work_item_detail` (area path, four links, an inline image served by `image.get`). `PABRICA_UI_DEMO=workitem:1234` opens it in the detail pane.

**Left**: the engine (S8) must answer `image.get` (see `integrations-github.md`).
- **My approval reset (2026-12-17):** not done. The ADO provider does not poll pull requests, so a vote reset on a new push cannot be seen yet. When it does, fill `PrSnapshot.my_review` from my reviewer vote (10 or 5 is Approved, 0 after a reset is `None`) and `diff_pr` raises `MyApprovalReset` as it does for GitHub.
- **Comments from Ask Claude cards (2026-12-20):** a `pabrica-reply` card in a work item's chat posts through `update_work_item` with only a comment (`System.History`), its markdown turned into HTML by `markdown_to_html` (the `markdown` crate, raw HTML escaped). Thread replies, resolves and descriptions are refused on a work item. Posting happens only when I click Post (see `chat.md`).
- **`@claude` asks (2026-12-20):** `mentions()` also turns my own comments that say `@claude` into `ClaudeMention`, and a later comment of mine carrying the 🤖 footer into `ClaudeAnswered`, with `diff::claude_events`. Person mentions are stripped first (`wire::without_person_mentions`), so a person called Claude does not count. Asks over 7 days old are left. Test: `my_recent_claude_asks_on_a_work_item_become_events_and_answers_close_them`. The item's Ask Claude chat writes the answer into the comment itself (`answer_in_comment`, see `chat.md`), so a comment with an "Answer:" part is neither an ask nor an answer to another one.
