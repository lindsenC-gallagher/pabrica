use super::*;

impl Core {
    /// Moves what the chats produced into the outbox, and sends or starts their processes.
    pub(super) fn flush_chats(&mut self) {
        let out = std::mem::take(&mut self.chats.out);
        self.state.out.changes.extend(out.changes);
        self.state.out.events.extend(out.events);
        for (chat, msg) in out.controls {
            let stop = msg == AgentControl::Stop;
            if let Some((_, c)) = self.chat_controls.get(&chat) {
                let _ = c.send(msg);
            }
            if stop {
                self.chat_controls.remove(&chat);
            }
        }
        for l in out.launches {
            self.launch_chat(l);
        }
        for (chat, message, card) in out.posts {
            // Nobody waits on this reply; the card shows how posting went.
            let (reply, _) = flume::bounded(1);
            self.post_card(chat, message, card, None, reply);
        }
        let now = self.deps.clock.now();
        for target in out.unanswered {
            let title = self.state.title_of(&target);
            self.state.notify(
                NotificationKind::ClaudeAnswered,
                format!("Your @claude comment on {title} has no answer yet"),
                "Claude asks something first, or could not write one. Open its Ask Claude chat."
                    .into(),
                Some(target.clone()),
                vec![crate::state::open_action(target.clone())],
                format!("unanswered:{}:{}", target.key(), now.timestamp_micros()),
                now,
            );
        }
    }

    pub(super) fn launch_chat(&mut self, l: ChatLaunch) {
        let (deps, tx) = (self.deps.clone(), self.tx.clone());
        // Bound to the chat: the API server holds what the chat starts to this token.
        let token = self.state.session_token(&l.session);
        let on_pr = matches!(self.chats.subject(&l.chat), Some(EntityRef::Pr(_)));
        tokio::spawn(async move {
            let cfg = deps.config.current();
            // Chats run in a scratch folder: they read and change pabrica, not code.
            let cwd = deps.options.data_dir.join("chat");
            if let Err(e) = tokio::fs::create_dir_all(&cwd).await {
                tracing::warn!("could not create the chat folder: {e}");
            }
            let spec = SessionSpec {
                session: l.session.clone(),
                resume: l.resume,
                cwd,
                model: crate::chat::chat_model(&cfg.agents.chat_model),
                effort: cfg.agents.chat_effort.map(|e| e.as_str().to_owned()),
                prompt: l.prompt,
                system_append: crate::chat::system_prompt(
                    &crate::clones::list(&cfg),
                    &pabrica_agents::comment_rules(
                        match on_pr {
                            true => &cfg.agents.comments.github,
                            false => &cfg.agents.comments.tfs,
                        },
                        pabrica_agents::skills_root().as_deref(),
                    ),
                ),
                permission_mode: PermissionMode::Default,
                untrusted: false,
                skill_plugin: None,
                allowed_tools: Vec::new(),
                ask_first: crate::tfs_routes::ASK_FIRST.map(String::from).into(),
                env: vec![
                    ("PABRICA_CHAT_ID".into(), l.chat.0.clone()),
                    ("PABRICA_SESSION_ID".into(), l.session.0.clone()),
                    ("PABRICA_SESSION_TOKEN".into(), token),
                ]
                .into_iter()
                .chain(deps.options.agent_env.iter().cloned())
                .collect(),
                container: None,
            };
            let (chat, epoch) = (l.chat, l.epoch);
            let msg = match deps.driver.start(spec).await {
                Ok(handle) => Internal::ChatLaunched {
                    chat,
                    epoch,
                    handle,
                },
                Err(e) => Internal::ChatLaunchFailed {
                    chat,
                    epoch,
                    error: e.to_string(),
                },
            };
            let _ = tx.send(msg);
        });
    }

    pub(super) fn chat_launched(&mut self, chat: ChatId, epoch: u64, handle: SessionHandle) {
        if !self.chats.launched(&chat, epoch) {
            // The chat was deleted, or a newer process replaced this one.
            let _ = handle.control.send(AgentControl::Stop);
            let (events, pid) = (handle.events, handle.pid);
            tokio::spawn(async move {
                while events.recv_async().await.is_ok() {}
                if let Some(pid) = pid {
                    pabrica_core::AgentProcesses::shared().remove_pid(pid);
                }
            });
            return;
        }
        self.chat_controls
            .insert(chat.clone(), (epoch, handle.control));
        // Contained like a task agent. Keyed by pid: a newer process of this chat shares its session.
        let procs = pabrica_core::AgentProcesses::shared();
        if let (Some(pid), Some(session)) = (handle.pid, self.chats.session_of(&chat)) {
            procs.insert_in(session, pid, handle.group);
        }
        let (tx, events, pid) = (self.tx.clone(), handle.events, handle.pid);
        let forget = move || {
            if let Some(pid) = pid {
                procs.remove_pid(pid);
            }
        };
        tokio::spawn(async move {
            while let Ok(event) = events.recv_async().await {
                if matches!(event, AgentEvent::Exited { .. }) {
                    forget();
                }
                let _ = tx.send(Internal::ChatEvent {
                    chat: chat.clone(),
                    epoch,
                    event,
                });
            }
            forget();
            let _ = tx.send(Internal::ChatGone { chat, epoch });
        });
    }
}
