//! The DevOps backends of a build without the `devops` feature: every read says so.

use async_trait::async_trait;
use k8s_openapi::api::core::v1::{Event as K8sEvent, Pod as K8sPod};
use pabrica_config::CloudWatchSource;
use pabrica_core::{KubeKind, Timestamp};

use super::s3::{S3Api, S3Page};
use super::{InsightsRequest, InsightsRow, KubeApi, KubeObjects, LogsApi, RawEvent};

const OFF: &str = "this build of pabrica has no DevOps support (the devops feature is off)";

fn off<T>() -> Result<T, String> {
    Err(OFF.to_owned())
}

pub struct Unavailable;

#[async_trait]
impl KubeApi for Unavailable {
    async fn current_context(&self) -> Result<String, String> {
        off()
    }
    async fn pods(&self, _: &str, _: Option<&str>, _: Option<&str>) -> Result<Vec<K8sPod>, String> {
        off()
    }
    async fn pod(&self, _: &str, _: &str, _: &str) -> Result<K8sPod, String> {
        off()
    }
    async fn events(&self, _: &str, _: &str, _: &str) -> Result<Vec<K8sEvent>, String> {
        off()
    }
    async fn logs(&self, _: &str, _: &str, _: &str, _: &str, _: u32) -> Result<String, String> {
        off()
    }
    async fn resources(
        &self,
        _: KubeKind,
        _: &str,
        _: Option<&str>,
    ) -> Result<KubeObjects, String> {
        off()
    }
    async fn timed_logs(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: Option<Timestamp>,
        _: u32,
    ) -> Result<String, String> {
        off()
    }
}

#[async_trait]
impl LogsApi for Unavailable {
    async fn insights(
        &self,
        _: &CloudWatchSource,
        _: &InsightsRequest,
    ) -> Result<Vec<InsightsRow>, String> {
        off()
    }
    async fn filter(
        &self,
        _: &CloudWatchSource,
        _: &str,
        _: Option<&str>,
        _: i64,
        _: i64,
        _: u32,
    ) -> Result<Vec<RawEvent>, String> {
        off()
    }
    async fn probe(&self, _: &CloudWatchSource) -> Result<(), String> {
        off()
    }
    async fn last_event(&self, _: &CloudWatchSource, _: &str) -> Result<Option<i64>, String> {
        off()
    }
    async fn groups(
        &self,
        _: &CloudWatchSource,
    ) -> Result<Vec<pabrica_core::LogGroupInfo>, String> {
        off()
    }
}

#[async_trait]
impl S3Api for Unavailable {
    async fn list(&self, _: &CloudWatchSource, _: &str, _: &str) -> Result<S3Page, String> {
        off()
    }
    async fn get(&self, _: &CloudWatchSource, _: &str, _: &str, _: u64) -> Result<Vec<u8>, String> {
        off()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn every_read_says_the_devops_feature_is_off() {
        let src = CloudWatchSource::default();
        assert!(
            Unavailable
                .current_context()
                .await
                .unwrap_err()
                .contains("devops feature")
        );
        assert_eq!(Unavailable.probe(&src).await.unwrap_err(), OFF);
    }
}
