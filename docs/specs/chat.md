# Ask Claude chat

## What it does

A global "Ask Claude" button opens a chat with Claude that already knows what is on your screen. You can ask about the whole board ("what is blocked on me?") or about the thing in front of you ("why is this check failing?"). Claude answers by calling the pabrica API, and it can make changes when you ask.

## Behaviour the user sees

- **Open it** with the sidebar button or `Ctrl+J`, from any page. It slides in as a panel on the right and does not replace the page.
- **A context chip** above the input shows what Claude will see: "Board, 3 filters", "PR #482 fix-login", "Todo: Send KPIs". Click the `x` on the chip to ask without context.
- **Context follows you.** Each message you send carries the screen as it is at that moment, so you can move to another PR and ask a follow-up about it.
- **Answers stream in** as markdown. Rows, tasks, PRs and todos that Claude mentions are links that open in pabrica.
- **Tool use is visible.** A collapsed line shows each API call Claude made, such as `board.get {"filter":{"blocked":true}}`.
- **Read actions run freely.** Changes (create, update, close, config and theme changes) show a confirm card with the exact call in full (a shell call's whole command, anything else as pretty JSON; other tool lines stay cut to 80 characters), unless you turn on "Allow changes without asking" for the chat.
- **Chats are kept.** A list at the top of the panel shows past chats. `Ctrl+Shift+J` starts a new one. A chat resumes after an app restart.
- **A chat does not use an agent slot**, so it works while every agent is busy.
- **"Turn into row"** on any answer creates a row or a task from it.

**Examples**

| You are looking at | You ask | Claude does |
|---|---|---|
| Board | "What is blocking on me?" | Calls `board.get` with the blocked and assigned-to-me filters and lists the tasks with links |
| A PR pane | "Summarise the open review threads" | Reads the PR detail from context, calls `pr.get` for the rest |
| A feature row | "Split this into backend and frontend rows" | Proposes two `row.create` calls for you to confirm |
| Todo page | "Remind me to follow up with Sam on Friday" | Calls `todo.create` and `reminder.set` |
| Settings | "Make me a theme like Solarized" | Calls `theme.save` then `theme.set` |

**The panel (this round)**

- Your messages sit in a soft bubble on the right. Claude's answers have no bubble and use small text.
- The input sits in a rounded box. Under it, on the right: **Stop** (`Ctrl+.`, since Esc belongs to the input) while a turn runs, the **model** menu (fable, opus, sonnet, haiku), the **effort** menu (default, low to max) and a round send button. Picks save to `agents.chat_model` and `agents.chat_effort`.
- You can send while Claude is answering. The engine queues the message and runs it next.
- The top bar's Ask Claude button spins while a turn runs. A turn that ends while the panel is closed shows a notification.
- The Inbox menu refetches the chat list after each turn and on a new chat, so past chats are always there.

## How it works

A chat is a Claude Code session run by the same driver as agent sessions (`agents-claude.md`), with `task_id: None`.

1. The UI builds a `ScreenContext` from the current page.
2. It sends `ChatSend { chat, text, context }`.
3. The engine starts or resumes the chat's session in a scratch folder. For a row with a repo, the working folder is that row's workspace, read-only by instruction.
4. The system prompt tells Claude it is the pabrica assistant, that `pabrica api docs` explains the API, and that changes need the human's confirmation unless allowed.
5. The context goes in as a fenced JSON block at the top of the user message.
6. Assistant text and tool calls stream back as `Event::ChatDelta`.

The model for chat is `agents.chat_model` in config, default `opus`.

## Key types

```rust
// core
pub struct ScreenContext {
    pub page: Page,                       // Board | Todo | History | Settings
    pub focus: Option<EntityRef>,         // the open detail pane, if any
    pub selection: Vec<EntityRef>,
    pub board_filter: Option<BoardFilter>,
    pub summary: String,                  // short text of what is visible, capped at 4,000 characters
    pub detail: Option<serde_json::Value>,// the focused item's snapshot: row + tasks, PR detail, todo...
}

pub struct Chat { pub id: ChatId, pub title: String, pub session: SessionId,
    pub allow_writes: bool, pub updated_at: Timestamp }

pub struct ChatMessage { pub id: MessageId, pub chat: ChatId, pub role: ChatRole,
    pub text_md: String, pub tool_calls: Vec<ToolCallView>, pub context_label: Option<String>,
    pub at: Timestamp }

// protocol
pub enum Command {
    ChatList, ChatCreate, ChatGet { id: ChatId },
    ChatSend { chat: ChatId, text: String, context: Option<ScreenContext> },
    ChatConfirm { chat: ChatId, call_id: String, allow: bool },
    ChatStop { chat: ChatId }, ChatDelete { id: ChatId },
    ChatSetAllowWrites { chat: ChatId, allow: bool },
    AppScreen,                            // -> ScreenContext, also exposed as `app.screen`
    // ...
}
pub enum Event { ChatDelta { chat: ChatId, delta: ChatDeltaKind }, /* ... */ }
```

```rust
// pabrica-ui: every page says what it shows
pub trait ProvidesContext {
    fn screen_context(&self, cx: &App) -> ScreenContext;
}
```

## Rules

- **Confirmation uses the permission flow.** A write call from a chat session arrives as a permission request. The engine auto-allows a read only when the whole command is a plain `pabrica api <read method> ['<json>']`. It never parses shell to decide.
- **Merging always asks**, even with "Allow changes without asking" on (decision D11).
- **Context size**: the context policy from `agents-claude.md` applies. Only the newest `ScreenContext` is sent in full; older ones are dropped from the prompt.
- **Privacy**: tokens and secret values are never part of a `ScreenContext`.
- **Every page implements `ProvidesContext`.** A page that forgets falls back to its name only.

## Acceptance criteria

1. With the fake driver, sending a message produces a streamed answer in the panel.
2. The `ScreenContext` for each page is tested: board with filters, row detail, PR pane, todo editor, settings.
3. Asking "what is blocked on me" with the real CLI leads to a `board.get` call (opt-in test).
4. A write call shows a confirm card, and Deny stops it.
5. A chat resumes with its history after an app restart.
6. A running chat does not reduce the number of agents the orchestrator starts.
7. Links in answers open the right item.
8. No secret value appears in any context payload.

## Status

- **Microphone mode (2026-12-22):** hold Space to ask out loud. Turn it on in Settings → Microphone (`voice.enabled`, off by default). See "Microphone mode" below and `docs/plans/microphone.md`.
- **gh-plus views and the browser extension (2026-12-22):** the PR pane has Summarise, Review, findings with Draft comment, a summary page, changed specs and folded translations. The Inbox page that showed coloured PRs, TFS item checks and robot jobs was removed on 2026-12-22; the engine calls stay for the extension. pabrica's own extension (`extension/`) puts the same buttons on github.com and TFS. See "gh-plus views" below.
- **Esc and typing keys (2026-12-21):** in vim style, Esc in the Ask Claude box leaves the box and keeps the panel open; a second Esc closes it. Default style still closes at once. With the panel focused, Enter (and `i` in vim style) goes back into the box.
**Built (S13):** `ChatPanel::new(engine, window, cx)` in `pabrica-ui/src/chat.rs`. The shell mounts it in the side slot.

- **Context**: `set_context(ScreenContext)`. You can remove the chip with its `x`. Each send scrubs token, secret and password keys from the context and caps the summary.
- **Messages**: `chat.create` runs on the first message, then `chat.send`. `ChatDelta` events stream in through `Conversation::apply`. On Done, the panel refetches `chat.get`.
- **Panel controls**:
  - The last chat loads on open.
  - History menu and New chat.
  - Stop.
  - "Allow changes without asking".
  - Allow/Deny cards for write calls.
  - Starter questions.
- **Links**: `pabrica://row|task|todo/<id>` and GitHub PR links emit `ChatPanelEvent::Open`. Other links open in the browser.
- **Tests**: AC1 against a scripted engine, AC4 (confirm state), AC7 (link parsing), AC8 (scrubbing), and labels.

**Left:**

- AC3 (real CLI) has not been run.
- "Turn into row" for a finished chat answer. (A new prompt can become a row: see below.)
- `Ctrl+Shift+J` (`pabrica::NewChat`) opens the panel on a new chat: done.

**A plan before any write to TFS (2026-12-24).** Everything a chat changes in TFS or Azure DevOps goes through one call, `workitem.change`.

- **The plan:** one question for the whole request. It names each work item with its number and title, each field with its old and new value, and the full text of each comment with the AI footer. The case of a field name does not matter, and one field in two spellings is refused.
- **My yes** runs exactly that plan. The work items are read again first. If a title or a planned field changed, or the call has more in it, pabrica asks again with the new plan. Each write also tells the server which revision it is for, so a change in between makes it fail.
- **The question waits as long as the chat does.** It comes before Claude's command starts, so the time limit of the command cannot end it. It goes away when the chat stops. "Allow changes without asking" does not skip it.
- **A write that fails** stops the rest. Claude is told which work items were changed and which were not tried.
- **Refused in a chat**, with a message that names `workitem.change`: the write tools of an Azure DevOps MCP server, a shell command or a script file that names a TFS host or tool (`_apis/`, `az boards`, `tfs.ps1`, the hosts in `integrations.ado`), `workitem.fix`, a yes on a Fill in TFS draft, terminal input that names TFS, and a `rest.send` that writes to a TFS host.
- **Rules of my own Claude settings:** a chat starts with `ask` rules for the shell tools and the Azure DevOps tools, which Claude Code puts above allow rules, skills and hooks. pabrica then allows plain reads by itself.
- **Not covered:** a script that builds the address of TFS from pieces gets the normal card, which shows the command. So does a browser that is already on a TFS page. New work items and links are not possible from a chat.
- **Cards** (`pabrica-reply`) in a chat about a work item are as before: I see the whole text and press Post.
- Tests: `tests/plan_tests.rs`, `tfs_routes.rs`, `a_chat_reads_from_azure_devops_and_writes_nothing_there`.

**Create + new row (2026-12-17):** a third composer button, `Ctrl+Shift+Enter`, sends the prompt off as a row instead of a chat message.

1. `prompt_row(text, context, repo)` builds a `RowKind::Prompt` row. The title is the first line, cut to 60 characters (`prompt_title`). The body is the whole prompt plus the screen label and summary.
2. The repo is the open row's or task's, else the first repo in config.
3. The panel closes, `row.create` runs, and `ChatPanelEvent::RowCreated` makes the shell show the board and select the row.
4. The row's pipeline is one `Plan` task, "Break down the prompt". Its brief (`prompt_plan_brief`) tells the agent to create the tasks with `task.create` and not to change files.
5. Tasks an agent session creates get `TaskOrigin::Agent` and depend on the agent's own task, so nothing starts until the plan is done.

No chat message is posted: the row is the record. Tests: `a_prompt_row_is_titled_by_its_first_line_and_carries_the_whole_prompt` (UI), `a_prompt_row_plans_its_own_tasks_then_the_agents_run_them` (engine), `a_prompt_row_starts_with_one_planning_task_and_tracks_the_tasks_it_creates` (rules), `a_prompt_rows_plan_creates_the_tasks_instead_of_a_plain_plan` (prompt).

**Engine (S8 follow-up):** `Chats` in `pabrica-orchestrator/src/chat.rs`.

- **Sessions**: one Claude process per chat, through `AgentDriver`, in `<data>/chat`, outside the agent slots. Model is `agents.chat_model` (fable, opus, sonnet or haiku in the picker; opus when blank).
- **Prompt**: the system prompt says what pabrica is, to use `pabrica api ...` from the shell, and to link items as `pabrica://row/<id>`, `pabrica://task/<id>`, `pabrica://todo/<id>`. Each turn starts with the `ScreenContext` as a fenced JSON block, with token, secret and password keys dropped.
- **Streaming**: `ChatDelta` Text, ToolCall (one card per tool use), Error and Done.
- **Permissions**: only a command that is exactly `pabrica api <read method>` with an optional single-quoted JSON argument runs at once. Any shell character (`&`, `|`, `;`, `<`, `>`, backtick, `$`, brackets, newline) or any other program sends it to a card. Writes show a card until `chat.confirm`, unless "allow changes" is on. `pr.*`, `app.confirm`, `chat.*` writes, `secret.*`, `config.patch`, `autostart.set`, `session.permission`, `terminal.*` and `task.close` always ask. Any other tool that asks gets a card.
- **Saved**: chats and the Claude session id persist in kv, so a chat resumes with `--resume` after a restart. **Cut-off answers (2026-12-22):** the answer is saved as it streams, and `StoredChat::answering` names the one being written. At the next start a chat cut off mid-answer keeps its text, its running cards turn Failed (waiting ones Denied), an empty answer is dropped, and a Notice says "pabrica closed while Claude was answering". The next message resumes the same Claude session. Test: `a_chat_cut_off_mid_answer_keeps_its_text_and_resumes_after_a_restart`.
- **Tests**: AC1, AC4, AC5, AC6 and AC8 with fakes.
- **Long chats (2026-12-17):** after a turn that leaves the context at `agents.context.fresh_at` or more, the chat ends its Claude process and drops the session id. The next message starts a fresh session whose first turn opens with a short summary of the chat (newest messages, each cut short, about 4,000 characters at most; `StoredChat::seed`, kept across restarts). Test: `a_chat_near_its_context_limit_starts_fresh_with_a_summary`. The chat also gets a `ChatRole::Notice` message, streamed as `ChatDeltaKind::Notice` and shown as a small muted line in the panel (test: `a_fresh_session_notice_shows_in_the_chat`). Notices are left out of the summary. Left: the summary is built from the messages, not written by Claude.
- **Copy a message (2026-12-22):** right-click a question or an answer for **Copy message**, or click the copy button that shows while the pointer is over it. It copies the message's text as written (markdown for answers). Notices and turns with only tool lines have none. Uses `copy::menu` and `copy::hover_button`. Test: `copy_takes_a_message_text_but_not_notices_or_tool_only_turns`.

## Ask Claude on a PR or work item (2026-12-20)

Each PR and work item has its own chat, kept with the others. Claude drafts what to post; nothing is posted until you click **Post** on its card.

**What you see**

- **Ask Claude** on the PR or work item pane opens that item's chat in the side panel. The history is still there next time.
- **Draft reply** on an open review thread opens the PR's chat and asks Claude to draft a reply to that thread.
- Drafts show as **cards** under the answer: what it is (reply on a thread, new comment, reply and resolve, new PR description), the text in a box you can edit, and **Post** and **Reject**.
- Under the box: the line the post ends with, `*🤖 Generated with Claude Code (<model> <effort>)*`, from the chat's model and effort when Claude drafted it.
- A card shows **Posted**, **Rejected**, or **Not posted** with the reason. A failed card can be posted again.

**How it works**

1. `chat.for { target }` returns the last used chat whose `Chat.subject` is that PR or work item, or makes one titled `PR o/app#7` or `Work item 1234`. With `fresh` it starts another one, unless the last one is still empty.
2. Each turn of a subject chat starts with a line naming the item and the `pr.get`, `pr.diff` or `workitem.get` call that reads it. The system prompt says how to write drafts.
3. Claude writes each draft as a fenced block, opened with four backticks: `pabrica-reply thread=<id>`, `pabrica-comment line=<n> file=<path>`, `pabrica-reply`, `pabrica-resolve thread=<id>` or `pabrica-description`.
4. When the turn ends, `core::take_proposals` takes the blocks out of the answer. Each becomes a `Proposal` on the `ChatMessage`, with the footer (`core::ai_footer`). In a board-wide chat the blocks stay as text.
5. `chat.approve { chat, message, proposal, approve, body }` is app-window only. Reject marks the card. Approve posts through the subject's provider (`chat::post`), with your edited `body` and the footer, then sends `ChatDeltaKind::Proposal` with the new state and refreshes the PR.
6. A card remembers the PR on screen when you asked (`Proposal.about`). When that differs from the chat's own PR, Post is refused, the message names both PRs, and nothing is posted. Test: `a_card_asked_for_on_another_prs_page_is_not_posted`.
7. A card is marked as posting while its call runs, so a second click does not post twice.

| Card | PR | Work item |
|---|---|---|
| `pabrica-reply thread=<id>` | `ProviderAction::Reply` on the thread | refused |
| `pabrica-comment line=<n> file=<path>` | `ProviderAction::Comment`, a review comment on that line. `line=10-12` is a range, no `line` is the whole file | refused |
| `pabrica-reply` | `ProviderAction::Reply`, a PR comment | `update_work_item` with only a comment (HTML) |
| `pabrica-resolve thread=<id>` | `ProviderAction::ResolveThread`; an empty body only resolves | refused |
| `pabrica-description` | `ProviderAction::UpdateDescription`, after a fresh read | refused |

**Rules**

- Only the window posts. Claude has no command that posts: `chat.approve` is in `Command::UI_ONLY`.
- **The thread must be on the PR.** GitHub posts to a review thread by its id alone, and Claude writes that id. So before every reply or resolve, the GitHub provider asks which PR the thread is on. If it is another PR, or GitHub cannot say, nothing is posted and the message says why. This covers cards, **Reply** in the PR pane, `pr.reply` and the replies agents post. GitLab's address names the merge request, and an id that could change that address is refused. Tests: `a_thread_on_another_pr_is_never_answered_or_resolved`, `a_thread_id_cannot_lead_to_another_merge_request`.
- **Opt-out markers.** A description with `<!-- claude:no-update -->`, "do not update", "hands off" and the like (`core::description_opted_out`) is never overwritten. `chat::post` reads the PR fresh before it updates, so a marker added after the draft still counts. The system prompt also tells Claude not to propose one.
- The footer is added once: a body that already says "Generated with Claude Code" is left as is.

**Tests:** `a_pr_has_one_chat_that_drafts_a_reply_i_edit_and_post`, `only_the_window_posts_a_card_and_a_rejected_one_posts_nothing`, `a_protected_description_is_never_overwritten`, `a_board_chat_keeps_its_blocks_as_text` (engine, `chat_tests.rs`), and the `proposal` tests in core.

**Review comments (your decisions of 2026-12-24).**

- **You pick the findings.** Each finding on the PR pane has a tick box. `M X` ticks the one at the cursor. `M C`, or **Draft comments**, asks Claude for the ticked ones only. With none ticked, `M C` shows the list and you pick one. Asked for comments with no finding named, Claude lists them and asks which.
- **Each remark goes on its file and line.** It gets its own `pabrica-comment` card and its own **Post**. Remarks are never put together in one big comment. GitHub takes only lines that the diff shows, and the card says so when it refuses. GitLab cannot do this yet.
- **How comments are written is a setting:** `agents.comments.github` and `agents.comments.tfs`. `/name` is one of your Claude skills, and any other text is the prompt itself. The defaults are `/gh-pr-comment` and `/ado-comment`. pabrica reads the text of the skill into the system prompt (`pabrica_agents::comment_rules`). It does not run the skill, because a skill can switch the model and ask to post. Blank, or a skill that is not there, uses a short built-in text.
- **A long answer is folded.** Over 8 lines, a GitHub comment has a one-line answer and the rest in `<details>`, as gh-plus did. The `gh-pr-comment` skill and the built-in text both say so.

Tests: `m_x_ticks_findings_and_m_c_drafts_a_comment_for_the_ticked_ones_only`, `a_review_comment_goes_on_its_file_and_line`, `a_comment_block_names_its_file_and_line_and_reads_back_the_same`, `comment_rules_come_from_a_skill_a_prompt_or_the_built_in_text`.

**`@claude` on a TFS work item (2026-12-20).** It answers inside your comment, through pabrica:

1. The ADO poller reads an item's comments when its comment count moves. My comments that say `@claude` (person mentions taken out first) give `ClaudeMention`, through the same `diff::claude_events` GitHub uses. A later comment of mine with the 🤖 footer gives `ClaudeAnswered`. On first sight, answered asks are history, and asks over a week old are left.
2. The engine sends my ask into the work item's chat (`Chats::answer_mention`), quoting it with `(comment <id>)`. An ask already in the chat is not sent again, so a restart does not ask twice.
3. Claude answers with one `pabrica-reply` card, which posts itself (your decision of 2026-12-24). The answer is written into your own comment, under "Answer:", as gh-plus did before 2.58.0. No new comment is made (`Provider::answer_in_comment`). A notification says it was answered, or why it was not posted. **Post** on a failed card tries the same comment again.
4. Other people's `@claude` comments are ignored, and the provider refuses to edit a comment that is not yours or has no `@claude`.
5. An ask that comes while the chat is busy waits for its turn. Any other draft in the chat still waits for your **Post**.
6. If Claude asks something first, or writes no answer, a notification says so.

A server older than API 5.1 cannot edit a comment, so the card fails there.

Tests: `my_claude_ask_on_a_work_item_is_answered_inside_my_comment_with_no_click`, `an_ask_that_comes_while_the_chat_is_busy_waits_and_gets_its_own_answer`, `an_ask_with_no_answer_or_one_that_did_not_post_tells_me` (engine), `an_answer_goes_under_my_question_in_my_own_claude_comment_only`, `a_comment_answered_inside_is_not_asked_again_and_answers_no_other`, `my_recent_claude_asks_on_a_work_item_become_events_and_answers_close_them` (ADO).

**Checks on a PR (2026-12-20).** The PR pane has a row of checks under Ask Claude. The Claude ones send a prompt to the PR's chat, so their answer and any card land there.

| Check | Needs Claude | What it does |
|---|---|---|
| **Check description** | yes | Compares the description with `pr.diff`. When it is out of date, proposes a new one as a `pabrica-description` card. Hidden when the description opts out (`<!-- claude:no-update -->`, "do not update", "hands off"); the engine refuses such a post anyway. |
| **Check work item** | yes | Reads the linked work item (the row's, else the first `AB#` in the title, then the branch, then the description) and gives a met, partly, not met or can't tell verdict per acceptance criterion. Shown only when a work item is known and ADO is set up. |
| **Big PR** | no | Warns at over 500 changed lines or 25 files (GitHub gives the size). |
| **Maybe a duplicate** | no | Warns when another open PR on the board has the same head branch, or names the same `AB#` work item. |
| **No team reviewer** | no | Warns when a ready, open GitHub PR has no team asked to review and no approvals yet. |

**Where it posts (2026-12-23).** Every open card says above **Post** where it goes: "Posts to cc-workspaces#490" or "Posts to AB#1234", with the full name in the tooltip. It is the chat's own subject, the one `take_for_posting` uses, even when another PR is on screen. Test: `a_card_names_where_it_posts_not_what_is_on_screen`.

**Plain words.** Every open card has a **Plain words** button. It rejects the card and asks Claude for the draft again, rewritten by the unslop rules gh-plus used, as a new card of the same kind. Its key is `Alt+U`, and Reject is `Alt+R` (2026-12-24).

Tests: `detail::checks` tests (ids, prompts, warnings), `chat::plain_words_tests`.
- **Links by key (2026-12-21):** with the panel (not its box) focused, `g x` lists the transcript's links; `Enter` or a number opens one through the same path a click takes. Test: `g_x_in_the_chat_transcript_lists_its_links`.
- **Model and effort by key (2026-12-21):** with the panel (not its box) focused, `m` picks the next model and `Alt+E` the next effort (`e` until 2026-12-24, now the end of a word in vim style), as the pickers under the box do; their tooltips say so. Test: `m_and_e_pick_the_chat_model_and_effort`.
- **Header tooltips and a named chip (2026-12-22):** the header buttons say what they do on hover: "Your chats", "New chat" with its shortcut, Big view with its shortcut, and "Close  Esc". The context chip names a row, task or todo by short ref and title ("Row R28 · Fix login", cut to fit) instead of its raw id: the shell fills the new `ScreenContext::focus_label` from the board or the Todo page. Test: `context_label` cases in `chat.rs`.
- **`+` is remembered (2026-12-24):** a new chat is the one that opens next time, also after a restart. In a PR's tab the new chat is about that PR, so its cards can still post there. Tests: `a_new_chat_is_not_replaced_by_the_last_one`, `a_new_chat_about_a_pr_is_the_one_that_opens_next_time`.
- **Scrolls at once (2026-12-24):** when the keys move from the box to the panel, the cursor is on the last line of the chat, so `j` and `k` scroll the text. It used to start on the header's buttons. Test: `ask_claude_scrolls_from_its_last_line_as_soon_as_i_leave_the_box`.
- **Keyboard cursor by element (2026-12-22):** with the panel focused (not its box), `j`/`k` (and `g g`, `G`, `Ctrl+D`/`Ctrl+U`) step through the panel's parts instead of transcript lines. The order is the header buttons, the text box, then each message with its tool lines and links (`chat::stops`). `Enter` acts on the stop: it presses a header button (the chat list opens as a picker), types in the box, or opens the link. `i` in vim style still goes to the box. A tool line's Allow stays a click on purpose. Test: `the_chat_cursor_steps_buttons_box_then_messages_and_enter_types_in_the_box`.

## gh-plus views (2026-12-22)

These are gh-plus's features, rebuilt in pabrica. `docs/plans/gh-plus-in-pabrica.md` has the checklist.

**On the PR pane**

- **Summarise** and **Review** start a `PrSummary` or `CodeReview` task (`pr.skill`). The task goes on the PR's open row, or on a new PR review row.
- **Findings**: a code review ends with a JSON block of findings (`ghplus::FINDINGS_NOTE`). `pr.findings` reads the newest one. Each finding has **Draft comment**, which asks the PR's chat for a comment card.
- **Open summary page** saves the newest summary as HTML in `<data>/pages/<token>.html` (`pr.page`) and opens it.
- **Specs** lists the changed docs, specs, ADRs, OpenAPI and `.feature` files. Click one to see its diff.
- **Translations**: other-language `.po` files and pseudo-locales fold into one line that names their locales.

**The browser extension**

1. `extension.enabled: true` in config starts a listener on `127.0.0.1:<extension.port>` (`pabrica-api/src/http.rs`).
2. Each `POST /api` needs the right `Host`, an `Origin` listed in `extension.origins`, and the secret from `<data>/extension/secret.txt` in `x-pabrica-secret`.
3. CORS names that one origin, never `*`.
4. The caller is a plain socket client with no session (C7), so writes that need OK wait for it in the window.
5. Only the methods in `EXTENSION_METHODS` pass. Window-only, `app.*` and `secret.*` methods never do.
6. A write that names a PR is refused when an open row with that PR is a PR review row or runs on the host as untrusted.
7. `GET /page/<token>` serves a summary page with a CSP that runs no script.
8. Only the installed Edge and Chrome may call. An agent, or a program an agent started, gets 403, also with the right secret (`peer.rs`, 2026-12-23).
   - **How:** the local port of the connection gives the process. Its parents are then walked with the rules in `ancestry.rs`, start times included.
   - **pabrica's own part of the chain does not count.** So a browser that pabrica opened may call, also when pabrica was started by an agent or from a terminal.
   - **A process that cannot be found is refused**, as on the socket without a token.
   - **Not covered:** a browser that an agent started is refused until you close all its windows and open it yourself. A browser passes when the program between it and an agent has ended.
   - **Which browsers:** the full path must be the one Windows has for `msedge.exe` or `chrome.exe` under App Paths, for the PC or for you. Any other program is refused, and the message names it and its path. Test: `a_program_with_a_browsers_name_in_another_folder_is_refused`.
   - **Why browsers only:** Git Bash ends the parent of each program it runs, so nothing leads from an agent's `curl` back to the agent.
   - The check runs on Windows only. On other systems every program with the secret may call.

Tests: `pabrica-api` `http::tests` (Host, Origin, secret, method list, untrusted PR, pages, body cap), `peer::tests` (who is behind a connection), `ghplus_tests` (engine), `ghplus` tests in core, and the PR pane's `file_groups`.

## Microphone mode (2026-12-22)

Hold Space to ask Claude out loud. Each question opens a new Ask Claude chat.

- **Turn it on:** Settings → Microphone → Hold Space to talk (`voice.enabled`). It is off by default.
- **Talk:** hold Space for 300 ms. In vim style, hold it 450 ms, so a leader tap still opens the leader menu. A line at the bottom says "Listening…" with a level meter. The leader menu closes when listening starts.
- **Ask:** let go of Space. The words become the first message of a new chat, and the panel opens with the keys on the panel, so the next hold works at once.
- **Cancel:** Esc while listening, or switch to another window.
- **Not a hold:** Space in a text box or terminal types a space. Another key pressed while Space is down makes it a leader chord, not talking.
- **Answer aloud:** the first sentence of the answer is read with the system voice (`voice.speak_answers`, on). The full answer shows as text. Only spoken questions are read aloud. A new hold stops the voice.
- **Model:** whisper `base.en` by default (`voice.model`: `tiny.en`, `base.en` or `small.en`). It downloads on the first hold, or with Download in Settings, into `<data>/models/`. The download goes through pabrica's own HTTP transport, so `network.proxy` applies. It runs in 8 MB ranges with a progress line, resumes a cut download, and checks the SHA-256 before use.
- **Test:** Settings → Microphone → Test the microphone records 4 seconds and shows the words, without asking Claude.
- **Privacy:** audio stays on this PC. The microphone is open only while Space is held, and never longer than 60 seconds.

### How it works

- `pabrica-voice` holds the parts with no window: `PushToTalk` (hold timing), `Recording` (cpal capture), `for_whisper` (16 kHz mono), `Download` and `fetch_model`, `Transcriber` (whisper-rs), `Speaker` (tts) and `first_sentence`.
- `pabrica-ui/src/voice.rs` holds the `Voice` entity. The shell's key interceptor gives it every key before the leader menu; the window root's key-up listener ends the recording.
- Speech to text needs the `voice` cargo feature. `pwsh scripts/cargo-voice.ps1 build` turns it on when CMake, LLVM and Visual Studio's C++ tools are installed (`docs/plans/microphone.md`, "Built"). Without the feature, the rest works and Settings says what is missing.

## Research in my own clones (2026-12-24)

The user: "when i ask claude and it involves research on repos, prefer using the clone in C:\\Dev. Pull latest main always." Code: `pabrica-orchestrator/src/clones.rs`.

- **What the chat is told:** `clones::brief` lists the folder and main branch of every repo in Settings, Repositories. The chat reads there instead of on GitHub, and gets the latest code first: `git -C <path> fetch origin`, then `git -C <path> pull --ff-only`.
- **Someone works in the clone:** on another branch, or when git refuses the pull, the chat changes nothing there. It reads `origin/<branch>` with `git grep` and `git show`.
- **The main branch** comes from `default_branch`, else from `refs/remotes/origin/HEAD` in the clone, else `main`.
- **No card for these** (`clones::allows`): Read, Grep and Glob inside a listed clone. One `git -C <clone>` command that reads, fetches from `origin`, or runs `pull --ff-only` on the main branch.
- **Still a card:** any other command, two commands in one call, `.env` files, the `.git` folder, a link that points outside the clone, and a clone whose own git settings start a program. The rules on TFS come first.
- **pabrica itself** is never pulled. Agents commit in that folder, so it always has the latest code.
- **Pool clones** are not listed, as each one is the work of some row.

## Improve pabrica from a chat (2026-12-24)

The user: "allow self improvement via ask claude. i tell you bug or feature i want and it can fix it (add a new row called pabrica for it)".

1. You tell Ask Claude about a bug or a wish in pabrica.
2. It asks to create a `pabrica` row with your words, what is on your screen and what it found. This is one card, the same as for any new row.
3. The row has one task, Develop. There is no research, plan, decision, review or human review.
4. The agent builds it in the pabrica folder on the main branch, tests it, commits and pushes, as `docs/AGENTS.md` says (`PABRICA_BRIEF` in `pabrica-agents/src/prompt.rs`).
5. It reports with `task.complete`. The summary is kept as the Summary of the task: what was wrong, what changed, the commits and the tests. A report with an empty summary is refused.
6. The row closes by itself. You get the change with the next build of the app.

- **Needs the repo:** a repo with the id `pabrica` in Settings, Repositories. Without it, the chat is not told about these rows and `row.create` says what is missing.
- **When the agent cannot go on,** such as with a missing login, it blocks its task, and the row waits for you as any other.
- **One at a time:** the repo is `in_place`, so the scheduler runs one of these rows at a time.
- **The card is kept on purpose.** An agent here can push code to the app you run, so text the chat reads in a PR or a file must not be able to start one.
- 2026-12-24: `pabrica api docs` runs without asking, like every other read. It only prints a page.
