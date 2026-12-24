use super::*;
use crate::idle_stop::{container_agents, is_idle};

impl Core {
    /// Stops the container of each dev container agent idle for `agents.devcontainer_idle_mins`,
    /// whoever started it, unless a Claude from elsewhere runs in it. The agent's own Claude, if
    /// one is still up between turns, ends first.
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
        let taken_over: Vec<&SessionId> = (self.terminals.values())
            .filter_map(|t| t.session.as_ref())
            .collect();
        let idle: Vec<AgentId> = (agents.iter())
            .filter(|(a, _)| is_idle(&self.state, a, &taken_over))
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
            // A launch or shell attaching now holds a read lock: try again at the next check.
            let Ok(gate) = self.container_gate.clone().try_write_owned() else {
                self.state.idle.retry(&agent);
                continue;
            };
            let live: Vec<SessionId> = (self.state.sessions.iter())
                .filter(|s| s.agent_id == agent && self.controls.contains_key(&s.id))
                .map(|s| s.id.clone())
                .collect();
            let ended = !live.is_empty();
            for s in live {
                self.effect(crate::state::Effect::Control(s, AgentControl::Stop));
            }
            let (containers, tx) = (self.deps.containers.clone(), self.tx.clone());
            tokio::spawn(async move {
                // Docker being off is the usual reason for an error here, and nothing runs then.
                let Ok(Some(id)) = containers.find(&folder).await else {
                    let _ = tx.send(Internal::IdleKept(agent));
                    return;
                };
                let mut inside = containers.claude_inside(&id).await;
                // The one told to end above gets a moment.
                for _ in 0..10 {
                    if !ended || inside != Ok(true) {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    inside = containers.claude_inside(&id).await;
                }
                let result = match inside {
                    Ok(true) => {
                        let _ = tx.send(Internal::IdleKept(agent));
                        return;
                    }
                    Ok(false) => containers.stop(&id).await,
                    Err(e) => Err(e),
                };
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
