# Embedded terminal

## What it does

The task detail pane can show the task's Claude Code session in a real terminal. You take over the session, type to Claude directly, then hand it back to the agent. This removes the trip to a separate terminal window.

## Behaviour the user sees

- **Session tab (default)** shows the transcript of the headless session: assistant text, tool calls, a reply box, and Allow / Deny on permission requests.
- **"Take over in terminal"** opens the Terminal tab. pabrica pauses the headless driver and runs `claude --resume <id>` in a pseudo-terminal (PTY) in the row's workspace.
- **The terminal behaves like a normal one**: colours, cursor, scrollback, resize, copy with `Ctrl+Shift+C`, paste with `Ctrl+Shift+V`. All other keys go to Claude while the terminal has focus. `Ctrl+\` `Ctrl+N` returns focus to the app (Neovim's terminal keys; decision K1). `Ctrl+Shift+Esc` does too where the OS lets it through, which Windows does not.
- **"Hand back"**, or closing the session's own app tab, ends the PTY. Nothing else you do on the board ends it: when you open another card or close the pane, the session goes on in a tab of its own. The session goes back to the orchestrator, which resumes it headless when a slot is free.
- **While you hold a session** its task shows In progress with your avatar next to the agent's, and it counts against the work-in-progress limit.
- **A plain shell** can be opened in the row's workspace from the row detail (`Ctrl+T`), for a quick `git status`. On Windows it is PowerShell 7 (`pwsh.exe` on PATH), else `COMSPEC`; elsewhere `SHELL`.

Only one process drives a session at a time. That is why takeover pauses the headless driver first.

## Key types and interfaces

Engine side, in `pabrica-agents/src/pty.rs`:

```rust
pub struct PtySpec {
    pub program: String,          // "claude" or the user's shell
    pub args: Vec<String>,        // ["--resume", "<id>"]
    pub cwd: PathBuf,
    pub size: PtySize,            // rows, cols
    pub env: Vec<(String, String)>,
}

pub struct PtyHandle {
    pub output: flume::Receiver<Vec<u8>>,
    pub input: flume::Sender<PtyInput>,
}
pub enum PtyInput { Bytes(Vec<u8>), Resize(PtySize), Kill }

pub fn spawn_pty(spec: PtySpec) -> Result<PtyHandle, PtyError>;  // portable-pty
```

Protocol, in `core::protocol`:

```rust
pub enum Command {
    TerminalOpen { target: TerminalTarget, size: PtySize },  // -> Reply::Terminal(TerminalId)
    TerminalInput { id: TerminalId, bytes: Vec<u8> },
    TerminalResize { id: TerminalId, size: PtySize },
    TerminalClose { id: TerminalId },
    // ...
}
pub enum TerminalTarget { Session(SessionId), Shell { row: RowId } }
pub enum Event { TerminalOutput { id: TerminalId, bytes: Vec<u8> }, TerminalExited { id: TerminalId }, /* ... */ }
```

UI side, in `pabrica-ui/src/terminal/`:

```rust
pub struct TerminalView { /* engine, id, screen: grid::Emulator (alacritty_terminal::Term), focus */ }
impl TerminalView {
    pub fn open(engine: EngineHandle, target: TerminalTarget, cx: &mut Context<Self>) -> Self;
}
```

- The view feeds `TerminalOutput` bytes to an `alacritty_terminal::Term` through its `vte::ansi::Processor` (alacritty's own PTY and event loop are not used; the engine owns the PTY) and paints the screen grid in JetBrainsMono Nerd Font Mono (the Nerd Font build, "JetBrainsMono NFM" in Windows Settings, so prompt icons such as Starship's draw) at the UI text size, falling back to the theme's mono font when it is not installed, with the theme's terminal colours. Every terminal gets `TERM=xterm-256color` and `COLORTERM=truecolor`, Windows included: prompts such as Starship print plain text without them.
- Key events are encoded to bytes (including arrows, function keys and bracketed paste) and sent as `TerminalInput`.
- A size change of the pane sends `TerminalResize`.
- Subscribers ask for `Topics::terminal(id)`, so terminal bytes are not sent to anyone else.

## Takeover sequence

1. The UI sends `TerminalOpen { target: Session(id) }`.
2. The engine interrupts the headless driver at the next safe point and waits for it to exit, up to 5 seconds, then stops it.
3. The engine sets the session state to `Interactive` and spawns the PTY.
4. On `TerminalClose` or PTY exit, the session becomes `Idle`. If its task is still open, the scheduler resumes it with "The human took over for a while. Check the current state and continue."

## Acceptance criteria

1. Opening a terminal on a shell target shows a prompt, and typed commands run on Windows and Linux.
2. Colours, cursor movement and a full-screen program (for example `vim` or Claude's own UI) render correctly.
3. Resizing the pane resizes the PTY.
4. Takeover never leaves two processes on one session; a test asserts the driver has exited before the PTY starts.
5. Handing back resumes the headless session with the same Claude session id.
6. Closing the app kills every PTY child process.
7. Scrollback keeps at least 5,000 lines.

## Status

- **Release key that works on Windows (2026-12-21):** `Ctrl+\` `Ctrl+N` gives the keys back. Ctrl+\ then any other key sends the Ctrl+\ late, so a program still gets it. The `?` sheet lists it. Test: `ctrl_backslash_ctrl_n_releases_focus`.

Done (S7):

- **PTY** (`pabrica-agents/src/pty.rs`): `spawn_pty(PtySpec)` on ConPTY and Unix. `PtyHandle` has `output`, `input` (`Bytes`, `Resize`, `Kill`), `exited` (code, sent after the last output) and `pid`. Dropping every `input` sender kills the child. `PtySpec::shell` and `PtySpec::claude_resume` build the two targets. Tested with a real `cmd /c echo` or `sh -c echo`.
- **View** (`pabrica-ui/src/terminal/`): `TerminalView::open(engine, target, cx)` sends `terminal.open`, subscribes to `Topics::terminal(id)` and draws the `alacritty_terminal` screen with gpui: monospace grid, 256 and true colours (and OSC 4/10/11 colour changes), bold, italic, underline, strikethrough, dim, inverse, hidden, wide characters, block cursor (hollow when unfocused). It has 10,000 lines of scrollback (wheel, Shift+PageUp/PageDown); in a full-screen program (alternate screen) the wheel sends arrow keys instead. Mouse selection follows the text while you scroll; copy with Ctrl+Shift+C, paste with Ctrl+Shift+V or Shift+Insert, bracketed when the program asks. Arrow keys follow application-cursor mode. It resizes the PTY to the pane and answers cursor-position and device queries (`Event::PtyWrite`), which ConPTY and PSReadLine need before they print anything. OSC 52 copy goes to the clipboard, and a banner says so for 5 seconds with its length and first words, so a program never swaps the clipboard unseen (security review 2026-12-21; test `a_program_s_clipboard_write_is_named_with_its_start`). A synchronized update (`ESC[?2026h`) is drawn at its end, or after alacritty's timeout if the end never comes. Title and bell are ignored. Keys are caught by a keystroke interceptor, so app shortcuts never steal them. Dropping the view sends `terminal.close`. It emits `TerminalEvent::{Exited, Failed, ReleaseFocus}`.

Left:

- **Engine side (S8):** handle the `terminal.*` commands with `spawn_pty`, pause the headless driver first (acceptance criterion 4), hold output until the view's first `terminal.resize`, and kill every PTY on shutdown.
- **Detail pane:** done. The task Terminal tab hosts the view (`DetailPane::take_over`, `hand_back`). "Take over in terminal" on the Session tab opens it. Exited and Failed show in the pane footer, ReleaseFocus hands focus back. Switching tabs keeps the terminal. "Hand back" drops it, and opening another target moves it to a tab.
- **Not built:** mouse reporting to programs, IME composition, answers to colour queries (OSC 10/11 with `?`), the kitty keyboard protocol, a plain-shell `Ctrl+T` binding (done 2026-12-17: `Ctrl+T` on the board opens a shell in the row's folder, in the task or row Terminal tab). Ctrl+Shift+Esc never reaches the app on Windows, because the OS opens Task Manager.
- **After a crash or reboot (2026-12-22):** a taken-over session stays Interactive with its task In progress, and no headless agent takes it back. "Take over" opens `claude --resume <id>` again in the session's own folder; closing it hands back as usual. Test: `a_task_taken_over_in_the_terminal_opens_there_again_after_a_restart`.
- **`Ctrl+Shift+T` in the terminal (2026-12-23):** the key on Close shell and Hand back goes to pabrica, and the program does not see it. To a program it is the same as `Ctrl+T`. `Ctrl+W` still goes to the program, so `Ctrl+\ Ctrl+N` comes before it to close a tab.
- **Several sessions (2026-12-23):** after a restart the newest taken-over session opens in the detail pane and the others get a tab each (see board.md). `Ctrl+Tab` and `Ctrl+Shift+Tab` in a terminal move between the app's tabs, since a program would only see a plain Tab. A folder that is gone is named, where the terminal used to start in the home folder. Tests: `every_taken_over_session_comes_back_and_starts_when_shown`, `a_missing_folder_is_named_and_nothing_starts`.
- **Who has a session (2026-12-23):**
  - **Quit:** the window tells the engine before it closes any terminal (`EngineHandle::stopping`), so your sessions are still yours at the next start. The window's X goes the same way as Quit.
  - **A tab you show later** starts Claude only if the session is still Interactive and is still its task's current one. Otherwise the tab says why and has a Take over button.
  - **A terminal that does not open** is dropped, so Take over tries again. If its dev container does not start, the session is still with whoever had it. One you had at the last quit has Try again (`Ctrl+Shift+T`) and Hand back (`Ctrl+Shift+H`) in the tab.
  - **Two taken-over sessions of one task:** at start only the task's current one is yours, and the other is handed back. A notification names it and is there until you close it.
  - **Only you end a Claude you have open.** Every end of a session goes through `State::end_session`, which leaves yours as it is. When its task closes without you (your Claude reports done, the PR merges), a notification says so, and the session ends once you hand it back.
  - **The folder is kept while you are in it.** A closed row gives up its folder or clone only after your Claude and your shells there are closed, also one that is still opening. While the folder is being removed, no terminal opens there. How a folder is removed is in `orchestrator.md`.
  - **At start,** the session of a task that is closed is handed back, and a notification names it. An agent's task on a row where you have a session goes back to the queue.
  - **A shell in place of your Claude** (`Ctrl+T` in the same pane) asks first.
  - **No agent starts beside you:** the scheduler skips every row where you have a session or an open Claude (`State::rows_with_my_claude`), whatever the status of the task. In a repo whose rows share one checkout, that goes for every row of the repo. The waiting card says "You have T3" and has Hand back (`Ctrl+Shift+H`). A plain shell does not hold agents back. An answer, a triage, a permission or a retry is refused with "You have this session. Hand it back first.", and your text is still in its box.
  - **A move or a close ends the session.** The window asks first (`Alt+Y`). The engine then closes the terminal, and the tab says what happened. Take over opens the conversation again.
  - **Agents, chats and socket clients** cannot move, close, reassign or complete a task while you have its session. Your own Claude in that terminal can still complete it.
  - **Claude ends by itself:** the session goes back to the agents after 15 seconds, so a Windows sign-out does not hand it over. Closing the terminal hands it back at once.
  - **Leaving the card does not end your Claude.** Its pane, with the terminal and what you typed in it, moves to a tab when another card, a link, the chat, a search or a page takes its place, or when you close it (`Workspace::keep_sessions`). A message says so. A click or `Enter` on the card, a notification and the search all go to that tab, so a session never has two terminals. When `j` and `k` pass over the card, its pane says that the session is in a tab, with Go to its tab (`Ctrl+Shift+T`).
  - **A link in a session tab** opens in the detail pane beside the board, and the session goes on.
  - Tests: `take_over_tests.rs` (engine) and `session_tests.rs` (window).
- **Dev containers (2026-12-18):** for a repo with `devcontainer`, `Ctrl+T` opens `bash` and "Take over" runs `claude --resume` inside the clone's dev container, with `docker exec -it` (`PtySpec::in_container`). The take-over attaches off the engine loop and comes back as `Internal::TakeOverReady`.
- **Wheel to programs that ask for the mouse (2026-12-22):** when the program turns on mouse reporting (`?1000h` and up), the wheel goes to it as mouse reports, SGR when it asked for `?1006h`, instead of arrow keys or pabrica's scrollback. This is for a taken-over Claude session, where the wheel used to send prompt history. `terminal::view::wheel_report`, test `the_wheel_goes_to_a_program_that_asked_for_the_mouse`.
- **A row's Terminal tab (2026-12-23):** the shell fills the tab, as it does on a task. Before, it sat in the scrolling part with almost no height, so the shell ran unseen. `Ctrl+T` with nothing selected says to select a row. For screenshots, a debug build started with `PABRICA_UI_DEMO=shell:<row id>` opens one; the API still cannot. Test: `a_shell_on_a_pr_review_row_fills_the_rows_terminal_tab`.
