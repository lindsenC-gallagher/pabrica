//! Every Claude session survives a crash or a reboot (later.md, 2026-12-20).

use super::*;

impl H {
    /// A crashed task waits out its retry delay, then the next pass starts it again.
    pub(super) async fn retry_after_crash(&self, id: &TaskId) {
        self.status_is(id, TaskStatus::Waiting).await;
        self.clock.advance(chrono::Duration::seconds(
            crate::state::RETRY_DELAY_SECS + 1,
        ));
        self.board().await;
    }

    async fn claude_id_saved(&self, store: &MemoryStore, claude: &str) {
        self.until(|| async {
            (store.snapshot().sessions.iter())
                .any(|s| s.claude_session_id.as_deref() == Some(claude))
        })
        .await;
    }
}

fn started(claude: &str) -> AgentEvent {
    AgentEvent::Started {
        claude_session_id: claude.into(),
    }
}

#[tokio::test]
async fn a_kill_before_claude_starts_runs_the_task_again_on_a_fresh_session() {
    let store = Arc::new(MemoryStore::new());
    let driver = LiveDriver::default();
    let h = H::with(store.clone(), driver.clone(), config());
    h.feature("early").await;
    h.sessions(1).await;
    let id = driver.task_of(0);
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;

    let h = H::with(store, driver.clone(), config());
    h.sessions(2).await;
    assert_eq!(driver.task_of(1), id);
    assert_eq!(driver.spec(1).resume, None, "no Claude session to resume");
    assert_eq!(h.task(&id).await.status, TaskStatus::InProgress);
}

#[tokio::test]
async fn a_shutdown_that_kills_claude_first_resumes_the_task_after_the_reboot() {
    let store = Arc::new(MemoryStore::new());
    let driver = LiveDriver::default();
    let h = H::with(store.clone(), driver.clone(), config());
    h.feature("reboot").await;
    h.sessions(1).await;
    let id = driver.task_of(0);
    driver.emit(0, started("claude-r"));
    driver.emit(0, AgentEvent::AssistantText("Half way".into()));
    h.claude_id_saved(&store, "claude-r").await;
    // Windows kills `claude` first; pabrica goes before the retry is due.
    driver.emit(0, AgentEvent::Exited { code: Some(1) });
    h.status_is(&id, TaskStatus::Waiting).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(driver.count(), 1);
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;

    let h = H::with(store, driver.clone(), config());
    h.sessions(2).await;
    let spec = driver.spec(1);
    assert_eq!(spec.resume.as_deref(), Some("claude-r"));
    assert_eq!(spec.prompt, "Continue where you stopped.");
    assert_eq!(driver.task_of(1), id);
    assert_eq!(h.task(&id).await.status, TaskStatus::InProgress);
}

#[tokio::test]
async fn a_task_taken_over_in_the_terminal_opens_there_again_after_a_restart() {
    let store = Arc::new(MemoryStore::new());
    let driver = LiveDriver::default();
    let h = H::with(store.clone(), driver.clone(), config());
    h.feature("by hand").await;
    h.sessions(1).await;
    let task = driver.task_of(0);
    driver.emit(0, started("claude-t"));
    h.claude_id_saved(&store, "claude-t").await;
    let session = h.task(&task).await.session.unwrap();
    let cwd = h.call(Command::SessionList { task: None }).await;
    let size = PtySize { rows: 24, cols: 80 };
    let open = || Command::TerminalOpen {
        target: TerminalTarget::Session {
            id: session.clone(),
        },
        size,
    };
    assert!(matches!(h.call(open()).await, Reply::Terminal { .. }));
    let again = h.engine.call(open()).await.unwrap_err();
    assert!(again.message.contains("already open"), "{again:?}");
    // The PC restarts with the terminal open.
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;

    let h = H::with(store, driver.clone(), config());
    h.board().await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(driver.count(), 1, "no headless agent takes it back");
    assert_eq!(h.task(&task).await.status, TaskStatus::InProgress);
    let Reply::Terminal { id } = h.call(open()).await else {
        panic!("no terminal");
    };
    let pty = h.ptys.0.lock().unwrap()[0].spec.clone();
    assert_eq!(pty.args, ["--resume", "claude-t"]);
    let Reply::Sessions(before) = cwd else {
        panic!("{cwd:?}")
    };
    assert_eq!(pty.cwd, before[0].cwd, "the folder is kept");

    // Closing it hands the session back to the agents.
    h.call(Command::TerminalClose { id }).await;
    let pty = h.ptys.0.lock().unwrap().remove(0);
    drop(pty.output);
    pty.exited.send(Some(0)).unwrap();
    h.sessions(2).await;
    assert_eq!(driver.spec(1).resume.as_deref(), Some("claude-t"));
}

#[tokio::test]
async fn a_chat_cut_off_mid_answer_keeps_its_text_and_resumes_after_a_restart() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    let chat = h.new_chat().await;
    assert_eq!(h.call(ask(&chat, "Sum up the board")).await, Reply::Ok);
    h.sessions(1).await;
    h.driver.emit(0, started("claude-c"));
    h.driver
        .emit(0, AgentEvent::AssistantText("Three rows are".into()));
    h.until(|| async {
        let saved = store.snapshot().chats;
        saved.iter().any(|c| {
            c.claude_session_id.is_some()
                && (c.detail.messages.iter()).any(|m| m.text_md == "Three rows are")
        })
    })
    .await;
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;

    let h = H::with(store, LiveDriver::default(), config());
    let d = h.chat(&chat).await;
    let roles: Vec<ChatRole> = d.messages.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        [ChatRole::User, ChatRole::Assistant, ChatRole::Notice]
    );
    assert_eq!(d.messages[1].text_md, "Three rows are");
    assert_eq!(d.messages[2].text_md, crate::chat::CUT_OFF_NOTICE);
    assert_eq!(h.call(ask(&chat, "Go on")).await, Reply::Ok);
    h.sessions(1).await;
    assert_eq!(h.driver.spec(0).resume.as_deref(), Some("claude-c"));
}
