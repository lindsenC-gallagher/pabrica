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
