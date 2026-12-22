# Store and global search

## What it does

`pabrica-store` keeps everything in one SQLite file. It runs migrations, indexes text for global search with FTS5, and holds the HTTP cache the integrations use. Global search is the command palette: one box that finds rows, tasks, todos, agents, PRs, work items and commands.

## Behaviour the user sees

- **`Ctrl+K` opens the palette** from anywhere. Results appear as you type, with no wait, because they come from the local index.
- **Results are grouped**: Board (rows and tasks), Todos, Agents and sessions, Pull requests, Work items, Artifacts and decisions, Commands.
- **Remote results arrive after local ones.** GitHub, GitLab and ADO searches run in the background and append under "From GitHub" and so on. They are cached for 5 minutes.
- **Prefixes narrow the search**: `>` commands, `#` PRs and work items by number, `@` agents, `t:` todos.
- **A PR number finds the PRs in History**: `123` or `#123` lists every PR with exactly that number you opened before, newest visit first, above other matches. A PR result shows its repo (`owner/repo#123`), because numbers repeat across repos.
- **`Enter` opens the result** and records a history entry. `Ctrl+Enter` opens a remote result in the browser.
- **Commands** in the palette include every board action, page navigation, theme switch and "Ask Claude".
- **Nothing is lost on restart**: rows, sessions, history, filters and cached remote data are all in the database.

## Storage

- **File**: `<data>/pabrica.db`, in WAL mode, with foreign keys on.
- **Driver**: `rusqlite` with the `bundled` feature, so no system SQLite is needed and FTS5 is always present.
- **Threading**: one writer connection on a dedicated thread, reached through a channel. Reads use a small pool. The async API never blocks the engine loop.
- **Migrations**: numbered SQL files embedded in the binary, applied in order inside a transaction, tracked by `PRAGMA user_version`. A newer database than the binary makes the app refuse to start, with a clear message.

| Table | Holds |
|---|---|
| `rows`, `tasks`, `task_deps`, `row_deps` | The board |
| `agents`, `sessions`, `session_events` | Roster, sessions, transcript events |
| `artifacts`, `decisions` | Row outputs |
| `todos`, `reminders`, `links`, `attachments` | Todo page and links between entities |
| `history` | Things you opened |
| `notifications` | Notification feed |
| `pr_snapshots`, `work_item_snapshots`, `remote_details` | Cached remote state |
| `events_seen` | Integration event keys, for dedupe |
| `http_cache` | URL, ETag, Last-Modified, body, fetched time |
| `kv` | Small state: filters, window size, poll cursors |
| `usage` | Claude usage per turn and model: time, row, operation, model, and the whole `UsageRecord` as JSON (migration 2) |
| `actions` | The action log: time, actor type, kind, name, and the whole `ActionRecord` as JSON (migration 4). Append-only, never pruned |
| `search_index` | FTS5 virtual table |

## Key types

```rust
#[async_trait]
pub trait StoreApi: Send + Sync {
    async fn board(&self, filter: &BoardFilter) -> Result<Vec<(Row, Vec<Task>)>, StoreError>;
    async fn upsert_row(&self, row: &Row) -> Result<(), StoreError>;
    async fn upsert_task(&self, task: &Task) -> Result<(), StoreError>;
    async fn upsert_session(&self, s: &Session) -> Result<(), StoreError>;
    async fn append_session_event(&self, id: SessionId, ev: &AgentEventRecord) -> Result<(), StoreError>;
    async fn mark_event_seen(&self, key: &str) -> Result<bool, StoreError>; // false if already seen
    async fn search(&self, q: &SearchQuery) -> Result<Vec<SearchHit>, StoreError>;
    // ...one small method group per table
}

pub trait HttpCache: Send + Sync {
    fn get(&self, key: &str) -> Option<CacheEntry>;
    fn put(&self, key: &str, entry: CacheEntry);
}
pub struct CacheEntry { pub etag: Option<String>, pub last_modified: Option<String>,
    pub body: Vec<u8>, pub fetched_at: Timestamp }

pub struct Store;
impl Store {
    pub fn open(path: &Path) -> Result<Store, StoreError>;      // runs migrations
    pub fn open_in_memory() -> Result<Store, StoreError>;       // for tests
}

// core
pub struct SearchQuery { pub text: String, pub kinds: Vec<SearchKind>, pub limit: u32 }
pub struct SearchHit { pub target: EntityRef, pub kind: SearchKind, pub title: String,
    pub snippet: String, pub score: f32 }
```

## Search index

- **One FTS5 table**: `search_index(kind, ref_id UNINDEXED, title, body)` with the `unicode61` tokenizer and prefix indexes for 2 and 3 characters.
- **Kept current by the store**: every upsert of an indexed entity rewrites its index line in the same transaction.
- **Indexed**: rows, tasks, todos, artifacts, decisions, agents, cached PR titles and bodies, cached work item titles and descriptions.
- **Ranking**: `bm25` with title weighted above body, then a boost for open items and recently viewed ones.
- **Query handling**: user text is escaped and each word gets a prefix match, so `merg conf` finds "merge conflict".

The palette calls `Command::Search` for local hits and `Command::SearchRemote` for provider hits. Remote hits are stored in `remote_details`, so the next search finds them locally.

## Cache upkeep

`http_cache` entries unused for 30 days are deleted at startup. Session events of closed rows older than 90 days are trimmed. Both limits are config values.

## Acceptance criteria

1. A new database migrates to the latest version; an old one upgrades without data loss (tested with a version 1 fixture).
2. Every `StoreApi` method has a round-trip test on an in-memory database.
3. Search over 10,000 indexed items returns in under 20 ms.
4. Prefix, multi-word and quoted searches work, and odd input such as `"` or `*` never causes an SQL error.
5. Updating or deleting an entity updates the index in the same transaction.
6. `mark_event_seen` returns `false` on a repeat key.
7. The palette is fully usable from the keyboard.

## Status

- **Backups (2026-12-21):** once a day (at start, then checked hourly) `backup::daily` writes `<data>/backups/<date>/pabrica.db` with `Store::backup_to` (`VACUUM INTO`, never a plain file copy) and copies the config folder to `config/` beside it. It keeps the last 7 days and the newest of each of the 4 weeks before that. `Store::open` also writes `backups/before-migration-v<N>.db` before migrating an older schema. Secrets stay in the keystore. Before each rewrite `ConfigStore` copies `config.yaml` to `backups/config/config-<time>.yaml`, keeping the newest 10 (`keep_copies_in`). At start `Store::integrity_problems` runs `PRAGMA integrity_check`; a damaged database logs an error and skips the daily copies, so the good ones stay in the rotation. Settings → Data → Backups lists them (`backup.list`), with **Back up now** (`backup.now`, which replaces today's copy) and **Restore** (`backup.restore`, window only). Restore stages a marker; at the next start, before the config and database open, `backup::apply_pending_restore` moves the current database (with its WAL) and `config.yaml` to `backups/before-restore-<time>/`, which is listed too so a restore can be undone, then puts the backup in place. **Restore offer (2026-12-21):** at start, before the engine runs, `app::check_at_start` runs the integrity check and asks `ConfigStore::is_broken`. If either fails, `backup::restore_offer` names the problem and the newest dated backup that puts it right (for a broken config, the newest whose `config.yaml` loads). The window shows it in a red bar under the top bar (`RestoreBanner`, read with `backup.offer`) with **Restore <date> copy** and **Keep going**. A damaged database stages that backup with `backup.restore` and says to restart, with a **Restart now** button: it starts a new pabrica with `--restarted` (which waits up to 30 s for the old socket to close) and quits this one. A broken config puts back only `config.yaml`, now (`backup.restore` with `config_only`, `backup::restore_config`), keeping the database and the broken file in `before-restore-<time>/config/`; the config watcher loads it. A database that will not open at all (2026-12-22): `backup::recover_unopenable` moves it and its WAL to `backups/broken-<time>/`, puts the newest dated backup in its place and opens that; the bar then only says what happened, with Close. With no backup at all the app still stops before the window. Tests: `a_staged_restore_puts_the_backup_back_and_keeps_what_it_replaced`, `each_rewrite_keeps_a_copy_of_the_file_before_it`, `a_backup_is_a_whole_database_and_old_schemas_are_copied_before_migrating`, `keeps_seven_days_then_one_a_week_for_four_weeks`, `a_backup_holds_the_database_and_config_once_a_day`, `a_damaged_start_offers_the_newest_good_backup`, `a_database_that_will_not_open_is_swapped_for_the_newest_copy`, `the_button_names_the_copy_and_the_note_says_what_happens_next`.
**Store side done (S1).** 43 tests pass, clippy clean.

- **Done:** `Store` (sync, cheap `Clone`, one connection behind a mutex) with `open` (WAL, foreign keys) and `open_in_memory`. Migration 1 holds every table above; migrations run in order, each in a transaction, and a newer database is refused with `StoreError::TooNew`.
- **Done:** typed methods for rows, tasks, agents, sessions (with the Claude session id), transcripts, artifacts, decisions, todos, reminders, links, history, pins, notifications (deduped by key), PR and work item snapshots, detail panes, remote hits, seen events, `kv` and the HTTP cache (`HttpCache` trait).
- **Done:** FTS5 search over rows, tasks, todos, agents, artifacts, decisions, PRs and work items, kept current in the same transaction as each write. Prefix words, quoted phrases and palette prefixes (`#`, `@`, `t:`, `>`) work; punctuation never reaches FTS5. Ranking is bm25 (title 10x body), times 1.25 for open items, times up to 1.5 for things visited in the last 30 days. 10,000 items search in under 20 ms in release.
- **Done:** `prune(Retention)` for cache, transcript, history and read or resolved notifications (`data.notifications_days`, 90; unread ones stay). The engine runs it on its first tick and then once a day by the engine clock (2026-12-20). The action log, `task_status` and `events_seen` are kept: the first two are history you may want, and dropping a seen event key could let an old comment fire again.
- **Design change:** one mutex-guarded connection instead of a writer thread and read pool. Each call is short, and the engine runs them on a blocking thread.
- **Design change:** each table stores its query columns plus the whole entity as JSON, so new `#[serde(default)]` fields need no migration.
- **Done (U3):** migration 2 adds `usage`. `Store::add_usage` and `Store::usage_since(Option<Timestamp>)` (oldest first). No foreign keys, so totals survive pruned sessions and deleted chats. Tests in `tests/usage.rs`.
- **Left:** `attachments` table (no core type yet). Agents have no `EntityRef` variant, so agent hits point at `pabrica://agent/<id>`. Sessions are not indexed. Palette UI (AC 7) is S10.

**Palette UI done (S10):** `Ctrl+K` opens it from anywhere. Results are grouped (Recent, Board, Todos, Agents, Pull requests, Work items, Artifacts, Commands), ranked by the pure `palette::rank` with a boost for recent items, and capped at 8 per group. Prefixes `>`, `#`, `@`, `t:` narrow it. Commands are every shortcut action plus one per theme. Enter jumps to the item (detail pane, page or settings section) and records history. Fully keyboard driven. **Left:** `search.remote` results and `Ctrl+Enter` to open in the browser.
- **Task status history (2026-12-17):** migration 3 adds `task_status` (row, task, at, JSON `TaskStatusChange`), deleted with its row. `Store::add_task_status` and `task_status_for_row`. Test: `task_status_changes_round_trip_per_row_and_go_with_the_row`.
- **Paste a link (2026-12-19):** a query that is one `http(s)` URL shows a **Link** group first. For a GitHub or GitLab PR: "Open <title> in pabrica", "Review this PR" and "New feature from this PR". For an ADO work item: "Open … in pabrica", "New feature", "New bug" and "Track this work item". Any link also gets "Open in a pabrica tab" (the web view, even when `ui.webview` would send it to the browser) and "Open in the browser". A new-row choice opens the new-row dialog on that kind with the link filled in. The engine's `State::link_hits` turns the link into the PR or work item (titled from its snapshot when fetched) and any rows made from it, which still show under Board. Tests: `a_pasted_link_offers_new_rows_and_open_choices_first`, `searching_a_pasted_link_finds_the_pr_then_its_rows`.
- **Pasted link: one choice, no browser (2026-12-20):** links are spotted loosely: `google.com`, `www.google.com`, `localhost:3000` and `10.0.0.5:8080` count without a scheme (`palette::link_of` adds `https://`, or `http://` for localhost and IP addresses). File names such as `main.rs` are not links. The Link group has no heading. Every link ends with one row, `Open <typed text> in in-app browser`, which opens a web view tab; "Open in the browser" is gone. A plain link (not a PR or work item) shows only that row and skips the engine search. A PR or work item link keeps its rows above, and the engine is searched with the full URL so `github.com/o/r/pull/7` finds the PR. Tests: `loose_links_are_spotted_and_get_a_scheme`, `a_plain_link_offers_only_the_in_app_browser`.
- **Pin a link from search (2026-12-20):** every link's choices end with "Pin it". It adds `{title, url}` to `ui.pins` with `config.patch`, the same entry Settings → Pinned pages makes, so the sidebar shows it on the next `ConfigChanged`. The title is the PR or work item's title when search found it; else the page's `<title>` (`palette::title_from_html`, first 256 KB, 5 s timeout); else the host without `www.`. A URL already pinned is not added again. Tests: `pinning_a_link_takes_the_item_or_page_title`, `a_pin_is_added_once`.
- **Action log (2026-12-20):** migration 4 adds `actions` (time, actor type, kind, name, JSON `ActionRecord`), indexed on time, kind and actor. `Store::add_action` returns the new id; `Store::actions(&ActionFilter)` reads newest first with optional since, until, actor, kind, name and limit. Kept forever, as asked: `prune` leaves it alone. A line is about 300 to 600 bytes, so 1,000 actions a day is roughly 150 to 200 MB a year; if that grows too big, add a `Retention.actions` cut-off. Test: `actions_append_and_filter_newest_first`.
- **Action log holds everything (2026-12-20, telemetry agent).** The table is still called `actions`, though it now holds every event, not only actions; renaming it would need a migration for no gain. What lands in it:
  - **Engine** (`pabrica-orchestrator`): every command with who sent it (window reads included), every `Event` on the bus (through an `EventBus` tap), every saved change as `<entity>.saved` with a `changed` list of fields, task status moves, scheduler picks and wait reasons (`scheduler.pick`, `scheduler.wait`, a reason logged once until it changes), every effect (agent messages by kind only, pushes, toasts, provider actions), every message spawned work sends back (launches, exits, polls with rate and errors, cache hits, PagerDuty polls), agent session events mirrored as `session.<type>` with the transcript `seq` (no text), keystore reads and writes by key name, config loads and reloads with problems, API connections opening and closing, `app.start`, `app.stop` and `app.panic` (a panic hook writes on its own connection, after first appending the message, place, thread and backtrace to `<data>/crash.log`, since the app has no console), and engine ticks summed per minute.
  - **Window** (`pabrica-ui/src/telemetry.rs`): every dispatched action through one keystroke observer (shortcuts) and `telemetry::action` (clicks, palette, leader); typing as `typing` with a key count and the focused key context; clicks, drags and scroll gestures from one capture-phase mouse layer; mouse moves summed per second; a still mouse over 500 ms as `hover.dwell` (when a tooltip would show); focus changes, window focus, blur and resize; panels opening and closing; palette picks with the query; toasts shown and hidden; web view navigation, tabs, copies and web keys; Files tab opens and saves; LSP requests and results; vim keys as a count; render and other UI errors once per message.
  - **Never kept:** secret values, typed text, terminal bytes (only their size), editor contents, chat text (only its size).
- **Write path:** the engine sends lines to a background writer (`action_sink.rs`) that saves every 250 ms or 200 lines, whichever is first, holds at most 20,000, and logs `log.dropped` with a count past that. High-volume events (terminal output, chat streaming, terminal input and resize) are summed per second. The window batches its lines and sends one `actions.record_many` every 250 ms; past 5,000 buffered it counts drops as `ui.log.dropped`. `actions.list` flushes the writer first, so it sees everything sent before it.
- **Size:** about 30,000 to 80,000 lines on a working day at 300 to 600 bytes, so roughly 10 to 50 MB a day, or 4 to 12 GB a year. Kept forever, as asked; add a `Retention.actions` cut-off if that grows too big. Migration 5 adds an index on `(name, at)`.
- **Enforced by tests:** `every_method_is_logged_or_skipped_with_a_reason` (every API method has a line, or a reasoned entry in `SKIPPED`), `every_registered_action_is_logged_or_skipped_with_a_reason` (every gpui action, or a reasoned skip namespace), and exhaustive matches with no catch-all over `Event`, `Change`, `Effect` and the engine's internal messages, so a new variant does not compile until its line is written.
- **Pinned pages in search (2026-12-22):** the command palette also matches the sidebar's pinned pages (`ui.pins`) by title or URL, under a **Pinned pages** group after Recent. Picking one opens it in the web view. The pins load from config each time the palette opens. `palette::pins_of`, `palette::with_pins`, test `pinned_pages_match_by_title_or_url_and_open_in_the_web_view`.
