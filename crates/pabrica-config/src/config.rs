//! The config file's types and the live config interface. Owned by stream S2.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use pabrica_core::{
    Appearance, BoardFilter, ConfigProblem, NotifyPrefs, Page, PipelineTemplates, ProviderId,
    RepoId, SecretKey, TaskKind, TimesheetReminder, default_model,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub app: AppConfig,
    pub orchestrator: OrchestratorConfig,
    pub agents: AgentsConfig,
    pub repos: Vec<RepoConfig>,
    pub integrations: IntegrationsConfig,
    /// Action name to keystroke.
    pub keymap: BTreeMap<String, String>,
    pub notifications: NotifyPrefs,
    pub data: DataConfig,
    pub network: NetworkConfig,
    /// UI state kept between runs, such as the board filters.
    pub ui: UiConfig,
    /// How the window looks, beyond the theme.
    pub appearance: AppearanceConfig,
    /// The tasks a new row of each kind gets, in order; kinds not listed use the built-in list.
    #[serde(skip_serializing_if = "pipelines_empty")]
    pub pipelines: PipelineTemplates,
    /// The DevOps page: Kubernetes contexts, CloudWatch sources and dashboards.
    pub devops: crate::devops::DevopsConfig,
    /// PagerDuty incidents: which to follow on the DevOps page.
    pub pagerduty: crate::pagerduty::PagerDutyConfig,
    /// Test environments and screen sizes a Verify matrix task checks a change on.
    pub verification: crate::verification::VerificationConfig,
    /// Whole features turned on or off, so a half-built one can stay hidden.
    pub features: FeaturesConfig,
    /// The weekly reminder to fill in the timesheet.
    pub timesheet: TimesheetReminder,
    /// Microphone mode: hold Space to ask Claude out loud.
    pub voice: crate::voice::VoiceConfig,
    /// The local endpoint pabrica's browser extension calls.
    pub extension: ExtensionConfig,
}

/// Feature switches. Off hides the feature's page, menu, keys and status lights, and stops
/// what it polls.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FeaturesConfig {
    /// The DevOps page: Kubernetes, CloudWatch logs, dashboards and PagerDuty.
    pub devops: bool,
    /// The REST page: `.http` collections, environments and sending requests.
    pub rest: bool,
    /// The Logs page: local log files and CloudWatch log groups.
    pub logs: bool,
    /// The Timesheet page: the week's Outlook calendar matched to OnePlan tasks.
    pub timesheet: bool,
    /// The PRs page: GitHub's PR inbox in a web view, below Board in the sidebar.
    pub prs: bool,
    /// A runbook for a PagerDuty incident, from `<config>/runbooks/`. Off until you turn it on.
    pub runbooks: bool,
}

impl Default for FeaturesConfig {
    fn default() -> Self {
        Self {
            devops: true,
            rest: true,
            logs: true,
            timesheet: true,
            prs: true,
            runbooks: false,
        }
    }
}

/// pabrica's browser extension endpoint on 127.0.0.1 (see `extension/README.md`). Off by
/// default; each request needs the per-install secret in `<data>/extension/secret.txt`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtensionConfig {
    pub enabled: bool,
    pub port: u16,
    /// Exact `Origin` values allowed to call, e.g. `chrome-extension://<id>`. No wildcards.
    pub origins: Vec<String>,
}

impl Default for ExtensionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 47831,
            origins: Vec::new(),
        }
    }
}

fn pipelines_empty(p: &PipelineTemplates) -> bool {
    p.0.is_empty()
}

impl Config {
    pub fn repo(&self, id: &RepoId) -> Option<&RepoConfig> {
        self.repos.iter().find(|r| &r.id == id)
    }

    /// `agents.allowed_tools`, then the repo's own list, without repeats or blanks.
    pub fn allowed_tools(&self, repo: Option<&RepoId>) -> Vec<String> {
        let own = repo
            .and_then(|r| self.repo(r))
            .map(|r| r.allowed_tools.iter());
        let mut out: Vec<String> = Vec::new();
        for t in self
            .agents
            .allowed_tools
            .iter()
            .chain(own.into_iter().flatten())
        {
            if !t.trim().is_empty() && !out.contains(t) {
                out.push(t.clone());
            }
        }
        out
    }

    /// Problems worth showing that still let the file load, such as a pool clone not made yet.
    pub fn warnings(&self) -> Vec<ConfigProblem> {
        let mut out = Vec::new();
        for (i, r) in self.repos.iter().enumerate() {
            for (j, p) in r.pool.iter().enumerate() {
                if p.is_absolute() && !p.is_dir() {
                    out.push(ConfigProblem {
                        key: Some(format!("repos.{i}.pool.{j}")),
                        line: None,
                        message: format!("folder `{}` does not exist; skipped", p.display()),
                    });
                }
            }
        }
        if let Some(id) = &self.app.default_repo
            && !self.repos.iter().any(|r| &r.id == id)
        {
            out.push(ConfigProblem {
                key: Some("app.default_repo".into()),
                line: None,
                message: format!("no repo has the id `{id}`; new rows start with the first repo"),
            });
        }
        out
    }

    /// Checks the rules a parse cannot: limits, uniqueness, paths. Empty means valid.
    pub fn validate(&self) -> Vec<ConfigProblem> {
        let mut out = Vec::new();
        let mut bad = |key: String, message: String| {
            out.push(ConfigProblem {
                key: Some(key),
                line: None,
                message,
            })
        };

        if self.orchestrator.max_parallel_agents < 1 {
            bad(
                "orchestrator.max_parallel_agents".into(),
                "must be at least 1".into(),
            );
        } else if self.orchestrator.max_parallel_agents > MAX_AGENTS {
            bad(
                "orchestrator.max_parallel_agents".into(),
                format!("must be at most {MAX_AGENTS}"),
            );
        }

        let ctx = &self.agents.context;
        for (k, v) in [("compact_at", ctx.compact_at), ("fresh_at", ctx.fresh_at)] {
            if !(v > 0.0 && v <= 1.0) {
                bad(
                    format!("agents.context.{k}"),
                    format!("must be a fraction between 0 and 1, got {v}"),
                );
            }
        }
        if ctx.compact_at >= ctx.fresh_at {
            bad(
                "agents.context.compact_at".into(),
                "must be lower than agents.context.fresh_at".into(),
            );
        }
        if self.agents.chat_model.trim().is_empty() {
            bad("agents.chat_model".into(), "model name is empty".into());
        }
        for (kind, model) in &self.agents.models {
            if model.trim().is_empty() {
                bad(
                    format!("agents.models.{}", enum_name(kind)),
                    "model name is empty".into(),
                );
            }
        }
        let mut repo_ids = BTreeSet::new();
        for (i, r) in self.repos.iter().enumerate() {
            if r.id.0.trim().is_empty() {
                bad(format!("repos.{i}.id"), "id is empty".into());
            } else if !repo_ids.insert(r.id.0.clone()) {
                bad(
                    format!("repos.{i}.id"),
                    format!("repo id `{}` is used twice", r.id),
                );
            }
            if !r.path.is_dir() {
                bad(
                    format!("repos.{i}.path"),
                    format!("folder `{}` does not exist", r.path.display()),
                );
            }
            for (j, p) in r.pool.iter().enumerate() {
                if !p.is_absolute() {
                    bad(
                        format!("repos.{i}.pool.{j}"),
                        format!("`{}` must be a full path", p.display()),
                    );
                }
            }
        }

        let mut ids = BTreeSet::new();
        for (key, id) in self.integrations.keyed_ids() {
            if id.trim().is_empty() {
                bad(key, "id is empty".into());
            } else if !ids.insert(id.to_owned()) {
                bad(key, format!("integration id `{id}` is used twice"));
            }
        }
        for (i, g) in self.integrations.github.iter().enumerate() {
            if g.host.trim().is_empty() {
                bad(
                    format!("integrations.github.{i}.host"),
                    "host is empty".into(),
                );
            }
        }
        for (i, a) in self.integrations.ado.iter().enumerate() {
            if a.base_url.trim().is_empty() {
                bad(
                    format!("integrations.ado.{i}.base_url"),
                    "URL is empty".into(),
                );
            }
            if a.project.trim().is_empty() {
                bad(
                    format!("integrations.ado.{i}.project"),
                    "project is empty".into(),
                );
            }
        }
        for (i, g) in self.integrations.gitlab.iter().enumerate() {
            if g.base_url.trim().is_empty() {
                bad(
                    format!("integrations.gitlab.{i}.base_url"),
                    "URL is empty".into(),
                );
            }
        }
        if self
            .network
            .proxy
            .as_deref()
            .is_some_and(|p| !is_proxy_url(p))
        {
            bad(
                "network.proxy".into(),
                "must be an http:// or https:// URL with a host, such as http://proxy.corp:8080"
                    .into(),
            );
        }
        let size = self.appearance.font_size;
        if !(MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&size) {
            bad(
                "appearance.font_size".into(),
                format!("must be between {MIN_FONT_SIZE} and {MAX_FONT_SIZE} px, got {size}"),
            );
        }
        // Names pick the password (`verify:<name>`) and its variable, so they must be unique.
        let mut vars = BTreeSet::new();
        for (i, e) in self.verification.environments.iter().enumerate() {
            let key = |k: &str| format!("verification.environments.{i}.{k}");
            if e.name.trim().is_empty() {
                bad(key("name"), "name is empty".into());
            } else if !vars.insert(pabrica_core::verify_secret_var(&e.name)) {
                bad(
                    key("name"),
                    format!("another environment is already named like `{}`", e.name),
                );
            }
            if !e.url.is_empty() && !is_proxy_url(&e.url) {
                bad(
                    key("url"),
                    "must be an http:// or https:// URL with a host".into(),
                );
            }
            for (j, v) in e.viewports.iter().enumerate() {
                if v.width == 0 || v.height == 0 {
                    bad(
                        key(&format!("viewports.{j}")),
                        format!("{} needs a width and height above 0", v.name),
                    );
                }
            }
        }
        out
    }
}

fn enum_name<T: Serialize>(v: &T) -> String {
    match serde_json::to_value(v) {
        Ok(serde_json::Value::String(s)) => s,
        _ => String::new(),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub launch_at_login: bool,
    /// Start in the tray when launched at login.
    pub start_minimised: bool,
    pub theme: ThemeChoice,
    /// The page shown at launch.
    pub default_page: Page,
    /// `default` keeps the standard shortcuts; `vim` adds Shift+HJKL, Ctrl+F/B and a Space leader.
    pub keymap_style: KeymapStyle,
    /// The repo a new row starts with; unset means the first one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_repo: Option<RepoId>,
}

/// Which set of shortcuts runs the app.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeymapStyle {
    #[default]
    Default,
    Vim,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            launch_at_login: false,
            start_minimised: false,
            theme: ThemeChoice::default(),
            default_page: Page::Board,
            default_repo: None,
            keymap_style: KeymapStyle::Default,
        }
    }
}

/// `theme: pabrica-dark`, or `theme: { light: pabrica-light, dark: pabrica-dark }` to follow the OS.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ThemeChoice {
    Named(String),
    System { light: String, dark: String },
}

impl Default for ThemeChoice {
    fn default() -> Self {
        Self::Named(crate::theme::BUILTIN_DARK.into())
    }
}

impl ThemeChoice {
    /// The theme to show when the OS appearance is `os`.
    pub fn name_for(&self, os: Appearance) -> &str {
        match (self, os) {
            (Self::Named(n), _) => n,
            (Self::System { light, .. }, Appearance::Light) => light,
            (Self::System { dark, .. }, Appearance::Dark) => dark,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OrchestratorConfig {
    /// Agents pick up ready work on their own.
    pub auto_start: bool,
    /// At least 1.
    pub max_parallel_agents: u32,
    /// Rows in flight at once; 0 means no cap (decision D10).
    pub max_active_rows: u32,
    /// Task kinds agents never pick up by themselves, to save tokens; assign an agent to run one.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub manual_kinds: BTreeSet<pabrica_core::TaskKind>,
    /// Task kinds that integration events no longer make, e.g. `merge` to merge by hand.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub event_tasks_off: BTreeSet<pabrica_core::TaskKind>,
    /// Delete the worktree or clone of a finished row. Off: nothing is deleted or renamed.
    pub remove_folders: bool,
}

impl Default for OrchestratorConfig {
    fn default() -> Self {
        Self {
            auto_start: true,
            max_parallel_agents: 3,
            max_active_rows: 2,
            manual_kinds: BTreeSet::new(),
            event_tasks_off: BTreeSet::new(),
            remove_folders: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentsConfig {
    pub context: ContextConfig,
    pub permission_mode: String,
    pub chat_model: String,
    /// `claude --effort` for Ask Claude; unset leaves Claude's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_effort: Option<Effort>,
    /// The `claude` executable; unset means look it up on PATH.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_path: Option<PathBuf>,
    /// Model per task kind for dynamic agents; kinds not listed use the built-in table.
    pub models: BTreeMap<TaskKind, String>,
    /// `claude --effort` per task kind; kinds not listed use Claude's own default.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub effort: BTreeMap<TaskKind, Effort>,
    /// Whether a task kind starts a fresh session; kinds not listed use `default_clean_session`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub clean_session: BTreeMap<TaskKind, bool>,
    /// A skill per task kind, e.g. `pr_summary: pr-summarise`; its prompt then says "Run /<skill>".
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub skills: BTreeMap<TaskKind, String>,
    /// Extra instructions per task kind, added to the end of the built-in prompt.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub instructions: BTreeMap<TaskKind, String>,
    /// How Ask Claude writes comments.
    pub comments: CommentsConfig,
    /// Permission rules (`--allowedTools`) for task sessions on my own code.
    pub allowed_tools: Vec<String>,
    /// Hosts a YOLO row's agents may `WebFetch` without asking, e.g. `docs.rs`; empty means always ask.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub web_hosts: Vec<String>,
    /// Minutes with no Claude Code in a dev container agent's container before pabrica stops it; 0 never.
    pub devcontainer_idle_mins: u32,
}

impl Default for AgentsConfig {
    fn default() -> Self {
        Self {
            context: ContextConfig::default(),
            permission_mode: "acceptEdits".into(),
            chat_model: "opus".into(),
            chat_effort: None,
            claude_path: None,
            models: BTreeMap::new(),
            effort: BTreeMap::new(),
            clean_session: BTreeMap::new(),
            skills: BTreeMap::new(),
            instructions: BTreeMap::new(),
            comments: CommentsConfig::default(),
            allowed_tools: Vec::new(),
            web_hosts: Vec::new(),
            devcontainer_idle_mins: 5,
        }
    }
}

/// How comments are written, per host: `/name` is one of my Claude skills, anything else is the
/// instructions themselves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommentsConfig {
    /// On GitHub and GitLab.
    pub github: String,
    /// On TFS and Azure DevOps.
    pub tfs: String,
}

impl Default for CommentsConfig {
    fn default() -> Self {
        Self {
            github: "/gh-pr-comment".into(),
            tfs: "/ado-comment".into(),
        }
    }
}

impl AgentsConfig {
    /// Whether a `kind` task starts a fresh session instead of carrying on the row's.
    pub fn clean_session(&self, kind: TaskKind) -> bool {
        self.clean_session
            .get(&kind)
            .copied()
            .unwrap_or_else(|| pabrica_core::default_clean_session(kind))
    }

    /// The model a dynamic agent uses for `kind`.
    pub fn model_for(&self, kind: TaskKind) -> String {
        self.models
            .get(&kind)
            .cloned()
            .unwrap_or_else(|| default_model(kind).to_owned())
    }
}

/// How hard Claude thinks: `claude --effort <level>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    pub const ALL: [Effort; 5] = [Self::Low, Self::Medium, Self::High, Self::Xhigh, Self::Max];

    /// The CLI value, also the config value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

fn yes() -> bool {
    true
}

/// The most general agents pabrica runs: `orchestrator.max_parallel_agents` is capped here.
pub const MAX_AGENTS: u32 = 10;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextConfig {
    /// Share of the context window at which a session is compacted.
    pub compact_at: f64,
    /// Share at which a session hands off and starts fresh.
    pub fresh_at: f64,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            compact_at: 0.60,
            fresh_at: 0.85,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RepoConfig {
    pub id: RepoId,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    #[serde(default)]
    pub isolation: Isolation,
    /// Extra `--allowedTools` rules for this repo, added to `agents.allowed_tools`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
    /// Existing clones of the repo that rows take turns in, one row each. Set, it wins over
    /// `isolation`, except for rows on someone else's code.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pool: Vec<PathBuf>,
    /// Agents, take-overs and shells run inside the folder's dev container (`.devcontainer/`),
    /// started with `devcontainer up` when it is not running.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub devcontainer: bool,
    /// Clone agents are named `<prefix>-<clone folder>`; unset, the prefix comes from the repo id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_prefix: Option<String>,
    /// Run by Claude Code in a pool clone that has uncommitted changes, before the clone is passed
    /// over: e.g. stash work in progress but keep local set-up. The clone is used if clean afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub init_prompt: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Isolation {
    #[default]
    Worktree,
    Clone,
    InPlace,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IntegrationsConfig {
    pub github: Vec<GithubAccount>,
    pub ado: Vec<AdoAccount>,
    pub gitlab: Vec<GitlabAccount>,
}

impl IntegrationsConfig {
    /// Every integration id, with the dotted key it sits at.
    fn keyed_ids(&self) -> Vec<(String, &str)> {
        let g = self.github.iter().enumerate();
        let a = self.ado.iter().enumerate();
        let l = self.gitlab.iter().enumerate();
        g.map(|(i, x)| (format!("integrations.github.{i}.id"), x.id.as_str()))
            .chain(a.map(|(i, x)| (format!("integrations.ado.{i}.id"), x.id.as_str())))
            .chain(l.map(|(i, x)| (format!("integrations.gitlab.{i}.id"), x.id.as_str())))
            .collect()
    }

    /// Every configured integration id; each is also its token's [`SecretKey`].
    pub fn ids(&self) -> Vec<ProviderId> {
        self.keyed_ids()
            .into_iter()
            .map(|(_, id)| ProviderId(id.to_owned()))
            .collect()
    }
}

/// The keystore entry holding an integration's token.
pub fn secret_key_for(id: &ProviderId) -> SecretKey {
    SecretKey(id.0.clone())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GithubAccount {
    /// Also the token's keystore name, e.g. `github:github.com`.
    pub id: String,
    pub host: String,
    /// PRs that ask for your review become PR review rows.
    #[serde(default = "yes")]
    pub auto_track_review_requests: bool,
    /// Bot review threads create no tasks (decision D12).
    #[serde(default)]
    pub ignore_bot_comments: bool,
    /// A failed check whose name matches this regex is a test failure.
    #[serde(default = "test_check_pattern")]
    pub test_check_pattern: String,
    /// The Claude app's login. Its reply after an `@claude` comment marks that mention answered.
    #[serde(default = "github_claude_bot")]
    pub claude_bot: String,
    /// A `gh` CLI login: the token comes from `gh auth token --user <login>`, not the keystore.
    /// It has whatever scopes gh has; pabrica needs `repo` and `read:org`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gh_user: Option<String>,
}

fn test_check_pattern() -> String {
    "(?i)test".into()
}

fn github_claude_bot() -> String {
    "claude[bot]".into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdoAccount {
    pub id: String,
    pub base_url: String,
    pub project: String,
    /// Older servers need "5.0".
    #[serde(default = "ado_api_version")]
    pub api_version: String,
    /// A private certificate authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ca_file: Option<PathBuf>,
}

fn ado_api_version() -> String {
    "6.0".into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GitlabAccount {
    pub id: String,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ca_file: Option<PathBuf>,
    /// The Claude bot's username. Its reply after an `@claude` comment marks that mention answered.
    #[serde(default = "gitlab_claude_bot")]
    pub claude_bot: String,
}

fn gitlab_claude_bot() -> String {
    "claude".into()
}

/// `http://` or `https://` with a host; userinfo and a port are allowed.
fn is_proxy_url(p: &str) -> bool {
    let Some(rest) = p
        .strip_prefix("http://")
        .or_else(|| p.strip_prefix("https://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.rsplit('@').next().unwrap_or_default().is_empty()
}

/// How pabrica reaches the network.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkConfig {
    /// One proxy URL for every provider request, e.g. `http://proxy.corp:8080`. Unset means
    /// `HTTPS_PROXY`/`HTTP_PROXY`/`NO_PROXY`, then the OS proxy settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
}

/// Retention limits for the data folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DataConfig {
    pub history_retention_days: u32,
    pub http_cache_days: u32,
    /// Session events of closed rows.
    pub session_events_days: u32,
    /// Read or resolved notifications; unread ones stay.
    pub notifications_days: u32,
}

impl Default for DataConfig {
    fn default() -> Self {
        Self {
            history_retention_days: 180,
            http_cache_days: 30,
            session_events_days: 90,
            notifications_days: 90,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("config is invalid: {}", list(.0))]
    Invalid(Vec<ConfigProblem>),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("bad config path `{0}`")]
    BadPath(String),
    #[error("{0}")]
    Other(String),
}

fn list(problems: &[ConfigProblem]) -> String {
    problems
        .iter()
        .map(crate::store::describe)
        .collect::<Vec<_>>()
        .join("; ")
}

/// A file edit or a patch was applied, or a file edit was rejected.
#[derive(Clone, Debug)]
pub struct ConfigChange {
    /// The active config: the new one, or the last good one if the edit was rejected.
    pub config: Arc<Config>,
    /// Problems with the file as it is now; errors mean the edit was not applied.
    pub problems: Vec<ConfigProblem>,
}

#[async_trait]
pub trait ConfigApi: Send + Sync {
    fn current(&self) -> Arc<Config>;
    /// Applies a JSON merge patch, validates, writes the file atomically.
    async fn patch(&self, patch: serde_json::Value) -> Result<Arc<Config>, ConfigError>;
    /// File edits and patches.
    fn watch(&self) -> flume::Receiver<ConfigChange>;
    fn problems(&self) -> Vec<ConfigProblem>;

    /// The value at a dotted path such as `orchestrator.max_parallel_agents` or `agents.models.develop`.
    fn get(&self, path: &str) -> Option<serde_json::Value> {
        let v = serde_json::to_value(&*self.current()).ok()?;
        crate::store::lookup(&v, path).cloned()
    }

    /// Sets the value at a dotted path, through [`ConfigApi::patch`].
    async fn set(&self, path: &str, value: serde_json::Value) -> Result<Arc<Config>, ConfigError> {
        let current = serde_json::to_value(&*self.current())
            .map_err(|e| ConfigError::Other(e.to_string()))?;
        let patch = crate::store::patch_for_path(&current, path, value)?;
        self.patch(patch).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_default_on_and_one_can_be_turned_off() {
        assert!(Config::default().features.devops);
        assert!(Config::default().features.rest);
        assert!(Config::default().features.logs);
        assert!(Config::default().features.timesheet);
        assert!(Config::default().features.prs);
        assert!(!Config::default().features.runbooks);
        assert!(
            Config::default().ui.pr_inbox_url.is_empty(),
            "empty picks GitHub's inbox"
        );
        assert!(
            serde_json::to_value(Config::default().ui)
                .unwrap()
                .get("pr_inbox_url")
                .is_none()
        );
        let c: Config = serde_saphyr::from_str("features:\n  devops: false\n").unwrap();
        assert!(!c.features.devops);
    }

    #[test]
    fn pipelines_take_bare_kinds_or_full_steps_and_save_only_when_set() {
        let yaml = "pipelines:\n  feature: [research, develop, { kind: review, parallel: true }]\n";
        let c: Config = serde_saphyr::from_str(yaml).unwrap();
        let steps = &c.pipelines.0[&pabrica_core::RowKind::Feature];
        assert_eq!(steps.len(), 3);
        assert!(steps[2].parallel && steps[2].kind == TaskKind::Review);
        let saved = serde_json::to_value(Config::default()).unwrap();
        assert!(saved.get("pipelines").is_none());
    }

    #[test]
    fn defaults_are_valid_and_match_the_spec() {
        let c = Config::default();
        assert!(c.validate().is_empty(), "{:?}", c.validate());
        assert_eq!(c.orchestrator.max_parallel_agents, 3);
        assert_eq!(c.orchestrator.max_active_rows, 2);
        assert!(c.orchestrator.auto_start);
        assert!(!c.orchestrator.remove_folders);
        assert!(!c.app.launch_at_login);
        assert_eq!(c.app.theme.name_for(Appearance::Light), "pabrica-dark");
    }

    #[test]
    fn keymap_style_reads_default_and_vim() {
        let read = |yaml: &str| serde_saphyr::from_str::<AppConfig>(yaml).map(|a| a.keymap_style);
        assert_eq!(
            read("launch_at_login: false").ok(),
            Some(KeymapStyle::Default)
        );
        assert_eq!(read("keymap_style: vim").ok(), Some(KeymapStyle::Vim));
        assert!(read("keymap_style: emacs").is_err());
    }

    #[test]
    fn allowed_tools_join_global_then_repo_without_repeats() {
        let mut c = Config::default();
        assert!(c.allowed_tools(None).is_empty());
        c.agents.allowed_tools = vec!["Bash(git status)".into(), " ".into()];
        c.repos.push(RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: ".".into(),
            default_branch: None,
            isolation: Isolation::Worktree,
            allowed_tools: vec!["Bash(npm test *)".into(), "Bash(git status)".into()],
            pool: Vec::new(),
        });
        let app = RepoId::from("app");
        assert_eq!(
            c.allowed_tools(Some(&app)),
            ["Bash(git status)", "Bash(npm test *)"]
        );
        assert_eq!(c.allowed_tools(None), ["Bash(git status)"]);
    }

    #[test]
    fn a_pool_needs_full_paths_and_a_missing_clone_is_only_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Config::default();
        c.repos.push(RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "app".into(),
            path: dir.path().into(),
            default_branch: None,
            isolation: Isolation::Worktree,
            allowed_tools: Vec::new(),
            pool: vec![
                dir.path().into(),
                dir.path().join("not-made-yet"),
                "clones/3".into(),
            ],
        });
        let errors: Vec<_> = c.validate().into_iter().filter_map(|p| p.key).collect();
        assert_eq!(errors, ["repos.0.pool.2"]);
        let warnings: Vec<_> = c.warnings().into_iter().filter_map(|p| p.key).collect();
        assert_eq!(warnings, ["repos.0.pool.1"]);
        let yaml: Config = serde_saphyr::from_str(
            "repos:\n  - id: app\n    path: .\n    pool: ['C:\\Dev\\x\\1', 'C:\\Dev\\x\\2']\n",
        )
        .unwrap();
        assert_eq!(yaml.repos[0].pool.len(), 2);
    }

    #[test]
    fn effort_and_clean_session_are_set_per_task_kind() {
        let yaml = "effort: { develop: xhigh, plan: max }\nclean_session: { plan: true }\nskills: { pr_summary: pr-summarise }\ninstructions: { develop: \"Use the tdd skill.\" }\n";
        let a: AgentsConfig = serde_saphyr::from_str(yaml).unwrap();
        assert_eq!(a.skills[&TaskKind::PrSummary], "pr-summarise");
        assert_eq!(a.instructions[&TaskKind::Develop], "Use the tdd skill.");
        assert_eq!(a.effort[&TaskKind::Develop], Effort::Xhigh);
        assert_eq!(a.effort[&TaskKind::Plan].as_str(), "max");
        assert!(a.clean_session(TaskKind::Plan), "set");
        assert!(a.clean_session(TaskKind::Develop), "default: fresh");
        assert!(
            !a.clean_session(TaskKind::FixCi),
            "default: carries on Develop"
        );
        assert!(serde_saphyr::from_str::<AgentsConfig>("effort: { develop: huge }").is_err());
    }

    #[test]
    fn model_table_falls_back_to_core_defaults() {
        let mut a = AgentsConfig::default();
        assert_eq!(a.model_for(TaskKind::Plan), "fable");
        assert_eq!(a.model_for(TaskKind::Develop), "opus");
        a.models.insert(TaskKind::Develop, "sonnet-x".into());
        assert_eq!(a.model_for(TaskKind::Develop), "sonnet-x");
    }

    #[test]
    fn validation_reports_each_problem_by_key() {
        let mut c = Config::default();
        c.orchestrator.max_parallel_agents = 0;
        c.agents.context.compact_at = 0.9;
        c.repos.push(RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "r".into(),
            path: "/definitely/not/here".into(),
            default_branch: None,
            isolation: Isolation::Worktree,
            allowed_tools: Vec::new(),
            pool: Vec::new(),
        });
        let gh = GithubAccount {
            gh_user: None,
            id: "github:github.com".into(),
            host: "github.com".into(),
            auto_track_review_requests: true,
            ignore_bot_comments: false,
            test_check_pattern: test_check_pattern(),
            claude_bot: github_claude_bot(),
        };
        c.integrations.github = vec![gh.clone(), gh];
        let keys: Vec<_> = c.validate().into_iter().filter_map(|p| p.key).collect();
        for k in [
            "orchestrator.max_parallel_agents",
            "agents.context.compact_at",
            "repos.0.path",
            "integrations.github.1.id",
        ] {
            assert!(keys.iter().any(|x| x == k), "missing {k} in {keys:?}");
        }
    }

    #[test]
    fn network_proxy_must_be_an_http_url_with_a_host() {
        let problem = |p: &str| {
            let mut c = Config::default();
            c.network.proxy = Some(p.into());
            c.validate()
                .iter()
                .any(|x| x.key.as_deref() == Some("network.proxy"))
        };
        for ok in [
            "http://proxy.corp:8080",
            "https://proxy.corp",
            "http://me:pw@10.0.0.1:3128/",
        ] {
            assert!(!problem(ok), "{ok}");
        }
        for bad in [
            "proxy.corp:8080",
            "socks5://proxy:1080",
            "http://",
            "http://me@/",
        ] {
            assert!(problem(bad), "{bad}");
        }
        assert!(Config::default().validate().is_empty());
    }

    #[test]
    fn verification_environments_need_unique_names_a_web_url_and_real_sizes() {
        let c: Config =
            serde_json::from_value(serde_json::json!({ "verification": { "environments": [
                { "name": "CC 9.30", "url": "https://cc.local",
                  "viewports": [{ "name": "Phone", "width": 390, "height": 844 }] },
                { "name": "cc 9.30", "url": "not a url",
                  "viewports": [{ "name": "Zero", "width": 0, "height": 0 }] },
                { "name": " " },
            ]}}))
            .unwrap();
        let keys: Vec<_> = c.validate().into_iter().filter_map(|p| p.key).collect();
        assert_eq!(
            keys,
            [
                "verification.environments.1.name",
                "verification.environments.1.url",
                "verification.environments.1.viewports.0",
                "verification.environments.2.name",
            ]
        );
    }

    #[test]
    fn claude_bot_logins_default_per_host() {
        let gh: GithubAccount =
            serde_json::from_str(r#"{"id": "github:github.com", "host": "github.com"}"#).unwrap();
        assert_eq!(gh.claude_bot, "claude[bot]");
        let gl: GitlabAccount = serde_json::from_str(
            r#"{"id": "gitlab:gitlab.com", "base_url": "https://gitlab.com"}"#,
        )
        .unwrap();
        assert_eq!(gl.claude_bot, "claude");
    }

    #[test]
    fn theme_choice_follows_the_os() {
        let t = ThemeChoice::System {
            light: "l".into(),
            dark: "d".into(),
        };
        assert_eq!(t.name_for(Appearance::Light), "l");
        assert_eq!(t.name_for(Appearance::Dark), "d");
    }

    #[test]
    fn font_size_defaults_to_16_and_must_stay_between_12_and_24() {
        let mut c = Config::default();
        assert_eq!(c.appearance.font_size, 16.0);
        assert!(c.ui.webview);
        for (size, ok) in [(12.0, true), (24.0, true), (11.0, false), (25.0, false)] {
            c.appearance.font_size = size;
            let bad = c
                .validate()
                .iter()
                .any(|p| p.key.as_deref() == Some("appearance.font_size"));
            assert_eq!(bad, !ok, "{size}");
        }
        let ui: UiConfig = serde_json::from_value(serde_json::json!({ "webview": false })).unwrap();
        assert!(!ui.webview);
    }

    #[test]
    fn side_panel_layout_reads_from_ui() {
        let ui: UiConfig = serde_json::from_value(serde_json::json!({
            "sidebar": { "pinned": false, "width": 300.0, "collapsed_sections": ["agents"] },
            "detail": { "width": 640.0 },
            "feed": { "pinned": false },
        }))
        .unwrap();
        assert_eq!(ui.sidebar.pinned, Some(false));
        assert_eq!(ui.sidebar.width, Some(300.0));
        assert_eq!(ui.sidebar.collapsed_sections, ["agents"]);
        assert_eq!(ui.detail.pinned, None);
        assert_eq!(ui.feed.pinned, Some(false));
        assert_eq!(ui.editor.vim, None, "no choice made");
        // Unset fields stay out of the file.
        assert_eq!(
            serde_json::to_value(&ui.detail).unwrap(),
            serde_json::json!({ "width": 640.0 })
        );
    }
}

/// UI state kept between runs. Written by the app, not usually by hand.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    pub board: BoardUiConfig,
    /// The left navigation sidebar: pinned or floating, and its width.
    pub sidebar: PanelUiConfig,
    /// The right detail pane: pinned or floating, and its width.
    pub detail: PanelUiConfig,
    /// The notifications panel: pinned or floating. Its width is the detail pane's.
    pub feed: PanelUiConfig,
    /// Open GitHub, GitLab and Azure DevOps links in pabrica's own web view, not the browser.
    pub webview: bool,
    /// Web pages pinned above Recent in the sidebar.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<PinConfig>,
    /// Vim-style keys in the web view, like the Vimium extension.
    #[serde(skip_serializing_if = "WebKeysConfig::is_default")]
    pub web_keys: WebKeysConfig,
    /// The code editors: a row's Files tab and the REST page.
    #[serde(skip_serializing_if = "EditorUiConfig::is_default")]
    pub editor: EditorUiConfig,
    /// Where the REST page shows the response, and how big.
    #[serde(skip_serializing_if = "RestUiConfig::is_default")]
    pub rest: RestUiConfig,
    /// Seconds an undo toast stays after a delete; hovering it pauses the count.
    pub undo_secs: u32,
    /// The page the PRs page shows. Empty means GitHub's PR inbox on the first GitHub account's host.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pr_inbox_url: String,
}

/// The code editors: a row's Files tab and the REST page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorUiConfig {
    /// Vim keys (normal and insert mode). Unset follows `app.keymap_style`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vim: Option<bool>,
    /// Pixels the editors' text is bigger (or, below 0, smaller) than the app's text size gives.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zoom: Option<i8>,
}

/// The response of the REST page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RestUiConfig {
    /// To the right of the editor, not below it.
    pub right: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
}

impl RestUiConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl EditorUiConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Config {
    /// Whether the code editors use vim keys: the choice made, else the keyboard style.
    pub fn editor_vim(&self) -> bool {
        self.ui
            .editor
            .vim
            .unwrap_or(self.app.keymap_style == KeymapStyle::Vim)
    }
}

/// Vim-style keys in the web view, with ways to turn them off where they clash with a site's.
/// Keys are `f`, `j`, `k`, `gg`, `G`, `H`, `L`, `/`, `yy` and `x`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebKeysConfig {
    pub enabled: bool,
    /// Sites where every key is off, e.g. `mail.google.com`; subdomains count too.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub off_sites: Vec<String>,
    /// Keys off on every site.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub off_keys: Vec<String>,
    /// Keys off on one site: site to keys.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub site_off_keys: BTreeMap<String, Vec<String>>,
}

impl Default for WebKeysConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            off_sites: Vec::new(),
            off_keys: Vec::new(),
            site_off_keys: BTreeMap::new(),
        }
    }
}

impl WebKeysConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// A web page pinned in the sidebar; it opens in the web view and stays loaded.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PinConfig {
    pub title: String,
    pub url: String,
    /// An image URL for the icon; unset uses the site's favicon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            board: BoardUiConfig::default(),
            sidebar: PanelUiConfig::default(),
            detail: PanelUiConfig::default(),
            feed: PanelUiConfig::default(),
            webview: true,
            pins: Vec::new(),
            web_keys: WebKeysConfig::default(),
            editor: EditorUiConfig::default(),
            rest: RestUiConfig::default(),
            undo_secs: 8,
            pr_inbox_url: String::new(),
        }
    }
}

pub const MIN_FONT_SIZE: f32 = 12.0;
pub const MAX_FONT_SIZE: f32 = 24.0;

/// How the window looks, beyond the theme.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    /// UI text size in px, 12 to 24. Ctrl+= and Ctrl+- change it.
    pub font_size: f32,
    /// UI font; the theme's font is used when this one is not installed.
    pub font_family: String,
}

pub const DEFAULT_FONT_FAMILY: &str = "JetBrains Mono";

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            font_size: 16.0,
            font_family: DEFAULT_FONT_FAMILY.into(),
        }
    }
}

/// A side panel's layout; an unset field uses the app's default.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelUiConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    /// The sidebar only: shown as an icon rail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<bool>,
    /// The detail pane only: drawn as a big modal over the window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modal: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    /// The sidebar only: the Agents section's height, set by dragging the divider above it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents_height: Option<f32>,
    /// The sidebar only: sections folded to their title, from `pinned`, `recent` and `agents`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub collapsed_sections: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BoardUiConfig {
    /// The toolbar chips and text filter, restored at start.
    pub filters: BoardFilter,
}
