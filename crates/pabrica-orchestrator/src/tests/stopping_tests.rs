//! "Stop the agent" after a hold or a pause: it ends in order and goes on later.

use super::*;
use crate::state::{NOT_NOW, STOP_PROMPT, STOP_WITHIN};

fn started(claude: &str) -> AgentEvent {
    AgentEvent::Started {
        claude_session_id: claude.into(),
    }
}

fn turn_ended(text: &str) -> AgentEvent {
    AgentEvent::TurnEnded {
        is_error: false,
        last_text: text.into(),
    }
}

/// An agent at work on a new row.
struct Work {
    h: H,
    store: Arc<MemoryStore>,
    row: RowId,
    task: TaskId,
    session: SessionId,
}

impl Work {
    async fn new() -> Self {
        let store = Arc::new(MemoryStore::new());
        let h = H::with(store.clone(), LiveDriver::default(), config());
        let row = h.feature("held").await;
        h.sessions(1).await;
        h.driver.emit(0, started("claude-s"));
        h.until(|| h.store_has_claude_id()).await;
        let task = h.driver.task_of(0);
        let session = h.task(&task).await.session.unwrap();
        Self {
            h,
            store,
            row,
            task,
            session,
        }
    }

    async fn hold(&self, on: bool) {
        let patch = RowPatch {
            hold: Some(on),
            ..Default::default()
        };
        let id = self.row.clone();
        self.h.call(Command::RowUpdate { id, patch }).await;
    }

    async fn stop(&self) {
        let ids = vec![self.session.clone()];
        self.h.call(Command::SessionStop { ids }).await;
    }

    async fn state(&self) -> SessionState {
        let Reply::Sessions(all) = self.h.call(Command::SessionList { task: None }).await else {
            panic!("no sessions");
        };
        all.iter().find(|s| s.id == self.session).unwrap().state
    }

    async fn controls(&self, n: usize) -> Vec<AgentControl> {
        self.h.board().await;
        self.h.driver.controls(n)
    }

    /// The task waits, with nothing that says it went wrong.
    async fn waits(&self) {
        self.h.status_is(&self.task, TaskStatus::Waiting).await;
        assert_eq!(self.h.task(&self.task).await.block, None);
        assert_eq!(self.state().await, SessionState::Interrupted);
        assert!(self.h.notifications().await.is_empty());
        let row = self.h.call(Command::BoardGet {
            filter: Default::default(),
        });
        let Reply::Board(b) = row.await else {
            panic!("no board");
        };
        let tasks = || b.rows.iter().flat_map(|r| &r.tasks);
        assert!(tasks().all(|t| t.retrying.is_none()), "not a crash");
    }

    /// It goes on in the same conversation as session `n` of the driver.
    async fn goes_on(&self, n: usize) {
        self.h.sessions(n + 1).await;
        let spec = self.h.driver.spec(n);
        assert_eq!(spec.resume.as_deref(), Some("claude-s"));
        assert_eq!(spec.session, self.session);
        assert_eq!(self.h.driver.task_of(n), self.task);
    }
}

fn told() -> AgentControl {
    AgentControl::UserMessage(STOP_PROMPT.into())
}

#[tokio::test]
async fn a_stopped_agent_ends_its_turn_and_goes_on_in_the_same_conversation() {
    for pause in [false, true] {
        let w = Work::new().await;
        match pause {
            true => drop(w.h.call(Command::OrchestratorPause).await),
            false => w.hold(true).await,
        }
        assert!(w.controls(0).await.is_empty(), "a hold alone stops nobody");
        w.stop().await;
        w.stop().await;
        assert_eq!(w.controls(0).await, [told()], "told once");
        w.h.driver.emit(0, turn_ended("Half of it is done."));
        w.waits().await;
        assert_eq!(w.controls(0).await, [AgentControl::Stop]);
        // What it still says does not end its conversation.
        w.h.driver.emit(0, turn_ended("Bye."));
        w.waits().await;

        match pause {
            true => drop(w.h.call(Command::OrchestratorResume).await),
            false => w.hold(false).await,
        }
        w.h.board().await;
        assert_eq!(w.h.driver.count(), 1, "not while the old process runs");
        w.h.driver.emit(0, AgentEvent::Exited { code: Some(1) });
        w.goes_on(1).await;
        // A later crash still has its one retry.
        w.h.driver.emit(1, AgentEvent::Exited { code: Some(1) });
        w.h.status_is(&w.task, TaskStatus::Waiting).await;
        assert_eq!(w.h.task(&w.task).await.block, None);
    }
}

#[tokio::test]
async fn an_agent_that_does_not_end_in_time_is_stopped() {
    let w = Work::new().await;
    w.hold(true).await;
    w.stop().await;
    w.controls(0).await;
    w.h.clock
        .advance(STOP_WITHIN - chrono::Duration::seconds(1));
    assert!(w.controls(0).await.is_empty(), "it has time");
    w.h.clock.advance(chrono::Duration::seconds(1));
    w.h.board().await;
    w.waits().await;
    assert_eq!(w.controls(0).await, [AgentControl::Stop]);
    w.h.driver.emit(0, AgentEvent::Exited { code: None });
    w.hold(false).await;
    w.goes_on(1).await;
}

#[tokio::test]
async fn an_agent_that_crashes_or_fails_while_it_stops_uses_no_retry() {
    let error = AgentEvent::TurnEnded {
        is_error: true,
        last_text: "overloaded".into(),
    };
    for end in [AgentEvent::Exited { code: Some(1) }, error] {
        let w = Work::new().await;
        w.hold(true).await;
        w.stop().await;
        w.h.driver.emit(0, end);
        w.waits().await;
        w.h.driver.emit(0, AgentEvent::Exited { code: None });
        w.hold(false).await;
        w.goes_on(1).await;
    }
}

#[tokio::test]
async fn a_restart_while_or_after_it_stops_keeps_the_task_waiting_until_the_hold_ends() {
    for ended in [false, true] {
        let mut w = Work::new().await;
        w.hold(true).await;
        w.stop().await;
        if ended {
            w.h.driver.emit(0, turn_ended("Half."));
            w.waits().await;
        }
        w.h.board().await;
        let old = std::mem::replace(
            &mut w.h,
            H::with(Default::default(), LiveDriver::default(), config()),
        );
        drop(old);
        tokio::time::sleep(Duration::from_millis(30)).await;
        w.h = H::with(w.store.clone(), LiveDriver::default(), config());
        w.waits().await;
        assert_eq!(w.h.driver.count(), 0, "ended first: {ended}");
        w.hold(false).await;
        w.goes_on(0).await;
    }
}

#[tokio::test]
async fn an_agent_that_finishes_or_was_left_alone_is_not_stopped() {
    // Left to finish: nothing is sent, and its report counts.
    let w = Work::new().await;
    w.stop().await;
    assert!(w.controls(0).await.is_empty(), "nothing is on hold");
    w.hold(true).await;
    w.h.complete(0).await;
    w.h.status_is(&w.task, TaskStatus::Closed).await;
    w.stop().await;
    assert!(!w.controls(0).await.contains(&told()));
    assert_eq!(w.h.task(&w.task).await.status, TaskStatus::Closed);
    // Asked to stop, and done all the same.
    let w = Work::new().await;
    w.hold(true).await;
    w.stop().await;
    w.h.complete(0).await;
    w.h.driver.emit(0, turn_ended("Done."));
    w.h.status_is(&w.task, TaskStatus::Closed).await;
    w.h.clock.advance(STOP_WITHIN * 2);
    w.h.board().await;
    assert_eq!(w.h.task(&w.task).await.status, TaskStatus::Closed);
}

#[tokio::test]
async fn nobody_is_asked_anything_while_an_agent_stops() {
    let w = Work::new().await;
    w.hold(true).await;
    w.stop().await;
    w.controls(0).await;
    w.h.driver.emit(
        0,
        AgentEvent::PermissionRequest {
            request_id: "p".into(),
            tool: "Bash".into(),
            input: serde_json::json!({ "command": "cargo publish" }),
        },
    );
    w.h.driver.emit(
        0,
        AgentEvent::Question {
            request_id: "q".into(),
            text: "Which one?".into(),
            input: serde_json::Value::Null,
        },
    );
    let mut got = Vec::new();
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while got.len() < 2 && std::time::Instant::now() < end {
        got.extend(w.controls(0).await);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let deny = AgentControl::PermissionReply {
        request_id: "p".into(),
        allow: false,
        note: Some(NOT_NOW.into()),
    };
    let answer = AgentControl::Answer {
        request_id: "q".into(),
        text: NOT_NOW.into(),
    };
    assert_eq!(got, [deny, answer]);
    assert_eq!(w.h.task(&w.task).await.status, TaskStatus::InProgress);
    w.h.driver.emit(0, turn_ended("Which one?"));
    w.waits().await;
}

#[tokio::test]
async fn an_agent_that_still_starts_is_told_once_it_runs() {
    let h = H::new();
    let row = h.feature("slow").await;
    *h.ws.delay.lock().unwrap() = Duration::from_millis(300);
    let _ = h.feature("other").await;
    let find = || async {
        let all = h.tasks().await;
        all.into_iter()
            .find(|t| t.row_id != row && t.status == TaskStatus::InProgress)
    };
    h.until(|| async { find().await.is_some() }).await;
    let t = find().await.unwrap();
    h.call(Command::OrchestratorPause).await;
    let ids = vec![t.session.clone().unwrap()];
    h.call(Command::SessionStop { ids }).await;
    h.sessions(2).await;
    let n = (0..2).find(|n| h.driver.task_of(*n) == t.id).unwrap();
    h.until(|| async { h.driver.controls(n).contains(&told()) })
        .await;
}

#[tokio::test]
async fn a_client_cannot_stop_an_agent() {
    let w = Work::new().await;
    w.hold(true).await;
    let ids = vec![w.session.clone()];
    let e = (w.h.engine.for_socket())
        .call(Command::SessionStop { ids })
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::Forbidden);
    assert!(w.controls(0).await.is_empty());
}
