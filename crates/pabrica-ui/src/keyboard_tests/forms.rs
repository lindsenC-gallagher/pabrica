//! Forms in a low window: the buttons always show, and Tab never goes out of sight.

use gpui::{Focusable as _, VisualTestContext, px, size};

use super::answers::STYLES;
use super::{big_stack, open, settle};
use crate::keymap::{self, KeymapStyle};

#[test]
fn a_form_shows_its_buttons_and_the_field_tab_reaches_in_a_low_window() {
    big_stack(|| {
        let forms = [("n", "Switches"), ("t", "Who")];
        for (style, (key, last)) in STYLES.into_iter().flat_map(|s| forms.map(|f| (s, f))) {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.simulate_resize(size(px(1100.), px(420.)));
            cx.update(|window, _| window.activate_window());
            let board = ws.read_with(cx, |w, _| w.board.clone());
            cx.update(|window, cx| window.focus(&board.focus_handle(cx), cx));
            cx.simulate_keystrokes(key);
            cx.simulate_accessibility_activation();
            let mut shown = || {
                settle(cx);
                let buttons = cx.debug_bounds("form-buttons").expect("the buttons");
                assert!(buttons.bottom() <= px(420.), "{key}: {buttons:?}");
                cx.debug_bounds("form-last").unwrap().bottom() <= buttons.top()
            };
            assert!(!shown(), "{key}: the form fits, so this shows nothing");
            let reached = (0..60).any(|_| {
                super::press(cx, "tab");
                settle(cx);
                let buttons = cx.debug_bounds("form-buttons").unwrap();
                cx.debug_bounds("form-last").unwrap().bottom() <= buttons.top()
            });
            assert!(
                reached,
                "{key} in {style:?}: Tab never brings {last} into view"
            );
        }
    });
}

/// Vim's insert mode is the box with the keys, and its normal mode is the panel with them.
#[test]
fn a_number_typed_in_the_box_of_an_empty_chat_is_text() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.dispatch_action(keymap::NewChat);
            settle(cx);
            let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
            if style == KeymapStyle::Vim {
                cx.simulate_keystrokes("escape i");
            }
            cx.simulate_input("3 things to check");
            settle(cx);
            chat.read_with(cx, |c, cx| {
                assert_eq!(c.typed(cx), "3 things to check", "{style:?}");
                assert!(c.convo.messages.is_empty(), "nothing was asked");
            });
            // From the panel, over the text in the box, a number asks and keeps the text.
            cx.update(|window, cx| window.focus(&chat.focus_handle(cx), cx));
            cx.simulate_keystrokes("1");
            settle(cx);
            chat.read_with(cx, |c, cx| {
                assert_eq!(c.typed(cx), "3 things to check", "{style:?}");
                assert!(!c.convo.messages.is_empty(), "{style:?}");
            });
        }
    });
}

/// Ctrl+Enter is on the button, so it works from the other controls too.
#[test]
fn ctrl_enter_adds_the_row_from_a_button_of_the_form() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let board = ws.read_with(cx, |w, _| w.board.clone());
            cx.update(|window, cx| window.focus(&board.focus_handle(cx), cx));
            cx.simulate_keystrokes("n");
            settle(cx);
            cx.simulate_input("Fix the door");
            cx.simulate_keystrokes("ctrl-enter");
            settle(cx);
            assert!(!super::answers::dialog_open(cx), "{style:?}: from the box");
            cx.simulate_keystrokes("n");
            settle(cx);
            cx.simulate_keystrokes("tab");
            cx.simulate_input("Paint the door");
            cx.simulate_keystrokes("tab tab ctrl-enter");
            settle(cx);
            assert!(!super::answers::dialog_open(cx), "{style:?}: from a button");
            let filter = Default::default();
            let engine = cx.read_global(|e: &super::TestEngine, _| e.0.clone());
            let got = engine.call_blocking(pabrica_core::Command::BoardGet { filter });
            let Ok(pabrica_core::Reply::Board(b)) = got else {
                panic!("{got:?}")
            };
            let rows = format!("{b:?}");
            for title in ["Fix the door", "Paint the door"] {
                assert!(rows.contains(title), "{style:?}: {title}");
            }
        }
    });
}

#[test]
fn a_todo_i_marked_done_comes_back_and_esc_in_its_box_shows_the_keys() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            ws.update_in(cx, |w, window, cx| {
                w.go(pabrica_core::Route::Todo, window, cx)
            });
            let todo = ws.read_with(cx, |w, _| w.todo.clone());
            cx.update(|window, cx| window.focus(&todo.focus_handle(cx), cx));
            settle(cx);
            let done = |cx: &mut VisualTestContext| {
                settle(cx);
                let engine = cx.read_global(|e: &super::TestEngine, _| e.0.clone());
                let got = engine.call_blocking(pabrica_core::Command::TodoList {
                    filter: pabrica_core::TodoFilter {
                        include_done: true,
                        ..Default::default()
                    },
                });
                let Ok(pabrica_core::Reply::Todos(all)) = got else {
                    panic!("{got:?}")
                };
                all.iter().filter(|t| t.todo.is_done()).count()
            };
            let before = done(cx);
            cx.simulate_keystrokes("j");
            let title = |cx: &mut VisualTestContext| todo.read_with(cx, |t, _| t.selected_title());
            let was = title(cx);
            cx.simulate_keystrokes("x");
            assert_eq!(done(cx), before + 1, "{style:?}");
            let undo = match style {
                KeymapStyle::Vim => "u",
                KeymapStyle::Default => "ctrl-z",
            };
            cx.simulate_keystrokes(undo);
            assert_eq!(done(cx), before, "{style:?}");
            // The page waits a moment before it reads the list again.
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(200));
            settle(cx);
            assert_eq!(title(cx), was, "{style:?}: undo selects it again");

            cx.simulate_keystrokes("n escape i");
            cx.simulate_input("Buy milk");
            let text = todo.read_with(cx, |t, cx| t.prompt_text(cx));
            assert_eq!(
                text.as_deref(),
                Some("Buy milk"),
                "{style:?}: i types again"
            );
            cx.simulate_keystrokes("enter");
            settle(cx);
            settle(cx);
            assert_eq!(
                title(cx).as_deref(),
                Some("Buy milk"),
                "{style:?}: the new one"
            );
            cx.simulate_keystrokes("escape escape");
            assert_eq!(
                todo.read_with(cx, |t, cx| t.prompt_text(cx)),
                None,
                "{style:?}"
            );
        }
    });
}

/// The pane makes the board narrow, which wraps its cards and moves them.
#[test]
fn the_row_i_open_is_still_in_view() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.simulate_resize(size(px(1100.), px(600.)));
            let board = ws.read_with(cx, |w, _| w.board.clone());
            cx.update(|window, cx| window.focus(&board.focus_handle(cx), cx));
            settle(cx);
            cx.simulate_keystrokes("down down enter");
            for _ in 0..4 {
                settle(cx);
            }
            let sel = board.read_with(cx, |b, _| b.selected_lane()).unwrap();
            let lane = match sel {
                0 => cx.debug_bounds("lane-0"),
                1 => cx.debug_bounds("lane-1"),
                _ => cx.debug_bounds("lane-2"),
            }
            .expect("it is drawn");
            assert!(
                lane.top() < px(560.) && lane.bottom() > px(300.),
                "{style:?}: {lane:?}"
            );
        }
    });
}

#[test]
fn letters_go_in_the_filter_of_the_notifications() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            ws.update_in(cx, |w, window, cx| w.open_feed(None, window, cx));
            settle(cx);
            cx.simulate_keystrokes("/ x s h l j k g g");
            let feed = ws.read_with(cx, |w, _| w.feed.clone());
            let text = feed.read_with(cx, |f, cx| f.filter.read(cx).value().to_string());
            assert_eq!(text, "xshljkgg", "{style:?}");
            assert!(!super::answers::dialog_open(cx), "{style:?}: no snooze");
        }
    });
}

/// Tab goes past what shows, and the box with the keys must not be out of sight.
#[test]
fn tab_in_the_keyboard_settings_brings_the_box_into_view() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.simulate_resize(size(px(1100.), px(600.)));
            ws.update_in(cx, |w, window, cx| {
                w.go(
                    pabrica_core::Route::Settings(Some("keyboard".into())),
                    window,
                    cx,
                )
            });
            let page = ws.read_with(cx, |w, _| w.settings.clone());
            cx.update(|window, cx| window.focus(&page.focus_handle(cx), cx));
            settle(cx);
            cx.simulate_keystrokes("l");
            for _ in 0..8 {
                super::press(cx, "tab");
                settle(cx);
            }
            let y = page.read_with(cx, |s, _| s.scroll_y());
            assert!(y < 0., "{style:?}: {y}");
        }
    });
}

/// The big view has the keys of the app: the menu, the key sheet and the key that opened it.
#[test]
fn the_apps_keys_work_in_the_big_view() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let row = pabrica_core::fixtures::FakeState::sample().rows[0]
                .id
                .clone();
            super::open_detail(&ws, pabrica_core::EntityRef::Row(row), cx);
            let big = |cx: &mut VisualTestContext| {
                settle(cx);
                cx.update(|_, cx| crate::panel::panels(cx).detail.modal)
            };
            cx.dispatch_action(keymap::ToggleModalDetail);
            assert!(big(cx), "{style:?}");
            if style == KeymapStyle::Vim {
                cx.simulate_keystrokes("space");
                assert!(ws.read_with(cx, |w, _| w.leader.is_some()));
                cx.simulate_keystrokes("escape");
                assert!(big(cx));
            }
            cx.simulate_keystrokes(match style {
                KeymapStyle::Vim => "space shift-p",
                KeymapStyle::Default => "ctrl-shift-m",
            });
            assert!(!big(cx), "{style:?}: the same key leaves it");
        }
    });
}
