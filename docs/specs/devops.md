# DevOps page

## What it does

The DevOps page reads your environments (such as integration and staging): their Kubernetes pods, CloudWatch logs, AWS sign-in, saved dashboards, and PagerDuty incidents. It only reads, except Acknowledge and Resolve on an incident. Open it from the sidebar, `Alt+D`, or `Space d` in vim style.

## Views

While the page is open, the sidebar shows a submenu under DevOps, styled like Board's: **Dashboards**, **Logs**, **AWS**, **Kubernetes**, **PagerDuty**. Each is a route (`{"type":"devops","target":"logs"}`), so the sidebar, the palette ("DevOps: Logs"), `Space m l` on the page, back and forward, and `app.navigate` all reach it. The page remembers the last view in `devops.view`; a route with no view reopens it.

The **Logs** entry and `Ctrl+2` show DevOps's own Logs view, below. The top-level Logs page (`docs/specs/logs.md`) is a separate place; neither opens the other.

**Environment switcher.** The top bar shows `DevOps / <view>`, then the environments as buttons, on every view. The one picked is saved in `devops.environment`; a name that no longer exists falls back to the first. Switching clears what the old environment showed and fetches the view again.

**Regions.** An environment can list `regions`, each with a short `name` (such as `AU`), an AWS `region` and a kubeconfig `context`. The top bar then adds one button per region after the environments, saved in `devops.region` (falls back to the first). The engine treats each region as its own target named `<environment>/<region>`, such as `integration/US`, with that region and cluster in place of the environment's; profile, namespaces and log groups are shared. The status bar lights use the same names (`k8s:integration/US`). Settings → DevOps does not edit regions yet; edit `config.yaml`.

**AWS sign-in.** `Ctrl+Shift+L` anywhere on the DevOps page (or `space m s`, or "DevOps: AWS sign-in" in the palette) signs in to the profile that failed, else the current environment's; the Sign in button shows the keys. When anything on the page failed because the SSO session is gone (an `aws sso login --profile X` hint, or an SSO token error from a cluster), a bar above the view says so with **Sign in**. It opens the temp tab with PowerShell 7 (`pwsh`) started in `devops.sign_in_dir` (your home folder when unset) and `aws sso login --profile X` typed but not run: press Enter. The profile is read from the hint (profile-name characters only), else the environment's. Leaving the tab closes it and fetches the page again. The terminal is a `terminal.open` with target `local`, which only the app window may open, type into, resize or close: the API, agents and chats are refused.

**Keys.** Every DevOps key has a modifier, or is F5 or Esc, or works only outside a text box (`/`, `t`, the reading cursor), so typing in a filter is never taken. Buttons show their key.

| Keys | Does |
|---|---|
| `Ctrl+1` to `Ctrl+5` | Dashboards, Logs, AWS, Kubernetes, PagerDuty (shown in the sidebar) |
| `Ctrl+PgDn` / `Ctrl+PgUp` | Next / previous kind on Kubernetes, dashboard on Dashboards |
| `Alt+E` / `Alt+Shift+E` | Next / previous environment |
| `Alt+R` / `Alt+Shift+R` | Next / previous region |
| `Ctrl+F` | Focus the view's text box: the Kubernetes filter, the log search, the dashboard name |
| `F5` | Refresh the view (on Logs, run the search) |
| `Esc` | Leave a text box (it keeps its text), else close the pod pane, or leave a trace; else the shell's Esc |
| `t` | Focus the pod table (Kubernetes); also `space m t` |
| `j` / `k` (in the table) | Select the next / previous row; nothing opens |
| `Enter` (in the table) | Open the pod, or open or shut the service, as a click does |
| `l` / `h` (in the table) | Open / shut the selected row; `l` on a pod opens it |
| `Esc` (in the table) | Back to the page |
| `Alt+C` | Columns menu (Kubernetes). It takes the keys: arrows move, Space or Enter shows or hides the column. |
| `Alt+A` | Favourites or All (Kubernetes) |
| `Alt+F` | Follow the pod log again |
| `Alt+M` | Insights or Filter mode (Logs) |
| `Ctrl+Enter` | Search (Logs) |
| `Ctrl+S` | Save the dashboard in the editor (Manage) |
| `Ctrl+N` / `Ctrl+Shift+Delete` | New dashboard / delete the one on screen (asks first) |
| `j` / `k`, `d` / `u`, `g g` / `G`, `PgDn` / `PgUp` | Scroll what shows: a dashboard, Manage, the dashboard editor, AWS, a runbook. In a log they move its cursor, and a line taller than the pane scrolls to its end first. `PgDn` and `PgUp` work from a text box too |
| `Ctrl+E` | Manage dashboards; on the other views, the DevOps settings |
| `Alt+Y` / `Ctrl+N` / `Ctrl+Shift+O` | In Manage: new Prometheus dashboard, new log dashboard, open the folder |
| `Ctrl+S` / `Ctrl+N` / `Esc` | In the dashboard editor: save, add a panel, cancel |
| `Alt+N` / `Alt+O` | On a Prometheus dashboard: pick the time range, pick the auto refresh |
| `Alt+,` / `Alt+.` / `Alt+Z` | Move back or forward by the range, zoom out |
| `Alt+U` / `Shift+F5` | UTC or local time, reload the dashboard files |
| `Enter` / `t` | In log lines: the trace of the line with the cursor, or a list of the traces found |
| `s` / `*` | On Kubernetes: a list of the columns to sort by, or a list to star the row or its namespace |
| `f` / `Shift+F` | On a Prometheus chart: show only one line of the legend, or add and remove one |
| `Alt+X` | Open the pod in a tab |
| `Alt+I` | In an open pod: the keys go to its details, and back to its log (`Esc` too). The part with the keys has a coloured line and name, and `j` / `k` and the other scroll keys move that part. The same in the tab of the pod |
| `Tab` | A long form scrolls to the control that gets the keys: Manage, the dashboard editor, a log dashboard, the incidents (`tab_scroll.rs`) |
| `Ctrl+O` | Open PagerDuty |
| `Ctrl+Shift+L` | AWS sign-in |

**Kubernetes**

- **Kinds.** Buttons at the top pick Pods, Deployments, Services, Ingresses, CronJobs or Jobs (saved in `devops.kube.kind`).
- **Table.** gpui-component's `DataTable`: drag a column edge to resize it, click a header to sort (again for the other way, a third time for none). Widths are saved per kind in `devops.kube.columns.<kind>.widths`.
- **Columns.** The Columns menu shows or hides each column but the star and Name, saved in `devops.kube.columns.<kind>.hidden`. Context is hidden until shown.
- **Filter.** Plain words match any column. `column:value` matches one column, by its key or name or the start of one (`status:crash`, `ns:doors`, `node:ip-10`). Right-click a row for "Only status CrashLoopBackOff" and the like, which adds the term.
- **Favourites.** Click a row's star, or Star in its right-click menu. A pod is starred by what made it (`doors-api` for `doors-api-7d9c5b6f4-abcde`, `db` for `db-0`), so new pods still match; other kinds by their name. Any kind matches a star of the same namespace and name, so starring a deployment also stars its pods and service when they share the name. Once any exist, **★ Favourites** shows only them and **All** shows everything (`devops.kube.show_all`). Click the star column's header to sort starred rows first, again for last, a third time for none. Stars match wildcards too (`name: doors-*` in `devops.kube.favourites`, `*` for any run of characters), and a pod star saved with a full pod name before stars took the base name now matches that pod's replacements; clicking it removes that old star. The star's tooltip says what it covers, such as `doors-api-*` (2026-12-21). Tests: `old_full_name_stars_and_wildcards_match_replaced_pods`.
- **Red rows.** A crashing pod's whole row is red: `CrashLoopBackOff`, `Error`, `OOMKilled`, `ImagePullBackOff`, `ErrImagePull`, `CreateContainerConfigError` and the like, `Failed`, or running but not ready after restarts. A starting pod (`Pending`, not ready with no restarts) is not. A deployment with fewer ready replicas than wanted, or a failed job, shows in amber.
- **Pods under a service, deployment or job.** Click one to expand it: its pods (those whose labels its selector matches, in its cluster and namespace) show under it, one row each. A pod row shows its values where the parent's column has one, and its status in the first column that has none.
- **Pod pane.** Click a pod to open it in a pane on the right; drag the divider to resize it (`devops.kube.detail_width`). It shows containers and recent events, then the log.
- **Containers.** A container that ended with an error or cannot start is red. One that ran to its end ("Completed"), as in a job, is not (`ContainerStatus::is_bad`).
- **Log.** Every log on screen is tailed live: the last 300 lines of each container, then every 2 seconds only newer lines (`devops.pod_logs` with `since`). It stops when the pane closes or the view changes, and keeps the last 3,000 lines. Lines use JetBrains Mono (the terminal's font) with times, levels, `key=value` and JSON keys, strings and numbers coloured; error lines are tinted. Scrolling up pauses following; scrolling back to the end or **Follow** resumes it.
- It refreshes every `devops.refresh_secs` seconds (default 15) only while this view is on screen: not on another page, another DevOps view, or behind a web, terminal or temporary tab. The open pod's log tails on the same rule.
- With no environment that names a context, it reads kubectl's current context.
- Kubernetes no longer saves to a dashboard. Pods panels saved before still run on the Dashboards view.

**Logs**

1. Type text or a trace id, set the minutes to look back, and tick log groups of the environment (none ticked means all).
2. Pick **Insights** (one Logs Insights query) or **Filter** (`FilterLogEvents` per log group, plain phrase match).
3. Press **Search** or Enter.

- Every group's lines join into one timeline, oldest first.
- A side list shows the trace ids found, most lines first. Click one, or a trace id on any line, to see every line for that trace. **Back to results** returns.
- An expired SSO sign-in shows the error with the command to run: `aws sso login --profile <profile>`. pabrica never signs in for you.
- **Live** (`Alt+F`, off until you turn it on, 2026-12-24): it searches, then adds new lines every 5 seconds while the view is on screen. It reads with `FilterLogEvents`, which AWS does not bill, also when the search was an Insights one. On the newest line the cursor goes with the new ones. On another line nothing moves. It keeps the newest 2,000 lines. `Alt+F` again, another environment or a failed search ends it. Away from the page for over 2 minutes, it searches again.
- **Copy link** (`y`, or **Copy CloudWatch link** in the menu of a line) copies the AWS console link of the line with the cursor: its region, group and stream, from that line on. The Filter mode and Live also know the id of the line, so the console marks it. Insights gives no id.

**AWS**

- The environment's profile and region, and whether the sign-in works now: one `DescribeLogGroups` call with a limit of 1.
- When it fails, the error with `aws sso login --profile <profile>`.
- Each log group with how long ago it last got an event (`DescribeLogStreams`, newest stream first, one result). **Check again** reruns both.

**Dashboards**

- A tab per dashboard, then **New dashboard** and **Manage**. Its name box renames it (Enter or leaving the box saves).
- Log dashboards are files too (2026-12-22): `kind: logs` YAML files in `<config>/dashboards/`, beside the Prometheus ones (`load_log_dashboards`, `save_log_dashboard`). The old `devops.dashboards` list still loads; the page writes each entry to its own file once (`migrate_log_dashboards`) and empties the list.
- A dashboard runs every panel against the environment picked: a pods panel shows a count of unhealthy pods and the first 40 rows; a logs panel shows the newest 40 lines. **Remove** drops a panel; **Delete dashboard** drops it all.
- Prometheus dashboards: see below.

**Manage dashboards (2026-12-22).** The gear next to "DevOps / Dashboards" (or **Manage** in the tab bar) opens a panel in place of the dashboard; on the other views the gear still opens Settings → DevOps. Esc or **Done** closes it. Closing a dashboard form with edits asks first (2026-12-23).

- It lists every log and Prometheus dashboard. Its title box renames it (Enter or leaving the box saves to the file).
- **Up** and **Down** reorder within each kind. The order is kept as file names in `devops.dashboard_order`; files it does not name follow by name.
- **Delete** asks first, then moves the file to `<data>/backups/deleted-dashboards/`.
- **New Prometheus dashboard** writes `new-dashboard.yaml` with one panel and opens it in the form; **New log dashboard** adds one as Ctrl+N does.
- **Edit** opens a Prometheus dashboard's form: title, default range and refresh, and per panel its title, type, unit, width and query, with Up, Down, Remove and **Add panel**. **Save** checks the dashboard as a file read would and writes it back (`save_dashboard`), keeping the file's leading `#` comment lines; an error shows above the form and leaves the file alone. Other comments are lost on save.
- Settings → DevOps keeps its list of every file (both kinds), with Open file and Delete.

**PagerDuty**

- Not per environment. The incidents from `incident.list`: status, urgency, service, number and title, age.
- **Acknowledge** and **Resolve** send `incident.set_status`, which only the window may call.
- **Others are on call, so a key acts only on the incident it was drawn on (2026-12-23).** The cursor keeps the incident's id, so a list that loads again never puts it on another one, and the list scrolls to it. When the incident is out of view, or its status changed since it was drawn, the first press only shows it.
- **Resolve asks first**, by key and by click, and names the incident. `Alt+R` answers. After it nothing is selected, so a second `Ctrl+Shift+R` does nothing. Acknowledge does not ask.
- These are the only actions on the page that change something outside pabrica: pods, logs and AWS only read. Tests: `devops/incidents_tests.rs`.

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
  kube:                       # what the Kubernetes view remembers
    kind: services
    show_all: false
    favourites: [{ namespace: doors, name: doors-api }]
    columns: { pods: { hidden: [context, node], widths: { name: 320 } } }
    detail_width: 560
```

**Old configs.** `devops.kube_contexts` and `devops.cloudwatch.sources` still load. Each source becomes an environment of its name; a context joins the environment of the same name (or the only one, when there is one context and one source), else becomes its own. The config shows a note, and the next save writes `environments` in their place (`migrate_raw` in `pabrica-config`).

## Prometheus dashboards (2026-12-22)

Grafana-style dashboards read from Prometheus, on the Dashboards view next to the log dashboards.

- **Tabs:** one per file, with a chart icon, after the log dashboard tabs. Ctrl+PgUp/PgDn cycles through both kinds. A broken file's tab shows its error.
- **Panels:** a 12-column grid. A `timeseries` panel draws up to 10 series on one shared scale, with a legend; a `stat` shows the first series' latest value; a `table` lists each series' latest value. Values are shortened (`1.23k`, `753.52M`).
- **The amount behind a percentage (2026-12-24):** a timeseries panel can have a `usage` query and a `usage_unit` (`bytes` or `cores`). Hovering then shows `62%, 1.2 of 2 GiB` for each line. A usage series belongs to the line whose legend is its name, or its name and then a note in brackets, such as `doors-api (% of its limit)`. The box lists every line at that time, and all lines share one time axis. Tests: `hovering_says_how_much_of_what`, `usage_goes_to_the_line_whose_name_it_has`.
- **Percentages (2026-12-23):** a panel with `unit: "%"` shows `45%`, and its chart runs from 0 to 100, or higher when a value does. The query gives 0 to 100. Test: `a_percentage_reads_45_and_its_axis_runs_from_0_to_100`.
- **Time picker, as in Grafana:** presets from the last 5 minutes to the last 30 days; `<` and `>` move by the range's length; Zoom out doubles it; the custom box takes `45m`, `09:00 to 12:30`, `2026-12-21 22:00 to 2026-12-22 02:00` or `14:00 to now`. A range up to now follows now; a fixed one stays put. Stat and table panels show the value at the range's end.
- **Auto refresh:** Off, 5s to 1h. The Refresh button runs every query at once. The picker's range and refresh last until another dashboard is picked, which starts from its file's `range` and `refresh_secs`; they are not saved to the file.
- **Reload files** reads the folder again after an edit.
- **Local time or UTC (2026-12-22):** the toolbar's **Local time** / **UTC** button switches every chart's time labels, the hover tooltip (date and time to the second), the range label and the custom range box, which reads its times in the clock shown. UTC labels end in `UTC`. The pick is kept in `devops.utc`.
- **Legend filter (2026-12-22):** click a series in a timeseries legend to show only that line; click it again, or press Esc, to show them all. Ctrl+click adds or removes one line. Hidden lines dim in the legend, lines keep their colours, and the scale fits what shows. The pick lasts until another dashboard is picked.
- **One dashboard for every environment:** the environment picked in the page header supplies the Prometheus server, and `$environment` in a query becomes its name (`namespace="commandcentre-$environment"`). Switching environment runs the queries again. A file's `environment` pins it to one instead.
- **A Prometheus-only environment** (no kube context on it or its regions, no AWS profile, no log groups; `Environment::prometheus_only`), such as production, reaches no cluster and no AWS account: Kubernetes says it has no context, and `devops.aws` answers without probing the default AWS credentials. Its chip is enabled on Dashboards only and disabled with a tooltip on the other views; Alt+E skips it there, and leaving Dashboards while it is picked moves to the first usable environment.
- **Per region:** a region may carry its own `prometheus_url`, for a cluster with a server of its own. The integration, staging and production servers each cover AU and US, so they sit on the environment. `metrics.query` gets the picked target (`production/AU`) and reads `by_region()`, falling back to the environment's address. `$environment` stays the bare name. A target with no address says so on each panel.
- **PagerDuty** shows no environment or region chips: it is one account for all of them.

- **Data source:** each environment's `prometheus_url`. When the keystore holds `prometheus:<target>` (`prometheus:production/AU`) or else `prometheus:<environment>`, `metrics.query` sends it as a bearer token, and only to an `https` address or this machine. The servers in use today are open on the VPN, so most environments need none.
- **Files:** one YAML file per dashboard in `<config>/dashboards/` (`Paths::dashboards_dir`), so they can be edited by hand, kept in git and backed up with chezmoi. `load_dashboards` reads them in name order; a broken file gives an error that starts with its name.
- **Client:** `pabrica_integrations::prometheus::PromClient` runs instant and range PromQL queries through the crate's own transport, so `network.proxy` and private CAs apply. A token needs an `https` address, except on this machine.

```yaml
title: API health
environment: staging        # optional pin; else the one picked in the page header
range: 6h                   # s, m, h, d or w; default 1h
refresh_secs: 30            # 0: no refresh (default)
panels:
  - title: Requests per second
    query: sum(rate(http_requests_total[5m])) by (status)
    unit: req/s
  - title: Error rate
    type: stat              # timeseries (default), stat or table
    query: sum(rate(http_requests_total{status=~"5.."}[5m]))
    width: 3                # columns out of 12; default 6
```

**Decisions:**

- **Own client, not `prometheus-http-query`.** There is no official Rust client. The third-party one is current, but it needs its own reqwest client, which would skip `network.proxy`, private CAs and the test fakes. The API is two GET calls.
- **No Grafana import for now.** Grafana's JSON model carries layout, plugins and templating that the three panel kinds do not use. A copy of each panel's `expr` into a file is quick by hand.
- **Log dashboards moved to files, not the other way round.** The old `devops.dashboards` list becomes `kind: logs` files beside the Prometheus ones, so every dashboard is a file to edit, keep in git and back up. The config key still reads, so an old config loads.

- **Engine command:** `metrics.query {env, query, range_secs, step_secs}` runs one panel's query off the engine loop and returns `MetricSeries` (legend and `(ms, value)` points, `NaN` and infinities left out). `range_secs` 0 is an instant query.

Done since: the keystore token and moving the old list to files (2026-12-22).

## Engine and API

| Method | Does |
|---|---|
| `devops.pods {filter}` | Pods for an environment (`filter.env`), a context, a namespace and a label selector, or every environment |
| `devops.pod {context, namespace, name, tail}` | One pod's detail; the context must belong to an environment |
| `devops.logs {sources, groups, filter, minutes, end, mode, limit}` | Merged timeline plus trace groups. `sources` names environments, `groups` narrows their log groups |
| `devops.trace {id, query}` | Every line for one trace id |
| `devops.aws {env}` | The environment's sign-in state and each log group's last event |
| `metrics.query {env, query, range_secs, step_secs}` | One Prometheus dashboard panel's series |
| `devops.resources {kind, filter}` | Deployments, services, ingresses, cronjobs or jobs, scoped like `devops.pods`, each with the selector that picks its pods |
| `devops.pod_logs {context, namespace, name, container, since, tail}` | A pod's log lines with times, oldest first; with `since`, only newer lines. The context must belong to an environment |

All seven are read-only, so agents may call them through `pabrica api`. A failing context, environment or group becomes an `errors` line; the rest still answers.

**Status bar lights.** Each call records one health line per environment touched: `k8s:<environment>` and `aws:<environment>` (a context no environment names keeps `k8s:<context>`). Hover shows each with its error.

## How it reads

- **Kubernetes**: kube-rs with `k8s-openapi`, loading `~/.kube/config` (or `KUBECONFIG`) per context. `aws sso login` alone is enough when the kubeconfig's exec plugin uses the aws CLI.
- **CloudWatch**: the official AWS SDK for Rust (`aws-config` with SSO, `aws-sdk-cloudwatchlogs`). Insights polls each second for up to 60 s.
- **Trace ids**: the configured `trace_field`, else `traceId`, `trace_id`, `@xrayTraceId`, `X-Amzn-Trace-Id`, read from Insights fields or a JSON message. Failing that, any X-Ray id (`1-xxxxxxxx-…`) in the text. `Root=…;Parent=…` headers reduce to the root id, so ALB and Lambda lines join.
- **No secrets in config**: `devops.*` holds names only. Credentials stay in the kubeconfig and `~/.aws`.
- **Demo profile (2026-12-22)**: `Devops::demo` (`devops/demo.rs`) answers from the test fixtures, with log lines placed in the asked window and two sharing a trace id. A search keeps only the lines that match, in both modes. The crash-looping `alarms-worker` pod's log ends in a panic that says why: it cannot reach its queue. The demo config seeds one `demo` environment with its two log groups starred, and the first start seeds one open PagerDuty incident about that worker. The demo never reads the real kubeconfig or `~/.aws`. Tests: `the_demo_backends_answer_without_a_cluster_or_aws`, `an_insights_search_keeps_only_the_lines_that_match`, `the_crashing_pods_log_says_why_it_crashed`, `first_run_seeds_a_paused_opus_only_board_once`.

## Tests

Canned pod, event and Insights JSON behind the `KubeApi` and `LogsApi` traits. No test reaches a cluster or AWS. Config migration (`old_contexts_and_sources_read_as_environments`, `old_devops_keys_load_as_environments_and_the_next_save_rewrites_them`), environment scoping (`a_query_reads_only_the_picked_environment_and_groups`, `dashboard_panels_run_against_the_picked_environment`), the AWS view (`aws_status_shows_sign_in_and_each_groups_last_event`) and routing (`a_devops_route_takes_a_view_and_reads_without_one`, `every_devops_view_is_in_the_page_menu_and_so_the_palette`).

## Status
- **The pod log draws only the lines in view (2026-12-24):** `devops/pod_log.rs` keeps up to 3,000 lines in gpui's `list`, because lines wrap to different heights. The cursor is a line number, so it is on the same line after old lines drop off the top. It is on the newest line while the log follows. A drag selects over the lines in view. **Copy whole log** copies all of them. Tests: `devops::pod_log_tests`.
- **Select and copy (2026-12-21):** read-only text selects with the mouse and `Ctrl+C` copies it: pod log lines (colours kept), the pod title, container names, states and images, events, CloudWatch lines (source and message), the trace title, AWS profile, region and log groups, PagerDuty service and title, and every error. Drag across lines selects them all. Right-click copies where selection is awkward: a pod log line (**Copy line**, **Copy whole log**), a CloudWatch line (**Copy message**, **Copy line**, **Copy trace id**, **Copy all lines**), a trace in the list, a container, a Kubernetes table row (**Copy name**, **Copy row**, tab-separated), a dashboard pod row and a PagerDuty incident (**Copy title**, **Copy incident id**, **Copy link**). Text runs are gpui-base's `SelectableText`. Tests: `copy::tests`. Left: table cells and buttons do not select (a drag there would fight the row click), and there is no copy button on hover.
- **Pod pane dock (2026-12-21):** the pod pane docks right of the table or below it. **Dock at bottom** / **Dock right** on its header, or `Alt+D`, moves it. The choice is kept in `devops.kube.detail_bottom`, and the bottom height in `detail_height` beside `detail_width`. **Drag (2026-12-22):** drag the header (`devops::DragPod`) and drop zones appear: **Dock right**, **Dock at bottom** and **Open in a tab** over the table, plus the tab strip, which shows during the drag. `DevopsPage::dock_pod` does the move. Test: `dropping_the_pod_header_docks_it_or_opens_a_tab`.

- **`/` focuses the filter (2026-12-21):** on Kubernetes and Logs (and a dashboard's name), unless a box already has the keys. Ctrl+F still works.
- **Names in the boxes (2026-12-24):** the Kubernetes filter, the log search, the time range and the name of a dashboard have their name inside the box, so you still see it once the box is filled (`form_frame::named_box`). Test: `a_filled_filter_box_on_devops_still_shows_its_name`.
- **Keyboard only (2026-12-21):** Esc leaves the filter and the other text boxes (before, `/` was a trap), and `t` puts the keys on the pod table, where j, k, Enter, l, h and Esc work. Arrow keys in the table now only move the selection, as j and k do; a click still opens. Keystroke test: `the_filter_and_the_pod_table_work_by_key`.
- **PagerDuty keys (2026-12-21):** Alt+↓/↑ selects an incident (highlighted; none is at first), Ctrl+Shift+A acknowledges it, Ctrl+Shift+R asks to resolve it; the selected row's buttons show the keys. Test: `keys_only_take_the_steps_the_buttons_offer`.
Done: engine commands, page, dashboards, config, and Settings → DevOps (2026-12-20).

Views and environments (2026-12-20): the sidebar submenu, routable views, shared environments with the switcher, the AWS and PagerDuty views, migration of the old keys, and status bar ids per environment. CloudWatch alarms were left out of the AWS view.

Error codes (2026-12-20): a blank trace id is `invalid_params`; no environment with log groups, an unknown environment in `devops.aws`, a context missing from the kubeconfig ("No context named dev in your kubeconfig") and a missing pod are `not_found`; other Kubernetes and AWS failures stay `remote`. kube's raw `Output { .. }` and `Status` dumps are dropped; a failed sign-in command keeps only its stderr.

Kubernetes overhaul (2026-12-20): kinds (deployments, services, ingresses, cron jobs, jobs) through `devops.resources`; a `DataTable` with resizable, sortable columns, a Columns menu and `column:value` filters; favourites with a Favourites / All switch; whole red rows for crashing pods; services, deployments and jobs expand to their pods; the pod pane on the right with a draggable divider; a live log tail through `devops.pod_logs`, in JetBrains Mono with colours. Save to dashboard left Kubernetes. Tests: `other_kinds_read_like_kubectl_get`, `pod_logs_read_times_and_keep_only_lines_after_since`, `a_service_with_two_replicas_expands_to_its_two_pods`, `favourites_match_new_pods_of_the_same_deployment`, `crashing_pods_are_told_apart_from_starting_ones`, `column_filters_and_sorting`, `the_kubernetes_view_round_trips_and_favourites_toggle`, the highlighter's tests and `a_service_expands_to_its_pods_and_a_pod_opens_its_pane` (draws the view). Left: the log tail polls every 2 s rather than streaming with `follow`; cron jobs do not expand to their jobs.
- **Pod pane in an app tab (2026-12-21):** the pod pane's **In a tab** button moves it into an app tab of its own (`Pod: <ns> / <name>`, `devops::PodTab`), which the DevOps page still draws, so the live log keeps running; the table then takes the page. Closing the tab docks the pod again. Not remembered between runs. Test: `the_pod_pane_moves_to_a_tab_and_docks_again_when_it_closes`.
- **Edit a star's pattern (2026-12-21):** a starred row's right-click menu has **Edit star pattern…**: a dialog with the pattern (`doors-api-*`), Enter saves it as the star's name (`KubeView::set_favourite_pattern`), a blank one is ignored.
- **Small windows (2026-12-23):** an incident's buttons take a second line, so its title is read whole. The pod pane's name and buttons do the same, and event times stay on one line. Test: `an_incidents_title_and_the_pod_panes_buttons_fit_the_smallest_window`.
- **The right-click menu by key (2026-12-24):** `Shift+F10`, and `g m` in vim style, open it for the selected incident, the log line with the cursor, the pod log line and the row of the pod table. Where nothing has a cursor it opens a picker instead: first the item, then what to copy (`copy::pick_copies`). That covers the containers of a pod while Details has the keys, and the rows of the log and pod panels on a dashboard or in a runbook. The picker and the mouse menu use one list of copies. For a trace, `T` opens it, and the menu of its lines copies the id. Tests: `the_menu_key_...` and `a_trace_id_is_copied_by_key_from_the_trace` in `devops/`.
- **Menus with boxes (2026-12-24):** the Columns menu is still open after a tick, at the same line, so you can change several. Esc closes it. The web tab menu of a site's keys is a popover of boxes for the same reason. Tests: `space_hides_the_column_at_the_cursor_once_the_config_is_loaded`, `the_menu_with_a_sites_keys_is_still_open_after_a_tick`.
- **Fetches only while open (2026-12-24):** checked for every view and page by `nothing_is_fetched_for_a_page_that_is_not_open`.
- **Runbooks (2026-12-24, `features.runbooks`, off by default):** on the PagerDuty view, an incident that a file in `<config>/runbooks/` matches gets **Open runbook** (`Alt+V` on the selected one). The runbook shows in place of the list (`devops/runbooks.rs`): its text, with chart cells drawn as dashboard panels and logs and pods cells as log dashboard panels. Its cells run when it opens and on `F5`, and can only read. The header says when (`Read at 14:05`). Pod checks for the same namespace share one read. `Alt+V` says why when no runbook can open. `Ctrl+PgUp/PgDn` goes to the others that match, `j` and `k` scroll, `Esc` goes back. A file with a mistake shows its error above the incidents. Acknowledge and Resolve do nothing while a runbook is open. Tests: `devops/runbooks_tests.rs`.
- **Runbook diagrams (2026-12-24):** a `diagram` cell is Mermaid with a check behind each part: `pods`, `prometheus` with a limit, or `alarm`. `devops/health.rs` turns the answers into green, red or grey, and adds a `style` line for each part to the source. Grey is for all that is not known. A line for each check says why. The checks are read with the other cells, and `alarm` follows the list of incidents. `g x` (`devops::PickLink`, also a **Links** button) lists the links and diagrams. The table of checks is in `docs/plans/runbooks.md`. Tests: `devops/health.rs`, `a_diagram_colours_each_part_by_its_check_and_no_check_is_never_green`, `a_diagram_has_a_flow_and_a_check_for_each_part_that_has_one`.
- **Runbooks work as notebooks (2026-12-24):** a cell runs when I press its **Run** button or `Ctrl+Enter`, and shows its result and "Read at" under it. `Alt+Down` and `Alt+Up` select a cell, `Shift+Enter` runs it and goes on, `F5` runs all. `run: open` in the file runs all as it opens. An `ask` cell is a box: its question goes to Claude with the notes and what the cells read, and the answer shows under it. `Alt+J` opens that chat in Ask Claude, where Claude's requests are answered. A `canary` cell shows the last runs of a CloudWatch canary (`devops.canary`). While an incident is open, `canary.rs` in the engine reads the canary of its runbook every minute and tells me when it recovered (`pagerduty.canary_green_runs`, 2) or failed again. With `pagerduty.open_runbook` a new incident opens its runbook by itself, never while I type, with a dialog open or over another runbook. The page is in `devops/notebook.rs`.
