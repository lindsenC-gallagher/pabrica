//! Pipeline steps with their own engine logic: the bug plan review, the Fill in TFS draft,
//! Validate's send-back, and the engine-run Raise draft PR and Mark PR ready tasks.

use pabrica_core::*;
use pabrica_integrations::ProviderAction;

use crate::state::{Effect, State, open_action, pushes_after};

/// After this many failed validations the row stops looping and asks me.
const MAX_VALIDATE_FAILS: usize = 3;
const VALIDATE_FAILED: &str = "Validation failed";

/// How a Raise draft PR attempt ended, short of an error.
#[derive(Clone, Debug, PartialEq)]
pub enum Raised {
    Opened(PrRef),
    /// Nothing to raise, with why (no origin, no new commits).
    Skipped(String),
}

impl State {
    /// An engine task just became ready (see `rules::settle`): do it, or close it if not needed.
    pub(crate) fn start_engine_task(&mut self, id: &TaskId, now: Timestamp) {
        let (Ok(task), Some(row)) = (
            self.task(id).cloned(),
            self.task(id)
                .ok()
                .and_then(|t| self.row(&t.row_id).ok())
                .cloned(),
        ) else {
            return;
        };
        match task.kind {
            TaskKind::RaiseDraftPr if row.pr.is_some() => {
                self.engine_close(id, Resolution::Done, now)
            }
            TaskKind::RaiseDraftPr if row.repo.is_none() => {
                self.skip(id, "No repo on this row", now)
            }
            TaskKind::RaiseDraftPr => {
                let body = self.pr_body(&row);
                self.out.effects.push(Effect::RaisePr {
                    task: id.clone(),
                    title: row.title.clone(),
                    row: Box::new(row),
                    body,
                });
            }
            TaskKind::MarkReady => match row.pr.clone() {
                // No PR: nothing to mark ready, and nothing to merge.
                None => {
                    self.skip(id, "No PR on this row", now);
                    self.close_pipeline_merge(&row.id, now);
                }
                Some(pr) if self.pr_snapshot(&pr).is_some_and(|s| !s.draft) => {
                    self.engine_close(id, Resolution::Done, now)
                }
                Some(pr) => {
                    if self.needs_mark_ready(&pr) {
                        self.marked_ready.insert(pr.clone());
                        self.out
                            .effects
                            .push(Effect::Provider(ProviderAction::MarkReady(pr)));
                    }
                }
            },
            _ => {}
        }
    }

    /// Closes a step that has nothing to act on, with why on the task (its Timeline and detail pane).
    pub(crate) fn skip(&mut self, id: &TaskId, why: &str, now: Timestamp) {
        let Ok(task) = self.task(id).cloned() else {
            return;
        };
        let a = NewArtifact {
            row_id: None,
            task_id: None,
            kind: ArtifactKind::Summary,
            title: format!("Skipped {}: {why}", task.title),
            content_md: format!("{} did not run: {why}.", task.title),
            path: None,
        };
        self.put_artifact(task.row_id, Some(id.clone()), a, now);
        self.engine_close(id, Resolution::Cancelled, now);
    }

    fn engine_close(&mut self, id: &TaskId, resolution: Resolution, now: Timestamp) {
        let why = TransitionCause::Close { resolution };
        let by = Some("pabrica".to_owned());
        if let Err(e) = self.move_task_as(id, TaskStatus::Closed, why, by, now) {
            tracing::warn!("could not close {id}: {e}");
        }
    }

    /// Work already done before the row came to pabrica: closes the pipeline steps before `kind`.
    pub(crate) fn start_at(&mut self, row: &RowId, kind: TaskKind, now: Timestamp) {
        let steps = |s: &Self| -> Vec<(TaskId, TaskKind, i64)> {
            s.tasks
                .iter()
                .filter(|t| &t.row_id == row && t.origin == TaskOrigin::Pipeline && t.is_open())
                .map(|t| (t.id.clone(), t.kind, t.order))
                .collect()
        };
        let all = steps(self);
        let Some(from) = all.iter().filter(|s| s.1 == kind).map(|s| s.2).min() else {
            return;
        };
        // All close before anything settles, so none of them (Mark PR ready) runs on the way.
        for (id, ..) in all.into_iter().filter(|s| s.2 < from) {
            let Ok(i) = self.task_index(&id) else {
                continue;
            };
            let (was, session) = (self.tasks[i].status, self.tasks[i].session.clone());
            let resolution = Resolution::Done;
            let done = TransitionCause::Close { resolution };
            match transition(&self.tasks[i], TaskStatus::Closed, done) {
                Ok(t) => self.tasks[i] = t,
                Err(e) => {
                    tracing::warn!("could not close {id}: {e}");
                    continue;
                }
            }
            self.save_task(i);
            self.record_status(i, was, "pabrica".into(), now);
            if let Some(s) = session {
                self.finish_session(&s, now);
            }
        }
        self.settle_all(now);
    }

    /// An `Auto` row waiting on its PR's state: start where the PR says, then let it run.
    pub(crate) fn auto_start_from_pr(&mut self, pr: &PrSnapshot, now: Timestamp) {
        let waiting: Vec<(RowId, bool)> = self
            .auto_start_pending
            .iter()
            .filter(|(id, _)| self.row(id).is_ok_and(|r| r.pr.as_ref() == Some(&pr.pr)))
            .map(|(id, hold)| (id.clone(), *hold))
            .collect();
        for (id, hold) in waiting {
            self.auto_start_pending.remove(&id);
            let Ok(i) = self.row_index(&id) else { continue };
            self.rows[i].hold = hold;
            self.save_row(i);
            if let Some(kind) = auto_start(self.rows[i].kind, pr) {
                self.start_at(&id, kind, now);
            }
            self.settle_all(now);
            self.board_changed(EntityRef::Row(id));
        }
    }

    /// An engine task failed: blocked on me with the error. Replying to it tries again.
    fn engine_failed(&mut self, id: &TaskId, error: String, now: Timestamp) {
        let Ok(i) = self.task_index(id) else { return };
        self.tasks[i].assignee = Some(AgentId::me());
        self.save_task(i);
        let reason = BlockReason::AgentFailed {
            error: error.clone(),
        };
        if self
            .move_task(
                id,
                TaskStatus::Blocked,
                TransitionCause::Block { reason },
                now,
            )
            .is_err()
        {
            return;
        }
        let title = format!("{} failed", self.tasks[i].title);
        let target = EntityRef::Task(id.clone());
        self.notify(
            NotificationKind::AgentFailed,
            title,
            format!("{error}\nFix it, then reply on the task to try again."),
            Some(target.clone()),
            vec![open_action(target)],
            format!("engine-failed:{id}:{}", now.timestamp_micros()),
            now,
        );
    }

    /// The PR body: the approved plan, else the latest summary, and `AB#id` to link the work item.
    fn pr_body(&self, row: &Row) -> String {
        let latest = |kind: ArtifactKind| {
            self.artifacts
                .iter()
                .filter(|a| a.row_id == row.id && a.kind == kind)
                .max_by_key(|a| a.created_at)
                .map(|a| a.content_md.trim().to_owned())
        };
        let mut body = latest(ArtifactKind::Plan)
            .or_else(|| latest(ArtifactKind::Summary))
            .unwrap_or_default();
        body.push_str(&self.evidence_md(&row.id));
        body.push_str(&self.verify_md(&row.id));
        if let Some(wi) = &row.work_item {
            body.push_str(&format!("\n\nAB#{}", wi.id));
        }
        body.trim().to_owned()
    }

    /// The row's `evidence` artifacts as the PR's Evidence section, or nothing when there are none.
    pub(crate) fn evidence_md(&self, row: &RowId) -> String {
        let mut out = String::new();
        for a in self
            .artifacts
            .iter()
            .filter(|a| &a.row_id == row && a.kind == ArtifactKind::Evidence)
        {
            out.push_str(&format!("\n\n### {}\n", a.title));
            if !a.content_md.trim().is_empty() {
                out.push_str(&format!("\n{}\n", a.content_md.trim()));
            }
            if let Some(name) = a.path.as_deref().and_then(|p| p.file_name()) {
                out.push_str(&format!("\nFile: `{}`\n", name.to_string_lossy()));
            }
        }
        match out.is_empty() {
            true => out,
            false => format!("\n\n## Evidence{}", out.trim_end()),
        }
    }

    /// The engine's Raise draft PR attempt ended.
    pub(crate) fn on_pr_raised(
        &mut self,
        task: &TaskId,
        result: Result<Raised, String>,
        now: Timestamp,
    ) {
        let Some(row_id) = self.task(task).ok().map(|t| t.row_id.clone()) else {
            return;
        };
        let note = |content_md: String| NewArtifact {
            row_id: None,
            task_id: None,
            kind: ArtifactKind::Link,
            title: "Draft PR".into(),
            content_md,
            path: None,
        };
        match result {
            Ok(Raised::Opened(pr)) => {
                if let Ok(i) = self.row_index(&row_id)
                    && self.rows[i].pr.is_none()
                {
                    self.rows[i].pr = Some(pr.clone());
                    self.save_row(i);
                }
                let a = note(format!("Opened draft PR {pr}."));
                self.put_artifact(row_id, Some(task.clone()), a, now);
                self.out.effects.push(Effect::FetchPr(pr));
                self.engine_close(task, Resolution::Done, now);
            }
            Ok(Raised::Skipped(why)) => self.skip(task, &why, now),
            Err(e) => self.engine_failed(task, format!("Could not raise the draft PR: {e}"), now),
        }
    }

    /// The PR is out of draft: pabrica's own request landed, or I marked it ready on the host.
    /// The row's Mark PR ready task closes, and so does a Human review waiting on me, since
    /// marking it ready myself means I reviewed it.
    /// The PR is already out of draft: an open Mark ready step on its rows has nothing to do.
    pub(crate) fn close_mark_ready_done(&mut self, pr: &PrRef, now: Timestamp) {
        let close: Vec<TaskId> = self
            .tasks
            .iter()
            .filter(|t| t.kind == TaskKind::MarkReady && t.is_open())
            .filter(|t| {
                self.row(&t.row_id)
                    .is_ok_and(|r| r.is_open() && r.pr.as_ref() == Some(pr))
            })
            .map(|t| t.id.clone())
            .collect();
        for id in close {
            self.engine_close(&id, Resolution::Done, now);
        }
    }

    pub(crate) fn on_pr_ready(&mut self, pr: &PrRef, now: Timestamp) {
        let by = if self.marked_ready.contains(pr) {
            "pabrica"
        } else {
            "me"
        };
        let rows: Vec<RowId> = self
            .rows
            .iter()
            .filter(|r| r.is_open() && r.pr.as_ref() == Some(pr))
            .map(|r| r.id.clone())
            .collect();
        let close: Vec<TaskId> = self
            .tasks
            .iter()
            .filter(|t| rows.contains(&t.row_id) && t.is_open())
            .filter(|t| {
                t.kind == TaskKind::MarkReady
                    || (by == "me"
                        && t.kind == TaskKind::HumanReview
                        && t.status == TaskStatus::Blocked)
            })
            .map(|t| t.id.clone())
            .collect();
        for id in close {
            let why = TransitionCause::Close {
                resolution: Resolution::Done,
            };
            let _ = self.move_task_as(&id, TaskStatus::Closed, why, Some(by.into()), now);
        }
    }

    /// Mark-ready failed: the row's Mark PR ready task waits on me with the error.
    pub(crate) fn mark_ready_task_failed(&mut self, pr: &PrRef, error: &str, now: Timestamp) {
        let ids: Vec<TaskId> = self
            .tasks
            .iter()
            .filter(|t| t.kind == TaskKind::MarkReady && t.status == TaskStatus::InProgress)
            .filter(|t| self.row(&t.row_id).is_ok_and(|r| r.pr.as_ref() == Some(pr)))
            .map(|t| t.id.clone())
            .collect();
        for id in ids {
            self.engine_failed(&id, format!("Could not mark the PR ready: {error}"), now);
        }
    }

    /// Merge-ready arms the row's pipeline Merge, which then blocks on me (see `rules::needs_me`).
    pub(crate) fn arm_merge(&mut self, row: &RowId, url: String, now: Timestamp) {
        let mut armed = false;
        for i in 0..self.tasks.len() {
            let t = &self.tasks[i];
            if &t.row_id == row
                && t.kind == TaskKind::Merge
                && t.is_open()
                && t.waits.is_none()
                && t.origin == TaskOrigin::Pipeline
                && t.url.is_none()
            {
                self.tasks[i].url = Some(url.clone());
                self.save_task(i);
                armed = true;
            }
        }
        if armed {
            self.settle_all(now);
        }
    }

    /// The PR's review may have changed from `was`. A Merge task is offered only while the PR is
    /// approved, and the reviews an approval closed are open again once it is gone.
    pub(crate) fn review_moved(&mut self, pr: &PrRef, was: Option<ReviewDecision>, now: Timestamp) {
        let Some(s) = self.pr_snapshot(pr).filter(|s| !s.is_done()).cloned() else {
            return;
        };
        if was == Some(ReviewDecision::Approved) && s.review != ReviewDecision::Approved {
            self.reopen_skipped_reviews(pr, now);
        }
        if s.in_merge_queue {
            return;
        }
        for id in self.open_merges(pr) {
            let Ok(i) = self.task_index(&id) else {
                continue;
            };
            let t = &self.tasks[i];
            let offered = t.url.is_some() || matches!(t.origin, TaskOrigin::Event { .. });
            let waits = match s.review {
                _ if !offered => continue,
                ReviewDecision::ChangesRequested => {
                    Some("Waiting for approval. Changes were requested.")
                }
                ReviewDecision::Approved
                    if t.waits.is_none() || pabrica_core::is_merge_ready(&s) =>
                {
                    None
                }
                ReviewDecision::Approved => Some("Approved again. Waiting until it can be merged."),
                _ => Some("Waiting for approval. The last one no longer counts."),
            };
            if t.waits.as_deref() == waits {
                continue;
            }
            self.tasks[i].waits = waits.map(str::to_owned);
            self.save_task(i);
            if waits.is_some() && self.tasks[i].status != TaskStatus::Waiting {
                let _ = self.move_task(&id, TaskStatus::Waiting, TransitionCause::Requeue, now);
            }
        }
        self.settle_all(now);
    }

    /// The merge joined the PR's merge queue: the Merge task waits for it, and closes on `PrMerged`.
    pub(crate) fn on_merge_queued(&mut self, pr: &PrRef, now: Timestamp) {
        if let Some(s) = self.prs.iter_mut().find(|p| &p.pr == pr) {
            s.in_merge_queue = true;
            s.updated_at = now;
        }
        for id in self.open_merges(pr) {
            let _ = self.move_task(&id, TaskStatus::InProgress, TransitionCause::Resume, now);
        }
        self.board_changed(EntityRef::Pr(pr.clone()));
    }

    /// The PR left the merge queue unmerged: the Merge task needs me again.
    pub(crate) fn on_merge_queue_left(&mut self, row: &RowId, now: Timestamp) {
        let Some(pr) = self.row(row).ok().and_then(|r| r.pr.clone()) else {
            return;
        };
        let mut back = false;
        for id in self.open_merges(&pr) {
            let reason = BlockReason::Question {
                text: "Left the merge queue without merging. Check the PR, then merge again."
                    .into(),
                questions: Vec::new(),
            };
            back |= self
                .move_task(
                    &id,
                    TaskStatus::Blocked,
                    TransitionCause::Block { reason },
                    now,
                )
                .is_ok();
        }
        if back {
            let title = self
                .row(row)
                .map_or_else(|_| pr.to_string(), |r| r.title.clone());
            self.notify(
                NotificationKind::MergeReady,
                format!("Left the merge queue: {title}"),
                "The PR was removed from the merge queue without merging.".into(),
                Some(EntityRef::Row(row.clone())),
                vec![],
                format!("queue-left:{pr}@{}", now.timestamp()),
                now,
            );
        }
    }

    pub(crate) fn open_merges(&self, pr: &PrRef) -> Vec<TaskId> {
        self.tasks
            .iter()
            .filter(|t| t.kind == TaskKind::Merge && t.is_open())
            .filter(|t| self.row(&t.row_id).is_ok_and(|r| r.pr.as_ref() == Some(pr)))
            .map(|t| t.id.clone())
            .collect()
    }

    fn close_pipeline_merge(&mut self, row: &RowId, now: Timestamp) {
        let ids: Vec<TaskId> = self
            .tasks
            .iter()
            .filter(|t| &t.row_id == row && t.kind == TaskKind::Merge && t.is_open())
            .filter(|t| t.origin == TaskOrigin::Pipeline && t.url.is_none())
            .map(|t| t.id.clone())
            .collect();
        for id in ids {
            self.skip(&id, "No PR to merge", now);
        }
    }

    /// Whether `task.complete` should wait for me instead of closing: a feature or bug plan
    /// (outside YOLO), a Fill in TFS that drafted changes, or the last of a PR review row's
    /// summary and code review to finish, so I know both are ready to read.
    pub(crate) fn review_before_close(&self, task: &Task) -> Option<BlockReason> {
        let row = self.row(&task.row_id).ok()?;
        match task.kind {
            TaskKind::Plan if matches!(row.kind, RowKind::Feature | RowKind::Bug) && !row.yolo => {
                Some(BlockReason::PlanReview)
            }
            TaskKind::FillTfs => self.draft_of(&task.id).map(|_| BlockReason::WorkItemDraft),
            TaskKind::AddressComment | TaskKind::TriageComment if self.reply_waits(task) => {
                Some(BlockReason::ReplyDraft)
            }
            TaskKind::PrSummary | TaskKind::CodeReview if row.kind == RowKind::PrReview => {
                let other_open = self.tasks.iter().any(|t| {
                    t.row_id == task.row_id
                        && t.id != task.id
                        && matches!(t.kind, TaskKind::PrSummary | TaskKind::CodeReview)
                        && t.is_open()
                });
                (!other_open).then_some(BlockReason::HumanReview)
            }
            _ => None,
        }
    }

    /// The agent's draft reply: the task's latest Summary.
    fn reply_draft_of(&self, task: &TaskId) -> Option<String> {
        self.artifacts
            .iter()
            .filter(|a| a.task_id.as_ref() == Some(task) && a.kind == ArtifactKind::Summary)
            .max_by_key(|a| a.created_at)
            .map(|a| a.content_md.clone())
    }

    /// Nobody moves, ends or hands over a task while its reply is on its way, and no report
    /// replaces a reply that waits for me.
    pub(crate) fn not_while_replying(&self, command: &Command) -> Result<(), EngineError> {
        use Command::*;
        let (id, report) = match command {
            TaskComplete { id, .. } | TaskBlock { id, .. } | TaskFail { id, .. } => (id, true),
            TaskMove { id, .. }
            | TaskSnooze { id, .. }
            | TaskClose { id, .. }
            | TaskReopen { id, .. }
            | TaskAssign { id, .. }
            | TaskStart { id }
            | TaskRetry { id, .. }
            | TaskReply { id, .. }
            | TaskTriage { id, .. } => (id, false),
            TaskUpdate { id, patch } if patch.assignee.is_some() => (id, false),
            _ => return Ok(()),
        };
        let why = match self.task(id) {
            Ok(t) if t.reply_on_its_way() => "the reply is being posted; wait for the answer",
            Ok(t) if report && t.block == Some(BlockReason::ReplyDraft) => {
                "the reply waits for the user, who posts it or sends it back"
            }
            _ => return Ok(()),
        };
        Err(EngineError::new(ErrorCode::Rule, why))
    }

    /// Only its own live agent may add a reply or a work item draft to a task where one waits for
    /// me or is on its way.
    pub(crate) fn swaps_reply(&self, command: &Command, from: Option<&SessionId>) -> bool {
        let Command::ArtifactAdd(a) = command else {
            return false;
        };
        let task = a.task_id.as_ref().and_then(|t| self.task(t).ok());
        task.is_some_and(|t| {
            let waits = match a.kind {
                ArtifactKind::Summary => {
                    t.block == Some(BlockReason::ReplyDraft) || t.reply_on_its_way()
                }
                ArtifactKind::WorkItemDraft => t.block == Some(BlockReason::WorkItemDraft),
                _ => false,
            };
            let own = from.is_some_and(|s| t.session.as_ref() == Some(s) && self.live.contains(s));
            waits && !own
        })
    }

    /// What `command` makes pabrica write to GitHub, GitLab or Azure DevOps, or `None`. True when
    /// people there read the text as mine.
    pub(crate) fn host_write(&self, command: &Command) -> Option<crate::engine::HostWrite> {
        use Command::*;
        if let Some(text) = self.posts_reply(command) {
            return Some((
                format!(
                    "post this on a review thread, as you\n{}",
                    crate::engine::outside::quoted_lines(&text)
                ),
                true,
            ));
        }
        let title = |id: &RowId| {
            let title = self.row(id).map_or("", |r| &r.title);
            crate::engine::outside::quote(title)
        };
        match command {
            TaskTriage { id, fix: true, .. } if self.task(id).ok()?.kind == TaskKind::FillTfs => {
                let draft = serde_json::to_string_pretty(&self.draft_of(id)?).ok()?;
                let what = format!("write this to the work item, as you\n{draft}");
                return Some((what, true));
            }
            RowUpdateBranch { id } => {
                let what = format!(
                    "push the base branch to the pull request of a row\n{}",
                    title(id)
                );
                return Some((what, false));
            }
            _ => {}
        }
        let push = self
            .pushes_branch(command)
            .map(|row| format!("push the branch of a row to origin\n{}", title(&row)));
        let step = self.engine_step(command).map(|k| {
            let step = k.label();
            format!("run the step \"{step}\", which pabrica does as you")
        });
        let all: Vec<String> = push.into_iter().chain(step).collect();
        (!all.is_empty()).then(|| (all.join("\nIt also wants to "), false))
    }

    /// The row whose branch goes to origin when `command` reports a task done.
    fn pushes_branch(&self, command: &Command) -> Option<RowId> {
        let Command::TaskComplete { id, .. } = command else {
            return None;
        };
        let task = self.task(id).ok()?;
        let repo = self.row(&task.row_id).ok()?.repo.is_some();
        (repo && pushes_after(task.kind)).then(|| task.row_id.clone())
    }

    /// The step on the host (raise the PR, mark it ready) that `command` starts.
    fn engine_step(&self, command: &Command) -> Option<TaskKind> {
        use Command::*;
        let mut tasks = self.tasks.clone();
        let ends = match command {
            TaskCreate(n) => return Some(n.kind).filter(|k| k.runs_in_engine()),
            RowCreate(n) => {
                return match n.start {
                    StartAt::Step(k) => Some(k).filter(|k| k.runs_in_engine()),
                    StartAt::Auto => None,
                };
            }
            RowReopen { id } => {
                let stopped = |t: &&mut Task| &t.row_id == id && t.status == TaskStatus::InProgress;
                for t in tasks.iter_mut().filter(stopped) {
                    t.status = TaskStatus::Waiting;
                }
                None
            }
            TaskUpdate { id, patch } => {
                patch.apply(tasks.iter_mut().find(|t| &t.id == id)?);
                None
            }
            TaskComplete { id, .. }
            | TaskClose { id, .. }
            | PlanApprove { id, .. }
            | TaskTriage { id, .. }
            | TaskMove {
                id,
                to: TaskStatus::Closed,
            } => Some(id),
            TaskRetry { id, .. }
            | TaskReply { id, .. }
            | TaskSnooze { id, .. }
            | TaskReopen { id, .. }
            | TaskStart { id }
            | TaskMove { id, .. }
            | TaskAssign { id, .. } => {
                return Some(self.task(id).ok()?.kind).filter(|k| k.runs_in_engine());
            }
            _ => return None,
        };
        if let Some(id) = ends {
            let t = tasks.iter_mut().find(|t| &t.id == id)?;
            t.status = TaskStatus::Closed;
            t.resolution = Some(Resolution::Done);
        }
        // A step that is due anyway, such as a snoozed one, does not come from this call.
        let due = settle(&mut self.tasks.clone());
        let started = settle(&mut tasks);
        let kinds = started
            .iter()
            .filter(|id| !due.contains(id))
            .filter_map(|id| Some(self.task(id).ok()?.kind));
        kinds.into_iter().find(|k| k.runs_in_engine())
    }

    /// The text that `command` would post on a review thread as me, or `None`.
    pub(crate) fn posts_reply(&self, command: &Command) -> Option<String> {
        let (id, note) = match command {
            Command::TaskTriage {
                id,
                fix: true,
                note,
            } => (id, note),
            Command::TaskComplete { id, summary, .. } => {
                let task = self.task(id).ok()?;
                let posts = !self.reply_waits(task) && self.thread_reply(task, summary).is_some();
                return posts.then(|| summary.clone());
            }
            _ => return None,
        };
        let waits = self.task(id).ok()?.block == Some(BlockReason::ReplyDraft);
        let note = note.clone().filter(|n| !n.trim().is_empty());
        waits.then(|| note.or_else(|| self.reply_draft_of(id)).unwrap_or_default())
    }

    /// The task's latest work item draft.
    fn draft_of(&self, task: &TaskId) -> Option<WorkItemDraft> {
        WorkItemDraft::from_markdown(&self.draft_artifact(task)?.content_md)
    }

    fn draft_artifact(&self, task: &TaskId) -> Option<&Artifact> {
        self.artifacts
            .iter()
            .filter(|a| a.task_id.as_ref() == Some(task) && a.kind == ArtifactKind::WorkItemDraft)
            .max_by_key(|a| a.created_at)
    }

    /// The agent reported; the task now waits on me to decide.
    pub(crate) fn hold_for_me(
        &mut self,
        id: &TaskId,
        reason: BlockReason,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        let block = TransitionCause::Block { reason };
        self.move_task(id, TaskStatus::Blocked, block, now)?;
        let i = self.task_index(id)?;
        self.tasks[i].assignee = Some(AgentId::me());
        // One that may be on the thread is still told, so I do not post it twice.
        let maybe = |r: &mut ReplyPost| !matches!(r, ReplyPost::Failed { maybe_posted, .. } if *maybe_posted);
        self.tasks[i].reply.take_if(maybe);
        self.save_task(i);
        if let Some(s) = self.tasks[i].session.clone() {
            self.finish_session(&s, now);
        }
        let row = self
            .row(&self.tasks[i].row_id)
            .map(|r| r.title.clone())
            .unwrap_or_default();
        let what = match self.tasks[i].kind {
            TaskKind::Plan => "Plan ready for your review",
            TaskKind::PrSummary | TaskKind::CodeReview => {
                "PR summary and code review ready to read"
            }
            TaskKind::AddressComment | TaskKind::TriageComment => {
                "Reply to a comment ready for you to post"
            }
            _ => "Work item changes ready for your review",
        };
        let target = EntityRef::Task(id.clone());
        let mut actions = vec![open_action(target.clone())];
        if self.tasks[i].kind == TaskKind::Plan {
            actions.push(NotificationAction {
                label: "Approve plan".into(),
                command: Command::PlanApprove {
                    id: id.clone(),
                    note: None,
                },
            });
        }
        self.notify(
            NotificationKind::HumanReviewReady,
            format!("{what}: {row}"),
            String::new(),
            Some(target.clone()),
            actions,
            format!("review:{id}:{}", now.timestamp_micros()),
            now,
        );
        Ok(())
    }

    /// My call on a blocked bug Plan or Fill in TFS (`task.triage`, or a reply).
    /// Plan: approve, with `note` kept as a decision; or send back with `note`.
    /// Fill in TFS: write the draft; send back with `note`; or, with no note, discard it.
    pub(crate) fn decide_review(
        &mut self,
        id: &TaskId,
        approve: bool,
        note: Option<String>,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        let task = self.task(id)?.clone();
        let rule = |m: &str| Err(EngineError::new(ErrorCode::Rule, m));
        let decidable = matches!(
            task.block,
            Some(
                BlockReason::PlanReview
                    | BlockReason::WorkItemDraft
                    | BlockReason::ReplyDraft
                    | BlockReason::AgentFailed { .. }
            )
        );
        if task.status != TaskStatus::Blocked || !decidable {
            return rule("only a plan or draft waiting on you can be decided");
        }
        let note = note.filter(|n| !n.trim().is_empty());
        let me = || Some("me".to_owned());
        match (task.kind, approve, note) {
            (TaskKind::Plan, true, note) => {
                if let Some(choice) = note {
                    let d = NewDecision {
                        row_id: task.row_id.clone(),
                        question: "What should the plan keep in mind?".into(),
                        choice,
                        why: String::new(),
                        made_by: Some(AgentId::me()),
                        task_id: Some(id.clone()),
                        yolo: OnBehalf::default(),
                    };
                    self.add_decision(d, now)?;
                }
                let done = TransitionCause::Close {
                    resolution: Resolution::Done,
                };
                self.move_task_as(id, TaskStatus::Closed, done, me(), now)
            }
            // The note names the draft that I read.
            (TaskKind::FillTfs, true, read) => {
                let latest = self.draft_artifact(id).map(|a| a.id.0.clone());
                if read.is_some() && read != latest {
                    let why = "the draft changed after you read it; read it again";
                    return Err(EngineError::new(ErrorCode::Conflict, why));
                }
                let Some(draft) = self.draft_of(id) else {
                    return rule("the task has no draft to write");
                };
                let Some(wi) = self.row(&task.row_id)?.work_item.clone() else {
                    return rule("the row has no work item to write to");
                };
                self.move_task_as(
                    id,
                    TaskStatus::InProgress,
                    TransitionCause::Resume,
                    me(),
                    now,
                )?;
                self.out.effects.push(Effect::WriteWorkItem {
                    task: id.clone(),
                    wi,
                    draft,
                });
                Ok(())
            }
            // The reply box text, if any, replaces the agent's draft.
            (TaskKind::AddressComment | TaskKind::TriageComment, true, note) => {
                let draft = self.reply_draft_of(id);
                let body = note.or_else(|| draft.clone()).unwrap_or_default();
                if let Some(action) = self.thread_reply(&task, &body) {
                    if draft.as_ref() != Some(&body) {
                        // Kept as the draft, so nothing I typed is lost if the post fails.
                        let mine = NewArtifact {
                            row_id: None,
                            task_id: None,
                            kind: ArtifactKind::Summary,
                            title: "Summary".into(),
                            content_md: body,
                            path: None,
                        };
                        self.put_artifact(task.row_id.clone(), Some(id.clone()), mine, now);
                    }
                    self.post_reply(id, action);
                    return Ok(());
                }
                let done = TransitionCause::Close {
                    resolution: Resolution::Done,
                };
                self.move_task_as(id, TaskStatus::Closed, done, me(), now)
            }
            // Discard: the fix stays, the thread is left open on the PR.
            (TaskKind::AddressComment | TaskKind::TriageComment, false, _) => {
                let done = TransitionCause::Close {
                    resolution: Resolution::Done,
                };
                self.move_task_as(id, TaskStatus::Closed, done, me(), now)
            }
            (TaskKind::FillTfs, false, None) => {
                let gone = TransitionCause::Close {
                    resolution: Resolution::Cancelled,
                };
                self.move_task_as(id, TaskStatus::Closed, gone, me(), now)
            }
            (TaskKind::Plan, false, None) => rule("say what to change in the reply box"),
            (TaskKind::Plan | TaskKind::FillTfs, false, Some(n)) => {
                let i = self.task_index(id)?;
                self.tasks[i].assignee = None;
                self.save_task(i);
                self.add_note(id, format!("The human wants changes: {n}"));
                self.move_task_as(id, TaskStatus::Waiting, TransitionCause::Requeue, me(), now)
            }
            _ => rule("only a plan or draft waiting on you can be decided"),
        }
    }

    /// The approved draft was written to the work item, or not.
    pub(crate) fn on_work_item_written(
        &mut self,
        task: &TaskId,
        wi: WorkItemRef,
        result: Result<(), String>,
        now: Timestamp,
    ) {
        let Some(row_id) = self.task(task).ok().map(|t| t.row_id.clone()) else {
            return;
        };
        match result {
            Ok(()) => {
                let a = NewArtifact {
                    row_id: None,
                    task_id: None,
                    kind: ArtifactKind::Link,
                    title: "Work item updated".into(),
                    content_md: format!("Wrote the approved draft to {wi}."),
                    path: None,
                };
                self.put_artifact(row_id, Some(task.clone()), a, now);
                self.out.effects.push(Effect::FetchWorkItem(wi));
                self.engine_close(task, Resolution::Done, now);
            }
            Err(e) => self.engine_failed(task, format!("Could not write the work item: {e}"), now),
        }
    }

    /// `task.fail`: Validate found the bug still there. The row's Fix runs again with the
    /// findings, and the phases after it (Review, Validate...) follow it again.
    pub(crate) fn fail_validation(
        &mut self,
        id: &TaskId,
        findings: String,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        let task = self.task(id)?.clone();
        if task.kind != TaskKind::Validate || task.status != TaskStatus::InProgress {
            return Err(EngineError::new(
                ErrorCode::Rule,
                "only a running Validate task can fail",
            ));
        }
        let fails = self
            .artifacts
            .iter()
            .filter(|a| a.task_id.as_ref() == Some(id) && a.title == VALIDATE_FAILED)
            .count();
        let a = NewArtifact {
            row_id: None,
            task_id: None,
            kind: ArtifactKind::ReviewReport,
            title: VALIDATE_FAILED.into(),
            content_md: findings.clone(),
            path: None,
        };
        self.put_artifact(task.row_id.clone(), Some(id.clone()), a, now);
        let fix = self
            .tasks
            .iter()
            .filter(|t| t.row_id == task.row_id && t.order < task.order)
            .filter(|t| matches!(t.kind, TaskKind::Fix | TaskKind::Develop))
            .filter(|t| t.status == TaskStatus::Closed)
            .max_by_key(|t| t.order)
            .map(|t| t.id.clone());
        let Some(fix) = fix.filter(|_| fails + 1 < MAX_VALIDATE_FAILS) else {
            // No fix to send back to, or it keeps failing: the human decides.
            let text = format!("Validation failed again; the fix is not working.\n\n{findings}");
            let reason = BlockReason::Question {
                text,
                questions: Vec::new(),
            };
            return self.move_task(
                id,
                TaskStatus::Blocked,
                TransitionCause::Block { reason },
                now,
            );
        };
        // Back to Waiting, not Closed, so Human review never looks ready in between.
        let pabrica = || Some("pabrica".to_owned());
        self.move_task_as(
            id,
            TaskStatus::Waiting,
            TransitionCause::Requeue,
            pabrica(),
            now,
        )?;
        if let Some(s) = &task.session {
            self.finish_session(s, now);
        }
        self.move_task_as(
            &fix,
            TaskStatus::Waiting,
            TransitionCause::Reopen,
            pabrica(),
            now,
        )?;
        self.add_note(
            &fix,
            format!("Validation found the bug is still there. Fix it again.\n\n{findings}"),
        );
        self.requeue_after(&fix, now);
        Ok(())
    }

    /// Fill in TFS on a row with no work item has nothing to fill: closed as not needed.
    pub(crate) fn skip_unneeded(&mut self, task: &Task, now: Timestamp) -> bool {
        if self.block_verify_without_envs(task, now) {
            return true;
        }
        let skip = task.kind == TaskKind::FillTfs
            && self.row(&task.row_id).is_ok_and(|r| r.work_item.is_none());
        if skip {
            self.skip(&task.id, "No work item on this row", now);
        }
        skip
    }
}

impl State {
    /// A PR review row whose PR is already approved needs no summary or code review: close the
    /// ones not started. One I moved back out of Closed myself runs anyway.
    pub(crate) fn skip_if_approved(&mut self, row: &RowId, now: Timestamp) {
        let Ok(r) = self.row(row) else { return };
        let approved = r.kind == RowKind::PrReview
            && r.pr
                .as_ref()
                .and_then(|p| self.pr_snapshot(p))
                .is_some_and(|s| s.review == ReviewDecision::Approved);
        if !approved {
            return;
        }
        let me = AgentId::me().0;
        let redo = |id: &TaskId| {
            self.task_status
                .iter()
                .any(|c| &c.task_id == id && c.from == TaskStatus::Closed && c.by == me)
        };
        let skip: Vec<TaskId> = self
            .tasks
            .iter()
            .filter(|t| {
                &t.row_id == row && matches!(t.kind, TaskKind::PrSummary | TaskKind::CodeReview)
            })
            .filter(|t| t.status == TaskStatus::Waiting && !redo(&t.id))
            .filter(|t| !self.pending_prompt.contains_key(&t.id))
            .map(|t| t.id.clone())
            .collect();
        for id in skip {
            self.engine_close(&id, Resolution::Superseded, now);
        }
    }
}

impl State {
    /// The approval that closed these is gone. One that ran, or that I closed, is left closed.
    fn reopen_skipped_reviews(&mut self, pr: &PrRef, now: Timestamp) {
        let on_pr = |id: &RowId| {
            self.row(id).is_ok_and(|r| {
                r.is_open() && r.kind == RowKind::PrReview && r.pr.as_ref() == Some(pr)
            })
        };
        let skipped = |t: &Task| {
            let mut all = self.task_status.iter().filter(|c| c.task_id == t.id);
            let ran = all.clone().any(|c| c.to == TaskStatus::InProgress);
            !ran && all.next_back().is_some_and(|c| c.by == "pabrica")
        };
        let back: Vec<TaskId> = (self.tasks.iter())
            .filter(|t| matches!(t.kind, TaskKind::PrSummary | TaskKind::CodeReview))
            .filter(|t| t.resolution == Some(Resolution::Superseded) && !t.is_open())
            .filter(|t| on_pr(&t.row_id) && skipped(t))
            .map(|t| t.id.clone())
            .collect();
        for id in back {
            let by = Some("pabrica".to_owned());
            let _ = self.move_task_as(&id, TaskStatus::Waiting, TransitionCause::Reopen, by, now);
        }
    }
}

#[cfg(test)]
mod skip_tests {
    use chrono::{TimeZone, Utc};
    use pabrica_config::Config;

    use super::*;

    #[test]
    fn a_skipped_step_says_why_and_the_row_does_not_say_done() {
        let now = Utc.with_ymd_and_hms(2026, 12, 22, 8, 0, 0).unwrap();
        let mut s = State::new(Default::default(), &Config::default(), now);
        let row = s.create_row(NewRow::new(RowKind::Feature, "Export"), now);
        let task = |s: &State, k: TaskKind| {
            s.tasks
                .iter()
                .find(|t| t.row_id == row && t.kind == k)
                .cloned()
                .unwrap()
        };
        s.start_engine_task(&task(&s, TaskKind::RaiseDraftPr).id, now);
        s.start_engine_task(&task(&s, TaskKind::MarkReady).id, now);
        for k in [TaskKind::RaiseDraftPr, TaskKind::MarkReady, TaskKind::Merge] {
            assert_eq!(task(&s, k).resolution, Some(Resolution::Cancelled), "{k:?}");
        }
        let why: Vec<&str> = s.artifacts.iter().map(|a| a.title.as_str()).collect();
        assert!(
            why.contains(&"Skipped Raise draft PR: No repo on this row"),
            "{why:?}"
        );
        assert!(
            why.iter().any(|t| t.ends_with(": No PR to merge")),
            "{why:?}"
        );

        s.close_row(&row, true, now).unwrap();
        let n = s.notifications.last().unwrap();
        assert_eq!(n.title, "Closed without a PR: Export");
        assert!(
            n.body.contains("did not run: No repo on this row."),
            "{}",
            n.body
        );
    }

    #[test]
    fn plan_approve_approves_a_plan_waiting_on_me_and_its_toast_offers_it() {
        let now = Utc.with_ymd_and_hms(2026, 12, 22, 8, 0, 0).unwrap();
        let mut s = State::new(Default::default(), &Config::default(), now);
        let row = s.create_row(NewRow::new(RowKind::Feature, "Export"), now);
        let id = |s: &State, k: TaskKind| {
            let t = s.tasks.iter().find(|t| t.row_id == row && t.kind == k);
            t.unwrap().id.clone()
        };
        let plan = id(&s, TaskKind::Plan);
        let research = id(&s, TaskKind::Research);
        s.handle(Command::TaskStart { id: plan.clone() }, now)
            .unwrap();
        s.hold_for_me(&plan, BlockReason::PlanReview, now).unwrap();
        let approve = Command::PlanApprove {
            id: plan.clone(),
            note: None,
        };
        let n = s.notifications.last().unwrap();
        assert!(
            n.actions.iter().any(|a| a.command == approve),
            "{:?}",
            n.actions
        );

        let not_a_plan = Command::PlanApprove {
            id: research,
            note: None,
        };
        assert!(s.handle(not_a_plan, now).is_err());
        s.handle(approve, now).unwrap();
        let t = s.task(&plan).unwrap();
        assert_eq!(
            (t.status, t.resolution),
            (TaskStatus::Closed, Some(Resolution::Done))
        );
    }
}
