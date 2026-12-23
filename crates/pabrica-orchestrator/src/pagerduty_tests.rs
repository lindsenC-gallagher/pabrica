use std::sync::Mutex;

use async_trait::async_trait;
use pabrica_integrations::pagerduty::PdUser;

use super::*;

fn now() -> Timestamp {
    chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap()
}

fn incident(id: &str, status: IncidentStatus) -> Incident {
    Incident {
        id: id.into(),
        number: 42,
        title: "Checkout 5xx".into(),
        status,
        urgency: IncidentUrgency::High,
        service: IncidentService {
            id: "PSVC1".into(),
            name: "checkout-api".into(),
        },
        url: format!("https://acme.pagerduty.com/incidents/{id}"),
        created_at: now(),
        assignees: vec![],
    }
}

fn state() -> State {
    State::new(Default::default(), &Config::default(), now())
}

fn incident_notes(s: &State) -> Vec<&Notification> {
    s.notifications
        .iter()
        .filter(|n| n.kind == NotificationKind::Incident)
        .collect()
}

#[test]
fn a_new_incident_notifies_once_and_makes_no_row() {
    let mut s = state();
    s.on_incidents(vec![incident("Q1", IncidentStatus::Triggered)], true, now());
    assert!(s.rows.is_empty() && s.tasks.is_empty() && s.todos.is_empty());
    let n = incident_notes(&s);
    assert_eq!(n.len(), 1);
    assert!(n[0].title.contains("#42"));
    let url = EntityRef::Url("https://acme.pagerduty.com/incidents/Q1".into());
    assert_eq!(n[0].target, Some(url));
    // A repeat poll or a status change does not notify again.
    s.on_incidents(
        vec![incident("Q1", IncidentStatus::Acknowledged)],
        true,
        now(),
    );
    assert_eq!(incident_notes(&s).len(), 1);
    assert_eq!(s.incidents["Q1"].status, IncidentStatus::Acknowledged);
}

#[test]
fn resolved_or_gone_incidents_are_dropped() {
    let mut s = state();
    let both = vec![
        incident("Q1", IncidentStatus::Triggered),
        incident("Q2", IncidentStatus::Triggered),
    ];
    s.on_incidents(both, true, now());
    s.on_incidents(vec![incident("Q1", IncidentStatus::Resolved)], false, now());
    assert!(!s.incidents.contains_key("Q1") && s.incidents.contains_key("Q2"));
    // Gone from a full poll: resolved, or no longer matching the filters.
    s.on_incidents(vec![], true, now());
    assert!(s.incidents.is_empty());
}

#[test]
fn an_already_resolved_incident_is_not_followed() {
    let mut s = state();
    s.on_incidents(vec![incident("Q1", IncidentStatus::Resolved)], false, now());
    assert!(s.incidents.is_empty() && incident_notes(&s).is_empty());
}

#[test]
fn a_failed_poll_raises_one_problem_until_one_works() {
    let mut s = state();
    s.on_pagerduty(Err("PagerDuty refused the token".into()), now());
    s.on_pagerduty(Err("PagerDuty refused the token".into()), now());
    let open = |s: &State| {
        s.notifications
            .iter()
            .filter(|n| n.kind == NotificationKind::IntegrationProblem && n.resolved_at.is_none())
            .count()
    };
    assert_eq!(open(&s), 1);
    s.on_pagerduty(Ok(vec![]), now());
    assert_eq!(open(&s), 0);
}

#[derive(Default)]
struct Fake {
    owner: Option<PdUser>,
    queries: Mutex<Vec<IncidentQuery>>,
    sets: Mutex<Vec<(String, IncidentStatus, Option<String>)>>,
}

#[async_trait]
impl IncidentSource for Fake {
    async fn open_incidents(&self, q: &IncidentQuery) -> Result<Vec<Incident>, PdError> {
        self.queries.lock().unwrap().push(q.clone());
        Ok(vec![incident("Q1", IncidentStatus::Triggered)])
    }

    async fn incident(&self, id: &str) -> Result<Incident, PdError> {
        Ok(incident(id, IncidentStatus::Triggered))
    }

    async fn set_status(
        &self,
        id: &str,
        status: IncidentStatus,
        from: Option<&str>,
    ) -> Result<Incident, PdError> {
        let from = from.map(str::to_owned);
        self.sets.lock().unwrap().push((id.into(), status, from));
        Ok(incident(id, status))
    }

    async fn owner(&self) -> Result<TokenOwner, PdError> {
        Ok(match &self.owner {
            Some(u) => TokenOwner::User(u.clone()),
            None => TokenOwner::Account,
        })
    }
}

fn sam() -> PdUser {
    PdUser {
        id: "PUSR1".into(),
        name: "Sam".into(),
        email: "sam@acme.test".into(),
    }
}

#[tokio::test]
async fn assigned_to_me_filters_by_the_token_user() {
    let fake = Fake {
        owner: Some(sam()),
        ..Default::default()
    };
    let cfg = PagerDutyConfig {
        assigned_to_me: true,
        services: vec!["PSVC1".into()],
        ..Default::default()
    };
    let mut me = None;
    let got = poll_once(&fake, &cfg, &mut me).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(me.as_deref(), Some("PUSR1"));
    let q = fake.queries.lock().unwrap()[0].clone();
    assert_eq!(q.users, ["PUSR1"]);
    assert_eq!(q.services, ["PSVC1"]);
    // An account key cannot say who "me" is.
    let account = Fake::default();
    assert!(poll_once(&account, &cfg, &mut None).await.is_err());
}

#[tokio::test]
async fn set_status_signs_as_the_user_and_refuses_triggered() {
    let fake = Fake {
        owner: Some(sam()),
        ..Default::default()
    };
    let cfg = PagerDutyConfig::default();
    set_status(&fake, &cfg, "Q1", IncidentStatus::Acknowledged)
        .await
        .unwrap();
    let cfg2 = PagerDutyConfig {
        from_email: Some("oncall@acme.test".into()),
        ..Default::default()
    };
    set_status(&fake, &cfg2, "Q1", IncidentStatus::Resolved)
        .await
        .unwrap();
    let sets = fake.sets.lock().unwrap().clone();
    assert_eq!(sets[0].2.as_deref(), Some("sam@acme.test"));
    assert_eq!(sets[1].2.as_deref(), Some("oncall@acme.test"));
    assert_eq!(sets[1].1, IncidentStatus::Resolved);
    let (err, _) = set_status(&fake, &cfg, "Q1", IncidentStatus::Triggered)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidParams);
}

#[tokio::test]
async fn test_names_the_token_owner() {
    let fake = Fake {
        owner: Some(sam()),
        ..Default::default()
    };
    match test(&fake).await.unwrap() {
        Reply::Identity(i) => assert_eq!(i.login, "sam@acme.test"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn incident_set_status_is_window_only() {
    let c = Command::IncidentSetStatus {
        id: "Q1".into(),
        status: IncidentStatus::Resolved,
    };
    assert!(c.ui_only());
    assert!(handles(&c));
}

#[test]
fn open_incidents_list_newest_first() {
    let mut s = state();
    let mut older = incident("Q0", IncidentStatus::Acknowledged);
    older.created_at = now() - chrono::Duration::hours(1);
    s.on_incidents(
        vec![older, incident("Q1", IncidentStatus::Triggered)],
        true,
        now(),
    );
    let ids: Vec<String> = list(&s.incidents).into_iter().map(|i| i.id).collect();
    assert_eq!(ids, ["Q1", "Q0"]);
}
