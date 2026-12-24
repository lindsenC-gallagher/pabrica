//! The merge key and its question, on a Merge task whose PR lost its approval.

use pabrica_core::{Command, EntityRef, TaskKind, TaskStatus};

use super::*;

#[test]
fn a_merge_task_without_an_approval_says_why_and_every_merge_question_needs_alt_y() {
    big_stack(|| {
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            let mut state = FakeState::sample();
            let t = (state.tasks.iter_mut())
                .find(|t| t.kind == TaskKind::HumanReview)
                .unwrap();
            t.kind = TaskKind::Merge;
            t.status = TaskStatus::Waiting;
            t.block = None;
            t.waits = Some("Waiting for approval. The last one no longer counts.".into());
            let (id, row) = (t.id.clone(), t.row_id.clone());
            let pr = state.rows.iter().find_map(|r| r.pr.clone());
            (state.rows.iter_mut().find(|r| r.id == row).unwrap()).pr = pr;
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.simulate_resize(gpui::size(gpui::px(2400.), gpui::px(1600.)));
            settle(cx);
            let card: &'static str = format!("why-{id}").leak();
            assert!(cx.debug_bounds(card).is_some(), "{style:?}: on the card");

            open_detail(&ws, EntityRef::Task(id), cx);
            assert!(cx.debug_bounds("task-why").is_some(), "{style:?}: in it");
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            let (engine, inbox) = pabrica_core::EngineHandle::channel();
            pane.update(cx, |p, _| p.engine = engine.clone());
            ws.update(cx, |w, _| w.engine = engine);
            // Replies are kept, as the engine keeps them while it asks.
            let mut kept = Vec::new();
            let mut sent = |cx: &mut VisualTestContext| {
                cx.run_until_parked();
                let mut out = Vec::new();
                for e in inbox.requests.drain() {
                    match e.command {
                        Command::PrMerge { .. } => out.push("merge".to_owned()),
                        Command::AppConfirm { allow, .. } => out.push(format!("confirm {allow}")),
                        _ => continue,
                    }
                    kept.push(e.reply);
                }
                out
            };
            cx.simulate_keystrokes("shift-m");
            assert_eq!(sent(cx), ["merge"], "{style:?}");
            for (keys, want) in [("alt-y", "confirm true"), ("escape", "confirm false")] {
                for ask in [
                    "Merge \"Fix login\" with no approval?",
                    "Merge \"Fix login\"?\nlint-docs failed, not required",
                    "Merge \"Fix login\"?\nbuild failed, and pabrica cannot tell if it is required",
                ] {
                    ws.update_in(cx, |w, window, cx| {
                        let text = super::super::panels::confirm_text(ask, "pr.merge", true);
                        assert!(ask.starts_with(&text.head) && ask.ends_with(&text.body));
                        w.confirm("c1".into(), text, false, window, cx);
                    });
                    settle_question(cx);
                    cx.simulate_keystrokes("enter y shift-m");
                    assert!(sent(cx).is_empty(), "{style:?}: a stray key merged");
                    cx.simulate_keystrokes(keys);
                    assert_eq!(sent(cx), [want], "{style:?}: {keys}");
                    assert!(!cx.update(|w, cx| w.has_active_dialog(cx)));
                }
            }
        }
    });
}

/// The engine ends a question, for example because the PR was merged on GitHub.
#[test]
fn a_question_that_needs_no_answer_closes_and_says_why() {
    big_stack(|| {
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, FakeState::sample());
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            settle(cx);
            let ask = |id: &str, cx: &mut VisualTestContext| {
                ws.update_in(cx, |w, window, cx| {
                    let text = super::super::panels::confirm_text("Merge?", "pr.merge", true);
                    w.confirm(id.into(), text, false, window, cx);
                });
                settle_question(cx);
            };
            let end = |id: &str, cx: &mut VisualTestContext| {
                let (id, why) = (id.into(), "This PR was already merged.".into());
                ws.update_in(cx, |w, window, cx| {
                    w.on_event(pabrica_core::Event::ConfirmEnded { id, why }, window, cx)
                });
                cx.run_until_parked();
                cx.update(|w, cx| (w.has_active_dialog(cx), w.notifications(cx).len()))
            };
            ask("c1", cx);
            ask("c2", cx);
            assert_eq!(end("other", cx), (true, 0), "{style:?}");
            assert_eq!(end("c1", cx), (true, 1), "{style:?}: c2 is still asked");
            assert_eq!(end("c2", cx), (false, 2), "{style:?}");
            // One I answered already is not news.
            assert_eq!(end("c2", cx), (false, 2), "{style:?}");
            ask("c3", cx);
            cx.simulate_keystrokes("escape");
            assert_eq!(end("c3", cx), (false, 2), "{style:?}: answered with Esc");
        }
    });
}

/// An answer meant for the question before must not reach the one that takes its place.
#[test]
fn questions_show_one_at_a_time_and_a_new_one_takes_no_answer_for_half_a_second() {
    big_stack(|| {
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            for mine in [true, false] {
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = open_with(&mut app, FakeState::sample());
                cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
                settle(cx);
                let (engine, inbox) = pabrica_core::EngineHandle::channel();
                ws.update(cx, |w, _| w.engine = engine);
                let sent = |cx: &mut VisualTestContext| {
                    cx.run_until_parked();
                    let answer = |c| match c {
                        Command::AppConfirm { id, allow, .. } => Some((id, allow)),
                        _ => None,
                    };
                    let all = inbox.requests.drain().filter_map(|e| answer(e.command));
                    all.collect::<Vec<_>>()
                };
                let ask = |id: &str, cx: &mut VisualTestContext| {
                    ws.update_in(cx, |w, window, cx| {
                        let text = super::super::panels::confirm_text(id, "pr.merge", mine);
                        w.confirm(id.into(), text, false, window, cx);
                    });
                    cx.run_until_parked();
                };
                let end = |id: &str, cx: &mut VisualTestContext| {
                    let (id, why) = (id.into(), "Too late.".into());
                    ws.update_in(cx, |w, window, cx| {
                        w.on_event(pabrica_core::Event::ConfirmEnded { id, why }, window, cx)
                    });
                    cx.run_until_parked();
                };
                let yes = if mine {
                    "confirm-Merge"
                } else {
                    "confirm-Allow once"
                };
                let none: [(String, bool); 0] = [];
                let at = format!("{style:?}, mine: {mine}");

                ask("a", cx);
                cx.simulate_keystrokes("alt-y escape");
                assert_eq!(sent(cx), none, "{at}: it came up just now");
                settle_question(cx);
                assert!(cx.debug_bounds("confirm-more").is_none());
                for id in ["b", "c", "d"] {
                    ask(id, cx);
                }
                assert!(cx.debug_bounds("dialog-1").is_none(), "{at}: one at a time");
                assert!(cx.debug_bounds("confirm-more").is_some(), "{at}");
                // Pressed twice: the second press is not for the one that comes up.
                cx.simulate_keystrokes("alt-y");
                assert_eq!(sent(cx), [("a".to_owned(), true)], "{at}");
                cx.simulate_keystrokes("alt-y escape");
                let click = cx.debug_bounds(yes).expect(yes).center();
                cx.simulate_click(click, Default::default());
                assert_eq!(sent(cx), none, "{at}");

                // The one on screen ends by itself while I press its key.
                end("b", cx);
                cx.simulate_keystrokes("alt-y");
                assert_eq!(sent(cx), none, "{at}");
                // One that waits ends: it says so, and never shows.
                let notes =
                    |cx: &mut VisualTestContext| cx.update(|w, cx| w.notifications(cx).len());
                let before = notes(cx);
                end("d", cx);
                assert_eq!(notes(cx), before + 1, "{at}");
                settle_question(cx);
                cx.simulate_keystrokes("alt-y");
                assert_eq!(sent(cx), [("c".to_owned(), true)], "{at}");
                assert!(!cx.update(|w, cx| w.has_active_dialog(cx)), "{at}");
            }
        }
    });
}

/// My own question is under a card that ends by itself: the key for the card is not for mine.
#[test]
fn a_question_under_a_card_takes_no_answer_right_after_the_card_ends() {
    big_stack(|| {
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, FakeState::sample());
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            settle(cx);
            let ran = std::rc::Rc::new(std::cell::Cell::new(false));
            let run = ran.clone();
            cx.update(|window, cx| {
                let words = ("Close it?".to_owned(), "Claude works there.".to_owned());
                crate::ask::closes_mine(words, window, cx, move |_, _| run.set(true));
            });
            cx.run_until_parked();
            ws.update_in(cx, |w, window, cx| {
                let text = super::super::panels::confirm_text("Merge?", "pr.merge", true);
                w.confirm("c1".into(), text, false, window, cx);
            });
            settle_question(cx);
            ws.update_in(cx, |w, window, cx| {
                let (id, why) = ("c1".into(), "It is merged.".into());
                w.on_event(pabrica_core::Event::ConfirmEnded { id, why }, window, cx)
            });
            cx.run_until_parked();
            cx.simulate_keystrokes("alt-y");
            assert!(!ran.get(), "{style:?}");
            settle_question(cx);
            cx.simulate_keystrokes("alt-y");
            assert!(ran.get(), "{style:?}");
        }
    });
}

#[test]
fn a_merge_that_is_not_ready_shows_why_and_no_button() {
    big_stack(|| {
        let mut state = FakeState::sample();
        let t = (state.tasks.iter_mut())
            .find(|t| t.kind == TaskKind::HumanReview)
            .unwrap();
        t.kind = TaskKind::Merge;
        (t.status, t.block, t.waits) = (TaskStatus::Waiting, None, None);
        let id = t.id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        cx.simulate_resize(gpui::size(gpui::px(2400.), gpui::px(1600.)));
        open_detail(&ws, EntityRef::Task(id), cx);
        assert!(cx.debug_bounds("merge-button").is_some());
        assert!(cx.debug_bounds("merge-waits").is_none());
        let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
        pane.update(cx, |p, cx| {
            p.set_merge_waits("This PR is not ready to merge: it is a draft.", cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("merge-button").is_none());
        assert!(cx.debug_bounds("merge-waits").is_some());
    });
}

/// A plan of Ask Claude with five items and a 60-line comment: I can read all of it by key.
#[test]
fn a_long_plan_scrolls_by_key_and_says_there_is_more_below() {
    big_stack(|| {
        let item = |n: i32| {
            let lines: Vec<String> = (0..60).map(|l| format!("> line {l} of it")).collect();
            format!(
                "\n\n{n} \"Fix login\"\nSystem.State: \"New\" -> \"Active\"\nNew comment:\n{}",
                lines.join("\n")
            )
        };
        let plan: String = (1..=5).map(item).collect();
        let ask = format!("Change 5 work items in TFS?{plan}");
        for style in super::answers::STYLES {
            for (w, h) in [(1100., 700.), (640., 420.)] {
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = open(&mut app);
                cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
                cx.simulate_resize(gpui::size(gpui::px(w), gpui::px(h)));
                let (engine, inbox) = pabrica_core::EngineHandle::channel();
                ws.update_in(cx, |ws, window, cx| {
                    ws.engine = engine;
                    let text = crate::shell::panels::confirm_text(&ask, "workitem.change", true);
                    ws.confirm("c1".into(), text, false, window, cx);
                });
                settle_question(cx);
                let more = |cx: &mut VisualTestContext| {
                    cx.run_until_parked();
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                    let bottom = cx.debug_bounds("dialog-0").expect("a dialog").bottom();
                    for b in ["confirm-OK", "confirm-Cancel"] {
                        let at = cx.debug_bounds(b).expect(b);
                        assert!(at.bottom() <= bottom && bottom <= gpui::px(h), "{b} {at:?}");
                    }
                    let (more, end) = (cx.debug_bounds("more-below"), cx.debug_bounds("text-end"));
                    assert_ne!(more.is_some(), end.is_some(), "{style:?} {w}x{h}");
                    more.is_some()
                };
                assert!(more(cx), "said before any key, {style:?} {w}x{h}");
                for (to_end, back) in [("shift-g", "g g"), ("shift-g", "k"), ("shift-g", "up")] {
                    cx.simulate_keystrokes(to_end);
                    assert!(!more(cx), "{to_end}, {style:?} {w}x{h}");
                    // In vim style the cursor goes up through the lines in view first.
                    for _ in 0..40 {
                        if !more(cx) {
                            cx.simulate_keystrokes(back);
                        }
                    }
                    assert!(more(cx), "{back}, {style:?} {w}x{h}");
                }
                for (down, up) in [
                    ("j", "k"),
                    ("down", "up"),
                    ("ctrl-d", "ctrl-u"),
                    ("ctrl-f", "ctrl-b"),
                    ("pagedown", "pageup"),
                ] {
                    cx.simulate_keystrokes("g g");
                    let mut n = 0;
                    while more(cx) {
                        cx.simulate_keystrokes(down);
                        n += 1;
                        assert!(n < 2000, "{down} never gets to the end, {style:?}");
                    }
                    assert!(n > 1, "{down}: {n}");
                    for _ in 0..40 {
                        if !more(cx) {
                            cx.simulate_keystrokes(up);
                        }
                    }
                    assert!(more(cx), "{up}, {style:?}");
                }
                let answers = |allow_only: bool| {
                    (inbox.requests.drain())
                        .filter(|e| match e.command {
                            pabrica_core::Command::AppConfirm { allow, .. } => allow || !allow_only,
                            _ => false,
                        })
                        .count()
                };
                assert_eq!(answers(false), 0, "a scroll key answers nothing");
                cx.simulate_keystrokes("g g");
                assert!(more(cx));
                // Yes does not wait for the end of the text.
                cx.simulate_keystrokes("alt-y");
                cx.run_until_parked();
                assert_eq!(answers(true), 1);
            }
        }
    });
}

#[test]
fn a_short_question_says_nothing_of_more() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        ws.update_in(cx, |w, window, cx| {
            let text = crate::shell::panels::confirm_text("Merge?\nInto main.", "pr.merge", true);
            w.confirm("c1".into(), text, false, window, cx);
        });
        settle_question(cx);
        assert!(cx.debug_bounds("confirm-Merge").is_some());
        assert!(cx.debug_bounds("more-below").is_none());
        assert!(cx.debug_bounds("text-end").is_none());
    });
}

/// An agent opened a page while a question was up: Alt+N went nowhere and page keys worked under it.
#[test]
fn a_page_opened_by_the_api_leaves_the_keys_with_the_open_question() {
    use gpui::Focusable as _;
    use pabrica_core::{Event, Route};
    big_stack(|| {
        let row = FakeState::sample().rows[0].id.clone();
        let routes = [
            Route::Logs,
            Route::Devops(None),
            Route::Settings(None),
            Route::Entity(EntityRef::Row(row)),
        ];
        for style in super::answers::STYLES {
            for route in routes.clone() {
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = open(&mut app);
                cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
                let (engine, inbox) = pabrica_core::EngineHandle::channel();
                ws.update_in(cx, |w, window, cx| {
                    w.engine = engine;
                    let text = crate::shell::panels::confirm_text("Merge?", "pr.merge", false);
                    w.confirm("c1".into(), text, false, window, cx);
                });
                settle_question(cx);
                let to = route.clone();
                ws.update_in(cx, |w, window, cx| {
                    w.on_event(Event::Navigate { route: to }, window, cx)
                });
                settle(cx);
                cx.simulate_keystrokes("alt-n");
                cx.run_until_parked();
                let no = (inbox.requests.drain())
                    .any(|e| matches!(e.command, Command::AppConfirm { allow: false, .. }));
                assert!(no, "{style:?}: Alt+N after {route:?}");
                settle(cx);
                cx.update(|w, cx| {
                    assert!(!w.has_active_dialog(cx));
                    let on = w
                        .focused(cx)
                        .is_some_and(|f| ws.read(cx).focus_handle(cx).contains(&f, w));
                    assert!(on, "{style:?}: the page has the keys after {route:?}");
                });
            }
        }
    });
}
