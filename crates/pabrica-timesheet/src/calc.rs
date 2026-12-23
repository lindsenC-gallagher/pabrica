//! The week's hours: each weekday's items, filled to 8 hours, and the task-by-day matrix that
//! is typed into OnePlan.

use std::collections::BTreeMap;

use jiff::civil::Date;

use crate::input::{add_days, is_weekend, monday_of};
use crate::{Config, Match, MatchedEvent};

/// Hours a weekday should add up to.
pub const DAY_TARGET: f64 = 8.0;
/// Hours a week should add up to.
pub const WEEK_TARGET: f64 = 40.0;

/// Hours added by hand on the matrix, by task id and date. Rounded up to 0.25h.
pub type ManualEntries = BTreeMap<(String, Date), f64>;
/// Weekdays given wholly to one task (holiday, leave), by date.
pub type DayTypes = BTreeMap<Date, String>;

/// One line of a day's breakdown.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub subject: String,
    pub task: String,
    pub task_name: String,
    pub hours: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Day {
    pub date: Date,
    /// "Mon".
    pub label: &'static str,
    pub items: Vec<Item>,
    /// Hours the residual task gets to reach 8.
    pub residual_hours: f64,
    pub total_hours: f64,
    /// The items alone come to more than 8 hours.
    pub over_target: bool,
}

/// One task's hours per weekday, as OnePlan wants them.
#[derive(Clone, Debug, PartialEq)]
pub struct MatrixRow {
    pub task: String,
    pub task_name: String,
    /// Only days with hours.
    pub hours: BTreeMap<Date, f64>,
    pub total_hours: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    /// Monday to Friday.
    pub week: [Date; 5],
    pub days: Vec<Day>,
    /// Every task in use, in config order.
    pub matrix: Vec<MatrixRow>,
    pub total_hours: f64,
    pub warnings: Vec<String>,
}

/// "8h", "1.5h", "0.25h"; empty for zero.
pub fn format_hours(hours: f64) -> String {
    if hours == 0.0 {
        return String::new();
    }
    let s = format!("{hours:.2}");
    format!("{}h", s.trim_end_matches('0').trim_end_matches('.'))
}

fn round_up_quarter(hours: f64) -> f64 {
    (hours / 0.25).ceil() * 0.25
}

fn label(d: Date) -> &'static str {
    use jiff::civil::Weekday::*;
    match d.weekday() {
        Monday => "Mon",
        Tuesday => "Tue",
        Wednesday => "Wed",
        Thursday => "Thu",
        Friday => "Fri",
        Saturday => "Sat",
        Sunday => "Sun",
    }
}

/// The week's summary. The week is the one holding the first weekday event, else the first
/// manual entry or whole day, else `today`.
pub fn summarise(
    events: &[MatchedEvent],
    config: &Config,
    manual: &ManualEntries,
    day_types: &DayTypes,
    today: Date,
) -> Summary {
    let name = |task: &str| {
        config
            .task(task)
            .map_or_else(|| task.to_owned(), |t| t.name.clone())
    };
    let item = |subject: String, task: &str, hours: f64| Item {
        subject,
        task: task.to_owned(),
        task_name: name(task),
        hours,
    };
    let (residual, holiday) = (config.residual_task.as_str(), config.holiday_task.as_str());
    let mut warnings = Vec::new();

    let anchor = events
        .iter()
        .map(|e| e.event.date)
        .find(|d| !is_weekend(*d))
        .or_else(|| {
            manual
                .iter()
                .find(|((_, d), h)| **h > 0.0 && !is_weekend(*d))
                .map(|((_, d), _)| *d)
        })
        .or_else(|| day_types.keys().copied().find(|d| !is_weekend(*d)))
        .unwrap_or(today);
    let monday = monday_of(anchor);
    let week = [0, 1, 2, 3, 4].map(|i| add_days(monday, i));

    let weekend = events
        .iter()
        .filter(|e| is_weekend(e.event.date))
        .filter(|e| !matches!(&e.matched, Match::Task { task, .. } if task == holiday))
        .count();
    if weekend > 0 {
        warnings.push(format!("{weekend} weekend event(s) excluded from totals"));
    }

    let days: Vec<Day> = week
        .iter()
        .map(|&date| {
            let whole = |items: Vec<Item>| Day {
                date,
                label: label(date),
                items,
                residual_hours: 0.0,
                total_hours: DAY_TARGET,
                over_target: false,
            };
            // A whole day suppresses events, minimums, manual hours and the residual fill.
            if let Some(task) = day_types.get(&date)
                && (config.task(task)).is_none_or(|t| t.whole_day || t.is_public_holiday)
            {
                // Still whole: normal hours would land on top of the leave already in OnePlan.
                let why = match config.task(task) {
                    None => Some("not in the rules"),
                    Some(_) => config.ignores(task).then_some("ignored"),
                };
                if let Some(why) = why {
                    warnings.push(format!(
                        "{}: {} is {why}, so a fill puts no hours on this day",
                        label(date),
                        name(task)
                    ));
                }
                return whole(vec![item(
                    format!("{} (whole day)", name(task)),
                    task,
                    DAY_TARGET,
                )]);
            }
            let mut items: Vec<Item> = events
                .iter()
                .filter(|e| e.event.date == date)
                .filter_map(|e| match &e.matched {
                    Match::Task { task, .. } => Some(item(
                        e.event.subject.clone(),
                        task,
                        round_up_quarter(e.event.hours()),
                    )),
                    _ => None,
                })
                .collect();
            let holiday_day = items.iter().any(|i| i.task == holiday);
            if holiday_day {
                // A public holiday is always one 8h block, whatever the event's length.
                items.retain(|i| i.task != holiday);
                items.push(item(
                    format!("{} (whole day)", name(holiday)),
                    holiday,
                    DAY_TARGET,
                ));
            } else {
                for (id, task) in config.active_tasks() {
                    let Some(min) = task.min_daily_hours else {
                        continue;
                    };
                    if id == residual || id == holiday {
                        continue;
                    }
                    let have: f64 = items
                        .iter()
                        .filter(|i| &i.task == id)
                        .map(|i| i.hours)
                        .sum();
                    let top_up = round_up_quarter(min - have);
                    if have < min && top_up > 0.0 {
                        items.push(item(format!("{} (minimum)", task.name), id, top_up));
                    }
                }
                for ((id, d), hours) in manual {
                    if *d != date || *hours <= 0.0 || id == residual || id == holiday {
                        continue;
                    }
                    if let Some(task) = config.task(id).filter(|_| !config.ignores(id)) {
                        items.push(item(
                            format!("{} (manual)", task.name),
                            id,
                            round_up_quarter(*hours),
                        ));
                    }
                }
            }
            let worked: f64 = items
                .iter()
                .filter(|i| i.task != residual)
                .map(|i| i.hours)
                .sum();
            let residual_hours = (DAY_TARGET - worked).max(0.0);
            let over_target = worked > DAY_TARGET;
            if over_target {
                warnings.push(format!(
                    "{}: {} exceeds 8h target",
                    label(date),
                    format_hours(worked)
                ));
            }
            Day {
                date,
                label: label(date),
                items,
                residual_hours,
                total_hours: worked + residual_hours,
                over_target,
            }
        })
        .collect();

    let matrix = config
        .active_tasks()
        .map(|(id, task)| {
            let hours: BTreeMap<Date, f64> = days
                .iter()
                .filter_map(|d| {
                    let h = if id == residual {
                        d.residual_hours
                    } else {
                        d.items
                            .iter()
                            .filter(|i| &i.task == id)
                            .map(|i| i.hours)
                            .sum()
                    };
                    (h > 0.0).then_some((d.date, h))
                })
                .collect();
            MatrixRow {
                task: id.clone(),
                task_name: task.name.clone(),
                total_hours: hours.values().sum(),
                hours,
            }
        })
        .collect();

    let total_hours: f64 = days.iter().map(|d| d.total_hours).sum();
    if total_hours > WEEK_TARGET {
        warnings.push(format!(
            "Weekly total {} exceeds 40h target",
            format_hours(total_hours)
        ));
    }
    Summary {
        week,
        days,
        matrix,
        total_hours,
        warnings,
    }
}

#[cfg(test)]
#[path = "calc_tests.rs"]
mod tests;
