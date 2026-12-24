# pabrica control API

pabrica can be driven from a shell. The running app listens on a local socket. `pabrica api <method> [json]` sends one request and prints the JSON reply. A Claude session uses this instead of an MCP server to read and change the board, todos, themes and config.

This page is embedded in the executable: `pabrica api docs` prints it, and `pabrica api help <method>` prints one method's section.

## Call a method

```sh
pabrica api --list                                   # every method, read or write, one line each
pabrica api help row.create                          # one method's params and example
pabrica api board.get '{"filter":{"blocked":true}}'  # call it
pabrica api row.create - < new-row.json              # params from stdin
pabrica api version --pretty                         # indented output
```

- **Output** is one JSON object: `{"ok":true,"result":...}` or `{"ok":false,"error":{"code":"not_found","message":"..."}}`.
- **`result`** is the engine's reply payload, or `null` for a plain success. Creating something returns `{"id":"..."}`.
- **Params** are a JSON object. Leave them out for methods that take none. Fields marked optional in an example can be dropped.
- **PowerShell** mangles quotes in JSON arguments. Pipe the JSON in with `-` instead.

| Exit code | Meaning |
|---|---|
| 0 | Success |
| 1 | API error (unknown method, bad params, not found, rule broken) or a usage error |
| 2 | pabrica is not running, or it closed the connection |

### Error codes

`not_found`, `invalid_params`, `unknown_method`, `rule` (breaks a board rule, such as an illegal status change), `conflict`, `unsupported`, `denied` (you said no), `remote` (GitHub, ADO, GitLab, PagerDuty, Kubernetes or AWS failed), `internal`, `stopped` (the engine shut down), `forbidden` (only the pabrica window may do this, or an agent session reached past its own task).

`invalid_params` names the field it is about, such as `until must be an RFC 3339 time`. It also covers params that parse but make no sense: a blank title, a `before_due` reminder on a todo with no `due_at`, an `actions.list` actor that is not one of the five, an unknown key in a `board.get` or `actions.list` filter, or an `actions.export` format other than `jsonl` or `csv`.

Inside an agent session the CLI sends `PABRICA_SESSION_ID` and `PABRICA_SESSION_TOKEN` with each call. A session id without its matching token is refused. A call from a session may change only its own task and row. Each method below says who may call it: "Not from an agent session" methods (such as `app.navigate`, `chat.send`, `task.reply`, `config.patch` and `terminal.*`) are refused with `forbidden`, and a chat always asks you first. A session's token stops working when its process exits. A task an agent creates is always its own: no assignee, and not a Verify matrix, draft PR, mark ready, merge, review, signoff, Fill in TFS, cleanup or Claude mention task. A review of someone else's code may read only its own row, task, PR and work item. Snoozing or reopening a Human review or Merge task works only from the window.

### Calls the window must allow

A call with no session token waits until you answer a card in the pabrica window, unless it is harmless. The harmless calls are listed in `harmless` (`crates/pabrica-orchestrator/src/engine/outside.rs`):

- **Reads:** every method that changes nothing.
- **Showing things:** `app.focus`, `app.navigate`, `app.action` (except `todo::Promote`), `app.board_filter_set`, `devops.show_pod`, `logs.set_view`.
- **Todos and reminders:** `todo.create`, `todo.update`, `todo.done`, `todo.delete` and `reminder.*`.
- **Titles:** `row.update` and `task.update` that change only the title.
- **Stopping work:** `orchestrator.pause`, and `row.update` that only puts a row on hold, also when an agent works on it.
- **Notifications and refresh:** `notify`, `notification.*`, `pr.refresh`, `pr.refresh_all`. Also the lines pabrica logs itself, `history.record` and `actions.record`.

Every other call asks, such as `row.create`, `task.close`, `plan.approve`, `orchestrator.resume` and `chat.send`. A new method asks until someone adds it to the list. A harmless call also asks when it changes a row or task that an agent is working on.

The card says what the call does and what follows from it, for example "An agent then builds, pushes and raises a draft PR." It also names a push or a step that pabrica does as you on GitHub, GitLab or Azure DevOps. One call gets one card, with **Allow once**, **Allow for 10 minutes** (every request on this connection) and **Deny**. Each run of `pabrica api` is a new connection. If you deny it, the call fails with `denied` and "The user denied this call in the pabrica window". With no answer in about two minutes it also fails with `denied`. A `config.patch` card lists every key the patch changes.

- **Always asks:** settings, secrets, terminals, YOLO and anything that already asks an agent get no **Allow for 10 minutes**, and an earlier one does not cover them.
- **Your yes is for what the card said.** If that changed before you answered, the call fails with `conflict`.
- **Limits:** one client can have 3 calls waiting for you, and all clients together 10. The next call fails at once with `rule`.
- **Text from the call** shows as a quote on one line, cut at 200 characters. A reply for a review thread shows in full.
- **The browser extension** opens a chat, sends to it and runs a PR skill with no card. A write to a host still asks.

A reply on a review thread and a Fill in TFS draft wait every time, also on a connection you allowed. Their card shows the text. If it changed before you answer, the call fails with `conflict`. While one of them waits for you, `artifact.add` cannot replace it, unless its own agent still runs. To approve a Fill in TFS draft you have read, put the id of its artifact in `note`: another draft then gives `conflict`.

`app.action` runs only the UI actions listed in `SOCKET_ACTIONS` (`crates/pabrica-core/src/protocol.rs`) and answers `forbidden` for any other name. Showing pages and tabs, moving the selection, filters, refresh, opening a new row or task form, most todo edits, marking notifications and `pabrica::Quit` work. `pabrica::Quit` answers `forbidden` while the window has unsaved text, and names it; no call can force it. `app.screen` lists the same names in `unsaved`. These do not work:

- **Work and approvals:** approve, merge, allow or deny an agent, close, reopen, start, move or reassign a task or row, update a branch, change an incident, open a shell.
- **Sending and scripts:** send a REST request, read Outlook, sync or fill OnePlan.
- **Settings:** zoom, panel sizes and pins, the DevOps environment, region and dashboards, the chat model, timesheet edits. A direct `config.patch` waits for your OK, so a key press may not skip it.
- **Files and deletes:** save a file, use the code search and language server in the Files tab, delete a todo, clear history, undo.
- **Links and dialogs:** open a link, pick from the search list or a picker, press Enter or a dialog's button.

Call the method itself instead, such as `row.close`.

## Watch the board

`subscribe` streams one JSON event per line until you press Ctrl+C. Give a comma-separated list of topics, or none for all of them.

```sh
pabrica api subscribe board,sessions
pabrica api events.subscribe '{"topics":["todo"]}'   # the same thing, long form
```

- **Topics**: `board`, `sessions`, `todo`, `history`, `notifications`, `config`, `theme`, `chat`, `integrations`, `orchestrator`, `app`, `usage`. Terminal output is only sent for `{"terminal": <id>}`, and only to the window or to the agent session that terminal belongs to.
- **Who**: the same rules as any call. Inside an agent session it needs the session token, and a review of someone else's code may not subscribe.
- **Events** have a `type`: `changed` (with `topic` and `refs`), `session_progress`, `notified`, `notifications_changed`, `theme_changed`, `config_changed`, `chat_delta`, `terminal_output`, `terminal_exited`, `navigate`, `focus`, `confirm_request`, `orchestrator_changed`, `activity` (topic `board`: every piece of background work in flight now, such as a provider poll, as `{key, label}`; empty when idle).
- **On `changed`**, refetch what you care about, for example `board.get` or `row.get` with an id from `refs`.
- **A slow reader** misses events rather than slowing the app down. Refetch after a gap.

## Talk to the socket directly

You only need this if you are not using the CLI.

- **Where**: the named pipe `pabrica-<username>` on Windows. Elsewhere `$XDG_RUNTIME_DIR/pabrica.sock`, else `pabrica.sock` in the data folder (`$PABRICA_DATA_DIR`, `$XDG_DATA_HOME/pabrica` or `~/.local/share/pabrica`). `PABRICA_SOCKET` overrides it on every OS.
- **Who**: only your own OS user can connect. You need no token, though some writes wait for the window (see "Calls the window must allow").
- **Bytes**: `image.get` returns `{"content_type": "...", "bytes": "<base64>"}`.
- **Framing**: one JSON object per line each way. Requests on one connection are answered in order. A line may be at most 4 MiB; a longer one closes the connection. At most 64 connections are served at once.

```json
{"id": 1, "method": "task.close", "params": {"id": "task_3", "resolution": "done"}}
{"id": 1, "ok": true, "result": null}
{"id": 2, "ok": false, "error": {"code": "not_found", "message": "No task task_9"}}
```

A bad line gets an error response with the same `id` (or 0 if it has none), and the connection stays open. After `events.subscribe` is acknowledged, the connection only carries events.

## Recipes

1. **What is blocked on me?** `pabrica api board.get '{"filter":{"blocked":true}}'`. Each blocked task holds the question.
2. **Answer it.** `pabrica api task.reply '{"id":"task_3","text":"Use the existing one"}'`.
3. **What is assigned to me?** `pabrica api board.get '{"filter":{"assigned_to_me":true}}'`.
4. **Add a todo with a reminder an hour before it is due.** `pabrica api todo.create '{"title":"Send KPIs","due_at":"2026-12-18T15:00:00Z","reminders":[{"type":"before_due","minutes":60}]}'`. Check the exact shape with `pabrica api help todo.create`.
5. **Queue a bug for the agents.** `pabrica api row.create '{"kind":"bug","title":"Crash on empty config"}'`. It joins the bottom of the board. Use `row.move` to raise its priority.
6. **Hand a task to someone.** `pabrica api task.assign '{"id":"task_3","agent":"reviewer"}'`. The orchestrator starts it only on that agent. Use `"me"` to keep agents off it, or `null` to let pabrica pick again. Each task in `board.get` has `available: true` when nothing holds it back, the same rule the orchestrator starts work by.
7. **Show something to the user.** `pabrica api app.navigate '{"route":{"type":"entity","target":{"kind":"row","ref":"row_feature"}}}'` opens it in the window, and `pabrica api notify '{"title":"Done"}'` raises a notification.

### For agents that pabrica runs

When your task is finished, run `pabrica api task.complete` with a summary and any artifacts. When you need the human, run `pabrica api task.block` with your question, or several at once in `questions`, and stop. A turn that ends with neither counts as a question for the human.

## Customise pabrica with an LLM

Everything below works from a Claude session in a terminal.

### Change a setting

1. Read the current config: `pabrica api config.get --pretty`.
2. Send only the keys you want to change, as a JSON merge patch: `pabrica api config.patch '{"patch":{"orchestrator":{"max_parallel_agents":2}}}'`.
3. Check for problems: `pabrica api config.problems`.

The same settings live in `~/.config/pabrica/config.yaml` (or `$XDG_CONFIG_HOME/pabrica/config.yaml`). You can edit that file instead. The app reloads it within a second, and a broken file never crashes it. Main sections: `app` (theme, launch at login), `orchestrator` (`auto_start`, `max_parallel_agents`, `max_active_rows`, `remove_folders`), `agents` (roster, models, context limits), `repos`, `integrations` (`github`, `ado`, `gitlab`), `pipelines`, `keymap`.

Tokens never go in the config. Store them with `secret.set`. `secret.status` tells you which are set, never their values. If a server sends one back, `rest.send` puts `••••••` in its place and sets `hidden`.

### Make a theme

1. List themes: `pabrica api theme.list`. `pabrica-dark` and `pabrica-light` are built in.
2. Read one as a starting point: `pabrica api theme.get '{"name":"pabrica-dark"}' --pretty`.
3. Save yours with `theme.save` (the example below shows every key), or write a YAML file into `~/.config/pabrica/themes/`.
4. Switch to it: `pabrica api theme.set '{"name":"Harbour Night"}'`. The window repaints at once.

Theme keys:

- **`name`**, **`appearance`** (`dark` or `light`), and **`extends`** (a theme to take missing keys from).
- **`font`**: `ui`, `mono`, `size`.
- **`colors`**: `background`, `surface`, `border`, `text`, `text_muted`, `accent`, `selection`.
- **`status`**: `waiting`, `in_progress`, `blocked` (the red for "needs you"), `closed`.
- **`pr`**: `draft`, `open`, `approved`, `changes_requested`, `merged`, `checks_failed`.
- **`terminal`**: `foreground`, `background`, and `ansi`, a list of 16 colours.

Colours are `#rrggbb` or `#rrggbbaa`. A file with only `name`, `appearance` and one colour is valid: the rest comes from the base theme.

## Read the action log

pabrica logs everything that happens in the app, with who or what caused it and whether it worked. That covers every command (reads too), page change, shortcut, click, task move, agent tool call, config change and host event. It also covers engine events, saved changes, scheduler choices, timers, polls, agent session events, keystore use, API connections, app start, stop and panics, toasts and errors, and UI events such as focus, scrolling and typing. High-volume events (terminal output, chat streaming, terminal keystrokes, mouse moves) are summed per second, with a count.

Secrets and typed text are left out. A `rest.send` keeps the file, request and environment, never the text. Config changes keep only the changed keys, `secret.*` and keystore lines keep only the key, terminal input keeps only its size, typing keeps only a key count, and any field named like a token or password reads `(hidden)`.

- **Read it:** `actions.list`, newest first. Every filter is optional: `since` and `until` (RFC 3339 times), `actor` (`me`, `agent`, `ask_claude`, `integration`, `api` or `system`), `kind`, `name` (a method, UI action, event or tool name) and `limit` (default 1000, `0` for all).
- **Kinds:** `command`, `navigation`, `ui_action`, `task_move`, `agent_tool_call`, `config_change`, `integration`, `event`, `state_change`, `timer`, `poll`, `session_event`, `lifecycle`, `connection`, `secret`, `notice` and `ui_event`.
- **Each line** has `id`, `at`, `actor` (with the agent and session, chat, provider or API connection), `kind`, `name`, `target`, `error` (absent when it worked) and `payload`.
- **Export it:** `actions.export` takes the same filters plus `format` (`jsonl`, the default, or `csv`) and prints one line per action, oldest first. It runs in `pabrica api` only.
- **Add to it:** `actions.record` logs one thing that sends no other command, such as a shortcut. `actions.record_many` logs a batch; the window sends one every 250 ms at most.

```sh
pabrica api actions.list '{"actor":"agent","since":"2026-12-01T00:00:00Z"}' --pretty
pabrica api actions.export '{"format":"csv","limit":0}' > actions.csv
```

## Methods

Every method, in `pabrica api --list` order. Each example is generated from the protocol's own test fixtures, so its params are valid.

<!-- methods:begin (generated by crates/pabrica-api/tests/docs.rs) -->

### board

#### `board.get`

The board: rows, tasks and counts, filtered. Read-only.

```sh
pabrica api board.get '{"filter":{"blocked":true}}'
```

### row

#### `row.get`

One row with tasks, artifacts, decisions and linked todos. Read-only. A review of someone else's code may call it about its own row.

```sh
pabrica api row.get '{"id":"row_feature"}'
```

#### `row.folder`

The folder a row works in. Makes its worktree or clone first if needed. Changes state.

```sh
pabrica api row.folder '{"id":"row_feature"}'
```

#### `row.create`

Create a row with its pipeline's tasks. `start`: "auto" (from its PR) or {"step":"develop"}. Changes state.

```sh
pabrica api row.create '{"kind":"bug","title":"Crash on empty config"}'
```

#### `row.update`

Change a row's title, body, hold, repo, PR or work item. Changes state.

```sh
pabrica api row.update '{"id":"row_feature","patch":{"hold":true}}'
```

#### `row.move`

Move a row above another, changing its priority. Changes state.

```sh
pabrica api row.move '{"before":"row_bug","id":"row_feature"}'
```

#### `row.close`

Close a row and cancel its open tasks. Changes state.

```sh
pabrica api row.close '{"id":"row_feature"}'
```

#### `row.reopen`

Reopen a closed row. Changes state.

```sh
pabrica api row.reopen '{"id":"row_feature"}'
```

#### `row.split`

Queue a Split task so the architect splits the row. Changes state.

```sh
pabrica api row.split '{"id":"row_feature"}'
```

### task

#### `task.get`

One task with its row, session and artifacts. Read-only. A review of someone else's code may call it about its own row.

```sh
pabrica api task.get '{"id":"task_3"}'
```

#### `task.create`

Add a task to a row. Changes state.

```sh
pabrica api task.create '{"kind":"manual","row_id":"row_feature","title":"Check the docs"}'
```

#### `task.update`

Change a task's title, body, assignee, dependencies or order. Changes state.

```sh
pabrica api task.update '{"id":"task_3","patch":{"assignee":"me"}}'
```

#### `task.close`

Close a task as done, cancelled or superseded. Changes state. A chat always asks first.

```sh
pabrica api task.close '{"id":"task_3","resolution":"done"}'
```

#### `task.reopen`

Reopen a closed task. Changes state.

```sh
pabrica api task.reopen '{"id":"task_3","note":"Tests fail on Linux"}'
```

#### `task.complete`

Agents: report a task finished, with a summary and artifacts. A review comment task adds `verdict {ai_written, agree}` and the summary is its reply on the thread. Changes state.

```sh
pabrica api task.complete '{"artifacts":[{"content_md":"1. Do it","kind":"plan","path":null,"row":null,"task_id":null,"title":"Plan"}],"id":"task_3","summary":"Added the editor"}'
```

#### `task.block`

Agents: ask the human a question, or several at once as `questions [{question, recommended}]`, and stop. Changes state.

```sh
pabrica api task.block '{"id":"task_3","question":"Two choices before I plan","questions":[{"question":"Which auth library? A. the existing one, B. a new one","recommended":"A"},{"question":"Keep the old login page?"}]}'
```

#### `task.fail`

Validate agents: the fix does not work; send it back to Fix with your findings. Changes state.

```sh
pabrica api task.fail '{"findings":"The crash still happens on save","id":"task_3"}'
```

#### `task.reply`

Answer a blocked task. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api task.reply '{"id":"task_3","text":"Use the existing one"}'
```

#### `task.retry`

Try a task whose agent failed again, on the same session or a fresh one. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api task.retry '{"id":"task_3","note":"The registry was down; it is back"}'
```

#### `task.start`

Start a task assigned to you. Changes state.

```sh
pabrica api task.start '{"id":"task_3"}'
```

#### `task.snooze`

Snooze a task until a time. Changes state.

```sh
pabrica api task.snooze '{"id":"task_3","until":"1970-01-01T00:00:00Z"}'
```

#### `task.drop_note`

Drop the note that waits for a task's agent, so it is never sent. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api task.drop_note '{"id":"task_3"}'
```

#### `task.assign`

Assign a task to an agent or me, or null to let the orchestrator pick. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api task.assign '{"agent":"developer","id":"task_3"}'
```

#### `task.move`

Move a task to waiting, in_progress (mine, now) or closed, stopping its agent. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api task.move '{"id":"task_3","to":"waiting"}'
```

#### `task.triage`

Decide a blocked task: a triaged review comment (fix or dismiss), a plan (approve, or send back with a note) or a Fill in TFS draft (write or discard). Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api task.triage '{"fix":true,"id":"task_3","note":"Keep the 404"}'
```

### plan

#### `plan.approve`

Approve a plan waiting on you, so the row goes on to Develop; note is kept as a decision. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api plan.approve '{"id":"task_3","note":"Ship it behind the flag"}'
```

### agent

#### `agent.list`

The agent roster. Read-only.

```sh
pabrica api agent.list
```

### session

#### `session.list`

Claude sessions, all or for one task. Read-only.

```sh
pabrica api session.list '{"task":"task_3"}'
```

#### `session.transcript`

A session's recorded events. Read-only.

```sh
pabrica api session.transcript '{"after":10,"id":"ses_develop"}'
```

#### `session.permission`

App window only: allow or deny a session's permission request. Changes state.

```sh
pabrica api session.permission '{"allow":true,"id":"ses_develop","request_id":"req_1"}'
```

#### `session.stop`

App window only: after a hold or a pause, ask running agents to stop so they can go on later. Changes state.

```sh
pabrica api session.stop '{"ids":["ses_develop"]}'
```

#### `session.hand_back`

App window only: give a session you took over back to its agent. Changes state.

```sh
pabrica api session.hand_back '{"id":"ses_develop"}'
```

### artifact

#### `artifact.add`

Record an artifact on a row. Changes state.

```sh
pabrica api artifact.add '{"content_md":"https://example.com/doc","kind":"link","row":"row_feature","title":"Design doc"}'
```

#### `artifact.list`

A row's artifacts. Read-only. A review of someone else's code may call it about its own row.

```sh
pabrica api artifact.list '{"row":"row_feature"}'
```

### decision

#### `decision.add`

Record a decision on a row. Changes state.

```sh
pabrica api decision.add '{"choice":"Slots","question":"RRULE or slots?","row_id":"row_feature","why":"Firmware"}'
```

#### `decision.list`

A row's decisions. Read-only. A review of someone else's code may call it about its own row.

```sh
pabrica api decision.list '{"row":"row_feature"}'
```

#### `decision.review`

App window only: accept or reject a decision on a YOLO row's Signoff. Changes state.

```sh
pabrica api decision.review '{"accept":false,"id":"dec_1","note":"Use RRULE after all"}'
```

### todo

#### `todo.list`

Your todos with their reminders. Read-only.

```sh
pabrica api todo.list
```

#### `todo.create`

Add a todo, with optional due date, links and reminders. Changes state.

```sh
pabrica api todo.create '{"due_at":"2026-12-18T15:00:00Z","reminders":[{"minutes":60,"type":"before_due"}],"title":"Send KPIs"}'
```

#### `todo.update`

Change a todo. Changes state.

```sh
pabrica api todo.update '{"id":"todo_kpis","patch":{"due_at":null}}'
```

#### `todo.done`

Mark a todo done or not done. Changes state.

```sh
pabrica api todo.done '{"id":"todo_kpis"}'
```

#### `todo.delete`

Delete a todo, its reminders and attachments. Changes state.

```sh
pabrica api todo.delete '{"id":"todo_kpis"}'
```

#### `todo.promote`

Turn a todo into a personal row. Changes state.

```sh
pabrica api todo.promote '{"id":"todo_kpis"}'
```

### reminder

#### `reminder.set`

Add a reminder to a todo. Changes state.

```sh
pabrica api reminder.set '{"todo":"todo_kpis","when":{"at":"2026-12-18T15:00:00Z","type":"at"}}'
```

#### `reminder.snooze`

Snooze a reminder until a time. Changes state.

```sh
pabrica api reminder.snooze '{"id":"rem_kpis","until":"2026-12-18T15:00:00Z"}'
```

#### `reminder.delete`

Delete a reminder. Changes state.

```sh
pabrica api reminder.delete '{"id":"rem_kpis"}'
```

### attachment

#### `attachment.add`

Attach a file to a todo. Changes state.

```sh
pabrica api attachment.add '{"bytes":[137,80,78,71],"name":"chart.png","todo":"todo_kpis"}'
```

### search

#### `search`

Search everything in the local index. Read-only.

```sh
pabrica api search '{"limit":20,"text":"merg conf"}'
```

#### `search.remote`

Search GitHub, GitLab and Azure DevOps. Read-only.

```sh
pabrica api search.remote '{"text":"retry"}'
```

### history

#### `history.record`

Record that you opened something. Changes state.

```sh
pabrica api history.record '{"target":{"kind":"pr","ref":{"number":57,"provider":"github:github.com","repo":"example/doors"}}}'
```

#### `history.list`

Things you opened, newest first. Read-only.

```sh
pabrica api history.list
```

#### `history.recent`

Distinct recent items, pinned first. Read-only.

```sh
pabrica api history.recent
```

#### `history.pin`

Pin or unpin a recent item. Changes state.

```sh
pabrica api history.pin '{"pinned":true,"target":{"kind":"row","ref":"row_feature"}}'
```

#### `history.clear`

Clear history, keeping pinned items. Changes state.

```sh
pabrica api history.clear '{"before":"2026-12-18T15:00:00Z"}'
```

### pr

#### `pr.get`

A pull request's detail from cache. It refreshes in the background when over 60 s old; `fresh` asks the host now. Read-only. A review of someone else's code may call it about its own row.

```sh
pabrica api pr.get '{"pr":{"number":42,"provider":"github:github.com","repo":"example/doors"}}'
```

#### `pr.refresh`

Poll one pull request now. Read-only.

```sh
pabrica api pr.refresh '{"pr":{"number":42,"provider":"github:github.com","repo":"example/doors"}}'
```

#### `pr.refresh_all`

Poll every pull request and work item on the board now, and look for new review requests. Read-only.

```sh
pabrica api pr.refresh_all
```

### row

#### `row.update_branch`

Merge the base branch into the row's PR branch and push it. Approvals may reset. A conflict makes a Resolve conflict task. Changes state.

```sh
pabrica api row.update_branch '{"id":"row_feature"}'
```

### pr

#### `pr.mark_ready`

App window only: mark a draft pull request ready for review. Changes state.

```sh
pabrica api pr.mark_ready '{"pr":{"number":42,"provider":"github:github.com","repo":"example/doors"}}'
```

#### `pr.merge`

App window only: merge a pull request after asking the human. Changes state.

```sh
pabrica api pr.merge '{"pr":{"number":42,"provider":"github:github.com","repo":"example/doors"}}'
```

#### `pr.diff`

A pull request's diff against its base, cut at about 200 KB. Read-only. A review of someone else's code may call it about its own row.

```sh
pabrica api pr.diff '{"pr":{"number":42,"provider":"github:github.com","repo":"example/doors"}}'
```

#### `pr.reply`

App window only: reply on a review thread as you, after you saw the draft. Changes state.

```sh
pabrica api pr.reply '{"body":"Good catch, fixed in the next push.","pr":{"number":42,"provider":"github:github.com","repo":"example/doors"},"thread_id":"PRRT_kwDOthread"}'
```

#### `pr.skill`

Run a summary or a code review on a PR: a task on its row, or a new PR review row. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api pr.skill '{"pr":{"number":42,"provider":"github:github.com","repo":"example/doors"},"skill":"review"}'
```

#### `pr.findings`

The newest code review's findings on a PR, worst first. Read-only.

```sh
pabrica api pr.findings '{"pr":{"number":42,"provider":"github:github.com","repo":"example/doors"}}'
```

#### `pr.page`

Save the newest summary of a PR as a web page; returns its path and token. Read-only.

```sh
pabrica api pr.page '{"pr":{"number":42,"provider":"github:github.com","repo":"example/doors"}}'
```

### workitem

#### `workitem.get`

A work item's detail from cache. It refreshes in the background when over 2 min old; `fresh` asks the host now. Read-only. A review of someone else's code may call it about its own row.

```sh
pabrica api workitem.get '{"fresh":true,"wi":{"id":1234,"project":"Doors","provider":"ado:work"}}'
```

#### `workitem.checks`

Checks on my own TFS items (tasks my ready PRs name, my Feature Backlogs in a sprint), each with a key for workitem.fix. Read-only.

```sh
pabrica api workitem.checks
```

#### `workitem.fix`

Make the fix of one workitem.checks finding, found again from fresh data; `size` is the estimate. Changes state. Not from an agent session; an API client without a session waits for your OK in the window.

```sh
pabrica api workitem.fix '{"key":"estimate-1234","size":3.0}'
```

#### `workitem.change`

Change fields of work items and comment on them, all in one call. The person sees one plan with every old and new value and the full comments, and it runs only after their yes. `fields` takes reference names such as System.State, `comment` is markdown. It cannot create items or links. Changes state. Not from an agent session; an API client without a session waits for your OK in the window.

```sh
pabrica api workitem.change '{"items":[{"comment":"The fix is in review.","fields":{"System.State":"Active"},"wi":{"id":1234,"project":"Doors","provider":"ado:work"}}]}'
```

### inbox

#### `inbox.get`

Every open PR on the board, coloured from my point of view, worst first. Read-only.

```sh
pabrica api inbox.get
```

#### `inbox.rows`

What each of these PRs (100 at most) needs from me, with checks, review, base and work item; ones off the board are read in one batch and cached for 5 min. Read-only.

```sh
pabrica api inbox.rows '{"prs":[{"number":42,"provider":"github:github.com","repo":"example/doors"}]}'
```

### robot

#### `robot.jobs`

What pabrica works on now, what waits on me, and what finished lately. Read-only.

```sh
pabrica api robot.jobs
```

### image

#### `image.get`

An upload or attachment image from that account's host, bytes in base64. Read-only. Not from an agent session or a chat.

```sh
pabrica api image.get '{"provider":"ado:work","url":"https://tfs.example.com/tfs/DefaultCollection/_apis/wit/attachments/0d5e7a10-1234?fileName=schedule.png"}'
```

### web

#### `web.icon`

A web page's icon as PNG or SVG, bytes in base64, fetched with no sign-in through network.proxy. Read-only. Not from an agent session or a chat.

```sh
pabrica api web.icon '{"url":"https://example.com/favicon.ico"}'
```

#### `web.title`

A web page's title, fetched with no sign-in through network.proxy. Read-only. Not from an agent session or a chat.

```sh
pabrica api web.title '{"url":"https://example.com/"}'
```

### integration

#### `integration.status`

Health of each connected account. Read-only.

```sh
pabrica api integration.status
```

#### `integration.test`

Test an account's settings without saving them. Read-only.

```sh
pabrica api integration.test '{"draft":{"host":"github.com","token":"ghp_example","type":"github"}}'
```

### config

#### `config.get`

The current config. Read-only.

```sh
pabrica api config.get
```

#### `config.patch`

Apply a JSON merge patch to the config. Changes state. Not from an agent session; an API client without a session waits for your OK in the window.

```sh
pabrica api config.patch '{"patch":{"orchestrator":{"max_parallel_agents":2}}}'
```

#### `config.problems`

Problems in config.yaml. Read-only.

```sh
pabrica api config.problems
```

### secret

#### `secret.set`

Store a token in the OS keystore. Changes state. Not from an agent session; an API client without a session waits for your OK in the window.

```sh
pabrica api secret.set '{"key":"github:github.com","value":"ghp_example"}'
```

#### `secret.delete`

Remove a token from the OS keystore. Changes state. Not from an agent session; an API client without a session waits for your OK in the window.

```sh
pabrica api secret.delete '{"key":"github:github.com"}'
```

#### `secret.status`

Which tokens are set; never their values. Read-only.

```sh
pabrica api secret.status '{"keys":["github:github.com"]}'
```

### theme

#### `theme.list`

Available themes. Read-only.

```sh
pabrica api theme.list
```

#### `theme.get`

A theme, or the active one. Read-only.

```sh
pabrica api theme.get
```

#### `theme.set`

Switch the active theme. Changes state.

```sh
pabrica api theme.set '{"name":"Harbour Night"}'
```

#### `theme.save`

Write a theme file. Changes state.

```sh
pabrica api theme.save '{"appearance":"dark","colors":{"accent":"#4aa8ff","background":"#0f1419","border":"#263040","selection":"#1d3a5c","surface":"#161c24","text":"#d6dde6","text_muted":"#8a96a6"},"extends":"pabrica-dark","font":{"mono":"JetBrains Mono","size":14.0,"ui":"Inter"},"name":"Harbour Night","pr":{"approved":"#4aa8ff","changes_requested":"#ffb454","checks_failed":"#ff5c5c","draft":"#8a96a6","merged":"#b48cff","open":"#5fbf7a"},"status":{"blocked":"#ff5c5c","closed":"#5fbf7a","in_progress":"#4aa8ff","waiting":"#8a96a6"},"terminal":{"ansi":[],"background":"#0f1419","foreground":"#d6dde6"}}'
```

### autostart

#### `autostart.get`

Whether pabrica starts at login. Read-only.

```sh
pabrica api autostart.get
```

#### `autostart.set`

Start pabrica at login, or not. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api autostart.set '{"enabled":true}'
```

### backup

#### `backup.list`

The database and config backups, newest first. Read-only.

```sh
pabrica api backup.list
```

#### `backup.now`

Back up the database and config now, replacing today's copy. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api backup.now
```

#### `backup.restore`

App window only: put a backup back when pabrica next starts. Changes state.

```sh
pabrica api backup.restore '{"name":"2026-12-21"}'
```

#### `backup.offer`

What was damaged at start and the backup that would put it right. Read-only.

```sh
pabrica api backup.offer
```

### cache

#### `cache.clear`

Clear the HTTP cache. Changes state.

```sh
pabrica api cache.clear
```

### trash

#### `trash.restore`

App window only: undo a delete (todo, reminder, history clear, notification dismiss, secret). Changes state.

```sh
pabrica api trash.restore '{"item":{"id":"todo_kpis","kind":"todo"}}'
```

#### `trash.drop`

App window only: forget a trashed item now, such as a secret when its undo toast closes. Changes state.

```sh
pabrica api trash.drop '{"item":{"key":"github:github.com","kind":"secret"}}'
```

### usage

#### `usage.summary`

Claude tokens and cost by model, operation, row and day. Read-only.

```sh
pabrica api usage.summary '{"range":"30d"}'
```

### actions

#### `actions.list`

Logged actions, newest first: filter by since, until, actor, kind, name, limit. Read-only.

```sh
pabrica api actions.list '{"actor":"agent","limit":50}'
```

#### `actions.record`

Log an action that sends no other command, such as a shortcut. Changes state.

```sh
pabrica api actions.record '{"kind":"ui_action","name":"pabrica::ShowBoard"}'
```

#### `actions.record_many`

Log a batch of UI events, such as clicks, scrolls and focus changes. Changes state.

```sh
pabrica api actions.record_many '{"items":[{"kind":"ui_event","name":"window.focus","payload":null}]}'
```

### devops

#### `devops.pods`

Kubernetes pods for one environment (filter.env) or every configured one. Read-only.

```sh
pabrica api devops.pods '{"filter":{"env":"staging","namespace":"doors"}}'
```

#### `devops.pod`

One pod: its containers, recent events and the last log lines. Read-only.

```sh
pabrica api devops.pod '{"context":"dev","name":"doors-api-1","namespace":"doors"}'
```

#### `devops.logs`

Search environments' CloudWatch log groups (sources, groups) as one timeline by time. Read-only.

```sh
pabrica api devops.logs '{"filter":"ERROR"}'
```

#### `devops.trace`

Every CloudWatch line for one trace id, across the chosen sources. Read-only.

```sh
pabrica api devops.trace '{"id":"1-6765a1b2-0123456789abcdef01234567"}'
```

#### `devops.aws`

An environment's AWS sign-in and when each log group last got an event. Read-only.

```sh
pabrica api devops.aws '{"env":"staging"}'
```

#### `devops.canary`

The last runs of a CloudWatch Synthetics canary, newest first. Read-only.

```sh
pabrica api devops.canary '{"env":"staging","name":"checkout"}'
```

#### `devops.log_groups`

An environment's CloudWatch log groups (DescribeLogGroups), starred ones first. Read-only.

```sh
pabrica api devops.log_groups '{"env":"integration"}'
```

### metrics

#### `metrics.query`

A PromQL query against an environment's Prometheus, as a dashboard panel runs it. Read-only.

```sh
pabrica api metrics.query '{"env":"integration","query":"count(up)","range_secs":3600}'
```

### devops

#### `devops.resources`

Kubernetes deployments, services, ingresses, cron jobs or jobs for one environment. Read-only.

```sh
pabrica api devops.resources '{"filter":{"env":"staging"},"kind":"services"}'
```

#### `devops.pod_logs`

A pod's log lines with times; since gives only newer ones, for a live tail. Read-only.

```sh
pabrica api devops.pod_logs '{"context":"dev","name":"doors-api-1","namespace":"doors"}'
```

#### `devops.show_pod`

Opens a pod's log pane in the window (context, namespace, name) on DevOps, Kubernetes. Read-only.

```sh
pabrica api devops.show_pod '{"context":"dev","name":"doors-api-1","namespace":"doors"}'
```

### logs

#### `logs.set_view`

Sets up the Logs page for the user to see: env, groups, minutes, end, filter, mode, find, trace; it reads at once unless fill_only. file opens a local log file instead. Read-only.

```sh
pabrica api logs.set_view '{"env":"integration","minutes":5}'
```

#### `logs.s3_list`

One folder level of an S3 bucket of logs (env, bucket, prefix), objects newest first; from and to keep those changed in that range. Read-only.

```sh
pabrica api logs.s3_list '{"bucket":"doors-logs","env":"integration","prefix":"cloudfront/"}'
```

#### `logs.s3_read`

The text of S3 log objects (env, bucket, keys), gzipped ones unpacked, joined in key order. Read-only.

```sh
pabrica api logs.s3_read '{"bucket":"doors-logs","env":"integration","keys":["cloudfront/E2ABC.2026-12-22-09.1a2b3c.gz"]}'
```

### incident

#### `incident.list`

Open PagerDuty incidents from the last poll. Read-only.

```sh
pabrica api incident.list
```

#### `incident.on_call`

The PagerDuty shift you are on now, or null. Read-only.

```sh
pabrica api incident.on_call
```

#### `incident.set_status`

App window only: acknowledge or resolve a PagerDuty incident. Changes state.

```sh
pabrica api incident.set_status '{"id":"Q1SAMPLE","status":"acknowledged"}'
```

### rest

#### `rest.send`

Sends one request from a REST collection in <config>/rest, filled in from an environment; keystore secrets never leave the engine. Changes state. Not from an agent session; an API client without a session waits for your OK in the window.

```sh
pabrica api rest.send '{"env":"dev","file":"cc.http","name":"List cardholders"}'
```

### pagerduty

#### `pagerduty.test`

Check a PagerDuty token and say whose it is. Read-only.

```sh
pabrica api pagerduty.test
```

### orchestrator

#### `orchestrator.status`

Queue state, running agents and limits. Read-only.

```sh
pabrica api orchestrator.status
```

#### `orchestrator.pause`

Stop agents from picking up new work. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api orchestrator.pause
```

#### `orchestrator.resume`

Let agents pick up work again. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api orchestrator.resume
```

### notification

#### `notification.list`

The notification feed. Read-only.

```sh
pabrica api notification.list '{"limit":50,"unread_only":true}'
```

#### `notification.read`

Mark notifications read. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api notification.read '{"ids":["ntf_mention"]}'
```

#### `notification.dismiss`

Dismiss a notification. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api notification.dismiss '{"id":"ntf_mention"}'
```

#### `notification.snooze`

Snooze a notification until a time. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api notification.snooze '{"id":"ntf_mention","until":"2026-12-18T15:00:00Z"}'
```

### notify

#### `notify`

Raise a custom notification. Changes state.

```sh
pabrica api notify '{"title":"Build finished"}'
```

### dnd

#### `dnd.set`

Turn do-not-disturb on until a time, or off. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api dnd.set '{"until":"2026-12-18T15:00:00Z"}'
```

### chat

#### `chat.list`

Past Ask Claude chats. Read-only.

```sh
pabrica api chat.list
```

#### `chat.create`

Start a new chat. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api chat.create
```

#### `chat.get`

A chat with its messages. Read-only.

```sh
pabrica api chat.get '{"chat":"chat_1"}'
```

#### `chat.send`

Send a message to a chat. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api chat.send '{"chat":"chat_1","context":{"page":"board","summary":"Board"},"text":"What is blocked on me?"}'
```

#### `chat.confirm`

App window only: allow or deny a chat's pending change. Changes state.

```sh
pabrica api chat.confirm '{"allow":false,"call_id":"call_1","chat":"chat_1"}'
```

#### `chat.stop`

Stop a chat's running answer. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api chat.stop '{"chat":"chat_1"}'
```

#### `chat.delete`

Delete a chat. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api chat.delete '{"chat":"chat_1"}'
```

#### `chat.set_allow_writes`

App window only: let a chat make changes without asking. Changes state.

```sh
pabrica api chat.set_allow_writes '{"allow":true,"chat":"chat_1"}'
```

#### `chat.for`

The chat about a PR or work item, made on first use. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api chat.for '{"target":{"kind":"pr","ref":{"number":42,"provider":"github:github.com","repo":"example/doors"}}}'
```

#### `chat.approve`

App window only: post a chat card's draft to the PR or work item, or reject it. Changes state.

```sh
pabrica api chat.approve '{"approve":true,"body":"Thanks, fixed in the next commit.","chat":"chat_1","message":"msg_1","proposal":"p1"}'
```

### terminal

#### `terminal.open`

Open a terminal on a session or a row's workspace; a local shell (target local) opens from the app window alone. Changes state. Not from an agent session; an API client without a session waits for your OK in the window.

```sh
pabrica api terminal.open '{"size":{"cols":120,"rows":40},"target":{"row":"row_feature","type":"shell"}}'
```

#### `terminal.input`

Send bytes to a terminal. Changes state. Not from an agent session; an API client without a session waits for your OK in the window.

```sh
pabrica api terminal.input '{"bytes":[103,105,116,32,115,116,97,116,117,115,13],"id":1}'
```

#### `terminal.resize`

Resize a terminal. Changes state. Not from an agent session; an API client without a session waits for your OK in the window.

```sh
pabrica api terminal.resize '{"id":1,"size":{"cols":120,"rows":40}}'
```

#### `terminal.close`

Close a terminal. Changes state. Not from an agent session; an API client without a session waits for your OK in the window.

```sh
pabrica api terminal.close '{"id":1}'
```

### app

#### `app.focus`

Bring the window to the front. Read-only.

```sh
pabrica api app.focus
```

#### `app.navigate`

Open a page or an item in the window. Changes state. Not from an agent session; a chat always asks first.

```sh
pabrica api app.navigate '{"route":{"target":{"kind":"row","ref":"row_feature"},"type":"entity"}}'
```

#### `app.action`

Run a named UI action in the window, as its key would, such as pabrica::ShowTodo or board::NewRow. Changes state. Not from an agent session or a chat.

```sh
pabrica api app.action '{"name":"pabrica::ShowTodo"}'
```

#### `app.screen`

What is on screen now; `tab` names a tab in front of the page, which is then the page behind it. Read-only.

```sh
pabrica api app.screen
```

#### `app.set_actions`

App window only: the UI action names app.action accepts. Changes state.

```sh
pabrica api app.set_actions '{"names":["pabrica::ShowTodo"]}'
```

#### `app.set_screen`

App window only: report what is on screen, with the text that is not saved. Changes state.

```sh
pabrica api app.set_screen '{"context":{"page":"todo","summary":"Todo"}}'
```

#### `app.board_filter`

The board filter saved for the next start. Read-only.

```sh
pabrica api app.board_filter
```

#### `app.board_filter_set`

GUI only: save the board filter for the next start. Changes state.

```sh
pabrica api app.board_filter_set '{"filter":{"text":"login"}}'
```

#### `app.repo_ranking`

Repos by how often rows use them, most used first. Read-only.

```sh
pabrica api app.repo_ranking
```

#### `app.confirm`

App window only: answer a confirmation request. Changes state.

```sh
pabrica api app.confirm '{"allow":true,"id":"confirm_1"}'
```

### events

#### `events.subscribe`

Stream events, one JSON object per line. Read-only.

```sh
pabrica api events.subscribe '{"topics":["board"]}'
```

### lsp

#### `lsp.open`

App window only: open a file of a row with its language server, starting the server; never on someone else's code. Changes state.

```sh
pabrica api lsp.open '{"path":"C:/Dev/shop/src/cart.ts","row":"row_feature","text":"export const total = 1;"}'
```

#### `lsp.change`

App window only: the open file's whole text after an edit. Changes state.

```sh
pabrica api lsp.change '{"path":"C:/Dev/shop/src/cart.ts","row":"row_feature","text":"export const total = 2;","version":2}'
```

#### `lsp.close`

App window only: close a file with its language server. Changes state.

```sh
pabrica api lsp.close '{"path":"C:/Dev/shop/src/cart.ts","row":"row_feature"}'
```

#### `lsp.request`

App window only: one read-only language server request (definition, references, hover, symbols, rename edits). Changes state.

```sh
pabrica api lsp.request '{"method":"textDocument/hover","params":{"position":{"character":14,"line":0},"textDocument":{"uri":"file:///C:/Dev/shop/src/cart.ts"}},"path":"C:/Dev/shop/src/cart.ts","row":"row_feature"}'
```

#### `lsp.stop`

App window only: stop a row's language servers. Changes state.

```sh
pabrica api lsp.stop '{"row":"row_feature"}'
```

### version

#### `version`

pabrica's version. Read-only. A review of someone else's code may call it about its own row.

```sh
pabrica api version
```

### demo

#### `demo`

Demo profile window only: inject events and drive simulated agents. Changes state.

```sh
pabrica api demo '{"action":"event","kind":{"checks":["build"],"head_sha":"demo1","type":"ci_failed"},"row":"row_feature"}'
```

<!-- methods:end -->
