//! The engine's in-memory state and the synchronous half of command handling.
//!
//! Every mutation records what to persist, publish and do in an [`Outbox`]; the engine loop
//! flushes it after each message. Nothing here does IO, so it is easy to test.

use std::collections::{HashMap, HashSet};

use pabrica_agents::{AgentControl, ContextMonitor, ContextPolicy, ModelTable, pick_model};
use pabrica_config::Config;
use pabrica_core::*;
use pabrica_integrations::ProviderAction;

use crate::persist::{Change, Loaded};
use crate::scheduler::{Assignment, Limits, SchedInput, SessionPlan, in_flight_rows, is_running};

pub(crate) const RESUME_PROMPT: &str = "Continue where you stopped.";

/// Side effects the engine runs after a message.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Control(SessionId, AgentControl),
    RemoveWorkspace(Row),
    /// Push the row's branch to `origin` after a develop or fix task (E2E).
    PushBranch(Row),
    Toast(Notification),
    Provider(ProviderAction),
    FetchPr(PrRef),
    FetchWorkItem(WorkItemRef),
    /// A Raise draft PR task: push the branch, then open a draft PR for it.
    RaisePr {
        task: TaskId,
        row: Box<Row>,
        title: String,
        body: String,
    },
    /// A Fill in TFS draft I approved: write it to the work item.
    WriteWorkItem {
        task: TaskId,
        wi: WorkItemRef,
        draft: WorkItemDraft,
    },
    /// My `@claude` comment on a work item: the item's chat drafts the answer (`chat.md`).
    AnswerMention {
        wi: WorkItemRef,
        comment_id: String,
        excerpt: String,
        url: String,
        /// A YOLO row has the item, so the answer posts with no click.
        yolo: bool,
    },
}

#[derive(Default)]
pub struct Outbox {
    pub changes: Vec<Change>,
    pub events: Vec<Event>,
    pub effects: Vec<Effect>,
}

/// What a session needs to start: the engine prepares the workspace, then calls the driver.
#[derive(Clone, Debug, PartialEq)]
pub struct Launch {
    pub session: Session,
    pub row: Row,
    pub task: Task,
    pub resume: Option<String>,
    pub prompt: String,
}

/// Integration settings the event wiring needs.
#[derive(Clone, Debug, Default)]
pub struct IntegrationPrefs {
    /// Providers that track review requests as PR review rows.
    pub auto_track: HashMap<ProviderId, bool>,
    /// ADO accounts: id, base URL, project.
    pub ado: Vec<(ProviderId, String, String)>,
    /// Per configured repo, the names a PR repo (`o/name`) may have: its id and folder name.
    pub repo_names: HashMap<RepoId, Vec<String>>,
}

pub struct State {
    pub rows: Vec<Row>,
    pub tasks: Vec<Task>,
    pub agents: Vec<Agent>,
    pub sessions: Vec<Session>,
    pub artifacts: Vec<Artifact>,
    pub decisions: Vec<Decision>,
    pub todos: Vec<Todo>,
    pub reminders: Vec<Reminder>,
    pub history: Vec<HistoryEntry>,
    /// Task status changes, oldest first, for the row Timeline.
    pub task_status: Vec<TaskStatusChange>,
    pub pinned: Vec<EntityRef>,
    pub notifications: Vec<Notification>,
    pub prs: Vec<PrSnapshot>,
    pub work_items: Vec<WorkItemSnapshot>,
    pub templates: PipelineTemplates,
    pub limits: Limits,
    pub paused: bool,
    pub dnd_until: Option<Timestamp>,
    pub prefs: NotifyPrefs,
    pub integrations: IntegrationPrefs,
    pub identities: Vec<Identity>,
    pub health: HashMap<ProviderId, IntegrationHealth>,
    pub screen: Option<ScreenContext>,
    /// The window's action names; until it reports them, `app.action` takes any name.
    pub action_names: Option<std::collections::HashSet<String>>,
    /// The board filter the window restores at start (review 2, finding 10).
    pub board_filter: BoardFilter,
    /// Sessions with a live process the engine can talk to.
    pub live: HashSet<SessionId>,
    /// Ended sessions whose process is finishing its last turn; each holds a slot until it exits.
    pub finishing: HashSet<SessionId>,
    /// Text to send when a requeued task's session resumes.
    pub pending_prompt: HashMap<TaskId, String>,
    /// Tasks I said "Not yet" to: kept Waiting, off the queue and quiet, until then.
    pub task_snoozes: HashMap<TaskId, Timestamp>,
    /// The open permission request per session.
    pub pending_permissions: HashMap<SessionId, String>,
    /// The open ask-the-user request per session.
    pub pending_questions: HashMap<SessionId, String>,
    pub retries: HashMap<TaskId, u32>,
    /// Claude mention tasks made from the poll batch being placed; cleared per batch.
    pub batch_mentions: HashSet<TaskId>,
    /// Integration events waiting for a PR's detail before they can be placed.
    pub unlinked: HashMap<PrRef, Vec<IntegrationEvent>>,
    /// Review-thread replies waiting for the row's branch push. Lost on restart: the thread stays open.
    pub thread_replies: HashMap<RowId, Vec<ProviderAction>>,
    pub snoozed: HashMap<NotificationId, Timestamp>,
    /// Model per task kind for dynamic agents, from config `agents.models`.
    pub models: ModelTable,
    pub context_policy: ContextPolicy,
    /// Context use per live task session.
    pub monitors: HashMap<SessionId, ContextMonitor>,
    /// Sessions writing a handoff; they end at their next turn end.
    pub handoffs: HashSet<SessionId>,
    /// Sessions that were just told to compact; their next turn end is not checked again.
    pub compacting: HashSet<SessionId>,
    /// PRs already asked to leave draft, so a second request is a no-op.
    pub marked_ready: HashSet<PrRef>,
    /// PRs written by someone else: their code is untrusted (review finding 2).
    pub foreign_prs: HashSet<PrRef>,
    /// Repos checked out in place, from config.
    pub in_place: HashSet<RepoId>,
    /// Each pooled repo's free clones and the clone each row holds; the engine sets it before each plan.
    pub pools: HashMap<RepoId, crate::scheduler::PoolSlots>,
    /// The clone each clone agent works in, from config.
    pub agent_clones: HashMap<AgentId, std::path::PathBuf>,
    /// `orchestrator.manual_kinds`: no auto pickup for these.
    pub manual_kinds: std::collections::BTreeSet<TaskKind>,
    /// `orchestrator.event_tasks_off`: events no longer make these.
    pub event_tasks_off: std::collections::BTreeSet<TaskKind>,
    pub clean_session: std::collections::BTreeMap<TaskKind, bool>,
    /// `agents.skills`: the skill a task kind's prompt tells the agent to run.
    pub task_skills: std::collections::BTreeMap<TaskKind, String>,
    /// `agents.instructions`: my extra text for a task kind, after the built-in prompt.
    pub task_instructions: std::collections::BTreeMap<TaskKind, String>,
    /// Where Evidence tasks save their files, one folder per row: `<data_dir>/evidence`.
    pub evidence_root: std::path::PathBuf,
    /// `verification.environments`: where a Verify matrix task checks the change.
    pub verify_envs: Vec<pabrica_core::VerifyEnvironment>,
    /// `agents.web_hosts`: hosts a YOLO agent may `WebFetch` without asking (S6).
    pub web_hosts: Vec<String>,
    /// `Auto` rows held until their PR's state is known, with the hold they asked for.
    pub(crate) auto_start_pending: HashMap<RowId, bool>,
    /// PagerDuty incidents followed, with their rows; saved in kv `pagerduty.incidents`.
    pub incidents: crate::pagerduty::Incidents,
    /// The latest Claude rate-limit report per window; never saved.
    pub claude_limits: pabrica_core::ClaudeLimits,
    pub last_toast: HashMap<RowId, Timestamp>,
    /// YOLO rows: questions already answered for me, and answers waiting for a turn end (U9).
    pub yolo: crate::yolo::YoloState,
    /// The secret each agent session was given (`PABRICA_SESSION_TOKEN`); never stored or shown.
    tokens: HashMap<SessionId, String>,
    /// The last row and task numbers handed out; short refs are never reused.
    pub(crate) ref_counters: (u64, u64),
    next_seq: u64,
    pub out: Outbox,
}

pub(crate) mod kv {
    pub const PAUSED: &str = "orchestrator.paused";
    pub const PINNED: &str = "history.pinned";
    pub const DND: &str = "notify.dnd_until";
    pub const FOREIGN_PRS: &str = "prs.foreign";
    pub const PENDING_PROMPTS: &str = "tasks.pending_prompt";
    pub const SNOOZED_TASKS: &str = "tasks.snoozed";
    pub const BOARD_FILTER: &str = "ui.board_filter";
    /// YOLO tasks whose one auto-answered question is spent (U9).
    pub const YOLO_NUDGED: &str = "yolo.nudged";
    /// The last row and task short ref numbers, `[rows, tasks]`.
    pub const REF_COUNTERS: &str = "ids.ref_counters";
}

impl State {
    pub fn new(loaded: Loaded, config: &Config, now: Timestamp) -> Self {
        let pinned = loaded
            .kv
            .get(kv::PINNED)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let paused = loaded
            .kv
            .get(kv::PAUSED)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(!config.orchestrator.auto_start);
        let dnd_until = loaded
            .kv
            .get(kv::DND)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .flatten();
        let mut s = Self {
            rows: loaded.rows,
            tasks: loaded.tasks,
            agents: Vec::new(),
            sessions: loaded.sessions,
            artifacts: loaded.artifacts,
            decisions: loaded.decisions,
            todos: loaded.todos,
            reminders: loaded.reminders,
            history: loaded.history,
            task_status: loaded.task_status,
            pinned,
            notifications: loaded.notifications,
            prs: loaded.prs,
            work_items: loaded.work_items,
            templates: PipelineTemplates::default(),
            limits: Limits::default(),
            paused,
            dnd_until,
            prefs: NotifyPrefs::default(),
            integrations: IntegrationPrefs::default(),
            identities: Vec::new(),
            health: HashMap::new(),
            screen: None,
            action_names: None,
            // The old `ui.board.filters` config key is read until the first save.
            board_filter: loaded
                .kv
                .get(kv::BOARD_FILTER)
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_else(|| config.ui.board.filters.clone()),
            live: HashSet::new(),
            finishing: HashSet::new(),
            pending_prompt: loaded
                .kv
                .get(kv::PENDING_PROMPTS)
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            pending_permissions: HashMap::new(),
            pending_questions: HashMap::new(),
            retries: HashMap::new(),
            batch_mentions: HashSet::new(),
            unlinked: HashMap::new(),
            thread_replies: HashMap::new(),
            snoozed: HashMap::new(),
            models: ModelTable::default(),
            context_policy: ContextPolicy::default(),
            monitors: HashMap::new(),
            handoffs: HashSet::new(),
            compacting: HashSet::new(),
            marked_ready: Default::default(),
            in_place: HashSet::new(),
            pools: HashMap::new(),
            agent_clones: HashMap::new(),
            manual_kinds: Default::default(),
            event_tasks_off: Default::default(),
            clean_session: Default::default(),
            task_skills: Default::default(),
            task_instructions: Default::default(),
            evidence_root: std::path::PathBuf::from("evidence"),
            verify_envs: Vec::new(),
            web_hosts: Vec::new(),
            auto_start_pending: HashMap::new(),
            claude_limits: Default::default(),
            incidents: loaded
                .kv
                .get(crate::pagerduty::KV)
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            task_snoozes: loaded
                .kv
                .get(kv::SNOOZED_TASKS)
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            foreign_prs: loaded
                .kv
                .get(kv::FOREIGN_PRS)
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            last_toast: HashMap::new(),
            yolo: crate::yolo::YoloState {
                nudged: loaded
                    .kv
                    .get(kv::YOLO_NUDGED)
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default(),
                deferred: HashSet::new(),
            },
            ref_counters: loaded
                .kv
                .get(kv::REF_COUNTERS)
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            tokens: HashMap::new(),
            // Transcript sequence numbers stay increasing across restarts.
            next_seq: now.timestamp_micros().max(0) as u64,
            out: Outbox::default(),
        };
        s.apply_config(config);
        s.number_unnumbered();
        s.trim_history(now, i64::from(config.data.history_retention_days));
        s
    }

    pub fn apply_config(&mut self, c: &Config) {
        self.agents = roster(c);
        self.agent_clones = clone_agents(c)
            .into_iter()
            .map(|(id, _, clone)| (id, clone))
            .collect();
        self.in_place = c
            .repos
            .iter()
            .filter(|r| r.isolation == pabrica_config::Isolation::InPlace)
            .map(|r| r.id.clone())
            .collect();
        self.manual_kinds = c.orchestrator.manual_kinds.clone();
        self.event_tasks_off = c.orchestrator.event_tasks_off.clone();
        self.clean_session = c.agents.clean_session.clone();
        self.task_skills = c.agents.skills.clone();
        self.task_instructions = c.agents.instructions.clone();
        self.verify_envs = c.verification.environments.clone();
        self.web_hosts = c.agents.web_hosts.clone();
        self.limits = Limits {
            max_parallel_agents: c.orchestrator.max_parallel_agents as usize,
            max_active_rows: c.orchestrator.max_active_rows as usize,
            resume_below: c.agents.context.compact_at as f32,
        };
        self.templates = effective_pipelines(&c.pipelines);
        self.prefs = c.notifications.clone();
        self.models = ModelTable(c.agents.models.clone());
        self.context_policy = ContextPolicy {
            compact_at: c.agents.context.compact_at as f32,
            fresh_at: c.agents.context.fresh_at as f32,
        };
        self.integrations = IntegrationPrefs {
            auto_track: c
                .integrations
                .github
                .iter()
                .map(|a| {
                    (
                        ProviderId::from(a.id.as_str()),
                        a.auto_track_review_requests,
                    )
                })
                .collect(),
            ado: c
                .integrations
                .ado
                .iter()
                .map(|a| {
                    (
                        ProviderId::from(a.id.as_str()),
                        a.base_url.clone(),
                        a.project.clone(),
                    )
                })
                .collect(),
            repo_names: c
                .repos
                .iter()
                .map(|r| {
                    let folder = r
                        .path
                        .file_name()
                        .map(|f| f.to_string_lossy().to_lowercase());
                    let names = std::iter::once(r.id.to_string().to_lowercase()).chain(folder);
                    (r.id.clone(), names.collect())
                })
                .collect(),
        };
    }

    /// Daily upkeep: old history and read notifications past `data.*` retention.
    pub fn prune(&mut self, data: &pabrica_config::DataConfig, now: Timestamp) {
        self.trim_history(now, i64::from(data.history_retention_days));
        let cutoff = now - chrono::Duration::days(i64::from(data.notifications_days));
        self.notifications.retain(|n| !n.expired(cutoff));
    }

    fn trim_history(&mut self, now: Timestamp, days: i64) {
        let cutoff = now - chrono::Duration::days(days);
        self.clear_history(Some(cutoff));
    }

    /// Sessions cut off by a restart: resume the ones Claude can pick up, requeue the rest.
    pub fn recover(&mut self, now: Timestamp) -> Vec<Launch> {
        let mut launches = Vec::new();
        for i in 0..self.sessions.len() {
            if !is_running(&self.sessions[i]) {
                continue;
            }
            self.sessions[i].state = SessionState::Interrupted;
            self.sessions[i].updated_at = now;
            let s = self.sessions[i].clone();
            self.save_session(&s.id);
            let Some(ti) = s.task_id.as_ref().and_then(|t| self.task_index(t).ok()) else {
                continue;
            };
            if self.tasks[ti].status != TaskStatus::InProgress {
                continue;
            }
            match (
                &s.claude_session_id,
                self.row(&self.tasks[ti].row_id).cloned(),
            ) {
                (Some(claude), Ok(row)) => {
                    self.sessions[i].state = SessionState::Starting;
                    launches.push(Launch {
                        session: self.sessions[i].clone(),
                        row,
                        task: self.tasks[ti].clone(),
                        resume: Some(claude.clone()),
                        prompt: RESUME_PROMPT.into(),
                    });
                }
                _ => {
                    let id = self.tasks[ti].id.clone();
                    self.end_session(&s.id, now);
                    let _ = self.move_task(&id, TaskStatus::Waiting, TransitionCause::Requeue, now);
                }
            }
        }
        launches
    }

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

    fn todo_index(&self, id: &TodoId) -> Result<usize, EngineError> {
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

    fn source(&self) -> BoardSource<'_> {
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
        now: Timestamp,
    ) -> Result<String, EngineError> {
        let merges: Vec<(TaskId, Option<String>)> = self
            .tasks
            .iter()
            .filter(|t| t.kind == TaskKind::Merge && t.is_open())
            .filter(|t| self.row(&t.row_id).is_ok_and(|r| r.pr.as_ref() == Some(pr)))
            .map(|t| (t.id.clone(), merge_sha(t)))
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
        let mut approved = None;
        for (id, sha) in merges {
            match (&head, sha) {
                (Some(h), Some(s)) if *h != s => {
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
            EngineError::new(
                ErrorCode::Conflict,
                format!(
                    "New commits landed after this PR was ready to merge. Merge comes back for \
                     your review when {} is ready.",
                    short_sha(head.as_deref().unwrap_or_default())
                ),
            )
        })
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
    fn fill_human_review(&mut self, row: &RowId, summary: &str) {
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

    fn save_todo(&mut self, i: usize) {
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

    // ---- tasks ----

    /// Applies a status change through the core rules, then settles what it unlocked.
    pub fn move_task(
        &mut self,
        id: &TaskId,
        to: TaskStatus,
        why: TransitionCause,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        self.move_task_as(id, to, why, None, now)
    }

    pub(crate) fn move_task_as(
        &mut self,
        id: &TaskId,
        to: TaskStatus,
        why: TransitionCause,
        by: Option<String>,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        let i = self.task_index(id)?;
        let from = self.tasks[i].status;
        let by = by.unwrap_or_else(|| self.changed_by(&self.tasks[i], &why));
        self.tasks[i] = transition(&self.tasks[i], to, why)?;
        self.save_task(i);
        if from != to {
            self.record_status(i, from, by, now);
        }
        // Leaving a status that waited on me clears its toasts.
        if matches!(from, TaskStatus::Blocked | TaskStatus::Answered) && to != from {
            self.resolve_notifications(&EntityRef::Task(id.clone()), now);
        }
        if to == TaskStatus::Closed {
            self.retries.remove(id);
            self.pending_prompt.remove(id);
            if let Some(s) = self.tasks[i].session.clone() {
                self.finish_session(&s, now);
            }
            let row = self.tasks[i].row_id.clone();
            self.settle_all(now);
            self.check_close(&row, now);
        } else {
            self.settle_all(now);
        }
        Ok(())
    }

    /// Keeps a status change of task `i` (now in its new status) for the row history.
    fn record_status(&mut self, i: usize, from: TaskStatus, by: String, at: Timestamp) {
        let change = TaskStatusChange {
            task_id: self.tasks[i].id.clone(),
            row_id: self.tasks[i].row_id.clone(),
            from,
            to: self.tasks[i].status,
            at,
            by,
        };
        self.out.changes.push(Change::TaskStatus(change.clone()));
        self.task_status.push(change);
    }

    /// Who a status change comes from: the agent on the task, me, pabrica itself, or Claude's answer.
    fn changed_by(&self, task: &Task, why: &TransitionCause) -> String {
        let agent_of = |s: &SessionId| self.session(s).map(|s| s.agent_id.0.clone());
        let task_agent = || {
            task.session
                .as_ref()
                .filter(|s| self.live.contains(*s))
                .and_then(agent_of)
        };
        let by = match why {
            TransitionCause::Start { session: Some(s) } => agent_of(s),
            TransitionCause::Start { session: None }
            | TransitionCause::Resume
            | TransitionCause::Reopen => None,
            TransitionCause::Block { reason } => match reason {
                BlockReason::Question { .. } | BlockReason::PermissionRequest { .. } => {
                    task_agent()
                }
                BlockReason::Manual => None,
                _ => Some("pabrica".into()),
            },
            TransitionCause::Requeue => Some("pabrica".into()),
            TransitionCause::Close { resolution } => match resolution {
                Resolution::Superseded => Some("pabrica".into()),
                _ if task.status == TaskStatus::InProgress => task_agent(),
                _ => None,
            },
            TransitionCause::Answered { answer } => Some(answer.author.clone()),
        };
        by.unwrap_or_else(|| "me".into())
    }

    /// Send back: the phases after `id` (review, test, human review) run again once it is done.
    pub(crate) fn requeue_after(&mut self, id: &TaskId, now: Timestamp) {
        let mut after: Vec<TaskId> = vec![id.clone()];
        let mut k = 0;
        while k < after.len() {
            let next: Vec<TaskId> = self
                .tasks
                .iter()
                .filter(|t| t.depends_on.contains(&after[k]) && !after.contains(&t.id))
                .map(|t| t.id.clone())
                .collect();
            after.extend(next);
            k += 1;
        }
        for t in after.into_iter().skip(1) {
            let Ok(task) = self.task(&t).cloned() else {
                continue;
            };
            let (to, why) = match task.status {
                TaskStatus::Closed if task.resolution == Some(Resolution::Done) => {
                    (TaskStatus::Waiting, TransitionCause::Reopen)
                }
                // Human review waiting on me goes back to the queue behind the rerun.
                TaskStatus::Blocked if task.assignee.as_ref().is_some_and(|a| a.is_me()) => {
                    (TaskStatus::Waiting, TransitionCause::Requeue)
                }
                _ => continue,
            };
            if let Err(e) = self.move_task(&t, to, why, now) {
                tracing::warn!("could not requeue {t} after a send back: {e}");
            }
        }
    }

    /// Moves tasks that now need me to Blocked, and tells me about them.
    pub fn settle_all(&mut self, now: Timestamp) {
        for id in settle(&mut self.tasks) {
            let Ok(i) = self.task_index(&id) else {
                continue;
            };
            // A snoozed task stays Waiting: not red, not counted, not toasted.
            if self.task_snoozes.get(&id).is_some_and(|u| *u > now) {
                self.tasks[i].status = TaskStatus::Waiting;
                self.tasks[i].block = None;
                continue;
            }
            // settle only promotes Waiting tasks.
            self.record_status(i, TaskStatus::Waiting, "pabrica".into(), now);
            self.save_task(i);
            if self.tasks[i].kind == TaskKind::Signoff {
                let row = self.tasks[i].row_id.clone();
                self.refresh_signoff(&row);
            }
            self.notify_needs_me(i, now);
            if self.tasks[i].kind.runs_in_engine() {
                self.start_engine_task(&id, now);
            }
        }
    }

    /// `task.move`: I dragged a task to another column. History records it as mine.
    fn move_by_me(
        &mut self,
        id: &TaskId,
        to: TaskStatus,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        use TaskStatus::*;
        let task = self.task(id)?.clone();
        let me = || Some("me".to_owned());
        match pabrica_core::check_move(&task, to)? {
            MoveStep::Stay => Ok(()),
            MoveStep::Close => {
                let why = TransitionCause::Close {
                    resolution: Resolution::Done,
                };
                self.move_task_as(id, Closed, why, me(), now)
            }
            MoveStep::Reopen => self.move_task_as(id, Waiting, TransitionCause::Reopen, me(), now),
            MoveStep::Requeue => {
                if let Some(s) = &task.session {
                    self.stop_session(s, now);
                }
                self.move_task_as(id, Waiting, TransitionCause::Requeue, me(), now)
            }
            MoveStep::Start { reopen } => {
                if reopen {
                    self.move_task_as(id, Waiting, TransitionCause::Reopen, me(), now)?;
                }
                let i = self.task_index(id)?;
                self.tasks[i].assignee = Some(AgentId::me());
                let why = TransitionCause::Start { session: None };
                self.move_task_as(id, InProgress, why, me(), now)
            }
        }
    }

    /// A comment task's verdict (2026-12-21): only an AI-written comment is settled without me.
    /// True when it was handled here; false lets `task.complete` reply on the thread and close.
    fn settle_comment(
        &mut self,
        task: &Task,
        summary: &str,
        verdict: Option<CommentVerdict>,
        now: Timestamp,
    ) -> Result<bool, EngineError> {
        let ai = verdict.is_some_and(|v| v.ai_written);
        let agree = verdict.is_none_or(|v| v.agree);
        match task.kind {
            // A person's comment, or one it is unsure of: mine to decide.
            TaskKind::TriageComment if !ai => {
                self.block_on_question(&task.id, summary.to_owned(), Vec::new(), now)?;
                Ok(true)
            }
            // AI-written and right: an agent with write tools fixes it, then replies and resolves.
            TaskKind::TriageComment if agree => {
                if let Some(s) = &task.session {
                    self.finish_session(s, now);
                }
                let i = self.task_index(&task.id)?;
                self.tasks[i].kind = TaskKind::AddressComment;
                self.tasks[i].assignee = None;
                self.save_task(i);
                let prompt = format!(
                    "You judged this AI-written review comment right. Fix it.\n\nYour verdict:\n{summary}"
                );
                self.pending_prompt.insert(task.id.clone(), prompt);
                self.move_task(&task.id, TaskStatus::Waiting, TransitionCause::Requeue, now)?;
                Ok(true)
            }
            // A person's comment the agent will not fix goes back to me.
            TaskKind::AddressComment if !agree && !ai => {
                self.block_on_question(&task.id, summary.to_owned(), Vec::new(), now)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// `task.triage`: my call on a person's review comment once an agent has judged it (U23).
    /// Fix turns it into an Address comment task with the verdict as the agent's first prompt;
    /// dismiss closes it and leaves the thread on the PR as it is.
    fn triage(
        &mut self,
        id: &TaskId,
        fix: bool,
        note: Option<String>,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        let task = self.task(id)?.clone();
        if matches!(task.kind, TaskKind::Plan | TaskKind::FillTfs) {
            return self.decide_review(id, fix, note, now);
        }
        if task.kind != TaskKind::TriageComment || task.status != TaskStatus::Blocked {
            return Err(EngineError::new(
                ErrorCode::Rule,
                "only a blocked Triage comment task can be decided",
            ));
        }
        if !fix {
            let resolution = Resolution::Cancelled;
            return self.move_task(
                id,
                TaskStatus::Closed,
                TransitionCause::Close { resolution },
                now,
            );
        }
        let verdict = match &task.block {
            Some(BlockReason::Question { text, .. }) => text.clone(),
            _ => String::new(),
        };
        let mut prompt = format!(
            "The human read your verdict on this comment and wants it fixed.\n\nYour verdict:\n{verdict}"
        );
        if let Some(n) = note.filter(|n| !n.trim().is_empty()) {
            prompt.push_str(&format!("\n\nTheir note: {n}"));
        }
        let i = self.task_index(id)?;
        self.tasks[i].kind = TaskKind::AddressComment;
        // Back to the queue for any agent: it was mine only to decide.
        self.tasks[i].assignee = None;
        self.save_task(i);
        self.pending_prompt.insert(id.clone(), prompt);
        self.move_task(id, TaskStatus::Waiting, TransitionCause::Requeue, now)
    }

    /// `task.assign`: my pick of who does a task. The scheduler starts it only on that agent.
    fn assign_task(&mut self, id: &TaskId, agent: Option<AgentId>) -> Result<(), EngineError> {
        let task = self.task(id)?.clone();
        pabrica_core::check_assign(&task, agent.as_ref(), &self.agents)?;
        let running = task.status == TaskStatus::InProgress
            && task
                .session
                .as_ref()
                .and_then(|s| self.session(s))
                .is_some_and(|s| s.state.is_live() && Some(&s.agent_id) != agent.as_ref());
        if running {
            return Err(EngineError::new(
                ErrorCode::Conflict,
                "the task is running; reassign it once it stops",
            ));
        }
        let i = self.task_index(id)?;
        self.tasks[i].assignee = agent;
        self.save_task(i);
        self.board_changed(EntityRef::Row(task.row_id));
        Ok(())
    }

    /// "Not yet": takes the task off the queue and out of "blocked on me" until `until`.
    fn snooze_task(
        &mut self,
        id: &TaskId,
        until: Timestamp,
        now: Timestamp,
    ) -> Result<(), EngineError> {
        let task = self.task(id)?.clone();
        if !task.is_open() {
            return Err(EngineError::new(
                ErrorCode::InvalidParams,
                "the task is closed",
            ));
        }
        self.task_snoozes.insert(id.clone(), until);
        self.save_snoozes();
        if task.status == TaskStatus::Blocked && task.is_assigned_to_me() {
            self.move_task(id, TaskStatus::Waiting, TransitionCause::Requeue, now)?;
        }
        self.board_changed(EntityRef::Row(task.row_id));
        Ok(())
    }

    /// Brings snoozed tasks back once their time has passed, with their notification.
    pub fn wake_tasks(&mut self, now: Timestamp) {
        let due: Vec<TaskId> = self
            .task_snoozes
            .iter()
            .filter(|(id, until)| **until <= now || self.task(id).map_or(true, |t| !t.is_open()))
            .map(|(id, _)| id.clone())
            .collect();
        if due.is_empty() {
            return;
        }
        for id in &due {
            self.task_snoozes.remove(id);
        }
        self.save_snoozes();
        self.settle_all(now);
        for id in due {
            let Ok(t) = self.task(&id).cloned() else {
                continue;
            };
            if t.status != TaskStatus::Blocked {
                continue;
            }
            let target = EntityRef::Task(id);
            // Its old notification was resolved by the snooze; show it again.
            if let Some(n) = self
                .notifications
                .iter_mut()
                .rev()
                .find(|n| n.target.as_ref() == Some(&target) && n.resolved_at.is_some())
            {
                n.resolved_at = None;
                n.read_at = None;
                self.out.changes.push(Change::Notification(n.clone()));
                self.out.events.push(Event::Notified {
                    notification: Box::new(n.clone()),
                    delivery: Delivery {
                        in_app: true,
                        os_toast: false,
                    },
                });
            }
            self.board_changed(EntityRef::Row(t.row_id));
        }
    }

    fn save_snoozes(&mut self) {
        let v = serde_json::to_value(&self.task_snoozes).unwrap_or_default();
        self.kv(kv::SNOOZED_TASKS, v);
    }

    pub fn add_tasks(&mut self, new: Vec<NewTask>, now: Timestamp) -> Vec<TaskId> {
        let mut built = build_tasks(new, &self.tasks, now, TaskId::new);
        self.number_tasks(&mut built);
        let ids: Vec<TaskId> = built.iter().map(|t| t.id.clone()).collect();
        let start = self.tasks.len();
        self.tasks.append(&mut built);
        for i in start..self.tasks.len() {
            self.save_task(i);
        }
        self.settle_all(now);
        ids
    }

    pub fn create_row(&mut self, new: NewRow, now: Timestamp) -> RowId {
        let rank = match &new.before {
            Some(b) => self.rows.iter().find(|r| &r.id == b).map_or(0, |r| r.rank),
            None => self.rows.iter().map(|r| r.rank).max().unwrap_or(0) + 1,
        };
        if new.before.is_some() {
            for i in 0..self.rows.len() {
                if self.rows[i].rank >= rank {
                    self.rows[i].rank += 1;
                    self.save_row(i);
                }
            }
        }
        let (mut pr, mut work_item) = (new.pr, new.work_item);
        if let Some(url) = &new.url {
            match self.link_target(url) {
                Some(EntityRef::Pr(p)) => pr = pr.or(Some(p)),
                Some(EntityRef::WorkItem(w)) => work_item = work_item.or(Some(w)),
                _ => {}
            }
        }
        let row = Row {
            id: RowId::new(),
            kind: new.kind,
            title: new.title,
            body_md: new.body_md,
            state: RowState::Open,
            rank,
            hold: new.hold,
            yolo: new.yolo && new.kind.takes_yolo(),
            parent: new.parent,
            depends_on: new.depends_on,
            repo: new.repo,
            branch: pr_branch(new.kind, pr.as_ref().and_then(|p| self.pr_snapshot(p))),
            pr,
            work_item,
            agent: None,
            created_at: now,
            closed_at: None,
            seq: self.next_row_seq(),
        };
        if let Some(p) = &row.pr {
            self.out.effects.push(Effect::FetchPr(p.clone()));
        }
        if let Some(w) = &row.work_item {
            self.out.effects.push(Effect::FetchWorkItem(w.clone()));
        }
        let id = row.id.clone();
        let tasks = pipeline_for(&row, &self.templates);
        self.rows.push(row);
        self.save_row(self.rows.len() - 1);
        self.infer_titles();
        self.add_tasks(tasks, now);
        match (new.start, self.rows.last().and_then(|r| r.pr.clone())) {
            (StartAt::Step(kind), _) => self.start_at(&id, kind, now),
            (StartAt::Auto, Some(pr)) => match self.pr_snapshot(&pr).cloned() {
                Some(snap) => {
                    if let Some(kind) = auto_start(new.kind, &snap) {
                        self.start_at(&id, kind, now);
                    }
                }
                // Held until the PR's state arrives, so Research does not start on finished work.
                None if new.kind.takes_yolo() => {
                    let i = self.rows.len() - 1;
                    self.auto_start_pending
                        .insert(id.clone(), self.rows[i].hold);
                    self.rows[i].hold = true;
                    self.save_row(i);
                }
                None => {}
            },
            (StartAt::Auto, None) => {}
        }
        id
    }

    /// Closes a row. Its tasks stay where they are; agents working on it stop. `auto` means it
    /// closed itself after a merge.
    pub fn close_row(&mut self, id: &RowId, auto: bool, now: Timestamp) -> Result<(), EngineError> {
        let i = self.row_index(id)?;
        if !self.rows[i].is_open() {
            return Ok(());
        }
        self.rows[i].state = RowState::Closed;
        self.rows[i].closed_at = Some(now);
        self.save_row(i);
        let working: Vec<SessionId> = self
            .tasks
            .iter()
            .filter(|t| &t.row_id == id && t.is_open())
            .filter_map(|t| t.session.clone())
            .collect();
        for s in working {
            self.stop_session(&s, now);
        }
        if auto {
            let row = self.rows[i].clone();
            if row.repo.is_some() || row.branch.is_some() {
                self.out.effects.push(Effect::RemoveWorkspace(row.clone()));
            }
            self.notify(
                NotificationKind::RowClosed,
                format!("Done: {}", row.title),
                String::new(),
                Some(EntityRef::Row(row.id.clone())),
                vec![open_action(EntityRef::Row(row.id.clone()))],
                format!("row-closed:{}", row.id),
                now,
            );
        }
        Ok(())
    }

    pub fn check_close(&mut self, id: &RowId, now: Timestamp) {
        let Ok(row) = self.row(id) else { return };
        let pr = row.pr.as_ref().and_then(|p| self.pr_snapshot(p));
        if row_should_close(row, &self.tasks, pr) {
            let _ = self.close_row(id, true, now);
        }
    }

    // ---- sessions ----

    /// A session I took the task away from: stop the process now and free its slot when it exits.
    fn stop_session(&mut self, id: &SessionId, now: Timestamp) {
        if self.live.contains(id) {
            self.finishing.insert(id.clone());
            self.out
                .effects
                .push(Effect::Control(id.clone(), AgentControl::Stop));
        }
        self.end_session(id, now);
    }

    /// A session whose task is done: free its slot, and end the process after its turn.
    pub(crate) fn finish_session(&mut self, id: &SessionId, now: Timestamp) {
        if self.live.contains(id) {
            self.finishing.insert(id.clone());
            self.out
                .effects
                .push(Effect::Control(id.clone(), AgentControl::Finish));
        }
        self.end_session(id, now);
    }

    pub(crate) fn end_session(&mut self, id: &SessionId, now: Timestamp) {
        self.monitors.remove(id);
        self.handoffs.remove(id);
        self.compacting.remove(id);
        if let Some(s) = self.session_mut(id)
            && s.state != SessionState::Ended
        {
            s.state = SessionState::Ended;
            s.updated_at = now;
            self.save_session(id);
        }
    }

    pub(crate) fn set_session_state(&mut self, id: &SessionId, st: SessionState, now: Timestamp) {
        if let Some(s) = self.session_mut(id)
            && s.state != SessionState::Ended
        {
            s.state = st;
            s.updated_at = now;
            self.save_session(id);
        }
    }

    /// What the scheduler starts now, plus the ready tasks that did not start and why.
    pub fn plan_explained(&self) -> (Vec<Assignment>, Vec<crate::scheduler::Skip>) {
        let snoozed: HashSet<TaskId> = self.task_snoozes.keys().cloned().collect();
        let (picked, skips) = crate::scheduler::plan_explained(&SchedInput {
            rows: &self.rows,
            tasks: &self.tasks,
            agents: &self.agents,
            sessions: &self.sessions,
            limits: self.limits,
            paused: self.paused,
            in_place: &self.in_place,
            live: &self.live,
            finishing: self.finishing.len(),
            snoozed: &snoozed,
            manual_kinds: &self.manual_kinds,
            clean_session: &self.clean_session,
            pools: &self.pools,
            agent_clones: &self.agent_clones,
        });
        let picked = picked
            .into_iter()
            .map(|mut a| {
                let agent = self.agents.iter().find(|x| x.id == a.agent);
                if let (Some(agent), Ok(task)) = (agent, self.task(&a.task)) {
                    a.model = pick_model(agent, task.kind, &self.models);
                }
                a
            })
            .collect();
        (picked, skips)
    }

    /// Marks the task started on a new or resumed session and says what to launch.
    pub fn begin(&mut self, a: &Assignment, now: Timestamp) -> Option<Launch> {
        let ti = self.task_index(&a.task).ok()?;
        let task = self.tasks[ti].clone();
        let row = self.row(&task.row_id).ok()?.clone();
        if self.skip_unneeded(&task, now) {
            return None;
        }
        let pending = self.pending_prompt.remove(&task.id);
        let (session, resume, prompt) = match &a.session {
            SessionPlan::Resume(sid) => {
                let old = self.session(sid)?.clone();
                let claude = old.claude_session_id.clone();
                if old.task_id.as_ref() == Some(&task.id) {
                    let mut s = old;
                    s.state = SessionState::Starting;
                    s.agent_id = a.agent.clone();
                    s.updated_at = now;
                    let p = pending.unwrap_or_else(|| RESUME_PROMPT.into());
                    (s, claude, p)
                } else {
                    let mut s = self.new_session(&task, a, now);
                    s.cwd = old.cwd;
                    s.context_tokens = old.context_tokens;
                    s.context_limit = old.context_limit;
                    let p = with_note(self.task_prompt(&row, &task), pending);
                    (s, claude, p)
                }
            }
            SessionPlan::Fresh => {
                let s = self.new_session(&task, a, now);
                (s, None, with_note(self.task_prompt(&row, &task), pending))
            }
        };
        match self.sessions.iter_mut().find(|s| s.id == session.id) {
            Some(slot) => *slot = session.clone(),
            None => self.sessions.push(session.clone()),
        }
        self.save_session(&session.id);
        let start = TransitionCause::Start {
            session: Some(session.id.clone()),
        };
        self.move_task(&task.id, TaskStatus::InProgress, start, now)
            .ok()?;
        Some(Launch {
            session,
            row,
            task: self.tasks[ti].clone(),
            resume,
            prompt,
        })
    }

    fn new_session(&self, task: &Task, a: &Assignment, now: Timestamp) -> Session {
        Session {
            id: SessionId::new(),
            claude_session_id: None,
            task_id: Some(task.id.clone()),
            agent_id: a.agent.clone(),
            cwd: Default::default(),
            model: a.model.clone(),
            effort: None,
            state: SessionState::Starting,
            context_tokens: 0,
            context_limit: 0,
            cost_usd: 0.0,
            last_action: None,
            updated_at: now,
        }
    }

    /// The process could not start, or died mid-turn: retry once with `--resume`, then block.
    pub fn session_failed(&mut self, id: &SessionId, error: String, now: Timestamp) {
        self.live.remove(id);
        self.pending_permissions.remove(id);
        let Some(s) = self.session(id).cloned() else {
            return;
        };
        let Some(task) = s.task_id.and_then(|t| self.task(&t).ok().cloned()) else {
            self.end_session(id, now);
            return;
        };
        // That agent's clone was busy or dirty: back to the queue, where another agent takes it.
        if error.contains(NO_FREE_CLONE) && task.session.as_ref() == Some(id) {
            self.end_session(id, now);
            let _ = self.move_task(&task.id, TaskStatus::Waiting, TransitionCause::Requeue, now);
            return;
        }
        if task.status != TaskStatus::InProgress || task.session.as_ref() != Some(id) {
            let st = if task.is_open() {
                SessionState::Interrupted
            } else {
                SessionState::Ended
            };
            self.set_session_state(id, st, now);
            return;
        }
        self.set_session_state(id, SessionState::Interrupted, now);
        let tries = self.retries.entry(task.id.clone()).or_insert(0);
        *tries += 1;
        if *tries <= 1 {
            self.pending_prompt
                .insert(task.id.clone(), RESUME_PROMPT.into());
            let _ = self.move_task(&task.id, TaskStatus::Waiting, TransitionCause::Requeue, now);
            return;
        }
        let reason = BlockReason::AgentFailed {
            error: error.clone(),
        };
        if self
            .move_task(
                &task.id,
                TaskStatus::Blocked,
                TransitionCause::Block { reason },
                now,
            )
            .is_ok()
        {
            let who = self.agent_name(&s.agent_id);
            self.notify(
                NotificationKind::AgentFailed,
                format!("{who} failed on '{}'", task.title),
                error,
                Some(EntityRef::Task(task.id.clone())),
                vec![open_action(EntityRef::Task(task.id.clone()))],
                format!("agent-failed:{}:{}", task.id, now.timestamp_micros()),
                now,
            );
        }
    }

    pub(crate) fn agent_name(&self, id: &AgentId) -> String {
        self.agents
            .iter()
            .find(|a| &a.id == id)
            .map_or_else(|| id.0.clone(), |a| a.name.clone())
    }

    // ---- commands ----

    /// Answers the commands that need no IO.
    pub fn handle(&mut self, cmd: Command, now: Timestamp) -> Result<Reply, EngineError> {
        use Command::*;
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
                self.row(&id)?;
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
                Reply::Task(Box::new(TaskDetail {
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
                self.row(&new.row_id)?;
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
                if let Some(n) = note.filter(|n| !n.trim().is_empty()) {
                    self.pending_prompt
                        .insert(id, format!("Sent back for more work: {n}"));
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
                self.resolve_thread_later(&task, &summary, pushes);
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
                let repeats = artifacts
                    .iter()
                    .any(|a| a.content_md.trim() == summary.content_md.trim());
                let summary =
                    (!repeats && !summary.content_md.trim().is_empty()).then_some(summary);
                if task.kind == TaskKind::PrSummary
                    && let Some(s) = &summary
                {
                    self.fill_human_review(&row_id, &s.content_md);
                }
                for a in summary.into_iter().chain(artifacts) {
                    self.put_artifact(row_id.clone(), Some(id.clone()), a, now);
                }
                // A bug's plan and a work item draft wait for my pick before they count as done.
                match self.review_before_close(&task) {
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
            TaskMove { id, to } => {
                self.move_by_me(&id, to, now)?;
                Reply::Ok
            }
            TaskAssign { id, agent } => {
                self.assign_task(&id, agent)?;
                self.settle_all(now);
                Reply::Ok
            }
            TaskTriage { id, fix, note } => {
                self.triage(&id, fix, note, now)?;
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
                self.todo_index(&id)?;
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
                    n.read_at.get_or_insert(now);
                    n.resolved_at.get_or_insert(now);
                    self.out.changes.push(Change::Notification(n.clone()));
                }
                self.out.events.push(Event::NotificationsChanged);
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

    fn row_detail(&self, id: &RowId) -> Result<RowDetail, EngineError> {
        let row = self.row(id)?;
        Ok(RowDetail {
            view: self.source().row_view(row),
            roster: self.agents.clone(),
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

    fn add_artifact(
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
        self.send_thread_replies(row_id, result.is_ok());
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

    fn add_reminder(&mut self, todo: &TodoId, when: ReminderWhen) -> ReminderId {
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

    fn todo_list(&self, filter: &TodoFilter) -> Vec<TodoView> {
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
    fn mark_ready(&mut self, row: &RowId) {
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

    fn block_on_question(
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
        let i = self.task_index(id)?;
        let Some(BlockReason::AgentFailed { error }) = self.tasks[i].block.clone() else {
            return Err(EngineError::new(
                ErrorCode::Rule,
                "only a task whose agent failed can be tried again",
            ));
        };
        // A failed engine step was put on me; hand it back to the engine.
        if self.tasks[i].kind.runs_in_engine() {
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
        let note = note.filter(|n| !n.trim().is_empty());
        // A fresh session gets the task prompt plus the note; a resumed one hears what failed.
        let prompt = match (fresh, note) {
            (true, note) => note,
            (false, note) => Some(with_note(
                format!("Your last run stopped with an error: {error}\nTry again."),
                note,
            )),
        };
        if let Some(p) = prompt {
            self.pending_prompt.insert(id.clone(), p);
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
        let task = self.task(id)?.clone();
        // Its agent has finished, so a reply would reach no one.
        if task.kind == TaskKind::TriageComment && task.status == TaskStatus::Blocked {
            return Err(EngineError::new(
                ErrorCode::Rule,
                "choose Fix it or Dismiss; the reply box text goes with Fix it as a note",
            ));
        }
        // A reply to a plan or draft waiting on me asks for changes: the agent reruns with it.
        if matches!(
            task.block,
            Some(BlockReason::PlanReview | BlockReason::WorkItemDraft)
        ) || (task.kind == TaskKind::FillTfs && task.status == TaskStatus::Blocked)
        {
            return self.decide_review(id, false, Some(text), now);
        }
        if task.is_assigned_to_me() {
            return self.move_task(id, TaskStatus::Waiting, TransitionCause::Requeue, now);
        }
        if task.status != TaskStatus::Blocked {
            return Err(EngineError::new(ErrorCode::Rule, "task is not blocked"));
        }
        self.retries.remove(id);
        // The session is writing its handoff; the answer goes to the fresh one after it.
        if task
            .session
            .as_ref()
            .is_some_and(|s| self.handoffs.contains(s))
        {
            self.pending_prompt.insert(id.clone(), text);
            return Ok(());
        }
        let live = task.session.clone().filter(|s| self.live.contains(s));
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
                let msg = match self.pending_questions.remove(&s) {
                    Some(request_id) => AgentControl::Answer { request_id, text },
                    None => AgentControl::UserMessage(text),
                };
                self.out.effects.push(Effect::Control(s.clone(), msg));
                self.set_session_state(&s, SessionState::Running, now);
                self.move_task(id, TaskStatus::InProgress, TransitionCause::Resume, now)
            }
            (None, _) => {
                self.pending_prompt.insert(id.clone(), text);
                self.move_task(id, TaskStatus::Waiting, TransitionCause::Requeue, now)
            }
        }
    }

    fn permission(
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
            self.pending_prompt.insert(t.id.clone(), text);
            self.move_task(&t.id, TaskStatus::Waiting, TransitionCause::Requeue, now)?;
        }
        Ok(())
    }

    fn record_visit(&mut self, target: EntityRef, now: Timestamp) {
        let title = self.title_of(&target);
        let recent = self
            .history
            .iter_mut()
            .filter(|h| h.target == target)
            .find(|h| (now - h.visited_at).num_seconds() < REVISIT_WINDOW_SECS);
        let entry = match recent {
            Some(h) => {
                h.visited_at = now;
                h.title = title;
                h.clone()
            }
            None => {
                let h = HistoryEntry {
                    id: HistoryId::new(),
                    target: target.clone(),
                    title,
                    subtitle: self.subtitle_of(&target),
                    visited_at: now,
                };
                self.history.push(h.clone());
                h
            }
        };
        self.out.changes.push(Change::History(entry));
        self.out
            .events
            .push(Event::changed(Topic::History, vec![target]));
    }

    pub fn title_of(&self, target: &EntityRef) -> String {
        match target {
            EntityRef::Row(id) => self
                .rows
                .iter()
                .find(|r| &r.id == id)
                .map(|r| r.title.clone()),
            EntityRef::Task(id) => self
                .tasks
                .iter()
                .find(|t| &t.id == id)
                .map(|t| t.title.clone()),
            EntityRef::Todo(id) => self
                .todos
                .iter()
                .find(|t| &t.id == id)
                .map(|t| t.title.clone()),
            EntityRef::Pr(pr) => self
                .pr_snapshot(pr)
                .map(|p| format!("#{} {}", pr.number, p.title)),
            EntityRef::WorkItem(wi) => self
                .work_items
                .iter()
                .find(|w| &w.wi == wi)
                .map(|w| format!("{} {}", wi.id, w.title)),
            EntityRef::Url(u) => Some(u.clone()),
        }
        .unwrap_or_else(|| target.key())
    }

    fn subtitle_of(&self, target: &EntityRef) -> Option<String> {
        match target {
            EntityRef::Task(id) => {
                let t = self.tasks.iter().find(|t| &t.id == id)?;
                self.rows
                    .iter()
                    .find(|r| r.id == t.row_id)
                    .map(|r| r.title.clone())
            }
            EntityRef::Pr(pr) => Some(pr.repo.clone()),
            EntityRef::WorkItem(wi) => Some(wi.project.clone()),
            _ => None,
        }
    }

    fn recent(&self, limit: u32) -> Vec<RecentItem> {
        let mut entries: Vec<&HistoryEntry> = self.history.iter().collect();
        entries.sort_by_key(|h| std::cmp::Reverse(h.visited_at));
        let mut out: Vec<RecentItem> = Vec::new();
        for h in entries {
            if out.iter().any(|r| r.target == h.target) {
                continue;
            }
            out.push(RecentItem {
                target: h.target.clone(),
                title: h.title.clone(),
                state: match &h.target {
                    EntityRef::Pr(pr) => self.pr_snapshot(pr).map(PrSnapshot::remote_state),
                    _ => None,
                },
                last_visited: h.visited_at,
                pinned: self.pinned.contains(&h.target),
            });
        }
        out.sort_by_key(|r| !r.pinned);
        out.truncate(limit as usize);
        out
    }

    /// The PR or work item a link names: a URL, or a bare work item id (`1234`, `#1234`, `AB#1234`).
    pub fn link_target(&self, text: &str) -> Option<EntityRef> {
        let by_id = pabrica_core::bare_work_item_id(text).and_then(|id| {
            // A bare id names a work item on the first Azure DevOps account set up.
            let (provider, _, project) = self.integrations.ado.first()?;
            Some(EntityRef::WorkItem(WorkItemRef {
                provider: provider.clone(),
                project: project.clone(),
                id,
            }))
        });
        by_id.or_else(|| crate::events::parse_url(text, &self.integrations))
    }

    /// For a pasted PR or work item link, or `AB#1234`: the item itself, then any row made from it.
    pub fn link_hits(&self, q: &SearchQuery) -> Vec<SearchHit> {
        // In search a bare number is too common to read as a work item, so it needs `AB#`.
        let text = q.text.trim();
        let id_like = pabrica_core::bare_work_item_id(text).is_some();
        if id_like && !text.to_ascii_uppercase().starts_with("AB#") {
            return Vec::new();
        }
        let Some(target) = self.link_target(text) else {
            return Vec::new();
        };
        let (kind, title) = match &target {
            EntityRef::Pr(p) => (
                SearchKind::Pr,
                self.pr_snapshot(p)
                    .map_or_else(|| format!("{}#{}", p.repo, p.number), |s| s.title.clone()),
            ),
            EntityRef::WorkItem(w) => (
                SearchKind::WorkItem,
                self.work_items
                    .iter()
                    .find(|s| &s.wi == w)
                    .map_or_else(|| format!("Work item {}", w.id), |s| s.title.clone()),
            ),
            _ => return Vec::new(),
        };
        let rows = self.rows.iter().filter(|r| match &target {
            EntityRef::Pr(p) => r.pr.as_ref() == Some(p),
            EntityRef::WorkItem(w) => r.work_item.as_ref() == Some(w),
            _ => false,
        });
        let mut out = vec![SearchHit {
            target: target.clone(),
            kind,
            title,
            snippet: String::new(),
            score: 1000.0,
        }];
        out.extend(rows.map(|r| SearchHit {
            target: EntityRef::Row(r.id.clone()),
            kind: SearchKind::Row,
            title: r.title.clone(),
            snippet: if r.is_open() {
                "Row".into()
            } else {
                "Closed row".into()
            },
            score: 999.0,
        }));
        out
    }

    /// Substring search over the board and todos, for stores without an index.
    pub fn search_local(&self, q: &SearchQuery) -> Vec<SearchHit> {
        let text = q.text.to_lowercase();
        let wants = |k: SearchKind| q.kinds.is_empty() || q.kinds.contains(&k);
        let hit = |target, kind, title: &str| SearchHit {
            target,
            kind,
            title: title.to_owned(),
            snippet: String::new(),
            score: 1.0,
        };
        let mut out = Vec::new();
        if wants(SearchKind::Row) {
            out.extend(
                self.rows
                    .iter()
                    .filter(|r| r.title.to_lowercase().contains(&text))
                    .map(|r| hit(EntityRef::Row(r.id.clone()), SearchKind::Row, &r.title)),
            );
        }
        if wants(SearchKind::Task) {
            out.extend(
                self.tasks
                    .iter()
                    .filter(|t| t.title.to_lowercase().contains(&text))
                    .map(|t| hit(EntityRef::Task(t.id.clone()), SearchKind::Task, &t.title)),
            );
        }
        if wants(SearchKind::Todo) {
            out.extend(
                self.todos
                    .iter()
                    .filter(|t| t.title.to_lowercase().contains(&text))
                    .map(|t| hit(EntityRef::Todo(t.id.clone()), SearchKind::Todo, &t.title)),
            );
        }
        out.truncate(q.limit as usize);
        out
    }
}

/// Agent 1 to N, all general: each picks its model per task kind. Then me.
pub fn roster(c: &Config) -> Vec<Agent> {
    let n = c
        .orchestrator
        .max_parallel_agents
        .clamp(1, pabrica_config::MAX_AGENTS);
    let agent = |id: AgentId, name: String, role| Agent {
        id,
        name,
        role,
        model: ModelPolicy::Dynamic,
        enabled: true,
        skills: Default::default(),
    };
    let clones = clone_agents(c)
        .into_iter()
        .map(|(id, name, _)| agent(id, name, AgentRole::Dynamic));
    (1..=n)
        .map(|i| {
            agent(
                AgentId::from(format!("agent-{i}")),
                format!("Agent {i}"),
                AgentRole::Dynamic,
            )
        })
        .chain(clones)
        .chain([agent(AgentId::me(), "Me".into(), AgentRole::Human)])
        .collect()
}

/// One agent per pool clone, named `<agent_prefix>-<clone>`, e.g. `ccw-3`, or after the repo when no prefix is set.
/// Returns its id, name and clone.
/// Starts the error when no pool clone could be had; the task waits for another agent.
pub const NO_FREE_CLONE: &str = "no free clone in the pool of";

pub fn clone_agents(c: &Config) -> Vec<(AgentId, String, std::path::PathBuf)> {
    c.repos
        .iter()
        .flat_map(|r| {
            r.pool.iter().map(move |p| {
                let name = clone_agent_name(r.id.as_str(), r.agent_prefix.as_deref(), p);
                (AgentId::from(name.clone()), name, p.clone())
            })
        })
        .collect()
}

pub use pabrica_core::clone_agent_name;

pub(crate) fn open_action(target: EntityRef) -> NotificationAction {
    NotificationAction {
        label: "Open".into(),
        command: Command::AppNavigate {
            route: Route::Entity(target),
        },
    }
}

pub(crate) fn first_line(s: &str) -> String {
    let line = s.lines().next().unwrap_or("").trim();
    if line.chars().count() > 80 {
        format!("{}...", line.chars().take(80).collect::<String>())
    } else {
        line.to_owned()
    }
}

impl State {
    /// The first turn for a task, from S6's prompt builder.
    pub(crate) fn task_prompt(&self, row: &Row, task: &Task) -> String {
        let arts: Vec<Artifact> = self
            .artifacts
            .iter()
            .filter(|a| a.row_id == row.id)
            .cloned()
            .collect();
        let decs: Vec<Decision> = self
            .decisions
            .iter()
            .filter(|d| d.row_id == row.id)
            .cloned()
            .collect();
        let mut p = pabrica_agents::task_prompt(row, task, &arts, &decs);
        if task.kind == TaskKind::Evidence {
            let dir = self.evidence_root.join(row.id.as_str());
            p = pabrica_agents::with_evidence_folder(p, &dir);
        }
        if task.kind == TaskKind::VerifyMatrix {
            let dir = self.verify_dir(&row.id);
            p = pabrica_agents::with_verify_matrix(p, &self.verify_envs, &dir);
        }
        let p = match self.task_skills.get(&task.kind) {
            Some(skill) => pabrica_agents::with_skill(p, skill),
            None => p,
        };
        match self.task_instructions.get(&task.kind) {
            Some(text) => pabrica_agents::with_instructions(p, text),
            None => p,
        }
    }
}

impl State {
    /// Drops history before `before` (all of it when `None`), keeping pinned items.
    fn clear_history(&mut self, before: Option<Timestamp>) {
        let pinned = self.pinned.clone();
        self.history
            .retain(|h| pinned.contains(&h.target) || before.is_some_and(|b| h.visited_at >= b));
        self.out.changes.push(Change::ClearHistory {
            before,
            keep: pinned,
        });
    }
}

impl State {
    /// False once the PR is out of draft or we already asked; marking ready twice is a no-op.
    pub fn needs_mark_ready(&self, pr: &PrRef) -> bool {
        !self.marked_ready.contains(pr) && self.pr_snapshot(pr).is_none_or(|p| p.draft)
    }

    /// Mark-ready failed: forget the attempt so `pr.mark_ready` can retry it.
    pub fn mark_ready_failed(&mut self, pr: &PrRef, error: String, notify: bool, now: Timestamp) {
        self.marked_ready.remove(pr);
        self.mark_ready_task_failed(pr, &error, now);
        if notify {
            self.notify(
                NotificationKind::Custom,
                format!("Could not mark {} #{} ready", pr.repo, pr.number),
                format!("{error}. Retry from the PR pane."),
                Some(EntityRef::Pr(pr.clone())),
                vec![open_action(EntityRef::Pr(pr.clone()))],
                format!("mark-ready-failed:{pr}:{}", now.timestamp_micros()),
                now,
            );
        }
    }
}

/// Appends a note for the agent to a fresh prompt.
fn with_note(prompt: String, note: Option<String>) -> String {
    match note {
        Some(n) => format!("{prompt}\n\n{n}"),
        None => prompt,
    }
}

fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// The commit a Merge task was raised for, from its merge-ready event key.
fn merge_sha(t: &Task) -> Option<String> {
    match &t.origin {
        TaskOrigin::Event { key } => key
            .rsplit_once("merge_ready@")
            .map(|(_, s)| s.to_owned())
            .filter(|s| !s.is_empty()),
        _ => None,
    }
}

/// A row that works on a PR uses the PR's head branch; a review row needs none.
pub(crate) fn pr_branch(kind: RowKind, pr: Option<&PrSnapshot>) -> Option<String> {
    pr.filter(|_| kind != RowKind::PrReview)
        .map(|s| s.head_branch.clone())
        .filter(|b| !b.is_empty())
}

impl State {
    /// The secret for `id`, made on first use; the session's processes get it in their environment.
    pub fn session_token(&mut self, id: &SessionId) -> String {
        self.tokens
            .entry(id.clone())
            .or_insert_with(|| uuid::Uuid::new_v4().simple().to_string())
            .clone()
    }

    /// Forgets `id`'s token once its process is gone, so a leaked token stops working (S10).
    /// A resume or a take-over makes a new one.
    pub fn revoke_token(&mut self, id: &SessionId) {
        self.tokens.remove(id);
    }

    /// The session a socket client speaks for. A named session or a token must be proven by the
    /// token the engine gave that session, so an agent cannot borrow another session's id.
    pub fn claimed_session(
        &self,
        session: Option<&SessionId>,
        token: Option<&str>,
    ) -> Result<Option<SessionId>, String> {
        let Some(token) = token else {
            return match session {
                None => Ok(None),
                Some(s) => Err(format!("session {s} sent no PABRICA_SESSION_TOKEN")),
            };
        };
        let owner = self
            .tokens
            .iter()
            .find(|(_, t)| t.as_str() == token)
            .map(|(s, _)| s.clone())
            .ok_or("PABRICA_SESSION_TOKEN is not valid")?;
        match session {
            Some(s) if *s != owner => Err(format!("PABRICA_SESSION_TOKEN does not belong to {s}")),
            _ => Ok(Some(owner)),
        }
    }
}

/// Kinds whose agent may commit to the row's branch. Cleanup is left out: it must not bring back a merged branch.
fn pushes_after(kind: TaskKind) -> bool {
    use TaskKind::*;
    matches!(
        kind,
        Develop
            | Fix
            | Review
            | Test
            | AddressComment
            | FixCi
            | FixTests
            | ResolveConflict
            | UpdateBranch
    )
}
