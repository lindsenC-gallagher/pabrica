use super::*;

/// What a merge confirm asks, then the PR's state as last read. The title is someone's text, so
/// it is kept to one short line.
fn merge_question(
    snap: Option<&PrSnapshot>,
    pr: &PrRef,
    method: MergeMethod,
    sha: &str,
    mine: bool,
    open: &[String],
) -> String {
    let at = format!("{} #{} at {}", pr.repo, pr.number, short(sha));
    let title = snap.map(|s| {
        let line = s.title.replace('`', "");
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        format!("\"{}\"", short_text(&line, 120))
    });
    let without = match snap {
        Some(s) if s.review != ReviewDecision::Approved => " with no approval",
        _ => "",
    };
    let mut lines = match (title, mine) {
        (Some(t), true) => vec![format!("Merge {t}{without}?"), at],
        (None, true) => vec![format!("Merge {at}{without}?")],
        (Some(t), false) => vec![
            format!("An API client or agent wants to merge {t}{without}"),
            at,
        ],
        (None, false) => vec![format!(
            "An API client or agent wants to merge {at}{without}"
        )],
    };
    if let Some(s) = snap {
        lines.push(match s.checks {
            _ if !open.is_empty() => open.join("\n"),
            CheckRollup::Success => "Checks: all pass".into(),
            CheckRollup::Failure => "Checks: some fail".into(),
            CheckRollup::Pending => "Checks: still running".into(),
            CheckRollup::None => "Checks: none".into(),
        });
        lines.push(match (s.review, s.approvers.as_slice()) {
            (ReviewDecision::Approved, []) => "Review: approved".into(),
            (ReviewDecision::Approved, by) => format!("Review: approved by {}", by.join(", ")),
            (ReviewDecision::ChangesRequested, _) => "Review: changes requested".into(),
            (ReviewDecision::ReviewRequired, _) => "Review: not approved yet".into(),
            (ReviewDecision::None, _) => "Review: none".into(),
        });
    }
    let how = match method {
        MergeMethod::Squash => "squash into one commit",
        MergeMethod::Merge => "merge commit",
        MergeMethod::Rebase => "rebase",
    };
    let into = snap.map_or(String::new(), |s| format!(", onto {}", s.base_branch));
    lines.push(format!("Method: {how}{into}"));
    lines.join("\n")
}

/// Whether a check failed or still runs, so the question names it.
fn has_open_checks(s: &PrSnapshot) -> bool {
    matches!(s.checks, CheckRollup::Failure | CheckRollup::Pending)
}

fn check_names(d: &PrDetail, state: CheckRollup) -> Vec<&str> {
    if !has_open_checks(&d.snapshot) {
        return Vec::new();
    }
    let hits = d.checks.iter().filter(|c| c.state == state);
    let mut names: Vec<&str> = hits.map(|c| c.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// A line of the merge question for each check that failed or still runs.
fn open_lines(d: &PrDetail, required: &HashMap<String, bool>) -> Vec<String> {
    let mut lines = Vec::new();
    for (state, is) in [
        (CheckRollup::Failure, "failed"),
        (CheckRollup::Pending, "is still running"),
    ] {
        let names = check_names(d, state);
        if names.is_empty() && d.snapshot.checks == state {
            lines.push(format!("A check {is}, and pabrica cannot tell which one."));
        }
        lines.extend(names.iter().map(|n| match required.get(*n) {
            Some(false) => format!("{n} {is}, not required"),
            _ => format!("{n} {is}, and pabrica cannot tell if it is required"),
        }));
    }
    if d.checks_cut {
        lines.push("pabrica could not read all checks.".into());
    }
    lines
}

/// The first open check that stops a merge: a required one, or any when I am not the one who asks.
fn check_stop(d: &PrDetail, required: &HashMap<String, bool>, mine: bool) -> Option<String> {
    for (state, is) in [
        (CheckRollup::Failure, "failed"),
        (CheckRollup::Pending, "is still running"),
    ] {
        let names = check_names(d, state);
        let must = names.iter().filter(|n| required.get(**n) == Some(&true));
        let must: Vec<&str> = must.copied().collect();
        if !must.is_empty() {
            return Some(format!("a required check {is}: {}", must.join(", ")));
        }
        if !mine && !names.is_empty() {
            return Some(format!("a check {is}: {}", names.join(", ")));
        }
        if !mine && d.snapshot.checks == state {
            return Some(format!("a check {is}"));
        }
    }
    (!mine && d.checks_cut).then(|| "pabrica could not read all checks".into())
}

fn still_checking(s: &PrSnapshot) -> bool {
    s.host == HostMerge::Checking
        || (s.host == HostMerge::Silent && s.mergeable == Mergeable::Unknown)
}

/// How often, and how long apart, to ask again while the host works out if it can merge.
const MERGE_TRIES: u32 = 5;
const MERGE_WAIT: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 2000 });

fn merge_key(pr: &PrRef) -> String {
    format!("merge:{pr}")
}

async fn read_for_merge(p: &dyn Provider, ask: &MergeAsk) -> Result<MergeRead, EngineError> {
    let d = p.pr_detail(&ask.pr, true).await.map_err(remote)?;
    let required = match ask.mine && has_open_checks(&d.snapshot) {
        // Without an answer the question says that pabrica cannot tell.
        true => p.required_checks(&ask.pr).await.unwrap_or_default(),
        false => HashMap::new(),
    };
    Ok((d, required))
}

/// What changed since I was asked, if it must stop the merge.
fn merge_stop(d: &PrDetail, required: &HashMap<String, bool>, ask: &MergeAsk) -> Option<String> {
    let s = &d.snapshot;
    if s.state == PrState::Open
        && s.head_sha == ask.sha
        && let Some(why) = check_stop(d, required, ask.mine)
    {
        return Some(why);
    }
    let asked = ask.review.unwrap_or(ReviewDecision::Approved);
    Some(match s.review {
        _ if s.state == PrState::Merged => "it is already merged".into(),
        _ if s.state == PrState::Closed => "the PR was closed".into(),
        _ if s.head_sha != ask.sha => "it has new commits since you were asked".into(),
        // The question said that there is no approval, and I said yes to that.
        now if now == asked || now == ReviewDecision::Approved => return None,
        ReviewDecision::ChangesRequested => "changes were requested".into(),
        _ => "it is no longer approved".into(),
    })
}

impl Core {
    /// Only the human merges (D11), only the head they approved, after an `app.confirm`.
    pub(super) fn ask_merge(&mut self, pr: PrRef, method: MergeMethod, mine: bool, reply: ReplyTx) {
        let now = self.now();
        let snap = self.state.pr_snapshot(&pr);
        let review = snap.map(|s| s.review);
        let unsure = |s: &PrSnapshot| has_open_checks(s) || s.mergeable == Mergeable::Unknown;
        let read_first = mine && snap.is_some_and(unsure);
        let sha = match self.state.approved_merge_sha(&pr, mine, now) {
            Ok(sha) => sha,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let ask = MergeAsk {
            pr,
            method,
            sha,
            review,
            mine,
            told: None,
            reply,
        };
        // The question names the open checks, and is asked only when it can merge.
        match read_first {
            true => self.check_merge(ask),
            false => self.ask_about(ask, Vec::new(), now),
        }
    }

    /// The one question before a merge. `open` are its lines about checks.
    fn ask_about(&mut self, mut ask: MergeAsk, open: Vec<String>, now: Timestamp) {
        let (pr, method, mine) = (ask.pr.clone(), ask.method, ask.mine);
        let id = NotificationId::new().0;
        let snap = self.state.pr_snapshot(&pr);
        self.bus.publish(Event::ConfirmRequest {
            id: id.clone(),
            title: merge_question(snap, &pr, method, &ask.sha, mine, &open),
            command: Box::new(Command::PrMerge {
                pr: pr.clone(),
                method,
            }),
            per_connection: false,
            mine,
        });
        ask.told = Some(open);
        self.confirms.insert(id, (ask, now));
    }

    /// I said yes. The PR is read once more first, because a merge cannot be undone.
    fn check_merge(&mut self, ask: MergeAsk) {
        let Some(p) = self.provider(&ask.pr.provider) else {
            let e = EngineError::not_found(format!("provider {}", ask.pr.provider));
            let _ = ask.reply.send(Err(e));
            return;
        };
        let host = host_name(&ask.pr.provider);
        let label = format!(
            "Asking {host} if it can merge {}#{}",
            ask.pr.repo, ask.pr.number
        );
        self.set_activity(merge_key(&ask.pr), Some(label));
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let mut read = read_for_merge(&*p, &ask).await;
            for _ in 0..MERGE_TRIES {
                match &read {
                    // GitHub needs a moment, for example after another PR in the repo merged.
                    Ok((d, required))
                        if still_checking(&d.snapshot)
                            && merge_stop(d, required, &ask).is_none() => {}
                    _ => break,
                }
                tokio::time::sleep(MERGE_WAIT).await;
                read = read_for_merge(&*p, &ask).await;
            }
            let _ = tx.send(Internal::MergeChecked(Box::new((ask, read))));
        });
    }

    /// Merges if the PR is still what I said yes to. Asks me again when another check is open.
    pub(super) fn merge_checked(
        &mut self,
        ask: MergeAsk,
        read: Result<MergeRead, EngineError>,
        now: Timestamp,
    ) {
        self.set_activity(merge_key(&ask.pr), None);
        let conflict = |why: String| EngineError::new(ErrorCode::Conflict, why);
        let mut open = Vec::new();
        let go = match read {
            Err(e) => Err(EngineError::new(
                e.code,
                format!(
                    "Could not read the PR, so nothing was merged: {}",
                    e.message
                ),
            )),
            Ok((d, required)) => {
                let changed = merge_stop(&d, &required, &ask);
                self.state.on_pr_detail(d.clone(), now);
                // A poll can tell of a dismissal while the read runs, so look at what is kept too.
                let kept = self.state.pr_snapshot(&ask.pr).cloned();
                let snapshot = kept.unwrap_or_else(|| d.snapshot.clone());
                let d = PrDetail { snapshot, ..d };
                open = open_lines(&d, &required);
                let host = host_name(&ask.pr.provider);
                match changed.or_else(|| merge_stop(&d, &required, &ask)) {
                    Some(why) => Err(conflict(format!("Nothing was merged: {why}"))),
                    None if still_checking(&d.snapshot) => Err(conflict(format!(
                        "{host} is still checking if this PR can merge, so nothing was merged. \
                         Try again in a moment."
                    ))),
                    None if let HostMerge::Refuses(why) = &d.snapshot.host => Err(conflict(
                        format!("{host} does not merge this PR yet: {why}. Nothing was merged."),
                    )),
                    None => self
                        .state
                        .approved_merge_sha(&ask.pr, ask.mine, now)
                        .and_then(|sha| match sha == ask.sha {
                            true => Ok(()),
                            false => Err(conflict("The PR head changed".into())),
                        }),
                }
            }
        };
        if let Err(e) = go {
            let _ = ask.reply.send(Err(e));
            return;
        }
        let known = (ask.told.as_ref()).is_some_and(|t| open.iter().all(|l| t.contains(l)));
        if !known {
            self.ask_about(ask, open, now);
            return;
        }
        let target = EntityRef::Pr(ask.pr.clone());
        let merged = IntegrationEvent::new(target, EventKind::PrMerged, now);
        let action = ProviderAction::Merge {
            pr: ask.pr,
            method: ask.method,
            sha: Some(ask.sha),
        };
        self.act(action, ask.reply, Some(merged));
    }

    /// Runs a command that passed every check.
    pub(super) async fn execute(&mut self, command: Command, reply: ReplyTx) {
        let now = self.now();
        use Command::*;
        let result: Result<Reply, EngineError> = match command {
            Demo(cmd) => self.demo(cmd, now),
            LogsSetView(_) if !self.deps.config.current().features.logs => {
                Err(crate::devops::logs_off())
            }
            c @ (LspOpen { .. }
            | LspChange { .. }
            | LspClose { .. }
            | LspRequest { .. }
            | LspStop { .. }) => {
                self.lsp(c, reply);
                return;
            }
            Search(q) => {
                let mut hits: Vec<SearchHit> =
                    short_ref_hit(&q, &self.state.rows, &self.state.tasks)
                        .into_iter()
                        .collect();
                hits.extend(self.state.link_hits(&q));
                hits.extend(self.state.history_pr_hits(&q));
                let found = match self.deps.store.search(&q).await {
                    Ok(Some(found)) => found,
                    _ => self.state.search_local(&q),
                };
                let new = |h: &SearchHit| hits.iter().all(|x| x.target != h.target);
                let found: Vec<_> = found.into_iter().filter(new).collect();
                hits.extend(found);
                self.state.name_rows(&mut hits);
                Ok(Reply::SearchHits(hits))
            }
            SearchRemote { text, providers } => {
                let ps: Vec<Arc<dyn Provider>> = self
                    .providers
                    .iter()
                    .filter(|(id, _)| providers.is_empty() || providers.contains(id))
                    .map(|(_, l)| l.provider.clone())
                    .collect();
                tokio::spawn(async move {
                    let all = futures::future::join_all(ps.iter().map(|p| p.search(&text))).await;
                    let hits = all.into_iter().filter_map(Result::ok).flatten().collect();
                    let _ = reply.send(Ok(Reply::RemoteHits(hits)));
                });
                return;
            }
            SessionTranscript { id, after } => self
                .deps
                .store
                .transcript(&id, after)
                .await
                .map(Reply::Transcript)
                .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string())),
            PrGet { pr, fresh } => return self.fetch_pr(pr, fresh, Some(reply)),
            PrRefresh { pr } => {
                self.refresh_pr(pr);
                Ok(Reply::Ok)
            }
            PrRefreshAll => {
                for p in self.providers.values() {
                    p.provider.make_all_due();
                    if let Some(h) = &p.poll {
                        h.refresh_now();
                    }
                }
                Ok(Reply::Ok)
            }
            PrMarkReady { pr } => {
                // The UI sends `task.close` then `pr.mark_ready`; the second must not act again.
                if !self.state.needs_mark_ready(&pr) {
                    Ok(Reply::Ok)
                } else {
                    if self.provider(&pr.provider).is_some() {
                        self.state.marked_ready.insert(pr.clone());
                    }
                    return self.act(ProviderAction::MarkReady(pr), reply, None);
                }
            }
            PrMerge { pr, method } => return self.ask_merge(pr, method, false, reply),
            // Window only (the access table): I typed it and saw the draft before Post reply.
            PrReply {
                pr,
                thread_id,
                body,
            } => {
                if body.trim().is_empty() || thread_id.trim().is_empty() {
                    Err(EngineError::new(
                        ErrorCode::InvalidParams,
                        "a reply needs a thread and some text",
                    ))
                } else {
                    let thread_id = Some(thread_id);
                    return self.act(
                        ProviderAction::Reply {
                            pr,
                            thread_id,
                            body,
                        },
                        reply,
                        None,
                    );
                }
            }
            AppConfirm {
                id,
                allow,
                for_connection,
            } if self.approvals.contains_key(&id) => {
                if let Some(a) = self.approvals.remove(&id) {
                    if !allow {
                        let msg = "The user denied this call in the pabrica window";
                        let _ = a.reply.send(Err(EngineError::new(ErrorCode::Denied, msg)));
                    } else {
                        if for_connection && let Some(c) = a.connection {
                            self.allowed.insert(c, now + chrono::Duration::minutes(10));
                        }
                        self.approved.push((a.command, a.reply, a.what));
                    }
                }
                Ok(Reply::Ok)
            }
            AppConfirm { id, allow, .. } if self.plans.contains_key(&id) => {
                self.plan_answered(&id, allow);
                Ok(Reply::Ok)
            }
            AppConfirm { id, allow, .. } => match self.confirms.remove(&id) {
                Some((ask, _)) => {
                    if allow {
                        self.check_merge(ask);
                    } else {
                        let msg = "The merge was not confirmed";
                        let _ = (ask.reply).send(Err(EngineError::new(ErrorCode::Denied, msg)));
                    }
                    Ok(Reply::Ok)
                }
                None => Err(EngineError::not_found(format!("confirmation {id}"))),
            },
            WorkItemGet { wi, fresh } => {
                let Some(p) = self.provider(&wi.provider) else {
                    let _ = reply.send(Err(EngineError::not_found(format!(
                        "provider {}",
                        wi.provider
                    ))));
                    return;
                };
                let target = EntityRef::WorkItem(wi.clone());
                if let Some(e) = self.failed_lately(&*p, &target).filter(|_| !fresh) {
                    let _ = reply.send(Err(e));
                    return;
                }
                let (tx, clock) = (self.tx.clone(), self.deps.clock.clone());
                let failed = self.failed_details.clone();
                tokio::spawn(async move {
                    let r = p.work_item_detail(&wi, fresh).await.map_err(remote);
                    effects::note_detail(&failed, target, r.as_ref().err(), clock.now());
                    let served = r.as_ref().ok().and_then(|d| cache_served(d, wi));
                    if let Ok(d) = &r {
                        let _ = tx.send(Internal::WorkItemDetail(Box::new(d.clone())));
                    }
                    let _ = reply.send(r.map(|d| Reply::WorkItem(Box::new(d))));
                    if let Some(m) = served {
                        let _ = tx.send(m);
                    }
                });
                return;
            }
            WorkItemChecks => return self.wi_checks(None, reply),
            WorkItemFix { key, size } => return self.wi_checks(Some((key, size)), reply),
            PrSkill { pr, skill } => self.pr_skill(pr, skill, now),
            PrFindings { pr } => Ok(self.pr_findings(&pr)),
            PrPage { pr } => self.pr_page(&pr),
            InboxGet => self.ghplus_view(false, now),
            InboxRows { prs } => return self.inbox_rows(prs, now, reply),
            RobotJobs => self.ghplus_view(true, now),
            ImageGet { provider, url } => {
                let Some(p) = self.provider(&provider) else {
                    let _ = reply.send(Err(EngineError::not_found(format!("provider {provider}"))));
                    return;
                };
                tokio::spawn(async move {
                    let r = p.fetch_image(&url).await.map_err(remote);
                    let _ = reply.send(r.map(|img| Reply::Image {
                        content_type: Some(img.content_type.into()),
                        bytes: img.bytes,
                    }));
                });
                return;
            }
            WebIcon { url } => {
                let opts = self.web_options();
                tokio::spawn(async move {
                    let r = async {
                        let http = pabrica_integrations::ReqwestTransport::new(&opts)?;
                        pabrica_integrations::web::icon(&http, &url).await
                    };
                    let _ = reply.send(r.await.map_err(web_error).map(|i| Reply::Image {
                        content_type: Some(i.content_type.into()),
                        bytes: i.bytes,
                    }));
                });
                return;
            }
            WebTitle { url } => {
                let opts = self.web_options();
                tokio::spawn(async move {
                    let r = async {
                        let http = pabrica_integrations::ReqwestTransport::new(&opts)?;
                        pabrica_integrations::web::page_title(&http, &url).await
                    };
                    let _ = reply.send(
                        r.await
                            .map_err(web_error)
                            .map(|title| Reply::WebTitle { title }),
                    );
                });
                return;
            }
            ConfigGet => serde_json::to_value(&*self.deps.config.current())
                .map(Reply::Config)
                .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string())),
            ConfigPatch { patch } => {
                let r = self.deps.config.patch(patch).await;
                self.config_applied(r)
            }
            ConfigProblems => Ok(Reply::ConfigProblems(self.deps.config.problems())),
            SecretSet { key, value } => {
                let r = self.secrets(|s| s.set(&key, &value).map(|_| Reply::Ok));
                self.reconcile_providers();
                r
            }
            SecretDelete { key } => {
                // Kept in memory for the undo toast only; never written or logged.
                let mut old = None;
                let r = self.secrets(|s| {
                    old = s.get(&key)?;
                    s.delete(&key).map(|_| Reply::Ok)
                });
                if let (Ok(_), Some(v)) = (&r, old) {
                    let kept = crate::state::trash::Kept::Secret(v);
                    self.state.trash.put(Trashed::Secret { key }, kept, now);
                }
                self.reconcile_providers();
                r
            }
            TrashRestore {
                item: Trashed::Secret { key },
            } => {
                let item = Trashed::Secret { key: key.clone() };
                let r = match self.state.trash.take(&item, now) {
                    Ok(crate::state::trash::Kept::Secret(v)) => {
                        self.secrets(|s| s.set(&key, &v).map(|_| Reply::Ok))
                    }
                    Ok(_) => Ok(Reply::Ok),
                    Err(e) => Err(e),
                };
                self.reconcile_providers();
                r
            }
            SecretStatus { keys } => {
                let keys = if keys.is_empty() {
                    let cfg = self.deps.config.current();
                    cfg.integrations.ids().iter().map(secret_key_for).collect()
                } else {
                    keys
                };
                self.secrets(|s| {
                    keys.into_iter()
                        .map(|key| {
                            s.get(&key).map(|v| SecretState {
                                set: v.is_some(),
                                key,
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()
                        .map(Reply::Secrets)
                })
            }
            ThemeList => self.themes(|t| Ok::<_, String>(Reply::Themes(t.list()))),
            ThemeGet { name } => {
                let name = name.unwrap_or_else(|| self.active_theme());
                self.themes(|t| t.load(&name).map(|th| Reply::Theme(Box::new(th))))
            }
            ThemeSave(theme) => {
                self.themes(|t| t.save(&theme).map(|path| Reply::ThemeSaved { path }))
            }
            ThemeSet { name } => {
                match self.themes(|t| t.load(&name).map(|th| Reply::Theme(Box::new(th)))) {
                    Ok(Reply::Theme(theme)) => {
                        let r = self.deps.config.set("app.theme", name.into()).await;
                        let r = self.config_applied(r);
                        if r.is_ok() {
                            self.state.out.events.push(Event::ThemeChanged { theme });
                        }
                        r
                    }
                    other => other,
                }
            }
            AutostartGet => self
                .deps
                .autostart
                .is_enabled()
                .map(|enabled| Reply::Autostart { enabled })
                .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string())),
            AutostartSet { enabled } => match self.deps.autostart.set_enabled(enabled) {
                Ok(()) => {
                    let r = self
                        .deps
                        .config
                        .set("app.launch_at_login", enabled.into())
                        .await;
                    self.config_applied(r)
                }
                Err(e) => Err(EngineError::new(ErrorCode::Internal, e.to_string())),
            },
            AttachmentAdd { todo, name, bytes } => self.attach(todo, name, bytes).await,
            IntegrationTest { draft } => {
                let deps = self.deps.clone();
                tokio::spawn(async move {
                    let cfg = deps.config.current();
                    let secrets = deps.secrets.as_deref();
                    let connector = deps.connector.as_ref();
                    let r = crate::connect::test_draft(connector, secrets, &cfg, &draft)
                        .await
                        .map(Reply::Identity)
                        .map_err(|m| EngineError::new(ErrorCode::Remote, m));
                    let _ = reply.send(r);
                });
                return;
            }
            IntegrationStatus => Ok(self.integration_status()),
            BackupList => Ok(Reply::Backups(crate::backup::list(
                &self.deps.options.data_dir,
            ))),
            BackupNow => {
                let o = &self.deps.options;
                let today = now.with_timezone(&chrono::Local).date_naive();
                self.deps
                    .store
                    .backup_now(o.data_dir.clone(), o.config_dir.clone(), today)
                    .await
                    .map(|_| Reply::Ok)
                    .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string()))
            }
            BackupOffer => Ok(Reply::RestoreOffer(self.deps.options.restore_offer.clone())),
            BackupRestore {
                name,
                config_only: true,
            } => {
                let o = &self.deps.options;
                let stamp = now.with_timezone(&chrono::Local).format("%Y%m%d-%H%M%S");
                crate::backup::restore_config(&o.data_dir, &o.config_dir, &name, &stamp.to_string())
                    .map(|_| Reply::Ok)
                    .map_err(|e| EngineError::new(ErrorCode::InvalidParams, format!("{e:#}")))
            }
            BackupRestore { name, .. } => {
                crate::backup::stage_restore(&self.deps.options.data_dir, &name)
                    .map(|_| Reply::Ok)
                    .map_err(|e| EngineError::new(ErrorCode::InvalidParams, format!("{e:#}")))
            }
            CacheClear => self
                .deps
                .store
                .clear_http_cache()
                .await
                .map(|_| Reply::Ok)
                .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string())),
            ChatList => Ok(self.chats.list()),
            ChatCreate => Ok(self.chats.create(now)),
            ChatGet { id } => self.chats.get(&id),
            ChatSend {
                chat,
                text,
                context,
            } => self.chats.send(&chat, text, context, now),
            ChatConfirm {
                chat,
                call_id,
                allow,
            } => self.chats.confirm(&chat, &call_id, allow),
            ChatStop { chat } => self.chats.stop(&chat, now),
            ChatDelete { id } => self.chats.delete(&id),
            ChatSetAllowWrites { chat, allow } => {
                let asks = |c: &pabrica_core::ToolCallView| {
                    self.state.chat_asks_api(&c.method, c.params.clone())
                };
                self.chats.set_allow_writes(&chat, allow, asks, now)
            }
            ChatFor { target, fresh } => self.chats.for_subject(target, fresh, now),
            ChatApprove {
                chat,
                message,
                proposal,
                approve: false,
                ..
            } => self.chats.reject(&chat, &message, &proposal),
            ChatApprove {
                chat,
                message,
                proposal,
                body,
                ..
            } => return self.post_card(chat, message, proposal, body, reply),
            PrDiff { pr } => {
                let Some(p) = self.provider(&pr.provider) else {
                    let _ = reply.send(Err(EngineError::not_found(format!(
                        "provider {}",
                        pr.provider
                    ))));
                    return;
                };
                tokio::spawn(async move {
                    let r = p.pr_diff(&pr).await.map_err(remote);
                    let _ = reply.send(r.map(|t| Reply::Diff(Box::new(PrDiffText::capped(t)))));
                });
                return;
            }
            // The server streams; it asks here first so the token and access checks apply.
            EventsSubscribe { .. } => Ok(Reply::Ok),
            UsageSummary { range } => {
                crate::usage::summary(&self.deps.store, &self.state, range, now).await
            }
            IncidentOnCall => Ok(Reply::OnCall(self.state.on_call(now))),
            c if crate::pagerduty::handles(&c) => {
                let tx = self.tx.clone();
                let after = move |a| {
                    let _ = tx.send(Internal::PagerDutyAfter(a));
                };
                crate::pagerduty::command(&self.state.incidents, c, self.pd_deps(), after, reply);
                return;
            }
            c if crate::devops::handles(&c) => {
                let devops = self.deps.devops.clone();
                let tx = self.tx.clone();
                let checked = move |h| {
                    let _ = tx.send(Internal::DevopsChecked(h));
                };
                let cfg = self.deps.config.current();
                let secrets = self.deps.secrets.clone();
                crate::devops::spawn(devops, c, cfg, secrets, now, reply, checked);
                return;
            }
            c if crate::rest::handles(&c) => {
                let dir = pabrica_config::rest_dir(&self.deps.options.config_dir);
                let cfg = self.deps.config.current();
                let refuse = self.from_chat.then(|| crate::tfs_routes::hosts(&cfg));
                crate::rest::spawn(c, cfg, dir, self.deps.secrets.clone(), refuse, reply);
                return;
            }
            ActionsList(f) => {
                self.log.flush().await;
                self.deps
                    .store
                    .actions(&f)
                    .await
                    .map(|mut all| {
                        // Lines from before 2026-12-23 are stored with whole addresses.
                        all.iter_mut().for_each(ActionRecord::cut_urls);
                        Reply::Actions(all)
                    })
                    .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string()))
            }
            // `command` already logged these.
            ActionsRecord { .. } | ActionsRecordMany { .. } => Ok(Reply::Ok),
            RowUpdateBranch { id } => match self.state.row(&id) {
                Ok(r) if r.pr.is_none() => {
                    Err(EngineError::new(ErrorCode::Rule, "The row has no PR."))
                }
                Ok(r) if self.state.untrusted(r) => Err(EngineError::new(
                    ErrorCode::Rule,
                    "This is someone else's PR: pabrica does not push to it.",
                )),
                Ok(r) => {
                    self.update_branch(r.clone(), reply);
                    return;
                }
                Err(e) => Err(e),
            },
            RowFolder { id } => match self.state.row(&id) {
                Ok(r) => {
                    self.row_folder(r.clone(), reply);
                    return;
                }
                Err(e) => Err(e),
            },
            TerminalOpen {
                target: TerminalTarget::Shell { row },
                size,
            } => match self.state.row(&row).cloned() {
                Ok(r) => match self.state.terminal_opens(&row) {
                    Ok(()) => {
                        self.open_shell(r, size, reply);
                        return;
                    }
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            },
            TerminalOpen {
                target: TerminalTarget::Local { cwd },
                size,
            } => {
                let dir = cwd
                    .map(std::path::PathBuf::from)
                    .filter(|p| p.is_dir())
                    .or_else(|| {
                        std::env::var_os("USERPROFILE")
                            .or_else(|| std::env::var_os("HOME"))
                            .map(Into::into)
                    })
                    .unwrap_or_else(|| ".".into());
                let r = self.start_terminal(PtySpec::shell(dir, size), None, None);
                if let Ok(Reply::Terminal { id }) = &r
                    && let Some(t) = self.terminals.get_mut(id)
                {
                    t.local = true;
                }
                r
            }
            TerminalOpen {
                target: TerminalTarget::Session { id },
                size,
            } => match self.session_terminal_opens(&id) {
                Err(e) => Err(e),
                Ok(Some(folder)) => {
                    let (tx, deps) = (self.tx.clone(), self.deps.clone());
                    tokio::spawn(async move {
                        let container = deps.containers.attach(&folder).await;
                        let _ = tx.send(Internal::TakeOverReady {
                            session: id,
                            container,
                            size,
                            reply,
                        });
                    });
                    return;
                }
                Ok(None) => {
                    let row = self.state.row_of_session(&id);
                    let r = self.open_session_terminal(id, size, None, now);
                    if let Some(row) = row {
                        self.state.terminal_opened(&row);
                    }
                    r
                }
            },
            TerminalInput { id, bytes } => self.to_terminal(id, PtyInput::Bytes(bytes)),
            TerminalResize { id, size } => {
                let r = self.to_terminal(id, PtyInput::Resize(size));
                // The view has subscribed by its first resize; release what was buffered.
                if let Some(ready) = self.terminals.get_mut(&id).and_then(|t| t.ready.take()) {
                    let _ = ready.send(());
                }
                r
            }
            TerminalClose { id } => self.close_terminal(id, now),
            SessionHandBack { id } => match self.terminal_of(&id) {
                Some(t) => self.close_terminal(t, now),
                None => {
                    self.state.hand_back(&id, now);
                    Ok(Reply::Ok)
                }
            },
            other => {
                let mut r = self.state.handle(other, now);
                // Temp runs live outside the state: chats here, set-up prompts in the registry.
                if let Ok(Reply::Orchestrator(o)) = &mut r {
                    o.temp = self
                        .chats
                        .temp()
                        .into_iter()
                        .chain(crate::temp::list())
                        .collect();
                }
                r
            }
        };
        let _ = reply.send(result);
    }

    /// `chat.approve`: posts a chat card through the subject's provider, off the loop.
    pub(super) fn post_card(
        &mut self,
        chat: ChatId,
        message: MessageId,
        proposal: String,
        body: Option<String>,
        reply: ReplyTx,
    ) {
        let taken = self
            .chats
            .take_for_posting(&chat, &message, &proposal, body);
        let (subject, action, footer) = match taken {
            Ok(t) => t,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let provider_id = match &subject {
            EntityRef::Pr(pr) => pr.provider.clone(),
            EntityRef::WorkItem(wi) => wi.provider.clone(),
            _ => ProviderId::from(""),
        };
        let refresh = match &subject {
            EntityRef::Pr(pr) => Some(pr.clone()),
            _ => None,
        };
        let tx = self.tx.clone();
        let p = self.provider(&provider_id);
        tokio::spawn(async move {
            let result = match p {
                Some(p) => crate::chat::post(p, subject, action.clone(), footer).await,
                None => Err(format!("no signed-in account for {provider_id}")),
            };
            let answer = result
                .clone()
                .map(|_| Reply::Ok)
                .map_err(|e| EngineError::new(ErrorCode::Remote, e));
            let _ = tx.send(Internal::CardPosted {
                chat,
                message,
                proposal,
                action,
                result,
                refresh,
            });
            let _ = reply.send(answer);
        });
    }

    /// Runs a provider action off the loop; `then` is fed back in when it succeeds.
    pub(super) fn act(
        &self,
        action: ProviderAction,
        reply: ReplyTx,
        then: Option<IntegrationEvent>,
    ) {
        let pr = action.pr().clone();
        let Some(p) = self.provider(&pr.provider) else {
            let _ = reply.send(Err(EngineError::not_found(format!(
                "provider {}",
                pr.provider
            ))));
            return;
        };
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let ready = matches!(action, ProviderAction::MarkReady(_));
            let r = p.act(action).await.map_err(remote);
            if ready && r.is_ok() {
                let _ = tx.send(Internal::MarkedReady(pr.clone()));
            }
            if ready && let Err(e) = &r {
                let error = e.message.clone();
                let _ = tx.send(Internal::MarkReadyFailed {
                    pr: pr.clone(),
                    error,
                    notify: false,
                });
            }
            match (&r, then) {
                (Ok(ActOutcome::Queued), _) => {
                    let _ = tx.send(Internal::MergeQueued(pr));
                }
                (Ok(_), Some(ev)) => {
                    let _ = tx.send(Internal::Integration(vec![ev]));
                }
                _ => {}
            }
            let _ = reply.send(r.map(|_| Reply::Ok));
        });
    }

    /// Live health, plus a line for each configured account that is not connected.
    pub(super) fn integration_status(&self) -> Reply {
        let mut list: Vec<IntegrationHealth> = self.state.health.values().cloned().collect();
        for id in self.deps.config.current().integrations.ids() {
            if list.iter().any(|h| h.id == id) {
                continue;
            }
            let running = self.provider(&id).is_some();
            let (state, message) = if running {
                (HealthState::Unreachable, "Not checked yet")
            } else {
                (HealthState::AuthFailed, "Not connected: save a token")
            };
            let identity = self
                .state
                .identities
                .iter()
                .find(|i| i.provider == id)
                .map(|i| i.login.clone());
            list.push(IntegrationHealth {
                id,
                state,
                identity,
                last_poll: None,
                rate: None,
                message: Some(message.into()),
            });
        }
        list.sort_by(|a, b| a.id.cmp(&b.id));
        Reply::Integrations(list)
    }

    pub(super) fn config_applied(
        &mut self,
        r: Result<Arc<pabrica_config::Config>, pabrica_config::ConfigError>,
    ) -> Result<Reply, EngineError> {
        match r {
            Ok(c) => {
                self.state.apply_config(&c);
                self.state.out.events.push(Event::ConfigChanged);
                self.reconcile_providers();
                Ok(Reply::Ok)
            }
            Err(e) => Err(EngineError::new(ErrorCode::InvalidParams, e.to_string())),
        }
    }

    pub(super) fn active_theme(&self) -> String {
        let cfg = self.deps.config.current();
        cfg.app.theme.name_for(Appearance::Dark).to_owned()
    }

    pub(super) fn secrets<E: std::fmt::Display>(
        &self,
        f: impl FnOnce(&dyn SecretStore) -> Result<Reply, E>,
    ) -> Result<Reply, EngineError> {
        let s = self
            .deps
            .secrets
            .as_ref()
            .ok_or_else(|| EngineError::unsupported("secret"))?;
        f(s.as_ref()).map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string()))
    }

    pub(super) fn themes<E: std::fmt::Display>(
        &self,
        f: impl FnOnce(&dyn ThemeApi) -> Result<Reply, E>,
    ) -> Result<Reply, EngineError> {
        let t = self
            .deps
            .themes
            .as_ref()
            .ok_or_else(|| EngineError::unsupported("theme"))?;
        f(t.as_ref()).map_err(|e| EngineError::new(ErrorCode::NotFound, e.to_string()))
    }

    pub(super) async fn attach(
        &mut self,
        todo: TodoId,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<Reply, EngineError> {
        if !self.state.todos.iter().any(|t| t.id == todo) {
            return Err(EngineError::not_found(format!("todo {todo}")));
        }
        // Keep only the file name, so a name can never climb out of the folder.
        let file = std::path::Path::new(&name)
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
            .filter(|f| !f.is_empty())
            .ok_or_else(|| EngineError::new(ErrorCode::InvalidParams, "bad file name"))?;
        let dir = self
            .deps
            .options
            .data_dir
            .join("attachments")
            .join(todo.as_str());
        let io = |e: std::io::Error| EngineError::new(ErrorCode::Internal, e.to_string());
        tokio::fs::create_dir_all(&dir).await.map_err(io)?;
        tokio::fs::write(dir.join(&file), bytes).await.map_err(io)?;
        Ok(Reply::Attachment {
            url: format!("attachment://{todo}/{file}"),
        })
    }
}

#[cfg(test)]
mod merge_stop_tests {
    use super::*;

    /// Only I may merge past a check that failed, and only past an optional one.
    #[test]
    fn a_client_or_agent_stops_at_any_failed_check() {
        let mut snapshot = pabrica_core::fixtures::FakeState::sample().prs.remove(0);
        snapshot.state = PrState::Open;
        snapshot.checks = CheckRollup::Failure;
        let d: PrDetail = serde_json::from_value(serde_json::json!({
            "snapshot": snapshot, "author": "sam", "body_md": "",
            "checks": [{ "name": "lint-docs", "state": "failure" }],
            "threads": [], "comments": [], "labels": [], "from_cache": false,
        }))
        .unwrap();
        for (mine, required, stops) in [
            (false, None, Some("a check failed: lint-docs")),
            (false, Some(false), Some("a check failed: lint-docs")),
            (true, None, None),
            (true, Some(false), None),
            (true, Some(true), Some("a required check failed: lint-docs")),
        ] {
            let (reply, _rx) = flume::bounded(1);
            let ask = MergeAsk {
                pr: d.snapshot.pr.clone(),
                method: MergeMethod::Squash,
                sha: d.snapshot.head_sha.clone(),
                review: Some(d.snapshot.review),
                mine,
                told: None,
                reply,
            };
            let required = required.map(|r| ("lint-docs".to_owned(), r));
            let got = merge_stop(&d, &required.into_iter().collect(), &ask);
            assert_eq!(got.as_deref(), stops, "mine: {mine}");
        }
    }
}
