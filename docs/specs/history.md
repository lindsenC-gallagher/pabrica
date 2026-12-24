# History and the sidebar

## What it does

History remembers what you opened, so you can go back and forth between a board task, a PR and an ADO work item without hunting for them. It feeds two places: the "Recent" list in the left sidebar and the full History page.

This spec also covers the sidebar, because recent items live there.

## Behaviour the user sees

**Sidebar** (modelled on the cc-workspaces sidebar)

- **Pages** at the top: Board, Todo, History, Settings. Each has a shortcut: `Alt+B`, `Alt+T`, `Alt+H` and `Alt+S` (not inside the terminal, where Alt+letter goes to the shell).
- **Badges**: Board shows the count of tasks blocked on you, in red. Todo shows overdue plus due today.
- **Recent** below the pages: the last 15 distinct things you opened, newest first. Each line has an icon for its kind (row, task, PR, work item, todo), a short title and, for PRs and work items, a state dot. A task's title has its row's after it ("Human review · Door schedule editor"), here and in search. Test: `search_and_recent_name_the_row_of_each_task`.
- **Pinned** above Recent: right-click a recent item, or press `p`, to pin it. Pinned items stay until unpinned.
- **Footer**: queue state (running or paused, with a toggle), agents busy out of the limit ("2 / 3"), the "Ask Claude" button and the search button.
- **Collapse** the sidebar to icons with `Ctrl+B`.
- **Keyboard**: `Ctrl+0` focuses the sidebar. Arrow keys move, `Enter` opens.

**Back and forward**

- `Alt+Left` and `Alt+Right` move through what you opened in this run, like a browser.
- `Ctrl+Tab` switches to the previous item, and holding `Ctrl` while pressing `Tab` walks further back.

**Every button shows a key (both styles, 2026-12-23)**

A button with words shows its key on itself. An icon shows it in the tooltip. In a list of cards, only the picked one shows it. The test `every_button_shows_a_key` opens every page, pane and dialog. It fails on a button with no key, and on a key that nothing answers. It prints the few buttons left out, each with its reason.

| Where | Keys |
|---|---|
| Notices, anywhere | `Ctrl+Alt+H` hide the newest, `Ctrl+Alt+Enter` open what it is about, `Ctrl+Alt+S` snooze it, `Ctrl+Alt+B` restore a backup, which asks first |
| Sidebar | `Ctrl+Alt+T` what agents do on their own |
| PRs page | `Alt+Home` back to the inbox |
| Board | `E` try a failed task again, `Alt+E` resume the queue a card waits for |
| New row | `Alt+1` to `Alt+6` pick the kind, `Alt+O` open the row that exists, `Ctrl+Enter` create |
| Detail pane | `Shift+X` close the row, `Shift+A` pick the agent, `Ctrl+Shift+T` take over or hand back, `Ctrl+Shift+H` hand back a session with no terminal open, `Shift+Esc` drop what you type, `m n` drop the note that waits for the agent |
| Detail pane, a task | `M Z` snooze a merge, `M O` what it waits on, `M A` accept the first decision |
| Detail pane, a PR | `M D` check the description, `M W` check the work item, `M S` summarise, `M R` review, `M P` summary page, `M T` resolved threads, `M L` translations, `M X` tick a finding, `M C` draft a comment for each ticked finding, `M Y` draft a reply |
| My waiting reply | `A` post, `E` edit, `B` throw away |
| Chat | `1` to `9` ask a suggestion, `Alt+Y` / `Alt+N` allow or deny a call, `Alt+A` post a draft, `W` plain words, `B` reject it, `Y` copy, `C` context |
| History | `Y` copy the link |
| Todo | `Y` copy the title |
| Timesheet | `Shift+O` Outlook, `P` OnePlan, `N` start a rules file |

**What a key never does (2026-12-23)**

- **A key that works everywhere** never allows, approves, posts, merges, closes or deletes, as it may be meant for what you type in. `Ctrl+Alt+Enter` opens the item of the newest toast, and leaves Allow, Merge and Approve plan to a click. It ignores a press in the first second after a toast comes.
- **A key that decides** (allow, deny, approve, accept, reject, post, discard, send back) acts only on the exact item on screen, by its id. When that is not in view, the first press goes there and does nothing else. When it changed since it was drawn, the press only shows the new one. A command to allow must have been on screen for a second. The card with the command, Allow and Deny is on Overview, where a task opens, and on Session. In the detail pane every such key goes through `DetailPane::seen` (`detail/drawn.rs`).
- **`A` on a Signoff** with one decision shows it first. With more it asks, and says how many you have not seen.
- **`Ctrl+Shift+T`** closes or hands back only on the Terminal tab, also while you type in the terminal. On other tabs it opens the terminal, as the button there says. Handing back asks first when you typed text that you did not send, or when Claude wrote something in the last second.
- **A key that would lose something asks first:** `Ctrl+Shift+T` before it closes a plain shell, `Ctrl+E` and `Esc` before they drop dashboard edits, `Ctrl+Alt+B` before it restores a backup. The answer needs Alt.
- Tests: `keyboard_tests/safe_keys.rs`, `keyboard_tests/unseen.rs` and `no_key_sends_text_that_is_on_another_tab`.

DevOps and Logs have their own tables in [devops.md](devops.md) and [logs.md](logs.md).

**Keys of a question (both styles, 2026-12-23)**

A question can open while you type, so no answer that changes anything has a plain key or Enter.

- **`Esc`** is the only plain key. It is for the harmless answer: Cancel, Keep or Later.
- **`Alt` and a letter** is for every other answer, shown on its button: `Alt+Q` quits without saving, `Alt+Y` allows or merges, `Alt+D` deletes.
- **Import and Export config** are forms, so their harmless keys, such as `f` to choose the file, are plain. `Alt+I` imports and `Alt+E` exports.
- **Enter** does nothing.
- **A held key** does nothing, so the next question needs its own press.
- **The app's own `Alt` keys** are off while a question is open, so `Alt+D` cannot open DevOps.

`ask.rs` builds every question, and `Answer` takes only these two kinds of key. Tests: `no_question_has_a_plain_key_or_enter_for_a_risky_answer`, `a_question_takes_only_alt_and_a_letter_or_esc`, `a_held_key_answers_nothing_and_the_next_question_needs_its_own_press`.

**Vim keyboard style** (`app.keymap_style: vim`, or Settings, Keyboard)

Vim style keeps every default key and adds these. None of them fire in a text box or the terminal, so typing never loses a key.

| Key | Does |
|---|---|
| `Shift+H` / `Shift+L` | Previous / next app tab (the browser-style tab strip). `[` and `]` still switch the tabs inside a pane. |
| `Space x` | Close the app tab, as NvChad closes a buffer. `Ctrl+W` does the same in either style. Test: `space_x_closes_the_app_tab`. |
| `Ctrl+H` / `Ctrl+L` | Focus the pane to the left / right. Panes run sidebar, page, then the open right-side panel (detail, chat or notifications). Stops at the ends. |
| `Ctrl+J` / `Ctrl+K` | Focus the next / previous pane, wrapping round. |
| `}` / `{` | Next section in the pane with the keys, or back to the start of this one (K8): detail pane headings, Settings groups, Todo groups, History days and the `?` sheet. Panes without sections ignore them; text boxes and the terminal keep them. `]` / `[` stay on tabs. |
| `Ctrl+F` / `Ctrl+B` | Forward / back, like `Alt+Right` and `Alt+Left` (which vim style unbinds). In a web tab or on the PRs page they scroll the page a screen down or up instead (2026-12-22); `Space ]` and `Space [` are the page's forward and back, and the web toolbar's tooltips name those. The terminal and text boxes keep both; the DevOps page keeps `Ctrl+F` for its filter, and Logs keeps both for find and bookmark. Text panes page with them. |
| `Ctrl+D` / `Ctrl+U` | In a web tab or on the PRs page, the same as `d` and `u` (2026-12-24). |
| `d` / `u` | In a web tab or on the PRs page, half a screen down or up. Not on the board, where `d d` closes a row and `u` updates the branch; the detail pane and `?` sheet keep their own `d` and `u`. Test: `web_tabs_scroll_by_ctrl_keys_in_vim_style`. |
| `Ctrl+Q` | Quit, as in the default style (also `Space Q`). |
| `?` | Every key: the app's, vim's, the leader's, and each page's (Board, Todo, History, DevOps, Ask Claude, Terminal, Files, Search, the diagram lightbox and a web page). `j`/`k` and `Ctrl+D`/`Ctrl+U` scroll it, `g g` and `G` go to the ends, `}` and `{` bring the next or previous row of columns to the top, `Esc` closes it. The page lists are read from the bindings in force (`key_sheet::page_lines`), so they never drift from the code. Test: `the_key_sheet_lists_every_page_and_scrolls_by_key`. |
| `Space` in a popover or menu | Works the control or item with the keys, so the leader does not open there. Loading the config keeps the Enter and Space rules of the library. Tests: `space_ticks_a_box_in_a_popover_and_leaves_it_open_once_the_config_is_loaded`, `space_hides_the_column_at_the_cursor_once_the_config_is_loaded`, `loading_the_config_keeps_every_key_the_library_turned_off`. |
| `Space` | Leader: a which-key menu in the bottom-right corner. Press a listed key to run it. `+` entries open a group. `Backspace` goes back a level. `Esc` or any other key closes it. It lists only what fits the page on show: `N` (new row) on the board only, and `m` only on a page or panel with its own menu. Inside a group a label drops the group name ("mentions", not "Notifications: mentions"). Tests: `board_keys_show_and_work_only_on_the_board`, `a_group_s_entries_do_not_repeat_its_name`. |

- **Leader menu size (2026-12-23)**: the menu takes as many columns as it needs to show its title and every entry in the window, and scrolls when even that is too little (`leader::columns`). Test: `the_leader_menu_shows_its_title_and_every_entry`.
- **Leader menu (2026-12-24, as which-key in LazyVim)**: one narrow column of key, arrow and label, with where you are at the top (Space » +windows). Groups come first and are written `+name`. It takes more columns only when the window is too low for one. It is built from `leader::ROOT` and the shortcut table, so labels match.
  - `m` is the group of the screen you are on: the focused panel (Notifications, Detail, Ask Claude), else the page. It was `w` until 2026-12-24.
  - `w` is `+windows`, the same everywhere (`leader::WINDOWS`): `h` `l` `w` panes, `q` (or `d`) close the side panel, `p` pin it, `m` big view, `>` `<` wider and narrower, `e` sidebar, `v` PR pane, `]` `[` tabs, `L` `H` move the tab, `x` close the tab. The direct keys, such as `Ctrl+Tab`, work too.
  - `Space P`, `v`, `x` and `0` still work, but only `+windows` lists them.
  - The other groups: `f` +filter by, `n` +notifications, `R` +recent (`r` is REST since 2026-12-24), `z` +zoom.
  - Tests: `space_w_is_windows_on_every_page_and_backspace_goes_back`, `a_short_menu_is_one_column_and_a_long_one_takes_more`.
- **Space works in a web page (2026-12-24)**: with the keys in a web tab, a pinned page or PRs, `Space` opens the menu, unless you type in the page or a checkbox has the focus. The page is still there: on Windows the menu shows through a hole in it. `Esc`, or a command that opens nothing, gives the keys back to the page. The keys button turns `space` off for a site. Vim style only.
- **In and out of a web page (2026-12-24)**: `Ctrl+L` or `Space w l` goes into the page and gives it the keys, as `i` does. `Ctrl+H` or `Space w h` in the page goes to the sidebar. `Ctrl+\` `Ctrl+N` still works. Test: `space_in_a_web_page_opens_the_menu_beside_the_page_and_the_keys_go_back`.
- **A collapsed sidebar opens only while you use it (2026-12-24)**: `Ctrl+J` or `Ctrl+H` to a collapsed sidebar opens it. It collapses again when the keys leave it. Opened with `Space e` or `Ctrl+B`, it is still open then. Test: `a_collapsed_sidebar_opens_while_it_has_the_keys_and_collapses_after`.
- **One key for any side panel (2026-12-24)**: `Space w q` (`Ctrl+Shift+W` in both styles) closes the panel that is open: notifications, Ask Claude, the PR pane, the detail pane or the pane beside the board. `Space w p` (`Ctrl+Shift+D` in the default style) pins it, and notifications keep their own pin. Test: `one_key_closes_and_one_pins_whichever_side_panel_is_open`.
- **Find a key by what it does (2026-12-24)**: `Space k`, or `Ctrl+/` in the default style, opens search at `?`. Type what you want to do and each result shows all its keys. It has the commands, the app keys and the keys of every page, read from the bindings in force. Typing a key such as `ctrl+w` says what it does. `Enter` runs a command. For a key that only works on its own page it just closes. Files and lightbox keys are registered at the start, so they are found before the first Files tab opens. Test: `a_key_is_found_by_what_it_does_and_enter_runs_it`.
- **Moved keys**: `Ctrl+B` is Back, so the sidebar collapses with `Space E`. `Shift+H` is pane left, so the board's hold toggle is `Space M H`. `Shift+K` is the previous pane, so board row info is `Shift+I` or `Space M I`.
- **Space on the Todo list** opens the leader. `x` still marks a todo done.

**History page**

- **A list grouped by day**: Today, Yesterday, then dates.
- **Each line**: time, kind icon, title, and where it came from (repo, project).
- **Filter** by kind with chips and by text with `/`.
- **`Enter` opens** the item in pabrica. `o` opens PRs and work items in a pabrica web tab; `Ctrl+O` opens them in your browser.
- **Clear history** removes everything, or everything older than a date. Pinned items are kept.

**What counts as a visit**

- Opening the detail pane for a row or task.
- Opening a PR or work item pane, from a row, from search or from a pasted URL.
- Opening a todo in the editor.
- A PR or work item you opened without tracking it still appears. From history you can turn it into a row.

Moving the selection across the board with the arrow keys is not a visit. The item has to be opened.

## Key types

```rust
// core
pub struct HistoryEntry {
    pub id: HistoryId,
    pub target: EntityRef,
    pub title: String,          // stored, so the entry still reads well if the target is deleted
    pub subtitle: Option<String>,
    pub visited_at: Timestamp,
}

pub struct RecentItem {
    pub target: EntityRef,
    pub title: String,
    pub state: Option<RemoteState>,   // PR or work item state for the dot
    pub last_visited: Timestamp,
    pub pinned: bool,
}

pub struct HistoryFilter { pub kinds: Vec<EntityKind>, pub text: Option<String>,
    pub before: Option<Timestamp>, pub limit: u32 }

// protocol
pub enum Command {
    HistoryRecord { target: EntityRef },
    HistoryList { filter: HistoryFilter },       // -> Vec<HistoryEntry>, paged by `before`
    HistoryRecent { limit: u32 },                // -> Vec<RecentItem>, distinct targets, pinned first
    HistoryPin { target: EntityRef, pinned: bool },
    HistoryClear { before: Option<Timestamp> },
    // ...
}
```

```rust
// pabrica-ui
pub struct Sidebar { /* engine, recent: Vec<RecentItem>, badges, collapsed */ }
pub struct HistoryPage { /* engine, entries, filter */ }

/// In-memory back/forward stack for this run. Lives in the app shell.
pub struct NavStack { /* entries: Vec<Route>, cursor: usize */ }
impl NavStack {
    pub fn push(&mut self, route: Route);
    pub fn back(&mut self) -> Option<&Route>;
    pub fn forward(&mut self) -> Option<&Route>;
}
pub enum Route { Board, Todo, History, Settings(Option<SettingsSection>), Entity(EntityRef) }
```

## Rules

- **The engine resolves the title** when it records a visit, so the UI only sends the `EntityRef`.
- **Repeat visits within 60 seconds** update the existing entry and do not add a new one.
- **Recent is distinct by target.** History keeps every visit.
- **Retention**: entries older than 180 days are deleted once a day, starting at startup. The limit is a config value.
- **A deleted target** stays in history with its stored title, greyed out, and opening it explains that it is gone.
- **History entries boost search ranking**, so things you opened lately come first in the palette.
- **Agent activity is not history.** What agents did is on each row's Timeline tab (decision D20).

## Acceptance criteria

1. Opening a row, a task, a PR, a work item and a todo each adds one entry with the right kind and title.
2. Reopening the same item within 60 seconds does not add a second entry.
3. The sidebar's Recent list shows distinct items, newest first, with pinned items on top, and survives a restart.
4. Back and forward walk the navigation stack correctly, including after opening a new item from the middle of the stack.
5. An untracked work item opened from search appears in history and can be turned into a row.
6. The History page pages through 10,000 entries without loading them all at once.
7. Clear history keeps pinned items.
8. Every sidebar action works from the keyboard.

## Status

- **Keys for the buttons (2026-12-21):** `m` Load older, `x o` Clear older than 30 days, `x x` Clear history (two keys, because clearing does not ask first). Each button shows its key.
History page built by S12 (`pabrica-ui/src/history.rs`). The sidebar, `NavStack` and back/forward are S10's. The shell shows it, focuses it when you switch to it, and opens its `OpenEntity` events. The page header no longer repeats the title.

**Done**

- **List** grouped by local day (Today, Yesterday, then dates), newest first, with time, kind and subtitle.
- **Filter** by kind chips (keys `1` to `5`) and by text (`/`). `Esc` in the text box leaves it with the text kept (as on the board); `Esc` on the list clears both (2026-12-21).
- **Keys**: `↑↓`/`jk` move, `Enter` opens (emits `OpenEntity`), `o` opens PRs, work items and links in a web tab, `Ctrl+O` in your browser.
- **Paging**: 100 entries per page. More load when the selection reaches the end or on "Load older".
- **Clear history** and "Clear older than 30 days". The engine keeps pinned items.
- **Unit tests**: day labels and grouping, filter building, chip toggling.

**Engine side done (S8):** `history.record` folds revisits within 60 s, `history.pin` survives `history.clear`, and retention trims by `data.history_retention_days` at start. Recent pins first.

**Shell side done (S10):** the sidebar has Board, Todo, History and Settings with `Ctrl+1` to `Ctrl+4`, badges, Recent (pinned first, state dots, `p` pins), the agents summary and queue toggle, and a footer with the bell, search and Ask Claude. `Ctrl+B` collapses it, `Ctrl+0` focuses it, arrows and Enter drive it. `NavStack` gives `Alt+Left` and `Alt+Right`. The shell shows `HistoryPage` and opens its `OpenEntity` events. `Ctrl+Tab` is not bound yet. The app opens on `app.default_page`, and only the current page is highlighted: hover is fainter, and the keyboard cursor follows the page.

- **Toolbar on a narrow page (2026-12-23):** the toolbar wraps, and the filter box keeps its 240 px. Board, the Kubernetes view and both kinds of dashboard do the same. Test: `a_filter_box_keeps_its_width_and_the_last_button_shows_on_a_narrow_page`.

**Left**

- **Deleted targets** are not greyed out yet. That needs an engine flag on `HistoryEntry`.
- **"Turn into a row"** for an untracked PR or work item is not on this page yet.
- **Undo toast (2026-12-22):** Clear history and Clear older than 30 days show the undo toast (notifications spec); Undo puts the cleared entries back (`trash.restore`). Unpinning a recent item in the sidebar offers Undo too.
