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
        if held {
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
        self.gone_at.remove(id);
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
        self.gone_at.remove(id);
        let Some(s) = self.session_mut(id) else {
            return;
        };
        if s.state != SessionState::Interactive {
            return;
        }
        s.updated_at = now;
        let task = s.task_id.clone();
        let ends = self.end_later.remove(id);
        let open = !ends && (task.as_ref()).is_none_or(|t| self.task(t).is_ok_and(Task::is_open));
        if let Some(s) = self.session_mut(id) {
            s.state = match open {
                true => SessionState::Interrupted,
                false => SessionState::Ended,
            };
        }
        self.save_session(id);
        if let Some(t) = task
            && self
                .task(&t)
                .is_ok_and(|t| t.status == TaskStatus::InProgress && t.session.as_ref() == Some(id))
        {
            let _ = self.move_task(&t, TaskStatus::Waiting, TransitionCause::Requeue, now);
        }
    }

    /// Hands back the sessions whose terminal ended by itself a while ago.
    pub fn hand_back_gone(&mut self, now: Timestamp) {
        let due = self.gone_at.iter().filter(|(_, at)| **at <= now);
        for id in due.map(|(id, _)| id.clone()).collect::<Vec<_>>() {
            self.hand_back(&id, now);
        }
    }

    /// Says at start which of my sessions went back, as a task keeps only its newest one.
    pub(crate) fn tell_handed_back(&mut self, id: &SessionId, now: Timestamp) {
        let Some(s) = self.session(id).cloned() else {
            return;
        };
        let Some(task) = s.task_id.and_then(|t| self.task(&t).ok().cloned()) else {
            return;
        };
        let agent = self.agents.iter().find(|a| a.id == s.agent_id);
        let agent = agent.map_or(s.agent_id.0.as_str(), |a| a.name.as_str());
        let at = s.updated_at.with_timezone(&chrono::Local);
        let (at, title, body) = (at.format("%H:%M"), &task.title, task.is_open());
        let (title, body) = match body {
            true => (
                format!("Handed back an older session: {title}"),
                format!(
                    "You had two sessions of this task. The older one, with {agent}, was handed back at {at}. The newer one is still yours."
                ),
            ),
            false => (
                format!("Handed back a session of a closed task: {title}"),
                format!(
                    "The task is closed, so your session with {agent} was handed back at {at}. Take over opens it again."
                ),
            ),
        };
        let target = EntityRef::Task(task.id.clone());
        self.notify(
            NotificationKind::Custom,
            title,
            body,
            Some(target.clone()),
            vec![crate::state::open_action(target)],
            format!("handed-back:{id}"),
            now,
        );
    }

    /// The task of a session I have ended without me: its terminal is left as it is.
    pub(crate) fn tell_kept_open(&mut self, id: &SessionId, now: Timestamp) {
        let task = self.session(id).and_then(|s| s.task_id.clone());
        let task = task.and_then(|t| self.task(&t).ok().cloned());
        // An open task shows on its card that I have its session.
        let Some(task) = task.filter(|t| !t.is_open()) else {
            return;
        };
        let target = EntityRef::Task(task.id.clone());
        let place = match self.shared_repo(&task.row_id) {
            Some(repo) => format!("in the repo {repo}, whose rows share one folder,"),
            None => "on this row".to_owned(),
        };
        self.notify(
            NotificationKind::Custom,
            format!("Your Claude session is still open: {}", task.title),
            format!("The task is done, and your session was left as it is. No agent starts {place} until you hand it back."),
            Some(target.clone()),
            vec![crate::state::open_action(target)],
            format!("kept-open:{id}"),
            now,
        );
    }

    pub(crate) fn row_of_session(&self, id: &SessionId) -> Option<RowId> {
        let task = self.session(id)?.task_id.as_ref()?;
        Some(self.task(task).ok()?.row_id.clone())
    }

    /// Rows whose folder I work in with Claude, whatever the session or task says.
    pub fn rows_with_my_claude(&self) -> std::collections::HashSet<RowId> {
        let held = (self.sessions.iter()).filter(|s| s.state == SessionState::Interactive);
        let open = self.terms.values().filter(|t| t.session.is_some());
        held.filter_map(|s| self.row_of_session(&s.id))
            .chain(open.map(|t| t.row.clone()))
            .collect()
    }

    /// Rows whose folder must not go away: my Claude or a shell of mine is in it.
    pub fn rows_i_am_in(&self) -> std::collections::HashSet<RowId> {
        let mut rows = self.rows_with_my_claude();
        rows.extend(self.terms.values().map(|t| t.row.clone()));
        rows.extend(self.opening.iter().cloned());
        rows
    }

    /// Rows no agent may start on: I am there with Claude, or the folder is being given up.
    pub fn rows_closed_to_agents(&self) -> std::collections::HashSet<RowId> {
        let mut rows = self.rows_with_my_claude();
        rows.extend(self.removing.iter().cloned());
        rows
    }

    /// My Claude works in the folder of `row`: on that row, or on another one of a repo with
    /// one shared checkout.
    pub(crate) fn i_keep_agents_off(&self, row: &RowId) -> bool {
        let shared = self.shared_repo(row);
        (self.rows_with_my_claude().iter())
            .any(|r| r == row || (shared.is_some() && self.shared_repo(r) == shared))
    }

    /// The row's repo, when all its rows work in one checkout.
    fn shared_repo(&self, row: &RowId) -> Option<&RepoId> {
        let repo = self.row(row).ok()?.repo.as_ref()?;
        self.in_place.contains(repo).then_some(repo)
    }

    /// Before a terminal opens on `row`. Its folder is then kept until [`Self::terminal_opened`].
    pub(crate) fn terminal_opens(&mut self, row: &RowId) -> Result<(), EngineError> {
        if self.removing.contains(row) {
            let why = "The folder of this row is being removed. Try again in a moment.";
            return Err(EngineError::new(ErrorCode::Conflict, why));
        }
        self.opening.push(row.clone());
        Ok(())
    }

    /// The terminal is open, or it failed.
    pub(crate) fn terminal_opened(&mut self, row: &RowId) {
        if let Some(i) = self.opening.iter().position(|r| r == row) {
            self.opening.swap_remove(i);
        }
    }

    /// Every removal of a row's folder goes through here: it waits until I am out of it, and
    /// until it has ended no terminal opens there.
    pub(crate) fn free_workspace(&mut self, row: &Row) {
        if self.rows_i_am_in().contains(&row.id) {
            self.remove_later.push(row.id.clone());
            self.save_remove_later();
        } else if self.removing.insert(row.id.clone()) {
            (self.out.effects).push(Effect::RemoveWorkspace(row.clone()));
        }
    }

    fn save_remove_later(&mut self) {
        let v = serde_json::to_value(&self.remove_later).unwrap_or_default();
        self.kv(crate::state::kv::REMOVE_LATER, v);
    }

    /// Removes the folders that waited for me. A row that opened again keeps its folder.
    pub fn free_left_workspaces(&mut self) {
        let mine = self.rows_i_am_in();
        let closed = |s: &Self, id: &RowId| s.row(id).is_ok_and(|r| !r.is_open());
        let (wait, done): (Vec<_>, Vec<_>) = std::mem::take(&mut self.remove_later)
            .into_iter()
            .partition(|id| mine.contains(id) && closed(self, id));
        self.remove_later = wait;
        if done.is_empty() {
            return;
        }
        self.save_remove_later();
        for id in done {
            if let Some(r) = self.row(&id).ok().filter(|r| !r.is_open()).cloned() {
                self.free_workspace(&r);
            }
        }
    }

    /// I have a session of this task, so nothing may start its agent.
    pub(crate) fn not_while_mine(&self, id: &TaskId) -> Result<(), EngineError> {
        let mut held = (self.sessions.iter())
            .filter(|s| s.state == SessionState::Interactive)
            .map(|s| &s.id)
            .chain(self.terms.values().filter_map(|t| t.session.as_ref()));
        if held.any(|s| {
            self.session(s)
                .is_some_and(|s| s.task_id.as_ref() == Some(id))
        }) {
            let why = "You have this session. Hand it back first.";
            return Err(EngineError::new(ErrorCode::Conflict, why));
        }
        Ok(())
    }

    pub fn is_interactive(&self, id: &SessionId) -> bool {
        self.session(id)
            .is_some_and(|s| s.state == SessionState::Interactive)
    }
}
