use jiff::Timestamp;
use jiff::civil::date;

use super::*;
use crate::{Event, parse_config};

const MON: Date = date(2026, 4, 27);
const TUE: Date = date(2026, 4, 28);
const WED: Date = date(2026, 4, 29);
const FRI: Date = date(2026, 5, 1);
const SAT: Date = date(2026, 5, 2);

/// Labour fills, Public holiday, Ceremonies, General Admin (min 0.5h) and Leave (whole day).
fn config(with_extras: bool) -> Config {
    let extras = if with_extras {
        "  general_admin: { name: General Admin, min_daily_hours: 0.5 }\n  leave: { name: Leave, whole_day: true }\n"
    } else {
        ""
    };
    let yaml = format!(
        "version: 1\ntimezone: Pacific/Auckland\ntasks:\n  labour: {{ name: Labour, residual_fill: true }}\n  public_holiday: {{ name: Public holiday, is_public_holiday: true }}\n  ceremonies: {{ name: Ceremonies }}\n{extras}"
    );
    parse_config(&yaml, "config.yml").unwrap()
}

fn event(d: Date, minutes: f64, matched: Match) -> MatchedEvent {
    MatchedEvent {
        event: Event {
            subject: "Meeting".into(),
            start: Timestamp::UNIX_EPOCH,
            end: Timestamp::UNIX_EPOCH,
            date: d,
            minutes,
        },
        matched,
    }
}

fn on(d: Date, minutes: f64, task: &str) -> MatchedEvent {
    event(
        d,
        minutes,
        Match::Task {
            task: task.into(),
            rule: 0,
        },
    )
}

fn run(events: &[MatchedEvent], c: &Config) -> Summary {
    summarise(events, c, &ManualEntries::new(), &DayTypes::new(), MON)
}

fn row<'a>(s: &'a Summary, task: &str) -> &'a MatrixRow {
    s.matrix.iter().find(|r| r.task == task).unwrap()
}

#[test]
fn hours_format_without_trailing_zeros() {
    assert_eq!(format_hours(8.0), "8h");
    assert_eq!(format_hours(10.0), "10h");
    assert_eq!(format_hours(1.5), "1.5h");
    assert_eq!(format_hours(0.25), "0.25h");
    assert_eq!(format_hours(0.0), "");
}

#[test]
fn the_week_is_monday_to_friday_of_the_first_weekday_event() {
    let s = summarise(
        &[on(WED, 30.0, "ceremonies")],
        &config(false),
        &ManualEntries::new(),
        &DayTypes::new(),
        date(2020, 1, 1),
    );
    assert_eq!(s.week, [MON, TUE, WED, date(2026, 4, 30), FRI]);
    assert_eq!(s.days[0].label, "Mon");
    // No events: the week of `today`.
    let empty = summarise(
        &[],
        &config(false),
        &ManualEntries::new(),
        &DayTypes::new(),
        WED,
    );
    assert_eq!(empty.week[0], MON);
}

#[test]
fn events_round_up_to_a_quarter_hour_and_labour_fills_the_rest() {
    let s = run(&[on(MON, 20.0, "ceremonies")], &config(false));
    let mon = &s.days[0];
    assert_eq!(mon.items[0].hours, 0.25 * 2.0);
    assert_eq!(mon.residual_hours, 7.5);
    assert_eq!(mon.total_hours, 8.0);
    assert_eq!(row(&s, "labour").hours[&MON], 7.5);
    assert_eq!(row(&s, "ceremonies").total_hours, 0.5);
}

#[test]
fn a_full_or_over_full_day_gets_no_fill_and_over_target_warns() {
    let s = run(
        &[on(MON, 480.0, "ceremonies"), on(TUE, 600.0, "ceremonies")],
        &config(false),
    );
    assert_eq!(s.days[0].residual_hours, 0.0);
    assert!(!s.days[0].over_target);
    assert_eq!(
        (s.days[1].residual_hours, s.days[1].total_hours),
        (0.0, 10.0)
    );
    assert!(s.days[1].over_target);
    assert!(s.warnings.iter().any(|w| w == "Tue: 10h exceeds 8h target"));
    assert!(
        s.warnings
            .iter()
            .any(|w| w == "Weekly total 42h exceeds 40h target")
    );
}

#[test]
fn ignored_unmatched_and_weekend_events_add_nothing() {
    let s = run(
        &[
            event(MON, 60.0, Match::Ignore { rule: 0 }),
            event(MON, 60.0, Match::Unmatched),
            on(SAT, 60.0, "ceremonies"),
        ],
        &config(false),
    );
    assert!(s.days[0].items.is_empty());
    assert_eq!(s.total_hours, 40.0);
    assert!(
        s.warnings
            .iter()
            .any(|w| w == "1 weekend event(s) excluded from totals")
    );
    assert!(row(&s, "ceremonies").hours.is_empty());
}

#[test]
fn the_matrix_lists_every_task_in_config_order() {
    let s = run(&[], &config(true));
    let tasks: Vec<&str> = s.matrix.iter().map(|r| r.task.as_str()).collect();
    assert_eq!(
        tasks,
        [
            "labour",
            "public_holiday",
            "ceremonies",
            "general_admin",
            "leave"
        ]
    );
}

#[test]
fn a_daily_minimum_tops_up_and_counts_against_the_fill() {
    let c = config(true);
    let s = run(
        &[
            on(MON, 10.0, "general_admin"),
            on(TUE, 45.0, "general_admin"),
        ],
        &c,
    );
    let admin: Vec<&Item> = s.days[0]
        .items
        .iter()
        .filter(|i| i.task == "general_admin")
        .collect();
    assert_eq!(admin.len(), 2);
    assert_eq!(admin[1].subject, "General Admin (minimum)");
    assert_eq!(admin[1].hours, 0.25);
    assert_eq!(s.days[0].residual_hours, 7.5);
    // Already over the floor: no top-up.
    assert!(
        !s.days[1]
            .items
            .iter()
            .any(|i| i.subject.ends_with("(minimum)"))
    );
    // A day with nothing still gets the minimum.
    assert_eq!(row(&s, "general_admin").hours[&WED], 0.5);
}

#[test]
fn a_public_holiday_is_one_8h_block_with_no_minimum_or_fill() {
    let c = config(true);
    let s = run(
        &[
            on(MON, 30.0, "public_holiday"),
            on(MON, 15.0, "public_holiday"),
        ],
        &c,
    );
    let mon = &s.days[0];
    assert_eq!(mon.items.len(), 1);
    assert_eq!(mon.items[0].subject, "Public holiday (whole day)");
    assert_eq!((mon.items[0].hours, mon.residual_hours), (8.0, 0.0));
    assert_eq!(row(&s, "public_holiday").hours[&MON], 8.0);
    assert!(!row(&s, "general_admin").hours.contains_key(&MON));
}

#[test]
fn manual_hours_add_lines_except_on_holidays_and_special_tasks() {
    let c = config(false);
    let manual: ManualEntries = [
        (("ceremonies".into(), MON), 1.1),
        (("ceremonies".into(), TUE), 0.0),
        (("labour".into(), WED), 2.0),
        (("public_holiday".into(), WED), 2.0),
        (("ceremonies".into(), FRI), 1.0),
        (("nope".into(), WED), 1.0),
    ]
    .into();
    let s = summarise(
        &[on(MON, 60.0, "ceremonies"), on(FRI, 30.0, "public_holiday")],
        &c,
        &manual,
        &DayTypes::new(),
        MON,
    );
    let mon = &s.days[0];
    assert_eq!(mon.items.len(), 2);
    assert_eq!(mon.items[1].subject, "Ceremonies (manual)");
    assert_eq!(mon.items[1].hours, 1.25);
    assert_eq!(row(&s, "ceremonies").hours[&MON], 2.25);
    assert_eq!(mon.residual_hours, 5.75);
    assert!(s.days[1].items.is_empty() && s.days[2].items.is_empty());
    // Friday is a holiday: the manual hour is dropped.
    assert_eq!(s.days[4].items.len(), 1);
}

#[test]
fn a_whole_day_replaces_everything_else_on_that_day_only() {
    let c = config(true);
    let manual: ManualEntries = [(("ceremonies".into(), MON), 2.0)].into();
    let days: DayTypes = [(MON, "leave".to_owned()), (TUE, "ceremonies".to_owned())].into();
    let s = summarise(&[on(MON, 120.0, "ceremonies")], &c, &manual, &days, MON);
    let mon = &s.days[0];
    assert_eq!(mon.items.len(), 1);
    assert_eq!(mon.items[0].subject, "Leave (whole day)");
    assert_eq!((mon.residual_hours, mon.total_hours), (0.0, 8.0));
    assert_eq!(row(&s, "leave").hours[&MON], 8.0);
    assert!(!row(&s, "ceremonies").hours.contains_key(&MON));
    // Ceremonies is not a whole-day task, so Tuesday is an ordinary day.
    assert_eq!(s.days[1].residual_hours, 7.5);
    assert!(
        s.days[1]
            .items
            .iter()
            .any(|i| i.subject == "General Admin (minimum)")
    );
}

#[test]
fn a_whole_day_alone_sets_the_week() {
    let days: DayTypes = [(WED, "public_holiday".to_owned())].into();
    let s = summarise(
        &[],
        &config(false),
        &ManualEntries::new(),
        &days,
        date(2020, 1, 1),
    );
    assert_eq!(s.week[0], MON);
    assert_eq!(s.days[2].items[0].subject, "Public holiday (whole day)");
}

/// Else the day would fill with normal work on top of the leave already in OnePlan.
#[test]
fn a_day_marked_with_a_task_ignored_by_hand_stays_whole_and_fills_nothing() {
    let yaml = "version: 1
timezone: Pacific/Auckland
tasks:
  labour: { name: Labour, residual_fill: true }
  admin: { name: General Admin, min_daily_hours: 0.5 }
  leave: { name: Leave, whole_day: true }
  holiday: { name: Statutory Holiday, is_public_holiday: true }
ignore_tasks: [Leave]
";
    let config = crate::parse_config(yaml, "config.yml").unwrap();
    let monday = jiff::civil::date(2026, 12, 21);
    let days = DayTypes::from([(monday, "leave".to_owned())]);
    let s = summarise(&[], &config, &ManualEntries::new(), &days, monday);
    assert_eq!(s.days[0].total_hours, 8.0);
    assert!(s.matrix.iter().all(|r| !r.hours.contains_key(&monday)));
    assert_eq!(
        s.warnings,
        ["Mon: Leave is ignored, so a fill puts no hours on this day"]
    );
    assert_eq!(s.total_hours, 40.0);
}

/// The task may have been removed while another week was on screen.
#[test]
fn a_day_marked_with_a_task_no_longer_in_the_rules_fills_nothing() {
    let days = DayTypes::from([(MON, "leave".to_owned())]);
    let s = summarise(&[], &config(false), &ManualEntries::new(), &days, MON);
    assert_eq!(s.days[0].total_hours, 8.0);
    assert!(s.matrix.iter().all(|r| !r.hours.contains_key(&MON)));
    assert_eq!(
        s.warnings,
        ["Mon: leave is not in the rules, so a fill puts no hours on this day"]
    );
}
