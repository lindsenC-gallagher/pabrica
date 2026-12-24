# PagerDuty incidents

## What it does

pabrica follows your open PagerDuty incidents and lists them on the DevOps page. A new incident raises a notification. You acknowledge or resolve an incident in PagerDuty from that list.

It also warns you before each of your on-call shifts, and can open the PagerDuty web app in a web tab.

Incidents never become board rows. That was dropped on 2026-12-22 in favour of on-call shift alerts and runbook dashboards (see `docs/plans/later.md`).

## Set it up

1. Open **Settings → PagerDuty**.
2. Paste a REST API token and press **Save**. **Test** says whose token it is. The token lives in the OS keystore under `pagerduty`, never in `config.yaml`.
3. Turn on **Follow PagerDuty incidents**.
4. Optional: list service or team ids, tick **Only incidents assigned to me** (needs a user token), and set the poll interval (at least 30 s, default 60).

```yaml
pagerduty:
  enabled: true
  services: [PSVC123]
  poll_secs: 60
```

## What happens to an incident

- **New:** one notification, kind `incident`, counted under "Waiting on you". Its Open action opens the incident's PagerDuty page.
- **Status change:** the DevOps list shows the new status. No second notification.
- **Resolved, or gone from the open list:** pabrica stops following it.

The followed incidents are kept in kv `pagerduty.incidents`, so a restart does not notify about known ones again.

## Acknowledge and resolve

The DevOps page's PagerDuty view shows **Acknowledge** and **Resolve** on each incident. Each sends `incident.set_status`, which is window-only: no agent, chat or script can call it, and nothing calls it by itself. A user token acts as its user. An account key needs `pagerduty.from_email`.

## On-call shift alerts

pabrica warns you before each of your on-call shifts starts, and again when it starts. Both come as notifications of kind `on_call_shift` ("PagerDuty on-call shift starting" in Settings → Notifications, under Other). Open goes to the schedule's PagerDuty page.

- **Lead time:** `pagerduty.shift_lead_mins`, default 15. 0 warns only at the start.
- **Reads:** `/oncalls` for the next 12 hours, every 5 minutes, only while PagerDuty is on. The engine tick checks the read shifts every few seconds, so an alert is on time.
- **Whose shifts:** `pagerduty.user_id` if set. Else the token's own user. An account key has no user, so pabrica looks up the user with `pagerduty.from_email` (`/users?query=`, exact email match). An account key with neither watches nobody and says nothing.
- **Once only:** each alert has a dedupe key from the schedule and start time, so a restart does not repeat it. A shift that carries straight on from another of yours on the same schedule is not a new start. Several escalation levels on one schedule give one alert.
- **Late start:** if pabrica opens more than 30 minutes into a shift, there is no start alert.
- **Errors:** a failed read raises one integration problem until a read works again.
- **Runbook:** `pagerduty.shift_runbook` names the runbook a shift start should open. It is only stored for now: a shift start does not open it. Runbooks for incidents are built (`features.runbooks`), see "Runbooks" in `devops.md`.

## Open the PagerDuty web page

Set `pagerduty.web_url` (Settings → PagerDuty → PagerDuty web page), for example `https://acme.pagerduty.com/incidents`. The DevOps → PagerDuty view then shows an **Open PagerDuty** button that opens it in an in-app web tab. Ctrl+click sends it to your browser. The page signs in through the web view's own session, so no token is needed.

The first time the view shows in a session with no API token saved, it opens the page by itself. The API incidents list stays below the button.

```yaml
pagerduty:
  enabled: true
  shift_lead_mins: 15
  web_url: https://acme.pagerduty.com/incidents
```

## In the sidebar (2026-12-24)

- **Green dot** after PagerDuty: you are on shift now. Hover it for the schedule, your level and when it ends.
- **Red number:** alerts nobody has acknowledged yet. Acknowledge or resolve one and it counts down.
- With DevOps closed both are on the DevOps line. In the collapsed sidebar the DevOps icon is red while an alert waits.
- An account key needs `pagerduty.from_email` or `user_id`, or pabrica cannot tell whose shift it is.
- Tests: `i_am_on_call_from_the_start_of_a_shift_to_its_end`, `pagerduty_shows_my_shift_and_the_alerts_i_have_not_acknowledged`.

## API

| Method | Does |
|---|---|
| `incident.list` | Open incidents from the last poll, newest first |
| `incident.on_call` | The shift you are on now (name, escalation level, end), or null |
| `incident.set_status {id, status}` | Window only. `id` is the PagerDuty id; `status` is `acknowledged` or `resolved` |
| `pagerduty.test {token?}` | Checks a token (the typed one, else the saved one) |

A new demo profile starts with one open incident. The demo window can raise more (`demo {"action":"incident", ...}`).

## Status

Done: polling, notifications, the DevOps list, acknowledge and resolve, Settings, demo event. On-call shift alerts and the Open PagerDuty web tab (2026-12-22). Tests: `alerts_come_lead_minutes_before_and_at_the_start`, `a_carried_on_shift_and_a_second_level_do_not_alert_again`, `each_alert_notifies_once_and_a_failed_read_is_one_problem`, `the_watched_user_is_the_setting_the_token_user_or_the_from_email`, `on_calls_reads_shifts_and_skips_always_on_ones`, `it_opens_by_itself_once_and_only_without_a_token`. Left: shift-start runbooks (format still open), OAuth sign-in, and paging past 500 open incidents.

Dropped (2026-12-22): incident rows, the Investigate brief for them, `pagerduty.rules` and `pagerduty.auto_investigate`, and the Settings rules editor. Store migration 6 turns any old incident row into a closed personal row. Old config keys are ignored. Tests: `a_new_incident_notifies_once_and_makes_no_row`, `resolved_or_gone_incidents_are_dropped`, `old_incident_rows_become_closed_personal_rows_that_load`.

Polling (2026-12-20, review A6): the engine tick starts each poll, timed on the engine clock, so a demo time jump brings the next poll forward and `demo.tick` runs one when due. An acknowledge or resolve asks for a poll at once. Clients come from `EngineDeps::connector` (`Connector::pagerduty`), and `devops.*` clients from `EngineDeps::devops`; there are no globals. Test: `pagerduty_polls_run_on_the_engine_clock_so_a_time_jump_brings_the_next_one`.

Runbooks (2026-12-24): an open incident can have a runbook, see `docs/specs/devops.md` and `docs/plans/runbooks.md`. The notification has no Open runbook button: a notification button sends an engine command, and no route names an incident or a runbook. Nothing opens `pagerduty.shift_runbook` yet.
