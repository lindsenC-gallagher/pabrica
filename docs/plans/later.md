# Later

Ideas and leftovers we agreed to park. Newest first.

- **PagerDuty alerts (2026-12-20).** Show PagerDuty incidents in pabrica. Each new alert can start automated actions and an agent investigation (logs, recent deploys, likely cause) that reports back on the row.

- **Verification on Justin's test environment (2026-12-20).** A verification step that runs a change against Justin's test environment: several Command Centre versions, cloud and on-prem, and different devices and screen sizes.

- **Smoother, slower column animation (2026-12-20).** When a task moves between columns, slow the slide down and ease it, so you can see where the card went.

- **Rearrange pinned pages in the sidebar (2026-12-19).** Drag pinned entries up and down in the sidebar itself to reorder them, without going to Settings. The new order saves to config.

- **Filter the board by row kind (2026-12-19).** Show it as a submenu under Board in the sidebar nav: All, Features, Bugs, PR reviews, Work items, Personal, Prompts (one entry per row kind). Picking one shows the board with only that kind; All shows everything. It combines with the text filter and the other board filters such as "Assigned to me".

- **Column totals leave out the hidden graveyard (2026-12-19).** In a column heading like "Work 0/21" or "Closed 0/44", the second number counts graveyard rows even while "Show graveyard" is off. Count only what the board can show: leave graveyard rows out of the total while it is hidden.

- **Humanizer pass over the UI text (2026-12-19).** Run the `humanizer` skill over every string a user sees: labels, setting descriptions, placeholders, empty states, toasts, notifications, errors, tooltips, the help in `Command::METHODS` and `docs/api.md`. Plain, short, no AI-sounding filler. Keep meaning and key terms; update tests that match on the old text.

- **Architecture, security and tester review (2026-12-19).** Run three separate review agents over the whole app: architecture (crate boundaries, engine vs UI split, protocol and store design), security (the API pipe, tokens and the keystore, web view, agent permissions, untrusted repo content, the planned extension endpoint) and a tester (find bugs by using the app through `pabrica api` and screenshots, never synthetic input). Triage what they find, fix the real issues in small commits with tests, and park the rest here.

- **gh-plus features built into pabrica, no extension (2026-12-19).** Replaces the plan in `gh-plus-in-pabrica.md`, which kept the Edge extension and had pabrica serve its bridge API on 127.0.0.1:47821. New direction: pabrica does not talk to the extension or the bridge at all. Rebuild each gh-plus feature natively (the feature table in that plan is the checklist: Ask Claude on a PR or work item with draft-and-post replies, approve cards, robot task list, inbox colours and re-review, `@claude` on TFS items, checks on my TFS items, summary pages), mostly in the PR and work item detail views and the web view. Still never edit `C:\Dev\gh-plus`. Rust only.
  - **Then a pabrica extension (2026-12-19).** A new browser extension of pabrica's own (not gh-plus, not a fork of it) that gives github.com and TFS pages the same buttons and panels gh-plus does, but sends every request to pabrica's engine, which does the work with the native features above. The extension stays a thin front end, so pabrica is the one source of truth. Needs: a local, authenticated endpoint a browser can reach (the API pipe is not), and a decision on where the extension code lives.

- **Action log: page-level keys (2026-12-20).** The action log is built (`actions.list`, `actions.export`; see `docs/api.md`). Still not logged: keys a page handles itself (`board::…`, `todo::…`, such as moving the cursor or folding a section) unless they send an engine command. Covering them needs a hook in each page view, or one in GPUI's action dispatch if it offers a global observer.

- **Settings controls for the web view keys (2026-12-20).** The vim-style keys are built, and the web view toolbar turns them on or off per site. Turning single keys off (`ui.web_keys.off_keys`, `site_off_keys`) is only in the config file and the API so far; give it a Settings section.

- **Built-in code editor (2026-12-18).** Read a PR's source inside pabrica while reviewing. Done: the Files tab tree and highlighting (2026-12-19); TypeScript go to definition, references and hover; editing on trusted rows with Ctrl+S; a small vim mode behind `ui.editor.vim` (2026-12-20). Left: (1) try it against a real `typescript-language-server`, which is not installed on the build PC; (2) the other servers (`csharp-ls`, `clangd`, `yaml-language-server`), each with the same untrusted-row rule; (3) UTF-16 columns for lines with emoji (the kit counts characters); (4) more vim: counts (`5j`), visual mode, `cw`/`ciw`, `/` search, `.` repeat; (5) a Settings switch for `ui.editor.vim`; (6) asking before the row detail closes with unsaved edits (today they are kept as a draft, E6). Reuse checked (E1-E4 in DECISIONS): gpui-component's LSP hooks are used; Zed's crates and `modalkit` do not fit.
