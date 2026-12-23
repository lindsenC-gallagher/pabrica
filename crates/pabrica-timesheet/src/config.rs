//! The timesheet config: tasks and the rules that match calendar events to them. The YAML format
//! grew out of timesheet-generator's `config.yml`, so that app's file still reads.

use indexmap::IndexMap;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::TimesheetError;

/// One OnePlan task line. `name` must match the timesheet line exactly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskConfig {
    pub name: String,
    /// Gets each weekday's leftover hours, up to 8. Exactly one task has it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub residual_fill: bool,
    /// Gets a whole 8h day on a public holiday. Exactly one task has it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_public_holiday: bool,
    /// Can be picked for a whole day (Leave, Sick Leave).
    #[serde(default, skip_serializing_if = "is_false")]
    pub whole_day: bool,
    /// Hours each workday gets at least, topped up when events fall short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_daily_hours: Option<f64>,
}

fn is_false(b: &bool) -> bool {
    !b
}

/// How a rule tests an event's subject. All three ignore case. On disk: `{ type: contains, value: lunch }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "lowercase")]
pub enum MatchRule {
    Exact(String),
    Contains(String),
    /// A leading `(?i)` is allowed, as the old app wrote it.
    Regex(String),
}

impl MatchRule {
    fn value(&self) -> &str {
        match self {
            MatchRule::Exact(v) | MatchRule::Contains(v) | MatchRule::Regex(v) => v,
        }
    }
}

/// One event rule as written: a match, then either a task id or `ignore: true`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventRule {
    #[serde(rename = "match")]
    pub matcher: MatchRule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore: bool,
}

/// The file as written.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConfigFile {
    pub version: u32,
    pub timezone: String,
    pub tasks: IndexMap<String, TaskConfig>,
    #[serde(default)]
    pub events: Vec<EventRule>,
    /// OnePlan task names that matching, syncing and filling skip.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore_tasks: Vec<String>,
    /// The user has moved tasks, so a sync keeps their order.
    #[serde(default, skip_serializing_if = "is_false")]
    pub custom_order: bool,
    /// A folder of weekly Outlook exports to pick from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json_input_dir: Option<String>,
}

/// A rule ready to test: the task it gives, or `None` for an ignore rule.
#[derive(Clone, Debug)]
pub struct Rule {
    pub matcher: MatchRule,
    pub task: Option<String>,
    pub(crate) regex: Option<Regex>,
}

/// A checked config, with the special tasks found.
#[derive(Clone, Debug)]
pub struct Config {
    pub file: ConfigFile,
    pub timezone: jiff::tz::TimeZone,
    pub rules: Vec<Rule>,
    pub residual_task: String,
    pub holiday_task: String,
    /// The holiday task and every `whole_day` task, in file order.
    pub whole_day_tasks: Vec<String>,
}

impl Config {
    pub fn task(&self, id: &str) -> Option<&TaskConfig> {
        self.file.tasks.get(id)
    }

    /// Whether `ignore_tasks` names task `id`.
    pub fn ignores(&self, id: &str) -> bool {
        self.task(id).is_some_and(|t| self.file.ignores(&t.name))
    }

    /// The tasks in use, in file order.
    pub fn active_tasks(&self) -> impl Iterator<Item = (&String, &TaskConfig)> {
        self.file
            .tasks
            .iter()
            .filter(|(_, t)| !self.file.ignores(&t.name))
    }

    /// The file to write back; the derived fields are left out.
    pub fn to_yaml(&self) -> Result<String, TimesheetError> {
        self.file.to_yaml()
    }
}

impl ConfigFile {
    /// Equal, the order of the tasks included.
    pub fn same(&self, other: &ConfigFile) -> bool {
        self == other && self.same_tasks(other)
    }

    pub(crate) fn same_tasks(&self, other: &ConfigFile) -> bool {
        self.tasks.iter().eq(other.tasks.iter())
    }

    /// Whether `ignore_tasks` holds this OnePlan name, whatever its case.
    pub fn ignores(&self, name: &str) -> bool {
        let name = name.trim().to_lowercase();
        self.ignore_tasks
            .iter()
            .any(|n| n.trim().to_lowercase() == name)
    }

    /// Moves task `id` past the next task in use, down or up. False at either end.
    pub fn move_task(&mut self, id: &str, down: bool) -> bool {
        let Some(from) = self.tasks.get_index_of(id) else {
            return false;
        };
        let used =
            |i: &usize| (self.tasks.get_index(*i)).is_some_and(|(_, t)| !self.ignores(&t.name));
        let to = if down {
            (from + 1..self.tasks.len()).find(used)
        } else {
            (0..from).rev().find(used)
        };
        let Some(to) = to else { return false };
        self.tasks.move_index(from, to);
        self.custom_order = true;
        true
    }

    /// Ignores a task by name, or stops ignoring it. Returns whether it is ignored now.
    pub fn toggle_ignored(&mut self, name: &str) -> bool {
        if !self.ignores(name) {
            self.ignore_tasks.push(name.trim().to_owned());
            return true;
        }
        let name = name.trim().to_lowercase();
        self.ignore_tasks
            .retain(|n| n.trim().to_lowercase() != name);
        false
    }

    pub fn to_yaml(&self) -> Result<String, TimesheetError> {
        serde_saphyr::to_string(self).map_err(|e| TimesheetError::Config(e.to_string()))
    }
}

/// The config a first run writes: the flagged tasks a OnePlan sync cannot infer.
pub const DEFAULT_CONFIG_YAML: &str = "version: 1
timezone: Pacific/Auckland

tasks:
  labour:
    name: Labour
    residual_fill: true
  general_admin:
    name: General Admin
    min_daily_hours: 0.75
  statutory_holiday:
    name: Statutory Holiday
    is_public_holiday: true
  leave:
    name: Leave
    whole_day: true
  sick_leave:
    name: Sick Leave
    whole_day: true

events: []
";

/// Reads and checks a config. `file_name` leads every error, as in `config.yml: ...`.
pub fn parse_config(yaml: &str, file_name: &str) -> Result<Config, TimesheetError> {
    let err = |m: String| TimesheetError::Config(format!("{file_name}: {m}"));
    let file: ConfigFile =
        serde_saphyr::from_str(yaml).map_err(|e| err(format!("YAML parse error: {e}")))?;
    check(file).map_err(err)
}

fn check(file: ConfigFile) -> Result<Config, String> {
    if file.version != 1 {
        return Err(format!("version: must be 1, not {}", file.version));
    }
    let timezone = jiff::tz::TimeZone::get(file.timezone.trim())
        .map_err(|_| format!("timezone: unknown time zone \"{}\"", file.timezone))?;
    for (id, t) in &file.tasks {
        if t.name.trim().is_empty() {
            return Err(format!("tasks.{id}.name: must not be empty"));
        }
        if let Some(h) = t.min_daily_hours
            && !(h > 0.0 && h <= 8.0)
        {
            return Err(format!(
                "tasks.{id}.min_daily_hours: must be above 0 and at most 8"
            ));
        }
    }
    if file
        .json_input_dir
        .as_deref()
        .is_some_and(|d| d.trim().is_empty())
    {
        return Err("json_input_dir: must not be empty".into());
    }
    let only = |flag: fn(&TaskConfig) -> bool, what: &str| {
        let ids: Vec<&String> = file
            .tasks
            .iter()
            .filter(|(_, t)| flag(t))
            .map(|(id, _)| id)
            .collect();
        match ids.as_slice() {
            [one] => Ok((*one).clone()),
            _ => Err(format!(
                "tasks must have exactly one {what}: true (found {})",
                ids.len()
            )),
        }
    };
    let residual_task = only(|t| t.residual_fill, "residual_fill")?;
    let holiday_task = only(|t| t.is_public_holiday, "is_public_holiday")?;
    for id in [&residual_task, &holiday_task] {
        let name = &file.tasks[id].name;
        if file.ignores(name) {
            return Err(format!(
                "ignore_tasks: \"{name}\" fills the day or marks holidays, so it cannot be ignored"
            ));
        }
    }
    let whole_day_tasks = file
        .tasks
        .iter()
        .filter(|(_, t)| (t.is_public_holiday || t.whole_day) && !file.ignores(&t.name))
        .map(|(id, _)| id.clone())
        .collect();
    let mut rules = Vec::with_capacity(file.events.len());
    for (i, r) in file.events.iter().enumerate() {
        if r.matcher.value().trim().is_empty() {
            return Err(format!("events[{i}]: match value must not be empty"));
        }
        match (&r.task, r.ignore) {
            (Some(_), true) => return Err(format!("events[{i}]: cannot set both task and ignore")),
            (None, false) => return Err(format!("events[{i}]: must set either task or ignore")),
            (Some(t), false) if !file.tasks.contains_key(t) => {
                return Err(format!("events[{i}]: task \"{t}\" does not exist in tasks"));
            }
            _ => {}
        }
        let regex = match &r.matcher {
            MatchRule::Regex(v) => Some(
                RegexBuilder::new(v.strip_prefix("(?i)").unwrap_or(v))
                    .case_insensitive(true)
                    .build()
                    .map_err(|_| format!("events[{i}]: invalid regex \"{v}\""))?,
            ),
            _ => None,
        };
        rules.push(Rule {
            matcher: r.matcher.clone(),
            task: r.task.clone(),
            regex,
        });
    }
    Ok(Config {
        file,
        timezone,
        rules,
        residual_task,
        holiday_task,
        whole_day_tasks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = "version: 1
timezone: Pacific/Auckland
tasks:
  labour: { name: Labour, residual_fill: true }
  admin: { name: General Admin, min_daily_hours: 0.5 }
  leave: { name: Leave, whole_day: true }
  holiday: { name: Statutory Holiday, is_public_holiday: true }
events:
  - match: { type: contains, value: lunch }
    ignore: true
  - match: { type: regex, value: \"(?i)^stand ?up\" }
    task: admin
";

    fn fails(yaml: &str) -> String {
        parse_config(yaml, "config.yml").unwrap_err().to_string()
    }

    #[test]
    fn a_valid_config_finds_its_special_tasks_in_file_order() {
        let c = parse_config(VALID, "config.yml").unwrap();
        assert_eq!(c.residual_task, "labour");
        assert_eq!(c.holiday_task, "holiday");
        assert_eq!(c.whole_day_tasks, ["leave", "holiday"]);
        let ids: Vec<&String> = c.file.tasks.keys().collect();
        assert_eq!(ids, ["labour", "admin", "leave", "holiday"]);
        assert_eq!(c.rules.len(), 2);
        assert_eq!(c.rules[0].task, None);
        assert_eq!(c.task("admin").unwrap().min_daily_hours, Some(0.5));
    }

    #[test]
    fn the_default_config_is_valid_and_events_may_be_left_out() {
        let c = parse_config(DEFAULT_CONFIG_YAML, "config.yml").unwrap();
        assert_eq!(c.residual_task, "labour");
        assert_eq!(c.holiday_task, "statutory_holiday");
        assert_eq!(
            c.whole_day_tasks,
            ["statutory_holiday", "leave", "sick_leave"]
        );
        assert!(c.rules.is_empty());
        let no_events = "version: 1\ntimezone: UTC\ntasks:\n  l: { name: L, residual_fill: true }\n  h: { name: H, is_public_holiday: true }\n";
        assert!(parse_config(no_events, "c.yml").unwrap().rules.is_empty());
    }

    #[test]
    fn a_save_round_trip_keeps_everything_but_the_derived_fields() {
        let c = parse_config(VALID, "config.yml").unwrap();
        let yaml = c.to_yaml().unwrap();
        assert!(!yaml.contains("whole_day_tasks") && !yaml.contains("residual_task"));
        let back = parse_config(&yaml, "config.yml").unwrap();
        assert_eq!(back.file, c.file);
    }

    #[test]
    fn bad_configs_say_what_is_wrong() {
        let tasks = "tasks:\n  l: { name: L, residual_fill: true }\n  h: { name: H, is_public_holiday: true }\n";
        let head = "version: 1\ntimezone: Pacific/Auckland\n";
        for (yaml, want) in [
            ("version: [", "YAML parse error"),
            (
                &format!("version: 2\ntimezone: UTC\n{tasks}") as &str,
                "version",
            ),
            ("version: 1\ntimezone: UTC\n", "tasks"),
            (
                &format!("version: 1\ntimezone: Mars/Base\n{tasks}"),
                "unknown time zone",
            ),
            (
                &format!("{head}tasks:\n  h: {{ name: H, is_public_holiday: true }}\n"),
                "exactly one residual_fill: true (found 0)",
            ),
            (
                &format!("{head}{tasks}  m: {{ name: M, residual_fill: true }}\n"),
                "exactly one residual_fill: true (found 2)",
            ),
            (
                &format!("{head}tasks:\n  l: {{ name: L, residual_fill: true }}\n"),
                "exactly one is_public_holiday: true (found 0)",
            ),
            (
                &format!(
                    "{head}{tasks}events:\n  - match: {{ type: exact, value: x }}\n    task: nope\n"
                ),
                "task \"nope\" does not exist",
            ),
            (
                &format!(
                    "{head}{tasks}events:\n  - match: {{ type: exact, value: x }}\n    task: l\n    ignore: true\n"
                ),
                "cannot set both task and ignore",
            ),
            (
                &format!("{head}{tasks}events:\n  - match: {{ type: exact, value: x }}\n"),
                "must set either task or ignore",
            ),
            (
                &format!(
                    "{head}{tasks}events:\n  - match: {{ type: regex, value: \"(\" }}\n    ignore: true\n"
                ),
                "invalid regex",
            ),
            (
                &format!(
                    "{head}{tasks}events:\n  - match: {{ type: fuzzy, value: x }}\n    ignore: true\n"
                ),
                "YAML parse error",
            ),
            (
                &format!("{head}{tasks}ignore_tasks: [\" l \"]\n"),
                "ignore_tasks",
            ),
            (
                &format!("{head}{tasks}json_input_dir: \"\"\n"),
                "json_input_dir",
            ),
            (
                &format!("{head}{tasks}  a: {{ name: A, min_daily_hours: 9 }}\n"),
                "min_daily_hours",
            ),
        ] {
            let e = fails(yaml);
            assert!(e.starts_with("config.yml: "), "{e}");
            assert!(e.contains(want), "{yaml:?} gave {e}");
        }
    }

    #[test]
    fn ignored_tasks_toggle_by_name_and_are_kept() {
        let mut file = parse_config(VALID, "config.yml").unwrap().file;
        assert!(file.toggle_ignored("Leave"));
        let c = parse_config(&file.to_yaml().unwrap(), "config.yml").unwrap();
        assert!(c.ignores("leave") && !c.ignores("admin"));
        assert_eq!(c.whole_day_tasks, ["holiday"]);
        let ids: Vec<&String> = c.active_tasks().map(|(id, _)| id).collect();
        assert_eq!(ids, ["labour", "admin", "holiday"]);
        assert!(!file.toggle_ignored(" LEAVE "));
        assert!(!file.to_yaml().unwrap().contains("ignore_tasks"));
    }

    #[test]
    fn a_moved_task_keeps_its_place_on_disk_and_steps_over_ignored_ones() {
        let mut file = parse_config(VALID, "config.yml").unwrap().file;
        assert!(!file.move_task("labour", false), "already first");
        assert!(!file.move_task("nope", true));
        assert!(!file.custom_order);
        file.toggle_ignored("Leave");
        assert!(file.move_task("admin", true));
        let c = parse_config(&file.to_yaml().unwrap(), "config.yml").unwrap();
        assert!(c.file.custom_order);
        let ids: Vec<&String> = c.active_tasks().map(|(id, _)| id).collect();
        assert_eq!(ids, ["labour", "holiday", "admin"]);
        assert!(!file.move_task("admin", true), "now last");
        assert!(file.move_task("admin", false));
        let ids: Vec<&String> = file.tasks.keys().collect();
        assert_eq!(ids, ["labour", "leave", "admin", "holiday"]);
    }

    #[test]
    fn json_input_dir_is_kept() {
        let yaml = format!("{VALID}json_input_dir: outlook-exports\n");
        let c = parse_config(&yaml, "config.yml").unwrap();
        assert_eq!(c.file.json_input_dir.as_deref(), Some("outlook-exports"));
        assert!(c.to_yaml().unwrap().contains("outlook-exports"));
    }
}
