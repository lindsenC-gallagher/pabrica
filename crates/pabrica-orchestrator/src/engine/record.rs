use super::*;

/// The log line for a message spawned work sent back to the loop. Every variant is listed, so a
/// new one cannot go unlogged; `None` marks those logged elsewhere.
pub(super) fn internal_record(m: &Internal, at: Timestamp) -> Option<ActionRecord> {
    use serde_json::{Value, json};
    let line = |kind, name: &str, target: String, payload: Value| {
        Some(crate::actions::system(
            kind,
            name,
            Some(target),
            payload,
            at,
        ))
    };
    let failed = |kind, name: &str, target: String, error: Option<&String>| {
        let mut a = crate::actions::system(kind, name, Some(target), Value::Null, at);
        a.error = error.cloned();
        Some(a)
    };
    let pr = |p: &PrRef| EntityRef::Pr(p.clone()).key();
    let wi = |w: &WorkItemRef| EntityRef::WorkItem(w.clone()).key();
    use ActionKind::{Integration as Host, Poll, StateChange as State};
    match m {
        Internal::Launched {
            session,
            workspace,
            effort,
            ..
        } => line(
            State,
            "agent.launched",
            session.to_string(),
            json!({ "branch": workspace.branch, "effort": effort }),
        ),
        Internal::LaunchFailed { session, error } => failed(
            State,
            "agent.launch_failed",
            session.to_string(),
            Some(error),
        ),
        // The transcript mirror and tool calls log these.
        Internal::Agent { .. } => None,
        Internal::Gone { session, pid, .. } => line(
            State,
            "agent.exited",
            session.to_string(),
            json!({ "pid": pid }),
        ),
        // Each event is logged as it is applied, after any hold for my identity.
        Internal::Integration(_) => None,
        Internal::Polled(h) => {
            let mut a = crate::actions::system(
                Poll,
                "poll.done",
                Some(h.id.to_string()),
                json!({ "state": h.state, "rate": h.rate }),
                at,
            );
            a.error = h.message.clone();
            Some(a)
        }
        Internal::PollStarted(id, t) => line(
            Poll,
            "poll.start",
            id.to_string(),
            json!({
                "hot_prs": t.hot_prs.len(), "cold_prs": t.cold_prs.len(),
                "work_items": t.work_items.len(), "issues": t.issues.len(),
            }),
        ),
        // Each one that changes something is logged as it is saved.
        Internal::PolledPrs(_) => None,
        Internal::Identity(i) => line(Poll, "identity.known", i.provider.to_string(), Value::Null),
        Internal::PrDetail(d) => line(Poll, "pr.detail", pr(&d.snapshot.pr), Value::Null),
        Internal::WorkItemDetail(d) => {
            line(Poll, "work_item.detail", wi(&d.snapshot.wi), Value::Null)
        }
        Internal::CacheServed { target, fetched_at } => line(
            Poll,
            "cache.hit",
            target.key(),
            json!({ "fetched_at": fetched_at }),
        ),
        Internal::Revalidated(t) => line(Poll, "cache.revalidated", t.key(), Value::Null),
        Internal::TerminalGone(id) => line(State, "terminal.gone", id.0.to_string(), Value::Null),
        // `Change::Usage` logs it when saved.
        Internal::Usage(_) => None,
        // Already a log line.
        Internal::Action(_) => None,
        Internal::Limits(l) => line(
            Poll,
            "claude.limits",
            String::new(),
            serde_json::to_value(l).unwrap_or(Value::Null),
        ),
        Internal::ShellReady { row, workspace, .. } => failed(
            State,
            "shell.ready",
            row.to_string(),
            workspace.as_ref().err(),
        ),
        Internal::TakeOverReady {
            session, container, ..
        } => failed(
            State,
            "take_over.ready",
            session.to_string(),
            container.as_ref().err(),
        ),
        Internal::Pushed { row, result } => failed(
            Host,
            "branch.pushed",
            row.to_string(),
            result.as_ref().err(),
        ),
        Internal::WorkspaceLeft(row) => line(State, "workspace.left", row.to_string(), Value::Null),
        Internal::WorkspaceBack(row) => line(State, "workspace.back", row.to_string(), Value::Null),
        Internal::WorkspaceStuck { row, why } => {
            failed(State, "workspace.stuck", row.id.to_string(), Some(why))
        }
        Internal::WorkspaceKept { row, .. } => {
            line(State, "workspace.kept", row.id.to_string(), Value::Null)
        }
        Internal::MarkReadyFailed { pr: p, error, .. } => {
            failed(Host, "pr.mark_ready_failed", pr(p), Some(error))
        }
        Internal::MarkedReady(p) => line(Host, "pr.marked_ready", pr(p), Value::Null),
        Internal::MergeChecked(m) => failed(
            Host,
            "pr.merge_checked",
            pr(&m.0.pr),
            m.1.as_ref().err().map(|e| &e.message),
        ),
        // The call itself is logged, with how it went.
        Internal::PlanRead(_) => None,
        Internal::MergeQueued(p) => line(Host, "pr.merge_queued", pr(p), Value::Null),
        Internal::PrRaised { task, result } => {
            failed(Host, "pr.raised", task.to_string(), result.as_ref().err())
        }
        Internal::ReplyPosted { task, reply } => {
            let why = match reply {
                ReplyPost::Failed { why, .. } => Some(why),
                _ => None,
            };
            failed(Host, "reply.posted", task.to_string(), why)
        }
        Internal::WorkItemWritten {
            task,
            wi: w,
            result,
        } => {
            let mut a = failed(
                Host,
                "work_item.written",
                task.to_string(),
                result.as_ref().err(),
            )?;
            a.payload = json!({ "work_item": wi(w) });
            Some(a)
        }
        Internal::ChatLaunched { chat, .. } => {
            line(State, "chat.launched", chat.to_string(), Value::Null)
        }
        Internal::ChatLaunchFailed { chat, error, .. } => {
            failed(State, "chat.launch_failed", chat.to_string(), Some(error))
        }
        // Chat deltas are counted on the bus, and tool calls logged in `internal`.
        Internal::ChatEvent { .. } => None,
        Internal::Incidents(r) => {
            let mut a = crate::actions::system(
                Poll,
                "pagerduty.polled",
                Some("pagerduty".into()),
                json!({ "incidents": r.as_ref().map(Vec::len).ok() }),
                at,
            );
            a.error = r.as_ref().err().cloned();
            Some(a)
        }
        Internal::Canary(w, runs) => line(
            Poll,
            "devops.canary",
            w.name.clone(),
            json!({ "runs": runs.len() }),
        ),
        Internal::Shifts(r) => {
            let mut a = crate::actions::system(
                Poll,
                "pagerduty.oncalls",
                Some("pagerduty".into()),
                json!({ "shifts": r.as_ref().map(Vec::len).ok() }),
                at,
            );
            a.error = r.as_ref().err().cloned();
            Some(a)
        }
        Internal::PagerDutyAfter(_) => {
            line(Poll, "pagerduty.poll_now", "pagerduty".into(), Value::Null)
        }
        Internal::DevopsChecked(list) => line(
            Host,
            "devops.checked",
            "devops".into(),
            json!(
                list.iter()
                    .map(|h| json!({ "id": h.id, "state": h.state, "error": h.message }))
                    .collect::<Vec<_>>()
            ),
        ),
        Internal::ChatGone { chat, .. } => {
            line(State, "chat.exited", chat.to_string(), Value::Null)
        }
        // Nothing was changed.
        Internal::ToastPicked(commands) => line(
            State,
            "os.toast_clicked",
            commands
                .iter()
                .map(Command::method)
                .collect::<Vec<_>>()
                .join(" "),
            Value::Null,
        ),
        Internal::IdleKept(_) => None,
        Internal::IdleStopped {
            agent,
            folder,
            container,
            result,
        } => {
            let name = "container.idle_stop";
            let mut a = failed(State, name, agent.to_string(), result.as_ref().err())?;
            a.payload = json!({ "folder": folder, "container": container });
            Some(a)
        }
        Internal::CardPosted {
            chat,
            proposal,
            result,
            ..
        } => {
            let mut a = failed(
                Host,
                "chat.card_posted",
                chat.to_string(),
                result.as_ref().err(),
            )?;
            a.payload = json!({ "proposal": proposal });
            Some(a)
        }
    }
}
