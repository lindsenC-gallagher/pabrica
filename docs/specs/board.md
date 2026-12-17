# Board

## What it does

The board is the main page. It shows every open row as a lane and every task as a card in one of three columns. You see what agents are doing and what waits on you, and you unblock it from the task detail pane.

## Behaviour the user sees

**Layout**

- **Rows** run top to bottom in priority order. Drag a row, or press `Alt+Up` / `Alt+Down`, to change its rank.
- **Columns**: Waiting, In progress, Closed. There is no Blocked column: a blocked task sits in In progress as a red card, and blocked cards sort first there. An **Answered** Claude mention (U2) sits there too as a green card (the theme's success colour), sorted right after the red ones. A Claude mention still in progress shows "Claude app" where the assignee goes, because the Claude GitHub app does the work.
- **Row header** shows: kind icon, title, phase stepper, PR chip (draft / open / approved / merged, check status), work item chip, hold toggle, YOLO toggle on feature and bug rows (a filled magenta "YOLO" chip when on, a muted "YOLO off" when not; U9; the row pane's header has the same chip and toggle), and avatars of agents working on it.
- **Cards** show: task title, kind, assignee avatar, a spinner while a session runs, context size as a thin bar, and the block reason when blocked, and "Claude answered" when answered.
- **Closed column** collapses to a count per row. Click to expand.
- **Backlog**: rows with nothing started carry a "proposed" stepper and sit in rank order with the rest. A row on hold is dimmed.

**Filters** (toolbar chips, combinable, saved between runs)

| Filter | Shows rows that |
|---|---|
| Assigned to me | have an open task assigned to me |
| Blocked | have a Blocked task |
| Claude answered | have a Claude mention that Claude answered |
| Has PR | link to a PR |
| Draft PR | link to a draft PR |
| Has Claude session | have a live or resumable session |
| Reviewing | are PR review rows |
| Kind | match the chosen row kinds |
| Text | match the typed text in title or task titles |

**Actions**

- **New row** (`n`): pick kind, title, repo, optional PR or work item URL, and YOLO on or off for a feature or bug row. Pasting a PR URL makes a PR review row or links the PR. Pasting an ADO URL makes a work item row.
- **New task** (`t`) on the selected row: title, assignee (any agent or me).
- **Split** on a feature row: queues a Split task for the architect, which creates child rows.
- **Open** (`Enter`) a card or row: the detail pane slides in on the right.
- **Close task** (`c`) (also how you clear an Answered card once you have read it), **reassign** (`a`), **hold row** (`h`), **reopen**.
- Arrow keys or `h j k l` move the selection between cards and rows.

**Detail pane**

- **Row detail** tabs: Overview (markdown body, links), Tasks, Artifacts, Decisions, PR, Work item, Timeline.
- **Task detail** tabs: Overview, Session (transcript, reply box, Allow / Deny, "Take over in terminal"), Terminal.
- **PR tab** is native: title, body as markdown, checks, review state, comment threads, and "Open in browser" (`o`). The work item tab is the same idea for ADO.
- **Human review task**: "Approve and mark ready" closes it and marks the PR ready for review. "Send back" reopens Develop with your note.
- **Signoff task** (a YOLO row's Human review, U9): the Overview lists each decision made on my behalf, high significance first, with choice, alternatives, reason, how to reverse and who made it. Each has **Accept** and **Reject with note**; a reject sends the deciding task back with the note. **Approve all** accepts the rest, closes the Signoff and marks the PR ready.
- **Merge task**: "Merge" merges the PR. "Not yet" snoozes the task.
- **Claude mention task**: the Mention section shows my `@claude` comment. Once answered, a green "Claude's answer" box shows the reply's author, excerpt and link, and "Open in browser" (`o`) opens the reply instead of the mention.
- **Sidebar**: the Board entry shows the red blocked count and, next to it, a green Answered count.

**Side panels: pinned or floating, and resizable (U4)**

- **Pinned** (the default for both): the sidebar and the detail pane dock beside the board. The board narrows to the space left and scrolls sideways when its columns do not fit, so no column sits under a panel.
- **Floating**: the panel overlays the board. The sidebar shows from a thin strip on the left edge (hover or click), `Ctrl+B` or `Ctrl+0`. The detail pane opens over the board's right side. Each hides on `Esc`, a click outside it, or focus going back to the board.
- **Switch mode** with the button in the panel's header, `Ctrl+Shift+B` (sidebar) or `Ctrl+Shift+D` (detail pane). Both are in the `?` list and the palette.
- **Resize** by dragging the panel's inner edge (the cursor changes on hover). The sidebar takes 180 to 480 px, the detail pane 320 px to 60% of the window. Double-click the edge to reset.
- **Saved** in config `ui.sidebar` and `ui.detail` (`pinned`, `width`), 500 ms after the last change.
- `Ctrl+B` still collapses a pinned sidebar to icons.
- **The pin button** (U7) is a Lucide pin icon, 28 px with a 21 px glyph: `pin` while floating (tooltip "Pin"), `pin-off` while pinned ("Unpin").

**One right-side panel at a time (U8)**

- The detail pane, Ask Claude and notifications share the right side. Opening one closes the others; closing it does not bring the last one back.
- `Ctrl+J`, `Ctrl+Shift+N` and `Enter` switch the right side to that panel.
- Chat and notifications use the detail pane's width, pin mode and resize edge.

**Text size (U7)**

- Default 16 px. `Ctrl+=`, `Ctrl+-` and `Ctrl+Shift+0` (reset) change it, 12 to 24 px, saved as `appearance.font_size`.
- Column minimums are in rems and the sidebar's width grows with the text, so cards and labels still fit; the board scrolls sideways sooner at large sizes.

**Links (U7)**

- GitHub, GitLab and Azure DevOps links open in pabrica's web view window; other links open in the browser. The detail header's button reads **Open** for those.
- Right-click a link (detail header button, task Source and answer links, work item links, timeline lines) for **Open here**, **Open in browser** and **Copy link**.

Opening any detail records a history entry.

## Key types and interfaces

```rust
// core::protocol
pub enum Command {
    BoardGet { filter: BoardFilter },
    RowCreate(NewRow), RowUpdate { id: RowId, patch: RowPatch },
    RowMove { id: RowId, before: Option<RowId> }, RowClose { id: RowId },
    TaskCreate(NewTask), TaskUpdate { id: TaskId, patch: TaskPatch },
    TaskClose { id: TaskId, resolution: Resolution, note: Option<String> },
    TaskReopen { id: TaskId, note: Option<String> },
    RowDetailGet { id: RowId }, TaskDetailGet { id: TaskId },
    // ...other pages add their own variants
}

pub struct BoardFilter {
    pub assigned_to_me: bool, pub blocked: bool, pub answered: bool, pub has_pr: bool, pub draft_pr: bool,
    pub has_session: bool, pub reviewing: bool,
    pub kinds: Vec<RowKind>, pub text: Option<String>, pub include_closed: bool,
}

pub struct BoardSnapshot { pub rows: Vec<RowView>, pub counts: BoardCounts }

pub struct RowView {
    pub row: Row, pub phase: Phase, pub tasks: Vec<TaskView>,
    pub pr: Option<PrSnapshot>, pub work_item: Option<WorkItemSnapshot>,
    pub agents: Vec<AgentId>,
}
pub struct TaskView { pub task: Task, pub assignee_name: Option<String>, pub session: Option<SessionSummary> }
```

```rust
// pabrica-ui/src/board/
pub struct BoardView { /* engine: EngineHandle, snapshot, selection, filter */ }
impl BoardView { pub fn new(engine: EngineHandle, cx: &mut Context<Self>) -> Self; }
impl Render for BoardView { /* lanes x columns grid */ }
```

The view subscribes to `Topics::BOARD`. On `Event::Changed` it refetches `BoardGet`, debounced to 100 ms. Filtering runs in the engine so the API returns the same result.

## Acceptance criteria

1. With `FakeEngine`, the board renders five rows and three columns (Waiting, In progress, Closed), and blocked cards are red and first in In progress.
2. Each filter narrows the rows as in the table, and filters combine with AND.
3. Reordering a row persists and changes what the orchestrator picks next.
4. Every action above has a keyboard shortcut and works without a mouse.
5. A task that moves to Blocked in the engine turns red on screen within one second.
6. The phase stepper matches `derive_phase` for every row kind.
7. Closing a human review task calls the provider's "mark ready" and the PR chip changes from draft to open.
8. The PR tab shows checks and comments from cache instantly, then refreshes.
9. The board stays responsive with 200 rows and 2,000 tasks.

## Status

S11, 2026-12-16. Built in `pabrica-ui/src/board/**` and `pabrica-ui/src/detail/**`, verified against `FakeEngine` with screenshots.

**Done**

- **Board**: lanes in rank order, three columns (Waiting, In progress, Closed; blocked cards are red and first in In progress), cells and cards. Row header has kind, phase stepper, PR chip (state and checks), work item chip, open row dependencies, hold toggle and agent badges. Cards show kind, assignee badge ("Me", "D"), a spinner while a session runs, the context bar, open task dependencies and the block reason. Closed collapses to a count per row; click or `x` expands it.
- **Filters**: toolbar chips for assigned to me, blocked on me, has PR, draft PR, has session and reviewing (keys `1` to `6`, `0` clears), Claude answered (key `7`), plus a text filter. Filtering runs in the engine through `board.get`.
- **Keys** (context `Board`): arrows or `hjkl` move, `Enter` opens, `Esc` closes the pane, `n` new row, `t` new task, `c` close, `Shift+C` reopen, `s` start my task, `a` reassign (cycles the roster), `Shift+H` hold, `Shift+S` split, `Alt+Up/Down` (or `Alt+K/J`) move the row, `Alt+Shift+Up/Down` reorder a task in its row, `o` open in browser, `r` refresh the PR, `[` `]` switch detail tabs, `Shift+R` reply, `y` allow, `Shift+N` deny.
- **Mouse**: drag a row header onto another row to rank it; drag a card onto a card in the same row to swap their order.
- **Quick add**: `bug: title` picks the kind; a pasted PR or ADO URL becomes a PR review or work item row; `@developer title` assigns a new task.
- **Detail pane**: task tabs Overview (block reason, reply box, Approve and mark ready, Send back, Merge, Start, Close, Reopen), Session (session state, context, transcript, Allow / Deny on a pending permission request, reply box) and Terminal (placeholder). Row tabs Overview, Tasks, Artifacts, Decisions, PR and Work item. PR and work item panes show the snapshot at once, then `pr.get` / `workitem.get` from cache and fresh. Opening records history. The pane follows the selection and refetches on `Event::Changed`.
- **Tests**: filters (each chip and AND), keyboard movement, closed expansion, row move targets (and that `row.move` reorders the fake engine), task swaps, quick-add parsing, reassign cycling, transcript lines and pending permission.

- **Claude mentions (U2, 2026-12-17)**: `Column::of` puts Answered in In progress; `Column::tasks` sorts blocked, then answered, then by order; `theme::status_slot` maps Answered to the kit's success green. The toolbar count line and the sidebar badge show Answered. Tests: column mapping and sort order on the sample board, keyboard movement through the green card, and the colour slot.

- **Virtualised lanes (acceptance 9, 2026-12-17):** the lanes are a gpui `list` over `ListState`, so only rows in view are laid out. The header stays put while lanes scroll; the grid still scrolls sideways below 870 px. Moving the selection scrolls the selected header or card into view (card heights are estimated for lanes not yet measured). Checked on the real engine with 200 rows and 2,000 tasks (screenshot), plus the test `a_big_board_builds_and_moves_quickly`.

- **Saved filters (2026-12-17, review 2 finding 10):** the chips and filter text are saved in the store key `ui.board_filter` (`app.board_filter_set`) 500 ms after a change, and restored at start (`app.board_filter`), so typing never rewrites `config.yaml`. The old `ui.board.filters` config key is still read when the store has no filter yet, so a saved filter carries over once. Test: `the_board_filter_lives_in_the_store_and_the_old_config_key_seeds_it`.

- **Repo picker (2026-12-17):** the new-row form lists "No repo" and every `config.repos` id. The first repo is picked by default; the choice fills `NewRow::repo` (`nav::config_repos`).

- **Timeline tab (2026-12-17):** the row pane's seventh tab lists the row's history newest first: row created and closed, each task added (with its status now), Claude answers, each session of the row's tasks (state, model, cost, last update), artifacts, decisions, and the PR's last update and comments when the row has a PR. Entries with a link open it. Built from `row.get`, `session.list` and `pr.get` (`detail::timeline::row_timeline`). The engine keeps no log of status changes, so a task shows its current status, not each change.

- **"Not yet" and Ctrl+T (2026-12-17):** a Merge task's "Not yet" button opens a menu (in 1 hour, at 14:00, tomorrow 09:00, Monday 09:00; `detail::snooze::Snooze`) and sends the new core command `task.snooze { id, until }`. `Ctrl+T` on the board opens the selection's detail and a plain shell (`TerminalTarget::Shell`) in the row's folder: in the task Terminal tab, or the row's new eighth tab, Terminal. "Close shell" ends it.

- **Work item area and links (2026-12-17):** the work item pane shows the area path and a Links list. A PR or work item link opens in the same pane; any other link opens in the browser (`remote::link_target`).

- **Pinned, floating and resizable side panels (U4, 2026-12-17):** `pabrica-ui/src/panel.rs` holds the layout (`Panels`, a gpui global) with `Side::range` / `Side::clamp`, the drag handle (`panel::handle`, `panel::on_resize`) and the header button (`panel::pin_button`). The shell draws a floating sidebar over the page from an edge strip; the board and the shell draw a floating detail pane over the page. Actions `pabrica::TogglePinSidebar` (`Ctrl+Shift+B`) and `pabrica::TogglePinDetail` (`Ctrl+Shift+D`). Saved in config `ui.sidebar` / `ui.detail` (`PanelUiConfig`) through `config.patch`. Tests: `widths_clamp_to_each_panels_range`, `pinning_toggles_one_panel`, `layout_round_trips_through_config`, `side_panel_layout_reads_from_ui`. Screenshots checked: both pinned, detail floating, both resized, sidebar floating, and a width restored on restart with the real engine.

- **Columns fit the board (U4 follow-up, 2026-12-17):** Work and the three status columns share the board's width by flex weight (Work 1.2, each status column 1) with a minimum of 180 px for Work and 140 px for each status column (`nav::COL_WEIGHTS`, `nav::COL_MINS`, `nav::column_widths`). Card titles wrap and names and chips end in an ellipsis inside their column. Only below 600 px does the board scroll sideways, with an always-visible horizontal scrollbar, and `h`/`l` scroll the selected column into view (`nav::scroll_to_show`, `BoardView::reveal_column`). Esc on the board with no detail pane open now reaches the workspace, so it hides a floating sidebar without moving focus off the board. Tests: `columns_share_the_width_by_weight_when_they_fit`, `columns_stop_at_their_minimum_and_the_board_scrolls`, `scrolling_shows_a_column_with_the_least_movement`, `the_grid_column_follows_the_selection`. Screenshots at 1400 x 860: both pinned (all four columns visible), detail at its widest (scrollbar), `l` into Closed (scrolled), detail floating.

**Left**

- **Layout with chat open (done):** the board keeps at least 480 px. A pinned detail pane narrows from its set width to 320 px first. A side panel (chat or notifications) docks only while the board and a detail pane still fit at their minimum widths; otherwise it overlays the detail pane from the right. The window cannot shrink below 1100 x 600.

- **Engine side of "Not yet" (S8):** handle `task.snooze`: keep the task out of the queue, toasts and the "blocked on me" count until `until`, then bring it back.
- The Terminal tab waits for S7; "Take over in terminal" is disabled.
- **Timeline history (2026-12-17):** `row.get` carries `RowDetail::history`, every task status change with from, to, time and who (agent id, `me`, `pabrica`, or the Claude answer's author). The Timeline tab shows each one instead of the current status. Tests: `row_get_carries_each_task_status_change_and_who_made_it`, `status_changes_show_from_to_and_who`.

- **U7 and U8 (2026-12-17):** pin icons from `gpui_kit_assets::icon_assets!` in `pabrica-ui/src/assets.rs` (ISC licence in `crates/pabrica-ui/LICENSE-LUCIDE`). Text size in `pabrica-ui/src/zoom.rs`; `panel::text_scale` grows the sidebar and `COL_MINS` are applied as rems. Right side: `shell::RightPanel` and `Workspace::close_right_except`; the board emits `board::DetailOpened`. Web view in `pabrica-ui/src/webview.rs` (`LinkPolicy`, `open`, `link_menu`, `link`) and `webview/window.rs`. Markdown body links open through the same rule on click but have no right-click menu: the kit's markdown view has no hook for one. Tests: `pin_button_offers_the_opposite_of_the_current_mode`, `steps_stay_in_range_and_reset_to_the_default`, `opening_a_right_panel_closes_the_other_two`, `code_links_are_known_hosts_and_configured_accounts`, `other_links_get_browser_and_copy_only`. Screenshots: 16 and 24 px board, 24 px with detail, chat replacing detail and back, a GitHub page in the web view.
- **YOLO rows (U9, 2026-12-17):** `board/view.rs` draws the YOLO chip (`yolo_chip`) and the form button; `BoardView::toggle_yolo` sends `row.update {yolo}`. The detail pane's row header draws the same chip (`detail/views.rs::header`) and `DetailPane::toggle_yolo` sends the same patch (`yolo_toggle`, test `the_row_pane_yolo_chip_flips_feature_and_bug_rows_only`). `detail/signoff.rs` holds the Signoff view: it loads `decision.list` and the row's task titles, sorts by `Decision::signoff_key` (test `the_signoff_lists_my_decisions_high_first_then_oldest_first`), and sends `decision.review`. Approve all reuses the Human review approve (close, then `pr.mark_ready`). Demo: simulated agents on a YOLO row record decisions and get a question auto-answered; the Demo controls scenario "YOLO feature to signoff" runs a new YOLO row to its Signoff (tests `simulated_agents_on_a_yolo_row_decide_for_me_until_the_signoff`, `the_yolo_scenario_makes_a_yolo_feature_with_simulated_agents_running`).
