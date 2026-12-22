//! Canned Kubernetes and CloudWatch answers for the demo profile, so it never reads the real
//! kubeconfig or AWS profile. Built from the same fixtures as the tests.

use super::*;

fn items<T: serde::de::DeserializeOwned>(json: &str) -> Vec<T> {
    serde_json::from_str::<serde_json::Value>(json)
        .ok()
        .and_then(|v| serde_json::from_value(v["items"].clone()).ok())
        .unwrap_or_default()
}

fn pods() -> Vec<K8sPod> {
    items(include_str!("fixtures/pods.json"))
}

/// The demo cluster: the fixture pods and objects, whatever context is asked for.
pub struct DemoKube;

#[async_trait]
impl KubeApi for DemoKube {
    async fn current_context(&self) -> Result<String, String> {
        Ok("demo".into())
    }
    async fn pods(
        &self,
        _: &str,
        namespace: Option<&str>,
        _: Option<&str>,
    ) -> Result<Vec<K8sPod>, String> {
        Ok(pods()
            .into_iter()
            .filter(|p| namespace.is_none() || p.metadata.namespace.as_deref() == namespace)
            .collect())
    }
    async fn pod(&self, _: &str, _: &str, name: &str) -> Result<K8sPod, String> {
        pods()
            .into_iter()
            .find(|p| p.metadata.name.as_deref() == Some(name))
            .ok_or_else(|| format!("no demo pod named {name}"))
    }
    async fn events(&self, _: &str, _: &str, _: &str) -> Result<Vec<K8sEvent>, String> {
        Ok(items(include_str!("fixtures/events.json")))
    }
    async fn logs(&self, _: &str, _: &str, _: &str, c: &str, _: u32) -> Result<String, String> {
        Ok(format!(
            "{c} starting\n{c} listening on :8080\n{c} level=warn slow request 1.2s\n"
        ))
    }
    async fn resources(
        &self,
        kind: KubeKind,
        _: &str,
        _: Option<&str>,
    ) -> Result<KubeObjects, String> {
        Ok(match kind {
            KubeKind::Pods => KubeObjects::Pods(pods()),
            KubeKind::Deployments => {
                KubeObjects::Deployments(items(include_str!("fixtures/deployments.json")))
            }
            KubeKind::Services => {
                KubeObjects::Services(items(include_str!("fixtures/services.json")))
            }
            KubeKind::Ingresses => {
                KubeObjects::Ingresses(items(include_str!("fixtures/ingresses.json")))
            }
            KubeKind::CronJobs => {
                KubeObjects::CronJobs(items(include_str!("fixtures/cronjobs.json")))
            }
            KubeKind::Jobs => KubeObjects::Jobs(items(include_str!("fixtures/jobs.json"))),
        })
    }
    async fn timed_logs(
        &self,
        _: &str,
        _: &str,
        _: &str,
        c: &str,
        _: Option<Timestamp>,
        _: u32,
    ) -> Result<String, String> {
        let now = chrono::Utc::now();
        let at = |secs: i64| (now - chrono::Duration::seconds(secs)).to_rfc3339();
        Ok(format!(
            "{} {c} started\n{} {c} level=warn slow request 1.2s\n{} {c} level=error upstream timed out\n",
            at(90),
            at(45),
            at(5)
        ))
    }
}

/// Demo CloudWatch: a few lines per group in the asked window, two sharing a trace id.
pub struct DemoLogs;

fn demo_events(group: &str, start_ms: i64, end_ms: i64) -> Vec<RawEvent> {
    let span = (end_ms - start_ms).max(1);
    let at = |part: i64| start_ms + span * part / 10;
    let name = group.rsplit('/').next().unwrap_or(group);
    vec![
        RawEvent {
            at_ms: at(2),
            stream: Some(format!("{name}/1")),
            message: format!(r#"{{"msg":"{name} request in","trace_id":"demo-trace-1"}}"#),
        },
        RawEvent {
            at_ms: at(5),
            stream: Some(format!("{name}/1")),
            message: format!(r#"{{"msg":"{name} took 1200 ms","level":"warn"}}"#),
        },
        RawEvent {
            at_ms: at(8),
            stream: Some(format!("{name}/2")),
            message: format!(
                r#"{{"msg":"{name} upstream timed out","level":"error","trace_id":"demo-trace-1"}}"#
            ),
        },
    ]
}

/// The demo account's log groups and their sizes, for the Logs page's group browser.
const DEMO_GROUPS: [(&str, i64); 6] = [
    ("/ecs/doors-api", 48_000_000),
    ("/ecs/alarms-api", 12_500_000),
    ("/ecs/web-bff", 7_200_000),
    ("/aws/lambda/login", 900_000),
    ("/aws/lambda/badge-printer", 64_000),
    ("/aws/apigateway/cc-gateway", 3_300_000),
];

#[async_trait]
impl LogsApi for DemoLogs {
    async fn insights(
        &self,
        _: &CloudWatchSource,
        req: &InsightsRequest,
    ) -> Result<Vec<InsightsRow>, String> {
        let mut rows = Vec::new();
        for g in &req.groups {
            for e in demo_events(g, req.start_secs * 1000, req.end_secs * 1000) {
                let ts = chrono::DateTime::from_timestamp_millis(e.at_ms)
                    .map(|t| t.format("%Y-%m-%d %H:%M:%S%.3f").to_string())
                    .unwrap_or_default();
                rows.push(vec![
                    ("@timestamp".to_owned(), ts),
                    ("@log".to_owned(), format!("000000000000:{g}")),
                    ("@message".to_owned(), e.message),
                ]);
            }
        }
        rows.truncate(req.limit as usize);
        Ok(rows)
    }
    async fn filter(
        &self,
        _: &CloudWatchSource,
        group: &str,
        pattern: Option<&str>,
        start_ms: i64,
        end_ms: i64,
        limit: u32,
    ) -> Result<Vec<RawEvent>, String> {
        let mut out: Vec<RawEvent> = demo_events(group, start_ms, end_ms)
            .into_iter()
            .filter(|e| pattern.is_none_or(|p| e.message.contains(p.trim_matches('"'))))
            .collect();
        out.truncate(limit as usize);
        Ok(out)
    }
    async fn probe(&self, _: &CloudWatchSource) -> Result<(), String> {
        Ok(())
    }
    async fn last_event(&self, _: &CloudWatchSource, _: &str) -> Result<Option<i64>, String> {
        Ok(Some(chrono::Utc::now().timestamp_millis() - 5_000))
    }
    async fn groups(
        &self,
        _: &CloudWatchSource,
    ) -> Result<Vec<pabrica_core::LogGroupInfo>, String> {
        Ok(DEMO_GROUPS
            .iter()
            .map(|(name, bytes)| pabrica_core::LogGroupInfo {
                name: (*name).to_owned(),
                stored_bytes: Some(*bytes),
                retention_days: Some(30),
                ..Default::default()
            })
            .collect())
    }
}

impl Devops {
    /// The demo profile's DevOps: canned answers, no kubeconfig, AWS or network.
    pub fn demo() -> Self {
        Self::new(Arc::new(DemoKube), Arc::new(DemoLogs)).with_s3(Arc::new(DemoS3))
    }
}

#[cfg(test)]
mod demo_tests {
    use super::*;

    #[tokio::test]
    async fn the_demo_backends_answer_without_a_cluster_or_aws() {
        let k = DemoKube;
        assert!(!k.pods("demo", None, None).await.unwrap().is_empty());
        assert!(
            !k.pods("demo", Some("doors"), None)
                .await
                .unwrap()
                .is_empty()
        );
        let src = CloudWatchSource::default();
        let req = InsightsRequest {
            groups: vec!["/ecs/doors-api".into()],
            query: String::new(),
            start_secs: 0,
            end_secs: 600,
            limit: 100,
        };
        assert_eq!(DemoLogs.insights(&src, &req).await.unwrap().len(), 3);
        let hits = DemoLogs
            .filter(&src, "/ecs/doors-api", Some("timed out"), 0, 600_000, 100)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
    }
}
