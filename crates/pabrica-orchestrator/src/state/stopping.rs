//! "Stop the agent" after a hold or a pause: it gets time to leave its work in order, then its
//! task waits in the queue and later goes on in the same conversation.

use super::*;

/// How long an agent has to end its turn once it is asked to stop.
pub(crate) const STOP_WITHIN: chrono::TimeDelta = chrono::TimeDelta::seconds(120);

pub(crate) const STOP_PROMPT: &str = "I put this work on hold. Stop here in a way that lets you go on later: finish the file you are writing, start nothing new, and undo nothing. Then end your turn within two minutes with a short note of what is done and what comes next. Report the task as done only if it is done, and ask me nothing now. You go on in this same conversation later.";
/// The answer to a question or a permission request of an agent that is stopping.
pub(crate) const NOT_NOW: &str = "This work is being put on hold, so nobody answers now. Put this in your note, end your turn, and ask again when you go on.";

impl State {
    /// `session.stop`: only agents at work on a row on hold, or while the queue is paused.
    pub(super) fn stop_agents(&mut self, ids: &[SessionId], now: Timestamp) {
        for id in ids {
            let row = self.row_of_session(id);
            let held = self.paused || row.is_some_and(|r| self.row(&r).is_ok_and(|r| r.hold));
            if !held || !self.works(id) || self.stopping.contains_key(id) {
                continue;
            }
            self.stopping.insert(id.clone(), now + STOP_WITHIN);
            // One that still starts is told once it runs.
            if self.live.contains(id) {
                self.tell_to_stop(id, now);
            }
        }
        self.save_stopping();
    }

    /// Its process is up: an agent I stopped before that hears it now.
    pub(crate) fn tell_to_stop(&mut self, id: &SessionId, now: Timestamp) {
        let Some(until) = self.stopping.get_mut(id) else {
            return;
        };
        *until = now + STOP_WITHIN;
        let text = STOP_PROMPT.to_owned();
        self.transcript(id, TranscriptEvent::UserMessage { text: text.clone() }, now);
        let tell = AgentControl::UserMessage(text);
        self.out.effects.push(Effect::Control(id.clone(), tell));
    }

    /// The session runs the turn of an open task.
    fn works(&self, id: &SessionId) -> bool {
        let task = (self.session(id).filter(|s| crate::scheduler::is_running(s)))
            .and_then(|s| self.task(s.task_id.as_ref()?).ok());
        task.is_some_and(|t| t.status == TaskStatus::InProgress && t.session.as_ref() == Some(id))
    }

    pub(crate) fn is_stopping(&self, id: &SessionId) -> bool {
        self.stopping.contains_key(id) && self.works(id)
    }

    /// The turn ended, its time is up, or the process is gone: the task goes back to the queue.
    pub(crate) fn stopped(&mut self, id: &SessionId, now: Timestamp) {
        self.stopping.remove(id);
        self.save_stopping();
        self.pending_permissions.remove(id);
        self.pending_questions.remove(id);
        self.sent_notes.remove(id);
        if self.live.remove(id) {
            self.finishing.insert(id.clone());
            let stop = Effect::Control(id.clone(), AgentControl::Stop);
            self.out.effects.push(stop);
        }
        self.set_session_state(id, SessionState::Interrupted, now);
        let Some(task) = self.session(id).and_then(|s| s.task_id.clone()) else {
            return;
        };
        self.because = Some("you stopped the agent, and it goes on after the hold".into());
        let me = Some("me".to_owned());
        let _ = self.move_task_as(
            &task,
            TaskStatus::Waiting,
            TransitionCause::Requeue,
            me,
            now,
        );
    }

    /// Ends the agents whose time to stop is up, and forgets those that ended in another way.
    pub fn stop_late(&mut self, now: Timestamp) {
        for (id, until) in self.stopping.clone() {
            if !self.works(&id) {
                self.stopping.remove(&id);
                self.save_stopping();
            } else if until <= now && self.live.contains(&id) {
                self.stopped(&id, now);
            }
        }
    }

    /// Tasks whose last process still ends: a second one may not open the same conversation.
    pub(super) fn still_ending(&self) -> impl Iterator<Item = TaskId> {
        (self.finishing.iter())
            .filter_map(|id| self.session(id))
            .filter(|s| s.state == SessionState::Interrupted)
            .filter_map(|s| s.task_id.clone())
    }

    pub(super) fn save_stopping(&mut self) {
        let ids: Vec<&SessionId> = self.stopping.keys().collect();
        let v = serde_json::to_value(ids).unwrap_or_default();
        self.kv(kv::STOPPING, v);
    }
}
