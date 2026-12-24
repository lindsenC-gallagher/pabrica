//! Small faults from the walk through every page, in both key styles.

use std::time::Duration;

use gpui::{Entity, VisualTestContext, px, size};
use gpui_component::WindowExt as _;
use pabrica_core::fixtures::FakeState;
use pabrica_core::{Activity, Command, EntityRef, Notification, TaskPatch, TaskStatus};

use super::answers::STYLES;
use super::{big_stack, open_detail, open_with, settle};
use crate::keymap::{self, KeymapStyle};
use crate::shell::Workspace;

fn in_both(f: impl Fn(&Entity<Workspace>, &mut VisualTestContext, KeymapStyle) + Send + 'static) {
    big_stack(move || {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, FakeState::sample());
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.simulate_resize(size(px(1100.), px(600.)));
            settle(cx);
            f(&ws, cx, style);
        }
    });
}

#[test]
fn the_board_toolbar_is_a_few_lines_beside_an_open_pane() {
    in_both(|ws, cx, style| {
        cx.update(|_, cx| crate::panel::update(cx, |p| p.detail.pinned = true));
        ws.update_in(cx, |w, window, cx| w.focus_page(window, cx));
        cx.simulate_keystrokes("j enter");
        for _ in 0..3 {
            settle(cx);
        }
        let bar = cx.debug_bounds("board-toolbar").unwrap();
        assert!(
            bar.size.width < px(560.),
            "{style:?}: a pane is open: {bar:?}"
        );
        assert!(bar.size.height < px(135.), "{style:?}: {bar:?}");
    });
}

#[test]
fn the_sidebar_shows_the_queue_and_the_bells_in_the_smallest_window() {
    in_both(|_, cx, style| {
        for name in ["sidebar-queue", "sidebar-bells"] {
            let b = cx.debug_bounds(name).unwrap();
            assert!(b.bottom() <= px(600.), "{style:?} {name}: {b:?}");
        }
    });
}

#[test]
fn pagerduty_shows_my_shift_and_the_alerts_i_have_not_acknowledged() {
    in_both(|ws, cx, style| {
        let shift = pabrica_core::OnCall {
            name: "Cloud".into(),
            escalation_level: 1,
            until: None,
        };
        let mut show = |alerts, on: Option<&pabrica_core::OnCall>| {
            let sidebar = ws.read_with(cx, |w, _| w.sidebar.clone());
            let on = on.cloned();
            sidebar.update_in(cx, |s, window, _| {
                s.set_pager(alerts, on);
                window.refresh();
            });
            cx.run_until_parked();
            (
                cx.debug_bounds("on-shift").map(|b| b.top()),
                cx.debug_bounds("alerts").map(|b| b.top()),
            )
        };
        assert_eq!(show(0, None), (None, None), "{style:?}");
        let (dot, number) = show(3, Some(&shift));
        assert!(dot.is_some() && number.is_some(), "{style:?}: DevOps line");
        assert_eq!(show(0, Some(&shift)).1, None, "{style:?}: all answered");
        // With DevOps open they move down to its PagerDuty line.
        ws.update_in(cx, |w, window, cx| {
            w.go(pabrica_core::Route::Devops(None), window, cx)
        });
        settle(cx);
        let mut show = |alerts, on: Option<&pabrica_core::OnCall>| {
            let sidebar = ws.read_with(cx, |w, _| w.sidebar.clone());
            let on = on.cloned();
            sidebar.update_in(cx, |s, window, _| {
                s.set_pager(alerts, on);
                window.refresh();
            });
            cx.run_until_parked();
            cx.debug_bounds("on-shift").map(|b| b.top())
        };
        assert!(show(3, Some(&shift)).is_some(), "{style:?}: PagerDuty line");
        assert_eq!(show(0, None), None, "{style:?}");
    });
}

#[test]
fn a_folded_section_is_open_while_the_cursor_is_in_it() {
    in_both(|ws, cx, style| {
        let sidebar = ws.read_with(cx, |w, _| w.sidebar.clone());
        cx.dispatch_action(keymap::FocusSidebar);
        settle(cx);
        sidebar.update(cx, |s, cx| {
            s.fold_all();
            cx.notify();
        });
        settle(cx);
        let (down, up) = match style {
            KeymapStyle::Vim => ("j", "k"),
            KeymapStyle::Default => ("down", "up"),
        };
        let all = |cx: &mut VisualTestContext| sidebar.read_with(cx, |s, _| s.folds());
        let has: Vec<bool> = all(cx).iter().map(|f| f.2 > 0).collect();
        assert!(has.iter().filter(|h| **h).count() >= 2, "{has:?}");
        for key in [down, up] {
            let mut visited = vec![false; has.len()];
            for _ in 0..80 {
                cx.simulate_keystrokes(key);
                settle(cx);
                for (i, (shut, on, _)) in all(cx).into_iter().enumerate() {
                    assert_eq!(shut, !on, "{style:?} {key}: section {i}");
                    visited[i] |= on;
                }
            }
            assert_eq!(visited, has, "{style:?} {key}: it goes through each");
        }
        // Leaving the sidebar folds the one the cursor is in.
        for _ in 0..80 {
            cx.simulate_keystrokes(down);
            settle(cx);
        }
        assert!(all(cx).iter().any(|f| f.1), "{style:?}");
        ws.update_in(cx, |w, window, cx| w.focus_page(window, cx));
        settle(cx);
        assert!(all(cx).iter().all(|f| f.0), "{style:?}: folded again");
    });
}

#[test]
fn the_rest_response_goes_full_screen_and_resizes_by_the_apps_own_keys() {
    in_both(|ws, cx, style| {
        let rest = ws.read_with(cx, |w, _| w.rest.clone());
        ws.update_in(cx, |w, window, cx| {
            w.go(pabrica_core::Route::Rest, window, cx)
        });
        settle(cx);
        rest.update_in(cx, |r, window, cx| {
            r.response = Some(pabrica_core::RestResponse {
                status: 200,
                body: "{}".into(),
                ..Default::default()
            });
            r.set_vim(style == KeymapStyle::Vim, cx);
            r.focus_editor(window, cx);
            cx.notify();
        });
        settle(cx);
        let high = |cx: &mut VisualTestContext| {
            settle(cx);
            cx.debug_bounds("rest-response").unwrap().size.height
        };
        let (wider, big) = match style {
            KeymapStyle::Vim => ("space w >", "space shift-p"),
            KeymapStyle::Default => ("alt-shift-right", "ctrl-shift-m"),
        };
        let was = high(cx);
        cx.simulate_keystrokes(wider);
        assert!(high(cx) < was, "{style:?}: a bigger editor");
        cx.simulate_keystrokes(big);
        assert!(high(cx) > was, "{style:?}");
        settle(cx);
        // The response has the keys now, and takes the same ones as the editor.
        assert!(rest.read_with(cx, |r, _| r.in_response), "{style:?}");
        for full in [false, true] {
            cx.simulate_keystrokes(big);
            settle(cx);
            assert_eq!(rest.read_with(cx, |r, _| r.full), full, "{style:?}");
        }
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(!rest.read_with(cx, |r, _| r.full), "{style:?}");
    });
}

#[test]
fn the_editors_text_grows_by_key_and_by_ctrl_and_the_wheel() {
    in_both(|ws, cx, style| {
        let rest = ws.read_with(cx, |w, _| w.rest.clone());
        ws.update_in(cx, |w, window, cx| {
            w.go(pabrica_core::Route::Rest, window, cx)
        });
        settle(cx);
        rest.update_in(cx, |r, window, cx| {
            r.set_vim(style == KeymapStyle::Vim, cx);
            r.focus_editor(window, cx);
        });
        let sizes = |cx: &mut VisualTestContext| {
            settle(cx);
            cx.update(|_, cx| (crate::zoom::editor_size(cx), crate::zoom::size(cx)))
        };
        let (was, app) = sizes(cx);
        cx.simulate_keystrokes("ctrl-alt-= ctrl-alt-=");
        assert_eq!(sizes(cx), (was + 2., app), "{style:?}: only the editors");
        cx.simulate_keystrokes("ctrl-alt--");
        assert_eq!(sizes(cx).0, was + 1., "{style:?}");
        let over = cx.debug_bounds("rest-editor").unwrap().center();
        let wheel = |y: f32, control: bool, cx: &mut VisualTestContext| {
            cx.simulate_event(gpui::ScrollEvent {
                position: over,
                delta: gpui::ScrollDelta::Lines(gpui::point(0., y)),
                modifiers: gpui::Modifiers {
                    control,
                    ..Default::default()
                },
                ..Default::default()
            })
        };
        wheel(3., true, cx);
        assert_eq!(sizes(cx).0, was + 2., "{style:?}: one step a notch");
        wheel(3., false, cx);
        assert_eq!(sizes(cx).0, was + 2., "{style:?}: it only scrolls");
        wheel(-3., true, cx);
        assert_eq!(sizes(cx).0, was + 1., "{style:?}");
        cx.simulate_keystrokes("ctrl-alt-0");
        assert_eq!(sizes(cx), (was, app), "{style:?}");
    });
}

#[test]
fn the_review_buttons_of_the_prs_page_have_keys() {
    in_both(|ws, cx, style| {
        ws.update_in(cx, |w, window, cx| {
            w.go(pabrica_core::Route::Prs, window, cx);
            w.focus_page(window, cx);
        });
        settle(cx);
        cx.simulate_keystrokes("alt-r alt-shift-r");
        if style == KeymapStyle::Vim {
            cx.simulate_keystrokes("space m r");
            settle(cx);
            cx.simulate_keystrokes("space m a");
        }
        settle(cx);
        let pressed = ws.read_with(cx, |w, cx| w.prs.read(cx).pressed.clone());
        match style {
            KeymapStyle::Vim => assert_eq!(pressed, [false, true, false, true]),
            KeymapStyle::Default => assert_eq!(pressed, [false, true]),
        }
        // Several at once ask first, and Cancel starts nothing.
        let prs = ws.read_with(cx, |w, _| w.prs.clone());
        let urls = (1..=3).map(|n| format!("https://github.com/o/r/pull/{n}"));
        prs.update_in(cx, |p, window, cx| p.review(urls.collect(), window, cx));
        settle(cx);
        let asks =
            |cx: &mut VisualTestContext| cx.update(|window, cx| window.has_active_dialog(cx));
        assert!(asks(cx), "{style:?}");
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(!asks(cx), "{style:?}");
    });
}

#[test]
fn pinning_the_closed_notifications_opens_them() {
    in_both(|ws, cx, style| {
        let keys = match style {
            KeymapStyle::Vim => "space n shift-p",
            KeymapStyle::Default => keymap::shortcut_for(&keymap::TogglePinFeed).unwrap().keys,
        };
        assert!(!ws.read_with(cx, |w, _| w.feed_open));
        cx.simulate_keystrokes(keys);
        settle(cx);
        assert!(ws.read_with(cx, |w, _| w.feed_open), "{style:?} {keys}");
    });
}

/// The pane reads again a little after a change, when it is drawn.
fn reload(cx: &mut VisualTestContext) {
    settle(cx);
    cx.executor().advance_clock(Duration::from_millis(200));
    settle(cx);
    settle(cx);
}

fn open_task() -> pabrica_core::Task {
    let all = FakeState::sample().tasks;
    all.into_iter().find(|t| t.is_open()).unwrap()
}

#[test]
fn a_message_goes_once_the_task_has_moved_on() {
    in_both(|ws, cx, style| {
        let engine = ws.read_with(cx, |w, _| w.engine.clone());
        let id = open_task().id;
        open_detail(ws, EntityRef::Task(id.clone()), cx);
        let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
        pane.update(cx, |p, cx| p.say_done(vec![], "Allowed", cx));
        settle(cx);
        let said = |cx: &mut VisualTestContext| pane.read_with(cx, |p, _| p.status_text());
        assert_eq!(said(cx).as_deref(), Some("Allowed"));
        let title = Command::TaskUpdate {
            id: id.clone(),
            patch: TaskPatch {
                title: Some("Other words".into()),
                ..Default::default()
            },
        };
        engine.call_blocking(title).unwrap();
        reload(cx);
        assert_eq!(said(cx).as_deref(), Some("Allowed"), "{style:?}: not moved");
        let moved = Command::TaskMove {
            id: id.clone(),
            to: TaskStatus::Closed,
        };
        engine.call_blocking(moved).unwrap();
        reload(cx);
        assert_eq!(said(cx), None, "{style:?}");
    });
}

#[test]
fn a_sync_nobody_asked_for_shows_no_words() {
    in_both(|ws, cx, _| {
        let board = ws.read_with(cx, |w, _| w.board.clone());
        let act = |key: &str| Activity {
            key: key.into(),
            label: key.into(),
        };
        let mut line = |all: &[&str], asked| {
            let all = all.iter().map(|k| act(k)).collect();
            board.update(cx, |b, _| {
                b.set_busy(all, asked);
                b.busy_line().unwrap()
            })
        };
        assert_eq!(line(&["poll:gh"], false), ("poll:gh…".into(), false));
        assert_eq!(line(&["poll:gh"], true), ("poll:gh…".into(), true));
        let both = line(&["poll:gh", "clone:x"], false);
        assert_eq!(both, ("clone:x…".into(), true), "only the other work");
    });
}

#[test]
fn a_reminder_keeps_its_card_until_it_is_answered() {
    in_both(|ws, cx, style| {
        let n: Notification = FakeState::sample().notifications[0].clone();
        let n = Notification {
            kind: pabrica_core::NotificationKind::Reminder,
            level: pabrica_core::Level::Action,
            read_at: None,
            resolved_at: None,
            ..n
        };
        let toasts = ws.read_with(cx, |w, _| w.toasts.clone());
        toasts.update(cx, |t, cx| t.push(n, cx));
        cx.executor().advance_clock(Duration::from_secs(600));
        settle(cx);
        assert!(
            cx.debug_bounds("toast-card").is_some(),
            "{style:?}: still up"
        );
    });
}

#[test]
fn a_waiting_toast_folds_into_the_status_bar_after_a_while() {
    in_both(|ws, cx, style| {
        let n: Notification = FakeState::sample().notifications[0].clone();
        let n = Notification {
            level: pabrica_core::Level::Action,
            read_at: None,
            resolved_at: None,
            ..n
        };
        let toasts = ws.read_with(cx, |w, _| w.toasts.clone());
        toasts.update(cx, |t, cx| t.push(n, cx));
        settle(cx);
        assert!(cx.debug_bounds("toast-card").is_some(), "{style:?}");
        cx.executor().advance_clock(Duration::from_secs(21));
        settle(cx);
        assert_eq!(toasts.read_with(cx, |t, _| t.titles().len()), 1);
        assert!(cx.debug_bounds("toast-line").is_some(), "{style:?}");
        assert!(cx.debug_bounds("toast-card").is_none(), "{style:?}");
    });
}

/// Tasks starts at the first task that waits for me, and Enter opens the one at the cursor.
#[test]
fn enter_opens_the_task_at_the_cursor_of_the_tasks_tab() {
    big_stack(|| {
        for style in STYLES {
            let mut state = FakeState::sample();
            let row = state.tasks[0].row_id.clone();
            let mut of: Vec<_> = (state.tasks.iter_mut())
                .filter(|t| t.row_id == row)
                .collect();
            assert!(of.len() > 2);
            of.iter_mut().for_each(|t| t.status = TaskStatus::Closed);
            of[2].status = TaskStatus::Blocked;
            let want = of[2].id.clone();
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.simulate_resize(size(px(1100.), px(600.)));
            settle(cx);
            open_detail(&ws, EntityRef::Row(row), cx);
            settle(cx);
            cx.simulate_keystrokes("]");
            for _ in 0..4 {
                settle(cx);
            }
            cx.simulate_keystrokes("enter");
            settle(cx);
            settle(cx);
            let opened = ws.read_with(cx, |w, cx| {
                w.detail.as_ref().unwrap().0.read(cx).target().clone()
            });
            let want = crate::detail::DetailTarget::Task(want.clone());
            assert_eq!(opened, want, "{style:?}");
        }
    });
}

/// A closed row gives the cursor to the next one, and it is back on the row once that is back.
#[test]
fn the_board_cursor_keeps_its_place_when_its_row_leaves_and_comes_back() {
    in_both(|ws, cx, style| {
        let board = ws.read_with(cx, |w, _| w.board.clone());
        let engine = ws.read_with(cx, |w, _| w.engine.clone());
        ws.update_in(cx, |w, window, cx| w.focus_page(window, cx));
        cx.simulate_keystrokes("j");
        let at = |cx: &mut VisualTestContext| {
            settle(cx);
            cx.executor().advance_clock(Duration::from_millis(300));
            settle(cx);
            board.read_with(cx, |b, _| (b.selected_row(), b.selected_lane()))
        };
        let (row, lane) = at(cx);
        let id = row.clone().unwrap();
        assert_eq!(lane, Some(1), "{style:?}");
        let send = |c| engine.call_blocking(c).unwrap();
        send(Command::RowClose { id: id.clone() });
        let (next, lane) = at(cx);
        assert!(
            next != row && lane == Some(1),
            "{style:?}: {next:?} {lane:?}"
        );
        send(Command::RowReopen { id });
        assert_eq!(at(cx), (row.clone(), Some(1)), "{style:?}");
        // A filter with no match, then no filter.
        for (text, want) in [("qqq", None), ("", row)] {
            board.update(cx, |b, cx| b.filter_text_for_test(text, cx));
            assert_eq!(at(cx).0, want, "{style:?}");
        }
    });
}
