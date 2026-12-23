//! Rows, tasks, agents, sessions, transcripts, artifacts and decisions. Owned by stream S1.

use pabrica_core::{
    Agent, AgentEventRecord, AgentId, Artifact, ArtifactId, BoardSource, Decision, DecisionId,
    EntityRef, PrRef, PrSnapshot, Row, RowId, SearchKind, Session, SessionId, Task, TaskId,
    TaskOrigin, WorkItemRef, WorkItemSnapshot,
};
use rusqlite::Connection;

use crate::search::{Doc, index, unindex};
use crate::sqlite::{ms, query_all, query_one, tag, to_json};
use crate::{Store, StoreError};

/// Everything the engine needs to draw the board, loaded in one go.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoardData {
    pub rows: Vec<Row>,
    pub tasks: Vec<Task>,
    pub agents: Vec<Agent>,
    pub sessions: Vec<Session>,
    pub prs: Vec<PrSnapshot>,
    pub work_items: Vec<WorkItemSnapshot>,
}

impl BoardData {
    pub fn source(&self) -> BoardSource<'_> {
        BoardSource {
            rows: &self.rows,
            tasks: &self.tasks,
            agents: &self.agents,
            sessions: &self.sessions,
            prs: &self.prs,
            work_items: &self.work_items,
            snoozed: Default::default(),
            paused: false,
            manual_kinds: &pabrica_core::NO_MANUAL_KINDS,
            in_place: Default::default(),
            retrying: Default::default(),
        }
    }
}

/// Search target for an agent. `EntityRef` has no agent variant yet.
pub fn agent_target(id: &AgentId) -> EntityRef {
    EntityRef::Url(format!("pabrica://agent/{id}"))
}

impl Store {
    // ---- Rows ----

    pub fn upsert_row(&self, row: &Row) -> Result<(), StoreError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO rows(id, kind, state, rank, parent, pr_key, work_item_key, created_at, data)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET kind = excluded.kind, state = excluded.state,
                   rank = excluded.rank, parent = excluded.parent, pr_key = excluded.pr_key,
                   work_item_key = excluded.work_item_key, created_at = excluded.created_at,
                   data = excluded.data",
                (
                    row.id.as_str(),
                    tag(&row.kind)?,
                    tag(&row.state)?,
                    row.rank,
                    row.parent.as_ref().map(RowId::as_str),
                    row.pr.as_ref().map(PrRef::to_string),
                    row.work_item.as_ref().map(WorkItemRef::to_string),
                    ms(row.created_at),
                    to_json(row)?,
                ),
            )?;
            tx.execute("DELETE FROM row_deps WHERE row_id = ?1", [row.id.as_str()])?;
            for dep in &row.depends_on {
                tx.execute(
                    "INSERT OR IGNORE INTO row_deps(row_id, depends_on) VALUES (?1, ?2)",
                    (row.id.as_str(), dep.as_str()),
                )?;
            }
            index(
                tx,
                &Doc {
                    kind: SearchKind::Row,
                    key: row.id.as_str(),
                    target: EntityRef::Row(row.id.clone()),
                    title: &row.title,
                    body: &row.body_md,
                    open: row.is_open(),
                },
            )
        })
    }

    pub fn row(&self, id: &RowId) -> Result<Option<Row>, StoreError> {
        self.read(|c| query_one(c, "SELECT data FROM rows WHERE id = ?1", [id.as_str()]))
    }

    /// Rows in board order (rank, then age).
    pub fn rows(&self, include_closed: bool) -> Result<Vec<Row>, StoreError> {
        self.read(|c| load_rows(c, include_closed))
    }

    pub fn row_by_pr(&self, pr: &PrRef) -> Result<Option<Row>, StoreError> {
        self.read(|c| {
            query_one(
                c,
                "SELECT data FROM rows WHERE pr_key = ?1 ORDER BY state = 'closed', created_at DESC",
                [pr.to_string()],
            )
        })
    }

    pub fn row_by_work_item(&self, wi: &WorkItemRef) -> Result<Option<Row>, StoreError> {
        self.read(|c| {
            query_one(
                c,
                "SELECT data FROM rows WHERE work_item_key = ?1
                 ORDER BY state = 'closed', created_at DESC",
                [wi.to_string()],
            )
        })
    }

    /// Rows split from `parent`, in board order.
    pub fn child_rows(&self, parent: &RowId) -> Result<Vec<Row>, StoreError> {
        self.read(|c| {
            query_all(
                c,
                "SELECT data FROM rows WHERE parent = ?1 ORDER BY rank, created_at",
                [parent.as_str()],
            )
        })
    }

    /// Rows that depend on `id`.
    pub fn dependent_rows(&self, id: &RowId) -> Result<Vec<RowId>, StoreError> {
        self.read(|c| {
            ids(
                c,
                "SELECT row_id FROM row_deps WHERE depends_on = ?1",
                id.as_str(),
            )
        })
    }

    /// Deletes the row with its tasks, artifacts and decisions.
    pub fn delete_row(&self, id: &RowId) -> Result<bool, StoreError> {
        self.write(|tx| {
            for (kind, sql) in [
                (SearchKind::Task, "SELECT id FROM tasks WHERE row_id = ?1"),
                (
                    SearchKind::Artifact,
                    "SELECT id FROM artifacts WHERE row_id = ?1",
                ),
                (
                    SearchKind::Decision,
                    "SELECT id FROM decisions WHERE row_id = ?1",
                ),
            ] {
                for child in ids::<String>(tx, sql, id.as_str())? {
                    unindex(tx, kind, &child)?;
                }
            }
            unindex(tx, SearchKind::Row, id.as_str())?;
            Ok(tx.execute("DELETE FROM rows WHERE id = ?1", [id.as_str()])? == 1)
        })
    }

    // ---- Tasks ----

    /// Fails if the task's row does not exist.
    pub fn upsert_task(&self, task: &Task) -> Result<(), StoreError> {
        let origin_key = match &task.origin {
            TaskOrigin::Event { key } => Some(key.as_str()),
            _ => None,
        };
        self.write(|tx| {
            tx.execute(
                "INSERT INTO tasks(id, row_id, status, assignee, session_id, origin_key, ord, created_at, data)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET row_id = excluded.row_id, status = excluded.status,
                   assignee = excluded.assignee, session_id = excluded.session_id,
                   origin_key = excluded.origin_key, ord = excluded.ord,
                   created_at = excluded.created_at, data = excluded.data",
                (
                    task.id.as_str(),
                    task.row_id.as_str(),
                    tag(&task.status)?,
                    task.assignee.as_ref().map(AgentId::as_str),
                    task.session.as_ref().map(SessionId::as_str),
                    origin_key,
                    task.order,
                    ms(task.created_at),
                    to_json(task)?,
                ),
            )?;
            tx.execute("DELETE FROM task_deps WHERE task_id = ?1", [task.id.as_str()])?;
            for dep in &task.depends_on {
                tx.execute(
                    "INSERT OR IGNORE INTO task_deps(task_id, depends_on) VALUES (?1, ?2)",
                    (task.id.as_str(), dep.as_str()),
                )?;
            }
            let body = format!("{} {}", task.kind.label(), task.body_md);
            index(
                tx,
                &Doc {
                    kind: SearchKind::Task,
                    key: task.id.as_str(),
                    target: EntityRef::Task(task.id.clone()),
                    title: &task.title,
                    body: &body,
                    open: task.is_open(),
                },
            )
        })
    }

    pub fn task(&self, id: &TaskId) -> Result<Option<Task>, StoreError> {
        self.read(|c| query_one(c, "SELECT data FROM tasks WHERE id = ?1", [id.as_str()]))
    }

    /// A row's tasks in pipeline order.
    pub fn tasks_for_row(&self, row: &RowId) -> Result<Vec<Task>, StoreError> {
        self.read(|c| {
            query_all(
                c,
                "SELECT data FROM tasks WHERE row_id = ?1 ORDER BY ord, created_at",
                [row.as_str()],
            )
        })
    }

    /// The task an integration event created, found by its dedupe key.
    pub fn task_by_event_key(&self, key: &str) -> Result<Option<Task>, StoreError> {
        self.read(|c| query_one(c, "SELECT data FROM tasks WHERE origin_key = ?1", [key]))
    }

    /// Tasks that depend on `id`.
    pub fn dependent_tasks(&self, id: &TaskId) -> Result<Vec<TaskId>, StoreError> {
        self.read(|c| {
            ids(
                c,
                "SELECT task_id FROM task_deps WHERE depends_on = ?1",
                id.as_str(),
            )
        })
    }

    pub fn delete_task(&self, id: &TaskId) -> Result<bool, StoreError> {
        self.write(|tx| {
            unindex(tx, SearchKind::Task, id.as_str())?;
            Ok(tx.execute("DELETE FROM tasks WHERE id = ?1", [id.as_str()])? == 1)
        })
    }

    // ---- Agents ----

    pub fn upsert_agent(&self, agent: &Agent) -> Result<(), StoreError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO agents(id, data) VALUES (?1, ?2)
                 ON CONFLICT(id) DO UPDATE SET data = excluded.data",
                (agent.id.as_str(), to_json(agent)?),
            )?;
            let body = format!("{} {}", agent.id, tag(&agent.role)?);
            index(
                tx,
                &Doc {
                    kind: SearchKind::Agent,
                    key: agent.id.as_str(),
                    target: agent_target(&agent.id),
                    title: &agent.name,
                    body: &body,
                    open: agent.enabled,
                },
            )
        })
    }

    pub fn agent(&self, id: &AgentId) -> Result<Option<Agent>, StoreError> {
        self.read(|c| query_one(c, "SELECT data FROM agents WHERE id = ?1", [id.as_str()]))
    }

    pub fn agents(&self) -> Result<Vec<Agent>, StoreError> {
        self.read(|c| query_all(c, "SELECT data FROM agents ORDER BY id", []))
    }

    pub fn delete_agent(&self, id: &AgentId) -> Result<bool, StoreError> {
        self.write(|tx| {
            unindex(tx, SearchKind::Agent, id.as_str())?;
            Ok(tx.execute("DELETE FROM agents WHERE id = ?1", [id.as_str()])? == 1)
        })
    }

    // ---- Sessions ----

    /// Saves the session, including its Claude session id, so it can resume after a restart.
    pub fn upsert_session(&self, s: &Session) -> Result<(), StoreError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO sessions(id, task_id, agent_id, claude_session_id, state, updated_at, data)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET task_id = excluded.task_id,
                   agent_id = excluded.agent_id, claude_session_id = excluded.claude_session_id,
                   state = excluded.state, updated_at = excluded.updated_at, data = excluded.data",
                (
                    s.id.as_str(),
                    s.task_id.as_ref().map(TaskId::as_str),
                    s.agent_id.as_str(),
                    s.claude_session_id.as_deref(),
                    tag(&s.state)?,
                    ms(s.updated_at),
                    to_json(s)?,
                ),
            )?;
            Ok(())
        })
    }

    pub fn session(&self, id: &SessionId) -> Result<Option<Session>, StoreError> {
        self.read(|c| query_one(c, "SELECT data FROM sessions WHERE id = ?1", [id.as_str()]))
    }

    pub fn sessions_for_task(&self, task: &TaskId) -> Result<Vec<Session>, StoreError> {
        self.read(|c| {
            query_all(
                c,
                "SELECT data FROM sessions WHERE task_id = ?1 ORDER BY updated_at",
                [task.as_str()],
            )
        })
    }

    /// Sessions not yet ended: what the engine resumes after a restart.
    pub fn live_sessions(&self) -> Result<Vec<Session>, StoreError> {
        self.read(|c| {
            query_all(
                c,
                "SELECT data FROM sessions WHERE state != 'ended' ORDER BY updated_at",
                [],
            )
        })
    }

    /// Fails if the session does not exist. A repeat `seq` replaces the event.
    pub fn append_session_event(
        &self,
        id: &SessionId,
        ev: &AgentEventRecord,
    ) -> Result<(), StoreError> {
        let seq = i64::try_from(ev.seq).map_err(|_| StoreError::Other("seq too large".into()))?;
        self.write(|tx| {
            tx.prepare_cached(
                "INSERT INTO session_events(session_id, seq, at, data) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(session_id, seq) DO UPDATE SET at = excluded.at, data = excluded.data",
            )?
            .execute((id.as_str(), seq, ms(ev.at), to_json(ev)?))?;
            Ok(())
        })
    }

    /// Transcript events after `after_seq`, oldest first, at most `limit`.
    pub fn session_events(
        &self,
        id: &SessionId,
        after_seq: Option<u64>,
        limit: u32,
    ) -> Result<Vec<AgentEventRecord>, StoreError> {
        let after = after_seq.map_or(-1, |s| i64::try_from(s).unwrap_or(i64::MAX));
        self.read(|c| {
            query_all(
                c,
                "SELECT data FROM session_events WHERE session_id = ?1 AND seq > ?2
                 ORDER BY seq LIMIT ?3",
                (id.as_str(), after, i64::from(limit)),
            )
        })
    }

    // ---- Artifacts and decisions ----

    pub fn upsert_artifact(&self, a: &Artifact) -> Result<(), StoreError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO artifacts(id, row_id, task_id, created_at, data) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(id) DO UPDATE SET row_id = excluded.row_id, task_id = excluded.task_id,
                   created_at = excluded.created_at, data = excluded.data",
                (
                    a.id.as_str(),
                    a.row_id.as_str(),
                    a.task_id.as_ref().map(TaskId::as_str),
                    ms(a.created_at),
                    to_json(a)?,
                ),
            )?;
            index(
                tx,
                &Doc {
                    kind: SearchKind::Artifact,
                    key: a.id.as_str(),
                    target: EntityRef::Row(a.row_id.clone()),
                    title: &a.title,
                    body: &a.content_md,
                    open: true,
                },
            )
        })
    }

    pub fn artifact(&self, id: &ArtifactId) -> Result<Option<Artifact>, StoreError> {
        self.read(|c| query_one(c, "SELECT data FROM artifacts WHERE id = ?1", [id.as_str()]))
    }

    pub fn artifacts_for_row(&self, row: &RowId) -> Result<Vec<Artifact>, StoreError> {
        self.read(|c| {
            query_all(
                c,
                "SELECT data FROM artifacts WHERE row_id = ?1 ORDER BY created_at",
                [row.as_str()],
            )
        })
    }

    pub fn artifacts_for_task(&self, task: &TaskId) -> Result<Vec<Artifact>, StoreError> {
        self.read(|c| {
            query_all(
                c,
                "SELECT data FROM artifacts WHERE task_id = ?1 ORDER BY created_at",
                [task.as_str()],
            )
        })
    }

    pub fn delete_artifact(&self, id: &ArtifactId) -> Result<bool, StoreError> {
        self.write(|tx| {
            unindex(tx, SearchKind::Artifact, id.as_str())?;
            Ok(tx.execute("DELETE FROM artifacts WHERE id = ?1", [id.as_str()])? == 1)
        })
    }

    pub fn upsert_decision(&self, d: &Decision) -> Result<(), StoreError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO decisions(id, row_id, at, data) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET row_id = excluded.row_id, at = excluded.at,
                   data = excluded.data",
                (d.id.as_str(), d.row_id.as_str(), ms(d.at), to_json(d)?),
            )?;
            let body = format!("{} {}", d.choice, d.why);
            index(
                tx,
                &Doc {
                    kind: SearchKind::Decision,
                    key: d.id.as_str(),
                    target: EntityRef::Row(d.row_id.clone()),
                    title: &d.question,
                    body: &body,
                    open: true,
                },
            )
        })
    }

    pub fn decision(&self, id: &DecisionId) -> Result<Option<Decision>, StoreError> {
        self.read(|c| query_one(c, "SELECT data FROM decisions WHERE id = ?1", [id.as_str()]))
    }

    pub fn decisions_for_row(&self, row: &RowId) -> Result<Vec<Decision>, StoreError> {
        self.read(|c| {
            query_all(
                c,
                "SELECT data FROM decisions WHERE row_id = ?1 ORDER BY at",
                [row.as_str()],
            )
        })
    }

    pub fn delete_decision(&self, id: &DecisionId) -> Result<bool, StoreError> {
        self.write(|tx| {
            unindex(tx, SearchKind::Decision, id.as_str())?;
            Ok(tx.execute("DELETE FROM decisions WHERE id = ?1", [id.as_str()])? == 1)
        })
    }

    // ---- The whole board ----

    /// Rows with their tasks, the roster, sessions of those tasks and cached remote state.
    pub fn load_board(&self, include_closed: bool) -> Result<BoardData, StoreError> {
        self.read(|c| {
            let closed = if include_closed { "" } else { " WHERE r.state = 'open'" };
            Ok(BoardData {
                rows: load_rows(c, include_closed)?,
                tasks: query_all(
                    c,
                    &format!(
                        "SELECT t.data FROM tasks t JOIN rows r ON r.id = t.row_id{closed}
                         ORDER BY r.rank, r.created_at, t.ord, t.created_at"
                    ),
                    [],
                )?,
                agents: query_all(c, "SELECT data FROM agents ORDER BY id", [])?,
                sessions: query_all(
                    c,
                    &format!(
                        "SELECT data FROM sessions WHERE id IN (SELECT t.session_id FROM tasks t
                         JOIN rows r ON r.id = t.row_id{closed})"
                    ),
                    [],
                )?,
                prs: query_all(
                    c,
                    &format!(
                        "SELECT data FROM pr_snapshots WHERE key IN (SELECT r.pr_key FROM rows r{closed})"
                    ),
                    [],
                )?,
                work_items: query_all(
                    c,
                    &format!(
                        "SELECT data FROM work_item_snapshots
                         WHERE key IN (SELECT r.work_item_key FROM rows r{closed})"
                    ),
                    [],
                )?,
            })
        })
    }
}

fn load_rows(c: &Connection, include_closed: bool) -> Result<Vec<Row>, StoreError> {
    let sql = if include_closed {
        "SELECT data FROM rows ORDER BY rank, created_at"
    } else {
        "SELECT data FROM rows WHERE state = 'open' ORDER BY rank, created_at"
    };
    query_all(c, sql, [])
}

fn ids<T: From<String>>(c: &Connection, sql: &str, key: &str) -> Result<Vec<T>, StoreError> {
    let mut st = c.prepare_cached(sql)?;
    let rows = st.query_map([key], |r| r.get::<_, String>(0))?;
    rows.map(|r| Ok(T::from(r?))).collect()
}
