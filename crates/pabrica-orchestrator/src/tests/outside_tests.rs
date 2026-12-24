//! Rule D: a call from outside with no token asks, unless it is on the short list of harmless ones.

use super::super::review3::{confirm, next_confirm, patch};
use super::*;

/// Writes that run with no question. A method that is not here must ask, so a new one does.
const HARMLESS: &[&str] = &[
    "todo.create",
    "todo.update",
    "todo.done",
    "todo.delete",
    "reminder.set",
    "reminder.snooze",
    "reminder.delete",
    "history.record",
    "pr.refresh",
    "pr.refresh_all",
    "actions.record",
    "actions.record_many",
    "devops.show_pod",
    "logs.set_view",
    "notification.read",
    "notification.dismiss",
    "notification.snooze",
    "notify",
    "app.focus",
    "app.navigate",
    "app.action",
    "app.board_filter_set",
    "orchestrator.pause",
    "chat.stop",
];

fn cards(h: &H) -> Vec<(String, String)> {
    let all = std::iter::from_fn(|| h.events.try_recv().ok());
    all.filter_map(|e| match e {
        Event::ConfirmRequest { id, title, .. } => Some((id, title)),
        _ => None,
    })
    .collect()
}

/// Sends `c` from outside. Its one card, and the call that waits for my answer.
async fn asked(h: &H, c: Command) -> (String, String, tokio::task::JoinHandle<Answer>) {
    let method = c.method();
    cards(h);
    let sock = h.engine.for_socket().with_connection(7);
    let call = tokio::spawn(async move { sock.call(c).await });
    let mut got = vec![];
    for _ in 0..100 {
        got.extend(cards(h));
        if !got.is_empty() || call.is_finished() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(got.len(), 1, "{method} asks once");
    let (id, title) = got.remove(0);
    (id, title, call)
}

type Answer = Result<Reply, EngineError>;

#[test]
fn only_the_listed_calls_run_without_a_question() {
    for c in pabrica_core::fixtures::examples() {
        let method = c.method();
        let free = crate::engine::outside::harmless(&c);
        let stop = matches!(&c, Command::RowUpdate { patch, .. } if patch.hold == Some(true));
        let listed = !c.writes() || stop || HARMLESS.contains(&method);
        assert_eq!(free, listed, "{method}");
    }
    for name in ["todo::Promote", "rest::NextEnv"] {
        let c = Command::AppAction { name: name.into() };
        assert!(!crate::engine::outside::harmless(&c), "{name}");
    }
}

#[tokio::test]
async fn an_outside_call_that_can_start_work_asks_once_and_says_what_follows() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("Door log").await;
    let all = h.tasks().await;
    let develop = all.iter().find(|t| t.kind == TaskKind::Develop).unwrap();
    let id = develop.id.clone();
    let on = |patch| Command::RowUpdate {
        id: row.clone(),
        patch,
    };
    let mut merged = NewRow::new(RowKind::Feature, "Late");
    merged.start = StartAt::Step(TaskKind::Merge);
    let chat = h.new_chat().await;
    let cases = [
        (Command::RowCreate(merged), "count as done"),
        (
            Command::RowCreate(NewRow::new(RowKind::Feature, "New")),
            "raise a draft PR",
        ),
        (
            on(RowPatch {
                yolo: Some(true),
                ..Default::default()
            }),
            "decide without you",
        ),
        (
            on(RowPatch {
                hold: Some(false),
                ..Default::default()
            }),
            "comes off hold",
        ),
        (
            on(RowPatch {
                body_md: Some("Do this too".into()),
                ..Default::default()
            }),
            "Do this too",
        ),
        // Its folder has the title in its name.
        (
            on(RowPatch {
                title: Some("Other".into()),
                ..Default::default()
            }),
            "Other",
        ),
        (close(&id), "steps that wait for it start"),
        (complete(&id, "Done."), "push the branch"),
        (
            Command::TaskMove {
                id: id.clone(),
                to: TaskStatus::InProgress,
            },
            "In progress",
        ),
        (
            Command::TaskReply {
                id: id.clone(),
                text: "Go on".into(),
            },
            "Go on",
        ),
        (
            Command::TaskRetry {
                id: id.clone(),
                note: None,
                fresh: false,
            },
            "starts again",
        ),
        (Command::OrchestratorResume, "start on every row"),
        (ask(&chat, "Close every row"), "Close every row"),
        (Command::RowClose { id: row.clone() }, "agents stop"),
        (Command::CacheClear, "cache.clear"),
    ];
    for (c, says) in cases {
        let method = c.method();
        let (card, title, call) = asked(&h, c).await;
        assert!(title.contains(says), "{method}: {title}");
        assert!(!title.contains("\n\n"), "{method}: {title:?}");
        h.call(confirm(card, false, false)).await;
        let e = call.await.unwrap().unwrap_err();
        assert_eq!(e.code, ErrorCode::Denied, "{method}");
        assert!(e.message.contains("user denied"), "{e:?}");
    }
    assert!(h.tasks().await.iter().all(|t| t.is_open()));

    let plan = all.iter().find(|t| t.kind == TaskKind::Plan).unwrap();
    let approve = Command::PlanApprove {
        id: plan.id.clone(),
        note: None,
    };
    let (card, title, call) = asked(&h, approve).await;
    let says = "An agent then builds, pushes and raises a draft PR.";
    assert!(title.contains("approve the plan"), "{title}");
    assert!(title.ends_with(says), "{title}");
    h.call(confirm(card, false, false)).await;
    assert!(call.await.unwrap().is_err());

    // My yes is the only answer it needs.
    let (card, _, call) = asked(&h, close(&id)).await;
    h.call(confirm(card, true, false)).await;
    assert!(call.await.unwrap().is_ok());
    assert_eq!(cards(&h), []);
    assert!(!h.task(&id).await.is_open());
}

#[tokio::test]
async fn an_outside_call_that_is_harmless_runs_at_once() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("Door log").await;
    let task = h.tasks().await[0].id.clone();
    let sock = h.engine.for_socket();
    let calls = [
        Command::BoardGet {
            filter: Default::default(),
        },
        Command::TaskUpdate {
            id: task,
            patch: TaskPatch {
                title: Some("Read it".into()),
                ..Default::default()
            },
        },
        Command::Notify {
            title: "Built".into(),
            body: String::new(),
            target: None,
        },
        Command::PrRefreshAll,
        Command::AppNavigate {
            route: Route::Entity(EntityRef::Row(row)),
        },
    ];
    for c in calls {
        let method = c.method();
        let r = tokio::time::timeout(Duration::from_secs(3), sock.call(c)).await;
        r.unwrap_or_else(|_| panic!("{method} waits")).unwrap();
    }
    assert_eq!(cards(&h), []);
}

#[tokio::test]
async fn stopping_work_never_waits_for_me() {
    let h = H::new();
    let row = h.feature("Busy").await;
    h.sessions(1).await;
    let hold = |hold| Command::RowUpdate {
        id: row.clone(),
        patch: RowPatch {
            hold: Some(hold),
            ..Default::default()
        },
    };
    let sock = h.engine.for_socket();
    for c in [hold(true), Command::OrchestratorPause] {
        let method = c.method();
        let r = tokio::time::timeout(Duration::from_secs(3), sock.call(c)).await;
        r.unwrap_or_else(|_| panic!("{method} waits")).unwrap();
    }
    assert_eq!(cards(&h), []);

    // To start it again asks, in a chat that may change things too.
    let chat = h.new_chat().await;
    h.call(Command::ChatSetAllowWrites {
        chat: chat.clone(),
        allow: true,
    })
    .await;
    h.call(ask(&chat, "Go on")).await;
    h.sessions(2).await;
    let token = h.driver.env_of(1, "PABRICA_SESSION_TOKEN");
    let from_chat = h.engine.for_socket().with_token(Some(token));
    for c in [hold(false), Command::OrchestratorResume] {
        let (method, params) = (c.method(), serde_json::to_value(&c).unwrap());
        let e = from_chat.call(c).await.unwrap_err();
        assert!(e.message.contains("needs the user's OK"), "{method}: {e:?}");
        let run = match params.get("params") {
            Some(p) => format!("pabrica api {method} '{p}'"),
            None => format!("pabrica api {method}"),
        };
        h.driver.emit(1, bash(method, &run));
        h.deltas_until(|d| {
            matches!(d, ChatDeltaKind::ToolCall(c)
                if c.method == method && c.state == ToolCallState::AwaitingConfirm)
        })
        .await;
    }
    from_chat.call(hold(true)).await.unwrap();
}

#[tokio::test]
async fn the_card_names_the_push_also_while_an_agent_works() {
    let h = H::new();
    let mut n = NewRow::new(RowKind::Feature, "Busy");
    n.repo = Some("app".into());
    n.start = StartAt::Step(TaskKind::Develop);
    h.call(Command::RowCreate(n)).await;
    h.sessions(1).await;
    let id = h.driver.task_of(0);
    let (_, title, _call) = asked(&h, complete(&id, "Done.")).await;
    assert!(title.contains("push the branch"), "{title}");
    assert!(title.contains("An agent is working on"), "{title}");
}

#[tokio::test]
async fn a_snoozed_step_is_not_blamed_on_another_call() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let mut n = NewRow::new(RowKind::Feature, "Snoozed");
    n.repo = Some("app".into());
    n.start = StartAt::Step(TaskKind::RaiseDraftPr);
    *h.ws.push_hangs.lock().unwrap() = true;
    h.call(Command::RowCreate(n)).await;
    let all = h.tasks().await;
    let raise = all.iter().find(|t| t.kind == TaskKind::RaiseDraftPr);
    h.call(Command::TaskSnooze {
        id: raise.unwrap().id.clone(),
        until: h.clock.now() + chrono::Duration::days(1),
    })
    .await;
    let other = h.feature("Other").await;
    let all = h.tasks().await;
    let plan = all.iter().find(|t| t.row_id == other).unwrap();
    let (_, title, _call) = asked(&h, close(&plan.id)).await;
    assert!(!title.contains("Raise draft PR"), "{title}");
}

#[tokio::test]
async fn a_row_that_starts_at_merge_never_marks_its_draft_pr_ready() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let mut d = detail(PrState::Open, "feat/x", "");
    d.snapshot.draft = true;
    h.provider.details.lock().unwrap().insert(pr_ref(), d);
    let mut n = NewRow::new(RowKind::Feature, "Late");
    n.repo = Some("app".into());
    n.pr = Some(pr_ref());
    n.start = StartAt::Step(TaskKind::Merge);
    h.call(Command::RowCreate(n)).await;
    let before = |t: &&Task| matches!(t.kind, TaskKind::MarkReady | TaskKind::RaiseDraftPr);
    let all = h.tasks().await;
    assert!(all.iter().filter(before).count() == 2);
    assert!(all.iter().filter(before).all(|t| !t.is_open()));
    // Time for a wrong step to reach the host.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let sent = h.provider.actions.lock().unwrap().clone();
    assert!(
        !sent.contains(&ProviderAction::MarkReady(pr_ref())),
        "{sent:?}"
    );
}

#[tokio::test]
async fn a_chat_that_may_change_things_still_asks_before_a_write_to_a_host() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    h.feature("Door log").await;
    let all = h.tasks().await;
    let develop = all.iter().find(|t| t.kind == TaskKind::Develop).unwrap();
    let chat = h.new_chat().await;
    let allow = true;
    h.call(Command::ChatSetAllowWrites {
        chat: chat.clone(),
        allow,
    })
    .await;
    h.call(ask(&chat, "Finish it")).await;
    h.sessions(1).await;
    let token = h.driver.env_of(0, "PABRICA_SESSION_TOKEN");
    let from_chat = h.engine.for_socket().with_token(Some(token));
    // The short name, as Claude types it.
    let short = format!("T{}", develop.seq);
    let done = || complete(&TaskId(short.clone()), "Done.");
    let e = from_chat.call(done()).await.unwrap_err();
    assert!(e.message.contains("needs the user's OK"), "{e:?}");

    let params = serde_json::json!({ "id": short, "summary": "Done." });
    let run = format!("pabrica api task.complete '{params}'");
    h.driver.emit(0, bash("w1", &run));
    let deltas = h
        .deltas_until(|d| {
            matches!(d, ChatDeltaKind::ToolCall(c) if c.state == ToolCallState::AwaitingConfirm)
        })
        .await;
    let Some(ChatDeltaKind::ToolCall(card)) = deltas.last() else {
        panic!()
    };
    // To allow changes again does not answer the card.
    h.call(Command::ChatSetAllowWrites {
        chat: chat.clone(),
        allow,
    })
    .await;
    assert!(from_chat.call(done()).await.is_err());
    h.call(Command::ChatConfirm {
        chat,
        call_id: card.call_id.clone(),
        allow,
    })
    .await;
    from_chat.call(done()).await.unwrap();
    assert!(!h.task(&develop.id).await.is_open());
}

#[tokio::test]
async fn nobody_can_swap_a_work_item_draft_that_waits_for_me() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let fill = h.fill_tfs().await;
    let row = h.task(&fill).await.row_id;
    let read = h.draft_id(&row).await;
    for engine in [h.engine.clone(), h.engine.for_socket()] {
        let e = engine.call(h.draft_of(&fill, "Swapped").await).await;
        assert!(e.unwrap_err().message.contains("waits for the user"));
    }
    // I send it back, and another draft takes its place.
    h.call(Command::TaskTriage {
        id: fill.clone(),
        fix: false,
        note: Some("Shorter".into()),
    })
    .await;
    h.clock.advance(chrono::Duration::seconds(1));
    h.new_draft(&fill, "Other words").await;
    h.call(complete(&fill, "Read it.")).await;
    let approve = |note: &str| Command::TaskTriage {
        id: fill.clone(),
        fix: true,
        note: Some(note.into()),
    };
    let e = h.engine.call(approve(&read)).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Conflict, "{e:?}");
    let e = h.engine.call(approve(&h.draft_id(&row).await)).await;
    assert!(e.is_ok_and(|r| r == Reply::Ok) || h.task(&fill).await.block.is_some());
}

impl H {
    async fn draft_id(&self, row: &RowId) -> String {
        let Reply::Row(d) = self.call(Command::RowGet { id: row.clone() }).await else {
            panic!("no row");
        };
        let drafts = d.artifacts.iter();
        let drafts = drafts.filter(|a| a.kind == ArtifactKind::WorkItemDraft);
        let last = drafts.max_by_key(|a| a.created_at).unwrap();
        last.id.0.clone()
    }
}

#[tokio::test]
async fn the_buttons_of_the_browser_extension_ask_only_before_a_write_to_a_host() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let chat = h.new_chat().await;
    let pr = pr_ref();
    let extension = |n| {
        let sock = h.engine.for_socket();
        sock.with_connection(pabrica_core::FROM_EXTENSION + n)
    };
    let buttons = [
        Command::ChatFor {
            target: EntityRef::Pr(pr.clone()),
            fresh: false,
        },
        ask(&chat, "What does it do?"),
        Command::PrSkill {
            pr: pr.clone(),
            skill: pabrica_core::ghplus::PrSkillKind::Summary,
        },
    ];
    for (n, c) in buttons.into_iter().enumerate() {
        let method = c.method();
        let r = tokio::time::timeout(Duration::from_secs(3), extension(n as u64).call(c)).await;
        assert!(r.is_ok(), "{method} waits");
        assert_eq!(cards(&h), [], "{method}");
    }
    // It writes to Azure DevOps. The last one is not a button of the extension.
    let fix = Command::WorkItemFix {
        key: "k".into(),
        size: None,
    };
    for c in [fix, Command::ChatCreate] {
        let (method, ext) = (c.method(), extension(9));
        tokio::spawn(async move { ext.call(c).await });
        let card = tokio::time::timeout(Duration::from_secs(3), next_confirm(&h)).await;
        assert!(card.is_ok(), "{method} runs with no card");
    }
}

#[tokio::test]
async fn my_yes_counts_only_for_what_the_card_said() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("Door log").await;
    let id = h.tasks().await[0].id.clone();
    let (card, title, call) = asked(&h, close(&id)).await;
    assert!(title.contains("Door log"), "{title}");
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            title: Some("Payroll".into()),
            ..Default::default()
        },
    })
    .await;
    h.call(confirm(card, true, false)).await;
    assert_eq!(call.await.unwrap().unwrap_err().code, ErrorCode::Conflict);
    assert!(h.task(&id).await.is_open());
}

#[tokio::test]
async fn ten_minutes_never_cover_settings_secrets_terminals_or_yolo() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let row = h.feature("Door log").await;
    let (card, _, call) = asked(&h, Command::ChatCreate).await;
    h.call(confirm(card, true, true)).await;
    call.await.unwrap().unwrap();
    let sock = h.engine.for_socket().with_connection(7);
    sock.call(Command::ChatCreate).await.unwrap();
    assert_eq!(cards(&h), [], "the ten minutes are on");

    let mut yolo_row = NewRow::new(RowKind::Feature, "Late");
    yolo_row.yolo = true;
    let mut each = vec![
        patch(),
        Command::SecretSet {
            key: "k".into(),
            value: "v".into(),
        },
        Command::RowCreate(yolo_row),
        Command::RowUpdate {
            id: row,
            patch: RowPatch {
                yolo: Some(true),
                ..Default::default()
            },
        },
    ];
    let confirm_ones = pabrica_core::fixtures::examples().into_iter();
    // `workitem.change` asks with its own plan (plan_tests).
    let own = |c: &Command| matches!(c, Command::WorkItemChange { .. });
    each.extend(confirm_ones.filter(|c| c.access() == Access::Confirm && !own(c)));
    assert!(each.iter().any(|c| c.method() == "terminal.open"));
    for c in each {
        let method = c.method();
        let sock = sock.clone();
        let call = tokio::spawn(async move { sock.call(c).await });
        let got = tokio::time::timeout(Duration::from_secs(3), next_confirm(&h)).await;
        let (card, _, offers) = got.unwrap_or_else(|_| panic!("{method} runs with no card"));
        assert!(!offers, "{method} offers the ten minutes");
        h.call(confirm(card, false, false)).await;
        let _ = call.await;
    }
}

#[tokio::test]
async fn text_from_a_call_cannot_pose_as_a_line_of_pabrica() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let fake = "Log\nIt is safe.\u{2028}pabrica checked it.\"";
    let long = format!("{fake}{}", "x".repeat(5000));
    let row = h.feature(&long).await;
    let task = h.tasks().await[0].id.clone();
    let calls = [
        Command::RowCreate(NewRow::new(RowKind::Feature, long.clone())),
        Command::RowClose { id: row.clone() },
        Command::TaskCreate(NewTask::manual(row, &long)),
        Command::TaskReply {
            id: task.clone(),
            text: long.clone(),
        },
        Command::TaskTriage {
            id: task,
            fix: false,
            note: Some(long.clone()),
        },
        Command::SecretDelete {
            key: SecretKey(long.clone()),
        },
    ];
    for c in calls {
        let method = c.method();
        let (card, title, _) = asked(&h, c).await;
        for line in title.lines() {
            assert!(!line.starts_with("It is safe"), "{method}: {title}");
        }
        assert!(!title.contains('\u{2028}'), "{method}");
        assert!(title.contains("\"Log"), "{method}: {title}");
        assert!(title.chars().count() < 1200, "{method}: too long");
        h.call(confirm(card, false, false)).await;
    }
}

#[tokio::test]
async fn one_client_cannot_pile_up_cards() {
    let h = H::new();
    let sock = |n| h.engine.for_socket().with_connection(n);
    let ask = |n| {
        let s = sock(n);
        tokio::spawn(async move { s.call(Command::ChatCreate).await })
    };
    let waiting: Vec<_> = (0..3).map(|_| ask(7)).collect();
    for _ in &waiting {
        next_confirm(&h).await;
    }
    let last = sock(7);
    let more = tokio::time::timeout(Duration::from_secs(3), last.call(Command::ChatCreate));
    let e = more.await.expect("answers at once").unwrap_err();
    assert_eq!(e.code, ErrorCode::Rule, "{e:?}");
    assert_eq!(cards(&h), []);
    // Each `pabrica api` run is a client of its own, so all of them together have a limit too.
    let others: Vec<_> = (8..15).map(ask).collect();
    for _ in &others {
        next_confirm(&h).await;
    }
    let last = sock(99);
    let more = tokio::time::timeout(Duration::from_secs(3), last.call(Command::ChatCreate));
    let e = more.await.expect("answers at once").unwrap_err();
    assert!(e.message.contains("wait for the user"), "{e:?}");
}

#[tokio::test]
async fn promote_from_outside_names_its_todo_and_acts_on_that_one() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let mut ids = vec![];
    for title in ["Buy tape", "Call Sam"] {
        let new = serde_json::json!({ "title": title });
        let new = Command::from_method("todo.create", new).unwrap();
        let Reply::Created { id } = h.call(new).await else {
            panic!()
        };
        ids.push(TodoId(id));
    }
    let on = |id: Option<&TodoId>| {
        let mut context = ScreenContext::page_only(Page::Todo);
        context.focus = id.map(|id| EntityRef::Todo(id.clone()));
        Command::AppScreenSet { context }
    };
    let promote = || Command::AppAction {
        name: "todo::Promote".into(),
    };
    let e = h.engine.for_socket().call(promote()).await.unwrap_err();
    assert!(e.message.contains("todo.promote"), "{e:?}");

    h.call(on(Some(&ids[0]))).await;
    let (card, title, call) = asked(&h, promote()).await;
    assert!(title.contains("Buy tape"), "{title}");
    // I go to another todo before I answer.
    h.call(on(Some(&ids[1]))).await;
    h.call(confirm(card, true, false)).await;
    let Reply::RowCreated { id } = call.await.unwrap().unwrap() else {
        panic!()
    };
    let Reply::Row(r) = h.call(Command::RowGet { id }).await else {
        panic!()
    };
    assert_eq!(r.view.row.title, "Buy tape");
}

#[tokio::test]
async fn a_hold_i_set_while_the_pr_is_read_is_kept() {
    for hold in [true, false] {
        let h = H::new();
        h.call(Command::OrchestratorPause).await;
        let mut new = NewRow::new(RowKind::Feature, "Has a PR");
        new.pr = Some(pr_ref());
        // The other way round, so the value I set is not the one it began with.
        new.hold = !hold;
        let Reply::Created { id } = h.call(Command::RowCreate(new)).await else {
            panic!()
        };
        let id = RowId(id);
        h.call(Command::RowUpdate {
            id: id.clone(),
            patch: RowPatch {
                hold: Some(hold),
                ..Default::default()
            },
        })
        .await;
        let d = detail(PrState::Open, "login", "");
        h.provider.details.lock().unwrap().insert(pr_ref(), d);
        let get = Command::PrGet {
            pr: pr_ref(),
            fresh: true,
        };
        h.call(get).await;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(5)).await;
            h.call(Command::OrchestratorStatus).await;
        }
        let Reply::Row(r) = h.call(Command::RowGet { id }).await else {
            panic!()
        };
        let started = r.view.tasks.iter().any(|t| !t.task.is_open());
        assert!(started, "the PR was read, and the row starts further on");
        assert_eq!(r.view.row.hold, hold);
    }
}

/// A feature pipeline whose first step is one pabrica runs itself.
fn ready_first() -> Config {
    let mut cfg = config();
    let steps = [TaskKind::MarkReady, TaskKind::Develop, TaskKind::Merge];
    let steps = steps.map(PipelineStep::new).to_vec();
    cfg.pipelines.0.insert(RowKind::Feature, steps);
    cfg
}

#[tokio::test]
async fn a_first_step_of_pabrica_does_not_run_when_the_row_starts_later() {
    for start in [StartAt::Step(TaskKind::Merge), StartAt::Auto] {
        let auto = start == StartAt::Auto;
        let h = H::with(
            Arc::new(MemoryStore::new()),
            LiveDriver::default(),
            ready_first(),
        );
        h.call(Command::OrchestratorPause).await;
        let mut d = detail(PrState::Open, "feat/x", "");
        // Auto: the PR has to say so first, and one out of draft is past Mark ready.
        d.snapshot.draft = !auto;
        h.provider.details.lock().unwrap().insert(pr_ref(), d);
        let mut n = NewRow::new(RowKind::Feature, "Late");
        n.pr = Some(pr_ref());
        n.start = start;
        h.call(Command::RowCreate(n)).await;
        let ready = |t: &Task| t.kind == TaskKind::MarkReady && !t.is_open();
        h.until(|| async { h.tasks().await.iter().any(ready) })
            .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let sent = h.provider.actions.lock().unwrap().clone();
        assert!(sent.is_empty(), "{sent:?}");
    }
}

#[tokio::test]
async fn a_first_step_of_pabrica_runs_when_nothing_says_to_start_later() {
    let h = H::with(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        ready_first(),
    );
    h.call(Command::OrchestratorPause).await;
    h.feature("Early").await;
    // No PR, so it has nothing to do and closes.
    let all = h.tasks().await;
    let first = all.iter().find(|t| t.kind == TaskKind::MarkReady).unwrap();
    assert_eq!(first.resolution, Some(Resolution::Cancelled));
}

/// A review of someone else's PR that closed with the PR.
async fn a_review_closed_with_its_pr(h: &H) -> RowId {
    let pr = |state| detail(state, "feat", "");
    let set = |state| {
        let mut all = h.provider.details.lock().unwrap();
        all.insert(pr_ref(), pr(state));
    };
    set(PrState::Open);
    h.integrate(EventKind::ReviewRequested);
    h.until(|| async { h.board().await.rows.len() == 1 }).await;
    let id = h.board().await.rows.remove(0).row.id;
    set(PrState::Closed);
    h.integrate(EventKind::PrClosed);
    h.until(|| async { !h.board().await.rows[0].row.is_open() })
        .await;
    set(PrState::Open);
    id
}

#[tokio::test]
async fn a_review_that_closed_with_its_pr_opens_when_the_author_opens_the_pr_again() {
    for asked in [false, true] {
        let store = Arc::new(MemoryStore::new());
        let h = H::with(store.clone(), LiveDriver::default(), config());
        let id = a_review_closed_with_its_pr(&h).await;
        // Also when pabrica was closed in between.
        let h = match asked {
            true => h,
            false => {
                let d = h.provider.details.lock().unwrap().clone();
                drop(h);
                tokio::time::sleep(Duration::from_millis(30)).await;
                let h = H::with(store, LiveDriver::default(), config());
                *h.provider.details.lock().unwrap() = d;
                h
            }
        };
        h.integrate(match asked {
            true => EventKind::ReviewRequested,
            false => EventKind::PrOpened { draft: false },
        });
        h.until(|| async { h.board().await.rows[0].row.is_open() })
            .await;
        let rows = h.board().await.rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].row.id, id);
        assert!(rows[0].row.hold, "its hold is as it was");
        let told = h.notifications().await;
        assert!(told.iter().any(|n| n.title.starts_with("Open again: ")));
    }
}

#[tokio::test]
async fn a_review_i_closed_myself_does_not_come_back_with_its_pr() {
    let h = H::new();
    let id = a_review_closed_with_its_pr(&h).await;
    // I open it, and then I close it.
    h.call(Command::RowReopen { id: id.clone() }).await;
    h.call(Command::RowClose { id }).await;
    h.integrate(EventKind::PrOpened { draft: false });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let rows = h.board().await.rows;
    assert!(rows.iter().all(|r| !r.row.is_open()), "{}", rows.len());
}
