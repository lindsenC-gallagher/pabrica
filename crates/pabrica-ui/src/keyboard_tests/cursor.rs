//! The keyboard cursor shows on every page, at each end of a list and all the way between (K8).

use gpui::Focusable as _;
use pabrica_core::fixtures::FakeState;
use pabrica_core::{EntityRef, Route};

use super::answers::STYLES;
use super::{big_stack, open_detail, open_with, settle};
use crate::cursor_walk::walk;
use crate::keymap::{self, KeymapStyle};
use crate::shell::Workspace;

/// The sample with lists much longer than the window.
pub(super) fn long() -> FakeState {
    let mut s = super::many_notifications();
    let (row, tasks) = (s.rows[0].clone(), s.tasks.clone());
    let tasks: Vec<_> = tasks.iter().filter(|t| t.row_id == row.id).collect();
    for i in 0..15 {
        let mut r = row.clone();
        r.id = format!("row_more_{i}").into();
        r.title = format!("Row {i}");
        for t in &tasks {
            let mut t = (*t).clone();
            t.id = format!("{}_{i}", t.id.0).into();
            t.row_id = r.id.clone();
            s.tasks.push(t);
        }
        s.pinned.push(EntityRef::Row(r.id.clone()));
        s.rows.push(r);
    }
    s.rows[0].body_md = "A line of the description.\n\n".repeat(80);
    let (todo, entry) = (s.todos[0].clone(), s.history[0].clone());
    for i in 0..40 {
        let mut t = todo.clone();
        t.id = format!("todo_more_{i}").into();
        t.title = format!("Todo {i}");
        s.todos.push(t);
        let mut h = entry.clone();
        h.id = format!("hist_more_{i}").into();
        h.title = format!("Entry {i}");
        h.target = EntityRef::Row(format!("row_more_{i}").into());
        s.history.push(h);
    }
    s
}

/// Walks what `enter` opens, in both key styles. Only the vim style has the letters.
fn in_both(
    what: &'static str,
    down: &'static str,
    up: &'static str,
    enter: impl Fn(&gpui::Entity<Workspace>, &mut gpui::VisualTestContext) + Send + 'static,
) {
    big_stack(move || {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, long());
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            enter(&ws, cx);
            let arrow = |key| match (style, key) {
                (KeymapStyle::Vim, _) => key,
                (_, "j") => "down",
                (_, "k") => "up",
                (_, "l") => "right",
                _ => "left",
            };
            walk(&format!("{what} in {style:?}"), arrow(down), arrow(up), cx);
        }
    });
}

fn on_page(what: &'static str, route: Route, enter: &'static str) {
    on_page_by(what, route, enter, "j", "k");
}

fn on_page_by(
    what: &'static str,
    route: Route,
    enter: &'static str,
    down: &'static str,
    up: &'static str,
) {
    in_both(what, down, up, move |ws, cx| {
        ws.update_in(cx, |w, window, cx| w.go(route.clone(), window, cx));
        settle(cx);
        for k in enter.split_whitespace() {
            cx.simulate_keystrokes(k);
            settle(cx);
        }
    });
}

#[test]
fn the_cursor_shows_all_the_way_down_the_board() {
    on_page("Board", Route::Board, "");
}

#[test]
fn the_cursor_shows_all_the_way_across_the_board() {
    on_page_by("Board, across", Route::Board, "j", "l", "h");
}

#[test]
fn the_cursor_shows_all_the_way_down_todo() {
    on_page("Todo", Route::Todo, "");
}

#[test]
fn the_cursor_shows_all_the_way_down_history() {
    on_page("History", Route::History, "");
}

#[test]
fn the_cursor_shows_all_the_way_down_settings() {
    on_page("Settings", Route::Settings(None), "");
}

#[test]
fn the_cursor_shows_all_the_way_down_the_sidebar() {
    in_both("Sidebar", "j", "k", |_, cx| {
        cx.dispatch_action(keymap::FocusSidebar);
        settle(cx);
    });
}

#[test]
fn the_cursor_shows_all_the_way_down_notifications() {
    in_both("Notifications", "j", "k", |_, cx| {
        cx.dispatch_action(keymap::OpenFeed);
        settle(cx);
    });
}

#[test]
fn the_cursor_shows_all_the_way_down_the_detail_pane() {
    in_both("Detail pane", "j", "k", |ws, cx| {
        let row = EntityRef::Row(long().rows[0].id.clone());
        let pane = open_detail(ws, row, cx);
        cx.update(|window, cx| window.focus(&pane, cx));
    });
}

#[test]
fn the_cursor_shows_all_the_way_down_the_chat_list() {
    in_both("Chat", "j", "k", |ws, cx| {
        let detail = serde_json::json!({
            "chat": { "id": "c1", "title": "t", "session": "s", "updated_at": "2026-12-23T00:00:00Z" },
            "messages": (0..30).map(|i| serde_json::json!({
                "id": format!("m{i}"), "chat": "c1", "role": "assistant",
                "text_md": "Some words.\n\nMore words.", "at": "2026-12-23T00:00:00Z",
            })).collect::<Vec<_>>(),
        });
        cx.dispatch_action(keymap::NewChat);
        settle(cx);
        let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
        chat.update_in(cx, |c, window, cx| {
            c.convo.load(serde_json::from_value(detail).unwrap());
            window.focus(&c.focus_handle(cx), cx);
            cx.notify();
        });
        settle(cx);
        // The keys start on the last line.
        cx.simulate_keystrokes("g g");
    });
}
