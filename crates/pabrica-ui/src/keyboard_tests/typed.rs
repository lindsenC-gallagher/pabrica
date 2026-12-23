//! Esc leaves a box before it closes a form, and a closed form has its text when it opens again.

use gpui::{AppContext as _, Entity, Focusable as _, VisualTestContext, point, px};
use gpui_component::WindowExt as _;
use pabrica_core::{BoardFilter, Command, Reply};

use super::answers::{STYLES, dialog_open};
use super::{Workspace, big_stack, open, settle};
use crate::keymap;

fn board(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let board = ws.read_with(cx, |w, _| w.board.clone());
    cx.update(|window, cx| window.focus(&board.focus_handle(cx), cx));
}

/// Every row and task title.
fn titles(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    settle(cx);
    let engine = ws.read_with(cx, |w, _| w.engine.clone());
    let filter = BoardFilter::default();
    let Ok(Reply::Board(b)) = engine.call_blocking(Command::BoardGet { filter }) else {
        panic!("no board");
    };
    let rows = b.rows.iter();
    let all = rows.flat_map(|r| {
        let tasks = r.tasks.iter().map(|t| t.task.title.clone());
        std::iter::once(r.row.title.clone()).chain(tasks)
    });
    all.collect::<Vec<_>>().join("\n")
}

fn keys(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    settle(cx);
}

#[test]
fn a_form_keeps_its_text_however_it_closes_until_it_is_sent() {
    big_stack(|| {
        for style in STYLES {
            for key in ["n", "t"] {
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = open(&mut app);
                cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
                cx.update(|window, _| window.activate_window());
                board(&ws, cx);
                keys(key, cx);
                assert!(dialog_open(cx), "{style:?} {key}");
                if key == "n" {
                    // From Link to Title.
                    keys("enter", cx);
                    assert!(dialog_open(cx), "{style:?}: Enter in Link goes to Title");
                }
                cx.simulate_input("typed");
                keys("escape", cx);
                assert!(dialog_open(cx), "{style:?} {key}: Esc only leaves the box");
                keys("x", cx);
                keys("i", cx);
                cx.simulate_input(" one");
                keys("escape", cx);
                keys("escape", cx);
                assert!(!dialog_open(cx), "{style:?} {key}");
                board(&ws, cx);

                keys(key, cx);
                cx.simulate_input(" two");
                cx.simulate_click(point(px(5.), px(500.)), Default::default());
                settle(cx);
                assert!(
                    !dialog_open(cx),
                    "{style:?} {key}: a click outside closes it"
                );
                board(&ws, cx);
                keys(key, cx);
                cx.simulate_input(" three");
                cx.update(|window, cx| window.close_dialog(cx));
                settle(cx);
                let left = cx.update(|_, cx| crate::unsaved::names(cx));
                assert_eq!(left.len(), 1, "a quit asks about it: {left:?}");

                board(&ws, cx);
                keys(key, cx);
                cx.simulate_input(" four");
                keys("escape ctrl-enter", cx);
                let title = "typed one two three four";
                assert_eq!(titles(&ws, cx).matches(title).count(), 1, "{style:?} {key}");
                assert!(!dialog_open(cx));
                assert!(cx.update(|_, cx| crate::unsaved::names(cx)).is_empty());
                board(&ws, cx);
                keys(key, cx);
                keys("escape enter", cx);
                assert!(
                    dialog_open(cx),
                    "{style:?} {key}: it is empty, so nothing is sent"
                );
                assert_eq!(titles(&ws, cx).matches(title).count(), 1);
            }
        }
    });
}

#[test]
fn the_new_todo_box_keeps_its_text_until_it_is_sent() {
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
            let text = |cx: &mut VisualTestContext| todo.read_with(cx, |t, cx| t.prompt_text(cx));
            keys("n", cx);
            cx.simulate_input("Buy milk");
            keys("escape", cx);
            assert_eq!(text(cx).as_deref(), Some("Buy milk"), "{style:?}");
            keys("i", cx);
            cx.simulate_input("s");
            keys("escape escape", cx);
            assert_eq!(text(cx), None, "{style:?}: the second Esc closes it");
            assert_eq!(cx.update(|_, cx| crate::unsaved::names(cx)), ["a todo"]);
            keys("n", cx);
            assert_eq!(text(cx).as_deref(), Some("Buy milks"), "{style:?}");
            keys("escape enter", cx);
            assert_eq!(
                text(cx).as_deref(),
                Some(""),
                "{style:?}: sent, ready for the next"
            );
            assert!(cx.update(|_, cx| crate::unsaved::names(cx)).is_empty());

            // A short answer about one todo: kept too, but no quit asks about it.
            keys("escape escape", cx);
            keys("d", cx);
            cx.simulate_input("fr");
            keys("escape escape", cx);
            assert!(cx.update(|_, cx| crate::unsaved::names(cx)).is_empty());
            keys("d", cx);
            assert_eq!(text(cx).as_deref(), Some("fr"), "{style:?}");
        }
    });
}

#[test]
fn the_snooze_picker_keeps_a_time_until_it_is_picked() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (_ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let got = std::rc::Rc::new(std::cell::Cell::new(None));
            let ask = |item: &str, cx: &mut VisualTestContext| {
                let got = got.clone();
                cx.update(|window, cx| {
                    crate::snooze_picker::open(
                        "Snooze",
                        item,
                        move |t, _, _| got.set(Some(t)),
                        window,
                        cx,
                    )
                });
                settle(cx);
                keys("j j j j", cx);
            };
            ask("one", cx);
            cx.simulate_input("2");
            keys("escape", cx);
            assert!(dialog_open(cx), "{style:?}");
            keys("escape", cx);
            assert!(!dialog_open(cx), "{style:?}");
            // Another one starts empty: "h" alone is no time.
            ask("two", cx);
            cx.simulate_input("h");
            keys("enter", cx);
            assert!(got.get().is_none(), "{style:?}");
            assert!(dialog_open(cx), "{style:?}: it says it cannot read that");
            keys("escape escape", cx);
            ask("one", cx);
            cx.simulate_input("h");
            keys("enter", cx);
            let hours = (got.get().unwrap() - chrono::Utc::now()).num_minutes();
            assert!((115..=121).contains(&hours), "{style:?}: {hours}");
        }
    });
}

#[test]
fn a_form_opened_from_a_link_is_kept_only_when_i_typed_in_it() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let board = ws.read_with(cx, |w, _| w.board.clone());
            let url = "https://github.com/o/r/pull/12345";
            let from_link = |cx: &mut VisualTestContext| {
                let kind = pabrica_core::RowKind::Feature;
                board.update_in(cx, |b, window, cx| {
                    b.new_row_from_link(kind, url, window, cx)
                });
                settle(cx);
            };
            from_link(cx);
            keys("escape escape", cx);
            assert!(!dialog_open(cx), "{style:?}");
            assert!(cx.update(|_, cx| crate::unsaved::names(cx)).is_empty());
            from_link(cx);
            assert!(dialog_open(cx));
            cx.simulate_input("?x=1");
            let names = cx.update(|_, cx| crate::unsaved::names(cx));
            assert_eq!(names, ["a new row"], "{style:?}");
            keys("escape escape", cx);
            assert!(!cx.update(|_, cx| crate::unsaved::names(cx)).is_empty());
            // A quit asks about it, so `n` finds it.
            cx.update(|window, _| window.activate_window());
            self::board(&ws, cx);
            keys("n", cx);
            assert!(dialog_open(cx));
            keys("escape escape", cx);
            assert_eq!(cx.update(|_, cx| crate::unsaved::names(cx)), ["a new row"]);
        }
    });
}

#[test]
fn alt_o_to_the_row_that_has_the_link_keeps_a_typed_title() {
    big_stack(|| {
        for style in STYLES {
            for typed in [true, false] {
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = open(&mut app);
                cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
                cx.update(|window, _| window.activate_window());
                board(&ws, cx);
                keys("n", cx);
                cx.simulate_input("https://example.com/1");
                if typed {
                    keys("enter", cx);
                    cx.simulate_input("My title");
                }
                // The link has been looked up.
                settle(cx);
                let row = pabrica_core::fixtures::FakeState::sample().rows[0]
                    .id
                    .clone();
                let b = ws.read_with(cx, |w, _| w.board.clone());
                b.update(cx, |b, cx| b.link_is_on(row, cx));
                settle(cx);
                keys("alt-o", cx);
                assert!(!dialog_open(cx), "{style:?}");
                let left = cx.update(|_, cx| crate::unsaved::names(cx));
                assert_eq!(!left.is_empty(), typed, "{style:?}");
            }
        }
    });
}

/// A refusal comes late: it neither loses its own text nor replaces what I typed since.
#[test]
fn a_refused_todo_or_form_keeps_its_text() {
    big_stack(|| {
        for style in STYLES {
            let (engine, inbox) = pabrica_core::EngineHandle::channel();
            let fake = pabrica_core::fixtures::FakeEngine::start();
            std::thread::spawn(move || {
                while let Ok(e) = inbox.requests.recv() {
                    let _ = e.reply.send(match e.command {
                        Command::TodoCreate(_) | Command::RowCreate(_) => {
                            Err(pabrica_core::EngineError::not_found("the store is busy"))
                        }
                        c => fake.call_blocking(c),
                    });
                }
            });
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = super::open_on(&mut app, engine);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.update(|window, _| window.activate_window());
            ws.update_in(cx, |w, window, cx| {
                w.go(pabrica_core::Route::Todo, window, cx)
            });
            let todo = ws.read_with(cx, |w, _| w.todo.clone());
            cx.update(|window, cx| window.focus(&todo.focus_handle(cx), cx));
            settle(cx);
            keys("n", cx);
            cx.simulate_input("Buy milk");
            keys("enter", cx);
            settle(cx);
            let text = todo.read_with(cx, |t, cx| t.prompt_text(cx));
            assert_eq!(text.as_deref(), Some("Buy milk"), "{style:?}");

            cx.update(|_, cx| {
                let (old, new) = (cx.new(|_| 1), cx.new(|_| 2));
                crate::kept::keep("f", &new, cx);
                crate::kept::keep_refused("f", &old, cx);
                assert_eq!(crate::kept::form::<i32>("f", cx), Some(new));
                let (id, form) = crate::kept::waiting("f", cx, |n: &i32| *n == 1).unwrap();
                assert_eq!((id.as_str(), form), ("f refused", old));
            });
        }
    });
}
