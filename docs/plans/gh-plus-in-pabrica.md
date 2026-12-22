# Plan: pabrica serves gh-plus

Status: replaced on 2026-12-19: pabrica rebuilds these features itself (see later.md). Since 2026-12-22 pabrica also has its own browser extension in `extension/`: a plain API client that calls a local endpoint (`crates/pabrica-api/src/http.rs`), not gh-plus's bridge. The feature table below is still the checklist; rows marked **Built** or **Left** say where each one stands. The bridge and proxy sections are dead. Nothing in `C:\Dev\gh-plus` changes, ever.

## Recommendation

Build the bridge's HTTP API in Rust, inside pabrica, on `127.0.0.1:47821`. It speaks the exact protocol the unchanged extension already uses. Routes not yet ported go to your own Node bridge, which pabrica starts on another port without touching gh-plus files. Background checks (CI, conflicts, `@claude`, ready, merge cleanup) become board tasks, where pabrica already models them. pabrica's web tabs load the extension folder read-only through WebView2's own extension support.

**Phase 1** is the listener, the port hand-over and the proxy, plus native `/hello`, `/heartbeat`, `/closed`, `/state`, `/tasks*` and `/settings*`. After it, Edge works against pabrica and looks the same. That proves the transport.

## The protocol pabrica must copy

Read from `gh-plus/bridge/server.mjs`, `bridge/lib/config.mjs` and `extension/background.js`.

- **Caller**: only the service worker. Content scripts use `chrome.runtime.sendMessage` (`GHP.api`) and `chrome.runtime.connect` (`GHP.stream`); the worker relays to `http://127.0.0.1:47821`, hard-coded.
- **Method**: `POST` with a JSON body. `pr` names the scope: `owner/repo#N`, `tfs:123` or a TFS board.
- **Auth**: no token. `allowed()` needs `Origin: chrome-extension://iemmndobcbaclgbcieddoeiphpcibcjd`, header `x-ghplus: 1`, and `Host` of `127.0.0.1:47821` or `localhost:47821`.
- **CORS**: `OPTIONS` answers 204 with that origin, headers `content-type,x-ghplus`, method `POST`.
- **Streaming**: no SSE or long-poll. Eight routes stream NDJSON, ending with `{type:"result"}` or `{type:"error"}`. A closed request aborts the run.
- **Liveness**: tabs ping `/heartbeat` every 15 s. Routes outside the `OPEN` set return 409 when the PR has no live tab.
- **One GET**: `/page/<32 hex>` serves a saved summary page, keyed by its token.

## Where each feature lands

**Board** means the board is the better home: the route just reports task state. **Part** means pieces exist. **Gap** means new Rust.

| gh-plus feature | Routes | pabrica today | Verdict |
|---|---|---|---|
| Ask Claude (PR, comment, diff) | `/chat`, `/chat/*`, `/chat/draft-reply`, `/chat/post-reply` | `orchestrator/src/chat.rs` `ChatStore::send`, `confirm`. Board-wide, no draft-and-post | **Built** (2026-12-20): a chat per PR and work item (`chat.for`), drafts as cards, Post via `chat.approve` (`chat.md`) |
| Ask Claude on TFS, approve cards | `/tfs/chat*`, `/approve` | Same chat; `confirm` is the approve card | **Built** (2026-12-20): reply, resolve and description cards with Post and Reject |
| Robot, task list | `/annotations`, `/tasks*` | Board, `Event::Activity` (U19) | **Built** (2026-12-22): `robot.jobs` lists what runs now, what waits on me and what finished lately, on the Inbox page and the extension's toolbar popup |
| Fix failing CI | (tick) | `FixCi`, `FixTests` from `CiFailed` (`core/src/rules.rs` `tasks_for_event`) | Board |
| Fix merge conflicts | (tick) | `ResolveConflict`, `UpdateBranch` | Board |
| `@claude` on PRs | (tick) | `ClaudeMention`, `rules::claude_answer_for` | Board |
| `@claude` on TFS items | `/wi/annotations` | ADO `Mention` task | **Built** (2026-12-20): the item's chat drafts the answer; posted on my Post, or by itself on a YOLO row |
| Addressed threads | in `/annotations` | `AwaitAuthor`, `CheckReply`, `rules::check_reply_for` | Board |
| Inbox colours, re-review | `/inbox*` | `ReReview`, rows | **Built** (2026-12-22): a new Inbox page (Alt+N) lists open PRs worst first, coloured by what they need (approval reset, answered, waiting, failing, conflict, changes, approved, ready); stacked PRs name their base. The extension colours github.com PR lists the same way (`inbox.get`) |
| Activate on draft, Resolve on ready | `/clicked`, `/ready/resolve` | `MarkReady`, `CleanupReady`, `ProviderAction::MarkReady` | Board |
| Merge cleanup | `/merge/cleanup` | `CleanupMerged`, `Provider::update_work_item` | Board |
| Checks on my TFS items | `/tfsme*` | `FillTfs`, ADO poller | **Built** (2026-12-22): `workitem.checks` finds my items with a ready PR to resolve, Feature Backlogs whose tasks are all closed, wrong states, unassigned tasks and missing sizes in a sprint. Each has a Fix (`workitem.fix`), which waits for OK in the window when the extension asks |
| Claude resolve, auto-resolve | `/resolve/*`, `/autoresolve` | `AddressComment`, `TriageComment`, `task.triage`, `ProviderAction::ResolveThread` | Board, keep diff-before-push |
| Verdict and author pills | in `/annotations` | `TriageComment` judges AI-written and agree | **Built** (2026-12-22): each review thread on the PR pane shows an author pill (AI account, AI disclaimer, or the triage's judgement) and a verdict pill (Claude agrees, disagrees, or is judging). The task keeps its `verdict` |
| Skill buttons, review panel | `/skills*`, `/findings*`, `/page/<id>` | `PrSummary`, `CodeReview` tasks | **Built** (2026-12-22): Summarise and Review on the PR pane (`pr.skill`). A code review ends with a JSON findings block; the pane lists the findings with Draft comment. Open summary page saves the newest summary as HTML (`pr.page`) |
| Specs tab | `/specs` | row history | **Built** (2026-12-22): the PR pane lists the changed specs (docs, specs, ADR and decisions Markdown, OpenAPI, `.feature`) with their diffs |
| Description check | `/describe/update` | none | **Built** (2026-12-20): Check description on the PR pane proposes a `pabrica-description` card; opt-out markers hide it and block the post |
| Work item check | `/workitem/ask` | `AB#` linking | **Built** (2026-12-20): Check work item gives a verdict per acceptance criterion in the PR's chat |
| Big PR, duplicates, team reviewers, translations | `/robot/ignore`, `/viewed` | none | **Built** (2026-12-20): warnings on the PR pane. **Built** (2026-12-22): the GitHub poll asks again for review from a team that vanished in the same poll as a new review of mine (`github/teams.rs`); not on drafts. Translations: **Built** (2026-12-22): the PR pane folds other-language `.po` files and pseudo-locales, naming their locales |
| Standup follow-ups | `/standup/undo` | todo list (`core/src/todo.rs`) | Part |
| Unslop | `/unslop` | none | **Built** (2026-12-20): Plain words on a card |
| Guard refusals | `/guard/seen` | `agents/src/contain.rs`, C7, C8 | Part |
| Settings, models | `/hello`, `/settings*` | Models section (U3) | Have |
| Liveness | `/heartbeat`, `/closed`, `/state` | none | Gap: small |

## Rust in place of Node

Everything pabrica runs is Rust. The only JavaScript is the unchanged extension.

| gh-plus uses | pabrica uses |
|---|---|
| Node `http` server | `axum` on `hyper 1.13`, `hyper-util`, `tower`, `tokio`. All but axum are already in `Cargo.lock` |
| `@anthropic-ai/claude-agent-sdk` | `pabrica-agents` `ClaudeDriver` (stream-json, DECISIONS C3) |
| `gh` CLI and GraphQL calls | `pabrica-integrations` GitHub and ADO providers on `reqwest` |
| `zod` | `serde` types |
| Secret filter, `AB#` and injection rules | `regex` |
| `run-hook.mjs` guard | a `pabrica hook` subcommand, next to `contain.rs` |
| DPAPI read token | `keyring` (pabrica's secret store) |
| JSON files in `~/.local/share/gh-plus` | SQLite via `pabrica-store` |

## The listener and the port hand-over

- **Where**: new module `crates/pabrica-api/src/http.rs`, calling the engine through the socket's `EngineHandle`. No new crate.
- **Checks**: the bridge's exact three, plus a 1 MB body cap. One extra on Windows: look up the TCP peer's process (`GetExtendedTcpTable`) and refuse agent processes, like `api/src/ancestry.rs`. An agent can forge `Origin` with curl; it cannot hide its process.
- **Streams**: NDJSON via `Body::from_stream`. A dropped body aborts the run.

Only one process can own 47821. Setting `ghplus.mode` picks how they share it:

| Mode | Who owns 47821 | Node bridge |
|---|---|---|
| `off` (default) | your bridge, as today | untouched |
| `proxy` | pabrica | pabrica starts it on 47822; unported routes go there |
| `native` | pabrica | not run |

Switching to `proxy`:

1. You click **Take over** in Settings. pabrica stops the `gh-plus bridge` scheduled task's node process.
2. pabrica binds 47821. The scheduled task's restart then hits exit 98 ("port in use") and its supervisor stops on its own.
3. pabrica writes a `gh-plus/config.json` under its own data folder with your settings and `port: 47822`.
4. pabrica runs `node C:\Dev\gh-plus\bridge\server.mjs` with `XDG_CONFIG_HOME` set to that folder. `config.mjs` reads the port from there. Data and cache stay in your usual gh-plus folders, so chats and findings carry over.
5. Proxied requests keep `Origin` and `x-ghplus` and rewrite `Host` to `127.0.0.1:47822`.

If the bind fails, pabrica stays `off` and says who holds the port. Switching to `off` stops pabrica's bridge and frees the port; your scheduled task picks it up within 5 minutes.

**Two writers.** The Node bridge's background checks keep running in `proxy` mode. As pabrica takes a check over, its copy of `config.json` turns the bridge's one off (`fixCi: false` and so on). That file is pabrica's, not gh-plus's.

## Web tabs: load the extension as it is

**Pick: WebView2 extension support.** wry 0.58.2 exposes it on Windows: `WebViewBuilderExtWindows::with_browser_extensions_enabled(true)` and `with_extensions_path(dir)`. wry calls `AddBrowserExtension` on each unpacked folder in `dir` (`wry/src/webview2/mod.rs` lines 662 and 1549).

1. Setting `ghplus.extension_path` defaults to `C:\Dev\gh-plus\extension`.
2. wry wants a parent folder, so pabrica makes `<data>/extensions/gh-plus` as a directory junction to it. Nothing is copied or written in gh-plus.
3. `webview/pane.rs` adds both builder calls in the Windows `configure`.
4. The manifest `key` pins the same extension ID, so `Origin` matches.

**Fallback: a shim.** If the spike fails, inject the content scripts with `with_initialization_script` and fake `chrome.runtime.sendMessage`, `connect`, `getURL` and `storage.*` over `with_ipc_handler`. That is about 150 lines of JS plus `web_accessible_resources` for mermaid. Use it only if native loading fails.

Risks:

- **Limited support.** WebView2 has no toolbar, so no popup or badge. `notifications` and `alarms` may be missing. Page features still work; pabrica's own UI shows the task list.
- **One data folder.** wry wants extension-enabled views in their own data folder. pabrica has one `WebContext` (`pane.rs` line 54), so turn extensions on for every tab.
- **Not on macOS or Linux.** wry loads no extensions there.
- **Spike first.** One day to confirm the MV3 service worker starts and can `fetch` `127.0.0.1`.

## Phases

| # | What | Size | What you see after |
|---|---|---|---|
| 1 | Listener, checks, modes, proxy, Node bridge launch on 47822. Native: `/hello`, `/heartbeat`, `/closed`, `/state`, `/tasks*`, `/settings*` | M | Edge works on pabrica. Toolbar task list also shows board jobs |
| 2 | Spike, then extension in web tabs | S + M | Robot and chat inside pabrica's GitHub and TFS tabs |
| 3 | Board takes the checks: FixCi, ResolveConflict, ClaudeMention, ReReview, AwaitAuthor/CheckReply, MarkReady, CleanupReady/Merged. `/annotations` reads task state | L | Each fix is a card you can watch, reassign or stop |
| 4 | Chats per PR and comment on `ChatStore`, draft-and-post, TFS chat, approve cards, unslop | L | Page chat and pabrica chat share history |
| 5 | Resolve and auto-resolve on `AddressComment`/`TriageComment`, diff shown before push | M | Thread fixes appear as tasks |
| 6 | Skills, findings, Specs tab, description and work item checks | L | Review buttons run as board tasks |
| 7 | Small gaps, inbox, outbound secret filter. `native` mode | M | No Node process. Your bridge stays installed for `off` |

## Decisions for you

**Status (2026-12-17):** the user agreed to all five recommendations below. Not started: wait for the user to say go before phase 1.

1. **Background work on the board or only while a tab is open?** *Recommend: board.* Chat and unslop still need a live tab.
2. **Your herdr session or pabrica's agents for CI and conflict fixes?** *Recommend: pabrica's agents*, with assign-to-me (U14) when you want it yourself.
3. **Port gh-plus's guard rules?** They are stricter than pabrica's containment. *Recommend: port the outbound secret filter and build-file rule in phase 3*; keep `contain.rs` for the rest.
4. **May pabrica stop your bridge's node process on Take over?** *Recommend: yes, only on that click.* The other way is to stop it yourself first.
5. **Data in `proxy` mode: share the bridge's data folders?** *Recommend: share*, so nothing is lost. Native routes import what they need into SQLite once.

## Other risks

- **Protocol drift.** The extension is at 2.59 and moves fast. Record real bridge request and response pairs as fixtures, and replay them against pabrica in tests.
- **`/annotations` is big.** It returns about 30 fields from 15 modules. Port it field by field; until then, merge pabrica's fields over the proxied answer.
- **Lost safety tests.** Port the cases from `test/injection.test.mjs` to Rust as each route goes native.
- **Your scheduled task.** It retries every 5 minutes. If pabrica closes without freeing the port cleanly, the bridge comes back, which is the safe fallback.
