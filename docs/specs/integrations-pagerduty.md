# PagerDuty incidents

## What it does

pabrica follows your open PagerDuty incidents and lists them on the DevOps page. A new incident raises a notification. You acknowledge or resolve an incident in PagerDuty from that list.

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

## API

| Method | Does |
|---|---|
| `incident.list` | Open incidents from the last poll, newest first |
| `incident.set_status {id, status}` | Window only. `id` is the PagerDuty id; `status` is `acknowledged` or `resolved` |
| `pagerduty.test {token?}` | Checks a token (the typed one, else the saved one) |

The demo window can raise a pretend incident (`demo {"action":"incident", ...}`).

## Status

Done: polling, notifications, the DevOps list, acknowledge and resolve, Settings, demo event. Left: the poll does not page past 500 open incidents.

Dropped (2026-12-22): incident rows, the Investigate brief for them, `pagerduty.rules` and `pagerduty.auto_investigate`, and the Settings rules editor. Store migration 6 turns any old incident row into a closed personal row. Old config keys are ignored. Tests: `a_new_incident_notifies_once_and_makes_no_row`, `resolved_or_gone_incidents_are_dropped`, `old_incident_rows_become_closed_personal_rows_that_load`.

Polling (2026-12-20, review A6): the engine tick starts each poll, timed on the engine clock, so a demo time jump brings the next poll forward and `demo.tick` runs one when due. An acknowledge or resolve asks for a poll at once. Clients come from `EngineDeps::connector` (`Connector::pagerduty`), and `devops.*` clients from `EngineDeps::devops`; there are no globals. Test: `pagerduty_polls_run_on_the_engine_clock_so_a_time_jump_brings_the_next_one`.
