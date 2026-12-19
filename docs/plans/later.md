# Later

Ideas and leftovers we agreed to park. Newest first.

- **DevOps page: Kubernetes (2026-12-20).** A new DevOps page that connects to a Kubernetes cluster: list pods with their status, restarts and age, and let you build custom dashboards from them.

- **DevOps page: logs with tracing across CloudWatch (2026-12-20).** On the DevOps page, search logs from several CloudWatch log groups at once and join them into one timeline by trace id, so one request can be followed across services.

- **PagerDuty alerts (2026-12-20).** Show PagerDuty incidents in pabrica. Each new alert can start automated actions and an agent investigation (logs, recent deploys, likely cause) that reports back on the row.

- **Evidence collection task (2026-12-20).** A task kind that captures evidence for a change: screenshots before and after, request and response logs, CLI output. It saves them on the row for the PR's evidence section.

- **Verification on Justin's test environment (2026-12-20).** A verification step that runs a change against Justin's test environment: several Command Centre versions, cloud and on-prem, and different devices and screen sizes.

- **Custom prompts per task (2026-12-20).** Let you edit the prompt for each task kind, for example "use this skill", on top of the built-in prompt.

- **Side panel copies the TFS layout (2026-12-20).** The work item side panel lays out its fields the way TFS does: title, state and assignee up top, then description, acceptance criteria and the details fields.

- **Smoother, slower column animation (2026-12-20).** When a task moves between columns, slow the slide down and ease it, so you can see where the card went.

- **Agents menu stays open while ticking (2026-12-19).** The menu behind the Agents section's settings button ("Agents pick up work on their own", "Summarise PRs you review", "Fix failing CI" and so on) closes after each click. Keep it open so you can tick several items in a row; close it on Esc or a click outside.

- **Collapse sidebar sections (2026-12-19).** Click a sidebar section title (Pinned, Recent, Agents) to collapse or expand it, with a small chevron to show which. A collapsed section shows only its title, and the others take the room. Remember each section's state in config.

- **Pin a link from search (2026-12-19).** After pasting a link in global search, offer "Pin it": adds the link to the sidebar's pinned pages, titled from the page (or the PR or work item), the same as pinning from Settings → Pinned pages.

- **Rearrange pinned pages in the sidebar (2026-12-19).** Drag pinned entries up and down in the sidebar itself to reorder them, without going to Settings. The new order saves to config.

- **Filter the board by row kind (2026-12-19).** Show it as a submenu under Board in the sidebar nav: All, Features, Bugs, PR reviews, Work items, Personal, Prompts (one entry per row kind). Picking one shows the board with only that kind; All shows everything. It combines with the text filter and the other board filters such as "Assigned to me".

- **Column totals leave out the hidden graveyard (2026-12-19).** In a column heading like "Work 0/21" or "Closed 0/44", the second number counts graveyard rows even while "Show graveyard" is off. Count only what the board can show: leave graveyard rows out of the total while it is hidden.

- **Humanizer pass over the UI text (2026-12-19).** Run the `humanizer` skill over every string a user sees: labels, setting descriptions, placeholders, empty states, toasts, notifications, errors, tooltips, the help in `Command::METHODS` and `docs/api.md`. Plain, short, no AI-sounding filler. Keep meaning and key terms; update tests that match on the old text.

- **Multi-line boxes for long settings (2026-12-19).** A setting whose value is expected to be long, such as "Clone set-up prompt" and the other prompts, gets a multi-line text box that grows with its text, not a one-line field that cuts it off. Find every prompt or template setting in `settings/` and switch it over.

- **Architecture, security and tester review (2026-12-19).** Run three separate review agents over the whole app: architecture (crate boundaries, engine vs UI split, protocol and store design), security (the API pipe, tokens and the keystore, web view, agent permissions, untrusted repo content, the planned extension endpoint) and a tester (find bugs by using the app through `pabrica api` and screenshots, never synthetic input). Triage what they find, fix the real issues in small commits with tests, and park the rest here.

- **gh-plus features built into pabrica, no extension (2026-12-19).** Replaces the plan in `gh-plus-in-pabrica.md`, which kept the Edge extension and had pabrica serve its bridge API on 127.0.0.1:47821. New direction: pabrica does not talk to the extension or the bridge at all. Rebuild each gh-plus feature natively (the feature table in that plan is the checklist: Ask Claude on a PR or work item with draft-and-post replies, approve cards, robot task list, inbox colours and re-review, `@claude` on TFS items, checks on my TFS items, summary pages), mostly in the PR and work item detail views and the web view. Still never edit `C:\Dev\gh-plus`. Rust only.
  - **Then a pabrica extension (2026-12-19).** A new browser extension of pabrica's own (not gh-plus, not a fork of it) that gives github.com and TFS pages the same buttons and panels gh-plus does, but sends every request to pabrica's engine, which does the work with the native features above. The extension stays a thin front end, so pabrica is the one source of truth. Needs: a local, authenticated endpoint a browser can reach (the API pipe is not), and a decision on where the extension code lives.

- **Scrollbar with no track (2026-12-19).** Hover scrollbars show a grey track behind the thumb. Show only the thumb: give the track in `hover_scroll.rs` a transparent background (and border), keep its 8 px gutter.

- **Idle agent "zzz" is clipped (2026-12-19).** In the sidebar Agents list, the sleeping "zzz" mark on an idle agent's icon (for example Agent 1) is cut off at the top. Give it room or move it inside the icon's box.

- **Web tab icon (2026-12-19).** A web view tab shows the site's favicon, or a generic globe icon when the site has none, in place of the current board-style icon.

- **Pasted link in search: one choice, no browser (2026-12-19).** Drop "Open in the browser" from the Link group; you open your own browser yourself. A plain link shows just the typed text, a divider, then one row: `Open www.google.com in in-app browser`. Spot links loosely: `google.com`, `www.google.com` and `localhost:3000` count without `https://` (add it when opening). PR and work item links keep their review / new feature / new bug / track rows.

- **Agent loading ring (2026-12-19).** In the sidebar Agents list, make the spinning ring around a working agent thinner, and centre the agent icon inside it.

- **Record every action for analytics (2026-12-19).** Log every action in the app, whoever made it (me, an agent, Ask Claude, an integration), as History does for visits: commands run, navigation, clicks on actions, task moves, agent tool calls, config changes, with who, when, target and outcome. Keep as much as we can for later data analysis. Likely one append-only `actions` table in the store fed from the engine's command path plus UI events; no secrets in payloads.

- **Vimium-style keys in the web view (2026-12-19).** Keyboard browsing inside the in-app web view, like the Vimium extension: `f` shows link hints to click by letter, `j`/`k` scroll, `gg`/`G` top and bottom, `H`/`L` back and forward, `/` find, `yy` copy URL, `x` close tab. Likely an injected script through wry's init script, with Esc and text boxes left alone. First check for an existing script or library to reuse. Let it be turned off per site, and let single keys be turned off (globally or per site) so they do not fight a site's own shortcuts (2026-12-19).

- **Built-in code editor (2026-12-18).** Read a PR's source inside pabrica while reviewing: file tree over the row's clone, syntax highlighting for TS, C#, C++ and YAML (gpui-component's code editor uses tree-sitter), LSP go to definition and find references (`typescript-language-server`, `csharp-ls`, `clangd`, `yaml-language-server`), and vim keys. Feasible but large; vim modal editing is the biggest part. Step 1 is done (2026-12-19): the row Files tab, read-only with a tree and highlighting. Next: LSP for TypeScript only, then editing and vim keys. Before building more, check for an existing library to reuse instead of writing it ourselves: Zed's editor crates (also GPUI), gpui-component's own LSP hooks in `EditorState::lsp`, and an existing vim-mode crate (2026-12-19, your note).
