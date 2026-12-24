//! Engine flows end to end: features, bugs, reviews, repairs, polling and the API.

use super::*;

#[tokio::test]
async fn a_feature_runs_research_to_human_review_unattended() {
    let h = H::new();
    let row = h.feature("Export to CSV").await;
    for n in 0..5 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    let tasks = h.tasks().await;
    let human = tasks
        .iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap();
    h.status_is(&human.id, TaskStatus::Blocked).await;
    assert_eq!(h.driver.count(), 5, "no session for the human task");
    let kinds: Vec<TaskKind> = (0..5)
        .map(|n| {
            let id = h.driver.task_of(n);
            tasks.iter().find(|t| t.id == id).unwrap().kind
        })
        .collect();
    use TaskKind::*;
    assert_eq!(kinds, [Research, Plan, Develop, Review, Test]);
    // Later phases see what earlier ones left behind.
    assert!(h.driver.spec(1).prompt.contains("did 0"));
    // One worktree branch for the row, recorded on it.
    let b = h.board().await;
    assert!(
        b.rows[0]
            .row
            .branch
            .as_deref()
            .unwrap()
            .starts_with("pabrica/export-to-csv")
    );
    assert!(
        h.driver
            .spec(2)
            .cwd
            .to_string_lossy()
            .contains("export-to-csv")
    );
    let n = h.notifications().await;
    assert!(
        n.iter()
            .any(|n| n.kind == NotificationKind::HumanReviewReady
                && n.target == Some(EntityRef::Task(human.id.clone())))
    );
    assert_eq!(b.rows[0].row.id, row);
}

#[tokio::test]
async fn a_pabrica_row_is_one_dev_task_on_main_and_closes_with_its_record() {
    let mut cfg = config();
    cfg.repos[0].id = "pabrica".into();
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    let mut new = NewRow::new(RowKind::Pabrica, "The Copy button does nothing");
    new.body_md = "copy does nothing on the pod page".into();
    let Reply::Created { id } = h.call(Command::RowCreate(new)).await else {
        panic!("no row")
    };
    h.sessions(1).await;
    let task = h.task(&h.driver.task_of(0)).await;
    assert_eq!(task.kind, TaskKind::Develop);
    let prompt = h.driver.spec(0).prompt;
    assert!(
        prompt.contains("copy does nothing on the pod page"),
        "{prompt}"
    );
    let row = h.board().await.rows[0].row.clone();
    assert_eq!(row.repo, Some("pabrica".into()));
    assert_eq!(row.branch.as_deref(), Some("main"));

    let report = |summary: &str| Command::TaskComplete {
        id: task.id.clone(),
        summary: summary.into(),
        artifacts: vec![],
        verdict: None,
    };
    assert!(
        h.engine.call(report(" ")).await.is_err(),
        "it has no record"
    );
    h.call(report("The button had no handler. Fixed in abc123."))
        .await;
    h.driver.emit(0, AgentEvent::Exited { code: Some(0) });
    let detail = || async {
        match h
            .call(Command::RowGet {
                id: RowId(id.clone()),
            })
            .await
        {
            Reply::Row(d) => *d,
            r => panic!("{r:?}"),
        }
    };
    h.until(|| async { !detail().await.view.row.is_open() })
        .await;
    let d = detail().await;
    assert_eq!(d.view.tasks.len(), 1, "no review and nothing for me");
    let Reply::Task(t) = h
        .call(Command::TaskGet {
            id: task.id.clone(),
        })
        .await
    else {
        panic!("no task")
    };
    let kept = |a: &Artifact| a.content_md.contains("Fixed in abc123");
    assert!(t.artifacts.iter().any(kept), "{:?}", t.artifacts);
}

#[tokio::test]
async fn a_pabrica_row_needs_its_repo_in_config() {
    let h = H::new();
    let new = NewRow::new(RowKind::Pabrica, "A wish");
    let e = h.engine.call(Command::RowCreate(new)).await.unwrap_err();
    assert!(e.message.contains("Repositories"), "{e:?}");
}

#[tokio::test]
async fn a_prompt_row_plans_its_own_tasks_then_the_agents_run_them() {
    let h = H::new();
    let mut new = NewRow::new(RowKind::Prompt, "Add a CSV export");
    new.body_md = "Add a CSV export to the history page".into();
    new.repo = Some("app".into());
    let Reply::Created { id } = h.call(Command::RowCreate(new)).await else {
        panic!("no row")
    };
    let row = RowId(id);
    h.sessions(1).await;
    let plan = h.task(&h.driver.task_of(0)).await;
    assert_eq!(
        (plan.kind, plan.row_id.clone()),
        (TaskKind::Plan, row.clone())
    );
    let prompt = h.driver.spec(0).prompt;
    assert!(
        prompt.contains("Add a CSV export to the history page"),
        "{prompt}"
    );
    assert!(prompt.contains("task.create"), "{prompt}");

    // The planner creates the tasks through the API, as its own session.
    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "claude-0".into(),
        },
    );
    let agent = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(0, "PABRICA_SESSION_TOKEN")));
    let create = |kind: TaskKind, title: &str, deps: Vec<TaskId>| {
        let mut t = NewTask::manual(row.clone(), title);
        t.kind = kind;
        t.depends_on = deps;
        Command::TaskCreate(t)
    };
    let Ok(Reply::Created { id: dev }) = agent
        .call(create(TaskKind::Develop, "Build the export", vec![]))
        .await
    else {
        panic!("the planner may create tasks on its own row")
    };
    let dev = TaskId(dev);
    let Ok(Reply::Created { id: test }) = agent
        .call(create(TaskKind::Test, "Test the export", vec![dev.clone()]))
        .await
    else {
        panic!("no test task")
    };
    let test = TaskId(test);
    let made = h.task(&dev).await;
    assert_eq!(made.origin, TaskOrigin::Agent);
    assert!(made.depends_on.contains(&plan.id), "waits for the planner");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        h.driver.count(),
        1,
        "nothing starts while the planner works"
    );

    // Once the plan is done, the scheduler runs what it created, in order.
    h.finish(0).await;
    h.sessions(2).await;
    assert_eq!(h.driver.task_of(1), dev);
    h.finish(1).await;
    h.sessions(3).await;
    assert_eq!(h.driver.task_of(2), test);
}

#[tokio::test]
async fn focus_and_wip_hold_across_rows() {
    let mut cfg = config();
    cfg.orchestrator.max_active_rows = 1;
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.feature("first").await;
    h.feature("second").await;
    h.sessions(1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(h.driver.count(), 1, "the second row waits for focus");
    // Finishing research keeps the top row first: its plan starts, not the second row.
    h.finish(0).await;
    h.sessions(2).await;
    let t = h.task(&h.driver.task_of(1)).await;
    assert_eq!(t.kind, TaskKind::Plan);
}

#[tokio::test]
async fn several_questions_at_once_keep_their_items_and_notify_in_full() {
    let h = H::new();
    h.feature("q").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    let items = vec![
        QuestionItem {
            question: "Which DB? A. Postgres, B. SQLite".into(),
            recommended: Some("A".into()),
        },
        QuestionItem {
            question: "Keep the old API?".into(),
            recommended: None,
        },
    ];
    h.call(Command::TaskBlock {
        id: id.clone(),
        question: String::new(),
        questions: items.clone(),
    })
    .await;
    let t = h.task(&id).await;
    assert_eq!(
        t.block,
        Some(BlockReason::Question {
            text: "2 questions for you".into(),
            questions: items,
        })
    );
    let n = h.notifications().await;
    let q = n.iter().find(|n| n.kind == NotificationKind::AgentQuestion);
    let body = &q.expect("question notification").body;
    assert!(
        body.contains("**Question 2 of 2.** Keep the old API?"),
        "{body}"
    );
    assert!(body.contains("**Recommended:** A"), "{body}");
}

#[tokio::test]
async fn a_silent_turn_blocks_on_me_and_my_reply_resumes_it() {
    let h = H::new();
    h.feature("q").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "c0".into(),
        },
    );
    h.driver.emit(
        0,
        AgentEvent::TurnEnded {
            is_error: false,
            last_text: "Which auth library?".into(),
        },
    );
    h.status_is(&id, TaskStatus::Blocked).await;
    let t = h.task(&id).await;
    assert_eq!(
        t.block,
        Some(BlockReason::Question {
            text: "Which auth library?".into(),
            questions: Vec::new(),
        })
    );
    assert!(
        h.notifications()
            .await
            .iter()
            .any(|n| n.kind == NotificationKind::AgentQuestion)
    );
    h.call(Command::TaskReply {
        id: id.clone(),
        text: "Use oauth2".into(),
    })
    .await;
    assert_eq!(h.task(&id).await.status, TaskStatus::InProgress);
    // The answer went to the live session, and no new session was started.
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        h.driver
            .controls(0)
            .iter()
            .any(|c| matches!(c, AgentControl::UserMessage(text) if text.contains("oauth2")))
    );
    assert_eq!(h.driver.count(), 1);
    let n = h.notifications().await;
    assert!(
        n.iter()
            .all(|n| n.resolved_at.is_some() || n.kind != NotificationKind::AgentQuestion)
    );
}

#[tokio::test]
async fn task_agents_may_report_without_asking_and_cards_show_one_tool_name() {
    let h = H::new();
    h.feature("r").await;
    h.sessions(1).await;
    let tools = h.driver.spec(0).allowed_tools;
    assert!(tools.contains(&"Bash(pabrica api task.complete *)".to_owned()));
    assert!(tools.contains(&"Bash(pabrica api task.block *)".to_owned()));
    h.driver.emit(
        0,
        AgentEvent::ToolUse {
            name: "Bash".into(),
            summary: "Bash: ls".into(),
        },
    );
    tokio::time::sleep(Duration::from_millis(30)).await;
    let Reply::Sessions(s) = h.call(Command::SessionList { task: None }).await else {
        panic!("sessions")
    };
    assert_eq!(s[0].last_action.as_deref(), Some("Bash: ls"));
}

#[tokio::test]
async fn a_completed_task_lets_its_last_turn_finish_so_usage_is_kept() {
    let h = H::new();
    h.feature("u").await;
    h.sessions(1).await;
    h.finish(0).await;
    h.control_sent(0, |c| *c == AgentControl::Finish).await;
    assert!(!h.driver.controls(0).contains(&AgentControl::Stop));
}

#[tokio::test]
async fn a_heredoc_report_runs_without_asking_but_other_commands_still_ask() {
    let h = H::new();
    h.feature("h").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    let report = format!(
        "pabrica api task.complete - <<'EOF'\n{{\"id\":\"{id}\",\"summary\":\"Found it (see lib.js)\"}}\nEOF"
    );
    h.driver.emit(
        0,
        AgentEvent::PermissionRequest {
            request_id: "r1".into(),
            tool: "Bash".into(),
            input: serde_json::json!({ "command": report }),
        },
    );
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        h.driver
            .controls(0)
            .contains(&AgentControl::PermissionReply {
                request_id: "r1".into(),
                allow: true,
                note: None
            })
    );
    assert_eq!(h.task(&id).await.status, TaskStatus::InProgress);
    h.driver.emit(
        0,
        AgentEvent::PermissionRequest {
            request_id: "r2".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "pabrica api config.patch '{}'"}),
        },
    );
    h.status_is(&id, TaskStatus::Blocked).await;
}

#[tokio::test]
async fn permission_requests_block_and_allow_resumes() {
    let h = H::new();
    h.feature("p").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    h.driver.emit(
        0,
        AgentEvent::PermissionRequest {
            request_id: "r1".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "npm install"}),
        },
    );
    h.status_is(&id, TaskStatus::Blocked).await;
    let n = h.notifications().await;
    let ask = n
        .iter()
        .find(|n| n.kind == NotificationKind::AgentPermission)
        .unwrap();
    assert!(ask.title.contains("npm install"));
    // Pressing Allow on the toast runs its command.
    let allow = ask.actions.iter().find(|a| a.label == "Allow").unwrap();
    h.call(allow.command.clone()).await;
    assert_eq!(h.task(&id).await.status, TaskStatus::InProgress);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        h.driver
            .controls(0)
            .contains(&AgentControl::PermissionReply {
                request_id: "r1".into(),
                allow: true,
                note: None
            })
    );
    // The slot was not given away: still one session.
    assert_eq!(h.driver.count(), 1);
}

#[tokio::test]
async fn a_request_with_more_than_its_title_shows_has_no_one_click_allow() {
    let h = H::new();
    h.feature("p").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    let input = serde_json::json!({ "command": "npm install", "dangerouslyDisableSandbox": true });
    h.driver.emit(
        0,
        AgentEvent::PermissionRequest {
            request_id: "r1".into(),
            tool: "Bash".into(),
            input,
        },
    );
    h.status_is(&id, TaskStatus::Blocked).await;
    let n = h.notifications().await;
    let ask = n
        .iter()
        .find(|n| n.kind == NotificationKind::AgentPermission);
    let labels: Vec<&str> = (ask.unwrap().actions.iter())
        .map(|a| a.label.as_str())
        .collect();
    assert_eq!(labels, ["Open to review", "Deny"]);
}

#[tokio::test]
async fn a_multi_line_command_is_shown_whole_and_has_no_one_click_allow() {
    let h = H::new();
    h.feature("p").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    let command = "cat <<EOF > x\nhello\nEOF\nrm -rf ~";
    h.driver.emit(0, bash("r1", command));
    h.status_is(&id, TaskStatus::Blocked).await;
    let Some(BlockReason::PermissionRequest { detail, .. }) = h.task(&id).await.block else {
        panic!("not a permission block")
    };
    assert_eq!(detail, command);
    let n = h.notifications().await;
    let ask = n
        .iter()
        .find(|n| n.kind == NotificationKind::AgentPermission)
        .unwrap();
    assert!(ask.title.contains("+3 more lines"), "{}", ask.title);
    assert!(ask.body.contains("rm -rf ~"));
    let labels: Vec<&str> = ask.actions.iter().map(|a| a.label.as_str()).collect();
    assert_eq!(labels, ["Open to review", "Deny"]);
}

/// Starts a feature and lets its first task crash twice, so it blocks as Agent failed.
pub(super) async fn failed_task(h: &H) -> TaskId {
    h.feature("crash").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    let started = AgentEvent::Started {
        claude_session_id: "c0".into(),
    };
    h.driver.emit(0, started);
    h.driver.emit(0, AgentEvent::Exited { code: Some(1) });
    h.retry_after_crash(&id).await;
    h.sessions(2).await;
    h.driver.emit(1, AgentEvent::Exited { code: Some(1) });
    h.status_is(&id, TaskStatus::Blocked).await;
    id
}

#[tokio::test]
async fn try_again_resumes_the_failed_session_with_the_error_and_my_note() {
    let h = H::new();
    let id = failed_task(&h).await;
    let note = Some("The registry is back".to_owned());
    let r = h.call(Command::TaskRetry {
        id: id.clone(),
        note,
        fresh: false,
    });
    assert_eq!(r.await, Reply::Ok);
    h.sessions(3).await;
    let spec = h.driver.spec(2);
    assert_eq!(h.driver.task_of(2), id);
    assert_eq!(spec.resume.as_deref(), Some("c0"));
    assert!(
        spec.prompt.contains("stopped with an error"),
        "{}",
        spec.prompt
    );
    assert!(
        spec.prompt.ends_with("The registry is back"),
        "{}",
        spec.prompt
    );
}

#[tokio::test]
async fn start_over_runs_the_failed_task_on_a_fresh_session() {
    let h = H::new();
    let id = failed_task(&h).await;
    let r = h.call(Command::TaskRetry {
        id: id.clone(),
        note: None,
        fresh: true,
    });
    assert_eq!(r.await, Reply::Ok);
    h.sessions(3).await;
    assert_eq!(h.driver.task_of(2), id);
    assert_eq!(h.driver.spec(2).resume, None);
    assert_ne!(h.driver.spec(2).session, h.driver.spec(0).session);
}

#[tokio::test]
async fn only_a_failed_task_can_be_tried_again() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    h.feature("fine").await;
    let id = h.tasks().await[0].id.clone();
    let r = h.engine.call(Command::TaskRetry {
        id,
        note: None,
        fresh: false,
    });
    assert_eq!(r.await.unwrap_err().code, ErrorCode::Rule);
}

#[tokio::test]
async fn a_clone_that_is_not_free_sends_the_task_back_to_the_queue_not_blocked() {
    let h = H::new();
    *h.ws.ensure_error.lock().unwrap() = Some(format!(
        "{} app: C:\\c\\1: it has uncommitted changes",
        crate::state::NO_FREE_CLONE
    ));
    h.feature("dirty").await;
    // The failed launch never reaches the driver; the requeued task starts on the next pass.
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    assert_ne!(h.task(&id).await.status, TaskStatus::Blocked);
    assert!(h.task(&id).await.block.is_none());
}

#[tokio::test]
async fn a_crash_retries_once_with_resume_then_blocks() {
    let h = H::new();
    h.feature("crash").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "c0".into(),
        },
    );
    h.driver.emit(0, AgentEvent::Exited { code: Some(1) });
    h.retry_after_crash(&id).await;
    h.sessions(2).await;
    assert_eq!(h.driver.spec(1).resume.as_deref(), Some("c0"));
    assert_eq!(h.driver.task_of(1), id);
    h.driver.emit(1, AgentEvent::Exited { code: Some(1) });
    h.status_is(&id, TaskStatus::Blocked).await;
    assert!(matches!(
        h.task(&id).await.block,
        Some(BlockReason::AgentFailed { .. })
    ));
    assert!(
        h.notifications()
            .await
            .iter()
            .any(|n| n.kind == NotificationKind::AgentFailed && n.level == Level::Warning)
    );
}

#[tokio::test]
async fn a_ready_card_says_the_queue_is_paused_until_it_resumes() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    h.feature("held").await;
    let held = |b: &BoardSnapshot| b.rows[0].tasks.iter().any(|t| t.queue_paused);
    assert!(
        held(&h.board().await),
        "the first task waits only on the pause"
    );
    h.call(Command::OrchestratorResume).await;
    assert!(!held(&h.board().await));
}

#[tokio::test]
async fn pr_refresh_feeds_the_polled_events_in() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("refresh").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    let fail = EventKind::CiFailed {
        head_sha: "abc".into(),
        checks: vec!["build".into()],
    };
    *h.provider.refreshed.lock().unwrap() = vec![IntegrationEvent::new(
        EntityRef::Pr(pr_ref()),
        fail,
        h.clock.now(),
    )];
    h.call(Command::PrRefresh { pr: pr_ref() }).await;
    h.until(|| async { h.tasks().await.iter().any(|t| t.kind == TaskKind::FixCi) })
        .await;
}

#[tokio::test]
async fn row_folder_readies_the_workspace_and_names_it() {
    let h = H::new();
    let row = h.feature("files").await;
    match h.call(Command::RowFolder { id: row }).await {
        Reply::Folder { path, untrusted } => {
            assert!(!path.as_os_str().is_empty());
            assert!(!untrusted, "my own feature row");
        }
        r => panic!("{r:?}"),
    }
}

/// The engine runs language servers (lsp.*), and never on someone else's code (E5).
#[tokio::test]
async fn language_servers_run_in_the_engine_and_never_on_someone_elses_code() {
    let h = H::new();
    let mine = h.feature("files").await;
    let folder = match h.call(Command::RowFolder { id: mine.clone() }).await {
        Reply::Folder { path, .. } => path,
        r => panic!("{r:?}"),
    };
    // A file of no known language: no server, nothing to say, and nothing started.
    let open = Command::LspOpen {
        row: mine.clone(),
        path: folder.join("README.md"),
        text: "# hi".into(),
    };
    assert_eq!(h.call(open).await, Reply::LspStatus(LspStatus::default()));
    let e = h
        .engine
        .call(Command::LspRequest {
            row: mine.clone(),
            path: folder.join("README.md"),
            method: "workspace/executeCommand".into(),
            params: serde_json::Value::Null,
        })
        .await
        .unwrap_err();
    assert!(e.message.contains("not a request"), "{}", e.message);
    assert_eq!(h.call(Command::LspStop { row: mine }).await, Reply::Ok);

    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "feat", ""));
    h.integrate(EventKind::ReviewRequested);
    h.until(|| async {
        h.board()
            .await
            .rows
            .iter()
            .any(|r| r.row.kind == RowKind::PrReview)
    })
    .await;
    let theirs = h
        .board()
        .await
        .rows
        .into_iter()
        .find(|r| r.row.kind == RowKind::PrReview)
        .unwrap()
        .row
        .id;
    match h
        .call(Command::LspOpen {
            row: theirs.clone(),
            path: folder.join("a.ts"),
            text: String::new(),
        })
        .await
    {
        Reply::LspStatus(LspStatus {
            server: None,
            note: Some(n),
        }) => {
            assert!(n.contains("someone else's code"), "{n}")
        }
        r => panic!("{r:?}"),
    }
    let e = h
        .engine
        .call(Command::LspRequest {
            row: theirs,
            path: folder.join("a.ts"),
            method: "textDocument/hover".into(),
            params: serde_json::Value::Null,
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::Rule);
    // Only the window may call them.
    assert!(
        Command::LspStop {
            row: RowId::from("r")
        }
        .ui_only()
    );
}

#[tokio::test]
async fn update_branch_merges_and_pushes_and_a_conflict_makes_a_resolve_task() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("behind").await;
    let e = h
        .engine
        .call(Command::RowUpdateBranch { id: row.clone() })
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::Rule, "no PR yet");
    h.call(Command::RowUpdate {
        id: row.clone(),
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    let r = h.call(Command::RowUpdateBranch { id: row.clone() }).await;
    assert_eq!(r, Reply::BranchUpdated(BranchUpdate::Merged));
    assert_eq!(*h.ws.pushed.lock().unwrap(), std::slice::from_ref(&row));
    *h.ws.merge.lock().unwrap() = Some(MergeOutcome::Conflict {
        head_sha: "abc".into(),
    });
    let r = h.call(Command::RowUpdateBranch { id: row }).await;
    assert_eq!(r, Reply::BranchUpdated(BranchUpdate::Conflict));
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::ResolveConflict)
    })
    .await;
}

#[tokio::test]
async fn refresh_all_makes_every_provider_poll_everything_now() {
    let h = H::new();
    assert_eq!(h.call(Command::PrRefreshAll).await, Reply::Ok);
    assert_eq!(*h.provider.all_due.lock().unwrap(), 1);
}

#[tokio::test]
async fn a_row_with_no_repo_says_so_instead_of_an_os_error() {
    let h = H::new();
    let row = match h
        .call(Command::RowCreate(NewRow::new(
            RowKind::WorkItem,
            "no repo",
        )))
        .await
    {
        Reply::Created { id } => RowId(id),
        r => panic!("{r:?}"),
    };
    let e = h
        .engine
        .call(Command::RowFolder { id: row })
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
    assert!(e.message.contains("no repo"), "{}", e.message);
}

#[tokio::test]
async fn an_event_task_kind_switched_off_is_not_made() {
    let mut cfg = config();
    cfg.orchestrator.event_tasks_off.insert(TaskKind::FixCi);
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("ci off").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    h.integrate(EventKind::CiFailed {
        head_sha: "abc".into(),
        checks: vec!["build".into()],
    });
    h.integrate(EventKind::MergeConflict {
        head_sha: "abc".into(),
    });
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::ResolveConflict)
    })
    .await;
    assert!(!h.tasks().await.iter().any(|t| t.kind == TaskKind::FixCi));
}

#[tokio::test]
async fn repeat_ci_failures_make_one_task() {
    let h = H::new();
    // Paused, so the repair task stays Waiting and can be superseded.
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("ci").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    let fail = EventKind::CiFailed {
        head_sha: "abc".into(),
        checks: vec!["build".into()],
    };
    h.integrate(fail.clone());
    h.integrate(fail);
    h.call(Command::Version).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    let n = h
        .tasks()
        .await
        .iter()
        .filter(|t| t.kind == TaskKind::FixCi)
        .count();
    assert_eq!(n, 1);
    // A green commit supersedes the repair nobody started.
    h.integrate(EventKind::CiPassed {
        head_sha: "def".into(),
    });
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::FixCi && t.resolution == Some(Resolution::Superseded))
    })
    .await;
}

pub(super) fn claude_mention(id: &str, author: &str) -> EventKind {
    EventKind::ClaudeMention {
        comment_id: id.into(),
        author: author.into(),
        excerpt: "@claude why is this slow?".into(),
        url: format!("https://github.com/o/r/pull/7#issuecomment-{id}"),
    }
}

#[tokio::test]
async fn my_claude_mention_runs_on_github_then_turns_answered_for_me() {
    let h = H::new();
    let row = h.feature("mention").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    let mentions = || async {
        h.tasks()
            .await
            .into_iter()
            .filter(|t| t.kind == TaskKind::ClaudeMention)
            .collect::<Vec<_>>()
    };
    // Resent until the poller has told the engine who I am; the key dedupes the repeats.
    h.until(|| async {
        h.integrate(claude_mention("1", "sam"));
        h.integrate(claude_mention("2", "octo-me"));
        !mentions().await.is_empty()
    })
    .await;
    let found = mentions().await;
    assert_eq!(found.len(), 1, "only my own @claude makes a task");
    let id = found[0].id.clone();
    assert_eq!(found[0].status, TaskStatus::InProgress);
    assert_eq!(found[0].assignee, None);
    assert_eq!(found[0].session, None, "no local agent runs it");

    h.integrate(EventKind::ClaudeAnswered {
        comment_id: "2".into(),
        author: "claude[bot]".into(),
        excerpt: "It sorts on every poll.".into(),
        url: "https://github.com/o/r/pull/7#issuecomment-3".into(),
        body: String::new(),
    });
    h.status_is(&id, TaskStatus::Answered).await;
    let t = h.task(&id).await;
    assert_eq!(t.assignee, Some(AgentId::me()));
    assert_eq!(
        t.answer.map(|a| a.excerpt),
        Some("It sorts on every poll.".into())
    );
    let note = h
        .notifications()
        .await
        .into_iter()
        .find(|n| n.kind == NotificationKind::ClaudeAnswered)
        .expect("a Claude answered notification");
    assert_eq!(note.target, Some(EntityRef::Task(id.clone())));

    h.call(Command::TaskClose {
        id: id.clone(),
        resolution: Resolution::Done,
        note: None,
    })
    .await;
    h.status_is(&id, TaskStatus::Closed).await;
    let note = h
        .notifications()
        .await
        .into_iter()
        .find(|n| n.kind == NotificationKind::ClaudeAnswered)
        .unwrap();
    assert!(note.resolved_at.is_some(), "closing it clears the toast");
}

#[tokio::test]
async fn my_claude_mention_on_an_issue_opens_a_row_that_closes_when_read() {
    const ISSUE: &str = "https://github.com/acme/web/issues/5";
    let h = H::new();
    let on_issue = |kind: EventKind| {
        let ev = IntegrationEvent::new(EntityRef::Url(ISSUE.into()), kind, h.clock.now());
        h.events_in.send(vec![ev]).unwrap();
    };
    let issue_rows = || async {
        h.board()
            .await
            .rows
            .into_iter()
            .filter(|r| r.row.title == "Issue acme/web#5")
            .collect::<Vec<_>>()
    };
    h.until(|| async {
        on_issue(claude_mention("1", "sam"));
        on_issue(claude_mention("2", "octo-me"));
        !issue_rows().await.is_empty()
    })
    .await;
    let rows = issue_rows().await;
    assert_eq!(rows.len(), 1, "one row per issue");
    assert_eq!(rows[0].row.kind, RowKind::Personal);
    assert_eq!(rows[0].row.body_md, ISSUE);
    let tasks: Vec<Task> = rows[0].tasks.iter().map(|t| t.task.clone()).collect();
    assert_eq!(
        tasks.len(),
        1,
        "only my own @claude makes a task: {tasks:?}"
    );
    let id = tasks[0].id.clone();

    on_issue(EventKind::ClaudeAnswered {
        comment_id: "2".into(),
        author: "claude[bot]".into(),
        excerpt: "It loops on the redirect.".into(),
        url: format!("{ISSUE}#issuecomment-3"),
        body: String::new(),
    });
    h.status_is(&id, TaskStatus::Answered).await;

    h.call(Command::TaskClose {
        id: id.clone(),
        resolution: Resolution::Done,
        note: None,
    })
    .await;
    h.until(|| async { !issue_rows().await[0].row.is_open() })
        .await;
    // A repeat of the handled mention does not open the row again.
    on_issue(claude_mention("2", "octo-me"));
    h.feature("barrier").await;
    assert_eq!(issue_rows().await.len(), 1);
}

#[tokio::test]
async fn my_mention_waits_for_an_identity_that_failed_at_start() {
    let provider = FakeProvider::default();
    *provider.identity_failures.lock().unwrap() = 1;
    let h = H::build(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        config(),
        provider,
        None,
    );
    let row = h.feature("mention").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    // Sent once: the start-up identity call failed, so the event waits for a second one.
    h.integrate(claude_mention("2", "octo-me"));
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::ClaudeMention)
    })
    .await;
}

#[tokio::test]
async fn a_refused_token_is_not_polled_every_interval() {
    let provider = FakeProvider {
        refuse: true,
        ..FakeProvider::default()
    };
    let polls = provider.polls.clone();
    let _h = H::build(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        config(),
        provider,
        Some(Duration::from_millis(10)),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        *polls.lock().unwrap(),
        1,
        "the poller backs off after a sign-in failure"
    );
}

#[tokio::test]
async fn an_unanswered_merge_confirm_expires() {
    let h = H::new();
    merge_ready(&h).await;
    let engine = h.engine.clone();
    let merge = tokio::spawn(async move {
        engine
            .call(Command::PrMerge {
                pr: pr_ref(),
                method: MergeMethod::Squash,
            })
            .await
    });
    while !matches!(
        h.events.recv_async().await.unwrap(),
        Event::ConfirmRequest { .. }
    ) {}
    h.clock.advance(chrono::Duration::minutes(11));
    h.feature("tick").await;
    let err = merge.await.unwrap().unwrap_err();
    assert_eq!(err.code, ErrorCode::Denied);
    assert!(h.provider.actions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn merge_waits_for_confirm_then_cleanup_closes_the_row() {
    let h = H::new();
    let row = h.feature("merge me").await;
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "x", ""));
    h.call(Command::RowUpdate {
        id: row.clone(),
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    // Close the pipeline by hand so only the merge flow is left.
    for t in h.tasks().await {
        let _ = h
            .engine
            .call(Command::TaskClose {
                id: t.id,
                resolution: Resolution::Done,
                note: None,
            })
            .await;
    }
    let base = h.driver.count();
    // Past the 30 s window that groups toasts for one row.
    h.clock.advance(chrono::Duration::seconds(31));
    h.integrate(EventKind::PrMergeReady {
        head_sha: "abc".into(),
    });
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.status == TaskStatus::Blocked)
    })
    .await;
    let n = h.notifications().await;
    let ready = n
        .iter()
        .find(|n| n.kind == NotificationKind::MergeReady)
        .unwrap();
    h.until(|| async { h.notifier.shown().iter().any(|s| s.id == ready.id) })
        .await;
    // Merge from the toast: the engine asks for a confirmation first.
    let merge = ready.actions.iter().find(|a| a.label == "Merge").unwrap();
    let engine = h.engine.clone();
    let cmd = merge.command.clone();
    let pending = tokio::spawn(async move { engine.call(cmd).await });
    let confirm = loop {
        if let Ok(Event::ConfirmRequest { id, .. }) = h.events.recv_async().await {
            break id;
        }
    };
    assert!(h.provider.actions.lock().unwrap().is_empty());
    h.call(Command::AppConfirm {
        id: confirm,
        allow: true,
        for_connection: false,
    })
    .await;
    assert_eq!(pending.await.unwrap(), Ok(Reply::Ok));
    assert!(matches!(
        h.provider.actions.lock().unwrap()[0],
        ProviderAction::Merge { .. }
    ));
    // Merged: the merge task closes and an agent gets the cleanup.
    let cleanup_session = || async {
        for n in base..h.driver.count() {
            if h.task(&h.driver.task_of(n)).await.kind == TaskKind::CleanupMerged {
                return Some(n);
            }
        }
        None
    };
    h.until(|| async { cleanup_session().await.is_some() })
        .await;
    let n = cleanup_session().await.unwrap();
    assert!(
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.resolution == Some(Resolution::Done))
    );
    h.finish(n).await;
    h.until(|| async { !h.board().await.rows[0].row.is_open() })
        .await;
    // The folder goes once every agent of the row has ended.
    for n in 0..h.driver.count() {
        h.driver.emit(n, AgentEvent::Exited { code: Some(0) });
    }
    h.until(|| async { h.ws.removed.lock().unwrap().contains(&row) })
        .await;
    assert!(
        h.notifications()
            .await
            .iter()
            .any(|n| n.kind == NotificationKind::RowClosed)
    );
}

#[tokio::test]
async fn closing_human_review_marks_the_pr_ready() {
    let h = H::new();
    let row = h.feature("ready").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    let human = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap();
    h.call(Command::TaskClose {
        id: human.id,
        resolution: Resolution::Done,
        note: None,
    })
    .await;
    h.until(|| async {
        h.provider
            .actions
            .lock()
            .unwrap()
            .contains(&ProviderAction::MarkReady(pr_ref()))
    })
    .await;
    // The board then sends `pr.mark_ready` too: no second call to the provider.
    h.call(Command::PrMarkReady { pr: pr_ref() }).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(h.provider.actions.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn review_requests_become_pr_review_rows_that_close_on_merge() {
    let h = H::new();
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "feat", "Implements AB#55"));
    h.integrate(EventKind::ReviewRequested);
    h.until(|| async { h.board().await.rows.len() == 1 }).await;
    let row = h.board().await.rows.remove(0);
    assert_eq!(row.row.kind, RowKind::PrReview);
    assert_eq!(row.row.pr, Some(pr_ref()));
    h.integrate(EventKind::PrMerged);
    h.until(|| async { !h.board().await.rows[0].row.is_open() })
        .await;
}

#[tokio::test]
async fn my_reset_approval_and_my_comments_on_someone_elses_pr_become_tasks() {
    let h = H::new();
    // Nobody else approves, so the reset needs me.
    let mut waiting = detail(PrState::Open, "feat", "");
    waiting.snapshot.review = ReviewDecision::ReviewRequired;
    h.provider.details.lock().unwrap().insert(pr_ref(), waiting);
    // No row tracks the PR yet: the reset opens a PR review row, like a review request.
    h.integrate(EventKind::MyApprovalReset {
        head_sha: "abc1234".into(),
    });
    let kind_of = |k: TaskKind| move |t: &Task| t.kind == k;
    h.until(|| async { h.tasks().await.iter().any(kind_of(TaskKind::ReReview)) })
        .await;
    let row = h.board().await.rows.remove(0).row;
    assert_eq!(row.kind, RowKind::PrReview);
    let again = h
        .tasks()
        .await
        .into_iter()
        .find(kind_of(TaskKind::ReReview))
        .unwrap();
    assert_eq!(again.status, TaskStatus::Blocked);
    assert!(again.is_assigned_to_me());
    assert_eq!(again.block, Some(BlockReason::HumanReview));
    let n = h.notifications().await;
    assert!(
        n.iter()
            .any(|n| n.kind == NotificationKind::HumanReviewReady
                && n.title.starts_with("Your approval was reset"))
    );

    // My comments: an FYI makes nothing, a change request waits on the author.
    let comment = |id: &str, text: &str| EventKind::MyReviewComment {
        thread_id: id.into(),
        excerpt: text.into(),
        url: format!("https://github.com/o/app/pull/7#discussion_{id}"),
        wants_change: comment_wants_change(text),
    };
    h.integrate(comment("T1", "fyi: this pattern is fine"));
    h.integrate(comment("T2", "Cap the backoff at 30 seconds"));
    h.until(|| async { h.tasks().await.iter().any(kind_of(TaskKind::AwaitAuthor)) })
        .await;
    let waiting = h
        .tasks()
        .await
        .into_iter()
        .find(kind_of(TaskKind::AwaitAuthor))
        .unwrap();
    assert_eq!(waiting.status, TaskStatus::Waiting);
    assert_eq!(
        h.tasks()
            .await
            .iter()
            .filter(|t| t.origin != TaskOrigin::Pipeline)
            .count(),
        2,
        "the FYI made no task"
    );
    h.call(Command::RowUpdate {
        id: row.id.clone(),
        patch: RowPatch {
            hold: Some(false),
            ..Default::default()
        },
    })
    .await;
    // The pipeline starts; the comment still waits on the author.
    h.sessions(1).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    for n in 0..h.driver.count() {
        assert_ne!(h.driver.task_of(n), waiting.id);
    }

    h.integrate(EventKind::MyCommentAnswered {
        thread_id: "T2".into(),
        reply_id: "C9".into(),
        author: "sam".into(),
        excerpt: "Capped it at 30s".into(),
        url: "https://github.com/o/app/pull/7#discussion_C9".into(),
    });
    // Finish the other review sessions until one picks up the check.
    let check = loop {
        let mut found = None;
        for n in 0..h.driver.count() {
            if h.driver.task_of(n) == waiting.id {
                found = Some(n);
            }
        }
        if let Some(n) = found {
            break n;
        }
        let n = h.driver.count() - 1;
        if h.task(&h.driver.task_of(n)).await.is_open() {
            h.finish(n).await;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let t = h.task(&waiting.id).await;
    assert_eq!(t.kind, TaskKind::CheckReply);
    assert!(t.body_md.contains("Capped it at 30s"));
    assert!(
        h.driver.spec(check).untrusted,
        "someone else's code: read only"
    );
    let verdict = "1. Made? Yes.\n2. Right? Yes, the cap is applied in backoff().";
    h.call(Command::TaskBlock {
        id: waiting.id.clone(),
        question: verdict.into(),
        questions: Vec::new(),
    })
    .await;
    let t = h.task(&waiting.id).await;
    assert_eq!(t.status, TaskStatus::Blocked);
    assert!(t.is_assigned_to_me(), "mine to verify");
    let arts = match h
        .call(Command::ArtifactList {
            row: row.id.clone(),
        })
        .await
    {
        Reply::Artifacts(a) => a,
        r => panic!("{r:?}"),
    };
    assert!(
        arts.iter()
            .any(|a| a.title == "Reply verdict" && a.content_md == verdict)
    );

    // I approve again: the review-again task is done.
    h.integrate(EventKind::MyApproved {
        head_sha: "abc1234".into(),
    });
    h.until(|| async { h.task(&again.id).await.resolution == Some(Resolution::Done) })
        .await;
}

#[tokio::test]
async fn someone_elses_pr_is_reviewed_read_only_after_i_release_it() {
    let h = H::new();
    // The workspace's note on where the PR's diff is reaches the reviewer.
    *h.ws.brief.lock().unwrap() = Some("The diff is in .pabrica-review/pr.diff".into());
    // Not approved yet, so the summary and review run.
    let mut waiting = detail(PrState::Open, "feat", "");
    waiting.snapshot.review = ReviewDecision::ReviewRequired;
    h.provider.details.lock().unwrap().insert(pr_ref(), waiting);
    h.integrate(EventKind::ReviewRequested);
    h.until(|| async { h.board().await.rows.len() == 1 }).await;
    let row = h.board().await.rows.remove(0).row;
    assert!(row.hold, "an auto-tracked review starts on hold");
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(h.driver.count(), 0);
    h.call(Command::RowUpdate {
        id: row.id,
        patch: RowPatch {
            hold: Some(false),
            ..Default::default()
        },
    })
    .await;
    h.sessions(1).await;
    assert!(h.driver.spec(0).untrusted);
    assert!(
        h.driver
            .spec(0)
            .system_append
            .ends_with("\n\nThe diff is in .pabrica-review/pr.diff")
    );
    let id = h.driver.task_of(0);
    h.driver.emit(0, bash("r1", "npm install"));
    h.driver.emit(0, bash("r2", "pabrica api task.get '{}'"));
    h.driver.emit(0, bash("r3", "pabrica api task.get & calc"));
    h.driver.emit(0, bash("r4", "cat a.rs; ls"));
    h.driver.emit(0, bash("r5", "pabrica api row.create '{}'"));
    h.driver.emit(
        0,
        bash(
            "r6",
            "pabrica api task.block '{\"id\":\"task_other\",\"question\":\"q\"}'",
        ),
    );
    let seen = Mutex::new(Vec::new());
    h.until(|| async {
        let mut s = seen.lock().unwrap();
        s.extend(h.driver.controls(0));
        s.len() >= 6
    })
    .await;
    let allowed: Vec<(String, bool)> = seen
        .into_inner()
        .unwrap()
        .into_iter()
        .filter_map(|c| match c {
            AgentControl::PermissionReply {
                request_id, allow, ..
            } => Some((request_id, allow)),
            _ => None,
        })
        .collect();
    assert_eq!(
        allowed,
        vec![
            ("r1".into(), false),
            ("r2".into(), true),
            ("r3".into(), false),
            ("r4".into(), false),
            ("r5".into(), false),
            ("r6".into(), false)
        ]
    );
    assert_eq!(h.task(&id).await.status, TaskStatus::InProgress);
}

#[tokio::test]
async fn a_pr_on_a_rows_branch_is_linked() {
    let h = H::new();
    h.feature("Branchy").await;
    h.sessions(1).await;
    let branch = h.board().await.rows[0].row.branch.clone().unwrap();
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, &branch, ""));
    h.integrate(EventKind::PrOpened { draft: true });
    h.until(|| async { h.board().await.rows[0].row.pr == Some(pr_ref()) })
        .await;
}

#[tokio::test]
async fn a_pr_on_the_same_branch_in_another_repo_is_not_linked() {
    let h = H::new();
    h.feature("Branchy").await;
    h.sessions(1).await;
    let branch = h.board().await.rows[0].row.branch.clone().unwrap();
    let other = PrRef {
        repo: "someone/else".into(),
        ..pr_ref()
    };
    let mut d = detail(PrState::Open, &branch, "");
    d.snapshot.pr = other.clone();
    h.provider.details.lock().unwrap().insert(other.clone(), d);
    let ev = IntegrationEvent::new(
        EntityRef::Pr(other),
        EventKind::PrOpened { draft: true },
        t0(),
    );
    h.events_in.send(vec![ev]).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(h.board().await.rows[0].row.pr, None);
}

#[tokio::test]
async fn sessions_resume_after_a_restart() {
    let store = Arc::new(MemoryStore::new());
    let driver = LiveDriver::default();
    let h = H::with(store.clone(), driver.clone(), config());
    h.feature("survive").await;
    h.sessions(1).await;
    let id = driver.task_of(0);
    driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "claude-xyz".into(),
        },
    );
    h.until(|| async {
        store
            .snapshot()
            .sessions
            .iter()
            .any(|s| s.claude_session_id.as_deref() == Some("claude-xyz"))
    })
    .await;
    // Kill the engine mid-session.
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;

    let h2 = H::with(store.clone(), driver.clone(), config());
    h2.sessions(2).await;
    let spec = driver.spec(1);
    assert_eq!(spec.resume.as_deref(), Some("claude-xyz"));
    assert_eq!(spec.prompt, "Continue where you stopped.");
    assert_eq!(driver.task_of(1), id);
    assert_eq!(h2.task(&id).await.status, TaskStatus::InProgress);
}

#[tokio::test]
async fn the_first_tick_prunes_old_read_notifications_and_keeps_unread_ones() {
    let store = Arc::new(MemoryStore::new());
    let old = |key: &str, read: bool| Notification {
        id: NotificationId::new(),
        kind: NotificationKind::MergeReady,
        level: Level::Info,
        title: key.into(),
        body: String::new(),
        target: None,
        actions: vec![],
        dedupe_key: key.into(),
        created_at: t0() - chrono::Duration::days(100),
        read_at: read.then(t0),
        resolved_at: None,
    };
    let (read, unread) = (old("old-read", true), old("old-unread", false));
    store
        .apply(vec![
            Change::Notification(read.clone()),
            Change::Notification(unread.clone()),
        ])
        .await
        .unwrap();
    let h = H::with(store, LiveDriver::default(), config());
    h.until(|| async { !h.notifications().await.iter().any(|n| n.id == read.id) })
        .await;
    assert!(h.notifications().await.iter().any(|n| n.id == unread.id));
}

#[tokio::test]
async fn done_on_the_windows_toast_of_a_reminder_finishes_the_todo() {
    let h = H::new();
    *h.notifier.press.lock().unwrap() = Some(1);
    h.call(Command::TodoCreate(NewTodo {
        title: "Send KPIs".into(),
        body_md: String::new(),
        due_at: None,
        links: vec![],
        reminders: vec![ReminderWhen::At {
            at: t0() + chrono::Duration::minutes(5),
        }],
    }))
    .await;
    h.clock.advance(chrono::Duration::minutes(6));
    h.call(Command::Version).await;
    h.until(|| async {
        let n = h.notifications().await;
        n.len() == 1 && n[0].resolved_at.is_some() && n[0].read_at.is_some()
    })
    .await;
}

#[tokio::test]
async fn reminders_fire_once_even_after_a_restart() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    let at = t0() + chrono::Duration::minutes(5);
    h.call(Command::TodoCreate(NewTodo {
        title: "Send KPIs".into(),
        body_md: String::new(),
        due_at: None,
        links: vec![],
        reminders: vec![ReminderWhen::At { at }],
    }))
    .await;
    assert!(h.notifications().await.is_empty());
    h.clock.advance(chrono::Duration::minutes(6));
    h.call(Command::Version).await;
    let n = h.notifications().await;
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].kind, NotificationKind::Reminder);
    h.until(|| async { h.notifier.shown().len() == 1 }).await;
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let h2 = H::with(store, LiveDriver::default(), config());
    h2.clock.advance(chrono::Duration::minutes(10));
    h2.call(Command::Version).await;
    assert_eq!(h2.notifications().await.len(), 1);
}

#[tokio::test]
async fn history_folds_quick_revisits_and_keeps_pins() {
    let h = H::new();
    let row = h.feature("visited").await;
    let target = EntityRef::Row(row);
    for _ in 0..2 {
        h.call(Command::HistoryRecord {
            target: target.clone(),
        })
        .await;
    }
    h.clock.advance(chrono::Duration::minutes(2));
    h.call(Command::HistoryRecord {
        target: target.clone(),
    })
    .await;
    let list = match h
        .call(Command::HistoryList {
            filter: HistoryFilter::default(),
        })
        .await
    {
        Reply::History(l) => l,
        r => panic!("{r:?}"),
    };
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].title, "visited");
    h.call(Command::HistoryPin {
        target: target.clone(),
        pinned: true,
    })
    .await;
    h.call(Command::HistoryClear { before: None }).await;
    match h.call(Command::HistoryRecent { limit: 15 }).await {
        Reply::Recent(r) => assert!(r[0].pinned),
        r => panic!("{r:?}"),
    }
}

#[tokio::test]
async fn pause_stops_new_work() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    h.feature("held").await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(h.driver.count(), 0);
    h.call(Command::OrchestratorResume).await;
    h.sessions(1).await;
}

#[tokio::test]
async fn send_back_reopens_with_my_note() {
    let h = H::new();
    h.feature("again").await;
    h.sessions(1).await;
    h.finish(0).await;
    h.sessions(2).await;
    let research = h.driver.task_of(0);
    h.call(Command::TaskReopen {
        id: research.clone(),
        note: Some("cover the edge cases".into()),
    })
    .await;
    // The one architect is on the plan; research goes next once it is free.
    h.finish(1).await;
    h.until(|| async { (2..h.driver.count()).any(|n| h.driver.task_of(n) == research) })
        .await;
    let n = (2..h.driver.count())
        .find(|&n| h.driver.task_of(n) == research)
        .unwrap();
    assert!(h.driver.spec(n).prompt.contains("cover the edge cases"));
}

#[tokio::test]
async fn take_over_of_a_simulated_session_starts_a_new_claude() {
    let h = H::new();
    h.feature("demo").await;
    h.sessions(1).await;
    let task = h.driver.task_of(0);
    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: format!("{}s1", crate::sim::SIM_SESSION_PREFIX),
        },
    );
    let session = loop {
        let t = h.task(&task).await;
        if let Some(s) = t.session
            && h.store_has_claude_id().await
        {
            break s;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let size = PtySize { rows: 24, cols: 80 };
    let r = h
        .call(Command::TerminalOpen {
            target: TerminalTarget::Session { id: session },
            size,
        })
        .await;
    assert!(matches!(r, Reply::Terminal { .. }), "{r:?}");
    let pty = h.ptys.0.lock().unwrap()[0].spec.clone();
    assert!(pty.args.is_empty(), "{:?}", pty.args);
    assert!(pty.cwd.is_dir());
}

#[tokio::test]
async fn take_over_pauses_the_agent_and_hands_back_on_exit() {
    let h = H::new();
    h.feature("by hand").await;
    h.sessions(1).await;
    let task = h.driver.task_of(0);
    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "claude-1".into(),
        },
    );
    let session = loop {
        let t = h.task(&task).await;
        if let Some(s) = t.session
            && h.store_has_claude_id().await
        {
            break s;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let size = PtySize { rows: 24, cols: 80 };
    let id = match h
        .call(Command::TerminalOpen {
            target: TerminalTarget::Session {
                id: session.clone(),
            },
            size,
        })
        .await
    {
        Reply::Terminal { id } => id,
        r => panic!("{r:?}"),
    };
    // The headless process was told to stop, and its exit is not a crash.
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(h.driver.controls(0).contains(&AgentControl::Stop));
    h.driver.emit(0, AgentEvent::Exited { code: Some(0) });
    let pty = h.ptys.0.lock().unwrap()[0].spec.clone();
    assert_eq!(pty.args, ["--resume", "claude-1"]);
    assert!(
        pty.env
            .iter()
            .any(|(k, v)| k == "PABRICA_TASK_ID" && v == &task.0)
    );
    assert!(
        pty.env
            .iter()
            .any(|(k, v)| k == "PABRICA_SOCKET" && v == "test-socket")
    );

    // Output before the first resize waits for the view.
    let term = h.engine.subscribe(Topics::terminal(id));
    let out = h.ptys.0.lock().unwrap()[0].output.clone();
    out.send(b"hello".to_vec()).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(term.is_empty());
    h.call(Command::TerminalResize { id, size }).await;
    let first = match tokio::time::timeout(Duration::from_secs(2), term.recv_async()).await {
        Ok(Ok(Event::TerminalOutput { bytes, .. })) => bytes,
        e => panic!("{e:?}"),
    };
    assert_eq!(first, b"hello");
    h.call(Command::TerminalInput {
        id,
        bytes: b"y".to_vec(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let inputs: Vec<PtyInput> = h.ptys.0.lock().unwrap()[0].input.drain().collect();
    assert!(inputs.contains(&PtyInput::Bytes(b"y".to_vec())));
    assert_eq!(h.task(&task).await.status, TaskStatus::InProgress);
    assert_eq!(h.driver.count(), 1, "no agent restarts while I hold it");

    // I close the terminal without finishing: the agent resumes the same session.
    h.call(Command::TerminalClose { id }).await;
    let pty = h.ptys.0.lock().unwrap().remove(0);
    drop(pty.output);
    pty.exited.send(Some(0)).unwrap();
    drop(out);
    h.sessions(2).await;
    assert_eq!(h.driver.spec(1).resume.as_deref(), Some("claude-1"));
    assert_eq!(h.driver.task_of(1), task);
}

pub(super) fn with_github_account() -> Config {
    let mut c = config();
    c.integrations.github.push(
        serde_json::from_value(serde_json::json!({"id": "github:work", "host": "github.com"}))
            .unwrap(),
    );
    c
}

pub(super) fn github_draft(token: &str) -> IntegrationDraft {
    IntegrationDraft::Github {
        host: "github.com".into(),
        token: token.into(),
    }
}

#[tokio::test]
async fn integration_test_uses_the_typed_token_then_the_saved_one() {
    let mut cfg = with_github_account();
    cfg.network.proxy = Some("http://proxy.corp:8080".into());
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    let test = |t: &str| {
        h.engine.call(Command::IntegrationTest {
            draft: github_draft(t),
        })
    };
    match test("typed").await {
        Ok(Reply::Identity(me)) => assert_eq!(me.login, "octo-me"),
        r => panic!("{r:?}"),
    }
    // Blank and nothing saved: a clear message, no connection attempt.
    let err = test(" ").await.unwrap_err();
    assert!(err.message.contains("No token"), "{}", err.message);

    h.secrets
        .set(&SecretKey("github:work".into()), "saved")
        .unwrap();
    assert!(matches!(test("").await, Ok(Reply::Identity(_))));
    let err = test("bad").await.unwrap_err();
    assert!(err.message.contains("refused the token"), "{}", err.message);

    let seen = h.connector.0.lock().unwrap().clone();
    let tokens: Vec<&str> = seen.iter().map(|(_, t, _)| t.as_str()).collect();
    assert_eq!(tokens, ["typed", "saved", "bad"]);
    assert!(seen.iter().all(|(id, _, proxy)| id.0 == "github:work"
        && proxy.as_deref() == Some("http://proxy.corp:8080")));
}

#[tokio::test]
async fn integration_status_lists_accounts_that_are_not_connected() {
    let h = H::with(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        with_github_account(),
    );
    match h.call(Command::IntegrationStatus).await {
        Reply::Integrations(list) => {
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].id.0, "github:work");
            assert_eq!(list[0].state, HealthState::AuthFailed);
            assert!(list[0].message.as_deref().unwrap().contains("save a token"));
        }
        r => panic!("{r:?}"),
    }
}

impl H {
    /// Each configured account's status line, by id.
    pub(super) async fn status(&self) -> HashMap<String, String> {
        match self.call(Command::IntegrationStatus).await {
            Reply::Integrations(list) => list
                .into_iter()
                .map(|h| (h.id.0, h.message.unwrap_or_default()))
                .collect(),
            r => panic!("{r:?}"),
        }
    }

    pub(super) async fn set_token(&self, id: &str, token: &str) {
        let key = SecretKey(id.into());
        let r = self.call(Command::SecretSet {
            key,
            value: token.into(),
        });
        assert_eq!(r.await, Reply::Ok);
    }
}

#[tokio::test]
async fn tokens_and_accounts_apply_without_a_restart() {
    let mut cfg = with_github_account();
    cfg.integrations.gitlab.push(
        serde_json::from_value(
            serde_json::json!({"id": "gitlab:lab", "base_url": "https://gitlab.example"}),
        )
        .unwrap(),
    );
    let h = H::with(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        cfg.clone(),
    );
    assert!(h.status().await["github:work"].contains("save a token"));

    h.set_token("github:work", "t1").await;
    h.set_token("gitlab:lab", "g1").await;
    assert_eq!(h.factory.built("github:work"), ["t1"]);
    assert_eq!(h.status().await["github:work"], "Not checked yet");

    // The same token again changes nothing; a new one rebuilds only that account.
    h.set_token("github:work", "t1").await;
    h.set_token("github:work", "t2").await;
    assert_eq!(h.factory.built("github:work"), ["t1", "t2"]);
    assert_eq!(h.factory.built("gitlab:lab"), ["g1"]);

    // An edited account is rebuilt; an untouched one keeps running.
    cfg.integrations.github[0].claude_bot = "my-claude[bot]".into();
    h.config.set(cfg.clone());
    h.until(|| async { h.factory.built("github:work").len() == 3 })
        .await;
    assert_eq!(h.factory.built("gitlab:lab"), ["g1"]);

    // A removed account stops; a removed token disconnects.
    cfg.integrations.github.clear();
    h.config.set(cfg.clone());
    h.until(|| async { !h.status().await.contains_key("github:work") })
        .await;
    let key = SecretKey("gitlab:lab".into());
    assert_eq!(h.call(Command::SecretDelete { key }).await, Reply::Ok);
    assert!(h.status().await["gitlab:lab"].contains("save a token"));
}

#[tokio::test]
async fn a_new_network_proxy_rebuilds_every_provider_with_it() {
    let mut cfg = with_github_account();
    let h = H::with(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        cfg.clone(),
    );
    h.set_token("github:work", "t1").await;
    assert_eq!(h.factory.proxies("github:work"), [None]);

    cfg.network.proxy = Some("http://proxy.corp:8080".into());
    h.config.set(cfg.clone());
    h.until(|| async { h.factory.built("github:work").len() == 2 })
        .await;
    let want = Some("http://proxy.corp:8080".to_owned());
    assert_eq!(h.factory.proxies("github:work"), [None, want]);
}

#[tokio::test]
async fn app_action_refuses_a_name_the_window_does_not_have() {
    let h = H::new();
    let act = |name: &str| Command::AppAction { name: name.into() };
    // Before the window reports its names, any name goes through.
    assert!(h.engine.call(act("pabrica::Nope")).await.is_ok());
    h.call(Command::AppSetActions {
        names: vec!["pabrica::ShowTodo".into()],
    })
    .await;
    assert!(h.engine.call(act("pabrica::ShowTodo")).await.is_ok());
    let err = h.engine.call(act("pabrica::Nope")).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidParams);
    assert!(err.message.contains("pabrica::Nope"), "{}", err.message);
}

#[tokio::test]
async fn cache_clear_is_supported() {
    let h = H::new();
    assert_eq!(h.call(Command::CacheClear).await, Reply::Ok);
}
