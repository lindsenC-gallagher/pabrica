//! DevOps page types: Kubernetes pods and CloudWatch log lines joined by trace id.
//! See `docs/specs/devops.md`.

use serde::{Deserialize, Serialize};

use crate::ids::Timestamp;

/// Which pods to list. Every field empty means every configured environment, all namespaces.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PodFilter {
    /// An environment from `devops.environments`: its context and namespaces. Wins over `context`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// A kubeconfig context; `None` means every configured environment's context.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// `None` means all namespaces (or the context's configured ones).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// A label selector, as `kubectl -l` takes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
}

/// One pod as `kubectl get pods` shows it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pod {
    pub context: String,
    pub namespace: String,
    pub name: String,
    /// Ready containers over all, e.g. `1/2`.
    pub ready: String,
    /// The phase, or the reason a container is stuck (`CrashLoopBackOff`), or `Terminating`.
    pub status: String,
    pub restarts: u32,
    #[serde(default)]
    pub created: Option<Timestamp>,
    #[serde(default)]
    pub node: Option<String>,
    #[serde(default)]
    pub labels: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PodList {
    pub pods: Vec<Pod>,
    /// One line per context that failed, so the others still show.
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContainerStatus {
    pub name: String,
    pub image: String,
    pub ready: bool,
    pub restarts: u32,
    /// `running`, `waiting` or `terminated`.
    pub state: String,
    #[serde(default)]
    pub reason: Option<String>,
}

impl ContainerStatus {
    /// Whether it needs a look. One that ran to its end, as in a job, does not.
    pub fn is_bad(&self) -> bool {
        self.reason.as_deref() != Some("Completed")
            && (self.reason.is_some() || !self.ready && self.state != "running")
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KubeEvent {
    #[serde(default)]
    pub at: Option<Timestamp>,
    /// `Normal` or `Warning`.
    pub kind: String,
    pub reason: String,
    pub message: String,
    pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PodDetail {
    pub pod: Pod,
    pub containers: Vec<ContainerStatus>,
    pub events: Vec<KubeEvent>,
    /// The last lines of every container's log.
    pub logs: String,
    /// Why a part could not be fetched; the rest still shows.
    #[serde(default)]
    pub errors: Vec<String>,
}

/// How to search CloudWatch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogMode {
    /// One Logs Insights query per source over all its groups.
    #[default]
    Insights,
    /// `filter-log-events` per group: no Insights cost, plain text match.
    Filter,
}

/// A CloudWatch search over one or more configured sources.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogQuery {
    /// Environment names from `devops.environments`; empty means all.
    pub sources: Vec<String>,
    /// Only these log groups of the picked environments; empty means all of them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// Text to look for; empty matches everything.
    pub filter: String,
    /// How far back from `end`.
    pub minutes: u32,
    /// Defaults to now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<Timestamp>,
    /// Start here, in place of `minutes` before `end`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
    pub mode: LogMode,
    /// Most lines per source.
    pub limit: u32,
}

impl Default for LogQuery {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            groups: Vec::new(),
            filter: String::new(),
            minutes: 60,
            end: None,
            since: None,
            mode: LogMode::Insights,
            limit: 500,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    pub at: Timestamp,
    /// The configured source name.
    pub source: String,
    pub group: String,
    #[serde(default)]
    pub stream: Option<String>,
    pub message: String,
    #[serde(default)]
    pub trace: Option<String>,
    /// CloudWatch's id of the event. A Logs Insights query gives none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
}

/// One run of a CloudWatch Synthetics canary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanaryRun {
    /// When it started.
    pub at: Timestamp,
    /// Unset while it runs.
    #[serde(default)]
    pub passed: Option<bool>,
    /// Why it failed, in the words of AWS.
    #[serde(default)]
    pub reason: Option<String>,
}

/// One CloudWatch log group of an environment, from `devops.log_groups`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogGroupInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_bytes: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention_days: Option<i32>,
    /// Starred in `devops.log_stars`: listed first and searched by default.
    #[serde(default)]
    pub starred: bool,
}

/// `logs.set_view`: what the Logs page should show. A field left out keeps what the page has.
/// The page shows each change in its own boxes, so the user sees and can edit it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogsView {
    /// Environment name from `devops.environments`; picks the CloudWatch source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// Log groups to read; empty means the starred ones (else the environment's own list).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<String>>,
    /// How far back from `end`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minutes: Option<u32>,
    /// The end of the range; unset means now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<Timestamp>,
    /// Text CloudWatch matches; empty reads every line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<LogMode>,
    /// Highlight this in the lines read (the page's Find box).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub find: Option<String>,
    /// Follow this request id across the lines read and show its timeline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace: Option<String>,
    /// Only fill the boxes in; by default the page reads at once.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fill_only: bool,
    /// A local log file to open in a tab instead, as Open… does; the other fields are then unused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// `logs.s3_list`: one folder level of an S3 bucket, read with an environment's AWS profile.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct S3List {
    /// Environment from `devops.environments`; gives the AWS profile and region.
    pub env: String,
    pub bucket: String,
    /// Folder or key start, such as `cloudfront/E2ABC.2026-12-22`.
    pub prefix: String,
    /// Only objects last changed at or after this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<Timestamp>,
    /// Only objects last changed at or before this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<Timestamp>,
}

/// One S3 object in a listing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3Object {
    pub key: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<Timestamp>,
}

/// What `logs.s3_list` found: the sub-folders, then the objects, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct S3Listing {
    pub bucket: String,
    pub prefix: String,
    pub region: String,
    pub folders: Vec<String>,
    pub objects: Vec<S3Object>,
    /// More objects than one listing reads; narrow the prefix.
    pub truncated: bool,
}

/// `logs.s3_read`: objects to read and join, gzipped ones unpacked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct S3Read {
    pub env: String,
    pub bucket: String,
    pub keys: Vec<String>,
}

/// The text of the objects read, in key order, and a line for each one that failed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct S3Text {
    pub text: String,
    pub region: String,
    pub objects: u32,
    pub errors: Vec<String>,
}

/// One trace id seen in a result, with where it showed up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceSummary {
    pub id: String,
    pub lines: u32,
    pub groups: Vec<String>,
    pub first: Timestamp,
    pub last: Timestamp,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogResult {
    /// Every source's lines in one timeline, oldest first.
    pub lines: Vec<LogLine>,
    pub traces: Vec<TraceSummary>,
    /// One line per source or group that failed, so the others still show.
    #[serde(default)]
    pub errors: Vec<String>,
}

/// Joins several sources' lines into one timeline, oldest first. Ties keep source order.
pub fn merge_timeline(parts: Vec<Vec<LogLine>>) -> Vec<LogLine> {
    let mut all: Vec<LogLine> = parts.into_iter().flatten().collect();
    all.sort_by_key(|l| l.at);
    all
}

/// Every trace id in `lines`, the one with most lines first, then the newest.
pub fn group_traces(lines: &[LogLine]) -> Vec<TraceSummary> {
    let mut out: Vec<TraceSummary> = Vec::new();
    for l in lines {
        let Some(id) = l.trace.as_deref() else {
            continue;
        };
        match out.iter_mut().find(|t| t.id == id) {
            Some(t) => {
                t.lines += 1;
                t.first = t.first.min(l.at);
                t.last = t.last.max(l.at);
                if !t.groups.contains(&l.group) {
                    t.groups.push(l.group.clone());
                }
            }
            None => out.push(TraceSummary {
                id: id.to_owned(),
                lines: 1,
                groups: vec![l.group.clone()],
                first: l.at,
                last: l.at,
            }),
        }
    }
    out.sort_by(|a, b| b.lines.cmp(&a.lines).then(b.last.cmp(&a.last)));
    out
}

/// The result for `lines`, with its trace groups worked out.
impl LogResult {
    pub fn new(parts: Vec<Vec<LogLine>>, errors: Vec<String>) -> Self {
        let lines = merge_timeline(parts);
        let traces = group_traces(&lines);
        Self {
            lines,
            traces,
            errors,
        }
    }
}

/// A kind of Kubernetes object the Kubernetes view lists.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum KubeKind {
    #[default]
    Pods,
    Deployments,
    Services,
    Ingresses,
    #[serde(rename = "cronjobs")]
    CronJobs,
    Jobs,
}

impl KubeKind {
    pub const ALL: [KubeKind; 6] = [
        KubeKind::Pods,
        KubeKind::Deployments,
        KubeKind::Services,
        KubeKind::Ingresses,
        KubeKind::CronJobs,
        KubeKind::Jobs,
    ];

    pub fn label(self) -> &'static str {
        match self {
            KubeKind::Pods => "Pods",
            KubeKind::Deployments => "Deployments",
            KubeKind::Services => "Services",
            KubeKind::Ingresses => "Ingresses",
            KubeKind::CronJobs => "CronJobs",
            KubeKind::Jobs => "Jobs",
        }
    }

    /// The name used as a config key, as serde writes it.
    pub fn key(self) -> &'static str {
        match self {
            KubeKind::Pods => "pods",
            KubeKind::Deployments => "deployments",
            KubeKind::Services => "services",
            KubeKind::Ingresses => "ingresses",
            KubeKind::CronJobs => "cronjobs",
            KubeKind::Jobs => "jobs",
        }
    }
}

/// One Deployment, Service, Ingress, CronJob or Job as `kubectl get` lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KubeResource {
    pub kind: KubeKind,
    pub context: String,
    pub namespace: String,
    pub name: String,
    #[serde(default)]
    pub created: Option<Timestamp>,
    /// Column values by key, such as `ready`, `type` or `schedule`.
    #[serde(default)]
    pub fields: std::collections::BTreeMap<String, String>,
    /// The labels its pods carry (a Service's selector, a Deployment's or Job's
    /// `matchLabels`); empty means it has no pods of its own.
    #[serde(default)]
    pub selector: std::collections::BTreeMap<String, String>,
    /// Something is wrong, such as fewer ready replicas than wanted or a failed job.
    #[serde(default)]
    pub unhealthy: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ResourceList {
    pub items: Vec<KubeResource>,
    /// One line per context that failed, so the others still show.
    #[serde(default)]
    pub errors: Vec<String>,
}

/// Whether a pod with `labels` is one of the pods `selector` picks. An empty selector picks none.
pub fn selects(
    selector: &std::collections::BTreeMap<String, String>,
    labels: &std::collections::BTreeMap<String, String>,
) -> bool {
    !selector.is_empty() && selector.iter().all(|(k, v)| labels.get(k) == Some(v))
}

/// One line of a container's log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PodLogLine {
    /// When the kubelet wrote it.
    #[serde(default)]
    pub at: Option<Timestamp>,
    pub container: String,
    pub text: String,
}

/// A pod's log lines, oldest first, for a tail that polls with `since`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PodLogs {
    pub lines: Vec<PodLogLine>,
    #[serde(default)]
    pub errors: Vec<String>,
}

/// One view of the DevOps page, as the sidebar lists them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevopsView {
    Dashboards,
    Logs,
    Aws,
    #[default]
    Kubernetes,
    Pagerduty,
}

impl DevopsView {
    pub const ALL: [DevopsView; 5] = [
        DevopsView::Dashboards,
        DevopsView::Logs,
        DevopsView::Aws,
        DevopsView::Kubernetes,
        DevopsView::Pagerduty,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DevopsView::Dashboards => "Dashboards",
            DevopsView::Logs => "Logs",
            DevopsView::Aws => "AWS",
            DevopsView::Kubernetes => "Kubernetes",
            DevopsView::Pagerduty => "PagerDuty",
        }
    }

    /// Whether the environment switcher applies; PagerDuty is not per environment.
    pub fn per_environment(self) -> bool {
        self != DevopsView::Pagerduty
    }
}

/// A PromQL query for a dashboard panel, against one environment's `prometheus_url`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricsQuery {
    pub env: String,
    pub query: String,
    /// How far back to look, in seconds; 0 asks for the latest value only.
    #[serde(default)]
    pub range_secs: u64,
    /// Seconds between points; 0 picks about 200 points over the range.
    #[serde(default)]
    pub step_secs: u32,
    /// Where the range ends, in Unix seconds; unset is now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<i64>,
}

/// One Prometheus series: its legend and `(unix ms, value)` points. `NaN` and infinite points are left out.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MetricSeries {
    pub legend: String,
    pub points: Vec<(i64, f64)>,
}

/// An environment's AWS sign-in and log groups, for the AWS view.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwsStatus {
    pub env: String,
    /// Blank means the aws CLI's default profile or the profile's region.
    pub profile: String,
    pub region: String,
    /// A cheap read worked with this profile.
    pub signed_in: bool,
    /// Why the read failed, with the sign-in command when that is the cause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub groups: Vec<LogGroupStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogGroupStatus {
    pub name: String,
    /// When its newest stream last got an event.
    #[serde(default)]
    pub last_event: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};

    use super::*;

    fn line(secs: i64, group: &str, trace: Option<&str>) -> LogLine {
        LogLine {
            event: None,
            at: Utc.timestamp_opt(1_700_000_000 + secs, 0).unwrap(),
            source: "api".into(),
            group: group.into(),
            stream: None,
            message: format!("{group} at {secs}"),
            trace: trace.map(str::to_owned),
        }
    }

    #[test]
    fn merges_sources_by_time() {
        let a = vec![line(1, "/a", None), line(5, "/a", None)];
        let b = vec![line(3, "/b", None), line(0, "/b", None)];
        let merged = merge_timeline(vec![a, b]);
        let secs: Vec<String> = merged.iter().map(|l| l.message.clone()).collect();
        assert_eq!(secs, ["/b at 0", "/a at 1", "/b at 3", "/a at 5"]);
    }

    #[test]
    fn groups_lines_by_trace() {
        let lines = merge_timeline(vec![
            vec![line(1, "/a", Some("t1")), line(9, "/a", Some("t2"))],
            vec![line(4, "/b", Some("t1")), line(5, "/b", None)],
        ]);
        let traces = group_traces(&lines);
        assert_eq!(traces.len(), 2);
        assert_eq!(traces[0].id, "t1");
        assert_eq!(traces[0].lines, 2);
        assert_eq!(traces[0].groups, ["/a", "/b"]);
        assert_eq!(traces[0].first, lines[0].at);
        assert_eq!(traces[1].id, "t2");
    }

    #[test]
    fn a_selector_picks_pods_with_all_its_labels() {
        let m = |kv: &[(&str, &str)]| {
            kv.iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let sel = m(&[("app", "api")]);
        assert!(selects(
            &sel,
            &m(&[("app", "api"), ("pod-template-hash", "abc")])
        ));
        assert!(!selects(&sel, &m(&[("app", "web")])));
        assert!(!selects(&m(&[]), &m(&[("app", "api")])), "empty picks none");
        assert_eq!(
            serde_json::to_value(KubeKind::CronJobs).unwrap(),
            "cronjobs"
        );
        assert_eq!(KubeKind::CronJobs.key(), "cronjobs");
    }

    #[test]
    fn query_defaults_to_the_last_hour_with_insights() {
        let q: LogQuery = serde_json::from_str("{}").unwrap();
        assert_eq!(q.minutes, 60);
        assert_eq!(q.mode, LogMode::Insights);
        assert!(q.sources.is_empty());
    }
}

#[cfg(test)]
mod container_tests {
    use super::*;

    #[test]
    fn a_container_that_ran_to_its_end_is_not_bad() {
        let c = |state: &str, reason: Option<&str>| ContainerStatus {
            name: "migrate".into(),
            image: String::new(),
            ready: false,
            restarts: 0,
            state: state.into(),
            reason: reason.map(Into::into),
        };
        assert!(!c("terminated", Some("Completed")).is_bad());
        assert!(!c("running", None).is_bad());
        assert!(c("terminated", Some("Error")).is_bad());
        assert!(c("terminated", None).is_bad());
        assert!(c("waiting", Some("CrashLoopBackOff")).is_bad());
    }
}
