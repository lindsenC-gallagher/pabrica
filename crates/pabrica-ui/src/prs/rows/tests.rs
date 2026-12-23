use super::*;
use pabrica_core::ghplus::InboxWorkItem;

fn row(need: PrNeed) -> InboxRow {
    InboxRow {
        pr: PrRef {
            provider: "github:github.com".into(),
            repo: "example/doors".into(),
            number: 1,
        },
        mine: false,
        need,
        state: PrState::Open,
        checks: CheckRollup::None,
        review: ReviewDecision::None,
        mergeable: Mergeable::Mergeable,
        base_branch: "main".into(),
        stacked: false,
        open_threads: 0,
        work_item: None,
    }
}

fn texts(r: &InboxRow) -> Vec<String> {
    card(r).chips.into_iter().map(|c| c.text).collect()
}

fn mode() -> InboxMode {
    InboxMode::from_config(&json!({ "integrations": { "github": [
        { "id": "github:work", "host": "github.com" },
        { "id": "github:ghe", "host": "GHE.corp.example" },
    ] } }))
}

#[test]
fn a_row_says_the_need_then_the_facts_in_a_fixed_order() {
    let mut r = row(PrNeed::FixChecks);
    r.checks = CheckRollup::Failure;
    r.review = ReviewDecision::ReviewRequired;
    r.mergeable = Mergeable::Behind;
    r.open_threads = 2;
    r.work_item = Some(InboxWorkItem {
        id: 1234,
        kind: Some("Bug".into()),
        state: Some("Active".into()),
        url: Some("https://tfs.example.com/_workitems/edit/1234".into()),
    });
    let c = card(&r);
    assert_eq!((c.tone, c.need), (Tone::Bad, Some("Fix the checks")));
    assert_eq!(
        texts(&r),
        [
            "Checks fail",
            "Needs approval",
            "Behind main",
            "2 open comments",
            "Bug 1234 (Active)"
        ]
    );
    assert!(c.chips[4].href.is_some());
}

#[test]
fn a_row_leaves_out_what_is_not_worth_a_look() {
    assert_eq!(texts(&row(PrNeed::Review)), [""; 0]);
    // Nothing asked of me, or a request the token cannot see: no claim either way.
    assert_eq!(card(&row(PrNeed::Nothing)).need, None);
    assert_eq!(card(&row(PrNeed::TeamReview)).need, Some("Team review"));
    let mut stacked = row(PrNeed::Review);
    stacked.stacked = true;
    stacked.base_branch = "feature/base".into();
    assert_eq!(texts(&stacked), ["On feature/base"]);
    // A merged PR's old checks and conflicts mean nothing now; its work item still does.
    let mut merged = row(PrNeed::Merged);
    merged.state = PrState::Merged;
    merged.checks = CheckRollup::Failure;
    merged.mergeable = Mergeable::Conflict;
    merged.work_item = Some(InboxWorkItem {
        id: 7,
        kind: None,
        state: None,
        url: Some("javascript:alert(1)".into()),
    });
    let c = card(&merged);
    assert_eq!((c.tone, c.need), (Tone::Wait, Some("Merged")));
    assert_eq!(texts(&merged), ["Work item 7"]);
    assert_eq!(c.chips[0].href, None, "only web links pass");
}

#[test]
fn page_urls_become_prs_of_the_account_that_reads_the_host() {
    let m = mode();
    let of = |u: &str| prs_of(u, &m).map(|p| p[0].to_string());
    let want = |id: &str, n: u64| {
        let pr = PrRef {
            provider: id.into(),
            repo: "o/r".into(),
            number: n,
        };
        Some(pr.to_string())
    };
    assert_eq!(of("https://github.com/o/r/pull/7"), want("github:work", 7));
    assert_eq!(
        of("https://ghe.corp.example/o/r/pull/8/files"),
        want("github:ghe", 8)
    );
    for bad in [
        "https://evil.example/o/r/pull/7",
        "https://github.com/o/r/issues/7",
        "https://github.com/o/r/pull/99999999999999999999999",
        "config.get",
        "",
    ] {
        assert_eq!(of(bad), None, "{bad}");
    }
}

/// Polls until the fake engine's thread answers.
fn block<T>(f: impl Future<Output = T>) -> T {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}

#[test]
fn the_page_gets_cards_for_prs_of_ours_and_only_display_text() {
    let engine = pabrica_core::fixtures::FakeEngine::start();
    let ours = "https://github.com/example/doors/pull/42";
    let urls = [
        ours,
        "https://github.com/example/doors/pull/424242",
        "https://evil.example/example/doors/pull/42",
        "https://github.com/settings/tokens",
    ]
    .map(str::to_owned);
    let mode = InboxMode::from_config(&json!({}));
    let v = block(cards(&engine, &urls, &mode)).unwrap();
    let got = v.as_object().unwrap();
    assert_eq!(got.keys().collect::<Vec<_>>(), [ours]);
    let mut keys: Vec<_> = got[ours].as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["chips", "draft", "need", "tone"]);
}

#[test]
fn a_second_account_on_the_host_does_not_hide_the_first_ones_board_prs() {
    let engine = pabrica_core::fixtures::FakeEngine::start();
    let mode = InboxMode::from_config(&json!({ "integrations": { "github": [
        { "id": "github:github.com", "host": "github.com" },
        { "id": "github:work", "host": "github.com" },
    ] } }));
    let url = "https://github.com/example/doors/pull/42".to_owned();
    let v = block(cards(&engine, std::slice::from_ref(&url), &mode)).unwrap();
    assert!(v.get(&url).is_some(), "{v}");
}

/// Two accounts on github.com: `github:a` wrote PR 2 and `github:b` is asked to review it.
#[test]
fn the_account_a_pr_concerns_speaks_for_it() {
    let (engine, inbox) = EngineHandle::channel();
    let (tx, asks) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(env) = inbox.requests.recv() {
            let reply = match env.command {
                Command::InboxRows { prs } => {
                    let rows = prs.iter().map(|p| {
                        let mine = p.provider.0 == "github:a" && p.number == 2;
                        let need = match (mine, p.provider.0.as_str()) {
                            (true, _) => PrNeed::Merge,
                            (_, "github:b") => PrNeed::Review,
                            _ => PrNeed::Nothing,
                        };
                        InboxRow {
                            pr: p.clone(),
                            mine,
                            ..row(need)
                        }
                    });
                    let _ = tx.send(prs.len());
                    Reply::InboxRows(rows.collect())
                }
                _ => {
                    let _ = tx.send(0);
                    Reply::Inbox(vec![])
                }
            };
            let _ = env.reply.send(Ok(reply));
        }
    });
    let account = |id: &str| json!({ "id": id, "host": "github.com" });
    let ask = |accounts: Vec<Value>, last: u64| {
        let mode = InboxMode::from_config(&json!({ "integrations": { "github": accounts } }));
        let urls: Vec<String> = (1..=last)
            .map(|n| format!("https://github.com/o/r/pull/{n}"))
            .collect();
        block(cards(&engine, &urls, &mode)).unwrap()
    };
    let v = ask(vec![account("github:a"), account("github:b")], 100);
    assert_eq!(v.as_object().unwrap().len(), 100, "none cut off");
    assert_eq!(v["https://github.com/o/r/pull/1"]["need"], "Review it");
    assert_eq!(v["https://github.com/o/r/pull/2"]["need"], "Merge it");
    assert_eq!(asks.try_iter().collect::<Vec<_>>(), [0, 100, 100]);
    // One account: one call, each PR once, as before.
    ask(vec![account("github:a")], 3);
    assert_eq!(asks.try_iter().collect::<Vec<_>>(), [3]);
}

#[test]
fn the_answer_runs_only_on_github_and_cannot_break_out() {
    let js = answer_script("a\");alert(1);(\"", None, &mode());
    assert!(js.contains(r#""a\");alert(1);(\"""#), "{js}");
    assert!(
        js.starts_with(r#"if ((location.hostname === "github.com""#),
        "{js}"
    );
    assert!(js.contains(r#"location.hostname === "ghe.corp.example""#));
    assert!(js.ends_with(", null);"));
}

#[test]
fn the_script_is_ours_and_whole() {
    let s = script();
    assert!(!s.contains("/*CSS*/") && s.contains("data-pabrica-tone"));
    assert!(!s.contains("innerHTML") && !s.contains("insertAdjacentHTML"));
}

/// The fixture inbox with the script and made-up cards inside.
fn fixture_page() -> String {
    let mut review = row(PrNeed::Review);
    review.checks = CheckRollup::Success;
    review.review = ReviewDecision::ReviewRequired;
    review.work_item = Some(InboxWorkItem {
        id: 1234,
        kind: Some("Bug".into()),
        state: Some("Active".into()),
        url: Some("https://tfs.example.com/_workitems/edit/1234".into()),
    });
    let mut failing = row(PrNeed::FixChecks);
    failing.checks = CheckRollup::Failure;
    failing.review = ReviewDecision::Approved;
    failing.mergeable = Mergeable::Behind;
    failing.open_threads = 3;
    let mut waiting = row(PrNeed::WaitForAuthor);
    waiting.checks = CheckRollup::Pending;
    waiting.review = ReviewDecision::ChangesRequested;
    let mut merge = row(PrNeed::Merge);
    merge.checks = CheckRollup::Success;
    merge.review = ReviewDecision::Approved;
    let mut hostile = row(PrNeed::FixConflict);
    hostile.mergeable = Mergeable::Conflict;
    hostile.base_branch = "<img src=x onerror=alert(1)>".into();
    let again = row(PrNeed::ReviewAgain);
    // Rows 10 and 11 show review and checks with GitHub's own marks; row 12 only looks like it.
    let mut team = row(PrNeed::TeamReview);
    team.checks = CheckRollup::Failure;
    team.review = ReviewDecision::ReviewRequired;
    team.mergeable = Mergeable::Behind;
    let mut quiet = row(PrNeed::Nothing);
    quiet.checks = CheckRollup::Success;
    quiet.review = ReviewDecision::Approved;
    let stacked = quiet.clone();
    // Row 14 has no icon to go by; row 15's icon says it is no longer a draft.
    let mut draft = row(PrNeed::TheirDraft);
    draft.checks = CheckRollup::Failure;
    draft.mergeable = Mergeable::Behind;
    let ready = draft.clone();
    let mut cards: Vec<Card> = [
        review, failing, waiting, merge, hostile, again, team, quiet, stacked, draft, ready,
    ]
    .iter()
    .map(card)
    .collect();
    // Past the Rust check, the script still refuses it.
    cards[4].chips.push(Chip {
        href: Some("javascript:alert(1)".into()),
        ..Chip::new(Tone::Wait, "Task 9")
    });
    let cards: serde_json::Map<String, Value> = [1, 2, 3, 5, 6, 8, 10, 11, 12]
        .iter()
        .zip(&cards)
        .map(|(n, c)| {
            let path = format!("/example/doors/pull/{n}");
            (path, c.to_json())
        })
        .collect();
    let checks = include_str!("checks.js").replace(
        "/*CARDS*/",
        &Value::Object(cards).to_string().replace('<', "\\u003c"),
    );
    include_str!("inbox.html")
        .replace("/*CHECKS*/", &checks)
        .replace("/*SCRIPT*/", &script())
}

/// Runs `checks.js` in a headless Edge against the fixture page.
/// `cargo test -p pabrica-ui the_script_draws -- --ignored`
#[test]
#[ignore = "starts a browser"]
fn the_script_draws_the_rows_in_a_browser() {
    use std::io::{Read, Write};
    let edge = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";
    let dir = std::env::temp_dir().join(format!("pabrica-rows-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let page = fixture_page();
    if let Some(out) = std::env::var_os("PABRICA_ROWS_PAGE") {
        std::fs::write(out, &page).unwrap();
    }
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for mut s in server.incoming().flatten() {
            let tx = tx.clone();
            let page = page.clone();
            std::thread::spawn(move || {
                let mut asked = Vec::new();
                let mut buf = [0; 4096];
                while let Ok(n @ 1..) = s.read(&mut buf) {
                    asked.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&asked);
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    if !head.starts_with("POST /result") {
                        break;
                    }
                    if !body.is_empty() {
                        let _ = tx.send(body.to_owned());
                        break;
                    }
                }
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                    page.len()
                );
            });
        }
    });
    let mut browser = std::process::Command::new(edge)
        .args([
            "--headless=new",
            "--disable-gpu",
            "--no-first-run",
            "--remote-debugging-port=0",
        ])
        .arg(format!("--user-data-dir={}", dir.display()))
        .arg(format!("http://127.0.0.1:{port}/pulls/inbox"))
        .spawn()
        .unwrap();
    let result = rx.recv_timeout(std::time::Duration::from_secs(300));
    let _ = browser.kill();
    let _ = browser.wait();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(result.as_deref(), Ok("all good"));
}
