# Settings page

## What it does

The Settings page is a form over `config.yaml` and the keystore. You connect services, set how many agents run at once, manage the agent roster and choose a theme. Everything it changes can also be changed by editing the file or calling the API.

## Behaviour the user sees

The page has a section list on the left and a form on the right. `Alt+S` opens it. `/` filters settings by name.

| Section | What you set |
|---|---|
| **General** | Launch at login. Start the queue on launch (`auto_start`). Default page. |
| **Agents** | Max parallel agents. Max active rows. The roster. Context thresholds. Permission mode. Path to the `claude` executable. |
| **Models** | One model per operation (every task kind a Claude agent runs, plus Ask Claude): role default, fable, opus, or any alias typed in. Each line says which agent runs it and on what model. |
| **Usage** | Claude tokens and cost of the sessions pabrica ran, for today, 7 days, 30 days or all time: totals, cost per day, and tables by model, operation and row. |
| **Repositories** | Local repos agents may work in: path, default branch, isolation mode, clone pool. "Scan C:\Dev" adds every clone in that folder (in place) and groups sibling clones into one entry with a pool (see `config-and-secrets.md`). |
| **GitHub** | Accounts: host and token. Your login comes from the token (`/user`) and shows in the account header. Auto-track review requests. Ignore bot comments. Test-check pattern. |
| **Azure DevOps** | Servers: base URL, project, API version, CA file, token. |
| **GitLab** | Instances: base URL, CA file, token. |
| **Appearance** | Theme picker with preview. Follow system. Open themes folder. |
| **Keyboard** | Keyboard style (`app.keymap_style`: default or vim). Every action and its shortcut. Click to rebind. Reset to default. |
| **Data** | Folder paths. Cache size and "Clear cache". History retention. Open config file. Open logs. |

**Connecting a service**

1. You press "Add account" in the service's section.
2. You fill in the host or URL and paste a token.
3. You press "Test". pabrica calls the service and shows who you are signed in as, or the error.
4. You press "Save". The token goes to the keystore, and the rest goes to `config.yaml`.

- **A token field never shows a stored token.** It shows "Set" with Replace and Remove buttons.
- **Each account shows its health**: connected, sign-in failed, rate limited (with reset time), or unreachable, plus the last poll time.

**The agent roster**

- A table of agents: name, role, model, enabled.
- **Model** is a fixed model name or "Dynamic", which uses the model table per task kind.
- **Add, edit, disable, remove.** Removing an agent with a running session asks first.
- **"Me"** is always present and cannot be removed.
- **Max parallel agents** can be lower than the roster size. Lowering it does not stop running sessions; it stops new ones from starting until the count drops.

**Models**

- **Role default** removes `agents.models.<kind>`, so the agent keeps its roster model. Picking fable or opus, or typing an alias, writes `agents.models.<kind>` through `config.patch`. Ask Claude writes `agents.chat_model` and always needs a model.
- **A model set for an operation beats the agent's own model** (`pick_model`, DECISIONS U3). The page never offers sonnet or haiku.

**Usage**

- **Counts only sessions pabrica starts**: agent sessions and Ask Claude chats, one record per model per turn. Cost is the CLI's own number.
- **Live**: the section refetches `usage.summary` on each `usage` event.
- **Row lines open the row.**
- **Until the engine answers** `usage.summary`, the section shows a short note instead of numbers.

**Saving**

- **Changes save as you make them.** There is no Apply button. Text fields save on blur or `Enter`.
- **An invalid value** shows an inline error and is not written.
- **External edits** to `config.yaml` update the open form within a second. If the file is broken, a banner shows the line and error, and the form shows the last good values.

**Appearance (U7)**

- **Text size**: A- and A+ buttons, 12 to 24 px, and Reset to 16. Writes `appearance.font_size`; the same as `Ctrl+=`, `Ctrl+-` and `Ctrl+Shift+0`.
- **Open code links in pabrica**: the `ui.webview` switch, on by default.

**Launch at login**

- On: pabrica registers itself to start when you sign in (Run key on Windows, a login item on macOS, an XDG autostart file on Linux). It starts minimised to the tray if `app.start_minimised` is on.
- Off: the registration is removed.
- The switch reads the real OS state, so it stays right if you change it elsewhere.

## Key types

```rust
// protocol
pub enum Command {
    ConfigGet,                                   // -> Config
    ConfigPatch { patch: serde_json::Value },    // JSON merge patch -> Config
    ConfigProblems,                              // -> Vec<ConfigProblem>
    SecretSet { key: SecretKey, value: String },
    SecretDelete { key: SecretKey },
    SecretStatus { keys: Vec<SecretKey> },       // -> which are set; never the values
    IntegrationTest { draft: IntegrationDraft }, // -> Identity or error, without saving
    IntegrationStatus,                           // -> Vec<IntegrationHealth>
    AutostartGet, AutostartSet { enabled: bool },
    CacheClear,
    UsageSummary { range: UsageRange },          // today | 7d | 30d | all -> UsageSummary
    // ...
}

pub struct IntegrationHealth {
    pub id: ProviderId, pub state: HealthState,  // Connected | AuthFailed | RateLimited | Unreachable
    pub identity: Option<String>, pub last_poll: Option<Timestamp>,
    pub rate: Option<RateState>, pub message: Option<String>,
}

pub enum IntegrationDraft {
    Github { host: String, token: String },
    Ado { base_url: String, project: String, api_version: String, token: String },
    Gitlab { base_url: String, token: String },
}
```

```rust
// pabrica-ui/src/settings/
pub struct SettingsPage { /* engine, config: Arc<Config>, section, problems */ }
pub trait SettingsSection { fn title(&self) -> &'static str; fn render(&mut self, cx: &mut Context<SettingsPage>) -> AnyElement; }
```

Autostart sits behind a trait in the orchestrator crate so tests can fake it:

```rust
pub trait Autostart: Send + Sync {
    fn is_enabled(&self) -> Result<bool, AutostartError>;
    fn set_enabled(&self, on: bool) -> Result<(), AutostartError>;
}
```

## Rules

- **The page holds no config state of its own.** It renders the engine's `Config` and sends patches.
- **Applying changes live**: the engine reacts to `ConfigChange`. Limits apply on the next scheduling pass. A changed integration restarts only that provider's poller.
- **Dangerous changes ask first**: removing a repo with open rows, removing an account with tracked PRs.

## Acceptance criteria

1. Every control maps to one config key, and a test lists any config key with no control.
2. Changing max parallel agents from 3 to 1 stops new sessions starting while two are running.
3. "Test" reports the signed-in identity for a good token and a readable error for a bad one, without saving either.
4. A saved token is in the keystore and nowhere in `config.yaml` or the logs.
5. Editing `config.yaml` by hand updates the open form.
6. Launch at login creates and removes the OS registration on Windows and Linux.
7. A rebound shortcut works at once and is written to `keymap`.
8. The whole page works from the keyboard.

## Status

**Built (S13):** `SettingsPage::new(engine, window, cx)` in `pabrica-ui/src/settings/`. The shell mounts it.

- **Sections**: General, Agents (limits, roster, context, permission mode, chat model, claude path), Repositories, GitHub, Azure DevOps, GitLab, Appearance (theme list, preview, follow system, open themes folder), Keyboard (override per action), Data (folders with Open, retention, Clear cache). `/` filters, Up/Down or J/K move between sections.
- **Writes**: every edit goes through `config.patch`. The page runs `Config::validate` first and shows the error beside the field. Text saves on blur or Enter.
- **Tokens**: masked field, Save/Replace/Remove through `secret.*`, "Set"/"Not set" only. Test sends `integration.test` with the typed token.
- **Tests**: field parsing, patches, list edits, drafts, the filter, the screen context, and AC1 (every config key has a control).

**U3 (Models and Usage):** `settings/usage.rs` draws both sections. `form::model_patch` builds the picker patch; `usage::resolved_text` uses `pabrica_agents::resolve_model`. The `PABRICA_UI_DEMO` step `settings:<section>` opens a section for screenshots. Tests: picker patches, number formats, the resolved line, the no-engine note.

**Left:**
- The engine must handle `config.*`, `secret.*`, `integration.*`, `theme.*`, `autostart.*` and `cache.clear` (FakeEngine does not, so the page shows defaults and a banner).
- When the token field is blank, `integration.test` must fall back to the stored token.
- **Live tokens (2026-12-17):** a token saved or removed here, or an added, edited or removed account, applies at once: the engine rebuilds only that provider.
- **Keymap overrides (AC7) done:** the shell applies `keymap` at start and on `ConfigChanged`, and the sidebar, palette, top bar and key-hint overlay show the overridden keys. The engine's YAML writer breaks the file on a `keymap` patch (`keymap: "pabrica::ShowBoard": ctrl-shift-b` on one line), so saving an override from this page fails until S2 fixes it.
- **Keyboard style (2026-12-17):** Keyboard has a Default/Vim picker for `app.keymap_style`. The shell reapplies keys on `ConfigChanged`, so a switch works at once. The vim keys are in `docs/specs/history.md`.
- **Allowed tools (2026-12-17):** the Agents section has `agents.allowed_tools` as a comma-separated field (`FieldKind::List`), so AC1 holds again after the pipeline stream added the key.
- **Pipelines and Notifications sections (2026-12-17):** (Pipelines removed 2026-12-18: the app sets the task lists.) Pipelines has one field per row kind (`research, plan, +review`; `+` runs alongside the step before), the built-in list as help, and Reset to remove the override. Notifications has quiet hours (`22:00-07:00`) and a channel per kind (default, in_app, os_toast, off; default removes the override). Parsing is `form::parse_field` with `FieldKind::Pipeline` and `FieldKind::QuietHours`; AC1 now counts both keys as controlled.
- **Network section (2026-12-17):** one Proxy field for `network.proxy` (`FieldKind::Optional`; `Config::validate` refuses anything but an http(s) URL with a host). Blank removes the key, so the environment and then the system proxy apply. The help says PAC and WPAD are not read. AC1 covers `network` and `network.proxy`. Long help now wraps instead of pushing the control off the page.
- Usage wiring is done: the engine records each turn from the driver's sink and answers `usage.summary` (handoff `docs/handoff/usage-wiring.md`, applied 2026-12-17).
- No confirm-before-remove check for running sessions or tracked PRs; removal always asks.
- AC2, AC5 and AC6 need the real engine.
- **Appearance additions (U7, 2026-12-17):** Text size (`appearance.font_size`, validated 12 to 24 by `Config::validate`) and the `ui.webview` switch. AC1 counts both.
- **Repositories list (2026-12-18):** the page lists repos by id only. Clicking one opens its fields (id, path, default branch, isolation, clone pool, Remove) beneath it, one repo at a time; clicking again closes it. Add repo opens the new entry, which starts as `in_place`.
