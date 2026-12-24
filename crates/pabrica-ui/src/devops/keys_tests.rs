//! What DevOps does by key alone, in both key styles.

use gpui::{AppContext as _, Entity, VisualTestContext, px, size};
use pabrica_core::devops::{AwsStatus, LogGroupStatus};

use super::*;

/// The page alone in a window of 1100 by 500.
fn on_devops(check: impl Fn(&Entity<DevopsPage>, &mut VisualTestContext) + Send + 'static) {
    crate::link_picker::on_page(
        |window, cx| {
            let engine = pabrica_core::fixtures::FakeEngine::start();
            cx.new(|cx| DevopsPage::new(engine, window, cx))
        },
        move |page, cx| {
            cx.simulate_resize(size(px(1100.), px(500.)));
            draw(cx);
            check(page, cx);
        },
    );
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

fn press(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    draw(cx);
}

fn offset(page: &Entity<DevopsPage>, cx: &mut VisualTestContext) -> gpui::Pixels {
    page.update(cx, |p, _| -p.body_scroll().offset().y)
}

/// Presses every key that scrolls, from the top of a body that is longer than the view.
fn scrolls(what: &str, page: &Entity<DevopsPage>, cx: &mut VisualTestContext) {
    draw(cx);
    let end = page.update(cx, |p, _| p.body_scroll().max_offset().y);
    assert!(end > px(100.), "{what} is too short for this test: {end:?}");
    for (down, up) in [
        ("j", "k"),
        ("ctrl-d", "ctrl-u"),
        ("d", "u"),
        ("pagedown", "pageup"),
    ] {
        press(down, cx);
        assert!(offset(page, cx) > px(0.), "{what}: {down}");
        press(up, cx);
        assert_eq!(offset(page, cx), px(0.), "{what}: {up}");
    }
    press("shift-g", cx);
    assert_eq!(offset(page, cx), end, "{what}: G");
    press("g g", cx);
    assert_eq!(offset(page, cx), px(0.), "{what}: g g");
}

fn metrics(title: &str, panels: usize) -> metrics::MetricFile {
    let panel = |i| pabrica_config::MetricsPanel {
        title: format!("Panel {i}"),
        ..serde_json::from_value(serde_json::json!({ "title": "", "query": "up" })).unwrap()
    };
    let board = pabrica_config::MetricsDashboard {
        title: title.into(),
        environment: Some("dev".into()),
        range: "1h".into(),
        refresh_secs: 0,
        panels: (0..panels).map(panel).collect(),
    };
    (format!("{title}.yaml").into(), Ok(board))
}

#[test]
fn a_dashboard_and_the_aws_view_scroll_by_key() {
    on_devops(|page, cx| {
        page.update(cx, |p, cx| {
            p.view = DevopsView::Dashboards;
            p.metric_files = vec![metrics("a", 24), metrics("b", 24)];
            p.metrics_pick = Some(0);
            cx.notify();
        });
        scrolls("A metrics dashboard", page, cx);
        press("shift-g", cx);
        page.update(cx, |p, cx| p.show_metrics(1, cx));
        draw(cx);
        assert_eq!(offset(page, cx), px(0.), "another one starts at its top");

        page.update(cx, |p, cx| {
            p.metrics_pick = None;
            p.metric_files.clear();
            p.cfg.dashboards = vec![pabrica_config::Dashboard {
                name: "Doors".into(),
                panels: vec![Default::default(); 24],
            }];
            p.last_dashboard = Some(0);
            cx.notify();
        });
        scrolls("A log dashboard", page, cx);

        page.update(cx, |p, cx| p.fill_for_test(cx));
        scrolls("AWS", page, cx);
    });
}

impl DevopsPage {
    pub(crate) fn scrolled_for_test(&mut self) -> f32 {
        self.body_scroll().offset().y.into()
    }

    /// A view that is longer than the window.
    pub(crate) fn fill_for_test(&mut self, cx: &mut Context<Self>) {
        self.view = DevopsView::Aws;
        self.aws = Some(Ok(AwsStatus {
            env: "dev".into(),
            profile: String::new(),
            region: String::new(),
            signed_in: true,
            error: None,
            groups: (0..40)
                .map(|i| LogGroupStatus {
                    name: format!("group {i}"),
                    last_event: None,
                    error: None,
                })
                .collect(),
        }));
        cx.notify();
    }
}

#[test]
fn manage_and_its_form_scroll_by_key() {
    on_devops(|page, cx| {
        page.update_in(cx, |p, window, cx| {
            p.long_manage(false, window, cx);
            window.focus(&p.focus, cx);
        });
        scrolls("Manage", page, cx);
        page.update_in(cx, |p, window, cx| {
            p.long_manage(true, window, cx);
            window.focus(&p.focus, cx);
        });
        scrolls("The form", page, cx);
        // A box of the form keeps the letters, so the page keys scroll from there.
        let title = page.read_with(cx, |p, cx| p.editor_title(cx));
        cx.update(|window, cx| window.focus(&title, cx));
        press("pagedown", cx);
        assert!(offset(page, cx) > px(0.));
    });
}

fn open(cx: &mut VisualTestContext) -> bool {
    crate::link_picker::is_open(cx)
}

fn log_line(message: &str, trace: Option<&str>) -> LogLine {
    serde_json::from_value(serde_json::json!({
        "at": "2026-12-24T10:00:00Z", "source": "dev", "group": "api",
        "message": message, "trace": trace
    }))
    .unwrap()
}

#[test]
fn enter_opens_the_trace_of_the_cursors_line_and_t_lists_them_all() {
    on_devops(|page, cx| {
        let asked = |cx: &mut VisualTestContext| {
            crate::link_picker::settle_engine(cx);
            draw(cx);
            page.read_with(cx, |p, _| p.trace.as_ref().map(|(id, _)| id.clone()))
        };
        page.update(cx, |p, cx| {
            p.view = DevopsView::Logs;
            p.cfg = serde_json::from_value(serde_json::json!({
                "environments": [{ "name": "dev", "log_groups": ["api"] }]
            }))
            .unwrap();
            p.logs = Some(Ok(LogResult {
                errors: vec!["one group failed".into()],
                lines: vec![
                    log_line(&"a long first line ".repeat(60), Some("trace-1")),
                    log_line("no trace", None),
                    log_line("last", Some("trace-2")),
                ],
                ..Default::default()
            }));
            cx.notify();
        });
        draw(cx);
        press("enter", cx);
        assert_eq!(
            asked(cx).as_deref(),
            Some("trace-1"),
            "the cursor starts there"
        );
        press("escape", cx);
        assert_eq!(asked(cx), None);
        press("shift-g enter", cx);
        assert_eq!(asked(cx).as_deref(), Some("trace-2"));
        press("escape", cx);
        press("shift-g k enter", cx);
        assert_eq!(asked(cx), None, "that line has none");
        press("t", cx);
        assert!(open(cx));
        press("j enter", cx);
        assert_eq!(asked(cx).as_deref(), Some("trace-2"));
    });
}

fn pods(page: &Entity<DevopsPage>, cx: &mut VisualTestContext) {
    let pod = |ns: &str, name: &str, restarts: u32| {
        serde_json::json!({ "context": "dev", "namespace": ns, "name": name, "ready": "1/1",
            "status": "Running", "restarts": restarts })
    };
    let list = serde_json::json!({ "pods": [
        pod("doors", "api-0", 2), pod("doors", "worker-0", 9), pod("lifts", "car-0", 5)
    ], "errors": [] });
    page.update(cx, |p, cx| {
        p.view = DevopsView::Kubernetes;
        p.pods = Some(serde_json::from_value(list).unwrap());
        p.sync_table(cx);
        cx.notify();
    });
    draw(cx);
}

fn names(page: &Entity<DevopsPage>, cx: &mut VisualTestContext) -> Vec<String> {
    page.read_with(cx, |p, cx| {
        let t = p.table.read(cx).delegate();
        let name = |ix| match t.row(ix) {
            Some(kube_table::RowRef::Item(r)) => r.name.clone(),
            _ => String::new(),
        };
        (0..t.lines.len()).map(name).collect()
    })
}

#[test]
fn s_sorts_the_pod_table_by_a_column_and_again_turns_it_round() {
    on_devops(|page, cx| {
        pods(page, cx);
        for from in ["", "t"] {
            press(from, cx);
            press("s", cx);
            assert!(open(cx));
            press("/ r e s t a r t s enter", cx);
            assert!(!open(cx));
            assert_eq!(names(page, cx), ["api-0", "car-0", "worker-0"]);
            press("s / r e s t a r t s enter", cx);
            assert_eq!(names(page, cx), ["worker-0", "car-0", "api-0"]);
            press("s / n o space s o r t enter", cx);
            page.read_with(cx, |p, cx| {
                assert_eq!(p.table.read(cx).delegate().sort, None)
            });
        }
    });
}

#[test]
fn a_star_key_stars_the_pod_with_the_cursor_or_its_namespace() {
    on_devops(|page, cx| {
        pods(page, cx);
        let stars = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, _| {
                let all = p.cfg.kube.favourites.iter();
                all.map(|f| format!("{}/{}", f.namespace, f.name))
                    .collect::<Vec<_>>()
            })
        };
        press("*", cx);
        assert!(!open(cx), "no row is selected");
        press("t j *", cx);
        assert!(open(cx));
        press("enter", cx);
        assert_eq!(stars(cx), ["doors/worker"]);
        press("*", cx);
        press("enter", cx);
        assert!(stars(cx).is_empty(), "the same key takes it off");
        press("* 2", cx);
        assert_eq!(stars(cx), ["doors/*"]);
        press("* enter", cx);
        assert!(stars(cx).is_empty());
    });
}

#[test]
fn the_row_with_the_cursor_is_kept_when_the_list_changes_and_no_pod_opens() {
    on_devops(|page, cx| {
        pods(page, cx);
        press("t j", cx);
        assert_eq!(names(page, cx)[1], "worker-0");
        // As after a click, which opens the row it selects.
        cx.simulate_mouse_move(gpui::point(px(5.), px(5.)), None, Default::default());
        page.update(cx, |p, cx| {
            p.pods.as_mut().unwrap().pods.remove(0);
            p.sync_table(cx);
        });
        draw(cx);
        page.read_with(cx, |p, cx| {
            let t = p.table.read(cx);
            assert_eq!(t.selected_row(), Some(0));
            assert_eq!(p.open_pod, None);
            assert!(p.kept_rows.is_empty());
        });
        assert_eq!(names(page, cx)[0], "worker-0");
    });
}

#[test]
fn the_shared_keys_move_the_pod_table_that_has_the_keys() {
    on_devops(|page, cx| {
        pods(page, cx);
        let at = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, cx| p.table.read(cx).selected_row())
        };
        press("t", cx);
        for (down, up) in [("shift-g", "g g"), ("d", "u"), ("ctrl-d", "ctrl-u")] {
            press(down, cx);
            assert_eq!(at(cx), Some(2), "{down}");
            press(up, cx);
            assert_eq!(at(cx), Some(0), "{up}");
        }
    });
}

#[test]
fn f_shows_one_line_of_a_chart_and_shift_f_adds_another() {
    on_devops(|page, cx| {
        page.update(cx, |p, cx| {
            p.view = DevopsView::Dashboards;
            p.metric_files = vec![metrics("a", 2)];
            p.metrics_pick = Some(0);
            let line = |name: &str| pabrica_core::devops::MetricSeries {
                legend: name.into(),
                points: vec![(0, 1.), (60, 2.)],
            };
            for at in 0..2 {
                let all = vec![line("red"), line("green"), line("blue")];
                p.metrics_data.insert((at, metrics::Part::Lines), Ok(all));
            }
            cx.notify();
        });
        draw(cx);
        let on = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, _| {
                let pick = p.metrics_legend.get(&1).cloned().unwrap_or_default();
                ["red", "green", "blue"].map(|n| pick.shows(n))
            })
        };
        // The second line of the second chart.
        press("f", cx);
        assert!(open(cx));
        press("5", cx);
        assert_eq!(on(cx), [false, true, false]);
        press("shift-f", cx);
        press("6", cx);
        assert_eq!(on(cx), [false, true, true]);
        press("escape", cx);
        assert_eq!(on(cx), [true; 3]);
    });
}

#[test]
fn tab_scrolls_the_long_forms_to_the_box_that_has_the_keys() {
    on_devops(|page, cx| {
        for form in [false, true] {
            page.update_in(cx, |p, window, cx| {
                p.long_manage(form, window, cx);
                window.focus(&p.focus, cx);
            });
            draw(cx);
            let scroll = page.update(cx, |p, _| p.body_scroll());
            for key in ["tab", "shift-tab"] {
                let (rows, far) = crate::tab_scroll::walk(key, 150, &scroll, cx);
                assert!(rows > 30 && far > px(150.), "{form} {key}: {rows} {far:?}");
            }
            // The keys that scroll still move it away.
            let was = offset(page, cx);
            press("pageup pageup pageup", cx);
            assert!(offset(page, cx) < was);
        }
        page.update_in(cx, |p, window, cx| {
            p.manage = None;
            p.view = DevopsView::Dashboards;
            p.cfg.dashboards = vec![pabrica_config::Dashboard {
                name: "Doors".into(),
                panels: vec![Default::default(); 24],
            }];
            p.last_dashboard = Some(0);
            window.focus(&p.focus, cx);
        });
        draw(cx);
        let scroll = page.update(cx, |p, _| p.body_scroll());
        let (rows, far) = crate::tab_scroll::walk("tab", 30, &scroll, cx);
        assert!(rows > 15 && far > px(300.), "{rows} {far:?}");
    });
}

#[test]
fn the_menu_key_opens_the_menu_of_the_log_line_with_the_cursor() {
    on_devops(|page, cx| {
        page.update(cx, |p, cx| {
            p.view = DevopsView::Logs;
            p.cfg = serde_json::from_value(serde_json::json!({
                "environments": [{ "name": "dev", "log_groups": ["api"] }]
            }))
            .unwrap();
            p.logs = Some(Ok(LogResult {
                lines: vec![log_line("one", None), log_line("two", None)],
                ..Default::default()
            }));
            cx.notify();
        });
        draw(cx);
        press("j", cx);
        let copied = crate::tab_scroll::menu_copies("j enter", cx);
        assert_eq!(copied.as_deref(), Some("two"));
    });
}

#[test]
fn the_menu_key_opens_the_menu_of_the_pod_table_row() {
    on_devops(|page, cx| {
        pods(page, cx);
        press("t", cx);
        let name = page.read_with(cx, |p, cx| {
            let t = p.table.read(cx);
            match t.delegate().row(t.selected_row().unwrap()) {
                Some(kube_table::RowRef::Item(r)) => r.name.clone(),
                _ => unreachable!(),
            }
        });
        let copied = crate::tab_scroll::menu_copies("j enter", cx);
        assert_eq!(copied, Some(name));
    });
}

#[test]
fn the_menu_key_lists_the_rows_of_a_dashboard() {
    use crate::tab_scroll::menu_copies;
    on_devops(|page, cx| {
        page.update(cx, |p, cx| {
            p.view = DevopsView::Dashboards;
            p.cfg = serde_json::from_value(serde_json::json!({
                "environments": [{ "name": "dev", "log_groups": ["api"] }]
            }))
            .unwrap();
            p.cfg.dashboards = vec![pabrica_config::Dashboard {
                name: "Doors".into(),
                panels: vec![Default::default(); 2],
            }];
            p.last_dashboard = Some(0);
            cx.notify();
        });
        draw(cx);
        assert_eq!(menu_copies("enter enter", cx), None, "nothing to copy");
        page.update(cx, |p, cx| {
            let pod = serde_json::json!({ "pods": [{ "context": "dev", "namespace": "doors",
                "name": "api-0", "ready": "1/1", "status": "Running", "restarts": 2 }], "errors": [] });
            let pods = serde_json::from_value(pod).unwrap();
            p.panels.insert((0, 1), PanelData::Pods(pods));
            let logs = LogResult {
                lines: vec![log_line("one", None), log_line("two", Some("trace-2"))],
                ..Default::default()
            };
            p.panels.insert((0, 0), PanelData::Logs(logs));
            cx.notify();
        });
        let line = copy::log_line_text(&log_line("two", None));
        for (pick, copied) in [
            ("enter enter", "one"),
            ("j enter j enter", line.as_str()),
            ("j enter j j enter", "trace-2"),
            ("shift-g enter enter", "api-0"),
            (
                "shift-g enter j enter",
                "doors\tapi-0\t1/1\tRunning\t2\t-\t",
            ),
        ] {
            let got = menu_copies(pick, cx);
            assert_eq!(got.as_deref(), Some(copied), "{pick}");
        }
    });
}

#[test]
fn a_trace_id_is_copied_by_key_from_the_trace() {
    on_devops(|page, cx| {
        page.update(cx, |p, cx| {
            p.view = DevopsView::Logs;
            p.cfg = serde_json::from_value(serde_json::json!({
                "environments": [{ "name": "dev", "log_groups": ["api"] }]
            }))
            .unwrap();
            let result = LogResult {
                lines: vec![log_line("one", Some("trace-1"))],
                ..Default::default()
            };
            p.trace = Some(("trace-1".into(), Ok(result)));
            cx.notify();
        });
        let copied = crate::tab_scroll::menu_copies("j j j enter", cx);
        assert_eq!(copied.as_deref(), Some("trace-1"));
    });
}

/// Answers the first log search with one line, and each later one with a line more.
fn log_engine() -> pabrica_core::EngineHandle {
    use pabrica_core::{Command, EngineError, EngineHandle, ErrorCode, Reply};
    let (handle, inbox) = EngineHandle::channel();
    std::thread::spawn(move || {
        let mut asked = 0;
        while let Ok(env) = inbox.requests.recv() {
            let _ = env.reply.send(match env.command {
                Command::DevopsLogsQuery(q) => {
                    asked += 1;
                    let live = q.since.is_some() && q.mode == LogMode::Filter;
                    let lines = (0..asked)
                        .map(|i| LogLine {
                            event: live.then(|| i.to_string()),
                            ..log_line(&format!("line {i}"), None)
                        })
                        .collect();
                    match live == (asked > 1) {
                        true => Ok(Reply::Logs(Box::new(LogResult::new(vec![lines], vec![])))),
                        false => Err(EngineError::new(ErrorCode::Internal, "the wrong read")),
                    }
                }
                _ => Err(EngineError::new(ErrorCode::NotFound, "not in this test")),
            });
        }
    });
    handle
}

#[test]
fn live_logs_are_opt_in_and_the_link_of_a_line_is_on_y() {
    on_devops(|page, cx| {
        page.update(cx, |p, cx| {
            p.view = DevopsView::Logs;
            p.cfg = serde_json::from_value(serde_json::json!({
                "environments": [{ "name": "dev", "log_groups": ["api"],
                    "aws": { "profile": "dev", "region": "us-east-1" } }]
            }))
            .unwrap();
            p.logs = Some(Ok(LogResult {
                lines: vec![log_line("one", None), log_line("two", None)],
                ..Default::default()
            }));
            cx.notify();
        });
        draw(cx);
        assert!(
            !page.read_with(cx, |p, _| p.is_live()),
            "off until I turn it on"
        );
        press("j y", cx);
        let link = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
        assert!(
            link.starts_with("https://us-east-1.console.aws.amazon.com/cloudwatch/"),
            "{link}"
        );
        assert!(link.contains("/log-group/api/log-events"), "{link}");

        page.update(cx, |p, _| p.engine = log_engine());
        let end = |cx: &mut VisualTestContext| {
            crate::link_picker::settle_engine(cx);
            draw(cx);
            page.read_with(cx, |p, _| {
                (
                    p.lines_cursor + 1,
                    p.lines_of(LinesOf::Results).len(),
                    p.is_live(),
                )
            })
        };
        press("alt-f", cx);
        assert_eq!(end(cx), (1, 1, true), "the search");
        page.update(cx, |p, cx| p.read_live(cx));
        assert_eq!(
            end(cx),
            (2, 2, true),
            "only the new line, and the cursor goes along"
        );
        press("k", cx);
        page.update(cx, |p, cx| p.read_live(cx));
        assert_eq!(
            end(cx),
            (1, 3, true),
            "off the newest line, the cursor does not move"
        );
        press("alt-f", cx);
        page.update(cx, |p, cx| p.read_live(cx));
        assert_eq!(end(cx), (1, 3, false), "the same key ends it");
    });
}
