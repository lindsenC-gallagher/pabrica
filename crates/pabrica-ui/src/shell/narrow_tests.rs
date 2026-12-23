//! What a mouse and a narrow page need: toolbars that wrap, and clicks that reach what is on top.

use gpui::{Bounds, Pixels, VisualTestContext};
use pabrica_core::{Artifact, ArtifactKind, DevopsView, fixtures::FakeState};

use super::keyboard_tests::{big_stack, open, open_with, settle};
use super::*;

fn at(name: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}"))
}

/// Ask Claude open beside the page (which needs a little more than the smallest window), or
/// over it.
fn with_chat(ws: &Entity<Workspace>, chat_beside: bool, cx: &mut VisualTestContext) {
    let width = if chat_beside { 1300. } else { 1100. };
    cx.simulate_resize(gpui::size(px(width), px(600.)));
    cx.update(|_, cx| panel::update(cx, |p| p.detail.pinned = chat_beside));
    ws.update_in(cx, |w, window, cx| {
        if !w.chat_open {
            w.open_chat(window, cx);
        }
    });
    settle(cx);
}

#[test]
fn a_filter_box_keeps_its_width_and_the_last_button_shows_on_a_narrow_page() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        for (route, width) in [
            (Route::History, 240.),
            (Route::Board, 200.),
            (Route::Devops(Some(DevopsView::Kubernetes)), 340.),
        ] {
            ws.update_in(cx, |w, window, cx| w.go(route.clone(), window, cx));
            with_chat(&ws, true, cx);
            let (filter, end, chat) = (
                at("filter-box", cx),
                at("filter-end", cx),
                at("side-panel", cx),
            );
            assert_eq!(filter.size.width, px(width), "{route:?}");
            assert!(filter.right() <= chat.left(), "{route:?}: {filter:?}");
            assert!(end.right() <= chat.left(), "{route:?}: {end:?} {chat:?}");
        }
    });
}

#[test]
fn each_summary_names_the_task_it_came_from() {
    big_stack(|| {
        let mut state = FakeState::sample();
        let row = state.rows[0].id.clone();
        let tasks: Vec<_> = (state.tasks.iter().filter(|t| t.row_id == row).take(2))
            .cloned()
            .collect();
        for t in &tasks {
            state.artifacts.push(Artifact {
                id: format!("art_{}", t.id.0).into(),
                row_id: row.clone(),
                task_id: Some(t.id.clone()),
                kind: ArtifactKind::Summary,
                title: "Summary".into(),
                content_md: "Done.".into(),
                path: None,
                created_at: t.created_at,
            });
        }
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        ws.update_in(cx, |w, window, cx| {
            w.go(Route::Entity(EntityRef::Row(row)), window, cx)
        });
        settle(cx);
        let pane = ws.read_with(cx, |w, cx| {
            let own = w.detail.as_ref().map(|d| d.0.clone());
            own.or_else(|| w.board.read(cx).detail_pane())
        });
        pane.unwrap().update(cx, |p, cx| p.set_tab(2, cx));
        settle(cx);
        for t in &tasks {
            let name = format!("artifact-{} {}", t.short_ref(), t.kind.label());
            at(name.leak(), cx);
        }
    });
}
