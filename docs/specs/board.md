# Board

## What it does

The board is the main page. It shows every open row as a lane and every task as a card in one of four columns. You see what agents are doing and what waits on you, and you unblock it from the task detail pane.

## Behaviour the user sees

**Layout**

- **Rows** run top to bottom in priority order. Drag a row, or press `Alt+Up` / `Alt+Down`, to change its rank.
- **Columns** (U13): Waiting, Available, In progress, Closed. **Waiting** holds tasks that wait on another task or row, sit in a row on hold, or are snoozed. **Available** holds waiting tasks nothing holds back, so an agent (or I, for my own tasks) can start them now. The engine sets `TaskView::available` with `rules::is_available`, the same rule the orchestrator starts work by, so the two never disagree. There is no Blocked column: a blocked task sits in In progress as a red card, and blocked cards sort first there. An **Answered** Claude mention (U2) sits there too as a green card (the theme's success colour), sorted right after the red ones. A Claude mention still in progress shows "Claude app" where the assignee goes, because the Claude GitHub app does the work.
- **Row header** shows: kind icon, title, phase stepper, PR chip (draft / open / approved / merged, check status), work item chip, hold toggle, YOLO toggle on feature and bug rows (a filled magenta "YOLO" chip when on, a muted "YOLO off" when not; U9; the row pane's header has the same chip and toggle), and avatars of everyone on its open tasks (U15): each assignee, and the agent running a task nobody assigned. Up to four overlap; more fold into a "+N" badge; hover lists every name. The kind chip and the header's left edge take the row kind's colour (U18): Feature blue, Bug amber, PR review magenta, Work item cyan, Personal the plain text colour. They come from the theme's base colours, so light and dark both work; red and green stay for blocked and answered.
- **Cards** show: task title, kind, assignee avatar (the assignee, else the agent of its live session, so a card with a spinner never says "Unassigned"; U15), a spinner while a session runs, context size as a thin bar, and the block reason when blocked, and "Claude answered" when answered.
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
- **Close task** (`c`) (also how you clear an Answered card once you have read it), **reassign** (`a`, cycles the roster through `task.assign`), **hold row** (`h`), **reopen**.
- Arrow keys or `h j k l` move the selection between cards and rows.

- **Click again to close** (U16): a click on the row header or card the detail pane already shows closes the pane. A click on another one switches to it. `Enter` still only opens.
- **Drag a card to any column** (U17): the column lights up, and the drop sends `task.move`. Waiting or Available puts it back in the queue (which of the two it shows in follows from its dependencies), In progress means I work on it now (it becomes mine), Closed closes it as done. Human review, Signoff, Merge and Claude mention tasks keep their own buttons and refuse a drag. If an agent is working on the card (its spinner shows), a dialog asks "Move it to X and stop the agent?" first; Cancel leaves it as it was. A drop on a card in the same column still swaps their order.
- **Busy line** (U19): while the board refetches or the engine polls a provider, the footer shows a spinner and what it is doing ("Syncing 3 PRs from GitHub…", "Refreshing board…"). It appears only after 200 ms, so quick refreshes do not flicker. The engine sends `Event::Activity` with every piece of work in flight.

**Detail pane**

- **Row detail** tabs: Overview (markdown body, links), Tasks, Artifacts, Decisions, PR, Work item, Timeline.
- **Assignee** (U14): the task Overview's "Assignee" button opens a menu: Let pabrica pick, each enabled agent, and Me (no agent picks it up). Human review, Signoff and Merge offer only Me. It sends `task.assign`.
- **Waits on** (U20): the chip counts the open tasks this one depends on. Hover lists each with its status; click opens a menu to open one.
- **Triage comment** (U23): a blocked one shows **Fix it** (an agent applies the verdict; the reply box text goes along as a note) and **Dismiss** (closes it, nothing posted on the PR).
- **Task detail** tabs: Overview, Session (transcript, reply box, Allow / Deny, "Take over in terminal"), Terminal.
- **PR tab** is native: title, body as markdown, checks, review state, comment threads, and "Open in browser" (`o`). The work item tab is the same idea for ADO.
- **Human review task**: "Approve and mark ready" closes it and marks the PR ready for review. "Send back" reopens Develop with your note.
- **Signoff task** (a YOLO row's Human review, U9): the Overview lists each decision made on my behalf, high significance first, with choice, alternatives, reason, how to reverse and who made it. Each has **Accept** and **Reject with note**; a reject sends the deciding task back with the note. **Approve all** accepts the rest, closes the Signoff and marks the PR ready.
- **Merge task**: "Merge" merges the PR. "Not yet" snoozes the task.
- **Claude mention task**: the Mention section shows my `@claude` comment. Once answered, a green "Claude's answer" box shows the reply's author, excerpt and link, and "Open in browser" (`o`) opens the reply instead of the mention.
- **Sidebar**: the Board entry shows the red blocked count and, next to it, a green Answered count.

**Side panels (U4, U11)**

- **Sidebar**: always docked. The header button or `Ctrl+B` collapses it to a 52 px icon rail, or expands it again. Collapsed, each icon shows its label on hover and a badge colours its icon. `Ctrl+0` expands it and focuses the list.
- **Detail pane**: pinned (the default) docks beside the board, which narrows and scrolls sideways when its columns do not fit. Floating opens it over the board's right side; it hides on `Esc`, a click outside it, or focus going back to the board. Switch with its header pin button or `Ctrl+Shift+D`.
- **Resize** by dragging the panel's inner edge (the cursor changes on hover). The sidebar takes 180 to 480 px, the detail pane 320 px to 60% of the window. Double-click the edge to reset.
- **Saved** in config `ui.sidebar` (`collapsed`, `width`) and `ui.detail` (`pinned`, `width`), 500 ms after the last change.
- **The pin button** (U7) is a Lucide pin icon, 28 px with a 21 px glyph: `pin` while floating (tooltip "Pin"), `pin-off` while pinned ("Unpin").
- **Recent** (U12): `Alt+1` to `Alt+9` open the first nine items, and each row shows its key.

**One right-side panel at a time (U8)**

- The detail pane, Ask Claude and notifications share the right side. Opening one closes the others; closing it does not bring the last one back.
- `Ctrl+J`, `Ctrl+Shift+N` and `Enter` switch the right side to that panel.
- Chat and notifications use the detail pane's width, pin mode and resize edge.
- Only one detail pane shows: one opened from search or history replaces the board's own, and the board's replaces it.

**Text size (U7)**

- Default 16 px. `Ctrl+=`, `Ctrl+-` and `Ctrl+Shift+0` (reset) change it, 12 to 24 px, saved as `appearance.font_size`.
- Column minimums are in rems and the sidebar's width grows with the text, so cards and labels still fit; the board scrolls sideways sooner at large sizes.

**Links and web tabs (U7, U10)**

- GitHub, GitLab and Azure DevOps links open in a **web tab** in the main window, in place of the page; other links open in the browser. The detail header's button reads **Open** for those.
- The tab strip shows the app first as a factory icon (tooltip "pabrica"; it cannot be closed), then one tab per page with its title and a close button. The sidebar and any navigation show the app; web tabs stay loaded in the background.
- A web tab's toolbar has back, forward, reload, the URL and **Open in browser**. A link that asks for a new window opens a new tab; a link already open switches to its tab.
- The page hides while a dialog or an overlaid right panel shows, because the native view would cover it.
- Right-click a link (detail header button, task Source and answer links, work item links, timeline lines) for **Open here**, **Open in browser** and **Copy link**.
- **Open** on a notification (toast or feed) shows the item in a **temporary tab** at the right end of the strip, titled in italics. Switching to any other tab, the app or a page closes it, and a second notification replaces it.

Opening any detail records a history entry.

## Key types and interfaces

```rust
// core::protocol
pub enum Command {
    BoardGet { filter: BoardFilter },
    RowCreate(NewRow), RowUpdate { id: RowId, patch: RowPatch },
    RowMove { id: RowId, before: Option<RowId> }, RowClose { id: RowId },
    TaskCreate(NewTask), TaskUpdate { id: TaskId, patch: TaskPatch },
    TaskAssign { id: TaskId, agent: Option<AgentId> }, TaskMove { id: TaskId, to: TaskStatus },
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
pub struct TaskView {
    pub task: Task, pub assignee_name: Option<String>, pub session: Option<SessionSummary>,
    pub available: bool, // Waiting and nothing holds it back: the Available column
}
```

```rust
// pabrica-ui/src/board/
pub struct BoardView { /* engine: EngineHandle, snapshot, selection, filter */ }
impl BoardView { pub fn new(engine: EngineHandle, cx: &mut Context<Self>) -> Self; }
impl Render for BoardView { /* lanes x columns grid */ }
```

The view subscribes to `Topics::BOARD`. On `Event::Changed` it refetches `BoardGet`, debounced to 100 ms. Filtering runs in the engine so the API returns the same result.

## Acceptance criteria

1. With `FakeEngine`, the board renders five rows and four columns (Waiting, Available, In progress, Closed), and blocked cards are red and first in In progress.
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

- **Pinned, floating and resizable side panels (U4, 2026-12-17):** `pabrica-ui/src/panel.rs` holds the layout (`Panels`, a gpui global) with `Side::range` / `Side::clamp`, the drag handle (`panel::handle`, `panel::on_resize`) and the header button (`panel::pin_button`). The shell draws a floating sidebar over the page from an edge strip; the board and the shell draw a floating detail pane over the page. Actions `pabrica::TogglePinSidebar` (`Ctrl+Shift+B`) and `pabrica::TogglePinDetail` (`Ctrl+Shift+D`). Saved in config `ui.sidebar` / `ui.detail` (`PanelUiConfig`) through `config.patch`. Tests: `widths_clamp_to_each_panels_range`, `pinning_toggles_one_panel`, `layout_round_trips_through_config`, `side_panel_layout_reads_from_ui`. Screenshots checked: both pinned, detail floating, both resized, sidebar floating, and a width restored on restart with the real engine. The sidebar's pin and floating mode were replaced by collapse in U11.

- **Columns fit the board (U4 follow-up, 2026-12-17):** Work and the three status columns share the board's width by flex weight (Work 1.2, each status column 1) with a minimum of 180 px for Work and 140 px for each status column (`nav::COL_WEIGHTS`, `nav::COL_MINS`, `nav::column_widths`). Card titles wrap and names and chips end in an ellipsis inside their column. Only below 600 px does the board scroll sideways, with an always-visible horizontal scrollbar, and `h`/`l` scroll the selected column into view (`nav::scroll_to_show`, `BoardView::reveal_column`). Esc on the board with no detail pane open now reaches the workspace, so it hides a floating sidebar without moving focus off the board. Tests: `columns_share_the_width_by_weight_when_they_fit`, `columns_stop_at_their_minimum_and_the_board_scrolls`, `scrolling_shows_a_column_with_the_least_movement`, `the_grid_column_follows_the_selection`. Screenshots at 1400 x 860: both pinned (all four columns visible), detail at its widest (scrollbar), `l` into Closed (scrolled), detail floating.

- **New row, extra tasks, task descriptions (2026-12-17):**
  - **New row is shown:** after the new-row form, `BoardView::create_row` keeps the id from `row.create`'s `Created` reply in `reveal_row`. Once a snapshot holds that row, `reveal_new_row` selects it and scrolls its lane into view.
  - **Extra tasks:** `t` adds a task to the row. A bare title is an unassigned Manual task: a prompt any free agent picks up (a dynamic agent, else a developer; see `orchestrator.md` step 6). `@me title` assigns it to me, even before the roster loads; `@developer title` assigns that agent (`nav::parse_new_task`). Tests: `quick_add_task_is_mine_with_at_me_and_an_agent_prompt_without`, `an_unassigned_prompt_goes_to_a_dynamic_agent_else_a_developer`.
  - **Graveyard:** closed rows sit in a graveyard at the bottom of the board, hidden by default. The toolbar's "Show graveyard" button or `g` sets `BoardFilter::include_closed`. That choice is saved with the board filter and kept when you clear the other filters. `nav::graveyard_last` sorts closed rows below the open ones. A "Graveyard (N) · hide" line heads them, and the lanes are dimmed but can still be opened and reopened (`Shift+C`). Rows rank among open rows only: moves and drops skip the graveyard. Graveyard rows can be reached with the keyboard only while shown. The fake engine has one closed feature, "CSV import". The count is known only once the graveyard is shown, because hidden closed rows are not fetched. Test: `the_graveyard_is_hidden_by_default_and_shown_last`.
  - **Ready to merge is green:** an open feature or bug row whose PR is open, not draft, approved, green and mergeable gets a `success` tint (10%) across the whole lane. With no PR snapshot yet, an open Merge task counts (`nav::ready_to_merge`). Test: `a_lane_is_green_when_my_pr_can_merge`.
  - **Cards slide between columns:** when an engine event's refetch moves a card to another column, the card slides in from the old column's side and fades in from 0.4, over 250 ms with ease-out. The distance is the real column distance. `nav::task_columns` and `nav::column_moves` detect the move, and `view::slide_in` draws it. Each move gets its own animation id (`Slide::seq`). There is no slide on first load, on a filter change, or after your own drag (`BoardView::send_drag`). gpui's `reduce_motion` shows the end state at once. Test: `only_a_task_that_changes_column_slides`.
  - **Key hints on buttons:** New row (`N`), the filter chips (`1` to `7`), Clear (`0`, shown while a filter is on), the graveyard button (`G`), and the form's Add (`Enter`) and Cancel (`Esc`) show their key as a `keymap::key_hint` chip instead of a tooltip.
  - **Description as context:** the task Overview's Description has an Edit button. It swaps in a text box; Save or `Ctrl+Enter` sends `task.update` with `body_md`, Cancel drops it (`DetailPane::edit_description`, `save_description`). The agent's first prompt carries the description (`prompt::task_prompt`); a running session is not interrupted. Tests: `the_task_description_reaches_the_agent_as_context`, fake engine `an_extra_task_for_me_keeps_its_assignee_and_takes_a_description`.

**Left**

- **Layout with chat open (done):** the board keeps at least 480 px. A pinned detail pane narrows from its set width to 320 px first. A side panel (chat or notifications) docks only while the board and a detail pane still fit at their minimum widths; otherwise it overlays the detail pane from the right. The window cannot shrink below 1100 x 600.

- **Engine side of "Not yet" (S8):** handle `task.snooze`: keep the task out of the queue, toasts and the "blocked on me" count until `until`, then bring it back.
- The Terminal tab waits for S7; "Take over in terminal" is disabled.
- **Timeline history (2026-12-17):** `row.get` carries `RowDetail::history`, every task status change with from, to, time and who (agent id, `me`, `pabrica`, or the Claude answer's author). The Timeline tab shows each one instead of the current status. Tests: `row_get_carries_each_task_status_change_and_who_made_it`, `status_changes_show_from_to_and_who`.

- **U7 and U8 (2026-12-17):** pin icons from `gpui_kit_assets::icon_assets!` in `pabrica-ui/src/assets.rs` (ISC licence in `crates/pabrica-ui/LICENSE-LUCIDE`). Text size in `pabrica-ui/src/zoom.rs`; `panel::text_scale` grows the sidebar and `COL_MINS` are applied as rems. Right side: `shell::RightPanel` and `Workspace::close_right_except`; the board emits `board::DetailOpened`. Web view in `pabrica-ui/src/webview.rs` (`LinkPolicy`, `open`, `link_menu`, `link`) and `webview/window.rs`. Markdown body links open through the same rule on click but have no right-click menu: the kit's markdown view has no hook for one. Tests: `pin_button_offers_the_opposite_of_the_current_mode`, `steps_stay_in_range_and_reset_to_the_default`, `opening_a_right_panel_closes_the_other_two`, `code_links_are_known_hosts_and_configured_accounts`, `other_links_get_browser_and_copy_only`. Screenshots: 16 and 24 px board, 24 px with detail, chat replacing detail and back, a GitHub page in the web view.
- **YOLO rows (U9, 2026-12-17):** `board/view.rs` draws the YOLO chip (`yolo_chip`) and the form button; `BoardView::toggle_yolo` sends `row.update {yolo}`. The detail pane's row header draws the same chip (`detail/views.rs::header`) and `DetailPane::toggle_yolo` sends the same patch (`yolo_toggle`, test `the_row_pane_yolo_chip_flips_feature_and_bug_rows_only`). `detail/signoff.rs` holds the Signoff view: it loads `decision.list` and the row's task titles, sorts by `Decision::signoff_key` (test `the_signoff_lists_my_decisions_high_first_then_oldest_first`), and sends `decision.review`. Approve all reuses the Human review approve (close, then `pr.mark_ready`). Demo: simulated agents on a YOLO row record decisions and get a question auto-answered; the Demo controls scenario "YOLO feature to signoff" runs a new YOLO row to its Signoff (tests `simulated_agents_on_a_yolo_row_decide_for_me_until_the_signoff`, `the_yolo_scenario_makes_a_yolo_feature_with_simulated_agents_running`).
- **Web tabs, temporary tabs, sidebar rail, Recent keys (U10 to U12, 2026-12-17):** `pabrica-ui/src/webview/pane.rs` holds `WebPane` (toolbar plus the native view, `set_shown`, `NewTab`). `shell.rs` keeps `Workspace::tabs` and `active_tab`, draws `tab_strip`, hides the native view while `covered`, and opens notifications in a temporary tab with `Workspace::open_preview` (a `DetailPane` with `fill`). `webview::set_host` lets any view reach the shell's `open_web`. The sidebar's `collapse_button` and `panel::set_sidebar_collapsed`; `keymap::open_recent` and `recent_index`. The palette's rows keep clear of the list's scrollbar. Tests: `closing_a_web_tab_picks_the_next_like_a_browser`, `layout_round_trips_through_config`.
- **Available column, manual assignment and board follow-ups (U13 to U20, 2026-12-17):** `rules::is_available` decides Available for the board (`BoardSource::task_view`) and the scheduler (`scheduler::is_ready` adds "not mine"); snoozes moved into `SchedInput::snoozed`. `BoardCounts::available` counts it. `nav::Column` has four status columns; `COL_MINS` are now 180 for Work and 110 for each status column (740 px before, 620 px now), so all five still fit with both panels pinned. `task.assign` and `task.move` are engine commands; agents may not call either. `TaskView::worker` feeds the card name and `RowView::agents`. `TaskDetail` carries `deps` and `roster`. `theme::kind_slot` / `kind_color` map row kinds. The poller's `spawn_reporting` says when a round starts, and the engine publishes `Event::Activity`. Tests: `available_means_waiting_with_nothing_holding_it_back`, `available_holds_what_the_engine_says_an_agent_can_start_now`, `blocked_then_answered_tasks_sit_first_in_in_progress`, `a_drop_moves_to_the_column_status`, `clicking_what_the_pane_shows_closes_it`, `the_busy_line_waits_200_ms_then_names_the_work`, `avatars_past_four_fold_into_a_count`, `the_assignee_menu_offers_pabrica_then_each_agent_and_approvals_only_to_me`, `waits_on_lists_each_open_task_with_its_status`, `every_row_kind_has_its_own_readable_colour_apart_from_red_and_green`, `task_assign_is_kept_by_the_orchestrator_and_checked`, `task_move_drags_a_task_to_a_column_as_me`, `a_poll_round_is_labelled_by_what_it_syncs`.
- **Prompt rows (2026-12-17):** `RowKind::Prompt` rows come from Ask Claude's "Create + new row". The chip reads "Prompt" in the muted text colour (`theme::KindSlot::Muted`). `BoardView::reveal(id)` selects and scrolls to a row made outside the board; the shell calls it on `ChatPanelEvent::RowCreated`. The stepper follows all of a Prompt row's tasks, not only its pipeline's one planning task (`rules::derive_phase`). The sample board has one (`row_prompt`).
- **Chip counts (2026-12-18):** each quick filter chip shows, in brackets after its label, how many rows it would show on its own, with the search and kinds still applied and the other chips ignored: "Has PR (3)". The shortcut number stays in its key badge. The board fetches a second snapshot with the chips cleared to count them (`nav::without_chips`, `nav::chip_counts`). Test: `each_chip_counts_the_rows_it_alone_would_show`.
- **Counts in column headers (2026-12-18):** the counts line above the board is gone. Each column header carries its count instead: Work counts rows, In progress includes Blocked and Answered. While a filter hides some, a header reads shown/total, such as "Waiting 1/3". The total comes from the unfiltered board the view fetches alongside the filtered one, which also feeds the chip counts. Test: `column_headers_count_their_tasks_and_show_the_total_while_filtered`.
- **New-row dialog (2026-12-18):** `n` (or New row) opens a dialog instead of the thin bar: Kind, Title, Details, Link (a PR or work item URL), Repo, Start, YOLO and Hold. Enter in the title or Add row creates it; Esc or Cancel closes it. Start shows only for feature and bug rows: "Auto: from the PR" (the default) or "At <step>" for work already under way. The repo starts on `app.default_repo`, else the first repo. A title is optional when there is a link. `board/new_row.rs`. Tests: `the_form_builds_a_row_and_needs_a_title_or_a_link`, `only_rows_with_a_pipeline_offer_a_start_step`, `new_rows_start_on_the_default_repo_or_the_first`.
