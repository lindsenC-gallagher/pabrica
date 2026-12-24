//! PagerDuty incidents: a poll the engine tick starts, a notification for each new incident,
//! and the `incident.*` / `pagerduty.test` commands. Incidents never become board rows.
//!
//! Acknowledge and resolve go to PagerDuty only from an explicit click in the window
//! (`incident.set_status` is window-only); nothing here does it by itself.

use std::collections::BTreeMap;
use std::sync::Arc;

use pabrica_config::{Config, PagerDutyConfig, SecretStore, pagerduty_secret};
use pabrica_core::*;
use pabrica_integrations::pagerduty::{IncidentQuery, IncidentSource, PdError, TokenOwner};

use crate::Connector;
use crate::persist::Change;
use crate::state::{State, open_action};

/// The kv entry holding [`Incidents`], so a restart does not notify about known ones again.
pub(crate) const KV: &str = "pagerduty.incidents";

/// Every open incident pabrica follows, by PagerDuty id.
pub type Incidents = BTreeMap<String, Incident>;

type ReplyTx = flume::Sender<Result<Reply, EngineError>>;

/// One poll's outcome, for the engine loop.
pub type Polled = Result<Vec<Incident>, String>;

/// What PagerDuty calls need from the engine's deps.
#[derive(Clone)]
pub struct PdDeps {
    pub config: Arc<Config>,
    pub secrets: Option<Arc<dyn SecretStore>>,
    pub connector: Arc<dyn Connector>,
}

/// True for the commands [`command`] answers.
pub fn handles(c: &Command) -> bool {
    matches!(
        c,
        Command::IncidentList | Command::IncidentSetStatus { .. } | Command::PagerdutyTest { .. }
    )
}

/// What the engine does after an acknowledge or resolve.
pub enum After {
    /// Takes in the incident as PagerDuty has it now, then replies.
    Changed(Box<Incident>, ReplyTx),
    /// It may have gone through: ask PagerDuty.
    Unsure,
}

/// Answers an incident command. Calls to PagerDuty run on their own task.
pub fn command(
    incidents: &Incidents,
    c: Command,
    deps: PdDeps,
    after: impl FnOnce(After) + Send + 'static,
    reply: ReplyTx,
) {
    match c {
        Command::IncidentList => {
            let _ = reply.send(Ok(Reply::Incidents(list(incidents))));
        }
        Command::IncidentSetStatus { id, status } => {
            tokio::spawn(async move {
                let src = match connect(&deps, None) {
                    Ok(src) => src,
                    Err(e) => {
                        let _ = reply.send(Err(e));
                        return;
                    }
                };
                match set_status(&*src, &deps.config.pagerduty, &id, status).await {
                    Ok(incident) => after(After::Changed(Box::new(incident), reply)),
                    Err((e, unsure)) => {
                        if unsure {
                            after(After::Unsure);
                        }
                        let _ = reply.send(Err(e));
                    }
                }
            });
        }
        Command::PagerdutyTest { token } => {
            tokio::spawn(async move {
                let r = match connect(&deps, token) {
                    Ok(src) => test(&*src).await,
                    Err(e) => Err(e),
                };
                let _ = reply.send(r);
            });
        }
        other => {
            let _ = reply.send(Err(EngineError::unsupported(other.method())));
        }
    }
}

/// Newest first, the ones still open on top.
pub fn list(incidents: &Incidents) -> Vec<Incident> {
    let mut v: Vec<Incident> = incidents.values().cloned().collect();
    v.sort_by(|a, b| {
        let resolved = |i: &Incident| i.status == IncidentStatus::Resolved;
        resolved(a)
            .cmp(&resolved(b))
            .then(b.created_at.cmp(&a.created_at))
    });
    v
}

/// A client from `token`, else the saved one.
fn connect(deps: &PdDeps, token: Option<String>) -> Result<Arc<dyn IncidentSource>, EngineError> {
    let token = match token.filter(|t| !t.trim().is_empty()) {
        Some(t) => t,
        None => saved_token(deps.secrets.as_deref())?.ok_or_else(|| {
            EngineError::new(ErrorCode::InvalidParams, "no PagerDuty token saved")
        })?,
    };
    let cfg = &deps.config;
    deps.connector
        .pagerduty(&cfg.pagerduty.api_url, &token, cfg.network.proxy.as_deref())
        .map_err(remote)
}

fn saved_token(secrets: Option<&dyn SecretStore>) -> Result<Option<String>, EngineError> {
    let Some(s) = secrets else { return Ok(None) };
    s.get(&pagerduty_secret()).map_err(|e| {
        EngineError::new(
            ErrorCode::Internal,
            format!("could not read the PagerDuty token: {e}"),
        )
    })
}

fn remote(e: PdError) -> EngineError {
    EngineError::new(ErrorCode::Remote, e.to_string())
}

/// The incident as PagerDuty has it now, or the error and whether it may have gone through.
pub(crate) async fn set_status(
    src: &dyn IncidentSource,
    cfg: &PagerDutyConfig,
    id: &str,
    status: IncidentStatus,
) -> Result<Incident, (EngineError, bool)> {
    if status == IncidentStatus::Triggered {
        let e = EngineError::new(
            ErrorCode::InvalidParams,
            "status must be acknowledged or resolved",
        );
        return Err((e, false));
    }
    // A user token speaks for its user; an account key needs `from_email`.
    let from = match &cfg.from_email {
        Some(f) if !f.trim().is_empty() => Some(f.clone()),
        _ => match src.owner().await {
            Ok(TokenOwner::User(u)) => Some(u.email),
            _ => None,
        },
    };
    src.set_status(id, status, from.as_deref())
        .await
        .map_err(|e| match e {
            // No answer, or one from something in between.
            PdError::Other(_) | PdError::Status { status: 500.., .. } => {
                let text = format!(
                    "PagerDuty gave no clear answer, so it may still have done this. Check it there before you try again. ({e})"
                );
                (EngineError::new(ErrorCode::Remote, text), true)
            }
            e => (remote(e), false),
        })
}

pub(crate) async fn test(src: &dyn IncidentSource) -> Result<Reply, EngineError> {
    let id = ProviderId("pagerduty".into());
    match src.owner().await.map_err(remote)? {
        TokenOwner::User(u) => Ok(Reply::Identity(Identity {
            provider: id,
            login: u.email,
            display_name: Some(u.name),
        })),
        TokenOwner::Account => Ok(Reply::Identity(Identity {
            provider: id,
            login: "account".into(),
            display_name: Some("Account-level API key".into()),
        })),
    }
}

/// One poll: the open incidents `cfg` asks for. `me` caches the token's user id.
pub(crate) async fn poll_once(
    src: &dyn IncidentSource,
    cfg: &PagerDutyConfig,
    me: &mut Option<String>,
) -> Result<Vec<Incident>, PdError> {
    let mut q = IncidentQuery {
        services: cfg.services.clone(),
        teams: cfg.teams.clone(),
        users: Vec::new(),
    };
    if cfg.assigned_to_me {
        if me.is_none() {
            match src.owner().await? {
                TokenOwner::User(u) => *me = Some(u.id),
                TokenOwner::Account => {
                    return Err(PdError::Other(
                        "\"Assigned to me\" needs a user token, not an account key".into(),
                    ));
                }
            }
        }
        q.users.extend(me.iter().cloned());
    }
    src.open_incidents(&q).await
}

/// The client and token user id, kept while the token, address and proxy stay the same.
#[derive(Default)]
struct Session {
    client: Option<(String, Arc<dyn IncidentSource>)>,
    me: Option<String>,
    /// Whose on-call shifts to watch, with the `from_email` it was found by.
    watched: Option<(String, String)>,
}

impl Session {
    /// The cached client, rebuilt (and the cached users dropped) when the token, address or
    /// proxy change.
    fn client(&mut self, deps: &PdDeps) -> Result<Arc<dyn IncidentSource>, String> {
        let token = saved_token(deps.secrets.as_deref())
            .ok()
            .flatten()
            .ok_or_else(|| "no PagerDuty token saved".to_owned())?;
        let pd = &deps.config.pagerduty;
        let key = format!("{}\n{token}\n{:?}", pd.api_url, deps.config.network.proxy);
        if self.client.as_ref().is_none_or(|(k, _)| *k != key) {
            self.me = None;
            self.watched = None;
            self.client = connect(deps, Some(token)).ok().map(|c| (key, c));
        }
        self.client
            .as_ref()
            .map(|(_, c)| c.clone())
            .ok_or_else(|| "could not set up the PagerDuty client".to_owned())
    }
}

/// Polls PagerDuty while `pagerduty.enabled` is on. The engine tick calls [`Poller::tick`], so
/// the interval runs on the engine clock and a demo time jump brings the next poll forward.
#[derive(Default)]
pub struct Poller {
    /// When the next poll is due; `None` polls at the next tick.
    next: Option<Timestamp>,
    /// Held while a poll runs, so polls never overlap.
    session: Arc<tokio::sync::Mutex<Session>>,
    /// When the next on-call shift read is due.
    next_shifts: Option<Timestamp>,
    /// A poll runs, and whether an incident was changed since it started.
    running: bool,
    outdated: bool,
    /// Its own session, so a shift read never delays an incident poll.
    shift_session: Arc<tokio::sync::Mutex<Session>>,
}

impl Poller {
    /// Polls at the next tick, after an acknowledge or resolve. A poll that runs is out of date.
    pub fn soon(&mut self) {
        self.next = None;
        self.outdated = self.running;
    }

    /// A poll finished. False when its list is from before my acknowledge or resolve.
    pub fn finished(&mut self) -> bool {
        self.running = false;
        !std::mem::take(&mut self.outdated)
    }

    /// Starts a poll when one is due and none is running. Reads the config each time, so a
    /// change applies at the next poll without a restart.
    pub fn tick(
        &mut self,
        deps: PdDeps,
        now: Timestamp,
        send: impl FnOnce(Polled) + Send + 'static,
    ) {
        let pd = &deps.config.pagerduty;
        if !pd.enabled || !deps.config.features.devops || self.next.is_some_and(|t| now < t) {
            return;
        }
        let Ok(mut session) = self.session.clone().try_lock_owned() else {
            return;
        };
        let every = chrono::Duration::from_std(pd.poll_every()).unwrap_or(chrono::Duration::MAX);
        self.next = now.checked_add_signed(every);
        self.running = true;
        tokio::spawn(async move {
            let s = &mut *session;
            let result = match s.client(&deps) {
                Ok(c) => poll_once(&*c, &deps.config.pagerduty, &mut s.me)
                    .await
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e),
            };
            // Free before the engine hears of it, as it may poll again at once.
            drop(session);
            send(result);
        });
    }

    /// Reads my on-call shifts every [`oncall::SHIFT_POLL`] while PagerDuty is on.
    pub fn tick_shifts(
        &mut self,
        deps: PdDeps,
        now: Timestamp,
        send: impl FnOnce(ShiftsPolled) + Send + 'static,
    ) {
        let pd = &deps.config.pagerduty;
        if !pd.enabled || !deps.config.features.devops || self.next_shifts.is_some_and(|t| now < t)
        {
            return;
        }
        let Ok(mut session) = self.shift_session.clone().try_lock_owned() else {
            return;
        };
        self.next_shifts = now.checked_add_signed(oncall::SHIFT_POLL);
        tokio::spawn(async move {
            let s = &mut *session;
            let result = match s.client(&deps) {
                Ok(c) => oncall::poll_shifts(&*c, &deps.config.pagerduty, &mut s.watched, now)
                    .await
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e),
            };
            send(result);
        });
    }
}

impl State {
    /// A poll's outcome. A failure raises one integration problem until a poll works again.
    pub(crate) fn on_pagerduty(&mut self, polled: Polled, now: Timestamp) {
        const PROBLEM: &str = "pagerduty:problem";
        match polled {
            Ok(list) => {
                let mut any = false;
                for n in self
                    .notifications
                    .iter_mut()
                    .filter(|n| n.dedupe_key == PROBLEM && n.resolved_at.is_none())
                {
                    n.resolved_at = Some(now);
                    self.out.changes.push(Change::Notification(n.clone()));
                    any = true;
                }
                if any {
                    self.out.events.push(Event::NotificationsChanged);
                }
                self.on_incidents(list, true, now);
            }
            Err(e) => {
                tracing::warn!("PagerDuty poll failed: {e}");
                self.notify(
                    NotificationKind::IntegrationProblem,
                    "PagerDuty: could not check for incidents".into(),
                    e,
                    None,
                    Vec::new(),
                    PROBLEM.into(),
                    now,
                );
            }
        }
    }

    /// An incident I acknowledged or resolved, as PagerDuty has it now. One that left the list, as
    /// it no longer matches the filters, is not put back.
    pub(crate) fn on_incident_changed(&mut self, incident: Incident, now: Timestamp) {
        if self.incidents.contains_key(&incident.id) {
            self.on_incidents(vec![incident], false, now);
        }
    }

    /// Takes in a poll's incidents. `full` means `polled` is every open incident, so a followed
    /// incident missing from it has been resolved (or no longer matches the filters).
    pub(crate) fn on_incidents(&mut self, polled: Vec<Incident>, full: bool, now: Timestamp) {
        let before = self.incidents.clone();
        if full {
            let seen: std::collections::HashSet<&str> =
                polled.iter().map(|i| i.id.as_str()).collect();
            self.incidents.retain(|id, _| seen.contains(id.as_str()));
        }
        for inc in polled {
            if inc.status == IncidentStatus::Resolved {
                self.incidents.remove(&inc.id);
            } else {
                if !self.incidents.contains_key(&inc.id) {
                    self.notify_incident(&inc, now);
                }
                self.incidents.insert(inc.id.clone(), inc);
            }
        }
        if self.incidents != before {
            let e = Event::changed(Topic::Integrations, vec![]);
            self.out.events.push(e);
        }
        self.save_incidents();
    }

    fn notify_incident(&mut self, inc: &Incident, now: Timestamp) {
        let target = EntityRef::Url(inc.url.clone());
        self.notify(
            NotificationKind::Incident,
            format!("{} incident: {}", inc.urgency.label(), inc.numbered_title()),
            format!("{} on {}", inc.status.label(), inc.service.name),
            Some(target.clone()),
            vec![open_action(target)],
            format!("incident:{}", inc.id),
            now,
        );
    }

    fn save_incidents(&mut self) {
        if let Ok(v) = serde_json::to_value(&self.incidents) {
            self.kv(KV, v);
        }
    }
}

#[path = "pagerduty_oncall.rs"]
pub(crate) mod oncall;
pub use oncall::ShiftsPolled;

#[cfg(test)]
#[path = "pagerduty_tests.rs"]
mod tests;
