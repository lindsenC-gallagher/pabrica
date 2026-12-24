use super::*;
use pabrica_core::{CheckRollup, Mergeable, ReviewDecision, TaskId};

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
        bot: false,
        draft: false,
        news: None,
        why: None,
        claude: None,
    }
}

fn mode() -> InboxMode {
    InboxMode::from_config(&json!({ "integrations": { "github": [
        { "id": "github:work", "host": "github.com" },
        { "id": "github:ghe", "host": "GHE.corp.example" },
    ] } }))
}

#[test]
fn a_row_has_the_colours_and_the_reasons_of_gh_plus() {
    let of = |change: &dyn Fn(&mut InboxRow)| {
        let mut r = row(PrNeed::Review);
        change(&mut r);
        let c = card(&r);
        (c["marks"].clone(), c["why"].as_str().unwrap().to_owned())
    };
    assert_eq!(of(&|_| ()), (json!([]), String::new()));
    assert_eq!(
        of(&|r| r.bot = true),
        (json!(["bot"]), "Opened by a bot.".into())
    );
    assert_eq!(of(&|r| r.draft = true), (json!(["draft"]), "Draft.".into()));
    let reset = |r: &mut InboxRow| {
        r.news = Some(PrNews::Reset);
        r.why = Some("Your approval was dismissed.".into());
        r.draft = true;
    };
    let why = "Your approval was dismissed. Draft.";
    assert_eq!(of(&reset), (json!(["reset"]), why.into()), "not grey too");
    let (marks, why) = of(&|r| {
        r.news = Some(PrNews::Responded);
        r.stacked = true;
        r.base_branch = "feature/base".into();
    });
    assert_eq!(marks, json!(["responded", "stacked"]));
    assert!(why.starts_with("Stacked on feature/base, so review"));
}

#[test]
fn a_row_says_how_far_claudes_review_is() {
    let of = |claude: Option<ClaudeReview>| {
        let mut r = row(PrNeed::Review);
        r.claude = claude;
        card(&r)["review"].clone()
    };
    assert_eq!(of(None), json!({ "state": "none" }));
    assert_eq!(of(Some(ClaudeReview::Queued)), json!({ "state": "queued" }));
    let done = ClaudeReview::Done { findings: Some(3) };
    assert_eq!(of(Some(done)), json!({ "state": "done", "count": 3 }));
    // Our ids are not for the page.
    let failed = ClaudeReview::Failed {
        task: TaskId::new(),
    };
    assert_eq!(of(Some(failed)), json!({ "state": "failed" }));
    let mut merged = row(PrNeed::Merged);
    merged.state = PrState::Merged;
    assert_eq!(card(&merged)["review"], Value::Null);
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
    assert_eq!(keys, ["marks", "review", "why"]);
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
                            draft: mine,
                            bot: need == PrNeed::Review,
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
    // Its own account speaks for each: one says bot, the other draft.
    assert_eq!(v["https://github.com/o/r/pull/1"]["marks"], json!(["bot"]));
    assert_eq!(
        v["https://github.com/o/r/pull/2"]["marks"],
        json!(["draft"])
    );
    assert_eq!(asks.try_iter().collect::<Vec<_>>(), [0, 100, 100]);
    // One account: one call, each PR once, as before.
    ask(vec![account("github:a")], 3);
    assert_eq!(asks.try_iter().collect::<Vec<_>>(), [3]);
}

/// One row for a PR with no review, another try for a failed one, nothing for the rest.
#[test]
fn only_prs_without_a_review_start_one() {
    let (engine, inbox) = EngineHandle::channel();
    let task = TaskId::new();
    let failed = task.clone();
    std::thread::spawn(move || {
        while let Ok(env) = inbox.requests.recv() {
            let Command::InboxRows { prs } = env.command else {
                continue;
            };
            let rows = prs.iter().map(|p| InboxRow {
                pr: p.clone(),
                state: match p.number {
                    5 => PrState::Merged,
                    _ => PrState::Open,
                },
                claude: match p.number {
                    2 => Some(ClaudeReview::Running),
                    3 => Some(ClaudeReview::Done { findings: Some(0) }),
                    4 => Some(ClaudeReview::Failed { task: task.clone() }),
                    _ => None,
                },
                ..row(PrNeed::Review)
            });
            let _ = env.reply.send(Ok(Reply::InboxRows(rows.collect())));
        }
    });
    let url = |n: u64| format!("https://github.com/o/r/pull/{n}");
    let mut urls: Vec<String> = (1..=5).map(url).collect();
    urls.push(url(1));
    urls.push("https://evil.example/o/r/pull/1".into());
    let got = block(reviews(&engine, &urls, &mode())).unwrap();
    assert_eq!(got.len(), 2, "{got:?}");
    let Command::RowCreate(new) = &got[0] else {
        panic!("{:?}", got[0])
    };
    assert_eq!(
        (new.kind, new.title.as_str()),
        (RowKind::PrReview, &*url(1))
    );
    assert_eq!(new.pr.as_ref().map(|p| p.number), Some(1));
    assert!(matches!(&got[1], Command::TaskRetry { id, fresh: false, .. } if *id == failed));
}

#[test]
fn scripts_run_only_on_github_and_cannot_break_out() {
    let js = answer_script("a\");alert(1);(\"", None, &mode());
    assert!(js.contains(r#""a\");alert(1);(\"""#), "{js}");
    assert!(js.ends_with(", null);"));
    for js in [js, refresh_script(&mode()), press_script(true, &mode())] {
        assert!(
            js.starts_with(r#"if ((location.hostname === "github.com""#),
            "{js}"
        );
        assert!(js.contains(r#"location.hostname === "ghe.corp.example""#));
    }
}

#[test]
fn the_script_is_ours_and_whole() {
    let s = script();
    assert!(!s.contains("/*CSS*/") && s.contains("data-pabrica-row"));
    assert!(!s.contains("innerHTML") && !s.contains("insertAdjacentHTML"));
}

/// The fixture inbox with the script and made-up cards inside.
fn fixture_page() -> String {
    let with = |change: &dyn Fn(&mut InboxRow)| {
        let mut r = row(PrNeed::Review);
        change(&mut r);
        card(&r)
    };
    let news = |n: PrNews| {
        with(&move |r| {
            r.news = Some(n);
            r.why = Some("<img src=x onerror=alert(1)>".into());
        })
    };
    let claude = |c: ClaudeReview| with(&move |r| r.claude = Some(c.clone()));
    let cards = [
        (1, news(PrNews::Reset)),
        (2, news(PrNews::Responded)),
        (3, with(&|r| r.bot = true)),
        (5, with(&|r| r.stacked = true)),
        (
            6,
            with(&|r| {
                r.stacked = true;
                r.bot = true;
            }),
        ),
        (8, with(&|_| ())),
        (10, claude(ClaudeReview::Running)),
        (11, claude(ClaudeReview::Done { findings: Some(3) })),
        (
            12,
            claude(ClaudeReview::Failed {
                task: TaskId::new(),
            }),
        ),
        // Row 14 has no icon to go by; row 15's icon says it is no longer a draft.
        (14, with(&|r| r.draft = true)),
        (15, with(&|r| r.draft = true)),
    ];
    let cards: serde_json::Map<String, Value> = cards
        .into_iter()
        .map(|(n, c)| (format!("/example/doors/pull/{n}"), c))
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
    let page = fixture_page();
    if let Some(out) = std::env::var_os("PABRICA_ROWS_PAGE") {
        std::fs::write(out, &page).unwrap();
    }
    let result = crate::webview::edge_test::run(page, "/pulls/inbox");
    assert_eq!(result.as_deref(), Ok("all good"));
}
