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

        page.update(cx, |p, cx| {
            p.view = DevopsView::Aws;
            p.aws = Some(Ok(AwsStatus {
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
        });
        scrolls("AWS", page, cx);
    });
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
