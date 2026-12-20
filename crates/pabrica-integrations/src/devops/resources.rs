//! Deployments, services, ingresses, cron jobs and jobs as `kubectl get` lists them.

use std::collections::BTreeMap;

use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::batch::v1::{CronJob, Job};
use k8s_openapi::api::core::v1::{Pod as K8sPod, Service};
use k8s_openapi::api::networking::v1::Ingress;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{LabelSelector, ObjectMeta};
use pabrica_core::{KubeKind, KubeResource};

use super::{from_jiff, pod_row};

/// One list call's objects, of the kind asked for.
pub enum KubeObjects {
    Pods(Vec<K8sPod>),
    Deployments(Vec<Deployment>),
    Services(Vec<Service>),
    Ingresses(Vec<Ingress>),
    CronJobs(Vec<CronJob>),
    Jobs(Vec<Job>),
}

impl KubeObjects {
    pub fn rows(&self, context: &str) -> Vec<KubeResource> {
        match self {
            KubeObjects::Pods(l) => l.iter().map(|p| pod_resource(context, p)).collect(),
            KubeObjects::Deployments(l) => l.iter().map(|d| deployment_row(context, d)).collect(),
            KubeObjects::Services(l) => l.iter().map(|s| service_row(context, s)).collect(),
            KubeObjects::Ingresses(l) => l.iter().map(|i| ingress_row(context, i)).collect(),
            KubeObjects::CronJobs(l) => l.iter().map(|c| cronjob_row(context, c)).collect(),
            KubeObjects::Jobs(l) => l.iter().map(|j| job_row(context, j)).collect(),
        }
    }
}

fn base(kind: KubeKind, context: &str, meta: &ObjectMeta) -> KubeResource {
    KubeResource {
        kind,
        context: context.to_owned(),
        namespace: meta.namespace.clone().unwrap_or_default(),
        name: meta.name.clone().unwrap_or_default(),
        created: meta
            .creation_timestamp
            .as_ref()
            .and_then(|t| from_jiff(&t.0)),
        fields: BTreeMap::new(),
        selector: BTreeMap::new(),
        unhealthy: false,
    }
}

fn set(r: &mut KubeResource, key: &str, value: impl Into<String>) {
    r.fields.insert(key.to_owned(), value.into());
}

fn match_labels(s: Option<&LabelSelector>) -> BTreeMap<String, String> {
    s.and_then(|s| s.match_labels.clone()).unwrap_or_default()
}

fn pod_resource(context: &str, p: &K8sPod) -> KubeResource {
    let row = pod_row(context, p);
    let mut r = base(KubeKind::Pods, context, &p.metadata);
    set(&mut r, "ready", row.ready);
    set(&mut r, "status", row.status);
    set(&mut r, "restarts", row.restarts.to_string());
    set(&mut r, "node", row.node.unwrap_or_default());
    r
}

pub fn deployment_row(context: &str, d: &Deployment) -> KubeResource {
    let mut r = base(KubeKind::Deployments, context, &d.metadata);
    let spec = Some(&d.spec);
    let st = d.status.as_ref();
    let want = spec.and_then(|s| s.replicas).unwrap_or(1);
    let ready = st.and_then(|s| s.ready_replicas).unwrap_or(0);
    set(&mut r, "ready", format!("{ready}/{want}"));
    set(
        &mut r,
        "up_to_date",
        st.and_then(|s| s.updated_replicas).unwrap_or(0).to_string(),
    );
    set(
        &mut r,
        "available",
        st.and_then(|s| s.available_replicas)
            .unwrap_or(0)
            .to_string(),
    );
    set(&mut r, "images", images(spec.map(|s| &s.template)));
    r.selector = match_labels(spec.map(|s| &s.selector));
    r.unhealthy = ready < want;
    r
}

fn images(t: Option<&k8s_openapi::api::core::v1::PodTemplateSpec>) -> String {
    t.and_then(|t| t.spec.as_ref())
        .map(|s| {
            s.containers
                .iter()
                .filter_map(|c| c.image.clone())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

pub fn service_row(context: &str, s: &Service) -> KubeResource {
    let mut r = base(KubeKind::Services, context, &s.metadata);
    let spec = s.spec.as_ref();
    set(
        &mut r,
        "type",
        spec.and_then(|s| s.type_.clone())
            .unwrap_or_else(|| "ClusterIP".into()),
    );
    set(
        &mut r,
        "cluster_ip",
        spec.and_then(|s| s.cluster_ip.clone()).unwrap_or_default(),
    );
    let mut external: Vec<String> = spec
        .and_then(|s| s.external_ips.clone())
        .unwrap_or_default();
    if let Some(lb) = s
        .status
        .as_ref()
        .and_then(|s| s.load_balancer.as_ref())
        .and_then(|l| l.ingress.as_ref())
    {
        external.extend(
            lb.iter()
                .filter_map(|i| i.hostname.clone().or(i.ip.clone())),
        );
    }
    set(&mut r, "external_ip", external.join(", "));
    let ports = spec
        .and_then(|s| s.ports.as_ref())
        .map(|ports| {
            ports
                .iter()
                .map(|p| {
                    let proto = p.protocol.as_deref().unwrap_or("TCP");
                    match p.node_port {
                        Some(n) => format!("{}:{n}/{proto}", p.port),
                        None => format!("{}/{proto}", p.port),
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    set(&mut r, "ports", ports);
    r.selector = spec.and_then(|s| s.selector.clone()).unwrap_or_default();
    r
}

pub fn ingress_row(context: &str, i: &Ingress) -> KubeResource {
    let mut r = base(KubeKind::Ingresses, context, &i.metadata);
    let spec = i.spec.as_ref();
    set(
        &mut r,
        "class",
        spec.and_then(|s| s.ingress_class_name.clone())
            .unwrap_or_default(),
    );
    let hosts: Vec<String> = spec
        .and_then(|s| s.rules.as_ref())
        .map(|rules| rules.iter().filter_map(|r| r.host.clone()).collect())
        .unwrap_or_default();
    set(
        &mut r,
        "hosts",
        if hosts.is_empty() {
            "*".to_owned()
        } else {
            hosts.join(", ")
        },
    );
    let address: Vec<String> = i
        .status
        .as_ref()
        .and_then(|s| s.load_balancer.as_ref())
        .and_then(|l| l.ingress.as_ref())
        .map(|l| {
            l.iter()
                .filter_map(|x| x.hostname.clone().or(x.ip.clone()))
                .collect()
        })
        .unwrap_or_default();
    set(&mut r, "address", address.join(", "));
    let tls = spec
        .and_then(|s| s.tls.as_ref())
        .is_some_and(|t| !t.is_empty());
    set(&mut r, "ports", if tls { "80, 443" } else { "80" });
    r
}

pub fn cronjob_row(context: &str, c: &CronJob) -> KubeResource {
    let mut r = base(KubeKind::CronJobs, context, &c.metadata);
    let spec = Some(&c.spec);
    let st = c.status.as_ref();
    set(
        &mut r,
        "schedule",
        spec.map(|s| s.schedule.clone()).unwrap_or_default(),
    );
    let suspended = spec.and_then(|s| s.suspend).unwrap_or(false);
    set(&mut r, "suspend", if suspended { "True" } else { "False" });
    set(
        &mut r,
        "active",
        st.and_then(|s| s.active.as_ref())
            .map_or(0, Vec::len)
            .to_string(),
    );
    let last = st
        .and_then(|s| s.last_schedule_time.as_ref())
        .and_then(|t| from_jiff(&t.0));
    set(
        &mut r,
        "last_schedule",
        last.map(|t| t.to_rfc3339()).unwrap_or_default(),
    );
    r
}

pub fn job_row(context: &str, j: &Job) -> KubeResource {
    let mut r = base(KubeKind::Jobs, context, &j.metadata);
    let spec = j.spec.as_ref();
    let st = j.status.as_ref();
    let want = spec.and_then(|s| s.completions).unwrap_or(1);
    let done = st.and_then(|s| s.succeeded).unwrap_or(0);
    set(&mut r, "completions", format!("{done}/{want}"));
    let failed = st
        .and_then(|s| s.conditions.as_ref())
        .is_some_and(|c| c.iter().any(|c| c.type_ == "Failed" && c.status == "True"));
    let complete = st.and_then(|s| s.conditions.as_ref()).is_some_and(|c| {
        c.iter()
            .any(|c| c.type_ == "Complete" && c.status == "True")
    });
    let status = if failed {
        "Failed"
    } else if complete {
        "Complete"
    } else if st.and_then(|s| s.active).unwrap_or(0) > 0 {
        "Running"
    } else {
        "Pending"
    };
    set(&mut r, "status", status);
    let start = st
        .and_then(|s| s.start_time.as_ref())
        .and_then(|t| from_jiff(&t.0));
    let end = st
        .and_then(|s| s.completion_time.as_ref())
        .and_then(|t| from_jiff(&t.0));
    let duration = match (start, end) {
        (Some(a), Some(b)) => short_duration((b - a).num_seconds()),
        _ => String::new(),
    };
    set(&mut r, "duration", duration);
    r.selector = match_labels(spec.and_then(|s| s.selector.as_ref()));
    r.unhealthy = failed;
    r
}

fn short_duration(s: i64) -> String {
    let s = s.max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m{}s", s / 60, s % 60),
        _ => format!("{}h{}m", s / 3600, s % 3600 / 60),
    }
}
