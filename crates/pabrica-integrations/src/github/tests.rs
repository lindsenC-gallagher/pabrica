//! GitHub provider tests against recorded fixtures and a fake transport. No network.

use std::sync::Arc;
use std::time::Duration;

use pabrica_core::{
    CheckRollup, EntityRef, EventKind, MergeMethod, Mergeable, PrRef, PrSize, PrState, RemoteState,
    ReviewDecision,
};
use serde_json::Value;

use super::*;
use crate::http::testing::{FakeTransport, json, not_modified, with};
use crate::http::{MemoryCache, Method};
use crate::provider::MemorySnapshots;

const API: &str = "https://api.github.com";
const GQL: &str = "https://api.github.com/graphql";
const NOTIFS: &str = "https://api.github.com/notifications?participating=true";
const REVIEW: &str = "https://api.github.com/search/issues?q=is%3Aopen+is%3Apr+archived%3Afalse+review-requested%3A%40me&per_page=50";
const AUTHORED: &str = "https://api.github.com/search/issues?q=is%3Aopen+is%3Apr+archived%3Afalse+author%3A%40me&per_page=50";
const ISSUES: &str = "https://api.github.com/search/issues?q=is%3Aissue+is%3Aopen+archived%3Afalse+commenter%3A%40me&per_page=20&sort=updated&order=desc";

fn fixture(name: &str) -> &'static str {
    match name {
        "user" => include_str!("fixtures/user.json"),
        "poll_batch" => include_str!("fixtures/poll_batch.json"),
        "notifications" => include_str!("fixtures/notifications.json"),
        "comment_111" => include_str!("fixtures/comment_111.json"),
        "comment_222" => include_str!("fixtures/comment_222.json"),
        "comment_333" => include_str!("fixtures/comment_333.json"),
        "search_review_requested" => include_str!("fixtures/search_review_requested.json"),
        "search_authored" => include_str!("fixtures/search_authored.json"),
        "detail" => include_str!("fixtures/detail.json"),
        "pull_draft" => include_str!("fixtures/pull_draft.json"),
        "mark_ready" => include_str!("fixtures/mark_ready.json"),
        "merge" => include_str!("fixtures/merge.json"),
        "copilot_review" => include_str!("fixtures/copilot_review.json"),
        "resolve_thread" => include_str!("fixtures/resolve_thread.json"),
        other => panic!("no fixture {other}"),
    }
}

fn ok(name: &str) -> crate::http::HttpResponse {
    json(200, fixture(name))
}

fn pr(repo: &str, number: u64) -> PrRef {
    PrRef {
        provider: "github:github.com".into(),
        repo: repo.into(),
        number,
    }
}

fn provider(fake: &Arc<FakeTransport>) -> GithubProvider {
    let cfg = GithubConfig::new("github:github.com", "github.com");
    let client =
        GithubProvider::client(&cfg, fake.clone(), "ghp_test", Arc::new(MemoryCache::new()));
    GithubProvider::new(cfg, client, Arc::new(MemorySnapshots::default()))
}

/// Notifications and discovery answer with nothing.
fn quiet(fake: &FakeTransport) {
    fake.on(Method::Get, &format!("{API}/user"), ok("user"))
        .on(Method::Get, NOTIFS, json(200, "[]"))
        .on(Method::Get, REVIEW, json(200, r#"{"items":[]}"#))
        .on(Method::Get, AUTHORED, json(200, r#"{"items":[]}"#))
        .on(Method::Get, ISSUES, json(200, r#"{"items":[]}"#));
}

fn tracked() -> Tracked {
    Tracked {
        hot_prs: vec![pr("acme/web", 12)],
        cold_prs: vec![pr("acme/api", 3), pr("acme/gone", 1)],
        work_items: vec![],
        issues: vec![],
    }
}

fn kinds(evs: &[IntegrationEvent]) -> Vec<EventKind> {
    evs.iter().map(|e| e.kind.clone()).collect()
}

/// The p0 PR of the batch fixture, edited by `f`, as a one-PR batch response.
fn p0_with(f: impl FnOnce(&mut Value)) -> crate::http::HttpResponse {
    let mut v: Value = serde_json::from_str(fixture("poll_batch")).unwrap();
    let mut p0 = v["data"]["p0"].take();
    f(&mut p0["pullRequest"]);
    json(
        200,
        &serde_json::json!({ "data": { "p0": p0 } }).to_string(),
    )
}

#[tokio::test(start_paused = true)]
async fn first_poll_reports_conditions_threads_mentions_and_discovery() {
    let fake = FakeTransport::new();
    fake.on(Method::Get, &format!("{API}/user"), ok("user"))
        .on(Method::Post, GQL, ok("poll_batch"))
        .on(
            Method::Get,
            NOTIFS,
            with(
                ok("notifications"),
                "Last-Modified",
                "Wed, 16 Dec 2026 09:20:00 GMT",
            ),
        )
        .on(Method::Get, NOTIFS, not_modified())
        .on(
            Method::Get,
            &format!("{API}/repos/acme/web/issues/comments/111"),
            ok("comment_111"),
        )
        .on(
            Method::Get,
            &format!("{API}/repos/acme/ops/issues/comments/222"),
            ok("comment_222"),
        )
        .on(
            Method::Get,
            &format!("{API}/repos/acme/web/issues/comments/333"),
            ok("comment_333"),
        )
        .on(Method::Get, REVIEW, ok("search_review_requested"))
        .on(Method::Get, AUTHORED, ok("search_authored"))
        .on(Method::Get, ISSUES, json(200, r#"{"items":[]}"#));
    let gh = provider(&fake);

    let evs = gh.poll(&tracked()).await.unwrap();
    let web = EntityRef::Pr(pr("acme/web", 12));
    let got: Vec<(String, EventKind)> = evs
        .iter()
        .map(|e| (e.target.key(), e.kind.clone()))
        .collect();
    let k = |t: &EntityRef, kind: EventKind| (t.key(), kind);
    let expected = vec![
        k(
            &web,
            EventKind::TestsFailed {
                head_sha: "a1b2c3d".into(),
                checks: vec!["unit-tests".into()],
            },
        ),
        k(
            &web,
            EventKind::CiFailed {
                head_sha: "a1b2c3d".into(),
                checks: vec!["ci/lint".into()],
            },
        ),
        k(
            &web,
            EventKind::ReviewThread {
                thread_id: "PRRT_bot1".into(),
                author: "copilot-pull-request-reviewer".into(),
                is_bot: true,
                excerpt: "Consider handling the null case here.".into(),
                url: "https://github.com/acme/web/pull/12#discussion_r1".into(),
            },
        ),
        k(
            &web,
            EventKind::ReviewThread {
                thread_id: "PRRT_sam1".into(),
                author: "sam".into(),
                is_bot: false,
                excerpt: "Why redirect twice?".into(),
                url: "https://github.com/acme/web/pull/12#discussion_r2".into(),
            },
        ),
        k(&EntityRef::Pr(pr("acme/api", 3)), EventKind::PrMerged),
        k(
            &web,
            EventKind::Mention {
                author: "sam".into(),
                excerpt: "@octo-me can you check the redirect loop before we ship?".into(),
                url: "https://github.com/acme/web/pull/12#issuecomment-111".into(),
            },
        ),
        k(
            &EntityRef::Url("https://github.com/acme/ops/issues/5#issuecomment-222".into()),
            EventKind::Mention {
                author: "kim".into(),
                excerpt: "@acme/oncall please review the timeline".into(),
                url: "https://github.com/acme/ops/issues/5#issuecomment-222".into(),
            },
        ),
        k(
            &EntityRef::Pr(pr("acme/api", 77)),
            EventKind::ReviewRequested,
        ),
        k(
            &EntityRef::Pr(pr("acme/web", 15)),
            EventKind::PrOpened { draft: true },
        ),
    ];
    assert_eq!(got, expected);
    assert!(
        evs.iter()
            .any(|e| e.key == "github:github.com/acme/web#12:thread:PRRT_sam1")
    );

    // AC 3: identical polls yield nothing, including a 304 on notifications and a repeat search.
    assert!(gh.poll(&tracked()).await.unwrap().is_empty());
    tokio::time::advance(Duration::from_secs(61)).await;
    assert!(gh.poll(&tracked()).await.unwrap().is_empty());
    assert_eq!(fake.count(Method::Get, NOTIFS), 2);
    tokio::time::advance(Duration::from_secs(300)).await;
    assert!(gh.poll(&tracked()).await.unwrap().is_empty());
    assert_eq!(fake.count(Method::Get, REVIEW), 2);
    assert_eq!(
        fake.count(Method::Get, &format!("{API}/user")),
        1,
        "identity is cached"
    );
}

#[tokio::test(start_paused = true)]
async fn cold_prs_wait_for_their_interval() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(Method::Post, GQL, ok("poll_batch"));
    let gh = provider(&fake);
    gh.poll(&tracked()).await.unwrap();
    gh.poll(&tracked()).await.unwrap();
    let bodies: Vec<String> = fake
        .requests()
        .iter()
        .filter(|r| r.url == GQL)
        .map(|r| String::from_utf8(r.body.clone().unwrap()).unwrap())
        .collect();
    assert!(bodies[0].contains("acme") && bodies[0].contains("p2:"));
    assert!(
        !bodies[1].contains("p1:"),
        "second round polls only the hot PR"
    );
    gh.make_all_due();
    gh.poll(&tracked()).await.unwrap();
    let last = fake
        .requests()
        .iter()
        .rfind(|r| {
            r.url == GQL
                && r.body
                    .as_ref()
                    .is_some_and(|b| b.windows(3).any(|w| w == b"p0:"))
        })
        .map(|r| String::from_utf8(r.body.clone().unwrap()).unwrap())
        .unwrap();
    assert!(last.contains("p1:"), "refresh all polls the cold PRs too");
}

#[tokio::test]
async fn transitions_through_ready_approved_green_and_merged() {
    let fake = FakeTransport::new();
    quiet(&fake);
    let quiet_pr = |p: &mut Value| {
        p["reviewThreads"]["nodes"] = serde_json::json!([]);
    };
    fake.on(
        Method::Post,
        GQL,
        p0_with(|p| {
            quiet_pr(p);
            p["isDraft"] = true.into();
            p["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"] = "PENDING".into();
        }),
    )
    .on(
        Method::Post,
        GQL,
        p0_with(|p| {
            quiet_pr(p);
            p["reviewDecision"] = "APPROVED".into();
            p["mergeStateStatus"] = "CLEAN".into();
            p["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"] = "SUCCESS".into();
        }),
    )
    .on(
        Method::Post,
        GQL,
        p0_with(|p| {
            quiet_pr(p);
            p["headRefOid"] = "b2c3d4e".into();
            p["mergeable"] = "CONFLICTING".into();
            p["mergeStateStatus"] = "DIRTY".into();
            p["reviewDecision"] = "APPROVED".into();
            p["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"] = "SUCCESS".into();
        }),
    )
    .on(
        Method::Post,
        GQL,
        p0_with(|p| {
            quiet_pr(p);
            p["state"] = "MERGED".into();
        }),
    );
    let gh = provider(&fake);
    let t = Tracked {
        hot_prs: vec![pr("acme/web", 12)],
        ..Default::default()
    };
    assert!(
        gh.poll(&t).await.unwrap().is_empty(),
        "draft and pending: nothing standing"
    );
    assert_eq!(
        kinds(&gh.poll(&t).await.unwrap()),
        vec![
            EventKind::PrReady,
            EventKind::PrApproved { approvers: vec![] },
            EventKind::CiPassed {
                head_sha: "a1b2c3d".into()
            },
            EventKind::PrMergeReady {
                head_sha: "a1b2c3d".into()
            },
        ]
    );
    assert_eq!(
        kinds(&gh.poll(&t).await.unwrap()),
        vec![
            EventKind::CiPassed {
                head_sha: "b2c3d4e".into()
            },
            EventKind::MergeConflict {
                head_sha: "b2c3d4e".into()
            },
        ]
    );
    assert_eq!(
        kinds(&gh.poll(&t).await.unwrap()),
        vec![EventKind::PrMerged]
    );
}

fn gql_comment(id: &str, login: &str, kind: &str, body: &str, at: &str) -> Value {
    serde_json::json!({
        "id": id,
        "author": {"login": login, "__typename": kind},
        "body": body,
        "url": format!("https://github.com/acme/web/pull/12#issuecomment-{id}"),
        "createdAt": at,
    })
}

#[tokio::test]
async fn my_claude_mentions_then_the_bot_reply_become_events() {
    let fake = FakeTransport::new();
    quiet(&fake);
    let mine = gql_comment(
        "IC_1",
        "octo-me",
        "User",
        "@Claude why does login loop?",
        "2026-12-16T09:00:00Z",
    );
    let theirs = gql_comment(
        "IC_2",
        "sam",
        "User",
        "@claude me too",
        "2026-12-16T09:01:00Z",
    );
    let working = gql_comment(
        "IC_3",
        "claude",
        "Bot",
        "Claude Code is working…",
        "2026-12-16T09:02:00Z",
    );
    let first = (mine.clone(), theirs.clone(), working.clone());
    fake.on(
        Method::Post,
        GQL,
        p0_with(move |p| {
            p["reviewThreads"]["nodes"] = serde_json::json!([]);
            p["comments"]["nodes"] = serde_json::json!([first.0, first.1, first.2]);
        }),
    )
    .on(
        Method::Post,
        GQL,
        p0_with(move |p| {
            p["reviewThreads"]["nodes"] = serde_json::json!([]);
            p["comments"]["nodes"] = serde_json::json!([mine, theirs]);
            // The bot edited its working comment into the answer, and it came as a review.
            p["reviews"]["nodes"] = serde_json::json!([gql_comment(
                "IC_3",
                "claude",
                "Bot",
                "The redirect drops the state param.",
                "2026-12-16T09:02:00Z",
            )]);
        }),
    );
    let gh = provider(&fake);
    let t = Tracked {
        hot_prs: vec![pr("acme/web", 12)],
        ..Default::default()
    };
    let claude = |evs: Vec<IntegrationEvent>| -> Vec<EventKind> {
        evs.into_iter()
            .map(|e| e.kind)
            .filter(|k| {
                matches!(
                    k,
                    EventKind::ClaudeMention { .. } | EventKind::ClaudeAnswered { .. }
                )
            })
            .collect()
    };
    assert_eq!(
        claude(gh.poll(&t).await.unwrap()),
        vec![EventKind::ClaudeMention {
            comment_id: "IC_1".into(),
            author: "octo-me".into(),
            excerpt: "@Claude why does login loop?".into(),
            url: "https://github.com/acme/web/pull/12#issuecomment-IC_1".into(),
        }],
        "only my mention; the working comment is not an answer"
    );
    assert_eq!(
        claude(gh.poll(&t).await.unwrap()),
        vec![EventKind::ClaudeAnswered {
            comment_id: "IC_1".into(),
            author: "claude[bot]".into(),
            excerpt: "The redirect drops the state param.".into(),
            url: "https://github.com/acme/web/pull/12#issuecomment-IC_3".into(),
            body: "The redirect drops the state param.".into(),
        }],
        "the mention is not sent twice"
    );
    let asked = fake.requests().iter().filter(|r| r.url == GQL).all(|r| {
        String::from_utf8_lossy(r.body.as_deref().unwrap_or_default()).contains("reviews(last: 20)")
    });
    assert!(asked, "the poll asks for review bodies");
}

#[tokio::test]
async fn events_survive_a_round_that_fails_later() {
    let fake = FakeTransport::new();
    fake.on(Method::Get, &format!("{API}/user"), ok("user"))
        .on(Method::Post, GQL, ok("poll_batch"))
        .on(Method::Get, NOTIFS, json(502, "bad gateway"))
        .on(Method::Get, NOTIFS, json(200, "[]"))
        .on(Method::Get, REVIEW, json(200, r#"{"items":[]}"#))
        .on(Method::Get, AUTHORED, json(200, r#"{"items":[]}"#))
        .on(Method::Get, ISSUES, json(200, r#"{"items":[]}"#));
    let gh = provider(&fake);
    let err = gh.poll(&tracked()).await.unwrap_err();
    assert!(matches!(err, ProviderError::Http(_)));
    let evs = gh.poll(&tracked()).await.unwrap();
    assert!(evs.iter().any(|e| e.kind == EventKind::PrMerged));
    assert_eq!(
        evs.iter()
            .filter(|e| matches!(e.kind, EventKind::ReviewThread { .. }))
            .count(),
        2
    );
}

#[tokio::test]
async fn secondary_rate_limit_pauses_the_provider() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(
        Method::Post,
        GQL,
        with(
            json(403, r#"{"message":"secondary rate limit"}"#),
            "Retry-After",
            "90",
        ),
    );
    let gh = provider(&fake);
    assert!(matches!(
        gh.poll(&tracked()).await,
        Err(ProviderError::RateLimited)
    ));
    assert!(gh.rate().paused_until.is_some());
    assert!(matches!(
        gh.poll(&tracked()).await,
        Err(ProviderError::RateLimited)
    ));
    assert_eq!(
        fake.count(Method::Post, GQL),
        1,
        "nothing sent while paused"
    );
}

#[tokio::test]
async fn bad_token_is_an_auth_error() {
    let fake = FakeTransport::new();
    fake.on(
        Method::Get,
        &format!("{API}/user"),
        json(401, r#"{"message":"Bad credentials"}"#),
    );
    let gh = provider(&fake);
    assert!(matches!(gh.identity().await, Err(ProviderError::Auth)));
    assert!(matches!(
        gh.poll(&tracked()).await,
        Err(ProviderError::Auth)
    ));
}

#[tokio::test]
async fn pr_detail_has_everything_the_pane_needs_and_caches() {
    let fake = FakeTransport::new();
    fake.on(Method::Post, GQL, ok("detail"));
    let gh = provider(&fake);
    let p = pr("acme/web", 12);

    let d = gh.pr_detail(&p, false).await.unwrap();
    assert!(!d.from_cache);
    assert_eq!(d.snapshot.title, "Fix login redirect");
    assert!(d.snapshot.draft);
    assert_eq!(d.snapshot.state, PrState::Open);
    assert_eq!(d.snapshot.mergeable, Mergeable::Conflict);
    assert_eq!(d.snapshot.review, ReviewDecision::ChangesRequested);
    assert_eq!(d.snapshot.checks, CheckRollup::Pending);
    assert_eq!(d.snapshot.open_threads, 1);
    assert_eq!(d.author, "octo-me");
    assert!(d.body_md.contains("**expired**"));
    assert_eq!(d.labels, vec!["bug", "auth"]);
    assert_eq!(
        d.size,
        Some(PrSize {
            additions: 40,
            deletions: 12,
            changed_files: 3
        })
    );
    assert_eq!(d.team_reviewers, Some(vec!["web-core".to_owned()]));
    let checks: Vec<(&str, CheckRollup)> = d
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.state))
        .collect();
    assert_eq!(
        checks,
        vec![
            ("build", CheckRollup::Success),
            ("e2e", CheckRollup::Pending),
            ("ci/lint", CheckRollup::Success)
        ]
    );
    assert_eq!(d.checks[0].summary.as_deref(), Some("Built in 2m"));
    assert_eq!(d.threads.len(), 1);
    assert_eq!(d.threads[0].path.as_deref(), Some("src/login.ts"));
    assert_eq!(d.threads[0].comments.len(), 2);
    assert_eq!(d.comments[1].author, "ghost");

    let cached = gh.pr_detail(&p, false).await.unwrap();
    assert!(cached.from_cache);
    assert_eq!(cached.snapshot, d.snapshot);
    assert!(d.fetched_at.is_some() && cached.fetched_at >= d.fetched_at);
    assert_eq!(fake.count(Method::Post, GQL), 1);
    let fresh = gh.pr_detail(&p, true).await.unwrap();
    assert!(!fresh.from_cache);
    assert_eq!(fake.count(Method::Post, GQL), 2);

    let sent = String::from_utf8(fake.requests()[0].body.clone().unwrap()).unwrap();
    let sent: Value = serde_json::from_str(&sent).unwrap();
    assert_eq!(
        sent["variables"],
        serde_json::json!({"owner": "acme", "name": "web", "number": 12})
    );
}

#[tokio::test]
async fn mark_ready_uses_the_graphql_mutation() {
    let fake = FakeTransport::new();
    fake.on(
        Method::Get,
        &format!("{API}/repos/acme/web/pulls/12"),
        ok("pull_draft"),
    )
    .on(Method::Post, GQL, ok("mark_ready"));
    let gh = provider(&fake);
    gh.act(ProviderAction::MarkReady(pr("acme/web", 12)))
        .await
        .unwrap();
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2);
    let body: Value = serde_json::from_slice(reqs[1].body.as_ref().unwrap()).unwrap();
    assert!(
        body["query"]
            .as_str()
            .unwrap()
            .contains("markPullRequestReadyForReview")
    );
    assert_eq!(body["variables"]["id"], "PR_kwDOAbc12");
    assert_eq!(reqs[1].header("authorization"), Some("Bearer ghp_test"));
}

fn new_pr() -> crate::provider::NewPr {
    crate::provider::NewPr {
        repo: "acme/web".into(),
        head: "pabrica/fix-crash".into(),
        base: "main".into(),
        title: "Fix the crash".into(),
        body: "AB#7".into(),
        draft: true,
    }
}

#[tokio::test]
async fn create_pr_posts_a_draft() {
    let fake = FakeTransport::new();
    let url = format!("{API}/repos/acme/web/pulls");
    fake.on(Method::Post, &url, json(201, r#"{"number":31}"#));
    let made = provider(&fake).create_pr(&new_pr()).await.unwrap();
    assert_eq!(made, pr("acme/web", 31));
    let body: Value = serde_json::from_slice(fake.requests()[0].body.as_ref().unwrap()).unwrap();
    assert_eq!(body["draft"], true);
    assert_eq!(body["head"], "pabrica/fix-crash");
    assert_eq!(body["base"], "main");
}

#[tokio::test]
async fn create_pr_links_the_open_one_for_the_branch() {
    let fake = FakeTransport::new();
    let url = format!("{API}/repos/acme/web/pulls");
    fake.on(
        Method::Post,
        &url,
        json(422, r#"{"message":"A pull request already exists"}"#),
    )
    .on(
        Method::Get,
        &format!("{url}?state=open&head=acme:pabrica/fix-crash"),
        json(200, r#"[{"number":30}]"#),
    );
    let made = provider(&fake).create_pr(&new_pr()).await.unwrap();
    assert_eq!(made, pr("acme/web", 30));
}

const PR_BASE: &str =
    r#"{"data":{"repository":{"pullRequest":{"id":"PR_node12","baseRefName":"main"}}}}"#;

/// PR 12 targets `main`, which has a merge queue when `queue` is true.
fn base_branch(fake: &FakeTransport, queue: bool) {
    let mq = if queue { r#"{"id":"MQ_1"}"# } else { "null" };
    fake.on(Method::Post, GQL, json(200, PR_BASE)).on(
        Method::Post,
        GQL,
        json(
            200,
            &format!(r#"{{"data":{{"repository":{{"mergeQueue":{mq}}}}}}}"#),
        ),
    );
}

#[tokio::test]
async fn merge_puts_to_the_merge_endpoint() {
    let fake = FakeTransport::new();
    let url = format!("{API}/repos/acme/web/pulls/12/merge");
    base_branch(&fake, false);
    fake.on(Method::Put, &url, ok("merge"));
    let gh = provider(&fake);
    gh.act(ProviderAction::Merge {
        pr: pr("acme/web", 12),
        method: MergeMethod::Squash,
        sha: Some("abc123".into()),
    })
    .await
    .unwrap();
    let reqs = fake.requests();
    let req = reqs.iter().find(|r| r.method == Method::Put).unwrap();
    let body: Value = serde_json::from_slice(req.body.as_ref().unwrap()).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"merge_method": "squash", "sha": "abc123"})
    );

    let moved = FakeTransport::new();
    base_branch(&moved, false);
    moved.on(
        Method::Put,
        &url,
        json(409, r#"{"message":"Head branch was modified"}"#),
    );
    let err = provider(&moved)
        .act(ProviderAction::Merge {
            pr: pr("acme/web", 12),
            method: MergeMethod::Squash,
            sha: Some("abc123".into()),
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("head changed"));

    let refused = FakeTransport::new();
    base_branch(&refused, false);
    refused.on(
        Method::Put,
        &url,
        json(405, r#"{"message":"Pull Request is not mergeable"}"#),
    );
    let err = provider(&refused)
        .act(ProviderAction::Merge {
            pr: pr("acme/web", 12),
            method: MergeMethod::Merge,
            sha: None,
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not mergeable"));
}

#[tokio::test]
async fn search_returns_remote_hits() {
    let fake = FakeTransport::new();
    let url = format!("{API}/search/issues?q=dark+mode+is%3Apr&per_page=20");
    fake.on(Method::Get, &url, ok("search_authored"));
    let hits = provider(&fake).search("dark mode").await.unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[1].state, Some(RemoteState::Draft));
    assert_eq!(hits[1].subtitle.as_deref(), Some("acme/web#15"));
    assert_eq!(hits[1].target, EntityRef::Pr(pr("acme/web", 15)));
}

#[test]
fn enterprise_hosts_get_their_own_api_urls() {
    let c = GithubConfig::new("github:ghe.corp", "ghe.corp");
    assert_eq!(c.api_base, "https://ghe.corp/api/v3");
    assert_eq!(c.graphql_url, "https://ghe.corp/api/graphql");
    let c = GithubConfig::new("github:github.com", "github.com");
    assert_eq!(c.graphql_url, "https://api.github.com/graphql");
}

#[test]
fn excerpts_are_short_and_flat() {
    assert_eq!(excerpt("a\n\n b"), "a b");
    let long = "x".repeat(300);
    assert_eq!(excerpt(&long).chars().count(), 203);
}

fn issue_comment(id: u64, login: &str, body: &str, at: &str) -> Value {
    serde_json::json!({
        "id": id,
        "user": {"login": login},
        "body": body,
        "html_url": format!("https://github.com/acme/web/issues/5#issuecomment-{id}"),
        "created_at": at,
    })
}

#[tokio::test]
async fn my_claude_mentions_on_issues_then_the_bot_reply_become_events() {
    const ISSUE: &str = "https://github.com/acme/web/issues/5";
    let comments = format!("{API}/repos/acme/web/issues/5/comments?per_page=100");
    let fake = FakeTransport::new();
    fake.on(Method::Get, &format!("{API}/user"), ok("user"))
        .on(Method::Get, NOTIFS, json(200, "[]"))
        .on(Method::Get, REVIEW, json(200, r#"{"items":[]}"#))
        .on(Method::Get, AUTHORED, json(200, r#"{"items":[]}"#));
    let search = serde_json::json!({"items": [
        {"number": 5, "title": "Login loops", "html_url": ISSUE,
         "repository_url": "https://api.github.com/repos/acme/web", "state": "open",
         "updated_at": "2026-12-16T09:05:00Z"},
        {"number": 12, "title": "A PR", "html_url": "https://github.com/acme/web/pull/12",
         "repository_url": "https://api.github.com/repos/acme/web", "state": "open",
         "updated_at": "2026-12-16T09:05:00Z", "pull_request": {}},
    ]});
    fake.on(Method::Get, ISSUES, json(200, &search.to_string()));
    let old = [
        issue_comment(
            10,
            "octo-me",
            "@claude old question",
            "2026-12-16T08:00:00Z",
        ),
        issue_comment(11, "claude[bot]", "Old answer", "2026-12-16T08:01:00Z"),
    ];
    let mine = issue_comment(
        12,
        "octo-me",
        "@claude why does it loop?",
        "2026-12-16T09:00:00Z",
    );
    let theirs = issue_comment(13, "sam", "@claude me too", "2026-12-16T09:01:00Z");
    let answer = issue_comment(
        14,
        "claude[bot]",
        "The redirect drops state.",
        "2026-12-16T09:03:00Z",
    );
    let first = serde_json::json!([old[0], old[1], mine, theirs]);
    let second = serde_json::json!([old[0], old[1], mine, theirs, answer]);
    fake.on(Method::Get, &comments, json(200, &first.to_string()))
        .on(Method::Get, &comments, json(200, &second.to_string()));
    let gh = provider(&fake);

    let evs = gh.poll(&Tracked::default()).await.unwrap();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].target, EntityRef::Url(ISSUE.into()));
    assert!(
        matches!(&evs[0].kind, EventKind::ClaudeMention { comment_id, .. } if comment_id == "12"),
        "only my open mention; the answered one is history and sam's is not mine"
    );

    // The row now follows the issue, so it is read without a search.
    let t = Tracked {
        issues: vec![ISSUE.into()],
        ..Default::default()
    };
    let evs = gh.poll(&t).await.unwrap();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert!(matches!(
        &evs[0].kind,
        EventKind::ClaudeAnswered { comment_id, excerpt, .. }
            if comment_id == "12" && excerpt == "The redirect drops state."
    ));
    assert_eq!(
        fake.count(Method::Get, ISSUES),
        1,
        "the search waits for discovery"
    );
    assert!(
        gh.poll(&t).await.unwrap().is_empty(),
        "nothing is sent twice"
    );
}

#[tokio::test]
async fn a_failed_later_chunk_keeps_the_earlier_chunks_events() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(Method::Post, GQL, p0_with(|_| {}))
        .on(Method::Post, GQL, json(502, "bad gateway"))
        .on(Method::Post, GQL, p0_with(|_| {}));
    let mut gh = provider(&fake);
    gh.cfg.batch_size = 1;
    let t = Tracked {
        hot_prs: vec![pr("acme/web", 12), pr("acme/api", 3)],
        ..Default::default()
    };
    assert!(gh.poll(&t).await.is_err());
    let evs = gh.poll(&t).await.unwrap();
    let web = EntityRef::Pr(pr("acme/web", 12));
    assert!(
        evs.iter().any(|e| e.target == web),
        "the first chunk's events come with the next round: {evs:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn threads_and_checks_past_the_first_page_are_read() {
    let fake = FakeTransport::new();
    quiet(&fake);
    let batch = p0_with(|p| {
        p["reviewThreads"]["pageInfo"] =
            serde_json::json!({ "hasNextPage": true, "endCursor": "T1" });
        p["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["pageInfo"] =
            serde_json::json!({ "hasNextPage": true, "endCursor": "C1" });
    });
    let threads = serde_json::json!({ "data": { "repository": { "pullRequest": {
        "reviewThreads": { "pageInfo": { "hasNextPage": false, "endCursor": "T2" }, "nodes": [
            { "id": "PRRT_late", "isResolved": false, "path": "src/z.ts", "line": 9,
              "comments": { "nodes": [{ "id": "PRRC_late", "author": { "login": "kim", "__typename": "User" },
                "body": "One more thing", "url": "https://github.com/acme/web/pull/12#discussion_r9",
                "createdAt": "2026-12-16T09:20:00Z" }] } }
        ] } } } } });
    let checks = serde_json::json!({ "data": { "repository": { "pullRequest": {
        "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "FAILURE",
            "contexts": { "pageInfo": { "hasNextPage": false }, "nodes": [
                { "__typename": "CheckRun", "name": "e2e-tests", "conclusion": "FAILURE", "status": "COMPLETED" }
            ] } } } }] } } } } });
    fake.on(Method::Post, GQL, batch)
        .on(Method::Post, GQL, json(200, &threads.to_string()))
        .on(Method::Post, GQL, json(200, &checks.to_string()));
    let p = provider(&fake);
    let only = Tracked {
        hot_prs: vec![pr("acme/web", 12)],
        ..Tracked::default()
    };

    let evs = p.poll(&only).await.unwrap();

    let posts: Vec<Value> = fake
        .requests()
        .iter()
        .filter(|r| r.method == Method::Post)
        .map(|r| serde_json::from_slice(r.body.as_deref().unwrap()).unwrap())
        .collect();
    assert_eq!(posts.len(), 3, "one batch, then one page each");
    assert_eq!(posts[1]["variables"]["after"], "T1");
    assert_eq!(posts[2]["variables"]["after"], "C1");
    assert!(evs.iter().any(|e| matches!(&e.kind,
        EventKind::ReviewThread { thread_id, .. } if thread_id == "PRRT_late")));
    let failed = evs.iter().find_map(|e| match &e.kind {
        EventKind::TestsFailed { checks, .. } => Some(checks.clone()),
        _ => None,
    });
    assert!(failed.unwrap().contains(&"e2e-tests".to_owned()));
}

#[tokio::test(start_paused = true)]
async fn a_pr_with_one_page_costs_one_query() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(Method::Post, GQL, p0_with(|_| {}));
    let p = provider(&fake);
    let only = Tracked {
        hot_prs: vec![pr("acme/web", 12)],
        ..Tracked::default()
    };
    p.poll(&only).await.unwrap();
    assert_eq!(fake.count(Method::Post, GQL), 1);
}

#[tokio::test(start_paused = true)]
async fn refresh_pr_polls_only_that_pr_now() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(Method::Post, GQL, p0_with(|_| {}));
    let p = provider(&fake);

    let evs = p.refresh_pr(&pr("acme/web", 12)).await.unwrap();

    assert!(!evs.is_empty(), "first sight reports standing conditions");
    assert_eq!(fake.count(Method::Post, GQL), 1);
    assert_eq!(
        fake.count(Method::Get, NOTIFS),
        0,
        "no notifications or discovery"
    );
    assert_eq!(fake.count(Method::Get, REVIEW), 0);
    assert!(p.refresh_pr(&pr("acme/web", 12)).await.unwrap().is_empty());
    let other = PrRef {
        provider: "gitlab:gitlab.com".into(),
        ..pr("acme/web", 12)
    };
    assert!(matches!(
        p.refresh_pr(&other).await,
        Err(ProviderError::Unsupported)
    ));
}

#[tokio::test]
async fn an_unreadable_issue_is_skipped_and_not_marked_seen() {
    const ISSUE: &str = "https://github.com/acme/web/issues/5";
    let comments = format!("{API}/repos/acme/web/issues/5/comments?per_page=100");
    let fake = FakeTransport::new();
    fake.on(Method::Get, &format!("{API}/user"), ok("user"))
        .on(Method::Get, NOTIFS, json(200, "[]"))
        .on(Method::Get, REVIEW, json(200, r#"{"items":[]}"#))
        .on(Method::Get, AUTHORED, json(200, r#"{"items":[]}"#));
    let search = serde_json::json!({"items": [
        {"number": 5, "title": "Login loops", "html_url": ISSUE,
         "repository_url": "https://api.github.com/repos/acme/web", "state": "open",
         "updated_at": "2026-12-16T09:05:00Z"},
    ]});
    fake.on(Method::Get, ISSUES, json(200, &search.to_string()));
    fake.on(
        Method::Get,
        &comments,
        json(404, r#"{"message":"Not Found"}"#),
    );
    let gh = provider(&fake);
    let evs = gh.poll(&Tracked::default()).await.unwrap();
    assert!(evs.is_empty(), "{evs:?}");
    assert!(
        gh.state.lock().unwrap().issue_updates.is_empty(),
        "a failed read is retried at the next search"
    );
}

/// One PR whose threads and reviews are a Copilot review shaped like GitHub's real response.
fn copilot_poll() -> crate::http::HttpResponse {
    let review: Value = serde_json::from_str(fixture("copilot_review")).unwrap();
    p0_with(|p| {
        p["reviewThreads"] = review["reviewThreads"].clone();
        p["reviews"] = review["reviews"].clone();
    })
}

fn one_pr() -> Tracked {
    Tracked {
        hot_prs: vec![pr("acme/web", 12)],
        ..Tracked::default()
    }
}

fn thread_ids(evs: &[IntegrationEvent]) -> Vec<(String, bool)> {
    evs.iter()
        .filter_map(|e| match &e.kind {
            EventKind::ReviewThread {
                thread_id, is_bot, ..
            } => Some((thread_id.clone(), *is_bot)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn each_open_copilot_comment_is_its_own_thread_event_and_the_summary_is_not() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(Method::Post, GQL, copilot_poll());
    let gh = provider(&fake);
    let evs = gh.poll(&one_pr()).await.unwrap();
    assert_eq!(
        thread_ids(&evs),
        vec![
            ("PRRT_kwDOcop1".into(), true),
            ("PRRT_kwDOcop2".into(), true),
            ("PRRT_sam1".into(), false),
        ],
        "one per open thread; the resolved one and the review summary raise nothing"
    );
    let copilot = evs.iter().find_map(|e| match &e.kind {
        EventKind::ReviewThread { author, url, .. } => Some((author.clone(), url.clone())),
        _ => None,
    });
    assert_eq!(
        copilot,
        Some((
            "copilot-pull-request-reviewer".into(),
            "https://github.com/acme/web/pull/12#discussion_r4958270146".into()
        ))
    );
}

#[tokio::test]
async fn ignore_bot_comments_drops_copilot_threads_only() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(Method::Post, GQL, copilot_poll());
    let mut cfg = GithubConfig::new("github:github.com", "github.com");
    cfg.ignore_bot_comments = true;
    let client =
        GithubProvider::client(&cfg, fake.clone(), "ghp_test", Arc::new(MemoryCache::new()));
    let gh = GithubProvider::new(cfg, client, Arc::new(MemorySnapshots::default()));
    let evs = gh.poll(&one_pr()).await.unwrap();
    assert_eq!(thread_ids(&evs), vec![("PRRT_sam1".into(), false)]);
}

/// GitHub's answer to which PR a thread is on, and the id of the PR we mean to post to.
fn on_pr(thread_pr: &str, pr: &str) -> crate::http::HttpResponse {
    let v = serde_json::json!({ "data": {
        "node": { "pullRequest": { "id": thread_pr, "number": 491, "repository": { "nameWithOwner": "acme/web" } } },
        "repository": { "pullRequest": { "id": pr } },
    } });
    json(200, &v.to_string())
}

#[tokio::test]
async fn a_thread_on_another_pr_is_never_answered_or_resolved() {
    let no_thread = r#"{"data":{"node":null,"repository":{"pullRequest":{"id":"PR_490"}}},"errors":[{"message":"Could not resolve to a node"}]}"#;
    let not_a_thread = r#"{"data":{"node":{},"repository":{"pullRequest":{"id":"PR_490"}}}}"#;
    let no_pr = r#"{"data":{"node":{"pullRequest":{"id":"PR_491","number":491,"repository":{"nameWithOwner":"acme/web"}}},"repository":null}}"#;
    for (answer, says) in [
        (on_pr("PR_491", "PR_490"), "it is on acme/web#491"),
        (json(200, no_thread), "Could not resolve to a node"),
        (
            json(200, not_a_thread),
            "not a review thread on acme/web#490",
        ),
        (json(200, no_pr), "it is on acme/web#491"),
        (json(500, "{}"), ""),
    ] {
        for resolve in [false, true] {
            let fake = FakeTransport::new();
            fake.on(Method::Post, GQL, answer.clone());
            let (pr, thread) = (pr("acme/web", 490), "PRRT_x".to_owned());
            let action = if resolve {
                ProviderAction::ResolveThread {
                    pr,
                    thread_id: thread,
                    body: String::new(),
                }
            } else {
                ProviderAction::Reply {
                    pr,
                    thread_id: Some(thread),
                    body: "Done.".into(),
                }
            };
            let err = provider(&fake).act(action).await.unwrap_err().to_string();
            assert!(err.contains(says), "{err}");
            for r in fake.requests() {
                let body = String::from_utf8(r.body.unwrap()).unwrap();
                assert!(!body.contains("mutation"), "{says}: {body}");
            }
        }
    }
}

#[tokio::test]
async fn resolve_thread_replies_then_resolves_in_one_mutation() {
    let fake = FakeTransport::new();
    fake.on(Method::Post, GQL, on_pr("PR_1", "PR_1"))
        .on(Method::Post, GQL, ok("resolve_thread"));
    let gh = provider(&fake);
    gh.act(ProviderAction::ResolveThread {
        pr: pr("acme/web", 12),
        thread_id: "PRRT_kwDOcop1".into(),
        body: "Fixed: uses the global process.".into(),
    })
    .await
    .unwrap();
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2);
    let body: Value = serde_json::from_slice(reqs[1].body.as_ref().unwrap()).unwrap();
    let q = body["query"].as_str().unwrap();
    assert!(
        q.contains("addPullRequestReviewThreadReply(input: { pullRequestReviewThreadId: $thread")
    );
    assert!(q.contains("resolveReviewThread(input: { threadId: $thread })"));
    assert_eq!(body["variables"]["thread"], "PRRT_kwDOcop1");
    assert_eq!(body["variables"]["body"], "Fixed: uses the global process.");

    let refused = FakeTransport::new();
    refused.on(Method::Post, GQL, on_pr("PR_1", "PR_1")).on(
        Method::Post,
        GQL,
        json(
            200,
            r#"{"data":{"addPullRequestReviewThreadReply":null,"resolveReviewThread":null},"errors":[{"message":"Resource not accessible by integration"}]}"#,
        ),
    );
    let err = provider(&refused)
        .act(ProviderAction::ResolveThread {
            pr: pr("acme/web", 12),
            thread_id: "PRRT_x".into(),
            body: "x".into(),
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not accessible"), "{err}");
}

/// Someone else's PR with one thread of mine, sam's reply, and my latest review in `state`.
fn reviewing(state: &str, sha: &str, reply: bool) -> crate::http::HttpResponse {
    let (state, sha) = (state.to_owned(), sha.to_owned());
    p0_with(move |p| {
        p["author"] = serde_json::json!({"login": "sam", "__typename": "User"});
        p["headRefOid"] = sha.clone().into();
        let mut notes = vec![gql_comment(
            "RC_1",
            "octo-me",
            "User",
            "Cap the backoff at 30 seconds",
            "2026-12-16T09:00:00Z",
        )];
        if reply {
            notes.push(gql_comment(
                "RC_2",
                "sam",
                "User",
                "Done, capped it",
                "2026-12-16T09:20:00Z",
            ));
        }
        p["reviewThreads"]["nodes"] = serde_json::json!([{
            "id": "PRRT_mine", "isResolved": false, "isOutdated": false, "path": "src/retry.rs",
            "line": 9, "comments": {"nodes": notes}
        }]);
        p["myReviews"] =
            serde_json::json!({"nodes": [{"state": state, "commit": {"oid": "a1b2c3d"}}]});
    })
}

#[tokio::test]
async fn my_review_on_someone_elses_pr_tracks_approval_and_my_threads() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(Method::Post, GQL, reviewing("APPROVED", "a1b2c3d", false))
        .on(Method::Post, GQL, reviewing("DISMISSED", "b2c3d4e", true))
        .on(Method::Post, GQL, reviewing("APPROVED", "b2c3d4e", true));
    let gh = provider(&fake);
    let t = Tracked {
        hot_prs: vec![pr("acme/web", 12)],
        ..Default::default()
    };

    let first: Vec<_> = kinds(&gh.poll(&t).await.unwrap())
        .into_iter()
        .filter(|k| {
            matches!(
                k,
                EventKind::MyReviewComment { .. } | EventKind::MyCommentAnswered { .. }
            )
        })
        .collect();
    assert!(
        matches!(
            &first[..],
            [EventKind::MyReviewComment { thread_id, wants_change: true, .. }] if thread_id == "PRRT_mine"
        ),
        "{first:?}"
    );
    let snap = gh.snapshots.get(&pr("acme/web", 12)).unwrap();
    assert_eq!(
        snap.my_review.map(|r| (r.state, r.commit)),
        Some((
            pabrica_core::MyReviewState::Approved,
            Some("a1b2c3d".into())
        ))
    );

    let second = kinds(&gh.poll(&t).await.unwrap());
    assert!(second.contains(&EventKind::MyApprovalReset {
        head_sha: "b2c3d4e".into()
    }));
    assert!(second.iter().any(|k| matches!(
        k,
        EventKind::MyCommentAnswered { reply_id, author, .. } if reply_id == "RC_2" && author == "sam"
    )));
    assert!(
        !second
            .iter()
            .any(|k| matches!(k, EventKind::MyReviewComment { .. })),
        "the comment was already sent"
    );

    let third: Vec<_> = kinds(&gh.poll(&t).await.unwrap())
        .into_iter()
        .filter(|k| {
            !matches!(
                k,
                EventKind::CiFailed { .. } | EventKind::TestsFailed { .. }
            )
        })
        .collect();
    assert_eq!(
        third,
        vec![EventKind::MyApproved {
            head_sha: "b2c3d4e".into()
        }]
    );
    let asked = fake.requests().iter().filter(|r| r.url == GQL).all(|r| {
        let body = String::from_utf8_lossy(r.body.as_deref().unwrap_or_default()).into_owned();
        body.contains("myReviews: reviews(last: 1") && body.contains("octo-me")
    });
    assert!(asked, "the poll asks for my reviews");
}

#[tokio::test]
async fn my_own_pr_has_no_review_of_mine_and_no_my_comment_events() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(
        Method::Post,
        GQL,
        p0_with(|p| {
            p["reviewThreads"]["nodes"] = serde_json::json!([]);
            p["myReviews"] =
                serde_json::json!({"nodes": [{"state": "APPROVED", "commit": {"oid": "a1b2c3d"}}]});
        }),
    );
    let gh = provider(&fake);
    let t = Tracked {
        hot_prs: vec![pr("acme/web", 12)],
        ..Default::default()
    };
    gh.poll(&t).await.unwrap();
    let snap = gh.snapshots.get(&pr("acme/web", 12)).unwrap();
    assert_eq!(snap.my_review, None);
}

#[tokio::test(start_paused = true)]
async fn a_token_that_cannot_read_notifications_still_polls_the_rest() {
    let fake = FakeTransport::new();
    let refused = r#"{"message":"Resource not accessible by personal access token"}"#;
    fake.on(Method::Get, &format!("{API}/user"), ok("user"))
        .on(Method::Get, NOTIFS, json(403, refused))
        .on(Method::Get, REVIEW, ok("search_review_requested"))
        .on(Method::Get, AUTHORED, json(200, r#"{"items":[]}"#))
        .on(Method::Get, ISSUES, json(200, r#"{"items":[]}"#));
    let gh = provider(&fake);
    let empty = Tracked::default();

    let evs = gh
        .poll(&empty)
        .await
        .expect("the poll goes on without notifications");
    assert!(!evs.is_empty(), "review requests still arrive");
    tokio::time::advance(std::time::Duration::from_secs(3600)).await;
    gh.poll(&empty).await.unwrap();
    assert_eq!(
        fake.count(Method::Get, NOTIFS),
        1,
        "asked once, then left alone"
    );
}

#[tokio::test]
async fn a_branch_with_a_merge_queue_gets_the_pr_queued_not_merged() {
    let fake = FakeTransport::new();
    base_branch(&fake, true);
    fake.on(
        Method::Post,
        GQL,
        json(
            200,
            r#"{"data":{"enqueuePullRequest":{"mergeQueueEntry":{"position":2}}}}"#,
        ),
    );
    let got = provider(&fake)
        .act(ProviderAction::Merge {
            pr: pr("acme/web", 12),
            method: MergeMethod::Squash,
            sha: Some("abc123".into()),
        })
        .await
        .unwrap();
    assert_eq!(got, crate::ActOutcome::Queued);
    let reqs = fake.requests();
    assert!(
        reqs.iter().all(|r| r.method != Method::Put),
        "no direct merge"
    );
    let enqueue: Value = serde_json::from_slice(reqs[2].body.as_ref().unwrap()).unwrap();
    assert!(
        enqueue["query"]
            .as_str()
            .unwrap()
            .contains("enqueuePullRequest")
    );
    assert_eq!(
        enqueue["variables"],
        serde_json::json!({ "id": "PR_node12", "sha": "abc123" })
    );
}

#[tokio::test]
async fn replies_comments_descriptions_and_diffs_go_to_the_right_routes() {
    let fake = FakeTransport::new();
    fake.on(Method::Post, GQL, on_pr("PR_1", "PR_1"))
        .on(Method::Post, GQL, ok("resolve_thread"))
        .on(Method::Post, GQL, on_pr("PR_1", "PR_1"))
        .on(Method::Post, GQL, ok("resolve_thread"))
        .on(
            Method::Post,
            &format!("{API}/repos/acme/web/issues/12/comments"),
            json(201, "{}"),
        )
        .on(
            Method::Patch,
            &format!("{API}/repos/acme/web/pulls/12"),
            json(200, "{}"),
        )
        .on(
            Method::Get,
            &format!("{API}/repos/acme/web/pulls/12"),
            json(200, "diff --git a/x b/x\n"),
        );
    let gh = provider(&fake);
    let p = pr("acme/web", 12);
    for action in [
        ProviderAction::Reply {
            pr: p.clone(),
            thread_id: Some("PRRT_1".into()),
            body: "On it.".into(),
        },
        ProviderAction::Reply {
            pr: p.clone(),
            thread_id: None,
            body: "Thanks all.".into(),
        },
        ProviderAction::UpdateDescription {
            pr: p.clone(),
            body: "## Why".into(),
        },
        ProviderAction::ResolveThread {
            pr: p.clone(),
            thread_id: "PRRT_2".into(),
            body: String::new(),
        },
    ] {
        gh.act(action).await.unwrap();
    }
    assert_eq!(gh.pr_diff(&p).await.unwrap(), "diff --git a/x b/x\n");
    let reqs = fake.requests();
    let body =
        |i: usize| -> Value { serde_json::from_slice(reqs[i].body.as_ref().unwrap()).unwrap() };
    let reply = body(1);
    assert!(
        !reply["query"]
            .as_str()
            .unwrap()
            .contains("resolveReviewThread")
    );
    assert_eq!(reply["variables"]["body"], "On it.");
    assert_eq!(body(2)["body"], "Thanks all.");
    assert_eq!(body(3)["body"], "## Why");
    let resolve = body(5);
    assert!(
        !resolve["query"]
            .as_str()
            .unwrap()
            .contains("addPullRequestReviewThreadReply")
    );
    assert_eq!(
        reqs[6].header("accept"),
        Some("application/vnd.github.diff")
    );
    assert_eq!(
        reqs[6]
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("accept"))
            .count(),
        1
    );
}

#[tokio::test]
async fn a_team_my_review_dropped_is_asked_again() {
    let fake = FakeTransport::new();
    quiet(&fake);
    let team = serde_json::json!({"nodes": [{"requestedReviewer": {"__typename": "Team", "slug": "web"}}]});
    let review = serde_json::json!({"nodes": [{"id": "R1", "author": {"login": "octo-me", "__typename": "User"},
        "body": "", "url": "https://github.com/acme/web/pull/12#r1", "createdAt": "2026-12-01T09:05:00Z"}]});
    let (t1, r2) = (team.clone(), review.clone());
    fake.on(Method::Post, GQL, p0_with(|p| p["reviewRequests"] = t1))
        .on(Method::Post, GQL, p0_with(|p| p["reviews"] = r2))
        .on(Method::Post, GQL, p0_with(|p| p["reviews"] = review));
    let teams_url = format!("{API}/repos/acme/web/pulls/12/requested_reviewers");
    fake.on(Method::Post, &teams_url, json(201, "{}"));
    let gh = provider(&fake);
    let t = Tracked {
        hot_prs: vec![pr("acme/web", 12)],
        ..Default::default()
    };
    for _ in 0..3 {
        gh.poll(&t).await.unwrap();
    }
    let asked: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|r| r.url == teams_url)
        .map(|r| String::from_utf8_lossy(r.body.as_deref().unwrap_or_default()).into_owned())
        .collect();
    assert_eq!(
        asked,
        vec![r#"{"team_reviewers":["web"]}"#],
        "once, for my new review"
    );
}

#[tokio::test]
async fn inbox_glances_are_one_light_query_kept_for_a_while() {
    let fake = FakeTransport::new();
    quiet(&fake);
    let body = serde_json::json!({ "data": {
        "p0": { "pullRequest": {
            "title": "Lock the door", "url": "https://github.com/acme/web/pull/12", "state": "OPEN",
            "isDraft": false, "mergeable": "MERGEABLE", "mergeStateStatus": "BEHIND",
            "reviewDecision": "REVIEW_REQUIRED", "updatedAt": "2026-12-16T09:30:00Z",
            "headRefOid": "a1", "headRefName": "x", "baseRefName": "main",
            "author": { "login": "sam", "__typename": "User" },
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "FAILURE" } } }] },
            "reviewRequests": { "nodes": [
                { "requestedReviewer": { "__typename": "Team", "slug": "web" } },
                { "requestedReviewer": { "__typename": "User", "login": "octo-me" } }
            ] },
            "myReviews": { "nodes": [{ "state": "APPROVED", "commit": null }] }
        } },
        "p1": null
    } });
    fake.on(Method::Post, GQL, json(200, &body.to_string()));
    let gh = provider(&fake);
    let asked = [pr("acme/web", 12), pr("acme/gone", 1)];
    let got = gh.pr_glances(&asked).await.unwrap();
    assert_eq!(got.len(), 1, "a PR it cannot see is left out");
    let g = &got[0];
    assert!(!g.mine);
    assert_eq!(g.asked, pabrica_core::ghplus::Asked::Me);
    assert_eq!(g.snapshot.mergeable, Mergeable::Behind);
    assert_eq!(g.snapshot.checks, CheckRollup::Failure);
    assert!(g.snapshot.my_review.is_some());
    // Again: both come from the cache, the unseen one too.
    assert_eq!(gh.pr_glances(&asked).await.unwrap(), got);
    assert_eq!(fake.count(Method::Post, GQL), 1);
    let sent = fake.requests().into_iter().find(|r| r.url == GQL).unwrap();
    let sent = String::from_utf8_lossy(sent.body.as_deref().unwrap_or_default()).into_owned();
    assert!(!sent.contains("body"), "who and when, not what");
}

#[tokio::test]
async fn an_inbox_glance_knows_bots_and_what_the_author_did_after_me() {
    let fake = FakeTransport::new();
    quiet(&fake);
    let said = |who: &str, day: u32| {
        serde_json::json!({
            "author": { "login": who, "__typename": "User" },
            "createdAt": format!("2026-12-{day:02}T09:00:00Z")
        })
    };
    let node = |author: &str, kind: &str, pushed: u32, talk: Value, threads: Value, my: Value| {
        serde_json::json!({ "pullRequest": {
            "title": "Lock the door", "url": "https://github.com/acme/web/pull/1", "state": "OPEN",
            "isDraft": false, "mergeable": "MERGEABLE", "updatedAt": "2026-12-16T09:30:00Z",
            "headRefOid": "a1", "headRefName": "x", "baseRefName": "main",
            "author": { "login": author, "__typename": kind },
            "commits": { "nodes": [{ "commit": { "committedDate": format!("2026-12-{pushed:02}T08:00:00Z") } }] },
            "talk": { "nodes": talk },
            "threads": { "nodes": [{ "talk": { "nodes": threads } }] },
            "said": { "nodes": my }
        } })
    };
    let none = || serde_json::json!([]);
    let body = serde_json::json!({ "data": {
        "p0": node("renovate", "Bot", 9, none(), none(), none()),
        "p1": node("snyk-io-au", "User", 9, none(), none(), none()),
        "p2": node("sam", "User", 1, serde_json::json!([said("octo-me", 3)]), serde_json::json!([said("sam", 4)]), none()),
        "p3": node("sam", "User", 9, none(), serde_json::json!([said("sam", 2)]), serde_json::json!([said("octo-me", 3)])),
        "p4": node("sam", "User", 1, serde_json::json!([said("kim", 9), said("octo-me", 3)]), none(), none()),
    } });
    fake.on(Method::Post, GQL, json(200, &body.to_string()));
    let prs: Vec<_> = (1..=5).map(|n| pr("acme/web", n)).collect();
    let got = provider(&fake).pr_glances(&prs).await.unwrap();
    let got: Vec<_> = got.iter().map(|g| (g.bot, g.replied, g.pushed)).collect();
    assert_eq!(
        got,
        [
            (true, false, false),
            (true, false, false),
            (false, true, false),
            (false, false, true),
            // Someone else's reply is not the author's.
            (false, false, false),
        ]
    );
}

/// The app's token could not see teams, so every team request read as nobody's (2026-12-23).
#[tokio::test]
async fn an_inbox_glance_knows_a_team_request_without_the_teams_name() {
    use pabrica_core::ghplus::Asked;
    let fake = FakeTransport::new();
    quiet(&fake);
    let node = |to_me: Value| {
        serde_json::json!({ "pullRequest": {
            "title": "Lock the door", "url": "https://github.com/acme/web/pull/1", "state": "OPEN",
            "isDraft": false, "mergeable": "MERGEABLE", "updatedAt": "2026-12-16T09:30:00Z",
            "headRefOid": "a1", "headRefName": "x", "baseRefName": "main",
            "author": { "login": "sam", "__typename": "User" },
            "reviewRequests": { "nodes": [{ "requestedReviewer": null }] },
            "viewerLatestReviewRequest": to_me
        } })
    };
    let body = serde_json::json!({ "data": {
        "p0": node(serde_json::json!({ "id": "RR_1" })), "p1": node(Value::Null),
        "p2": node(serde_json::json!({ "id": "RR_2", "requestedReviewer": { "__typename": "User", "login": "octo-me" } }))
    } });
    fake.on(Method::Post, GQL, json(200, &body.to_string()));
    let prs = [pr("acme/web", 1), pr("acme/web", 2), pr("acme/web", 3)];
    let got = provider(&fake).pr_glances(&prs).await.unwrap();
    let asked: Vec<_> = got.iter().map(|g| g.asked).collect();
    // The last one names me, past the requests the list reaches.
    assert_eq!(asked, [Asked::Team, Asked::Nobody, Asked::Me]);
    let sent = fake.requests().into_iter().find(|r| r.url == GQL).unwrap();
    let sent = String::from_utf8_lossy(sent.body.as_deref().unwrap_or_default()).into_owned();
    assert!(sent.contains("viewerLatestReviewRequest"));
}

#[tokio::test]
async fn inbox_glances_leave_the_last_of_the_quota_to_the_poll() {
    let fake = FakeTransport::new();
    let user = with(ok("user"), "x-ratelimit-remaining", "100");
    let user = with(user, "x-ratelimit-limit", "5000");
    fake.on(Method::Get, &format!("{API}/user"), user);
    let gh = provider(&fake);
    gh.identity().await.unwrap();
    assert!(
        gh.pr_glances(&[pr("acme/web", 12)])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(fake.count(Method::Post, GQL), 0);
}

#[tokio::test]
async fn a_reply_without_a_clear_answer_says_that_it_may_be_posted() {
    let act = |resolve: bool| {
        let (pr, body) = (pr("acme/web", 12), "Done.".to_owned());
        match resolve {
            true => ProviderAction::ResolveThread {
                pr,
                thread_id: "PRRT_x".into(),
                body,
            },
            false => ProviderAction::Reply {
                pr,
                thread_id: Some("PRRT_x".into()),
                body,
            },
        }
    };
    let half = r#"{"data":{"addPullRequestReviewThreadReply":{"comment":{"id":"C_1"}},"resolveReviewThread":null},"errors":[{"message":"No permission to resolve"}]}"#;
    let refused = |kind: &str| {
        let e = format!(r#""type":"{kind}","message":"Thread is locked""#);
        json(
            200,
            &format!(r#"{{"data":{{"addPullRequestReviewThreadReply":null}},"errors":[{{{e}}}]}}"#),
        )
    };
    for (answer, maybe) in [
        (json(502, "bad gateway"), true),
        (json(200, "<html>"), true),
        (json(200, half), true),
        (refused("FORBIDDEN"), false),
        (refused("NOT_FOUND"), false),
        (refused("INTERNAL"), true),
        (
            json(
                200,
                r#"{"data":null,"errors":[{"message":"Something went wrong"}]}"#,
            ),
            true,
        ),
        (
            json(200, r#"{"data":{"addPullRequestReviewThreadReply":null}}"#),
            true,
        ),
        (json(200, r#"{"data":{}}"#), true),
        (json(200, "{}"), true),
        (json(403, "{}"), false),
    ] {
        for resolve in [true, false] {
            let fake = FakeTransport::new();
            fake.on(Method::Post, GQL, on_pr("PR_1", "PR_1"))
                .on(Method::Post, GQL, answer.clone());
            let e = provider(&fake).act(act(resolve)).await.unwrap_err();
            let says = matches!(e, ProviderError::MaybePosted(_));
            assert_eq!(says, maybe, "{} {e}", answer.status);
        }
    }
    // The check before the post failed, so nothing went out.
    let fake = FakeTransport::new();
    fake.on(Method::Post, GQL, json(502, "bad gateway"));
    let e = provider(&fake).act(act(true)).await.unwrap_err();
    assert!(e.to_string().starts_with("Nothing was posted"), "{e}");
}

#[tokio::test]
async fn which_failed_checks_are_required_comes_from_github() {
    let page = |nodes: Value, more: bool, errors: Value| {
        let contexts = serde_json::json!({ "nodes": nodes,
            "pageInfo": { "hasNextPage": more, "endCursor": "c1" } });
        let commit =
            serde_json::json!({ "commit": { "statusCheckRollup": { "contexts": contexts } } });
        let pr = serde_json::json!({ "commits": { "nodes": [commit] } });
        json(
            200,
            &serde_json::json!({ "data": { "repository": { "pullRequest": pr } },
            "errors": errors })
            .to_string(),
        )
    };
    let run = |name: &str, required: bool| serde_json::json!({ "__typename": "CheckRun", "name": name, "isRequired": required });
    let status = serde_json::json!({ "__typename": "StatusContext", "context": "ci/docs", "isRequired": false });
    let p = pr("acme/web", 12);

    let fake = FakeTransport::new();
    let first = serde_json::json!([run("build", true), run("lint", false), status]);
    // Two workflows can have a job of one name: it is required when either is.
    let second = serde_json::json!([run("lint", true), run("e2e", false)]);
    fake.on(Method::Post, GQL, page(first, true, serde_json::json!([])))
        .on(
            Method::Post,
            GQL,
            page(second, false, serde_json::json!([])),
        );
    let got = provider(&fake).required_checks(&p).await.unwrap();
    let want = [
        ("build", true),
        ("lint", true),
        ("ci/docs", false),
        ("e2e", false),
    ];
    assert_eq!(got, want.map(|(n, r)| (n.to_owned(), r)).into());

    // GitHub could not answer for one of them: "not required" is not certain then.
    let fake = FakeTransport::new();
    let some = serde_json::json!([run("build", true), run("lint", false), null]);
    let why = serde_json::json!([{ "message": "Something went wrong" }]);
    fake.on(Method::Post, GQL, page(some, false, why));
    let got = provider(&fake).required_checks(&p).await.unwrap();
    assert_eq!(got, [("build".to_owned(), true)].into());
}

#[tokio::test]
async fn a_poll_hands_over_what_it_saw_of_each_pr_once() {
    let fake = FakeTransport::new();
    quiet(&fake);
    fake.on(Method::Post, GQL, copilot_poll());
    let gh = provider(&fake);
    let before = chrono::Utc::now();
    gh.poll(&one_pr()).await.unwrap();
    let seen = gh.take_polled();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].1.pr, one_pr().hot_prs[0]);
    assert!(seen[0].0 >= before, "when it was asked");
    assert!(gh.take_polled().is_empty());
}

#[tokio::test]
async fn a_review_comment_goes_on_its_file_and_line() {
    let url = "https://api.github.com/repos/acme/web/pulls/12";
    let comment = |line, start_line| ProviderAction::Comment {
        pr: pr("acme/web", 12),
        path: "src/a.rs".into(),
        line,
        start_line,
        body: "Could this be null?".into(),
    };
    for (action, want) in [
        (
            comment(Some(12), None),
            serde_json::json!({ "line": 12, "side": "RIGHT" }),
        ),
        (
            comment(Some(12), Some(10)),
            serde_json::json!({ "line": 12, "side": "RIGHT", "start_line": 10, "start_side": "RIGHT" }),
        ),
        (
            comment(None, None),
            serde_json::json!({ "subject_type": "file" }),
        ),
    ] {
        let fake = FakeTransport::new();
        fake.on(Method::Get, url, json(200, r#"{"head":{"sha":"abc123"}}"#))
            .on(Method::Post, &format!("{url}/comments"), json(201, "{}"));
        provider(&fake).act(action).await.unwrap();
        let sent = fake.requests().pop().unwrap();
        let body: Value = serde_json::from_slice(sent.body.as_ref().unwrap()).unwrap();
        let mut all = serde_json::json!({ "body": "Could this be null?", "path": "src/a.rs", "commit_id": "abc123" });
        for (k, v) in want.as_object().unwrap() {
            all[k] = v.clone();
        }
        assert_eq!(body, all);
    }

    let fake = FakeTransport::new();
    fake.on(Method::Get, url, json(200, r#"{"head":{"sha":"abc123"}}"#))
        .on(Method::Post, &format!("{url}/comments"), json(422, "{}"));
    let e = provider(&fake).act(comment(Some(999), None)).await;
    let e = e.unwrap_err().to_string();
    assert!(e.contains("diff of the PR"), "{e}");
}
