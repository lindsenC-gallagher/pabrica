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
