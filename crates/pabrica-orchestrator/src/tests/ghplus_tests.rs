//! gh-plus features on the engine: skill runs, findings, summary pages, inbox, robot, TFS checks.

use super::*;
use pabrica_core::ghplus::PrSkillKind;

fn pr(n: u64) -> PrRef {
    PrRef {
        provider: "github:github.com".into(),
        repo: "o/app".into(),
        number: n,
    }
}

async fn row_with_pr(h: &H, n: u64) -> RowId {
    let id = h.feature("Login").await;
    let patch = RowPatch {
        pr: Some(Some(pr(n))),
        ..Default::default()
    };
    h.call(Command::RowUpdate {
        id: id.clone(),
        patch,
    })
    .await;
    id
}

#[tokio::test]
async fn a_skill_run_adds_a_task_on_the_prs_row_or_opens_a_review_row() {
    let h = H::new();
    let row = row_with_pr(&h, 7).await;
    let Reply::Created { id } = h
        .call(Command::PrSkill {
            pr: pr(7),
            skill: PrSkillKind::Review,
        })
        .await
    else {
        panic!()
    };
    let t = h.task(&TaskId(id)).await;
    assert_eq!((t.kind, t.row_id), (TaskKind::CodeReview, row));

    h.call(Command::PrSkill {
        pr: pr(8),
        skill: PrSkillKind::Summary,
    })
    .await;
    let b = h.board().await;
    let review = b.rows.iter().find(|r| r.row.pr == Some(pr(8))).unwrap();
    assert_eq!(review.row.kind, RowKind::PrReview);
}

#[tokio::test]
async fn a_skill_asked_again_for_the_same_commit_is_the_same_task() {
    let h = H::new();
    row_with_pr(&h, 7).await;
    let ask = async |skill| match h.call(Command::PrSkill { pr: pr(7), skill }).await {
        Reply::Created { id } => TaskId(id),
        r => panic!("{r:?}"),
    };
    let first = ask(PrSkillKind::Review).await;
    assert_eq!(ask(PrSkillKind::Review).await, first, "it waits");
    assert_ne!(ask(PrSkillKind::Summary).await, first, "another skill");
    h.call(Command::TaskClose {
        id: first.clone(),
        resolution: Resolution::Done,
        note: None,
    })
    .await;
    assert_ne!(ask(PrSkillKind::Review).await, first, "it is done");
}

#[tokio::test]
async fn a_task_on_a_closed_row_is_refused() {
    let h = H::new();
    let row = h.feature("Login").await;
    h.call(Command::RowClose { id: row.clone() }).await;
    let before = h.tasks().await.len();
    for cmd in [
        Command::TaskCreate(NewTask::manual(row.clone(), "More")),
        Command::RowSplit { id: row.clone() },
    ] {
        let e = h.engine.call(cmd).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::Rule);
        assert!(e.message.contains("Reopen it first"), "{}", e.message);
    }
    assert_eq!(h.tasks().await.len(), before);
}

#[tokio::test]
async fn findings_and_the_summary_page_come_from_the_newest_reports() {
    let h = H::new();
    let row = row_with_pr(&h, 9).await;
    assert_eq!(
        h.call(Command::PrFindings { pr: pr(9) }).await,
        Reply::Findings(None)
    );
    let Reply::Created { id } = h
        .call(Command::PrSkill {
            pr: pr(9),
            skill: PrSkillKind::Review,
        })
        .await
    else {
        panic!()
    };
    let report = "Two things.\n\n```json\n{\"findings\":[{\"severity\":\"Low\",\"title\":\"Typo\"},{\"severity\":\"High\",\"title\":\"Leak\"}]}\n```";
    let add = |kind, md: &str, task: Option<TaskId>| {
        Command::ArtifactAdd(NewArtifact {
            row_id: Some(row.clone()),
            task_id: task,
            kind,
            title: "r".into(),
            content_md: md.into(),
            path: None,
        })
    };
    h.call(add(
        ArtifactKind::ReviewReport,
        report,
        Some(TaskId(id.clone())),
    ))
    .await;
    let Reply::Findings(Some(f)) = h.call(Command::PrFindings { pr: pr(9) }).await else {
        panic!()
    };
    assert_eq!(f.task, TaskId(id));
    assert_eq!(f.items[0].title, "Leak", "worst first");

    let e = h
        .engine
        .call(Command::PrPage { pr: pr(9) })
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound, "no summary yet");
    h.call(add(
        ArtifactKind::Summary,
        "# What it does\n\nFixes login.",
        None,
    ))
    .await;
    let Reply::Page { path, token } = h.call(Command::PrPage { pr: pr(9) }).await else {
        panic!()
    };
    assert_eq!(token.len(), 32);
    let html = std::fs::read_to_string(&path).unwrap();
    assert!(html.contains("Fixes login.") && html.contains("o/app #9"));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn the_inbox_and_robot_read_the_board_and_tfs_checks_need_ado() {
    let h = H::new();
    h.feature("Login").await;
    let Reply::Jobs(j) = h.call(Command::RobotJobs).await else {
        panic!()
    };
    assert!(j.done.is_empty());
    assert!(matches!(h.call(Command::InboxGet).await, Reply::Inbox(_)));
    let e = h.engine.call(Command::WorkItemChecks).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Unsupported);
}

#[tokio::test]
async fn inbox_rows_ask_the_host_only_for_prs_off_the_board() {
    use pabrica_core::ghplus::PrNeed;
    let provider = FakeProvider::default();
    let mut off_board = detail(PrState::Open, "x", "");
    off_board.snapshot.pr = pr(8);
    provider.details.lock().unwrap().insert(pr(8), off_board);
    let asks = provider.glance_asks.clone();
    let h = H::build(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        config(),
        provider,
        None,
    );
    let ask = |numbers: &[u64]| Command::InboxRows {
        prs: numbers.iter().copied().map(pr).collect(),
    };
    // Nobody knows PR 9, and asking twice for PR 8 is one ask.
    let Reply::InboxRows(rows) = h.call(ask(&[9, 8, 8])).await else {
        panic!()
    };
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].pr.number, rows[0].need), (8, PrNeed::Review));
    assert_eq!(*asks.lock().unwrap(), vec![vec![pr(9), pr(8)]]);
    // An account pabrica does not have is no error.
    let mut other = pr(8);
    other.provider = "github:elsewhere".into();
    let reply = h.call(Command::InboxRows { prs: vec![other] }).await;
    assert_eq!(reply, Reply::InboxRows(vec![]));
    assert_eq!(asks.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn inbox_rows_take_board_prs_from_the_last_poll() {
    let provider = FakeProvider::default();
    provider
        .details
        .lock()
        .unwrap()
        .insert(pr(7), detail(PrState::Open, "x", ""));
    let asks = provider.glance_asks.clone();
    let h = H::build(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        config(),
        provider,
        None,
    );
    row_with_pr(&h, 7).await;
    h.call(Command::PrGet {
        pr: pr(7),
        fresh: true,
    })
    .await;
    if h.board().await.rows[0].pr.is_none() {
        panic!("the row has no snapshot yet");
    }
    let reply = h.call(Command::InboxRows { prs: vec![pr(7)] }).await;
    let Reply::InboxRows(rows) = reply else {
        panic!()
    };
    assert_eq!(rows[0].need, pabrica_core::ghplus::PrNeed::Merge);
    assert!(asks.lock().unwrap().is_empty());
}
