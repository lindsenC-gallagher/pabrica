---
name: pabrica-drive
description: Drive the running pabrica app from a Claude Code session through its API, without touching the window. Read the board and screen, change rows, tasks, todos and config, switch pages and run any UI action, and take a screenshot to check the result. USE WHEN the user says "control the app", "open X in pabrica", "close that row", "switch to todo", "what's on screen", "check it in the app", or wants a change confirmed in the running app rather than in tests.
---

# Drive the running pabrica app

The running app serves an API on a named pipe that only this Windows user can open. `pabrica api` is the client. It talks to the same engine the window uses, so every change shows in the window straight away.

## Rules

- **Never send keys or clicks to the window.** No SendKeys, no UI automation. Use the API, and use `screenshot.ps1` to look.
- **Stop or restart only an app you started**, by its process id. If the user started it, ask first.
- **Read a method's help before you call it.** Names and parameters change.

## Find the binary

Use the release build: `C:\Dev\pabrica\target\release\pabrica.exe`. A debug build is at `target\debug\pabrica.exe`. Both talk to whichever app is running.

For API calls, run `pabrica-cli.exe` from the same folder instead, with the same arguments (`pabrica-cli api board.get`). It answers in about 50 ms; the app binary takes about half a second just to start. Agents the app starts already get it as `pabrica`.

## 1. See what methods exist

```sh
pabrica api --list              # every method with one line of help
pabrica api help row.close      # one method: what it does and an example
pabrica api docs                # the whole API reference
```

## 2. Read state

| Want | Call |
|---|---|
| The board | `pabrica api board.get` |
| What the window shows | `pabrica api app.screen` |
| Agents | `pabrica api agent.list` |
| Live events | `pabrica api subscribe` (streams until stopped) |
| Config | `pabrica api config.get` |

## 3. Change things

- **Data:** rows, tasks, todos, notifications. For example `pabrica api row.close '{"id":"R3"}'`.
- **Most changes wait for the user.** Reads, showing pages, todos, reminders, titles, notifications, a refresh, pausing the queue and putting a row on hold run at once. Every other call (create, close, move, approve, reply, retry, resume, hold off, YOLO, a chat message) shows the user one card in the window and waits up to two minutes for the answer. So:
  1. Tell the user that a card is waiting, and what it is for.
  2. Give the command a timeout of 150 seconds or more, and send the call once. A second call makes a second card.
  3. If it fails with `denied`, the user said no or did not answer. Say so and stop. Don't send it again or try another method for the same change.
- **Show something:** `pabrica api app.navigate '{"route":{"target":{"kind":"row","ref":"R1"},"type":"entity"}}'`.
- **Run a UI action, as its key would:** `pabrica api app.action '{"name":"pabrica::ShowTodo"}'`. Page actions such as `board::NewRow` or `todo::AddTodo` switch to their page first. Only the actions in `SOCKET_ACTIONS` (`pabrica-core`) run from the API: showing pages, moving the selection, filters, new row and most todo edits. The rest are refused, such as approving, merging, closing, moving or starting work, shells, sending a REST request, deletes, undo, links, zoom and layout, and answering a dialog: call the method itself, such as `row.close`. Names are the ones in the leader menu and the search list (`crates/pabrica-ui/src/leader.rs`, `keymap.rs`). An unknown name is refused with an error once the window has started.
- **Bring the window forward:** `pabrica api app.focus`.

## 4. Change config

Edit `~/.config/pabrica/config.yaml` directly. The app watches it and reloads within a second; confirm with `pabrica api config.get`.

Do not use `config.patch` from a session: a change from outside the window waits for the user to approve it in the app, and the call times out if nobody does.

Tokens never go in `config.yaml`. They live in the OS keystore; the user enters them in Settings.

## 5. Check the result

1. Call `pabrica api app.screen` to confirm the page and selection.
2. Take a screenshot and look at it:

   ```sh
   pwsh -File .claude/skills/pabrica-drive/screenshot.ps1 -Out "<scratchpad>/shot.png"
   ```

   Add `-ProcessId <pid>` when more than one pabrica runs.

## Restart after a build

1. Stop the instance you started: `Stop-Process -Id <pid>`. The exe is locked while it runs, so a release build fails with "Access is denied" until then.
2. `cargo build --release`.
3. Start it again with `Start-Process C:\Dev\pabrica\target\release\pabrica.exe -WorkingDirectory C:\Dev\pabrica -PassThru` and note the new pid.
