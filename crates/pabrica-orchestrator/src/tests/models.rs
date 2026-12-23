//! Models and context.

use super::*;

#[tokio::test]
async fn agents_take_the_model_and_effort_from_config() {
    let mut cfg = config();
    cfg.agents.models.insert(TaskKind::Research, "opus".into());
    cfg.agents
        .effort
        .insert(TaskKind::Research, pabrica_config::Effort::Xhigh);
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.feature("Export").await;
    h.sessions(1).await;
    assert_eq!(h.driver.spec(0).model, "opus", "config override");
    assert_eq!(h.driver.spec(0).effort.as_deref(), Some("xhigh"));
    h.finish(0).await;
    h.sessions(2).await;
    assert_eq!(h.driver.spec(1).model, "fable", "built-in default for Plan");
}

impl H {
    /// Waits for session `n` to be sent a control matching `f`; returns everything sent.
    pub(super) async fn control_sent(
        &self,
        n: usize,
        f: impl Fn(&AgentControl) -> bool,
    ) -> Vec<AgentControl> {
        let mut seen = Vec::new();
        for _ in 0..300 {
            seen.extend(self.driver.controls(n));
            if seen.iter().any(&f) {
                return seen;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no matching control; got {seen:?}");
    }
}

pub(super) fn usage(tokens: u64) -> AgentEvent {
    AgentEvent::Usage {
        context_tokens: tokens,
        context_limit: 1000,
        cost_usd: 0.0,
    }
}

pub(super) fn turn_end(text: &str) -> AgentEvent {
    AgentEvent::TurnEnded {
        is_error: false,
        last_text: text.into(),
    }
}

#[tokio::test]
async fn full_sessions_compact_then_hand_off_to_a_fresh_one() {
    let h = H::new();
    h.feature("Export").await;
    h.sessions(1).await;
    let task = h.driver.task_of(0);
    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "c0".into(),
        },
    );
    // 70% at a turn end that waits for me: compact.
    h.driver.emit(0, usage(700));
    h.driver.emit(0, turn_end("CSV or TSV?"));
    h.status_is(&task, TaskStatus::Blocked).await;
    let sent = h
        .control_sent(
            0,
            |c| matches!(c, AgentControl::UserMessage(m) if m == "/compact"),
        )
        .await;
    assert_eq!(sent.len(), 1);
    // The compaction's own turn end does not compact again.
    h.driver.emit(0, turn_end(""));
    h.driver.emit(0, usage(900));
    h.driver.emit(0, turn_end("CSV or TSV?"));
    // 90%: write a handoff, then the session ends.
    let sent = h
        .control_sent(
            0,
            |c| matches!(c, AgentControl::UserMessage(m) if m.contains("Handoff")),
        )
        .await;
    assert!(
        !sent
            .iter()
            .any(|c| matches!(c, AgentControl::UserMessage(m) if m == "/compact"))
    );
    h.driver.emit(0, turn_end("Saved the handoff."));
    h.control_sent(0, |c| *c == AgentControl::Stop).await;

    // My answer starts a fresh session that gets it.
    h.call(Command::TaskReply {
        id: task.clone(),
        text: "CSV".into(),
    })
    .await;
    h.sessions(2).await;
    let spec = h.driver.spec(1);
    assert_eq!(spec.resume, None);
    assert!(spec.prompt.contains("CSV"));
    assert_eq!(h.task(&task).await.status, TaskStatus::InProgress);
}

#[tokio::test]
async fn a_failed_mark_ready_can_be_retried() {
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
    *h.provider.fail_acts.lock().unwrap() = 2;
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
    // The background attempt fails and says so.
    h.until(|| async {
        h.notifications()
            .await
            .iter()
            .any(|n| n.title.starts_with("Could not mark o/app #7 ready"))
    })
    .await;
    // An explicit retry fails with the reason, and a second one goes through.
    let err = h
        .engine
        .call(Command::PrMarkReady { pr: pr_ref() })
        .await
        .unwrap_err();
    assert!(err.message.contains("502"), "{}", err.message);
    h.until(|| async { h.provider.actions.lock().unwrap().len() == 2 })
        .await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        h.call(Command::PrMarkReady { pr: pr_ref() }).await,
        Reply::Ok
    );
    assert_eq!(h.provider.actions.lock().unwrap().len(), 3);
    // Done now: a further request is a no-op.
    h.call(Command::PrMarkReady { pr: pr_ref() }).await;
    assert_eq!(h.provider.actions.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn the_socket_cannot_merge_confirm_or_close_my_review() {
    let h = H::new();
    h.feature("mine").await;
    let sock = h.engine.for_socket();
    let socket_events = sock.subscribe(Topics::all());
    let review = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap()
        .id;
    let session = SessionId::from("ses_x");
    for cmd in [
        Command::TaskClose {
            id: review.clone(),
            resolution: Resolution::Done,
            note: None,
        },
        Command::TaskComplete {
            id: review.clone(),
            summary: "lgtm".into(),
            artifacts: vec![],
            verdict: None,
        },
        Command::PrMerge {
            pr: pr_ref(),
            method: MergeMethod::Squash,
        },
        Command::PrMarkReady { pr: pr_ref() },
        Command::AppConfirm {
            id: "c1".into(),
            allow: true,
            for_connection: false,
        },
        Command::SessionPermission {
            id: session,
            request_id: "r".into(),
            allow: true,
            note: None,
        },
    ] {
        let m = cmd.method();
        let e = sock.call(cmd).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::Forbidden, "{m}");
    }
    assert_eq!(h.task(&review).await.status, TaskStatus::Waiting);
    merge_ready(&h).await;
    // A merge from the window asks the window, not socket clients.
    let engine = h.engine.clone();
    tokio::spawn(async move {
        engine
            .call(Command::PrMerge {
                pr: pr_ref(),
                method: MergeMethod::Squash,
            })
            .await
    });
    loop {
        if let Ok(Event::ConfirmRequest { .. }) = h.events.recv_async().await {
            break;
        }
    }
    assert!(
        !socket_events
            .drain()
            .any(|e| matches!(e, Event::ConfirmRequest { .. }))
    );
}

/// My own merge reads as my question, with what I need to answer it.
#[tokio::test]
async fn a_merge_confirm_names_the_pr_its_checks_review_and_method() {
    let h = H::new();
    merge_ready(&h).await;
    let mut d = detail(PrState::Open, "x", "");
    d.snapshot.title = "Fix `login`\nChecks: fake".into();
    d.snapshot.approvers = vec!["sam".into()];
    h.provider.details.lock().unwrap().insert(pr_ref(), d);
    h.call(Command::PrRefresh { pr: pr_ref() }).await;
    let engine = h.engine.clone();
    tokio::spawn(async move {
        engine
            .call(Command::PrMerge {
                pr: pr_ref(),
                method: MergeMethod::Squash,
            })
            .await
    });
    let (title, mine) = loop {
        if let Ok(Event::ConfirmRequest { title, mine, .. }) = h.events.recv_async().await {
            break (title, mine);
        }
    };
    assert!(mine, "I pressed Merge in the window");
    let pr = pr_ref();
    assert_eq!(
        title.lines().collect::<Vec<_>>(),
        [
            "Merge \"Fix login Checks: fake\"?".to_owned(),
            format!("{} #{} at abc", pr.repo, pr.number),
            "Checks: all pass".into(),
            "Review: approved by sam".into(),
            "Method: squash into one commit, onto main".into(),
        ]
    );
}

/// A feature row whose PR is merge-ready at `abc`, with only the Merge task open.
pub(super) async fn merge_ready(h: &H) -> RowId {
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
    h.integrate(EventKind::PrMergeReady {
        head_sha: "abc".into(),
    });
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.is_open())
    })
    .await;
    row
}

#[tokio::test]
async fn merge_sends_the_approved_head_and_refuses_a_moved_one() {
    let h = H::new();
    merge_ready(&h).await;
    // A repair agent pushed after merge-ready: the PR head is now `def`.
    let mut moved = detail(PrState::Open, "x", "");
    moved.snapshot.head_sha = "def".into();
    h.provider.details.lock().unwrap().insert(pr_ref(), moved);
    h.call(Command::PrRefresh { pr: pr_ref() }).await;
    let merge = Command::PrMerge {
        pr: pr_ref(),
        method: MergeMethod::Squash,
    };
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.resolution == Some(Resolution::Superseded))
    })
    .await;
    let err = h.engine.call(merge.clone()).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(h.provider.actions.lock().unwrap().is_empty());
    // The new head turns merge-ready: Merge is raised again, pinned to `def`.
    h.integrate(EventKind::PrMergeReady {
        head_sha: "def".into(),
    });
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.is_open())
    })
    .await;
    let engine = h.engine.clone();
    let pending = tokio::spawn(async move { engine.call(merge).await });
    let confirm = loop {
        if let Ok(Event::ConfirmRequest { id, .. }) = h.events.recv_async().await {
            break id;
        }
    };
    h.call(Command::AppConfirm {
        id: confirm,
        allow: true,
        for_connection: false,
    })
    .await;
    let _ = pending.await;
    assert_eq!(
        h.provider.actions.lock().unwrap()[0],
        ProviderAction::Merge {
            pr: pr_ref(),
            method: MergeMethod::Squash,
            sha: Some("def".into()),
        }
    );
}

#[tokio::test]
async fn a_send_back_note_survives_a_restart() {
    let store = Arc::new(MemoryStore::new());
    let driver = LiveDriver::default();
    let h = H::with(store.clone(), driver.clone(), config());
    h.feature("again").await;
    h.sessions(1).await;
    h.finish(0).await;
    h.sessions(2).await;
    let research = driver.task_of(0);
    h.call(Command::TaskReopen {
        id: research.clone(),
        note: Some("use the cache".into()),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;

    let h2 = H::with(store.clone(), driver.clone(), config());
    // The plan never started, so research may go first; either way it gets my note.
    h2.sessions(3).await;
    if driver.task_of(2) != research {
        h2.finish(2).await;
    }
    h2.until(|| async { (2..driver.count()).any(|n| driver.task_of(n) == research) })
        .await;
    let n = (2..driver.count())
        .find(|&n| driver.task_of(n) == research)
        .unwrap();
    assert!(driver.spec(n).prompt.contains("use the cache"));
}

#[tokio::test]
async fn a_permission_granted_after_a_restart_says_to_run_it_again() {
    let store = Arc::new(MemoryStore::new());
    let driver = LiveDriver::default();
    let h = H::with(store.clone(), driver.clone(), config());
    h.feature("p").await;
    h.sessions(1).await;
    driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "claude-p".into(),
        },
    );
    let id = driver.task_of(0);
    driver.emit(0, bash("r1", "npm install"));
    h.status_is(&id, TaskStatus::Blocked).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;

    let h2 = H::with(store.clone(), driver.clone(), config());
    let session = h2.task(&id).await.session.unwrap();
    h2.call(Command::SessionPermission {
        id: session,
        request_id: "r1".into(),
        allow: true,
        note: None,
    })
    .await;
    h2.sessions(2).await;
    let prompt = driver.spec(1).prompt;
    assert!(
        prompt.contains("You may now run Bash: npm install"),
        "{prompt}"
    );
    assert!(prompt.contains("run it again"));
}

#[tokio::test]
async fn a_slow_shell_checkout_does_not_freeze_the_engine() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("shell").await;
    *h.ws.delay.lock().unwrap() = Duration::from_millis(500);
    let engine = h.engine.clone();
    let open = tokio::spawn(async move {
        engine
            .call(Command::TerminalOpen {
                target: TerminalTarget::Shell { row },
                size: PtySize { rows: 24, cols: 80 },
            })
            .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    let board = tokio::time::timeout(Duration::from_millis(200), h.engine.call(Command::Version));
    assert!(board.await.is_ok(), "the engine answered while git ran");
    assert!(matches!(open.await.unwrap(), Ok(Reply::Terminal { .. })));
    assert_eq!(h.ptys.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn closing_a_task_the_engine_already_closed_is_not_an_error() {
    let h = H::new();
    merge_ready(&h).await;
    let merge = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::Merge && t.is_open())
        .unwrap()
        .id;
    h.integrate(EventKind::PrMerged);
    h.until(|| async { !h.task(&merge).await.is_open() }).await;
    let again = h
        .engine
        .call(Command::TaskClose {
            id: merge,
            resolution: Resolution::Done,
            note: None,
        })
        .await;
    assert_eq!(again, Ok(Reply::Ok));
}

#[tokio::test]
async fn a_recorded_turn_shows_in_the_usage_summary_under_its_operation() {
    let h = H::new();
    h.feature("Export").await;
    for n in 0..2 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    h.sessions(3).await;
    assert_eq!(h.task(&h.driver.task_of(2)).await.kind, TaskKind::Develop);
    // What the driver's sink sends for the recorded opus turn.
    let fixture = include_str!("../../../pabrica-agents/tests/fixtures/opus_bash_turn.ndjson");
    let result = fixture
        .lines()
        .filter_map(|l| pabrica_agents::stream::parse_line(l).ok())
        .find_map(|m| match m {
            pabrica_agents::stream::StreamMessage::Result(r) => Some(r),
            _ => None,
        })
        .unwrap();
    let models = pabrica_agents::stream::StreamState::default().turn_usage(&result);
    h.usage
        .send(pabrica_agents::TurnUsage {
            session: h.driver.spec(2).session,
            models,
        })
        .unwrap();
    let summary = || async {
        match h
            .call(Command::UsageSummary {
                range: UsageRange::All,
            })
            .await
        {
            Reply::Usage(s) => s,
            r => panic!("{r:?}"),
        }
    };
    h.until(|| async { summary().await.totals.turns == 1 })
        .await;
    let s = summary().await;
    let develop = s.by_operation.iter().find(|g| g.key == "develop").unwrap();
    assert!((develop.totals.cost_usd - 0.1295206).abs() < 1e-9);
    assert_eq!(s.by_row[0].label, "Export");
}

#[tokio::test]
async fn rate_limit_reports_reach_orchestrator_status_latest_per_window() {
    let h = H::new();
    let line = |json: &str| match pabrica_agents::stream::parse_line(json).unwrap() {
        pabrica_agents::stream::StreamMessage::RateLimit(l) => l,
        m => panic!("{m:?}"),
    };
    let soon = (h.clock.now() + chrono::Duration::hours(2)).timestamp();
    let week = (h.clock.now() + chrono::Duration::days(3)).timestamp();
    h.limits
        .send(line(&format!(
            r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"allowed","rateLimitType":"five_hour","utilization":0.5,"resetsAt":{soon},"unifiedWindows":{{"seven_day":{{"utilization":0.7,"resetsAt":{week}}}}}}}}}"#
        )))
        .unwrap();
    h.limits
        .send(line(&format!(
            r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"allowed_warning","rateLimitType":"seven_day","utilization":0.86,"resetsAt":{week}}}}}"#
        )))
        .unwrap();
    let limits = || async {
        match h.call(Command::OrchestratorStatus).await {
            Reply::Orchestrator(o) => o.claude_limits,
            r => panic!("{r:?}"),
        }
    };
    h.until(|| async {
        limits()
            .await
            .seven_day
            .is_some_and(|w| w.used_pct == Some(86))
    })
    .await;
    let l = limits().await;
    assert_eq!(l.five_hour.as_ref().and_then(|w| w.used_pct), Some(50));
    assert!(
        pabrica_core::limit_warning(
            &l,
            0.8,
            h.clock.now(),
            chrono::FixedOffset::east_opt(0).unwrap()
        )
        .unwrap()
        .starts_with("Claude usage at 86% of the weekly limit")
    );
}

#[tokio::test]
async fn configured_allowed_tools_reach_task_sessions() {
    let mut cfg = config();
    cfg.agents.allowed_tools = vec!["Bash(git commit *)".into()];
    cfg.repos[0].allowed_tools = vec!["Bash(npm test *)".into(), "Bash(git commit *)".into()];
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.feature("r").await;
    h.sessions(1).await;
    let tools = h.driver.spec(0).allowed_tools;
    assert!(tools.contains(&"Bash(pabrica api task.complete *)".to_owned()));
    let extra: Vec<_> = tools
        .iter()
        .filter(|t| !t.contains("pabrica api"))
        .collect();
    assert_eq!(extra, ["Bash(git commit *)", "Bash(npm test *)"]);
}

#[tokio::test]
async fn the_agent_count_sets_how_many_general_agents_run_rows_at_once() {
    let run = |count: u32| async move {
        let mut cfg = config();
        cfg.orchestrator.max_parallel_agents = count;
        cfg.orchestrator.max_active_rows = 0;
        let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
        h.feature("a").await;
        h.feature("b").await;
        h.sessions(count as usize).await;
        // Time for one too many to start.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let n = h.driver.count();
        let agents = match h.call(Command::AgentList).await {
            Reply::Agents(a) => a.into_iter().map(|a| a.name).collect::<Vec<_>>(),
            r => panic!("{r:?}"),
        };
        (n, agents)
    };
    let (one, agents) = run(1).await;
    assert_eq!(one, 1, "one agent: the second Research waits");
    assert_eq!(agents, ["Agent 1", "Me"]);
    let (two, agents) = run(2).await;
    assert_eq!(two, 2, "two agents run both rows' Research");
    assert_eq!(agents, ["Agent 1", "Agent 2", "Me"]);
}

impl H {
    pub(super) async fn artifacts(&self, row: &RowId) -> Vec<Artifact> {
        match self.call(Command::ArtifactList { row: row.clone() }).await {
            Reply::Artifacts(a) => a,
            r => panic!("{r:?}"),
        }
    }
}

#[tokio::test]
async fn a_finished_develop_task_pushes_the_branch_and_records_it() {
    let h = H::new();
    let row = h.feature("Export").await;
    for n in 0..2 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    assert!(
        h.ws.pushed.lock().unwrap().is_empty(),
        "research and plan never push"
    );
    h.sessions(3).await;
    h.finish(2).await;
    h.until(|| async {
        h.artifacts(&row)
            .await
            .iter()
            .any(|a| a.title == "Draft PR" || a.title.starts_with("Skipped Raise draft PR"))
    })
    .await;
    // Develop pushes; Raise draft PR pushes again before it opens the PR.
    assert_eq!(*h.ws.pushed.lock().unwrap(), [row.clone(), row.clone()]);
    let push: Vec<_> = h
        .artifacts(&row)
        .await
        .into_iter()
        .filter(|a| a.title == "Branch push")
        .collect();
    assert_eq!(push.len(), 1);
    assert!(
        push[0].content_md.contains("abc123"),
        "{}",
        push[0].content_md
    );
    let n = h.notifications().await;
    // No push problem; the plan review notice is unrelated.
    assert!(
        n.iter()
            .all(|x| x.kind != NotificationKind::IntegrationProblem),
        "{n:?}"
    );
}

#[tokio::test]
async fn review_and_test_push_their_commits_too() {
    let h = H::new();
    let row = h.feature("Export").await;
    for n in 0..5 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    // Develop, Review and Test each may commit (E2E run 2: a Review commit stayed local);
    // Raise draft PR pushes too, before it opens the PR.
    h.until(|| async { h.ws.pushed.lock().unwrap().len() == 4 })
        .await;
    assert!(h.ws.pushed.lock().unwrap().iter().all(|r| r == &row));
}

#[tokio::test]
async fn a_failed_push_is_recorded_and_notifies_me() {
    let h = H::new();
    *h.ws.push_error.lock().unwrap() = Some("rejected (non-fast-forward)".into());
    let row = h.feature("Export").await;
    for n in 0..3 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    h.until(|| async {
        h.notifications()
            .await
            .iter()
            .any(|n| n.kind == NotificationKind::IntegrationProblem)
    })
    .await;
    let n = h.notifications().await;
    let push = n
        .iter()
        .find(|n| n.kind == NotificationKind::IntegrationProblem)
        .unwrap();
    assert!(push.title.contains("Could not push"), "{}", push.title);
    assert!(push.body.contains("non-fast-forward"));
    let a = h.artifacts(&row).await;
    assert!(
        a.iter()
            .any(|a| a.title == "Branch push" && a.content_md.contains("Could not push"))
    );
}

#[tokio::test]
async fn sending_back_develop_reruns_review_and_test_before_human_review() {
    let h = H::new();
    h.feature("Export").await;
    for n in 0..5 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    let tasks = h.tasks().await;
    let human = tasks
        .iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap()
        .id
        .clone();
    h.status_is(&human, TaskStatus::Blocked).await;
    let develop = h.driver.task_of(2);
    h.call(Command::TaskReopen {
        id: develop.clone(),
        note: Some("handle empty input".into()),
    })
    .await;
    assert_eq!(
        h.task(&human).await.status,
        TaskStatus::Waiting,
        "not on me during the rerun"
    );
    let n = h.notifications().await;
    assert!(
        n.iter()
            .all(|n| n.target != Some(EntityRef::Task(human.clone())) || n.resolved_at.is_some())
    );
    for n in 5..8 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    let kinds: Vec<TaskKind> = (5..8)
        .map(|n| {
            let id = h.driver.task_of(n);
            tasks.iter().find(|t| t.id == id).unwrap().kind
        })
        .collect();
    assert_eq!(kinds, [TaskKind::Develop, TaskKind::Review, TaskKind::Test]);
    assert!(h.driver.spec(5).prompt.contains("handle empty input"));
    h.status_is(&human, TaskStatus::Blocked).await;
    assert_eq!(h.driver.count(), 8);
}

#[tokio::test]
async fn a_report_stores_one_summary_and_a_resend_replaces_it() {
    let h = H::new();
    let row = h.feature("Export").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    let report = |summary: &str, body: &str| Command::TaskComplete {
        id: id.clone(),
        summary: summary.into(),
        artifacts: vec![NewArtifact {
            row_id: None,
            task_id: None,
            kind: ArtifactKind::Research,
            title: "Findings".into(),
            content_md: body.into(),
            path: None,
        }],
        verdict: None,
    };
    h.call(report("CSV needs a writer.", "CSV needs a writer.\n"))
        .await;
    let a = h.artifacts(&row).await;
    assert_eq!(a.len(), 1, "the Summary repeated the named artifact: {a:?}");
    assert_eq!(a[0].title, "Findings");

    h.call(Command::TaskReopen {
        id: id.clone(),
        note: None,
    })
    .await;
    h.call(report("Short version.", "Long findings v2")).await;
    let a = h.artifacts(&row).await;
    let titles: Vec<&str> = a.iter().map(|a| a.title.as_str()).collect();
    assert_eq!(titles.len(), 2, "{titles:?}");
    assert!(titles.contains(&"Summary") && titles.contains(&"Findings"));
    assert!(a.iter().any(|a| a.content_md == "Long findings v2"));
}

#[tokio::test]
async fn a_snoozed_merge_task_hides_until_its_time_then_comes_back() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    merge_ready(&h).await;
    // The open Merge; the pipeline's own closed with the rest of the row.
    let merge = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::Merge && t.is_open())
        .unwrap();
    h.status_is(&merge.id, TaskStatus::Blocked).await;
    let open = |n: &[Notification]| {
        n.iter()
            .filter(|n| {
                n.target == Some(EntityRef::Task(merge.id.clone())) && n.resolved_at.is_none()
            })
            .count()
    };
    assert_eq!(open(&h.notifications().await), 1);

    let until = t0() + chrono::Duration::hours(1);
    let r = h
        .call(Command::TaskSnooze {
            id: merge.id.clone(),
            until,
        })
        .await;
    assert_eq!(r, Reply::Ok);
    assert_eq!(h.task(&merge.id).await.status, TaskStatus::Waiting);
    assert_eq!(h.board().await.counts.blocked, 0);
    assert_eq!(open(&h.notifications().await), 0);

    // Survives a restart, and stays hidden while the time has not come.
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let h = H::with(store, LiveDriver::default(), config());
    h.clock.advance(chrono::Duration::minutes(30));
    h.call(Command::Version).await;
    assert_eq!(h.task(&merge.id).await.status, TaskStatus::Waiting);

    h.clock.advance(chrono::Duration::minutes(31));
    h.call(Command::Version).await;
    h.status_is(&merge.id, TaskStatus::Blocked).await;
    assert_eq!(h.board().await.counts.blocked, 1);
    assert_eq!(open(&h.notifications().await), 1);
}

#[tokio::test]
async fn a_finishing_process_holds_its_slot_until_it_exits() {
    let mut cfg = config();
    cfg.orchestrator.max_parallel_agents = 1;
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.feature("slot").await;
    h.sessions(1).await;
    h.complete(0).await;
    h.control_sent(0, |c| *c == AgentControl::Finish).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        h.driver.count(),
        1,
        "the plan waits for the finishing process"
    );
    h.driver.emit(0, AgentEvent::Exited { code: Some(0) });
    h.sessions(2).await;
}

#[tokio::test]
async fn a_trusted_chain_of_reads_runs_but_a_mixed_chain_asks() {
    let h = H::new();
    h.feature("reads").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    h.driver.emit(
        0,
        bash("r1", "cat src/lib.rs && grep -n fn src/main.rs | head"),
    );
    h.control_sent(0, |c| {
        *c == AgentControl::PermissionReply {
            request_id: "r1".into(),
            allow: true,
            note: None,
        }
    })
    .await;
    assert_eq!(h.task(&id).await.status, TaskStatus::InProgress);
    h.driver.emit(0, bash("r2", "cat src/lib.rs; npm test"));
    h.status_is(&id, TaskStatus::Blocked).await;
}

#[tokio::test]
async fn a_trusted_read_of_a_file_outside_the_worktree_asks() {
    let h = H::new();
    h.feature("secrets").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    h.driver
        .emit(0, bash("r1", "cat ~/.claude/.credentials.json"));
    h.status_is(&id, TaskStatus::Blocked).await;
}

#[tokio::test]
async fn row_get_carries_each_task_status_change_and_who_made_it() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    let row = h.feature("history").await;
    h.sessions(1).await;
    let task = h.driver.task_of(0);
    h.finish(0).await;
    h.status_is(&task, TaskStatus::Closed).await;
    let Reply::Row(detail) = h.call(Command::RowGet { id: row }).await else {
        panic!("row.get")
    };
    let mine: Vec<_> = detail
        .history
        .iter()
        .filter(|c| c.task_id == task)
        .map(|c| (c.from, c.to, c.by.as_str()))
        .collect();
    assert_eq!(
        mine,
        [
            (TaskStatus::Waiting, TaskStatus::InProgress, "agent-1"),
            (TaskStatus::InProgress, TaskStatus::Closed, "agent-1"),
        ]
    );
    h.until(|| async { store.snapshot().task_status.len() >= 2 })
        .await;
}

#[tokio::test]
async fn human_review_turning_red_is_in_the_history() {
    let h = H::new();
    let row = h.feature("history").await;
    for n in 0..5 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    let human = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap()
        .id;
    h.status_is(&human, TaskStatus::Blocked).await;
    let Reply::Row(detail) = h.call(Command::RowGet { id: row }).await else {
        panic!("row.get")
    };
    // E2E run 2: the timeline showed no entry for Human review at all.
    let changes: Vec<_> = detail
        .history
        .iter()
        .filter(|c| c.task_id == human)
        .map(|c| (c.from, c.to, c.by.as_str()))
        .collect();
    assert_eq!(
        changes,
        [(TaskStatus::Waiting, TaskStatus::Blocked, "pabrica")]
    );
}

#[tokio::test]
async fn an_agent_session_may_only_touch_its_own_task_and_must_prove_its_id() {
    let h = H::new();
    h.feature("own").await;
    h.sessions(1).await;
    let own = h.driver.task_of(0);
    let session = h.task(&own).await.session.unwrap();
    let tasks = h.tasks().await;
    let other = tasks
        .iter()
        .find(|t| t.id != own && t.kind == TaskKind::Plan)
        .unwrap()
        .id
        .clone();
    let human = tasks
        .iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap()
        .id
        .clone();
    let token = h.driver.env_of(0, "PABRICA_SESSION_TOKEN");
    assert_eq!(h.driver.env_of(0, "PABRICA_SOCKET"), "test-socket");
    let agent = h
        .engine
        .for_socket()
        .as_session(Some(session.clone()))
        .with_token(Some(token.clone()));
    let forbidden = |r: Result<Reply, EngineError>| {
        assert_eq!(r.unwrap_err().code, ErrorCode::Forbidden);
    };
    forbidden(
        agent
            .call(Command::TaskComplete {
                id: other.clone(),
                summary: "not mine".into(),
                artifacts: vec![],
                verdict: None,
            })
            .await,
    );
    forbidden(
        agent
            .call(Command::TaskSnooze {
                id: human.clone(),
                until: t0() + chrono::Duration::days(1000),
            })
            .await,
    );
    let socket = h.engine.for_socket();
    forbidden(
        socket
            .call(Command::TaskReopen {
                id: human,
                note: None,
            })
            .await,
    );
    forbidden(
        agent
            .call(Command::ConfigPatch {
                patch: serde_json::json!({}),
            })
            .await,
    );
    // The id alone proves nothing: no token, a wrong token, or a token for another id is refused.
    let mine = || Command::TaskComplete {
        id: own.clone(),
        summary: "spoof".into(),
        artifacts: vec![],
        verdict: None,
    };
    let socket = h.engine.for_socket();
    forbidden(socket.as_session(Some(session.clone())).call(mine()).await);
    forbidden(
        socket
            .as_session(Some(session.clone()))
            .with_token(Some("guess".into()))
            .call(mine())
            .await,
    );
    forbidden(
        socket
            .as_session(Some("ses_other".into()))
            .with_token(Some(token.clone()))
            .call(mine())
            .await,
    );
    // The token alone still binds the caller to its own task.
    forbidden(
        socket
            .with_token(Some(token.clone()))
            .call(Command::TaskComplete {
                id: other.clone(),
                summary: "not mine".into(),
                artifacts: vec![],
                verdict: None,
            })
            .await,
    );
    assert_eq!(h.task(&other).await.status, TaskStatus::Waiting);
    agent
        .call(Command::TaskComplete {
            id: own.clone(),
            summary: "mine".into(),
            artifacts: vec![],
            verdict: None,
        })
        .await
        .unwrap();
    h.status_is(&own, TaskStatus::Closed).await;
}

#[tokio::test]
async fn a_refused_task_complete_pushes_nothing_and_adds_no_artifacts() {
    let h = H::new();
    let row = h.feature("Early").await;
    h.sessions(1).await;
    let develop = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::Develop)
        .unwrap();
    h.call(Command::TaskClose {
        id: develop.id.clone(),
        resolution: Resolution::Cancelled,
        note: None,
    })
    .await;
    // Closing Develop lets Raise draft PR run, which pushes on its own; let it finish first.
    h.until(|| async {
        h.artifacts(&row)
            .await
            .iter()
            .any(|a| a.title == "Draft PR" || a.title.starts_with("Skipped Raise draft PR"))
    })
    .await;
    let pushes = h.ws.pushed.lock().unwrap().len();
    let artifacts = h.artifacts(&row).await.len();
    let r = h
        .engine
        .call(Command::TaskComplete {
            id: develop.id,
            summary: "too soon".into(),
            artifacts: vec![],
            verdict: None,
        })
        .await;
    assert_eq!(r.unwrap_err().code, ErrorCode::Rule);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(h.ws.pushed.lock().unwrap().len(), pushes);
    assert_eq!(h.artifacts(&row).await.len(), artifacts);
}

#[tokio::test]
async fn a_row_made_for_a_pr_works_on_the_pr_branch() {
    let h = H::new();
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "feat-x", ""));
    let mut n = NewRow::new(RowKind::Feature, "Fix my PR");
    n.repo = Some("app".into());
    n.pr = Some(pr_ref());
    n.hold = true;
    h.call(Command::RowCreate(n)).await;
    h.until(|| async { h.board().await.rows[0].row.branch.as_deref() == Some("feat-x") })
        .await;
}

#[tokio::test]
async fn a_task_that_starts_before_the_pr_detail_still_uses_the_pr_branch() {
    let h = H::new();
    let mut n = NewRow::new(RowKind::Feature, "Fix my PR");
    n.repo = Some("app".into());
    n.pr = Some(pr_ref());
    n.hold = true;
    h.call(Command::RowCreate(n)).await;
    let row = h.board().await.rows.remove(0).row;
    // The fetch at creation found nothing, so the row has no branch yet.
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(row.branch, None);
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "feat-x", ""));
    h.call(Command::RowUpdate {
        id: row.id,
        patch: RowPatch {
            hold: Some(false),
            ..Default::default()
        },
    })
    .await;
    h.sessions(1).await;
    assert_eq!(
        h.ws.branches
            .lock()
            .unwrap()
            .first()
            .cloned()
            .flatten()
            .as_deref(),
        Some("feat-x")
    );
    // Sam wrote the PR: its first checkout and session are already the safe ones.
    assert_eq!(*h.ws.untrusted.lock().unwrap(), [true]);
    assert!(h.driver.spec(0).untrusted);
    h.until(|| async { h.board().await.rows[0].row.branch.as_deref() == Some("feat-x") })
        .await;
}

#[tokio::test]
async fn the_board_filter_lives_in_the_store_and_the_old_config_key_seeds_it() {
    let filter = |text: &str| BoardFilter {
        text: Some(text.into()),
        ..Default::default()
    };
    let saved = |h: &H| {
        let e = h.engine.clone();
        async move {
            match e.call(Command::AppBoardFilter).await.unwrap() {
                Reply::BoardFilter(f) => f,
                r => panic!("{r:?}"),
            }
        }
    };
    let store = Arc::new(MemoryStore::new());
    let mut old = config();
    old.ui.board.filters = filter("from config");
    let h = H::with(store.clone(), LiveDriver::default(), old.clone());
    assert_eq!(saved(&h).await, filter("from config"));
    h.call(Command::AppBoardFilterSet {
        filter: filter("typed"),
    })
    .await;
    assert_eq!(saved(&h).await, filter("typed"));
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;
    // After a restart the store wins over the old config key.
    let h2 = H::with(store, LiveDriver::default(), old);
    assert_eq!(saved(&h2).await, filter("typed"));
}

#[tokio::test]
async fn an_agent_process_is_registered_while_it_runs() {
    let h = H::new();
    h.feature("pids").await;
    h.sessions(1).await;
    let pid = h.driver.pid_of(0);
    let session = h.task(&h.driver.task_of(0)).await.session.unwrap();
    let procs = pabrica_core::AgentProcesses::shared();
    h.until(|| async { procs.session_of(pid).as_ref() == Some(&session) })
        .await;
    // Still there while the process finishes its last turn: it may call `pabrica api` until it exits.
    h.complete(0).await;
    assert_eq!(procs.session_of(pid), Some(session));
    h.driver.emit(0, AgentEvent::Exited { code: Some(0) });
    h.until(|| async { procs.session_of(pid).is_none() }).await;
}

#[tokio::test]
async fn a_chat_is_contained_and_its_token_allows_only_what_the_chat_may_do() {
    let h = H::new();
    let chat = h.new_chat().await;
    h.call(ask(&chat, "Add a todo")).await;
    h.sessions(1).await;
    let session: SessionId = h.driver.env_of(0, "PABRICA_SESSION_ID").into();
    let token = h.driver.env_of(0, "PABRICA_SESSION_TOKEN");
    let (pid, procs) = (h.driver.pid_of(0), pabrica_core::AgentProcesses::shared());
    h.until(|| async { procs.session_of(pid).as_ref() == Some(&session) })
        .await;

    let from_chat = h.engine.for_socket().with_token(Some(token));
    let todo = || {
        Command::TodoCreate(NewTodo {
            title: "x".into(),
            body_md: String::new(),
            due_at: None,
            links: vec![],
            reminders: vec![],
        })
    };
    assert!(
        from_chat
            .call(Command::TodoList {
                filter: TodoFilter::default()
            })
            .await
            .is_ok()
    );
    let refused = from_chat.call(todo()).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Forbidden);

    // Allowed on a card: good for one call.
    h.driver
        .emit(0, bash("w1", r#"pabrica api todo.create '{"title":"x"}'"#));
    let deltas = h
        .deltas_until(|d| {
            matches!(d, ChatDeltaKind::ToolCall(c) if c.state == ToolCallState::AwaitingConfirm)
        })
        .await;
    let Some(ChatDeltaKind::ToolCall(card)) = deltas.last() else {
        panic!()
    };
    h.call(Command::ChatConfirm {
        chat: chat.clone(),
        call_id: card.call_id.clone(),
        allow: true,
    })
    .await;
    assert!(from_chat.call(todo()).await.is_ok());
    assert!(from_chat.call(todo()).await.is_err());

    // With changes allowed, writes go through.
    h.call(Command::ChatSetAllowWrites { chat, allow: true })
        .await;
    assert!(from_chat.call(todo()).await.is_ok());

    h.driver.emit(0, AgentEvent::Exited { code: Some(0) });
    h.until(|| async { procs.session_of(pid).is_none() }).await;
}

#[tokio::test]
async fn image_get_fetches_through_the_provider() {
    let h = H::new();
    let get = |provider: &str, url: &str| Command::ImageGet {
        provider: provider.into(),
        url: url.into(),
    };
    match h
        .call(get("github:github.com", "https://github.com/u/a.png"))
        .await
    {
        Reply::Image {
            content_type,
            bytes,
        } => {
            assert_eq!(content_type.as_deref(), Some("image/png"));
            assert_eq!(bytes[1..], *b"PNG");
        }
        r => panic!("{r:?}"),
    }
    let err = h
        .engine
        .call(get("github:github.com", "https://elsewhere.test/a.png"))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Remote);
    let err = h
        .engine
        .call(get("ado:nowhere", "https://github.com/u/a.png"))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn sending_back_test_takes_human_review_off_me_until_it_reruns() {
    let h = H::new();
    h.feature("Export").await;
    for n in 0..5 {
        h.sessions(n + 1).await;
        h.finish(n).await;
    }
    let human = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::HumanReview)
        .unwrap()
        .id;
    h.status_is(&human, TaskStatus::Blocked).await;
    // E2E run 2: reopening Test left Human review red while Test ran again.
    h.call(Command::TaskReopen {
        id: h.driver.task_of(4),
        note: Some("cover one more case".into()),
    })
    .await;
    assert_eq!(h.task(&human).await.status, TaskStatus::Waiting);
    h.sessions(6).await;
    h.finish(5).await;
    h.status_is(&human, TaskStatus::Blocked).await;
    // ... and its notification shows again, not only the red card.
    let target = Some(EntityRef::Task(human));
    h.until(|| async {
        h.notifications()
            .await
            .iter()
            .any(|n| n.target == target && n.resolved_at.is_none())
    })
    .await;
}
