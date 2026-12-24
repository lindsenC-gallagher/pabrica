//! Pure settings logic: sections, field parsing and the patches a form edit sends.

use pabrica_config::{Config, patch_for_path};
use pabrica_core::{ConfigProblem, IntegrationDraft, PipelineStep, RowKind, TaskKind};
use serde_json::{Value, json};

/// The sections in the page's left list, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    General,
    Agents,
    Pipeline,
    Verification,
    Usage,
    Repositories,
    Notifications,
    Github,
    Ado,
    Gitlab,
    Pagerduty,
    Devops,
    Network,
    Microphone,
    Appearance,
    Pinned,
    WebKeys,
    Keyboard,
    Data,
    About,
}

impl Section {
    pub const ALL: [Section; 20] = [
        Section::General,
        Section::Agents,
        Section::Pipeline,
        Section::Verification,
        Section::Usage,
        Section::Repositories,
        Section::Notifications,
        Section::Github,
        Section::Ado,
        Section::Gitlab,
        Section::Pagerduty,
        Section::Devops,
        Section::Network,
        Section::Microphone,
        Section::Appearance,
        Section::Pinned,
        Section::WebKeys,
        Section::Keyboard,
        Section::Data,
        Section::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Agents => "Agents",
            Section::Pipeline => "Pipeline",
            Section::Verification => "Verification",
            Section::Usage => "Usage",
            Section::Repositories => "Repositories",
            Section::Notifications => "Notifications",
            Section::Github => "GitHub",
            Section::Ado => "Azure DevOps",
            Section::Gitlab => "GitLab",
            Section::Pagerduty => "PagerDuty",
            Section::Devops => "DevOps",
            Section::Network => "Network",
            Section::Microphone => "Microphone",
            Section::Appearance => "Appearance",
            Section::Pinned => "Pinned pages",
            Section::WebKeys => "Web view keys",
            Section::Keyboard => "Keyboard",
            Section::Data => "Data",
            Section::About => "About",
        }
    }

    /// The route name, as in `Route::Settings(Some("agents"))`.
    pub fn slug(self) -> &'static str {
        match self {
            Section::General => "general",
            Section::Agents => "agents",
            Section::Pipeline => "pipeline",
            Section::Verification => "verification",
            Section::Usage => "usage",
            Section::Repositories => "repositories",
            Section::Notifications => "notifications",
            Section::Github => "github",
            Section::Ado => "ado",
            Section::Gitlab => "gitlab",
            Section::Pagerduty => "pagerduty",
            Section::Devops => "devops",
            Section::Network => "network",
            Section::Microphone => "microphone",
            Section::Appearance => "appearance",
            Section::Pinned => "pinned",
            Section::WebKeys => "web-keys",
            Section::Keyboard => "keyboard",
            Section::Data => "data",
            Section::About => "about",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Section> {
        Section::ALL.into_iter().find(|s| s.slug() == slug)
    }

    /// Words the `/` filter matches besides the title.
    fn keywords(self) -> &'static str {
        match self {
            Section::General => "launch login startup auto start queue default page minimised",
            Section::Agents => {
                "agents parallel active rows model context compact permission claude chat"
            }
            Section::Pipeline => {
                "pipeline model effort clean session fable opus sonnet haiku chat research plan develop review test fix"
            }
            Section::Verification => {
                "verification verify matrix test environment screen size device viewport version cloud on-prem"
            }
            Section::Usage => "usage cost tokens spend claude money cache",
            Section::Repositories => "repo path branch isolation worktree clone",
            Section::Notifications => "notification toast alert quiet hours sound channel",
            Section::Github => "github token host user review bot check integration account",
            Section::Ado => "azure devops ado tfs token url project api ca integration account",
            Section::Gitlab => "gitlab token url ca integration account",
            Section::Pagerduty => "pagerduty incident alert on-call oncall investigate token",
            Section::Devops => {
                "devops kubernetes k8s kubectl pods context namespace cloudwatch aws logs trace profile region"
            }
            Section::Network => "network proxy http https firewall corporate internet",
            Section::Microphone => {
                "microphone mic voice speech talk whisper push to talk space speak aloud tts"
            }
            Section::Appearance => {
                "theme dark light colour color system font text size zoom web view link browser"
            }
            Section::Pinned => "pin pinned sidebar page web favicon icon",
            Section::WebKeys => "web view keys vim vimium hints shortcut site browser",
            Section::Keyboard => "keymap shortcut key binding vim style",
            Section::Data => "folder path cache history retention logs config file",
            Section::About => "version release build semver",
        }
    }

    /// The section a route names: its slug, else the one section the word finds. Otherwise
    /// General, with a line saying what the word matched.
    pub fn resolve(slug: &str) -> Result<Section, String> {
        if let Some(s) = Section::from_slug(slug) {
            return Ok(s);
        }
        match Section::matching(slug).as_slice() {
            [one] => Ok(*one),
            [] => Err(format!("No settings section is named \"{slug}\".")),
            many => {
                let names: Vec<&str> = many.iter().map(|s| s.slug()).collect();
                Err(format!(
                    "No settings section is named \"{slug}\". Did you mean {}?",
                    names.join(", ")
                ))
            }
        }
    }

    /// Sections that match the `/` filter, all of them when it is blank.
    pub fn matching(query: &str) -> Vec<Section> {
        let q = query.trim().to_lowercase();
        Section::ALL
            .into_iter()
            .filter(|s| {
                q.is_empty()
                    || s.title().to_lowercase().contains(&q)
                    || s.keywords().split(' ').any(|k| k.starts_with(&q))
            })
            .collect()
    }
}

/// How a text field's input becomes a config value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    /// A whole number of at least `min`.
    Count { min: u32 },
    /// A share between 0 and 1.
    Fraction,
    /// Required text.
    Text,
    /// Text that is removed from the file when blank.
    Optional,
    /// Text that may be blank and stays as `""`, for plain strings inside list items.
    Plain,
    /// An `http(s)://` URL.
    Url,
    /// A model alias such as `opus`, `fable` or `dynamic`. Any non-blank alias is accepted.
    Model,
    /// A GPUI keystroke such as `ctrl-shift-k`; blank resets to the default.
    Keystroke,
    /// Quiet hours as `22:00-07:00`; blank turns them off.
    QuietHours,
    /// A time of day such as `16:00`.
    Time,
    /// A comma-separated list of strings; blank is an empty list.
    List,
}

/// Turns what was typed into the value written at the field's path.
pub fn parse_field(kind: FieldKind, raw: &str) -> Result<Value, String> {
    let s = raw.trim();
    match kind {
        FieldKind::Count { min } => match s.parse::<u32>() {
            Ok(n) if n >= min => Ok(json!(n)),
            Ok(_) => Err(format!("Must be at least {min}.")),
            Err(_) => Err("Enter a whole number.".into()),
        },
        FieldKind::Fraction => match s.parse::<f64>() {
            Ok(f) if f > 0.0 && f <= 1.0 => Ok(json!(f)),
            _ => Err("Enter a share between 0 and 1, such as 0.6.".into()),
        },
        FieldKind::Text => non_blank(s),
        FieldKind::Model => non_blank(s).map_err(|_| "Enter a model, or `dynamic`.".into()),
        FieldKind::Optional | FieldKind::Keystroke | FieldKind::QuietHours if s.is_empty() => {
            Ok(Value::Null)
        }
        FieldKind::List => Ok(json!(
            s.split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
        )),
        FieldKind::QuietHours => parse_quiet_hours(s),
        FieldKind::Time => chrono::NaiveTime::parse_from_str(s, "%H:%M")
            .map(|t| json!(t.format("%H:%M").to_string()))
            .map_err(|_| "Write a time like 16:00.".into()),
        FieldKind::Optional | FieldKind::Plain => Ok(json!(s)),
        FieldKind::Url => {
            let lower = s.to_lowercase();
            let rest = lower
                .strip_prefix("https://")
                .or_else(|| lower.strip_prefix("http://"));
            match rest {
                Some(host) if !host.is_empty() => Ok(json!(s.trim_end_matches('/'))),
                _ => Err("Enter a URL that starts with https://.".into()),
            }
        }
        FieldKind::Keystroke => {
            let s = s.to_lowercase();
            let ok = s.split(' ').all(|chord| {
                let mut parts: Vec<&str> = chord.split('-').collect();
                let key = parts.pop().unwrap_or_default();
                is_key(key)
                    && parts
                        .iter()
                        .all(|m| matches!(*m, "ctrl" | "alt" | "shift" | "cmd" | "platform"))
            });
            if ok {
                Ok(json!(s))
            } else {
                Err("Write keys like ctrl-shift-k.".into())
            }
        }
    }
}

fn parse_quiet_hours(s: &str) -> Result<Value, String> {
    let bad = || "Write quiet hours like 22:00-07:00.".to_string();
    let (a, b) = s.split_once('-').ok_or_else(bad)?;
    let time = |t: &str| {
        chrono::NaiveTime::parse_from_str(t.trim(), "%H:%M")
            .map(|t| t.format("%H:%M:%S").to_string())
            .map_err(|_| bad())
    };
    Ok(json!({ "start": time(a)?, "end": time(b)? }))
}

/// How a list or quiet-hours value reads in its text field; `None` for other values.
pub fn list_text(value: &Value) -> Option<String> {
    match value {
        Value::Array(steps) => Some(
            steps
                .iter()
                .filter_map(|s| match s {
                    Value::String(k) => Some(k.clone()),
                    Value::Object(m) => {
                        let k = m.get("kind")?.as_str()?;
                        let par = m.get("parallel").and_then(Value::as_bool) == Some(true);
                        Some(if par { format!("+{k}") } else { k.to_owned() })
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(", "),
        ),
        Value::Object(m) if m.contains_key("start") => {
            let hm = |k: &str| {
                let t = m.get(k).and_then(Value::as_str).unwrap_or_default();
                t.get(..5).unwrap_or(t).to_owned()
            };
            Some(format!("{}-{}", hm("start"), hm("end")))
        }
        _ => None,
    }
}

/// `notifications.per_kind.<kind>`, e.g. `notifications.per_kind.merge_ready`.
pub fn channel_path(kind: pabrica_core::NotificationKind) -> String {
    let slug = serde_json::to_value(kind).unwrap_or_default();
    format!(
        "notifications.per_kind.{}",
        slug.as_str().unwrap_or_default()
    )
}

/// A kind's delivery: the saved choice, else its default.
pub fn channel_for(current: &Value, kind: pabrica_core::NotificationKind) -> pabrica_core::Channel {
    pabrica_config::lookup(current, &channel_path(kind))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_else(|| pabrica_core::default_channel(kind.default_level()))
}

fn non_blank(s: &str) -> Result<Value, String> {
    if s.is_empty() {
        Err("Cannot be blank.".into())
    } else {
        Ok(json!(s))
    }
}

/// A checked edit: the merge patch to send, or the message to show beside the field.
pub fn edit(current: &Value, path: &str, value: Value) -> Result<Value, String> {
    let patch = patch_for_path(current, path, value).map_err(|e| e.to_string())?;
    let mut next = current.clone();
    pabrica_config::merge_patch(&mut next, &patch);
    let config: Config =
        serde_json::from_value(next).map_err(|e| format!("Not a valid value: {e}"))?;
    match problem_for(&config.validate(), path) {
        Some(p) => Err(sentence(&p.message)),
        None => Ok(patch),
    }
}

/// The problem that belongs to `path`, or to the list item it sits in.
pub fn problem_for<'a>(problems: &'a [ConfigProblem], path: &str) -> Option<&'a ConfigProblem> {
    problems.iter().find(|p| {
        p.key
            .as_deref()
            .is_some_and(|k| k == path || k.starts_with(&format!("{path}.")))
    })
}

fn sentence(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => format!("{}{}.", f.to_uppercase(), c.as_str().trim_end_matches('.')),
        None => String::new(),
    }
}

/// A merge patch that replaces the list at `path` with `items`.
pub fn list_patch(current: &Value, path: &str, items: Vec<Value>) -> Result<Value, String> {
    patch_for_path(current, path, Value::Array(items)).map_err(|e| e.to_string())
}

/// The list at `path` without item `index`.
pub fn without(current: &Value, path: &str, index: usize) -> Vec<Value> {
    let mut items = list(current, path);
    if index < items.len() {
        items.remove(index);
    }
    items
}

/// The list at `path` with `item` appended.
pub fn with(current: &Value, path: &str, item: Value) -> Vec<Value> {
    let mut items = list(current, path);
    items.push(item);
    items
}

fn list(current: &Value, path: &str) -> Vec<Value> {
    pabrica_config::lookup(current, path)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// The line Settings shows after a repo scan.
pub fn scan_note(r: &pabrica_config::ScanReport) -> String {
    if r.added.is_empty() && r.updated.is_empty() {
        return "Scan found nothing new.".into();
    }
    let mut parts = Vec::new();
    if !r.added.is_empty() {
        let ids: Vec<&str> = r.added.iter().map(|i| i.as_str()).collect();
        parts.push(format!("Added {}", ids.join(", ")));
    }
    for (id, old) in &r.updated {
        parts.push(match old {
            Some(old) => format!("Updated {old}, now {id}"),
            None => format!("Updated {id}"),
        });
    }
    format!("{}.", parts.join(". "))
}

/// Models Ask Claude and the per-operation pickers offer.
pub const OPERATION_MODELS: [&str; 4] = TASK_MODELS;

/// Models the Pipeline page offers per task kind.
pub const TASK_MODELS: [&str; 4] = ["fable", "opus", "sonnet", "haiku"];

/// `agents.<map>.<kind>`, e.g. `agents.effort.develop`.
pub fn kind_path(map: &str, kind: TaskKind) -> String {
    format!("agents.{map}.{}", pabrica_core::operation_of(kind))
}

/// Whether the setting at `path` holds long text such as a prompt, so it gets a multi-line box.
pub fn is_long_text(path: &str) -> bool {
    path.ends_with(".init_prompt")
        || path.starts_with("agents.instructions.")
        || path.starts_with("agents.comments.")
        || (path.starts_with("verification.") && path.ends_with(".notes"))
}

/// One change to a row kind's pipeline in Settings → Pipeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StepEdit {
    Earlier(usize),
    Later(usize),
    Remove(usize),
    Add(TaskKind),
}

/// `steps` after `edit`; a move past either end changes nothing.
pub fn edit_steps(steps: &[PipelineStep], edit: StepEdit) -> Vec<PipelineStep> {
    let mut out = steps.to_vec();
    match edit {
        StepEdit::Earlier(i) if i > 0 && i < out.len() => out.swap(i - 1, i),
        StepEdit::Later(i) if i + 1 < out.len() => out.swap(i, i + 1),
        StepEdit::Remove(i) if i < out.len() => {
            out.remove(i);
        }
        StepEdit::Add(kind) => out.push(PipelineStep::new(kind)),
        _ => {}
    }
    out
}

/// `set` with `kind` added (`on`) or taken out.
pub fn toggle_kind(
    set: &std::collections::BTreeSet<TaskKind>,
    kind: TaskKind,
    on: bool,
) -> std::collections::BTreeSet<TaskKind> {
    let mut out = set.clone();
    if on {
        out.insert(kind);
    } else {
        out.remove(&kind);
    }
    out
}

/// The `pipelines.<kind>` key for a row kind, e.g. `pipelines.pr_review`.
pub fn pipeline_path(kind: RowKind) -> String {
    let key = serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    format!("pipelines.{key}")
}

/// Every task kind a pipeline can hold: the agent kinds, then those only built-in lists use.
pub fn step_kinds() -> Vec<TaskKind> {
    let mut out: Vec<TaskKind> = pabrica_core::CLAUDE_KINDS.to_vec();
    for steps in pabrica_core::default_pipelines().0.values() {
        for s in steps {
            if !out.contains(&s.kind) {
                out.push(s.kind);
            }
        }
    }
    out
}

/// Sets `path`, or removes it when `value` is the built-in default, so the file keeps only overrides.
pub fn override_patch(
    current: &Value,
    path: &str,
    value: Value,
    default: Value,
) -> Result<Value, String> {
    edit(
        current,
        path,
        if value == default { Value::Null } else { value },
    )
}

/// The config key that sets the model of `kind`, or of Ask Claude when `None`.
pub fn operation_path(kind: Option<TaskKind>) -> String {
    match kind {
        Some(k) => format!("agents.models.{}", pabrica_core::operation_of(k)),
        None => "agents.chat_model".into(),
    }
}

/// The patch for a Models picker: `None` is "role default", which removes the override.
/// Ask Claude has no role, so it always needs a model.
pub fn model_patch(
    current: &Value,
    kind: Option<TaskKind>,
    model: Option<&str>,
) -> Result<Value, String> {
    let value = match (model.map(str::trim), kind) {
        (Some(m), _) if !m.is_empty() => json!(m),
        (_, Some(_)) => Value::Null,
        (_, None) => return Err("Ask Claude needs a model, such as opus.".into()),
    };
    edit(current, &operation_path(kind), value)
}

/// Which integration list an account lives in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    Github,
    Ado,
    Gitlab,
}

impl Provider {
    pub fn list_path(self) -> &'static str {
        match self {
            Provider::Github => "integrations.github",
            Provider::Ado => "integrations.ado",
            Provider::Gitlab => "integrations.gitlab",
        }
    }

    /// A new account whose id does not clash with `taken`. The id is also the token's key.
    pub fn new_account(self, taken: &[String]) -> Value {
        let free = |base: &str| {
            std::iter::once(base.to_owned())
                .chain((2..).map(|n| format!("{base}-{n}")))
                .find(|id| !taken.contains(id))
                .unwrap_or_default()
        };
        match self {
            Provider::Github => json!({ "id": free("github:github.com"), "host": "github.com" }),
            Provider::Ado => json!({
                "id": free("ado:work"),
                "base_url": "https://tfs.example.com/tfs/DefaultCollection",
                "project": "MyProject",
            }),
            Provider::Gitlab => {
                json!({ "id": free("gitlab:gitlab.com"), "base_url": "https://gitlab.com" })
            }
        }
    }
}

/// The draft "Test" sends for account `index`, with the token typed so far.
/// A blank token asks the engine to use the stored one.
pub fn draft(
    config: &Config,
    provider: Provider,
    index: usize,
    token: &str,
) -> Option<IntegrationDraft> {
    let token = token.trim().to_owned();
    let i = &config.integrations;
    Some(match provider {
        Provider::Github => {
            let a = i.github.get(index)?;
            IntegrationDraft::Github {
                host: a.host.clone(),
                token,
            }
        }
        Provider::Ado => {
            let a = i.ado.get(index)?;
            IntegrationDraft::Ado {
                base_url: a.base_url.clone(),
                project: a.project.clone(),
                api_version: a.api_version.clone(),
                token,
            }
        }
        Provider::Gitlab => {
            let a = i.gitlab.get(index)?;
            IntegrationDraft::Gitlab {
                base_url: a.base_url.clone(),
                token,
            }
        }
    })
}

/// Every account id in the config, in page order.
pub fn account_ids(config: &Config, provider: Provider) -> Vec<String> {
    let i = &config.integrations;
    match provider {
        Provider::Github => i.github.iter().map(|a| a.id.clone()).collect(),
        Provider::Ado => i.ado.iter().map(|a| a.id.clone()).collect(),
        Provider::Gitlab => i.gitlab.iter().map(|a| a.id.clone()).collect(),
    }
}

/// Dotted paths of every scalar config key, with list indexes written as `*`.
#[cfg(test)]
pub fn leaf_paths(v: &Value) -> Vec<String> {
    fn walk(v: &Value, prefix: &str, out: &mut Vec<String>) {
        let join = |k: &str| {
            if prefix.is_empty() {
                k.to_owned()
            } else {
                format!("{prefix}.{k}")
            }
        };
        match v {
            Value::Object(m) if !m.is_empty() => m.iter().for_each(|(k, v)| walk(v, &join(k), out)),
            Value::Array(a) if !a.is_empty() => a.iter().for_each(|v| walk(v, &join("*"), out)),
            _ => out.push(prefix.to_owned()),
        }
    }
    let mut out = Vec::new();
    walk(v, "", &mut out);
    out.sort();
    out.dedup();
    out
}

/// Config keys the page has a control for. `*` is a list index, `**` any key below.
#[cfg(test)]
pub const CONTROLLED: &[&str] = &[
    "ui.editor.zoom",
    "app.launch_at_login",
    "app.start_minimised",
    "features.devops",
    "features.rest",
    "features.logs",
    "features.timesheet",
    "timesheet.remind",
    "timesheet.remind_day",
    "timesheet.remind_at",
    "features.prs",
    "features.runbooks",
    "voice.enabled",
    "voice.model",
    "voice.speak_answers",
    "app.theme",
    "app.theme.light",
    "app.theme.dark",
    "app.default_page",
    "app.keymap_style",
    "app.default_repo",
    "orchestrator.auto_start",
    "orchestrator.remove_folders",
    "orchestrator.max_parallel_agents",
    "orchestrator.max_active_rows",
    "agents.context.compact_at",
    "agents.context.fresh_at",
    "agents.permission_mode",
    "agents.chat_model",
    "agents.models.**",
    "agents.effort.**",
    "agents.clean_session.**",
    "agents.skills.**",
    "agents.instructions.**",
    "agents.comments.github",
    "agents.comments.tfs",
    "pipelines.**",
    "verification",
    "verification.environments.*.name",
    "verification.environments.*.product_version",
    "verification.environments.*.deployment",
    "verification.environments.*.url",
    "verification.environments.*.username",
    "verification.environments.*.notes",
    "verification.environments.*.viewports.*.name",
    "verification.environments.*.viewports.*.width",
    "verification.environments.*.viewports.*.height",
    "orchestrator.event_tasks_off",
    "agents.claude_path",
    "agents.chat_effort",
    "ui.pins",
    "ui.pins.*.title",
    "ui.pins.*.url",
    "ui.pins.*.icon",
    "agents.allowed_tools",
    "agents.devcontainer_idle_mins",
    "notifications.**",
    "repos.*.id",
    "repos.*.path",
    "repos.*.default_branch",
    "repos.*.isolation",
    "repos.*.pool.**",
    "repos.*.devcontainer",
    "repos.*.agent_prefix",
    "repos.*.init_prompt",
    "integrations.github.*.id",
    "integrations.github.*.host",
    "integrations.github.*.auto_track_review_requests",
    "integrations.github.*.ignore_bot_comments",
    "integrations.github.*.test_check_pattern",
    "integrations.github.*.claude_bot",
    "integrations.ado.*.id",
    "integrations.ado.*.base_url",
    "integrations.ado.*.project",
    "integrations.ado.*.api_version",
    "integrations.ado.*.tls_ca_file",
    "integrations.gitlab.*.id",
    "integrations.gitlab.*.base_url",
    "integrations.gitlab.*.tls_ca_file",
    "integrations.gitlab.*.claude_bot",
    "network",
    "network.proxy",
    "keymap.**",
    "data.history_retention_days",
    "data.http_cache_days",
    "data.session_events_days",
    "data.notifications_days",
    "appearance.font_size",
    "appearance.font_family",
    "ui.webview",
    "ui.web_keys.enabled",
    "ui.editor.vim",
    "ui.undo_secs",
    "ui.web_keys.off_sites.**",
    "ui.web_keys.off_keys.**",
    "ui.web_keys.site_off_keys.**",
    "devops.refresh_secs",
    "devops.environments.*.name",
    "devops.environments.*.kube.context",
    "devops.environments.*.kube.namespaces.**",
    "devops.environments.*.aws.profile",
    "devops.environments.*.aws.region",
    "devops.environments.*.log_groups.**",
    "devops.environments.*.prometheus_url",
    "devops.dashboards.**",
    "devops.cloudwatch",
    "devops.cloudwatch.trace_field",
    "pagerduty.enabled",
    "pagerduty.api_url",
    "pagerduty.services.**",
    "pagerduty.teams.**",
    "pagerduty.assigned_to_me",
    "pagerduty.poll_secs",
    "pagerduty.from_email",
    "pagerduty.user_id",
    "pagerduty.shift_lead_mins",
    "pagerduty.shift_runbook",
    "pagerduty.open_runbook",
    "pagerduty.canary_green_runs",
    "pagerduty.web_url",
];

/// Keys deliberately left to the file and the API for now.
#[cfg(test)]
// The DevOps page keeps its environment pick and view.
// extension.** is set by hand in config.yaml (extension/README.md).
pub const NOT_ON_PAGE: &[&str] = &["ui.**", "devops.environment", "devops.view", "extension.**"];

/// Whether `path` (with `*` indexes) matches a pattern from [`CONTROLLED`] or [`NOT_ON_PAGE`].
#[cfg(test)]
pub fn covered(path: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|p| match p.strip_suffix(".**") {
        Some(prefix) => path == prefix || path.starts_with(&format!("{prefix}.")),
        None => *p == path,
    })
}

/// One character, or a key with a name. "jjj" would be a shortcut that no keyboard has.
fn is_key(key: &str) -> bool {
    const NAMED: [&str; 15] = [
        "enter",
        "escape",
        "tab",
        "space",
        "backspace",
        "delete",
        "insert",
        "home",
        "end",
        "pageup",
        "pagedown",
        "up",
        "down",
        "left",
        "right",
    ];
    key.chars().count() == 1
        || NAMED.contains(&key)
        || (key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()))
            .is_some_and(|n| (1..=24).contains(&n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_config::{AdoAccount, GithubAccount, GitlabAccount, RepoConfig};

    #[test]
    fn pipeline_steps_move_drop_and_add() {
        use TaskKind::*;
        let s: Vec<PipelineStep> = [Research, Plan, Develop].map(PipelineStep::new).to_vec();
        let kinds = |v: Vec<PipelineStep>| v.into_iter().map(|s| s.kind).collect::<Vec<_>>();
        assert_eq!(
            kinds(edit_steps(&s, StepEdit::Earlier(1))),
            [Plan, Research, Develop]
        );
        assert_eq!(
            kinds(edit_steps(&s, StepEdit::Later(2))),
            [Research, Plan, Develop]
        );
        assert_eq!(
            kinds(edit_steps(&s, StepEdit::Earlier(0))),
            [Research, Plan, Develop]
        );
        assert_eq!(
            kinds(edit_steps(&s, StepEdit::Remove(1))),
            [Research, Develop]
        );
        assert_eq!(
            kinds(edit_steps(&s, StepEdit::Add(Test))),
            [Research, Plan, Develop, Test]
        );
        assert_eq!(pipeline_path(RowKind::PrReview), "pipelines.pr_review");
        assert!(step_kinds().contains(&Merge) && step_kinds().contains(&Research));
        let patch = edit(&json!({}), "pipelines.feature", json!(["develop"])).unwrap();
        assert_eq!(patch, json!({"pipelines": {"feature": ["develop"]}}));
        let off = toggle_kind(&Default::default(), Merge, true);
        assert!(off.contains(&Merge));
        assert!(toggle_kind(&off, Merge, false).is_empty());
        let patch = edit(&json!({}), "orchestrator.event_tasks_off", json!(off)).unwrap();
        assert_eq!(
            patch,
            json!({"orchestrator": {"event_tasks_off": ["merge"]}})
        );
    }

    #[test]
    fn a_scan_note_names_what_was_added_and_renamed() {
        let mut r = pabrica_config::ScanReport::default();
        assert_eq!(scan_note(&r), "Scan found nothing new.");
        r.added = vec!["pabrica".into(), "gh-plus".into()];
        r.updated = vec![("cc-workspaces".into(), Some("cc-workspaces 3".into()))];
        assert_eq!(
            scan_note(&r),
            "Added pabrica, gh-plus. Updated cc-workspaces 3, now cc-workspaces."
        );
    }

    fn current() -> Value {
        serde_json::to_value(Config::default()).unwrap()
    }

    #[test]
    fn counts_need_a_whole_number_at_or_above_the_minimum() {
        let one = FieldKind::Count { min: 1 };
        assert_eq!(parse_field(one, " 4 "), Ok(json!(4)));
        assert_eq!(parse_field(one, "0"), Err("Must be at least 1.".into()));
        assert!(parse_field(one, "two").is_err());
        assert!(parse_field(one, "-1").is_err());
        assert_eq!(parse_field(FieldKind::Count { min: 0 }, "0"), Ok(json!(0)));
    }

    #[test]
    fn fractions_sit_between_zero_and_one() {
        assert_eq!(parse_field(FieldKind::Fraction, "0.6"), Ok(json!(0.6)));
        assert!(parse_field(FieldKind::Fraction, "0").is_err());
        assert!(parse_field(FieldKind::Fraction, "1.5").is_err());
    }

    #[test]
    fn urls_need_a_scheme_and_lose_a_trailing_slash() {
        assert_eq!(
            parse_field(FieldKind::Url, "https://tfs.local/tfs/Coll/"),
            Ok(json!("https://tfs.local/tfs/Coll"))
        );
        assert!(parse_field(FieldKind::Url, "tfs.local").is_err());
        assert!(parse_field(FieldKind::Url, "https://").is_err());
    }

    #[test]
    fn any_model_alias_is_accepted_but_blank_is_not() {
        for m in ["fable", "opus", "dynamic", "sonnet", "claude-opus-5-5"] {
            assert_eq!(parse_field(FieldKind::Model, m), Ok(json!(m)));
        }
        assert!(parse_field(FieldKind::Model, "  ").is_err());
    }

    #[test]
    fn model_pickers_patch_agents_models_and_chat_model() {
        let cur = current();
        let patch = model_patch(&cur, Some(TaskKind::FixCi), Some("fable")).unwrap();
        assert_eq!(patch, json!({"agents": {"models": {"fix_ci": "fable"}}}));
        let mut next = cur.clone();
        pabrica_config::merge_patch(&mut next, &patch);
        let c: Config = serde_json::from_value(next.clone()).unwrap();
        assert_eq!(c.agents.models[&TaskKind::FixCi], "fable");

        // Role default removes the override again.
        let back = model_patch(&next, Some(TaskKind::FixCi), None).unwrap();
        assert_eq!(back, json!({"agents": {"models": {"fix_ci": null}}}));
        pabrica_config::merge_patch(&mut next, &back);
        let c: Config = serde_json::from_value(next).unwrap();
        assert!(c.agents.models.is_empty());

        // Any alias can be typed; chat always needs one.
        assert_eq!(
            model_patch(&cur, None, Some(" claude-opus-5-5 ")).unwrap(),
            json!({"agents": {"chat_model": "claude-opus-5-5"}})
        );
        assert!(model_patch(&cur, None, None).is_err());
        assert_eq!(OPERATION_MODELS, ["fable", "opus", "sonnet", "haiku"]);
    }

    #[test]
    fn blank_optional_fields_are_removed() {
        assert_eq!(parse_field(FieldKind::Optional, " "), Ok(Value::Null));
        assert_eq!(
            parse_field(FieldKind::Optional, "C:/ca.pem"),
            Ok(json!("C:/ca.pem"))
        );
    }

    #[test]
    fn keystrokes_use_gpui_syntax() {
        assert_eq!(
            parse_field(FieldKind::Keystroke, "Ctrl-Shift-K"),
            Ok(json!("ctrl-shift-k"))
        );
        assert_eq!(parse_field(FieldKind::Keystroke, "g b"), Ok(json!("g b")));
        assert_eq!(parse_field(FieldKind::Keystroke, ""), Ok(Value::Null));
        assert!(parse_field(FieldKind::Keystroke, "hyper-k").is_err());
        assert!(parse_field(FieldKind::Keystroke, "ctrl-").is_err());
        assert!(parse_field(FieldKind::Keystroke, "jjj").is_err());
        assert_eq!(
            parse_field(FieldKind::Keystroke, "alt-f4"),
            Ok(json!("alt-f4"))
        );
    }

    #[test]
    fn pipeline_choices_write_only_what_differs_from_the_default() {
        let cur = current();
        let path = kind_path("clean_session", TaskKind::Review);
        assert_eq!(path, "agents.clean_session.review");
        let off = override_patch(&cur, &path, json!(false), json!(true)).unwrap();
        assert_eq!(off, json!({"agents": {"clean_session": {"review": false}}}));
        let back = override_patch(&cur, &path, json!(true), json!(true)).unwrap();
        assert_eq!(back, json!({"agents": {"clean_session": {"review": null}}}));
        let effort = edit(&cur, &kind_path("effort", TaskKind::Develop), json!("max")).unwrap();
        assert_eq!(effort["agents"]["effort"]["develop"], "max");
        assert!(edit(&cur, &kind_path("effort", TaskKind::Develop), json!("huge")).is_err());
    }

    #[test]
    fn an_edit_becomes_a_merge_patch() {
        let patch = edit(&current(), "orchestrator.max_parallel_agents", json!(1)).unwrap();
        assert_eq!(patch, json!({"orchestrator": {"max_parallel_agents": 1}}));
    }

    #[test]
    fn a_list_item_edit_replaces_the_whole_list() {
        let mut c = current();
        let repo = |id: &str| json!({"id": id, "path": ".", "isolation": "worktree"});
        c["repos"] = json!([repo("a"), repo("b")]);
        let patch = edit(&c, "repos.1.isolation", json!("in_place")).unwrap();
        let repos = &patch["repos"];
        assert_eq!(repos.as_array().unwrap().len(), 2);
        assert_eq!(repos[1]["isolation"], "in_place");
        assert_eq!(repos[0]["id"], "a");
    }

    #[test]
    fn an_edit_that_breaks_a_config_rule_is_refused() {
        let err = edit(&current(), "orchestrator.max_parallel_agents", json!(11)).unwrap_err();
        assert!(err.contains("at most"), "{err}");
        let err = edit(&current(), "agents.context.compact_at", json!(0.9)).unwrap_err();
        assert!(err.contains("lower than"), "{err}");
    }

    #[test]
    fn problems_match_their_field_or_its_children() {
        let p = |k: &str| ConfigProblem {
            key: Some(k.into()),
            line: None,
            message: "x".into(),
        };
        let problems = [p("repos.10.path"), p("repos.0.path")];
        assert!(problem_for(&problems, "repos.0").is_some());
        assert!(problem_for(&problems, "repos.1").is_none());
        assert!(problem_for(&problems, "repos.10.path").is_some());
    }

    #[test]
    fn adding_and_removing_list_items() {
        let mut cur = current();
        let repo = |id: &str| json!({"id": id, "path": ".", "isolation": "in_place"});
        cur["repos"] = json!([repo("a"), repo("b")]);
        let added = with(&cur, "repos", repo("c"));
        assert_eq!(added.len(), 3);
        let removed = without(&cur, "repos", 0);
        assert_eq!(removed[0]["id"], "b");
        let patch = list_patch(&cur, "repos", removed).unwrap();
        assert_eq!(patch["repos"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn new_accounts_get_free_ids() {
        let taken = vec!["github:github.com".to_owned()];
        assert_eq!(
            Provider::Github.new_account(&taken)["id"],
            "github:github.com-2"
        );
        assert_eq!(Provider::Ado.new_account(&[])["id"], "ado:work");
        let cur = current();
        let patch = list_patch(
            &cur,
            Provider::Ado.list_path(),
            with(
                &cur,
                Provider::Ado.list_path(),
                Provider::Ado.new_account(&[]),
            ),
        )
        .unwrap();
        let mut next = cur.clone();
        pabrica_config::merge_patch(&mut next, &patch);
        let c: Config = serde_json::from_value(next).unwrap();
        assert!(c.validate().is_empty(), "{:?}", c.validate());
        assert_eq!(c.integrations.ado[0].api_version, "6.0");
    }

    #[test]
    fn drafts_carry_the_account_and_the_typed_token() {
        let mut c = Config::default();
        c.integrations.ado.push(AdoAccount {
            id: "ado:work".into(),
            base_url: "https://tfs.local/tfs/Coll".into(),
            project: "Proj".into(),
            api_version: "5.0".into(),
            tls_ca_file: None,
        });
        assert_eq!(
            draft(&c, Provider::Ado, 0, " pat "),
            Some(IntegrationDraft::Ado {
                base_url: "https://tfs.local/tfs/Coll".into(),
                project: "Proj".into(),
                api_version: "5.0".into(),
                token: "pat".into(),
            })
        );
        assert_eq!(draft(&c, Provider::Github, 0, "x"), None);
    }

    #[test]
    fn sections_filter_by_title_and_keyword() {
        assert_eq!(Section::matching(""), Section::ALL.to_vec());
        assert_eq!(Section::matching("theme"), vec![Section::Appearance]);
        assert!(Section::matching("token").contains(&Section::Ado));
        assert_eq!(
            Section::matching("git"),
            vec![Section::Github, Section::Gitlab]
        );
        assert_eq!(Section::from_slug("ado"), Some(Section::Ado));
        assert_eq!(Section::matching("proxy"), vec![Section::Network]);
    }

    #[test]
    fn the_proxy_must_be_an_http_url_with_a_host_and_blank_removes_it() {
        let set = |raw: &str| {
            let v = parse_field(FieldKind::Optional, raw)?;
            edit(&current(), "network.proxy", v)
        };
        assert_eq!(
            set(" http://user:pw@proxy.corp:8080 "),
            Ok(json!({ "network": { "proxy": "http://user:pw@proxy.corp:8080" } }))
        );
        assert!(set("https://proxy.corp").is_ok());
        for bad in [
            "proxy.corp:8080",
            "socks5://proxy.corp",
            "http://",
            "http://user@/",
        ] {
            let err = set(bad).unwrap_err();
            assert!(err.contains("http:// or https://"), "{bad}: {err}");
        }
        assert_eq!(set(""), Ok(json!({ "network": { "proxy": null } })));
    }

    #[test]
    fn lists_split_on_commas() {
        let v = parse_field(FieldKind::List, " Bash(cargo test *), ,Read ").unwrap();
        assert_eq!(v, json!(["Bash(cargo test *)", "Read"]));
        assert_eq!(list_text(&v).unwrap(), "Bash(cargo test *), Read");
        assert_eq!(parse_field(FieldKind::List, ""), Ok(json!([])));
    }

    #[test]
    fn a_time_of_day_is_checked_and_loads() {
        let v = parse_field(FieldKind::Time, " 9:30 ").unwrap();
        assert_eq!(v, json!("09:30"));
        assert!(edit(&current(), "timesheet.remind_at", v).is_ok());
        assert!(parse_field(FieldKind::Time, "4pm").is_err());
        assert!(parse_field(FieldKind::Time, "").is_err());
    }

    #[test]
    fn quiet_hours_and_channels() {
        let q = parse_field(FieldKind::QuietHours, "22:00 - 07:30").unwrap();
        assert_eq!(q, json!({ "start": "22:00:00", "end": "07:30:00" }));
        assert_eq!(list_text(&q).unwrap(), "22:00-07:30");
        assert!(parse_field(FieldKind::QuietHours, "late").is_err());
        assert!(edit(&current(), "notifications.quiet_hours", q).is_ok());
        use pabrica_core::{Channel, NotificationKind};
        for k in NotificationKind::ALL {
            let both_off = json!({ "in_app": false, "os": false });
            assert!(
                edit(&current(), &channel_path(k), both_off).is_ok(),
                "{k:?}"
            );
        }
        let kind = NotificationKind::AgentQuestion;
        assert_eq!(channel_path(kind), "notifications.per_kind.agent_question");
        assert_eq!(channel_for(&current(), kind), Channel::BOTH);
        let saved =
            json!({ "notifications": { "per_kind": { "agent_question": { "os": true } } } });
        let os_only = Channel {
            in_app: false,
            os: true,
            ..Channel::OFF
        };
        assert_eq!(channel_for(&saved, kind), os_only);
    }

    /// Acceptance criterion 1: every config key has a control, or is listed as not on the page.
    #[test]
    fn every_config_key_has_a_control() {
        let mut c = Config::default();
        c.agents.claude_path = Some("claude".into());
        c.app.theme = pabrica_config::ThemeChoice::System {
            light: "pabrica-light".into(),
            dark: "pabrica-dark".into(),
        };
        c.repos.push(RepoConfig {
            devcontainer: false,
            agent_prefix: None,
            init_prompt: None,
            id: "r".into(),
            path: ".".into(),
            default_branch: Some("main".into()),
            isolation: Default::default(),
            allowed_tools: Vec::new(),
            pool: vec!["C:/clones/1".into()],
        });
        c.integrations.github.push(GithubAccount {
            gh_user: None,
            id: "github:github.com".into(),
            host: "github.com".into(),
            auto_track_review_requests: true,
            ignore_bot_comments: false,
            test_check_pattern: "test".into(),
            claude_bot: "claude[bot]".into(),
        });
        c.integrations.ado.push(AdoAccount {
            id: "ado:w".into(),
            base_url: "https://x".into(),
            project: "p".into(),
            api_version: "6.0".into(),
            tls_ca_file: Some("ca.pem".into()),
        });
        c.integrations.gitlab.push(GitlabAccount {
            id: "gitlab:x".into(),
            base_url: "https://x".into(),
            tls_ca_file: Some("ca.pem".into()),
            claude_bot: "claude".into(),
        });
        c.keymap
            .insert("pabrica::ShowBoard".into(), "ctrl-1".into());
        let all = [CONTROLLED, NOT_ON_PAGE].concat();
        // Unset, `network` is an empty map and so a leaf of its own; set, it is `network.proxy`.
        let mut set = c.clone();
        set.network.proxy = Some("http://proxy.corp:8080".into());
        set.devops = serde_json::from_value(json!({
            "environments": [{ "name": "staging",
                               "kube": { "context": "dev", "namespaces": ["doors"] },
                               "aws": { "profile": "dev", "region": "ap-southeast-2" },
                               "log_groups": ["/ecs/doors"],
                               "prometheus_url": "http://prometheus:9090" }],
            "environment": "staging",
            "view": "aws",
            "cloudwatch": { "trace_field": "requestId" },
            "dashboards": [{ "name": "Doors", "panels": [{ "type": "pods", "title": "Doors" }] }]
        }))
        .unwrap();
        let missing: Vec<String> = [c, set]
            .iter()
            .flat_map(|c| leaf_paths(&serde_json::to_value(c).unwrap()))
            .filter(|p| !covered(p, &all))
            .collect();
        assert!(
            missing.is_empty(),
            "config keys with no control: {missing:?}"
        );
    }

    /// Every prompt or template setting gets a multi-line box.
    #[test]
    fn prompt_settings_get_a_multi_line_box() {
        let mut c = Config::default();
        c.repos.push(RepoConfig {
            init_prompt: Some("Stash work in progress.".into()),
            ..serde_json::from_value(json!({ "id": "r", "path": "." })).unwrap()
        });
        c.agents
            .instructions
            .insert(TaskKind::Develop, "Use the tdd skill.".into());
        let long: Vec<String> = leaf_paths(&serde_json::to_value(&c).unwrap())
            .into_iter()
            .filter(|p| {
                p.split('.').any(|seg| {
                    ["prompt", "template", "instructions"]
                        .iter()
                        .any(|w| seg.contains(w))
                })
            })
            .collect();
        assert_eq!(long.len(), 2, "{long:?}");
        for p in long {
            assert!(is_long_text(&p), "{p} should be multi-line");
        }
        assert!(!is_long_text("repos.0.agent_prefix"));
    }
}

#[cfg(test)]
mod resolve_tests {
    use super::*;

    #[test]
    fn a_route_word_finds_its_section_or_says_what_it_matched() {
        assert_eq!(Section::resolve("keyboard"), Ok(Section::Keyboard));
        assert_eq!(Section::resolve("proxy"), Ok(Section::Network));
        assert_eq!(Section::resolve("keys"), Ok(Section::WebKeys));
        let key = Section::resolve("key").unwrap_err();
        assert!(
            key.contains("web-keys") && key.contains("keyboard"),
            "{key}"
        );
        assert!(key.contains("Did you mean"), "{key}");
        assert!(
            Section::resolve("zzz")
                .unwrap_err()
                .starts_with("No settings section")
        );
    }
}
