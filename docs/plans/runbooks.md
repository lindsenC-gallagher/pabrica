# Runbooks for PagerDuty alerts

**Status:** steps 1 and 2 are built, 2026-12-24. The format was left open for you to decide. It is all behind a switch that is off (`features.runbooks`), so nothing changes until you turn it on.

## What you get

1. An alert comes in, and pabrica finds the runbook that matches it.
2. The notification gets an **Open runbook** action. So does the incident on the DevOps page.
3. The runbook opens as a page. It shows your notes with live charts, logs and pods between them.
4. You read down the page, and run a cell again when you want fresh data.

A runbook only reads. No cell can change a cluster, an AWS account or an incident.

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
| 3 | A `canary` cell, and "went green by itself" for a canary alert | A CloudWatch Synthetics client, which is a new library |
| 4 | "A deploy ran at the same time", from ReplicaSets and GitHub Actions runs | Step 3 for canary alerts |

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

## Questions for you

1. **Is Markdown with code blocks right?** The other choice is one YAML file like a dashboard. It is easier to edit in a form, and worse to read.
2. **Should a runbook open by itself when an alert comes?** I assumed no: it only adds an action.
3. **How many green runs make a canary alert "gone by itself"?** I assumed 2, set in each runbook.
4. **Which deploys count?** I assumed ReplicaSets in the matching namespace, and runs of the workflows the runbook names.
