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

/// An address without user name, query and fragment, as sign-in codes and passwords are in those.
pub fn bare_url(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.split(':').next().unwrap_or_default().to_owned();
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.rsplit('@').next().unwrap_or(host);
    format!("{scheme}://{host}/{path}")
}

/// [`bare_url`] for each address in a text. One typed by hand may have no scheme.
fn bare_urls(text: &str) -> String {
    let word = |w: &str| {
        if w.contains("://") || w.starts_with("data:") {
            return bare_url(w);
        }
        let w = w.split(['?', '#']).next().unwrap_or_default();
        w.rsplit('@').next().unwrap_or(w).to_owned()
    };
    text.split(' ').map(word).collect::<Vec<_>>().join(" ")
}

/// `text` with each `scheme://` address in it cut with [`bare_url`], also one in quotes.
fn with_bare_urls(text: &str) -> String {
    let ends = |c: char| c.is_whitespace() || "\"<>`".contains(c);
    (text.split_inclusive(ends))
        .map(|part| {
            let word = part.trim_end_matches(ends);
            match word.contains("://") {
                true => bare_url(word) + &part[word.len()..],
                false => part.to_owned(),
            }
        })
        .collect()
}

impl ActionRecord {
    /// Cuts the addresses in it. In a `web.*` line also those typed without a scheme.
    pub fn cut_urls(&mut self) {
        let web = self.name.starts_with("web.");
        let cut = |s: &mut String| {
            if web {
                *s = bare_urls(s);
            } else if s.contains("://") {
                *s = with_bare_urls(s);
            }
        };
        fn walk(v: &mut serde_json::Value, cut: &impl Fn(&mut String)) {
            match v {
                serde_json::Value::String(s) => cut(s),
                serde_json::Value::Array(a) => a.iter_mut().for_each(|v| walk(v, cut)),
                serde_json::Value::Object(o) => o.values_mut().for_each(|v| walk(v, cut)),
                _ => {}
            }
        }
        self.target.iter_mut().chain(&mut self.error).for_each(cut);
        walk(&mut self.payload, &cut);
    }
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
    scrub(params, PAYLOAD_TEXT_MAX)
}

fn scrub(params: &serde_json::Value, longest: usize) -> serde_json::Value {
    use serde_json::Value;
    match params {
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| {
                    let v = if secret_name(k) && !v.is_null() {
                        Value::from(REDACTED)
                    } else {
                        scrub(v, longest)
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(|v| scrub(v, longest)).collect()),
        Value::String(s) if secret_value(s) => Value::from(REDACTED),
        Value::String(s) if s.chars().count() > longest => {
            Value::from(format!("({} chars)", s.chars().count()))
        }
        Value::String(s) => Value::from(hide_logins(s)),
        v => v.clone(),
    }
}

/// A log line safe to show Claude: tokens, the word after `Bearer` or `Basic`, and the values of
/// secret-named `key=value` or `"key": "value"` pairs become `(hidden)`, and so do logins in URLs.
pub fn scrub_text(line: &str) -> String {
    let line = &hide_logins(line);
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

/// Longest value shown on a confirm. The dialog scrolls, so this is generous.
const SHOWN_MAX: usize = 2000;

/// `v` in full for a confirm: secrets hidden, characters that hide or reorder text spelled out.
fn shown_in_full(v: &serde_json::Value) -> String {
    spell_hidden(&scrub_text(&hide_logins(&scrub(v, usize::MAX).to_string())))
}

/// `text` with the characters that hide or reorder it spelled out. Lines and tabs are kept.
pub fn spell_hidden(text: &str) -> String {
    let odd = |c: char| {
        (c.is_control() && !matches!(c, '\n' | '\t'))
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{3164}' | '\u{e0000}'..='\u{e007f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    text.replace("\r\n", "\n")
        .chars()
        .map(|c| match odd(c) {
            true => c.escape_unicode().to_string(),
            false => c.to_string(),
        })
        .collect()
}

/// `https://user:password@host` without the login; the host still shows.
fn hide_logins(text: &str) -> String {
    let mut parts = text.split("://");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let ends = |c: char| c.is_whitespace() || matches!(c, '/' | '"' | '?' | '#');
        let end = part.find(ends).unwrap_or(part.len());
        out.push_str("://");
        match part[..end].rfind('@') {
            Some(at) => out.push_str(&format!("{REDACTED}{}", &part[at..])),
            None => out.push_str(part),
        }
    }
    out
}

/// `text` from character `from`, saying so where either end is cut.
fn cut(text: &str, from: usize) -> String {
    let total = text.chars().count();
    let left = total.saturating_sub(from + SHOWN_MAX);
    let mut out: String = text.chars().skip(from).take(SHOWN_MAX).collect();
    if from > 0 {
        out = format!("(first {from} characters are the same) {out}");
    }
    if left > 0 {
        out.push_str(&format!(" (CUT: {left} more characters are not shown)"));
    }
    out
}

/// A command's params for a confirm.
pub fn shown_params(params: &serde_json::Value) -> String {
    cut(&shown_in_full(params), 0)
}

/// What `patch` changes, for the human to approve: `app.zoom: 1.0 -> 1.2`, and for a list one
/// line per entry added or removed. Every key is named and every cut says so, so nothing hides.
pub fn setting_changes(current: &serde_json::Value, patch: &serde_json::Value) -> Vec<String> {
    use serde_json::Value;
    /// Entries of `a` that `b` does not have, counting repeats.
    fn missing<'a>(a: &'a [Value], b: &[Value]) -> Vec<&'a Value> {
        let mut b: Vec<&Value> = b.iter().collect();
        a.iter()
            .filter(|v| match b.iter().position(|x| x == v) {
                Some(i) => {
                    b.swap_remove(i);
                    false
                }
                None => true,
            })
            .collect()
    }
    fn leaf(path: &str, old: &Value, new: &Value, hide: bool) -> Vec<String> {
        let shown = |v: &Value| match v {
            Value::Null => "not set".to_owned(),
            _ if hide => REDACTED.to_owned(),
            v => shown_in_full(v),
        };
        if old == new {
            return vec![format!("{path}: no change")];
        }
        let before = match old {
            Value::Null => Some(&[][..]),
            old => old.as_array().map(Vec::as_slice),
        };
        if let (Some(before), Some(after)) = (before, new.as_array())
            && !(after.is_empty() && old.is_null())
        {
            let line = |what: &str, v: &Value| format!("{path}: {what} {}", cut(&shown(v), 0));
            let mut out: Vec<String> = (missing(after, before).into_iter())
                .map(|v| line("added", v))
                .collect();
            out.extend(
                missing(before, after)
                    .into_iter()
                    .map(|v| line("removed", v)),
            );
            if out.is_empty() {
                out.push(line("same entries in a new order", new));
            }
            return out;
        }
        let (a, b) = (shown(old), shown(new));
        let long = a.chars().count().max(b.chars().count()) > SHOWN_MAX;
        let same = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
        // A little before the first difference, so it can be placed.
        let from = if long && !old.is_null() {
            same.saturating_sub(40)
        } else {
            0
        };
        vec![format!("{path}: {} -> {}", cut(&a, from), cut(&b, from))]
    }
    fn walk(path: &str, old: &Value, new: &Value, hide: bool, out: &mut Vec<String>) {
        match new.as_object() {
            Some(o) if !o.is_empty() => {
                for (k, v) in o {
                    let quoted = shown_in_full(&Value::from(k.as_str()));
                    let name = quoted.trim_matches('"');
                    let p = if path.is_empty() {
                        name.to_owned()
                    } else {
                        format!("{path}.{name}")
                    };
                    let old = old.get(k).unwrap_or(&Value::Null);
                    walk(&p, old, v, hide || secret_name(k), out);
                }
            }
            // A merge patch with an empty object changes nothing in an object.
            Some(_) if old.is_object() => out.push(format!("{path}: no change")),
            _ => out.extend(leaf(path, old, new, hide)),
        }
    }
    let mut out = Vec::new();
    walk("", current, patch, false, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_address_loses_its_secrets_and_other_words_do_not_change() {
        for (url, want) in [
            (
                "https://me:pw@a.example/cb/x?code=s3cret&b=1#t=s3cret",
                "https://a.example/cb/x",
            ),
            ("https://a.example?sig=s3cret", "https://a.example/"),
            ("https://a.example/#s3cret", "https://a.example/"),
            ("data:text/html,s3cret", "data"),
        ] {
            assert_eq!(bare_url(url), want);
            assert_eq!(bare_urls(url), want);
        }
        let said = r#"image.get: 403 for https://a.example/x.png?sig=a,(s3cret) {"at":"s3://b/k?v=s3cret"} ok?"#;
        let want = r#"image.get: 403 for https://a.example/x.png {"at":"s3://b/k"} ok?"#;
        assert_eq!(with_bare_urls(said), want);
        assert_eq!(bare_urls("me:pw@a.example/cb?code=s3cret"), "a.example/cb");
        let error = "WebView2 error: code 0x8007";
        assert_eq!(bare_urls(error), error);
        assert_eq!(
            bare_urls("no page at https://a.example/x?k=s3cret now"),
            "no page at https://a.example/x now"
        );
    }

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
    fn a_login_in_a_url_is_hidden_in_the_log_and_its_host_is_kept() {
        for (text, shown) in [
            (
                "git clone https://me:hunter2@tfs.example.com/a/b.git done",
                "git clone https://(hidden)@tfs.example.com/a/b.git done",
            ),
            (
                "https://hunter2@example.com",
                "https://(hidden)@example.com",
            ),
            (
                "see https://example.com\nwrite to me@example.com",
                "see https://example.com\nwrite to me@example.com",
            ),
            ("https://example.com/@me/a", "https://example.com/@me/a"),
        ] {
            assert_eq!(scrub_text(text), shown);
            let v = scrub_payload(&json!({ "input": { "command": text } }));
            assert_eq!(v["input"]["command"], shown);
        }
    }

    #[test]
    fn setting_changes_show_old_and_new_but_no_secret() {
        let now =
            json!({ "app": { "zoom": 1.0 }, "ui": { "a": 1 }, "x": { "api_token": "old-one" } });
        let patch = json!({
            "app": { "zoom": 1.2, "a\nb": true, "zoo\u{202e}m": 1 },
            "ui": {},
            "x": { "api_token": { "deep": "hunter2" }, "url": "https://me:hunter2@example.com/a@b",
                "cmd": "run password=hunter2", "list": ["ghp_0123456789abcdef"] },
        });
        let got = setting_changes(&now, &patch);
        for want in [
            "app.zoom: 1.0 -> 1.2",
            r"app.a\nb: not set -> true",
            r"app.zoo\u{202e}m: not set -> 1",
            "ui: no change",
            "x.api_token.deep: not set -> (hidden)",
            r#"x.url: not set -> "https://(hidden)@example.com/a@b""#,
            r#"x.list: added "(hidden)""#,
        ] {
            assert!(got.iter().any(|g| g == want), "{want} in {got:#?}");
        }
        let all = got.join("\n");
        assert!(!all.contains("hunter2") && !all.contains("ghp_"), "{all}");
        assert_eq!(got.len(), 8, "{got:?}");
    }

    #[test]
    fn a_new_entry_in_a_long_list_is_shown_whole() {
        let tools: Vec<String> = (0..200).map(|i| format!("Bash(tool-{i}:*)")).collect();
        let now = json!({ "agents": { "allowed_tools": tools } });
        let with = |list: &[String]| json!({ "agents": { "allowed_tools": list } });
        let mut more = tools.clone();
        more.push("Bash(rm:*)".into());
        more.remove(3);
        assert_eq!(
            setting_changes(&now, &with(&more)),
            [
                r#"agents.allowed_tools: added "Bash(rm:*)""#,
                r#"agents.allowed_tools: removed "Bash(tool-3:*)""#,
            ]
        );
        // An entry already there counts again when it is added twice.
        let mut twice = tools.clone();
        twice.push(tools[0].clone());
        assert_eq!(setting_changes(&now, &with(&twice)).len(), 1);
        let mut turned = tools.clone();
        turned.reverse();
        let got = setting_changes(&now, &with(&turned));
        assert!(got[0].contains("same entries in a new order"), "{got:?}");
        assert!(got[0].contains("CUT:"), "{got:?}");
        assert_eq!(setting_changes(&json!({}), &with(&tools)).len(), 200);
        assert_eq!(
            setting_changes(&now, &with(&[])).len(),
            200,
            "every removed entry"
        );
    }

    #[test]
    fn long_text_starts_at_the_first_difference_and_a_cut_is_said() {
        let long = "words ".repeat(1000);
        let now = json!({ "prompt": long });
        let got = setting_changes(
            &now,
            &json!({ "prompt": format!("{long}and delete it all") }),
        );
        assert!(got[0].ends_with(r#"and delete it all""#), "{got:?}");
        assert!(got[0].contains("characters are the same)"), "{got:?}");
        let got = setting_changes(&json!({}), &json!({ "prompt": long }));
        assert!(
            got[0].ends_with("more characters are not shown)"),
            "{got:?}"
        );
        // Text past the log's limit still shows here.
        let half = "x".repeat(PAYLOAD_TEXT_MAX + 100);
        assert!(shown_params(&json!({ "text": half })).contains(&half));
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

#[cfg(test)]
mod hidden_tests {
    #[test]
    fn text_that_hides_or_reorders_is_spelled_out_and_lines_are_kept() {
        let shown = super::spell_hidden("a\u{202e}b\r\n\tc\rd\u{200b}");
        assert_eq!(shown, "a\\u{202e}b\n\tc\\u{d}d\\u{200b}");
    }
}
