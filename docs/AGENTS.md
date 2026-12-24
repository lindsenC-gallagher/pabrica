# Rules for agents building pabrica

Read this before you change anything. It applies to every stream in `docs/PLAN.md`.

## Before you start

1. Read `docs/PLAN.md`, your spec in `docs/specs/`, and `docs/DECISIONS.md`.
2. Read the public API of `pabrica-core` (`crates/pabrica-core/src/`). That is the shared contract.
3. Check library docs before using a library. Use the context7 MCP tools if you have them, else `cargo info <crate>` and the source under `~/.cargo/registry/src/`. GPUI is pinned at `=0.3.0` with `gpui-component =1.1.0`: read their source, not your memory.

## Ownership

- **Edit only the files your stream owns** (stream table in `docs/PLAN.md`). Other agents work in the same folder at the same time.
- **Only S0 edits** `pabrica-core`, any `Cargo.toml`, any `lib.rs` and `src/main.rs`. If you need a dependency, a core type or wiring, put the exact change in your hand-back. Do not make it yourself.
- **Specs:** update only the Status section of your own spec: what is done, what is left.
- **Never touch** `docs/LOG.md`, `docs/PLAN.md`, `docs/DECISIONS.md`. The coordinator owns them. Put new decisions in your hand-back.
- **No git worktrees.** Stay on `main`.

## Build and test

- Toolchain is Rust 1.100.1 (`rust-toolchain.toml`). gpui does not build on older Rust.
- Build and test your own crate: `cargo test -p <crate>` and `cargo clippy -p <crate> --all-targets`. A full-workspace build may fail because of another stream's half-done work. That is not your problem unless it is in a crate you depend on.
- Cargo may print "Blocking waiting for file lock". That is another agent building. Wait.
- **Low on disk space** (under about 40 GB free on C:)? Clear the build folder of the agents when no agent builds: `cargo clean --dry-run --target-dir C:/Dev/pabrica/target/agents` shows the size, and the same without `--dry-run` deletes it. The next build there starts from nothing. Never run a plain `cargo clean`: it deletes `target/debug` too, which has the app I am running. `cargo sweep` is installed, but 0.8.0 finds nothing with Cargo 1.100, which stores its files in another layout. Try it again after an update.
- **Agents build with `CARGO_INCREMENTAL=0` in `target/agents`,** so they add no compile cache.
- Zero clippy warnings in code you own. Run `cargo fmt -p <crate>` (or `rustfmt` on your files only).
- Tests use fakes behind traits. No test may hit the network, a real keyring, or a real `claude` process. Gate any such test behind `#[ignore]`.
- **Test keys in both styles.** A test that presses keys runs with the vim keybinds as well as the default ones: `for style in [KeymapStyle::Vim, KeymapStyle::Default]`. I use vim. In text boxes and editors with vim modes, test normal and insert mode. The same goes for checks in a demo.

## Commit and push

1. `git add <only your paths>`. Never `git add -A`.
2. `git commit -m "<stream>: <what>" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"`.
3. `GH_TOKEN=$(gh auth token --user lindsenC-gallagher) git push -q work main`. The token is scoped to that one command. Since U5 the repo of record is `lindsenC-gallagher/pabrica` (remote `work`); `ccldd/pabrica` (remote `origin`) can no longer take pushes, because its token lacks the `workflow` scope. Never run `gh auth switch`. Do not `git pull`: every commit comes from this one folder, and other agents have unstaged edits in it.
   - **Never run `gh auth switch`.** It changes the GitHub account for every session on this PC.
4. If git says `index.lock` exists, another agent is committing. Wait a few seconds and retry. Do not delete the lock.

Commit and push after each working chunk, not only at the end.

## Code style

- Comments: one short line, only for the why. No block comments restating the code.
- No `unwrap()` or `expect()` outside tests unless truly infallible.
- Avoid speculative features. Build what the spec asks.
- **UI: GPUI Kit first.** Use the component of `gpui-component` (list, tree, sidebar, tabs, select, popover, notification and so on) before you draw one yourself. If it does not fit, say why in one line of the spec.
- Errors: `thiserror` in libraries, `anyhow` at the edges.

## Hand-back

Under 300 words:
- **Done:** what works, with the main types and functions.
- **Needs S0:** exact dependency, type or wiring changes, if any.
- **Decisions:** calls you made that could have gone the other way.
- **Left:** what is not done.

## Changes to shared files after S0 (wave 1 onward)

S0 has finished, so these rules replace "only S0 edits" for shared files:

- **Your crate's `Cargo.toml`:** the lead stream of each crate may add dependencies to it. Leads: S1 store, S2 config, S3 integrations, S6 agents, S8 orchestrator, S9 api, S10 ui. Others ask the lead in their hand-back. Put the version straight in the crate's `Cargo.toml`. Leave the root `Cargo.toml` alone.
- **`pabrica-core`:** frozen, except for small **additive** changes you truly need: a new field with `#[serde(default)]`, a new variant, a new helper. Fix every match inside core, keep `cargo test -p pabrica-core --all-features` green, and list the change in your hand-back. Never rename or remove anything.
- **`src/main.rs`:** S8 only.
- **`lib.rs` of your crate:** you may add `mod` lines for new files that you own.

## Never send synthetic input

- **Never use `SendKeys`, `SendInput`, `keybd_event`, AutoHotkey, or any tool that types or clicks into windows.** The user is working on this PC. Keys go to whatever window is in front, not yours. This already typed commands into the user's own window once.
- To drive the app in a test, use gpui test-support, the `pabrica api` socket, or the debug-only `PABRICA_UI_DEMO` startup script. Screenshots with `PrintWindow` are fine: they only read.

## Everything works without a mouse

I must be able to do everything in the app by keyboard. Vim style is the one I use, so it comes first.

- **Every action has a key in both styles.** That covers buttons, tabs, menus, dialogs, pickers, toasts, reordering, resizing and scrolling. If the mouse can do it, a key can too. One exception: a key that works everywhere never allows, approves, posts, merges, closes or deletes. A key opens the item, and the answer has its own key there.
- **One action has one key.** Use the key it already has on other pages. Look in `keymap.rs` and the table below before you pick a new one.
- **Vim keys mean what they mean in vim.** `h j k l`, `g g`, `G`, `/`, `Esc` and `Ctrl+D` never get a different meaning, except where the table below says so and why.
- **The keys always have a place to be.** Something visible has the focus after a page, panel or dialog opens or closes. `Tab` and `Esc` never lead to a dead end.
- **The key can be found.** Show it on the button or in its tooltip, and list it on the key sheet.
- **It is tested.** A new action comes with a test that does it by key alone, in both styles.

## Keys that do the same on every page

These keys do the same on every page, panel and list, in both key styles. `keyboard_tests/shared.rs` presses them on each one. It has the same exceptions as this table, so change both together.

| Key | What it does | Where it does something else, and why |
|---|---|---|
| `/` | Goes to the filter or find box. `Esc` leaves the box. | PRs: the list is a web page, which has its own `/`. REST: the editor has the keys. Timesheet, Sidebar, Detail pane, Key sheet, Unsaved text: no filter. |
| `g g`, `G` | First and last item, or the ends of the text. | Board in the default style: `g` shows the graveyard. Timesheet: a week has a handful of lines. PRs: only while the web page has the keys. |
| `Ctrl+D`, `Ctrl+U` | Half a page down and up. In a list without measured rows, ten items. | Timesheet: a week has a handful of lines. |
| `d`, `u` | The same as `Ctrl+D` and `Ctrl+U`. | Board: `d d` closes a row and `u` updates the branch. Todo: due date and undo. Timesheet: day type and undo my changes. |
| `Ctrl+F`, `Ctrl+B` | A page down and up in text: the Detail pane, Ask Claude, the Key sheet, Unsaved text and a question. | Other pages and lists: Forward and Back in vim style. In the default style `Ctrl+B` collapses the sidebar and `Ctrl+F` does nothing. DevOps: `Ctrl+F` goes to the filter. Logs: find and bookmark. Search, Links: nothing, as a dialog has no Back. |
| `Shift+F10`, `g m` in vim style | The right-click menu of the selected item. | Text, the Sidebar and lists with no such menu: nothing. |
| `]`, `[` | Next and previous tab. | Timesheet: the week after and before. DevOps: its views are on `Ctrl+PageDown` and `Ctrl+PageUp`. Todo, History, Settings, Sidebar, Ask Claude, Key sheet, Search, Links, REST list, Unsaved text: no tabs. |

- **A web page** (a web tab or PRs) takes `d`, `u`, `Ctrl+D`, `Ctrl+U`, `Ctrl+F` and `Ctrl+B` in vim style.
- **A text box, the terminal and a code editor** keep every one of these keys for themselves.
- **A new page** follows this table. Use `keymap::jump_bindings` and `keymap::half_bindings` for a list, and `reading_cursor::bindings` and `page_bindings` for text.
- **Never give a plain letter an action that approves, posts, closes or deletes** to make a page follow the table.

## What I keep correcting

I have asked for each of these three or more times (retro, 2026-12-23). Run `/retro` to update the list.

1. **Give every action a key, show it on the button, and check that it works on that page.** I work by keyboard.
2. **When you fix something on one page, check every other page for the same fault.** I should not have to report it page by page.
3. **Look at a screenshot at a small and a normal window size before you call a UI change done.** Broken layouts and cut-off text keep reaching me.
4. **Make room to type and read.** A box grows for long text, and a form gets a dialog.
5. **Check the current state on GitHub or TFS before you create a task or show a status.** Rows wait for things that are already answered, approved or ready.
6. **Give a new side panel everything the others have:** pin, resize, close, full screen and keys.
7. **When I say "later" or "todo", write it in `docs/plans/later.md` and go on with the current work.** Start it only if I told you to work through `later.md`.
8. **Say what is running, what is done and what is left, with a time, before I ask.**
9. **Look for a maintained library before you write it yourself.** Official ones first.
10. **When a task has a skill, run the skill.** Don't copy its text into a prompt.
11. **Work on one or two features at a time, with few agents and background tasks.** Finish and check those before you start the next. My PC and my attention are shared by all of them.
