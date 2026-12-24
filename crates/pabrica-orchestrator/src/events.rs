//! Integration events to tasks, PR and work item linking, row closing, and session outcomes.

use pabrica_agents::{
    AgentControl, AgentEvent, COMPACT_COMMAND, ContextAction, ContextMonitor, handoff_request,
};
use pabrica_core::*;
use pabrica_integrations::ProviderAction;

use crate::persist::Change;
use crate::state::{Effect, IntegrationPrefs, NOT_NOW, State, open_action};

/// Dedupe key prefix of the "Behind main" notification.
const BEHIND: &str = "behind:";

impl State {
    pub(crate) fn me_on(&self, provider: &ProviderId) -> Identity {
        self.identities
            .iter()
            .find(|i| &i.provider == provider)
            .cloned()
            .unwrap_or(Identity {
                provider: provider.clone(),
                login: String::new(),
                display_name: None,
            })
    }

    /// Places one integration event: tasks, snapshot changes, notifications, row closing.
    pub fn on_integration(&mut self, ev: IntegrationEvent, now: Timestamp) {
        match ev.target.clone() {
            EntityRef::Pr(pr) => self.on_pr_event(pr, ev, now),
            EntityRef::WorkItem(wi) => {
                if let EventKind::ClaudeMention {
                    comment_id,
                    author,
                    excerpt,
                    url,
                } = &ev.kind
                    && self.me_on(&wi.provider).is(author)
                {
                    let yolo = self
                        .rows
                        .iter()
                        .any(|r| r.is_open() && r.yolo && r.work_item.as_ref() == Some(&wi));
                    self.out.effects.push(Effect::AnswerMention {
                        wi: wi.clone(),
                        comment_id: comment_id.clone(),
                        excerpt: excerpt.clone(),
                        url: url.clone(),
                        yolo,
                    });
                }
                if let EventKind::WorkItemChanged { fields, .. } = &ev.kind {
                    let title = self.title_of(&EntityRef::WorkItem(wi.clone()));
                    self.notify(
                        NotificationKind::WorkItemChanged,
                        format!("{title} changed"),
                        fields.join(", "),
                        Some(EntityRef::WorkItem(wi.clone())),
                        vec![open_action(EntityRef::WorkItem(wi.clone()))],
                        format!("workitem:{}", ev.key),
                        now,
                    );
                    self.out.effects.push(Effect::FetchWorkItem(wi));
                }
            }
            EntityRef::Url(url) => self.on_issue_event(&url, ev, now),
            _ => {}
        }
    }

    /// An `@claude` mention on an issue. The issue's open row takes it; my new mention on an
    /// issue without one opens a Personal row for it, which closes once its tasks are done.
    fn on_issue_event(&mut self, url: &str, ev: IntegrationEvent, now: Timestamp) {
        if !matches!(
            ev.kind,
            EventKind::ClaudeMention { .. } | EventKind::ClaudeAnswered { .. }
        ) {
            return;
        }
        let row = issue_row(&self.rows, &self.tasks, url);
        let row = match row {
            Some(r) => r,
            None => {
                let handled = self
                    .tasks
                    .iter()
                    .any(|t| matches!(&t.origin, TaskOrigin::Event { key } if key == &ev.key));
                let EventKind::ClaudeMention { author, .. } = &ev.kind else {
                    return;
                };
                let mine = self.identities.iter().any(|i| i.is(author));
                if handled || !mine {
                    return;
                }
                let mut new = NewRow::new(RowKind::Personal, issue_title(url));
                new.body_md = url.to_owned();
                self.create_row(new, now)
            }
        };
        self.apply_to_row(&row, &ev, now);
    }

    fn on_pr_event(&mut self, pr: PrRef, ev: IntegrationEvent, now: Timestamp) {
        let was = self.pr_snapshot(&pr).map(|s| s.review);
        self.apply_to_snapshot(&pr, &ev.kind, now);
        let rows: Vec<RowId> = self
            .rows
            .iter()
            .filter(|r| r.is_open() && r.pr.as_ref() == Some(&pr))
            .map(|r| r.id.clone())
            .collect();
        if rows.is_empty() {
            match &ev.kind {
                EventKind::PrOpened { .. }
                | EventKind::ReviewRequested
                | EventKind::MyApprovalReset { .. } => {
                    self.unlinked.entry(pr.clone()).or_default().push(ev);
                    self.out.effects.push(Effect::FetchPr(pr));
                }
                EventKind::Mention {
                    author,
                    excerpt,
                    url,
                } if !self.me_on(&pr.provider).is(author) => {
                    self.notify(
                        NotificationKind::Mention,
                        format!("{author} mentioned you on #{}", pr.number),
                        excerpt.clone(),
                        Some(EntityRef::Pr(pr.clone())),
                        vec![open_action(EntityRef::Pr(pr.clone()))],
                        format!("mention:{url}"),
                        now,
                    );
                }
                _ => {}
            }
            return;
        }
        for row in &rows {
            self.apply_to_row(row, &ev, now);
        }
        self.review_moved(&pr, was, now);
        // Ready for review, by pabrica or by me on the host. Back to draft reopens nothing.
        if ev.kind == EventKind::PrReady {
            self.on_pr_ready(&pr, now);
        }
        if matches!(
            ev.kind,
            EventKind::PrMerged
                | EventKind::PrClosed
                | EventKind::PrOpened { .. }
                | EventKind::PrReviewDropped { .. }
        ) {
            self.out.effects.push(Effect::FetchPr(pr));
        }
    }

    fn apply_to_row(&mut self, row_id: &RowId, ev: &IntegrationEvent, now: Timestamp) {
        let Ok(row) = self.row(row_id).cloned() else {
            return;
        };
        let me = match (&ev.target, &ev.kind) {
            (EntityRef::Pr(p), _) => self.me_on(&p.provider),
            // An issue URL names no account: the mention is mine if its author is one of my logins.
            (EntityRef::Url(_), EventKind::ClaudeMention { author, .. }) => self
                .identities
                .iter()
                .find(|i| i.is(author))
                .cloned()
                .unwrap_or_else(|| self.me_on(&ProviderId(String::new()))),
            (EntityRef::Url(_), _) => self.me_on(&ProviderId(String::new())),
            _ => return,
        };
        // Add follow-ups first: closing the merge task may otherwise close the row before cleanup exists.
        let mut new = tasks_for_event(&row, &self.tasks, ev, &me);
        new.retain(|t| !self.event_tasks_off.contains(&t.kind));
        let ids = self.add_tasks(new, now);
        let mentions: Vec<TaskId> = ids
            .into_iter()
            .filter(|id| {
                self.task(id)
                    .is_ok_and(|t| t.kind == TaskKind::ClaudeMention)
            })
            .collect();
        self.batch_mentions.extend(mentions);
        if let Some((id, answer)) = claude_answer_for(row_id, &self.tasks, ev)
            && self
                .move_task(
                    &id,
                    TaskStatus::Answered,
                    TransitionCause::Answered { answer },
                    now,
                )
                .is_ok()
        {
            // Made from this same poll: the answer was already there, so nothing is left to read.
            let stale = self.batch_mentions.contains(&id);
            if stale {
                let done = TransitionCause::Close {
                    resolution: pabrica_core::Resolution::Done,
                };
                let _ = self.move_task(&id, TaskStatus::Closed, done, now);
            } else {
                self.notify_answered(&id, now);
            }
        }
        if let Some(check) = check_reply_for(row_id, &self.tasks, ev)
            && let Ok(i) = self.task_index(&check.id)
        {
            self.tasks[i] = check;
            self.save_task(i);
            self.board_changed(EntityRef::Row(row_id.clone()));
        }
        // My review of someone else's PR: these end with the PR, or when I act again.
        const MY_REVIEW: [TaskKind; 3] = [
            TaskKind::ReReview,
            TaskKind::AwaitAuthor,
            TaskKind::CheckReply,
        ];
        match &ev.kind {
            EventKind::PrMerged | EventKind::PrClosed => {
                if ev.kind == EventKind::PrMerged {
                    self.close_kind(row_id, TaskKind::Merge, Resolution::Done, now);
                    self.close_kind(row_id, TaskKind::MarkReady, Resolution::Superseded, now);
                }
                for kind in MY_REVIEW {
                    self.close_kind(row_id, kind, Resolution::Superseded, now);
                }
            }
            EventKind::MergeQueueLeft => self.on_merge_queue_left(row_id, now),
            EventKind::BranchBehind { head_sha } if row.kind != RowKind::PrReview => {
                self.notify_behind(&row, &ev.target, head_sha, now)
            }
            EventKind::CiPassed { .. } => {
                for kind in [TaskKind::FixCi, TaskKind::FixTests] {
                    self.supersede_waiting(row_id, kind, now);
                }
            }
            EventKind::MyApproved { .. } => {
                self.close_kind(row_id, TaskKind::ReReview, Resolution::Done, now)
            }
            // Someone else approved: my re-approval is no longer needed.
            EventKind::PrApproved { .. } => {
                self.skip_if_approved(row_id, now);
                self.close_kind(row_id, TaskKind::ReReview, Resolution::Superseded, now)
            }
            // Reset while the PR is still approved by others: nothing for me to do.
            EventKind::MyApprovalReset { .. } if matches!(&ev.target, EntityRef::Pr(p) if self.pr_snapshot(p).is_some_and(|s| s.review == ReviewDecision::Approved)) => {
                self.close_kind(row_id, TaskKind::ReReview, Resolution::Superseded, now)
            }
            EventKind::PrMergeReady { head_sha } => {
                // Merge-ready says approved, green and mergeable at this head; a pipeline Merge approves it.
                if let EntityRef::Pr(p) = &ev.target
                    && let Some(s) = self.prs.iter_mut().find(|s| &s.pr == p)
                {
                    s.head_sha = head_sha.clone();
                    s.draft = false;
                    s.review = ReviewDecision::Approved;
                    s.checks = CheckRollup::Success;
                    s.mergeable = Mergeable::Mergeable;
                    s.updated_at = now;
                    let s = s.clone();
                    self.out.changes.push(Change::Pr(s));
                    self.board_changed(EntityRef::Pr(p.clone()));
                }
                let url = match &ev.target {
                    EntityRef::Pr(p) => self
                        .pr_snapshot(p)
                        .map_or_else(|| p.to_string(), |s| s.url.clone()),
                    _ => String::new(),
                };
                self.arm_merge(row_id, url, now);
            }
            EventKind::MyCommentResolved { thread_id } => {
                for id in my_comment_tasks(row_id, &self.tasks, &ev.target, thread_id) {
                    let _ = self.move_task(
                        &id,
                        TaskStatus::Closed,
                        TransitionCause::Close {
                            resolution: Resolution::Done,
                        },
                        now,
                    );
                }
            }
            _ => {}
        }
        self.check_close(row_id, now);
    }

    /// My PR fell behind its base: no task (updating can reset approvals), but I hear of it.
    fn notify_behind(&mut self, row: &Row, target: &EntityRef, head_sha: &str, now: Timestamp) {
        let EntityRef::Pr(pr) = target else { return };
        let base = self
            .pr_snapshot(pr)
            .map_or_else(|| "its base".to_owned(), |s| s.base_branch.clone());
        let open = open_action(EntityRef::Row(row.id.clone()));
        let update = NotificationAction {
            label: "Update branch".into(),
            command: Command::RowUpdateBranch { id: row.id.clone() },
        };
        self.notify(
            NotificationKind::Custom,
            format!("Behind {base}: {} #{}", row.title, pr.number),
            "Update branch merges the base in and pushes. Approvals may reset.".into(),
            Some(EntityRef::Row(row.id.clone())),
            vec![open, update],
            format!("{BEHIND}{pr}@{head_sha}"),
            now,
        );
    }

    /// The PR caught up with its base: its "Behind" notifications are done.
    fn resolve_behind(&mut self, pr: &PrRef, now: Timestamp) {
        let key = format!("{BEHIND}{pr}@");
        let mut any = false;
        for n in self
            .notifications
            .iter_mut()
            .filter(|n| n.resolved_at.is_none() && n.dedupe_key.starts_with(&key))
        {
            n.resolved_at = Some(now);
            self.out.changes.push(Change::Notification(n.clone()));
            any = true;
        }
        if any {
            self.out.events.push(Event::NotificationsChanged);
        }
    }

    fn close_kind(&mut self, row: &RowId, kind: TaskKind, res: Resolution, now: Timestamp) {
        let ids: Vec<TaskId> = self
            .tasks
            .iter()
            .filter(|t| &t.row_id == row && t.kind == kind && t.is_open())
            .map(|t| t.id.clone())
            .collect();
        for id in ids {
            let _ = self.move_task(
                &id,
                TaskStatus::Closed,
                TransitionCause::Close { resolution: res },
                now,
            );
        }
    }

    /// A newer commit went green, so repair tasks nobody started are stale.
    fn supersede_waiting(&mut self, row: &RowId, kind: TaskKind, now: Timestamp) {
        let ids: Vec<TaskId> = self
            .tasks
            .iter()
            .filter(|t| &t.row_id == row && t.kind == kind && t.status == TaskStatus::Waiting)
            .map(|t| t.id.clone())
            .collect();
        for id in ids {
            let _ = self.move_task(
                &id,
                TaskStatus::Closed,
                TransitionCause::Close {
                    resolution: Resolution::Superseded,
                },
                now,
            );
        }
    }

    fn apply_to_snapshot(&mut self, pr: &PrRef, kind: &EventKind, now: Timestamp) {
        let Some(s) = self.prs.iter_mut().find(|p| &p.pr == pr) else {
            return;
        };
        match kind {
            EventKind::PrMerged => s.state = PrState::Merged,
            EventKind::PrClosed => s.state = PrState::Closed,
            // Only a closed PR can be opened again.
            EventKind::PrOpened { draft } if s.state == PrState::Closed => {
                s.state = PrState::Open;
                s.draft = *draft;
            }
            EventKind::PrDraft => s.draft = true,
            EventKind::PrReady => s.draft = false,
            EventKind::PrApproved { approvers } => {
                s.review = ReviewDecision::Approved;
                s.approvers = approvers.clone();
            }
            EventKind::PrChangesRequested { approvers } => {
                s.review = ReviewDecision::ChangesRequested;
                s.approvers = approvers.clone();
            }
            EventKind::PrReviewDropped { review, approvers } => {
                s.review = *review;
                s.approvers = approvers.clone();
            }
            EventKind::MergeQueueLeft => s.in_merge_queue = false,
            // Only the poll says when it is no longer behind; till then the card offers Update branch.
            EventKind::BranchBehind { .. } if s.state == PrState::Open => {
                s.mergeable = Mergeable::Behind
            }
            _ => return,
        }
        s.updated_at = now;
        let s = s.clone();
        if matches!(
            kind,
            EventKind::PrApproved { .. }
                | EventKind::PrChangesRequested { .. }
                | EventKind::PrReviewDropped { .. }
        ) {
            self.review_told.insert(pr.clone(), now);
        }
        self.out.changes.push(Change::Pr(s));
        self.board_changed(EntityRef::Pr(pr.clone()));
    }

    /// What a poll saw of a PR, after its events. Its own copy can be the same as before while
    /// mine is not: a detail read saw a change that was undone before the next poll.
    pub fn on_pr_polled(&mut self, mut seen: PrSnapshot, asked: Timestamp, now: Timestamp) {
        let pr = seen.pr.clone();
        if self.pr_read.get(&pr).is_some_and(|read| asked < *read) {
            return;
        }
        let Some(old) = self.prs.iter_mut().find(|s| s.pr == pr) else {
            return;
        };
        seen.updated_at = old.updated_at;
        if *old == seen || old.state == PrState::Merged {
            return;
        }
        seen.updated_at = now;
        let was = old.review;
        *old = seen.clone();
        if was != seen.review {
            self.review_told.insert(pr.clone(), now);
        }
        self.out.changes.push(Change::Pr(seen));
        self.board_changed(EntityRef::Pr(pr.clone()));
        self.review_moved(&pr, Some(was), now);
    }

    /// Fresh PR detail: cache it, link it to a row, maybe track it, maybe close rows.
    pub fn on_pr_detail(&mut self, mut d: PrDetail, now: Timestamp) {
        let pr = d.snapshot.pr.clone();
        if let (false, Some(asked)) = (d.from_cache, d.fetched_at) {
            self.pr_read.insert(pr.clone(), asked);
        }
        // A cached copy from before a poll's news, such as an approval, must not undo it.
        if let Some(old) = self.pr_snapshot(&pr)
            && d.from_cache
            && d.snapshot.updated_at < old.updated_at
        {
            d.snapshot = old.clone();
        }
        // A read can lag a merge or close we already saw. Only a fresh one can reopen a closed PR.
        if let Some(old) = self.pr_snapshot(&pr)
            && (old.state == PrState::Merged || old.state == PrState::Closed && d.from_cache)
            && !d.snapshot.is_done()
            && old.head_sha == d.snapshot.head_sha
        {
            d.snapshot.state = old.state;
        }
        let was = self.pr_snapshot(&pr).map(|s| s.review);
        // Asked before a poll told of a dismissal, and answered after it.
        if let (Some(asked), Some(told), Some(was)) = (d.fetched_at, self.review_told.get(&pr), was)
            && asked < *told
        {
            d.snapshot.review = was;
        }
        let changed = self.pr_snapshot(&pr) != Some(&d.snapshot);
        if changed {
            match self.prs.iter_mut().find(|p| p.pr == pr) {
                Some(slot) => *slot = d.snapshot.clone(),
                None => self.prs.push(d.snapshot.clone()),
            }
            self.out.changes.push(Change::Pr(d.snapshot.clone()));
        }
        // An open pane reads again after this, so with nothing new it would never stop.
        let news = !d.from_cache && {
            let text = PrDetail {
                fetched_at: None,
                ..d.clone()
            };
            self.detail_is_new(EntityRef::Pr(pr.clone()), &text)
        };
        if changed || news {
            self.board_changed(EntityRef::Pr(pr.clone()));
        }
        if d.snapshot.mergeable != Mergeable::Behind {
            self.resolve_behind(&pr, now);
        }
        self.infer_titles();
        self.auto_start_from_pr(&d.snapshot, now);
        // New commits since merge-ready: that Merge task no longer matches what I would merge.
        if !d.from_cache
            && self
                .tasks
                .iter()
                .any(|t| t.kind == TaskKind::Merge && t.is_open())
        {
            let _ = self.approved_merge_sha(&pr, false, now);
        }
        let me = self.me_on(&pr.provider);
        if !me.login.is_empty()
            && !me.login.eq_ignore_ascii_case(&d.author)
            && self.foreign_prs.insert(pr.clone())
        {
            let all: Vec<&PrRef> = self.foreign_prs.iter().collect();
            let v = serde_json::to_value(all).unwrap_or_default();
            self.kv(crate::state::kv::FOREIGN_PRS, v);
        }

        let waiting = self.unlinked.remove(&pr).unwrap_or_default();
        let on_board = |r: &Row| r.is_open() && r.pr.as_ref() == Some(&pr);
        if !waiting.is_empty() && !d.snapshot.is_done() && !self.rows.iter().any(on_board) {
            self.reopen_review(&pr, now);
        }
        if !waiting.is_empty() && !self.rows.iter().any(|r| r.pr.as_ref() == Some(&pr)) {
            self.link_or_track(&d, &waiting, now);
        }
        self.link_work_item(&pr, &d.body_md);
        for i in 0..self.rows.len() {
            let r = &self.rows[i];
            if r.is_open() && r.branch.is_none() && r.pr.as_ref() == Some(&pr) {
                self.rows[i].branch = crate::state::pr_branch(r.kind, Some(&d.snapshot));
                if self.rows[i].branch.is_some() {
                    self.save_row(i);
                }
            }
        }
        let linked: Vec<RowId> = self
            .rows
            .iter()
            .filter(|r| r.is_open() && r.pr.as_ref() == Some(&pr))
            .map(|r| r.id.clone())
            .collect();
        for row in &linked {
            for ev in &waiting {
                self.apply_to_row(row, ev, now);
            }
            self.skip_if_approved(row, now);
            self.check_close(row, now);
        }
        self.review_moved(&pr, was, now);
        if d.snapshot.state == PrState::Open && !d.snapshot.draft {
            self.close_mark_ready_done(&pr, now);
        }
    }

    fn link_or_track(&mut self, d: &PrDetail, waiting: &[IntegrationEvent], now: Timestamp) {
        let pr = d.snapshot.pr.clone();
        let name = pr
            .repo
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_lowercase();
        // The same branch name in another repo is someone else's PR.
        let same_repo = |r: &Row| match r
            .repo
            .as_ref()
            .and_then(|id| self.integrations.repo_names.get(id))
        {
            Some(names) => names.contains(&name),
            None => true,
        };
        let on_branch = self.rows.iter().position(|r| {
            r.is_open()
                && r.pr.is_none()
                && r.branch.as_deref() == Some(&d.snapshot.head_branch)
                && same_repo(r)
        });
        if let Some(i) = on_branch {
            self.rows[i].pr = Some(pr);
            self.save_row(i);
            return;
        }
        let requested = waiting.iter().any(|e| {
            matches!(
                e.kind,
                EventKind::ReviewRequested | EventKind::MyApprovalReset { .. }
            )
        });
        let track = self
            .integrations
            .auto_track
            .get(&pr.provider)
            .copied()
            .unwrap_or(true);
        if requested && track && !d.snapshot.is_done() {
            let mut new = NewRow::new(RowKind::PrReview, format!("Review: {}", d.snapshot.title));
            new.pr = Some(pr);
            // Someone else's code: no agent starts until I release the hold.
            new.hold = true;
            self.create_row(new, now);
        }
    }

    /// `AB#1234` in a PR body links the row to that work item.
    fn link_work_item(&mut self, pr: &PrRef, body: &str) {
        let Some(id) = ab_id(body) else { return };
        let Some((provider, _, project)) = self.integrations.ado.first().cloned() else {
            return;
        };
        for i in 0..self.rows.len() {
            if self.rows[i].pr.as_ref() == Some(pr) && self.rows[i].work_item.is_none() {
                let wi = WorkItemRef {
                    provider: provider.clone(),
                    project: project.clone(),
                    id,
                };
                self.rows[i].work_item = Some(wi.clone());
                self.save_row(i);
                self.out.effects.push(Effect::FetchWorkItem(wi));
            }
        }
    }

    pub fn on_work_item_detail(&mut self, d: WorkItemDetail) {
        let wi = EntityRef::WorkItem(d.snapshot.wi.clone());
        let news = !d.from_cache && {
            let text = WorkItemDetail {
                fetched_at: None,
                ..d.clone()
            };
            self.detail_is_new(wi.clone(), &text)
        };
        let s = d.snapshot;
        let slot = self.work_items.iter().position(|w| w.wi == s.wi);
        let changed = slot.is_none_or(|i| self.work_items[i] != s);
        if changed {
            match slot {
                Some(i) => self.work_items[i] = s.clone(),
                None => self.work_items.push(s.clone()),
            }
            self.out.changes.push(Change::WorkItem(s));
        }
        // As for a PR: an open pane reads again after this.
        if changed || news {
            self.board_changed(wi);
        }
        self.infer_titles();
    }

    /// Whether a host's detail says something other than the last time.
    fn detail_is_new(&mut self, target: EntityRef, detail: &impl serde::Serialize) -> bool {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::hash::DefaultHasher::new();
        serde_json::to_string(detail)
            .unwrap_or_default()
            .hash(&mut h);
        let now = h.finish();
        self.detail_seen.insert(target, now) != Some(now)
    }

    /// Records a poll's outcome for `integration.status`, and warns on sign-in or quota trouble.
    pub fn on_polled(&mut self, h: IntegrationHealth, now: Timestamp) {
        let key = format!("integration:{}:{:?}", h.id, h.state);
        match h.state {
            HealthState::Connected => {
                let mut any = false;
                for n in self.notifications.iter_mut().filter(|n| {
                    n.kind == NotificationKind::IntegrationProblem
                        && n.resolved_at.is_none()
                        && n.dedupe_key.starts_with(&format!("integration:{}:", h.id))
                }) {
                    n.resolved_at = Some(now);
                    self.out.changes.push(Change::Notification(n.clone()));
                    any = true;
                }
                if any {
                    self.out.events.push(Event::NotificationsChanged);
                }
            }
            HealthState::AuthFailed | HealthState::RateLimited => {
                let what = if h.state == HealthState::AuthFailed {
                    "token rejected"
                } else {
                    "rate limited"
                };
                self.notify(
                    NotificationKind::IntegrationProblem,
                    format!("{}: {what}", h.id),
                    h.message.clone().unwrap_or_default(),
                    None,
                    vec![NotificationAction {
                        label: "Open settings".into(),
                        command: Command::AppNavigate {
                            route: Route::Settings(Some("integrations".into())),
                        },
                    }],
                    key,
                    now,
                );
            }
            HealthState::Unreachable => {}
        }
        let changed = self.health.get(&h.id).map(|o| o.state) != Some(h.state);
        self.health.insert(h.id.clone(), h);
        if changed {
            self.out
                .events
                .push(Event::changed(Topic::Integrations, vec![]));
        }
    }

    /// Kubernetes and CloudWatch health from an on-demand `devops.*` call. No notification: nothing
    /// polls these, so a failure only shows on the status bar light.
    pub fn on_devops_checked(&mut self, list: Vec<IntegrationHealth>) {
        for h in list {
            self.health.insert(h.id.clone(), h);
        }
        self.out
            .events
            .push(Event::changed(Topic::Integrations, vec![]));
    }

    // ---- session outcomes ----

    pub fn on_agent_event(&mut self, id: &SessionId, ev: AgentEvent, now: Timestamp) {
        let Some(session) = self.session(id).cloned() else {
            return;
        };
        let task = session
            .task_id
            .as_ref()
            .and_then(|t| self.task(t).ok().cloned());
        // Events from a session the task has moved on from only go to the transcript.
        let current = task
            .as_ref()
            .is_some_and(|t| t.session.as_ref() == Some(id));
        let policy = self.context_policy;
        let context = self
            .monitors
            .entry(id.clone())
            .or_insert_with(|| ContextMonitor {
                context_tokens: session.context_tokens,
                context_limit: session.context_limit,
                ..ContextMonitor::new(policy)
            })
            .observe(&ev);
        // Claude has the note once it says anything for it. The end of a compaction says nothing.
        let heard = match &ev {
            AgentEvent::Started { .. }
            | AgentEvent::AssistantText(_)
            | AgentEvent::ToolUse { .. }
            | AgentEvent::PermissionRequest { .. }
            | AgentEvent::Question { .. } => true,
            // A session that never started had an error of its own, such as a lost conversation.
            AgentEvent::TurnEnded { is_error, .. } => {
                !is_error || session.state != SessionState::Starting
            }
            _ => false,
        };
        if heard && !self.compacting.contains(id) {
            self.note_arrived(id);
        }
        // The last words of an agent I stopped: its task waits, and its conversation is kept.
        let asks = matches!(
            ev,
            AgentEvent::TurnEnded { .. }
                | AgentEvent::Question { .. }
                | AgentEvent::PermissionRequest { .. }
        );
        if asks && session.state == SessionState::Interrupted && self.finishing.contains(id) {
            return;
        }
        if self.is_stopping(id) {
            match &ev {
                AgentEvent::TurnEnded {
                    is_error,
                    last_text,
                } => {
                    let (is_error, last_text) = (*is_error, last_text.clone());
                    let ended = TranscriptEvent::TurnEnded {
                        is_error,
                        last_text,
                    };
                    self.transcript(id, ended, now);
                    return self.stopped(id, now);
                }
                AgentEvent::Question {
                    request_id, text, ..
                } => {
                    let (request_id, text) = (request_id.clone(), text.clone());
                    self.transcript(id, TranscriptEvent::AssistantText { text }, now);
                    let text = NOT_NOW.to_owned();
                    let answer = AgentControl::Answer { request_id, text };
                    self.out.effects.push(Effect::Control(id.clone(), answer));
                    return;
                }
                _ => {}
            }
        }
        if matches!(ev, AgentEvent::TurnEnded { .. }) && self.handoffs.remove(id) {
            self.end_handoff(id, task.as_ref(), now);
            return;
        }
        let turn_ended = matches!(
            ev,
            AgentEvent::TurnEnded {
                is_error: false,
                ..
            }
        );
        self.agent_event(id, task, current, ev, now);
        if turn_ended && current {
            self.manage_context(id, context, now);
        }
    }

    /// Compacts, or asks for a handoff, while the session waits for me between turns.
    fn manage_context(&mut self, id: &SessionId, action: ContextAction, now: Timestamp) {
        if self.compacting.remove(id) || !self.live.contains(id) {
            return;
        }
        let Some(task) = self
            .session(id)
            .filter(|s| s.state == SessionState::WaitingHuman)
            .and_then(|s| s.task_id.clone())
            .and_then(|t| self.task(&t).ok().cloned())
            .filter(|t| t.status == TaskStatus::Blocked)
        else {
            return;
        };
        let text = match action {
            ContextAction::None => return,
            ContextAction::Compact => {
                self.compacting.insert(id.clone());
                COMPACT_COMMAND.to_owned()
            }
            ContextAction::FreshWithHandoff => {
                self.handoffs.insert(id.clone());
                handoff_request(&task.id)
            }
        };
        self.transcript(id, TranscriptEvent::UserMessage { text: text.clone() }, now);
        self.out.effects.push(Effect::Control(
            id.clone(),
            pabrica_agents::AgentControl::UserMessage(text),
        ));
    }

    /// The handoff is written: end the session so the next start is fresh with it.
    fn end_handoff(&mut self, id: &SessionId, task: Option<&Task>, now: Timestamp) {
        if self.live.contains(id) {
            self.out.effects.push(Effect::Control(
                id.clone(),
                pabrica_agents::AgentControl::Stop,
            ));
        }
        self.end_session(id, now);
        let Some(t) = task.filter(|t| t.session.as_ref() == Some(id)) else {
            return;
        };
        // An answer that came in during the handoff, or work in progress, starts fresh now.
        let requeue = t.status == TaskStatus::InProgress
            || (t.status == TaskStatus::Blocked && self.pending_prompt.contains_key(&t.id));
        if requeue {
            self.pending_prompt.entry(t.id.clone()).or_insert_with(|| {
                "A fresh session continues this task. Read the Handoff artifact first.".into()
            });
            let _ = self.move_task(&t.id, TaskStatus::Waiting, TransitionCause::Requeue, now);
        }
    }

    fn agent_event(
        &mut self,
        id: &SessionId,
        task: Option<Task>,
        current: bool,
        ev: AgentEvent,
        now: Timestamp,
    ) {
        match ev {
            AgentEvent::Started { claude_session_id } => {
                self.transcript(
                    id,
                    TranscriptEvent::Started {
                        claude_session_id: claude_session_id.clone(),
                    },
                    now,
                );
                if let Some(s) = self.session_mut(id) {
                    s.claude_session_id = Some(claude_session_id);
                    if s.state == SessionState::Starting {
                        s.state = SessionState::Running;
                    }
                    s.updated_at = now;
                }
                self.save_session(id);
            }
            AgentEvent::AssistantText(text) => {
                self.touch(id, Some(crate::state::first_line(&text)), now);
                self.transcript(id, TranscriptEvent::AssistantText { text }, now);
            }
            AgentEvent::ToolUse { name, summary } => {
                // The summary already starts with the tool name.
                self.touch(id, Some(summary.clone()), now);
                self.transcript(id, TranscriptEvent::ToolUse { name, summary }, now);
            }
            AgentEvent::Usage {
                context_tokens,
                context_limit,
                cost_usd,
            } => {
                if let Some(s) = self.session_mut(id) {
                    s.context_tokens = context_tokens;
                    s.context_limit = context_limit;
                    s.cost_usd = cost_usd;
                }
                self.touch(id, None, now);
                self.transcript(
                    id,
                    TranscriptEvent::Usage {
                        context_tokens,
                        context_limit,
                        cost_usd,
                    },
                    now,
                );
            }
            AgentEvent::PermissionRequest {
                request_id,
                tool,
                input,
            } => {
                self.transcript(
                    id,
                    TranscriptEvent::PermissionRequest {
                        request_id: request_id.clone(),
                        tool: tool.clone(),
                        input: input.clone(),
                    },
                    now,
                );
                let untrusted = task
                    .as_ref()
                    .and_then(|t| self.row(&t.row_id).ok())
                    .is_some_and(|r| self.untrusted(r));
                let cwd = self.session(id).map(|s| s.cwd.clone());
                let reports = task.as_ref().is_some_and(|t| {
                    task_agent_may_run(&tool, &input, t)
                        || (!untrusted
                            && cwd
                                .as_deref()
                                .is_some_and(|c| trusted_read(&tool, &input, c)))
                });
                // Triage only reads: anything else is refused, never asked.
                let triage = task
                    .as_ref()
                    .is_some_and(|t| t.kind == TaskKind::TriageComment);
                // A YOLO row allows what stays inside its worktree and off the hard-limit list (U9).
                let yolo = !untrusted
                    && !triage
                    && !reports
                    && task
                        .as_ref()
                        .is_some_and(|t| self.yolo_allows(t, id, &tool, &input));
                let limited = untrusted || triage;
                let stopping = self.is_stopping(id);
                if (limited || reports || yolo || stopping) && self.live.contains(id) {
                    let allow = reports
                        || yolo
                        || (limited && self.untrusted_may_run(&tool, &input, task.as_ref()));
                    if let Some(t) = task.as_ref().filter(|_| yolo) {
                        self.record_auto_allow(t, &tool, &input_summary(&input), now);
                    }
                    let note = (!allow).then(|| match limited {
                        true => UNTRUSTED_NOTE.to_owned(),
                        false => NOT_NOW.to_owned(),
                    });
                    self.transcript(
                        id,
                        TranscriptEvent::PermissionReply {
                            request_id: request_id.clone(),
                            allow,
                            note: note.clone(),
                        },
                        now,
                    );
                    self.out.effects.push(Effect::Control(
                        id.clone(),
                        AgentControl::PermissionReply {
                            request_id,
                            allow,
                            note,
                        },
                    ));
                    return;
                }
                self.pending_permissions
                    .insert(id.clone(), request_id.clone());
                self.set_session_state(id, SessionState::WaitingHuman, now);
                if let Some(t) = task.filter(|t| current && t.status == TaskStatus::InProgress) {
                    let detail = input_summary(&input);
                    let reason = BlockReason::PermissionRequest {
                        tool: tool.clone(),
                        detail: detail.clone(),
                    };
                    if self
                        .move_task(
                            &t.id,
                            TaskStatus::Blocked,
                            TransitionCause::Block { reason },
                            now,
                        )
                        .is_ok()
                    {
                        let whole = is_whole(&tool, &input);
                        self.notify_permission(&t, id, &request_id, &tool, (&detail, whole), now);
                    }
                }
            }
            AgentEvent::Question {
                request_id, text, ..
            } => {
                self.transcript(
                    id,
                    TranscriptEvent::AssistantText { text: text.clone() },
                    now,
                );
                self.pending_questions.insert(id.clone(), request_id);
                if let Some(t) = task.filter(|t| current && t.status == TaskStatus::InProgress) {
                    let _ = self.ask(&t, text, now);
                }
            }
            AgentEvent::TurnEnded {
                is_error,
                last_text,
            } => {
                self.transcript(
                    id,
                    TranscriptEvent::TurnEnded {
                        is_error,
                        last_text: last_text.clone(),
                    },
                    now,
                );
                match task.filter(|_| current) {
                    Some(t) if t.status == TaskStatus::InProgress => {
                        if is_error {
                            self.session_failed(id, last_text, now);
                        } else {
                            // D9: a turn that ends without a report is a question for me.
                            // The turn is over, so a YOLO answer may go out at once.
                            self.set_session_state(id, SessionState::WaitingHuman, now);
                            let _ = self.ask(&t, last_text, now);
                        }
                    }
                    Some(t) if t.status == TaskStatus::Blocked => {
                        self.set_session_state(id, SessionState::WaitingHuman, now);
                        self.yolo_turn_ended(&t.id, now);
                    }
                    _ => {
                        if self.live.contains(id) {
                            self.out.effects.push(Effect::Control(
                                id.clone(),
                                pabrica_agents::AgentControl::Stop,
                            ));
                        }
                        self.end_session(id, now);
                    }
                }
            }
            AgentEvent::Exited { code } => {
                self.transcript(id, TranscriptEvent::Exited { code }, now);
                self.session_gone(id, code, now);
            }
        }
    }

    /// The process is gone, cleanly or not.
    pub fn session_gone(&mut self, id: &SessionId, code: Option<i32>, now: Timestamp) {
        if !self.live.contains(id) {
            return;
        }
        let error = match code {
            Some(c) => format!("claude exited with code {c}"),
            None => "claude exited".into(),
        };
        self.session_failed(id, error, now);
    }

    fn ask(&mut self, t: &Task, text: String, now: Timestamp) -> Result<(), EngineError> {
        let text = if text.trim().is_empty() {
            "The agent stopped without reporting.".to_owned()
        } else {
            text
        };
        self.handle(
            Command::TaskBlock {
                id: t.id.clone(),
                question: text,
                questions: Vec::new(),
            },
            now,
        )
        .map(|_| ())
    }

    fn touch(&mut self, id: &SessionId, action: Option<String>, now: Timestamp) {
        if let Some(s) = self.session_mut(id) {
            if action.is_some() {
                s.last_action = action;
            }
            s.updated_at = now;
        }
        self.save_session(id);
    }
}

impl State {
    /// A bot thread's task is done: reply with the summary and resolve, after the push if one runs.
    pub(crate) fn resolve_thread_later(
        &mut self,
        task: &Task,
        summary: &str,
        pushes: bool,
        now: Timestamp,
    ) {
        if self.reply_waits(task) {
            return;
        }
        let Some(action) = self.thread_reply(task, summary) else {
            return;
        };
        if pushes {
            let row = task.row_id.clone();
            let reply = (task.id.clone(), action, now);
            self.set_reply(&task.id, Some(ReplyPost::Pushing));
            self.thread_replies.entry(row).or_default().push(reply);
        } else {
            self.post_reply(&task.id, action);
        }
    }

    fn set_reply(&mut self, id: &TaskId, reply: Option<ReplyPost>) {
        if let Ok(i) = self.task_index(id) {
            self.tasks[i].reply = reply;
            self.save_task(i);
        }
    }

    pub(crate) fn post_reply(&mut self, id: &TaskId, action: ProviderAction) {
        self.set_reply(id, Some(ReplyPost::Posting));
        let task = id.clone();
        self.out.effects.push(Effect::PostReply { task, action });
    }

    /// The host answered, or never did. Only a confirmed reply closes its task; a refused one
    /// waits for me with its text.
    pub(crate) fn on_reply_posted(&mut self, id: &TaskId, reply: ReplyPost, now: Timestamp) {
        let Ok(task) = self.task(id).cloned() else {
            return;
        };
        self.set_reply(id, Some(reply.clone()));
        let waits = task.block == Some(BlockReason::ReplyDraft);
        let ReplyPost::Failed { why, maybe_posted } = reply else {
            if waits {
                let done = TransitionCause::Close {
                    resolution: Resolution::Done,
                };
                let me = Some("me".to_owned());
                let _ = self.move_task_as(id, TaskStatus::Closed, done, me, now);
            }
            return;
        };
        // It came to me, so the next one waits for me too.
        if let Ok(i) = self.task_index(id) {
            self.tasks[i].from_bot = false;
            self.save_task(i);
        }
        let row = self.row(&task.row_id).ok().cloned();
        // An agent's reply to a bot closed its task when it was sent.
        if !task.is_open() && row.as_ref().is_some_and(Row::is_open) {
            let reason = BlockReason::ReplyDraft;
            let block = TransitionCause::Block { reason };
            let _ = self.move_task(id, TaskStatus::Waiting, TransitionCause::Reopen, now);
            let _ = self.move_task(id, TaskStatus::Blocked, block, now);
            if let Ok(i) = self.task_index(id) {
                self.tasks[i].assignee = Some(AgentId::me());
                self.save_task(i);
            }
        }
        let what = match maybe_posted {
            true => "Reply may have been posted",
            false => "Reply not posted",
        };
        let look = match (maybe_posted, &task.url) {
            (true, Some(url)) => format!("\nLook at the thread before you post it again: {url}"),
            _ => String::new(),
        };
        let target = EntityRef::Task(id.clone());
        self.notify(
            NotificationKind::AgentFailed,
            format!("{what}: {}", row.map(|r| r.title).unwrap_or_default()),
            format!("{why}{look}"),
            Some(target.clone()),
            vec![open_action(target)],
            format!("reply:{id}:{}", now.timestamp_micros()),
            now,
        );
    }

    /// Replies that were on their way when pabrica stopped.
    pub(crate) fn recover_replies(&mut self, now: Timestamp) {
        let left: Vec<_> = (self.tasks.iter())
            .filter(|t| t.reply_on_its_way())
            .map(|t| (t.id.clone(), t.reply == Some(ReplyPost::Posting)))
            .collect();
        for (id, sent) in left {
            let why = match sent {
                true => "pabrica stopped before the answer came",
                false => "pabrica stopped before the branch was pushed, so it was not sent",
            };
            let reply = ReplyPost::Failed {
                why: why.into(),
                maybe_posted: sent,
            };
            self.on_reply_posted(&id, reply, now);
        }
    }

    /// The push ended. After a failed one the replies come to me: the code they are about is not
    /// on origin.
    pub(crate) fn send_thread_replies(
        &mut self,
        row: &RowId,
        failed: Option<&String>,
        now: Timestamp,
    ) {
        for (task, action, _) in self.thread_replies.remove(row).unwrap_or_default() {
            match failed {
                None => self.post_reply(&task, action),
                Some(e) => self.reply_not_sent(&task, format!("the push failed: {e}"), now),
            }
        }
    }

    fn reply_not_sent(&mut self, task: &TaskId, why: String, now: Timestamp) {
        let maybe_posted = false;
        self.on_reply_posted(task, ReplyPost::Failed { why, maybe_posted }, now);
    }

    /// A push that never ends must not keep its replies, and their tasks, waiting for good.
    pub(crate) fn stop_waiting_for_push(&mut self, now: Timestamp) {
        let late = |at: &Timestamp| *at + chrono::Duration::minutes(15) <= now;
        let mut left = Vec::new();
        self.thread_replies.retain(|_, all| {
            left.extend(all.extract_if(.., |(_, _, at)| late(at)));
            !all.is_empty()
        });
        for (task, ..) in left {
            let why = "the push did not end in 15 minutes, so it was not sent";
            self.reply_not_sent(&task, why.into(), now);
        }
    }

    /// A fix for a person's comment: its reply waits for me as a draft (2026-12-21).
    /// Only a bot account's thread is answered without me; the triage verdict does not count.
    pub(crate) fn reply_waits(&self, task: &Task) -> bool {
        matches!(
            task.kind,
            TaskKind::AddressComment | TaskKind::TriageComment
        ) && !task.from_bot
            && self.thread_reply(task, "").is_some()
    }

    pub(crate) fn thread_reply(&self, task: &Task, summary: &str) -> Option<ProviderAction> {
        // A triage only gets here with an AI-written comment it disagrees with: reply and resolve.
        if !matches!(
            task.kind,
            TaskKind::AddressComment | TaskKind::TriageComment
        ) {
            return None;
        }
        let TaskOrigin::Event { key } = &task.origin else {
            return None;
        };
        let (_, thread_id) = key.rsplit_once(":thread:")?;
        let pr = self.row(&task.row_id).ok()?.pr.clone()?;
        let model = task
            .session
            .as_ref()
            .and_then(|s| self.session(s))
            .map_or_else(|| "Claude".to_owned(), |s| s.model.clone());
        let text = match summary.trim() {
            "" => "Fixed.",
            s => s,
        };
        Some(ProviderAction::ResolveThread {
            pr,
            thread_id: thread_id.to_owned(),
            body: format!("{text}\n\n*🤖 Answered by a pabrica agent ({model})*"),
        })
    }

    /// A comment task the agent could not resolve, or a triage verdict: mine to decide.
    pub(crate) fn comment_to_me(&mut self, task: &Task, text: &str, now: Timestamp) {
        let Ok(i) = self.task_index(&task.id) else {
            return;
        };
        self.tasks[i].assignee = Some(AgentId::me());
        self.save_task(i);
        let title = match task.kind {
            TaskKind::TriageComment => Some("Comment verdict"),
            TaskKind::CheckReply => Some("Reply verdict"),
            _ => None,
        };
        if let Some(title) = title {
            let verdict = NewArtifact {
                row_id: None,
                task_id: None,
                kind: ArtifactKind::ReviewReport,
                title: title.into(),
                content_md: text.to_owned(),
                path: None,
            };
            self.put_artifact(task.row_id.clone(), Some(task.id.clone()), verdict, now);
        }
        self.board_changed(EntityRef::Row(task.row_id.clone()));
    }
}

const UNTRUSTED_NOTE: &str = "This is a review of someone else's code. You may only read files, run read-only `pabrica api` calls and report on your own task.";

impl State {
    /// In someone else's code, only a plain or heredoc `pabrica api` read about its own row may run.
    fn untrusted_may_run(
        &self,
        tool: &str,
        input: &serde_json::Value,
        task: Option<&Task>,
    ) -> bool {
        // Only the one-skill plugin is loaded here, so its skills are the task's own.
        let plugin = format!("{}:", pabrica_agents::SKILL_PLUGIN);
        if tool == "Skill" {
            return input
                .get("skill")
                .and_then(|s| s.as_str())
                .is_some_and(|s| s.trim_start_matches('/').starts_with(&plugin));
        }
        let command = input.get("command").and_then(|c| c.as_str()).unwrap_or("");
        let Some(task) = task else { return false };
        let Ok(row) = self.row(&task.row_id) else {
            return false;
        };
        tool == "Bash"
            && crate::chat::api_call(command)
                .or_else(|| crate::chat::heredoc_api_call(command))
                .and_then(|(m, p)| Command::from_method(&m, p).ok())
                .and_then(|c| self.resolve_short_refs(c).ok())
                .is_some_and(|c| !c.writes() && untrusted_read_ok(&c, task, row))
    }
}

/// A read an untrusted review session may make: its own row, task, PR or work item (S9).
pub(crate) fn untrusted_read_ok(command: &Command, task: &Task, row: &Row) -> bool {
    command.access() == Access::UntrustedRead
        && match command {
            Command::RowGet { id }
            | Command::ArtifactList { row: id }
            | Command::DecisionList { row: id } => *id == row.id,
            Command::TaskGet { id } => *id == task.id,
            Command::PrGet { pr, .. } | Command::PrDiff { pr } => row.pr.as_ref() == Some(pr),
            Command::WorkItemGet { wi, .. } => row.work_item.as_ref() == Some(wi),
            _ => true,
        }
}

/// A task agent reporting on its own task or reading, including the heredoc form the CLI always asks about.
fn task_agent_may_run(tool: &str, input: &serde_json::Value, task: &Task) -> bool {
    let command = input.get("command").and_then(|c| c.as_str()).unwrap_or("");
    tool == "Bash"
        && crate::chat::api_call(command)
            .or_else(|| crate::chat::heredoc_api_call(command))
            .is_some_and(|(m, p)| {
                pabrica_agents::TASK_AGENT_METHODS.contains(&m.as_str())
                    && (Command::info(&m).is_some_and(|i| !i.writes) || own_target(&p, task))
            })
}

/// Every task or row the params name is the session's own.
pub(crate) fn own_target(params: &serde_json::Value, task: &Task) -> bool {
    let is = |key: &str, want: &str| {
        params
            .get(key)
            .filter(|v| !v.is_null())
            .is_none_or(|v| v.as_str() == Some(want))
    };
    is("id", &task.id.0) && is("task_id", &task.id.0) && is("row_id", &task.row_id.0)
}

/// A Bash chain that only reads, in the agent's own code and folder.
fn trusted_read(tool: &str, input: &serde_json::Value, cwd: &std::path::Path) -> bool {
    let command = input.get("command").and_then(|c| c.as_str()).unwrap_or("");
    tool == "Bash"
        && crate::shell::is_read_only_in(command, cwd)
        && !crate::shell::starts_repo_programs(command, cwd)
}

fn input_summary(input: &serde_json::Value) -> String {
    let s = input
        .get("command")
        .or_else(|| input.get("file_path"))
        .or_else(|| input.get("url"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| input.to_string());
    s.trim().to_owned()
}

/// Whether [`input_summary`] leaves out nothing but what the agent says about it.
fn is_whole(tool: &str, input: &serde_json::Value) -> bool {
    // Of any other tool it is part of what the tool does.
    let says = |k: &str| matches!(tool, "Bash" | "PowerShell") && k == "description";
    let more = |o: &serde_json::Map<String, _>| o.keys().filter(|k| !says(k)).count() > 1;
    !input.as_object().is_some_and(more)
}

/// The first `AB#<digits>` in a text.
pub fn ab_id(text: &str) -> Option<u64> {
    text.match_indices("AB#").find_map(|(i, m)| {
        let digits: String = text[i + m.len()..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().ok()
    })
}

/// Turns a pasted GitHub, GitLab or ADO URL into a PR or work item reference.
pub fn parse_url(url: &str, prefs: &IntegrationPrefs) -> Option<EntityRef> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/')?;
    let parts: Vec<&str> = path
        .split(['?', '#'])
        .next()?
        .split('/')
        .filter(|p| !p.is_empty())
        .collect();
    if let Some(i) = parts.iter().position(|p| *p == "_workitems") {
        let id = parts.last()?.parse().ok()?;
        let project = parts.get(i.checked_sub(1)?)?.to_string();
        let provider = prefs
            .ado
            .iter()
            .find(|(_, base, _)| url.starts_with(base.trim_end_matches('/')))
            .map_or_else(|| ProviderId::from(format!("ado:{host}")), |a| a.0.clone());
        return Some(EntityRef::WorkItem(WorkItemRef {
            provider,
            project,
            id,
        }));
    }
    if let Some(i) = parts.iter().position(|p| *p == "merge_requests") {
        let number = parts.get(i + 1)?.parse().ok()?;
        let repo = parts[..i]
            .iter()
            .filter(|p| **p != "-")
            .copied()
            .collect::<Vec<_>>()
            .join("/");
        return Some(EntityRef::Pr(PrRef {
            provider: format!("gitlab:{host}").into(),
            repo,
            number,
        }));
    }
    if parts.len() >= 4 && parts[2] == "pull" {
        return Some(EntityRef::Pr(PrRef {
            provider: format!("github:{host}").into(),
            repo: format!("{}/{}", parts[0], parts[1]),
            number: parts[3].parse().ok()?,
        }));
    }
    None
}

/// The issue web page a task follows, read from its `@claude` origin key.
pub(crate) fn issue_url_of(task: &Task) -> Option<&str> {
    let TaskOrigin::Event { key } = &task.origin else {
        return None;
    };
    let (target, _) = key.split_once(":claude_mention:")?;
    target.starts_with("http").then_some(target)
}

/// The open row that follows the issue at `url`.
fn issue_row(rows: &[Row], tasks: &[Task], url: &str) -> Option<RowId> {
    rows.iter()
        .filter(|r| r.is_open())
        .find(|r| {
            tasks
                .iter()
                .any(|t| t.row_id == r.id && issue_url_of(t) == Some(url))
        })
        .map(|r| r.id.clone())
}

/// `https://github.com/o/r/issues/5` as `Issue o/r#5`.
fn issue_title(url: &str) -> String {
    let path = url.split_once("://").map_or(url, |(_, p)| p);
    let parts: Vec<&str> = path.split('/').skip(1).collect();
    // GitLab: `host/group/sub/project/-/issues/5`.
    if let Some(i) = parts.iter().position(|p| *p == "-")
        && let ["issues", n, ..] = &parts[i + 1..]
    {
        return format!("Issue {}#{n}", parts[..i].join("/"));
    }
    match parts.as_slice() {
        [owner, repo, "issues", n, ..] => format!("Issue {owner}/{repo}#{n}"),
        _ => format!("Issue {url}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitlab_issue_mentions_are_tracked_and_titled() {
        const URL: &str = "https://gitlab.example.com/grp/sub/web/-/issues/5";
        assert_eq!(issue_title(URL), "Issue grp/sub/web#5");
        assert_eq!(
            issue_title("https://github.com/o/r/issues/7"),
            "Issue o/r#7"
        );
        let target = EntityRef::Url(URL.into());
        let task = Task {
            id: TaskId::from("task_1"),
            row_id: RowId::from("row_1"),
            kind: TaskKind::ClaudeMention,
            title: "@claude".into(),
            body_md: String::new(),
            status: TaskStatus::InProgress,
            block: None,
            resolution: None,
            assignee: None,
            depends_on: vec![],
            origin: TaskOrigin::Event {
                key: pabrica_core::claude_mention_key(&target, "n1"),
            },
            session: None,
            order: 0,
            url: None,
            created_at: chrono::Utc::now(),
            answer: None,
            verdict: None,
            seq: 0,
            from_bot: false,
            reply: None,
            waits: None,
        };
        assert_eq!(issue_url_of(&task), Some(URL));
    }

    #[test]
    fn parses_pasted_urls() {
        let p = IntegrationPrefs {
            ado: vec![(
                "ado:work".into(),
                "https://dev.azure.com/acme".into(),
                "Proj".into(),
            )],
            ..Default::default()
        };
        assert_eq!(
            parse_url("https://github.com/o/r/pull/482/files", &p),
            Some(EntityRef::Pr(PrRef {
                provider: "github:github.com".into(),
                repo: "o/r".into(),
                number: 482
            }))
        );
        assert_eq!(
            parse_url("https://gitlab.x.com/g/sub/proj/-/merge_requests/9", &p),
            Some(EntityRef::Pr(PrRef {
                provider: "gitlab:gitlab.x.com".into(),
                repo: "g/sub/proj".into(),
                number: 9
            }))
        );
        assert_eq!(
            parse_url("https://dev.azure.com/acme/Proj/_workitems/edit/1234", &p),
            Some(EntityRef::WorkItem(WorkItemRef {
                provider: "ado:work".into(),
                project: "Proj".into(),
                id: 1234
            }))
        );
        assert_eq!(parse_url("not a url", &p), None);
    }

    #[test]
    fn finds_ab_ids() {
        assert_eq!(ab_id("Fixes AB#1234 and AB#9"), Some(1234));
        assert_eq!(ab_id("AB# none"), None);
        assert_eq!(ab_id("nothing"), None);
    }

    #[test]
    fn commands_that_drop_or_swap_the_session_identity_always_ask() {
        let task = Task {
            id: TaskId::from("task_1"),
            row_id: RowId::from("row_1"),
            kind: TaskKind::Develop,
            title: "t".into(),
            body_md: String::new(),
            status: TaskStatus::InProgress,
            block: None,
            resolution: None,
            assignee: None,
            depends_on: vec![],
            origin: TaskOrigin::Pipeline,
            session: None,
            order: 0,
            url: None,
            created_at: chrono::Utc::now(),
            answer: None,
            verdict: None,
            seq: 0,
            from_bot: false,
            reply: None,
            waits: None,
        };
        let (rs, rt) = review_state();
        let call = r#"pabrica api task.complete '{"id":"task_2","summary":"x"}'"#;
        for c in [
            format!("PABRICA_SESSION_ID= {call}"),
            format!("PABRICA_SESSION_TOKEN= {call}"),
            format!("PABRICA_SESSION_ID=ses_other {call}"),
            format!("env -u PABRICA_SESSION_ID {call}"),
            format!("env -i {call}"),
            format!("unset PABRICA_SESSION_ID; {call}"),
            format!("unset PABRICA_SESSION_TOKEN && {call}"),
            format!("export PABRICA_SESSION_ID=ses_other; {call}"),
            format!("cd . && {call}"),
            format!("ls | {call}"),
            "PABRICA_SESSION_ID= pabrica api task.complete - <<'EOF'\n{\"id\":\"task_2\"}\nEOF".into(),
            "unset PABRICA_SESSION_ID\npabrica api task.complete - <<'EOF'\n{\"id\":\"task_2\"}\nEOF"
                .into(),
            "env -u PABRICA_SESSION_ID pabrica api task.complete - <<'EOF'\n{}\nEOF".into(),
            r#"echo '{"id":1,"method":"task.complete"}' > \\.\pipe\pabrica-me"#.into(),
            r#"powershell -c "[IO.Pipes.NamedPipeClientStream]::new('pabrica-me')""#.into(),
            "sh -c 'pabrica api task.complete'".into(),
        ] {
            let input = serde_json::json!({ "command": c });
            assert!(
                !trusted_read("Bash", &input, std::path::Path::new("C:/w")),
                "read: {c}"
            );
            assert!(!task_agent_may_run("Bash", &input, &task), "task: {c}");
            assert!(!rs.untrusted_may_run("Bash", &input, Some(&rt)), "untrusted: {c}");
        }
    }

    #[test]
    fn a_review_may_run_only_the_skills_of_its_own_plugin() {
        let (s, t) = review_state();
        let skill = |name: &str| serde_json::json!({ "skill": name });
        assert!(s.untrusted_may_run("Skill", &skill("pabrica:pr-summarise"), Some(&t)));
        for other in ["pr-summarise", "evil:pabrica:x", ""] {
            assert!(
                !s.untrusted_may_run("Skill", &skill(other), Some(&t)),
                "{other}"
            );
        }
    }

    /// A PR review row on `example/doors#57` with its task `task_14`.
    fn review_state() -> (State, Task) {
        let mut s = State::new(
            Default::default(),
            &pabrica_config::Config::default(),
            chrono::Utc::now(),
        );
        let row: Row = serde_json::from_value(serde_json::json!({
            "id": "row_review", "kind": "pr_review", "title": "r", "state": "open", "rank": 0,
            "created_at": "2026-12-17T00:00:00Z",
            "pr": {"provider": "github:github.com", "repo": "example/doors", "number": 57},
        }))
        .unwrap();
        let task: Task = serde_json::from_value(serde_json::json!({
            "id": "task_14", "row_id": "row_review", "kind": "review", "title": "t",
            "status": "in_progress", "origin": {"type": "pipeline"}, "order": 0, "created_at": "2026-12-17T00:00:00Z",
        }))
        .unwrap();
        s.rows.push(row);
        s.tasks.push(task.clone());
        (s, task)
    }

    #[test]
    fn an_untrusted_review_may_read_with_pretty_or_a_heredoc() {
        let (s, task) = review_state();
        let may = |c: &str| {
            s.untrusted_may_run("Bash", &serde_json::json!({ "command": c }), Some(&task))
        };
        // The exact commands a live opus reviewer was refused (demo, 2026-12-17).
        for c in [
            r#"pabrica api task.get '{"id":"task_14"}' --pretty"#,
            r#"pabrica api pr.get '{"pr":{"number":57,"provider":"github:github.com","repo":"example/doors"}}' --pretty"#,
            "pabrica api pr.get - <<'EOF'\n{\"pr\":{\"number\":57,\"provider\":\"github:github.com\",\"repo\":\"example/doors\"}}\nEOF",
            "pabrica api pr.get - --pretty <<'EOF'\n{\"pr\":{\"number\":57,\"provider\":\"github:github.com\",\"repo\":\"example/doors\"}}\nEOF",
            "pabrica api row.get - <<'EOF'\n{\"id\":\"row_review\"}\nEOF",
        ] {
            assert!(may(c), "{c}");
        }
        for c in [
            r#"pabrica api row.update '{"id":"row_review","title":"x"}' --pretty"#,
            "pabrica api row.update - <<'EOF'\n{\"id\":\"row_review\"}\nEOF",
            "pabrica api pr.merge - <<'EOF'\n{}\nEOF",
            "pabrica api pr.get '{}' --pretty; rm -rf /",
            "pabrica api pr.get '{}' --pretty --pretty",
            "gh pr diff 57",
        ] {
            assert!(!may(c), "{c}");
        }
    }

    #[test]
    fn an_untrusted_review_may_not_read_beyond_its_own_row() {
        let (s, task) = review_state();
        let may = |c: &str| {
            s.untrusted_may_run("Bash", &serde_json::json!({ "command": c }), Some(&task))
        };
        for c in [
            "pabrica api config.get",
            "pabrica api chat.list",
            r#"pabrica api session.transcript '{"id":"ses_other"}'"#,
            "pabrica api devops.pods",
            r#"pabrica api search.remote '{"q":"x"}'"#,
            r#"pabrica api actions.record '{"kind":"command","name":"x"}'"#,
            r#"pabrica api row.get '{"id":"row_other"}'"#,
            r#"pabrica api task.get '{"id":"task_other"}'"#,
            r#"pabrica api pr.diff '{"pr":{"number":58,"provider":"github:github.com","repo":"example/doors"}}'"#,
        ] {
            assert!(!may(c), "{c}");
        }
    }
}

#[cfg(test)]
mod behind_tests {
    use chrono::{TimeZone, Utc};
    use pabrica_config::Config;

    use super::*;

    #[test]
    fn a_branch_behind_shows_on_the_card_and_notifies_with_update_branch() {
        let now = Utc.with_ymd_and_hms(2026, 12, 22, 8, 0, 0).unwrap();
        let mut s = State::new(Default::default(), &Config::default(), now);
        let row = s.create_row(NewRow::new(RowKind::Feature, "Export"), now);
        let pr = PrRef {
            provider: "github:github.com".into(),
            repo: "o/r".into(),
            number: 42,
        };
        let i = s.row_index(&row).unwrap();
        s.rows[i].pr = Some(pr.clone());
        s.prs.push(PrSnapshot {
            host: Default::default(),
            pr: pr.clone(),
            title: "Export".into(),
            state: PrState::Open,
            draft: false,
            mergeable: Mergeable::Mergeable,
            review: ReviewDecision::Approved,
            checks: CheckRollup::Success,
            head_sha: "abc".into(),
            head_branch: "export".into(),
            base_branch: "main".into(),
            open_threads: 0,
            updated_at: now,
            url: String::new(),
            my_review: None,
            in_merge_queue: false,
            approvers: vec![],
        });
        let kind = EventKind::BranchBehind {
            head_sha: "abc".into(),
        };
        s.on_integration(
            IntegrationEvent::new(EntityRef::Pr(pr.clone()), kind, now),
            now,
        );
        assert_eq!(s.pr_snapshot(&pr).unwrap().mergeable, Mergeable::Behind);
        let n = s.notifications.last().unwrap().clone();
        assert_eq!(n.title, "Behind main: Export #42");
        assert!(
            n.actions
                .iter()
                .any(|a| a.command == Command::RowUpdateBranch { id: row.clone() })
        );
        assert!(
            !s.tasks.iter().any(|t| t.kind == TaskKind::UpdateBranch),
            "I start the update myself"
        );
        s.resolve_behind(&pr, now);
        let changes = IntegrationEvent::new(
            EntityRef::Pr(pr.clone()),
            EventKind::PrChangesRequested { approvers: vec![] },
            now,
        );
        s.on_integration(changes, now);
        let review = |s: &State| s.pr_snapshot(&pr).unwrap().review;
        assert_eq!(review(&s), ReviewDecision::ChangesRequested);
        s.on_integration(
            IntegrationEvent::new(
                EntityRef::Pr(pr.clone()),
                EventKind::PrApproved { approvers: vec![] },
                now,
            ),
            now,
        );
        assert_eq!(
            review(&s),
            ReviewDecision::Approved,
            "the Approved line follows the event"
        );
        assert!(
            s.notifications.last().unwrap().resolved_at.is_some(),
            "caught up"
        );
    }
}

#[cfg(test)]
mod whole_tests {
    use super::is_whole;
    use serde_json::json;

    #[test]
    fn a_description_is_only_talk_for_a_shell_command() {
        let input = json!({ "command": "ls", "description": "List files" });
        assert!(is_whole("Bash", &input));
        assert!(!is_whole("mcp__tracker__create", &input));
        assert!(!is_whole("Bash", &json!({ "command": "ls", "timeout": 5 })));
    }
}
