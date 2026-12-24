use super::*;

impl Core {
    pub(super) fn now(&self) -> Timestamp {
        self.deps.clock.now()
    }

    /// Timed upkeep, on the engine clock: usage windows, daily pruning and the PagerDuty poll.
    pub(super) fn on_tick(&mut self, now: Timestamp) {
        self.state.claude_limits.expire(now);
        if self
            .last_prune
            .is_none_or(|t| now - t >= chrono::Duration::days(1))
        {
            self.last_prune = Some(now);
            let a = crate::actions::system(
                ActionKind::Timer,
                "data.prune",
                None,
                serde_json::Value::Null,
                now,
            );
            self.log.record(a);
            self.prune(now);
        }
        self.poll_pagerduty(now);
        self.on_shift_tick(now);
        self.read_canaries(now);
    }

    /// Reads the canaries of open incidents that are due. One that cannot be read says so in its
    /// runbook, so here it is only logged.
    fn read_canaries(&mut self, now: Timestamp) {
        if self.next_canaries.is_some_and(|t| now < t) {
            return;
        }
        self.next_canaries = now.checked_add_signed(crate::canary::EVERY);
        let cfg = self.deps.config.current();
        let dir = self.deps.options.config_dir.join("runbooks");
        for w in crate::canary::watched(&self.state.incidents, &cfg, &dir) {
            let (devops, cfg, tx) = (self.deps.devops.clone(), cfg.clone(), self.tx.clone());
            tokio::spawn(async move {
                let envs = cfg.devops.by_region();
                match devops.canary(&envs, &w.env, &w.name).await {
                    Ok(runs) => {
                        let _ = tx.send(Internal::Canary(w, runs));
                    }
                    Err(e) => tracing::warn!("canary {}: {}", w.name, e.message),
                }
            });
        }
    }

    /// Raises due on-call shift alerts, and reads shifts again when due. PagerDuty off (or the
    /// DevOps page off) forgets the shifts, so no alert comes from an old read.
    pub(super) fn on_shift_tick(&mut self, now: Timestamp) {
        let cfg = self.deps.config.current();
        if !cfg.pagerduty.enabled || !cfg.features.devops {
            self.state.shifts.clear();
            self.state.note_on_call(now);
            return;
        }
        self.state.check_shifts(&cfg.pagerduty, now);
        self.state.note_on_call(now);
        let tx = self.tx.clone();
        self.pagerduty.tick_shifts(self.pd_deps(), now, move |r| {
            let _ = tx.send(Internal::Shifts(r));
        });
    }

    pub(super) fn poll_pagerduty(&mut self, now: Timestamp) {
        let tx = self.tx.clone();
        self.pagerduty.tick(self.pd_deps(), now, move |r| {
            let _ = tx.send(Internal::Incidents(r));
        });
    }

    pub(super) fn pd_deps(&self) -> crate::pagerduty::PdDeps {
        crate::pagerduty::PdDeps {
            config: self.deps.config.current(),
            secrets: self.deps.secrets.clone(),
            connector: self.deps.connector.clone(),
        }
    }

    /// A Verify matrix session's tool call with its live passwords hidden, before the log and the
    /// transcript see it (security review S12).
    pub(super) fn hide_verify_secrets(&self, session: &SessionId, event: AgentEvent) -> AgentEvent {
        let AgentEvent::ToolUse { name, summary } = event else {
            return event;
        };
        let kind = self
            .state
            .session(session)
            .and_then(|s| self.state.task(s.task_id.as_ref()?).ok())
            .map(|t| t.kind);
        let secrets = match kind {
            Some(k @ TaskKind::VerifyMatrix) => crate::verify::verify_secret_env(
                k,
                &self.deps.config.current().verification.environments,
                self.deps.secrets.as_deref(),
            ),
            _ => Vec::new(),
        };
        let summary = secrets
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .fold(summary, |s, (_, v)| s.replace(v.as_str(), "(hidden)"));
        AgentEvent::ToolUse { name, summary }
    }

    /// For `web.*`: plain fetches with no sign-in, through `network.proxy`.
    pub(super) fn web_options(&self) -> pabrica_integrations::TransportOptions {
        pabrica_integrations::TransportOptions {
            proxy: self.deps.config.current().network.proxy.clone(),
            timeout: Duration::from_secs(10),
            ..Default::default()
        }
    }

    /// Drops data past `data.*` retention, in memory and in the store. The action log stays.
    pub(super) fn prune(&mut self, now: Timestamp) {
        let data = self.deps.config.current().data.clone();
        self.state.prune(&data, now);
        let store = self.deps.store.clone();
        tokio::spawn(async move {
            if let Err(e) = store.prune(&data, now).await {
                tracing::warn!("pruning old data failed: {e}");
            }
        });
    }

    pub(super) fn provider(&self, id: &ProviderId) -> Option<Arc<dyn Provider>> {
        self.providers.get(id).map(|l| l.provider.clone())
    }

    /// Starts a provider (identity, then polling), replacing one with the same id.
    pub(super) fn add_provider(&mut self, p: Arc<dyn Provider>, built_from: Option<BuiltFrom>) {
        let id = p.id();
        self.remove_provider(&id);
        let poll = self.start_provider(p.clone());
        let live = LiveProvider {
            provider: p,
            built_from,
            poll,
        };
        // A new sign-in may see what the old one could not.
        if let Ok(mut f) = self.failed_details.lock() {
            f.retain(|t, _| provider_of(t) != Some(&id));
        }
        self.providers.insert(id, live);
    }

    /// Adds, changes or ends one piece of background work, and tells the board when that changes.
    pub(super) fn set_activity(&mut self, key: String, label: Option<String>) {
        let changed = match label {
            Some(l) => self.activities.insert(key, l.clone()) != Some(l),
            None => self.activities.remove(&key).is_some(),
        };
        if changed {
            let activities = self
                .activities
                .iter()
                .map(|(key, label)| Activity {
                    key: key.clone(),
                    label: label.clone(),
                })
                .collect();
            self.bus.publish(Event::Activity { activities });
        }
    }

    /// Why `target` failed to load a moment ago, unless there is a saved copy: a pane asks again
    /// after every board change, and a host that says no must not be asked each time.
    pub(super) fn failed_lately(
        &self,
        p: &dyn Provider,
        target: &EntityRef,
    ) -> Option<EngineError> {
        let (at, e) = self.failed_details.lock().ok()?.get(target)?.clone();
        let wait = !is_stale(Some(at), self.now(), FAILED_DETAIL_WAIT) && !p.has_copy(target);
        wait.then_some(e)
    }

    /// `target` loaded, whoever asked: it is not waiting out a failure any more.
    pub(super) fn loaded(&self, target: EntityRef, now: Timestamp) {
        super::effects::note_detail(&self.failed_details, target, None, now);
    }

    /// Refreshes a detail served stale from cache, once per freshness window, in the background
    /// (stale-while-revalidate). The fresh copy lands as `PrDetail` / `WorkItemDetail`.
    pub(super) fn revalidate(
        &mut self,
        target: EntityRef,
        fetched_at: Option<Timestamp>,
        now: Timestamp,
    ) {
        let max_age = detail_max_age(&target);
        let tried = self.revalidated_at.get(&target).copied();
        let changed = match &target {
            EntityRef::Pr(pr) => self.state.pr_snapshot(pr).map(|s| s.updated_at),
            _ => None,
        };
        let changed = changed.filter(|t| *t <= now);
        // A copy from before the last change I heard of is stale at any age.
        let old = |at: Option<Timestamp>| is_stale(at, now, max_age) || at < changed;
        if !old(fetched_at) || !old(tried) || self.revalidating.contains(&target) {
            return;
        }
        let Some(p) = provider_of(&target).and_then(|id| self.provider(id)) else {
            return;
        };
        self.revalidated_at
            .retain(|_, t| now - *t < chrono::Duration::minutes(10));
        self.revalidated_at.insert(target.clone(), now);
        self.revalidating.insert(target.clone());
        self.refresh_activity(&p.id());
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let msg = match &target {
                EntityRef::Pr(pr) => p
                    .pr_detail(pr, true)
                    .await
                    .map(|d| Internal::PrDetail(Box::new(d))),
                EntityRef::WorkItem(wi) => p
                    .work_item_detail(wi, true)
                    .await
                    .map(|d| Internal::WorkItemDetail(Box::new(d))),
                _ => Err(ProviderError::Unsupported),
            };
            match msg {
                Ok(m) => {
                    let _ = tx.send(m);
                }
                // The cached copy stays; the next try waits out the window.
                Err(e) => tracing::debug!("background refresh of {}: {e}", target.key()),
            }
            let _ = tx.send(Internal::Revalidated(target));
        });
    }

    /// "Refreshing 2 PRs from GitHub" while any of that host's details refresh in the background.
    pub(super) fn refresh_activity(&mut self, id: &ProviderId) {
        let mut round = Tracked::default();
        for t in self
            .revalidating
            .iter()
            .filter(|t| provider_of(t) == Some(id))
        {
            match t {
                EntityRef::Pr(pr) => round.hot_prs.push(pr.clone()),
                EntityRef::WorkItem(wi) => round.work_items.push(wi.clone()),
                _ => {}
            }
        }
        let busy = !round.hot_prs.is_empty() || !round.work_items.is_empty();
        let label = busy.then(|| activity_label("Refreshing", id, &round));
        self.set_activity(format!("refresh:{id}"), label);
    }

    /// Stops a provider's poller and forgets its health.
    pub(super) fn remove_provider(&mut self, id: &ProviderId) {
        // Dropping the entry drops its poller handle, which stops the loop.
        self.providers.remove(id);
        self.set_activity(poll_key(id), None);
        if self.state.health.remove(id).is_some() {
            self.state
                .out
                .events
                .push(Event::changed(Topic::Integrations, vec![]));
        }
    }

    /// Brings the account-built providers in line with the config and the saved tokens.
    /// Unchanged providers keep running; fixed ones are never touched.
    pub(super) fn reconcile_providers(&mut self) {
        let Some(factory) = self.deps.accounts.clone() else {
            return;
        };
        let cfg = self.deps.config.current();
        let accounts = crate::accounts(&cfg);
        let gone: Vec<ProviderId> = self
            .providers
            .iter()
            .filter(|(id, l)| l.built_from.is_some() && !accounts.iter().any(|a| &a.id() == *id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.remove_provider(&id);
        }
        for acct in accounts {
            let id = acct.id();
            let token = match crate::providers::account_token(&acct, self.deps.secrets.as_deref()) {
                Ok(Some(t)) => t,
                // A keystore or gh hiccup keeps what runs; only a missing token stops it.
                Err(e) => {
                    tracing::warn!("could not get the token for {id}: {e}");
                    if self.provider(&id).is_none() {
                        self.state.health.insert(
                            id.clone(),
                            IntegrationHealth {
                                id: id.clone(),
                                state: HealthState::AuthFailed,
                                identity: None,
                                last_poll: None,
                                rate: None,
                                message: Some(e),
                            },
                        );
                    }
                    continue;
                }
                Ok(None) => {
                    if self
                        .providers
                        .get(&id)
                        .is_some_and(|l| l.built_from.is_some())
                    {
                        self.remove_provider(&id);
                    }
                    continue;
                }
            };
            let from = (
                acct,
                crate::providers::token_hash(&token),
                cfg.network.proxy.clone(),
            );
            match self.providers.get(&id).map(|l| &l.built_from) {
                Some(None) => continue,
                Some(Some(have)) if have == &from => continue,
                _ => {}
            }
            match factory.build(&cfg, &from.0, &token) {
                Ok(p) => self.add_provider(p, Some(from)),
                Err(e) => {
                    tracing::warn!("{id} is off: {e}");
                    self.remove_provider(&id);
                }
            }
        }
    }

    /// Fetches the identity, then polls through S3's poller (backoff, quota, jitter) until
    /// the handle is dropped.
    pub(super) fn start_provider(&self, p: Arc<dyn Provider>) -> Option<PollerHandle> {
        self.fetch_identity(p.clone());
        let every = self.deps.options.poll_every?;
        let id = p.id();
        let mut all = self.tracked.subscribe();
        let (mine_tx, mine_rx) = watch::channel(tracked_for(&all.borrow_and_update(), &id));
        let (out_tx, out_rx) = flume::unbounded::<PollUpdate>();
        let cfg = PollerConfig {
            interval: every,
            ..PollerConfig::default()
        };
        let (started_tx, started_rx) = flume::unbounded();
        let handle = poller::spawn_reporting(p, cfg, mine_rx, out_tx, Some(started_tx));
        let started = self.tx.clone();
        tokio::spawn(async move {
            while let Ok((id, round)) = started_rx.recv_async().await {
                if started.send(Internal::PollStarted(id, round)).is_err() {
                    break;
                }
            }
        });
        // Hands this provider its share of what is tracked, until the poller stops.
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = all.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let t = tracked_for(&all.borrow_and_update(), &id);
                        mine_tx.send_if_modified(|m| std::mem::replace(m, t.clone()) != t);
                    }
                    _ = mine_tx.closed() => break,
                }
            }
        });
        let tx = self.tx.clone();
        tokio::spawn(async move {
            while let Ok(u) = out_rx.recv_async().await {
                if tx.send(Internal::Polled(u.health)).is_err() {
                    break;
                }
                if !u.events.is_empty() && tx.send(Internal::Integration(u.events)).is_err() {
                    break;
                }
                if !u.polled.is_empty() && tx.send(Internal::PolledPrs(u.polled)).is_err() {
                    break;
                }
            }
        });
        Some(handle)
    }

    /// Ends the questions that need no answer any more, so their callers get one.
    pub(super) fn expire_confirms(&mut self, now: Timestamp) {
        let cutoff = now - chrono::Duration::minutes(10);
        let over = |(id, (ask, asked)): (&String, &(MergeAsk, Timestamp))| {
            let late = (*asked < cutoff).then_some("The merge was not confirmed in time");
            let gone = self.state.merge_is_over(&ask.pr);
            Some((id.clone(), gone.or(late)?))
        };
        let old: Vec<(String, &str)> = self.confirms.iter().filter_map(over).collect();
        for (id, why) in old {
            if let Some((ask, _)) = self.confirms.remove(&id) {
                let _ = (ask.reply).send(Err(EngineError::new(ErrorCode::Denied, why)));
                let why = why.into();
                self.bus.publish(Event::ConfirmEnded { id, why });
            }
        }
        // An API call nobody answers is denied after two minutes.
        let cutoff = now - chrono::Duration::minutes(2);
        let late: Vec<String> = self
            .approvals
            .iter()
            .filter(|(_, a)| a.asked < cutoff)
            .map(|(id, _)| id.clone())
            .collect();
        for id in late {
            if let Some(a) = self.approvals.remove(&id) {
                let msg = "Nobody allowed this call in the pabrica window in time";
                let _ = a.reply.send(Err(EngineError::new(ErrorCode::Denied, msg)));
                let why = msg.into();
                self.bus.publish(Event::ConfirmEnded { id, why });
            }
        }
        self.end_plans(now);
        self.allowed.retain(|_, until| *until > now);
    }

    pub(super) fn fetch_identity(&self, p: Arc<dyn Provider>) {
        let tx = self.tx.clone();
        tokio::spawn(async move {
            if let Ok(me) = p.identity().await {
                let _ = tx.send(Internal::Identity(me));
            }
        });
    }

    pub(super) fn knows_me_on(&self, id: &ProviderId) -> bool {
        self.state.identities.iter().any(|i| &i.provider == id)
    }

    /// Places events. Without my identity, "is it mine?" has no answer, so an event of a
    /// running provider that has none waits while the identity is fetched again.
    pub(super) fn integration(&mut self, evs: Vec<IntegrationEvent>) {
        let now = self.now();
        self.state.batch_mentions.clear();
        let mut missing: Vec<ProviderId> = Vec::new();
        for e in evs {
            let provider = match &e.target {
                EntityRef::Pr(pr) => Some(pr.provider.clone()),
                EntityRef::WorkItem(wi) => Some(wi.provider.clone()),
                _ => None,
            };
            let unknown = match &provider {
                Some(p) => self.providers.contains_key(p) && !self.knows_me_on(p),
                None => self.state.identities.is_empty() && !self.providers.is_empty(),
            };
            if unknown {
                let ids = match provider {
                    Some(p) => vec![p],
                    None => self.providers.keys().cloned().collect(),
                };
                for p in ids {
                    if !missing.contains(&p) {
                        missing.push(p);
                    }
                }
                self.held.push(e);
            } else {
                // Logged here, not above: held events come back through this loop.
                let from = provider.unwrap_or_else(|| ProviderId("unknown".into()));
                let logged = crate::actions::integration(&e, from);
                self.state.out.changes.push(Change::Action(logged));
                self.state.on_integration(e, now);
            }
        }
        for id in missing {
            if let Some(p) = self.provider(&id) {
                self.fetch_identity(p);
            }
        }
    }
}
