use super::*;

impl Core {
    pub(super) fn launched(
        &mut self,
        session: SessionId,
        workspace: Workspace,
        handle: SessionHandle,
        now: Timestamp,
    ) {
        let wanted = self
            .state
            .session(&session)
            .is_some_and(|s| s.state == SessionState::Starting);
        let pid = handle.pid;
        if !wanted {
            // The task closed while the workspace was being prepared. The launcher registered
            // the process; it stays registered until it is gone.
            let _ = handle.control.send(AgentControl::Stop);
            let events = handle.events;
            tokio::spawn(async move {
                while events.recv_async().await.is_ok() {}
                forget_process(&session, pid);
            });
            return;
        }
        self.state.live.insert(session.clone());
        // The launcher registered it before it ran; this also covers launchers that did not.
        if let Some(pid) = pid {
            pabrica_core::AgentProcesses::shared().insert_in(session.clone(), pid, handle.group);
        }
        self.next_launch += 1;
        let epoch = self.next_launch;
        self.launches.insert(session.clone(), epoch);
        if !workspace.env.is_empty() {
            self.git_envs.insert(session.clone(), workspace.env.clone());
        }
        self.controls.insert(session.clone(), handle.control);
        self.state.tell_to_stop(&session, now);
        let task = self.state.session_mut(&session).and_then(|s| {
            s.cwd = workspace.path.clone();
            s.updated_at = now;
            s.task_id.clone()
        });
        self.state.save_session(&session);
        let row = task.and_then(|t| self.state.task(&t).ok().map(|t| t.row_id.clone()));
        if let (Some(b), Some(r)) = (workspace.branch, row)
            && let Ok(i) = self.state.row_index(&r)
            && self.state.rows[i].branch.is_none()
        {
            self.state.rows[i].branch = Some(b);
            self.state.save_row(i);
        }
        let (tx, events) = (self.tx.clone(), handle.events);
        tokio::spawn(async move {
            while let Ok(event) = events.recv_async().await {
                let _ = tx.send(Internal::Agent {
                    session: session.clone(),
                    epoch,
                    pid,
                    event,
                });
            }
            let _ = tx.send(Internal::Gone {
                session,
                epoch,
                pid,
            });
        });
    }

    /// Prepares the workspace and starts the session in the background.
    pub(super) fn launch(&mut self, mut l: Launch) {
        let deps = self.deps.clone();
        let tx = self.tx.clone();
        let lock = self.setup_lock.clone();
        let mut untrusted = self.state.untrusted(&l.row);
        let token = self.state.session_token(&l.session.id);
        // A row with a PR works on its head branch, even when the PR's detail has not arrived yet (review 2, finding 4).
        let pr_source = l
            .row
            .pr
            .clone()
            .filter(|_| l.row.branch.is_none() && l.row.kind != RowKind::PrReview)
            .and_then(|pr| {
                let me = self.state.me_on(&pr.provider).login;
                Some((self.provider(&pr.provider)?, pr, me))
            });
        let gate = self.container_gate.clone();
        let clone = self.state.agent_clones.get(&l.session.agent_id).cloned();
        tokio::spawn(async move {
            let cfg = deps.config.current();
            let repo = l.row.repo.as_ref().and_then(|r| cfg.repo(r)).cloned();
            let ws = {
                // Two tasks of one row must not race to create its worktree.
                let _g = lock.lock().await;
                if let Some((p, pr, me)) = pr_source {
                    match p.pr_detail(&pr, false).await {
                        Ok(d) => {
                            // A PR first seen here may be someone else's: its checkout must be safe already.
                            untrusted |= !me.is_empty() && !me.eq_ignore_ascii_case(&d.author);
                            l.row.branch = crate::state::pr_branch(l.row.kind, Some(&d.snapshot));
                            let _ = tx.send(Internal::PrDetail(Box::new(d)));
                        }
                        Err(e) => tracing::warn!("PR {pr} detail before launch: {e}"),
                    }
                }
                deps.workspaces
                    .ensure(&l.row, repo.as_ref(), untrusted, clone.as_deref())
                    .await
            };
            let fail = |error: String| Internal::LaunchFailed {
                session: l.session.id.clone(),
                error,
            };
            let workspace = match ws {
                Ok(w) => w,
                Err(e) => {
                    let _ = tx.send(fail(e.to_string()));
                    return;
                }
            };
            let attaching = gate.read().await;
            let container = match in_container(
                deps.containers.as_ref(),
                repo.as_ref(),
                &workspace.path,
                untrusted,
            )
            .await
            {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(fail(e));
                    return;
                }
            };
            drop(attaching);
            let effort = cfg
                .agents
                .effort
                .get(&l.task.kind)
                .map(|e| e.as_str().to_owned());
            let sandboxed = untrusted || l.task.kind == TaskKind::TriageComment;
            // Someone else's code: the task's skill comes alone, in a plugin built for this session.
            let skill = cfg.agents.skills.get(&l.task.kind).filter(|_| sandboxed);
            let skill_plugin = skill.and_then(|s| {
                let out = std::env::temp_dir()
                    .join("pabrica-skills")
                    .join(l.session.id.as_str());
                pabrica_agents::build_skill_plugin(&pabrica_agents::skills_root()?, s, &out)
                    .ok()
                    .flatten()
            });
            let prompt = match (skill, &skill_plugin) {
                (Some(s), Some(_)) => pabrica_agents::sandbox_skill(l.prompt.clone(), s),
                _ => l.prompt.clone(),
            };
            let spec = SessionSpec {
                container,
                session: l.session.id.clone(),
                resume: l.resume.clone(),
                cwd: workspace.path.clone(),
                model: l.session.model.clone(),
                effort: effort.clone(),
                prompt,
                system_append: match &workspace.brief {
                    Some(b) => format!("{}\n\n{b}", pabrica_agents::system_rules(&l.task)),
                    None => pabrica_agents::system_rules(&l.task),
                },
                permission_mode: permission_mode(&cfg.agents.permission_mode),
                // Triage only reads: the untrusted flags give it read tools and never acceptEdits.
                untrusted: sandboxed,
                skill_plugin,
                allowed_tools: [
                    pabrica_agents::task_agent_tools(),
                    cfg.allowed_tools(l.row.repo.as_ref()),
                ]
                .concat(),
                ask_first: Vec::new(),
                env: vec![
                    ("PABRICA_TASK_ID".into(), l.task.id.0.clone()),
                    ("PABRICA_ROW_ID".into(), l.row.id.0.clone()),
                    ("PABRICA_SESSION_ID".into(), l.session.id.0.clone()),
                    ("PABRICA_SESSION_TOKEN".into(), token),
                ]
                .into_iter()
                .chain(container_api_env())
                .chain(crate::verify::verify_secret_env(
                    l.task.kind,
                    &cfg.verification.environments,
                    deps.secrets.as_deref(),
                ))
                .chain(workspace.env.iter().cloned())
                .chain(deps.options.agent_env.iter().cloned())
                .collect(),
            };
            let msg = match deps.driver.start(spec).await {
                Ok(handle) => Internal::Launched {
                    session: l.session.id.clone(),
                    workspace,
                    handle,
                    effort,
                },
                Err(e) => fail(e.to_string()),
            };
            let _ = tx.send(msg);
        });
    }

    /// Runs after every message: reminders, the scheduling pass, then the outbox.
    pub(super) async fn after(&mut self) {
        let now = self.now();
        self.state.fire_reminders(now);
        self.state
            .remind_timesheet(now.with_timezone(&chrono::Local));
        self.state.wake_tasks(now);
        if !self.bus.is_stopping() {
            self.state.hand_back_gone(now);
            self.state.stop_late(now);
            self.state.stop_waiting_for_push(now);
            self.state.free_left_workspaces(now);
        }
        self.expire_confirms(now);
        if let Some(s) = &self.state.screen {
            self.deps.workspaces.note_unsaved(&s.unsaved_files);
        }
        self.refresh_pools();
        let (picked, skips) = self.state.plan_explained();
        self.log_plan(&picked, skips, now);
        let launches: Vec<Launch> = picked
            .iter()
            .filter_map(|a| self.state.begin(a, now))
            .collect();
        // Save "started" before any process starts, so a crash never leaves one unrecorded.
        self.flush().await;
        for l in launches {
            self.state.idle.working(&l.session.agent_id);
            self.launch(l);
        }
        self.stop_idle_containers(now);
    }

    /// Logs each task the scheduler starts, and each new reason a ready task waits.
    pub(super) fn log_plan(
        &mut self,
        picked: &[crate::Assignment],
        skips: Vec<crate::scheduler::Skip>,
        now: Timestamp,
    ) {
        for a in picked {
            let p = serde_json::json!({ "agent": a.agent, "model": a.model });
            let r = crate::actions::system(
                ActionKind::StateChange,
                "scheduler.pick",
                Some(a.task.to_string()),
                p,
                now,
            );
            self.log.record(r);
        }
        let skips: HashMap<TaskId, &'static str> = skips.into_iter().collect();
        for (task, why) in &skips {
            if self.last_skips.get(task) != Some(why) {
                let p = serde_json::json!({ "reason": why });
                let r = crate::actions::system(
                    ActionKind::StateChange,
                    "scheduler.wait",
                    Some(task.to_string()),
                    p,
                    now,
                );
                self.log.record(r);
            }
        }
        self.last_skips = skips;
    }

    /// Clone pools for the scheduler: free clones per repo and the rows that hold one.
    pub(super) fn refresh_pools(&mut self) {
        let cfg = self.deps.config.current();
        let open: std::collections::HashSet<RowId> = self
            .state
            .rows
            .iter()
            .filter(|r| r.is_open())
            .map(|r| r.id.clone())
            // I may still work in a closed row's clone, or it is on its way back to its main branch.
            .chain(self.state.rows_i_am_in())
            .chain(self.state.removing.iter().cloned())
            .collect();
        self.state.pools = cfg
            .repos
            .iter()
            .filter_map(|r| Some((r.id.clone(), self.deps.workspaces.pool(r, &open)?)))
            .collect();
    }

    pub(super) async fn flush(&mut self) {
        self.flush_chats();
        if self.state.pending_prompt != self.saved_prompts {
            self.saved_prompts = self.state.pending_prompt.clone();
            let v = serde_json::to_value(&self.saved_prompts).unwrap_or_default();
            self.state.kv(crate::state::kv::PENDING_PROMPTS, v);
        }
        let next = tracked(&self.state, self.now());
        let prs: Vec<PrRef> = next.hot_prs.iter().chain(&next.cold_prs).cloned().collect();
        let gone = |t: &Tracked| (t.hot_prs.iter().chain(&t.cold_prs)).any(|p| !prs.contains(p));
        if gone(&self.tracked.borrow()) {
            self.state.out.changes.push(Change::PolledPrs(prs));
        }
        let mut out = std::mem::take(&mut self.state.out);
        let now = self.now();
        let changes = std::mem::take(&mut out.changes);
        let mut saved = Vec::with_capacity(changes.len());
        for c in changes {
            match c {
                // Log lines go to the action log writer, off this loop.
                Change::Action(a) => self.log.record(a),
                c => {
                    for a in crate::actions::change(&c, &mut self.seen, now) {
                        self.log.record(a);
                    }
                    saved.push(c);
                }
            }
        }
        if !saved.is_empty()
            && let Err(e) = self.deps.store.apply(saved).await
        {
            tracing::error!("could not save engine state: {e}");
            let a = crate::actions::system(
                ActionKind::Notice,
                "store.error",
                None,
                serde_json::json!({ "error": e.to_string() }),
                now,
            );
            self.log.record(a);
        }
        for e in out.effects {
            self.log.record(crate::actions::effect(&e, now));
            self.effect(e);
        }
        for ev in coalesce(out.events) {
            self.bus.publish(ev);
        }
        let orch = self.state.orchestrator();
        if self.last_orch.as_ref() != Some(&orch) {
            self.last_orch = Some(orch.clone());
            self.bus.publish(Event::OrchestratorChanged { state: orch });
        }
        let next = tracked(&self.state, self.now());
        self.tracked.send_if_modified(|t| {
            let changed = *t != next;
            *t = next;
            changed
        });
    }

    pub(super) fn effect(&mut self, e: Effect) {
        match e {
            Effect::Control(s, msg) => {
                let stop = msg.ends_session();
                if let Some(c) = self.controls.get(&s) {
                    let _ = c.send(msg);
                }
                if stop {
                    self.controls.remove(&s);
                    self.state.live.remove(&s);
                }
            }
            Effect::CloseTerminal(s) => {
                if let Some(id) = self.terminal_of(&s) {
                    let now = self.now();
                    let _ = self.close_terminal(id, now);
                }
            }
            Effect::RemoveWorkspace(row) => {
                let (deps, tx) = (self.deps.clone(), self.tx.clone());
                let untrusted = self.state.untrusted(&row);
                let pr = row.pr.as_ref().and_then(|p| self.state.pr_snapshot(p));
                let pr_head = pr.map(|s| s.head_sha.clone()).filter(|s| !s.is_empty());
                let lock = self.setup_lock.clone();
                // A language server works in the folder.
                self.lsp.stop(&row.id);
                tokio::spawn(async move {
                    let cfg = deps.config.current();
                    let repo = row.repo.as_ref().and_then(|r| cfg.repo(r)).cloned();
                    let (ws, repo) = (&deps.workspaces, repo.as_ref());
                    let pooled = repo.is_some_and(|r| !r.pool.is_empty());
                    // Asking the host and deleting a big folder take long, and agents that start need the lock.
                    let removed = async {
                        {
                            let _g = lock.lock().await;
                            ws.undo_removal(&row, repo, untrusted).await?;
                        }
                        let head = pr_head.as_deref();
                        let saved = ws.check_removal(&row, repo, head, untrusted).await?;
                        {
                            let _g = lock.lock().await;
                            // I may have switched it off meanwhile.
                            if !pooled && !deps.config.current().orchestrator.remove_folders {
                                return Ok(false);
                            }
                            ws.remove(&row, repo, &saved, untrusted).await?;
                        }
                        ws.delete_removed(&row, repo, untrusted).await?;
                        Ok(true)
                    };
                    let removed = removed.await;
                    let row = Box::new(row);
                    let _ = tx.send(match removed {
                        Ok(true) => Internal::WorkspaceLeft(row.id),
                        Ok(false) => Internal::WorkspaceBack(row.id),
                        Err(crate::WorkspaceError::Kept { path, why }) => {
                            Internal::WorkspaceKept { row, path, why }
                        }
                        Err(e) => {
                            let why = e.to_string();
                            tracing::warn!("the folder of {}: {why}", row.id);
                            Internal::WorkspaceStuck { row, why }
                        }
                    });
                });
            }
            Effect::PutFolderBack(row) => {
                let (deps, tx) = (self.deps.clone(), self.tx.clone());
                let untrusted = self.state.untrusted(&row);
                let lock = self.setup_lock.clone();
                tokio::spawn(async move {
                    let cfg = deps.config.current();
                    let repo = row.repo.as_ref().and_then(|r| cfg.repo(r)).cloned();
                    let _g = lock.lock().await;
                    let back = (deps.workspaces).undo_removal(&row, repo.as_ref(), untrusted);
                    let _ = tx.send(match back.await {
                        Ok(()) => Internal::WorkspaceBack(row.id),
                        Err(e) => Internal::WorkspaceStuck {
                            row: Box::new(row),
                            why: e.to_string(),
                        },
                    });
                });
            }
            Effect::PushBranch(row) => {
                let (deps, tx) = (self.deps.clone(), self.tx.clone());
                let untrusted = self.state.untrusted(&row);
                tokio::spawn(async move {
                    let cfg = deps.config.current();
                    let repo = row.repo.as_ref().and_then(|r| cfg.repo(r)).cloned();
                    let result = deps.workspaces.push(&row, repo.as_ref(), untrusted).await;
                    let result = result.map_err(|e| e.to_string());
                    let _ = tx.send(Internal::Pushed {
                        row: row.id,
                        result,
                    });
                });
            }
            Effect::Toast(n) => {
                let (notifier, tx) = (self.deps.notifier.clone(), self.tx.clone());
                tokio::task::spawn_blocking(move || {
                    let picked = move |commands| {
                        let _ = tx.send(Internal::ToastPicked(commands));
                    };
                    if let Err(e) = notifier.show(&n, Box::new(picked)) {
                        tracing::warn!("{e}");
                    }
                });
            }
            Effect::Provider(action) => {
                let pr = action.pr().clone();
                if let Some(p) = self.provider(&pr.provider) {
                    let tx = self.tx.clone();
                    let ready = matches!(action, ProviderAction::MarkReady(_));
                    tokio::spawn(async move {
                        match p.act(action).await {
                            Err(e) => {
                                tracing::warn!("provider action on {pr} failed: {e}");
                                if ready {
                                    let error = e.to_string();
                                    let _ = tx.send(Internal::MarkReadyFailed {
                                        pr,
                                        error,
                                        notify: true,
                                    });
                                }
                            }
                            Ok(_) if ready => {
                                let _ = tx.send(Internal::MarkedReady(pr));
                            }
                            Ok(_) => {}
                        }
                    });
                } else {
                    let error = format!("no signed-in account for {}", pr.provider);
                    self.state
                        .mark_ready_failed(&pr, error, false, self.deps.clock.now());
                }
            }
            Effect::PostReply { task, action } => {
                let provider = self.provider(&action.pr().provider);
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let post = async move {
                        let Some(p) = provider else {
                            let host = &action.pr().provider;
                            let e = format!("no signed-in account for {host}");
                            return Err(ProviderError::Other(e));
                        };
                        p.act(action).await
                    };
                    let reply = answer_within(Duration::from_secs(120), post).await;
                    let _ = tx.send(Internal::ReplyPosted { task, reply });
                });
            }
            Effect::RaisePr {
                task,
                row,
                title,
                body,
            } => {
                let (deps, tx) = (self.deps.clone(), self.tx.clone());
                let untrusted = self.state.untrusted(&row);
                let providers: HashMap<ProviderId, Arc<dyn Provider>> = self
                    .providers
                    .iter()
                    .map(|(id, l)| (id.clone(), l.provider.clone()))
                    .collect();
                tokio::spawn(async move {
                    let cfg = deps.config.current();
                    let raised = crate::raise::raise_pr(
                        deps.workspaces.as_ref(),
                        &cfg,
                        &providers,
                        &row,
                        untrusted,
                        title,
                        body,
                    )
                    .await;
                    if let Some(pushed) = raised.pushed {
                        let _ = tx.send(Internal::Pushed {
                            row: row.id.clone(),
                            result: pushed,
                        });
                    }
                    let _ = tx.send(Internal::PrRaised {
                        task,
                        result: raised.result,
                    });
                });
            }
            Effect::AnswerMention {
                wi,
                comment_id,
                excerpt,
                url,
            } => {
                let now = self.deps.clock.now();
                let ask = crate::chat::Ask {
                    target: EntityRef::WorkItem(wi),
                    comment_id,
                    excerpt,
                    url,
                };
                if let Err(e) = self.chats.answer_mention(ask, now) {
                    tracing::warn!("could not ask Claude about an @claude comment: {e}");
                }
                // Effects run after this round's chat flush: start the chat now.
                self.flush_chats();
            }
            Effect::WriteWorkItem { task, wi, draft } => {
                let tx = self.tx.clone();
                let Some(p) = self.provider(&wi.provider) else {
                    let result = Err(format!("no signed-in account for {}", wi.provider));
                    self.state
                        .on_work_item_written(&task, wi, result, self.deps.clock.now());
                    return;
                };
                tokio::spawn(async move {
                    let result = p
                        .update_work_item(&wi, &draft)
                        .await
                        .map_err(|e| e.to_string());
                    let _ = tx.send(Internal::WorkItemWritten { task, wi, result });
                });
            }
            Effect::FetchPr(pr) => self.fetch_pr(pr, false, None),
            Effect::FetchWorkItem(wi) => {
                if let Some(p) = self.provider(&wi.provider) {
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        if let Ok(d) = p.work_item_detail(&wi, false).await {
                            let served = cache_served(&d, wi);
                            let _ = tx.send(Internal::WorkItemDetail(Box::new(d)));
                            if let Some(m) = served {
                                let _ = tx.send(m);
                            }
                        }
                    });
                }
            }
        }
    }

    /// Polls one PR now: its events go in as a poll's would, then the pane gets fresh detail.
    pub(super) fn refresh_pr(&self, pr: PrRef) {
        let Some(p) = self.provider(&pr.provider) else {
            return;
        };
        let tx = self.tx.clone();
        tokio::spawn(async move {
            match p.refresh_pr(&pr).await {
                Ok(evs) if !evs.is_empty() => {
                    let _ = tx.send(Internal::Integration(evs));
                }
                Ok(_) | Err(ProviderError::Unsupported) => {}
                Err(e) => tracing::warn!("pr.refresh {pr}: {e}"),
            }
            if let Ok(d) = p.pr_detail(&pr, true).await {
                let _ = tx.send(Internal::PrDetail(Box::new(d)));
            }
        });
    }

    pub(super) fn fetch_pr(&self, pr: PrRef, fresh: bool, reply: Option<ReplyTx>) {
        let Some(p) = self.provider(&pr.provider) else {
            if let Some(r) = reply {
                let _ = r.send(Err(EngineError::not_found(format!(
                    "provider {}",
                    pr.provider
                ))));
            }
            return;
        };
        let target = EntityRef::Pr(pr.clone());
        // With no `reply` it is for an event, which nothing asks for again.
        let failed = || self.failed_lately(&*p, &target).filter(|_| !fresh);
        let reply = match reply.map(|r| (r, failed())) {
            Some((r, Some(e))) => {
                let _ = r.send(Err(e));
                return;
            }
            other => other.map(|(r, _)| r),
        };
        let (tx, clock) = (self.tx.clone(), self.deps.clock.clone());
        let failed = self.failed_details.clone();
        tokio::spawn(async move {
            let r = p.pr_detail(&pr, fresh).await.map_err(remote);
            note_detail(&failed, target, r.as_ref().err(), clock.now());
            match r {
                Ok(d) => {
                    let served = d.from_cache.then(|| Internal::CacheServed {
                        target: EntityRef::Pr(pr.clone()),
                        fetched_at: d.fetched_at,
                    });
                    let _ = tx.send(Internal::PrDetail(Box::new(d.clone())));
                    if let Some(r) = reply {
                        let _ = r.send(Ok(Reply::Pr(Box::new(d))));
                    }
                    if let Some(m) = served {
                        let _ = tx.send(m);
                    }
                }
                Err(e) => {
                    if let Some(r) = reply {
                        let _ = r.send(Err(e));
                    }
                }
            }
        });
    }
}

/// Remembers that `target` could not load, or forgets it once it does.
pub(super) fn note_detail(
    failed: &FailedDetails,
    target: EntityRef,
    error: Option<&EngineError>,
    now: Timestamp,
) {
    let Ok(mut f) = failed.lock() else { return };
    f.retain(|_, (at, _)| !is_stale(Some(*at), now, FAILED_DETAIL_WAIT));
    match error {
        Some(e) => f.insert(target, (now, e.clone())),
        None => f.remove(&target),
    };
}

/// What the poller should watch: PRs of rows in flight are hot.
pub(super) fn tracked(s: &State, now: Timestamp) -> Tracked {
    let hot = crate::scheduler::in_flight_rows(&s.tasks);
    let mut t = Tracked::default();
    for r in s.rows.iter().filter(|r| r.is_open()) {
        if let Some(pr) = &r.pr {
            if hot.contains(&r.id) {
                t.hot_prs.push(pr.clone());
            } else {
                t.cold_prs.push(pr.clone());
            }
        }
        if let Some(wi) = &r.work_item {
            t.work_items.push(wi.clone());
        }
    }
    for pr in s.reviews_closed_with_pr(now).filter_map(|r| r.pr.as_ref()) {
        if !t.hot_prs.contains(pr) && !t.cold_prs.contains(pr) {
            t.cold_prs.push(pr.clone());
        }
    }
    let open: std::collections::HashSet<&RowId> = s
        .rows
        .iter()
        .filter(|r| r.is_open())
        .map(|r| &r.id)
        .collect();
    for task in s.tasks.iter().filter(|k| open.contains(&k.row_id)) {
        if let Some(url) = crate::events::issue_url_of(task)
            && !t.issues.iter().any(|u| u == url)
        {
            t.issues.push(url.to_owned());
        }
    }
    t
}

/// One `Changed` per topic, with the refs merged, so the UI refetches once.
pub(super) fn coalesce(events: Vec<Event>) -> Vec<Event> {
    let mut out: Vec<Event> = Vec::new();
    for ev in events {
        if let Event::Changed { topic, refs } = &ev
            && let Some(Event::Changed { refs: have, .. }) = out
                .iter_mut()
                .find(|e| matches!(e, Event::Changed { topic: t, .. } if t == topic))
        {
            for r in refs {
                if !have.contains(r) {
                    have.push(r.clone());
                }
            }
            continue;
        }
        if matches!(ev, Event::NotificationsChanged) && out.contains(&ev) {
            continue;
        }
        out.push(ev);
    }
    out
}

/// Runs a post to its end. With no answer in `limit`, or after a crash, it may have been posted.
pub(crate) async fn answer_within(
    limit: Duration,
    post: impl Future<Output = Result<ActOutcome, ProviderError>> + Send + 'static,
) -> ReplyPost {
    let mut post = tokio::spawn(post);
    let silent = |why: String| ReplyPost::Failed {
        why,
        maybe_posted: true,
    };
    match tokio::time::timeout(limit, &mut post).await {
        Ok(Ok(Ok(_))) => ReplyPost::Posted,
        Ok(Ok(Err(ProviderError::MaybePosted(why)))) => silent(why),
        Ok(Ok(Err(e))) => ReplyPost::Failed {
            why: e.to_string(),
            maybe_posted: false,
        },
        Ok(Err(e)) => silent(format!("the post stopped: {e}")),
        Err(_) => {
            post.abort();
            silent("no answer came".into())
        }
    }
}
