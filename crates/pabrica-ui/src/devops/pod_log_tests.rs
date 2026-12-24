//! The open pod's log by key and wheel, in both key styles.

use gpui::{Entity, VisualTestContext, point, px, size};

use super::*;
use crate::keymap::{KeymapStyle, apply, bind};

fn lines(from: usize, n: usize) -> Vec<PodLogLine> {
    let line = |i: usize| PodLogLine {
        at: None,
        container: "api".into(),
        // Every seventh one wraps, so the rows differ in height.
        text: format!(
            "{i} {}",
            "word ".repeat(if i.is_multiple_of(7) { 90 } else { 3 })
        ),
    };
    (from..from + n).map(line).collect()
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    for _ in 0..2 {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }
}

fn shown(i: usize, cx: &mut VisualTestContext) -> bool {
    let row = cx.debug_bounds(format!("pod-line-{i}").leak());
    let log = cx.debug_bounds("devops-pod-log").unwrap();
    row.is_some_and(|r| r.bottom() <= log.bottom() + px(1.) && r.bottom() > log.top())
}

/// A page with a pod's log of `n` lines open, in each key style.
fn on_log(n: usize, run: fn(&Entity<DevopsPage>, &mut VisualTestContext)) {
    let test = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            for style in [KeymapStyle::Default, KeymapStyle::Vim] {
                let engine = pabrica_core::fixtures::FakeEngine::start();
                let mut app = gpui::TestAppContext::single();
                app.update(|cx| {
                    gpui_component::init(cx);
                    bind(cx);
                });
                let (page, cx) =
                    app.add_window_view(|window, cx| DevopsPage::new(engine, window, cx));
                cx.simulate_resize(size(px(1400.), px(900.)));
                page.update_in(cx, |p, window, cx| {
                    apply(&Default::default(), style, cx);
                    p.view = DevopsView::Kubernetes;
                    p.open_pod = Some(("dev".into(), "doors".into(), "doors-api".into()));
                    p.pod_log.add(lines(0, n));
                    window.focus(&p.focus, cx);
                });
                draw(cx);
                run(&page, cx);
            }
        });
    test.unwrap().join().unwrap();
}

fn press(key: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(key);
    draw(cx);
}

fn state(page: &Entity<DevopsPage>, cx: &mut VisualTestContext) -> (usize, bool) {
    page.read_with(cx, |p, _| (p.pod_log.cursor(), p.pod_log.following()))
}

#[test]
fn a_long_pod_log_draws_only_the_lines_near_the_view() {
    on_log(3000, |_, cx| {
        assert!(shown(2999, cx), "it opens at its end");
        let drawn = (0..3000)
            .filter(|i| cx.debug_bounds(format!("pod-line-{i}").leak()).is_some())
            .count();
        assert!(drawn < 400, "{drawn} lines drawn");
    });
}

#[test]
fn the_keys_move_the_cursor_in_a_long_pod_log_and_the_end_follows_again() {
    on_log(500, |page, cx| {
        assert_eq!(state(page, cx), (499, true));
        press("k", cx);
        assert_eq!(state(page, cx), (498, false), "up stops following");
        press("ctrl-u", cx);
        let (half, _) = state(page, cx);
        assert!(half < 495 && shown(half, cx), "{half}");
        // Up past the first line in view: the log scrolls with the cursor.
        for _ in 0..60 {
            press("k", cx);
        }
        assert_eq!(state(page, cx), (half - 60, false));
        assert!(shown(half - 60, cx));
        press("j", cx);
        assert_eq!(state(page, cx).0, half - 59);
        press("g g", cx);
        assert_eq!(state(page, cx), (0, false));
        assert!(shown(0, cx));
        press("ctrl-d", cx);
        let (down, _) = state(page, cx);
        assert!(down > 3 && shown(down, cx), "{down}");
        press("shift-g", cx);
        assert_eq!(state(page, cx), (499, true));
        assert!(shown(499, cx));
    });
}

#[test]
fn new_pod_lines_keep_the_end_in_view_only_while_it_follows() {
    on_log(2990, |page, cx| {
        page.update(cx, |p, cx| {
            p.pod_log.add(lines(2990, 5));
            cx.notify();
        });
        draw(cx);
        assert_eq!(state(page, cx), (2994, true));
        assert!(shown(2994, cx));
        press("k", cx);
        press("k", cx);
        // 95 more than it keeps: the cursor's line has a lower number now.
        page.update(cx, |p, cx| {
            p.pod_log.add(lines(2995, 100));
            cx.notify();
        });
        draw(cx);
        assert_eq!(state(page, cx), (2992 - 95, false));
        assert!(shown(2992 - 95, cx), "the same line is in view");
        page.read_with(cx, |p, _| {
            assert!(p.pod_log.lines()[2992 - 95].text.starts_with("2992 "));
            assert_eq!(p.pod_log.lines().len(), 3000);
        });
    });
}

#[test]
fn the_wheel_pauses_the_pod_log_and_its_end_follows_again() {
    on_log(500, |page, cx| {
        let at = cx.debug_bounds("devops-pod-log").unwrap().center();
        let mut wheel = |dy: f32| {
            cx.simulate_event(gpui::ScrollEvent {
                position: at,
                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(dy))),
                ..Default::default()
            });
            draw(cx);
            (state(page, cx).1, shown(499, cx))
        };
        assert_eq!(wheel(300.), (false, false), "up");
        assert_eq!(wheel(-20.), (false, false), "not at the end yet");
        assert_eq!(wheel(-900.), (true, true), "the end");
    });
}

#[test]
fn a_pod_log_with_no_times_is_not_added_to_itself() {
    on_log(50, |page, cx| {
        press("k", cx);
        for n in [50, 51] {
            page.update(cx, |p, cx| {
                p.pod_log.replace(lines(0, n));
                cx.notify();
            });
            draw(cx);
            page.read_with(cx, |p, _| {
                assert_eq!(p.pod_log.lines().len(), n);
                assert_eq!(p.pod_log.list.item_count(), n);
            });
            assert_eq!(state(page, cx), (48, false));
        }
    });
}
