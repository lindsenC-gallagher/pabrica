//! What the Logs page does by key alone, in both key styles.

use gpui::{Entity, VisualTestContext, px, size};
use pabrica_core::{LogGroupInfo, S3Listing};
use pabrica_logs::view::settings::LogSettings;

use super::*;

/// The page with one log open, in a small window.
fn on_log(
    text: &'static str,
    check: impl Fn(&Entity<LogsPage>, &mut VisualTestContext) + Send + 'static,
) {
    crate::link_picker::on_page(
        |window, cx| {
            let engine = pabrica_core::fixtures::FakeEngine::start();
            cx.new(|cx| LogsPage::new(engine, window, cx))
        },
        move |page, cx| {
            cx.simulate_resize(size(px(1100.), px(600.)));
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("a.log");
            std::fs::write(&file, text).unwrap();
            page.update(cx, |p, cx| {
                p.dir = dir.path().join("settings");
                p.settings = LogSettings::default();
                p.shown = true;
                assert!(p.open_path(&file, cx));
            });
            draw(cx);
            check(page, cx);
        },
    );
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..5 {
        cx.executor().advance_clock(TICK * 2);
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(3));
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

fn press(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    draw(cx);
}

/// The cursor's line, the line in the detail, and whether the log has the keys.
fn at(page: &Entity<LogsPage>, cx: &mut VisualTestContext) -> (Option<usize>, Option<usize>, bool) {
    cx.update(|window, cx| {
        let p = page.read(cx);
        let d = &p.active_tab().unwrap().read(cx).doc;
        (d.selected_line, d.detail_line, p.focus.is_focused(window))
    })
}

const LINES: &str = "2026-12-24 10:00:00 INFO one user=ann request=7f3a9c1e-1111\n2026-12-24 10:00:01 INFO two user=bob request=7f3a9c1e-2222\n2026-12-24 10:00:02 INFO three user=ann request=7f3a9c1e-1111\n";

#[test]
fn enter_shows_the_detail_of_the_line_and_then_scrolls_it() {
    on_log(LINES, |page, cx| {
        press("j j", cx);
        let line = at(page, cx).0;
        press("enter", cx);
        assert_eq!(at(page, cx), (line, line, true));
        press("k", cx);
        let up = line.map(|l| l - 1);
        assert_eq!(at(page, cx), (up, up, true), "the detail goes along");
        press("enter", cx);
        assert_eq!(at(page, cx), (up, up, false), "the detail has the keys");
        press("j", cx);
        assert_eq!(at(page, cx).0, up, "and they scroll it");
        press("escape", cx);
        assert_eq!(at(page, cx), (up, up, true));
        press("escape", cx);
        assert_eq!(at(page, cx), (up, None, true));
    });
}

#[test]
fn f_shows_only_the_lines_with_a_value_and_traces_the_request() {
    on_log(LINES, |page, cx| {
        press("g g f", cx);
        assert!(crate::link_picker::is_open(cx));
        press("/ s h o w space u s e r space a n n enter", cx);
        assert!(!crate::link_picker::is_open(cx));
        let shown = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, cx| p.active_tab().unwrap().read(cx).doc.row_count())
        };
        assert_eq!(shown(cx), 2);
        assert_eq!(page.read_with(cx, |p, _| p.side), Some(Side::Filters));
        // The rule in the panel, off and on again.
        press("1 enter", cx);
        assert_eq!(shown(cx), 3);
        press("space", cx);
        assert_eq!(shown(cx), 2);
        press("1", cx);
        assert_eq!(page.read_with(cx, |p, _| p.side), None);
        assert!(at(page, cx).2, "the log has the keys again");

        press("f / t r a c e enter", cx);
        assert_eq!(page.read_with(cx, |p, _| p.side), Some(Side::Trace));
        assert!(!at(page, cx).2, "the panel has the keys");
        press("g g shift-g", cx);
        press("space", cx);
        assert_eq!(at(page, cx).0, Some(2), "the last line of the trace");
        assert!(!at(page, cx).2);
        press("k enter", cx);
        assert!(at(page, cx).2, "Enter goes on to the log");
        assert_eq!(at(page, cx).0, Some(0));
    });
}

#[test]
fn only_an_id_is_offered_for_a_trace() {
    let text = "2026-12-24T10:00:00.000Z INFO [doors-api] took 14 ms requestId=7f3a9c1e-1111 path=/schedules/2";
    let parsed = pabrica_logs::parse::parse_line(text, pabrica_logs::parse::LogFormat::Iso8601);
    let picks = logic::picks(text, &parsed);
    assert_eq!(logic::ids(&picks), ["7f3a9c1e-1111"]);
    assert!(picks[0].field.is_some(), "the fields come first");
}

#[test]
fn a_side_panel_that_is_longer_than_the_window_scrolls_with_its_cursor() {
    on_log(LINES, |page, cx| {
        page.update(cx, |p, cx| {
            for i in 0..60 {
                let rule = Rule::simple(
                    pabrica_logs::filter::RuleAction::Highlight,
                    pabrica_logs::filter::Target::Line,
                    pabrica_logs::filter::Op::Contains,
                    &format!("word {i}"),
                );
                p.add_rule(rule, cx);
            }
        });
        press("1", cx);
        let y = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, _| (p.side_rows.at, -p.side_rows.scroll.offset().y))
        };
        assert_eq!(y(cx), (0, px(0.)));
        press("shift-g", cx);
        let (last, down) = y(cx);
        assert!(last == 59 && down > px(500.), "{down:?}");
        press("g g", cx);
        assert_eq!(y(cx), (0, px(0.)));
        for (there, back) in [("ctrl-d", "ctrl-u"), ("d", "u"), ("pagedown", "pageup")] {
            press(there, cx);
            assert!(y(cx).0 >= 10, "{there}");
            press(back, cx);
            assert_eq!(y(cx), (0, px(0.)), "{back}");
        }
        let _ = crate::cursor_walk::cursor(cx).expect("the cursor shows");
    });
}

/// In a short window the panel shows only a part of its form.
#[test]
fn a_side_panel_with_no_rows_scrolls_by_key() {
    on_log(LINES, |page, cx| {
        cx.simulate_resize(size(px(1100.), px(260.)));
        press("1", cx);
        let y =
            |cx: &mut VisualTestContext| page.read_with(cx, |p, _| p.side_rows.scroll.offset().y);
        press("j j", cx);
        assert!(y(cx) < px(0.));
        press("g g", cx);
        assert_eq!(y(cx), px(0.));
    });
}

#[test]
fn a_wrapped_line_does_not_hold_the_cursor_and_a_tall_one_is_read_to_its_end() {
    let tall: &'static str = format!("first\n{}\nlast\n", "word ".repeat(4000)).leak();
    on_log(tall, |page, cx| {
        press("w", cx);
        let top = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, cx| p.active_tab().unwrap().read(cx).doc.top_row)
        };
        press("g g", cx);
        assert_eq!(at(page, cx).0, Some(0));
        press("j", cx);
        assert_eq!(at(page, cx).0, Some(1));
        let (mut was, mut steps) = (top(cx), 0);
        while at(page, cx).0 == Some(1) {
            press("j", cx);
            assert!(top(cx) <= was + 1, "a row at a time");
            (was, steps) = (top(cx), steps + 1);
            assert!(steps < 600);
        }
        assert!(steps > 20, "{steps}");
        assert_eq!(at(page, cx).0, Some(2));
        press("k k", cx);
        assert!(at(page, cx).0 == Some(1) && top(cx) < was, "up again");
    });
}

fn group(name: String) -> LogGroupInfo {
    serde_json::from_value(serde_json::json!({ "name": name, "starred": false })).unwrap()
}

#[test]
fn a_log_group_is_ticked_and_starred_by_key() {
    on_log(LINES, |page, cx| {
        page.update(cx, |p, _| {
            p.cloud.form.env = Some("dev".into());
            p.cloud
                .set_groups((0..60).map(|i| group(format!("g{i:02}"))).collect());
        });
        press("alt-c", cx);
        page.update(cx, |p, _| {
            p.cloud.form.env = Some("dev".into());
            p.cloud
                .set_groups((0..60).map(|i| group(format!("g{i:02}"))).collect());
        });
        let ticked =
            |cx: &mut VisualTestContext| page.read_with(cx, |p, _| p.cloud.form.ticked.clone());
        press("down space j enter", cx);
        assert_eq!(ticked(cx), ["g00", "g01"]);
        press("k space", cx);
        assert_eq!(ticked(cx), ["g01"]);
        press("shift-g", cx);
        crate::cursor_walk::cursor(cx).expect("the last one shows");
        press("*", cx);
        let starred = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, _| p.cloud.cfg.starred_groups("dev").to_vec())
        };
        assert_eq!(starred(cx), ["g59"]);
        assert_eq!(
            page.read_with(cx, |p, _| p.cloud_rows.at),
            0,
            "it is first now"
        );
        press("*", cx);
        assert!(starred(cx).is_empty(), "the same one");
        // The filter, and back to the list.
        press("/ g 5 enter space", cx);
        assert_eq!(ticked(cx), ["g01", "g50"]);
        press("alt-c", cx);
        assert!(!page.read_with(cx, |p, _| p.cloud_open));
        assert!(at(page, cx).2);
    });
}

#[test]
fn an_s3_folder_opens_and_an_object_is_ticked_by_key() {
    on_log(LINES, |page, cx| {
        press("alt-c alt-n", cx);
        let list = |prefix: &str| -> S3Listing {
            serde_json::from_value(serde_json::json!({
                "bucket": "logs", "prefix": prefix, "region": "", "truncated": false,
                "folders": [format!("{prefix}sub/")],
                "objects": [
                    { "key": format!("{prefix}a.gz"), "size": 1 },
                    { "key": format!("{prefix}b.gz"), "size": 1 }
                ]
            }))
            .unwrap()
        };
        page.update(cx, |p, cx| {
            p.s3.set_listing(list("edge/"));
            cx.notify();
        });
        press("down j j enter j space k space", cx);
        let ticked = page.read_with(cx, |p, _| p.s3.ticked().to_vec());
        assert_eq!(ticked, ["edge/b.gz"]);
        press("k enter", cx);
        let place = page.read_with(cx, |p, cx| p.s3.place.read(cx).value().to_string());
        assert_eq!(place, "logs/edge/sub/", "the folder is asked for");
        page.update(cx, |p, cx| {
            p.s3.set_listing(list("edge/sub/"));
            cx.notify();
        });
        press("g g enter", cx);
        let place = page.read_with(cx, |p, cx| p.s3.place.read(cx).value().to_string());
        assert_eq!(place, "logs/edge/", "and the one above");
    });
}

#[test]
fn a_button_that_has_the_keys_keeps_its_enter() {
    on_log(LINES, |page, cx| {
        page.update(cx, |p, cx| {
            let rule = Rule::simple(
                pabrica_logs::filter::RuleAction::Highlight,
                pabrica_logs::filter::Target::Line,
                pabrica_logs::filter::Op::Contains,
                "ann",
            );
            p.add_rule(rule, cx);
        });
        press("j", cx);
        // From the panel, Tab gets to the button of the rule.
        press("1 tab", cx);
        let on = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, cx| {
                p.active_tab().unwrap().read(cx).doc.rules.rules[0].enabled
            })
        };
        assert!(on(cx));
        press("enter", cx);
        // A button is pressed when the key comes up.
        let keystroke = gpui::Keystroke::parse("enter").unwrap();
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        draw(cx);
        assert!(!on(cx), "Enter pressed the button, once");
        assert_eq!(at(page, cx).1, None, "no detail opened");
    });
}

#[test]
fn tab_scrolls_the_panels_and_the_toolbar_of_a_short_window() {
    on_log(LINES, |page, cx| {
        cx.simulate_resize(size(px(1100.), px(300.)));
        press("alt-c", cx);
        press("escape", cx);
        for alt_n in [false, true] {
            if alt_n {
                press("alt-n", cx);
            }
            page.update_in(cx, |p, w, cx| w.focus(&p.cloud_focus, cx));
            let scroll = page.read_with(cx, |p, _| p.cloud_scroll.clone());
            for key in ["tab", "shift-tab"] {
                let (rows, far) = in_panel(page, |p| &p.cloud_focus, key, &scroll, cx);
                assert!(rows > 4 && far > px(20.), "{alt_n} {key}: {rows} {far:?}");
            }
        }
        page.update_in(cx, |p, w, cx| {
            p.cloud_open = false;
            w.focus(&p.focus, cx);
            for i in 0..30 {
                let rule = Rule::simple(
                    pabrica_logs::filter::RuleAction::Highlight,
                    pabrica_logs::filter::Target::Line,
                    pabrica_logs::filter::Op::Contains,
                    &format!("word {i}"),
                );
                p.add_rule(rule, cx);
            }
            p.side = None;
        });
        press("1", cx);
        let scroll = page.read_with(cx, |p, _| p.side_rows.scroll.clone());
        let (rows, far) = in_panel(page, |p| &p.side_rows.focus, "tab", &scroll, cx);
        assert!(rows > 30 && far > px(300.), "{rows} {far:?}");
        page.update_in(cx, |p, w, cx| {
            p.side = None;
            w.focus(&p.focus, cx);
        });
        let scroll = page.read_with(cx, |p, _| p.tools_scroll.clone());
        let (rows, _) = crate::tab_scroll::walk("tab", 12, &scroll, cx);
        assert!(rows > 8, "{rows}");
    });
}

/// Tabs while the keys are in the panel.
fn in_panel(
    page: &Entity<LogsPage>,
    focus: fn(&LogsPage) -> &FocusHandle,
    key: &str,
    scroll: &gpui::ScrollHandle,
    cx: &mut VisualTestContext,
) -> (usize, gpui::Pixels) {
    let focus = page.read_with(cx, |p, _| focus(p).clone());
    let (mut rows, mut far) = (0, px(0.));
    for _ in 0..120 {
        cx.simulate_keystrokes(key);
        draw(cx);
        if !cx.update(|w, cx| focus.contains_focused(w, cx)) {
            break;
        }
        if let Some(b) = cx.debug_bounds("tab-row") {
            let shown = crate::reading_cursor::in_view(scroll, b);
            assert!(shown, "{key}: {b:?} in {:?}", scroll.bounds());
            rows += 1;
        }
        far = far.max(-scroll.offset().y);
    }
    (rows, far)
}

const WRAPS: &str = concat!(
    "first\n",
    "a long line a long line a long line a long line a long line a long line a long line a long line a long line a long line a long line a long line a long line a long line a long line\n",
    "last\n"
);

#[test]
fn the_menu_key_opens_the_menu_of_the_line_with_the_cursor() {
    on_log(WRAPS, |page, cx| {
        press("w", cx);
        press("g g", cx);
        press("j", cx);
        let line = at(page, cx).0.unwrap();
        let text = WRAPS.lines().nth(line).unwrap();
        let copied = crate::tab_scroll::menu_copies("k enter", cx);
        assert_eq!(copied.as_deref(), Some(text));
    });
}

#[test]
fn shift_and_the_arrows_select_lines_to_copy() {
    on_log(LINES, |_, cx| {
        let copied = |cx: &mut VisualTestContext| {
            press("ctrl-c", cx);
            cx.read_from_clipboard().and_then(|c| c.text()).unwrap()
        };
        let lines: Vec<&str> = LINES.lines().collect();
        press("g g", cx);
        press("shift-down shift-down", cx);
        assert_eq!(copied(cx).trim_end(), lines.join("\n"));
        press("shift-up", cx);
        assert_eq!(copied(cx).trim_end(), lines[..2].join("\n"));
        press("j", cx);
        assert_eq!(copied(cx).trim_end(), lines[2], "a plain move ends it");
        press("shift-up", cx);
        press("shift-g", cx);
        assert_eq!(copied(cx).trim_end(), lines[2], "and so does a jump");
    });
}
