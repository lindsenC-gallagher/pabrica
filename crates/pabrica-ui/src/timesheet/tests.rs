//! The Timesheet page on a temp folder, fed the answers the Outlook and OnePlan scripts post.
//! Nothing here opens a web tab: the scripts' results are handed to the page directly.

use gpui::{Entity, VisualTestContext};
use pabrica_timesheet::jiff::civil::date;
use serde_json::json;

use super::*;

fn open(
    app: &mut gpui::TestAppContext,
    dir: PathBuf,
) -> (Entity<TimesheetPage>, &mut VisualTestContext) {
    app.update(gpui_component::init);
    let mut page = None;
    let (_, cx) = app.add_window_view(|window, cx| {
        let p = cx.new(|cx| TimesheetPage::new(dir, window, cx));
        page = Some(p.clone());
        gpui_component::Root::new(p, window, cx)
    });
    cx.run_until_parked();
    (page.unwrap(), cx)
}

/// What the Outlook script brings back for the week of 21 Dec 2026.
fn outlook_answer() -> Value {
    json!({ "attempts": [
        { "via": "GetCalendarView", "status": 440, "body": null },
        { "via": "FindItem", "status": 200, "body": { "Body": { "ResponseMessages": { "Items": [ { "RootFolder": { "Items": [
            { "Subject": "Sprint planning", "Start": "2026-12-20T21:00:00Z", "End": "2026-12-20T22:30:00Z" },
            { "Subject": "Lunch", "Start": "2026-12-20T23:00:00Z", "End": "2026-12-21T00:00:00Z" },
            { "Subject": "Customer call", "Start": "2026-12-21T22:00:00Z", "End": "2026-12-21T23:00:00Z" },
            { "Subject": "Christmas Day", "Start": "2026-12-24T11:00:00Z", "End": "2026-12-25T11:00:00Z", "IsAllDayEvent": true }
        ] } } ] } } } }
    ] })
}

const RULES: &str = "version: 1
timezone: Pacific/Auckland
tasks:
  labour: { name: Labour, residual_fill: true }
  meetings: { name: FoE Meetings }
  holiday: { name: Statutory Holiday, is_public_holiday: true }
events:
  - match: { type: contains, value: lunch }
    ignore: true
  - match: { type: contains, value: sprint }
    task: meetings
";

#[test]
fn a_first_visit_offers_a_new_rules_file() {
    let mut app = gpui::TestAppContext::single();
    let d = tempfile::tempdir().unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    page.update(cx, |p, cx| {
        assert!(p.config.is_none());
        p.create_config(cx);
        assert!(p.config.as_ref().unwrap().task("labour").is_some());
    });
    assert!(config_path(d.path()).is_file());

    std::fs::write(config_path(d.path()), "version: 2").unwrap();
    page.update(cx, |p, cx| {
        p.reload(cx);
        assert!(p.config.is_none());
        assert!(p.config_error.as_ref().unwrap().starts_with("config.yml: "));
    });
}

#[test]
fn the_old_rules_are_imported_once_and_never_over_pabricas_own() {
    let d = tempfile::tempdir().unwrap();
    let (dir, theirs) = (d.path().join("timesheet"), d.path().join("theirs.yml"));
    std::fs::write(&theirs, "version: 2").unwrap();
    assert!(files::import_config(&dir, &theirs).is_err());
    assert!(!config_path(&dir).exists(), "a broken file is not copied");

    std::fs::write(&theirs, RULES).unwrap();
    assert_eq!(files::import_config(&dir, &theirs), Ok(true));
    let ours = load_config(&dir).unwrap().unwrap();
    assert!(ours.task("meetings").is_some());

    // From then on pabrica owns its copy, even a broken one.
    std::fs::write(config_path(&dir), "mine").unwrap();
    assert_eq!(files::import_config(&dir, &theirs), Ok(false));
    assert_eq!(std::fs::read_to_string(config_path(&dir)).unwrap(), "mine");
}

#[test]
fn an_outlook_read_fills_the_week_and_overrides_change_the_hours() {
    let mut app = gpui::TestAppContext::single();
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path()).unwrap();
    std::fs::write(config_path(d.path()), RULES).unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    let mon = date(2026, 12, 21);
    page.update(cx, |p, cx| {
        p.go_week(date(2026, 12, 23), cx);
        assert_eq!(p.monday, mon);
        p.took_outlook(&outlook_answer());
        assert_eq!(p.week.read_via.as_deref(), Some("FindItem"));
        assert_eq!(p.week.all_day, ["Christmas Day"]);
        let rows = p.rows();
        let subjects: Vec<&str> = rows.iter().map(|r| r.event.subject.as_str()).collect();
        assert_eq!(subjects, ["Sprint planning", "Lunch", "Customer call"]);
        assert_eq!(rows[2].matched, Match::Unmatched);

        let s = p.summary().unwrap().unwrap();
        let meetings = s.matrix.iter().find(|r| r.task == "meetings").unwrap();
        assert_eq!(meetings.hours[&mon], 1.5);

        // Give the call to meetings with 2 hours, and put Christmas down as a holiday.
        let call = rows[2].key.clone();
        p.set_override(
            &call,
            EventOverride {
                task: Some("meetings".into()),
                hours: Some(2.0),
                skip: false,
            },
            cx,
        );
        p.set_day_type(date(2026, 12, 25), Some("holiday".into()), cx);
        let s = p.summary().unwrap().unwrap();
        let meetings = s.matrix.iter().find(|r| r.task == "meetings").unwrap();
        assert_eq!(meetings.hours[&date(2026, 12, 22)], 2.0);
        let holiday = s.matrix.iter().find(|r| r.task == "holiday").unwrap();
        assert_eq!(holiday.hours[&date(2026, 12, 25)], 8.0);
        assert_eq!(s.total_hours, 40.0);

        // A rule from the override: the next read matches it by itself.
        p.add_rule("Customer call", "meetings", cx);
        assert!(
            p.note.as_ref().unwrap().contains("customer call")
                || p.note.as_ref().unwrap().contains("Customer call")
        );
        p.set_override(&call, EventOverride::default(), cx);
        assert!(matches!(&p.rows()[2].matched, Match::Task { task, .. } if task == "meetings"));
    });
    let bak = d.path().join("config.yml.bak");
    assert!(!bak.exists(), "edited in place, so nothing to keep");
    assert!(week_path(d.path(), mon).is_file());

    // Another week starts blank; coming back finds the saved one.
    page.update(cx, |p, cx| {
        p.go_week(date(2026, 12, 28), cx);
        assert!(p.rows().is_empty());
        p.go_week(mon, cx);
        assert_eq!(p.rows().len(), 3);
        assert_eq!(p.week.day_types.len(), 1);
    });
}

#[test]
fn matrix_cells_take_manual_hours_and_events_take_typed_hours() {
    let mut app = gpui::TestAppContext::single();
    let d = tempfile::tempdir().unwrap();
    std::fs::write(config_path(d.path()), RULES).unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| {
        p.go_week(date(2026, 12, 21), cx);
        p.took_outlook(&outlook_answer());
        p.select_cell("meetings".into(), date(2026, 12, 23), window, cx);
        p.hours.update(cx, |s, cx| s.set_value("90m", window, cx));
        p.apply_hours(cx);
        assert_eq!(p.week.manual["meetings"][&date(2026, 12, 23)], 1.5);

        let key = p.rows()[0].key.clone();
        p.select_event(Some(key.clone()), window, cx);
        assert!(p.cell.is_none());
        p.hours.update(cx, |s, cx| s.set_value("3", window, cx));
        p.apply_hours(cx);
        assert_eq!(p.week.overrides[&key].hours, Some(3.0));
        p.hours.update(cx, |s, cx| s.set_value("lots", window, cx));
        p.apply_hours(cx);
        assert!(p.error.as_ref().unwrap().contains("lots"));
    });
}

#[test]
fn a_task_sync_adds_oneplan_lines_and_offers_to_remove_gone_ones() {
    let mut app = gpui::TestAppContext::single();
    let d = tempfile::tempdir().unwrap();
    std::fs::write(config_path(d.path()), RULES).unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    let answer = json!({
        "initial": { "Classes": [{ "ClassId": "c", "ClassName": "Regular" }],
            "Periods": [{ "PeriodId": "p", "PeriodStart": "2026-12-20T00:00:00", "PeriodEnd": "2026-12-26T00:00:00", "CurrentPeriod": 1 }] },
        "lines": { "p": { "TimesheetId": "t", "Data": [
            { "TimesheetLineId": "1", "Name": "Labour" },
            { "TimesheetLineId": "2", "Name": "Training & Development" },
            { "TimesheetLineId": "3", "Name": "Done Project", "Task": "{\"EndDate\":\"2020-01-01T00:00:00\"}" }
        ] } }
    });
    page.update(cx, |p, cx| {
        p.finish(Job::Sync, &answer, cx);
        let c = p.config.as_ref().unwrap();
        let ids: Vec<&str> = c.file.tasks.keys().map(String::as_str).collect();
        assert_eq!(
            ids,
            ["labour", "training_and_development", "meetings", "holiday"]
        );
        let note = p.note.clone().unwrap();
        assert!(note.contains("Added: Training & Development."), "{note}");
        assert!(note.contains("Done Project (due 2020-01-01)"), "{note}");
        let sync = p.sync.clone().unwrap();
        assert_eq!(
            sync.removable,
            [("meetings".into(), "FoE Meetings".into(), 1)]
        );
        p.remove_task("meetings", cx);
        assert!(p.config.as_ref().unwrap().task("meetings").is_none());
        assert!(p.sync.as_ref().unwrap().removable.is_empty());
    });
    let saved = std::fs::read_to_string(config_path(d.path())).unwrap();
    assert!(saved.contains("Training & Development"));
}

#[test]
fn x_ignores_the_picked_task_and_a_sync_skips_it_until_x_again() {
    let mut app = gpui::TestAppContext::single();
    let d = tempfile::tempdir().unwrap();
    std::fs::write(config_path(d.path()), RULES).unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    let mon = date(2026, 12, 21);
    let hours_of = |p: &TimesheetPage, id: &str| {
        let s = p.summary().unwrap().unwrap();
        (s.matrix.iter().find(|r| r.task == id)).map(|r| r.total_hours)
    };
    page.update_in(cx, |p, window, cx| {
        p.go_week(mon, cx);
        p.took_outlook(&outlook_answer());
        assert_eq!(hours_of(p, "meetings"), Some(1.5));
        window.focus(&p.focus_handle(cx), cx);
        p.select_cell("meetings".into(), mon, window, cx);
    });
    cx.simulate_keystrokes("x");
    page.update(cx, |p, _| {
        assert_eq!(hours_of(p, "meetings"), None);
        assert_eq!(p.rows()[0].matched, Match::Unmatched);
        assert_eq!(
            p.ignored_tasks(),
            [("meetings".into(), "FoE Meetings".into())]
        );
    });
    let saved = load_config(d.path()).unwrap().unwrap();
    assert_eq!(saved.file.ignore_tasks, ["FoE Meetings"]);
    cx.simulate_keystrokes("x");
    page.update_in(cx, |p, window, cx| {
        assert_eq!(hours_of(p, "meetings"), Some(1.5));
        // The day filler cannot be ignored, and says so.
        p.select_cell("labour".into(), mon, window, cx);
        p.leave_out(cx);
        assert!(p.error.as_ref().unwrap().contains("ignore_tasks"));
        assert!(hours_of(p, "labour").is_some());
    });
}

#[test]
fn alt_j_and_alt_k_move_the_picked_task_and_the_order_is_saved() {
    let mut app = gpui::TestAppContext::single();
    let d = tempfile::tempdir().unwrap();
    std::fs::write(config_path(d.path()), RULES).unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| {
        window.focus(&p.focus_handle(cx), cx);
        p.select_cell("labour".into(), p.monday, window, cx);
    });
    let order = |cx: &mut VisualTestContext| {
        page.read_with(cx, |p, _| {
            let s = p.summary().unwrap().unwrap();
            s.matrix.into_iter().map(|r| r.task).collect::<Vec<_>>()
        })
    };
    cx.simulate_keystrokes("alt-j alt-down alt-j");
    assert_eq!(order(cx), ["meetings", "holiday", "labour"]);
    cx.simulate_keystrokes("alt-k");
    assert_eq!(order(cx), ["meetings", "labour", "holiday"]);
    page.update(cx, |p, cx| p.reload(cx));
    assert_eq!(order(cx), ["meetings", "labour", "holiday"], "saved");
}

#[test]
fn the_whole_week_is_worked_by_key() {
    let mut app = gpui::TestAppContext::single();
    let d = tempfile::tempdir().unwrap();
    std::fs::write(config_path(d.path()), RULES).unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    let (mon, tue) = (date(2026, 12, 21), date(2026, 12, 22));
    page.update_in(cx, |p, window, cx| {
        p.go_week(mon, cx);
        p.took_outlook(&outlook_answer());
        window.focus(&p.focus_handle(cx), cx);
    });
    let subject = |cx: &mut VisualTestContext| {
        page.read_with(cx, |p, _| {
            let key = p.selected.clone()?;
            let row = p.rows().into_iter().find(|r| r.key == key)?;
            Some(row.event.subject)
        })
    };
    let cell = |cx: &mut VisualTestContext| page.read_with(cx, |p, _| p.cell.clone());
    cx.simulate_keystrokes("j");
    assert_eq!(subject(cx).as_deref(), Some("Sprint planning"));
    cx.simulate_keystrokes("j");
    assert_eq!(subject(cx).as_deref(), Some("Lunch"));
    cx.simulate_keystrokes("l");
    assert_eq!(subject(cx).as_deref(), Some("Customer call"));

    // t opens the task list: Use the rule, Labour, FoE Meetings. Then a makes it a rule.
    cx.simulate_keystrokes("t j j enter");
    let task_of_call = |cx: &mut VisualTestContext| {
        page.read_with(cx, |p, _| match &p.rows()[2].matched {
            Match::Task { task, .. } => Some(task.clone()),
            _ => None,
        })
    };
    assert_eq!(task_of_call(cx).as_deref(), Some("meetings"));
    cx.simulate_keystrokes("t 2");
    assert_eq!(task_of_call(cx).as_deref(), Some("labour"));
    cx.simulate_keystrokes("t 3 a u");
    assert_eq!(task_of_call(cx).as_deref(), Some("meetings"), "by rule now");
    page.read_with(cx, |p, _| assert!(p.week.overrides.is_empty()));
    cx.simulate_keystrokes("x");
    assert_eq!(task_of_call(cx), None);
    cx.simulate_keystrokes("x");

    // Below the day's events is the matrix; Enter types hours there and gives the keys back.
    cx.simulate_keystrokes("j j");
    assert_eq!(cell(cx), Some(("meetings".into(), tue)));
    cx.simulate_keystrokes("l enter");
    cx.simulate_input("2");
    cx.simulate_keystrokes("enter");
    let wed = date(2026, 12, 23);
    page.read_with(cx, |p, _| assert_eq!(p.week.manual["meetings"][&wed], 2.0));
    cx.simulate_keystrokes("d");
    page.read_with(cx, |p, _| assert_eq!(p.week.day_types[&wed], "holiday"));
    cx.simulate_keystrokes("enter");
    cx.simulate_input("3");
    cx.simulate_keystrokes("enter");
    page.read_with(cx, |p, _| {
        assert!(p.note.as_ref().unwrap().contains("do not count"));
    });
    cx.simulate_keystrokes("d h k k");
    page.read_with(cx, |p, _| assert_eq!(p.week.day_types, Default::default()));
    assert_eq!(subject(cx).as_deref(), Some("Customer call"), "back up");

    // A fill asks first, and Esc says no.
    cx.simulate_keystrokes("shift-f");
    page.read_with(cx, |p, _| assert!(p.confirm_fill));
    cx.simulate_keystrokes("escape");
    page.read_with(cx, |p, _| assert!(!p.confirm_fill && p.running.is_none()));
    cx.simulate_keystrokes("]");
    page.read_with(cx, |p, _| assert_eq!(p.monday, date(2026, 12, 28)));
    cx.simulate_keystrokes("[ [");
    page.read_with(cx, |p, _| assert_eq!(p.monday, date(2026, 12, 14)));
}

#[test]
fn the_keys_come_back_to_the_page_when_the_hours_box_goes() {
    let mut app = gpui::TestAppContext::single();
    let d = tempfile::tempdir().unwrap();
    std::fs::write(config_path(d.path()), RULES).unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    cx.update(|window, _| window.activate_window());
    page.update_in(cx, |p, window, cx| {
        p.select_cell("meetings".into(), p.monday, window, cx);
    });
    cx.run_until_parked();
    page.update_in(cx, |p, window, cx| {
        p.hours.update(cx, |s, cx| s.focus(window, cx));
    });
    cx.run_until_parked();
    // As a click on This week does while the box has the keys.
    page.update_in(cx, |p, _, cx| p.go_week(p.monday, cx));
    cx.run_until_parked();
    let on_page = page.update_in(cx, |p, window, _| p.focus.is_focused(window));
    assert!(on_page, "the page has the keys again");
}

#[test]
fn a_failed_read_shows_why() {
    let mut app = gpui::TestAppContext::single();
    let d = tempfile::tempdir().unwrap();
    std::fs::write(config_path(d.path()), RULES).unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    page.update(cx, |p, cx| {
        p.finish(
            Job::Outlook,
            &json!({ "attempts": [{ "via": "FindItem", "status": 401 }] }),
            cx,
        );
        assert!(
            p.error
                .as_ref()
                .unwrap()
                .contains("FindItem: not signed in")
        );
        p.finish(Job::Sync, &json!({ "initial": {} }), cx);
        assert!(p.error.as_ref().unwrap().contains("not understood"));
    });
}

/// Rules a person wrote: comments, a blank line and their own spacing.
const BY_HAND: &str = "# My rules
version: 1
timezone: Pacific/Auckland

tasks:
  # Fills what is left
  labour: { name: Labour, residual_fill: true }
  meetings: { name: Book Club } # Tuesdays
  leave:   { name: Leave, whole_day: true }
  holiday: { name: Statutory Holiday, is_public_holiday: true }

# First match wins
events:
  # Never at my desk
  - match: { type: contains, value: lunch }
    ignore: true
  - match: { type: contains, value: sprint }
    task: meetings
";

#[test]
fn key_presses_keep_the_comments_and_a_hand_edit_made_since() {
    let mut app = gpui::TestAppContext::single();
    let d = tempfile::tempdir().unwrap();
    let path = config_path(d.path());
    std::fs::write(&path, BY_HAND).unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    // Edited in another editor while the page is open.
    let edited = BY_HAND
        .replace("Tuesdays", "Thursdays")
        .replace("lunch", "brunch");
    std::fs::write(&path, &edited).unwrap();
    page.update_in(cx, |p, window, cx| {
        window.focus(&p.focus_handle(cx), cx);
        p.select_cell("meetings".into(), p.monday, window, cx);
    });
    cx.simulate_keystrokes("alt-k alt-j x x");
    page.update(cx, |p, cx| p.add_rule("Kite repair", "meetings", cx));
    let saved = std::fs::read_to_string(&path).unwrap();
    for line in edited.lines() {
        assert!(saved.contains(line), "lost {line:?} from:\n{saved}");
    }
    assert!(saved.contains("kite repair"), "{saved}");
    page.update(cx, |p, _| {
        let c = p.config.as_ref().unwrap();
        assert_eq!(c.file.events.len(), 3, "the page took the edit too");
        assert_eq!(p.error, None);
    });

    // Undoing a removal puts the file back as it was, unless it has changed since.
    page.update(cx, |p, cx| p.remove_task("meetings", cx));
    assert!(
        !std::fs::read_to_string(&path)
            .unwrap()
            .contains("Book Club")
    );
    assert!(cx.update(|_, cx| crate::undo::undo_last(cx)));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
}

#[test]
fn a_new_rules_file_never_replaces_one_made_since_the_page_opened() {
    let mut app = gpui::TestAppContext::single();
    let d = tempfile::tempdir().unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    std::fs::write(config_path(d.path()), BY_HAND).unwrap();
    page.update(cx, |p, cx| {
        p.create_config(cx);
        assert!(p.config.as_ref().unwrap().task("meetings").is_some());
    });
    let text = std::fs::read_to_string(config_path(d.path())).unwrap();
    assert_eq!(text, BY_HAND);
}

#[test]
fn a_task_a_day_of_the_week_uses_is_not_ignored_or_removed() {
    let mut app = gpui::TestAppContext::single();
    let d = tempfile::tempdir().unwrap();
    std::fs::write(config_path(d.path()), BY_HAND).unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    let mon = date(2026, 12, 21);
    page.update(cx, |p, cx| {
        p.go_week(mon, cx);
        p.set_day_type(mon, Some("leave".into()), cx);
        p.toggle_ignored("leave", cx);
        let why = p.error.clone().unwrap();
        assert!(why.contains("Leave") && why.contains("Mon"), "{why}");
        assert!(p.ignored_tasks().is_empty());
        p.remove_task("leave", cx);
        assert!(p.config.as_ref().unwrap().task("leave").is_some());

        p.set_day_type(mon, None, cx);
        p.toggle_ignored("leave", cx);
        assert_eq!(p.ignored_tasks().len(), 1);
    });
}

#[test]
fn a_layout_it_cannot_edit_is_rewritten_and_no_backup_is_replaced() {
    let d = tempfile::tempdir().unwrap();
    let odd = "# Mine\nversion: 1\ntimezone: UTC\ntasks: { l: { name: L, residual_fill: true },\n  h: { name: H, is_public_holiday: true } }\n";
    let bak = d.path().join("config.yml.bak");
    std::fs::write(&bak, "older").unwrap();
    std::fs::write(config_path(d.path()), odd).unwrap();
    for id in ["h", "l", "h"] {
        files::edit_config(d.path(), |f| Ok(f.move_task(id, false))).unwrap();
    }
    assert_eq!(std::fs::read_to_string(&bak).unwrap(), "older");
    let kept = std::fs::read_to_string(d.path().join("config.yml.bak2")).unwrap();
    assert_eq!(kept, odd);
    assert!(!d.path().join("config.yml.bak3").exists(), "then in place");
}

#[test]
fn typed_hours_count_as_unsaved_until_enter() {
    let mut app = gpui::TestAppContext::single();
    let d = tempfile::tempdir().unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    let unsaved = |cx: &mut VisualTestContext| cx.update(|_, cx| crate::unsaved::names(cx));
    page.update_in(cx, |p, window, cx| {
        p.select_cell("labour".into(), date(2026, 12, 21), window, cx);
        p.hours.update(cx, |h, cx| h.focus(window, cx));
    });
    assert!(unsaved(cx).is_empty());
    page.update_in(cx, |p, window, cx| {
        p.hours.update(cx, |h, cx| h.insert("1.5", window, cx));
    });
    cx.run_until_parked();
    assert_eq!(unsaved(cx), ["timesheet hours"]);
    let lost = page.read_with(cx, |p, cx| p.lost(cx));
    assert_eq!(lost[0].text, "1.5");
    assert!(lost[0].name.ends_with("labour on 21 Dec 2026"));
    page.update(cx, |p, cx| p.apply_hours(cx));
    assert!(unsaved(cx).is_empty());
}
