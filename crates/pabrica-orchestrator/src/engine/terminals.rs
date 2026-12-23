use super::*;

impl Core {
    pub(super) fn to_terminal(
        &self,
        id: TerminalId,
        input: PtyInput,
    ) -> Result<Reply, EngineError> {
        let t = self
            .terminals
            .get(&id)
            .ok_or_else(|| EngineError::not_found(id.to_string()))?;
        // A send after the child exited is harmless; `TerminalExited` follows.
        let _ = t.input.send(input);
        Ok(Reply::Ok)
    }

    /// A shell in the row's folder. Preparing it may fetch, so it runs off the engine loop.
    /// Replies with the row's folder once its workspace is ready, as the row shell gets it.
    /// `row.update_branch`: merge the base in and push, in Rust; a conflict goes to a Resolve conflict task.
    pub(super) fn update_branch(&self, row: Row, reply: ReplyTx) {
        if let Err(e) = self.state.not_while_removing(&row.id) {
            let _ = reply.send(Err(e));
            return;
        }
        let (deps, tx, lock) = (self.deps.clone(), self.tx.clone(), self.setup_lock.clone());
        tokio::spawn(async move {
            let cfg = deps.config.current();
            let repo = row.repo.as_ref().and_then(|id| cfg.repo(id)).cloned();
            let err = |code, m: String| Err(EngineError::new(code, m));
            let _g = lock.lock().await;
            let result = match deps.workspaces.merge_base(&row, repo.as_ref(), false).await {
                Ok(crate::MergeOutcome::Merged) => {
                    match deps.workspaces.push(&row, repo.as_ref(), false).await {
                        Ok(crate::PushOutcome::Pushed { .. }) => {
                            Ok(Reply::BranchUpdated(BranchUpdate::Merged))
                        }
                        Ok(crate::PushOutcome::Skipped(why)) => err(
                            ErrorCode::Unsupported,
                            format!("Merged, but not pushed: {why}."),
                        ),
                        Err(e) => err(
                            ErrorCode::Remote,
                            format!("Merged, but the push failed: {e}"),
                        ),
                    }
                }
                Ok(crate::MergeOutcome::UpToDate) => {
                    Ok(Reply::BranchUpdated(BranchUpdate::UpToDate))
                }
                Ok(crate::MergeOutcome::Conflict { head_sha }) => {
                    if let Some(pr) = row.pr.clone() {
                        let kind = EventKind::MergeConflict { head_sha };
                        let ev = IntegrationEvent::new(EntityRef::Pr(pr), kind, deps.clock.now());
                        let _ = tx.send(Internal::Integration(vec![ev]));
                    }
                    Ok(Reply::BranchUpdated(BranchUpdate::Conflict))
                }
                Ok(crate::MergeOutcome::Skipped(why)) => {
                    err(ErrorCode::Unsupported, format!("Not updated: {why}."))
                }
                Err(e) => err(ErrorCode::Internal, e.to_string()),
            };
            let _ = reply.send(result);
        });
    }

    pub(super) fn row_folder(&self, row: Row, reply: ReplyTx) {
        if let Err(e) = self.state.not_while_removing(&row.id) {
            let _ = reply.send(Err(e));
            return;
        }
        let untrusted = self.state.untrusted(&row);
        let (deps, lock) = (self.deps.clone(), self.setup_lock.clone());
        tokio::spawn(async move {
            let cfg = deps.config.current();
            let repo = row.repo.as_ref().and_then(|id| cfg.repo(id)).cloned();
            // Say plainly why there is no folder, rather than a bare OS error (later.md).
            let missing = match (&row.repo, &repo) {
                (None, _) => Some("This row has no repo yet, so it has no files. Give it a repo to see them here.".to_owned()),
                (Some(id), None) => Some(format!("The row's repo \"{id}\" is not in Settings → Repos.")),
                _ => None,
            };
            if let Some(m) = missing {
                let _ = reply.send(Err(EngineError::new(ErrorCode::NotFound, m)));
                return;
            }
            let ws = {
                let _g = lock.lock().await;
                deps.workspaces
                    .ensure(&row, repo.as_ref(), untrusted, None)
                    .await
            };
            if let (Ok(w), false) = (&ws, untrusted) {
                let folder = w.path.clone();
                tokio::spawn(async move {
                    crate::workspace::remove_leftovers(&folder, crate::rest::running_pabricas).await
                });
            }
            let _ = reply.send(
                ws.map(|w| Reply::Folder {
                    path: w.path,
                    untrusted,
                })
                .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string())),
            );
        });
    }

    pub(super) fn open_shell(&self, row: Row, size: PtySize, reply: ReplyTx) {
        let untrusted = self.state.untrusted(&row);
        let (deps, tx, lock) = (self.deps.clone(), self.tx.clone(), self.setup_lock.clone());
        let gate = self.container_gate.clone();
        tokio::spawn(async move {
            let cfg = deps.config.current();
            let repo = row.repo.as_ref().and_then(|id| cfg.repo(id)).cloned();
            let ws = {
                let _g = lock.lock().await;
                deps.workspaces
                    .ensure(&row, repo.as_ref(), untrusted, None)
                    .await
            };
            let _attaching = gate.read().await;
            let ws = match ws {
                Ok(w) => in_container(deps.containers.as_ref(), repo.as_ref(), &w.path, untrusted)
                    .await
                    .map(|c| (w, c)),
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(Internal::ShellReady {
                row: row.id,
                workspace: ws,
                size,
                reply,
            });
        });
    }

    /// A live terminal has session `id`.
    pub(super) fn terminal_of(&self, id: &SessionId) -> Option<TerminalId> {
        let mut all = self.terminals.iter();
        all.find(|(_, t)| t.session.as_ref() == Some(id))
            .map(|(id, _)| *id)
    }

    /// I closed the terminal, or its view after the process ended: its session goes back now.
    pub(super) fn close_terminal(
        &mut self,
        id: TerminalId,
        now: Timestamp,
    ) -> Result<Reply, EngineError> {
        if let Some(s) = self.ended.remove(&id) {
            if !self.bus.is_stopping() {
                self.state.hand_back(&s, now);
            }
            return Ok(Reply::Ok);
        }
        if let Some(t) = self.terminals.get_mut(&id) {
            t.asked = true;
        }
        self.to_terminal(id, PtyInput::Kill)
    }

    pub(super) fn open_session_terminal(
        &mut self,
        id: SessionId,
        size: PtySize,
        container: Option<Container>,
        now: Timestamp,
    ) -> Result<Reply, EngineError> {
        let term = self.terminal_of(&id).and_then(|t| self.terminals.get(&t));
        if term.is_some_and(|t| t.asked) {
            let why = "Claude in this session is still closing. Try again in a moment.";
            return Err(EngineError::new(ErrorCode::Conflict, why));
        }
        let was_mine = self.state.is_interactive(&id);
        let held = self.terminal_of(&id).is_some();
        let t = self.state.take_over(&id, held, now)?;
        self.ended.retain(|_, s| *s != id);
        let claude = self
            .deps
            .config
            .current()
            .agents
            .claude_path
            .as_ref()
            .map_or_else(|| "claude".to_owned(), |p| p.to_string_lossy().into_owned());
        let mut spec = PtySpec::claude_resume(claude, &t.claude_id, t.cwd, size);
        // A demo agent never had a Claude conversation to resume: start a new one in its folder.
        if t.claude_id.starts_with(crate::sim::SIM_SESSION_PREFIX) {
            spec.args.clear();
            if !spec.cwd.is_dir() {
                spec.cwd = std::env::current_dir().unwrap_or_default();
            }
        }
        if t.untrusted {
            spec.args
                .extend(pabrica_agents::UNTRUSTED_ARGS.map(String::from));
        }
        spec.env = t.env;
        spec.env
            .extend(self.git_envs.get(&id).into_iter().flatten().cloned());
        spec.env.extend(container_api_env());
        if let Some(c) = &container {
            spec = spec.in_container(c, "claude");
        }
        let row = self.state.row_of_session(&id);
        let opened = self.start_terminal(spec, Some(id.clone()), row);
        // A failure puts it back with who had it: at start that is me.
        if opened.is_err() && !was_mine {
            self.state.hand_back(&id, now);
        }
        opened
    }

    /// Before my terminal opens on a session: the folder whose dev container it needs, if any.
    pub(super) fn session_terminal_opens(
        &mut self,
        id: &SessionId,
    ) -> Result<Option<std::path::PathBuf>, EngineError> {
        if let Some(row) = self.state.row_of_session(id) {
            self.state.terminal_opens(&row)?;
        }
        Ok(self.container_folder(id))
    }

    /// The folder whose dev container a session runs in, when its repo runs in one.
    pub(super) fn container_folder(&self, id: &SessionId) -> Option<std::path::PathBuf> {
        let s = self.state.session(id)?;
        let row = self.state.task(s.task_id.as_ref()?).ok()?.row_id.clone();
        let row = self.state.row(&row).ok()?;
        let repo = row.repo.clone()?;
        let on = !self.state.untrusted(row) && self.deps.config.current().repo(&repo)?.devcontainer;
        on.then(|| s.cwd.clone())
    }

    pub(super) fn start_terminal(
        &mut self,
        spec: PtySpec,
        session: Option<SessionId>,
        row: Option<RowId>,
    ) -> Result<Reply, EngineError> {
        let internal = |e: String| EngineError::new(ErrorCode::Internal, e);
        let mut spec = spec;
        spec.env.extend(self.deps.options.agent_env.iter().cloned());
        let pty = self.deps.ptys.spawn(spec).map_err(internal)?;
        let id = TerminalId(self.next_terminal);
        self.next_terminal += 1;
        let (ready_tx, mut ready_rx) = tokio::sync::oneshot::channel::<()>();
        let (bus, tx, output, exited) = (self.bus.clone(), self.tx.clone(), pty.output, pty.exited);
        tokio::spawn(async move {
            let out = |bytes| Event::TerminalOutput { id, bytes };
            let (mut buf, mut held, mut waiting) = (std::collections::VecDeque::new(), 0, true);
            loop {
                tokio::select! {
                    _ = &mut ready_rx, if waiting => {
                        waiting = false;
                        buf.drain(..).for_each(|b| bus.publish(out(b)));
                    }
                    chunk = output.recv_async() => match chunk {
                        Ok(b) if waiting => hold_output(&mut buf, &mut held, b, TERMINAL_HOLD_BYTES),
                        Ok(b) => bus.publish(out(b)),
                        Err(_) => break,
                    },
                }
            }
            buf.into_iter().for_each(|b| bus.publish(out(b)));
            let code = exited.recv_async().await.ok().flatten();
            bus.publish(Event::TerminalExited { id, code });
            let _ = tx.send(Internal::TerminalGone(id));
        });
        if let Some(row) = row {
            let session = session.clone();
            self.state.terms.insert(id, OpenTerm { row, session });
        }
        self.terminals.insert(
            id,
            Term {
                input: pty.input,
                ready: Some(ready_tx),
                session,
                asked: false,
                local: false,
                folder: None,
            },
        );
        Ok(Reply::Terminal { id })
    }
}

/// Output kept for a terminal nobody has sized yet.
pub(super) const TERMINAL_HOLD_BYTES: usize = 1 << 20;

/// Keeps the newest output, up to `cap` bytes, until the view listens.
pub(super) fn hold_output(
    buf: &mut std::collections::VecDeque<Vec<u8>>,
    held: &mut usize,
    bytes: Vec<u8>,
    cap: usize,
) {
    *held += bytes.len();
    buf.push_back(bytes);
    while *held > cap && buf.len() > 1 {
        if let Some(old) = buf.pop_front() {
            *held -= old.len();
        }
    }
}

#[cfg(test)]
mod hold_tests {
    #[test]
    fn held_terminal_output_keeps_the_newest_bytes_under_the_cap() {
        let (mut buf, mut held) = (std::collections::VecDeque::new(), 0);
        for chunk in [b"aaaa".to_vec(), b"bbbb".to_vec(), b"cccc".to_vec()] {
            super::hold_output(&mut buf, &mut held, chunk, 8);
        }
        assert_eq!(buf, [b"bbbb".to_vec(), b"cccc".to_vec()]);
        assert_eq!(held, 8);
    }
}
