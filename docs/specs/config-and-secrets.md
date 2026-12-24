# Config and secrets

## What it does

`pabrica-config` loads and saves the YAML config file, watches it for changes, resolves the app's folders, and stores secrets in the operating system keystore. The file is plain YAML so that you, or a Claude session, can edit it by hand.

## Behaviour the user sees

- **Config file**: `$XDG_CONFIG_HOME/pabrica/config.yaml`. When the variable is not set, that is `~/.config/pabrica/config.yaml` on Windows, macOS and Linux alike.
- **First run** writes a commented default file.
- **Edits apply live.** Save the file and the app reloads it within a second. The Settings page and the file always agree.
- **A broken file never crashes the app.** The last good config stays active and a banner shows the line and the error.
- **Secrets never touch the file.** Tokens go to Windows Credential Manager, macOS Keychain or the Linux Secret Service.
- **Unknown keys are kept** with a warning, so a newer config still loads in an older build. Keys pabrica dropped on purpose (`REMOVED_KEYS` in `store.rs`) give no warning and go at the next save.

## Folders

| Purpose | Path | Override |
|---|---|---|
| Config and themes | `$XDG_CONFIG_HOME/pabrica` or `~/.config/pabrica` | `PABRICA_CONFIG_DIR` |
| Database, worktrees, attachments, logs | `$XDG_DATA_HOME/pabrica` or `~/.local/share/pabrica` | `PABRICA_DATA_DIR` |
| Files pabrica can make again (clangd's compile commands and index) | `$XDG_CACHE_HOME/pabrica`, else `%LOCALAPPDATA%\pabrica` on Windows and `~/.cache/pabrica` elsewhere | none |
| Socket (Unix) | `$XDG_RUNTIME_DIR/pabrica.sock`, else the data folder | `PABRICA_SOCKET` |

**Demo profile (U6).** `pabrica --demo` swaps every `pabrica` above for `pabrica-demo`: `~/.config/pabrica-demo`, `~/.local/share/pabrica-demo`, socket `pabrica-demo-<user>` (pipe) or `pabrica-demo.sock`, and keystore service `pabrica-demo`. The `PABRICA_*` overrides still win. Its lock is `pabrica.lock` in the demo data folder, so it runs next to the normal app.

## Example file

```yaml
app:
  launch_at_login: false
  theme: pabrica-dark
orchestrator:
  auto_start: true
  max_parallel_agents: 3   # Agent 1 to 3, all general
  max_active_rows: 2
  remove_folders: false    # true deletes a finished row's worktree or clone; one with work in it is kept
agents:
  context: { compact_at: 0.60, fresh_at: 0.85 }
  permission_mode: acceptEdits
  allowed_tools: ["Bash(git status)", "Bash(git commit *)"]   # task sessions run these without asking
  devcontainer_idle_mins: 5   # stop a dev container with no Claude in it for this long; 0 never
repos:
  - { id: pabrica, path: C:/Dev/pabrica, default_branch: main, isolation: worktree,
      allowed_tools: ["Bash(cargo test *)", "Bash(cargo build *)"] }   # added to agents.allowed_tools
integrations:
  github:
    - { id: "github:github.com", host: github.com, auto_track_review_requests: true,
        claude_bot: "claude[bot]" }   # GitLab accounts: claude_bot defaults to "claude"
  ado:
    - { id: "ado:work", base_url: "https://tfs.example.com/tfs/DefaultCollection", project: MyProject, api_version: "6.0" }
  gitlab: []
network:
  proxy: "http://proxy.corp:8080"   # leave out to use HTTPS_PROXY/HTTP_PROXY/NO_PROXY, then the OS proxy
keymap: {}           # override shortcuts: action -> keystroke
devops:              # the DevOps page (docs/specs/devops.md); no credentials here
  environments:      # Dashboards, Logs, AWS and Kubernetes read the one picked on the page
    - { name: staging, kube: { context: stg-cluster, namespaces: [doors] },
        aws: { profile: stg-readonly, region: ap-southeast-2 }, log_groups: [/ecs/doors-api] }
  environment: staging # the one picked, and `view:` the view, both remembered by the page
  cloudwatch:
    trace_field: traceId   # unset tries traceId, trace_id, @xrayTraceId, X-Amzn-Trace-Id
  dashboards:        # panels run against the environment picked
    - { name: Doors, panels: [{ type: pods, namespace: doors, selector: app=doors-api },
                              { type: logs, title: Errors, filter: ERROR, minutes: 30 }] }
  refresh_secs: 15     # pod refresh while the Kubernetes view shows; 0 is off
pagerduty:           # incidents on the DevOps page (docs/specs/integrations-pagerduty.md); token in the keystore as `pagerduty`
  enabled: false
  services: [PSVC123]  # empty: every service the token sees
  poll_secs: 60
verification:        # where a Verify matrix task checks a change; passwords in the keystore as verify:<name>
# Prometheus dashboards are files, not config keys: <config>/dashboards/*.yaml (docs/specs/devops.md).
# Each environment's prometheus_url is their source (no token yet).
  environments:
    - { name: CC 9.30 on-prem, product_version: "9.30", deployment: onprem, url: https://cc930.test.local,
        username: tester, notes: Use the Doors site.,
        viewports: [{ name: Phone, width: 390, height: 844 }, { name: 4K, width: 3840, height: 2160 }] }
    - { name: Cloud, deployment: cloud, url: https://cloud.example.com }   # no viewports: Phone, Laptop, 4K
```

## Key types

```rust
pub struct Paths { pub config_dir: PathBuf, pub data_dir: PathBuf, pub socket: SocketName }
impl Paths { pub fn resolve(env: &dyn Env) -> Paths; }

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Config {
    pub app: AppConfig, pub orchestrator: OrchestratorConfig, pub agents: AgentsConfig,
    pub repos: Vec<RepoConfig>, pub integrations: IntegrationsConfig,
    pub keymap: BTreeMap<String, String>,
}

#[async_trait]
pub trait ConfigApi: Send + Sync {
    fn current(&self) -> Arc<Config>;
    /// Applies a JSON merge patch, validates, writes the file atomically.
    async fn patch(&self, patch: serde_json::Value) -> Result<Arc<Config>, ConfigError>;
    fn watch(&self) -> flume::Receiver<ConfigChange>;   // file edits and patches
    fn problems(&self) -> Vec<ConfigProblem>;           // path, line, message
}

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &SecretKey) -> Result<Option<String>, SecretError>;
    fn set(&self, key: &SecretKey, value: &str) -> Result<(), SecretError>;
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError>;
}
pub struct SecretKey(pub String);   // the integration id, e.g. "github:github.com"
```

## Rules

- **YAML library**: a maintained serde YAML crate. `serde_yaml` is archived, so the implementer picks its current successor after checking docs with context7.
- **Atomic writes**: write to a temp file in the same folder, then rename. A reader always finds the old file or the new one, never none. On Windows the temp file first gets the access rules and attributes of the old file. If that fails, the save fails with a message and the old file is kept, unless the temp file already has the same rules. Saving to a file in WSL (`\\\\wsl.localhost\\…`) is untested. If another program has the old file locked, the rename is tried 6 times over 200 ms before the save fails. The watcher ignores the app's own writes.
- **A missing file at the start**: pabrica tries again for 100 ms before it believes that `config.yaml` is gone, because another program may be saving it. The defaults are only ever written as a new file, never over one.
- **Validation**: limits must be at least 1, repo paths must exist, integration ids must be unique, model names must be non-empty. Each failure is a `ConfigProblem`, never a panic.
- **Comments**: a patch from the Settings page or the API rewrites the file and drops hand-written comments. The default file's comments are re-added from the template.
- **Keyring**: the `keyring` crate, service name `pabrica` (`pabrica-demo` in the demo profile), account name is the `SecretKey`. The implementer checks the crate's current API and platform features with context7.
- **Fallback for headless use**: if the keystore is unavailable, an environment variable is read instead: `PABRICA_SECRET_<ID>` with the id upper-cased and non-alphanumerics as `_`. The app never writes secrets to disk.
- **Secrets through the API**: `secret.set` exists; `secret.get` does not. The API reports only whether a secret is set.

## Acceptance criteria

1. With `XDG_CONFIG_HOME` unset on Windows, the path is `%USERPROFILE%\.config\pabrica\config.yaml`.
2. A missing file is created with defaults that load cleanly.
3. A patch round-trips: patch, reload from disk, equal config.
4. An invalid edit keeps the previous config active and reports the line.
5. A file edit reaches `watch()` subscribers within one second.
6. Secret tests run against an in-memory `SecretStore`; one opt-in test uses the real keystore.
7. No token appears in the config file, the logs or any API reply.

## Status

**Done (S2):** `pabrica-config` loads, validates, patches and watches `config.yaml`, and stores secrets. Acceptance criteria 1 to 6 are covered by tests; 7 is the engine's job.

- **Paths**: `Paths::resolve(&dyn Env)` / `Paths::from_system()`, with `config_file()` and `themes_dir()`. Windows pipe is `pabrica-<USERNAME>`.
- **Config**: `ConfigStore::open(path)` writes the commented template (`assets/default-config.yaml`) on first run. When `config.yaml` is missing but a failed save left `.config.yaml.<pid>.pabrica-tmp` beside it, it writes nothing, runs on the defaults, refuses changes, and the start dialog names that file (2026-12-23). It implements `ConfigApi` plus `get`/`set` by dotted path (`agents.roster.1.model`). `set` refuses keys that are not config keys; `patch` keeps them with a warning.
- **Hot reload**: `ConfigStore::watch_file()`. A broken edit keeps the last good config, sets `is_broken()`, and reports problems with key and line. Patches are refused while the file is broken, so a hand edit is never overwritten.
- **Secrets**: `system_secret_store()` (keyring, service `pabrica`, with the `PABRICA_SECRET_<ID>` fallback), `MemorySecretStore` for tests. The real keystore test is `#[ignore]`.

**Left:** dotted `set` cannot address map keys that contain dots (use `patch`). Comments inside a section are not kept after a rewrite; section comments come back from the template.

- **Allowed tools (2026-12-17):** `agents.allowed_tools` (all repos) and `repos[].allowed_tools` (one repo) are Claude Code permission rules, such as `Bash(npm test *)`. `Config::allowed_tools(repo)` joins them, global first, without repeats or blanks. The engine passes them as `--allowedTools` to task sessions on my own code, after the reporting rules. Sessions on untrusted rows (PR reviews, PRs by others) never get them. Both lists are empty by default: which test and build commands run unasked is your call.
- **Network proxy (2026-12-17):** `network.proxy` (`NetworkConfig`) is one `http://` or `https://` proxy URL, credentials allowed, for every provider request. It replaces `HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY` and the OS proxy settings. Unset by default; the default file has a commented `network: {}` section. Validation refuses other schemes and a missing host. Test: `network_proxy_must_be_an_http_url_with_a_host`. The engine passes it to every provider it builds and to the account Test, and rebuilds every provider when it changes (test `a_new_network_proxy_rebuilds_every_provider_with_it`). Settings has a Network section for it.
- **Demo profile (U6, 2026-12-17):** `Profile::{Normal, Demo}`, chosen once per process with `set_profile` and read with `profile()`. `Paths::resolve_for(env, profile)` and `Paths::from_system()` follow it, and so do `OsKeyring::default()` and `system_secret_store()` (`OsKeyring { service }`). Test `demo_profile_shares_nothing_with_the_normal_one` checks every folder, file, socket and keystore service differs. Seeding and `--reset` are in `pabrica_orchestrator::demo` (`seed_if_empty`, `reset`): both refuse any folder not named `pabrica-demo` or overlapping the normal profile, and reset refuses while a demo app holds the lock. Reset deletes the demo tokens of every integration in the demo config, then both demo folders.
- **Roster count (review 2 finding 12):** `count` is capped at `MAX_AGENT_COUNT` (10), and an extra agent such as "Developer 2" may not clash with another entry. Test: `roster_count_is_capped_and_its_names_may_not_clash`.
- **Clone pool (2026-12-17):** `repos[].pool: [<path>, ...]` lists existing clones that rows take turns in (see `orchestrator.md`). Each path must be absolute, else the file is refused (`repos.<i>.pool.<j>`). A folder that does not exist yet is a warning only (`Config::warnings`, shown with the unknown-key warnings) and is skipped at runtime. Settings has a "Clone pool" field per repo. Test: `a_pool_needs_full_paths_and_a_missing_clone_is_only_a_warning`.
- **Scan for repos (2026-12-18):** `scan_repos(root, existing) -> ScanReport` in `scan.rs` finds clones (a `.git` folder, so worktrees are skipped) in `root` and one level down. Clones one level down that share a parent and an origin become one entry: `main` (or `master`, else the lowest number) is its path, the rest its pool, and its id is the parent folder (`cc-workspaces`), because PR rows find their repo by id or folder name. Every other clone is an entry named after its folder, with `isolation: in_place`. Clones already in an entry are not added again; an entry holding one clone of a pool gets the rest, and its id becomes the parent folder when that is free. A single repo is never renamed. `default_scan_root()` is `C:\Dev` on Windows, `~/Dev` elsewhere. Tests in `scan.rs`.
- **No pipeline overrides (2026-12-18):** the `pipelines` key is gone. The app sets each row kind's task list (`rules::default_pipelines`); an old file's `pipelines` key is an unknown key, kept but not used.
- **Comment skill or prompt (2026-12-24):** `agents.comments.github` (`/gh-pr-comment`) and `agents.comments.tfs` (`/ado-comment`) say how Ask Claude writes comments. See `chat.md`.
- **General agents replace the roster (2026-12-18):** `agents.roster`, `RosterEntry` and `count` are gone. `state::roster` makes Agent 1 to N (`agent-1`, ...), all `AgentRole::Dynamic` with `ModelPolicy::Dynamic`, from `orchestrator.max_parallel_agents` (capped at `MAX_AGENTS`, 10), plus me. The model comes from `agents.models` per task kind, or the built-in table. An old `roster:` in a config file is reported as an unknown key. Test: `the_agent_count_sets_how_many_general_agents_run_rows_at_once`.
- **Default repo (2026-12-18):** `app.default_repo` (optional repo id) is the repo a new row starts with. One that names no repo is a warning, not an error, and new rows fall back to the first repo.
- **Dev container (2026-12-18):** `repos[].devcontainer: true` runs that repo's agents, take-overs and shells inside the working folder's dev container (see `agents-claude.md`). The folder needs a `.devcontainer` folder, Docker and the `devcontainer` CLI; a missing one fails the launch with what to fix.
- **Web view keys (2026-12-20):** `ui.web_keys` (`WebKeysConfig`) holds `enabled` (default on), `off_sites`, `off_keys` and `site_off_keys` for the vim-style keys in the web view; it is left out of the file while it is the default. See `board.md`.
- **Editor vim keys (2026-12-20):** `ui.editor.vim` (`EditorUiConfig`, optional) turns on vim keys in the row Files tab editor and the REST page's. The Files tab reads it when it opens; the REST page follows a change at once. Unset follows `app.keymap_style` (`Config::editor_vim`), so vim style turns it on; an explicit `true` or `false` wins. The control is in Settings → Keyboard.
- **Folded sidebar sections (2026-12-20):** `ui.sidebar.collapsed_sections` (in `PanelUiConfig`, sidebar only) lists the sidebar sections folded to their title: `pinned`, `recent`, `agents`. Left out of the file while empty. See `board.md`.
- **Problems name their key (2026-12-20):** a value of the wrong type (`refresh_secs: -5`) reports its dotted key, found with `serde_path_to_error`, next to the line. `verification.environments` must have non-blank names that stay unique once turned into their password variable, an `http(s)://` `url` when one is set, and viewports above 0×0.

## Export (2026-12-23)

Settings → Data writes the config to one file. Code: the `pabrica-transfer` crate.

- **What is in it:** `config.yaml`, `themes/*.yaml`, `dashboards/*.yaml`, `rest/*.http`, `rest/http-client.env.json` and `timesheet/config.yml`. This is an allow list (`files::allowed`). Links are never followed: they are left out and named.
- **The file:** one JSON header line (format, version 1, length, SHA-256), then a JSON body with the files' text.
- **Private from the first byte:** it is created with an access list that names only this Windows account (mode 0600 elsewhere), under a temporary name in the same folder, then renamed. pabrica reads the access list back, so a drive that ignores it (FAT, some network drives) is refused. A failure or a closed dialog leaves nothing behind. If pabrica is killed part way, the temporary file stays; the next export to that folder deletes it and says so. It deletes only plain files with that exact name pattern that your account owns.
- **Where it may go:** not into pabrica's own config or data folder, because the daily backup would copy it.
- **Only the window can start it:** the window holds a `Transfer` object that no other part has. There is no engine command, API method, UI action or CLI command. The engine and API crates may not depend on `pabrica-transfer`.
- **Debug switches:** with `PABRICA_E2E_SOCKET_AS_UI` or `PABRICA_UI_DEMO` set, it is off and the dialog says so. The demo steps can press keys, so this check is what stops them.
- **The action log** gets `config.exported` with the number of files and the names of the secrets in it. It never gets a value or where the file went.

### Secrets in an export

- **Which ones:** only names pabrica's own config uses (accounts, `pagerduty`, `prometheus:<env>` and `prometheus:<env>/<region>`, `verify:<env>` and the REST environments' keystore references), read from pabrica's own keystore entries. A `PABRICA_SECRET_*` variable does not count.
- **Windows Hello each time:** `Vault` is the only code here that can read a value. Reading takes an `Allowed`, which only a yes from Windows Hello makes. It covers the names asked for and is used up by that one export. The prompt names the file and its folder, shortened in the middle if long. There is no passphrase and no password fallback.
- **Listing the names:** the dialog looks up each name before Windows Hello asks. Windows has no call that finds an entry without its value, so Windows does hand the value over. `OsKeyring::is_set` never copies it, and the keyring crate wipes it at once.
- **Anything but a clear yes means no secrets and no file:** not set up, no device, turned off by policy, busy, cancelled, too many tries, an unknown answer, an error, or a dialog closed while the prompt was up. Over Remote Desktop the dialog adds that Windows Hello often does not work there.
- **macOS and Linux:** the box is off and says why.
- **The secrets in the file are not encrypted.** The dialog says so. pabrica clears its own copies from memory when done.
- **Limit:** this stops agents and scripts that go through pabrica. A program running as you can read the keystore directly.

Tests: `an_export_holds_the_config_files_and_nothing_else`, `the_file_is_private_from_the_start_and_after_the_rename`, `the_debug_switches_turn_it_off`, `only_the_window_and_the_app_depend_on_this_crate`, `no_api_method_exports_imports_or_reads_a_secret`, `no_ui_action_exports_or_imports`, `no_app_action_can_press_export_but_a_key_can`, `any_answer_but_verified_reads_and_writes_nothing`, `each_export_with_secrets_asks_once_and_one_without_does_not`, `a_dialog_closed_while_hello_is_up_exports_nothing_even_after_a_yes`, `only_pabricas_own_stored_secrets_are_listed_and_by_name`, `no_value_is_read_from_the_windows_keystore_before_hello`, `an_export_cut_off_by_a_kill_is_deleted_by_the_next_one`, `a_long_folder_keeps_its_drive_and_last_folders`, `a_regions_prometheus_token_is_exported_too`, `the_action_log_names_the_secrets_and_never_their_values`, `the_cli_has_no_export_or_import`.

## Import (2026-12-23)

Settings → Data reads an export back. The file is untrusted. Code: `pabrica-transfer/src/import.rs`.

1. **Check the file:** at most 16 MB, the right format and version, and the length and SHA-256 in its header. The checksum finds damage. It does not prove who made the file, and the dialog says so.
2. **Check what is in it:** only the paths an export may hold, so nothing outside the config folder. A path that is a link on this PC is refused. So is a secret its own config does not use. `config.yaml` must load here, which includes that every repo folder exists.
3. **Show the changes** (`preview.rs`). Nothing is changed yet, and the file is not read again.
   - `config.yaml` is compared as pabrica reads it, before and after, not as written. So a quoted key with a dot, an anchor or a repeated key cannot show one thing and do another. A key with a dot is shown in quotes. Keys pabrica does not use are listed apart.
   - The REST environments file is listed key by key. Every other file shows each line that goes or comes.
   - Text cannot disguise itself. Control, direction and invisible marks are replaced. Values are in quotes with quotes inside them escaped, and each space in a run shows as `␣`.
   - An import too long to show (over 3000 rows, file lines included, or 2 million characters) is refused.
4. **Say where stored secrets would go.** For each secret already here, pabrica works out the hosts it goes to now and after. This covers GitHub, Azure DevOps, GitLab, PagerDuty, Prometheus, verification environments, a changed certificate file, and each REST request filled in with each environment. Every new one is a line such as "Your stored gh will be sent to https://example.com by a GitHub account". A new kind of use counts too, such as a REST request that uses an account's token on a host the account already uses. If a REST request has a `Host` header that differs from its address, the line names that host too. A REST request with a secret or a dynamic value in its host is never sent (`rest.md`). A new proxy gets a line too. Each line must be ticked, and `Transfer::import` checks that again.
5. **Apply all or nothing:** if a file or secret here changed since step 3, it stops. Temporary files left by an import that was killed are deleted, by the same rules as for an export. The config files are copied to `<data>/backups/before-import-<time>/config`. New files are staged, then secrets are stored, then files are renamed in, `config.yaml` last. A failure puts back the files and secrets. If something cannot be put back, the message names it.

- **Secrets:** a new one starts ticked, one you have does not. A replaced secret is not backed up and cannot be undone. Only names go to the action log, as `config.imported`.
- **Who can start it:** the same rules as the export, debug switches included. It does not ask for Windows Hello, because it shows no secret.
- **Files you have that are not in the export stay.**
- **Limit:** a power cut in the middle of step 5 can leave some files new and some old. The backup has the old ones.

Tests: `it_shows_the_changes_then_applies_them_and_only_the_ticked_secrets`, `a_damaged_unknown_or_huge_file_is_refused_without_quoting_it`, `a_path_out_of_the_config_folder_and_a_foreign_secret_are_refused`, `it_does_not_write_through_a_link`, `a_failure_part_way_puts_everything_back`, `a_change_after_the_preview_stops_the_import`, `the_debug_switches_turn_import_off`, `a_dotted_key_cannot_hide_a_nested_one`, `yaml_tricks_show_what_pabrica_will_read_or_are_refused`, `a_new_host_in_the_rest_files_is_shown`, `a_stored_secret_that_would_go_to_a_new_host_is_named`, `every_place_that_ties_a_secret_to_a_host_is_covered`, `it_is_not_imported_until_each_such_line_is_ticked`, `the_other_files_show_every_line_that_changes`, `a_bundled_secret_cannot_choose_the_host_unseen`, `a_host_header_that_differs_from_the_address_is_named`, `a_new_kind_of_use_needs_a_tick_even_for_a_known_host`, `many_blank_lines_are_too_much_to_show`, `a_value_cannot_look_like_another_row`, `files_left_by_a_killed_import_go_at_the_next_one`.
