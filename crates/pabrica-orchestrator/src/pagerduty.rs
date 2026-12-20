//! PagerDuty incidents: a poller off the engine loop, the rows and actions a new incident
//! starts, and the `incident.*` / `pagerduty.test` commands.
//!
//! Acknowledge and resolve go to PagerDuty only from an explicit click in the window
//! (`incident.set_status` is window-only); nothing here does it by itself.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use pabrica_config::{Config, ConfigApi, PagerDutyConfig, SecretStore, pagerduty_secret};
use pabrica_core::*;
use pabrica_integrations::pagerduty::{
    IncidentQuery, IncidentSource, PagerDutyClient, PdError, TokenOwner,
};

use crate::persist::Change;
use crate::state::{State, open_action};

/// The kv entry holding [`Incidents`], so rows stay linked across restarts.
pub(crate) const KV: &str = "pagerduty.incidents";

/// Wakes the poller early, after an acknowledge or resolve.
static POLL_NOW: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);

/// Every incident pabrica follows, by PagerDuty id, each with the row that tracks it.
pub type Incidents = BTreeMap<String, Incident>;

type ReplyTx = flume::Sender<Result<Reply, EngineError>>;

/// One poll's outcome, for the engine loop.
pub type Polled = Result<Vec<Incident>, String>;

/// True for the commands [`command`] answers.
pub fn handles(c: &Command) -> bool {
    matches!(
        c,
        Command::IncidentList | Command::IncidentSetStatus { .. } | Command::PagerdutyTest { .. }
    )
}

/// Answers an incident command. Calls to PagerDuty run on their own task.
pub fn command(
    incidents: &Incidents,
    c: Command,
    config: Arc<Config>,
    secrets: Option<Arc<dyn SecretStore>>,
    reply: ReplyTx,
) {
    match c {
        Command::IncidentList => {
            let _ = reply.send(Ok(Reply::Incidents(list(incidents))));
        }
        Command::IncidentSetStatus { id, status } => {
            let id = incident_id(incidents, &id);
            tokio::spawn(async move {
                let r = match connect(&config, secrets.as_deref(), None) {
                    Ok(src) => set_status(&*src, &config.pagerduty, &id, status).await,
                    Err(e) => Err(e),
                };
                if r.is_ok() {
                    POLL_NOW.notify_one();
                }
                let _ = reply.send(r);
            });
        }
        Command::PagerdutyTest { token } => {
            tokio::spawn(async move {
                let r = match connect(&config, secrets.as_deref(), token) {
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

/// The PagerDuty id for `id`, which may also be the id of the row that tracks it.
pub(crate) fn incident_id(incidents: &Incidents, id: &str) -> String {
    incidents
        .values()
        .find(|i| i.row.as_ref().is_some_and(|r| r.0 == id))
        .map_or_else(|| id.to_owned(), |i| i.id.clone())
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
fn connect(
    config: &Config,
    secrets: Option<&dyn SecretStore>,
    token: Option<String>,
) -> Result<Arc<dyn IncidentSource>, EngineError> {
    let token = match token.filter(|t| !t.trim().is_empty()) {
        Some(t) => t,
        None => saved_token(secrets)?.ok_or_else(|| {
            EngineError::new(ErrorCode::InvalidParams, "no PagerDuty token saved")
        })?,
    };
    let client = PagerDutyClient::connect(
        &config.pagerduty.api_url,
        &token,
        config.network.proxy.clone(),
    )
    .map_err(remote)?;
    Ok(Arc::new(client))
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

pub(crate) async fn set_status(
    src: &dyn IncidentSource,
    cfg: &PagerDutyConfig,
    id: &str,
    status: IncidentStatus,
) -> Result<Reply, EngineError> {
    if status == IncidentStatus::Triggered {
        return Err(EngineError::new(
            ErrorCode::InvalidParams,
            "status must be acknowledged or resolved",
        ));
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
        .map(|_| Reply::Ok)
        .map_err(remote)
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

/// Polls PagerDuty for the app's life while `pagerduty.enabled` is on and a token is saved.
/// Reads the config each round, so a change applies at the next poll without a restart.
pub fn spawn_poller(
    config: Arc<dyn ConfigApi>,
    secrets: Option<Arc<dyn SecretStore>>,
    send: impl Fn(Polled) -> bool + Send + 'static,
) {
    tokio::spawn(async move {
        // The client and user id are kept while the token, address and proxy stay the same.
        let mut client: Option<(String, Arc<dyn IncidentSource>)> = None;
        let mut me: Option<String> = None;
        loop {
            let cfg = config.current();
            let pd = &cfg.pagerduty;
            let wait = pd.poll_every();
            if pd.enabled {
                let token = saved_token(secrets.as_deref()).ok().flatten();
                let result = match token {
                    None => Err("no PagerDuty token saved".to_owned()),
                    Some(token) => {
                        let key = format!("{}\n{token}\n{:?}", pd.api_url, cfg.network.proxy);
                        if client.as_ref().is_none_or(|(k, _)| *k != key) {
                            me = None;
                            client = connect(&cfg, None, Some(token)).ok().map(|c| (key, c));
                        }
                        match &client {
                            Some((_, c)) => poll_once(&**c, pd, &mut me)
                                .await
                                .map_err(|e| e.to_string()),
                            None => Err("could not set up the PagerDuty client".to_owned()),
                        }
                    }
                };
                if !send(result) {
                    return;
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = POLL_NOW.notified() => {}
            }
        }
    });
}

impl State {
    /// A poll's outcome. A failure raises one integration problem until a poll works again.
    pub(crate) fn on_pagerduty(&mut self, polled: Polled, cfg: &PagerDutyConfig, now: Timestamp) {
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
                self.on_incidents(list, true, cfg, now);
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

    /// Places a poll's incidents. `full` means `polled` is every open incident, so a followed
    /// incident missing from it has been resolved (or no longer matches the filters).
    pub(crate) fn on_incidents(
        &mut self,
        polled: Vec<Incident>,
        full: bool,
        cfg: &PagerDutyConfig,
        now: Timestamp,
    ) {
        let seen: std::collections::HashSet<String> = polled.iter().map(|i| i.id.clone()).collect();
        for mut inc in polled {
            match self.incidents.get(&inc.id).cloned() {
                Some(old) => {
                    inc.row = old.row.clone();
                    if old != inc {
                        self.incident_changed(inc);
                    }
                }
                None if inc.status == IncidentStatus::Resolved => {}
                None => self.new_incident(inc, cfg, now),
            }
        }
        if full {
            let gone: Vec<Incident> = self
                .incidents
                .values()
                .filter(|i| i.status != IncidentStatus::Resolved && !seen.contains(&i.id))
                .cloned()
                .collect();
            for mut i in gone {
                i.status = IncidentStatus::Resolved;
                self.incident_changed(i);
            }
        }
        self.close_resolved(now);
        self.save_incidents();
    }

    fn new_incident(&mut self, mut inc: Incident, cfg: &PagerDutyConfig, now: Timestamp) {
        let actions = incident_actions(&cfg.rules, cfg.auto_investigate, &inc);
        let mut row = NewRow::new(RowKind::Incident, inc.row_title());
        row.body_md = inc.row_body();
        // Held rows wait for me: releasing the hold starts the investigation.
        row.hold = !actions.contains(&IncidentAction::Investigate);
        let id = self.create_row(row, now);
        inc.row = Some(id.clone());
        let target = EntityRef::Row(id.clone());
        if actions.contains(&IncidentAction::Notify) {
            self.notify(
                NotificationKind::Incident,
                format!("{} incident: {}", inc.urgency.label(), inc.row_title()),
                format!("{} on {}", inc.status.label(), inc.service.name),
                Some(target.clone()),
                vec![open_action(target.clone())],
                format!("incident:{}", inc.id),
                now,
            );
        }
        if actions.contains(&IncidentAction::Todo) {
            let todo = NewTodo {
                title: format!("Look at incident {}", inc.row_title()),
                body_md: inc.url.clone(),
                due_at: None,
                links: vec![target, EntityRef::Url(inc.url.clone())],
                reminders: Vec::new(),
            };
            let _ = self.handle(Command::TodoCreate(todo), now);
        }
        self.incidents.insert(inc.id.clone(), inc);
    }

    /// Keeps the row's title and facts in step with PagerDuty.
    fn incident_changed(&mut self, inc: Incident) {
        if let Some(i) = inc.row.as_ref().and_then(|r| self.row_index(r).ok()) {
            let (title, body) = (inc.row_title(), inc.row_body());
            let row = &mut self.rows[i];
            if row.is_open() && (row.title != title || !row.body_md.starts_with(&body)) {
                // Findings written under the facts stay.
                let rest = row
                    .body_md
                    .split_once("\n\n---\n")
                    .map(|(_, r)| format!("\n\n---\n{r}"))
                    .unwrap_or_default();
                row.title = title;
                row.body_md = format!("{body}{rest}");
                self.save_row(i);
            }
        }
        self.incidents.insert(inc.id.clone(), inc);
    }

    /// Closes the rows of resolved incidents once no agent is at work on them, and forgets
    /// incidents whose row is closed.
    fn close_resolved(&mut self, now: Timestamp) {
        let resolved: Vec<(String, Option<RowId>)> = self
            .incidents
            .values()
            .filter(|i| i.status == IncidentStatus::Resolved)
            .map(|i| (i.id.clone(), i.row.clone()))
            .collect();
        for (id, row) in resolved {
            let busy = row.as_ref().is_some_and(|r| {
                self.tasks.iter().any(|t| {
                    &t.row_id == r
                        && matches!(t.status, TaskStatus::InProgress | TaskStatus::Blocked)
                })
            });
            if busy {
                continue;
            }
            if let Some(r) = &row {
                let _ = self.close_row(r, false, now);
                // An investigation nobody started has nothing left to find.
                let waiting: Vec<TaskId> = self
                    .tasks
                    .iter()
                    .filter(|t| &t.row_id == r && t.is_open())
                    .map(|t| t.id.clone())
                    .collect();
                for t in waiting {
                    let close = TransitionCause::Close {
                        resolution: Resolution::Cancelled,
                    };
                    let _ = self.move_task(&t, TaskStatus::Closed, close, now);
                }
            }
            self.incidents.remove(&id);
        }
    }

    fn save_incidents(&mut self) {
        if let Ok(v) = serde_json::to_value(&self.incidents) {
            self.kv(KV, v);
        }
    }
}

#[cfg(test)]
#[path = "pagerduty_tests.rs"]
mod tests;
