# pabrica plan

pabrica is a Rust + GPUI desktop app. It shows your work as a kanban board, runs Claude Code agents against it, and watches GitHub, Azure DevOps (ADO) and GitLab for things that need doing. This plan covers the architecture, the board model, the build order and how to split the work between agents. Feature detail is in `docs/specs/`. Interpretation calls are in `docs/DECISIONS.md`.

## Architecture

One executable. The GUI process hosts an **engine** on a tokio runtime. The UI and the control API both talk to the engine with the same `Command` enum, so anything you can click, a Claude session can script.

```mermaid
flowchart TB
  cli["pabrica api (CLI client)"] -- "JSON lines over local socket" --> api
  subgraph gui["pabrica GUI process"]
    subgraph uit["GPUI main thread"]
      ui["pabrica-ui"]
    end
    subgraph eng["Engine (tokio, background threads)"]
      api["pabrica-api server"]
      orch["pabrica-orchestrator (Engine loop + scheduler)"]
      store["pabrica-store (SQLite + FTS5 + HTTP cache)"]
      integ["pabrica-integrations (GitHub, ADO, GitLab)"]
      agents["pabrica-agents (Claude driver + PTY)"]
      config["pabrica-config (YAML, themes, keyring)"]
    end
    ui -- "Command (flume)" --> orch
    orch -- "Event (flume)" --> ui
    api -- "Command" --> orch
    orch --> store
    orch --> integ
    orch --> agents
    orch --> config
    integ --> store
  end
  core["pabrica-core: types, rules, protocol, EngineHandle"]
  ui -.-> core
  api -.-> core
  orch -.-> core
```

| Crate | Depends on | Holds |
|---|---|---|
| `pabrica-core` | serde, flume, uuid, time | Domain types, pure rules, `Command`/`Reply`/`Event`, `EngineHandle`, fixtures |
| `pabrica-store` | core | SQLite, migrations, FTS5, HTTP cache |
| `pabrica-config` | core | YAML config, theme files, keyring |
| `pabrica-integrations` | core, store | Providers that turn remote state into `IntegrationEvent`s |
| `pabrica-agents` | core | Claude session driver, context and model policy, PTY |
| `pabrica-orchestrator` | all of the above | Engine loop, scheduler, workspaces, event-to-task wiring |
| `pabrica-api` | core | Socket server and CLI client |
| `pabrica-ui` | core, config, logs, http, timesheet, transfer, voice | Every GPUI view |
| `src/main.rs` | all | clap CLI, starts engine + API + UI |

**The engine/UI contract** is `EngineHandle` in `pabrica-core`:

```rust
impl EngineHandle {
    pub async fn call(&self, cmd: Command) -> Result<Reply, EngineError>;
    pub fn subscribe(&self, topics: Topics) -> flume::Receiver<Event>;
}
```

The UI holds no board state of its own. It reads files, logs and timesheets itself, through the crates in its row above. It sends a `Command`, gets a `Reply`, and refetches the snapshot it shows when an `Event::Changed` names something on screen. Because the handle lives in core, the UI and API streams build against a `FakeEngine` and the engine tests run headless.

## Data model summary

Full types are in `specs/data-model.md`.

- **Row**: one unit of work. Kinds: feature, bug, PR review, ADO work item, personal.
- **Task**: one step inside a row, assigned to one agent. A task is the card on the board.
- **Agent**: a named worker with a role (architect, developer, reviewer, tester, dynamic) and a model policy. You are an agent too, called "me".
- **Session**: one Claude Code session, stored with its session id so it survives a restart.
- **Artifact** and **Decision**: outputs and choices recorded on a row.
- **Todo** and **Reminder**: your personal list, linkable to anything.
- **EntityRef**: a pointer to a row, task, PR, work item, todo or URL. Links, history and search all use it.
- **IntegrationEvent**: a normalized change from GitHub, ADO or GitLab.

Paths: config in `~/.config/pabrica/`, data (database, worktrees, attachments, logs) in `~/.local/share/pabrica/`, both honouring the XDG variables on every OS.

## The board model

The original prompt describes the board three ways. We resolved them into one model.

- **A row is a unit of work with at most one PR.** A big feature is split into several rows that share a parent and can depend on each other.
- **The four columns are task statuses**: Waiting, In progress, Blocked, Closed. Tasks are the cards.
- **The phase list is a stepper on the row header**, not columns: proposed, research, plan, development, review, test, human review, complete. The phase is derived from which pipeline task is open.
- **Blocked means "needs you"** and is red. A task waiting on another task stays in Waiting with a dependency chip.

Each row kind starts with a pipeline of tasks:

| Row kind | Pipeline tasks |
|---|---|
| Feature | research, plan, develop (opens a draft PR), review, test, human review |
| Bug | investigate, fix (opens a draft PR), review, test, human review |
| PR review | summary and code review, in parallel |
| ADO work item | none; you add your own tasks |
| Personal | none; you add your own tasks |

Integration events add **dynamic tasks** while the row is open:

| Event | Task | Assigned to |
|---|---|---|
| New review thread | Address comment | developer |
| CI failed / tests failed | Fix CI / Fix tests | developer / tester |
| Merge conflict or branch behind | Resolve conflict / Update branch | developer |
| @mention of you | Mention | me (Blocked) |
| Approved, green and mergeable | Merge | me (Blocked) + notification |
| Draft to ready | Ready-for-review cleanup | developer |
| Merged | Post-merge cleanup | developer |

Closing the human review task marks the PR ready for review. Only you merge. A PR review row closes itself when its PR merges or closes.

## Orchestrator algorithm

The orchestrator is deterministic code, not an LLM. It re-plans on every event and on a 5 second tick. Full detail is in `specs/orchestrator.md`.

1. **Collect ready tasks**: status Waiting, dependencies closed, row not on hold, not assigned to me.
2. **Sort them**: rows already started first, then row rank (top of the board wins), then repair tasks (conflict, CI) ahead of new phases, then age.
3. **Apply the focus rule**: a task that would start a new row is skipped while `max_active_rows` rows are in flight.
4. **Apply the work-in-progress limit**: never more than `max_parallel_agents` running sessions.
5. **Match an agent**: an idle agent whose role fits the task kind. A dynamic agent fits any kind.
6. **Prepare the workspace**: one git worktree and branch per row. One writing task per row at a time. Read-only tasks can run alongside.
7. **Start or resume a session** with the model the policy picks and a prompt built from the row, its artifacts and the task.
8. **Watch the session**: completion closes the task; a question or permission request moves it to Blocked.

## Milestones

| Milestone | Outcome |
|---|---|
| **M0 Vertical slice** | Workspace compiles on Windows and Linux in CI. Window opens with sidebar and a board drawn from `FakeEngine` fixtures. Every crate and module file exists as a stub. |
| **M1 Foundations** | Core types and rules complete. Store with migrations. Config and keyring. Real engine loop with board CRUD. `pabrica api` works end to end. |
| **M2 Agents** | Claude driver, persisted sessions, scheduler with worktrees, blocked detection, task detail with transcript and terminal. A feature row runs research to human review unattended. |
| **M3 Integrations** | GitHub polling with caching, dynamic tasks, PR detail pane, merge-ready and cleanup tasks. Then ADO work items, then GitLab. |
| **M4 Personal tools** | Todo page with reminders, notifications, history, global search palette. |
| **M5 Finish** | Theme files with hot reload, Ask Claude chat, full settings page, launch at login, keyboard map, `docs/api.md`. |

M1 to M5 overlap. After M0, each stream below runs on its own.

## Parallel work streams

**Rules that keep streams from colliding:**

- **S0 lands first** and creates every crate, every `lib.rs` with its `mod` lines, and an empty stub for every file named below. No other stream edits a `lib.rs`.
- **Only S0 edits `pabrica-core`, root `Cargo.toml`, any crate `Cargo.toml` and `src/main.rs`.** Other streams ask S0 for a type, dependency or wiring change in their handback.
- **Each stream updates only its own spec's Status section.** The coordinator owns `docs/LOG.md`, `PLAN.md` and `DECISIONS.md`.
- **Streams code against `EngineHandle` and traits**, with `FakeEngine` and fake providers in tests.

| Stream | Owns (files) | Spec | Needs first |
|---|---|---|---|
| **S0 Core and scaffold** | `Cargo.toml`, `crates/*/Cargo.toml`, `crates/*/src/lib.rs`, `crates/pabrica-core/**`, `src/main.rs`, `.github/workflows/**` | data-model | nothing |
| **S1 Store** | `crates/pabrica-store/src/**` except `lib.rs` | store-and-search | S0 |
| **S2 Config** | `crates/pabrica-config/src/**` except `lib.rs` | config-and-secrets, theming (file format) | S0 |
| **S3 GitHub** | `pabrica-integrations/src/{provider.rs,http.rs,poller.rs,github/**}` | integrations-github | S0 |
| **S4 ADO** | `pabrica-integrations/src/ado/**` | integrations-ado | S0; `http.rs` from S3 |
| **S5 GitLab** | `pabrica-integrations/src/gitlab/**` | integrations-gitlab | S0; `http.rs` from S3 |
| **S6 Claude driver** | `pabrica-agents/src/{driver.rs,stream.rs,session.rs,context.rs,model.rs,prompt.rs}` | agents-claude | S0 |
| **S7 Terminal** | `pabrica-agents/src/pty.rs`, `pabrica-ui/src/terminal/**` | terminal | S0 |
| **S8 Orchestrator** | `crates/pabrica-orchestrator/src/**` except `lib.rs` | orchestrator, notifications (engine side), history (engine side) | S0; uses S1, S3, S6 through traits |
| **S9 API** | `crates/pabrica-api/src/**` except `lib.rs`, `docs/api.md` | api-cli | S0 |
| **S10 UI shell** | `pabrica-ui/src/{app.rs,shell.rs,sidebar.rs,keymap.rs,theme.rs,palette.rs,toast.rs}` | theming (apply), store-and-search (palette), notifications (UI) | S0 |
| **S11 Board and detail** | `pabrica-ui/src/board/**`, `pabrica-ui/src/detail/**` | board | S0 |
| **S12 Todo and history** | `pabrica-ui/src/todo/**`, `pabrica-ui/src/history.rs`, `pabrica-ui/src/markdown.rs` | todo, history | S0 |
| **S13 Settings and chat** | `pabrica-ui/src/settings/**`, `pabrica-ui/src/chat.rs` | settings, chat | S0 |

S4 and S5 can start against the `Provider` trait as soon as S0 lands; they only need S3's `http.rs` to finish. S8 is the integration point, so it should start early with fakes and swap in real crates as they land.
