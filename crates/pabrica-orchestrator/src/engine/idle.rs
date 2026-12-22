use super::*;
use crate::idle_stop::{Holder, container_agents, is_idle};

impl Core {
    /// Stops the container of each dev container agent idle for `agents.devcontainer_idle_mins`,
    /// if pabrica started it. Its Claude process, if one is still up between turns, ends first.
    pub(super) fn stop_idle_containers(&mut self, now: Timestamp) {
        if !self.state.idle.check_now(now) {
            return;
        }
        let cfg = self.deps.config.current();
        let after = match cfg.agents.devcontainer_idle_mins {
            0 => None,
            m => Some(chrono::Duration::minutes(i64::from(m))),
        };
        let agents = container_agents(&cfg);
        let holders: Vec<Holder> = (self.terminals.values())
            .map(|t| Holder {
                session: t.session.as_ref(),
                folder: t.folder.as_deref(),
            })
            .collect();
        let idle: Vec<AgentId> = (agents.iter())
            .filter(|(a, f)| is_idle(&self.state, a, f, &holders))
            .map(|(a, _)| a.clone())
            .collect();
        for agent in self.state.idle.due(&idle, now, after) {
            let Some(folder) = agents
                .iter()
                .find(|(a, _)| a == &agent)
                .map(|(_, f)| f.clone())
            else {
                continue;
            };
            let Some(id) = self.deps.containers.started_here(&folder) else {
                self.state.idle.skip(&agent, now);
                continue;
            };
            // A launch or shell attaching now holds a read lock: try again at the next check.
            let Ok(gate) = self.container_gate.clone().try_write_owned() else {
                self.state.idle.retry(&agent);
                continue;
            };
            let live: Vec<SessionId> = (self.state.sessions.iter())
                .filter(|s| s.agent_id == agent && self.controls.contains_key(&s.id))
                .map(|s| s.id.clone())
                .collect();
            for s in live {
                self.effect(crate::state::Effect::Control(s, AgentControl::Stop));
            }
            let (containers, tx) = (self.deps.containers.clone(), self.tx.clone());
            tokio::spawn(async move {
                let result = containers.stop(&folder, &id).await;
                drop(gate);
                let _ = tx.send(Internal::IdleStopped {
                    agent,
                    folder,
                    container: id,
                    result,
                });
            });
        }
    }
}
