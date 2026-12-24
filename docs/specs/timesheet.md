# Timesheet

## What it does

The Timesheet page fills in the week's OnePlan timesheet from your calendar. Each calendar event is matched to a OnePlan task by your rules. Then every weekday is filled to 8 hours. You check the week, then the page saves the hours into OnePlan inside pabrica's web view. You submit it yourself; pabrica never does.

It is a Rust rewrite of the user's own Electron app, `C:\Dev\timesheet-generator`. That repo is only read, never edited.

## The rules engine (crate `pabrica-timesheet`)

The crate has no UI and no I/O. It holds four steps:

1. **Config** (`parse_config`): reads pabrica's own `config.yml`. The format started as timesheet-generator's, so that app's file imports as it is.
2. **Events** (`parse_events`, `check_week`, `preview`): reads the week's events as Outlook gives them and places each on its local date.
3. **Matching** (`match_events`): the first rule that matches an event's subject wins.
4. **Hours** (`summarise`): each weekday's items, the residual fill and the task-by-day matrix.

### Config

```yaml
version: 1
timezone: Pacific/Auckland
tasks:
  labour: { name: Labour, residual_fill: true }          # exactly one: gets each day's leftover hours
  statutory_holiday: { name: Statutory Holiday, is_public_holiday: true }   # exactly one
  general_admin: { name: General Admin, min_daily_hours: 0.75 }
  leave: { name: Leave, whole_day: true }
events:
  - match: { type: contains, value: lunch }    # exact, contains or regex; all ignore case
    ignore: true
  - match: { type: regex, value: "(?i)^stand ?up" }
    task: general_admin
ignore_tasks: [Old Project]                      # optional: OnePlan names to skip
json_input_dir: outlook-exports                  # optional
```

- **Task names** must match the OnePlan line names exactly.
- **Task order** is kept: the matrix and the task menus list tasks in the order the file does. A sync puts them in OnePlan's order until you move one. Then the file gets `custom_order: true`, a sync keeps your order, and new tasks go last. Remove that line to follow OnePlan again.
- **`ignore_tasks`** lists OnePlan task names to skip, whatever their case:
  - **Matching:** a rule for an ignored task is passed over, so a later rule can match. Minimums, manual hours and picks for it stop counting too.
  - **Sync:** an ignored task is not added.
  - **Whole days:** a task that marks a day of the shown week cannot be ignored or removed; the page says which day. If you ignore it by hand, or another week uses a task that is now ignored or gone, that day stays a whole day. A fill puts no hours on it, and a warning says so. Normal hours would land on top of the leave already in OnePlan.
  - **Fill:** its OnePlan line is neither cleared nor filled, so hours you typed there stay.
  - **Not allowed:** the `residual_fill` and `is_public_holiday` tasks, as every week needs them.
- **Errors** start with the file name, such as `config.yml: events[2]: task "x" does not exist in tasks`.
- **`timezone`** is used, unlike in timesheet-generator, which always used Pacific/Auckland. An unknown zone is an error.
- **`DEFAULT_CONFIG_YAML`** is the file a first run writes.

### Events

- **Input:** a JSON array of `{subject, startWithTimezone, endWithTimezone}`. Other fields are ignored.
- **Times** with an offset are instants. A time with no offset is read in the config's zone.
- **`check_week`** refuses a paste whose weekday events all fall outside the current week. Weekend-only pastes pass.

### Hours

| Rule | What happens |
|---|---|
| **Rounding** | Each event rounds up to the next 0.25h. |
| **Residual fill** | The residual task gets whatever brings the day to 8h. Never below 0. |
| **Daily minimum** | A task with `min_daily_hours` is topped up to it with a "(minimum)" line. Not on a public holiday. |
| **Manual hours** | Hours typed on the matrix add a "(manual)" line. Not on a holiday, and not for the residual or holiday task. |
| **Public holiday** | Any event on the holiday task makes the day one 8h block. |
| **Whole day** | A weekday picked for a whole-day task is one 8h block. Everything else that day is dropped. |
| **Weekends** | Left out, with a warning. |
| **Warnings** | A day over 8h, a week over 40h, and weekend events left out. |

The week is Monday to Friday around the first weekday event. With no events it comes from the first manual entry or whole day, else today.

## The page

The **Timesheet** page sits in the sidebar (Alt+W, or Space T). `features.timesheet` turns it off; it is on by default.

- **Rules file:** `<config>/timesheet/config.yml`. pabrica owns it, and you can edit it too. Each change reads the file as it is on disk and touches only its own lines, so your comments and hand edits stay (`patch_config`). If the layout is one it cannot edit in place, it rewrites the whole file and first keeps yours as `config.yml.bak`, then `.bak2` and so on. No backup is ever replaced. Undoing a removed task is refused if the file has changed since.
- **First run:** with no rules file yet, the app copies timesheet-generator's `config.yml` at startup (from `TIMESHEET_CONFIG_PATH`, else `C:\Dev\timesheet-generator\config.yml`). It never does so while pabrica has its own file, and never in the demo profile. With nothing to copy, the page offers to start a new file.
- **Week picker:** week before, week after, this week.
- **Week grid:** Monday to Friday, one card per event with its time, subject and task. Unmatched events show in amber.
- **Per-event changes:** click a card. Pick another task or "Leave it out", type hours, or undo. For an unmatched event given a task, one button adds a `contains` rule at the top of the rules file.
- **Whole days:** each column head picks a normal day, the holiday task or a `whole_day` task.
- **Hours matrix:** task by day, in config order, with totals and warnings. Click a cell to type manual hours.
- **Ignore a task:** click it in the matrix, then **Ignore this task** (`x`). It moves to an Ignored list under the total. Pick it there and press `x` again to use it.
- **Move a task:** click it in the matrix, then **Move up** (`Alt+K` or `Alt+Up`) or **Move down** (`Alt+J` or `Alt+Down`).
- **Saved weeks:** each week's events and changes live in `<config>/timesheet/weeks/<monday>.json`.

### Keys

The page has the keys as soon as it opens. They are the same in both key styles, and each button's tooltip names its key. In vim style `Space m` lists them, and the `?` sheet does in both.

| Key | What it does |
|---|---|
| `h` `l`, Left, Right | The day before or after |
| `j` `k`, Down, Up | Through the day's events, then the hours matrix below them |
| `Enter` | Type hours for the picked event or cell. `Enter` saves and `Esc` leaves; both give the keys back to the page |
| `t` | Give the event to a task: `1` to `9`, or `j` `k` and `Enter` |
| `a` | Always give events like this to that task |
| `x` | Leave the event out, or ignore the task; again puts it back |
| `u` | Undo my changes to the event |
| `d` | The day: normal, holiday, then each whole-day task |
| `Alt+J` `Alt+K`, `Alt+Down` `Alt+Up` | Move the task |
| `[` `]` `0` | Week before, week after, this week |
| `o` | Read this week from Outlook |
| `Shift+S` | Sync tasks from OnePlan |
| `Shift+F` | Fill OnePlan. It asks first: `y` fills, `Esc` does not. An API client may not press `y` |

When the hours box goes away while it has the keys, such as on a click on **This week**, the page takes them back.

## The weekly reminder

A notification, "Fill in your timesheet", comes every Friday at 16:00 local time. Its **Open Timesheet** button opens the page.

- **Settings → Notifications → Timesheet reminder** turns it off or picks another day and time:

  ```yaml
  timesheet: { remind: true, remind_day: Fri, remind_at: "16:00" }
  ```

- **PC asleep or app closed:** it comes when you are back, up to four days late. That covers the Tuesday after a long weekend. Later than that, it waits for the next week.
- **Never twice:** the date it last dealt with is saved (kv `timesheet.reminded`), so a restart does not repeat it. A saved date still to come means the clock was ahead, so it is ignored.
- **A first run or a changed setting** waits for the next set time.
- **`features.timesheet` off** stops it. It counts as a Reminder for quiet hours, do not disturb and the per-kind switches.

## Reading Outlook

1. Press **Read this week from Outlook**. With no Outlook tab open, the page opens `outlook.office.com/calendar` in a web tab and asks you to sign in, come back, and press again.
2. The page runs a script inside that signed-in tab. It calls Outlook's own JSON endpoint, `/owa/service.svc`, with action `GetCalendarView`, then `FindItem` (a calendar view). If both fail and Outlook's page has used a bearer token, it tries the REST calendar view `/api/v2.0/me/calendarview`.
3. Every call is same-origin from the page, so the user's own session applies. An init script on Outlook pages remembers the bearer token Outlook's own calls carry. It stays inside the page; pabrica never sees it.
4. Times come in UTC. Cancelled events and events shown as Free are dropped. All-day events are listed apart, so you can mark the day instead.

No DOM scraping is used. These endpoints are not public APIs, so a change at Microsoft can break the read; the error names each endpoint and its answer.

## OnePlan

The calls are the ones timesheet-generator makes (its `docs/specs/oneplan-timesheet-api.md`), run inside the signed-in `au.oneplan.ai` tab.

- **Sync tasks:** reads `/api/ts/initial` and the current period's lines. New lines are added to the rules file, and tasks follow OnePlan's order unless you set your own. Past-due lines are left out and listed. A task OnePlan no longer has gets a "Remove it and its rules" button.
- **Fill OnePlan:** asks first. Then it reads the periods holding Monday to Sunday and plans every write in Rust: clear every named line all week (ignored tasks aside), then save each matrix cell on a live line with that name. It saves four at a time and retries deadlocks. It reloads the page and ticks the filled rows, like timesheet-generator does. It never submits.

## How the scripts talk back

- **`webview::bridge`** runs a script in a web tab and listens for its messages.
- **Messages** are `{kind: "pabrica.script", id, progress}` or `{..., done, ok, result | error}`, posted with `window.ipc`.
- **Trust:** a message counts only with the id of a script still waiting, and only from the site the script ran on.
- **Time limit:** a read waits 60 seconds, a fill 5 minutes.

## Status

Done (2026-12-22):

- **Rules engine,** with tests ported from timesheet-generator's `matchService`, `calcService`, `configService` and `inputService` tests.
- **Page:** week picker, grid, per-event changes, whole days, manual hours, matrix and saved weeks.
- **Outlook read, task sync and fill,** with the OnePlan tests ported from `oneplanApi`, `autofillService` and `taskSyncService`.
- **Tests:** 46 in the crate, 5 page tests and a bridge test, none on the network.

Left:

- **Check by hand:** the Outlook read and the OnePlan fill have never run against the live sites. Sign in to both in pabrica's web view and try one week.
- **Not built:** moving an event's time or date, and migrating a removed task's rules to another task.
- 2026-12-24: hours typed on a day marked as a holiday or leave are saved with a line that says they do not count.
