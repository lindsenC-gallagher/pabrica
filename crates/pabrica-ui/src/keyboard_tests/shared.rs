//! The keys in the table "Keys that do the same on every page" of `docs/AGENTS.md` (K9).

use gpui::{Bounds, Entity, Focusable as _, ScaledPixels, VisualTestContext};
use gpui_component::WindowExt as _;
use pabrica_core::Route;

use super::answers::STYLES;
use super::cursor::long;
use super::{Workspace, big_stack, open_with, settle};
use crate::cursor_walk::cursor;
use crate::keymap::{self, KeymapStyle};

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

/// Where each key goes when it does as the table says.
const SHARED: &[(&str, &[&str])] = &[
    (
        "shift-g",
        &[
            "list::SelectLast",
            "cursor::Bottom",
            "key_sheet::Bottom",
            "rest::ListLast",
        ],
    ),
    (
        "g g",
        &[
            "list::SelectFirst",
            "cursor::Top",
            "key_sheet::Top",
            "rest::ListFirst",
        ],
    ),
    ("ctrl-d", HALF_DOWN),
    ("ctrl-u", HALF_UP),
    ("d", HALF_DOWN),
    ("u", HALF_UP),
    (
        "]",
        &[
            "list::NextTab",
            "board::NextTab",
            "detail::NextTab",
            "logs::NextTab",
            "files::NextTab",
        ],
    ),
    (
        "[",
        &[
            "list::PrevTab",
            "board::PrevTab",
            "detail::PrevTab",
            "logs::PrevTab",
            "files::PrevTab",
        ],
    ),
    // Last: Forward and Back may leave the page.
    (
        "ctrl-f",
        &[
            "cursor::PageDown",
            "input::MovePageDown",
            "key_sheet::PageDown",
            "pabrica::WebPageDown",
        ],
    ),
    (
        "ctrl-b",
        &[
            "cursor::PageUp",
            "input::MovePageUp",
            "key_sheet::PageUp",
            "pabrica::WebPageUp",
        ],
    ),
];
const HALF_DOWN: &[&str] = &[
    "list::HalfPageDown",
    "cursor::HalfPageDown",
    "key_sheet::HalfDown",
];
const HALF_UP: &[&str] = &[
    "list::HalfPageUp",
    "cursor::HalfPageUp",
    "key_sheet::HalfUp",
];

/// `(places, key, what it does there, why)`, as the table lists them. "" is nothing.
const EXCEPT: &[(&[&str], &str, &str, &str)] = &[
    (&["Timesheet"], "g g", "", "a week has a handful of lines"),
    (
        &["Timesheet"],
        "shift-g",
        "",
        "a week has a handful of lines",
    ),
    (&["Board"], "d", "", "d d closes a row"),
    (
        &["Board"],
        "u",
        "board::UpdateBranch",
        "it updates the branch",
    ),
    (&["Todo"], "d", "todo::SetDue", "it sets the due date"),
    (&["Todo"], "u", "todo::Undo", "it undoes"),
    (
        &["Timesheet"],
        "d",
        "timesheet::NextDayType",
        "it changes the day type",
    ),
    (
        &["Timesheet"],
        "u",
        "timesheet::UndoMyChanges",
        "it undoes my changes",
    ),
    (
        &["Timesheet"],
        "ctrl-d",
        "",
        "a week has a handful of lines",
    ),
    (
        &["Timesheet"],
        "ctrl-u",
        "",
        "a week has a handful of lines",
    ),
    (
        &["Timesheet"],
        "]",
        "timesheet::WeekAfter",
        "the weeks are its tabs",
    ),
    (
        &["Timesheet"],
        "[",
        "timesheet::WeekBefore",
        "the weeks are its tabs",
    ),
    (NO_TABS, "]", "", "no tabs"),
    (NO_TABS, "[", "", "no tabs"),
    (&["DevOps"], "]", "", "its views are on Ctrl+PageDown"),
    (&["DevOps"], "[", "", "its views are on Ctrl+PageUp"),
    (
        &["DevOps"],
        "ctrl-f",
        "devops::FocusFilter",
        "it goes to the filter",
    ),
    (&["Logs"], "ctrl-f", "logs::FocusFind", "it finds"),
    (
        &["Logs"],
        "ctrl-b",
        "logs::ToggleBookmark",
        "it marks a line",
    ),
    (&["Search"], "ctrl-f", "", "a dialog has no forward"),
    (&["Search"], "ctrl-b", "", "a dialog has no back"),
    (&["Links"], "ctrl-f", "", "a dialog has no forward"),
    (&["Links"], "ctrl-b", "", "a dialog has no back"),
];
const NO_TABS: &[&str] = &[
    "Todo",
    "History",
    "Settings",
    "Sidebar",
    "Ask Claude",
    "Key sheet",
    "Search",
    "Links",
    "REST list",
    "Unsaved text",
];
/// In the default style these only page text.
const TEXT: &[&str] = &["Detail pane", "Ask Claude", "Key sheet", "Unsaved text"];

/// The pages, and the panels and lists that take the keys on their own.
const PLACES: &[&str] = &[
    "Board",
    "Todo",
    "History",
    "DevOps",
    "Settings",
    "Logs",
    "Timesheet",
    "Sidebar",
    "Notifications",
    "Detail pane",
    "Ask Claude",
    "Key sheet",
    "Search",
    "Links",
    "Files tree",
    "REST list",
    "Unsaved text",
];

fn drawn(cx: &mut VisualTestContext) -> Vec<Bounds<ScaledPixels>> {
    // A list scrolls on the frame after the one that laid it out.
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx);
        });
        cx.run_until_parked();
    }
    let quads = cx.update(|window, _| window.painted_quads());
    quads.iter().map(|q| q.bounds).collect()
}

/// Where a place is whose lines look the same.
fn reading(name: &str, ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<f32> {
    let (pane, devops) = ws.read_with(cx, |w, _| {
        (w.detail.as_ref().map(|d| d.0.clone()), w.devops.clone())
    });
    match name {
        "Detail pane" => Some(pane?.read_with(cx, |p, _| p.cursor_y())),
        "DevOps" => Some(devops.update(cx, |p, _| p.scrolled_for_test())),
        _ => None,
    }
}

/// More than a page of each place that has little in the sample. `dir` is for its files.
fn fill(name: &str, dir: &std::path::Path, ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    match name {
        "Logs" => {
            let file = dir.join("a.log");
            let lines = (0..400).map(|i| format!("2026-12-24 10:00:00 INFO line {i}\n"));
            std::fs::write(&file, lines.collect::<String>()).unwrap();
            let logs = ws.read_with(cx, |w, _| w.logs.clone());
            logs.update(cx, |p, cx| p.open_for_test(&file, cx));
            for _ in 0..5 {
                cx.executor()
                    .advance_clock(std::time::Duration::from_secs(1));
                settle(cx);
                std::thread::sleep(std::time::Duration::from_millis(3));
            }
        }
        "DevOps" => {
            let page = ws.read_with(cx, |w, _| w.devops.clone());
            page.update(cx, |p, cx| p.fill_for_test(cx));
        }
        "Files tree" => {
            for i in 0..60 {
                std::fs::write(dir.join(format!("f{i:02}.txt")), "x").unwrap();
            }
            let files = ws.read_with(cx, |w, _| match w.tabs.last() {
                Some(crate::shell::Tab::Files { view, .. }) => view.clone(),
                _ => panic!("no Files tab"),
            });
            files.update(cx, |f, cx| f.root_for_test(dir, cx));
        }
        "Ask Claude" => {
            let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
            let said = |i: usize| {
                serde_json::json!({ "id": format!("m{i}"), "chat": "c1", "role": "assistant",
                    "text_md": format!("Answer {i}.\n\nMore."), "at": "2026-12-24T00:00:00Z" })
            };
            let detail = serde_json::json!({
                "chat": { "id": "c1", "title": "t", "session": "s",
                    "updated_at": "2026-12-24T00:00:00Z" },
                "messages": (0..60).map(said).collect::<Vec<_>>(),
            });
            chat.update(cx, |c, cx| {
                c.convo.load(serde_json::from_value(detail).unwrap());
                cx.notify();
            });
        }
        _ => {}
    }
    settle(cx);
}

fn enter(name: &str, ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    if let Some((_, route)) = pages().into_iter().find(|(n, _)| *n == name) {
        ws.update_in(cx, |w, window, cx| w.go(route, window, cx));
    }
    let row = long().rows[0].id.clone();
    match name {
        "Sidebar" => cx.dispatch_action(keymap::FocusSidebar),
        "Notifications" => cx.dispatch_action(keymap::OpenFeed),
        "Detail pane" => {
            super::open_detail(ws, pabrica_core::EntityRef::Row(row), cx);
        }
        "Ask Claude" => {
            cx.dispatch_action(keymap::NewChat);
            settle(cx);
            let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
            cx.update(|window, cx| window.focus(&chat.focus_handle(cx), cx));
        }
        "Key sheet" => cx.dispatch_action(keymap::ToggleKeyHints),
        "Search" => {
            cx.dispatch_action(keymap::OpenPalette);
            settle(cx);
            cx.dispatch_action(crate::palette::Normal);
        }
        "Links" => {
            let items = (0..40).map(|i| crate::link_picker::Item::url(format!("{i}"), "x".into()));
            let items = items.collect();
            cx.update(|window, cx| crate::link_picker::open(items, window, cx));
        }
        "Files tree" => ws.update_in(cx, |w, window, cx| {
            w.open_files(row, "files".into(), window, cx);
            w.focus_page(window, cx);
        }),
        "REST list" => {
            ws.update_in(cx, |w, window, cx| w.go(Route::Rest, window, cx));
            settle(cx);
            cx.simulate_keystrokes("ctrl-shift-e");
        }
        // Once: no key in it leaves it.
        "Unsaved text" if cx.update(|_, cx| crate::unsaved::names(cx).is_empty()) => {
            let text: String = (0..200).map(|i| format!("line {i}\n")).collect();
            let gone = std::path::Path::new("gone-for-a-test/a.txt");
            cx.update(|_, cx| crate::detail::files::keep_for_test(gone, &row, &text, cx));
            cx.dispatch_action(keymap::ShowUnsaved);
        }
        _ => {}
    }
    settle(cx);
    // A dialog fades in.
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    settle(cx);
}

#[test]
fn a_shared_key_does_the_same_everywhere_in_vim_style() {
    each_does_the_same(KeymapStyle::Vim);
}

#[test]
fn a_shared_key_does_the_same_everywhere_in_the_default_style() {
    each_does_the_same(KeymapStyle::Default);
}

fn each_does_the_same(style: KeymapStyle) {
    big_stack(move || {
        let mut wrong = Vec::new();
        for name in PLACES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, long());
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let did = std::rc::Rc::new(std::cell::RefCell::new(""));
            let saw = did.clone();
            cx.update(|_, cx| {
                let see = move |ev: &gpui::KeystrokeEvent, _: &mut _, _: &mut _| {
                    *saw.borrow_mut() = ev.action.as_ref().map_or("", |a| a.name());
                };
                cx.observe_keystrokes(see).detach()
            });
            cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(600.)));
            enter(name, &ws, cx);
            let dir = tempfile::tempdir().unwrap();
            fill(name, dir.path(), &ws, cx);
            for (key, shared) in SHARED {
                // `g` shows the graveyard there.
                if (*name, style) == ("Board", KeymapStyle::Default) && key.contains('g') {
                    continue;
                }
                // Its first stops are the buttons above the text.
                if (*name, *key) == ("Ask Claude", "ctrl-d") {
                    cx.simulate_keystrokes("ctrl-d");
                }
                did.replace("");
                let was = (drawn(cx), reading(name, &ws, cx));
                cx.simulate_keystrokes(key);
                let got = *did.borrow();
                settle(cx);
                // Its text has the keys from the start.
                let text = *name == "Unsaved text";
                if !text && cx.update(|window, cx| window.has_focused_input(cx)) {
                    // Twice, as a form asks for it.
                    cx.simulate_keystrokes("escape escape");
                }
                let other = (EXCEPT.iter()).find(|(p, k, ..)| k == key && p.contains(name));
                let paging = ["ctrl-f", "ctrl-b"].contains(key);
                let ok = match other {
                    Some((_, _, does, _)) if !does.is_empty() => got == *does,
                    Some(_) => got.is_empty() || (paging && got == "pabrica::ToggleSidebar"),
                    None if paging && style == KeymapStyle::Default && !TEXT.contains(name) => {
                        got.is_empty() || got == "pabrica::ToggleSidebar"
                    }
                    None => {
                        let left = TEXT.contains(name) && got.starts_with("pabrica::");
                        shared.contains(&got) && !left
                    }
                };
                if !ok {
                    wrong.push(format!("{name} in {style:?}: {key} does {got:?}"));
                }
                settle(cx);
                let half = HALF_DOWN.contains(&got) || HALF_UP.contains(&got);
                if half && (drawn(cx), reading(name, &ws, cx)) == was {
                    wrong.push(format!("{name} in {style:?}: {key} moves nothing"));
                }
                // Forward and Back went to another page.
                if paging {
                    enter(name, &ws, cx);
                }
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    });
}

/// The PRs page and a web tab: the window's own keys scroll the web page, in vim style.
#[test]
fn the_shared_keys_scroll_a_web_page_in_vim_style() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, long());
        cx.update(|_, cx| keymap::apply(&Default::default(), KeymapStyle::Vim, cx));
        ws.update_in(cx, |w, window, cx| w.go(Route::Prs, window, cx));
        settle(cx);
        for (key, does) in [
            ("d", "pabrica::WebHalfDown"),
            ("u", "pabrica::WebHalfUp"),
            ("ctrl-d", "pabrica::WebHalfDown"),
            ("ctrl-u", "pabrica::WebHalfUp"),
            ("ctrl-f", "pabrica::WebPageDown"),
            ("ctrl-b", "pabrica::WebPageUp"),
        ] {
            let key = [gpui::Keystroke::parse(key).unwrap()];
            let first = cx.update(|w, cx| {
                let keymap = cx.key_bindings();
                let (all, _) = keymap.borrow().bindings_for_input(&key, &w.context_stack());
                all.first().map(|b| b.action().name())
            });
            assert_eq!(first, Some(does), "{key:?}");
        }
    });
}

/// The table is what I read, so it names each place that differs.
#[test]
fn the_table_in_the_docs_names_every_exception() {
    let docs = include_str!("../../../../docs/AGENTS.md");
    let (_, table) = docs
        .split_once("## Keys that do the same on every page")
        .expect("the section");
    let table = table.split("\n## ").next().unwrap();
    for (places, key, ..) in EXCEPT {
        let label = keymap::display_keys(key);
        let row = (table.lines())
            .find(|l| {
                l.split('|').nth(1).is_some_and(|k| {
                    k.to_lowercase()
                        .contains(&format!("`{}`", label.to_lowercase()))
                })
            })
            .unwrap_or_else(|| panic!("no row for {label}"));
        for p in *places {
            assert!(row.contains(p), "{label} on {p}: {row}");
        }
    }
}
