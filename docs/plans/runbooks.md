# Runbooks for PagerDuty alerts

**Status:** steps 1 to 3 are built, 2026-12-24, with your answers below. It is all behind a switch that is off (`features.runbooks`), so nothing changes until you turn it on. The canary cell and the questions to Claude were not tried on live AWS or a live alert.

## What you get

1. An alert comes in, and pabrica finds the runbook that matches it.
2. The notification gets an **Open runbook** action. So does the incident on the DevOps page.
3. The runbook opens as a page, like a notebook. It shows your notes with cells between them.
4. You run a cell with its **Run** button, and its result shows under it.
5. You type a question in a box, and Claude answers under it. Claude gets your notes and what the cells read.

A cell only reads. No cell can change a cluster, an AWS account or an incident.

## The file

One Markdown file for each runbook, in `<config>/runbooks/`. The top says which alerts it is for. A code block with a known name is a cell. Everything else is text.

````markdown
---
title: Checkout is slow
match:
  - service: checkout-api
    title: latency
environment: production
range: 1h
---
Look at the error rate first. Above 5 % it is nearly always the database.

```prometheus
title: Errors
query: sum(rate(http_requests_total{status=~"5.."}[5m]))
```

```logs
filter: error
```

```pods
namespace: checkout
```
````

**Why Markdown:** you can read it on GitHub, edit it by hand, and keep it in git. A `prometheus` block takes the same fields as a dashboard panel, so you can copy one across.

`run: open` in the top runs every cell as the runbook opens. Without it, a cell waits for you.

| Cell | What it shows | Fields |
|---|---|---|
| `prometheus` | A chart | Those of a dashboard panel |
| `logs`, `pods` | Log lines, pods | Those of a dashboard panel |
| `diagram` | Parts, coloured by their checks | `flow`, `checks` |
| `canary` | The last runs of a CloudWatch canary | `name`, `green_runs` |
| `ask` | A box for a question to Claude | The text in it is the question to start with |

A runbook with no `ask` cell gets an empty box at the end.

## Keys

| Key | What it does |
|---|---|
| `Alt+Down`, `Alt+Up` | Select the next or previous cell |
| `Ctrl+Enter` | Runs the cell, or sends the question |
| `Shift+Enter` | Runs the cell and selects the next. It never sends a question. |
| `Enter` | Goes into the box of a question, or runs the cell. `Esc` leaves the box. |
| `F5` | Runs every cell. It sends no question. |
| `Alt+J` | Opens the chat of the question in Ask Claude |

## Which runbook opens

- Each line under `match` can name a `service`, words in the `title`, and an `urgency`. All that are named must fit. Case does not matter.
- `service` is the full name or the PagerDuty id. `title` is any part of the alert title.
- One fitting line is enough. When several runbooks fit, the one with the most named fields wins, then the first by file name. The page lists the others.
- With no match, the action is not shown.
- `pagerduty.shift_runbook` names the file to offer when your shift starts.

## Steps

| Step | What | Needs |
|---|---|---|
| 1 | Read the files, match alerts, show text with `prometheus`, `logs` and `pods` cells | Only what pabrica reads today |
| 2 | A `diagram` cell: parts and links, coloured by the check behind each part | Step 1 |
| 3 | A `canary` cell, and a message when the canary recovers or fails again | A CloudWatch Synthetics client, which is a new library |

Step 2 uses Mermaid for the picture and a list of checks for the colours:

````markdown
```diagram
flow: |
  api[Checkout API] --> db[(Database)]
checks:
  api: { pods: checkout-api }
  db: { prometheus: "pg_up", red_below: 1 }
```
````

A part with no check, or a check that cannot be read, is grey. It is never green by default. Under the picture is a line for each check that says why it has its colour.

| Check | Green | Red | Grey |
|---|---|---|---|
| `{ pods: name, namespace: optional }` | Every pod with that name is healthy | One is not | There is no such pod, or a cluster did not answer |
| `{ prometheus: "query", red_below: 1, red_above: 9 }` | Every series is inside the limits | One is past a limit | There is no data |
| `{ alarm: service }` | Never | The PagerDuty service has an open incident | It has none, as pabrica may not follow that service |

- A pod fits when its name is the word, or starts with it and a dash. Pods that are going away do not count.
- A `prometheus` check needs at least one of the two limits.
- `flow` is left to right when it does not start with `flowchart` or `graph`.
- `g x` lists the links and diagrams of the runbook. A diagram opens large, with zoom.

## Your answers (2026-12-24)

1. **The file is Markdown, and the page works like a Python notebook.** A button runs a cell, and a box takes a question for Claude.
2. **Opening by itself is a setting:** `pagerduty.open_runbook`, off by default. It never opens while you type, while a question is open or while another runbook shows.
3. **The number of green runs is a setting:** `pagerduty.canary_green_runs`, 2 by default. A canary cell can have its own `green_runs`.
4. **pabrica does not look for deploys.** After a failure it only checks whether the canary fails again or recovers.

## The canary after an alert

While an incident is open and its runbook has a canary cell, pabrica reads that canary every minute.

- **Recovered:** you get a message after 2 passed runs in a row.
- **Failed again:** you get a message when it fails after it had recovered.
- pabrica does not resolve the incident. PagerDuty does that, or you do.
