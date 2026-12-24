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
        /// A review comment task's call on the comment; `summary` is then the reply on the thread.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        verdict: Option<CommentVerdict>,
    },
    /// An agent asks the human a question and stops.
    #[serde(rename = "task.block")]
    TaskBlock {
        id: TaskId,
        /// The question, or with `questions` a line that introduces them.
        #[serde(default)]
        question: String,
        /// Several questions at once, each answered in its own box.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        questions: Vec<QuestionItem>,
    },
    /// A Validate agent found the bug still there: its task closes with `findings`, and the
    /// row's Fix task runs again with them, followed by the phases after it.
    #[serde(rename = "task.fail")]
    TaskFail { id: TaskId, findings: String },
    /// The human answers a blocked task.
    #[serde(rename = "task.reply")]
    TaskReply { id: TaskId, text: String },
    /// The human tries a task whose agent failed again: on the same Claude session, or on a
    /// fresh one with `fresh`. `note` goes to the agent with it. Agents may not call it.
    #[serde(rename = "task.retry")]
    TaskRetry {
        id: TaskId,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        fresh: bool,
    },
    /// The human starts a task assigned to them.
    #[serde(rename = "task.start")]
    TaskStart { id: TaskId },
    /// "Not yet" on a Merge task: hide it from the queue and notifications until `until`.
    #[serde(rename = "task.snooze")]
    TaskSnooze { id: TaskId, until: Timestamp },
    /// The human drops the note that waits for the task's agent, so no start sends it.
    #[serde(rename = "task.drop_note")]
    TaskDropNote { id: TaskId },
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
    /// Approves a plan waiting on me (`task.triage` with `fix`), so scripts and Claude can find it.
    /// `note` is kept as a decision. To send a plan back, reply on it or `task.triage` with `fix: false`.
    #[serde(rename = "plan.approve")]
    PlanApprove {
        id: TaskId,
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
    /// Asks agents at work on a row on hold, or in a paused queue, to leave their work in order
    /// and end their turn. Their tasks wait, and go on later in the same conversation.
    #[serde(rename = "session.stop")]
    SessionStop { ids: Vec<SessionId> },
    /// Give a session I took over back to its agent, with or without its terminal.
    #[serde(rename = "session.hand_back")]
    SessionHandBack { id: SessionId },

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
    /// Polls every tracked PR and work item now, cold ones too, and looks for new review requests.
    #[serde(rename = "pr.refresh_all")]
    PrRefreshAll,
    /// Merges the base branch into the row's PR branch and pushes; a conflict makes a Resolve conflict task.
    #[serde(rename = "row.update_branch")]
    RowUpdateBranch { id: RowId },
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
    /// Replies on a review thread as me. Only from the app window, after I saw the draft.
    #[serde(rename = "pr.reply")]
    PrReply {
        pr: PrRef,
        thread_id: String,
        body: String,
    },
    #[serde(rename = "workitem.get")]
    WorkItemGet {
        wi: WorkItemRef,
        #[serde(default)]
        fresh: bool,
    },
    /// Checks on my own TFS items, each with a fix (gh-plus `tfsme`).
    #[serde(rename = "workitem.checks")]
    WorkItemChecks,
    /// Makes the fix of the check named `key`, found again from fresh data.
    #[serde(rename = "workitem.fix")]
    WorkItemFix {
        key: String,
        /// The estimate, for a missing-estimate check.
        #[serde(default)]
        size: Option<f64>,
    },
    /// Changes fields of work items and comments on them, after I say yes to the whole plan.
    #[serde(rename = "workitem.change")]
    WorkItemChange {
        items: Vec<crate::model::WorkItemChange>,
    },
    /// Runs a summary or review on a PR: a task on its row, or a new PR review row.
    #[serde(rename = "pr.skill")]
    PrSkill {
        pr: PrRef,
        skill: crate::ghplus::PrSkillKind,
    },
    /// The newest Code review's findings on a PR.
    #[serde(rename = "pr.findings")]
    PrFindings { pr: PrRef },
    /// Saves the newest summary of a PR as a web page and says where.
    #[serde(rename = "pr.page")]
    PrPage { pr: PrRef },
    /// Every open PR on the board, coloured from my point of view.
    #[serde(rename = "inbox.get")]
    InboxGet,
    /// What each of these PRs needs from me, for the PRs page. PRs off the board are read from
    /// the host in one batch and cached; ones it cannot read are left out.
    #[serde(rename = "inbox.rows")]
    InboxRows { prs: Vec<PrRef> },
    /// What pabrica works on now, what waits on me, and what finished lately.
    #[serde(rename = "robot.jobs")]
    RobotJobs,
    /// An image a PR, issue or work item body shows, fetched with that account's sign-in.
    #[serde(rename = "image.get")]
    ImageGet { provider: ProviderId, url: String },
    /// A web page's icon as PNG (or SVG), fetched without any sign-in through `network.proxy`.
    #[serde(rename = "web.icon")]
    WebIcon { url: String },
    /// A web page's `<title>`, fetched without any sign-in through `network.proxy`.
    #[serde(rename = "web.title")]
    WebTitle { url: String },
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
    /// The database and config backups, newest first.
    #[serde(rename = "backup.list")]
    BackupList,
    /// Backs up the database and config now, replacing today's copy.
    #[serde(rename = "backup.now")]
    BackupNow,
    /// App window only: put backup `name` back when pabrica next starts. With `config_only`,
    /// put back just its `config.yaml`, now.
    #[serde(rename = "backup.restore")]
    BackupRestore {
        name: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        config_only: bool,
    },
    /// What was damaged at start, and the backup that would put it right.
    #[serde(rename = "backup.offer")]
    BackupOffer,
    #[serde(rename = "cache.clear")]
    CacheClear,
    /// App window only: puts back what a delete just removed, from the engine's short-lived trash.
    #[serde(rename = "trash.restore")]
    TrashRestore { item: Trashed },
    /// App window only: forgets a trashed item now, such as a secret when its undo toast closes.
    #[serde(rename = "trash.drop")]
    TrashDrop { item: Trashed },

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
    ActionsRecord {
        kind: ActionKind,
        name: String,
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        payload: serde_json::Value,
    },
    /// The window's batched UI events: one call every 250 ms at most.
    #[serde(rename = "actions.record_many")]
    ActionsRecordMany { items: Vec<ActionLogItem> },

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
    #[serde(rename = "devops.logs")]
    DevopsLogsQuery(LogQuery),
    /// Every line carrying trace `id`, over the query's sources and time range.
    #[serde(rename = "devops.trace")]
    DevopsTrace {
        id: String,
        #[serde(default)]
        query: LogQuery,
    },
    /// An environment's AWS sign-in state and its log groups' last event times.
    #[serde(rename = "devops.aws")]
    DevopsAws { env: String },
    /// The last runs of a CloudWatch Synthetics canary of an environment, newest first.
    #[serde(rename = "devops.canary")]
    DevopsCanary { env: String, name: String },
    /// A PromQL query against an environment's Prometheus, for a metrics dashboard panel.
    #[serde(rename = "metrics.query")]
    MetricsQuery(crate::devops::MetricsQuery),
    /// An environment's CloudWatch log groups, starred ones first (`devops.log_stars`).
    #[serde(rename = "devops.log_groups")]
    DevopsLogGroups { env: String },
    /// Sets up the Logs page (environment, groups, time range, filter, find, trace) and reads.
    #[serde(rename = "logs.set_view")]
    LogsSetView(crate::devops::LogsView),
    /// One folder level of an S3 bucket of logs (CloudWatch exports, CloudFront access logs).
    #[serde(rename = "logs.s3_list")]
    LogsS3List(crate::devops::S3List),
    /// The text of S3 log objects, gzipped ones unpacked, joined in key order.
    #[serde(rename = "logs.s3_read")]
    LogsS3Read(crate::devops::S3Read),
    /// Sends one request from a REST collection; secrets fill in inside the engine.
    #[serde(rename = "rest.send")]
    RestSend(crate::rest::RestSend),
    /// Deployments, services, ingresses, cron jobs or jobs, scoped like `devops.pods`.
    #[serde(rename = "devops.resources")]
    DevopsResources {
        kind: KubeKind,
        #[serde(default)]
        filter: PodFilter,
    },
    /// A pod's log lines, oldest first; `since` returns only lines after it, for a live tail.
    #[serde(rename = "devops.pod_logs")]
    DevopsPodLogs {
        context: String,
        namespace: String,
        name: String,
        /// One container; `None` means all of them.
        #[serde(default)]
        container: Option<String>,
        #[serde(default)]
        since: Option<Timestamp>,
        /// Lines per container at most.
        #[serde(default = "hundred")]
        tail: u32,
    },
    /// Opens a pod's log pane in the window, on the DevOps page's Kubernetes view.
    #[serde(rename = "devops.show_pod")]
    DevopsShowPod {
        context: String,
        namespace: String,
        name: String,
    },

    // ---- PagerDuty incidents ----
    /// Open incidents from the last poll.
    #[serde(rename = "incident.list")]
    IncidentList,
    /// The PagerDuty shift I am on now, if any.
    #[serde(rename = "incident.on_call")]
    IncidentOnCall,
    /// App window only: acknowledge or resolve an incident in PagerDuty by its PagerDuty id.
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
    ChatGet {
        #[serde(rename = "chat")]
        id: ChatId,
    },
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
    ChatDelete {
        #[serde(rename = "chat")]
        id: ChatId,
    },
    #[serde(rename = "chat.set_allow_writes")]
    ChatSetAllowWrites { chat: ChatId, allow: bool },
    /// The chat about a PR or work item last used, made on first use. `fresh` starts another.
    #[serde(rename = "chat.for")]
    ChatFor {
        target: EntityRef,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fresh: bool,
    },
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
    /// The window's UI action names, so `app.action` can refuse one it does not know.
    #[serde(rename = "app.set_actions")]
    AppSetActions { names: Vec<String> },
    /// The GUI reports what is on screen, so `app.screen` can answer.
    #[serde(rename = "app.set_screen")]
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

    // ---- lsp: the Files tab's language servers, run by the engine ----
    /// Opens a file with its language server, starting the server for the row first.
    #[serde(rename = "lsp.open")]
    LspOpen {
        row: RowId,
        path: PathBuf,
        text: String,
    },
    /// The whole text after an edit; a version older than the last one is dropped.
    #[serde(rename = "lsp.change")]
    LspChange {
        row: RowId,
        path: PathBuf,
        version: i32,
        text: String,
    },
    #[serde(rename = "lsp.close")]
    LspClose { row: RowId, path: PathBuf },
    /// One read-only request to the server that has `path`, e.g. `textDocument/hover`.
    #[serde(rename = "lsp.request")]
    LspRequest {
        row: RowId,
        path: PathBuf,
        method: String,
        #[serde(default)]
        params: serde_json::Value,
    },
    /// Stops the row's language servers.
    #[serde(rename = "lsp.stop")]
    LspStop { row: RowId },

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

/// Who may call a method. Every check on a caller (window, API client, agent, chat, untrusted
/// review) reads this, so a new method states its access once, in [`Command::METHODS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Any caller, except an untrusted review session.
    Read,
    /// A read never from an agent session or a chat: it fetches with my token or reaches any URL.
    ReadNoSession,
    /// A read an untrusted review session may also run, about its own row, task, PR or work item.
    UntrustedRead,
    /// Agents: their own task or row only. A chat asks unless it allows changes.
    Write,
    /// As `Write`, but a chat always asks.
    ChatAsk,
    /// Never from an agent session; a chat always asks.
    AgentDenied,
    /// Never from an agent session or a chat: only the window or a plain API client.
    NoSession,
    /// As `AgentDenied`, and a plain API client waits for my OK in the window (DECISIONS C7).
    Confirm,
    /// Only the app window.
    WindowOnly,
}

impl Access {
    pub const fn writes(self) -> bool {
        !matches!(
            self,
            Access::Read | Access::UntrustedRead | Access::ReadNoSession
        )
    }

    pub const fn agent_denied(self) -> bool {
        matches!(
            self,
            Access::AgentDenied
                | Access::NoSession
                | Access::Confirm
                | Access::WindowOnly
                | Access::ReadNoSession
        )
    }

    pub const fn chat_denied(self) -> bool {
        matches!(
            self,
            Access::NoSession | Access::WindowOnly | Access::ReadNoSession
        )
    }

    /// A chat asks me even when it allows changes.
    pub const fn chat_asks(self) -> bool {
        matches!(self, Access::ChatAsk) || self.agent_denied()
    }
}

/// Name and one-line help for a method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MethodInfo {
    pub name: &'static str,
    pub help: &'static str,
    /// Changes state. Chat sessions ask before running these.
    pub writes: bool,
    pub access: Access,
}

const fn m(name: &'static str, help: &'static str, access: Access) -> MethodInfo {
    MethodInfo {
        name,
        help,
        writes: access.writes(),
        access,
    }
}

/// The UI actions a socket client may run with `app.action`; every other name is refused, so a new
/// action stays closed until it is added here. Before adding one, read its handler: it may not send,
/// save config, touch secrets, delete, run a shell or script, open a link in the browser, or answer
/// a dialog, not even after other actions here have moved the focus or the selection.
/// Quit is here on purpose: scripts/watch.ps1 and the rebuild flow quit the app through the API.
pub const SOCKET_ACTIONS: &[&str] = &[
    "board::SelectUp",
    "board::SelectDown",
    "board::SelectLeft",
    "board::SelectRight",
    "board::OpenSelected",
    "board::CloseDetail",
    "board::NewRow",
    "board::NewTask",
    "board::ToggleClosed",
    "board::ToggleGraveyard",
    "board::ShowRowInfo",
    "board::OpenWaitingFor",
    "board::RefreshPr",
    "board::RefreshAll",
    "board::NextTab",
    "board::PrevTab",
    "board::FocusReply",
    "board::FilterAssignedToMe",
    "board::FilterBlocked",
    "board::FilterHasPr",
    "board::FilterDraftPr",
    "board::FilterHasSession",
    "board::FilterReviewing",
    "board::FilterClaudeAnswered",
    "board::ClearFilters",
    "board::FocusFilter",
    "board::LeaveFilter",
    "caret::Left",
    "caret::Right",
    "caret::WordNext",
    "caret::LineStart",
    "caret::LineEnd",
    "caret::VisualChar",
    "caret::VisualLine",
    "caret::LeaveVisual",
    "chat::StopAnswer",
    "chat::Escape",
    "chat::PickLink",
    "chat::SearchChats",
    "cursor::Down",
    "cursor::Up",
    "cursor::HalfPageDown",
    "cursor::HalfPageUp",
    "cursor::PageDown",
    "cursor::PageUp",
    "cursor::Top",
    "cursor::Bottom",
    "cursor::NextSection",
    "cursor::PrevSection",
    "detail::Refresh",
    "detail::NextTab",
    "detail::PrevTab",
    "detail::FocusReply",
    "detail::Links",
    "detail::OpenFolds",
    "detail::CloseFolds",
    "detail::NextThread",
    "detail::ReplyThread",
    "detail::PrevThread",
    "detail::ResolvedThreads",
    "detail::Translations",
    "devops::ShowDashboards",
    "devops::ShowLogs",
    "devops::ShowAws",
    "devops::ShowKubernetes",
    "devops::ShowPagerduty",
    "devops::FocusFilter",
    "devops::Refresh",
    "devops::Back",
    "devops::Follow",
    "devops::ToggleMode",
    "devops::Search",
    "devops::IncidentDown",
    "devops::IncidentUp",
    "devops::FocusTable",
    "devops::RowDown",
    "devops::RowUp",
    "devops::OpenRow",
    "devops::ExpandRow",
    "devops::CollapseRow",
    "devops::LeaveTable",
    "files::TreeDown",
    "files::TreeUp",
    "files::TreeClose",
    "files::TreeLeave",
    "files::QuickNext",
    "files::QuickPrev",
    "files::QuickClose",
    "files::ToggleProblems",
    "history::SelectPrev",
    "history::SelectNext",
    "history::FocusFilter",
    "history::LeaveFilter",
    "history::ClearFilters",
    "history::Kind1",
    "history::Kind2",
    "history::Kind3",
    "history::Kind4",
    "history::Kind5",
    "history::LoadOlder",
    "key_sheet::Down",
    "key_sheet::Up",
    "key_sheet::HalfDown",
    "key_sheet::HalfUp",
    "key_sheet::PageDown",
    "key_sheet::PageUp",
    "key_sheet::Top",
    "key_sheet::Bottom",
    "lightbox::ZoomIn",
    "lightbox::ZoomOut",
    "lightbox::Fit",
    "lightbox::PanLeft",
    "lightbox::PanRight",
    "lightbox::PanUp",
    "lightbox::PanDown",
    "links::Next",
    "links::Prev",
    "links::Search",
    "links::Leave",
    "list::SelectPrev",
    "list::SelectNext",
    "list::OpenSelected",
    "list::DismissSelected",
    "list::SnoozeSelected",
    "list::NextTab",
    "list::PrevTab",
    "list::MarkAllRead",
    "list::MarkRead",
    "list::FocusFilter",
    "list::SelectFirst",
    "list::SelectLast",
    "list::HalfPageDown",
    "list::HalfPageUp",
    "list::NextKind",
    "list::PrevKind",
    "list::LeaveFilter",
    "logs::FocusFind",
    "logs::FindNext",
    "logs::FindPrev",
    "logs::JumpToTime",
    "logs::ToggleBookmark",
    "logs::NextBookmark",
    "logs::PrevBookmark",
    "logs::ShowFilters",
    "logs::CloseTab",
    "logs::NextTab",
    "logs::PrevTab",
    "logs::LineDown",
    "logs::LineUp",
    "logs::PageDown",
    "logs::PageUp",
    "logs::Top",
    "logs::Bottom",
    "logs::Escape",
    "logs::ToggleFollow",
    "logs::ToggleCloud",
    "logs::MergeOpen",
    "logs::ToggleWrap",
    "logs::ToggleJson",
    "logs::ToggleGap",
    "logs::ToggleZone",
    "logs::ToggleFileZone",
    "logs::ToggleMinimap",
    "logs::ToggleTimeline",
    "logs::ToggleSplit",
    "logs::SideFilters",
    "logs::SideBookmarks",
    "logs::SideSummary",
    "logs::SideTrace",
    "logs::FindRegex",
    "logs::FindCase",
    "logs::FindAllTabs",
    "logs::NextEnv",
    "logs::NextSource",
    "logs::ToggleMode",
    "pabrica::ShowBoard",
    "pabrica::ShowTodo",
    "pabrica::ShowHistory",
    "pabrica::ShowDevops",
    "pabrica::ShowRest",
    "pabrica::ShowLogs",
    "pabrica::ShowTimesheet",
    "pabrica::ShowPrs",
    "pabrica::ShowSettings",
    "pabrica::OpenPalette",
    "pabrica::ToggleKeyHints",
    "pabrica::FocusSidebar",
    "pabrica::AskClaude",
    "pabrica::NewChat",
    "pabrica::GoBack",
    "pabrica::GoForward",
    "pabrica::OpenFeed",
    "pabrica::OpenMentions",
    "pabrica::OpenWaiting",
    "pabrica::OpenPrFeed",
    "pabrica::OpenOtherFeed",
    "pabrica::ToggleQueue",
    "pabrica::SnoozeNotice",
    "pabrica::ToggleTokenMenu",
    "pabrica::PageHome",
    "devops::Manage",
    "devops::OpenRunbook",
    "devops::PickLink",
    "devops::PodInTab",
    "devops::RangeBack",
    "devops::RangeForward",
    "devops::ReloadFiles",
    "devops::ToggleUtc",
    "devops::ZoomOut",
    "pabrica::Dismiss",
    "pabrica::Quit",
    "pabrica::OpenRecent1",
    "pabrica::OpenRecent2",
    "pabrica::OpenRecent3",
    "pabrica::OpenRecent4",
    "pabrica::OpenRecent5",
    "pabrica::OpenRecent6",
    "pabrica::OpenRecent7",
    "pabrica::OpenRecent8",
    "pabrica::OpenRecent9",
    "pabrica::FocusPaneLeft",
    "pabrica::FocusPaneRight",
    "pabrica::FocusPaneNext",
    "pabrica::FocusPanePrev",
    "pabrica::NextAppTab",
    "pabrica::PrevAppTab",
    "pabrica::WebPageDown",
    "pabrica::WebPageUp",
    "pabrica::WebHalfDown",
    "pabrica::WebHalfUp",
    "pabrica::ReloadPage",
    "pabrica::FocusWebPage",
    "pabrica::ReleaseKeys",
    "palette::Normal",
    "palette::Next",
    "palette::Prev",
    "palette::Close",
    "palette::Insert",
    "rest::NewRequest",
    "rest::NewFile",
    "rest::Rename",
    "rest::NextEnv",
    "rest::NextFile",
    "rest::ToggleRaw",
    "rest::ToggleHeaders",
    "rest::ToggleSide",
    "rest::LeaveFull",
    "rest::CancelInput",
    "rest::FocusList",
    "rest::ListDown",
    "rest::ListUp",
    "rest::ListFirst",
    "rest::ListLast",
    "rest::ListOpen",
    "rest::ListShow",
    "rest::Suggest",
    "rest::ShowVariable",
    "settings::FocusFilter",
    "snooze_picker::Next",
    "snooze_picker::Prev",
    "timesheet::PrevDay",
    "timesheet::NextDay",
    "timesheet::ItemUp",
    "timesheet::ItemDown",
    "timesheet::LeaveHours",
    "timesheet::PickTask",
    "timesheet::WeekBefore",
    "timesheet::WeekAfter",
    "timesheet::ThisWeek",
    "timesheet::Cancel",
    "todo::SelectPrev",
    "todo::SelectNext",
    "todo::AddTodo",
    "todo::Edit",
    "todo::ToggleDone",
    "todo::SetDue",
    "todo::AddReminder",
    "todo::Snooze",
    "todo::AddLink",
    "todo::Filter",
    "todo::ClearFilter",
    "todo::Promote",
    "todo::MoveUp",
    "todo::MoveDown",
    "todo::ToggleDoneSection",
    "todo::Cancel",
    "todo::CloseEditor",
    "todo::Save",
    "todo::ToggleView",
    "todo::FocusTitle",
    "todo::Chips",
    "todo::ChipNext",
    "todo::ChipPrev",
    "todo::ChipLeave",
    "todo::PickLink",
];

/// Whether `app.action` from a socket client may run `name` (see [`SOCKET_ACTIONS`]).
pub fn socket_action(name: &str) -> bool {
    SOCKET_ACTIONS.contains(&name)
}

impl Command {
    /// Every method, with help, in the order `--list` prints them.
    pub const METHODS: &'static [MethodInfo] = &[
        m(
            "board.get",
            "The board: rows, tasks and counts, filtered",
            Access::Read,
        ),
        m(
            "row.get",
            "One row with tasks, artifacts, decisions and linked todos",
            Access::UntrustedRead,
        ),
        m(
            "row.folder",
            "The folder a row works in. Makes its worktree or clone first if needed",
            Access::Write,
        ),
        m(
            "row.create",
            "Create a row with its pipeline's tasks. `start`: \"auto\" (from its PR) or {\"step\":\"develop\"}",
            Access::Write,
        ),
        m(
            "row.update",
            "Change a row's title, body, hold, repo, PR or work item",
            Access::Write,
        ),
        m(
            "row.move",
            "Move a row above another, changing its priority",
            Access::Write,
        ),
        m(
            "row.close",
            "Close a row and cancel its open tasks",
            Access::Write,
        ),
        m("row.reopen", "Reopen a closed row", Access::Write),
        m(
            "row.split",
            "Queue a Split task so the architect splits the row",
            Access::Write,
        ),
        m(
            "task.get",
            "One task with its row, session and artifacts",
            Access::UntrustedRead,
        ),
        m("task.create", "Add a task to a row", Access::Write),
        m(
            "task.update",
            "Change a task's title, body, assignee, dependencies or order",
            Access::Write,
        ),
        m(
            "task.close",
            "Close a task as done, cancelled or superseded",
            Access::ChatAsk,
        ),
        m("task.reopen", "Reopen a closed task", Access::Write),
        m(
            "task.complete",
            "Agents: report a task finished, with a summary and artifacts. A review comment task adds `verdict {ai_written, agree}` and the summary is its reply on the thread",
            Access::Write,
        ),
        m(
            "task.block",
            "Agents: ask the human a question, or several at once as `questions [{question, recommended}]`, and stop",
            Access::Write,
        ),
        m(
            "task.fail",
            "Validate agents: the fix does not work; send it back to Fix with your findings",
            Access::Write,
        ),
        m("task.reply", "Answer a blocked task", Access::AgentDenied),
        m(
            "task.retry",
            "Try a task whose agent failed again, on the same session or a fresh one",
            Access::AgentDenied,
        ),
        m("task.start", "Start a task assigned to you", Access::Write),
        m("task.snooze", "Snooze a task until a time", Access::Write),
        m(
            "task.drop_note",
            "Drop the note that waits for a task's agent, so it is never sent",
            Access::AgentDenied,
        ),
        m(
            "task.assign",
            "Assign a task to an agent or me, or null to let the orchestrator pick",
            Access::AgentDenied,
        ),
        m(
            "task.move",
            "Move a task to waiting, in_progress (mine, now) or closed, stopping its agent",
            Access::AgentDenied,
        ),
        m(
            "task.triage",
            "Decide a blocked task: a triaged review comment (fix or dismiss), a plan (approve, or send back with a note) or a Fill in TFS draft (write or discard)",
            Access::AgentDenied,
        ),
        m(
            "plan.approve",
            "Approve a plan waiting on you, so the row goes on to Develop; note is kept as a decision",
            Access::AgentDenied,
        ),
        m("agent.list", "The agent roster", Access::Read),
        m(
            "session.list",
            "Claude sessions, all or for one task",
            Access::Read,
        ),
        m(
            "session.transcript",
            "A session's recorded events",
            Access::Read,
        ),
        m(
            "session.permission",
            "App window only: allow or deny a session's permission request",
            Access::WindowOnly,
        ),
        m(
            "session.stop",
            "App window only: after a hold or a pause, ask running agents to stop so they can go on later",
            Access::WindowOnly,
        ),
        m(
            "session.hand_back",
            "App window only: give a session you took over back to its agent",
            Access::WindowOnly,
        ),
        m("artifact.add", "Record an artifact on a row", Access::Write),
        m("artifact.list", "A row's artifacts", Access::UntrustedRead),
        m("decision.add", "Record a decision on a row", Access::Write),
        m("decision.list", "A row's decisions", Access::UntrustedRead),
        m(
            "decision.review",
            "App window only: accept or reject a decision on a YOLO row's Signoff",
            Access::WindowOnly,
        ),
        m("todo.list", "Your todos with their reminders", Access::Read),
        m(
            "todo.create",
            "Add a todo, with optional due date, links and reminders",
            Access::Write,
        ),
        m("todo.update", "Change a todo", Access::Write),
        m("todo.done", "Mark a todo done or not done", Access::Write),
        m(
            "todo.delete",
            "Delete a todo, its reminders and attachments",
            Access::Write,
        ),
        m(
            "todo.promote",
            "Turn a todo into a personal row",
            Access::Write,
        ),
        m("reminder.set", "Add a reminder to a todo", Access::Write),
        m(
            "reminder.snooze",
            "Snooze a reminder until a time",
            Access::Write,
        ),
        m("reminder.delete", "Delete a reminder", Access::Write),
        m("attachment.add", "Attach a file to a todo", Access::Write),
        m(
            "search",
            "Search everything in the local index",
            Access::Read,
        ),
        m(
            "search.remote",
            "Search GitHub, GitLab and Azure DevOps",
            Access::Read,
        ),
        m(
            "history.record",
            "Record that you opened something",
            Access::Write,
        ),
        m(
            "history.list",
            "Things you opened, newest first",
            Access::Read,
        ),
        m(
            "history.recent",
            "Distinct recent items, pinned first",
            Access::Read,
        ),
        m("history.pin", "Pin or unpin a recent item", Access::Write),
        m(
            "history.clear",
            "Clear history, keeping pinned items",
            Access::Write,
        ),
        m(
            "pr.get",
            "A pull request's detail from cache. It refreshes in the background when over 60 s old; `fresh` asks the host now",
            Access::UntrustedRead,
        ),
        m("pr.refresh", "Poll one pull request now", Access::Read),
        m(
            "pr.refresh_all",
            "Poll every pull request and work item on the board now, and look for new review requests",
            Access::Read,
        ),
        m(
            "row.update_branch",
            "Merge the base branch into the row's PR branch and push it. Approvals may reset. A conflict makes a Resolve conflict task",
            Access::Write,
        ),
        m(
            "pr.mark_ready",
            "App window only: mark a draft pull request ready for review",
            Access::WindowOnly,
        ),
        m(
            "pr.merge",
            "App window only: merge a pull request after asking the human",
            Access::WindowOnly,
        ),
        m(
            "pr.diff",
            "A pull request's diff against its base, cut at about 200 KB",
            Access::UntrustedRead,
        ),
        m(
            "pr.reply",
            "App window only: reply on a review thread as you, after you saw the draft",
            Access::WindowOnly,
        ),
        m(
            "pr.skill",
            "Run a summary or a code review on a PR: a task on its row, or a new PR review row",
            Access::AgentDenied,
        ),
        m(
            "pr.findings",
            "The newest code review's findings on a PR, worst first",
            Access::Read,
        ),
        m(
            "pr.page",
            "Save the newest summary of a PR as a web page; returns its path and token",
            Access::Read,
        ),
        m(
            "workitem.get",
            "A work item's detail from cache. It refreshes in the background when over 2 min old; `fresh` asks the host now",
            Access::UntrustedRead,
        ),
        m(
            "workitem.checks",
            "Checks on my own TFS items (tasks my ready PRs name, my Feature Backlogs in a sprint), each with a key for workitem.fix",
            Access::Read,
        ),
        m(
            "workitem.fix",
            "Make the fix of one workitem.checks finding, found again from fresh data; `size` is the estimate",
            Access::Confirm,
        ),
        m(
            "workitem.change",
            "Change fields of work items and comment on them, all in one call. The person sees one plan with every old and new value and the full comments, and it runs only after their yes. `fields` takes reference names such as System.State, `comment` is markdown. It cannot create items or links",
            Access::Confirm,
        ),
        m(
            "inbox.get",
            "Every open PR on the board, coloured from my point of view, worst first",
            Access::Read,
        ),
        m(
            "inbox.rows",
            "What each of these PRs (100 at most) needs from me, with checks, review, base and work item; ones off the board are read in one batch and cached for 5 min",
            Access::Read,
        ),
        m(
            "robot.jobs",
            "What pabrica works on now, what waits on me, and what finished lately",
            Access::Read,
        ),
        m(
            "image.get",
            "An upload or attachment image from that account's host, bytes in base64",
            Access::ReadNoSession,
        ),
        m(
            "web.icon",
            "A web page's icon as PNG or SVG, bytes in base64, fetched with no sign-in through network.proxy",
            Access::ReadNoSession,
        ),
        m(
            "web.title",
            "A web page's title, fetched with no sign-in through network.proxy",
            Access::ReadNoSession,
        ),
        m(
            "integration.status",
            "Health of each connected account",
            Access::Read,
        ),
        m(
            "integration.test",
            "Test an account's settings without saving them",
            Access::Read,
        ),
        m("config.get", "The current config", Access::Read),
        m(
            "config.patch",
            "Apply a JSON merge patch to the config",
            Access::Confirm,
        ),
        m("config.problems", "Problems in config.yaml", Access::Read),
        m(
            "secret.set",
            "Store a token in the OS keystore",
            Access::Confirm,
        ),
        m(
            "secret.delete",
            "Remove a token from the OS keystore",
            Access::Confirm,
        ),
        m(
            "secret.status",
            "Which tokens are set; never their values",
            Access::Read,
        ),
        m("theme.list", "Available themes", Access::Read),
        m("theme.get", "A theme, or the active one", Access::Read),
        m("theme.set", "Switch the active theme", Access::Write),
        m("theme.save", "Write a theme file", Access::Write),
        m(
            "autostart.get",
            "Whether pabrica starts at login",
            Access::Read,
        ),
        m(
            "autostart.set",
            "Start pabrica at login, or not",
            Access::AgentDenied,
        ),
        m(
            "backup.list",
            "The database and config backups, newest first",
            Access::Read,
        ),
        m(
            "backup.now",
            "Back up the database and config now, replacing today's copy",
            Access::AgentDenied,
        ),
        m(
            "backup.restore",
            "App window only: put a backup back when pabrica next starts",
            Access::WindowOnly,
        ),
        m(
            "backup.offer",
            "What was damaged at start and the backup that would put it right",
            Access::Read,
        ),
        m("cache.clear", "Clear the HTTP cache", Access::Write),
        m(
            "trash.restore",
            "App window only: undo a delete (todo, reminder, history clear, notification dismiss, secret)",
            Access::WindowOnly,
        ),
        m(
            "trash.drop",
            "App window only: forget a trashed item now, such as a secret when its undo toast closes",
            Access::WindowOnly,
        ),
        m(
            "usage.summary",
            "Claude tokens and cost by model, operation, row and day",
            Access::Read,
        ),
        m(
            "actions.list",
            "Logged actions, newest first: filter by since, until, actor, kind, name, limit",
            Access::Read,
        ),
        m(
            "actions.record",
            "Log an action that sends no other command, such as a shortcut",
            Access::Write,
        ),
        m(
            "actions.record_many",
            "Log a batch of UI events, such as clicks, scrolls and focus changes",
            Access::Write,
        ),
        m(
            "devops.pods",
            "Kubernetes pods for one environment (filter.env) or every configured one",
            Access::Read,
        ),
        m(
            "devops.pod",
            "One pod: its containers, recent events and the last log lines",
            Access::Read,
        ),
        m(
            "devops.logs",
            "Search environments' CloudWatch log groups (sources, groups) as one timeline by time",
            Access::Read,
        ),
        m(
            "devops.trace",
            "Every CloudWatch line for one trace id, across the chosen sources",
            Access::Read,
        ),
        m(
            "devops.aws",
            "An environment's AWS sign-in and when each log group last got an event",
            Access::Read,
        ),
        m(
            "devops.canary",
            "The last runs of a CloudWatch Synthetics canary, newest first",
            Access::Read,
        ),
        m(
            "devops.log_groups",
            "An environment's CloudWatch log groups (DescribeLogGroups), starred ones first",
            Access::Read,
        ),
        m(
            "metrics.query",
            "A PromQL query against an environment's Prometheus, as a dashboard panel runs it",
            Access::Read,
        ),
        m(
            "devops.resources",
            "Kubernetes deployments, services, ingresses, cron jobs or jobs for one environment",
            Access::Read,
        ),
        m(
            "devops.pod_logs",
            "A pod's log lines with times; since gives only newer ones, for a live tail",
            Access::Read,
        ),
        m(
            "devops.show_pod",
            "Opens a pod's log pane in the window (context, namespace, name) on DevOps, Kubernetes",
            Access::Read,
        ),
        m(
            "logs.set_view",
            "Sets up the Logs page for the user to see: env, groups, minutes, end, filter, mode, find, trace; it reads at once unless fill_only. file opens a local log file instead",
            Access::Read,
        ),
        m(
            "logs.s3_list",
            "One folder level of an S3 bucket of logs (env, bucket, prefix), objects newest first; from and to keep those changed in that range",
            Access::Read,
        ),
        m(
            "logs.s3_read",
            "The text of S3 log objects (env, bucket, keys), gzipped ones unpacked, joined in key order",
            Access::Read,
        ),
        m(
            "incident.list",
            "Open PagerDuty incidents from the last poll",
            Access::Read,
        ),
        m(
            "incident.on_call",
            "The PagerDuty shift you are on now, or null",
            Access::Read,
        ),
        m(
            "incident.set_status",
            "App window only: acknowledge or resolve a PagerDuty incident",
            Access::WindowOnly,
        ),
        m(
            "rest.send",
            "Sends one request from a REST collection in <config>/rest, filled in from an environment; keystore secrets never leave the engine",
            Access::Confirm,
        ),
        m(
            "pagerduty.test",
            "Check a PagerDuty token and say whose it is",
            Access::Read,
        ),
        m(
            "orchestrator.status",
            "Queue state, running agents and limits",
            Access::Read,
        ),
        m(
            "orchestrator.pause",
            "Stop agents from picking up new work",
            Access::AgentDenied,
        ),
        m(
            "orchestrator.resume",
            "Let agents pick up work again",
            Access::AgentDenied,
        ),
        m("notification.list", "The notification feed", Access::Read),
        m(
            "notification.read",
            "Mark notifications read",
            Access::AgentDenied,
        ),
        m(
            "notification.dismiss",
            "Dismiss a notification",
            Access::AgentDenied,
        ),
        m(
            "notification.snooze",
            "Snooze a notification until a time",
            Access::AgentDenied,
        ),
        m("notify", "Raise a custom notification", Access::Write),
        m(
            "dnd.set",
            "Turn do-not-disturb on until a time, or off",
            Access::AgentDenied,
        ),
        m("chat.list", "Past Ask Claude chats", Access::Read),
        m("chat.create", "Start a new chat", Access::AgentDenied),
        m("chat.get", "A chat with its messages", Access::Read),
        m("chat.send", "Send a message to a chat", Access::AgentDenied),
        m(
            "chat.confirm",
            "App window only: allow or deny a chat's pending change",
            Access::WindowOnly,
        ),
        m(
            "chat.stop",
            "Stop a chat's running answer",
            Access::AgentDenied,
        ),
        m("chat.delete", "Delete a chat", Access::AgentDenied),
        m(
            "chat.set_allow_writes",
            "App window only: let a chat make changes without asking",
            Access::WindowOnly,
        ),
        m(
            "chat.for",
            "The chat about a PR or work item, made on first use",
            Access::AgentDenied,
        ),
        m(
            "chat.approve",
            "App window only: post a chat card's draft to the PR or work item, or reject it",
            Access::WindowOnly,
        ),
        m(
            "terminal.open",
            "Open a terminal on a session or a row's workspace; a local shell (target local) opens from the app window alone",
            Access::Confirm,
        ),
        m(
            "terminal.input",
            "Send bytes to a terminal",
            Access::Confirm,
        ),
        m("terminal.resize", "Resize a terminal", Access::Confirm),
        m("terminal.close", "Close a terminal", Access::Confirm),
        m("app.focus", "Bring the window to the front", Access::Read),
        m(
            "app.navigate",
            "Open a page or an item in the window",
            Access::AgentDenied,
        ),
        m(
            "app.action",
            "Run a named UI action in the window, as its key would, such as pabrica::ShowTodo or board::NewRow",
            Access::NoSession,
        ),
        m(
            "app.screen",
            "What is on screen now; `tab` names a tab in front of the page, which is then the page behind it",
            Access::Read,
        ),
        m(
            "app.set_actions",
            "App window only: the UI action names app.action accepts",
            Access::WindowOnly,
        ),
        m(
            "app.set_screen",
            "App window only: report what is on screen, with the text that is not saved",
            Access::WindowOnly,
        ),
        m(
            "app.board_filter",
            "The board filter saved for the next start",
            Access::Read,
        ),
        m(
            "app.board_filter_set",
            "GUI only: save the board filter for the next start",
            Access::Write,
        ),
        m(
            "app.repo_ranking",
            "Repos by how often rows use them, most used first",
            Access::Read,
        ),
        m(
            "app.confirm",
            "App window only: answer a confirmation request",
            Access::WindowOnly,
        ),
        m(
            "events.subscribe",
            "Stream events, one JSON object per line",
            Access::Read,
        ),
        m(
            "lsp.open",
            "App window only: open a file of a row with its language server, starting the server; never on someone else's code",
            Access::WindowOnly,
        ),
        m(
            "lsp.change",
            "App window only: the open file's whole text after an edit",
            Access::WindowOnly,
        ),
        m(
            "lsp.close",
            "App window only: close a file with its language server",
            Access::WindowOnly,
        ),
        m(
            "lsp.request",
            "App window only: one read-only language server request (definition, references, hover, symbols, rename edits)",
            Access::WindowOnly,
        ),
        m(
            "lsp.stop",
            "App window only: stop a row's language servers",
            Access::WindowOnly,
        ),
        m("version", "pabrica's version", Access::UntrustedRead),
        m(
            "demo",
            "Demo profile window only: inject events and drive simulated agents",
            Access::WindowOnly,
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
            TaskRetry { .. } => "task.retry",
            TaskSnooze { .. } => "task.snooze",
            TaskDropNote { .. } => "task.drop_note",
            TaskAssign { .. } => "task.assign",
            TaskMove { .. } => "task.move",
            TaskTriage { .. } => "task.triage",
            PlanApprove { .. } => "plan.approve",
            TaskStart { .. } => "task.start",
            AgentList => "agent.list",
            SessionList { .. } => "session.list",
            SessionTranscript { .. } => "session.transcript",
            SessionPermission { .. } => "session.permission",
            SessionStop { .. } => "session.stop",
            SessionHandBack { .. } => "session.hand_back",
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
            PrRefreshAll => "pr.refresh_all",
            RowUpdateBranch { .. } => "row.update_branch",
            PrMarkReady { .. } => "pr.mark_ready",
            PrMerge { .. } => "pr.merge",
            PrDiff { .. } => "pr.diff",
            PrReply { .. } => "pr.reply",
            WorkItemGet { .. } => "workitem.get",
            WorkItemChecks => "workitem.checks",
            WorkItemFix { .. } => "workitem.fix",
            WorkItemChange { .. } => "workitem.change",
            PrSkill { .. } => "pr.skill",
            PrFindings { .. } => "pr.findings",
            PrPage { .. } => "pr.page",
            InboxGet => "inbox.get",
            InboxRows { .. } => "inbox.rows",
            RobotJobs => "robot.jobs",
            ImageGet { .. } => "image.get",
            WebIcon { .. } => "web.icon",
            WebTitle { .. } => "web.title",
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
            BackupList => "backup.list",
            BackupNow => "backup.now",
            BackupRestore { .. } => "backup.restore",
            BackupOffer => "backup.offer",
            CacheClear => "cache.clear",
            TrashRestore { .. } => "trash.restore",
            TrashDrop { .. } => "trash.drop",
            UsageSummary { .. } => "usage.summary",
            ActionsList(_) => "actions.list",
            ActionsRecord { .. } => "actions.record",
            ActionsRecordMany { .. } => "actions.record_many",
            DevopsPods { .. } => "devops.pods",
            DevopsPod { .. } => "devops.pod",
            DevopsLogsQuery(_) => "devops.logs",
            DevopsTrace { .. } => "devops.trace",
            DevopsAws { .. } => "devops.aws",
            DevopsCanary { .. } => "devops.canary",
            MetricsQuery(_) => "metrics.query",
            DevopsLogGroups { .. } => "devops.log_groups",
            LogsSetView(_) => "logs.set_view",
            LogsS3List(_) => "logs.s3_list",
            LogsS3Read(_) => "logs.s3_read",
            DevopsResources { .. } => "devops.resources",
            DevopsPodLogs { .. } => "devops.pod_logs",
            DevopsShowPod { .. } => "devops.show_pod",
            RestSend(_) => "rest.send",
            IncidentList => "incident.list",
            IncidentOnCall => "incident.on_call",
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
            AppSetActions { .. } => "app.set_actions",
            AppScreenSet { .. } => "app.set_screen",
            AppBoardFilter => "app.board_filter",
            AppBoardFilterSet { .. } => "app.board_filter_set",
            AppRepoRanking => "app.repo_ranking",
            AppConfirm { .. } => "app.confirm",
            EventsSubscribe { .. } => "events.subscribe",
            LspOpen { .. } => "lsp.open",
            LspChange { .. } => "lsp.change",
            LspClose { .. } => "lsp.close",
            LspRequest { .. } => "lsp.request",
            LspStop { .. } => "lsp.stop",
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

    /// Who may call this command; an unknown method gets the narrowest access.
    pub fn access(&self) -> Access {
        // A plain shell on this PC runs whatever it is sent: only the window opens one.
        if matches!(
            self,
            Command::TerminalOpen {
                target: TerminalTarget::Local { .. },
                ..
            }
        ) {
            return Access::WindowOnly;
        }
        Self::info(self.method()).map_or(Access::WindowOnly, |m| m.access)
    }

    /// Methods only the app window may call: "only I merge" (D11) and my own approvals.
    pub fn ui_only(&self) -> bool {
        self.access() == Access::WindowOnly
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
            serde_path_to_error::deserialize::<_, Command>(serde_json::Value::Object(o))
        };
        // BoardFilter also loads from config.yaml, which keeps unknown keys, so only the API refuses them.
        let filter_keys = params.get("filter").and_then(serde_json::Value::as_object);
        if method == "board.get"
            && let Some(k) = filter_keys.and_then(|f| {
                let known = serde_json::to_value(BoardFilter::default()).unwrap_or_default();
                f.keys().find(|k| known.get(k.as_str()).is_none()).cloned()
            })
        {
            return Err(EngineError::new(
                ErrorCode::InvalidParams,
                format!("filter has no field {k}"),
            ));
        }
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
        .map_err(|e| EngineError::new(ErrorCode::InvalidParams, param_error(&e)))
    }
}

/// A params error that names its field, e.g. "until must be an RFC 3339 time".
fn param_error(e: &serde_path_to_error::Error<serde_json::Error>) -> String {
    let path = e.path().to_string();
    let field = path.strip_prefix("params.").unwrap_or("");
    let inner = e.inner().to_string();
    // chrono's parse errors say nothing about times or fields.
    let time = ["input ", "premature end of input", "trailing input"]
        .iter()
        .any(|p| inner.starts_with(p));
    match field {
        "" => inner,
        f if time => format!("{f} must be an RFC 3339 time, like 2026-12-20T09:00:00Z"),
        f => format!("{f}: {inner}"),
    }
}

/// Something a delete put in the engine's trash, named so `trash.restore` can put it back.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Trashed {
    /// A todo with its reminders, back under the same id.
    Todo {
        id: TodoId,
    },
    Reminder {
        id: ReminderId,
    },
    /// The entries the last `history.clear` removed.
    History,
    /// A dismissed notification, unread and unresolved again as it was.
    Notification {
        id: NotificationId,
    },
    /// A keystore token; its value stays in memory only, for two minutes at most.
    Secret {
        key: SecretKey,
    },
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
    /// For `web.title`: the page's title, if it has one.
    WebTitle {
        title: Option<String>,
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
    /// What `row.update_branch` did.
    BranchUpdated(BranchUpdate),
    Orchestrator(OrchestratorState),
    Notifications(Vec<Notification>),
    Chats(Vec<Chat>),
    Chat(Box<ChatDetail>),
    /// For `pr.diff`.
    Diff(Box<PrDiffText>),
    /// For `workitem.checks`.
    WorkItemChecks(Vec<crate::ghplus::WiCheck>),
    /// For `pr.findings`: `None` when no review has findings yet.
    Findings(Option<Box<crate::ghplus::PrFindings>>),
    /// For `pr.page`: the saved page and the token the extension endpoint serves it by.
    Page {
        path: PathBuf,
        token: String,
    },
    Inbox(Vec<crate::ghplus::InboxPr>),
    /// For `inbox.rows`, in the order asked.
    InboxRows(Vec<crate::ghplus::InboxRow>),
    Jobs(Box<crate::ghplus::RobotJobs>),
    Usage(Box<UsageSummary>),
    Backups(Vec<BackupInfo>),
    /// For `backup.offer`: `None` when the database and config were sound at start.
    RestoreOffer(Option<RestoreOffer>),
    Actions(Vec<ActionRecord>),
    Pods(Box<PodList>),
    Pod(Box<PodDetail>),
    Logs(Box<LogResult>),
    Aws(Box<AwsStatus>),
    CanaryRuns(Vec<crate::devops::CanaryRun>),
    Metrics(Vec<crate::devops::MetricSeries>),
    Resources(Box<ResourceList>),
    PodLogs(Box<PodLogs>),
    LogGroups(Vec<crate::devops::LogGroupInfo>),
    S3Listing(Box<crate::devops::S3Listing>),
    S3Text(Box<crate::devops::S3Text>),
    Rest(Box<crate::rest::RestResponse>),
    Incidents(Vec<Incident>),
    OnCall(Option<crate::incident::OnCall>),
    Terminal {
        id: TerminalId,
    },
    Screen(Box<ScreenContext>),
    Version(VersionInfo),
    Demo(Box<DemoStatus>),
    /// For `lsp.open`: which server has the file, or why none does.
    LspStatus(LspStatus),
    /// For `lsp.request`: the server's result, as it sent it.
    LspResult(serde_json::Value),
}

/// Whether a file has a language server, for the Files tab.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspStatus {
    /// The running server's name, e.g. "tsgo"; `None` when there is none.
    #[serde(default)]
    pub server: Option<String>,
    /// Why there is none, said plainly (missing and how to install it, or someone else's code).
    /// `None` with no server: the file's language has no server. With a server: what to know
    /// about it, e.g. that its project is a guess.
    #[serde(default)]
    pub note: Option<String>,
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
    /// Dev container agents whose container pabrica stopped for sitting idle, by agent id, with when.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub idle_stopped: std::collections::BTreeMap<String, Timestamp>,
}

/// One backup in `<data>/backups`: a dated folder or a before-migration copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupInfo {
    /// The folder or file name, such as `2026-12-21` or `before-migration-v3.db`.
    pub name: String,
    /// The database copy's size.
    pub bytes: u64,
    /// Whether it holds a copy of the config folder too.
    pub has_config: bool,
    /// Staged to be put back at the next start.
    pub restore_pending: bool,
}

/// A damaged database or config found at start, and the newest backup that would put it right.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreOffer {
    /// What is wrong, in a sentence.
    pub problem: String,
    /// The backup to put back, such as `2026-12-20`; `None` when there is no good one.
    #[serde(default)]
    pub backup: Option<String>,
    /// Only the config is broken: put back just its `config.yaml`, keeping the database.
    #[serde(default)]
    pub config_only: bool,
    /// Already put back at start, because the database would not open at all.
    #[serde(default)]
    pub restored: bool,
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
pub const PROTOCOL_VERSION: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PtySize {
    pub rows: u16,
    pub cols: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TerminalTarget {
    Session {
        id: SessionId,
    },
    Shell {
        row: RowId,
    },
    /// A plain shell on this PC in `cwd` (your home folder when unset or missing), such as the
    /// DevOps page's AWS sign-in tab.
    Local {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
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
    /// `logs.set_view`: the Logs page shows this.
    LogsView {
        view: Box<crate::devops::LogsView>,
    },
    /// `devops.show_pod`: the GUI opens this pod's log pane.
    ShowPod {
        context: String,
        namespace: String,
        name: String,
    },
    /// `app.action`: the GUI runs this action, e.g. `board::NewRow`.
    Action {
        name: String,
    },
    /// `app.focus`, or a second launch.
    Focus,
    /// The human must confirm `command`. The first line of `title` is the question, the rest
    /// what I need to answer it.
    ConfirmRequest {
        id: String,
        title: String,
        command: Box<Command>,
        /// An API client asked, so I may also allow its connection for 10 minutes.
        #[serde(default)]
        per_connection: bool,
        /// I asked for it myself in the window, so it reads as my own question.
        #[serde(default)]
        mine: bool,
    },
    /// The question `id` needs no answer any more, and why.
    ConfirmEnded {
        id: String,
        why: String,
    },
    OrchestratorChanged {
        state: OrchestratorState,
    },
    /// Background work in flight now, all of it; empty when idle. For the board's busy line.
    Activity {
        activities: Vec<Activity>,
    },
    /// A language server's diagnostics for one file of a row (LSP `Diagnostic` list).
    LspDiagnostics {
        row: RowId,
        path: PathBuf,
        diagnostics: serde_json::Value,
    },
    /// What a language server start is doing for a file, for people.
    LspNote {
        row: RowId,
        path: PathBuf,
        note: String,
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
            | Event::LogsView { .. }
            | Event::ShowPod { .. }
            | Event::Action { .. }
            | Event::Focus
            | Event::ConfirmRequest { .. }
            | Event::ConfirmEnded { .. } => Topic::App,
            Event::OrchestratorChanged { .. } => Topic::Orchestrator,
            Event::Activity { .. } => Topic::Board,
            Event::LspDiagnostics { .. } | Event::LspNote { .. } => Topic::Lsp,
        }
    }

    pub fn changed(topic: Topic, refs: Vec<EntityRef>) -> Self {
        Event::Changed { topic, refs }
    }

    /// Events only the app window may see: a confirm id lets its holder say yes.
    pub fn ui_only(&self) -> bool {
        matches!(
            self,
            Event::ConfirmRequest { .. }
                | Event::ConfirmEnded { .. }
                | Event::LspDiagnostics { .. }
                | Event::LspNote { .. }
        )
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
    /// Language server diagnostics, for the window's Files tab.
    Lsp,
}

impl Topic {
    /// Every topic except per-terminal ones and `Lsp`.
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

/// The first connection number of the browser extension's calls. Socket clients count up from 0.
pub const FROM_EXTENSION: u64 = 1 << 40;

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

    /// Tells the engine the app is about to quit, so a terminal that closes from now on keeps its
    /// session. Call it before any window closes.
    pub fn stopping(&self) {
        let flag = &self.bus.stopping;
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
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

/// Sees every published event, for the action log.
pub type EventTap = Arc<dyn Fn(&Event) + Send + Sync>;

/// Fan-out of events to subscribers, filtered by topic.
#[derive(Clone, Default)]
pub struct EventBus {
    subs: Arc<Mutex<Vec<Subscriber>>>,
    tap: Arc<Mutex<Option<EventTap>>>,
    stopping: Arc<std::sync::atomic::AtomicBool>,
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

    /// The app is about to quit; see [`EngineHandle::stopping`].
    pub fn is_stopping(&self) -> bool {
        self.stopping.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Calls `tap` with every event published from now on, by any clone of this bus.
    pub fn set_tap(&self, tap: EventTap) {
        *self.tap.lock().unwrap_or_else(|e| e.into_inner()) = Some(tap);
    }

    pub fn publish(&self, ev: Event) {
        let tap = self.tap.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(tap) = tap {
            tap(&ev);
        }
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

#[cfg(test)]
mod access_tests {
    use super::*;

    #[test]
    fn old_method_and_param_names_are_refused_since_protocol_2() {
        use serde_json::json;
        let parse = |v: serde_json::Value| serde_json::from_value::<Command>(v);
        assert!(parse(json!({"method": "devops.logs.query", "params": {}})).is_err());
        let old = json!({"method": "app.screen_set", "params": {"context": {"page": "todo"}}});
        assert!(parse(old).is_err());
        assert!(parse(json!({"method": "chat.get", "params": {"id": "chat_1"}})).is_err());
        assert!(parse(json!({"method": "chat.get", "params": {"chat": "chat_1"}})).is_ok());
        let add = |key: &str| {
            parse(json!({"method": "artifact.add",
                "params": {key: "row_1", "kind": "link", "title": "t", "content_md": "x"}}))
            .unwrap()
        };
        assert_ne!(add("row_id"), add("row"), "row_id is no longer read");
        assert_eq!(PROTOCOL_VERSION, 2);
    }

    #[test]
    fn every_method_states_who_may_call_it() {
        for m in Command::METHODS {
            let says = m.help.to_lowercase().contains("window only");
            assert_eq!(
                says,
                m.access == Access::WindowOnly,
                "{}: help and access disagree",
                m.name
            );
            assert_eq!(m.writes, m.access.writes(), "{}", m.name);
        }
        let reads_only = |name: &str| Command::info(name).is_some_and(|m| !m.writes);
        for name in ["app.navigate", "app.action", "actions.record"] {
            assert!(!reads_only(name), "{name} must count as a write");
        }
        for name in ["chat.confirm", "chat.set_allow_writes"] {
            assert_eq!(
                Command::info(name).map(|m| m.access),
                Some(Access::WindowOnly)
            );
        }
        let agent_denied =
            |name: &str| Command::info(name).is_some_and(|m| m.access.agent_denied());
        for name in [
            "app.navigate",
            "app.action",
            "chat.send",
            "chat.create",
            "task.reply",
            "notification.read",
            "notification.dismiss",
            "dnd.set",
            "config.patch",
            "terminal.input",
        ] {
            assert!(agent_denied(name), "{name}");
        }
        assert!(Command::info("app.action").is_some_and(|m| m.access.chat_denied()));
        for name in ["image.get", "web.icon", "web.title"] {
            let a = Command::info(name).map(|m| m.access);
            assert!(
                a.is_some_and(|a| !a.writes() && a.agent_denied() && a.chat_denied()),
                "{name}"
            );
        }
    }
}

#[cfg(test)]
mod params_tests {
    use super::*;
    use serde_json::json;

    fn message(method: &str, params: serde_json::Value) -> String {
        let e = Command::from_method(method, params).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidParams);
        e.message
    }

    #[test]
    fn a_bad_time_names_its_field() {
        assert!(
            message("dnd.set", json!({"until": "garbage"}))
                .starts_with("until must be an RFC 3339 time")
        );
        assert!(
            message("actions.list", json!({"since": "yesterday"})).starts_with("since must be")
        );
        assert!(
            message("todo.create", json!({"title": "x", "due_at": "tomorrow"}))
                .starts_with("due_at must be")
        );
    }

    #[test]
    fn unknown_filter_keys_are_refused() {
        assert_eq!(
            message("board.get", json!({"filter": {"kind": "bug"}})),
            "filter has no field kind"
        );
        assert!(Command::from_method("board.get", json!({"filter": {"kinds": ["bug"]}})).is_ok());
        assert!(message("actions.list", json!({"nope": 1})).contains("nope"));
    }
}

/// What `row.update_branch` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchUpdate {
    /// The base merged in and the branch was pushed.
    Merged,
    /// The branch already had everything on the base.
    UpToDate,
    /// The merge conflicted, was undone, and a Resolve conflict task was made.
    Conflict,
}
