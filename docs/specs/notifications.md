# Notifications

## What it does

pabrica tells you when something needs you, so you do not have to watch the board. The main cases are a PR that is ready for you to merge, an agent that is waiting for your answer, an @mention, and a todo reminder. Notifications show in the app, as an operating system toast, and in a feed you can review later.

## Behaviour the user sees

**What triggers one**

| Trigger | Level | Text example | Actions |
|---|---|---|---|
| PR approved, green and mergeable | Action | "Ready to merge: fix-login #482" | Open, Merge, Not yet |
| Agent asks a question | Action | "Developer asks: which auth library?" | Open, Reply |
| Agent needs permission | Action | "Tester wants to run `npm install`" (a cut or multi-line command says "+N more lines"; the body holds the whole command) | Allow, Deny, Open for a short one-line command. Otherwise "Open to review" and Deny, with no one-click Allow |
| Human review ready | Action | "Ready for your review: export feature" | Open |
| You are @mentioned | Action | "Sam mentioned you on #482" | Open, Open in browser |
| Todo reminder | Action | "Reminder: Send KPIs (due 15:00)" | Open, Done, Snooze |
| Timesheet reminder, weekly | Action | "Fill in your timesheet" | Open Timesheet, Snooze |
| Agent failed twice | Warning | "Developer failed on 'Fix CI'" | Open |
| Sign-in failed or rate limited | Warning | "GitHub token rejected" | Open settings |
| Work item changed | Info | "1234 moved to Resolved" | Open |
| Row closed after merge | Info | "Done: fix-login" | Open |

**Where it shows**

- **Questions from the engine (2026-12-23):** a card, such as a merge or a call from outside, shows one at a time. It says how many wait behind it. A card takes no answer in its first half second, so a key meant for the one before cannot answer it. Tests: `keyboard_tests/merge.rs`.
- **In-app toast**, bottom right, using gpui-component's notification. Action and Warning toasts stay until dismissed. Info toasts fade after 5 seconds.
  - **Several waiting fold (2026-12-23):** two or more toasts that wait on you become one line: the newest question or permission an agent asks (else the newest toast), "+N more", and a close button that hides the one it names, so the next takes its place. Two or more agents asking read "2 agents ask". A click opens the feed on every group with no filter, also when it was open already. Info toasts keep their own card. The line is always on the status bar, so it covers no card however long it waits, and the bar's key hints end before it.
  - **One waiting folds too (2026-12-24):** its card is up for 20 seconds, then it goes into the same line. Test: `a_waiting_toast_folds_into_the_status_bar_after_a_while`.
  - **A reminder does not fold (2026-12-24):** the card of a todo or timesheet reminder is up until you answer it, also beside other toasts. With four or more reminders they fold, and the line names the newest. A reminder you have not answered shows again after a restart. Tests: `a_reminder_keeps_its_card_and_leads_the_line`, `a_reminder_keeps_its_card_until_it_is_answered`, `a_restart_shows_the_reminders_i_have_not_answered`.
  - **Clear of open panes (2026-12-23):** toasts sit left of an open detail pane, chat or notifications panel. When there is no room for a card there, or a pane is in the big view, every toast folds into the line. The undo toast keeps its card and moves with them.
  - **Buttons wrap (2026-12-23):** a card with more buttons than fit on one line puts the rest on the next, inside its box. Test: `a_toasts_buttons_are_inside_its_box`.
  - **A question shows once (2026-12-23):** its toast is titled "Dev asks · T65" and the body has the question. The feed and the Windows toast keep the full title.
  - Tests: `waiting_toasts_fold_into_one_line_led_by_what_an_agent_asks`, `a_question_toast_says_the_question_once`, `toasts_keep_clear_of_the_open_pane_and_chat`, `a_click_on_the_folded_toasts_shows_every_notification`, `a_press_on_a_toast_keeps_a_floating_feed_open_and_x_hides_one_toast`.
- **OS toast** for Action and Warning levels when the window is not focused. Clicking it focuses pabrica and opens the item.
  - **From pabrica (2026-12-24):** Windows toasts carry the name pabrica, so Windows lists it in its notification settings. They used to come from "Windows PowerShell". The name is set once, in `HKCU\Software\Classes\AppUserModelId\pabrica`.
  - **A reminder waits (2026-12-24):** its Windows toast is on screen until you answer it, with Open, Done and Remind in 1 h. Other toasts have no buttons, as those can merge or allow. A click on any toast opens its item in pabrica. Tests: `a_click_opens_the_item_and_only_a_reminder_has_buttons`, `done_on_the_windows_toast_of_a_reminder_finishes_the_todo`.
- **Bell in the sidebar footer** with an unread count. `Ctrl+Shift+N` opens the feed.
- **Board badge**: the count of tasks blocked on you, in red, next to "Board". The same count goes on the taskbar or dock icon where the platform allows.

**The feed**

- A list, newest first, with unread items in bold.
- `Enter` opens the item and marks it read. `x` dismisses. "Mark all read" clears the count.
- An Action notification resolves by itself when its cause goes away. If you merge the PR on GitHub, the "Ready to merge" item is marked done.

**Controlling the noise**

- **Per kind**, in Settings: in-app, OS toast, or off.
- **Do not disturb**: a toggle in the bell menu, with "for 1 hour" and "until tomorrow". Notifications still land in the feed.
- **Quiet hours**: a daily time range in config.
- **Grouping**: several notifications for one row within 30 seconds become one toast ("3 new review comments on #482").
- **No repeats**: one cause produces one notification, even after a restart.

## The merge-ready flow

1. The provider emits `PrMergeReady` for a tracked PR.
2. The engine creates a Merge task on the row, assigned to you. It lands in the Blocked column.
3. The engine raises a "Ready to merge" notification.
4. You press Merge on the toast, the task or the feed. pabrica asks the provider to merge.
5. The provider reports `PrMerged`. The Merge task closes and a cleanup task is queued for an agent.

If you press "Not yet", the task stays and the notification is snoozed until the PR changes again. pabrica never merges without your click (decision D11).

## Key types

```rust
// core
pub struct Notification {
    pub id: NotificationId,
    pub kind: NotificationKind,
    pub level: Level,                 // Action | Warning | Info
    pub title: String,
    pub body: String,
    pub target: Option<EntityRef>,
    pub actions: Vec<NotificationAction>,
    pub dedupe_key: String,           // e.g. "merge-ready:github:github.com/owner/repo#482@<sha>"
    pub created_at: Timestamp,
    pub read_at: Option<Timestamp>,
    pub resolved_at: Option<Timestamp>,
}

pub enum NotificationKind {
    MergeReady, AgentQuestion, AgentPermission, HumanReviewReady, Mention,
    Reminder, AgentFailed, IntegrationProblem, WorkItemChanged, RowClosed, Custom,
}

pub struct NotificationAction { pub label: String, pub command: Command }

/// Decides whether to toast, and where, from settings, do-not-disturb and focus state. Pure.
pub fn route(n: &Notification, prefs: &NotifyPrefs, state: &NotifyState, now: Timestamp) -> Delivery;
pub struct Delivery { pub in_app: bool, pub os_toast: bool }

// protocol
pub enum Command {
    NotificationList { unread_only: bool, limit: u32 },
    NotificationRead { ids: Vec<NotificationId> }, NotificationDismiss { id: NotificationId },
    NotificationSnooze { id: NotificationId, until: Timestamp },
    Notify { title: String, body: String, target: Option<EntityRef> },  // `pabrica api notify`
    DndSet { until: Option<Timestamp> },
    // ...
}
pub enum Event { Notified(Notification, Delivery), NotificationsChanged, /* ... */ }
```

```rust
// pabrica-orchestrator
pub trait OsNotifier: Send + Sync {
    fn show(&self, n: &Notification) -> Result<(), NotifyError>;
}
```

## Rules

- **The engine raises notifications**, never the UI. That keeps them working for API clients and in headless tests.
- **An action is a `Command`**, so a toast button does exactly what the same button on the board does.
- **Dedupe** is by `dedupe_key`, checked in the store.
- **`pabrica api notify`** lets an agent or a script raise a `Custom` notification.
- **OS toasts** use a cross-platform notification crate behind `OsNotifier`. The implementer checks its Windows action-button support with context7; where buttons are not supported, a click opens the item.

## Acceptance criteria

1. Each trigger in the table produces one notification with the right level, target and actions (engine test with fakes).
2. The same cause never notifies twice, including after a restart.
3. `route` is tested for: per-kind off, do not disturb, quiet hours, focused window.
4. Merge from a toast merges the PR, closes the Merge task and queues cleanup.
5. A notification resolves by itself when its cause is gone.
6. Three events on one row within 30 seconds produce one grouped toast.
7. The sidebar badge equals the number of tasks blocked on you.
8. A fake `OsNotifier` records calls, so no test shows a real toast.

## Status

- **Feed filter (2026-12-21):** a Filter box under the heading keeps notifications whose title or body holds every word typed; `/` focuses it, Enter goes back to the list. Test: `the_feed_filter_needs_every_word_in_title_or_body`.
- **Mark all read key (2026-12-21):** `Shift+A` in the feed, shown on the button.
**UI side done (S10):** `toast::show` turns an `Event::Notified` with `in_app` into a gpui-component toast, bottom right. Action and Warning toasts stay; Info fades. Buttons are the notification's own `Command`s plus Open, and each marks it read. `Feed` (`Ctrl+Shift+N`) lists notifications newest first, unread in bold; arrows move, Enter opens and marks read, `x` dismisses, "Mark all read". The sidebar footer bell shows the unread count; Board shows the blocked-on-me count in red.

**Left (S10):** grouping several toasts for one row into one; OS toasts are the engine's. Engine side is S8.

**Engine side done (S8):** notifications are deduped by key and routed with `route`. OS toasts go through `OsNotifier` (notify-rust). Toasts for one row within 30 s are grouped. Kinds raised: needs-me (human review, merge ready, mention), questions, permissions, agent failed, row closed, integration problems (cleared when healthy), reminders with Open, Done and Snooze 1h. Reminders fire once, even across a restart. A task leaving Blocked resolves its notifications.

**Left (S8):** window focus is assumed off for routing (no focus command in core).
- **Feed close button (2026-12-18):** the feed panel that a sidebar icon opens (for example Waiting on me) has a close button next to Mark all read. Clicking the same icon again still closes it too.
- **Off and Silent (2026-12-18):** each kind in Settings now has four boxes: Off, Silent, In-app and OS (`Channel::off`, `Channel::silent`, saved in `notifications.per_kind.<kind>`). **Off** means you never see it: `State::notify` does not raise it, and `notification.list` hides ones raised before. Off greys out the other three. **Silent** keeps it in the feed but marked read when raised, with no toast, and the unread list (the sidebar count) leaves it out. In-app and OS only decide pop-ups, as before. Tests: `off_and_silent_never_toast_even_with_both_switches_on`, `an_off_kind_is_never_kept_and_a_silent_one_arrives_read`.
- **Feed keys (2026-12-18):** in the notifications panel, `h`/`l` or Left/Right switch tabs. Each sidebar notification button has a key: `Space n` then `n` all, `m` mentions, `w` waiting on you, `p` pull requests, `o` other (Ctrl+Alt+M/W/P/O in the default style). Hovering a toast's buttons keeps it opaque.
- **Feed icons (2026-12-21):** each feed entry starts with an icon for its type: `@` for a mention or a Claude answer, a hand for waiting on you, a pull request icon for PR events, the Azure DevOps board icon for a work item change, and a bell for the rest. `toast::kind_icon`.
- **Feed by key (2026-12-21):** the list scrolls to keep the cursor in view. `g g` and `G` go to the first and last notification, `Ctrl+D`/`Ctrl+U` ten down or up (`keymap::Jump`, shared with the sidebar, Todo and search). The selected notification shows its toast's buttons, numbered: `1` to `9` press them (Open, or the notification's own action such as Merge or Done). Esc in the filter box now leaves the box and keeps the text, as chat and search do; a second Esc closes the feed. `n`/`N` are not added: `/` here filters the list rather than searching it, so there is no next match to go to. Test: `the_feed_scrolls_to_its_cursor_jumps_runs_buttons_by_number_and_esc_leaves_the_filter`.
- **Feed look (2026-12-22):** unread items have a dot and a bold title; read ones are gray, title included. A 1 px border-colour line sits between items. The body shows at most 3 lines with "…" until the item is selected. Each tab shows its unread count as a badge, hidden at 0, and `[`/`]` step the tabs (wrapping) while the Filter box does not have focus. Agent questions get a question-mark icon, permission asks a terminal icon, and a failed agent an octagon-x in the error colour, in the feed and on the toast. Tests: `tab_badges_count_unread_only_and_all_counts_every_one`, `brackets_step_the_feed_tabs_and_s_asks_how_long_to_snooze`.
- **Snooze asks how long (2026-12-22):** Snooze (feed `s`, the feed and toast buttons, and todo `s`) opens `snooze_picker`: 15 min, 1 hour, 3 hours, tomorrow 09:00, next Monday 09:00 on keys `1`-`5`, plus a box for "45m", "2h", "3d" or "16:30". Enter picks. Esc in the box goes back to the list with the text kept, and Esc on the list cancels (2026-12-23). The cursor starts on the last choice (kept until the app quits). Tests: `common_choices_from_a_thursday_afternoon`, `typed_values_read_minutes_hours_days_and_clock_times`.
- **Undo toast for every delete (2026-12-22):** a delete in the window shows a toast at the bottom of the toast stack: what went ("Deleted todo 'Buy milk'"), an **Undo** button with its key, a close button and a bar that shrinks as time runs out. It closes by itself after `ui.undo_secs` (default 8, Settings → Appearance). Hovering any undo toast pauses every count. Toasts stack, newest at the bottom; a sixth closes the oldest. Each stays undoable by its own button, or by key newest first, until its timer ends. `crate::undo` (`push`, `push_trash`, `push_file`, `undo_last`). Deletes an agent or API client makes get no toast.
  - **Keys:** `Ctrl+Z` undoes the newest delete anywhere a text box, the code editor or the terminal does not have focus (they keep their own undo). It stays `Ctrl+Z` in vim style, plus `Space u`. On the Todo list `u` works too. `u` is not global: it is Update branch on the board and half a page up in the reading panes. The palette lists "Undo last delete" (`pabrica::UndoDelete`).
  - **How each delete comes back:**

    | Delete | Undo |
    |---|---|
    | Todo (with its reminders) | `trash.restore` puts it back with the same id, reminders and attachments |
    | Reminder | `trash.restore`, same id |
    | Link removed from a todo | the old links list, written back |
    | History clear (all, or older than 30 days) | `trash.restore` puts the removed entries back |
    | Notification dismissed in the feed | `trash.restore`: unread and unresolved, as it was |
    | Recent item unpinned in the sidebar | pinned again (at the end of the pins) |
    | Row closed | `row.reopen`; its cancelled tasks stay cancelled |
    | Token removed (Settings, PagerDuty, verification) | `trash.restore`; the value stays in engine memory only, never on disk or in a log, and `trash.drop` clears it when the toast closes (two minutes at most) |
    | Any Settings list item (account, repo, environment, agent, pinned page, log dashboard, viewport, …) | the old list, written back to `config.yaml` |
    | Web keys site settings | the site's keys, patched back |
    | Dashboard file (DevOps page, its manage panel, Settings) | moved back from `<data>/backups/deleted-dashboards/` |
    | Dashboard panel | put back at its place |
    | Timesheet task and its rules | the old rules file, written back |
    | Logs: bookmark, Clear all rules, Forget a saved set | the bookmark, the rules or the set, put back |

  - **Not deletes, so no toast:** Clear cache (it refills itself), closing a tab, star and favourite toggles (the same key toggles back), task close. There is no window delete for chats, artifacts, REST requests, themes or attachments.
  - **Engine:** `trash.restore` and `trash.drop` are window only (`Access::WindowOnly`). The engine keeps what a delete removed in memory (`state::trash`): records 10 minutes, secret values 2 minutes, 50 items at most. A restart empties it.
  - Tests: `undo::tests` (`a_toast_closes_by_itself_and_runs_its_clean_up`, `hovering_pauses_the_count`, `toasts_stack_and_the_key_undoes_the_newest_first`, `a_sixth_toast_closes_the_oldest`, `ctrl_z_undoes_outside_a_text_box_and_the_box_keeps_it`, `vim_style_keeps_ctrl_z_and_adds_space_u`), `tests::trash_tests` (todo, reminder, history, notification and token round trips, the two-minute secret limit, window-only access), `state::trash::tests`.
