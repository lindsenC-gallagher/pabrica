//! `workitem.change`: a chat shows me its whole plan first, and only that plan runs.

use super::*;
use crate::tfs_routes::USE_PLAN;
use pabrica_integrations::WorkItemFields;

fn wi(id: u64) -> WorkItemRef {
    WorkItemRef {
        provider: "github:github.com".into(),
        project: "Doors".into(),
        id,
    }
}

fn set(h: &H, id: u64, rev: u32, state: &str) {
    let fields = [
        ("System.Title".to_owned(), format!("Door {id}")),
        ("System.State".to_owned(), state.to_owned()),
    ];
    let has = WorkItemFields {
        rev,
        fields: fields.into(),
    };
    h.provider.wi_fields.lock().unwrap().insert(id, has);
}

fn change(id: u64, state: &str, comment: Option<&str>) -> WorkItemChange {
    WorkItemChange {
        wi: wi(id),
        fields: [("System.State".to_owned(), state.to_owned())].into(),
        comment: comment.map(str::to_owned),
    }
}

fn typed(items: &[WorkItemChange]) -> String {
    let params = serde_json::json!({ "items": items });
    format!("pabrica api workitem.change - <<'EOF'\n{params}\nEOF")
}

async fn plan(h: &H) -> (String, String) {
    let next = async {
        loop {
            if let Ok(Event::ConfirmRequest { id, title, .. }) = h.events.recv_async().await {
                return (id, title);
            }
        }
    };
    let got = tokio::time::timeout(Duration::from_secs(3), next).await;
    got.expect("a plan")
}

async fn answer(h: &H, id: String, allow: bool) {
    h.call(Command::AppConfirm {
        id,
        allow,
        for_connection: false,
    })
    .await;
}

/// The reply to permission request `id`: whether it may run, and why not.
async fn replied(h: &H, id: &str) -> (bool, Option<String>) {
    for _ in 0..150 {
        for c in h.driver.controls(0) {
            if let AgentControl::PermissionReply {
                request_id,
                allow,
                note,
            } = c
                && request_id == id
            {
                return (allow, note);
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no answer to {id}")
}

/// A chat with changes allowed and a turn running, and its own API client.
async fn chatting(h: &H) -> (ChatId, EngineHandle) {
    let chat = h.new_chat().await;
    h.call(Command::ChatSetAllowWrites {
        chat: chat.clone(),
        allow: true,
    })
    .await;
    h.call(ask(&chat, "Close them")).await;
    h.sessions(1).await;
    let token = h.driver.env_of(0, "PABRICA_SESSION_TOKEN");
    (chat, h.engine.for_socket().with_token(Some(token)))
}

fn writes(h: &H) -> Vec<(u64, WorkItemDraft)> {
    let all = h.provider.wi_writes.lock().unwrap().clone();
    all.into_iter().map(|(w, d)| (w.id, d)).collect()
}

#[tokio::test]
async fn a_chat_shows_one_plan_for_all_and_my_yes_runs_exactly_that() {
    let h = H::new();
    set(&h, 1, 3, "New");
    set(&h, 2, 5, "Active");
    let (_, client) = chatting(&h).await;
    let long = "It's done.\n\nSee \"the log\" for $HOME.";
    let items = vec![change(1, "Active", Some(long)), change(2, "Closed", None)];
    h.driver.emit(0, bash("w1", &typed(&items)));
    let (id, text) = plan(&h).await;
    for part in [
        "Ask Claude wants to change 2 work items\n",
        "1 \"Door 1\"\nSystem.State: \"New\" -> \"Active\"",
        "New comment:\n> It's done.\n> \n> See \"the log\" for $HOME.\n> \n> *🤖 Generated with",
        "2 \"Door 2\"\nSystem.State: \"Active\" -> \"Closed\"",
    ] {
        assert!(text.contains(part), "{part} in {text}");
    }
    assert!(writes(&h).is_empty());
    answer(&h, id, true).await;
    assert_eq!(replied(&h, "w1").await, (true, None));
    assert!(writes(&h).is_empty(), "the command itself writes");

    client
        .call(Command::WorkItemChange {
            items: items.clone(),
        })
        .await
        .unwrap();
    let sent = writes(&h);
    assert_eq!(sent.iter().map(|w| w.0).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(sent[0].1.fields["System.State"], "Active");
    let comment = sent[0].1.comment.as_deref().unwrap();
    assert!(comment.contains("Generated with Claude Code"), "{comment}");
    assert_eq!(sent[1].1.comment, None);

    // The yes was for one call.
    let again = client.clone();
    let call = tokio::spawn(async move { again.call(Command::WorkItemChange { items }).await });
    let (id, _) = plan(&h).await;
    answer(&h, id, false).await;
    assert!(call.await.unwrap().is_err());
    assert_eq!(writes(&h).len(), 2);
}

#[tokio::test]
async fn a_field_in_another_case_shows_its_old_value() {
    let h = H::new();
    set(&h, 1, 3, "New");
    let (_, _client) = chatting(&h).await;
    let mut c = change(1, "Active", None);
    c.fields = [("system.state".to_owned(), "Active".to_owned())].into();
    h.driver.emit(0, bash("w1", &typed(&[c])));
    let (_, text) = plan(&h).await;
    assert!(
        text.contains("system.state: \"New\" -> \"Active\""),
        "{text}"
    );
}

#[tokio::test]
async fn a_plan_that_no_longer_fits_or_has_more_in_it_asks_again() {
    let h = H::new();
    set(&h, 1, 3, "New");
    set(&h, 2, 1, "New");
    let (_, client) = chatting(&h).await;
    let one = vec![change(1, "Active", None)];
    let send = |items: Vec<WorkItemChange>| {
        let client = client.clone();
        tokio::spawn(async move { client.call(Command::WorkItemChange { items }).await })
    };
    h.driver.emit(0, bash("w1", &typed(&one)));
    let (id, _) = plan(&h).await;
    answer(&h, id, true).await;
    replied(&h, "w1").await;

    // More than I said yes to.
    let call = send(vec![change(1, "Active", None), change(2, "Closed", None)]);
    let (id, text) = plan(&h).await;
    assert!(text.contains("Door 2"), "{text}");
    answer(&h, id, false).await;
    assert!(call.await.unwrap().is_err());

    // Somebody changed it since.
    set(&h, 1, 4, "Resolved");
    let call = send(one.clone());
    let (id, text) = plan(&h).await;
    assert!(text.contains("changed after you said yes"), "{text}");
    assert!(text.contains("\"Resolved\" -> \"Active\""), "{text}");
    assert!(writes(&h).is_empty());
    answer(&h, id, true).await;
    call.await.unwrap().unwrap();
    assert_eq!(writes(&h).len(), 1);
}

#[tokio::test]
async fn a_plan_i_deny_or_whose_chat_stops_changes_nothing() {
    let h = H::new();
    set(&h, 1, 3, "New");
    let (chat, _) = chatting(&h).await;
    h.driver
        .emit(0, bash("w1", &typed(&[change(1, "Active", None)])));
    let (id, _) = plan(&h).await;
    answer(&h, id, false).await;
    let (allow, note) = replied(&h, "w1").await;
    assert!(!allow && note.unwrap().contains("denied"));
    let calls = |d: ChatDetail| d.messages.into_iter().flat_map(|m| m.tool_calls);
    assert!(calls(h.chat(&chat).await).all(|c| c.state == ToolCallState::Denied));

    h.driver
        .emit(0, bash("w2", &typed(&[change(1, "Closed", None)])));
    let (id, _) = plan(&h).await;
    h.call(Command::ChatStop { chat }).await;
    let ended = async {
        loop {
            if let Ok(Event::ConfirmEnded { id, .. }) = h.events.recv_async().await {
                return id;
            }
        }
    };
    let ended = tokio::time::timeout(Duration::from_secs(3), ended).await;
    assert_eq!(ended.unwrap(), id);
    let late = Command::AppConfirm {
        id,
        allow: true,
        for_connection: false,
    };
    assert!(h.engine.call(late).await.is_err());
    assert!(writes(&h).is_empty());
}

#[tokio::test]
async fn a_plan_that_cannot_be_made_is_refused_with_the_reason() {
    let h = H::new();
    set(&h, 1, 3, "New");
    chatting(&h).await;
    for (id, items, why) in [
        ("a", vec![], "give 1 to 20"),
        (
            "b",
            vec![change(9, "Active", None)],
            "could not read work item 9",
        ),
        ("c", vec![change(1, "New", None)], "nothing to change"),
    ] {
        h.driver.emit(0, bash(id, &typed(&items)));
        let (allow, note) = replied(&h, id).await;
        assert!(!allow && note.as_ref().unwrap().contains(why), "{note:?}");
    }
}

#[tokio::test]
async fn a_write_that_fails_stops_the_rest_and_says_what_was_done() {
    let h = H::new();
    for id in 1..=3 {
        set(&h, id, 1, "New");
    }
    let client = h.engine.for_socket().with_connection(7);
    let items = vec![
        change(1, "Active", None),
        change(2, "Broken", None),
        change(3, "Active", None),
    ];
    let call = tokio::spawn(async move { client.call(Command::WorkItemChange { items }).await });
    let (id, text) = plan(&h).await;
    assert!(
        text.starts_with("An API client wants to change 3"),
        "{text}"
    );
    answer(&h, id, true).await;
    let e = call.await.unwrap().unwrap_err().message;
    assert!(e.contains("Work item 2 failed"), "{e}");
    assert!(e.contains("Changed before it: 1. Not tried: 3."), "{e}");
    assert_eq!(writes(&h).len(), 1);
}

#[tokio::test]
async fn every_other_way_to_write_to_tfs_is_refused_in_a_chat() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let fill = h.fill_tfs().await;
    let (_, client) = chatting(&h).await;
    let triage = Command::TaskTriage {
        id: fill.clone(),
        fix: true,
        note: None,
    };
    let fix = Command::WorkItemFix {
        key: "k".into(),
        size: None,
    };
    for c in [triage, fix] {
        let e = client.call(c).await.unwrap_err();
        assert_eq!(e.message, USE_PLAN);
    }
    let fill = serde_json::json!({ "id": fill, "fix": true });
    for (n, command) in [
        "pabrica api workitem.fix '{\"key\":\"k\"}'".to_owned(),
        format!("pabrica api task.triage '{fill}'"),
        "curl -X PATCH https://dev.azure.com/o/_apis/wit/workitems/1".to_owned(),
    ]
    .iter()
    .enumerate()
    {
        let id = format!("r{n}");
        h.driver.emit(0, bash(&id, command));
        assert_eq!(replied(&h, &id).await, (false, Some(USE_PLAN.to_owned())));
    }
    for (id, tool, allow) in [
        ("m1", "mcp__azure-devops-onprem__wit_get_work_item", true),
        (
            "m2",
            "mcp__azure-devops-onprem__wit_update_work_item",
            false,
        ),
    ] {
        h.driver.emit(
            0,
            AgentEvent::PermissionRequest {
                request_id: id.into(),
                tool: tool.into(),
                input: serde_json::json!({ "id": 1 }),
            },
        );
        assert_eq!(replied(&h, id).await.0, allow, "{tool}");
    }
    let asks = h.driver.spec(0).ask_first;
    assert!(asks.contains(&"Bash".to_owned()) && asks.contains(&"mcp__*devops*".to_owned()));
}
