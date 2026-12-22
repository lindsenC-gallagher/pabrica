//! Demo controls (U6): injected events, scripted agents, auto-play, clock and refusals.

use super::*;

fn demo(c: DemoCommand) -> Command {
    Command::Demo(c)
}

impl H {
    async fn demo_status(&self) -> DemoStatus {
        match self.call(demo(DemoCommand::Status)).await {
            Reply::Demo(s) => *s,
            r => panic!("{r:?}"),
        }
    }

    async fn pr_row(&self, title: &str) -> RowId {
        let row = self.feature(title).await;
        self.call(Command::RowUpdate {
            id: row.clone(),
            patch: RowPatch {
                pr: Some(Some(pr_ref())),
                ..Default::default()
            },
        })
        .await;
        row
    }

    /// The task a simulated agent is working on now, once there is one.
    async fn simulated_task(&self) -> TaskId {
        let first = || async {
            self.demo_status()
                .await
                .running
                .into_iter()
                .find(|r| r.simulated)
                .map(|r| r.task)
        };
        self.until(|| async { first().await.is_some() }).await;
        first().await.unwrap()
    }
}

#[tokio::test]
async fn demo_commands_are_refused_outside_the_demo_profile_and_from_the_socket() {
    let h = H::new();
    let e = h.engine.call(demo(DemoCommand::Status)).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Forbidden);
    assert!(e.message.contains("--demo"), "{}", e.message);

    let h = H::demo(config());
    let e = h
        .engine
        .for_socket()
        .call(demo(DemoCommand::Tick))
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::Forbidden);
    assert!(Command::Demo(DemoCommand::Tick).ui_only());
}

#[tokio::test]
async fn an_injected_mention_and_answer_reach_the_board_like_a_poll() {
    let h = H::demo(config());
    let row = h.pr_row("mention").await;
    let mention = EventKind::ClaudeMention {
        comment_id: "demo-1".into(),
        author: crate::sim::DEMO_LOGIN.into(),
        excerpt: "@claude why does this flicker?".into(),
        url: "https://github.com/o/r/pull/7#issuecomment-1".into(),
    };
    h.call(demo(DemoCommand::Event {
        row: row.clone(),
        kind: mention,
    }))
    .await;
    let task = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::ClaudeMention && t.row_id == row)
        .expect("my mention makes a task");
    assert_eq!(task.status, TaskStatus::InProgress);

    h.call(demo(DemoCommand::Event {
        row: row.clone(),
        kind: EventKind::ClaudeAnswered {
            comment_id: "demo-1".into(),
            author: "claude[bot]".into(),
            excerpt: "It re-sorts on every poll.".into(),
            url: "https://github.com/o/r/pull/7#issuecomment-2".into(),
            body: String::new(),
        },
    }))
    .await;
    h.status_is(&task.id, TaskStatus::Answered).await;

    h.call(demo(DemoCommand::Event {
        row: row.clone(),
        kind: EventKind::CiFailed {
            head_sha: "abc1234".into(),
            checks: vec!["build".into()],
        },
    }))
    .await;
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::FixCi && t.row_id == row)
    })
    .await;
}

#[tokio::test]
async fn an_event_on_a_row_without_a_pr_is_refused() {
    let h = H::demo(config());
    let row = h.feature("no pr").await;
    let e = h
        .engine
        .call(demo(DemoCommand::Event {
            row,
            kind: EventKind::PrMerged,
        }))
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidParams);
}

#[tokio::test]
async fn simulated_agents_complete_block_and_fail_without_claude() {
    let h = H::demo(config());
    h.feature("sim").await;
    let research = h.simulated_task().await;
    assert_eq!(h.driver.count(), 0, "the real driver never ran");

    h.call(demo(DemoCommand::Agent {
        task: research.clone(),
        act: DemoAct::Complete {
            summary: "found it".into(),
        },
    }))
    .await;
    h.status_is(&research, TaskStatus::Closed).await;

    let plan = h.simulated_task().await;
    assert_ne!(plan, research, "the next phase starts on its own");
    h.call(demo(DemoCommand::Agent {
        task: plan.clone(),
        act: DemoAct::Ask {
            question: "Slots or RRULE?".into(),
        },
    }))
    .await;
    h.status_is(&plan, TaskStatus::Blocked).await;

    let h = H::demo(config());
    h.feature("crash").await;
    let t = h.simulated_task().await;
    // A crash is retried once with resume; the second one blocks on me.
    for first in [true, false] {
        h.until(|| async { h.kit.as_ref().unwrap().agents.runs(&t) })
            .await;
        h.call(demo(DemoCommand::Agent {
            task: t.clone(),
            act: DemoAct::Crash,
        }))
        .await;
        if first {
            h.retry_after_crash(&t).await;
        }
    }
    h.status_is(&t, TaskStatus::Blocked).await;
}

#[tokio::test]
async fn auto_play_runs_research_then_stops_at_my_plan_review() {
    let h = H::demo(config());
    h.call(demo(DemoCommand::AutoPlay { secs: Some(1) })).await;
    assert_eq!(h.demo_status().await.autoplay_secs, Some(1));
    let row = h.feature("auto").await;
    let closed = || async {
        h.tasks()
            .await
            .iter()
            .filter(|t| t.row_id == row && t.status == TaskStatus::Closed)
            .count()
    };
    let plan_waits = || async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.row_id == row && t.block == Some(pabrica_core::BlockReason::PlanReview))
    };
    for _ in 0..60 {
        if closed().await >= 1 && plan_waits().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(closed().await >= 1, "research closes on its own");
    assert!(plan_waits().await, "the plan waits for my review");
}

#[tokio::test]
async fn real_agents_go_to_the_real_driver() {
    let h = H::demo(config());
    h.call(demo(DemoCommand::Agents { simulated: false })).await;
    h.feature("real").await;
    h.sessions(1).await;
    assert!(!h.demo_status().await.simulated);
}

#[tokio::test]
async fn fire_due_moves_the_clock_to_the_next_reminder() {
    let h = H::demo(config());
    let at = t0() + chrono::Duration::hours(3);
    h.call(Command::TodoCreate(NewTodo {
        title: "Send KPIs".into(),
        body_md: String::new(),
        due_at: None,
        links: vec![],
        reminders: vec![ReminderWhen::At { at }],
    }))
    .await;
    assert!(h.notifications().await.is_empty());
    h.call(demo(DemoCommand::FireDue)).await;
    h.call(demo(DemoCommand::Tick)).await;
    let n = h.notifications().await;
    assert!(
        n.iter().any(|n| n.kind == NotificationKind::Reminder),
        "{n:?}"
    );
    assert!(h.demo_status().await.clock_offset_secs >= 3 * 3600);
}

#[tokio::test]
async fn simulated_agents_on_a_yolo_row_decide_for_me_until_the_signoff() {
    let h = H::demo(config());
    h.call(demo(DemoCommand::AutoPlay { secs: Some(1) })).await;
    let mut n = NewRow::new(RowKind::Feature, "yolo");
    n.repo = Some("app".into());
    n.yolo = true;
    let row = match h.call(Command::RowCreate(n)).await {
        Reply::Created { id } => RowId(id),
        r => panic!("{r:?}"),
    };
    // Every agent phase is done, so the Signoff is what is left.
    let ready = || async {
        let ts: Vec<Task> = h
            .tasks()
            .await
            .into_iter()
            .filter(|t| t.row_id == row)
            .collect();
        ts.iter().any(|t| t.kind == TaskKind::Signoff)
            && ts
                .iter()
                // Mark ready and Merge come after the Signoff.
                .filter(|t| {
                    !matches!(
                        t.kind,
                        TaskKind::Signoff | TaskKind::MarkReady | TaskKind::Merge
                    )
                })
                .all(|t| t.status == TaskStatus::Closed)
    };
    for _ in 0..300 {
        if ready().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        ready().await,
        "the row reaches its Signoff: {:?}",
        h.tasks().await
    );
    assert_eq!(h.driver.count(), 0, "no real claude ran");
    let Reply::Decisions(ds) = h.call(Command::DecisionList { row: row.clone() }).await else {
        panic!("no decisions")
    };
    assert!(ds.iter().all(|d| d.yolo.on_behalf_of_user), "{ds:?}");
    for sig in [Significance::High, Significance::Medium, Significance::Low] {
        assert!(
            ds.iter().any(|d| d.yolo.significance == Some(sig)),
            "{sig:?}"
        );
    }
    assert!(
        ds.iter().any(|d| d.made_by.as_str() == "pabrica"),
        "a question was answered for me: {ds:?}"
    );
}

#[tokio::test]
async fn pagerduty_polls_run_on_the_engine_clock_so_a_time_jump_brings_the_next_one() {
    let mut cfg = config();
    cfg.pagerduty.enabled = true;
    cfg.pagerduty.poll_secs = 60;
    let h = H::demo(cfg);
    let polls = h.connector.1.clone();
    let count = || polls.load(std::sync::atomic::Ordering::SeqCst);
    // The first tick finds no token, says so, and waits a full interval.
    h.until(|| async {
        h.notifications()
            .await
            .iter()
            .any(|n| n.dedupe_key == "pagerduty:problem")
    })
    .await;
    h.secrets
        .set(&pabrica_config::pagerduty_secret(), "token")
        .unwrap();
    h.call(demo(DemoCommand::Tick)).await;
    assert_eq!(count(), 0);

    h.clock.advance(chrono::Duration::seconds(61));
    h.call(demo(DemoCommand::Tick)).await;
    h.until(|| async { count() == 1 }).await;
    h.call(demo(DemoCommand::Tick)).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(count(), 1, "not due yet");

    h.clock.advance(chrono::Duration::seconds(61));
    h.call(demo(DemoCommand::Tick)).await;
    h.until(|| async { count() == 2 }).await;
}

#[tokio::test]
async fn auto_play_gives_a_persons_comment_a_verdict_for_me_to_decide() {
    let h = H::demo(config());
    let row = h.pr_row("reviewed").await;
    h.call(demo(DemoCommand::AutoPlay { secs: Some(1) })).await;
    h.call(demo(DemoCommand::Event {
        row,
        kind: EventKind::ReviewThread {
            thread_id: "PRRT_1".into(),
            author: "sam".into(),
            is_bot: false,
            excerpt: "The last slot is lost".into(),
            url: "https://github.com/o/app/pull/7#discussion_r1".into(),
        },
    }))
    .await;
    let judged = || async {
        let tasks = h.tasks().await;
        tasks
            .into_iter()
            .find(|t| t.kind == TaskKind::TriageComment && t.status == TaskStatus::Blocked)
    };
    for _ in 0..60 {
        if judged().await.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let t = judged().await.expect("the comment is judged");
    let verdict = t.verdict.expect("with a verdict");
    assert!(verdict.agree && !verdict.ai_written);
    let Some(BlockReason::Question { text, .. }) = &t.block else {
        panic!("{:?}", t.block)
    };
    assert!(text.contains("The comment is right"), "{text}");
}

#[tokio::test]
async fn a_restart_keeps_the_demo_clock_and_auto_play() {
    let store = Arc::new(MemoryStore::new());
    let h = H::demo_on(store.clone(), config());
    h.call(demo(DemoCommand::AutoPlay { secs: Some(7) })).await;
    let at = t0() + chrono::Duration::hours(3);
    h.call(Command::TodoCreate(NewTodo {
        title: "Ring the site".into(),
        body_md: String::new(),
        due_at: None,
        links: vec![],
        reminders: vec![ReminderWhen::At { at }],
    }))
    .await;
    h.call(demo(DemoCommand::FireDue)).await;
    let before = h.demo_status().await;
    assert!(before.clock_offset_secs >= 3 * 3600);
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;

    let after = H::demo_on(store, config()).demo_status().await;
    assert_eq!(after.clock_offset_secs, before.clock_offset_secs);
    assert_eq!(after.autoplay_secs, Some(7));
}
