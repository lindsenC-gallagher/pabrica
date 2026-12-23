use super::*;

impl State {
    // ---- lookups ----

    pub fn row(&self, id: &RowId) -> Result<&Row, EngineError> {
        self.rows
            .iter()
            .find(|r| &r.id == id)
            .ok_or_else(|| EngineError::not_found(format!("row {id}")))
    }

    pub(crate) fn row_index(&self, id: &RowId) -> Result<usize, EngineError> {
        self.rows
            .iter()
            .position(|r| &r.id == id)
            .ok_or_else(|| EngineError::not_found(format!("row {id}")))
    }

    pub fn task(&self, id: &TaskId) -> Result<&Task, EngineError> {
        Ok(&self.tasks[self.task_index(id)?])
    }

    pub(crate) fn task_index(&self, id: &TaskId) -> Result<usize, EngineError> {
        self.tasks
            .iter()
            .position(|t| &t.id == id)
            .ok_or_else(|| EngineError::not_found(format!("task {id}")))
    }

    pub(super) fn todo_index(&self, id: &TodoId) -> Result<usize, EngineError> {
        self.todos
            .iter()
            .position(|t| &t.id == id)
            .ok_or_else(|| EngineError::not_found(format!("todo {id}")))
    }

    pub fn session(&self, id: &SessionId) -> Option<&Session> {
        self.sessions.iter().find(|s| &s.id == id)
    }

    pub(crate) fn session_mut(&mut self, id: &SessionId) -> Option<&mut Session> {
        self.sessions.iter_mut().find(|s| &s.id == id)
    }

    pub(super) fn source(&self) -> BoardSource<'_> {
        BoardSource {
            rows: &self.rows,
            tasks: &self.tasks,
            agents: &self.agents,
            sessions: &self.sessions,
            prs: &self.prs,
            work_items: &self.work_items,
            snoozed: self.task_snoozes.keys().cloned().collect(),
            paused: self.paused,
            manual_kinds: &self.manual_kinds,
            in_place: self.in_place.clone(),
            retrying: self.retrying(),
        }
    }

    pub fn pr_snapshot(&self, pr: &PrRef) -> Option<&PrSnapshot> {
        self.prs.iter().find(|p| &p.pr == pr)
    }

    /// Gives open rows made from a link their PR's or work item's title (`rules::inferred_title`).
    pub(crate) fn infer_titles(&mut self) {
        for i in 0..self.rows.len() {
            let r = &self.rows[i];
            if !r.is_open() {
                continue;
            }
            let pr =
                r.pr.as_ref()
                    .and_then(|p| self.pr_snapshot(p))
                    .map(|s| s.title.as_str());
            let wi = r
                .work_item
                .as_ref()
                .and_then(|w| self.work_items.iter().find(|s| &s.wi == w));
            if let Some(t) = inferred_title(&r.title, pr, wi.map(|s| s.title.as_str())) {
                self.rows[i].title = t;
                self.save_row(i);
                self.board_changed(EntityRef::Row(self.rows[i].id.clone()));
            }
        }
    }

    /// The head I was asked to merge: the commit of the open Merge task's merge-ready event.
    ///
    /// If new commits landed since, the task is superseded: a fresh one comes with the next
    /// merge-ready event, so I review the new head first (review finding 5).
    pub fn approved_merge_sha(
        &mut self,
        pr: &PrRef,
        mine: bool,
        now: Timestamp,
    ) -> Result<String, EngineError> {
        let merges: Vec<(TaskId, Option<String>, bool)> = self
            .tasks
            .iter()
            .filter(|t| t.kind == TaskKind::Merge && t.is_open())
            .filter(|t| self.row(&t.row_id).is_ok_and(|r| r.pr.as_ref() == Some(pr)))
            .map(|t| (t.id.clone(), merge_sha(t), t.url.is_some()))
            .collect();
        if merges.is_empty() {
            return Err(EngineError::new(
                ErrorCode::Conflict,
                "This PR has no open Merge task",
            ));
        }
        let head = self
            .pr_snapshot(pr)
            .map(|s| s.head_sha.clone())
            .filter(|h| !h.is_empty());
        // A pipeline Merge has no event key: it approves the head while the PR is still merge-ready.
        let snap = self.pr_snapshot(pr);
        let offered = merges.iter().any(|(_, _, armed)| *armed);
        let ready = snap.is_some_and(|s| pabrica_core::is_merge_ready(&as_asked(s, mine, offered)));
        let mut approved = None;
        let mut moved = false;
        for (id, sha, armed) in merges {
            match (&head, sha) {
                (Some(h), None) if (armed || mine) && ready => approved = Some(h.clone()),
                (Some(h), Some(s)) if *h != s => {
                    moved = true;
                    let _ = self.move_task(
                        &id,
                        TaskStatus::Closed,
                        TransitionCause::Close {
                            resolution: Resolution::Superseded,
                        },
                        now,
                    );
                }
                (_, Some(s)) => approved = Some(s),
                (_, None) => {}
            }
        }
        approved.ok_or_else(|| {
            let why = match moved {
                true => format!(
                    "New commits landed after this PR was ready to merge. Merge comes back for \
                     your review when {} is ready.",
                    short_sha(head.as_deref().unwrap_or_default())
                ),
                false => self.why_not_ready(pr, false).unwrap_or_else(|| {
                    "This PR became ready to merge just now. Try again in a moment.".into()
                }),
            };
            EngineError::new(ErrorCode::Conflict, why)
        })
    }

    /// Why the open Merge task `t` cannot be merged yet, also on purpose.
    pub(crate) fn merge_waits(&self, t: &Task) -> Option<String> {
        if t.kind != TaskKind::Merge || !t.is_open() || merge_sha(t).is_some() {
            return None;
        }
        match self.row(&t.row_id).ok()?.pr.as_ref() {
            Some(pr) => self.why_not_ready(pr, true),
            None => Some("This row has no PR to merge yet.".into()),
        }
    }

    /// What keeps `pr` from being merged, and the steps of its row that come first.
    fn why_not_ready(&self, pr: &PrRef, mine: bool) -> Option<String> {
        let Some(s) = self.pr_snapshot(pr).filter(|s| !s.head_sha.is_empty()) else {
            return Some("pabrica has not read this PR yet. Refresh it, then try again.".into());
        };
        let merges = self.open_merges(pr);
        let armed = |t: &Task| merges.contains(&t.id) && t.url.is_some();
        let offered = self.tasks.iter().any(armed);
        let mut why = format!(
            "This PR is not ready to merge: {}.",
            not_ready(&as_asked(s, mine, offered))?
        );
        let mut first: Vec<&str> = Vec::new();
        for m in self.tasks.iter().filter(|t| merges.contains(&t.id)) {
            let deps = self.tasks.iter().filter(|t| m.depends_on.contains(&t.id));
            first.extend(deps.filter(|t| t.is_open()).map(|t| t.title.as_str()));
        }
        if !first.is_empty() {
            why += &format!(" To do first: {}.", first.join(", "));
        }
        Some(why)
    }

    /// Why a question about merging `pr` needs no answer any more.
    pub(crate) fn merge_is_over(&self, pr: &PrRef) -> Option<&'static str> {
        match self.pr_snapshot(pr).map(|s| s.state) {
            Some(PrState::Merged) => Some("This PR was already merged, so nothing is left to do."),
            Some(PrState::Closed) => Some("This PR was closed, so nothing was merged."),
            _ if self.open_merges(pr).is_empty() => {
                Some("The Merge task was closed, so nothing was merged.")
            }
            _ => None,
        }
    }

    pub fn orchestrator(&self) -> OrchestratorState {
        OrchestratorState {
            paused: self.paused,
            running_sessions: self.sessions.iter().filter(|s| is_running(s)).count() as u32,
            max_parallel_agents: self.limits.max_parallel_agents as u32,
            active_rows: in_flight_rows(&self.tasks).len() as u32,
            max_active_rows: self.limits.max_active_rows as u32,
            claude_limits: self.claude_limits.clone(),
            temp: Vec::new(),
            idle_stopped: self
                .idle
                .stopped
                .iter()
                .map(|(a, at)| (a.to_string(), *at))
                .collect(),
        }
    }

    // ---- outbox helpers ----

    pub(crate) fn board_changed(&mut self, r: EntityRef) {
        self.out.events.push(Event::changed(Topic::Board, vec![r]));
    }

    pub(crate) fn save_row(&mut self, i: usize) {
        self.out.changes.push(Change::Row(self.rows[i].clone()));
        self.board_changed(EntityRef::Row(self.rows[i].id.clone()));
    }

    /// Puts a finished PR summary in the row's open review tasks (the PR review row's Code review,
    /// a Human review or Signoff), unless something is written there already.
    pub(super) fn fill_human_review(&mut self, row: &RowId, summary: &str) {
        let open = |t: &Task| {
            &t.row_id == row
                && matches!(
                    t.kind,
                    TaskKind::CodeReview | TaskKind::HumanReview | TaskKind::Signoff
                )
                && t.status != TaskStatus::Closed
                && t.body_md.trim().is_empty()
        };
        let hits: Vec<usize> = (0..self.tasks.len())
            .filter(|&i| open(&self.tasks[i]))
            .collect();
        for i in hits {
            self.tasks[i].body_md = summary.to_owned();
            self.save_task(i);
        }
    }

    pub(crate) fn save_task(&mut self, i: usize) {
        self.out.changes.push(Change::Task(self.tasks[i].clone()));
        self.board_changed(EntityRef::Task(self.tasks[i].id.clone()));
    }

    pub(crate) fn save_session(&mut self, id: &SessionId) {
        if let Some(s) = self.session(id).cloned() {
            self.out.events.push(Event::SessionProgress {
                session: SessionSummary::from(&s),
                task: s.task_id.clone(),
            });
            self.out.changes.push(Change::Session(s));
        }
    }

    pub(super) fn save_todo(&mut self, i: usize) {
        self.out.changes.push(Change::Todo(self.todos[i].clone()));
        self.out.events.push(Event::changed(
            Topic::Todo,
            vec![EntityRef::Todo(self.todos[i].id.clone())],
        ));
    }

    /// Rows whose checkout holds someone else's code: agents there run read-only.
    pub fn untrusted(&self, row: &Row) -> bool {
        row.kind == RowKind::PrReview
            || row
                .pr
                .as_ref()
                .is_some_and(|p| self.foreign_prs.contains(p))
    }

    /// Where the row's agents, take-overs and shells run; the same rule the engine launches by.
    pub fn runs_in(&self, row: &Row) -> pabrica_core::RunsIn {
        use pabrica_core::{HostReason, RunsIn};
        match &row.repo {
            None => RunsIn::Host(HostReason::NoRepo),
            Some(_) if self.untrusted(row) => RunsIn::Host(HostReason::Untrusted),
            Some(r) if self.devcontainer_repos.contains(r) => RunsIn::DevContainer,
            Some(_) => RunsIn::Host(HostReason::NoDevcontainer),
        }
    }
    pub(crate) fn kv(&mut self, key: &str, v: serde_json::Value) {
        self.out.changes.push(Change::Kv(key.into(), v));
    }

    pub(crate) fn transcript(&mut self, id: &SessionId, event: TranscriptEvent, now: Timestamp) {
        self.next_seq += 1;
        self.out.changes.push(Change::Transcript(
            id.clone(),
            AgentEventRecord {
                seq: self.next_seq,
                at: now,
                event,
            },
        ));
    }
}

/// `s` as the read before the merge may still find it. When I ask (`mine`), what the host allows is
/// ready, and so are checks that failed, or that started again after it was `offered`: the question
/// names what is open.
fn as_asked(s: &PrSnapshot, mine: bool, offered: bool) -> PrSnapshot {
    let mut s = s.clone();
    let again = offered && s.checks == CheckRollup::Pending;
    if mine && (s.host == HostMerge::Allows || s.checks == CheckRollup::Failure || again) {
        s.checks = CheckRollup::Success;
    }
    if mine && s.host == HostMerge::Allows {
        s.review = ReviewDecision::Approved;
    }
    if s.mergeable == Mergeable::Unknown && !matches!(s.host, HostMerge::Refuses(_)) {
        s.mergeable = Mergeable::Mergeable;
    }
    s
}

/// The first thing that keeps a PR from being merge-ready.
fn not_ready(s: &PrSnapshot) -> Option<&str> {
    Some(match &s.host {
        _ if pabrica_core::is_merge_ready(s) => return None,
        _ if s.is_done() => "it is not open",
        _ if s.draft => "it is a draft",
        _ if s.review != ReviewDecision::Approved => "it is not approved",
        _ if matches!(s.mergeable, Mergeable::Conflict | Mergeable::Behind) => {
            "it conflicts with its base or is behind it"
        }
        HostMerge::Refuses(why) => why,
        _ => "its checks have not all passed",
    })
}
