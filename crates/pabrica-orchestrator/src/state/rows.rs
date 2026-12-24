use super::*;

/// How long the PR of a review that closed with it is still polled.
const WATCH_CLOSED_DAYS: i64 = 30;

impl State {
    /// A pabrica row works in pabrica's own repo, so that must be in config.
    pub(super) fn check_new_row(&self, new: &NewRow) -> Result<(), EngineError> {
        if new.kind == RowKind::Pabrica && self.own_branch.is_none() {
            return Err(EngineError::new(
                ErrorCode::InvalidParams,
                "add pabrica's own repo to Settings, Repositories, with the id `pabrica`",
            ));
        }
        Ok(())
    }

    pub fn create_row(&mut self, new: NewRow, now: Timestamp) -> RowId {
        let own = new.kind == RowKind::Pabrica;
        let rank = match &new.before {
            Some(b) => self.rows.iter().find(|r| &r.id == b).map_or(0, |r| r.rank),
            None => self.rows.iter().map(|r| r.rank).max().unwrap_or(0) + 1,
        };
        if new.before.is_some() {
            for i in 0..self.rows.len() {
                if self.rows[i].rank >= rank {
                    self.rows[i].rank += 1;
                    self.save_row(i);
                }
            }
        }
        let (mut pr, mut work_item) = (new.pr, new.work_item);
        if let Some(url) = &new.url {
            match self.link_target(url) {
                Some(EntityRef::Pr(p)) => pr = pr.or(Some(p)),
                Some(EntityRef::WorkItem(w)) => work_item = work_item.or(Some(w)),
                _ => {}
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
            yolo: new.yolo && new.kind.takes_yolo(),
            parent: new.parent,
            depends_on: new.depends_on,
            repo: if own {
                Some(PABRICA_REPO.into())
            } else {
                new.repo
            },
            branch: match own {
                true => self.own_branch.clone(),
                false => pr_branch(new.kind, pr.as_ref().and_then(|p| self.pr_snapshot(p))),
            },
            pr,
            work_item,
            agent: None,
            created_at: now,
            closed_at: None,
            seq: self.next_row_seq(),
        };
        if let Some(p) = &row.pr {
            self.out.effects.push(Effect::FetchPr(p.clone()));
        }
        if let Some(w) = &row.work_item {
            self.out.effects.push(Effect::FetchWorkItem(w.clone()));
        }
        let id = row.id.clone();
        let tasks = pipeline_for(&row, &self.templates);
        self.rows.push(row);
        self.save_row(self.rows.len() - 1);
        self.infer_titles();
        self.append_tasks(tasks, now);
        match (new.start, self.rows.last().and_then(|r| r.pr.clone())) {
            (StartAt::Step(kind), _) => self.start_at(&id, kind, now),
            (StartAt::Auto, Some(pr)) => match self.pr_snapshot(&pr).cloned() {
                Some(snap) => {
                    if let Some(kind) = auto_start(new.kind, &snap) {
                        self.start_at(&id, kind, now);
                    }
                }
                // Held until the PR's state arrives, so Research does not start on finished work.
                None if new.kind.takes_yolo() => {
                    let i = self.rows.len() - 1;
                    self.auto_start_pending
                        .insert(id.clone(), self.rows[i].hold);
                    self.rows[i].hold = true;
                    self.save_row(i);
                }
                None => {}
            },
            (StartAt::Auto, None) => {}
        }
        // Only now, so a step before the start never runs on the way.
        self.settle_all(now);
        id
    }

    /// Closes a row. Its tasks stay where they are; agents working on it stop. `auto` means it
    /// closed itself after a merge.
    pub fn close_row(&mut self, id: &RowId, auto: bool, now: Timestamp) -> Result<(), EngineError> {
        let i = self.row_index(id)?;
        if !self.rows[i].is_open() {
            return Ok(());
        }
        self.rows[i].state = RowState::Closed;
        self.rows[i].closed_at = Some(now);
        self.save_row(i);
        let working: Vec<SessionId> = self
            .tasks
            .iter()
            .filter(|t| &t.row_id == id && t.is_open())
            .filter_map(|t| t.session.clone())
            .collect();
        for s in working {
            self.stop_session(&s, now);
        }
        if auto {
            let row = self.rows[i].clone();
            if row.repo.is_some() || row.branch.is_some() {
                self.free_workspace(&row);
            }
            let skipped = self.skipped_notes(&row.id);
            let (title, body) = match row.pr.is_none() && !skipped.is_empty() {
                true => (
                    format!("Closed without a PR: {}", row.title),
                    skipped.join("\n"),
                ),
                false => (format!("Done: {}", row.title), String::new()),
            };
            self.notify(
                NotificationKind::RowClosed,
                title,
                body,
                Some(EntityRef::Row(row.id.clone())),
                vec![open_action(EntityRef::Row(row.id.clone()))],
                format!("row-closed:{}", row.id),
                now,
            );
        }
        Ok(())
    }

    pub(super) fn reopen_row(&mut self, id: &RowId, now: Timestamp) -> Result<(), EngineError> {
        let i = self.row_index(id)?;
        self.rows[i].state = RowState::Open;
        self.rows[i].closed_at = None;
        self.save_row(i);
        self.set_closed_with_pr(id, false);
        // A task whose agent stopped when the row closed goes back to the queue.
        let orphans: Vec<TaskId> = self
            .tasks
            .iter()
            .filter(|t| {
                &t.row_id == id && t.status == TaskStatus::InProgress && !t.kind.runs_remotely()
            })
            .filter(|t| t.session.as_ref().is_none_or(|s| !self.live.contains(s)))
            .map(|t| t.id.clone())
            .collect();
        for t in orphans {
            let _ = self.move_task(&t, TaskStatus::Waiting, TransitionCause::Requeue, now);
        }
        Ok(())
    }

    fn set_closed_with_pr(&mut self, id: &RowId, on: bool) {
        if self.closed_with_pr.contains(id) == on {
            return;
        }
        self.closed_with_pr.retain(|r| r != id);
        self.closed_with_pr.extend(on.then(|| id.clone()));
        let v = serde_json::to_value(&self.closed_with_pr).unwrap_or_default();
        self.kv(kv::CLOSED_WITH_PR, v);
    }

    /// The reviews that closed with their PR and are still watched, in case it opens again.
    pub(crate) fn reviews_closed_with_pr(&self, now: Timestamp) -> impl Iterator<Item = &Row> {
        let since = now - chrono::Duration::days(WATCH_CLOSED_DAYS);
        (self.rows.iter())
            .filter(|r| !r.is_open() && self.closed_with_pr.contains(&r.id))
            .filter(move |r| r.closed_at.is_some_and(|at| at > since))
    }

    /// The author opened a closed PR again: its review does too, with its history. A row I closed
    /// myself is not touched.
    pub(crate) fn reopen_review(&mut self, pr: &PrRef, now: Timestamp) {
        let last = (self.reviews_closed_with_pr(now))
            .filter(|r| r.pr.as_ref() == Some(pr))
            .max_by_key(|r| r.closed_at);
        let Some(row) = last.cloned() else { return };
        if self.reopen_row(&row.id, now).is_err() {
            return;
        }
        let target = EntityRef::Row(row.id.clone());
        self.resolve_notifications(&target, now);
        self.notify(
            NotificationKind::Custom,
            format!("Open again: {}", row.title),
            "The author opened the PR again, so its review is back on the board.".into(),
            Some(target.clone()),
            vec![open_action(target)],
            format!("row-reopened:{}:{}", row.id, now.timestamp_micros()),
            now,
        );
    }

    /// Why each skipped step on the row did not run, from `skip`.
    fn skipped_notes(&self, row: &RowId) -> Vec<String> {
        self.artifacts
            .iter()
            .filter(|a| &a.row_id == row && a.title.starts_with("Skipped "))
            .map(|a| a.content_md.clone())
            .collect()
    }

    pub fn check_close(&mut self, id: &RowId, now: Timestamp) {
        let Ok(row) = self.row(id) else { return };
        let pr = row.pr.as_ref().and_then(|p| self.pr_snapshot(p));
        if row_should_close(row, &self.tasks, pr) {
            let with_pr =
                row.kind == RowKind::PrReview && pr.is_some_and(|p| p.state == PrState::Closed);
            let _ = self.close_row(id, true, now);
            self.set_closed_with_pr(id, with_pr);
        }
    }

    // ---- sessions ----

    /// A session I took the task away from: stop the process now and free its slot when it exits.
    pub(super) fn stop_session(&mut self, id: &SessionId, now: Timestamp) {
        if self.live.contains(id) {
            self.finishing.insert(id.clone());
            self.out
                .effects
                .push(Effect::Control(id.clone(), AgentControl::Stop));
        }
        self.end_session(id, now);
    }

    /// A session whose task is done: free its slot, and end the process after its turn.
    pub(crate) fn finish_session(&mut self, id: &SessionId, now: Timestamp) {
        if self.live.contains(id) {
            self.finishing.insert(id.clone());
            self.out
                .effects
                .push(Effect::Control(id.clone(), AgentControl::Finish));
        }
        self.end_session(id, now);
    }

    /// Every end of a session goes through here. One I have is left alone, with its terminal,
    /// unless I ended it myself in the window.
    pub(crate) fn end_session(&mut self, id: &SessionId, now: Timestamp) {
        if self.is_interactive(id) && !self.may_close {
            self.end_later.insert(id.clone());
            return self.tell_kept_open(id, now);
        }
        self.monitors.remove(id);
        self.handoffs.remove(id);
        self.sent_notes.remove(id);
        self.compacting.remove(id);
        self.gone_at.remove(id);
        if let Some(s) = self.session_mut(id)
            && s.state != SessionState::Ended
        {
            let mine = s.state == SessionState::Interactive;
            s.state = SessionState::Ended;
            s.updated_at = now;
            self.save_session(id);
            if mine {
                self.out.effects.push(Effect::CloseTerminal(id.clone()));
            }
        }
    }

    pub(crate) fn set_session_state(&mut self, id: &SessionId, st: SessionState, now: Timestamp) {
        if let Some(s) = self.session_mut(id)
            && !matches!(s.state, SessionState::Ended | SessionState::Interactive)
        {
            s.state = st;
            s.updated_at = now;
            self.save_session(id);
        }
    }

    /// What the scheduler starts now, plus the ready tasks that did not start and why.
    pub fn plan_explained(&self) -> (Vec<Assignment>, Vec<crate::scheduler::Skip>) {
        let snoozed: HashSet<TaskId> = (self.task_snoozes.keys())
            .chain(self.retry_at.keys())
            .cloned()
            .chain(self.still_ending())
            .collect();
        let yours = self.rows_closed_to_agents();
        let (picked, skips) = crate::scheduler::plan_explained(&SchedInput {
            rows: &self.rows,
            tasks: &self.tasks,
            agents: &self.agents,
            sessions: &self.sessions,
            limits: self.limits,
            paused: self.paused,
            in_place: &self.in_place,
            live: &self.live,
            yours: &yours,
            finishing: self.finishing.len(),
            snoozed: &snoozed,
            manual_kinds: &self.manual_kinds,
            clean_session: &self.clean_session,
            pools: &self.pools,
            agent_clones: &self.agent_clones,
        });
        let picked = picked
            .into_iter()
            .map(|mut a| {
                let agent = self.agents.iter().find(|x| x.id == a.agent);
                if let (Some(agent), Ok(task)) = (agent, self.task(&a.task)) {
                    a.model = pick_model(agent, task.kind, &self.models);
                }
                a
            })
            .collect();
        (picked, skips)
    }

    /// Marks the task started on a new or resumed session and says what to launch.
    pub fn begin(&mut self, a: &Assignment, now: Timestamp) -> Option<Launch> {
        let ti = self.task_index(&a.task).ok()?;
        let task = self.tasks[ti].clone();
        let row = self.row(&task.row_id).ok()?.clone();
        if self.skip_unneeded(&task, now) {
            return None;
        }
        let pending = self.pending_prompt.get(&task.id).cloned();
        let (session, resume, prompt) = match &a.session {
            SessionPlan::Resume(sid) => {
                let old = self.session(sid)?.clone();
                let claude = old.claude_session_id.clone();
                if old.task_id.as_ref() == Some(&task.id) {
                    let mut s = old;
                    s.state = SessionState::Starting;
                    s.agent_id = a.agent.clone();
                    s.updated_at = now;
                    let p = pending.unwrap_or_else(|| RESUME_PROMPT.into());
                    (s, claude, p)
                } else {
                    let mut s = self.new_session(&task, a, now);
                    s.cwd = old.cwd;
                    s.context_tokens = old.context_tokens;
                    s.context_limit = old.context_limit;
                    let p = with_note(self.task_prompt(&row, &task), pending);
                    (s, claude, p)
                }
            }
            SessionPlan::Fresh => {
                if let Some(pr) = row.pr.as_ref().and_then(|p| self.pr_snapshot(p)) {
                    let head = pr.head_sha.clone();
                    self.began_on.insert(task.id.clone(), head);
                }
                let s = self.new_session(&task, a, now);
                (s, None, with_note(self.task_prompt(&row, &task), pending))
            }
        };
        match self.sessions.iter_mut().find(|s| s.id == session.id) {
            Some(slot) => *slot = session.clone(),
            None => self.sessions.push(session.clone()),
        }
        self.save_session(&session.id);
        self.note_to_send(&task.id, &session.id);
        let start = TransitionCause::Start {
            session: Some(session.id.clone()),
        };
        self.move_task(&task.id, TaskStatus::InProgress, start, now)
            .ok()?;
        Some(Launch {
            session,
            row,
            task: self.tasks[ti].clone(),
            resume,
            prompt,
        })
    }

    /// The open `kind` task on `pr` that an agent has yet to finish for the PR's head commit.
    pub(crate) fn skill_running(&self, pr: &PrRef, kind: TaskKind) -> Option<TaskId> {
        let head = self.pr_snapshot(pr).map(|p| &p.head_sha);
        let on_pr = |id: &RowId| {
            self.row(id)
                .is_ok_and(|r| r.is_open() && r.pr.as_ref() == Some(pr))
        };
        let found = self.tasks.iter().find(|t| {
            let busy = match &t.block {
                None => t.is_open() && !t.is_assigned_to_me(),
                Some(b) => matches!(
                    b,
                    BlockReason::Question { .. } | BlockReason::PermissionRequest { .. }
                ),
            };
            // Not known after a restart: then it counts as this commit.
            let began = self.began_on.get(&t.id);
            let same = began.is_none() || head.is_none() || began == head;
            t.kind == kind && busy && same && on_pr(&t.row_id)
        });
        found.map(|t| t.id.clone())
    }

    pub(super) fn new_session(&self, task: &Task, a: &Assignment, now: Timestamp) -> Session {
        Session {
            id: SessionId::new(),
            claude_session_id: None,
            task_id: Some(task.id.clone()),
            agent_id: a.agent.clone(),
            cwd: Default::default(),
            model: a.model.clone(),
            effort: None,
            state: SessionState::Starting,
            context_tokens: 0,
            context_limit: 0,
            cost_usd: 0.0,
            last_action: None,
            updated_at: now,
        }
    }

    /// The process could not start, or died mid-turn: retry once with `--resume`, then block.
    pub fn session_failed(&mut self, id: &SessionId, error: String, now: Timestamp) {
        let ran = self.live.remove(id);
        if self.is_stopping(id) {
            return self.stopped(id, now);
        }
        self.pending_permissions.remove(id);
        self.sent_notes.remove(id);
        let handoff = self.handoffs.remove(id);
        let Some(s) = self.session(id).cloned() else {
            return;
        };
        let Some(task) = s.task_id.and_then(|t| self.task(&t).ok().cloned()) else {
            self.end_session(id, now);
            return;
        };
        // That agent's clone was busy or dirty: back to the queue, where another agent takes it.
        if error.contains(NO_FREE_CLONE) && task.session.as_ref() == Some(id) {
            self.end_session(id, now);
            self.because = Some("no clone was free".into());
            let _ = self.move_task(&task.id, TaskStatus::Waiting, TransitionCause::Requeue, now);
            return;
        }
        if task.status != TaskStatus::InProgress || task.session.as_ref() != Some(id) {
            let st = if task.is_open() {
                SessionState::Interrupted
            } else {
                SessionState::Ended
            };
            self.set_session_state(id, st, now);
            if handoff {
                self.requeue_note(&task.id, now);
            }
            return;
        }
        self.set_session_state(id, SessionState::Interrupted, now);
        let tries = self.retries.entry(task.id.clone()).or_insert(0);
        *tries += 1;
        if *tries <= 1 {
            (self.pending_prompt.entry(task.id.clone())).or_insert_with(|| RESUME_PROMPT.into());
            let at = now + chrono::Duration::seconds(RETRY_DELAY_SECS);
            self.retry_at.insert(task.id.clone(), at);
            let who = self.agent_name(&s.agent_id);
            let what = match ran {
                true => "stopped unexpectedly".to_owned(),
                false => format!("could not start: {}", first_line(&error)),
            };
            self.because = Some(format!(
                "{who} {what}, trying again in {RETRY_DELAY_SECS} s"
            ));
            let _ = self.move_task(&task.id, TaskStatus::Waiting, TransitionCause::Requeue, now);
            return;
        }
        let reason = BlockReason::AgentFailed {
            error: error.clone(),
        };
        if self
            .move_task(
                &task.id,
                TaskStatus::Blocked,
                TransitionCause::Block { reason },
                now,
            )
            .is_ok()
        {
            let who = self.agent_name(&s.agent_id);
            self.notify(
                NotificationKind::AgentFailed,
                format!("{who} failed on '{}'", task.title),
                error,
                Some(EntityRef::Task(task.id.clone())),
                vec![open_action(EntityRef::Task(task.id.clone()))],
                format!("agent-failed:{}:{}", task.id, now.timestamp_micros()),
                now,
            );
        }
    }

    pub(crate) fn agent_name(&self, id: &AgentId) -> String {
        self.agents
            .iter()
            .find(|a| &a.id == id)
            .map_or_else(|| id.0.clone(), |a| a.name.clone())
    }
}
