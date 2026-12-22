//! Ported from timesheet-generator's `oneplanApi.test.ts`, `autofillService.test.ts` and
//! `taskSyncService.test.ts`, plus the read script's answer.

use jiff::civil::date;
use serde_json::json;

use super::*;
use crate::parse_config;

fn period(id: &str, start: &str, end: &str, current: i64) -> Period {
    Period {
        period_id: id.into(),
        period_start: format!("{start}T00:00:00"),
        period_end: format!("{end}T00:00:00"),
        current_period: current,
    }
}

fn line(id: &str, name: &str, end: Option<&str>) -> Line {
    Line {
        timesheet_line_id: id.into(),
        name: name.into(),
        time_off: false,
        task: end.map(|e| json!({ "EndDate": format!("{e}T00:00:00") }).to_string()),
    }
}

/// Periods Sun 20 Dec to Sat 26 Dec and Sun 27 Dec to Sat 2 Jan.
fn week() -> OnePlanWeek {
    let lines = |ids: [&str; 3]| Lines {
        timesheet_id: "ts".into(),
        data: vec![
            line(ids[0], "Labour", None),
            line(ids[1], "General Admin", None),
            line(ids[2], "Old Project", Some("2026-11-30")),
        ],
    };
    OnePlanWeek {
        initial: Initial {
            classes: vec![
                Class {
                    class_id: "c-other".into(),
                    class_name: "Overtime".into(),
                },
                Class {
                    class_id: "c-reg".into(),
                    class_name: "Regular".into(),
                },
            ],
            periods: vec![
                period("p1", "2026-12-20", "2026-12-26", 1),
                period("p2", "2026-12-27", "2027-01-02", 0),
            ],
        },
        lines: [
            ("p1".to_owned(), lines(["l1", "a1", "o1"])),
            ("p2".to_owned(), lines(["l2", "a2", "o2"])),
        ]
        .into(),
    }
}

#[test]
fn the_read_answer_parses_with_its_string_encoded_fields() {
    let result = json!({
        "initial": { "Classes": [{ "ClassId": "c", "ClassName": "Regular", "Billable": true }],
            "Periods": [{ "PeriodId": "p", "PeriodStart": "2026-12-20T00:00:00", "PeriodEnd": "2026-12-26T00:00:00", "CurrentPeriod": 1, "Closed": false }] },
        "lines": { "p": { "TimesheetId": "t", "Data": [
            { "TimesheetLineId": "l", "Name": " Labour ", "PlanId": "x", "TaskId": "y", "Hours": "[]", "Task": "{\"EndDate\":\"2027-06-30T00:00:00\"}" }
        ] } }
    });
    let w = parse_week(&result).unwrap();
    assert_eq!(current_period(&w.initial.periods).unwrap().period_id, "p");
    let l = &w.lines["p"].data[0];
    assert_eq!(task_due_date(l).as_deref(), Some("2027-06-30"));
    assert!(parse_week(&json!({ "initial": { "Periods": "no" } })).is_err());
}

#[test]
fn periods_run_sunday_to_saturday_so_a_week_spans_two() {
    let w = week();
    let p = &w.initial.periods;
    assert_eq!(
        period_for_date(p, date(2026, 12, 26)).unwrap().period_id,
        "p1"
    );
    assert_eq!(
        period_for_date(p, date(2026, 12, 27)).unwrap().period_id,
        "p2"
    );
    assert!(period_for_date(p, date(2027, 1, 3)).is_none());
    let (groups, unmatched) = group_dates_by_period(p, &full_week(date(2026, 12, 21)));
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].1.len(), 6);
    assert_eq!(groups[1].1, [date(2026, 12, 27)]);
    assert!(unmatched.is_empty());
}

#[test]
fn past_due_lines_are_left_out_but_time_off_never_is() {
    let mut lines = week().lines["p1"].data.clone();
    lines.push(Line {
        time_off: true,
        ..line("t", "Leave", Some("2020-01-01"))
    });
    lines.push(line("", "No id", None));
    let (tasks, excluded) = lines_to_tasks(&lines, date(2026, 12, 21));
    let names: Vec<&str> = tasks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Labour", "General Admin", "Leave"]);
    assert_eq!(excluded, [("Old Project".into(), "2026-11-30".into())]);
    assert_eq!(all_named_lines(&lines).len(), 4);
}

#[test]
fn the_regular_class_and_hours_values_are_as_oneplan_wants() {
    assert_eq!(regular_class_id(&week().initial), Some("c-reg"));
    assert_eq!(hours_value(1.5).as_deref(), Some("1.50"));
    assert_eq!(hours_value(0.0), None);
    let c = Cell {
        line_id: "l1".into(),
        date: date(2026, 12, 21),
        hours: 8.0,
        task_name: "Labour".into(),
    };
    assert_eq!(
        c.body("c-reg"),
        json!({ "TimesheetLineId": "l1", "PostDate": "2026-12-21", "Hours": { "c-reg": "8.00" },
            "UserId": null, "Fields": {}, "Notes": "" })
    );
    let clear = Cell { hours: 0.0, ..c };
    assert_eq!(clear.body("c-reg")["Hours"]["c-reg"], json!(null));
}

#[test]
fn a_fill_clears_every_line_all_week_then_fills_only_live_lines() {
    let w = week();
    let mon = date(2026, 12, 21);
    let hours = [
        ("Labour".to_owned(), [(mon, 7.0)].into()),
        ("General Admin".to_owned(), [(mon, 1.0)].into()),
        ("Old Project".to_owned(), [(mon, 2.0)].into()),
        ("Not On OnePlan".to_owned(), [(mon, 1.0)].into()),
    ]
    .into();
    let plan = plan_fill(&w, mon, &hours, mon, |_| false).unwrap();
    assert_eq!(plan.class_id, "c-reg");
    // Three lines times seven days, across both periods.
    assert_eq!(plan.clears.len(), 21);
    assert!(plan.clears.iter().any(|c| c.line_id == "o2"));
    let fills: Vec<(&str, f64)> = plan
        .fills
        .iter()
        .map(|c| (c.line_id.as_str(), c.hours))
        .collect();
    assert_eq!(fills, [("l1", 7.0), ("a1", 1.0)]);
    assert_eq!(plan.missing, ["Not On OnePlan", "Old Project"]);
    assert_eq!(plan.tick, ["General Admin", "Labour"]);
    assert!(plan.skipped.is_empty());
}

#[test]
fn a_fill_leaves_ignored_lines_alone() {
    let mon = date(2026, 12, 21);
    let hours = [("Labour".to_owned(), [(mon, 8.0)].into())].into();
    let plan = plan_fill(&week(), mon, &hours, mon, |n| n == "General Admin").unwrap();
    // The two other lines times seven days.
    assert_eq!(plan.clears.len(), 14);
    let all = plan.clears.iter().chain(&plan.fills);
    assert!(all.into_iter().all(|c| c.task_name != "General Admin"));
}

#[test]
fn a_sync_does_not_add_an_ignored_task() {
    let mut file = parse_config(crate::DEFAULT_CONFIG_YAML, "config.yml")
        .unwrap()
        .file;
    file.ignore_tasks.push("Old Project".into());
    let web = [WebTask {
        name: "old project".into(),
        line_id: "x".into(),
    }];
    let r = merge_tasks(&mut file, &web);
    assert!(r.added.is_empty());
    assert!(!file.tasks.contains_key("old_project"));
}

#[test]
fn a_fill_with_nothing_to_write_or_no_period_is_refused() {
    let w = week();
    let mon = date(2026, 12, 21);
    let none = [("Nope".to_owned(), [(mon, 1.0)].into())].into();
    let e = plan_fill(&w, mon, &none, mon, |_| false).unwrap_err();
    assert!(e.starts_with("Nothing to fill"), "{e}");
    let e = plan_fill(&w, date(2027, 3, 1), &none, mon, |_| false).unwrap_err();
    assert_eq!(e, "No OnePlan period covers this week.");
    let mut no_lines = w.clone();
    no_lines.lines.remove("p2");
    assert!(
        plan_fill(&no_lines, mon, &none, mon, |_| false)
            .unwrap_err()
            .contains("2026-12-27")
    );
}

#[test]
fn a_sync_adds_new_tasks_in_oneplan_order_and_reports_orphans() {
    let yaml = "version: 1
timezone: Pacific/Auckland
tasks:
  labour: { name: Labour, residual_fill: true }
  holiday: { name: Statutory Holiday, is_public_holiday: true }
  gone: { name: Gone Project }
  admin: { name: General Admin }
events:
  - match: { type: contains, value: gone }
    task: gone
  - match: { type: contains, value: stand up }
    task: admin
";
    let mut file = parse_config(yaml, "config.yml").unwrap().file;
    let web = |n: &str| WebTask {
        name: n.into(),
        line_id: "x".into(),
    };
    let r = merge_tasks(
        &mut file,
        &[
            web("General Admin"),
            web("Training & Development"),
            web("labour "),
        ],
    );
    assert_eq!(r.added, ["Training & Development"]);
    assert_eq!(r.unchanged, ["General Admin", "labour "]);
    assert_eq!(r.removable, [("gone".into(), "Gone Project".into(), 1)]);
    let ids: Vec<&str> = file.tasks.keys().map(String::as_str).collect();
    assert_eq!(
        ids,
        [
            "admin",
            "training_and_development",
            "labour",
            "holiday",
            "gone"
        ]
    );
    // A second task with the same slug gets a number.
    merge_tasks(&mut file, &[web("Training and Development!")]);
    assert!(file.tasks.contains_key("training_and_development_2"));

    assert_eq!(remove_task(&mut file, "gone", Some("admin")), 0);
    assert_eq!(file.events[0].task.as_deref(), Some("admin"));
    assert!(!file.tasks.contains_key("gone"));
    assert_eq!(remove_task(&mut file, "admin", None), 2);
    assert!(file.events.is_empty());
    assert_eq!(remove_task(&mut file, "labour", None), 0);
    assert!(file.tasks.contains_key("labour"));
}

#[test]
fn a_sync_keeps_an_order_the_user_set_and_adds_new_tasks_last() {
    let mut file = parse_config(crate::DEFAULT_CONFIG_YAML, "config.yml")
        .unwrap()
        .file;
    assert!(file.move_task("general_admin", false));
    let web = ["Leave", "New Project", "Labour", "General Admin"].map(|n| WebTask {
        name: n.into(),
        line_id: "x".into(),
    });
    merge_tasks(&mut file, &web);
    let ids: Vec<&str> = file.tasks.keys().map(String::as_str).collect();
    assert_eq!(
        ids,
        [
            "general_admin",
            "labour",
            "statutory_holiday",
            "leave",
            "sick_leave",
            "new_project"
        ]
    );
}

#[test]
fn slugs_match_the_old_app() {
    assert_eq!(
        slugify("Training & Development"),
        "training_and_development"
    );
    assert_eq!(
        slugify("FoE Meetings (Sprint Reviews, Planning, Retros, VS Sync, BRP))"),
        "foe_meetings_sprint_reviews_planning_retros_vs_sync_brp"
    );
    assert_eq!(slugify("!!!"), "");
    assert!(is_oneplan_host("au.oneplan.ai"));
    assert!(!is_oneplan_host("evil-oneplan.ai"));
}
