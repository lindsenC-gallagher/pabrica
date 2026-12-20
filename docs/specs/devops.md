# DevOps page

## What it does

The DevOps page reads your environments (such as integration and staging): their Kubernetes pods, CloudWatch logs, AWS sign-in, saved dashboards, and PagerDuty incidents. It only reads, except Acknowledge and Resolve on an incident. Open it from the sidebar, `Alt+D`, or `Space d` in vim style.

## Views

While the page is open, the sidebar shows a submenu under DevOps, styled like Board's: **Dashboards**, **Logs**, **AWS**, **Kubernetes**, **PagerDuty**. Each is a route (`{"type":"devops","target":"logs"}`), so the sidebar, the palette ("DevOps: Logs"), `Space w l` on the page, back and forward, and `app.navigate` all reach it. The page remembers the last view in `devops.view`; a route with no view reopens it.

**Environment switcher.** The top bar shows `DevOps / <view>`, then the environments as buttons, on every view. The one picked is saved in `devops.environment`; a name that no longer exists falls back to the first. Switching clears what the old environment showed and fetches the view again.

**Regions.** An environment can list `regions`, each with a short `name` (such as `AU`), an AWS `region` and a kubeconfig `context`. The top bar then adds one button per region after the environments, saved in `devops.region` (falls back to the first). The engine treats each region as its own target named `<environment>/<region>`, such as `integration/US`, with that region and cluster in place of the environment's; profile, namespaces and log groups are shared. The status bar lights use the same names (`k8s:integration/US`). Settings → DevOps does not edit regions yet; edit `config.yaml`.

**AWS sign-in.** `Ctrl+Shift+L` anywhere on the DevOps page (or `space w s`, or "DevOps: AWS sign-in" in the palette) signs in to the profile that failed, else the current environment's; the Sign in button shows the keys. When anything on the page failed because the SSO session is gone (an `aws sso login --profile X` hint, or an SSO token error from a cluster), a bar above the view says so with **Sign in**. It opens the temp tab with PowerShell 7 (`pwsh`) started in `devops.sign_in_dir` (your home folder when unset) and `aws sso login --profile X` typed but not run: press Enter. The profile is read from the hint (profile-name characters only), else the environment's. Leaving the tab closes it and fetches the page again. The terminal is a `terminal.open` with target `local`, which only the app window may open, type into, resize or close: the API, agents and chats are refused.

**Kubernetes**

- A table of the environment's pods: namespace, name, ready, status, restarts, age and node. Stuck statuses (`CrashLoopBackOff`, `Pending`, a running pod that is not ready) show in red.
- A filter box matches every typed word against context, namespace, name, status and node.
- It refreshes every `devops.refresh_secs` seconds (default 15) while this view is on screen.
- Click a pod to open its detail below: container states and images, recent events, and the last 100 log lines of each container.
- With no environment that names a context, it reads kubectl's current context.

**Logs**

1. Type text or a trace id, set the minutes to look back, and tick log groups of the environment (none ticked means all).
2. Pick **Insights** (one Logs Insights query) or **Filter** (`FilterLogEvents` per log group, plain phrase match).
3. Press **Search** or Enter.

- Every group's lines join into one timeline, oldest first.
- A side list shows the trace ids found, most lines first. Click one, or a trace id on any line, to see every line for that trace. **Back to results** returns.
- An expired SSO sign-in shows the error with the command to run: `aws sso login --profile <profile>`. pabrica never signs in for you.

**AWS**

- The environment's profile and region, and whether the sign-in works now: one `DescribeLogGroups` call with a limit of 1.
- When it fails, the error with `aws sso login --profile <profile>`.
- Each log group with how long ago it last got an event (`DescribeLogStreams`, newest stream first, one result). **Check again** reruns both.

**Dashboards**

- A tab per dashboard, then **New dashboard**. Its name box renames it (Enter or leaving the box saves).
- On Kubernetes or Logs, **Save to <dashboard>** adds the current filter or search as a panel to the dashboard shown last (or a new one). A panel is saved without its environment or log groups.
- A dashboard runs every panel against the environment picked: a pods panel shows a count of unhealthy pods and the first 40 rows; a logs panel shows the newest 40 lines. **Remove** drops a panel; **Delete dashboard** drops it all.
- Prometheus dashboards are parked (`later.md`); `prometheus_url` on an environment is kept for them and read by nothing yet.

**PagerDuty**

- Not per environment. The incidents from `incident.list`: status, urgency, service, number and title, age.
- **Acknowledge** and **Resolve** send `incident.set_status`, which only the window may call. **Open row** opens the incident's board row.

## On demand

Nothing runs until a view is on screen, and only that view's calls run: pods (and their timer) for Kubernetes, the sign-in check for AWS, `incident.list` for PagerDuty, the panels of the dashboard shown. Logs wait for Search. Returning after 30 s or more rereads the environments and fetches again. The status bar's AWS and Kubernetes lights come from these calls only.

## Environments

`devops.environments` in the config, edited as cards in Settings → DevOps:

```yaml
devops:
  environments:
    - name: integration
      kube: { context: int-cluster, namespaces: [doors] }
      aws: { profile: int-readonly, region: ap-southeast-2 }
      log_groups: [/ecs/doors-api]
      prometheus_url: http://prometheus.integration:9090   # optional, unused yet
```

**Old configs.** `devops.kube_contexts` and `devops.cloudwatch.sources` still load. Each source becomes an environment of its name; a context joins the environment of the same name (or the only one, when there is one context and one source), else becomes its own. The config shows a note, and the next save writes `environments` in their place (`migrate_raw` in `pabrica-config`).

## Engine and API

| Method | Does |
|---|---|
| `devops.pods {filter}` | Pods for an environment (`filter.env`), a context, a namespace and a label selector, or every environment |
| `devops.pod {context, namespace, name, tail}` | One pod's detail; the context must belong to an environment |
| `devops.logs.query {sources, groups, filter, minutes, end, mode, limit}` | Merged timeline plus trace groups. `sources` names environments, `groups` narrows their log groups |
| `devops.trace {id, query}` | Every line for one trace id |
| `devops.aws {env}` | The environment's sign-in state and each log group's last event |

All five are read-only, so agents may call them through `pabrica api`. A failing context, environment or group becomes an `errors` line; the rest still answers.

**Status bar lights.** Each call records one health line per environment touched: `k8s:<environment>` and `aws:<environment>` (a context no environment names keeps `k8s:<context>`). Hover shows each with its error.

## How it reads

- **Kubernetes**: kube-rs with `k8s-openapi`, loading `~/.kube/config` (or `KUBECONFIG`) per context. `aws sso login` alone is enough when the kubeconfig's exec plugin uses the aws CLI.
- **CloudWatch**: the official AWS SDK for Rust (`aws-config` with SSO, `aws-sdk-cloudwatchlogs`). Insights polls each second for up to 60 s.
- **Trace ids**: the configured `trace_field`, else `traceId`, `trace_id`, `@xrayTraceId`, `X-Amzn-Trace-Id`, read from Insights fields or a JSON message. Failing that, any X-Ray id (`1-xxxxxxxx-…`) in the text. `Root=…;Parent=…` headers reduce to the root id, so ALB and Lambda lines join.
- **No secrets in config**: `devops.*` holds names only. Credentials stay in the kubeconfig and `~/.aws`.

## Tests

Canned pod, event and Insights JSON behind the `KubeApi` and `LogsApi` traits. No test reaches a cluster or AWS. Config migration (`old_contexts_and_sources_read_as_environments`, `old_devops_keys_load_as_environments_and_the_next_save_rewrites_them`), environment scoping (`a_query_reads_only_the_picked_environment_and_groups`, `dashboard_panels_run_against_the_picked_environment`), the AWS view (`aws_status_shows_sign_in_and_each_groups_last_event`) and routing (`a_devops_route_takes_a_view_and_reads_without_one`, `every_devops_view_is_in_the_page_menu_and_so_the_palette`).

## Status

Done: engine commands, page, dashboards, config, and Settings → DevOps (2026-12-20).

Views and environments (2026-12-20): the sidebar submenu, routable views, shared environments with the switcher, the AWS and PagerDuty views, migration of the old keys, and status bar ids per environment. CloudWatch alarms were left out of the AWS view.

Error codes (2026-12-20): a blank trace id is `invalid_params`; no environment with log groups, an unknown environment in `devops.aws`, a context missing from the kubeconfig ("No context named dev in your kubeconfig") and a missing pod are `not_found`; other Kubernetes and AWS failures stay `remote`. kube's raw `Output { .. }` and `Status` dumps are dropped; a failed sign-in command keeps only its stderr.
