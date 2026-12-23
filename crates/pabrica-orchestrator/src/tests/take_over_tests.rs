//! Who has a taken-over session: across a quit, a dev container that will not start, and two at once.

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
async fn a_dev_container_that_will_not_start_gives_the_session_back() {
    let mut cfg = config();
    cfg.repos[0].devcontainer = true;
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), cfg.clone());
    let (task, session, _) = h.take_over_one().await;
    drop(h);

    let h = H::with(store, LiveDriver::default(), cfg);
    *h.containers.attach_error.lock().unwrap() = Some("Docker is not running".into());
    let e = h.engine.call(open(&session)).await.unwrap_err();
    assert!(e.message.contains("Docker"), "{e}");
    h.sessions(1).await;
    assert_eq!(h.driver.task_of(0), task);
    assert_eq!(h.driver.spec(0).resume.as_deref(), Some("claude-1"));

    // While a terminal has it, a second try that fails changes nothing.
    let session = h.task(&task).await.session.unwrap();
    h.call(open(&session)).await;
    *h.containers.attach_error.lock().unwrap() = Some("Docker is not running".into());
    h.engine.call(open(&session)).await.unwrap_err();
    assert_eq!(h.session(&session).await.state, SessionState::Interactive);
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
}
