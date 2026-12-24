//! [`LogsApi`] over the AWS SDK for Rust, signed in through the user's `~/.aws/config`
//! profiles (SSO included). Only StartQuery, GetQueryResults, FilterLogEvents, DescribeLogGroups
//! and DescribeLogStreams.

use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use aws_config::BehaviorVersion;
use aws_sdk_cloudwatchlogs::Client;
use aws_sdk_cloudwatchlogs::config::Region;
use aws_sdk_cloudwatchlogs::error::DisplayErrorContext;
use aws_sdk_cloudwatchlogs::types::{OrderBy, QueryStatus};
use pabrica_config::CloudWatchSource;
use pabrica_core::Timestamp;
use pabrica_core::devops::CanaryRun;
use tokio::sync::Mutex;

use super::{InsightsRequest, InsightsRow, LogsApi, RawEvent};

/// Seconds to wait for an Insights query before giving up.
const QUERY_WAIT_SECS: u64 = 60;
/// Pages of `filter-log-events` read per group at most.
const MAX_PAGES: usize = 10;
/// Pages of `DescribeLogGroups` (50 groups each) read at most.
const MAX_GROUP_PAGES: usize = 40;

/// One client per profile and region, made on first use.
#[derive(Default)]
pub struct AwsLogs {
    clients: Mutex<HashMap<(String, String), Client>>,
}

impl AwsLogs {
    async fn client(&self, s: &CloudWatchSource) -> Client {
        let key = (s.profile.clone(), s.region.clone());
        let mut map = self.clients.lock().await;
        if let Some(c) = map.get(&key) {
            return c.clone();
        }
        let client = Client::new(&aws(s).await);
        map.insert(key, client.clone());
        client
    }
}

async fn aws(s: &CloudWatchSource) -> aws_config::SdkConfig {
    let mut loader = aws_config::defaults(BehaviorVersion::latest());
    if !s.profile.is_empty() {
        loader = loader.profile_name(&s.profile);
    }
    if !s.region.is_empty() {
        loader = loader.region(Region::new(s.region.clone()));
    }
    loader.load().await
}

fn err<E: std::error::Error>(e: E) -> String {
    DisplayErrorContext(e).to_string()
}

#[async_trait]
impl LogsApi for AwsLogs {
    async fn insights(
        &self,
        source: &CloudWatchSource,
        req: &InsightsRequest,
    ) -> Result<Vec<InsightsRow>, String> {
        let client = self.client(source).await;
        let started = client
            .start_query()
            .set_log_group_names(Some(req.groups.clone()))
            .start_time(req.start_secs)
            .end_time(req.end_secs)
            .query_string(&req.query)
            .limit(i32::try_from(req.limit).unwrap_or(10_000))
            .send()
            .await
            .map_err(err)?;
        let id = started
            .query_id()
            .ok_or("CloudWatch gave no query id")?
            .to_owned();
        for _ in 0..QUERY_WAIT_SECS {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let out = client
                .get_query_results()
                .query_id(&id)
                .send()
                .await
                .map_err(err)?;
            match out.status() {
                Some(QueryStatus::Complete) => {
                    return Ok(out
                        .results()
                        .iter()
                        .map(|row| {
                            row.iter()
                                .filter_map(|f| {
                                    Some((f.field()?.to_owned(), f.value()?.to_owned()))
                                })
                                .collect()
                        })
                        .collect());
                }
                Some(QueryStatus::Running | QueryStatus::Scheduled) | None => {}
                Some(other) => return Err(format!("the query ended as {}", other.as_str())),
            }
        }
        Err(format!(
            "the query took longer than {QUERY_WAIT_SECS} s; try a shorter time range"
        ))
    }

    async fn filter(
        &self,
        source: &CloudWatchSource,
        group: &str,
        pattern: Option<&str>,
        start_ms: i64,
        end_ms: i64,
        limit: u32,
    ) -> Result<Vec<RawEvent>, String> {
        let client = self.client(source).await;
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page = client
                .filter_log_events()
                .log_group_name(group)
                .start_time(start_ms)
                .end_time(end_ms)
                .set_filter_pattern(pattern.map(str::to_owned))
                .limit(i32::try_from(limit).unwrap_or(10_000))
                .set_next_token(token.take())
                .send()
                .await
                .map_err(err)?;
            out.extend(page.events().iter().filter_map(|e| {
                Some(RawEvent {
                    at_ms: e.timestamp()?,
                    stream: e.log_stream_name().map(str::to_owned),
                    message: e.message()?.to_owned(),
                    id: e.event_id().map(str::to_owned),
                })
            }));
            token = page.next_token().map(str::to_owned);
            if token.is_none() || out.len() >= limit as usize {
                break;
            }
        }
        out.truncate(limit as usize);
        Ok(out)
    }

    async fn canary_runs(
        &self,
        source: &CloudWatchSource,
        name: &str,
    ) -> Result<Vec<CanaryRun>, String> {
        use aws_sdk_synthetics::types::CanaryRunState;
        let client = aws_sdk_synthetics::Client::new(&aws(source).await);
        let page = (client.get_canary_runs().name(name).max_results(20))
            .send()
            .await
            .map_err(err)?;
        let run = |r: &aws_sdk_synthetics::types::CanaryRun| {
            let started = r.timeline()?.started()?;
            let status = r.status()?;
            Some(CanaryRun {
                at: Timestamp::from_timestamp(started.secs(), 0)?,
                passed: match status.state()? {
                    CanaryRunState::Passed => Some(true),
                    CanaryRunState::Failed => Some(false),
                    _ => None,
                },
                reason: (status.state_reason().filter(|r| !r.is_empty())).map(str::to_owned),
            })
        };
        let mut runs: Vec<_> = page.canary_runs().iter().filter_map(run).collect();
        runs.sort_by_key(|r| std::cmp::Reverse(r.at));
        Ok(runs)
    }

    async fn probe(&self, source: &CloudWatchSource) -> Result<(), String> {
        let client = self.client(source).await;
        client
            .describe_log_groups()
            .limit(1)
            .send()
            .await
            .map(|_| ())
            .map_err(err)
    }

    async fn last_event(
        &self,
        source: &CloudWatchSource,
        group: &str,
    ) -> Result<Option<i64>, String> {
        let client = self.client(source).await;
        let out = client
            .describe_log_streams()
            .log_group_name(group)
            .order_by(OrderBy::LastEventTime)
            .descending(true)
            .limit(1)
            .send()
            .await
            .map_err(err)?;
        Ok(out
            .log_streams()
            .first()
            .and_then(|s| s.last_event_timestamp()))
    }

    async fn groups(
        &self,
        source: &CloudWatchSource,
    ) -> Result<Vec<pabrica_core::LogGroupInfo>, String> {
        let client = self.client(source).await;
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_GROUP_PAGES {
            let page = client
                .describe_log_groups()
                .set_next_token(token.take())
                .send()
                .await
                .map_err(err)?;
            out.extend(page.log_groups().iter().map(|g| {
                pabrica_core::LogGroupInfo {
                    name: g.log_group_name().unwrap_or_default().to_owned(),
                    stored_bytes: g.stored_bytes(),
                    created: g
                        .creation_time()
                        .and_then(chrono::DateTime::from_timestamp_millis),
                    retention_days: g.retention_in_days(),
                    starred: false,
                }
            }));
            token = page.next_token().map(str::to_owned);
            if token.is_none() {
                break;
            }
        }
        Ok(out)
    }
}
