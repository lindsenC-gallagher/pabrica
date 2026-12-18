//! The processes the engine runs for agent sessions. The API server refuses token-less calls
//! from their descendants (see `docs/specs/agents-claude.md`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use crate::ids::SessionId;

/// A set of processes an agent and everything it starts belong to: a Windows job object, a Unix
/// process group. Unlike the parent chain, it holds after an in-between process exits.
pub trait ProcessGroup: Send + Sync + std::fmt::Debug {
    /// True when process `pid` is in this group.
    fn contains(&self, pid: u32) -> bool;
}

type Group = Option<Arc<dyn ProcessGroup>>;

/// Agent processes by session and pid: a resumed session runs a new process under the same id,
/// and the old one's late exit must not drop it (review 3, finding 6). Clones share one table.
#[derive(Clone, Debug, Default)]
pub struct AgentProcesses(
    Arc<Mutex<HashMap<(SessionId, u32), Group>>>,
    Arc<Mutex<HashSet<u32>>>,
);

static SHARED: LazyLock<AgentProcesses> = LazyLock::new(AgentProcesses::default);

static CONTAINER_API_PORT: std::sync::OnceLock<u16> = std::sync::OnceLock::new();

/// The loopback TCP port the API server opened for agents in dev containers; the engine passes it on.
pub fn container_api_port() -> Option<u16> {
    CONTAINER_API_PORT.get().copied()
}

/// Called once by the API server when its TCP port is bound.
pub fn set_container_api_port(port: u16) {
    let _ = CONTAINER_API_PORT.set(port);
}

impl AgentProcesses {
    /// The one table of this process: the engine fills it, the API server reads it.
    pub fn shared() -> AgentProcesses {
        SHARED.clone()
    }

    /// Records the process id of `session`'s agent. Call once the process has started.
    pub fn insert(&self, session: SessionId, pid: u32) {
        self.insert_in(session, pid, None);
    }

    /// Records `session`'s agent process and the group it runs in, if it has one.
    pub fn insert_in(&self, session: SessionId, pid: u32, group: Group) {
        self.lock().insert((session, pid), group);
    }

    /// Forgets every process of `session`.
    pub fn remove(&self, session: &SessionId) {
        self.lock().retain(|(s, _), _| s != session);
    }

    /// Forgets `session`'s process `pid` only. Call when that process exits.
    pub fn remove_process(&self, session: &SessionId, pid: u32) {
        self.lock().remove(&(session.clone(), pid));
    }

    /// Forgets process `pid`, whatever its session. For sessions whose processes come and go.
    pub fn remove_pid(&self, pid: u32) {
        self.lock().retain(|(_, p), _| *p != pid);
    }

    /// The session whose agent process is `pid`, if any.
    pub fn session_of(&self, pid: u32) -> Option<SessionId> {
        self.lock()
            .keys()
            .find_map(|(s, p)| (*p == pid).then(|| s.clone()))
    }

    /// The session whose process group holds `pid`, if any. Asks the OS, so call off async code.
    pub fn session_containing(&self, pid: u32) -> Option<SessionId> {
        let groups: Vec<_> = self
            .lock()
            .iter()
            .filter_map(|((s, _), g)| g.clone().map(|g| (s.clone(), g)))
            .collect();
        groups
            .into_iter()
            .find_map(|(s, g)| g.contains(pid).then_some(s))
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// Records a terminal pabrica opened in a session of its own (a PTY): what runs in it is
    /// mine, not an orphan an agent left behind.
    pub fn insert_terminal(&self, pid: u32) {
        self.terminals().insert(pid);
    }

    pub fn remove_terminal(&self, pid: u32) {
        self.terminals().remove(&pid);
    }

    pub fn is_terminal(&self, pid: u32) -> bool {
        self.terminals().contains(&pid)
    }

    fn terminals(&self) -> std::sync::MutexGuard<'_, HashSet<u32>> {
        self.1.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(SessionId, u32), Group>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_exit_of_an_old_process_keeps_the_new_one() {
        let a = AgentProcesses::default();
        a.insert("ses_1".into(), 10);
        // A resume starts a new process under the same session.
        a.insert("ses_1".into(), 20);
        a.remove_process(&"ses_1".into(), 10);
        assert_eq!(a.session_of(20), Some("ses_1".into()));
        assert_eq!(a.session_of(10), None);
    }

    #[test]
    fn clones_share_one_table() {
        let a = AgentProcesses::default();
        let b = a.clone();
        a.insert("ses_1".into(), 42);
        assert_eq!(b.session_of(42), Some("ses_1".into()));
        assert_eq!(b.session_of(7), None);
        b.remove(&"ses_1".into());
        assert!(a.is_empty());
        a.insert_terminal(9);
        assert!(b.is_terminal(9));
        b.remove_terminal(9);
        assert!(!a.is_terminal(9));
    }

    #[derive(Debug)]
    struct Members(Vec<u32>);

    impl ProcessGroup for Members {
        fn contains(&self, pid: u32) -> bool {
            self.0.contains(&pid)
        }
    }

    #[test]
    fn a_process_in_an_agents_group_belongs_to_that_session() {
        let a = AgentProcesses::default();
        a.insert("ses_plain".into(), 5);
        a.insert_in(
            "ses_job".into(),
            10,
            Some(Arc::new(Members(vec![10, 11, 12]))),
        );
        assert_eq!(a.session_containing(12), Some("ses_job".into()));
        assert_eq!(a.session_containing(5), None);
        a.remove_pid(10);
        assert_eq!(a.session_containing(12), None);
        assert_eq!(a.session_of(5), Some("ses_plain".into()));
    }
}
