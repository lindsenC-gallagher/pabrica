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

mod access;
mod commands;
mod handle;
#[cfg(test)]
mod note_tests;
mod rows;
mod search;
mod stopping;
mod tasks;
pub(crate) mod trash;

pub(crate) use stopping::NOT_NOW;
#[cfg(test)]
pub(crate) use stopping::{STOP_PROMPT, STOP_WITHIN};

/// The id in config of pabrica's own repo, where pabrica rows work.
pub(crate) const PABRICA_REPO: &str = "pabrica";

pub(crate) const RESUME_PROMPT: &str = "Continue where you stopped.";
/// The title of my follow-up on a finished report until its answer comes.
pub(super) const FOLLOW_UP_WAITS: &str = "Your follow-up, waiting for its answer";
/// How long a crashed session waits before its one retry. A Windows shutdown can kill `claude`
/// before pabrica, and an instant retry would die too and block the task as Agent failed.
pub(crate) const RETRY_DELAY_SECS: i64 = 15;

/// Side effects the engine runs after a message.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Control(SessionId, AgentControl),
    /// Close the terminal I had this session in: its task moved on.
    CloseTerminal(SessionId),
    RemoveWorkspace(Row),
    /// Undo a removal that was cut off.
    PutFolderBack(Row),
    /// Push the row's branch to `origin` after a develop or fix task (E2E).
    PushBranch(Row),
    Toast(Notification),
    Provider(ProviderAction),
    /// Post a task's reply on its review thread, and report what became of it.
    PostReply {
        task: TaskId,
        action: ProviderAction,
    },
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
    /// My `@claude` comment on a work item: the item's chat answers inside it (`chat.md`).
    AnswerMention {
        wi: WorkItemRef,
        comment_id: String,
        excerpt: String,
        url: String,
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
    /// The weekly timesheet reminder; off while the page is.
    pub timesheet: TimesheetReminder,
    /// Saved in kv `timesheet.reminded`.
    pub timesheet_reminded: Option<crate::timesheet::Reminded>,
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
    /// The terminals I have open on rows.
    pub terms: HashMap<TerminalId, OpenTerm>,
    /// Sessions whose work ended while I had them: handed back, they end too.
    pub end_later: HashSet<SessionId>,
    /// Set while a window command runs that asked me before it closes my Claude.
    pub may_close: bool,
    /// Closed rows whose folder goes once nobody works in it, until it is gone. Saved: no other
    /// folder goes at start.
    pub remove_later: Vec<RowId>,
    /// Reviews that closed because the author closed the PR, so they open with it again. Saved.
    pub closed_with_pr: Vec<RowId>,
    /// When a folder that could not be removed is tried again.
    pub remove_again_at: HashMap<RowId, Timestamp>,
    /// `orchestrator.remove_folders`.
    pub remove_folders: bool,
    /// With it off: rows where a cut-off removal was looked for.
    pub put_back: HashSet<RowId>,
    /// Repos whose rows borrow a clone of mine.
    pub pooled: HashSet<RepoId>,
    /// Rows a terminal of mine is opening on, once for each terminal.
    pub opening: Vec<RowId>,
    /// Rows whose folder or clone is being given up right now.
    pub removing: HashSet<RowId>,
    /// Sessions I have whose terminal ended by itself, and when they go back. A shutdown can end
    /// `claude` before pabrica, and those are still mine at the next start.
    pub gone_at: HashMap<SessionId, Timestamp>,
    /// Ended sessions whose process is finishing its last turn; each holds a slot until it exits.
    pub finishing: HashSet<SessionId>,
    /// Agents I asked to stop, and until when they may leave their work in order. Saved.
    pub stopping: HashMap<SessionId, Timestamp>,
    /// Text to send when a requeued task's session resumes.
    pub pending_prompt: HashMap<TaskId, String>,
    /// The note on its way to Claude in each session, still in `pending_prompt` too.
    pub sent_notes: HashMap<SessionId, (TaskId, String)>,
    /// Why the next status change happens, for the task's Activity.
    pub because: Option<String>,
    /// The PR's head commit when a task's session began.
    pub began_on: HashMap<TaskId, String>,
    /// Tasks I said "Not yet" to: kept Waiting, off the queue and quiet, until then.
    pub task_snoozes: HashMap<TaskId, Timestamp>,
    /// The open permission request per session.
    pub pending_permissions: HashMap<SessionId, String>,
    /// The open ask-the-user request per session.
    pub pending_questions: HashMap<SessionId, String>,
    pub retries: HashMap<TaskId, u32>,
    /// Crashed tasks held off the queue until then, so a shutdown cannot spend their retry.
    pub retry_at: HashMap<TaskId, Timestamp>,
    /// Claude mention tasks made from the poll batch being placed; cleared per batch.
    pub batch_mentions: HashSet<TaskId>,
    /// Integration events waiting for a PR's detail before they can be placed.
    pub unlinked: HashMap<PrRef, Vec<IntegrationEvent>>,
    /// Review-thread replies waiting for the row's branch push. A restart gives each back to me.
    pub thread_replies: HashMap<RowId, Vec<(TaskId, ProviderAction, Timestamp)>>,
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
    /// A hash of each detail as its host last gave it, so one that says nothing new tells nobody.
    pub detail_seen: HashMap<EntityRef, u64>,
    /// When a poll last told of each PR's review: a read asked before that does not know it.
    pub review_told: HashMap<PrRef, Timestamp>,
    /// When the last read of each PR was asked: a poll asked before that knows less.
    pub pr_read: HashMap<PrRef, Timestamp>,
    /// Repos checked out in place, from config.
    pub in_place: HashSet<RepoId>,
    /// The branch of pabrica's own repo, when config has it. Its rows work on that branch.
    pub(crate) own_branch: Option<String>,
    /// Repos whose agents and shells run in their dev container, from config.
    pub devcontainer_repos: HashSet<RepoId>,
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
    /// My PagerDuty on-call shifts from the last read; never saved.
    pub shifts: Vec<pabrica_integrations::pagerduty::OnCallShift>,
    /// The shift the window was last told about.
    pub(crate) was_on_call: Option<pabrica_core::OnCall>,
    /// The latest Claude rate-limit report per window; never saved.
    pub claude_limits: pabrica_core::ClaudeLimits,
    /// Dev container agents idle, stopping or stopped for idleness (`agents.devcontainer_idle_mins`).
    pub idle: crate::idle_stop::IdleStops,
    pub last_toast: HashMap<RowId, Timestamp>,
    /// YOLO rows: questions already answered for me, and answers waiting for a turn end (U9).
    pub yolo: crate::yolo::YoloState,
    /// The secret each agent session was given (`PABRICA_SESSION_TOKEN`); never stored or shown.
    tokens: HashMap<SessionId, String>,
    /// The last row and task numbers handed out; short refs are never reused.
    pub(crate) ref_counters: (u64, u64),
    /// What window deletes removed lately, for `trash.restore`.
    pub trash: trash::Trash,
    next_seq: u64,
    pub out: Outbox,
}

pub(crate) mod kv {
    pub const PAUSED: &str = "orchestrator.paused";
    pub const STOPPING: &str = "sessions.stopping";
    pub const PINNED: &str = "history.pinned";
    pub const DND: &str = "notify.dnd_until";
    pub const FOREIGN_PRS: &str = "prs.foreign";
    pub const PENDING_PROMPTS: &str = "tasks.pending_prompt";
    pub const SNOOZED_TASKS: &str = "tasks.snoozed";
    pub const BOARD_FILTER: &str = "ui.board_filter";
    pub const REMOVE_LATER: &str = "rows.remove_later";
    pub const CLOSED_WITH_PR: &str = "rows.closed_with_pr";
    /// YOLO tasks whose one auto-answered question is spent (U9).
    pub const YOLO_NUDGED: &str = "yolo.nudged";
    /// The last row and task short ref numbers, `[rows, tasks]`.
    pub const REF_COUNTERS: &str = "ids.ref_counters";
    /// The demo's clock offset and auto-play.
    pub const DEMO: &str = "demo.controls";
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
            timesheet: TimesheetReminder::default(),
            timesheet_reminded: loaded
                .kv
                .get(crate::timesheet::KV)
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
            integrations: IntegrationPrefs::default(),
            identities: Vec::new(),
            health: HashMap::new(),
            screen: None,
            was_on_call: None,
            action_names: None,
            // The old `ui.board.filters` config key is read until the first save.
            board_filter: loaded
                .kv
                .get(kv::BOARD_FILTER)
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_else(|| config.ui.board.filters.clone()),
            live: HashSet::new(),
            terms: HashMap::new(),
            end_later: HashSet::new(),
            may_close: false,
            remove_later: loaded
                .kv
                .get(kv::REMOVE_LATER)
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            closed_with_pr: loaded
                .kv
                .get(kv::CLOSED_WITH_PR)
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            remove_again_at: HashMap::new(),
            remove_folders: false,
            put_back: HashSet::new(),
            pooled: HashSet::new(),
            opening: Vec::new(),
            removing: HashSet::new(),
            gone_at: HashMap::new(),
            finishing: HashSet::new(),
            stopping: (loaded.kv.get(kv::STOPPING))
                .and_then(|v| serde_json::from_value::<Vec<SessionId>>(v.clone()).ok())
                .unwrap_or_default()
                .into_iter()
                .map(|id| (id, now))
                .collect(),
            sent_notes: HashMap::new(),
            because: None,
            began_on: HashMap::new(),
            pending_prompt: loaded
                .kv
                .get(kv::PENDING_PROMPTS)
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            pending_permissions: HashMap::new(),
            pending_questions: HashMap::new(),
            retries: HashMap::new(),
            retry_at: HashMap::new(),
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
            own_branch: None,
            devcontainer_repos: HashSet::new(),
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
            idle: Default::default(),
            shifts: Vec::new(),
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
            detail_seen: HashMap::new(),
            review_told: HashMap::new(),
            pr_read: HashMap::new(),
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
            trash: trash::Trash::default(),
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
        self.own_branch = (c.repos.iter())
            .find(|r| r.id.0 == PABRICA_REPO)
            .map(|r| r.default_branch.clone().unwrap_or_else(|| "main".into()));
        self.remove_folders = c.orchestrator.remove_folders;
        self.pooled = (c.repos.iter())
            .filter(|r| !r.pool.is_empty())
            .map(|r| r.id.clone())
            .collect();
        self.devcontainer_repos = c
            .repos
            .iter()
            .filter(|r| r.devcontainer)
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
        self.timesheet = c.timesheet;
        self.timesheet.remind &= c.features.timesheet;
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
        self.recover_replies(now);
        let mut launches = Vec::new();
        // Two taken-over sessions of one task would work in one folder: only its current one is mine.
        let old: Vec<_> = (self.sessions.iter())
            .filter(|s| s.state == SessionState::Interactive)
            .filter(|s| {
                let task = s.task_id.as_ref().and_then(|t| self.task(t).ok());
                task.is_some_and(|t| !t.is_open() || t.session.as_ref() != Some(&s.id))
            })
            .map(|s| s.id.clone())
            .collect();
        for id in old {
            self.hand_back(&id, now);
            self.tell_handed_back(&id, now);
        }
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
            let stopped = self.stopping.contains_key(&s.id);
            if stopped || self.i_keep_agents_off(&self.tasks[ti].row_id) {
                let id = self.tasks[ti].id.clone();
                let _ = self.move_task(&id, TaskStatus::Waiting, TransitionCause::Requeue, now);
                continue;
            }
            match (
                &s.claude_session_id,
                self.row(&self.tasks[ti].row_id).cloned(),
            ) {
                (Some(claude), Ok(row)) => {
                    self.sessions[i].state = SessionState::Starting;
                    let task = self.tasks[ti].id.clone();
                    let note = self.note_to_send(&task, &s.id);
                    launches.push(Launch {
                        session: self.sessions[i].clone(),
                        row,
                        task: self.tasks[ti].clone(),
                        resume: Some(claude.clone()),
                        prompt: note.unwrap_or_else(|| RESUME_PROMPT.into()),
                    });
                }
                _ => {
                    let id = self.tasks[ti].id.clone();
                    self.end_session(&s.id, now);
                    let _ = self.move_task(&id, TaskStatus::Waiting, TransitionCause::Requeue, now);
                }
            }
        }
        if !self.stopping.is_empty() {
            self.stopping.clear();
            self.save_stopping();
        }
        // An answer that waited for a handoff, which the restart cut off.
        for id in self.pending_prompt.keys().cloned().collect::<Vec<_>>() {
            self.requeue_note(&id, now);
        }
        launches
    }
}

/// A terminal I have open in a row's folder: a plain shell, or `claude` on a session.
pub struct OpenTerm {
    pub row: RowId,
    pub session: Option<SessionId>,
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
pub(crate) fn pushes_after(kind: TaskKind) -> bool {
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
