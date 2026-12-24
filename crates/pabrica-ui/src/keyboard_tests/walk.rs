//! Small faults from the walk through every page, in both key styles.

use std::time::Duration;

use gpui::{Entity, VisualTestContext, px, size};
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
