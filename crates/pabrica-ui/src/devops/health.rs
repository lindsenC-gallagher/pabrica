//! The colour of each part of a runbook's diagram, from pods, metrics and open incidents. What
//! cannot be read is grey, and never green.

use gpui::Hsla;
use gpui_component::{Colorize as _, Theme};
use pabrica_config::Check;
use pabrica_core::devops::{MetricSeries, MetricsQuery, PodFilter};
use pabrica_core::{Command, EngineError, Incident, Pod, Reply};

use super::metrics::{short_number, with_environment};
use super::model::pod_unhealthy;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Health {
    Good,
    Bad,
    Unknown,
}

impl Health {
    /// The fill, and the text on it.
    pub fn colours(self, theme: &Theme) -> (Hsla, Hsla) {
        match self {
            Health::Good => (theme.success, theme.success_foreground),
            Health::Bad => (theme.danger, theme.danger_foreground),
            Health::Unknown => (theme.muted_foreground, theme.background),
        }
    }

    /// Said beside the colour, for those who cannot tell green from red.
    pub fn label(self) -> &'static str {
        match self {
            Health::Good => "Good",
            Health::Bad => "Bad",
            Health::Unknown => "Unknown",
        }
    }
}

/// The read behind `check`. None for an alarm, which the page has already.
pub(super) fn command(
    check: &Check,
    env: Option<&str>,
    (start, end): (i64, i64),
) -> Option<Command> {
    match check {
        Check::Alarm(_) => None,
        Check::Pods { namespace, .. } => Some(Command::DevopsPods {
            filter: PodFilter {
                env: env.map(str::to_owned),
                namespace: namespace.clone(),
                ..Default::default()
            },
        }),
        Check::Prometheus { query, .. } => {
            let env = env.unwrap_or_default();
            Some(Command::MetricsQuery(MetricsQuery {
                env: env.to_owned(),
                query: with_environment(query, env.split('/').next().unwrap_or_default()),
                range_secs: 0,
                step_secs: u32::try_from((end - start) / 200).unwrap_or(0).max(10),
                end: Some(end),
            }))
        }
    }
}

pub(super) fn judge(check: &Check, got: Result<Reply, EngineError>) -> (Health, String) {
    match (check, got) {
        (Check::Pods { name, .. }, Ok(Reply::Pods(list))) => {
            let mine = |p: &str| {
                p.strip_prefix(name.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
            };
            // One that is going away says nothing: each deploy has some.
            let stays = |p: &&Pod| p.status != "Terminating" && mine(&p.name);
            let pods: Vec<_> = list.pods.iter().filter(stays).collect();
            let bad = pods.iter().filter(|p| pod_unhealthy(p)).count();
            let count = match pods.len() {
                1 => "1 pod".to_owned(),
                n => format!("{n} pods"),
            };
            match (bad, list.errors.first()) {
                (1.., _) => (Health::Bad, format!("{count}, {bad} not healthy")),
                (0, Some(e)) => (Health::Unknown, e.clone()),
                (0, None) if pods.is_empty() => {
                    (Health::Unknown, format!("no pod is named {name}"))
                }
                (0, None) => (Health::Good, format!("{count}, all healthy")),
            }
        }
        (
            Check::Prometheus {
                red_below,
                red_above,
                ..
            },
            Ok(Reply::Metrics(series)),
        ) => values(&series, *red_below, *red_above),
        (_, Ok(other)) => (Health::Unknown, format!("Unexpected reply: {other:?}")),
        (_, Err(e)) => (Health::Unknown, e.message),
    }
}

/// Bad as soon as one series is past a limit.
fn values(series: &[MetricSeries], below: Option<f64>, above: Option<f64>) -> (Health, String) {
    let last = series.iter().map(|s| s.points.last().map(|p| p.1));
    let all: Vec<f64> = last.map(|v| v.unwrap_or(f64::NAN)).collect();
    let low = |v: f64| below.is_some_and(|b| v < b);
    let high = |v: f64| above.is_some_and(|a| v > a);
    if let Some(v) = all.iter().copied().find(|v| low(*v)) {
        let limit = short_number(below.unwrap_or_default());
        return (Health::Bad, format!("{} is below {limit}", short_number(v)));
    }
    if let Some(v) = all.iter().copied().find(|v| high(*v)) {
        let limit = short_number(above.unwrap_or_default());
        return (Health::Bad, format!("{} is above {limit}", short_number(v)));
    }
    match all.first() {
        None => (Health::Unknown, "the query has no data".into()),
        Some(_) if all.iter().any(|v| v.is_nan()) => {
            (Health::Unknown, "a series has no value".into())
        }
        Some(v) => (Health::Good, format!("now {}", short_number(*v))),
    }
}

/// Bad with an open incident. Never good without one: the page may not follow that service.
pub(super) fn alarm(
    service: &str,
    incidents: Option<&Result<Vec<Incident>, String>>,
) -> (Health, String) {
    let list = match incidents {
        None => return (Health::Unknown, "Loading...".into()),
        Some(Err(e)) => return (Health::Unknown, e.clone()),
        Some(Ok(list)) => list,
    };
    let same = |a: &str| a.trim().to_lowercase() == service.trim().to_lowercase();
    match (list.iter()).find(|i| same(&i.service.name) || same(&i.service.id)) {
        Some(i) => (Health::Bad, i.numbered_title()),
        None => (Health::Unknown, "no open incident".into()),
    }
}

/// `flow` with a colour for each part, over any it has of its own.
pub(super) fn coloured(flow: &str, theme: &Theme, health: impl Fn(&str) -> Health) -> String {
    let mut out = flow.trim_end().to_owned();
    for id in crate::markdown::part_ids(flow) {
        let (fill, text) = health(&id).colours(theme);
        out.push_str(&format!(
            "\nstyle {id} fill:{},stroke:{},color:{}",
            fill.to_hex(),
            theme.border.to_hex(),
            text.to_hex()
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(values: &[f64]) -> Vec<MetricSeries> {
        let one = |v: &f64| MetricSeries {
            legend: String::new(),
            points: vec![(0, 5.), (1, *v)],
        };
        values.iter().map(one).collect()
    }

    #[test]
    fn pods_are_good_only_when_each_one_was_read_and_is_healthy() {
        let check = Check::Pods {
            name: "api".into(),
            namespace: None,
        };
        let pod = |name: &str, status: &str| -> Pod {
            serde_json::from_value(serde_json::json!({
                "context": "dev", "namespace": "a", "name": name, "ready": "1/1",
                "status": status, "restarts": 0
            }))
            .unwrap()
        };
        let all = |pods: &[(&str, &str)], errors: &[&str]| {
            let list = pabrica_core::PodList {
                pods: pods.iter().map(|(n, s)| pod(n, s)).collect(),
                errors: errors.iter().map(|e| (*e).to_owned()).collect(),
            };
            judge(&check, Ok(Reply::Pods(Box::new(list)))).0
        };
        let (up, down) = (("api-1", "Running"), ("api-2", "CrashLoopBackOff"));
        assert_eq!(all(&[up, ("apiary-1", "Error")], &[]), Health::Good);
        assert_eq!(all(&[up, ("api-0", "Terminating")], &[]), Health::Good);
        assert_eq!(all(&[up, down], &["no access"]), Health::Bad);
        assert_eq!(all(&[up], &["no access"]), Health::Unknown);
        assert_eq!(all(&[], &[]), Health::Unknown);
        let failed = EngineError::new(pabrica_core::ErrorCode::NotFound, "no kubectl");
        assert_eq!(judge(&check, Err(failed)).0, Health::Unknown);
    }

    #[test]
    fn an_alarm_is_never_good() {
        let open = |service: &str| -> Result<Vec<Incident>, String> {
            Ok(vec![
                serde_json::from_value(serde_json::json!({
                    "id": "Q1", "title": "t", "status": "triggered", "urgency": "high",
                    "service": { "id": "S", "name": service }, "url": "",
                    "created_at": "2026-12-24T00:00:00Z"
                }))
                .unwrap(),
            ])
        };
        assert_eq!(alarm("Queues", Some(&open("queues"))).0, Health::Bad);
        assert_eq!(alarm("Queues", Some(&open("files"))).0, Health::Unknown);
        assert_eq!(alarm("Queues", Some(&Err("no".into()))).0, Health::Unknown);
        assert_eq!(alarm("Queues", None).0, Health::Unknown);
    }

    #[test]
    fn a_value_past_a_limit_is_bad_and_no_value_is_unknown() {
        for (now, below, above, want) in [
            (&[1.][..], Some(1.), None, Health::Good),
            (&[1., 0.], Some(1.), None, Health::Bad),
            (&[9.], None, Some(5.), Health::Bad),
            (&[9.], Some(1.), Some(10.), Health::Good),
            (&[], Some(1.), None, Health::Unknown),
            (&[f64::NAN], Some(1.), None, Health::Unknown),
            (&[2., f64::NAN], Some(1.), None, Health::Unknown),
        ] {
            assert_eq!(values(&series(now), below, above).0, want, "{now:?}");
        }
    }
}
