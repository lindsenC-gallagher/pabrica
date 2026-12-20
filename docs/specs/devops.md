# DevOps page

## What it does

The DevOps page shows your Kubernetes pods and follows one request through CloudWatch logs from several services. It only reads. Open it from the sidebar, `Alt+D`, or `Space d` in vim style.

## Behaviour the user sees

**Pods tab**

- A table of pods: namespace, name, ready, status, restarts, age and node. Stuck statuses (`CrashLoopBackOff`, `Pending`, a running pod that is not ready) show in red.
- A filter box matches every typed word against context, namespace, name, status and node.
- It refreshes every `devops.refresh_secs` seconds (default 15) while on screen.
- Click a pod to open its detail below: container states and images, recent events, and the last 100 log lines of each container.

**Logs tab**

1. Type text or a trace id, set the minutes to look back, and tick sources (none ticked means all).
2. Pick **Insights** (one Logs Insights query per source) or **Filter** (`FilterLogEvents` per log group, plain phrase match).
3. Press **Search** or Enter.

- Every source's lines join into one timeline, oldest first.
- A side list shows the trace ids found, most lines first. Click one, or a trace id on any line, to see every line for that trace across all groups. **Back to results** returns.
- An expired SSO sign-in shows the error with the command to run: `aws sso login --profile <profile>`. pabrica never signs in for you.

**Dashboards**

- **New dashboard** adds a tab. Its name box renames it (Enter or leaving the box saves).
- On Pods or Logs, **Save to <dashboard>** adds the current filter or search as a panel to the last dashboard opened (or a new one).
- A dashboard runs every panel when opened: a pods panel shows a count of unhealthy pods and the first 40 rows; a logs panel shows the newest 40 lines. **Remove** drops a panel; **Delete dashboard** drops it all.

## Engine and API

| Method | Does |
|---|---|
| `devops.pods {filter}` | Pods for a context, namespace and label selector, or every configured context |
| `devops.pod {context, namespace, name, tail}` | One pod's detail |
| `devops.logs.query {sources, filter, minutes, end, mode, limit}` | Merged timeline plus trace groups |
| `devops.trace {id, query}` | Every line for one trace id |

All four are read-only, so agents may call them through `pabrica api`. A failing context or source becomes an `errors` line; the rest still answers.

## How it reads

- **Kubernetes**: kube-rs with `k8s-openapi`, loading `~/.kube/config` (or `KUBECONFIG`) per context.
- **CloudWatch**: the official AWS SDK for Rust (`aws-config` with SSO, `aws-sdk-cloudwatchlogs`). Insights polls each second for up to 60 s.
- **Trace ids**: the configured `trace_field`, else `traceId`, `trace_id`, `@xrayTraceId`, `X-Amzn-Trace-Id`, read from Insights fields or a JSON message. Failing that, any X-Ray id (`1-xxxxxxxx-…`) in the text. `Root=…;Parent=…` headers reduce to the root id, so ALB and Lambda lines join.
- **No secrets in config**: `devops.*` holds names only. Credentials stay in the kubeconfig and `~/.aws`.

## Tests

Canned pod, event and Insights JSON behind the `KubeApi` and `LogsApi` traits. No test reaches a cluster or AWS.

## Status

Done: engine commands, page, dashboards, config, and Settings → DevOps for contexts, sources, the trace field and the refresh time (2026-12-20). Dashboards are edited on the page.

Error codes (2026-12-20): a blank trace id is `invalid_params`; no CloudWatch sources, a context missing from the kubeconfig ("No context named dev in your kubeconfig") and a missing pod are `not_found`; other Kubernetes and AWS failures stay `remote`. kube's raw `Output { .. }` and `Status` dumps are dropped; a failed sign-in command keeps only its stderr.
