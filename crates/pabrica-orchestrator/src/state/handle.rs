use super::*;

impl State {
    // ---- commands ----

    /// Answers the commands that need no IO.
    pub fn handle(&mut self, cmd: Command, now: Timestamp) -> Result<Reply, EngineError> {
        use Command::*;
        self.not_while_replying(&cmd)?;
        // An agent that reports has read what it was sent.
        if let TaskComplete { id, .. } | TaskBlock { id, .. } | TaskFail { id, .. } = &cmd
            && let Some(s) = self.task(id).ok().and_then(|t| t.session.clone())
        {
            self.note_arrived(&s);
        }
        Ok(match cmd {
            BoardGet { filter } => Reply::Board(self.source().snapshot(&filter)),
            RowGet { id } => Reply::Row(Box::new(self.row_detail(&id)?)),
            RowCreate(new) => Reply::Created {
                id: self.create_row(new, now).0,
            },
            RowUpdate { id, patch } => {
                let i = self.row_index(&id)?;
                if patch.yolo == Some(true)
                    && (!self.rows[i].kind.takes_yolo() || self.untrusted(&self.rows[i]))
                {
                    return Err(EngineError::new(
                        ErrorCode::InvalidParams,
                        "only my own feature and bug rows can run in YOLO mode",
                    ));
                }
                let old_pr = self.rows[i].pr.clone();
                let old_yolo = self.rows[i].yolo;
                // What I set now is also what it gets when its PR has been read.
                if let (Some(hold), Some(then)) = (patch.hold, self.auto_start_pending.get_mut(&id))
                {
                    *then = hold;
                }
                patch.apply(&mut self.rows[i]);
                if let Some(p) = &self.rows[i].pr
                    && old_pr.as_ref() != Some(p)
                {
                    self.out.effects.push(Effect::FetchPr(p.clone()));
                }
                self.save_row(i);
                if self.rows[i].yolo != old_yolo {
                    self.yolo_switched(&id);
                }
                Reply::Ok
            }
            RowMove { id, before } => {
                self.row(&id)?;
                let mut order: Vec<RowId> = {
                    let mut rows: Vec<&Row> = self.rows.iter().filter(|r| r.id != id).collect();
                    rows.sort_by_key(|r| (r.rank, r.created_at));
                    rows.into_iter().map(|r| r.id.clone()).collect()
                };
                let at = before
                    .as_ref()
                    .and_then(|b| order.iter().position(|r| r == b))
                    .unwrap_or(order.len());
                order.insert(at, id);
                for (rank, rid) in order.iter().enumerate() {
                    let i = self.row_index(rid)?;
                    if self.rows[i].rank != rank as i64 + 1 {
                        self.rows[i].rank = rank as i64 + 1;
                        self.save_row(i);
                    }
                }
                Reply::Ok
            }
            RowClose { id } => {
                self.close_row(&id, false, now)?;
                Reply::Ok
            }
            RowReopen { id } => {
                let i = self.row_index(&id)?;
                self.rows[i].state = RowState::Open;
                self.rows[i].closed_at = None;
                self.save_row(i);
                // A task whose agent stopped when the row closed goes back to the queue.
                let orphans: Vec<TaskId> = self
                    .tasks
                    .iter()
                    .filter(|t| {
                        t.row_id == id
                            && t.status == TaskStatus::InProgress
                            && !t.kind.runs_remotely()
                    })
                    .filter(|t| t.session.as_ref().is_none_or(|s| !self.live.contains(s)))
                    .map(|t| t.id.clone())
                    .collect();
                for t in orphans {
                    let _ = self.move_task(&t, TaskStatus::Waiting, TransitionCause::Requeue, now);
                }
                Reply::Ok
            }
            RowSplit { id } => {
                check_row_open(self.row(&id)?)?;
                let mut t = NewTask::manual(id, "Split into rows");
                t.kind = TaskKind::Split;
                let ids = self.add_tasks(vec![t], now);
                Reply::Created {
                    id: ids.first().map(|i| i.0.clone()).unwrap_or_default(),
                }
            }
            TaskGet { id } => {
                let task = self.task(&id)?.clone();
                let row = self.row(&task.row_id)?.clone();
                let session = task.session.as_ref().and_then(|s| self.session(s)).cloned();
                let artifacts = self
                    .artifacts
                    .iter()
                    .filter(|a| a.task_id.as_ref() == Some(&id))
                    .cloned()
                    .collect();
                let deps = self
                    .tasks
                    .iter()
                    .filter(|t| task.depends_on.contains(&t.id))
                    .cloned()
                    .collect();
                let runs_in = Some(self.runs_in(&row));
                let merge_waits = self.merge_waits(&task);
                Reply::Task(Box::new(TaskDetail {
                    runs_in,
                    note_waits: self.note_waits(&id).map(str::to_owned),
                    merge_waits,
                    view: self.source().task_view(task),
                    row,
                    session,
                    artifacts,
                    deps,
                    roster: self.agents.clone(),
                    history: self
                        .task_status
                        .iter()
                        .filter(|c| c.task_id == id)
                        .cloned()
                        .collect(),
                    runs: self
                        .sessions
                        .iter()
                        .filter(|s| s.task_id.as_ref() == Some(&id))
                        .cloned()
                        .collect(),
                }))
            }
            TaskCreate(new) => {
                check_row_open(self.row(&new.row_id)?)?;
                let ids = self.add_tasks(vec![new], now);
                Reply::Created {
                    id: ids.first().map(|i| i.0.clone()).unwrap_or_default(),
                }
            }
            TaskUpdate { id, patch } => {
                let i = self.task_index(&id)?;
                patch.apply(&mut self.tasks[i]);
                self.save_task(i);
                self.settle_all(now);
                Reply::Ok
            }
            TaskClose { id, resolution, .. } => {
                let task = self.task(&id)?.clone();
                // The engine may have closed it first, e.g. a Merge task when the merge lands.
                if task.status == TaskStatus::Closed {
                    return Ok(Reply::Ok);
                }
                self.move_task(
                    &id,
                    TaskStatus::Closed,
                    TransitionCause::Close { resolution },
                    now,
                )?;
                if matches!(task.kind, TaskKind::HumanReview | TaskKind::Signoff)
                    && resolution == Resolution::Done
                {
                    // "Approve all" on a Signoff accepts what I did not reject.
                    if task.kind == TaskKind::Signoff {
                        self.accept_all(&task.row_id, now);
                    }
                    self.mark_ready(&task.row_id);
                }
                Reply::Ok
            }
            TaskReopen { id, note } => {
                let note = note.filter(|n| !n.trim().is_empty());
                if note.is_some() && !pabrica_core::agent_reads(self.task(&id)?.kind) {
                    return Err(EngineError::new(
                        ErrorCode::Rule,
                        "no agent works on this task, so no one reads a note",
                    ));
                }
                self.move_task(&id, TaskStatus::Waiting, TransitionCause::Reopen, now)?;
                // Phases after a sent-back one run again, and Human review waits for them.
                if matches!(
                    self.task(&id)?.kind,
                    TaskKind::Develop
                        | TaskKind::Fix
                        | TaskKind::Review
                        | TaskKind::Test
                        | TaskKind::Validate
                ) {
                    self.requeue_after(&id, now);
                }
                // "Send back": the agent picks the work up again with my note.
                if let Some(n) = note {
                    if self.task(&id)?.is_assigned_to_me() {
                        let i = self.task_index(&id)?;
                        self.tasks[i].assignee = None;
                        self.save_task(i);
                    }
                    self.add_note(&id, format!("Sent back for more work: {n}"));
                }
                Reply::Ok
            }
            TaskComplete {
                id,
                summary,
                artifacts,
                verdict,
            } => {
                let task = self.task(&id)?.clone();
                if self.settle_comment(&task, &summary, verdict, now)? {
                    return Ok(Reply::Ok);
                }
                let done = TransitionCause::Close {
                    resolution: Resolution::Done,
                };
                // Check first: a refused report pushes nothing and adds no artifacts.
                transition(&task, TaskStatus::Closed, done.clone())?;
                let row_id = task.row_id.clone();
                // Every phase that may commit pushes, so the branch on origin stays current.
                let pushes =
                    pushes_after(task.kind) && self.row(&row_id).is_ok_and(|r| r.repo.is_some());
                if pushes && let Ok(row) = self.row(&row_id) {
                    self.out.effects.push(Effect::PushBranch(row.clone()));
                }
                self.resolve_thread_later(&task, &summary, pushes, now);
                let summary = NewArtifact {
                    row_id: None,
                    task_id: None,
                    kind: ArtifactKind::Summary,
                    title: "Summary".into(),
                    content_md: summary,
                    path: None,
                };
                // One copy per report: skip a Summary that repeats a named artifact, and
                // replace rather than add when the same report arrives again.
                // The text of a thread reply is always kept: it is the draft if the post fails.
                let repeats = self.thread_reply(&task, "").is_none()
                    && artifacts
                        .iter()
                        .any(|a| a.content_md.trim() == summary.content_md.trim());
                let answers = self.answer_follow_up(&id, &summary.content_md, now);
                let summary = (!repeats && !answers && !summary.content_md.trim().is_empty())
                    .then_some(summary);
                if task.kind == TaskKind::PrSummary
                    && let Some(s) = &summary
                {
                    self.fill_human_review(&row_id, &s.content_md);
                }
                for a in summary.into_iter().chain(artifacts) {
                    self.put_artifact(row_id.clone(), Some(id.clone()), a, now);
                }
                // A bug's plan and a work item draft wait for my pick before they count as done.
                let answered = answers.then_some(BlockReason::HumanReview);
                match self.review_before_close(&task).or(answered) {
                    Some(reason) => self.hold_for_me(&id, reason, now)?,
                    None => self.move_task(&id, TaskStatus::Closed, done, now)?,
                }
                Reply::Ok
            }
            TaskBlock {
                id,
                question,
                questions,
            } => {
                self.block_on_question(&id, question, questions, now)?;
                Reply::Ok
            }
            TaskFail { id, findings } => {
                self.fail_validation(&id, findings, now)?;
                Reply::Ok
            }
            TaskReply { id, text } => {
                self.reply(&id, text, now)?;
                Reply::Ok
            }
            TaskRetry { id, note, fresh } => {
                self.retry(&id, note, fresh, now)?;
                Reply::Ok
            }
            TaskSnooze { id, until } => {
                self.snooze_task(&id, until, now)?;
                Reply::Ok
            }
            TaskDropNote { id } => {
                self.drop_note(&id)?;
                Reply::Ok
            }
            TaskMove { id, to } => {
                self.move_by_me(&id, to, now)?;
                Reply::Ok
            }
            TaskAssign { id, agent } => {
                self.assign_task(&id, agent, now)?;
                self.settle_all(now);
                Reply::Ok
            }
            TaskTriage { id, fix, note } => {
                self.triage(&id, fix, note, now)?;
                self.settle_all(now);
                Reply::Ok
            }
            PlanApprove { id, note } => {
                if self.task(&id)?.kind != TaskKind::Plan {
                    return Err(EngineError::new(
                        ErrorCode::Rule,
                        "only a plan can be approved",
                    ));
                }
                self.triage(&id, true, note, now)?;
                self.settle_all(now);
                Reply::Ok
            }
            TaskStart { id } => {
                self.move_task(
                    &id,
                    TaskStatus::InProgress,
                    TransitionCause::Start { session: None },
                    now,
                )?;
                Reply::Ok
            }
            AgentList => Reply::Agents(self.agents.clone()),
            SessionList { task } => Reply::Sessions(
                self.sessions
                    .iter()
                    .filter(|s| task.is_none() || s.task_id == task)
                    .cloned()
                    .collect(),
            ),
            SessionPermission {
                id,
                request_id,
                allow,
                note,
            } => {
                self.permission(&id, request_id, allow, note, now)?;
                Reply::Ok
            }
            ArtifactAdd(a) => {
                let row_id = match (&a.row_id, &a.task_id) {
                    (Some(r), _) => {
                        self.row(r)?;
                        r.clone()
                    }
                    (None, Some(t)) => self.task(t)?.row_id.clone(),
                    (None, None) => {
                        return Err(EngineError::new(
                            ErrorCode::InvalidParams,
                            "artifact.add needs row or task_id",
                        ));
                    }
                };
                let task = a.task_id.clone();
                Reply::Created {
                    id: self.add_artifact(row_id, task, a, now).0,
                }
            }
            ArtifactList { row } => Reply::Artifacts(
                self.artifacts
                    .iter()
                    .filter(|a| a.row_id == row)
                    .cloned()
                    .collect(),
            ),
            DecisionAdd(d) => Reply::Created {
                id: self.add_decision(d, now)?.0,
            },
            DecisionList { row } => Reply::Decisions(
                self.decisions
                    .iter()
                    .filter(|d| d.row_id == row)
                    .cloned()
                    .collect(),
            ),
            DecisionReview { id, accept, note } => {
                self.review_decision(&id, accept, note, now)?;
                Reply::Ok
            }
            TodoList { filter } => Reply::Todos(self.todo_list(&filter)),
            TodoCreate(new) => {
                let id = TodoId::new();
                let order = self.todos.iter().map(|t| t.order).max().unwrap_or(0) + 1;
                for when in new.reminders {
                    self.add_reminder(&id, when);
                }
                self.todos.push(Todo {
                    id: id.clone(),
                    title: new.title,
                    body_md: new.body_md,
                    due_at: new.due_at,
                    done_at: None,
                    links: new.links,
                    order,
                    created_at: now,
                    updated_at: now,
                });
                self.save_todo(self.todos.len() - 1);
                Reply::Created { id: id.0 }
            }
            TodoUpdate { id, patch } => {
                let i = self.todo_index(&id)?;
                patch.apply(&mut self.todos[i]);
                self.todos[i].updated_at = now;
                self.save_todo(i);
                Reply::Ok
            }
            TodoDone { id, done } => {
                let i = self.todo_index(&id)?;
                self.todos[i].done_at = done.then_some(now);
                self.todos[i].updated_at = now;
                self.save_todo(i);
                if done {
                    self.resolve_notifications(&EntityRef::Todo(id), now);
                }
                Reply::Ok
            }
            TodoDelete { id } => {
                let i = self.todo_index(&id)?;
                let kept = trash::Kept::Todo(
                    Box::new(self.todos[i].clone()),
                    self.reminders
                        .iter()
                        .filter(|r| r.todo_id == id)
                        .cloned()
                        .collect(),
                );
                self.trash.put(Trashed::Todo { id: id.clone() }, kept, now);
                self.todos.retain(|t| t.id != id);
                let gone: Vec<ReminderId> = self
                    .reminders
                    .iter()
                    .filter(|r| r.todo_id == id)
                    .map(|r| r.id.clone())
                    .collect();
                self.reminders.retain(|r| r.todo_id != id);
                self.out
                    .changes
                    .extend(gone.into_iter().map(Change::DeleteReminder));
                self.out.changes.push(Change::DeleteTodo(id.clone()));
                self.out
                    .events
                    .push(Event::changed(Topic::Todo, vec![EntityRef::Todo(id)]));
                Reply::Ok
            }
            TodoPromote { id } => {
                let i = self.todo_index(&id)?;
                let mut new = NewRow::new(RowKind::Personal, self.todos[i].title.clone());
                new.body_md = self.todos[i].body_md.clone();
                let row = self.create_row(new, now);
                self.todos[i].links.push(EntityRef::Row(row.clone()));
                self.todos[i].updated_at = now;
                self.save_todo(i);
                Reply::RowCreated { id: row }
            }
            ReminderSet { todo, when } => {
                let due = self.todos[self.todo_index(&todo)?].due_at;
                pabrica_core::check_reminder(&when, due)?;
                let id = self.add_reminder(&todo, when);
                Reply::Created { id: id.0 }
            }
            ReminderSnooze { id, until } => {
                let r = self
                    .reminders
                    .iter_mut()
                    .find(|r| r.id == id)
                    .ok_or_else(|| EngineError::not_found(format!("reminder {id}")))?;
                r.fired_at = None;
                r.snoozed_until = Some(until);
                let (r, todo) = (r.clone(), r.todo_id.clone());
                self.out.changes.push(Change::Reminder(r));
                self.resolve_notifications(&EntityRef::Todo(todo.clone()), now);
                self.out
                    .events
                    .push(Event::changed(Topic::Todo, vec![EntityRef::Todo(todo)]));
                Reply::Ok
            }
            ReminderDelete { id } => {
                if let Some(r) = self.reminders.iter().find(|r| r.id == id) {
                    let kept = trash::Kept::Reminder(r.clone());
                    self.trash
                        .put(Trashed::Reminder { id: id.clone() }, kept, now);
                }
                self.reminders.retain(|r| r.id != id);
                self.out.changes.push(Change::DeleteReminder(id));
                self.out.events.push(Event::changed(Topic::Todo, vec![]));
                Reply::Ok
            }
            HistoryRecord { target } => {
                self.record_visit(target, now);
                Reply::Ok
            }
            HistoryList { filter } => {
                let mut list: Vec<HistoryEntry> = self
                    .history
                    .iter()
                    .filter(|h| filter.matches(h))
                    .cloned()
                    .collect();
                list.sort_by_key(|h| std::cmp::Reverse(h.visited_at));
                list.truncate(filter.limit as usize);
                Reply::History(list)
            }
            HistoryRecent { limit } => Reply::Recent(self.recent(limit)),
            HistoryPin { target, pinned } => {
                self.pinned.retain(|p| p != &target);
                if pinned {
                    self.pinned.push(target.clone());
                }
                let v = serde_json::to_value(&self.pinned).unwrap_or_default();
                self.kv(kv::PINNED, v);
                self.out
                    .events
                    .push(Event::changed(Topic::History, vec![target]));
                Reply::Ok
            }
            HistoryClear { before } => {
                let gone = self
                    .history
                    .iter()
                    .filter(|h| !self.pinned.contains(&h.target))
                    .filter(|h| before.is_none_or(|b| h.visited_at < b))
                    .cloned()
                    .collect();
                self.trash
                    .put(Trashed::History, trash::Kept::History(gone), now);
                self.clear_history(before);
                self.out.events.push(Event::changed(Topic::History, vec![]));
                Reply::Ok
            }
            IntegrationStatus => {
                let mut list: Vec<IntegrationHealth> = self.health.values().cloned().collect();
                list.sort_by(|a, b| a.id.cmp(&b.id));
                Reply::Integrations(list)
            }
            OrchestratorStatus => Reply::Orchestrator(self.orchestrator()),
            OrchestratorPause | OrchestratorResume => {
                self.paused = matches!(cmd, OrchestratorPause);
                self.kv(kv::PAUSED, self.paused.into());
                // Waiting cards say "Queue paused" while it is.
                self.out
                    .events
                    .push(Event::changed(Topic::Board, Vec::new()));
                Reply::Ok
            }
            NotificationList { unread_only, limit } => {
                let mut list: Vec<Notification> = self
                    .notifications
                    .iter()
                    // Off kinds never show; silent ones never count as unread.
                    .filter(|n| !self.prefs.channel(n.kind).off)
                    .filter(|n| !unread_only || n.read_at.is_none())
                    .filter(|n| !unread_only || !self.prefs.channel(n.kind).silent)
                    .cloned()
                    .collect();
                list.sort_by_key(|n| std::cmp::Reverse(n.created_at));
                list.truncate(limit as usize);
                Reply::Notifications(list)
            }
            NotificationRead { ids } => {
                for n in self
                    .notifications
                    .iter_mut()
                    .filter(|n| ids.contains(&n.id) && n.read_at.is_none())
                {
                    n.read_at = Some(now);
                    self.out.changes.push(Change::Notification(n.clone()));
                }
                self.out.events.push(Event::NotificationsChanged);
                Reply::Ok
            }
            NotificationDismiss { id } => {
                // Kept as read and resolved, so its cause never notifies again.
                if let Some(n) = self.notifications.iter_mut().find(|n| n.id == id) {
                    let kept = trash::Kept::Notification(Box::new(n.clone()));
                    self.trash
                        .put(Trashed::Notification { id: id.clone() }, kept, now);
                    n.read_at.get_or_insert(now);
                    n.resolved_at.get_or_insert(now);
                    self.out.changes.push(Change::Notification(n.clone()));
                }
                self.out.events.push(Event::NotificationsChanged);
                Reply::Ok
            }
            TrashRestore { item } => {
                let kept = self.trash.take(&item, now)?;
                self.restore(kept);
                Reply::Ok
            }
            TrashDrop { item } => {
                self.trash.drop_item(&item);
                Reply::Ok
            }
            NotificationSnooze { id, until } => {
                if let Some(n) = self.notifications.iter_mut().find(|n| n.id == id) {
                    n.read_at = Some(now);
                    self.out.changes.push(Change::Notification(n.clone()));
                }
                self.snoozed.insert(id, until);
                self.out.events.push(Event::NotificationsChanged);
                Reply::Ok
            }
            Notify {
                title,
                body,
                target,
            } => {
                let key = format!("custom:{}:{}", now.timestamp_micros(), title);
                let id = self.notify(
                    NotificationKind::Custom,
                    title,
                    body,
                    target.clone(),
                    target.into_iter().map(open_action).collect(),
                    key,
                    now,
                );
                Reply::Created {
                    id: id.map(|i| i.0).unwrap_or_default(),
                }
            }
            DndSet { until } => {
                self.dnd_until = until;
                self.kv(kv::DND, serde_json::to_value(until).unwrap_or_default());
                self.out.events.push(Event::NotificationsChanged);
                Reply::Ok
            }
            AppNavigate { route } => {
                self.out.events.push(Event::Navigate { route });
                Reply::Ok
            }
            LogsSetView(view) => {
                self.out.events.push(Event::LogsView {
                    view: Box::new(view),
                });
                Reply::Ok
            }
            DevopsShowPod {
                context,
                namespace,
                name,
            } => {
                self.out.events.push(Event::ShowPod {
                    context,
                    namespace,
                    name,
                });
                Reply::Ok
            }
            AppAction { name }
                if self
                    .action_names
                    .as_ref()
                    .is_some_and(|n| !n.contains(&name)) =>
            {
                return Err(EngineError::new(
                    ErrorCode::InvalidParams,
                    format!("no UI action named {name}; see the leader menu or the search list"),
                ));
            }
            AppSetActions { names } => {
                self.action_names = Some(names.into_iter().collect());
                Reply::Ok
            }
            AppAction { name } => {
                self.out.events.push(Event::Action { name });
                Reply::Ok
            }
            AppFocus => {
                self.out.events.push(Event::Focus);
                Reply::Ok
            }
            AppScreen => Reply::Screen(Box::new(
                self.screen
                    .clone()
                    .unwrap_or_else(|| ScreenContext::page_only(Page::Board)),
            )),
            AppScreenSet { context } => {
                self.screen = Some(context);
                Reply::Ok
            }
            AppBoardFilter => Reply::BoardFilter(self.board_filter.clone()),
            AppBoardFilterSet { filter } => {
                self.kv(
                    kv::BOARD_FILTER,
                    serde_json::to_value(&filter).unwrap_or_default(),
                );
                self.board_filter = filter;
                Reply::Ok
            }
            AppRepoRanking => Reply::RepoRanking(repo_ranking(&self.rows, now)),
            Version => Reply::Version(VersionInfo {
                version: env!("CARGO_PKG_VERSION").into(),
                protocol: PROTOCOL_VERSION,
            }),
            other => return Err(EngineError::unsupported(other.method())),
        })
    }
}
