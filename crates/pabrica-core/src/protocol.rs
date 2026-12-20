//! The one protocol the UI and the control API both speak to the engine.
//!
//! `Command` serializes as `{"method": "board.get", "params": {...}}`, so its serde names
//! are the API method names.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::actions::*;
use crate::board::*;
use crate::demo::*;
use crate::devops::*;
use crate::history::*;
use crate::ids::*;
use crate::incident::*;
use crate::integration::*;
use crate::model::*;
use crate::notify::*;
use crate::refs::*;
use crate::screen::*;
use crate::search::*;
use crate::theme::*;
use crate::todo::*;
use crate::usage::*;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Command {
    // ---- board ----
    #[serde(rename = "board.get")]
    BoardGet {
        #[serde(default)]
        filter: BoardFilter,
    },

    // ---- row ----
    #[serde(rename = "row.get")]
    RowGet { id: RowId },
    /// The row's folder (worktree, clone or repo), made ready first; for the Files tab.
    #[serde(rename = "row.folder")]
    RowFolder { id: RowId },
    #[serde(rename = "row.create")]
    RowCreate(NewRow),
    #[serde(rename = "row.update")]
    RowUpdate { id: RowId, patch: RowPatch },
    /// Moves the row above `before`, or to the bottom when `None`.
    #[serde(rename = "row.move")]
    RowMove {
        id: RowId,
        #[serde(default)]
        before: Option<RowId>,
    },
    #[serde(rename = "row.close")]
    RowClose { id: RowId },
    #[serde(rename = "row.reopen")]
    RowReopen { id: RowId },
    /// Queues a Split task for the architect.
    #[serde(rename = "row.split")]
    RowSplit { id: RowId },

    // ---- task ----
    #[serde(rename = "task.get")]
    TaskGet { id: TaskId },
    #[serde(rename = "task.create")]
    TaskCreate(NewTask),
    #[serde(rename = "task.update")]
    TaskUpdate { id: TaskId, patch: TaskPatch },
    #[serde(rename = "task.close")]
    TaskClose {
        id: TaskId,
        resolution: Resolution,
        #[serde(default)]
        note: Option<String>,
    },
    #[serde(rename = "task.reopen")]
    TaskReopen {
        id: TaskId,
        #[serde(default)]
        note: Option<String>,
    },
    /// An agent reports it finished.
    #[serde(rename = "task.complete")]
    TaskComplete {
        id: TaskId,
        summary: String,
        #[serde(default)]
        artifacts: Vec<NewArtifact>,
    },
    /// An agent asks the human a question and stops.
    #[serde(rename = "task.block")]
    TaskBlock { id: TaskId, question: String },
    /// A Validate agent found the bug still there: its task closes with `findings`, and the
    /// row's Fix task runs again with them, followed by the phases after it.
    #[serde(rename = "task.fail")]
    TaskFail { id: TaskId, findings: String },
    /// The human answers a blocked task.
    #[serde(rename = "task.reply")]
    TaskReply { id: TaskId, text: String },
    /// The human starts a task assigned to them.
    #[serde(rename = "task.start")]
    TaskStart { id: TaskId },
    /// "Not yet" on a Merge task: hide it from the queue and notifications until `until`.
    #[serde(rename = "task.snooze")]
    TaskSnooze { id: TaskId, until: Timestamp },
    /// The human picks who does a task: an agent id, `me` (no agent picks it up), or `null`
    /// to let the orchestrator choose. Agents may not call it.
    #[serde(rename = "task.assign")]
    TaskAssign {
        id: TaskId,
        #[serde(default)]
        agent: Option<AgentId>,
    },
    /// The human drags a task to a column: `waiting` (back to the queue, stopping its agent),
    /// `in_progress` (I work on it now) or `closed` (done).
    #[serde(rename = "task.move")]
    TaskMove { id: TaskId, to: TaskStatus },
    /// The human decides a blocked Triage comment task: `fix` hands the agent's verdict back as
    /// an Address comment task, which fixes, replies and resolves; otherwise it is dismissed.
    /// On a blocked bug Plan, `fix` approves it (`note` becomes a decision) and false sends it
    /// back with `note`. On a blocked Fill in TFS, `fix` writes the draft and false discards it.
    /// Agents may not call it.
    #[serde(rename = "task.triage")]
    TaskTriage {
        id: TaskId,
        fix: bool,
        #[serde(default)]
        note: Option<String>,
    },

    // ---- agent / session ----
    #[serde(rename = "agent.list")]
    AgentList,
    #[serde(rename = "session.list")]
    SessionList {
        #[serde(default)]
        task: Option<TaskId>,
    },
    #[serde(rename = "session.transcript")]
    SessionTranscript {
        id: SessionId,
        /// Only events after this sequence number.
        #[serde(default)]
        after: Option<u64>,
    },
    /// Allow or deny a pending permission request.
    #[serde(rename = "session.permission")]
    SessionPermission {
        id: SessionId,
        request_id: String,
        allow: bool,
        #[serde(default)]
        note: Option<String>,
    },

    // ---- artifact / decision ----
    #[serde(rename = "artifact.add")]
    ArtifactAdd(NewArtifact),
    #[serde(rename = "artifact.list")]
    ArtifactList { row: RowId },
    #[serde(rename = "decision.add")]
    DecisionAdd(NewDecision),
    #[serde(rename = "decision.list")]
    DecisionList { row: RowId },
    /// My verdict on one decision of a YOLO row's Signoff (U9). A reject sends its task back.
    #[serde(rename = "decision.review")]
    DecisionReview {
        id: DecisionId,
        accept: bool,
        #[serde(default)]
        note: Option<String>,
    },

    // ---- todo ----
    #[serde(rename = "todo.list")]
    TodoList {
        #[serde(default)]
        filter: TodoFilter,
    },
    #[serde(rename = "todo.create")]
    TodoCreate(NewTodo),
    #[serde(rename = "todo.update")]
    TodoUpdate { id: TodoId, patch: TodoPatch },
    #[serde(rename = "todo.done")]
    TodoDone {
        id: TodoId,
        #[serde(default = "yes")]
        done: bool,
    },
    #[serde(rename = "todo.delete")]
    TodoDelete { id: TodoId },
    /// Turns a todo into a personal row and links the two.
    #[serde(rename = "todo.promote")]
    TodoPromote { id: TodoId },
    #[serde(rename = "reminder.set")]
    ReminderSet { todo: TodoId, when: ReminderWhen },
    #[serde(rename = "reminder.snooze")]
    ReminderSnooze { id: ReminderId, until: Timestamp },
    #[serde(rename = "reminder.delete")]
    ReminderDelete { id: ReminderId },
    /// Stores bytes under `<data>/attachments/<todo>/` and returns the `attachment://` URL.
    #[serde(rename = "attachment.add")]
    AttachmentAdd {
        todo: TodoId,
        name: String,
        bytes: Vec<u8>,
    },

    // ---- search / history ----
    #[serde(rename = "search")]
    Search(SearchQuery),
    #[serde(rename = "search.remote")]
    SearchRemote {
        text: String,
        /// Empty means every provider.
        #[serde(default)]
        providers: Vec<ProviderId>,
    },
    #[serde(rename = "history.record")]
    HistoryRecord { target: EntityRef },
    #[serde(rename = "history.list")]
    HistoryList {
        #[serde(default)]
        filter: HistoryFilter,
    },
    #[serde(rename = "history.recent")]
    HistoryRecent {
        #[serde(default = "fifteen")]
        limit: u32,
    },
    #[serde(rename = "history.pin")]
    HistoryPin { target: EntityRef, pinned: bool },
    #[serde(rename = "history.clear")]
    HistoryClear {
        #[serde(default)]
        before: Option<Timestamp>,
    },

    // ---- integration ----
    #[serde(rename = "pr.get")]
    PrGet {
        pr: PrRef,
        #[serde(default)]
        fresh: bool,
    },
    #[serde(rename = "pr.refresh")]
    PrRefresh { pr: PrRef },
    #[serde(rename = "pr.mark_ready")]
    PrMarkReady { pr: PrRef },
    /// Only from the app window, and always asks the human first.
    #[serde(rename = "pr.merge")]
    PrMerge {
        pr: PrRef,
        #[serde(default = "squash")]
        method: MergeMethod,
    },
    /// The PR's diff against its base, cut at about 200 KB.
    #[serde(rename = "pr.diff")]
    PrDiff { pr: PrRef },
    #[serde(rename = "workitem.get")]
    WorkItemGet {
        wi: WorkItemRef,
        #[serde(default)]
        fresh: bool,
    },
    /// An image a PR, issue or work item body shows, fetched with that account's sign-in.
    #[serde(rename = "image.get")]
    ImageGet { provider: ProviderId, url: String },
    #[serde(rename = "integration.status")]
    IntegrationStatus,
    #[serde(rename = "integration.test")]
    IntegrationTest { draft: IntegrationDraft },

    // ---- config / secrets / theme ----
    #[serde(rename = "config.get")]
    ConfigGet,
    /// A JSON merge patch over the config.
    #[serde(rename = "config.patch")]
    ConfigPatch { patch: serde_json::Value },
    #[serde(rename = "config.problems")]
    ConfigProblems,
    #[serde(rename = "secret.set")]
    SecretSet { key: SecretKey, value: String },
    #[serde(rename = "secret.delete")]
    SecretDelete { key: SecretKey },
    /// Which secrets are set. Never returns values.
    #[serde(rename = "secret.status")]
    SecretStatus {
        #[serde(default)]
        keys: Vec<SecretKey>,
    },
    #[serde(rename = "theme.list")]
    ThemeList,
    #[serde(rename = "theme.get")]
    ThemeGet {
        /// Defaults to the active theme.
        #[serde(default)]
        name: Option<String>,
    },
    #[serde(rename = "theme.set")]
    ThemeSet { name: String },
    #[serde(rename = "theme.save")]
    ThemeSave(Box<Theme>),
    #[serde(rename = "autostart.get")]
    AutostartGet,
    #[serde(rename = "autostart.set")]
    AutostartSet { enabled: bool },
    #[serde(rename = "cache.clear")]
    CacheClear,

    // ---- usage ----
    /// Claude usage of the sessions pabrica ran, over a range.
    #[serde(rename = "usage.summary")]
    UsageSummary {
        #[serde(default)]
        range: UsageRange,
    },

    // ---- action log ----
    /// Logged actions, newest first.
    #[serde(rename = "actions.list")]
    ActionsList(ActionFilter),
    /// The window logs something that sends no other command, such as a shortcut.
    #[serde(rename = "actions.record")]
    ActionLog {
        kind: ActionKind,
        name: String,
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        payload: serde_json::Value,
    },

    // ---- devops (read-only Kubernetes and CloudWatch reads) ----
    #[serde(rename = "devops.pods")]
    DevopsPods {
        #[serde(default)]
        filter: PodFilter,
    },
    #[serde(rename = "devops.pod")]
    DevopsPod {
        context: String,
        namespace: String,
        name: String,
        /// Log lines per container.
        #[serde(default = "hundred")]
        tail: u32,
    },
    #[serde(rename = "devops.logs.query")]
    DevopsLogsQuery(LogQuery),
    /// Every line carrying trace `id`, over the query's sources and time range.
    #[serde(rename = "devops.trace")]
    DevopsTrace {
        id: String,
        #[serde(default)]
        query: LogQuery,
    },

    // ---- PagerDuty incidents ----
    /// Open incidents from the last poll, plus resolved ones that still have an open row.
    #[serde(rename = "incident.list")]
    IncidentList,
    /// App window only: acknowledge or resolve an incident in PagerDuty. `id` is its PagerDuty id or its row.
    #[serde(rename = "incident.set_status")]
    IncidentSetStatus { id: String, status: IncidentStatus },
    /// Checks a PagerDuty token: `token`, else the saved one.
    #[serde(rename = "pagerduty.test")]
    PagerdutyTest {
        #[serde(default)]
        token: Option<String>,
    },

    // ---- orchestrator ----
    #[serde(rename = "orchestrator.status")]
    OrchestratorStatus,
    #[serde(rename = "orchestrator.pause")]
    OrchestratorPause,
    #[serde(rename = "orchestrator.resume")]
    OrchestratorResume,

    // ---- notifications ----
    #[serde(rename = "notification.list")]
    NotificationList {
        #[serde(default)]
        unread_only: bool,
        #[serde(default = "hundred")]
        limit: u32,
    },
    #[serde(rename = "notification.read")]
    NotificationRead { ids: Vec<NotificationId> },
    #[serde(rename = "notification.dismiss")]
    NotificationDismiss { id: NotificationId },
    #[serde(rename = "notification.snooze")]
    NotificationSnooze {
        id: NotificationId,
        until: Timestamp,
    },
    /// Raise a custom notification, e.g. from a script.
    #[serde(rename = "notify")]
    Notify {
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        target: Option<EntityRef>,
    },
    #[serde(rename = "dnd.set")]
    DndSet {
        #[serde(default)]
        until: Option<Timestamp>,
    },

    // ---- chat ----
    #[serde(rename = "chat.list")]
    ChatList,
    #[serde(rename = "chat.create")]
    ChatCreate,
    #[serde(rename = "chat.get")]
    ChatGet { id: ChatId },
    #[serde(rename = "chat.send")]
    ChatSend {
        chat: ChatId,
        text: String,
        #[serde(default)]
        context: Option<ScreenContext>,
    },
    #[serde(rename = "chat.confirm")]
    ChatConfirm {
        chat: ChatId,
        call_id: String,
        allow: bool,
    },
    #[serde(rename = "chat.stop")]
    ChatStop { chat: ChatId },
    #[serde(rename = "chat.delete")]
    ChatDelete { id: ChatId },
    #[serde(rename = "chat.set_allow_writes")]
    ChatSetAllowWrites { chat: ChatId, allow: bool },
    /// The chat about a PR or work item, made on first use.
    #[serde(rename = "chat.for")]
    ChatFor { target: EntityRef },
    /// App window only: post a card's draft (with my edits in `body`), or reject it.
    #[serde(rename = "chat.approve")]
    ChatApprove {
        chat: ChatId,
        message: MessageId,
        proposal: String,
        approve: bool,
        #[serde(default)]
        body: Option<String>,
    },

    // ---- terminal ----
    #[serde(rename = "terminal.open")]
    TerminalOpen {
        target: TerminalTarget,
        size: PtySize,
    },
    #[serde(rename = "terminal.input")]
    TerminalInput { id: TerminalId, bytes: Vec<u8> },
    #[serde(rename = "terminal.resize")]
    TerminalResize { id: TerminalId, size: PtySize },
    #[serde(rename = "terminal.close")]
    TerminalClose { id: TerminalId },

    // ---- app ----
    #[serde(rename = "app.focus")]
    AppFocus,
    #[serde(rename = "app.navigate")]
    AppNavigate { route: Route },
    /// Runs a named UI action, as its key or the search list would.
    #[serde(rename = "app.action")]
    AppAction { name: String },
    /// What is on screen now.
    #[serde(rename = "app.screen")]
    AppScreen,
    /// The GUI reports what is on screen, so `app.screen` can answer.
    #[serde(rename = "app.screen_set")]
    AppScreenSet { context: ScreenContext },
    /// The board filter saved for the next start.
    #[serde(rename = "app.board_filter")]
    AppBoardFilter,
    /// The GUI saves the board filter in the store, not in `config.yaml`.
    #[serde(rename = "app.board_filter_set")]
    AppBoardFilterSet { filter: BoardFilter },
    /// Repos by how often rows use them, most used first (`rules::repo_ranking`).
    #[serde(rename = "app.repo_ranking")]
    AppRepoRanking,
    /// Answer to an `Event::ConfirmRequest`.
    #[serde(rename = "app.confirm")]
    AppConfirm {
        id: String,
        allow: bool,
        /// Also allow the rest of this API connection's calls that need my OK, for 10 minutes.
        #[serde(default)]
        for_connection: bool,
    },
    /// Streams events; the API server handles it, the engine never sees it.
    #[serde(rename = "events.subscribe")]
    EventsSubscribe {
        #[serde(default)]
        topics: Topics,
    },
    #[serde(rename = "version")]
    Version,

    // ---- demo profile only (U6) ----
    #[serde(rename = "demo")]
    Demo(DemoCommand),
}

fn yes() -> bool {
    true
}
fn fifteen() -> u32 {
    15
}
fn hundred() -> u32 {
    100
}
fn squash() -> MergeMethod {
    MergeMethod::Squash
}

/// Name and one-line help for a method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MethodInfo {
    pub name: &'static str,
    pub help: &'static str,
    /// Changes state. Chat sessions ask before running these.
    pub writes: bool,
}

const fn m(name: &'static str, help: &'static str, writes: bool) -> MethodInfo {
    MethodInfo { name, help, writes }
}

impl Command {
    /// Every method, with help, in the order `--list` prints them.
    pub const METHODS: &'static [MethodInfo] = &[
        m(
            "board.get",
            "The board: rows, tasks and counts, filtered",
            false,
        ),
        m(
            "row.get",
            "One row with tasks, artifacts, decisions and linked todos",
            false,
        ),
        m(
            "row.folder",
            "The folder a row works in, made ready first (a worktree or clone may be created)",
            true,
        ),
        m(
            "row.create",
            "Create a row; its pipeline tasks are added. `start`: \"auto\" (from its PR) or {\"step\":\"develop\"}",
            true,
        ),
        m(
            "row.update",
            "Change a row's title, body, hold, repo, PR or work item",
            true,
        ),
        m(
            "row.move",
            "Move a row above another, changing its priority",
            true,
        ),
        m("row.close", "Close a row and cancel its open tasks", true),
        m("row.reopen", "Reopen a closed row", true),
        m(
            "row.split",
            "Queue a Split task so the architect splits the row",
            true,
        ),
        m(
            "task.get",
            "One task with its row, session and artifacts",
            false,
        ),
        m("task.create", "Add a task to a row", true),
        m(
            "task.update",
            "Change a task's title, body, assignee, dependencies or order",
            true,
        ),
        m(
            "task.close",
            "Close a task as done, cancelled or superseded",
            true,
        ),
        m("task.reopen", "Reopen a closed task", true),
        m(
            "task.complete",
            "Agents: report a task finished, with a summary and artifacts",
            true,
        ),
        m(
            "task.block",
            "Agents: ask the human a question and stop",
            true,
        ),
        m(
            "task.fail",
            "Validate agents: the fix does not work; send it back to Fix with your findings",
            true,
        ),
        m("task.reply", "Answer a blocked task", true),
        m("task.start", "Start a task assigned to you", true),
        m("task.snooze", "Snooze a task until a time", true),
        m(
            "task.assign",
            "Assign a task to an agent or me, or null to let the orchestrator pick",
            true,
        ),
        m(
            "task.move",
            "Move a task to waiting, in_progress (mine, now) or closed, stopping its agent",
            true,
        ),
        m(
            "task.triage",
            "Decide a triaged review comment: fix it (an agent applies the verdict) or dismiss it",
            true,
        ),
        m("agent.list", "The agent roster", false),
        m(
            "session.list",
            "Claude sessions, optionally for one task",
            false,
        ),
        m("session.transcript", "A session's recorded events", false),
        m(
            "session.permission",
            "App window only: allow or deny a session's permission request",
            true,
        ),
        m("artifact.add", "Record an artifact on a row", true),
        m("artifact.list", "A row's artifacts", false),
        m("decision.add", "Record a decision on a row", true),
        m("decision.list", "A row's decisions", false),
        m(
            "decision.review",
            "App window only: accept or reject a decision on a YOLO row's Signoff",
            true,
        ),
        m("todo.list", "Your todos with their reminders", false),
        m(
            "todo.create",
            "Add a todo, with optional due date, links and reminders",
            true,
        ),
        m("todo.update", "Change a todo", true),
        m("todo.done", "Mark a todo done or not done", true),
        m(
            "todo.delete",
            "Delete a todo, its reminders and attachments",
            true,
        ),
        m("todo.promote", "Turn a todo into a personal row", true),
        m("reminder.set", "Add a reminder to a todo", true),
        m("reminder.snooze", "Snooze a reminder until a time", true),
        m("reminder.delete", "Delete a reminder", true),
        m("attachment.add", "Attach a file to a todo", true),
        m("search", "Search everything in the local index", false),
        m(
            "search.remote",
            "Search GitHub, GitLab and Azure DevOps",
            false,
        ),
        m("history.record", "Record that you opened something", true),
        m("history.list", "Things you opened, newest first", false),
        m(
            "history.recent",
            "Distinct recent items, pinned first",
            false,
        ),
        m("history.pin", "Pin or unpin a recent item", true),
        m("history.clear", "Clear history, keeping pinned items", true),
        m(
            "pr.get",
            "A pull request's detail from cache, refreshed in the background when over 60 s old; fresh asks the host now",
            false,
        ),
        m("pr.refresh", "Poll one pull request now", false),
        m(
            "pr.mark_ready",
            "App window only: mark a draft pull request ready for review",
            true,
        ),
        m(
            "pr.merge",
            "App window only: merge a pull request after asking the human",
            true,
        ),
        m(
            "pr.diff",
            "A pull request's diff against its base, cut at about 200 KB",
            false,
        ),
        m(
            "workitem.get",
            "A work item's detail from cache, refreshed in the background when over 2 min old; fresh asks the host now",
            false,
        ),
        m(
            "image.get",
            "An upload or attachment image from that account's host, bytes in base64. Not from agent sessions or chats",
            false,
        ),
        m(
            "integration.status",
            "Health of each connected account",
            false,
        ),
        m(
            "integration.test",
            "Test an account's settings without saving them",
            false,
        ),
        m("config.get", "The current config", false),
        m(
            "config.patch",
            "Apply a JSON merge patch to the config",
            true,
        ),
        m("config.problems", "Problems in config.yaml", false),
        m("secret.set", "Store a token in the OS keystore", true),
        m("secret.delete", "Remove a token from the OS keystore", true),
        m(
            "secret.status",
            "Which tokens are set; never their values",
            false,
        ),
        m("theme.list", "Available themes", false),
        m("theme.get", "A theme, or the active one", false),
        m("theme.set", "Switch the active theme", true),
        m("theme.save", "Write a theme file", true),
        m("autostart.get", "Whether pabrica starts at login", false),
        m("autostart.set", "Start pabrica at login, or not", true),
        m("cache.clear", "Clear the HTTP cache", true),
        m(
            "usage.summary",
            "Claude tokens and cost by model, operation, row and day",
            false,
        ),
        m(
            "actions.list",
            "Logged actions, newest first: filter by since, until, actor, kind, name, limit",
            false,
        ),
        m(
            "actions.record",
            "Log an action that sends no other command, such as a shortcut",
            false,
        ),
        m(
            "devops.pods",
            "Kubernetes pods across the configured contexts",
            false,
        ),
        m(
            "devops.pod",
            "One pod: its containers, recent events and the last log lines",
            false,
        ),
        m(
            "devops.logs.query",
            "Search CloudWatch log groups and merge them into one timeline by time",
            false,
        ),
        m(
            "devops.trace",
            "Every CloudWatch line for one trace id, across the chosen sources",
            false,
        ),
        m(
            "incident.list",
            "PagerDuty incidents from the last poll, with the row that tracks each",
            false,
        ),
        m(
            "incident.set_status",
            "App window only: acknowledge or resolve a PagerDuty incident",
            true,
        ),
        m(
            "pagerduty.test",
            "Check a PagerDuty token and say whose it is",
            false,
        ),
        m(
            "orchestrator.status",
            "Queue state, running agents and limits",
            false,
        ),
        m(
            "orchestrator.pause",
            "Stop agents picking up new work",
            true,
        ),
        m("orchestrator.resume", "Let agents pick up work again", true),
        m("notification.list", "The notification feed", false),
        m("notification.read", "Mark notifications read", true),
        m("notification.dismiss", "Dismiss a notification", true),
        m(
            "notification.snooze",
            "Snooze a notification until a time",
            true,
        ),
        m("notify", "Raise a custom notification", true),
        m(
            "dnd.set",
            "Turn do-not-disturb on until a time, or off",
            true,
        ),
        m("chat.list", "Past Ask Claude chats", false),
        m("chat.create", "Start a new chat", true),
        m("chat.get", "A chat with its messages", false),
        m("chat.send", "Send a message to a chat", true),
        m(
            "chat.confirm",
            "Allow or deny a chat's pending change",
            true,
        ),
        m("chat.stop", "Stop a chat's running answer", true),
        m("chat.delete", "Delete a chat", true),
        m(
            "chat.set_allow_writes",
            "Let a chat make changes without asking",
            true,
        ),
        m(
            "chat.for",
            "The chat about a PR or work item, made on first use",
            true,
        ),
        m(
            "chat.approve",
            "App window only: post a chat card's draft to the PR or work item, or reject it",
            true,
        ),
        m(
            "terminal.open",
            "Open a terminal on a session or a row's workspace",
            true,
        ),
        m("terminal.input", "Send bytes to a terminal", true),
        m("terminal.resize", "Resize a terminal", true),
        m("terminal.close", "Close a terminal", true),
        m("app.focus", "Bring the window to the front", false),
        m("app.navigate", "Open a page or an item in the GUI", false),
        m(
            "app.action",
            "Run a named UI action in the GUI, as its key would, e.g. pabrica::ShowTodo or board::CloseRow",
            false,
        ),
        m("app.screen", "What is on screen now", false),
        m(
            "app.screen_set",
            "GUI only: report what is on screen",
            false,
        ),
        m(
            "app.board_filter",
            "The board filter saved for the next start",
            false,
        ),
        m(
            "app.board_filter_set",
            "GUI only: save the board filter for the next start",
            true,
        ),
        m(
            "app.repo_ranking",
            "Repos by how often rows use them, most used first",
            false,
        ),
        m(
            "app.confirm",
            "App window only: answer a confirmation request",
            true,
        ),
        m(
            "events.subscribe",
            "Stream events, one JSON object per line",
            false,
        ),
        m("version", "pabrica's version", false),
        m(
            "demo",
            "Demo profile window only: inject events and drive simulated agents",
            true,
        ),
    ];

    /// The API method name. Matches the serde tag.
    pub fn method(&self) -> &'static str {
        use Command::*;
        match self {
            BoardGet { .. } => "board.get",
            RowGet { .. } => "row.get",
            RowFolder { .. } => "row.folder",
            RowCreate(_) => "row.create",
            RowUpdate { .. } => "row.update",
            RowMove { .. } => "row.move",
            RowClose { .. } => "row.close",
            RowReopen { .. } => "row.reopen",
            RowSplit { .. } => "row.split",
            TaskGet { .. } => "task.get",
            TaskCreate(_) => "task.create",
            TaskUpdate { .. } => "task.update",
            TaskClose { .. } => "task.close",
            TaskReopen { .. } => "task.reopen",
            TaskComplete { .. } => "task.complete",
            TaskBlock { .. } => "task.block",
            TaskFail { .. } => "task.fail",
            TaskReply { .. } => "task.reply",
            TaskSnooze { .. } => "task.snooze",
            TaskAssign { .. } => "task.assign",
            TaskMove { .. } => "task.move",
            TaskTriage { .. } => "task.triage",
            TaskStart { .. } => "task.start",
            AgentList => "agent.list",
            SessionList { .. } => "session.list",
            SessionTranscript { .. } => "session.transcript",
            SessionPermission { .. } => "session.permission",
            ArtifactAdd(_) => "artifact.add",
            ArtifactList { .. } => "artifact.list",
            DecisionAdd(_) => "decision.add",
            DecisionList { .. } => "decision.list",
            DecisionReview { .. } => "decision.review",
            TodoList { .. } => "todo.list",
            TodoCreate(_) => "todo.create",
            TodoUpdate { .. } => "todo.update",
            TodoDone { .. } => "todo.done",
            TodoDelete { .. } => "todo.delete",
            TodoPromote { .. } => "todo.promote",
            ReminderSet { .. } => "reminder.set",
            ReminderSnooze { .. } => "reminder.snooze",
            ReminderDelete { .. } => "reminder.delete",
            AttachmentAdd { .. } => "attachment.add",
            Search(_) => "search",
            SearchRemote { .. } => "search.remote",
            HistoryRecord { .. } => "history.record",
            HistoryList { .. } => "history.list",
            HistoryRecent { .. } => "history.recent",
            HistoryPin { .. } => "history.pin",
            HistoryClear { .. } => "history.clear",
            PrGet { .. } => "pr.get",
            PrRefresh { .. } => "pr.refresh",
            PrMarkReady { .. } => "pr.mark_ready",
            PrMerge { .. } => "pr.merge",
            PrDiff { .. } => "pr.diff",
            WorkItemGet { .. } => "workitem.get",
            ImageGet { .. } => "image.get",
            IntegrationStatus => "integration.status",
            IntegrationTest { .. } => "integration.test",
            ConfigGet => "config.get",
            ConfigPatch { .. } => "config.patch",
            ConfigProblems => "config.problems",
            SecretSet { .. } => "secret.set",
            SecretDelete { .. } => "secret.delete",
            SecretStatus { .. } => "secret.status",
            ThemeList => "theme.list",
            ThemeGet { .. } => "theme.get",
            ThemeSet { .. } => "theme.set",
            ThemeSave(_) => "theme.save",
            AutostartGet => "autostart.get",
            AutostartSet { .. } => "autostart.set",
            CacheClear => "cache.clear",
            UsageSummary { .. } => "usage.summary",
            ActionsList(_) => "actions.list",
            ActionLog { .. } => "actions.record",
            DevopsPods { .. } => "devops.pods",
            DevopsPod { .. } => "devops.pod",
            DevopsLogsQuery(_) => "devops.logs.query",
            DevopsTrace { .. } => "devops.trace",
            IncidentList => "incident.list",
            IncidentSetStatus { .. } => "incident.set_status",
            PagerdutyTest { .. } => "pagerduty.test",
            OrchestratorStatus => "orchestrator.status",
            OrchestratorPause => "orchestrator.pause",
            OrchestratorResume => "orchestrator.resume",
            NotificationList { .. } => "notification.list",
            NotificationRead { .. } => "notification.read",
            NotificationDismiss { .. } => "notification.dismiss",
            NotificationSnooze { .. } => "notification.snooze",
            Notify { .. } => "notify",
            DndSet { .. } => "dnd.set",
            ChatList => "chat.list",
            ChatCreate => "chat.create",
            ChatGet { .. } => "chat.get",
            ChatSend { .. } => "chat.send",
            ChatConfirm { .. } => "chat.confirm",
            ChatStop { .. } => "chat.stop",
            ChatDelete { .. } => "chat.delete",
            ChatSetAllowWrites { .. } => "chat.set_allow_writes",
            ChatFor { .. } => "chat.for",
            ChatApprove { .. } => "chat.approve",
            TerminalOpen { .. } => "terminal.open",
            TerminalInput { .. } => "terminal.input",
            TerminalResize { .. } => "terminal.resize",
            TerminalClose { .. } => "terminal.close",
            AppFocus => "app.focus",
            AppNavigate { .. } => "app.navigate",
            AppAction { .. } => "app.action",
            AppScreen => "app.screen",
            AppScreenSet { .. } => "app.screen_set",
            AppBoardFilter => "app.board_filter",
            AppBoardFilterSet { .. } => "app.board_filter_set",
            AppRepoRanking => "app.repo_ranking",
            AppConfirm { .. } => "app.confirm",
            EventsSubscribe { .. } => "events.subscribe",
            Version => "version",
            Demo(_) => "demo",
        }
    }

    pub fn info(name: &str) -> Option<&'static MethodInfo> {
        Self::METHODS.iter().find(|m| m.name == name)
    }

    /// True for methods that change state.
    pub fn writes(&self) -> bool {
        Self::info(self.method()).is_some_and(|m| m.writes)
    }

    /// Methods only the app window may call: "only I merge" (D11) and my own approvals.
    pub const UI_ONLY: [&'static str; 8] = [
        "pr.merge",
        "incident.set_status",
        "chat.approve",
        "pr.mark_ready",
        "app.confirm",
        "session.permission",
        "decision.review",
        "demo",
    ];

    pub fn ui_only(&self) -> bool {
        Self::UI_ONLY.contains(&self.method())
    }

    /// Builds a command from an API method name and its params (`null` or absent for none).
    pub fn from_method(method: &str, params: serde_json::Value) -> Result<Command, EngineError> {
        if Self::info(method).is_none() {
            return Err(EngineError::new(
                ErrorCode::UnknownMethod,
                format!("Unknown method {method}"),
            ));
        }
        let attempt = |params: Option<serde_json::Value>| {
            let mut o = serde_json::Map::new();
            o.insert("method".into(), method.into());
            if let Some(p) = params {
                o.insert("params".into(), p);
            }
            serde_json::from_value::<Command>(o.into())
        };
        let empty = params.is_null() || params.as_object().is_some_and(|o| o.is_empty());
        // Unit variants want no params; struct variants with defaults want `{}`.
        attempt(Some(if params.is_null() {
            serde_json::json!({})
        } else {
            params
        }))
        .or_else(|e| {
            if empty {
                attempt(None).map_err(|_| e)
            } else {
                Err(e)
            }
        })
        .map_err(|e| EngineError::new(ErrorCode::InvalidParams, e.to_string()))
    }
}

/// What the engine answers. The API puts the payload, without the variant tag, in `result`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Ok,
    Created {
        id: String,
    },
    Board(BoardSnapshot),
    BoardFilter(BoardFilter),
    RepoRanking(Vec<RepoId>),
    Row(Box<RowDetail>),
    Task(Box<TaskDetail>),
    Agents(Vec<Agent>),
    Sessions(Vec<Session>),
    Transcript(Vec<AgentEventRecord>),
    Artifacts(Vec<Artifact>),
    Decisions(Vec<Decision>),
    Todos(Vec<TodoView>),
    /// For `todo.promote`: the new row.
    RowCreated {
        id: RowId,
    },
    /// For `attachment.add`: the `attachment://` URL to put in markdown.
    Attachment {
        url: String,
    },
    SearchHits(Vec<SearchHit>),
    RemoteHits(Vec<RemoteHit>),
    History(Vec<HistoryEntry>),
    Recent(Vec<RecentItem>),
    Pr(Box<PrDetail>),
    WorkItem(Box<WorkItemDetail>),
    /// For `image.get`: the bytes (base64 in JSON) and the content type read from them.
    Image {
        #[serde(default)]
        content_type: Option<String>,
        #[serde(with = "crate::base64")]
        bytes: Vec<u8>,
    },
    Integrations(Vec<IntegrationHealth>),
    Identity(Identity),
    /// The config as JSON; pabrica-config owns its schema.
    Config(serde_json::Value),
    ConfigProblems(Vec<ConfigProblem>),
    Secrets(Vec<SecretState>),
    Themes(Vec<ThemeInfo>),
    Theme(Box<Theme>),
    ThemeSaved {
        path: PathBuf,
    },
    /// For `row.folder`.
    Folder {
        path: PathBuf,
        /// Someone else's code: run nothing from it, not even a language server.
        #[serde(default)]
        untrusted: bool,
    },
    Autostart {
        enabled: bool,
    },
    Orchestrator(OrchestratorState),
    Notifications(Vec<Notification>),
    Chats(Vec<Chat>),
    Chat(Box<ChatDetail>),
    /// For `pr.diff`.
    Diff(Box<PrDiffText>),
    Usage(Box<UsageSummary>),
    Actions(Vec<ActionRecord>),
    Pods(Box<PodList>),
    Pod(Box<PodDetail>),
    Logs(Box<LogResult>),
    Incidents(Vec<Incident>),
    Terminal {
        id: TerminalId,
    },
    Screen(Box<ScreenContext>),
    Version(VersionInfo),
    Demo(Box<DemoStatus>),
}

impl Reply {
    /// The payload as the API's `result`: `null` for `Ok`, else the variant's content.
    pub fn to_result_value(&self) -> serde_json::Value {
        match serde_json::to_value(self) {
            Ok(serde_json::Value::Object(mut o)) if o.len() == 1 => o
                .values_mut()
                .next()
                .map(serde_json::Value::take)
                .unwrap_or_default(),
            _ => serde_json::Value::Null,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigProblem {
    /// Dotted key, e.g. `orchestrator.max_parallel_agents`.
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretState {
    pub key: SecretKey,
    pub set: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestratorState {
    pub paused: bool,
    pub running_sessions: u32,
    pub max_parallel_agents: u32,
    pub active_rows: u32,
    pub max_active_rows: u32,
    /// The latest Claude rate-limit report per window, for the header banner.
    #[serde(default)]
    pub claude_limits: crate::limits::ClaudeLimits,
    /// Short-lived Claude runs outside tasks (Ask Claude turns, clone set-up), for the Agents list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub temp: Vec<TempSession>,
}

/// A short-lived Claude run: what it is doing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TempSession {
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionInfo {
    pub version: String,
    /// Bumped when `Command`, `Reply` or `Event` change incompatibly.
    pub protocol: u32,
}

/// Bump when the wire format changes incompatibly.
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PtySize {
    pub rows: u16,
    pub cols: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TerminalTarget {
    Session { id: SessionId },
    Shell { row: RowId },
}

/// Something the engine tells subscribers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// Data under `topic` changed; refetch what you show if it names something on screen.
    Changed {
        topic: Topic,
        #[serde(default)]
        refs: Vec<EntityRef>,
    },
    SessionProgress {
        session: SessionSummary,
        #[serde(default)]
        task: Option<TaskId>,
    },
    Notified {
        notification: Box<Notification>,
        delivery: Delivery,
    },
    NotificationsChanged,
    ThemeChanged {
        theme: Box<Theme>,
    },
    ConfigChanged,
    ChatDelta {
        chat: ChatId,
        delta: ChatDeltaKind,
    },
    TerminalOutput {
        id: TerminalId,
        bytes: Vec<u8>,
    },
    TerminalExited {
        id: TerminalId,
        #[serde(default)]
        code: Option<i32>,
    },
    /// `app.navigate` from the API: the GUI should go here.
    Navigate {
        route: Route,
    },
    /// `app.action`: the GUI runs this action, e.g. `board::CloseRow`.
    Action {
        name: String,
    },
    /// `app.focus`, or a second launch.
    Focus,
    /// The human must confirm `command`, e.g. a merge requested over the socket.
    ConfirmRequest {
        id: String,
        title: String,
        command: Box<Command>,
        /// An API client asked, so I may also allow its connection for 10 minutes.
        #[serde(default)]
        per_connection: bool,
    },
    OrchestratorChanged {
        state: OrchestratorState,
    },
    /// Background work in flight now, all of it; empty when idle. For the board's busy line.
    Activity {
        activities: Vec<Activity>,
    },
}

/// One piece of background work, such as a provider poll.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    pub key: String,
    /// What it is doing, for people: "Syncing 3 PRs from GitHub".
    pub label: String,
}

impl Event {
    pub fn topic(&self) -> Topic {
        match self {
            Event::Changed { topic, .. } => *topic,
            Event::SessionProgress { .. } => Topic::Sessions,
            Event::Notified { .. } | Event::NotificationsChanged => Topic::Notifications,
            Event::ThemeChanged { .. } => Topic::Theme,
            Event::ConfigChanged => Topic::Config,
            Event::ChatDelta { .. } => Topic::Chat,
            Event::TerminalOutput { id, .. } | Event::TerminalExited { id, .. } => {
                Topic::Terminal(*id)
            }
            Event::Navigate { .. }
            | Event::Action { .. }
            | Event::Focus
            | Event::ConfirmRequest { .. } => Topic::App,
            Event::OrchestratorChanged { .. } => Topic::Orchestrator,
            Event::Activity { .. } => Topic::Board,
        }
    }

    pub fn changed(topic: Topic, refs: Vec<EntityRef>) -> Self {
        Event::Changed { topic, refs }
    }

    /// Events only the app window may see: a confirm id lets its holder say yes.
    pub fn ui_only(&self) -> bool {
        matches!(self, Event::ConfirmRequest { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Board,
    Sessions,
    Todo,
    History,
    Notifications,
    Config,
    Theme,
    Chat,
    Integrations,
    Orchestrator,
    App,
    /// New Claude usage was recorded.
    Usage,
    /// Only that terminal's bytes.
    Terminal(TerminalId),
}

impl Topic {
    /// Every topic except per-terminal ones.
    pub const SHARED: [Topic; 12] = [
        Topic::Board,
        Topic::Sessions,
        Topic::Todo,
        Topic::History,
        Topic::Notifications,
        Topic::Config,
        Topic::Theme,
        Topic::Chat,
        Topic::Integrations,
        Topic::Orchestrator,
        Topic::App,
        Topic::Usage,
    ];
}

/// The topics a subscriber wants. Serializes as a list, e.g. `["board", "todo"]`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Topics(pub Vec<Topic>);

impl Topics {
    pub fn of(topics: &[Topic]) -> Self {
        Self(topics.to_vec())
    }

    /// The board view's topics: rows and tasks, plus session progress for spinners.
    pub fn board() -> Self {
        Self::of(&[Topic::Board, Topic::Sessions])
    }

    /// Every shared topic. Terminal bytes are never included.
    pub fn all() -> Self {
        Self::of(&Topic::SHARED)
    }

    pub fn terminal(id: TerminalId) -> Self {
        Self(vec![Topic::Terminal(id)])
    }

    pub fn matches(&self, ev: &Event) -> bool {
        self.0.contains(&ev.topic())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotFound,
    InvalidParams,
    UnknownMethod,
    /// The change breaks a board rule, e.g. an illegal status change.
    Rule,
    Conflict,
    Unsupported,
    /// The human said no.
    Denied,
    /// A provider call failed.
    Remote,
    Internal,
    /// The engine has shut down.
    Stopped,
    /// Only the app window may do this (review finding 3).
    Forbidden,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[error("{code:?}: {message}")]
pub struct EngineError {
    pub code: ErrorCode,
    pub message: String,
}

impl EngineError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn not_found(what: impl std::fmt::Display) -> Self {
        Self::new(ErrorCode::NotFound, format!("No {what}"))
    }

    pub fn unsupported(method: &str) -> Self {
        Self::new(
            ErrorCode::Unsupported,
            format!("{method} is not supported here"),
        )
    }
}

impl From<crate::rules::RuleError> for EngineError {
    fn from(e: crate::rules::RuleError) -> Self {
        Self::new(ErrorCode::Rule, e.to_string())
    }
}

// ---- The handle ----

/// Who sent a request: the app window in this process, or a client on the socket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Origin {
    #[default]
    Ui,
    Socket,
}

/// One request in flight: the command and where to send the answer.
pub struct Envelope {
    pub command: Command,
    pub origin: Origin,
    /// The agent session the caller says it runs in; socket calls from it touch only its own task.
    pub session: Option<SessionId>,
    /// The secret the engine gave that session (`PABRICA_SESSION_TOKEN`); it proves the claim.
    pub token: Option<String>,
    /// The socket connection it came on, so I can allow one connection for a while.
    pub connection: Option<u64>,
    pub reply: flume::Sender<Result<Reply, EngineError>>,
}

/// How the UI and the API talk to the engine. Cheap to clone.
#[derive(Clone)]
pub struct EngineHandle {
    tx: flume::Sender<Envelope>,
    bus: EventBus,
    origin: Origin,
    /// The agent session a socket client says it runs in (`PABRICA_SESSION_ID`).
    session: Option<SessionId>,
    token: Option<String>,
    connection: Option<u64>,
}

/// The engine's end: requests to answer and the bus to publish on.
pub struct EngineInbox {
    pub requests: flume::Receiver<Envelope>,
    pub bus: EventBus,
}

impl EngineHandle {
    /// A connected handle and inbox. The engine loop owns the inbox.
    pub fn channel() -> (EngineHandle, EngineInbox) {
        let (tx, rx) = flume::unbounded();
        let bus = EventBus::default();
        (
            EngineHandle {
                tx,
                bus: bus.clone(),
                origin: Origin::Ui,
                session: None,
                token: None,
                connection: None,
            },
            EngineInbox { requests: rx, bus },
        )
    }

    /// Sends a command and waits for the answer. Works on any executor.
    pub async fn call(&self, command: Command) -> Result<Reply, EngineError> {
        let (reply, rx) = flume::bounded(1);
        self.tx
            .send_async(Envelope {
                command,
                origin: self.origin,
                session: self.session.clone(),
                token: self.token.clone(),
                connection: self.connection,
                reply,
            })
            .await
            .map_err(|_| stopped())?;
        rx.recv_async().await.map_err(|_| stopped())?
    }

    /// Blocking form of [`call`](Self::call), for threads outside any executor.
    pub fn call_blocking(&self, command: Command) -> Result<Reply, EngineError> {
        let (reply, rx) = flume::bounded(1);
        self.tx
            .send(Envelope {
                command,
                origin: self.origin,
                session: self.session.clone(),
                token: self.token.clone(),
                connection: self.connection,
                reply,
            })
            .map_err(|_| stopped())?;
        rx.recv().map_err(|_| stopped())?
    }

    /// Events for `topics`. A slow subscriber misses events rather than stalling the engine.
    pub fn subscribe(&self, topics: Topics) -> flume::Receiver<Event> {
        self.bus.subscribe_as(topics, self.origin)
    }

    /// The same engine, for socket clients: no UI-only methods and no confirm requests.
    pub fn for_socket(&self) -> EngineHandle {
        EngineHandle {
            origin: Origin::Socket,
            ..self.clone()
        }
    }

    /// The same handle, speaking for the agent session `session` (none for a plain client).
    pub fn as_session(&self, session: Option<SessionId>) -> EngineHandle {
        EngineHandle {
            session,
            ..self.clone()
        }
    }

    /// The same handle, sending the session token the caller holds (`PABRICA_SESSION_TOKEN`).
    pub fn with_token(&self, token: Option<String>) -> EngineHandle {
        EngineHandle {
            token,
            ..self.clone()
        }
    }

    /// The same handle, tagged with the socket connection it serves.
    pub fn with_connection(&self, connection: u64) -> EngineHandle {
        EngineHandle {
            connection: Some(connection),
            ..self.clone()
        }
    }
}

fn stopped() -> EngineError {
    EngineError::new(ErrorCode::Stopped, "The engine has stopped")
}

type Subscriber = (Topics, Origin, flume::Sender<Event>);

/// Fan-out of events to subscribers, filtered by topic.
#[derive(Clone, Default)]
pub struct EventBus {
    subs: Arc<Mutex<Vec<Subscriber>>>,
}

impl EventBus {
    /// Per-subscriber buffer. Past it, events are dropped for that subscriber.
    pub const BUFFER: usize = 1024;

    pub fn subscribe(&self, topics: Topics) -> flume::Receiver<Event> {
        self.subscribe_as(topics, Origin::Ui)
    }

    pub fn subscribe_as(&self, topics: Topics, origin: Origin) -> flume::Receiver<Event> {
        let (tx, rx) = flume::bounded(Self::BUFFER);
        self.lock().push((topics, origin, tx));
        rx
    }

    pub fn publish(&self, ev: Event) {
        self.lock().retain(|(topics, origin, tx)| {
            if !topics.matches(&ev) || (*origin == Origin::Socket && ev.ui_only()) {
                return !tx.is_disconnected();
            }
            !matches!(
                tx.try_send(ev.clone()),
                Err(flume::TrySendError::Disconnected(_))
            )
        });
    }

    pub fn subscriber_count(&self) -> usize {
        self.lock().len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Subscriber>> {
        self.subs.lock().unwrap_or_else(|e| e.into_inner())
    }
}
