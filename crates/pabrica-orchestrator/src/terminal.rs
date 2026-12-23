//! "Take over in terminal" (D8): the headless driver steps aside while a PTY runs `claude --resume`.

use std::path::PathBuf;

use pabrica_agents::{AgentControl, PtyHandle, PtySpec};
use pabrica_core::*;

use crate::state::{Effect, State};

/// Starts PTYs; behind a trait so tests never spawn a process.
pub trait Ptys: Send + Sync {
    fn spawn(&self, spec: PtySpec) -> Result<PtyHandle, String>;
}

/// Real PTYs: ConPTY on Windows, a Unix PTY elsewhere.
pub struct OsPtys;

impl Ptys for OsPtys {
    fn spawn(&self, spec: PtySpec) -> Result<PtyHandle, String> {
        pabrica_agents::spawn_pty(spec).map_err(|e| e.to_string())
    }
}

/// What a session terminal needs to start.
pub struct TakeOver {
    pub claude_id: String,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub untrusted: bool,
}

impl State {
    /// Stops the headless process and hands the session to the human. `held`: a live terminal has it.
    /// An Interactive session no terminal holds lost its terminal to a restart, so it opens again.
    pub fn take_over(
        &mut self,
        id: &SessionId,
        held: bool,
        now: Timestamp,
    ) -> Result<TakeOver, EngineError> {
        let s = self
            .session(id)
            .cloned()
            .ok_or_else(|| EngineError::not_found(id.to_string()))?;
        let claude_id = s.claude_session_id.clone().ok_or_else(|| {
            EngineError::new(ErrorCode::Conflict, "this session has not started yet")
        })?;
        if held && s.state == SessionState::Interactive {
            return Err(EngineError::new(
                ErrorCode::Conflict,
                "this session is already open in a terminal",
            ));
        }
        // Two processes cannot drive one session; leaving `live` keeps the exit from counting as a crash.
        if self.live.remove(id) {
            self.out
                .effects
                .push(Effect::Control(id.clone(), AgentControl::Stop));
        }
        self.pending_questions.remove(id);
        if let Some(m) = self.session_mut(id) {
            m.state = SessionState::Interactive;
            m.updated_at = now;
        }
        self.save_session(id);
        let mut env = vec![
            ("PABRICA_SESSION_ID".into(), id.to_string()),
            ("PABRICA_SESSION_TOKEN".into(), self.session_token(id)),
        ];
        let mut untrusted = false;
        if let Some(t) = &s.task_id {
            env.push(("PABRICA_TASK_ID".into(), t.to_string()));
            if let Ok(t) = self.task(t) {
                env.push(("PABRICA_ROW_ID".into(), t.row_id.to_string()));
                untrusted = self.row(&t.row_id).is_ok_and(|r| self.untrusted(r));
            }
        }
        Ok(TakeOver {
            claude_id,
            cwd: s.cwd,
            env,
            untrusted,
        })
    }

    /// The terminal closed: an unfinished task goes back to the agents, which resume the session.
    pub fn hand_back(&mut self, id: &SessionId, now: Timestamp) {
        let Some(s) = self.session_mut(id) else {
            return;
        };
        if s.state != SessionState::Interactive {
            return;
        }
        s.state = SessionState::Interrupted;
        s.updated_at = now;
        let task = s.task_id.clone();
        self.save_session(id);
        if let Some(t) = task
            && self
                .task(&t)
                .is_ok_and(|t| t.status == TaskStatus::InProgress && t.session.as_ref() == Some(id))
        {
            let _ = self.move_task(&t, TaskStatus::Waiting, TransitionCause::Requeue, now);
        }
    }

    pub fn is_interactive(&self, id: &SessionId) -> bool {
        self.session(id)
            .is_some_and(|s| s.state == SessionState::Interactive)
    }
}
