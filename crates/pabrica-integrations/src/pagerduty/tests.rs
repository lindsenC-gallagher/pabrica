use super::*;
use crate::http::testing::{FakeTransport, json};

const BASE: &str = "https://api.pagerduty.com";

fn client(fake: &Arc<FakeTransport>) -> PagerDutyClient {
    PagerDutyClient::with_transport(fake.clone(), &format!("{BASE}/"), " tok ")
}

fn incident_json(id: &str, status: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "type": "incident",
        "incident_number": 1042,
        "title": "Checkout API 5xx above 5%",
        "status": status,
        "urgency": "high",
        "html_url": format!("https://acme.pagerduty.com/incidents/{id}"),
        "created_at": "2026-12-20T01:02:03Z",
        "service": {"id": "PSVC1", "type": "service_reference", "summary": "checkout-api"},
        "assignments": [{"at": "2026-12-20T01:02:03Z", "assignee": {"id": "PUSR1", "summary": "Sam Lee"}}]
    })
}

fn list_url(offset: u32) -> String {
    format!(
        "{BASE}/incidents?statuses%5B%5D=triggered&statuses%5B%5D=acknowledged&service_ids%5B%5D=PSVC1&user_ids%5B%5D=PUSR1&sort_by=created_at%3Adesc&limit=100&offset={offset}"
    )
}

#[tokio::test]
async fn lists_open_incidents_across_pages_with_filters() {
    let fake = FakeTransport::new();
    let page = |id: &str, more: bool| {
        serde_json::json!({"incidents": [incident_json(id, "triggered")], "more": more}).to_string()
    };
    fake.on(Method::Get, &list_url(0), json(200, &page("Q1", true)));
    fake.on(Method::Get, &list_url(100), json(200, &page("Q2", false)));
    let q = IncidentQuery {
        services: vec!["PSVC1".into()],
        teams: vec![],
        users: vec!["PUSR1".into()],
    };
    let got = client(&fake).open_incidents(&q).await.unwrap();
    assert_eq!(got.len(), 2);
    let i = &got[0];
    assert_eq!(i.id, "Q1");
    assert_eq!(i.number, 1042);
    assert_eq!(i.status, IncidentStatus::Triggered);
    assert_eq!(i.urgency, IncidentUrgency::High);
    assert_eq!(i.service.name, "checkout-api");
    assert_eq!(i.assignees, ["Sam Lee"]);
    let req = &fake.requests()[0];
    assert_eq!(req.header("Authorization"), Some("Token token=tok"));
}

#[tokio::test]
async fn acknowledging_sends_from_and_the_new_status() {
    let fake = FakeTransport::new();
    let url = format!("{BASE}/incidents/Q1");
    let body = serde_json::json!({"incident": incident_json("Q1", "acknowledged")}).to_string();
    fake.on(Method::Put, &url, json(200, &body));
    let got = client(&fake)
        .set_status("Q1", IncidentStatus::Acknowledged, Some("me@acme.test"))
        .await
        .unwrap();
    assert_eq!(got.status, IncidentStatus::Acknowledged);
    let req = &fake.requests()[0];
    assert_eq!(req.header("From"), Some("me@acme.test"));
    let sent: serde_json::Value = serde_json::from_slice(req.body.as_ref().unwrap()).unwrap();
    assert_eq!(sent["incident"]["status"], "acknowledged");
    assert!(
        client(&fake)
            .set_status("Q1", IncidentStatus::Triggered, None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn errors_map_to_auth_and_messages() {
    let fake = FakeTransport::new();
    fake.on(
        Method::Get,
        &format!("{BASE}/incidents/Q1"),
        json(401, "{}"),
    );
    fake.on(
        Method::Get,
        &format!("{BASE}/incidents/Q2"),
        json(
            404,
            r#"{"error":{"message":"Not Found","code":2100,"errors":["Incident not found"]}}"#,
        ),
    );
    let c = client(&fake);
    assert!(matches!(c.incident("Q1").await, Err(PdError::Auth)));
    match c.incident("Q2").await {
        Err(PdError::Status { status, message }) => {
            assert_eq!(status, 404);
            assert_eq!(message, "Not Found: Incident not found");
        }
        other => panic!("{other:?}"),
    }
    // A stray character never reaches another endpoint.
    assert!(c.incident("../users").await.is_err());
    assert_eq!(path_part("../users"), "users");
}

#[tokio::test]
async fn owner_is_the_user_or_the_account() {
    let fake = FakeTransport::new();
    fake.on(
        Method::Get,
        &format!("{BASE}/users/me"),
        json(
            200,
            r#"{"user":{"id":"PUSR1","name":"Sam Lee","email":"sam@acme.test"}}"#,
        ),
    );
    match client(&fake).owner().await.unwrap() {
        TokenOwner::User(u) => assert_eq!(u.email, "sam@acme.test"),
        other => panic!("{other:?}"),
    }
    let fake = FakeTransport::new();
    fake.on(
        Method::Get,
        &format!("{BASE}/users/me"),
        json(400, r#"{"error":{"message":"Requires a user token"}}"#),
    );
    fake.on(
        Method::Get,
        &format!("{BASE}/abilities"),
        json(200, r#"{"abilities":[]}"#),
    );
    assert_eq!(client(&fake).owner().await.unwrap(), TokenOwner::Account);
}

#[test]
fn the_token_goes_only_over_https_or_to_this_machine() {
    for ok in [
        "https://api.pagerduty.com",
        "http://localhost:8080",
        "http://127.0.0.1/",
        "http://[::1]:9000",
    ] {
        assert!(secure_url(ok), "{ok}");
    }
    for bad in [
        "http://api.pagerduty.com",
        "http://localhost.evil.example.com",
        "http://localhost@evil.example.com",
        "ftp://api.pagerduty.com",
        "",
    ] {
        assert!(!secure_url(bad), "{bad}");
        assert!(PagerDutyClient::connect(bad, "tok", None).is_err(), "{bad}");
    }
}
