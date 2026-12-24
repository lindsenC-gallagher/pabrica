//! The Space menu, the keys that work on whichever side panel is open, and the search for a key.

use pabrica_core::fixtures::FakeState;
use pabrica_core::{EntityRef, Route};

use super::answers::{STYLES, dialog_open};
use super::*;

fn in_styles(f: impl Fn(&Entity<Workspace>, &mut VisualTestContext, bool) + Send + 'static) {
    big_stack(move || {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, FakeState::sample());
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            ws.update_in(cx, |w, window, cx| w.focus_page(window, cx));
            settle(cx);
            f(&ws, cx, style == keymap::KeymapStyle::Vim);
        }
    });
}

fn press(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    settle(cx);
}

#[test]
fn space_w_is_windows_on_every_page_and_backspace_goes_back() {
    in_styles(|ws, cx, vim| {
        if !vim {
            return;
        }
        let title =
            |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.leader.map(|(title, _)| title));
        let pages = [
            (Route::Board, Some("Board")),
            (Route::Todo, Some("Todo")),
            (Route::Timesheet, Some("Timesheet")),
            (Route::Settings(None), None),
        ];
        for (route, own) in pages {
            ws.update_in(cx, |w, window, cx| {
                w.go(route.clone(), window, cx);
                w.focus_page(window, cx);
            });
            settle(cx);
            press("space w", cx);
            assert_eq!(title(cx), Some("Windows"), "{route:?}");
            press("backspace", cx);
            assert_eq!(title(cx), Some("Leader"), "{route:?}");
            press("m", cx);
            assert_eq!(title(cx), own, "{route:?}: its own keys");
            if own.is_some() {
                press("backspace", cx);
                press("backspace", cx);
            }
            assert_eq!(title(cx), None, "{route:?}: closed");
        }
    });
}

#[test]
fn one_key_closes_and_one_pins_whichever_side_panel_is_open() {
    in_styles(|ws, cx, vim| {
        let row = EntityRef::Row("row_feature".into());
        let open = |i: usize, cx: &mut VisualTestContext| {
            match i {
                0 => drop(open_detail(ws, row.clone(), cx)),
                1 => ws.update_in(cx, |w, window, cx| w.open_feed(None, window, cx)),
                2 => ws.update_in(cx, |w, window, cx| w.open_chat(window, cx)),
                // The board's own pane beside it.
                _ => {
                    let board = ws.read_with(cx, |w, _| w.board.clone());
                    board.update(cx, |b, cx| b.select_entity(&row, cx));
                    settle(cx);
                    ws.update_in(cx, |w, window, cx| w.focus_page(window, cx));
                    press("enter", cx);
                }
            }
            settle(cx);
        };
        let shown =
            |cx: &mut VisualTestContext| ws.update_in(cx, |w, _, cx| w.right_focus(cx).is_some());
        for i in 0..4 {
            open(i, cx);
            assert!(shown(cx), "panel {i} is open");
            let pins = |cx: &mut VisualTestContext| {
                cx.update(|_, cx| {
                    let p = crate::panel::panels(cx);
                    (p.detail.pinned, p.feed_pinned)
                })
            };
            let before = pins(cx);
            // In the chat Esc leaves the box first.
            if vim && i == 2 {
                press("escape", cx);
            }
            press(if vim { "space w p" } else { "ctrl-shift-d" }, cx);
            let feed = i == 1;
            let want = (before.0 != !feed, before.1 != feed);
            assert_eq!(pins(cx), want, "panel {i}, vim {vim}: only its own pin");
            press(if vim { "space w q" } else { "ctrl-shift-w" }, cx);
            assert!(!shown(cx), "panel {i}, vim {vim}: closed");
        }
        let page = cx.update(|_, cx| ws.read(cx).page_focus(cx));
        assert_eq!(focused(cx), Some(page), "the page has the keys again");
        press(if vim { "space w q" } else { "ctrl-shift-w" }, cx);
        assert_eq!(
            ws.read_with(cx, |w, _| w.page),
            pabrica_core::Page::Board,
            "with none open it does nothing"
        );
    });
}

#[test]
fn a_key_is_found_by_what_it_does_and_enter_runs_it() {
    in_styles(|ws, cx, vim| {
        let palette = ws.read_with(cx, |w, _| w.palette.clone());
        let find = |text: &str, cx: &mut VisualTestContext| {
            press(if vim { "space k" } else { "ctrl-/" }, cx);
            cx.simulate_input(text);
            settle(cx);
            palette.read_with(cx, |p, _| p.results())
        };
        let close = |cx: &mut VisualTestContext| {
            cx.update(|w, cx| w.close_dialog(cx));
            settle(cx);
        };
        let first = |r: &[(String, String)]| (r[0].0.clone(), r[0].1.clone());
        for (text, label, vim_key, default_key) in [
            (
                "close side panel",
                "Close the side panel",
                "Space w q",
                "Ctrl+Shift+W",
            ),
            ("prev tab", "Previous tab", "Space w [", "Ctrl+Shift+Tab"),
            ("week after", "Timesheet: Week after", "Space m ]", "]"),
            (
                "move row up",
                "Board: Move the row up",
                "Space m k",
                "Alt+Up",
            ),
            ("ctrl+w", "Close the tab", "Ctrl+W", "Ctrl+W"),
        ] {
            let r = find(text, cx);
            let (title, keys) = first(&r);
            assert_eq!(title, label, "{text}, vim {vim}: {r:?}");
            let want = if vim { vim_key } else { default_key };
            assert!(keys.contains(want), "{text}, vim {vim}: {keys}");
            assert!(vim || !keys.contains("Space"), "no leader there: {keys}");
            close(cx);
        }
        if vim {
            let (_, keys) = first(&find("prev tab", cx));
            assert!(
                keys.contains("Ctrl+Shift+Tab"),
                "the direct key too: {keys}"
            );
            close(cx);
        }
        // Every page's keys are there, also those that no menu has.
        let r = find("", cx);
        for page in [
            "Board: ",
            "Todo: ",
            "REST: ",
            "Logs: ",
            "Files tab: ",
            "Diagram lightbox: ",
        ] {
            assert!(r.iter().any(|(t, _)| t.starts_with(page)), "{page}");
        }
        assert!(r.iter().all(|(_, k)| !k.is_empty()), "each has a key");
        close(cx);
        find("go to todo", cx);
        press("enter", cx);
        assert_eq!(ws.read_with(cx, |w, _| w.page), pabrica_core::Page::Todo);
        assert!(!dialog_open(cx), "it closed");
    });
}
