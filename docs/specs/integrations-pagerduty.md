# PagerDuty incidents

## What it does

pabrica follows your PagerDuty incidents. Each open incident becomes an **Incident** row on the board. An agent can investigate it (pods, logs, recent deploys) and write the likely cause on the row. You acknowledge or resolve it in PagerDuty from the row.

## Set it up

1. Open **Settings → PagerDuty**.
2. Paste a REST API token and press **Save**. **Test** says whose token it is. The token lives in the OS keystore under `pagerduty`, never in `config.yaml`.
3. Turn on **Follow PagerDuty incidents**.
4. Optional: list service or team ids, tick **Only incidents assigned to me** (needs a user token), and set the poll interval (at least 30 s, default 60).

## What happens to a new incident

- A row of kind Incident: title `#1042 Checkout API 5xx`, a description with service, status, urgency, assignees and link, and one **Investigate** task.
- The first rule in `pagerduty.rules` that matches (by service id or name, and urgency) picks the actions. No match means notify and investigate.
  - `notify`: a notification, kind `incident`, counted under "Waiting on you".
  - `investigate`: the Investigate task may start at once. Only when `pagerduty.auto_investigate` is on (default off). Otherwise the row waits **on hold**; release the hold to start it.
  - `todo`: a todo "Look at incident #1042 ...", linked to the row.
- A status change updates the row's title and facts. Findings written under a `---` line stay.
- A resolved incident (or one that drops out of the open list) closes its row once no agent is working on it. A waiting Investigate task is cancelled.

```yaml
pagerduty:
  enabled: true
  services: [PSVC123]
  auto_investigate: true
  rules:
    - service: checkout-api
      urgency: high
      actions: [notify, investigate]
    - service: "*"
      actions: [todo]
```

## The investigation

The Investigate task on an Incident row gets its own brief (`pabrica-agents/src/incident.rs`). It only reads:

- `devops.pods` and `devops.pod` for pods that restart or are not ready.
- `devops.logs.query` and `devops.trace` for CloudWatch lines.
- `board.get`, `pr.get`, `gh pr list --state merged` and `git log` for recent deploys.

It saves a `research` artifact "Incident findings" (timeline, evidence, likely cause, next steps) and completes with the cause in one line. It never acknowledges or resolves.

## Acknowledge and resolve

The row's Overview shows **Acknowledge** and **Resolve**. Each sends `incident.set_status`, which is window-only: no agent, chat or script can call it, and nothing calls it by itself. A user token acts as its user. An account key needs `pagerduty.from_email`.

## API

| Method | Does |
|---|---|
| `incident.list` | Followed incidents, open first, each with its row |
| `incident.set_status {id, status}` | Window only. `id` is the PagerDuty id or the row id; `status` is `acknowledged` or `resolved` |
| `pagerduty.test {token?}` | Checks a token (the typed one, else the saved one) |

The demo window can raise a pretend incident (`demo {"action":"incident", ...}`).

## Status

Done: polling, rows, rules, notifications, todos, the investigation brief, acknowledge and resolve, Settings (with a rules editor: one card per rule with service, urgency Any/High/Low and Notify/Investigate/Add a todo), demo event. Left: the poll does not page past 500 open incidents.

The DevOps page's PagerDuty view (2026-12-20) lists the same incidents with Acknowledge, Resolve and Open row; see `devops.md`.

Polling (2026-12-20, review A6): the engine tick starts each poll, timed on the engine clock, so a demo time jump brings the next poll forward and `demo.tick` runs one when due. An acknowledge or resolve asks for a poll at once. Clients come from `EngineDeps::connector` (`Connector::pagerduty`), and `devops.*` clients from `EngineDeps::devops`; there are no globals. Test: `pagerduty_polls_run_on_the_engine_clock_so_a_time_jump_brings_the_next_one`.
