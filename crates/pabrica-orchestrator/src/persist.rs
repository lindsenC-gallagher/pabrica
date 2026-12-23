//! The engine's narrow view of the database, so it does not depend on the store's full API.

use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;
use pabrica_core::*;

#[derive(Debug, thiserror::Error)]
#[error("store failed: {0}")]
pub struct PersistError(pub String);

/// Everything the engine keeps between runs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loaded {
    pub rows: Vec<Row>,
    pub tasks: Vec<Task>,
    pub sessions: Vec<Session>,
    pub artifacts: Vec<Artifact>,
    pub decisions: Vec<Decision>,
    pub todos: Vec<Todo>,
    pub reminders: Vec<Reminder>,
    pub history: Vec<HistoryEntry>,
    /// Task status changes, oldest first.
    pub task_status: Vec<TaskStatusChange>,
    pub notifications: Vec<Notification>,
    pub prs: Vec<PrSnapshot>,
    pub work_items: Vec<WorkItemSnapshot>,
    /// Small state: pins, pause, do-not-disturb.
    pub kv: BTreeMap<String, serde_json::Value>,
    /// Ask Claude chats with their messages.
    pub chats: Vec<StoredChat>,
}

/// One write. The engine batches them after each message it handles.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Row(Row),
    Task(Task),
    Session(Session),
    Artifact(Artifact),
    Decision(Decision),
    Todo(Todo),
    DeleteTodo(TodoId),
    Reminder(Reminder),
    DeleteReminder(ReminderId),
    History(HistoryEntry),
    /// History before `before` (all when `None`), except entries for `keep`.
    ClearHistory {
        before: Option<Timestamp>,
        keep: Vec<EntityRef>,
    },
    Notification(Notification),
    DeleteNotification(NotificationId),
    Pr(PrSnapshot),
    /// The PRs polled from now on: what polls saw of any other one is not needed any more.
    PolledPrs(Vec<PrRef>),
    WorkItem(WorkItemSnapshot),
    Kv(String, serde_json::Value),
    Transcript(SessionId, AgentEventRecord),
    Chat(Box<StoredChat>),
    DeleteChat(ChatId),
    /// One model's use in one turn (U3).
    Usage(UsageRecord),
    /// A task moved between statuses.
    TaskStatus(TaskStatusChange),
    /// One line of the action log.
    Action(ActionRecord),
}

/// A chat as saved: what the UI shows, plus the Claude session to resume.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StoredChat {
    pub detail: ChatDetail,
    #[serde(default)]
    pub claude_session_id: Option<String>,
    /// A summary of the chat so far, sent first when a full context forced a fresh session.
    #[serde(default)]
    pub seed: Option<String>,
    /// The answer being written, so one cut off by a crash or shutdown is marked at the next start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answering: Option<MessageId>,
}

#[async_trait]
pub trait EngineStore: Send + Sync {
    async fn load(&self) -> Result<Loaded, PersistError>;
    async fn apply(&self, changes: Vec<Change>) -> Result<(), PersistError>;
    async fn transcript(
        &self,
        session: &SessionId,
        after: Option<u64>,
    ) -> Result<Vec<AgentEventRecord>, PersistError>;
    /// `None` when the store has no index; the engine then searches its own state.
    async fn search(&self, q: &SearchQuery) -> Result<Option<Vec<SearchHit>>, PersistError>;
    /// Drops cached provider responses; a store without a cache has nothing to do.
    async fn clear_http_cache(&self) -> Result<(), PersistError> {
        Ok(())
    }
    /// Backs up the database and `config_dir` into `data_dir/backups/<today>` now.
    async fn backup_now(
        &self,
        _data_dir: std::path::PathBuf,
        _config_dir: std::path::PathBuf,
        _today: chrono::NaiveDate,
    ) -> Result<(), PersistError> {
        Err(PersistError(
            "this store keeps no database to back up".into(),
        ))
    }
    /// Usage records at or after `since` (all when `None`).
    async fn usage(&self, since: Option<Timestamp>) -> Result<Vec<UsageRecord>, PersistError>;
    /// The action log, newest first; a store without one has none.
    async fn actions(&self, _f: &ActionFilter) -> Result<Vec<ActionRecord>, PersistError> {
        Ok(Vec::new())
    }
    /// Deletes data past its retention; a store that keeps nothing old has nothing to do.
    async fn prune(
        &self,
        _data: &pabrica_config::DataConfig,
        _now: Timestamp,
    ) -> Result<(), PersistError> {
        Ok(())
    }
}

/// Keeps everything in memory. Used by tests, and by `main` until the SQLite store lands.
#[derive(Default)]
pub struct MemoryStore {
    inner: Mutex<(Loaded, BTreeMap<SessionId, Vec<AgentEventRecord>>)>,
    usage: Mutex<Vec<UsageRecord>>,
    actions: Mutex<Vec<ActionRecord>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> Loaded {
        self.lock().0.clone()
    }

    fn lock(
        &self,
    ) -> std::sync::MutexGuard<'_, (Loaded, BTreeMap<SessionId, Vec<AgentEventRecord>>)> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn upsert<T, K: PartialEq>(list: &mut Vec<T>, item: T, key: impl Fn(&T) -> K) {
    let k = key(&item);
    match list.iter_mut().find(|x| key(x) == k) {
        Some(slot) => *slot = item,
        None => list.push(item),
    }
}

#[async_trait]
impl EngineStore for MemoryStore {
    async fn load(&self) -> Result<Loaded, PersistError> {
        Ok(self.snapshot())
    }

    async fn apply(&self, changes: Vec<Change>) -> Result<(), PersistError> {
        let mut g = self.lock();
        let (s, transcripts) = &mut *g;
        for c in changes {
            match c {
                Change::Row(x) => upsert(&mut s.rows, x, |r| r.id.clone()),
                Change::Task(x) => upsert(&mut s.tasks, x, |r| r.id.clone()),
                Change::Session(x) => upsert(&mut s.sessions, x, |r| r.id.clone()),
                Change::Artifact(x) => upsert(&mut s.artifacts, x, |r| r.id.clone()),
                Change::Decision(x) => upsert(&mut s.decisions, x, |r| r.id.clone()),
                Change::Todo(x) => upsert(&mut s.todos, x, |r| r.id.clone()),
                Change::DeleteTodo(id) => s.todos.retain(|t| t.id != id),
                Change::Reminder(x) => upsert(&mut s.reminders, x, |r| r.id.clone()),
                Change::DeleteReminder(id) => s.reminders.retain(|t| t.id != id),
                Change::History(x) => upsert(&mut s.history, x, |r| r.id.clone()),
                Change::ClearHistory { before, keep } => s.history.retain(|h| {
                    keep.contains(&h.target) || before.is_some_and(|b| h.visited_at >= b)
                }),
                Change::Notification(x) => upsert(&mut s.notifications, x, |r| r.id.clone()),
                Change::DeleteNotification(id) => s.notifications.retain(|t| t.id != id),
                Change::Pr(x) => upsert(&mut s.prs, x, |r| r.pr.clone()),
                Change::PolledPrs(_) => {}
                Change::WorkItem(x) => upsert(&mut s.work_items, x, |r| r.wi.clone()),
                Change::Kv(k, v) => {
                    s.kv.insert(k, v);
                }
                Change::Transcript(id, ev) => transcripts.entry(id).or_default().push(ev),
                Change::Chat(c) => upsert(&mut s.chats, *c, |x| x.detail.chat.id.clone()),
                Change::DeleteChat(id) => s.chats.retain(|x| x.detail.chat.id != id),
                Change::Usage(r) => self.usage.lock().unwrap_or_else(|e| e.into_inner()).push(r),
                Change::TaskStatus(c) => s.task_status.push(c),
                Change::Action(mut a) => {
                    let mut all = self.actions.lock().unwrap_or_else(|e| e.into_inner());
                    a.id = all.len() as i64 + 1;
                    all.push(a);
                }
            }
        }
        Ok(())
    }

    async fn transcript(
        &self,
        session: &SessionId,
        after: Option<u64>,
    ) -> Result<Vec<AgentEventRecord>, PersistError> {
        Ok(self
            .lock()
            .1
            .get(session)
            .map(|v| {
                v.iter()
                    .filter(|e| after.is_none_or(|a| e.seq > a))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn search(&self, _q: &SearchQuery) -> Result<Option<Vec<SearchHit>>, PersistError> {
        Ok(None)
    }

    async fn usage(&self, since: Option<Timestamp>) -> Result<Vec<UsageRecord>, PersistError> {
        let all = self.usage.lock().unwrap_or_else(|e| e.into_inner());
        Ok(all
            .iter()
            .filter(|r| since.is_none_or(|s| r.at >= s))
            .cloned()
            .collect())
    }

    async fn actions(&self, f: &ActionFilter) -> Result<Vec<ActionRecord>, PersistError> {
        let all = self.actions.lock().unwrap_or_else(|e| e.into_inner());
        let found = all.iter().rev().filter(|a| f.matches(a)).cloned();
        Ok(match f.limit {
            0 => found.collect(),
            n => found.take(n as usize).collect(),
        })
    }
}
