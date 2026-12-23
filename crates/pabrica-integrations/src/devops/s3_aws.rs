//! [`S3Api`] over the AWS SDK for Rust, signed in through the environment's profile and region,
//! as CloudWatch is. Only ListObjectsV2 and GetObject.

use std::collections::HashMap;

use async_trait::async_trait;
use aws_config::BehaviorVersion;
use aws_sdk_s3::Client;
use aws_sdk_s3::config::Region;
use aws_sdk_s3::error::{DisplayErrorContext, SdkError};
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
    /// Buckets that S3 said are outside their environment's region.
    regions: Mutex<HashMap<String, String>>,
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

    /// Runs `f` in the bucket's region: S3 refuses a call to another one and names the right one.
    async fn in_region<T, E, F>(
        &self,
        source: &CloudWatchSource,
        bucket: &str,
        f: impl Fn(Client) -> F,
    ) -> Result<T, String>
    where
        E: std::error::Error + 'static,
        F: Future<Output = Result<T, SdkError<E>>>,
    {
        let mut at = source.clone();
        at.region = self.region(source, bucket).await;
        let e = match f(self.client(&at).await).await {
            Ok(t) => return Ok(t),
            Err(e) => e,
        };
        let named = e
            .raw_response()
            .and_then(|r| r.headers().get("x-amz-bucket-region"))
            .filter(|r| *r != at.region)
            .map(str::to_owned);
        let Some(region) = named else {
            return Err(err(e));
        };
        at.region = region.clone();
        self.regions.lock().await.insert(bucket.to_owned(), region);
        f(self.client(&at).await).await.map_err(err)
    }
}

fn err<E: std::error::Error>(e: E) -> String {
    DisplayErrorContext(e).to_string()
}

#[async_trait]
impl S3Api for AwsS3 {
    async fn region(&self, source: &CloudWatchSource, bucket: &str) -> String {
        let known = self.regions.lock().await.get(bucket).cloned();
        known.unwrap_or_else(|| source.region.clone())
    }

    async fn list(
        &self,
        source: &CloudWatchSource,
        bucket: &str,
        prefix: &str,
    ) -> Result<S3Page, String> {
        let mut out = S3Page::default();
        let mut token: Option<String> = None;
        for page_no in 0..MAX_LIST_PAGES {
            let page = self
                .in_region(source, bucket, |c| {
                    c.list_objects_v2()
                        .bucket(bucket)
                        .prefix(prefix)
                        .delimiter("/")
                        .set_continuation_token(token.clone())
                        .send()
                })
                .await?;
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
        let out = self
            .in_region(source, bucket, |c| {
                c.get_object().bucket(bucket).key(key).send()
            })
            .await?;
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

#[cfg(test)]
mod tests {
    use aws_sdk_s3::config::{Credentials, retry::RetryConfig};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    /// A client for `region` that talks to `server` instead of AWS.
    fn client(server: &MockServer, region: &str) -> Client {
        let conf = aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new(region.to_owned()))
            .credentials_provider(Credentials::new("id", "key", None, None, "test"))
            .endpoint_url(server.uri())
            .force_path_style(true)
            .retry_config(RetryConfig::disabled())
            .build();
        Client::from_conf(conf)
    }

    #[tokio::test]
    async fn a_bucket_in_another_region_is_read_there_and_remembered() {
        let (home, away) = (MockServer::start().await, MockServer::start().await);
        let moved = "<Error><Code>PermanentRedirect</Code><Message>Use the right endpoint</Message></Error>";
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(301)
                    .insert_header("x-amz-bucket-region", "us-east-1")
                    .set_body_string(moved),
            )
            .expect(1)
            .mount(&home)
            .await;
        let list = "<ListBucketResult><Contents><Key>a.gz</Key><Size>3</Size></Contents></ListBucketResult>";
        Mock::given(path("/edge-logs/"))
            .respond_with(ResponseTemplate::new(200).set_body_string(list))
            .mount(&away)
            .await;
        Mock::given(path("/edge-logs/a.gz"))
            .respond_with(ResponseTemplate::new(200).set_body_string("abc"))
            .mount(&away)
            .await;

        let s3 = AwsS3::default();
        for (region, server) in [("ap-southeast-2", &home), ("us-east-1", &away)] {
            let key = ("dev".to_owned(), region.to_owned());
            s3.clients.lock().await.insert(key, client(server, region));
        }
        let source = CloudWatchSource {
            profile: "dev".into(),
            region: "ap-southeast-2".into(),
            ..CloudWatchSource::default()
        };
        assert_eq!(s3.region(&source, "edge-logs").await, "ap-southeast-2");
        let page = s3.list(&source, "edge-logs", "").await.unwrap();
        assert_eq!(page.objects[0].key, "a.gz");
        assert_eq!(s3.region(&source, "edge-logs").await, "us-east-1");
        // The read goes straight to the right region: `home` expects one call only.
        let bytes = s3.get(&source, "edge-logs", "a.gz", 100).await.unwrap();
        assert_eq!(bytes, b"abc");
    }
}
