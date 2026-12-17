//! Board domain types: rows, tasks, agents, sessions, artifacts, decisions.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize};

use crate::ids::*;
use crate::refs::*;

/// One unit of work: a lane on the board, with at most one PR.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub id: RowId,
    pub kind: RowKind,
    pub title: String,
    #[serde(default)]
    pub body_md: String,
    pub state: RowState,
    /// Lower is higher on the board, which is higher priority.
    pub rank: i64,
    /// Agents must not start work on a held row.
    #[serde(default)]
    pub hold: bool,
    /// YOLO mode (U9): agents decide for me and record it; a Signoff replaces Human review.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub yolo: bool,
    #[serde(default)]
    pub parent: Option<RowId>,
    #[serde(default)]
    pub depends_on: Vec<RowId>,
    #[serde(default)]
    pub repo: Option<RepoId>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub pr: Option<PrRef>,
    #[serde(default)]
    pub work_item: Option<WorkItemRef>,
    pub created_at: Timestamp,
    #[serde(default)]
    pub closed_at: Option<Timestamp>,
}

impl Row {
    pub fn is_open(&self) -> bool {
        self.state == RowState::Open
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
    Feature,
    Bug,
    PrReview,
    WorkItem,
    Personal,
}

impl RowKind {
    pub const ALL: [RowKind; 5] = [
        RowKind::Feature,
        RowKind::Bug,
        RowKind::PrReview,
        RowKind::WorkItem,
        RowKind::Personal,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RowKind::Feature => "Feature",
            RowKind::Bug => "Bug",
            RowKind::PrReview => "PR review",
            RowKind::WorkItem => "Work item",
            RowKind::Personal => "Personal",
        }
    }

    /// Only my own feature and bug rows can run in YOLO mode (U9).
    pub fn takes_yolo(self) -> bool {
        matches!(self, RowKind::Feature | RowKind::Bug)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowState {
    Open,
    Closed,
}

/// One step inside a row, assigned to one agent. A card on the board.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub row_id: RowId,
    pub kind: TaskKind,
    pub title: String,
    #[serde(default)]
    pub body_md: String,
    pub status: TaskStatus,
    #[serde(default)]
    pub block: Option<BlockReason>,
    #[serde(default)]
    pub resolution: Option<Resolution>,
    #[serde(default)]
    pub assignee: Option<AgentId>,
    #[serde(default)]
    pub depends_on: Vec<TaskId>,
    pub origin: TaskOrigin,
    #[serde(default)]
    pub session: Option<SessionId>,
    /// Position within the row; pipeline order for pipeline tasks.
    pub order: i64,
    /// Where the task came from on the web: a review thread, a failed check, a mention.
    #[serde(default)]
    pub url: Option<String>,
    pub created_at: Timestamp,
    /// The Claude bot's reply to a Claude mention task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<ClaudeAnswer>,
}

impl Task {
    pub fn is_open(&self) -> bool {
        self.status != TaskStatus::Closed
    }

    pub fn is_assigned_to_me(&self) -> bool {
        self.assignee.as_ref().is_some_and(AgentId::is_me)
    }
}

/// A task's status. The board shows Blocked and Answered in the In progress column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Waiting,
    InProgress,
    /// Needs the human. Shown red.
    Blocked,
    Closed,
    /// Claude answered a mention and it waits for me to read it. Shown green.
    Answered,
}

impl TaskStatus {
    pub const ALL: [TaskStatus; 5] = [
        TaskStatus::Waiting,
        TaskStatus::InProgress,
        TaskStatus::Blocked,
        TaskStatus::Answered,
        TaskStatus::Closed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TaskStatus::Waiting => "Waiting",
            TaskStatus::InProgress => "In progress",
            TaskStatus::Blocked => "Blocked",
            TaskStatus::Answered => "Answered",
            TaskStatus::Closed => "Closed",
        }
    }
}

/// The Claude bot's reply to an `@claude` comment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeAnswer {
    pub author: String,
    pub excerpt: String,
    pub url: String,
    pub at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    // Feature pipeline
    Research,
    Plan,
    Develop,
    Review,
    Test,
    HumanReview,
    /// Human review of a YOLO row: I accept or reject each decision made on my behalf (U9).
    Signoff,
    // Bug pipeline
    Investigate,
    Fix,
    // Other agent work
    Split,
    PrSummary,
    CodeReview,
    // Repair kinds, created by integration events
    AddressComment,
    FixCi,
    FixTests,
    ResolveConflict,
    UpdateBranch,
    // Human kinds
    Mention,
    Merge,
    /// An `@claude` comment. The Claude GitHub app works on it, not a local agent.
    ClaudeMention,
    // Cleanup
    CleanupReady,
    CleanupMerged,
    Manual,
    /// A person's review thread: an agent judges it (AI-written? agree?) without changing code, then I decide.
    TriageComment,
}

impl TaskKind {
    pub fn label(self) -> &'static str {
        match self {
            TaskKind::Research => "Research",
            TaskKind::Plan => "Plan",
            TaskKind::Develop => "Develop",
            TaskKind::Review => "Review",
            TaskKind::Test => "Test",
            TaskKind::HumanReview => "Human review",
            TaskKind::Signoff => "Signoff",
            TaskKind::Investigate => "Investigate",
            TaskKind::Fix => "Fix",
            TaskKind::Split => "Split",
            TaskKind::PrSummary => "PR summary",
            TaskKind::CodeReview => "Code review",
            TaskKind::AddressComment => "Address comment",
            TaskKind::FixCi => "Fix CI",
            TaskKind::FixTests => "Fix tests",
            TaskKind::ResolveConflict => "Resolve conflict",
            TaskKind::UpdateBranch => "Update branch",
            TaskKind::Mention => "Mention",
            TaskKind::Merge => "Merge",
            TaskKind::ClaudeMention => "Claude mention",
            TaskKind::CleanupReady => "Ready-for-review cleanup",
            TaskKind::CleanupMerged => "Post-merge cleanup",
            TaskKind::Manual => "Task",
            TaskKind::TriageComment => "Triage comment",
        }
    }

    /// Worked on outside pabrica, so no local agent ever starts it.
    pub fn runs_remotely(self) -> bool {
        self == TaskKind::ClaudeMention
    }

    /// Repair kinds jump the queue ahead of new pipeline phases.
    pub fn is_repair(self) -> bool {
        matches!(
            self,
            TaskKind::AddressComment
                | TaskKind::TriageComment
                | TaskKind::FixCi
                | TaskKind::FixTests
                | TaskKind::ResolveConflict
                | TaskKind::UpdateBranch
                | TaskKind::CleanupReady
                | TaskKind::CleanupMerged
        )
    }
}

/// Why a task needs the human.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlockReason {
    PermissionRequest {
        tool: String,
        detail: String,
    },
    Question {
        text: String,
    },
    HumanReview,
    /// A YOLO row's decisions wait for my Signoff.
    Signoff,
    MergeDecision,
    Mention {
        url: String,
    },
    AgentFailed {
        error: String,
    },
    Manual,
}

impl BlockReason {
    /// One line for a card.
    pub fn summary(&self) -> String {
        match self {
            BlockReason::PermissionRequest { tool, detail } => {
                format!("Wants to run {tool}: {detail}")
            }
            BlockReason::Question { text } => text.clone(),
            BlockReason::HumanReview => "Ready for your review".into(),
            BlockReason::Signoff => "Ready for your signoff".into(),
            BlockReason::MergeDecision => "Ready to merge".into(),
            BlockReason::Mention { .. } => "You were mentioned".into(),
            BlockReason::AgentFailed { error } => format!("Agent failed: {error}"),
            BlockReason::Manual => "Blocked".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    Done,
    Cancelled,
    Superseded,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TaskOrigin {
    Pipeline,
    /// Created by an integration event; `key` dedupes it.
    Event {
        key: String,
    },
    Manual,
    /// Created by an agent through the API.
    Agent,
}

/// A named worker. The human is an agent too, with id `me`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Agent {
    pub id: AgentId,
    pub name: String,
    pub role: AgentRole,
    pub model: ModelPolicy,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

impl Agent {
    pub fn is_human(&self) -> bool {
        self.role == AgentRole::Human
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    Architect,
    Developer,
    Reviewer,
    Tester,
    /// Fits any task kind.
    Dynamic,
    Human,
}

/// A fixed model name, or `dynamic` to pick per task kind.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum ModelPolicy {
    Fixed(String),
    Dynamic,
}

impl From<String> for ModelPolicy {
    fn from(s: String) -> Self {
        if s.eq_ignore_ascii_case("dynamic") {
            ModelPolicy::Dynamic
        } else {
            ModelPolicy::Fixed(s)
        }
    }
}

impl From<ModelPolicy> for String {
    fn from(m: ModelPolicy) -> Self {
        match m {
            ModelPolicy::Fixed(s) => s,
            ModelPolicy::Dynamic => "dynamic".into(),
        }
    }
}

/// One Claude Code session. Stored so it survives a restart.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    #[serde(default)]
    pub claude_session_id: Option<String>,
    /// None for chat sessions.
    #[serde(default)]
    pub task_id: Option<TaskId>,
    pub agent_id: AgentId,
    pub cwd: PathBuf,
    pub model: String,
    pub state: SessionState,
    #[serde(default)]
    pub context_tokens: u64,
    #[serde(default)]
    pub context_limit: u64,
    #[serde(default)]
    pub cost_usd: f64,
    /// Last tool use or message, for the card.
    #[serde(default)]
    pub last_action: Option<String>,
    pub updated_at: Timestamp,
}

impl Session {
    /// Context use from 0.0 to 1.0.
    pub fn context_ratio(&self) -> f32 {
        if self.context_limit == 0 {
            0.0
        } else {
            (self.context_tokens as f64 / self.context_limit as f64) as f32
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Starting,
    Running,
    WaitingHuman,
    Idle,
    /// The human holds it in the embedded terminal.
    Interactive,
    Interrupted,
    Ended,
}

impl SessionState {
    /// Live or resumable.
    pub fn is_live(self) -> bool {
        !matches!(self, SessionState::Ended)
    }
}

/// One recorded event of a session transcript.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentEventRecord {
    pub seq: u64,
    pub at: Timestamp,
    pub event: TranscriptEvent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TranscriptEvent {
    Started {
        claude_session_id: String,
    },
    UserMessage {
        text: String,
    },
    AssistantText {
        text: String,
    },
    ToolUse {
        name: String,
        summary: String,
    },
    PermissionRequest {
        request_id: String,
        tool: String,
        input: serde_json::Value,
    },
    PermissionReply {
        request_id: String,
        allow: bool,
        note: Option<String>,
    },
    Usage {
        context_tokens: u64,
        context_limit: u64,
        cost_usd: f64,
    },
    TurnEnded {
        is_error: bool,
        last_text: String,
    },
    Exited {
        code: Option<i32>,
    },
}

/// An output recorded on a row: research notes, a plan, a review report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Artifact {
    pub id: ArtifactId,
    pub row_id: RowId,
    #[serde(default)]
    pub task_id: Option<TaskId>,
    pub kind: ArtifactKind,
    pub title: String,
    #[serde(default)]
    pub content_md: String,
    #[serde(default)]
    pub path: Option<PathBuf>,
    pub created_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Research,
    Plan,
    Summary,
    ReviewReport,
    File,
    Link,
}

/// A choice recorded on a row, so later phases know why.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub id: DecisionId,
    pub row_id: RowId,
    pub question: String,
    pub choice: String,
    #[serde(default, alias = "reason")]
    pub why: String,
    pub made_by: AgentId,
    pub at: Timestamp,
    /// The task whose agent made it; rejecting a YOLO decision sends that task back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    #[serde(default, flatten)]
    pub yolo: OnBehalf,
}

impl Decision {
    /// Signoff order: most significant first, then oldest first.
    pub fn signoff_key(&self) -> (std::cmp::Reverse<u8>, Timestamp) {
        let rank = self.yolo.significance.map_or(0, Significance::rank);
        (std::cmp::Reverse(rank), self.at)
    }

    /// Made on my behalf in a YOLO row and not yet accepted or rejected.
    pub fn awaits_signoff(&self) -> bool {
        self.yolo.on_behalf_of_user && self.yolo.review.is_none()
    }
}

/// What a decision made on my behalf in a YOLO row carries for the Signoff (U9).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OnBehalf {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_behalf_of_user: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub significance: Option<Significance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub how_to_reverse: String,
    /// My verdict from the Signoff; `None` while it waits for me.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<DecisionReview>,
}

/// How much a decision made on my behalf matters. The Signoff lists high first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Significance {
    Low,
    Medium,
    High,
}

impl Significance {
    /// Numeric sort rank: high 3, medium 2, low 1 (no significance sorts last, as 0).
    pub fn rank(self) -> u8 {
        self as u8 + 1
    }

    pub fn label(self) -> &'static str {
        match self {
            Significance::Low => "Low",
            Significance::Medium => "Medium",
            Significance::High => "High",
        }
    }
}

/// My Accept or Reject of one decision on the Signoff.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionReview {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub at: Timestamp,
}

/// The phase stepper on a row header.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Proposed,
    Research,
    Plan,
    Development,
    Review,
    Test,
    HumanReview,
    Complete,
}

impl Phase {
    pub const ALL: [Phase; 8] = [
        Phase::Proposed,
        Phase::Research,
        Phase::Plan,
        Phase::Development,
        Phase::Review,
        Phase::Test,
        Phase::HumanReview,
        Phase::Complete,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Phase::Proposed => "Proposed",
            Phase::Research => "Research",
            Phase::Plan => "Plan",
            Phase::Development => "Development",
            Phase::Review => "Review",
            Phase::Test => "Test",
            Phase::HumanReview => "Human review",
            Phase::Complete => "Complete",
        }
    }
}

// ---- Inputs and patches ----

/// Params of `row.create`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewRow {
    pub kind: RowKind,
    pub title: String,
    #[serde(default)]
    pub body_md: String,
    #[serde(default)]
    pub repo: Option<RepoId>,
    #[serde(default)]
    pub parent: Option<RowId>,
    #[serde(default)]
    pub depends_on: Vec<RowId>,
    #[serde(default)]
    pub pr: Option<PrRef>,
    #[serde(default)]
    pub work_item: Option<WorkItemRef>,
    /// A pasted PR or work item URL; the engine resolves it into `pr` or `work_item`.
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub hold: bool,
    /// Start in YOLO mode (U9). Only feature and bug rows take it.
    #[serde(default)]
    pub yolo: bool,
    /// Insert before this row; default is the bottom of the board.
    #[serde(default)]
    pub before: Option<RowId>,
}

impl NewRow {
    pub fn new(kind: RowKind, title: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into(),
            body_md: String::new(),
            repo: None,
            parent: None,
            depends_on: Vec::new(),
            pr: None,
            work_item: None,
            url: None,
            hold: false,
            yolo: false,
            before: None,
        }
    }
}

/// Params of `task.create`, and the output of the pipeline and event rules.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewTask {
    pub row_id: RowId,
    pub kind: TaskKind,
    pub title: String,
    #[serde(default)]
    pub body_md: String,
    #[serde(default)]
    pub assignee: Option<AgentId>,
    #[serde(default)]
    pub depends_on: Vec<TaskId>,
    /// Also depend on the task created just before this one in the same batch.
    #[serde(default)]
    pub after_previous: bool,
    #[serde(default = "manual_origin")]
    pub origin: TaskOrigin,
    #[serde(default)]
    pub url: Option<String>,
}

fn manual_origin() -> TaskOrigin {
    TaskOrigin::Manual
}

impl NewTask {
    pub fn manual(row_id: RowId, title: impl Into<String>) -> Self {
        Self {
            row_id,
            kind: TaskKind::Manual,
            title: title.into(),
            body_md: String::new(),
            assignee: None,
            depends_on: Vec::new(),
            after_previous: false,
            origin: TaskOrigin::Manual,
            url: None,
        }
    }
}

/// Fields of `row.update`. `None` leaves a field alone; `Some(None)` clears an optional one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RowPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_md: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<bool>,
    /// Feature and bug rows only; never from an agent session (U9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yolo: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub repo: Option<Option<RepoId>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub branch: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub pr: Option<Option<PrRef>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub work_item: Option<Option<WorkItemRef>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub parent: Option<Option<RowId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depends_on: Option<Vec<RowId>>,
}

impl RowPatch {
    pub fn apply(&self, row: &mut Row) {
        if let Some(v) = &self.title {
            row.title = v.clone();
        }
        if let Some(v) = &self.body_md {
            row.body_md = v.clone();
        }
        if let Some(v) = self.yolo {
            row.yolo = v;
        }
        if let Some(v) = self.hold {
            row.hold = v;
        }
        if let Some(v) = &self.repo {
            row.repo = v.clone();
        }
        if let Some(v) = &self.branch {
            row.branch = v.clone();
        }
        if let Some(v) = &self.pr {
            row.pr = v.clone();
        }
        if let Some(v) = &self.work_item {
            row.work_item = v.clone();
        }
        if let Some(v) = &self.parent {
            row.parent = v.clone();
        }
        if let Some(v) = &self.depends_on {
            row.depends_on = v.clone();
        }
    }
}

/// Fields of `task.update`. Status changes go through close, reopen, block and reply.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_md: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub assignee: Option<Option<AgentId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depends_on: Option<Vec<TaskId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<i64>,
}

impl TaskPatch {
    pub fn apply(&self, task: &mut Task) {
        if let Some(v) = &self.title {
            task.title = v.clone();
        }
        if let Some(v) = &self.body_md {
            task.body_md = v.clone();
        }
        if let Some(v) = &self.assignee {
            task.assignee = v.clone();
        }
        if let Some(v) = &self.depends_on {
            task.depends_on = v.clone();
        }
        if let Some(v) = self.order {
            task.order = v;
        }
    }
}

/// Params of `artifact.add`, and the artifacts listed in `task.complete`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewArtifact {
    /// Required for `artifact.add` unless `task_id` is set.
    #[serde(default)]
    pub row_id: Option<RowId>,
    #[serde(default)]
    pub task_id: Option<TaskId>,
    pub kind: ArtifactKind,
    pub title: String,
    #[serde(default)]
    pub content_md: String,
    #[serde(default)]
    pub path: Option<PathBuf>,
}

/// Params of `decision.add`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewDecision {
    pub row_id: RowId,
    pub question: String,
    pub choice: String,
    #[serde(default, alias = "reason")]
    pub why: String,
    /// Defaults to the calling session's agent, else me.
    #[serde(default)]
    pub made_by: Option<AgentId>,
    /// Defaults to the calling session's task.
    #[serde(default)]
    pub task_id: Option<TaskId>,
    /// `on_behalf_of_user`, `significance`, `alternatives`, `how_to_reverse` (U9). `review` is ignored.
    #[serde(default, flatten)]
    pub yolo: OnBehalf,
}

/// Default task lists per row kind, overridable from `config.yaml` (`pipelines`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PipelineTemplates(pub BTreeMap<RowKind, Vec<PipelineStep>>);

/// One pipeline step. In YAML it can be just the kind: `[research, plan, develop]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "StepRepr")]
pub struct PipelineStep {
    pub kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Runs alongside the previous step instead of after it.
    #[serde(default)]
    pub parallel: bool,
}

impl PipelineStep {
    pub fn new(kind: TaskKind) -> Self {
        Self {
            kind,
            title: None,
            parallel: false,
        }
    }

    pub fn parallel(kind: TaskKind) -> Self {
        Self {
            kind,
            title: None,
            parallel: true,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StepRepr {
    Kind(TaskKind),
    Full {
        kind: TaskKind,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        parallel: bool,
    },
}

impl From<StepRepr> for PipelineStep {
    fn from(r: StepRepr) -> Self {
        match r {
            StepRepr::Kind(kind) => PipelineStep::new(kind),
            StepRepr::Full {
                kind,
                title,
                parallel,
            } => PipelineStep {
                kind,
                title,
                parallel,
            },
        }
    }
}

/// Lets a patch tell "absent" (leave alone) from `null` (clear).
pub(crate) fn double_option<'de, T, D>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_patch_tells_absent_from_null() {
        let p: RowPatch = serde_json::from_str(r#"{"pr": null, "title": "x"}"#).unwrap();
        assert_eq!(p.pr, Some(None));
        assert_eq!(p.repo, None);
        assert_eq!(p.title.as_deref(), Some("x"));
    }

    #[test]
    fn model_policy_is_a_plain_string() {
        let m: ModelPolicy = serde_json::from_str("\"dynamic\"").unwrap();
        assert_eq!(m, ModelPolicy::Dynamic);
        let m: ModelPolicy = serde_json::from_str("\"opus\"").unwrap();
        assert_eq!(m, ModelPolicy::Fixed("opus".into()));
        assert_eq!(serde_json::to_string(&m).unwrap(), "\"opus\"");
    }

    #[test]
    fn pipeline_step_accepts_short_and_long_forms() {
        let t: PipelineTemplates = serde_json::from_str(
            r#"{"feature": ["research", {"kind": "develop", "title": "Build it"}],
                "pr_review": ["pr_summary", {"kind": "code_review", "parallel": true}]}"#,
        )
        .unwrap();
        let f = &t.0[&RowKind::Feature];
        assert_eq!(f[0], PipelineStep::new(TaskKind::Research));
        assert_eq!(f[1].title.as_deref(), Some("Build it"));
        assert!(t.0[&RowKind::PrReview][1].parallel);
    }

    #[test]
    fn block_reason_is_tagged() {
        let b = BlockReason::Question {
            text: "Which DB?".into(),
        };
        assert_eq!(
            serde_json::to_value(&b).unwrap(),
            serde_json::json!({"type": "question", "text": "Which DB?"})
        );
    }
}
