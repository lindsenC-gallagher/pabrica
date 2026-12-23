//! The engine's store port on S1's SQLite `Store`, and the PR snapshot store S3's poller uses.

use async_trait::async_trait;
use pabrica_core::*;
use pabrica_integrations::SnapshotStore;
use pabrica_integrations::ado::{SeenItem, WorkItemStore};
use pabrica_store::{Store, StoreError};

use crate::persist::{Change, EngineStore, Loaded, PersistError};
use crate::state::kv;

/// `Store` is synchronous, so every call runs on the blocking pool.
#[derive(Clone)]
pub struct SqliteEngineStore {
    store: Store,
    clock: std::sync::Arc<dyn crate::Clock>,
}

impl SqliteEngineStore {
    pub fn new(store: Store, clock: std::sync::Arc<dyn crate::Clock>) -> Self {
        Self { store, clock }
    }

    async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Store) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, PersistError> {
        let s = self.store.clone();
        tokio::task::spawn_blocking(move || f(&s))
            .await
            .map_err(|e| PersistError(e.to_string()))?
            .map_err(|e| PersistError(e.to_string()))
    }
}

fn load(s: &Store) -> Result<Loaded, StoreError> {
    let board = s.load_board(true)?;
    let mut sessions = board.sessions;
    for live in s.live_sessions()? {
        if !sessions.iter().any(|x| x.id == live.id) {
            sessions.push(live);
        }
    }
    let mut artifacts = Vec::new();
    let mut decisions = Vec::new();
    let mut task_status = Vec::new();
    for r in &board.rows {
        artifacts.extend(s.artifacts_for_row(&r.id)?);
        decisions.extend(s.decisions_for_row(&r.id)?);
        task_status.extend(s.task_status_for_row(&r.id)?);
    }
    let views = s.todos(&TodoFilter {
        include_done: true,
        ..Default::default()
    })?;
    let mut todos = Vec::new();
    let mut reminders = Vec::new();
    for v in views {
        todos.push(v.todo);
        reminders.extend(v.reminders);
    }
    let history = s.history(&HistoryFilter {
        limit: u32::MAX,
        ..Default::default()
    })?;
    let mut kvs = std::collections::BTreeMap::new();
    for key in [
        kv::PAUSED,
        kv::PINNED,
        kv::DND,
        kv::FOREIGN_PRS,
        kv::PENDING_PROMPTS,
        kv::SNOOZED_TASKS,
        kv::BOARD_FILTER,
        kv::YOLO_NUDGED,
        kv::REF_COUNTERS,
        kv::DEMO,
        crate::pagerduty::KV,
        crate::timesheet::KV,
    ] {
        if let Some(v) = s.kv_get::<serde_json::Value>(key)? {
            kvs.insert(key.to_owned(), v);
        }
    }
    Ok(Loaded {
        rows: board.rows,
        tasks: board.tasks,
        sessions,
        artifacts,
        decisions,
        todos,
        reminders,
        history,
        task_status,
        notifications: s.notifications(true, u32::MAX)?,
        prs: s.pr_snapshots()?,
        work_items: s.work_item_snapshots()?,
        kv: kvs,
        chats: load_chats(s)?,
    })
}

/// Chats live in kv: `chat:<id>` each, and `chats.index` lists the ids.
const CHAT_INDEX: &str = "chats.index";

fn chat_key(id: &ChatId) -> String {
    format!("chat:{id}")
}

fn load_chats(s: &Store) -> Result<Vec<crate::StoredChat>, StoreError> {
    let ids: Vec<ChatId> = s.kv_get(CHAT_INDEX)?.unwrap_or_default();
    let mut out = Vec::new();
    for id in ids {
        if let Some(c) = s.kv_get(&chat_key(&id))? {
            out.push(c);
        }
    }
    Ok(out)
}

fn save_chat(s: &Store, c: &crate::StoredChat) -> Result<(), StoreError> {
    let id = &c.detail.chat.id;
    s.kv_set(&chat_key(id), c)?;
    let mut ids: Vec<ChatId> = s.kv_get(CHAT_INDEX)?.unwrap_or_default();
    if !ids.contains(id) {
        ids.push(id.clone());
        s.kv_set(CHAT_INDEX, &ids)?;
    }
    Ok(())
}

fn delete_chat(s: &Store, id: &ChatId) -> Result<(), StoreError> {
    s.kv_delete(&chat_key(id))?;
    let mut ids: Vec<ChatId> = s.kv_get(CHAT_INDEX)?.unwrap_or_default();
    ids.retain(|x| x != id);
    s.kv_set(CHAT_INDEX, &ids)
}

fn apply(s: &Store, c: &Change) -> Result<(), StoreError> {
    match c {
        Change::Row(x) => s.upsert_row(x),
        Change::Task(x) => s.upsert_task(x),
        Change::Session(x) => s.upsert_session(x),
        Change::Artifact(x) => s.upsert_artifact(x),
        Change::Decision(x) => s.upsert_decision(x),
        Change::Todo(x) => s.upsert_todo(x),
        Change::DeleteTodo(id) => s.delete_todo(id).map(|_| ()),
        Change::Reminder(x) => s.upsert_reminder(x),
        Change::DeleteReminder(id) => s.delete_reminder(id).map(|_| ()),
        Change::History(h) => s
            .record_visit(&h.target, &h.title, h.subtitle.as_deref(), h.visited_at)
            .map(|_| ()),
        Change::ClearHistory { before, keep } => {
            // The store keeps pinned targets itself; make sure it knows them.
            for t in keep {
                s.set_pinned(t, true, chrono::Utc::now())?;
            }
            s.clear_history(*before).map(|_| ())
        }
        Change::Notification(n) => s.upsert_notification(n),
        Change::DeleteNotification(id) => s.delete_notification(id).map(|_| ()),
        Change::Pr(p) => s.put_pr_snapshot(p),
        Change::WorkItem(w) => s.put_work_item_snapshot(w),
        Change::Kv(k, v) => s.kv_set(k, v),
        Change::Transcript(id, ev) => s.append_session_event(id, ev),
        Change::Chat(c) => save_chat(s, c),
        Change::DeleteChat(id) => delete_chat(s, id),
        Change::Usage(r) => s.add_usage(r),
        Change::TaskStatus(c) => s.add_task_status(c),
        Change::Action(a) => s.add_action(a).map(|_| ()),
    }
}

#[async_trait]
impl EngineStore for SqliteEngineStore {
    async fn load(&self) -> Result<Loaded, PersistError> {
        self.blocking(load).await
    }

    async fn apply(&self, changes: Vec<Change>) -> Result<(), PersistError> {
        self.blocking(move |s| {
            // One transaction per flush; one bad write rolls back alone and the rest still land.
            let first = s.batch(|s| {
                let mut first: Option<StoreError> = None;
                for c in &changes {
                    if let Err(e) = apply(s, c) {
                        tracing::warn!("store write failed: {e}");
                        first.get_or_insert(e);
                    }
                }
                first
            })?;
            first.map_or(Ok(()), Err)
        })
        .await
    }

    async fn transcript(
        &self,
        session: &SessionId,
        after: Option<u64>,
    ) -> Result<Vec<AgentEventRecord>, PersistError> {
        let id = session.clone();
        self.blocking(move |s| s.session_events(&id, after, u32::MAX))
            .await
    }

    async fn search(&self, q: &SearchQuery) -> Result<Option<Vec<SearchHit>>, PersistError> {
        let (q, now) = (q.clone(), self.clock.now());
        self.blocking(move |s| s.search(&q, now)).await.map(Some)
    }

    async fn clear_http_cache(&self) -> Result<(), PersistError> {
        self.blocking(|s| s.cache_clear().map(|_| ())).await
    }

    async fn backup_now(
        &self,
        data_dir: std::path::PathBuf,
        config_dir: std::path::PathBuf,
        today: chrono::NaiveDate,
    ) -> Result<(), PersistError> {
        let s = self.store.clone();
        tokio::task::spawn_blocking(move || crate::backup::now(&s, &data_dir, &config_dir, today))
            .await
            .map_err(|e| PersistError(e.to_string()))?
            .map(|_| ())
            .map_err(|e| PersistError(format!("{e:#}")))
    }

    async fn usage(&self, since: Option<Timestamp>) -> Result<Vec<UsageRecord>, PersistError> {
        self.blocking(move |s| s.usage_since(since)).await
    }

    async fn actions(&self, f: &ActionFilter) -> Result<Vec<ActionRecord>, PersistError> {
        let f = f.clone();
        self.blocking(move |s| s.actions(&f)).await
    }

    async fn prune(
        &self,
        data: &pabrica_config::DataConfig,
        now: Timestamp,
    ) -> Result<(), PersistError> {
        let r = pabrica_store::Retention {
            http_cache_days: data.http_cache_days,
            session_events_days: data.session_events_days,
            history_days: data.history_retention_days,
            notifications_days: data.notifications_days,
        };
        let report = self.blocking(move |s| s.prune(&r, now)).await?;
        tracing::info!(?report, "pruned old data");
        Ok(())
    }
}

/// S3's poller keeps its last PR snapshots in the database.
#[derive(Clone)]
pub struct StoreSnapshots(pub Store);

impl SnapshotStore for StoreSnapshots {
    fn get(&self, pr: &PrRef) -> Option<PrSnapshot> {
        self.0.pr_snapshot(pr).ok().flatten()
    }

    fn put(&self, snap: &PrSnapshot) {
        if let Err(e) = self.0.put_pr_snapshot(snap) {
            tracing::warn!("could not save the snapshot of {}: {e}", snap.pr);
        }
    }

    fn history(&self, pr: &PrRef) -> Vec<String> {
        self.0
            .kv_get(&format!("claude.history:{pr}"))
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn add_history(&self, pr: &PrRef, keys: &[String]) {
        let mut all = self.history(pr);
        all.extend(
            keys.iter()
                .filter(|k| !all.contains(k))
                .cloned()
                .collect::<Vec<_>>(),
        );
        if let Err(e) = self.0.kv_set(&format!("claude.history:{pr}"), &all) {
            tracing::warn!("could not save the answered mentions of {pr}: {e}");
        }
    }
}

/// What ADO last showed of each work item, kept across restarts so polls diff correctly.
#[derive(Clone)]
pub struct StoreWorkItems(pub Store);

fn seen_key(wi: &WorkItemRef) -> String {
    format!("ado.seen:{wi}")
}

impl WorkItemStore for StoreWorkItems {
    fn get(&self, wi: &WorkItemRef) -> Option<SeenItem> {
        self.0.kv_get(&seen_key(wi)).ok().flatten()
    }

    fn put(&self, item: &SeenItem) {
        if let Err(e) = self.0.kv_set(&seen_key(&item.snapshot.wi), item) {
            tracing::warn!(
                "could not save what ADO showed of {}: {e}",
                item.snapshot.wi
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FakeClock;
    use std::sync::Arc;

    #[tokio::test]
    async fn round_trips_through_sqlite() {
        let clock = Arc::new(FakeClock::new(chrono::Utc::now()));
        let es = SqliteEngineStore::new(Store::open_in_memory().unwrap(), clock);
        let now = chrono::Utc::now();
        let row = Row {
            id: RowId::new(),
            kind: RowKind::Personal,
            title: "Groceries".into(),
            body_md: String::new(),
            state: RowState::Open,
            rank: 1,
            hold: false,
            yolo: false,
            parent: None,
            depends_on: vec![],
            repo: None,
            branch: None,
            pr: None,
            work_item: None,
            agent: None,
            created_at: now,
            closed_at: None,
            seq: 0,
        };
        let task = build_tasks(
            vec![NewTask::manual(row.id.clone(), "Milk")],
            &[],
            now,
            TaskId::new,
        )
        .remove(0);
        es.apply(vec![
            Change::Row(row.clone()),
            Change::Task(task.clone()),
            Change::Kv(kv::PAUSED.into(), true.into()),
        ])
        .await
        .unwrap();
        let l = es.load().await.unwrap();
        assert_eq!(l.rows, vec![row]);
        assert_eq!(l.tasks, vec![task]);
        assert_eq!(l.kv.get(kv::PAUSED), Some(&serde_json::Value::Bool(true)));
        let hits = es
            .search(&SearchQuery {
                text: "groc".into(),
                kinds: vec![],
                limit: 10,
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(hits.len(), 1);
    }

    #[tokio::test]
    async fn one_bad_write_rolls_back_alone_and_the_flush_still_commits() {
        let clock = Arc::new(FakeClock::new(chrono::Utc::now()));
        let es = SqliteEngineStore::new(Store::open_in_memory().unwrap(), clock);
        let now = chrono::Utc::now();
        let orphan = build_tasks(
            vec![NewTask::manual(RowId::new(), "No row")],
            &[],
            now,
            TaskId::new,
        )
        .remove(0);
        let r = es
            .apply(vec![
                Change::Kv(kv::PAUSED.into(), true.into()),
                Change::Task(orphan),
                Change::Kv(kv::FOREIGN_PRS.into(), serde_json::json!([])),
            ])
            .await;
        assert!(r.is_err());
        es.apply(vec![Change::Kv(
            kv::PENDING_PROMPTS.into(),
            serde_json::json!({}),
        )])
        .await
        .unwrap();
        let l = es.load().await.unwrap();
        assert!(l.tasks.is_empty());
        for k in [kv::PAUSED, kv::FOREIGN_PRS, kv::PENDING_PROMPTS] {
            assert!(l.kv.contains_key(k), "{k}");
        }
    }

    #[tokio::test]
    async fn every_key_the_state_reads_at_start_comes_back_from_the_database() {
        let clock = Arc::new(FakeClock::new(chrono::Utc::now()));
        let es = SqliteEngineStore::new(Store::open_in_memory().unwrap(), clock);
        let keys = [
            kv::PAUSED,
            kv::PINNED,
            kv::DND,
            kv::FOREIGN_PRS,
            kv::PENDING_PROMPTS,
            kv::SNOOZED_TASKS,
            kv::BOARD_FILTER,
            kv::YOLO_NUDGED,
            kv::REF_COUNTERS,
            kv::DEMO,
            crate::pagerduty::KV,
            crate::timesheet::KV,
        ];
        let saved = keys.map(|k| Change::Kv(k.into(), serde_json::json!({})));
        es.apply(saved.into()).await.unwrap();
        let l = es.load().await.unwrap();
        for k in keys {
            assert!(l.kv.contains_key(k), "{k} is saved but not read at start");
        }
    }

    #[test]
    fn answered_mention_history_survives_in_the_database() {
        let store = Store::open_in_memory().unwrap();
        let pr = PrRef {
            provider: "github:github.com".into(),
            repo: "o/r".into(),
            number: 7,
        };
        StoreSnapshots(store.clone()).add_history(&pr, &["a".into(), "b".into()]);
        StoreSnapshots(store.clone()).add_history(&pr, &["b".into(), "c".into()]);
        assert_eq!(StoreSnapshots(store).history(&pr), ["a", "b", "c"]);
    }

    #[tokio::test]
    async fn clears_the_http_cache() {
        use pabrica_store::CacheEntry;
        let clock = Arc::new(FakeClock::new(chrono::Utc::now()));
        let store = Store::open_in_memory().unwrap();
        let entry = CacheEntry {
            etag: Some("e".into()),
            last_modified: None,
            body: b"{}".to_vec(),
            fetched_at: chrono::Utc::now(),
        };
        store.cache_put("a", &entry).unwrap();
        store.cache_put("b", &entry).unwrap();
        let es = SqliteEngineStore::new(store.clone(), clock);
        es.clear_http_cache().await.unwrap();
        assert_eq!(store.cache_get("a").unwrap(), None);
        assert_eq!(store.cache_get("b").unwrap(), None);
    }
}

#[cfg(test)]
mod chat_tests {
    use super::*;
    use crate::{FakeClock, StoredChat};
    use std::sync::Arc;

    #[tokio::test]
    async fn chats_round_trip_and_delete() {
        let clock = Arc::new(FakeClock::new(chrono::Utc::now()));
        let es = SqliteEngineStore::new(Store::open_in_memory().unwrap(), clock);
        let chat = |title: &str| StoredChat {
            detail: ChatDetail {
                chat: Chat {
                    id: ChatId::new(),
                    title: title.into(),
                    session: SessionId::new(),
                    allow_writes: false,
                    updated_at: chrono::Utc::now(),
                    subject: None,
                },
                messages: vec![],
            },
            claude_session_id: Some("c1".into()),
            seed: None,
            answering: None,
        };
        let (a, b) = (chat("a"), chat("b"));
        es.apply(vec![
            Change::Chat(Box::new(a.clone())),
            Change::Chat(Box::new(b.clone())),
            Change::Chat(Box::new(a.clone())),
        ])
        .await
        .unwrap();
        assert_eq!(es.load().await.unwrap().chats, vec![a.clone(), b.clone()]);
        es.apply(vec![Change::DeleteChat(a.detail.chat.id.clone())])
            .await
            .unwrap();
        assert_eq!(es.load().await.unwrap().chats, vec![b]);
    }
}
