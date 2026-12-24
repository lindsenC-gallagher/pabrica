# Data model

## What it does

`pabrica-core` defines every domain type and the pure rules over them. It does no IO. Every other crate builds on it, and only stream S0 edits it.

## Behaviour the user sees

- **Rows** are the horizontal lanes on the board. Each is one unit of work.
- **Tasks** are the cards. Each has a status and at most one assignee. The board shows three columns (U1): Blocked (red) and Answered (green) cards sit in In progress.
- **Agents** appear as people: "Architect", "Developer 1", "me".
- **Links** let any item point at a PR, a work item, a todo or another row.

## Key types

```rust
pub struct Row {
    pub id: RowId,
    pub kind: RowKind,            // Feature | Bug | PrReview | WorkItem | Personal | Prompt | Pabrica
    pub title: String,
    pub body_md: String,
    pub state: RowState,          // Open | Closed
    pub rank: i64,                // lower = higher on the board = higher priority
    pub hold: bool,               // true: agents must not start it
    pub yolo: bool,               // U9: agents decide for me; feature and bug rows only
    pub parent: Option<RowId>,    // groups rows split from one feature
    pub depends_on: Vec<RowId>,
    pub repo: Option<RepoId>,
    pub branch: Option<String>,
    pub pr: Option<PrRef>,        // at most one PR per row
    pub work_item: Option<WorkItemRef>,
    pub created_at: Timestamp,
    pub closed_at: Option<Timestamp>,
}

pub struct Task {
    pub id: TaskId,
    pub row_id: RowId,
    pub kind: TaskKind,
    pub title: String,
    pub body_md: String,
    pub status: TaskStatus,       // Waiting | InProgress | Blocked | Answered | Closed
    pub block: Option<BlockReason>,
    pub resolution: Option<Resolution>, // Done | Cancelled | Superseded
    pub assignee: Option<AgentId>,
    pub depends_on: Vec<TaskId>,
    pub origin: TaskOrigin,       // Pipeline | Event { key } | Manual | Agent
    pub session: Option<SessionId>,
    pub order: i64,
    pub answer: Option<ClaudeAnswer>, // the Claude bot's reply, on a Claude mention
}

pub struct ClaudeAnswer { pub author: String, pub excerpt: String, pub url: String, pub at: Timestamp }

pub enum TaskKind {
    Research, Plan, Develop, Review, Test, HumanReview,   // feature pipeline
    Investigate, Fix,                                     // bug pipeline
    Split, PrSummary, CodeReview,
    AddressComment, TriageComment, FixCi, FixTests, ResolveConflict, UpdateBranch,   // TriageComment: a person's review thread, judged read-only then Blocked (U21)
    Mention, Merge, ClaudeMention, CleanupReady, CleanupMerged,
    Manual,
}

pub enum BlockReason {
    PermissionRequest { tool: String, detail: String },
    Question { text: String },
    HumanReview, Signoff, MergeDecision, Mention { url: String },
    AgentFailed { error: String },
    Manual,
}

pub struct Agent {
    pub id: AgentId,
    pub name: String,
    pub role: AgentRole,          // Architect | Developer | Reviewer | Tester | Dynamic | Human
    pub model: ModelPolicy,       // Fixed(String) | Dynamic
    pub enabled: bool,
}

pub struct Session {
    pub id: SessionId,
    pub claude_session_id: Option<String>,
    pub task_id: Option<TaskId>,  // None for chat sessions
    pub agent_id: AgentId,
    pub cwd: PathBuf,
    pub model: String,
    pub state: SessionState,      // Starting | Running | WaitingHuman | Idle | Interactive | Interrupted | Ended
    pub context_tokens: u64,
    pub context_limit: u64,
}

pub enum EntityRef {
    Row(RowId), Task(TaskId), Todo(TodoId),
    Pr(PrRef), WorkItem(WorkItemRef), Url(String),
}

pub struct Artifact { pub id: ArtifactId, pub row_id: RowId, pub task_id: Option<TaskId>,
    pub kind: ArtifactKind /* Research | Plan | Summary | ReviewReport | File | Link */,
    pub title: String, pub content_md: String, pub path: Option<PathBuf> }

pub struct Decision { pub id: DecisionId, pub row_id: RowId, pub question: String,
    pub choice: String, pub why: String /* also read as `reason` */, pub made_by: AgentId, pub at: Timestamp,
    pub task_id: Option<TaskId>,   // the deciding task; a rejected YOLO decision sends it back
    #[serde(flatten)] pub yolo: OnBehalf }

// U9: what a decision made on my behalf in a YOLO row carries. All empty otherwise.
pub struct OnBehalf { pub on_behalf_of_user: bool, pub significance: Option<Significance /* Low | Medium | High, rank 1..3 */>,
    pub alternatives: Vec<String>, pub how_to_reverse: String, pub review: Option<DecisionReview /* accepted, note, at */> }
```

`Todo`, `Reminder`, `HistoryEntry`, `Notification` and `IntegrationEvent` are defined in their own specs and live in core too.

## Pure rules

```rust
/// Tasks a new row starts with, each depending on the one before.
pub fn pipeline_for(kind: RowKind, templates: &PipelineTemplates) -> Vec<NewTask>;

/// The stepper position: phase of the first open pipeline task.
pub fn derive_phase(row: &Row, tasks: &[Task]) -> Phase;

/// Dynamic tasks for an event, skipping any whose origin key already exists.
pub fn tasks_for_event(row: &Row, tasks: &[Task], ev: &IntegrationEvent, me: &Identity) -> Vec<NewTask>;

/// Allowed status changes. Rejects e.g. Closed -> InProgress without a reopen.
pub fn transition(task: &Task, to: TaskStatus, why: TransitionCause) -> Result<Task, RuleError>;

/// For a ClaudeAnswered event: the open Claude mention task it answers, and the answer.
pub fn claude_answer_for(row: &RowId, tasks: &[Task], ev: &IntegrationEvent) -> Option<(TaskId, ClaudeAnswer)>;

/// True when the row should close: PR merged (or no PR) and no open tasks.
pub fn row_should_close(row: &Row, tasks: &[Task], pr: Option<&PrSnapshot>) -> bool;

/// Which role a task kind needs, and whether it writes to the worktree.
pub fn role_for(kind: TaskKind) -> AgentRole;
pub fn writes_worktree(kind: TaskKind) -> bool;
```

A task is **Blocked** in exactly two cases: its session is waiting on the human, or it is assigned to me, ready, and its kind is `HumanReview`, `Merge` or `Mention`. `Manual` tasks assigned to me stay in Waiting until I start them, so a personal row is not a wall of red.

A **Claude mention** task (decision U2) comes from my own `@claude` comment on a tracked PR or MR, one task per comment id (origin key `<pr>:claude_mention:<comment id>`). Someone else's `@claude` makes nothing. Nobody is assigned and `TaskKind::runs_remotely` is true, so `settle` moves it straight to In progress and no local agent ever starts it: the Claude app does the work. When the Claude bot replies, `TransitionCause::Answered` moves it to **Answered**, stores the reply in `answer` and assigns it to me. Answered is open, so the row stays open, and only I close it. A closed or already answered mention ignores further answers.

**YOLO rows (U9):** `pipeline_for` turns the template's `HumanReview` into `Signoff` when `row.yolo` (`review_kind`), and `RowKind::takes_yolo` allows YOLO on feature and bug rows only. A `Signoff` is mine, Blocked with `BlockReason::Signoff` once Test closes, like Human review. `Decision::signoff_key` sorts high significance first, then oldest first; `awaits_signoff` is true for an on-behalf decision with no verdict yet. `decision.review { id, accept, note }` (window only) records my verdict.

Phase mapping: `Research`/`Investigate` show as research, `Plan` as plan, `Develop`/`Fix` as development, `Review` as review, `Test` as test, `HumanReview` and `Signoff` as human review. A row with nothing started is proposed. A closed row is complete.

## Protocol

`Command`, `Reply`, `Event`, `Topics` and `EngineHandle` live in `core::protocol`. `Command` is `#[serde(tag = "method", content = "params")]`, so its variant names are the API method names (see `api-cli.md`). `core::fixtures` (feature `fixtures`) provides `FakeEngine` and sample data.

## Acceptance criteria

1. Every type derives `Serialize`, `Deserialize`, `Clone`, `Debug`, `PartialEq`.
2. `pipeline_for` returns the pipelines in `PLAN.md`, unless config `pipelines` sets a row kind's list (2026-12-19).
3. `derive_phase` is covered for every row kind, including a reopened task.
4. `tasks_for_event` creates one task per origin key and never a duplicate.
5. `transition` rejects illegal moves with a typed error.
6. The crate has no dependency on tokio, rusqlite, reqwest or gpui.
7. `FakeEngine` answers `BoardGet` with at least five rows covering every row kind and task status.

## Status

**Done (S0, 2026-12-16).** All seven acceptance criteria hold, with 66 unit tests in `pabrica-core`.

- **Types**: every type above, plus todo, reminder, history, notification, chat, screen context, theme and integration types. All derive `Serialize`, `Deserialize`, `Clone`, `Debug` and `PartialEq`.
- **Rules** (`rules.rs`): `pipeline_for`, `build_tasks`, `settle`, `needs_me`, `derive_phase`, `transition`, `tasks_for_event`, `row_should_close`, `role_for`, `role_fits`, `writes_worktree` and `default_model`.
- **Other pure rules**: `due_reminders`, `parse_quick_add` and `todo_section` (todo spec), and `route` (notifications spec).
- **Protocol**: `Command` with all 90 API methods, `Command::METHODS` (help and a writes flag), `Command::from_method`, `Reply::to_result_value`, `Event`, `Topics`, `EngineHandle` and `EventBus`.
- **Fixtures** (feature `fixtures`): `FakeEngine`, a six-row sample board, and `examples()`, which gives one sample of every command.

**Where this differs from the spec**

- `pipeline_for` takes `&Row`, not `RowKind`, so new tasks know their row. `NewTask.after_previous` chains a batch.
- `Task` has two more fields, `url` and `created_at`. `Session` adds `cost_usd`, `last_action` and `updated_at`. `Artifact` adds `created_at`.
- `MergeConflict`, `BranchBehind` and `PrMergeReady` carry `head_sha`, and `WorkItemChanged` carries `rev`, so each new occurrence gets a fresh dedupe key.
- Only feature and bug rows get repair, merge and cleanup tasks. Every row kind gets mention tasks. A kind like Fix CI keeps at most one open copy per row.
- Time uses `chrono` rather than `time`, and the time zone in `parse_quick_add` is a `FixedOffset`.
- `Theme` lives in core because the protocol carries it. `pabrica-config` re-exports it.
- `Reply::Config` carries JSON, because pabrica-config owns the config schema.

- **U2 (2026-12-17), additive**: `TaskStatus::Answered`, `TaskKind::ClaudeMention` with `runs_remotely()`, `Task.answer` and `ClaudeAnswer`, `EventKind::ClaudeMention` / `ClaudeAnswered` with `claude_mention_key`, `TransitionCause::Answered`, `claude_answer_for`, `BoardFilter.answered`, `BoardCounts.answered` and `NotificationKind::ClaudeAnswered`. The sample board has one Answered card.

- **U9 (2026-12-17), additive**: `Row.yolo`, `NewRow.yolo`, `RowPatch.yolo`, `RowKind::takes_yolo`, `TaskKind::Signoff`, `BlockReason::Signoff`, `Decision.task_id` and `Decision.yolo: OnBehalf` (`on_behalf_of_user`, `significance`, `alternatives`, `how_to_reverse`, `review`), the same on `NewDecision`, `why` also read as `reason`, `Significance` with `rank()`, `DecisionReview`, `rules::review_kind`, and the window-only `Command::DecisionReview` (`decision.review`).

**Left for later**: nothing in core. Other streams can ask S0 for new types or commands.

- **2026-12-17, additive**: `PrSnapshot.my_review: Option<MyReview>` (`MyReviewState`: approved, changes requested, commented, dismissed; `commit`), `EventKind::{MyApprovalReset, MyApproved, MyReviewComment, MyCommentAnswered, MyCommentResolved}`, `my_comment_key`, `TaskKind::{ReReview, AwaitAuthor, CheckReply}`, `rules::{comment_wants_change, check_reply_for, my_comment_tasks}`. `needs_me` blocks a `ReReview` as `HumanReview`; `is_available` is false for `AwaitAuthor`.

- **Action log (2026-12-20), additive**: `actions.rs` with `ActionRecord` (id, at, actor, kind, name, target, error, payload), `Actor` (`Me`, `Agent { agent, session }`, `AskClaude { chat }`, `Integration { provider }`, `Api { connection }`), `ActionKind` (command, navigation, ui_action, task_move, agent_tool_call, config_change, integration) with `of_method`, `ActionFilter` (since, until, actor, kind, name, limit 1000 by default, 0 for all), and the pure `scrub_payload` (hides fields named like a token, secret, password, key or `value`, and strings that start like a GitHub, GitLab, Slack or bearer token; cuts text over 500 characters to its length) and `changed_keys` (a config patch's dotted keys). Protocol: `Command::ActionsList` (`actions.list`), `Command::ActionLog` (`actions.record`) and `Reply::Actions`.
- **Logins in URLs (2026-12-24):** the action log and `scrub_text` show `https://(hidden)@host` for `https://user:pass@host`.
- **Action log holds everything (2026-12-20), additive**: `Actor::System` (the app itself), ten more `ActionKind`s (`event`, `state_change`, `timer`, `poll`, `session_event`, `lifecycle`, `connection`, `secret`, `notice`, `ui_event`), `ACTOR_KINDS`, `ActionLogItem`, `Command::ActionLogMany` (`actions.record_many`) and `EventBus::set_tap`, which sees every published event.
