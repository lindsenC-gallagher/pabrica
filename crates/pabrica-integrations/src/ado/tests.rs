//! ADO provider tests against recorded fixtures and a fake transport. No network.

use std::sync::Arc;

use serde_json::{Value, json};

use super::*;
use crate::http::testing::{FakeTransport, json};
use crate::http::{HttpResponse, MemoryCache, Method};

const BASE: &str = "https://tfs.example.com/tfs/DefaultCollection";
const PROJ: &str = "https://tfs.example.com/tfs/DefaultCollection/Door%20Works";
const CONN: &str = "https://tfs.example.com/tfs/DefaultCollection/_apis/connectionData";
const WIQL: &str = "https://tfs.example.com/tfs/DefaultCollection/Door%20Works/_apis/wit/wiql?$top=200&api-version=7.0";
const WIQL_MENTIONS: &str = "https://tfs.example.com/tfs/DefaultCollection/Door%20Works/_apis/wit/wiql?$top=50&api-version=7.0";
const WIQL_SEARCH: &str = "https://tfs.example.com/tfs/DefaultCollection/Door%20Works/_apis/wit/wiql?$top=20&api-version=7.0";
const WI_SEARCH: &str = "https://tfs.example.com/tfs/DefaultCollection/Door%20Works/_apis/search/workitemsearchresults?api-version=7.0";

fn fixture(name: &str) -> &'static str {
    match name {
        "connection_data" => include_str!("fixtures/connection_data.json"),
        "wiql_watch" => include_str!("fixtures/wiql_watch.json"),
        "wiql_mentions" => include_str!("fixtures/wiql_mentions.json"),
        "item_100" => include_str!("fixtures/item_100.json"),
        "items_others" => include_str!("fixtures/items_others.json"),
        "comments_100" => include_str!("fixtures/comments_100.json"),
        "comments_103" => include_str!("fixtures/comments_103.json"),
        other => panic!("no fixture {other}"),
    }
}

fn ok(name: &str) -> HttpResponse {
    json(200, fixture(name))
}

fn batch_url(ids: &str, version: &str) -> String {
    format!(
        "{BASE}/_apis/wit/workitems?ids={ids}&$expand=relations&errorPolicy=omit&api-version={version}"
    )
}

fn comments_url(id: u64) -> String {
    format!("{PROJ}/_apis/wit/workItems/{id}/comments?api-version=7.0-preview.3")
}

/// Items 100 to 103 as one batch response, each edited by `edit`.
fn batch(edit: impl Fn(&mut Value)) -> HttpResponse {
    let mut items = vec![serde_json::from_str::<Value>(fixture("item_100")).unwrap()];
    items.extend(serde_json::from_str::<Vec<Value>>(fixture("items_others")).unwrap());
    for item in &mut items {
        edit(item);
    }
    json(
        200,
        &json!({ "count": items.len(), "value": items }).to_string(),
    )
}

fn set(item: &mut Value, id: u64, rev: u32, field: &str, value: Value) {
    if item["id"] == id {
        item["rev"] = json!(rev);
        item["fields"][field] = value;
    }
}

fn wi(id: u64) -> WorkItemRef {
    WorkItemRef {
        provider: "ado:work".into(),
        project: "Door Works".into(),
        id,
    }
}

fn tracked() -> Tracked {
    Tracked {
        work_items: vec![wi(100)],
        ..Tracked::default()
    }
}

fn provider_with(fake: &Arc<FakeTransport>, cfg: AdoConfig) -> AdoProvider {
    let client = AdoProvider::client(&cfg, fake.clone(), "pat", Arc::new(MemoryCache::new()));
    AdoProvider::new(cfg, client, Arc::new(MemoryWorkItems::default()))
}

fn provider(fake: &Arc<FakeTransport>) -> AdoProvider {
    provider_with(fake, AdoConfig::new("ado:work", BASE, "Door Works"))
}

/// Identity and discovery: 101 and 102 assigned or followed, 103 mentioned me recently.
fn discovery(fake: &FakeTransport) {
    fake.on(Method::Get, CONN, ok("connection_data"))
        .on(Method::Post, WIQL, ok("wiql_watch"))
        .on(Method::Post, WIQL_MENTIONS, ok("wiql_mentions"))
        .on(Method::Get, &comments_url(100), ok("comments_100"))
        .on(Method::Get, &comments_url(103), ok("comments_103"));
}

fn kinds(evs: &[IntegrationEvent]) -> Vec<(u64, EventKind)> {
    evs.iter()
        .map(|e| match &e.target {
            EntityRef::WorkItem(w) => (w.id, e.kind.clone()),
            other => panic!("unexpected target {other:?}"),
        })
        .collect()
}

#[tokio::test]
async fn identity_comes_from_connection_data_with_pat_basic_auth() {
    let fake = FakeTransport::new();
    fake.on(Method::Get, CONN, ok("connection_data"));
    let p = provider(&fake);
    let me = p.identity().await.unwrap();
    assert_eq!(me.login, "EXAMPLE\\sam");
    assert_eq!(me.display_name.as_deref(), Some("Sam Example"));
    let req = &fake.requests()[0];
    assert_eq!(req.header("authorization"), Some("Basic OnBhdA=="));
    assert_eq!(req.header("x-tfs-fedauthredirect"), Some("Suppress"));
    p.identity().await.unwrap();
    assert_eq!(fake.count(Method::Get, CONN), 1, "identity is cached");
}

#[tokio::test]
async fn wrong_pat_is_a_sign_in_failure() {
    let fake = FakeTransport::new();
    fake.on(Method::Get, CONN, json(401, ""));
    let err = provider(&fake).poll(&tracked()).await.unwrap_err();
    assert!(matches!(err, ProviderError::Auth), "{err:?}");
}

#[tokio::test]
async fn first_poll_is_a_baseline_plus_recent_mentions() {
    let fake = FakeTransport::new();
    discovery(&fake);
    fake.on(
        Method::Get,
        &batch_url("100,101,102,103", "7.0"),
        batch(|_| {}),
    );
    let p = provider(&fake);

    let evs = p.poll(&tracked()).await.unwrap();
    let EventKind::Mention {
        author,
        excerpt,
        url,
    } = &evs[0].kind
    else {
        panic!("{evs:?}");
    };
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(author, "Robin Planner");
    assert!(excerpt.contains("night mode"), "{excerpt}");
    assert_eq!(url, &format!("{PROJ}/_workitems/edit/103#comment-9100"));
    assert_eq!(fake.count(Method::Get, &comments_url(100)), 0);

    let body: Value = serde_json::from_slice(fake.requests()[1].body.as_ref().unwrap()).unwrap();
    let q = body["query"].as_str().unwrap();
    assert!(
        q.contains("[System.AssignedTo] = @Me") && q.contains("@Follows"),
        "{q}"
    );

    let snap = p.last_snapshot(&wi(100)).unwrap();
    assert_eq!(snap.rev, 5);
    assert_eq!(snap.kind, "Bug");
    assert_eq!(snap.assigned_to.as_deref(), Some("Sam Example"));
    assert_eq!(snap.iteration.as_deref(), Some("Door Works\\Sprint 12"));
    assert_eq!(snap.url, format!("{PROJ}/_workitems/edit/100"));
}

#[tokio::test]
async fn raised_rev_emits_one_change_naming_fields_and_finds_mentions() {
    let fake = FakeTransport::new();
    discovery(&fake);
    let url = batch_url("100,101,102,103", "7.0");
    fake.on(Method::Get, &url, batch(|_| {}));
    fake.on(
        Method::Get,
        &url,
        batch(|i| {
            set(i, 100, 6, "System.State", json!("Resolved"));
            set(i, 100, 6, "System.CommentCount", json!(3));
            set(
                i,
                102,
                8,
                "System.AssignedTo",
                json!({"displayName": "Alex Tester", "uniqueName": "EXAMPLE\\alex"}),
            );
            set(i, 103, 3, "System.Title", json!("Keypad spec review (v2)"));
        }),
    );
    let p = provider(&fake);
    p.poll(&tracked()).await.unwrap();

    let evs = p.poll(&tracked()).await.unwrap();
    let got = kinds(&evs);
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!(
        got[0],
        (
            100,
            EventKind::WorkItemChanged {
                rev: 6,
                fields: vec!["System.CommentCount".into(), "System.State".into()],
            }
        )
    );
    assert_eq!(evs[0].key, "ado:work/Door Works/100:rev:6");
    let (id, EventKind::Mention { author, url, .. }) = &got[1] else {
        panic!("{got:?}");
    };
    assert_eq!((*id, author.as_str()), (100, "Alex Tester"));
    assert!(
        url.ends_with("#comment-9002"),
        "my own comment 9003 is not a mention: {url}"
    );
    assert_eq!(
        got[2],
        (
            102,
            EventKind::WorkItemChanged {
                rev: 8,
                fields: vec!["System.AssignedTo".into()],
            }
        )
    );
    assert_eq!(fake.count(Method::Get, &comments_url(100)), 1);
    assert_eq!(
        fake.count(Method::Get, &comments_url(103)),
        1,
        "only on first sight"
    );

    assert!(
        p.poll(&tracked()).await.unwrap().is_empty(),
        "unchanged rev: no events"
    );
}

#[tokio::test]
async fn older_server_without_macros_falls_back_to_assigned() {
    let fake = FakeTransport::new();
    fake.on(Method::Get, CONN, ok("connection_data"))
        .on(
            Method::Post,
            WIQL,
            json(400, r#"{"message":"TF51005: @Follows"}"#),
        )
        .on(Method::Post, WIQL, ok("wiql_watch"))
        .on(Method::Get, &batch_url("100,101,102", "7.0"), batch(|_| {}));
    let mut cfg = AdoConfig::new("ado:work", BASE, "Door Works");
    cfg.discovery_interval = Duration::ZERO;
    let p = provider_with(&fake, cfg);

    assert!(p.poll(&tracked()).await.unwrap().is_empty());
    p.poll(&tracked()).await.unwrap();
    assert_eq!(fake.count(Method::Post, WIQL_MENTIONS), 0);
    let queries: Vec<String> = fake
        .requests()
        .iter()
        .filter(|r| r.url == WIQL)
        .map(|r| String::from_utf8(r.body.clone().unwrap()).unwrap())
        .collect();
    assert_eq!(queries.len(), 3, "macros tried once, then assigned only");
    assert!(!queries[1].contains("@Follows") && !queries[2].contains("@Follows"));
}

#[tokio::test]
async fn detail_converts_html_and_reads_links() {
    let fake = FakeTransport::new();
    let item = format!("{BASE}/_apis/wit/workitems/100?$expand=relations&api-version=7.0");
    fake.on(Method::Get, &item, ok("item_100")).on(
        Method::Get,
        &comments_url(100),
        ok("comments_100"),
    );
    let p = provider(&fake);

    let full = p.work_item(&wi(100), false).await.unwrap();
    let d = &full.detail;
    assert!(!d.from_cache);
    assert_eq!(
        d.snapshot.title,
        "Front door lock sticks after firmware update"
    );
    assert_eq!(d.snapshot.state, "Active");
    assert_eq!(full.area.as_deref(), Some("Door Works\\Locks"));
    assert_eq!(d.area, full.area, "the core detail carries the area too");
    assert_eq!(d.links, full.links);
    assert_eq!(
        d.description_md, "",
        "a Bug's repro steps stay in their own field"
    );
    assert_eq!(d.reason.as_deref(), Some("Approved"));
    assert_eq!(d.system_info_md, "Firmware **2.4.1** on the LX controller");
    let details: Vec<(&str, &str)> = d
        .details
        .iter()
        .map(|f| (f.label.as_str(), f.value.as_str()))
        .collect();
    assert_eq!(
        details,
        [
            ("Priority", "2"),
            ("Severity", "2 - High"),
            ("Effort", "3"),
            ("Remaining Work", "4.5"),
            ("Tags", "firmware; locks"),
            ("Found In", "9.40.1"),
            ("Fixed In", "door-firmware@abc1234"),
        ],
        "form order, empty Integrated In left out"
    );
    let md = &d.repro_md;
    assert!(md.contains("1.  Update the lock firmware"), "{md}");
    assert!(md.contains("| Front | Sticks |"), "{md}");
    assert!(md.contains("![lock]("), "{md}");
    assert!(
        d.acceptance_md.contains("*1 second*"),
        "{}",
        d.acceptance_md
    );
    let ids: Vec<&str> = d.comments.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["9001", "9002", "9003"], "oldest first");
    assert_eq!(
        d.comments[0].body_md,
        "Reproduced on the **front** door only."
    );
    assert!(d.comments[1].body_md.starts_with("@Sam Example can you"));
    assert_eq!(d.parent.as_ref().map(|w| w.id), Some(90));
    assert_eq!(d.children.iter().map(|w| w.id).collect::<Vec<_>>(), [110]);

    let pr = full
        .links
        .iter()
        .find_map(|l| match &l.target {
            Some(EntityRef::Pr(pr)) => Some(pr.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!((pr.repo.as_str(), pr.number), ("acme/door-firmware", 42));
    let names: Vec<&str> = full.links.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Parent",
            "Child",
            "Related",
            "Hyperlink",
            "GitHub Pull Request"
        ]
    );

    let again = p.work_item_detail(&wi(100), false).await.unwrap();
    assert!(again.from_cache);
    assert_eq!(fake.count(Method::Get, &item), 1, "served from cache");
    p.work_item_detail(&wi(100), true).await.unwrap();
    assert_eq!(fake.count(Method::Get, &item), 2);
}

#[tokio::test]
async fn missing_comments_api_does_not_break_detail() {
    let fake = FakeTransport::new();
    let item = format!("{BASE}/_apis/wit/workitems/100?$expand=relations&api-version=7.0");
    fake.on(Method::Get, &item, ok("item_100")).on(
        Method::Get,
        &comments_url(100),
        json(404, "{}"),
    );
    let d = provider(&fake)
        .work_item_detail(&wi(100), true)
        .await
        .unwrap();
    assert!(d.comments.is_empty());
}

#[tokio::test]
async fn search_by_text_id_or_url() {
    let fake = FakeTransport::new();
    let one = |id: u64| {
        let all: Vec<Value> = serde_json::from_str(fixture("items_others")).unwrap();
        let item = all.into_iter().find(|i| i["id"] == id).unwrap();
        json(200, &json!({ "count": 1, "value": [item] }).to_string())
    };
    fake.on(
        Method::Post,
        WI_SEARCH,
        json(404, r#"{"message":"no search"}"#),
    );
    fake.on(
        Method::Post,
        WIQL_SEARCH,
        json(200, r#"{"workItems":[{"id":102}]}"#),
    )
    .on(Method::Get, &batch_url("102", "7.0"), one(102))
    .on(Method::Get, &batch_url("103", "7.0"), one(103));
    let p = provider(&fake);

    let hits = p.search("keypad's night").await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "102 Keypad night mode");
    assert_eq!(
        hits[0].subtitle.as_deref(),
        Some("Feature Backlog · Active")
    );
    assert_eq!(hits[0].state, Some(RemoteState::Open));
    assert_eq!(hits[0].target, EntityRef::WorkItem(wi(102)));
    let body = String::from_utf8(fake.requests()[1].body.clone().unwrap()).unwrap();
    assert!(body.contains("CONTAINS 'keypad''s night'"), "{body}");

    p.search("keypad's night").await.unwrap();
    assert_eq!(
        fake.count(Method::Post, WIQL_SEARCH),
        1,
        "cached for 5 minutes"
    );

    let by_url = p
        .search(&format!("{PROJ}/_workitems/edit/103"))
        .await
        .unwrap();
    assert_eq!(by_url[0].target, EntityRef::WorkItem(wi(103)));
    assert_eq!(p.search("AB#103").await.unwrap(), by_url);
    p.search("lock").await.ok();
    assert_eq!(
        fake.count(Method::Post, WI_SEARCH),
        1,
        "a missing search API is asked once"
    );
}

#[tokio::test]
async fn api_version_and_project_come_from_config() {
    let fake = FakeTransport::new();
    let item = format!("{BASE}/_apis/wit/workitems/100?$expand=relations&api-version=6.0");
    fake.on(Method::Get, &item, ok("item_100")).on(
        Method::Get,
        &format!("{PROJ}/_apis/wit/workItems/100/comments?api-version=6.0-preview.3"),
        ok("comments_100"),
    );
    let mut cfg = AdoConfig::new("ado:work", &format!("{BASE}/"), "Door Works");
    cfg.api_version = "6.0".into();
    let d = provider_with(&fake, cfg)
        .work_item_detail(&wi(100), true)
        .await
        .unwrap();
    assert_eq!(d.comments.len(), 3);
}

#[test]
fn config_from_account_keeps_version_and_ca() {
    let a = pabrica_config::AdoAccount {
        id: "ado:work".into(),
        base_url: "https://tfs.example.com/tfs/DefaultCollection/".into(),
        project: "Door Works".into(),
        api_version: "5.1".into(),
        tls_ca_file: Some("C:/certs/example-ca.pem".into()),
    };
    let c = AdoConfig::from_account(&a);
    assert_eq!(c.base_url, BASE);
    assert_eq!(c.api_version, "5.1");
    assert_eq!(c.tls_ca_file, a.tls_ca_file);
}

#[tokio::test]
async fn pull_requests_and_writes_are_unsupported() {
    let p = provider(&FakeTransport::new());
    let pr = PrRef {
        provider: "ado:work".into(),
        repo: "doors".into(),
        number: 1,
    };
    assert!(matches!(
        p.pr_detail(&pr, false).await,
        Err(ProviderError::Unsupported)
    ));
    let act = p.act(ProviderAction::MarkReady(pr)).await;
    assert!(matches!(act, Err(ProviderError::Unsupported)));
}

#[tokio::test]
async fn an_approved_draft_patches_the_fields_and_the_history() {
    let fake = FakeTransport::new();
    let url = format!("{BASE}/_apis/wit/workitems/100?api-version=7.0");
    fake.on(
        Method::Patch,
        &url,
        json(200, r#"{"id":100,"rev":5,"fields":{}}"#),
    );
    let mut draft = WorkItemDraft::default();
    draft.fields.insert(
        "Microsoft.VSTS.TCM.ReproSteps".into(),
        "<p>Steps</p>".into(),
    );
    draft.comment = Some("<p>Root cause: a race.</p>".into());
    provider(&fake)
        .update_work_item(&wi(100), &draft)
        .await
        .unwrap();
    let req = &fake.requests()[0];
    assert_eq!(
        req.header("content-type"),
        Some("application/json-patch+json")
    );
    let body: Value = serde_json::from_slice(req.body.as_ref().unwrap()).unwrap();
    assert_eq!(
        body,
        json!([
            { "op": "add", "path": "/fields/Microsoft.VSTS.TCM.ReproSteps", "value": "<p>Steps</p>" },
            { "op": "add", "path": "/fields/System.History", "value": "<p>Root cause: a race.</p>" }
        ])
    );
}

#[tokio::test]
async fn a_planned_change_reads_the_fields_and_writes_only_that_revision() {
    let fake = FakeTransport::new();
    let read = format!("{BASE}/_apis/wit/workitems/100?$expand=relations&api-version=7.0");
    let item = json!({ "id": 100, "rev": 7, "fields": {
        "System.Title": "Door locks", "System.Reason": "",
        "Microsoft.VSTS.Scheduling.StoryPoints": 3.0,
        "System.AssignedTo": { "displayName": "Sam Example", "uniqueName": "EXAMPLE\\sam" }
    }});
    let write = format!("{BASE}/_apis/wit/workitems/100?api-version=7.0");
    fake.on(Method::Get, &read, json(200, &item.to_string()))
        .on(
            Method::Patch,
            &write,
            json(200, r#"{"id":100,"rev":8,"fields":{}}"#),
        );
    let p = provider(&fake);
    let now = p.work_item_fields(&wi(100)).await.unwrap();
    assert_eq!(now.rev, 7);
    let f = |k: &str| now.fields.get(k).map(String::as_str);
    assert_eq!(f("System.AssignedTo"), Some("Sam Example <EXAMPLE\\sam>"));
    assert_eq!(f("Microsoft.VSTS.Scheduling.StoryPoints"), Some("3.0"));
    assert_eq!(f("System.Reason"), None);

    let mut draft = WorkItemDraft::default();
    draft.fields.insert("System.State".into(), "Active".into());
    p.change_work_item(&wi(100), now.rev, &draft).await.unwrap();
    let sent = fake.requests().pop().unwrap();
    let body: Value = serde_json::from_slice(sent.body.as_ref().unwrap()).unwrap();
    assert_eq!(
        body,
        json!([
            { "op": "test", "path": "/rev", "value": 7 },
            { "op": "add", "path": "/fields/System.State", "value": "Active" }
        ])
    );
}

#[tokio::test]
async fn api_5_0_reads_the_revision_keyed_comments() {
    let fake = FakeTransport::new();
    let item = format!("{BASE}/_apis/wit/workitems/100?$expand=relations&api-version=5.0");
    let old = json!({ "totalCount": 2, "count": 2, "value": [
        { "revision": 2, "text": "Moved to <b>Locks</b>.",
          "revisedBy": { "displayName": "Sam Example", "uniqueName": "EXAMPLE\\sam", "id": "aaaa" },
          "revisedDate": "2026-12-10T08:00:00Z" },
        { "revision": 4, "text": "Firmware 2.1 fixes it.",
          "revisedBy": { "displayName": "Kim Example", "id": "bbbb" },
          "revisedDate": "2026-12-11T08:00:00Z" }
    ] });
    fake.on(Method::Get, &item, ok("item_100")).on(
        Method::Get,
        &format!("{PROJ}/_apis/wit/workItems/100/comments?api-version=5.0-preview.2"),
        json(200, &old.to_string()),
    );
    let mut cfg = AdoConfig::new("ado:work", BASE, "Door Works");
    cfg.api_version = "5.0".into();
    let d = provider_with(&fake, cfg)
        .work_item_detail(&wi(100), true)
        .await
        .unwrap();
    let got: Vec<(&str, &str)> = d
        .comments
        .iter()
        .map(|c| (c.id.as_str(), c.author.as_str()))
        .collect();
    assert_eq!(got, [("2", "Sam Example"), ("4", "Kim Example")]);
    assert_eq!(d.comments[0].body_md, "Moved to **Locks**.");
}

#[test]
fn comments_preview_follows_the_api_version() {
    assert_eq!(comments_preview("4.1"), 2);
    assert_eq!(comments_preview("5.0"), 2);
    assert_eq!(comments_preview("5.1"), 3);
    assert_eq!(comments_preview("7.0"), 3);
}

#[tokio::test]
async fn search_uses_the_work_item_search_api_when_there_is_one() {
    let fake = FakeTransport::new();
    let found = json!({ "count": 2, "infoCode": 0, "results": [
        { "project": { "name": "Door Works" }, "fields": { "system.id": "103", "system.title": "Keypad" } },
        { "project": { "name": "Door Works" }, "fields": { "system.id": "102", "system.title": "Night" } }
    ] });
    let all: Vec<Value> = serde_json::from_str(fixture("items_others")).unwrap();
    let pick = |id: u64| all.iter().find(|i| i["id"] == id).unwrap().clone();
    let items = json!({ "count": 2, "value": [pick(103), pick(102)] });
    fake.on(Method::Post, WI_SEARCH, json(200, &found.to_string()))
        .on(
            Method::Get,
            &batch_url("103,102", "7.0"),
            json(200, &items.to_string()),
        );
    let p = provider(&fake);

    let hits = p.search("keypad night").await.unwrap();

    let ids: Vec<EntityRef> = hits.into_iter().map(|h| h.target).collect();
    assert_eq!(
        ids,
        [EntityRef::WorkItem(wi(103)), EntityRef::WorkItem(wi(102))],
        "best match first"
    );
    assert_eq!(fake.count(Method::Post, WIQL_SEARCH), 0);
    let body: Value = serde_json::from_slice(fake.requests()[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(body["searchText"], "keypad night");
    assert_eq!(body["filters"]["System.TeamProject"][0], "Door Works");
}

#[tokio::test]
async fn search_falls_back_to_wiql_while_the_index_builds() {
    let fake = FakeTransport::new();
    fake.on(
        Method::Post,
        WI_SEARCH,
        json(200, r#"{"count":0,"results":[],"infoCode":1}"#),
    )
    .on(Method::Post, WIQL_SEARCH, json(200, r#"{"workItems":[]}"#));
    let p = provider(&fake);
    assert!(p.search("lock").await.unwrap().is_empty());
    assert!(p.search("door").await.unwrap().is_empty());
    assert_eq!(
        fake.count(Method::Post, WI_SEARCH),
        2,
        "asked again next time"
    );
    assert_eq!(fake.count(Method::Post, WIQL_SEARCH), 2);
}

#[test]
fn search_url_on_the_cloud_and_old_servers() {
    let fake = FakeTransport::new();
    let cloud = provider_with(
        &fake,
        AdoConfig::new("ado:c", "https://dev.azure.com/acme", "Web App"),
    );
    assert_eq!(
        cloud.search_url(),
        "https://almsearch.dev.azure.com/acme/Web%20App/_apis/search/workitemsearchresults?api-version=7.0"
    );
    let mut cfg = AdoConfig::new("ado:work", BASE, "Door Works");
    cfg.api_version = "5.0".into();
    assert!(
        provider_with(&fake, cfg)
            .search_url()
            .ends_with("api-version=5.0-preview.1")
    );
}

#[tokio::test]
async fn attachment_images_are_fetched_with_the_pat_from_the_collection_host_only() {
    let fake = FakeTransport::new();
    let url = format!("{BASE}/_apis/wit/attachments/0d5e7a10?fileName=plan.png");
    fake.on(
        Method::Get,
        &url,
        HttpResponse {
            status: 200,
            headers: vec![],
            body: b"\x89PNG\r\n\x1a\nbody".to_vec(),
        },
    );
    let p = provider(&fake);
    let img = p.fetch_image(&url).await.unwrap();
    assert_eq!(img.content_type, "image/png");
    let auth = fake.requests()[0]
        .header("authorization")
        .map(str::to_owned);
    assert!(auth.is_some_and(|a| a.starts_with("Basic ")));
    assert!(
        p.fetch_image("https://elsewhere.example.org/a.png")
            .await
            .is_err()
    );
    assert_eq!(fake.requests().len(), 1);
}

#[tokio::test]
async fn the_poll_keeps_each_items_parent_with_its_title() {
    let fake = FakeTransport::new();
    discovery(&fake);
    fake.on(
        Method::Get,
        &batch_url("100,101,102,103", "7.0"),
        batch(|_| {}),
    );
    let parent = json!({ "count": 1, "value": [{
        "id": 90, "rev": 1, "relations": [],
        "fields": { "System.Title": "Door schedule editor", "System.WorkItemType": "Feature Backlog Item" }
    }]});
    fake.on(
        Method::Get,
        &batch_url("90", "7.0"),
        json(200, &parent.to_string()),
    );
    let p = provider(&fake);
    p.poll(&tracked()).await.unwrap();

    let got = p.last_snapshot(&wi(100)).unwrap().parent.unwrap();
    assert_eq!(
        (got.wi.id, got.title.as_str(), got.kind.as_str()),
        (90, "Door schedule editor", "Feature Backlog Item")
    );
    assert_eq!(got.url, format!("{PROJ}/_workitems/edit/90"));
    assert_eq!(p.last_snapshot(&wi(101)).unwrap().parent, None);
}

/// A comment on item 100 as the comments API sends it.
fn comment(id: u64, by_me: bool, html: &str, at: chrono::DateTime<Utc>) -> Value {
    let who = match by_me {
        true => {
            json!({ "displayName": "Sam Example", "uniqueName": "EXAMPLE\\sam", "id": "6f1d2c3b-0000-4000-8000-000000000001" })
        }
        false => {
            json!({ "displayName": "Alex Tester", "uniqueName": "EXAMPLE\\alex", "id": "6f1d2c3b-0000-4000-8000-000000000002" })
        }
    };
    json!({ "workItemId": 100, "id": id, "version": 1, "text": html, "createdBy": who, "createdDate": at })
}

/// Polls twice; the second sees item 100's comment count move and reads `comments`.
async fn claude_events_from(comments: Vec<Value>) -> Vec<EventKind> {
    let fake = FakeTransport::new();
    let list =
        json!({ "totalCount": comments.len(), "count": comments.len(), "comments": comments });
    fake.on(Method::Get, CONN, ok("connection_data"))
        .on(Method::Post, WIQL, ok("wiql_watch"))
        .on(Method::Post, WIQL_MENTIONS, ok("wiql_mentions"))
        .on(
            Method::Get,
            &comments_url(100),
            json(200, &list.to_string()),
        )
        .on(Method::Get, &comments_url(103), ok("comments_103"));
    let url = batch_url("100,101,102,103", "7.0");
    fake.on(Method::Get, &url, batch(|_| {}));
    fake.on(
        Method::Get,
        &url,
        batch(|i| set(i, 100, 6, "System.CommentCount", json!(9))),
    );
    let p = provider(&fake);
    p.poll(&tracked()).await.unwrap();
    kinds(&p.poll(&tracked()).await.unwrap())
        .into_iter()
        .map(|(_, k)| k)
        .filter(|k| {
            matches!(
                k,
                EventKind::ClaudeMention { .. } | EventKind::ClaudeAnswered { .. }
            )
        })
        .collect()
}

#[tokio::test]
async fn my_recent_claude_asks_on_a_work_item_become_events_and_answers_close_them() {
    let now = Utc::now();
    let hour = chrono::Duration::hours(1);
    let evs = claude_events_from(vec![
        comment(1, true, "<div>@claude why does the hinge fail?</div>", now - hour),
        comment(2, true, "<div>@claude an old ask</div>", now - chrono::Duration::days(8)),
        comment(3, false, "<div>@claude what about me?</div>", now - hour),
        comment(
            4,
            true,
            "<div><a href=\"#\" data-vss-mention=\"version:2.0,abc\">@Claude Smith</a> can you look?</div>",
            now - hour,
        ),
    ])
    .await;
    let [
        EventKind::ClaudeMention {
            comment_id,
            excerpt,
            url,
            ..
        },
    ] = evs.as_slice()
    else {
        panic!("{evs:?}");
    };
    assert_eq!(comment_id, "1");
    assert!(excerpt.contains("hinge"), "{excerpt}");
    assert!(url.ends_with("#comment-1"), "{url}");

    let answered = claude_events_from(vec![
        comment(
            1,
            true,
            "<div>@claude why does the hinge fail?</div>",
            now - hour,
        ),
        comment(
            5,
            true,
            "<p>The pin wears.</p><p><em>🤖 Generated with Claude Code (Claude Opus)</em></p>",
            now,
        ),
    ])
    .await;
    assert!(
        matches!(answered.as_slice(), [EventKind::ClaudeMention { .. }, EventKind::ClaudeAnswered { comment_id, .. }] if comment_id == "1"),
        "{answered:?}"
    );
}

/// Answers comment `id` of item 100, and gives the text sent, if any.
async fn answered(comments: Vec<Value>, id: &str) -> Result<String, ProviderError> {
    let fake = FakeTransport::new();
    let list = json!({ "totalCount": comments.len(), "comments": comments });
    let write = format!("{PROJ}/_apis/wit/workItems/100/comments/1?api-version=7.0-preview.3");
    fake.on(Method::Get, CONN, ok("connection_data"))
        .on(
            Method::Get,
            &comments_url(100),
            json(200, &list.to_string()),
        )
        .on(Method::Patch, &write, json(200, "{}"));
    provider(&fake)
        .answer_in_comment(&wi(100), id, "<p>The pin wears.</p>")
        .await?;
    let sent = fake.requests().pop().unwrap();
    let body: Value = serde_json::from_slice(sent.body.as_ref().unwrap()).unwrap();
    Ok(body["text"].as_str().unwrap().to_owned())
}

#[tokio::test]
async fn an_answer_goes_under_my_question_in_my_own_claude_comment_only() {
    let now = Utc::now();
    let ask = "<div>@claude why?</div>";
    let want = format!("{ask}<br><hr><p><strong>Answer:</strong></p><p>The pin wears.</p>");
    let sent = answered(vec![comment(1, true, ask, now)], "1").await;
    assert_eq!(sent.unwrap(), want);
    // A second answer replaces the first.
    let old = format!("{ask}<br><hr><p><strong>Answer:</strong></p><p>Old.</p>");
    let sent = answered(vec![comment(1, true, &old, now)], "1").await;
    assert_eq!(sent.unwrap(), want);

    for (by_me, html, id) in [
        (false, ask, "1"),
        (true, "<div>No ask here</div>", "1"),
        (true, ask, "2"),
    ] {
        let r = answered(vec![comment(1, by_me, html, now)], id).await;
        assert!(matches!(r, Err(ProviderError::Other(_))), "{html}: {r:?}");
    }
}

#[tokio::test]
async fn a_comment_answered_inside_is_not_asked_again_and_answers_no_other() {
    let now = Utc::now();
    let hour = chrono::Duration::hours(1);
    let done = "<div>@claude and this?</div><br><hr><p><strong>Answer:</strong></p><p>Yes.</p><p>🤖 Generated with Claude Code</p>";
    let evs = claude_events_from(vec![
        comment(1, true, "<div>@claude why?</div>", now - hour),
        comment(2, true, done, now),
    ])
    .await;
    assert!(
        matches!(evs.as_slice(), [EventKind::ClaudeMention { comment_id, .. }] if comment_id == "1"),
        "{evs:?}"
    );
}
