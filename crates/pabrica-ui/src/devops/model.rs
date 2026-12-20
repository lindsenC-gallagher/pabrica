//! Pure helpers for the DevOps page: ages, filters and dashboard edits.

use pabrica_config::{Dashboard, DevopsConfig, Panel};
use pabrica_core::{Command, LogQuery, Pod, PodFilter, Timestamp};

/// `kubectl`-style age: `45s`, `12m`, `5h`, `3d`.
pub fn age(created: Option<Timestamp>, now: Timestamp) -> String {
    let Some(c) = created else {
        return "-".into();
    };
    let s = (now - c).num_seconds().max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// Every word of `text` appears in the pod's context, namespace, name, status or node.
pub fn pod_matches(p: &Pod, text: &str) -> bool {
    let hay = format!(
        "{} {} {} {} {}",
        p.context,
        p.namespace,
        p.name,
        p.status,
        p.node.as_deref().unwrap_or("")
    )
    .to_lowercase();
    text.split_whitespace()
        .all(|w| hay.contains(&w.to_lowercase()))
}

/// Statuses that mean something is wrong, shown in red.
pub fn pod_unhealthy(p: &Pod) -> bool {
    !matches!(p.status.as_str(), "Running" | "Completed" | "Succeeded")
        || p.ready
            .split_once('/')
            .is_some_and(|(a, b)| a != b && p.status == "Running")
}

/// The `devops` section of `config.get`'s JSON; anything unreadable is the default.
pub fn devops_of(config: &serde_json::Value) -> DevopsConfig {
    config
        .get("devops")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// The config patch that saves `dashboards`. Merge patches replace arrays whole.
pub fn dashboards_patch(dashboards: &[Dashboard]) -> serde_json::Value {
    serde_json::json!({ "devops": { "dashboards": dashboards } })
}

/// A name no dashboard has yet: "Dashboard", then "Dashboard 2", ...
pub fn new_dashboard_name(dashboards: &[Dashboard]) -> String {
    (1..)
        .map(|n| {
            if n == 1 {
                "Dashboard".to_owned()
            } else {
                format!("Dashboard {n}")
            }
        })
        .find(|n| !dashboards.iter().any(|d| &d.name == n))
        .unwrap_or_default()
}

/// Adds `panel` to dashboard `ix`, or to a new dashboard when there is none.
pub fn add_panel(dashboards: &mut Vec<Dashboard>, ix: Option<usize>, panel: Panel) -> usize {
    match ix.filter(|i| *i < dashboards.len()) {
        Some(i) => {
            dashboards[i].panels.push(panel);
            i
        }
        None => {
            dashboards.push(Dashboard {
                name: new_dashboard_name(dashboards),
                panels: vec![panel],
            });
            dashboards.len() - 1
        }
    }
}

pub fn pods_panel(filter: &PodFilter, text: &str) -> Panel {
    let mut f = filter.clone();
    let text = text.trim();
    // A plain word typed in the filter box is most often a namespace.
    if f.namespace.is_none() && !text.is_empty() && !text.contains(' ') {
        f.namespace = Some(text.to_owned());
    }
    let title = match (&f.namespace, &f.selector) {
        (Some(ns), Some(sel)) => format!("Pods in {ns} ({sel})"),
        (Some(ns), None) => format!("Pods in {ns}"),
        (None, Some(sel)) => format!("Pods ({sel})"),
        (None, None) => "Pods".to_owned(),
    };
    Panel::Pods { title, filter: f }
}

pub fn logs_panel(query: &LogQuery) -> Panel {
    let title = if query.filter.trim().is_empty() {
        format!("Logs, last {} min", query.minutes)
    } else {
        format!("Logs: {}", query.filter.trim())
    };
    Panel::Logs {
        title,
        // Saved without environment or groups: the panel runs against whichever is picked.
        query: LogQuery {
            sources: Vec::new(),
            groups: Vec::new(),
            ..query.clone()
        },
    }
}

/// `filter` scoped to environment `env`, which wins over any context it names.
pub fn env_pods(env: Option<&str>, filter: &PodFilter) -> PodFilter {
    match env {
        Some(e) => PodFilter {
            env: Some(e.to_owned()),
            context: None,
            ..filter.clone()
        },
        None => filter.clone(),
    }
}

/// The call a dashboard panel makes, against environment `env` when one is picked.
pub fn panel_command(panel: &Panel, env: Option<&str>) -> Command {
    match panel {
        Panel::Pods { filter, .. } => Command::DevopsPods {
            filter: env_pods(env, filter),
        },
        Panel::Logs { query, .. } => {
            let mut q = query.clone();
            if let Some(e) = env {
                q.sources = vec![e.to_owned()];
            }
            Command::DevopsLogsQuery(q)
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone, Utc};

    use super::*;

    fn pod(status: &str, ready: &str) -> Pod {
        Pod {
            context: "dev".into(),
            namespace: "doors".into(),
            name: "doors-api-1".into(),
            ready: ready.into(),
            status: status.into(),
            restarts: 0,
            created: None,
            node: Some("node-a".into()),
            labels: Default::default(),
        }
    }

    #[test]
    fn ages_read_like_kubectl() {
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap();
        assert_eq!(age(Some(now - Duration::seconds(45)), now), "45s");
        assert_eq!(age(Some(now - Duration::minutes(12)), now), "12m");
        assert_eq!(age(Some(now - Duration::hours(5)), now), "5h");
        assert_eq!(age(Some(now - Duration::days(3)), now), "3d");
        assert_eq!(age(None, now), "-");
    }

    #[test]
    fn filter_matches_every_word() {
        let p = pod("CrashLoopBackOff", "0/1");
        assert!(pod_matches(&p, "doors crash"));
        assert!(pod_matches(&p, "NODE-A"));
        assert!(!pod_matches(&p, "alarms"));
        assert!(pod_unhealthy(&p));
        assert!(!pod_unhealthy(&pod("Running", "2/2")));
        assert!(pod_unhealthy(&pod("Running", "1/2")));
    }

    #[test]
    fn saving_a_panel_makes_a_dashboard_when_there_is_none() {
        let mut d = Vec::new();
        let i = add_panel(&mut d, None, pods_panel(&PodFilter::default(), "doors"));
        assert_eq!((i, d[0].name.as_str()), (0, "Dashboard"));
        let Panel::Pods { filter, title } = &d[0].panels[0] else {
            panic!("expected pods");
        };
        assert_eq!(filter.namespace.as_deref(), Some("doors"));
        assert_eq!(title, "Pods in doors");
        add_panel(&mut d, Some(0), logs_panel(&LogQuery::default()));
        assert_eq!(d[0].panels.len(), 2);
        assert_eq!(new_dashboard_name(&d), "Dashboard 2");
        let patch = dashboards_patch(&d);
        assert_eq!(
            patch["devops"]["dashboards"][0]["panels"][1]["type"],
            "logs"
        );
    }

    #[test]
    fn reads_the_devops_section_of_the_config() {
        let v = serde_json::json!({"devops": {"refresh_secs": 5, "cloudwatch": {"sources": [
            {"name": "api", "log_groups": ["/ecs/api"]}]}}});
        let c = devops_of(&v);
        assert_eq!(c.refresh_secs, 5);
        assert_eq!(
            c.environments[0].name, "api",
            "old sources read as environments"
        );
        assert_eq!(devops_of(&serde_json::json!({})).refresh_secs, 15);
    }

    #[test]
    fn dashboard_panels_run_against_the_picked_environment() {
        let old = PodFilter {
            context: Some("old-cluster".into()),
            namespace: Some("doors".into()),
            ..Default::default()
        };
        let Command::DevopsPods { filter } = panel_command(&pods_panel(&old, ""), Some("staging"))
        else {
            panic!("expected pods");
        };
        assert_eq!(filter.env.as_deref(), Some("staging"));
        assert_eq!(filter.context, None);
        assert_eq!(filter.namespace.as_deref(), Some("doors"));

        let q = LogQuery {
            sources: vec!["integration".into()],
            groups: vec!["/ecs/int".into()],
            filter: "ERROR".into(),
            ..Default::default()
        };
        let panel = logs_panel(&q);
        let Command::DevopsLogsQuery(run) = panel_command(&panel, Some("staging")) else {
            panic!("expected logs");
        };
        assert_eq!(run.sources, ["staging"]);
        assert!(
            run.groups.is_empty(),
            "groups belong to the environment saved from"
        );
        assert_eq!(run.filter, "ERROR");
        // No environment set up: the panel runs as saved.
        let Command::DevopsPods { filter } = panel_command(&pods_panel(&old, ""), None) else {
            panic!("expected pods");
        };
        assert_eq!(filter.context.as_deref(), Some("old-cluster"));
    }
}
