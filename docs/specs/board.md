# Board

## What it does

The board is the main page. It shows every open row as a lane and every task as a card in one of four columns. You see what agents are doing and what waits on you, and you unblock it from the task detail pane.

## Behaviour the user sees

**Layout**

- **Rows** run top to bottom in priority order. Drag a row, or press `Alt+Up` / `Alt+Down`, to change its rank.
- **Columns** (U13): Waiting, Available, In progress, Closed. **Waiting** holds tasks that wait on another task or row, sit in a row on hold, or are snoozed. **Available** holds waiting tasks nothing holds back, so an agent (or I, for my own tasks) can start them now. The engine sets `TaskView::available` with `rules::is_available`, the same rule the orchestrator starts work by, so the two never disagree. While the queue is paused, an Available card the scheduler would start says **Queue paused** with a **Resume** button (`TaskView::queue_paused`, test `a_ready_card_says_the_queue_is_paused_until_it_resumes`), so it does not look stuck. There is no Blocked column: a blocked task sits in In progress as a red card, and blocked cards sort first there. An **Answered** Claude mention (U2) sits there too as a green card (the theme's success colour), sorted right after the red ones. A Claude mention still in progress shows "Claude app" where the assignee goes, because the Claude GitHub app does the work.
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
- **Drag a card to any column** (U17): the column lights up, and the drop sends `task.move`. Waiting or Available puts it back in the queue (which of the two it shows in follows from its dependencies), In progress means I work on it now (it becomes mine), Closed closes it as done. Human review, Signoff and Merge tasks drag like any other (2026-12-21, the user asked for it over U17): a drop on Closed closes the task only, after a dialog that says the PR is not marked ready, signed off or merged (`nav::pr_left_alone`). Claude mention tasks run remotely, so they only drag to Closed. If an agent is working on the card (its spinner shows), a dialog asks "Move it to X and stop the agent?" first; Cancel leaves it as it was. A drop on a card in the same column still swaps their order.
- **Busy line** (U19): while the board refetches or the engine polls a provider, the footer shows a spinner and what it is doing ("Syncing 3 PRs from GitHub…", "Refreshing board…"). It appears only after 200 ms, so quick refreshes do not flicker. The engine sends `Event::Activity` with every piece of work in flight.
- **Service lights** (2026-12-20): the status bar's Azure DevOps, GitHub and Claude icons are green, grey or red by health. Hover shows each account's full state and error, wrapped at 560 px so long URLs stay readable. A click opens that service's Settings section (`ado`, `github`, `usage`). `Sidebar::service_lights`. Only connectors that are set up show (2026-12-21): Azure DevOps and GitHub with an account, Kubernetes with an environment that names a cluster, AWS with an environment that has a profile, region or log groups; Claude always shows. The Kubernetes and AWS icons were missing from the app's icon set, so they drew nothing; `every_kit_icon_the_source_names_loads` now checks every kit icon the source names. Tests: `a_light_shows_only_for_a_connector_that_is_set_up`.
- **Refresh all** (2026-12-21): the board toolbar's **Refresh all** button, `F5` on the board (`Space r` in vim style), sends `pr.refresh_all`. Every provider marks its cold PRs and discovery due (`Provider::make_all_due`) and its poller runs a round now, so cold PRs skip the 5 min wait and new review requests show. The quota rule still holds: under the critical quota a round polls hot PRs only. The status bar's busy line shows each round while it runs. Tests: `refresh_all_makes_every_provider_poll_everything_now`, `cold_prs_wait_for_their_interval`.
- **Update branch** (2026-12-21): a branch behind its base no longer makes an Update branch task, because merging the base in can reset approvals. The row's Merge line shows **Update branch** (`u` on the board, `Space u` in vim style) when its own open PR is behind. It sends `row.update_branch`: Rust fetches, merges `origin/<default branch>` into the row's folder (never a rebase or a force) and pushes. A conflict is undone and makes a Resolve conflict task, through the usual merge-conflict rule. Someone else's PR is refused. Tests: `a_branch_behind_makes_no_task_since_the_human_updates_it`, `update_branch_merges_and_pushes_and_a_conflict_makes_a_resolve_task`, `merge_base_merges_origin_and_undoes_a_conflict`.

**Detail pane**

- **Row detail** tabs: Overview (markdown body, links), Tasks, Artifacts, Decisions, PR, Work item, Timeline.
- **Assignee** (U14): the task Overview's "Assignee" button opens a menu: Let pabrica pick, each enabled agent by name only (model and effort are per task, not per agent, so no skill list), and Me (no agent picks it up). Human review, Signoff and Merge offer only Me. It sends `task.assign`.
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
- **Big view (2026-12-21)**: a third mode for the right side. `Ctrl+Shift+M` (leader `Space P`), or the maximise button beside the pin on the detail pane, Ask Claude and Notifications, draws the open detail pane, chat and feed side by side in one modal over the whole window, 24 px in, with the page dimmed. `Esc` in the detail pane, a click on the dimmed margin, or the same key or button goes back to pinned or floating, whichever it was. Saved as `ui.detail.modal`. The web view hides under it. Test: `the_big_view_keeps_the_pin_to_go_back_to_and_is_saved`; checked in the running app with Ask Claude open.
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
- The tab strip shows the app first as a factory icon (tooltip "pabrica"; it cannot be closed), then one tab per page with its title and a close button. `Ctrl+Tab` and `Ctrl+Shift+Tab` step through the app and its tabs, wrapping round; `Ctrl+W` closes the tab on show (not in the terminal, which keeps Ctrl+W). On a web tab, `Alt+Left` and `Alt+Right` are the page's back and forward, `F5` reloads and `Ctrl+O` opens it in your browser; the toolbar buttons show these keys. The sidebar and any navigation show the app; web tabs stay loaded in the background.
- A web tab's toolbar has back, forward, reload, the URL and **Open in browser**. A link that asks for a new window opens a new tab; a link already open switches to its tab.
- The page hides while a dialog or an overlaid right panel shows, because the native view would cover it.
- Right-click a link (detail header button, task Source and answer links, work item links, timeline lines) for **Open here**, **Open in browser** and **Copy link**.
- **Two kinds of tab.** A **permanent** tab (a web page) stays until you close it. A **temp** tab sits at the far right of the strip, apart from the permanent ones, titled in italics; there is only ever one, and it closes as soon as you switch to another tab, the app or a page.
- **Open** on a notification (toast or feed) shows the item in the temp tab. The AWS sign-in terminal (DevOps) is also a temp tab, so each replaces the other.

**Pinned pages**

- `ui.pins` lists web pages that show under **Pinned**, above Recent in the sidebar. Each has a title, a URL and an optional icon URL. With no icon, the site's `/favicon.ico` is used, and a globe shows while it loads or if it fails. Icons come from the engine (`web.icon`), and a pin added from the palette without a title takes the page title from `web.title`, so both follow `network.proxy`.
- A click shows the page in place of the app page, with **no tab**. Going to the board and back does not reload it: each pinned page keeps its own web view once opened.
- Settings > Appearance > **Pinned pages** adds, edits and unpins them.

**Row header and cards (this round)**

- Header lines link out: the ADO item opens its work item, the PR line its PR, the branch line the branch on GitHub. They open in the web view, without opening the row.
- **Approved:** shows who approved on hover, from GitHub's latest review per reviewer (`PrSnapshot.approvers`).
- A card's assignee (or "Unassigned") is a menu button with the same choices as the detail pane's Assignee menu, for open tasks.
- Column headers always read `shown/all`, where all counts closed rows and filtered ones too.
- The detail header's Open and Close are icon buttons with tooltips. Closing a task from the detail pane closes the pane.
- Closing a row keeps its Waiting, Available and In progress tasks where they are; their live sessions stop. Reopening queues in-progress local tasks again.
- A task that runs remotely (`@claude`) can be dragged to Closed.
- A row whose work item is a Task shows its parent on the FBI line (`WorkItemSnapshot.parent`, fetched by the ADO poll in one extra batch), linked to the parent in TFS.
- The sidebar logo puffs smoke while any agent is working.
- The task pane's **Activity** lists each run (agent, model, effort, cost) and each status change with its time, who made it, and how long the task sat in the status it left.
- A PR review row whose PR is already approved closes its not-started PR summary and Code review as superseded. One you move back out of Closed yourself runs anyway.
- "Review again" (my approval reset) closes as superseded once anyone approves, or straight away if the PR is still approved by others.
- The status bar's left end has Azure DevOps, GitHub and Claude icons: green when up, red on a sign-in failure, rate limit or refused usage window, grey when down or not set up. Hover for details.
- **Temp:** rows at the bottom of Agents list short-lived Claude runs (an Ask Claude turn, a clone's set-up prompt) while they run.
- Release builds open no console window; `pabrica api` attaches to the terminal it runs from. Child processes start with no window.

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
    pub queue_paused: bool, // Available, would start, but the queue is paused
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
- **New row from a work item id (2026-12-21):** the new-row box takes a bare TFS id (`1234`, `#1234` or `AB#1234`) as well as a link. It makes a Work item row linked to that id on the first Azure DevOps account in config, and the row takes the work item's title once it loads. With no Azure DevOps account, the row has no link. Tests: `a_work_item_id_alone_reads_in_its_three_forms`, `quick_add_row_reads_kind_prefix_and_urls`, `a_bare_work_item_id_links_the_row_to_the_first_ado_account`.
- **New row starts from the link (2026-12-21):** Link is the first box and has focus. A link or `AB#1234` picks its repo at once (`infer_repo`: the repo whose `.git/config` origin names the same repo, else a repo id equal to its name) and looks up the PR's or work item's title through `search` then `pr.get` / `workitem.get`, filling Title unless you typed your own. If a row was already made from it (the rows `link_hits` lists after the item; search now reads `AB#1234` too), a note says so with **Open it**, or **Reopen it** for a closed row. Tests: `a_link_names_its_repo_on_every_host`, `a_link_picks_the_repo_whose_remote_matches_else_by_id`, `origin_is_read_from_git_config`, `a_row_made_from_the_link_is_a_duplicate_open_ones_first`.

- **PR tab comments (2026-12-21):** each comment is a bordered card with the author in bold, a `bot` tag and the time. A bot comment folds to one line (its first plain words, `bot_summary`); a click opens it for the rest of the session. GitHub emoji shortcodes such as `:white_check_mark:` show as emoji (`emojify`, the common ones only). Work item comments get the same cards. Tests: `shortcodes_become_emoji_and_other_colons_stay`, `a_bot_comment_folds_to_its_first_words`.
- **PR tab review threads (2026-12-21):** a count line ("3 open, 5 resolved"), then open threads grouped under their file in path and line order, with threads on no file last under "General" (`thread_groups`). Each card heads with its line. Resolved threads fold behind a "Show N resolved threads" button. Test: `threads_group_by_file_in_line_order_and_resolved_ones_fold`.
S11, 2026-12-16. Built in `pabrica-ui/src/board/**` and `pabrica-ui/src/detail/**`, verified against `FakeEngine` with screenshots.

**Done**

- **Board**: lanes in rank order, three columns (Waiting, In progress, Closed; blocked cards are red and first in In progress), cells and cards. Row header has kind, phase stepper, PR chip (state and checks), work item chip, open row dependencies, hold toggle and agent badges. Cards show kind, assignee badge ("Me", "D"), a spinner while a session runs, the context bar, open task dependencies and the block reason. Closed collapses to a count per row; click or `x` expands it.
- **Filters**: toolbar chips for assigned to me, blocked on me, has PR, draft PR, has session and reviewing (keys `1` to `6`, `0` clears), Claude answered (key `7`), plus a text filter. Filtering runs in the engine through `board.get`.
- **Detail pane keys** (context `Detail`, never in a text box, terminal or the Files viewer): `o`, `Shift+O`, `r`, `[` `]`, `Ctrl+T`, `y`, `Shift+N`, `Shift+R`, `c` close the task, `s` start my task, `t` try a failed task again, `Shift+T` start it over on a fresh session, `Esc` close the pane. They are `detail::*` actions in `keymap.rs`, so each can be remapped apart from the board's.
- **A failed agent (2026-12-21):** a red "Agent failed" card has a **Try again** button (`task.retry`, same session). The detail pane offers **Try again** (`t`), **Start over** (`Shift+T`) and Close task; the reply box under them is the note that goes with either.
- **Clicking a chip (R25, 2026-12-21):** clicking **Hold** or **YOLO** on a row header toggles it and does not open the row in the side panel.
- **Keys** (context `Board`): arrows or `hjkl` move, `Enter` opens, `Esc` closes the pane, `n` new row, `t` new task, `c` close, `Shift+C` reopen, `s` start my task, `a` reassign (cycles the roster), `Shift+H` hold, `Shift+S` split, `Alt+Up/Down` (or `Alt+K/J`) move the row, `Alt+Shift+Up/Down` reorder a task in its row, `o` open in browser (in an app tab for a code host when the web view is on), `Shift+O` open in an app tab whatever the link (also a globe button beside Open in browser), `r` refresh the PR, `[` `]` switch detail tabs, `Shift+R` reply, `y` allow, `Shift+N` deny.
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

- **Layout with chat open (done):** the board keeps at least 480 px. A pinned detail pane narrows from its set width to 320 px first. A side panel (chat or notifications) docks only while the board and a detail pane still fit at their minimum widths; otherwise it overlays the detail pane from the right. The window cannot shrink below 1100 x 600. An overlaid panel or floating detail pane `.occlude()`s the page under it, so a click on it never reaches the page: before, the DevOps page and the board took focus back from the Ask Claude box on the same click (later.md item 1, 2026-12-21).

- **Engine side of "Not yet" (S8):** handle `task.snooze`: keep the task out of the queue, toasts and the "blocked on me" count until `until`, then bring it back.
- The Terminal tab waits for S7; "Take over in terminal" is disabled.
- **Timeline history (2026-12-17):** `row.get` carries `RowDetail::history`, every task status change with from, to, time and who (agent id, `me`, `pabrica`, or the Claude answer's author). The Timeline tab shows each one instead of the current status. Tests: `row_get_carries_each_task_status_change_and_who_made_it`, `status_changes_show_from_to_and_who`.

- **U7 and U8 (2026-12-17):** pin icons from `gpui_kit_assets::icon_assets!` in `pabrica-ui/src/assets.rs` (ISC licence in `crates/pabrica-ui/LICENSE-LUCIDE`). Text size in `pabrica-ui/src/zoom.rs`; `panel::text_scale` grows the sidebar and `COL_MINS` are applied as rems. Right side: `shell::RightPanel` and `Workspace::close_right_except`; the board emits `board::DetailOpened`. Web view in `pabrica-ui/src/webview.rs` (`LinkPolicy`, `open`, `link_menu`, `link`) and `webview/window.rs`. Markdown body links open through the same rule on click but have no right-click menu: the kit's markdown view has no hook for one. Tests: `pin_button_offers_the_opposite_of_the_current_mode`, `steps_stay_in_range_and_reset_to_the_default`, `opening_a_right_panel_closes_the_other_two`, `code_links_are_known_hosts_and_configured_accounts`, `other_links_get_browser_and_copy_only`. Screenshots: 16 and 24 px board, 24 px with detail, chat replacing detail and back, a GitHub page in the web view.
- **YOLO rows (U9, 2026-12-17):** `board/view.rs` draws the YOLO chip (`yolo_chip`) and the form button; `BoardView::toggle_yolo` sends `row.update {yolo}`. The detail pane's row header draws the same chip (`detail/views.rs::header`) and `DetailPane::toggle_yolo` sends the same patch (`yolo_toggle`, test `the_row_pane_yolo_chip_flips_feature_and_bug_rows_only`). `detail/signoff.rs` holds the Signoff view: it loads `decision.list` and the row's task titles, sorts by `Decision::signoff_key` (test `the_signoff_lists_my_decisions_high_first_then_oldest_first`), and sends `decision.review`. Approve all reuses the Human review approve (close, then `pr.mark_ready`). Demo: simulated agents on a YOLO row record decisions and get a question auto-answered; the Demo controls scenario "YOLO feature to signoff" runs a new YOLO row to its Signoff (tests `simulated_agents_on_a_yolo_row_decide_for_me_until_the_signoff`, `the_yolo_scenario_makes_a_yolo_feature_with_simulated_agents_running`).
- **Web tabs, temporary tabs, sidebar rail, Recent keys (U10 to U12, 2026-12-17):** `pabrica-ui/src/webview/pane.rs` holds `WebPane` (toolbar plus the native view, `set_shown`, `NewTab`). `shell.rs` keeps `Workspace::tabs` and `active_tab`, draws `tab_strip`, hides the native view while `covered`, and opens notifications in a temporary tab with `Workspace::open_preview` (a `DetailPane` with `fill`). `webview::set_host` lets any view reach the shell's `open_web`. The sidebar's `collapse_button` and `panel::set_sidebar_collapsed`; `keymap::open_recent` and `recent_index`. The palette's rows keep clear of the list's scrollbar. Tests: `closing_a_web_tab_picks_the_next_like_a_browser`, `layout_round_trips_through_config`.
- **Web tab icon (2026-12-20):** each web tab shows the site's favicon before its title, or a globe until one loads or when the site has none. Every page gets `webview::ICON_SCRIPT` as a wry init script; it posts the page's `<link rel="icon">` URLs through `window.ipc` once the head is in (`PageMessage::Icons`). `pick_icon` takes the first `http(s)` one, else `/favicon.ico` on the site, and `fetch_icon` asks the engine for it with `web.icon` (PNG and ICO as PNG, SVG as is; no sign-in, through `network.proxy`; review A8). `WebPane::icon` holds it. Tests: `a_page_icon_is_its_link_or_the_site_favicon`, `page_messages_parse_and_junk_is_ignored`, `titles_and_icons_come_back_ready_to_use` (integrations `web.rs`).
- **Vim-style keys in the web view (2026-12-20):** every page gets `webview::keys::script` as a wry init script, top frame only. Keys: `f` link hints (type the letters to click), `j`/`k` scroll, `gg`/`G` top and bottom, `H`/`L` back and forward, `/` a find box (Enter finds next, Shift+Enter back, Esc closes), `yy` copy the URL and `x` close the tab (both through `window.ipc`, as `PageMessage::Copy` and `Close`; the shell's `CloseTab` handler closes it). Keys never fire in text boxes, with Ctrl, Alt or Meta held, or on Esc, which the page keeps; Esc only cancels hints. Turn them off in `ui.web_keys` (`pabrica_config::WebKeysConfig`): `enabled`, `off_sites` (a site and its subdomains), `off_keys` (everywhere) and `site_off_keys` (per site). The toolbar's "Keys on/off" button toggles the current site, and open pages pick up a change at once. Reuse check: Vimium (MIT) and Vimium C (Apache-2.0) are multi-file extensions built on `chrome.*` APIs and cannot run as a page script, so the script is our own on Vimium's key set. Tests: `keys_turn_off_globally_per_site_and_per_key`, `the_script_gets_a_list_per_configured_site`, `a_site_toggles_on_and_off`, `web_keys_come_from_config`.
- **Available column, manual assignment and board follow-ups (U13 to U20, 2026-12-17):** `rules::is_available` decides Available for the board (`BoardSource::task_view`) and the scheduler (`scheduler::is_ready` adds "not mine"); snoozes moved into `SchedInput::snoozed`. `BoardCounts::available` counts it. `nav::Column` has four status columns; `COL_MINS` are now 180 for Work and 110 for each status column (740 px before, 620 px now), so all five still fit with both panels pinned. `task.assign` and `task.move` are engine commands; agents may not call either. `TaskView::worker` feeds the card name and `RowView::agents`. `TaskDetail` carries `deps` and `roster`. `theme::kind_slot` / `kind_color` map row kinds. The poller's `spawn_reporting` says when a round starts, and the engine publishes `Event::Activity`. Tests: `available_means_waiting_with_nothing_holding_it_back`, `available_holds_what_the_engine_says_an_agent_can_start_now`, `blocked_then_answered_tasks_sit_first_in_in_progress`, `a_drop_moves_to_the_column_status`, `clicking_what_the_pane_shows_closes_it`, `the_busy_line_waits_200_ms_then_names_the_work`, `avatars_past_four_fold_into_a_count`, `the_assignee_menu_offers_pabrica_then_each_agent_and_approvals_only_to_me`, `waits_on_lists_each_open_task_with_its_status`, `every_row_kind_has_its_own_readable_colour_apart_from_red_and_green`, `task_assign_is_kept_by_the_orchestrator_and_checked`, `task_move_drags_a_task_to_a_column_as_me`, `a_poll_round_is_labelled_by_what_it_syncs`.
- **Prompt rows (2026-12-17):** `RowKind::Prompt` rows come from Ask Claude's "Create + new row". The chip reads "Prompt" in the muted text colour (`theme::KindSlot::Muted`). `BoardView::reveal(id)` selects and scrolls to a row made outside the board; the shell calls it on `ChatPanelEvent::RowCreated`. The stepper follows all of a Prompt row's tasks, not only its pipeline's one planning task (`rules::derive_phase`). The sample board has one (`row_prompt`).
- **Chip counts (2026-12-18):** each quick filter chip shows, in brackets after its label, how many rows it would show on its own, with the search and kinds still applied and the other chips ignored: "Has PR (3)". The shortcut number stays in its key badge. The board fetches a second snapshot with the chips cleared to count them (`nav::without_chips`, `nav::chip_counts`). Test: `each_chip_counts_the_rows_it_alone_would_show`.
- **Counts in column headers (2026-12-18):** the counts line above the board is gone. Each column header carries its count instead: Work counts rows, In progress includes Blocked and Answered. While a filter hides some, a header reads shown/total, such as "Waiting 1/3". The total comes from the unfiltered board the view fetches alongside the filtered one, which also feeds the chip counts. Test: `column_headers_count_their_tasks_and_show_the_total_while_filtered`.
- **New-row dialog (2026-12-18):** `n` (or New row) opens a dialog instead of the thin bar: Kind, Title, Details, Link (a PR or work item URL), Repo, Start, YOLO and Hold. Enter in the title or Add row creates it; Esc or Cancel closes it. Start shows only for feature and bug rows: "Auto: from the PR" (the default) or "At <step>" for work already under way. The repo starts on `app.default_repo`, else the first repo. A title is optional when there is a link. `board/new_row.rs`. Tests: `the_form_builds_a_row_and_needs_a_title_or_a_link`, `only_rows_with_a_pipeline_offer_a_start_step`, `new_rows_start_on_the_default_repo_or_the_first`.
- **Most-used repos first (2026-12-18):** the new-row dialog lists repos by use, not config order. `rules::repo_ranking` scores each repo by the rows that use it, each row's weight halving every 30 days, so a repo used often outranks one used once today. The board fetches it with `app.repo_ranking` on load and after each new row; `nav::rank_repos` puts unused repos after, in config order. The default repo is still the one picked first. Tests: `repos_rank_by_use_with_old_rows_fading`, `the_new_row_repo_list_puts_the_most_used_first`.
- **Title from the link (2026-12-18):** a row made with a blank title (or a URL as its title) takes its PR's title once the PR is fetched, else its work item's. A work item title that landed first gives way to the PR's. A title you typed is never replaced, and closed rows are left alone. `rules::inferred_title`, applied by `State::infer_titles` on row create and on each PR or work item fetch. Tests: `a_row_from_a_link_takes_the_pr_title_then_the_work_item_title`, `a_row_made_from_a_pr_link_takes_the_pr_title`.
- **Detail tabs wrap (2026-12-18):** the row detail tab bar wraps onto a second line when the pane is too narrow, so Terminal is never cut off.
- **Edit a row's title (2026-12-18):** clicking the title in the row detail header turns it into a text box. Enter saves it through `row.update`; leaving the box cancels; an empty or unchanged title is not sent.
- **Close a row (2026-12-18):** the row detail header has **Close row** for open rows, and on the board `d d` (or `Space w d`) closes the selected row. Both ask first through `detail::confirm_close_row`, which names any agent the close would stop, then send `row.close`. Closed rows go to the graveyard.
- **Graveyard layout (2026-12-18):** the wrapper that holds the "Graveyard (N)" line and the first closed row is full width, so that row's columns line up with the rest.
- **Notification feed layout (2026-12-18):** a long title wraps instead of pushing **Snooze 1h** off the panel.
- **Board keys after a panel closes (2026-12-18):** closing the detail pane, the notifications feed, chat or a preview, and `Esc`, used to hand focus to the app frame, so board keys stopped until the next click. `Workspace::focus_page` now focuses the page on show (board, todo or history; the frame only while a web tab or preview shows), and the app starts with the page focused. `Alt` shortcuts were never affected: they bind on the frame.
- **Agents in the sidebar (2026-12-18):** the Agents list shows every enabled agent (`agent.list`, so each clone agent such as `ccw-3`), in roster order: the task it works on, or a muted `zzz` when no Claude Code runs for it. Anyone else working (the Claude app) follows. Recent items show their whole title on hover. Test: `every_agent_gets_a_line_and_idle_ones_have_no_task`.
- **PR summary into the review task (2026-12-18):** when a PR summary task finishes, its summary becomes the body of the row's open Code review, Human review or Signoff task, unless that body has text already (`State::fill_human_review`). Test: `a_finished_pr_summary_fills_the_code_review_task`.
- **Row header lines (2026-12-18):** under the title, the header shows labelled lines with plain values, not boxes: `ADO FBI:` (the row's work item when it is not a Task; the label follows its type, so a bug shows `ADO Bug:`), `ADO Task:` (the work item when it is a Task, else blank), the GitHub icon with `#<n> <PR title>` (grey while a draft, green when open for review, blank with no PR), and `branch: <repo>:<branch>` (`nav::branch_line`). The work item and PR lines open their tabs. Every other tag follows on its own line: the row kind, the PR state and checks, the work item state, needs, hold and YOLO. A Task's parent FBI is not fetched yet, so that line stays blank for a Task. Test: `work_item_types_shorten_to_initials`.
- **Footer hint in vim style (2026-12-18):** the board footer names leader keys in vim style: "hjkl move · Enter open · n row · t task · c close · dd close row · Space w k/j rank · Space w t shell · Space menu". The board leader menu gained `k`/`j` (move the row up or down) and `t` (shell in the row's folder). The default style keeps the Alt and Ctrl hint.
- **Row header order (2026-12-18):** the GitHub line comes first, then `Approved:` (green yes, grey no, red waiting or changes requested; open PRs only) and `Merge:` (red ci fail, green mergeable, amber blocked; or merged/closed). Then the ADO item, ADO task and branch. Labels sit in one fixed-width column so values line up, and the GitHub label reads icon then colon. The old PR status chip is gone. A PR line is green when open and not a draft, whatever its review state.
- **Full header text:** hovering a cut-off line shows it whole; `Shift+K` on the board shows every line of the selected row in a dialog (it no longer moves panes while the board has focus).
- **Keyboard cursor:** the selected row or card has a blue ring and tint.
- **Drag preview:** a dragged card or row shows as a card (title, kind, colour bar), held where it was grabbed.
- **Closing a row's last task** with `c` asks first when the engine would close the row with it (`nav::closing_ends_row` reuses `rules::row_should_close`).
- **Row agent:** the row header's `Agent:` menu sets `Row.agent`. The scheduler gives the row's tasks to that agent unless a task names its own assignee; "Any free agent" clears it.
- **Sidebar divider and scrollbars (2026-12-19):** drag the line above **Agents** to give Agents more or less height; double-click it to fit its content again. The height saves to `ui.sidebar.agents_height`, at least 150 px and never leaving Recent under 160 px (`panel::agents_height`). With a height set, the agent list scrolls inside it. Recent and the agent list use `hover_scroll`: a thin scrollbar in its own 8 px gutter, shown only while the pointer is over the list, so it never covers a row. Test: `the_agents_divider_keeps_both_sections_usable`.
- **Files tab (2026-12-19):** the row detail has a **Files** tab: a file tree over the row's folder on the left (folders first; `.git`, `target`, `node_modules`, `bin`, `obj`, `.vs` and `dist` left out), the picked file on the right, read-only, with tree-sitter highlighting for TypeScript, TSX, JavaScript, C#, C++, YAML, Rust, JSON and Markdown (plain text otherwise). Files over 2 MB and binary files show a note instead. The folder comes from the new `row.folder` call, which readies the row's worktree or clone as the row shell does. The editor uses the kit's dark or light syntax colours to match the theme. `detail/files.rs`. Tests: `the_tree_lists_folders_first_skips_build_output_and_opens_on_request`, `languages_follow_the_extension`, `row_folder_readies_the_workspace_and_names_it`.
- **Files tab code navigation (2026-12-20):** opening a TypeScript or JavaScript file starts `typescript-language-server --stdio` in the row's folder, once per tab. It is looked up on PATH; when it is missing the tab says to run `npm i -g typescript-language-server typescript` (pabrica never installs it). F12 or Ctrl+click goes to the definition, opening another file when it is there. Shift+F12 lists the references under the editor; a click opens one. Hovering a name shows its type. The server stops when the row detail closes or after 15 minutes unused. Untrusted rows (PR review rows, and rows on someone else's PR) never start one, because a language server can run code from the repo; the tab says so. `row.folder` now replies `untrusted` too. gpui-component's own LSP hooks draw the hover and do the jump (E1); the client is `detail/lsp.rs` (E2). Tests: `the_client_frames_requests_and_routes_each_reply_to_its_caller`, `a_null_definition_is_empty_and_a_dead_server_fails_waiting_requests`, `paths_round_trip_through_file_uris`, `the_server_is_found_on_path_with_its_extension`, `someone_elses_code_never_gets_a_language_server`, `reference_hits_carry_their_line`.
- **Files tab editing (2026-12-20):** on a trusted row the open file can be edited. Ctrl+S saves it, keeping its line endings. The bar above the file shows its path with a dot while edits are unsaved, and each edit goes to the language server as you type. Opening another file with unsaved edits asks: Save, Don't save, or Cancel. Closing the row detail keeps unsaved edits as a draft in memory, so reopening the file brings them back until pabrica quits (E6). Untrusted rows stay read only, and their save refuses. Tests: `only_trusted_rows_save`.
- **Files tab vim keys (2026-12-20):** with `ui.editor.vim: true` the Files tab editor starts in normal mode, shown at the right of the bar above the file. Normal mode: `h j k l`, `w b`, `0 $`, `gg G`, `i a o` into insert mode, `x`, `dd`, `yy`, `p`, `u` and `:w` (saves, like Ctrl+S). Esc goes back to normal mode. Keys with Ctrl or Alt, and named keys such as F12 and the arrows, still reach the editor. The keys are caught ahead of the editor's own bindings while it has focus (E7). On an untrusted row the motions work and the edits do nothing. `detail/vim.rs`. Tests: `motions_move_within_lines_and_across_them`, `crlf_lines_end_before_the_carriage_return`, `x_dd_yy_and_p_edit_and_u_undoes`, `insert_modes_let_typing_through_and_escape_returns`, `colon_w_saves_and_normal_mode_swallows_typing`.
- **Files tab off the UI thread (2026-12-20, review A1):** the tree is read on the background executor and kept, not read on every frame. It is read again when the folder is ready, when a folder opens or closes, when a file opens, and once a minute so new files show. Opening and saving a file also run on the background executor; the tab says "Opening…" meanwhile. Edits typed while a save runs stay marked unsaved.
- **Files tab with no folder (2026-12-21):** a row with no repo shows "This row has no repo yet, so it has no files. Give it a repo to see them here." instead of an OS error; a repo missing from config, or whose folder is gone, says that too (`row.folder` answers `not_found`). Tests: `a_row_with_no_repo_says_so_instead_of_an_os_error`.
- **Scrollbars everywhere (2026-12-19):** the detail pane, Settings, the notification feed and the todo preview use `HoverScroll` too (it keeps its own scroll handle with `use_keyed_state`): a thin bar in its own gutter, shown only while the pointer is over the area. The kit's own lists (search palette, menus) switch from always-on to `ScrollbarMode::Hover`: shown while scrolling or when the pointer is on the bar.
- **Work item pane in the TFS layout (2026-12-20):** the work item pane lays out its fields like the TFS work item form.
  - **Header:** a bar in the type's TFS colour (Bug red, Task yellow, User Story blue, Feature purple, Epic orange; `remote::type_color`), the type and id, the title, then the state with Assigned to, Reason, Area and Iteration.
  - **Main column:** Description, Repro Steps, System Info and Acceptance Criteria, each from its HTML.
  - **Side column:** Details (priority, severity, effort, remaining work, tags, Found In, Fixed In, Integrated In), Development (PRs, branches, commits, builds), Related Work (other work items) and Links (the rest; `remote::link_group`). On a pane under about 520 px it wraps below the main column.
  - **Discussion:** the comments, at the bottom.
  - A field the item does not have is left out, not shown empty. The Refresh button and the header's Open and Close stay.
  - Tests: `links_sort_into_the_tfs_form_boxes`, `work_item_types_get_their_tfs_colour`.
- **Idle agent zzz not clipped (2026-12-20):** the three "z" marks sit lower and smaller (`sidebar::ZZZ`), and the agent list keeps 4 px free at its top (`AGENTS_TOP_ROOM`), so the top "z" of the first agent is no longer cut off. Test: `the_idle_zzz_fits_in_the_room_above_the_list`.
- **Thin working ring (2026-12-20):** a working agent's ring is a 20 px hairline arc (`sidebar::THIN_RING`, stroke 1.2), centred on the 14 px icon box, and the icon is centred in its box. Test: `the_working_ring_is_thin_and_shares_the_icon_centre`.
- **Agents menu stays open (2026-12-20):** the sliders button on the Agents header opens a popover of tick boxes, not a menu, so it stays open while you tick several (gpui-component 1.0.0 `PopupMenu` always closes after a click). Each box reads the sidebar state on every draw, and a tick updates that state at once before the config patch lands, so ticks show live. Esc or a click outside closes it. `sidebar::token_menu`, `token_ticks`. Test: `the_agents_menu_ticks_follow_the_state_it_reads`.
- **Fold sidebar sections (2026-12-20):** click the Pinned, Recent or Agents title to fold that section to its title; a chevron shows which way. The other sections take the room (a folded Agents drops its set height and divider). Folded items leave the keyboard list too; `Alt+1` to `Alt+9` still open recent items. The set saves to `ui.sidebar.collapsed_sections` (`pinned`, `recent`, `agents`). `sidebar::Fold`, `fold_patch`, `folded_sections`. Test: `folding_a_section_saves_the_set_and_reads_back`.
- **Reorder pins by drag (2026-12-20):** drag a pinned page up or down in the sidebar and drop it on another pin's place; a line shows where it lands (above when moving up, below when moving down). The new order saves to `ui.pins`. `sidebar::move_pin`, `moved`. Test: `dragging_a_pin_moves_it_to_the_place_it_is_dropped_on`.
- **Filter by row kind from the sidebar (2026-12-20):** while the Board page is open, Board in the sidebar shows a submenu: All, then one entry per row kind (Features, Bugs, PR reviews, Work items, Personal, Prompts, and any kind added later). Picking one sets the filter's `kinds` to that kind; All clears it. It combines with the text filter and the chips, saves with the filter, and `0` clears it with the rest. The sidebar ticks whatever kind the board shows. `BoardView::set_kind`, `nav::single_kind`, `sidebar::kind_entries`. Tests: `a_row_kind_narrows_the_board_and_combines_with_the_other_filters`, `the_board_submenu_lists_all_then_every_row_kind`.
- **Column totals and the graveyard (2026-12-20):** the second number in a column heading counts only what the board can show with no filter on. While the graveyard is hidden, closed rows and their tasks are left out of it. `nav::totals_filter`. Test: `column_totals_leave_out_the_hidden_graveyard`.
- **Slower, smoother card slide (2026-12-20):** a card that changes column slides for 650 ms (was 250 ms) on an ease-in-out cubic curve (was a fast ease-out), so you can follow it to its new column. `board::SLIDE`, `nav::ease_in_out_cubic`. Test: `a_card_slides_slowly_and_eases_in_and_out`.
- **Incident rows (2026-12-20):** `RowKind::Incident` rows come only from PagerDuty (`docs/specs/integrations-pagerduty.md`), so the new-row form leaves the kind out. The chip and edge use the bright red (`theme::KindSlot::BrightRed`, ANSI 9), which tests keep apart from the Blocked red. The row Overview shows **Acknowledge** and **Resolve** (`detail/incident.rs`).
- **Narrow columns and personal rows (2026-12-20):** a column header's count drops under its label when the column is narrow, and a card's assignee drops under its id, so nothing clips mid-word. A personal row with no PR or work item leaves out the blank GitHub, ADO and branch lines. Opening a row or task from the API, search or history selects it on the board, and the top bar shows its title once it loads.
