//! The action log: who did what, with secrets left out (later.md "Record every action").

use super::*;

impl H {
    async fn actions(&self, filter: serde_json::Value) -> Vec<ActionRecord> {
        let f = serde_json::from_value(filter).unwrap();
        match self.call(Command::ActionsList(f)).await {
            Reply::Actions(a) => a,
            r => panic!("{r:?}"),
        }
    }

    /// Waits for an action named `name`, since a late answer is logged a moment after it.
    async fn logged(&self, name: &str) -> ActionRecord {
        let filter = serde_json::json!({ "name": name });
        self.until(|| async { !self.actions(filter.clone()).await.is_empty() })
            .await;
        self.actions(filter).await.remove(0)
    }
}

#[tokio::test]
async fn commands_are_logged_with_who_sent_them() {
    let h = H::new();
    let row = h.feature("Log me").await;
    h.sessions(1).await;
    let own = h.driver.task_of(0);
    let session = h.task(&own).await.session.unwrap();
    let agent = h
        .engine
        .for_socket()
        .as_session(Some(session.clone()))
        .with_token(Some(h.driver.env_of(0, "PABRICA_SESSION_TOKEN")));
    agent
        .call(Command::TaskGet { id: own.clone() })
        .await
        .unwrap();
    h.engine
        .for_socket()
        .call(Command::RowGet { id: row.clone() })
        .await
        .unwrap();
    h.driver.emit(
        0,
        AgentEvent::ToolUse {
            name: "Bash".into(),
            summary: "Bash: ls".into(),
        },
    );

    let created = h.logged("row.create").await;
    assert_eq!(created.actor, Actor::Me);
    assert_eq!(created.kind, ActionKind::Command);
    assert_eq!(created.error, None);
    let read = h.logged("task.get").await;
    assert_eq!(read.target.as_deref(), Some(own.0.as_str()));
    let Actor::Agent { session: by, .. } = read.actor else {
        panic!("{:?}", read.actor)
    };
    assert_eq!(by, session);
    assert!(matches!(h.logged("row.get").await.actor, Actor::Api { .. }));
    let tool = h.logged("Bash").await;
    assert_eq!(tool.kind, ActionKind::AgentToolCall);
    assert_eq!(tool.target.as_deref(), Some(own.0.as_str()));
    h.board().await;
    // Everything is kept now (2026-12-20), the window's own reads and reading the log included.
    assert!(
        !h.actions(serde_json::json!({"name": "board.get"}))
            .await
            .is_empty()
    );
    let system = h.actions(serde_json::json!({"actor": "system"})).await;
    assert!(system.iter().any(|a| a.name == "app.start"));
    assert!(
        system
            .iter()
            .any(|a| a.name == "row.saved" && a.kind == ActionKind::StateChange)
    );
    assert!(system.iter().any(|a| a.name == "event.changed"));
    let agents = h.actions(serde_json::json!({"actor": "agent"})).await;
    assert!(
        agents
            .iter()
            .all(|a| matches!(a.actor, Actor::Agent { .. }))
    );
}

#[tokio::test]
async fn secrets_and_config_values_never_reach_the_log() {
    let h = H::new();
    h.call(Command::SecretSet {
        key: SecretKey("github.token".into()),
        value: "ghp_very_secret".into(),
    })
    .await;
    h.engine
        .call(Command::ConfigPatch {
            patch: serde_json::json!({"app": {"default_page": "todo"}}),
        })
        .await
        .ok();
    let all = h
        .actions(serde_json::json!({"kind": "config_change"}))
        .await;
    let text = serde_json::to_string(&all).unwrap();
    assert!(!text.contains("ghp_very_secret"), "{text}");
    let set = h.logged("secret.set").await;
    assert_eq!(set.target.as_deref(), Some("github.token"));
    let patch = h.logged("config.patch").await;
    assert_eq!(
        patch.payload,
        serde_json::json!({"keys": ["app.default_page"]})
    );
}

#[tokio::test]
async fn a_failed_command_still_answers_and_its_error_is_logged() {
    let h = H::new();
    let err = h
        .engine
        .call(Command::TaskReopen {
            id: TaskId("T-missing".into()),
            note: None,
        })
        .await
        .unwrap_err();
    let logged = h.logged("task.reopen").await;
    assert_eq!(logged.error.as_deref(), Some(err.message.as_str()));
    assert_eq!(logged.target.as_deref(), Some("T-missing"));
}

#[tokio::test]
async fn an_answer_given_later_is_logged_when_it_comes() {
    let h = H::new();
    let socket = h.engine.for_socket();
    let pending = tokio::spawn(async move {
        socket
            .call(Command::ConfigPatch {
                patch: serde_json::json!({"app": {"default_page": "todo"}}),
            })
            .await
    });
    let confirm = loop {
        if let Ok(Event::ConfirmRequest { id, .. }) = h.events.recv_async().await {
            break id;
        }
    };
    assert!(
        h.actions(serde_json::json!({"name": "config.patch"}))
            .await
            .is_empty()
    );
    h.call(Command::AppConfirm {
        id: confirm,
        allow: false,
        for_connection: false,
    })
    .await;
    let answer = pending.await.unwrap();
    let logged = h.logged("config.patch").await;
    assert!(matches!(logged.actor, Actor::Api { .. }));
    assert_eq!(logged.error, answer.err().map(|e| e.message));
    assert!(logged.error.is_some());
}

#[tokio::test]
async fn the_window_logs_its_own_shortcuts() {
    let h = H::new();
    h.call(Command::ActionsRecord {
        kind: ActionKind::UiAction,
        name: "pabrica::ShowTodo".into(),
        target: None,
        payload: serde_json::json!({"token": "abc"}),
    })
    .await;
    let a = h.logged("pabrica::ShowTodo").await;
    assert_eq!((a.actor, a.kind), (Actor::Me, ActionKind::UiAction));
    assert_eq!(a.payload, serde_json::json!({"token": "(hidden)"}));
}

#[tokio::test]
async fn a_batch_from_the_window_is_logged_line_by_line() {
    let h = H::new();
    let item = |name: &str| ActionLogItem {
        at: None,
        kind: ActionKind::UiEvent,
        name: name.into(),
        target: Some("board".into()),
        error: None,
        payload: serde_json::json!({"keys": 12}),
    };
    h.call(Command::ActionsRecordMany {
        items: vec![item("typing"), item("scroll")],
    })
    .await;
    assert_eq!(h.logged("typing").await.actor, Actor::Me);
    assert_eq!(h.logged("scroll").await.kind, ActionKind::UiEvent);
    assert!(
        h.actions(serde_json::json!({"name": "actions.record_many"}))
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn keystore_reads_and_the_scheduler_are_logged_without_values() {
    let h = H::new();
    h.call(Command::SecretSet {
        key: SecretKey("github.token".into()),
        value: "ghp_very_secret_value".into(),
    })
    .await;
    h.call(Command::SecretStatus {
        keys: vec![SecretKey("github.token".into())],
    })
    .await;
    let write = h.logged("secret.write").await;
    assert_eq!(
        (write.actor, write.kind, write.target.as_deref()),
        (Actor::System, ActionKind::Secret, Some("github.token"))
    );
    h.feature("Pick me").await;
    h.sessions(1).await;
    let pick = h.logged("scheduler.pick").await;
    assert_eq!(pick.kind, ActionKind::StateChange);
    h.logged("agent.launched").await;
    let all = h.actions(serde_json::json!({"limit": 0})).await;
    let text = serde_json::to_string(&all).unwrap();
    assert!(!text.contains("ghp_very_secret_value"));
}

#[tokio::test]
async fn a_call_with_a_bad_token_is_not_logged() {
    let h = H::new();
    let bad = h.engine.for_socket().with_token(Some("bogus".into()));
    let todo = |title: &str| {
        Command::TodoCreate(serde_json::from_value(serde_json::json!({ "title": title })).unwrap())
    };
    let err = bad.call(todo("by a stranger")).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    let stamp = ActionKind::Connection;
    let refused = bad
        .call(Command::ActionsRecord {
            kind: stamp,
            name: "api.connect".into(),
            target: None,
            payload: serde_json::Value::Null,
        })
        .await;
    assert!(refused.is_err());
    h.engine.for_socket().call(todo("by me")).await.unwrap();
    let mine = h.logged("todo.create").await;
    assert!(matches!(mine.actor, Actor::Api { .. }));
    let all = h.actions(serde_json::json!({})).await;
    assert_eq!(
        all.iter().filter(|a| a.name == "todo.create").count(),
        1,
        "{all:?}"
    );
    assert!(all.iter().all(|a| a.name != "api.connect"), "{all:?}");
}

#[tokio::test]
async fn no_address_in_the_log_shows_its_query_or_password() {
    let full = "https://me:pw@a.example/cb/x?code=s3cret#t=s3cret";
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), Config::default());
    // Written by an older version.
    let old = ActionRecord {
        id: 0,
        at: chrono::Utc::now(),
        actor: Actor::Me,
        kind: ActionKind::UiEvent,
        name: "web.navigate".into(),
        target: Some(full.into()),
        error: None,
        payload: serde_json::json!({ "from": [full], "n": 1 }),
    };
    store.apply(vec![Change::Action(old)]).await.unwrap();
    let item = |name: &str, target: Option<&str>, payload| ActionLogItem {
        at: None,
        kind: ActionKind::UiEvent,
        name: name.into(),
        target: target.map(str::to_owned),
        error: None,
        payload,
    };
    h.call(Command::ActionsRecordMany {
        items: vec![
            item("prs.open", Some(full), serde_json::Value::Null),
            // Typed without a scheme.
            item(
                "web.bad_address",
                None,
                serde_json::json!({ "error": "a.example/cb?code=s3cret" }),
            ),
            item(
                "image.get",
                None,
                serde_json::json!({ "error": format!("403 for {full} (signed)") }),
            ),
        ],
    })
    .await;
    let _ = h
        .engine
        .call(Command::WebTitle {
            url: format!("{full}&title"),
        })
        .await;
    h.logged("web.title").await;
    let told = h.actions(serde_json::json!({})).await;
    let nav = told.iter().find(|a| a.name == "web.navigate").unwrap();
    assert_eq!(nav.target.as_deref(), Some("https://a.example/cb/x"));
    assert_eq!(nav.payload["from"][0], "https://a.example/cb/x");
    let told = serde_json::to_string(&told).unwrap();
    assert!(
        !told.contains("s3cret") && !told.contains("me:pw"),
        "{told}"
    );
    // New lines are stored without it, and the old one is not touched.
    let kept = store.actions(&ActionFilter::default()).await.unwrap();
    let full: Vec<_> = (kept.iter())
        .filter(|a| serde_json::to_string(a).unwrap().contains("s3cret"))
        .map(|a| a.name.as_str())
        .collect();
    assert_eq!(full, ["web.navigate"]);
}
