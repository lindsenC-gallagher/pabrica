//! The keys in the table "Keys that do the same on every page" of `docs/AGENTS.md` (K9).

use gpui::{Entity, VisualTestContext};
use gpui_component::WindowExt as _;
use pabrica_core::Route;

use super::answers::STYLES;
use super::cursor::long;
use super::{Workspace, big_stack, open_with, settle};
use crate::cursor_walk::cursor;
use crate::keymap;

/// Pages with no filter or find box.
const NO_FILTER: &[(&str, &str)] = &[
    ("PRs", "the list is a web page"),
    ("REST", "the editor has the keys, and / is a letter there"),
    ("Timesheet", "a week has a handful of lines"),
];

fn pages() -> Vec<(&'static str, Route)> {
    vec![
        ("Board", Route::Board),
        ("Todo", Route::Todo),
        ("History", Route::History),
        ("PRs", Route::Prs),
        ("DevOps", Route::Devops(None)),
        ("Settings", Route::Settings(None)),
        ("Logs", Route::Logs),
        ("REST", Route::Rest),
        ("Timesheet", Route::Timesheet),
    ]
}

fn on_each(test: impl Fn(&str, &Entity<Workspace>, &mut VisualTestContext) -> Option<String>) {
    let mut wrong = Vec::new();
    for style in STYLES {
        for (name, route) in pages() {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, long());
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            ws.update_in(cx, |w, window, cx| w.go(route, window, cx));
            settle(cx);
            if let Some(e) = test(name, &ws, cx) {
                wrong.push(format!("{name} in {style:?}: {e}"));
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn slash_goes_to_the_filter_and_escape_leaves_it() {
    big_stack(|| {
        on_each(|name, _, cx| {
            let typing = |cx: &mut VisualTestContext| {
                settle(cx);
                cx.update(|window, cx| window.has_focused_input(cx))
            };
            cx.simulate_keystrokes("/");
            if NO_FILTER.iter().any(|(p, _)| *p == name) {
                return None;
            }
            if !typing(cx) {
                return Some("/ goes to no box".into());
            }
            cx.simulate_keystrokes("escape");
            typing(cx).then(|| "Esc does not leave the box".into())
        });
    });
}

#[test]
fn g_g_and_shift_g_go_to_the_ends_of_a_list() {
    big_stack(|| {
        on_each(|name, _, cx| {
            if !["Todo", "History"].contains(&name) {
                return None;
            }
            cx.simulate_keystrokes("j k k k");
            settle(cx);
            let top = cursor(cx);
            cx.simulate_keystrokes("shift-g");
            settle(cx);
            if cursor(cx) == top {
                return Some(format!("Shift+G stays at {top:?}"));
            }
            cx.simulate_keystrokes("g g");
            settle(cx);
            let now = cursor(cx);
            (now != top).then(|| format!("g g goes to {now:?}, from {top:?}"))
        });
    });
}
