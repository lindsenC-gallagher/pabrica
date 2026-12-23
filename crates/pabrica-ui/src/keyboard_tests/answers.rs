//! The keys that buttons of cards, forms, notices and the pane got do what the button does.

use gpui::{Focusable as _, VisualTestContext};
use gpui_component::WindowExt as _;
use pabrica_core::fixtures::FakeState;
use pabrica_core::{EntityRef, TaskKind};

use super::{big_stack, open, open_detail, open_with, settle, settle_until};
use crate::keymap::{self, KeymapStyle};

const STYLES: [KeymapStyle; 2] = [KeymapStyle::Vim, KeymapStyle::Default];

fn dialog_open(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.has_active_dialog(cx))
}

#[test]
fn a_number_asks_a_suggestion_in_an_empty_chat() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        cx.dispatch_action(keymap::NewChat);
        settle(cx);
        cx.simulate_keystrokes("escape 1");
        let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
        settle_until(cx, |cx| {
            chat.read_with(cx, |c, _| !c.convo.messages.is_empty())
        });
        assert!(chat.read_with(cx, |c, _| !c.convo.messages.is_empty()));
    });
}

#[test]
fn the_panes_new_keys_open_what_their_buttons_open() {
    big_stack(|| {
        for style in STYLES {
            let state = FakeState::sample();
            let row = EntityRef::Row("row_feature".into());
            let task = (state.tasks.iter())
                .find(|t| t.is_open() && !t.is_assigned_to_me())
                .map(|t| EntityRef::Task(t.id.clone()))
                .unwrap();
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            for (at, key) in [(&row, "shift-x"), (&row, "shift-a"), (&task, "shift-a")] {
                open_detail(&ws, at.clone(), cx);
                cx.simulate_keystrokes(key);
                settle(cx);
                assert!(dialog_open(cx), "{key} on {at:?} in {style:?}");
                cx.update(|window, cx| window.close_all_dialogs(cx));
                settle(cx);
            }
        }
    });
}

#[test]
fn m_a_accepts_the_first_waiting_decision() {
    big_stack(|| {
        for style in STYLES {
            let mut state = FakeState::sample();
            state.decisions[0].yolo.on_behalf_of_user = true;
            let row = state.decisions[0].row_id.clone();
            let t = (state.tasks.iter_mut())
                .find(|t| t.row_id == row && t.kind == TaskKind::HumanReview)
                .unwrap();
            t.kind = TaskKind::Signoff;
            let id = t.id.clone();
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            open_detail(&ws, EntityRef::Task(id), cx);
            settle(cx);
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            // Shift+Esc drops the note that b opened.
            cx.simulate_keystrokes("b x shift-escape");
            let focus = cx.update(|_, cx| pane.focus_handle(cx));
            assert_eq!(super::focused(cx), Some(focus), "{style:?}");
            cx.simulate_keystrokes("m a");
            settle_until(cx, |cx| pane.read_with(cx, |p, _| p.messages().0.is_some()));
            let said = pane.read_with(cx, |p, _| p.messages());
            assert_eq!(said, (Some("Accepted".into()), None), "{style:?}");
        }
    });
}

/// A key acts on a card I can read: off screen, the first press only brings it into view.
#[test]
fn a_chat_key_brings_its_card_into_view_before_it_acts() {
    big_stack(|| {
        for (key, card) in [("alt-a", true), ("b", true), ("alt-y", false)] {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.simulate_keystrokes("space a");
            settle(cx);
            let message = |i: usize| {
                let mut m = serde_json::json!({ "id": format!("m{i}"), "chat": "c1",
                    "role": "assistant", "text_md": "Line.\n\n".repeat(20),
                    "at": "2026-12-23T00:00:00Z" });
                if i == 0 && card {
                    m["proposals"] = serde_json::json!([{ "id": "p1", "state": "proposed",
                        "action": { "kind": "reply", "body": "Fixed." } }]);
                } else if i == 0 {
                    m["tool_calls"] = serde_json::json!([{ "call_id": "k1",
                        "method": "row.create", "params": {}, "state": "awaiting_confirm" }]);
                }
                m
            };
            let detail = serde_json::json!({
                "chat": { "id": "c1", "title": "t", "session": "s",
                    "updated_at": "2026-12-23T00:00:00Z" },
                "messages": (0..6).map(message).collect::<Vec<_>>(),
            });
            let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
            chat.update(cx, |c, cx| {
                c.convo.load(serde_json::from_value(detail).unwrap());
                cx.notify();
            });
            settle(cx);
            cx.update(|window, cx| window.focus(&chat.focus_handle(cx), cx));
            cx.simulate_keystrokes("shift-g");
            settle(cx);
            // The fake engine does not know the chat, so an answer that goes out fails.
            let sent =
                |cx: &mut VisualTestContext| chat.read_with(cx, |c, _| c.convo.error.is_some());
            cx.simulate_keystrokes(key);
            settle(cx);
            assert!(!sent(cx), "{key} acted on a card that was off screen");
            cx.simulate_keystrokes(key);
            settle_until(cx, sent);
            assert!(sent(cx), "{key} does nothing once the card shows");
        }
    });
}
