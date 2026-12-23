//! Review 3 findings.

use super::*;

/// The next confirm card: its id, title and whether it offers "this connection".
pub(super) async fn next_confirm(h: &H) -> (String, String, bool) {
    loop {
        if let Ok(Event::ConfirmRequest {
            id,
            title,
            per_connection,
            ..
        }) = h.events.recv_async().await
        {
            return (id, title, per_connection);
        }
    }
}

pub(super) fn confirm(id: String, allow: bool, for_connection: bool) -> Command {
    Command::AppConfirm {
        id,
        allow,
        for_connection,
    }
}

pub(super) fn patch() -> Command {
    Command::ConfigPatch {
        patch: serde_json::json!({ "ui": {} }),
    }
}

#[tokio::test]
async fn a_tokenless_socket_client_needs_my_ok_for_trust_sensitive_writes() {
    let h = H::new();
    h.feature("owned").await;
    h.sessions(1).await;
    let owned = h.driver.task_of(0);
    let sock = h.engine.for_socket().with_connection(7);
    let spawn = |s: &EngineHandle, c: Command| {
        let s = s.clone();
        tokio::spawn(async move { s.call(c).await })
    };
    // Reads and other writes pass as before.
    assert!(sock.call(Command::OrchestratorStatus).await.is_ok());
    assert!(
        tokio::time::timeout(
            Duration::from_secs(2),
            sock.call(Command::NotificationRead { ids: vec![] })
        )
        .await
        .unwrap()
        .is_ok()
    );

    // config.patch waits for a card; Allow once runs it.
    let call = spawn(&sock, patch());
    let (id, title, per_connection) = next_confirm(&h).await;
    assert!(
        title.starts_with("An API client wants to change your settings"),
        "{title}"
    );
    assert!(!per_connection, "settings ask each time");
    h.call(confirm(id, true, false)).await;
    assert_eq!(call.await.unwrap(), Ok(Reply::Ok));

    // A write to the task an agent works on asks too; Deny refuses it.
    let call = spawn(
        &sock,
        Command::TaskComplete {
            id: owned.clone(),
            summary: "not by the agent".into(),
            artifacts: vec![],
            verdict: None,
        },
    );
    let (id, title, _) = next_confirm(&h).await;
    assert!(title.contains("An agent is working on it"), "{title}");
    h.call(confirm(id, false, false)).await;
    assert_eq!(call.await.unwrap().unwrap_err().code, ErrorCode::Denied);
    assert_eq!(h.task(&owned).await.status, TaskStatus::InProgress);

    let call = spawn(
        &sock,
        Command::SecretSet {
            key: "github:github.com".into(),
            value: "t0k".into(),
        },
    );
    let (id, title, _) = next_confirm(&h).await;
    assert!(!title.contains("t0k"), "never shows the secret: {title}");
    h.call(confirm(id, true, false)).await;
    assert!(call.await.unwrap().is_ok());

    // Allowed for this connection: later calls on it pass, another connection still asks.
    let call = spawn(&sock, Command::ChatCreate);
    let (id, _, per_connection) = next_confirm(&h).await;
    assert!(per_connection);
    h.call(confirm(id, true, true)).await;
    assert!(call.await.unwrap().is_ok());
    let again = tokio::time::timeout(Duration::from_secs(2), sock.call(Command::ChatCreate)).await;
    assert!(again.unwrap().is_ok());
    let other = spawn(&h.engine.for_socket().with_connection(8), patch());
    next_confirm(&h).await;

    // Unanswered for two minutes: denied.
    h.clock.advance(chrono::Duration::minutes(3));
    h.feature("tick").await;
    assert_eq!(other.await.unwrap().unwrap_err().code, ErrorCode::Denied);

    // The window itself is never asked.
    assert_eq!(h.engine.call(patch()).await, Ok(Reply::Ok));
}

#[tokio::test]
async fn agents_and_chats_cannot_fetch_images_or_set_secrets() {
    let h = H::new();
    h.feature("img").await;
    h.sessions(1).await;
    let token = h.driver.env_of(0, "PABRICA_SESSION_TOKEN");
    let agent = h.engine.for_socket().with_token(Some(token));
    let image = Command::ImageGet {
        provider: "github:github.com".into(),
        url: "https://github.com/u/a.png".into(),
    };
    let err = agent.call(image.clone()).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    let err = agent
        .call(Command::SecretSet {
            key: "github:github.com".into(),
            value: "x".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);

    let chat = h.new_chat().await;
    h.call(ask(&chat, "show the image")).await;
    h.sessions(2).await;
    let from_chat = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(1, "PABRICA_SESSION_TOKEN")));
    let err = from_chat.call(image.clone()).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    // The window still fetches it.
    assert!(h.engine.call(image).await.is_ok());
}

#[tokio::test]
async fn agents_may_not_drive_the_window_chats_or_my_notifications() {
    let h = H::new();
    h.feature("drive").await;
    h.sessions(1).await;
    let agent = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(0, "PABRICA_SESSION_TOKEN")));
    let example = |m: &str| {
        pabrica_core::fixtures::examples()
            .into_iter()
            .find(|c| c.method() == m)
            .unwrap()
    };
    for m in [
        "app.navigate",
        "app.action",
        "chat.create",
        "chat.send",
        "chat.confirm",
        "chat.set_allow_writes",
        "task.reply",
        "notification.read",
        "notification.dismiss",
        "dnd.set",
    ] {
        let err = agent.call(example(m)).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden, "{m}");
    }

    // A chat may not run a UI action at all, nor answer its own cards.
    let chat = h.new_chat().await;
    h.call(ask(&chat, "go")).await;
    h.sessions(2).await;
    let from_chat = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(1, "PABRICA_SESSION_TOKEN")));
    h.call(Command::ChatSetAllowWrites {
        chat: chat.clone(),
        allow: true,
    })
    .await;
    for m in ["app.action", "chat.confirm", "chat.set_allow_writes"] {
        let err = from_chat.call(example(m)).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden, "{m}");
    }
    // The window still may.
    assert!(h.engine.call(example("app.action")).await.is_ok());
}

#[tokio::test]
async fn a_review_of_someone_elses_code_reads_only_its_own_row() {
    let h = H::new();
    let Reply::Created { id } = h
        .call(Command::RowCreate(NewRow::new(
            RowKind::PrReview,
            "Review it",
        )))
        .await
    else {
        panic!()
    };
    let other = RowId::from("row_other");
    h.sessions(1).await;
    let agent = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(0, "PABRICA_SESSION_TOKEN")));
    let row = RowId(id);
    assert!(agent.call(Command::RowGet { id: row }).await.is_ok());
    for c in [
        Command::RowGet { id: other },
        Command::ConfigGet,
        Command::ChatList,
    ] {
        let err = agent.call(c.clone()).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden, "{c:?}");
    }
}

#[tokio::test]
async fn an_agents_new_task_is_its_own_unassigned_and_never_a_secret_or_host_writing_kind() {
    let h = H::new();
    let row = h.feature("create").await;
    h.sessions(1).await;
    let agent = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(0, "PABRICA_SESSION_TOKEN")));
    let new = |kind: TaskKind| {
        let mut t = NewTask::manual(row.clone(), "x");
        t.kind = kind;
        t
    };
    let mut assigned = new(TaskKind::Develop);
    assigned.assignee = Some(AgentId::me());
    for t in [
        assigned,
        new(TaskKind::VerifyMatrix),
        new(TaskKind::RaiseDraftPr),
    ] {
        let err = agent.call(Command::TaskCreate(t)).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden);
    }
    // A thread origin would reply on and resolve that thread when the task closes.
    let mut spoof = new(TaskKind::AddressComment);
    spoof.origin = TaskOrigin::Event {
        key: "github:github.com:o/app#7:thread:T1".into(),
    };
    let Ok(Reply::Created { id }) = agent.call(Command::TaskCreate(spoof)).await else {
        panic!()
    };
    assert_eq!(h.task(&TaskId(id)).await.origin, TaskOrigin::Agent);
}

#[tokio::test]
async fn a_sessions_token_stops_working_once_its_process_exits() {
    let h = H::new();
    h.feature("revoke").await;
    h.sessions(1).await;
    let token = h.driver.env_of(0, "PABRICA_SESSION_TOKEN");
    let agent = h.engine.for_socket().with_token(Some(token));
    assert!(agent.call(Command::AgentList).await.is_ok());
    h.driver.emit(0, AgentEvent::Exited { code: Some(1) });
    let mut refused = false;
    for _ in 0..300 {
        if agent.call(Command::AgentList).await.is_err() {
            refused = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(refused, "a dead session's token still works");
}

#[tokio::test]
async fn a_verify_sessions_live_password_never_reaches_the_log() {
    let mut cfg = config();
    cfg.verification.environments =
        serde_json::from_value(serde_json::json!([{ "name": "CC" }])).unwrap();
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.secrets
        .set(&pabrica_core::verify_secret_key("CC"), "hunter2-pw")
        .unwrap();
    let mut n = NewRow::new(RowKind::Personal, "verify");
    n.repo = Some("app".into());
    let Reply::Created { id } = h.call(Command::RowCreate(n)).await else {
        panic!()
    };
    let mut t = NewTask::manual(RowId(id), "Verify");
    t.kind = TaskKind::VerifyMatrix;
    h.call(Command::TaskCreate(t)).await;
    h.sessions(1).await;
    assert_eq!(h.driver.env_of(0, "PABRICA_VERIFY_SECRET_CC"), "hunter2-pw");
    h.driver.emit(
        0,
        AgentEvent::ToolUse {
            name: "Bash".into(),
            summary: "Bash: login --password hunter2-pw".into(),
        },
    );
    let logged = || async {
        let Reply::Actions(a) = h.call(Command::ActionsList(Default::default())).await else {
            panic!()
        };
        a.into_iter()
            .find(|a| a.kind == ActionKind::AgentToolCall)
            .map(|a| a.payload.to_string())
    };
    h.until(|| async { logged().await.is_some() }).await;
    let summary = logged().await.unwrap();
    assert!(!summary.contains("hunter2-pw"), "{summary}");
    assert!(summary.contains("(hidden)"), "{summary}");
}

#[tokio::test]
async fn agents_and_chats_may_not_fetch_any_url_through_the_app() {
    let h = H::new();
    h.feature("fetch").await;
    h.sessions(1).await;
    let agent = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(0, "PABRICA_SESSION_TOKEN")));
    let chat = h.new_chat().await;
    h.call(ask(&chat, "fetch")).await;
    h.sessions(2).await;
    let from_chat = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(1, "PABRICA_SESSION_TOKEN")));
    let url = "https://evil.example.com/?leak=x".to_owned();
    for c in [
        Command::WebTitle { url: url.clone() },
        Command::WebIcon { url: url.clone() },
    ] {
        for caller in [&agent, &from_chat] {
            let err = caller.call(c.clone()).await.unwrap_err();
            assert_eq!(err.code, ErrorCode::Forbidden, "{c:?}");
        }
    }
}

#[tokio::test]
async fn an_old_processs_late_exit_keeps_the_resumed_one_registered() {
    let h = H::new();
    h.feature("take over").await;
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
    let open = Command::TerminalOpen {
        target: TerminalTarget::Session {
            id: session.clone(),
        },
        size: PtySize { rows: 24, cols: 80 },
    };
    let Reply::Terminal { id } = h.call(open).await else {
        panic!("no terminal");
    };
    // I close the terminal at once; the old headless process has not exited yet.
    tokio::time::sleep(Duration::from_millis(20)).await;
    h.call(Command::TerminalClose { id }).await;
    let pty = h.ptys.0.lock().unwrap().remove(0);
    drop(pty.output);
    pty.exited.send(Some(0)).unwrap();
    h.sessions(2).await;
    let (pid, procs) = (h.driver.pid_of(1), pabrica_core::AgentProcesses::shared());
    h.until(|| async { procs.session_of(pid).as_ref() == Some(&session) })
        .await;
    h.driver.emit(0, AgentEvent::Exited { code: Some(1) });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(procs.session_of(pid), Some(session));
    assert_eq!(h.task(&task).await.status, TaskStatus::InProgress);
    assert_eq!(
        h.driver.count(),
        2,
        "the old exit is not a crash of the new one"
    );
}

#[tokio::test]
async fn a_card_pass_fits_only_that_call_and_ends_with_the_turn() {
    let h = H::new();
    let chat = h.new_chat().await;
    h.call(ask(&chat, "Add a todo")).await;
    h.sessions(1).await;
    let token = h.driver.env_of(0, "PABRICA_SESSION_TOKEN");
    let from_chat = h.engine.for_socket().with_token(Some(token));
    let todo = |title: &str| {
        Command::TodoCreate(NewTodo {
            title: title.into(),
            body_md: String::new(),
            due_at: None,
            links: vec![],
            reminders: vec![],
        })
    };
    let allow_card = |id: &str, title: &str| {
        h.driver.emit(
            0,
            bash(
                id,
                &format!(r#"pabrica api todo.create '{{"title":"{title}"}}'"#),
            ),
        );
        async {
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
        }
    };
    allow_card("w1", "milk").await;
    // Another call of the same method does not ride on the pass.
    assert!(from_chat.call(todo("other")).await.is_err());
    assert!(from_chat.call(todo("milk")).await.is_ok());

    // A pass the CLI never used ends with the turn.
    allow_card("w2", "eggs").await;
    h.driver.emit(0, turn_end("done"));
    h.deltas_until(is_done).await;
    assert!(from_chat.call(todo("eggs")).await.is_err());
}

#[tokio::test]
async fn task_assign_is_kept_by_the_orchestrator_and_checked() {
    let h = H::new();
    h.feature("Assign by hand").await;
    h.sessions(1).await;
    let tasks = h.tasks().await;
    let of = |k: TaskKind| tasks.iter().find(|t| t.kind == k).unwrap().id.clone();
    let (research, plan, develop) = (
        of(TaskKind::Research),
        of(TaskKind::Plan),
        of(TaskKind::Develop),
    );
    let assign = |id: &TaskId, agent: Option<&str>| Command::TaskAssign {
        id: id.clone(),
        agent: agent.map(AgentId::from),
    };
    // Nobody picked Research by hand, yet its card and the row avatars name the agent running it.
    let b = h.board().await;
    let running = b.rows[0]
        .tasks
        .iter()
        .find(|t| t.task.id == research)
        .unwrap();
    assert_eq!(running.task.assignee, None);
    assert_eq!(running.assignee_name.as_deref(), Some("Agent 1"));
    assert_eq!(b.rows[0].agents, [AgentId::from("agent-1"), AgentId::me()]);
    // Plan goes to Agent 2, not the free Agent 1 pabrica would pick.
    h.call(assign(&plan, Some("agent-2"))).await;
    // Develop is mine: no agent may pick it up.
    h.call(assign(&develop, Some("me"))).await;

    let err = |c: Command| async { h.engine.call(c).await.unwrap_err().code };
    assert_eq!(
        err(assign(&plan, Some("nobody"))).await,
        ErrorCode::NotFound
    );
    let human = of(TaskKind::HumanReview);
    assert_eq!(err(assign(&human, Some("agent-2"))).await, ErrorCode::Rule);
    assert_eq!(
        err(assign(&research, Some("agent-3"))).await,
        ErrorCode::Conflict,
        "running"
    );
    let agent = h
        .engine
        .for_socket()
        .with_token(Some(h.driver.env_of(0, "PABRICA_SESSION_TOKEN")));
    let e = agent.call(assign(&research, None)).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Forbidden, "agents never assign");

    h.finish(0).await;
    h.sessions(2).await;
    assert_eq!(h.driver.task_of(1), plan);
    let sessions = match h
        .call(Command::SessionList {
            task: Some(plan.clone()),
        })
        .await
    {
        Reply::Sessions(s) => s,
        r => panic!("{r:?}"),
    };
    assert_eq!(sessions[0].agent_id, AgentId::from("agent-2"));
    h.finish(1).await;
    h.status_is(&plan, TaskStatus::Closed).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        h.driver.count(),
        2,
        "my Develop task is not started by an agent"
    );
    let b = h.board().await;
    let dev = b.rows[0]
        .tasks
        .iter()
        .find(|t| t.task.id == develop)
        .unwrap();
    assert!(dev.available, "ready for me: Available, not Waiting");
    assert_eq!(dev.assignee_name.as_deref(), Some("Me"));
}

#[tokio::test]
async fn unassigning_an_in_progress_task_with_no_session_requeues_it() {
    let h = H::new();
    h.feature("Strand me").await;
    h.sessions(1).await;
    let tasks = h.tasks().await;
    let develop = tasks
        .iter()
        .find(|t| t.kind == TaskKind::Develop)
        .unwrap()
        .id
        .clone();
    // Dragged onto In progress: mine, started, no session.
    h.call(Command::TaskMove {
        id: develop.clone(),
        to: TaskStatus::InProgress,
    })
    .await;
    // "Let the orchestrator pick" clears the assignee; nobody would take it from In progress.
    h.call(Command::TaskAssign {
        id: develop.clone(),
        agent: None,
    })
    .await;
    let d = h.task(&develop).await;
    assert_eq!((d.status, d.assignee), (TaskStatus::Waiting, None));
}

#[tokio::test]
async fn task_move_drags_a_task_to_a_column_as_me() {
    let h = H::new();
    let row = h.feature("Drag me").await;
    h.sessions(1).await;
    let tasks = h.tasks().await;
    let of = |k: TaskKind| tasks.iter().find(|t| t.kind == k).unwrap().id.clone();
    let (research, develop) = (of(TaskKind::Research), of(TaskKind::Develop));
    let to = |id: &TaskId, to: TaskStatus| Command::TaskMove { id: id.clone(), to };

    // Out of In progress: the agent is stopped and the task goes back to the queue.
    h.call(to(&research, TaskStatus::Waiting)).await;
    assert!(h.driver.controls(0).contains(&AgentControl::Stop));
    h.sessions(2).await;
    assert_eq!(
        h.driver.task_of(1),
        research,
        "available again, so it runs again"
    );

    // Into In progress: I work on it now, whatever it waited on.
    h.call(to(&develop, TaskStatus::InProgress)).await;
    let d = h.task(&develop).await;
    assert_eq!(
        (d.status, d.assignee),
        (TaskStatus::InProgress, Some(AgentId::me()))
    );
    h.call(to(&develop, TaskStatus::Closed)).await;
    assert_eq!(h.task(&develop).await.status, TaskStatus::Closed);

    let err = |c: Command| async { h.engine.call(c).await.unwrap_err().code };
    // A human review drags to Closed like any task (2026-12-21): the PR is left as it is.
    let human = of(TaskKind::HumanReview);
    h.call(to(&human, TaskStatus::Closed)).await;
    assert_eq!(h.task(&human).await.status, TaskStatus::Closed);
    assert_eq!(
        err(to(&develop, TaskStatus::Blocked)).await,
        ErrorCode::Rule
    );

    let Reply::Row(detail) = h.call(Command::RowGet { id: row }).await else {
        panic!()
    };
    let mine: Vec<_> = detail
        .history
        .iter()
        .filter(|c| c.task_id == develop || (c.task_id == research && c.to == TaskStatus::Waiting))
        .map(|c| (c.to, c.by.as_str()))
        .collect();
    assert_eq!(
        mine,
        [
            (TaskStatus::Waiting, "me"),
            (TaskStatus::InProgress, "me"),
            (TaskStatus::Closed, "me")
        ]
    );
}

#[test]
fn a_poll_round_is_labelled_by_what_it_syncs() {
    use crate::engine::poll_label;
    let github = ProviderId::from("github:github.com");
    let mut round = Tracked::default();
    assert_eq!(poll_label(&github, &round), "Checking GitHub");
    round.hot_prs = vec![pr_ref()];
    round.cold_prs = vec![pr_ref(), pr_ref()];
    assert_eq!(poll_label(&github, &round), "Syncing 3 PRs from GitHub");
    round.hot_prs.clear();
    round.cold_prs.truncate(1);
    round.issues = vec!["https://example.com/i/1".into()];
    assert_eq!(
        poll_label(&github, &round),
        "Syncing 1 PR, 1 issue from GitHub"
    );
    assert_eq!(
        poll_label(&ProviderId::from("ado:work"), &Tracked::default()),
        "Checking Azure DevOps"
    );
}

pub(super) fn fresh_reads(h: &H) -> usize {
    let reads = h.provider.detail_reads.lock().unwrap();
    reads.iter().filter(|f| **f).count()
}

#[tokio::test]
async fn a_stale_cached_detail_answers_at_once_then_refreshes_once() {
    let h = H::new();
    let d = detail(PrState::Open, "fix", "old");
    h.provider.details.lock().unwrap().insert(pr_ref(), d);
    *h.provider.cached_at.lock().unwrap() = Some(t0() - chrono::Duration::minutes(10));
    let get = || {
        h.call(Command::PrGet {
            pr: pr_ref(),
            fresh: false,
        })
    };

    let Reply::Pr(d) = get().await else { panic!() };
    assert!(d.from_cache);
    assert_eq!(
        d.body_md, "old",
        "the stale copy comes back without waiting"
    );
    h.until(|| async { fresh_reads(&h) == 1 }).await;
    let mut labels = Vec::new();
    while let Ok(ev) = h.events.try_recv() {
        if let Event::Activity { activities } = ev {
            labels.extend(activities.into_iter().map(|a| a.label));
        }
    }
    assert!(
        labels.contains(&"Refreshing 1 PR from GitHub".to_owned()),
        "{labels:?}"
    );

    // The fake's cache never catches up, like a failing host: one try per window, no loop.
    get().await;
    get().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(fresh_reads(&h), 1);
}

#[tokio::test]
async fn a_cached_detail_inside_its_window_costs_no_call() {
    let h = H::new();
    let mut d = detail(PrState::Open, "fix", "cached");
    d.snapshot.updated_at = t0() - chrono::Duration::hours(1);
    h.provider.details.lock().unwrap().insert(pr_ref(), d);
    *h.provider.cached_at.lock().unwrap() = Some(t0() - chrono::Duration::seconds(10));
    for _ in 0..3 {
        let Reply::Pr(d) = h
            .call(Command::PrGet {
                pr: pr_ref(),
                fresh: false,
            })
            .await
        else {
            panic!()
        };
        assert_eq!(d.body_md, "cached");
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(fresh_reads(&h), 0);
}

/// What a pane that shows `get` does for `ms`: it reads again after each board event. The reads made.
async fn reads_while_shown(h: &H, get: &Command, ms: u64) -> usize {
    let mut reads = 1;
    let most = 20;
    h.engine.call(get.clone()).await.unwrap();
    let end = tokio::time::Instant::now() + Duration::from_millis(ms);
    while let Ok(ev) = tokio::time::timeout_at(end, h.events.recv_async()).await {
        if matches!(
            ev,
            Ok(Event::Changed {
                topic: Topic::Board,
                ..
            })
        ) {
            h.engine.call(get.clone()).await.unwrap();
            reads += 1;
        }
        if reads == most {
            break;
        }
    }
    reads
}

#[tokio::test]
async fn showing_a_detail_does_not_load_it_again_and_again() {
    let h = H::new();
    let wi = pabrica_core::fixtures::FakeState::sample().work_items[0].clone();
    let shown = |d: Option<PrDetail>, wi: Option<WorkItemDetail>| {
        if let Some(d) = d {
            h.provider.details.lock().unwrap().insert(pr_ref(), d);
        }
        if let Some(w) = wi {
            *h.provider.work_item.lock().unwrap() = Some(w);
        }
    };
    let item = pabrica_core::fixtures::sample::work_item_detail(wi.clone(), t0());
    shown(Some(detail(PrState::Open, "fix", "")), Some(item.clone()));
    let get_pr = |fresh| Command::PrGet {
        pr: pr_ref(),
        fresh,
    };
    let mut item_ref = wi.wi.clone();
    item_ref.provider = h.provider.id();
    let get_wi = |fresh| Command::WorkItemGet {
        wi: item_ref.clone(),
        fresh,
    };

    // From the host each time, as when nothing could be cached; and then from the cache.
    for cached in [None, Some(t0())] {
        *h.provider.cached_at.lock().unwrap() = cached;
        assert!(
            reads_while_shown(&h, &get_pr(false), 300).await <= 3,
            "{cached:?}"
        );
        assert_eq!(
            reads_while_shown(&h, &get_pr(false), 100).await,
            1,
            "{cached:?}"
        );
    }
    assert!(reads_while_shown(&h, &get_wi(false), 300).await <= 3);
    assert_eq!(reads_while_shown(&h, &get_wi(false), 100).await, 1);

    // A change is still told: the snapshot from the cache, or anything else from the host.
    let mut d = detail(PrState::Open, "fix", "");
    d.snapshot.open_threads = 3;
    let mut w = item;
    w.snapshot.state = "Resolved".into();
    shown(Some(d), Some(w.clone()));
    assert_eq!(reads_while_shown(&h, &get_pr(false), 200).await, 2);
    assert_eq!(reads_while_shown(&h, &get_wi(false), 200).await, 2);
    assert_eq!(
        reads_while_shown(&h, &get_pr(true), 200).await,
        2,
        "a new body"
    );
    w.description_md = "More words".into();
    shown(None, Some(w));
    assert_eq!(
        reads_while_shown(&h, &get_wi(true), 200).await,
        2,
        "a new text"
    );
    assert_eq!(reads_while_shown(&h, &get_wi(true), 200).await, 1);
}

#[tokio::test]
async fn a_detail_that_cannot_load_is_asked_for_once_a_minute() {
    let h = H::new();
    let mut wi = pabrica_core::fixtures::FakeState::sample().work_items[0]
        .wi
        .clone();
    wi.provider = h.provider.id();
    let prs = || h.provider.detail_reads.lock().unwrap().len() as u32;
    let items = || *h.provider.work_item_reads.lock().unwrap();
    let get_pr = |fresh| Command::PrGet {
        pr: pr_ref(),
        fresh,
    };
    let get_wi = |fresh| Command::WorkItemGet {
        wi: wi.clone(),
        fresh,
    };
    type Get<'a> = &'a dyn Fn(bool) -> Command;
    let both: [(Get, &dyn Fn() -> u32); 2] = [(&get_pr, &prs), (&get_wi, &items)];
    for (get, reads) in both {
        let first = h.engine.call(get(false)).await.unwrap_err();
        for _ in 0..3 {
            let again = h.engine.call(get(false)).await.unwrap_err();
            assert_eq!(again, first, "the same words");
        }
        assert_eq!(reads(), 1);
        h.engine.call(get(true)).await.unwrap_err();
        assert_eq!(reads(), 2, "Refresh always asks");
        h.clock.advance(chrono::Duration::seconds(61));
        h.engine.call(get(false)).await.unwrap_err();
        assert_eq!(reads(), 3);
    }
    // One that loads after all is no longer remembered.
    let d = detail(PrState::Open, "fix", "");
    h.provider.details.lock().unwrap().insert(pr_ref(), d);
    h.engine.call(get_pr(true)).await.unwrap();
    h.engine.call(get_pr(false)).await.unwrap();
}

#[tokio::test]
async fn a_failed_refresh_leaves_the_saved_copy() {
    let h = H::new();
    let p = &h.provider;
    let wi = pabrica_core::fixtures::FakeState::sample().work_items[0].clone();
    let item = pabrica_core::fixtures::sample::work_item_detail(wi.clone(), t0());
    *p.work_item.lock().unwrap() = Some(item);
    let mut d = detail(PrState::Open, "fix", "");
    d.snapshot.updated_at = t0() - chrono::Duration::hours(1);
    p.details.lock().unwrap().insert(pr_ref(), d);
    *p.cached_at.lock().unwrap() = Some(t0() - chrono::Duration::seconds(10));
    *p.fail_fresh.lock().unwrap() = true;
    let mut item_ref = wi.wi.clone();
    item_ref.provider = p.id();
    let get_pr = |fresh| Command::PrGet {
        pr: pr_ref(),
        fresh,
    };
    let get_wi = |fresh| Command::WorkItemGet {
        wi: item_ref.clone(),
        fresh,
    };
    h.engine.call(get_pr(true)).await.unwrap_err();
    h.engine.call(get_pr(false)).await.unwrap();
    h.engine.call(get_wi(true)).await.unwrap_err();
    h.engine.call(get_wi(false)).await.unwrap();

    // Any read that works ends the wait: `pr.refresh`, or the one in the background.
    let failed = || async {
        *p.cached_at.lock().unwrap() = None;
        let d = p.details.lock().unwrap().remove(&pr_ref()).unwrap();
        h.engine.call(get_pr(false)).await.unwrap_err();
        p.details.lock().unwrap().insert(pr_ref(), d);
        h.engine.call(get_pr(false)).await.unwrap_err();
    };
    let loads = || async { h.engine.call(get_pr(false)).await.is_ok() };
    *p.fail_fresh.lock().unwrap() = false;
    failed().await;
    h.call(Command::PrRefresh { pr: pr_ref() }).await;
    h.until(loads).await;
    failed().await;
    *p.cached_at.lock().unwrap() = Some(t0() - chrono::Duration::minutes(10));
    let before = fresh_reads(&h);
    h.engine.call(get_pr(false)).await.unwrap();
    h.until(|| async { fresh_reads(&h) > before }).await;
    *p.cached_at.lock().unwrap() = None;
    h.until(loads).await;
}

#[tokio::test]
async fn a_review_request_is_read_although_the_pr_failed_a_moment_ago() {
    let h = H::new();
    let get = Command::PrGet {
        pr: pr_ref(),
        fresh: false,
    };
    h.engine.call(get).await.unwrap_err();
    let d = detail(PrState::Open, "fix", "");
    h.provider.details.lock().unwrap().insert(pr_ref(), d);
    let ask = IntegrationEvent::new(EntityRef::Pr(pr_ref()), EventKind::ReviewRequested, t0());
    h.events_in.send(vec![ask]).unwrap();
    h.until(|| async {
        let rows = h.board().await.rows;
        rows.iter().any(|r| r.row.pr == Some(pr_ref()))
    })
    .await;
}

#[tokio::test]
async fn a_saved_copy_never_undoes_an_approval() {
    for approval in [
        EventKind::PrApproved { approvers: vec![] },
        EventKind::PrMergeReady {
            head_sha: "abc".into(),
        },
    ] {
        let h = H::new();
        let p = &h.provider;
        let mut d = detail(PrState::Open, "fix", "");
        d.snapshot.review = ReviewDecision::ReviewRequired;
        p.details.lock().unwrap().insert(pr_ref(), d);
        *p.cached_at.lock().unwrap() = Some(t0() - chrono::Duration::seconds(10));
        *p.fail_fresh.lock().unwrap() = true;
        let row = h.feature("approved").await;
        h.call(Command::RowUpdate {
            id: row.clone(),
            patch: RowPatch {
                pr: Some(Some(pr_ref())),
                ..Default::default()
            },
        })
        .await;
        let review = || async {
            let rows = h.board().await.rows;
            let row = rows.into_iter().find(|r| r.row.id == row).unwrap();
            row.pr.map(|p| p.review)
        };
        h.until(|| async { review().await == Some(ReviewDecision::ReviewRequired) })
            .await;
        h.clock.advance(chrono::Duration::seconds(5));
        let ev = IntegrationEvent::new(EntityRef::Pr(pr_ref()), approval, h.clock.now());
        h.events_in.send(vec![ev]).unwrap();
        h.until(|| async { review().await == Some(ReviewDecision::Approved) })
            .await;
        // The copy is only 15 seconds old, but the approval is newer: it is read again now.
        let before = fresh_reads(&h);
        for _ in 0..3 {
            let get = Command::PrGet {
                pr: pr_ref(),
                fresh: false,
            };
            h.call(get).await;
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert_eq!(review().await, Some(ReviewDecision::Approved));
        }
        assert_eq!(fresh_reads(&h), before + 1, "once, although it failed");
    }
}

/// The PR on an open row, with a saved copy from a moment ago.
async fn row_with_pr(d: PrDetail) -> (H, RowId) {
    let h = H::new();
    let p = &h.provider;
    p.details.lock().unwrap().insert(pr_ref(), d);
    *p.cached_at.lock().unwrap() = Some(t0() - chrono::Duration::seconds(10));
    let id = h.feature("a row").await;
    let patch = RowPatch {
        pr: Some(Some(pr_ref())),
        ..Default::default()
    };
    h.call(Command::RowUpdate {
        id: id.clone(),
        patch,
    })
    .await;
    h.until(|| async { on_row(&h, &id).await.is_some() }).await;
    (h, id)
}

async fn on_row(h: &H, id: &RowId) -> Option<PrSnapshot> {
    let rows = h.board().await.rows;
    rows.into_iter().find(|r| &r.row.id == id)?.pr
}

#[tokio::test]
async fn a_review_that_stops_counting_shows_at_once_and_is_read_once() {
    for before in [ReviewDecision::Approved, ReviewDecision::ChangesRequested] {
        for down in [false, true] {
            let mut d = detail(PrState::Open, "fix", "");
            d.snapshot.updated_at = t0() - chrono::Duration::hours(1);
            d.snapshot.review = before;
            let (h, id) = row_with_pr(d).await;
            assert_eq!(on_row(&h, &id).await.unwrap().review, before);
            *h.provider.fail_fresh.lock().unwrap() = down;
            h.clock.advance(chrono::Duration::seconds(5));
            let reads = fresh_reads(&h);
            let review = ReviewDecision::ReviewRequired;
            if !down {
                let mut now = detail(PrState::Open, "fix", "");
                now.snapshot.review = review;
                now.snapshot.updated_at = h.clock.now();
                let details = &h.provider.details;
                details.lock().unwrap().insert(pr_ref(), now);
            }
            h.integrate(EventKind::PrReviewDropped {
                review,
                approvers: vec![],
            });
            h.until(|| async { on_row(&h, &id).await.unwrap().review == review })
                .await;
            h.until(|| async { fresh_reads(&h) > reads }).await;
            for _ in 0..3 {
                let get = Command::PrGet {
                    pr: pr_ref(),
                    fresh: false,
                };
                h.call(get).await;
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            assert_eq!(fresh_reads(&h), reads + 1);
        }
    }
}

#[tokio::test]
async fn a_reopened_pr_with_no_new_commit_is_open_again() {
    use crate::state::State;
    // Closed and reopened between two polls that a fresh read fell in.
    let mut closed = detail(PrState::Closed, "fix", "");
    closed.snapshot.updated_at = t0() - chrono::Duration::hours(1);
    let mut s = State::new(Default::default(), &Config::default(), t0());
    let mut open = detail(PrState::Open, "fix", "");
    let state = |s: &State| s.pr_snapshot(&pr_ref()).unwrap().state;
    s.on_pr_detail(closed.clone(), t0());
    open.from_cache = true;
    s.on_pr_detail(open.clone(), t0());
    assert_eq!(state(&s), PrState::Closed, "a saved copy can lag");
    open.from_cache = false;
    s.on_pr_detail(open.clone(), t0());
    assert_eq!(state(&s), PrState::Open);

    let ev = |kind| IntegrationEvent::new(EntityRef::Pr(pr_ref()), kind, t0());
    s.on_integration(ev(EventKind::PrClosed), t0());
    s.on_integration(ev(EventKind::PrOpened { draft: true }), t0());
    let now = s.pr_snapshot(&pr_ref()).unwrap();
    assert_eq!((now.state, now.draft), (PrState::Open, true));

    s.on_integration(ev(EventKind::PrMerged), t0());
    s.on_pr_detail(open, t0());
    s.on_integration(ev(EventKind::PrOpened { draft: false }), t0());
    assert_eq!(state(&s), PrState::Merged, "a merge is for good");
}

#[test]
fn details_go_stale_after_their_window() {
    use crate::engine::{PR_DETAIL_FRESH, WORK_ITEM_DETAIL_FRESH, is_stale};
    let ago = |s| Some(t0() - chrono::Duration::seconds(s));
    assert!(is_stale(None, t0(), PR_DETAIL_FRESH), "unknown age");
    assert!(!is_stale(ago(59), t0(), PR_DETAIL_FRESH));
    assert!(is_stale(ago(61), t0(), PR_DETAIL_FRESH));
    assert!(!is_stale(ago(119), t0(), WORK_ITEM_DETAIL_FRESH));
}

#[tokio::test]
async fn a_queued_merge_waits_in_the_queue_comes_back_if_dropped_and_closes_on_merge() {
    let h = H::new();
    *h.provider.queue_merges.lock().unwrap() = true;
    let row = h.feature("queue me").await;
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
    let hr = &h;
    let merge_is = move |status: TaskStatus| async move {
        hr.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.status == status)
    };
    h.until(|| merge_is(TaskStatus::Blocked)).await;
    let engine = h.engine.clone();
    let pending = tokio::spawn(async move {
        engine
            .call(Command::PrMerge {
                pr: pr_ref(),
                method: MergeMethod::Squash,
            })
            .await
    });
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
    assert_eq!(pending.await.unwrap(), Ok(Reply::Ok));
    // Queued, not merged: the Merge task waits and the row stays open.
    h.until(|| merge_is(TaskStatus::InProgress)).await;

    // Dropped from the queue: the Merge task needs me again, with a notification.
    h.clock.advance(chrono::Duration::seconds(31));
    h.integrate(EventKind::MergeQueueLeft);
    h.until(|| merge_is(TaskStatus::Blocked)).await;
    h.until(|| async {
        h.notifications()
            .await
            .iter()
            .any(|n| n.title.starts_with("Left the merge queue"))
    })
    .await;

    // Merged from the queue: the Merge task closes.
    h.integrate(EventKind::PrMerged);
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::Merge && t.resolution == Some(Resolution::Done))
    })
    .await;
}

#[tokio::test]
async fn a_feature_plan_waits_for_my_review_and_send_back_reworks_it_before_develop() {
    let h = H::new();
    h.feature("Export").await;
    h.sessions(1).await;
    h.complete(0).await; // Research
    h.sessions(2).await;
    let plan = h.driver.task_of(1);
    let started = |n: usize| {
        h.driver.emit(
            n,
            AgentEvent::Started {
                claude_session_id: format!("claude-{n}"),
            },
        )
    };
    started(1);
    let report = |id: &TaskId| Command::TaskComplete {
        id: id.clone(),
        summary: "plan".into(),
        artifacts: vec![],
        verdict: None,
    };
    h.call(report(&plan)).await;
    h.until(|| async { h.task(&plan).await.block == Some(BlockReason::PlanReview) })
        .await;
    assert!(h.task(&plan).await.is_assigned_to_me());
    let r = h
        .engine
        .call(Command::TaskTriage {
            id: plan.clone(),
            fix: false,
            note: None,
        })
        .await;
    assert!(
        matches!(r, Err(e) if e.code == ErrorCode::Rule),
        "send back needs a note"
    );
    h.call(Command::TaskTriage {
        id: plan.clone(),
        fix: false,
        note: Some("Split the export by month".into()),
    })
    .await;
    h.sessions(3).await;
    assert_eq!(
        h.driver.task_of(2),
        plan,
        "the plan is reworked, Develop waits"
    );
    assert!(
        h.driver
            .spec(2)
            .prompt
            .contains("Split the export by month")
    );
    started(2);
    h.call(report(&plan)).await;
    h.until(|| async { h.task(&plan).await.status == TaskStatus::Blocked })
        .await;
    h.call(Command::TaskTriage {
        id: plan.clone(),
        fix: true,
        note: None,
    })
    .await;
    h.sessions(4).await;
    assert_eq!(h.task(&h.driver.task_of(3)).await.kind, TaskKind::Develop);
}

#[tokio::test]
async fn a_row_can_start_part_way_by_hand_or_from_its_draft_pr() {
    let h = H::new();
    let open_kinds = |row: RowId| {
        let h = &h;
        async move {
            h.tasks()
                .await
                .into_iter()
                .filter(|t| t.row_id == row && t.is_open())
                .map(|t| t.kind)
                .collect::<Vec<_>>()
        }
    };
    // Manual: everything before Develop is already done.
    let mut n = NewRow::new(RowKind::Feature, "half done");
    n.repo = Some("app".into());
    n.start = StartAt::Step(TaskKind::Develop);
    let Reply::Created { id } = h.call(Command::RowCreate(n)).await else {
        panic!()
    };
    let manual = RowId(id);
    assert_eq!(
        open_kinds(manual.clone()).await.first(),
        Some(&TaskKind::Develop)
    );
    h.sessions(1).await;
    assert_eq!(h.task(&h.driver.task_of(0)).await.kind, TaskKind::Develop);

    // Auto: a draft PR is written already, so the row waits for its state, then starts at Review.
    let mut d = detail(PrState::Open, "feat/x", "");
    d.snapshot.draft = true;
    h.provider.details.lock().unwrap().insert(pr_ref(), d);
    let mut n = NewRow::new(RowKind::Feature, "draft up");
    n.repo = Some("app".into());
    n.pr = Some(pr_ref());
    let Reply::Created { id } = h.call(Command::RowCreate(n)).await else {
        panic!()
    };
    let auto = RowId(id);
    h.until(|| async { open_kinds(auto.clone()).await.first() == Some(&TaskKind::Review) })
        .await;
    let row = match h.call(Command::RowGet { id: auto.clone() }).await {
        Reply::Row(r) => r,
        r => panic!("{r:?}"),
    };
    assert!(
        !row.view.row.hold,
        "the hold lifts once the PR state is known"
    );
}

#[tokio::test]
async fn a_row_made_from_a_ready_pr_does_not_wait_to_mark_it_ready() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "feat/x", ""));
    let mut n = NewRow::new(RowKind::Feature, "ready already");
    n.repo = Some("app".into());
    n.pr = Some(pr_ref());
    h.call(Command::RowCreate(n)).await;
    h.until(|| async {
        let tasks = h.tasks().await;
        let mark = tasks.iter().find(|t| t.kind == TaskKind::MarkReady);
        mark.is_some_and(|t| t.status == TaskStatus::Closed)
            && tasks
                .iter()
                .any(|t| t.kind == TaskKind::HumanReview && t.is_open())
    })
    .await;
}

#[tokio::test]
async fn a_row_made_from_a_pr_link_takes_the_pr_title() {
    let h = H::new();
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), detail(PrState::Open, "feat/x", ""));
    let url = "https://github.com/o/app/pull/7";
    let mut n = NewRow::new(RowKind::Feature, url);
    n.url = Some(url.into());
    let Reply::Created { id } = h.call(Command::RowCreate(n)).await else {
        panic!()
    };
    let title = || async {
        match h
            .call(Command::RowGet {
                id: RowId(id.clone()),
            })
            .await
        {
            Reply::Row(r) => r.view.row.title,
            r => panic!("{r:?}"),
        }
    };
    h.until(|| async { title().await == "Login fix" }).await;

    // A title I typed stays.
    let mut n = NewRow::new(RowKind::Feature, "My own words");
    n.url = Some(url.into());
    let Reply::Created { id } = h.call(Command::RowCreate(n)).await else {
        panic!()
    };
    match h.call(Command::RowGet { id: RowId(id) }).await {
        Reply::Row(r) => assert_eq!(r.view.row.title, "My own words"),
        r => panic!("{r:?}"),
    }
}

#[tokio::test]
async fn searching_a_pasted_link_finds_the_pr_then_its_rows() {
    let h = H::new();
    let url = "https://github.com/o/app/pull/7/files";
    let search = || async {
        let q = SearchQuery {
            text: url.into(),
            kinds: vec![],
            limit: 50,
        };
        match h.call(Command::Search(q)).await {
            Reply::SearchHits(hits) => hits,
            r => panic!("{r:?}"),
        }
    };
    let hits = search().await;
    assert_eq!(hits[0].target, EntityRef::Pr(pr_ref()));
    assert_eq!(hits[0].title, "o/app#7");

    let mut n = NewRow::new(RowKind::PrReview, "Review it");
    n.url = Some(url.into());
    let Reply::Created { id } = h.call(Command::RowCreate(n)).await else {
        panic!()
    };
    let hits = search().await;
    assert_eq!(hits[1].target, EntityRef::Row(RowId(id)));
    assert_eq!(hits[1].kind, SearchKind::Row);
}

#[tokio::test]
async fn search_and_recent_name_the_row_of_each_task() {
    let h = H::new();
    let row = h.feature("Door schedule editor").await;
    let task = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.row_id == row)
        .unwrap();
    let target = EntityRef::Task(task.id.clone());
    let named = format!("{} · Door schedule editor", task.title);
    for (text, title) in [
        (task.title.clone(), named.clone()),
        (task.short_ref(), format!("{} {named}", task.short_ref())),
    ] {
        let q = SearchQuery {
            text,
            kinds: vec![SearchKind::Task],
            limit: 50,
        };
        let Reply::SearchHits(hits) = h.call(Command::Search(q)).await else {
            panic!()
        };
        assert_eq!(
            hits.iter().find(|x| x.target == target).unwrap().title,
            title
        );
    }
    h.call(Command::HistoryRecord { target }).await;
    let Reply::Recent(r) = h.call(Command::HistoryRecent { limit: 15 }).await else {
        panic!()
    };
    assert_eq!(r[0].title, named);
}

#[tokio::test]
async fn a_number_finds_the_history_prs_with_that_number_in_every_repo() {
    let h = H::new();
    let other = PrRef {
        repo: "o/other".into(),
        ..pr_ref()
    };
    let longer = PrRef {
        number: 70,
        ..pr_ref()
    };
    for target in [
        EntityRef::Pr(pr_ref()),
        EntityRef::Pr(longer),
        EntityRef::Url("https://github.com/o/other/pull/7".into()),
        EntityRef::Url("https://example.com/7".into()),
    ] {
        h.call(Command::HistoryRecord { target }).await;
    }
    for (text, kinds) in [
        ("7", vec![]),
        ("#7", vec![]),
        ("7", vec![SearchKind::Pr, SearchKind::WorkItem]),
    ] {
        let q = SearchQuery {
            text: text.into(),
            kinds,
            limit: 50,
        };
        let Reply::SearchHits(hits) = h.call(Command::Search(q)).await else {
            panic!()
        };
        let mut found: Vec<_> = hits
            .iter()
            .map(|h| (&h.target, h.snippet.as_str()))
            .collect();
        found.sort_by_key(|f| f.1);
        assert_eq!(
            found,
            [
                (&EntityRef::Pr(pr_ref()), "o/app"),
                (&EntityRef::Pr(other.clone()), "o/other")
            ],
            "{text}"
        );
    }
}

#[test]
fn a_task_kind_set_to_a_skill_tells_its_agent_to_run_it() {
    let mut cfg = Config::default();
    cfg.agents
        .skills
        .insert(TaskKind::PrSummary, "pr-summarise".into());
    let mut s = crate::state::State::new(Default::default(), &cfg, chrono::Utc::now());
    let id = s.create_row(
        NewRow::new(RowKind::PrReview, "Review it"),
        chrono::Utc::now(),
    );
    let row = s.rows.iter().find(|r| r.id == id).unwrap().clone();
    let task_of = |k: TaskKind| {
        s.tasks
            .iter()
            .find(|t| t.row_id == id && t.kind == k)
            .unwrap()
            .clone()
    };
    let summary = s.task_prompt(&row, &task_of(TaskKind::PrSummary));
    assert!(
        summary.contains("Run the `/pr-summarise` skill"),
        "{summary}"
    );
    let review = s.task_prompt(&row, &task_of(TaskKind::CodeReview));
    assert!(!review.contains("Run the `/"), "{review}");
}

#[test]
fn the_last_of_a_pr_reviews_summary_and_code_review_waits_for_me_to_read() {
    let mut s =
        crate::state::State::new(Default::default(), &Config::default(), chrono::Utc::now());
    let id = s.create_row(
        NewRow::new(RowKind::PrReview, "Review it"),
        chrono::Utc::now(),
    );
    let task_of = |s: &crate::state::State, k: TaskKind| {
        s.tasks
            .iter()
            .find(|t| t.row_id == id && t.kind == k)
            .unwrap()
            .clone()
    };
    let review = task_of(&s, TaskKind::CodeReview);
    // The summary still runs, so the code review just closes.
    assert_eq!(s.review_before_close(&review), None);
    let i = s.tasks.iter().position(|t| t.id == review.id).unwrap();
    s.tasks[i].status = TaskStatus::Closed;
    let summary = task_of(&s, TaskKind::PrSummary);
    assert_eq!(
        s.review_before_close(&summary),
        Some(BlockReason::HumanReview)
    );
}

#[test]
fn a_task_kinds_instructions_are_added_to_its_prompt() {
    let mut cfg = Config::default();
    cfg.agents
        .instructions
        .insert(TaskKind::CodeReview, "Use the multi-review skill.".into());
    let mut s = crate::state::State::new(Default::default(), &cfg, chrono::Utc::now());
    let id = s.create_row(
        NewRow::new(RowKind::PrReview, "Review it"),
        chrono::Utc::now(),
    );
    let row = s.rows.iter().find(|r| r.id == id).unwrap().clone();
    let task_of = |k: TaskKind| {
        s.tasks
            .iter()
            .find(|t| t.row_id == id && t.kind == k)
            .unwrap()
            .clone()
    };
    let review = s.task_prompt(&row, &task_of(TaskKind::CodeReview));
    assert!(
        review.trim_end().ends_with("Use the multi-review skill."),
        "{review}"
    );
    let summary = s.task_prompt(&row, &task_of(TaskKind::PrSummary));
    assert!(!summary.contains("multi-review"), "{summary}");
}

#[test]
fn a_pipeline_set_in_config_replaces_that_kinds_built_in_tasks() {
    let cfg: Config = serde_json::from_value(serde_json::json!({
        "pipelines": { "feature": ["develop", { "kind": "review", "parallel": true }] }
    }))
    .unwrap();
    let mut s = crate::state::State::new(Default::default(), &cfg, chrono::Utc::now());
    let kinds = |s: &crate::state::State, id: &RowId| -> Vec<TaskKind> {
        s.tasks
            .iter()
            .filter(|t| &t.row_id == id)
            .map(|t| t.kind)
            .collect()
    };
    let feature = s.create_row(NewRow::new(RowKind::Feature, "F"), chrono::Utc::now());
    assert_eq!(kinds(&s, &feature), [TaskKind::Develop, TaskKind::Review]);
    let bug = s.create_row(NewRow::new(RowKind::Bug, "B"), chrono::Utc::now());
    assert_eq!(
        kinds(&s, &bug)[0],
        TaskKind::Reproduce,
        "bugs keep the built-in list"
    );
}

#[test]
fn an_evidence_step_saves_into_its_rows_folder_and_fills_the_pr_evidence_section() {
    let cfg: Config = serde_json::from_value(serde_json::json!({
        "pipelines": { "feature": ["develop", "evidence", "raise_draft_pr"] }
    }))
    .unwrap();
    let now = chrono::Utc::now();
    let mut s = crate::state::State::new(Default::default(), &cfg, now);
    s.evidence_root = std::path::Path::new("data").join("evidence");
    let id = s.create_row(NewRow::new(RowKind::Feature, "F"), now);
    let row = s.rows.iter().find(|r| r.id == id).unwrap().clone();
    let ev = s
        .tasks
        .iter()
        .find(|t| t.row_id == id && t.kind == TaskKind::Evidence)
        .unwrap()
        .clone();
    let p = s.task_prompt(&row, &ev);
    let folder = s.evidence_root.join(id.as_str()).display().to_string();
    assert!(p.contains(&folder), "{p}");
    assert_eq!(s.evidence_md(&id), "", "no evidence yet");
    s.handle(
        Command::ArtifactAdd(NewArtifact {
            row_id: None,
            task_id: Some(ev.id.clone()),
            kind: ArtifactKind::Evidence,
            title: "After: the new button".into(),
            content_md: "The Save button shows on the toolbar.".into(),
            path: Some(s.evidence_root.join(id.as_str()).join("after.png")),
        }),
        now,
    )
    .unwrap();
    assert_eq!(
        s.evidence_md(&id),
        "\n\n## Evidence\n\n### After: the new button\n\nThe Save button shows on the toolbar.\n\nFile: `after.png`"
    );
}

#[test]
fn each_pool_clone_gets_an_agent_named_after_its_repo_and_folder() {
    use crate::state::clone_agent_name;
    use std::path::Path;
    assert_eq!(
        clone_agent_name("cc-workspaces", None, Path::new(r"C:\Dev\cc-workspaces\3")),
        "ccw-3"
    );
    assert_eq!(
        clone_agent_name(
            "cc-workspaces",
            Some("ccws"),
            Path::new(r"C:\Dev\cc-workspaces\3")
        ),
        "ccws-3"
    );
    assert_eq!(
        clone_agent_name("app", None, Path::new("/src/app/7")),
        "app-7"
    );
    assert_eq!(
        clone_agent_name("my_big.repo", None, Path::new("/r/2")),
        "mybr-2"
    );
}

#[tokio::test]
async fn review_again_closes_once_anyone_approves() {
    let h = H::new();
    let mut waiting = detail(PrState::Open, "feat", "");
    waiting.snapshot.review = ReviewDecision::ReviewRequired;
    h.provider.details.lock().unwrap().insert(pr_ref(), waiting);
    h.integrate(EventKind::MyApprovalReset {
        head_sha: "abc1234".into(),
    });
    let open = || async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::ReReview && t.is_open())
    };
    h.until(open).await;
    h.integrate(EventKind::PrApproved { approvers: vec![] });
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::ReReview && t.resolution == Some(Resolution::Superseded))
    })
    .await;
}

#[tokio::test]
async fn a_reset_while_others_still_approve_asks_nothing_of_me() {
    let h = H::new();
    let mut approved = detail(PrState::Open, "feat", "");
    approved.snapshot.review = ReviewDecision::Approved;
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), approved);
    h.integrate(EventKind::ReviewRequested);
    h.until(|| async { h.board().await.rows.len() == 1 }).await;
    h.call(Command::PrRefresh { pr: pr_ref() }).await;
    h.integrate(EventKind::MyApprovalReset {
        head_sha: "abc1234".into(),
    });
    h.until(|| async {
        h.tasks()
            .await
            .iter()
            .any(|t| t.kind == TaskKind::ReReview && t.resolution == Some(Resolution::Superseded))
    })
    .await;
}

#[tokio::test]
async fn an_approved_pr_skips_summary_and_code_review_unless_i_bring_one_back() {
    let h = H::new();
    let mut approved = detail(PrState::Open, "feat", "");
    approved.snapshot.review = ReviewDecision::Approved;
    h.provider
        .details
        .lock()
        .unwrap()
        .insert(pr_ref(), approved);
    h.call(Command::OrchestratorPause).await;
    h.integrate(EventKind::ReviewRequested);
    let skipped =
        |k: TaskKind| move |t: &Task| t.kind == k && t.resolution == Some(Resolution::Superseded);
    h.until(|| async {
        let ts = h.tasks().await;
        ts.iter().any(skipped(TaskKind::PrSummary)) && ts.iter().any(skipped(TaskKind::CodeReview))
    })
    .await;
    // Dragged back: it runs anyway, even when the PR is seen as approved again.
    let review = h
        .tasks()
        .await
        .into_iter()
        .find(|t| t.kind == TaskKind::CodeReview)
        .unwrap();
    h.call(Command::TaskMove {
        id: review.id.clone(),
        to: TaskStatus::Waiting,
    })
    .await;
    h.call(Command::PrRefresh { pr: pr_ref() }).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(h.task(&review.id).await.is_open());
}

#[tokio::test]
async fn a_local_terminal_is_opened_and_typed_into_by_the_window_only() {
    let h = H::new();
    let size = PtySize { rows: 24, cols: 80 };
    let local = || Command::TerminalOpen {
        target: TerminalTarget::Local { cwd: None },
        size,
    };
    let api = h.engine.for_socket();
    let e = api.call(local()).await.unwrap_err();
    assert!(
        e.message.contains("only works from the pabrica window"),
        "{e:?}"
    );
    let id = match h.call(local()).await {
        Reply::Terminal { id } => id,
        r => panic!("{r:?}"),
    };
    assert!(h.ptys.0.lock().unwrap()[0].spec.cwd.is_dir());
    let typed = || Command::TerminalInput {
        id,
        bytes: b"whoami\r".to_vec(),
    };
    let e = api.call(typed()).await.unwrap_err();
    assert!(e.message.contains("local terminal"), "{e:?}");
    let e = api.call(Command::TerminalClose { id }).await.unwrap_err();
    assert!(e.message.contains("local terminal"), "{e:?}");
    assert!(
        matches!(h.call(typed()).await, Reply::Ok),
        "the window may type"
    );
}

#[tokio::test]
async fn a_bare_work_item_id_links_the_row_to_the_first_ado_account() {
    let mut cfg = config();
    cfg.integrations.ado.push(
        serde_json::from_value(serde_json::json!({
            "id": "ado:work", "base_url": "https://tfs.example.com/tfs/DefaultCollection", "project": "Doors"
        }))
        .unwrap(),
    );
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    let mut new = NewRow::new(RowKind::WorkItem, "AB#4567");
    new.url = Some("AB#4567".into());
    let Reply::Created { id } = h.call(Command::RowCreate(new)).await else {
        panic!("no row")
    };
    let Reply::Row(detail) = h.call(Command::RowGet { id: RowId(id) }).await else {
        panic!("row.get")
    };
    let wi = detail.view.row.work_item.expect("linked");
    assert_eq!(
        (wi.provider.0.as_str(), wi.project.as_str(), wi.id),
        ("ado:work", "Doors", 4567)
    );
}

#[tokio::test]
async fn row_and_task_detail_say_where_the_row_runs() {
    use pabrica_core::{HostReason, RunsIn};
    let h = H::new();
    let row = h.feature("Where am I").await;
    let Reply::Row(detail) = h.call(Command::RowGet { id: row }).await else {
        panic!()
    };
    let no_container = Some(RunsIn::Host(HostReason::NoDevcontainer));
    assert_eq!(detail.runs_in, no_container, "app has devcontainer: false");
    let task = h.tasks().await[0].id.clone();
    let Reply::Task(t) = h.call(Command::TaskGet { id: task }).await else {
        panic!()
    };
    assert_eq!(t.runs_in, no_container);
    let Reply::Created { id } = h
        .call(Command::RowCreate(NewRow::new(RowKind::Feature, "No repo")))
        .await
    else {
        panic!()
    };
    let Reply::Row(bare) = h.call(Command::RowGet { id: RowId(id) }).await else {
        panic!()
    };
    assert_eq!(bare.runs_in, Some(RunsIn::Host(HostReason::NoRepo)));
}
