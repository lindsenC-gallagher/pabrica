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
