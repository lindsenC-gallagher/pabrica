//! What goes in the action log for each command, tool call and host event.

use pabrica_core::*;
use serde_json::{Value, json};

/// Methods never logged: keystrokes may hold passwords, and the rest is noise or the log itself.
const SKIPPED: [&str; 6] = [
    "terminal.input",
    "terminal.resize",
    "actions.list",
    "events.subscribe",
    "version",
    "demo",
];

/// The log line for `command`, before its outcome is known; `None` when it is not logged.
/// The window's own reads (board refreshes and the like) are left out; every write, every
/// read from the socket, and every navigation is kept.
pub(crate) fn draft(
    command: &Command,
    origin: Origin,
    actor: Actor,
    at: Timestamp,
) -> Option<ActionRecord> {
    let method = command.method();
    if SKIPPED.contains(&method) {
        return None;
    }
    if let Command::ActionLog {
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
    if origin == Origin::Ui && !command.writes() && kind == ActionKind::Command {
        return None;
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Timestamp {
        chrono::Utc::now()
    }

    #[test]
    fn the_windows_reads_are_skipped_but_its_writes_and_socket_reads_are_kept() {
        let get = Command::BoardGet {
            filter: BoardFilter::default(),
        };
        assert!(draft(&get, Origin::Ui, Actor::Me, now()).is_none());
        let api = Actor::Api { connection: None };
        assert_eq!(
            draft(&get, Origin::Socket, api, now()).unwrap().name,
            "board.get"
        );
        let input = Command::TerminalInput {
            id: TerminalId(1),
            bytes: b"hunter2\r".to_vec(),
        };
        assert!(draft(&input, Origin::Ui, Actor::Me, now()).is_none());
    }

    #[test]
    fn config_and_secrets_keep_keys_not_values() {
        let patch = Command::ConfigPatch {
            patch: json!({"integrations": {"github": {"token": "ghp_x"}}, "app": {"zoom": 2}}),
        };
        let a = draft(&patch, Origin::Ui, Actor::Me, now()).unwrap();
        assert_eq!(a.kind, ActionKind::ConfigChange);
        assert_eq!(
            a.payload,
            json!({"keys": ["app.zoom", "integrations.github.token"]})
        );
        let set = Command::SecretSet {
            key: SecretKey("github.token".into()),
            value: "ghp_secret".into(),
        };
        let a = draft(&set, Origin::Ui, Actor::Me, now()).unwrap();
        assert_eq!(a.target.as_deref(), Some("github.token"));
        assert!(!serde_json::to_string(&a).unwrap().contains("ghp_secret"));
    }

    #[test]
    fn an_error_is_kept_as_the_outcome() {
        let a = draft(
            &Command::TaskReopen {
                id: TaskId("T1".into()),
                note: None,
            },
            Origin::Ui,
            Actor::Me,
            now(),
        )
        .unwrap();
        assert_eq!(a.target.as_deref(), Some("T1"));
        let a = finish(a, &Err(EngineError::not_found("task T1")));
        assert_eq!(a.error.as_deref(), Some("No task T1"));
    }
}
