//! Stops a dev container agent's container once it has had nothing to do for
//! `agents.devcontainer_idle_mins`. See `docs/specs/orchestrator.md`, "Idle dev containers".

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use pabrica_agents::devcontainer::{self, Container, Tools};
use pabrica_config::Config;
use pabrica_core::*;

use crate::state::State;

/// Starts and stops dev containers; behind a trait so tests never run Docker.
#[async_trait]
pub trait Containers: Send + Sync {
    /// The folder's dev container, started with `devcontainer up` when none runs.
    async fn attach(&self, folder: &Path) -> Result<Container, String>;
    /// The folder's dev container if it runs now; never starts one.
    async fn running(&self, _folder: &Path) -> Result<Option<Container>, String> {
        Ok(None)
    }
    /// Whether the container's folder has its packages, and the first of `names` it has.
    async fn tools(&self, _c: &Container, _names: &[&str]) -> Result<Tools, String> {
        Ok(Tools::default())
    }
    /// The id of the container pabrica started for `folder` and has not stopped since.
    fn started_here(&self, folder: &Path) -> Option<String>;
    /// `docker stop`: never removes the container, its volumes or the folder.
    async fn stop(&self, folder: &Path, id: &str) -> Result<(), String>;
}

/// The real dev containers, through the `devcontainer` CLI and Docker.
pub struct DevContainers;

#[async_trait]
impl Containers for DevContainers {
    async fn attach(&self, folder: &Path) -> Result<Container, String> {
        devcontainer::attach(folder)
            .await
            .map_err(|e| e.to_string())
    }
    async fn running(&self, folder: &Path) -> Result<Option<Container>, String> {
        devcontainer::running(folder)
            .await
            .map_err(|e| e.to_string())
    }
    async fn tools(&self, c: &Container, names: &[&str]) -> Result<Tools, String> {
        devcontainer::tools(c, names)
            .await
            .map_err(|e| e.to_string())
    }
    fn started_here(&self, folder: &Path) -> Option<String> {
        devcontainer::started_here(folder)
    }
    async fn stop(&self, folder: &Path, id: &str) -> Result<(), String> {
        devcontainer::stop(folder, id)
            .await
            .map_err(|e| e.to_string())
    }
}

/// How often the engine looks for idle agents, by its clock.
pub const CHECK_EVERY: chrono::Duration = chrono::Duration::seconds(5);

/// Each dev container agent (a clone agent of a repo with `devcontainer` on) and its clone.
pub fn container_agents(c: &Config) -> Vec<(AgentId, PathBuf)> {
    c.repos
        .iter()
        .filter(|r| r.devcontainer)
        .flat_map(|r| {
            r.pool.iter().map(move |p| {
                let name = clone_agent_name(r.id.as_str(), r.agent_prefix.as_deref(), p);
                (AgentId::from(name), p.clone())
            })
        })
        .collect()
}

/// An open terminal: the session it took over, or the dev container folder its shell runs in.
pub struct Holder<'a> {
    pub session: Option<&'a SessionId>,
    pub folder: Option<&'a Path>,
}

/// True when `agent` has nothing to do: no open task assigned to it, no live turn, no process
/// finishing, no permission prompt or question waiting, and no terminal in its container.
pub fn is_idle(state: &State, agent: &AgentId, folder: &Path, terminals: &[Holder]) -> bool {
    if (state.tasks.iter()).any(|t| t.is_open() && t.assignee.as_ref() == Some(agent)) {
        return false;
    }
    let mine: Vec<&Session> = (state.sessions.iter())
        .filter(|s| &s.agent_id == agent)
        .collect();
    let busy = mine.iter().any(|s| {
        matches!(
            s.state,
            SessionState::Starting
                | SessionState::Running
                | SessionState::WaitingHuman
                | SessionState::Interactive
        ) || state.finishing.contains(&s.id)
            || state.pending_permissions.contains_key(&s.id)
            || state.pending_questions.contains_key(&s.id)
    });
    let held = terminals.iter().any(|t| {
        t.session.is_some_and(|id| mine.iter().any(|s| &s.id == id))
            || t.folder
                .is_some_and(|f| same_folder(&f.to_string_lossy(), folder))
    });
    !busy && !held
}

/// Which dev container agents have sat idle, and which were stopped for it.
#[derive(Debug, Default)]
pub struct IdleStops {
    /// When each agent was first seen idle.
    since: HashMap<AgentId, Timestamp>,
    /// Agents whose container is being stopped now.
    stopping: HashSet<AgentId>,
    /// Agents stopped for being idle, with when; dropped once the agent has work again.
    pub stopped: BTreeMap<AgentId, Timestamp>,
    last_check: Option<Timestamp>,
}

impl IdleStops {
    /// Whether it is time to look again; at most once per `CHECK_EVERY`.
    pub fn check_now(&mut self, now: Timestamp) -> bool {
        if self.last_check.is_some_and(|t| now - t < CHECK_EVERY) {
            return false;
        }
        self.last_check = Some(now);
        true
    }

    /// Agents idle for `after` or longer, to stop now. `idle`: the dev container agents with
    /// nothing to do right now. `None` never stops one.
    pub fn due(
        &mut self,
        idle: &[AgentId],
        now: Timestamp,
        after: Option<chrono::Duration>,
    ) -> Vec<AgentId> {
        self.since.retain(|a, _| idle.contains(a));
        self.stopped.retain(|a, _| idle.contains(a));
        let Some(after) = after else {
            return Vec::new();
        };
        let due: Vec<AgentId> = idle
            .iter()
            .filter(|a| {
                let since = *self.since.entry((*a).clone()).or_insert(now);
                now - since >= after
                    && !self.stopping.contains(*a)
                    && !self.stopped.contains_key(*a)
            })
            .cloned()
            .collect();
        self.stopping.extend(due.iter().cloned());
        due
    }

    /// Its container was not one pabrica started: look again a full period later.
    pub fn skip(&mut self, agent: &AgentId, now: Timestamp) {
        self.stopping.remove(agent);
        self.since.insert(agent.clone(), now);
    }

    /// The agent was handed work: its idle clock and stopped mark go at once, between checks too.
    pub fn working(&mut self, agent: &AgentId) {
        self.since.remove(agent);
        self.stopped.remove(agent);
    }

    /// Something was attaching to the container: look again at the next check.
    pub fn retry(&mut self, agent: &AgentId) {
        self.stopping.remove(agent);
    }

    /// A stop finished; a failed one is tried again a full period later.
    pub fn done(&mut self, agent: &AgentId, ok: bool, now: Timestamp) {
        self.stopping.remove(agent);
        if ok {
            self.stopped.insert(agent.clone(), now);
        } else {
            self.since.insert(agent.clone(), now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(mins: i64) -> Timestamp {
        chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap()
            + chrono::Duration::minutes(mins)
    }

    const FIVE: Option<chrono::Duration> = Some(chrono::Duration::minutes(5));

    #[test]
    fn an_agent_is_stopped_once_after_five_idle_minutes_and_forgotten_when_it_works_again() {
        let a = AgentId::from("app-1");
        let mut s = IdleStops::default();
        let one = [a.clone()];
        assert!(s.due(&one, at(0), FIVE).is_empty());
        assert!(s.due(&one, at(4), FIVE).is_empty());
        assert_eq!(s.due(&one, at(5), FIVE), one);
        // Already being stopped: not asked twice.
        assert!(s.due(&one, at(6), FIVE).is_empty());
        s.done(&a, true, at(6));
        assert_eq!(s.stopped.get(&a), Some(&at(6)));
        assert!(s.due(&one, at(30), FIVE).is_empty());
        // A new task: busy, so the mark and the clock go.
        assert!(s.due(&[], at(31), FIVE).is_empty());
        assert!(s.stopped.is_empty());
        assert!(s.due(&one, at(32), FIVE).is_empty());
        assert_eq!(s.due(&one, at(37), FIVE), one);
    }

    #[test]
    fn work_in_between_restarts_the_idle_clock() {
        let a = AgentId::from("app-1");
        let mut s = IdleStops::default();
        let one = [a.clone()];
        s.due(&one, at(0), FIVE);
        s.due(&[], at(3), FIVE);
        assert!(s.due(&one, at(6), FIVE).is_empty());
        assert_eq!(s.due(&one, at(11), FIVE), one);
    }

    #[test]
    fn zero_minutes_never_stops_and_a_failed_stop_waits_a_full_period() {
        let a = AgentId::from("app-1");
        let mut s = IdleStops::default();
        let one = [a.clone()];
        assert!(s.due(&one, at(0), None).is_empty());
        assert!(s.due(&one, at(60), None).is_empty());
        s.due(&one, at(0), FIVE);
        assert_eq!(s.due(&one, at(5), FIVE), one);
        s.done(&a, false, at(5));
        assert!(s.stopped.is_empty());
        assert!(s.due(&one, at(9), FIVE).is_empty());
        assert_eq!(s.due(&one, at(10), FIVE), one);
    }

    #[test]
    fn checks_run_at_most_every_five_seconds() {
        let mut s = IdleStops::default();
        assert!(s.check_now(at(0)));
        assert!(!s.check_now(at(0) + chrono::Duration::seconds(4)));
        assert!(s.check_now(at(0) + chrono::Duration::seconds(5)));
    }

    #[test]
    fn a_task_a_turn_a_prompt_a_take_over_or_a_shell_keeps_the_agent_busy() {
        let a = AgentId::from("app-1");
        let folder = Path::new("C:/clones/1");
        let mut s = State::new(crate::Loaded::default(), &Config::default(), at(0));
        let session = Session {
            id: SessionId::from("s1"),
            claude_session_id: None,
            task_id: None,
            agent_id: a.clone(),
            cwd: folder.into(),
            model: "opus".into(),
            effort: None,
            state: SessionState::Idle,
            context_tokens: 0,
            context_limit: 0,
            cost_usd: 0.0,
            last_action: None,
            updated_at: at(0),
        };
        s.sessions.push(session);
        assert!(is_idle(&s, &a, folder, &[]));

        s.pending_permissions.insert("s1".into(), "req".into());
        assert!(!is_idle(&s, &a, folder, &[]), "a permission prompt waits");
        s.pending_permissions.clear();

        s.sessions[0].state = SessionState::Interactive;
        assert!(!is_idle(&s, &a, folder, &[]), "taken over in a terminal");
        s.sessions[0].state = SessionState::Ended;

        let id = SessionId::from("s1");
        let take_over = Holder {
            session: Some(&id),
            folder: None,
        };
        assert!(!is_idle(&s, &a, folder, &[take_over]));
        let shell = Holder {
            session: None,
            folder: Some(Path::new(r"c:\clones\1")),
        };
        assert!(
            !is_idle(&s, &a, folder, &[shell]),
            "a shell in its container"
        );
        let elsewhere = Holder {
            session: None,
            folder: Some(Path::new("C:/clones/2")),
        };
        assert!(is_idle(&s, &a, folder, &[elsewhere]));

        s.tasks.push(Task {
            id: "t1".into(),
            row_id: "r1".into(),
            kind: TaskKind::Develop,
            title: "t1".into(),
            body_md: String::new(),
            status: TaskStatus::Answered,
            block: None,
            resolution: None,
            assignee: Some(a.clone()),
            depends_on: vec![],
            origin: TaskOrigin::Pipeline,
            session: None,
            order: 0,
            url: None,
            created_at: at(0),
            answer: None,
            verdict: None,
            seq: 0,
            from_bot: false,
            reply: None,
            waits: None,
        });
        assert!(!is_idle(&s, &a, folder, &[]), "an open task assigned to it");
        s.tasks[0].status = TaskStatus::Closed;
        assert!(is_idle(&s, &a, folder, &[]));
    }

    #[test]
    fn only_clone_agents_of_dev_container_repos_count() {
        let cfg: Config = serde_json::from_value(serde_json::json!({
            "repos": [
                { "id": "cc-workspaces", "path": "C:/Dev/ccw", "devcontainer": true,
                  "pool": ["C:/Dev/ccw/1", "C:/Dev/ccw/2"] },
                { "id": "app", "path": "C:/Dev/app", "pool": ["C:/Dev/app/1"] },
            ]
        }))
        .unwrap();
        let names: Vec<String> = container_agents(&cfg)
            .into_iter()
            .map(|(a, _)| a.to_string())
            .collect();
        assert_eq!(names, ["ccw-1", "ccw-2"]);
    }
}
