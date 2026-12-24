//! Drags and right-click menus, driven by the mouse in a whole window.

use gpui::{Modifiers, MouseButton, Pixels, Point, VisualTestContext, point};
use pabrica_core::{BoardFilter, Reply, fixtures::FakeState};

use super::keyboard_tests::{big_stack, open, settle};
use super::*;

fn at(name: String, cx: &mut VisualTestContext) -> gpui::Bounds<Pixels> {
    let name: &'static str = name.leak();
    cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}"))
}

/// Drags from `from` to where `to` says, asked once the drag is on, as the page may move then.
fn drag(
    from: Point<Pixels>,
    to: impl FnOnce(&mut VisualTestContext) -> Point<Pixels>,
    cx: &mut VisualTestContext,
) {
    let (left, none) = (MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(from, None, none);
    cx.simulate_mouse_down(from, left, none);
    cx.simulate_mouse_move(from + point(px(4.), px(4.)), Some(left), none);
    settle(cx);
    let to = to(cx);
    cx.simulate_mouse_move(to, Some(left), none);
    cx.simulate_mouse_up(to, left, none);
    settle(cx);
}

fn rows(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    let engine = ws.read_with(cx, |w, _| w.engine.clone());
    let cmd = Command::BoardGet {
        filter: BoardFilter::default(),
    };
    let Ok(Reply::Board(b)) = engine.call_blocking(cmd) else {
        panic!("no board");
    };
    (b.rows.iter()).map(|r| r.row.id.0.clone()).collect()
}

#[test]
fn a_dragged_row_lands_where_the_line_shows_and_can_go_last() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        cx.simulate_resize(gpui::size(px(1400.), px(900.)));
        settle(cx);
        let was = rows(&ws, cx);
        let lane =
            |i: usize| move |cx: &mut VisualTestContext| at(format!("lane-{i}"), cx).center();
        let grab = |cx: &mut VisualTestContext| {
            at("row-card-0".into(), cx).origin + point(px(20.), px(20.))
        };

        let from = at("row-card-1".into(), cx).origin + point(px(20.), px(20.));
        drag(from, lane(0), cx);
        let up = rows(&ws, cx);
        assert_eq!(up[..2], [was[1].clone(), was[0].clone()], "up one");
        let full = at("row-card-0".into(), cx).size.height;
        assert!(full > px(60.), "lanes are full height again: {full:?}");

        let from = grab(cx);
        drag(from, lane(1), cx);
        assert_eq!(rows(&ws, cx), was, "down one");

        let from = grab(cx);
        drag(from, lane(was.len() - 1), cx);
        assert_eq!(rows(&ws, cx).last(), was.first(), "to the end");

        // Let go over the sidebar: nothing moves, and the lanes open again.
        let before = rows(&ws, cx);
        let from = grab(cx);
        drag(from, |_| point(px(60.), px(500.)), cx);
        assert_eq!(rows(&ws, cx), before);
        assert!(at("row-card-0".into(), cx).size.height > px(60.));
    });
}

#[test]
fn a_card_dragged_to_a_column_asks_the_engine_to_move_it() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        cx.simulate_resize(gpui::size(px(1400.), px(900.)));
        settle(cx);
        let id = pabrica_core::TaskId::from("task_5");
        let from = at("card-task_5".into(), cx).center();
        let closed = |cx: &mut VisualTestContext| {
            let lane = at("lane-0".into(), cx);
            point(lane.right() - px(40.), lane.center().y)
        };
        drag(from, closed, cx);
        let engine = ws.read_with(cx, |w, _| w.engine.clone());
        let Ok(Reply::Task(t)) = engine.call_blocking(Command::TaskGet { id }) else {
            panic!("no task");
        };
        assert_eq!(t.view.task.status, pabrica_core::TaskStatus::Closed);
    });
}

/// In a window too low for all pages, the wheel and the keys bring the pins into view.
#[test]
fn pins_below_the_edge_are_reached_by_wheel_and_by_key() {
    use crate::keymap::KeymapStyle;
    big_stack(|| {
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            for h in [900., 700.] {
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = open(&mut app);
                cx.update(|_, cx| crate::keymap::apply(&Default::default(), style, cx));
                cx.simulate_resize(gpui::size(px(1400.), px(h)));
                let sidebar = ws.read_with(cx, |w, _| w.sidebar.clone());
                sidebar.update(cx, |s, cx| s.pin_for_test(&["a", "b", "c"], cx));
                settle(cx);
                let shows = |cx: &mut VisualTestContext| {
                    settle(cx);
                    let view = sidebar.read_with(cx, |s, _| s.recent_view());
                    let pin = at("pin-2".into(), cx);
                    pin.top() >= view.top() - px(1.) && pin.bottom() <= view.bottom() + px(1.)
                };
                let view = sidebar.read_with(cx, |s, _| s.recent_view().center());
                let wheel = |y: f32, cx: &mut VisualTestContext| {
                    cx.simulate_event(gpui::ScrollWheelEvent {
                        position: view,
                        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(y))),
                        ..Default::default()
                    });
                };
                assert!(!shows(cx), "{h}: not in view at the start");
                for _ in 0..100 {
                    if !shows(cx) {
                        wheel(-20., cx);
                    }
                }
                assert!(
                    shows(cx),
                    "{h}: by wheel: {:?} in {:?}",
                    at("pin-2".into(), cx),
                    sidebar.read_with(cx, |s, _| s.recent_view())
                );
                wheel(3000., cx);
                assert!(!shows(cx));
                cx.dispatch_action(crate::keymap::FocusSidebar);
                let down = if style == KeymapStyle::Vim {
                    "j"
                } else {
                    "down"
                };
                for _ in 0..40 {
                    if !shows(cx) {
                        cx.simulate_keystrokes(down);
                    }
                }
                assert!(shows(cx), "{h}: by key in {style:?}");
            }
        }
    });
}

#[test]
fn a_dragged_pin_takes_the_place_it_is_dropped_on() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        // At 900 the pins are below the edge of the pages, and a drag does not scroll them.
        cx.simulate_resize(gpui::size(px(1400.), px(1000.)));
        let sidebar = ws.read_with(cx, |w, _| w.sidebar.clone());
        sidebar.update(cx, |s, cx| s.pin_for_test(&["a", "b", "c"], cx));
        settle(cx);
        let order = |cx: &mut VisualTestContext| sidebar.read_with(cx, |s, _| s.pin_titles());
        let spot = |j: usize| move |cx: &mut VisualTestContext| at(format!("pin-{j}"), cx).center();
        let from = spot(0)(cx);
        drag(from, spot(2), cx);
        assert_eq!(order(cx), ["b", "c", "a"]);
        let from = spot(1)(cx);
        drag(from, spot(0), cx);
        assert_eq!(order(cx), ["c", "b", "a"]);
        let opened = ws.read_with(cx, |w, _| w.pinned.len() + w.tabs.len());
        assert_eq!(opened, 0, "a drag opens no page");
    });
}

#[test]
fn a_todo_is_moved_by_mouse_and_by_key_among_those_with_no_date() {
    use crate::keymap::KeymapStyle;
    for style in [KeymapStyle::Vim, KeymapStyle::Default] {
        big_stack(move || {
            let mut state = FakeState::sample();
            let one = state.todos[0].clone();
            state.todos = (["a", "b", "c", "dated"].iter().zip(0..))
                .map(|(n, order)| pabrica_core::Todo {
                    id: (*n).into(),
                    title: (*n).into(),
                    due_at: (*n == "dated").then(chrono::Utc::now),
                    done_at: None,
                    order,
                    ..one.clone()
                })
                .collect();
            state.reminders.clear();
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = super::keyboard_tests::open_with(&mut app, state);
            cx.update(|_, cx| crate::keymap::apply(&Default::default(), style, cx));
            cx.simulate_resize(gpui::size(px(1100.), px(600.)));
            ws.update_in(cx, |w, window, cx| w.go(Route::Todo, window, cx));
            settle(cx);
            let todo = ws.read_with(cx, |w, _| w.todo.clone());
            let order = |cx: &mut VisualTestContext| {
                settle(cx);
                let all = todo.read_with(cx, |t, _| t.order_for_test());
                all.into_iter().filter(|t| t != "dated").collect::<String>()
            };
            let spot = |n: &str| {
                let name = format!("todo-line-{n}");
                move |cx: &mut VisualTestContext| at(name, cx).center()
            };
            assert_eq!(order(cx), "abc");
            let from = spot("a")(cx);
            drag(from, spot("c"), cx);
            assert_eq!(order(cx), "bca", "{style:?}: down, to the end");
            let from = spot("a")(cx);
            drag(from, spot("b"), cx);
            assert_eq!(order(cx), "abc", "{style:?}: up, to the start");
            let from = spot("a")(cx);
            drag(from, spot("dated"), cx);
            assert_eq!(
                order(cx),
                "abc",
                "{style:?}: a date is not changed by a drag"
            );
            for (keys, want) in [
                ("alt-j", "bac"),
                ("alt-down", "bca"),
                ("alt-k", "bac"),
                ("alt-up", "abc"),
                ("alt-j alt-j", "bca"),
            ] {
                cx.simulate_keystrokes(keys);
                assert_eq!(order(cx), want, "{style:?} {keys}");
                cx.executor()
                    .advance_clock(std::time::Duration::from_millis(200));
                assert_eq!(order(cx), want, "{style:?} {keys}: as the engine has it");
            }
        });
    }
}

#[test]
fn dragging_an_edge_resizes_its_panel() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        cx.simulate_resize(gpui::size(px(1400.), px(900.)));
        let row = FakeState::sample().rows[0].id.clone();
        ws.update_in(cx, |w, window, cx| {
            w.go(Route::Entity(EntityRef::Row(row)), window, cx)
        });
        settle(cx);
        let edge = |name: &str, cx: &mut VisualTestContext| at(name.to_owned(), cx).center();
        for (name, by) in [
            ("sidebar-resize", point(px(60.), px(0.))),
            ("detail-resize", point(px(-80.), px(0.))),
            ("sidebar-agents-resize", point(px(0.), px(-50.))),
        ] {
            let from = edge(name, cx);
            drag(from, |_| from + by, cx);
            let now = edge(name, cx);
            let off = now - from - by;
            assert!(
                off.x.abs() <= px(2.) && off.y.abs() <= px(2.),
                "{name}: {from:?} to {now:?}"
            );
        }
    });
}

#[test]
fn a_right_click_opens_the_menu_and_its_entries_copy() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        cx.simulate_resize(gpui::size(px(1400.), px(900.)));
        settle(cx);
        let state = FakeState::sample();
        let row = &state.rows[0];
        let task = state.tasks.iter().find(|t| t.id.0 == "task_5").unwrap();
        let todo = state.todos.iter().find(|t| !t.is_done()).unwrap();
        let past = &state.history[0];
        for (route, name, want) in [
            (
                Route::Board,
                "row-card-0".to_owned(),
                [row.title.clone(), row.short_ref()],
            ),
            (
                Route::Board,
                format!("card-{}", task.id.0),
                [task.title.clone(), task.short_ref()],
            ),
            (
                Route::Todo,
                format!("todo-line-{}", todo.id.as_str()),
                [todo.title.clone(), String::new()],
            ),
            (
                Route::History,
                format!("history-{}", past.id.0),
                [past.title.clone(), String::new()],
            ),
        ] {
            ws.update_in(cx, |w, window, cx| w.go(route.clone(), window, cx));
            settle(cx);
            let spot = at(name.clone(), cx).origin + point(px(30.), px(12.));
            check_menu(&name, spot, &want, cx);
        }
    });
}

/// Right-clicks `spot`. The first entry is clicked, the second chosen by key: each copies its
/// `want`, where an empty one means any text.
fn check_menu(name: &str, spot: Point<Pixels>, want: &[String], cx: &mut VisualTestContext) {
    let mut seen = Vec::new();
    for way in ["mouse", "keys"] {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("nothing".into()));
        cx.simulate_mouse_move(spot, None, Modifiers::default());
        cx.simulate_mouse_down(spot, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(spot, MouseButton::Right, Modifiers::default());
        settle(cx);
        match way {
            "mouse" => cx.simulate_click(spot + point(px(30.), px(18.)), Modifiers::default()),
            _ => cx.simulate_keystrokes("down down enter"),
        }
        settle(cx);
        let got = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
        assert_ne!(got, "nothing", "{name} by {way}");
        seen.push(got);
    }
    for (got, want) in seen.iter().zip(want).filter(|(_, w)| !w.is_empty()) {
        assert_eq!(got, want, "{name}");
    }
}
