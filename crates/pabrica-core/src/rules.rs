//! Pure rules over the board: pipelines, phases, status changes, dynamic tasks.

use serde::{Deserialize, Serialize};

use crate::ids::*;
use crate::integration::*;
use crate::model::*;
use crate::protocol::{EngineError, ErrorCode};

/// The built-in pipelines from PLAN.md.
pub fn default_pipelines() -> PipelineTemplates {
    use TaskKind::*;
    let seq = |kinds: &[TaskKind]| kinds.iter().copied().map(PipelineStep::new).collect();
    let mut t = PipelineTemplates::default();
    t.0.insert(
        RowKind::Feature,
        seq(&[
            Research,
            Plan,
            Develop,
            RaiseDraftPr,
            Review,
            Test,
            HumanReview,
            MarkReady,
            Merge,
        ]),
    );
    t.0.insert(
        RowKind::Bug,
        seq(&[
            Reproduce,
            Plan,
            FillTfs,
            Fix,
            RaiseDraftPr,
            Review,
            Validate,
            HumanReview,
            MarkReady,
            Merge,
        ]),
    );
    t.0.insert(
        RowKind::PrReview,
        vec![
            PipelineStep::new(PrSummary),
            PipelineStep::parallel(CodeReview),
        ],
    );
    t.0.insert(RowKind::WorkItem, Vec::new());
    t.0.insert(RowKind::Personal, Vec::new());
    // The planning agent creates the rest of the row's tasks itself.
    t.0.insert(
        RowKind::Prompt,
        vec![PipelineStep {
            title: Some("Break down the prompt".into()),
            ..PipelineStep::new(Plan)
        }],
    );
    // No plan and no review: my word is the plan, and the row closes with its task.
    t.0.insert(RowKind::Pabrica, seq(&[Develop]));
    t
}

/// The built-in pipelines with `overrides` (config `pipelines`) put over them per row kind.
pub fn effective_pipelines(overrides: &PipelineTemplates) -> PipelineTemplates {
    let mut t = default_pipelines();
    t.0.extend(overrides.0.iter().map(|(k, v)| (*k, v.clone())));
    t
}

/// Task kinds that integration events make on a row (`tasks_for_event`), in Settings order.
pub const EVENT_TASK_KINDS: [TaskKind; 13] = [
    TaskKind::AddressComment,
    TaskKind::TriageComment,
    TaskKind::FixCi,
    TaskKind::FixTests,
    TaskKind::ResolveConflict,
    TaskKind::UpdateBranch,
    TaskKind::Merge,
    TaskKind::CleanupReady,
    TaskKind::CleanupMerged,
    TaskKind::Mention,
    TaskKind::ClaudeMention,
    TaskKind::ReReview,
    TaskKind::AwaitAuthor,
];

/// Tasks a new row starts with, each depending on the one before unless marked parallel.
/// `templates` overrides the defaults per row kind.
pub fn pipeline_for(row: &Row, templates: &PipelineTemplates) -> Vec<NewTask> {
    let steps = templates
        .0
        .get(&row.kind)
        .cloned()
        .or_else(|| default_pipelines().0.remove(&row.kind))
        .unwrap_or_default();
    steps
        .into_iter()
        .enumerate()
        .map(|(i, step)| {
            let kind = review_kind(step.kind, row.yolo);
            NewTask {
                row_id: row.id.clone(),
                kind,
                title: match step.title {
                    Some(t) if kind == step.kind => t,
                    _ => kind.label().to_owned(),
                },
                body_md: String::new(),
                assignee: (role_for(kind) == AgentRole::Human).then(AgentId::me),
                depends_on: Vec::new(),
                after_previous: i > 0 && !step.parallel,
                origin: TaskOrigin::Pipeline,
                url: None,
                from_bot: false,
            }
        })
        .collect()
}

/// A YOLO row's Human review is a Signoff, and back again when YOLO is switched off (U9).
pub fn review_kind(kind: TaskKind, yolo: bool) -> TaskKind {
    match (kind, yolo) {
        (TaskKind::HumanReview, true) => TaskKind::Signoff,
        (TaskKind::Signoff, false) => TaskKind::HumanReview,
        (k, _) => k,
    }
}

/// Turns new tasks into stored tasks: ids, order after existing ones, `after_previous` resolved.
/// Run [`settle`] afterwards so tasks that need me start Blocked.
pub fn build_tasks(
    new: Vec<NewTask>,
    existing: &[Task],
    now: Timestamp,
    mut next_id: impl FnMut() -> TaskId,
) -> Vec<Task> {
    let base = new
        .first()
        .map(|n| {
            existing
                .iter()
                .filter(|t| t.row_id == n.row_id)
                .map(|t| t.order)
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(0);
    let first_seq = existing.iter().map(|t| t.seq).max().unwrap_or(0) + 1;
    let mut out: Vec<Task> = Vec::with_capacity(new.len());
    for (i, n) in (1_i64..).zip(new) {
        let mut depends_on = n.depends_on;
        if n.after_previous
            && let Some(prev) = out.last()
        {
            depends_on.push(prev.id.clone());
        }
        out.push(Task {
            id: next_id(),
            row_id: n.row_id,
            kind: n.kind,
            title: n.title,
            body_md: n.body_md,
            status: TaskStatus::Waiting,
            block: None,
            resolution: None,
            assignee: n.assignee,
            depends_on,
            origin: n.origin,
            session: None,
            order: base + i,
            url: n.url,
            created_at: now,
            answer: None,
            verdict: None,
            seq: first_seq + i as u64 - 1,
            from_bot: n.from_bot,
            reply: None,
            waits: None,
        });
    }
    out
}

/// True when every dependency of `task` is closed.
pub fn deps_closed(task: &Task, all: &[Task]) -> bool {
    task.depends_on.iter().all(|d| {
        all.iter()
            .find(|t| &t.id == d)
            .is_none_or(|t| t.status == TaskStatus::Closed)
    })
}

/// A waiting task nothing holds back: every task and row it depends on is closed, its row is
/// open and not on hold, and it is not snoozed. The board's Available column and the scheduler
/// both use this, so they always agree; the scheduler also skips tasks assigned to me.
/// `AwaitAuthor` never is: it waits on the PR author, and turns into `CheckReply` when they answer.
pub fn is_available(
    task: &Task,
    rows: &[Row],
    tasks: &[Task],
    snoozed: &std::collections::HashSet<TaskId>,
) -> bool {
    // The engine starts its own kinds (see `settle`); no agent ever takes them.
    if task.status != TaskStatus::Waiting
        || task.kind == TaskKind::AwaitAuthor
        || task.kind.runs_in_engine()
    {
        return false;
    }
    let find = |id: &RowId| rows.iter().find(|r| &r.id == id);
    let Some(row) = find(&task.row_id) else {
        return false;
    };
    !snoozed.contains(&task.id)
        && deps_closed(task, tasks)
        && row.is_open()
        && !row.hold
        && row
            .depends_on
            .iter()
            .all(|d| find(d).is_none_or(|r| !r.is_open()))
}

/// Why a waiting task needs me now, if it does.
///
/// Blocked means "needs you": a ready `HumanReview`, `ReReview`, `Merge` or `Mention` assigned to me.
/// `Manual` tasks assigned to me stay in Waiting until I start them.
pub fn needs_me(task: &Task, all: &[Task]) -> Option<BlockReason> {
    if task.status != TaskStatus::Waiting || !task.is_assigned_to_me() || !deps_closed(task, all) {
        return None;
    }
    match task.kind {
        TaskKind::HumanReview | TaskKind::ReReview => Some(BlockReason::HumanReview),
        TaskKind::Signoff => Some(BlockReason::Signoff),
        // A pipeline Merge is shown from the start but waits for merge-ready, which sets its url.
        TaskKind::Merge if task.origin == TaskOrigin::Pipeline && task.url.is_none() => None,
        TaskKind::Merge if task.waits.is_some() => None,
        TaskKind::Merge => Some(BlockReason::MergeDecision),
        TaskKind::Mention => Some(BlockReason::Mention {
            url: task.url.clone().unwrap_or_default(),
        }),
        _ => None,
    }
}

/// Moves every waiting task that now needs me to Blocked, and every ready task that runs
/// remotely (a Claude mention) or in the engine (raise PR, mark ready) to In progress.
/// Returns the ids it changed.
pub fn settle(tasks: &mut [Task]) -> Vec<TaskId> {
    let promote: Vec<(usize, Option<BlockReason>)> = tasks
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            if let Some(r) = needs_me(t, tasks) {
                return Some((i, Some(r)));
            }
            let remote = t.status == TaskStatus::Waiting
                && (t.kind.runs_remotely() || t.kind.runs_in_engine())
                && deps_closed(t, tasks);
            remote.then_some((i, None))
        })
        .collect();
    promote
        .into_iter()
        .map(|(i, reason)| {
            tasks[i].status = match reason {
                Some(_) => TaskStatus::Blocked,
                None => TaskStatus::InProgress,
            };
            tasks[i].block = reason;
            tasks[i].id.clone()
        })
        .collect()
}

/// Which phase a task kind shows as on the stepper.
pub fn phase_of(kind: TaskKind) -> Phase {
    use TaskKind::*;
    match kind {
        Research | Investigate | Split | Reproduce => Phase::Research,
        Plan | FillTfs => Phase::Plan,
        Review | CodeReview | PrSummary | AwaitAuthor | CheckReply => Phase::Review,
        Test | Validate | Evidence | VerifyMatrix => Phase::Test,
        HumanReview | Signoff | Merge | ReReview | MarkReady => Phase::HumanReview,
        Develop | Fix | AddressComment | FixCi | FixTests | ResolveConflict | UpdateBranch
        | Mention | ClaudeMention | CleanupReady | CleanupMerged | Manual | TriageComment
        | RaiseDraftPr => Phase::Development,
    }
}

/// The stepper position: the phase of the first open pipeline task.
///
/// Rows without pipeline tasks (work item, personal) use all their tasks, and so do prompt
/// rows, whose real work is the tasks their planning agent creates.
/// Nothing started means proposed; a closed row, or nothing left open, means complete.
pub fn derive_phase(row: &Row, tasks: &[Task]) -> Phase {
    if !row.is_open() {
        return Phase::Complete;
    }
    let mut own: Vec<&Task> = tasks.iter().filter(|t| t.row_id == row.id).collect();
    own.sort_by_key(|t| t.order);
    let pipeline: Vec<&Task> = own
        .iter()
        .copied()
        .filter(|t| t.origin == TaskOrigin::Pipeline)
        .collect();
    let considered = if pipeline.is_empty() || row.kind == RowKind::Prompt {
        own
    } else {
        pipeline
    };
    if considered.iter().all(|t| t.status == TaskStatus::Waiting) {
        return Phase::Proposed;
    }
    considered
        .iter()
        .find(|t| t.is_open())
        .map_or(Phase::Complete, |t| phase_of(t.kind))
}

/// Why a status change happens. Each cause allows specific moves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TransitionCause {
    /// Waiting to In progress: an agent or I picked it up.
    Start { session: Option<SessionId> },
    /// To Blocked: it needs me.
    Block { reason: BlockReason },
    /// Blocked to In progress: I answered and the session carries on.
    Resume,
    /// In progress or Blocked back to Waiting: interrupted, or the answer waits for a slot.
    Requeue,
    /// To Closed.
    Close { resolution: Resolution },
    /// Closed to Waiting.
    Reopen,
    /// An open Claude mention to Answered: Claude replied, and it is mine to read.
    Answered { answer: ClaudeAnswer },
}

impl TransitionCause {
    fn target(&self) -> TaskStatus {
        match self {
            TransitionCause::Start { .. } | TransitionCause::Resume => TaskStatus::InProgress,
            TransitionCause::Block { .. } => TaskStatus::Blocked,
            TransitionCause::Requeue | TransitionCause::Reopen => TaskStatus::Waiting,
            TransitionCause::Close { .. } => TaskStatus::Closed,
            TransitionCause::Answered { .. } => TaskStatus::Answered,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuleError {
    #[error("a task cannot go from {from:?} to {to:?}")]
    IllegalTransition { from: TaskStatus, to: TaskStatus },
    #[error("cause {cause} does not lead to {to:?}")]
    CauseMismatch { to: TaskStatus, cause: String },
}

/// Applies a status change, or rejects it. Closed tasks only leave Closed by reopening.
pub fn transition(task: &Task, to: TaskStatus, why: TransitionCause) -> Result<Task, RuleError> {
    use TaskStatus::*;
    if why.target() != to {
        return Err(RuleError::CauseMismatch {
            to,
            cause: format!("{why:?}"),
        });
    }
    let from = task.status;
    let allowed = match &why {
        TransitionCause::Start { .. } => from == Waiting,
        TransitionCause::Block { .. } => from != Closed,
        TransitionCause::Resume => from == Blocked,
        TransitionCause::Requeue => matches!(from, InProgress | Blocked),
        TransitionCause::Close { .. } => from != Closed,
        TransitionCause::Reopen => from == Closed,
        TransitionCause::Answered { .. } => {
            task.kind == TaskKind::ClaudeMention && !matches!(from, Closed | Answered)
        }
    };
    if !allowed {
        return Err(RuleError::IllegalTransition { from, to });
    }
    let mut t = task.clone();
    t.status = to;
    if to != Blocked {
        t.block = None;
    }
    match why {
        TransitionCause::Start { session } => {
            if session.is_some() {
                t.session = session;
            }
        }
        TransitionCause::Block { reason } => t.block = Some(reason),
        TransitionCause::Close { resolution } => t.resolution = Some(resolution),
        TransitionCause::Reopen => t.resolution = None,
        TransitionCause::Answered { answer } => {
            t.answer = Some(answer);
            t.assignee = Some(AgentId::me());
        }
        TransitionCause::Resume | TransitionCause::Requeue => {}
    }
    Ok(t)
}

/// Kinds that only need one open copy per row, whatever the event key.
fn one_open_per_row(kind: TaskKind) -> bool {
    matches!(
        kind,
        TaskKind::Merge
            | TaskKind::FixCi
            | TaskKind::FixTests
            | TaskKind::ResolveConflict
            | TaskKind::UpdateBranch
            | TaskKind::ReReview
    )
}

/// Whether my review comment asks the author to change something, or is an FYI, nit or
/// question. A suggestion block always asks; anything unclear counts as asking.
pub fn comment_wants_change(body: &str) -> bool {
    let b = body.trim().to_lowercase();
    if b.contains("```suggestion") {
        return true;
    }
    // Conventional-comment labels and their common short forms, like `nit:` or `(fyi)`.
    const SOFT: [&str; 14] = [
        "nit",
        "nitpick",
        "fyi",
        "question",
        "q",
        "praise",
        "thought",
        "note",
        "optional",
        "non-blocking",
        "nonblocking",
        "minor",
        "curious",
        "lgtm",
    ];
    let start = b.trim_start_matches(|c: char| !c.is_alphanumeric());
    let head: String = start
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '-')
        .collect();
    let rest = &start[head.len()..];
    let labelled =
        rest.is_empty() || rest.starts_with([':', ')', ']', ',']) || rest.starts_with(" -");
    if labelled && SOFT.contains(&head.as_str()) {
        return false;
    }
    if b.contains("(non-blocking)") || b.contains("no action needed") || b.contains("just fyi") {
        return false;
    }
    // A plain question is a question; "can you rename this?" is a request.
    const ASKS: [&str; 7] = [
        "can you",
        "could you",
        "would you",
        "please",
        "should we",
        "should this",
        "why not",
    ];
    !(b.ends_with('?') && !ASKS.iter().any(|a| b.starts_with(a)))
}

fn short(s: &str) -> String {
    const MAX: usize = 60;
    let s = s.lines().next().unwrap_or("").trim();
    if s.chars().count() <= MAX {
        s.to_owned()
    } else {
        format!("{}...", s.chars().take(MAX).collect::<String>())
    }
}

/// Dynamic tasks for an event, skipping any whose origin key already exists.
///
/// Only rows that own their PR (feature, bug) get repair, merge and cleanup tasks.
/// Every row kind gets mention and Claude mention tasks. Nothing by `me` creates a task,
/// except my own `@claude` comment, and only mine does.
pub fn tasks_for_event(
    row: &Row,
    tasks: &[Task],
    ev: &IntegrationEvent,
    me: &Identity,
) -> Vec<NewTask> {
    if !row.is_open() {
        return Vec::new();
    }
    let own: Vec<&Task> = tasks.iter().filter(|t| t.row_id == row.id).collect();
    let seen = own
        .iter()
        .any(|t| matches!(&t.origin, TaskOrigin::Event { key } if key == &ev.key));
    if seen {
        return Vec::new();
    }
    let owns_pr = matches!(row.kind, RowKind::Feature | RowKind::Bug);
    let plan: Option<(TaskKind, String, String, Option<String>)> = match &ev.kind {
        // A bot's thread is fixed and resolved by an agent; a person's is judged, then I decide.
        EventKind::ReviewThread {
            author,
            is_bot,
            excerpt,
            url,
            ..
        } if owns_pr && !me.is(author) => {
            let (kind, account) = match is_bot {
                true => (TaskKind::AddressComment, "bot account"),
                false => (TaskKind::TriageComment, "user account"),
            };
            Some((
                kind,
                format!("Comment from {author}: {}", short(excerpt)),
                format!("{excerpt}\n\nAuthor: {author} ({account})"),
                Some(url.clone()),
            ))
        }
        EventKind::CiFailed { checks, .. } if owns_pr => Some((
            TaskKind::FixCi,
            format!("Fix CI: {}", checks.join(", ")),
            String::new(),
            None,
        )),
        EventKind::TestsFailed { checks, .. } if owns_pr => Some((
            TaskKind::FixTests,
            format!("Fix tests: {}", checks.join(", ")),
            String::new(),
            None,
        )),
        EventKind::MergeConflict { .. } if owns_pr => Some((
            TaskKind::ResolveConflict,
            "Resolve merge conflict".into(),
            String::new(),
            None,
        )),
        // Merging the base in can reset approvals, so the human starts it (`row.update_branch`).
        EventKind::BranchBehind { .. } => None,
        EventKind::PrMergeReady { .. } if owns_pr => {
            Some((TaskKind::Merge, "Merge PR".into(), String::new(), None))
        }
        EventKind::PrReady if owns_pr => Some((
            TaskKind::CleanupReady,
            TaskKind::CleanupReady.label().into(),
            String::new(),
            None,
        )),
        EventKind::PrMerged if owns_pr => Some((
            TaskKind::CleanupMerged,
            TaskKind::CleanupMerged.label().into(),
            String::new(),
            None,
        )),
        EventKind::Mention {
            author,
            excerpt,
            url,
        } if !me.is(author) => Some((
            TaskKind::Mention,
            format!("{author} mentioned you: {}", short(excerpt)),
            excerpt.clone(),
            Some(url.clone()),
        )),
        // Only my own @claude comments: Claude works for me, not for everyone.
        EventKind::ClaudeMention {
            author,
            excerpt,
            url,
            ..
        } if me.is(author) => Some((
            TaskKind::ClaudeMention,
            short(&mention_question(excerpt)),
            excerpt.clone(),
            Some(url.clone()),
        )),
        EventKind::MyApprovalReset { head_sha } => Some((
            TaskKind::ReReview,
            "Review again: your approval was reset".into(),
            format!(
                "Your approval stopped counting (dismissed, or reset by new commits). \
                 The PR is now at `{}`. Review the changes and approve again.",
                head_sha.chars().take(7).collect::<String>()
            ),
            None,
        )),
        EventKind::MyReviewComment {
            excerpt,
            url,
            wants_change: true,
            ..
        } => Some((
            TaskKind::AwaitAuthor,
            format!("Waiting on author: {}", short(excerpt)),
            format!("My review comment:\n\n> {excerpt}"),
            Some(url.clone()),
        )),
        _ => None,
    };
    let Some((kind, title, body_md, url)) = plan else {
        return Vec::new();
    };
    if one_open_per_row(kind) && own.iter().any(|t| t.kind == kind && t.is_open()) {
        return Vec::new();
    }
    vec![NewTask {
        row_id: row.id.clone(),
        kind,
        title,
        body_md,
        // A Claude mention is nobody's until Claude answers it.
        assignee: (role_for(kind) == AgentRole::Human && !kind.runs_remotely()).then(AgentId::me),
        depends_on: Vec::new(),
        after_previous: false,
        origin: TaskOrigin::Event {
            key: ev.key.clone(),
        },
        url,
        from_bot: matches!(ev.kind, EventKind::ReviewThread { is_bot: true, .. }),
    }]
}

/// For a `ClaudeAnswered` event: the row's open Claude mention task it answers, and the answer.
pub fn claude_answer_for(
    row: &RowId,
    tasks: &[Task],
    ev: &IntegrationEvent,
) -> Option<(TaskId, ClaudeAnswer)> {
    let EventKind::ClaudeAnswered {
        comment_id,
        author,
        excerpt,
        url,
        body,
    } = &ev.kind
    else {
        return None;
    };
    let key = claude_mention_key(&ev.target, comment_id);
    let task = tasks.iter().find(|t| {
        &t.row_id == row
            && t.kind == TaskKind::ClaudeMention
            && !matches!(t.status, TaskStatus::Closed | TaskStatus::Answered)
            && matches!(&t.origin, TaskOrigin::Event { key: k } if k == &key)
    })?;
    let answer = ClaudeAnswer {
        author: author.clone(),
        excerpt: excerpt.clone(),
        url: url.clone(),
        at: ev.at,
        body: body.clone(),
    };
    Some((task.id.clone(), answer))
}

/// What the `CheckReply` agent is told, after my comment and the author's answer.
const CHECK_REPLY_BRIEF: &str = "Check the author's answer to this review comment. Do not change, create or \
commit any files, and do not reply on the PR. Read the whole thread with `pabrica api pr.get` and the code \
it points at now. Then call `task.block` with your verdict, which the reviewer verifies:\n\
1. Was the change made, or does the reply give a good reason not to? Yes, partly or no.\n\
2. Is the change right? Point at anything still wrong or missing.";

/// For a `MyCommentAnswered` event: the row's `AwaitAuthor` task for that thread, turned into a
/// `CheckReply` an agent can pick up. Keeps its id, origin and history.
pub fn check_reply_for(row: &RowId, tasks: &[Task], ev: &IntegrationEvent) -> Option<Task> {
    let EventKind::MyCommentAnswered {
        thread_id,
        reply_id,
        author,
        excerpt,
        url,
    } = &ev.kind
    else {
        return None;
    };
    let key = my_comment_key(&ev.target, thread_id);
    let mut t = tasks
        .iter()
        .find(|t| {
            &t.row_id == row
                && t.kind == TaskKind::AwaitAuthor
                && t.status == TaskStatus::Waiting
                && matches!(&t.origin, TaskOrigin::Event { key: k } if k == &key)
        })?
        .clone();
    let answer = match reply_id.as_str() {
        "outdated" => "The code under the comment changed.".to_owned(),
        _ => format!("{author} replied ({url}):\n\n> {excerpt}"),
    };
    t.kind = TaskKind::CheckReply;
    t.title = t.title.replacen("Waiting on author", "Check reply", 1);
    t.body_md = format!("{CHECK_REPLY_BRIEF}\n\n{}\n\n{answer}", t.body_md);
    t.assignee = None;
    Some(t)
}

/// The row's open tasks for my thread `thread_id` that nobody works on yet, for closing when
/// the thread is resolved.
pub fn my_comment_tasks(
    row: &RowId,
    tasks: &[Task],
    target: &crate::refs::EntityRef,
    thread_id: &str,
) -> Vec<TaskId> {
    let key = my_comment_key(target, thread_id);
    tasks
        .iter()
        .filter(|t| {
            &t.row_id == row
                && matches!(t.kind, TaskKind::AwaitAuthor | TaskKind::CheckReply)
                && t.status == TaskStatus::Waiting
                && matches!(&t.origin, TaskOrigin::Event { key: k } if k == &key)
        })
        .map(|t| t.id.clone())
        .collect()
}

/// True when the row should close.
///
/// PR review rows close when their PR merges or closes. Work item rows never close by
/// themselves. Other rows close when their PR has merged (or they have no PR) and no
/// task is open.
pub fn row_should_close(row: &Row, tasks: &[Task], pr: Option<&PrSnapshot>) -> bool {
    if !row.is_open() {
        return false;
    }
    let mut own = tasks.iter().filter(|t| t.row_id == row.id).peekable();
    let has_tasks = own.peek().is_some();
    let any_open = own.any(Task::is_open);
    match row.kind {
        RowKind::PrReview => pr.is_some_and(PrSnapshot::is_done),
        RowKind::WorkItem => false,
        RowKind::Feature
        | RowKind::Bug
        | RowKind::Personal
        | RowKind::Prompt
        | RowKind::Pabrica => match (&row.pr, pr) {
            (None, _) => has_tasks && !any_open,
            (Some(_), Some(p)) => p.state == PrState::Merged && !any_open,
            (Some(_), None) => false,
        },
    }
}

/// Approved, green, mergeable and not a draft.
pub fn is_merge_ready(s: &PrSnapshot) -> bool {
    s.state == PrState::Open
        && !s.draft
        && s.review == ReviewDecision::Approved
        && s.checks == CheckRollup::Success
        && s.mergeable == Mergeable::Mergeable
}

/// What dragging a task to another column does, once `check_move` allows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveStep {
    /// Already there.
    Stay,
    Close,
    Reopen,
    /// Back to the queue; the engine stops any running session first.
    Requeue,
    /// I take it and start it; `reopen` when it was closed.
    Start {
        reopen: bool,
    },
}

/// `task.move`: whether I may drag `task` to `to`, and what that does.
pub fn check_move(task: &Task, to: TaskStatus) -> Result<MoveStep, EngineError> {
    use TaskStatus::*;
    let rule = |m: &str| Err(EngineError::new(ErrorCode::Rule, m));
    // A remote task (@claude on GitHub) may still be closed by hand: nothing local runs it.
    // Human review, Signoff and Merge drag like any task; a drop on Closed leaves the PR alone.
    if task.kind.runs_remotely() && to != Closed {
        return rule("use the buttons in the task's detail pane for this task");
    }
    match (task.status, to) {
        (from, to) if from == to => Ok(MoveStep::Stay),
        (_, Closed) => Ok(MoveStep::Close),
        (Closed, Waiting) => Ok(MoveStep::Reopen),
        (InProgress | Blocked, Waiting) => Ok(MoveStep::Requeue),
        (Waiting | Closed, InProgress) => Ok(MoveStep::Start {
            reopen: task.status == Closed,
        }),
        (Blocked, InProgress) => rule("answer it in the task's detail pane"),
        _ => rule("a task can be moved to waiting, in_progress or closed"),
    }
}

/// `task.assign`: whether `agent` (or nobody) may take `task`. The engine also refuses
/// while another agent's session is running it.
pub fn check_assign(
    task: &Task,
    agent: Option<&AgentId>,
    roster: &[Agent],
) -> Result<(), EngineError> {
    let rule = |m: String| Err(EngineError::new(ErrorCode::Rule, m));
    if !task.is_open() {
        return rule("the task is closed".into());
    }
    if task.kind.runs_remotely() {
        return rule("the Claude app answers this task".into());
    }
    if let Some(a) = agent {
        let Some(found) = roster.iter().find(|x| &x.id == a) else {
            return Err(EngineError::new(
                ErrorCode::NotFound,
                format!("no agent {a}"),
            ));
        };
        if !found.enabled {
            return rule(format!("{} is disabled", found.name));
        }
    }
    // Approvals and merges stay mine (D11).
    if role_for(task.kind) == AgentRole::Human && !agent.is_some_and(AgentId::is_me) {
        return rule(format!(
            "a {} task can only be assigned to me",
            task.kind.label()
        ));
    }
    Ok(())
}

/// A task added to a closed row would wait for ever.
pub fn check_row_open(row: &Row) -> Result<(), EngineError> {
    let closed = "The row is closed. Reopen it first.";
    match row.is_open() {
        true => Ok(()),
        false => Err(EngineError::new(ErrorCode::Rule, closed)),
    }
}

/// Whether an agent ever reads a note on this kind of task.
pub fn agent_reads(kind: TaskKind) -> bool {
    role_for(kind) != AgentRole::Human && !kind.runs_in_engine() && kind != TaskKind::AwaitAuthor
}

/// Why a Verify matrix task waits before it has anywhere to run.
pub const NO_ENVIRONMENTS: &str = "No test environments are set up. Add them in Settings → Verification. The check starts by itself then.";

/// Whether `task` is a Verify matrix that waits for test environments.
pub fn waits_for_envs(task: &Task) -> bool {
    // Only the start: one saved by an older version ends in other words.
    let is = |text: &str| text.starts_with("No test environments are set up.");
    task.kind == TaskKind::VerifyMatrix
        && matches!(&task.block, Some(BlockReason::Question { text, .. }) if is(text))
}

/// `task.reply`: whether a note on `task` reaches an agent. The error says what to do instead.
pub fn check_reply(task: &Task) -> Result<(), EngineError> {
    let rule = |m: &str| Err(EngineError::new(ErrorCode::Rule, m));
    let failed = matches!(task.block, Some(BlockReason::AgentFailed { .. }));
    match (task.kind, task.status) {
        // The agent that wrote the report answers a follow-up.
        (TaskKind::PrSummary | TaskKind::CodeReview, TaskStatus::Closed)
            if task.session.is_some() && task.resolution == Some(Resolution::Done) =>
        {
            Ok(())
        }
        _ if waits_for_envs(task) => rule(
            "No agent has started, so no one reads a note. Add the test environments in Settings → Verification.",
        ),
        (_, TaskStatus::Closed) => rule("The task is closed. Reopen it first."),
        (TaskKind::HumanReview, _) => rule(
            "No agent works on this task. Send back opens Develop or Fix again with your note.",
        ),
        (TaskKind::Signoff, _) => {
            rule("No agent works on this task. Reject a decision to send a note with it.")
        }
        (TaskKind::Mention | TaskKind::ReReview | TaskKind::Merge, _) => {
            rule("No agent works on this task. Ask Claude about the PR instead.")
        }
        (k, _) if !agent_reads(k) => rule("No agent works on this task, so no one reads a note."),
        (TaskKind::TriageComment, TaskStatus::Blocked)
            if task.block != Some(BlockReason::ReplyDraft) =>
        {
            // Its agent has finished; Fix it starts another.
            rule("Choose Fix it or Dismiss. The reply box text goes with Fix it as a note.")
        }
        // The agent's plan or draft waits on me: it runs again with the note.
        (TaskKind::Plan, _) if task.block == Some(BlockReason::PlanReview) => Ok(()),
        (TaskKind::FillTfs, _) if failed || task.block == Some(BlockReason::WorkItemDraft) => {
            Ok(())
        }
        _ if task.block == Some(BlockReason::ReplyDraft) => Ok(()),
        _ if task.is_assigned_to_me() && task.session.is_none() => {
            rule("This task is yours and no agent has worked on it. Assign it to an agent first.")
        }
        (_, TaskStatus::InProgress) => {
            rule("The agent is working and reads no note now. Reply when it asks or has finished.")
        }
        _ => Ok(()),
    }
}

/// Params that parse but make no sense: a blank title, a reminder before no due date, an
/// unknown actor. The engine and the fake engine both refuse these.
pub fn check_params(cmd: &crate::protocol::Command) -> Result<(), EngineError> {
    use crate::protocol::Command::*;
    let bad = |m: &str| Err(EngineError::new(ErrorCode::InvalidParams, m));
    let blank = |s: &str| s.trim().is_empty();
    let blank_patch = |t: &Option<String>| t.as_deref().is_some_and(blank);
    match cmd {
        RowCreate(n) if blank(&n.title) => bad("title must not be blank"),
        TaskCreate(n) if blank(&n.title) => bad("title must not be blank"),
        TodoCreate(n) if blank(&n.title) => bad("title must not be blank"),
        ArtifactAdd(a) if blank(&a.title) => bad("title must not be blank"),
        Notify { title, .. } if blank(title) => bad("title must not be blank"),
        RowUpdate { patch, .. } if blank_patch(&patch.title) => bad("title must not be blank"),
        TaskUpdate { patch, .. } if blank_patch(&patch.title) => bad("title must not be blank"),
        TodoUpdate { patch, .. } if blank_patch(&patch.title) => bad("title must not be blank"),
        TodoCreate(n) => n
            .reminders
            .iter()
            .try_for_each(|w| check_reminder(w, n.due_at)),
        ActionsList(f)
            if f.actor
                .as_deref()
                .is_some_and(|a| !crate::actions::ACTOR_KINDS.contains(&a)) =>
        {
            bad("actor must be me, agent, ask_claude, integration, api or system")
        }
        WorkItemChange { items } => check_changes(items),
        _ => Ok(()),
    }
}

/// As many work items as one question can show and I can read.
const MAX_CHANGES: usize = 20;

fn check_changes(items: &[crate::model::WorkItemChange]) -> Result<(), EngineError> {
    let bad = |m: String| Err(EngineError::new(ErrorCode::InvalidParams, m));
    if items.is_empty() || items.len() > MAX_CHANGES {
        return bad(format!("give 1 to {MAX_CHANGES} work items"));
    }
    for (i, c) in items.iter().enumerate() {
        let n = c.wi.id;
        let same =
            |o: &crate::model::WorkItemChange| o.wi.id == n && o.wi.provider == c.wi.provider;
        if items[..i].iter().any(same) {
            return bad(format!(
                "work item {n} is there twice; put its changes together"
            ));
        }
        if c.comment.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return bad(format!("the comment on {n} is blank"));
        }
        if c.fields.is_empty() && c.comment.is_none() {
            return bad(format!("work item {n} has no change"));
        }
        for (n_before, f) in c.fields.keys().enumerate() {
            let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
            if !f.contains('.') || !f.chars().all(plain) {
                return bad(format!(
                    "{f:?} is not a field reference name, such as System.State"
                ));
            }
            if f.eq_ignore_ascii_case("System.History") {
                return bad("put a comment in `comment`, not in System.History".into());
            }
            // The server ignores case, so two spellings are one field.
            let mut before = c.fields.keys().take(n_before);
            if before.any(|b| b.eq_ignore_ascii_case(f)) {
                return bad(format!("{f} is there twice on {n}"));
            }
        }
    }
    Ok(())
}

/// A reminder "before due" needs a todo with a due date, or it never fires.
pub fn check_reminder(
    when: &crate::todo::ReminderWhen,
    due: Option<Timestamp>,
) -> Result<(), EngineError> {
    match (when, due) {
        (crate::todo::ReminderWhen::BeforeDue { .. }, None) => Err(EngineError::new(
            ErrorCode::InvalidParams,
            "a before_due reminder needs the todo to have a due_at",
        )),
        _ => Ok(()),
    }
}

/// Which role a task kind needs.
pub fn role_for(kind: TaskKind) -> AgentRole {
    use TaskKind::*;
    match kind {
        Research | Plan | Split | Investigate | FillTfs => AgentRole::Architect,
        // The engine runs RaiseDraftPr and MarkReady; the role only fills the match.
        Develop | Fix | AddressComment | FixCi | ResolveConflict | UpdateBranch | CleanupReady
        | CleanupMerged | RaiseDraftPr | MarkReady => AgentRole::Developer,
        Review | CodeReview | PrSummary | TriageComment | AwaitAuthor | CheckReply => {
            AgentRole::Reviewer
        }
        Test | FixTests | Reproduce | Validate | Evidence | VerifyMatrix => AgentRole::Tester,
        HumanReview | Signoff | Mention | Merge | ClaudeMention | ReReview => AgentRole::Human,
        Manual => AgentRole::Dynamic,
    }
}

/// Whether the task edits the row's worktree. Only one writer per row runs at a time.
pub fn writes_worktree(kind: TaskKind) -> bool {
    use TaskKind::*;
    matches!(
        kind,
        Develop
            | Fix
            | Test
            | AddressComment
            | FixCi
            | FixTests
            | ResolveConflict
            | UpdateBranch
            | CleanupReady
            | CleanupMerged
            // A free-form prompt may edit files, so it takes the row's write lock too.
            | Manual
    )
}

/// The step an `Auto` feature or bug row starts at, from its PR: a draft is written and up
/// for Review, a ready one waits on my Human review. `None` runs the whole pipeline.
pub fn auto_start(row: RowKind, pr: &PrSnapshot) -> Option<TaskKind> {
    if !matches!(row, RowKind::Feature | RowKind::Bug) || pr.state != PrState::Open {
        return None;
    }
    Some(if pr.draft {
        TaskKind::Review
    } else {
        TaskKind::HumanReview
    })
}

/// Whether a task starts a fresh Claude session by default; config can override it. Plan carries
/// on Research's session and repairs carry on Develop's, so they keep the context.
pub fn default_clean_session(kind: TaskKind) -> bool {
    !(kind == TaskKind::Plan || kind.is_repair())
}

/// Default model for dynamic agents; config can override it.
pub fn default_model(kind: TaskKind) -> &'static str {
    use TaskKind::*;
    match kind {
        Research | Plan | Split | Review | CodeReview | Investigate | FillTfs => "fable",
        _ => "opus",
    }
}

/// Whether an agent with `role` may take a task of `kind`.
pub fn role_fits(role: AgentRole, kind: TaskKind) -> bool {
    let need = role_for(kind);
    role == need || (role == AgentRole::Dynamic && need != AgentRole::Human)
}

/// The skill a task kind needs, or `None` for work only I do.
pub fn skill_for(kind: TaskKind) -> Option<Skill> {
    use TaskKind::*;
    // No `_` arm: every new kind must be classified here.
    match kind {
        Research | Plan | Split | Investigate | FillTfs => Some(Skill::Plan),
        Develop | Fix | AddressComment | FixCi | ResolveConflict | FixTests | Manual => {
            Some(Skill::Develop)
        }
        Review | CodeReview | TriageComment | CheckReply | AwaitAuthor => Some(Skill::Review),
        Test | Reproduce | Evidence | VerifyMatrix => Some(Skill::Test),
        Validate => Some(Skill::Validate),
        UpdateBranch | CleanupReady | CleanupMerged | PrSummary | RaiseDraftPr | MarkReady => {
            Some(Skill::Chore)
        }
        HumanReview | Signoff | Mention | Merge | ClaudeMention | ReReview => None,
    }
}

/// Whether `agent` may take a task of `kind`: it is not me and has the skill the kind needs.
pub fn agent_fits(agent: &Agent, kind: TaskKind) -> bool {
    skill_for(kind).is_some_and(|s| agent.skill_set().contains(&s))
}

/// The fitting agent with the fewest skills, earliest in roster order on a tie.
/// The specialist takes the work, so a broad (costly) agent stays free for work only it can do.
pub fn best_fit<'a>(
    agents: impl IntoIterator<Item = &'a Agent>,
    kind: TaskKind,
) -> Option<&'a Agent> {
    agents
        .into_iter()
        .filter(|a| agent_fits(a, kind))
        .min_by_key(|a| a.skill_set().len())
}

/// Repos ranked by how often rows use them, each row's weight halving every 30 days.
/// Often beats latest: three rows last month outrank one row today.
pub fn repo_ranking<'a>(rows: impl IntoIterator<Item = &'a Row>, now: Timestamp) -> Vec<RepoId> {
    let mut score: Vec<(RepoId, f64, Timestamp)> = Vec::new();
    for r in rows {
        let Some(repo) = &r.repo else { continue };
        let days = (now - r.created_at).num_seconds().max(0) as f64 / 86_400.0;
        let w = 0.5f64.powf(days / 30.0);
        match score.iter_mut().find(|(id, ..)| id == repo) {
            Some((_, s, last)) => (*s, *last) = (*s + w, (*last).max(r.created_at)),
            None => score.push((repo.clone(), w, r.created_at)),
        }
    }
    score.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.2.cmp(&a.2)));
    score.into_iter().map(|(id, ..)| id).collect()
}

/// The title a row made from a link should take: its PR's, else its work item's.
/// Only a blank or URL title is replaced, plus a work item's title once the PR's arrives.
/// A work item typed by its id alone: `1234`, `#1234` or `AB#1234`.
pub fn bare_work_item_id(text: &str) -> Option<u64> {
    let t = text.trim();
    let t = t
        .strip_prefix("AB")
        .or_else(|| t.strip_prefix("ab"))
        .unwrap_or(t);
    let digits = t.strip_prefix('#').unwrap_or(t);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

pub fn inferred_title(title: &str, pr: Option<&str>, wi: Option<&str>) -> Option<String> {
    let t = title.trim();
    let placeholder = t.is_empty()
        || t.starts_with("http://")
        || t.starts_with("https://")
        || bare_work_item_id(t).is_some();
    let pick = if placeholder {
        pr.or(wi)
    } else {
        pr.filter(|_| wi == Some(t))
    };
    pick.filter(|p| !p.trim().is_empty() && *p != t)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refs::*;
    use chrono::TimeZone;

    #[test]
    fn a_work_item_id_alone_reads_in_its_three_forms() {
        for t in ["1234", " #1234 ", "AB#1234", "ab#1234"] {
            assert_eq!(bare_work_item_id(t), Some(1234), "{t}");
        }
        for t in ["", "#", "AB#", "12a", "AB#12 fix", "Fix 12"] {
            assert_eq!(bare_work_item_id(t), None, "{t}");
        }
        assert_eq!(
            inferred_title("AB#12", None, Some("Login bug")).as_deref(),
            Some("Login bug")
        );
    }

    #[test]
    fn a_row_from_a_link_takes_the_pr_title_then_the_work_item_title() {
        let url = "https://github.com/o/app/pull/7";
        assert_eq!(
            inferred_title(url, Some("Fix login"), Some("Bug 12")).as_deref(),
            Some("Fix login")
        );
        assert_eq!(
            inferred_title(url, None, Some("Bug 12")).as_deref(),
            Some("Bug 12")
        );
        assert_eq!(
            inferred_title("", Some("Fix login"), None).as_deref(),
            Some("Fix login")
        );
        assert_eq!(
            inferred_title("Bug 12", Some("Fix login"), Some("Bug 12")).as_deref(),
            Some("Fix login"),
            "the PR beats a work item title that landed first"
        );
        assert_eq!(
            inferred_title("My title", Some("Fix login"), Some("Bug 12")),
            None,
            "a typed title stays"
        );
        assert_eq!(inferred_title(url, None, None), None);
    }

    #[test]
    fn repos_rank_by_use_with_old_rows_fading() {
        let at = |repo: &str, days: i64| Row {
            repo: Some(repo.into()),
            created_at: now() - chrono::Duration::days(days),
            ..row(RowKind::Feature)
        };
        let rows = [
            at("often", 20),
            at("often", 25),
            at("often", 30),
            at("latest", 0),
            at("old", 400),
            at("old", 410),
        ];
        let ranked = repo_ranking(&rows, now());
        assert_eq!(
            ranked,
            vec!["often".into(), "latest".into(), "old".into()] as Vec<RepoId>
        );
        assert!(
            repo_ranking(&[row(RowKind::Personal)], now()).is_empty(),
            "rows with no repo do not count"
        );
    }

    fn now() -> Timestamp {
        chrono::Utc
            .with_ymd_and_hms(2026, 12, 16, 10, 0, 0)
            .unwrap()
    }

    fn row(kind: RowKind) -> Row {
        Row {
            id: RowId::from("row_1"),
            kind,
            title: "r".into(),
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
            created_at: now(),
            closed_at: None,
            seq: 1,
        }
    }

    fn ids() -> impl FnMut() -> TaskId {
        let mut n = 0;
        move || {
            n += 1;
            TaskId(format!("task_{n}"))
        }
    }

    fn start(row: &Row) -> Vec<Task> {
        let mut t = build_tasks(
            pipeline_for(row, &PipelineTemplates::default()),
            &[],
            now(),
            ids(),
        );
        settle(&mut t);
        t
    }

    fn me() -> Identity {
        Identity {
            provider: "github:github.com".into(),
            login: "octo-me".into(),
            display_name: None,
        }
    }

    fn close(tasks: &mut [Task], i: usize) {
        tasks[i] = transition(
            &tasks[i],
            TaskStatus::Closed,
            TransitionCause::Close {
                resolution: Resolution::Done,
            },
        )
        .unwrap();
    }

    fn pr_ref() -> PrRef {
        PrRef {
            provider: "github:github.com".into(),
            repo: "o/r".into(),
            number: 7,
        }
    }

    fn ev(kind: EventKind) -> IntegrationEvent {
        IntegrationEvent::new(EntityRef::Pr(pr_ref()), kind, now())
    }

    #[test]
    fn available_means_waiting_with_nothing_holding_it_back() {
        let r = row(RowKind::Feature);
        let mut tasks = start(&r);
        let none = std::collections::HashSet::new();
        let avail = |tasks: &[Task], rows: &[Row], snoozed: &std::collections::HashSet<TaskId>| {
            tasks
                .iter()
                .filter(|t| is_available(t, rows, tasks, snoozed))
                .map(|t| t.kind)
                .collect::<Vec<_>>()
        };
        let rows = vec![r.clone()];
        assert_eq!(
            avail(&tasks, &rows, &none),
            [TaskKind::Research],
            "Plan waits on Research"
        );
        close(&mut tasks, 0);
        assert_eq!(avail(&tasks, &rows, &none), [TaskKind::Plan]);
        let snoozed = [tasks[1].id.clone()].into_iter().collect();
        assert!(avail(&tasks, &rows, &snoozed).is_empty(), "snoozed");
        let mut held = r.clone();
        held.hold = true;
        assert!(avail(&tasks, &[held], &none).is_empty(), "row on hold");
        let mut first = r.clone();
        first.id = RowId::from("row_first");
        let mut after = r.clone();
        after.depends_on = vec![first.id.clone()];
        assert!(
            avail(&tasks, &[after.clone(), first.clone()], &none).is_empty(),
            "row dep open"
        );
        first.state = RowState::Closed;
        assert_eq!(
            avail(&tasks, &[after, first], &none),
            [TaskKind::Plan],
            "row dep closed"
        );
    }

    // ---- pipelines ----

    #[test]
    fn pipelines_match_the_plan() {
        let kinds = |k: RowKind| -> Vec<TaskKind> {
            pipeline_for(&row(k), &PipelineTemplates::default())
                .into_iter()
                .map(|t| t.kind)
                .collect()
        };
        use TaskKind::*;
        assert_eq!(
            kinds(RowKind::Feature),
            [
                Research,
                Plan,
                Develop,
                RaiseDraftPr,
                Review,
                Test,
                HumanReview,
                MarkReady,
                Merge
            ]
        );
        assert_eq!(
            kinds(RowKind::Bug),
            [
                Reproduce,
                Plan,
                FillTfs,
                Fix,
                RaiseDraftPr,
                Review,
                Validate,
                HumanReview,
                MarkReady,
                Merge
            ]
        );
        assert_eq!(kinds(RowKind::PrReview), [PrSummary, CodeReview]);
        assert!(kinds(RowKind::WorkItem).is_empty());
        assert!(kinds(RowKind::Personal).is_empty());
        assert_eq!(kinds(RowKind::Pabrica), [Develop]);
    }

    #[test]
    fn a_prompt_row_starts_with_one_planning_task_and_tracks_the_tasks_it_creates() {
        let r = row(RowKind::Prompt);
        let mut t = start(&r);
        assert_eq!(t.len(), 1);
        assert_eq!(
            (t[0].kind, t[0].title.as_str(), t[0].assignee.as_ref()),
            (TaskKind::Plan, "Break down the prompt", None)
        );
        close(&mut t, 0);
        let mut made = NewTask::manual(r.id.clone(), "Build it");
        made.kind = TaskKind::Develop;
        made.origin = TaskOrigin::Agent;
        let mut made = build_tasks(vec![made], &t, now(), || TaskId::from("task_made"));
        made[0].status = TaskStatus::InProgress;
        t.extend(made);
        // The planning task is closed, but the work it created is not, so the row is not done.
        assert_eq!(derive_phase(&r, &t), Phase::Development);
        assert!(!row_should_close(&r, &t, None));
    }

    #[test]
    fn pipeline_tasks_chain_except_parallel_steps() {
        let f = start(&row(RowKind::Feature));
        assert!(f[0].depends_on.is_empty());
        for w in f.windows(2) {
            assert_eq!(w[1].depends_on, vec![w[0].id.clone()]);
        }
        let human = f.last().unwrap();
        assert_eq!(human.assignee, Some(AgentId::me()));
        // Not ready yet, so not blocked.
        assert_eq!(human.status, TaskStatus::Waiting);

        let pr = start(&row(RowKind::PrReview));
        assert!(pr.iter().all(|t| t.depends_on.is_empty()));
    }

    #[test]
    fn pipeline_honours_template_overrides() {
        let t: PipelineTemplates =
            serde_json::from_str(r#"{"feature": ["plan", {"kind": "develop", "title": "Build"}]}"#)
                .unwrap();
        let tasks = pipeline_for(&row(RowKind::Feature), &t);
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[1].title, "Build");
        // Kinds the override does not mention keep their default.
        assert_eq!(pipeline_for(&row(RowKind::Bug), &t).len(), 10);
    }

    #[test]
    fn build_tasks_orders_after_existing() {
        let r = row(RowKind::Personal);
        let first = build_tasks(vec![NewTask::manual(r.id.clone(), "a")], &[], now(), ids());
        let mut next = ids();
        next();
        let second = build_tasks(
            vec![NewTask::manual(r.id.clone(), "b")],
            &first,
            now(),
            next,
        );
        assert_eq!(first[0].order, 1);
        assert_eq!(second[0].order, 2);
    }

    // ---- phases ----

    #[test]
    fn phase_walks_the_feature_pipeline() {
        let r = row(RowKind::Feature);
        let mut t = start(&r);
        assert_eq!(derive_phase(&r, &t), Phase::Proposed);
        t[0] = transition(
            &t[0],
            TaskStatus::InProgress,
            TransitionCause::Start { session: None },
        )
        .unwrap();
        assert_eq!(derive_phase(&r, &t), Phase::Research);
        // Research, Plan, Develop, RaiseDraftPr, Review, Test, HumanReview, MarkReady, Merge.
        let expected = [
            Phase::Plan,
            Phase::Development,
            Phase::Development,
            Phase::Review,
            Phase::Test,
            Phase::HumanReview,
            Phase::HumanReview,
            Phase::HumanReview,
            Phase::Complete,
        ];
        for (i, phase) in expected.into_iter().enumerate() {
            close(&mut t, i);
            assert_eq!(derive_phase(&r, &t), phase, "after closing task {i}");
        }
    }

    #[test]
    fn phase_follows_a_reopened_task() {
        let r = row(RowKind::Feature);
        let mut t = start(&r);
        for i in 0..5 {
            close(&mut t, i);
        }
        assert_eq!(derive_phase(&r, &t), Phase::Test);
        t[2] = transition(&t[2], TaskStatus::Waiting, TransitionCause::Reopen).unwrap();
        assert_eq!(derive_phase(&r, &t), Phase::Development);
    }

    #[test]
    fn phase_for_bug_and_pr_review() {
        let b = row(RowKind::Bug);
        let mut t = start(&b);
        close(&mut t, 0);
        assert_eq!(derive_phase(&b, &t), Phase::Plan);

        let p = row(RowKind::PrReview);
        let mut t = start(&p);
        assert_eq!(derive_phase(&p, &t), Phase::Proposed);
        close(&mut t, 0);
        assert_eq!(derive_phase(&p, &t), Phase::Review);
        close(&mut t, 1);
        assert_eq!(derive_phase(&p, &t), Phase::Complete);
    }

    #[test]
    fn phase_for_rows_without_a_pipeline() {
        for kind in [RowKind::WorkItem, RowKind::Personal] {
            let r = row(kind);
            assert_eq!(derive_phase(&r, &[]), Phase::Proposed);
            let mut t = build_tasks(
                vec![
                    NewTask::manual(r.id.clone(), "a"),
                    NewTask::manual(r.id.clone(), "b"),
                ],
                &[],
                now(),
                ids(),
            );
            assert_eq!(derive_phase(&r, &t), Phase::Proposed);
            close(&mut t, 0);
            assert_eq!(derive_phase(&r, &t), Phase::Development);
            close(&mut t, 1);
            assert_eq!(derive_phase(&r, &t), Phase::Complete);
        }
    }

    #[test]
    fn closed_row_is_complete() {
        let mut r = row(RowKind::Feature);
        let t = start(&r);
        r.state = RowState::Closed;
        assert_eq!(derive_phase(&r, &t), Phase::Complete);
    }

    #[test]
    fn dynamic_tasks_do_not_move_the_stepper() {
        let r = row(RowKind::Feature);
        let mut t = start(&r);
        close(&mut t, 0);
        let mut extra = build_tasks(
            tasks_for_event(
                &r,
                &t,
                &ev(EventKind::MergeConflict {
                    head_sha: "a".into(),
                }),
                &me(),
            ),
            &t,
            now(),
            || TaskId::from("task_x"),
        );
        t.append(&mut extra);
        assert_eq!(derive_phase(&r, &t), Phase::Plan);
    }

    // ---- blocked = needs me ----

    #[test]
    fn human_review_blocks_once_ready() {
        let r = row(RowKind::Feature);
        let mut t = start(&r);
        for i in 0..6 {
            close(&mut t, i);
        }
        let changed = settle(&mut t);
        assert_eq!(changed, vec![t[6].id.clone()]);
        assert_eq!(t[6].status, TaskStatus::Blocked);
        assert_eq!(t[6].block, Some(BlockReason::HumanReview));
        assert!(settle(&mut t).is_empty());
    }

    #[test]
    fn engine_kinds_start_by_themselves_and_no_agent_takes_them() {
        let r = row(RowKind::Bug);
        let mut t = start(&r);
        let rows = vec![r.clone()];
        let none = std::collections::HashSet::new();
        let i = t
            .iter()
            .position(|x| x.kind == TaskKind::RaiseDraftPr)
            .unwrap();
        for k in 0..i {
            close(&mut t, k);
        }
        assert!(!is_available(&t[i], &rows, &t, &none));
        assert_eq!(settle(&mut t), vec![t[i].id.clone()]);
        assert_eq!(t[i].status, TaskStatus::InProgress);
        assert_eq!(t[i].assignee, None);
        assert!(TaskKind::MarkReady.runs_in_engine() && !TaskKind::Fix.runs_in_engine());
    }

    #[test]
    fn a_pipeline_merge_waits_for_merge_ready() {
        let r = row(RowKind::Feature);
        let mut t = start(&r);
        let m = t.len() - 1;
        assert_eq!(t[m].kind, TaskKind::Merge);
        assert!(t[m].is_assigned_to_me());
        for task in &mut t[..m] {
            task.status = TaskStatus::Closed;
        }
        assert!(settle(&mut t).is_empty(), "nothing to merge yet");
        assert_eq!(t[m].status, TaskStatus::Waiting);
        t[m].url = Some("https://github.com/o/r/pull/1".into());
        assert_eq!(settle(&mut t), vec![t[m].id.clone()]);
        assert_eq!(t[m].block, Some(BlockReason::MergeDecision));
        assert_eq!(t[m].why().as_deref(), Some("Ready to merge"));

        // The approval is gone.
        t[m].status = TaskStatus::Waiting;
        t[m].block = None;
        t[m].waits = Some("Waiting for approval.".into());
        assert!(settle(&mut t).is_empty());
        assert_eq!(t[m].why().as_deref(), Some("Waiting for approval."));
    }

    #[test]
    fn merge_ready_on_a_row_with_a_pipeline_merge_adds_no_second_one() {
        let r = row(RowKind::Feature);
        let t = start(&r);
        let ev = ev(EventKind::PrMergeReady {
            head_sha: "abc".into(),
        });
        assert!(tasks_for_event(&r, &t, &ev, &me()).is_empty());
    }

    #[test]
    fn work_item_drafts_come_from_the_last_json_block() {
        let md = "| Field | Old | New |\n\n```json\n{\"fields\":{\"System.Description\":\"<p>x</p>\"},\"comment\":\"c\"}\n```\n";
        let d = WorkItemDraft::from_markdown(md).unwrap();
        assert_eq!(d.fields["System.Description"], "<p>x</p>");
        assert_eq!(d.comment.as_deref(), Some("c"));
        assert!(WorkItemDraft::from_markdown("no draft").is_none());
        assert!(WorkItemDraft::from_markdown("```json\n{}\n```").is_none());
    }

    #[test]
    fn manual_tasks_for_me_stay_waiting() {
        let r = row(RowKind::Personal);
        let mut n = NewTask::manual(r.id.clone(), "Follow up with Sam");
        n.assignee = Some(AgentId::me());
        let mut t = build_tasks(vec![n], &[], now(), ids());
        assert!(settle(&mut t).is_empty());
        assert_eq!(t[0].status, TaskStatus::Waiting);
    }

    // ---- transitions ----

    #[test]
    fn legal_transitions() {
        let r = row(RowKind::Personal);
        let t = build_tasks(vec![NewTask::manual(r.id.clone(), "a")], &[], now(), ids()).remove(0);
        let s = Some(SessionId::from("ses_1"));
        let t = transition(
            &t,
            TaskStatus::InProgress,
            TransitionCause::Start { session: s.clone() },
        )
        .unwrap();
        assert_eq!(t.session, s);
        let q = BlockReason::Question {
            text: "?".into(),
            questions: Vec::new(),
        };
        let t = transition(
            &t,
            TaskStatus::Blocked,
            TransitionCause::Block { reason: q.clone() },
        )
        .unwrap();
        assert_eq!(t.block, Some(q));
        let t = transition(&t, TaskStatus::InProgress, TransitionCause::Resume).unwrap();
        assert_eq!(t.block, None);
        let t = transition(&t, TaskStatus::Waiting, TransitionCause::Requeue).unwrap();
        let t = transition(
            &t,
            TaskStatus::Closed,
            TransitionCause::Close {
                resolution: Resolution::Cancelled,
            },
        )
        .unwrap();
        assert_eq!(t.resolution, Some(Resolution::Cancelled));
        let t = transition(&t, TaskStatus::Waiting, TransitionCause::Reopen).unwrap();
        assert_eq!(t.resolution, None);
    }

    #[test]
    fn illegal_transitions_are_typed_errors() {
        let r = row(RowKind::Personal);
        let mut t =
            build_tasks(vec![NewTask::manual(r.id.clone(), "a")], &[], now(), ids()).remove(0);
        close(std::slice::from_mut(&mut t), 0);
        assert_eq!(
            transition(
                &t,
                TaskStatus::InProgress,
                TransitionCause::Start { session: None }
            ),
            Err(RuleError::IllegalTransition {
                from: TaskStatus::Closed,
                to: TaskStatus::InProgress
            })
        );
        assert!(matches!(
            transition(&t, TaskStatus::InProgress, TransitionCause::Reopen),
            Err(RuleError::CauseMismatch { .. })
        ));
        assert!(matches!(
            transition(
                &t,
                TaskStatus::Closed,
                TransitionCause::Close {
                    resolution: Resolution::Done
                }
            ),
            Err(RuleError::IllegalTransition { .. })
        ));
        t.status = TaskStatus::Waiting;
        assert!(transition(&t, TaskStatus::InProgress, TransitionCause::Resume).is_err());
        assert!(transition(&t, TaskStatus::Waiting, TransitionCause::Requeue).is_err());
    }

    // ---- events ----

    fn apply(r: &Row, t: &mut Vec<Task>, e: &IntegrationEvent) -> Vec<Task> {
        let mut new = build_tasks(tasks_for_event(r, t, e, &me()), t, now(), {
            let n = t.len();
            let mut i = 0;
            move || {
                i += 1;
                TaskId(format!("task_ev_{n}_{i}"))
            }
        });
        let created = new.clone();
        t.append(&mut new);
        settle(t);
        created
    }

    #[test]
    fn each_event_kind_makes_the_right_task() {
        use TaskKind::*;
        let cases = [
            (
                EventKind::ReviewThread {
                    thread_id: "T1".into(),
                    author: "sam".into(),
                    is_bot: false,
                    excerpt: "Rename this".into(),
                    url: "u".into(),
                },
                TriageComment,
                None,
            ),
            (
                EventKind::CiFailed {
                    head_sha: "a".into(),
                    checks: vec!["build".into()],
                },
                FixCi,
                None,
            ),
            (
                EventKind::TestsFailed {
                    head_sha: "a".into(),
                    checks: vec!["unit tests".into()],
                },
                FixTests,
                None,
            ),
            (
                EventKind::MergeConflict {
                    head_sha: "a".into(),
                },
                ResolveConflict,
                None,
            ),
            (
                EventKind::Mention {
                    author: "sam".into(),
                    excerpt: "@octo-me look".into(),
                    url: "u".into(),
                },
                Mention,
                Some(AgentId::me()),
            ),
            (
                EventKind::PrMergeReady {
                    head_sha: "a".into(),
                },
                Merge,
                Some(AgentId::me()),
            ),
            (EventKind::PrReady, CleanupReady, None),
            (EventKind::PrMerged, CleanupMerged, None),
        ];
        for (kind, task_kind, assignee) in cases {
            let r = row(RowKind::Feature);
            // The default pipeline has its own Merge; merge-ready only adds one to a row without it.
            let merge = matches!(kind, EventKind::PrMergeReady { .. });
            let mut t = if merge { Vec::new() } else { start(&r) };
            let made = apply(&r, &mut t, &ev(kind.clone()));
            assert_eq!(made.len(), 1, "{kind:?}");
            assert_eq!(made[0].kind, task_kind);
            assert_eq!(made[0].assignee, assignee);
            assert_eq!(role_for(task_kind) == AgentRole::Human, assignee.is_some());
        }
    }

    #[test]
    fn a_branch_behind_makes_no_task_since_the_human_updates_it() {
        let r = row(RowKind::Feature);
        let mut t = start(&r);
        let kind = EventKind::BranchBehind {
            head_sha: "a".into(),
        };
        assert!(apply(&r, &mut t, &ev(kind)).is_empty());
    }

    #[test]
    fn merge_and_mention_land_blocked_on_me() {
        let r = row(RowKind::Feature);
        // No pipeline Merge, as with a custom pipeline, so merge-ready makes one.
        let mut t = Vec::new();
        let made = apply(
            &r,
            &mut t,
            &ev(EventKind::PrMergeReady {
                head_sha: "a".into(),
            }),
        );
        let merge = t.iter().find(|x| x.id == made[0].id).unwrap();
        assert_eq!(merge.status, TaskStatus::Blocked);
        assert_eq!(merge.block, Some(BlockReason::MergeDecision));

        let made = apply(
            &r,
            &mut t,
            &ev(EventKind::Mention {
                author: "sam".into(),
                excerpt: "hi".into(),
                url: "https://x/1".into(),
            }),
        );
        let m = t.iter().find(|x| x.id == made[0].id).unwrap();
        assert_eq!(
            m.block,
            Some(BlockReason::Mention {
                url: "https://x/1".into()
            })
        );
    }

    #[test]
    fn repeat_events_never_duplicate() {
        let r = row(RowKind::Feature);
        let mut t = start(&r);
        let e = ev(EventKind::CiFailed {
            head_sha: "a".into(),
            checks: vec!["build".into()],
        });
        assert_eq!(apply(&r, &mut t, &e).len(), 1);
        assert!(apply(&r, &mut t, &e).is_empty());
        // Even after the task closed.
        let i = t.len() - 1;
        close(&mut t, i);
        assert!(apply(&r, &mut t, &e).is_empty());
        // A new commit failing is a new task.
        let e2 = ev(EventKind::CiFailed {
            head_sha: "b".into(),
            checks: vec!["build".into()],
        });
        assert_eq!(apply(&r, &mut t, &e2).len(), 1);
        // But not while that one is still open.
        let e3 = ev(EventKind::CiFailed {
            head_sha: "c".into(),
            checks: vec!["build".into()],
        });
        assert!(apply(&r, &mut t, &e3).is_empty());
    }

    #[test]
    fn one_task_per_review_thread() {
        let r = row(RowKind::Feature);
        let mut t = start(&r);
        let thread = |id: &str| {
            ev(EventKind::ReviewThread {
                thread_id: id.into(),
                author: "copilot".into(),
                is_bot: true,
                excerpt: "nit".into(),
                url: "u".into(),
            })
        };
        assert_eq!(apply(&r, &mut t, &thread("A")).len(), 1);
        assert_eq!(apply(&r, &mut t, &thread("B")).len(), 1);
        assert!(apply(&r, &mut t, &thread("A")).is_empty());
    }

    #[test]
    fn a_persons_thread_is_triaged_and_a_bots_is_addressed() {
        let r = row(RowKind::Feature);
        let t = start(&r);
        let thread = |id: &str, author: &str, is_bot| {
            ev(EventKind::ReviewThread {
                thread_id: id.into(),
                author: author.into(),
                is_bot,
                excerpt: "Why redirect twice?".into(),
                url: "u".into(),
            })
        };
        let sam = tasks_for_event(&r, &t, &thread("S", "sam", false), &me());
        assert_eq!(sam[0].kind, TaskKind::TriageComment);
        assert_eq!(sam[0].title, "Comment from sam: Why redirect twice?");
        assert!(sam[0].body_md.ends_with("Author: sam (user account)"));
        assert!(!writes_worktree(TaskKind::TriageComment));
        assert_eq!(role_for(TaskKind::TriageComment), AgentRole::Reviewer);
        let bot = thread("C", "copilot-pull-request-reviewer", true);
        let bot = tasks_for_event(&r, &t, &bot, &me());
        assert_eq!(bot[0].kind, TaskKind::AddressComment);
        assert!(bot[0].body_md.ends_with("(bot account)"));
    }

    #[test]
    fn my_own_comments_and_mentions_are_ignored() {
        let r = row(RowKind::Feature);
        let t = start(&r);
        let mine = ev(EventKind::ReviewThread {
            thread_id: "T".into(),
            author: "OCTO-ME".into(),
            is_bot: false,
            excerpt: "x".into(),
            url: "u".into(),
        });
        assert!(tasks_for_event(&r, &t, &mine, &me()).is_empty());
    }

    #[test]
    fn pr_review_rows_only_get_mentions() {
        let r = row(RowKind::PrReview);
        let t = start(&r);
        for kind in [
            EventKind::CiFailed {
                head_sha: "a".into(),
                checks: vec![],
            },
            EventKind::PrMerged,
            EventKind::PrMergeReady {
                head_sha: "a".into(),
            },
        ] {
            assert!(tasks_for_event(&r, &t, &ev(kind), &me()).is_empty());
        }
        let m = ev(EventKind::Mention {
            author: "sam".into(),
            excerpt: "x".into(),
            url: "u".into(),
        });
        assert_eq!(tasks_for_event(&r, &t, &m, &me()).len(), 1);
    }

    fn claude_mention(id: &str, author: &str) -> IntegrationEvent {
        ev(EventKind::ClaudeMention {
            comment_id: id.into(),
            author: author.into(),
            excerpt: "@claude please fix the flaky test".into(),
            url: format!("https://x/c/{id}"),
        })
    }

    fn claude_answered(id: &str) -> IntegrationEvent {
        ev(EventKind::ClaudeAnswered {
            comment_id: id.into(),
            author: "claude[bot]".into(),
            excerpt: "Fixed in abc123".into(),
            url: format!("https://x/c/{id}-reply"),
            body: String::new(),
        })
    }

    #[test]
    fn claude_mentions_start_in_progress_with_nobody_assigned() {
        for kind in RowKind::ALL {
            let r = row(kind);
            let mut t = start(&r);
            // My own @claude counts too.
            let made = apply(&r, &mut t, &claude_mention("C1", "octo-me"));
            assert_eq!(made.len(), 1, "{kind:?}");
            let m = t.iter().find(|x| x.id == made[0].id).unwrap();
            assert_eq!(m.kind, TaskKind::ClaudeMention);
            assert_eq!(m.status, TaskStatus::InProgress);
            assert_eq!(m.assignee, None);
            assert_eq!(m.url.as_deref(), Some("https://x/c/C1"));
            assert!(!m.title.contains("from octo-me"), "{}", m.title);
            assert!(!m.title.starts_with("@claude"), "{}", m.title);
        }
    }

    #[test]
    fn only_my_own_claude_mentions_make_tasks() {
        let r = row(RowKind::Feature);
        let mut t = start(&r);
        assert_eq!(apply(&r, &mut t, &claude_mention("C1", "OCTO-ME")).len(), 1);
        // Someone else's @claude on the same PR is not mine to track.
        assert!(apply(&r, &mut t, &claude_mention("C2", "sam")).is_empty());
        // So its answer finds nothing to move.
        assert_eq!(claude_answer_for(&r.id, &t, &claude_answered("C2")), None);
    }

    #[test]
    fn one_claude_mention_task_per_comment() {
        let r = row(RowKind::Feature);
        let mut t = start(&r);
        assert_eq!(apply(&r, &mut t, &claude_mention("C1", "octo-me")).len(), 1);
        assert!(apply(&r, &mut t, &claude_mention("C1", "octo-me")).is_empty());
        assert_eq!(apply(&r, &mut t, &claude_mention("C2", "octo-me")).len(), 1);
    }

    #[test]
    fn claude_answer_moves_its_mention_to_answered_and_to_me() {
        let r = row(RowKind::Feature);
        let mut t = start(&r);
        let one = apply(&r, &mut t, &claude_mention("C1", "octo-me"))[0]
            .id
            .clone();
        let two = apply(&r, &mut t, &claude_mention("C2", "octo-me"))[0]
            .id
            .clone();
        assert_eq!(claude_answer_for(&r.id, &t, &claude_answered("C9")), None);
        let (id, answer) = claude_answer_for(&r.id, &t, &claude_answered("C1")).unwrap();
        assert_eq!(id, one);
        assert_eq!(answer.excerpt, "Fixed in abc123");
        let i = t.iter().position(|x| x.id == id).unwrap();
        t[i] = transition(
            &t[i],
            TaskStatus::Answered,
            TransitionCause::Answered { answer },
        )
        .unwrap();
        assert_eq!(t[i].status, TaskStatus::Answered);
        assert_eq!(t[i].assignee, Some(AgentId::me()));
        assert_eq!(
            t[i].answer.as_ref().map(|a| a.url.as_str()),
            Some("https://x/c/C1-reply")
        );
        // The other mention is still Claude's.
        let other = t.iter().find(|x| x.id == two).unwrap();
        assert_eq!(other.status, TaskStatus::InProgress);
        // Answered again is a no-op; closing it is my call.
        assert_eq!(claude_answer_for(&r.id, &t, &claude_answered("C1")), None);
        close(&mut t, i);
        assert_eq!(t[i].status, TaskStatus::Closed);
    }

    #[test]
    fn only_claude_mentions_can_be_answered() {
        let r = row(RowKind::Personal);
        let t = build_tasks(vec![NewTask::manual(r.id.clone(), "a")], &[], now(), ids()).remove(0);
        let answer = ClaudeAnswer {
            author: "claude[bot]".into(),
            excerpt: "x".into(),
            url: "u".into(),
            body: String::new(),
            at: now(),
        };
        assert!(
            transition(
                &t,
                TaskStatus::Answered,
                TransitionCause::Answered { answer }
            )
            .is_err()
        );
    }

    #[test]
    fn a_closed_mention_ignores_a_late_answer() {
        let r = row(RowKind::Feature);
        let mut t = start(&r);
        apply(&r, &mut t, &claude_mention("C1", "octo-me"));
        let i = t.len() - 1;
        close(&mut t, i);
        assert_eq!(claude_answer_for(&r.id, &t, &claude_answered("C1")), None);
    }

    #[test]
    fn closed_rows_get_nothing() {
        let mut r = row(RowKind::Feature);
        r.state = RowState::Closed;
        let e = ev(EventKind::PrMerged);
        assert!(tasks_for_event(&r, &[], &e, &me()).is_empty());
    }

    // ---- closing rows ----

    #[test]
    fn auto_start_reads_where_the_pr_is() {
        let mut pr = snap(PrState::Open);
        pr.draft = true;
        assert_eq!(auto_start(RowKind::Feature, &pr), Some(TaskKind::Review));
        pr.draft = false;
        assert_eq!(auto_start(RowKind::Bug, &pr), Some(TaskKind::HumanReview));
        assert_eq!(auto_start(RowKind::PrReview, &pr), None, "only my own work");
        assert_eq!(auto_start(RowKind::Feature, &snap(PrState::Merged)), None);
    }

    fn snap(state: PrState) -> PrSnapshot {
        PrSnapshot {
            host: Default::default(),
            pr: pr_ref(),
            title: "t".into(),
            state,
            draft: false,
            mergeable: Mergeable::Mergeable,
            review: ReviewDecision::Approved,
            checks: CheckRollup::Success,
            head_sha: "a".into(),
            head_branch: "b".into(),
            base_branch: "main".into(),
            open_threads: 0,
            updated_at: now(),
            url: "u".into(),
            approvers: Vec::new(),
            in_merge_queue: false,
            my_review: None,
        }
    }

    #[test]
    fn feature_row_closes_after_merge_and_no_open_tasks() {
        let mut r = row(RowKind::Feature);
        r.pr = Some(pr_ref());
        let mut t = start(&r);
        assert!(!row_should_close(&r, &t, Some(&snap(PrState::Merged))));
        for i in 0..t.len() {
            close(&mut t, i);
        }
        assert!(!row_should_close(&r, &t, Some(&snap(PrState::Open))));
        assert!(!row_should_close(&r, &t, None));
        assert!(row_should_close(&r, &t, Some(&snap(PrState::Merged))));
    }

    #[test]
    fn pr_review_row_closes_with_its_pr() {
        let mut r = row(RowKind::PrReview);
        r.pr = Some(pr_ref());
        let t = start(&r);
        assert!(row_should_close(&r, &t, Some(&snap(PrState::Closed))));
        assert!(row_should_close(&r, &t, Some(&snap(PrState::Merged))));
        assert!(!row_should_close(&r, &t, Some(&snap(PrState::Open))));
    }

    #[test]
    fn work_item_rows_never_close_themselves() {
        let r = row(RowKind::WorkItem);
        assert!(!row_should_close(&r, &[], None));
    }

    #[test]
    fn personal_row_closes_when_all_tasks_close() {
        let r = row(RowKind::Personal);
        assert!(!row_should_close(&r, &[], None));
        let mut t = build_tasks(vec![NewTask::manual(r.id.clone(), "a")], &[], now(), ids());
        assert!(!row_should_close(&r, &t, None));
        close(&mut t, 0);
        assert!(row_should_close(&r, &t, None));
    }

    // ---- roles ----

    #[test]
    fn roles_writers_and_models() {
        assert_eq!(role_for(TaskKind::Research), AgentRole::Architect);
        assert_eq!(role_for(TaskKind::FixCi), AgentRole::Developer);
        assert_eq!(role_for(TaskKind::CodeReview), AgentRole::Reviewer);
        assert_eq!(role_for(TaskKind::FixTests), AgentRole::Tester);
        assert_eq!(role_for(TaskKind::Merge), AgentRole::Human);
        assert!(writes_worktree(TaskKind::Develop));
        assert!(!writes_worktree(TaskKind::Review));
        assert!(!writes_worktree(TaskKind::HumanReview));
        assert_eq!(default_model(TaskKind::Plan), "fable");
        assert_eq!(default_model(TaskKind::Develop), "opus");
        assert!(role_fits(AgentRole::Dynamic, TaskKind::Develop));
        assert!(!role_fits(AgentRole::Dynamic, TaskKind::Merge));
        assert!(!role_fits(AgentRole::Reviewer, TaskKind::Develop));
    }

    #[test]
    fn every_kind_needs_a_skill_unless_only_i_do_it() {
        use Skill as S;
        use TaskKind::*;
        let table = [
            (Research, Some(S::Plan)),
            (Plan, Some(S::Plan)),
            (Split, Some(S::Plan)),
            (Investigate, Some(S::Plan)),
            (FillTfs, Some(S::Plan)),
            (Develop, Some(S::Develop)),
            (Fix, Some(S::Develop)),
            (AddressComment, Some(S::Develop)),
            (FixCi, Some(S::Develop)),
            (ResolveConflict, Some(S::Develop)),
            (FixTests, Some(S::Develop)),
            (Manual, Some(S::Develop)),
            (Review, Some(S::Review)),
            (CodeReview, Some(S::Review)),
            (TriageComment, Some(S::Review)),
            (CheckReply, Some(S::Review)),
            (AwaitAuthor, Some(S::Review)),
            (Test, Some(S::Test)),
            (Reproduce, Some(S::Test)),
            (Evidence, Some(S::Test)),
            (VerifyMatrix, Some(S::Test)),
            (Validate, Some(S::Validate)),
            (UpdateBranch, Some(S::Chore)),
            (CleanupReady, Some(S::Chore)),
            (CleanupMerged, Some(S::Chore)),
            (PrSummary, Some(S::Chore)),
            (RaiseDraftPr, Some(S::Chore)),
            (MarkReady, Some(S::Chore)),
            (HumanReview, None),
            (Signoff, None),
            (Mention, None),
            (Merge, None),
            (ClaudeMention, None),
            (ReReview, None),
        ];
        for (kind, skill) in table {
            assert_eq!(skill_for(kind), skill, "{kind:?}");
            assert_eq!(
                skill.is_none(),
                role_for(kind) == AgentRole::Human,
                "{kind:?}"
            );
        }
    }

    fn agent(role: AgentRole, skills: &[Skill]) -> Agent {
        Agent {
            id: AgentId::from("a"),
            name: "A".into(),
            role,
            model: ModelPolicy::Dynamic,
            enabled: true,
            skills: skills.iter().copied().collect(),
        }
    }

    #[test]
    fn check_move_refuses_what_the_engine_refuses() {
        use TaskStatus::*;
        let mut t = start(&row(RowKind::Feature))[0].clone();
        t.kind = TaskKind::Develop;
        t.status = Waiting;
        assert_eq!(check_move(&t, Waiting), Ok(MoveStep::Stay));
        assert_eq!(
            check_move(&t, InProgress),
            Ok(MoveStep::Start { reopen: false })
        );
        assert_eq!(check_move(&t, Closed), Ok(MoveStep::Close));
        t.status = Blocked;
        assert_eq!(check_move(&t, Waiting), Ok(MoveStep::Requeue));
        assert!(check_move(&t, InProgress).is_err());
        t.status = Closed;
        assert_eq!(check_move(&t, Waiting), Ok(MoveStep::Reopen));
        // Approvals and merges drag too (2026-12-21); closing one leaves the PR as it is.
        for kind in [TaskKind::Merge, TaskKind::HumanReview, TaskKind::Signoff] {
            t.kind = kind;
            assert_eq!(check_move(&t, Waiting), Ok(MoveStep::Reopen), "{kind:?}");
        }
    }

    #[test]
    fn a_work_item_change_must_name_each_item_once_and_change_something() {
        use crate::model::WorkItemChange;
        let one = |id, field: &str, comment: Option<&str>| WorkItemChange {
            wi: crate::fixtures::sample::work_item(id),
            fields: (!field.is_empty())
                .then(|| (field.to_owned(), "x".to_owned()))
                .into_iter()
                .collect(),
            comment: comment.map(str::to_owned),
        };
        let ok = |items| check_params(&crate::protocol::Command::WorkItemChange { items }).is_ok();
        assert!(ok(vec![
            one(1, "System.State", None),
            one(2, "", Some("Hi"))
        ]));
        for bad in [
            vec![],
            vec![one(1, "", None)],
            vec![one(1, "", Some("  "))],
            vec![one(1, "System.State", None), one(1, "", Some("Hi"))],
            vec![one(1, "System.History", None)],
            vec![one(1, "System.State/../../rev", None)],
            vec![one(1, "State", None)],
            (1..=21).map(|n| one(n, "System.State", None)).collect(),
        ] {
            assert!(!ok(bad.clone()), "{bad:?}");
        }
        let mut twice = one(1, "System.State", None);
        assert!(ok(vec![twice.clone()]));
        twice.fields.insert("system.state".into(), "y".into());
        assert!(!ok(vec![twice]), "one field in two spellings");
    }

    #[test]
    fn check_params_refuses_blank_titles_a_reminder_with_no_due_date_and_unknown_actors() {
        use crate::protocol::Command;
        use crate::todo::{NewTodo, ReminderWhen};
        let code = |c: Command| check_params(&c).map_err(|e| e.code);
        assert_eq!(
            code(Command::RowCreate(NewRow::new(RowKind::Bug, "  "))),
            Err(ErrorCode::InvalidParams)
        );
        assert_eq!(
            code(Command::RowCreate(NewRow::new(RowKind::Bug, "x"))),
            Ok(())
        );
        let todo = |due: bool| NewTodo {
            title: "x".into(),
            body_md: String::new(),
            due_at: due.then(chrono::Utc::now),
            links: vec![],
            reminders: vec![ReminderWhen::BeforeDue { minutes: 60 }],
        };
        assert_eq!(
            code(Command::TodoCreate(todo(false))),
            Err(ErrorCode::InvalidParams)
        );
        assert_eq!(code(Command::TodoCreate(todo(true))), Ok(()));
        let actor = |a: &str| {
            Command::ActionsList(crate::actions::ActionFilter {
                actor: Some(a.into()),
                ..Default::default()
            })
        };
        assert_eq!(code(actor("bogus")), Err(ErrorCode::InvalidParams));
        assert_eq!(code(actor("ask_claude")), Ok(()));
    }

    #[test]
    fn check_assign_keeps_approvals_mine_and_needs_an_enabled_agent() {
        let mut t = start(&row(RowKind::Feature))[0].clone();
        t.kind = TaskKind::Develop;
        let mut a = agent(AgentRole::Developer, &[]);
        assert!(check_assign(&t, Some(&a.id), std::slice::from_ref(&a)).is_ok());
        assert!(check_assign(&t, None, &[]).is_ok());
        let missing = check_assign(&t, Some(&AgentId::from("x")), &[]).unwrap_err();
        assert_eq!(missing.code, ErrorCode::NotFound);
        a.enabled = false;
        assert!(check_assign(&t, Some(&a.id), std::slice::from_ref(&a)).is_err());
        t.kind = TaskKind::Merge;
        assert!(check_assign(&t, None, &[]).is_err(), "a merge stays mine");
    }

    #[test]
    fn an_agent_with_no_skills_list_keeps_what_its_role_took() {
        use Skill::*;
        let skills = |role| agent(role, &[]).skill_set();
        assert_eq!(skills(AgentRole::Architect), [Plan].into());
        assert_eq!(skills(AgentRole::Developer), [Develop, Chore].into());
        assert_eq!(skills(AgentRole::Reviewer), [Review].into());
        assert_eq!(skills(AgentRole::Tester), [Test, Validate].into());
        assert_eq!(skills(AgentRole::Dynamic), Skill::ALL.into());
        assert!(skills(AgentRole::Human).is_empty());
        // A list replaces the role's set.
        assert_eq!(
            agent(AgentRole::Developer, &[Test]).skill_set(),
            [Test].into()
        );
    }

    #[test]
    fn an_agent_fits_the_kinds_its_skills_cover() {
        let cheap = agent(AgentRole::Dynamic, &[Skill::Test, Skill::Chore]);
        assert!(agent_fits(&cheap, TaskKind::Reproduce));
        assert!(agent_fits(&cheap, TaskKind::UpdateBranch));
        assert!(!agent_fits(&cheap, TaskKind::Develop));
        assert!(!agent_fits(&cheap, TaskKind::Merge));
        assert!(!agent_fits(
            &agent(AgentRole::Human, &[Skill::Develop]),
            TaskKind::Develop
        ));
    }

    #[test]
    fn the_specialist_wins_over_a_broad_agent() {
        let broad = agent(AgentRole::Dynamic, &[]);
        let chores = Agent {
            id: AgentId::from("c"),
            ..agent(AgentRole::Dynamic, &[Skill::Chore, Skill::Test])
        };
        let roster = [broad.clone(), chores.clone()];
        assert_eq!(best_fit(&roster, TaskKind::CleanupMerged), Some(&chores));
        assert_eq!(best_fit(&roster, TaskKind::Develop), Some(&broad));
        assert_eq!(best_fit(&roster, TaskKind::Merge), None);
    }

    // ---- my reviews on others' PRs ----

    #[test]
    fn comment_wants_change_reads_labels_suggestions_and_questions() {
        for change in [
            "Rename this to `retry_after`.",
            "```suggestion\nlet x = 1;\n```",
            "nit: ```suggestion\nfoo\n```",
            "Can you add a test for the empty list?",
            "This leaks the handle when the read fails",
            "Should this return 404?",
            "notes are stale here, please update",
        ] {
            assert!(comment_wants_change(change), "{change}");
        }
        for fyi in [
            "nit: trailing space",
            "Nit - could be shorter",
            "(nit) naming",
            "FYI: the old helper is going away next sprint",
            "question: why 30 seconds?",
            "Why 30 seconds?",
            "praise: lovely test",
            "Suggestion (non-blocking): split this later",
            "LGTM",
        ] {
            assert!(!comment_wants_change(fyi), "{fyi}");
        }
    }

    fn review_row() -> Row {
        let mut r = row(RowKind::PrReview);
        r.pr = Some(pr_ref());
        r
    }

    #[test]
    fn approval_reset_makes_one_review_again_task_that_needs_me() {
        let r = review_row();
        let mut t = Vec::new();
        let reset = ev(EventKind::MyApprovalReset {
            head_sha: "abcdef12".into(),
        });
        let made = apply(&r, &mut t, &reset);
        assert_eq!(made.len(), 1);
        assert_eq!(t[0].kind, TaskKind::ReReview);
        assert!(t[0].is_assigned_to_me());
        assert_eq!(t[0].status, TaskStatus::Blocked);
        assert_eq!(t[0].block, Some(BlockReason::HumanReview));
        assert!(
            apply(&r, &mut t, &reset).is_empty(),
            "same event, same task"
        );
        let later = IntegrationEvent::new(
            EntityRef::Pr(pr_ref()),
            EventKind::MyApprovalReset {
                head_sha: "ffff".into(),
            },
            now() + chrono::Duration::minutes(5),
        );
        assert!(apply(&r, &mut t, &later).is_empty(), "one open per row");
    }

    #[test]
    fn my_comment_waits_on_the_author_then_becomes_an_agent_check() {
        let r = review_row();
        let mut t = Vec::new();
        let comment = |id: &str, body: &str| {
            ev(EventKind::MyReviewComment {
                thread_id: id.into(),
                excerpt: body.into(),
                url: format!("u/{id}"),
                wants_change: comment_wants_change(body),
            })
        };
        assert!(apply(&r, &mut t, &comment("T0", "fyi: fine as is")).is_empty());
        apply(&r, &mut t, &comment("T1", "Cap the backoff at 30 seconds"));
        assert_eq!(t[0].kind, TaskKind::AwaitAuthor);
        assert_eq!(t[0].status, TaskStatus::Waiting);
        assert_eq!(t[0].assignee, None);
        let none = std::collections::HashSet::new();
        assert!(!is_available(&t[0], std::slice::from_ref(&r), &t, &none));

        let answered = ev(EventKind::MyCommentAnswered {
            thread_id: "T1".into(),
            reply_id: "C2".into(),
            author: "sam".into(),
            excerpt: "Done, capped at 30s".into(),
            url: "u/C2".into(),
        });
        let check = check_reply_for(&r.id, &t, &answered).unwrap();
        assert_eq!(check.id, t[0].id);
        assert_eq!(check.kind, TaskKind::CheckReply);
        assert!(check.title.starts_with("Check reply: Cap the backoff"));
        assert!(check.body_md.contains("Done, capped at 30s"));
        assert!(check.body_md.contains("task.block"));
        assert_eq!(role_for(check.kind), AgentRole::Reviewer);
        assert!(!writes_worktree(check.kind));
        t[0] = check;
        assert!(is_available(&t[0], std::slice::from_ref(&r), &t, &none));
        assert!(
            check_reply_for(&r.id, &t, &answered).is_none(),
            "already turned"
        );

        let target = EntityRef::Pr(pr_ref());
        assert_eq!(
            my_comment_tasks(&r.id, &t, &target, "T1"),
            vec![t[0].id.clone()]
        );
        assert!(my_comment_tasks(&r.id, &t, &target, "T9").is_empty());
    }
}

/// A mention's title: the question itself, without the leading `@claude` that asked it.
pub fn mention_question(text: &str) -> String {
    let t = text.trim_start();
    let rest = match t.get(..7) {
        Some(head) if head.eq_ignore_ascii_case("@claude") => &t[7..],
        _ => t,
    };
    rest.trim_start_matches([',', ':', ' ']).trim().to_owned()
}

#[cfg(test)]
mod mention_title_tests {
    use super::mention_question;

    #[test]
    fn the_title_is_the_question_without_the_leading_mention() {
        assert_eq!(
            mention_question("@claude check the canary"),
            "check the canary"
        );
        assert_eq!(mention_question("@Claude: why?"), "why?");
        assert_eq!(mention_question("thoughts, @claude?"), "thoughts, @claude?");
    }
}
