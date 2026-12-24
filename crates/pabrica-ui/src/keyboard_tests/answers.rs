//! The keys that buttons of cards, forms, notices and the pane got do what the button does.

use std::sync::{Arc, Mutex};

use gpui::{Focusable as _, VisualTestContext};
use gpui_component::WindowExt as _;
use pabrica_core::fixtures::{FakeEngine, FakeState};
use pabrica_core::{BlockReason, Command, EngineHandle, EntityRef, RowKind, TaskKind, TaskStatus};

use super::{big_stack, open, open_detail, open_with, settle, settle_until, task_status};
use crate::keymap::{self, KeymapStyle};

pub(super) const STYLES: [KeymapStyle; 2] = [KeymapStyle::Vim, KeymapStyle::Default];

pub(super) fn dialog_open(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.has_active_dialog(cx))
}

#[test]
fn e_on_the_board_tries_a_failed_task_again() {
    big_stack(|| {
        let mut state = FakeState::sample();
        let t = (state.tasks.iter_mut())
            .find(|t| t.kind == TaskKind::HumanReview && t.status == TaskStatus::Waiting)
            .unwrap();
        t.kind = TaskKind::Plan;
        t.status = TaskStatus::Blocked;
        t.block = Some(BlockReason::AgentFailed { error: "x".into() });
        let id = t.id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        let board = ws.read_with(cx, |w, _| w.board.clone());
        board.update(cx, |b, cx| {
            b.select_entity(&EntityRef::Task(id.clone()), cx)
        });
        cx.update(|window, cx| window.focus(&board.focus_handle(cx), cx));
        cx.simulate_keystrokes("e");
        settle_until(cx, |cx| task_status(&ws, &id, cx) == TaskStatus::Waiting);
        assert_eq!(task_status(&ws, &id, cx), TaskStatus::Waiting);
    });
}

#[test]
fn the_new_row_form_takes_alt_and_a_number() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let board = ws.read_with(cx, |w, _| w.board.clone());
            cx.update(|window, cx| window.focus(&board.focus_handle(cx), cx));
            for (i, kind) in RowKind::ALL.into_iter().enumerate() {
                cx.simulate_keystrokes("n");
                settle(cx);
                cx.simulate_keystrokes(&format!("alt-{}", i + 1));
                let picked = board.read_with(cx, |b, cx| b.new_row_form_kind(cx));
                assert_eq!(picked, Some(kind), "{style:?}");
                cx.simulate_keystrokes("escape escape");
                settle(cx);
            }
        }
    });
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

/// The newest notice, whatever has the keys.
#[test]
fn ctrl_alt_keys_work_the_front_notice_and_leave_the_others() {
    big_stack(|| {
        for style in STYLES {
            for (key, left) in [("ctrl-alt-h", 1), ("ctrl-alt-enter", 1), ("ctrl-alt-s", 2)] {
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = open(&mut app);
                cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
                let engine = ws.read_with(cx, |w, _| w.engine.clone());
                for title in ["one", "two"] {
                    let note = Command::Notify {
                        title: title.into(),
                        body: "b".into(),
                        target: Some(EntityRef::Row("row_feature".into())),
                    };
                    engine.call_blocking(note).unwrap();
                }
                settle(cx);
                let toasts = ws.read_with(cx, |w, _| w.toasts.clone());
                let shown = |cx: &mut VisualTestContext| toasts.read_with(cx, |t, _| t.titles());
                assert_eq!(shown(cx), ["one", "two"]);
                // Meant for the toast before this one.
                cx.simulate_keystrokes("ctrl-alt-enter");
                settle(cx);
                assert_eq!(shown(cx), ["one", "two"], "{style:?}");
                cx.executor()
                    .advance_clock(std::time::Duration::from_secs(2));
                cx.simulate_keystrokes(key);
                settle(cx);
                assert_eq!(shown(cx), ["one", "two"][..left], "{key} in {style:?}");
                assert_eq!(dialog_open(cx), key == "ctrl-alt-s", "{key} in {style:?}");
            }
        }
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
            let back = super::back_key(cx);
            cx.simulate_keystrokes(&format!("{back} x shift-escape"));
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
        for (key, card) in [("alt-a", true), ("alt-r", true), ("alt-y", false)] {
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

const MINE: &str = "typed by me";

/// The sample engine, and the text of every command sent to it.
pub(super) fn tapped(state: FakeState) -> (EngineHandle, Arc<Mutex<Vec<String>>>) {
    let (fake, seen) = (
        FakeEngine::start_with(state),
        Arc::new(Mutex::new(Vec::new())),
    );
    let (handle, inbox) = EngineHandle::channel();
    let log = seen.clone();
    std::thread::spawn(move || {
        while let Ok(env) = inbox.requests.recv() {
            let text = serde_json::to_string(&env.command).unwrap();
            log.lock().unwrap().push(text);
            let _ = env.reply.send(fake.call_blocking(env.command));
        }
    });
    (handle, seen)
}

/// Every key of the pane, with the text it could send on another tab: nothing goes out.
#[test]
fn no_key_sends_text_that_is_on_another_tab() {
    big_stack(|| {
        for style in STYLES {
            let mut state = FakeState::sample();
            let t = &mut state.tasks[0];
            (t.kind, t.status) = (TaskKind::AddressComment, TaskStatus::Blocked);
            t.block = Some(BlockReason::ReplyDraft);
            let task = EntityRef::Task(t.id.clone());
            let (engine, seen) = tapped(state);
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = super::open_on(&mut app, engine);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let mut keys: Vec<String> = cx.update(|_, cx| {
                let bound = cx.key_bindings();
                let bound = bound.borrow();
                let pane = bound.bindings().filter(|b| {
                    let at = b.predicate().map(|p| p.to_string());
                    at.is_some_and(|p| p.contains("Detail") && !p.contains("Detail > Input"))
                });
                let text = |b: &gpui::KeyBinding| {
                    let keys = b
                        .keystrokes()
                        .iter()
                        .map(|k| k.inner().unparse(gpui::OperatingSystem::Windows));
                    keys.collect::<Vec<_>>().join(" ")
                };
                pane.map(text).collect()
            });
            keys.sort();
            keys.dedup();
            assert!(keys.len() > 40, "{keys:?}");
            for (at, home) in [(EntityRef::Row("row_review".into()), 4), (task, 0)] {
                for key in &keys {
                    for tab in [0, 1].into_iter().filter(|t| *t != home) {
                        cx.update(|window, cx| window.close_all_dialogs(cx));
                        open_detail(&ws, at.clone(), cx);
                        let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
                        // Its text is loaded and drawn once, as when I typed it.
                        pane.update(cx, |p, cx| p.set_tab(home, cx));
                        settle(cx);
                        pane.update_in(cx, |p, window, cx| {
                            p.wait_with_text(MINE, window, cx);
                        });
                        settle(cx);
                        pane.update_in(cx, |p, window, cx| {
                            p.set_tab(tab, cx);
                            window.focus(&p.focus_handle(cx), cx);
                        });
                        settle(cx);
                        seen.lock().unwrap().clear();
                        cx.simulate_keystrokes(key);
                        settle(cx);
                        let sent = seen.lock().unwrap().join("\n");
                        assert!(!sent.contains(MINE), "{key} on tab {tab} of {at:?}: {sent}");
                    }
                }
            }
            // With the text on screen, a key does send it.
            open_detail(&ws, EntityRef::Row("row_review".into()), cx);
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            pane.update_in(cx, |p, window, cx| {
                p.set_tab(4, cx);
                p.wait_with_text(MINE, window, cx);
                window.focus(&p.focus_handle(cx), cx);
            });
            for _ in 0..2 {
                settle(cx);
                cx.simulate_keystrokes("a");
            }
            settle(cx);
            assert!(seen.lock().unwrap().join("\n").contains(MINE), "{style:?}");
        }
    });
}
