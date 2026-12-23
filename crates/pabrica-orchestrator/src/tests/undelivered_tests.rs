//! A note is delivered only when Claude has it: a start that fails or a restart never loses it.

use super::*;

const NOTE: &str = "look at the blue door";

fn started() -> AgentEvent {
    AgentEvent::Started {
        claude_session_id: "claude-1".into(),
    }
}

fn gone() -> AgentEvent {
    AgentEvent::Exited { code: Some(1) }
}

fn no_such_session() -> AgentEvent {
    AgentEvent::TurnEnded {
        is_error: true,
        last_text: "No conversation found with session ID: claude-1".into(),
    }
}

/// A task whose agent asked me something.
async fn asked(h: &H) -> TaskId {
    h.feature("Doors").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    h.driver.emit(0, started());
    h.driver.emit(0, turn_end("Which door?"));
    h.status_is(&id, TaskStatus::Blocked).await;
    id
}

/// The same, with the agent's process gone, so my answer needs a new start.
async fn asked_and_gone(h: &H) -> TaskId {
    let id = asked(h).await;
    h.driver.emit(0, gone());
    let session = h.task(&id).await.session.unwrap();
    h.until(|| async {
        let Reply::Sessions(all) = h.call(Command::SessionList { task: None }).await else {
            return false;
        };
        all.iter()
            .any(|s| s.id == session && s.state == SessionState::Interrupted)
    })
    .await;
    id
}

impl H {
    async fn note_waits(&self, id: &TaskId) -> Option<String> {
        let Reply::Task(d) = self.call(Command::TaskGet { id: id.clone() }).await else {
            panic!("no task");
        };
        d.note_waits
    }

    async fn send_note(&self, id: &TaskId) {
        self.call(Command::TaskReply {
            id: id.clone(),
            text: NOTE.into(),
        })
        .await;
    }

    async fn restart(self, store: &Arc<MemoryStore>) -> H {
        let driver = self.driver.clone();
        drop(self);
        tokio::time::sleep(Duration::from_millis(30)).await;
        H::with(store.clone(), driver, config())
    }
}

/// Or its request would hide what the agent asks later.
#[tokio::test]
async fn a_reply_to_a_permission_request_after_a_restart_is_recorded_as_a_denial() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    h.feature("Doors").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    h.driver.emit(0, started());
    h.driver.emit(0, bash("r1", "npm install"));
    h.status_is(&id, TaskStatus::Blocked).await;
    let h = h.restart(&store).await;
    h.send_note(&id).await;
    h.sessions(2).await;
    let p = h.driver.spec(1).prompt;
    assert!(
        p.contains(NOTE) && p.contains("npm install was denied"),
        "{p}"
    );
    let session = h.task(&id).await.session.unwrap();
    let all = h.call(Command::SessionTranscript {
        id: session,
        after: None,
    });
    let Reply::Transcript(all) = all.await else {
        panic!("no transcript")
    };
    let denied = |e: &AgentEventRecord| {
        matches!(&e.event, TranscriptEvent::PermissionReply { allow: false, note, .. }
            if note.as_deref() == Some(NOTE))
    };
    assert!(all.iter().any(denied));
}

#[tokio::test]
async fn a_note_waits_through_a_start_that_fails() {
    for error in ["the container did not start", crate::state::NO_FREE_CLONE] {
        let h = H::new();
        let id = asked_and_gone(&h).await;
        *h.ws.ensure_error.lock().unwrap() = Some(error.into());
        h.send_note(&id).await;
        h.until(|| async { h.ws.ensure_error.lock().unwrap().is_none() })
            .await;
        if error != crate::state::NO_FREE_CLONE {
            h.retry_after_crash(&id).await;
        }
        h.sessions(2).await;
        let p = h.driver.spec(1).prompt;
        assert!(p.contains(NOTE), "{error}: {p}");
    }
}

#[tokio::test]
async fn a_note_waits_when_claude_dies_before_it_has_it() {
    for ends in [vec![gone()], vec![no_such_session(), gone()]] {
        let h = H::new();
        let id = asked_and_gone(&h).await;
        h.send_note(&id).await;
        h.sessions(2).await;
        for e in ends {
            h.driver.emit(1, e);
        }
        h.retry_after_crash(&id).await;
        h.sessions(3).await;
        let p = h.driver.spec(2).prompt;
        assert!(p.contains(NOTE), "{p}");
        // It fails again and waits for me: Try again still has it.
        h.driver.emit(2, gone());
        h.status_is(&id, TaskStatus::Blocked).await;
        h.call(Command::TaskRetry {
            id: id.clone(),
            note: None,
            fresh: false,
        })
        .await;
        h.sessions(4).await;
        let p = h.driver.spec(3).prompt;
        assert!(p.contains(NOTE), "{p}");
        // Claude has it now, so the next start does not send it again.
        h.driver.emit(3, started());
        h.driver.emit(3, gone());
        h.retry_after_crash(&id).await;
        h.sessions(5).await;
        assert_eq!(h.driver.spec(4).prompt, "Continue where you stopped.");
    }
}

#[tokio::test]
async fn a_note_to_a_running_agent_that_dies_is_sent_again_only_if_it_was_not_read() {
    for read in [false, true] {
        let h = H::new();
        let id = asked(&h).await;
        h.send_note(&id).await;
        h.control_sent(
            0,
            |c| matches!(c, AgentControl::UserMessage(m) if m == NOTE),
        )
        .await;
        if read {
            h.driver
                .emit(0, AgentEvent::AssistantText("The blue one.".into()));
        }
        h.driver.emit(0, gone());
        h.retry_after_crash(&id).await;
        h.sessions(2).await;
        let p = h.driver.spec(1).prompt;
        assert_eq!(p.contains(NOTE), !read, "{p}");
    }
}

/// The API was overloaded, say: Claude read the note, and the turn failed after it.
#[tokio::test]
async fn a_turn_that_ends_with_an_error_has_read_the_note() {
    let h = H::new();
    let id = asked(&h).await;
    h.send_note(&id).await;
    h.control_sent(
        0,
        |c| matches!(c, AgentControl::UserMessage(m) if m == NOTE),
    )
    .await;
    let overloaded = AgentEvent::TurnEnded {
        is_error: true,
        last_text: "API Error: overloaded".into(),
    };
    h.driver.emit(0, overloaded);
    h.driver.emit(0, gone());
    h.retry_after_crash(&id).await;
    h.sessions(2).await;
    assert_eq!(h.driver.spec(1).prompt, "Continue where you stopped.");
}

#[tokio::test]
async fn a_note_sent_just_before_i_take_over_goes_once_after_the_hand_back() {
    // Handed back in the middle of the work, after its Claude asked something, and dropped.
    for (asks, drops) in [(false, false), (true, false), (false, true), (true, true)] {
        let h = H::new();
        let id = asked(&h).await;
        let session = h.task(&id).await.session.unwrap();
        h.send_note(&id).await;
        assert_eq!(h.note_waits(&id).await, None, "it is on its way");
        let Reply::Terminal { id: terminal } = h
            .call(Command::TerminalOpen {
                target: TerminalTarget::Session { id: session },
                size: PtySize { rows: 24, cols: 80 },
            })
            .await
        else {
            panic!("no terminal");
        };
        if asks {
            h.call(Command::TaskBlock {
                id: id.clone(),
                question: "Which side?".into(),
                questions: vec![],
            })
            .await;
        }
        assert_eq!(h.note_waits(&id).await.as_deref(), Some(NOTE), "{asks}");
        let drop_note = Command::TaskDropNote { id: id.clone() };
        if drops {
            h.call(drop_note.clone()).await;
            assert_eq!(h.note_waits(&id).await, None);
            h.engine.call(drop_note).await.unwrap_err();
        }
        h.call(Command::TerminalClose { id: terminal }).await;
        let pty = h.ptys.0.lock().unwrap().remove(0);
        drop(pty.output);
        pty.exited.send(None).unwrap();
        if asks && drops {
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(h.driver.count(), 1, "it still waits for my answer");
            continue;
        }
        h.sessions(2).await;
        let p = h.driver.spec(1).prompt;
        assert_eq!(p.matches(NOTE).count(), usize::from(!drops), "{asks}: {p}");
        h.driver.emit(1, started());
        h.driver.emit(1, gone());
        h.retry_after_crash(&id).await;
        h.sessions(3).await;
        assert_eq!(h.driver.spec(2).prompt, "Continue where you stopped.");
    }
}

#[tokio::test]
async fn a_note_survives_a_restart_at_each_step() {
    // Before the start, while the folder is made ready, and with the process up but silent.
    for step in ["queued", "folder", "process", "read"] {
        let store = Arc::new(MemoryStore::new());
        let h = H::with(store.clone(), LiveDriver::default(), config());
        let id = asked_and_gone(&h).await;
        if step == "queued" {
            h.call(Command::OrchestratorPause).await;
        }
        if step == "folder" {
            *h.ws.delay.lock().unwrap() = Duration::from_secs(60);
        }
        h.send_note(&id).await;
        let mut starts = 1;
        if matches!(step, "process" | "read") {
            h.sessions(2).await;
            starts = 2;
        }
        if step == "read" {
            h.driver.emit(1, started());
            h.driver.emit(1, AgentEvent::AssistantText("On it".into()));
            let saved = || async {
                let s = store.snapshot();
                s.sessions
                    .iter()
                    .any(|s| s.last_action.as_deref() == Some("On it"))
            };
            h.until(saved).await;
        }
        let h = h.restart(&store).await;
        if step == "queued" {
            h.call(Command::OrchestratorResume).await;
        }
        h.sessions(starts + 1).await;
        let p = h.driver.spec(starts).prompt;
        assert_eq!(p.contains(NOTE), step != "read", "{step}: {p}");
        assert_eq!(h.driver.task_of(starts), id);
    }
}

#[tokio::test]
async fn a_crash_says_why_the_task_waits() {
    let h = H::new();
    h.feature("Doors").await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    h.driver.emit(0, started());
    h.driver.emit(0, gone());
    h.status_is(&id, TaskStatus::Waiting).await;
    let why = "Agent 1 stopped unexpectedly, trying again in 15 s";
    let Reply::Task(d) = h.call(Command::TaskGet { id: id.clone() }).await else {
        panic!("no task");
    };
    assert_eq!(d.history.last().unwrap().why.as_deref(), Some(why));
    assert_eq!(d.view.retrying.as_deref(), Some(why));
    h.retry_after_crash(&id).await;
    h.sessions(2).await;
    let b = h.board().await;
    let mut all = b.rows.iter().flat_map(|r| &r.tasks);
    let t = all.find(|t| t.task.id == id).unwrap();
    assert_eq!(t.retrying, None);
}
