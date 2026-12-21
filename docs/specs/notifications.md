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
| Agent failed twice | Warning | "Developer failed on 'Fix CI'" | Open |
| Sign-in failed or rate limited | Warning | "GitHub token rejected" | Open settings |
| Work item changed | Info | "1234 moved to Resolved" | Open |
| Row closed after merge | Info | "Done: fix-login" | Open |

**Where it shows**

- **In-app toast**, bottom right, using gpui-component's notification. Action and Warning toasts stay until dismissed. Info toasts fade after 5 seconds.
- **OS toast** for Action and Warning levels when the window is not focused. Clicking it focuses pabrica and opens the item.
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
- **Snooze asks how long (2026-12-22):** Snooze (feed `s`, the feed and toast buttons, and todo `s`) opens `snooze_picker`: 15 min, 1 hour, 3 hours, tomorrow 09:00, next Monday 09:00 on keys `1`-`5`, plus a box for "45m", "2h", "3d" or "16:30". Enter picks, Esc cancels, and the cursor starts on the last choice (kept until the app quits). Tests: `common_choices_from_a_thursday_afternoon`, `typed_values_read_minutes_hours_days_and_clock_times`.
