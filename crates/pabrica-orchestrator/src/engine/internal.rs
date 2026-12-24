use super::*;

impl Core {
    pub(super) fn internal(&mut self, m: Internal) {
        let now = self.now();
        if let Some(a) = internal_record(&m, now) {
            self.log.record(a);
        }
        match m {
            Internal::Launched {
                session,
                workspace,
                handle,
                effort,
            } => {
                if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session) {
                    s.effort = effort;
                }
                self.launched(session, workspace, handle, now)
            }
            Internal::LaunchFailed { session, error } => {
                self.state.session_failed(&session, error, now);
            }
            // An older process of a resumed session: forget only that process (review 3, finding 6).
            Internal::Agent {
                session,
                epoch,
                pid,
                event,
            } if self.launches.get(&session) != Some(&epoch) => {
                if matches!(event, AgentEvent::Exited { .. }) {
                    forget_process(&session, pid);
                }
            }
            Internal::Gone {
                session,
                epoch,
                pid,
            } if self.launches.get(&session) != Some(&epoch) => forget_process(&session, pid),
            // A finished task's process is gone: its slot is free.
            Internal::Agent {
                session,
                pid,
                event: AgentEvent::Exited { .. },
                ..
            }
            | Internal::Gone { session, pid, .. }
                if self.state.finishing.remove(&session) =>
            {
                self.controls.remove(&session);
                forget_process(&session, pid);
                self.state.revoke_token(&session);
            }
            // The stopped headless process of a session the human took over.
            Internal::Agent { session, pid, .. } | Internal::Gone { session, pid, .. }
                if self.state.is_interactive(&session) =>
            {
                self.controls.remove(&session);
                forget_process(&session, pid);
            }
            Internal::Agent {
                session,
                pid,
                event,
                ..
            } => {
                if matches!(event, AgentEvent::Exited { .. }) {
                    self.controls.remove(&session);
                    forget_process(&session, pid);
                    self.state.revoke_token(&session);
                }
                let event = self.hide_verify_secrets(&session, event);
                if let AgentEvent::ToolUse { name, summary } = &event
                    && let Some(s) = self.state.session(&session)
                {
                    let actor = Actor::Agent {
                        agent: s.agent_id.clone(),
                        session: session.clone(),
                    };
                    let task = s.task_id.as_ref().map(|t| t.0.clone());
                    let a = crate::actions::tool_call(actor, task, name, summary, now);
                    self.state.out.changes.push(Change::Action(a));
                }
                self.state.on_agent_event(&session, event, now);
            }
            Internal::Gone { session, pid, .. } => {
                self.controls.remove(&session);
                forget_process(&session, pid);
                self.state.revoke_token(&session);
                self.state.session_gone(&session, None, now);
            }
            Internal::Integration(evs) => self.integration(evs),
            Internal::PolledPrs(all) => {
                for (asked, s) in all {
                    self.state.on_pr_polled(s, asked, now);
                }
            }
            // A poll that finished as its provider was stopped is stale.
            Internal::PollStarted(id, round) if self.providers.contains_key(&id) => {
                self.set_activity(poll_key(&id), Some(poll_label(&id, &round)));
            }
            Internal::PollStarted(..) => {}
            Internal::Polled(h) if !self.providers.contains_key(&h.id) => {
                self.set_activity(poll_key(&h.id), None)
            }
            Internal::Polled(mut h) => {
                self.set_activity(poll_key(&h.id), None);
                h.identity = self
                    .state
                    .identities
                    .iter()
                    .find(|i| i.provider == h.id)
                    .map(|i| i.login.clone());
                if h.identity.is_none()
                    && let Some(p) = self.provider(&h.id)
                {
                    // The start-up fetch may have failed while polls now work.
                    self.fetch_identity(p);
                }
                self.state.on_polled(h, now);
            }
            Internal::Identity(me) => {
                self.state.identities.retain(|i| i.provider != me.provider);
                if let Some(h) = self.state.health.get_mut(&me.provider) {
                    h.identity = Some(me.login.clone());
                }
                self.state.identities.push(me);
                let held = std::mem::take(&mut self.held);
                self.integration(held);
            }
            Internal::PrDetail(d) => {
                self.loaded(EntityRef::Pr(d.snapshot.pr.clone()), now);
                self.state.on_pr_detail(*d, now)
            }
            Internal::WorkItemDetail(d) => {
                self.loaded(EntityRef::WorkItem(d.snapshot.wi.clone()), now);
                self.state.on_work_item_detail(*d)
            }
            Internal::CacheServed { target, fetched_at } => {
                self.revalidate(target, fetched_at, now)
            }
            Internal::Revalidated(target) => {
                self.revalidating.remove(&target);
                if let Some(id) = provider_of(&target).cloned() {
                    self.refresh_activity(&id);
                }
            }
            Internal::MarkReadyFailed { pr, error, notify } => {
                self.state.mark_ready_failed(&pr, error, notify, now);
            }
            Internal::MarkedReady(pr) => self.state.on_pr_ready(&pr, now),
            Internal::MergeChecked(m) => {
                let (ask, read) = *m;
                self.merge_checked(ask, read, now)
            }
            Internal::PlanRead(m) => {
                let (ask, read) = *m;
                self.plan_read(ask, read, now)
            }
            Internal::MergeQueued(pr) => self.state.on_merge_queued(&pr, now),
            Internal::PrRaised { task, result } => self.state.on_pr_raised(&task, result, now),
            Internal::ReplyPosted { task, reply } => self.state.on_reply_posted(&task, reply, now),
            Internal::WorkItemWritten { task, wi, result } => {
                self.state.on_work_item_written(&task, wi, result, now)
            }
            Internal::Pushed { row, result } => self.state.on_push(&row, result, now),
            Internal::WorkspaceLeft(row) => {
                self.state.workspace_left(&row);
            }
            Internal::WorkspaceBack(row) => {
                self.state.removing.remove(&row);
            }
            Internal::WorkspaceStuck { row, why } => self.state.workspace_stuck(&row, why, now),
            Internal::WorkspaceKept { row, path, why } => {
                self.state.workspace_left(&row.id);
                self.state.notify(
                    NotificationKind::RowClosed,
                    format!("Kept the folder of {}: {why}", row.title),
                    format!("Nothing was deleted. Save or push the work in {path}, then delete the folder."),
                    Some(EntityRef::Row(row.id.clone())),
                    vec![crate::state::open_action(EntityRef::Row(row.id.clone()))],
                    format!("kept:{}", row.id),
                    now,
                );
            }
            Internal::ShellReady {
                row,
                workspace,
                size,
                reply,
            } => {
                self.state.terminal_opened(&row);
                let r = workspace
                    .map_err(|e| EngineError::new(ErrorCode::Internal, e))
                    .and_then(|(ws, container)| {
                        let mut spec = PtySpec::shell(ws.path, size);
                        spec.env = vec![("PABRICA_ROW_ID".into(), row.to_string())];
                        spec.env.extend(ws.env);
                        spec.env.extend(container_api_env());
                        if let Some(c) = &container {
                            spec = spec.in_container(c, "bash");
                        }
                        self.start_terminal(spec, None, Some(row))
                    });
                let _ = reply.send(r);
            }
            Internal::TakeOverReady {
                session,
                container,
                size,
                reply,
            } => {
                if let Some(row) = self.state.row_of_session(&session) {
                    self.state.terminal_opened(&row);
                }
                let r = match container {
                    Ok(c) => self.open_session_terminal(session, size, Some(c), now),
                    // The session is still with who had it. Docker may not be up yet at sign-in.
                    Err(e) => Err(EngineError::new(ErrorCode::Internal, e)),
                };
                let _ = reply.send(r);
            }
            Internal::Usage(u) => crate::usage::record(&mut self.state, &self.chats, u, now),
            Internal::Action(a) => self.log.record(a),
            Internal::Limits(l) => self.state.claude_limits.merge(l, now),
            Internal::TerminalGone(id) => {
                // A quit closes every terminal; the sessions are still mine at the next start.
                let term = self.terminals.remove(&id);
                self.state.terms.remove(&id);
                if let Some((s, asked)) = term.and_then(|t| Some((t.session?, t.asked)))
                    && !self.bus.is_stopping()
                {
                    if asked {
                        self.state.hand_back(&s, now);
                    } else if self.state.is_interactive(&s) {
                        let wait = chrono::Duration::seconds(crate::state::RETRY_DELAY_SECS);
                        self.state.gone_at.insert(s.clone(), now + wait);
                        self.ended.insert(id, s);
                    }
                }
            }
            Internal::ChatLaunched {
                chat,
                epoch,
                handle,
            } => self.chat_launched(chat, epoch, handle),
            Internal::ChatLaunchFailed { chat, epoch, error } => {
                self.chats.launch_failed(&chat, epoch, error, now);
            }
            Internal::ChatEvent { chat, epoch, event } => {
                self.chats.fresh_at = self.state.context_policy.fresh_at;
                let cfg = self.deps.config.current();
                let model = crate::chat::chat_model(&cfg.agents.chat_model);
                let effort = cfg.agents.chat_effort.map(|e| e.as_str().to_owned());
                self.chats.footer = ai_footer(&model, effort.as_deref());
                if let AgentEvent::ToolUse { name, summary } = &event {
                    let actor = Actor::AskClaude { chat: chat.clone() };
                    let a = crate::actions::tool_call(actor, None, name, summary, now);
                    self.state.out.changes.push(Change::Action(a));
                }
                if let AgentEvent::PermissionRequest {
                    request_id,
                    tool,
                    input,
                } = &event
                {
                    let command = input.get("command").and_then(serde_json::Value::as_str);
                    let call = crate::chat::chat_call(tool, command.unwrap_or_default());
                    if let Some((m, p)) = &call
                        && m == "workitem.change"
                    {
                        if self.chats.is_current(&chat, epoch) {
                            self.plan_for_chat(chat, request_id.clone(), p);
                        }
                        return;
                    }
                    self.chats.must_ask = call
                        .as_ref()
                        .is_some_and(|(m, p)| self.state.chat_asks_api(m, p.clone()));
                    self.chats.ruling = self.chat_ruling(call, tool, input);
                }
                self.chats.on_event(&chat, epoch, event, now)
            }
            Internal::CardPosted {
                chat,
                message,
                proposal,
                action,
                result,
                refresh,
            } => {
                if result.is_ok()
                    && let Some(pr) = refresh
                {
                    self.refresh_pr(pr);
                }
                // Nobody clicked Post on an answer to my `@claude`, so say how it went.
                if let ProposedAction::Reply {
                    thread_id: Some(_), ..
                } = &action
                    && let Some(target @ EntityRef::WorkItem(wi)) = &self.chats.subject(&chat)
                {
                    let title = self.state.title_of(target);
                    let (title, body) = match &result {
                        Ok(()) => (
                            format!("Claude answered your comment on {title}"),
                            crate::state::first_line(action.body()),
                        ),
                        Err(e) => (
                            format!("Claude's answer on {title} was not posted"),
                            e.clone(),
                        ),
                    };
                    self.state.notify(
                        NotificationKind::ClaudeAnswered,
                        title,
                        body,
                        Some(target.clone()),
                        vec![crate::state::open_action(target.clone())],
                        format!("mention:{message}:{}", now.timestamp_micros()),
                        now,
                    );
                    if result.is_ok() {
                        self.effect(crate::state::Effect::FetchWorkItem(wi.clone()));
                    }
                }
                self.chats
                    .posted(&chat, &message, &proposal, action, result);
            }
            Internal::Incidents(polled) => {
                if self.pagerduty.finished() {
                    self.state.on_pagerduty(polled, now);
                } else {
                    self.poll_pagerduty(now);
                }
            }
            Internal::Canary(w, runs) => self.state.on_canary(&w, &runs, now),
            Internal::Shifts(polled) => {
                self.state.on_shifts(polled, now);
                self.state
                    .check_shifts(&self.deps.config.current().pagerduty, now);
                self.state.note_on_call(now);
            }
            Internal::PagerDutyAfter(after) => {
                self.pagerduty.soon();
                if let crate::pagerduty::After::Changed(incident, reply) = after {
                    // Before the reply: the window reads the list as soon as it has it.
                    self.state.on_incident_changed(*incident, now);
                    let _ = reply.send(Ok(Reply::Ok));
                }
                self.poll_pagerduty(now);
            }
            Internal::DevopsChecked(list) => self.state.on_devops_checked(list),
            Internal::ToastPicked(commands) => {
                for c in commands {
                    if let Err(e) = self.state.handle(c, now) {
                        tracing::warn!("a toast's button failed: {}", e.message);
                    }
                }
            }
            Internal::IdleKept(agent) => self.state.idle.skip(&agent, now),
            Internal::IdleStopped { agent, result, .. } => {
                self.state.idle.done(&agent, result.is_ok(), now)
            }
            Internal::ChatGone { chat, epoch } => {
                if self
                    .chat_controls
                    .get(&chat)
                    .is_some_and(|(g, _)| *g == epoch)
                {
                    self.chat_controls.remove(&chat);
                }
                self.chats.gone(&chat, epoch, now);
            }
        }
    }
}
