//! One week on the Timesheet page: the events read from Outlook and what the user changed
//! (per-event task, hours or skip; whole days; manual hours). Saved as one JSON file per week
//! so leaving the page or restarting keeps the review.

use std::collections::BTreeMap;

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{
    Config, DayTypes, Event, ManualEntries, Match, MatchedEvent, Summary, TimesheetError,
    match_events, parse_events, summarise,
};

/// What the user set on one event. Empty fields keep what the rules said.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EventOverride {
    /// A task id, in place of the rule's pick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// Left out of the timesheet, as an ignore rule would.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip: bool,
    /// Hours in place of the event's length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hours: Option<f64>,
}

impl EventOverride {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The saved week.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WeekState {
    /// The events as `parse_events` reads them; `None` until read.
    #[serde(default)]
    pub events_json: Option<String>,
    /// When the events were read, RFC 3339.
    #[serde(default)]
    pub read_at: Option<String>,
    /// Which Outlook endpoint gave them.
    #[serde(default)]
    pub read_via: Option<String>,
    /// All-day events left out, by subject.
    #[serde(default)]
    pub all_day: Vec<String>,
    /// By [`event_key`].
    #[serde(default)]
    pub overrides: BTreeMap<String, EventOverride>,
    /// Whole days: date to task id.
    #[serde(default)]
    pub day_types: BTreeMap<Date, String>,
    /// Manual hours: `task id` to date to hours.
    #[serde(default)]
    pub manual: BTreeMap<String, BTreeMap<Date, f64>>,
}

/// An event's key for its override: its start and subject, so a re-read keeps the overrides.
pub fn event_key(e: &Event) -> String {
    format!("{}|{}", e.start, e.subject)
}

/// One event on the week grid: what the rules said and what counts.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: String,
    pub event: Event,
    /// What the rules said.
    pub rule: Match,
    /// What counts, after the override.
    pub matched: Match,
    pub overridden: bool,
}

/// A rule index no config has, for a task picked by hand.
pub const PICKED: usize = usize::MAX;

impl WeekState {
    /// The events, placed in the config's zone; none until read.
    pub fn events(&self, config: &Config) -> Result<Vec<Event>, TimesheetError> {
        match &self.events_json {
            Some(j) => parse_events(j, &config.timezone),
            None => Ok(Vec::new()),
        }
    }

    /// Every event with its rule match and override applied, by start time.
    pub fn rows(&self, config: &Config) -> Result<Vec<Row>, TimesheetError> {
        let mut events = self.events(config)?;
        events.sort_by_key(|e| e.start);
        Ok(match_events(&events, config)
            .into_iter()
            .map(|m| {
                let key = event_key(&m.event);
                let o = self.overrides.get(&key);
                let mut event = m.event;
                let matched = match o {
                    Some(o) if o.skip => Match::Ignore { rule: PICKED },
                    Some(EventOverride { task: Some(t), .. })
                        if config.task(t).is_some() && !config.ignores(t) =>
                    {
                        Match::Task {
                            task: t.clone(),
                            rule: PICKED,
                        }
                    }
                    _ => m.matched.clone(),
                };
                if let Some(h) = o.and_then(|o| o.hours).filter(|h| *h > 0.0) {
                    event.minutes = h * 60.0;
                }
                Row {
                    key,
                    overridden: o.is_some_and(|o| !o.is_empty()),
                    event,
                    rule: m.matched,
                    matched,
                }
            })
            .collect())
    }

    pub fn manual_entries(&self) -> ManualEntries {
        self.manual
            .iter()
            .flat_map(|(t, days)| days.iter().map(move |(d, h)| ((t.clone(), *d), *h)))
            .collect()
    }

    pub fn day_types(&self) -> DayTypes {
        self.day_types.clone()
    }

    /// The week's hours, for the week of `monday` whatever the events hold.
    pub fn summary(&self, config: &Config, monday: Date) -> Result<Summary, TimesheetError> {
        let rows = self.rows(config)?;
        let matched: Vec<MatchedEvent> = rows
            .into_iter()
            .filter(|r| crate::monday_of(r.event.date) == monday)
            .map(|r| MatchedEvent {
                event: r.event,
                matched: r.matched,
            })
            .collect();
        let manual: ManualEntries = self
            .manual_entries()
            .into_iter()
            .filter(|((_, d), _)| crate::monday_of(*d) == monday)
            .collect();
        let days: DayTypes = self
            .day_types
            .iter()
            .filter(|(d, _)| crate::monday_of(**d) == monday)
            .map(|(d, t)| (*d, t.clone()))
            .collect();
        Ok(summarise(&matched, config, &manual, &days, monday))
    }

    /// Sets an event's override, dropping it once it is empty.
    pub fn set_override(&mut self, key: &str, o: EventOverride) {
        if o.is_empty() {
            self.overrides.remove(key);
        } else {
            self.overrides.insert(key.to_owned(), o);
        }
    }

    /// Sets or clears a whole day.
    pub fn set_day_type(&mut self, date: Date, task: Option<String>) {
        match task {
            Some(t) => self.day_types.insert(date, t),
            None => self.day_types.remove(&date),
        };
    }

    /// Sets manual hours for a task on a day; zero clears them.
    pub fn set_manual(&mut self, task: &str, date: Date, hours: f64) {
        let days = self.manual.entry(task.to_owned()).or_default();
        if hours > 0.0 {
            days.insert(date, hours);
        } else {
            days.remove(&date);
        }
        if days.is_empty() {
            self.manual.remove(task);
        }
    }
}

/// The matrix by task name then date, as OnePlan's lines are named.
pub fn hours_by_name(summary: &Summary) -> BTreeMap<String, BTreeMap<Date, f64>> {
    summary
        .matrix
        .iter()
        .filter(|r| r.total_hours > 0.0)
        .map(|r| (r.task_name.clone(), r.hours.clone()))
        .collect()
}

/// Reads hours typed in a box: "1.5", "1,5", "1.5h" or "90m". `None` for anything else.
pub fn parse_hours(text: &str) -> Option<f64> {
    let t = text.trim().to_ascii_lowercase().replace(',', ".");
    let h = match t.strip_suffix('m') {
        Some(m) => m.trim().parse::<f64>().ok()? / 60.0,
        None => t
            .strip_suffix('h')
            .unwrap_or(&t)
            .trim()
            .parse::<f64>()
            .ok()?,
    };
    (h.is_finite() && (0.0..=24.0).contains(&h)).then_some(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_config;
    use jiff::civil::date;

    const CONFIG: &str = "version: 1
timezone: Pacific/Auckland
tasks:
  labour: { name: Labour, residual_fill: true }
  admin: { name: General Admin }
  holiday: { name: Statutory Holiday, is_public_holiday: true }
  leave: { name: Leave, whole_day: true }
events:
  - match: { type: contains, value: lunch }
    ignore: true
  - match: { type: contains, value: stand up }
    task: admin
";

    const EVENTS: &str = r#"[
  {"subject":"Stand up","startWithTimezone":"2026-12-21T09:00:00+13:00","endWithTimezone":"2026-12-21T09:15:00+13:00"},
  {"subject":"Lunch","startWithTimezone":"2026-12-21T12:00:00+13:00","endWithTimezone":"2026-12-21T13:00:00+13:00"},
  {"subject":"Design review","startWithTimezone":"2026-12-22T10:00:00+13:00","endWithTimezone":"2026-12-22T11:00:00+13:00"}
]"#;

    fn week() -> (Config, WeekState) {
        let c = parse_config(CONFIG, "config.yml").unwrap();
        let w = WeekState {
            events_json: Some(EVENTS.into()),
            ..WeekState::default()
        };
        (c, w)
    }

    #[test]
    fn rows_follow_the_rules_until_overridden() {
        let (c, mut w) = week();
        let rows = w.rows(&c).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(matches!(&rows[0].matched, Match::Task { task, .. } if task == "admin"));
        assert!(matches!(rows[1].matched, Match::Ignore { .. }));
        assert_eq!(rows[2].matched, Match::Unmatched);

        let review = rows[2].key.clone();
        w.set_override(
            &review,
            EventOverride {
                task: Some("admin".into()),
                hours: Some(2.0),
                skip: false,
            },
        );
        w.set_override(
            &rows[0].key,
            EventOverride {
                skip: true,
                ..Default::default()
            },
        );
        let rows = w.rows(&c).unwrap();
        assert!(rows[0].overridden);
        assert!(matches!(rows[0].matched, Match::Ignore { rule: PICKED }));
        assert!(matches!(&rows[2].matched, Match::Task { task, rule: PICKED } if task == "admin"));
        assert_eq!(rows[2].event.hours(), 2.0);
        assert_eq!(rows[2].rule, Match::Unmatched);

        let s = w.summary(&c, date(2026, 12, 21)).unwrap();
        let admin = s.matrix.iter().find(|r| r.task == "admin").unwrap();
        // Stand up skipped, the review counts 2h on Tuesday.
        assert_eq!(admin.hours.get(&date(2026, 12, 21)), None);
        assert_eq!(admin.hours.get(&date(2026, 12, 22)), Some(&2.0));
        assert_eq!(hours_by_name(&s)["General Admin"][&date(2026, 12, 22)], 2.0);

        w.set_override(&review, EventOverride::default());
        assert!(!w.overrides.contains_key(&review));
    }

    #[test]
    fn an_ignored_task_takes_no_events_picks_or_manual_hours() {
        let (c, mut w) = week();
        let mon = date(2026, 12, 21);
        let review = w.rows(&c).unwrap()[2].key.clone();
        w.set_override(
            &review,
            EventOverride {
                task: Some("admin".into()),
                ..Default::default()
            },
        );
        w.set_manual("admin", mon, 1.0);
        let yaml = format!("{CONFIG}ignore_tasks: [General Admin]\n");
        let c = parse_config(&yaml, "config.yml").unwrap();
        let rows = w.rows(&c).unwrap();
        assert_eq!(rows[0].matched, Match::Unmatched);
        assert_eq!(rows[2].matched, Match::Unmatched);
        let s = w.summary(&c, mon).unwrap();
        assert!(s.matrix.iter().all(|r| r.task != "admin"));
        assert_eq!(hours_by_name(&s).keys().collect::<Vec<_>>(), ["Labour"]);
        assert_eq!(s.total_hours, 40.0);
    }

    #[test]
    fn whole_days_and_manual_hours_count_in_the_week_only() {
        let (c, mut w) = week();
        w.set_day_type(date(2026, 12, 25), Some("holiday".into()));
        w.set_manual("admin", date(2026, 12, 23), 1.0);
        w.set_manual("admin", date(2027, 1, 5), 3.0);
        let s = w.summary(&c, date(2026, 12, 21)).unwrap();
        let fri = s
            .days
            .iter()
            .find(|d| d.date == date(2026, 12, 25))
            .unwrap();
        assert_eq!(fri.items[0].task, "holiday");
        let admin = s.matrix.iter().find(|r| r.task == "admin").unwrap();
        assert_eq!(admin.hours.get(&date(2026, 12, 23)), Some(&1.0));
        assert_eq!(s.total_hours, 40.0);
        w.set_manual("admin", date(2026, 12, 23), 0.0);
        w.set_manual("admin", date(2027, 1, 5), 0.0);
        assert!(w.manual.is_empty());
        w.set_day_type(date(2026, 12, 25), None);
        assert!(w.day_types.is_empty());
    }

    #[test]
    fn a_week_round_trips_through_json() {
        let (_, mut w) = week();
        w.set_day_type(date(2026, 12, 24), Some("leave".into()));
        w.set_manual("admin", date(2026, 12, 23), 0.5);
        let back: WeekState = serde_json::from_str(&serde_json::to_string(&w).unwrap()).unwrap();
        assert_eq!(back, w);
        assert_eq!(
            serde_json::from_str::<WeekState>("{}").unwrap(),
            WeekState::default()
        );
    }

    #[test]
    fn typed_hours_are_read() {
        assert_eq!(parse_hours("1.5"), Some(1.5));
        assert_eq!(parse_hours(" 2,25h "), Some(2.25));
        assert_eq!(parse_hours("90m"), Some(1.5));
        assert_eq!(parse_hours("0"), Some(0.0));
        assert_eq!(parse_hours("lots"), None);
        assert_eq!(parse_hours("25"), None);
    }
}
