# U24 batch: where to pick up

Status on 2026-12-17. The user ran low on tokens, so every agent was stopped mid-task and the work was committed as it stood. The workspace builds (`cargo build --workspace --all-targets`). See "Tests" for what fails.

## Done and built

- **Notifications:** sidebar icons per group (mentions, waiting on me, PRs, other) with badges and a hover list of unread titles. Each kind has two switches, in-app and OS (`notify.rs` `Channel {in_app, os}`, Settings, Notifications). Has its own toast stack: hovering a toast makes it transparent and lets clicks pass through, and the toast's buttons still work. Snooze 1h in toasts and the feed (`s`).
- **Font:** `appearance.font_family`, default JetBrains Mono.
- **Page keys:** Alt+B/T/H/S.
- **Chat:** padding added. Send (Enter) and Send in background (Ctrl+Enter), and the chat keeps going after the panel closes. The context follows what is on screen: detail pane, temporary tab, board selection, or a GitHub PR web tab (`shell.rs` `screen`, `add_focus`, `pr_from_url`).
- **Board:**
  - a selection ring
  - rows collapse while you drag one
  - a full-width status bar below the right panel
  - a branch chip
  - multi-line reply box (Ctrl+Enter sends)
  - a PR link on Human review tasks
  - a scroll to new rows
- **Agents menu** (sliders icon next to "Agents"): switches for the tasks that spend tokens (`orchestrator.manual_kinds`).
- **Terminal:** uses pwsh 7. The web view gives focus back to the app when hidden (likely fix for "can't type in new row").
- **Sessions:** Research and Plan share a session. Develop, Test and Validate each start fresh.
- **Labels:** "Develop" is now "Dev".
- **Key chips:** buttons show their shortcut (`keymap::key_hint`) in the detail pane, todo and remote panes.
- **Sidebar:** clicking an active agent jumps to its task on the board (`SidebarEvent::JumpToTask`, `BoardView::jump_to_task`).
- **Demo:** taking over a simulated (`sim-…`) session starts a fresh `claude` (test `take_over_of_a_simulated_session_starts_a_new_claude`).

## Partly done: agents were stopped. Check each and finish it

Each was briefed in the transcript. Read the diff in the named files before carrying on.

| Feature | Main files | Where it stopped |
|---|---|---|
| Graveyard, green row for my mergeable PR, board key chips, slide animation between columns | `pabrica-ui/src/board/*` | Clippy running. Animation probably not started. Two duplicate fns (`reveal`, `index`) were reported, but the build is now clean |
| Usage banner at 80% (5-hour and weekly) | `pabrica-core/src/limits.rs`, `pabrica-ui/src/limits.rs`, `pabrica-agents/src/stream.rs` | Demo controls done. Check that the banner is hooked into `shell.rs` under the top bar |
| Clone pool for cc-workspaces 1 to 9 | `pabrica-config` `RepoConfig.pool`, `orchestrator/src/workspace.rs`, `scheduler.rs` | Tests were running. Still to do: give the user the YAML for their config and apply it **only with their OK** |
| Re-review when my approval is reset, plus one task per comment I leave on others' PRs (AwaitAuthor, then CheckReply, then me) | `core` integration/rules/model, `pabrica-integrations`, `orchestrator/events.rs` | Was writing spec status. Comment-task part may be partial |
| Vim mode (Shift+HJKL, Ctrl+F/B, Space leader menu) | `pabrica-ui/src/leader.rs`, `keymap.rs`, `shell.rs`, Settings, Keyboard | Mid-build |
| Ask Claude "Create + new row" (Prompt row, breakdown task creates the tasks) | `chat.rs`, core model/rules, `agents/prompt.rs` | Mid-build |
| Bug pipeline: Reproduce, Plan (blocks for my review, with alternatives), Fill in TFS (draft, then Apply), Fix, Raise draft PR, Review, Validate, Human review, Mark PR ready, Merge. Also: tasks created up front, and syncing when I mark ready on GitHub | `orchestrator/src/pipeline.rs`, `raise.rs`, `rules.rs`, `scheduler.rs` `session_plan` | Was on the `session_plan` change. Up-front creation and the ready sync may be missing |
| Short ids R7 / T42, resolvable in `pabrica api` | `core/src/short_ref.rs`, `orchestrator/src/short_refs.rs` | Was adding the id to notification titles |
| Agent skills checklist (Plan, Develop, Review, Test, Validate, Chore), the specialist preferred, and Light/Heavy review weight picking Fable or Opus | `core` model/rules, `scheduler.rs` `pick_agent`, Settings, Agents | Adding a form test. Review weight not started |

New token-spending task kinds still need adding to `sidebar.rs` `TOKEN_KINDS`.

## Not started

- **gh-plus in pabrica:** plan in `docs/plans/gh-plus-in-pabrica.md`. The user agreed to all five decisions. **Wait for "go" before phase 1.** Never edit `C:\Dev\gh-plus`. Rust only.
- **Multiple workspaces:** each window is a workspace with its own board. Opening the app opens the last workspace. Switching workspace opens a new window and keeps the current one open.
- **Do-not-disturb switch in the sidebar:** suppresses toasts.
- **Orchestrator as Rust code, not an agent:** check which orchestration steps still run through an agent and move them into the engine.
- **Terminal icon next to each agent in the sidebar:** opens that agent's Claude Code session in a terminal in a new tab.
- **CPU and memory per agent:** an indicator for each running agent session.
- **New-tab button:** opens a website, a PowerShell terminal, or a Claude Code session with its working folder set to `C:\Dev`.
- **Plan review task:** a `PlanReview` task kind, assigned to me, right after Plan in the Feature and Bug pipelines. Develop waits on it.
  - **Red when ready:** "Ready for your plan review", with the plan artifact on the Overview.
  - **Send back with note:** reopens Plan with the note. Plan resumes its own session (`scheduler.rs` `session_plan` already does this) and completes again, and Plan review turns red again.
  - **Approve plan:** closes Plan review, and Develop starts.
  - **Reopening Plan resets what follows:** add `TaskKind::Plan` to the `requeue_after` kinds in `state.rs` `TaskReopen`.
  - **Skipped on YOLO and Prompt rows.**
  - **Check first:** the Bug pipeline's Plan already "blocks for my review" (partly-done table above). Fold that into this.
- **Agents menu stays open while ticking:** the sliders menu on the sidebar's Agents header (`sidebar.rs` `token_menu`) closes on every click. It should stay open so I can tick and untick several kinds in one go.
  - **Ticks must update live:** the menu builds each item's tick from `manual` and `paused` when it opens, so an open menu would show stale ticks.
  - **Check first:** whether `gpui-component =1.0.0` `PopupMenu` can keep itself open after a click. If not, use a popover with checkboxes.
- **Connection icons in the status bar:** TFS, GitHub and Claude icons at the bottom left of the status bar (`board::status_bar`, placed in `shell.rs`). Each shows connected, not connected or errors.
  - **TFS and GitHub:** read `integration.status`, which Settings already calls (`settings/mod.rs`).
  - **Claude:** no health call yet. Decide what counts as an error (CLI missing, sign-in failed, last session failed to start, usage limit hit).
  - **Hover** shows the detail, such as the last error and when. **Click** opens that section of Settings.
- **Settings → Agents roster is cramped:** the roster (`settings/sections.rs`, the skills checklist near line 341) has no room to breathe.
  - **Agents run together:** each skills row sits right on top of the next agent's name. Give each agent its own block, with a gap or a divider between agents.
  - **Label the skills:** add a small "Takes:" label, indented under the name, so the checkboxes read as part of that agent.
  - **The only ticked skill looks broken:** it is disabled so the last one can't be unticked, which greys it out. Keep it looking ticked, and say why on hover.
  - **Me row overflows:** the "Human. You are always present…" text runs under the On column. Wrap it inside the Model column.
  - **Delete icon floats:** the delete button sits away from its row. Line it up with the On toggle.
- **Roster: effort, sonnet and haiku per agent:** in Settings → Agents, each roster entry's model dropdown (`settings/sections.rs` roster) also offers `sonnet` and `haiku`, and gets an effort picker next to it. Effort reaches the session through `SessionSpec` in `pabrica-agents`. Check the installed `claude --help` for the effort flag first.
  - **Check first:** chat refuses sonnet and haiku on purpose (`chat.md`: falls back to opus). Decide whether agents should allow them.
  - **Goes with:** the Models page effort column (being built now).
- **Font is a list picker:** Settings → Appearance font fields become a dropdown of installed fonts (`cx.text_system().all_font_names()`, which `theme.rs` `apply_theme` already reads), not free text.
- **Open code links in pabrica, per provider:** the one "Open code links in pabrica" switch becomes three: GitHub, Azure DevOps and GitLab, each on its own. Right-click still opens the browser.

## Tests: 27 fail (mid-work, expected)

Run `cargo test --workspace --all-features --no-fail-fast`. Most failures come from the half-finished pipeline rework (bug pipeline, tasks created up front, Raise draft PR, Mark ready):

- **pabrica-core:** 7 in rules (pipeline, phase, event tasks, merge/mention), 2 in fixtures.
- **pabrica-orchestrator:** 6 (push after develop, refused complete, snoozed merge, merge head, review/test push, YOLO demo).
- **pabrica-ui:** 5 (board nav hjkl, blocked order, graveyard, big board timing, models section).
- **pabrica-agents:** 1 (resolving_names_the_agent_and_its_model, from the skills change).
- **pabrica-api:** 3 (every method documented or has help: a new method, probably `ref.resolve`, missing from api.md).

Fix those first.

## Housekeeping when finishing

- Update the specs: notifications.md (groups, two switches, toast stack, snooze, hover lists), board.md and settings.md.
- Add a DECISIONS entry for U24.
- Run `cargo fmt`, workspace clippy and all tests.
