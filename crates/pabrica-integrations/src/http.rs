//! A caching HTTP client shared by every provider. Owned by stream S3.
//!
//! `CachedClient` sends conditional GETs (`If-None-Match`, `If-Modified-Since`) from an
//! [`HttpCache`], tracks rate-limit headers and refuses to send while paused. The wire is
//! behind [`HttpTransport`] so tests swap in a fake and never touch the network.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use hyper_util::client::proxy::matcher::Matcher;
use pabrica_core::{RateState, Timestamp};
use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;

pub use pabrica_store::{CacheEntry, HttpCache};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HttpRequest {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

impl HttpRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// Case-insensitive header lookup.
    pub fn header(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }

    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("status {status}: {body}")]
    Status { status: u16, body: String },
    /// 401: the token is missing, wrong or expired.
    #[error("sign-in failed")]
    Auth,
    /// The server asked us to wait, or we are still inside a pause it asked for.
    #[error("rate limited until {until:?}")]
    RateLimited { until: Option<Timestamp> },
    #[error("request failed: {0}")]
    Transport(String),
    #[error("bad response: {0}")]
    Decode(String),
    #[error("bad client setup: {0}")]
    Setup(String),
}

/// Sends one request. The real one is [`ReqwestTransport`]; tests use a fake.
#[async_trait]
pub trait HttpTransport: Send + Sync {
    async fn send(&self, req: HttpRequest) -> Result<HttpResponse, HttpError>;

    /// Sends without following redirects and fails once the body passes `max_bytes`.
    async fn send_raw(
        &self,
        req: HttpRequest,
        max_bytes: usize,
    ) -> Result<HttpResponse, HttpError> {
        let resp = self.send(req).await?;
        if resp.body.len() > max_bytes {
            return Err(too_large(max_bytes));
        }
        Ok(resp)
    }

    /// The addresses `host` resolves to. Fakes override this so tests never use DNS.
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, HttpError> {
        let addrs = tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| HttpError::Transport(format!("{host}: {e}")))?;
        Ok(addrs.map(|a| a.ip()).collect())
    }

    /// Like `send_raw`, but connects only to `addr`, so DNS cannot swap the host after it
    /// was checked. No proxy, cookies or redirects.
    async fn send_pinned(
        &self,
        req: HttpRequest,
        max_bytes: usize,
        _addr: SocketAddr,
    ) -> Result<HttpResponse, HttpError> {
        self.send_raw(req, max_bytes).await
    }

    /// Whether requests to `url` go through a proxy. Fakes override this.
    fn uses_proxy(&self, _url: &url::Url) -> bool {
        false
    }

    /// Like `send_raw`, but always through the proxy for this URL (a CONNECT tunnel for
    /// https). No cookies or redirects.
    async fn send_proxied(
        &self,
        req: HttpRequest,
        max_bytes: usize,
    ) -> Result<HttpResponse, HttpError> {
        self.send_raw(req, max_bytes).await
    }
}

/// The proxy rules: `configured` (`network.proxy`) wins over `system`, which reads
/// `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY`/`NO_PROXY` and then the OS settings.
fn proxy_matcher(configured: Option<&str>, system: impl FnOnce() -> Matcher) -> Matcher {
    match configured {
        Some(p) => Matcher::builder().all(p.to_owned()).build(),
        None => system(),
    }
}

fn too_large(max_bytes: usize) -> HttpError {
    HttpError::Decode(format!("the body is over {max_bytes} bytes"))
}

#[derive(Clone, Debug)]
pub struct TransportOptions {
    pub user_agent: String,
    pub timeout: Duration,
    /// Extra PEM roots for a private certificate authority (on-prem ADO, self-hosted GitLab).
    pub ca_file: Option<PathBuf>,
    /// `network.proxy`: one proxy URL for every request. Unset means the environment
    /// variables, then the OS proxy settings.
    pub proxy: Option<String>,
}

impl Default for TransportOptions {
    fn default() -> Self {
        Self {
            user_agent: concat!("pabrica/", env!("CARGO_PKG_VERSION")).into(),
            timeout: Duration::from_secs(30),
            ca_file: None,
            proxy: None,
        }
    }
}

pub struct ReqwestTransport {
    client: reqwest::Client,
    /// Follows no redirects, so the caller decides which host sees the token.
    raw: reqwest::Client,
    opts: TransportOptions,
    certs: Vec<reqwest::Certificate>,
    /// The same proxy rules the clients above follow.
    proxies: Matcher,
}

impl ReqwestTransport {
    pub fn new(opts: &TransportOptions) -> Result<Self, HttpError> {
        let certs = match &opts.ca_file {
            Some(path) => std::fs::read(path)
                .map_err(|e| e.to_string())
                .and_then(|pem| {
                    reqwest::Certificate::from_pem_bundle(&pem).map_err(|e| e.to_string())
                })
                .map_err(|e| HttpError::Setup(format!("{}: {e}", path.display())))?,
            None => Vec::new(),
        };
        let proxy = match &opts.proxy {
            Some(p) => Some(
                reqwest::Proxy::all(p)
                    .map_err(|e| HttpError::Setup(format!("network.proxy: {e}")))?,
            ),
            None => None,
        };
        let build = |redirects| {
            let b = Self::builder(opts, &certs, redirects);
            // With no proxy set, reqwest reads the env and the OS settings itself.
            match &proxy {
                Some(p) => b.proxy(p.clone()),
                None => b,
            }
            .build()
            .map_err(|e| HttpError::Setup(e.to_string()))
        };
        Ok(Self {
            client: build(reqwest::redirect::Policy::default())?,
            raw: build(reqwest::redirect::Policy::none())?,
            opts: opts.clone(),
            certs,
            proxies: proxy_matcher(opts.proxy.as_deref(), Matcher::from_system),
        })
    }

    fn builder(
        opts: &TransportOptions,
        certs: &[reqwest::Certificate],
        redirects: reqwest::redirect::Policy,
    ) -> reqwest::ClientBuilder {
        reqwest::Client::builder()
            .user_agent(opts.user_agent.clone())
            .timeout(opts.timeout)
            .redirect(redirects)
            .tls_certs_merge(certs.to_vec())
    }

    async fn exchange(
        client: &reqwest::Client,
        req: HttpRequest,
        max_bytes: Option<usize>,
    ) -> Result<HttpResponse, HttpError> {
        let method = match req.method {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
            Method::Put => reqwest::Method::PUT,
            Method::Patch => reqwest::Method::PATCH,
            Method::Delete => reqwest::Method::DELETE,
            Method::Head => reqwest::Method::HEAD,
            Method::Options => reqwest::Method::OPTIONS,
        };
        let mut rb = client.request(method, &req.url);
        for (k, v) in &req.headers {
            rb = rb.header(k.as_str(), v.as_str());
        }
        if let Some(body) = req.body {
            rb = rb.body(body);
        }
        let mut resp = rb
            .send()
            .await
            .map_err(|e| HttpError::Transport(e.to_string()))?;
        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
            .collect();
        let transport = |e: reqwest::Error| HttpError::Transport(e.to_string());
        let body = match max_bytes {
            None => resp.bytes().await.map_err(transport)?.to_vec(),
            Some(max) => {
                if resp.content_length().is_some_and(|n| n > max as u64) {
                    return Err(too_large(max));
                }
                let mut body = Vec::new();
                while let Some(chunk) = resp.chunk().await.map_err(transport)? {
                    body.extend_from_slice(&chunk);
                    if body.len() > max {
                        return Err(too_large(max));
                    }
                }
                body
            }
        };
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

#[async_trait]
impl HttpTransport for ReqwestTransport {
    async fn send(&self, req: HttpRequest) -> Result<HttpResponse, HttpError> {
        Self::exchange(&self.client, req, None).await
    }

    async fn send_raw(
        &self,
        req: HttpRequest,
        max_bytes: usize,
    ) -> Result<HttpResponse, HttpError> {
        Self::exchange(&self.raw, req, Some(max_bytes)).await
    }

    async fn send_pinned(
        &self,
        req: HttpRequest,
        max_bytes: usize,
        addr: SocketAddr,
    ) -> Result<HttpResponse, HttpError> {
        let url = url::Url::parse(&req.url).map_err(|e| HttpError::Setup(e.to_string()))?;
        // A proxy would resolve the name itself and undo the pin.
        let mut builder =
            Self::builder(&self.opts, &self.certs, reqwest::redirect::Policy::none()).no_proxy();
        if let Some(url::Host::Domain(host)) = url.host() {
            builder = builder.resolve(host, addr);
        }
        let client = builder
            .build()
            .map_err(|e| HttpError::Setup(e.to_string()))?;
        Self::exchange(&client, req, Some(max_bytes)).await
    }

    fn uses_proxy(&self, url: &url::Url) -> bool {
        self.intercept(url).is_some()
    }

    async fn send_proxied(
        &self,
        req: HttpRequest,
        max_bytes: usize,
    ) -> Result<HttpResponse, HttpError> {
        let url = url::Url::parse(&req.url).map_err(|e| HttpError::Setup(e.to_string()))?;
        let hop = self
            .intercept(&url)
            .ok_or_else(|| HttpError::Setup(format!("{url}: no proxy for this address")))?;
        let mut proxy = reqwest::Proxy::all(hop.uri().to_string())
            .map_err(|e| HttpError::Setup(format!("proxy: {e}")))?;
        if let Some(auth) = hop.basic_auth() {
            proxy = proxy.custom_http_auth(auth.clone());
        }
        // Only this proxy: never a direct connection that would skip the address checks.
        let client = Self::builder(&self.opts, &self.certs, reqwest::redirect::Policy::none())
            .proxy(proxy)
            .build()
            .map_err(|e| HttpError::Setup(e.to_string()))?;
        Self::exchange(&client, req, Some(max_bytes)).await
    }
}

impl ReqwestTransport {
    fn intercept(&self, url: &url::Url) -> Option<hyper_util::client::proxy::matcher::Intercept> {
        self.proxies
            .intercept(&url.as_str().parse::<http::Uri>().ok()?)
    }
}

/// How requests prove who we are. The secret never appears in `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub enum Auth {
    None,
    /// `Authorization: Bearer <token>` (GitHub).
    Bearer(String),
    /// HTTP Basic (ADO sends a PAT with an empty user name).
    Basic {
        user: String,
        password: String,
    },
    /// A custom header, e.g. GitLab's `PRIVATE-TOKEN`.
    Header {
        name: String,
        value: String,
    },
}

impl fmt::Debug for Auth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Auth::None => "None",
            Auth::Bearer(_) => "Bearer(***)",
            Auth::Basic { .. } => "Basic(***)",
            Auth::Header { .. } => "Header(***)",
        };
        f.write_str(kind)
    }
}

impl Auth {
    fn header(&self) -> Option<(String, String)> {
        match self {
            Auth::None => None,
            Auth::Bearer(t) => Some(("Authorization".into(), format!("Bearer {t}"))),
            Auth::Basic { user, password } => Some((
                "Authorization".into(),
                format!("Basic {}", base64(format!("{user}:{password}").as_bytes())),
            )),
            Auth::Header { name, value } => Some((name.clone(), value.clone())),
        }
    }
}

/// A GET that may be answered from cache.
#[derive(Clone, Debug, PartialEq)]
pub struct CachedRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

impl CachedRequest {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            headers: Vec::new(),
        }
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cached<T> {
    pub value: T,
    /// True when the server said 304 (or we never asked), so the body is the stored one.
    pub from_cache: bool,
    pub fetched_at: Timestamp,
    /// Headers of the response that produced this value; empty when served without a request.
    pub headers: Vec<(String, String)>,
}

impl<T> Cached<T> {
    pub fn header(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }
}

/// The rate-limit view: one bucket per `x-ratelimit-resource` (GitHub has core, graphql,
/// search), and one pause that holds every request.
#[derive(Default)]
struct RateBook {
    buckets: HashMap<String, RateState>,
    paused_until: Option<Timestamp>,
    /// Throttles in a row; a pause with no server hint doubles with each (GitHub's advice).
    strikes: u32,
}

impl RateBook {
    /// The tightest bucket, with the pause folded in.
    fn view(&self) -> RateState {
        let mut out = self
            .buckets
            .values()
            .min_by(|a, b| fraction(a).total_cmp(&fraction(b)))
            .cloned()
            .unwrap_or_default();
        out.paused_until = self.paused_until;
        out
    }
}

/// Remaining quota as 0.0..=1.0; unknown counts as full.
pub fn fraction(r: &RateState) -> f64 {
    match (r.remaining, r.limit) {
        (Some(rem), Some(lim)) if lim > 0 => f64::from(rem) / f64::from(lim),
        _ => 1.0,
    }
}

pub struct CachedClient {
    transport: Arc<dyn HttpTransport>,
    cache: Arc<dyn HttpCache>,
    auth: Auth,
    /// Prefix for cache keys, so two accounts on one host never share entries.
    namespace: String,
    default_headers: Vec<(String, String)>,
    rate: Mutex<RateBook>,
    limit: Option<Semaphore>,
}

impl CachedClient {
    pub fn new(
        transport: Arc<dyn HttpTransport>,
        cache: Arc<dyn HttpCache>,
        auth: Auth,
        namespace: impl Into<String>,
    ) -> Self {
        Self {
            transport,
            cache,
            auth,
            namespace: namespace.into(),
            default_headers: Vec::new(),
            rate: Mutex::new(RateBook::default()),
            limit: None,
        }
    }

    /// A header sent on every request, e.g. `Accept`.
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.default_headers.push((name.into(), value.into()));
        self
    }

    /// Caps requests in flight at once (ADO asks for two).
    pub fn with_max_concurrent(mut self, n: usize) -> Self {
        self.limit = Some(Semaphore::new(n.max(1)));
        self
    }

    pub fn rate(&self) -> RateState {
        self.rate.lock().map(|r| r.view()).unwrap_or_default()
    }

    fn cache_key(&self, url: &str) -> String {
        format!("{} {url}", self.namespace)
    }

    /// GET with `If-None-Match` / `If-Modified-Since` from the cache. On 304 returns the cached body.
    pub async fn get_json<T: DeserializeOwned>(
        &self,
        req: CachedRequest,
    ) -> Result<Cached<T>, HttpError> {
        let key = self.cache_key(&req.url);
        let stored = self.cache.get(&key);
        let mut headers = req.headers;
        if let Some(entry) = &stored {
            if let Some(etag) = &entry.etag {
                headers.push(("If-None-Match".into(), etag.clone()));
            }
            if let Some(lm) = &entry.last_modified {
                headers.push(("If-Modified-Since".into(), lm.clone()));
            }
        }
        let resp = self.exchange(Method::Get, &req.url, headers, None).await?;
        let now = Utc::now();
        if resp.status == 304 {
            let Some(mut entry) = stored else {
                return Err(HttpError::Status {
                    status: 304,
                    body: "not modified, but nothing cached".into(),
                });
            };
            entry.fetched_at = now;
            let value = decode(&entry.body)?;
            self.cache.put(&key, entry);
            return Ok(Cached {
                value,
                from_cache: true,
                fetched_at: now,
                headers: resp.headers,
            });
        }
        let resp = check(resp)?;
        let value = decode(&resp.body)?;
        let etag = resp.header("etag").map(str::to_owned);
        let last_modified = resp.header("last-modified").map(str::to_owned);
        if etag.is_some() || last_modified.is_some() {
            self.cache.put(
                &key,
                CacheEntry {
                    etag,
                    last_modified,
                    body: resp.body,
                    fetched_at: now,
                },
            );
        }
        Ok(Cached {
            value,
            from_cache: false,
            fetched_at: now,
            headers: resp.headers,
        })
    }

    /// GETs a list and the pages after it, at most `max_pages`. The `Link` header's `rel="next"`
    /// leads on; a 304 may drop that header, so a full cached page then leads to `page=N+1`.
    pub async fn get_pages<T: DeserializeOwned>(
        &self,
        url: &str,
        per_page: usize,
        max_pages: usize,
    ) -> Result<Vec<T>, HttpError> {
        let mut out = Vec::new();
        let mut next = Some(url.to_owned());
        for page in 1..=max_pages.max(1) {
            let Some(u) = next.take() else { break };
            let got = self.get_json::<Vec<T>>(CachedRequest::new(u)).await?;
            let full = got.from_cache && got.value.len() >= per_page;
            next = got.header("link").and_then(next_link).or_else(|| {
                let sep = if url.contains('?') { '&' } else { '?' };
                full.then(|| format!("{url}{sep}page={}", page + 1))
            });
            out.extend(got.value);
        }
        if next.is_some() {
            tracing::debug!(url, max_pages, "list cut at the page cap");
        }
        Ok(out)
    }

    /// The stored body for `url`, without any request.
    pub fn cached_json<T: DeserializeOwned>(&self, url: &str) -> Option<Cached<T>> {
        let entry = self.cache.get(&self.cache_key(url))?;
        Some(Cached {
            value: decode(&entry.body).ok()?,
            from_cache: true,
            fetched_at: entry.fetched_at,
            headers: Vec::new(),
        })
    }

    /// Stores a value the provider built itself (e.g. a GraphQL detail) under `key`.
    pub fn remember<T: serde::Serialize>(&self, key: &str, value: &T) {
        if let Ok(body) = serde_json::to_vec(value) {
            self.cache.put(
                &self.cache_key(key),
                CacheEntry {
                    etag: None,
                    last_modified: None,
                    body,
                    fetched_at: Utc::now(),
                },
            );
        }
    }

    /// A non-cached request with an optional JSON body, decoded as JSON.
    pub async fn send_json<T: DeserializeOwned>(
        &self,
        method: Method,
        url: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<T, HttpError> {
        let resp = self.send(method, url, body).await?;
        decode(&resp.body)
    }

    /// A non-cached request; any non-2xx status is an error.
    pub async fn send(
        &self,
        method: Method,
        url: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<HttpResponse, HttpError> {
        self.send_as(method, url, body, "application/json").await
    }

    /// [`Self::send`] with another JSON content type, such as `application/json-patch+json`.
    pub async fn send_as(
        &self,
        method: Method,
        url: &str,
        body: Option<&serde_json::Value>,
        content_type: &str,
    ) -> Result<HttpResponse, HttpError> {
        let mut headers = Vec::new();
        let bytes = match body {
            Some(b) => {
                headers.push(("Content-Type".into(), content_type.into()));
                Some(serde_json::to_vec(b).map_err(|e| HttpError::Decode(e.to_string()))?)
            }
            None => None,
        };
        check(self.exchange(method, url, headers, bytes).await?)
    }

    /// A non-cached GET with its own `Accept`, the body as text (a diff, say).
    pub async fn get_text(&self, url: &str, accept: &str) -> Result<String, HttpError> {
        let headers = vec![("Accept".into(), accept.into())];
        let resp = check(self.exchange(Method::Get, url, headers, None).await?)?;
        Ok(String::from_utf8_lossy(&resp.body).into_owned())
    }

    /// Sends one request: honours a pause, adds auth, records rate headers.
    async fn exchange(
        &self,
        method: Method,
        url: &str,
        extra: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    ) -> Result<HttpResponse, HttpError> {
        if let Some(until) = self.paused() {
            return Err(HttpError::RateLimited { until: Some(until) });
        }
        let _permit = match &self.limit {
            Some(s) => Some(
                s.acquire()
                    .await
                    .map_err(|e| HttpError::Transport(e.to_string()))?,
            ),
            None => None,
        };
        let mut headers = self.default_headers.clone();
        headers.extend(self.auth.header());
        // A header the caller sets, such as `Accept`, replaces the default one.
        headers.retain(|(k, _)| !extra.iter().any(|(e, _)| e.eq_ignore_ascii_case(k)));
        headers.extend(extra);
        let resp = self
            .transport
            .send(HttpRequest {
                method,
                url: url.to_owned(),
                headers,
                body,
            })
            .await?;
        self.observe(&resp)
    }

    /// GETs an image from `url`, following up to five redirects by hand. The token goes only
    /// to `hosts.signed_in`; any other hop is sent without it. Bodies are capped at
    /// [`MAX_IMAGE_BYTES`] and cached by URL, since attachment URLs never change content.
    pub async fn get_image(
        &self,
        url: &str,
        hosts: &ImageHosts,
    ) -> Result<FetchedImage, HttpError> {
        let mut next = url::Url::parse(url).map_err(|e| HttpError::Setup(format!("{url}: {e}")))?;
        let refuse = |u: &url::Url| {
            HttpError::Setup(format!("{u} is not an image route on this account's hosts"))
        };
        if !hosts.allows(&next) {
            return Err(refuse(&next));
        }
        let key = format!("{}{}", pabrica_store::IMAGE_KEY_PREFIX, self.cache_key(url));
        let cache = self.cache.clone();
        let k = key.clone();
        let hit = tokio::task::spawn_blocking(move || cache.get(&k))
            .await
            .ok()
            .flatten();
        if let Some(img) = hit.and_then(|e| FetchedImage::sniffed(e.body)) {
            return Ok(img);
        }
        for _ in 0..=5 {
            if !matches!(next.scheme(), "https" | "http") {
                return Err(HttpError::Setup(format!("{next}: not a web address")));
            }
            let resp = if hosts.allows(&next) {
                self.image_hop(next.as_str(), hosts.signs(&next), Route::Direct)
                    .await?
            } else {
                // Object storage (GCS, S3, Azure Blob) on another host: https only, never with
                // the token. Behind a proxy the proxy resolves the name, so only a literal
                // address can be checked; otherwise the checked public address is pinned.
                let route = match off_host(&next)? {
                    _ if self.transport.uses_proxy(&next) => Route::Proxied,
                    OffHost::Ip(ip) => Route::Pinned(SocketAddr::new(ip, port(&next))),
                    OffHost::Name(name) => Route::Pinned(self.public_addr(&next, &name).await?),
                };
                self.image_hop(next.as_str(), false, route).await?
            };
            if (300..400).contains(&resp.status)
                && let Some(loc) = resp.header("location")
            {
                next = next
                    .join(loc)
                    .map_err(|e| HttpError::Decode(format!("redirect {loc}: {e}")))?;
                continue;
            }
            let resp = check(resp)?;
            let img = FetchedImage::sniffed(resp.body)
                .ok_or_else(|| HttpError::Decode(format!("{url} is not an image")))?;
            let (cache, entry) = (
                self.cache.clone(),
                CacheEntry {
                    etag: None,
                    last_modified: None,
                    body: img.bytes.clone(),
                    fetched_at: Utc::now(),
                },
            );
            let _ = tokio::task::spawn_blocking(move || cache.put(&key, entry)).await;
            return Ok(img);
        }
        Err(HttpError::Transport(format!("{url}: too many redirects")))
    }

    /// The public address `name` resolves to, to pin the hop to. Every address must be public.
    async fn public_addr(&self, url: &url::Url, name: &str) -> Result<SocketAddr, HttpError> {
        let port = port(url);
        let ips = self.transport.resolve(name, port).await?;
        match ips.first() {
            None => Err(refused(url, "the name has no address")),
            Some(_) if !ips.iter().all(|ip| is_public(*ip)) => {
                Err(refused(url, "not a public address"))
            }
            Some(ip) => Ok(SocketAddr::new(*ip, port)),
        }
    }

    async fn image_hop(
        &self,
        url: &str,
        sign: bool,
        route: Route,
    ) -> Result<HttpResponse, HttpError> {
        if let Some(until) = self.paused() {
            return Err(HttpError::RateLimited { until: Some(until) });
        }
        let _permit = match &self.limit {
            Some(s) => Some(
                s.acquire()
                    .await
                    .map_err(|e| HttpError::Transport(e.to_string()))?,
            ),
            None => None,
        };
        let mut headers = vec![("Accept".to_owned(), "image/*,*/*;q=0.5".to_owned())];
        if sign {
            headers.extend(self.auth.header());
        }
        let req = HttpRequest {
            method: Method::Get,
            url: url.to_owned(),
            headers,
            body: None,
        };
        let t = &self.transport;
        let resp = match route {
            Route::Direct => t.send_raw(req, MAX_IMAGE_BYTES).await?,
            Route::Pinned(addr) => t.send_pinned(req, MAX_IMAGE_BYTES, addr).await?,
            Route::Proxied => t.send_proxied(req, MAX_IMAGE_BYTES).await?,
        };
        if sign { self.observe(&resp) } else { Ok(resp) }
    }

    fn paused(&self) -> Option<Timestamp> {
        let mut book = self.rate.lock().ok()?;
        match book.paused_until {
            Some(t) if t > Utc::now() => Some(t),
            Some(_) => {
                book.paused_until = None;
                None
            }
            None => None,
        }
    }

    /// Records rate headers; turns a throttling response into `RateLimited` and a pause.
    /// A success that says to slow down (`Retry-After` on a 2xx, as ADO sends, or no quota
    /// left) still returns its body, but pauses the requests after it.
    fn observe(&self, resp: &HttpResponse) -> Result<HttpResponse, HttpError> {
        let now = Utc::now();
        let seen = parse_rate(resp);
        let exhausted = seen.as_ref().and_then(|r| r.remaining) == Some(0);
        let throttled = resp.status == 429
            || (resp.status == 403
                && (resp.header("retry-after").is_some() || exhausted || mentions_limit(resp)))
            || (resp.is_success() && graphql_rate_limited(resp));
        // `Retry-After` first; the quota reset only when the quota is spent (a secondary limit
        // with quota left waits the fallback instead).
        let hinted = retry_after(resp, now)
            .or_else(|| seen.as_ref().and_then(|r| r.reset_at).filter(|_| exhausted))
            .filter(|t| *t > now);
        let mut until = None;
        if let Ok(mut book) = self.rate.lock() {
            if let Some(state) = seen.clone() {
                let resource = resp
                    .header("x-ratelimit-resource")
                    .unwrap_or("default")
                    .to_owned();
                book.buckets.insert(resource, state);
            }
            if throttled {
                let t = hinted.unwrap_or_else(|| now + fallback_pause(book.strikes));
                book.strikes = book.strikes.saturating_add(1);
                book.paused_until = Some(t);
                until = Some(t);
            } else if resp.is_success() {
                book.strikes = 0;
                if let Some(t) = hinted {
                    tracing::info!(?t, "server asked to slow down; pausing after this reply");
                    book.paused_until = Some(book.paused_until.map_or(t, |p| p.max(t)));
                }
            }
        }
        if throttled {
            tracing::warn!(status = resp.status, ?until, "rate limited; pausing");
            return Err(HttpError::RateLimited { until });
        }
        Ok(resp.clone())
    }
}

/// The pause when the server names no time: a minute, doubling per throttle in a row, at most 15.
fn fallback_pause(strikes: u32) -> chrono::Duration {
    chrono::Duration::seconds((60i64 << strikes.min(4)).min(15 * 60))
}

/// GitHub's secondary limit can come as a 403 with only a message.
fn mentions_limit(resp: &HttpResponse) -> bool {
    resp.body.len() <= 4096
        && String::from_utf8_lossy(&resp.body)
            .to_ascii_lowercase()
            .contains("rate limit")
}

/// GraphQL reports both limits as a 200 with no data and a rate-limit error.
fn graphql_rate_limited(resp: &HttpResponse) -> bool {
    if resp.body.len() > 4096 || !resp.body.starts_with(b"{") {
        return false;
    }
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&resp.body) else {
        return false;
    };
    let limited = |e: &serde_json::Value| {
        e.get("type").and_then(|t| t.as_str()) == Some("RATE_LIMITED")
            || e.get("message")
                .and_then(|m| m.as_str())
                .is_some_and(|m| m.to_ascii_lowercase().contains("rate limit"))
    };
    v.get("data").is_none_or(serde_json::Value::is_null)
        && v.get("errors")
            .and_then(|e| e.as_array())
            .is_some_and(|es| es.iter().any(limited))
}

/// How an image hop reaches its host.
enum Route {
    /// The provider's own host, through any configured proxy.
    Direct,
    /// Straight to this checked public address.
    Pinned(SocketAddr),
    /// Through the proxy, which resolves the name.
    Proxied,
}

/// An off-host hop's host after the checks that need no DNS.
enum OffHost {
    Ip(IpAddr),
    Name(String),
}

/// Refuses an off-host hop that is not https, has no host, names `localhost`, or is a
/// literal address that is not public.
fn off_host(url: &url::Url) -> Result<OffHost, HttpError> {
    if url.scheme() != "https" {
        return Err(refused(url, "not https"));
    }
    let ip = match url.host() {
        Some(url::Host::Ipv4(ip)) => IpAddr::V4(ip),
        Some(url::Host::Ipv6(ip)) => IpAddr::V6(ip),
        Some(url::Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            if d == "localhost" || d.ends_with(".localhost") {
                return Err(refused(url, "localhost"));
            }
            return Ok(OffHost::Name(d));
        }
        None => return Err(refused(url, "no host")),
    };
    if !is_public(ip) {
        return Err(refused(url, "not a public address"));
    }
    Ok(OffHost::Ip(ip))
}

fn port(url: &url::Url) -> u16 {
    url.port_or_known_default().unwrap_or(443)
}

fn refused(url: &url::Url, why: &str) -> HttpError {
    HttpError::Setup(format!("{url}: redirect refused: {why}"))
}

/// Images larger than this are refused (10 MB).
pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;

/// Which hosts a provider's images may come from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageHosts {
    /// The provider's own roots. Only these get the token, and only over their own scheme.
    pub signed_in: Vec<Root>,
    /// Host suffixes fetched without the token, e.g. `.githubusercontent.com`.
    pub anonymous: Vec<String>,
    /// The paths on a signed-in host that may be fetched.
    pub routes: ImageRoutes,
}

/// A provider root: its origin (`https://host[:port]`), `host[:port]` and path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
    origin: String,
    authority: String,
    path: String,
}

/// The upload and attachment routes a provider serves images from (review 3, finding 4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageRoutes {
    /// Any path. Only for tests.
    #[default]
    Any,
    /// `/user-attachments/assets/<id>`, `/user-attachments/files/<id>/<name>` and
    /// `/<owner>/<repo>/assets/<user>/<id>`.
    GitHub,
    /// `<project>/uploads/<hex>/<file>`, `-/project/<id>/uploads/...` or the API's
    /// `api/v4/projects/<id>/uploads/...`.
    GitLab,
    /// `.../_apis/wit/attachments/<id>[/<name>]`.
    Ado,
}

impl ImageRoutes {
    /// True when `path`, relative to the provider root, is one of these routes.
    pub fn allows(self, path: &str) -> bool {
        let s: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        match self {
            ImageRoutes::Any => true,
            ImageRoutes::GitHub => matches!(
                s.as_slice(),
                ["user-attachments", "assets", _]
                    | ["user-attachments", "files", _, _]
                    | [_, _, "assets", _, _]
            ),
            ImageRoutes::GitLab => {
                let n = s.len();
                if n < 4
                    || s[n - 3] != "uploads"
                    || !s[n - 2].bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return false;
                }
                match &s[..n - 3] {
                    ["api", "v4", "projects", _] | ["-", "project", _] => true,
                    // A project path: no `-` routes (blob, raw) and not the API.
                    p => p.first() != Some(&"api") && !p.contains(&"-"),
                }
            }
            ImageRoutes::Ado => s
                .windows(3)
                .position(|w| w == ["_apis", "wit", "attachments"])
                .is_some_and(|i| matches!(s.len() - i, 4 | 5)),
        }
    }
}

impl ImageHosts {
    /// These root URLs, e.g. the API and web roots.
    pub fn roots(roots: &[&str]) -> Self {
        Self {
            signed_in: roots
                .iter()
                .filter_map(|r| url::Url::parse(r).ok())
                .filter_map(|u| {
                    Some(Root {
                        origin: u.origin().ascii_serialization(),
                        authority: authority(&u)?,
                        path: u.path().trim_end_matches('/').to_owned(),
                    })
                })
                .collect(),
            anonymous: Vec::new(),
            routes: ImageRoutes::Any,
        }
    }

    pub fn anonymous(mut self, suffix: &str) -> Self {
        self.anonymous.push(suffix.to_owned());
        self
    }

    pub fn routes(mut self, routes: ImageRoutes) -> Self {
        self.routes = routes;
        self
    }

    /// The root on `url`'s host and port, if `url`'s path is one of the image routes.
    fn root_of(&self, url: &url::Url) -> Option<&Root> {
        let a = authority(url)?;
        self.signed_in.iter().find(|r| {
            r.authority == a
                && self.routes.allows(
                    url.path()
                        .strip_prefix(r.path.as_str())
                        .unwrap_or(url.path()),
                )
        })
    }

    /// The token goes only to a root's own scheme too: never over `http` to an `https` root.
    pub fn signs(&self, url: &url::Url) -> bool {
        self.root_of(url)
            .is_some_and(|r| r.origin == url.origin().ascii_serialization())
    }

    pub fn allows(&self, url: &url::Url) -> bool {
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        self.root_of(url).is_some()
            || self
                .anonymous
                .iter()
                .any(|s| host.ends_with(s.as_str()) || Some(host.as_str()) == s.strip_prefix('.'))
    }
}

/// False for loopback, private, link-local (cloud metadata), CGNAT, unique-local, multicast and
/// other reserved addresses, including IPv4 addresses wrapped in IPv6.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let [o0, o1, ..] = a.octets();
            !(a.is_unspecified()
                || a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || a.is_broadcast()
                || a.is_multicast()
                || a.is_documentation()
                || o0 == 0
                || o0 >= 240
                || (o0 == 100 && (o1 & 0xc0) == 64)
                || (o0 == 192 && o1 == 0)
                || (o0 == 198 && (o1 & 0xfe) == 18))
        }
        IpAddr::V6(a) => {
            if let Some(m) = a.to_ipv4_mapped() {
                return is_public(IpAddr::V4(m));
            }
            let v4 = |hi: u16, lo: u16| {
                let [a, b] = hi.to_be_bytes();
                let [c, d] = lo.to_be_bytes();
                is_public(IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d)))
            };
            let s = a.segments();
            match s {
                // IPv4-compatible `::a.b.c.d` and NAT64 `64:ff9b::a.b.c.d`.
                [0, 0, 0, 0, 0, 0, hi, lo] | [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => v4(hi, lo),
                // 6to4 carries an IPv4 address in its prefix.
                [0x2002, hi, lo, ..] => v4(hi, lo),
                _ => {
                    !(a.is_multicast()
                        || (s[0] & 0xfe00) == 0xfc00
                        || (s[0] & 0xffc0) == 0xfe80
                        || (s[0] == 0x2001 && s[1] == 0x0db8))
                }
            }
        }
    }
}

/// `host` or `host:port`, lower case, with the scheme's default port left out.
fn authority(url: &url::Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    Some(match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchedImage {
    /// Read from the bytes, not the response header.
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

impl FetchedImage {
    /// `None` unless the bytes are an image (a sign-in page comes back as HTML).
    pub fn sniffed(bytes: Vec<u8>) -> Option<Self> {
        let b = bytes.as_slice();
        let head = String::from_utf8_lossy(&b[..b.len().min(512)]).to_ascii_lowercase();
        let content_type = if b.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
            "image/jpeg"
        } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
            "image/gif"
        } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
            "image/webp"
        } else if b.starts_with(b"BM") {
            "image/bmp"
        } else if head.trim_start().starts_with("<svg")
            || (head.trim_start().starts_with("<?xml") && head.contains("<svg"))
        {
            "image/svg+xml"
        } else {
            return None;
        };
        Some(Self {
            content_type,
            bytes,
        })
    }
}

/// The `rel="next"` URL of a `Link` header (GitHub and GitLab both send one).
pub fn next_link(link: &str) -> Option<String> {
    link.split(',').find_map(|part| {
        let (url, params) = part.split_once(';')?;
        params
            .split(';')
            .any(|p| p.trim() == "rel=\"next\"")
            .then(|| {
                url.trim()
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .to_owned()
            })
    })
}

fn check(resp: HttpResponse) -> Result<HttpResponse, HttpError> {
    match resp.status {
        s if (200..300).contains(&s) => Ok(resp),
        401 => Err(HttpError::Auth),
        status => Err(HttpError::Status {
            status,
            body: String::from_utf8_lossy(&resp.body)
                .chars()
                .take(500)
                .collect(),
        }),
    }
}

fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, HttpError> {
    // An empty 2xx body (e.g. 204) decodes as JSON null.
    let body: &[u8] = if body.is_empty() { b"null" } else { body };
    serde_json::from_slice(body).map_err(|e| HttpError::Decode(e.to_string()))
}

/// Reads `x-ratelimit-*` (GitHub) or `ratelimit-*` (GitLab) headers.
pub fn parse_rate(resp: &HttpResponse) -> Option<RateState> {
    let get = |name: &str| {
        resp.header(&format!("x-ratelimit-{name}"))
            .or_else(|| resp.header(&format!("ratelimit-{name}")))
    };
    let remaining = get("remaining").and_then(|v| v.trim().parse().ok());
    let limit = get("limit").and_then(|v| v.trim().parse().ok());
    let reset_at = get("reset")
        .and_then(|v| v.trim().parse::<i64>().ok())
        .and_then(|s| chrono::DateTime::from_timestamp(s, 0));
    (remaining.is_some() || limit.is_some()).then_some(RateState {
        remaining,
        limit,
        reset_at,
        paused_until: None,
    })
}

/// `Retry-After` as seconds or an HTTP date.
fn retry_after(resp: &HttpResponse, now: Timestamp) -> Option<Timestamp> {
    let v = resp.header("retry-after")?.trim();
    if let Ok(secs) = v.parse::<i64>() {
        return Some(now + chrono::Duration::seconds(secs));
    }
    chrono::DateTime::parse_from_rfc2822(v)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// An `HttpCache` in memory, for tests and until the store backs it.
#[derive(Default)]
pub struct MemoryCache {
    entries: Mutex<HashMap<String, CacheEntry>>,
}

impl MemoryCache {
    pub fn new() -> Self {
        Self::default()
    }
}

impl HttpCache for MemoryCache {
    fn get(&self, key: &str) -> Option<CacheEntry> {
        self.entries.lock().ok()?.get(key).cloned()
    }

    fn put(&self, key: &str, entry: CacheEntry) {
        if let Ok(mut m) = self.entries.lock() {
            m.insert(key.to_owned(), entry);
        }
    }
}

/// A scripted transport for tests in this crate (GitHub, ADO, GitLab).
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::collections::VecDeque;

    struct Route {
        method: Method,
        url: String,
        replies: VecDeque<HttpResponse>,
    }

    /// Answers by exact method and URL. Replies queue up; the last one repeats.
    #[derive(Default)]
    pub struct FakeTransport {
        routes: Mutex<Vec<Route>>,
        log: Mutex<Vec<HttpRequest>>,
        dns: Mutex<HashMap<String, Vec<IpAddr>>>,
        pins: Mutex<Vec<(String, SocketAddr)>>,
        proxy: Mutex<bool>,
        proxied: Mutex<Vec<String>>,
    }

    impl FakeTransport {
        pub fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }

        pub fn on(&self, method: Method, url: &str, reply: HttpResponse) -> &Self {
            let mut routes = self.routes.lock().unwrap();
            match routes
                .iter_mut()
                .find(|r| r.method == method && r.url == url)
            {
                Some(r) => r.replies.push_back(reply),
                None => routes.push(Route {
                    method,
                    url: url.to_owned(),
                    replies: VecDeque::from([reply]),
                }),
            }
            self
        }

        /// Makes `host` resolve to `ip`. Unknown names fail to resolve.
        pub fn dns(&self, host: &str, ip: &str) -> &Self {
            let ip = ip.parse().unwrap();
            self.dns
                .lock()
                .unwrap()
                .entry(host.to_owned())
                .or_default()
                .push(ip);
            self
        }

        /// Sends every request through a pretend proxy.
        pub fn behind_proxy(&self) -> &Self {
            *self.proxy.lock().unwrap() = true;
            self
        }

        /// The URLs sent through the proxy.
        pub fn proxied(&self) -> Vec<String> {
            self.proxied.lock().unwrap().clone()
        }

        /// The URLs sent with a pinned address, and that address.
        pub fn pins(&self) -> Vec<(String, SocketAddr)> {
            self.pins.lock().unwrap().clone()
        }

        pub fn requests(&self) -> Vec<HttpRequest> {
            self.log.lock().unwrap().clone()
        }

        pub fn count(&self, method: Method, url: &str) -> usize {
            self.requests()
                .iter()
                .filter(|r| r.method == method && r.url == url)
                .count()
        }
    }

    #[async_trait]
    impl HttpTransport for FakeTransport {
        async fn send(&self, req: HttpRequest) -> Result<HttpResponse, HttpError> {
            self.log.lock().unwrap().push(req.clone());
            let mut routes = self.routes.lock().unwrap();
            let route = routes
                .iter_mut()
                .find(|r| r.method == req.method && r.url == req.url)
                .ok_or_else(|| {
                    HttpError::Transport(format!("no fake route for {:?} {}", req.method, req.url))
                })?;
            Ok(if route.replies.len() > 1 {
                route.replies.pop_front().unwrap()
            } else {
                route.replies[0].clone()
            })
        }

        async fn resolve(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, HttpError> {
            self.dns
                .lock()
                .unwrap()
                .get(host)
                .cloned()
                .ok_or_else(|| HttpError::Transport(format!("{host}: no fake address")))
        }

        async fn send_pinned(
            &self,
            req: HttpRequest,
            max_bytes: usize,
            addr: SocketAddr,
        ) -> Result<HttpResponse, HttpError> {
            self.pins.lock().unwrap().push((req.url.clone(), addr));
            self.send_raw(req, max_bytes).await
        }

        fn uses_proxy(&self, _url: &url::Url) -> bool {
            *self.proxy.lock().unwrap()
        }

        async fn send_proxied(
            &self,
            req: HttpRequest,
            max_bytes: usize,
        ) -> Result<HttpResponse, HttpError> {
            self.proxied.lock().unwrap().push(req.url.clone());
            self.send_raw(req, max_bytes).await
        }
    }

    pub fn json(status: u16, body: &str) -> HttpResponse {
        HttpResponse {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            body: body.as_bytes().to_vec(),
        }
    }

    pub fn with(mut resp: HttpResponse, name: &str, value: &str) -> HttpResponse {
        resp.headers.push((name.into(), value.into()));
        resp
    }

    pub fn not_modified() -> HttpResponse {
        HttpResponse {
            status: 304,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    const URL: &str = "https://api.example.com/thing";

    fn client(fake: Arc<FakeTransport>) -> CachedClient {
        CachedClient::new(
            fake,
            Arc::new(MemoryCache::new()),
            Auth::Bearer("t0k".into()),
            "test",
        )
    }

    #[test]
    fn next_link_finds_the_next_page() {
        let link = r#"<https://h/x?page=1>; rel="prev", <https://h/x?page=3>; rel="next", <https://h/x?page=9>; rel="last""#;
        assert_eq!(next_link(link).as_deref(), Some("https://h/x?page=3"));
        assert_eq!(next_link(r#"<https://h/x?page=1>; rel="first""#), None);
    }

    #[tokio::test]
    async fn get_pages_follows_links_up_to_the_cap() {
        let fake = FakeTransport::new();
        let p2 = "https://api.example.com/thing?per_page=2&page=2";
        let p3 = "https://api.example.com/thing?per_page=2&page=3";
        let first = "https://api.example.com/thing?per_page=2";
        let link = |u: &str| format!("<{u}>; rel=\"next\"");
        fake.on(
            Method::Get,
            first,
            with(json(200, "[1,2]"), "Link", &link(p2)),
        )
        .on(Method::Get, p2, with(json(200, "[3,4]"), "Link", &link(p3)))
        .on(Method::Get, p3, json(200, "[5]"));
        let c = client(fake.clone());
        let all: Vec<u32> = c.get_pages(first, 2, 10).await.unwrap();
        assert_eq!(all, vec![1, 2, 3, 4, 5]);
        let capped: Vec<u32> = c.get_pages(first, 2, 2).await.unwrap();
        assert_eq!(capped, vec![1, 2, 3, 4]);
        assert_eq!(
            fake.count(Method::Get, p3),
            1,
            "the cap stops before page 3"
        );
    }

    #[tokio::test]
    async fn get_pages_makes_one_call_for_a_short_list() {
        let fake = FakeTransport::new();
        fake.on(Method::Get, URL, json(200, "[1,2,3]"));
        let c = client(fake.clone());
        let all: Vec<u32> = c.get_pages(URL, 100, 10).await.unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(fake.requests().len(), 1);
    }

    #[tokio::test]
    async fn get_pages_goes_on_by_page_number_when_a_304_drops_the_link() {
        let fake = FakeTransport::new();
        let first = "https://api.example.com/thing?per_page=2";
        let p2 = "https://api.example.com/thing?per_page=2&page=2";
        let page1 = with(json(200, "[1,2]"), "ETag", "\"a\"");
        fake.on(
            Method::Get,
            first,
            with(page1, "Link", &format!("<{p2}>; rel=\"next\"")),
        )
        .on(Method::Get, first, not_modified())
        .on(Method::Get, p2, json(200, "[3]"));
        let c = client(fake.clone());
        let _: Vec<u32> = c.get_pages(first, 2, 10).await.unwrap();
        let again: Vec<u32> = c.get_pages(first, 2, 10).await.unwrap();
        assert_eq!(again, vec![1, 2, 3]);
    }

    #[tokio::test]
    async fn not_modified_returns_cached_body() {
        let fake = FakeTransport::new();
        fake.on(
            Method::Get,
            URL,
            with(json(200, r#"{"n":1}"#), "ETag", "\"v1\""),
        )
        .on(Method::Get, URL, not_modified());
        let c = client(fake.clone());

        let first: Cached<serde_json::Value> = c.get_json(CachedRequest::new(URL)).await.unwrap();
        assert!(!first.from_cache);
        let second: Cached<serde_json::Value> = c.get_json(CachedRequest::new(URL)).await.unwrap();
        assert!(second.from_cache);
        assert_eq!(second.value, serde_json::json!({"n": 1}));

        let reqs = fake.requests();
        assert_eq!(reqs[0].header("if-none-match"), None);
        assert_eq!(reqs[1].header("if-none-match"), Some("\"v1\""));
        assert_eq!(reqs[1].header("authorization"), Some("Bearer t0k"));
    }

    #[tokio::test]
    async fn last_modified_becomes_if_modified_since() {
        let fake = FakeTransport::new();
        let lm = "Wed, 16 Dec 2026 10:00:00 GMT";
        fake.on(Method::Get, URL, with(json(200, "[]"), "Last-Modified", lm))
            .on(Method::Get, URL, not_modified());
        let c = client(fake.clone());
        let _: Cached<Vec<u8>> = c.get_json(CachedRequest::new(URL)).await.unwrap();
        let again: Cached<Vec<u8>> = c.get_json(CachedRequest::new(URL)).await.unwrap();
        assert!(again.from_cache);
        assert_eq!(fake.requests()[1].header("if-modified-since"), Some(lm));
        assert!(c.cached_json::<Vec<u8>>(URL).is_some());
    }

    #[tokio::test]
    async fn rate_headers_are_tracked_per_resource() {
        let fake = FakeTransport::new();
        let r = with(json(200, "{}"), "x-ratelimit-remaining", "100");
        let r = with(r, "x-ratelimit-limit", "5000");
        let r = with(r, "x-ratelimit-reset", "1800000000");
        let r = with(r, "x-ratelimit-resource", "core");
        fake.on(Method::Get, URL, r);
        let c = client(fake);
        let _: Cached<serde_json::Value> = c.get_json(CachedRequest::new(URL)).await.unwrap();
        let rate = c.rate();
        assert_eq!(rate.remaining, Some(100));
        assert_eq!(rate.limit, Some(5000));
        assert_eq!(rate.reset_at.map(|t| t.timestamp()), Some(1_800_000_000));
        assert!((fraction(&rate) - 0.02).abs() < 1e-9);
    }

    #[tokio::test]
    async fn retry_after_pauses_and_stops_sending() {
        let fake = FakeTransport::new();
        fake.on(
            Method::Get,
            URL,
            with(json(429, "{}"), "Retry-After", "120"),
        );
        let c = client(fake.clone());
        let err = c
            .get_json::<serde_json::Value>(CachedRequest::new(URL))
            .await
            .unwrap_err();
        assert!(matches!(err, HttpError::RateLimited { until: Some(_) }));
        let paused = c.rate().paused_until.unwrap();
        assert!(paused > Utc::now() + chrono::Duration::seconds(100));

        let again = c
            .get_json::<serde_json::Value>(CachedRequest::new(URL))
            .await;
        assert!(matches!(again, Err(HttpError::RateLimited { .. })));
        assert_eq!(fake.requests().len(), 1, "no request while paused");
    }

    #[tokio::test]
    async fn forbidden_with_zero_remaining_pauses_until_reset() {
        let fake = FakeTransport::new();
        let reset = (Utc::now() + chrono::Duration::seconds(600)).timestamp();
        let r = with(json(403, "{}"), "x-ratelimit-remaining", "0");
        let r = with(r, "x-ratelimit-reset", &reset.to_string());
        fake.on(Method::Get, URL, r);
        let c = client(fake);
        let err = c
            .get_json::<serde_json::Value>(CachedRequest::new(URL))
            .await;
        assert!(matches!(err, Err(HttpError::RateLimited { .. })));
        assert_eq!(c.rate().paused_until.map(|t| t.timestamp()), Some(reset));
    }

    #[tokio::test]
    async fn not_modified_keeps_the_body_and_moves_fetched_at() {
        let fake = FakeTransport::new();
        fake.on(Method::Get, URL, with(json(200, "[7]"), "ETag", "\"a\""))
            .on(Method::Get, URL, not_modified());
        let cache = Arc::new(MemoryCache::new());
        let c = CachedClient::new(fake, cache.clone(), Auth::None, "t");
        let _: Cached<Vec<u8>> = c.get_json(CachedRequest::new(URL)).await.unwrap();
        let key = format!("t {URL}");
        let mut old = cache.get(&key).unwrap();
        old.fetched_at = Utc::now() - chrono::Duration::hours(1);
        cache.put(&key, old);

        let again: Cached<Vec<u8>> = c.get_json(CachedRequest::new(URL)).await.unwrap();
        assert!(again.from_cache);
        assert_eq!(again.value, vec![7]);
        let stored = cache.get(&key).unwrap();
        assert!(stored.fetched_at > Utc::now() - chrono::Duration::minutes(1));
        assert_eq!(stored.etag.as_deref(), Some("\"a\""));
    }

    #[tokio::test]
    async fn graphql_rate_limit_on_a_200_pauses_until_reset() {
        let fake = FakeTransport::new();
        let reset = (Utc::now() + chrono::Duration::seconds(900)).timestamp();
        let body = r#"{"data":null,"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#;
        let r = with(json(200, body), "x-ratelimit-remaining", "0");
        let r = with(r, "x-ratelimit-reset", &reset.to_string());
        fake.on(Method::Post, URL, r);
        let c = client(fake.clone());
        let err = c.send(Method::Post, URL, None).await;
        assert!(matches!(err, Err(HttpError::RateLimited { .. })));
        assert_eq!(c.rate().paused_until.map(|t| t.timestamp()), Some(reset));
        assert!(c.send(Method::Post, URL, None).await.is_err());
        assert_eq!(fake.requests().len(), 1, "no request while paused");
    }

    #[tokio::test]
    async fn secondary_limit_without_a_time_waits_a_minute_not_the_hour() {
        let fake = FakeTransport::new();
        let reset = (Utc::now() + chrono::Duration::seconds(3000)).timestamp();
        let body = r#"{"message":"You have exceeded a secondary rate limit."}"#;
        let r = with(json(403, body), "x-ratelimit-remaining", "4000");
        let r = with(r, "x-ratelimit-reset", &reset.to_string());
        fake.on(Method::Get, URL, r);
        let c = client(fake);
        let err = c
            .get_json::<serde_json::Value>(CachedRequest::new(URL))
            .await;
        assert!(matches!(err, Err(HttpError::RateLimited { .. })));
        let wait = c.rate().paused_until.unwrap() - Utc::now();
        assert!(wait > chrono::Duration::seconds(55) && wait <= chrono::Duration::seconds(60));
    }

    #[test]
    fn fallback_pause_doubles_up_to_fifteen_minutes() {
        let mins: Vec<i64> = (0..6).map(|s| fallback_pause(s).num_seconds()).collect();
        assert_eq!(mins, vec![60, 120, 240, 480, 900, 900]);
    }

    #[tokio::test]
    async fn retry_after_on_a_success_keeps_the_body_then_pauses() {
        let fake = FakeTransport::new();
        fake.on(
            Method::Get,
            URL,
            with(json(200, r#"{"n":2}"#), "Retry-After", "30"),
        );
        let c = client(fake.clone());
        let got: Cached<serde_json::Value> = c.get_json(CachedRequest::new(URL)).await.unwrap();
        assert_eq!(got.value, serde_json::json!({"n": 2}));
        assert!(c.rate().paused_until.unwrap() > Utc::now() + chrono::Duration::seconds(25));
        let again = c
            .get_json::<serde_json::Value>(CachedRequest::new(URL))
            .await;
        assert!(matches!(again, Err(HttpError::RateLimited { .. })));
        assert_eq!(fake.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_reply_with_data_that_mentions_rate_limits_is_not_a_throttle() {
        let fake = FakeTransport::new();
        let text = "rate limit ".repeat(10);
        let body = format!(r#"{{"data":{{"body":"{text}"}}}}"#);
        fake.on(Method::Post, URL, json(200, &body));
        let c = client(fake);
        assert!(c.send(Method::Post, URL, None).await.is_ok());
        assert!(c.rate().paused_until.is_none());
    }

    #[tokio::test]
    async fn unauthorized_is_auth_error() {
        let fake = FakeTransport::new();
        fake.on(
            Method::Get,
            URL,
            json(401, r#"{"message":"Bad credentials"}"#),
        );
        let c = client(fake);
        let err = c
            .get_json::<serde_json::Value>(CachedRequest::new(URL))
            .await;
        assert!(matches!(err, Err(HttpError::Auth)));
    }

    #[tokio::test]
    async fn basic_and_header_auth() {
        let fake = FakeTransport::new();
        fake.on(Method::Post, URL, json(204, ""));
        let basic = CachedClient::new(
            fake.clone(),
            Arc::new(MemoryCache::new()),
            Auth::Basic {
                user: String::new(),
                password: "pat".into(),
            },
            "ado",
        );
        let v: serde_json::Value = basic
            .send_json(Method::Post, URL, Some(&serde_json::json!({"a": 1})))
            .await
            .unwrap();
        assert_eq!(v, serde_json::Value::Null);
        let req = &fake.requests()[0];
        assert_eq!(req.header("authorization"), Some("Basic OnBhdA=="));
        assert_eq!(req.header("content-type"), Some("application/json"));

        let gl = CachedClient::new(
            fake.clone(),
            Arc::new(MemoryCache::new()),
            Auth::Header {
                name: "PRIVATE-TOKEN".into(),
                value: "glpat".into(),
            },
            "gl",
        );
        gl.send(Method::Post, URL, None).await.unwrap();
        assert_eq!(fake.requests()[1].header("private-token"), Some("glpat"));
        assert!(!format!("{:?}", Auth::Bearer("secret".into())).contains("secret"));
    }

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn gitlab_rate_headers_parse() {
        let r = HttpResponse {
            status: 200,
            headers: vec![
                ("RateLimit-Remaining".into(), "5".into()),
                ("RateLimit-Limit".into(), "600".into()),
            ],
            body: Vec::new(),
        };
        let s = parse_rate(&r).unwrap();
        assert_eq!((s.remaining, s.limit), (Some(5), Some(600)));
    }

    fn raw(status: u16, body: &[u8]) -> HttpResponse {
        HttpResponse {
            status,
            headers: Vec::new(),
            body: body.to_vec(),
        }
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    #[tokio::test]
    async fn images_send_the_token_only_to_the_providers_host() {
        let fake = FakeTransport::new();
        let start = "https://git.example.com/user-attachments/assets/a1";
        let cdn = "https://cdn.example.net/a1.png?sig=x";
        fake.on(Method::Get, start, with(raw(302, b""), "Location", cdn))
            .on(Method::Get, cdn, raw(200, PNG));
        let c = client(fake.clone());
        let hosts = ImageHosts::roots(&["https://git.example.com"]).anonymous(".cdn.example.net");
        let img = c.get_image(start, &hosts).await.unwrap();
        assert_eq!((img.content_type, img.bytes.as_slice()), ("image/png", PNG));
        let reqs = fake.requests();
        assert_eq!(reqs[0].header("authorization"), Some("Bearer t0k"));
        assert_eq!(
            reqs[1].header("authorization"),
            None,
            "the CDN hop is unsigned"
        );
        c.get_image(start, &hosts).await.unwrap();
        assert_eq!(
            fake.requests().len(),
            2,
            "the second read comes from the cache"
        );
    }

    #[tokio::test]
    async fn images_on_other_hosts_are_refused_without_a_request() {
        let fake = FakeTransport::new();
        let c = client(fake.clone());
        let hosts = ImageHosts::roots(&["https://git.example.com"]).anonymous(".cdn.example.net");
        for url in [
            "https://evil.example.org/a.png",
            "https://git.example.com.evil.example.org/a.png",
            "https://git.example.com:8443/a.png",
            "file:///C:/secret.png",
        ] {
            assert!(c.get_image(url, &hosts).await.is_err(), "{url}");
        }
        assert!(fake.requests().is_empty());
        let open = "https://img.cdn.example.net/a.png";
        fake.on(Method::Get, open, raw(200, PNG));
        c.get_image(open, &hosts).await.unwrap();
        assert_eq!(fake.requests()[0].header("authorization"), None);
    }

    #[tokio::test]
    async fn the_token_never_goes_over_plain_http() {
        let fake = FakeTransport::new();
        let plain = "http://git.example.com/user-attachments/assets/a1";
        let start = "https://git.example.com/user-attachments/assets/a2";
        let down = "http://git.example.com/user-attachments/assets/a3";
        fake.on(Method::Get, plain, raw(200, PNG))
            .on(Method::Get, start, with(raw(302, b""), "Location", down))
            .on(Method::Get, down, raw(200, PNG));
        let c = client(fake.clone());
        let hosts = ImageHosts::roots(&["https://git.example.com"]);
        c.get_image(plain, &hosts).await.unwrap();
        c.get_image(start, &hosts).await.unwrap();
        let reqs = fake.requests();
        let auth: Vec<_> = reqs.iter().map(|r| r.header("authorization")).collect();
        assert_eq!(auth, [None, Some("Bearer t0k"), None]);
    }

    #[tokio::test]
    async fn a_signed_redirect_to_public_storage_is_followed_without_the_token() {
        let fake = FakeTransport::new();
        let start = "https://gitlab.example.com/api/v4/projects/7/uploads/abc123/a.png";
        let signed = "https://storage.example-cloud.com/bucket/a.png?X-Goog-Signature=s1g";
        fake.on(Method::Get, start, with(raw(302, b""), "Location", signed))
            .on(Method::Get, signed, raw(200, PNG))
            .dns("storage.example-cloud.com", "34.120.0.10");
        let c = client(fake.clone());
        let hosts = ImageHosts::roots(&["https://gitlab.example.com"]).routes(ImageRoutes::GitLab);
        let img = c.get_image(start, &hosts).await.unwrap();
        assert_eq!(img.bytes, PNG);
        let auth: Vec<_> = fake
            .requests()
            .iter()
            .map(|r| r.header("authorization").map(str::to_owned))
            .collect();
        assert_eq!(auth, [Some("Bearer t0k".to_owned()), None]);
        let pinned = fake.pins();
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[0].0, signed);
        assert_eq!(pinned[0].1, "34.120.0.10:443".parse().unwrap());
    }

    #[tokio::test]
    async fn off_host_redirects_to_plain_http_or_private_addresses_are_refused() {
        for loc in [
            "http://storage.example-cloud.com/a.png",
            "https://127.0.0.1/a.png",
            "https://10.1.2.3/a.png",
            "https://169.254.169.254/latest/meta-data/",
            "https://100.64.0.1/a.png",
            "https://[::1]/a.png",
            "https://[::ffff:10.0.0.1]/a.png",
            "https://[fd00::1]/a.png",
            "https://localhost/a.png",
            "https://inner.example.net/a.png",
            "https://rebind.example.net/a.png",
            "https://nowhere.example.net/a.png",
        ] {
            let fake = FakeTransport::new();
            let start = "https://git.example.com/user-attachments/assets/a1";
            fake.on(Method::Get, start, with(raw(302, b""), "Location", loc))
                .on(Method::Get, loc, raw(200, PNG))
                .dns("storage.example-cloud.com", "34.120.0.10")
                .dns("inner.example.net", "10.0.0.5")
                .dns("rebind.example.net", "34.120.0.11")
                .dns("rebind.example.net", "10.0.0.5");
            let c = client(fake.clone());
            let hosts = ImageHosts::roots(&["https://git.example.com"]);
            assert!(c.get_image(start, &hosts).await.is_err(), "{loc}");
            assert_eq!(fake.requests().len(), 1, "{loc} was not followed");
        }
    }

    #[tokio::test]
    async fn behind_a_proxy_an_off_host_hop_goes_through_it_without_the_token() {
        let fake = FakeTransport::new();
        let start = "https://gitlab.example.com/api/v4/projects/7/uploads/abc123/a.png";
        let signed = "https://storage.example-cloud.com/bucket/a.png?X-Goog-Signature=s1g";
        // No fake DNS: the proxy resolves the name, so a local lookup would fail the test.
        fake.on(Method::Get, start, with(raw(302, b""), "Location", signed))
            .on(Method::Get, signed, raw(200, PNG))
            .behind_proxy();
        let c = client(fake.clone());
        let hosts = ImageHosts::roots(&["https://gitlab.example.com"]).routes(ImageRoutes::GitLab);
        assert_eq!(c.get_image(start, &hosts).await.unwrap().bytes, PNG);
        assert_eq!(fake.proxied(), [signed]);
        assert!(fake.pins().is_empty());
        assert_eq!(fake.requests()[1].header("authorization"), None);
    }

    #[tokio::test]
    async fn behind_a_proxy_literal_private_addresses_and_localhost_are_still_refused() {
        for loc in [
            "http://storage.example-cloud.com/a.png",
            "https://10.1.2.3/a.png",
            "https://127.0.0.1/a.png",
            "https://[::1]/a.png",
            "https://169.254.169.254/latest/meta-data/",
            "https://localhost/a.png",
            "https://x.localhost/a.png",
        ] {
            let fake = FakeTransport::new();
            let start = "https://git.example.com/user-attachments/assets/a1";
            fake.on(Method::Get, start, with(raw(302, b""), "Location", loc))
                .on(Method::Get, loc, raw(200, PNG))
                .behind_proxy();
            let c = client(fake.clone());
            let hosts = ImageHosts::roots(&["https://git.example.com"]);
            assert!(c.get_image(start, &hosts).await.is_err(), "{loc}");
            assert!(fake.proxied().is_empty(), "{loc} was not followed");
        }
    }

    #[test]
    fn network_proxy_overrides_the_environment() {
        let env = || Matcher::builder().https("http://env-proxy:3128").build();
        let dst: http::Uri = "https://storage.example-cloud.com/a.png".parse().unwrap();
        let via = |m: Matcher| m.intercept(&dst).map(|i| i.uri().to_string());
        assert_eq!(
            via(proxy_matcher(Some("http://corp-proxy:8080"), env)).as_deref(),
            Some("http://corp-proxy:8080/")
        );
        assert_eq!(
            via(proxy_matcher(None, env)).as_deref(),
            Some("http://env-proxy:3128/")
        );
        assert_eq!(
            via(proxy_matcher(None, || Matcher::builder().build())),
            None
        );
    }

    #[test]
    fn a_bad_network_proxy_is_a_setup_error() {
        let opts = TransportOptions {
            proxy: Some("not a url".into()),
            ..TransportOptions::default()
        };
        assert!(matches!(
            ReqwestTransport::new(&opts),
            Err(HttpError::Setup(_))
        ));
    }

    #[test]
    fn public_addresses_are_told_from_reserved_ones() {
        let public = |s: &str| is_public(s.parse().unwrap());
        for ip in ["34.120.0.10", "140.82.112.3", "2606:4700::1"] {
            assert!(public(ip), "{ip}");
        }
        for ip in [
            "0.0.0.0",
            "172.16.0.1",
            "192.168.1.1",
            "100.127.255.255",
            "224.0.0.1",
            "fe80::1",
            "::",
            "::10.0.0.1",
            "64:ff9b::7f00:1",
            "2002:a00:1::",
        ] {
            assert!(!public(ip), "{ip}");
        }
    }

    #[test]
    fn only_upload_and_attachment_routes_are_fetched() {
        let gh = ImageHosts::roots(&["https://github.com"]).routes(ImageRoutes::GitHub);
        let gl = ImageHosts::roots(&["https://gitlab.example.com/gl"]).routes(ImageRoutes::GitLab);
        let ado = ImageHosts::roots(&["https://ado.example.com/tfs/Coll"]).routes(ImageRoutes::Ado);
        let ok = |h: &ImageHosts, u: &str| h.allows(&url::Url::parse(u).unwrap());
        for (h, u, want) in [
            (&gh, "https://github.com/user-attachments/assets/0f1e", true),
            (
                &gh,
                "https://github.com/user-attachments/files/12/a.png",
                true,
            ),
            (&gh, "https://github.com/me/app/assets/1/0f1e", true),
            (&gh, "https://github.com/me/secret/raw/main/x.svg", false),
            (&gh, "https://github.com/u/a.png", false),
            (
                &gl,
                "https://gitlab.example.com/gl/doors/web/uploads/ab12/a.png",
                true,
            ),
            (
                &gl,
                "https://gitlab.example.com/gl/-/project/4/uploads/ab12/a.png",
                true,
            ),
            (
                &gl,
                "https://gitlab.example.com/gl/api/v4/projects/4/uploads/ab12/a.png",
                true,
            ),
            (
                &gl,
                "https://gitlab.example.com/gl/api/v4/projects/secret%2Fapp/repository/files/x.svg/raw",
                false,
            ),
            (
                &gl,
                "https://gitlab.example.com/gl/a/b/-/raw/main/uploads/ab12/x.svg",
                false,
            ),
            (
                &gl,
                "https://gitlab.example.com/gl/api/v4/projects/4/repository/uploads/ab/x",
                false,
            ),
            (
                &ado,
                "https://ado.example.com/tfs/Coll/_apis/wit/attachments/9f",
                true,
            ),
            (
                &ado,
                "https://ado.example.com/tfs/Coll/P/_apis/wit/attachments/9f/a.png",
                true,
            ),
            (
                &ado,
                "https://ado.example.com/tfs/Coll/_apis/git/repositories/r/items",
                false,
            ),
        ] {
            assert_eq!(ok(h, u), want, "{u}");
        }
    }

    #[tokio::test]
    async fn a_sign_in_page_is_not_an_image_and_is_not_cached() {
        let fake = FakeTransport::new();
        let url = "https://git.example.com/_apis/wit/attachments/1";
        fake.on(
            Method::Get,
            url,
            raw(203, b"<!DOCTYPE html><html>Sign in</html>"),
        )
        .on(Method::Get, url, raw(200, PNG));
        let c = client(fake.clone());
        let hosts = ImageHosts::roots(&["https://git.example.com/tfs/Coll"]);
        assert!(c.get_image(url, &hosts).await.is_err());
        assert!(
            c.get_image(url, &hosts).await.is_ok(),
            "the failure was not cached"
        );
    }

    #[tokio::test]
    async fn oversized_images_are_refused() {
        let fake = FakeTransport::new();
        let url = "https://git.example.com/big.png";
        let mut big = PNG.to_vec();
        big.resize(MAX_IMAGE_BYTES + 1, 0);
        fake.on(Method::Get, url, raw(200, &big));
        let c = client(fake);
        let hosts = ImageHosts::roots(&["https://git.example.com"]);
        assert!(c.get_image(url, &hosts).await.is_err());
    }

    #[test]
    fn sniffs_image_types() {
        let t = |b: &[u8]| FetchedImage::sniffed(b.to_vec()).map(|i| i.content_type);
        assert_eq!(t(b"GIF89a.."), Some("image/gif"));
        assert_eq!(t(b"\xFF\xD8\xFF\xE0"), Some("image/jpeg"));
        assert_eq!(t(b"<?xml version=\"1.0\"?><svg/>"), Some("image/svg+xml"));
        assert_eq!(t(b"<html>"), None);
    }
}
