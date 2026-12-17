//! Pure rules over the board: pipelines, phases, status changes, dynamic tasks.

use serde::{Deserialize, Serialize};

use crate::ids::*;
use crate::integration::*;
use crate::model::*;

/// The built-in pipelines from PLAN.md.
pub fn default_pipelines() -> PipelineTemplates {
    use TaskKind::*;
    let seq = |kinds: &[TaskKind]| kinds.iter().copied().map(PipelineStep::new).collect();
    let mut t = PipelineTemplates::default();
    t.0.insert(
        RowKind::Feature,
        seq(&[Research, Plan, Develop, Review, Test, HumanReview]),
    );
    t.0.insert(
        RowKind::Bug,
        seq(&[Investigate, Fix, Review, Test, HumanReview]),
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
    t
}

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
pub fn is_available(
    task: &Task,
    rows: &[Row],
    tasks: &[Task],
    snoozed: &std::collections::HashSet<TaskId>,
) -> bool {
    if task.status != TaskStatus::Waiting {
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
/// Blocked means "needs you": a ready `HumanReview`, `Merge` or `Mention` assigned to me.
/// `Manual` tasks assigned to me stay in Waiting until I start them.
pub fn needs_me(task: &Task, all: &[Task]) -> Option<BlockReason> {
    if task.status != TaskStatus::Waiting || !task.is_assigned_to_me() || !deps_closed(task, all) {
        return None;
    }
    match task.kind {
        TaskKind::HumanReview => Some(BlockReason::HumanReview),
        TaskKind::Signoff => Some(BlockReason::Signoff),
        TaskKind::Merge => Some(BlockReason::MergeDecision),
        TaskKind::Mention => Some(BlockReason::Mention {
            url: task.url.clone().unwrap_or_default(),
        }),
        _ => None,
    }
}

/// Moves every waiting task that now needs me to Blocked, and every ready task that runs
/// remotely (a Claude mention) to In progress. Returns the ids it changed.
pub fn settle(tasks: &mut [Task]) -> Vec<TaskId> {
    let promote: Vec<(usize, Option<BlockReason>)> = tasks
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            if let Some(r) = needs_me(t, tasks) {
                return Some((i, Some(r)));
            }
            let remote =
                t.status == TaskStatus::Waiting && t.kind.runs_remotely() && deps_closed(t, tasks);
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
        Research | Investigate | Split => Phase::Research,
        Plan => Phase::Plan,
        Review | CodeReview | PrSummary => Phase::Review,
        Test => Phase::Test,
        HumanReview | Signoff | Merge => Phase::HumanReview,
        Develop | Fix | AddressComment | FixCi | FixTests | ResolveConflict | UpdateBranch
        | Mention | ClaudeMention | CleanupReady | CleanupMerged | Manual | TriageComment => {
            Phase::Development
        }
    }
}

/// The stepper position: the phase of the first open pipeline task.
///
/// Rows without pipeline tasks (work item, personal) use all their tasks.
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
    let considered = if pipeline.is_empty() { own } else { pipeline };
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
    )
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
            let (kind, verb, account) = match is_bot {
                true => (TaskKind::AddressComment, "Address", "bot account"),
                false => (TaskKind::TriageComment, "Triage", "user account"),
            };
            Some((
                kind,
                format!("{verb} comment from {author}: {}", short(excerpt)),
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
        EventKind::BranchBehind { .. } if owns_pr => Some((
            TaskKind::UpdateBranch,
            "Update branch".into(),
            String::new(),
            None,
        )),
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
            format!("@claude from {author}: {}", short(excerpt)),
            excerpt.clone(),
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
    };
    Some((task.id.clone(), answer))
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
        RowKind::Feature | RowKind::Bug | RowKind::Personal => match (&row.pr, pr) {
            (None, _) => has_tasks && !any_open,
            (Some(_), Some(p)) => p.state == PrState::Merged && !any_open,
            (Some(_), None) => false,
        },
    }
}

/// Which role a task kind needs.
pub fn role_for(kind: TaskKind) -> AgentRole {
    use TaskKind::*;
    match kind {
        Research | Plan | Split | Investigate => AgentRole::Architect,
        Develop | Fix | AddressComment | FixCi | ResolveConflict | UpdateBranch | CleanupReady
        | CleanupMerged => AgentRole::Developer,
        Review | CodeReview | PrSummary | TriageComment => AgentRole::Reviewer,
        Test | FixTests => AgentRole::Tester,
        HumanReview | Signoff | Mention | Merge | ClaudeMention => AgentRole::Human,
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
    )
}

/// Default model for dynamic agents; config can override it.
pub fn default_model(kind: TaskKind) -> &'static str {
    use TaskKind::*;
    match kind {
        Research | Plan | Split | Review | CodeReview | Investigate => "fable",
        _ => "opus",
    }
}

/// Whether an agent with `role` may take a task of `kind`.
pub fn role_fits(role: AgentRole, kind: TaskKind) -> bool {
    let need = role_for(kind);
    role == need || (role == AgentRole::Dynamic && need != AgentRole::Human)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refs::*;
    use chrono::TimeZone;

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
            created_at: now(),
            closed_at: None,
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
            [Research, Plan, Develop, Review, Test, HumanReview]
        );
        assert_eq!(
            kinds(RowKind::Bug),
            [Investigate, Fix, Review, Test, HumanReview]
        );
        assert_eq!(kinds(RowKind::PrReview), [PrSummary, CodeReview]);
        assert!(kinds(RowKind::WorkItem).is_empty());
        assert!(kinds(RowKind::Personal).is_empty());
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
        assert_eq!(pipeline_for(&row(RowKind::Bug), &t).len(), 5);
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
        let expected = [
            Phase::Plan,
            Phase::Development,
            Phase::Review,
            Phase::Test,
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
        for i in 0..4 {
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
        assert_eq!(derive_phase(&b, &t), Phase::Development);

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
        for i in 0..5 {
            close(&mut t, i);
        }
        let changed = settle(&mut t);
        assert_eq!(changed, vec![t[5].id.clone()]);
        assert_eq!(t[5].status, TaskStatus::Blocked);
        assert_eq!(t[5].block, Some(BlockReason::HumanReview));
        assert!(settle(&mut t).is_empty());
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
        let q = BlockReason::Question { text: "?".into() };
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
                EventKind::BranchBehind {
                    head_sha: "a".into(),
                },
                UpdateBranch,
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
            let mut t = start(&r);
            let made = apply(&r, &mut t, &ev(kind.clone()));
            assert_eq!(made.len(), 1, "{kind:?}");
            assert_eq!(made[0].kind, task_kind);
            assert_eq!(made[0].assignee, assignee);
            assert_eq!(role_for(task_kind) == AgentRole::Human, assignee.is_some());
        }
    }

    #[test]
    fn merge_and_mention_land_blocked_on_me() {
        let r = row(RowKind::Feature);
        let mut t = start(&r);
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
        assert_eq!(sam[0].title, "Triage comment from sam: Why redirect twice?");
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
            assert!(m.title.starts_with("@claude from octo-me: "));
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

    fn snap(state: PrState) -> PrSnapshot {
        PrSnapshot {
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
}
