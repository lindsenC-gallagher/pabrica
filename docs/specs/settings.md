# Settings page

## What it does

The Settings page is a form over `config.yaml` and the keystore. You connect services, set how many agents run at once and choose a theme. Everything it changes can also be changed by editing the file or calling the API.

## Behaviour the user sees

The page has a section list on the left and a form on the right. `Alt+S` opens it. `/` filters settings by name.

The whole page works without a mouse. Opening Settings (`Alt+S`, or `Space s` in vim style) puts the keys on the section list:

| Key | Does |
|---|---|
| `j` / `k` | Next or previous section (on the list), or next or previous control (in the form). |
| `l`, `Enter` or `Tab` | From the list, go to the first control in the form. |
| `Tab` / `Shift+Tab` | Next or previous control, wrapping inside the form. Works from a text box too. |
| `Enter` | Clicks the control: flips a switch, opens a picker, presses a button, opens a repo. |
| `Esc` or `h` | Back to the section list. Esc also leaves the filter or a text box, which saves it. |
| `Ctrl+D` / `Ctrl+U`, `d` / `u` | Scroll the form half a page. |
| `g g` / `G` | First and last section. In the form, its top and end. |

A control reached by key scrolls into view.

| Section | What you set |
|---|---|
| **General** | Launch at login. Start the queue on launch (`auto_start`). Remove folders of closed rows (`remove_folders`, off by default). Default page. |
| **Agents** | How many agents. Max active rows. Context thresholds. Permission mode. Path to the `claude` executable. Minutes before an idle dev container agent's container stops. |
| **Pipeline** | Each task kind a Claude agent runs, in pipeline order: model (fable, opus, sonnet, haiku), effort (Claude default, low to max) and Clean session. Plus the Ask Claude model. The order itself is fixed by pabrica. |
| **Usage** | Claude tokens and cost of the sessions pabrica ran, for today, 7 days, 30 days or all time: totals, cost per day, and tables by model, operation and row. |
| **Repositories** | Local repos agents may work in: path, default branch, isolation mode, clone pool. "Scan C:\Dev" adds every clone in that folder (in place) and groups sibling clones into one entry with a pool (see `config-and-secrets.md`). |
| **GitHub** | Accounts: host and token. Your login comes from the token (`/user`) and shows in the account header. Auto-track review requests. Ignore bot comments. Test-check pattern. |
| **Azure DevOps** | Servers: base URL, project, API version, CA file, token. |
| **GitLab** | Instances: base URL, CA file, token. |
| **Appearance** | Theme picker with preview. Follow system. Open themes folder. |
| **Keyboard** | Keyboard style (`app.keymap_style`: default or vim). Every action and its shortcut. Click to rebind. Reset to default. |
| **Data** | Folder paths. Cache size and "Clear cache". History retention. Open config file. Open logs. Backups. Export config (`e`) and Import config (`i`). |

**Connecting a service**

1. You press "Add account" in the service's section.
2. You fill in the host or URL and paste a token.
3. You press "Test". pabrica calls the service and shows who you are signed in as, or the error.
4. You press "Save". The token goes to the keystore, and the rest goes to `config.yaml`.

- **A token field never shows a stored token.** It shows "Set" with Replace and Remove buttons.
- **Each account shows its health**: connected, sign-in failed, rate limited (with reset time), or unreachable, plus the last poll time.

**Agents**

- **Agents** sets how many general agents run, Agent 1 to N (1 to 10). There is no roster: any agent takes any task, on the model its task kind sets.
- **"Me"** is always present.
- **Lowering it** does not stop running sessions; it stops new ones from starting until the count drops.

**Pipeline**

- **One line per task kind** with three controls: Model, Effort and Clean session.
- **Only overrides are written.** Picking the built-in choice removes the key, so the file holds only what differs: `agents.models.<kind>`, `agents.effort.<kind>`, `agents.clean_session.<kind>`.
- **Model** offers fable, opus, sonnet and haiku; the built-in one is marked "(default)".
- **Effort** is passed to `claude --effort`. "Claude default" leaves the flag off.
- **Clean session** on starts the task in a fresh session. Off carries on the row's earlier session: Plan carries on Research's and fixes carry on Develop's by default; any other kind takes the row's latest.
- **Ask Claude** keeps fable and opus only, and always needs a model (`agents.chat_model`).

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
- **Text size in the editors**: the same buttons, 8 to 32 px. Writes `ui.editor.zoom`; the same as `Ctrl+Alt+=`, `Ctrl+Alt+-` and `Ctrl+Alt+0`.
- **Open links in pabrica**: the `ui.webview` switch, on by default. Off sends every link to the system browser.
- **Pinned pages**: its own section, one card per `ui.pins` entry (title, URL, icon) with **Unpin**, and **Pin a page** to add one.
- **About**: the last section. It shows the app version, which follows semantic versioning (`major.minor.patch`); a test checks the format. The patch counts commits (2026-12-21): `build.rs` adds the commits since `Cargo.toml`'s version line last changed, so `0.1.0` plus 471 commits shows as `0.1.471`, in About and in the window title. Bump major or minor by hand in `Cargo.toml` (patch back to 0); the count then restarts.
- **Repositories**: `agent_prefix` names a repo's clone agents (`ccws` gives ccws-1). `init_prompt` is a Claude prompt run in a dirty pool clone before reuse; the clone is used once `git status` is clean.

**Launch at login**

- On: pabrica registers itself to start when you sign in (Run key on Windows, a login item on macOS, an XDG autostart file on Linux). The entry passes `--at-login`; with `app.start_minimised` on, such a start minimises the window once config loads (there is no tray icon). An entry made before 2026-12-21 has no `--at-login`: turn the switch off and on to rewrite it.
- Off: the registration is removed.
- The switch reads the real OS state, so it stays right if you change it elsewhere.

**Keyboard focus (2026-12-21)**

- A control reached with Tab (a switch, a box, a menu button) gets the keyboard cursor's frame round its row, painted over the row so nothing moves. A mouse click shows no frame (`Window::last_input_was_keyboard`). Checked by eye; no test can see paint.

**Timesheet reminder (2026-12-23)**

- Notifications → Timesheet reminder: a switch, the day and the time (`timesheet.remind`, `remind_day`, `remind_at`). On, Friday and 16:00 by default. The rules are in `timesheet.md`.

**Feature switches (2026-12-21)**

- `features:` in config.yaml turns whole features off; each is on unless set to `false`, except `features.runbooks`, which is off until set to `true`. There are six: `devops`, `rest`, `logs`, `timesheet`, `prs` and `runbooks`. The points below are for `features.devops`, the **DevOps page** switch in General. The others are in the specs of their pages.
- Off hides the page from the sidebar (j and k skip it), refuses to open it from keys, the leader menu, the palette or `app.navigate` (a notice says it is switched off), hides the Kubernetes and AWS status lights, and stops PagerDuty polling. The page only fetches while it shows, so nothing else runs.
- It applies live, as config reloads. Tests: `features_default_on_and_one_can_be_turned_off`, `a_switched_off_feature_hides_its_page_and_lights`, `a_switched_off_page_does_not_open`.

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

- **Keys for section buttons (2026-12-21):** `s` scans for repos on Repositories, `t` tests every account on GitHub, Azure DevOps and GitLab (and the key on PagerDuty), Esc ends a theme preview. Each button shows its key.
- **Keyboard only (2026-12-21):** Space s focuses the page, Esc leaves the filter and text boxes (it went to the shell before), and the form's controls are reached with l, j, k and Tab. Keystroke test: `settings_controls_are_reached_worked_and_left_by_key`.
- **Groups by key (2026-12-21, K8):** `}` moves focus to the first control of the next headed group (Sessions, Retention, Backups and the rest), `{` back to the first control of this group, then the group before. From the section list `}` enters the first group. The control row with focus and the section under the cursor use the shared cursor colours. Test: `braces_jump_between_settings_groups`.
**Built (S13):** `SettingsPage::new(engine, window, cx)` in `pabrica-ui/src/settings/`. The shell mounts it.

- **Sections**: General, Agents (limits, context, permission mode, chat model, claude path), Repositories, GitHub, Azure DevOps, GitLab, Appearance (theme list, preview, follow system, open themes folder), Keyboard (override per action), Data (folders with Open, retention, Clear cache). `/` filters, Up/Down or J/K move between sections.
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
- **Default repo (2026-12-18):** Repositories has a Default repo dropdown, writing `app.default_repo`; "First in the list" removes it. New rows start on it.
- **Dev container switch (2026-12-18):** each repo's fields have a Dev container switch, writing `repos.<i>.devcontainer`. The Clone pool help says each clone gets its own agent.
- **Vim style without Ctrl or Alt (2026-12-18):** in vim style every `Ctrl` or `Alt` shortcut whose action the leader menu has is unbound, and hints show the leader keys instead (`Alt+B` shows as `Space b`; `keymap::vim_leader`, `leader::path`). New leader keys: `[` back, `]` forward, `0` focus the sidebar, `Q` quit, `N` new row (from any page). `Ctrl+Q` and Text-box keys stay (bound since 2026-12-21: `vim_leader` skips it; test `ctrl_b_and_ctrl_f_go_back_and_forward_and_ctrl_q_stays_in_vim_style`). An override in `keymap` still wins. Keys show case-sensitively: `n` is n, `N` (or `shift-n`) is Shift+N. Test: `vim_moves_ctrl_and_alt_keys_to_the_leader`.
- **Leader menu per page (2026-12-18):** `Space` lists the app entries, then the page's own (`leader::page_menu`: Board, Todo, History), which `m` opens (`w` until 2026-12-24). A page action run from another page goes to its page first (`Workspace::run_page_action`). `Space e` opening the sidebar also focuses it.
- **Everything in search (2026-12-18):** the palette lists every page action as "Board: Close the row", "Todo: Undo" and so on (`palette::Run::Page`), next to the app commands.
- **Sidebar and feed keys (2026-12-18):** `j` and `k` move through the sidebar and the notification feed; `Enter` opens.
- **Fewer inline key hints (2026-12-18):** the History footer hint line and the `Space R N` / `Alt+N` hints on sidebar Recent items are gone; they squeezed the titles. The keys still work and are listed in the shortcut sheet (`?`, or `Space ?` in vim style). The History footer shows only for an error.
- **Skill per task (2026-12-19):** Settings → Pipeline has a **Skill** column. A name there (`agents.skills`, e.g. `pr_summary: pr-summarise`) puts "Run the `/pr-summarise` skill for this task" right under the task heading of that kind's first turn (`pabrica_agents::with_skill`, applied in `State::task_prompt`). A leading `/` is dropped; blank means no skill. Tests: `a_skill_is_named_right_under_the_task_heading`, `a_task_kind_set_to_a_skill_tells_its_agent_to_run_it`, `effort_and_clean_session_are_set_per_task_kind`.
- **gh login token (2026-12-19, decided):** `integrations.github[].gh_user` stays, config only, as a fallback for anyone who keeps their token in the `gh` CLI. With it set, the token comes from `gh auth token --hostname <host> --user <login>` (no account switch) instead of the keystore.
- **Pipelines in config (2026-12-19):** `pipelines.<row kind>` lists the tasks a new row of that kind gets, in order, as bare kinds or `{ kind, title, parallel }`: `feature: [research, develop, { kind: review, parallel: true }]`. A kind not listed keeps the built-in list; an empty list starts rows with no tasks. Rows already made keep their tasks. `rules::effective_pipelines` merges config over `default_pipelines`; the engine uses it for new rows and the new-row dialog uses it for its Start choices. Tests: `pipelines_take_bare_kinds_or_full_steps_and_save_only_when_set`, `a_pipeline_set_in_config_replaces_that_kinds_built_in_tasks`.
- **Edit pipelines in Settings (2026-12-19):** Settings → Pipeline opens with **one line per row kind**: its tasks as chips in order, each with ‹ (earlier), › (later) and × (remove), an **Add** menu of every task kind, and **Reset** once the list differs from pabrica's. Each change writes the whole list to `pipelines.<kind>`; Reset removes it. The per-task model, effort, clean session and skill table follows under **Each task**. `form::edit_steps`, `form::pipeline_path`, `form::step_kinds`. Test: `pipeline_steps_move_drop_and_add`.
- **Tasks from events (2026-12-19):** Settings → Pipeline → **Tasks from events** has a switch per task kind that integration events make on a row (`rules::EVENT_TASK_KINDS`: comments, CI, tests, conflicts, branch behind, merge, cleanups, mentions, review again, waiting on author). Off adds the kind to `orchestrator.event_tasks_off`, and the engine drops it from `tasks_for_event`'s result, so you handle that case yourself. Tests: `an_event_task_kind_switched_off_is_not_made`, `pipeline_steps_move_drop_and_add`.
- **Setup presets (2026-12-19):** Settings → Data → **Setup presets**. **Save current setup** writes `<config folder>/presets/setup-<time>.yaml` with only `orchestrator`, `agents` (without `claude_path`), `pipelines`, `repos` and `notifications`: no accounts, theme or UI state, and tokens never live in config. Each `.yaml` in that folder is listed with **Load**, which first saves your setup as `before-load-<time>.yaml`, then merges the file's preset keys into your config (lists such as `repos` replace yours). Share a preset by copying the file in or out with **Open folder**. `pabrica_config::{preset_of, preset_yaml, preset_patch, list_presets}`. Tests: `a_preset_keeps_how_work_flows_and_leaves_out_who_you_are`, `presets_are_the_yaml_files_in_the_folder`.
- **Multi-line boxes for long settings (2026-12-20):** a prompt setting (today `repos[].init_prompt`, "Clone set-up prompt") shows as a full-width multi-line box under its title, 3 rows tall and growing with its text up to 16. Enter adds a line; Ctrl+Enter or leaving the box saves. `form::is_long_text` picks these paths, and `text_row` switches to the box for them (`SettingsPage::area`). Test: `prompt_settings_get_a_multi_line_box`, which fails when a new `*prompt*`, `*template*` or `*instructions*` key is not multi-line.
- **Custom prompts per task (2026-12-20):** under each row of Settings → Pipeline → **Each task** sits a multi-line box for extra instructions (`agents.instructions.<kind>`), one row tall until you type more. The text goes after the built-in prompt for every task of that kind, next to the Skill column's "Run /<skill>" line. Blank removes it. Tests: `prompt_settings_get_a_multi_line_box`, `effort_and_clean_session_are_set_per_task_kind`, `a_task_kinds_instructions_are_added_to_its_prompt`.
- **Columns of Each task (2026-12-24):** the model, effort and Clean session columns have a fixed width, and the task and the skill shrink together, so all rows and the headings are in line at 1100 px too. The box for extra instructions has the whole width under them. Test: `the_columns_of_each_task_are_in_line_at_both_sizes`.
- **Verification (2026-12-20):** a section after Pipeline for `verification.environments`: one card per environment with Name, Version, Deployment (onprem or cloud), Address, Log on as, Password, Notes (multi-line) and its Screen sizes (name, width × height, remove), plus **Add screen size**, **Remove environment** and **Add environment**. The password is saved through `secret.set` as `verify:<name>`, shown only as Set or Not set; renaming an environment means saving it again. Tests: `every_environment_key_has_a_control`, AC1.
- **DevOps (2026-12-20):** a section after PagerDuty for `devops.*`: Refresh pods every (seconds, 0 off), one card per environment (name, Kubernetes context, namespaces comma separated, AWS profile, region, log groups comma separated, remove) with **Add environment** (named integration, then staging, then Environment N), and the Trace id field (blank tries the usual names). Context, profile and region are plain text (`FieldKind::Plain`): blank saves `""`, since a list item cannot hold null for a string. Old `kube_contexts` and `cloudwatch.sources` show here as environments; the next save writes them that way. `NOT_ON_PAGE` holds `devops.environment` and `devops.view` (the page remembers them). **2026-12-22:** each environment card has a **Prometheus** address (`prometheus_url`, optional), and a **Dashboards** list follows: each log dashboard and each Prometheus dashboard file, with **Delete** behind a confirm dialog. A log dashboard leaves `config.yaml`; a file moves to `<data>/backups/deleted-dashboards/<name>-<stamp>.yaml` (`pabrica_config::delete_dashboard`), and a note says where, to undo. Files also get **Open file**, and there is **Open dashboards folder**. A settings icon in the DevOps page header opens this section. Tests: `every_config_key_has_a_control` (with a filled-in `devops`), `a_blank_profile_or_context_saves_as_empty_text`, `a_namespace_can_be_set_on_an_environment_with_no_cluster_yet`, `new_environments_are_named_integration_then_staging`.
- **Web view keys (2026-12-20):** a section after Pinned pages for `ui.web_keys`: the master switch, the sites where every key is off (comma separated; the web view toolbar adds the site you are on), a checkbox per key for keys off on every site, and a card per site with a checkbox per key and a remove button, plus a box and **Add site** (it keeps only the host of what you type). Site names hold dots, so per-site edits send their own merge patch for `ui.web_keys.site_off_keys` instead of a dotted path. Tests: `every_web_keys_key_has_a_control`, `ticking_a_key_keeps_the_list_in_key_order`, `a_typed_site_becomes_its_host`, `a_site_patch_adds_or_removes_one_site_and_keeps_the_others`.
- **Editor vim keys follow the keyboard style (2026-12-23):** the control for `ui.editor.vim` is now a choice of three: Same as keyboard style, On, Off. The first is the default and leaves the key out of the file, so vim style gets vim editors without a second switch. Saving other settings never writes the key. Tests: `editor_vim_follows_the_keyboard_style_until_it_is_chosen`, `editor_vim_follows_the_style_unless_set`.
- **Editor vim keys (2026-12-20):** Settings → Keyboard has a control for `ui.editor.vim` (vim keys in a row's Files tab and on the REST page). It reads `config.ui.editor.vim`, since `ui.editor` is left out of the file while default.
- **PagerDuty rules removed (2026-12-22):** incidents no longer become rows, so the Rules cards and "Start the investigation by itself" are gone. Old `pagerduty.rules` and `pagerduty.auto_investigate` keys in `config.yaml` load with no "unknown key" warning and go at the next save; reading the file never rewrites it. Tests: `every_pagerduty_key_has_a_control`, `removed_keys_load_without_a_warning_and_go_at_the_next_save`.
- **Leader `m` (then `w`) follows the focused panel (2026-12-22):** with the notification feed, the detail pane or Ask Claude focused, `Space` lists that panel's keys under `m` ("+notifications": open, mark read, snooze, dismiss, mark all read, next and previous tab, filter), and `m` opens them. Only with no panel focused does `m` fall back to the page's menu (`leader::screen_menu`, `Workspace::focused_panel`). Tests: `m_takes_the_focused_panel_s_menu_before_the_page_s`, `brackets_step_the_feed_tabs_and_s_asks_how_long_to_snooze`.
- **Idle dev container minutes (2026-12-22):** Settings → Agents has "Stop idle dev containers after" (`agents.devcontainer_idle_mins`, `FieldKind::Count { min: 0 }`; 0 never stops one).
- **Export config (2026-12-23):** Settings → Data → **Export config...**, or `e` with the keys on that section, in both key styles. The dialog's keys are `f` (choose where to save), `s` (include secrets, off by default) and `Alt+E` (write the file); `Tab` and `Enter` work too. It warns when the folder is synced to a cloud or inside a git repo, before anything is written. The stored secrets are listed by name before you tick the box. With it ticked, Windows Hello asks for you each time; when it cannot, the box is off and says why. Closing the dialog stops an export that has not finished. The keys are read as key presses, not as gpui actions, so `app.action` cannot press them. The rules are in `config-and-secrets.md`. Code: `settings/transfer.rs`. Tests: `no_app_action_can_press_export_but_a_key_can`, `with_a_debug_switch_set_the_keys_do_nothing`, `the_action_log_names_the_secrets_and_never_their_values`.
- **Import config (2026-12-23):** Settings → Data → **Import config...**, or `i` with the keys on that section, in both key styles. In the dialog `f` chooses the file, `j` and `k` scroll the changes and `Alt+I` imports. First come lines such as "Your stored gh will be sent to https://example.com by a GitHub account", for secrets that would go somewhere new; Import stays off until each is ticked (`Tab`, then `Space`). Then every setting that would change, with commands, hosts, links and keys first, then each file with its changed lines, then the secrets by name. A secret you already have is not ticked. Code: `settings/import.rs`. Test: `alt_i_imports_and_keeps_a_secret_that_was_not_ticked`.
- **Local times (2026-12-23):** "last poll" and "Rate limited until" show this PC's clock, through `crate::local_time`, with the date when it is not today ("22 Dec 23:50"). PR comment times and the work item's "Updated" use it too.
- **Effort for Ask Claude (2026-12-24):** Settings, Pipeline, Ask Claude has an Effort picker beside its model (`agents.chat_effort`). Test: `every_model_picker_offers_all_models_and_every_effort`, which also walks the pickers of a task kind and of the chat.
- 2026-12-24: `Tab` out of a text box scrolls to the next control too. A shortcut must name keys a keyboard has, so "jjj" is refused. A known setting with its default value is no longer called an unknown key.
