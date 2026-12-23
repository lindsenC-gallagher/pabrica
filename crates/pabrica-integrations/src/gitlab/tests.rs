//! GitLab provider tests against recorded fixtures and a fake transport. No network.

use std::sync::Arc;
use std::time::Duration;

use pabrica_core::{
    CheckRollup, EntityRef, EventKind, MergeMethod, Mergeable, PrRef, PrState, RemoteState,
    ReviewDecision,
};
use serde_json::Value;

use super::*;
use crate::http::testing::{FakeTransport, json, not_modified, with};
use crate::http::{HttpResponse, MemoryCache, Method};
use crate::provider::MemorySnapshots;

const API: &str = "https://gitlab.com/api/v4";
const GQL: &str = "https://gitlab.com/api/graphql";
const P42: &str = "https://gitlab.com/api/v4/projects/acme%2Fplatform%2Fweb/merge_requests/42";
const P7: &str = "https://gitlab.com/api/v4/projects/acme%2Fapi/merge_requests/7";
const JOBS_FAILED: &str =
    "https://gitlab.com/api/v4/projects/77/pipelines/901/jobs?scope%5B%5D=failed&per_page=100";
const JOBS_ALL: &str = "https://gitlab.com/api/v4/projects/77/pipelines/901/jobs?per_page=100";
const TODOS: &str = "https://gitlab.com/api/v4/todos?state=pending&per_page=100";
const EVENTS: &str = "https://gitlab.com/api/v4/events?action=commented&per_page=50";
const REVIEW: &str = "https://gitlab.com/api/v4/merge_requests?scope=all&state=opened&reviewer_username=riley&per_page=50";
const AUTHORED: &str =
    "https://gitlab.com/api/v4/merge_requests?scope=created_by_me&state=opened&per_page=50";

fn fixture(name: &str) -> &'static str {
    match name {
        "user" => include_str!("fixtures/user.json"),
        "mr_42" => include_str!("fixtures/mr_42.json"),
        "approvals_42" => include_str!("fixtures/approvals_42.json"),
        "discussions_42" => include_str!("fixtures/discussions_42.json"),
        "jobs_failed_901" => include_str!("fixtures/jobs_failed_901.json"),
        "jobs_901" => include_str!("fixtures/jobs_901.json"),
        "mr_7" => include_str!("fixtures/mr_7.json"),
        "todos" => include_str!("fixtures/todos.json"),
        "mrs_review" => include_str!("fixtures/mrs_review.json"),
        "mrs_authored" => include_str!("fixtures/mrs_authored.json"),
        "search" => include_str!("fixtures/search.json"),
        "mark_ready" => include_str!("fixtures/mark_ready.json"),
        "merge" => include_str!("fixtures/merge.json"),
        other => panic!("no fixture {other}"),
    }
}

fn ok(name: &str) -> HttpResponse {
    json(200, fixture(name))
}

fn pr(repo: &str, number: u64) -> PrRef {
    PrRef {
        provider: "gitlab:gitlab.com".into(),
        repo: repo.into(),
        number,
    }
}

fn web42() -> PrRef {
    pr("acme/platform/web", 42)
}

fn provider_with(fake: &Arc<FakeTransport>, snaps: Arc<MemorySnapshots>) -> GitlabProvider {
    let cfg = GitlabConfig::new("gitlab:gitlab.com", "https://gitlab.com");
    let client = GitlabProvider::client(
        &cfg,
        fake.clone(),
        "glpat-test",
        Arc::new(MemoryCache::new()),
    );
    GitlabProvider::new(cfg, client, snaps)
}

fn provider(fake: &Arc<FakeTransport>) -> GitlabProvider {
    provider_with(fake, Arc::new(MemorySnapshots::default()))
}

/// Identity, to-dos and discovery answer with nothing.
fn quiet(fake: &FakeTransport) {
    fake.on(Method::Get, &format!("{API}/user"), ok("user"))
        .on(Method::Get, TODOS, json(200, "[]"))
        .on(Method::Get, REVIEW, json(200, "[]"))
        .on(Method::Get, AUTHORED, json(200, "[]"))
        .on(Method::Get, EVENTS, json(200, "[]"));
}

fn hot42() -> Tracked {
    Tracked {
        hot_prs: vec![web42()],
        ..Default::default()
    }
}

fn kinds(evs: &[IntegrationEvent]) -> Vec<EventKind> {
    evs.iter().map(|e| e.kind.clone()).collect()
}

/// The MR 42 fixture, edited by `f`.
fn mr42_with(f: impl FnOnce(&mut Value)) -> HttpResponse {
    let mut v: Value = serde_json::from_str(fixture("mr_42")).unwrap();
    f(&mut v);
    json(200, &v.to_string())
}

fn approved_by(user: &str) -> HttpResponse {
    let body = serde_json::json!({"approved": true, "approved_by": [{"user": {"username": user}}]});
    json(200, &body.to_string())
}

#[tokio::test(start_paused = true)]
async fn first_poll_reports_conditions_threads_mentions_and_discovery() {
    let fake = FakeTransport::new();
    fake.on(Method::Get, &format!("{API}/user"), ok("user"))
        .on(Method::Get, EVENTS, json(200, "[]"))
        .on(Method::Get, P42, ok("mr_42"))
        .on(Method::Get, &format!("{P42}/approvals"), ok("approvals_42"))
        .on(
            Method::Get,
            &format!("{P42}/discussions?per_page=100"),
            ok("discussions_42"),
        )
        .on(Method::Get, JOBS_FAILED, ok("jobs_failed_901"))
        .on(Method::Get, P7, ok("mr_7"))
        .on(Method::Get, &format!("{P7}/approvals"), json(200, "{}"))
        .on(
            Method::Get,
            &format!("{P7}/discussions?per_page=100"),
            json(200, "[]"),
        )
        .on(Method::Get, TODOS, with(ok("todos"), "ETag", "W/\"t1\""))
        .on(Method::Get, TODOS, not_modified())
        .on(Method::Get, REVIEW, ok("mrs_review"))
        .on(Method::Get, AUTHORED, ok("mrs_authored"));
    let gl = provider(&fake);
    let tracked = Tracked {
        hot_prs: vec![web42()],
        cold_prs: vec![pr("acme/api", 7)],
        work_items: vec![],
        issues: vec![],
    };

    let evs = gl.poll(&tracked).await.unwrap();
    let web = EntityRef::Pr(web42());
    let got: Vec<(String, EventKind)> = evs
        .iter()
        .map(|e| (e.target.key(), e.kind.clone()))
        .collect();
    let k = |t: &EntityRef, kind: EventKind| (t.key(), kind);
    let expected = vec![
        k(
            &web,
            EventKind::TestsFailed {
                head_sha: "c0ffee1".into(),
                checks: vec!["unit-tests".into()],
            },
        ),
        k(
            &web,
            EventKind::CiFailed {
                head_sha: "c0ffee1".into(),
                checks: vec!["lint".into()],
            },
        ),
        k(
            &web,
            EventKind::ReviewThread {
                thread_id: "d2bot".into(),
                author: "project_77_bot_9a1f".into(),
                is_bot: true,
                excerpt: "Possible null dereference when the token is missing.".into(),
                url: "https://gitlab.com/acme/platform/web/-/merge_requests/42#note_3101".into(),
            },
        ),
        k(
            &web,
            EventKind::ReviewThread {
                thread_id: "d3sam".into(),
                author: "sam".into(),
                is_bot: false,
                excerpt: "Why retry only once?".into(),
                url: "https://gitlab.com/acme/platform/web/-/merge_requests/42#note_3201".into(),
            },
        ),
        k(&EntityRef::Pr(pr("acme/api", 7)), EventKind::PrMerged),
        k(
            &web,
            EventKind::Mention {
                author: "sam".into(),
                excerpt: "@riley can you check the backoff before we ship?".into(),
                url: "https://gitlab.com/acme/platform/web/-/merge_requests/42#note_3600".into(),
            },
        ),
        k(
            &EntityRef::Url("https://gitlab.com/acme/ops/-/issues/5#note_4100".into()),
            EventKind::Mention {
                author: "kim".into(),
                excerpt: "@riley please add the timeline".into(),
                url: "https://gitlab.com/acme/ops/-/issues/5#note_4100".into(),
            },
        ),
        k(
            &EntityRef::Pr(pr("acme/api", 77)),
            EventKind::ReviewRequested,
        ),
        k(
            &EntityRef::Pr(pr("acme/platform/web", 45)),
            EventKind::PrOpened { draft: true },
        ),
    ];
    assert_eq!(got, expected);
    assert!(
        evs.iter()
            .any(|e| e.key == "gitlab:gitlab.com/acme/platform/web#42:thread:d2bot")
    );
    let req = &fake.requests()[1];
    assert_eq!(req.url, P42, "nested group path is URL-encoded");
    assert_eq!(req.header("private-token"), Some("glpat-test"));

    // Identical polls yield nothing: a repeat MR, a 304 on to-dos, a repeat discovery.
    assert!(gl.poll(&tracked).await.unwrap().is_empty());
    tokio::time::advance(Duration::from_secs(121)).await;
    assert!(gl.poll(&tracked).await.unwrap().is_empty());
    assert_eq!(fake.count(Method::Get, TODOS), 2);
    tokio::time::advance(Duration::from_secs(300)).await;
    assert!(gl.poll(&tracked).await.unwrap().is_empty());
    assert_eq!(fake.count(Method::Get, REVIEW), 2);
    assert_eq!(fake.count(Method::Get, P7), 2, "cold MR waits five minutes");
    assert_eq!(
        fake.count(Method::Get, JOBS_FAILED),
        1,
        "jobs only for a new failure"
    );
    assert_eq!(fake.count(Method::Get, &format!("{API}/user")), 1);
}

#[tokio::test]
async fn transitions_match_github_for_ready_approved_green_conflict_and_merged() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(
        Method::Get,
        &format!("{P42}/discussions?per_page=100"),
        json(200, "[]"),
    )
    .on(
        Method::Get,
        P42,
        mr42_with(|m| {
            m["draft"] = true.into();
            m["detailed_merge_status"] = "draft_status".into();
            m["head_pipeline"]["status"] = "running".into();
        }),
    )
    .on(
        Method::Get,
        P42,
        mr42_with(|m| {
            m["detailed_merge_status"] = "mergeable".into();
            m["head_pipeline"]["status"] = "success".into();
        }),
    )
    .on(
        Method::Get,
        P42,
        mr42_with(|m| {
            m["sha"] = "d00d".into();
            m["detailed_merge_status"] = "conflict".into();
            m["has_conflicts"] = true.into();
            m["head_pipeline"]["status"] = "success".into();
        }),
    )
    .on(
        Method::Get,
        P42,
        mr42_with(|m| {
            m["state"] = "merged".into();
        }),
    )
    .on(Method::Get, &format!("{P42}/approvals"), ok("approvals_42"))
    .on(Method::Get, &format!("{P42}/approvals"), approved_by("sam"));
    let gl = provider(&fake);
    let t = hot42();
    assert!(
        gl.poll(&t).await.unwrap().is_empty(),
        "draft and running: nothing standing"
    );
    assert_eq!(
        kinds(&gl.poll(&t).await.unwrap()),
        vec![
            EventKind::PrReady,
            EventKind::PrApproved { approvers: vec![] },
            EventKind::CiPassed {
                head_sha: "c0ffee1".into()
            },
            EventKind::PrMergeReady {
                head_sha: "c0ffee1".into()
            },
        ]
    );
    assert_eq!(
        kinds(&gl.poll(&t).await.unwrap()),
        vec![
            EventKind::CiPassed {
                head_sha: "d00d".into()
            },
            EventKind::MergeConflict {
                head_sha: "d00d".into()
            },
        ]
    );
    assert_eq!(
        kinds(&gl.poll(&t).await.unwrap()),
        vec![EventKind::PrMerged]
    );
}

#[tokio::test]
async fn need_rebase_is_branch_behind() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(
        Method::Get,
        &format!("{P42}/discussions?per_page=100"),
        json(200, "[]"),
    )
    .on(Method::Get, &format!("{P42}/approvals"), ok("approvals_42"))
    .on(
        Method::Get,
        P42,
        mr42_with(|m| {
            m["detailed_merge_status"] = "need_rebase".into();
            m["head_pipeline"]["status"] = "success".into();
        }),
    );
    let evs = provider(&fake).poll(&hot42()).await.unwrap();
    assert_eq!(
        kinds(&evs),
        vec![EventKind::BranchBehind {
            head_sha: "c0ffee1".into()
        }]
    );
}

/// Each row of the spec's field mapping table, straight through `Mr::snapshot`.
#[test]
fn field_mapping_table() {
    let mr = |f: &dyn Fn(&mut Value)| -> rest::Mr {
        let mut v: Value = serde_json::from_str(fixture("mr_42")).unwrap();
        f(&mut v);
        serde_json::from_value(v).unwrap()
    };
    let none = rest::Approvals::default();
    let snap = |m: &rest::Mr, a: &rest::Approvals| m.snapshot(&web42(), a, 0, None);

    let base = mr(&|_| {});
    let s = snap(&base, &none);
    assert!(!s.draft);
    assert_eq!(s.checks, CheckRollup::Failure);
    assert_eq!(s.review, ReviewDecision::ReviewRequired);
    assert_eq!(s.mergeable, Mergeable::Unknown);
    assert_eq!(
        (s.head_branch.as_str(), s.base_branch.as_str()),
        ("fix/refresh-retry", "main")
    );

    let old = mr(&|m| {
        m["draft"] = false.into();
        m["work_in_progress"] = true.into();
        m["detailed_merge_status"] = Value::Null;
    });
    let s = snap(&old, &none);
    assert!(s.draft, "work_in_progress on old servers");
    assert_eq!(s.mergeable, Mergeable::Mergeable, "merge_status fallback");

    let c = mr(&|m| m["detailed_merge_status"] = "conflict".into());
    assert_eq!(snap(&c, &none).mergeable, Mergeable::Conflict);
    let c = mr(&|m| m["has_conflicts"] = true.into());
    assert_eq!(snap(&c, &none).mergeable, Mergeable::Conflict);
    let b = mr(&|m| m["detailed_merge_status"] = "need_rebase".into());
    assert_eq!(snap(&b, &none).mergeable, Mergeable::Behind);
    let r = mr(&|m| m["detailed_merge_status"] = "requested_changes".into());
    assert_eq!(snap(&r, &none).review, ReviewDecision::ChangesRequested);

    let yes: rest::Approvals =
        serde_json::from_str(r#"{"approved":true,"approved_by":[{"user":{"username":"sam"}}]}"#)
            .unwrap();
    assert_eq!(snap(&base, &yes).review, ReviewDecision::Approved);
    let no_rules: rest::Approvals = serde_json::from_str(r#"{"approved":true}"#).unwrap();
    assert_eq!(
        snap(&base, &no_rules).review,
        ReviewDecision::ReviewRequired,
        "approved with nobody approving is not an approval"
    );

    for (status, want) in [
        ("running", CheckRollup::Pending),
        ("success", CheckRollup::Success),
        ("failed", CheckRollup::Failure),
        ("canceled", CheckRollup::None),
    ] {
        let p = mr(&|m| m["head_pipeline"]["status"] = status.into());
        assert_eq!(snap(&p, &none).checks, want, "{status}");
    }
    let p = mr(&|m| m["head_pipeline"] = Value::Null);
    assert_eq!(snap(&p, &none).checks, CheckRollup::None);

    let ready = mr(&|m| {
        m["detailed_merge_status"] = "mergeable".into();
        m["head_pipeline"]["status"] = "success".into();
    });
    assert!(crate::diff::is_merge_ready(&snap(&ready, &yes)));
    assert!(!crate::diff::is_merge_ready(&snap(&ready, &none)));

    // While GitLab rechecks, the last known status holds for the same commit only.
    let checking = mr(&|m| m["detailed_merge_status"] = "checking".into());
    let prev = snap(&ready, &yes);
    assert_eq!(
        checking.snapshot(&web42(), &yes, 0, Some(&prev)).mergeable,
        Mergeable::Mergeable
    );
    let moved = mr(&|m| {
        m["detailed_merge_status"] = "checking".into();
        m["sha"] = "f00".into();
    });
    assert_eq!(
        moved.snapshot(&web42(), &yes, 0, Some(&prev)).mergeable,
        Mergeable::Unknown
    );
    let closed = mr(&|m| m["state"] = "closed".into());
    assert_eq!(snap(&closed, &none).state, PrState::Closed);
}

#[tokio::test]
async fn not_modified_mr_uses_the_cached_body() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(Method::Get, P42, with(ok("mr_42"), "ETag", "W/\"mr42v1\""))
        .on(Method::Get, P42, not_modified())
        .on(Method::Get, &format!("{P42}/approvals"), ok("approvals_42"))
        .on(
            Method::Get,
            &format!("{P42}/discussions?per_page=100"),
            json(200, "[]"),
        )
        .on(Method::Get, JOBS_FAILED, ok("jobs_failed_901"));
    let snaps = Arc::new(MemorySnapshots::default());
    let gl = provider_with(&fake, snaps.clone());
    assert_eq!(gl.poll(&hot42()).await.unwrap().len(), 2);
    let first = snaps.get(&web42()).unwrap();
    assert!(gl.poll(&hot42()).await.unwrap().is_empty());
    assert_eq!(snaps.get(&web42()).unwrap(), first);
    let mr_reqs: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|r| r.url == P42)
        .collect();
    assert_eq!(mr_reqs[1].header("if-none-match"), Some("W/\"mr42v1\""));
}

#[tokio::test(start_paused = true)]
async fn a_mention_todo_fires_once() {
    let fake = FakeTransport::new();
    let todos: Vec<Value> = serde_json::from_str(fixture("todos")).unwrap();
    let one = serde_json::to_string(&[&todos[0]]).unwrap();
    fake.on(Method::Get, &format!("{API}/user"), ok("user"))
        .on(Method::Get, TODOS, json(200, &one))
        .on(Method::Get, REVIEW, json(200, "[]"))
        .on(Method::Get, AUTHORED, json(200, "[]"))
        .on(Method::Get, EVENTS, json(200, "[]"));
    let gl = provider(&fake);
    let evs = gl.poll(&Tracked::default()).await.unwrap();
    assert_eq!(evs.len(), 1);
    assert!(matches!(&evs[0].kind, EventKind::Mention { author, .. } if author == "sam"));
    assert_eq!(evs[0].target, EntityRef::Pr(web42()));
    tokio::time::advance(Duration::from_secs(121)).await;
    assert!(gl.poll(&Tracked::default()).await.unwrap().is_empty());
    assert_eq!(
        fake.count(Method::Get, TODOS),
        2,
        "fetched again, but no repeat"
    );
}

#[tokio::test]
async fn review_requests_can_be_turned_off() {
    let fake = FakeTransport::new();
    fake.on(Method::Get, &format!("{API}/user"), ok("user"))
        .on(Method::Get, TODOS, ok("todos"))
        .on(Method::Get, AUTHORED, json(200, "[]"))
        .on(Method::Get, EVENTS, json(200, "[]"));
    let mut cfg = GitlabConfig::new("gitlab:gitlab.com", "https://gitlab.com");
    cfg.track_review_requests = false;
    let client = GitlabProvider::client(&cfg, fake.clone(), "t", Arc::new(MemoryCache::new()));
    let gl = GitlabProvider::new(cfg, client, Arc::new(MemorySnapshots::default()));
    let evs = gl.poll(&Tracked::default()).await.unwrap();
    assert!(!evs.iter().any(|e| e.kind == EventKind::ReviewRequested));
    assert_eq!(fake.count(Method::Get, REVIEW), 0);
}

#[tokio::test]
async fn events_survive_a_round_that_fails_later() {
    let fake = FakeTransport::new();
    fake.on(Method::Get, &format!("{API}/user"), ok("user"))
        .on(Method::Get, P7, ok("mr_7"))
        .on(Method::Get, &format!("{P7}/approvals"), json(200, "{}"))
        .on(
            Method::Get,
            &format!("{P7}/discussions?per_page=100"),
            json(200, "[]"),
        )
        .on(Method::Get, TODOS, json(502, "bad gateway"))
        .on(Method::Get, TODOS, json(200, "[]"))
        .on(Method::Get, REVIEW, json(200, "[]"))
        .on(Method::Get, AUTHORED, json(200, "[]"))
        .on(Method::Get, EVENTS, json(200, "[]"));
    let gl = provider(&fake);
    let t = Tracked {
        hot_prs: vec![pr("acme/api", 7)],
        ..Default::default()
    };
    assert!(matches!(gl.poll(&t).await, Err(ProviderError::Http(_))));
    assert_eq!(
        kinds(&gl.poll(&t).await.unwrap()),
        vec![EventKind::PrMerged]
    );
}

#[tokio::test]
async fn missing_mr_is_skipped() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(
        Method::Get,
        P42,
        json(404, r#"{"message":"404 Not found"}"#),
    );
    assert!(provider(&fake).poll(&hot42()).await.unwrap().is_empty());
}

#[tokio::test]
async fn rate_limit_headers_and_retry_after() {
    let fake = FakeTransport::new();
    let user = with(ok("user"), "RateLimit-Remaining", "1500");
    fake.on(
        Method::Get,
        &format!("{API}/user"),
        with(user, "RateLimit-Limit", "2000"),
    )
    .on(Method::Get, P42, with(json(429, "{}"), "Retry-After", "60"));
    let gl = provider(&fake);
    assert!(matches!(
        gl.poll(&hot42()).await,
        Err(ProviderError::RateLimited)
    ));
    let rate = gl.rate();
    assert_eq!((rate.remaining, rate.limit), (Some(1500), Some(2000)));
    assert!(rate.paused_until.is_some());
    assert!(matches!(
        gl.poll(&hot42()).await,
        Err(ProviderError::RateLimited)
    ));
    assert_eq!(fake.count(Method::Get, P42), 1, "nothing sent while paused");
}

#[tokio::test]
async fn bad_token_is_an_auth_error() {
    let fake = FakeTransport::new();
    fake.on(
        Method::Get,
        &format!("{API}/user"),
        json(401, r#"{"message":"401 Unauthorized"}"#),
    );
    let gl = provider(&fake);
    assert!(matches!(gl.identity().await, Err(ProviderError::Auth)));
    assert!(matches!(gl.poll(&hot42()).await, Err(ProviderError::Auth)));
}

#[tokio::test]
async fn pr_detail_has_everything_the_pane_needs_and_caches() {
    let fake = FakeTransport::new();
    fake.on(Method::Get, P42, ok("mr_42"))
        .on(Method::Get, &format!("{P42}/approvals"), ok("approvals_42"))
        .on(
            Method::Get,
            &format!("{P42}/discussions?per_page=100"),
            ok("discussions_42"),
        )
        .on(Method::Get, JOBS_FAILED, ok("jobs_failed_901"))
        .on(Method::Get, JOBS_ALL, ok("jobs_901"));
    let gl = provider(&fake);

    let d = gl.pr_detail(&web42(), false).await.unwrap();
    assert!(!d.from_cache);
    assert_eq!(d.snapshot.title, "Retry token refresh on 502");
    assert_eq!(d.snapshot.checks, CheckRollup::Failure);
    assert_eq!(d.snapshot.open_threads, 3);
    assert_eq!(d.author, "riley");
    assert!(d.body_md.contains("**token refresh**"));
    assert_eq!(d.labels, vec!["bug", "auth"]);
    let checks: Vec<(&str, CheckRollup)> = d
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.state))
        .collect();
    assert_eq!(
        checks,
        vec![
            ("build", CheckRollup::Success),
            ("unit-tests", CheckRollup::Failure),
            ("deploy-review", CheckRollup::Pending),
        ]
    );
    assert_eq!(d.checks[1].summary.as_deref(), Some("test"));
    let ids: Vec<&str> = d.threads.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, vec!["d2bot", "d3sam", "d4mine", "d5done"]);
    assert_eq!(d.threads[0].path.as_deref(), Some("src/refresh.ts"));
    assert_eq!(d.threads[0].line, Some(18));
    assert!(d.threads[0].comments[0].is_bot);
    assert_eq!(d.threads[1].comments.len(), 2);
    assert!(d.threads[3].resolved);
    assert_eq!(d.comments.len(), 1, "system notes are left out");
    assert_eq!(d.comments[0].body_md, "Thanks, looking now.");

    let n = fake.requests().len();
    let cached = gl.pr_detail(&web42(), false).await.unwrap();
    assert!(cached.from_cache);
    assert_eq!(cached.snapshot, d.snapshot);
    assert_eq!(fake.requests().len(), n);
    assert!(!gl.pr_detail(&web42(), true).await.unwrap().from_cache);
    assert_eq!(fake.count(Method::Get, P42), 2);
}

#[tokio::test]
async fn mark_ready_uses_the_set_draft_mutation() {
    let fake = FakeTransport::new();
    fake.on(Method::Get, P42, mr42_with(|m| m["draft"] = true.into()))
        .on(Method::Post, GQL, ok("mark_ready"));
    let gl = provider(&fake);
    gl.act(ProviderAction::MarkReady(web42())).await.unwrap();
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2);
    let body: Value = serde_json::from_slice(reqs[1].body.as_ref().unwrap()).unwrap();
    assert!(
        body["query"]
            .as_str()
            .unwrap()
            .contains("mergeRequestSetDraft")
    );
    assert_eq!(
        body["variables"],
        serde_json::json!({"projectPath": "acme/platform/web", "iid": "42"})
    );
    assert_eq!(reqs[1].header("private-token"), Some("glpat-test"));

    let refused = FakeTransport::new();
    refused
        .on(Method::Get, P42, mr42_with(|m| m["draft"] = true.into()))
        .on(
            Method::Post,
            GQL,
            json(
                200,
                r#"{"data":{"mergeRequestSetDraft":{"errors":["You cannot update this"],"mergeRequest":null}}}"#,
            ),
        );
    let err = provider(&refused)
        .act(ProviderAction::MarkReady(web42()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("cannot update"));
}

#[tokio::test]
async fn mark_ready_on_a_ready_mr_does_nothing() {
    let fake = FakeTransport::new();
    fake.on(Method::Get, P42, ok("mr_42"));
    provider(&fake)
        .act(ProviderAction::MarkReady(web42()))
        .await
        .unwrap();
    assert_eq!(fake.count(Method::Post, GQL), 0);
}

#[tokio::test]
async fn merge_puts_to_the_merge_endpoint_pinned_to_the_seen_sha() {
    let fake = FakeTransport::new();
    let url = format!("{P42}/merge");
    fake.on(Method::Put, &url, ok("merge"));
    let snaps = Arc::new(MemorySnapshots::default());
    let mr: rest::Mr = serde_json::from_str(fixture("mr_42")).unwrap();
    snaps.put(&mr.snapshot(&web42(), &rest::Approvals::default(), 0, None));
    let gl = provider_with(&fake, snaps);
    gl.act(ProviderAction::Merge {
        pr: web42(),
        method: MergeMethod::Squash,
        sha: None,
    })
    .await
    .unwrap();
    let body: Value = serde_json::from_slice(fake.requests()[0].body.as_ref().unwrap()).unwrap();
    assert_eq!(body, serde_json::json!({"squash": true, "sha": "c0ffee1"}));

    let rebase = gl
        .act(ProviderAction::Merge {
            pr: web42(),
            method: MergeMethod::Rebase,
            sha: None,
        })
        .await;
    assert!(rebase.is_err());
    assert_eq!(fake.requests().len(), 1);

    let refused = FakeTransport::new();
    refused.on(
        Method::Put,
        &url,
        json(405, r#"{"message":"405 Method Not Allowed"}"#),
    );
    let err = provider(&refused)
        .act(ProviderAction::Merge {
            pr: web42(),
            method: MergeMethod::Merge,
            sha: None,
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("merge refused (405)"));
    let body: Value = serde_json::from_slice(refused.requests()[0].body.as_ref().unwrap()).unwrap();
    assert_eq!(body, serde_json::json!({"squash": false}));
}

#[tokio::test]
async fn search_returns_remote_hits() {
    let fake = FakeTransport::new();
    let url =
        format!("{API}/merge_requests?scope=all&search=dark+mode&order_by=updated_at&per_page=20");
    fake.on(Method::Get, &url, ok("search"));
    let hits = provider(&fake).search("dark mode").await.unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].state, Some(RemoteState::Draft));
    assert_eq!(hits[0].subtitle.as_deref(), Some("acme/platform/web!45"));
    assert_eq!(hits[0].target, EntityRef::Pr(pr("acme/platform/web", 45)));
    assert_eq!(hits[1].state, Some(RemoteState::Merged));
    assert_eq!(hits[1].target, EntityRef::Pr(pr("acme/platform/web", 50)));
}

#[tokio::test]
async fn work_items_are_unsupported() {
    let gl = provider(&FakeTransport::new());
    let wi = WorkItemRef {
        provider: "gitlab:gitlab.com".into(),
        project: "acme".into(),
        id: 1,
    };
    assert!(matches!(
        gl.work_item_detail(&wi, false).await,
        Err(ProviderError::Unsupported)
    ));
}

#[tokio::test]
async fn self_hosted_sub_path_and_custom_ca() {
    let mut cfg = GitlabConfig::new("gitlab:git.example.org", "https://git.example.org/gitlab/");
    assert_eq!(cfg.api_base(), "https://git.example.org/gitlab/api/v4");
    assert_eq!(
        cfg.graphql_url(),
        "https://git.example.org/gitlab/api/graphql"
    );
    assert_eq!(
        GitlabConfig::new("gitlab:gitlab.com", "gitlab.com").base_url,
        "https://gitlab.com"
    );

    let fake = FakeTransport::new();
    fake.on(
        Method::Get,
        "https://git.example.org/gitlab/api/v4/projects/team%2Fapp/merge_requests/7",
        mr42_with(|_| {}),
    );
    let client = GitlabProvider::client(&cfg, fake.clone(), "t", Arc::new(MemoryCache::new()));
    let gl = GitlabProvider::new(cfg.clone(), client, Arc::new(MemorySnapshots::default()));
    let parsed = gl
        .parse_url("https://git.example.org/gitlab/team/app/-/merge_requests/7")
        .unwrap();
    assert_eq!(parsed.provider, "gitlab:git.example.org".into());
    assert_eq!((parsed.repo.as_str(), parsed.number), ("team/app", 7));
    gl.act(ProviderAction::MarkReady(parsed)).await.unwrap();
    assert_eq!(fake.requests().len(), 1);

    cfg.tls_ca_file = Some(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/gitlab/fixtures/test-ca.pem"),
    );
    let snaps = Arc::new(MemorySnapshots::default());
    let cache = Arc::new(MemoryCache::new());
    assert!(GitlabProvider::connect(cfg.clone(), "t", cache.clone(), snaps.clone()).is_ok());
    cfg.tls_ca_file = Some("does/not/exist.pem".into());
    assert!(GitlabProvider::connect(cfg, "t", cache, snaps).is_err());
}

#[test]
fn excerpts_are_short_and_flat() {
    assert_eq!(excerpt("a\n\n b"), "a b");
    assert_eq!(excerpt(&"x".repeat(300)).chars().count(), 203);
}

fn note(id: u64, user: &str, body: &str, at: &str) -> Value {
    serde_json::json!({"id": format!("d{id}"), "individual_note": true, "notes": [
        {"id": id, "type": null, "body": body, "author": {"username": user},
         "created_at": at, "system": false, "resolvable": false, "resolved": false}
    ]})
}

#[tokio::test]
async fn my_claude_mentions_then_the_bot_reply_become_events() {
    let fake = FakeTransport::new();
    quiet(&fake);
    let mine = note(
        4001,
        "riley",
        "Hey @claude, can you add a test?",
        "2026-12-16T09:00:00Z",
    );
    let theirs = note(4002, "sam", "@claude me too", "2026-12-16T09:01:00Z");
    let reply = note(
        4003,
        "claude",
        "Added `refresh.test.ts`.",
        "2026-12-16T09:05:00Z",
    );
    let first = serde_json::json!([mine, theirs]).to_string();
    let second = serde_json::json!([mine, theirs, reply]).to_string();
    fake.on(
        Method::Get,
        P42,
        mr42_with(|m| m["head_pipeline"]["status"] = "success".into()),
    )
    .on(Method::Get, &format!("{P42}/approvals"), json(200, "{}"))
    .on(
        Method::Get,
        &format!("{P42}/discussions?per_page=100"),
        json(200, &first),
    )
    .on(
        Method::Get,
        &format!("{P42}/discussions?per_page=100"),
        json(200, &second),
    );
    let gl = provider(&fake);
    let claude = |evs: Vec<IntegrationEvent>| -> Vec<EventKind> {
        kinds(&evs)
            .into_iter()
            .filter(|k| {
                matches!(
                    k,
                    EventKind::ClaudeMention { .. } | EventKind::ClaudeAnswered { .. }
                )
            })
            .collect()
    };
    let url =
        |id: u64| format!("https://gitlab.com/acme/platform/web/-/merge_requests/42#note_{id}");
    assert_eq!(
        claude(gl.poll(&hot42()).await.unwrap()),
        vec![EventKind::ClaudeMention {
            comment_id: "4001".into(),
            author: "riley".into(),
            excerpt: "Hey @claude, can you add a test?".into(),
            url: url(4001),
        }],
        "only my own @claude"
    );
    assert_eq!(
        claude(gl.poll(&hot42()).await.unwrap()),
        vec![EventKind::ClaudeAnswered {
            comment_id: "4001".into(),
            author: "claude".into(),
            excerpt: "Added `refresh.test.ts`.".into(),
            url: url(4003),
            body: "Added `refresh.test.ts`.".into(),
        }]
    );
}

#[tokio::test]
async fn one_failing_mr_does_not_stop_the_round() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(Method::Get, P7, json(403, r#"{"message":"403 Forbidden"}"#))
        .on(Method::Get, P42, ok("mr_42"))
        .on(Method::Get, &format!("{P42}/approvals"), ok("approvals_42"))
        .on(
            Method::Get,
            &format!("{P42}/discussions?per_page=100"),
            ok("discussions_42"),
        )
        .on(Method::Get, JOBS_FAILED, ok("jobs_failed_901"));
    let gl = provider(&fake);
    let tracked = Tracked {
        hot_prs: vec![pr("acme/api", 7), web42()],
        ..Default::default()
    };
    let evs = gl.poll(&tracked).await.unwrap();
    let web = EntityRef::Pr(web42());
    assert!(
        evs.iter().any(|e| e.target == web),
        "the next MR is still read"
    );
    assert_eq!(fake.count(Method::Get, TODOS), 1, "to-dos still run");
}

#[tokio::test(start_paused = true)]
async fn discussions_past_the_first_page_are_read() {
    let fake = FakeTransport::new();
    quiet(&fake);
    let first = format!("{P42}/discussions?per_page=100");
    let second = format!("{P42}/discussions?per_page=100&page=2");
    let late = serde_json::json!([{ "id": "d9late", "individual_note": false, "notes": [
        { "id": 3901, "type": "DiffNote", "body": "Last one", "author": { "username": "kim" },
          "created_at": "2026-12-16T09:00:00Z", "system": false, "resolvable": true, "resolved": false }
    ]}]);
    let link = format!("<{second}>; rel=\"next\"");
    fake.on(Method::Get, P42, ok("mr_42"))
        .on(Method::Get, &format!("{P42}/approvals"), ok("approvals_42"))
        .on(
            Method::Get,
            &first,
            with(ok("discussions_42"), "Link", &link),
        )
        .on(Method::Get, &second, json(200, &late.to_string()))
        .on(Method::Get, JOBS_FAILED, ok("jobs_failed_901"));
    let p = provider(&fake);

    let evs = p.poll(&hot42()).await.unwrap();

    assert_eq!(fake.count(Method::Get, &second), 1);
    assert!(evs.iter().any(|e| matches!(&e.kind,
        EventKind::ReviewThread { thread_id, .. } if thread_id == "d9late")));
}

#[tokio::test(start_paused = true)]
async fn my_claude_mentions_on_issues_then_the_bot_reply_become_events() {
    let issue_note = |id: u64, who: &str, body: &str, at: &str| {
        serde_json::json!({ "id": id, "body": body, "author": { "username": who },
            "created_at": at, "system": false })
    };
    const ISSUE: &str = "https://gitlab.com/acme/platform/web/-/issues/5";
    let notes =
        format!("{API}/projects/acme%2Fplatform%2Fweb/issues/5/notes?sort=asc&per_page=100");
    let fake = FakeTransport::new();
    fake.on(Method::Get, &format!("{API}/user"), ok("user"))
        .on(Method::Get, TODOS, json(200, "[]"))
        .on(Method::Get, REVIEW, json(200, "[]"))
        .on(Method::Get, AUTHORED, json(200, "[]"));
    let events = serde_json::json!([
        { "project_id": 77, "note": { "body": "@claude why does it loop?", "noteable_type": "Issue", "noteable_iid": 5 } },
        { "project_id": 77, "note": { "body": "@claude on an MR", "noteable_type": "MergeRequest", "noteable_iid": 42 } },
        { "project_id": 77, "note": { "body": "no mention here", "noteable_type": "Issue", "noteable_iid": 6 } }
    ]);
    fake.on(Method::Get, EVENTS, json(200, &events.to_string()))
        .on(
            Method::Get,
            &format!("{API}/projects/77/issues/5"),
            json(200, &serde_json::json!({ "web_url": ISSUE }).to_string()),
        );
    let old = [
        issue_note(10, "riley", "@claude old question", "2026-12-16T08:00:00Z"),
        issue_note(11, "claude", "Old answer", "2026-12-16T08:01:00Z"),
    ];
    let mine = issue_note(
        12,
        "riley",
        "@claude why does it loop?",
        "2026-12-16T09:00:00Z",
    );
    let theirs = issue_note(13, "sam", "@claude me too", "2026-12-16T09:01:00Z");
    let answer = issue_note(
        14,
        "claude",
        "The redirect drops state.",
        "2026-12-16T09:03:00Z",
    );
    let first = serde_json::json!([old[0], old[1], mine, theirs]);
    let second = serde_json::json!([old[0], old[1], mine, theirs, answer]);
    fake.on(Method::Get, &notes, json(200, &first.to_string()))
        .on(Method::Get, &notes, json(200, &second.to_string()));
    let gl = provider(&fake);

    let evs = gl.poll(&Tracked::default()).await.unwrap();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].target, EntityRef::Url(ISSUE.into()));
    assert!(
        matches!(&evs[0].kind, EventKind::ClaudeMention { comment_id, url, .. }
            if comment_id == "12" && url == &format!("{ISSUE}#note_12")),
        "only my open mention; the answered one is history and sam's is not mine"
    );
    assert_eq!(
        fake.count(Method::Get, &format!("{API}/projects/77/issues/6")),
        0
    );

    // The row now follows the issue, so it is read without the events call.
    let t = Tracked {
        issues: vec![ISSUE.into()],
        ..Default::default()
    };
    let evs = gl.poll(&t).await.unwrap();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert!(matches!(
        &evs[0].kind,
        EventKind::ClaudeAnswered { comment_id, excerpt, .. }
            if comment_id == "12" && excerpt == "The redirect drops state."
    ));
    assert_eq!(
        fake.count(Method::Get, EVENTS),
        1,
        "events wait for discovery"
    );
    assert!(
        gl.poll(&t).await.unwrap().is_empty(),
        "nothing is sent twice"
    );
}

#[test]
fn issue_urls_parse_with_sub_paths_and_anchors() {
    let fake = FakeTransport::new();
    let p = provider(&fake);
    assert_eq!(
        p.issue_of("https://gitlab.com/acme/platform/web/-/issues/5#note_9"),
        Some(("acme/platform/web".into(), 5))
    );
    assert_eq!(
        p.issue_of("https://gitlab.com/acme/web/-/merge_requests/5"),
        None
    );
    assert_eq!(p.issue_of("https://github.com/acme/web/issues/5"), None);
}

#[tokio::test(start_paused = true)]
async fn refresh_pr_polls_only_that_mr_now() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(Method::Get, P42, ok("mr_42"))
        .on(Method::Get, &format!("{P42}/approvals"), ok("approvals_42"))
        .on(
            Method::Get,
            &format!("{P42}/discussions?per_page=100"),
            ok("discussions_42"),
        )
        .on(Method::Get, JOBS_FAILED, ok("jobs_failed_901"));
    let p = provider(&fake);

    let evs = p.refresh_pr(&web42()).await.unwrap();

    assert!(!evs.is_empty());
    assert_eq!(fake.count(Method::Get, P42), 1);
    assert_eq!(fake.count(Method::Get, TODOS), 0, "no to-dos or discovery");
    assert_eq!(fake.count(Method::Get, EVENTS), 0);
}

#[tokio::test(start_paused = true)]
async fn an_issue_i_cannot_read_never_fails_the_round() {
    const ISSUE: &str = "https://gitlab.com/acme/platform/web/-/issues/5";
    let notes =
        format!("{API}/projects/acme%2Fplatform%2Fweb/issues/5/notes?sort=asc&per_page=100");
    let fake = FakeTransport::new();
    fake.on(Method::Get, &format!("{API}/user"), ok("user"))
        .on(Method::Get, TODOS, json(200, "[]"))
        .on(Method::Get, REVIEW, json(200, "[]"))
        .on(Method::Get, AUTHORED, json(200, "[]"));
    let events = serde_json::json!([
        { "project_id": 77, "note": { "body": "@claude a", "noteable_type": "Issue", "noteable_iid": 5 } },
        { "project_id": 77, "note": { "body": "@claude b", "noteable_type": "Issue", "noteable_iid": 6 } }
    ]);
    fake.on(Method::Get, EVENTS, json(200, &events.to_string()))
        .on(
            Method::Get,
            &format!("{API}/projects/77/issues/5"),
            json(200, &serde_json::json!({ "web_url": ISSUE }).to_string()),
        )
        .on(
            Method::Get,
            &format!("{API}/projects/77/issues/6"),
            json(403, r#"{"message":"403 Forbidden"}"#),
        )
        .on(
            Method::Get,
            &notes,
            json(403, r#"{"message":"403 Forbidden"}"#),
        );
    let gl = provider(&fake);
    let evs = gl.poll(&Tracked::default()).await.unwrap();
    assert!(evs.is_empty(), "{evs:?}");
}

#[tokio::test]
async fn a_thread_id_cannot_lead_to_another_merge_request() {
    for bad in [
        "../../43/discussions/6a9c1750",
        "..",
        "",
        "a/b",
        "a?b",
        "a#b",
        "%2e%2e",
    ] {
        let (pr, thread) = (web42(), bad.to_owned());
        for action in [
            ProviderAction::Reply {
                pr: pr.clone(),
                thread_id: Some(thread.clone()),
                body: "x".into(),
            },
            ProviderAction::ResolveThread {
                pr: pr.clone(),
                thread_id: thread.clone(),
                body: "x".into(),
            },
        ] {
            let fake = FakeTransport::new();
            let err = provider(&fake).act(action).await.unwrap_err().to_string();
            assert!(err.contains("not a discussion id"), "{bad}: {err}");
            assert!(fake.requests().is_empty(), "{bad}");
        }
    }
}

#[tokio::test]
async fn resolve_thread_adds_a_note_then_resolves_the_discussion() {
    let fake = FakeTransport::new();
    let d = format!("{P42}/discussions/6a9c1750");
    fake.on(
        Method::Post,
        &format!("{d}/notes"),
        json(201, r#"{"id":1}"#),
    )
    .on(
        Method::Put,
        &format!("{d}?resolved=true"),
        json(200, r#"{"id":"6a9c1750"}"#),
    );
    provider(&fake)
        .act(ProviderAction::ResolveThread {
            pr: web42(),
            thread_id: "6a9c1750".into(),
            body: "Fixed.".into(),
        })
        .await
        .unwrap();
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2);
    let body: serde_json::Value = serde_json::from_slice(reqs[0].body.as_ref().unwrap()).unwrap();
    assert_eq!(body, serde_json::json!({ "body": "Fixed." }));
    assert_eq!(reqs[1].url, format!("{d}?resolved=true"));
}

fn thread_note(id: u64, user: &str, body: &str, at: &str) -> Value {
    serde_json::json!({"id": id, "type": "DiffNote", "body": body, "author": {"username": user},
        "created_at": at, "system": false, "resolvable": true, "resolved": false})
}

#[tokio::test]
async fn my_approval_removed_by_a_push_and_my_thread_answered_on_someone_elses_mr() {
    let fake = FakeTransport::new();
    quiet(&fake);
    let mine = thread_note(
        5001,
        "riley",
        "Rename this to retry_after",
        "2026-12-16T09:00:00Z",
    );
    let reply = thread_note(5002, "sam", "Renamed", "2026-12-16T09:30:00Z");
    let open = serde_json::json!([{"id": "dmine", "individual_note": false, "notes": [mine]}]);
    let answered =
        serde_json::json!([{"id": "dmine", "individual_note": false, "notes": [mine, reply]}]);
    let sams = || {
        mr42_with(|m| {
            m["author"] = serde_json::json!({"id": 9, "username": "sam"});
            m["head_pipeline"]["status"] = "success".into();
        })
    };
    fake.on(Method::Get, P42, sams())
        .on(Method::Get, P42, sams())
        .on(
            Method::Get,
            &format!("{P42}/approvals"),
            approved_by("riley"),
        )
        .on(Method::Get, &format!("{P42}/approvals"), ok("approvals_42"))
        .on(
            Method::Get,
            &format!("{P42}/discussions?per_page=100"),
            json(200, &open.to_string()),
        )
        .on(
            Method::Get,
            &format!("{P42}/discussions?per_page=100"),
            json(200, &answered.to_string()),
        );
    let gl = provider(&fake);
    let mine_only = |evs: Vec<IntegrationEvent>| -> Vec<EventKind> {
        evs.into_iter()
            .map(|e| e.kind)
            .filter(|k| {
                matches!(
                    k,
                    EventKind::MyApprovalReset { .. }
                        | EventKind::MyApproved { .. }
                        | EventKind::MyReviewComment { .. }
                        | EventKind::MyCommentAnswered { .. }
                )
            })
            .collect()
    };
    let first = mine_only(gl.poll(&hot42()).await.unwrap());
    assert!(
        matches!(
            &first[..],
            [EventKind::MyReviewComment { thread_id, wants_change: true, .. }] if thread_id == "dmine"
        ),
        "{first:?}"
    );
    let second = mine_only(gl.poll(&hot42()).await.unwrap());
    assert_eq!(second.len(), 2, "{second:?}");
    assert!(matches!(&second[0], EventKind::MyApprovalReset { .. }));
    assert!(matches!(
        &second[1],
        EventKind::MyCommentAnswered { reply_id, author, .. } if reply_id == "5002" && author == "sam"
    ));
}

#[tokio::test]
async fn a_reply_without_a_clear_answer_says_that_it_may_be_posted() {
    let d = format!("{P42}/discussions/6a9c1750");
    let (notes, resolve) = (format!("{d}/notes"), format!("{d}?resolved=true"));
    for (note, put, maybe) in [
        (502, 200, true),
        (403, 200, false),
        // The note is on the thread, and only the resolve was refused.
        (201, 403, true),
    ] {
        let fake = FakeTransport::new();
        fake.on(Method::Post, &notes, json(note, "{}"))
            .on(Method::Put, &resolve, json(put, "{}"));
        let action = ProviderAction::ResolveThread {
            pr: web42(),
            thread_id: "6a9c1750".into(),
            body: "Fixed.".into(),
        };
        let e = provider(&fake).act(action).await.unwrap_err();
        let says = matches!(e, ProviderError::MaybePosted(_));
        assert_eq!(says, maybe, "{note} {put}: {e}");
    }
}

#[tokio::test]
async fn which_failed_jobs_are_required_comes_from_the_merge_status() {
    for (status, build) in [
        ("ci_must_pass", Some(true)),
        ("ci_still_running", Some(true)),
        ("security_policy_pipeline_check", Some(true)),
        ("mergeable", Some(false)),
        ("not_approved", None),
    ] {
        let fake = FakeTransport::new();
        let mr = mr42_with(|m| m["detailed_merge_status"] = status.into());
        fake.on(Method::Get, P42, mr)
            .on(Method::Get, JOBS_ALL, ok("jobs_failed_901"));
        let got = provider(&fake).required_checks(&web42()).await.unwrap();
        assert_eq!(got.get("unit-tests").copied(), build, "{status}");
        // `allow_failure: true` in the pipeline.
        assert_eq!(got.get("e2e-nightly"), Some(&false), "{status}");
    }
}
