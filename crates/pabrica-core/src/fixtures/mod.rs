//! Sample data and an in-memory `FakeEngine`, for UI work and tests before the real engine.
//!
//! Enabled with the `fixtures` feature.

mod examples;
pub mod sample;

use std::thread;

use chrono::Utc;

use crate::board::*;
use crate::history::*;
use crate::ids::*;
use crate::integration::*;
use crate::limits::*;
use crate::model::*;
use crate::notify::*;
use crate::protocol::*;
use crate::refs::*;
use crate::rules::*;
use crate::screen::*;
use crate::search::*;
use crate::todo::*;

pub use examples::examples;

/// Everything the fake engine holds. Public so tests can arrange and inspect it.
#[derive(Clone, Debug, PartialEq)]
pub struct FakeState {
    pub rows: Vec<Row>,
    pub tasks: Vec<Task>,
    pub agents: Vec<Agent>,
    pub sessions: Vec<Session>,
    pub artifacts: Vec<Artifact>,
    pub decisions: Vec<Decision>,
    pub todos: Vec<Todo>,
    pub reminders: Vec<Reminder>,
    pub history: Vec<HistoryEntry>,
    pub pinned: Vec<EntityRef>,
    pub notifications: Vec<Notification>,
    pub prs: Vec<PrSnapshot>,
    pub work_items: Vec<WorkItemSnapshot>,
    pub templates: PipelineTemplates,
    pub paused: bool,
    pub screen: Option<ScreenContext>,
    pub board_filter: BoardFilter,
    pub started_at: Timestamp,
    /// The open session terminals; nothing runs in them.
    pub terminals: Vec<(crate::TerminalId, SessionId)>,
    /// Notes that wait for a task's agent.
    pub notes: std::collections::HashMap<TaskId, String>,
}

impl FakeState {
    pub fn empty(now: Timestamp) -> Self {
        Self {
            rows: Vec::new(),
            tasks: Vec::new(),
            agents: sample::agents(),
            sessions: Vec::new(),
            artifacts: Vec::new(),
            decisions: Vec::new(),
            todos: Vec::new(),
            reminders: Vec::new(),
            history: Vec::new(),
            pinned: Vec::new(),
            notifications: Vec::new(),
            prs: Vec::new(),
            work_items: Vec::new(),
            templates: PipelineTemplates::default(),
            paused: false,
            screen: None,
            terminals: Vec::new(),
            notes: Default::default(),
            board_filter: BoardFilter::default(),
            started_at: now,
        }
    }

    /// The sample board: six rows covering every row kind and task status.
    pub fn sample() -> Self {
        let mut s = sample::state(Utc::now());
        crate::backfill_seqs(&mut s.rows, &mut s.tasks, (0, 0));
        s
    }

    fn source(&self) -> BoardSource<'_> {
        BoardSource {
            rows: &self.rows,
            tasks: &self.tasks,
            agents: &self.agents,
            sessions: &self.sessions,
            prs: &self.prs,
            work_items: &self.work_items,
            snoozed: Default::default(),
            paused: self.paused,
            manual_kinds: &crate::board::NO_MANUAL_KINDS,
            in_place: Default::default(),
            retrying: Default::default(),
        }
    }

    pub fn board(&self, filter: &BoardFilter) -> BoardSnapshot {
        self.source().snapshot(filter)
    }

    fn row(&self, id: &RowId) -> Result<&Row, EngineError> {
        self.rows
            .iter()
            .find(|r| &r.id == id)
            .ok_or_else(|| EngineError::not_found(format!("row {id}")))
    }

    fn row_mut(&mut self, id: &RowId) -> Result<&mut Row, EngineError> {
        self.rows
            .iter_mut()
            .find(|r| &r.id == id)
            .ok_or_else(|| EngineError::not_found(format!("row {id}")))
    }

    fn task_index(&self, id: &TaskId) -> Result<usize, EngineError> {
        self.tasks
            .iter()
            .position(|t| &t.id == id)
            .ok_or_else(|| EngineError::not_found(format!("task {id}")))
    }

    fn set_session(&mut self, id: &SessionId, to: SessionState) -> Result<(), EngineError> {
        let s = self.sessions.iter_mut().find(|s| s.id == *id);
        s.ok_or_else(|| EngineError::not_found(format!("session {id}")))?
            .state = to;
        Ok(())
    }

    /// As the engine: a task that moved on ends the session I had, and its terminal goes.
    fn end_mine(&mut self, task: &TaskId) -> Vec<Event> {
        let mine = (self.sessions.iter_mut())
            .find(|s| s.task_id.as_ref() == Some(task) && s.state == SessionState::Interactive);
        let Some(s) = mine else { return Vec::new() };
        s.state = SessionState::Ended;
        let at = self.terminals.iter().position(|(_, id)| *id == s.id);
        at.map(|i| self.terminals.remove(i).0)
            .map(|id| Event::TerminalExited { id, code: None })
            .into_iter()
            .collect()
    }

    fn todo_mut(&mut self, id: &TodoId) -> Result<&mut Todo, EngineError> {
        self.todos
            .iter_mut()
            .find(|t| &t.id == id)
            .ok_or_else(|| EngineError::not_found(format!("todo {id}")))
    }

    fn move_task(
        &mut self,
        id: &TaskId,
        to: TaskStatus,
        why: TransitionCause,
    ) -> Result<(), EngineError> {
        let i = self.task_index(id)?;
        self.tasks[i] = transition(&self.tasks[i], to, why)?;
        settle(&mut self.tasks);
        Ok(())
    }

    fn add_tasks(&mut self, new: Vec<NewTask>) -> Vec<TaskId> {
        let mut built = build_tasks(new, &self.tasks, Utc::now(), TaskId::new);
        let ids = built.iter().map(|t| t.id.clone()).collect();
        self.tasks.append(&mut built);
        settle(&mut self.tasks);
        ids
    }

    fn create_row(&mut self, new: NewRow) -> RowId {
        let rank = match &new.before {
            Some(b) => self.rows.iter().find(|r| &r.id == b).map_or(0, |r| r.rank),
            None => self.rows.iter().map(|r| r.rank).max().unwrap_or(0) + 1,
        };
        if new.before.is_some() {
            for r in self.rows.iter_mut().filter(|r| r.rank >= rank) {
                r.rank += 1;
            }
        }
        let row = Row {
            id: RowId::new(),
            kind: new.kind,
            title: new.title,
            body_md: new.body_md,
            state: RowState::Open,
            rank,
            hold: new.hold,
            yolo: new.yolo,
            parent: new.parent,
            depends_on: new.depends_on,
            repo: new.repo,
            branch: None,
            pr: new.pr,
            work_item: new.work_item,
            agent: None,
            created_at: Utc::now(),
            closed_at: None,
            seq: crate::next_seqs(&self.rows, &[]).0,
        };
        let id = row.id.clone();
        let tasks = pipeline_for(&row, &self.templates);
        self.rows.push(row);
        self.add_tasks(tasks);
        id
    }

    /// Answers one command. Commands that need real IO return `Unsupported`.
    pub fn handle(&mut self, cmd: Command) -> Result<(Reply, Vec<Event>), EngineError> {
        use Command::*;
        let board = |refs: Vec<EntityRef>| vec![Event::changed(Topic::Board, refs)];
        let now = Utc::now();
        let cmd = crate::resolve_short_refs(cmd, &self.rows, &self.tasks)?;
        crate::check_params(&cmd)?;
        Ok(match cmd {
            BoardGet { filter } => (Reply::Board(self.board(&filter)), vec![]),
            InboxGet => {
                let rows = self.board(&BoardFilter::default()).rows;
                (Reply::Inbox(crate::ghplus::inbox(&rows)), vec![])
            }
            InboxRows { prs } => {
                let board = self.board(&BoardFilter::default()).rows;
                let rows = board
                    .iter()
                    .filter_map(|r| crate::ghplus::InboxRow::from_board(r, &[]))
                    .filter(|r| prs.contains(&r.pr))
                    .collect();
                (Reply::InboxRows(rows), vec![])
            }
            // The demo shows this checkout's files.
            RowFolder { id } => {
                self.row(&id)?;
                let path = std::env::current_dir().unwrap_or_default();
                (
                    Reply::Folder {
                        path,
                        untrusted: false,
                    },
                    vec![],
                )
            }
            RowGet { id } => {
                let row = self.row(&id)?;
                let detail = RowDetail {
                    view: self.source().row_view(row),
                    roster: self.agents.clone(),
                    runs_in: None,
                    artifacts: self
                        .artifacts
                        .iter()
                        .filter(|a| a.row_id == id)
                        .cloned()
                        .collect(),
                    decisions: self
                        .decisions
                        .iter()
                        .filter(|d| d.row_id == id)
                        .cloned()
                        .collect(),
                    todos: self
                        .todos
                        .iter()
                        .filter(|t| t.links.contains(&EntityRef::Row(id.clone())))
                        .cloned()
                        .collect(),
                    children: self
                        .rows
                        .iter()
                        .filter(|r| r.parent.as_ref() == Some(&id))
                        .map(|r| r.id.clone())
                        .collect(),
                    history: Vec::new(),
                };
                (Reply::Row(Box::new(detail)), vec![])
            }
            RowCreate(new) => {
                let id = self.create_row(new);
                (
                    Reply::Created { id: id.0.clone() },
                    board(vec![EntityRef::Row(id)]),
                )
            }
            RowUpdate { id, patch } => {
                patch.apply(self.row_mut(&id)?);
                (Reply::Ok, board(vec![EntityRef::Row(id)]))
            }
            RowMove { id, before } => {
                self.row(&id)?;
                let mut order: Vec<RowId> = {
                    let mut rows: Vec<&Row> = self.rows.iter().filter(|r| r.id != id).collect();
                    rows.sort_by_key(|r| r.rank);
                    rows.into_iter().map(|r| r.id.clone()).collect()
                };
                let at = before
                    .as_ref()
                    .and_then(|b| order.iter().position(|r| r == b))
                    .unwrap_or(order.len());
                order.insert(at, id.clone());
                for (rank, rid) in order.iter().enumerate() {
                    self.row_mut(rid)?.rank = rank as i64 + 1;
                }
                (Reply::Ok, board(vec![EntityRef::Row(id)]))
            }
            RowClose { id } => {
                let row = self.row_mut(&id)?;
                row.state = RowState::Closed;
                row.closed_at = Some(now);
                for t in self
                    .tasks
                    .iter_mut()
                    .filter(|t| t.row_id == id && t.is_open())
                {
                    *t = transition(
                        t,
                        TaskStatus::Closed,
                        TransitionCause::Close {
                            resolution: Resolution::Cancelled,
                        },
                    )?;
                }
                (Reply::Ok, board(vec![EntityRef::Row(id)]))
            }
            RowReopen { id } => {
                let row = self.row_mut(&id)?;
                row.state = RowState::Open;
                row.closed_at = None;
                (Reply::Ok, board(vec![EntityRef::Row(id)]))
            }
            RowSplit { id } => {
                crate::check_row_open(self.row(&id)?)?;
                let mut t = NewTask::manual(id.clone(), "Split into rows");
                t.kind = TaskKind::Split;
                t.origin = TaskOrigin::Manual;
                let ids = self.add_tasks(vec![t]);
                (
                    Reply::Created {
                        id: ids.first().map(|i| i.0.clone()).unwrap_or_default(),
                    },
                    board(vec![EntityRef::Row(id)]),
                )
            }
            TaskGet { id } => {
                let task = self.tasks[self.task_index(&id)?].clone();
                let row = self.row(&task.row_id)?.clone();
                let session = task
                    .session
                    .as_ref()
                    .and_then(|s| self.sessions.iter().find(|x| &x.id == s))
                    .cloned();
                let artifacts = self
                    .artifacts
                    .iter()
                    .filter(|a| a.task_id.as_ref() == Some(&id))
                    .cloned()
                    .collect();
                let deps = self
                    .tasks
                    .iter()
                    .filter(|t| task.depends_on.contains(&t.id))
                    .cloned()
                    .collect();
                let detail = TaskDetail {
                    view: self.source().task_view(task),
                    row,
                    session,
                    artifacts,
                    deps,
                    roster: self.agents.clone(),
                    note_waits: self.notes.get(&id).cloned(),
                    runs_in: None,
                    merge_waits: None,
                    history: Vec::new(),
                    runs: self
                        .sessions
                        .iter()
                        .filter(|s| s.task_id.as_ref() == Some(&id))
                        .cloned()
                        .collect(),
                };
                (Reply::Task(Box::new(detail)), vec![])
            }
            TaskCreate(new) => {
                let row = new.row_id.clone();
                crate::check_row_open(self.row(&row)?)?;
                let ids = self.add_tasks(vec![new]);
                (
                    Reply::Created {
                        id: ids.first().map(|i| i.0.clone()).unwrap_or_default(),
                    },
                    board(vec![EntityRef::Row(row)]),
                )
            }
            TaskUpdate { id, patch } => {
                let i = self.task_index(&id)?;
                patch.apply(&mut self.tasks[i]);
                settle(&mut self.tasks);
                (Reply::Ok, board(vec![EntityRef::Task(id)]))
            }
            TaskDropNote { id } => {
                self.notes.remove(&id);
                (Reply::Ok, board(vec![EntityRef::Task(id)]))
            }
            TaskAssign { id, agent } => {
                let i = self.task_index(&id)?;
                check_assign(&self.tasks[i], agent.as_ref(), &self.agents)?;
                self.tasks[i].assignee = agent;
                settle(&mut self.tasks);
                (Reply::Ok, board(vec![EntityRef::Task(id)]))
            }
            // A plain version of the engine's drag: no agents to stop here.
            TaskMove { id, to } => {
                let i = self.task_index(&id)?;
                match check_move(&self.tasks[i], to)? {
                    MoveStep::Stay => {}
                    MoveStep::Close => {
                        let why = TransitionCause::Close {
                            resolution: Resolution::Done,
                        };
                        self.move_task(&id, TaskStatus::Closed, why)?;
                    }
                    MoveStep::Reopen => {
                        self.move_task(&id, TaskStatus::Waiting, TransitionCause::Reopen)?
                    }
                    MoveStep::Requeue => {
                        self.move_task(&id, TaskStatus::Waiting, TransitionCause::Requeue)?
                    }
                    MoveStep::Start { reopen } => {
                        if reopen {
                            self.move_task(&id, TaskStatus::Waiting, TransitionCause::Reopen)?;
                        }
                        let i = self.task_index(&id)?;
                        self.tasks[i].assignee = Some(AgentId::me());
                        let why = TransitionCause::Start { session: None };
                        self.move_task(&id, TaskStatus::InProgress, why)?;
                    }
                }
                let mut events = self.end_mine(&id);
                events.extend(board(vec![EntityRef::Task(id)]));
                (Reply::Ok, events)
            }
            PlanApprove { id, note } => {
                return self.handle(TaskTriage {
                    id,
                    fix: true,
                    note,
                });
            }
            TaskTriage { id, fix, note } => {
                // A plan or work item draft: approve or apply closes it, else it is dropped.
                let kind = self.tasks[self.task_index(&id)?].kind;
                let noted = kind == TaskKind::FillTfs && note.is_some();
                if !fix && (kind == TaskKind::Plan || noted) {
                    let i = self.task_index(&id)?;
                    self.tasks[i].assignee = None;
                    self.move_task(&id, TaskStatus::Waiting, TransitionCause::Requeue)?;
                } else if kind != TaskKind::TriageComment {
                    let resolution = match fix {
                        true => Resolution::Done,
                        false => Resolution::Cancelled,
                    };
                    let cause = TransitionCause::Close { resolution };
                    self.move_task(&id, TaskStatus::Closed, cause)?;
                } else if fix {
                    let i = self.task_index(&id)?;
                    self.tasks[i].kind = TaskKind::AddressComment;
                    self.tasks[i].assignee = None;
                    self.move_task(&id, TaskStatus::Waiting, TransitionCause::Requeue)?;
                } else {
                    let resolution = Resolution::Cancelled;
                    self.move_task(
                        &id,
                        TaskStatus::Closed,
                        TransitionCause::Close { resolution },
                    )?;
                }
                (Reply::Ok, board(vec![EntityRef::Task(id)]))
            }
            TaskClose { id, resolution, .. } => {
                self.move_task(
                    &id,
                    TaskStatus::Closed,
                    TransitionCause::Close { resolution },
                )?;
                let mut events = self.end_mine(&id);
                events.extend(board(vec![EntityRef::Task(id)]));
                (Reply::Ok, events)
            }
            TaskReopen { id, .. } => {
                self.move_task(&id, TaskStatus::Waiting, TransitionCause::Reopen)?;
                (Reply::Ok, board(vec![EntityRef::Task(id)]))
            }
            TaskComplete {
                id,
                summary,
                artifacts,
                verdict: None,
            } => {
                let row_id = self.tasks[self.task_index(&id)?].row_id.clone();
                self.move_task(
                    &id,
                    TaskStatus::Closed,
                    TransitionCause::Close {
                        resolution: Resolution::Done,
                    },
                )?;
                let summary_artifact = NewArtifact {
                    row_id: None,
                    task_id: None,
                    kind: ArtifactKind::Summary,
                    title: "Summary".into(),
                    content_md: summary,
                    path: None,
                };
                for a in std::iter::once(summary_artifact).chain(artifacts) {
                    self.artifacts.push(Artifact {
                        id: ArtifactId::new(),
                        row_id: row_id.clone(),
                        task_id: Some(id.clone()),
                        kind: a.kind,
                        title: a.title,
                        content_md: a.content_md,
                        path: a.path,
                        created_at: now,
                    });
                }
                (Reply::Ok, board(vec![EntityRef::Task(id)]))
            }
            TaskBlock {
                id,
                question,
                questions,
            } => {
                self.move_task(
                    &id,
                    TaskStatus::Blocked,
                    TransitionCause::Block {
                        reason: BlockReason::Question {
                            text: question,
                            questions,
                        },
                    },
                )?;
                (Reply::Ok, board(vec![EntityRef::Task(id)]))
            }
            // No Fix to send back to here: the fake just closes the check.
            TaskFail { id, .. } => {
                let done = Resolution::Done;
                let cause = TransitionCause::Close { resolution: done };
                self.move_task(&id, TaskStatus::Closed, cause)?;
                (Reply::Ok, board(vec![EntityRef::Task(id)]))
            }
            TaskReply { id, .. } => {
                let i = self.task_index(&id)?;
                crate::check_reply(&self.tasks[i])?;
                // A finished agent queues again; one that asked carries on.
                let to = if self.tasks[i].is_assigned_to_me() {
                    self.tasks[i].assignee = None;
                    (TaskStatus::Waiting, TransitionCause::Requeue)
                } else {
                    (TaskStatus::InProgress, TransitionCause::Resume)
                };
                match self.tasks[i].status {
                    TaskStatus::Blocked => self.move_task(&id, to.0, to.1)?,
                    TaskStatus::Closed => {
                        self.move_task(&id, TaskStatus::Waiting, TransitionCause::Reopen)?
                    }
                    _ => {}
                }
                (Reply::Ok, board(vec![EntityRef::Task(id)]))
            }
            // The fake has no agents: back to the queue is all a retry does.
            TaskRetry { id, .. } => {
                self.move_task(&id, TaskStatus::Waiting, TransitionCause::Requeue)?;
                (Reply::Ok, board(vec![EntityRef::Task(id)]))
            }
            TaskStart { id } => {
                self.move_task(
                    &id,
                    TaskStatus::InProgress,
                    TransitionCause::Start { session: None },
                )?;
                (Reply::Ok, board(vec![EntityRef::Task(id)]))
            }
            AgentList => (Reply::Agents(self.agents.clone()), vec![]),
            SessionList { task } => (
                Reply::Sessions(
                    self.sessions
                        .iter()
                        .filter(|s| task.is_none() || s.task_id == task)
                        .cloned()
                        .collect(),
                ),
                vec![],
            ),
            SessionTranscript { .. } => (Reply::Transcript(Vec::new()), vec![]),
            SessionStop { ids } => {
                let mut changed = Vec::new();
                for id in ids {
                    self.set_session(&id, SessionState::Interrupted)?;
                    let on = self.tasks.iter().find(|t| t.session.as_ref() == Some(&id));
                    if let Some(task) = on.map(|t| t.id.clone()) {
                        self.move_task(&task, TaskStatus::Waiting, TransitionCause::Requeue)?;
                        changed.push(EntityRef::Task(task));
                    }
                }
                (Reply::Ok, board(changed))
            }
            SessionHandBack { id } => {
                self.terminals.retain(|(_, s)| *s != id);
                self.set_session(&id, SessionState::Interrupted)?;
                (Reply::Ok, vec![])
            }
            TerminalOpen {
                target: crate::TerminalTarget::Session { id },
                ..
            } => {
                if self.terminals.iter().any(|(_, s)| *s == id) {
                    let m = "this session is already open in a terminal";
                    return Err(EngineError::new(ErrorCode::Conflict, m));
                }
                self.set_session(&id, SessionState::Interactive)?;
                let next = self.terminals.last().map_or(0, |(t, _)| t.0 + 1);
                self.terminals.push((crate::TerminalId(next), id));
                let id = crate::TerminalId(next);
                (Reply::Terminal { id }, vec![])
            }
            // A shell has no session, so its id is one no session terminal gets.
            TerminalOpen {
                target: crate::TerminalTarget::Shell { row },
                ..
            } => {
                self.row(&row)?;
                let id = crate::TerminalId(u64::MAX);
                (Reply::Terminal { id }, vec![])
            }
            TerminalInput { .. } | TerminalResize { .. } => (Reply::Ok, vec![]),
            TerminalClose { id } => {
                if let Some(i) = self.terminals.iter().position(|(t, _)| *t == id) {
                    let (_, session) = self.terminals.remove(i);
                    self.set_session(&session, SessionState::Interrupted)?;
                }
                (Reply::Ok, vec![])
            }
            ArtifactAdd(a) => {
                let row_id = match (&a.row_id, &a.task_id) {
                    (Some(r), _) => r.clone(),
                    (None, Some(t)) => self.tasks[self.task_index(t)?].row_id.clone(),
                    (None, None) => {
                        return Err(EngineError::new(
                            ErrorCode::InvalidParams,
                            "artifact.add needs row or task_id",
                        ));
                    }
                };
                let id = ArtifactId::new();
                self.artifacts.push(Artifact {
                    id: id.clone(),
                    row_id: row_id.clone(),
                    task_id: a.task_id,
                    kind: a.kind,
                    title: a.title,
                    content_md: a.content_md,
                    path: a.path,
                    created_at: now,
                });
                (
                    Reply::Created { id: id.0 },
                    board(vec![EntityRef::Row(row_id)]),
                )
            }
            ArtifactList { row } => (
                Reply::Artifacts(
                    self.artifacts
                        .iter()
                        .filter(|a| a.row_id == row)
                        .cloned()
                        .collect(),
                ),
                vec![],
            ),
            DecisionAdd(d) => {
                self.row(&d.row_id)?;
                let id = DecisionId::new();
                self.decisions.push(Decision {
                    id: id.clone(),
                    row_id: d.row_id.clone(),
                    question: d.question,
                    choice: d.choice,
                    why: d.why,
                    made_by: d.made_by.unwrap_or_else(AgentId::me),
                    at: now,
                    task_id: d.task_id,
                    yolo: d.yolo,
                });
                (
                    Reply::Created { id: id.0 },
                    board(vec![EntityRef::Row(d.row_id)]),
                )
            }
            DecisionList { row } => (
                Reply::Decisions(
                    self.decisions
                        .iter()
                        .filter(|d| d.row_id == row)
                        .cloned()
                        .collect(),
                ),
                vec![],
            ),
            DecisionReview { id, accept, note } => {
                let d = self
                    .decisions
                    .iter_mut()
                    .find(|d| d.id == id)
                    .ok_or_else(|| EngineError::not_found(id.0.clone()))?;
                d.yolo.review = Some(crate::DecisionReview {
                    accepted: accept,
                    note,
                    at: now,
                });
                let row = d.row_id.clone();
                (Reply::Ok, board(vec![EntityRef::Row(row)]))
            }
            TodoList { filter } => {
                let mut todos: Vec<&Todo> = self
                    .todos
                    .iter()
                    .filter(|t| filter.include_done || !t.is_done())
                    .filter(|t| {
                        filter
                            .text
                            .as_deref()
                            .is_none_or(|q| t.title.to_lowercase().contains(&q.to_lowercase()))
                    })
                    .filter(|t| {
                        filter
                            .linked_to
                            .as_ref()
                            .is_none_or(|l| t.links.contains(l))
                    })
                    .collect();
                todos.sort_by_key(|t| t.order);
                let views = todos
                    .into_iter()
                    .map(|t| TodoView {
                        todo: t.clone(),
                        reminders: self
                            .reminders
                            .iter()
                            .filter(|r| r.todo_id == t.id)
                            .cloned()
                            .collect(),
                    })
                    .collect();
                (Reply::Todos(views), vec![])
            }
            TodoCreate(new) => {
                let id = TodoId::new();
                let order = self.todos.iter().map(|t| t.order).max().unwrap_or(0) + 1;
                for when in new.reminders {
                    self.reminders.push(Reminder {
                        id: ReminderId::new(),
                        todo_id: id.clone(),
                        when,
                        fired_at: None,
                        snoozed_until: None,
                    });
                }
                self.todos.push(Todo {
                    id: id.clone(),
                    title: new.title,
                    body_md: new.body_md,
                    due_at: new.due_at,
                    done_at: None,
                    links: new.links,
                    order,
                    created_at: now,
                    updated_at: now,
                });
                (Reply::Created { id: id.0.clone() }, todo_changed(id))
            }
            TodoUpdate { id, patch } => {
                let t = self.todo_mut(&id)?;
                patch.apply(t);
                t.updated_at = now;
                (Reply::Ok, todo_changed(id))
            }
            TodoDone { id, done } => {
                let t = self.todo_mut(&id)?;
                t.done_at = done.then_some(now);
                t.updated_at = now;
                (Reply::Ok, todo_changed(id))
            }
            TodoDelete { id } => {
                self.todo_mut(&id)?;
                self.todos.retain(|t| t.id != id);
                self.reminders.retain(|r| r.todo_id != id);
                (Reply::Ok, todo_changed(id))
            }
            TodoPromote { id } => {
                let todo = self.todo_mut(&id)?.clone();
                let mut new = NewRow::new(RowKind::Personal, todo.title.clone());
                new.body_md = todo.body_md.clone();
                let row = self.create_row(new);
                self.todo_mut(&id)?.links.push(EntityRef::Row(row.clone()));
                let mut events = todo_changed(id);
                events.extend(board(vec![EntityRef::Row(row.clone())]));
                (Reply::RowCreated { id: row }, events)
            }
            ReminderSet { todo, when } => {
                let due = self.todo_mut(&todo)?.due_at;
                crate::check_reminder(&when, due)?;
                let id = ReminderId::new();
                self.reminders.push(Reminder {
                    id: id.clone(),
                    todo_id: todo.clone(),
                    when,
                    fired_at: None,
                    snoozed_until: None,
                });
                (Reply::Created { id: id.0 }, todo_changed(todo))
            }
            ReminderSnooze { id, until } => {
                let r = self
                    .reminders
                    .iter_mut()
                    .find(|r| r.id == id)
                    .ok_or_else(|| EngineError::not_found(format!("reminder {id}")))?;
                r.fired_at = None;
                r.snoozed_until = Some(until);
                let todo = r.todo_id.clone();
                (Reply::Ok, todo_changed(todo))
            }
            ReminderDelete { id } => {
                self.reminders.retain(|r| r.id != id);
                (Reply::Ok, vec![Event::changed(Topic::Todo, vec![])])
            }
            Search(q) => (Reply::SearchHits(self.search(&q)), vec![]),
            HistoryRecord { target } => {
                let title = self.title_of(&target);
                let recent = self
                    .history
                    .iter_mut()
                    .filter(|h| h.target == target)
                    .find(|h| (now - h.visited_at).num_seconds() < REVISIT_WINDOW_SECS);
                match recent {
                    Some(h) => h.visited_at = now,
                    None => self.history.push(HistoryEntry {
                        id: HistoryId::new(),
                        target: target.clone(),
                        title,
                        subtitle: None,
                        visited_at: now,
                    }),
                }
                (
                    Reply::Ok,
                    vec![Event::changed(Topic::History, vec![target])],
                )
            }
            HistoryList { filter } => {
                let mut list: Vec<HistoryEntry> = self
                    .history
                    .iter()
                    .filter(|h| filter.matches(h))
                    .cloned()
                    .collect();
                list.sort_by_key(|h| std::cmp::Reverse(h.visited_at));
                list.truncate(filter.limit as usize);
                (Reply::History(list), vec![])
            }
            HistoryRecent { limit } => (Reply::Recent(self.recent(limit)), vec![]),
            HistoryPin { target, pinned } => {
                self.pinned.retain(|p| p != &target);
                if pinned {
                    self.pinned.push(target.clone());
                }
                (
                    Reply::Ok,
                    vec![Event::changed(Topic::History, vec![target])],
                )
            }
            HistoryClear { before } => {
                self.history.retain(|h| {
                    self.pinned.contains(&h.target) || before.is_some_and(|b| h.visited_at >= b)
                });
                (Reply::Ok, vec![Event::changed(Topic::History, vec![])])
            }
            UsageSummary { range } => {
                let offset = *chrono::Local::now().offset();
                let mut s = crate::usage::summarize_usage(
                    &sample::usage(self.started_at),
                    range,
                    now,
                    offset,
                );
                for g in &mut s.by_row {
                    if let Ok(r) = self.row(&RowId::from(g.key.as_str())) {
                        g.label = r.title.clone();
                    }
                }
                (Reply::Usage(Box::new(s)), vec![])
            }
            OrchestratorStatus => (Reply::Orchestrator(self.orchestrator()), vec![]),
            OrchestratorPause | OrchestratorResume => {
                self.paused = matches!(cmd, OrchestratorPause);
                let state = self.orchestrator();
                (Reply::Ok, vec![Event::OrchestratorChanged { state }])
            }
            NotificationList { unread_only, limit } => {
                let mut list: Vec<Notification> = self
                    .notifications
                    .iter()
                    .filter(|n| !unread_only || n.read_at.is_none())
                    .cloned()
                    .collect();
                list.sort_by_key(|n| std::cmp::Reverse(n.created_at));
                list.truncate(limit as usize);
                (Reply::Notifications(list), vec![])
            }
            NotificationRead { ids } => {
                for n in self
                    .notifications
                    .iter_mut()
                    .filter(|n| ids.contains(&n.id))
                {
                    n.read_at = Some(now);
                }
                (Reply::Ok, vec![Event::NotificationsChanged])
            }
            NotificationDismiss { id } => {
                self.notifications.retain(|n| n.id != id);
                (Reply::Ok, vec![Event::NotificationsChanged])
            }
            Notify {
                title,
                body,
                target,
            } => {
                let n = Notification {
                    id: NotificationId::new(),
                    kind: NotificationKind::Custom,
                    level: Level::Action,
                    title,
                    body,
                    target,
                    actions: vec![],
                    dedupe_key: format!("custom:{}", now.timestamp_micros()),
                    created_at: now,
                    read_at: None,
                    resolved_at: None,
                };
                self.notifications.push(n.clone());
                let delivery = Delivery {
                    in_app: true,
                    os_toast: false,
                };
                (
                    Reply::Created { id: n.id.0.clone() },
                    vec![Event::Notified {
                        notification: Box::new(n),
                        delivery,
                    }],
                )
            }
            AppNavigate { route } => (Reply::Ok, vec![Event::Navigate { route }]),
            LogsSetView(view) => (
                Reply::Ok,
                vec![Event::LogsView {
                    view: Box::new(view),
                }],
            ),
            DevopsShowPod {
                context,
                namespace,
                name,
            } => (
                Reply::Ok,
                vec![Event::ShowPod {
                    context,
                    namespace,
                    name,
                }],
            ),
            AppAction { name } => (Reply::Ok, vec![Event::Action { name }]),
            AppFocus => (Reply::Ok, vec![Event::Focus]),
            AppScreen => (
                Reply::Screen(Box::new(
                    self.screen
                        .clone()
                        .unwrap_or_else(|| ScreenContext::page_only(Page::Board)),
                )),
                vec![],
            ),
            AppSetActions { .. } => (Reply::Ok, vec![]),
            // The server asks before it streams; the fake has no tokens to check.
            EventsSubscribe { .. } => (Reply::Ok, vec![]),
            AppScreenSet { context } => {
                self.screen = Some(context);
                (Reply::Ok, vec![])
            }
            AppBoardFilter => (Reply::BoardFilter(self.board_filter.clone()), vec![]),
            AppBoardFilterSet { filter } => {
                self.board_filter = filter;
                (Reply::Ok, vec![])
            }
            AppRepoRanking => {
                let now = self
                    .rows
                    .iter()
                    .map(|r| r.created_at)
                    .max()
                    .unwrap_or_default();
                (
                    Reply::RepoRanking(crate::rules::repo_ranking(&self.rows, now)),
                    vec![],
                )
            }
            WorkItemGet { wi, .. } => {
                let snap = self
                    .work_items
                    .iter()
                    .find(|w| w.wi == wi)
                    .ok_or_else(|| EngineError::not_found(format!("work item {}", wi.id)))?;
                let detail = sample::work_item_detail(snap.clone(), now);
                (Reply::WorkItem(Box::new(detail)), vec![])
            }
            ImageGet { url, .. } if url.starts_with(sample::IMAGE_BASE) => (
                Reply::Image {
                    content_type: Some("image/svg+xml".into()),
                    bytes: sample::IMAGE_SVG.as_bytes().to_vec(),
                },
                vec![],
            ),
            ImageGet { url, .. } => return Err(EngineError::not_found(url)),
            LspOpen { .. } => (
                Reply::LspStatus(LspStatus {
                    server: None,
                    note: Some("The sample board runs no language servers.".into()),
                }),
                vec![],
            ),
            LspChange { .. } | LspClose { .. } | LspStop { .. } => (Reply::Ok, vec![]),
            Version => (
                Reply::Version(VersionInfo {
                    version: env!("CARGO_PKG_VERSION").into(),
                    protocol: PROTOCOL_VERSION,
                }),
                vec![],
            ),
            // Sends nothing: answers with what it was asked, so the REST page has something to show.
            RestSend(q) => {
                let body =
                    serde_json::json!({ "file": q.file, "request": q.request, "env": q.env })
                        .to_string();
                let r = crate::rest::RestResponse {
                    status: 200,
                    headers: vec![("content-type".into(), "application/json".into())],
                    request_headers: vec![("accept".into(), "application/json".into())],
                    size: body.len() as u64,
                    body,
                    binary: false,
                    elapsed_ms: 12,
                    request: format!("request {}", q.request),
                    hidden: false,
                };
                (Reply::Rest(Box::new(r)), vec![])
            }
            ChatFor { target, .. } => (
                Reply::Chat(Box::new(crate::ChatDetail {
                    chat: crate::Chat {
                        id: ChatId::from(format!("chat-{}", target.key()).as_str()),
                        title: target.key(),
                        session: Default::default(),
                        allow_writes: false,
                        updated_at: now,
                        subject: Some(target),
                    },
                    messages: Vec::new(),
                })),
                vec![],
            ),
            other => return Err(EngineError::unsupported(other.method())),
        })
    }

    fn orchestrator(&self) -> OrchestratorState {
        let running = self
            .sessions
            .iter()
            .filter(|s| matches!(s.state, SessionState::Running | SessionState::Starting))
            .count() as u32;
        let active = self
            .rows
            .iter()
            .filter(|r| {
                self.tasks
                    .iter()
                    .any(|t| t.row_id == r.id && t.status == TaskStatus::InProgress)
            })
            .count() as u32;
        OrchestratorState {
            paused: self.paused,
            running_sessions: running,
            max_parallel_agents: 3,
            active_rows: active,
            max_active_rows: 2,
            // Over 80%, so `--fake` shows the usage banner.
            claude_limits: ClaudeLimits {
                five_hour: Some(LimitWindow {
                    used_pct: Some(42),
                    resets_at: Some(Utc::now() + chrono::Duration::hours(3)),
                    status: LimitStatus::Allowed,
                }),
                seven_day: Some(LimitWindow {
                    used_pct: Some(84),
                    resets_at: Some(Utc::now() + chrono::Duration::days(2)),
                    status: LimitStatus::AllowedWarning,
                }),
            },
            temp: vec![TempSession {
                label: "Ask Claude: what is blocked?".into(),
            }],
            idle_stopped: Default::default(),
        }
    }

    fn title_of(&self, target: &EntityRef) -> String {
        match target {
            EntityRef::Row(id) => self
                .rows
                .iter()
                .find(|r| &r.id == id)
                .map(|r| r.title.clone()),
            EntityRef::Task(id) => self
                .tasks
                .iter()
                .find(|t| &t.id == id)
                .map(|t| t.title.clone()),
            EntityRef::Todo(id) => self
                .todos
                .iter()
                .find(|t| &t.id == id)
                .map(|t| t.title.clone()),
            EntityRef::Pr(pr) => self
                .prs
                .iter()
                .find(|p| &p.pr == pr)
                .map(|p| format!("#{} {}", pr.number, p.title)),
            EntityRef::WorkItem(wi) => self
                .work_items
                .iter()
                .find(|w| &w.wi == wi)
                .map(|w| format!("{} {}", wi.id, w.title)),
            EntityRef::Url(u) => Some(u.clone()),
        }
        .unwrap_or_else(|| target.key())
    }

    fn recent(&self, limit: u32) -> Vec<RecentItem> {
        let mut entries: Vec<&HistoryEntry> = self.history.iter().collect();
        entries.sort_by_key(|h| std::cmp::Reverse(h.visited_at));
        let mut out: Vec<RecentItem> = Vec::new();
        for h in entries {
            if out.iter().any(|r| r.target == h.target) {
                continue;
            }
            out.push(RecentItem {
                target: h.target.clone(),
                title: h.title.clone(),
                state: match &h.target {
                    EntityRef::Pr(pr) => self
                        .prs
                        .iter()
                        .find(|p| &p.pr == pr)
                        .map(PrSnapshot::remote_state),
                    _ => None,
                },
                last_visited: h.visited_at,
                pinned: self.pinned.contains(&h.target),
            });
        }
        out.sort_by_key(|r| !r.pinned);
        out.truncate(limit as usize);
        out
    }

    fn search(&self, q: &SearchQuery) -> Vec<SearchHit> {
        let text = q.text.to_lowercase();
        let wants = |k: SearchKind| q.kinds.is_empty() || q.kinds.contains(&k);
        let hit = |target, kind, title: &str| SearchHit {
            target,
            kind,
            title: title.to_owned(),
            snippet: String::new(),
            score: 1.0,
        };
        let mut out: Vec<SearchHit> = crate::short_ref_hit(q, &self.rows, &self.tasks)
            .into_iter()
            .collect();
        if wants(SearchKind::Row) {
            out.extend(
                self.rows
                    .iter()
                    .filter(|r| r.title.to_lowercase().contains(&text))
                    .map(|r| hit(EntityRef::Row(r.id.clone()), SearchKind::Row, &r.title)),
            );
        }
        if wants(SearchKind::Task) {
            out.extend(
                self.tasks
                    .iter()
                    .filter(|t| t.title.to_lowercase().contains(&text))
                    .map(|t| hit(EntityRef::Task(t.id.clone()), SearchKind::Task, &t.title)),
            );
        }
        if wants(SearchKind::Todo) {
            out.extend(
                self.todos
                    .iter()
                    .filter(|t| t.title.to_lowercase().contains(&text))
                    .map(|t| hit(EntityRef::Todo(t.id.clone()), SearchKind::Todo, &t.title)),
            );
        }
        out.truncate(q.limit as usize);
        out
    }
}

fn todo_changed(id: TodoId) -> Vec<Event> {
    vec![Event::changed(Topic::Todo, vec![EntityRef::Todo(id)])]
}

/// An engine backed by [`FakeState`], running on its own thread. No IO.
pub struct FakeEngine;

impl FakeEngine {
    /// Starts with the sample board.
    pub fn start() -> EngineHandle {
        Self::start_with(FakeState::sample())
    }

    /// Starts with the given state. The thread ends when every handle is dropped.
    pub fn start_with(mut state: FakeState) -> EngineHandle {
        let (handle, inbox) = EngineHandle::channel();
        let spawned = thread::Builder::new()
            .name("pabrica-fake-engine".into())
            .spawn(move || {
                while let Ok(env) = inbox.requests.recv() {
                    if env.origin == crate::Origin::Socket && env.command.ui_only() {
                        let e = EngineError::new(ErrorCode::Forbidden, "only the app window");
                        let _ = env.reply.send(Err(e));
                        continue;
                    }
                    // As the engine: a terminal that a quit closes keeps its session.
                    if inbox.bus.is_stopping() {
                        state.terminals.clear();
                    }
                    let result = state.handle(env.command).map(|(reply, events)| {
                        for ev in events {
                            inbox.bus.publish(ev);
                        }
                        reply
                    });
                    let _ = env.reply.send(result);
                }
            });
        // If the thread cannot start, calls fail with `Stopped`, which callers already handle.
        drop(spawned);
        handle
    }
}

#[cfg(test)]
mod tests;
