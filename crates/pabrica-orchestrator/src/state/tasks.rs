use super::*;

impl State {
    // ---- tasks ----

    /// Applies a status change through the core rules, then settles what it unlocked.
    pub fn move_task(
        &mut self,
        id: &TaskId,
        to: TaskStatus,
        why: TransitionCause,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        self.move_task_as(id, to, why, None, now)
    }

    pub(crate) fn move_task_as(
        &mut self,
        id: &TaskId,
        to: TaskStatus,
        why: TransitionCause,
        by: Option<String>,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        let i = self.task_index(id)?;
        let from = self.tasks[i].status;
        let by = by.unwrap_or_else(|| self.changed_by(&self.tasks[i], &why));
        let was = self.tasks[i].block.clone();
        self.tasks[i] = transition(&self.tasks[i], to, why)?;
        self.save_task(i);
        if from != to {
            self.record_status(i, from, by, now);
        }
        // Leaving a status that waited on me clears its toasts, unless it comes straight back.
        let back = needs_me(&self.tasks[i], &self.tasks);
        let again = back.is_some() && back == was && !self.task_snoozes.contains_key(id);
        if matches!(from, TaskStatus::Blocked | TaskStatus::Answered) && to != from && !again {
            self.resolve_notifications(&EntityRef::Task(id.clone()), now);
        }
        if to == TaskStatus::Closed {
            self.retries.remove(id);
            self.pending_prompt.remove(id);
            if let Some(s) = self.tasks[i].session.clone() {
                self.finish_session(&s, now);
            }
            let row = self.tasks[i].row_id.clone();
            self.settle_all(now);
            self.check_close(&row, now);
        } else {
            self.settle_all(now);
        }
        Ok(())
    }

    /// Keeps a status change of task `i` (now in its new status) for the row history.
    pub(crate) fn record_status(&mut self, i: usize, from: TaskStatus, by: String, at: Timestamp) {
        let change = TaskStatusChange {
            task_id: self.tasks[i].id.clone(),
            row_id: self.tasks[i].row_id.clone(),
            from,
            to: self.tasks[i].status,
            at,
            by,
            why: self.because.take(),
        };
        self.out.changes.push(Change::TaskStatus(change.clone()));
        self.task_status.push(change);
    }

    /// Who a status change comes from: the agent on the task, me, pabrica itself, or Claude's answer.
    pub(super) fn changed_by(&self, task: &Task, why: &TransitionCause) -> String {
        let agent_of = |s: &SessionId| self.session(s).map(|s| s.agent_id.0.clone());
        let task_agent = || {
            task.session
                .as_ref()
                .filter(|s| self.live.contains(*s))
                .and_then(agent_of)
        };
        let by = match why {
            TransitionCause::Start { session: Some(s) } => agent_of(s),
            TransitionCause::Start { session: None }
            | TransitionCause::Resume
            | TransitionCause::Reopen => None,
            TransitionCause::Block { reason } => match reason {
                BlockReason::Question { .. } | BlockReason::PermissionRequest { .. } => {
                    task_agent()
                }
                BlockReason::Manual => None,
                _ => Some("pabrica".into()),
            },
            TransitionCause::Requeue => Some("pabrica".into()),
            TransitionCause::Close { resolution } => match resolution {
                Resolution::Superseded => Some("pabrica".into()),
                _ if task.status == TaskStatus::InProgress => task_agent(),
                _ => None,
            },
            TransitionCause::Answered { answer } => Some(answer.author.clone()),
        };
        by.unwrap_or_else(|| "me".into())
    }

    /// Send back: the phases after `id` (review, test, human review) run again once it is done.
    pub(crate) fn requeue_after(&mut self, id: &TaskId, now: Timestamp) {
        let mut after: Vec<TaskId> = vec![id.clone()];
        let mut k = 0;
        while k < after.len() {
            let next: Vec<TaskId> = self
                .tasks
                .iter()
                .filter(|t| t.depends_on.contains(&after[k]) && !after.contains(&t.id))
                .map(|t| t.id.clone())
                .collect();
            after.extend(next);
            k += 1;
        }
        for t in after.into_iter().skip(1) {
            let Ok(task) = self.task(&t).cloned() else {
                continue;
            };
            let (to, why) = match task.status {
                TaskStatus::Closed if task.resolution == Some(Resolution::Done) => {
                    (TaskStatus::Waiting, TransitionCause::Reopen)
                }
                // Human review waiting on me goes back to the queue behind the rerun.
                TaskStatus::Blocked if task.assignee.as_ref().is_some_and(|a| a.is_me()) => {
                    (TaskStatus::Waiting, TransitionCause::Requeue)
                }
                _ => continue,
            };
            if let Err(e) = self.move_task(&t, to, why, now) {
                tracing::warn!("could not requeue {t} after a send back: {e}");
            }
        }
    }

    /// Moves tasks that now need me to Blocked, and tells me about them.
    pub fn settle_all(&mut self, now: Timestamp) {
        for id in settle(&mut self.tasks) {
            let Ok(i) = self.task_index(&id) else {
                continue;
            };
            // A snoozed task stays Waiting: not red, not counted, not toasted.
            // Nor does one start on a row whose PR has yet to say where to start.
            if self.task_snoozes.get(&id).is_some_and(|u| *u > now)
                || self.auto_start_pending.contains_key(&self.tasks[i].row_id)
            {
                self.tasks[i].status = TaskStatus::Waiting;
                self.tasks[i].block = None;
                continue;
            }
            // settle only promotes Waiting tasks.
            self.record_status(i, TaskStatus::Waiting, "pabrica".into(), now);
            self.save_task(i);
            if self.tasks[i].kind == TaskKind::Signoff {
                let row = self.tasks[i].row_id.clone();
                self.refresh_signoff(&row);
            }
            self.notify_needs_me(i, now);
            if self.tasks[i].kind.runs_in_engine() {
                self.start_engine_task(&id, now);
            }
        }
    }

    /// `task.move`: I dragged a task to another column. History records it as mine.
    pub(super) fn move_by_me(
        &mut self,
        id: &TaskId,
        to: TaskStatus,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        use TaskStatus::*;
        let task = self.task(id)?.clone();
        let me = || Some("me".to_owned());
        match pabrica_core::check_move(&task, to)? {
            MoveStep::Stay => Ok(()),
            MoveStep::Close => {
                let why = TransitionCause::Close {
                    resolution: Resolution::Done,
                };
                self.move_task_as(id, Closed, why, me(), now)
            }
            MoveStep::Reopen => self.move_task_as(id, Waiting, TransitionCause::Reopen, me(), now),
            MoveStep::Requeue => {
                if let Some(s) = &task.session {
                    self.stop_session(s, now);
                }
                self.move_task_as(id, Waiting, TransitionCause::Requeue, me(), now)
            }
            MoveStep::Start { reopen } => {
                if reopen {
                    self.move_task_as(id, Waiting, TransitionCause::Reopen, me(), now)?;
                }
                let i = self.task_index(id)?;
                self.tasks[i].assignee = Some(AgentId::me());
                let why = TransitionCause::Start { session: None };
                self.move_task_as(id, InProgress, why, me(), now)
            }
        }
    }

    /// A comment task's verdict (2026-12-21): only an AI-written comment is settled without me.
    /// True when it was handled here; false lets `task.complete` reply on the thread and close.
    pub(super) fn settle_comment(
        &mut self,
        task: &Task,
        summary: &str,
        verdict: Option<CommentVerdict>,
        now: Timestamp,
    ) -> Result<bool, EngineError> {
        if verdict.is_some() {
            let i = self.task_index(&task.id)?;
            self.tasks[i].verdict = verdict;
            self.save_task(i);
        }
        let ai = verdict.is_some_and(|v| v.ai_written);
        let agree = verdict.is_none_or(|v| v.agree);
        match task.kind {
            // A person's comment, or one it is unsure of: mine to decide.
            TaskKind::TriageComment if !ai => {
                self.block_on_question(&task.id, summary.to_owned(), Vec::new(), now)?;
                Ok(true)
            }
            // AI-written and right: an agent with write tools fixes it, then replies and resolves.
            TaskKind::TriageComment if agree => {
                if let Some(s) = &task.session {
                    self.finish_session(s, now);
                }
                let i = self.task_index(&task.id)?;
                self.tasks[i].kind = TaskKind::AddressComment;
                self.tasks[i].assignee = None;
                self.save_task(i);
                let prompt = format!(
                    "You judged this AI-written review comment right. Fix it.\n\nYour verdict:\n{summary}"
                );
                self.add_note(&task.id, prompt);
                self.move_task(&task.id, TaskStatus::Waiting, TransitionCause::Requeue, now)?;
                Ok(true)
            }
            // A person's comment the agent will not fix goes back to me.
            TaskKind::AddressComment if !agree && !ai => {
                self.block_on_question(&task.id, summary.to_owned(), Vec::new(), now)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// `task.triage`: my call on a person's review comment once an agent has judged it (U23).
    /// Fix turns it into an Address comment task with the verdict as the agent's first prompt;
    /// dismiss closes it and leaves the thread on the PR as it is.
    pub(super) fn triage(
        &mut self,
        id: &TaskId,
        fix: bool,
        note: Option<String>,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        self.not_while_mine(id)?;
        let task = self.task(id)?.clone();
        if matches!(task.kind, TaskKind::Plan | TaskKind::FillTfs)
            || task.block == Some(BlockReason::ReplyDraft)
        {
            return self.decide_review(id, fix, note, now);
        }
        if task.kind != TaskKind::TriageComment || task.status != TaskStatus::Blocked {
            return Err(EngineError::new(
                ErrorCode::Rule,
                "only a blocked Triage comment task can be decided",
            ));
        }
        if !fix {
            let resolution = Resolution::Cancelled;
            return self.move_task(
                id,
                TaskStatus::Closed,
                TransitionCause::Close { resolution },
                now,
            );
        }
        let verdict = match &task.block {
            Some(BlockReason::Question { text, .. }) => text.clone(),
            _ => String::new(),
        };
        let mut prompt = format!(
            "The human read your verdict on this comment and wants it fixed.\n\nYour verdict:\n{verdict}"
        );
        if let Some(n) = note.filter(|n| !n.trim().is_empty()) {
            prompt.push_str(&format!("\n\nTheir note: {n}"));
        }
        let i = self.task_index(id)?;
        self.tasks[i].kind = TaskKind::AddressComment;
        // Back to the queue for any agent: it was mine only to decide.
        self.tasks[i].assignee = None;
        self.save_task(i);
        self.add_note(id, prompt);
        self.move_task(id, TaskStatus::Waiting, TransitionCause::Requeue, now)
    }

    /// `task.assign`: my pick of who does a task. The scheduler starts it only on that agent.
    pub(super) fn assign_task(
        &mut self,
        id: &TaskId,
        agent: Option<AgentId>,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        let task = self.task(id)?.clone();
        pabrica_core::check_assign(&task, agent.as_ref(), &self.agents)?;
        let live = task
            .session
            .as_ref()
            .and_then(|s| self.session(s))
            .filter(|s| s.state.is_live());
        let running = task.status == TaskStatus::InProgress
            && live.is_some_and(|s| Some(&s.agent_id) != agent.as_ref());
        if running {
            return Err(EngineError::new(
                ErrorCode::Conflict,
                "the task is running; reassign it once it stops",
            ));
        }
        let stranded = agent.is_none() && task.status == TaskStatus::InProgress && live.is_none();
        let i = self.task_index(id)?;
        self.tasks[i].assignee = agent;
        self.save_task(i);
        // In progress with nobody on it: the scheduler takes only Waiting tasks, so requeue it.
        if stranded {
            self.move_task(id, TaskStatus::Waiting, TransitionCause::Requeue, now)?;
        }
        self.board_changed(EntityRef::Row(task.row_id));
        Ok(())
    }

    /// "Not yet": takes the task off the queue and out of "blocked on me" until `until`.
    pub(super) fn snooze_task(
        &mut self,
        id: &TaskId,
        until: Timestamp,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        let task = self.task(id)?.clone();
        if !task.is_open() {
            return Err(EngineError::new(
                ErrorCode::InvalidParams,
                "the task is closed",
            ));
        }
        self.task_snoozes.insert(id.clone(), until);
        self.save_snoozes();
        if task.status == TaskStatus::Blocked && task.is_assigned_to_me() {
            self.move_task(id, TaskStatus::Waiting, TransitionCause::Requeue, now)?;
        }
        self.board_changed(EntityRef::Row(task.row_id));
        Ok(())
    }

    /// What each crashed task's card says while it waits for its next start.
    pub(super) fn retrying(&self) -> HashMap<TaskId, String> {
        let why = |id: &TaskId| {
            let last = self.task_status.iter().rev().find(|c| &c.task_id == id)?;
            Some((id.clone(), last.why.clone()?))
        };
        self.retry_at.keys().filter_map(why).collect()
    }

    /// Brings snoozed tasks back once their time has passed, with their notification.
    pub fn wake_tasks(&mut self, now: Timestamp) {
        let late = self.retry_at.extract_if(|_, at| *at <= now);
        for id in late.map(|(id, _)| id).collect::<Vec<_>>() {
            self.board_changed(EntityRef::Task(id));
        }
        self.start_verify_with_envs(now);
        let due: Vec<TaskId> = self
            .task_snoozes
            .iter()
            .filter(|(id, until)| **until <= now || self.task(id).map_or(true, |t| !t.is_open()))
            .map(|(id, _)| id.clone())
            .collect();
        if due.is_empty() {
            return;
        }
        for id in &due {
            self.task_snoozes.remove(id);
        }
        self.save_snoozes();
        self.settle_all(now);
        for id in due {
            let Ok(t) = self.task(&id).cloned() else {
                continue;
            };
            if t.status != TaskStatus::Blocked {
                continue;
            }
            let target = EntityRef::Task(id);
            // Its old notification was resolved by the snooze; show it again.
            if let Some(n) = self
                .notifications
                .iter_mut()
                .rev()
                .find(|n| n.target.as_ref() == Some(&target) && n.resolved_at.is_some())
            {
                n.resolved_at = None;
                n.read_at = None;
                self.out.changes.push(Change::Notification(n.clone()));
                self.out.events.push(Event::Notified {
                    notification: Box::new(n.clone()),
                    delivery: Delivery {
                        in_app: true,
                        os_toast: false,
                    },
                });
            }
            self.board_changed(EntityRef::Row(t.row_id));
        }
    }

    pub(super) fn save_snoozes(&mut self) {
        let v = serde_json::to_value(&self.task_snoozes).unwrap_or_default();
        self.kv(kv::SNOOZED_TASKS, v);
    }

    pub fn add_tasks(&mut self, new: Vec<NewTask>, now: Timestamp) -> Vec<TaskId> {
        let ids = self.append_tasks(new, now);
        self.settle_all(now);
        ids
    }

    /// Adds tasks without starting any: the caller settles.
    pub(super) fn append_tasks(&mut self, new: Vec<NewTask>, now: Timestamp) -> Vec<TaskId> {
        let mut built = build_tasks(new, &self.tasks, now, TaskId::new);
        self.number_tasks(&mut built);
        let ids: Vec<TaskId> = built.iter().map(|t| t.id.clone()).collect();
        let start = self.tasks.len();
        self.tasks.append(&mut built);
        for i in start..self.tasks.len() {
            self.save_task(i);
        }
        ids
    }
}
