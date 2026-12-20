//! Canned kubectl-style JSON and Insights results; nothing here reaches a cluster or AWS.

use std::sync::Mutex;

use chrono::TimeZone;
use pabrica_config::KubeContext;

use super::*;

fn items<T: serde::de::DeserializeOwned>(json: &str) -> Vec<T> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap();
    serde_json::from_value(v["items"].clone()).unwrap()
}

fn pods_fixture() -> Vec<K8sPod> {
    items(include_str!("fixtures/pods.json"))
}

fn insights_fixture() -> Vec<InsightsRow> {
    let v: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/insights.json")).unwrap();
    v["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            row.as_array()
                .unwrap()
                .iter()
                .map(|f| {
                    (
                        f["field"].as_str().unwrap().to_owned(),
                        f["value"].as_str().unwrap().to_owned(),
                    )
                })
                .collect()
        })
        .collect()
}

type PodsCall = (String, Option<String>, Option<String>);

#[derive(Default)]
struct FakeKube {
    /// (context, namespace, selector) of each pods call.
    calls: Mutex<Vec<PodsCall>>,
    fail_context: Option<String>,
}

#[async_trait]
impl KubeApi for FakeKube {
    async fn current_context(&self) -> Result<String, String> {
        Ok("current".into())
    }
    async fn pods(
        &self,
        context: &str,
        namespace: Option<&str>,
        selector: Option<&str>,
    ) -> Result<Vec<K8sPod>, String> {
        self.calls.lock().unwrap().push((
            context.into(),
            namespace.map(Into::into),
            selector.map(Into::into),
        ));
        if self.fail_context.as_deref() == Some(context) {
            return Err("Unauthorized".into());
        }
        Ok(pods_fixture()
            .into_iter()
            .filter(|p| namespace.is_none() || p.metadata.namespace.as_deref() == namespace)
            .collect())
    }
    async fn pod(&self, _: &str, _: &str, name: &str) -> Result<K8sPod, String> {
        pods_fixture()
            .into_iter()
            .find(|p| p.metadata.name.as_deref() == Some(name))
            .ok_or_else(|| "not found".into())
    }
    async fn events(&self, _: &str, _: &str, _: &str) -> Result<Vec<K8sEvent>, String> {
        Ok(items(include_str!("fixtures/events.json")))
    }
    async fn logs(&self, _: &str, _: &str, _: &str, c: &str, tail: u32) -> Result<String, String> {
        Ok(format!("{c} line 1\n{c} line {tail}\n"))
    }
}

#[derive(Default)]
struct FakeLogs {
    requests: Mutex<Vec<InsightsRequest>>,
    filters: Mutex<Vec<(String, Option<String>)>>,
}

#[async_trait]
impl LogsApi for FakeLogs {
    async fn insights(
        &self,
        source: &CloudWatchSource,
        req: &InsightsRequest,
    ) -> Result<Vec<InsightsRow>, String> {
        self.requests.lock().unwrap().push(req.clone());
        if source.name == "expired" {
            return Err("the SSO session has expired or is invalid".into());
        }
        Ok(insights_fixture())
    }
    async fn filter(
        &self,
        _: &CloudWatchSource,
        group: &str,
        pattern: Option<&str>,
        _: i64,
        _: i64,
        _: u32,
    ) -> Result<Vec<RawEvent>, String> {
        self.filters
            .lock()
            .unwrap()
            .push((group.into(), pattern.map(Into::into)));
        let at = |s: i64| 1_766_196_000_000 + s * 1000;
        Ok(match group {
            "/ecs/doors-api" => vec![
                RawEvent {
                    at_ms: at(5),
                    stream: Some("s1".into()),
                    message: r#"{"msg":"opened","trace_id":"abc-1"}"#.into(),
                },
                RawEvent {
                    at_ms: at(1),
                    stream: None,
                    message: "boot".into(),
                },
            ],
            _ => vec![RawEvent {
                at_ms: at(3),
                stream: None,
                message: r#"{"msg":"sent","trace_id":"abc-1"}"#.into(),
            }],
        })
    }
}

fn cfg() -> DevopsConfig {
    let mut c = DevopsConfig::default();
    c.cloudwatch.sources = vec![
        CloudWatchSource {
            name: "api".into(),
            profile: "dev-readonly".into(),
            region: "ap-southeast-2".into(),
            log_groups: vec!["/ecs/doors-api".into(), "/aws/lambda/alarms".into()],
        },
        CloudWatchSource {
            name: "expired".into(),
            profile: "old".into(),
            region: String::new(),
            log_groups: vec!["/x".into()],
        },
    ];
    c
}

fn now() -> Timestamp {
    Utc.with_ymd_and_hms(2026, 12, 20, 2, 5, 0).unwrap()
}

#[test]
fn pods_read_like_kubectl_get_pods() {
    let rows: Vec<Pod> = pods_fixture().iter().map(|p| pod_row("dev", p)).collect();
    let shape: Vec<(&str, &str, &str, u32)> = rows
        .iter()
        .map(|p| {
            (
                p.name.as_str(),
                p.ready.as_str(),
                p.status.as_str(),
                p.restarts,
            )
        })
        .collect();
    assert_eq!(
        shape,
        [
            ("doors-api-7d9c5b6f4-abcde", "2/2", "Running", 2),
            (
                "alarms-worker-5f8d7c9b8-xyz12",
                "0/1",
                "CrashLoopBackOff",
                14
            ),
            ("db-migrate-29001-qq7rt", "0/1", "Completed", 0),
            ("doors-api-old-11111", "0/1", "Terminating", 0),
        ]
    );
    assert_eq!(rows[0].node.as_deref(), Some("node-a"));
    assert_eq!(rows[0].labels["app"], "doors-api");
    assert_eq!(
        rows[0].created,
        Some(Utc.with_ymd_and_hms(2026, 12, 19, 8, 0, 0).unwrap())
    );
}

#[test]
fn containers_and_events_parse() {
    let pods = pods_fixture();
    let c = containers(&pods[1]);
    assert_eq!(c.len(), 1);
    assert_eq!(
        (c[0].state.as_str(), c[0].reason.as_deref(), c[0].restarts),
        ("waiting", Some("CrashLoopBackOff"), 14)
    );
    let ev: Vec<KubeEvent> = items::<K8sEvent>(include_str!("fixtures/events.json"))
        .iter()
        .map(kube_event)
        .collect();
    assert_eq!((ev[0].kind.as_str(), ev[0].count), ("Warning", 37));
    assert_eq!(ev[1].count, 1);
    assert!(
        ev[1].at.is_some(),
        "eventTime is used when the others are missing"
    );
}

#[tokio::test]
async fn pods_cover_configured_contexts_and_namespaces_and_keep_going_on_errors() {
    let kube = Arc::new(FakeKube {
        fail_context: Some("prod".into()),
        ..Default::default()
    });
    let d = Devops::new(kube.clone(), Arc::new(FakeLogs::default()));
    let c = DevopsConfig {
        kube_contexts: vec![
            KubeContext {
                name: "dev".into(),
                namespaces: vec!["doors".into(), "alarms".into()],
            },
            KubeContext {
                name: "prod".into(),
                namespaces: vec![],
            },
        ],
        ..Default::default()
    };
    let list = d.pods(&c, &PodFilter::default()).await;
    assert_eq!(list.pods.len(), 4);
    assert!(list.pods.iter().all(|p| p.context == "dev"));
    assert_eq!(list.errors, ["prod: Unauthorized"]);
    assert_eq!(kube.calls.lock().unwrap().len(), 3);

    // No contexts configured: kubeconfig's current one, all namespaces, with the selector.
    let kube = Arc::new(FakeKube::default());
    let d = Devops::new(kube.clone(), Arc::new(FakeLogs::default()));
    let f = PodFilter {
        selector: Some("app=doors-api".into()),
        ..Default::default()
    };
    d.pods(&DevopsConfig::default(), &f).await;
    assert_eq!(
        kube.calls.lock().unwrap()[0],
        ("current".into(), None, Some("app=doors-api".into()))
    );
}

#[tokio::test]
async fn pod_detail_joins_containers_events_and_logs() {
    let d = Devops::new(Arc::new(FakeKube::default()), Arc::new(FakeLogs::default()));
    let p = d
        .pod("dev", "doors", "doors-api-7d9c5b6f4-abcde", 50)
        .await
        .unwrap();
    assert_eq!(p.containers.len(), 2);
    assert!(p.logs.contains("[api] api line 50"), "{}", p.logs);
    assert!(p.logs.contains("[proxy] proxy line 1"));
    assert_eq!(p.events[0].reason, "Scheduled", "events oldest first");
}

#[test]
fn insights_rows_become_lines_with_trace_ids() {
    let fields = DevopsConfig::default().trace_fields();
    let lines: Vec<LogLine> = insights_fixture()
        .iter()
        .filter_map(|r| insights_line("api", r, &fields))
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(
        lines[0].group, "/ecs/doors-api",
        "the account id is dropped"
    );
    assert_eq!(
        lines[0].trace.as_deref(),
        Some("1-6765a1b2-0123456789abcdef01234567")
    );
    assert_eq!(lines[1].trace, lines[0].trace, "@xrayTraceId counts too");
    assert_eq!(lines[2].trace, None);
    assert_eq!(
        lines[0].at,
        Utc.with_ymd_and_hms(2026, 12, 20, 2, 0, 3).unwrap() + chrono::Duration::milliseconds(250)
    );
}

#[test]
fn trace_ids_come_from_json_and_headers() {
    let f = DevopsConfig::default().trace_fields();
    assert_eq!(
        trace_in_message(r#"INFO {"trace_id":"abc-1","msg":"x"}"#, &f).as_deref(),
        Some("abc-1")
    );
    let header = "X-Amzn-Trace-Id: Root=1-6765a1b2-0123456789abcdef01234567;Parent=53995c3f42cd8ad8;Sampled=1";
    assert_eq!(
        trace_in_message(header, &f).as_deref(),
        Some("1-6765a1b2-0123456789abcdef01234567")
    );
    assert_eq!(trace_in_message("plain text", &f), None);
}

#[test]
fn queries_escape_the_filter_and_quote_odd_fields() {
    let f = DevopsConfig::default().trace_fields();
    let q = insights_query("a/b.c", &f, 200);
    assert!(q.contains("`X-Amzn-Trace-Id`"), "{q}");
    assert!(q.contains(", traceId,"), "{q}");
    assert!(q.contains(r"filter @message like /a\/b\.c/"), "{q}");
    assert!(q.ends_with("limit 200"));
    assert!(!insights_query("  ", &f, 5).contains("filter"));
    assert_eq!(
        filter_pattern(r#"say "hi""#).as_deref(),
        Some("\"say  hi\"")
    );
    assert_eq!(filter_pattern(" "), None);
}

#[tokio::test]
async fn insights_merges_sources_into_one_timeline_and_reports_sso_expiry() {
    let logs = Arc::new(FakeLogs::default());
    let d = Devops::new(Arc::new(FakeKube::default()), logs.clone());
    let q = LogQuery {
        minutes: 30,
        filter: "door".into(),
        ..Default::default()
    };
    let r = d.query(&cfg(), &q, now()).await.unwrap();
    assert_eq!(r.lines.len(), 3);
    assert!(
        r.lines.windows(2).all(|w| w[0].at <= w[1].at),
        "oldest first"
    );
    assert_eq!(r.traces.len(), 1);
    assert_eq!(r.traces[0].groups.len(), 2);
    assert_eq!(r.errors.len(), 1);
    assert!(
        r.errors[0].contains("aws sso login --profile old"),
        "{}",
        r.errors[0]
    );
    let req = &logs.requests.lock().unwrap()[0];
    assert_eq!(req.end_secs - req.start_secs, 30 * 60);
    assert_eq!(req.end_secs, now().timestamp());
}

#[tokio::test]
async fn filter_mode_reads_each_group_and_trace_keeps_only_its_lines() {
    let logs = Arc::new(FakeLogs::default());
    let d = Devops::new(Arc::new(FakeKube::default()), logs.clone());
    let q = LogQuery {
        sources: vec!["api".into()],
        mode: LogMode::Filter,
        ..Default::default()
    };
    let r = d.query(&cfg(), &q, now()).await.unwrap();
    let msgs: Vec<&str> = r.lines.iter().map(|l| l.message.as_str()).collect();
    assert_eq!(msgs[0], "boot");
    assert_eq!(r.lines.len(), 3);
    assert_eq!(logs.filters.lock().unwrap().len(), 2);

    let t = d.trace(&cfg(), "abc-1", &q, now()).await.unwrap();
    assert_eq!(t.lines.len(), 2);
    assert_eq!(
        t.lines.iter().map(|l| l.group.as_str()).collect::<Vec<_>>(),
        ["/aws/lambda/alarms", "/ecs/doors-api"]
    );
    assert!(
        logs.filters
            .lock()
            .unwrap()
            .iter()
            .any(|(_, p)| p.as_deref() == Some("\"abc-1\""))
    );
}

#[tokio::test]
async fn no_sources_is_a_clear_error() {
    let d = Devops::new(Arc::new(FakeKube::default()), Arc::new(FakeLogs::default()));
    let e = d
        .query(&DevopsConfig::default(), &LogQuery::default(), now())
        .await
        .unwrap_err();
    assert_eq!(e.code, pabrica_core::ErrorCode::NotFound);
    assert!(e.message.contains("devops.cloudwatch.sources"));
    let blank = d.trace(&cfg(), " ", &LogQuery::default(), now()).await;
    assert_eq!(
        blank.unwrap_err().code,
        pabrica_core::ErrorCode::InvalidParams
    );
    let q = LogQuery {
        sources: vec!["nope".into()],
        ..Default::default()
    };
    let r = d.query(&cfg(), &q, now()).await.unwrap();
    assert_eq!(r.errors, ["No CloudWatch source named nope"]);
}

#[test]
fn a_failed_aws_token_command_says_how_to_sign_in() {
    let e = kube_error(
        "dev",
        "auth error: auth exec command 'aws' failed with status exit code: 255",
    );
    assert!(e.starts_with("dev: "), "{e}");
    assert!(e.contains("aws sso login"), "{e}");
    assert_eq!(kube_error("dev", "Unauthorized"), "dev: Unauthorized");
}

#[test]
fn kube_errors_lose_the_raw_output_dump_and_never_start_with_a_blank_context() {
    let raw = "auth exec command 'aws' failed with status exit status: 255: Output { status: ExitStatus(ExitStatus(255)), stdout: \"\", stderr: \"\" }";
    let e = kube_error("dev", raw);
    assert!(!e.contains("Output"), "{e}");
    let with_err = raw.replace("stderr: \"\"", "stderr: \"Token has expired\\n\"");
    assert!(
        kube_error("dev", &with_err).contains(": Token has expired)"),
        "{}",
        kube_error("dev", &with_err)
    );
    let missing = "No context named dev in your kubeconfig";
    assert_eq!(kube_error("dev", missing), missing);
    assert_eq!(kube_error("", "boom"), "boom");
}

#[tokio::test]
async fn only_a_configured_or_the_current_context_is_reached() {
    let d = Devops::new(Arc::new(FakeKube::default()), Arc::new(FakeLogs::default()));
    let none = DevopsConfig::default();
    assert!(d.check_context(&none, "current").await.is_ok());
    assert!(d.check_context(&none, "prod-admin").await.is_err());
    let cfg: DevopsConfig =
        serde_json::from_value(serde_json::json!({ "kube_contexts": [{ "name": "dev" }] }))
            .unwrap();
    assert!(d.check_context(&cfg, "dev").await.is_ok());
    assert!(d.check_context(&cfg, "current").await.is_err());
}
