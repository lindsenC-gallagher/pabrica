# pabrica

pabrica is a keyboard-first desktop board for your work. Claude Code agents pick up tasks from it, and it watches GitHub, GitLab and Azure DevOps for anything that needs you. It is one Rust executable built on [GPUI](https://gpui.rs).

- **Rows** are units of work: a feature, a bug, a PR to review, an Azure DevOps work item, or a personal item.
- **Tasks** are the cards. Columns are **Waiting**, **In progress** and **Closed**.
- **Red** cards need you. **Green** cards are `@claude` mentions that Claude has answered.
- **Agents** (architect, developer, reviewer, tester, and you) take tasks in priority order. Only you merge.

## Build and run

You need Rust (the version in `rust-toolchain.toml` installs itself) and the [`claude` CLI](https://code.claude.com) on your `PATH`.

1. Build: `cargo build --release`
2. Run: `target/release/pabrica`
3. Try it safely first (see below): `target/release/pabrica --demo`

On Linux, install the GPUI and WebKitGTK libraries first:

```sh
sudo apt install build-essential pkg-config libfontconfig-dev libwayland-dev \
  libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev libvulkan1 libdbus-1-dev \
  libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev \
  libasound2-dev libspeechd-dev libclang-dev
```

On Windows the in-app web view uses the WebView2 runtime, which Windows 11 already has.

**Watch mode (Windows, for working on pabrica):** `pwsh scripts/watch.ps1` rebuilds the debug app after you save a file under `crates/` or `src/` and starts it again. It checks the build first, so a broken build leaves the running app alone. A burst of saves is one rebuild. Ctrl+C stops it.

**Build features:** both are on by default.

- **`demo`:** the sample board for `--demo` and `--fake`, and the debug build's `PABRICA_UI_DEMO` steps. Off: `--fake` refuses to start and a new demo profile starts empty.
- **`devops`:** the Kubernetes and AWS clients behind the DevOps page. Off: every DevOps read says the build has no DevOps support.

`cargo build --release --no-default-features` builds without either.

**Speech to text for microphone mode (`voice`)** is off by default, because it needs CMake, LLVM and a C++ compiler. On Windows, `pwsh scripts/cargo-voice.ps1 build --release` turns it on when those are installed.

## Try it safely

Two modes leave your real board, config and tokens alone:

| Mode | What runs | What it keeps |
|---|---|---|
| `pabrica --fake` | An in-memory engine with sample data. No agents, no integrations. | Nothing. Every start is the same sample board. |
| `pabrica --demo` | The real engine on a separate **demo profile**. | Its own config, database, socket and keystore entries, between runs. |

The demo profile lives next to your real one:

| What | Where |
|---|---|
| **Config** | `~/.config/pabrica-demo/config.yaml` |
| **Data** | `~/.local/share/pabrica-demo` |
| **Socket** | pipe `pabrica-demo-<user>` on Windows, `pabrica-demo.sock` elsewhere |
| **Tokens** | keystore service `pabrica-demo` |

On its first start the demo profile gets a sample board and a config with the **queue paused**, every agent on **opus**, and no accounts. Agents only run when you un-pause. The window title says **pabrica (demo)** and the sidebar shows a **Demo** badge. It runs alongside the normal app.

- **Drive it from a shell:** `pabrica api --demo board.get`. Agents the demo app starts reach the demo app on their own.
- **Start over:** `pabrica --demo --reset` deletes only the demo folders and demo tokens, then starts fresh. Close the demo app first.
- **Make things happen now:** the demo opens a second window, **Demo controls** (`Ctrl+Shift+F12` brings it back). Closing it leaves the board running; closing the board closes it too. It feeds the demo engine the same events a real poll or agent would:

  | Section | What you can do |
  |---|---|
  | **Integration events** | On a chosen row's PR: your `@claude` mention, Claude's answer, a mention of you, a review comment, review requested, CI or tests failed, CI passed, merge conflict, branch behind, changes requested, approved, merge ready, draft or ready, merged, closed unmerged. |
  | **Agents** | Simulated agents (the default) start at once. Make the one on a task **Complete**, **Block** with a question, ask **Permission**, fill its **Context**, or **Fail**. **Auto-play** completes each one after 1 to 30 seconds, so rows move through their phases on their own. Switch to real agents (opus `claude`) when you want them. |
  | **Orchestrator** | Tick, pause or resume the queue, change max parallel agents, and watch which agent works on which task. |
  | **Time and notifications** | Fire due reminders and snoozes now, and turn do-not-disturb on or off. |
  | **Scenarios** | **@claude round trip**: your mention, then the bot's answer two seconds later. |
- **Overrides:** with `PABRICA_CONFIG_DIR` or `PABRICA_DATA_DIR` set, the demo uses a sibling folder with `-demo` on the name (`...\pabrica` becomes `...\pabrica-demo`), so it never opens your real data. `PABRICA_SOCKET` is still shared: leave it unset to run both at once.

## Set it up

1. Open **Settings** (`Alt+S`).
2. Add your repositories under **Repositories**.
3. Add your accounts under **GitHub**, **GitLab** or **Azure DevOps**. Paste a token and press **Test**.
4. Pick a model for each kind of work under **Models**.
5. Watch what Claude costs under **Usage**.

Settings live in a YAML file you can also edit by hand:

| What | Where |
|---|---|
| **Config** | `$XDG_CONFIG_HOME/pabrica/config.yaml` (default `~/.config/pabrica/config.yaml`, on every OS) |
| **Themes** | `~/.config/pabrica/themes/*.yaml` |
| **Data** | `$XDG_DATA_HOME/pabrica` (default `~/.local/share/pabrica`) |
| **Tokens** | Your OS keystore (Windows Credential Manager, macOS Keychain, Secret Service). Never the YAML file. |

## Keys

| Key | Does |
|---|---|
| `Alt+B`, `Alt+T`, `Alt+H`, `Alt+S` | Board, Todo, History, Settings |
| `Ctrl+K` | Search everything |
| `Ctrl+J` | Ask Claude about what is on screen |
| `?` | Show every shortcut |
| `h j k l` or arrows | Move across the board |
| `Enter` | Open the card |
| `n` / `t` | New row / new task |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+Shift+0` | Bigger, smaller, default text (16 px; also in Settings, Appearance) |

One right-side panel shows at a time: the detail pane, Ask Claude or notifications. Opening one closes the others.

**Vim style.** Set **Settings, Keyboard, Keyboard style** to `vim` (or `app.keymap_style: vim`) to add these keys. They never fire in a text box or the terminal.

| Key | Does |
|---|---|
| `Shift+H` / `Shift+L` | Focus the pane to the left / right: sidebar, page, right-side panel |
| `Shift+J` / `Shift+K` | Focus the next / previous pane |
| `Ctrl+F` / `Ctrl+B` | Forward / back |
| `Space` | Open the leader menu in the bottom-right corner, then press a listed key. `Backspace` goes back |
| `Space W` | The windows group: panes, side panels and tabs, the same on every page |
| `Space M` | The keys of the page or panel you are on |
| `Space K` | Find a key by what it does (`Ctrl+/` in the default style) |

In vim style the sidebar collapses with `Space E`, and the board's hold toggle is `Space M H`.

## Links open inside pabrica

Every web link (PRs, work items, docs, anything `http(s)`) opens in a pabrica web tab. To use your own browser instead:

- **Ctrl+click** the link, or
- press **`Ctrl+O`** on the selected row or history entry, or in the detail pane.

- **Right-click a link** for **Open here**, **Open in browser** and **Copy link**.
- **Sign in once.** The web view keeps its own sign-in in pabrica's data folder; `--demo` has its own. pabrica never hands it your tokens.
- **On-prem TFS** signs in with your Windows account.
- **Turn it off** with `ui.webview: false` or Settings, Appearance.

You can change any key in `config.yaml` under `keymap`.

## Drive it from Claude (or a script)

pabrica has a command-line API instead of an MCP server. Any shell, including a Claude Code session, can read and change the board while the app runs:

```sh
pabrica api --list
pabrica api board.get '{"filter":{"blocked":true}}'
pabrica api row.create '{"title":"Fix login loop","kind":"bug"}'
pabrica api subscribe board
```

Every method, with an example, is in [`docs/api.md`](docs/api.md). Merging, marking a PR ready and approving permissions only work from the window.

## Project docs

- [`docs/PLAN.md`](docs/PLAN.md): architecture and crates
- [`docs/specs/`](docs/specs): one file per feature, with what is done
- [`docs/DECISIONS.md`](docs/DECISIONS.md): choices made and how to change them
- [`docs/REVIEW.md`](docs/REVIEW.md): code review findings and fixes
- [`docs/LOG.md`](docs/LOG.md): the build log

## Status

Early. The board, agents, integrations, settings, usage and API work and are tested. CI is ready in `.github/ci.yml.pending` but not switched on yet.
