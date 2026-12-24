# Control API and CLI

## What it does

pabrica can be driven from a shell. The running app listens on a local socket, and `pabrica api <method> [json]` sends one request and prints the JSON reply. A Claude session uses this to read and change the board, todos, themes and config. It replaces a Model Context Protocol (MCP) server, the way herdr does it.

The agents pabrica runs use the same API to report that a task is done or blocked.

## Behaviour the user sees

```
$ pabrica api board.get '{"filter":{"blocked":true}}'
{"ok":true,"result":{"rows":[...]}}

$ pabrica api row.create '{"kind":"bug","title":"Crash on empty config","repo":"pabrica"}'
{"ok":true,"result":{"id":"row_01J..."}}

$ pabrica api theme.set '{"name":"Harbour Night"}'
{"ok":true,"result":null}
```

- **`pabrica`** with no arguments opens the GUI. If one is already running, it brings that window to the front and exits.
- **`pabrica api <method> [json]`**: params come from the argument, or from stdin when the argument is `-`. Exit code 0 on success, 1 on an API error, 2 when the app is not running.
- **`pabrica api --list`** prints every method with a one-line description.
- **`pabrica api docs`** prints `docs/api.md`, which is embedded in the executable.
- **`pabrica api events.subscribe '{"topics":["board"]}'`** streams one JSON event per line until interrupted.
- **`--pretty`** indents the output.
- **`demo`** (U6) is window-only and works only in the demo profile: the Demo controls window uses it to inject integration events, drive scripted agents, auto-play, tick and jump the clock. The socket gets `forbidden`, and a normal profile refuses it even in debug builds.
- **`pabrica api --demo <method>`** talks to the demo app's socket (`pabrica-demo-<user>` / `pabrica-demo.sock`, U6). The engine gives every agent, chat and terminal it starts `PABRICA_SOCKET` set to the socket it serves, so an agent's `pabrica api` calls reach the app that started it.

## Transport

- **Socket**: the `interprocess` crate's local sockets. A named pipe `pabrica-<user>` on Windows, a Unix socket at `$XDG_RUNTIME_DIR/pabrica.sock` elsewhere. `PABRICA_SOCKET` overrides both.
- **Windows pipe security**: the pipe is created first-instance with a DACL for the current user only. The client checks that the serving process runs as the same user before sending anything. A lock file `pabrica.lock` in the data folder stops a second engine on the same database.
- **Access**: the socket is only open to the current user (pipe security descriptor on Windows, mode `0600` on Unix). A plain client needs no token.
- **Callers under an agent**: when a connection is accepted, before any request is read, the server reads the client's process id (`GetNamedPipeClientProcessId` on Windows, `SO_PEERCRED` on Linux). It asks whether the client is in an agent's group: the job's own process list on Windows (`QueryInformationJobObject`), the process group on Linux. If not, it walks the client's parents. If either finds an agent process the engine started (a task agent or a chat), every request on that connection must carry `PABRICA_SESSION_TOKEN`, or it gets `forbidden`. A token with no session id is bound to that agent's session, and a different session id is refused. While any agent runs, a client that is gone, missing from the live process table, or cannot be opened counts as unknown and needs a token too. Unrelated clients (your terminal, scripts, other apps) are not affected. See `agents-claude.md` for the groups and their limits.
- **Writes the window must allow (DECISIONS C7)**: a group or a walk can be escaped (WMI, Task Scheduler, COM). So a socket call with no session token may read anything, but `config.patch`, `secret.set`, `secret.delete`, `terminal.*` and any write to a task or row a running agent owns wait for a `confirm_request` card in the window: Allow once, Allow this connection for 10 minutes (`app.confirm` with `for_connection`, not offered for settings, secrets, terminals and YOLO), or Deny. No answer in two minutes is `denied`. The server numbers each connection (`EngineHandle::with_connection`) so a connection can be allowed. In-process calls from the window are never asked. A `config.patch` card lists every key the patch changes, one per line, so a harmful key cannot hide behind a long value.
- **`events.subscribe`**: the server asks the engine first (`Command::EventsSubscribe` answers `ok`), so the token, the standing rules and the method's `Read` access apply as for any call; a review of someone else's code is refused (C11). A `{"terminal": N}` topic is refused on the socket unless the caller is the agent session that terminal belongs to; the window subscribes in process.
- **`app.action` runs a list of allowed actions (2026-12-23):** `pabrica_core::SOCKET_ACTIONS` names the UI actions a socket client may run; any other name gets `forbidden`. It replaces a list of refused names, which missed `rest::Send` (it sent a keystore secret to any server) and library actions such as `input::Enter`. Refused: anything that ends in a method the socket must confirm or may not call, plus sending, scripts, deletes, config saves, links and dialog answers. Navigation, filters, `board::NewRow` and `pabrica::Quit` (`scripts/watch.ps1`, the rebuild flow) still work. `todo::Undo` and `pabrica::UndoDelete` are refused too: undo can close a promoted row, and put back a removed account, repo or token without a card. Tests: `a_socket_client_cannot_make_the_window_send_a_keystore_secret`, `app_action_from_the_socket_runs_only_listed_actions`, and in the UI `every_action_is_marked_for_the_api_or_the_window`, which fails when a new action is in neither list.
- **Images**: `image.get` is refused from agent and chat sessions. Its bytes go out as base64.
- **Framing**: one JSON object per line in each direction. A request line may be at most 4 MiB (`MAX_LINE`); a longer one gets an `invalid_params` error with id 0 and the connection closes. Each transport (pipe, TCP port) serves at most 64 connections at once (`MAX_CONNECTIONS`); more are closed at accept.
- **Action log**: a pipe client that is not under an agent logs `api.connect` and `api.disconnect` as before. Any other client (the TCP port, an unknown or agent caller) is logged only once a request gets past the token check, and a request with a bad token is never logged.

```json
{"id": 1, "method": "task.close", "params": {"id": "task_01J...", "resolution": "done"}}
{"id": 1, "ok": true, "result": null}
{"id": 2, "ok": false, "error": {"code": "not_found", "message": "No task task_01X"}}
```

## Methods

Method names are the serde names of `core::protocol::Command` variants, so the API and the UI can never drift apart. **Protocol 2 (2026-12-22):** the old names `devops.logs.query`, `app.screen_set`, `id` on `chat.get` / `chat.delete` and `row_id` on `artifact.add` are no longer read; `app.info` reports `protocol: 2`. Test: `old_method_and_param_names_are_refused_since_protocol_2`.

| Group | Methods |
|---|---|
| **board** | `board.get` |
| **row** | `row.get`, `row.create`, `row.update`, `row.move`, `row.close`, `row.split` |
| **task** | `task.get`, `task.create`, `task.update`, `task.close`, `task.reopen`, `task.complete`, `task.block`, `task.reply`, `task.retry` |
| **agent / session** | `agent.list`, `session.list`, `session.transcript`, `session.permission` |
| **artifact / decision** | `artifact.add`, `artifact.list`, `decision.add`, `decision.list` |
| **todo** | `todo.list`, `todo.create`, `todo.update`, `todo.done`, `todo.delete`, `reminder.set` |
| **search / history** | `search`, `search.remote`, `history.list` |
| **integration** | `pr.get`, `pr.refresh`, `pr.refresh_all`, `row.update_branch`, `pr.mark_ready`, `pr.merge`, `workitem.get`, `image.get`, `integration.status` |
| **config / theme** | `config.get`, `config.patch`, `secret.set`, `secret.status`, `theme.list`, `theme.get`, `theme.set`, `theme.save` |
| **rest** | `rest.send` |
| **orchestrator** | `orchestrator.status`, `orchestrator.pause`, `orchestrator.resume` |
| **actions** | `actions.list`, `actions.record` (and the CLI-only `actions.export`) |
| **app** | `app.focus`, `app.navigate`, `app.screen`, `notify`, `events.subscribe`, `version` |

- **`app.screen`** returns what is on screen now: page, selection and filter. The chat feature uses it.
- **`app.navigate`** opens a page or an entity in the GUI. A URL route opens only `http`, `https` or `mailto`; anything else (`file:`, `ms-msdt:`, `search-ms:`) is dropped, so a link cannot run a program (DECISIONS C9).
- **Who may call what.** Each entry in `Command::METHODS` has an `Access` level, and every caller check reads it. `docs/api.md` prints it after each method's help.

  | Access | Window | Plain API client | Agent session | Chat |
  |---|---|---|---|---|
  | `Read` | yes | yes | yes, not on an untrusted row | yes |
  | `UntrustedRead` | yes | yes | yes, own row only when untrusted | yes |
  | `ReadNoSession` | yes | yes | no | no |
  | `Write` | yes | yes (my OK if an agent owns the target) | own task or row | asks unless changes are allowed |
  | `ChatAsk` | yes | as `Write` | own task or row | always asks |
  | `AgentDenied` | yes | as `Write` | no | always asks |
  | `NoSession` | yes | as `Write` | no | no |
  | `Confirm` | yes | my OK in the window | no | always asks |
  | `WindowOnly` | yes | no | no | no |

  `app.action` is `NoSession`; `app.navigate`, chat writes, `task.reply`, `notification.*` writes and `dnd.set` are `AgentDenied`; `chat.confirm` and `chat.set_allow_writes` are `WindowOnly` (security review, 2026-12-20).
- **The confirm dialog (2026-12-23):** the first line says in plain words what the client wants, such as "An API client wants to change your settings". Then comes one line per setting, old value to new value (`app.zoom: 1.0 -> 1.2`). Every key is named and secrets show as `(hidden)`. A list shows each entry added or removed. Long text starts at the first difference. Anything over 2,000 characters says how much is cut (`setting_changes`). The command name is in small text. The buttons wrap and long text scrolls, so every button is inside the dialog at any window or font size. J, K, the arrows, PageDown, PageUp, Ctrl+D, Ctrl+U, `g g` and Shift+G scroll it in both key styles (2026-12-24). A line under the text says "More below" or "End of the text". The answers work before the end is reached. Tests: `a_long_plan_scrolls_by_key_and_says_there_is_more_below`, `a_short_question_says_nothing_of_more`, `setting_changes_show_old_and_new_but_no_secret`, `a_new_entry_in_a_long_list_is_shown_whole`, `long_text_starts_at_the_first_difference_and_a_cut_is_said`, `the_config_patch_card_names_every_key`, `every_confirm_button_is_inside_the_dialog_at_any_size`.
- **Only the app window merges.** `pr.merge`, `pr.mark_ready`, `app.confirm`, `session.permission`, `chat.confirm` and `chat.set_allow_writes` are refused on the socket with `forbidden`. So are `task.close`, `task.complete` and `task.update` on a Human review or Merge task. Each request carries its origin (`Origin::Ui` in process, `Origin::Socket` for the API server), and the engine checks it. Socket subscribers never get `confirm_request` events (review finding 3, decision D11).
- **`secret.get` does not exist.**
- **`rest.send` is `Confirm` (2026-12-22).** It fills keystore secrets into a request inside the engine, so a client could read one by sending it to its own server. A plain client waits for my OK, an agent session is refused, and the reply never carries the filled-in request.

## Key types

```rust
// pabrica-api
pub struct ApiServer;
impl ApiServer {
    /// Accepts connections and forwards each request to the engine.
    pub async fn serve(socket: SocketName, engine: EngineHandle) -> Result<(), ApiError>;
}

pub struct ApiClient;
impl ApiClient {
    pub fn connect(socket: &SocketName) -> Result<ApiClient, ApiError>;   // blocking; used by the CLI
    pub fn call(&mut self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, ApiError>;
    pub fn stream(&mut self, method: &str, params: serde_json::Value) -> impl Iterator<Item = serde_json::Value>;
}

#[derive(Serialize, Deserialize)]
pub struct Request { pub id: u64, #[serde(flatten)] pub command: Command }

#[derive(Serialize, Deserialize)]
pub struct Response { pub id: u64, pub ok: bool,
    pub result: Option<serde_json::Value>, pub error: Option<ApiErrorBody> }

/// Name and one-line help for every method, generated from the Command enum.
pub fn method_table() -> Vec<MethodInfo>;
```

## `docs/api.md`

Stream S9 writes it. It is the page a Claude session reads to learn the API. It holds: how to call, one section per method with params and an example, the theme file keys, the config keys, and recipes such as "what is blocked on me" and "add a todo with a reminder". A test fails if a `Command` variant is missing from the page.

## Closing with unsaved text

Quit, closing the window and the restart after a restore all go through `crates/pabrica-ui/src/unsaved.rs`. An editor registers there with `watch` (a file it can save) or `watch_text` (a box only you can send).

- **From the window:** it names what is unsaved and offers **Save all** (`Alt+S`), **Quit without saving** (`Alt+Q`) and **Cancel** (Esc). Enter does nothing. Save all follows each editor's own rules, so a file that changed on disk still asks. It never quits while something is left. An open form, such as New row, is kept under the question. The text of a closed New row, New task or New todo counts too. A todo counts until the engine has saved it; if that fails, the text is kept and comes back when you open the todo. If something else changed the todo meanwhile, the save asks which text to keep. Until you pick one, the todo is still unsaved, so saving or closing it asks again.
- **From the API:** `pabrica::Quit` answers `forbidden` and names what is unsaved (`ScreenContext::unsaved`). There is no way to force it. `scripts/watch.ps1` stops there and never kills pabrica. It looks only at your own window. If a `--demo` window or an `api` call runs from the same exe, it stops before it closes anything, because the locked exe could not be built.
- **Counted:** REST files and name boxes, a secret being typed (never its text), the open todo and the todo prompts, a settings field (also one with a refused value, a token the keyring refused, or one still being saved), a Prometheus dashboard form, dashboard titles and star patterns, timesheet hours, new row and new task forms, row titles and descriptions, replies, answers, sign-off notes and chat messages. A draft in a deleted chat stops counting within about 30 seconds. A refused token stops counting when its site is removed.
- **A box that saves when it loses the keys** does not do so while the question is up (`asking`), so **Quit without saving** saves nothing.
- **Windows logging off or shutting down** waits for no answer. What is unsaved then goes to `unsaved.bin` in this PC's cache folder (`recovery.rs`), encrypted for your Windows user (DPAPI). It is never in the data folder, a backup or an export. A secret being typed is left out.
  - The next start names what it has and offers **Restore** (`Alt+R`), **Delete** (`Alt+D`) and **Later** (Esc). Restore puts REST files, Files tab files and todos back as unsaved edits. Delete removes the file.
  - The rest is text typed in a box, older text of a file or todo, and the text of a todo that is gone. It is kept in the file, and a second question names it and offers **Copy** (`Alt+C`) and **Later** (Esc). Copy puts it on the clipboard and removes the file. Nothing goes to the clipboard by itself, because it can hold a secret.
  - After Later, a second logoff adds the newer text in front of the older. The newest goes back in the editor. Older text of a REST file comes back as an unsaved file of its own, `<name> (recovered).http`.
  - The file has a version number. One that cannot be read is renamed to `unsaved.bad`, with one warning.
  - A file that changed on disk meanwhile still asks when you save it. **Quit without saving** writes nothing.
  - On Linux nothing is written, because there is no encryption for it there. A crash or a power cut is not covered.
- **Not counted:** boxes that only search, filter or pick, and one-word boxes with an Add button, such as a site in Settings.

Tests: `quitting_asks_only_while_something_is_unsaved`, `save_all_goes_only_when_everything_was_saved`, `typed_text_counts_until_it_is_sent`, `the_question_leaves_the_form_it_is_about_open`, `save_all_works_with_a_form_open`, `a_todo_counts_as_unsaved_until_the_engine_has_it`, `opening_a_todo_again_shows_what_i_typed`, `opening_the_open_todo_again_selects_it_and_shows_a_newer_text`, `a_finished_card_is_not_unsaved_text`, `a_field_counts_until_it_is_saved_and_the_question_saves_nothing`, `a_save_that_fails_after_the_editor_closed_keeps_the_text`, `every_unsaved_file_is_named_and_saved_before_quitting`, `a_socket_client_cannot_quit_over_unsaved_text`, `unsaved_text_comes_back_encrypted_and_the_file_goes`, `delete_drops_it_and_later_keeps_it_with_what_comes_after`, `quit_without_saving_and_a_secrets_box_write_nothing`, `text_from_a_box_is_kept_until_i_copy_it`, `older_text_of_a_file_comes_back_as_a_file_of_its_own`, `a_damaged_file_warns_once_and_is_set_aside`, `a_file_without_a_version_is_still_read`, `unsaved_edits_come_back_from_the_recovery_file`, `unsaved_text_comes_back_from_the_recovery_file`, `a_draft_comes_back_from_the_recovery_file`, `a_todo_changed_elsewhere_asks_which_text_to_keep`, `cancelling_the_question_keeps_the_open_todo_unsaved`, `save_all_asks_once_about_a_todo_changed_elsewhere`, `restored_text_that_the_open_todo_already_shows_is_unsaved`, `a_refused_token_and_a_refused_value_keep_their_text`, `a_refused_token_goes_with_its_site`, `a_draft_goes_with_its_deleted_chat`, `a_half_written_dashboard_counts_as_unsaved`, `a_dashboard_title_that_is_not_saved_still_counts`, `typed_hours_count_as_unsaved_until_enter`.

## Acceptance criteria

1. A round-trip test starts the server with `FakeEngine` and calls it through `ApiClient` on Windows and Linux.
2. Every `Command` variant is reachable by its method name and listed by `--list`.
3. Malformed JSON, an unknown method and wrong params each return a typed error and keep the connection open.
4. `pabrica api` exits with code 2 and a clear message when no app is running.
5. A second `pabrica` launch focuses the first window.
6. `events.subscribe` streams events until the client disconnects, and a slow client never stalls the engine.
7. Another OS user cannot connect to the socket.
8. The docs coverage test passes.

## Status

Done (S9, 2026-12-16):

- **Review finding 13 (2026-12-17)**: per-user pipe DACL, server-owner check in `ApiClient::connect`, data-folder lock in `start`. Tests: `winsec` unit test, `a_second_engine_on_the_same_data_folder_is_refused`, and the e2e suite over the secured pipe.
- **Server**: `ApiServer::bind(socket)` then `run(engine)`, or `ApiServer::serve(socket, engine)`, or `spawn_server(engine, socket) -> JoinHandle` (own thread and tokio runtime; bind errors come back first). One instance per socket: a second bind returns `ApiError::AlreadyRunning`. A stale Unix socket file is replaced.
- **Socket**: `default_socket()` / `resolve_socket(var)`: `PABRICA_SOCKET`, else pipe `pabrica-<USERNAME>` on Windows, else `$XDG_RUNTIME_DIR/pabrica.sock`, else `pabrica.sock` in the data folder. Unix socket file is `0600` in a `0700` folder. Windows keeps the default pipe DACL (other users get read only; clients need read+write) and rejects remote clients.
- **The `/tmp/pabrica` fallback (2026-12-24):** with no home folder, the socket is in the shared temp folder. On Unix, neither the server nor a client uses that folder unless it is yours and nobody else can write in it.
- **Client**: `ApiClient::connect / request / call / stream`, plus `focus_running_app(socket)` for the second-launch check.
- **CLI**: `run_cli(ApiArgs)` (signature unchanged), `run_cli_on(...)` for tests. `--list`, `docs`, `help <method>`, `subscribe topic,topic`, stdin `-`, `--pretty`, exit codes 0/1/2.
- **`docs/api.md`**: hand-written guide plus a method reference generated from `Command::METHODS` and `fixtures::examples()`. `tests/docs.rs` fails when it is out of date (`PABRICA_BLESS=1` rewrites it).
- **Tests**: end to end over a real socket with `FakeEngine` (round trip, every method by name, typed errors keep the connection, exit code 2, second server refused, subscribe, slow subscriber, CLI output, Unix file mode).
- **Origin (review finding 3, 2026-12-17)**: the server serves `engine.for_socket()`. UI-only methods and Human review or Merge task closes get `forbidden` there; `confirm_request` events go to the window only. Tested end to end and in the engine.

- **Security review: API (2026-12-21):** `events.subscribe` goes through the engine's token and access checks, and terminal topics only reach the window or the terminal's own session; `app.action` refuses window-only actions from the socket; the `config.patch` card lists every changed key; request lines are capped at 4 MiB and connections at 64 per transport; bad tokens never reach the action log; `backup.restore` names with a separator or `..` are refused; the action-log scrubber also hides Azure DevOps PATs, AWS access key ids and JWTs. Tests: `server::tests` (line cap, refused subscribe streams and logs nothing), `tests/api_security.rs` and `a_call_with_a_bad_token_is_not_logged` in the orchestrator, `a_backup_name_cannot_reach_outside_the_backups_folder`, `a_token_anywhere_in_a_string_is_hidden`, and `every_socket_action_is_registered` in the UI.

Left:

- **AC5** needs S8 to call `focus_running_app(&socket)` before opening the GUI.
- **AC7** on Windows is not tested automatically; it needs a second OS user.
- Linux paths compile only under CI from this machine.
- **Session-bound calls (2026-12-17, review 2 finding 2):** the CLI adds `"session"` from `PABRICA_SESSION_ID` and `"token"` from `PABRICA_SESSION_TOKEN`; the server passes both on with `EngineHandle::as_session` and `with_token`, and the engine refuses an id without its token. Test: `a_request_may_name_its_agent_session`.
- **Process ancestry (2026-12-17, closes the agents-claude.md gap):** `ancestry.rs` has `Caller::walk(table, pid)` over a `ProcessTable` (Toolhelp32 plus `GetProcessTimes` on Windows, `/proc/<pid>/stat` on Linux, none on macOS), `Standing` (plain, under an agent, or unknown) and `check_standing`. The server checks it against `AgentProcesses::shared()`, the one table per process that the engine fills. A parent that started after its child is a reused pid and ends the walk. A client whose pid cannot be read counts as unknown and needs a token while any agent runs. Tests: unit tests on a fake table, and `tests/ancestry.rs`, which runs the test binary as a grandchild through `cmd` and checks the chain and the refusal over a real pipe.
- **Agent groups (2026-12-17, E2E run 2):** the parent walk failed under Git Bash, whose short-lived forks leave the caller's parent gone. `Caller::of_client(pid, agents)` now also records `Caller::group`, the session whose job object or process group holds the client (`AgentProcesses::session_containing`), and `agent_session` prefers it to the walk. Test: `a_tokenless_call_from_an_orphan_in_an_agents_job_is_refused` runs agent -> `cmd /C` -> a middle process that exits before its child connects, and shows the walk alone lets it through while the job refuses it.
- **Review 3 (2026-12-17):** standing is worked out at accept (`handle_conn`), and `Caller::gone` plus an unopenable client make it `Standing::Unknown`. Connections are numbered for C7 approvals. Tests: `a_client_that_is_gone_or_cannot_be_opened_is_unknown` and `a_request_left_by_a_client_that_exited_is_refused`, which writes a request with no newline and exits, as in the review.
- **`app.action` (2026-12-18):** runs a named UI action in the window, as its key would: `pabrica api app.action '{"name":"pabrica::ShowTodo"}'`. The engine sends `Event::Action`; `Workspace::run_named` runs app actions (`pabrica::…`) directly and page actions (`board::NewRow`, `todo::AddTodo`) on their page, going there first. Names are the ones the leader menu and search list use. An unknown name is logged and does nothing; the reply is still `ok`. Checked by hand against the running app with `app.screen`.
- **Search palette normal mode (2026-12-18):** in vim style, Esc in the search box leaves the box; then `j`/`k` move, Enter opens, `i` or `/` goes back to typing, and Esc closes. `g g`, `G`, `Ctrl+D` and `Ctrl+U` jump through the results there too (2026-12-21; test `todo_and_the_palette_jump_with_gg_g_and_half_pages`). `n`/`N` are not bound: typing in the box already narrows the list, so there is no next match to step to.
- **Sidebar agent icons:** green while the agent's dev container runs, grey when it is down (checked with `docker ps` every 15 s, by the `devcontainer.local_folder` label, or for a container started with `docker compose` the clone above its `.devcontainer` working dir; test `a_container_started_by_compose_still_names_its_clone`); zzz when no Claude Code session runs or it is idle; a spinning ring while it works; a red circle when it waits on me.
- **Action log (2026-12-20):** the engine logs every request in `Core::command`, the one door for the window, the socket and agents, with the sender as `Actor` (the claimed session decides agent or Ask Claude; the window is `me`; a socket client without one is `api`). Left out: the window's own reads, `terminal.input` and `terminal.resize` (keystrokes), `actions.list`, `events.subscribe`, `version` and `demo`. The outcome is the reply: an answer given later (a confirm, a shell, a clone) is logged when it comes. Logging is a `Change::Action` in the same flush as everything else, written after the reply is sent, so a failed write never changes an answer. Agent and chat tool calls come from the `ToolUse` stream event, host events from `Core::integration`, and the window's shortcuts and palette commands from one `actions.record` call in `Workspace::run_action`; page changes are the existing `app.set_screen`. `pabrica api actions.export '{"format":"csv"}'` prints `actions.list` as CSV or JSONL, oldest first. Tests: `actions_tests.rs` (actor per sender, secrets hidden, a failed command still answers, a late answer is logged), `actions::tests` in the orchestrator and core, and `cli::export_tests`.
- **Addresses in the action log (2026-12-23):** a line keeps no user name, query or fragment of a web address, as sign-in codes and passwords are in those (`ActionRecord::cut_urls`). They are cut before a line is stored, and again when `actions.list` reads older lines. The database itself is not changed. Test: `no_address_in_the_log_shows_its_query_or_password`.
