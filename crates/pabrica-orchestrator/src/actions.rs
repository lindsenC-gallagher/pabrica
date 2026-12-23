//! What goes in the action log for each command, tool call and host event.

use pabrica_core::*;
use serde_json::{Value, json};

use crate::persist::Change;

/// Methods with no line of their own, each with why. Every other method is logged.
pub(crate) const SKIPPED: [(&str, &str); 1] = [(
    "actions.record_many",
    "each item in the batch is logged as its own line",
)];

/// Methods summed per second instead of one line a call: keystrokes may hold passwords, so only
/// their count and size are kept, and resizes come in bursts while a window is dragged.
/// `lsp.change` carries the open file's whole text on every keystroke.
pub(crate) const COUNTED: [&str; 3] = ["terminal.input", "terminal.resize", "lsp.change"];

/// The log line for `command`, before its outcome is known; `None` only for `SKIPPED`.
/// Every read is kept too, the window's board refreshes included.
pub(crate) fn draft(command: &Command, actor: Actor, at: Timestamp) -> Option<ActionRecord> {
    let method = command.method();
    if SKIPPED.iter().any(|(m, _)| *m == method) {
        return None;
    }
    if let Command::ActionsRecord {
        kind,
        name,
        target,
        payload,
    } = command
    {
        return Some(ActionRecord {
            id: 0,
            at,
            actor,
            kind: *kind,
            name: name.clone(),
            target: target.clone(),
            error: None,
            payload: scrub_payload(payload),
        });
    }
    let kind = ActionKind::of_method(method);
    let params = serde_json::to_value(command)
        .ok()
        .and_then(|v| v.get("params").cloned())
        .unwrap_or(Value::Null);
    let (target, payload) = match command {
        Command::ConfigPatch { .. } => (None, json!({ "keys": changed_keys(&params["patch"]) })),
        Command::SecretSet { .. } | Command::SecretDelete { .. } => {
            (str_at(&params, "key"), Value::Null)
        }
        Command::HistoryRecord { target } => (Some(target.key()), Value::Null),
        Command::AppScreenSet { context } => (
            Some(
                context
                    .focus
                    .as_ref()
                    .map(EntityRef::key)
                    .unwrap_or_else(|| tag(&context.page)),
            ),
            json!({ "page": context.page, "focus": context.focus }),
        ),
        Command::AppAction { name } => (Some(name.clone()), Value::Null),
        Command::AppSetActions { names } => (None, json!({ "count": names.len() })),
        // Never the bytes: they are what I typed.
        Command::TerminalInput { id, .. } | Command::TerminalResize { id, .. } => {
            (Some(id.0.to_string()), Value::Null)
        }
        // Never the text: it may hold a secret typed in plain.
        Command::RestSend(q) => (
            Some(q.file.clone()),
            json!({
                "request": q.request,
                "name": q.name.as_deref().map(pabrica_http::hide_plain),
                "env": q.env,
            }),
        ),
        // Never a file's text: the path and the request are enough.
        Command::LspOpen { row, path, .. }
        | Command::LspChange { row, path, .. }
        | Command::LspClose { row, path } => (Some(row.to_string()), json!({ "path": path })),
        Command::LspRequest {
            row, path, method, ..
        } => (
            Some(row.to_string()),
            json!({ "path": path, "method": method }),
        ),
        _ => (target_of(&params), scrub_payload(&params)),
    };
    Some(ActionRecord {
        id: 0,
        at,
        actor,
        kind,
        name: method.to_owned(),
        target,
        error: None,
        payload,
    })
}

/// One line of an `actions.record_many` batch, as logged.
pub(crate) fn item(i: &ActionLogItem, actor: Actor, now: Timestamp) -> ActionRecord {
    ActionRecord {
        id: 0,
        // The window's clock, but never in the future.
        at: i.at.filter(|t| *t <= now).unwrap_or(now),
        actor,
        kind: i.kind,
        name: i.name.clone(),
        target: i.target.clone(),
        error: i.error.clone(),
        payload: scrub_payload(&i.payload),
    }
}

/// `draft` with the command's outcome.
pub(crate) fn finish(mut a: ActionRecord, result: &Result<Reply, EngineError>) -> ActionRecord {
    a.error = result.as_ref().err().map(|e| e.message.clone());
    a
}

/// A tool call an agent or a chat made, from its stream.
pub(crate) fn tool_call(
    actor: Actor,
    target: Option<String>,
    name: &str,
    summary: &str,
    at: Timestamp,
) -> ActionRecord {
    ActionRecord {
        id: 0,
        at,
        actor,
        kind: ActionKind::AgentToolCall,
        name: name.to_owned(),
        target,
        error: None,
        payload: scrub_payload(&json!({ "summary": summary })),
    }
}

/// A change a host reported, such as a PR approved.
pub(crate) fn integration(e: &IntegrationEvent, provider: ProviderId) -> ActionRecord {
    let kind = serde_json::to_value(&e.kind).unwrap_or(Value::Null);
    ActionRecord {
        id: 0,
        at: e.at,
        actor: Actor::Integration { provider },
        kind: ActionKind::Integration,
        name: str_at(&kind, "type").unwrap_or_else(|| "event".into()),
        target: Some(e.target.key()),
        error: None,
        payload: scrub_payload(&kind),
    }
}

fn str_at(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn tag<T: serde::Serialize>(v: &T) -> String {
    match serde_json::to_value(v) {
        Ok(Value::String(s)) => s,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

/// The first id-like field of the params: what the command was about.
fn target_of(params: &Value) -> Option<String> {
    const KEYS: [&str; 10] = [
        "task_id", "row_id", "id", "todo_id", "chat", "pr", "wi", "target", "key", "name",
    ];
    KEYS.iter().find_map(|k| match params.get(*k)? {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => {
            let s = other.to_string();
            Some(s.chars().take(200).collect())
        }
    })
}

/// A record the app made itself: a timer, a poll, a scheduler choice, start or stop.
pub(crate) fn system(
    kind: ActionKind,
    name: &str,
    target: Option<String>,
    payload: Value,
    at: Timestamp,
) -> ActionRecord {
    ActionRecord {
        id: 0,
        at,
        actor: Actor::System,
        kind,
        name: name.to_owned(),
        target,
        error: None,
        payload: scrub_payload(&payload),
    }
}

/// How an engine event goes in the log: one line, or summed with others of its kind.
pub(crate) enum Logged {
    Line(ActionRecord),
    /// High-volume: summed per second, with this many bytes.
    Count(ActionRecord, u64),
}

/// The log line for an event sent to the window and API clients. Every variant is listed, so a
/// new event cannot be added without deciding how it is logged.
pub(crate) fn event(ev: &Event, at: Timestamp) -> Logged {
    let line = |name: &str, target: Option<String>, payload: Value| {
        Logged::Line(system(ActionKind::Event, name, target, payload, at))
    };
    let keys = |refs: &[EntityRef]| refs.iter().take(20).map(EntityRef::key).collect::<Vec<_>>();
    match ev {
        Event::Changed { topic, refs } => line(
            "event.changed",
            Some(tag(topic)),
            json!({ "refs": keys(refs) }),
        ),
        Event::SessionProgress { session, task } => line(
            "event.session_progress",
            Some(session.id.to_string()),
            json!({ "state": session.state, "task": task }),
        ),
        Event::Notified {
            notification,
            delivery,
        } => line(
            "event.notified",
            Some(notification.id.to_string()),
            json!({ "kind": notification.kind, "level": notification.level, "delivery": delivery }),
        ),
        Event::NotificationsChanged => line("event.notifications_changed", None, Value::Null),
        Event::ThemeChanged { theme } => {
            line("event.theme_changed", Some(theme.name.clone()), Value::Null)
        }
        Event::ConfigChanged => line("event.config_changed", None, Value::Null),
        // Streamed answer text: counted, never kept.
        Event::ChatDelta { chat, delta } => {
            let bytes = match delta {
                ChatDeltaKind::Text { text, .. } => text.len() as u64,
                _ => 0,
            };
            let name = format!("event.chat_delta.{}", tag_of(delta));
            Logged::Count(
                system(
                    ActionKind::Event,
                    &name,
                    Some(chat.to_string()),
                    Value::Null,
                    at,
                ),
                bytes,
            )
        }
        Event::LspNote { row, note, .. } => line(
            "event.lsp_note",
            Some(row.to_string()),
            json!({ "note": note }),
        ),
        // Diagnostics come in bursts while typing: counted, never kept.
        Event::LspDiagnostics { row, .. } => Logged::Count(
            system(
                ActionKind::Event,
                "event.lsp_diagnostics",
                Some(row.to_string()),
                Value::Null,
                at,
            ),
            0,
        ),
        // Terminal output may hold anything the shell printed: only its size is kept.
        Event::TerminalOutput { id, bytes } => Logged::Count(
            system(
                ActionKind::Event,
                "event.terminal_output",
                Some(id.0.to_string()),
                Value::Null,
                at,
            ),
            bytes.len() as u64,
        ),
        Event::TerminalExited { id, code } => line(
            "event.terminal_exited",
            Some(id.0.to_string()),
            json!({ "code": code }),
        ),
        Event::Navigate { route } => line("event.navigate", None, json!({ "route": route })),
        Event::LogsView { view } => line("event.logs_view", None, json!({ "view": view })),
        Event::ShowPod {
            context,
            namespace,
            name,
        } => line(
            "event.show_pod",
            Some(format!("{context}/{namespace}/{name}")),
            Value::Null,
        ),
        Event::Action { name } => line("event.action", Some(name.clone()), Value::Null),
        Event::Focus => line("event.focus", None, Value::Null),
        Event::ConfirmRequest {
            id,
            title,
            command,
            per_connection,
            mine,
        } => line(
            "event.confirm_request",
            Some(id.clone()),
            json!({ "title": title.lines().next(), "method": command.method(), "per_connection": per_connection, "mine": mine }),
        ),
        Event::ConfirmEnded { id, why } => line(
            "event.confirm_ended",
            Some(id.clone()),
            json!({ "why": why }),
        ),
        Event::OrchestratorChanged { state } => line(
            "event.orchestrator_changed",
            None,
            json!({
                "paused": state.paused,
                "running_sessions": state.running_sessions,
                "active_rows": state.active_rows,
            }),
        ),
        Event::Activity { activities } => line(
            "event.activity",
            None,
            json!({ "keys": activities.iter().map(|a| a.key.as_str()).collect::<Vec<_>>() }),
        ),
    }
}

/// The small, content-free summary of each saved thing, to spot what changed between writes.
#[derive(Default)]
pub(crate) struct Seen(std::collections::HashMap<String, Value>);

/// The log lines for one saved change: what was written, and which of its fields changed.
/// Every variant is listed, so a new kind of write cannot go unlogged.
pub(crate) fn change(c: &Change, seen: &mut Seen, at: Timestamp) -> Vec<ActionRecord> {
    let sys = |kind, name: &str, target: String, payload: Value| {
        system(kind, name, Some(target), payload, at)
    };
    let (name, target, summary): (&str, String, Value) = match c {
        Change::Row(r) => (
            "row.saved",
            r.id.to_string(),
            json!({ "kind": r.kind, "state": r.state, "hold": r.hold, "yolo": r.yolo, "agent": r.agent }),
        ),
        Change::Task(t) => (
            "task.saved",
            t.id.to_string(),
            json!({
                "row": t.row_id, "kind": t.kind, "status": t.status, "assignee": t.assignee,
                "block": t.block.as_ref().map(tag), "session": t.session,
            }),
        ),
        Change::Session(s) => (
            "session.saved",
            s.id.to_string(),
            json!({ "task": s.task_id, "agent": s.agent_id, "state": s.state, "model": s.model }),
        ),
        Change::Artifact(a) => (
            "artifact.saved",
            a.id.to_string(),
            json!({ "row": a.row_id, "task": a.task_id, "kind": a.kind }),
        ),
        Change::Decision(d) => (
            "decision.saved",
            d.id.to_string(),
            json!({ "row": d.row_id, "task": d.task_id, "by": d.made_by }),
        ),
        Change::Todo(t) => (
            "todo.saved",
            t.id.to_string(),
            json!({ "done": t.done_at.is_some(), "due_at": t.due_at, "links": t.links.len() }),
        ),
        Change::DeleteTodo(id) => ("todo.deleted", id.to_string(), Value::Null),
        Change::Reminder(r) => (
            "reminder.saved",
            r.id.to_string(),
            json!({ "todo": r.todo_id, "fired": r.fired_at.is_some(), "snoozed_until": r.snoozed_until }),
        ),
        Change::DeleteReminder(id) => ("reminder.deleted", id.to_string(), Value::Null),
        Change::History(h) => ("history.visit", h.target.key(), Value::Null),
        Change::ClearHistory { before, keep } => (
            "history.cleared",
            String::new(),
            json!({ "before": before, "kept": keep.len() }),
        ),
        Change::Notification(n) => (
            "notification.saved",
            n.id.to_string(),
            json!({
                "kind": n.kind, "level": n.level, "target": n.target.as_ref().map(EntityRef::key),
                "read": n.read_at.is_some(), "resolved": n.resolved_at.is_some(),
            }),
        ),
        Change::DeleteNotification(id) => ("notification.deleted", id.to_string(), Value::Null),
        Change::Pr(p) => (
            "pr.saved",
            EntityRef::Pr(p.pr.clone()).key(),
            json!({
                "state": p.state, "draft": p.draft, "review": p.review, "checks": p.checks,
                "mergeable": p.mergeable, "threads": p.open_threads, "queued": p.in_merge_queue,
            }),
        ),
        Change::PolledPrs(prs) => ("pr.polled", String::new(), json!({ "prs": prs.len() })),
        Change::WorkItem(w) => (
            "work_item.saved",
            EntityRef::WorkItem(w.wi.clone()).key(),
            json!({ "state": w.state, "assigned_to": w.assigned_to, "rev": w.rev }),
        ),
        // Values can hold prompt text: only the key is kept.
        Change::Kv(k, _) => ("kv.saved", k.clone(), Value::Null),
        // The text stays in the transcript; this mirrors its type and number.
        Change::Transcript(session, e) => {
            let ev = serde_json::to_value(&e.event).unwrap_or(Value::Null);
            let kind = str_at(&ev, "type").unwrap_or_else(|| "event".into());
            return vec![sys(
                ActionKind::SessionEvent,
                &format!("session.{kind}"),
                session.to_string(),
                json!({ "seq": e.seq }),
            )];
        }
        Change::Chat(c) => ("chat.saved", c.detail.chat.id.to_string(), Value::Null),
        Change::DeleteChat(id) => ("chat.deleted", id.to_string(), Value::Null),
        Change::Usage(u) => (
            "usage.saved",
            String::new(),
            json!({ "model": u.model, "cost_usd": u.cost_usd }),
        ),
        Change::TaskStatus(s) => {
            return vec![sys(
                ActionKind::StateChange,
                "task.status",
                s.task_id.to_string(),
                json!({ "row": s.row_id, "from": s.from, "to": s.to, "by": s.by }),
            )];
        }
        // Already a log line: `flush` sends it as is.
        Change::Action(_) => return Vec::new(),
    };
    let key = format!("{name}:{target}");
    let changed: Vec<String> = match (seen.0.get(&key), &summary) {
        (Some(Value::Object(old)), Value::Object(new)) => new
            .iter()
            .filter(|(k, v)| old.get(*k) != Some(v))
            .map(|(k, _)| k.clone())
            .collect(),
        (None, _) => vec!["new".into()],
        _ => Vec::new(),
    };
    let mut out = Vec::new();
    // A reminder going off is a timer firing, not only a write.
    if name == "reminder.saved" && changed.iter().any(|k| k == "fired") && summary["fired"] == true
    {
        out.push(sys(
            ActionKind::Timer,
            "reminder.fired",
            target.clone(),
            Value::Null,
        ));
    }
    let mut payload = summary.clone();
    if let Value::Object(o) = &mut payload {
        o.insert("changed".into(), json!(changed));
    }
    let target = (!target.is_empty()).then_some(target);
    out.push(system(ActionKind::StateChange, name, target, payload, at));
    seen.0.insert(key, summary);
    out
}

/// The log line for something the engine does outside the loop: a message to an agent, a push,
/// a toast. Every variant is listed, so a new effect cannot go unlogged.
pub(crate) fn effect(e: &crate::state::Effect, at: Timestamp) -> ActionRecord {
    use crate::state::Effect;
    use pabrica_agents::AgentControl as C;
    use pabrica_integrations::ProviderAction as P;
    let (kind, name, target, payload) = match e {
        Effect::Control(s, c) => {
            // Messages and answers are what I typed: only their kind is kept.
            let what = match c {
                C::UserMessage(_) => "message",
                C::PermissionReply { allow: true, .. } => "allow",
                C::PermissionReply { allow: false, .. } => "deny",
                C::Answer { .. } => "answer",
                C::Interrupt => "interrupt",
                C::Stop => "stop",
                C::Finish => "finish",
            };
            let name = format!("agent.{what}");
            (ActionKind::StateChange, name, s.to_string(), Value::Null)
        }
        Effect::CloseTerminal(s) => {
            let name = "terminal.close".into();
            (ActionKind::StateChange, name, s.to_string(), Value::Null)
        }
        Effect::RemoveWorkspace(r) => (
            ActionKind::StateChange,
            "workspace.remove".into(),
            r.id.to_string(),
            Value::Null,
        ),
        Effect::PutFolderBack(r) => {
            let name = "workspace.put_back".into();
            (ActionKind::StateChange, name, r.id.to_string(), Value::Null)
        }
        Effect::PushBranch(r) => (
            ActionKind::StateChange,
            "branch.push".into(),
            r.id.to_string(),
            json!({ "branch": r.branch }),
        ),
        Effect::Toast(n) => (
            ActionKind::Notice,
            "os.toast".into(),
            n.id.to_string(),
            json!({ "kind": n.kind, "level": n.level }),
        ),
        Effect::Provider(a) | Effect::PostReply { action: a, .. } => {
            let what = match a {
                P::MarkReady(_) => "mark_ready",
                P::Merge { .. } => "merge",
                P::ResolveThread { .. } => "resolve_thread",
                P::Reply { .. } => "reply",
                P::UpdateDescription { .. } => "update_description",
            };
            let target = EntityRef::Pr(a.pr().clone()).key();
            (
                ActionKind::Integration,
                format!("provider.{what}"),
                target,
                Value::Null,
            )
        }
        Effect::FetchPr(pr) => (
            ActionKind::Poll,
            "pr.fetch".into(),
            EntityRef::Pr(pr.clone()).key(),
            Value::Null,
        ),
        Effect::FetchWorkItem(wi) => (
            ActionKind::Poll,
            "work_item.fetch".into(),
            EntityRef::WorkItem(wi.clone()).key(),
            Value::Null,
        ),
        Effect::RaisePr { task, row, .. } => (
            ActionKind::Integration,
            "pr.raise".into(),
            task.to_string(),
            json!({ "row": row.id }),
        ),
        Effect::WriteWorkItem { task, wi, .. } => (
            ActionKind::Integration,
            "work_item.write".into(),
            task.to_string(),
            json!({ "work_item": EntityRef::WorkItem(wi.clone()).key() }),
        ),
        Effect::AnswerMention {
            wi,
            comment_id,
            yolo,
            ..
        } => (
            ActionKind::Integration,
            "mention.answer".into(),
            EntityRef::WorkItem(wi.clone()).key(),
            json!({ "comment": comment_id, "yolo": yolo }),
        ),
    };
    system(kind, &name, Some(target), payload, at)
}

/// The serde tag of an internally tagged enum value.
fn tag_of<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| str_at(&v, "type"))
        .unwrap_or_default()
}

/// A config file load or reload, with its problems' text (never its values).
pub(crate) fn config_loaded(name: &str, problems: &[ConfigProblem], at: Timestamp) -> ActionRecord {
    system(
        ActionKind::Lifecycle,
        name,
        None,
        json!({ "problems": problems }),
        at,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Timestamp {
        chrono::Utc::now()
    }

    #[test]
    fn reads_are_kept_and_terminal_keystrokes_lose_their_bytes() {
        let get = Command::BoardGet {
            filter: BoardFilter::default(),
        };
        assert_eq!(draft(&get, Actor::Me, now()).unwrap().name, "board.get");
        let input = Command::TerminalInput {
            id: TerminalId(1),
            bytes: b"hunter2\r".to_vec(),
        };
        let a = draft(&input, Actor::Me, now()).unwrap();
        assert!(COUNTED.contains(&a.name.as_str()));
        assert_eq!(a.payload, Value::Null);
        assert!(!serde_json::to_string(&a).unwrap().contains("104"));
    }

    /// The enforcement test: every API method has a log line unless `SKIPPED` says why not.
    #[test]
    fn every_method_is_logged_or_skipped_with_a_reason() {
        let examples = pabrica_core::fixtures::examples();
        for m in Command::METHODS {
            let skip = SKIPPED.iter().find(|(s, _)| *s == m.name);
            if let Some((_, why)) = skip {
                assert!(!why.trim().is_empty(), "{}: skipped with no reason", m.name);
                continue;
            }
            let ex = examples.iter().find(|c| c.method() == m.name);
            let ex = ex.unwrap_or_else(|| panic!("{} has no example command", m.name));
            let a = draft(ex, Actor::Me, now());
            assert!(
                a.is_some_and(|a| a.name == m.name || matches!(ex, Command::ActionsRecord { .. })),
                "{} is not logged",
                m.name
            );
        }
        for s in SKIPPED.iter().map(|(s, _)| s).chain(COUNTED.iter()) {
            assert!(Command::info(s).is_some(), "{s} is not an API method");
        }
    }

    #[test]
    fn config_and_secrets_keep_keys_not_values() {
        let patch = Command::ConfigPatch {
            patch: json!({"integrations": {"github": {"token": "ghp_x"}}, "app": {"zoom": 2}}),
        };
        let a = draft(&patch, Actor::Me, now()).unwrap();
        assert_eq!(a.kind, ActionKind::ConfigChange);
        assert_eq!(
            a.payload,
            json!({"keys": ["app.zoom", "integrations.github.token"]})
        );
        let set = Command::SecretSet {
            key: SecretKey("github.token".into()),
            value: "ghp_secret".into(),
        };
        let a = draft(&set, Actor::Me, now()).unwrap();
        assert_eq!(a.target.as_deref(), Some("github.token"));
        assert!(!serde_json::to_string(&a).unwrap().contains("ghp_secret"));
    }

    #[test]
    fn the_action_log_of_a_send_holds_no_text() {
        let send = Command::RestSend(pabrica_core::rest::RestSend {
            file: "cc.http".into(),
            text: Some("@pw = marker-1\nGET https://x/marker-1\n".into()),
            name: Some("GET https://x?token=marker-1".into()),
            env: Some("dev".into()),
            ..Default::default()
        });
        let a = draft(&send, Actor::Me, now()).unwrap();
        assert_eq!(a.target.as_deref(), Some("cc.http"));
        assert_eq!(a.payload["env"], "dev");
        assert!(!serde_json::to_string(&a).unwrap().contains("marker"));
    }

    #[test]
    fn an_error_is_kept_as_the_outcome() {
        let a = draft(
            &Command::TaskReopen {
                id: TaskId("T1".into()),
                note: None,
            },
            Actor::Me,
            now(),
        )
        .unwrap();
        assert_eq!(a.target.as_deref(), Some("T1"));
        let a = finish(a, &Err(EngineError::not_found("task T1")));
        assert_eq!(a.error.as_deref(), Some("No task T1"));
    }
}
