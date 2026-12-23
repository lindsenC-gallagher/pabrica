//! Pure transcript logic for the Session tab.

use pabrica_core::{AgentEventRecord, TranscriptEvent};

/// A permission request the agent is still waiting on.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingPermission {
    pub request_id: String,
    pub tool: String,
    /// Every field of the request, the ones to read first in front. One with no name stands alone.
    pub fields: Vec<(String, String)>,
}

/// What the agent asks for, with nothing left out.
fn fields(input: &serde_json::Value) -> Vec<(String, String)> {
    const FIRST: [&str; 5] = [
        "command",
        "file_path",
        "old_string",
        "new_string",
        "content",
    ];
    let text = |v: &serde_json::Value| match v {
        serde_json::Value::String(s) => s.clone(),
        v => serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string()),
    };
    let serde_json::Value::Object(o) = input else {
        return vec![(String::new(), text(input))];
    };
    let mut all: Vec<_> = o.iter().map(|(k, v)| (k.clone(), text(v))).collect();
    all.sort_by_key(|(k, _)| FIRST.iter().position(|f| f == k).unwrap_or(FIRST.len()));
    all
}

/// The latest permission request with no reply yet. A reply with no id, and a new start of the
/// process, end every request before them.
pub fn pending_permission(events: &[AgentEventRecord]) -> Option<PendingPermission> {
    let ends = |e: &AgentEventRecord| match &e.event {
        TranscriptEvent::PermissionReply { request_id, .. } => request_id.is_empty(),
        TranscriptEvent::Started { .. } => true,
        _ => false,
    };
    let live = events.iter().rposition(ends).map_or(0, |i| i + 1);
    events[live..].iter().rev().find_map(|r| match &r.event {
        TranscriptEvent::PermissionRequest {
            request_id,
            tool,
            input,
        } if !events.iter().any(|e| {
            matches!(&e.event, TranscriptEvent::PermissionReply { request_id: id, .. } if id == request_id)
        }) =>
        {
            Some(PendingPermission {
                request_id: request_id.clone(),
                tool: tool.clone(),
                fields: fields(input),
            })
        }
        _ => None,
    })
}

fn compact_json(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Object(o) if o.get("command").is_some_and(|c| c.is_string()) => {
            o.get("command").map(compact_json).unwrap_or_default()
        }
        serde_json::Value::Object(o) if o.len() == 1 => {
            o.values().next().map(compact_json).unwrap_or_default()
        }
        other => other.to_string(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    You,
    Claude,
    Tool,
    Permission,
    Meta,
    Error,
}

/// One line of the transcript as shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub kind: LineKind,
    pub text: String,
}

/// The transcript as lines. Usage records are folded away; the header shows the latest.
pub fn lines(events: &[AgentEventRecord]) -> Vec<Line> {
    let l = |kind, text: String| Some(Line { kind, text });
    events
        .iter()
        .filter_map(|r| match &r.event {
            TranscriptEvent::Started { claude_session_id } => l(
                LineKind::Meta,
                format!("Session {claude_session_id} started"),
            ),
            TranscriptEvent::UserMessage { text } => l(LineKind::You, text.clone()),
            TranscriptEvent::AssistantText { text } => l(LineKind::Claude, text.clone()),
            TranscriptEvent::ToolUse { name, summary } => {
                l(LineKind::Tool, format!("{name}: {summary}"))
            }
            TranscriptEvent::PermissionRequest { tool, input, .. } => l(
                LineKind::Permission,
                format!("Wants to run {tool}: {}", compact_json(input)),
            ),
            TranscriptEvent::PermissionReply { allow, note, .. } => l(
                LineKind::You,
                match (allow, note) {
                    (true, None) => "Allowed".into(),
                    (false, None) => "Denied".into(),
                    (a, Some(n)) => format!("{}: {n}", if *a { "Allowed" } else { "Denied" }),
                },
            ),
            TranscriptEvent::Usage { .. } => None,
            TranscriptEvent::TurnEnded {
                is_error: true,
                last_text,
            } => l(LineKind::Error, format!("Turn failed: {last_text}")),
            TranscriptEvent::TurnEnded { .. } => l(LineKind::Meta, "Turn ended".into()),
            TranscriptEvent::Exited { code } => l(
                LineKind::Meta,
                match code {
                    Some(c) => format!("Process exited with code {c}"),
                    None => "Process exited".into(),
                },
            ),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn rec(seq: u64, event: TranscriptEvent) -> AgentEventRecord {
        AgentEventRecord {
            seq,
            at: Utc::now(),
            event,
        }
    }

    fn ask(id: &str) -> TranscriptEvent {
        TranscriptEvent::PermissionRequest {
            request_id: id.into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "cargo test"}),
        }
    }

    fn reply(id: &str) -> TranscriptEvent {
        TranscriptEvent::PermissionReply {
            request_id: id.into(),
            allow: true,
            note: None,
        }
    }

    #[test]
    fn pending_is_the_last_unanswered_request() {
        let ev = vec![rec(1, ask("r1")), rec(2, reply("r1")), rec(3, ask("r2"))];
        let p = pending_permission(&ev).unwrap();
        assert_eq!(p.request_id, "r2");
        assert_eq!(p.fields, [("command".to_owned(), "cargo test".to_owned())]);
        let ev = vec![rec(1, ask("r1")), rec(2, reply("r1"))];
        assert_eq!(pending_permission(&ev), None);
    }

    #[test]
    fn a_request_of_a_process_that_is_gone_hides_no_newer_one() {
        let mut denied = reply("");
        if let TranscriptEvent::PermissionReply { allow, .. } = &mut denied {
            *allow = false;
        }
        let started = TranscriptEvent::Started {
            claude_session_id: "c".into(),
        };
        for end in [denied, started] {
            let ev = vec![rec(1, ask("r1")), rec(2, end)];
            assert_eq!(pending_permission(&ev), None);
        }
    }

    #[test]
    fn every_field_of_the_request_is_pending_with_the_command_first() {
        let ev = vec![rec(
            1,
            TranscriptEvent::PermissionRequest {
                request_id: "r1".into(),
                tool: "Bash".into(),
                input: serde_json::json!({"command": "cat <<EOF > x\nrm -rf ~", "dangerouslyDisableSandbox": true, "a": {"b": 1}}),
            },
        )];
        let all = pending_permission(&ev).unwrap().fields;
        let all: Vec<_> = all.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(
            all,
            [
                ("command", "cat <<EOF > x\nrm -rf ~"),
                ("dangerouslyDisableSandbox", "true"),
                ("a", "{\n  \"b\": 1\n}"),
            ]
        );
    }

    #[test]
    fn lines_skip_usage_and_label_speakers() {
        let ev = vec![
            rec(
                1,
                TranscriptEvent::UserMessage {
                    text: "Do it".into(),
                },
            ),
            rec(
                2,
                TranscriptEvent::Usage {
                    context_tokens: 1,
                    context_limit: 2,
                    cost_usd: 0.0,
                },
            ),
            rec(
                3,
                TranscriptEvent::ToolUse {
                    name: "Edit".into(),
                    summary: "src/a.rs".into(),
                },
            ),
            rec(4, ask("r1")),
        ];
        let out = lines(&ev);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].kind, LineKind::You);
        assert_eq!(out[1].text, "Edit: src/a.rs");
        assert_eq!(out[2].text, "Wants to run Bash: cargo test");
    }
}
