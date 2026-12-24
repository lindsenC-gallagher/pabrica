//! Who has a taken-over session: across a quit or a shutdown, a dev container that will not start,
//! two at once, and a move, close or answer while I have it.

use super::*;

const SIZE: PtySize = PtySize { rows: 24, cols: 80 };

fn open(session: &SessionId) -> Command {
    Command::TerminalOpen {
        target: TerminalTarget::Session {
            id: session.clone(),
        },
        size: SIZE,
    }
}

impl H {
    /// Starts one task's agent and takes its session over in a terminal.
    async fn take_over_one(&self) -> (TaskId, SessionId, TerminalId) {
        self.feature("by hand").await;
        self.sessions(1).await;
        let started = AgentEvent::Started {
            claude_session_id: "claude-1".into(),
        };
        self.driver.emit(0, started);
        self.until(|| self.store_has_claude_id()).await;
        let task = self.driver.task_of(0);
        let session = self.task(&task).await.session.unwrap();
        let Reply::Terminal { id } = self.call(open(&session)).await else {
            panic!("no terminal");
        };
        (task, session, id)
    }

    async fn session(&self, id: &SessionId) -> Session {
        let Reply::Sessions(all) = self.call(Command::SessionList { task: None }).await else {
            panic!("no sessions");
        };
        all.into_iter().find(|s| s.id == *id).unwrap()
    }
}

#[tokio::test]
async fn quitting_keeps_a_taken_over_session_mine_for_the_next_start() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    let (task, session, id) = h.take_over_one().await;

    // As a normal quit does: the windows close, and their terminals with them.
    h.engine.stopping();
    h.call(Command::TerminalClose { id }).await;
    let pty = h.ptys.0.lock().unwrap().remove(0);
    drop(pty.output);
    pty.exited.send(None).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.session(&session).await.state, SessionState::Interactive);
    drop(h);

    let h = H::with(store, LiveDriver::default(), config());
    assert_eq!(h.session(&session).await.state, SessionState::Interactive);
    assert_eq!(h.task(&task).await.status, TaskStatus::InProgress);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.driver.count(), 0, "no agent takes it");
    assert!(matches!(
        h.call(open(&session)).await,
        Reply::Terminal { .. }
    ));
}

#[tokio::test]
async fn a_dev_container_that_will_not_start_leaves_the_session_with_who_had_it() {
    let mut cfg = config();
    cfg.repos[0].devcontainer = true;
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), cfg.clone());
    let (task, session, _) = h.take_over_one().await;
    drop(h);

    // At sign-in Docker may not be up yet: the session is still mine, and I can try again.
    let h = H::with(store, LiveDriver::default(), cfg);
    *h.containers.attach_error.lock().unwrap() = Some("Docker is not running".into());
    let e = h.engine.call(open(&session)).await.unwrap_err();
    assert!(e.message.contains("Docker"), "{e}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.session(&session).await.state, SessionState::Interactive);
    assert_eq!(h.driver.count(), 0, "no agent takes it");

    // Hand back works with no terminal.
    let back = |id: &SessionId| Command::SessionHandBack { id: id.clone() };
    h.call(back(&session)).await;
    h.sessions(1).await;
    assert_eq!(h.driver.task_of(0), task);
    assert_eq!(h.driver.spec(0).resume.as_deref(), Some("claude-1"));

    // Taking it from its agent fails the same way, and the agent goes on.
    let session = h.task(&task).await.session.unwrap();
    *h.containers.attach_error.lock().unwrap() = Some("Docker is not running".into());
    h.engine.call(open(&session)).await.unwrap_err();
    assert_ne!(h.session(&session).await.state, SessionState::Interactive);
    assert_eq!(h.task(&task).await.status, TaskStatus::InProgress);
}

#[tokio::test]
async fn of_two_taken_over_sessions_of_a_task_the_older_is_handed_back_at_start() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    let (task, session, _) = h.take_over_one().await;
    let mut old = h.session(&session).await;
    old.id = SessionId::new();
    let old_id = old.id.clone();
    drop(h);
    store.apply(vec![Change::Session(old)]).await.unwrap();

    let h = H::with(store, LiveDriver::default(), config());
    assert_eq!(h.session(&old_id).await.state, SessionState::Interrupted);
    assert_eq!(h.session(&session).await.state, SessionState::Interactive);
    assert_eq!(h.task(&task).await.status, TaskStatus::InProgress);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.driver.count(), 0, "I still have the task");
    let told = h.notifications().await;
    let told = told
        .iter()
        .find(|n| n.title.contains("Handed back an older session"));
    let told = told.expect("says which one");
    assert_eq!(told.target, Some(EntityRef::Task(task)));
    assert_ne!(told.level, Level::Info, "stays until closed");
}

fn close(id: &TaskId) -> Command {
    Command::TaskClose {
        id: id.clone(),
        resolution: Resolution::Done,
        note: None,
    }
}

fn to_waiting(id: &TaskId) -> Command {
    Command::TaskMove {
        id: id.clone(),
        to: TaskStatus::Waiting,
    }
}

impl H {
    fn take_pty(&self) -> FakePty {
        self.ptys.0.lock().unwrap().remove(0)
    }

    async fn is_killed(&self, pty: &FakePty) {
        self.until(|| async { pty.input.try_iter().any(|i| matches!(i, PtyInput::Kill)) })
            .await;
    }
}

fn gone(pty: FakePty) {
    drop(pty.output);
    pty.exited.send(None).unwrap();
}

#[tokio::test]
async fn moving_a_task_i_have_closes_its_claude_and_no_agent_starts_before_that_is_gone() {
    let h = H::new();
    let (task, session, _) = h.take_over_one().await;
    let (before, pty) = (h.driver.count(), h.take_pty());

    h.call(to_waiting(&task)).await;
    assert_eq!(h.session(&session).await.state, SessionState::Ended);
    h.is_killed(&pty).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.driver.count(), before, "Claude is still in the folder");
    let e = h.engine.call(open(&session)).await.unwrap_err();
    assert!(e.message.contains("still closing"), "{e}");

    gone(pty);
    h.sessions(before + 1).await;
    assert_eq!(h.driver.task_of(before), task);
}

#[tokio::test]
async fn closing_a_task_or_its_row_closes_the_claude_i_have_in_it() {
    for whole_row in [false, true] {
        let h = H::new();
        let (task, ..) = h.take_over_one().await;
        let pty = h.take_pty();
        let row = h.task(&task).await.row_id;
        h.call(match whole_row {
            true => Command::RowClose { id: row },
            false => close(&task),
        })
        .await;
        h.is_killed(&pty).await;
    }
}

#[tokio::test]
async fn only_the_window_ends_a_session_i_have() {
    let h = H::new();
    let (task, session, _) = h.take_over_one().await;
    let row = h.task(&task).await.row_id;
    let assign = Command::TaskAssign {
        id: task.clone(),
        agent: None,
    };
    let done = Command::TaskComplete {
        id: task.clone(),
        summary: "done".into(),
        artifacts: vec![],
        verdict: None,
    };
    let socket = h.engine.for_socket();
    let token = h.driver.env_of(0, "PABRICA_SESSION_TOKEN");
    let own = (socket.as_session(Some(session.clone()))).with_token(Some(token));
    let row = Command::RowClose { id: row };
    for (who, c) in [
        (&socket, close(&task)),
        (&socket, to_waiting(&task)),
        (&socket, assign.clone()),
        (&socket, done.clone()),
        (&socket, row),
        (&own, close(&task)),
        (&own, to_waiting(&task)),
        (&own, assign),
    ] {
        let name = c.method();
        let e = who.call(c).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::Forbidden, "{name}: {e}");
    }
    let e = socket.call(close(&task)).await.unwrap_err();
    assert!(e.message.contains("open in a terminal"), "{e}");
    assert_eq!(h.session(&session).await.state, SessionState::Interactive);

    // Its own Claude may still report that it is done, and I read its last words.
    own.call(done).await.unwrap();
    assert_eq!(h.task(&task).await.status, TaskStatus::Closed);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let pty = h.take_pty();
    assert!(!pty.input.try_iter().any(|i| matches!(i, PtyInput::Kill)));
}

#[tokio::test]
async fn an_answer_never_starts_an_agent_on_a_session_i_have() {
    let h = H::new();
    h.feature("by hand").await;
    h.sessions(1).await;
    let started = AgentEvent::Started {
        claude_session_id: "claude-1".into(),
    };
    h.driver.emit(0, started);
    h.until(|| h.store_has_claude_id()).await;
    let task = h.driver.task_of(0);
    let session = h.task(&task).await.session.unwrap();
    let ask = Command::TaskBlock {
        id: task.clone(),
        question: "Which one?".into(),
        questions: vec![],
    };
    h.call(ask).await;
    h.call(open(&session)).await;
    let before = h.driver.count();

    let e = (h.engine.call(Command::TaskReply {
        id: task.clone(),
        text: "The first".into(),
    }))
    .await
    .unwrap_err();
    assert_eq!(e.message, "You have this session. Hand it back first.");
    let allow = Command::SessionPermission {
        id: session.clone(),
        request_id: "late".into(),
        allow: true,
        note: None,
    };
    let e = h.engine.call(allow).await.unwrap_err();
    assert_eq!(e.message, "You have this session. Hand it back first.");
    assert_eq!(h.task(&task).await.status, TaskStatus::Blocked);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.driver.count(), before);
}

#[tokio::test]
async fn a_terminal_that_ends_by_itself_hands_back_after_a_while() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    let (task, session, id) = h.take_over_one().await;
    let before = h.driver.count();
    // A logoff ends `claude` first, and pabrica only later.
    gone(h.take_pty());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.session(&session).await.state, SessionState::Interactive);
    assert_eq!(h.driver.count(), before);
    let saved = store.snapshot().sessions;
    let saved = saved.iter().find(|s| s.id == session).unwrap();
    assert_eq!(
        saved.state,
        SessionState::Interactive,
        "mine at the next start"
    );

    let wait = chrono::Duration::seconds(crate::state::RETRY_DELAY_SECS + 1);
    h.clock.advance(wait);
    h.board().await;
    h.sessions(before + 1).await;
    assert_eq!(h.driver.task_of(before), task);

    // The view of the ended terminal closes late: the agent keeps the session.
    h.call(Command::TerminalClose { id }).await;
    assert_ne!(h.session(&session).await.state, SessionState::Interrupted);
}

#[tokio::test]
async fn closing_the_view_of_an_ended_terminal_hands_back_at_once() {
    let h = H::new();
    let (task, session, id) = h.take_over_one().await;
    let before = h.driver.count();
    gone(h.take_pty());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.session(&session).await.state, SessionState::Interactive);
    h.call(Command::TerminalClose { id }).await;
    h.sessions(before + 1).await;
    assert_eq!(h.driver.task_of(before), task);
}

/// A Fix CI task on a row with a PR, whose session I took over.
async fn on_a_fix(store: Arc<MemoryStore>) -> (H, TaskId, SessionId, TerminalId, FakePty) {
    let h = H::with(store, LiveDriver::default(), config());
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("ci").await;
    let patch = RowPatch {
        pr: Some(Some(pr_ref())),
        ..Default::default()
    };
    h.call(Command::RowUpdate { id: row, patch }).await;
    h.integrate(ci_failed("abc"));
    let fix = |t: &Task| t.kind == TaskKind::FixCi;
    h.until(|| async { h.tasks().await.iter().any(fix) }).await;
    h.call(Command::OrchestratorResume).await;
    h.sessions(1).await;
    let started = AgentEvent::Started {
        claude_session_id: "claude-1".into(),
    };
    h.driver.emit(0, started);
    h.until(|| h.store_has_claude_id()).await;
    let task = h.driver.task_of(0);
    assert_eq!(h.task(&task).await.kind, TaskKind::FixCi);
    let session = h.task(&task).await.session.unwrap();
    let Reply::Terminal { id } = h.call(open(&session)).await else {
        panic!("no terminal");
    };
    let pty = h.take_pty();
    (h, task, session, id, pty)
}

/// The same, on a task of another `kind`: the restart reads it from the store.
async fn on_a(kind: TaskKind) -> (H, TaskId, SessionId, FakePty) {
    let store = Arc::new(MemoryStore::new());
    let (h, task, session, _, pty) = on_a_fix(store.clone()).await;
    if kind == TaskKind::FixCi {
        return (h, task, session, pty);
    }
    let mut t = h.task(&task).await;
    t.kind = kind;
    drop(h);
    store.apply(vec![Change::Task(t)]).await.unwrap();
    let h = H::with(store, LiveDriver::default(), config());
    h.call(open(&session)).await;
    let pty = h.take_pty();
    (h, task, session, pty)
}

fn ci_failed(sha: &str) -> EventKind {
    EventKind::CiFailed {
        head_sha: sha.into(),
        checks: vec!["build".into()],
    }
}

fn ci_passed() -> EventKind {
    EventKind::CiPassed {
        head_sha: "abc".into(),
    }
}

fn done(id: &TaskId) -> Command {
    Command::TaskComplete {
        id: id.clone(),
        summary: "done".into(),
        artifacts: vec![],
        verdict: None,
    }
}

/// Every command that can end a session or start a task, but for the ones that ask me first.
fn commands(task: &TaskId, row: &RowId, session: &SessionId) -> Vec<Command> {
    let id = || task.clone();
    let triage = |fix| Command::TaskTriage {
        id: id(),
        fix,
        note: None,
    };
    let retry = |fresh| Command::TaskRetry {
        id: id(),
        note: None,
        fresh,
    };
    vec![
        Command::TaskReply {
            id: id(),
            text: "Go on".into(),
        },
        triage(true),
        triage(false),
        retry(true),
        retry(false),
        Command::TaskStart { id: id() },
        Command::TaskAssign {
            id: id(),
            agent: None,
        },
        Command::TaskMove {
            id: id(),
            to: TaskStatus::InProgress,
        },
        done(task),
        Command::TaskFail {
            id: id(),
            findings: "no".into(),
        },
        Command::TaskBlock {
            id: id(),
            question: "Which?".into(),
            questions: vec![],
        },
        Command::SessionPermission {
            id: session.clone(),
            request_id: "late".into(),
            allow: true,
            note: None,
        },
        Command::RowReopen { id: row.clone() },
        Command::OrchestratorPause,
        Command::OrchestratorResume,
    ]
}

/// The two rules, on every route: nothing but me ends the Claude I have open, and no agent starts
/// in its folder.
#[tokio::test]
async fn no_route_ends_the_claude_i_have_open_or_starts_an_agent_beside_it() {
    let sha = || "abc".to_owned();
    let thread = EventKind::ReviewThread {
        thread_id: "T1".into(),
        author: "sam".into(),
        is_bot: true,
        excerpt: "Fix this".into(),
        url: "https://github.com/o/r/pull/7".into(),
    };
    // The first six close the task itself.
    let events = [
        (TaskKind::Merge, EventKind::PrMerged),
        (TaskKind::MarkReady, EventKind::PrMerged),
        (TaskKind::CheckReply, EventKind::PrClosed),
        (TaskKind::ReReview, EventKind::PrMerged),
        (
            TaskKind::ReReview,
            EventKind::PrApproved { approvers: vec![] },
        ),
        (
            TaskKind::ReReview,
            EventKind::MyApproved { head_sha: sha() },
        ),
        (TaskKind::FixCi, ci_passed()),
        (TaskKind::FixCi, EventKind::PrMerged),
        (TaskKind::FixCi, EventKind::PrClosed),
        (TaskKind::FixCi, EventKind::PrApproved { approvers: vec![] }),
        (TaskKind::FixCi, EventKind::PrReady),
        (TaskKind::FixCi, EventKind::MergeQueueLeft),
        (TaskKind::FixCi, ci_failed("def")),
        (
            TaskKind::FixCi,
            EventKind::MergeConflict { head_sha: sha() },
        ),
        (TaskKind::FixCi, EventKind::PrMergeReady { head_sha: sha() }),
        (TaskKind::FixCi, thread),
    ];
    let n = commands(&TaskId::new(), &RowId::new(), &SessionId::new()).len();
    for route in 0..events.len() + n {
        let kind = events.get(route).map_or(TaskKind::FixCi, |e| e.0);
        let (h, task, session, pty) = on_a(kind).await;
        let before = h.driver.count();
        let row = h.task(&task).await.row_id;
        let name = if let Some((_, e)) = events.get(route) {
            h.integrate(e.clone());
            if route < 6 {
                h.status_is(&task, TaskStatus::Closed).await;
            }
            format!("{kind:?} {e:?}")
        } else {
            let c = commands(&task, &row, &session).swap_remove(route - events.len());
            let name = format!("{c:?}");
            let _ = h.engine.call(c).await;
            name
        };
        tokio::time::sleep(Duration::from_millis(80)).await;
        h.board().await;
        let killed = pty.input.try_iter().any(|i| matches!(i, PtyInput::Kill));
        assert!(!killed, "{name} ended my Claude");
        assert_eq!(h.driver.count(), before, "{name} started an agent");
        let state = h.session(&session).await.state;
        assert_eq!(state, SessionState::Interactive, "{name}");
        assert!(h.ws.removed.lock().unwrap().is_empty(), "{name}");
    }
}

#[tokio::test]
async fn when_my_task_ends_without_me_i_am_told_and_the_next_task_waits_for_me() {
    let (h, task, session, id, pty) = on_a_fix(Arc::new(MemoryStore::new())).await;
    // My own Claude reports that it is done.
    h.call(done(&task)).await;
    assert_eq!(h.task(&task).await.status, TaskStatus::Closed);
    let told = h.notifications().await;
    let told = told.iter().find(|n| n.title.contains("still open"));
    assert_eq!(told.unwrap().target, Some(EntityRef::Task(task.clone())));
    let e = h.engine.call(open(&session)).await.unwrap_err();
    assert!(e.message.contains("already open"), "{e}");
    // The next task's card names the task to hand back.
    let b = h.board().await;
    let mut next = b.rows[0].tasks.iter().filter(|t| t.available);
    assert!(next.any(|t| t.waiting_for.as_ref() == Some(&task)));

    h.call(Command::TerminalClose { id }).await;
    gone(pty);
    h.sessions(2).await;
    assert_ne!(h.driver.task_of(1), task);
    assert_eq!(h.session(&session).await.state, SessionState::Ended);
}

#[tokio::test]
async fn a_done_rows_folder_goes_once_i_am_out_of_it() {
    let h = H::new();
    let (task, _, id) = h.take_over_one().await;
    let (pty, row) = (h.take_pty(), h.task(&task).await.row_id);
    let shell = Command::TerminalOpen {
        target: TerminalTarget::Shell { row: row.clone() },
        size: SIZE,
    };
    let Reply::Terminal { id: shell } = h.call(shell).await else {
        panic!("no shell");
    };
    for t in h.tasks().await.iter().filter(|t| t.is_open()) {
        if t.id != task {
            h.call(close(&t.id)).await;
        }
    }
    // The last task: the row closes itself.
    h.call(done(&task)).await;
    let closed = |n: &Notification| n.kind == NotificationKind::RowClosed;
    h.until(|| async { h.notifications().await.iter().any(closed) })
        .await;
    h.call(Command::TerminalClose { id }).await;
    gone(pty);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(h.ws.removed.lock().unwrap().is_empty(), "my shell is in it");
    h.call(Command::TerminalClose { id: shell }).await;
    gone(h.take_pty());
    h.until(|| async { *h.ws.removed.lock().unwrap() == [row.clone()] })
        .await;
}

#[tokio::test]
async fn a_session_of_a_closed_task_is_handed_back_at_start_and_named() {
    let store = Arc::new(MemoryStore::new());
    let (h, task, session, ..) = on_a_fix(store.clone()).await;
    h.call(done(&task)).await;
    assert_eq!(h.task(&task).await.status, TaskStatus::Closed);
    drop(h);

    let h = H::with(store, LiveDriver::default(), config());
    assert_eq!(h.session(&session).await.state, SessionState::Ended);
    let told = h.notifications().await;
    assert!(told.iter().any(|n| n.title.contains("of a closed task")));
}

fn shell_on(row: &RowId) -> Command {
    Command::TerminalOpen {
        target: TerminalTarget::Shell { row: row.clone() },
        size: SIZE,
    }
}

impl H {
    /// Closes every open task of my one row but `keep`.
    async fn close_others(&self, keep: &TaskId) {
        for t in self.tasks().await.iter().filter(|t| t.is_open()) {
            if t.id != *keep {
                self.call(close(&t.id)).await;
            }
        }
    }

    async fn row_closed_itself(&self) {
        let closed = |n: &Notification| n.kind == NotificationKind::RowClosed;
        self.until(|| async { self.notifications().await.iter().any(closed) })
            .await;
    }

    fn removed(&self) -> Vec<RowId> {
        self.ws.removed.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn a_folder_is_kept_while_a_shell_is_still_opening_in_it() {
    let h = H::new();
    let (task, ..) = h.take_over_one().await;
    let (pty, row) = (h.take_pty(), h.task(&task).await.row_id);
    h.close_others(&task).await;
    *h.ws.delay.lock().unwrap() = Duration::from_millis(400);
    let (engine, open) = (h.engine.clone(), shell_on(&row));
    let shell = tokio::spawn(async move { engine.call(open).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.call(close(&task)).await;
    gone(pty);
    h.row_closed_itself().await;
    let Ok(Reply::Terminal { id }) = shell.await.unwrap() else {
        panic!("no shell");
    };
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(h.removed(), [], "my shell opened in it");
    h.call(Command::TerminalClose { id }).await;
    gone(h.take_pty());
    h.until(|| async { h.removed() == [row.clone()] }).await;
}

#[tokio::test]
async fn no_terminal_opens_in_a_folder_that_is_being_removed() {
    let h = H::new();
    let (task, session, _) = h.take_over_one().await;
    let (pty, row) = (h.take_pty(), h.task(&task).await.row_id);
    h.close_others(&task).await;
    *h.ws.remove_delay.lock().unwrap() = Duration::from_millis(400);
    h.call(close(&task)).await;
    gone(pty);
    h.row_closed_itself().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(h.removed(), [], "the removal still runs");
    for cmd in [shell_on(&row), open(&session)] {
        let e = h.engine.call(cmd).await.unwrap_err();
        assert!(e.message.contains("being removed"), "{e}");
    }
    h.until(|| async { h.removed() == [row.clone()] }).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(matches!(
        h.call(shell_on(&row)).await,
        Reply::Terminal { .. }
    ));
}

#[tokio::test]
async fn a_folder_my_shell_kept_goes_after_a_restart_and_one_i_closed_by_hand_is_kept() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    let (task, ..) = h.take_over_one().await;
    let (pty, row) = (h.take_pty(), h.task(&task).await.row_id);
    h.call(shell_on(&row)).await;
    h.close_others(&task).await;
    h.call(close(&task)).await;
    gone(pty);
    h.row_closed_itself().await;
    h.engine.stopping();
    gone(h.take_pty());
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(h.removed(), []);
    drop(h);
    let h = H::with(store, LiveDriver::default(), config());
    h.until(|| async { h.removed() == [row.clone()] }).await;

    // Closed by hand while I had a session of a task that is done: nothing asked for a removal.
    let store = Arc::new(MemoryStore::new());
    let (h, task, session, ..) = on_a_fix(store.clone()).await;
    h.call(done(&task)).await;
    let id = h.task(&task).await.row_id;
    h.engine.stopping();
    h.call(Command::RowClose { id }).await;
    drop(h);
    let h = H::with(store, LiveDriver::default(), config());
    assert_eq!(h.session(&session).await.state, SessionState::Ended);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(h.removed(), []);
}

#[tokio::test]
async fn at_start_no_agent_goes_on_beside_my_claude() {
    for other_row in [false, true] {
        let mut cfg = config();
        if other_row {
            cfg.repos[0].isolation = pabrica_config::Isolation::InPlace;
        }
        let store = Arc::new(MemoryStore::new());
        let h = H::with(store.clone(), LiveDriver::default(), cfg.clone());
        let (task, mine, _) = h.take_over_one().await;
        let row = h.task(&task).await.row_id;
        if other_row {
            h.feature("next door").await;
        }
        let all = h.tasks().await;
        let mut next = (all.iter())
            .find(|t| t.id != task && (t.row_id != row) == other_row && !t.kind.runs_remotely())
            .cloned()
            .unwrap();
        let mut running = h.session(&mine).await;
        drop(h);
        running.id = SessionId::new();
        running.task_id = Some(next.id.clone());
        running.state = SessionState::Running;
        running.claude_session_id = Some("claude-2".into());
        next.status = TaskStatus::InProgress;
        next.session = Some(running.id.clone());
        let saved = vec![Change::Task(next.clone()), Change::Session(running.clone())];
        store.apply(saved).await.unwrap();

        let h = H::with(store, LiveDriver::default(), cfg);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(h.driver.count(), 0, "other row: {other_row}");
        assert_eq!(h.task(&next.id).await.status, TaskStatus::Waiting);
        assert_eq!(h.session(&mine).await.state, SessionState::Interactive);
        // Once mine is back, the other goes on with its own conversation.
        h.call(Command::SessionHandBack { id: mine }).await;
        assert_eq!(
            h.session(&running.id).await.claude_session_id.as_deref(),
            Some("claude-2")
        );
        h.sessions(1).await;
    }
}

#[tokio::test]
async fn a_row_that_waits_for_my_claude_on_another_row_of_one_checkout_says_so() {
    let mut cfg = config();
    cfg.repos[0].isolation = pabrica_config::Isolation::InPlace;
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    let (task, session, _) = h.take_over_one().await;
    let row = h.feature("next door").await;
    let Reply::Board(b) = h
        .call(Command::BoardGet {
            filter: BoardFilter::default(),
        })
        .await
    else {
        panic!("no board");
    };
    let next = b.rows.iter().find(|r| r.row.id == row).unwrap();
    let on = next.tasks.iter().find_map(|t| t.waits_on.as_ref());
    let on = on.expect("the card says why");
    assert_eq!(on.yours.as_ref(), Some(&session));
    assert_eq!(on.repo, Some("app".into()));

    h.call(done(&task)).await;
    let told = h.notifications().await;
    let told = told.iter().find(|n| n.title.contains("still open"));
    assert!(told.unwrap().body.contains("in the repo app"));
    assert_eq!(h.driver.count(), 1, "no agent beside me");
}

#[tokio::test]
async fn take_over_and_open_terminal_run_in_the_repos_container_when_it_has_one() {
    for on in [true, false] {
        let mut cfg = config();
        cfg.repos[0].devcontainer = on;
        let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
        let (task, session, _) = h.take_over_one().await;
        let folder = h.session(&session).await.cwd;
        h.call(shell_on(&h.task(&task).await.row_id)).await;
        for program in ["claude", "bash"] {
            let spec = h.take_pty().spec;
            assert_eq!(spec.cwd, folder, "{program}");
            let docker = spec.program.starts_with("docker");
            assert_eq!(docker, on, "{program}: {}", spec.program);
            let inside = |a: &str| spec.args.iter().any(|x| x == a);
            assert_eq!(inside(program), on, "{program}: {:?}", spec.args);
            assert_eq!(inside("/workspaces/app"), on, "{program}: {:?}", spec.args);
        }
        let attached = h.containers.attached.lock().unwrap().clone();
        assert!(attached.iter().all(|f| *f == folder), "{attached:?}");
        assert_eq!(attached.is_empty(), !on);
    }
}
