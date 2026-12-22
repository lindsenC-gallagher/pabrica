# Timesheet

## What it does

The Timesheet page fills in the week's OnePlan timesheet from your calendar. Each calendar event is matched to a OnePlan task by your rules. Then every weekday is filled to 8 hours. You check the week, then type the hours into OnePlan in pabrica's web view. pabrica never submits the timesheet.

It is a Rust rewrite of the user's own Electron app, `C:\Dev\timesheet-generator`. That repo is only read, never edited.

## The rules engine (crate `pabrica-timesheet`)

The crate has no UI and no I/O. It holds four steps:

1. **Config** (`parse_config`): reads the same `config.yml` format as timesheet-generator, so one file works in both.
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
json_input_dir: outlook-exports                  # optional
```

- **Task names** must match the OnePlan line names exactly.
- **Task order** is kept: the matrix lists tasks in the order the file does.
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

## Not built yet

- **The page itself:** the sidebar menu, the week grid with per-event overrides and the hours matrix.
- **Calendar events** from your signed-in Outlook web session in the web view (decided 2026-12-21).
- **OnePlan:** the task sync, and filling the timesheet in the web view.

## Status

Done (2026-12-22): the rules engine, with tests ported from timesheet-generator's `matchService`, `calcService`, `configService` and `inputService` tests. Both of the user's config files (`config.yml` and `config.example.yml`) parse. 25 tests.
