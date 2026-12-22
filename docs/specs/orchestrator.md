# Orchestrator

## What it does

The orchestrator is the engine. It owns the command loop, decides which agent works on which task, prepares an isolated workspace, starts Claude sessions, and turns integration events into tasks. It is deterministic code and runs headless in tests.

## Behaviour the user sees

- **New rows are picked up without being told**, unless the row is on hold or the queue is paused.
- **Agents finish the top row first.** They do not start a third row while two are in flight (`max_active_rows`).
- **Never more than `max_parallel_agents` sessions run at once.**
- **Two agents never edit the same checkout.** Each row has its own worktree and branch.
- **A task that needs you turns red** and the agent's slot is freed for other work.
- **Your own `@claude` comment shows as a Claude mention card In progress** while the Claude GitHub app works on it. No local agent starts for it. When Claude replies, the card turns green (Answered), becomes yours, and a "Claude answered" notification links to the reply. You close it (`c`) once you have read it. The same works for my `@claude` on a GitHub issue: with no open row for that issue, a Personal row "Issue o/r#N" (the issue URL as its body) opens for it and closes when its tasks are closed.
- **After a restart**, interrupted sessions resume where they stopped.
- **Pause / resume** the whole queue from the sidebar or with `orchestrator.pause`.

## The scheduling pass

The pass runs on every engine event and on a 5 second tick. It is a pure function so it can be unit tested.

```rust
pub struct SchedInput<'a> {
    pub rows: &'a [Row], pub tasks: &'a [Task], pub agents: &'a [Agent],
    pub sessions: &'a [Session], pub limits: Limits, pub paused: bool,
}
pub struct Limits { pub max_parallel_agents: usize, pub max_active_rows: usize }
pub struct Assignment { pub task: TaskId, pub agent: AgentId, pub model: String, pub session: SessionPlan }
pub enum SessionPlan { Fresh, Resume(SessionId) }

pub fn plan(input: &SchedInput) -> Vec<Assignment>;
```

1. **Ready tasks**: `rules::is_available` (status Waiting, all `depends_on` closed, row open and not on hold, row dependencies closed, not snoozed; the board's Available column uses the same function, U13) and assignee is not me. Claude mention tasks are never ready: their role is Human and nobody is assigned until Claude answers.
2. **Order**: (a) rows with a started task before untouched rows, (b) row rank, (c) repair kinds first: `ResolveConflict`, `UpdateBranch`, `FixCi`, `FixTests`, `AddressComment`, cleanup, then pipeline kinds, (d) oldest first.
3. **Focus rule**: skip a task in an untouched row while the count of rows in flight is at `max_active_rows`. A row is in flight when it has an agent's task (not one assigned to me) In progress or Blocked. Claude mention tasks never count: the Claude app works on them, not a local slot, so neither In progress nor Answered ones make a row started or in flight.
4. **One agent per row** (2026-12-18): skip a task when its row already has an agent task In progress, or Blocked and not assigned to me (it keeps its session and its tree). Readers wait too, so a branch has one Claude session at a time and no two agents touch its files. Test: `one_agent_per_row_at_a_time`.
   - **In-place repos**: for a repo with `isolation: in_place`, skip a task when another row of that repo is in flight. `ensure` checks out the row's branch (or the PR head for a review) and refuses when the checkout has uncommitted changes.
5. **Capacity**: stop when running sessions, live sessions waiting on me, processes still finishing their last turn after `task.complete` (up to 120 s), and new assignments reach `max_parallel_agents`. A busy agent includes one whose live session waits on me. A finishing process holds a slot but not its agent, so the row moves on to the next role.
6. **Agent match**: the task's assignee if set and idle (a manual `task.assign` waits for that agent, U14); otherwise the first idle agent. Agents are Agent 1 to N (`orchestrator.max_parallel_agents`), all general.
7. **Model**: the model table in `agents-claude.md` for the task kind.
8. **Session plan**: `Resume` for interrupted sessions. Otherwise `agents.clean_session` decides, falling back to `default_clean_session(kind)`: Plan and repairs carry on by default, everything else starts `Fresh`, so nobody checks work in the session that wrote it. A kind that carries on takes its parents' session (Plan: Research or Reproduce; repairs: Develop or Fix), or the row's latest for any other kind, each only under the context threshold.
9. **Token switches**: kinds in `orchestrator.manual_kinds` are never picked up on their own. They wait in Available until I assign an agent to the task.

## Workspaces

```rust
#[async_trait]
pub trait Workspaces: Send + Sync {
    async fn ensure(&self, row: &Row, repo: &RepoConfig) -> Result<PathBuf, WorkspaceError>;
    async fn remove(&self, row: &Row) -> Result<(), WorkspaceError>;
    /// Pushes the row's branch to `origin`: never forced, never the default branch.
    async fn push(&self, row: &Row, repo: Option<&RepoConfig>) -> Result<PushOutcome, WorkspaceError>;
}
```

| Isolation | What `ensure` does |
|---|---|
| `worktree` (default) | `git worktree add <data>/worktrees/<repo>/<row-slug> -b pabrica/<row-slug>` from the default branch |
| `clone` | A full clone in the same place |
| `in_place` | Uses the repo path as is; only one row per repo may be in flight |
 `remove` never deletes a folder with uncommitted changes, or with commits that are on no remote and not on the base branch (unless the PR merged). It keeps the folder and raises a notification instead.
PR review rows check out the PR head in a detached worktree. Rows with no repo run in a scratch folder. The `CleanupMerged` task ends with `remove`.

**Branch push.** When a Develop or Fix task completes, the engine pushes the row's branch to `origin` with `git push -u origin refs/heads/<b>:refs/heads/<b>`. It never forces, never pushes the default branch, and skips a repo with no `origin`, a PR review row, or a branch with no new commits. The result is one "Branch push" artifact on the row, replaced on each push. A failure also raises an `IntegrationProblem` notification. Git runs with `GIT_TERMINAL_PROMPT=0`, so a credential prompt fails instead of hanging.

## Events to tasks

The engine receives `IntegrationEvent`s from the poller, finds the row by `PrRef` or `WorkItemRef`, calls `core::tasks_for_event`, stores the new tasks and raises notifications. It also:

- **Links a PR** to a row when a PR appears on the row's branch.
- **Links a work item** when the PR title or body has `AB#<id>`.
- **Creates a PR review row** for a new review request when `auto_track_review_requests` is on.
- **Closes rows** when `core::row_should_close` is true. Open tasks on a merged PR review row are cancelled.
- **Supersedes** stale repair tasks, for example a Fix CI task when a newer commit goes green.
- **Claude mentions** (U2): `ClaudeMention` creates the task through `tasks_for_event` (only for my own comments), and `core::settle` moves it straight to In progress. `ClaudeAnswered` finds the open mention task by its key (`core::claude_answer_for`), moves it to Answered with `TransitionCause::Answered` (which stores the reply and assigns it to me) and raises a `ClaudeAnswered` notification with "Open in browser". Leaving Answered (closing it) resolves that notification. A late answer to a closed mention does nothing.

## Session outcomes

| Driver event | Engine action |
|---|---|
| Agent calls `task.complete` | Close task, store artifacts, re-plan; push the branch after Develop or Fix |
| Agent calls `task.block` or asks a question | Task to Blocked with the question, assignee stays, slot freed |
| Permission request | Task to Blocked with `PermissionRequest` |
| Turn ends with no report | Task to Blocked, `Question` with the last message |
| Process error | Retry once with `--resume`, then Blocked with `AgentFailed`; I can then Try again or Start over (`task.retry`) |
| You answer | Task back to In progress, session resumes when a slot is free |

## Engine entry point

```rust
pub struct EngineDeps {
    pub store: Arc<dyn StoreApi>, pub config: Arc<dyn ConfigApi>,
    pub providers: Vec<Arc<dyn Provider>>, pub driver: Arc<dyn AgentDriver>,
    pub workspaces: Arc<dyn Workspaces>, pub clock: Arc<dyn Clock>,
}
pub struct Engine;
impl Engine {
    /// Spawns the loop on the current tokio runtime and returns the handle.
    pub fn start(deps: EngineDeps) -> EngineHandle;
}
```

One task owns all mutable state and handles `Command`s in order, so there are no locks around the domain.

**Pool clones (this round)**

- A dirty clone is not skipped at once. If its repo has `init_prompt`, the engine runs `claude -p <init_prompt>` there (git tools only) and uses the clone if it is then clean.
- A clone that stays dirty is left out of the free pool for two minutes, so the scheduler picks another.
- "No free clone" sends the task back to Waiting, not Blocked, so the next free agent takes it.
- A row can name an agent (`Row.agent`); its tasks run there unless a task names its own.

## YOLO rows (U9)

A feature or bug row with `yolo` on runs to the end without me. Agents decide, pabrica records each call, and a Signoff at the end lists them for me. The code is in `yolo.rs`.

| What happens | In a YOLO row |
|---|---|
| A task's first question (`task.block`, AskUserQuestion, or a silent turn end) | pabrica answers "YOLO: decide yourself and record the decision" and records it as a medium decision. A `task.block` mid-turn is answered when the turn ends. |
| A second question from the same task | Turns red and notifies me, as today |
| A permission request inside the worktree, not a hard limit | Allowed. One low decision per task and tool lists what ran. |
| A hard-limit request | Turns red and notifies me, as today |
| `decision.add` from an agent | Counts as made on my behalf. `made_by` and `task_id` default to the session's. |
| Notifications | Only for a task that waits on me: hard-limit permission, second question, agent failure, Signoff ready, Merge ready |

**Hard limits** (`yolo::hard_limit`) always ask me:

- merging, marking ready (`gh pr merge/ready`, `pabrica api pr.merge/pr.mark_ready`)
- a force push, `git push` naming `main`/`master`, a `+` or `:` refspec, `--delete` or `--all`
- `git push`, `git fetch` or `git pull` naming a URL or any remote but `origin` (also `--repo`, `--receive-pack`, `--upload-pack`), `git remote` changes, `git config` writes, and git's own `-c`, `--config-env`, `--git-dir` and `--work-tree` options (`git_limit`, which reads past `-C`)
- any `gh` call that is not a read: only `gh pr view/list/status/diff/checks`, `view/list/status/watch` on issues, releases, repos, runs, workflows, gists and labels, `gh search`, and `gh api` with no `-f/-F/--field/--input` and no method but GET run without asking (`gh_limit`)
- code given on the command line: `node/bun/deno -e/-p/--eval`, `python -c`, `ruby/perl -e`, `php -r`, `sh/bash -c` (any `-c` cluster), every `powershell`/`pwsh`/`cmd` call, `eval`, `iex`/`Invoke-Expression` (`runs_inline_code`)
- an Edit or Write under `.git/` (it could repoint `origin` or add a hook)
- any `pabrica api` method an agent may not call (`secret.*`, `config.patch`, `terminal.*`, `app.*` navigation and actions, chat writes, `task.reply`, notifications, `dnd.set`; DECISIONS C9)
- `WebFetch` to a host not in `agents.web_hosts` (default empty), and every `WebSearch` (DECISIONS C12)
- deleting a branch (`git branch -d/-D`) or a worktree (`git worktree remove/prune`)
- network installs and transfers: `npm/pnpm/yarn install|add`, `pip install`, `cargo install|add`, `go get`, `curl`, `wget`, `irm`/`Invoke-RestMethod`, `iwr`, `ssh`, `scp`, `rsync`, `nc`, `winget`, `npx` and the like
- any path outside the worktree (absolute elsewhere, `..`, `~`), `sudo`, command substitution, MCP or unknown tools
- any untrusted session (a review of someone else's code never runs in YOLO)

**Signoff.** The pipeline's Human review is a `Signoff` task. Its body lists each on-behalf decision, high first, with choice, alternatives, reason, how to reverse, who made it and my verdict. `decision.review` (window only) accepts one, or rejects it with a note. A reject reopens the deciding task with my note, reruns the phases after it, and replaces a red Signoff with a new one that waits for the rerun. Closing the Signoff ("Approve all") accepts what is left and marks the PR ready, like Human review. Merge then comes with the merge-ready event, still mine.

**Switching.** Only I switch YOLO: an agent or chat session gets `Forbidden`. Switching swaps the row's open Human review and Signoff tasks.

## Acceptance criteria

1. `plan` tests cover: priority order, started-row preference, the focus cap, the WIP cap, one agent per row, role matching, dynamic agents, hold and pause.
2. With fake driver and store, a new feature row runs research to human review with no input, then stops Blocked on me.
3. Two rows in one repo get two worktrees on two branches.
4. A simulated `CiFailed` event produces one Fix CI task; a repeat of the same event produces none.
5. A merged PR creates a cleanup task, then the row closes and the worktree is removed.
6. Killing the engine mid-session and restarting resumes the session with the stored Claude session id.
7. No test needs a window, a network or a real `claude` binary.

## Status

**Engine done (S8)** in `crates/pabrica-orchestrator`. 52 tests pass with fakes for the driver, providers, workspaces, PTYs, clock and notifier.

- **Review fixes (2026-12-17):** findings 1–7, 9, 13–18, 21–23, 25 and 26 are fixed, each with a test (see `docs/REVIEW.md`). Usage per turn is recorded (U3). Answered `@claude` mentions from before tracking stay history across restarts. 79 tests pass.

- **Loop:** `Engine::spawn(EngineDeps)` owns a sync `State`; every message runs reminders, `plan`, `begin`, launch, then persists through `EngineStore` (`SqliteEngineStore` over S1, or `MemoryStore`).
- **Scheduler:** ready tasks, started rows first, focus rule, WIP limit, one agent per row, role matching, repair-first, resume of the develop session for repairs.
- **Sessions:** one retry with resume, then Blocked AgentFailed. **Try again (2026-12-21):** `task.retry` on an AgentFailed task requeues it. By default it resumes the same Claude session with "Your last run stopped with an error: …" plus my note; `fresh` ends that session so the task starts on a new one, with the note after the task prompt. An engine step that failed goes back to the engine. Anything not AgentFailed is refused with `rule`. Tests: `try_again_resumes_the_failed_session_with_the_error_and_my_note`, `start_over_runs_the_failed_task_on_a_fresh_session`, `only_a_failed_task_can_be_tried_again`. A silent turn end asks me (D9). Questions and permissions block on me and resume the same session.
- **Restart:** Running sessions with a Claude id resume with "Continue where you stopped." **Crash and reboot checked (2026-12-22):** the Claude session id is saved on the stream's first `system init` line, before the first turn ends, and a kill before that line requeues the task on a fresh session. A crashed session now waits 15 s (`RETRY_DELAY_SECS`, held off the queue in `State::retry_at`) before its one retry, because a Windows shutdown can kill `claude` before pabrica: the instant retry used to die too and block the task as Agent failed. Now the task waits and resumes after the reboot. A session taken over in the terminal stays Interactive across a restart, and opening its terminal again is allowed when no live terminal holds it (it used to say "already open" for good). Tests in `tests/restart_tests.rs`.
- **Review threads (2026-12-17, D12):** one task per unresolved thread, picked up like any repair task (subject to `auto_start`, pause and hold). A bot's thread (Copilot) is an `AddressComment`: the agent fixes and commits, and on `task.complete` its summary is posted as the thread reply and the thread resolved (`ProviderAction::ResolveThread`), after the branch push; a failed push leaves it open. A person's thread is a `TriageComment`: a Reviewer agent with read-only tools (untrusted flags, writes refused without asking) judges whether it looks AI-written and whether it agrees, then calls `task.block`. Either kind that blocks is assigned to me and its session ends; a triage verdict is also saved as a "Comment verdict" artifact. YOLO never answers a triage. **Deciding (U23):** `task.triage` with `fix: true` makes it an `AddressComment`, clears the assignee and queues the verdict and note as `pending_prompt`; `fix: false` closes it cancelled. A `task.reply` to a blocked triage is refused. **AI-written comments settle without me (2026-12-21):** every thread's task is titled "Comment from {author}: …" and a person's thread's kind reads "Review comment". The judging agent reports with `task.complete` plus `verdict {ai_written, agree}` (`state::settle_comment`): AI-written and agreed turns into an `AddressComment` for any agent with the verdict as its prompt; AI-written and disagreed replies and resolves the thread (as a draft for a person's account, below); anything else (a person's comment, no verdict) blocks on me as before, and `task.block` stays the way to say "not sure". An `AddressComment` reported with `agree: false` is answered and resolved when AI-written, and goes back to me when not. Tests: `comment_tests.rs` (`fix_it_hands_the_verdict_to_an_agent_as_an_address_comment_task``, `an_ai_written_comment_it_disagrees_with_is_answered_and_resolved_without_me`, `an_ai_written_comment_it_agrees_with_goes_to_an_agent_to_fix_without_me`, `a_persons_comment_reported_with_a_verdict_still_waits_for_me`, `a_bots_comment_the_agent_disagrees_with_is_answered_and_resolved`, `dismiss_closes_the_triage_task_and_says_nothing_on_the_pr`, `a_reply_to_a_blocked_triage_points_at_the_buttons_instead_of_vanishing`). **Only a bot account is answered without me (2026-12-21, security finding 2.2):** a reply to a person's thread is never posted on its own. When an `AddressComment` or `TriageComment` from a user account would reply (the task body ends "(user account)"; `State::reply_waits`), the branch still pushes but the task blocks on `BlockReason::ReplyDraft`, assigned to me. `task.triage` `fix: true` posts the agent's Summary, or the note in its place, and resolves the thread; `fix: false` closes it with nothing posted. A `task.reply` to it is refused. The triage's `ai_written` verdict does not count, because the comment's own text can steer it. Tests: `a_persons_comment_judged_ai_written_gets_a_draft_reply_not_a_posted_one`, `the_fix_for_a_persons_comment_waits_as_a_draft_and_my_edit_is_what_posts`, `discarding_a_draft_reply_closes_the_task_and_leaves_the_thread_open`.
- **Integrations:** event dedupe, PR linking by branch, PR review rows from review requests (auto-close on merge), AB# links, cleanup after merge, CI repair superseded by a green commit.
- **Merge** only from the app window, only with an open Merge task, and only after `app.confirm` (D11). The merge sends the head SHA of that task's merge-ready event. If the head moved since, the Merge task is superseded and `pr.merge` fails with `conflict`; a new Merge task comes with the next merge-ready event. Fresh PR detail with a new head also supersedes it. `pr.mark_ready` is idempotent; closing human review marks the PR ready once. Fresh PR detail that shows the PR open and out of draft closes any open Mark ready step on its rows as done, so a row made from a PR that is already ready never shows it waiting (test `a_row_made_from_a_ready_pr_does_not_wait_to_mark_it_ready`). A failed mark-ready forgets the attempt, so `pr.mark_ready` retries it without a restart; a failure in the background raises a notification.
- **Send back:** `task.reopen` with a note passes the note to the agent. Reopening a Develop or Fix task also reopens the Done tasks that depend on it (Review, Test) and puts a Human review that waits on me back in the queue, so it turns red again only after the rerun (`requeue_after`). Test: `sending_back_develop_reruns_review_and_test_before_human_review`.
- **Terminal:** `terminal.*` takes a session over (headless stopped, D8), buffers output until the first resize, and hands the task back when the PTY exits. PTYs die on shutdown.
- **App wiring:** `start_from_system()` builds config, store, a `StoreProviders` factory, the Claude driver, worktrees, toasts and autostart.
- **Integration test:** `integration.test` signs in through a `Connector` (real: `HttpConnector`, no cache) with the typed token, or the saved one when the field is blank, and replies `Identity` or a plain-language error. `integration.status` also lists configured accounts that are not connected.
- **Cache:** `cache.clear` empties the HTTP cache (`Store::cache_clear`).
- **Models:** every assignment takes `pick_model(agent, kind, ModelTable(agents.models))`: fixed agents keep their model, dynamic ones use config, then the built-in table.
- **Context:** a `ContextMonitor` per task session. When a turn ends and the task waits for me, at `compact_at` the engine sends `/compact`; at `fresh_at` it asks for a Handoff artifact, then ends the session at the next turn end. My answer (kept if it arrives mid-handoff) then starts a fresh session, whose prompt carries the row artifacts.
- **Chat:** `chat.*` runs in `chat.rs` (see `chat.md`). Chats are saved in kv (`chat:<id>` plus `chats.index`) and take no agent slot.
- **Claude mentions (U2, 2026-12-17):** my `@claude` comment becomes a session-less In progress task that takes no row slot; the bot's answer moves it to Answered, assigns it to me and notifies; closing it resolves the notification. GitHub and GitLab accounts pass their `claude_bot` to the provider. Tests: the engine run (mine vs someone else's, answer, notification, close) and the scheduler slot rule.

- **Live accounts (2026-12-17):** providers are built per configured account by a `ProviderFactory` (`EngineDeps::accounts`) and rebuilt when the account (config patch or file edit) or its token (`secret.set` / `secret.delete`) changes; the old poller is aborted and its health dropped. Other providers keep running. A removed account or token stops its provider. Test: `tokens_and_accounts_apply_without_a_restart`.
- **@claude on issues (2026-12-17):** a `Url`-target `ClaudeMention` of mine opens a Personal row for the issue unless one is open or the mention was already handled; `Tracked::issues` lists the issue URLs of open rows so the provider reads them every round. Test: `my_claude_mention_on_an_issue_opens_a_row_that_closes_when_read`.

- **Review fixes (2026-12-17):** each provider polls through S3's `poller::spawn` (backoff, quota slow-down, jitter, long wait after a sign-in failure) with its own share of `Tracked`. Events of a provider whose identity is unknown wait while it is fetched again (also retried on each poll). A PR links to a row by branch only in the same repo (repo id or folder name matches the PR repo name). An unanswered merge confirm is refused after ten minutes. Terminal output held before the first resize is capped at 1 MiB.

- **E2E (2026-12-17):** real opus run, see `docs/E2E.md`. Task agents run `pabrica api` reporting calls without asking, including the heredoc form (`heredoc_api_call`). Completing a task sends `Finish`, not `Stop`. Debug builds with `PABRICA_E2E_SOCKET_AS_UI` let the socket answer window-only prompts.
- **pr.refresh** calls `Provider::refresh_pr` and feeds its events in like a poll, then fetches fresh detail. GitLab issue rows get a short title (`Issue group/project#N`).

- **Allowed tools (2026-12-17):** trusted task sessions get `--allowedTools` for the reporting methods plus `Config::allowed_tools(row.repo)` (`agents.allowed_tools`, then the repo's list). Untrusted sessions get none. Test: `configured_allowed_tools_reach_task_sessions`.
- **Agent pool (2026-12-17):** `agents.roster[].count` (default 1) expands one entry into that many agents (`roster()` in `state.rs`). Test: `a_roster_count_lets_two_rows_use_one_role_at_once`.
- **Branch push (2026-12-17):** `Workspaces::push` and `Effect::PushBranch` after Develop or Fix; the result is a "Branch push" artifact, and a failure notifies me. Tests: `push_sends_the_row_branch_to_origin_without_force`, `push_refuses_a_diverged_remote_branch`, `a_finished_develop_task_pushes_the_branch_and_records_it`, `a_failed_push_is_recorded_and_notifies_me`.
- **One summary per report (2026-12-17):** `task.complete` skips the "Summary" artifact when a named artifact holds the same text, and replaces an artifact with the same task, kind and title (`put_artifact`). Test: `a_report_stores_one_summary_and_a_resend_replaces_it`.
- **Task snooze (2026-12-17):** `task.snooze { id, until }` ("Not yet" on a Merge task) moves a task that waits on me back to Waiting and keeps it there until `until`: the scheduler skips it, `settle` does not turn it red, so it is out of the "blocked on me" count, and its notification is resolved. Snoozes are kept in kv `tasks.snoozed`, so they survive a restart. On the first pass after `until` the task turns red again and its notification comes back in the app. Test: `a_snoozed_merge_task_hides_until_its_time_then_comes_back`.
- **Read chains (2026-12-17):** a trusted task session's Bash call that is only reads, chained or not, runs without asking (`shell::is_read_only`). Anything it cannot read plainly asks. Untrusted sessions keep the `pabrica api`-only rule. Test: `a_trusted_chain_of_reads_runs_but_a_mixed_chain_asks`. **Path rule (security review 2026-12-21, finding 2.1):** the chain must also stay in the session's folder (`shell::is_read_only_in`, the YOLO `leaves` rule): a word with `~`, `%VAR%`, a `..` that climbs out, or an absolute path elsewhere (`/proc`, `C:/Users/me/.ssh`) asks. `cat src/x.rs`, `git diff` and `rg foo` still run. Tests: `a_read_outside_the_worktree_is_not_trusted`, `a_trusted_read_of_a_file_outside_the_worktree_asks`.
- **Task status history (2026-12-17):** `move_task` records a `TaskStatusChange` (kept in memory, saved by `Change::TaskStatus`) and `row.get` returns the row's list.
- **Session guard (2026-12-17, review 2 findings 1–2):** a call from an agent session (`Envelope::session`) that writes may name only its own task and row (`own_target` on `id`, `task_id`, `row_id`), and never `config.patch` or `terminal.*`. Snooze and reopen join the Human review and Merge window-only guard. Untrusted sessions auto-run only API reads and reports on their own task. Tests: `an_agent_session_may_only_touch_its_own_task_and_some_calls_are_window_only`, `someone_elses_pr_is_reviewed_read_only_after_i_release_it`.
- **Refused reports (review 2 finding 3):** `task.complete` checks the transition before it queues a push or adds artifacts. Test: `a_refused_task_complete_pushes_nothing_and_adds_no_artifacts`.
- **PR branch (review 2 finding 4):** a non-review row with a PR takes the PR's head branch (at create when the snapshot is known, else when its detail arrives). A new worktree on a branch that exists on `origin` starts from its head. A task that launches before the detail arrives fetches it first and uses the head branch. Only a failed fetch falls back to `pabrica/<slug>`. Tests: `a_row_made_for_a_pr_works_on_the_pr_branch`, `a_row_on_a_remote_branch_starts_from_its_head`, `a_task_that_starts_before_the_pr_detail_still_uses_the_pr_branch`.
- **Clone origin (review 2 finding 5):** a `clone` workspace takes the source repo's `origin` URL (or has no origin when the source has none), and a branch on that origin starts from its head. Test: `a_clone_pushes_to_the_source_repos_origin`.
- **Review rows on `in_place` repos (review 2 finding 6):** a PR review row gets its own worktree instead of my checkout (`sandboxed`). Test: `a_review_row_on_an_in_place_repo_gets_its_own_worktree`.
- **Default branch guard (review 2 finding 11):** push finds the default branch from config, `origin/HEAD`, then `git ls-remote --symref origin HEAD`, and skips the push when none answers. Test: `a_master_default_is_found_on_origin_and_never_pushed`.
- **E2E run 2 (2026-12-17):** see `docs/E2E.md`. Every phase that may commit (Develop, Fix, Review, Test and the repair kinds, not cleanup) pushes the branch after `task.complete` (`pushes_after`). Reopening Review or Test requeues what follows, like Develop and Fix. A status change made by `settle` (Human review turning red) is in the history, by `pabrica`. A needs-me notification cleared earlier is shown again when its task turns red again. Agent process ids go to `AgentProcesses` while the process runs, for the API server's caller check. `image.get` calls `Provider::fetch_image`. Tests: `review_and_test_push_their_commits_too`, `human_review_turning_red_is_in_the_history`, `sending_back_test_takes_human_review_off_me_until_it_reruns`, `an_agent_process_is_registered_while_it_runs`, `image_get_fetches_through_the_provider`.
- **YOLO rows (U9, 2026-12-17):** `yolo.rs` (`hard_limit`, auto-answer, auto-allow, Signoff body, `decision.review`, Approve all), hooks in `block_on_question`, the permission handler, `notify` and `row.update`; the engine refuses a YOLO switch from a session and fills `decision.add` defaults. Tests in `yolo_tests.rs`: `a_yolo_row_runs_unattended_and_ends_in_a_signoff_sorted_by_significance`, `hard_limits_and_a_second_question_still_come_to_me`, `rejecting_a_decision_sends_its_task_back_and_a_new_signoff_follows`, `only_i_switch_yolo_and_it_swaps_human_review_for_signoff`, `the_hard_limit_list`, `a_restart_never_allows_a_second_auto_answer`. **Security review 2026-12-21, finding 3:** the Bash list now also stops pushes and fetches to other remotes, remote and config changes, `gh` writes, inline code and more network tools (see Hard limits); `the_hard_limit_list` covers each. Tasks whose one auto-answer is spent are saved in kv `yolo.nudged` and loaded at start.
- **Available, assign, move and activity (U13, U14, U17, U19; 2026-12-17):** readiness is `rules::is_available` and snoozes are filtered in the pass (`SchedInput::snoozed`), not after it, so a snoozed task no longer takes an agent from the next one. `task.assign` (`State::assign_task`) and `task.move` (`State::move_by_me`, history by "me"; leaving In progress stops the agent with `AgentControl::Stop`) refuse agent sessions, and so does a `task.update` that sets `assignee` (`engine::agent_may_not`, test `an_agent_may_edit_its_task_but_not_reassign_it`). The engine publishes `Event::Activity` while a provider poll round runs. Tests: `task_assign_is_kept_by_the_orchestrator_and_checked`, `task_move_drags_a_task_to_a_column_as_me`, `a_poll_round_is_labelled_by_what_it_syncs`.
- **Cached details, refreshed in the background (2026-12-17):** `pr.get` and `workitem.get` without `fresh` answer from the provider cache at once. `PrDetail` / `WorkItemDetail` carry `fetched_at` (new, `serde(default)`). A copy older than `PR_DETAIL_FRESH` (60 s) or `WORK_ITEM_DETAIL_FRESH` (2 min) makes the engine refresh it in the background (`Internal::CacheServed`, `Engine::revalidate`), at most once per entity per window even when the host fails, and never two at once. While it runs, `Event::Activity` shows "Refreshing 2 PRs from GitHub" (key `refresh:<provider>`). The fresh copy lands as a board change, so the detail pane re-reads it; the pane no longer forces a fresh fetch on every open, and shows "Fetched 3 min ago". Tests: `a_stale_cached_detail_answers_at_once_then_refreshes_once`, `a_cached_detail_inside_its_window_costs_no_call`, `details_go_stale_after_their_window`.
- **Clone pool (2026-12-17):** `repos[].pool` lists existing clones of a repo, such as `C:\Dev\cc-workspaces\1` to `9`. When set, it wins over `isolation` for my own rows. `GitWorkspaces::ensure` gives a row the clone it holds, else the first free one with no uncommitted changes (a dirty one is skipped and logged). It fetches, then checks out the row's branch: the local branch if there is one, else origin's, else a new one off the default branch. Which row holds which clone is saved in `<data>/pool.json`, so it survives a restart. `remove` never deletes a pool clone: it switches it back to the default branch when clean, else leaves it, and frees it. A row closed by hand frees its clone at the next pass (`Workspaces::pool` drops rows that are not open). Untrusted rows (reviews, PRs by others) never take a pool clone; they get the normal isolated folder with safe git. Scheduling: the engine fills `SchedInput::pool_free` (free clones per repo) and `pool_held` (rows holding one, plus untrusted rows) before each pass; a task whose row needs a new clone waits while its repo has none free, and a row in flight counts as holding one. Tests: `pool_rows_take_free_clean_clones_and_keep_them_across_a_restart`, `a_full_clone_pool_keeps_new_rows_waiting`. Left: a clone whose row closes is sometimes freed before `remove` runs, so it stays on the row's branch; a free clone that is dirty still counts as free for the scheduler, so the launch fails with "no free clone" instead of waiting.
- **My reviews on others' PRs (2026-12-17):** `MyApprovalReset` makes one `ReReview` task ("Review again") on the PR's row, assigned to me, Blocked as `HumanReview`, with a `HumanReviewReady` notification "Your approval was reset". With no row yet, it opens a PR review row the way `ReviewRequested` does. `MyApproved` closes it as done; the PR merging or closing supersedes it. `MyReviewComment` that wants a change makes an `AwaitAuthor` task ("Waiting on author"), which `rules::is_available` never offers to an agent. `MyCommentAnswered` turns it into `CheckReply` (`rules::check_reply_for`, same id): a Reviewer agent on the row, read-only because the row is untrusted, checks the reply and change and calls `task.block`; the verdict is saved as a "Reply verdict" artifact and the task is assigned to me to verify (`block_on_question` treats it like a triage, never auto-answered in YOLO). `MyCommentResolved` closes the thread's task while nobody works on it. Test: `my_reset_approval_and_my_comments_on_someone_elses_pr_become_tasks`. Left: an agent that calls `task.complete` on a `CheckReply` closes it instead of handing it to me; a CheckReply on a PR review row still waits for its hold to be released.
- **Merge queue (2026-12-18):** on a branch with a GitHub merge queue, `pr.merge` joins the queue (`enqueuePullRequest`, pinned to the approved head) instead of merging, and `act` returns `ActOutcome::Queued`. The engine then sends no `PrMerged`: the Merge task moves to In progress and the PR chip reads "In merge queue" (`RemoteState::Queued`). The poll's `PrMerged` closes it as usual. `MergeQueueLeft` (in the queue, then out of it unmerged) blocks the Merge task on me again with a note, and sends a "Left the merge queue" notification. Test: `a_queued_merge_waits_in_the_queue_comes_back_if_dropped_and_closes_on_merge`.
- **General agents replace the roster (2026-12-18):** `agents.roster`, `RosterEntry` and `count` are gone. `state::roster` makes Agent 1 to N (`agent-1`, ...), all `AgentRole::Dynamic` with `ModelPolicy::Dynamic`, from `orchestrator.max_parallel_agents` (capped at `MAX_AGENTS`, 10), plus me. The model comes from `agents.models` per task kind, or the built-in table. An old `roster:` in a config file is reported as an unknown key. Test: `the_agent_count_sets_how_many_general_agents_run_rows_at_once`.
- **Start part way (2026-12-18):** `row.create` takes `start` (`StartAt`): `"auto"` (the default) or `{"step": "<task kind>"}`. A step closes every pipeline step before it as Done, by pabrica. Auto reads the row's PR through `auto_start`: an open draft starts at Review, an open ready PR at Human review; no PR, or a merged or closed one, runs the whole pipeline. If the PR's state is not cached yet, the row is held (`auto_start_pending`) until `on_pr_detail` brings it, then gets back the hold it asked for. Tests: `auto_start_reads_where_the_pr_is`, `a_row_can_start_part_way_by_hand_or_from_its_draft_pr`.
- **An agent per clone (2026-12-18):** replaces the clone pool's scheduling above. Every repo with a `pool` gets one agent per clone, alongside the general Agent 1 to N: `state::clone_agents` names each after its repo and folder, the repo id's first word plus the first letter of each later word, so `cc-workspaces` clone `3` is `ccw-3`. `State::agent_clones` maps each to its clone. The engine fills `SchedInput::pools` (`PoolSlots`: free clones, and the clone each row holds) before each pass. A row of a pooled repo runs only on clone agents: the one whose clone it holds, else one whose clone is free and not taken this pass or by a busy agent. General agents take only rows of repos with no pool. `Workspaces::ensure` gets the agent's clone and takes that one (`pooled(.., want)`). `max_parallel_agents` still caps how many run at once. Tests: `each_clone_has_its_own_agent_and_a_row_stays_on_its_clone`, `each_pool_clone_gets_an_agent_named_after_its_repo_and_folder`.
- **Reviews in the pool (2026-12-18):** untrusted rows (PR reviews, PRs by others) now take a pool clone too, with hooks and filters off (`git_env`). A review detaches the clone at the PR head and writes the review files, which ignore themselves, so the clone stays clean; freeing it goes back to the default branch. Test: `pool_rows_take_free_clean_clones_and_keep_them_across_a_restart`.
- **Half-made clones (2026-12-18):** an `isolation: clone` folder is cloned with `core.longpaths=true`, because workspace paths are deep and Windows stops a checkout at 260 characters. A failed setup deletes the folder, so the next try starts clean instead of reusing it through `path.exists()`.
- **Clone agent names (2026-12-18):** a repo's `agent_prefix` names its clone agents `<prefix>-<clone folder>` (e.g. `ccws-3`); unset, the prefix is a short form of the repo id. Set in Settings under the repo.
- **Dirty clones:** a pool clone found with uncommitted changes leaves the free list for two minutes, then is checked again. A launch that fails with "no free clone" (`state::NO_FREE_CLONE`) puts the task back in the queue instead of blocking it, so another clone's agent takes it.
- **Clones in use outside pabrica (2026-12-21):** a pool clone where one of my own programs works (Claude Code, node, docker, an editor: any process whose working folder is inside it and that pabrica did not start) is neither free nor taken, and the clone set-up prompt never runs in it. `outside::clones_in_use` reads the running programs with `sysinfo` at most every 15 s; an idle shell (pwsh, cmd, bash: a herdr pane kept open in every clone) does not count. The skip is logged with the program, such as `in use outside pabrica by node.exe (pid 8460)`. Test: `a_program_of_mine_in_a_clone_marks_it_but_pabricas_own_do_not`; checked on this PC, where it found ccws-1 and ccws-2.
- **@claude answers under my account:** a comment of mine carrying the robot marker ("🤖 … Claude") is Claude Code's answer: it answers the mention before it and never counts as a new mention. A mention whose answer arrives in the same poll is closed at once; a later answer turns it Answered for me to read.
- **Evidence task (2026-12-20):** `TaskKind::Evidence` captures evidence for a change: screenshots before and after, request and response logs, CLI output. It is a Tester task (`Skill::Test`, phase Test) that changes no files. It is **not** in the built-in pipelines, so nothing changes for existing setups: add it in Settings → Pipeline, for example after Develop (so Raise draft PR puts it in the PR body) or after Validate, before Human review. The agent saves files in `<data_dir>/evidence/<row id>/` (`State::evidence_root`, set by the engine) and reports each piece as an `evidence` artifact (`ArtifactKind::Evidence`) with a caption and the file `path`. `State::evidence_md` turns them into an `## Evidence` section that `pr_body` adds to a draft PR. Test: `an_evidence_step_saves_into_its_rows_folder_and_fills_the_pr_evidence_section`.
- **Verify matrix task (2026-12-20):** `TaskKind::VerifyMatrix` checks a change on every test environment × screen size in `verification.environments` (name, product version, `cloud` or `onprem`, address, optional `username` and `notes`, and `viewports`; none listed checks Phone 390×844, Laptop 1366×768 and 4K 3840×2160). It is a Tester task (`Skill::Test`, phase Test), **not** in the built-in pipelines: add it in Settings → Pipeline. `State::task_prompt` adds `pabrica_agents::with_verify_matrix`: one checklist line per cell with its screenshot path under `<data_dir>/evidence/<row id>/verify/` (`State::verify_dir`). The agent reports one `verdict` artifact per cell (`ArtifactKind::Verdict`) with a ```json block `{environment, viewport, verdict: pass|fail|blocked, note}` and `path` set to the screenshot. `VerifyMatrix::from_artifacts` (core) builds the table, the latest report per cell winning; the task and row detail show it coloured, and `State::verify_md` adds it to a draft PR as `## Verification`. With no environments the task blocks before launch with "No test environments are set up. Add them in Settings → Verification, then reply here to run the check." (`verify::NO_ENVIRONMENTS`); a reply requeues it. Passwords never sit in YAML: the keystore entry `verify:<name>` reaches only a Verify matrix session, as `PABRICA_VERIFY_SECRET_<NAME>` (`verify::verify_secret_env`), and the prompt names the variable for an environment with a `username`. Tests in `verify.rs` (orchestrator, agents, core) and `verification.rs` (config).
- **Unassigning a stranded task requeues it (2026-12-22):** `task.assign` with no agent on an In progress task that has no live session moves it back to Waiting (`TransitionCause::Requeue`), so the scheduler can pick it up. Before, a task dragged onto In progress and then handed to "let the orchestrator pick" sat In progress with nobody on it. Test: `unassigning_an_in_progress_task_with_no_session_requeues_it`.
