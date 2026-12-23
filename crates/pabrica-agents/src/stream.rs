//! Parses `claude` stream-json lines into `AgentEvent`s. Owned by stream S6.
//!
//! Wire shapes were checked against Claude Code 2.1.348 and the Agent SDK docs. The recorded
//! sessions in `tests/fixtures/` are real output.

use std::collections::HashMap;

use pabrica_core::{ClaudeLimits, LimitStatus, LimitWindow, ModelUsage, UsageTokens};
use serde_json::{Value, json};

use crate::driver::AgentEvent;

/// The tool Claude uses to ask the human a question.
pub const ASK_USER_TOOL: &str = "AskUserQuestion";

/// One stdout line, typed. Kinds pabrica does not use become `Other`.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamMessage {
    Init {
        session_id: String,
        model: String,
    },
    Assistant {
        session_id: Option<String>,
        /// Set for messages from a subagent.
        parent_tool_use_id: Option<String>,
        blocks: Vec<AssistantBlock>,
        usage: Option<TokenUsage>,
    },
    CanUseTool {
        request_id: String,
        tool: String,
        input: Value,
    },
    /// The reply to a control request we sent.
    ControlResponse {
        request_id: String,
        error: Option<String>,
    },
    Result(TurnResult),
    /// A `rate_limit_event`: only the windows it reported are set.
    RateLimit(ClaudeLimits),
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AssistantBlock {
    Text(String),
    ToolUse { name: String, input: Value },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub input: u64,
    pub cache_creation: u64,
    pub cache_read: u64,
    pub output: u64,
}

impl TokenUsage {
    /// Tokens the model saw on this call, which is the live context size.
    pub fn context_tokens(&self) -> u64 {
        self.input + self.cache_creation + self.cache_read + self.output
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TurnResult {
    pub session_id: Option<String>,
    pub is_error: bool,
    pub text: String,
    /// Cumulative for the session, as the CLI reports it.
    pub cost_usd: f64,
    pub context_window: Option<u64>,
    /// `modelUsage`: cumulative for the session, per model.
    pub model_usage: Vec<ModelUsage>,
    /// `model_usage_since_last_result`: this turn only, when the CLI sends it.
    pub turn_model_usage: Option<Vec<ModelUsage>>,
}

#[derive(Debug, thiserror::Error)]
#[error("bad stream-json line: {0}")]
pub struct StreamError(#[from] serde_json::Error);

/// Parses one stdout line. Unknown kinds are `Other`; only malformed JSON is an error.
pub fn parse_line(line: &str) -> Result<StreamMessage, StreamError> {
    let v: Value = serde_json::from_str(line)?;
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    Ok(match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "system" if v.get("subtype").and_then(Value::as_str) == Some("init") => {
            StreamMessage::Init {
                session_id: s(&v, "session_id").unwrap_or_default(),
                model: s(&v, "model").unwrap_or_default(),
            }
        }
        "assistant" => {
            let msg = v.get("message").unwrap_or(&Value::Null);
            let blocks = msg
                .get("content")
                .and_then(Value::as_array)
                .map(|c| c.iter().filter_map(parse_block).collect())
                .unwrap_or_default();
            StreamMessage::Assistant {
                session_id: s(&v, "session_id"),
                parent_tool_use_id: s(&v, "parent_tool_use_id"),
                blocks,
                usage: msg.get("usage").map(parse_usage),
            }
        }
        "control_request" => {
            let req = v.get("request").unwrap_or(&Value::Null);
            match req.get("subtype").and_then(Value::as_str) {
                Some("can_use_tool") => StreamMessage::CanUseTool {
                    request_id: s(&v, "request_id").unwrap_or_default(),
                    tool: s(req, "tool_name").unwrap_or_default(),
                    input: req.get("input").cloned().unwrap_or(Value::Null),
                },
                _ => StreamMessage::Other,
            }
        }
        "control_response" => {
            let resp = v.get("response").unwrap_or(&Value::Null);
            StreamMessage::ControlResponse {
                request_id: s(resp, "request_id").unwrap_or_default(),
                error: (resp.get("subtype").and_then(Value::as_str) == Some("error"))
                    .then(|| s(resp, "error").unwrap_or_else(|| "unknown error".into())),
            }
        }
        "result" => StreamMessage::Result(TurnResult {
            session_id: s(&v, "session_id"),
            is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            text: s(&v, "result").unwrap_or_default(),
            cost_usd: v
                .get("total_cost_usd")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            context_window: v
                .get("modelUsage")
                .and_then(Value::as_object)
                .and_then(|m| {
                    m.values()
                        .filter_map(|u| u.get("contextWindow").and_then(Value::as_u64))
                        .max()
                }),
            model_usage: v
                .get("modelUsage")
                .map(parse_model_usage)
                .unwrap_or_default(),
            turn_model_usage: v
                .get("model_usage_since_last_result")
                .map(parse_model_usage),
        }),
        "rate_limit_event" => StreamMessage::RateLimit(parse_rate_limit(
            v.get("rate_limit_info").unwrap_or(&Value::Null),
        )),
        _ => StreamMessage::Other,
    })
}

/// `rate_limit_info`: the window named by `rateLimitType`, plus any in `unifiedWindows`.
fn parse_rate_limit(info: &Value) -> ClaudeLimits {
    let window = |w: &Value, status| LimitWindow {
        used_pct: w
            .get("utilization")
            .and_then(Value::as_f64)
            .map(LimitWindow::pct_of),
        resets_at: w
            .get("resetsAt")
            .and_then(Value::as_i64)
            .and_then(|s| chrono::DateTime::from_timestamp(s, 0)),
        status,
    };
    let status = match info.get("status").and_then(Value::as_str) {
        Some("allowed_warning") => LimitStatus::AllowedWarning,
        Some("rejected") => LimitStatus::Rejected,
        _ => LimitStatus::Allowed,
    };
    let mut out = ClaudeLimits::default();
    match info.get("rateLimitType").and_then(Value::as_str) {
        Some("five_hour") => out.five_hour = Some(window(info, status)),
        Some("seven_day") => out.seven_day = Some(window(info, status)),
        _ => {}
    }
    let unified = info.get("unifiedWindows");
    for (kind, w) in [
        ("five_hour", &mut out.five_hour),
        ("seven_day", &mut out.seven_day),
    ] {
        let Some(u) = unified.and_then(|u| u.get(kind)) else {
            continue;
        };
        let from = window(u, LimitStatus::Allowed);
        match w {
            Some(w) => {
                w.used_pct = w.used_pct.or(from.used_pct);
                w.resets_at = w.resets_at.or(from.resets_at);
            }
            None => *w = Some(from),
        }
    }
    out
}

fn parse_block(b: &Value) -> Option<AssistantBlock> {
    match b.get("type").and_then(Value::as_str)? {
        "text" => Some(AssistantBlock::Text(b.get("text")?.as_str()?.to_owned())),
        "tool_use" => Some(AssistantBlock::ToolUse {
            name: b.get("name")?.as_str()?.to_owned(),
            input: b.get("input").cloned().unwrap_or(Value::Null),
        }),
        _ => None,
    }
}

/// A `modelUsage`-shaped map: model name to camelCase token counts and `costUSD`.
fn parse_model_usage(m: &Value) -> Vec<ModelUsage> {
    let Some(m) = m.as_object() else {
        return Vec::new();
    };
    m.iter()
        .map(|(model, u)| {
            let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
            ModelUsage {
                model: model.clone(),
                tokens: UsageTokens {
                    input: n("inputTokens"),
                    output: n("outputTokens"),
                    cache_read: n("cacheReadInputTokens"),
                    cache_creation: n("cacheCreationInputTokens"),
                },
                cost_usd: u.get("costUSD").and_then(Value::as_f64).unwrap_or(0.0),
            }
        })
        .collect()
}

fn parse_usage(u: &Value) -> TokenUsage {
    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
    TokenUsage {
        input: n("input_tokens"),
        cache_creation: n("cache_creation_input_tokens"),
        cache_read: n("cache_read_input_tokens"),
        output: n("output_tokens"),
    }
}

/// One line for a card: the command, file or pattern a tool works on.
pub fn tool_summary(name: &str, input: &Value) -> String {
    const KEYS: [&str; 6] = [
        "command",
        "file_path",
        "pattern",
        "url",
        "description",
        "prompt",
    ];
    let detail = KEYS
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str))
        .map(str::to_owned)
        .unwrap_or_else(|| input.to_string());
    let line = detail.lines().next().unwrap_or("");
    let short: String = line.chars().take(120).collect();
    if short.len() < line.len() {
        format!("{name}: {short}...")
    } else {
        format!("{name}: {short}")
    }
}

/// The question text of an `AskUserQuestion` input.
pub fn question_text(input: &Value) -> String {
    input
        .get("questions")
        .and_then(Value::as_array)
        .map(|qs| {
            qs.iter()
                .filter_map(|q| q.get("question").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// The last cumulative `modelUsage` per Claude session id, kept across processes so a
/// `--resume`d session counts only new usage. The app keeps it in the store, so a restart does too.
pub trait UsageBaselines: Send + Sync + std::fmt::Debug {
    fn get(&self, claude_session: &str) -> Option<Vec<ModelUsage>>;
    fn put(&self, claude_session: &str, totals: &[ModelUsage]);
}

/// Baselines in memory only, lost on restart. The default.
#[derive(Debug, Default)]
pub struct MemoryBaselines(std::sync::Mutex<HashMap<String, Vec<ModelUsage>>>);

impl MemoryBaselines {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<String, Vec<ModelUsage>>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl UsageBaselines for MemoryBaselines {
    fn get(&self, claude_session: &str) -> Option<Vec<ModelUsage>> {
        self.map().get(claude_session).cloned()
    }

    fn put(&self, claude_session: &str, totals: &[ModelUsage]) {
        self.map()
            .insert(claude_session.to_owned(), totals.to_vec());
    }
}

static MEMORY_BASELINES: std::sync::LazyLock<MemoryBaselines> =
    std::sync::LazyLock::new(Default::default);

/// Turns parsed messages into `AgentEvent`s and remembers what a reply needs.
#[derive(Debug, Default)]
pub struct StreamState {
    started: bool,
    last_text: String,
    context_tokens: u64,
    context_limit: u64,
    cost_usd: f64,
    /// Open permission requests and questions: request id to tool input.
    pending: HashMap<String, Value>,
    /// Cumulative `modelUsage` at the last result, to work out a turn when the CLI sends
    /// no per-turn numbers.
    seen_usage: HashMap<String, ModelUsage>,
    /// Where totals live between processes; `None` uses [`MemoryBaselines`].
    baselines: Option<std::sync::Arc<dyn UsageBaselines>>,
    /// The Claude session the totals in `seen_usage` belong to.
    usage_session: Option<String>,
}

impl StreamState {
    pub fn with_baselines(baselines: Option<std::sync::Arc<dyn UsageBaselines>>) -> Self {
        Self {
            baselines,
            ..Self::default()
        }
    }

    pub fn apply(&mut self, msg: StreamMessage) -> Vec<AgentEvent> {
        let mut out = Vec::new();
        match msg {
            StreamMessage::Init { session_id, .. } => self.start(Some(session_id), &mut out),
            StreamMessage::Assistant {
                session_id,
                parent_tool_use_id,
                blocks,
                usage,
            } => {
                // The id must reach the engine before any assistant output.
                self.start(session_id, &mut out);
                if parent_tool_use_id.is_some() {
                    return out;
                }
                for b in blocks {
                    match b {
                        AssistantBlock::Text(t) if !t.trim().is_empty() => {
                            self.last_text.clone_from(&t);
                            out.push(AgentEvent::AssistantText(t));
                        }
                        AssistantBlock::Text(_) => {}
                        AssistantBlock::ToolUse { name, input } => out.push(AgentEvent::ToolUse {
                            summary: tool_summary(&name, &input),
                            name,
                        }),
                    }
                }
                if let Some(u) = usage {
                    self.context_tokens = u.context_tokens();
                    if self.context_limit > 0 {
                        out.push(self.usage());
                    }
                }
            }
            StreamMessage::CanUseTool {
                request_id,
                tool,
                input,
            } => {
                self.pending.insert(request_id.clone(), input.clone());
                out.push(if tool == ASK_USER_TOOL {
                    AgentEvent::Question {
                        request_id,
                        text: question_text(&input),
                        input,
                    }
                } else {
                    AgentEvent::PermissionRequest {
                        request_id,
                        tool,
                        input,
                    }
                });
            }
            StreamMessage::ControlResponse {
                request_id,
                error: Some(e),
            } => {
                tracing::warn!(request_id, error = e, "claude rejected a control request");
            }
            StreamMessage::Result(r) => {
                // A `--resume` that finds no session answers with an error and an id of nothing.
                self.start(r.session_id.filter(|_| !r.is_error), &mut out);
                self.cost_usd = r.cost_usd;
                if let Some(w) = r.context_window {
                    self.context_limit = w;
                }
                out.push(self.usage());
                let last_text = if r.text.is_empty() {
                    std::mem::take(&mut self.last_text)
                } else {
                    r.text
                };
                self.last_text.clear();
                out.push(AgentEvent::TurnEnded {
                    is_error: r.is_error,
                    last_text,
                });
            }
            StreamMessage::ControlResponse { .. }
            | StreamMessage::RateLimit(_)
            | StreamMessage::Other => {}
        }
        out
    }

    /// What each model used in the turn `r` ends: the CLI's per-turn numbers, else the
    /// growth of its cumulative ones since the last result. Models with no use are left out.
    pub fn turn_usage(&mut self, r: &TurnResult) -> Vec<ModelUsage> {
        // A `--resume`d process starts from the totals the CLI last saved for that Claude session (review 2, finding 9).
        if self.seen_usage.is_empty()
            && let Some(prev) = r
                .session_id
                .as_deref()
                .and_then(|id| self.baselines().get(id))
        {
            self.seen_usage = prev.into_iter().map(|u| (u.model.clone(), u)).collect();
        }
        let turn: Vec<ModelUsage> = match &r.turn_model_usage {
            Some(t) => t.clone(),
            None => r
                .model_usage
                .iter()
                .map(|u| match self.seen_usage.get(&u.model) {
                    // Totals that went down mean the CLI started counting again.
                    Some(prev)
                        if u.cost_usd >= prev.cost_usd && u.tokens.output >= prev.tokens.output =>
                    {
                        ModelUsage {
                            model: u.model.clone(),
                            tokens: u.tokens.since(&prev.tokens),
                            cost_usd: (u.cost_usd - prev.cost_usd).max(0.0),
                        }
                    }
                    _ => u.clone(),
                })
                .collect(),
        };
        for u in &r.model_usage {
            self.seen_usage.insert(u.model.clone(), u.clone());
        }
        if r.session_id.is_some() {
            self.usage_session.clone_from(&r.session_id);
        }
        turn.into_iter()
            .filter(|u| u.tokens.total() > 0 || u.cost_usd > 0.0)
            .collect()
    }

    /// Call when the process exited on its own. Only then does the CLI save its totals, so only
    /// then does a `--resume` start from them; a killed process's resume starts from the last save.
    pub fn exited_cleanly(&self) {
        let Some(id) = &self.usage_session else {
            return;
        };
        let mut totals: Vec<ModelUsage> = self.seen_usage.values().cloned().collect();
        totals.sort_by(|a, b| a.model.cmp(&b.model));
        self.baselines().put(id, &totals);
    }

    fn baselines(&self) -> &dyn UsageBaselines {
        match &self.baselines {
            Some(b) => b.as_ref(),
            None => &*MEMORY_BASELINES,
        }
    }

    /// Takes the input of an open request so the reply can echo it.
    pub fn take_pending(&mut self, request_id: &str) -> Option<Value> {
        self.pending.remove(request_id)
    }

    fn start(&mut self, session_id: Option<String>, out: &mut Vec<AgentEvent>) {
        if let Some(id) = session_id.filter(|id| !self.started && !id.is_empty()) {
            self.started = true;
            out.push(AgentEvent::Started {
                claude_session_id: id,
            });
        }
    }

    fn usage(&self) -> AgentEvent {
        AgentEvent::Usage {
            context_tokens: self.context_tokens,
            context_limit: self.context_limit,
            cost_usd: self.cost_usd,
        }
    }
}

/// Lines pabrica writes to the CLI's stdin.
pub mod outgoing {
    use super::*;

    pub fn initialize(request_id: &str) -> String {
        control_request(request_id, json!({ "subtype": "initialize" }))
    }

    pub fn interrupt(request_id: &str) -> String {
        control_request(request_id, json!({ "subtype": "interrupt" }))
    }

    pub fn user_message(text: &str) -> String {
        json!({
            "type": "user",
            "message": { "role": "user", "content": text },
            "parent_tool_use_id": null,
            "session_id": "",
        })
        .to_string()
    }

    /// Allow runs the tool with its original input; deny tells Claude why.
    pub fn permission_reply(
        request_id: &str,
        allow: bool,
        note: Option<&str>,
        input: Value,
    ) -> String {
        let decision = if allow {
            json!({ "behavior": "allow", "updatedInput": input })
        } else {
            json!({
                "behavior": "deny",
                "message": note.unwrap_or("The human denied this tool call."),
            })
        };
        control_response(request_id, decision)
    }

    /// Answers every question in an `AskUserQuestion` call with the human's text.
    pub fn answer(request_id: &str, input: Value, text: &str) -> String {
        let questions = input.get("questions").cloned().unwrap_or(json!([]));
        let answers: serde_json::Map<String, Value> = questions
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|q| q.get("question").and_then(Value::as_str))
            .map(|q| (q.to_owned(), Value::String(text.to_owned())))
            .collect();
        control_response(
            request_id,
            json!({
                "behavior": "allow",
                "updatedInput": { "questions": questions, "answers": answers, "response": text },
            }),
        )
    }

    fn control_request(request_id: &str, request: Value) -> String {
        json!({ "type": "control_request", "request_id": request_id, "request": request })
            .to_string()
    }

    fn control_response(request_id: &str, response: Value) -> String {
        json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": request_id, "response": response },
        })
        .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASH_TURN: &str = include_str!("../tests/fixtures/opus_bash_turn.ndjson");
    const PERMISSION_TURN: &str = include_str!("../tests/fixtures/opus_permission_turn.ndjson");

    fn replay(text: &str) -> Vec<AgentEvent> {
        let mut st = StreamState::default();
        text.lines()
            .filter(|l| !l.trim().is_empty())
            .flat_map(|l| st.apply(parse_line(l).unwrap()))
            .collect()
    }

    #[test]
    fn recorded_rate_limit_event_names_its_window() {
        let l = BASH_TURN
            .lines()
            .find_map(|l| match parse_line(l).ok()? {
                StreamMessage::RateLimit(l) => Some(l),
                _ => None,
            })
            .unwrap();
        assert_eq!(l.seven_day, None);
        assert_eq!(
            l.five_hour,
            Some(LimitWindow {
                used_pct: None,
                resets_at: None,
                status: LimitStatus::Allowed,
            })
        );
    }

    #[test]
    fn rate_limit_reads_utilization_and_unified_windows() {
        let line = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","rateLimitType":"seven_day","utilization":0.84,"resetsAt":1781600000,"unifiedWindows":{"five_hour":{"utilization":0.5,"resetsAt":1781500000},"seven_day":{"utilization":0.1},"overage":{"utilization":1}}}}"#;
        let StreamMessage::RateLimit(l) = parse_line(line).unwrap() else {
            panic!("not a rate limit");
        };
        let week = l.seven_day.unwrap();
        assert_eq!(week.used_pct, Some(84));
        assert_eq!(week.status, LimitStatus::AllowedWarning);
        assert_eq!(week.resets_at.map(|t| t.timestamp()), Some(1781600000));
        let five = l.five_hour.unwrap();
        assert_eq!(
            (five.used_pct, five.status),
            (Some(50), LimitStatus::Allowed)
        );
        let odd = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"overage"}}"#;
        assert_eq!(
            parse_line(odd).unwrap(),
            StreamMessage::RateLimit(ClaudeLimits::default())
        );
    }

    #[test]
    fn a_resume_that_finds_no_session_has_not_started() {
        let line = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"new","errors":["No conversation found with session ID: old"]}"#;
        let ev = StreamState::default().apply(parse_line(line).unwrap());
        let started = |e: &AgentEvent| matches!(e, AgentEvent::Started { .. });
        assert!(!ev.iter().any(started), "{ev:?}");
        assert!(matches!(
            ev.last(),
            Some(AgentEvent::TurnEnded { is_error: true, .. })
        ));
    }

    #[test]
    fn recorded_bash_turn() {
        let ev = replay(BASH_TURN);
        assert_eq!(
            ev[0],
            AgentEvent::Started {
                claude_session_id: "96f7ca68-752e-42a8-b576-4c5f77a426ce".into()
            }
        );
        assert_eq!(
            ev[1],
            AgentEvent::ToolUse {
                name: "Bash".into(),
                summary: "Bash: echo pabrica".into()
            }
        );
        assert_eq!(ev[2], AgentEvent::AssistantText("ok".into()));
        assert_eq!(
            ev[3],
            AgentEvent::Usage {
                context_tokens: 2 + 2836 + 31468 + 4,
                context_limit: 1_000_000,
                cost_usd: 0.1295206,
            }
        );
        assert_eq!(
            ev[4],
            AgentEvent::TurnEnded {
                is_error: false,
                last_text: "ok".into()
            }
        );
        assert_eq!(ev.len(), 5);
    }

    #[test]
    fn recorded_permission_turn() {
        let ev = replay(PERMISSION_TURN);
        let req = ev
            .iter()
            .find_map(|e| match e {
                AgentEvent::PermissionRequest {
                    request_id,
                    tool,
                    input,
                } => Some((request_id.clone(), tool.clone(), input.clone())),
                _ => None,
            })
            .unwrap();
        assert_eq!(req.0, "92bc0f29-7687-4165-9ba2-811a9558734c");
        assert_eq!(req.1, "Write");
        assert_eq!(req.2["content"], "hi");
        assert!(matches!(
            ev.last(),
            Some(AgentEvent::TurnEnded {
                is_error: false,
                ..
            })
        ));
    }

    fn result_of(text: &str) -> TurnResult {
        text.lines()
            .find_map(|l| match parse_line(l).ok()? {
                StreamMessage::Result(r) => Some(r),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn recorded_results_carry_usage_per_model() {
        let r = result_of(BASH_TURN);
        let want = ModelUsage {
            model: "claude-opus-5-5".into(),
            tokens: UsageTokens {
                input: 4,
                output: 81,
                cache_read: 51063,
                cache_creation: 14709,
            },
            cost_usd: 0.1295206,
        };
        assert_eq!(r.model_usage, vec![want.clone()]);
        assert_eq!(r.turn_model_usage, Some(vec![want.clone()]));
        assert_eq!(StreamState::default().turn_usage(&r), vec![want]);

        let p = result_of(PERMISSION_TURN);
        let u = &StreamState::default().turn_usage(&p)[0];
        assert_eq!(u.tokens.output, 122);
        assert_eq!(u.tokens.cache_creation, 14822);
        assert_eq!(u.cost_usd, 0.1312452);
    }

    #[test]
    fn without_per_turn_numbers_a_turn_is_the_growth() {
        let mut first = result_of(BASH_TURN);
        first.turn_model_usage = None;
        first.session_id = Some("growth-test".into());
        let mut second = first.clone();
        second.model_usage[0].tokens.output += 19;
        second.model_usage[0].tokens.input += 6;
        second.model_usage[0].cost_usd += 0.25;
        second.model_usage.push(ModelUsage {
            model: "claude-fable-5".into(),
            tokens: UsageTokens {
                input: 3,
                ..Default::default()
            },
            cost_usd: 0.01,
        });
        let mut st = StreamState::default();
        assert_eq!(st.turn_usage(&first)[0].tokens.output, 81);
        let turn = st.turn_usage(&second);
        assert_eq!(turn.len(), 2);
        assert_eq!(turn[0].tokens.output, 19);
        assert_eq!(turn[0].tokens.input, 6);
        assert_eq!(turn[0].tokens.cache_read, 0);
        assert!((turn[0].cost_usd - 0.25).abs() < 1e-9);
        assert_eq!(turn[1].model, "claude-fable-5");
        // Nothing new: no usage for the turn.
        assert!(st.turn_usage(&second).is_empty());
    }

    #[test]
    fn a_resumed_session_counts_only_new_usage() {
        let mut first = result_of(BASH_TURN);
        first.turn_model_usage = None;
        first.session_id = Some("resume-baseline-test".into());
        let mut second = first.clone();
        second.model_usage[0].tokens.output += 7;
        second.model_usage[0].cost_usd += 0.5;
        let saved: std::sync::Arc<dyn UsageBaselines> =
            std::sync::Arc::new(MemoryBaselines::default());
        let process = || StreamState::with_baselines(Some(saved.clone()));
        let mut killed = process();
        assert_eq!(killed.turn_usage(&first)[0].tokens.output, 81);
        // A killed process saved nothing, so its resume counts from what the CLI last saved: here, nothing.
        assert_eq!(process().turn_usage(&first)[0].tokens.output, 81);
        let mut clean = process();
        clean.turn_usage(&first);
        clean.exited_cleanly();
        // A new process for the same Claude session, as after `--resume`.
        let turn = process().turn_usage(&second);
        assert_eq!(turn[0].tokens.output, 7);
        assert!((turn[0].cost_usd - 0.5).abs() < 1e-9);
        // If the CLI starts its totals again, the whole total is the turn.
        let mut reset = first.clone();
        reset.model_usage[0].tokens.output = 5;
        reset.model_usage[0].cost_usd = 0.01;
        assert_eq!(process().turn_usage(&reset)[0].tokens.output, 5);
    }

    #[test]
    fn every_recorded_line_parses() {
        for line in BASH_TURN.lines().chain(PERMISSION_TURN.lines()) {
            parse_line(line).unwrap();
        }
    }

    #[test]
    fn unknown_kinds_are_ignored() {
        let mut st = StreamState::default();
        for l in [
            r#"{"type":"stream_event","event":{}}"#,
            r#"{"type":"system","subtype":"compact_boundary"}"#,
            r#"{"type":"control_request","request_id":"x","request":{"subtype":"hook_callback"}}"#,
            r#"{}"#,
        ] {
            assert!(st.apply(parse_line(l).unwrap()).is_empty());
        }
        assert!(parse_line("not json").is_err());
    }

    #[test]
    fn session_id_comes_before_text_without_init() {
        let l = r#"{"type":"assistant","session_id":"s1","message":{"content":[{"type":"text","text":"hi"}]}}"#;
        let ev = StreamState::default().apply(parse_line(l).unwrap());
        assert_eq!(
            ev,
            vec![
                AgentEvent::Started {
                    claude_session_id: "s1".into()
                },
                AgentEvent::AssistantText("hi".into())
            ]
        );
    }

    #[test]
    fn ask_user_question_is_a_question() {
        let l = r#"{"type":"control_request","request_id":"q1","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which db?","header":"DB","options":[],"multiSelect":false}]}}}"#;
        let mut st = StreamState::default();
        let ev = st.apply(parse_line(l).unwrap());
        assert!(matches!(&ev[0], AgentEvent::Question { text, .. } if text == "Which db?"));
        let input = st.take_pending("q1").unwrap();
        let reply: Value = serde_json::from_str(&outgoing::answer("q1", input, "SQLite")).unwrap();
        assert_eq!(
            reply["response"]["response"]["updatedInput"]["answers"]["Which db?"],
            "SQLite"
        );
        assert_eq!(reply["response"]["request_id"], "q1");
    }

    #[test]
    fn subagent_usage_does_not_count() {
        let l = r#"{"type":"assistant","session_id":"s","parent_tool_use_id":"t","message":{"content":[{"type":"text","text":"sub"}],"usage":{"input_tokens":999}}}"#;
        let mut st = StreamState {
            context_limit: 1000,
            ..StreamState::default()
        };
        let ev = st.apply(parse_line(l).unwrap());
        assert_eq!(ev.len(), 1);
        assert_eq!(st.context_tokens, 0);
    }

    #[test]
    fn deny_and_allow_replies() {
        let deny: Value = serde_json::from_str(&outgoing::permission_reply(
            "r",
            false,
            Some("no"),
            json!({}),
        ))
        .unwrap();
        assert_eq!(deny["response"]["response"]["behavior"], "deny");
        assert_eq!(deny["response"]["response"]["message"], "no");
        let allow: Value =
            serde_json::from_str(&outgoing::permission_reply("r", true, None, json!({"a":1})))
                .unwrap();
        assert_eq!(allow["response"]["response"]["updatedInput"]["a"], 1);
    }

    #[test]
    fn long_tool_input_is_cut() {
        let s = tool_summary("Bash", &json!({ "command": "x".repeat(300) }));
        assert!(s.ends_with("...") && s.len() < 140);
    }
}
