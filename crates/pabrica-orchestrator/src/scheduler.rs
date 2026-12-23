//! The pure scheduling pass. Owned by stream S8.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use pabrica_core::*;

pub use crate::workspace::PoolSlots;

pub struct SchedInput<'a> {
    pub rows: &'a [Row],
    pub tasks: &'a [Task],
    pub agents: &'a [Agent],
    pub sessions: &'a [Session],
    pub limits: Limits,
    pub paused: bool,
    /// Repos with `isolation: in_place`: one checkout, so one row in flight at a time.
    pub in_place: &'a HashSet<RepoId>,
    /// Sessions with a live process; one waiting on me still holds its slot.
    pub live: &'a HashSet<SessionId>,
    /// Sessions I had whose terminal is still closing.
    pub closing: &'a HashSet<SessionId>,
    /// Processes told to finish after their task closed; each holds a slot until it exits.
    pub finishing: usize,
    /// Snoozed tasks stay off the queue until they wake.
    pub snoozed: &'a HashSet<TaskId>,
    /// Kinds switched off in the sidebar's token menu: they run only once I assign an agent.
    pub manual_kinds: &'a std::collections::BTreeSet<TaskKind>,
    /// Clean session per task kind from config; kinds not listed use `default_clean_session`.
    pub clean_session: &'a std::collections::BTreeMap<TaskKind, bool>,
    /// Each pooled repo's free clones and the clone each row holds.
    pub pools: &'a HashMap<RepoId, PoolSlots>,
    /// The clone each clone agent works in. Other agents take rows of repos with no pool.
    pub agent_clones: &'a HashMap<AgentId, PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub max_parallel_agents: usize,
    /// 0 means no cap.
    pub max_active_rows: usize,
    /// Repair tasks resume the row's develop session below this context ratio.
    pub resume_below: f32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_parallel_agents: 3,
            max_active_rows: 2,
            resume_below: 0.60,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assignment {
    pub task: TaskId,
    pub agent: AgentId,
    pub model: String,
    pub session: SessionPlan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionPlan {
    Fresh,
    Resume(SessionId),
}

/// A session that holds an agent slot.
pub fn is_running(s: &Session) -> bool {
    matches!(s.state, SessionState::Starting | SessionState::Running)
}

/// A row is in flight when a task is running or blocked on an agent's question.
pub fn in_flight_rows(tasks: &[Task]) -> HashSet<RowId> {
    tasks
        .iter()
        .filter(|t| t.holds_row())
        .map(|t| t.row_id.clone())
        .collect()
}

/// The board's Available rule, minus my own tasks: those wait for me, not an agent.
fn is_ready(t: &Task, input: &SchedInput) -> bool {
    !t.is_assigned_to_me()
        && (t.assignee.is_some() || !input.manual_kinds.contains(&t.kind))
        && is_available(t, input.rows, input.tasks, input.snoozed)
}

/// Decides which waiting tasks start now, on which agent, model and session.
pub fn plan(input: &SchedInput) -> Vec<Assignment> {
    plan_explained(input).0
}

/// Why a ready task did not start this pass, for the action log.
pub type Skip = (TaskId, &'static str);

/// `plan`, plus each ready task that did not start and why.
pub fn plan_explained(input: &SchedInput) -> (Vec<Assignment>, Vec<Skip>) {
    let mut skips: Vec<Skip> = Vec::new();
    if input.paused {
        let ready = input.tasks.iter().filter(|t| is_ready(t, input));
        return (
            Vec::new(),
            ready.map(|t| (t.id.clone(), "paused")).collect(),
        );
    }
    let rows: HashMap<&RowId, &Row> = input.rows.iter().map(|r| (&r.id, r)).collect();
    let started: HashSet<&RowId> = input
        .tasks
        .iter()
        .filter(|t| t.status != TaskStatus::Waiting && !t.kind.runs_remotely())
        .map(|t| &t.row_id)
        .collect();

    let mut ready: Vec<&Task> = input.tasks.iter().filter(|t| is_ready(t, input)).collect();
    ready.sort_by_key(|t| {
        (
            !started.contains(&t.row_id),
            rows.get(&t.row_id).map_or(i64::MAX, |r| r.rank),
            !t.kind.is_repair(),
            t.created_at,
            t.order,
        )
    });

    // I work in these rows' folders, whatever the task's status: no agent may join me there.
    let yours: HashSet<&RowId> = (input.sessions.iter())
        .filter(|s| s.state == SessionState::Interactive || input.closing.contains(&s.id))
        .filter_map(|s| {
            input
                .tasks
                .iter()
                .find(|t| Some(&t.id) == s.task_id.as_ref())
        })
        .map(|t| &t.row_id)
        .collect();
    let mut in_flight = in_flight_rows(input.tasks);
    let holds_slot = |s: &&Session| {
        is_running(s) || (s.state == SessionState::WaitingHuman && input.live.contains(&s.id))
    };
    let mut busy: HashSet<AgentId> = input
        .sessions
        .iter()
        .filter(holds_slot)
        .map(|s| s.agent_id.clone())
        .collect();
    let mut running = input.sessions.iter().filter(holds_slot).count() + input.finishing;
    let repo_of = |row: &RowId| rows.get(row).and_then(|r| r.repo.as_ref());
    // One checkout per in_place repo, so one row there at a time.
    let mut in_place_rows: HashMap<&RepoId, RowId> = in_flight
        .iter()
        .filter_map(|r| {
            repo_of(r)
                .filter(|id| input.in_place.contains(*id))
                .map(|id| (id, r.clone()))
        })
        .collect();
    // Clones taken this pass, or by an agent still busy before its row's clone is recorded.
    let mut taken: HashSet<&PathBuf> = input
        .tasks
        .iter()
        .filter(|t| in_flight.contains(&t.row_id))
        .filter_map(|t| t.assignee.as_ref())
        .chain(&busy)
        .filter_map(|a| input.agent_clones.get(a))
        .collect();
    let mut out = Vec::new();

    for t in ready {
        if running >= input.limits.max_parallel_agents {
            skips.push((t.id.clone(), "max_parallel_agents"));
            continue;
        }
        if yours.contains(&t.row_id) {
            skips.push((t.id.clone(), "session_yours"));
            continue;
        }
        let cap = input.limits.max_active_rows;
        if cap > 0
            && !started.contains(&t.row_id)
            && !in_flight.contains(&t.row_id)
            && in_flight.len() >= cap
        {
            skips.push((t.id.clone(), "max_active_rows"));
            continue;
        }
        // One agent per row: its branch has one session at a time, so no two agents touch its files.
        if in_flight.contains(&t.row_id) {
            skips.push((t.id.clone(), "row_busy"));
            continue;
        }
        let shared = repo_of(&t.row_id).filter(|id| input.in_place.contains(*id));
        if shared.is_some_and(|id| in_place_rows.get(id).is_some_and(|r| *r != t.row_id)) {
            skips.push((t.id.clone(), "in_place_repo_busy"));
            continue;
        }
        // A pooled repo's row runs on the agent of the clone it holds, else of a free one.
        let clone_of = |a: &Agent| input.agent_clones.get(&a.id);
        let candidates: Vec<&Agent> = match repo_of(&t.row_id).and_then(|id| input.pools.get(id)) {
            Some(pool) => {
                let fits = |c: &PathBuf| match pool.held.get(&t.row_id) {
                    Some(held) => held == c,
                    None => pool.free.contains(c) && !taken.contains(c),
                };
                input
                    .agents
                    .iter()
                    .filter(|a| clone_of(a).is_some_and(fits))
                    .collect()
            }
            None => input
                .agents
                .iter()
                .filter(|a| clone_of(a).is_none())
                .collect(),
        };
        let row_agent = rows.get(&t.row_id).and_then(|r| r.agent.as_ref());
        let Some(agent) = pick_agent(t, row_agent, &candidates, &busy) else {
            skips.push((t.id.clone(), "no_idle_agent"));
            continue;
        };
        taken.extend(clone_of(agent));
        busy.insert(agent.id.clone());
        in_flight.insert(t.row_id.clone());
        if let Some(id) = shared {
            in_place_rows.insert(id, t.row_id.clone());
        }
        running += 1;
        out.push(Assignment {
            task: t.id.clone(),
            agent: agent.id.clone(),
            model: model_for(agent, t.kind),
            session: session_plan(t, input),
        });
    }
    (out, skips)
}

/// The task's assignee, else its row's agent, else the best idle fit.
fn pick_agent<'a>(
    t: &Task,
    row_agent: Option<&AgentId>,
    agents: &[&'a Agent],
    busy: &HashSet<AgentId>,
) -> Option<&'a Agent> {
    let idle = |a: &&&'a Agent| a.enabled && !a.is_human() && !busy.contains(&a.id);
    // An assignee that no longer exists, or cannot take this row, counts as unassigned.
    if let Some(id) = t
        .assignee
        .as_ref()
        .or(row_agent)
        .filter(|id| agents.iter().any(|a| &a.id == *id))
    {
        return agents.iter().filter(idle).find(|a| &a.id == id).copied();
    }
    best_fit(agents.iter().filter(idle).copied(), t.kind)
}

pub fn model_for(agent: &Agent, kind: TaskKind) -> String {
    match &agent.model {
        ModelPolicy::Fixed(m) => m.clone(),
        ModelPolicy::Dynamic => default_model(kind).to_owned(),
    }
}

fn resumable(s: &Session) -> bool {
    s.claude_session_id.is_some() && s.state != SessionState::Ended
}

fn session_plan(t: &Task, input: &SchedInput) -> SessionPlan {
    // Our own interrupted or answered session carries on.
    if let Some(s) = t
        .session
        .as_ref()
        .and_then(|id| input.sessions.iter().find(|s| &s.id == id))
        .filter(|s| resumable(s))
    {
        return SessionPlan::Resume(s.id.clone());
    }
    let clean = input
        .clean_session
        .get(&t.kind)
        .copied()
        .unwrap_or_else(|| default_clean_session(t.kind));
    if clean {
        return SessionPlan::Fresh;
    }
    // Plan carries on Research's (a bug's: Reproduce's) session, or its own when I send it back;
    // repairs carry on Develop's. Any other kind set to carry on takes the row's latest session.
    let parents: Option<&[TaskKind]> = match t.kind {
        TaskKind::Plan => Some(&[TaskKind::Research, TaskKind::Reproduce, TaskKind::Plan]),
        k if k.is_repair() => Some(&[TaskKind::Develop, TaskKind::Fix]),
        _ => None,
    };
    let develop_tasks: HashSet<&TaskId> = input
        .tasks
        .iter()
        .filter(|x| x.row_id == t.row_id && parents.is_none_or(|p| p.contains(&x.kind)))
        .map(|x| &x.id)
        .collect();
    input
        .sessions
        .iter()
        .filter(|s| {
            s.task_id
                .as_ref()
                .is_some_and(|id| develop_tasks.contains(id))
        })
        .filter(|s| s.claude_session_id.is_some() && !is_running(s))
        .filter(|s| s.context_ratio() < input.limits.resume_below)
        .max_by_key(|s| s.updated_at)
        .map_or(SessionPlan::Fresh, |s| SessionPlan::Resume(s.id.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone, Utc};

    fn t0() -> Timestamp {
        Utc.with_ymd_and_hms(2026, 12, 16, 9, 0, 0).unwrap()
    }

    struct World {
        rows: Vec<Row>,
        tasks: Vec<Task>,
        agents: Vec<Agent>,
        sessions: Vec<Session>,
        limits: Limits,
        paused: bool,
        in_place: HashSet<RepoId>,
        live: HashSet<SessionId>,
        closing: HashSet<SessionId>,
        finishing: usize,
        snoozed: HashSet<TaskId>,
        manual_kinds: std::collections::BTreeSet<TaskKind>,
        clean_session: std::collections::BTreeMap<TaskKind, bool>,
        pools: HashMap<RepoId, PoolSlots>,
        agent_clones: HashMap<AgentId, PathBuf>,
    }

    fn agent(id: &str, role: AgentRole, model: &str) -> Agent {
        Agent {
            id: id.into(),
            name: id.into(),
            role,
            model: ModelPolicy::from(model.to_owned()),
            enabled: true,
            skills: Default::default(),
        }
    }

    impl World {
        fn new() -> Self {
            Self {
                rows: vec![],
                tasks: vec![],
                agents: vec![
                    agent("architect", AgentRole::Architect, "fable"),
                    agent("developer", AgentRole::Developer, "opus"),
                    agent("reviewer", AgentRole::Reviewer, "fable"),
                    agent("tester", AgentRole::Tester, "opus"),
                    agent("me", AgentRole::Human, "dynamic"),
                ],
                sessions: vec![],
                limits: Limits::default(),
                paused: false,
                in_place: HashSet::new(),
                live: HashSet::new(),
                closing: HashSet::new(),
                finishing: 0,
                snoozed: HashSet::new(),
                manual_kinds: Default::default(),
                clean_session: Default::default(),
                pools: HashMap::new(),
                agent_clones: HashMap::new(),
            }
        }

        /// A row whose tasks are all ready, unchained, in the given order.
        fn row(&mut self, id: &str, rank: i64, kinds: &[TaskKind]) {
            self.rows.push(Row {
                id: id.into(),
                kind: RowKind::Feature,
                title: id.into(),
                body_md: String::new(),
                state: RowState::Open,
                rank,
                hold: false,
                yolo: false,
                parent: None,
                depends_on: vec![],
                repo: None,
                branch: None,
                pr: None,
                work_item: None,
                agent: None,
                created_at: t0(),
                closed_at: None,
                seq: 0,
            });
            for (i, k) in kinds.iter().enumerate() {
                self.task(id, &format!("{id}_{i}"), *k, TaskStatus::Waiting);
            }
        }

        fn task(&mut self, row: &str, id: &str, kind: TaskKind, status: TaskStatus) {
            let n = self.tasks.len() as i64;
            self.tasks.push(Task {
                id: id.into(),
                row_id: row.into(),
                kind,
                title: id.into(),
                body_md: String::new(),
                status,
                block: None,
                resolution: None,
                assignee: (role_for(kind) == AgentRole::Human).then(AgentId::me),
                depends_on: vec![],
                origin: TaskOrigin::Pipeline,
                session: None,
                order: n,
                url: None,
                created_at: t0() + Duration::seconds(n),
                answer: None,
                verdict: None,
                seq: 0,
                from_bot: false,
                reply: None,
            });
        }

        fn session(&mut self, id: &str, task: &str, agent: &str, state: SessionState) {
            self.sessions.push(Session {
                id: id.into(),
                claude_session_id: Some(format!("claude-{id}")),
                task_id: Some(task.into()),
                agent_id: agent.into(),
                cwd: ".".into(),
                model: "opus".into(),
                effort: None,
                state,
                context_tokens: 10,
                context_limit: 100,
                cost_usd: 0.0,
                last_action: None,
                updated_at: t0(),
            });
        }

        fn run(&self) -> Vec<Assignment> {
            plan(&SchedInput {
                rows: &self.rows,
                tasks: &self.tasks,
                agents: &self.agents,
                sessions: &self.sessions,
                limits: self.limits,
                paused: self.paused,
                in_place: &self.in_place,
                live: &self.live,
                closing: &self.closing,
                finishing: self.finishing,
                snoozed: &self.snoozed,
                manual_kinds: &self.manual_kinds,
                clean_session: &self.clean_session,
                pools: &self.pools,
                agent_clones: &self.agent_clones,
            })
        }

        fn started(&self) -> Vec<String> {
            self.run().into_iter().map(|a| a.task.0).collect()
        }

        fn status(&mut self, id: &str, s: TaskStatus) {
            self.tasks.iter_mut().find(|t| t.id.0 == id).unwrap().status = s;
        }
    }

    use TaskKind::*;

    #[test]
    fn top_row_wins() {
        let mut w = World::new();
        w.limits.max_parallel_agents = 1;
        w.row("b", 2, &[Research]);
        w.row("a", 1, &[Research]);
        assert_eq!(w.started(), ["a_0"]);
    }

    #[test]
    fn started_rows_beat_higher_ranked_new_rows() {
        let mut w = World::new();
        w.limits.max_parallel_agents = 1;
        w.row("top", 1, &[Plan]);
        w.row("low", 5, &[Research, Plan]);
        w.status("low_0", TaskStatus::Closed);
        assert_eq!(w.started(), ["low_1"]);
    }

    #[test]
    fn kinds_switched_off_wait_until_an_agent_is_assigned() {
        let mut w = World::new();
        w.limits.max_parallel_agents = 10;
        w.limits.max_active_rows = 0;
        w.row("pr", 1, &[CodeReview]);
        w.manual_kinds.insert(CodeReview);
        assert!(w.started().is_empty());
        w.tasks[0].assignee = Some("reviewer".into());
        assert_eq!(w.started(), ["pr_0"]);
    }

    #[test]
    fn repair_tasks_go_first_within_a_row() {
        let mut w = World::new();
        w.limits.max_parallel_agents = 1;
        w.row("a", 1, &[Develop, FixCi]);
        assert_eq!(w.started(), ["a_1"]);
    }

    #[test]
    fn focus_rule_caps_rows_in_flight() {
        let mut w = World::new();
        w.limits.max_active_rows = 2;
        w.limits.max_parallel_agents = 10;
        w.row("a", 1, &[Research]);
        w.row("b", 2, &[Research]);
        w.row("c", 3, &[Review]);
        // The architect is busy with a, so c's reviewer makes the second row in flight.
        assert_eq!(w.started(), ["a_0", "c_0"]);
        // With a second architect, a and b fill the cap and c waits.
        w.agents
            .push(agent("architect2", AgentRole::Architect, "fable"));
        assert_eq!(w.started(), ["a_0", "b_0"]);
    }

    #[test]
    fn focus_rule_counts_rows_already_running() {
        let mut w = World::new();
        w.limits.max_active_rows = 1;
        w.row("a", 1, &[Research, Review]);
        w.row("b", 2, &[Review]);
        w.status("a_0", TaskStatus::InProgress);
        w.session("s1", "a_0", "architect", SessionState::Running);
        // a is in flight and its one agent is busy; b is new and the cap is full.
        assert!(w.started().is_empty());
        w.limits.max_active_rows = 0;
        assert_eq!(w.started(), ["b_0"]);
    }

    #[test]
    fn a_claude_mention_takes_no_row_slot_and_never_starts() {
        let mut w = World::new();
        w.limits.max_active_rows = 1;
        w.row("a", 1, &[ClaudeMention]);
        w.row("b", 2, &[Review]);
        // Waiting: no local agent fits it.
        assert_eq!(w.started(), ["b_0"]);
        // In progress on GitHub: row a is not in flight here, so b still starts.
        w.status("a_0", TaskStatus::InProgress);
        assert_eq!(w.started(), ["b_0"]);
        w.status("a_0", TaskStatus::Answered);
        assert_eq!(w.started(), ["b_0"]);
    }

    #[test]
    fn a_question_keeps_the_row_in_flight_but_frees_the_slot() {
        let mut w = World::new();
        w.limits.max_active_rows = 1;
        w.limits.max_parallel_agents = 1;
        w.row("a", 1, &[Research]);
        w.row("b", 2, &[Review]);
        w.status("a_0", TaskStatus::Blocked);
        w.session("s1", "a_0", "architect", SessionState::WaitingHuman);
        // The slot is free, but b would be a second row in flight.
        assert!(w.started().is_empty());
        w.limits.max_active_rows = 2;
        assert_eq!(w.started(), ["b_0"]);
    }

    #[test]
    fn wip_limit_counts_running_sessions() {
        let mut w = World::new();
        w.limits.max_parallel_agents = 2;
        w.limits.max_active_rows = 0;
        w.row("a", 1, &[Research]);
        w.row("b", 2, &[Review]);
        w.row("c", 3, &[Test]);
        w.row("d", 4, &[Develop]);
        w.task("a", "a_run", Develop, TaskStatus::InProgress);
        w.session("s1", "a_run", "developer", SessionState::Running);
        // a has its agent already, so the free slot goes to b.
        assert_eq!(w.started(), ["b_0"]);
        w.limits.max_parallel_agents = 1;
        assert!(w.started().is_empty());
    }

    #[test]
    fn role_matching_and_dynamic_agents() {
        let mut w = World::new();
        w.limits.max_active_rows = 0;
        w.row("a", 1, &[Research]);
        w.row("b", 2, &[Review]);
        let got = w.run();
        assert_eq!(got[0].agent.0, "architect");
        assert_eq!(got[1].agent.0, "reviewer");
        assert_eq!(got[0].model, "fable");

        // No developer: a dynamic agent takes the work with the table's model.
        let mut w = World::new();
        w.agents.retain(|a| a.role != AgentRole::Developer);
        w.row("a", 1, &[Develop]);
        assert!(w.started().is_empty());
        w.agents.push(agent("any", AgentRole::Dynamic, "dynamic"));
        let got = w.run();
        assert_eq!(got[0].agent.0, "any");
        assert_eq!(got[0].model, "opus");
    }

    #[test]
    fn disabled_and_busy_agents_are_skipped() {
        let mut w = World::new();
        w.row("a", 1, &[Research]);
        w.agents[0].enabled = false;
        assert!(w.started().is_empty());
        w.agents[0].enabled = true;
        w.task("a", "x", Plan, TaskStatus::InProgress);
        w.session("s1", "x", "architect", SessionState::Running);
        assert!(w.started().is_empty());
    }

    #[test]
    fn an_unassigned_prompt_needs_the_develop_skill() {
        let mut w = World::new();
        w.row("a", 1, &[Manual]);
        assert_eq!(w.run()[0].agent.0, "developer");
        // The developer has fewer skills than a dynamic agent, so it still wins.
        w.agents.push(agent("any", AgentRole::Dynamic, "dynamic"));
        assert_eq!(w.run()[0].agent.0, "developer");
        w.agents.retain(|a| a.role != AgentRole::Developer);
        assert_eq!(w.run()[0].agent.0, "any");
        // Mine waits for me.
        w.tasks[0].assignee = Some(AgentId::me());
        assert!(w.started().is_empty());
    }

    #[test]
    fn the_agent_with_fewest_fitting_skills_takes_the_task() {
        let mut w = World::new();
        w.limits.max_active_rows = 0;
        let with = |id: &str, model: &str, skills: &[Skill]| Agent {
            skills: skills.iter().copied().collect(),
            ..agent(id, AgentRole::Dynamic, model)
        };
        w.agents = vec![
            with(
                "opus",
                "opus",
                &[Skill::Plan, Skill::Develop, Skill::Review],
            ),
            with(
                "cheap",
                "sonnet",
                &[Skill::Test, Skill::Validate, Skill::Chore],
            ),
            with("all", "dynamic", &[]),
        ];
        w.row("a", 1, &[CleanupMerged]);
        w.row("b", 2, &[Develop]);
        w.row("c", 3, &[Merge]);
        let got = w.run();
        let by_task = |t: &str| {
            got.iter()
                .find(|a| a.task.0 == t)
                .map(|a| a.agent.0.as_str())
        };
        assert_eq!(by_task("a_0"), Some("cheap"));
        assert_eq!(by_task("b_0"), Some("opus"));
        assert_eq!(by_task("c_0"), None);
        // With the specialist busy, the broader agent takes the chore.
        w.task("c", "x", Review, TaskStatus::InProgress);
        w.session("s1", "x", "cheap", SessionState::Running);
        let got = w.run();
        assert!(got.iter().any(|a| a.task.0 == "a_0" && a.agent.0 == "all"));
    }

    #[test]
    fn explicit_assignee_waits_for_that_agent() {
        let mut w = World::new();
        w.row("a", 1, &[Manual]);
        w.tasks[0].assignee = Some("tester".into());
        assert_eq!(w.run()[0].agent.0, "tester");
        w.task("a", "busy", Test, TaskStatus::InProgress);
        w.session("s1", "busy", "tester", SessionState::Running);
        assert!(w.started().is_empty());
    }

    #[test]
    fn the_row_agent_runs_its_tasks_unless_a_task_names_its_own() {
        let mut w = World::new();
        w.row("a", 1, &[Manual]);
        w.rows[0].agent = Some("tester".into());
        assert_eq!(w.run()[0].agent.0, "tester");
        w.tasks[0].assignee = Some("reviewer".into());
        assert_eq!(w.run()[0].agent.0, "reviewer");
    }

    #[test]
    fn an_assignee_that_no_longer_exists_lets_any_agent_take_it() {
        let mut w = World::new();
        w.row("a", 1, &[Manual]);
        w.tasks[0].assignee = Some("architect-of-old".into());
        assert_eq!(w.started(), ["a_0"]);
    }

    #[test]
    fn one_agent_per_row_at_a_time() {
        let mut w = World::new();
        w.limits.max_active_rows = 0;
        w.row("a", 1, &[FixCi, ResolveConflict, Review]);
        w.row("b", 2, &[Review]);
        w.agents
            .push(agent("developer2", AgentRole::Developer, "opus"));
        // Three tasks ready in a, readers too: only one starts there. b gets its own agent.
        assert_eq!(w.started(), ["a_0", "b_0"]);
    }

    #[test]
    fn human_tasks_hold_and_pause_are_never_planned() {
        let mut w = World::new();
        w.row("a", 1, &[HumanReview, Merge, Mention]);
        assert!(w.started().is_empty());
        let mut w = World::new();
        w.row("a", 1, &[Research]);
        w.rows[0].hold = true;
        assert!(w.started().is_empty());
        w.rows[0].hold = false;
        w.paused = true;
        assert!(w.started().is_empty());
    }

    #[test]
    fn dependencies_gate_tasks_and_rows() {
        let mut w = World::new();
        w.row("a", 1, &[Research, Plan]);
        w.tasks[1].depends_on = vec!["a_0".into()];
        w.status("a_0", TaskStatus::InProgress);
        assert!(w.started().is_empty());

        let mut w = World::new();
        w.row("a", 1, &[Research]);
        w.row("b", 2, &[Review]);
        w.rows[1].depends_on = vec!["a".into()];
        assert_eq!(w.started(), ["a_0"]);
        w.rows[0].state = RowState::Closed;
        assert_eq!(w.started(), ["b_0"]);
    }

    #[test]
    fn interrupted_sessions_resume_and_repairs_reuse_the_develop_session() {
        let mut w = World::new();
        w.row("a", 1, &[Research]);
        w.session("s1", "a_0", "architect", SessionState::Interrupted);
        w.tasks[0].session = Some("s1".into());
        assert_eq!(w.run()[0].session, SessionPlan::Resume("s1".into()));

        let mut w = World::new();
        w.row("a", 1, &[FixCi]);
        w.task("a", "dev", Develop, TaskStatus::Closed);
        w.session("sd", "dev", "developer", SessionState::Ended);
        assert_eq!(w.run()[0].session, SessionPlan::Resume("sd".into()));
        // A full context starts fresh instead.
        w.sessions[0].context_tokens = 90;
        assert_eq!(w.run()[0].session, SessionPlan::Fresh);
    }

    #[test]
    fn clean_session_from_config_overrides_the_default_either_way() {
        let mut w = World::new();
        w.row("a", 1, &[Plan]);
        w.task("a", "res", Research, TaskStatus::Closed);
        w.session("sr", "res", "architect", SessionState::Ended);
        w.clean_session.insert(Plan, true);
        assert_eq!(w.run()[0].session, SessionPlan::Fresh, "Plan set to clean");

        let mut w = World::new();
        w.row("a", 1, &[Review]);
        w.task("a", "dev", Develop, TaskStatus::Closed);
        w.session("sd", "dev", "developer", SessionState::Ended);
        assert_eq!(
            w.run()[0].session,
            SessionPlan::Fresh,
            "Review is clean by default"
        );
        w.clean_session.insert(Review, false);
        assert_eq!(
            w.run()[0].session,
            SessionPlan::Resume("sd".into()),
            "the row's latest"
        );
    }

    #[test]
    fn plan_reuses_research_but_review_and_test_start_fresh() {
        let mut w = World::new();
        w.row("a", 1, &[Plan]);
        w.task("a", "res", Research, TaskStatus::Closed);
        w.session("sr", "res", "architect", SessionState::Ended);
        assert_eq!(w.run()[0].session, SessionPlan::Resume("sr".into()));

        let mut w = World::new();
        w.row("a", 1, &[Review]);
        w.task("a", "dev", Develop, TaskStatus::Closed);
        w.session("sd", "dev", "developer", SessionState::Ended);
        assert_eq!(w.run()[0].session, SessionPlan::Fresh);
    }

    #[test]
    fn a_bug_plan_reuses_reproduce_and_validate_starts_fresh() {
        let mut w = World::new();
        w.row("a", 1, &[Plan]);
        w.task("a", "rep", Reproduce, TaskStatus::Closed);
        w.session("sr", "rep", "tester", SessionState::Ended);
        assert_eq!(w.run()[0].session, SessionPlan::Resume("sr".into()));

        let mut w = World::new();
        w.row("a", 1, &[Validate]);
        w.task("a", "fix", Fix, TaskStatus::Closed);
        w.session("sf", "fix", "developer", SessionState::Ended);
        assert_eq!(w.run()[0].session, SessionPlan::Fresh);
    }

    #[test]
    fn an_in_place_repo_runs_one_row_at_a_time() {
        let mut w = World::new();
        w.limits.max_parallel_agents = 10;
        w.limits.max_active_rows = 0;
        w.agents
            .push(agent("developer2", AgentRole::Developer, "opus"));
        w.row("a", 1, &[Develop]);
        w.row("b", 2, &[Develop]);
        for r in &mut w.rows {
            r.repo = Some("app".into());
        }
        assert_eq!(w.started(), ["a_0", "b_0"]);
        w.in_place.insert("app".into());
        assert_eq!(w.started(), ["a_0"]);
        w.status("a_0", TaskStatus::InProgress);
        assert!(w.started().is_empty());
    }

    #[test]
    fn each_clone_has_its_own_agent_and_a_row_stays_on_its_clone() {
        let mut w = World::new();
        w.limits.max_parallel_agents = 10;
        w.limits.max_active_rows = 0;
        let (c1, c2) = (PathBuf::from("/app/1"), PathBuf::from("/app/2"));
        for (id, c) in [("app-1", &c1), ("app-2", &c2)] {
            w.agents.push(agent(id, AgentRole::Dynamic, "dynamic"));
            w.agent_clones.insert(id.into(), c.clone());
        }
        w.row("a", 1, &[Develop, Review]);
        w.row("b", 2, &[Develop]);
        w.row("c", 3, &[Develop]);
        w.row("other", 4, &[Develop]);
        for r in w.rows.iter_mut().filter(|r| r.id.0 != "other") {
            r.repo = Some("app".into());
        }
        let pool = |free: &[&PathBuf], held: &[(&str, &PathBuf)]| PoolSlots {
            free: free.iter().map(|p| (*p).clone()).collect(),
            held: held
                .iter()
                .map(|(r, p)| (RowId::from(*r), (*p).clone()))
                .collect(),
        };
        w.pools.insert("app".into(), pool(&[&c1, &c2], &[]));
        let who = |w: &World| -> Vec<(String, String)> {
            w.run().into_iter().map(|a| (a.task.0, a.agent.0)).collect()
        };
        let pair = |t: &str, a: &str| (t.to_owned(), a.to_owned());
        // Two free clones: their agents take a and b; c waits; a repo with no pool gets a general agent.
        let first = who(&w);
        assert_eq!(first[..2], [pair("a_0", "app-1"), pair("b_0", "app-2")]);
        assert!(
            first
                .iter()
                .all(|(t, a)| t != "c_0" && (t != "other_0" || !a.starts_with("app-"))),
            "{first:?}"
        );
        // a holds clone 2 now: only app-2 runs it, even with clone 1 free.
        w.pools.insert("app".into(), pool(&[&c1], &[("a", &c2)]));
        assert!(who(&w).contains(&pair("a_0", "app-2")));
        // A busy clone agent is not given a second row.
        w.sessions.push(Session {
            id: "s1".into(),
            claude_session_id: None,
            task_id: Some("b_0".into()),
            agent_id: "app-1".into(),
            cwd: Default::default(),
            model: "opus".into(),
            effort: None,
            state: SessionState::Running,
            context_tokens: 0,
            context_limit: 0,
            cost_usd: 0.0,
            last_action: None,
            updated_at: chrono::Utc::now(),
        });
        w.status("b_0", TaskStatus::InProgress);
        assert!(
            !who(&w).iter().any(|(t, _)| t == "c_0"),
            "c waits for a free clone"
        );
    }

    #[test]
    fn a_writer_blocked_on_me_still_owns_its_worktree() {
        let mut w = World::new();
        w.limits.max_parallel_agents = 10;
        w.row("a", 1, &[AddressComment, FixTests]);
        w.status("a_0", TaskStatus::Blocked);
        assert!(w.started().is_empty());
    }

    #[test]
    fn my_own_started_tasks_do_not_fill_the_focus_cap() {
        let mut w = World::new();
        w.limits.max_active_rows = 1;
        w.row("mine", 1, &[]);
        w.task("mine", "m_0", Research, TaskStatus::InProgress);
        w.tasks[0].assignee = Some(AgentId::me());
        w.row("b", 2, &[Research]);
        assert_eq!(w.started(), ["b_0"]);
    }

    #[test]
    fn a_live_session_waiting_on_me_holds_its_slot() {
        let mut w = World::new();
        w.limits.max_parallel_agents = 1;
        w.limits.max_active_rows = 0;
        w.row("a", 1, &[Research]);
        w.row("b", 2, &[Review]);
        w.status("a_0", TaskStatus::Blocked);
        w.session("s1", "a_0", "architect", SessionState::WaitingHuman);
        assert_eq!(w.started(), ["b_0"]);
        w.live.insert("s1".into());
        assert!(w.started().is_empty());
    }

    #[test]
    fn a_finishing_process_holds_its_slot_until_it_exits() {
        let mut w = World::new();
        w.limits.max_parallel_agents = 1;
        w.row("a", 1, &[Research]);
        w.finishing = 1;
        assert!(w.started().is_empty());
        w.finishing = 0;
        assert_eq!(w.started(), ["a_0"]);
    }
}
