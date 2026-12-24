//! Board domain types: rows, tasks, agents, sessions, artifacts, decisions.

use std::collections::{BTreeMap, BTreeSet};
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
    /// The agent that runs this row's tasks unless a task names its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentId>,
    pub created_at: Timestamp,
    #[serde(default)]
    pub closed_at: Option<Timestamp>,
    /// The number in the row's short ref `R<seq>`; never reused. 0 until the engine numbers it.
    #[serde(default)]
    pub seq: u64,
}

impl Row {
    pub fn is_open(&self) -> bool {
        self.state == RowState::Open
    }

    /// The handle I type in chat, e.g. `R7`.
    pub fn short_ref(&self) -> String {
        crate::ShortRef::Row(self.seq).to_string()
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
    /// Made from an Ask Claude prompt: a planning agent breaks it into tasks.
    Prompt,
    /// A bug or a wish about pabrica itself, told to Ask Claude: one agent builds it.
    Pabrica,
}

impl RowKind {
    pub const ALL: [RowKind; 7] = [
        RowKind::Feature,
        RowKind::Bug,
        RowKind::PrReview,
        RowKind::WorkItem,
        RowKind::Personal,
        RowKind::Prompt,
        RowKind::Pabrica,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RowKind::Feature => "Feature",
            RowKind::Bug => "Bug",
            RowKind::PrReview => "PR review",
            RowKind::WorkItem => "Work item",
            RowKind::Personal => "Personal",
            RowKind::Prompt => "Prompt",
            RowKind::Pabrica => "pabrica",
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
    /// A review comment task's judgement, kept for the verdict and author pills on the PR pane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<CommentVerdict>,
    /// The number in the task's short ref `T<seq>`; never reused. 0 until the engine numbers it.
    #[serde(default)]
    pub seq: u64,
    /// The review thread was started by a bot account. Only the sync sets it.
    #[serde(default)]
    pub from_bot: bool,
    /// What became of the reply to the review thread, once pabrica was told to post it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<ReplyPost>,
    /// Why an open Merge task is not offered, shown on its card: the PR lost its approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits: Option<String>,
}

/// A reply on a review thread is posted only once the host confirms it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ReplyPost {
    /// Waits for the branch push, so it is not sent yet.
    Pushing,
    /// Sent, with no answer yet.
    Posting,
    Posted,
    Failed {
        why: String,
        /// The answer never came, so the reply may be on the thread.
        #[serde(default)]
        maybe_posted: bool,
    },
}

impl Task {
    /// The reply to the review thread is waiting for the push or the host.
    pub fn reply_on_its_way(&self) -> bool {
        matches!(self.reply, Some(ReplyPost::Pushing | ReplyPost::Posting))
    }

    pub fn is_open(&self) -> bool {
        self.status != TaskStatus::Closed
    }

    /// The handle I type in chat, e.g. `T42`.
    pub fn short_ref(&self) -> String {
        crate::ShortRef::Task(self.seq).to_string()
    }

    /// The line on its card: what it needs from me, or what it waits for.
    pub fn why(&self) -> Option<String> {
        let block = self.block.as_ref().map(BlockReason::summary);
        block.or_else(|| self.waits.clone())
    }

    pub fn is_assigned_to_me(&self) -> bool {
        self.assignee.as_ref().is_some_and(AgentId::is_me)
    }

    /// Running, or blocked on an agent's question: no other agent starts in the row until it ends.
    pub fn holds_row(&self) -> bool {
        !self.kind.runs_remotely()
            && !self.is_assigned_to_me()
            && matches!(self.status, TaskStatus::InProgress | TaskStatus::Blocked)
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
    /// The whole reply; empty for answers saved before it was kept.
    #[serde(default)]
    pub body: String,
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
    /// My approval on someone else's PR was reset: review it again.
    ReReview,
    /// My review comment that wants a change: parked until the author replies or changes the code.
    AwaitAuthor,
    /// The author answered my comment: an agent checks the reply and change, then I verify.
    CheckReply,
    /// A bug row's first step: reproduce the bug and record the steps and evidence.
    Reproduce,
    /// Draft the bug's work item fields; I review the draft before the engine writes it.
    #[serde(alias = "fill_in_tfs")]
    FillTfs,
    /// Re-run the reproduction against the fix; a failure sends the work back to Fix.
    Validate,
    /// The engine pushes the branch and opens a draft PR. No agent.
    RaiseDraftPr,
    /// The engine marks the row's PR ready for review once Human review closes. No agent.
    MarkReady,
    /// Capture evidence for the change: screenshots before and after, request and response logs,
    /// CLI output. Saved as `evidence` artifacts for the PR's evidence section.
    Evidence,
    /// Check the change on each test environment and screen size in `verification.environments`,
    /// one `verdict` artifact per cell.
    VerifyMatrix,
}

/// Task kinds a local Claude session works on, in pipeline order. Human and remote kinds
/// are left out.
pub const CLAUDE_KINDS: [TaskKind; 21] = [
    TaskKind::Research,
    TaskKind::Plan,
    TaskKind::Develop,
    TaskKind::Review,
    TaskKind::Test,
    TaskKind::Evidence,
    TaskKind::VerifyMatrix,
    TaskKind::Investigate,
    TaskKind::Fix,
    TaskKind::Split,
    TaskKind::PrSummary,
    TaskKind::CodeReview,
    TaskKind::AddressComment,
    TaskKind::TriageComment,
    TaskKind::FixCi,
    TaskKind::FixTests,
    TaskKind::ResolveConflict,
    TaskKind::UpdateBranch,
    TaskKind::CleanupReady,
    TaskKind::CleanupMerged,
    TaskKind::Manual,
];

impl TaskKind {
    pub fn label(self) -> &'static str {
        match self {
            TaskKind::Research => "Research",
            TaskKind::Plan => "Plan",
            TaskKind::Develop => "Dev",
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
            TaskKind::TriageComment => "Review comment",
            TaskKind::ReReview => "Review again",
            TaskKind::AwaitAuthor => "Waiting on author",
            TaskKind::CheckReply => "Check reply",
            TaskKind::Reproduce => "Reproduce",
            TaskKind::FillTfs => "Fill in TFS",
            TaskKind::Validate => "Validate",
            TaskKind::RaiseDraftPr => "Raise draft PR",
            TaskKind::MarkReady => "Mark PR ready for review",
            TaskKind::Evidence => "Evidence",
            TaskKind::VerifyMatrix => "Verify matrix",
        }
    }

    /// Worked on outside pabrica, so no local agent ever starts it.
    pub fn runs_remotely(self) -> bool {
        self == TaskKind::ClaudeMention
    }

    /// Done by the engine itself (push, provider calls): no agent takes it and it spends no tokens.
    pub fn runs_in_engine(self) -> bool {
        matches!(self, TaskKind::RaiseDraftPr | TaskKind::MarkReady)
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

/// One of several questions an agent asks at once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionItem {
    /// Markdown: the question, its context and the options.
    pub question: String,
    /// What a blank answer stands for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<String>,
}

impl QuestionItem {
    /// All the questions as one markdown text, for notifications and YOLO decisions.
    pub fn as_markdown(intro: &str, items: &[QuestionItem]) -> String {
        let mut out = intro.trim().to_owned();
        for (n, q) in items.iter().enumerate() {
            let rec = q
                .recommended
                .as_deref()
                .map_or(String::new(), |r| format!("\n\n**Recommended:** {r}"));
            out.push_str(&format!(
                "\n\n**Question {} of {}.** {}{rec}",
                n + 1,
                items.len(),
                q.question.trim()
            ));
        }
        out.trim().to_owned()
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
        /// Several questions asked at once, each answered in its own box (T76).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        questions: Vec<QuestionItem>,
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
    /// A bug's plan and its alternatives wait for my pick.
    PlanReview,
    /// Drafted work item changes wait for me to apply or discard them.
    WorkItemDraft,
    /// An agent's reply to a person's review comment waits for me to post it.
    ReplyDraft,
}

impl BlockReason {
    /// One line for a card.
    pub fn summary(&self) -> String {
        match self {
            BlockReason::PermissionRequest { tool, detail } => {
                format!("Wants to run {tool}: {detail}")
            }
            BlockReason::Question { text, .. } => text.clone(),
            BlockReason::HumanReview => "Ready for your review".into(),
            BlockReason::Signoff => "Ready for your signoff".into(),
            BlockReason::MergeDecision => "Ready to merge".into(),
            BlockReason::Mention { .. } => "You were mentioned".into(),
            BlockReason::AgentFailed { error } => format!("Agent failed: {error}"),
            BlockReason::Manual => "Blocked".into(),
            BlockReason::PlanReview => "Plan ready for your review".into(),
            BlockReason::WorkItemDraft => "Work item changes ready for your review".into(),
            BlockReason::ReplyDraft => "Reply ready for you to post".into(),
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
    /// Legacy apart from `Human`: `skills` decides which work an agent takes.
    pub role: AgentRole,
    pub model: ModelPolicy,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The kinds of work this agent takes. Empty means what `role` used to take.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub skills: BTreeSet<Skill>,
}

fn yes() -> bool {
    true
}

impl Agent {
    pub fn is_human(&self) -> bool {
        self.role == AgentRole::Human
    }

    /// The skills this agent works with: its own list, or its legacy role's.
    pub fn skill_set(&self) -> BTreeSet<Skill> {
        effective_skills(self.role, &self.skills)
    }
}

/// `skills`, or the set `role` implies when the list is empty. A human has none.
pub fn effective_skills(role: AgentRole, skills: &BTreeSet<Skill>) -> BTreeSet<Skill> {
    match role {
        AgentRole::Human => BTreeSet::new(),
        _ if !skills.is_empty() => skills.clone(),
        _ => role.legacy_skills(),
    }
}

/// A kind of agent work. Agents list the skills they take, so costly models get the work that needs them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Skill {
    Plan,
    Develop,
    Review,
    Test,
    Validate,
    Chore,
}

impl Skill {
    pub const ALL: [Skill; 6] = [
        Skill::Plan,
        Skill::Develop,
        Skill::Review,
        Skill::Test,
        Skill::Validate,
        Skill::Chore,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Skill::Plan => "Plan",
            Skill::Develop => "Develop",
            Skill::Review => "Review",
            Skill::Test => "Test",
            Skill::Validate => "Validate",
            Skill::Chore => "Chore",
        }
    }

    /// "Plan · Develop", for rosters and menus.
    pub fn list_text(skills: &BTreeSet<Skill>) -> String {
        skills
            .iter()
            .map(|s| s.label())
            .collect::<Vec<_>>()
            .join(" · ")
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

impl AgentRole {
    /// The skills an agent with this role and no `skills` list takes.
    pub fn legacy_skills(self) -> BTreeSet<Skill> {
        use Skill::*;
        match self {
            AgentRole::Architect => [Plan].into(),
            AgentRole::Developer => [Develop, Chore].into(),
            AgentRole::Reviewer => [Review].into(),
            AgentRole::Tester => [Test, Validate].into(),
            AgentRole::Dynamic => Skill::ALL.into(),
            AgentRole::Human => BTreeSet::new(),
        }
    }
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
    /// `--effort` it ran with; `None` is Claude's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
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
    /// Work item field changes for me to review; see [`WorkItemDraft`].
    WorkItemDraft,
    /// Evidence for the PR: a screenshot, a request and response log or CLI output.
    Evidence,
    /// One cell of a verify matrix: pass, fail or blocked on one environment and screen size; see
    /// [`crate::VerdictReport`].
    Verdict,
}

/// Field changes for a work item, carried in a `work_item_draft` artifact as a ```json block.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItemDraft {
    /// Field reference name, e.g. `Microsoft.VSTS.TCM.ReproSteps`, to its new value (HTML).
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
    /// Posted as a work item comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

impl WorkItemDraft {
    /// The last ```json block in `md` that parses as a non-empty draft.
    pub fn from_markdown(md: &str) -> Option<Self> {
        md.split("```json")
            .skip(1)
            .filter_map(|rest| rest.split("```").next())
            .filter_map(|block| serde_json::from_str::<Self>(block.trim()).ok())
            .filter(|d| !d.fields.is_empty() || d.comment.is_some())
            .last()
    }
}

/// What one work item of a `workitem.change` gets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkItemChange {
    pub wi: crate::refs::WorkItemRef,
    /// Field reference name, e.g. `System.State`, to its new value. A rich text field takes HTML.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
    /// A new comment, in markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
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
    /// Where a feature or bug row starts in its pipeline, for work already partly done.
    #[serde(default)]
    pub start: StartAt,
    /// Insert before this row; default is the bottom of the board.
    #[serde(default)]
    pub before: Option<RowId>,
}

/// Where a new row starts. `Auto` reads the PR: a draft starts at Review, a ready one at Human review.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartAt {
    #[default]
    Auto,
    /// Every pipeline step before this one is already done.
    Step(TaskKind),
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
            start: StartAt::Auto,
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
    /// Never read from a caller's JSON: a bot's thread is answered without asking me.
    #[serde(skip)]
    pub from_bot: bool,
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
            from_bot: false,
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
    /// `null` clears it: tasks go to any free agent again.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub agent: Option<Option<AgentId>>,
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
        if let Some(v) = &self.agent {
            row.agent = v.clone();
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

/// A comment agent's judgement in `task.complete`: only an AI-written comment is settled without me.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentVerdict {
    pub ai_written: bool,
    pub agree: bool,
}

/// Params of `artifact.add`, and the artifacts listed in `task.complete`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewArtifact {
    /// Required for `artifact.add` unless `task_id` is set.
    #[serde(default, rename = "row")]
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

/// Task lists per row kind: the built-ins, with config `pipelines` over them.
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

/// A pool clone's agent name: the repo id's first word, the first letter of each word after,
/// then the clone's folder, so `cc-workspaces` clone `C:\Dev\cc-workspaces\3` is `ccw-3`.
pub fn clone_agent_name(repo: &str, prefix: Option<&str>, clone: &std::path::Path) -> String {
    // Both separators on every OS: `file_name` takes a whole Windows path as one name on Linux.
    let path = clone.to_string_lossy();
    let folder = path
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|f| !f.is_empty())
        .unwrap_or("?");
    if let Some(p) = prefix.filter(|p| !p.is_empty()) {
        return format!("{p}-{folder}");
    }
    let mut words = repo.split(['-', '_', '.', ' ']).filter(|w| !w.is_empty());
    let mut short = words.next().unwrap_or(repo).to_lowercase();
    short.extend(
        words
            .filter_map(|w| w.chars().next())
            .map(|c| c.to_ascii_lowercase()),
    );
    format!("{short}-{folder}")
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
            questions: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&b).unwrap(),
            serde_json::json!({"type": "question", "text": "Which DB?"})
        );
    }
}
