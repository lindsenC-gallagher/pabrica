use super::*;

impl State {
    pub(super) fn row_detail(&self, id: &RowId) -> Result<RowDetail, EngineError> {
        let row = self.row(id)?;
        Ok(RowDetail {
            view: self.source().row_view(row),
            roster: self.agents.clone(),
            runs_in: Some(self.runs_in(row)),
            artifacts: self
                .artifacts
                .iter()
                .filter(|a| &a.row_id == id)
                .cloned()
                .collect(),
            decisions: self
                .decisions
                .iter()
                .filter(|d| &d.row_id == id)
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
                .filter(|r| r.parent.as_ref() == Some(id))
                .map(|r| r.id.clone())
                .collect(),
            history: self
                .task_status
                .iter()
                .filter(|c| &c.row_id == id)
                .cloned()
                .collect(),
        })
    }

    pub(super) fn add_artifact(
        &mut self,
        row_id: RowId,
        task_id: Option<TaskId>,
        a: NewArtifact,
        now: Timestamp,
    ) -> ArtifactId {
        let art = Artifact {
            id: ArtifactId::new(),
            row_id: row_id.clone(),
            task_id,
            kind: a.kind,
            title: a.title,
            content_md: a.content_md,
            path: a.path,
            created_at: now,
        };
        let id = art.id.clone();
        self.out.changes.push(Change::Artifact(art.clone()));
        self.artifacts.push(art);
        self.board_changed(EntityRef::Row(row_id));
        id
    }

    /// Like `add_artifact`, but replaces one with the same row, task, kind and title.
    pub(crate) fn put_artifact(
        &mut self,
        row_id: RowId,
        task_id: Option<TaskId>,
        a: NewArtifact,
        now: Timestamp,
    ) -> ArtifactId {
        let same = |x: &Artifact| {
            x.row_id == row_id && x.task_id == task_id && x.kind == a.kind && x.title == a.title
        };
        let Some(i) = self.artifacts.iter().position(same) else {
            return self.add_artifact(row_id, task_id, a, now);
        };
        let art = &mut self.artifacts[i];
        art.content_md = a.content_md;
        art.path = a.path;
        art.created_at = now;
        let (id, art) = (art.id.clone(), art.clone());
        self.out.changes.push(Change::Artifact(art));
        self.board_changed(EntityRef::Row(row_id));
        id
    }

    /// Records a branch push on the row; a failure also notifies me.
    pub(crate) fn on_push(
        &mut self,
        row_id: &RowId,
        result: Result<crate::PushOutcome, String>,
        now: Timestamp,
    ) {
        self.send_thread_replies(row_id, result.as_ref().err(), now);
        let Ok(row) = self.row(row_id).cloned() else {
            return;
        };
        let content_md = match &result {
            Ok(crate::PushOutcome::Pushed { branch, commit }) => {
                format!("Pushed `{branch}` to `origin` at `{commit}`.")
            }
            Ok(crate::PushOutcome::Skipped(why)) => {
                tracing::debug!("no push for {row_id}: {why}");
                return;
            }
            Err(e) => format!("Could not push the branch to `origin`: {e}"),
        };
        let note = NewArtifact {
            row_id: None,
            task_id: None,
            kind: ArtifactKind::Link,
            title: "Branch push".into(),
            content_md,
            path: None,
        };
        self.put_artifact(row_id.clone(), None, note, now);
        if let Err(e) = result {
            let target = EntityRef::Row(row_id.clone());
            self.notify(
                NotificationKind::IntegrationProblem,
                format!("Could not push the branch of {}", row.title),
                format!("{e}\nNothing was forced. Push it yourself, or fix the remote and send the task back."),
                Some(target.clone()),
                vec![open_action(target)],
                format!("push:{row_id}"),
                now,
            );
        }
    }

    pub(super) fn add_reminder(&mut self, todo: &TodoId, when: ReminderWhen) -> ReminderId {
        let r = Reminder {
            id: ReminderId::new(),
            todo_id: todo.clone(),
            when,
            fired_at: None,
            snoozed_until: None,
        };
        let id = r.id.clone();
        self.out.changes.push(Change::Reminder(r.clone()));
        self.reminders.push(r);
        self.out.events.push(Event::changed(
            Topic::Todo,
            vec![EntityRef::Todo(todo.clone())],
        ));
        id
    }

    pub(super) fn todo_list(&self, filter: &TodoFilter) -> Vec<TodoView> {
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
        todos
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
            .collect()
    }

    /// Asks the provider to mark the row's PR ready for review.
    pub(super) fn mark_ready(&mut self, row: &RowId) {
        if let Ok(r) = self.row(row)
            && let Some(pr) = r.pr.clone()
            && self.needs_mark_ready(&pr)
        {
            self.marked_ready.insert(pr.clone());
            self.out
                .effects
                .push(Effect::Provider(ProviderAction::MarkReady(pr)));
        }
    }

    pub(super) fn block_on_question(
        &mut self,
        id: &TaskId,
        question: String,
        questions: Vec<QuestionItem>,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        // The full text goes to notifications, YOLO and comments; the card shows the intro.
        let full = QuestionItem::as_markdown(&question, &questions);
        if full.is_empty() {
            return Err(EngineError::new(
                ErrorCode::InvalidParams,
                "question or questions must not be blank",
            ));
        }
        let intro = if questions.is_empty() || !question.trim().is_empty() {
            question
        } else {
            format!("{} questions for you", questions.len())
        };
        let question = full;
        // A triage verdict is always mine to decide, even in YOLO.
        let triage = matches!(
            self.task(id)?.kind,
            TaskKind::TriageComment | TaskKind::CheckReply
        );
        if !triage && self.yolo_answer(id, &question, now)? {
            return Ok(());
        }
        let task = self.task(id)?.clone();
        self.move_task(
            id,
            TaskStatus::Blocked,
            TransitionCause::Block {
                reason: BlockReason::Question {
                    text: intro,
                    questions,
                },
            },
            now,
        )?;
        if let Some(s) = &task.session {
            self.set_session_state(s, SessionState::WaitingHuman, now);
        }
        let who = task
            .assignee
            .as_ref()
            .map_or_else(|| "An agent".into(), |a| self.agent_name(a));
        self.notify(
            NotificationKind::AgentQuestion,
            format!("{who} asks: {}", first_line(&question)),
            question.clone(),
            Some(EntityRef::Task(id.clone())),
            vec![open_action(EntityRef::Task(id.clone()))],
            format!("question:{}:{}", id, now.timestamp_micros()),
            now,
        );
        if matches!(
            task.kind,
            TaskKind::AddressComment | TaskKind::TriageComment | TaskKind::CheckReply
        ) {
            self.comment_to_me(&task, &question, now);
            if let Some(s) = &task.session {
                self.finish_session(s, now);
            }
        }
        Ok(())
    }

    /// `task.retry`: back to the queue after its agent failed, with the error and my note.
    pub(crate) fn retry(
        &mut self,
        id: &TaskId,
        note: Option<String>,
        fresh: bool,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        self.not_while_mine(id)?;
        let i = self.task_index(id)?;
        let Some(BlockReason::AgentFailed { error }) = self.tasks[i].block.clone() else {
            return Err(EngineError::new(
                ErrorCode::Rule,
                "only a task whose agent failed can be tried again",
            ));
        };
        let note = note.filter(|n| !n.trim().is_empty());
        if note.is_some() && !pabrica_core::agent_reads(self.tasks[i].kind) {
            return Err(EngineError::new(
                ErrorCode::Rule,
                "no agent works on this task, so no one reads a note; try again without it",
            ));
        }
        // A failed step was put on me; hand it back to the engine or to an agent.
        if self.tasks[i].is_assigned_to_me() {
            self.tasks[i].assignee = None;
        }
        let old = if fresh {
            self.tasks[i].session.take()
        } else {
            None
        };
        self.save_task(i);
        if let Some(s) = old {
            self.end_session(&s, now);
        }
        self.retries.remove(id);
        // A fresh session gets the task prompt plus the note; a resumed one hears what failed.
        let prompt = match (fresh, note) {
            (true, note) => note,
            (false, note) => Some(with_note(
                format!("Your last run stopped with an error: {error}\nTry again."),
                note,
            )),
        };
        if let Some(p) = prompt {
            self.add_note(id, p);
        }
        let me = Some("me".to_owned());
        self.move_task_as(id, TaskStatus::Waiting, TransitionCause::Requeue, me, now)
    }

    /// The human answers a blocked task.
    pub(crate) fn reply(
        &mut self,
        id: &TaskId,
        text: String,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        self.not_while_mine(id)?;
        let task = self.task(id)?.clone();
        pabrica_core::check_reply(&task)?;
        if text.trim().is_empty() {
            return Err(EngineError::new(
                ErrorCode::InvalidParams,
                "the note is empty",
            ));
        }
        // Nothing is posted: the agent runs again with my note, and its next draft waits for me.
        if task.block == Some(BlockReason::ReplyDraft) {
            let i = self.task_index(id)?;
            self.tasks[i].assignee = None;
            self.save_task(i);
            let prompt = format!("Your reply is not posted. The human wants changes: {text}");
            self.add_note(id, prompt);
            let me = Some("me".to_owned());
            return self.move_task_as(id, TaskStatus::Waiting, TransitionCause::Requeue, me, now);
        }
        // A reply to a plan or draft waiting on me asks for changes: the agent reruns with it.
        if matches!(
            (task.kind, &task.block),
            (TaskKind::Plan, Some(BlockReason::PlanReview))
                | (
                    TaskKind::FillTfs,
                    Some(BlockReason::WorkItemDraft | BlockReason::AgentFailed { .. })
                )
        ) {
            return self.decide_review(id, false, Some(text), now);
        }
        // Without environments it would stop again before its agent reads the note.
        if task.kind == TaskKind::VerifyMatrix && self.verify_envs.is_empty() {
            return Err(EngineError::new(
                ErrorCode::Rule,
                pabrica_core::NO_ENVIRONMENTS,
            ));
        }
        let closed = task.status == TaskStatus::Closed;
        if closed {
            check_row_open(self.row(&task.row_id)?)?;
        }
        self.retries.remove(id);
        let mut text = text;
        self.add_follow_up(&task, &text, now);
        if closed || task.is_assigned_to_me() {
            self.hand_to_agent(id, now)?;
            if closed || task.block == Some(BlockReason::HumanReview) {
                self.ask_follow_up(&task, &text, now);
                text = format!(
                    "The human read your report and has a follow-up:\n\n{text}\n\nYour report is kept as it is. Answer the follow-up, then report the answer with `task.complete` as your rules say."
                );
            }
        }
        // The session is writing its handoff; the answer goes to the fresh one after it.
        if task
            .session
            .as_ref()
            .is_some_and(|s| self.handoffs.contains(s))
        {
            self.add_note(id, text);
            return Ok(());
        }
        // A finished session is in `live` until its process exits, and reads nothing more.
        let running = |s: &SessionId| {
            self.session(s)
                .is_some_and(|s| s.state != SessionState::Ended)
        };
        let live = (task.session.clone()).filter(|s| self.live.contains(s) && running(s));
        match (live, &task.block) {
            (Some(s), Some(BlockReason::PermissionRequest { .. })) => {
                // A typed answer to a permission request is a denial with a note.
                let request_id = self
                    .pending_permissions
                    .get(&s)
                    .cloned()
                    .unwrap_or_default();
                self.permission(&s, request_id, false, Some(text), now)
            }
            (Some(s), _) => {
                self.transcript(&s, TranscriptEvent::UserMessage { text: text.clone() }, now);
                self.add_note(id, text.clone());
                self.note_to_send(id, &s);
                let msg = match self.pending_questions.remove(&s) {
                    Some(request_id) => AgentControl::Answer { request_id, text },
                    None => AgentControl::UserMessage(text),
                };
                self.out.effects.push(Effect::Control(s.clone(), msg));
                self.set_session_state(&s, SessionState::Running, now);
                self.move_task(id, TaskStatus::InProgress, TransitionCause::Resume, now)
            }
            // Its process is gone, and so is the request: the denial is recorded for all of them.
            (None, Some(BlockReason::PermissionRequest { .. }))
                if (task.session.as_ref()).is_some_and(|s| !self.live.contains(s)) =>
            {
                let s = task.session.clone().unwrap_or_default();
                self.permission(&s, String::new(), false, Some(text), now)
            }
            (None, _) => {
                self.add_note(id, text);
                match task.status {
                    TaskStatus::Waiting => Ok(()),
                    TaskStatus::Closed => {
                        self.move_task(id, TaskStatus::Waiting, TransitionCause::Reopen, now)
                    }
                    _ => self.move_task(id, TaskStatus::Waiting, TransitionCause::Requeue, now),
                }
            }
        }
    }

    /// A task of mine goes back to the agent that worked on it, in the same Claude session.
    pub(super) fn hand_to_agent(&mut self, id: &TaskId, now: Timestamp) -> Result<(), EngineError> {
        let i = self.task_index(id)?;
        let session = self.tasks[i].session.clone();
        let agent = session.as_ref().and_then(|s| self.session(s));
        let agent = agent.map(|s| s.agent_id.clone());
        self.tasks[i].assignee =
            agent.filter(|a| !a.is_me() && self.agents.iter().any(|x| &x.id == a && x.enabled));
        self.save_task(i);
        // While the old process still exits, a fresh session takes the note instead.
        if let Some(s) = session.filter(|s| !self.finishing.contains(s))
            && let Some(old) = self.session_mut(&s)
            && old.state == SessionState::Ended
        {
            old.state = SessionState::Interrupted;
            old.updated_at = now;
            self.live.remove(&s);
            self.save_session(&s);
        }
        Ok(())
    }

    /// Saves a note for the next prompt, after any that Claude does not have yet.
    pub(crate) fn add_note(&mut self, id: &TaskId, text: String) {
        let first = self.pending_prompt.remove(id);
        let all = match first.filter(|p| p != RESUME_PROMPT) {
            Some(first) => with_note(first, Some(text)),
            None => text,
        };
        self.pending_prompt.insert(id.clone(), all);
    }

    /// The saved note, on its way to Claude in `session`. It is kept until `note_arrived`.
    pub(super) fn note_to_send(&mut self, id: &TaskId, session: &SessionId) -> Option<String> {
        let note = self.pending_prompt.get(id).cloned()?;
        let sent = (id.clone(), note.clone());
        self.sent_notes.insert(session.clone(), sent);
        Some(note)
    }

    /// Claude has what was sent to `session`, so no later start sends it again.
    pub(crate) fn note_arrived(&mut self, session: &SessionId) {
        let Some((task, sent)) = self.sent_notes.remove(session) else {
            return;
        };
        let Some(note) = self.pending_prompt.remove(&task) else {
            return;
        };
        let later = note.strip_prefix(&sent).unwrap_or(&note).trim_start();
        if !later.is_empty() {
            self.pending_prompt.insert(task, later.to_owned());
        }
    }

    /// The note of `id` that no agent has and that is not on its way to one.
    pub(crate) fn note_waits(&self, id: &TaskId) -> Option<&str> {
        let note = self
            .pending_prompt
            .get(id)
            .filter(|n| *n != RESUME_PROMPT)?;
        let sent = self.sent_notes.values().any(|(t, _)| t == id);
        (!sent).then_some(note)
    }

    pub(super) fn drop_note(&mut self, id: &TaskId) -> Result<(), EngineError> {
        let i = self.task_index(id)?;
        if self.note_waits(id).is_none() {
            return Err(EngineError::new(
                ErrorCode::Conflict,
                "no note waits on this task: its agent has it, or it was dropped",
            ));
        }
        self.pending_prompt.remove(id);
        self.save_task(i);
        Ok(())
    }

    /// The session that would have taken a saved note is gone: queue the task for another start.
    pub(crate) fn requeue_note(&mut self, id: &TaskId, now: Timestamp) {
        let waits = self.task(id).is_ok_and(|t| {
            t.status == TaskStatus::Blocked
                && !matches!(t.block, Some(BlockReason::AgentFailed { .. }))
                && t.session.as_ref().is_some_and(|s| !self.is_interactive(s))
        });
        if waits && self.pending_prompt.contains_key(id) {
            let _ = self.move_task(id, TaskStatus::Waiting, TransitionCause::Requeue, now);
        }
    }

    /// A second follow-up before the answer joins the first one in the kept question.
    fn add_follow_up(&mut self, task: &Task, text: &str, now: Timestamp) {
        let asks = task.status == TaskStatus::Waiting
            || matches!(task.block, Some(BlockReason::AgentFailed { .. }));
        let waits =
            |a: &&mut Artifact| a.task_id.as_ref() == Some(&task.id) && a.title == FOLLOW_UP_WAITS;
        if asks && let Some(a) = self.artifacts.iter_mut().find(waits) {
            a.content_md.push_str(&format!("\n\n**You asked:** {text}"));
            a.created_at = now;
            let a = a.clone();
            self.out.changes.push(Change::Artifact(a));
        }
    }

    /// Keeps my follow-up on a finished report, so its answer lands beside the report.
    fn ask_follow_up(&mut self, task: &Task, text: &str, now: Timestamp) {
        let a = NewArtifact {
            row_id: None,
            task_id: None,
            kind: ArtifactKind::ReviewReport,
            title: FOLLOW_UP_WAITS.into(),
            content_md: format!("**You asked:** {text}"),
            path: None,
        };
        self.put_artifact(task.row_id.clone(), Some(task.id.clone()), a, now);
    }

    /// The report that answers my follow-up. False when none waits: it is the task's own report.
    pub(super) fn answer_follow_up(&mut self, task: &TaskId, text: &str, now: Timestamp) -> bool {
        let waits =
            |a: &&mut Artifact| a.task_id.as_ref() == Some(task) && a.title == FOLLOW_UP_WAITS;
        let Some(a) = self.artifacts.iter_mut().find(waits) else {
            return false;
        };
        a.title = "Answer to your follow-up".into();
        a.content_md = format!("{}\n\n{text}", a.content_md);
        a.created_at = now;
        let a = a.clone();
        self.out.changes.push(Change::Artifact(a));
        true
    }

    pub(super) fn permission(
        &mut self,
        s: &SessionId,
        request_id: String,
        allow: bool,
        note: Option<String>,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        let session = self
            .session(s)
            .cloned()
            .ok_or_else(|| EngineError::not_found(format!("session {s}")))?;
        if let Some(t) = &session.task_id {
            self.not_while_mine(t)?;
        }
        self.pending_permissions.remove(s);
        self.transcript(
            s,
            TranscriptEvent::PermissionReply {
                request_id: request_id.clone(),
                allow,
                note: note.clone(),
            },
            now,
        );
        let task = session.task_id.and_then(|t| self.task(&t).ok().cloned());
        if self.live.contains(s) {
            if let (Some(n), Some(t)) = (&note, &task) {
                self.add_note(&t.id, n.clone());
                self.note_to_send(&t.id, s);
            }
            self.out.effects.push(Effect::Control(
                s.clone(),
                AgentControl::PermissionReply {
                    request_id,
                    allow,
                    note,
                },
            ));
            self.set_session_state(s, SessionState::Running, now);
            if let Some(t) = task.filter(|t| t.status == TaskStatus::Blocked) {
                self.move_task(&t.id, TaskStatus::InProgress, TransitionCause::Resume, now)?;
            }
        } else if let Some(t) = task.filter(|t| t.status == TaskStatus::Blocked) {
            // The old process is gone, so the tool never ran: say so, or the agent assumes it did.
            let asked = match &t.block {
                Some(BlockReason::PermissionRequest { tool, detail }) => {
                    format!("{tool}: {detail}")
                }
                _ => "the tool you asked for".into(),
            };
            let mut text = if allow {
                format!(
                    "You may now run {asked}. It did not run before pabrica restarted, so run it again."
                )
            } else {
                format!("Your request to run {asked} was denied.")
            };
            if let Some(n) = note {
                text.push_str(&format!(" Note: {n}"));
            }
            text.push_str(" Continue where you stopped.");
            self.add_note(&t.id, text);
            self.move_task(&t.id, TaskStatus::Waiting, TransitionCause::Requeue, now)?;
        }
        Ok(())
    }
}
