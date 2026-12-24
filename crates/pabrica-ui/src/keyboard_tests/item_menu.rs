//! Shift+F10, and `g m` in vim style, open the right-click menu of the selected item.

use gpui::{Entity, Focusable as _, VisualTestContext};
use pabrica_core::Route;

use super::answers::STYLES;
use super::cursor::long;
use super::{Workspace, big_stack, open_with, settle};
use crate::keymap::{self, KeymapStyle};

/// The page, the keys that select an item, and what its menu copies first, if it copies.
type Place = (&'static str, Route, &'static str, bool);

fn menu_open(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let stack = cx.update(|window, _| window.context_stack());
    stack.iter().any(|c| c.contains("PopupMenu"))
}

fn go(ws: &Entity<Workspace>, route: Route, cx: &mut VisualTestContext) {
    ws.update_in(cx, |w, window, cx| w.go(route, window, cx));
    settle(cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn opens_and_copies(what: &str, style: KeymapStyle, copies: bool, cx: &mut VisualTestContext) {
    settle(cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let keys: &[&str] = match style {
        KeymapStyle::Vim => &["shift-f10", "g m"],
        KeymapStyle::Default => &["shift-f10"],
    };
    for key in keys {
        let had = cx.update(|window, cx| window.focused(cx));
        assert!(!menu_open(cx), "{what} in {style:?}: before {key}");
        cx.simulate_keystrokes(key);
        settle(cx);
        assert!(menu_open(cx), "{what} in {style:?}: {key} opens no menu");
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(!menu_open(cx), "{what} in {style:?}: Esc closes it");
        let has = cx.update(|window, cx| window.focused(cx));
        assert_eq!(has, had, "{what} in {style:?}: the keys go back");
        if copies {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("none".into()));
            cx.simulate_keystrokes(key);
            settle(cx);
            menu_open(cx);
            cx.simulate_keystrokes("j enter");
            settle(cx);
            let got = cx.read_from_clipboard().and_then(|c| c.text());
            assert_ne!(got.as_deref(), Some("none"), "{what} in {style:?}");
            assert!(!menu_open(cx), "{what} in {style:?}: a pick closes it");
        }
    }
}

#[test]
fn a_key_opens_the_menu_of_the_selected_item_on_each_page() {
    big_stack(|| {
        let places: [Place; 5] = [
            ("Board row", Route::Board, "g g", true),
            ("Board card", Route::Board, "l", true),
            ("Todo", Route::Todo, "j", true),
            ("History", Route::History, "j", true),
            ("Settings", Route::Settings(None), "enter tab", true),
        ];
        for style in STYLES {
            for (what, route, select, copies) in places.clone() {
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = open_with(&mut app, long());
                cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
                go(&ws, route, cx);
                // In the default style `g` shows the graveyard.
                if !(what == "Board row" && style == KeymapStyle::Default) {
                    let select = match (what, style) {
                        ("Board card", KeymapStyle::Default) => "right",
                        _ => select,
                    };
                    cx.simulate_keystrokes(select);
                }
                opens_and_copies(what, style, copies, cx);
            }
        }
    });
}

#[test]
fn a_key_opens_the_menu_of_a_chat_message() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, long());
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.dispatch_action(keymap::NewChat);
            settle(cx);
            let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
            let message = |id: &str, role: &str, text: &str| {
                serde_json::json!({ "id": id, "chat": "c1", "role": role, "text_md": text,
                    "at": "2026-12-23T00:00:00Z" })
            };
            let detail = serde_json::json!({
                "chat": { "id": "c1", "title": "t", "session": "s",
                    "updated_at": "2026-12-23T00:00:00Z" },
                "messages": [message("m0", "user", "What now?"),
                    message("m1", "assistant", "First line.")],
            });
            chat.update(cx, |c, cx| {
                c.convo.load(serde_json::from_value(detail).unwrap());
                cx.notify();
            });
            cx.update(|window, cx| window.focus(&chat.focus_handle(cx), cx));
            settle(cx);
            cx.simulate_keystrokes("shift-g");
            opens_and_copies("Ask Claude", style, true, cx);
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                Some("First line.")
            );
        }
    });
}
