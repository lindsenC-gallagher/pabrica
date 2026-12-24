use super::*;

/// How many calls may wait for my answer: of one client, and of all together, as each
/// `pabrica api` run is a client of its own.
const CARDS_PER_CLIENT: usize = 3;
const CARDS_IN_ALL: usize = 10;

impl Core {
    /// The demo window's commands (U6). Refused unless this engine runs the demo profile.
    pub(super) fn demo(&mut self, cmd: DemoCommand, now: Timestamp) -> Result<Reply, EngineError> {
        let Some(kit) = self.deps.demo.clone() else {
            return Err(EngineError::new(
                ErrorCode::Forbidden,
                "demo only works in the --demo profile",
            ));
        };
        match cmd {
            DemoCommand::Event { row, kind } => {
                let row = self.state.row(&row)?.clone();
                let target = match (&kind, &row.pr, &row.work_item) {
                    (EventKind::WorkItemChanged { .. }, _, Some(wi)) | (_, None, Some(wi)) => {
                        EntityRef::WorkItem(wi.clone())
                    }
                    (_, Some(pr), _) => EntityRef::Pr(pr.clone()),
                    _ => {
                        return Err(EngineError::new(
                            ErrorCode::InvalidParams,
                            format!("\"{}\" has no PR or work item", row.title),
                        ));
                    }
                };
                let provider = match &target {
                    EntityRef::WorkItem(wi) => wi.provider.clone(),
                    EntityRef::Pr(pr) => pr.provider.clone(),
                    _ => unreachable!("the target is a PR or a work item"),
                };
                // The demo has no accounts, so it says who "me" is, as a provider would.
                if !self.knows_me_on(&provider) {
                    self.internal(Internal::Identity(Identity {
                        provider,
                        login: crate::sim::DEMO_LOGIN.into(),
                        display_name: Some("Me (demo)".into()),
                    }));
                }
                self.integration(vec![IntegrationEvent::new(target, kind, now)]);
                Ok(Reply::Ok)
            }
            DemoCommand::Agents { simulated } => {
                kit.agents.set_simulated(simulated);
                Ok(Reply::Ok)
            }
            DemoCommand::Agent { task, act } => kit
                .agents
                .act(&task, act)
                .map(|()| Reply::Ok)
                .map_err(|e| EngineError::new(ErrorCode::NotFound, e)),
            DemoCommand::AutoPlay { secs } => {
                kit.agents.set_autoplay(secs);
                self.state.kv(crate::state::kv::DEMO, kit.kept());
                Ok(Reply::Ok)
            }
            // The loop schedules after every command, so this one only has to arrive.
            DemoCommand::Tick => {
                self.on_tick(now);
                Ok(Reply::Ok)
            }
            DemoCommand::FireDue => {
                if let Some(at) = self.next_due(now) {
                    kit.clock.jump_to(at + chrono::Duration::seconds(1));
                    self.state.kv(crate::state::kv::DEMO, kit.kept());
                }
                Ok(Reply::Ok)
            }
            DemoCommand::Status => Ok(Reply::Demo(Box::new(self.demo_status(&kit)))),
            DemoCommand::Incident { incident } => {
                self.state.on_incidents(vec![*incident], false, now);
                Ok(Reply::Ok)
            }
            DemoCommand::Limits { limits } => {
                self.state.claude_limits.merge(limits, now);
                Ok(Reply::Ok)
            }
        }
    }

    /// The next reminder, snoozed task or snoozed notification after `now`.
    pub(super) fn next_due(&self, now: Timestamp) -> Option<Timestamp> {
        let s = &self.state;
        let reminders = s
            .reminders
            .iter()
            .filter(|r| r.fired_at.is_none())
            .filter_map(|r| {
                r.snoozed_until.or(match r.when {
                    ReminderWhen::At { at } => Some(at),
                    ReminderWhen::BeforeDue { minutes } => {
                        let todo = s.todos.iter().find(|t| t.id == r.todo_id)?;
                        Some(todo.due_at? - chrono::Duration::minutes(minutes.into()))
                    }
                })
            });
        s.task_snoozes
            .values()
            .chain(s.snoozed.values())
            .copied()
            .chain(reminders)
            .filter(|t| *t > now)
            .min()
    }

    pub(super) fn demo_status(&self, kit: &crate::sim::DemoKit) -> DemoStatus {
        let o = self.state.orchestrator();
        let running = self
            .state
            .live
            .iter()
            .filter_map(|id| self.state.session(id))
            .filter_map(|s| {
                let task = self.state.task(s.task_id.as_ref()?).ok()?;
                let agent = self.state.agents.iter().find(|a| a.id == s.agent_id);
                Some(DemoRunning {
                    agent: agent.map_or_else(|| s.agent_id.0.clone(), |a| a.name.clone()),
                    task: task.id.clone(),
                    task_title: task.title.clone(),
                    row_title: self
                        .state
                        .row(&task.row_id)
                        .map(|r| r.title.clone())
                        .unwrap_or_default(),
                    simulated: kit.agents.runs(&task.id),
                })
            })
            .collect();
        DemoStatus {
            simulated: kit.agents.simulated(),
            autoplay_secs: kit.agents.autoplay(),
            clock_offset_secs: kit.clock.offset().num_seconds(),
            paused: o.paused,
            max_parallel_agents: o.max_parallel_agents,
            running,
        }
    }

    /// Why a socket client may not send `command`, if it may not (review finding 3).
    pub(super) fn ui_only(&self, command: &Command) -> Option<String> {
        if command.ui_only() {
            return Some(format!(
                "{} only works from the pabrica window, not the API",
                command.method()
            ));
        }
        if let Command::AppAction { name } = command
            && !pabrica_core::socket_action(name)
        {
            return Some(format!(
                "app.action {name} is not open to the API; call the API method it uses instead, or do it in the window"
            ));
        }
        if let Command::AppAction { name } = command
            && name == "pabrica::Quit"
            && let Some(s) = &self.state.screen
            && !s.unsaved.is_empty()
        {
            return Some(format!(
                "pabrica has unsaved text and stays open: {}. Save it in the window first; the API cannot drop it",
                s.unsaved.join(", ")
            ));
        }
        // Typing into a local shell runs anything: the window only (the user's ask, 2026-12-20).
        if let Command::TerminalInput { id, .. }
        | Command::TerminalResize { id, .. }
        | Command::TerminalClose { id } = command
            && self.terminals.get(id).is_some_and(|t| t.local)
        {
            return Some(format!(
                "{} on a local terminal only works from the pabrica window",
                command.method()
            ));
        }
        let task = match command {
            Command::TaskClose { id, .. }
            | Command::TaskComplete { id, .. }
            | Command::TaskUpdate { id, .. }
            | Command::TaskReopen { id, .. }
            | Command::TaskSnooze { id, .. }
            | Command::TaskAssign { id, .. }
            | Command::TaskMove { id, .. }
            | Command::TaskTriage { id, .. } => self.state.task(id).ok()?,
            _ => return None,
        };
        matches!(
            task.kind,
            TaskKind::HumanReview | TaskKind::Signoff | TaskKind::Merge
        )
        .then(|| {
            format!(
                "{} on a {} task only works from the pabrica window",
                command.method(),
                task.kind.label()
            )
        })
    }

    /// Terminal bytes go to the window and to the session the terminal belongs to, never to a
    /// plain client or another session (security review 2026-12-21).
    fn foreign_terminal(&self, session: Option<&SessionId>, topics: &Topics) -> Option<String> {
        topics.0.iter().find_map(|t| match t {
            Topic::Terminal(id)
                if session.is_none()
                    || self.terminals.get(id).and_then(|t| t.session.as_ref()) != session =>
            {
                Some(format!(
                    "terminal {} output only goes to the pabrica window",
                    id.0
                ))
            }
            _ => None,
        })
    }

    /// Why a caller outside the window may not send `command`: it would end a session I have. Its
    /// own Claude may still report on the task.
    fn takes_mine(&self, caller: Option<&SessionId>, command: &Command) -> Option<String> {
        let (task, row, reports) = match command {
            Command::TaskMove { id, .. }
            | Command::TaskClose { id, .. }
            | Command::TaskAssign { id, .. } => (Some(id), None, false),
            Command::TaskUpdate { id, patch } if patch.assignee.is_some() => {
                (Some(id), None, false)
            }
            Command::TaskComplete { id, .. }
            | Command::TaskBlock { id, .. }
            | Command::TaskFail { id, .. } => (Some(id), None, true),
            Command::RowClose { id } => (None, Some(id), false),
            _ => return None,
        };
        let mine = (self.state.sessions.iter())
            .filter(|s| s.state == SessionState::Interactive)
            .filter(|s| !(reports && caller == Some(&s.id)))
            .filter_map(|s| self.state.task(s.task_id.as_ref()?).ok())
            .find(|t| Some(&t.id) == task || Some(&t.row_id) == row)?;
        Some(format!(
            "the user has the session of \"{}\" open in a terminal, so {} waits until they hand it back",
            mine.title,
            command.method()
        ))
    }

    /// Why an agent session may not send `command`: a write about another task or row (review 2, finding 2).
    pub(super) fn foreign(&self, session: Option<&SessionId>, command: &Command) -> Option<String> {
        let task = session
            .and_then(|s| self.state.session(s))
            .and_then(|s| s.task_id.as_ref())
            .and_then(|t| self.state.task(t).ok())?;
        let params = serde_json::to_value(command).ok()?.get("params").cloned();
        let own = params.is_none_or(|p| crate::events::own_target(&p, task));
        let method = command.method();
        if agent_may_not(command) {
            return Some(format!("{method} does not work from an agent session"));
        }
        if !command.writes()
            && let Ok(row) = self.state.row(&task.row_id)
            && self.state.untrusted(row)
            && !crate::events::untrusted_read_ok(command, task, row)
        {
            return Some(format!(
                "{method} does not work from a review of someone else's code"
            ));
        }
        (command.writes() && !own).then(|| {
            format!(
                "{} from an agent session may only touch its own task {}",
                command.method(),
                task.id
            )
        })
    }

    /// `decision.add` from a task session defaults `made_by` and `task_id` to that session's.
    /// A task an agent session creates is the agent's, and waits for the agent's own task, so a
    /// Prompt row's planner finishes creating tasks before any of them starts.
    pub(super) fn decision_defaults(
        &self,
        command: Command,
        session: Option<&SessionId>,
    ) -> Command {
        let s = session.and_then(|s| self.state.session(s));
        let command = match command {
            Command::TaskCreate(mut t) if session.is_some() => {
                // A session's task is always the agent's: an Event origin would reply on a thread (S7).
                t.origin = TaskOrigin::Agent;
                if let Some(own) = s.and_then(|s| s.task_id.clone())
                    && !t.depends_on.contains(&own)
                {
                    t.depends_on.push(own);
                }
                Command::TaskCreate(t)
            }
            c => c,
        };
        let Command::DecisionAdd(mut d) = command else {
            return command;
        };
        if let Some(s) = s {
            d.made_by.get_or_insert_with(|| s.agent_id.clone());
            if d.task_id.is_none() {
                d.task_id = s.task_id.clone();
            }
        }
        Command::DecisionAdd(d)
    }

    /// Answers one request and logs it with who sent it. Logging never changes the answer.
    pub(super) async fn command(&mut self, mut env: Envelope) {
        // A bad token is refused below; it must not grow the log (security review 2026-12-21).
        if self
            .state
            .claimed_session(env.session.as_ref(), env.token.as_deref())
            .is_err()
        {
            return self.command_checked(env).await;
        }
        let actor = self.actor_of(&env);
        if let Command::ActionsRecordMany { items } = &env.command {
            let now = self.now();
            for i in items {
                self.log.record(crate::actions::item(i, actor.clone(), now));
            }
        }
        let Some(draft) = crate::actions::draft(&env.command, actor, self.now()) else {
            return self.command_checked(env).await;
        };
        if crate::actions::COUNTED.contains(&draft.name.as_str()) {
            let bytes = match &env.command {
                Command::TerminalInput { bytes, .. } => bytes.len() as u64,
                Command::LspChange { text, .. } => text.len() as u64,
                _ => 0,
            };
            self.log
                .count(draft, bytes, crate::action_sink::COUNT_WINDOW);
            return self.command_checked(env).await;
        }
        let (tx, rx) = flume::bounded(1);
        let reply = std::mem::replace(&mut env.reply, tx);
        self.command_checked(env).await;
        match rx.try_recv() {
            Ok(r) => {
                let a = crate::actions::finish(draft, &r);
                self.log.record(a);
                let _ = reply.send(r);
            }
            // Answered later (a confirm, a shell, a clone): log it when the answer comes.
            Err(_) => {
                let internal = self.tx.clone();
                tokio::spawn(async move {
                    let r = rx
                        .recv_async()
                        .await
                        .unwrap_or_else(|_| Err(EngineError::new(ErrorCode::Stopped, "no answer")));
                    let _ = internal.send(Internal::Action(crate::actions::finish(draft, &r)));
                    let _ = reply.send(r);
                });
            }
        }
    }

    /// Who sent `env`: me in the window, an agent or chat by its session, or an API client.
    pub(super) fn actor_of(&self, env: &Envelope) -> Actor {
        let claimed = self
            .state
            .claimed_session(env.session.as_ref(), env.token.as_deref());
        match (claimed, env.origin) {
            (Ok(Some(s)), _) => match self.chats.by_session(&s) {
                Some(chat) => Actor::AskClaude { chat },
                None => Actor::Agent {
                    agent: self
                        .state
                        .session(&s)
                        .map(|x| x.agent_id.clone())
                        .unwrap_or_else(|| AgentId("unknown".into())),
                    session: s,
                },
            },
            (Ok(None), Origin::Ui) => Actor::Me,
            _ => Actor::Api {
                connection: env.connection,
            },
        }
    }

    pub(super) async fn command_checked(&mut self, env: Envelope) {
        let Envelope {
            command,
            origin,
            session,
            token,
            connection,
            reply,
        } = env;
        let session = match self
            .state
            .claimed_session(session.as_ref(), token.as_deref())
        {
            Ok(s) => s,
            Err(why) => {
                let _ = reply.send(Err(EngineError::new(ErrorCode::Forbidden, why)));
                return;
            }
        };
        let typed = session.is_some().then(|| serde_json::to_value(&command));
        // `R7`/`T42` become full ids once, here, before any check reads them.
        let command = match self
            .state
            .resolve_short_refs(command)
            .and_then(|c| pabrica_core::check_params(&c).map(|()| c))
        {
            Ok(c) => c,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let refused = (origin == Origin::Socket && !socket_acts_as_window())
            .then(|| self.ui_only(&command))
            .flatten()
            .or_else(|| self.foreign(session.as_ref(), &command))
            .or_else(|| {
                let window = origin == Origin::Ui || socket_acts_as_window();
                (session.is_some() || !window)
                    .then(|| self.takes_mine(session.as_ref(), &command))?
            })
            .or_else(|| {
                // Images are fetched with my token: never for an agent or a chat (review 3, finding 4).
                (session.is_some() && matches!(command, Command::ImageGet { .. }))
                    .then(|| "image.get does not work from an agent session or a chat".to_owned())
            })
            .or_else(|| {
                let s = session.as_ref()?;
                let typed = typed.and_then(Result::ok);
                if self.chats.by_session(s).is_some()
                    && let Some(why) = self.no_plan(&command)
                {
                    return Some(why.to_owned());
                }
                let must_ask = self.state.chat_asks(&command);
                self.chats.refuses(s, &command, typed, must_ask)
            })
            .or_else(|| {
                // Only I switch YOLO on or off, never an agent or a chat (U9).
                let sets = match &command {
                    Command::RowUpdate { patch, .. } => patch.yolo.is_some(),
                    Command::RowCreate(new) => new.yolo,
                    _ => false,
                };
                (session.is_some() && sets)
                    .then(|| "an agent session may not switch YOLO mode".to_owned())
            })
            .or_else(|| {
                let swaps = self.state.swaps_reply(&command, session.as_ref());
                swaps.then(|| "the reply waits for the user, who posts it or sends it back".into())
            })
            .or_else(|| match &command {
                Command::TaskCreate(t) if session.is_some() => session_may_not_create(t),
                Command::EventsSubscribe { topics }
                    if origin == Origin::Socket && !socket_acts_as_window() =>
                {
                    self.foreign_terminal(session.as_ref(), topics)
                }
                _ => None,
            });
        if let Some(why) = refused {
            let _ = reply.send(Err(EngineError::new(ErrorCode::Forbidden, why)));
            return;
        }
        let mut command = self.decision_defaults(command, session.as_ref());
        let now = self.now();
        let outside = origin == Origin::Socket && !socket_acts_as_window() && session.is_none();
        // The todo at the cursor may be another one by the time I answer.
        if outside
            && let Command::AppAction { name } = &command
            && name == "todo::Promote"
        {
            let focus = self.state.screen.as_ref().and_then(|s| s.focus.clone());
            let Some(EntityRef::Todo(id)) = focus else {
                let why = "no todo is selected in the window; call todo.promote with its id";
                let _ = reply.send(Err(EngineError::new(ErrorCode::Rule, why)));
                return;
            };
            command = Command::TodoPromote { id };
        }
        let sends = self.state.host_write(&command);
        // I pressed a button of the browser extension, whose endpoint checked the call.
        let button = connection.is_some_and(|c| c >= pabrica_core::FROM_EXTENSION)
            && sends.is_none()
            && super::outside::extension_button(&command);
        let each_time =
            sends.is_some_and(|(_, as_me)| as_me) || super::outside::asks_each_time(&command);
        // A socket client without a session token may be an agent's escaped child (WMI, Task
        // Scheduler, COM), so trust-sensitive writes wait for my OK in the window (DECISIONS C7).
        if outside
            && !button
            // It asks with the whole plan.
            && !matches!(command, Command::WorkItemChange { .. })
            && let Some(what) = self.needs_approval(&command)
            && (each_time
                || !connection.is_some_and(|c| self.allowed.get(&c).is_some_and(|t| *t > now)))
        {
            let all = self.approvals.values();
            let mine = all.filter(|a| a.connection == connection).count();
            if mine >= CARDS_PER_CLIENT || self.approvals.len() >= CARDS_IN_ALL {
                let why = "too many calls wait for the user already; wait for an answer first";
                let _ = reply.send(Err(EngineError::new(ErrorCode::Rule, why)));
                return;
            }
            let per_connection = connection.is_some() && !each_time;
            // What I read on the card is what goes out, even if the draft changes meanwhile.
            let reply_text = self.state.posts_reply(&command);
            if let Command::TaskTriage { note, .. } = &mut command
                && reply_text.is_some()
            {
                *note = reply_text;
            }
            let id = NotificationId::new().0;
            self.bus.publish(Event::ConfirmRequest {
                id: id.clone(),
                title: format!("An API client wants to {what}"),
                command: Box::new(command.clone()),
                per_connection,
                mine: false,
            });
            self.approvals.insert(
                id,
                Approval {
                    command,
                    connection,
                    reply,
                    asked: now,
                    what,
                },
            );
            return;
        }
        // The window asked me before it sent one of these.
        self.state.may_close = origin == Origin::Ui
            && session.is_none()
            && matches!(
                command,
                Command::TaskMove { .. } | Command::TaskClose { .. } | Command::RowClose { .. }
            );
        let mine = origin == Origin::Ui && session.is_none();
        let chat = session.as_ref().and_then(|s| self.chats.by_session(s));
        self.from_chat = chat.is_some();
        match command {
            Command::PrMerge { pr, method } => self.ask_merge(pr, method, mine, reply),
            Command::WorkItemChange { items } => self.change_work_items(items, chat, mine, reply),
            command => self.execute(command, reply).await,
        }
        self.from_chat = false;
        self.state.may_close = false;
    }

    /// Why a chat may not make this call: it can write to TFS with no plan for me to read.
    fn no_plan(&self, command: &Command) -> Option<&'static str> {
        let writes = match command {
            Command::WorkItemFix { .. } => true,
            Command::TaskTriage { id, fix: true, .. } => {
                (self.state.task(id)).is_ok_and(|t| t.kind == TaskKind::FillTfs)
            }
            Command::TerminalInput { bytes, .. } => {
                let hosts = crate::tfs_routes::hosts(&self.deps.config.current());
                crate::tfs_routes::names_tfs(&String::from_utf8_lossy(bytes), &hosts)
            }
            _ => false,
        };
        writes.then_some(crate::tfs_routes::USE_PLAN)
    }

    /// What a permission request of a chat gets, before any card. `call` is its `pabrica api` call.
    pub(super) fn chat_ruling(
        &self,
        call: Option<(String, serde_json::Value)>,
        tool: &str,
        input: &serde_json::Value,
    ) -> crate::tfs_routes::Ruling {
        use crate::tfs_routes::{self, Ruling};
        let Some((method, params)) = call else {
            let cwd = self.deps.options.data_dir.join("chat");
            let hosts = tfs_routes::hosts(&self.deps.config.current());
            let ruling = tfs_routes::rule(tool, input, &cwd, &hosts);
            let clones = crate::clones::list(&self.deps.config.current());
            return match ruling {
                Ruling::Usual if crate::clones::allows(tool, input, &clones) => Ruling::Allow,
                r => r,
            };
        };
        let c = Command::from_method(&method, params).ok();
        let c = c.and_then(|c| self.state.resolve_short_refs(c).ok());
        c.and_then(|c| self.no_plan(&c))
            .map_or(Ruling::Usual, Ruling::Refuse)
    }

    /// Runs the commands I allowed since the last message.
    pub(super) async fn run_approved(&mut self) {
        for (command, reply, what) in std::mem::take(&mut self.approved) {
            let refused = self.ui_only(&command);
            if let Some(why) = refused.or_else(|| self.takes_mine(None, &command)) {
                let _ = reply.send(Err(EngineError::new(ErrorCode::Forbidden, why)));
                continue;
            }
            if self.needs_approval(&command).as_ref() != Some(&what) {
                let why = "what this would do changed after the user read the card; ask again";
                let _ = reply.send(Err(EngineError::new(ErrorCode::Conflict, why)));
                continue;
            }
            self.execute(command, reply).await;
        }
    }

    /// What a call from a socket client without a token would do, when it needs my OK: every call
    /// that is not harmless, and any write to a task or row a running agent session owns.
    pub(super) fn needs_approval(&self, command: &Command) -> Option<String> {
        let method = command.method();
        let params = serde_json::to_value(command)
            .ok()
            .and_then(|v| v.get("params").cloned())
            .unwrap_or_default();
        let s = |k: &str| params.get(k).and_then(serde_json::Value::as_str);
        if method.starts_with("secret.") && command.writes() {
            let what = if method == "secret.delete" {
                "delete a stored secret"
            } else {
                "store a secret"
            };
            return Some(format!(
                "{what}\n{}",
                super::outside::quote(s("key").unwrap_or(""))
            ));
        }
        // Every key, so a harmful one cannot hide past a cut (security review 2026-12-21).
        if let Command::ConfigPatch { patch } = command {
            let now = serde_json::to_value(&*self.deps.config.current()).unwrap_or_default();
            let lines = pabrica_core::actions::setting_changes(&now, patch);
            return Some(format!("change your settings\n{}", lines.join("\n")));
        }
        let sends = self.state.host_write(command);
        if let Some((what, true)) = sends {
            return Some(what);
        }
        if command.access() == Access::Confirm {
            let mut p = pabrica_core::actions::shown_params(&params);
            if method == "terminal.input" {
                p = "(keystrokes)".into();
            }
            return Some(format!("run a command\n{p}"));
        }
        let task = s("task_id").or_else(|| method.starts_with("task.").then(|| s("id")).flatten());
        let row = s("row_id").or_else(|| method.starts_with("row.").then(|| s("id")).flatten());
        let owned = self
            .state
            .live
            .iter()
            .filter_map(|id| self.state.session(id)?.task_id.as_ref())
            .filter_map(|t| self.state.task(t).ok())
            .find(|t| task == Some(t.id.0.as_str()) || row == Some(t.row_id.0.as_str()));
        let owned = owned.filter(|_| command.writes() && !super::outside::stops_work(command));
        if owned.is_none() && sends.is_none() && super::outside::harmless(command) {
            return None;
        }
        // One card for one call, so it says all that follows.
        let mut card = self.state.outcome(command);
        if let Some((what, _)) = sends {
            card += &format!("\nIt also wants to {what}");
        }
        if owned.is_some() {
            card += "\nAn agent is working on it now.";
        }
        Some(card)
    }
}
