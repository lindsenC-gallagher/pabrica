//! The DevOps page's reads: Kubernetes pods through kube-rs and CloudWatch logs through the
//! AWS SDK. Read-only calls only. See `docs/specs/devops.md`.

#[cfg(feature = "devops")]
mod cloudwatch;
mod demo;
#[cfg(feature = "devops")]
mod kube_api;
mod resources;
mod s3;
#[cfg(feature = "devops")]
mod s3_aws;
#[cfg(test)]
mod tests;
#[cfg(not(feature = "devops"))]
mod unavailable;

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{NaiveDateTime, TimeZone, Utc};
use futures::future::join_all;
use k8s_openapi::api::core::v1::{Event as K8sEvent, Pod as K8sPod};
use pabrica_config::{CloudWatchSource, DevopsConfig, KubeTarget};
use pabrica_core::{
    AwsStatus, ContainerStatus, EngineError, ErrorCode, KubeEvent, KubeKind, LogGroupInfo,
    LogGroupStatus, LogLine, LogMode, LogQuery, LogResult, Pod, PodDetail, PodFilter, PodList,
    PodLogLine, PodLogs, ResourceList, Timestamp,
};

#[cfg(feature = "devops")]
pub use cloudwatch::AwsLogs;
#[cfg(feature = "devops")]
pub use kube_api::KubeClients;
pub use resources::KubeObjects;
pub use s3::{DemoS3, S3Api, S3Page};
#[cfg(feature = "devops")]
pub use s3_aws::AwsS3;

/// Read-only Kubernetes calls, one kubeconfig context at a time.
#[async_trait]
pub trait KubeApi: Send + Sync {
    async fn current_context(&self) -> Result<String, String>;
    async fn pods(
        &self,
        context: &str,
        namespace: Option<&str>,
        selector: Option<&str>,
    ) -> Result<Vec<K8sPod>, String>;
    async fn pod(&self, context: &str, namespace: &str, name: &str) -> Result<K8sPod, String>;
    async fn events(
        &self,
        context: &str,
        namespace: &str,
        name: &str,
    ) -> Result<Vec<K8sEvent>, String>;
    async fn logs(
        &self,
        context: &str,
        namespace: &str,
        name: &str,
        container: &str,
        tail: u32,
    ) -> Result<String, String>;
    /// Objects of `kind`, in one namespace or all.
    async fn resources(
        &self,
        kind: KubeKind,
        context: &str,
        namespace: Option<&str>,
    ) -> Result<KubeObjects, String>;
    /// A container's last `tail` log lines, each led by its RFC 3339 time, from `since` on.
    async fn timed_logs(
        &self,
        context: &str,
        namespace: &str,
        name: &str,
        container: &str,
        since: Option<Timestamp>,
        tail: u32,
    ) -> Result<String, String>;
}

/// One Logs Insights query over a source's groups.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InsightsRequest {
    pub groups: Vec<String>,
    pub query: String,
    pub start_secs: i64,
    pub end_secs: i64,
    pub limit: u32,
}

/// One `filter-log-events` hit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawEvent {
    pub at_ms: i64,
    pub stream: Option<String>,
    pub message: String,
    pub id: Option<String>,
}

/// A row of Insights results: field name and value pairs.
pub type InsightsRow = Vec<(String, String)>;

/// Read-only CloudWatch Logs calls.
#[async_trait]
pub trait LogsApi: Send + Sync {
    async fn insights(
        &self,
        source: &CloudWatchSource,
        req: &InsightsRequest,
    ) -> Result<Vec<InsightsRow>, String>;
    async fn filter(
        &self,
        source: &CloudWatchSource,
        group: &str,
        pattern: Option<&str>,
        start_ms: i64,
        end_ms: i64,
        limit: u32,
    ) -> Result<Vec<RawEvent>, String>;
    /// A cheap read (`DescribeLogGroups`, one result) that fails when the sign-in has run out.
    async fn probe(&self, source: &CloudWatchSource) -> Result<(), String>;
    /// Milliseconds of the newest event in `group`, from its most recent stream.
    async fn last_event(
        &self,
        source: &CloudWatchSource,
        group: &str,
    ) -> Result<Option<i64>, String>;
    /// The last runs of a Synthetics canary, newest first.
    async fn canary_runs(
        &self,
        _: &CloudWatchSource,
        _: &str,
    ) -> Result<Vec<pabrica_core::devops::CanaryRun>, String> {
        Err("canaries cannot be read here".into())
    }
    /// Every log group the source's profile can see (`DescribeLogGroups`, all pages up to a cap).
    async fn groups(&self, source: &CloudWatchSource) -> Result<Vec<LogGroupInfo>, String>;
}

/// The DevOps reads, over swappable backends.
#[derive(Clone)]
pub struct Devops {
    kube: Arc<dyn KubeApi>,
    logs: Arc<dyn LogsApi>,
    s3: Arc<dyn S3Api>,
    /// Outcome of each cluster or source touched since the last [`Devops::take_checks`].
    checks: Arc<std::sync::Mutex<Vec<Check>>>,
}

/// Whether one Kubernetes context (`k8s:<context>`) or CloudWatch source (`aws:<source>`)
/// answered, for the status bar lights. Only made when a `devops.*` call runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub id: String,
    pub error: Option<String>,
}

impl Default for Devops {
    #[cfg(feature = "devops")]
    fn default() -> Self {
        Self::new(
            Arc::new(KubeClients::default()),
            Arc::new(AwsLogs::default()),
        )
    }

    #[cfg(not(feature = "devops"))]
    fn default() -> Self {
        Self::new(
            Arc::new(unavailable::Unavailable),
            Arc::new(unavailable::Unavailable),
        )
    }
}

#[cfg(feature = "devops")]
fn default_s3() -> Arc<dyn S3Api> {
    Arc::new(AwsS3::default())
}

#[cfg(not(feature = "devops"))]
fn default_s3() -> Arc<dyn S3Api> {
    Arc::new(unavailable::Unavailable)
}

impl Devops {
    pub fn new(kube: Arc<dyn KubeApi>, logs: Arc<dyn LogsApi>) -> Self {
        Self {
            kube,
            logs,
            s3: default_s3(),
            checks: Default::default(),
        }
    }

    /// The same, reading S3 through `s3`.
    pub fn with_s3(mut self, s3: Arc<dyn S3Api>) -> Self {
        self.s3 = s3;
        self
    }

    fn note(&self, id: String, error: Option<String>) {
        if let Ok(mut c) = self.checks.lock() {
            c.push(Check { id, error });
        }
    }

    /// Every outcome since the last call, oldest first.
    pub fn take_checks(&self) -> Vec<Check> {
        self.checks
            .lock()
            .map(|mut c| std::mem::take(&mut *c))
            .unwrap_or_default()
    }

    /// The clusters and namespaces a filter names, or one error line.
    async fn targets(
        &self,
        cfg: &DevopsConfig,
        filter: &PodFilter,
    ) -> Result<Vec<(String, Option<String>)>, String> {
        let targets: Vec<KubeTarget> = if let Some(name) = &filter.env {
            match cfg.env(name) {
                Some(e) if !e.kube.context.is_empty() => vec![e.kube.clone()],
                Some(_) => {
                    return Err(format!(
                        "{name} has no Kubernetes context. Set one in Settings → DevOps."
                    ));
                }
                None => return Err(format!("No environment named {name}")),
            }
        } else if let Some(c) = &filter.context {
            vec![KubeTarget {
                context: c.clone(),
                namespaces: configured_namespaces(cfg, c),
            }]
        } else if kube_targets(cfg).is_empty() {
            match self.kube.current_context().await {
                Ok(context) => vec![KubeTarget {
                    context,
                    namespaces: Vec::new(),
                }],
                Err(e) => {
                    self.note("k8s:kubeconfig".into(), Some(e.clone()));
                    return Err(e);
                }
            }
        } else {
            kube_targets(cfg)
        };
        let mut out = Vec::new();
        for t in targets {
            match &filter.namespace {
                Some(ns) => out.push((t.context.clone(), Some(ns.clone()))),
                None if t.namespaces.is_empty() => out.push((t.context.clone(), None)),
                None => out.extend(
                    t.namespaces
                        .iter()
                        .map(|ns| (t.context.clone(), Some(ns.clone()))),
                ),
            }
        }
        Ok(out)
    }

    /// Pods for every context and namespace the filter and config name, each failure as a line.
    pub async fn pods(&self, cfg: &DevopsConfig, filter: &PodFilter) -> PodList {
        let targets = match self.targets(cfg, filter).await {
            Ok(t) => t,
            Err(e) => {
                return PodList {
                    pods: Vec::new(),
                    errors: vec![e],
                };
            }
        };
        let calls = targets.into_iter().map(|(ctx, ns)| {
            let (kube, sel) = (self.kube.clone(), filter.selector.clone());
            async move {
                let got = kube.pods(&ctx, ns.as_deref(), sel.as_deref()).await;
                (ctx, got)
            }
        });
        let mut pods = Vec::new();
        let mut errors = Vec::new();
        for (ctx, got) in join_all(calls).await {
            let id = kube_check_id(cfg, &ctx);
            match got {
                Ok(list) => {
                    self.note(id, None);
                    pods.extend(list.iter().map(|p| pod_row(&ctx, p)))
                }
                Err(e) => {
                    let e = kube_error(&ctx, &e);
                    self.note(id, Some(e.clone()));
                    errors.push(e)
                }
            }
        }
        pods.sort_by(|a, b| {
            (&a.context, &a.namespace, &a.name).cmp(&(&b.context, &b.namespace, &b.name))
        });
        PodList { pods, errors }
    }

    /// Objects of `kind` for the clusters and namespaces the filter names, each failure as a line.
    pub async fn resources(
        &self,
        cfg: &DevopsConfig,
        kind: KubeKind,
        filter: &PodFilter,
    ) -> ResourceList {
        let targets = match self.targets(cfg, filter).await {
            Ok(t) => t,
            Err(e) => {
                return ResourceList {
                    items: Vec::new(),
                    errors: vec![e],
                };
            }
        };
        let calls = targets.into_iter().map(|(ctx, ns)| {
            let kube = self.kube.clone();
            async move {
                let got = kube.resources(kind, &ctx, ns.as_deref()).await;
                (ctx, got)
            }
        });
        let mut items = Vec::new();
        let mut errors = Vec::new();
        for (ctx, got) in join_all(calls).await {
            let id = kube_check_id(cfg, &ctx);
            match got {
                Ok(objects) => {
                    self.note(id, None);
                    items.extend(objects.rows(&ctx));
                }
                Err(e) => {
                    let e = kube_error(&ctx, &e);
                    self.note(id, Some(e.clone()));
                    errors.push(e)
                }
            }
        }
        items.sort_by(|a, b| {
            (&a.context, &a.namespace, &a.name).cmp(&(&b.context, &b.namespace, &b.name))
        });
        ResourceList { items, errors }
    }

    /// A pod's log lines (one container, or all), oldest first. With `since`, only newer lines.
    pub async fn pod_logs(
        &self,
        cfg: &DevopsConfig,
        at: (&str, &str, &str),
        container: Option<&str>,
        since: Option<Timestamp>,
        tail: u32,
    ) -> Result<PodLogs, EngineError> {
        let (context, namespace, name) = at;
        let names: Vec<String> = match container {
            Some(c) => vec![c.to_owned()],
            None => {
                let got = self.kube.pod(context, namespace, name).await;
                self.note(
                    kube_check_id(cfg, context),
                    got.as_ref().err().map(|e| kube_error(context, e)),
                );
                let raw = got.map_err(|e| kube_failed(context, &e))?;
                containers(&raw).into_iter().map(|c| c.name).collect()
            }
        };
        let mut out = PodLogs::default();
        for c in names {
            match self
                .kube
                .timed_logs(context, namespace, name, &c, since, tail)
                .await
            {
                Ok(text) => out.lines.extend(
                    timed_lines(&c, &text)
                        .into_iter()
                        .filter(|l| since.is_none_or(|s| l.at.is_none_or(|at| at > s))),
                ),
                Err(e) => out.errors.push(format!("logs of {c}: {e}")),
            }
        }
        // Stable, so lines without a time keep their place within a container.
        out.lines.sort_by_key(|l| l.at);
        Ok(out)
    }

    /// Refuses a context no environment names, or other than kubectl's current one when none
    /// does, so a caller cannot reach every cluster in the kubeconfig (security review S13).
    pub async fn check_context(&self, cfg: &DevopsConfig, context: &str) -> Result<(), String> {
        let targets = kube_targets(cfg);
        let ok = if targets.is_empty() {
            self.kube.current_context().await? == context
        } else {
            targets.iter().any(|k| k.context == context)
        };
        ok.then_some(())
            .ok_or_else(|| format!("{context} is not a configured Kubernetes context"))
    }

    /// One pod with its containers, recent events and each container's last `tail` log lines.
    pub async fn pod(
        &self,
        cfg: &DevopsConfig,
        context: &str,
        namespace: &str,
        name: &str,
        tail: u32,
    ) -> Result<PodDetail, EngineError> {
        let got = self.kube.pod(context, namespace, name).await;
        self.note(
            kube_check_id(cfg, context),
            got.as_ref().err().map(|e| kube_error(context, e)),
        );
        let raw = got.map_err(|e| kube_failed(context, &e))?;
        let containers = containers(&raw);
        let mut errors = Vec::new();
        let events = match self.kube.events(context, namespace, name).await {
            Ok(list) => {
                let mut ev: Vec<KubeEvent> = list.iter().map(kube_event).collect();
                ev.sort_by_key(|e| e.at);
                ev
            }
            Err(e) => {
                errors.push(format!("events: {e}"));
                Vec::new()
            }
        };
        let mut logs = String::new();
        for c in &containers {
            match self
                .kube
                .logs(context, namespace, name, &c.name, tail)
                .await
            {
                Ok(text) if containers.len() == 1 => logs = text,
                Ok(text) => {
                    for l in text.lines() {
                        logs.push_str(&format!("[{}] {l}\n", c.name));
                    }
                }
                Err(e) => errors.push(format!("logs of {}: {e}", c.name)),
            }
        }
        Ok(PodDetail {
            pod: pod_row(context, &raw),
            containers,
            events,
            logs,
            errors,
        })
    }

    /// Runs `q` over its sources and joins every line into one timeline.
    pub async fn query(
        &self,
        cfg: &DevopsConfig,
        q: &LogQuery,
        now: Timestamp,
    ) -> Result<LogResult, EngineError> {
        let (sources, mut errors) = pick_sources(cfg, &q.sources, &q.groups)?;
        let end = q.end.unwrap_or(now);
        let back = chrono::Duration::minutes(i64::from(q.minutes.max(1)));
        let start = q.since.unwrap_or(end - back);
        let fields = cfg.trace_fields();
        let limit = q.limit.clamp(1, 10_000);
        let mut parts = Vec::new();
        match q.mode {
            LogMode::Insights => {
                let calls = sources.iter().map(|s| {
                    let req = InsightsRequest {
                        groups: s.log_groups.clone(),
                        query: insights_query(&q.filter, &fields, limit),
                        start_secs: start.timestamp(),
                        end_secs: end.timestamp(),
                        limit,
                    };
                    let logs = self.logs.clone();
                    async move { (s, logs.insights(s, &req).await) }
                });
                for (s, got) in join_all(calls).await {
                    self.note(
                        format!("aws:{}", s.name),
                        got.as_ref()
                            .err()
                            .map(|e| aws_error(&s.name, &s.profile, e)),
                    );
                    match got {
                        Ok(rows) => parts.push(
                            rows.iter()
                                .filter_map(|r| insights_line(&s.name, r, &fields))
                                .collect(),
                        ),
                        Err(e) => errors.push(aws_error(&s.name, &s.profile, &e)),
                    }
                }
            }
            LogMode::Filter => {
                let pattern = filter_pattern(&q.filter);
                let pattern = pattern.as_deref();
                let calls = sources.iter().flat_map(|s| {
                    s.log_groups.iter().map(move |g| {
                        let logs = self.logs.clone();
                        async move {
                            let got = logs
                                .filter(
                                    s,
                                    g,
                                    pattern,
                                    start.timestamp_millis(),
                                    end.timestamp_millis(),
                                    limit,
                                )
                                .await;
                            (s, g, got)
                        }
                    })
                });
                for (s, g, got) in join_all(calls).await {
                    self.note(
                        format!("aws:{}", s.name),
                        got.as_ref()
                            .err()
                            .map(|e| aws_error(&format!("{} {g}", s.name), &s.profile, e)),
                    );
                    match got {
                        Ok(events) => parts.push(
                            events
                                .iter()
                                .filter_map(|e| event_line(&s.name, g, e, &fields))
                                .collect(),
                        ),
                        Err(e) => {
                            errors.push(aws_error(&format!("{} {g}", s.name), &s.profile, &e))
                        }
                    }
                }
            }
        }
        Ok(LogResult::new(parts, errors))
    }

    /// Every line for trace `id` across the query's sources and time range.
    pub async fn trace(
        &self,
        cfg: &DevopsConfig,
        id: &str,
        q: &LogQuery,
        now: Timestamp,
    ) -> Result<LogResult, EngineError> {
        let id = id.trim();
        if id.is_empty() {
            return Err(EngineError::new(
                ErrorCode::InvalidParams,
                "Give a trace id",
            ));
        }
        let q = LogQuery {
            filter: id.to_owned(),
            ..q.clone()
        };
        let found = self.query(cfg, &q, now).await?;
        let lines = found
            .lines
            .into_iter()
            .filter(|l| l.trace.as_deref() == Some(id) || l.message.contains(id))
            .map(|l| LogLine {
                trace: Some(id.to_owned()),
                ..l
            })
            .collect();
        Ok(LogResult::new(vec![lines], found.errors))
    }

    /// Whether `env`'s AWS profile can read, and when each of its log groups last got an event.
    /// The log groups environment `env` can read, starred ones first, then by name. A group named in
    /// its `log_groups` or starred is listed even when AWS did not return it.
    pub async fn log_groups(
        &self,
        cfg: &DevopsConfig,
        env: &str,
    ) -> Result<Vec<LogGroupInfo>, EngineError> {
        let e = cfg.env(env).ok_or_else(|| {
            EngineError::new(ErrorCode::NotFound, format!("No environment named {env}"))
        })?;
        if e.aws.profile.is_empty() && e.log_groups.is_empty() {
            return Err(EngineError::new(
                ErrorCode::NotFound,
                format!(
                    "{} has no AWS profile, so pabrica makes no AWS calls for it.",
                    e.name
                ),
            ));
        }
        let id = format!("aws:{}", e.name);
        let got = self.logs.groups(&e.source()).await;
        self.note(
            id,
            got.as_ref()
                .err()
                .map(|x| aws_error(&e.name, &e.aws.profile, x)),
        );
        let mut groups = got.map_err(|x| {
            EngineError::new(ErrorCode::Remote, aws_error(&e.name, &e.aws.profile, &x))
        })?;
        let starred = cfg.starred_groups(env);
        for name in e.log_groups.iter().chain(starred) {
            if !groups.iter().any(|g| &g.name == name) {
                groups.push(LogGroupInfo {
                    name: name.clone(),
                    ..LogGroupInfo::default()
                });
            }
        }
        for g in &mut groups {
            g.starred = starred.contains(&g.name);
        }
        groups.sort_by(|a, b| b.starred.cmp(&a.starred).then_with(|| a.name.cmp(&b.name)));
        Ok(groups)
    }

    /// The last runs of canary `name` in environment `env`, newest first.
    pub async fn canary(
        &self,
        cfg: &DevopsConfig,
        env: &str,
        name: &str,
    ) -> Result<Vec<pabrica_core::devops::CanaryRun>, EngineError> {
        let e = cfg.env(env).ok_or_else(|| {
            EngineError::new(ErrorCode::NotFound, format!("No environment named {env}"))
        })?;
        // Never the default AWS sign-in, as with every other read.
        if e.aws.profile.is_empty() {
            let m = format!(
                "{} has no AWS profile, so its canaries cannot be read.",
                e.name
            );
            return Err(EngineError::new(ErrorCode::NotFound, m));
        }
        let got = self.logs.canary_runs(&e.source(), name).await;
        got.map_err(|x| EngineError::new(ErrorCode::Remote, aws_error(&e.name, &e.aws.profile, &x)))
    }

    pub async fn aws(&self, cfg: &DevopsConfig, env: &str) -> Result<AwsStatus, EngineError> {
        let e = cfg.env(env).ok_or_else(|| {
            EngineError::new(ErrorCode::NotFound, format!("No environment named {env}"))
        })?;
        let source = e.source();
        let mut out = AwsStatus {
            env: e.name.clone(),
            profile: e.aws.profile.clone(),
            region: e.aws.region.clone(),
            ..AwsStatus::default()
        };
        // No profile and no log groups: an environment for other things (such as only
        // Prometheus) must not fall through to the default AWS credentials.
        if e.aws.profile.is_empty() && e.log_groups.is_empty() {
            out.error = Some(format!(
                "{} has no AWS profile, so pabrica makes no AWS calls for it.",
                e.name
            ));
            return Ok(out);
        }
        let id = format!("aws:{}", e.name);
        if let Err(err) = self.logs.probe(&source).await {
            let err = aws_error(&e.name, &e.aws.profile, &err);
            self.note(id, Some(err.clone()));
            out.error = Some(err);
            out.groups = e
                .log_groups
                .iter()
                .map(|g| LogGroupStatus {
                    name: g.clone(),
                    last_event: None,
                    error: None,
                })
                .collect();
            return Ok(out);
        }
        self.note(id, None);
        out.signed_in = true;
        let calls = e.log_groups.iter().map(|g| {
            let (logs, source) = (self.logs.clone(), &source);
            async move { (g, logs.last_event(source, g).await) }
        });
        out.groups = join_all(calls)
            .await
            .into_iter()
            .map(|(g, got)| match got {
                Ok(ms) => LogGroupStatus {
                    name: g.clone(),
                    last_event: ms.and_then(|ms| Utc.timestamp_millis_opt(ms).single()),
                    error: None,
                },
                Err(err) => LogGroupStatus {
                    name: g.clone(),
                    last_event: None,
                    error: Some(err),
                },
            })
            .collect();
        Ok(out)
    }
}

/// Every environment's cluster, once per context.
fn kube_targets(cfg: &DevopsConfig) -> Vec<KubeTarget> {
    let mut out: Vec<KubeTarget> = Vec::new();
    for e in &cfg.environments {
        if !e.kube.context.is_empty() && !out.iter().any(|k| k.context == e.kube.context) {
            out.push(e.kube.clone());
        }
    }
    out
}

fn configured_namespaces(cfg: &DevopsConfig, context: &str) -> Vec<String> {
    kube_targets(cfg)
        .into_iter()
        .find(|k| k.context == context)
        .map(|k| k.namespaces)
        .unwrap_or_default()
}

/// The status bar id for a context: `k8s:<environment>` when one names it, else the context.
pub fn kube_check_id(cfg: &DevopsConfig, context: &str) -> String {
    let env = cfg.environments.iter().find(|e| e.kube.context == context);
    format!("k8s:{}", env.map_or(context, |e| e.name.as_str()))
}

/// The environments named (all when none), each cut to `groups` when that is not empty.
fn pick_sources(
    cfg: &DevopsConfig,
    names: &[String],
    groups: &[String],
) -> Result<(Vec<CloudWatchSource>, Vec<String>), EngineError> {
    let all = cfg.sources();
    if all.is_empty() {
        return Err(EngineError::new(
            ErrorCode::NotFound,
            "No environment has log groups. Add them in Settings → DevOps.",
        ));
    }
    let mut errors = Vec::new();
    let mut out = Vec::new();
    if names.is_empty() {
        out = all;
    } else {
        for n in names {
            match all.iter().find(|s| &s.name == n) {
                Some(s) => out.push(s.clone()),
                None if cfg.env(n).is_some() => errors.push(format!("{n} has no log groups")),
                None => errors.push(format!("No environment named {n}")),
            }
        }
    }
    if !groups.is_empty() {
        for s in &mut out {
            s.log_groups.retain(|g| groups.contains(g));
        }
        out.retain(|s| !s.log_groups.is_empty());
    }
    Ok((out, errors))
}

/// The pod as `kubectl get pods` lists it.
pub fn pod_row(context: &str, p: &K8sPod) -> Pod {
    let meta = &p.metadata;
    let status = p.status.as_ref();
    let statuses = status
        .and_then(|s| s.container_statuses.as_deref())
        .unwrap_or_default();
    let total = p
        .spec
        .as_ref()
        .map_or(statuses.len(), |s| s.containers.len());
    let ready = statuses.iter().filter(|c| c.ready).count();
    let restarts = statuses
        .iter()
        .map(|c| u32::try_from(c.restart_count).unwrap_or(0))
        .sum();
    let stuck = statuses.iter().find_map(|c| {
        let st = c.state.as_ref()?;
        st.waiting
            .as_ref()
            .and_then(|w| w.reason.clone())
            .or_else(|| st.terminated.as_ref().and_then(|t| t.reason.clone()))
    });
    let phase = status.and_then(|s| s.phase.clone());
    let status_text = if meta.deletion_timestamp.is_some() {
        "Terminating".to_owned()
    } else if let Some(r) = status.and_then(|s| s.reason.clone()) {
        r
    } else if phase.as_deref() == Some("Succeeded") {
        "Completed".to_owned()
    } else {
        stuck.or(phase).unwrap_or_else(|| "Unknown".into())
    };
    Pod {
        context: context.to_owned(),
        namespace: meta.namespace.clone().unwrap_or_default(),
        name: meta.name.clone().unwrap_or_default(),
        ready: format!("{ready}/{total}"),
        status: status_text,
        restarts,
        created: meta
            .creation_timestamp
            .as_ref()
            .and_then(|t| from_jiff(&t.0)),
        node: p.spec.as_ref().and_then(|s| s.node_name.clone()),
        labels: meta.labels.clone().unwrap_or_default(),
    }
}

fn from_jiff(t: &k8s_openapi::jiff::Timestamp) -> Option<Timestamp> {
    Utc.timestamp_opt(t.as_second(), t.subsec_nanosecond().max(0) as u32)
        .single()
}

pub fn containers(p: &K8sPod) -> Vec<ContainerStatus> {
    let statuses = p
        .status
        .as_ref()
        .and_then(|s| s.container_statuses.as_deref())
        .unwrap_or_default();
    let names: Vec<String> = match &p.spec {
        Some(s) => s.containers.iter().map(|c| c.name.clone()).collect(),
        None => statuses.iter().map(|c| c.name.clone()).collect(),
    };
    names
        .into_iter()
        .map(|name| {
            let st = statuses.iter().find(|c| c.name == name);
            let state = st.and_then(|c| c.state.as_ref());
            let (state_name, reason) = match state {
                Some(s) if s.running.is_some() => ("running", None),
                Some(s) if s.waiting.is_some() => {
                    ("waiting", s.waiting.as_ref().and_then(|w| w.reason.clone()))
                }
                Some(s) if s.terminated.is_some() => (
                    "terminated",
                    s.terminated.as_ref().and_then(|t| t.reason.clone()),
                ),
                _ => ("waiting", None),
            };
            ContainerStatus {
                image: st.map(|c| c.image.clone()).unwrap_or_default(),
                ready: st.is_some_and(|c| c.ready),
                restarts: st.map_or(0, |c| u32::try_from(c.restart_count).unwrap_or(0)),
                state: state_name.into(),
                reason,
                name,
            }
        })
        .collect()
}

/// `kubectl logs --timestamps` output as lines: the leading RFC 3339 time read off each.
pub fn timed_lines(container: &str, text: &str) -> Vec<PodLogLine> {
    text.lines()
        .map(|l| {
            let (at, rest) = match l.split_once(' ') {
                Some((t, rest)) => match chrono::DateTime::parse_from_rfc3339(t) {
                    Ok(at) => (Some(at.with_timezone(&Utc)), rest),
                    Err(_) => (None, l),
                },
                None => match chrono::DateTime::parse_from_rfc3339(l) {
                    Ok(at) => (Some(at.with_timezone(&Utc)), ""),
                    Err(_) => (None, l),
                },
            };
            PodLogLine {
                at,
                container: container.to_owned(),
                text: rest.to_owned(),
            }
        })
        .collect()
}

pub fn kube_event(e: &K8sEvent) -> KubeEvent {
    let at = e
        .last_timestamp
        .as_ref()
        .or(e.first_timestamp.as_ref())
        .map(|t| &t.0)
        .or(e.event_time.as_ref().map(|t| &t.0))
        .and_then(from_jiff);
    KubeEvent {
        at,
        kind: e.type_.clone().unwrap_or_else(|| "Normal".into()),
        reason: e.reason.clone().unwrap_or_default(),
        message: e.message.clone().unwrap_or_default(),
        count: e.count.and_then(|c| u32::try_from(c).ok()).unwrap_or(1),
    }
}

/// The Logs Insights query: newest `limit` lines matching `filter`, with the trace fields.
pub fn insights_query(filter: &str, trace_fields: &[String], limit: u32) -> String {
    let mut fields = vec!["@timestamp", "@message", "@logStream", "@log"]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    for f in trace_fields {
        let plain = f
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '@' | '.'));
        fields.push(if plain { f.clone() } else { format!("`{f}`") });
    }
    let mut q = format!("fields {}", fields.join(", "));
    let filter = filter.trim();
    if !filter.is_empty() {
        let re = regex::escape(filter).replace('/', "\\/");
        q.push_str(&format!("\n| filter @message like /{re}/"));
    }
    q.push_str(&format!("\n| sort @timestamp desc\n| limit {limit}"));
    q
}

/// A `filter-log-events` pattern matching `text` as one phrase.
pub fn filter_pattern(text: &str) -> Option<String> {
    let t = text.trim().replace('"', " ");
    (!t.trim().is_empty()).then(|| format!("\"{}\"", t.trim()))
}

pub fn insights_line(source: &str, row: &InsightsRow, trace_fields: &[String]) -> Option<LogLine> {
    let get = |k: &str| row.iter().find(|(f, _)| f == k).map(|(_, v)| v.as_str());
    let at = NaiveDateTime::parse_from_str(get("@timestamp")?, "%Y-%m-%d %H:%M:%S%.f")
        .ok()?
        .and_utc();
    let message = get("@message").unwrap_or_default().trim_end().to_owned();
    // `@log` is `<account>:<group>`; keep only the group.
    let group = get("@log")
        .map(|l| l.split_once(':').map_or(l, |(_, g)| g))
        .unwrap_or_default()
        .to_owned();
    let field_trace = trace_fields
        .iter()
        .find_map(|f| get(f).filter(|v| !v.is_empty()))
        .map(normalise_trace);
    Some(LogLine {
        at,
        source: source.to_owned(),
        group,
        stream: get("@logStream").map(str::to_owned),
        trace: field_trace.or_else(|| trace_in_message(&message, trace_fields)),
        message,
        event: None,
    })
}

fn event_line(source: &str, group: &str, e: &RawEvent, trace_fields: &[String]) -> Option<LogLine> {
    let at = Utc.timestamp_millis_opt(e.at_ms).single()?;
    let message = e.message.trim_end().to_owned();
    Some(LogLine {
        at,
        source: source.to_owned(),
        group: group.to_owned(),
        stream: e.stream.clone(),
        trace: trace_in_message(&message, trace_fields),
        message,
        event: e.id.clone(),
    })
}

/// The trace id in a log message: a JSON field first, then an X-Ray id anywhere in the text.
pub fn trace_in_message(message: &str, trace_fields: &[String]) -> Option<String> {
    let json = message
        .find('{')
        .and_then(|i| serde_json::from_str::<serde_json::Value>(&message[i..]).ok());
    if let Some(obj) = json.as_ref().and_then(|v| v.as_object()) {
        for f in trace_fields {
            let key = f.trim_start_matches('@');
            let hit = obj
                .get(f.as_str())
                .or_else(|| obj.get(key))
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty());
            if let Some(v) = hit {
                return Some(normalise_trace(v));
            }
        }
    }
    xray_id(message)
}

/// `Root=1-abc-def;Parent=...` becomes `1-abc-def`, so an ALB header joins a Lambda's X-Ray id.
fn normalise_trace(v: &str) -> String {
    xray_id(v).unwrap_or_else(|| v.trim().to_owned())
}

fn xray_id(text: &str) -> Option<String> {
    static RE: std::sync::LazyLock<Option<regex::Regex>> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\b1-[0-9a-f]{8}-[0-9a-f]{24}\b").ok());
    RE.as_ref()?.find(text).map(|m| m.as_str().to_owned())
}

/// The SDK's error with a hint when the SSO sign-in has run out. pabrica never signs in for you.
pub fn aws_error(what: &str, profile: &str, err: &str) -> String {
    let l = err.to_lowercase();
    let sso = l.contains("sso")
        || l.contains("token") && (l.contains("expired") || l.contains("refresh"));
    let creds = l.contains("credential");
    if sso || creds {
        let profile = if profile.is_empty() {
            "default"
        } else {
            profile
        };
        format!("{what}: {err}. Sign in with `aws sso login --profile {profile}`, then retry.")
    } else {
        format!("{what}: {err}")
    }
}

/// The kube error, with a hint when the kubeconfig's sign-in command (often `aws eks get-token`)
/// failed. pabrica never signs in for you.
pub fn kube_error(context: &str, err: &str) -> String {
    let err = &tidy(err);
    if context.is_empty() || err.starts_with("No context named") {
        err.clone()
    } else if err.contains("auth exec command 'aws'") {
        format!(
            "{context}: the kubeconfig gets its token from the aws CLI, and that failed. Sign in with `aws sso login --profile <the profile this context uses>`, then refresh. ({err})"
        )
    } else if err.contains("auth exec command") {
        format!(
            "{context}: the kubeconfig's sign-in command failed. Sign in with its tool, then refresh. ({err})"
        )
    } else {
        format!("{context}: {err}")
    }
}

/// A failed pod read: a context or pod that is not there is `not_found`, anything else `remote`.
fn kube_failed(context: &str, err: &str) -> EngineError {
    let missing = err.starts_with("No context named") || err.ends_with("not found");
    let code = if missing {
        ErrorCode::NotFound
    } else {
        ErrorCode::Remote
    };
    EngineError::new(code, kube_error(context, err))
}

/// Drops the raw `Output { .. }` dump kube adds when the sign-in command fails, keeping its stderr.
fn tidy(err: &str) -> String {
    let Some(i) = err.find("Output {") else {
        return err.to_owned();
    };
    let head = err[..i].trim_end_matches([' ', ':']);
    let stderr = err[i..]
        .split("stderr: \"")
        .nth(1)
        .and_then(|s| s.rsplit_once('"'))
        .map(|(s, _)| s.replace("\\r", "").replace("\\n", " ").trim().to_owned())
        .filter(|s| !s.is_empty());
    match stderr {
        Some(s) => format!("{head}: {s}"),
        None => head.to_owned(),
    }
}
