//! The action log: one record per thing done in the app, for later analysis.

use serde::{Deserialize, Serialize};

use crate::ids::*;

/// Who did it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Actor {
    /// Me, in the app window.
    Me,
    /// A task's agent session.
    Agent { agent: AgentId, session: SessionId },
    /// An Ask Claude chat.
    AskClaude { chat: ChatId },
    /// A poller reporting a change on a host such as GitHub.
    Integration { provider: ProviderId },
    /// A `pabrica api` client without a session.
    Api {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connection: Option<u64>,
    },
    /// The app itself: timers, the scheduler, polls, start and stop.
    System,
}

/// Every actor type, as stored and filtered on.
pub const ACTOR_KINDS: [&str; 6] = ["me", "agent", "ask_claude", "integration", "api", "system"];

impl Actor {
    /// The `type` tag, as stored and filtered on.
    pub fn kind(&self) -> &'static str {
        match self {
            Actor::Me => "me",
            Actor::Agent { .. } => "agent",
            Actor::AskClaude { .. } => "ask_claude",
            Actor::Integration { .. } => "integration",
            Actor::Api { .. } => "api",
            Actor::System => "system",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    /// Any other API method.
    Command,
    /// A page, entity or screen change.
    Navigation,
    /// A shortcut, palette command or button the window ran.
    UiAction,
    TaskMove,
    AgentToolCall,
    /// Config, secrets, theme or autostart.
    ConfigChange,
    /// An event a host reported.
    Integration,
    /// An engine event sent to the window and API clients.
    Event,
    /// A saved change: a row, task, session or notification written, with what changed.
    StateChange,
    /// A timer fired: a reminder, a snooze ending, a prune, an engine tick.
    Timer,
    /// A provider poll, a cache hit or a detail fetch, with its result.
    Poll,
    /// One event of an agent session; its text stays in the transcript.
    SessionEvent,
    /// App start, stop, panic and config loads.
    Lifecycle,
    /// An API connection opened or closed.
    Connection,
    /// A keystore read or write, by key name only.
    Secret,
    /// An error, warning or toast shown to me.
    Notice,
    /// Window, focus, mouse, scroll, typing, drag and other UI events that send no command.
    UiEvent,
}

impl ActionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ActionKind::Command => "command",
            ActionKind::Navigation => "navigation",
            ActionKind::UiAction => "ui_action",
            ActionKind::TaskMove => "task_move",
            ActionKind::AgentToolCall => "agent_tool_call",
            ActionKind::ConfigChange => "config_change",
            ActionKind::Integration => "integration",
            ActionKind::Event => "event",
            ActionKind::StateChange => "state_change",
            ActionKind::Timer => "timer",
            ActionKind::Poll => "poll",
            ActionKind::SessionEvent => "session_event",
            ActionKind::Lifecycle => "lifecycle",
            ActionKind::Connection => "connection",
            ActionKind::Secret => "secret",
            ActionKind::Notice => "notice",
            ActionKind::UiEvent => "ui_event",
        }
    }

    /// The kind of an API method.
    pub fn of_method(method: &str) -> ActionKind {
        match method {
            "app.navigate" | "app.set_screen" | "app.screen_set" | "history.record"
            | "app.focus" => ActionKind::Navigation,
            "app.action" => ActionKind::UiAction,
            "task.move" | "row.move" | "task.assign" => ActionKind::TaskMove,
            m if m == "config.patch"
                || (m.starts_with("secret.") && m != "secret.status")
                || m == "theme.set"
                || m == "theme.save"
                || m == "autostart.set" =>
            {
                ActionKind::ConfigChange
            }
            _ => ActionKind::Command,
        }
    }
}

/// One logged action. `id` is set by the store.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionRecord {
    #[serde(default)]
    pub id: i64,
    pub at: Timestamp,
    pub actor: Actor,
    pub kind: ActionKind,
    /// The API method, UI action or tool name.
    pub name: String,
    /// The row, task, page or key it was about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// `None` when it worked, else the error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The params with secrets and long text taken out.
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// One line of `actions.record_many`: the window batches what it saw and sends it every 250 ms.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionLogItem {
    /// When it happened; the engine's clock when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
    pub kind: ActionKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// `actions.list` filters. Everything is optional.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
    /// An actor type: `me`, `agent`, `ask_claude`, `integration` or `api`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ActionKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Newest first, at most this many; 0 means all. Default 1000.
    #[serde(default = "thousand")]
    pub limit: u32,
}

fn thousand() -> u32 {
    1000
}

impl Default for ActionFilter {
    fn default() -> Self {
        Self {
            since: None,
            until: None,
            actor: None,
            kind: None,
            name: None,
            limit: thousand(),
        }
    }
}

impl ActionFilter {
    pub fn matches(&self, a: &ActionRecord) -> bool {
        self.since.is_none_or(|s| a.at >= s)
            && self.until.is_none_or(|u| a.at < u)
            && self.actor.as_deref().is_none_or(|k| a.actor.kind() == k)
            && self.kind.is_none_or(|k| a.kind == k)
            && self.name.as_deref().is_none_or(|n| a.name == n)
    }
}

/// Longest string kept in a payload; longer ones become a length.
pub const PAYLOAD_TEXT_MAX: usize = 500;

const REDACTED: &str = "(hidden)";

fn secret_name(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "authorization",
        "cookie",
        "credential",
        "private_key",
    ]
    .iter()
    .any(|s| k.contains(s))
        || k == "pat"
        || k == "value"
}

/// Whether `s` holds a token anywhere, as in `curl -H 'Authorization: Bearer ...'` (security review S12).
pub fn secret_value(s: &str) -> bool {
    const PREFIXES: [&str; 10] = [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "sk-",
        "xoxb-",
        "xoxp-",
        "xapp-",
    ];
    let token_char = |c: char| c.is_ascii_alphanumeric() || "-_.+/=".contains(c);
    // `word` at a word start, followed by at least `min` token characters.
    let found = |word: &str, min: usize| {
        s.match_indices(word).any(|(i, _)| {
            let prev = s[..i].chars().next_back();
            let starts = prev.is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
            starts
                && s[i + word.len()..]
                    .chars()
                    .take_while(|c| token_char(*c))
                    .count()
                    >= min
        })
    };
    s.contains("-----BEGIN")
        || PREFIXES.iter().any(|p| found(p, 8))
        || ["Bearer ", "bearer ", "Basic ", "basic ", "token "]
            .iter()
            .any(|p| found(p, 16))
        || s.split(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c)))
            .any(bare_secret)
}

/// A secret with no telling prefix: an Azure DevOps PAT, an AWS access key id or a JWT.
fn bare_secret(word: &str) -> bool {
    let word = word.trim_matches('.');
    let upper = |w: &str| {
        w.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    };
    // ADO PATs are 52 characters of lowercase base32; a hash is hex, so it has 0, 1, 8 or 9.
    let ado = word.len() == 52
        && word
            .chars()
            .all(|c| c.is_ascii_lowercase() || ('2'..='7').contains(&c))
        && word.chars().any(|c| c.is_ascii_digit());
    let aws = word.len() == 20
        && (word.starts_with("AKIA") || word.starts_with("ASIA"))
        && upper(&word[4..]);
    let parts: Vec<&str> = word.split('.').collect();
    let jwt = word.starts_with("eyJ")
        && parts.len() == 3
        && parts[0].len() >= 10
        && parts.iter().all(|p| !p.is_empty());
    ado || aws || jwt
}

/// `params` safe to keep: secret-looking fields hidden, long text cut to its length.
pub fn scrub_payload(params: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match params {
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| {
                    let v = if secret_name(k) && !v.is_null() {
                        Value::from(REDACTED)
                    } else {
                        scrub_payload(v)
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(scrub_payload).collect()),
        Value::String(s) if secret_value(s) => Value::from(REDACTED),
        Value::String(s) if s.chars().count() > PAYLOAD_TEXT_MAX => {
            Value::from(format!("({} chars)", s.chars().count()))
        }
        v => v.clone(),
    }
}

/// A log line safe to show Claude: tokens, the word after `Bearer` or `Basic`, and the values of
/// secret-named `key=value` or `"key": "value"` pairs become `(hidden)`.
pub fn scrub_text(line: &str) -> String {
    if !secret_value(line)
        && !line
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|w| !w.is_empty() && secret_name(w) && w.len() > 2 && w != "value")
    {
        return line.to_owned();
    }
    let mut out = String::with_capacity(line.len());
    let mut hide_next = false;
    for (i, word) in line.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let bare = word.trim_matches(|c: char| "\"',;()[]{}".contains(c));
        let pair = bare
            .split_once(['=', ':'])
            .filter(|(k, v)| secret_name(k.trim_matches('"')) && !v.trim_matches('"').is_empty());
        if std::mem::take(&mut hide_next) && bare.len() >= 8 || secret_value(word) {
            out.push_str(REDACTED);
        } else if let Some((k, _)) = pair {
            out.push_str(&word[..word.find(k).unwrap_or(0) + k.len() + 1]);
            out.push_str(REDACTED);
        } else {
            out.push_str(word);
        }
        let key = bare.trim_end_matches(':').trim_matches('"');
        hide_next = ["bearer", "basic", "token"].contains(&key.to_ascii_lowercase().as_str())
            || (word.ends_with(':') && secret_name(key));
    }
    out
}

/// The dotted paths of every leaf in `patch`, for logging a config change without its values.
pub fn changed_keys(patch: &serde_json::Value) -> Vec<String> {
    fn walk(prefix: &str, v: &serde_json::Value, out: &mut Vec<String>) {
        match v.as_object() {
            Some(o) if !o.is_empty() => {
                for (k, v) in o {
                    let p = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    walk(&p, v, out);
                }
            }
            _ => out.push(prefix.to_owned()),
        }
    }
    let mut out = Vec::new();
    walk("", patch, &mut out);
    out.retain(|k| !k.is_empty());
    out.sort();
    out
}

/// Longest value shown on a settings confirm.
const CHANGE_VALUE_MAX: usize = 80;

/// One line per leaf of `patch`, such as `app.zoom: 1.0 -> 1.2`. Secrets are hidden and long
/// values cut, but every key is named, so a harmful one cannot hide.
pub fn setting_changes(current: &serde_json::Value, patch: &serde_json::Value) -> Vec<String> {
    use serde_json::Value;
    fn shown(v: Option<&Value>, hide: bool) -> String {
        let text = match v {
            None | Some(Value::Null) => return "not set".into(),
            Some(_) if hide => return REDACTED.into(),
            Some(Value::String(s)) if s.contains("://") && s.contains('@') => {
                return REDACTED.into();
            }
            Some(v) => scrub_text(&scrub_payload(v).to_string()),
        };
        match text.char_indices().nth(CHANGE_VALUE_MAX) {
            Some((i, _)) => format!("{}… ({} characters)", &text[..i], text.chars().count()),
            None => text,
        }
    }
    fn walk(path: &str, old: Option<&Value>, new: &Value, hide: bool, out: &mut Vec<String>) {
        match new.as_object() {
            Some(o) if !o.is_empty() => {
                for (k, v) in o {
                    let name = k.replace(char::is_control, " ");
                    let p = if path.is_empty() {
                        name
                    } else {
                        format!("{path}.{name}")
                    };
                    walk(
                        &p,
                        old.and_then(|c| c.get(k)),
                        v,
                        hide || secret_name(k),
                        out,
                    );
                }
            }
            Some(_) => out.push(format!("{path}: no change")),
            None => out.push(format!(
                "{path}: {} -> {}",
                shown(old, hide),
                shown(Some(new), hide)
            )),
        }
    }
    let mut out = Vec::new();
    walk("", Some(current), patch, false, &mut out);
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_log_line_keeps_its_words_and_loses_its_secrets() {
        let plain = "2026-12-22T09:00:00Z INFO GET /api/doors 200 in 12ms";
        assert_eq!(scrub_text(plain), plain);
        assert_eq!(
            scrub_text("call with Authorization: Bearer abcdefghijklmnopqrstuv ok"),
            "call with Authorization: Bearer (hidden) ok"
        );
        assert_eq!(
            scrub_text("login user=ann password=hunter2 done"),
            "login user=ann password=(hidden) done"
        );
        assert_eq!(
            scrub_text(r#"{"user":"ann", "api_key":"k-123"}"#),
            r#"{"user":"ann", "api_key":(hidden)"#
        );
        assert_eq!(
            scrub_text("key AKIAABCDEFGHIJKLMNOP used"),
            "key (hidden) used"
        );
        assert_eq!(
            scrub_text("token ghp_abcdefghijklmnop1234"),
            "token (hidden)"
        );
    }

    #[test]
    fn setting_changes_show_old_and_new_but_no_secret() {
        let now = json!({ "app": { "zoom": 1.0 }, "x": { "api_token": "old-one" } });
        let long = "opus ".repeat(60);
        let patch = json!({
            "app": { "zoom": 1.2, "note": long, "a\nb": true },
            "ui": {},
            "x": { "api_token": { "deep": "hunter2" }, "url": "https://me:hunter2@example.com",
                "cmd": "run password=hunter2", "list": ["ghp_0123456789abcdef"] },
        });
        let got = setting_changes(&now, &patch);
        assert!(got.contains(&"app.zoom: 1.0 -> 1.2".to_owned()), "{got:?}");
        assert!(
            got.contains(&"app.a b: not set -> true".to_owned()),
            "{got:?}"
        );
        assert!(got.contains(&"ui: no change".to_owned()), "{got:?}");
        assert!(got.contains(&"x.api_token.deep: not set -> (hidden)".to_owned()));
        let all = got.join("\n");
        assert!(all.contains("(302 characters)"), "{all}");
        assert!(!all.contains("hunter2") && !all.contains("ghp_"), "{all}");
        assert_eq!(got.len(), 8, "{got:?}");
    }

    #[test]
    fn scrub_hides_secrets_and_cuts_long_text() {
        let long = "x".repeat(PAYLOAD_TEXT_MAX + 1);
        let p = json!({
            "key": "github.token",
            "value": "abc",
            "nested": {"api_token": "t", "Password": "p", "title": "fine"},
            "list": ["ghp_0123456789abcdef", "ok"],
            "body": long,
        });
        assert_eq!(
            scrub_payload(&p),
            json!({
                "key": "github.token",
                "value": "(hidden)",
                "nested": {"api_token": "(hidden)", "Password": "(hidden)", "title": "fine"},
                "list": ["(hidden)", "ok"],
                "body": format!("({} chars)", PAYLOAD_TEXT_MAX + 1),
            })
        );
    }

    #[test]
    fn a_token_anywhere_in_a_string_is_hidden() {
        for secret in [
            "curl -H 'Authorization: Bearer abcdefghijklmnop0123' https://api.example.com",
            "git push https://x:ghp_0123456789abcdefghij@github.com/o/r",
            "export KEY=sk-ant-api03-abcdefgh",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            // Azure DevOps PAT, AWS key id, JWT (security review 2026-12-21).
            "git clone https://u:abcdefghijklmnopqrstuvwxyz234567abcdefghijklmnopqrst@dev.azure.com/o",
            "AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE",
            "key ASIAY34FZKBOKMUTVV7A here",
            "Authorization: eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl.",
        ] {
            assert_eq!(scrub_payload(&json!(secret)), json!("(hidden)"), "{secret}");
        }
        for fine in [
            "task-123 is done",
            "Basic setup of the desk-top",
            "ask-me later",
            // A 64-char hex hash, a short AKIA word, an eyJ word with no dots.
            "sha 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
            "AKIA is a prefix",
            "eyJhbGciOiJIUzI1NiJ9",
        ] {
            assert_eq!(scrub_payload(&json!(fine)), json!(fine), "{fine}");
        }
    }

    #[test]
    fn changed_keys_lists_leaves_only() {
        let patch = json!({"app": {"theme": "dark", "zoom": 1.1}, "agents": []});
        assert_eq!(changed_keys(&patch), ["agents", "app.theme", "app.zoom"]);
    }

    #[test]
    fn filter_matches_actor_kind_and_time() {
        let at = chrono::Utc::now();
        let a = ActionRecord {
            id: 0,
            at,
            actor: Actor::Me,
            kind: ActionKind::TaskMove,
            name: "task.move".into(),
            target: None,
            error: None,
            payload: json!(null),
        };
        let f = |j: serde_json::Value| serde_json::from_value::<ActionFilter>(j).unwrap();
        assert!(f(json!({"actor": "me", "kind": "task_move"})).matches(&a));
        assert!(!f(json!({"actor": "agent"})).matches(&a));
        assert!(!f(json!({"since": at + chrono::Duration::seconds(1)})).matches(&a));
        assert_eq!(f(json!({})).limit, 1000);
    }
}
