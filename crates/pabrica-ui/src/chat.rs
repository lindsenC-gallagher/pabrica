//! The Ask Claude chat panel. Owned by stream S13. See `docs/specs/chat.md`.
//!
//! The shell opens [`ChatPanel`] in its side slot and calls [`ChatPanel::set_context`] whenever
//! the screen changes. Each message carries the screen as it is when you press Send.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ParentElement, Pixels, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::switch::Switch;
use gpui_component::text::TextView;
use gpui_component::{ActiveTheme, Disableable, IconName, Sizable, h_flex, v_flex};
use pabrica_core::{
    BoardFilter, Chat, ChatDeltaKind, ChatDetail, ChatId, ChatMessage, ChatRole, Command,
    EngineError, EngineHandle, EntityRef, Event, MessageId, NewRow, Page, PrRef, Proposal,
    ProposalState, Reply, RepoId, RowId, RowKind, ScreenContext, ToolCallState, ToolCallView,
    Topic, Topics,
};
use serde_json::Value;

use crate::detail::caret::{Motion, TextCursor, on_motions, words};
use crate::detail::one_line;
use crate::reading_cursor::Move;

/// What Copy puts on the clipboard for a message: its text, or none for notices and tool-only turns.
fn copy_text(m: &ChatMessage) -> Option<String> {
    (m.role != ChatRole::Notice && !m.text_md.trim().is_empty()).then(|| m.text_md.clone())
}
/// What the panel asks its host to do.
#[derive(Clone, Debug, PartialEq)]
pub enum ChatPanelEvent {
    Close,
    /// A turn ended: Claude answered or failed.
    Finished,
    /// Open an item Claude linked to.
    Open(EntityRef),
    /// "Create + new row" made this Prompt row: show it on the board.
    RowCreated(RowId),
}

/// Opens the chat about a PR or work item, and sends `prompt` in it when given.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = pabrica, no_json)]
pub struct AskAbout {
    pub target: EntityRef,
    pub prompt: Option<String>,
}

/// Opens the chat and asks `prompt` in a new conversation, as the Logs page's summary does.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = pabrica, no_json)]
pub struct AskText {
    pub prompt: String,
}

/// The key that sends the prompt off as a new Prompt row.
const CREATE_ROW_KEYS: &str = "ctrl-shift-enter";

/// Stops Claude's answer. Esc is the input's, so it cannot be Esc.
const STOP_KEYS: &str = "ctrl-.";

gpui::actions!(
    chat,
    [
        StopAnswer,
        Escape,
        StartTyping,
        PickLink,
        OpenLinkOutside,
        NextModel,
        NextEffort,
        SearchChats,
        AllowCall,
        DenyCall,
        PostDraft,
        PlainWords,
        RejectDraft,
        CopyMessage,
        ToggleContext
    ]
);

struct CreateRowBound;
impl gpui::Global for CreateRowBound {}

/// A Prompt row's title: the prompt's first non-blank line, cut to 60 characters.
pub fn prompt_title(text: &str) -> String {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty());
    short(first.unwrap_or_default(), 60)
}

/// The row "Create + new row" makes. Its body is the whole prompt plus the screen it was
/// asked about, so the planning agent sees both.
pub fn prompt_row(text: &str, context: Option<&ScreenContext>, repo: Option<RepoId>) -> NewRow {
    let mut row = NewRow::new(RowKind::Prompt, prompt_title(text));
    row.body_md = match context {
        Some(c) => format!(
            "{text}\n\n## Screen when asked\n\nShowing: {}\n\n{}",
            context_label(c),
            c.summary.trim()
        ),
        None => text.to_owned(),
    };
    row.repo = repo;
    row
}

/// The repo a Prompt row works in: the open row's or task's, else the first in config.
async fn prompt_repo(engine: &EngineHandle, context: Option<&ScreenContext>) -> Option<RepoId> {
    let shown = match context.and_then(|c| c.focus.as_ref()) {
        Some(EntityRef::Row(id)) => match engine.call(Command::RowGet { id: id.clone() }).await {
            Ok(Reply::Row(d)) => d.view.row.repo,
            _ => None,
        },
        Some(EntityRef::Task(id)) => match engine.call(Command::TaskGet { id: id.clone() }).await {
            Ok(Reply::Task(d)) => d.row.repo,
            _ => None,
        },
        _ => None,
    };
    if shown.is_some() {
        return shown;
    }
    match engine.call(Command::ConfigGet).await {
        Ok(Reply::Config(c)) => c
            .get("repos")?
            .as_array()?
            .first()?
            .get("id")?
            .as_str()
            .map(RepoId::from),
        _ => None,
    }
}

/// Object keys whose values never leave the app in a context payload.
const SECRET_WORDS: [&str; 6] = [
    "token",
    "secret",
    "password",
    "authorization",
    "api_key",
    "pat",
];

/// With the chip off: which PR is in the tab in front, for the check on where a card posts.
fn guard_only(ctx: ScreenContext) -> Option<ScreenContext> {
    ctx.tab.as_ref()?;
    Some(ScreenContext {
        tab: ctx.tab,
        focus: ctx.focus,
        selection: ctx.selection,
        hidden: true,
        ..ScreenContext::page_only(ctx.page)
    })
}

/// The context sent with a message: `None` when you turned it off, else a capped, scrubbed copy.
pub fn outgoing_context(ctx: Option<&ScreenContext>, include: bool) -> Option<ScreenContext> {
    let mut ctx = ctx.filter(|_| include)?.clone();
    if ctx.summary.chars().count() > ScreenContext::SUMMARY_CAP {
        ctx.summary = ctx
            .summary
            .chars()
            .take(ScreenContext::SUMMARY_CAP)
            .collect();
    }
    if let Some(d) = ctx.detail.as_mut() {
        scrub(d);
    }
    Some(ctx)
}

fn scrub(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.retain(|k, _| {
                let k = k.to_lowercase();
                !SECRET_WORDS.iter().any(|w| {
                    k == *w || k.ends_with(&format!("_{w}")) || k.starts_with(&format!("{w}_"))
                })
            });
            m.values_mut().for_each(scrub);
        }
        Value::Array(a) => a.iter_mut().for_each(scrub),
        _ => {}
    }
}

/// A place the panel's keyboard cursor stops, in order: the header buttons, the text box, then
/// each message with its tool lines and links.
#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    Chats,
    New,
    Big,
    Close,
    Input,
    Message(usize),
    Tool(usize, usize),
    Link(usize, String),
}

/// Every stop for `messages`, top to bottom.
pub fn stops(messages: &[ChatMessage]) -> Vec<Stop> {
    let mut out = vec![Stop::Chats, Stop::New, Stop::Big, Stop::Close, Stop::Input];
    for (i, m) in messages.iter().enumerate() {
        out.push(Stop::Message(i));
        out.extend((0..m.tool_calls.len()).map(|j| Stop::Tool(i, j)));
        out.extend(
            crate::link_picker::links_in(&m.text_md)
                .into_iter()
                .map(|(_, url)| Stop::Link(i, url)),
        );
    }
    out
}
/// The chip above the input: "Board, 3 filters", "PR #482 o/r", "Todo: Send KPIs".
pub fn context_label(ctx: &ScreenContext) -> String {
    if let Some(focus) = &ctx.focus {
        // A name beats a raw id: "Row R28 · Fix login".
        if let Some(name) = &ctx.focus_label {
            let kind = match focus {
                EntityRef::Row(_) => "Row",
                EntityRef::Task(_) => "Task",
                EntityRef::Todo(_) => "Todo",
                _ => "",
            };
            if !kind.is_empty() {
                return format!("{kind} {name}");
            }
        }
        return match focus {
            EntityRef::Pr(pr) => format!("PR #{} {}", pr.number, pr.repo),
            EntityRef::WorkItem(wi) => format!("Work item {}", wi.id),
            EntityRef::Row(id) => format!("Row {id}"),
            EntityRef::Task(id) => format!("Task {id}"),
            EntityRef::Todo(id) => format!("Todo {id}"),
            EntityRef::Url(u) => u.clone(),
        };
    }
    let page = ctx.page.label();
    match ctx.board_filter.as_ref().map(filter_count) {
        Some(n) if n > 0 && ctx.page == Page::Board => {
            format!("{page}, {n} filter{}", if n == 1 { "" } else { "s" })
        }
        _ => {
            let first = ctx.summary.lines().next().unwrap_or_default().trim();
            if first.is_empty() || first == page {
                page.to_owned()
            } else {
                first.to_owned()
            }
        }
    }
}

fn filter_count(f: &BoardFilter) -> usize {
    [
        f.assigned_to_me,
        f.blocked,
        f.has_pr,
        f.draft_pr,
        f.has_session,
        f.reviewing,
        f.include_closed,
        !f.kinds.is_empty(),
        f.text.as_deref().is_some_and(|t| !t.trim().is_empty()),
    ]
    .iter()
    .filter(|b| **b)
    .count()
}

/// Where Post sends a chat's cards: its line on the card, and the full name for the tooltip.
/// Reads the chat's own subject, as the engine's `take_for_posting` does, never the screen.
fn posts_to(chat: Option<&Chat>) -> Option<(String, String)> {
    let subject = chat?.subject.as_ref()?;
    let name = match subject {
        EntityRef::Pr(pr) => {
            let repo = pr.repo.rsplit('/').next().unwrap_or_default();
            format!("{repo}#{}", pr.number)
        }
        EntityRef::WorkItem(wi) => format!("AB#{}", wi.id),
        _ => return None,
    };
    Some((format!("Posts to {name}"), subject.key()))
}

/// Asks for a draft again in plain words, as one block of the same kind (unslop, from gh-plus).
fn plain_words_prompt(action: &pabrica_core::ProposedAction, draft: &str) -> String {
    let info = action.block();
    format!(
        "Rewrite this draft in plain words for a developer who knows the product but has not read \
         this code. Lead with the main point. Short sentences, one idea each. Describe behaviour, not \
         code names, unless the reader needs a name to act. Use fewer words than the draft. Keep its \
         meaning, links, `AB#` references and @handles, and add nothing it does not say. No em \
         dashes, no filler, no \"not X, but Y\". Give it back as one `pabrica-{info}` block.\n\n\
         The draft:\n\n````text\n{draft}\n````"
    )
}

/// A tool call's params in full: a shell call's command as typed, anything else as pretty JSON.
fn full_params(p: &serde_json::Value) -> String {
    match p.get("command").and_then(serde_json::Value::as_str) {
        Some(cmd) => cmd.to_owned(),
        None => serde_json::to_string_pretty(p).unwrap_or_else(|_| p.to_string()),
    }
}

fn short(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        format!("{}...", s.chars().take(max).collect::<String>())
    }
}

/// The item a link in an answer points at: `pabrica://row/<id>` (also `task`, `todo`) or a
/// GitHub pull request URL. Other links open in the browser.
pub fn parse_link(url: &str) -> Option<EntityRef> {
    if let Some(rest) = url.strip_prefix("pabrica://") {
        let (kind, id) = rest.trim_end_matches('/').split_once('/')?;
        if id.is_empty() {
            return None;
        }
        return match kind {
            "row" => Some(EntityRef::Row(id.into())),
            "task" => Some(EntityRef::Task(id.into())),
            "todo" => Some(EntityRef::Todo(id.into())),
            _ => None,
        };
    }
    let rest = url.strip_prefix("https://")?;
    let parts: Vec<&str> = rest.split(['/', '#', '?']).collect();
    match parts.as_slice() {
        [host, owner, repo, "pull", n, ..] => Some(EntityRef::Pr(PrRef {
            provider: format!("github:{host}").into(),
            repo: format!("{owner}/{repo}"),
            number: n.parse().ok()?,
        })),
        _ => None,
    }
}

/// Starter questions for an empty chat, fitted to what is on screen.
pub fn suggestions(ctx: Option<&ScreenContext>) -> Vec<&'static str> {
    let mut out = vec!["What is blocked on me?"];
    match ctx.and_then(|c| c.focus.as_ref()) {
        Some(EntityRef::Pr(_)) => {
            out.push("Summarise the open review threads on this PR");
            out.push("Why are the checks failing?");
        }
        Some(EntityRef::Row(_)) => out.push("What is left to do on this row?"),
        Some(EntityRef::Task(_)) => out.push("What is this task waiting for?"),
        Some(EntityRef::WorkItem(_)) => out.push("Summarise this work item"),
        Some(EntityRef::Todo(_)) => out.push("Remind me about this on Friday"),
        _ => match ctx.map(|c| c.page) {
            Some(Page::Settings) => out.push("Explain the agent settings"),
            Some(Page::Todo) => out.push("What is due this week?"),
            _ => out.push("What did the agents finish today?"),
        },
    }
    out
}

/// One chat's messages and streaming state, without any UI.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Conversation {
    pub chat: Option<Chat>,
    pub messages: Vec<ChatMessage>,
    /// An answer is streaming.
    pub busy: bool,
    pub error: Option<String>,
}

impl Conversation {
    pub fn id(&self) -> Option<&ChatId> {
        self.chat.as_ref().map(|c| &c.id)
    }

    /// Replaces everything with the engine's copy of the chat.
    pub fn load(&mut self, detail: ChatDetail) {
        self.chat = Some(detail.chat);
        self.messages = detail.messages;
    }

    /// Shows your message at once, before the engine echoes it.
    pub fn push_user(&mut self, chat: &ChatId, text: &str, label: Option<String>) {
        self.messages.push(ChatMessage {
            id: MessageId::from(format!("local-{}", self.messages.len())),
            chat: chat.clone(),
            role: ChatRole::User,
            text_md: text.to_owned(),
            tool_calls: Vec::new(),
            context_label: label,
            at: chrono::Utc::now(),
            proposals: Vec::new(),
        });
        self.busy = true;
        self.error = None;
    }

    /// Ties a just-created chat to these messages, so its deltas apply.
    pub fn adopt(&mut self, id: &ChatId) {
        if self.chat.is_some() {
            return;
        }
        self.chat = Some(Chat {
            id: id.clone(),
            title: "New chat".into(),
            session: Default::default(),
            allow_writes: false,
            updated_at: chrono::Utc::now(),
            subject: None,
        });
        for m in &mut self.messages {
            m.chat = id.clone();
        }
    }

    /// Applies one streamed piece. Returns true when the answer finished.
    pub fn apply(&mut self, chat: &ChatId, delta: &ChatDeltaKind) -> bool {
        if self.id() != Some(chat) {
            return false;
        }
        match delta {
            ChatDeltaKind::Text { message, text } => {
                self.answer(chat, Some(message)).text_md.push_str(text);
                false
            }
            ChatDeltaKind::ToolCall(call) => {
                let calls = &mut self.answer(chat, None).tool_calls;
                match calls.iter_mut().find(|c| c.call_id == call.call_id) {
                    Some(c) => *c = call.clone(),
                    None => calls.push(call.clone()),
                }
                false
            }
            ChatDeltaKind::Done { .. } => {
                self.busy = false;
                true
            }
            ChatDeltaKind::Error { message } => {
                self.busy = false;
                self.error = Some(message.clone());
                true
            }
            ChatDeltaKind::Notice(m) => {
                self.messages.push(m.clone());
                false
            }
            ChatDeltaKind::Proposal { message, proposal } => {
                let card = self
                    .messages
                    .iter_mut()
                    .find(|m| &m.id == message)
                    .and_then(|m| m.proposals.iter_mut().find(|p| p.id == proposal.id));
                if let Some(p) = card {
                    *p = proposal.clone();
                }
                false
            }
        }
    }

    /// The answer being streamed: the one with `id`, else the assistant message after your last one.
    fn answer(&mut self, chat: &ChatId, id: Option<&MessageId>) -> &mut ChatMessage {
        let found = match id {
            Some(id) => self.messages.iter().position(|m| &m.id == id),
            None => None,
        }
        .or_else(|| {
            let last_user = self.messages.iter().rposition(|m| m.role == ChatRole::User);
            let i = self.messages.len().checked_sub(1)?;
            (self.messages[i].role == ChatRole::Assistant && last_user.is_none_or(|u| u < i))
                .then_some(i)
        });
        if let Some(i) = found {
            // A pending placeholder takes the real id once text arrives.
            if let Some(id) = id {
                self.messages[i].id = id.clone();
            }
            return &mut self.messages[i];
        }
        self.messages.push(ChatMessage {
            id: id.cloned().unwrap_or_else(|| MessageId::from("pending")),
            chat: chat.clone(),
            role: ChatRole::Assistant,
            text_md: String::new(),
            tool_calls: Vec::new(),
            context_label: None,
            at: chrono::Utc::now(),
            proposals: Vec::new(),
        });
        let last = self.messages.len() - 1;
        &mut self.messages[last]
    }

    /// Tool calls waiting for you to allow or deny them.
    pub fn pending_confirms(&self) -> Vec<&ToolCallView> {
        self.messages
            .iter()
            .flat_map(|m| &m.tool_calls)
            .filter(|c| c.state == ToolCallState::AwaitingConfirm)
            .collect()
    }
}

type ReadScreen = dyn Fn(&gpui::App) -> Option<ScreenContext>;

/// What the last draw put where, by id: a key acts on that one only.
type DrawnAt = Option<(String, gpui::Bounds<gpui::Pixels>)>;

fn card_id((message, card): &(MessageId, String)) -> String {
    format!("{message}/{card}")
}

/// The Ask Claude side panel.
pub struct ChatPanel {
    engine: EngineHandle,
    pub(crate) convo: Conversation,
    chats: Vec<Chat>,
    context: Option<ScreenContext>,
    /// What is on screen right now, read before each send.
    pub(crate) fresh: Option<std::rc::Rc<ReadScreen>>,
    /// The PR or work item whose chat is loading.
    opening: Option<EntityRef>,
    /// I started an empty chat, so opening the panel must not bring back the last one.
    new: bool,
    /// The panel, not its box, had the keys when last drawn.
    had_keys: bool,
    include_context: bool,
    pub(crate) input: Entity<InputState>,
    pub(crate) scroll: ScrollHandle,
    /// The keyboard cursor: an index into `stops`, the panel's parts top to bottom.
    stop: usize,
    /// The character cursor in the messages, in vim style.
    pub(crate) chars: TextCursor,
    /// Where each message's texts start and end among the texts drawn.
    texts: Vec<std::ops::Range<usize>>,
    /// The message the cursor goes to once its text has painted, and if on its last line.
    landing: Option<(usize, bool)>,
    /// The panel itself has the keys, so the cursor shows.
    keyed: bool,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
    _events: Task<()>,
    /// Link clicks arrive here; the markdown view's handler must be `Send`.
    links: flume::Sender<(String, bool)>,
    _links: Task<()>,
    /// Ask Claude's model and effort, from `agents.chat_model` and `agents.chat_effort`.
    pub(crate) model: String,
    pub(crate) effort: Option<String>,
    /// The edit box of each card waiting on me, and its chat, by `message/card`.
    drafts: std::collections::HashMap<String, (ChatId, Entity<TextareaState>)>,
    /// The question was spoken: read the first sentence of its answer aloud.
    speak_answer: bool,
    /// Where the draft card and the call that the keys act on were last drawn.
    card_at: DrawnAt,
    call_at: DrawnAt,
}

impl EventEmitter<ChatPanelEvent> for ChatPanel {}

impl Focusable for ChatPanel {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ChatPanel {
    /// Vim style: Esc in the box leaves it and keeps the panel open; a second Esc closes it.
    /// Default style closes at once, as before.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typing = self.input.read(cx).focus_handle(cx).is_focused(window);
        if typing && crate::keymap::ActiveKeys::get(cx).vim() {
            window.focus(&self.focus, cx);
            cx.notify();
        } else {
            window.dispatch_action(Box::new(crate::keymap::Dismiss), cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn typed(&self, cx: &gpui::App) -> String {
        self.input.read(cx).value().to_string()
    }

    #[cfg(test)]
    pub(crate) fn type_in(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| {
            s.set_value(text.to_owned(), window, cx);
            s.focus(window, cx);
        });
    }

    fn start_typing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| s.focus(window, cx));
    }

    /// The stop under the keyboard cursor.
    pub(crate) fn at(&self) -> Option<Stop> {
        let all = stops(&self.convo.messages);
        all.get(self.stop.min(all.len().saturating_sub(1))).cloned()
    }

    /// Whether the cursor shows on `stop`.
    fn here(&self, stop: &Stop) -> bool {
        // In the text of a message the character cursor shows instead.
        let read = matches!(stop, Stop::Message(i) | Stop::Tool(i, _) if self.has_text(*i));
        self.keyed && !read && self.at().as_ref() == Some(stop)
    }

    /// `el` in the keyboard cursor's frame while the cursor is on `stop`.
    fn framed(&self, stop: Stop, el: impl IntoElement, cx: &gpui::App) -> gpui::Div {
        div()
            .rounded_md()
            .map(|d| crate::theme::keyboard_cursor(d, self.here(&stop), true, cx))
            .child(el)
    }
    /// The message the character cursor is in.
    fn message_at_cursor(&self) -> Option<usize> {
        let at = self.chars.place()?;
        self.texts.iter().position(|r| r.contains(&at))
    }

    /// The message whose text the keys read now: in vim style, with the cursor on it.
    fn reading(&self) -> Option<usize> {
        match self.at() {
            Some(Stop::Message(i) | Stop::Tool(i, _)) => Some(i).filter(|i| self.has_text(*i)),
            _ => None,
        }
    }

    fn has_text(&self, message: usize) -> bool {
        self.texts.get(message).is_some_and(|r| !r.is_empty())
    }

    /// The stop follows the character cursor.
    fn follow(&mut self) {
        if let Some(i) = self.message_at_cursor() {
            let all = stops(&self.convo.messages);
            let at = all.iter().position(|s| *s == Stop::Message(i));
            self.stop = at.unwrap_or(self.stop);
        }
    }

    /// `h`, `l`, `w`, `b`, `e`, `0` and `$` in the messages.
    fn motion(&mut self, m: Motion, cx: &mut Context<Self>) {
        if self.reading().is_some() && self.chars.go(m, &self.scroll, cx) {
            self.follow();
            cx.notify();
        }
    }

    /// `j`, `k` and the pages in the text of message `i`. False when the next stop is no text: a
    /// link, or the box above the first message.
    fn read(&mut self, i: usize, m: Move, line: Pixels, cx: &mut Context<Self>) -> bool {
        let moved = match m {
            Move::Lines(n) => {
                let (was, off) = (self.chars.at.clone(), self.scroll.offset());
                let to = if n > 0. { Motion::Down } else { Motion::Up };
                let went = self.chars.go(to, &self.scroll, cx);
                let there = self.message_at_cursor().unwrap_or(i);
                let above = i.min(there);
                let all = stops(&self.convo.messages);
                let link = |s: &Stop| matches!(s, Stop::Link(k, _) if *k == above);
                if went && there != i && all.iter().any(link) {
                    self.chars.at = was;
                    self.scroll.set_offset(off);
                    return false;
                }
                went
            }
            Move::HalfPages(_) => self.chars.read(m, line, &self.scroll, cx),
            _ => false,
        };
        if moved {
            self.follow();
        }
        moved
    }

    /// `j`/`k` and the jumps: step through the stops, and keep a message's stop in view. In vim
    /// style a message is read line by line.
    fn step(&mut self, m: Move, line: Pixels, cx: &mut Context<Self>) {
        if let Some(i) = self.reading()
            && self.read(i, m, line, cx)
        {
            return;
        }
        let (was, from) = (self.at(), self.stop);
        self.step_stop(m);
        // A tool line is part of the text of its message.
        while matches!(self.at(), Some(Stop::Tool(i, _)) if self.has_text(i)) {
            let now = self.stop;
            self.step_stop(Move::Lines(if now > from { 1. } else { -1. }));
            if self.stop == now {
                self.stop = from;
            }
        }
        if let Some(i) = self
            .reading()
            .filter(|_| self.at() != was || m == Move::Bottom)
        {
            // From below, on its last line.
            let last = self.stop < from || m == Move::Bottom;
            self.land(i, last, cx);
        }
    }

    /// Puts the character cursor in message `i`, once its text has painted.
    fn land(&mut self, i: usize, last: bool, cx: &mut Context<Self>) {
        let texts = self.texts[i].clone();
        if !self.chars.put(texts, last, &self.scroll, cx) {
            self.landing = Some((i, last));
            self.scroll.scroll_to_item(i);
        }
    }

    /// When the panel gets the keys, they scroll the text at once: the cursor is on its last line,
    /// not on the header's buttons.
    fn start_at_the_end(&mut self, window: &Window) {
        let keys = self.focus.is_focused(window);
        if !std::mem::replace(&mut self.had_keys, keys) && keys {
            let last = self.convo.messages.len().checked_sub(1);
            let on_text = |s| matches!(s, Stop::Message(_) | Stop::Tool(..) | Stop::Link(..));
            if let Some(i) = last.filter(|_| !self.at().is_some_and(on_text)) {
                let all = stops(&self.convo.messages);
                let at = all.iter().position(|s| *s == Stop::Message(i));
                self.stop = at.unwrap_or(self.stop);
                self.landing = Some((i, true));
            }
        }
    }

    fn step_stop(&mut self, m: Move) {
        let last = stops(&self.convo.messages).len().saturating_sub(1);
        let by = |n: f32, s: usize| (s as isize + n.signum() as isize).clamp(0, last as isize);
        self.stop = match m {
            Move::Lines(n) => by(n, self.stop) as usize,
            Move::HalfPages(n) => {
                (self.stop as isize + 5 * n.signum() as isize).clamp(0, last as isize) as usize
            }
            Move::Top => 0,
            Move::Bottom | Move::To(_) => last,
        };
        if m == Move::Top {
            // The first stops are above the messages.
            self.scroll.set_offset(Default::default());
        }
        if let Some(Stop::Message(i) | Stop::Tool(i, _) | Stop::Link(i, _)) = self.at()
            && !self.has_text(i)
        {
            self.scroll.scroll_to_item(i);
        }
    }

    /// Enter on the stop: press the button, type in the box, or open the link.
    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.at() {
            Some(Stop::Chats) => self.pick_chat(false, window, cx),
            Some(Stop::New) => {
                self.refresh_context(cx);
                self.start_new(cx)
            }
            Some(Stop::Big) => crate::panel::toggle_modal(window, cx),
            Some(Stop::Close) => cx.emit(ChatPanelEvent::Close),
            Some(Stop::Link(_, url)) => {
                let _ = self.links.send((url, false));
            }
            // A message or a tool line has nothing to press; Allow stays a click.
            Some(Stop::Message(_) | Stop::Tool(..)) => {}
            Some(Stop::Input) | None => self.start_typing(window, cx),
        }
    }

    /// Your past chats in a list to pick from by key; `search` starts in its filter box (`/`).
    fn pick_chat(&mut self, search: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.chats.is_empty() {
            gpui_component::WindowExt::push_notification(window, "No chats yet.", cx);
            return;
        }
        let this = cx.entity().downgrade();
        let items = self
            .chats
            .iter()
            .map(|c| {
                let (this, id) = (this.clone(), c.id.clone());
                crate::link_picker::Item {
                    label: c.title.clone(),
                    does: std::rc::Rc::new(move |_, cx| {
                        let _ = this.update(cx, |p, cx| p.open_chat(id.clone(), cx));
                    }),
                }
            })
            .collect();
        let title = "Your chats  (j k move · Enter opens · / filters · Esc closes)";
        crate::link_picker::open_titled(title, items, search, window, cx);
    }

    /// Ctrl+Enter on a link stop: the system browser, as Ctrl+click does.
    fn open_link_outside(&mut self) {
        if let Some(Stop::Link(_, url)) = self.at() {
            let _ = self.links.send((url, true));
        }
    }

    pub fn new(engine: EngineHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        if !cx.has_global::<CreateRowBound>() {
            cx.set_global(CreateRowBound);
            // The input has no Ctrl+Shift+Enter of its own, so this one emits PressEnter with both flags.
            cx.bind_keys([
                gpui::KeyBinding::new(
                    CREATE_ROW_KEYS,
                    gpui_component::input::Enter {
                        secondary: true,
                        shift: true,
                    },
                    Some("ChatPanel > Input"),
                ),
                gpui::KeyBinding::new(STOP_KEYS, StopAnswer, Some("ChatPanel")),
                gpui::KeyBinding::new("escape", Escape, Some("ChatPanel")),
                // The box binds Enter itself, so this one only fires when the panel, not the box, has focus.
                gpui::KeyBinding::new("enter", StartTyping, Some("ChatPanel")),
                gpui::KeyBinding::new("g x", PickLink, Some("ChatPanel && !Input")),
                gpui::KeyBinding::new("ctrl-enter", OpenLinkOutside, Some("ChatPanel && !Input")),
                gpui::KeyBinding::new("m", NextModel, Some("ChatPanel && !Input")),
                // Not `e`, `w` or `b`: vim's word keys move the cursor in the messages.
                gpui::KeyBinding::new("alt-e", NextEffort, Some("ChatPanel && !Input")),
                gpui::KeyBinding::new("/", SearchChats, Some("ChatPanel && !Input")),
                // They work while you type too, so never a plain letter.
                gpui::KeyBinding::new("alt-y", AllowCall, Some("ChatPanel")),
                gpui::KeyBinding::new("alt-n", DenyCall, Some("ChatPanel")),
                gpui::KeyBinding::new("alt-a", PostDraft, Some("ChatPanel && !Input")),
                gpui::KeyBinding::new("alt-u", PlainWords, Some("ChatPanel && !Input")),
                gpui::KeyBinding::new("alt-r", RejectDraft, Some("ChatPanel && !Input")),
                gpui::KeyBinding::new("y", CopyMessage, Some("ChatPanel && !Input")),
                gpui::KeyBinding::new("c", ToggleContext, Some("ChatPanel && !Input")),
            ]);
            cx.bind_keys(crate::reading_cursor::bindings("ChatPanel && !Input"));
            cx.bind_keys(crate::reading_cursor::page_bindings("ChatPanel && !Input"));
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Ask about the board or what is on screen")
        });
        crate::unsaved::watch_text(&input, "a chat message", cx);
        let subs =
            vec![cx.subscribe_in(
                &input,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::PressEnter {
                        shift: true,
                        secondary: true,
                    } => this.create_row(window, cx),
                    InputEvent::PressEnter {
                        shift: false,
                        secondary: true,
                    } => this.send_in_background(window, cx),
                    InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                    _ => {}
                },
            )];
        let events = engine.subscribe(Topics::of(&[Topic::Chat]));
        let watch = cx.spawn(async move |this, cx| {
            while let Ok(ev) = events.recv_async().await {
                if this.update(cx, |this, cx| this.on_event(ev, cx)).is_err() {
                    break;
                }
            }
        });
        let (links, clicked) = flume::unbounded::<(String, bool)>();
        let open_links = cx.spawn(async move |this, cx| {
            while let Ok((url, external)) = clicked.recv_async().await {
                let done = this.update(cx, |_, cx| match parse_link(&url) {
                    Some(e) => cx.emit(ChatPanelEvent::Open(e)),
                    None => crate::webview::open_with(&url, external, cx),
                });
                if done.is_err() {
                    break;
                }
            }
        });
        let mut panel = Self {
            engine,
            convo: Conversation::default(),
            chats: Vec::new(),
            context: None,
            fresh: None,
            opening: None,
            new: false,
            had_keys: false,
            include_context: true,
            input,
            scroll: ScrollHandle::new(),
            stop: 0,
            chars: Default::default(),
            texts: Vec::new(),
            landing: None,
            keyed: false,
            focus: cx.focus_handle(),
            _subs: subs,
            _events: watch,
            links,
            _links: open_links,
            model: "opus".into(),
            effort: None,
            drafts: Default::default(),
            card_at: None,
            call_at: None,
            speak_answer: false,
        };
        panel.load_latest(cx);
        panel.load_model(cx);
        // No event says that a chat was deleted.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(30))
                    .await;
                let look = |p: &mut Self, cx: &mut Context<Self>| {
                    if !p.drafts.is_empty() {
                        p.refresh_chats(cx);
                    }
                };
                if this.update(cx, look).is_err() {
                    break;
                }
            }
        })
        .detach();
        panel
    }

    /// Reads the chat model and effort from config.
    fn load_model(&self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::Config(v)) = engine.call(Command::ConfigGet).await {
                let _ = this.update(cx, |this, cx| {
                    let a = &v["agents"];
                    this.model = a["chat_model"].as_str().unwrap_or("opus").to_owned();
                    this.effort = a["chat_effort"].as_str().map(str::to_owned);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Saves a model or effort pick; the next turn uses it.
    fn set_model(
        &mut self,
        model: Option<String>,
        effort: Option<Option<String>>,
        cx: &mut Context<Self>,
    ) {
        let mut agents = serde_json::Map::new();
        if let Some(m) = model {
            agents.insert("chat_model".into(), m.clone().into());
            self.model = m;
        }
        if let Some(e) = effort {
            agents.insert(
                "chat_effort".into(),
                e.clone().map_or(serde_json::Value::Null, Into::into),
            );
            self.effort = e;
        }
        let patch = serde_json::json!({ "agents": agents });
        self.call(Command::ConfigPatch { patch }, cx);
        cx.notify();
    }

    /// The screen your next message describes. Call it when the page or the open item changes.
    pub fn set_context(&mut self, context: ScreenContext, cx: &mut Context<Self>) {
        if self.context.as_ref() == Some(&context) {
            return;
        }
        self.context = Some(context);
        cx.notify();
    }

    /// What a message says is on screen. With no tab in front, a PR's chat stays about that PR:
    /// the row selected on the board may be any other.
    pub(crate) fn context(&self) -> Option<ScreenContext> {
        let mut c = self.context.clone()?;
        if let Some(own) = self.about().filter(|_| c.tab.is_none())
            && c.focus.as_ref() != Some(own)
        {
            c.summary = format!("{}. Looking at {}", c.page.label(), own.key());
            c.focus = Some(own.clone());
            c.focus_label = None;
            c.selection.clear();
            c.detail = None;
        }
        Some(c)
    }

    /// Reads the screen again, as a page can move on without telling the panel.
    fn refresh_context(&mut self, cx: &mut Context<Self>) {
        if let Some(now) = self.fresh.clone().and_then(|read| read(cx)) {
            self.set_context(now, cx);
        }
    }

    /// What the chat shown, or the one loading, is about: its cards post there.
    pub(crate) fn about(&self) -> Option<&EntityRef> {
        let shown = self.convo.chat.as_ref().and_then(|c| c.subject.as_ref());
        self.opening.as_ref().or(shown)
    }

    /// Puts the cursor in the message box.
    pub fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| s.focus(window, cx));
    }

    /// A turn is running.
    pub fn busy(&self) -> bool {
        self.convo.busy
    }

    /// `+`: an empty chat, about the PR in the tab in front if there is one. It is the one that
    /// opens next time.
    pub fn start_new(&mut self, cx: &mut Context<Self>) {
        let pr = (self.context.as_ref())
            .filter(|c| c.tab.is_some())
            .and_then(|c| c.focus.clone())
            .filter(|e| matches!(e, EntityRef::Pr(_)));
        match pr {
            Some(pr) => self.load_subject(pr, None, true, cx),
            None => self.new_chat(cx),
        }
    }

    /// An empty chat was started and nothing is sent in it yet.
    pub(crate) fn is_new(&self) -> bool {
        self.new
    }

    /// Starts an empty chat; the engine creates it on the first message.
    pub fn new_chat(&mut self, cx: &mut Context<Self>) {
        self.new = true;
        self.stop = 0;
        self.opening = None;
        self.convo = Conversation::default();
        self.speak_answer = false;
        self.refresh_chats(cx);
        cx.notify();
    }

    /// Asks `text` in a new chat.
    pub fn ask_new(&mut self, text: String, cx: &mut Context<Self>) {
        self.new_chat(cx);
        self.ask(text, cx);
    }

    /// Asks a spoken question in a new chat; the first sentence of its answer is read aloud.
    pub fn ask_spoken(&mut self, text: String, cx: &mut Context<Self>) {
        self.new_chat(cx);
        self.ask(text, cx);
        self.speak_answer = true;
    }

    /// Refetches the past chats the Inbox menu lists.
    fn refresh_chats(&self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::Chats(c)) = engine.call(Command::ChatList).await {
                let _ = this.update(cx, |this, cx| {
                    // Listed before and not now: deleted. One that was never listed may be newer.
                    let gone = |id: &ChatId| {
                        this.chats.iter().any(|x| x.id == *id) && !c.iter().any(|x| x.id == *id)
                    };
                    this.drafts.retain(|_, (chat, _)| !gone(chat));
                    this.chats = c;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn load_latest(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let chats = match engine.call(Command::ChatList).await {
                Ok(Reply::Chats(c)) => c,
                _ => return,
            };
            let latest = chats
                .iter()
                .max_by_key(|c| c.updated_at)
                .map(|c| c.id.clone());
            let _ = this.update(cx, |this, cx| {
                this.chats = chats;
                if let Some(id) = latest.filter(|_| this.opening.is_none() && !this.new) {
                    this.open_chat(id, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_chat(&mut self, id: ChatId, cx: &mut Context<Self>) {
        self.new = false;
        // The one that was loading made it look busy.
        if self.opening.take().is_some() {
            self.convo.busy = false;
        }
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let reply = engine.call(Command::ChatGet { id }).await;
            let _ = this.update(cx, |this, cx| {
                // A PR's chat or a new one was asked for meanwhile.
                if this.opening.is_some() || this.new {
                    return;
                }
                match reply {
                    Ok(Reply::Chat(d)) => {
                        this.convo.load(*d);
                        this.drop_finished_drafts();
                        this.scroll.scroll_to_bottom();
                    }
                    other => this.convo.error = Some(describe(other)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_event(&mut self, ev: Event, cx: &mut Context<Self>) {
        let Event::ChatDelta { chat, delta } = ev else {
            return;
        };
        let was_busy = self.convo.busy;
        let done = self.convo.apply(&chat, &delta);
        // Whichever chat it is in: the box may be from one I have left.
        if let ChatDeltaKind::Proposal { message, proposal } = &delta
            && matches!(
                proposal.state,
                ProposalState::Posted | ProposalState::Rejected
            )
        {
            self.drafts.remove(&format!("{message}/{}", proposal.id));
        }
        if done {
            // The engine's copy has the final ids and tool call states.
            self.open_chat(chat, cx);
        }
        self.scroll.scroll_to_bottom();
        cx.notify();
        if was_busy && !self.convo.busy {
            if std::mem::take(&mut self.speak_answer)
                && self.convo.error.is_none()
                && let Some(m) =
                    (self.convo.messages.iter().rev()).find(|m| m.role == ChatRole::Assistant)
            {
                crate::voice::speak_answer(&m.text_md, cx);
            }
            self.refresh_chats(cx);
            cx.emit(ChatPanelEvent::Finished);
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_owned();
        // Mid-turn sends queue in the engine; a chat not created yet must wait for its id.
        if text.is_empty() || (self.convo.busy && self.convo.id().is_none()) {
            return;
        }
        self.refresh_context(cx);
        self.input.update(cx, |s, cx| s.set_value("", window, cx));
        self.speak_answer = false;
        self.ask(text, cx);
    }

    /// Sends, then closes the panel; Claude keeps answering and the chat is there on reopen.
    fn send_in_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_owned();
        if text.is_empty() || (self.convo.busy && self.convo.id().is_none()) {
            return;
        }
        self.send(window, cx);
        cx.emit(ChatPanelEvent::Close);
    }

    /// Makes the prompt a new Prompt row, whose planning agent creates the tasks it needs, and
    /// closes the panel. No chat message: the row is the record.
    fn create_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        self.refresh_context(cx);
        let context = outgoing_context(self.context().as_ref(), self.include_context);
        self.input.update(cx, |s, cx| s.set_value("", window, cx));
        cx.emit(ChatPanelEvent::Close);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let repo = prompt_repo(&engine, context.as_ref()).await;
            let row = prompt_row(&text, context.as_ref(), repo);
            let reply = engine.call(Command::RowCreate(row)).await;
            let _ = this.update(cx, |this, cx| match reply {
                Ok(Reply::Created { id }) => cx.emit(ChatPanelEvent::RowCreated(RowId(id))),
                other => {
                    this.convo.error =
                        Some(format!("Could not create the row: {}", describe(other)));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn ask(&mut self, text: String, cx: &mut Context<Self>) {
        // The chat has no id yet to send to.
        if self.opening.is_some() {
            return;
        }
        let context = outgoing_context(self.context().as_ref(), self.include_context);
        let label = context.as_ref().map(context_label);
        let context = context.or_else(|| guard_only(self.context()?));
        let engine = self.engine.clone();
        // The keys come back to the answer, not to where I read before.
        self.stop = 0;
        let existing = self.convo.id().cloned();
        let shown = existing.clone().unwrap_or_else(|| ChatId::from("new"));
        self.convo.push_user(&shown, &text, label);
        self.scroll.scroll_to_bottom();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let chat = match chat_id(&engine, existing).await {
                Ok(id) => {
                    let _ = this.update(cx, |this, _| this.adopt(&id));
                    id
                }
                Err(e) => return this.update(cx, |this, cx| this.fail(e, cx)),
            };
            let reply = engine
                .call(Command::ChatSend {
                    chat,
                    text,
                    context,
                })
                .await;
            if let Err(e) = reply {
                let _ = this.update(cx, |this, cx| this.fail(e.message, cx));
            }
            Ok(())
        })
        .detach();
    }

    /// Ties a just-created chat to the conversation shown, so its deltas apply.
    fn adopt(&mut self, id: &ChatId) {
        self.new = false;
        self.convo.adopt(id);
    }

    fn fail(&mut self, message: String, cx: &mut Context<Self>) {
        self.convo.busy = false;
        self.convo.error = Some(message);
        cx.notify();
    }

    fn call(&self, cmd: Command, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Err(e) = engine.call(cmd).await {
                let _ = this.update(cx, |this, cx| this.fail(e.message, cx));
            }
        })
        .detach();
    }

    fn confirm(&mut self, call_id: String, allow: bool, cx: &mut Context<Self>) {
        if let Some(chat) = self.convo.id().cloned() {
            self.call(
                Command::ChatConfirm {
                    chat,
                    call_id,
                    allow,
                },
                cx,
            );
        }
    }

    /// Shows the chat about `target`, made on first use, and asks `prompt` in it when given.
    pub fn open_subject(
        &mut self,
        target: EntityRef,
        prompt: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.load_subject(target, prompt, false, cx);
    }

    fn load_subject(
        &mut self,
        target: EntityRef,
        prompt: Option<String>,
        fresh: bool,
        cx: &mut Context<Self>,
    ) {
        self.new = false;
        self.stop = 0;
        let engine = self.engine.clone();
        // The old chat goes at once: a message sent while this loads must not land in it.
        self.convo = Conversation {
            busy: true,
            ..Default::default()
        };
        self.opening = Some(target.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let reply = (engine.call(Command::ChatFor {
                target: target.clone(),
                fresh,
            }))
            .await;
            let _ = this.update(cx, |this, cx| {
                // Another chat was opened meanwhile.
                if this.opening.take_if(|o| *o == target).is_none() {
                    return;
                }
                this.convo.busy = false;
                match reply {
                    Ok(Reply::Chat(d)) => {
                        this.convo = Conversation::default();
                        this.convo.load(*d);
                        this.drop_finished_drafts();
                        this.scroll.scroll_to_bottom();
                        if let Some(p) = prompt {
                            this.ask(p, cx);
                        }
                    }
                    other => this.convo.error = Some(describe(other)),
                }
                this.refresh_chats(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Post (with my edits) or reject a card. Only the window may post.
    fn decide_card(
        &mut self,
        message: MessageId,
        card: String,
        approve: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.convo.id().cloned() else {
            return;
        };
        let key = format!("{message}/{card}");
        let body = self
            .drafts
            .get(&key)
            .map(|(_, d)| d.read(cx).value().trim().to_owned());
        self.call(
            Command::ChatApprove {
                chat,
                message,
                proposal: card,
                approve,
                body: body.filter(|_| approve),
            },
            cx,
        );
    }

    /// Rejects the card and asks Claude for the draft again in plain words, as a new card.
    fn plain_words(&mut self, message: MessageId, card: String, cx: &mut Context<Self>) {
        let Some(p) = self
            .convo
            .messages
            .iter()
            .find(|m| m.id == message)
            .and_then(|m| m.proposals.iter().find(|p| p.id == card))
        else {
            return;
        };
        let draft = self.drafts.get(&format!("{message}/{card}")).map_or_else(
            || p.action.body().to_owned(),
            |(_, d)| d.read(cx).value().trim().to_owned(),
        );
        let prompt = plain_words_prompt(&p.action, &draft);
        self.decide_card(message, card, false, cx);
        self.ask(prompt, cx);
    }

    /// Lets go of the box of each card that was posted or turned down: it has nothing left to lose.
    fn drop_finished_drafts(&mut self) {
        for m in &self.convo.messages {
            for p in &m.proposals {
                if matches!(p.state, ProposalState::Posted | ProposalState::Rejected) {
                    self.drafts.remove(&format!("{}/{}", m.id, p.id));
                }
            }
        }
    }

    /// Makes the edit box of each card still waiting on me.
    fn sync_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for m in &self.convo.messages {
            for p in &m.proposals {
                let key = format!("{}/{}", m.id, p.id);
                let open = matches!(p.state, ProposalState::Proposed | ProposalState::Failed);
                if open && !self.drafts.contains_key(&key) {
                    let body = p.action.body().to_owned();
                    let d = cx.new(|cx| {
                        let mut s = TextareaState::new(window, cx);
                        s.set_value(body, window, cx);
                        s
                    });
                    crate::unsaved::watch_text(&d, "a draft in the chat", cx);
                    self.drafts.insert(key, (m.chat.clone(), d));
                }
            }
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(chat) = self.convo.id().cloned() {
            self.call(Command::ChatStop { chat }, cx);
        }
        self.convo.busy = false;
        cx.notify();
    }

    fn set_allow_writes(&mut self, allow: bool, cx: &mut Context<Self>) {
        if let Some(c) = self.convo.chat.as_mut() {
            c.allow_writes = allow;
            let chat = c.id.clone();
            self.call(Command::ChatSetAllowWrites { chat, allow }, cx);
        }
        cx.notify();
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity().downgrade();
        let chats = self.chats.clone();
        let current = self.convo.id().cloned();
        let new_keys = crate::keymap::ActiveKeys::get(cx)
            .label(&crate::keymap::NewChat)
            .unwrap_or_default();
        let history = Button::new("chat-history")
            .icon(IconName::Inbox)
            .tooltip("Your chats: pick one to open it  /")
            .ghost()
            .xsmall()
            .disabled(chats.is_empty())
            .dropdown_menu(move |mut menu, _, _| {
                for c in &chats {
                    let (this, id) = (this.clone(), c.id.clone());
                    menu = menu.item(
                        PopupMenuItem::new(c.title.clone())
                            .checked(current.as_ref() == Some(&c.id))
                            .on_click(move |_, _, cx| {
                                let id = id.clone();
                                let _ = this.update(cx, |p, cx| p.open_chat(id, cx));
                            }),
                    );
                }
                menu
            });
        let new = Button::new("chat-new")
            .debug_selector(|| "chat-new".into())
            .icon(IconName::Plus)
            .tooltip(format!("New chat  {new_keys}"))
            .ghost()
            .xsmall()
            .on_click(cx.listener(|p, _, _, cx| {
                p.refresh_context(cx);
                p.start_new(cx)
            }));
        let big = crate::panel::modal_button("chat-modal", cx).xsmall();
        let close = Button::new("chat-close")
            .icon(IconName::Close)
            .tooltip("Close  Esc")
            .ghost()
            .xsmall()
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatPanelEvent::Close)));
        h_flex()
            .justify_between()
            .child(div().text_lg().child("Ask Claude"))
            .child(
                h_flex()
                    .gap_1()
                    .child(self.framed(Stop::Chats, history, cx))
                    .child(self.framed(Stop::New, new, cx))
                    .child(self.framed(Stop::Big, big, cx))
                    .child(self.framed(Stop::Close, close, cx)),
            )
    }

    fn message(&self, ix: usize, m: &ChatMessage, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme().clone();
        let mut col = v_flex()
            .id(("chat-msg-col", ix))
            .gap_1()
            .w_full()
            .min_w(px(0.0));
        if m.role == ChatRole::Notice {
            return col
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .italic()
                        .text_color(theme.muted_foreground)
                        .child(words(m.text_md.clone())),
                )
                .into_any_element();
        }
        let group = SharedString::from(format!("chat-msg-{ix}"));
        let copy = copy_text(m);
        let copy_button = copy
            .clone()
            .map(|t| crate::copy::hover_button(("chat-copy", ix), group.clone(), t));
        let copies: Vec<(&'static str, String)> =
            copy.into_iter().map(|t| ("Copy message", t)).collect();
        let menu = (self.at() == Some(Stop::Message(ix))).then(|| crate::item_menu::here(cx));
        if m.role == ChatRole::User {
            if let Some(label) = &m.context_label {
                col = col.child(
                    one_line(format!("with {label}"))
                        .debug_selector(|| format!("chat-with-{ix}"))
                        .text_xs()
                        .text_color(theme.muted_foreground),
                );
            }
            return col
                .items_end()
                .child(
                    h_flex()
                        .id(("chat-user-msg", ix))
                        .group(group)
                        .max_w_full()
                        .gap_1()
                        .items_start()
                        .children(menu)
                        .children(copy_button)
                        .child(
                            div()
                                .min_w_0()
                                .max_w(px(300.0))
                                .px_3()
                                .py_2()
                                .rounded_xl()
                                .bg(theme.muted)
                                .text_sm()
                                .child(words(m.text_md.clone())),
                        )
                        .context_menu(move |menu, _, _| crate::copy::menu(menu, &copies)),
                )
                .into_any_element();
        }
        for (j, call) in m.tool_calls.iter().enumerate() {
            let line = self.tool_call(ix, j, call, cx);
            col = col.child(self.framed(Stop::Tool(ix, j), line, cx));
        }
        if !m.text_md.is_empty() {
            let links = self.links.clone();
            let id = SharedString::from(format!("chat-md-{ix}"));
            // In vim style the character cursor reads where its text painted.
            let vim = crate::keymap::ActiveKeys::get(cx).vim();
            let mut docs = self.chars.docs.borrow_mut();
            let state = vim.then(|| docs.view_for(id.clone(), &m.text_md)).flatten();
            drop(docs);
            let view = match state {
                Some(state) => TextView::new(&state),
                None => TextView::markdown(id, m.text_md.clone()),
            }
            .on_link_click(move |url, ev, _, _| {
                let _ = links.send((url.to_string(), crate::webview::external_click(ev)));
            });
            // Answers sit on the page with no bubble, a size down from the default.
            col = col.child(
                h_flex()
                    .id(("chat-answer", ix))
                    .group(group)
                    .gap_1()
                    .items_start()
                    .children(menu)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .child(view.style(crate::markdown::code_style()).selectable(true)),
                    )
                    .children(copy_button)
                    .context_menu(move |menu, _, _| crate::copy::menu(menu, &copies)),
            );
        }
        // The cursor on one of this answer's links: name it, since the markdown cannot frame it.
        if let Some(Stop::Link(i, url)) = self.at().filter(|_| self.keyed)
            && i == ix
        {
            col = col.child(self.framed(
                Stop::Link(i, url.clone()),
                div().px_1().text_xs().child(format!(
                    "Link: {url}  (Enter opens, Ctrl+Enter in your browser)"
                )),
                cx,
            ));
        }
        for p in &m.proposals {
            col = col.child(self.card(ix, m, p, cx));
        }
        col.into_any_element()
    }

    /// An approve card: what Claude drafted, in a box I can edit, with Post and Reject.
    fn card(
        &self,
        ix: usize,
        m: &ChatMessage,
        p: &Proposal,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme().clone();
        let key = format!("{}/{}", m.id, p.id);
        let id = |what: &str| SharedString::from(format!("card-{what}-{ix}-{}", p.id));
        let (state, color) = match p.state {
            ProposalState::Proposed => ("Waiting for you", theme.warning),
            ProposalState::Posted => ("Posted", theme.success),
            ProposalState::Rejected => ("Rejected", theme.muted_foreground),
            ProposalState::Failed => ("Not posted", theme.danger),
        };
        let mut head = h_flex()
            .flex_wrap()
            .gap_2()
            .text_xs()
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(words(p.action.label())),
            )
            .child(div().text_color(color).child(words(state)));
        if let Some(t) = p.action.thread() {
            head = head.child(one_line(t.to_owned()).text_color(theme.muted_foreground));
        }
        let mut card = v_flex()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(color)
            .child(head);
        let open = matches!(p.state, ProposalState::Proposed | ProposalState::Failed);
        match self.drafts.get(&key).filter(|_| open) {
            Some((_, draft)) => {
                card = card.child(Textarea::new(draft).h(px(140.0)));
                if let Some(e) = &p.error {
                    card = card.child(
                        div()
                            .text_xs()
                            .text_color(theme.danger)
                            .child(words(e.clone())),
                    );
                }
                if !p.footer.is_empty() {
                    card = card.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(words(format!("Ends with: {}", p.footer.trim_matches('*')))),
                    );
                }
                if let Some((line, full)) = posts_to(self.convo.chat.as_ref()) {
                    let name = line.clone();
                    card = card.child(
                        div()
                            .id(id("posts-to"))
                            .debug_selector(|| name)
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .tooltip(move |window, cx| {
                                gpui_component::tooltip::Tooltip::new(full.clone())
                                    .build(window, cx)
                            })
                            .child(line),
                    );
                }
                let (msg, c1, c2) = (m.id.clone(), p.id.clone(), p.id.clone());
                let msg2 = msg.clone();
                let keyed = self.keyed_card().is_some_and(|(m, c)| m == msg && c == c1);
                let (msg3, c3) = (msg.clone(), p.id.clone());
                if keyed {
                    let id = (msg.clone(), c1.clone());
                    let mark = crate::reading_cursor::mark(cx, move |p: &mut Self, b| {
                        p.card_at = Some((card_id(&id), b))
                    });
                    card = card.relative().child(mark);
                }
                card = card.child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new(id("post"))
                                .debug_selector(|| "card-post".into())
                                .label("Post")
                                .when(keyed, |b| b.child(crate::keymap::key_hint("Alt+A")))
                                .primary()
                                .xsmall()
                                .on_click(cx.listener(move |c, _: &ClickEvent, _, cx| {
                                    c.decide_card(msg.clone(), c1.clone(), true, cx)
                                })),
                        )
                        .child(
                            Button::new(id("plain"))
                                .label("Plain words")
                                .when(keyed, |b| b.child(crate::keymap::key_hint("Alt+U")))
                                .ghost()
                                .xsmall()
                                .tooltip("Reject this draft and ask for it again in plain words")
                                .on_click(cx.listener(move |c, _: &ClickEvent, _, cx| {
                                    c.plain_words(msg3.clone(), c3.clone(), cx)
                                })),
                        )
                        .child(
                            Button::new(id("reject"))
                                .label("Reject")
                                .when(keyed, |b| b.child(crate::keymap::key_hint("Alt+R")))
                                .outline()
                                .xsmall()
                                .on_click(cx.listener(move |c, _: &ClickEvent, _, cx| {
                                    c.decide_card(msg2.clone(), c2.clone(), false, cx)
                                })),
                        ),
                );
            }
            None => {
                card = card.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(words(short(p.action.body(), 400))),
                );
            }
        }
        card.into_any_element()
    }

    fn tool_call(
        &self,
        ix: usize,
        j: usize,
        call: &ToolCallView,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme().clone();
        // You approve what you can read: a call waiting for your OK shows in full.
        let params = if call.state == ToolCallState::AwaitingConfirm {
            full_params(&call.params)
        } else {
            short(&call.params.to_string(), 80)
        };
        let state = match call.state {
            ToolCallState::Running => "running",
            ToolCallState::AwaitingConfirm => "needs your OK",
            ToolCallState::Done => "done",
            ToolCallState::Denied => "denied",
            ToolCallState::Failed => "failed",
        };
        let line = v_flex()
            .w_full()
            .min_w(px(0.0))
            .gap_2()
            .text_xs()
            .font_family(theme.mono_font_family.clone())
            .text_color(theme.muted_foreground)
            .child(words(format!("{} {params}", call.method)))
            .child(div().text_color(theme.foreground).child(words(state)));
        if call.state != ToolCallState::AwaitingConfirm {
            return line.into_any_element();
        }
        // The keys answer the oldest one that waits.
        let first = self.convo.pending_confirms().first().map(|c| &c.call_id);
        let keyed = first == Some(&call.call_id);
        let (allow_id, deny_id) = (call.call_id.clone(), call.call_id.clone());
        v_flex()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.warning)
            .relative()
            .when(keyed, |d| {
                let id = call.call_id.clone();
                d.child(crate::reading_cursor::mark(cx, move |p: &mut Self, b| {
                    p.call_at = Some((id.clone(), b))
                }))
            })
            .child(div().text_sm().child("Claude wants to make a change:"))
            .child(line)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new(SharedString::from(format!("allow-{ix}-{j}")))
                            .label("Allow")
                            .when(keyed, |b| b.child(crate::keymap::key_hint("Alt+Y")))
                            .primary()
                            .xsmall()
                            .on_click(cx.listener(move |p, _: &ClickEvent, _, cx| {
                                p.confirm(allow_id.clone(), true, cx)
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("deny-{ix}-{j}")))
                            .label("Deny")
                            .when(keyed, |b| b.child(crate::keymap::key_hint("Alt+N")))
                            .outline()
                            .xsmall()
                            .on_click(cx.listener(move |p, _: &ClickEvent, _, cx| {
                                p.confirm(deny_id.clone(), false, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Before a key acts on a card: false when it was not on screen whole. The view goes there.
    fn shown(&self, at: DrawnAt, id: &str, cx: &mut Context<Self>) -> bool {
        cx.notify();
        let at = at.filter(|(drawn, _)| drawn == id);
        at.is_some_and(|(_, b)| crate::reading_cursor::bring_into_view(&self.scroll, b))
    }

    /// The draft card the keys act on: on the message at the cursor, or else the oldest open one.
    fn keyed_card(&self) -> Option<(MessageId, String)> {
        let open = |m: &ChatMessage| {
            let mut cards = m.proposals.iter();
            let p = cards.find(|p| self.drafts.contains_key(&format!("{}/{}", m.id, p.id)))?;
            Some((m.id.clone(), p.id.clone()))
        };
        let here = match self.at() {
            Some(Stop::Message(i)) => self.convo.messages.get(i).and_then(open),
            _ => None,
        };
        here.or_else(|| self.convo.messages.iter().find_map(open))
    }

    /// [`Self::keyed_card`], when it is the very card on screen.
    fn card_shown(&mut self, cx: &mut Context<Self>) -> Option<(MessageId, String)> {
        let at = self.card_at.take();
        self.keyed_card()
            .filter(|c| self.shown(at, &card_id(c), cx))
    }

    /// Asks the `i`th suggestion of an empty chat. False when there is none.
    fn suggest(&mut self, i: usize, cx: &mut Context<Self>) -> bool {
        let q = suggestions(self.context().as_ref()).into_iter().nth(i);
        let Some(q) = q.filter(|_| self.convo.messages.is_empty()) else {
            return false;
        };
        self.refresh_context(cx);
        self.ask(q.to_owned(), cx);
        true
    }

    fn answer_first(&mut self, allow: bool, cx: &mut Context<Self>) {
        let waiting = self.convo.pending_confirms();
        let Some(id) = waiting.first().map(|c| c.call_id.clone()) else {
            return;
        };
        let at = self.call_at.take();
        if self.shown(at, &id, cx) {
            self.confirm(id, allow, cx);
        }
    }

    fn empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut col = v_flex().gap_2().child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child("Ask about the board, or about what is on screen."),
        );
        for (i, q) in suggestions(self.context().as_ref()).into_iter().enumerate() {
            col = col.child(
                Button::new(("chat-suggest", i))
                    .label(q)
                    .child(crate::keymap::key_hint(&(i + 1).to_string()))
                    .outline()
                    .small()
                    .on_click(cx.listener(move |p, _, _, cx| {
                        p.suggest(i, cx);
                    })),
            );
        }
        col
    }

    fn composer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let chip = match (&self.context(), self.include_context) {
            (Some(ctx), true) => h_flex()
                .gap_1()
                .px_2()
                .rounded_md()
                .bg(theme.secondary)
                .text_xs()
                .max_w_full()
                .child(one_line(context_label(ctx)))
                .child(
                    Button::new("chat-drop-context")
                        .icon(IconName::Close)
                        .flex_none()
                        .tooltip("Leave the screen out  C")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|p, _, _, cx| {
                            p.include_context = false;
                            cx.notify();
                        })),
                )
                .into_any_element(),
            (Some(_), false) => Button::new("chat-add-context")
                .label("Include screen")
                .child(crate::keymap::key_hint("C"))
                .ghost()
                .xsmall()
                .on_click(cx.listener(|p, _, _, cx| {
                    p.include_context = true;
                    cx.notify();
                }))
                .into_any_element(),
            (None, _) => div().into_any_element(),
        };
        let allow = self.convo.chat.as_ref().is_some_and(|c| c.allow_writes);
        let busy = self.convo.busy;
        let this = cx.entity().downgrade();
        // Model and effort sit under the box, as in Claude Desktop.
        let model = {
            let (this, current) = (this.clone(), self.model.clone());
            Button::new("chat-model")
                .debug_selector(|| "chat-model".into())
                .label(self.model.clone())
                .max_w_full()
                .child(crate::keymap::key_hint("M"))
                .ghost()
                .xsmall()
                .tooltip(format!(
                    "{}: model for Ask Claude  (m, with the panel focused, picks the next)",
                    self.model
                ))
                .dropdown_menu(move |mut menu, _, _| {
                    for m in crate::settings::OPERATION_MODELS {
                        let this = this.clone();
                        menu = menu.item(PopupMenuItem::new(m).checked(current == m).on_click(
                            move |_, _, cx| {
                                let _ = this
                                    .update(cx, |p, cx| p.set_model(Some(m.to_owned()), None, cx));
                            },
                        ));
                    }
                    menu
                })
        };
        let effort = {
            let (this, current) = (this.clone(), self.effort.clone());
            let label = current.clone().map_or("Default effort".to_owned(), |e| {
                let mut c = e.chars();
                c.next()
                    .map(|f| f.to_uppercase().chain(c).collect())
                    .unwrap_or_default()
            });
            Button::new("chat-effort")
                .debug_selector(|| "chat-effort".into())
                .label(label)
                .child(crate::keymap::key_hint("Alt+E"))
                .ghost()
                .xsmall()
                .tooltip("Effort for Ask Claude  (e, with the panel focused, picks the next)")
                .dropdown_menu(move |mut menu, _, _| {
                    let picks = std::iter::once(None).chain(
                        pabrica_config::Effort::ALL
                            .iter()
                            .map(|e| Some(e.as_str().to_owned())),
                    );
                    for pick in picks {
                        let this = this.clone();
                        let name = pick.clone().unwrap_or_else(|| "default".into());
                        menu =
                            menu.item(PopupMenuItem::new(name).checked(current == pick).on_click(
                                move |_, _, cx| {
                                    let _ = this.update(cx, |p, cx| {
                                        p.set_model(None, Some(pick.clone()), cx)
                                    });
                                },
                            ));
                    }
                    menu
                })
        };
        let send = Button::new("chat-send")
            .icon(IconName::ArrowUp)
            .primary()
            .small()
            .tooltip("Send  Enter")
            .on_click(cx.listener(|p, _, window, cx| p.send(window, cx)));
        let stop = busy.then(|| {
            Button::new("chat-stop")
                .label("Stop")
                .child(crate::keymap::key_hint("Ctrl+."))
                .ghost()
                .xsmall()
                .on_click(cx.listener(|p, _, _, cx| p.stop(cx)))
        });
        let send_bg = Button::new("chat-send-bg")
            .label("Send in background")
            .child(crate::keymap::key_hint("Ctrl+Enter"))
            .ghost()
            .xsmall()
            .tooltip("Sends and closes the panel. Claude keeps answering; reopen to read it.")
            .on_click(cx.listener(|p, _, window, cx| p.send_in_background(window, cx)));
        let create_row = Button::new("chat-create-row")
            .label("Create + new row")
            .child(crate::keymap::key_hint("Ctrl+Shift+Enter"))
            .ghost()
            .xsmall()
            .tooltip("Makes a Prompt row from this text. Claude plans the tasks it needs and the agents do them.")
            .on_click(cx.listener(|p, _, window, cx| p.create_row(window, cx)));
        v_flex()
            .gap_2()
            .child(
                v_flex().gap_1().items_start().child(chip).child(
                    Switch::new("chat-allow-writes")
                        .label("Allow changes without asking")
                        .checked(allow)
                        .disabled(self.convo.chat.is_none())
                        .xsmall()
                        .on_click(cx.listener(|p, on: &bool, _, cx| p.set_allow_writes(*on, cx))),
                ),
            )
            .child(
                v_flex()
                    .debug_selector(|| "chat-box".into())
                    .rounded_xl()
                    .border_1()
                    .border_color(theme.border)
                    .when(self.here(&Stop::Input), |d| {
                        d.border_2().border_color(theme.primary)
                    })
                    .bg(theme.background)
                    .px_2()
                    .py_1p5()
                    .gap_1()
                    .child(Input::new(&self.input).appearance(false))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .justify_end()
                            .children(stop)
                            .child(div().max_w_full().child(model))
                            .child(effort)
                            .child(send),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .justify_end()
                    .child(create_row)
                    .child(send_bg),
            )
    }
}

/// The chat with this id, or a new one.
pub(crate) async fn chat_id(
    engine: &EngineHandle,
    existing: Option<ChatId>,
) -> Result<ChatId, String> {
    match existing {
        Some(id) => Ok(id),
        None => match engine.call(Command::ChatCreate).await {
            Ok(Reply::Created { id }) => Ok(ChatId::from(id)),
            Ok(Reply::Chat(d)) => Ok(d.chat.id),
            other => Err(describe(other)),
        },
    }
}

fn describe(reply: Result<Reply, EngineError>) -> String {
    match reply {
        Ok(other) => format!("Unexpected answer from the engine: {other:?}"),
        Err(e) => e.message,
    }
}

impl Render for ChatPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keyed = self.focus.is_focused(window);
        self.sync_drafts(window, cx);
        (self.card_at, self.call_at) = (None, None);
        let theme = cx.theme().clone();
        self.start_at_the_end(window);
        let mut list = v_flex()
            .id("chat-messages")
            .relative()
            .track_scroll(&self.scroll)
            .flex_1()
            .w_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .gap_3();
        if self.convo.messages.is_empty() {
            list = list.child(self.empty_state(cx));
        }
        let messages = self.convo.messages.clone();
        self.chars.begin(cx);
        self.texts.clear();
        for (i, m) in messages.iter().enumerate() {
            let from = self.chars.count();
            let el = self.message(i, m, cx);
            self.texts.push(from..self.chars.count());
            list = list.child(self.framed(Stop::Message(i), el, cx));
        }
        // On a button or in the box there is no second cursor in the text.
        self.chars.hidden = self.reading().is_none();
        let (_, again) = self.chars.end(self.keyed, cx);
        if again {
            cx.notify();
        } else if let Some((i, last)) = self.landing.take().filter(|(i, _)| self.has_text(*i)) {
            cx.on_next_frame(window, move |p, _, cx| {
                if p.reading() == Some(i) {
                    p.chars.put(p.texts[i].clone(), last, &p.scroll, cx);
                    cx.notify();
                }
            });
        }
        if self.convo.busy {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Claude is answering..."),
            );
        }
        let waiting = self.convo.pending_confirms().len();
        if waiting > 0 {
            list = list.child(div().text_xs().text_color(theme.warning).child(format!(
                "Claude is waiting for your OK on {waiting} change(s)."
            )));
        }
        if let Some(e) = &self.convo.error {
            list = list.child(div().text_sm().text_color(theme.danger).child(e.clone()));
        }
        let keyed = self.focus.contains_focused(window, cx);
        crate::reading_cursor::on_moves(v_flex(), cx, |p: &mut Self, m, window, cx| {
            p.step(m, window.line_height(), cx);
            cx.notify();
        })
        .map(|el| {
            let this = cx.entity().downgrade();
            on_motions(el, move |m, _, cx| {
                let _ = this.update(cx, |p, cx| p.motion(m, cx));
            })
        })
        .map(|el| crate::item_menu::on_key(el, cx))
        .key_context("ChatPanel")
        .on_action(cx.listener(|p, _: &StopAnswer, _, cx| {
            if p.convo.busy {
                p.stop(cx)
            }
        }))
        .on_action(cx.listener(|p, _: &Escape, window, cx| p.escape(window, cx)))
        .on_action(cx.listener(|p, _: &StartTyping, window, cx| p.enter(window, cx)))
        .on_action(cx.listener(|p, _: &OpenLinkOutside, _, _| p.open_link_outside()))
        .on_action(cx.listener(|p, _: &NextModel, _, cx| {
            let all = crate::settings::OPERATION_MODELS;
            let at = all
                .iter()
                .position(|m| *m == p.model)
                .map_or(0, |i| (i + 1) % all.len());
            p.set_model(Some(all[at].to_owned()), None, cx);
        }))
        .on_action(cx.listener(|p, _: &NextEffort, _, cx| {
            let picks: Vec<Option<String>> = std::iter::once(None)
                .chain(
                    pabrica_config::Effort::ALL
                        .iter()
                        .map(|e| Some(e.as_str().to_owned())),
                )
                .collect();
            let at = picks
                .iter()
                .position(|e| *e == p.effort)
                .map_or(0, |i| (i + 1) % picks.len());
            p.set_model(None, Some(picks[at].clone()), cx);
        }))
        .on_action(cx.listener(|p, _: &SearchChats, w, cx| p.pick_chat(true, w, cx)))
        .on_action(cx.listener(|p, _: &AllowCall, _, cx| p.answer_first(true, cx)))
        .on_action(cx.listener(|p, _: &DenyCall, _, cx| p.answer_first(false, cx)))
        .on_action(cx.listener(|p, _: &PostDraft, _, cx| {
            if let Some((m, c)) = p.card_shown(cx) {
                p.decide_card(m, c, true, cx)
            }
        }))
        .on_action(cx.listener(|p, _: &RejectDraft, _, cx| {
            if let Some((m, c)) = p.card_shown(cx) {
                p.decide_card(m, c, false, cx)
            }
        }))
        .on_action(cx.listener(|p, _: &PlainWords, _, cx| {
            if let Some((m, c)) = p.card_shown(cx) {
                p.plain_words(m, c, cx)
            }
        }))
        .on_action(cx.listener(|p, _: &CopyMessage, _, cx| {
            let at = match p.at() {
                Some(Stop::Message(i) | Stop::Tool(i, _) | Stop::Link(i, _)) => Some(i),
                _ => None,
            };
            let text = at.and_then(|i| copy_text(p.convo.messages.get(i)?));
            if let Some(t) = text {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(t));
            }
        }))
        .on_action(cx.listener(|p, _: &ToggleContext, _, cx| {
            p.include_context = !p.include_context;
            cx.notify();
        }))
        .on_action(cx.listener(|p, _: &PickLink, window, cx| {
            // Through the same channel a click uses, so pabrica links open in the app.
            let links = p
                .convo
                .messages
                .iter()
                .flat_map(|m| crate::link_picker::links_in(&m.text_md));
            let items = links
                .map(|(label, url)| {
                    let tx = p.links.clone();
                    crate::link_picker::Item {
                        label: format!("{label}  {url}"),
                        does: std::rc::Rc::new(move |_, _| {
                            let _ = tx.send((url.clone(), false));
                        }),
                    }
                })
                .collect();
            crate::link_picker::open(items, window, cx);
        }))
        .on_key_down(cx.listener(|p, ev: &gpui::KeyDownEvent, window, cx| {
            let k = &ev.keystroke;
            let vim = crate::keymap::ActiveKeys::get(cx).vim();
            let digit = k
                .key
                .parse::<usize>()
                .ok()
                .filter(|_| !k.modifiers.modified());
            if let Some(i) = digit.and_then(|d| d.checked_sub(1))
                && p.focus.is_focused(window)
                && p.suggest(i, cx)
            {
                return cx.stop_propagation();
            }
            if vim && k.key == "i" && !k.modifiers.modified() && p.focus.is_focused(window) {
                p.start_typing(window, cx);
                cx.stop_propagation();
            }
        }))
        .track_focus(&self.focus)
        .size_full()
        .min_w(px(0.0))
        .overflow_hidden()
        .p_3()
        .gap_3()
        .relative()
        .child(self.header(cx))
        // Last in the list, as `scroll_to_item` counts it among the children.
        .child(list.vertical_scrollbar(&self.scroll))
        .child(self.composer(cx))
        .child(crate::theme::focus_ring(keyed, cx))
    }
}

#[cfg(test)]
mod tests {
    use pabrica_core::{RowId, SessionId};
    use serde_json::json;

    use super::*;

    fn pr_ctx() -> ScreenContext {
        let mut ctx = ScreenContext::page_only(Page::Board);
        ctx.focus = Some(EntityRef::Pr(PrRef {
            provider: "github:github.com".into(),
            repo: "o/r".into(),
            number: 482,
        }));
        ctx
    }

    #[test]
    fn context_is_left_out_when_you_turn_it_off() {
        assert_eq!(outgoing_context(Some(&pr_ctx()), false), None);
        assert_eq!(guard_only(pr_ctx()), None, "no tab in front");
        let tab = ScreenContext {
            tab: Some("Web tab".into()),
            ..pr_ctx()
        };
        let guard = guard_only(tab.clone()).unwrap();
        assert!(guard.hidden && guard.detail.is_none());
        assert_eq!((guard.tab, guard.focus), (tab.tab, tab.focus));
        assert_eq!(outgoing_context(None, true), None);
        assert_eq!(outgoing_context(Some(&pr_ctx()), true), Some(pr_ctx()));
    }

    #[test]
    fn the_summary_is_capped() {
        let mut ctx = ScreenContext::page_only(Page::Board);
        ctx.summary = "é".repeat(ScreenContext::SUMMARY_CAP + 10);
        let out = outgoing_context(Some(&ctx), true).unwrap();
        assert_eq!(out.summary.chars().count(), ScreenContext::SUMMARY_CAP);
    }

    /// Acceptance criterion 8: no secret value reaches a context payload.
    #[test]
    fn secrets_are_scrubbed_from_the_detail() {
        let mut ctx = ScreenContext::page_only(Page::Settings);
        ctx.detail = Some(json!({
            "integrations": [{"id": "github:github.com", "token": "ghp_x", "host": "github.com"}],
            "auth": {"api_key": "k", "client_secret": "s", "Password": "p", "pat": "q"},
            "path": "C:/x", "patch": 1
        }));
        let out = outgoing_context(Some(&ctx), true).unwrap().detail.unwrap();
        let text = out.to_string();
        for leaked in ["ghp_x", "\"k\"", "\"s\"", "\"p\"", "\"q\""] {
            assert!(!text.contains(leaked), "{leaked} leaked: {text}");
        }
        assert_eq!(out["integrations"][0]["host"], "github.com");
        assert_eq!(out["path"], "C:/x");
        assert_eq!(out["patch"], 1);
    }

    #[test]
    fn labels_name_what_claude_will_see() {
        assert_eq!(context_label(&pr_ctx()), "PR #482 o/r");
        let mut board = ScreenContext::page_only(Page::Board);
        assert_eq!(context_label(&board), "Board");
        board.board_filter = Some(BoardFilter {
            blocked: true,
            assigned_to_me: true,
            text: Some("login".into()),
            ..Default::default()
        });
        assert_eq!(context_label(&board), "Board, 3 filters");
        let mut todo = ScreenContext::page_only(Page::Todo);
        todo.summary = "Todo: Send KPIs\nmore".into();
        assert_eq!(context_label(&todo), "Todo: Send KPIs");
        let mut row = ScreenContext::page_only(Page::Board);
        row.focus = Some(EntityRef::Row(RowId::from("r1")));
        assert_eq!(context_label(&row), "Row r1", "no name known: the id");
        row.focus_label = Some("R28 · Fix login".into());
        assert_eq!(context_label(&row), "Row R28 · Fix login");
    }

    /// Acceptance criterion 7: links in answers open the right item.
    #[test]
    fn links_open_items_in_pabrica() {
        assert_eq!(
            parse_link("pabrica://row/row_1"),
            Some(EntityRef::Row(RowId::from("row_1")))
        );
        assert_eq!(
            parse_link("pabrica://todo/t9/"),
            Some(EntityRef::Todo("t9".into()))
        );
        assert_eq!(
            parse_link("https://github.com/o/r/pull/482#discussion_r1"),
            Some(pr_ctx().focus.unwrap())
        );
        assert_eq!(parse_link("pabrica://row/"), None);
        assert_eq!(parse_link("pabrica://nope/x"), None);
        assert_eq!(parse_link("https://example.com/docs"), None);
        assert_eq!(parse_link("https://github.com/o/r/pull/abc"), None);
    }

    #[test]
    fn a_prompt_row_is_titled_by_its_first_line_and_carries_the_whole_prompt() {
        assert_eq!(
            prompt_title("\n  Fix the login page  \nthen test it"),
            "Fix the login page"
        );
        let long = "a".repeat(80);
        assert_eq!(prompt_title(&long), format!("{}...", "a".repeat(60)));
        let cmd = format!(
            "cd /c/Dev && git status --short --branch | head {}",
            "x".repeat(200)
        );
        assert_eq!(full_params(&serde_json::json!({ "command": cmd })), cmd);
        assert!(full_params(&serde_json::json!({ "path": "a" })).contains("\"path\": \"a\""));
        assert_eq!(prompt_title("   "), "");

        let text = "Review this PR\nand add tests where missing";
        let row = prompt_row(text, Some(&pr_ctx()), Some(RepoId::from("app")));
        assert_eq!(row.kind, RowKind::Prompt);
        assert_eq!(row.title, "Review this PR");
        assert_eq!(row.repo, Some(RepoId::from("app")));
        assert!(row.body_md.starts_with(text), "{}", row.body_md);
        assert!(
            row.body_md.contains("Showing: PR #482 o/r"),
            "{}",
            row.body_md
        );
        assert_eq!(prompt_row(text, None, None).body_md, text);
    }

    #[test]
    fn suggestions_follow_the_screen() {
        assert_eq!(suggestions(None)[0], "What is blocked on me?");
        assert!(
            suggestions(Some(&pr_ctx()))
                .iter()
                .any(|s| s.contains("PR"))
        );
        let settings = ScreenContext::page_only(Page::Settings);
        assert!(
            suggestions(Some(&settings))
                .iter()
                .any(|s| s.contains("settings"))
        );
    }

    fn chat(id: &str) -> Chat {
        Chat {
            id: ChatId::from(id),
            title: "t".into(),
            session: SessionId::from("s"),
            allow_writes: false,
            updated_at: chrono::Utc::now(),
            subject: None,
        }
    }

    #[test]
    fn deltas_stream_into_one_answer() {
        let id = ChatId::from("c1");
        let mut c = Conversation {
            chat: Some(chat("c1")),
            ..Default::default()
        };
        c.push_user(&id, "what is blocked on me?", Some("Board".into()));
        assert!(c.busy);
        let call = ToolCallView {
            call_id: "k1".into(),
            method: "board.get".into(),
            params: json!({"filter": {"blocked": true}}),
            state: ToolCallState::Running,
        };
        assert!(!c.apply(&id, &ChatDeltaKind::ToolCall(call.clone())));
        let m = MessageId::from("m1");
        c.apply(
            &id,
            &ChatDeltaKind::Text {
                message: m.clone(),
                text: "Two tasks ".into(),
            },
        );
        c.apply(
            &id,
            &ChatDeltaKind::Text {
                message: m.clone(),
                text: "are blocked.".into(),
            },
        );
        let done = ToolCallView {
            state: ToolCallState::Done,
            ..call
        };
        c.apply(&id, &ChatDeltaKind::ToolCall(done));
        assert!(c.apply(&id, &ChatDeltaKind::Done { message: m.clone() }));

        assert!(!c.busy);
        assert_eq!(c.messages.len(), 2);
        let answer = &c.messages[1];
        assert_eq!(answer.id, m);
        assert_eq!(answer.role, ChatRole::Assistant);
        assert_eq!(answer.text_md, "Two tasks are blocked.");
        assert_eq!(answer.tool_calls.len(), 1);
        assert_eq!(answer.tool_calls[0].state, ToolCallState::Done);
    }

    #[test]
    fn a_second_question_gets_its_own_answer() {
        let id = ChatId::from("c1");
        let mut c = Conversation {
            chat: Some(chat("c1")),
            ..Default::default()
        };
        c.push_user(&id, "one", None);
        c.apply(
            &id,
            &ChatDeltaKind::Text {
                message: "a1".into(),
                text: "first".into(),
            },
        );
        c.apply(
            &id,
            &ChatDeltaKind::Done {
                message: "a1".into(),
            },
        );
        c.push_user(&id, "two", None);
        c.apply(
            &id,
            &ChatDeltaKind::Text {
                message: "a2".into(),
                text: "second".into(),
            },
        );
        let texts: Vec<&str> = c.messages.iter().map(|m| m.text_md.as_str()).collect();
        assert_eq!(texts, ["one", "first", "two", "second"]);
    }

    #[test]
    fn other_chats_and_errors() {
        let id = ChatId::from("c1");
        let mut c = Conversation {
            chat: Some(chat("c1")),
            ..Default::default()
        };
        c.push_user(&id, "q", None);
        let other = ChatId::from("c2");
        assert!(!c.apply(
            &other,
            &ChatDeltaKind::Done {
                message: "x".into()
            }
        ));
        assert!(c.busy);
        assert!(c.apply(
            &id,
            &ChatDeltaKind::Error {
                message: "claude not found".into()
            }
        ));
        assert_eq!(c.error.as_deref(), Some("claude not found"));
        assert!(!c.busy);
    }

    #[test]
    fn a_fresh_session_notice_shows_in_the_chat() {
        let id = ChatId::from("c1");
        let mut c = Conversation {
            chat: Some(chat("c1")),
            ..Default::default()
        };
        let notice = ChatMessage {
            id: "n1".into(),
            chat: id.clone(),
            role: ChatRole::Notice,
            text_md: "This chat is long".into(),
            tool_calls: vec![],
            context_label: None,
            at: chrono::Utc::now(),
            proposals: vec![],
        };
        assert!(!c.apply(&id, &ChatDeltaKind::Notice(notice.clone())));
        assert_eq!(c.messages.last(), Some(&notice));
    }

    #[test]
    fn copy_takes_a_message_text_but_not_notices_or_tool_only_turns() {
        let m = |role, text: &str| ChatMessage {
            id: "m".into(),
            chat: ChatId::from("c1"),
            role,
            text_md: text.into(),
            tool_calls: vec![],
            context_label: None,
            at: chrono::Utc::now(),
            proposals: vec![],
        };
        assert_eq!(
            copy_text(&m(ChatRole::Assistant, "**Yes**, merged.")).as_deref(),
            Some("**Yes**, merged.")
        );
        assert_eq!(
            copy_text(&m(ChatRole::User, "is it merged?")).as_deref(),
            Some("is it merged?")
        );
        assert_eq!(copy_text(&m(ChatRole::Notice, "This chat is long")), None);
        assert_eq!(copy_text(&m(ChatRole::Assistant, "  ")), None);
    }
    #[test]
    fn write_calls_wait_for_you() {
        let id = ChatId::from("c1");
        let mut c = Conversation {
            chat: Some(chat("c1")),
            ..Default::default()
        };
        c.push_user(&id, "split this row", None);
        c.apply(
            &id,
            &ChatDeltaKind::ToolCall(ToolCallView {
                call_id: "w1".into(),
                method: "row.create".into(),
                params: json!({}),
                state: ToolCallState::AwaitingConfirm,
            }),
        );
        assert_eq!(c.pending_confirms().len(), 1);
        assert_eq!(c.pending_confirms()[0].method, "row.create");
    }

    /// Acceptance criterion 1, against a scripted engine on the real channel.
    #[test]
    fn a_sent_message_streams_an_answer_from_the_engine() {
        let (handle, inbox) = EngineHandle::channel();
        let events = handle.subscribe(Topics::of(&[Topic::Chat]));
        let engine = std::thread::spawn(move || {
            let mut sent = None;
            while let Ok(env) = inbox.requests.recv() {
                let reply = match env.command {
                    Command::ChatCreate => Reply::Created { id: "c1".into() },
                    Command::ChatSend {
                        chat,
                        text,
                        context,
                    } => {
                        sent = Some((text, context));
                        for piece in ["Nothing ", "is blocked."] {
                            inbox.bus.publish(Event::ChatDelta {
                                chat: chat.clone(),
                                delta: ChatDeltaKind::Text {
                                    message: "m1".into(),
                                    text: piece.into(),
                                },
                            });
                        }
                        inbox.bus.publish(Event::ChatDelta {
                            chat,
                            delta: ChatDeltaKind::Done {
                                message: "m1".into(),
                            },
                        });
                        let _ = env.reply.send(Ok(Reply::Ok));
                        break;
                    }
                    other => panic!("unexpected {other:?}"),
                };
                let _ = env.reply.send(Ok(reply));
            }
            sent
        });

        let Ok(Reply::Created { id }) = handle.call_blocking(Command::ChatCreate) else {
            panic!("no chat")
        };
        let id = ChatId::from(id);
        let mut c = Conversation {
            chat: Some(chat("c1")),
            ..Default::default()
        };
        let ctx = outgoing_context(Some(&pr_ctx()), true);
        c.push_user(
            &id,
            "what is blocked on me?",
            ctx.as_ref().map(context_label),
        );
        let text = "what is blocked on me?".to_owned();
        handle
            .call_blocking(Command::ChatSend {
                chat: id.clone(),
                text,
                context: ctx.clone(),
            })
            .unwrap();
        while let Ok(Event::ChatDelta { chat, delta }) = events.recv() {
            if c.apply(&chat, &delta) {
                break;
            }
        }
        let (text, context) = engine.join().unwrap().unwrap();
        assert_eq!(text, "what is blocked on me?");
        assert_eq!(context, ctx);
        assert_eq!(c.messages[0].context_label.as_deref(), Some("PR #482 o/r"));
        assert_eq!(c.messages[1].text_md, "Nothing is blocked.");
    }
}

#[cfg(test)]
mod card_tests {
    use super::*;
    use pabrica_core::{ProposedAction, SessionId};

    #[test]
    fn a_card_change_updates_its_answer() {
        let id = ChatId::from("c1");
        let card = |state| Proposal {
            id: "p1".into(),
            action: ProposedAction::Reply {
                thread_id: Some("T1".into()),
                body: "Fixed.".into(),
            },
            state,
            footer: String::new(),
            about: None,
            error: None,
        };
        let mut c = Conversation {
            chat: Some(Chat {
                id: id.clone(),
                title: "PR o/app#7".into(),
                session: SessionId::from("s"),
                allow_writes: false,
                updated_at: chrono::Utc::now(),
                subject: None,
            }),
            messages: vec![ChatMessage {
                id: "m1".into(),
                chat: id.clone(),
                role: ChatRole::Assistant,
                text_md: "Draft below.".into(),
                tool_calls: vec![],
                context_label: None,
                at: chrono::Utc::now(),
                proposals: vec![card(ProposalState::Proposed)],
            }],
            ..Default::default()
        };
        let posted = ChatDeltaKind::Proposal {
            message: "m1".into(),
            proposal: card(ProposalState::Posted),
        };
        assert!(!c.apply(&id, &posted));
        assert_eq!(c.messages[0].proposals[0].state, ProposalState::Posted);
    }
}

#[cfg(test)]
mod plain_words_tests {
    use super::*;
    use pabrica_core::ProposedAction;

    #[test]
    fn plain_words_asks_for_the_same_kind_of_block() {
        let reply = ProposedAction::Reply {
            thread_id: Some("T1".into()),
            body: String::new(),
        };
        let p = plain_words_prompt(&reply, "Fixed it.");
        assert!(p.contains("`pabrica-reply thread=T1`"), "{p}");
        assert!(p.ends_with("````text\nFixed it.\n````"), "{p}");
        let d = ProposedAction::Description {
            body: String::new(),
        };
        assert!(plain_words_prompt(&d, "x").contains("`pabrica-description`"));
    }
}

#[cfg(test)]
mod draft_tests {
    use super::*;

    /// Nothing tells the window that a chat was deleted, but the next list of chats lacks it.
    #[test]
    fn a_draft_goes_with_its_deleted_chat() {
        let mut app = gpui::TestAppContext::single();
        app.update(gpui_component::init);
        let (engine, inbox) = EngineHandle::channel();
        std::thread::spawn(move || {
            while let Ok(r) = inbox.requests.recv() {
                let _ = r.reply.send(Ok(match r.command {
                    Command::ChatList => Reply::Chats(Vec::new()),
                    _ => Reply::Ok,
                }));
            }
        });
        let (panel, cx) = app.add_window_view(|window, cx| ChatPanel::new(engine, window, cx));
        cx.run_until_parked();
        let chat: Chat = serde_json::from_value(serde_json::json!({
            "id": "c1", "title": "t", "session": "s1", "updated_at": "2026-12-23T00:00:00Z",
        }))
        .unwrap();
        let mut names =
            |listed: bool| {
                panel.update_in(cx, |p, window, cx| {
                let card = serde_json::json!({
                    "id": "p1", "state": "proposed", "action": { "kind": "reply", "body": "draft" },
                });
                p.convo.chat = Some(chat.clone());
                let m = p.convo.answer(&chat.id, Some(&"m1".into()));
                m.proposals = vec![serde_json::from_value(card).unwrap()];
                p.sync_drafts(window, cx);
                let (_, d) = p.drafts.values().next().unwrap().clone();
                d.update(cx, |d, cx| d.set_value("my words", window, cx));
                p.convo = Conversation::default();
                p.chats = if listed { vec![chat.clone()] } else { Vec::new() };
                p.refresh_chats(cx);
            });
                for _ in 0..40 {
                    cx.run_until_parked();
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                cx.update(|_, _| {});
                cx.update(|_, cx| crate::unsaved::names(cx))
            };
        // A chat newer than the list is not a deleted one.
        assert_eq!(names(false), ["a draft in the chat"]);
        assert!(names(true).is_empty());
    }

    /// An edited card counts as unsaved, but not for ever: the API could never quit pabrica again.
    #[test]
    fn a_finished_card_is_not_unsaved_text() {
        let states = [("failed", true), ("posted", false), ("rejected", false)];
        // Also when I have gone to another chat meanwhile.
        for ((state, unsaved), left) in states.iter().flat_map(|s| [(*s, false), (*s, true)]) {
            let mut app = gpui::TestAppContext::single();
            app.update(gpui_component::init);
            let (engine, _inbox) = EngineHandle::channel();
            let empty =
                |_: &mut Window, cx: &mut Context<gpui_component::Root>| cx.new(|_| gpui::Empty);
            let (_, cx) = app.add_window_view(|window, cx| {
                let v = empty(window, cx);
                gpui_component::Root::new(v, window, cx)
            });
            let panel = cx.update(|window, cx| cx.new(|cx| ChatPanel::new(engine, window, cx)));
            let chat = ChatId::from("c1");
            let card = |state: &str| -> pabrica_core::Proposal {
                serde_json::from_value(serde_json::json!({
                    "id": "p1", "state": state,
                    "action": { "kind": "reply", "body": "draft" },
                }))
                .unwrap()
            };
            panel.update_in(cx, |p, window, cx| {
                p.convo.chat = serde_json::from_value(serde_json::json!({
                    "id": "c1", "title": "t", "session": "s1", "updated_at": "2026-12-23T00:00:00Z",
                }))
                .unwrap();
                p.convo.answer(&chat, Some(&"m1".into())).proposals = vec![card("proposed")];
                p.sync_drafts(window, cx);
                let (_, d) = p.drafts.values().next().unwrap().clone();
                d.update(cx, |d, cx| d.set_value("my words", window, cx));
            });
            let names = |cx: &mut gpui::VisualTestContext| {
                cx.update(|_, _| {});
                cx.update(|_, cx| crate::unsaved::names(cx))
            };
            assert_eq!(names(cx), ["a draft in the chat"]);
            panel.update(cx, |p, cx| {
                if left {
                    p.convo = Conversation::default();
                }
                let delta = ChatDeltaKind::Proposal {
                    message: "m1".into(),
                    proposal: card(state),
                };
                p.on_event(
                    Event::ChatDelta {
                        chat: chat.clone(),
                        delta,
                    },
                    cx,
                );
            });
            assert_eq!(names(cx).len() == 1, unsaved, "{state} {left}");
        }
    }

    #[test]
    fn slash_opens_your_chats_with_the_keys_in_the_filter_box() {
        crate::link_picker::on_page(
            |window, cx| {
                let engine = pabrica_core::fixtures::FakeEngine::start();
                cx.new(|cx| ChatPanel::new(engine, window, cx))
            },
            |panel, cx| {
                panel.update(cx, |p, _| {
                    p.chats = ["Jam on the board", "Kiwi numbers"]
                        .map(|t| Chat {
                            id: ChatId::from(t),
                            title: t.into(),
                            session: pabrica_core::SessionId::from("s"),
                            allow_writes: false,
                            updated_at: Default::default(),
                            subject: None,
                        })
                        .into();
                    p.convo.error = None;
                });
                cx.simulate_keystrokes("/");
                assert!(crate::link_picker::is_open(cx));
                // `k` and `j` are letters in the box. The fake engine has no chats to give.
                cx.simulate_keystrokes("k i w i enter");
                assert!(!crate::link_picker::is_open(cx));
                crate::link_picker::settle_engine(cx);
                assert!(
                    panel.read_with(cx, |p, _| p.convo.error.is_some()),
                    "asked for it"
                );
            },
        );
    }
}

#[cfg(test)]
#[path = "chat_cut_tests.rs"]
mod cut_tests;
