//! [`S3Api`] over the AWS SDK for Rust, signed in through the environment's profile and region,
//! as CloudWatch is. Only ListObjectsV2 and GetObject.

use std::collections::HashMap;

use async_trait::async_trait;
use aws_config::BehaviorVersion;
use aws_sdk_s3::Client;
use aws_sdk_s3::config::Region;
use aws_sdk_s3::error::DisplayErrorContext;
use pabrica_config::CloudWatchSource;
use pabrica_core::S3Object;
use tokio::sync::Mutex;

use super::s3::{S3Api, S3Page};

/// Pages of ListObjectsV2 (1000 keys each) read at most.
const MAX_LIST_PAGES: usize = 20;

/// One client per profile and region, made on first use.
#[derive(Default)]
pub struct AwsS3 {
    clients: Mutex<HashMap<(String, String), Client>>,
}

impl AwsS3 {
    async fn client(&self, s: &CloudWatchSource) -> Client {
        let key = (s.profile.clone(), s.region.clone());
        let mut map = self.clients.lock().await;
        if let Some(c) = map.get(&key) {
            return c.clone();
        }
        let mut loader = aws_config::defaults(BehaviorVersion::latest());
        if !s.profile.is_empty() {
            loader = loader.profile_name(&s.profile);
        }
        if !s.region.is_empty() {
            loader = loader.region(Region::new(s.region.clone()));
        }
        let client = Client::new(&loader.load().await);
        map.insert(key, client.clone());
        client
    }
}

fn err<E: std::error::Error>(e: E) -> String {
    DisplayErrorContext(e).to_string()
}

#[async_trait]
impl S3Api for AwsS3 {
    async fn list(
        &self,
        source: &CloudWatchSource,
        bucket: &str,
        prefix: &str,
    ) -> Result<S3Page, String> {
        let client = self.client(source).await;
        let mut out = S3Page::default();
        let mut token: Option<String> = None;
        for page_no in 0..MAX_LIST_PAGES {
            let page = client
                .list_objects_v2()
                .bucket(bucket)
                .prefix(prefix)
                .delimiter("/")
                .set_continuation_token(token.take())
                .send()
                .await
                .map_err(err)?;
            out.folders.extend(
                page.common_prefixes()
                    .iter()
                    .filter_map(|p| p.prefix().map(str::to_owned)),
            );
            out.objects.extend(page.contents().iter().filter_map(|o| {
                Some(S3Object {
                    key: o.key()?.to_owned(),
                    size: o.size().unwrap_or_default(),
                    modified: o
                        .last_modified()
                        .and_then(|t| t.to_millis().ok())
                        .and_then(chrono::DateTime::from_timestamp_millis),
                })
            }));
            token = page.next_continuation_token().map(str::to_owned);
            if token.is_none() {
                break;
            }
            out.truncated = page_no + 1 == MAX_LIST_PAGES;
        }
        Ok(out)
    }

    async fn get(
        &self,
        source: &CloudWatchSource,
        bucket: &str,
        key: &str,
        max: u64,
    ) -> Result<Vec<u8>, String> {
        let client = self.client(source).await;
        let out = client
            .get_object()
            .bucket(bucket)
            .key(key)
            .send()
            .await
            .map_err(err)?;
        if out
            .content_length()
            .and_then(|n| u64::try_from(n).ok())
            .is_some_and(|n| n > max)
        {
            return Err(format!("over {} MB; pick a smaller object", max >> 20));
        }
        let bytes = out.body.collect().await.map_err(err)?.into_bytes();
        Ok(bytes.to_vec())
    }
}
