//! Forms in a low window: the buttons always show, and Tab never goes out of sight.

use gpui::{Focusable as _, px, size};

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
