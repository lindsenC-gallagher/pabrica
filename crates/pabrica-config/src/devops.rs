//! `devops.*`: which Kubernetes contexts and CloudWatch log groups the DevOps page reads, and
//! saved dashboards. Holds no credentials: kubectl and the aws CLI use their own files.

use pabrica_core::{LogQuery, PodFilter};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DevopsConfig {
    /// Contexts to list pods from; empty means kubectl's current context.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kube_contexts: Vec<KubeContext>,
    pub cloudwatch: CloudWatchConfig,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dashboards: Vec<Dashboard>,
    /// Seconds between pod refreshes while the page shows; 0 turns it off.
    pub refresh_secs: u32,
}

impl Default for DevopsConfig {
    fn default() -> Self {
        Self {
            kube_contexts: Vec::new(),
            cloudwatch: CloudWatchConfig::default(),
            dashboards: Vec::new(),
            refresh_secs: 15,
        }
    }
}

impl DevopsConfig {
    pub fn source(&self, name: &str) -> Option<&CloudWatchSource> {
        self.cloudwatch.sources.iter().find(|s| s.name == name)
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KubeContext {
    /// The kubeconfig context name.
    pub name: String,
    /// Namespaces to list; empty means all.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub namespaces: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudWatchConfig {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<CloudWatchSource>,
    /// The log field that holds the trace id; unset tries the common names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_field: Option<String>,
}

/// Log groups in one account and region, read with an aws CLI profile.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudWatchSource {
    pub name: String,
    /// A profile from `~/.aws/config`; empty uses the CLI's default.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub profile: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub region: String,
    pub log_groups: Vec<String>,
}

/// A named set of panels on the DevOps page.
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

    const YAML: &str = r#"
kube_contexts:
  - name: dev-cluster
    namespaces: [doors, alarms]
cloudwatch:
  sources:
    - name: api
      profile: dev-readonly
      region: ap-southeast-2
      log_groups: [/aws/lambda/doors-api, /ecs/alarms]
dashboards:
  - name: Doors
    panels:
      - type: pods
        title: Doors pods
        context: dev-cluster
        namespace: doors
        selector: app=doors
      - type: logs
        title: Doors errors
        sources: [api]
        filter: ERROR
        minutes: 30
"#;

    #[test]
    fn reads_contexts_sources_and_dashboards() {
        let c: DevopsConfig = serde_saphyr::from_str(YAML).unwrap();
        assert_eq!(c.kube_contexts[0].namespaces, ["doors", "alarms"]);
        assert_eq!(c.source("api").unwrap().log_groups.len(), 2);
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
    fn holds_no_secrets() {
        let c: DevopsConfig = serde_saphyr::from_str(YAML).unwrap();
        let out = serde_json::to_string(&c).unwrap().to_lowercase();
        for word in ["secret", "token", "password", "access_key", "session"] {
            assert!(!out.contains(word), "devops config should not hold {word}");
        }
    }

    #[test]
    fn one_trace_field_replaces_the_defaults() {
        let mut c = DevopsConfig::default();
        c.cloudwatch.trace_field = Some(" requestId ".into());
        assert_eq!(c.trace_fields(), ["requestId"]);
    }
}
