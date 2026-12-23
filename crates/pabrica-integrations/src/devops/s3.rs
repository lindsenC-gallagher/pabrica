//! S3 log objects for the Logs page: CloudWatch exports and CloudFront access logs, listed one
//! folder level at a time and read with gzip unpacked. Read-only calls only.

use std::io::Read;

use async_trait::async_trait;
use futures::StreamExt;
use pabrica_config::{CloudWatchSource, DevopsConfig, Environment};
use pabrica_core::{EngineError, ErrorCode, S3List, S3Listing, S3Object, S3Read, S3Text};

use super::{Devops, aws_error};

/// Objects one read joins at most.
pub const MAX_OBJECTS: usize = 200;
/// Unpacked bytes one read returns at most.
pub const MAX_BYTES: u64 = 256 << 20;
/// Objects fetched at once.
const PARALLEL: usize = 8;

/// The folders and objects right under a prefix.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct S3Page {
    pub folders: Vec<String>,
    pub objects: Vec<S3Object>,
    /// The listing stopped at its page cap.
    pub truncated: bool,
}

/// Read-only S3 calls.
#[async_trait]
pub trait S3Api: Send + Sync {
    /// The region `bucket` is in, as far as the calls so far have shown.
    async fn region(&self, source: &CloudWatchSource, _bucket: &str) -> String {
        source.region.clone()
    }
    /// The folders and objects right under `prefix` (delimiter `/`), up to a page cap.
    async fn list(
        &self,
        source: &CloudWatchSource,
        bucket: &str,
        prefix: &str,
    ) -> Result<S3Page, String>;
    /// An object's bytes as stored; an object over `max` bytes is refused.
    async fn get(
        &self,
        source: &CloudWatchSource,
        bucket: &str,
        key: &str,
        max: u64,
    ) -> Result<Vec<u8>, String>;
}

/// `bytes` as text: gunzipped when gzipped (every member, as CloudFront writes them), at most
/// `max` bytes after unpacking.
pub fn unpack(bytes: &[u8], max: u64) -> Result<String, String> {
    let raw = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        flate2::read::MultiGzDecoder::new(bytes)
            .take(max + 1)
            .read_to_end(&mut out)
            .map_err(|e| format!("could not unpack: {e}"))?;
        out
    } else {
        bytes.to_vec()
    };
    if raw.len() as u64 > max {
        return Err(format!(
            "the read is over {} unpacked; pick fewer objects",
            mb(MAX_BYTES)
        ));
    }
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

fn mb(b: u64) -> String {
    format!("{} MB", b >> 20)
}

fn bad(msg: impl Into<String>) -> EngineError {
    EngineError::new(ErrorCode::InvalidParams, msg)
}

/// The environment, which must name an AWS profile: S3 is never read with default credentials.
fn s3_env<'a>(cfg: &'a DevopsConfig, env: &str) -> Result<&'a Environment, EngineError> {
    let e = cfg.env(env).ok_or_else(|| {
        EngineError::new(ErrorCode::NotFound, format!("No environment named {env}"))
    })?;
    if e.aws.profile.is_empty() {
        return Err(EngineError::new(
            ErrorCode::NotFound,
            format!(
                "{} has no AWS profile, so pabrica makes no AWS calls for it.",
                e.name
            ),
        ));
    }
    Ok(e)
}

impl Devops {
    /// One folder level of `q.bucket` under `q.prefix`, objects newest first, cut to `from`..`to`.
    pub async fn s3_list(&self, cfg: &DevopsConfig, q: &S3List) -> Result<S3Listing, EngineError> {
        let bucket = q.bucket.trim();
        if bucket.is_empty() {
            return Err(bad("Name a bucket."));
        }
        let e = s3_env(cfg, &q.env)?;
        let got = self.s3.list(&e.source(), bucket, &q.prefix).await;
        let id = format!("aws:{}", e.name);
        let got = got.map_err(|x| aws_error(&e.name, &e.aws.profile, &x));
        self.note(id, got.as_ref().err().cloned());
        let page = got.map_err(|x| EngineError::new(ErrorCode::Remote, x))?;
        let mut objects: Vec<S3Object> = page
            .objects
            .into_iter()
            .filter(|o| {
                let at = o.modified;
                q.from.is_none_or(|f| at.is_none_or(|t| t >= f))
                    && q.to.is_none_or(|to| at.is_none_or(|t| t <= to))
            })
            .collect();
        objects.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| b.key.cmp(&a.key)));
        Ok(S3Listing {
            bucket: bucket.to_owned(),
            prefix: q.prefix.clone(),
            region: self.s3.region(&e.source(), bucket).await,
            folders: page.folders,
            objects,
            truncated: page.truncated,
        })
    }

    /// The objects' text in key order, gzipped ones unpacked; each failure is a line in `errors`.
    pub async fn s3_read(&self, cfg: &DevopsConfig, q: &S3Read) -> Result<S3Text, EngineError> {
        let bucket = q.bucket.trim();
        if bucket.is_empty() || q.keys.is_empty() {
            return Err(bad("Name a bucket and at least one key."));
        }
        if q.keys.len() > MAX_OBJECTS {
            return Err(bad(format!(
                "{} objects picked; read at most {MAX_OBJECTS} at once.",
                q.keys.len()
            )));
        }
        let e = s3_env(cfg, &q.env)?;
        let source = e.source();
        let mut keys = q.keys.clone();
        keys.sort();
        keys.dedup();
        let got: Vec<(String, Result<Vec<u8>, String>)> = futures::stream::iter(keys)
            .map(|k| {
                let (s3, source) = (self.s3.clone(), &source);
                async move {
                    let r = s3.get(source, bucket, &k, MAX_BYTES).await;
                    (k, r)
                }
            })
            .buffered(PARALLEL)
            .collect()
            .await;
        let mut out = S3Text {
            region: self.s3.region(&source, bucket).await,
            ..S3Text::default()
        };
        let mut failed = None;
        for (key, r) in got {
            let left = MAX_BYTES.saturating_sub(out.text.len() as u64);
            match r.and_then(|b| unpack(&b, left)) {
                Ok(text) => {
                    out.text.push_str(&text);
                    if !out.text.is_empty() && !out.text.ends_with('\n') {
                        out.text.push('\n');
                    }
                    out.objects += 1;
                }
                Err(x) => {
                    failed.get_or_insert_with(|| x.clone());
                    out.errors.push(format!("{key}: {x}"));
                }
            }
        }
        let id = format!("aws:{}", e.name);
        // Only a read where nothing came back counts against the sign-in light.
        let all_failed = out.objects == 0;
        self.note(id, failed.filter(|_| all_failed));
        if all_failed {
            let first = out.errors.first().cloned().unwrap_or_default();
            return Err(EngineError::new(
                ErrorCode::Remote,
                aws_error(&e.name, &e.aws.profile, &first),
            ));
        }
        Ok(out)
    }
}

/// Canned S3 for the demo profile and the tests: CloudFront access logs and a CloudWatch export.
pub struct DemoS3;

/// The demo bucket's CloudFront log for hour `h` of 2026-12-22, gzipped.
fn demo_cloudfront(h: u32) -> Vec<u8> {
    let mut text = String::from(
        "#Version: 1.0\n#Fields: date time x-edge-location sc-bytes c-ip cs-method cs(Host) cs-uri-stem sc-status cs(Referer) cs(User-Agent) cs-uri-query cs(Cookie) x-edge-result-type x-edge-request-id x-host-header cs-protocol cs-bytes time-taken\n",
    );
    for (m, path, status) in [
        (2, "/api/doors", 200),
        (17, "/api/login", 401),
        (33, "/api/doors/12", 504),
        (48, "/index.html", 200),
    ] {
        text.push_str(&format!(
            "2026-12-22\t{h:02}:{m:02}:05\tSYD1-C1\t512\t203.0.113.7\tGET\td111.cloudfront.net\t{path}\t{status}\t-\tMozilla/5.0\t-\t-\t{}\tdemo-{h}-{m}\tdoors.example.com\thttps\t220\t0.0{m}\n",
            if status == 200 { "Hit" } else { "Error" }
        ));
    }
    gzip(text.as_bytes())
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let _ = enc.write_all(bytes);
    enc.finish().unwrap_or_default()
}

fn demo_time(h: u32) -> Option<pabrica_core::Timestamp> {
    use chrono::TimeZone;
    chrono::Utc
        .with_ymd_and_hms(2026, 12, 22, h, 59, 0)
        .single()
}

#[async_trait]
impl S3Api for DemoS3 {
    async fn list(&self, _: &CloudWatchSource, _: &str, prefix: &str) -> Result<S3Page, String> {
        let obj = |key: String, size: i64, h: u32| S3Object {
            key,
            size,
            modified: demo_time(h),
        };
        Ok(match prefix {
            "" => S3Page {
                folders: vec!["cloudfront/".into(), "exports/".into()],
                ..S3Page::default()
            },
            "cloudfront/" => S3Page {
                objects: (6..10)
                    .map(|h| {
                        obj(
                            format!("cloudfront/E2DEMO.2026-12-22-{h:02}.a1b2c3.gz"),
                            900,
                            h,
                        )
                    })
                    .collect(),
                ..S3Page::default()
            },
            "exports/" => S3Page {
                folders: vec!["exports/doors-api/".into()],
                ..S3Page::default()
            },
            "exports/doors-api/" => S3Page {
                objects: vec![obj("exports/doors-api/000000.gz".into(), 400, 9)],
                ..S3Page::default()
            },
            _ => S3Page::default(),
        })
    }

    async fn get(
        &self,
        _: &CloudWatchSource,
        _: &str,
        key: &str,
        _: u64,
    ) -> Result<Vec<u8>, String> {
        if let Some(rest) = key.strip_prefix("cloudfront/E2DEMO.2026-12-22-") {
            let h = rest.get(..2).and_then(|h| h.parse().ok()).unwrap_or(9);
            return Ok(demo_cloudfront(h));
        }
        if key == "exports/doors-api/000000.gz" {
            return Ok(gzip(
                b"2026-12-22T09:00:01.000Z doors-api request in trace_id=demo-trace-1\n2026-12-22T09:00:02.200Z doors-api upstream timed out level=error trace_id=demo-trace-1\n",
            ));
        }
        Err(format!("NoSuchKey: {key}"))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use chrono::TimeZone;
    use pabrica_config::{AwsTarget, KubeTarget};

    use super::*;

    fn cfg(profile: &str) -> DevopsConfig {
        DevopsConfig {
            environments: vec![Environment {
                name: "integration".into(),
                kube: KubeTarget::default(),
                aws: AwsTarget {
                    profile: profile.into(),
                    region: "ap-southeast-2".into(),
                },
                log_groups: Vec::new(),
                prometheus_url: None,
                regions: Vec::new(),
            }],
            ..DevopsConfig::default()
        }
    }

    /// Answers from [`DemoS3`] and records each key read.
    #[derive(Default)]
    struct Recording {
        reads: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl S3Api for Recording {
        async fn list(&self, s: &CloudWatchSource, b: &str, p: &str) -> Result<S3Page, String> {
            DemoS3.list(s, b, p).await
        }
        async fn get(
            &self,
            s: &CloudWatchSource,
            b: &str,
            k: &str,
            m: u64,
        ) -> Result<Vec<u8>, String> {
            self.reads.lock().unwrap().push(k.to_owned());
            DemoS3.get(s, b, k, m).await
        }
    }

    fn devops(s3: Arc<dyn S3Api>) -> Devops {
        Devops::demo().with_s3(s3)
    }

    #[tokio::test]
    async fn a_listing_is_newest_first_and_cut_to_the_date_range() {
        let d = devops(Arc::new(DemoS3));
        let mut q = S3List {
            env: "integration".into(),
            bucket: "logs".into(),
            prefix: "cloudfront/".into(),
            ..S3List::default()
        };
        let all = d.s3_list(&cfg("dev"), &q).await.unwrap();
        assert_eq!(all.objects.len(), 4);
        assert!(all.objects[0].key.contains("-09."));
        assert_eq!(all.region, "ap-southeast-2");
        q.from = chrono::Utc.with_ymd_and_hms(2026, 12, 22, 7, 0, 0).single();
        q.to = chrono::Utc
            .with_ymd_and_hms(2026, 12, 22, 8, 59, 59)
            .single();
        let some = d.s3_list(&cfg("dev"), &q).await.unwrap();
        let keys: Vec<&str> = some.objects.iter().map(|o| o.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "cloudfront/E2DEMO.2026-12-22-08.a1b2c3.gz",
                "cloudfront/E2DEMO.2026-12-22-07.a1b2c3.gz"
            ]
        );
        q.prefix = String::new();
        assert_eq!(d.s3_list(&cfg("dev"), &q).await.unwrap().folders.len(), 2);
    }

    #[tokio::test]
    async fn s3_is_never_read_without_a_profile_or_a_bucket() {
        let d = devops(Arc::new(DemoS3));
        let q = S3List {
            env: "integration".into(),
            bucket: "logs".into(),
            ..S3List::default()
        };
        let e = d.s3_list(&cfg(""), &q).await.unwrap_err();
        assert!(e.message.contains("no AWS profile"));
        let e = d
            .s3_list(
                &cfg("dev"),
                &S3List {
                    bucket: " ".into(),
                    ..q.clone()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidParams);
        let e = d
            .s3_list(
                &cfg("dev"),
                &S3List {
                    env: "nope".into(),
                    ..q
                },
            )
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::NotFound);
    }

    #[tokio::test]
    async fn a_read_unpacks_and_joins_in_key_order_and_lists_what_failed() {
        let rec = Arc::new(Recording::default());
        let d = devops(rec.clone());
        let q = S3Read {
            env: "integration".into(),
            bucket: "logs".into(),
            keys: vec![
                "cloudfront/E2DEMO.2026-12-22-09.a1b2c3.gz".into(),
                "cloudfront/missing.gz".into(),
                "cloudfront/E2DEMO.2026-12-22-06.a1b2c3.gz".into(),
            ],
        };
        let got = d.s3_read(&cfg("dev"), &q).await.unwrap();
        assert_eq!(got.objects, 2);
        assert_eq!(got.errors.len(), 1);
        assert!(got.errors[0].starts_with("cloudfront/missing.gz"));
        let first = got.text.find("\t06:02:05").unwrap();
        let last = got.text.find("\t09:02:05").unwrap();
        assert!(first < last);
        assert!(got.text.starts_with("#Version: 1.0\n#Fields: date time"));
        assert_eq!(rec.reads.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn a_read_where_everything_failed_is_an_error_and_too_many_keys_are_refused() {
        let d = devops(Arc::new(DemoS3));
        let q = S3Read {
            env: "integration".into(),
            bucket: "logs".into(),
            keys: vec!["nope.gz".into()],
        };
        let e = d.s3_read(&cfg("dev"), &q).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::Remote);
        let many = S3Read {
            keys: (0..=MAX_OBJECTS).map(|i| format!("k{i}")).collect(),
            ..q
        };
        assert_eq!(
            d.s3_read(&cfg("dev"), &many).await.unwrap_err().code,
            ErrorCode::InvalidParams
        );
    }

    #[test]
    fn unpack_reads_plain_and_gzipped_text_and_stops_at_the_cap() {
        assert_eq!(unpack(b"plain\n", 100).unwrap(), "plain\n");
        let gz = gzip(b"zipped line\n");
        assert_eq!(unpack(&gz, 100).unwrap(), "zipped line\n");
        // Two gzip members back to back, as some writers append.
        let mut two = gzip(b"a\n");
        two.extend(gzip(b"b\n"));
        assert_eq!(unpack(&two, 100).unwrap(), "a\nb\n");
        assert!(unpack(&gz, 4).unwrap_err().contains("over"));
    }
}
