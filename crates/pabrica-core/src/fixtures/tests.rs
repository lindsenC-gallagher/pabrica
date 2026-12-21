use std::collections::BTreeSet;
use std::time::Duration;

use futures::executor::block_on;

use super::*;

fn board(h: &EngineHandle, filter: BoardFilter) -> BoardSnapshot {
    match h.call_blocking(Command::BoardGet { filter }) {
        Ok(Reply::Board(b)) => b,
        other => panic!("unexpected {other:?}"),
    }
}

fn created(r: Result<Reply, EngineError>) -> String {
    match r {
        Ok(Reply::Created { id }) => id,
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn sample_covers_every_row_kind_and_task_status() {
    let h = FakeEngine::start();
    let b = board(&h, BoardFilter::default());
    assert!(b.rows.len() >= 5);
    let kinds: BTreeSet<RowKind> = b.rows.iter().map(|r| r.row.kind).collect();
    // Only a PagerDuty poll makes an incident row.
    assert_eq!(kinds.len(), RowKind::ALL.len() - 1);
    assert!(!kinds.contains(&RowKind::Incident));
    for status in TaskStatus::ALL {
        assert!(
            b.rows.iter().any(|r| r.tasks_in(status).next().is_some()),
            "no {status:?} task"
        );
    }
    assert!(b.counts.blocked >= 2);
    assert_eq!(b.rows[0].row.title, "Door schedule editor");
    assert_eq!(b.rows[0].phase, Phase::Development);
    assert!(
        b.rows
            .iter()
            .any(|r| r.phase == Phase::Proposed && r.row.hold)
    );
}

#[test]
fn sample_agents_include_me() {
    let h = FakeEngine::start();
    let Ok(Reply::Agents(a)) = h.call_blocking(Command::AgentList) else {
        panic!("no agents")
    };
    assert_eq!(a.len(), 4);
    assert!(a.iter().any(|a| a.id.is_me() && a.is_human()));
}

#[test]
fn filters_narrow_and_combine() {
    let h = FakeEngine::start();
    let count = |f: BoardFilter| board(&h, f).rows.len();
    let all = count(BoardFilter::default());
    let blocked = count(BoardFilter {
        blocked: true,
        ..Default::default()
    });
    let mine = count(BoardFilter {
        assigned_to_me: true,
        ..Default::default()
    });
    let reviewing = count(BoardFilter {
        reviewing: true,
        ..Default::default()
    });
    let answered = board(
        &h,
        BoardFilter {
            answered: true,
            ..Default::default()
        },
    );
    assert_eq!(answered.rows.len(), 1);
    assert_eq!(answered.counts.answered, 1);
    assert_eq!(blocked, 2);
    assert_eq!(reviewing, 1);
    assert_eq!(mine, all);
    // Filters AND row-level conditions: any blocked task, and any task of mine.
    assert_eq!(
        count(BoardFilter {
            assigned_to_me: true,
            blocked: true,
            ..Default::default()
        }),
        2
    );
    assert_eq!(
        count(BoardFilter {
            blocked: true,
            reviewing: true,
            ..Default::default()
        }),
        1
    );
    assert_eq!(
        count(BoardFilter {
            draft_pr: true,
            ..Default::default()
        }),
        1
    );
    assert_eq!(
        count(BoardFilter {
            text: Some("KPI".into()),
            ..Default::default()
        }),
        1
    );
    assert_eq!(
        count(BoardFilter {
            kinds: vec![RowKind::Bug, RowKind::Personal],
            ..Default::default()
        }),
        2
    );
}

#[test]
fn creating_a_row_adds_its_pipeline_and_announces_it() {
    let h = FakeEngine::start_with(FakeState::empty(Utc::now()));
    let events = h.subscribe(Topics::board());
    let id = created(block_on(
        h.call(Command::RowCreate(NewRow::new(RowKind::Feature, "Export"))),
    ));
    let ev = events.recv_timeout(Duration::from_secs(2)).expect("event");
    assert_eq!(ev.topic(), Topic::Board);
    let b = board(&h, BoardFilter::default());
    assert_eq!(b.rows.len(), 1);
    assert_eq!(b.rows[0].row.id.as_str(), id);
    assert_eq!(b.rows[0].tasks.len(), 9);
    assert_eq!(b.rows[0].phase, Phase::Proposed);
}

#[test]
fn an_extra_task_for_me_keeps_its_assignee_and_takes_a_description() {
    let h = FakeEngine::start_with(FakeState::empty(Utc::now()));
    let row = RowId(created(h.call_blocking(Command::RowCreate(NewRow::new(
        RowKind::Feature,
        "Export",
    )))));
    let mut new = NewTask::manual(row, "Ask Sam");
    new.assignee = Some(AgentId::me());
    let id = TaskId(created(h.call_blocking(Command::TaskCreate(new))));
    let patch = TaskPatch {
        body_md: Some("Sam owns the API.".into()),
        ..Default::default()
    };
    h.call_blocking(Command::TaskUpdate {
        id: id.clone(),
        patch,
    })
    .expect("update");
    let Ok(Reply::Task(d)) = h.call_blocking(Command::TaskGet { id }) else {
        panic!("task.get")
    };
    assert!(d.view.task.is_assigned_to_me());
    assert_eq!(d.view.task.body_md, "Sam owns the API.");
}

#[test]
fn closing_the_pipeline_blocks_human_review_on_me() {
    let h = FakeEngine::start_with(FakeState::empty(Utc::now()));
    created(h.call_blocking(Command::RowCreate(NewRow::new(RowKind::Bug, "Crash"))));
    let ids: Vec<TaskId> = board(&h, BoardFilter::default()).rows[0]
        .tasks
        .iter()
        .map(|t| t.task.id.clone())
        .collect();
    // Reproduce, Plan, FillTfs, Fix, RaiseDraftPr, Review, Validate; then HumanReview.
    for id in &ids[..7] {
        h.call_blocking(Command::TaskClose {
            id: id.clone(),
            resolution: Resolution::Done,
            note: None,
        })
        .expect("close");
    }
    let row = &board(&h, BoardFilter::default()).rows[0];
    assert_eq!(row.phase, Phase::HumanReview);
    let human = row
        .tasks
        .iter()
        .find(|t| t.task.kind == crate::TaskKind::HumanReview)
        .expect("human review");
    assert_eq!(human.task.status, TaskStatus::Blocked);
    assert_eq!(human.assignee_name.as_deref(), Some("Me"));
}

#[test]
fn illegal_moves_come_back_as_rule_errors() {
    let h = FakeEngine::start();
    let err = h
        .call_blocking(Command::TaskReopen {
            id: TaskId::from("task_3"),
            note: None,
        })
        .expect_err("task_3 is in progress");
    assert_eq!(err.code, ErrorCode::Rule);
    let err = h
        .call_blocking(Command::TaskGet {
            id: TaskId::from("task_nope"),
        })
        .expect_err("missing");
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[test]
fn block_and_reply_round_trip() {
    let h = FakeEngine::start();
    let id = TaskId::from("task_3");
    h.call_blocking(Command::TaskBlock {
        id: id.clone(),
        question: "Which DB?".into(),
        questions: Vec::new(),
    })
    .expect("block");
    let Ok(Reply::Task(d)) = h.call_blocking(Command::TaskGet { id: id.clone() }) else {
        panic!()
    };
    assert_eq!(d.view.task.status, TaskStatus::Blocked);
    h.call_blocking(Command::TaskReply {
        id: id.clone(),
        text: "Postgres".into(),
    })
    .expect("reply");
    let Ok(Reply::Task(d)) = h.call_blocking(Command::TaskGet { id }) else {
        panic!()
    };
    assert_eq!(d.view.task.status, TaskStatus::InProgress);
}

#[test]
fn row_move_reorders_the_board() {
    let h = FakeEngine::start();
    h.call_blocking(Command::RowMove {
        id: RowId::from("row_personal"),
        before: Some(RowId::from("row_feature")),
    })
    .expect("move");
    let b = board(&h, BoardFilter::default());
    assert_eq!(b.rows[0].row.id.as_str(), "row_personal");
    assert_eq!(b.rows[1].row.id.as_str(), "row_feature");
}

#[test]
fn todos_with_reminders_and_promotion() {
    let h = FakeEngine::start();
    let id = created(h.call_blocking(Command::TodoCreate(NewTodo {
        title: "Call Sam".into(),
        body_md: String::new(),
        due_at: Some(Utc::now()),
        links: vec![],
        reminders: vec![ReminderWhen::BeforeDue { minutes: 10 }],
    })));
    let Ok(Reply::Todos(list)) = h.call_blocking(Command::TodoList {
        filter: TodoFilter::default(),
    }) else {
        panic!()
    };
    let view = list
        .iter()
        .find(|t| t.todo.id.as_str() == id)
        .expect("todo");
    assert_eq!(view.reminders.len(), 1);
    let Ok(Reply::RowCreated { id: row }) = h.call_blocking(Command::TodoPromote {
        id: TodoId::from(id.as_str()),
    }) else {
        panic!()
    };
    let Ok(Reply::Row(detail)) = h.call_blocking(Command::RowGet { id: row }) else {
        panic!()
    };
    assert_eq!(detail.view.row.kind, RowKind::Personal);
    assert_eq!(detail.todos.len(), 1);
}

#[test]
fn history_dedupes_quick_revisits_and_recent_is_distinct() {
    let h = FakeEngine::start();
    let target = EntityRef::Row(RowId::from("row_bug"));
    for _ in 0..2 {
        h.call_blocking(Command::HistoryRecord {
            target: target.clone(),
        })
        .expect("record");
    }
    let Ok(Reply::History(list)) = h.call_blocking(Command::HistoryList {
        filter: HistoryFilter::default(),
    }) else {
        panic!()
    };
    assert_eq!(list.iter().filter(|e| e.target == target).count(), 1);
    assert_eq!(list[0].title, "Login fails after token refresh");
    let Ok(Reply::Recent(recent)) = h.call_blocking(Command::HistoryRecent { limit: 15 }) else {
        panic!()
    };
    assert_eq!(recent[0].target, target);
}

#[test]
fn unsupported_commands_say_so() {
    let h = FakeEngine::start();
    let err = h.call_blocking(Command::ConfigGet).expect_err("no config");
    assert_eq!(err.code, ErrorCode::Unsupported);
}

#[test]
fn engine_stops_when_handles_drop() {
    let h = FakeEngine::start();
    let events = h.subscribe(Topics::all());
    drop(h);
    // The bus sender lives in the engine thread; once it exits the receiver disconnects.
    assert!(events.recv_timeout(Duration::from_secs(2)).is_err());
}

// ---- protocol ----

#[test]
fn every_method_has_one_example_and_round_trips() {
    let ex = examples();
    let names: Vec<&str> = ex.iter().map(Command::method).collect();
    let listed: Vec<&str> = Command::METHODS.iter().map(|m| m.name).collect();
    assert_eq!(names, listed, "examples and METHODS must match one to one");
    for cmd in ex {
        let v = serde_json::to_value(&cmd).expect("serialize");
        assert_eq!(v["method"], cmd.method(), "serde name of {cmd:?}");
        let back: Command = serde_json::from_value(v.clone()).expect("deserialize");
        assert_eq!(back, cmd);
        let params = v.get("params").cloned().unwrap_or_default();
        assert_eq!(
            Command::from_method(cmd.method(), params).as_ref(),
            Ok(&cmd)
        );
    }
}

#[test]
fn from_method_accepts_missing_or_empty_params() {
    for params in [serde_json::Value::Null, serde_json::json!({})] {
        assert_eq!(
            Command::from_method("agent.list", params.clone()),
            Ok(Command::AgentList)
        );
        assert_eq!(
            Command::from_method("board.get", params.clone()),
            Ok(Command::BoardGet {
                filter: BoardFilter::default()
            })
        );
    }
    assert_eq!(
        Command::from_method("nope", serde_json::Value::Null)
            .expect_err("unknown")
            .code,
        ErrorCode::UnknownMethod
    );
    assert_eq!(
        Command::from_method("row.get", serde_json::json!({"wrong": 1}))
            .expect_err("bad params")
            .code,
        ErrorCode::InvalidParams
    );
}

#[test]
fn api_example_shapes() {
    let c = Command::from_method(
        "row.create",
        serde_json::json!({"kind": "bug", "title": "Crash on empty config", "repo": "pabrica"}),
    )
    .expect("row.create");
    assert!(matches!(c, Command::RowCreate(ref n) if n.repo == Some(RepoId::from("pabrica"))));
    assert_eq!(
        Reply::Created { id: "row_1".into() }.to_result_value(),
        serde_json::json!({"id": "row_1"})
    );
    assert_eq!(Reply::Ok.to_result_value(), serde_json::Value::Null);
    let b = Reply::Board(BoardSnapshot::default()).to_result_value();
    assert!(b["rows"].is_array());
    // Image bytes are one base64 string, not a list of numbers (review 3, finding 5).
    let img = Reply::Image {
        content_type: Some("image/png".into()),
        bytes: b"\x89PNG".to_vec(),
    };
    let v = img.to_result_value();
    assert_eq!(v["bytes"], "iVBORw==");
    let back: Reply = serde_json::from_value(serde_json::json!({ "image": v })).unwrap();
    assert_eq!(back, img);
}

#[test]
fn writes_flag() {
    assert!(!Command::AgentList.writes());
    assert!(
        Command::RowClose {
            id: RowId::from("r")
        }
        .writes()
    );
}

#[test]
fn bus_filters_by_topic_and_terminal_id() {
    let bus = EventBus::default();
    let board_rx = bus.subscribe(Topics::board());
    let term_rx = bus.subscribe(Topics::terminal(TerminalId(7)));
    bus.publish(Event::changed(Topic::Todo, vec![]));
    bus.publish(Event::changed(Topic::Board, vec![]));
    bus.publish(Event::TerminalOutput {
        id: TerminalId(8),
        bytes: vec![1],
    });
    bus.publish(Event::TerminalOutput {
        id: TerminalId(7),
        bytes: vec![2],
    });
    assert_eq!(board_rx.try_iter().count(), 1);
    let got: Vec<Event> = term_rx.try_iter().collect();
    assert_eq!(got.len(), 1);
    assert!(matches!(&got[0], Event::TerminalOutput { bytes, .. } if bytes == &vec![2]));
}

#[test]
fn slow_subscribers_drop_events_and_dead_ones_are_removed() {
    let bus = EventBus::default();
    let slow = bus.subscribe(Topics::all());
    let dead = bus.subscribe(Topics::all());
    drop(dead);
    for _ in 0..EventBus::BUFFER + 10 {
        bus.publish(Event::ConfigChanged);
    }
    assert_eq!(slow.len(), EventBus::BUFFER);
    assert_eq!(bus.subscriber_count(), 1);
}

#[test]
fn event_json_shape() {
    let v = serde_json::to_value(Event::changed(
        Topic::Board,
        vec![EntityRef::Row(RowId::from("row_1"))],
    ))
    .expect("json");
    assert_eq!(
        v,
        serde_json::json!({"type": "changed", "topic": "board", "refs": [{"kind": "row", "ref": "row_1"}]})
    );
    let t: Topics = serde_json::from_str(r#"["board", "todo"]"#).expect("topics");
    assert_eq!(t, Topics::of(&[Topic::Board, Topic::Todo]));
}

#[test]
fn the_fake_engine_summarises_sample_usage_with_row_titles() {
    let h = FakeEngine::start();
    let Ok(Reply::Usage(s)) = h.call_blocking(Command::UsageSummary {
        range: crate::usage::UsageRange::All,
    }) else {
        panic!("no usage");
    };
    assert_eq!(s.totals.turns, 14);
    assert!(s.by_row.iter().any(|g| g.label == "Door schedule editor"));
    assert!(s.by_operation.iter().any(|g| g.label == "Ask Claude"));
}

#[test]
fn fake_engine_serves_a_work_item_detail_and_its_inline_image() {
    let h = FakeEngine::start();
    let wi = sample::work_item(1234);
    let d = match h.call_blocking(Command::WorkItemGet { wi, fresh: false }) {
        Ok(Reply::WorkItem(d)) => d,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(d.area.as_deref(), Some("Doors\\Schedules"));
    assert!(d.links.len() >= 3);
    let url = d
        .description_md
        .split("](")
        .nth(1)
        .and_then(|s| s.split(')').next())
        .unwrap()
        .to_owned();
    match h.call_blocking(Command::ImageGet {
        provider: sample::ado(),
        url,
    }) {
        Ok(Reply::Image { bytes, .. }) => assert!(bytes.starts_with(b"<svg")),
        other => panic!("unexpected {other:?}"),
    }
    let missing = h.call_blocking(Command::WorkItemGet {
        wi: sample::work_item(9),
        fresh: false,
    });
    assert!(missing.is_err());
}

#[test]
fn the_fake_moves_tasks_between_columns_like_a_drag() {
    let h = FakeEngine::start();
    let id = TaskId::from("task_3");
    let get = |id: &TaskId| match h.call_blocking(Command::TaskGet { id: id.clone() }) {
        Ok(Reply::Task(d)) => d.view.task,
        other => panic!("unexpected {other:?}"),
    };
    for to in [
        TaskStatus::Waiting,
        TaskStatus::InProgress,
        TaskStatus::Closed,
    ] {
        h.call_blocking(Command::TaskMove { id: id.clone(), to })
            .unwrap_or_else(|e| panic!("move to {to:?}: {e:?}"));
        assert_eq!(get(&id).status, to);
    }
}

#[test]
fn short_refs_resolve_in_any_id_param_and_unknown_is_not_found() {
    let h = FakeEngine::start();
    let b = board(&h, BoardFilter::default());
    let row = &b.rows[0].row;
    let task = &b.rows[0].tasks[0].task;
    assert!(row.seq > 0 && task.seq > 0);
    let Ok(Reply::Task(d)) = h.call_blocking(Command::TaskGet {
        id: TaskId::from(task.short_ref().as_str()),
    }) else {
        panic!("task.get by short ref")
    };
    assert_eq!(d.view.task.id, task.id);
    let Ok(Reply::Row(d)) = h.call_blocking(Command::RowGet {
        id: RowId::from(row.short_ref().to_lowercase().as_str()),
    }) else {
        panic!("row.get by short ref")
    };
    assert_eq!(d.view.row.id, row.id);
    let id = created(h.call_blocking(Command::TaskCreate(NewTask::manual(
        RowId::from(row.short_ref().as_str()),
        "T1",
    ))));
    let Ok(Reply::Task(d)) = h.call_blocking(Command::TaskGet { id: id.into() }) else {
        panic!("new task")
    };
    assert_eq!(
        (d.row.id, d.view.task.title.as_str()),
        (row.id.clone(), "T1")
    );
    let err = h
        .call_blocking(Command::TaskGet {
            id: "T99999".into(),
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[test]
fn new_rows_get_a_fresh_number() {
    let h = FakeEngine::start();
    let b = board(&h, BoardFilter::default());
    let top_row = b.rows.iter().map(|r| r.row.seq).max().unwrap();
    let id = created(h.call_blocking(Command::RowCreate(NewRow::new(RowKind::Personal, "x"))));
    let Ok(Reply::Row(d)) = h.call_blocking(Command::RowGet { id: id.into() }) else {
        panic!("row")
    };
    // The board hides the closed row, which holds a number too.
    assert!(d.view.row.seq > top_row);
}

#[test]
fn palette_finds_a_task_by_its_short_ref() {
    let h = FakeEngine::start();
    let b = board(&h, BoardFilter::default());
    let task = &b.rows[1].tasks[0].task;
    let Ok(Reply::SearchHits(hits)) = h.call_blocking(Command::Search(SearchQuery {
        text: task.short_ref(),
        kinds: vec![],
        limit: 10,
    })) else {
        panic!("search")
    };
    assert_eq!(hits[0].target, EntityRef::Task(task.id.clone()));
    assert!(hits[0].title.starts_with(&task.short_ref()));
}
