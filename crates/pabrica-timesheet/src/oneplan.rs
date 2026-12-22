//! OnePlan's timesheet API, ported from timesheet-generator's `oneplanApi.ts` and the plan half
//! of its `autofillService.ts` and `taskSyncService.ts`. Pure: the calls run inside the signed-in
//! OnePlan page (see `script.rs`), and this module reads their answers and plans the writes.

use std::collections::BTreeMap;

use indexmap::IndexMap;
use jiff::civil::Date;
use serde::Deserialize;
use serde_json::Value;

use crate::input::add_days;
use crate::{ConfigFile, TaskConfig};

/// The OnePlan site the Timesheet page opens.
pub const ONEPLAN_URL: &str = "https://au.oneplan.ai/";

/// Whether `host` is a OnePlan site, so its pages may answer a OnePlan script.
pub fn is_oneplan_host(host: &str) -> bool {
    host == "oneplan.ai" || host.ends_with(".oneplan.ai")
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Period {
    pub period_id: String,
    pub period_start: String,
    pub period_end: String,
    /// 1 marks the active period.
    #[serde(default)]
    pub current_period: i64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Class {
    pub class_id: String,
    #[serde(default)]
    pub class_name: String,
}

/// `GET /api/ts/initial`, cut to what the page needs.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Initial {
    #[serde(default)]
    pub classes: Vec<Class>,
    pub periods: Vec<Period>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Line {
    #[serde(default)]
    pub timesheet_line_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub time_off: bool,
    /// JSON inside a string; holds the task's `EndDate`.
    #[serde(default)]
    pub task: Option<String>,
}

/// `GET /api/ts/Timesheet/Lines`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Lines {
    #[serde(default)]
    pub timesheet_id: String,
    pub data: Vec<Line>,
}

/// What the read script brings back: the bootstrap and each period's lines for the week.
#[derive(Clone, Debug, PartialEq)]
pub struct OnePlanWeek {
    pub initial: Initial,
    pub lines: BTreeMap<String, Lines>,
}

/// Reads the read script's result: `{ initial, lines: { <periodId>: <lines> } }`.
pub fn parse_week(result: &Value) -> Result<OnePlanWeek, String> {
    let initial: Initial =
        serde_json::from_value(result.get("initial").cloned().unwrap_or_default())
            .map_err(|e| format!("OnePlan's /api/ts/initial was not understood: {e}"))?;
    let mut lines = BTreeMap::new();
    if let Some(Value::Object(m)) = result.get("lines") {
        for (id, v) in m {
            let l: Lines = serde_json::from_value(v.clone())
                .map_err(|e| format!("OnePlan's lines for period {id} were not understood: {e}"))?;
            lines.insert(id.clone(), l);
        }
    }
    Ok(OnePlanWeek { initial, lines })
}

fn date_only(iso: &str) -> &str {
    iso.get(..10).unwrap_or(iso)
}

pub fn current_period(periods: &[Period]) -> Option<&Period> {
    periods.iter().find(|p| p.current_period == 1)
}

/// The period holding `date`, both ends inclusive. Periods run Sunday to Saturday and may have gaps.
pub fn period_for_date(periods: &[Period], date: Date) -> Option<&Period> {
    let d = date.to_string();
    periods.iter().find(|p| {
        d.as_str() >= date_only(&p.period_start) && d.as_str() <= date_only(&p.period_end)
    })
}

/// The week's dates by the period holding them, in order; dates in no period come back apart.
pub fn group_dates_by_period(
    periods: &[Period],
    dates: &[Date],
) -> (Vec<(Period, Vec<Date>)>, Vec<Date>) {
    let mut groups: Vec<(Period, Vec<Date>)> = Vec::new();
    let mut unmatched = Vec::new();
    for &d in dates {
        match period_for_date(periods, d) {
            Some(p) => match groups.iter_mut().find(|(g, _)| g.period_id == p.period_id) {
                Some((_, ds)) => ds.push(d),
                None => groups.push((p.clone(), vec![d])),
            },
            None => unmatched.push(d),
        }
    }
    (groups, unmatched)
}

/// Monday to Sunday: the clearing sweep reaches the weekend so stale hours do not survive.
pub fn full_week(monday: Date) -> Vec<Date> {
    (0..7).map(|i| add_days(monday, i)).collect()
}

/// The task's due date from the `Task` blob, if it has a readable one.
pub fn task_due_date(line: &Line) -> Option<String> {
    let v: Value = serde_json::from_str(line.task.as_deref()?).ok()?;
    let end = v.get("EndDate")?.as_str()?;
    let d = end.get(..10)?;
    d.parse::<Date>().ok().map(|_| d.to_owned())
}

/// A time-off line is never past due; an unknown due date never is either.
pub fn is_past_due(line: &Line, today: Date) -> bool {
    !line.time_off && task_due_date(line).is_some_and(|d| d < today.to_string())
}

/// A line the week can write to: named, with an id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebTask {
    pub name: String,
    pub line_id: String,
}

/// Every named line, past due or not: the clearing sweep needs them all.
pub fn all_named_lines(lines: &[Line]) -> Vec<WebTask> {
    lines
        .iter()
        .filter(|l| !l.name.trim().is_empty() && !l.timesheet_line_id.is_empty())
        .map(|l| WebTask {
            name: l.name.trim().to_owned(),
            line_id: l.timesheet_line_id.clone(),
        })
        .collect()
}

/// The lines hours may go to, and the past-due ones left out as `(name, due date)`.
pub fn lines_to_tasks(lines: &[Line], today: Date) -> (Vec<WebTask>, Vec<(String, String)>) {
    let mut tasks = Vec::new();
    let mut excluded = Vec::new();
    for l in lines {
        let name = l.name.trim();
        if name.is_empty() || l.timesheet_line_id.is_empty() {
            continue;
        }
        if is_past_due(l, today) {
            excluded.push((name.to_owned(), task_due_date(l).unwrap_or_default()));
            continue;
        }
        tasks.push(WebTask {
            name: name.to_owned(),
            line_id: l.timesheet_line_id.clone(),
        });
    }
    (tasks, excluded)
}

/// The class that keys `Hours` on save: "Regular", else the first.
pub fn regular_class_id(initial: &Initial) -> Option<&str> {
    initial
        .classes
        .iter()
        .find(|c| c.class_name.eq_ignore_ascii_case("regular"))
        .or_else(|| initial.classes.first())
        .map(|c| c.class_id.as_str())
}

/// Hours as OnePlan stores them: a decimal string, or `None` to clear the cell.
pub fn hours_value(hours: f64) -> Option<String> {
    (hours > 0.0).then(|| format!("{hours:.2}"))
}

/// One cell to write; `hours` of 0 clears it.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub line_id: String,
    pub date: Date,
    pub hours: f64,
    pub task_name: String,
}

impl Cell {
    /// The body of `POST /api/ts/timesheet/lines`.
    pub fn body(&self, class_id: &str) -> Value {
        serde_json::json!({
            "TimesheetLineId": self.line_id,
            "PostDate": self.date.to_string(),
            "Hours": { class_id: hours_value(self.hours) },
            "UserId": null,
            "Fields": {},
            "Notes": "",
        })
    }
}

/// Every write a fill makes: clear the whole week first, then write the hours.
#[derive(Clone, Debug, PartialEq)]
pub struct FillPlan {
    pub class_id: String,
    pub clears: Vec<Cell>,
    pub fills: Vec<Cell>,
    /// Task names with hours that no OnePlan line matched.
    pub missing: Vec<String>,
    /// Week dates no OnePlan period covers.
    pub skipped: Vec<Date>,
    /// Task names to tick for submission once saved.
    pub tick: Vec<String>,
}

/// Plans a fill of `hours` (task name, then date) for the week of `monday`. Lines `ignored` names
/// are left as they are: neither cleared nor filled.
pub fn plan_fill(
    week: &OnePlanWeek,
    monday: Date,
    hours: &BTreeMap<String, BTreeMap<Date, f64>>,
    today: Date,
    ignored: impl Fn(&str) -> bool,
) -> Result<FillPlan, String> {
    let class_id = regular_class_id(&week.initial)
        .ok_or("OnePlan returned no time class to book hours against.")?
        .to_owned();
    let (groups, skipped) = group_dates_by_period(&week.initial.periods, &full_week(monday));
    if groups.is_empty() {
        return Err("No OnePlan period covers this week.".into());
    }
    let (mut clears, mut fills) = (Vec::new(), Vec::new());
    let mut matched = std::collections::BTreeSet::new();
    for (period, dates) in &groups {
        let lines = week.lines.get(&period.period_id).ok_or_else(|| {
            format!(
                "Could not read OnePlan lines for the period starting {}.",
                date_only(&period.period_start)
            )
        })?;
        let (fillable, _) = lines_to_tasks(&lines.data, today);
        for line in all_named_lines(&lines.data) {
            if ignored(&line.name) {
                continue;
            }
            let can_fill = fillable.iter().any(|t| t.line_id == line.line_id);
            for &date in dates {
                clears.push(Cell {
                    line_id: line.line_id.clone(),
                    date,
                    hours: 0.0,
                    task_name: line.name.clone(),
                });
                let h = hours
                    .get(&line.name)
                    .and_then(|d| d.get(&date))
                    .copied()
                    .unwrap_or(0.0);
                if can_fill && h > 0.0 {
                    matched.insert(line.name.clone());
                    fills.push(Cell {
                        line_id: line.line_id.clone(),
                        date,
                        hours: h,
                        task_name: line.name.clone(),
                    });
                }
            }
        }
    }
    let wanted: Vec<&String> = hours
        .iter()
        .filter(|(_, d)| d.values().any(|h| *h > 0.0))
        .map(|(n, _)| n)
        .collect();
    if fills.is_empty() {
        let names: Vec<&str> = wanted.iter().map(|s| s.as_str()).collect();
        return Err(format!(
            "Nothing to fill: no OnePlan line matched a task with hours, so nothing was written. Tasks: {}.",
            if names.is_empty() {
                "(none)".to_owned()
            } else {
                names.join(", ")
            }
        ));
    }
    let missing = wanted
        .into_iter()
        .filter(|n| !matched.contains(*n))
        .cloned()
        .collect();
    Ok(FillPlan {
        class_id,
        clears,
        tick: matched.into_iter().collect(),
        fills,
        missing,
        skipped,
    })
}

/// What a task sync changed, for the page to say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyncResult {
    pub added: Vec<String>,
    pub unchanged: Vec<String>,
    /// Config tasks OnePlan no longer has, as `(id, name, rules pointing at it)`.
    pub removable: Vec<(String, String, usize)>,
    /// Past-due lines left out, as `(name, due date)`.
    pub excluded: Vec<(String, String)>,
}

/// `Training & Development` becomes `training_and_development`.
pub fn slugify(name: &str) -> String {
    let lower = name.to_lowercase().replace('&', "and");
    let mut out = String::new();
    for c in lower.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_owned()
}

/// Adds OnePlan's tasks to the config and puts its tasks in OnePlan's order, unless the user set
/// their own; then new ones go last. Tasks OnePlan
/// lacks are reported, never removed here; reserved ones are never reported. Ignored tasks are
/// not added.
pub fn merge_tasks(file: &mut ConfigFile, web: &[WebTask]) -> SyncResult {
    let norm = |s: &str| s.trim().to_lowercase();
    let mut by_name: BTreeMap<String, String> = file
        .tasks
        .iter()
        .map(|(id, t)| (norm(&t.name), id.clone()))
        .collect();
    let mut result = SyncResult::default();
    for t in web {
        if file.ignores(&t.name) {
            continue;
        }
        if by_name.contains_key(&norm(&t.name)) {
            result.unchanged.push(t.name.clone());
            continue;
        }
        let base = match slugify(&t.name) {
            s if s.is_empty() => "task".to_owned(),
            s => s,
        };
        let mut id = base.clone();
        let mut n = 2;
        while file.tasks.contains_key(&id) {
            id = format!("{base}_{n}");
            n += 1;
        }
        file.tasks.insert(
            id.clone(),
            TaskConfig {
                name: t.name.clone(),
                residual_fill: false,
                is_public_holiday: false,
                whole_day: false,
                min_daily_hours: None,
            },
        );
        result.added.push(t.name.clone());
        by_name.insert(norm(&t.name), id);
    }
    let web_names: Vec<String> = web.iter().map(|t| norm(&t.name)).collect();
    for (id, t) in &file.tasks {
        if t.residual_fill || t.is_public_holiday || web_names.contains(&norm(&t.name)) {
            continue;
        }
        let rules = file
            .events
            .iter()
            .filter(|r| r.task.as_deref() == Some(id))
            .count();
        result.removable.push((id.clone(), t.name.clone(), rules));
    }
    if file.custom_order {
        return result;
    }
    let mut ordered: IndexMap<String, TaskConfig> = IndexMap::new();
    for name in &web_names {
        if let Some(id) = by_name.get(name)
            && let Some(t) = file.tasks.get(id)
        {
            ordered.insert(id.clone(), t.clone());
        }
    }
    for (id, t) in &file.tasks {
        if !ordered.contains_key(id) {
            ordered.insert(id.clone(), t.clone());
        }
    }
    file.tasks = ordered;
    result
}

/// Removes a task and its rules, or points the rules at `migrate_to`. Reserved tasks stay.
/// Returns how many rules were dropped.
pub fn remove_task(file: &mut ConfigFile, id: &str, migrate_to: Option<&str>) -> usize {
    if file
        .tasks
        .get(id)
        .is_none_or(|t| t.residual_fill || t.is_public_holiday)
    {
        return 0;
    }
    let target = migrate_to.filter(|t| *t != id && file.tasks.contains_key(*t));
    let before = file.events.len();
    file.events.retain_mut(|r| {
        if r.task.as_deref() != Some(id) {
            return true;
        }
        match target {
            Some(t) => {
                r.task = Some(t.to_owned());
                true
            }
            None => false,
        }
    });
    file.tasks.shift_remove(id);
    before - file.events.len()
}

#[cfg(test)]
#[path = "oneplan_tests.rs"]
mod tests;
