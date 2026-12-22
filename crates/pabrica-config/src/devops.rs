//! `devops.*`: the environments the DevOps page reads (a Kubernetes context, an AWS profile and
//! log groups each), and saved dashboards. Holds no credentials: kubectl and the aws CLI use
//! their own files.

use std::collections::BTreeMap;

use pabrica_core::{DevopsView, KubeKind, LogQuery, PodFilter};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "RawDevops")]
pub struct DevopsConfig {
    /// Such as integration and staging; every view but PagerDuty reads the one picked.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub environments: Vec<Environment>,
    /// The environment the page shows; unset means the first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// The region picked inside an environment with `regions`; unset means its first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// The view the page opens at when no route names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<DevopsView>,
    /// The folder the AWS sign-in tab's PowerShell starts in; unset means your home folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_in_dir: Option<String>,
    pub cloudwatch: CloudWatchConfig,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dashboards: Vec<Dashboard>,
    /// Dashboards show times in UTC rather than local time.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub utc: bool,
    /// Dashboard file names in the order their tabs show; files not named follow by name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dashboard_order: Vec<String>,
    /// Seconds between pod refreshes while the page shows; 0 turns it off.
    pub refresh_secs: u32,
    /// What the Kubernetes view remembers: kind, favourites, columns and pane width.
    #[serde(skip_serializing_if = "KubeView::is_default")]
    pub kube: KubeView,
    /// Starred CloudWatch log groups per environment name; the Logs page lists them first and
    /// searches them when none are ticked.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub log_stars: BTreeMap<String, Vec<String>>,
    /// Saved S3 log places (`bucket/prefix`) per environment name, for the Logs page.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub s3_logs: BTreeMap<String, Vec<String>>,
}

impl Default for DevopsConfig {
    fn default() -> Self {
        RawDevops::default().into()
    }
}

/// The file's shape, old keys included; [`DevopsConfig`] is made from it.
#[derive(Deserialize)]
#[serde(default)]
struct RawDevops {
    environments: Vec<Environment>,
    environment: Option<String>,
    region: Option<String>,
    view: Option<DevopsView>,
    sign_in_dir: Option<String>,
    /// Before environments: read into them.
    kube_contexts: Vec<KubeContext>,
    cloudwatch: RawCloudWatch,
    dashboards: Vec<Dashboard>,
    utc: bool,
    dashboard_order: Vec<String>,
    refresh_secs: u32,
    kube: KubeView,
    log_stars: BTreeMap<String, Vec<String>>,
    s3_logs: BTreeMap<String, Vec<String>>,
}

impl Default for RawDevops {
    fn default() -> Self {
        Self {
            environments: Vec::new(),
            environment: None,
            region: None,
            view: None,
            sign_in_dir: None,
            kube_contexts: Vec::new(),
            cloudwatch: RawCloudWatch::default(),
            dashboards: Vec::new(),
            utc: false,
            dashboard_order: Vec::new(),
            refresh_secs: 15,
            kube: KubeView::default(),
            log_stars: BTreeMap::new(),
            s3_logs: BTreeMap::new(),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawCloudWatch {
    sources: Vec<CloudWatchSource>,
    trace_field: Option<String>,
}

impl From<RawDevops> for DevopsConfig {
    fn from(r: RawDevops) -> Self {
        let environments = if r.environments.is_empty() {
            environments_from(&r.kube_contexts, &r.cloudwatch.sources)
        } else {
            r.environments
        };
        Self {
            environments,
            environment: r.environment,
            region: r.region,
            view: r.view,
            sign_in_dir: r.sign_in_dir,
            cloudwatch: CloudWatchConfig {
                trace_field: r.cloudwatch.trace_field,
            },
            dashboards: r.dashboards,
            utc: r.utc,
            dashboard_order: r.dashboard_order,
            refresh_secs: r.refresh_secs,
            kube: r.kube,
            log_stars: r.log_stars,
            s3_logs: r.s3_logs,
        }
    }
}

/// The old `kube_contexts` and `cloudwatch.sources` as environments: one per source, with the
/// context of the same name (or the only context, when there is one of each) joined to it.
pub fn environments_from(
    contexts: &[KubeContext],
    sources: &[CloudWatchSource],
) -> Vec<Environment> {
    let mut out: Vec<Environment> = sources
        .iter()
        .map(|s| Environment {
            name: s.name.clone(),
            aws: AwsTarget {
                profile: s.profile.clone(),
                region: s.region.clone(),
            },
            log_groups: s.log_groups.clone(),
            ..Environment::default()
        })
        .collect();
    let lone = out.len() == 1 && contexts.len() == 1;
    for c in contexts {
        let kube = KubeTarget {
            context: c.name.clone(),
            namespaces: c.namespaces.clone(),
        };
        let slot = if lone {
            out.first_mut()
        } else {
            out.iter_mut()
                .find(|e| e.name == c.name && e.kube.is_empty())
        };
        match slot {
            Some(e) => e.kube = kube,
            None => out.push(Environment {
                name: c.name.clone(),
                kube,
                ..Environment::default()
            }),
        }
    }
    out
}

/// Rewrites the old keys in the file's raw `devops` section as `environments`, so the next save
/// writes the new shape. True if there were old keys.
pub fn migrate_raw(raw: &mut Value) -> bool {
    let Some(d) = raw.get_mut("devops").and_then(Value::as_object_mut) else {
        return false;
    };
    let contexts = d.remove("kube_contexts");
    let sources = d
        .get_mut("cloudwatch")
        .and_then(Value::as_object_mut)
        .and_then(|c| c.remove("sources"));
    if contexts.is_none() && sources.is_none() {
        return false;
    }
    let has_envs = d
        .get("environments")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    if !has_envs {
        let contexts: Vec<KubeContext> = read_old(contexts);
        let sources: Vec<CloudWatchSource> = read_old(sources);
        let envs = environments_from(&contexts, &sources);
        if let Ok(v) = serde_json::to_value(envs) {
            d.insert("environments".into(), v);
        }
    }
    true
}

fn read_old<T: serde::de::DeserializeOwned + Default>(v: Option<Value>) -> T {
    v.and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

impl DevopsConfig {
    pub fn env(&self, name: &str) -> Option<&Environment> {
        self.environments.iter().find(|e| e.name == name)
    }

    /// The environment the page shows: the remembered one if it still exists, else the first.
    pub fn current_env(&self) -> Option<&Environment> {
        self.environment
            .as_deref()
            .and_then(|n| self.env(n))
            .or_else(|| self.environments.first())
    }

    /// The region picked in the current environment: the remembered one if it has it, else its first.
    pub fn current_region(&self) -> Option<&Region> {
        let e = self.current_env()?;
        self.region
            .as_deref()
            .and_then(|n| e.regions.iter().find(|r| r.name == n))
            .or_else(|| e.regions.first())
    }

    /// The target name the engine is asked about: `integration`, or `integration/US` with regions.
    pub fn current_target(&self) -> Option<String> {
        let e = self.current_env()?;
        Some(match self.current_region() {
            Some(r) => format!("{}/{}", e.name, r.name),
            None => e.name.clone(),
        })
    }

    /// The starred log groups of environment `env`; a region target such as `integration/US` reads its
    /// environment's.
    pub fn starred_groups(&self, env: &str) -> &[String] {
        let base = env.split('/').next().unwrap_or(env);
        self.log_stars.get(base).map_or(&[], Vec::as_slice)
    }

    /// The saved S3 log places (`bucket/prefix`) of environment `env`; a region target reads its
    /// environment's.
    pub fn s3_places(&self, env: &str) -> &[String] {
        let base = env.split('/').next().unwrap_or(env);
        self.s3_logs.get(base).map_or(&[], Vec::as_slice)
    }

    /// Every environment with regions split into one per region (`integration/US`), each with that
    /// region's AWS region and cluster. The engine reads this, so each region is checked on its own.
    pub fn by_region(&self) -> DevopsConfig {
        let mut out = self.clone();
        out.environments = self
            .environments
            .iter()
            .flat_map(|e| {
                if e.regions.is_empty() {
                    return vec![e.clone()];
                }
                e.regions
                    .iter()
                    .map(|r| {
                        let mut one = e.clone();
                        one.name = format!("{}/{}", e.name, r.name);
                        one.regions.clear();
                        if !r.region.is_empty() {
                            one.aws.region = r.region.clone();
                        }
                        if !r.context.is_empty() {
                            one.kube.context = r.context.clone();
                        }
                        if r.prometheus_url.is_some() {
                            one.prometheus_url = r.prometheus_url.clone();
                        }
                        one
                    })
                    .collect()
            })
            .collect();
        out
    }

    /// Each environment with log groups, as a CloudWatch source named after it.
    pub fn sources(&self) -> Vec<CloudWatchSource> {
        self.environments
            .iter()
            .filter(|e| !e.log_groups.is_empty())
            .map(Environment::source)
            .collect()
    }

    /// The fields that may hold a trace id, in the order they are tried.
    pub fn trace_fields(&self) -> Vec<String> {
        match &self.cloudwatch.trace_field {
            Some(f) if !f.trim().is_empty() => vec![f.trim().to_owned()],
            _ => DEFAULT_TRACE_FIELDS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
        }
    }
}

pub const DEFAULT_TRACE_FIELDS: [&str; 4] =
    ["traceId", "trace_id", "@xrayTraceId", "X-Amzn-Trace-Id"];

/// One place the page reads: its cluster, its AWS account and its log groups.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Environment {
    pub name: String,
    #[serde(skip_serializing_if = "KubeTarget::is_empty")]
    pub kube: KubeTarget,
    #[serde(skip_serializing_if = "AwsTarget::is_empty")]
    pub aws: AwsTarget,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub log_groups: Vec<String>,
    /// The Prometheus server for this environment's dashboards (`metrics.rs`); keystore `prometheus:<env>` holds its token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prometheus_url: Option<String>,
    /// The same environment in several AWS regions, each with its own cluster; the page shows one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<Region>,
}

/// One region of an environment: its AWS region and the kubeconfig context of its cluster.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Region {
    /// Short label on the page, such as `AU` or `US`.
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub region: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub context: String,
    /// This region's Prometheus, for when each region's cluster has its own; unset uses the environment's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prometheus_url: Option<String>,
}

impl Environment {
    /// Only a Prometheus server: no cluster, AWS profile or log groups. The DevOps page offers it on
    /// Dashboards alone.
    pub fn prometheus_only(&self) -> bool {
        self.kube.context.is_empty()
            && self.regions.iter().all(|r| r.context.is_empty())
            && self.aws.profile.is_empty()
            && self.log_groups.is_empty()
    }

    /// The environment's log groups as a CloudWatch source named after it.
    pub fn source(&self) -> CloudWatchSource {
        CloudWatchSource {
            name: self.name.clone(),
            profile: self.aws.profile.clone(),
            region: self.aws.region.clone(),
            log_groups: self.log_groups.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KubeTarget {
    /// The kubeconfig context name; blank means the environment has no cluster.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub context: String,
    /// Namespaces to list; empty means all.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub namespaces: Vec<String>,
}

impl KubeTarget {
    pub fn is_empty(&self) -> bool {
        self.context.is_empty() && self.namespaces.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AwsTarget {
    /// A profile from `~/.aws/config`; empty uses the CLI's default.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub profile: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub region: String,
}

impl AwsTarget {
    pub fn is_empty(&self) -> bool {
        self.profile.is_empty() && self.region.is_empty()
    }
}

/// The old `devops.kube_contexts` entry, read into an environment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KubeContext {
    pub name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub namespaces: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudWatchConfig {
    /// The log field that holds the trace id; unset tries the common names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_field: Option<String>,
}

/// Log groups in one account and region, read with an aws CLI profile. Made from an
/// environment; the old `devops.cloudwatch.sources` entries had this shape.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudWatchSource {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub profile: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub region: String,
    pub log_groups: Vec<String>,
}

/// What the Kubernetes view remembers. Lists are always written, so a merge patch can empty them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KubeView {
    /// The kind shown: pods, deployments, services, ingresses, cronjobs or jobs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<KubeKind>,
    /// Starred objects. A pod matches by what made it: `doors-api` matches `doors-api-7d9c5b6f4-abcde`.
    pub favourites: Vec<Favourite>,
    /// Show everything, not only favourites. Without favourites everything shows anyway.
    pub show_all: bool,
    /// Hidden columns and widths, per kind (`pods`, `services`, ...).
    pub columns: BTreeMap<String, ColumnPrefs>,
    /// Width of the pod pane on the right, in pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_width: Option<f32>,
    /// The pod pane sits below the table instead of to its right.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub detail_bottom: bool,
    /// Height of the pod pane when it sits below the table, in pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_height: Option<f32>,
}

impl KubeView {
    pub fn is_default(&self) -> bool {
        self == &KubeView::default()
    }

    /// Whether `namespace`/`name` is starred; `name` is a pod's base name or an object's own.
    pub fn is_favourite(&self, namespace: &str, name: &str) -> bool {
        self.favourites
            .iter()
            .any(|f| f.in_namespace(namespace) && f.matches(name))
    }

    /// Stars it, or unstars it when it was starred.
    /// Changes the star `namespace`/`old` to cover `pattern` (a name or a `*` wildcard).
    pub fn set_favourite_pattern(&mut self, namespace: &str, old: &str, pattern: &str) {
        let pattern = pattern.trim();
        if pattern.is_empty() {
            return;
        }
        if let Some(f) = self
            .favourites
            .iter_mut()
            .find(|f| f.name == old && f.namespace == namespace)
        {
            f.name = pattern.to_owned();
        }
    }

    pub fn toggle_favourite(&mut self, namespace: &str, name: &str) {
        let before = self.favourites.len();
        self.favourites
            .retain(|f| !(f.name == name && f.namespace == namespace));
        if self.favourites.len() == before {
            self.favourites.push(Favourite {
                namespace: namespace.to_owned(),
                name: name.to_owned(),
            });
        }
    }
}

/// A starred object. A blank namespace matches every namespace.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Favourite {
    pub namespace: String,
    pub name: String,
}

impl Favourite {
    pub fn in_namespace(&self, namespace: &str) -> bool {
        self.namespace.is_empty() || self.namespace == namespace
    }

    /// The name itself, or a wildcard such as `doors-*` where `*` stands for any run of characters.
    pub fn matches(&self, name: &str) -> bool {
        let mut parts = self.name.split('*');
        let first = parts.next().unwrap_or_default();
        let Some(mut rest) = name.strip_prefix(first) else {
            return false;
        };
        let mut parts: Vec<&str> = parts.collect();
        let Some(last) = parts.pop() else {
            return rest.is_empty();
        };
        for p in parts {
            match rest.find(p) {
                Some(i) => rest = &rest[i + p.len()..],
                None => return false,
            }
        }
        rest.len() >= last.len() && rest.ends_with(last)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnPrefs {
    /// Column keys not shown, such as `node`.
    pub hidden: Vec<String>,
    /// Widths the user dragged to, by column key.
    pub widths: BTreeMap<String, f32>,
}

/// A named set of panels on the DevOps page. Panels run against the environment picked.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dashboard {
    pub name: String,
    pub panels: Vec<Panel>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Panel {
    Pods {
        #[serde(default)]
        title: String,
        #[serde(flatten)]
        filter: PodFilter,
    },
    Logs {
        #[serde(default)]
        title: String,
        #[serde(flatten)]
        query: LogQuery,
    },
}

impl Default for Panel {
    fn default() -> Self {
        Panel::Pods {
            title: String::new(),
            filter: PodFilter::default(),
        }
    }
}

impl Panel {
    pub fn title(&self) -> &str {
        match self {
            Panel::Pods { title, .. } | Panel::Logs { title, .. } => title,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starred_log_groups_round_trip_and_a_region_reads_its_environments() {
        let c: DevopsConfig =
            serde_saphyr::from_str("log_stars:\n  integration: [/ecs/doors-api]\n").unwrap();
        assert_eq!(c.starred_groups("integration/US"), ["/ecs/doors-api"]);
        assert!(c.starred_groups("staging").is_empty());
        let back: DevopsConfig = serde_json::from_value(serde_json::to_value(&c).unwrap()).unwrap();
        assert_eq!(back.log_stars, c.log_stars);
        let c: DevopsConfig =
            serde_saphyr::from_str("s3_logs:\n  integration: [doors-logs/cloudfront/]\n").unwrap();
        assert_eq!(c.s3_places("integration/US"), ["doors-logs/cloudfront/"]);
    }

    const YAML: &str = r#"
environments:
  - name: integration
    kube: { context: int-cluster, namespaces: [doors, alarms] }
    aws: { profile: int-readonly, region: ap-southeast-2 }
    log_groups: [/aws/lambda/doors-api, /ecs/alarms]
  - name: staging
    kube: { context: stg-cluster }
    prometheus_url: http://prometheus.staging:9090
environment: staging
view: aws
dashboards:
  - name: Doors
    panels:
      - type: pods
        title: Doors pods
        namespace: doors
        selector: app=doors
      - type: logs
        title: Doors errors
        filter: ERROR
        minutes: 30
"#;

    const OLD: &str = r#"
kube_contexts:
  - name: dev-cluster
    namespaces: [doors]
  - name: staging
cloudwatch:
  trace_field: requestId
  sources:
    - name: staging
      profile: stg
      region: ap-southeast-2
      log_groups: [/ecs/stg]
    - name: api
      log_groups: [/aws/lambda/doors-api]
"#;

    #[test]
    fn reads_environments_and_dashboards() {
        let c: DevopsConfig = serde_saphyr::from_str(YAML).unwrap();
        let int = c.env("integration").unwrap();
        assert_eq!(int.kube.namespaces, ["doors", "alarms"]);
        assert_eq!(int.aws.profile, "int-readonly");
        assert_eq!(c.current_env().unwrap().name, "staging");
        assert_eq!(c.view, Some(DevopsView::Aws));
        assert_eq!(
            c.env("staging").unwrap().prometheus_url.as_deref(),
            Some("http://prometheus.staging:9090")
        );
        // Only environments with log groups are sources.
        let sources = c.sources();
        assert_eq!(sources.len(), 1);
        assert_eq!(
            (sources[0].name.as_str(), sources[0].log_groups.len()),
            ("integration", 2)
        );
        let Panel::Pods { filter, .. } = &c.dashboards[0].panels[0] else {
            panic!("expected a pods panel");
        };
        assert_eq!(filter.selector.as_deref(), Some("app=doors"));
        let Panel::Logs { query, title } = &c.dashboards[0].panels[1] else {
            panic!("expected a logs panel");
        };
        assert_eq!((title.as_str(), query.minutes), ("Doors errors", 30));
        assert_eq!(c.trace_fields(), DEFAULT_TRACE_FIELDS);
    }

    #[test]
    fn an_environment_with_no_cluster_profile_or_logs_is_prometheus_only() {
        let mut e = Environment {
            name: "production".into(),
            prometheus_url: Some("https://prom".into()),
            ..Default::default()
        };
        assert!(e.prometheus_only());
        e.regions.push(Region {
            name: "US".into(),
            context: "pus".into(),
            ..Default::default()
        });
        assert!(!e.prometheus_only(), "a region's cluster counts");
    }

    #[test]
    fn a_forgotten_environment_falls_back_to_the_first() {
        let mut c: DevopsConfig = serde_saphyr::from_str(YAML).unwrap();
        c.environment = Some("gone".into());
        assert_eq!(c.current_env().unwrap().name, "integration");
        assert!(DevopsConfig::default().current_env().is_none());
    }

    #[test]
    fn regions_split_into_one_target_each_and_the_picked_one_is_remembered() {
        let v = serde_json::json!({"environment": "integration", "region": "US", "environments": [
            {"name": "integration", "kube": {"namespaces": ["ns"]}, "aws": {"profile": "integration"},
             "log_groups": ["/app"], "prometheus_url": "https://prom", "regions": [
                {"name": "AU", "region": "ap-southeast-2", "context": "iau"},
                {"name": "US", "region": "us-east-1", "context": "ius", "prometheus_url": "https://prom-us"}]},
            {"name": "staging", "kube": {"context": "sau"}}]});
        let c: DevopsConfig = serde_json::from_value(v).unwrap();
        assert_eq!(c.current_target().as_deref(), Some("integration/US"));
        let split = c.by_region();
        let names: Vec<_> = split.environments.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["integration/AU", "integration/US", "staging"]);
        let us = split.env("integration/US").unwrap();
        let au = split.env("integration/AU").unwrap();
        assert_eq!(
            us.prometheus_url.as_deref(),
            Some("https://prom-us"),
            "the region's own"
        );
        assert_eq!(
            au.prometheus_url.as_deref(),
            Some("https://prom"),
            "else the environment's"
        );
        assert_eq!(
            (us.aws.region.as_str(), us.kube.context.as_str()),
            ("us-east-1", "ius")
        );
        assert_eq!(
            (
                us.aws.profile.as_str(),
                us.kube.namespaces.len(),
                us.log_groups.len()
            ),
            ("integration", 1, 1)
        );
        let mut gone = c.clone();
        gone.region = Some("EU".into());
        assert_eq!(
            gone.current_target().as_deref(),
            Some("integration/AU"),
            "falls back to the first"
        );
        gone.environment = Some("staging".into());
        assert_eq!(gone.current_target().as_deref(), Some("staging"));
    }

    #[test]
    fn old_contexts_and_sources_read_as_environments() {
        let c: DevopsConfig = serde_saphyr::from_str(OLD).unwrap();
        let names: Vec<_> = c.environments.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["staging", "api", "dev-cluster"]);
        let stg = c.env("staging").unwrap();
        assert_eq!(stg.kube.context, "staging", "joined by name");
        assert_eq!(stg.aws.profile, "stg");
        assert_eq!(c.env("dev-cluster").unwrap().kube.namespaces, ["doors"]);
        assert!(c.env("api").unwrap().kube.is_empty());
        assert_eq!(c.trace_fields(), ["requestId"]);
        // Written back in the new shape only.
        let out = serde_json::to_value(&c).unwrap();
        assert!(out.get("kube_contexts").is_none());
        assert!(out["cloudwatch"].get("sources").is_none());
    }

    #[test]
    fn one_old_context_and_one_source_make_one_environment() {
        let c = environments_from(
            &[KubeContext {
                name: "arn:aws:eks:x:cluster/int".into(),
                namespaces: Vec::new(),
            }],
            &[CloudWatchSource {
                name: "int".into(),
                log_groups: vec!["/ecs/int".into()],
                ..Default::default()
            }],
        );
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].kube.context, "arn:aws:eks:x:cluster/int");
    }

    #[test]
    fn the_raw_file_is_rewritten_once_and_kept_when_environments_exist() {
        let mut raw: Value = serde_saphyr::from_str(&format!("devops:\n{}", indent(OLD))).unwrap();
        assert!(migrate_raw(&mut raw));
        let d = &raw["devops"];
        assert!(d.get("kube_contexts").is_none());
        assert!(d["cloudwatch"].get("sources").is_none());
        assert_eq!(d["cloudwatch"]["trace_field"], "requestId");
        assert_eq!(d["environments"].as_array().unwrap().len(), 3);
        // The typed read of the rewritten file matches the read of the old one.
        let typed: DevopsConfig = serde_json::from_value(d.clone()).unwrap();
        assert_eq!(typed, serde_saphyr::from_str::<DevopsConfig>(OLD).unwrap());
        assert!(!migrate_raw(&mut raw), "nothing left to move");

        let mut both = serde_json::json!({ "devops": {
            "environments": [{ "name": "integration" }],
            "kube_contexts": [{ "name": "old" }],
        }});
        assert!(migrate_raw(&mut both));
        assert_eq!(both["devops"]["environments"].as_array().unwrap().len(), 1);
    }

    fn indent(s: &str) -> String {
        s.lines().map(|l| format!("  {l}\n")).collect()
    }

    #[test]
    fn holds_no_secrets() {
        let c: DevopsConfig = serde_saphyr::from_str(YAML).unwrap();
        let out = serde_json::to_string(&c).unwrap().to_lowercase();
        for word in ["secret", "token", "password", "access_key", "session"] {
            assert!(!out.contains(word), "devops config should not hold {word}");
        }
    }

    #[test]
    fn the_kubernetes_view_round_trips_and_favourites_toggle() {
        let yaml = "kube:\n  kind: services\n  show_all: true\n  favourites:\n    - { namespace: doors, name: doors-api }\n  columns:\n    pods: { hidden: [node], widths: { name: 320 } }\n  detail_width: 520\n  detail_bottom: true\n  detail_height: 300\n";
        let mut c: DevopsConfig = serde_saphyr::from_str(yaml).unwrap();
        assert!(c.kube.detail_bottom);
        assert_eq!(c.kube.detail_height, Some(300.0));
        assert_eq!(c.kube.kind, Some(KubeKind::Services));
        assert!(c.kube.is_favourite("doors", "doors-api"));
        assert!(!c.kube.is_favourite("alarms", "doors-api"));
        assert_eq!(c.kube.columns["pods"].hidden, ["node"]);
        assert_eq!(c.kube.columns["pods"].widths["name"], 320.0);
        let back: DevopsConfig = serde_json::from_value(serde_json::to_value(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        c.kube
            .set_favourite_pattern("doors", "doors-api", "  doors-*  ");
        assert!(
            c.kube.is_favourite("doors", "doors-worker-7d9c5-abcde"),
            "the pattern now covers it"
        );
        c.kube.set_favourite_pattern("doors", "doors-*", " ");
        assert_eq!(
            c.kube.favourites[0].name, "doors-*",
            "a blank pattern is ignored"
        );
        c.kube
            .set_favourite_pattern("doors", "doors-*", "doors-api");
        c.kube.toggle_favourite("doors", "doors-api");
        assert!(c.kube.favourites.is_empty());
        // An emptied list is still written, so a merge patch clears it.
        assert_eq!(
            serde_json::to_value(&c.kube).unwrap()["favourites"],
            serde_json::json!([])
        );
        c.kube.toggle_favourite("", "alarms-worker");
        assert!(
            c.kube.is_favourite("any", "alarms-worker"),
            "blank namespace matches all"
        );
        c.kube.toggle_favourite("doors", "doors-*-api");
        assert!(c.kube.is_favourite("doors", "doors-v2-api"), "a wildcard");
        assert!(c.kube.is_favourite("doors", "doors--api"));
        assert!(!c.kube.is_favourite("doors", "doors-api-x"));
        assert!(DevopsConfig::default().kube.is_default());
        assert!(
            serde_json::to_value(DevopsConfig::default())
                .unwrap()
                .get("kube")
                .is_none()
        );
    }

    #[test]
    fn one_trace_field_replaces_the_defaults() {
        let mut c = DevopsConfig::default();
        c.cloudwatch.trace_field = Some(" requestId ".into());
        assert_eq!(c.trace_fields(), ["requestId"]);
        assert_eq!(c.refresh_secs, 15);
    }
}
