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
        row: None,
    }
}

fn state() -> State {
    State::new(Default::default(), &Config::default(), now())
}

fn row_of(s: &State, id: &str) -> Row {
    let row = s.incidents[id].row.clone().expect("linked");
    s.row(&row).unwrap().clone()
}

#[test]
fn a_new_incident_makes_a_held_row_and_a_notification() {
    let mut s = state();
    let cfg = PagerDutyConfig::default();
    s.on_incidents(
        vec![incident("Q1", IncidentStatus::Triggered)],
        true,
        &cfg,
        now(),
    );
    let row = row_of(&s, "Q1");
    assert_eq!(row.kind, RowKind::Incident);
    assert_eq!(row.title, "#42 Checkout 5xx");
    assert!(
        row.hold,
        "auto_investigate is off, so the agent waits for me"
    );
    let tasks: Vec<&Task> = s.tasks.iter().filter(|t| t.row_id == row.id).collect();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].kind, TaskKind::Investigate);
    let n: Vec<&Notification> = s
        .notifications
        .iter()
        .filter(|n| n.kind == NotificationKind::Incident)
        .collect();
    assert_eq!(n.len(), 1);
    assert!(n[0].title.contains("#42"));
    // A repeat poll changes nothing.
    s.on_incidents(
        vec![incident("Q1", IncidentStatus::Triggered)],
        true,
        &cfg,
        now(),
    );
    assert_eq!(
        s.rows
            .iter()
            .filter(|r| r.kind == RowKind::Incident)
            .count(),
        1
    );
}

#[test]
fn auto_investigate_and_rules_pick_the_actions() {
    let mut s = state();
    let cfg = PagerDutyConfig {
        auto_investigate: true,
        rules: vec![IncidentRule {
            service: "checkout-api".into(),
            urgency: None,
            actions: vec![IncidentAction::Investigate, IncidentAction::Todo],
        }],
        ..Default::default()
    };
    s.on_incidents(
        vec![incident("Q1", IncidentStatus::Triggered)],
        true,
        &cfg,
        now(),
    );
    let row = row_of(&s, "Q1");
    assert!(!row.hold, "the investigation may start at once");
    assert!(
        !s.notifications
            .iter()
            .any(|n| n.kind == NotificationKind::Incident),
        "the rule did not ask for a notification"
    );
    assert_eq!(s.todos.len(), 1);
    assert!(s.todos[0].title.contains("#42"));
    assert!(s.todos[0].links.contains(&EntityRef::Row(row.id)));
}

#[test]
fn status_changes_update_the_row_and_resolve_closes_it() {
    let mut s = state();
    let cfg = PagerDutyConfig::default();
    s.on_incidents(
        vec![incident("Q1", IncidentStatus::Triggered)],
        true,
        &cfg,
        now(),
    );
    let id = row_of(&s, "Q1").id;
    // Findings written below the facts survive a refresh.
    let i = s.row_index(&id).unwrap();
    s.rows[i]
        .body_md
        .push_str("\n\n---\nLikely cause: bad deploy");
    s.on_incidents(
        vec![incident("Q1", IncidentStatus::Acknowledged)],
        true,
        &cfg,
        now(),
    );
    let row = s.row(&id).unwrap();
    assert!(row.body_md.contains("Status: Acknowledged"));
    assert!(row.body_md.contains("Likely cause: bad deploy"));
    assert!(row.is_open());
    // Gone from the open list: resolved, so the row closes and its idle task is cancelled.
    s.on_incidents(vec![], true, &cfg, now());
    assert!(!s.row(&id).unwrap().is_open());
    assert!(
        s.tasks
            .iter()
            .filter(|t| t.row_id == id)
            .all(|t| !t.is_open())
    );
    assert!(s.incidents.is_empty());
}

#[test]
fn a_resolved_incident_waits_for_a_running_investigation() {
    let mut s = state();
    let cfg = PagerDutyConfig::default();
    s.on_incidents(
        vec![incident("Q1", IncidentStatus::Triggered)],
        true,
        &cfg,
        now(),
    );
    let id = row_of(&s, "Q1").id;
    let t = s.tasks.iter().position(|t| t.row_id == id).unwrap();
    s.tasks[t].status = TaskStatus::InProgress;
    s.on_incidents(
        vec![incident("Q1", IncidentStatus::Resolved)],
        false,
        &cfg,
        now(),
    );
    assert!(s.row(&id).unwrap().is_open());
    assert_eq!(s.incidents["Q1"].status, IncidentStatus::Resolved);
    s.tasks[t].status = TaskStatus::Closed;
    s.on_incidents(vec![], true, &cfg, now());
    assert!(!s.row(&id).unwrap().is_open());
}

#[test]
fn an_already_resolved_incident_makes_no_row() {
    let mut s = state();
    let cfg = PagerDutyConfig::default();
    s.on_incidents(
        vec![incident("Q1", IncidentStatus::Resolved)],
        false,
        &cfg,
        now(),
    );
    assert!(s.rows.is_empty() && s.incidents.is_empty());
}

#[test]
fn a_failed_poll_raises_one_problem_until_one_works() {
    let mut s = state();
    let cfg = PagerDutyConfig::default();
    s.on_pagerduty(Err("PagerDuty refused the token".into()), &cfg, now());
    s.on_pagerduty(Err("PagerDuty refused the token".into()), &cfg, now());
    let open = |s: &State| {
        s.notifications
            .iter()
            .filter(|n| n.kind == NotificationKind::IntegrationProblem && n.resolved_at.is_none())
            .count()
    };
    assert_eq!(open(&s), 1);
    s.on_pagerduty(Ok(vec![]), &cfg, now());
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
    let err = set_status(&fake, &cfg, "Q1", IncidentStatus::Triggered)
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
fn the_row_id_finds_its_incident_and_open_ones_list_first() {
    let mut s = state();
    let cfg = PagerDutyConfig::default();
    let mut older = incident("Q0", IncidentStatus::Acknowledged);
    older.created_at = now() - chrono::Duration::hours(1);
    s.on_incidents(
        vec![incident("Q1", IncidentStatus::Triggered), older],
        true,
        &cfg,
        now(),
    );
    let row = row_of(&s, "Q1").id;
    assert_eq!(incident_id(&s.incidents, &row.0), "Q1");
    assert_eq!(incident_id(&s.incidents, "Q0"), "Q0");
    let ids: Vec<String> = list(&s.incidents).into_iter().map(|i| i.id).collect();
    assert_eq!(ids, ["Q1", "Q0"]);
}
