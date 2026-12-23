//! Session lifecycle: save the id at once, resume after a restart. Owned by stream S6.

use std::time::Duration;

use pabrica_core::{BlockReason, Session, SessionId, SessionState, Timestamp, TranscriptEvent};
use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::driver::{
    AgentControl, AgentEvent, LimitSink, PermissionMode, ProcessIo, SessionSpec, TurnUsage,
    UsageSink,
};
use crate::stream::{
    ASK_USER_TOOL, StreamMessage, StreamState, outgoing, parse_line, tool_summary,
};

/// The first message of a session resumed after a restart or a crash.
pub const RESUME_PROMPT: &str = "Continue where you stopped.";
/// The first message after the human hands a session back from the terminal.
pub const TAKEOVER_RESUME_PROMPT: &str =
    "The human took over for a while. Check the current state and continue.";
/// How long `Stop` waits for a clean exit before killing the process.
pub const STOP_GRACE: Duration = Duration::from_secs(5);
/// How long `Finish` lets the last turn run before killing the process.
pub const FINISH_GRACE: Duration = Duration::from_secs(120);

/// What a stored session becomes when pabrica starts.
pub fn state_after_restart(state: SessionState) -> SessionState {
    match state {
        SessionState::Running | SessionState::Starting => SessionState::Interrupted,
        other => other,
    }
}

/// A spec that resumes a stored session in its own folder, or None if it never started.
pub fn resume_spec(
    stored: &Session,
    prompt: &str,
    system_append: String,
    permission_mode: PermissionMode,
) -> Option<SessionSpec> {
    Some(SessionSpec {
        session: stored.id.clone(),
        resume: Some(stored.claude_session_id.clone()?),
        cwd: stored.cwd.clone(),
        model: stored.model.clone(),
        effort: stored.effort.clone(),
        prompt: prompt.to_owned(),
        system_append,
        permission_mode,
        untrusted: false,
        skill_plugin: None,
        allowed_tools: Vec::new(),
        ask_first: Vec::new(),
        env: Vec::new(),
        container: None,
    })
}

/// Folds a driver event into the stored session record.
pub fn apply_event(session: &mut Session, ev: &AgentEvent, now: Timestamp) {
    match ev {
        AgentEvent::Started { claude_session_id } => {
            session.claude_session_id = Some(claude_session_id.clone());
            session.state = SessionState::Running;
        }
        AgentEvent::AssistantText(t) => {
            session.state = SessionState::Running;
            session.last_action = Some(t.lines().next().unwrap_or("").to_owned());
        }
        AgentEvent::ToolUse { summary, .. } => {
            session.state = SessionState::Running;
            session.last_action = Some(summary.clone());
        }
        AgentEvent::PermissionRequest { .. } | AgentEvent::Question { .. } => {
            session.state = SessionState::WaitingHuman;
        }
        AgentEvent::Usage {
            context_tokens,
            context_limit,
            cost_usd,
        } => {
            session.context_tokens = *context_tokens;
            session.context_limit = *context_limit;
            session.cost_usd = *cost_usd;
        }
        AgentEvent::TurnEnded { .. } => session.state = SessionState::Idle,
        AgentEvent::Exited { .. } => {
            session.state = match session.state {
                SessionState::Running | SessionState::Starting => SessionState::Interrupted,
                _ => SessionState::Ended,
            }
        }
    }
    session.updated_at = now;
}

/// Whether the event means the task needs the human (decision D9).
///
/// `reported` is true when the agent already called `task.complete` or `task.block` this turn.
pub fn needs_human(ev: &AgentEvent, reported: bool) -> Option<BlockReason> {
    match ev {
        AgentEvent::PermissionRequest { tool, input, .. } => Some(BlockReason::PermissionRequest {
            tool: tool.clone(),
            detail: tool_summary(tool, input),
        }),
        AgentEvent::Question { text, .. } => Some(BlockReason::Question {
            text: text.clone(),
            questions: Vec::new(),
        }),
        AgentEvent::TurnEnded { .. } if reported => None,
        AgentEvent::TurnEnded {
            is_error: true,
            last_text,
        } => Some(BlockReason::AgentFailed {
            error: last_text.clone(),
        }),
        AgentEvent::TurnEnded { last_text, .. } => Some(BlockReason::Question {
            text: if last_text.trim().is_empty() {
                "The agent stopped without reporting.".into()
            } else {
                last_text.clone()
            },
            questions: Vec::new(),
        }),
        _ => None,
    }
}

/// The transcript record of an event.
pub fn transcript_event(ev: &AgentEvent) -> TranscriptEvent {
    match ev.clone() {
        AgentEvent::Started { claude_session_id } => TranscriptEvent::Started { claude_session_id },
        AgentEvent::AssistantText(text) => TranscriptEvent::AssistantText { text },
        AgentEvent::ToolUse { name, summary } => TranscriptEvent::ToolUse { name, summary },
        AgentEvent::PermissionRequest {
            request_id,
            tool,
            input,
        } => TranscriptEvent::PermissionRequest {
            request_id,
            tool,
            input,
        },
        AgentEvent::Question {
            request_id, input, ..
        } => TranscriptEvent::PermissionRequest {
            request_id,
            tool: ASK_USER_TOOL.into(),
            input,
        },
        AgentEvent::Usage {
            context_tokens,
            context_limit,
            cost_usd,
        } => TranscriptEvent::Usage {
            context_tokens,
            context_limit,
            cost_usd,
        },
        AgentEvent::TurnEnded {
            is_error,
            last_text,
        } => TranscriptEvent::TurnEnded {
            is_error,
            last_text,
        },
        AgentEvent::Exited { code } => TranscriptEvent::Exited { code },
    }
}

type Stdin = Option<Box<dyn AsyncWrite + Send + Unpin>>;

async fn write_line(stdin: &mut Stdin, line: &str) {
    let Some(w) = stdin.as_mut() else {
        tracing::warn!("claude stdin is closed; dropping a message");
        return;
    };
    let res = async {
        w.write_all(line.as_bytes()).await?;
        w.write_all(b"\n").await?;
        w.flush().await
    }
    .await;
    if let Err(e) = res {
        tracing::warn!(error = %e, "could not write to claude");
        *stdin = None;
    }
}

/// The driver's side channels for one session.
pub(crate) struct Sinks {
    pub usage: Option<(SessionId, UsageSink)>,
    pub limits: Option<LimitSink>,
}

/// Pumps one process: stdout lines become events, control messages become stdin lines.
pub(crate) async fn run_session(
    io: ProcessIo,
    prompt: String,
    events: flume::Sender<AgentEvent>,
    control: flume::Receiver<AgentControl>,
    Sinks { usage, limits }: Sinks,
    mut state: StreamState,
) {
    let ProcessIo {
        stdin,
        stdout,
        mut child,
    } = io;
    let mut stdin: Stdin = Some(stdin);
    let mut lines = BufReader::new(stdout).lines();

    let mut seq = 0u64;
    let mut control_open = true;
    let mut kill_at: Option<tokio::time::Instant> = None;
    let mut killed = false;

    write_line(&mut stdin, &outgoing::initialize("pabrica_init")).await;
    if !prompt.is_empty() {
        write_line(&mut stdin, &outgoing::user_message(&prompt)).await;
    }

    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(l)) if l.trim().is_empty() => {}
                Ok(Some(l)) => match parse_line(&l) {
                    Ok(msg) => {
                        if let (StreamMessage::Result(r), Some((session, sink))) = (&msg, &usage) {
                            let models = state.turn_usage(r);
                            if !models.is_empty() {
                                let _ = sink.send(TurnUsage { session: session.clone(), models });
                            }
                        }
                        if let (StreamMessage::RateLimit(l), Some(sink)) = (&msg, &limits)
                            && !l.is_empty()
                        {
                            let _ = sink.send(l.clone());
                        }
                        for e in state.apply(msg) {
                            let _ = events.send(e);
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, "skipping a claude line"),
                },
                Ok(None) => break,
                Err(e) => {
                    tracing::warn!(error = %e, "claude stdout failed");
                    break;
                }
            },
            ctl = control.recv_async(), if control_open => {
                let ctl = ctl.unwrap_or_else(|_| {
                    // The handle is gone, so nobody can drive this session.
                    control_open = false;
                    AgentControl::Stop
                });
                match ctl {
                    AgentControl::UserMessage(text) => {
                        write_line(&mut stdin, &outgoing::user_message(&text)).await;
                    }
                    AgentControl::PermissionReply { request_id, allow, note } => {
                        let input = state.take_pending(&request_id).unwrap_or_default();
                        let line = outgoing::permission_reply(&request_id, allow, note.as_deref(), input);
                        write_line(&mut stdin, &line).await;
                    }
                    AgentControl::Answer { request_id, text } => {
                        let input = state.take_pending(&request_id).unwrap_or_default();
                        write_line(&mut stdin, &outgoing::answer(&request_id, input, &text)).await;
                    }
                    AgentControl::Interrupt => {
                        seq += 1;
                        write_line(&mut stdin, &outgoing::interrupt(&format!("pabrica_{seq}"))).await;
                    }
                    AgentControl::Stop => {
                        // Closing stdin ends a stream-json session cleanly.
                        stdin = None;
                        kill_at.get_or_insert(tokio::time::Instant::now() + STOP_GRACE);
                    }
                    AgentControl::Finish => {
                        // The same, but the turn after `task.complete` gets time to end and report usage.
                        stdin = None;
                        kill_at.get_or_insert(tokio::time::Instant::now() + FINISH_GRACE);
                    }
                }
            },
            _ = async { tokio::time::sleep_until(kill_at.unwrap_or_else(tokio::time::Instant::now)).await }, if kill_at.is_some() => {
                kill_at = None;
                killed = true;
                if let Err(e) = child.start_kill() {
                    tracing::warn!(error = %e, "could not kill claude");
                }
            }
        }
    }
    let code = child.wait().await.unwrap_or_else(|e| {
        tracing::warn!(error = %e, "could not wait for claude");
        None
    });
    if !killed && code == Some(0) {
        state.exited_cleanly();
    }
    let _ = events.send(AgentEvent::Exited { code });
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::{AgentId, SessionId, TaskId};
    use std::path::PathBuf;

    fn stored(state: SessionState) -> Session {
        Session {
            id: SessionId::from("ses_1"),
            claude_session_id: Some("c-1".into()),
            task_id: Some(TaskId::from("task_1")),
            agent_id: AgentId::from("developer"),
            cwd: PathBuf::from("C:/work/row"),
            model: "opus".into(),
            effort: None,
            state,
            context_tokens: 0,
            context_limit: 0,
            cost_usd: 0.0,
            last_action: None,
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn restart_interrupts_live_sessions_only() {
        assert_eq!(
            state_after_restart(SessionState::Running),
            SessionState::Interrupted
        );
        assert_eq!(
            state_after_restart(SessionState::Starting),
            SessionState::Interrupted
        );
        assert_eq!(
            state_after_restart(SessionState::WaitingHuman),
            SessionState::WaitingHuman
        );
    }

    #[test]
    fn resume_uses_stored_id_and_folder() {
        let s = stored(SessionState::Interrupted);
        let spec = resume_spec(&s, RESUME_PROMPT, String::new(), PermissionMode::Default).unwrap();
        assert_eq!(spec.resume.as_deref(), Some("c-1"));
        assert_eq!(spec.cwd, s.cwd);
        assert_eq!(spec.model, "opus");
        let mut never = s.clone();
        never.claude_session_id = None;
        assert!(resume_spec(&never, "", String::new(), PermissionMode::Default).is_none());
    }

    #[test]
    fn events_update_the_record() {
        let mut s = stored(SessionState::Starting);
        s.claude_session_id = None;
        let now = chrono::Utc::now();
        apply_event(
            &mut s,
            &AgentEvent::Started {
                claude_session_id: "c-9".into(),
            },
            now,
        );
        assert_eq!(s.claude_session_id.as_deref(), Some("c-9"));
        apply_event(
            &mut s,
            &AgentEvent::Usage {
                context_tokens: 600,
                context_limit: 1000,
                cost_usd: 0.5,
            },
            now,
        );
        assert!((s.context_ratio() - 0.6).abs() < 1e-6);
        apply_event(&mut s, &AgentEvent::Exited { code: None }, now);
        assert_eq!(s.state, SessionState::Interrupted);
    }

    #[test]
    fn silent_turn_end_needs_the_human() {
        let end = |is_error, t: &str| AgentEvent::TurnEnded {
            is_error,
            last_text: t.into(),
        };
        assert_eq!(needs_human(&end(false, "done?"), true), None);
        assert_eq!(
            needs_human(&end(false, "Which branch?"), false),
            Some(BlockReason::Question {
                text: "Which branch?".into(),
                questions: Vec::new(),
            })
        );
        assert!(matches!(
            needs_human(&end(true, "boom"), false),
            Some(BlockReason::AgentFailed { .. })
        ));
        assert!(matches!(
            needs_human(
                &AgentEvent::PermissionRequest {
                    request_id: "r".into(),
                    tool: "Bash".into(),
                    input: serde_json::json!({"command":"rm x"})
                },
                true
            ),
            Some(BlockReason::PermissionRequest { detail, .. }) if detail == "Bash: rm x"
        ));
    }
}
