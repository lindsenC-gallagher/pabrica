//! A week of calendar events in, as Outlook gives them, each placed on its local date.

use std::collections::BTreeMap;

use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};
use serde_json::Value;

use crate::TimesheetError;

/// One calendar event, placed in the config's time zone.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    /// Trimmed.
    pub subject: String,
    pub start: Timestamp,
    pub end: Timestamp,
    /// The local date it starts on.
    pub date: Date,
    pub minutes: f64,
}

impl Event {
    pub fn hours(&self) -> f64 {
        self.minutes / 60.0
    }
}

/// What a pasted week holds, to show before going on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Preview {
    pub count: usize,
    /// First and last local date, if any.
    pub range: Option<(Date, Date)>,
    pub per_day: BTreeMap<Date, usize>,
}

pub fn is_weekend(d: Date) -> bool {
    matches!(d.weekday(), Weekday::Saturday | Weekday::Sunday)
}

pub(crate) fn add_days(d: Date, n: i64) -> Date {
    d.checked_add(Span::new().days(n)).unwrap_or(d)
}

/// The Monday of `d`'s week.
pub fn monday_of(d: Date) -> Date {
    add_days(d, -i64::from(d.weekday().to_monday_zero_offset()))
}

/// "20 Apr".
pub(crate) fn short_date(d: Date) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let m = MONTHS[usize::try_from(d.month() - 1).unwrap_or(0)];
    format!("{} {m}", d.day())
}

fn input(m: String) -> TimesheetError {
    TimesheetError::Input(m)
}

/// An instant with an offset, or a plain local time read in `tz`.
fn instant(s: &str, field: &str, tz: &TimeZone) -> Result<Timestamp, String> {
    if let Ok(t) = s.parse::<Timestamp>() {
        return Ok(t);
    }
    s.parse::<DateTime>()
        .ok()
        .and_then(|dt| dt.to_zoned(tz.clone()).ok())
        .map(|z| z.timestamp())
        .ok_or_else(|| format!("{field} is not a valid ISO-8601 datetime: \"{s}\""))
}

/// Reads a JSON array of `{subject, startWithTimezone, endWithTimezone}`; other fields are ignored.
pub fn parse_events(json: &str, tz: &TimeZone) -> Result<Vec<Event>, TimesheetError> {
    let parsed: Value = serde_json::from_str(json).map_err(|_| {
        input("Invalid JSON: could not parse input. Check for syntax errors like missing commas or brackets.".into())
    })?;
    let Value::Array(items) = parsed else {
        let kind = match parsed {
            Value::Object(_) => "an object",
            Value::String(_) => "a string",
            Value::Number(_) => "a number",
            _ => "something else",
        };
        return Err(input(format!(
            "Expected a JSON array at the top level. Got {kind}."
        )));
    };
    let mut events = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let Value::Object(o) = item else {
            return Err(input(format!("Event {i}: must be an object")));
        };
        let text = |key: &str| match o.get(key) {
            Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.as_str()),
            Some(Value::String(_)) => Err(input(format!("Event {i}: {key} must be non-empty"))),
            _ => Err(input(format!("Event {i}: {key} is required"))),
        };
        let subject = text("subject")?;
        let named = |e: String| input(format!("Event {i} \"{subject}\": {e}"));
        let start = instant(text("startWithTimezone")?, "startWithTimezone", tz).map_err(named)?;
        let end = instant(text("endWithTimezone")?, "endWithTimezone", tz).map_err(named)?;
        if end <= start {
            return Err(named("end time must be after start time.".into()));
        }
        let ms = end.as_millisecond() - start.as_millisecond();
        events.push(Event {
            subject: subject.trim().to_owned(),
            start,
            end,
            date: start.to_zoned(tz.clone()).date(),
            minutes: ms as f64 / 60_000.0,
        });
    }
    Ok(events)
}

/// Refuses a paste whose weekday events all fall outside the week of `today`.
pub fn check_week(events: &[Event], today: Date) -> Result<(), TimesheetError> {
    let mut weekdays = events.iter().map(|e| e.date).filter(|d| !is_weekend(*d));
    let Some(first) = weekdays.clone().next() else {
        return Ok(());
    };
    let monday = monday_of(today);
    let friday = add_days(monday, 4);
    if weekdays.any(|d| d >= monday && d <= friday) {
        return Ok(());
    }
    let theirs = monday_of(first);
    Err(input(format!(
        "These events are for the week of {}–{}, not the current week ({}–{}). Did you paste the wrong week?",
        short_date(theirs),
        short_date(add_days(theirs, 4)),
        short_date(monday),
        short_date(friday),
    )))
}

pub fn preview(events: &[Event]) -> Preview {
    let mut per_day = BTreeMap::new();
    for e in events {
        *per_day.entry(e.date).or_insert(0) += 1;
    }
    let range = per_day
        .keys()
        .next()
        .copied()
        .zip(per_day.keys().next_back().copied());
    Preview {
        count: events.len(),
        range,
        per_day,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn nz() -> TimeZone {
        TimeZone::get("Pacific/Auckland").unwrap()
    }

    fn one(subject: &str, start: &str, end: &str) -> String {
        format!(
            r#"[{{"subject":"{subject}","startWithTimezone":"{start}","endWithTimezone":"{end}","location":"Room 1"}}]"#
        )
    }

    fn err(json: &str) -> String {
        parse_events(json, &nz()).unwrap_err().to_string()
    }

    #[test]
    fn utc_times_land_on_the_local_date_with_their_length() {
        // 21:30 UTC on Sunday 19 April is 09:30 on Monday 20 April in Auckland.
        let e = parse_events(
            &one(
                "  Stand Up  ",
                "2026-04-19T21:30:00+00:00",
                "2026-04-19T21:45:00+00:00",
            ),
            &nz(),
        )
        .unwrap();
        assert_eq!(e[0].subject, "Stand Up");
        assert_eq!(e[0].date, date(2026, 4, 20));
        assert_eq!(e[0].minutes, 15.0);
        assert_eq!(e[0].hours(), 0.25);
        assert_eq!(e[0].start.to_string(), "2026-04-19T21:30:00Z");
    }

    #[test]
    fn a_time_without_an_offset_is_read_in_the_config_zone() {
        let e = parse_events(
            &one("Plan", "2026-04-20T09:00:00", "2026-04-20T10:30:00"),
            &nz(),
        )
        .unwrap();
        assert_eq!(e[0].date, date(2026, 4, 20));
        assert_eq!(e[0].minutes, 90.0);
    }

    #[test]
    fn bad_input_says_what_is_wrong() {
        let ok_start = "2026-04-20T00:00:00+00:00";
        for (json, want) in [
            ("[{", "Invalid JSON"),
            ("{}", "Got an object"),
            ("\"x\"", "Got a string"),
            ("3", "Got a number"),
            ("[1]", "Event 0: must be an object"),
            (
                r#"[{"startWithTimezone":"a","endWithTimezone":"b"}]"#,
                "subject is required",
            ),
            (
                &one("", ok_start, ok_start) as &str,
                "subject must be non-empty",
            ),
            (
                r#"[{"subject":"x","endWithTimezone":"2026-04-20T00:00:00Z"}]"#,
                "startWithTimezone is required",
            ),
            (
                r#"[{"subject":"x","startWithTimezone":"2026-04-20T00:00:00Z"}]"#,
                "endWithTimezone is required",
            ),
            (
                &one("x", "not a date", ok_start),
                "startWithTimezone is not a valid",
            ),
            (
                &one("x", ok_start, "nope"),
                "endWithTimezone is not a valid",
            ),
            (
                &one("x", ok_start, ok_start),
                "end time must be after start",
            ),
            (
                &one("x", ok_start, "2026-04-19T23:00:00+00:00"),
                "end time must be after start",
            ),
        ] {
            let e = err(json);
            assert!(e.contains(want), "{json} gave {e}");
        }
    }

    #[test]
    fn the_preview_counts_each_day() {
        let json = r#"[
            {"subject":"a","startWithTimezone":"2026-04-19T21:30:00Z","endWithTimezone":"2026-04-19T22:00:00Z"},
            {"subject":"b","startWithTimezone":"2026-04-20T01:00:00Z","endWithTimezone":"2026-04-20T02:00:00Z"},
            {"subject":"c","startWithTimezone":"2026-04-21T01:00:00Z","endWithTimezone":"2026-04-21T02:00:00Z"}
        ]"#;
        let p = preview(&parse_events(json, &nz()).unwrap());
        assert_eq!(p.count, 3);
        assert_eq!(p.range, Some((date(2026, 4, 20), date(2026, 4, 21))));
        assert_eq!(p.per_day[&date(2026, 4, 20)], 2);
        assert_eq!(preview(&[]), Preview::default());
    }

    #[test]
    fn a_paste_from_another_week_is_refused_unless_it_touches_this_one() {
        let last_week = parse_events(
            &one("x", "2026-04-13T01:00:00Z", "2026-04-13T02:00:00Z"),
            &nz(),
        )
        .unwrap();
        let today = date(2026, 4, 22);
        let e = check_week(&last_week, today).unwrap_err().to_string();
        assert!(
            e.contains("week of 13 Apr–17 Apr") && e.contains("(20 Apr–24 Apr)"),
            "{e}"
        );
        let mut mixed = last_week.clone();
        mixed.extend(
            parse_events(
                &one("y", "2026-04-21T01:00:00Z", "2026-04-21T02:00:00Z"),
                &nz(),
            )
            .unwrap(),
        );
        assert!(check_week(&mixed, today).is_ok());
        // Weekend-only pastes are never refused.
        let saturday = parse_events(
            &one("z", "2026-04-11T01:00:00Z", "2026-04-11T02:00:00Z"),
            &nz(),
        )
        .unwrap();
        assert!(check_week(&saturday, today).is_ok());
    }
}
