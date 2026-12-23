//! Round trips, search, history and cache tests on in-memory and file databases.

use chrono::{DateTime, Duration, TimeZone, Utc};
use pabrica_core::fixtures::{FakeState, sample};
use pabrica_core::*;
use pabrica_store::{
    CacheEntry, HttpCache, Retention, SCHEMA_VERSION, Store, StoreApi, StoreError, agent_target,
};

fn now() -> Timestamp {
    Utc.with_ymd_and_hms(2026, 12, 16, 9, 0, 0).unwrap()
}

fn store() -> Store {
    Store::open_in_memory().unwrap()
}

/// The sample board, saved.
fn seeded() -> (Store, FakeState) {
    let s = store();
    let st = sample::state(now());
    for a in &st.agents {
        s.upsert_agent(a).unwrap();
    }
    for r in &st.rows {
        s.upsert_row(r).unwrap();
    }
    for t in &st.tasks {
        s.upsert_task(t).unwrap();
    }
    for x in &st.sessions {
        s.upsert_session(x).unwrap();
    }
    for x in &st.artifacts {
        s.upsert_artifact(x).unwrap();
    }
    for x in &st.decisions {
        s.upsert_decision(x).unwrap();
    }
    for x in &st.todos {
        s.upsert_todo(x).unwrap();
    }
    for x in &st.reminders {
        s.upsert_reminder(x).unwrap();
    }
    for x in &st.notifications {
        assert!(s.add_notification(x).unwrap());
    }
    for x in &st.prs {
        s.put_pr_snapshot(x).unwrap();
    }
    for x in &st.work_items {
        s.put_work_item_snapshot(x).unwrap();
    }
    (s, st)
}

fn sorted<T: Clone, K: Ord>(v: &[T], key: impl Fn(&T) -> K) -> Vec<T> {
    let mut v = v.to_vec();
    v.sort_by_key(key);
    v
}

fn q(text: &str) -> SearchQuery {
    SearchQuery {
        text: text.into(),
        kinds: vec![],
        limit: 20,
    }
}

fn titles(hits: &[SearchHit]) -> Vec<&str> {
    hits.iter().map(|h| h.title.as_str()).collect()
}

fn todo(title: &str, body: &str) -> Todo {
    Todo {
        id: TodoId::new(),
        title: title.into(),
        body_md: body.into(),
        due_at: None,
        done_at: None,
        links: vec![],
        order: 0,
        created_at: now(),
        updated_at: now(),
    }
}

// ---- Opening and migrations ----

#[test]
fn file_database_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join("pabrica.db");
    let (_, st) = seeded();
    {
        let s = Store::open(&path).unwrap();
        s.upsert_row(&st.rows[0]).unwrap();
        s.upsert_session(&Session {
            task_id: None,
            ..st.sessions[0].clone()
        })
        .unwrap();
    }
    let s = Store::open(&path).unwrap();
    assert_eq!(s.row(&st.rows[0].id).unwrap().as_ref(), Some(&st.rows[0]));
    let ses = s.session(&st.sessions[0].id).unwrap().unwrap();
    assert_eq!(ses.claude_session_id, st.sessions[0].claude_session_id);
}

#[test]
fn newer_database_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pabrica.db");
    drop(Store::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", SCHEMA_VERSION + 5)
        .unwrap();
    drop(conn);
    assert!(matches!(Store::open(&path), Err(StoreError::TooNew { .. })));
}

// ---- Round trips ----

#[test]
fn board_entities_round_trip() {
    let (s, st) = seeded();
    for r in &st.rows {
        assert_eq!(s.row(&r.id).unwrap().as_ref(), Some(r));
    }
    for t in &st.tasks {
        assert_eq!(s.task(&t.id).unwrap().as_ref(), Some(t));
    }
    assert_eq!(s.agents().unwrap(), sorted(&st.agents, |a| a.id.clone()));
    for a in &st.agents {
        assert_eq!(s.agent(&a.id).unwrap().as_ref(), Some(a));
    }
    for x in &st.sessions {
        assert_eq!(s.session(&x.id).unwrap().as_ref(), Some(x));
    }
    for x in &st.artifacts {
        assert_eq!(s.artifact(&x.id).unwrap().as_ref(), Some(x));
        assert!(s.artifacts_for_row(&x.row_id).unwrap().contains(x));
    }
    for x in &st.decisions {
        assert_eq!(s.decision(&x.id).unwrap().as_ref(), Some(x));
        assert!(s.decisions_for_row(&x.row_id).unwrap().contains(x));
    }
    let mut rows = st.rows.clone();
    rows.sort_by_key(|r| (r.rank, r.created_at));
    assert_eq!(s.rows(true).unwrap(), rows);
}

#[test]
fn rows_update_in_place_without_losing_tasks() {
    let (s, st) = seeded();
    let mut row = st.rows[0].clone();
    let before = s.tasks_for_row(&row.id).unwrap();
    assert!(!before.is_empty());
    row.title = "Renamed".into();
    row.rank = 99;
    s.upsert_row(&row).unwrap();
    assert_eq!(s.row(&row.id).unwrap().unwrap().title, "Renamed");
    assert_eq!(s.tasks_for_row(&row.id).unwrap(), before);
}

#[test]
fn tasks_list_in_pipeline_order_and_find_by_event_key() {
    let (s, st) = seeded();
    let row = &st.rows[0];
    let mut expected: Vec<Task> = st
        .tasks
        .iter()
        .filter(|t| t.row_id == row.id)
        .cloned()
        .collect();
    expected.sort_by_key(|t| (t.order, t.created_at));
    assert_eq!(s.tasks_for_row(&row.id).unwrap(), expected);

    let mut t = expected[0].clone();
    t.id = TaskId::new();
    t.origin = TaskOrigin::Event {
        key: "github:github.com/o/r#1:thread:9".into(),
    };
    s.upsert_task(&t).unwrap();
    assert_eq!(
        s.task_by_event_key("github:github.com/o/r#1:thread:9")
            .unwrap(),
        Some(t)
    );
    assert_eq!(s.task_by_event_key("nope").unwrap(), None);
}

#[test]
fn task_needs_its_row() {
    let s = store();
    let (_, st) = seeded();
    assert!(s.upsert_task(&st.tasks[0]).is_err());
}

#[test]
fn dependencies_are_queryable_both_ways() {
    let (s, st) = seeded();
    let mut a = st.rows[0].clone();
    let b = st.rows[1].clone();
    a.depends_on = vec![b.id.clone()];
    s.upsert_row(&a).unwrap();
    assert_eq!(s.dependent_rows(&b.id).unwrap(), vec![a.id.clone()]);
    a.depends_on.clear();
    s.upsert_row(&a).unwrap();
    assert!(s.dependent_rows(&b.id).unwrap().is_empty());

    let tasks = s.tasks_for_row(&a.id).unwrap();
    let mut t = tasks[1].clone();
    t.depends_on = vec![tasks[0].id.clone()];
    s.upsert_task(&t).unwrap();
    assert!(s.dependent_tasks(&tasks[0].id).unwrap().contains(&t.id));
}

#[test]
fn rows_found_by_pr_work_item_and_parent() {
    let (s, st) = seeded();
    let with_pr = st.rows.iter().find(|r| r.pr.is_some()).unwrap();
    assert_eq!(
        s.row_by_pr(with_pr.pr.as_ref().unwrap()).unwrap().as_ref(),
        Some(with_pr)
    );
    let with_wi = st.rows.iter().find(|r| r.work_item.is_some()).unwrap();
    assert_eq!(
        s.row_by_work_item(with_wi.work_item.as_ref().unwrap())
            .unwrap()
            .as_ref(),
        Some(with_wi)
    );
    assert_eq!(s.row_by_pr(&sample::pr(999_999)).unwrap(), None);

    let mut child = st.rows[1].clone();
    child.parent = Some(st.rows[0].id.clone());
    s.upsert_row(&child).unwrap();
    assert_eq!(s.child_rows(&st.rows[0].id).unwrap(), vec![child]);
}

#[test]
fn deleting_a_row_removes_its_children_and_index_lines() {
    let (s, st) = seeded();
    let row = st
        .rows
        .iter()
        .find(|r| r.id == st.artifacts[0].row_id)
        .unwrap();
    assert!(s.delete_row(&row.id).unwrap());
    assert_eq!(s.row(&row.id).unwrap(), None);
    assert!(s.tasks_for_row(&row.id).unwrap().is_empty());
    assert!(s.artifacts_for_row(&row.id).unwrap().is_empty());
    let hits = s.search(&q(&row.title), now()).unwrap();
    assert!(
        hits.iter()
            .all(|h| h.target != EntityRef::Row(row.id.clone()))
    );
    let art = s.search(&q(&st.artifacts[0].title), now()).unwrap();
    assert!(art.iter().all(|h| h.kind != SearchKind::Artifact));
    assert!(!s.delete_row(&row.id).unwrap());
}

#[test]
fn sessions_survive_and_live_ones_are_listed() {
    let (s, st) = seeded();
    let mut ended = st.sessions[0].clone();
    ended.state = SessionState::Ended;
    s.upsert_session(&ended).unwrap();
    let live = s.live_sessions().unwrap();
    assert!(live.iter().all(|x| x.state != SessionState::Ended));
    assert!(!live.iter().any(|x| x.id == ended.id));
    if let Some(task) = &ended.task_id {
        assert!(s.sessions_for_task(task).unwrap().contains(&ended));
    }
}

#[test]
fn transcript_events_append_and_page() {
    let (s, st) = seeded();
    let id = &st.sessions[0].id;
    let events: Vec<AgentEventRecord> = (0..5)
        .map(|i| AgentEventRecord {
            seq: i,
            at: now() + Duration::seconds(i as i64),
            event: TranscriptEvent::AssistantText {
                text: format!("step {i}"),
            },
        })
        .collect();
    for e in &events {
        s.append_session_event(id, e).unwrap();
    }
    assert_eq!(s.session_events(id, None, 100).unwrap(), events);
    assert_eq!(s.session_events(id, Some(2), 100).unwrap(), events[3..]);
    assert_eq!(s.session_events(id, None, 2).unwrap(), events[..2]);
    assert!(
        s.append_session_event(&SessionId::from("ses_missing"), &events[0])
            .is_err()
    );
}

#[test]
fn board_load_matches_the_sample_snapshot() {
    let (s, st) = seeded();
    let data = s.load_board(true).unwrap();
    let ours = data.source().snapshot(&BoardFilter {
        include_closed: true,
        ..Default::default()
    });
    let theirs = st.board(&BoardFilter {
        include_closed: true,
        ..Default::default()
    });
    assert_eq!(ours, theirs);

    let open = s.load_board(false).unwrap();
    assert!(open.rows.iter().all(Row::is_open));
    assert!(
        open.tasks
            .iter()
            .all(|t| open.rows.iter().any(|r| r.id == t.row_id))
    );
}

#[test]
fn async_api_delegates() {
    futures::executor::block_on(async_api_delegates_inner());
}

async fn async_api_delegates_inner() {
    let (s, st) = seeded();
    let api: &dyn StoreApi = &s;
    let board = api.board(&BoardFilter::default()).await.unwrap();
    assert!(!board.is_empty());
    assert!(board.iter().all(|(r, _)| r.is_open()));
    assert!(api.mark_event_seen("k1").await.unwrap());
    assert!(!api.mark_event_seen("k1").await.unwrap());
    let hits = api.search(&q(&st.rows[0].title)).await.unwrap();
    assert!(!hits.is_empty());
}

// ---- Personal tables ----

#[test]
fn todos_reminders_and_links_round_trip() {
    let (s, st) = seeded();
    for t in &st.todos {
        assert_eq!(s.todo(&t.id).unwrap().as_ref(), Some(t));
    }
    for r in &st.reminders {
        assert_eq!(s.reminder(&r.id).unwrap().as_ref(), Some(r));
        assert!(s.reminders_for_todo(&r.todo_id).unwrap().contains(r));
    }

    let row = EntityRef::Row(st.rows[0].id.clone());
    let mut t = todo("Chase review", "ask Sam");
    t.links = vec![row.clone()];
    s.upsert_todo(&t).unwrap();
    assert_eq!(
        s.links_from(&EntityRef::Todo(t.id.clone())).unwrap(),
        vec![row.clone()]
    );
    assert!(
        s.links_to(&row)
            .unwrap()
            .contains(&EntityRef::Todo(t.id.clone()))
    );
    let linked = s
        .todos(&TodoFilter {
            linked_to: Some(row.clone()),
            include_done: true,
            ..Default::default()
        })
        .unwrap();
    assert!(linked.iter().any(|v| v.todo == t));

    t.links.clear();
    s.upsert_todo(&t).unwrap();
    assert!(
        s.links_from(&EntityRef::Todo(t.id.clone()))
            .unwrap()
            .is_empty()
    );

    let rem = Reminder {
        id: ReminderId::new(),
        todo_id: t.id.clone(),
        when: ReminderWhen::BeforeDue { minutes: 15 },
        fired_at: None,
        snoozed_until: None,
    };
    s.upsert_reminder(&rem).unwrap();
    let (todos, pending) = s.pending_reminders().unwrap();
    assert!(pending.contains(&rem));
    assert!(todos.contains(&t));
    assert!(s.delete_todo(&t.id).unwrap());
    assert_eq!(s.reminder(&rem.id).unwrap(), None);
}

#[test]
fn todo_filter_hides_done_and_matches_text() {
    let s = store();
    let open = todo("Buy milk", "");
    let mut done = todo("Send KPIs", "spreadsheet");
    done.done_at = Some(now());
    s.upsert_todo(&open).unwrap();
    s.upsert_todo(&done).unwrap();
    let all =
        |f: TodoFilter| -> Vec<Todo> { s.todos(&f).unwrap().into_iter().map(|v| v.todo).collect() };
    assert_eq!(all(TodoFilter::default()), vec![open.clone()]);
    assert_eq!(
        all(TodoFilter {
            include_done: true,
            ..Default::default()
        }),
        vec![open.clone(), done.clone()]
    );
    assert_eq!(
        all(TodoFilter {
            include_done: true,
            text: Some("SPREAD".into()),
            ..Default::default()
        }),
        vec![done]
    );
}

#[test]
fn generic_links_are_idempotent() {
    let s = store();
    let row = EntityRef::Row("row_1".into());
    let wi = EntityRef::WorkItem(sample::work_item(42));
    s.add_link(&row, &wi, now()).unwrap();
    s.add_link(&row, &wi, now()).unwrap();
    assert_eq!(s.links_from(&row).unwrap(), vec![wi.clone()]);
    assert_eq!(s.links_to(&wi).unwrap(), vec![row.clone()]);
    assert!(s.remove_link(&row, &wi).unwrap());
    assert!(s.links_from(&row).unwrap().is_empty());
}

#[test]
fn notifications_dedupe_and_update() {
    let (s, st) = seeded();
    let n = st.notifications[0].clone();
    assert_eq!(s.notification(&n.id).unwrap().as_ref(), Some(&n));
    assert_eq!(
        s.notification_by_key(&n.dedupe_key).unwrap().as_ref(),
        Some(&n)
    );

    let dup = Notification {
        id: NotificationId::new(),
        ..n.clone()
    };
    assert!(!s.add_notification(&dup).unwrap());
    assert_eq!(s.notification(&dup.id).unwrap(), None);

    let mut resolved = n.clone();
    resolved.read_at = Some(now());
    resolved.resolved_at = Some(now());
    s.upsert_notification(&resolved).unwrap();
    assert_eq!(s.notification(&n.id).unwrap(), Some(resolved.clone()));
    assert!(!s.notifications(false, 50).unwrap().contains(&resolved));
    assert!(s.notifications(true, 50).unwrap().contains(&resolved));
    assert!(s.delete_notification(&n.id).unwrap());
}

#[test]
fn events_are_seen_once() {
    let s = store();
    assert!(!s.event_seen("k").unwrap());
    assert!(s.mark_event_seen("k", now()).unwrap());
    assert!(!s.mark_event_seen("k", now()).unwrap());
    assert!(s.event_seen("k").unwrap());
}

#[test]
fn kv_round_trips_any_serde_value() {
    let s = store();
    let f = BoardFilter {
        blocked: true,
        ..Default::default()
    };
    assert_eq!(s.kv_get::<BoardFilter>("board.filter").unwrap(), None);
    s.kv_set("board.filter", &f).unwrap();
    assert_eq!(s.kv_get::<BoardFilter>("board.filter").unwrap(), Some(f));
    s.kv_delete("board.filter").unwrap();
    assert_eq!(s.kv_get::<BoardFilter>("board.filter").unwrap(), None);
}

// ---- Remote state ----

#[test]
fn remote_snapshots_and_details_round_trip() {
    let (s, st) = seeded();
    for p in &st.prs {
        assert_eq!(s.pr_snapshot(&p.pr).unwrap().as_ref(), Some(p));
    }
    assert_eq!(s.pr_snapshots().unwrap().len(), st.prs.len());
    for w in &st.work_items {
        assert_eq!(s.work_item_snapshot(&w.wi).unwrap().as_ref(), Some(w));
    }
    assert_eq!(s.work_item_snapshots().unwrap().len(), st.work_items.len());

    let pr = PrDetail {
        checks_cut: false,
        snapshot: st.prs[0].clone(),
        author: "sam".into(),
        body_md: "Adds the flux capacitor".into(),
        checks: vec![],
        threads: vec![],
        comments: vec![],
        labels: vec!["infra".into()],
        from_cache: false,
        fetched_at: None,
        size: None,
        team_reviewers: None,
    };
    s.put_pr_detail(&pr, now()).unwrap();
    assert_eq!(s.pr_detail(&pr.snapshot.pr).unwrap(), Some(pr.clone()));
    let hits = s.search(&q("flux"), now()).unwrap();
    assert_eq!(hits[0].target, EntityRef::Pr(pr.snapshot.pr.clone()));

    let wi = WorkItemDetail {
        snapshot: st.work_items[0].clone(),
        description_md: "Turnstile firmware".into(),
        acceptance_md: String::new(),
        comments: vec![],
        parent: None,
        children: vec![],
        from_cache: false,
        fetched_at: None,
        area: None,
        links: vec![],
        reason: None,
        repro_md: String::new(),
        system_info_md: String::new(),
        details: vec![],
    };
    s.put_work_item_detail(&wi, now()).unwrap();
    assert_eq!(
        s.work_item_detail(&wi.snapshot.wi).unwrap(),
        Some(wi.clone())
    );
    let hits = s.search(&q("turnstile"), now()).unwrap();
    assert_eq!(hits[0].kind, SearchKind::WorkItem);
}

#[test]
fn remote_hits_become_local_results() {
    let s = store();
    let hit = RemoteHit {
        provider: sample::github(),
        target: EntityRef::Pr(sample::pr(7777)),
        title: "Quokka telemetry".into(),
        subtitle: None,
        state: Some(RemoteState::Open),
        url: "https://github.com/o/r/pull/7777".into(),
    };
    s.put_remote_hit(&hit, now()).unwrap();
    assert_eq!(s.remote_hit(&hit.target).unwrap(), Some(hit.clone()));
    let hits = s.search(&q("quok"), now()).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].target, hit.target);
    let by_number = s.search(&q("#7777"), now()).unwrap();
    assert_eq!(by_number[0].target, hit.target);
}

// ---- Search ----

#[test]
fn search_finds_every_indexed_kind() {
    let (s, st) = seeded();
    let check = |text: &str, kind: SearchKind| {
        let hits = s
            .search(
                &SearchQuery {
                    text: text.into(),
                    kinds: vec![kind],
                    limit: 10,
                },
                now(),
            )
            .unwrap();
        assert!(!hits.is_empty(), "no {kind:?} hit for {text:?}");
        assert!(hits.iter().all(|h| h.kind == kind));
    };
    check(&st.rows[0].title, SearchKind::Row);
    check(&st.tasks[0].title, SearchKind::Task);
    check(&st.todos[0].title, SearchKind::Todo);
    check(&st.agents[0].name, SearchKind::Agent);
    check(&st.prs[0].title, SearchKind::Pr);
    check(&st.work_items[0].title, SearchKind::WorkItem);
    check(&st.artifacts[0].title, SearchKind::Artifact);
    check(&st.decisions[0].question, SearchKind::Decision);

    let agent = &st.agents[0];
    let hits = s.search(&q(&format!("@{}", agent.name)), now()).unwrap();
    assert_eq!(hits[0].target, agent_target(&agent.id));
}

#[test]
fn prefix_and_multi_word_search() {
    let s = store();
    let a = todo("Resolve merge conflict", "");
    let b = todo("Merge the release branch", "");
    let c = todo("Conflicting meetings", "calendar");
    for t in [&a, &b, &c] {
        s.upsert_todo(t).unwrap();
    }
    let hits = s.search(&q("merg conf"), now()).unwrap();
    assert_eq!(titles(&hits), vec!["Resolve merge conflict"]);
    let hits = s.search(&q("merg"), now()).unwrap();
    assert_eq!(hits.len(), 2);
    let hits = s.search(&q("\"merge conflict\""), now()).unwrap();
    assert_eq!(titles(&hits), vec!["Resolve merge conflict"]);
    let hits = s.search(&q("t: calendar"), now()).unwrap();
    assert_eq!(titles(&hits), vec!["Conflicting meetings"]);
}

#[test]
fn odd_input_never_errors() {
    let (s, _) = seeded();
    for text in [
        "\"",
        "*",
        "\"\"",
        "'",
        "(",
        ")",
        "a AND",
        "OR",
        "NOT x",
        "NEAR(a b)",
        "col:val",
        "^x",
        "-x",
        "a\"b",
        "%",
        "_",
        ">",
        "#",
        "@",
        "t:",
        "   ",
        "",
        "Ünïcödé",
        "🙂",
    ] {
        s.search(&q(text), now())
            .unwrap_or_else(|e| panic!("{text:?}: {e}"));
    }
}

#[test]
fn title_beats_body_and_open_beats_done() {
    let s = store();
    let in_body = todo("Weekly notes", "talk about zebra crossings");
    let in_title = todo("Zebra crossings", "weekly");
    s.upsert_todo(&in_body).unwrap();
    s.upsert_todo(&in_title).unwrap();
    let hits = s.search(&q("zebra"), now()).unwrap();
    assert_eq!(titles(&hits), vec!["Zebra crossings", "Weekly notes"]);
    assert!(hits[1].snippet.contains("zebra"));

    let open = todo("Llama report", "");
    let mut done = todo("Llama report", "");
    done.done_at = Some(now());
    s.upsert_todo(&done).unwrap();
    s.upsert_todo(&open).unwrap();
    let hits = s.search(&q("llama"), now()).unwrap();
    assert_eq!(hits[0].target, EntityRef::Todo(open.id));
}

#[test]
fn recently_visited_items_rank_higher() {
    let s = store();
    let a = todo("Alpaca budget", "");
    let b = todo("Alpaca budget", "");
    s.upsert_todo(&a).unwrap();
    s.upsert_todo(&b).unwrap();
    let target = EntityRef::Todo(b.id.clone());
    s.record_visit(&target, &b.title, None, now()).unwrap();
    let hits = s.search(&q("alpaca"), now()).unwrap();
    assert_eq!(hits[0].target, target);
    assert!(hits[0].score > hits[1].score);
}

#[test]
fn updates_and_deletes_reindex() {
    let s = store();
    let mut t = todo("Old name", "");
    s.upsert_todo(&t).unwrap();
    t.title = "New name".into();
    s.upsert_todo(&t).unwrap();
    assert!(s.search(&q("old"), now()).unwrap().is_empty());
    assert_eq!(s.search(&q("new"), now()).unwrap().len(), 1);
    s.delete_todo(&t.id).unwrap();
    assert!(s.search(&q("new"), now()).unwrap().is_empty());
}

#[test]
fn search_honours_limit_and_kinds() {
    let s = store();
    for i in 0..30 {
        s.upsert_todo(&todo(&format!("Gecko {i}"), "")).unwrap();
    }
    assert_eq!(s.search(&q("gecko"), now()).unwrap().len(), 20);
    let rows_only = SearchQuery {
        text: "gecko".into(),
        kinds: vec![SearchKind::Row],
        limit: 20,
    };
    assert!(s.search(&rows_only, now()).unwrap().is_empty());
    assert!(s.search(&q(">gecko"), now()).unwrap().is_empty());
}

#[test]
fn search_over_ten_thousand_items_is_fast() {
    let s = store();
    let words = [
        "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf",
    ];
    for i in 0..10_000 {
        let t = todo(
            &format!("{} {} item {i}", words[i % 7], words[(i / 7) % 7]),
            &format!("body text {} number {i}", words[(i / 49) % 7]),
        );
        s.upsert_todo(&t).unwrap();
    }
    let started = std::time::Instant::now();
    let hits = s.search(&q("alp brav"), now()).unwrap();
    let took = started.elapsed();
    assert_eq!(hits.len(), 20);
    // The 20 ms budget is for release builds; debug SQLite is several times slower.
    let budget = if cfg!(debug_assertions) { 200 } else { 20 };
    assert!(took.as_millis() < budget, "search took {took:?}");
}

// ---- History ----

fn at(secs: i64) -> DateTime<Utc> {
    now() + Duration::seconds(secs)
}

#[test]
fn visits_record_and_repeat_visits_merge() {
    let s = store();
    let row = EntityRef::Row("row_1".into());
    let first = s.record_visit(&row, "Row one", None, at(0)).unwrap();
    let again = s.record_visit(&row, "Row one", None, at(30)).unwrap();
    assert_eq!(first.id, again.id);
    let later = s
        .record_visit(&row, "Row one", Some("repo"), at(200))
        .unwrap();
    assert_ne!(first.id, later.id);

    let all = s.history(&HistoryFilter::default()).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0], later);
    assert_eq!(all[1].visited_at, at(30));
}

#[test]
fn history_filters_and_pages() {
    let s = store();
    let pr = EntityRef::Pr(sample::pr(5));
    let todo_ref = EntityRef::Todo("todo_1".into());
    for i in 0..10 {
        s.record_visit(&pr, "Fix login", Some("o/r"), at(i * 100))
            .unwrap();
        s.record_visit(&todo_ref, "Milk_100%", None, at(i * 100 + 50))
            .unwrap();
    }
    let prs = s
        .history(&HistoryFilter {
            kinds: vec![EntityKind::Pr],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(prs.len(), 10);
    assert!(prs.iter().all(|e| e.target == pr));

    let page1 = s
        .history(&HistoryFilter {
            limit: 4,
            ..Default::default()
        })
        .unwrap();
    let page2 = s
        .history(&HistoryFilter {
            limit: 4,
            before: Some(page1[3].visited_at),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page2.len(), 4);
    assert!(page2[0].visited_at < page1[3].visited_at);

    let text = |t: &str| {
        s.history(&HistoryFilter {
            text: Some(t.into()),
            ..Default::default()
        })
        .unwrap()
        .len()
    };
    assert_eq!(text("LOGIN"), 10);
    assert_eq!(text("o/r"), 10);
    assert_eq!(text("_100%"), 10);
    assert_eq!(text("%"), 10);
    assert_eq!(text("x%y"), 0);
}

#[test]
fn recent_is_distinct_newest_first_with_pins_on_top() {
    let (s, st) = seeded();
    let pr = st.prs[0].pr.clone();
    let a = EntityRef::Row("row_a".into());
    let b = EntityRef::Pr(pr.clone());
    let c = EntityRef::Todo("todo_c".into());
    s.record_visit(&a, "A", None, at(0)).unwrap();
    s.record_visit(&b, "B", None, at(100)).unwrap();
    s.record_visit(&c, "C", None, at(200)).unwrap();
    s.record_visit(&a, "A", None, at(300)).unwrap();

    let recent = s.recent(15).unwrap();
    let targets: Vec<&EntityRef> = recent.iter().map(|r| &r.target).collect();
    assert_eq!(targets, vec![&a, &c, &b]);
    assert_eq!(recent[2].state, Some(st.prs[0].remote_state()));

    s.set_pinned(&b, true, at(400)).unwrap();
    let recent = s.recent(1).unwrap();
    assert_eq!(recent.len(), 2);
    assert!(recent[0].pinned && recent[0].target == b && recent[0].title == "B");
    assert_eq!(recent[1].target, a);

    // Clearing keeps pinned items, and they stay in Recent.
    s.clear_history(None).unwrap();
    let recent = s.recent(15).unwrap();
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].target, b);
    assert_eq!(s.history(&HistoryFilter::default()).unwrap().len(), 1);

    s.set_pinned(&b, false, at(500)).unwrap();
    assert!(s.recent(15).unwrap().iter().all(|r| !r.pinned));
}

#[test]
fn clear_history_before_a_date() {
    let s = store();
    let a = EntityRef::Row("row_a".into());
    s.record_visit(&a, "A", None, at(0)).unwrap();
    s.record_visit(&a, "A", None, at(1000)).unwrap();
    assert_eq!(s.clear_history(Some(at(500))).unwrap(), 1);
    assert_eq!(s.history(&HistoryFilter::default()).unwrap().len(), 1);
}

// ---- HTTP cache and upkeep ----

#[test]
fn images_in_the_cache_are_capped_least_recently_used_first() {
    let s = store();
    let img = |n: usize| CacheEntry {
        etag: None,
        last_modified: None,
        body: vec![0; n],
        fetched_at: Utc::now(),
    };
    let key = |k: &str| format!("{}{k}", pabrica_store::IMAGE_KEY_PREFIX);
    s.cache_put("api body", &img(500)).unwrap();
    s.cache_put_capped(&key("a"), &img(40), 100).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    s.cache_put_capped(&key("b"), &img(40), 100).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    // Reading `a` makes `b` the least recently used.
    assert!(s.cache_get(&key("a")).unwrap().is_some());
    std::thread::sleep(std::time::Duration::from_millis(5));
    s.cache_put_capped(&key("c"), &img(40), 100).unwrap();
    assert!(s.cache_get(&key("b")).unwrap().is_none(), "b went first");
    assert!(s.cache_get(&key("a")).unwrap().is_some());
    assert!(s.cache_get(&key("c")).unwrap().is_some());
    assert!(
        s.cache_get("api body").unwrap().is_some(),
        "API bodies are not counted"
    );
}

#[test]
fn http_cache_hit_and_miss() {
    let s = store();
    let cache: &dyn HttpCache = &s;
    assert_eq!(cache.get("https://api.github.com/x"), None);
    let entry = CacheEntry {
        etag: Some("W/\"abc\"".into()),
        last_modified: Some("Wed, 16 Dec 2026 09:00:00 GMT".into()),
        body: b"{\"ok\":true}".to_vec(),
        fetched_at: Utc::now(),
    };
    cache.put("https://api.github.com/x", entry.clone());
    assert_eq!(cache.get("https://api.github.com/x"), Some(entry.clone()));

    let newer = CacheEntry {
        etag: None,
        body: vec![0, 159, 146, 150],
        ..entry
    };
    cache.put("https://api.github.com/x", newer.clone());
    assert_eq!(cache.get("https://api.github.com/x"), Some(newer));
    assert!(s.cache_delete("https://api.github.com/x").unwrap());
    assert_eq!(cache.get("https://api.github.com/x"), None);
}

#[test]
fn prune_drops_old_cache_transcripts_and_history() {
    let (s, st) = seeded();
    s.cache_put(
        "k",
        &CacheEntry {
            etag: None,
            last_modified: None,
            body: vec![],
            fetched_at: Utc::now(),
        },
    )
    .unwrap();

    // A closed row whose session has an old event.
    let mut row = st.rows[0].clone();
    row.state = RowState::Closed;
    s.upsert_row(&row).unwrap();
    let task = s.tasks_for_row(&row.id).unwrap().remove(0);
    let ses = Session {
        id: SessionId::new(),
        task_id: Some(task.id.clone()),
        ..st.sessions[0].clone()
    };
    s.upsert_session(&ses).unwrap();
    let old = AgentEventRecord {
        seq: 0,
        at: Utc::now() - Duration::days(100),
        event: TranscriptEvent::Exited { code: Some(0) },
    };
    s.append_session_event(&ses.id, &old).unwrap();

    let a = EntityRef::Row("row_a".into());
    let pinned = EntityRef::Row("row_p".into());
    s.record_visit(&a, "A", None, Utc::now() - Duration::days(200))
        .unwrap();
    s.record_visit(&pinned, "P", None, Utc::now() - Duration::days(200))
        .unwrap();
    s.set_pinned(&pinned, true, Utc::now()).unwrap();

    // Old notifications: the read one goes, the unread one stays.
    let old = |key: &str, read: bool| Notification {
        id: NotificationId::new(),
        dedupe_key: key.into(),
        created_at: Utc::now() - Duration::days(100),
        read_at: read.then(Utc::now),
        resolved_at: None,
        ..st.notifications[0].clone()
    };
    let (read, unread) = (old("old-read", true), old("old-unread", false));
    s.add_notification(&read).unwrap();
    s.add_notification(&unread).unwrap();

    let report = s.prune(&Retention::default(), Utc::now()).unwrap();
    assert_eq!(
        (report.session_events, report.history, report.http_cache),
        (1, 1, 0)
    );
    assert!(s.session_events(&ses.id, None, 10).unwrap().is_empty());
    assert_eq!(s.notification(&read.id).unwrap(), None);
    assert!(s.notification(&unread.id).unwrap().is_some());

    // Everything is "old" from a year ahead, except the pinned visit.
    let report = s
        .prune(&Retention::default(), Utc::now() + Duration::days(365))
        .unwrap();
    assert_eq!((report.http_cache, report.history), (1, 0));
    assert_eq!(s.history(&HistoryFilter::default()).unwrap().len(), 1);
}
