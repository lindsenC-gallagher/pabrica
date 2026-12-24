//! What has to fit in the smallest window, 1100 x 600, in both key styles.

use gpui::{Bounds, Pixels, VisualTestContext};
use pabrica_core::{Level, NotificationAction, fixtures::FakeState};

use super::keyboard_tests::{big_stack, open_with, settle};
use super::*;
use crate::keymap::KeymapStyle;

fn at(name: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}"))
}

/// Runs `f` on `state` in a window of each size, in each key style.
fn in_each(
    state: FakeState,
    sizes: &'static [(f32, f32)],
    f: impl Fn(&Entity<Workspace>, &mut VisualTestContext, KeymapStyle) + Send + 'static,
) {
    big_stack(move || {
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            for (w, h) in sizes {
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = open_with(&mut app, state.clone());
                cx.update(|_, cx| crate::keymap::apply(&Default::default(), style, cx));
                cx.simulate_resize(gpui::size(px(*w), px(*h)));
                settle(cx);
                f(&ws, cx, style);
            }
        }
    });
}

const SMALL: &[(f32, f32)] = &[(1100., 600.)];
const BOTH: &[(f32, f32)] = &[(1100., 600.), (1400., 860.)];

#[test]
fn a_toasts_buttons_are_inside_its_box() {
    in_each(FakeState::sample(), BOTH, |ws, cx, style| {
        let mut n = pabrica_core::Notification {
            id: "n".into(),
            kind: pabrica_core::NotificationKind::AgentPermission,
            level: Level::Action,
            title: "An agent wants to run Bash: npm test · T45".into(),
            body: "npm test".into(),
            target: Some(EntityRef::Row("row_feature".into())),
            actions: vec![],
            dedupe_key: "k".into(),
            created_at: chrono::Utc::now(),
            read_at: None,
            resolved_at: None,
        };
        n.actions = ["Allow", "Deny", "Update branch"]
            .map(|label| NotificationAction {
                label: label.into(),
                command: pabrica_core::Command::AppFocus,
            })
            .into();
        ws.read_with(cx, |w, _| w.toasts.clone())
            .update(cx, |t, cx| t.push(n, cx));
        settle(cx);
        let card = at("toast-card", cx);
        for b in [
            "toast-button-0",
            "toast-button-1",
            "toast-button-2",
            "toast-button-3",
            "toast-snooze",
        ] {
            let b = at(b, cx);
            assert!(
                b.right() <= card.right() && b.bottom() <= card.bottom(),
                "{style:?}: {b:?} out of {card:?}"
            );
        }
    });
}

#[test]
fn the_logs_lists_keep_five_rows_and_the_keys_go_to_the_first_box() {
    in_each(FakeState::sample(), BOTH, |ws, cx, style| {
        ws.update_in(cx, |w, window, cx| w.go(Route::Logs, window, cx));
        settle(cx);
        let page = ws.read_with(cx, |w, _| w.logs.clone());
        let before = page.read_with(cx, |p, _| p.toggles());
        // CloudWatch, then S3. Letters that are page keys go in the box.
        for (open, i) in [("alt-c", 0), ("alt-n", 1)] {
            cx.simulate_keystrokes(open);
            settle(cx);
            cx.simulate_input("esw");
            settle(cx);
            let typed = page.read_with(cx, |p, cx| p.first_boxes(cx)[i].clone());
            assert_eq!(typed, "esw", "{style:?} {open}");
            assert_eq!(page.read_with(cx, |p, _| p.toggles()), before);
            let (list, panel) = (at("logs-list", cx), at("logs-panel", cx));
            assert!(
                list.size.height >= px(5. * 26.),
                "{style:?} {open}: {list:?}"
            );
            assert!(
                list.bottom() <= panel.bottom(),
                "{open}: {list:?} {panel:?}"
            );
            assert!(panel.bottom() <= px(600.) || panel.size.height > px(600.));
        }
        // Closed, the page has its keys again.
        cx.simulate_keystrokes("alt-c s");
        settle(cx);
        assert_ne!(page.read_with(cx, |p, _| p.toggles()), before, "{style:?}");
    });
}

#[test]
fn the_leader_menu_shows_its_title_and_every_entry() {
    in_each(FakeState::sample(), BOTH, |ws, cx, style| {
        if style == KeymapStyle::Default {
            return;
        }
        let row = EntityRef::Row("row_feature".into());
        let pages = [
            Route::Board,
            Route::Todo,
            Route::Timesheet,
            Route::Devops(None),
            Route::Entity(row),
        ];
        for route in pages {
            ws.update_in(cx, |w, window, cx| w.go(route.clone(), window, cx));
            settle(cx);
            for keys in ["space", "m", "backspace", "w"] {
                cx.simulate_keystrokes(keys);
                settle(cx);
                if ws.read_with(cx, |w, _| w.leader.is_none()) {
                    continue;
                }
                let bottom = cx.update(|w, _| w.viewport_size().height);
                let (title, last) = (at("leader-title", cx), at("leader-last", cx));
                assert!(title.top() >= px(0.), "{route:?} {keys}: {title:?}");
                assert!(last.bottom() <= bottom, "{route:?} {keys}: {last:?}");
            }
            cx.simulate_keystrokes("escape");
        }
    });
}

/// The keys on the cards and buttons, as a screen reader names them.
fn shows_card_key(cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds("card-key").is_some()
}

#[test]
fn the_footer_and_the_cards_show_the_keys_of_the_pane_that_has_them() {
    in_each(FakeState::sample(), SMALL, |ws, cx, style| {
        let keys = |cx: &mut VisualTestContext| {
            ws.update_in(cx, |w, window, cx| w.footer_keys(window, cx).to_vec())
        };
        ws.update_in(cx, |w, window, cx| w.focus_page(window, cx));
        cx.simulate_keystrokes("j l l");
        settle(cx);
        assert!(keys(cx).contains(&"n row"), "{style:?}: {:?}", keys(cx));
        assert!(shows_card_key(cx), "{style:?}: the board has the keys");
        // The first keys show whole; what does not fit is left out.
        let bar = at("footer-keys", cx);
        for first in ["footer-key-0", "footer-key-1", "footer-key-2"] {
            let k = at(first, cx);
            assert!(
                k.left() >= bar.left() && k.right() <= bar.right(),
                "{k:?} {bar:?}"
            );
            assert!(
                k.top() < bar.bottom(),
                "{first} is on the line: {k:?} {bar:?}"
            );
        }
        cx.simulate_keystrokes("enter");
        settle(cx);
        let detail = keys(cx);
        assert!(detail.contains(&"[ ] tabs"), "{style:?}: {detail:?}");
        assert!(!detail.contains(&"n row"), "{style:?}: {detail:?}");
        assert!(!shows_card_key(cx), "{style:?}: the pane has the keys");
        cx.simulate_keystrokes("escape");
        settle(cx);
        ws.update_in(cx, |w, window, cx| w.open_feed(None, window, cx));
        settle(cx);
        assert!(keys(cx).contains(&"x dismiss"), "{style:?}: {:?}", keys(cx));
        cx.simulate_keystrokes("/");
        settle(cx);
        assert_eq!(keys(cx), ["Esc leave the box"], "{style:?}");
    });
}

#[test]
fn a_resize_that_gpui_dropped_is_seen_within_a_second() {
    in_each(FakeState::sample(), &[(1500., 950.)], |_, cx, style| {
        let small = gpui::size(px(1100.), px(700.));
        // As Windows does when the app is busy: the size changes and gpui is not told.
        cx.update(|window, _| window.resize(small));
        settle(cx);
        assert_eq!(cx.update(|w, _| w.viewport_size().width), px(1500.));
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        settle(cx);
        assert_eq!(cx.update(|w, _| w.viewport_size()), small, "{style:?}");
        let end = at("top-end", cx);
        assert!(end.right() <= small.width, "{style:?} {end:?}");
    });
}
