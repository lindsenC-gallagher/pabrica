//! Prometheus HTTP API: PromQL instant and range queries for the DevOps dashboards.
//!
//! No official Rust client exists, and `prometheus-http-query` wants its own reqwest client,
//! which would skip `network.proxy`, private CAs and the test fakes. The two calls are small,
//! so they go through the crate's own transport, as PagerDuty does.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Deserialize;

use crate::http::{HttpRequest, HttpTransport, Method, ReqwestTransport, TransportOptions};
use crate::pagerduty::secure_url;

/// One point of a series.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub at_ms: i64,
    pub value: f64,
}

/// One labelled series. An instant query gives one point per series.
#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub labels: BTreeMap<String, String>,
    pub points: Vec<Point>,
}

impl Series {
    /// `up{job="api", instance="a:9100"}`; the name alone with no labels, the value alone with one label and no name.
    pub fn legend(&self) -> String {
        let name = self.labels.get("__name__").cloned().unwrap_or_default();
        let rest: Vec<String> = self
            .labels
            .iter()
            .filter(|(k, _)| *k != "__name__")
            .map(|(k, v)| format!("{k}=\"{v}\""))
            .collect();
        if rest.is_empty() {
            name
        } else if name.is_empty() && rest.len() == 1 {
            // `by (job)` gives one label: its value alone reads best.
            self.labels.values().next().cloned().unwrap_or_default()
        } else {
            format!("{name}{{{}}}", rest.join(", "))
        }
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PromError {
    #[error("Prometheus refused the token")]
    Auth,
    #[error("Prometheus: {0}")]
    Query(String),
    #[error("{0}")]
    Other(String),
}

#[derive(Deserialize)]
struct Envelope {
    status: String,
    #[serde(default)]
    data: Option<Data>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "resultType", content = "result", rename_all = "lowercase")]
enum Data {
    Matrix(Vec<RawSeries>),
    Vector(Vec<RawSeries>),
    Scalar(RawPoint),
    String(RawPoint),
}

#[derive(Deserialize)]
struct RawSeries {
    #[serde(default)]
    metric: BTreeMap<String, String>,
    #[serde(default)]
    values: Vec<RawPoint>,
    #[serde(default)]
    value: Option<RawPoint>,
}

/// `[1435781430.781, "1"]`: seconds, and the value as text (it may be `NaN` or `+Inf`).
#[derive(Deserialize)]
struct RawPoint(f64, String);

impl RawPoint {
    fn point(&self) -> Point {
        Point {
            at_ms: (self.0 * 1000.0).round() as i64,
            value: self.1.parse().unwrap_or(f64::NAN),
        }
    }
}

pub struct PromClient {
    http: Arc<dyn HttpTransport>,
    base: String,
    token: Option<String>,
}

impl PromClient {
    /// A client over reqwest. `proxy` is `network.proxy`. A token needs an `https` address,
    /// except on this machine, since it travels in a header.
    pub fn connect(
        url: &str,
        token: Option<String>,
        proxy: Option<String>,
    ) -> Result<Self, PromError> {
        if token.is_some() && !secure_url(url) {
            return Err(PromError::Other(format!(
                "a Prometheus token needs an https:// address (or http://localhost): {url}"
            )));
        }
        let http = ReqwestTransport::new(&TransportOptions {
            proxy,
            ..Default::default()
        })
        .map_err(|e| PromError::Other(e.to_string()))?;
        Ok(Self::with_transport(Arc::new(http), url, token))
    }

    pub fn with_transport(http: Arc<dyn HttpTransport>, url: &str, token: Option<String>) -> Self {
        Self {
            http,
            base: url.trim().trim_end_matches('/').to_owned(),
            token: token.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()),
        }
    }

    /// The query's value at `at` (Unix seconds).
    pub async fn instant(&self, query: &str, at: i64) -> Result<Vec<Series>, PromError> {
        self.get(
            "query",
            &[("query", query.to_owned()), ("time", at.to_string())],
        )
        .await
    }

    /// The query from `start` to `end` (Unix seconds), one point every `step_secs`.
    pub async fn range(
        &self,
        query: &str,
        start: i64,
        end: i64,
        step_secs: u32,
    ) -> Result<Vec<Series>, PromError> {
        let params = [
            ("query", query.to_owned()),
            ("start", start.to_string()),
            ("end", end.to_string()),
            ("step", step_secs.max(1).to_string()),
        ];
        self.get("query_range", &params).await
    }

    async fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Vec<Series>, PromError> {
        let mut url = url::Url::parse(&format!("{}/api/v1/{path}", self.base))
            .map_err(|e| PromError::Other(format!("bad Prometheus address: {e}")))?;
        url.query_pairs_mut()
            .extend_pairs(params.iter().map(|(k, v)| (*k, v.as_str())));
        let mut headers = vec![("Accept".to_owned(), "application/json".to_owned())];
        if let Some(t) = &self.token {
            headers.push(("Authorization".into(), format!("Bearer {t}")));
        }
        let req = HttpRequest {
            method: Method::Get,
            url: url.into(),
            headers,
            body: None,
        };
        // Prometheus answers a bad query with 400 and its reason in the body, so read errors too.
        let resp = self.http.send(req).await.map_err(|e| match e {
            crate::http::HttpError::Auth => PromError::Auth,
            other => PromError::Other(other.to_string()),
        })?;
        if resp.status == 401 || resp.status == 403 {
            return Err(PromError::Auth);
        }
        let env: Envelope = serde_json::from_slice(&resp.body).map_err(|_| {
            PromError::Other(format!(
                "Prometheus answered {} with something that is not its JSON",
                resp.status
            ))
        })?;
        if env.status != "success" {
            return Err(PromError::Query(
                env.error
                    .unwrap_or_else(|| format!("status {}", resp.status)),
            ));
        }
        Ok(match env.data {
            Some(Data::Matrix(s) | Data::Vector(s)) => s
                .into_iter()
                .map(|r| Series {
                    labels: r.metric,
                    points: r
                        .value
                        .iter()
                        .chain(r.values.iter())
                        .map(RawPoint::point)
                        .collect(),
                })
                .collect(),
            Some(Data::Scalar(p) | Data::String(p)) => vec![Series {
                labels: BTreeMap::new(),
                points: vec![p.point()],
            }],
            None => Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::{FakeTransport, json};

    const BASE: &str = "https://prom.local";

    fn client(fake: &Arc<FakeTransport>) -> PromClient {
        PromClient::with_transport(fake.clone(), &format!("{BASE}/"), Some(" tok ".into()))
    }

    #[tokio::test]
    async fn a_range_query_reads_every_series_and_sends_the_token() {
        let fake = FakeTransport::new();
        let body = r#"{"status":"success","data":{"resultType":"matrix","result":[
            {"metric":{"__name__":"up","job":"api"},"values":[[1700000000,"1"],[1700000060.5,"0"]]},
            {"metric":{"job":"db"},"values":[[1700000000,"NaN"]]}]}}"#;
        fake.on(
            Method::Get,
            &format!("{BASE}/api/v1/query_range?query=up&start=1700000000&end=1700000060&step=60"),
            json(200, body),
        );
        let s = client(&fake)
            .range("up", 1_700_000_000, 1_700_000_060, 60)
            .await
            .unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].legend(), "up{job=\"api\"}");
        assert_eq!(s[1].legend(), "db");
        assert_eq!(
            s[0].points,
            [
                Point {
                    at_ms: 1_700_000_000_000,
                    value: 1.0
                },
                Point {
                    at_ms: 1_700_000_060_500,
                    value: 0.0
                }
            ]
        );
        assert!(s[1].points[0].value.is_nan());
        let sent = fake.requests();
        assert_eq!(sent[0].header("Authorization"), Some("Bearer tok"));
    }

    #[tokio::test]
    async fn instant_vectors_and_scalars_give_one_point_each() {
        let fake = FakeTransport::new();
        let q = |query: &str| format!("{BASE}/api/v1/query?query={query}&time=1700000000");
        fake.on(
            Method::Get,
            &q("sum%28rate%28x%5B5m%5D%29%29"),
            json(200, r#"{"status":"success","data":{"resultType":"vector","result":[{"metric":{},"value":[1700000000,"+Inf"]}]}}"#),
        );
        fake.on(
            Method::Get,
            &q("1"),
            json(
                200,
                r#"{"status":"success","data":{"resultType":"scalar","result":[1700000000,"1"]}}"#,
            ),
        );
        let c = client(&fake);
        let v = c.instant("sum(rate(x[5m]))", 1_700_000_000).await.unwrap();
        assert_eq!(v[0].points[0].value, f64::INFINITY);
        assert_eq!(v[0].legend(), "");
        let s = c.instant("1", 1_700_000_000).await.unwrap();
        assert_eq!(s[0].points[0].value, 1.0);
    }

    #[tokio::test]
    async fn a_bad_query_says_why_and_a_refused_token_says_so() {
        let fake = FakeTransport::new();
        fake.on(
            Method::Get,
            &format!("{BASE}/api/v1/query?query=up%7B&time=1"),
            json(400, r#"{"status":"error","errorType":"bad_data","error":"parse error: unexpected end of input"}"#),
        );
        fake.on(
            Method::Get,
            &format!("{BASE}/api/v1/query?query=up&time=1"),
            json(401, "Unauthorized"),
        );
        let c = client(&fake);
        assert_eq!(
            c.instant("up{", 1).await.unwrap_err().to_string(),
            "Prometheus: parse error: unexpected end of input"
        );
        assert_eq!(c.instant("up", 1).await.unwrap_err(), PromError::Auth);
    }

    #[test]
    fn a_token_needs_https_unless_local() {
        assert!(PromClient::connect("http://prom.example.com", Some("t".into()), None).is_err());
        assert!(PromClient::connect("http://localhost:9090", Some("t".into()), None).is_ok());
        assert!(PromClient::connect("http://prom.example.com", None, None).is_ok());
    }
}
