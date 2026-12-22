//! PagerDuty REST API v2: incidents in, acknowledge and resolve out.
//!
//! No maintained Rust client exists (praiya and pagerduty-client are years old and pin hyper
//! 0.14), so this calls the REST API through the crate's own transport, which keeps
//! `network.proxy` and the test fakes.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pabrica_core::{Incident, IncidentService, IncidentStatus, IncidentUrgency};
use serde::Deserialize;

use crate::http::{
    HttpError, HttpRequest, HttpResponse, HttpTransport, Method, ReqwestTransport, TransportOptions,
};

#[cfg(test)]
mod tests;

/// Pages of 100 read per poll at most, so a noisy account cannot stall the poller.
const MAX_PAGES: u32 = 5;

/// Which open incidents to fetch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IncidentQuery {
    pub services: Vec<String>,
    pub teams: Vec<String>,
    /// PagerDuty user ids the incidents must be assigned to.
    pub users: Vec<String>,
}

/// The token's user, for "assigned to me" and the `From` header.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PdUser {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub email: String,
}

/// One stretch of time a user is on call, from `/oncalls`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnCallShift {
    /// The schedule's id, else the escalation policy's for a direct (unscheduled) on-call.
    pub schedule_id: String,
    /// The schedule's name, else the escalation policy's.
    pub name: String,
    pub escalation_level: u32,
    pub start: DateTime<Utc>,
    pub end: Option<DateTime<Utc>>,
    /// The schedule's (or policy's) PagerDuty page.
    pub url: String,
}

/// Who a token belongs to: a user, or the whole account for an account-level key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenOwner {
    User(PdUser),
    Account,
}

#[derive(Debug, thiserror::Error)]
pub enum PdError {
    #[error("PagerDuty refused the token")]
    Auth,
    #[error("PagerDuty asked us to slow down")]
    RateLimited,
    #[error("PagerDuty answered {status}: {message}")]
    Status { status: u16, message: String },
    #[error("{0}")]
    Other(String),
}

impl From<HttpError> for PdError {
    fn from(e: HttpError) -> Self {
        match e {
            HttpError::Auth => PdError::Auth,
            HttpError::RateLimited { .. } => PdError::RateLimited,
            HttpError::Status { status, body } => PdError::Status {
                status,
                message: body,
            },
            other => PdError::Other(other.to_string()),
        }
    }
}

/// What the engine needs from PagerDuty. Tests use a fake.
#[async_trait]
pub trait IncidentSource: Send + Sync {
    /// Triggered and acknowledged incidents matching `q`, newest first.
    async fn open_incidents(&self, q: &IncidentQuery) -> Result<Vec<Incident>, PdError>;
    async fn incident(&self, id: &str) -> Result<Incident, PdError>;
    /// Acknowledges or resolves. `from` is the email PagerDuty records as having done it.
    async fn set_status(
        &self,
        id: &str,
        status: IncidentStatus,
        from: Option<&str>,
    ) -> Result<Incident, PdError>;
    async fn owner(&self) -> Result<TokenOwner, PdError>;
    /// `user`'s on-call shifts that overlap `since..until`. Fakes default to none.
    async fn on_calls(
        &self,
        _user: &str,
        _since: DateTime<Utc>,
        _until: DateTime<Utc>,
    ) -> Result<Vec<OnCallShift>, PdError> {
        Ok(Vec::new())
    }
    /// The user with exactly this email, for an account key. Fakes default to none.
    async fn user_by_email(&self, _email: &str) -> Result<Option<PdUser>, PdError> {
        Ok(None)
    }
}

/// `https`, or `http` to a loopback host.
pub fn secure_url(url: &str) -> bool {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") {
        return true;
    }
    let Some(rest) = lower.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => authority.split(':').next().unwrap_or(""),
    };
    !authority.contains('@') && matches!(host, "localhost" | "127.0.0.1" | "::1")
}

pub struct PagerDutyClient {
    http: Arc<dyn HttpTransport>,
    base: String,
    token: String,
}

impl PagerDutyClient {
    /// A client over reqwest. `proxy` is `network.proxy`. The token travels in a header, so the
    /// URL must be `https`, except on this machine for a test server (security review S14).
    pub fn connect(api_url: &str, token: &str, proxy: Option<String>) -> Result<Self, PdError> {
        if !secure_url(api_url) {
            return Err(PdError::Other(format!(
                "pagerduty.api_url must start with https:// (or be http://localhost): {api_url}"
            )));
        }
        let http = ReqwestTransport::new(&TransportOptions {
            proxy,
            ..Default::default()
        })?;
        Ok(Self::with_transport(Arc::new(http), api_url, token))
    }

    pub fn with_transport(http: Arc<dyn HttpTransport>, api_url: &str, token: &str) -> Self {
        Self {
            http,
            base: api_url.trim().trim_end_matches('/').to_owned(),
            token: token.trim().to_owned(),
        }
    }

    fn request(&self, method: Method, url: String, body: Option<Vec<u8>>) -> HttpRequest {
        let mut headers = vec![
            (
                "Authorization".into(),
                format!("Token token={}", self.token),
            ),
            ("Accept".into(), "application/json".into()),
        ];
        if body.is_some() {
            headers.push(("Content-Type".into(), "application/json".into()));
        }
        HttpRequest {
            method,
            url,
            headers,
            body,
        }
    }

    async fn call<T: serde::de::DeserializeOwned>(&self, req: HttpRequest) -> Result<T, PdError> {
        let resp = self.http.send(req).await?;
        check(&resp)?;
        serde_json::from_slice(&resp.body).map_err(|e| PdError::Other(format!("bad answer: {e}")))
    }

    fn list_url(&self, q: &IncidentQuery, offset: u32) -> Result<String, PdError> {
        let mut url = url::Url::parse(&format!("{}/incidents", self.base))
            .map_err(|e| PdError::Other(format!("bad PagerDuty address: {e}")))?;
        {
            let mut p = url.query_pairs_mut();
            p.append_pair("statuses[]", "triggered");
            p.append_pair("statuses[]", "acknowledged");
            for s in &q.services {
                p.append_pair("service_ids[]", s);
            }
            for t in &q.teams {
                p.append_pair("team_ids[]", t);
            }
            for u in &q.users {
                p.append_pair("user_ids[]", u);
            }
            p.append_pair("sort_by", "created_at:desc");
            p.append_pair("limit", "100");
            p.append_pair("offset", &offset.to_string());
        }
        Ok(url.into())
    }
}

/// Maps PagerDuty's error statuses; its body carries `{"error":{"message":...}}`.
fn check(resp: &HttpResponse) -> Result<(), PdError> {
    if resp.is_success() {
        return Ok(());
    }
    match resp.status {
        401 => Err(PdError::Auth),
        429 => Err(PdError::RateLimited),
        status => {
            #[derive(Deserialize)]
            struct Body {
                error: ErrorBody,
            }
            #[derive(Deserialize)]
            struct ErrorBody {
                #[serde(default)]
                message: String,
                #[serde(default)]
                errors: Vec<String>,
            }
            let message = serde_json::from_slice::<Body>(&resp.body)
                .map(|b| {
                    let mut m = b.error.message;
                    if !b.error.errors.is_empty() {
                        m = format!("{m}: {}", b.error.errors.join("; "));
                    }
                    m
                })
                .unwrap_or_else(|_| {
                    String::from_utf8_lossy(&resp.body)
                        .chars()
                        .take(200)
                        .collect()
                });
            Err(PdError::Status { status, message })
        }
    }
}

#[derive(Deserialize)]
struct PdIncident {
    id: String,
    #[serde(default)]
    incident_number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    summary: String,
    status: String,
    #[serde(default)]
    urgency: String,
    #[serde(default)]
    html_url: String,
    created_at: DateTime<Utc>,
    #[serde(default)]
    service: Option<PdRef>,
    #[serde(default)]
    assignments: Vec<PdAssignment>,
}

#[derive(Deserialize)]
struct PdRef {
    id: String,
    #[serde(default)]
    summary: String,
}

#[derive(Deserialize)]
struct PdAssignment {
    assignee: PdRef,
}

impl PdIncident {
    fn into_incident(self) -> Incident {
        let status = match self.status.as_str() {
            "acknowledged" => IncidentStatus::Acknowledged,
            "resolved" => IncidentStatus::Resolved,
            _ => IncidentStatus::Triggered,
        };
        let urgency = match self.urgency.as_str() {
            "low" => IncidentUrgency::Low,
            _ => IncidentUrgency::High,
        };
        let service = self
            .service
            .map(|s| IncidentService {
                id: s.id,
                name: s.summary,
            })
            .unwrap_or_default();
        Incident {
            id: self.id,
            number: self.incident_number,
            title: if self.title.is_empty() {
                self.summary
            } else {
                self.title
            },
            status,
            urgency,
            service,
            url: self.html_url,
            created_at: self.created_at,
            assignees: self
                .assignments
                .into_iter()
                .map(|a| a.assignee.summary)
                .collect(),
        }
    }
}

#[derive(Deserialize)]
struct PdOnCall {
    escalation_policy: PdLink,
    #[serde(default)]
    escalation_level: u32,
    #[serde(default)]
    schedule: Option<PdLink>,
    #[serde(default)]
    start: Option<DateTime<Utc>>,
    #[serde(default)]
    end: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct PdLink {
    id: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    html_url: String,
}

impl PdOnCall {
    /// `None` for an always-on direct assignment: it has no start to warn about.
    fn into_shift(self) -> Option<OnCallShift> {
        let start = self.start?;
        let link = self.schedule.unwrap_or(self.escalation_policy);
        Some(OnCallShift {
            schedule_id: link.id,
            name: link.summary,
            escalation_level: self.escalation_level,
            start,
            end: self.end,
            url: link.html_url,
        })
    }
}

#[derive(Deserialize)]
struct OneIncident {
    incident: PdIncident,
}

#[derive(Deserialize)]
struct IncidentPage {
    incidents: Vec<PdIncident>,
    #[serde(default)]
    more: bool,
}

#[async_trait]
impl IncidentSource for PagerDutyClient {
    async fn open_incidents(&self, q: &IncidentQuery) -> Result<Vec<Incident>, PdError> {
        let mut out = Vec::new();
        for page in 0..MAX_PAGES {
            let url = self.list_url(q, page * 100)?;
            let p: IncidentPage = self.call(self.request(Method::Get, url, None)).await?;
            out.extend(p.incidents.into_iter().map(PdIncident::into_incident));
            if !p.more {
                break;
            }
        }
        Ok(out)
    }

    async fn incident(&self, id: &str) -> Result<Incident, PdError> {
        let url = format!("{}/incidents/{}", self.base, path_part(id));
        let one: OneIncident = self.call(self.request(Method::Get, url, None)).await?;
        Ok(one.incident.into_incident())
    }

    async fn set_status(
        &self,
        id: &str,
        status: IncidentStatus,
        from: Option<&str>,
    ) -> Result<Incident, PdError> {
        if status == IncidentStatus::Triggered {
            return Err(PdError::Other(
                "an incident can only be acknowledged or resolved".into(),
            ));
        }
        let url = format!("{}/incidents/{}", self.base, path_part(id));
        let body = serde_json::json!({
            "incident": { "type": "incident_reference", "status": status.as_str() }
        });
        let mut req = self.request(Method::Put, url, Some(body.to_string().into_bytes()));
        if let Some(from) = from.filter(|f| !f.trim().is_empty()) {
            req.headers.push(("From".into(), from.trim().to_owned()));
        }
        let one: OneIncident = self.call(req).await?;
        Ok(one.incident.into_incident())
    }

    async fn owner(&self) -> Result<TokenOwner, PdError> {
        #[derive(Deserialize)]
        struct Me {
            user: PdUser,
        }
        let url = format!("{}/users/me", self.base);
        match self.call::<Me>(self.request(Method::Get, url, None)).await {
            Ok(me) => Ok(TokenOwner::User(me.user)),
            // An account-level key has no user; check it still works.
            Err(PdError::Status { status: 400, .. }) => {
                let url = format!("{}/abilities", self.base);
                self.call::<serde_json::Value>(self.request(Method::Get, url, None))
                    .await
                    .map(|_| TokenOwner::Account)
            }
            Err(e) => Err(e),
        }
    }

    async fn on_calls(
        &self,
        user: &str,
        since: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> Result<Vec<OnCallShift>, PdError> {
        #[derive(Deserialize)]
        struct Page {
            oncalls: Vec<PdOnCall>,
            #[serde(default)]
            more: bool,
        }
        let mut out = Vec::new();
        for page in 0..MAX_PAGES {
            let mut url = url::Url::parse(&format!("{}/oncalls", self.base))
                .map_err(|e| PdError::Other(format!("bad PagerDuty address: {e}")))?;
            url.query_pairs_mut()
                .append_pair("user_ids[]", user)
                .append_pair("since", &since.to_rfc3339())
                .append_pair("until", &until.to_rfc3339())
                .append_pair("limit", "100")
                .append_pair("offset", &(page * 100).to_string());
            let p: Page = self
                .call(self.request(Method::Get, url.into(), None))
                .await?;
            out.extend(p.oncalls.into_iter().filter_map(PdOnCall::into_shift));
            if !p.more {
                break;
            }
        }
        Ok(out)
    }

    async fn user_by_email(&self, email: &str) -> Result<Option<PdUser>, PdError> {
        #[derive(Deserialize)]
        struct Users {
            users: Vec<PdUser>,
        }
        let mut url = url::Url::parse(&format!("{}/users", self.base))
            .map_err(|e| PdError::Other(format!("bad PagerDuty address: {e}")))?;
        url.query_pairs_mut().append_pair("query", email.trim());
        let found: Users = self
            .call(self.request(Method::Get, url.into(), None))
            .await?;
        // `query` matches names and emails by prefix, so keep only the exact email.
        Ok(found
            .users
            .into_iter()
            .find(|u| u.email.eq_ignore_ascii_case(email.trim())))
    }
}

/// An id as one URL path segment; PagerDuty ids are letters and digits, but a typo must not
/// reach another endpoint.
fn path_part(id: &str) -> String {
    id.chars().filter(char::is_ascii_alphanumeric).collect()
}
