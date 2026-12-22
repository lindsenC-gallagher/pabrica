//! `trash.restore`: every window delete comes back under the same ids (the undo toast).

use super::*;

async fn todos(h: &H) -> Vec<TodoView> {
    match h
        .call(Command::TodoList {
            filter: TodoFilter::default(),
        })
        .await
    {
        Reply::Todos(t) => t,
        r => panic!("{r:?}"),
    }
}

#[tokio::test]
async fn a_deleted_todo_comes_back_with_its_id_and_reminders() {
    let h = H::new();
    let at = t0() + chrono::Duration::hours(5);
    let id = match h
        .call(Command::TodoCreate(NewTodo {
            title: "Buy milk".into(),
            body_md: "two litres".into(),
            due_at: None,
            links: vec![],
            reminders: vec![ReminderWhen::At { at }],
        }))
        .await
    {
        Reply::Created { id } => TodoId::from(id.as_str()),
        r => panic!("{r:?}"),
    };
    let before = todos(&h).await;
    h.call(Command::TodoDelete { id: id.clone() }).await;
    assert!(todos(&h).await.is_empty());
    let item = Trashed::Todo { id: id.clone() };
    assert_eq!(
        h.call(Command::TrashRestore { item: item.clone() }).await,
        Reply::Ok
    );
    assert_eq!(todos(&h).await, before, "same id, body and reminder");
    // Twice is an error: it was taken out of the trash.
    assert!(h.engine.call(Command::TrashRestore { item }).await.is_err());
}

#[tokio::test]
async fn a_deleted_reminder_and_a_cleared_history_come_back() {
    let h = H::new();
    let id = match h
        .call(Command::TodoCreate(NewTodo {
            title: "KPIs".into(),
            body_md: String::new(),
            due_at: None,
            links: vec![],
            reminders: vec![ReminderWhen::At {
                at: t0() + chrono::Duration::hours(1),
            }],
        }))
        .await
    {
        Reply::Created { id } => TodoId::from(id.as_str()),
        r => panic!("{r:?}"),
    };
    let rid = todos(&h).await[0].reminders[0].id.clone();
    h.call(Command::ReminderDelete { id: rid.clone() }).await;
    assert!(todos(&h).await[0].reminders.is_empty());
    h.call(Command::TrashRestore {
        item: Trashed::Reminder { id: rid.clone() },
    })
    .await;
    assert_eq!(todos(&h).await[0].reminders[0].id, rid);

    h.call(Command::HistoryRecord {
        target: EntityRef::Todo(id),
    })
    .await;
    let list = || async {
        match h
            .call(Command::HistoryList {
                filter: HistoryFilter::default(),
            })
            .await
        {
            Reply::History(l) => l,
            r => panic!("{r:?}"),
        }
    };
    let before = list().await;
    assert_eq!(before.len(), 1);
    h.call(Command::HistoryClear { before: None }).await;
    assert!(list().await.is_empty());
    h.call(Command::TrashRestore {
        item: Trashed::History,
    })
    .await;
    assert_eq!(list().await, before);
}

#[tokio::test]
async fn a_dismissed_notification_comes_back_unread() {
    let h = H::new();
    h.call(Command::Notify {
        title: "Hello".into(),
        body: String::new(),
        target: None,
    })
    .await;
    let n = h.notifications().await[0].clone();
    assert!(n.read_at.is_none());
    h.call(Command::NotificationDismiss { id: n.id.clone() })
        .await;
    assert!(h.notifications().await[0].resolved_at.is_some());
    h.call(Command::TrashRestore {
        item: Trashed::Notification { id: n.id.clone() },
    })
    .await;
    assert_eq!(h.notifications().await[0], n);
}

#[tokio::test]
async fn a_removed_token_goes_back_and_a_dropped_one_cannot() {
    let h = H::new();
    let key = SecretKey("github:work".into());
    h.set_token("github:work", "t1").await;
    h.call(Command::SecretDelete { key: key.clone() }).await;
    assert_eq!(h.secrets.get(&key).unwrap(), None);
    let item = Trashed::Secret { key: key.clone() };
    assert_eq!(
        h.call(Command::TrashRestore { item: item.clone() }).await,
        Reply::Ok
    );
    assert_eq!(h.secrets.get(&key).unwrap().as_deref(), Some("t1"));

    h.call(Command::SecretDelete { key: key.clone() }).await;
    h.call(Command::TrashDrop { item: item.clone() }).await;
    assert!(h.engine.call(Command::TrashRestore { item }).await.is_err());
    assert_eq!(h.secrets.get(&key).unwrap(), None);
}

#[tokio::test]
async fn a_removed_token_is_gone_from_memory_after_two_minutes() {
    let h = H::new();
    let key = SecretKey("github:work".into());
    h.set_token("github:work", "t1").await;
    h.call(Command::SecretDelete { key: key.clone() }).await;
    h.clock.advance(chrono::Duration::seconds(121));
    let item = Trashed::Secret { key };
    assert!(h.engine.call(Command::TrashRestore { item }).await.is_err());
}

#[test]
fn trash_restore_and_drop_are_window_only() {
    for m in ["trash.restore", "trash.drop"] {
        let entry = Command::METHODS.iter().find(|x| x.name == m).unwrap();
        assert_eq!(entry.access, Access::WindowOnly, "{m}");
    }
}
