//! Pure settings logic: sections, field parsing and the patches a form edit sends.

use std::collections::BTreeSet;

use pabrica_config::{Config, RosterEntry, patch_for_path};
use pabrica_core::{ConfigProblem, IntegrationDraft, Skill, TaskKind, effective_skills};
use serde_json::{Value, json};

/// The sections in the page's left list, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    General,
    Agents,
    Models,
    Usage,
    Repositories,
    Pipelines,
    Notifications,
    Github,
    Ado,
    Gitlab,
    Network,
    Appearance,
    Keyboard,
    Data,
}

impl Section {
    pub const ALL: [Section; 14] = [
        Section::General,
        Section::Agents,
        Section::Models,
        Section::Usage,
        Section::Repositories,
        Section::Pipelines,
        Section::Notifications,
        Section::Github,
        Section::Ado,
        Section::Gitlab,
        Section::Network,
        Section::Appearance,
        Section::Keyboard,
        Section::Data,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Agents => "Agents",
            Section::Models => "Models",
            Section::Usage => "Usage",
            Section::Repositories => "Repositories",
            Section::Pipelines => "Pipelines",
            Section::Notifications => "Notifications",
            Section::Github => "GitHub",
            Section::Ado => "Azure DevOps",
            Section::Gitlab => "GitLab",
            Section::Network => "Network",
            Section::Appearance => "Appearance",
            Section::Keyboard => "Keyboard",
            Section::Data => "Data",
        }
    }

    /// The route name, as in `Route::Settings(Some("agents"))`.
    pub fn slug(self) -> &'static str {
        match self {
            Section::General => "general",
            Section::Agents => "agents",
            Section::Models => "models",
            Section::Usage => "usage",
            Section::Repositories => "repositories",
            Section::Pipelines => "pipelines",
            Section::Notifications => "notifications",
            Section::Github => "github",
            Section::Ado => "ado",
            Section::Gitlab => "gitlab",
            Section::Network => "network",
            Section::Appearance => "appearance",
            Section::Keyboard => "keyboard",
            Section::Data => "data",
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
                "parallel active rows roster model role context compact permission claude chat"
            }
            Section::Models => {
                "model operation fable opus chat research plan develop review test fix"
            }
            Section::Usage => "usage cost tokens spend claude money cache",
            Section::Repositories => "repo path branch isolation worktree clone",
            Section::Pipelines => "pipeline tasks steps row kind feature bug template",
            Section::Notifications => "notification toast alert quiet hours sound channel",
            Section::Github => "github token host user review bot check integration account",
            Section::Ado => "azure devops ado tfs token url project api ca integration account",
            Section::Gitlab => "gitlab token url ca integration account",
            Section::Network => "network proxy http https firewall corporate internet",
            Section::Appearance => {
                "theme dark light colour color system font text size zoom web view link browser"
            }
            Section::Keyboard => "keymap shortcut key binding",
            Section::Data => "folder path cache history retention logs config file",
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
    /// An `http(s)://` URL.
    Url,
    /// A model alias such as `opus`, `fable` or `dynamic`. Any non-blank alias is accepted.
    Model,
    /// A GPUI keystroke such as `ctrl-shift-k`; blank resets to the default.
    Keystroke,
    /// A pipeline as `research, plan, +review` (`+` runs alongside the step before); blank resets.
    Pipeline,
    /// Quiet hours as `22:00-07:00`; blank turns them off.
    QuietHours,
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
        FieldKind::Optional
        | FieldKind::Keystroke
        | FieldKind::Pipeline
        | FieldKind::QuietHours
            if s.is_empty() =>
        {
            Ok(Value::Null)
        }
        FieldKind::Pipeline => parse_pipeline(s),
        FieldKind::List => Ok(json!(
            s.split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
        )),
        FieldKind::QuietHours => parse_quiet_hours(s),
        FieldKind::Optional => Ok(json!(s)),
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
                !key.is_empty()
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

fn parse_pipeline(s: &str) -> Result<Value, String> {
    let mut steps = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (parallel, name) = match part.strip_prefix('+') {
            Some(rest) => (true, rest.trim()),
            None => (false, part),
        };
        let slug = name.to_lowercase().replace([' ', '-'], "_");
        if serde_json::from_value::<TaskKind>(json!(slug)).is_err() {
            return Err(format!("`{name}` is not a task kind."));
        }
        steps.push(if parallel {
            json!({ "kind": slug, "parallel": true })
        } else {
            json!(slug)
        });
    }
    Ok(Value::Array(steps))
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

/// How a pipeline or quiet-hours value reads in its text field; `None` for other values.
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

/// The built-in steps for a row kind, as the pipeline field writes them.
pub fn default_pipeline_text(kind: pabrica_core::RowKind) -> String {
    let steps = pabrica_core::default_pipelines()
        .0
        .remove(&kind)
        .unwrap_or_default();
    list_text(&serde_json::to_value(steps).unwrap_or_default()).unwrap_or_default()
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

/// Model aliases offered in the roster's picker. Any other alias can be typed.
pub const MODEL_CHOICES: [&str; 3] = ["fable", "opus", "dynamic"];

/// A roster entry for "Add agent", named so it does not clash with `taken`.
pub fn new_agent(taken: &[String]) -> Value {
    let name = (1..)
        .map(|n| format!("Agent {n}"))
        .find(|n| !taken.iter().any(|t| t.eq_ignore_ascii_case(n)))
        .unwrap_or_default();
    json!({ "name": name, "skills": ["develop"], "model": "opus", "enabled": true })
}

/// The skills roster entry `index` works with: its list, or what its legacy role implies.
pub fn skills_of(current: &Value, index: usize) -> BTreeSet<Skill> {
    pabrica_config::lookup(current, &format!("agents.roster.{index}"))
        .and_then(|v| serde_json::from_value::<RosterEntry>(v.clone()).ok())
        .map(|e| effective_skills(e.role, &e.skills))
        .unwrap_or_default()
}

/// The `skills` list for entry `index` with `skill` ticked or not. The last skill stays,
/// since an empty list would mean "what the role implies".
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

pub fn toggled_skills(current: &Value, index: usize, skill: Skill, on: bool) -> Value {
    let mut skills = skills_of(current, index);
    if on {
        skills.insert(skill);
    } else if skills.len() > 1 {
        skills.remove(&skill);
    }
    json!(skills)
}

/// Models the Models section offers per operation. Any other alias can be typed.
pub const OPERATION_MODELS: [&str; 2] = ["fable", "opus"];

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
    "app.launch_at_login",
    "app.start_minimised",
    "app.theme",
    "app.theme.light",
    "app.theme.dark",
    "app.default_page",
    "app.keymap_style",
    "orchestrator.auto_start",
    "orchestrator.max_parallel_agents",
    "orchestrator.max_active_rows",
    "agents.roster.*.name",
    "agents.roster.*.skills",
    "agents.roster.*.skills.*",
    "agents.roster.*.model",
    "agents.roster.*.enabled",
    "agents.context.compact_at",
    "agents.context.fresh_at",
    "agents.permission_mode",
    "agents.chat_model",
    "agents.models.**",
    "agents.claude_path",
    "agents.allowed_tools",
    "pipelines.**",
    "notifications.**",
    "repos.*.id",
    "repos.*.path",
    "repos.*.default_branch",
    "repos.*.isolation",
    "repos.*.pool.**",
    "integrations.github.*.id",
    "integrations.github.*.host",
    "integrations.github.*.user",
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
    "appearance.font_size",
    "appearance.font_family",
    "ui.webview",
];

/// Keys deliberately left to the file and the API for now.
#[cfg(test)]
// `agents.roster.*.role` is legacy: the skills checklist replaced it.
pub const NOT_ON_PAGE: &[&str] = &["ui.**", "agents.roster.*.role"];

/// Whether `path` (with `*` indexes) matches a pattern from [`CONTROLLED`] or [`NOT_ON_PAGE`].
#[cfg(test)]
pub fn covered(path: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|p| match p.strip_suffix(".**") {
        Some(prefix) => path == prefix || path.starts_with(&format!("{prefix}.")),
        None => *p == path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_config::{AdoAccount, GithubAccount, GitlabAccount, RepoConfig};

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
    fn the_picker_never_offers_sonnet_or_haiku() {
        assert!(
            MODEL_CHOICES
                .iter()
                .all(|m| !m.contains("sonnet") && !m.contains("haiku"))
        );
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
        assert!(
            OPERATION_MODELS
                .iter()
                .all(|m| !m.contains("sonnet") && !m.contains("haiku"))
        );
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
    }

    #[test]
    fn an_edit_becomes_a_merge_patch() {
        let patch = edit(&current(), "orchestrator.max_parallel_agents", json!(1)).unwrap();
        assert_eq!(patch, json!({"orchestrator": {"max_parallel_agents": 1}}));
    }

    #[test]
    fn a_list_item_edit_replaces_the_whole_list() {
        let patch = edit(&current(), "agents.roster.1.model", json!("dynamic")).unwrap();
        let roster = &patch["agents"]["roster"];
        assert_eq!(roster.as_array().unwrap().len(), 4);
        assert_eq!(roster[1]["model"], "dynamic");
        assert_eq!(roster[0]["model"], "fable");
    }

    #[test]
    fn an_edit_that_breaks_a_config_rule_is_refused() {
        let err = edit(&current(), "agents.roster.1.name", json!("architect")).unwrap_err();
        assert!(err.contains("used twice"), "{err}");
        let err = edit(&current(), "agents.context.compact_at", json!(0.9)).unwrap_err();
        assert!(err.contains("lower than"), "{err}");
        let err = edit(&current(), "agents.roster.0.role", json!("human")).unwrap_err();
        assert!(err.contains("reserved"), "{err}");
        assert!(edit(&current(), "agents.roster.0.role", json!("wizard")).is_err());
    }

    #[test]
    fn problems_match_their_field_or_its_children() {
        let p = |k: &str| ConfigProblem {
            key: Some(k.into()),
            line: None,
            message: "x".into(),
        };
        let problems = [p("agents.roster.10.name"), p("repos.0.path")];
        assert!(problem_for(&problems, "repos.0").is_some());
        assert!(problem_for(&problems, "agents.roster.1").is_none());
        assert!(problem_for(&problems, "agents.roster.10.name").is_some());
    }

    #[test]
    fn adding_and_removing_list_items() {
        let cur = current();
        let names: Vec<String> = ["Architect", "Agent 1"].map(String::from).to_vec();
        let agent = new_agent(&names);
        assert_eq!(agent["name"], "Agent 2");
        assert_eq!(agent["model"], "opus");
        let added = with(&cur, "agents.roster", agent);
        assert_eq!(added.len(), 5);
        let removed = without(&cur, "agents.roster", 0);
        assert_eq!(removed[0]["name"], "Developer");
        let patch = list_patch(&cur, "agents.roster", removed).unwrap();
        assert_eq!(patch["agents"]["roster"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn ticking_a_skill_writes_the_whole_list_and_the_last_one_stays() {
        let mut cur = current();
        // Developer has `skills: [develop]`.
        let skills = toggled_skills(&cur, 1, Skill::Review, true);
        assert_eq!(skills, json!(["develop", "review"]));
        let patch = edit(&cur, "agents.roster.1.skills", skills).unwrap();
        pabrica_config::merge_patch(&mut cur, &patch);
        assert_eq!(skills_of(&cur, 1), [Skill::Develop, Skill::Review].into());
        let config: Config = serde_json::from_value(cur.clone()).unwrap();
        assert_eq!(
            config.agents.roster[1].skills,
            [Skill::Develop, Skill::Review].into()
        );
        assert_eq!(
            toggled_skills(&cur, 1, Skill::Review, false),
            json!(["develop"])
        );
        assert_eq!(toggled_skills(&cur, 0, Skill::Plan, false), json!(["plan"]));
        // An entry with only a legacy role starts from that role's skills.
        cur["agents"]["roster"][0] = json!({ "name": "Old", "role": "tester", "model": "opus" });
        assert_eq!(skills_of(&cur, 0), [Skill::Test, Skill::Validate].into());
        assert_eq!(
            toggled_skills(&cur, 0, Skill::Chore, true),
            json!(["test", "validate", "chore"])
        );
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
    fn pipelines_parse_and_read_back() {
        let v = parse_field(
            FieldKind::Pipeline,
            "research, Plan, develop, +review, human review",
        )
        .unwrap();
        assert_eq!(
            v,
            json!(["research", "plan", "develop", { "kind": "review", "parallel": true }, "human_review"])
        );
        assert_eq!(
            list_text(&v).unwrap(),
            "research, plan, develop, +review, human_review"
        );
        assert_eq!(parse_field(FieldKind::Pipeline, " "), Ok(Value::Null));
        assert!(parse_field(FieldKind::Pipeline, "research, dance").is_err());
        let edited = edit(&current(), "pipelines.bug", v).unwrap();
        assert!(edited.pointer("/pipelines/bug").is_some());
        assert_eq!(
            default_pipeline_text(pabrica_core::RowKind::Bug),
            "investigate, fix, review, test, human_review"
        );
    }

    #[test]
    fn lists_split_on_commas() {
        let v = parse_field(FieldKind::List, " Bash(cargo test *), ,Read ").unwrap();
        assert_eq!(v, json!(["Bash(cargo test *)", "Read"]));
        assert_eq!(list_text(&v).unwrap(), "Bash(cargo test *), Read");
        assert_eq!(parse_field(FieldKind::List, ""), Ok(json!([])));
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
            id: "r".into(),
            path: ".".into(),
            default_branch: Some("main".into()),
            isolation: Default::default(),
            allowed_tools: Vec::new(),
            pool: vec!["C:/clones/1".into()],
        });
        c.integrations.github.push(GithubAccount {
            id: "github:github.com".into(),
            host: "github.com".into(),
            user: Some("me".into()),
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
}
