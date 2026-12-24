//! A key that works everywhere may be meant for something else, so it never allows, posts, merges,
//! closes or deletes. A key of one page acts only on what is on screen.

use std::time::Duration;

use gpui::{Focusable as _, VisualTestContext};
use gpui_component::WindowExt as _;
use pabrica_core::fixtures::FakeState;
use pabrica_core::{
    Command, EntityRef, MergeMethod, Notification, NotificationAction, NotificationId,
    NotificationKind, RestoreOffer, TaskKind,
};

use super::answers::{STYLES, dialog_open, tapped};
use super::{big_stack, open_detail, open_on, open_with, settle, settle_until};
use crate::keymap;

/// Whether `c` does what only I may do, or takes something away.
fn acts(c: &Command) -> bool {
    let ends = [
        "allow", "approve", "close", "delete", "clear", "restore", "done", "dismiss", "merge",
        "reply", "review",
    ];
    // What opening a page or a shell sends.
    let looks = c.method().starts_with("app.") || matches!(c, Command::TerminalOpen { .. });
    !looks && (c.ui_only() || ends.iter().any(|e| c.method().ends_with(e)))
}

fn note(kind: NotificationKind, target: bool, label: &str, command: Command) -> Notification {
    Notification {
        id: NotificationId::from(format!("{kind:?}-{target}").as_str()),
        kind,
        level: pabrica_core::Level::Action,
        title: label.into(),
        body: String::new(),
        target: target.then(|| EntityRef::Row("row_feature".into())),
        actions: vec![NotificationAction {
            label: label.into(),
            command,
        }],
        dedupe_key: "k".into(),
        created_at: chrono::Utc::now(),
        read_at: None,
        resolved_at: None,
    }
}

fn notes() -> Vec<Notification> {
    use NotificationKind::*;
    let allow = Command::SessionPermission {
        id: "s".into(),
        request_id: "r".into(),
        allow: true,
        note: None,
    };
    let merge = || Command::PrMerge {
        pr: serde_json::from_value(serde_json::json!({ "repo": "r", "number": 1 }))
            .unwrap_or_else(|_| sample_pr()),
        method: MergeMethod::Squash,
    };
    let plan = Command::PlanApprove {
        id: "t".into(),
        note: None,
    };
    let done = Command::TodoDone {
        id: "t".into(),
        done: true,
    };
    vec![
        note(AgentPermission, true, "Allow", allow.clone()),
        note(AgentPermission, false, "Allow", allow),
        note(MergeReady, true, "Merge", merge()),
        note(MergeReady, false, "Merge", merge()),
        note(HumanReviewReady, true, "Approve plan", plan),
        note(Reminder, false, "Done", done),
    ]
}

fn sample_pr() -> pabrica_core::PrRef {
    let rows = FakeState::sample().rows;
    rows.into_iter().find_map(|r| r.pr).unwrap()
}

#[test]
fn a_key_that_works_everywhere_never_acts_for_me() {
    big_stack(|| {
        for style in STYLES {
            let (engine, seen) = tapped(FakeState::sample());
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_on(&mut app, engine);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let mut keys: Vec<String> = cx.update(|_, cx| {
                let bound = cx.key_bindings();
                let bound = bound.borrow();
                let everywhere = bound.bindings().filter(|b| {
                    let at = b.predicate().map(|p| p.to_string()).unwrap_or_default();
                    let not = |p: &str| p.trim().is_empty() || p.trim().starts_with('!');
                    let ours = b.action().name().starts_with("pabrica::");
                    ours && at.split("&&").all(not) && b.action().name() != "pabrica::Quit"
                });
                let text = |b: &gpui::KeyBinding| {
                    let keys = (b.keystrokes().iter())
                        .map(|k| k.inner().unparse(gpui::OperatingSystem::Windows));
                    keys.collect::<Vec<_>>().join(" ")
                };
                everywhere.map(text).collect()
            });
            keys.sort();
            keys.dedup();
            assert!(keys.len() > 40, "{keys:?}");
            assert!(keys.contains(&"ctrl-alt-enter".to_owned()), "{keys:?}");
            let restore = ws.read_with(cx, |w, _| w.restore.clone());
            let mut wrong = Vec::new();
            let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
            let all = notes();
            // Once more with the keys in a text box: the first notice is enough there.
            let typing = all.first().cloned().map(|n| (n, true));
            for (n, typing) in all.into_iter().map(|n| (n, false)).chain(typing) {
                assert!(acts(&n.actions[0].command), "{n:?}");
                for key in &keys {
                    cx.update(|window, cx| window.close_all_dialogs(cx));
                    if typing {
                        cx.dispatch_action(keymap::NewChat);
                        chat.update_in(cx, |c, window, cx| c.type_in("half a line", window, cx));
                    }
                    let toasts = ws.read_with(cx, |w, _| w.toasts.clone());
                    toasts.update(cx, |t, cx| t.push(n.clone(), cx));
                    restore.update(cx, |r, cx| r.offer(damaged(), cx));
                    cx.executor().advance_clock(Duration::from_secs(2));
                    settle(cx);
                    seen.lock().unwrap().clear();
                    cx.simulate_keystrokes(key);
                    settle(cx);
                    let sent = seen.lock().unwrap();
                    let sent = (sent.iter()).map(|c| serde_json::from_str(c).unwrap());
                    let bad: Vec<Command> = sent.filter(acts).collect();
                    if !bad.is_empty() {
                        wrong.push(format!("{key} with {:?}: {bad:?}", n.kind));
                    }
                    // A plain letter is text there.
                    let letter = !key.contains("ctrl") && !key.contains("alt");
                    let text = chat.read_with(cx, |c, cx| c.typed(cx));
                    if typing && !letter && text != "half a line" {
                        wrong.push(format!("{key} changed the text"));
                    }
                }
            }
            assert!(wrong.is_empty(), "{style:?}:\n{}", wrong.join("\n"));
        }
    });
}

fn damaged() -> RestoreOffer {
    RestoreOffer {
        problem: "page 3".into(),
        backup: Some("2026-12-20".into()),
        config_only: false,
        restored: false,
    }
}

#[test]
fn a_backup_goes_back_only_after_a_question() {
    big_stack(|| {
        for style in STYLES {
            let (engine, seen) = tapped(FakeState::sample());
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_on(&mut app, engine);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let sent = || seen.lock().unwrap().join("\n").contains("backup.restore");
            let restore = ws.read_with(cx, |w, _| w.restore.clone());
            restore.update(cx, |r, cx| r.offer(damaged(), cx));
            cx.simulate_keystrokes("ctrl-alt-b");
            settle(cx);
            cx.simulate_keystrokes("enter ctrl-alt-b r");
            settle(cx);
            assert!(dialog_open(cx) && !sent());
            cx.simulate_keystrokes("alt-r");
            settle(cx);
            assert!(!dialog_open(cx) && sent());
        }
    });
}

#[test]
fn alt_e_resumes_the_queue_and_never_pauses_it() {
    big_stack(|| {
        for style in STYLES {
            for paused in [true, false] {
                let mut state = FakeState::sample();
                state.paused = paused;
                let (engine, seen) = tapped(state);
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = open_on(&mut app, engine);
                cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
                let board = ws.read_with(cx, |w, _| w.board.clone());
                let waits = board.read_with(cx, |b, _| b.first_queued());
                assert_eq!(waits.is_some(), paused);
                let id = waits.unwrap_or_else(|| FakeState::sample().tasks[0].id.clone());
                board.update(cx, |b, cx| b.select_entity(&EntityRef::Task(id), cx));
                cx.update(|window, cx| window.focus(&board.focus_handle(cx), cx));
                seen.lock().unwrap().clear();
                cx.simulate_keystrokes("e");
                settle(cx);
                assert!(!seen.lock().unwrap().join("\n").contains("orchestrator."));
                cx.simulate_keystrokes("alt-e");
                settle(cx);
                let sent = seen.lock().unwrap().join("\n");
                assert_eq!(sent.contains("orchestrator.resume"), paused, "{sent}");
                assert!(!sent.contains("orchestrator.pause"), "{sent}");
            }
        }
    });
}

#[test]
fn edits_to_a_dashboard_are_dropped_only_after_a_question() {
    big_stack(|| {
        for style in STYLES {
            // Ctrl+E closes the panel, and Esc only the form.
            for key in ["ctrl-e", "escape"] {
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = open_with(&mut app, FakeState::sample());
                cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
                cx.dispatch_action(keymap::ShowDevops);
                settle(cx);
                let page = ws.read_with(cx, |w, _| w.devops.clone());
                page.update_in(cx, |p, window, cx| {
                    p.edit_in_memory(window, cx);
                    window.focus(&p.focus_handle(cx), cx);
                });
                settle(cx);
                let editing = |cx: &mut VisualTestContext| page.read_with(cx, |p, _| p.editing());
                cx.simulate_keystrokes(key);
                settle(cx);
                assert!(editing(cx) && dialog_open(cx), "{key}");
                cx.simulate_keystrokes("escape");
                settle(cx);
                assert!(editing(cx) && !dialog_open(cx), "{key}");
                cx.simulate_keystrokes(key);
                settle(cx);
                cx.simulate_keystrokes("alt-d");
                settle(cx);
                assert!(!editing(cx), "{key}");
            }
        }
    });
}

#[test]
fn m_a_shows_the_decision_before_it_accepts_it() {
    big_stack(|| {
        for style in STYLES {
            let mut state = FakeState::sample();
            let mut first = state.decisions[0].clone();
            first.yolo.on_behalf_of_user = true;
            let row = first.row_id.clone();
            state.decisions = (0..30)
                .map(|i| {
                    let mut d = first.clone();
                    d.id = format!("dec_{i}").into();
                    d
                })
                .collect();
            let t = (state.tasks.iter_mut())
                .find(|t| t.row_id == row && t.kind == TaskKind::HumanReview)
                .unwrap();
            t.kind = TaskKind::Signoff;
            let id = t.id.clone();
            let (engine, seen) = tapped(state);
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_on(&mut app, engine);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            open_detail(&ws, EntityRef::Task(id), cx);
            settle(cx);
            cx.simulate_keystrokes("shift-g");
            settle(cx);
            let sent = || seen.lock().unwrap().join("\n").contains("decision.review");
            cx.simulate_keystrokes("m a");
            settle(cx);
            assert!(!sent(), "accepted off screen");
            cx.simulate_keystrokes("m a");
            settle_until(cx, |_| sent());
            assert!(sent());
        }
    });
}

/// Typing in the terminal: its own button's key gets out, and the program sees none of it.
#[test]
fn ctrl_shift_t_works_from_inside_the_terminal_and_asks_before_it_closes_a_shell() {
    big_stack(|| {
        for style in STYLES {
            let (engine, seen) = tapped(FakeState::sample());
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_on(&mut app, engine);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            open_detail(&ws, EntityRef::Row("row_feature".into()), cx);
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            pane.update_in(cx, |p, window, cx| p.open_shell(window, cx));
            settle(cx);
            let term = pane.read_with(cx, |p, _| p.terminal().unwrap().clone());
            let open =
                |cx: &mut VisualTestContext| pane.read_with(cx, |p, _| p.terminal().is_some());
            let typing = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| term.focus_handle(cx).is_focused(window))
            };
            let typed = || {
                seen.lock()
                    .unwrap()
                    .join("\n")
                    .matches("terminal.input")
                    .count()
            };
            assert!(typing(cx), "the shell opens with the keys");
            cx.simulate_keystrokes("ctrl-t");
            settle(cx);
            let before = typed();
            assert!(before > 0 && !dialog_open(cx), "Ctrl+T is the program's");

            for (answer, still) in [("escape", true), ("alt-y", false)] {
                cx.simulate_keystrokes("ctrl-shift-t");
                settle(cx);
                assert!(open(cx) && dialog_open(cx), "it asks, in {style:?}");
                cx.simulate_keystrokes(answer);
                settle(cx);
                assert!(!dialog_open(cx));
                assert_eq!(open(cx), still, "{answer} in {style:?}");
                assert_eq!(typing(cx), still, "{answer} in {style:?}");
            }
            assert_eq!(typed(), before, "the shell got a key meant for pabrica");
        }
    });
}

#[test]
fn ctrl_shift_t_hands_a_session_back_from_inside_its_terminal() {
    big_stack(|| {
        for style in STYLES {
            let state = FakeState::sample();
            let task = (state.tasks.iter()).find(|t| t.session.is_some());
            let task = task.unwrap().id.clone();
            let (engine, seen) = tapped(state);
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_on(&mut app, engine);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            open_detail(&ws, EntityRef::Task(task), cx);
            cx.simulate_keystrokes("ctrl-shift-t");
            settle(cx);
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            let term = pane.read_with(cx, |p, _| p.terminal().expect("a terminal").clone());
            assert!(cx.update(|window, cx| term.focus_handle(cx).is_focused(window)));
            cx.simulate_keystrokes("ctrl-shift-t");
            settle(cx);
            assert!(
                pane.read_with(cx, |p, _| p.terminal().is_none()),
                "{style:?}"
            );
            assert!(!seen.lock().unwrap().join("\n").contains("terminal.input"));
        }
    });
}

#[test]
fn ctrl_alt_y_turns_yolo_on_and_off_on_the_board_and_in_the_row_pane() {
    big_stack(|| {
        for style in STYLES {
            for (pane, was) in [(false, false), (false, true), (true, false), (true, true)] {
                let mut state = FakeState::sample();
                for r in &mut state.rows {
                    r.yolo = was && r.kind.takes_yolo();
                }
                let takes = |yes: bool| {
                    let r = state.rows.iter().find(|r| r.kind.takes_yolo() == yes);
                    r.unwrap().id.clone()
                };
                let (row, other) = (takes(true), takes(false));
                let (engine, seen) = tapped(state);
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = open_on(&mut app, engine);
                cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
                let mut press = |id: &pabrica_core::RowId, keys: &str| {
                    if pane {
                        open_detail(&ws, EntityRef::Row(id.clone()), cx);
                    } else {
                        let board = ws.read_with(cx, |w, _| w.board.clone());
                        board.update(cx, |b, cx| b.select_entity(&EntityRef::Row(id.clone()), cx));
                        cx.update(|window, cx| window.focus(&board.focus_handle(cx), cx));
                    }
                    settle(cx);
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                    let shown = cx.debug_bounds("yolo-key").is_some();
                    let chip = if pane {
                        "detail-yolo-chip"
                    } else {
                        "yolo-chip"
                    };
                    if let Some(b) = cx.debug_bounds(chip) {
                        assert!(b.size.height < gpui::px(28.), "one line: {b:?}");
                    }
                    seen.lock().unwrap().clear();
                    cx.simulate_keystrokes(keys);
                    settle(cx);
                    let sent = seen.lock().unwrap().join("\n");
                    let set = |on| sent.contains(&format!("\"yolo\":{on}"));
                    (shown, set(true), set(false))
                };
                let at = format!("{style:?}, pane {pane}");
                assert_eq!(
                    press(&row, "y"),
                    (true, false, false),
                    "{at}: a plain letter"
                );
                assert_eq!(press(&row, "ctrl-alt-y"), (true, !was, was), "{at}");
                assert_eq!(press(&other, "ctrl-alt-y"), (false, false, false), "{at}");
            }
        }
    });
}

/// The pane has the keys (vim's normal mode), and then a text box has them (insert mode).
#[test]
fn a_and_b_answer_my_reply_from_the_pane_and_are_text_in_a_box() {
    big_stack(|| {
        for style in STYLES {
            let (engine, seen) = tapped(FakeState::sample());
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_on(&mut app, engine);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            open_detail(&ws, EntityRef::Row("row_review".into()), cx);
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            pane.update(cx, |p, cx| p.set_tab(4, cx));
            settle(cx);
            let sent = || {
                let all = seen.lock().unwrap();
                let all = all
                    .iter()
                    .map(|c| serde_json::from_str::<Command>(c).unwrap());
                all.filter(acts).count()
            };
            let waiting = |cx: &mut VisualTestContext| {
                pane.read_with(cx, |p, cx| p.typed_thread_reply(cx).is_some())
            };
            let wait = |cx: &mut VisualTestContext| {
                pane.update_in(cx, |p, window, cx| {
                    p.wait_with_text("mine", window, cx);
                    window.focus(&p.focus_handle(cx), cx);
                });
                // The first press may only bring it into view.
                settle(cx);
            };
            // From another tab, `a` and `b` show it and do nothing else.
            let back = super::back_key(cx);
            for key in ["a", back] {
                wait(cx);
                cx.simulate_keystrokes("[");
                settle(cx);
                cx.simulate_keystrokes(key);
                settle(cx);
                assert!(waiting(cx) && sent() == 0, "{key} in {style:?}");
            }
            wait(cx);
            cx.simulate_keystrokes(back);
            settle(cx);
            cx.simulate_keystrokes(back);
            settle(cx);
            assert!(!waiting(cx) && sent() == 0, "b in {style:?}");

            // In the box, each is a letter.
            pane.update_in(cx, |p, window, cx| p.type_thread_reply("", window, cx));
            settle(cx);
            cx.simulate_keystrokes("a b [ m a shift-t 1 alt-e");
            settle(cx);
            let text = pane.read_with(cx, |p, cx| p.typed_thread_reply(cx));
            assert_eq!(text.as_deref(), Some("ab[maT1"), "{style:?}");
            assert_eq!(sent(), 0, "{style:?}");
        }
    });
}

#[test]
fn shift_t_runs_a_finished_task_again_only_from_the_pane() {
    big_stack(|| {
        for style in STYLES {
            let mut state = FakeState::sample();
            let t = (state.tasks.iter_mut())
                .find(|t| t.kind == TaskKind::HumanReview)
                .unwrap();
            (t.kind, t.status) = (TaskKind::Plan, pabrica_core::TaskStatus::Closed);
            let id = t.id.clone();
            let (engine, seen) = tapped(state);
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_on(&mut app, engine);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            open_detail(&ws, EntityRef::Task(id), cx);
            settle(cx);
            let again = || seen.lock().unwrap().join("\n").contains("task.reopen");
            assert!(!again());
            cx.simulate_keystrokes("shift-t");
            settle(cx);
            assert!(again(), "{style:?}");
        }
    });
}
