//! Ask Claude chats.

use super::*;

impl H {
    pub(super) async fn new_chat(&self) -> ChatId {
        match self.call(Command::ChatCreate).await {
            Reply::Chat(d) => d.chat.id,
            r => panic!("{r:?}"),
        }
    }

    pub(super) async fn chat(&self, id: &ChatId) -> ChatDetail {
        match self.call(Command::ChatGet { id: id.clone() }).await {
            Reply::Chat(d) => *d,
            r => panic!("{r:?}"),
        }
    }

    /// The chat deltas published until `stop` matches one.
    pub(super) async fn deltas_until(
        &self,
        stop: impl Fn(&ChatDeltaKind) -> bool,
    ) -> Vec<ChatDeltaKind> {
        let mut out = Vec::new();
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(3), self.events.recv_async())
                .await
                .expect("no chat delta")
                .unwrap();
            if let Event::ChatDelta { delta, .. } = ev {
                let done = stop(&delta);
                out.push(delta);
                if done {
                    return out;
                }
            }
        }
    }
}

pub(super) fn ask(chat: &ChatId, text: &str) -> Command {
    Command::ChatSend {
        chat: chat.clone(),
        text: text.into(),
        context: Some(ScreenContext::page_only(Page::Board)),
    }
}

pub(super) fn bash(request_id: &str, command: &str) -> AgentEvent {
    AgentEvent::PermissionRequest {
        request_id: request_id.into(),
        tool: "Bash".into(),
        input: serde_json::json!({ "command": command }),
    }
}

pub(super) fn is_done(d: &ChatDeltaKind) -> bool {
    matches!(d, ChatDeltaKind::Done { .. })
}

#[tokio::test]
async fn a_chat_streams_its_answer_and_resumes_after_a_restart() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    let chat = h.new_chat().await;
    assert_eq!(h.call(ask(&chat, "What is blocked?")).await, Reply::Ok);
    h.sessions(1).await;

    let spec = h.driver.spec(0);
    assert_eq!(spec.model, "opus");
    assert!(
        spec.prompt.starts_with("Screen context:") && spec.prompt.ends_with("What is blocked?")
    );
    assert!(spec.system_append.contains("pabrica://task/<id>"));
    assert!(spec.env.iter().any(|(k, _)| k == "PABRICA_CHAT_ID"));
    assert!(
        spec.env
            .contains(&("PABRICA_SOCKET".into(), "test-socket".into()))
    );
    assert_eq!(spec.resume, None);

    h.driver.emit(
        0,
        AgentEvent::Started {
            claude_session_id: "claude-chat".into(),
        },
    );
    h.driver.emit(
        0,
        AgentEvent::ToolUse {
            name: "Bash".into(),
            summary: r#"Bash: pabrica api board.get '{"filter":{"blocked":true}}'"#.into(),
        },
    );
    // A read runs without asking.
    h.driver.emit(
        0,
        bash(
            "r1",
            r#"pabrica api board.get '{"filter":{"blocked":true}}'"#,
        ),
    );
    h.driver.emit(0, bash("r2", "pabrica api docs"));
    h.driver
        .emit(0, AgentEvent::AssistantText("Nothing is blocked.".into()));
    h.driver.emit(
        0,
        AgentEvent::TurnEnded {
            is_error: false,
            last_text: "Nothing is blocked.".into(),
        },
    );
    let deltas = h.deltas_until(is_done).await;
    assert!(
        deltas.iter().any(
            |d| matches!(d, ChatDeltaKind::Text { text, .. } if text == "Nothing is blocked.")
        )
    );
    let controls = h.driver.controls(0);
    for id in ["r1", "r2"] {
        assert!(controls.contains(&AgentControl::PermissionReply {
            request_id: id.into(),
            allow: true,
            note: None
        }));
    }

    let d = h.chat(&chat).await;
    assert_eq!(d.chat.title, "What is blocked?");
    assert_eq!(d.messages.len(), 2);
    assert_eq!(d.messages[1].text_md, "Nothing is blocked.");
    assert_eq!(d.messages[1].tool_calls[0].method, "board.get");
    assert_eq!(d.messages[1].tool_calls[0].state, ToolCallState::Done);
    // A chat takes no agent slot.
    match h.call(Command::OrchestratorStatus).await {
        Reply::Orchestrator(o) => assert_eq!(o.running_sessions, 0),
        r => panic!("{r:?}"),
    }
    drop(h);

    let h = H::with(store, LiveDriver::default(), config());
    match h.call(Command::ChatList).await {
        Reply::Chats(c) => assert_eq!(c.len(), 1),
        r => panic!("{r:?}"),
    }
    assert_eq!(h.chat(&chat).await.messages.len(), 2);
    h.call(ask(&chat, "And now?")).await;
    h.sessions(1).await;
    assert_eq!(h.driver.spec(0).resume.as_deref(), Some("claude-chat"));
}

#[tokio::test]
async fn chat_changes_wait_for_allow_unless_the_chat_allows_them() {
    let h = H::new();
    let chat = h.new_chat().await;
    h.call(ask(&chat, "Add a row")).await;
    h.sessions(1).await;
    h.driver
        .emit(0, bash("w1", r#"pabrica api row.create '{"title":"x"}'"#));
    let deltas = h
        .deltas_until(|d| {
            matches!(d, ChatDeltaKind::ToolCall(c) if c.state == ToolCallState::AwaitingConfirm)
        })
        .await;
    let Some(ChatDeltaKind::ToolCall(card)) = deltas.last() else {
        panic!()
    };
    assert_eq!(card.method, "row.create");
    assert!(h.driver.controls(0).is_empty());

    h.call(Command::ChatConfirm {
        chat: chat.clone(),
        call_id: card.call_id.clone(),
        allow: false,
    })
    .await;
    h.until(|| async {
        h.chat(&chat).await.messages[1].tool_calls[0].state == ToolCallState::Denied
    })
    .await;
    assert!(matches!(
        &h.driver.controls(0)[..],
        [AgentControl::PermissionReply { request_id, allow: false, .. }] if request_id == "w1"
    ));

    // With changes allowed, writes go through; a merge is mine alone, so it is refused outright.
    h.call(Command::ChatSetAllowWrites {
        chat: chat.clone(),
        allow: true,
    })
    .await;
    h.driver
        .emit(0, bash("w2", r#"pabrica api row.create '{"title":"y"}'"#));
    h.driver.emit(
        0,
        bash("m1", r#"pabrica api pr.merge '{"pr":{"repo":"o/app"}}'"#),
    );
    let mut controls = Vec::new();
    h.until(|| {
        controls.extend(h.driver.controls(0));
        let n = controls.len();
        async move { n == 2 }
    })
    .await;
    assert!(matches!(
        &controls[0],
        AgentControl::PermissionReply { request_id, allow: true, .. } if request_id == "w2"
    ));
    assert!(matches!(
        &controls[1],
        AgentControl::PermissionReply { request_id, allow: false, .. } if request_id == "m1"
    ));
}

#[tokio::test]
async fn a_chat_error_is_reported_and_the_chat_can_be_deleted() {
    let h = H::new();
    let chat = h.new_chat().await;
    h.call(ask(&chat, "hi")).await;
    h.sessions(1).await;
    h.driver.emit(
        0,
        AgentEvent::TurnEnded {
            is_error: true,
            last_text: "API error".into(),
        },
    );
    let deltas = h.deltas_until(is_done).await;
    assert!(
        deltas
            .iter()
            .any(|d| matches!(d, ChatDeltaKind::Error { message } if message == "API error"))
    );
    assert_eq!(
        h.call(Command::ChatDelete { id: chat.clone() }).await,
        Reply::Ok
    );
    match h.call(Command::ChatList).await {
        Reply::Chats(c) => assert!(c.is_empty()),
        r => panic!("{r:?}"),
    }
}
