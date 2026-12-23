//! Board snapshots and filters. Filtering runs in the engine so the API sees the same board.

use std::collections::{BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use crate::ids::*;
use crate::integration::{PrSnapshot, WorkItemSnapshot};
use crate::model::*;
use crate::rules::{derive_phase, is_available};
use crate::todo::Todo;

/// Toolbar filter chips. They combine with AND.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BoardFilter {
    pub assigned_to_me: bool,
    pub blocked: bool,
    /// Rows with a Claude mention that Claude answered.
    pub answered: bool,
    pub has_pr: bool,
    pub draft_pr: bool,
    pub has_session: bool,
    pub reviewing: bool,
    pub kinds: Vec<RowKind>,
    pub text: Option<String>,
    pub include_closed: bool,
}

impl BoardFilter {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn matches(&self, v: &RowView) -> bool {
        let open_tasks = || v.tasks.iter().filter(|t| t.task.is_open());
        (self.include_closed || v.row.is_open())
            && (!self.assigned_to_me || open_tasks().any(|t| t.task.is_assigned_to_me()))
            && (!self.blocked || open_tasks().any(|t| t.task.status == TaskStatus::Blocked))
            && (!self.answered || open_tasks().any(|t| t.task.status == TaskStatus::Answered))
            && (!self.has_pr || v.row.pr.is_some())
            && (!self.draft_pr || v.pr.as_ref().is_some_and(|p| p.draft))
            && (!self.has_session
                || v.tasks
                    .iter()
                    .any(|t| t.session.as_ref().is_some_and(|s| s.state.is_live())))
            && (!self.reviewing || v.row.kind == RowKind::PrReview)
            && (self.kinds.is_empty() || self.kinds.contains(&v.row.kind))
            && self.text.as_deref().is_none_or(|q| {
                let q = q.trim().to_lowercase();
                q.is_empty()
                    || v.row.title.to_lowercase().contains(&q)
                    || v.tasks
                        .iter()
                        .any(|t| t.task.title.to_lowercase().contains(&q))
            })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BoardSnapshot {
    pub rows: Vec<RowView>,
    pub counts: BoardCounts,
}

/// Task counts over the rows in the snapshot. Blocked always means blocked on me.
/// `waiting` and `available` split the Waiting status the way the board's columns do.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardCounts {
    pub rows: u32,
    pub waiting: u32,
    #[serde(default)]
    pub available: u32,
    pub in_progress: u32,
    pub blocked: u32,
    pub closed: u32,
    #[serde(default)]
    pub answered: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RowView {
    pub row: Row,
    pub phase: Phase,
    /// Ordered by `Task::order`.
    pub tasks: Vec<TaskView>,
    #[serde(default)]
    pub pr: Option<PrSnapshot>,
    #[serde(default)]
    pub work_item: Option<WorkItemSnapshot>,
    /// Everyone on the row's open tasks, for the avatars: each task's `worker`, in task order.
    pub agents: Vec<AgentId>,
}

impl RowView {
    pub fn tasks_in(&self, status: TaskStatus) -> impl Iterator<Item = &TaskView> {
        self.tasks.iter().filter(move |t| t.task.status == status)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskView {
    pub task: Task,
    /// The name of `worker`.
    #[serde(default)]
    pub assignee_name: Option<String>,
    #[serde(default)]
    pub session: Option<SessionSummary>,
    /// Waiting and nothing holds it back (`rules::is_available`): the Available column.
    #[serde(default)]
    pub available: bool,
    /// Available and the scheduler would start it, but the queue is paused.
    #[serde(default)]
    pub queue_paused: bool,
    /// Available, but this task of its row has to end first (the scheduler's `row_busy`).
    #[serde(default)]
    pub waiting_for: Option<TaskId>,
    /// More about `waiting_for`, whose row may not be on the board.
    #[serde(default)]
    pub waits_on: Option<WaitsOn>,
    /// Its agent crashed and it starts again soon: the line for the card.
    #[serde(default)]
    pub retrying: Option<String>,
}

/// What a card says about the task it waits for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitsOn {
    /// Its short name, like `T3`.
    pub name: String,
    /// I have this session of it: it waits until I hand it back.
    #[serde(default)]
    pub yours: Option<SessionId>,
    /// It is on another row, and all rows of this repo share one checkout.
    #[serde(default)]
    pub repo: Option<RepoId>,
}

impl TaskView {
    /// Who the task is on: its assignee, else the agent of its live session (the one the card's
    /// spinner shows), so a running card never reads "Unassigned".
    pub fn worker(&self) -> Option<&AgentId> {
        self.task.assignee.as_ref().or_else(|| {
            self.session
                .as_ref()
                .filter(|s| s.state.is_live())
                .map(|s| &s.agent_id)
        })
    }
}

/// What a card shows about a running session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: SessionId,
    pub agent_id: AgentId,
    pub state: SessionState,
    pub context_tokens: u64,
    pub context_limit: u64,
    #[serde(default)]
    pub last_action: Option<String>,
}

impl From<&Session> for SessionSummary {
    fn from(s: &Session) -> Self {
        Self {
            id: s.id.clone(),
            agent_id: s.agent_id.clone(),
            state: s.state,
            context_tokens: s.context_tokens,
            context_limit: s.context_limit,
            last_action: s.last_action.clone(),
        }
    }
}

/// `row.get`: the row detail pane.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RowDetail {
    pub view: RowView,
    pub artifacts: Vec<Artifact>,
    pub decisions: Vec<Decision>,
    /// Todos that link to this row.
    pub todos: Vec<Todo>,
    /// Rows split from this one.
    pub children: Vec<RowId>,
    /// Every status change of the row's tasks, oldest first.
    #[serde(default)]
    pub history: Vec<TaskStatusChange>,
    /// Agents the row can be given to.
    #[serde(default)]
    pub roster: Vec<Agent>,
    /// Where the row's shell runs: the dev container or the host, and why.
    #[serde(default)]
    pub runs_in: Option<RunsIn>,
}

/// One task status change, kept for the row Timeline.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskStatusChange {
    pub task_id: TaskId,
    pub row_id: RowId,
    pub from: TaskStatus,
    pub to: TaskStatus,
    pub at: Timestamp,
    /// Who moved it: an agent id, `me`, `pabrica`, or the author of a Claude answer.
    pub by: String,
    /// Why, when the statuses do not say it, like an agent that crashed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// `task.get`: the task detail pane.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskDetail {
    pub view: TaskView,
    pub row: Row,
    #[serde(default)]
    pub session: Option<Session>,
    pub artifacts: Vec<Artifact>,
    /// The tasks this one depends on, for the "Waits on" chip.
    #[serde(default)]
    pub deps: Vec<Task>,
    /// Who it can be assigned to.
    #[serde(default)]
    pub roster: Vec<Agent>,
    /// Its status changes, oldest first: who moved it, to what, and when.
    #[serde(default)]
    pub history: Vec<TaskStatusChange>,
    /// Every session that ran it, oldest first, with model and effort.
    #[serde(default)]
    pub runs: Vec<Session>,
    /// A note for its agent that no agent has yet. The next start sends it.
    #[serde(default)]
    pub note_waits: Option<String>,
    /// Where its agent, take-over and shell run: the dev container or the host, and why.
    #[serde(default)]
    pub runs_in: Option<RunsIn>,
    /// Why its PR cannot be merged yet, for an open Merge task.
    #[serde(default)]
    pub merge_waits: Option<String>,
}

/// Where a row's agents, take-overs and shells run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "where", content = "why")]
pub enum RunsIn {
    DevContainer,
    Host(HostReason),
}

/// Why a row runs on the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostReason {
    /// Someone else's code: `devcontainer up` would run its `initializeCommand` on the host (C10).
    Untrusted,
    /// The repo has no `devcontainer: true` in config.
    NoDevcontainer,
    /// The row has no repo.
    NoRepo,
}

impl RunsIn {
    /// "In dev container", or "On host" with the reason.
    pub fn label(self) -> &'static str {
        match self {
            RunsIn::DevContainer => "In dev container",
            RunsIn::Host(HostReason::Untrusted) => {
                "On host: untrusted code never starts a dev container (C10)"
            }
            RunsIn::Host(HostReason::NoDevcontainer) => {
                "On host: the repo has no dev container in config"
            }
            RunsIn::Host(HostReason::NoRepo) => "On host: the row has no repo",
        }
    }
}
/// Everything needed to draw one row.
pub struct BoardSource<'a> {
    pub rows: &'a [Row],
    pub tasks: &'a [Task],
    pub agents: &'a [Agent],
    pub sessions: &'a [Session],
    pub prs: &'a [PrSnapshot],
    pub work_items: &'a [WorkItemSnapshot],
    /// Snoozed tasks: they wait, but are not available.
    pub snoozed: HashSet<TaskId>,
    /// The queue is paused: nothing starts on its own.
    pub paused: bool,
    /// `orchestrator.manual_kinds`: unassigned tasks of these kinds never start on their own.
    pub manual_kinds: &'a BTreeSet<TaskKind>,
    /// Repos whose rows share one checkout, so one row works there at a time.
    pub in_place: HashSet<RepoId>,
    /// Tasks whose agent crashed and that start again soon, with what to say.
    pub retrying: std::collections::HashMap<TaskId, String>,
}

/// For a `BoardSource` with no manual kinds.
pub static NO_MANUAL_KINDS: BTreeSet<TaskKind> = BTreeSet::new();

impl BoardSource<'_> {
    pub fn row_view(&self, row: &Row) -> RowView {
        let mut tasks: Vec<&Task> = self.tasks.iter().filter(|t| t.row_id == row.id).collect();
        tasks.sort_by_key(|t| (t.order, t.created_at));
        let owned: Vec<Task> = tasks.iter().map(|t| (*t).clone()).collect();
        let phase = derive_phase(row, &owned);
        let tasks: Vec<TaskView> = owned.into_iter().map(|t| self.task_view(t)).collect();
        let mut agents: Vec<AgentId> = Vec::new();
        for t in tasks.iter().filter(|t| t.task.is_open()) {
            if let Some(a) = t.worker()
                && !agents.contains(a)
            {
                agents.push(a.clone());
            }
        }
        RowView {
            row: row.clone(),
            phase,
            tasks,
            pr: row
                .pr
                .as_ref()
                .and_then(|r| self.prs.iter().find(|p| &p.pr == r).cloned()),
            work_item: row
                .work_item
                .as_ref()
                .and_then(|r| self.work_items.iter().find(|w| &w.wi == r).cloned()),
            agents,
        }
    }

    fn my_session_of(&self, task: &TaskId) -> Option<&Session> {
        (self.sessions.iter())
            .find(|s| s.state == SessionState::Interactive && s.task_id.as_ref() == Some(task))
    }

    /// The row's repo, when all its rows work in one checkout.
    fn shared_repo(&self, row: &RowId) -> Option<&RepoId> {
        let repo = self.rows.iter().find(|r| &r.id == row)?.repo.as_ref()?;
        self.in_place.contains(repo).then_some(repo)
    }

    pub fn task_view(&self, task: Task) -> TaskView {
        let session = task
            .session
            .as_ref()
            .and_then(|id| self.sessions.iter().find(|s| &s.id == id))
            .map(SessionSummary::from);
        let available = is_available(&task, self.rows, self.tasks, &self.snoozed);
        // The scheduler's `is_ready`: only these would start if the queue were running.
        let ready = available
            && !task.is_assigned_to_me()
            && (task.assignee.is_some() || !self.manual_kinds.contains(&task.kind));
        let queue_paused = self.paused && ready;
        // My own session comes first, then this row, then one that needs my answer.
        let shared = self.shared_repo(&task.row_id);
        let blocker = (self.tasks.iter())
            .filter(|_| ready && !self.paused)
            .filter(|t| t.holds_row() || self.my_session_of(&t.id).is_some())
            .filter(|t| {
                t.row_id == task.row_id
                    || (shared.is_some() && self.shared_repo(&t.row_id) == shared)
            })
            .max_by_key(|t| {
                (
                    self.my_session_of(&t.id).is_some(),
                    t.row_id == task.row_id,
                    t.status == TaskStatus::Blocked,
                )
            });
        let waiting_for = blocker.map(|t| t.id.clone());
        let waits_on = blocker.map(|t| WaitsOn {
            name: t.short_ref(),
            yours: self.my_session_of(&t.id).map(|s| s.id.clone()),
            repo: shared.filter(|_| t.row_id != task.row_id).cloned(),
        });
        let task_id = task.id.clone();
        let mut view = TaskView {
            task,
            assignee_name: None,
            session,
            available,
            queue_paused,
            waiting_for,
            waits_on,
            retrying: self.retrying.get(&task_id).cloned(),
        };
        view.assignee_name = view.worker().map(|id| {
            self.agents
                .iter()
                .find(|a| &a.id == id)
                .map_or_else(|| id.0.clone(), |a| a.name.clone())
        });
        view
    }

    /// Rows in rank order, filtered, with counts over what is shown.
    pub fn snapshot(&self, filter: &BoardFilter) -> BoardSnapshot {
        let mut rows: Vec<&Row> = self.rows.iter().collect();
        rows.sort_by_key(|r| (r.rank, r.created_at));
        let rows: Vec<RowView> = rows
            .into_iter()
            .map(|r| self.row_view(r))
            .filter(|v| filter.matches(v))
            .collect();
        let mut counts = BoardCounts {
            rows: rows.len() as u32,
            ..Default::default()
        };
        for t in rows.iter().flat_map(|r| &r.tasks) {
            match t.task.status {
                TaskStatus::Waiting if t.available => counts.available += 1,
                TaskStatus::Waiting => counts.waiting += 1,
                TaskStatus::InProgress => counts.in_progress += 1,
                TaskStatus::Blocked => counts.blocked += 1,
                TaskStatus::Closed => counts.closed += 1,
                TaskStatus::Answered => counts.answered += 1,
            }
        }
        BoardSnapshot { rows, counts }
    }
}
