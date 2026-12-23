//! Tabs a web page asks for.

use super::keyboard_tests::{big_stack, open, settle};
use super::*;
use crate::webview::{NewTab, PageMessage};

#[test]
fn the_prs_page_cannot_open_more_than_20_web_tabs() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        cx.update(|_, cx| cx.set_global(crate::webview::KeepTabs));
        ws.update_in(cx, |w, window, cx| w.go(Route::Prs, window, cx));
        settle(cx);
        let pane = ws.read_with(cx, |w, cx| w.prs.read(cx).pane().cloned());
        let pane = pane.expect("the PRs page");
        let url = |i: usize| format!("https://github.com/example/doors/pull/{i}");
        for i in 0..30 {
            pane.update(cx, |p, cx| match i % 2 {
                0 => cx.emit(NewTab(url(i))),
                _ => p.on_page(
                    PageMessage::Open {
                        url: url(i),
                        external: false,
                    },
                    cx,
                ),
            });
            settle(cx);
        }
        let open_now = |cx: &mut gpui::VisualTestContext| {
            ws.read_with(cx, |w, cx| {
                let urls = w.tabs.iter().filter_map(|t| t.web());
                let urls: Vec<String> = urls.map(|p| p.read(cx).url().to_owned()).collect();
                (urls, w.active_tab)
            })
        };
        let first: Vec<String> = (0..20).map(url).collect();
        assert_eq!(open_now(cx), (first.clone(), Some(19)));
        let said = cx.update(|window, cx| {
            use gpui_component::WindowExt as _;
            window.notifications(cx).len()
        });
        assert_eq!(said, 1, "a click that opens nothing says why, once");
        // One that is open already still shows.
        pane.update(cx, |_, cx| cx.emit(NewTab(url(3))));
        settle(cx);
        assert_eq!(open_now(cx), (first, Some(3)));
    });
}

#[test]
fn a_closed_task_pane_gives_back_what_i_typed_on_that_task() {
    use crate::detail::DetailTarget;
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let tasks = pabrica_core::fixtures::FakeState::sample().tasks;
        let task = |i: usize| DetailTarget::Task(tasks[i].id.clone());
        let show = |i: usize, cx: &mut gpui::VisualTestContext| {
            let board = ws.read_with(cx, |w, _| w.board.clone());
            board.update(cx, |b, cx| b.open_detail(task(i), None, cx));
            settle(cx);
            board.read_with(cx, |b, _| b.detail_pane()).unwrap()
        };
        show(0, cx).update_in(cx, |p, w, cx| p.type_reply("first", w, cx));
        // Half-typed text on both, in one pane, and then it is closed.
        let pane = show(1, cx);
        pane.update_in(cx, |p, w, cx| p.type_reply("second", w, cx));
        pane.update(cx, |_, cx| cx.emit(crate::detail::DetailEvent::Close));
        drop(pane);
        settle(cx);
        assert_eq!(show(2, cx).read_with(cx, |p, cx| p.typed_reply(cx)), "");
        for (i, text) in [(0, "first"), (1, "second"), (2, "")] {
            let got = show(i, cx).read_with(cx, |p, cx| p.typed_reply(cx));
            assert_eq!(got, text, "task {i}");
        }
    });
}

/// However a pane was opened and closed, its text is back wherever its task is opened next.
#[test]
fn typed_text_is_back_in_every_kind_of_pane() {
    use crate::detail::{DetailPane, DetailTarget};
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let task = pabrica_core::fixtures::FakeState::sample().tasks[0].clone();
        let entity = EntityRef::Task(task.id.clone());
        type Cx = gpui::VisualTestContext;
        let board = |cx: &mut Cx| -> Entity<DetailPane> {
            ws.update_in(cx, |w, window, cx| w.go(Route::Board, window, cx));
            let board = ws.read_with(cx, |w, _| w.board.clone());
            let target = DetailTarget::Task(task.id.clone());
            board.update(cx, |b, cx| b.open_detail(target, None, cx));
            settle(cx);
            board.read_with(cx, |b, _| b.detail_pane()).unwrap()
        };
        let palette = |cx: &mut Cx| -> Entity<DetailPane> {
            let to = Route::Entity(entity.clone());
            ws.update_in(cx, |w, window, cx| w.go(to, window, cx));
            settle(cx);
            ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone())
        };
        let preview = |cx: &mut Cx| -> Entity<DetailPane> {
            let e = entity.clone();
            ws.update_in(cx, |w, window, cx| w.open_preview(e, window, cx));
            settle(cx);
            ws.read_with(cx, |w, _| w.preview.as_ref().unwrap().pane.clone())
        };
        let has = |pane: Entity<DetailPane>, cx: &mut Cx, on: &str| {
            assert_eq!(
                pane.read_with(cx, |p, cx| p.typed_reply(cx)),
                "typed",
                "{on}"
            );
        };

        board(cx).update_in(cx, |p, w, cx| p.type_reply("typed", w, cx));
        has(palette(cx), cx, "board to palette");
        // Esc.
        ws.update_in(cx, |w, window, cx| {
            w.run_named("pabrica::Dismiss", window, cx)
        });
        ws.read_with(cx, |w, _| assert!(w.detail.is_none()));
        settle(cx);
        let unsaved = cx.update(|_, cx| crate::unsaved::names(cx));
        let name = format!("a reply to the agent on \"{}\"", task.title);
        assert_eq!(unsaved, [name]);
        has(preview(cx), cx, "palette to preview");
        ws.update_in(cx, |w, _, cx| w.switch_tab(None, cx));
        settle(cx);
        has(board(cx), cx, "preview to board");
        has(palette(cx), cx, "board to palette again");
        ws.update_in(cx, |w, window, cx| w.go(Route::Todo, window, cx));
        settle(cx);
        has(preview(cx), cx, "a page change");
    });
}
